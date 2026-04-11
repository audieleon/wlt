//! `wlt update <name>` — change metadata on an existing wallet.
//!
//! Each field is optional. The address and key are NEVER updated by
//! this command — that would be a different wallet, use `wlt register`.

use chrono::Local;
use colored::Colorize;

#[allow(clippy::too_many_arguments)]
pub fn run(
    name: &str,
    tier: Option<String>,
    owner: Option<String>,
    device: Option<String>,
    software: Option<String>,
    seed_ref: Option<String>,
    env_var: Option<String>,
    accept_risk: Option<String>,
    chains: Option<Vec<String>>,
    yes: bool,
) -> Result<(), String> {
    // --device and --software live on signer rows, not on the wallet.
    // Historically these args were accepted and silently dropped. Now
    // we reject them loudly so the user knows to use the right command.
    if device.is_some() || software.is_some() {
        return Err(
            "--device and --software are per-signer fields, not per-wallet. \
             Use `wlt signer update <multisig> <signer-name> --device/--software` \
             for multisig signers, or edit the wallet's primary signer via \
             that command."
                .to_string(),
        );
    }

    let conn = crate::util::db()?;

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
        return Err(crate::util::wallet_not_found(&conn, name));
    }

    let mut sets: Vec<String> = Vec::new();
    let mut params: Vec<Box<dyn rusqlite::types::ToSql>> = Vec::new();
    let mut changes: Vec<(&str, String)> = Vec::new();

    if let Some(t) = tier {
        // Validate tier
        if !matches!(t.as_str(), "vault" | "warm" | "hot" | "burner") {
            return Err(format!("Unknown tier: {}", t));
        }
        // Warn before any tier change — easy to fat-finger and demote
        // a vault wallet to hot or vice versa. Look up the current tier
        // and require explicit confirmation if it differs.
        let current_tier: String = conn
            .query_row("SELECT tier FROM wallets WHERE name = ?1", [name], |row| {
                row.get(0)
            })
            .map_err(|e| format!("Failed to read current tier: {}", e))?;
        if current_tier != t && !yes {
            use std::io::{self, Write};
            println!("⚠ tier change: {} → {}", current_tier, t);
            print!("Type the new tier to confirm: ");
            io::stdout().flush().ok();
            let mut input = String::new();
            io::stdin()
                .read_line(&mut input)
                .map_err(|e| format!("Failed to read input: {}", e))?;
            if input.trim() != t {
                return Err("Tier change cancelled.".to_string());
            }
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
    if let Some(ref c) = chains {
        // Validate every chain against the registry so we never store
        // typoed entries that scan/show can't resolve.
        for chain_id in c {
            crate::chain::registry::validate(chain_id)?;
        }
        let csv = c.join(",");
        sets.push(format!("chains_deployed = ?{}", params.len() + 1));
        params.push(Box::new(csv.clone()));
        changes.push(("chains", csv));
    }

    if sets.is_empty() {
        return Err("No fields to update. Pass at least one --tier/--owner/--seed-ref/--env-var/--accept-risk/--chains.".to_string());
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

    // P6: wrap the metadata UPDATE and the journal INSERT in a single
    // transaction so a partial failure can't leave a wallet whose
    // fields changed without a corresponding audit-trail entry.
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| format!("Failed to begin update transaction: {}", e))?;

    let param_refs: Vec<&dyn rusqlite::types::ToSql> = params.iter().map(|p| p.as_ref()).collect();
    tx.execute(&query, param_refs.as_slice())
        .map_err(|e| format!("Failed to update wallet: {}", e))?;

    // Add a journal entry capturing the change
    let summary = changes
        .iter()
        .map(|(k, v)| format!("{}={}", k, v))
        .collect::<Vec<_>>()
        .join(", ");
    let today = Local::now().date_naive().to_string();
    tx.execute(
        "INSERT INTO journal (wallet_name, date, text, tx_hash, tx_chain)
         VALUES (?1, ?2, ?3, NULL, NULL)",
        rusqlite::params![name, today, format!("Updated: {}", summary)],
    )
    .map_err(|e| format!("Failed to add journal entry: {}", e))?;

    tx.commit()
        .map_err(|e| format!("Failed to commit update: {}", e))?;

    println!("{} {} updated", "✓".green(), name.bold());
    for (k, v) in &changes {
        println!("  {}: {}", k.dimmed(), v);
    }
    crate::util::print_sync_hint();

    Ok(())
}
