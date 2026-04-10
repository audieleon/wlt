//! `wlt update <name>` — change metadata on an existing wallet.
//!
//! Each field is optional. The address and key are NEVER updated by
//! this command — that would be a different wallet, use `wlt register`.

use chrono::Local;
use colored::Colorize;

use crate::store::local;

#[allow(clippy::too_many_arguments)]
pub fn run(
    name: &str,
    tier: Option<String>,
    owner: Option<String>,
    _device: Option<String>,
    _software: Option<String>,
    seed_ref: Option<String>,
    env_var: Option<String>,
    accept_risk: Option<String>,
) -> Result<(), String> {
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

    let mut sets: Vec<String> = Vec::new();
    let mut params: Vec<Box<dyn rusqlite::types::ToSql>> = Vec::new();
    let mut changes: Vec<(&str, String)> = Vec::new();

    if let Some(t) = tier {
        // Validate tier
        if !matches!(t.as_str(), "vault" | "warm" | "hot" | "burner") {
            return Err(format!("Unknown tier: {}", t));
        }
        sets.push(format!("tier = ?{}", params.len() + 1));
        params.push(Box::new(t.clone()));
        changes.push(("tier", t));
    }
    if let Some(o) = owner {
        sets.push(format!("owner = ?{}", params.len() + 1));
        params.push(Box::new(o.clone()));
        changes.push(("owner", o));
    }
    if let Some(s) = seed_ref {
        sets.push(format!("seed_ref = ?{}", params.len() + 1));
        params.push(Box::new(s.clone()));
        changes.push(("seed_ref", s));
    }
    if let Some(e) = env_var {
        sets.push(format!("env_var = ?{}", params.len() + 1));
        params.push(Box::new(e.clone()));
        changes.push(("env_var", e));
    }
    if let Some(r) = accept_risk {
        sets.push(format!("accept_risk = ?{}", params.len() + 1));
        params.push(Box::new(r.clone()));
        changes.push(("accept_risk", r));
    }

    if sets.is_empty() {
        return Err("No fields to update. Pass at least one --tier/--owner/--seed-ref/--env-var/--accept-risk.".to_string());
    }

    // Always bump updated_at
    sets.push(format!("updated_at = ?{}", params.len() + 1));
    let now = Local::now().to_rfc3339();
    params.push(Box::new(now));

    // Wallet name as the WHERE clause
    let where_idx = params.len() + 1;
    params.push(Box::new(name.to_string()));

    let query = format!(
        "UPDATE wallets SET {} WHERE name = ?{}",
        sets.join(", "),
        where_idx
    );

    let param_refs: Vec<&dyn rusqlite::types::ToSql> = params.iter().map(|p| p.as_ref()).collect();
    conn.execute(&query, param_refs.as_slice())
        .map_err(|e| format!("Failed to update wallet: {}", e))?;

    // Add a journal entry capturing the change
    let summary = changes
        .iter()
        .map(|(k, v)| format!("{}={}", k, v))
        .collect::<Vec<_>>()
        .join(", ");
    let today = Local::now().date_naive().to_string();
    conn.execute(
        "INSERT INTO journal (wallet_name, date, text, tx_hash, tx_chain)
         VALUES (?1, ?2, ?3, NULL, NULL)",
        rusqlite::params![name, today, format!("Updated: {}", summary)],
    )
    .map_err(|e| format!("Failed to add journal entry: {}", e))?;

    println!("{} {} updated", "✓".green(), name.bold());
    for (k, v) in &changes {
        println!("  {}: {}", k.dimmed(), v);
    }
    println!();
    println!("{}", "Run `wlt sync` to push to Bitwarden.".dimmed());

    Ok(())
}
