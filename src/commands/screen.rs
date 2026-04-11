//! `wlt screen <target>` — identify and assess any address or wallet name.
//!
//! Single command for "tell me about this thing." Three input shapes:
//!   1. Wallet name → leads with full local detail
//!   2. Contact name → leads with contact detail
//!   3. Raw address → "not found locally" + identification + explorer URLs
//!
//! Optional behaviors via flags:
//!   --ens       Reverse-resolve ENS for EVM addresses (one RPC call)
//!   --open      Open primary explorer in browser
//!   --sanctions Run Chainalysis check (placeholder until API key wired)
//!
//! `wlt whois` is a thin alias around the same code path.

use colored::Colorize;
use rusqlite::Connection;

use crate::chain::registry;
use crate::model::ChainFamily;
use crate::term;

pub fn run(target: &str, ens: bool, open_browser: bool, sanctions: bool) -> Result<(), String> {
    let conn = crate::util::db()?;

    let what = classify(&conn, target);
    println!();

    match what {
        TargetKind::WalletName(name) => screen_wallet(&conn, &name, ens, open_browser, sanctions)?,
        TargetKind::EvmAddress(addr) => {
            screen_address(&conn, &addr, ChainFamily::Evm, ens, open_browser, sanctions)?
        }
        TargetKind::SolanaAddress(addr) => screen_address(
            &conn,
            &addr,
            ChainFamily::Solana,
            false, // ENS not applicable
            open_browser,
            sanctions,
        )?,
        TargetKind::Unknown => {
            return Err(format!(
                "Could not interpret '{}' as a wallet name, EVM address, or Solana address.",
                target
            ));
        }
    }

    println!();
    Ok(())
}

// ── Classification ──────────────────────────────────────────────────

#[allow(dead_code)]
enum TargetKind {
    WalletName(String),
    EvmAddress(String),
    SolanaAddress(String),
    Unknown,
}

fn classify(conn: &Connection, target: &str) -> TargetKind {
    // EVM address: 0x + 40 hex (unambiguous — wallet names can't start with 0x
    // and be exactly 42 chars without colliding with this pattern, but if a
    // user really did create a wallet named "0x...42hex" we still let the
    // address path win because that's the more specific intent)
    if target.starts_with("0x")
        && target.len() == 42
        && target[2..].chars().all(|c| c.is_ascii_hexdigit())
    {
        return TargetKind::EvmAddress(target.to_string());
    }

    // BEFORE classifying as a Solana address, check whether the target
    // is actually the name of a wallet in the local DB. Solana addresses
    // and base58 wallet names can collide (32-44 base58 chars). Wallet
    // names take priority since they're more specific user intent.
    let is_wallet_name: bool = conn
        .query_row(
            "SELECT COUNT(*) FROM wallets WHERE name = ?1",
            [target],
            |row| row.get::<_, i64>(0),
        )
        .map(|c| c > 0)
        .unwrap_or(false);
    if is_wallet_name {
        return TargetKind::WalletName(target.to_string());
    }

    // Solana address: 32-44 base58 chars
    if target.len() >= 32 && target.len() <= 44 {
        const B58: &str = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
        if target.chars().all(|c| B58.contains(c)) {
            return TargetKind::SolanaAddress(target.to_string());
        }
    }
    // Otherwise treat as wallet name (will fail to find and report cleanly)
    TargetKind::WalletName(target.to_string())
}

// ── Screen by wallet name ───────────────────────────────────────────

fn screen_wallet(
    conn: &Connection,
    name: &str,
    ens: bool,
    open_browser: bool,
    sanctions: bool,
) -> Result<(), String> {
    let wallet: Option<WalletSummary> = conn
        .query_row(
            "SELECT name, address, tier, wallet_type, chain_family, status, owner, threshold
             FROM wallets WHERE name = ?1",
            [name],
            |row| {
                Ok(WalletSummary {
                    name: row.get(0)?,
                    address: row.get(1)?,
                    tier: row.get(2)?,
                    wallet_type: row.get(3)?,
                    chain_family: row.get(4)?,
                    status: row.get(5)?,
                    owner: row.get(6)?,
                    threshold: row.get(7)?,
                })
            },
        )
        .ok();

    let Some(w) = wallet else {
        return Err(crate::util::wallet_not_found(conn, name));
    };

    print_wallet_header(&w);

    let family: ChainFamily = w.chain_family.parse().unwrap_or(ChainFamily::Evm);

    if ens && family == ChainFamily::Evm {
        print_ens_lookup(&w.address);
    }
    if sanctions {
        print_sanctions_placeholder(&w.address);
    }
    print_explorer_links(&w.address, family);
    if w.wallet_type == "safe" {
        let url = format!("https://app.safe.global/eth:{}", w.address);
        println!(
            "  {:<14} {}",
            "Safe UI:".dimmed(),
            term::hyperlink(&url, &url).cyan()
        );
    } else if w.wallet_type == "squads" {
        let url = format!("https://v4.squads.so/squad/{}", w.address);
        println!(
            "  {:<14} {}",
            "Squads UI:".dimmed(),
            term::hyperlink(&url, &url).cyan()
        );
    }

    if open_browser {
        let url = primary_explorer_url(&w.address, family);
        let _ = open::that(&url);
        println!();
        println!("  {} {}", "Opened:".dimmed(), url.dimmed());
    }

    Ok(())
}

