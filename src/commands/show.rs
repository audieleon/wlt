//! `wlt show <name>` — full detail on one wallet.

use colored::Colorize;

use crate::term;

pub fn run(name: &str) -> Result<(), String> {
    let conn = crate::util::db()?;

    // Fetch wallet
    let wallet = conn
        .query_row(
            "SELECT name, tier, wallet_type, chain_family, chains_deployed, chains_planned,
                    address, owner, status, origin, key_storage, threshold,
                    created, last_audit, seed_ref, env_var, accept_risk, tags, purpose
             FROM wallets WHERE name = ?1",
            [name],
            |row| {
                Ok(WalletDetail {
                    name: row.get(0)?,
                    tier: row.get(1)?,
                    wallet_type: row.get(2)?,
                    chain_family: row.get(3)?,
                    chains_deployed: row.get::<_, String>(4)?,
                    chains_planned: row.get::<_, String>(5)?,
                    address: row.get(6)?,
                    owner: row.get(7)?,
                    status: row.get(8)?,
                    origin: row.get(9)?,
                    key_storage: row.get(10)?,
                    threshold: row.get(11)?,
                    created: row.get(12)?,
                    last_audit: row.get(13)?,
                    seed_ref: row.get(14)?,
                    env_var: row.get(15)?,
                    accept_risk: row.get(16)?,
                    tags: row.get::<_, String>(17)?,
                    purpose: row.get(18)?,
                })
            },
        )
        .map_err(|_| crate::util::wallet_not_found(&conn, name))?;

    // Fetch links
    let mut link_stmt = conn
        .prepare(
            "SELECT label, url FROM wallet_links
             WHERE wallet_name = ?1 ORDER BY label",
        )
        .map_err(|e| format!("Query error: {}", e))?;
    let links: Vec<(String, String)> = link_stmt
        .query_map([name], |row| Ok((row.get(0)?, row.get(1)?)))
        .map_err(|e| format!("Query error: {}", e))?
        .filter_map(|r| r.ok())
        .collect();

    // Fetch signers
    let mut signer_stmt = conn
        .prepare(
            "SELECT name, address, device, software, browser_profile, derivation_path
             FROM signers WHERE wallet_name = ?1 ORDER BY name",
        )
        .map_err(|e| format!("Query error: {}", e))?;

    let signers: Vec<SignerDetail> = signer_stmt
        .query_map([name], |row| {
            Ok(SignerDetail {
                name: row.get(0)?,
                address: row.get(1)?,
                device: row.get(2)?,
                software: row.get(3)?,
                browser_profile: row.get(4)?,
                derivation_path: row.get(5)?,
            })
        })
        .map_err(|e| format!("Query error: {}", e))?
        .filter_map(|r| r.ok())
        .collect();

    // Fetch identities
    let mut id_stmt = conn
        .prepare(
            "SELECT identity_type, value, expires
             FROM identities WHERE wallet_name = ?1",
        )
        .map_err(|e| format!("Query error: {}", e))?;

    let identities: Vec<(String, String, Option<String>)> = id_stmt
        .query_map([name], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .map_err(|e| format!("Query error: {}", e))?
        .filter_map(|r| r.ok())
        .collect();

    // Fetch recent journal entries
    let mut journal_stmt = conn
        .prepare(
            "SELECT date, text, tx_hash, tx_chain
             FROM journal WHERE wallet_name = ?1
             ORDER BY date DESC, id DESC LIMIT 10",
        )
        .map_err(|e| format!("Query error: {}", e))?;

    let journal: Vec<JournalDetail> = journal_stmt
        .query_map([name], |row| {
            Ok(JournalDetail {
                date: row.get(0)?,
                text: row.get(1)?,
                tx_hash: row.get(2)?,
                tx_chain: row.get(3)?,
            })
        })
        .map_err(|e| format!("Query error: {}", e))?
        .filter_map(|r| r.ok())
        .collect();

    // ── Display ─────────────────────────────────────────────────

    // Status line
    let status_icon = match wallet.status.as_str() {
        "compromised" => "✗ COMPROMISED".white().on_red().bold().to_string(),
        "retired" => "○ retired".dimmed().to_string(),
        "winding-down" => "◌ winding down".yellow().to_string(),
        _ => "● active".green().to_string(),
    };

    println!();
    print!("  {}  {}", wallet.name.bold(), status_icon);
    if crate::util::is_wallet_dirty(&conn, &wallet.name) {
        print!("  {}", "⚠ unpushed".yellow());
    }
    println!();
    println!();

    // Core info — address is a clickable link to its primary explorer
    let primary_explorer = match wallet.chain_family.as_str() {
        "solana" => format!("https://solscan.io/account/{}", wallet.address),
        "bitcoin" => format!("https://mempool.space/address/{}", wallet.address),
        _ => format!("https://etherscan.io/address/{}", wallet.address),
    };
    let addr_link = term::hyperlink(&wallet.address, &primary_explorer);
    println!("  {:<16} {}", "Address:".dimmed(), addr_link.cyan());
    println!("  {:<16} {}", "Tier:".dimmed(), format_tier(&wallet.tier));
    println!(
        "  {:<16} {}",
        "Type:".dimmed(),
        format_type(&wallet.wallet_type)
    );
    println!("  {:<16} {}", "Chain:".dimmed(), wallet.chain_family);
    if !wallet.chains_deployed.is_empty() {
        println!(
            "  {:<16} {}",
            "Deployed on:".dimmed(),
            wallet.chains_deployed.green()
        );
    }
    if !wallet.chains_planned.is_empty() {
        println!(
            "  {:<16} {}",
            "Planned:".dimmed(),
            wallet.chains_planned.yellow()
        );
    }
    println!("  {:<16} {}", "Owner:".dimmed(), wallet.owner);
    println!("  {:<16} {}", "Origin:".dimmed(), wallet.origin);
    println!(
        "  {:<16} {}",
        "Key storage:".dimmed(),
        format_key_storage(&wallet.key_storage)
    );
    if let Some(ref threshold) = wallet.threshold {
        println!("  {:<16} {}", "Threshold:".dimmed(), threshold.bold());
    }
    println!("  {:<16} {}", "Created:".dimmed(), wallet.created);
    if let Some(ref audit) = wallet.last_audit {
        println!("  {:<16} {}", "Last audit:".dimmed(), audit);
    }
    if let Some(ref seed) = wallet.seed_ref {
        println!("  {:<16} {}", "Seed backup:".dimmed(), seed.green());
    }
    if let Some(ref env) = wallet.env_var {
        println!("  {:<16} {}", "Env var:".dimmed(), env.yellow());
    }
    if !wallet.tags.is_empty() {
        println!("  {:<16} {}", "Tags:".dimmed(), wallet.tags.cyan());
    }
    if let Some(ref purpose) = wallet.purpose {
        println!("  {:<16} {}", "Purpose:".dimmed(), purpose.bold());
    }
    if let Some(ref risk) = wallet.accept_risk {
        println!("  {:<16} {}", "Risk accepted:".dimmed(), risk.yellow());
    }

    // Explorer links — each URL is a clickable hyperlink in supporting terminals.
    // Pulls from the chain registry so new chains added there automatically
    // show up here. If chains_deployed is set, only show those chains;
    // otherwise show eth (or sol) as the canonical default.
    println!();
    println!("  {}", "Explorers:".dimmed());
    let print_link = |label: &str, url: String| {
        println!(
            "    {} {}",
            format!("{}:", label).dimmed(),
            term::hyperlink(&url, &url).cyan()
        );
    };
    let deployed: Vec<String> = wallet
        .chains_deployed
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    let chain_family_enum = match wallet.chain_family.as_str() {
        "solana" => crate::model::ChainFamily::Solana,
        "bitcoin" => crate::model::ChainFamily::Bitcoin,
        _ => crate::model::ChainFamily::Evm,
    };
    if deployed.is_empty() {
        // Default: show the family's primary mainnet
        let default_chain = match chain_family_enum {
            crate::model::ChainFamily::Evm => "eth",
            crate::model::ChainFamily::Solana => "sol",
            crate::model::ChainFamily::Bitcoin => "btc",
        };
        if let Some(c) = crate::chain::registry::get(default_chain) {
            print_link(c.id, c.address_url(&wallet.address));
        }
    } else {
        for id in &deployed {
            if let Some(c) = crate::chain::registry::get(id) {
                print_link(c.id, c.address_url(&wallet.address));
            }
        }
    }

    // Multisig UI link
    if wallet.wallet_type == "safe" {
        let url = format!("https://app.safe.global/eth:{}", wallet.address);
        println!();
        println!(
            "  {:<16} {}",
            "Safe UI:".dimmed(),
            term::hyperlink(&url, &url).cyan()
        );
    } else if wallet.wallet_type == "squads" {
        let url = format!("https://v4.squads.so/squad/{}", wallet.address);
        println!();
        println!(
            "  {:<16} {}",
            "Squads UI:".dimmed(),
            term::hyperlink(&url, &url).cyan()
        );
    }

    // User-defined links — anything the user added with `wlt link add`.
    // Rendered as clickable hyperlinks in supporting terminals so the
    // user can jump straight to a dashboard / pool site / Safe UI.
    if !links.is_empty() {
        println!();
        println!("  {}", "Links:".dimmed());
        for (label, url) in &links {
            println!(
                "    {} {}",
                format!("{}:", label).dimmed(),
                term::hyperlink(url, url).cyan()
            );
        }
    }

    // Signers
    if !signers.is_empty() {
        println!();
        println!(
            "  {} ({})",
            "Signers:".dimmed(),
            wallet.threshold.as_deref().unwrap_or("?")
        );
        for s in &signers {
            let short_addr = shorten_address(&s.address);
            let mut location_parts = vec![s.device.clone(), s.software.clone()];
            if let Some(ref bp) = s.browser_profile {
                location_parts.push(bp.clone());
            }
            let location = location_parts.join(" / ");
            // Two-line layout instead of fixed-width padding so long
            // signer names, locations, and derivation paths don't
            // collide and break column alignment.
            println!("    {} {}", s.name.bold(), short_addr.dimmed());
            println!("      {}", location.dimmed());
            if let Some(ref dp) = s.derivation_path {
                println!("      {} {}", "path:".dimmed(), dp.dimmed());
            }
        }
    }

    // Identities
    if !identities.is_empty() {
        println!();
        println!("  {}", "Identities:".dimmed());
        for (itype, value, expires) in &identities {
            if let Some(exp) = expires {
                println!("    {} = {}  (expires {})", itype, value, exp);
            } else {
                println!("    {} = {}", itype, value);
            }
        }
    }

    // Journal
    if !journal.is_empty() {
        println!();
        println!("  {} (latest {})", "Journal:".dimmed(), journal.len());
        for entry in &journal {
            let mut line = format!("    {} | {}", entry.date.dimmed(), entry.text);
            if let Some(ref tx) = entry.tx_hash {
                let chain = entry.tx_chain.as_deref().unwrap_or("eth");
                let url = format_tx_link(tx, chain);
                let link = term::hyperlink(tx, &url);
                line = format!("{}\n         tx: {}", line, link.dimmed());
            }
            println!("{}", line);
        }
    }

    println!();

    Ok(())
}

fn format_tier(t: &str) -> colored::ColoredString {
    match t {
        "vault" => "vault".cyan().bold(),
        "warm" => "warm".yellow(),
        "hot" => "hot".red(),
        "burner" => "burner".magenta(),
        _ => t.normal(),
    }
}

fn format_type(t: &str) -> &str {
    match t {
        "safe" => "Safe (Gnosis)",
        "squads" => "Squads v4",
        "eoa" => "EOA",
        _ => t,
    }
}

fn format_key_storage(k: &str) -> colored::ColoredString {
    match k {
        "bitwarden" => "Bitwarden".blue(),
        "software" => "wallet software".normal(),
        "device" => "hardware device".cyan(),
        "seed-only" => "seed phrase only".normal(),
        "none" => "none (multisig)".dimmed(),
        _ => k.normal(),
    }
}

fn shorten_address(addr: &str) -> String {
    crate::util::shorten_for_display(addr)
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

struct WalletDetail {
    name: String,
    tier: String,
    wallet_type: String,
    chain_family: String,
    chains_deployed: String,
    chains_planned: String,
    address: String,
    owner: String,
    status: String,
    origin: String,
    key_storage: String,
    threshold: Option<String>,
    created: String,
    last_audit: Option<String>,
    seed_ref: Option<String>,
    env_var: Option<String>,
    accept_risk: Option<String>,
    tags: String,
    purpose: Option<String>,
}

#[allow(dead_code)]
struct SignerDetail {
    name: String,
    address: String,
    device: String,
    software: String,
    browser_profile: Option<String>,
    derivation_path: Option<String>,
}

struct JournalDetail {
    date: String,
    text: String,
    tx_hash: Option<String>,
    tx_chain: Option<String>,
}
