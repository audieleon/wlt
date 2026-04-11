//! `wlt signer` family — manage signers attached to a multisig wallet
//! (Safe, Squads, etc.). Plus `wlt signers <name>` to display the signer
//! map for one multisig.

use chrono::Local;
use colored::Colorize;

use crate::prompt;

pub fn add(multisig: &str) -> Result<(), String> {
    let conn = crate::util::db()?;

    // Verify multisig exists and is the right type
    let wallet_type: String = conn
        .query_row(
            "SELECT wallet_type FROM wallets WHERE name = ?1",
            [multisig],
            |row| row.get(0),
        )
        .map_err(|_| crate::util::wallet_not_found(&conn, multisig))?;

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
    let software = prompt::ask(
        "Software (metamask, phantom, ledger, etc.)",
        Some("metamask"),
    );
    let browser_profile_input = prompt::ask("Browser profile (optional)", None);
    let browser_profile = if browser_profile_input.is_empty() {
        None
    } else {
        Some(browser_profile_input)
    };
    // Derivation path matters for hardware-wallet signers — you need
    // to know which account index the Ledger is using to actually
    // open the Safe from that device. Optional for software signers
    // where the derivation path is managed by the wallet app itself.
    let derivation_path_input =
        prompt::ask("Derivation path (optional, e.g. m/44'/60'/2'/0/0)", None);
    let derivation_path = if derivation_path_input.is_empty() {
        None
    } else {
        Some(derivation_path_input)
    };

    // P6: single transaction for INSERT + bump + journal so a partial
    // failure can't leave a signer row without its audit trail.
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| format!("Failed to begin signer-add transaction: {}", e))?;

    tx.execute(
        "INSERT INTO signers (wallet_name, name, address, device, software, browser_profile, derivation_path)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        rusqlite::params![multisig, name, address, device, software, browser_profile, derivation_path],
    )
    .map_err(|e| format!("Failed to add signer: {}", e))?;

    let now = Local::now().to_rfc3339();
    tx.execute(
        "UPDATE wallets SET updated_at = ?1 WHERE name = ?2",
        rusqlite::params![now, multisig],
    )
    .map_err(|e| format!("Failed to bump updated_at: {}", e))?;

    let today = Local::now().date_naive().to_string();
    tx.execute(
        "INSERT INTO journal (wallet_name, date, text, tx_hash, tx_chain)
         VALUES (?1, ?2, ?3, NULL, NULL)",
        rusqlite::params![
            multisig,
            today,
            format!("Added signer {} ({})", name, address)
        ],
    )
    .map_err(|e| format!("Failed to journal signer add: {}", e))?;

    tx.commit()
        .map_err(|e| format!("Failed to commit signer add: {}", e))?;

    println!();
    println!(
        "{} signer {} added to {}",
        "✓".green(),
        name.cyan(),
        multisig.bold()
    );
    crate::util::print_sync_hint();
    Ok(())
}

pub fn remove(multisig: &str, name: &str) -> Result<(), String> {
    let conn = crate::util::db()?;

    // Removing a signer affects the multisig's threshold semantics
    // (e.g. a 2-of-3 with one signer removed becomes effectively 2-of-2,
    // and you'd better have a plan for the missing third). Require
    // typing the signer name to confirm so a fat-finger can't silently
    // change the threshold model.
    {
        use std::io::{self, Write};
        println!();
        println!(
            "{}",
            format!(
                "⚠ Removing signer {} from {} affects the multisig threshold.",
                name, multisig
            )
            .yellow()
            .bold()
        );
        println!(
            "{}",
            "  Make sure your multisig still has enough remaining signers.".dimmed()
        );
        print!("Type the signer name to confirm removal: ");
        io::stdout().flush().ok();
        let mut input = String::new();
        io::stdin()
            .read_line(&mut input)
            .map_err(|e| format!("Failed to read input: {}", e))?;
        if input.trim() != name {
            return Err("Signer removal cancelled.".to_string());
        }
    }

    // P6: wrap the DELETE + bump + journal in a single transaction so
    // a partial failure doesn't leave a half-removed signer state.
    // Also: if the signer doesn't exist we want to bail BEFORE touching
    // anything else, which we do by running the DELETE first and
    // checking the row count.
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| format!("Failed to begin signer-remove transaction: {}", e))?;

    let rows = tx
        .execute(
            "DELETE FROM signers WHERE wallet_name = ?1 AND name = ?2",
            [multisig, name],
        )
        .map_err(|e| format!("Failed to remove signer: {}", e))?;

    if rows == 0 {
        // Nothing to remove. Drop the transaction without committing.
        return Err(format!("No signer '{}' on multisig '{}'.", name, multisig));
    }

    let now = Local::now().to_rfc3339();
    tx.execute(
        "UPDATE wallets SET updated_at = ?1 WHERE name = ?2",
        rusqlite::params![now, multisig],
    )
    .map_err(|e| format!("Failed to bump updated_at: {}", e))?;

    let today = Local::now().date_naive().to_string();
    tx.execute(
        "INSERT INTO journal (wallet_name, date, text, tx_hash, tx_chain)
         VALUES (?1, ?2, ?3, NULL, NULL)",
        rusqlite::params![multisig, today, format!("Removed signer {}", name)],
    )
    .map_err(|e| format!("Failed to journal signer removal: {}", e))?;

    tx.commit()
        .map_err(|e| format!("Failed to commit signer remove: {}", e))?;

    println!(
        "{} signer {} removed from {}",
        "✓".green(),
        name.dimmed(),
        multisig.bold()
    );
    Ok(())
}

pub fn update(
    multisig: &str,
    name: &str,
    device: Option<String>,
    software: Option<String>,
) -> Result<(), String> {
    let conn = crate::util::db()?;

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

    // P6: wrap signer UPDATE and parent wallet bump in one transaction
    // so dirty-tracking can't miss the change if one half fails.
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| format!("Failed to begin signer-update transaction: {}", e))?;

    let param_refs: Vec<&dyn rusqlite::types::ToSql> = params.iter().map(|p| p.as_ref()).collect();
    let rows = tx
        .execute(&query, param_refs.as_slice())
        .map_err(|e| format!("Failed to update signer: {}", e))?;

    if rows == 0 {
        return Err(format!("No signer '{}' on multisig '{}'.", name, multisig));
    }

    let now = Local::now().to_rfc3339();
    tx.execute(
        "UPDATE wallets SET updated_at = ?1 WHERE name = ?2",
        rusqlite::params![now, multisig],
    )
    .map_err(|e| format!("Failed to bump updated_at: {}", e))?;

    tx.commit()
        .map_err(|e| format!("Failed to commit signer update: {}", e))?;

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
    let conn = crate::util::db()?;

    // Get the wallet
    let row: (String, String, String, Option<String>) = conn
        .query_row(
            "SELECT name, wallet_type, address, threshold FROM wallets WHERE name = ?1",
            [multisig],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .map_err(|_| crate::util::wallet_not_found(&conn, multisig))?;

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

    println!(
        "  {} {} signer{}",
        "Signers:".dimmed(),
        signers.len(),
        if signers.len() == 1 { "" } else { "s" }
    );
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

