//! Status transition commands: `wlt compromise`, `wlt retire`, `wlt activate`.
//!
//! Each flips the wallet status and appends a journal entry recording
//! the transition with today's date.

use chrono::Local;
use colored::Colorize;

pub fn compromise(name: &str) -> Result<(), String> {
    transition(
        name,
        "compromised",
        "Marked compromised",
        &["✗", "COMPROMISED"],
    )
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
    let conn = crate::util::db()?;

    // Look up current status
    let current: String = conn
        .query_row(
            "SELECT status FROM wallets WHERE name = ?1",
            [name],
            |row| row.get(0),
        )
        .map_err(|_| crate::util::wallet_not_found(&conn, name))?;

    if current == new_status {
        return Err(format!("Wallet '{}' is already {}.", name, new_status));
    }

    // Safety: activating a previously compromised OR retired wallet
    // is dangerous — both are intentional "off" states that shouldn't
    // be flipped back on by accident. Require an explicit confirmation.
    if new_status == "active" && (current == "compromised" || current == "retired") {
        use std::io::{self, Write};
        println!();
        let warning = if current == "compromised" {
            format!(
                "⚠ {} is marked COMPROMISED. Activating will remove that flag.",
                name
            )
            .red()
            .bold()
            .to_string()
        } else {
            format!(
                "⚠ {} is marked RETIRED. Activating will resurrect it.",
                name
            )
            .yellow()
            .bold()
            .to_string()
        };
        println!("{}", warning);
        println!(
            "{}",
            "  Only do this if you flipped the status by mistake.".dimmed()
        );
        print!("Type the wallet name to confirm activation: ");
        io::stdout().flush().ok();
        let mut input = String::new();
        io::stdin()
            .read_line(&mut input)
            .map_err(|e| format!("Failed to read input: {}", e))?;
        if input.trim() != name {
            return Err("Activation cancelled.".to_string());
        }
    }

    let today = Local::now().date_naive().to_string();
    let now = Local::now().to_rfc3339();

    // P6: wrap status change and its audit journal entry in one
    // transaction so a crash between them can't leave a wallet whose
    // status flipped with no record of why.
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| format!("Failed to begin status transaction: {}", e))?;

    tx.execute(
        "UPDATE wallets SET status = ?1, updated_at = ?2 WHERE name = ?3",
        rusqlite::params![new_status, now, name],
    )
    .map_err(|e| format!("Failed to update status: {}", e))?;

    tx.execute(
        "INSERT INTO journal (wallet_name, date, text, tx_hash, tx_chain)
         VALUES (?1, ?2, ?3, NULL, NULL)",
        rusqlite::params![name, today, journal_text],
    )
    .map_err(|e| format!("Failed to add journal entry: {}", e))?;

    tx.commit()
        .map_err(|e| format!("Failed to commit status change: {}", e))?;

    let icon = display[0];
    let label = display[1];
    let banner = if new_status == "compromised" {
        format!("{} {}", icon, label)
            .white()
            .on_red()
            .bold()
            .to_string()
    } else if new_status == "retired" {
        format!("{} {}", icon, label).dimmed().to_string()
    } else {
        format!("{} {}", icon, label).green().to_string()
    };

    println!();
    println!("  {}  →  {}", name.bold(), banner);
    println!("  {} | {}", today.dimmed(), journal_text);
    crate::util::print_sync_hint();

    Ok(())
}
