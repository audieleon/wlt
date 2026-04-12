//! `wlt create` — generate a new wallet.
//!
//! Interactive flow:
//! 1. Choose chain family (evm or sol)
//! 2. Choose name
//! 3. Choose tier (drives key handling)
//! 4. Choose owner
//! 5. Generate keypair
//! 6. Display key once (or auto-store for burners)
//! 7. Record wallet software / device info
//! 8. Save to local DB + Bitwarden

use chrono::Local;
use colored::Colorize;
use zeroize::Zeroize;

use crate::chain;
use crate::model::*;
use crate::prompt::{self, KeyDisposition};
use crate::store::local;

pub fn run(
    chain_arg: Option<String>,
    name_arg: Option<String>,
    tier_arg: Option<String>,
    owner_arg: Option<String>,
    software_arg: Option<String>,
    device_arg: Option<String>,
) -> Result<(), String> {
    println!("{}", "wlt create".bold());
    println!();

    // Step 1: Chain family
    let chain_family = match chain_arg.as_deref() {
        Some("evm") => ChainFamily::Evm,
        Some("sol") | Some("solana") => ChainFamily::Solana,
        Some(other) => return Err(format!("Unknown chain: {}. Use 'evm' or 'sol'.", other)),
        None => {
            let choice = prompt::ask_choice("Chain family", &["evm", "sol"], Some(0));
            match choice.as_str() {
                "evm" => ChainFamily::Evm,
                "sol" => ChainFamily::Solana,
                _ => ChainFamily::Evm,
            }
        }
    };

    // Step 2: Name
    let name = name_arg.unwrap_or_else(|| prompt::ask_required("Name"));

    // Check for duplicate names
    if let Ok(conn) = local::init_db() {
        let exists: bool = conn
            .query_row(
                "SELECT COUNT(*) FROM wallets WHERE name = ?1",
                [&name],
                |row| row.get::<_, i64>(0),
            )
            .map(|c| c > 0)
            .unwrap_or(false);
        if exists {
            return Err(format!("Wallet '{}' already exists.", name));
        }
    }

    // Step 3: Tier
    let tier = match tier_arg.as_deref() {
        Some("vault") => Tier::Vault,
        Some("warm") => Tier::Warm,
        Some("hot") => Tier::Hot,
        Some("burner") => Tier::Burner,
        Some(other) => return Err(format!("Unknown tier: {}", other)),
        None => {
            let choice = prompt::ask_choice("Tier", &["vault", "warm", "hot", "burner"], Some(2));
            match choice.as_str() {
                "vault" => Tier::Vault,
                "warm" => Tier::Warm,
                "hot" => Tier::Hot,
                "burner" => Tier::Burner,
                _ => Tier::Hot,
            }
        }
    };

    // Step 4: Owner
    let owner = owner_arg.unwrap_or_else(|| prompt::ask("Owner", Some("personal")));
    crate::util::validate_owner(&owner)?;

    // Step 5: Generate keypair
    // Burners get a raw key (no mnemonic — key goes to Bitwarden).
    // Everything else gets a BIP-39 mnemonic for physical backup.
    let (address, mut private_key, mut mnemonic, derivation_path) = match chain_family {
        ChainFamily::Evm if tier == Tier::Burner => {
            let kp = chain::evm::generate_raw();
            let addr = kp.address.clone();
            let key = kp.private_key.clone();
            drop(kp);
            (addr, key, None, None)
        }
        ChainFamily::Evm => {
            let w = chain::evm::generate_with_mnemonic();
            let addr = w.address.clone();
            let key = w.private_key.clone();
            let mnem = w.mnemonic.clone();
            let path = w.derivation_path.clone();
            drop(w);
            (addr, key, Some(mnem), Some(path))
        }
        ChainFamily::Solana if tier == Tier::Burner => {
            let kp = chain::sol::generate_raw();
            let addr = kp.address.clone();
            let key = kp.private_key.clone();
            drop(kp);
            (addr, key, None, None)
        }
        ChainFamily::Solana => {
            let w = chain::sol::generate_with_mnemonic()?;
            let addr = w.address.clone();
            let key = w.private_key.clone();
            let mnem = w.mnemonic.clone();
            let path = w.derivation_path.clone();
            drop(w);
            (addr, key, Some(mnem), Some(path))
        }
        ChainFamily::Bitcoin => {
            return Err("Bitcoin wallet generation not yet implemented.".to_string());
        }
    };

    println!();
    println!("Generated: {}", address.green());
    if let Some(ref path) = derivation_path {
        println!("Derivation: {}", path.dimmed());
    }

    // Step 6: Handle key based on tier
    let (key_storage, env_var) = if tier == Tier::Burner {
        // Burner flow — store in Bitwarden. Validate BW_SESSION up
        // front so we fail loudly before generating any state if the
        // vault isn't unlocked.
        if std::env::var("BW_SESSION")
            .map(|s| s.is_empty())
            .unwrap_or(true)
        {
            private_key.zeroize();
            if let Some(ref mut m) = mnemonic {
                m.zeroize();
            }
            return Err(
                "Burner wallets store their key in Bitwarden, which requires \
                 an unlocked vault. Run: export BW_SESSION=$(bw unlock --raw) \
                 and try again."
                    .to_string(),
            );
        }
        println!();
        println!(
            "{}",
            "Burner wallet — key will be stored in Bitwarden.".yellow()
        );
        let env_name = prompt::ask("Environment variable name (for .env files)", None);
        let env_var = if env_name.is_empty() {
            None
        } else {
            // Show the .env line once
            println!();
            println!("  {}={}", env_name, private_key);
            println!();
            println!(
                "{}",
                "⚠ Copy your .env line now. The key will not be shown again."
                    .yellow()
                    .bold()
            );
            Some(env_name)
        };

        (KeyStorage::Bitwarden, env_var)
    } else {
        // Non-burner flow — display mnemonic + key once, ask disposition.
        // Non-burners always go through generate_with_mnemonic() so
        // a mnemonic is always present; pass has_seed=true to enable
        // the Physical option.
        if let Some(ref m) = mnemonic {
            prompt::display_mnemonic_once(m);
        }
        prompt::display_key_once(&private_key);
        let disposition = prompt::ask_key_disposition(mnemonic.is_some());

        let key_storage = match disposition {
            KeyDisposition::Software => KeyStorage::Software,
            KeyDisposition::Physical => KeyStorage::SeedOnly,
            KeyDisposition::Bitwarden => {
                // They chose to store it even though it's not a burner
                if std::env::var("BW_SESSION")
                    .map(|s| s.is_empty())
                    .unwrap_or(true)
                {
                    private_key.zeroize();
                    if let Some(ref mut m) = mnemonic {
                        m.zeroize();
                    }
                    return Err("Storing the key in Bitwarden requires an unlocked vault. \
                         Run: export BW_SESSION=$(bw unlock --raw) and try again."
                        .to_string());
                }
                KeyStorage::Bitwarden
            }
        };

        (key_storage, None)
    };

    // Step 7: Wallet software and device (for non-burner)
    let (software, device) = if tier != Tier::Burner && key_storage == KeyStorage::Software {
        let sw = software_arg.unwrap_or_else(|| prompt::ask("Wallet software", Some("metamask")));
        let dev = device_arg.unwrap_or_else(|| {
            let hostname = hostname::get()
                .map(|h| h.to_string_lossy().to_string())
                .unwrap_or_else(|_| "unknown".to_string());
            prompt::ask("Device", Some(&hostname))
        });
        (Some(sw), Some(dev))
    } else {
        (software_arg, device_arg)
    };

    // Step 8: Build wallet and save
    let today = Local::now().date_naive();

    let wallet = Wallet {
        name: name.clone(),
        tier,
        wallet_type: WalletType::Eoa,
        chain_family,
        chains_deployed: Vec::new(),
        chains_planned: Vec::new(),
        address: address.clone(),
        owner,
        status: Status::Active,
        origin: Origin::Created,
        key_storage,
        threshold: None,
        signers: Vec::new(),
        identities: Vec::new(),
        tags: Vec::new(),
        journal: vec![JournalEntry {
            date: today,
            text: "Created by wlt".to_string(),
            tx_hash: None,
            tx_chain: None,
        }],
        created: today,
        last_audit: Some(today),
        seed_ref: None,
        env_var,
        accept_risk: None,
        safe_version: None,
        safe_salt_nonce: None,
        purpose: None,
        links: Vec::new(),
    };

    // P1 reorder: if the key needs to live in Bitwarden, push it FIRST
    // (before any local DB write). The BW push is the source of truth;
    // the local row records that fact afterwards. This ordering means
    // that if the process is killed (or the local INSERT fails) between
    // the BW write and the local persistence, BW still has the key and
    // a `wlt sync --pull` reconciles. The previous order — local first,
    // then BW — created a window where local had a wallet record but
    // BW had no key, which is the failure that originally cost a real
    // burner key.
    let bw_ids = if wallet.key_storage == KeyStorage::Bitwarden {
        match crate::commands::sync::push_wallet_with_key(&wallet, private_key.clone()) {
            Ok(ids) => Some(ids),
            Err(e) => {
                private_key.zeroize();
                if let Some(ref mut m) = mnemonic {
                    m.zeroize();
                }
                return Err(format!("Failed to push key to Bitwarden: {}", e));
            }
        }
    } else {
        None
    };

    // Zeroize secrets now — they've reached BW (if requested) and we
    // never touch the raw key again from here on.
    private_key.zeroize();
    if let Some(ref mut m) = mnemonic {
        m.zeroize();
    }

    // Save to local DB. If this fails AFTER a successful BW push, the
    // key is safe in BW — print a recovery hint and surface the error.
    let bw_pushed = bw_ids.is_some();
    if let Err(e) = save_wallet_to_db(
        &wallet,
        software.as_deref(),
        device.as_deref(),
        bw_ids.as_ref(),
    ) {
        if let Some((id, _, _)) = &bw_ids {
            eprintln!(
                "warning: Bitwarden item written but local INSERT failed: {}\n\
                 BW item id: {} — run `wlt sync --pull --force` to reconcile.",
                e, id
            );
        }
        return Err(e);
    }

    println!();
    println!("{}", format!("✓ {} created", name).green().bold());
    println!("  Address: {}", address);
    if let Some(ref sw) = software {
        println!("  Software: {}", sw);
    }
    if bw_pushed {
        println!(
            "{}",
            "  Key written to Bitwarden in the password field.".dimmed()
        );
    } else {
        crate::util::print_sync_hint();
    }

    Ok(())
}

