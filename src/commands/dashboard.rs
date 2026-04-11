//! Bare `wlt` — the dashboard.
//!
//! Reads cached data only. Never makes network calls. Two responsibilities:
//!   1. Owner summary (counts of wallets per owner, with compromised flagged).
//!   2. Recent activity from `wallet_activity`, with rows newer than
//!      `device.last_activity_seen_at` highlighted as new.
//!
//! Updates `last_activity_seen_at` to the current time after rendering, so
//! subsequent invocations only highlight what's actually new.
//!
//! Staleness nag: if the most recent scan for any wallet is older than the
//! threshold (12h for active, 24h for vault), prints a hint to run `wlt scan`.

use chrono::{DateTime, Local};
use colored::Colorize;
use rusqlite::Connection;

use crate::store::local;

pub fn run() -> Result<(), String> {
    let conn = match local::init_db() {
        Ok(c) => c,
        Err(_) => {
            println!("wlt v{}", env!("CARGO_PKG_VERSION"));
            println!();
            println!("Run `wlt init` to get started.");
            return Ok(());
        }
    };

    // If COUNT(*) errors here, the DB is in an unrecoverable state and
    // we want the error surfaced rather than silently showing "no wallets".
    let count: i64 = conn
        .query_row("SELECT COUNT(*) FROM wallets", [], |row| row.get(0))
        .map_err(|e| format!("Failed to count wallets: {}", e))?;

    if count == 0 {
        println!("wlt v{}", env!("CARGO_PKG_VERSION"));
        println!();
        println!("No wallets yet. Run `wlt create evm` to get started.");
        return Ok(());
    }

    print_owner_summary(&conn)?;

    // Sync state nag — surface unpushed changes prominently so the
    // user doesn't lose work to a silent forget-to-sync.
    let dirty_count = crate::util::count_dirty_wallets(&conn);
    if dirty_count > 0 {
        println!();
        println!(
            "{} {} wallet{} ha{} unpushed changes — run {}",
            "⚠".yellow().bold(),
            dirty_count,
            if dirty_count == 1 { "" } else { "s" },
            if dirty_count == 1 { "s" } else { "ve" },
            "wlt sync --push".cyan(),
        );
    }

    // Activity section
    let last_seen = read_last_seen_at();
    let activity_rows = load_recent_activity(&conn)?;
    if !activity_rows.is_empty() {
        print_activity(&activity_rows, last_seen.as_deref());
    }

    // Staleness nag
    print_staleness_nag(&conn)?;

    // Footer count
    let total: i64 = conn
        .query_row("SELECT COUNT(*) FROM wallets", [], |row| row.get(0))
        .unwrap_or(0);
    println!();
    println!("{} wallets total. `wlt ls` for full list.", total);

    // Update last_activity_seen_at to NOW so subsequent runs only
    // highlight what's truly newer.
    update_last_seen_at();

    Ok(())
}

fn print_owner_summary(conn: &Connection) -> Result<(), String> {
    let mut stmt = conn
        .prepare(
            "SELECT owner, COUNT(*),
                    SUM(CASE WHEN status = 'compromised' THEN 1 ELSE 0 END)
             FROM wallets GROUP BY owner ORDER BY owner",
        )
        .map_err(|e| format!("Query error: {}", e))?;

    let rows: Vec<(String, i64, i64)> = stmt
        .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .map_err(|e| format!("Query error: {}", e))?
        .filter_map(|r| r.ok())
        .collect();

    for (owner, total, compromised) in &rows {
        let comp_note = if *compromised > 0 {
            format!(" ({} compromised)", compromised).red().to_string()
        } else {
            String::new()
        };
        println!(
            "{}: {} wallet{}{}",
            owner.bold(),
            total,
            if *total == 1 { "" } else { "s" },
            comp_note
        );
    }
    Ok(())
}

// ── Activity ─────────────────────────────────────────────────────────

struct ActivityRow {
    wallet_name: String,
    chain: String,
    nonce: Option<i64>,
    tx_hash: Option<String>,
    last_scanned: String,
}

fn load_recent_activity(conn: &Connection) -> Result<Vec<ActivityRow>, String> {
    // Include rows where the wallet has either:
    //   - sent a transaction (last_nonce > 0), OR
    //   - had inbound activity recorded by tier-2 scan (last_tx_hash IS NOT NULL)
    // The previous filter only matched the first case, hiding inbound-only
    // wallets like cold storage that has received funds but never sent.
    let mut stmt = conn
        .prepare(
            "SELECT a.wallet_name, a.chain, a.last_nonce, a.last_tx_hash, a.last_scanned
             FROM wallet_activity a
             JOIN wallets w ON w.name = a.wallet_name
             WHERE w.status = 'active'
               AND (a.last_nonce > 0 OR a.last_tx_hash IS NOT NULL)
             ORDER BY a.last_scanned DESC
             LIMIT 10",
        )
        .map_err(|e| format!("Query error: {}", e))?;

    let rows = stmt
        .query_map([], |row| {
            Ok(ActivityRow {
                wallet_name: row.get(0)?,
                chain: row.get(1)?,
                nonce: row.get(2)?,
                tx_hash: row.get(3)?,
                last_scanned: row.get(4)?,
            })
        })
        .map_err(|e| format!("Query error: {}", e))?
        .filter_map(|r| r.ok())
        .collect();

    Ok(rows)
}

