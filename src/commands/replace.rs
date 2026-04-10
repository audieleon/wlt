//! `wlt replace <name>` — retire an existing wallet and create a fresh
//! replacement that inherits the same owner, tier, and (for burners) the
//! env_var. Used when rotating burner keys.

use chrono::Local;
use colored::Colorize;
use zeroize::Zeroize;

use crate::chain::evm;
use crate::model::{KeyStorage, Tier};
use crate::prompt;
use crate::store::local;

pub fn run(name: &str) -> Result<(), String> {
    let conn = local::init_db().map_err(|e| format!("Database error: {}", e))?;

    // Load the existing wallet
    let row: (String, String, String, String, String, Option<String>) = conn
        .query_row(
            "SELECT name, owner, tier, chain_family, key_storage, env_var
             FROM wallets WHERE name = ?1",
            [name],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .map_err(|_| format!("Wallet '{}' not found.", name))?;

    let (old_name, owner, tier, chain_family, _key_storage, env_var) = row;

    if chain_family != "evm" {
        return Err(format!(
            "wlt replace currently only supports EVM wallets (got {})",
            chain_family
        ));
    }

    // Generate a fresh wallet
    let new_name = prompt::ask(
        "New wallet name",
        Some(&format!("{}-v2", strip_version_suffix(&old_name))),
    );
    let new_name = if new_name.is_empty() {
        format!("{}-v2", strip_version_suffix(&old_name))
    } else {
        new_name
    };

    // Check name not taken
    let exists: bool = conn
        .query_row(
            "SELECT COUNT(*) FROM wallets WHERE name = ?1",
            [&new_name],
            |row| row.get::<_, i64>(0),
        )
        .map(|c| c > 0)
        .unwrap_or(false);
    if exists {
        return Err(format!("Wallet '{}' already exists.", new_name));
    }

    // Generate fresh key based on whether the old one was a burner
    let tier_enum = parse_tier(&tier);
    let is_burner = matches!(tier_enum, Tier::Burner);

    let (address, mut private_key, mut mnemonic) = if is_burner {
        let kp = evm::generate_raw();
        let addr = kp.address.clone();
        let key = kp.private_key.clone();
        drop(kp);
        (addr, key, None)
    } else {
        let w = evm::generate_with_mnemonic();
        let addr = w.address.clone();
        let key = w.private_key.clone();
        let mnem = w.mnemonic.clone();
        drop(w);
        (addr, key, Some(mnem))
    };

    println!();
    println!("Replacement generated: {}", address.green());
    println!();

    // Display key/seed appropriately
    let key_storage = if is_burner {
        if let Some(ref env) = env_var {
            println!("  {}={}", env, private_key);
            println!();
            println!(
                "{}",
                "⚠ Copy your .env line now. The key will not be shown again.".yellow().bold()
            );
        }
        KeyStorage::Bitwarden
    } else {
        if let Some(ref m) = mnemonic {
            prompt::display_mnemonic_once(m);
        }
        prompt::display_key_once(&private_key);
        let disposition = prompt::ask_key_disposition();
        match disposition {
            prompt::KeyDisposition::Software => KeyStorage::Software,
            prompt::KeyDisposition::Physical => KeyStorage::SeedOnly,
            prompt::KeyDisposition::Bitwarden => KeyStorage::Bitwarden,
        }
    };

    // Wipe secrets
    private_key.zeroize();
    if let Some(ref mut m) = mnemonic {
        m.zeroize();
    }

    // Insert new wallet
    let today = Local::now().date_naive().to_string();
    let now = Local::now().to_rfc3339();

    conn.execute(
        "INSERT INTO wallets (
            name, tier, wallet_type, chain_family, chains_deployed, chains_planned,
            address, owner, status, origin, key_storage, threshold,
            created, last_audit, seed_ref, env_var, accept_risk, tags, updated_at
        ) VALUES (
            ?1, ?2, 'eoa', 'evm', '', '', ?3, ?4, 'active', 'created', ?5, NULL,
            ?6, ?6, NULL, ?7, NULL, '', ?8
        )",
        rusqlite::params![
            new_name,
            tier,
            address,
            owner,
            key_storage_str(&key_storage),
            today,
            env_var,
            now,
        ],
    )
    .map_err(|e| format!("Failed to insert replacement: {}", e))?;

    conn.execute(
        "INSERT INTO journal (wallet_name, date, text, tx_hash, tx_chain)
         VALUES (?1, ?2, ?3, NULL, NULL)",
        rusqlite::params![
            new_name,
            today,
            format!("Created as replacement for {}", old_name)
        ],
    )
    .ok();

    // Retire the old wallet and journal it
    conn.execute(
        "UPDATE wallets SET status = 'retired', updated_at = ?1 WHERE name = ?2",
        rusqlite::params![now, old_name],
    )
    .ok();
    conn.execute(
        "INSERT INTO journal (wallet_name, date, text, tx_hash, tx_chain)
         VALUES (?1, ?2, ?3, NULL, NULL)",
        rusqlite::params![
            old_name,
            today,
            format!("Retired and replaced by {}", new_name)
        ],
    )
    .ok();

    println!();
    println!(
        "{} {} created, {} retired",
        "✓".green().bold(),
        new_name.bold(),
        old_name.dimmed()
    );
    println!();
    println!("{}", "Run `wlt sync` to push to Bitwarden.".dimmed());

    Ok(())
}

fn strip_version_suffix(name: &str) -> String {
    // If name ends with -v<n>, strip it. So "foo-v2" → "foo", "foo-v10" → "foo".
    if let Some(idx) = name.rfind("-v") {
        let suffix = &name[idx + 2..];
        if !suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_digit()) {
            return name[..idx].to_string();
        }
    }
    name.to_string()
}

fn parse_tier(s: &str) -> Tier {
    match s {
        "vault" => Tier::Vault,
        "warm" => Tier::Warm,
        "burner" => Tier::Burner,
        _ => Tier::Hot,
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
