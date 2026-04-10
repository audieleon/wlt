//! Status transition commands: `wlt compromise`, `wlt retire`, `wlt activate`.
//!
//! Each flips the wallet status and appends a journal entry recording
//! the transition with today's date.

use chrono::Local;
use colored::Colorize;

use crate::store::local;

pub fn compromise(name: &str) -> Result<(), String> {
    transition(name, "compromised", "Marked compromised", &["✗", "COMPROMISED"])
}

pub fn retire(name: &str) -> Result<(), String> {
    transition(name, "retired", "Retired", &["○", "retired"])
}

pub fn activate(name: &str) -> Result<(), String> {
    transition(name, "active", "Returned to active", &["●", "active"])
}

fn transition(
    name: &str,
    new_status: &str,
    journal_text: &str,
    display: &[&str],
) -> Result<(), String> {
    let conn = local::init_db().map_err(|e| format!("Database error: {}", e))?;

    // Look up current status
    let current: String = conn
        .query_row(
            "SELECT status FROM wallets WHERE name = ?1",
            [name],
            |row| row.get(0),
        )
        .map_err(|_| format!("Wallet '{}' not found.", name))?;

    if current == new_status {
        return Err(format!("Wallet '{}' is already {}.", name, new_status));
    }

    let today = Local::now().date_naive().to_string();
    let now = Local::now().to_rfc3339();

    conn.execute(
        "UPDATE wallets SET status = ?1, updated_at = ?2 WHERE name = ?3",
        rusqlite::params![new_status, now, name],
    )
    .map_err(|e| format!("Failed to update status: {}", e))?;

    conn.execute(
        "INSERT INTO journal (wallet_name, date, text, tx_hash, tx_chain)
         VALUES (?1, ?2, ?3, NULL, NULL)",
        rusqlite::params![name, today, journal_text],
    )
    .map_err(|e| format!("Failed to add journal entry: {}", e))?;

    let icon = display[0];
    let label = display[1];
    let banner = if new_status == "compromised" {
        format!("{} {}", icon, label).white().on_red().bold().to_string()
    } else if new_status == "retired" {
        format!("{} {}", icon, label).dimmed().to_string()
    } else {
        format!("{} {}", icon, label).green().to_string()
    };

    println!();
    println!("  {}  →  {}", name.bold(), banner);
    println!("  {} | {}", today.dimmed(), journal_text);
    println!();
    println!("{}", "Run `wlt sync` to push to Bitwarden.".dimmed());

    Ok(())
}
