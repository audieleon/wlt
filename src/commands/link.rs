//! `wlt link` family — manage labeled URLs attached to a wallet.
//!
//! Each wallet can have any number of links, identified by a unique
//! `label` per wallet. Links are intended for quick navigation to
//! dashboards, explorers, pool sites, Safe UIs, etc. — anything you
//! want one click away when you're already looking at a wallet.
//!
//! Links round-trip through Bitwarden via the `[links]` section in
//! `format::to_bitwarden_notes`, so they survive `wlt sync --pull`
//! and propagate across devices.
//!
//! Commands:
//!   wlt link add <wallet> <label> <url>   — add or update a link
//!   wlt link rm <wallet> <label>          — remove a link
//!   wlt link ls <wallet>                  — list links for a wallet

use chrono::Local;
use colored::Colorize;

/// Maximum allowed label length. Labels are intended to be short
/// identifiers (e.g. "dashboard", "rpool"), not full descriptions.
const MAX_LABEL_LEN: usize = 64;

/// Maximum allowed URL length. Way beyond any sane URL but caps the
/// blast radius of an accidental megabyte paste.
const MAX_URL_LEN: usize = 2048;

/// `wlt link add <wallet> <label> <url>` — add or upsert a link.
/// On conflict (label already exists for that wallet), the URL is
/// updated in place. Bumps the wallet's updated_at and journals
/// the change.
pub fn add(wallet: &str, label: &str, url: &str) -> Result<(), String> {
    let label = label.trim();
    let url = url.trim();
    validate_label(label)?;
    validate_url(url)?;

    let conn = crate::util::db()?;

    // Verify wallet exists.
    let exists: bool = conn
        .query_row(
            "SELECT COUNT(*) FROM wallets WHERE name = ?1",
            [wallet],
            |row| row.get::<_, i64>(0),
        )
        .map(|c| c > 0)
        .unwrap_or(false);
    if !exists {
        return Err(crate::util::wallet_not_found(&conn, wallet));
    }

    let now = Local::now().to_rfc3339();
    let today = Local::now().date_naive().to_string();

    // P6: wrap insert + bump + journal in a single transaction.
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| format!("Failed to begin link-add transaction: {}", e))?;

    // Upsert: if the label already exists for this wallet, update the
    // URL in place. The added date stays the same on update so the
    // user can see when the link was first added.
    let existing: bool = tx
        .query_row(
            "SELECT COUNT(*) FROM wallet_links WHERE wallet_name = ?1 AND label = ?2",
            [wallet, label],
            |row| row.get::<_, i64>(0).map(|c| c > 0),
        )
        .unwrap_or(false);

    let action = if existing {
        tx.execute(
            "UPDATE wallet_links SET url = ?1 WHERE wallet_name = ?2 AND label = ?3",
            rusqlite::params![url, wallet, label],
        )
        .map_err(|e| format!("Failed to update link: {}", e))?;
        "updated"
    } else {
        tx.execute(
            "INSERT INTO wallet_links (wallet_name, label, url, added)
             VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![wallet, label, url, today],
        )
        .map_err(|e| format!("Failed to insert link: {}", e))?;
        "added"
    };

    // Bump wallet updated_at so dirty detection picks up the change.
    tx.execute(
        "UPDATE wallets SET updated_at = ?1 WHERE name = ?2",
        rusqlite::params![now, wallet],
    )
    .map_err(|e| format!("Failed to bump updated_at: {}", e))?;

    // Audit-trail journal entry.
    tx.execute(
        "INSERT INTO journal (wallet_name, date, text, tx_hash, tx_chain)
         VALUES (?1, ?2, ?3, NULL, NULL)",
        rusqlite::params![
            wallet,
            today,
            format!("Link {} {}: {}", action, label, url)
        ],
    )
    .map_err(|e| format!("Failed to journal link change: {}", e))?;

    tx.commit()
        .map_err(|e| format!("Failed to commit link change: {}", e))?;

    println!(
        "{} link {} {} on {}",
        "✓".green(),
        label.cyan(),
        action,
        wallet.bold()
    );
    println!("  {}", url.dimmed());
    crate::util::print_sync_hint();
    Ok(())
}

/// `wlt link rm <wallet> <label>` — remove a link.
pub fn remove(wallet: &str, label: &str) -> Result<(), String> {
    let conn = crate::util::db()?;

    let now = Local::now().to_rfc3339();
    let today = Local::now().date_naive().to_string();

    let tx = conn
        .unchecked_transaction()
        .map_err(|e| format!("Failed to begin link-rm transaction: {}", e))?;

    let rows = tx
        .execute(
            "DELETE FROM wallet_links WHERE wallet_name = ?1 AND label = ?2",
            [wallet, label],
        )
        .map_err(|e| format!("Failed to remove link: {}", e))?;

    if rows == 0 {
        return Err(format!("No link '{}' on wallet '{}'.", label, wallet));
    }

    tx.execute(
        "UPDATE wallets SET updated_at = ?1 WHERE name = ?2",
        rusqlite::params![now, wallet],
    )
    .map_err(|e| format!("Failed to bump updated_at: {}", e))?;

    tx.execute(
        "INSERT INTO journal (wallet_name, date, text, tx_hash, tx_chain)
         VALUES (?1, ?2, ?3, NULL, NULL)",
        rusqlite::params![wallet, today, format!("Link {} removed", label)],
    )
    .map_err(|e| format!("Failed to journal link removal: {}", e))?;

    tx.commit()
        .map_err(|e| format!("Failed to commit link removal: {}", e))?;

    println!(
        "{} link {} removed from {}",
        "✓".green(),
        label.dimmed(),
        wallet.bold()
    );
    crate::util::print_sync_hint();
    Ok(())
}

