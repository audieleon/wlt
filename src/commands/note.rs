//! `wlt note <name> <text>` — append a journal entry to a wallet.

use chrono::Local;
use colored::Colorize;

use crate::store::local;

pub fn run(name: &str, text: &str, tx: Option<String>, tx_chain: String) -> Result<(), String> {
    let conn = local::init_db().map_err(|e| format!("Database error: {}", e))?;

    // Verify wallet exists
    let exists: bool = conn
        .query_row(
            "SELECT COUNT(*) FROM wallets WHERE name = ?1",
            [name],
            |row| row.get::<_, i64>(0),
        )
        .map(|c| c > 0)
        .unwrap_or(false);
    if !exists {
        return Err(format!("Wallet '{}' not found.", name));
    }

    let today = Local::now().date_naive().to_string();
    let stored_chain = tx.as_ref().map(|_| tx_chain.clone());

    conn.execute(
        "INSERT INTO journal (wallet_name, date, text, tx_hash, tx_chain)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        rusqlite::params![name, today, text, tx, stored_chain],
    )
    .map_err(|e| format!("Failed to add journal entry: {}", e))?;

    println!("{} note added to {}", "✓".green(), name.bold());
    println!("  {} | {}", today.dimmed(), text);
    if let Some(hash) = tx {
        println!("  tx: {} ({})", hash.cyan(), tx_chain.dimmed());
    }
    println!();
    println!("{}", "Run `wlt sync` to push to Bitwarden.".dimmed());

    Ok(())
}
