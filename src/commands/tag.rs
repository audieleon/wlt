//! `wlt tag <name> <tag>` and `wlt untag <name> <tag>`.
//!
//! Tags are stored as a comma-separated string on the wallet row.
//! Both operations are idempotent.

use chrono::Local;
use colored::Colorize;

use crate::store::local;

pub fn add(name: &str, tag: &str) -> Result<(), String> {
    let tag = tag.trim();
    if tag.is_empty() {
        return Err("Tag cannot be empty.".to_string());
    }
    if tag.contains(',') {
        return Err("Tags cannot contain commas.".to_string());
    }

    let conn = local::init_db().map_err(|e| format!("Database error: {}", e))?;

    let current: String = conn
        .query_row(
            "SELECT tags FROM wallets WHERE name = ?1",
            [name],
            |row| row.get(0),
        )
        .map_err(|_| format!("Wallet '{}' not found.", name))?;

    let mut tags: Vec<String> = split_tags(&current);
    if tags.iter().any(|t| t == tag) {
        println!("{} {} already tagged {}", "·".dimmed(), name, tag.cyan());
        return Ok(());
    }
    tags.push(tag.to_string());

    let new_tags = tags.join(",");
    let now = Local::now().to_rfc3339();
    conn.execute(
        "UPDATE wallets SET tags = ?1, updated_at = ?2 WHERE name = ?3",
        rusqlite::params![new_tags, now, name],
    )
    .map_err(|e| format!("Failed to update tags: {}", e))?;

    println!("{} {} tagged {}", "✓".green(), name.bold(), tag.cyan());
    Ok(())
}

pub fn remove(name: &str, tag: &str) -> Result<(), String> {
    let tag = tag.trim();
    let conn = local::init_db().map_err(|e| format!("Database error: {}", e))?;

    let current: String = conn
        .query_row(
            "SELECT tags FROM wallets WHERE name = ?1",
            [name],
            |row| row.get(0),
        )
        .map_err(|_| format!("Wallet '{}' not found.", name))?;

    let mut tags: Vec<String> = split_tags(&current);
    let before_len = tags.len();
    tags.retain(|t| t != tag);
    if tags.len() == before_len {
        println!("{} {} not tagged {}", "·".dimmed(), name, tag.dimmed());
        return Ok(());
    }

    let new_tags = tags.join(",");
    let now = Local::now().to_rfc3339();
    conn.execute(
        "UPDATE wallets SET tags = ?1, updated_at = ?2 WHERE name = ?3",
        rusqlite::params![new_tags, now, name],
    )
    .map_err(|e| format!("Failed to update tags: {}", e))?;

    println!("{} {} untagged {}", "✓".green(), name.bold(), tag.dimmed());
    Ok(())
}

fn split_tags(s: &str) -> Vec<String> {
    s.split(',')
        .map(|t| t.trim().to_string())
        .filter(|t| !t.is_empty())
        .collect()
}
