//! `wlt scan` — detect on-chain activity for tracked wallets.
//!
//! Two-tier scanning:
//!   - Tier 1 (cheap): eth_getTransactionCount per (wallet, chain).
//!     Detects outgoing activity. ~50ms per call. Works on every RPC.
//!   - Tier 2 (rich):  alchemy_getAssetTransfers for full detail when
//!     nonce moved or --deep was passed. Requires Alchemy endpoint.
//!     Catches incoming transfers (which nonce alone misses).
//!
//! For Solana, getSignaturesForAddress is the equivalent of tier 1+2
//! since one call returns the recent signature list.
//!
//! Results land in the `wallet_activity` table. The command does not
//! display historical data — `wlt show <name>` does that.

use chrono::Local;
use colored::Colorize;
use rusqlite::Connection;

use crate::chain::registry::{self, Chain};
use crate::chain::rpc_client::{self, TransferDirection};
use crate::model::ChainFamily;
use crate::store::rpc;

/// Threshold above which `wlt scan` requires explicit confirmation
/// before making N RPC calls. Protects Alchemy quota and rate limits.
const SCAN_CONFIRM_THRESHOLD: usize = 50;

pub fn run(
    name: Option<String>,
    chain_filter: Option<String>,
    deep: bool,
    yes: bool,
) -> Result<(), String> {
    let conn = crate::util::db()?;

    // Resolve target wallets
    let wallets = load_target_wallets(&conn, name.as_deref())?;
    if wallets.is_empty() {
        eprintln!("No wallets to scan.");
        return Ok(());
    }

    // Resolve target chains
    let chains: Vec<&'static Chain> = match chain_filter.as_deref() {
        Some(id) => vec![registry::validate(id)?],
        None => registry::CHAINS.iter().collect(),
    };

    // Filter out compromised/retired wallets BEFORE counting so the
    // "Scanning N wallets" line reflects what will actually be scanned.
    // When the user names a specific wallet, scan it regardless of status.
    let scannable: Vec<&TargetWallet> = if name.is_some() {
        wallets.iter().collect()
    } else {
        wallets
            .iter()
            .filter(|w| w.status != "compromised" && w.status != "retired")
            .collect()
    };

    let mode = if deep { "deep" } else { "quick" };
    let total_calls = scannable.len() * chains.len();

    // Warn before a wide scan that could hit Alchemy quotas. The
    // threshold is generous (50 RPC calls) — beyond that, ask for
    // confirmation unless --yes was passed or a specific wallet/chain
    // was named.
    if total_calls > SCAN_CONFIRM_THRESHOLD && !yes && name.is_none() && chain_filter.is_none() {
        use std::io::{self, Write};
        println!(
            "{} About to scan {} (wallet × chain) combinations.",
            "⚠".yellow(),
            total_calls
        );
        println!(
            "{}",
            "  This may consume Alchemy quota or hit public RPC rate limits.".dimmed()
        );
        print!("Proceed? (y/N): ");
        io::stdout().flush().ok();
        let mut input = String::new();
        io::stdin()
            .read_line(&mut input)
            .map_err(|e| format!("Failed to read input: {}", e))?;
        if !matches!(input.trim().to_lowercase().as_str(), "y" | "yes") {
            return Err("Scan cancelled.".to_string());
        }
    }

    println!(
        "{} {} wallet{}, {} chain{} ({})",
        "Scanning".bold(),
        scannable.len(),
        if scannable.len() == 1 { "" } else { "s" },
        chains.len(),
        if chains.len() == 1 { "" } else { "s" },
        mode.dimmed()
    );
    println!();

    let mut total_chains_active = 0;
    let mut total_new_activity = 0;
    let mut total_errors = 0;

    for w in &scannable {
        let family: ChainFamily = w.chain_family.parse().unwrap_or(ChainFamily::Evm);
        let mut chains_for_wallet: Vec<&Chain> = chains
            .iter()
            .copied()
            .filter(|c| c.family == family)
            .collect();
        chains_for_wallet.sort_by_key(|c| c.id);

        if chains_for_wallet.is_empty() {
            // Bitcoin wallets land here because the chain registry has
            // no Bitcoin entries (yet). Surface a clear note instead of
            // silently skipping so the user knows scan didn't run.
            if family == ChainFamily::Bitcoin {
                println!(
                    "  {} {}",
                    w.name.bold().cyan(),
                    "(bitcoin scanning not yet implemented — skipped)".dimmed()
                );
            }
            continue;
        }

        println!("  {}", w.name.bold().cyan());

        for chain in chains_for_wallet {
            let Some(rpc_url) = rpc::resolve(chain.id) else {
                // No RPC configured — quietly skip
                continue;
            };

            match scan_one(&conn, w, chain, &rpc_url, deep) {
                Ok(ScanResult::NoActivity) => {
                    // Nothing to show — keep output tight
                }
                Ok(ScanResult::Existing { nonce }) => {
                    println!(
                        "    {:<14} {} {}",
                        chain.id.dimmed(),
                        format!("nonce {}", nonce).dimmed(),
                        "(unchanged)".dimmed()
                    );
                    total_chains_active += 1;
                }
                Ok(ScanResult::New {
                    old_nonce,
                    new_nonce,
                    detail,
                }) => {
                    let arrow = if old_nonce.is_some() {
                        format!("{} → {}", old_nonce.unwrap_or(0), new_nonce)
                    } else {
                        format!("{}", new_nonce)
                    };
                    let detail_str = detail.unwrap_or_else(|| "no detail".to_string());
                    let nonce_label = format!("nonce {}", arrow);
                    let detail_label = format!("({})", detail_str);
                    println!(
                        "    {:<14} {} {}",
                        chain.id.green(),
                        nonce_label,
                        detail_label.dimmed()
                    );
                    total_chains_active += 1;
                    total_new_activity += 1;
                }
                Err(e) => {
                    println!(
                        "    {:<14} {} {}",
                        chain.id.yellow(),
                        "error:".yellow(),
                        e.dimmed()
                    );
                    total_errors += 1;
                }
            }
        }
    }

    println!();
    println!(
        "{} {} active chain{}, {} new tx, {} error{}",
        "✓".green().bold(),
        total_chains_active,
        if total_chains_active == 1 { "" } else { "s" },
        total_new_activity,
        total_errors,
        if total_errors == 1 { "" } else { "s" }
    );

    Ok(())
}