// ── Screen by raw address ───────────────────────────────────────────

fn screen_address(
    conn: &Connection,
    address: &str,
    family: ChainFamily,
    ens: bool,
    open_browser: bool,
    sanctions: bool,
) -> Result<(), String> {
    let primary_url = primary_explorer_url(address, family);
    println!("  {}", term::hyperlink(address, &primary_url).bold());
    println!();

    // Local lookup
    let mut found_local = false;

    // 1. Wallet match by address
    if let Ok(name) = conn.query_row(
        "SELECT name FROM wallets WHERE address = ?1",
        [address],
        |row| row.get::<_, String>(0),
    ) {
        println!(
            "  {:<14} found as wallet {} → use `wlt show {}`",
            "Local:".dimmed(),
            name.cyan(),
            name
        );
        found_local = true;
    }

    // 2. Signer match
    if let Ok((wallet, signer_name)) = conn.query_row(
        "SELECT wallet_name, name FROM signers WHERE address = ?1",
        [address],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    ) {
        println!(
            "  {:<14} signer {} on multisig {}",
            "Local:".dimmed(),
            signer_name.cyan(),
            wallet.cyan()
        );
        found_local = true;
    }

    // 3. Contact match
    if let Ok((name, label)) = conn.query_row(
        "SELECT name, label FROM contacts WHERE address = ?1",
        [address],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    ) {
        println!(
            "  {:<14} contact {} ({})",
            "Local:".dimmed(),
            name.cyan(),
            label.dimmed()
        );
        found_local = true;
    }

    if !found_local {
        println!(
            "  {:<14} {}",
            "Local:".dimmed(),
            "not found in wallets, signers, or contacts".dimmed()
        );
    }

    if ens && family == ChainFamily::Evm {
        print_ens_lookup(address);
    }
    if sanctions {
        // Chainalysis screening expects EVM addresses. Calling it for
        // Bitcoin or Solana addresses wastes API quota and produces
        // false-clean results because the address shape isn't valid
        // for the screening endpoint. Match the ENS gate above.
        if family == ChainFamily::Evm {
            print_sanctions_placeholder(address);
        } else {
            println!(
                "  {:<14} {}",
                "Sanctions:".dimmed(),
                "(skipped — sanctions screening only supports EVM addresses)".dimmed()
            );
        }
    }
    println!();
    print_explorer_links(address, family);

    if open_browser {
        let url = primary_explorer_url(address, family);
        let _ = open::that(&url);
        println!();
        println!("  {} {}", "Opened:".dimmed(), url.dimmed());
    }

    Ok(())
}

// ── Display helpers ─────────────────────────────────────────────────

struct WalletSummary {
    name: String,
    address: String,
    tier: String,
    wallet_type: String,
    chain_family: String,
    status: String,
    owner: String,
    threshold: Option<String>,
}

fn print_wallet_header(w: &WalletSummary) {
    let status_label = match w.status.as_str() {
        "compromised" => "✗ COMPROMISED".white().on_red().bold().to_string(),
        "retired" => "○ retired".dimmed().to_string(),
        "winding-down" => "◌ winding down".yellow().to_string(),
        _ => "● active".green().to_string(),
    };

    println!("  {} {}", w.name.bold(), status_label);
    // Per chain-family explorer URL. The previous version routed
    // Bitcoin to etherscan via the catch-all `_` arm, producing dead
    // links for BTC wallets. Match every known chain explicitly so
    // a future chain family fails to compile until it's handled.
    let primary_url = match w.chain_family.as_str() {
        "solana" => format!("https://solscan.io/account/{}", w.address),
        "bitcoin" => format!("https://mempool.space/address/{}", w.address),
        _ => format!("https://etherscan.io/address/{}", w.address),
    };
    println!("  {}", term::hyperlink(&w.address, &primary_url).cyan());
    println!();

    let mut details = vec![
        format!("{} {}", "tier:".dimmed(), w.tier),
        format!("{} {}", "type:".dimmed(), w.wallet_type),
        format!("{} {}", "chain:".dimmed(), w.chain_family),
        format!("{} {}", "owner:".dimmed(), w.owner),
    ];
    if let Some(ref t) = w.threshold {
        details.push(format!("{} {}", "threshold:".dimmed(), t));
    }
    println!("  {}", details.join("  "));
}

fn print_ens_lookup(address: &str) {
    use crate::chain::ens;
    use crate::store::rpc;

    let Some(eth_url) = rpc::resolve("eth") else {
        println!(
            "  {:<14} {}",
            "ENS:".dimmed(),
            "skipped (no eth RPC configured)".dimmed()
        );
        return;
    };

    match ens::reverse_lookup(&eth_url, address) {
        Ok(Some(result)) => {
            let verified_marker = if result.verified {
                "✓ verified".green().to_string()
            } else {
                "⚠ unverified — name may be spoofed".yellow().to_string()
            };
            println!(
                "  {:<14} {} {}",
                "ENS:".dimmed(),
                result.name.cyan().bold(),
                format!("({})", verified_marker).dimmed()
            );
        }
        Ok(None) => {
            println!(
                "  {:<14} {}",
                "ENS:".dimmed(),
                "no reverse record set".dimmed()
            );
        }
        Err(e) => {
            println!(
                "  {:<14} {} {}",
                "ENS:".dimmed(),
                "✗".red(),
                format!("lookup failed: {}", e).dimmed()
            );
        }
    }
}

