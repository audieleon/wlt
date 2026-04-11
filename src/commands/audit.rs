//! `wlt audit` — full health check across all tracked wallets.
//!
//! Surfaces concerns without making network calls (use `wlt scan` first
//! if you want fresh on-chain data factored in). Categories:
//!   - key storage gaps (active wallet with no key backup)
//!   - stale audits (last_audit > 90 days ago)
//!   - missing journal entries (active wallet with empty journal)
//!   - compromised wallets still tracked as active (shouldn't happen)
//!   - vault wallets with no signers tracked (multisigs only)
//!
//! Output levels:
//!   default     warnings + errors only
//!   --verbose   includes info-level checks
//!   --brief     one-line summary

use chrono::{Local, NaiveDate};
use colored::Colorize;

/// A wallet that hasn't been audited in this many days triggers a warning.
const STALE_AUDIT_DAYS: i64 = 90;

#[derive(Debug)]
enum Severity {
    Error,
    Warning,
    Info,
}

struct Finding {
    severity: Severity,
    wallet: String,
    message: String,
}

#[allow(clippy::type_complexity)]
pub fn run(verbose: bool, brief: bool) -> Result<(), String> {
    let conn = crate::util::db()?;

    let mut findings: Vec<Finding> = Vec::new();
    let today = Local::now().date_naive();

    // Load all wallets with everything we need for the checks
    let mut stmt = conn
        .prepare(
            "SELECT name, tier, wallet_type, status, key_storage, threshold,
                    last_audit, seed_ref, accept_risk
             FROM wallets",
        )
        .map_err(|e| format!("Query error: {}", e))?;

    let wallets: Vec<(
        String,
        String,
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    )> = {
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                    row.get(7)?,
                    row.get(8)?,
                ))
            })
            .map_err(|e| format!("Query error: {}", e))?;
        // Bubble row deserialization errors instead of silently dropping
        // wallets via .filter_map(|r| r.ok()). A bad row in the audit
        // table is exactly the kind of thing audit is supposed to surface.
        let mut out = Vec::new();
        for r in rows {
            out.push(r.map_err(|e| format!("Failed to read wallet row: {}", e))?);
        }
        out
    };

    let total_wallets = wallets.len();

    for (
        name,
        tier,
        wallet_type,
        status,
        key_storage,
        threshold,
        last_audit,
        seed_ref,
        accept_risk,
    ) in &wallets
    {
        // Skip dead wallets
        if status == "retired" {
            continue;
        }

        let risk_accepted = accept_risk
            .as_deref()
            .map(|s| !s.is_empty())
            .unwrap_or(false);

        // Check 1: compromised wallets — should not be active
        if status == "compromised" {
            findings.push(Finding {
                severity: Severity::Error,
                wallet: name.clone(),
                message: "marked compromised — sweep funds and retire".to_string(),
            });
            continue;
        }

        // Check 2: key storage gaps
        if !risk_accepted {
            if (tier == "hot" || tier == "warm") && key_storage == "none" {
                findings.push(Finding {
                    severity: Severity::Error,
                    wallet: name.clone(),
                    message: format!("{} wallet has no key storage configured", tier),
                });
            }
            if tier == "vault"
                && key_storage != "none"
                && key_storage != "seed-only"
                && seed_ref.as_deref().unwrap_or("").is_empty()
            {
                findings.push(Finding {
                    severity: Severity::Warning,
                    wallet: name.clone(),
                    message: "vault wallet has no seed_ref backup recorded".to_string(),
                });
            }
        }

        // Check 3: stale audit
        if let Some(audit_str) = last_audit {
            if let Ok(audit_date) = NaiveDate::parse_from_str(audit_str, "%Y-%m-%d") {
                let days_ago = (today - audit_date).num_days();
                if days_ago > STALE_AUDIT_DAYS {
                    findings.push(Finding {
                        severity: Severity::Warning,
                        wallet: name.clone(),
                        message: format!("last audit was {} days ago", days_ago),
                    });
                }
            }
        } else if !risk_accepted {
            findings.push(Finding {
                severity: Severity::Info,
                wallet: name.clone(),
                message: "never audited".to_string(),
            });
        }

        // Check 4: vault multisig with no signers tracked
        if (wallet_type == "safe" || wallet_type == "squads") && tier == "vault" {
            let signer_count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM signers WHERE wallet_name = ?1",
                    [name],
                    |row| row.get(0),
                )
                .unwrap_or(0);
            if signer_count == 0 {
                findings.push(Finding {
                    severity: Severity::Warning,
                    wallet: name.clone(),
                    message: "vault multisig has no signers tracked — add via `wlt signer add`"
                        .to_string(),
                });
            }

            // Check 5: threshold parses
            if threshold.is_none() {
                findings.push(Finding {
                    severity: Severity::Warning,
                    wallet: name.clone(),
                    message: "multisig has no threshold recorded".to_string(),
                });
            }
        }

        // Check 6: empty journal on active wallet (info level)
        if verbose {
            let journal_count: i64 = conn
                .query_row(
                    "SELECT COUNT(*) FROM journal WHERE wallet_name = ?1",
                    [name],
                    |row| row.get(0),
                )
                .unwrap_or(0);
            if journal_count == 0 {
                findings.push(Finding {
                    severity: Severity::Info,
                    wallet: name.clone(),
                    message: "no journal entries".to_string(),
                });
            }
        }
    }

    // Now that we've checked every wallet, bump last_audit on all
    // active ones. This is what prevents the "stale audit" warning
    // from firing forever once a wallet hits 90 days. Skip retired
    // and compromised wallets — they don't need to be re-audited.
    //
    // Bubble UPDATE failures: previously this was `.ok()`, which
    // meant a write failure left last_audit untouched and the stale
    // audit warning would re-fire on every subsequent run.
    let today_str = today.to_string();
    let now_str = Local::now().to_rfc3339();
    conn.execute(
        "UPDATE wallets SET last_audit = ?1, updated_at = ?2
         WHERE status NOT IN ('retired', 'compromised')",
        rusqlite::params![today_str, now_str],
    )
    .map_err(|e| format!("Failed to bump last_audit: {}", e))?;

    // Filter by severity
    let visible: Vec<&Finding> = findings
        .iter()
        .filter(|f| match f.severity {
            Severity::Error | Severity::Warning => true,
            Severity::Info => verbose,
        })
        .collect();

    if brief {
        let errors = findings
            .iter()
            .filter(|f| matches!(f.severity, Severity::Error))
            .count();
        let warnings = findings
            .iter()
            .filter(|f| matches!(f.severity, Severity::Warning))
            .count();
        let infos = findings
            .iter()
            .filter(|f| matches!(f.severity, Severity::Info))
            .count();
        println!(
            "{}/{} wallets — {} error{}, {} warning{}{}",
            total_wallets - count_retired(&wallets),
            total_wallets,
            errors,
            if errors == 1 { "" } else { "s" },
            warnings,
            if warnings == 1 { "" } else { "s" },
            if verbose {
                format!(", {} info", infos)
            } else {
                String::new()
            }
        );
        if errors > 0 {
            std::process::exit(1);
        }
        return Ok(());
    }

    println!("{}", "Audit findings:".bold());
    println!();

    if visible.is_empty() {
        println!(
            "  {} no concerns found across {} wallet{}",
            "✓".green(),
            total_wallets,
            if total_wallets == 1 { "" } else { "s" }
        );
        if !verbose {
            println!();
            println!(
                "{}",
                "  Pass --verbose to also see info-level notes.".dimmed()
            );
        }
        return Ok(());
    }

    for f in &visible {
        let icon = match f.severity {
            Severity::Error => "✗".red().bold(),
            Severity::Warning => "⚠".yellow(),
            Severity::Info => "ℹ".cyan(),
        };
        println!("  {} {} {}", icon, f.wallet.cyan(), f.message);
    }

    let errors = visible
        .iter()
        .filter(|f| matches!(f.severity, Severity::Error))
        .count();
    let warnings = visible
        .iter()
        .filter(|f| matches!(f.severity, Severity::Warning))
        .count();
    let infos = visible
        .iter()
        .filter(|f| matches!(f.severity, Severity::Info))
        .count();

    println!();
    println!(
        "{} error{}, {} warning{}{}",
        errors,
        if errors == 1 { "" } else { "s" },
        warnings,
        if warnings == 1 { "" } else { "s" },
        if verbose {
            format!(", {} info", infos)
        } else {
            String::new()
        }
    );

    if errors > 0 {
        std::process::exit(1);
    }
    Ok(())
}

#[allow(clippy::type_complexity)]
fn count_retired(
    wallets: &[(
        String,
        String,
        String,
        String,
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        Option<String>,
    )],
) -> usize {
    wallets.iter().filter(|w| w.3 == "retired").count()
}
