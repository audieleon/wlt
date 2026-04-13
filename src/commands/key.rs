//! `wlt key` family — manage private keys for tracked wallets.
//!
//! - `wlt key import`: Import a wallet from a seed phrase or private
//!   key. Derives the address, prompts for metadata, saves to local DB.
//! - `wlt key store <name>`: For an existing tracked wallet, prompt for
//!   the key and stage it for Bitwarden.
//! - `wlt key check [name]`: Show key storage status for one or all.
//!
//! Secrets are NEVER accepted on the command line. They are always
//! read from stdin via interactive prompts so they don't end up in
//! shell history.

use std::io::{self, BufRead, Write};

use chrono::Local;
use colored::Colorize;
use zeroize::Zeroize;

use crate::chain::evm;
use crate::model::*;
use crate::prompt;

pub fn import() -> Result<(), String> {
    println!("{}", "wlt key import".bold());
    println!();
    println!(
        "{}",
        "Imports a wallet from an existing seed phrase or private key.".dimmed()
    );
    println!(
        "{}",
        "The secret is read from stdin and never written to logs or shell history.".dimmed()
    );
    println!();

    // Step 1: Which chain family?
    let chain_choice = prompt::ask_choice(
        "Chain family",
        &["EVM (Ethereum, Base, etc.)", "Solana"],
        Some(0),
    );
    let is_solana = chain_choice.contains("Solana");

    // Step 2: What kind of input?
    let kind = if is_solana {
        prompt::ask_choice(
            "What are you importing?",
            &[
                "BIP-39 seed phrase (12 or 24 words)",
                "Raw private key (base58)",
            ],
            Some(0),
        )
    } else {
        prompt::ask_choice(
            "What are you importing?",
            &[
                "BIP-39 seed phrase (12 or 24 words)",
                "Raw private key (hex)",
            ],
            Some(0),
        )
    };

    // Step 3: Read secret from stdin
    let (mut address, mut private_key, mut mnemonic) = if is_solana {
        match kind.as_str() {
            "BIP-39 seed phrase (12 or 24 words)" => read_sol_seed_and_derive()?,
            "Raw private key (base58)" => read_sol_key_and_derive()?,
            _ => unreachable!(),
        }
    } else {
        match kind.as_str() {
            "BIP-39 seed phrase (12 or 24 words)" => read_seed_and_derive()?,
            "Raw private key (hex)" => read_key_and_derive()?,
            _ => unreachable!(),
        }
    };

    println!();
    println!("{} {}", "Derived address:".dimmed(), address.green());

    // Step 3: Wallet metadata
    let name = prompt::ask_required("Name");

    // Check duplicate
    let conn = crate::util::db()?;
    let exists: bool = conn
        .query_row(
            "SELECT COUNT(*) FROM wallets WHERE name = ?1",
            [&name],
            |row| row.get::<_, i64>(0),
        )
        .map(|c| c > 0)
        .unwrap_or(false);
    if exists {
        // Wipe secrets before bailing
        private_key.zeroize();
        if let Some(ref mut m) = mnemonic {
            m.zeroize();
        }
        return Err(format!("Wallet '{}' already exists.", name));
    }

    // Address collision check across existing wallets. SQLite's LOWER()
    // gives us case-insensitive comparison matching what `addresses_match`
    // does in the verification path below — same semantics in two places.
    let existing_with_same_address: Option<String> = conn
        .query_row(
            "SELECT name FROM wallets WHERE LOWER(address) = LOWER(?1)",
            [&address],
            |row| row.get::<_, String>(0),
        )
        .ok();
    if let Some(existing) = existing_with_same_address {
        private_key.zeroize();
        if let Some(ref mut m) = mnemonic {
            m.zeroize();
        }
        return Err(format!(
            "Address {} is already tracked as wallet '{}'. Use `wlt show {}`.",
            address, existing, existing
        ));
    }

    let tier = prompt_tier();
    let owner = prompt::ask("Owner", Some("personal"));
    crate::util::validate_owner(&owner)?;

    // Step 4: Key disposition. The "seed phrase only" option is only
    // shown when there's actually a seed (i.e. the import was via
    // mnemonic, not via raw private key). Without this gating the
    // user could pick "seed phrase only" with a raw-key import and
    // get a silent fallback to Software, which would lie about
    // where the key actually lives.
    //
    // If the user picks Bitwarden, we verify BW_SESSION is set BEFORE
    // saving the wallet record so we can fail loudly without leaving
    // an inconsistent state.
    let disposition = prompt::ask_key_disposition(mnemonic.is_some());
    let key_storage = match disposition {
        prompt::KeyDisposition::Software => KeyStorage::Software,
        prompt::KeyDisposition::Physical => {
            // Physical is only offered when has_seed=true above, so
            // mnemonic.is_some() must hold here. Use a defensive
            // assertion to make this invariant explicit; an unwrap
            // would be acceptable but the assertion gives a clearer
            // panic message if the prompt logic ever drifts.
            debug_assert!(
                mnemonic.is_some(),
                "Physical disposition picked without a seed — prompt should have hidden this option"
            );
            KeyStorage::SeedOnly
        }
        prompt::KeyDisposition::Bitwarden => {
            // Fail fast if BW isn't unlocked. We'd rather error here than
            // save a wallet record with key_storage=bitwarden and then
            // discover at push time that we have nothing to push.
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

    // Snapshot the address as a plain (non-zeroizing) String so we can
    // INSERT it locally after wiping the original. The original
    // `address` is the zeroizable buffer holding the derived address;
    // we copy the bytes here so the snapshot survives the zeroize call
    // below. Same for whether a mnemonic was provided.
    let wallet_addr_for_insert: String = address.as_str().to_string();
    let mnemonic_was_used: bool = mnemonic.is_some();

    // Step 5 (P1 reorder): if the key needs to live in Bitwarden, push
    // it FIRST. The BW write is the source of truth; the local INSERT
    // records that fact afterwards. If killed between push and INSERT,
    // BW still has the key and `wlt sync --pull` reconciles.
    let today = Local::now().date_naive();
    let now = Local::now().to_rfc3339();

    let bw_ids = if key_storage == KeyStorage::Bitwarden {
        use crate::model::{ChainFamily, Origin, Status, WalletType};
        let wallet = crate::model::Wallet {
            name: name.clone(),
            tier,
            wallet_type: WalletType::Eoa,
            chain_family: if is_solana {
                ChainFamily::Solana
            } else {
                ChainFamily::Evm
            },
            chains_deployed: Vec::new(),
            chains_planned: Vec::new(),
            address: address.clone(),
            owner: owner.clone(),
            status: Status::Active,
            origin: Origin::Imported,
            key_storage,
            threshold: None,
            signers: Vec::new(),
            identities: Vec::new(),
            tags: Vec::new(),
            journal: Vec::new(),
            created: today,
            last_audit: Some(today),
            seed_ref: None,
            env_var: None,
            accept_risk: None,
            safe_version: None,
            safe_salt_nonce: None,
            purpose: None,
            links: Vec::new(),
        };
        match crate::commands::sync::push_wallet_with_key(&wallet, private_key.clone()) {
            Ok(ids) => Some(ids),
            Err(e) => {
                // Wipe secrets before returning the error
                private_key.zeroize();
                address.zeroize();
                if let Some(ref mut m) = mnemonic {
                    m.zeroize();
                }
                return Err(format!("Failed to push key to Bitwarden: {}", e));
            }
        }
    } else {
        None
    };

    // Wipe secrets from memory now that BW has them (or we've decided
    // not to send them) — we don't touch the raw key after this point.
    private_key.zeroize();
    address.zeroize();
    if let Some(ref mut m) = mnemonic {
        m.zeroize();
    }

    // Step 6: Save wallet locally with the BW ids baked in (if pushed).
    let wallet_name = name.clone();
    let wallet_addr = wallet_addr_for_insert.clone();
    let wallet_owner = owner.clone();
    let tier_str = tier.to_string();
    let key_str = key_storage.to_string();
    let (bw_item_id_param, bw_folder_id_param, bw_rev_param, last_pushed_param) = match &bw_ids {
        Some((id, folder, rev)) => (
            Some(id.as_str()),
            Some(folder.as_str()),
            rev.as_deref(),
            Some(now.as_str()),
        ),
        None => (None, None, None, None),
    };

    if let Err(e) = conn.execute(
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
            wallet_name,
            tier_str,
            "eoa",
            if is_solana { "solana" } else { "evm" },
            "",
            "",
            wallet_addr,
            wallet_owner,
            "active",
            "imported",
            key_str,
            None::<String>,
            today.to_string(),
            today.to_string(),
            None::<String>,
            None::<String>,
            None::<String>,
            "",
            now,
            bw_item_id_param,
            bw_folder_id_param,
            bw_rev_param,
            last_pushed_param,
        ],
    ) {
        if let Some((id, _, _)) = &bw_ids {
            eprintln!(
                "warning: Bitwarden item written but local INSERT failed: {}\n\
                 BW item id: {} — run `wlt sync --pull --force` to reconcile.",
                e, id
            );
        }
        return Err(format!("Failed to insert wallet: {}", e));
    }

    let journal_text = if mnemonic_was_used {
        "Imported via seed phrase by wlt key import"
    } else {
        "Imported via private key by wlt key import"
    };

    conn.execute(
        "INSERT INTO journal (wallet_name, date, text, tx_hash, tx_chain)
         VALUES (?1, ?2, ?3, NULL, NULL)",
        rusqlite::params![name, today.to_string(), journal_text],
    )
    .map_err(|e| format!("Failed to insert journal entry: {}", e))?;

    let bw_pushed = bw_ids.is_some();

    println!();
    println!("{} {} imported", "✓".green().bold(), name.bold());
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

// ── Input readers ───────────────────────────────────────────────────

fn read_seed_and_derive() -> Result<(String, String, Option<String>), String> {
    println!();
    println!(
        "{}",
        "Paste seed phrase (12 or 24 words, space-separated), then press Enter:".bold()
    );
    print!("> ");
    io::stdout().flush().ok();

    let stdin = io::stdin();
    let mut line = String::new();
    let read_result = stdin.lock().read_line(&mut line);
    // Make `phrase` and zeroize `line` BEFORE checking the result so we
    // don't leak `line` on the error path.
    let mut phrase = line.trim().to_string();
    line.zeroize();
    read_result.map_err(|e| format!("Failed to read input: {}", e))?;

    // from_mnemonic might fail; if it does, wipe phrase before returning.
    let wallet_result = evm::from_mnemonic(&phrase);
    phrase.zeroize();
    let mut wallet = wallet_result?;
    let address = wallet.address.clone();
    let private_key = wallet.private_key.clone();
    let mnemonic = Some(wallet.mnemonic.clone());

    // Wipe the wallet struct's copies; we have our own now
    wallet.private_key.zeroize();
    wallet.mnemonic.zeroize();

    Ok((address, private_key, mnemonic))
}

fn read_key_and_derive() -> Result<(String, String, Option<String>), String> {
    println!();
    println!(
        "{}",
        "Paste private key (64 hex chars, with or without 0x), then press Enter:".bold()
    );
    print!("> ");
    io::stdout().flush().ok();

    let stdin = io::stdin();
    let mut line = String::new();
    let read_result = stdin.lock().read_line(&mut line);
    let mut hex_str = line.trim().to_string();
    line.zeroize();
    read_result.map_err(|e| format!("Failed to read input: {}", e))?;

    // from_private_key may fail; wipe hex_str regardless of outcome.
    let keypair_result = evm::from_private_key(&hex_str);
    hex_str.zeroize();
    let mut keypair = keypair_result?;
    let address = keypair.address.clone();
    let private_key = keypair.private_key.clone();

    keypair.private_key.zeroize();

    Ok((address, private_key, None))
}

fn read_sol_seed_and_derive() -> Result<(String, String, Option<String>), String> {
    println!();
    println!(
        "{}",
        "Paste seed phrase (12 or 24 words, space-separated), then press Enter:".bold()
    );
    print!("> ");
    io::stdout().flush().ok();

    let stdin = io::stdin();
    let mut line = String::new();
    let read_result = stdin.lock().read_line(&mut line);
    let mut phrase = line.trim().to_string();
    line.zeroize();
    read_result.map_err(|e| format!("Failed to read input: {}", e))?;

    let wallet_result = crate::chain::sol::from_mnemonic(&phrase);
    phrase.zeroize();
    let mut wallet = wallet_result?;
    let address = wallet.address.clone();
    let private_key = wallet.private_key.clone();
    let mnemonic = Some(wallet.mnemonic.clone());

    wallet.private_key.zeroize();
    wallet.mnemonic.zeroize();

    Ok((address, private_key, mnemonic))
}

fn read_sol_key_and_derive() -> Result<(String, String, Option<String>), String> {
    println!();
    println!(
        "{}",
        "Paste Solana private key (base58 encoded, 64 or 88 chars), then press Enter:".bold()
    );
    print!("> ");
    io::stdout().flush().ok();

    let stdin = io::stdin();
    let mut line = String::new();
    let read_result = stdin.lock().read_line(&mut line);
    let mut key_str = line.trim().to_string();
    line.zeroize();
    read_result.map_err(|e| format!("Failed to read input: {}", e))?;

    let keypair_result = crate::chain::sol::from_private_key(&key_str);
    key_str.zeroize();
    let mut keypair = keypair_result?;
    let address = keypair.address.clone();
    let private_key = keypair.private_key.clone();

    keypair.private_key.zeroize();

    Ok((address, private_key, None))
}

fn prompt_tier() -> Tier {
    let choice = prompt::ask_choice("Tier", &["vault", "warm", "hot", "burner"], Some(2));
    match choice.as_str() {
        "vault" => Tier::Vault,
        "warm" => Tier::Warm,
        "burner" => Tier::Burner,
        _ => Tier::Hot,
    }
}

// ── store / check ───────────────────────────────────────────────────

/// `wlt key store <name>` — accept a private key from stdin, verify it
/// matches the wallet's recorded address, and push it to Bitwarden in
/// the password field. The key is held in memory only long enough for
/// the BW push, then zeroized.
///
/// This is the recovery path for "I have a wallet tracked in wlt but
/// I never actually backed up the key to Bitwarden." It requires
/// `BW_SESSION` to be set so the push happens synchronously.
pub fn store(name: &str) -> Result<(), String> {
    let conn = crate::util::db()?;

    // Load the full wallet — we need it for the BW push later
    let wallet = load_wallet_for_store(&conn, name)?;
    let address = wallet.address.clone();

    println!("{}", "wlt key store".bold());
    println!();
    println!("Wallet: {}", name.cyan());
    println!("Address: {}", address);
    println!();
    println!(
        "{}",
        "Paste a private key to verify and push to Bitwarden. The key is".dimmed()
    );
    println!(
        "{}",
        "verified against this wallet's recorded address, then pushed to BW".dimmed()
    );
    println!(
        "{}",
        "in the password field of the wallet's item, then zeroized.".dimmed()
    );
    println!();

    // Fail fast if BW isn't unlocked — better to error here than after
    // the user has typed their key.
    if std::env::var("BW_SESSION")
        .map(|s| s.is_empty())
        .unwrap_or(true)
    {
        return Err("Storing a key in Bitwarden requires an unlocked vault. \
             Run: export BW_SESSION=$(bw unlock --raw) and try again."
            .to_string());
    }

    let is_solana = wallet.chain_family == crate::model::ChainFamily::Solana;

    if is_solana {
        println!(
            "{}",
            "Paste Solana private key (base58 encoded), then press Enter:".bold()
        );
    } else {
        println!(
            "{}",
            "Paste private key (64 hex chars, with or without 0x):".bold()
        );
    }
    print!("> ");
    std::io::Write::flush(&mut std::io::stdout()).ok();

    let mut line = String::new();
    let read_result = std::io::BufRead::read_line(&mut std::io::stdin().lock(), &mut line);
    let mut key_str = line.trim().to_string();
    line.zeroize();
    read_result.map_err(|e| format!("Failed to read input: {}", e))?;

    // Verify the key derives to the wallet's address.
    let (derived_address, private_key) = if is_solana {
        let result = crate::chain::sol::from_private_key(&key_str);
        key_str.zeroize();
        let mut kp = result?;
        let addr = kp.address.clone();
        let key = kp.private_key.clone();
        kp.private_key.zeroize();
        (addr, key)
    } else {
        let result = crate::chain::evm::from_private_key(&key_str);
        key_str.zeroize();
        let mut kp = result?;
        let addr = kp.address.clone();
        let key = kp.private_key.clone();
        kp.private_key.zeroize();
        (addr, key)
    };

    if !addresses_match(&derived_address, &address) {
        return Err(format!(
            "Key derives to {} but wallet '{}' is at {}. Mismatch.",
            derived_address, name, address
        ));
    }
    println!("{}", "✓ key matches wallet address".green());

    // Push the key synchronously, then record the new BW ids locally.
    let mut wallet_for_push = wallet;
    wallet_for_push.key_storage = KeyStorage::Bitwarden;
    let push_result =
        crate::commands::sync::push_wallet_with_key(&wallet_for_push, private_key.clone());
    let mut private_key = private_key;
    private_key.zeroize();
    let (bw_item_id, bw_folder_id, bw_revision_date) =
        push_result.map_err(|e| format!("Failed to push key to Bitwarden: {}", e))?;

    // BW now has the key durably. Update the local flag and IDs and
    // mark synced. If this UPDATE fails, BW already has the truth and
    // a `wlt sync --pull --force` will reconcile.
    let now = Local::now().to_rfc3339();
    if let Err(e) = conn.execute(
        "UPDATE wallets
            SET key_storage = 'bitwarden',
                updated_at = ?1,
                last_pushed_at = ?1,
                bw_item_id = ?2,
                bw_folder_id = ?3,
                bw_revision_date = ?4
          WHERE name = ?5",
        rusqlite::params![now, bw_item_id, bw_folder_id, bw_revision_date, name],
    ) {
        eprintln!(
            "warning: BW item written but local UPDATE failed: {}\n\
             BW item id: {} — run `wlt sync --pull --force` to reconcile.",
            e, bw_item_id
        );
        return Err(format!("Local UPDATE failed after BW push: {}", e));
    }

    let today = Local::now().date_naive().to_string();
    conn.execute(
        "INSERT INTO journal (wallet_name, date, text, tx_hash, tx_chain)
         VALUES (?1, ?2, ?3, NULL, NULL)",
        rusqlite::params![name, today, "Key stored in Bitwarden"],
    )
    .ok();

    println!();
    println!(
        "{} {} key stored in Bitwarden",
        "✓".green().bold(),
        name.bold()
    );
    Ok(())
}

/// Load a Wallet from the local DB by name. Used by `wlt key store`
/// to construct the BW item shape needed for `push_wallet_with_key`.
fn load_wallet_for_store(
    conn: &rusqlite::Connection,
    name: &str,
) -> Result<crate::model::Wallet, String> {
    use crate::model::{ChainFamily, Origin, Status, Tier, Wallet, WalletType};

    conn.query_row(
        "SELECT name, tier, wallet_type, chain_family, address, owner,
                status, origin, key_storage, threshold, created
         FROM wallets WHERE name = ?1",
        [name],
        |row| {
            let created_str: String = row.get(10)?;
            Ok(Wallet {
                name: row.get(0)?,
                tier: row.get::<_, String>(1)?.parse().unwrap_or(Tier::Hot),
                wallet_type: row.get::<_, String>(2)?.parse().unwrap_or(WalletType::Eoa),
                chain_family: row.get::<_, String>(3)?.parse().unwrap_or(ChainFamily::Evm),
                chains_deployed: Vec::new(),
                chains_planned: Vec::new(),
                address: row.get(4)?,
                owner: row.get(5)?,
                status: row.get::<_, String>(6)?.parse().unwrap_or(Status::Active),
                origin: row.get::<_, String>(7)?.parse().unwrap_or(Origin::Created),
                key_storage: row
                    .get::<_, String>(8)?
                    .parse()
                    .unwrap_or(crate::model::KeyStorage::None),
                threshold: row.get(9)?,
                signers: Vec::new(),
                identities: Vec::new(),
                tags: Vec::new(),
                journal: Vec::new(),
                created: chrono::NaiveDate::parse_from_str(&created_str, "%Y-%m-%d")
                    .unwrap_or_else(|_| chrono::Local::now().date_naive()),
                last_audit: None,
                seed_ref: None,
                env_var: None,
                accept_risk: None,
                safe_version: None,
                safe_salt_nonce: None,
                purpose: None,
                links: Vec::new(),
            })
        },
    )
    .map_err(|_| crate::util::wallet_not_found(conn, name))
}

/// `wlt key check [name]` — show key storage status for one wallet or all.
pub fn check(name: Option<String>) -> Result<(), String> {
    use colored::Colorize;
    let conn = crate::util::db()?;

    let query = match &name {
        Some(_) => "SELECT name, address, tier, status, key_storage, seed_ref FROM wallets WHERE name = ?1",
        None => "SELECT name, address, tier, status, key_storage, seed_ref FROM wallets ORDER BY tier, name",
    };

    let mut stmt = conn
        .prepare(query)
        .map_err(|e| format!("Query error: {}", e))?;

    let rows: Vec<(String, String, String, String, String, Option<String>)> = if let Some(n) = &name
    {
        stmt.query_map([n], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        })
        .map_err(|e| format!("Query error: {}", e))?
        .filter_map(|r| r.ok())
        .collect()
    } else {
        stmt.query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
            ))
        })
        .map_err(|e| format!("Query error: {}", e))?
        .filter_map(|r| r.ok())
        .collect()
    };

    if rows.is_empty() {
        eprintln!("No wallets found.");
        return Ok(());
    }

    println!("{}", "Key storage status:".bold());
    println!();

    let mut concerns = 0;
    for (wname, _addr, tier, status, key_storage, seed_ref) in &rows {
        let concern = is_concerning(tier, status, key_storage, seed_ref);
        if concern {
            concerns += 1;
        }
        let icon = if concern {
            "⚠".yellow()
        } else {
            "✓".green()
        };
        let storage_label = format_storage(key_storage);
        let backup = match seed_ref {
            Some(s) if !s.is_empty() => format!(" [seed: {}]", s).dimmed().to_string(),
            _ => String::new(),
        };
        println!(
            "  {} {:<20} {:<7} {} {}",
            icon,
            wname.cyan(),
            tier.dimmed(),
            storage_label,
            backup
        );
    }
    println!();
    if concerns > 0 {
        println!(
            "{} {} wallet{} need attention",
            "⚠".yellow(),
            concerns,
            if concerns == 1 { "" } else { "s" }
        );
    } else {
        println!("{} all wallets have key storage configured", "✓".green());
    }
    Ok(())
}