fn print_sanctions_placeholder(address: &str) {
    // Chainalysis Free Sanctions Screening API:
    //   https://public.chainalysis.com/api/v1/address/<addr>
    // Requires registration to obtain a free API key, passed as the
    // X-API-Key header. Returns:
    //   { "identifications": [ { "category": "sanctions", "name": "...", ... } ] }
    // Empty identifications means clean.
    //
    // Get a key at https://go.chainalysis.com/free-sanctions-screening-api.html
    // then configure it with: wlt config set chainalysis.api_key <KEY>

    use crate::store::config;

    let api_key = match config::resolve("chainalysis.api_key") {
        Some(k) if !k.is_empty() => k,
        _ => {
            println!(
                "  {:<14} {} no API key configured",
                "Sanctions:".dimmed(),
                "?".yellow()
            );
            println!(
                "                  {}",
                "wlt config set chainalysis.api_key <KEY>".dimmed()
            );
            println!(
                "                  {}",
                "https://go.chainalysis.com/free-sanctions-screening-api.html".dimmed()
            );
            return;
        }
    };

    let url = format!("https://public.chainalysis.com/api/v1/address/{}", address);

    let resp = match ureq::get(&url)
        .timeout(std::time::Duration::from_secs(5))
        .set("X-API-Key", &api_key)
        .set("Accept", "application/json")
        .call()
    {
        Ok(r) => r,
        Err(e) => {
            println!(
                "  {:<14} {} {}",
                "Sanctions:".dimmed(),
                "✗".red(),
                format!("check failed: {}", e).dimmed()
            );
            return;
        }
    };

    if resp.status() != 200 {
        println!(
            "  {:<14} {} HTTP {}",
            "Sanctions:".dimmed(),
            "✗".red(),
            resp.status()
        );
        return;
    }

    let json: serde_json::Value = match resp.into_json() {
        Ok(v) => v,
        Err(e) => {
            println!(
                "  {:<14} {} bad response: {}",
                "Sanctions:".dimmed(),
                "✗".red(),
                e
            );
            return;
        }
    };

    let ids = json.get("identifications").and_then(|v| v.as_array());

    match ids {
        Some(arr) if arr.is_empty() => {
            println!(
                "  {:<14} {} clean (Chainalysis public sanctions list)",
                "Sanctions:".dimmed(),
                "✓".green()
            );
        }
        Some(arr) => {
            println!(
                "  {:<14} {} {} match{}",
                "Sanctions:".dimmed(),
                "✗".red().bold(),
                arr.len(),
                if arr.len() == 1 { "" } else { "es" }
            );
            for hit in arr {
                let category = hit
                    .get("category")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unknown");
                let name = hit
                    .get("name")
                    .and_then(|v| v.as_str())
                    .unwrap_or("unnamed");
                let description = hit
                    .get("description")
                    .and_then(|v| v.as_str())
                    .unwrap_or("");
                println!("                  {} {}", category.red(), name.bold());
                if !description.is_empty() {
                    println!("                  {}", description.dimmed());
                }
            }
        }
        None => {
            println!(
                "  {:<14} {} unexpected response shape",
                "Sanctions:".dimmed(),
                "?".yellow()
            );
        }
    }
}

fn print_explorer_links(address: &str, family: ChainFamily) {
    println!("  {}", "Look up online:".dimmed());

    let print = |label: &str, url: String| {
        println!(
            "    {:<10} {}",
            format!("{}:", label).dimmed(),
            term::hyperlink(&url, &url).cyan()
        );
    };

    match family {
        ChainFamily::Evm => {
            for chain in registry::CHAINS
                .iter()
                .filter(|c| c.family == ChainFamily::Evm && !c.testnet)
            {
                print(chain.id, chain.address_url(address));
            }
            print("debank", format!("https://debank.com/profile/{}", address));
            print("revoke", format!("https://revoke.cash/address/{}", address));
        }
        ChainFamily::Solana => {
            for chain in registry::CHAINS
                .iter()
                .filter(|c| c.family == ChainFamily::Solana)
            {
                print(chain.id, chain.address_url(address));
            }
        }
        ChainFamily::Bitcoin => {
            print("btc", format!("https://mempool.space/address/{}", address));
        }
    }
}

fn primary_explorer_url(address: &str, family: ChainFamily) -> String {
    match family {
        ChainFamily::Evm => format!("https://etherscan.io/address/{}", address),
        ChainFamily::Solana => format!("https://solscan.io/account/{}", address),
        ChainFamily::Bitcoin => format!("https://mempool.space/address/{}", address),
    }
}