fn print_activity(rows: &[ActivityRow], last_seen: Option<&str>) {
    // Warn on a malformed last_seen timestamp instead of silently
    // treating it as None — that masks data corruption and makes
    // every subsequent scan look like "new activity since last seen".
    let last_seen_dt = last_seen.and_then(|s| match DateTime::parse_from_rfc3339(s) {
        Ok(dt) => Some(dt),
        Err(e) => {
            eprintln!(
                "warning: ignoring malformed last_seen_at timestamp ({}): {}",
                s, e
            );
            None
        }
    });

    let mut new_count = 0;
    for r in rows {
        if let Ok(scanned_dt) = DateTime::parse_from_rfc3339(&r.last_scanned) {
            if let Some(seen) = last_seen_dt {
                if scanned_dt > seen {
                    new_count += 1;
                }
            } else {
                new_count += 1;
            }
        }
    }

    println!();
    if new_count > 0 {
        println!("🔔 {}", format!("New activity ({} new):", new_count).bold());
    } else {
        println!("{}", "Recent activity:".dimmed());
    }

    for r in rows {
        let age = format_age(&r.last_scanned);
        let is_new = match (&last_seen_dt, DateTime::parse_from_rfc3339(&r.last_scanned)) {
            (Some(seen), Ok(scanned)) => scanned > *seen,
            _ => last_seen.is_none(),
        };

        let nonce_str = match r.nonce {
            Some(n) => format!("nonce {}", n),
            None => "active".to_string(),
        };

        let line = format!(
            "  {} {:<14} {} {:<20} {}",
            if is_new {
                "•".green().to_string()
            } else {
                " ".to_string()
            },
            r.wallet_name.cyan(),
            r.chain.dimmed(),
            nonce_str,
            age.dimmed()
        );
        println!("{}", line);

        if let Some(hash) = &r.tx_hash {
            if is_new {
                // Char-aware truncation via shared util helper so a
                // non-ASCII payload can't panic at a non-char boundary.
                // The util helper uses "..." as the separator; prefer
                // the unicode ellipsis here for tighter rendering.
                let short_hash = crate::util::shorten_for_display(hash).replace("...", "…");
                println!("       {} {}", "tx:".dimmed(), short_hash.dimmed());
            }
        }
    }
}

// ── Staleness ────────────────────────────────────────────────────────

const STALE_ACTIVE_HOURS: i64 = 12;
const STALE_VAULT_HOURS: i64 = 24;

fn print_staleness_nag(conn: &Connection) -> Result<(), String> {
    // Find the oldest scan for any active wallet
    let result: Option<(String, String, String)> = conn
        .query_row(
            "SELECT w.name, w.tier, MIN(a.last_scanned)
             FROM wallets w
             LEFT JOIN wallet_activity a ON a.wallet_name = w.name
             WHERE w.status = 'active'
             GROUP BY w.name
             HAVING MIN(a.last_scanned) IS NOT NULL
             ORDER BY MIN(a.last_scanned) ASC
             LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .ok();

    let Some((_wallet, tier, oldest_scan)) = result else {
        // No activity records at all — nag to scan if there are any active wallets
        let active_count: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM wallets WHERE status = 'active'",
                [],
                |row| row.get(0),
            )
            .unwrap_or(0);
        if active_count > 0 {
            println!();
            println!(
                "{}",
                "No activity data yet. Run `wlt scan` to check for on-chain activity.".dimmed()
            );
        }
        return Ok(());
    };

    let threshold_hours = if tier == "vault" {
        STALE_VAULT_HOURS
    } else {
        STALE_ACTIVE_HOURS
    };

    if let Ok(scanned) = DateTime::parse_from_rfc3339(&oldest_scan) {
        let age = Local::now().signed_duration_since(scanned);
        if age.num_hours() > threshold_hours {
            println!();
            println!(
                "{} Activity cache is stale ({}). Run `{}`.",
                "⚠".yellow(),
                format_age(&oldest_scan).dimmed(),
                "wlt scan".cyan()
            );
        }
    }

    Ok(())
}

// ── Helpers ──────────────────────────────────────────────────────────

fn format_age(rfc3339: &str) -> String {
    let Ok(then) = DateTime::parse_from_rfc3339(rfc3339) else {
        return "unknown".to_string();
    };
    let age = Local::now().signed_duration_since(then);
    let secs = age.num_seconds();
    // Negative durations mean the timestamp is in the future — clock
    // skew, a wrong device clock, or a corrupted record. Don't render
    // gibberish like "-3600m ago".
    if secs < 0 {
        return "in the future".to_string();
    }
    if secs < 60 {
        format!("{}s ago", secs)
    } else if secs < 3600 {
        format!("{}m ago", secs / 60)
    } else if secs < 86400 {
        format!("{}h ago", secs / 3600)
    } else if secs < 86400 * 7 {
        format!("{}d ago", secs / 86400)
    } else {
        format!("{}w ago", secs / (86400 * 7))
    }
}

fn read_last_seen_at() -> Option<String> {
    local::read_device_config().and_then(|c| c.last_activity_seen_at)
}

fn update_last_seen_at() {
    use crate::model::DeviceConfig;
    let mut cfg = local::read_device_config().unwrap_or_else(|| {
        let hostname = hostname::get()
            .map(|h| h.to_string_lossy().to_string())
            .unwrap_or_else(|_| "unknown".to_string());
        DeviceConfig {
            device_name: hostname,
            initialized_at: Local::now().date_naive(),
            last_activity_seen_at: None,
        }
    });
    cfg.last_activity_seen_at = Some(Local::now().to_rfc3339());
    let _ = local::write_device_config(&cfg);
}