// ── Per-(wallet, chain) scan ─────────────────────────────────────────

enum ScanResult {
    /// Wallet has zero outgoing activity and we have no record.
    NoActivity,
    /// Existing record matches what we just queried — nothing to update.
    Existing { nonce: u64 },
    /// New activity detected.
    New {
        old_nonce: Option<u64>,
        new_nonce: u64,
        detail: Option<String>,
    },
}

fn scan_one(
    conn: &Connection,
    wallet: &TargetWallet,
    chain: &Chain,
    rpc_url: &str,
    deep: bool,
) -> Result<ScanResult, String> {
    let now = Local::now().to_rfc3339();

    // Wrap the read-then-write in a transaction so two concurrent
    // `wlt scan` invocations can't both read the same prior state
    // and have one of their writes silently overwritten by the
    // other. With WAL + busy_timeout, the second tx waits briefly
    // and then sees the first one's commit.
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| format!("Failed to begin scan transaction: {}", e))?;

    // Look up prior state
    let prior: Option<(Option<i64>, Option<String>)> = tx
        .query_row(
            "SELECT last_nonce, last_tx_hash FROM wallet_activity
             WHERE wallet_name = ?1 AND chain = ?2",
            rusqlite::params![wallet.name, chain.id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .ok();
    // Cast i64 → u64 with bounds check. SQLite stores nonce as INTEGER
    // (signed 64-bit), but nonces are unsigned. A negative value means
    // the column was somehow corrupted; treat as no record.
    let prior_nonce: Option<u64> = prior
        .as_ref()
        .and_then(|(n, _)| n.and_then(|v| if v >= 0 { Some(v as u64) } else { None }));

    let result = match chain.family {
        // Bitcoin is in the type system but no Bitcoin chains are
        // registered, and `eth_get_transaction_count` is not a
        // Bitcoin RPC method anyway. If a Bitcoin chain is ever
        // added to the registry, it'll need its own scan branch
        // (mempool.space, blockstream, etc).
        ChainFamily::Bitcoin => {
            tx.commit().ok();
            return Err(
                "Bitcoin scanning is not yet implemented. Use a block explorer manually."
                    .to_string(),
            );
        }
        ChainFamily::Evm => {
            // Tier 1: nonce probe
            let new_nonce = rpc_client::eth_get_transaction_count(rpc_url, &wallet.address)?;

            // Skip silent zero-activity if we've never seen this wallet here
            if new_nonce == 0 && prior_nonce.is_none() {
                ScanResult::NoActivity
            } else {
                // Update timestamp regardless
                let unchanged = prior_nonce == Some(new_nonce);
                if unchanged && !deep {
                    upsert_activity_minimal(&tx, &wallet.name, chain.id, new_nonce, &now)?;
                    ScanResult::Existing { nonce: new_nonce }
                } else {
                    // Tier 2: rich detail (when supported)
                    let detail = if rpc_url.contains("alchemy.com") {
                        fetch_evm_detail(rpc_url, &wallet.address).ok()
                    } else {
                        None
                    };

                    let last_tx_hash = detail.as_ref().and_then(|d| d.last_hash.clone());
                    let last_block = detail.as_ref().and_then(|d| d.last_block);
                    upsert_activity(
                        &tx,
                        &wallet.name,
                        chain.id,
                        Some(new_nonce as i64),
                        last_tx_hash.as_deref(),
                        last_block.map(|b| b as i64),
                        None,
                        &now,
                    )?;

                    ScanResult::New {
                        old_nonce: prior_nonce,
                        new_nonce,
                        detail: detail.map(|d| d.summary),
                    }
                }
            }
        }
        ChainFamily::Solana => {
            let sigs = rpc_client::sol_get_signatures(rpc_url, &wallet.address)?;
            if sigs.is_empty() {
                if prior.is_none() {
                    ScanResult::NoActivity
                } else {
                    upsert_activity_minimal(&tx, &wallet.name, chain.id, 0, &now)?;
                    ScanResult::Existing { nonce: 0 }
                }
            } else {
                let latest = &sigs[0];
                let prior_hash = prior.as_ref().and_then(|(_, h)| h.clone());

                let unchanged = prior_hash.as_deref() == Some(latest.signature.as_str());
                if unchanged && !deep {
                    upsert_activity_minimal(
                        &tx,
                        &wallet.name,
                        chain.id,
                        sigs.len() as u64,
                        &now,
                    )?;
                    ScanResult::Existing {
                        nonce: sigs.len() as u64,
                    }
                } else {
                    upsert_activity(
                        &tx,
                        &wallet.name,
                        chain.id,
                        Some(sigs.len() as i64),
                        Some(&latest.signature),
                        Some(latest.slot as i64),
                        latest.block_time.map(|t| t.to_string()),
                        &now,
                    )?;
                    ScanResult::New {
                        old_nonce: prior_nonce,
                        new_nonce: sigs.len() as u64,
                        detail: Some(format!("slot {}", latest.slot)),
                    }
                }
            }
        }
    };

    tx.commit()
        .map_err(|e| format!("Failed to commit scan: {}", e))?;
    Ok(result)
}

struct EvmDetail {
    last_hash: Option<String>,
    last_block: Option<u64>,
    summary: String,
}

fn fetch_evm_detail(rpc_url: &str, address: &str) -> Result<EvmDetail, String> {
    // Try outgoing first
    let outgoing =
        rpc_client::alchemy_get_asset_transfers(rpc_url, address, TransferDirection::From, 1)?;
    let incoming =
        rpc_client::alchemy_get_asset_transfers(rpc_url, address, TransferDirection::To, 1)?;

    // Pick the most recent of the two
    let latest = match (outgoing.first(), incoming.first()) {
        (Some(o), Some(i)) => {
            if o.block_num >= i.block_num {
                Some((o, "out"))
            } else {
                Some((i, "in"))
            }
        }
        (Some(o), None) => Some((o, "out")),
        (None, Some(i)) => Some((i, "in")),
        (None, None) => None,
    };

    let Some((tx, direction)) = latest else {
        return Ok(EvmDetail {
            last_hash: None,
            last_block: None,
            summary: "no transfers".to_string(),
        });
    };

    let value_str = match (tx.value, tx.asset.as_deref()) {
        (Some(v), Some(asset)) => format!("{} {}", v, asset),
        (Some(v), None) => format!("{}", v),
        _ => tx.category.clone(),
    };

    let summary = format!("{} {} block {}", direction, value_str, tx.block_num);

    Ok(EvmDetail {
        last_hash: Some(tx.hash.clone()),
        last_block: Some(tx.block_num),
        summary,
    })
}

// ── DB helpers ───────────────────────────────────────────────────────

#[allow(clippy::too_many_arguments)]
fn upsert_activity(
    conn: &Connection,
    wallet_name: &str,
    chain_id: &str,
    nonce: Option<i64>,
    tx_hash: Option<&str>,
    block: Option<i64>,
    tx_time: Option<String>,
    scanned_at: &str,
) -> Result<(), String> {
    conn.execute(
        "INSERT INTO wallet_activity (
            wallet_name, chain, last_nonce, last_tx_hash, last_block, last_tx_time, last_scanned
        ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)
        ON CONFLICT(wallet_name, chain) DO UPDATE SET
            last_nonce   = excluded.last_nonce,
            last_tx_hash = COALESCE(excluded.last_tx_hash, wallet_activity.last_tx_hash),
            last_block   = COALESCE(excluded.last_block,   wallet_activity.last_block),
            last_tx_time = COALESCE(excluded.last_tx_time, wallet_activity.last_tx_time),
            last_scanned = excluded.last_scanned",
        rusqlite::params![
            wallet_name,
            chain_id,
            nonce,
            tx_hash,
            block,
            tx_time,
            scanned_at
        ],
    )
    .map_err(|e| format!("Failed to upsert activity: {}", e))?;
    Ok(())
}

