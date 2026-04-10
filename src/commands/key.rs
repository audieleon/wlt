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
    stdin
        .lock()
        .read_line(&mut line)
        .map_err(|e| format!("Failed to read input: {}", e))?;

    let phrase = line.trim().to_string();
    line.zeroize();

    let mut wallet = evm::from_mnemonic(&phrase)?;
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
    stdin
        .lock()
        .read_line(&mut line)
        .map_err(|e| format!("Failed to read input: {}", e))?;

    let hex_str = line.trim().to_string();
    line.zeroize();

    let mut keypair = evm::from_private_key(&hex_str)?;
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

// ── Stubs for store/check (next iteration) ──────────────────────────

pub fn store(_name: &str) -> Result<(), String> {
    Err("wlt key store not yet implemented".to_string())
}

pub fn check(_name: Option<String>) -> Result<(), String> {
    Err("wlt key check not yet implemented".to_string())
}
