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
        // Non-burner replacements always go through generate_with_mnemonic
        // so a mnemonic is always present; pass has_seed=true to enable
        // the Physical option.
        if let Some(ref m) = mnemonic {
            prompt::display_mnemonic_once(m);
        }
        prompt::display_key_once(&private_key);
        let disposition = prompt::ask_key_disposition(mnemonic.is_some());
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

    // P1 reorder (carried forward to replace): if the new wallet's key
    // needs to live in Bitwarden, push it FIRST. Build a transient
    // Wallet struct just to feed push_wallet_with_key. If the push
    // fails, we return immediately with the key still in memory so
    // zeroize can clean up — no local state mutated yet.
    let today = Local::now().date_naive();
    let now = Local::now().to_rfc3339();
    let today_str = today.to_string();

    let bw_ids: Option<(String, String, Option<String>)> = if key_storage == KeyStorage::Bitwarden {
        use crate::model::{ChainFamily, Origin, Status, WalletType};
        let transient = crate::model::Wallet {
            name: new_name.clone(),
            tier: tier_enum,
            wallet_type: WalletType::Eoa,
            chain_family: ChainFamily::Evm,
            chains_deployed: Vec::new(),
            chains_planned: Vec::new(),
            address: address.clone(),
            owner: owner.clone(),
            status: Status::Active,
            origin: Origin::Created,
            key_storage,
            threshold: None,
            signers: Vec::new(),
            identities: Vec::new(),
            tags: Vec::new(),
            journal: Vec::new(),
            created: today,
            last_audit: Some(today),
            seed_ref: new_seed_ref.clone(),
            env_var: env_var.clone(),
            accept_risk: None,
            safe_version: None,
            safe_salt_nonce: None,
            purpose: None,
            links: Vec::new(),
        };
        match crate::commands::sync::push_wallet_with_key(&transient, private_key.clone()) {
            Ok(ids) => Some(ids),
            Err(e) => {
                private_key.zeroize();
                if let Some(ref mut m) = mnemonic {
                    m.zeroize();
                }
                return Err(format!(
                    "Failed to push replacement key to Bitwarden: {}",
                    e
                ));
            }
        }
    } else {
        None
    };

    // Wipe secrets — BW now has the key (if requested) and we won't
    // touch the raw bytes again.
    private_key.zeroize();
    if let Some(ref mut m) = mnemonic {
        m.zeroize();
    }

    // P6: wrap all local writes in a single transaction so a partial
    // failure leaves the old wallet intact and the new one un-inserted,
    // rather than a half-replaced state (e.g. new wallet exists but
    // old wasn't retired, or new journal entry exists for a wallet
    // that's missing the corresponding row).
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| format!("Failed to begin replace transaction: {}", e))?;

    let (bw_item_id_param, bw_folder_id_param, bw_rev_param, last_pushed_param) = match &bw_ids {
        Some((id, folder, rev)) => (
            Some(id.as_str()),
            Some(folder.as_str()),
            rev.as_deref(),
            Some(now.as_str()),
        ),
        None => (None, None, None, None),
    };

    if let Err(e) = tx.execute(
        "INSERT INTO wallets (
            name, tier, wallet_type, chain_family, chains_deployed, chains_planned,
            address, owner, status, origin, key_storage, threshold,
            created, last_audit, seed_ref, env_var, accept_risk, tags, updated_at,
            bw_item_id, bw_folder_id, bw_revision_date, last_pushed_at
        ) VALUES (
            ?1, ?2, 'eoa', 'evm', '', '', ?3, ?4, 'active', 'created', ?5, NULL,
            ?6, ?6, ?7, ?8, NULL, ?9, ?10, ?11, ?12, ?13, ?14
        )",
        rusqlite::params![
            new_name,
            tier,
            address,
            owner,
            key_storage.to_string(),
            today_str,
            new_seed_ref,
            env_var,
            tags, // carry tags forward to the replacement
            now,
            bw_item_id_param,
            bw_folder_id_param,
            bw_rev_param,
            last_pushed_param,
        ],
    ) {
        if let Some((id, _, _)) = &bw_ids {
            eprintln!(
                "warning: BW item written but local INSERT failed: {}\n\
                 BW item id: {} — run `wlt sync --pull --force` to reconcile.",
                e, id
            );
        }
        return Err(format!("Failed to insert replacement: {}", e));
    }

    // Copy identities from old wallet to the new one — these are
    // typically tied to the on-chain address, but if the user is
    // rotating keys for a wallet that has an ENS name pointed at it,
    // they'll usually want to update the ENS reverse record manually
    // anyway. We carry the metadata forward so the records aren't lost.
    tx.execute(
        "INSERT OR IGNORE INTO identities (wallet_name, identity_type, value, expires)
         SELECT ?1, identity_type, value, expires FROM identities WHERE wallet_name = ?2",
        rusqlite::params![new_name, old_name],
    )
    .map_err(|e| format!("Failed to copy identities: {}", e))?;

    tx.execute(
        "INSERT INTO journal (wallet_name, date, text, tx_hash, tx_chain)
         VALUES (?1, ?2, ?3, NULL, NULL)",
        rusqlite::params![
            new_name,
            today_str,
            format!("Created as replacement for {}", old_name)
        ],
    )
    .map_err(|e| format!("Failed to journal replacement: {}", e))?;

    // Retire the old wallet and journal it
    tx.execute(
        "UPDATE wallets SET status = 'retired', updated_at = ?1 WHERE name = ?2",
        rusqlite::params![now, old_name],
    )
    .map_err(|e| format!("Failed to retire old wallet: {}", e))?;
    tx.execute(
        "INSERT INTO journal (wallet_name, date, text, tx_hash, tx_chain)
         VALUES (?1, ?2, ?3, NULL, NULL)",
        rusqlite::params![
            old_name,
            today_str,
            format!("Retired and replaced by {}", new_name)
        ],
    )
    .map_err(|e| format!("Failed to journal retirement: {}", e))?;

    tx.commit()
        .map_err(|e| format!("Failed to commit replace: {}", e))?;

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
