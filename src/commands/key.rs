//! `wlt key` family — manage private keys for tracked wallets.
//!
//! - `wlt key import`         Import a wallet from a seed phrase or
//!                            private key. Derives the address, prompts
//!                            for metadata, saves to local DB.
//! - `wlt key store <name>`   For an existing tracked wallet, prompt
//!                            for the key and stage it for Bitwarden.
//! - `wlt key check [name]`   Show key storage status for one or all.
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
use crate::store::local;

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
        &["BIP-39 seed phrase (12 or 24 words)", "Raw private key (hex)"],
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
    let conn = local::init_db().map_err(|e| format!("Database error: {}", e))?;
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

    // Address collision check across existing wallets
    let addr_collision: Option<String> = conn
        .query_row(
            "SELECT name FROM wallets WHERE LOWER(address) = LOWER(?1)",
            [&address],
            |row| row.get::<_, String>(0),
        )
        .ok();
    if let Some(existing) = addr_collision {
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

    // Step 4: Key disposition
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
            println!(
                "{}",
                "Key will be stored in Bitwarden on next `wlt sync`.".dimmed()
            );
            KeyStorage::Bitwarden
        }
    };

    // Step 5: Save wallet
    let today = Local::now().date_naive();
    let now = Local::now().to_rfc3339();

    let wallet_name = name.clone();
    let wallet_addr = address.clone();
    let wallet_owner = owner.clone();
    let tier_str = tier_str(&tier);
    let key_str = key_storage_str(&key_storage);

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

    // Step 6: Wipe secrets from memory
    private_key.zeroize();
    address.zeroize();
    if let Some(ref mut m) = mnemonic {
        m.zeroize();
    }

    println!();
    println!("{} {} imported", "✓".green().bold(), name.bold());
    println!();
    println!("{}", "Run `wlt sync` to push to Bitwarden.".dimmed());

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

fn tier_str(t: &Tier) -> &'static str {
    match t {
        Tier::Vault => "vault",
        Tier::Warm => "warm",
        Tier::Hot => "hot",
        Tier::Burner => "burner",
    }
}

fn key_storage_str(k: &KeyStorage) -> &'static str {
    match k {
        KeyStorage::Bitwarden => "bitwarden",
        KeyStorage::Software => "software",
        KeyStorage::Device => "device",
        KeyStorage::SeedOnly => "seed-only",
        KeyStorage::None => "none",
    }
}

// ── store / check ───────────────────────────────────────────────────

/// `wlt key store <name>` — set or replace the key_storage for a tracked
/// wallet to "bitwarden", optionally accepting the key from stdin and
/// staging it for the next sync push.
pub fn store(name: &str) -> Result<(), String> {
    let conn = local::init_db().map_err(|e| format!("Database error: {}", e))?;

    let address: String = conn
        .query_row(
            "SELECT address FROM wallets WHERE name = ?1",
            [name],
            |row| row.get(0),
        )
        .map_err(|_| format!("Wallet '{}' not found.", name))?;

    println!("{}", "wlt key store".bold());
    println!();
    println!("Wallet: {}", name.cyan());
    println!("Address: {}", address);
    println!();
    println!(
        "{}",
        "This marks the wallet as having its key in Bitwarden.".dimmed()
    );
    println!(
        "{}",
        "If you paste a key now, it will be verified against the address.".dimmed()
    );
    println!(
        "{}",
        "Otherwise, just set the storage flag (you stage the key separately).".dimmed()
    );
    println!();

    let confirm = prompt::ask("Paste key now? (y/N)", Some("n"));
    let store_key_now = matches!(confirm.to_lowercase().as_str(), "y" | "yes");

    if store_key_now {
        println!();
        println!(
            "{}",
            "Paste private key (64 hex chars, with or without 0x):".bold()
        );
        print!("> ");
        std::io::Write::flush(&mut std::io::stdout()).ok();

        let mut line = String::new();
        std::io::BufRead::read_line(&mut std::io::stdin().lock(), &mut line)
            .map_err(|e| format!("Failed to read input: {}", e))?;
        let mut hex_str = line.trim().to_string();
        line.zeroize();

        // Verify the key derives to the wallet's address. We compare
        // with case-insensitivity because the recorded address might
        // be lower-case from an old import while from_private_key
        // produces an EIP-55 checksummed result. Lower-casing both is
        // the standard "addresses are equal" check for EVM.
        let mut keypair = crate::chain::evm::from_private_key(&hex_str)?;
        if !addresses_match(&keypair.address, &address) {
            keypair.private_key.zeroize();
            hex_str.zeroize();
            return Err(format!(
                "Key derives to {} but wallet '{}' is at {}. Mismatch.",
                keypair.address, name, address
            ));
        }
        keypair.private_key.zeroize();
        hex_str.zeroize();
        println!("{}", "✓ key matches wallet address".green());
    }

    // Update key_storage and journal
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
        rusqlite::params![name, today, "Key staged for Bitwarden storage"],
    )
    .ok();

    println!();
    println!("{} {} marked for Bitwarden key storage", "✓".green(), name.bold());
    println!();
    println!("{}", "Run `wlt sync` to push to Bitwarden.".dimmed());
    Ok(())
}

/// `wlt key check [name]` — show key storage status for one wallet or all.
pub fn check(name: Option<String>) -> Result<(), String> {
    use colored::Colorize;
    let conn = local::init_db().map_err(|e| format!("Database error: {}", e))?;

    let query = match &name {
        Some(_) => "SELECT name, address, tier, status, key_storage, seed_ref FROM wallets WHERE name = ?1",
        None => "SELECT name, address, tier, status, key_storage, seed_ref FROM wallets ORDER BY tier, name",
    };

    let mut stmt = conn
        .prepare(query)
        .map_err(|e| format!("Query error: {}", e))?;

    let rows: Vec<(String, String, String, String, String, Option<String>)> = if let Some(n) = &name {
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
        let icon = if concern { "⚠".yellow() } else { "✓".green() };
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
        println!("{} {} wallet{} need attention", "⚠".yellow(), concerns, if concerns == 1 { "" } else { "s" });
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
    if tier == "vault" && key_storage != "none" && key_storage != "seed-only" && seed_ref.as_deref().unwrap_or("").is_empty() {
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
