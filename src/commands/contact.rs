//! `wlt contact` family — manage known external addresses (exchange deposits,
//! team members, etc.) that aren't your wallets but you want to recognize.

use chrono::Local;
use colored::Colorize;

use crate::store::bitwarden as bw;

pub fn add(name: &str, address: &str, label: Option<String>) -> Result<(), String> {
    let conn = crate::util::db()?;

    if address.is_empty() {
        return Err("Address is required.".to_string());
    }

    // Detect chain family from the address shape — and reject anything
    // that doesn't match a known shape so we don't silently store garbage.
    let chain_family = if address.starts_with("0x") && address.len() == 42 {
        if !address[2..].chars().all(|c| c.is_ascii_hexdigit()) {
            return Err("Invalid EVM address: contains non-hex characters".to_string());
        }
        "evm"
    } else if address.len() >= 32 && address.len() <= 44 {
        const B58: &str = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
        if !address.chars().all(|c| B58.contains(c)) {
            return Err("Invalid Solana address: contains non-base58 characters".to_string());
        }
        "solana"
    } else {
        return Err(format!(
            "Address doesn't look like EVM (0x + 40 hex) or Solana (32-44 base58): {}",
            address
        ));
    };

    let label_val = label.unwrap_or_default();
    let today = Local::now().date_naive().to_string();
    let now = Local::now().to_rfc3339();

    // Explicitly NULL out last_pushed_at on conflict so the dirty
    // detector (`updated_at > last_pushed_at`) sees the row as dirty
    // even if updated_at and last_pushed_at land in the same RFC3339
    // second. Without this, an edge race could let an updated contact
    // remain "clean" and skip the next sync push.
    conn.execute(
        "INSERT INTO contacts (name, address, label, chain_family, added, tags, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, '', ?6)
         ON CONFLICT(name) DO UPDATE SET
             address = excluded.address,
             label = excluded.label,
             chain_family = excluded.chain_family,
             updated_at = excluded.updated_at,
             last_pushed_at = NULL",
        rusqlite::params![name, address, label_val, chain_family, today, now],
    )
    .map_err(|e| format!("Failed to add contact: {}", e))?;

    println!("{} contact {} added", "✓".green(), name.bold());
    println!("  {}", address.cyan());
    if !label_val.is_empty() {
        println!("  {}", label_val.dimmed());
    }
    crate::util::print_sync_hint();
    Ok(())
}

pub fn remove(name: &str) -> Result<(), String> {
    let conn = crate::util::db()?;

    // Look up the BW item id so we can also delete it from Bitwarden
    // (matching `wlt rm` semantics — without this, the next pull would
    // resurrect the contact). The lookup also serves as the existence
    // check; if no row is returned, the contact doesn't exist.
    let bw_item_id: Option<String> = match conn.query_row(
        "SELECT bw_item_id FROM contacts WHERE name = ?1",
        [name],
        |row| row.get::<_, Option<String>>(0),
    ) {
        Ok(id) => id,
        Err(_) => return Err(format!("Contact '{}' not found.", name)),
    };

    // If the contact is in Bitwarden, propagate the delete first.
    // Hold the process write lock so a concurrent `wlt sync --push`
    // can't observe a half-deleted state.
    if let Some(id) = bw_item_id.as_deref().filter(|s| !s.is_empty()) {
        let _lock = crate::util::WriteLock::acquire()?;
        let session = std::env::var("BW_SESSION").unwrap_or_default();
        if session.is_empty() || bw::get_status() != bw::BwStatus::Unlocked {
            return Err(format!(
                "Bitwarden session required to delete remote item for contact {}.\n\
                 Run: export BW_SESSION=$(bw unlock --raw) and try again.",
                name
            ));
        }
        bw::delete_item(&session, id)
            .map_err(|e| format!("Failed to delete Bitwarden contact item {}: {}", id, e))?;
        bw::sync_vault(&session).ok();
        println!(
            "  {} Bitwarden contact item {} moved to trash",
            "✓".dimmed(),
            name
        );
    }

    let rows = conn
        .execute("DELETE FROM contacts WHERE name = ?1", [name])
        .map_err(|e| format!("Failed to remove contact: {}", e))?;

    if rows == 0 {
        return Err(format!("Contact '{}' not found.", name));
    }
    println!("{} contact {} removed", "✓".green(), name.bold());
    Ok(())
}

pub fn list() -> Result<(), String> {
    let conn = crate::util::db()?;

    let mut stmt = conn
        .prepare("SELECT name, address, label, chain_family, added FROM contacts ORDER BY name")
        .map_err(|e| format!("Query error: {}", e))?;

    let rows: Vec<(String, String, String, String, String)> = stmt
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
            ))
        })
        .map_err(|e| format!("Query error: {}", e))?
        .filter_map(|r| r.ok())
        .collect();

    if rows.is_empty() {
        println!("No contacts tracked.");
        println!();
        println!(
            "{}",
            "Add one with: wlt contact add coinbase 0x... --label \"deposit address\"".dimmed()
        );
        return Ok(());
    }

    println!("{}", "Contacts:".bold());
    println!();
    for (name, address, label, chain_family, added) in &rows {
        println!(
            "  {} {}",
            name.cyan().bold(),
            format!("({})", chain_family).dimmed()
        );
        println!("    {}", address);
        if !label.is_empty() {
            println!("    {}", label.dimmed());
        }
        println!("    {} {}", "added:".dimmed(), added.dimmed());
    }
    println!();
    println!(
        "{} contact{}",
        rows.len(),
        if rows.len() == 1 { "" } else { "s" }
    );
    Ok(())
}