fn upsert_activity_minimal(
    conn: &Connection,
    wallet_name: &str,
    chain_id: &str,
    nonce: u64,
    scanned_at: &str,
) -> Result<(), String> {
    conn.execute(
        "INSERT INTO wallet_activity (wallet_name, chain, last_nonce, last_scanned)
         VALUES (?1, ?2, ?3, ?4)
         ON CONFLICT(wallet_name, chain) DO UPDATE SET
            last_nonce = excluded.last_nonce,
            last_scanned = excluded.last_scanned",
        rusqlite::params![wallet_name, chain_id, nonce as i64, scanned_at],
    )
    .map_err(|e| format!("Failed to upsert activity: {}", e))?;
    Ok(())
}

// ── Wallet loader ────────────────────────────────────────────────────

struct TargetWallet {
    name: String,
    address: String,
    chain_family: String,
    status: String,
}

fn load_target_wallets(conn: &Connection, name: Option<&str>) -> Result<Vec<TargetWallet>, String> {
    let query = match name {
        Some(_) => "SELECT name, address, chain_family, status FROM wallets WHERE name = ?1",
        None => "SELECT name, address, chain_family, status FROM wallets ORDER BY owner, name",
    };

    let mut stmt = conn
        .prepare(query)
        .map_err(|e| format!("Query error: {}", e))?;

    let rows = if let Some(n) = name {
        stmt.query_map([n], row_to_target)
            .map_err(|e| format!("Query error: {}", e))?
            .filter_map(|r| r.ok())
            .collect::<Vec<_>>()
    } else {
        stmt.query_map([], row_to_target)
            .map_err(|e| format!("Query error: {}", e))?
            .filter_map(|r| r.ok())
            .collect::<Vec<_>>()
    };

    if let (true, Some(n)) = (rows.is_empty(), name) {
        return Err(format!("Wallet '{}' not found.", n));
    }
    Ok(rows)
}

fn row_to_target(row: &rusqlite::Row) -> rusqlite::Result<TargetWallet> {
    Ok(TargetWallet {
        name: row.get(0)?,
        address: row.get(1)?,
        chain_family: row.get(2)?,
        status: row.get(3)?,
    })
}
