//! `wlt rm <name>` — remove a wallet from local tracking.
//!
//! Cascades to journal, signers, identities, and wallet_activity via
//! foreign key constraints. Bitwarden item is NOT touched — sync will
//! re-create it on the next push, so use this carefully or pair with
//! a manual Bitwarden delete.

use std::io::{self, Write};

use colored::Colorize;

use crate::store::local;

pub fn run(name: &str, force: bool) -> Result<(), String> {
    let conn = local::init_db().map_err(|e| format!("Database error: {}", e))?;

    // Verify wallet exists and gather info for the confirmation prompt
    let info: Option<(String, String, String, String)> = conn
        .query_row(
            "SELECT name, address, tier, status FROM wallets WHERE name = ?1",
            [name],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                ))
            },
        )
        .ok();

    let Some((wname, addr, tier, status)) = info else {
        return Err(format!("Wallet '{}' not found.", name));
    };

    let journal_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM journal WHERE wallet_name = ?1",
            [name],
            |row| row.get(0),
        )
        .unwrap_or(0);

    if !force {
        println!("{}", "About to remove:".bold());
        println!("  {} {}", "name:".dimmed(), wname.cyan());
        println!("  {} {}", "address:".dimmed(), addr);
        println!("  {} {}", "tier:".dimmed(), tier);
        println!("  {} {}", "status:".dimmed(), status);
        println!("  {} {}", "journal:".dimmed(), format!("{} entries", journal_count));
        println!();
        println!(
            "{}",
            "This removes the local record only. Bitwarden item is not touched."
                .yellow()
        );
        println!(
            "{}",
            "If the wallet is in Bitwarden, `wlt sync --pull` will restore it."
                .dimmed()
        );
        println!();
        print!("Type the wallet name to confirm: ");
        io::stdout().flush().ok();

        let mut input = String::new();
        io::stdin()
            .read_line(&mut input)
            .map_err(|e| format!("Failed to read input: {}", e))?;
        if input.trim() != name {
            return Err("Removal cancelled.".to_string());
        }
    }

    // Foreign keys cascade journal/signers/identities/wallet_activity
    // when ON DELETE CASCADE is enabled. Make sure FK enforcement is on
    // for this connection.
    conn.execute("PRAGMA foreign_keys = ON", [])
        .map_err(|e| format!("Failed to enable FK: {}", e))?;

    // Belt and suspenders: clear dependent tables explicitly even if FKs
    // weren't on when the table was created.
    conn.execute("DELETE FROM journal WHERE wallet_name = ?1", [name])
        .map_err(|e| format!("Failed to delete journal: {}", e))?;
    conn.execute("DELETE FROM signers WHERE wallet_name = ?1", [name])
        .map_err(|e| format!("Failed to delete signers: {}", e))?;
    conn.execute("DELETE FROM identities WHERE wallet_name = ?1", [name])
        .map_err(|e| format!("Failed to delete identities: {}", e))?;
    conn.execute("DELETE FROM wallet_activity WHERE wallet_name = ?1", [name])
        .map_err(|e| format!("Failed to delete activity: {}", e))?;
    conn.execute("DELETE FROM wallets WHERE name = ?1", [name])
        .map_err(|e| format!("Failed to delete wallet: {}", e))?;

    println!("{} {} removed", "✓".green(), name.bold());
    Ok(())
}
