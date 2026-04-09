//! `wlt ls` — list wallets with optional filters.

use colored::Colorize;

use crate::store::local;

pub fn run(
    tier: Option<String>,
    owner: Option<String>,
    chain: Option<String>,
    device: Option<String>,
    tag: Option<String>,
    status: Option<String>,
    software: Option<String>,
) -> Result<(), String> {
    let conn = local::init_db().map_err(|e| format!("Database error: {}", e))?;

    // Build query with optional filters
    let mut conditions = Vec::new();
    let mut params: Vec<Box<dyn rusqlite::types::ToSql>> = Vec::new();

    if let Some(ref t) = tier {
        conditions.push(format!("w.tier = ?{}", params.len() + 1));
        params.push(Box::new(t.clone()));
    }
    if let Some(ref o) = owner {
        conditions.push(format!("w.owner = ?{}", params.len() + 1));
        params.push(Box::new(o.clone()));
    }
    if let Some(ref c) = chain {
        conditions.push(format!(
            "(w.chain_family = ?{0} OR w.chains_deployed LIKE '%' || ?{0} || '%')",
            params.len() + 1
        ));
        params.push(Box::new(c.clone()));
    }
    if let Some(ref s) = status {
        conditions.push(format!("w.status = ?{}", params.len() + 1));
        params.push(Box::new(s.clone()));
    }
    if let Some(ref t) = tag {
        conditions.push(format!("w.tags LIKE '%' || ?{} || '%'", params.len() + 1));
        params.push(Box::new(t.clone()));
    }
    if let Some(ref d) = device {
        conditions.push(format!(
            "EXISTS (SELECT 1 FROM signers s WHERE s.wallet_name = w.name AND s.device = ?{})",
            params.len() + 1
        ));
        params.push(Box::new(d.clone()));
    }
    if let Some(ref sw) = software {
        conditions.push(format!(
            "EXISTS (SELECT 1 FROM signers s WHERE s.wallet_name = w.name AND s.software = ?{})",
            params.len() + 1
        ));
        params.push(Box::new(sw.clone()));
    }

    let where_clause = if conditions.is_empty() {
        String::new()
    } else {
        format!("WHERE {}", conditions.join(" AND "))
    };

    let query = format!(
        "SELECT w.name, w.tier, w.wallet_type, w.chain_family, w.address, w.owner, w.status, w.key_storage
         FROM wallets w
         {}
         ORDER BY w.owner, w.tier, w.name",
        where_clause
    );

    let param_refs: Vec<&dyn rusqlite::types::ToSql> = params.iter().map(|p| p.as_ref()).collect();

    let mut stmt = conn
        .prepare(&query)
        .map_err(|e| format!("Query error: {}", e))?;

    let rows = stmt
        .query_map(param_refs.as_slice(), |row| {
            Ok(WalletRow {
                name: row.get(0)?,
                tier: row.get(1)?,
                wallet_type: row.get(2)?,
                chain_family: row.get(3)?,
                address: row.get(4)?,
                owner: row.get(5)?,
                status: row.get(6)?,
                key_storage: row.get(7)?,
            })
        })
        .map_err(|e| format!("Query error: {}", e))?;

    let wallets: Vec<WalletRow> = rows.filter_map(|r| r.ok()).collect();

    if wallets.is_empty() {
        println!("{}", "No wallets found.".dimmed());
        return Ok(());
    }

    // Group by owner
    let mut current_owner = String::new();
    for w in &wallets {
        if w.owner != current_owner {
            if !current_owner.is_empty() {
                println!();
            }
            println!("{}", format!("{}:", w.owner).bold());
            current_owner = w.owner.clone();
        }

        let status_icon = match w.status.as_str() {
            "compromised" => "✗".red().to_string(),
            "retired" => "○".dimmed().to_string(),
            "winding-down" => "◌".yellow().to_string(),
            _ => "●".green().to_string(),
        };

        let tier_badge = match w.tier.as_str() {
            "vault" => "vault".on_blue().white().to_string(),
            "warm" => "warm".on_yellow().black().to_string(),
            "hot" => "hot".on_red().white().to_string(),
            "burner" => "burn".on_bright_red().white().to_string(),
            _ => w.tier.clone(),
        };

        let type_label = match w.wallet_type.as_str() {
            "safe" => "Safe",
            "squads" => "Squads",
            "eoa" => "EOA",
            _ => &w.wallet_type,
        };

        let short_addr = shorten_address(&w.address);

        println!(
            "  {} {:<24} {:>4}  {:<6}  {:<5}  {}",
            status_icon,
            w.name,
            tier_badge,
            type_label,
            w.chain_family,
            short_addr.dimmed(),
        );
    }

    println!();
    println!(
        "{}",
        format!("{} wallet{}", wallets.len(), if wallets.len() == 1 { "" } else { "s" }).dimmed()
    );

    Ok(())
}

fn shorten_address(addr: &str) -> String {
    if addr.len() > 12 {
        format!("{}...{}", &addr[..6], &addr[addr.len() - 4..])
    } else {
        addr.to_string()
    }
}

struct WalletRow {
    name: String,
    tier: String,
    wallet_type: String,
    chain_family: String,
    address: String,
    owner: String,
    status: String,
    key_storage: String,
}
