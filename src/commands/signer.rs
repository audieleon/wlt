//! `wlt signer` family — manage signers attached to a multisig wallet
//! (Safe, Squads, etc.). Plus `wlt signers <name>` to display the signer
//! map for one multisig.

use chrono::Local;
use colored::Colorize;

use crate::prompt;
use crate::store::local;

pub fn add(multisig: &str) -> Result<(), String> {
    let conn = local::init_db().map_err(|e| format!("Database error: {}", e))?;

    // Verify multisig exists and is the right type
    let wallet_type: String = conn
        .query_row(
            "SELECT wallet_type FROM wallets WHERE name = ?1",
            [multisig],
            |row| row.get(0),
        )
        .map_err(|_| format!("Wallet '{}' not found.", multisig))?;

    if wallet_type == "eoa" {
        return Err(format!(
            "'{}' is an EOA, not a multisig. Signers only apply to Safe/Squads.",
            multisig
        ));
    }

    println!("{} {}", "Adding signer to".bold(), multisig.cyan());
    println!();

    let name = prompt::ask_required("Signer name (e.g., desktop-metamask)");
    let address = prompt::ask_required("Signer address");
    let device = prompt::ask("Device", Some("unknown"));
    let software = prompt::ask("Software (metamask, phantom, ledger, etc.)", Some("metamask"));
    let browser_profile_input = prompt::ask("Browser profile (optional)", None);
    let browser_profile = if browser_profile_input.is_empty() {
        None
    } else {
        Some(browser_profile_input)
    };

    conn.execute(
        "INSERT INTO signers (wallet_name, name, address, device, software, browser_profile, derivation_path)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, NULL)",
        rusqlite::params![multisig, name, address, device, software, browser_profile],
    )
    .map_err(|e| format!("Failed to add signer: {}", e))?;

    bump_updated(&conn, multisig);
    journal(
        &conn,
        multisig,
        &format!("Added signer {} ({})", name, address),
    );

    println!();
    println!("{} signer {} added to {}", "✓".green(), name.cyan(), multisig.bold());
    println!();
    println!("{}", "Run `wlt sync` to push to Bitwarden.".dimmed());
    Ok(())
}

pub fn remove(multisig: &str, name: &str) -> Result<(), String> {
    let conn = local::init_db().map_err(|e| format!("Database error: {}", e))?;

    let rows = conn
        .execute(
            "DELETE FROM signers WHERE wallet_name = ?1 AND name = ?2",
            [multisig, name],
        )
        .map_err(|e| format!("Failed to remove signer: {}", e))?;

    if rows == 0 {
        return Err(format!("No signer '{}' on multisig '{}'.", name, multisig));
    }

    bump_updated(&conn, multisig);
    journal(&conn, multisig, &format!("Removed signer {}", name));

    println!("{} signer {} removed from {}", "✓".green(), name.dimmed(), multisig.bold());
    Ok(())
}

pub fn update(
    multisig: &str,
    name: &str,
    device: Option<String>,
    software: Option<String>,
) -> Result<(), String> {
    let conn = local::init_db().map_err(|e| format!("Database error: {}", e))?;

    if device.is_none() && software.is_none() {
        return Err("Pass at least one of --device or --software.".to_string());
    }

    let mut sets: Vec<String> = Vec::new();
    let mut params: Vec<Box<dyn rusqlite::types::ToSql>> = Vec::new();

    if let Some(d) = device {
        sets.push(format!("device = ?{}", params.len() + 1));
        params.push(Box::new(d));
    }
    if let Some(s) = software {
        sets.push(format!("software = ?{}", params.len() + 1));
        params.push(Box::new(s));
    }

    let multisig_idx = params.len() + 1;
    params.push(Box::new(multisig.to_string()));
    let name_idx = params.len() + 1;
    params.push(Box::new(name.to_string()));

    let query = format!(
        "UPDATE signers SET {} WHERE wallet_name = ?{} AND name = ?{}",
        sets.join(", "),
        multisig_idx,
        name_idx
    );

    let param_refs: Vec<&dyn rusqlite::types::ToSql> = params.iter().map(|p| p.as_ref()).collect();
    let rows = conn
        .execute(&query, param_refs.as_slice())
        .map_err(|e| format!("Failed to update signer: {}", e))?;

    if rows == 0 {
        return Err(format!("No signer '{}' on multisig '{}'.", name, multisig));
    }

    bump_updated(&conn, multisig);
    println!(
        "{} signer {} on {} updated",
        "✓".green(),
        name.cyan(),
        multisig.bold()
    );
    Ok(())
}

/// `wlt signers <name>` — show the signer map for one multisig.
pub fn show(multisig: &str) -> Result<(), String> {
    let conn = local::init_db().map_err(|e| format!("Database error: {}", e))?;

    // Get the wallet
    let row: (String, String, String, Option<String>) = conn
        .query_row(
            "SELECT name, wallet_type, address, threshold FROM wallets WHERE name = ?1",
            [multisig],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .map_err(|_| format!("Wallet '{}' not found.", multisig))?;

    let (name, wallet_type, address, threshold) = row;

    if wallet_type == "eoa" {
        return Err(format!("'{}' is an EOA — no signers.", name));
    }

    let mut stmt = conn
        .prepare(
            "SELECT name, address, device, software, browser_profile
             FROM signers WHERE wallet_name = ?1 ORDER BY name",
        )
        .map_err(|e| format!("Query error: {}", e))?;

    let signers: Vec<(String, String, String, String, Option<String>)> = stmt
        .query_map([multisig], |row| {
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

    println!();
    println!(
        "  {} ({}, {})",
        name.bold(),
        wallet_type.to_uppercase(),
        threshold.as_deref().unwrap_or("?-of-?")
    );
    println!("  {}", address.cyan());
    println!();

    if signers.is_empty() {
        println!("  {}", "No signers tracked yet.".dimmed());
        println!();
        println!(
            "  {}",
            format!("Add one with: wlt signer add {}", multisig).dimmed()
        );
        return Ok(());
    }

    println!("  {} {} signer{}", "Signers:".dimmed(), signers.len(), if signers.len() == 1 { "" } else { "s" });
    for (sname, saddr, device, software, profile) in &signers {
        let location = if let Some(p) = profile {
            format!("{} / {} / {}", device, software, p)
        } else {
            format!("{} / {}", device, software)
        };
        println!();
        println!("    {} {}", sname.bold().cyan(), location.dimmed());
        println!("    {}", saddr);
    }
    println!();
    Ok(())
}

// ── Helpers ────────────────────────────────────────────────────────

fn bump_updated(conn: &rusqlite::Connection, wallet: &str) {
    let now = Local::now().to_rfc3339();
    conn.execute(
        "UPDATE wallets SET updated_at = ?1 WHERE name = ?2",
        rusqlite::params![now, wallet],
    )
    .ok();
}

fn journal(conn: &rusqlite::Connection, wallet: &str, text: &str) {
    let today = Local::now().date_naive().to_string();
    conn.execute(
        "INSERT INTO journal (wallet_name, date, text, tx_hash, tx_chain)
         VALUES (?1, ?2, ?3, NULL, NULL)",
        rusqlite::params![wallet, today, text],
    )
    .ok();
}