fn format_storage(key_storage: &str) -> colored::ColoredString {
    use colored::Colorize;
    match key_storage {
        "bitwarden" => "in Bitwarden".blue(),
        "software" => "wallet software".cyan(),
        "device" => "hardware device".green(),
        "seed-only" => "seed phrase only".yellow(),
        "none" => "none (multisig)".dimmed(),
        _ => key_storage.normal(),
    }
}

fn is_concerning(tier: &str, status: &str, key_storage: &str, seed_ref: &Option<String>) -> bool {
    if status == "compromised" || status == "retired" {
        return false;
    }
    // Vault wallets should have either physical seed backup or be a multisig
    if tier == "vault"
        && key_storage != "none"
        && key_storage != "seed-only"
        && seed_ref.as_deref().unwrap_or("").is_empty()
    {
        return true;
    }
    // Hot wallets should have SOMETHING configured
    if (tier == "hot" || tier == "warm") && key_storage == "none" {
        return true;
    }
    false
}

/// Compare two EVM addresses ignoring EIP-55 checksum case. The chain
/// treats addresses as case-insensitive; the checksum is only a typo
/// detection layer for human input. Two addresses with different casing
/// but the same lowercased form refer to the same on-chain account.
fn addresses_match(a: &str, b: &str) -> bool {
    a.to_lowercase() == b.to_lowercase()
}

