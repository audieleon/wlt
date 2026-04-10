//! `wlt contact` family — manage known external addresses (exchange deposits,
//! team members, etc.) that aren't your wallets but you want to recognize.

use chrono::Local;
use colored::Colorize;

use crate::store::local;

pub fn add(name: &str, address: &str, label: Option<String>) -> Result<(), String> {
    let conn = local::init_db().map_err(|e| format!("Database error: {}", e))?;

    // Detect chain family from the address shape
    let chain_family = if address.starts_with("0x") && address.len() == 42 {
        "evm"
    } else if address.len() >= 32 && address.len() <= 44 {
        "solana"
    } else {
        "evm"
    };

    let label_val = label.unwrap_or_default();
    let today = Local::now().date_naive().to_string();

    conn.execute(
        "INSERT INTO contacts (name, address, label, chain_family, added, tags)
         VALUES (?1, ?2, ?3, ?4, ?5, '')
         ON CONFLICT(name) DO UPDATE SET
             address = excluded.address,
             label = excluded.label,
             chain_family = excluded.chain_family",
        rusqlite::params![name, address, label_val, chain_family, today],
    )
    .map_err(|e| format!("Failed to add contact: {}", e))?;

    println!("{} contact {} added", "✓".green(), name.bold());
    println!("  {}", address.cyan());
    if !label_val.is_empty() {
        println!("  {}", label_val.dimmed());
    }
    Ok(())
}

pub fn remove(name: &str) -> Result<(), String> {
    let conn = local::init_db().map_err(|e| format!("Database error: {}", e))?;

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
    let conn = local::init_db().map_err(|e| format!("Database error: {}", e))?;

    let mut stmt = conn
        .prepare(
            "SELECT name, address, label, chain_family, added FROM contacts ORDER BY name",
        )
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
    println!("{} contact{}", rows.len(), if rows.len() == 1 { "" } else { "s" });
    Ok(())
}
