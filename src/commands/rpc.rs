//! `wlt rpc` family — manage RPC endpoint configuration.
//!
//! All endpoints live in `rpc.toml` at the local data directory.
//! Never synced to Bitwarden — these contain API keys.

use colored::Colorize;

use crate::chain::registry;
use crate::store::rpc::{self, RpcConfig};

// ── List ────────────────────────────────────────────────────────────

pub fn list(show_secrets: bool) -> Result<(), String> {
    let cfg = RpcConfig::load()?;

    if cfg.rpc.is_empty() {
        println!("No RPC endpoints configured.");
        println!();
        println!("Quick start:");
        println!("  {}", "wlt rpc alchemy <YOUR_KEY>".cyan());
        println!(
            "  {}",
            "wlt rpc public            (free public endpoints)".cyan()
        );
        return Ok(());
    }

    println!("{}", "Configured RPC endpoints:".bold());
    println!();

    // Render in chain registry order so output is stable and grouped
    // logically (mainnets before testnets, etc.)
    for chain in registry::CHAINS {
        if let Some(url) = cfg.rpc.get(chain.id) {
            let display_url = if show_secrets {
                url.clone()
            } else {
                rpc::mask_url(url)
            };
            let provider = guess_provider(url);
            println!(
                "  {:<14} {} {}",
                chain.id.cyan(),
                display_url,
                if provider.is_empty() {
                    String::new()
                } else {
                    format!("({})", provider).dimmed().to_string()
                }
            );
        }
    }

    // Show any unknown chains that were in rpc.toml but not in the registry.
    // (Shouldn't happen if set() validates, but be defensive.)
    let known: std::collections::HashSet<&str> = registry::CHAINS.iter().map(|c| c.id).collect();
    let unknown: Vec<&String> = cfg
        .rpc
        .keys()
        .filter(|k| !known.contains(k.as_str()))
        .collect();
    if !unknown.is_empty() {
        println!();
        println!("{}", "Unknown chains in rpc.toml:".yellow());
        for k in unknown {
            println!("  {} {}", k.yellow(), rpc::mask_url(&cfg.rpc[k]).dimmed());
        }
    }

    println!();
    println!(
        "{} of {} chains configured.",
        cfg.rpc.len(),
        registry::CHAINS.len()
    );
    if !show_secrets {
        println!("{}", "Use --show-secrets to reveal API keys.".dimmed());
    }
    Ok(())
}

// ── Set ─────────────────────────────────────────────────────────────

pub fn set(chain: &str, url: &str) -> Result<(), String> {
    let chain_info = registry::validate(chain)?;

    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(format!(
            "Invalid URL (must start with http:// or https://): {}",
            url
        ));
    }

    let mut cfg = RpcConfig::load()?;
    let was_set = cfg.rpc.contains_key(chain);
    cfg.set(chain, url)?;
    cfg.save()?;

    let verb = if was_set { "updated" } else { "set" };
    println!(
        "{} {} ({}) {}",
        "✓".green(),
        chain.cyan(),
        chain_info.display.dimmed(),
        verb
    );
    println!("  {}", rpc::mask_url(url).dimmed());

    Ok(())
}

// ── Unset ───────────────────────────────────────────────────────────

pub fn unset(chain: &str) -> Result<(), String> {
    registry::validate(chain)?;

    let mut cfg = RpcConfig::load()?;
    if cfg.unset(chain) {
        cfg.save()?;
        println!("{} {} removed", "✓".green(), chain.cyan());
    } else {
        return Err(format!("No endpoint configured for {}", chain));
    }
    Ok(())
}

// ── Alchemy bulk populate ───────────────────────────────────────────

pub fn alchemy(key: &str, include_testnets: bool) -> Result<(), String> {
    if key.len() < 8 {
        return Err("API key looks too short. Pass your full Alchemy key.".to_string());
    }

    let mut cfg = RpcConfig::load()?;
    let mut count = 0;

    for chain in registry::alchemy_supported() {
        if !include_testnets && chain.testnet {
            continue;
        }
        if let Some(url) = chain.alchemy_url(key) {
            cfg.set(chain.id, &url)?;
            println!(
                "  {} {:<14} {}",
                "+".green(),
                chain.id.cyan(),
                rpc::mask_url(&url).dimmed()
            );
            count += 1;
        }
    }

    cfg.save()?;

    println!();
    println!(
        "{} {} Alchemy endpoint{} configured",
        "✓".green().bold(),
        count,
        if count == 1 { "" } else { "s" }
    );
    if !include_testnets {
        println!(
            "{}",
            "  Add --testnets to also configure sepolia/devnet variants.".dimmed()
        );
    }
    println!(
        "{}",
        "  Run `wlt rpc test all` to verify connectivity.".dimmed()
    );

    Ok(())
}

// ── Public bulk populate ────────────────────────────────────────────

