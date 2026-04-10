//! `wlt notes` — read or search journal entries.

use colored::Colorize;

use crate::store::local;

pub fn run(
    name: Option<String>,
    search: Option<String>,
    txs: bool,
    _all: bool,
    _trim: bool,
) -> Result<(), String> {
    let conn = local::init_db().map_err(|e| format!("Database error: {}", e))?;

    // Build query
    let mut conditions: Vec<String> = Vec::new();
    let mut params: Vec<Box<dyn rusqlite::types::ToSql>> = Vec::new();

    if let Some(ref n) = name {
        conditions.push(format!("wallet_name = ?{}", params.len() + 1));
        params.push(Box::new(n.clone()));
    }
    if let Some(ref s) = search {
        conditions.push(format!("text LIKE '%' || ?{} || '%'", params.len() + 1));
        params.push(Box::new(s.clone()));
    }
    if txs {
        conditions.push("tx_hash IS NOT NULL".to_string());
    }

    let where_clause = if conditions.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", conditions.join(" AND "))
    };

    let query = format!(
        "SELECT wallet_name, date, text, tx_hash, tx_chain
         FROM journal
         {}
         ORDER BY date DESC, id DESC",
        where_clause
    );

    let param_refs: Vec<&dyn rusqlite::types::ToSql> = params.iter().map(|p| p.as_ref()).collect();

    let mut stmt = conn
        .prepare(&query)
        .map_err(|e| format!("Query error: {}", e))?;

    let entries: Vec<(String, String, String, Option<String>, Option<String>)> = stmt
        .query_map(param_refs.as_slice(), |row| {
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

    if entries.is_empty() {
        eprintln!("No journal entries found.");
        return Ok(());
    }

    // If filtered to one wallet, simpler format
    if name.is_some() {
        for (_, date, text, tx_hash, tx_chain) in &entries {
            print_entry(date, text, tx_hash.as_deref(), tx_chain.as_deref(), false);
        }
    } else {
        // Group by wallet, but rendered in date order
        for (wallet_name, date, text, tx_hash, tx_chain) in &entries {
            print_entry_with_wallet(
                wallet_name,
                date,
                text,
                tx_hash.as_deref(),
                tx_chain.as_deref(),
            );
        }
    }

    println!();
    eprintln!(
        "{} entr{}",
        entries.len(),
        if entries.len() == 1 { "y" } else { "ies" }
    );

    Ok(())
}

fn print_entry(
    date: &str,
    text: &str,
    tx_hash: Option<&str>,
    tx_chain: Option<&str>,
    _show_wallet: bool,
) {
    println!("  {} | {}", date.dimmed(), text);
    if let Some(hash) = tx_hash {
        let chain = tx_chain.unwrap_or("eth");
        println!(
            "         {} {}",
            "tx:".dimmed(),
            format_tx_link(hash, chain).cyan()
        );
    }
}

fn print_entry_with_wallet(
    wallet: &str,
    date: &str,
    text: &str,
    tx_hash: Option<&str>,
    tx_chain: Option<&str>,
) {
    println!(
        "  {} {} | {}",
        date.dimmed(),
        format!("[{}]", wallet).bold(),
        text
    );
    if let Some(hash) = tx_hash {
        let chain = tx_chain.unwrap_or("eth");
        println!(
            "             {} {}",
            "tx:".dimmed(),
            format_tx_link(hash, chain).cyan()
        );
    }
}

fn format_tx_link(hash: &str, chain: &str) -> String {
    match chain {
        "eth" => format!("https://etherscan.io/tx/{}", hash),
        "avax" => format!("https://snowtrace.io/tx/{}", hash),
        "base" => format!("https://basescan.org/tx/{}", hash),
        "arb" => format!("https://arbiscan.io/tx/{}", hash),
        "sol" => format!("https://solscan.io/tx/{}", hash),
        _ => hash.to_string(),
    }
}
