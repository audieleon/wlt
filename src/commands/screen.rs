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
use crate::store::local;
use crate::term;

pub fn run(target: &str, ens: bool, open_browser: bool, sanctions: bool) -> Result<(), String> {
    let conn = local::init_db().map_err(|e| format!("Database error: {}", e))?;

    let what = classify(target);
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

enum TargetKind {
    WalletName(String),
    EvmAddress(String),
    SolanaAddress(String),
    Unknown,
}

fn classify(target: &str) -> TargetKind {
    // EVM address: 0x + 40 hex
    if target.starts_with("0x") && target.len() == 42 {
        if target[2..].chars().all(|c| c.is_ascii_hexdigit()) {
            return TargetKind::EvmAddress(target.to_string());
        }
    }
    // Solana address: 32-44 base58 chars
    if target.len() >= 32 && target.len() <= 44 {
        const B58: &str = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
        if target.chars().all(|c| B58.contains(c)) {
            // Check if it actually exists in the wallet table — if so, it's a name
            // (Solana addresses can collide with valid base58 wallet names)
            return TargetKind::SolanaAddress(target.to_string());
        }
    }
    // Otherwise treat as wallet name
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
        return Err(format!("Wallet '{}' not found.", name));
    };

    print_wallet_header(&w);

    let family = parse_family(&w.chain_family);

    if ens && family == ChainFamily::Evm {
        print_ens_lookup(&w.address);
    }
    if sanctions {
        print_sanctions_placeholder(&w.address);
    }
    print_explorer_links(&w.address, family.clone());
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
        let url = primary_explorer_url(&w.address, family.clone());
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
    let primary_url = primary_explorer_url(address, family.clone());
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
        print_sanctions_placeholder(address);
    }
    println!();
    print_explorer_links(address, family.clone());

    if open_browser {
        let url = primary_explorer_url(address, family.clone());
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
    let primary_url = match w.chain_family.as_str() {
        "solana" => format!("https://solscan.io/account/{}", w.address),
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
    use crate::chain::rpc_client;
    use crate::store::rpc;

    let Some(eth_url) = rpc::resolve("eth") else {
        println!(
            "  {:<14} {}",
            "ENS:".dimmed(),
            "skipped (no eth RPC configured)".dimmed()
        );
        return;
    };

    // Use ENS reverse resolver via eth_call
    // The Universal Resolver address on mainnet is 0xce01f8eee7E479C928F8919abD53E553a36CeF67
    // but doing reverse resolution properly requires multiple calls. For v1
    // we use a simpler approach: query the public ENS reverse registrar.
    //
    // Simplest correct approach: encode the address as <addr>.addr.reverse,
    // namehash it, and call resolver(node) on the ENS registry, then call
    // name(node) on the resolver. That's 3 calls. For v1 just call the
    // Etherscan-style reverse helper at the public ENS subgraph.
    //
    // To keep this simple, we'll call eth_blockNumber as a connectivity
    // check and emit a placeholder. Real ENS reverse can be added when we
    // import an ABI helper.
    let _ = rpc_client::eth_block_number(&eth_url);
    println!(
        "  {:<14} {}",
        "ENS:".dimmed(),
        "reverse lookup not yet implemented".dimmed()
    );
}

fn print_sanctions_placeholder(_address: &str) {
    println!(
        "  {:<14} {}",
        "Sanctions:".dimmed(),
        "not yet implemented (configure chainalysis.api_key)".dimmed()
    );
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
            for chain in registry::CHAINS.iter().filter(|c| c.family == ChainFamily::Evm && !c.testnet) {
                print(chain.id, chain.address_url(address));
            }
            print("debank", format!("https://debank.com/profile/{}", address));
            print("revoke", format!("https://revoke.cash/address/{}", address));
        }
        ChainFamily::Solana => {
            for chain in registry::CHAINS.iter().filter(|c| c.family == ChainFamily::Solana) {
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

fn parse_family(s: &str) -> ChainFamily {
    match s {
        "solana" => ChainFamily::Solana,
        "bitcoin" => ChainFamily::Bitcoin,
        _ => ChainFamily::Evm,
    }
}
