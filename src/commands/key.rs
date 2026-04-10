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

    // Step 1: What kind of input?
    let kind = prompt::ask_choice(
        "What are you importing?",
        &[
            "BIP-39 seed phrase (12 or 24 words)",
            "Raw private key (hex)",
        ],
        Some(0),
    );

    // Step 2: Read secret from stdin
    let (mut address, mut private_key, mut mnemonic) = match kind.as_str() {
        "BIP-39 seed phrase (12 or 24 words)" => read_seed_and_derive()?,
        "Raw private key (hex)" => read_key_and_derive()?,
        _ => unreachable!(),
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

    // Step 4: Key disposition. If the user picks Bitwarden, we need
    // to verify BW_SESSION is set BEFORE saving the wallet record so we
    // can fail loudly without leaving an inconsistent state.
    let disposition = prompt::ask_key_disposition();
    let key_storage = match disposition {
        prompt::KeyDisposition::Software => KeyStorage::Software,
        prompt::KeyDisposition::Physical => {
            if mnemonic.is_some() {
                KeyStorage::SeedOnly
            } else {
                KeyStorage::Software // raw key without seed → user keeps it
            }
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
                return Err(
                    "Storing the key in Bitwarden requires an unlocked vault. \
                     Run: export BW_SESSION=$(bw unlock --raw) and try again."
                        .to_string(),
                );
            }
            KeyStorage::Bitwarden
        }
    };

    // Step 5: Save wallet
    let today = Local::now().date_naive();
    let now = Local::now().to_rfc3339();

    let wallet_name = name.clone();
    let wallet_addr = address.clone();
    let wallet_owner = owner.clone();
    let tier_str = tier.to_string();
    let key_str = key_storage.to_string();

    conn.execute(
        "INSERT INTO wallets (
            name, tier, wallet_type, chain_family, chains_deployed, chains_planned,
            address, owner, status, origin, key_storage, threshold,
            created, last_audit, seed_ref, env_var, accept_risk, tags, updated_at
        ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12,
            ?13, ?14, ?15, ?16, ?17, ?18, ?19
        )",
        rusqlite::params![
            wallet_name,
            tier_str,
            "eoa",
            "evm",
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
        ],
    )
    .map_err(|e| format!("Failed to insert wallet: {}", e))?;

    let journal_text = if mnemonic.is_some() {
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

    // Step 6: If the user picked Bitwarden storage, push the key NOW
    // before zeroizing. This is the critical fix for the bug where
    // keys were lost between import and a future sync.
    let bw_pushed = if key_storage == KeyStorage::Bitwarden {
        // Build a Wallet struct in memory just for the push helper.
        // This is a minimal version with the fields the BW serializer needs.
        use crate::model::{ChainFamily, Origin, Status, WalletType};
        let wallet = crate::model::Wallet {
            name: name.clone(),
            tier,
            wallet_type: WalletType::Eoa,
            chain_family: ChainFamily::Evm,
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
        };
        match crate::commands::sync::push_wallet_with_key(&wallet, private_key.clone()) {
            Ok(()) => true,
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
        false
    };

    // Step 7: Wipe secrets from memory
    private_key.zeroize();
    address.zeroize();
    if let Some(ref mut m) = mnemonic {
        m.zeroize();
    }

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
        return Err(
            "Storing a key in Bitwarden requires an unlocked vault. \
             Run: export BW_SESSION=$(bw unlock --raw) and try again."
                .to_string(),
        );
    }

    println!(
        "{}",
        "Paste private key (64 hex chars, with or without 0x):".bold()
    );
    print!("> ");
    std::io::Write::flush(&mut std::io::stdout()).ok();

    let mut line = String::new();
    let read_result = std::io::BufRead::read_line(&mut std::io::stdin().lock(), &mut line);
    let mut hex_str = line.trim().to_string();
    line.zeroize();
    read_result.map_err(|e| format!("Failed to read input: {}", e))?;

    // Verify the key derives to the wallet's address.
    let keypair_result = crate::chain::evm::from_private_key(&hex_str);
    hex_str.zeroize();
    let mut keypair = keypair_result?;
    if !addresses_match(&keypair.address, &address) {
        keypair.private_key.zeroize();
        return Err(format!(
            "Key derives to {} but wallet '{}' is at {}. Mismatch.",
            keypair.address, name, address
        ));
    }
    println!("{}", "✓ key matches wallet address".green());

    let private_key = keypair.private_key.clone();
    keypair.private_key.zeroize();

    // Push the key synchronously. This is the critical fix — the
    // previous version updated the flag but never persisted the key.
    let mut wallet_for_push = wallet;
    wallet_for_push.key_storage = KeyStorage::Bitwarden;
    let push_result =
        crate::commands::sync::push_wallet_with_key(&wallet_for_push, private_key.clone());
    let mut private_key = private_key;
    private_key.zeroize();
    push_result.map_err(|e| format!("Failed to push key to Bitwarden: {}", e))?;

    // Now that the key is in BW, update the local flag and journal
    let now = Local::now().to_rfc3339();
    conn.execute(
        "UPDATE wallets SET key_storage = 'bitwarden', updated_at = ?1 WHERE name = ?2",
        rusqlite::params![now, name],
    )
    .map_err(|e| format!("Failed to update wallet: {}", e))?;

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
                wallet_type: row
                    .get::<_, String>(2)?
                    .parse()
                    .unwrap_or(WalletType::Eoa),
                chain_family: row
                    .get::<_, String>(3)?
                    .parse()
                    .unwrap_or(ChainFamily::Evm),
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
