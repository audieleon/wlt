//! `wlt init` — first-time setup.
//!
//! 1. Check `bw` is installed
//! 2. Authenticate with Bitwarden (login + unlock)
//! 3. Create Wallets/ folder structure if missing
//! 4. Set device name
//! 5. Initialize local SQLite database
//! 6. Optionally pull existing data (--new-machine)

use std::io::{self, Write};

use chrono::Local;
use colored::Colorize;

use crate::model::DeviceConfig;
use crate::store::{bitwarden as bw, local};

/// Folder names to create in Bitwarden.
const WALLET_FOLDERS: &[&str] = &["Wallets/Personal", "Wallets/W3", "Wallets/Contacts"];

pub fn run(new_machine: bool) -> Result<(), String> {
    println!("{}", "wlt init".bold());
    println!();

    // Step 1: Check bw is installed
    print!("Checking for Bitwarden CLI... ");
    io::stdout().flush().ok();
    if !bw::check_installed() {
        println!("{}", "NOT FOUND".red());
        return Err(
            "Bitwarden CLI (bw) not found. Install with: brew install bitwarden-cli".to_string(),
        );
    }
    println!("{}", "OK".green());

    // Step 2: Check auth status
    print!("Checking Bitwarden status... ");
    io::stdout().flush().ok();
    let status = bw::get_status();
    match status {
        bw::BwStatus::Unlocked => {
            println!("{}", "unlocked".green());
        }
        bw::BwStatus::Locked => {
            println!("{}", "locked".yellow());
            println!();
            println!("Please unlock your Bitwarden vault first:");
            println!();
            println!("  {}", "export BW_SESSION=$(bw unlock --raw)".cyan());
            println!();
            println!("Then run `wlt init` again.");
            return Err("Bitwarden vault is locked.".to_string());
        }
        bw::BwStatus::NotLoggedIn => {
            println!("{}", "not logged in".red());
            println!();
            println!("Please log in to Bitwarden first:");
            println!();
            println!("  {}", "bw login".cyan());
            println!("  {}", "export BW_SESSION=$(bw unlock --raw)".cyan());
            println!();
            println!("Then run `wlt init` again.");
            return Err("Not logged in to Bitwarden.".to_string());
        }
        _ => {
            println!("{}", "error".red());
            return Err("Could not determine Bitwarden status.".to_string());
        }
    }

    // Step 3: Get or set device name
    let device_config = if let Some(existing) = local::read_device_config() {
        println!(
            "Device: {} (initialized {})",
            existing.device_name.cyan(),
            existing.initialized_at
        );
        existing
    } else {
        println!();
        let hostname = hostname::get()
            .map(|h| h.to_string_lossy().to_string())
            .unwrap_or_else(|_| "unknown".to_string());

        print!("Device name [{}]: ", hostname.cyan());
        io::stdout().flush().ok();
        let mut input = String::new();
        // Bubble I/O errors instead of swallowing them. Previously a
        // broken stdin would silently fall through to the hostname
        // default with no indication that the user's input was lost.
        io::stdin()
            .read_line(&mut input)
            .map_err(|e| format!("Failed to read device name: {}", e))?;
        let device_name = input.trim();
        let device_name = if device_name.is_empty() {
            hostname
        } else {
            device_name.to_string()
        };

        let config = DeviceConfig {
            device_name: device_name.clone(),
            initialized_at: Local::now().date_naive(),
            last_activity_seen_at: None,
        };
        local::write_device_config(&config)
            .map_err(|e| format!("Failed to write device config: {}", e))?;
        println!("Device registered as: {}", device_name.cyan());
        config
    };

    // Step 4: Initialize local database
    print!("Initializing local database... ");
    io::stdout().flush().ok();
    local::init_db().map_err(|e| format!("Failed to initialize database: {}", e))?;
    println!("{}", "OK".green());

    // Step 5: Create Bitwarden folders if needed
    // We need a session for this — check env var
    let session = std::env::var("BW_SESSION").unwrap_or_default();
    if !session.is_empty() {
        print!("Checking Bitwarden folders... ");
        io::stdout().flush().ok();

        let existing_folders = bw::list_folders(&session, "Wallets/").unwrap_or_default();
        let existing_names: Vec<&str> = existing_folders.iter().map(|f| f.name.as_str()).collect();

        let mut created = 0;
        for folder_name in WALLET_FOLDERS {
            if !existing_names.contains(folder_name) {
                bw::create_folder(&session, folder_name)?;
                created += 1;
            }
        }
        if created > 0 {
            println!("{} ({} created)", "OK".green(), created);
        } else {
            println!("{} (all exist)", "OK".green());
        }
    } else {
        println!(
            "{}",
            "Skipping folder setup — no active session. Run `wlt sync` after unlocking.".yellow()
        );
    }

    // Step 6: If new machine, pull existing wallet data from Bitwarden.
    // We pass force=true because a --new-machine init has no existing
    // local state worth protecting — the whole point is to rebuild
    // from BW. Without force, any pre-existing local rows (e.g. from
    // a previous partial init) would block the pull with "unpushed
    // changes would be lost."
    if new_machine {
        println!();
        println!("Pulling existing wallet data from Bitwarden...");
        println!();
        crate::commands::sync::run(
            /* pull  */ true,
            /* push  */ false,
            /* delete*/ false,
            /* dry   */ false,
            /* unlock*/ false,
            /* backup*/ false,
            /* force */ true,
        )?;
    }

    println!();
    println!("{}", "✓ wlt initialized.".green().bold());
    println!("  Data dir: {}", local::data_dir().display());
    println!("  Device:   {}", device_config.device_name);
    println!();
    println!("Next: run `wlt create evm` to generate your first wallet.");

    Ok(())
}