/// `wlt link ls <wallet>` — list links for a wallet.
pub fn list(wallet: &str) -> Result<(), String> {
    let conn = crate::util::db()?;

    // Confirm wallet exists for a clean error message.
    let exists: bool = conn
        .query_row(
            "SELECT COUNT(*) FROM wallets WHERE name = ?1",
            [wallet],
            |row| row.get::<_, i64>(0),
        )
        .map(|c| c > 0)
        .unwrap_or(false);
    if !exists {
        return Err(crate::util::wallet_not_found(&conn, wallet));
    }

    let mut stmt = conn
        .prepare(
            "SELECT label, url, added FROM wallet_links
             WHERE wallet_name = ?1 ORDER BY label",
        )
        .map_err(|e| format!("Query error: {}", e))?;
    let rows: Vec<(String, String, String)> = stmt
        .query_map([wallet], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .map_err(|e| format!("Query error: {}", e))?
        .filter_map(|r| r.ok())
        .collect();

    if rows.is_empty() {
        println!("No links on {}.", wallet.cyan());
        println!();
        println!(
            "{}",
            format!(
                "Add one with: wlt link add {} <label> <url>",
                wallet
            )
            .dimmed()
        );
        return Ok(());
    }

    println!("{} {}", "Links on".bold(), wallet.cyan().bold());
    println!();
    for (label, url, added) in &rows {
        println!("  {} {}", label.bold(), format!("({})", added).dimmed());
        println!("    {}", url);
    }
    println!();
    println!(
        "{} link{}",
        rows.len(),
        if rows.len() == 1 { "" } else { "s" }
    );
    Ok(())
}

/// Validate a link label. Allows the same character set as wallet
/// names plus '.' and ':' (so labels like "rpool.eth" or
/// "safe-ui:base" are accepted), with a length cap.
fn validate_label(label: &str) -> Result<(), String> {
    if label.is_empty() {
        return Err("link label cannot be empty".to_string());
    }
    if label.len() > MAX_LABEL_LEN {
        return Err(format!(
            "link label exceeds {} characters",
            MAX_LABEL_LEN
        ));
    }
    if !label
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_' || c == '.' || c == ':')
    {
        return Err(format!(
            "link label must be ASCII letters, digits, '-', '_', '.', or ':' (got '{}')",
            label
        ));
    }
    Ok(())
}

/// Validate a URL. Requires http:// or https:// to avoid accidentally
/// storing file:// or javascript: schemes that would surprise the
/// user when opened. Length-capped at MAX_URL_LEN.
fn validate_url(url: &str) -> Result<(), String> {
    if url.is_empty() {
        return Err("link URL cannot be empty".to_string());
    }
    if url.len() > MAX_URL_LEN {
        return Err(format!("link URL exceeds {} characters", MAX_URL_LEN));
    }
    if !url.starts_with("http://") && !url.starts_with("https://") {
        return Err(format!(
            "link URL must start with http:// or https:// (got '{}')",
            url
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn validate_label_accepts_normal() {
        assert!(validate_label("dashboard").is_ok());
        assert!(validate_label("rpool-status").is_ok());
        assert!(validate_label("safe_ui").is_ok());
        assert!(validate_label("rpool.eth").is_ok());
        assert!(validate_label("safe-ui:base").is_ok());
    }

    #[test]
    fn validate_label_rejects_bad() {
        assert!(validate_label("").is_err());
        assert!(validate_label("with space").is_err());
        assert!(validate_label("with/slash").is_err());
        assert!(validate_label("with\\backslash").is_err());
        assert!(validate_label(&"x".repeat(65)).is_err());
    }

    #[test]
    fn validate_url_accepts_http_and_https() {
        assert!(validate_url("https://example.com").is_ok());
        assert!(validate_url("http://localhost:8080/foo").is_ok());
        assert!(validate_url(
            "https://app.safe.global/eth:0x1234567890abcdef1234567890abcdef12345678"
        )
        .is_ok());
    }

    #[test]
    fn validate_url_rejects_bad_schemes() {
        assert!(validate_url("file:///etc/passwd").is_err());
        assert!(validate_url("javascript:alert(1)").is_err());
        assert!(validate_url("ftp://example.com").is_err());
        assert!(validate_url("example.com").is_err()); // missing scheme
        assert!(validate_url("").is_err());
    }

    #[test]
    fn validate_url_rejects_oversized() {
        let huge = format!("https://example.com/{}", "x".repeat(MAX_URL_LEN));
        assert!(validate_url(&huge).is_err());
    }
}
