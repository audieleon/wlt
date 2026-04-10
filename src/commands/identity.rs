//! `wlt identity` family — manage on-chain identities (ENS, Farcaster, Lens, etc.)
//! attached to a wallet.

use chrono::{Local, NaiveDate};
use colored::Colorize;

use crate::store::local;

pub fn add(
    wallet: &str,
    identity_type: &str,
    value: &str,
    expires: Option<String>,
) -> Result<(), String> {
    let conn = local::init_db().map_err(|e| format!("Database error: {}", e))?;

    // Verify wallet exists
    let exists: bool = conn
        .query_row(
            "SELECT COUNT(*) FROM wallets WHERE name = ?1",
            [wallet],
            |row| row.get::<_, i64>(0),
        )
        .map(|c| c > 0)
        .unwrap_or(false);
    if !exists {
        return Err(format!("Wallet '{}' not found.", wallet));
    }

    // Validate expiry date if provided
    let expires_str = if let Some(s) = expires {
        let _ = NaiveDate::parse_from_str(&s, "%Y-%m-%d")
            .map_err(|e| format!("Invalid expiry date (expected YYYY-MM-DD): {}", e))?;
        Some(s)
    } else {
        None
    };

    // Upsert: replace existing identity of the same type
    conn.execute(
        "INSERT INTO identities (wallet_name, identity_type, value, expires)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(wallet_name, identity_type) DO UPDATE SET
             value = excluded.value,
             expires = excluded.expires",
        rusqlite::params![wallet, identity_type, value, expires_str],
    )
    .map_err(|e| format!("Failed to add identity: {}", e))?;

    // Bump wallet updated_at and add a journal entry
    let now = Local::now().to_rfc3339();
    conn.execute(
        "UPDATE wallets SET updated_at = ?1 WHERE name = ?2",
        rusqlite::params![now, wallet],
    )
    .ok();
    let today = Local::now().date_naive().to_string();
    conn.execute(
        "INSERT INTO journal (wallet_name, date, text, tx_hash, tx_chain)
         VALUES (?1, ?2, ?3, NULL, NULL)",
        rusqlite::params![
            wallet,
            today,
            format!("Identity {} = {} added", identity_type, value)
        ],
    )
    .ok();

    println!(
        "{} {} → {} = {}",
        "✓".green(),
        wallet.bold(),
        identity_type.cyan(),
        value
    );
    println!();
    println!("{}", "Run `wlt sync` to push to Bitwarden.".dimmed());
    Ok(())
}

pub fn remove(wallet: &str, identity_type: &str) -> Result<(), String> {
    let conn = local::init_db().map_err(|e| format!("Database error: {}", e))?;

    let rows = conn
        .execute(
            "DELETE FROM identities WHERE wallet_name = ?1 AND identity_type = ?2",
            [wallet, identity_type],
        )
        .map_err(|e| format!("Failed to remove identity: {}", e))?;

    if rows == 0 {
        return Err(format!("No {} identity on wallet '{}'.", identity_type, wallet));
    }

    println!(
        "{} {} {} removed",
        "✓".green(),
        wallet.bold(),
        identity_type.dimmed()
    );
    println!();
    println!("{}", "Run `wlt sync` to push to Bitwarden.".dimmed());
    Ok(())
}

pub fn list() -> Result<(), String> {
    let conn = local::init_db().map_err(|e| format!("Database error: {}", e))?;

    let mut stmt = conn
        .prepare(
            "SELECT i.wallet_name, i.identity_type, i.value, i.expires, w.address
             FROM identities i
             JOIN wallets w ON w.name = i.wallet_name
             ORDER BY i.wallet_name, i.identity_type",
        )
        .map_err(|e| format!("Query error: {}", e))?;

    let rows: Vec<(String, String, String, Option<String>, String)> = stmt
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
        println!("No identities tracked.");
        println!();
        println!(
            "{}",
            "Add one with: wlt identity add <wallet> ens <name>.eth".dimmed()
        );
        return Ok(());
    }

    println!("{}", "Identities:".bold());
    println!();
    for (wallet, identity_type, value, expires, address) in &rows {
        let exp = expires
            .as_deref()
            .map(|e| format!(" (expires {})", e))
            .unwrap_or_default();
        println!(
            "  {} {} {}{}",
            wallet.cyan().bold(),
            identity_type.dimmed(),
            value,
            exp.yellow()
        );
        println!("    {}", address.dimmed());
    }
    println!();
    println!("{} identit{}", rows.len(), if rows.len() == 1 { "y" } else { "ies" });
    Ok(())
}
