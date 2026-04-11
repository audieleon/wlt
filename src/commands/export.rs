//! `wlt export <format>` — dump wallet data for spreadsheets, audit logs, etc.
//!
//! Formats:
//!   csv   one row per wallet, header row at top
//!
//! With --full, also writes a second CSV-like section listing every signer
//! across all multisigs.
//!
//! Output goes to stdout. Pipe to a file: `wlt export csv > wallets.csv`

pub fn run(format: &str, full: bool) -> Result<(), String> {
    match format {
        "csv" => export_csv(full),
        other => Err(format!("Unknown format: {}. Supported: csv.", other)),
    }
}

fn export_csv(full: bool) -> Result<(), String> {
    let conn = crate::util::db()?;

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
            // Optional columns are mapped to NULL_SENTINEL when the
            // SQL value is NULL so the CSV reader can distinguish
            // "field was never set" from "field was set to empty
            // string". Round-trip importers should treat NULL_SENTINEL
            // as None.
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
                opt_to_csv(row.get::<_, Option<String>>(9)?),
                opt_to_csv(row.get::<_, Option<String>>(10)?),
                opt_to_csv(row.get::<_, Option<String>>(11)?),
                row.get::<_, String>(12)?,
                row.get::<_, String>(13)?,
                opt_to_csv(row.get::<_, Option<String>>(14)?),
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

/// Sentinel string used in CSV exports for SQL NULL columns. We pick
/// a string that's unlikely to appear as a real user value so an
/// importer can distinguish "never set" from "explicitly empty".
const NULL_SENTINEL: &str = "\\N";

/// Convert an Option<String> to a CSV cell that distinguishes None
/// from Some("") so the export round-trip preserves null vs empty.
fn opt_to_csv(v: Option<String>) -> String {
    match v {
        Some(s) => s,
        None => NULL_SENTINEL.to_string(),
    }
}

/// CSV-escape a single field per RFC 4180. Wraps in double quotes if
/// it contains a comma, double quote, line feed, or carriage return;
/// doubles any internal quotes.
fn csv_escape(field: &str) -> String {
    if field.contains(',')
        || field.contains('"')
        || field.contains('\n')
        || field.contains('\r')
    {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}
