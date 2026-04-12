//! `wlt ls` — list wallets with optional filters.

use comfy_table::{
    modifiers::UTF8_ROUND_CORNERS, presets::UTF8_FULL, Attribute, Cell, Color, ContentArrangement,
    Table,
};

#[allow(clippy::too_many_arguments)]
pub fn run(
    tier: Option<String>,
    owner: Option<String>,
    chain: Option<String>,
    device: Option<String>,
    tag: Option<String>,
    status: Option<String>,
    software: Option<String>,
    purpose: Option<String>,
) -> Result<(), String> {
    let conn = crate::util::db()?;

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
            "(w.chain_family = ?{0} OR w.chains_deployed LIKE '%' || ?{0} || '%' ESCAPE '\\')",
            params.len() + 1
        ));
        params.push(Box::new(crate::util::escape_like(c)));
    }
    if let Some(ref s) = status {
        conditions.push(format!("w.status = ?{}", params.len() + 1));
        params.push(Box::new(s.clone()));
    }
    if let Some(ref t) = tag {
        conditions.push(format!(
            "w.tags LIKE '%' || ?{} || '%' ESCAPE '\\'",
            params.len() + 1
        ));
        params.push(Box::new(crate::util::escape_like(t)));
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
    if let Some(ref p) = purpose {
        // Case-insensitive substring match against the purpose field.
        // LOWER() forces both sides to lowercase so "staking" matches
        // "ETH Staking via Rocket Pool". Empty purpose (NULL) is
        // treated as no match, which is the SQL default.
        conditions.push(format!(
            "LOWER(w.purpose) LIKE '%' || LOWER(?{}) || '%' ESCAPE '\\'",
            params.len() + 1
        ));
        params.push(Box::new(crate::util::escape_like(p)));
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
        eprintln!("No wallets found.");
        return Ok(());
    }

    // Group by owner and render a table per group
    let mut current_owner = String::new();
    let mut group: Vec<&WalletRow> = Vec::new();

    for w in &wallets {
        if w.owner != current_owner {
            if !group.is_empty() {
                print_table(&current_owner, &group);
                println!();
            }
            current_owner = w.owner.clone();
            group.clear();
        }
        group.push(w);
    }
    if !group.is_empty() {
        print_table(&current_owner, &group);
    }

    println!();
    eprintln!(
        "{} wallet{}",
        wallets.len(),
        if wallets.len() == 1 { "" } else { "s" }
    );

    Ok(())
}

fn print_table(owner: &str, wallets: &[&WalletRow]) {
    let mut table = Table::new();
    table
        .load_preset(UTF8_FULL)
        .apply_modifier(UTF8_ROUND_CORNERS)
        .set_content_arrangement(ContentArrangement::Dynamic)
        .set_header(vec![
            Cell::new("").add_attribute(Attribute::Dim),
            Cell::new("Name").add_attribute(Attribute::Bold),
            Cell::new("Tier"),
            Cell::new("Type"),
            Cell::new("Chain"),
            Cell::new("Address"),
            Cell::new("Keys"),
        ]);

    // Set owner as table title
    println!("{}", owner);

    for w in wallets {
        let status_icon = match w.status.as_str() {
            "compromised" => Cell::new("✗")
                .fg(Color::White)
                .bg(Color::Red)
                .add_attribute(Attribute::Bold),
            "retired" => Cell::new("○").add_attribute(Attribute::Dim),
            "winding-down" => Cell::new("◌").fg(Color::Yellow),
            _ => Cell::new("●").fg(Color::Green),
        };

        let tier_cell = match w.tier.as_str() {
            "vault" => Cell::new("vault")
                .fg(Color::Cyan)
                .add_attribute(Attribute::Bold),
            "warm" => Cell::new("warm").fg(Color::Yellow),
            "hot" => Cell::new("hot").fg(Color::Red),
            "burner" => Cell::new("burner").fg(Color::Magenta),
            _ => Cell::new(&w.tier),
        };

        let type_label = match w.wallet_type.as_str() {
            "safe" => "Safe",
            "squads" => "Squads",
            "eoa" => "EOA",
            _ => &w.wallet_type,
        };

        let key_icon = match w.key_storage.as_str() {
            "bitwarden" => Cell::new("bw").fg(Color::Blue),
            "software" => Cell::new("sw"),
            "device" => Cell::new("hw").fg(Color::Cyan),
            "seed-only" => Cell::new("seed"),
            "none" if w.wallet_type == "safe" || w.wallet_type == "squads" => {
                Cell::new("safe").fg(Color::Magenta)
            }
            "none" => Cell::new("—").add_attribute(Attribute::Dim),
            _ => Cell::new("?"),
        };

        table.add_row(vec![
            status_icon,
            Cell::new(&w.name),
            tier_cell,
            Cell::new(type_label),
            Cell::new(&w.chain_family),
            Cell::new(shorten_address(&w.address)).add_attribute(Attribute::Dim),
            key_icon,
        ]);
    }

    println!("{table}");
}

fn shorten_address(addr: &str) -> String {
    crate::util::shorten_for_display(addr)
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

// escape_like lives in crate::util now