pub fn public() -> Result<(), String> {
    let mut cfg = RpcConfig::load()?;
    let mut added = 0;
    let mut already = 0;

    for chain in registry::CHAINS {
        let Some(public_url) = chain.public_rpc else {
            continue;
        };
        if cfg.rpc.contains_key(chain.id) {
            println!(
                "  {} {:<14} {}",
                "·".dimmed(),
                chain.id.dimmed(),
                "already set".dimmed()
            );
            already += 1;
            continue;
        }
        cfg.set(chain.id, public_url)?;
        println!(
            "  {} {:<14} {}",
            "+".green(),
            chain.id.cyan(),
            public_url.dimmed()
        );
        added += 1;
    }

    cfg.save()?;

    println!();
    println!(
        "{} {} public endpoint{} added ({} already configured)",
        "✓".green().bold(),
        added,
        if added == 1 { "" } else { "s" },
        already
    );
    Ok(())
}

// ── Test ────────────────────────────────────────────────────────────

pub fn test(chain_arg: Option<String>) -> Result<(), String> {
    let chains: Vec<&'static registry::Chain> = match chain_arg.as_deref() {
        None | Some("all") => registry::CHAINS.iter().collect(),
        Some(id) => vec![registry::validate(id)?],
    };

    let mut ok = 0;
    let mut fail = 0;
    let mut skipped = 0;

    println!("{}", "Testing RPC endpoints...".bold());
    println!();

    for chain in chains {
        let Some(url) = rpc::resolve(chain.id) else {
            // Only report missing if user asked specifically
            if chain_arg.is_some() && chain_arg.as_deref() != Some("all") {
                println!("  {} {} no endpoint configured", "?".yellow(), chain.id);
                skipped += 1;
            } else {
                skipped += 1;
            }
            continue;
        };

        let result = test_endpoint(&chain.family, &url);
        match result {
            Ok(detail) => {
                println!(
                    "  {} {:<14} {} {}",
                    "✓".green(),
                    chain.id.cyan(),
                    rpc::mask_url(&url).dimmed(),
                    format!("({})", detail).dimmed()
                );
                ok += 1;
            }
            Err(e) => {
                println!(
                    "  {} {:<14} {} {}",
                    "✗".red(),
                    chain.id.red(),
                    rpc::mask_url(&url).dimmed(),
                    e.dimmed()
                );
                fail += 1;
            }
        }
    }

    println!();
    println!("{} ok, {} failed, {} skipped", ok, fail, skipped);

    if fail > 0 {
        return Err(format!("{} endpoint(s) failed", fail));
    }
    Ok(())
}

fn test_endpoint(family: &crate::model::ChainFamily, url: &str) -> Result<String, String> {
    use crate::model::ChainFamily;

    let body = match family {
        ChainFamily::Evm | ChainFamily::Bitcoin => {
            r#"{"jsonrpc":"2.0","method":"eth_blockNumber","params":[],"id":1}"#
        }
        ChainFamily::Solana => r#"{"jsonrpc":"2.0","method":"getSlot","params":[],"id":1}"#,
    };

    let resp = ureq::post(url)
        .timeout(std::time::Duration::from_secs(5))
        .set("content-type", "application/json")
        .send_string(body)
        .map_err(|e| format!("request failed: {}", short_err(&e.to_string())))?;

    if resp.status() != 200 {
        return Err(format!("HTTP {}", resp.status()));
    }

    let json: serde_json::Value = resp
        .into_json()
        .map_err(|e| format!("bad json: {}", short_err(&e.to_string())))?;

    if let Some(err) = json.get("error") {
        return Err(format!("rpc error: {}", short_err(&err.to_string())));
    }

    if let Some(result) = json.get("result") {
        match family {
            ChainFamily::Evm | ChainFamily::Bitcoin => {
                // result is hex string like "0x1234abc"
                let hex = result.as_str().unwrap_or("");
                if let Some(stripped) = hex.strip_prefix("0x") {
                    if let Ok(n) = u64::from_str_radix(stripped, 16) {
                        return Ok(format!("block {}", n));
                    }
                }
                Ok("ok".to_string())
            }
            ChainFamily::Solana => {
                let slot = result.as_u64().unwrap_or(0);
                Ok(format!("slot {}", slot))
            }
        }
    } else {
        Err("no result in response".to_string())
    }
}

fn short_err(s: &str) -> String {
    if s.len() > 80 {
        format!("{}…", &s[..80])
    } else {
        s.to_string()
    }
}

fn guess_provider(url: &str) -> &'static str {
    if url.contains("alchemy.com") {
        "alchemy"
    } else if url.contains("infura.io") {
        "infura"
    } else if url.contains("quiknode") || url.contains("quicknode") {
        "quicknode"
    } else if url.contains("hashio.io") {
        "hashio"
    } else if url.contains("cloudflare") {
        "cloudflare"
    } else {
        ""
    }
}