/// `wlt key scan --target <address>` — check whether a target address
/// is derivable from a seed phrase at any of the common BIP-44
/// derivation paths.
///
/// Reads the seed phrase from stdin (same security model as import).
/// Derives addresses at:
///   - Accounts 0-99, index 0: m/44'/60'/N'/0/0  (MetaMask pattern)
///   - Account 0, indices 0-19: m/44'/60'/0'/0/N  (some wallets)
///
/// If the target address matches ANY derived address, reports the
/// exact path. This is a critical safety check: if a compromised
/// seed can derive your active wallets, those wallets are also
/// compromised.
pub fn scan(target: &str) -> Result<(), String> {
    use bip39::Mnemonic;

    println!("{}", "wlt key scan".bold());
    println!();
    println!(
        "{}",
        "Checks if a target address is derivable from a seed phrase.".dimmed()
    );
    println!(
        "{}",
        "Scans 120 BIP-44 derivation paths (accounts 0-99, indices 0-19).".dimmed()
    );
    println!();
    println!("Target: {}", target.cyan());
    println!();

    // Validate target looks like an EVM address.
    if !target.starts_with("0x") || target.len() != 42 {
        return Err(format!(
            "Target must be a 42-char EVM address (0x + 40 hex), got '{}'",
            target
        ));
    }

    // Read seed phrase from stdin.
    println!(
        "{}",
        "Paste the seed phrase (12 or 24 words), then press Enter:".bold()
    );
    print!("> ");
    io::stdout().flush().ok();

    let stdin = io::stdin();
    let mut line = String::new();
    let read_result = stdin.lock().read_line(&mut line);
    let mut phrase = line.trim().to_string();
    line.zeroize();
    read_result.map_err(|e| format!("Failed to read input: {}", e))?;

    // Parse and derive the seed. Zeroize phrase immediately after.
    let mnemonic =
        Mnemonic::parse(phrase.trim()).map_err(|e| format!("Invalid mnemonic: {}", e))?;
    phrase.zeroize();
    let seed: zeroize::Zeroizing<[u8; 64]> = zeroize::Zeroizing::new(mnemonic.to_seed(""));

    println!();
    println!("{}", "Scanning derivation paths...".dimmed());

    let mut matches: Vec<(String, String)> = Vec::new();
    let mut scanned = 0;

    // MetaMask pattern: increment account, index stays 0.
    // m/44'/60'/0'/0/0, m/44'/60'/1'/0/0, ..., m/44'/60'/99'/0/0
    for account in 0..100u32 {
        let path = format!("m/44'/60'/{}'/0/0", account);
        match evm::address_at_path(&seed, &path) {
            Ok(addr) => {
                scanned += 1;
                if addresses_match(&addr, target) {
                    matches.push((path, addr));
                }
            }
            Err(_) => continue,
        }
    }

    // Index pattern: account stays 0, increment index.
    // m/44'/60'/0'/0/0 (already checked above), m/44'/60'/0'/0/1, ..., m/44'/60'/0'/0/19
    for index in 1..20u32 {
        let path = format!("m/44'/60'/0'/0/{}", index);
        match evm::address_at_path(&seed, &path) {
            Ok(addr) => {
                scanned += 1;
                if addresses_match(&addr, target) {
                    matches.push((path, addr));
                }
            }
            Err(_) => continue,
        }
    }

    println!("  {} paths scanned", scanned);
    println!();

    if matches.is_empty() {
        println!(
            "{} {} is NOT derivable from this seed phrase",
            "✓".green().bold(),
            target.cyan()
        );
        println!("{}", "  (checked accounts 0-99 and indices 0-19)".dimmed());
        Ok(())
    } else {
        println!(
            "{}",
            "⚠ MATCH FOUND — this address IS derivable from the seed:"
                .red()
                .bold()
        );
        for (path, addr) in &matches {
            println!("  {} → {}", path.yellow(), addr.cyan());
        }
        println!();
        println!(
            "{}",
            "If this seed is compromised, this address is ALSO compromised."
                .red()
                .bold()
        );
        println!(
            "{}",
            "Move any funds and revoke any approvals immediately.".red()
        );
        Err(format!(
            "Target address {} is derivable from the provided seed at {} path{}",
            target,
            matches.len(),
            if matches.len() == 1 { "" } else { "s" }
        ))
    }
}