fn save_wallet_to_db(
    wallet: &Wallet,
    _software: Option<&str>,
    _device: Option<&str>,
    bw_ids: Option<&(String, String, Option<String>)>,
) -> Result<(), String> {
    let conn = crate::util::db()?;
    let now = Local::now().to_rfc3339();

    // If BW already has the item (P1 reorder), bake bw_item_id,
    // bw_folder_id, bw_revision_date, and last_pushed_at into the INSERT
    // so the wallet starts in synced state and dirty tracking + conflict
    // detection don't lie about it on the next sync --push.
    let (bw_item_id, bw_folder_id, bw_rev, last_pushed_at) = match bw_ids {
        Some((id, folder, rev)) => (
            Some(id.as_str()),
            Some(folder.as_str()),
            rev.as_deref(),
            Some(now.as_str()),
        ),
        None => (None, None, None, None),
    };

    conn.execute(
        "INSERT INTO wallets (
            name, tier, wallet_type, chain_family, chains_deployed, chains_planned,
            address, owner, status, origin, key_storage, threshold,
            created, last_audit, seed_ref, env_var, accept_risk, tags, updated_at,
            bw_item_id, bw_folder_id, bw_revision_date, last_pushed_at
        ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12,
            ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23
        )",
        rusqlite::params![
            wallet.name,
            format!("{:?}", wallet.tier).to_lowercase(),
            format!("{:?}", wallet.wallet_type).to_lowercase(),
            format!("{:?}", wallet.chain_family).to_lowercase(),
            wallet.chains_deployed.join(","),
            wallet.chains_planned.join(","),
            wallet.address,
            wallet.owner,
            format!("{:?}", wallet.status).to_lowercase(),
            format!("{:?}", wallet.origin).to_lowercase(),
            match wallet.key_storage {
                KeyStorage::Bitwarden => "bitwarden",
                KeyStorage::Software => "software",
                KeyStorage::Device => "device",
                KeyStorage::SeedOnly => "seed-only",
                KeyStorage::None => "none",
            },
            wallet.threshold,
            wallet.created.to_string(),
            wallet.last_audit.map(|d| d.to_string()),
            wallet.seed_ref,
            wallet.env_var,
            wallet.accept_risk,
            wallet.tags.join(","),
            now,
            bw_item_id,
            bw_folder_id,
            bw_rev,
            last_pushed_at,
        ],
    )
    .map_err(|e| format!("Failed to save wallet: {}", e))?;

    // Save initial journal entry
    for entry in &wallet.journal {
        conn.execute(
            "INSERT INTO journal (wallet_name, date, text, tx_hash, tx_chain)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                wallet.name,
                entry.date.to_string(),
                entry.text,
                entry.tx_hash,
                entry.tx_chain,
            ],
        )
        .map_err(|e| format!("Failed to save journal entry: {}", e))?;
    }

    Ok(())
}
