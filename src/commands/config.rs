//! `wlt config` family — manage general application settings.

use colored::Colorize;

use crate::store::config::{self, AppConfig};

pub fn list(show_secrets: bool) -> Result<(), String> {
    let cfg = AppConfig::load()?;

    if cfg.values.is_empty() {
        println!("No config values set.");
        println!();
        println!("Examples:");
        println!("  {}", "wlt config set default.owner w3".cyan());
        println!("  {}", "wlt config set default.tier hot".cyan());
        println!("  {}", "wlt config set chainalysis.api_key <KEY>".cyan());
        return Ok(());
    }

    println!("{}", "Configuration:".bold());
    println!();

    for (key, value) in &cfg.values {
        let display_value = if config::is_secret_key(key) && !show_secrets {
            config::mask_value(value).dimmed().to_string()
        } else {
            value.clone()
        };
        println!("  {:<28} {}", key.cyan(), display_value);
    }

    println!();
    println!(
        "{} value{}",
        cfg.values.len(),
        if cfg.values.len() == 1 { "" } else { "s" }
    );
    if !show_secrets {
        let has_secrets = cfg.values.keys().any(|k| config::is_secret_key(k));
        if has_secrets {
            println!("{}", "Use --show-secrets to reveal API keys.".dimmed());
        }
    }
    Ok(())
}

pub fn get(key: &str, show_secrets: bool) -> Result<(), String> {
    let cfg = AppConfig::load()?;
    match cfg.get(key) {
        Some(v) => {
            if config::is_secret_key(key) && !show_secrets {
                println!("{}", config::mask_value(v));
                eprintln!("{}", "Use --show-secrets to reveal.".dimmed());
            } else {
                println!("{}", v);
            }
            Ok(())
        }
        None => Err(format!("Key '{}' not set.", key)),
    }
}

pub fn set(key: &str, value: &str) -> Result<(), String> {
    if !is_known_key(key) {
        eprintln!(
            "{} '{}' is not a recognized config key. Setting anyway.",
            "Warning:".yellow(),
            key
        );
    }

    let mut cfg = AppConfig::load()?;
    let was_set = cfg.get(key).is_some();
    cfg.set(key, value);
    cfg.save()?;

    let display = if config::is_secret_key(key) {
        config::mask_value(value)
    } else {
        value.to_string()
    };
    let verb = if was_set { "updated" } else { "set" };
    println!("{} {} {} = {}", "✓".green(), key.cyan(), verb, display);
    Ok(())
}

pub fn unset(key: &str) -> Result<(), String> {
    let mut cfg = AppConfig::load()?;
    if cfg.unset(key) {
        cfg.save()?;
        println!("{} {} removed", "✓".green(), key.cyan());
        Ok(())
    } else {
        Err(format!("Key '{}' not set.", key))
    }
}

/// Recognized config keys. Setting a key not in this list still works
/// (forward-compat) but emits a warning.
fn is_known_key(key: &str) -> bool {
    matches!(
        key,
        "device.name"
            | "default.owner"
            | "default.tier"
            | "default.chain"
            | "chainalysis.api_key"
            | "etherscan.api_key"
            | "scan.stale_active_hours"
            | "scan.stale_vault_hours"
    )
}
