//! `wlt replace <name>` — retire an existing wallet and create a fresh
//! replacement that inherits the same owner, tier, and (for burners) the
//! env_var. Used when rotating burner keys.

use chrono::Local;
use colored::Colorize;
use zeroize::Zeroize;

use crate::chain::evm;
use crate::model::{KeyStorage, Tier};
use crate::prompt;

pub fn run(name: &str) -> Result<(), String> {
    let conn = crate::util::db()?;

    // Load the existing wallet's full metadata so we can carry it over
    let row: (
        String,
        String,
        String,
        String,
        String,
        Option<String>,
        String,
    ) = conn
        .query_row(
            "SELECT name, owner, tier, chain_family, key_storage, env_var, tags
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
                    row.get(6)?,
                ))
            },
        )
        .map_err(|_| crate::util::wallet_not_found(&conn, name))?;

    let (old_name, owner, tier, chain_family, _key_storage, env_var, tags) = row;

    if chain_family != "evm" {
        return Err(format!(
            "wlt replace currently only supports EVM wallets (got {})",
            chain_family
        ));
    }

    // Generate a fresh wallet. Default name increments any existing -vN
    // suffix so consecutive replacements produce v2, v3, v4 instead of
    // colliding on v2 forever.
    let suggested = next_version_name(&old_name);
    let new_name = prompt::ask("New wallet name", Some(&suggested));
    let new_name = if new_name.is_empty() {
        suggested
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
    let tier_enum: Tier = tier.parse().unwrap_or(Tier::Hot);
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
    let (key_storage, new_seed_ref) = if is_burner {
        if let Some(ref env) = env_var {
            println!("  {}={}", env, private_key);
            println!();
            println!(
                "{}",
                "⚠ Copy your .env line now. The key will not be shown again."
                    .yellow()
                    .bold()
            );
        }
        (KeyStorage::Bitwarden, None)
    } else {
        if let Some(ref m) = mnemonic {
            prompt::display_mnemonic_once(m);
        }
        prompt::display_key_once(&private_key);
        let disposition = prompt::ask_key_disposition();
        let storage = match disposition {
            prompt::KeyDisposition::Software => KeyStorage::Software,
            prompt::KeyDisposition::Physical => KeyStorage::SeedOnly,
            prompt::KeyDisposition::Bitwarden => KeyStorage::Bitwarden,
        };
        // Prompt for a fresh seed_ref since the new wallet has a new
        // mnemonic. The replacement wallet's backup location is almost
        // certainly different from the old one (you wouldn't keep two
        // different keys on the same metal plate).
        let seed_ref_input = prompt::ask("Where did you store the seed phrase? (optional)", None);
        let seed_ref = if seed_ref_input.is_empty() {
            None
        } else {
            Some(seed_ref_input)
        };
        (storage, seed_ref)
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
            ?6, ?6, ?7, ?8, NULL, ?9, ?10
        )",
        rusqlite::params![
            new_name,
            tier,
            address,
            owner,
            key_storage.to_string(),
            today,
            new_seed_ref,
            env_var,
            tags, // carry tags forward to the replacement
            now,
        ],
    )
    .map_err(|e| format!("Failed to insert replacement: {}", e))?;

    // Copy identities from old wallet to the new one — these are
    // typically tied to the on-chain address, but if the user is
    // rotating keys for a wallet that has an ENS name pointed at it,
    // they'll usually want to update the ENS reverse record manually
    // anyway. We carry the metadata forward so the records aren't lost.
    conn.execute(
        "INSERT OR IGNORE INTO identities (wallet_name, identity_type, value, expires)
         SELECT ?1, identity_type, value, expires FROM identities WHERE wallet_name = ?2",
        rusqlite::params![new_name, old_name],
    )
    .ok();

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
    crate::util::print_sync_hint();

    Ok(())
}

/// Compute the next version name for a wallet. Examples:
///   "foo"      → "foo-v2"
///   "foo-v2"   → "foo-v3"
///   "foo-v10"  → "foo-v11"
///   "foo-v"    → "foo-v-v2"   (the trailing -v isn't a version)
fn next_version_name(name: &str) -> String {
    if let Some(idx) = name.rfind("-v") {
        let suffix = &name[idx + 2..];
        if !suffix.is_empty() && suffix.chars().all(|c| c.is_ascii_digit()) {
            if let Ok(n) = suffix.parse::<u32>() {
                return format!("{}-v{}", &name[..idx], n + 1);
            }
        }
    }
    format!("{}-v2", name)
}

#[cfg(test)]
mod tests {
    use super::next_version_name;

    #[test]
    fn next_version_increments() {
        assert_eq!(next_version_name("foo"), "foo-v2");
        assert_eq!(next_version_name("foo-v2"), "foo-v3");
        assert_eq!(next_version_name("foo-v10"), "foo-v11");
        assert_eq!(next_version_name("foo-v99"), "foo-v100");
    }

    #[test]
    fn next_version_handles_non_version_suffix() {
        // -v alone isn't a version
        assert_eq!(next_version_name("foo-v"), "foo-v-v2");
        // Trailing letters after -v aren't a version
        assert_eq!(next_version_name("foo-vault"), "foo-vault-v2");
    }
}
