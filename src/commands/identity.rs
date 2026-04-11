//! `wlt identity` family — manage on-chain identities (ENS, Farcaster, Lens, etc.)
//! attached to a wallet.

use chrono::{Local, NaiveDate};
use colored::Colorize;

pub fn add(
    wallet: &str,
    identity_type: &str,
    value: &str,
    expires: Option<String>,
) -> Result<(), String> {
    let conn = crate::util::db()?;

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
        return Err(crate::util::wallet_not_found(&conn, wallet));
    }

    // Validate expiry date if provided
    let expires_str = if let Some(s) = expires {
        let _ = NaiveDate::parse_from_str(&s, "%Y-%m-%d")
            .map_err(|e| format!("Invalid expiry date (expected YYYY-MM-DD): {}", e))?;
        Some(s)
    } else {
        None
    };

    // P6: wrap identity upsert, dirty bump, and journal in one
    // transaction so partial failures can't leave the dirty counter
    // wrong or the audit trail missing. P7: bubble bump/journal errors
    // instead of silently .ok()-ing them.
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| format!("Failed to begin identity-add transaction: {}", e))?;

    tx.execute(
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
    tx.execute(
        "UPDATE wallets SET updated_at = ?1 WHERE name = ?2",
        rusqlite::params![now, wallet],
    )
    .map_err(|e| format!("Failed to bump updated_at: {}", e))?;

    let today = Local::now().date_naive().to_string();
    tx.execute(
        "INSERT INTO journal (wallet_name, date, text, tx_hash, tx_chain)
         VALUES (?1, ?2, ?3, NULL, NULL)",
        rusqlite::params![
            wallet,
            today,
            format!("Identity {} = {} added", identity_type, value)
        ],
    )
    .map_err(|e| format!("Failed to journal identity add: {}", e))?;

    tx.commit()
        .map_err(|e| format!("Failed to commit identity add: {}", e))?;

    println!(
        "{} {} → {} = {}",
        "✓".green(),
        wallet.bold(),
        identity_type.cyan(),
        value
    );
    crate::util::print_sync_hint();
    Ok(())
}

pub fn remove(wallet: &str, identity_type: &str) -> Result<(), String> {
    let conn = crate::util::db()?;

    // P6 + P8: wrap DELETE + dirty bump + journal in one transaction
    // so the wallet is correctly marked dirty on identity removal and
    // there's an audit trail. Previously the bump was missing entirely,
    // so removing an identity didn't show up in the dashboard's
    // unpushed-changes counter.
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| format!("Failed to begin identity-remove transaction: {}", e))?;

    let rows = tx
        .execute(
            "DELETE FROM identities WHERE wallet_name = ?1 AND identity_type = ?2",
            [wallet, identity_type],
        )
        .map_err(|e| format!("Failed to remove identity: {}", e))?;

    if rows == 0 {
        return Err(format!(
            "No {} identity on wallet '{}'.",
            identity_type, wallet
        ));
    }

    let now = Local::now().to_rfc3339();
    tx.execute(
        "UPDATE wallets SET updated_at = ?1 WHERE name = ?2",
        rusqlite::params![now, wallet],
    )
    .map_err(|e| format!("Failed to bump updated_at: {}", e))?;

    let today = Local::now().date_naive().to_string();
    tx.execute(
        "INSERT INTO journal (wallet_name, date, text, tx_hash, tx_chain)
         VALUES (?1, ?2, ?3, NULL, NULL)",
        rusqlite::params![
            wallet,
            today,
            format!("Identity {} removed", identity_type)
        ],
    )
    .map_err(|e| format!("Failed to journal identity removal: {}", e))?;

    tx.commit()
        .map_err(|e| format!("Failed to commit identity remove: {}", e))?;

    println!(
        "{} {} {} removed",
        "✓".green(),
        wallet.bold(),
        identity_type.dimmed()
    );
    crate::util::print_sync_hint();
    Ok(())
}

pub fn list() -> Result<(), String> {
    let conn = crate::util::db()?;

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
    println!(
        "{} identit{}",
        rows.len(),
        if rows.len() == 1 { "y" } else { "ies" }
    );
    Ok(())
}
