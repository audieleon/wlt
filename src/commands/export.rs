//! `wlt export <format>` — dump wallet data for spreadsheets, audit logs, etc.
//!
//! Formats:
//!   csv   one row per wallet, header row at top
//!
//! With --full, also writes a second CSV-like section listing every signer
//! across all multisigs.
//!
//! Output goes to stdout. Pipe to a file: `wlt export csv > wallets.csv`

use crate::store::local;

pub fn run(format: &str, full: bool) -> Result<(), String> {
    match format {
        "csv" => export_csv(full),
        other => Err(format!("Unknown format: {}. Supported: csv.", other)),
    }
}

fn export_csv(full: bool) -> Result<(), String> {
    let conn = local::init_db().map_err(|e| format!("Database error: {}", e))?;

    // Wallets header
    println!("name,owner,tier,wallet_type,chain_family,address,status,origin,key_storage,threshold,seed_ref,env_var,tags,created,last_audit");

    let mut stmt = conn
        .prepare(
            "SELECT name, owner, tier, wallet_type, chain_family, address, status,
                    origin, key_storage, threshold, seed_ref, env_var, tags,
                    created, last_audit
             FROM wallets
             ORDER BY owner, tier, name",
        )
        .map_err(|e| format!("Query error: {}", e))?;

    let rows: Vec<Vec<String>> = stmt
        .query_map([], |row| {
            Ok(vec![
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, String>(3)?,
                row.get::<_, String>(4)?,
                row.get::<_, String>(5)?,
                row.get::<_, String>(6)?,
                row.get::<_, String>(7)?,
                row.get::<_, String>(8)?,
                row.get::<_, Option<String>>(9)?.unwrap_or_default(),
                row.get::<_, Option<String>>(10)?.unwrap_or_default(),
                row.get::<_, Option<String>>(11)?.unwrap_or_default(),
                row.get::<_, String>(12)?,
                row.get::<_, String>(13)?,
                row.get::<_, Option<String>>(14)?.unwrap_or_default(),
            ])
        })
        .map_err(|e| format!("Query error: {}", e))?
        .filter_map(|r| r.ok())
        .collect();

    for row in &rows {
        let escaped: Vec<String> = row.iter().map(|f| csv_escape(f)).collect();
        println!("{}", escaped.join(","));
    }

    if full {
        println!();
        println!("# signers");
        println!("wallet,signer_name,signer_address,device,software,browser_profile");

        let mut sstmt = conn
            .prepare(
                "SELECT wallet_name, name, address, device, software, browser_profile
                 FROM signers ORDER BY wallet_name, name",
            )
            .map_err(|e| format!("Query error: {}", e))?;
        let signer_rows: Vec<Vec<String>> = sstmt
            .query_map([], |row| {
                Ok(vec![
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, String>(4)?,
                    row.get::<_, Option<String>>(5)?.unwrap_or_default(),
                ])
            })
            .map_err(|e| format!("Query error: {}", e))?
            .filter_map(|r| r.ok())
            .collect();

        for row in &signer_rows {
            let escaped: Vec<String> = row.iter().map(|f| csv_escape(f)).collect();
            println!("{}", escaped.join(","));
        }
    }

    Ok(())
}

/// CSV-escape a single field. Wraps in double quotes if it contains a
/// comma, double quote, or newline; doubles any internal quotes.
fn csv_escape(field: &str) -> String {
    if field.contains(',') || field.contains('"') || field.contains('\n') {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}
