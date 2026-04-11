//! Interactive prompt helpers for the CLI.
//!
//! Every command that needs user input uses these. When a value
//! is already provided via CLI flags, the prompt is skipped.

use std::io::{self, Write};

use colored::Colorize;

/// Maximum number of bytes accepted from a single prompt. Anything
/// longer is rejected up front so a runaway pipe or accidental paste
/// of a giant blob can't balloon a wallet name into the database.
/// 4 KiB is plenty for any reasonable identifier or note.
const MAX_PROMPT_BYTES: usize = 4096;

/// Prompt for a string value. Returns the default if the user presses enter.
///
/// Errors out (via `process::exit`) if stdin is broken — previously
/// `read_line` errors were silently swallowed via `.ok()`, which made
/// `ask_required` loop forever on a closed pipe and made automation
/// brittle. Now we exit cleanly with a clear message.
pub fn ask(label: &str, default: Option<&str>) -> String {
    if let Some(def) = default {
        print!("{} [{}]: ", label, def.cyan());
    } else {
        print!("{}: ", label);
    }
    io::stdout().flush().ok();

    let mut input = String::new();
    let read_result = io::stdin().read_line(&mut input);
    match read_result {
        Ok(0) => {
            // EOF on the first read: stdin is closed (e.g. piped from
            // a closed source). Don't loop forever — surface a clear
            // error and exit.
            eprintln!("\nError: stdin closed before any input was read.");
            std::process::exit(1);
        }
        Ok(_) => {}
        Err(e) => {
            eprintln!("\nError reading stdin: {}", e);
            std::process::exit(1);
        }
    }
    if input.len() > MAX_PROMPT_BYTES {
        eprintln!(
            "\nError: input exceeds {} bytes ({}). Refusing to store \
             unbounded user input.",
            MAX_PROMPT_BYTES,
            input.len()
        );
        std::process::exit(1);
    }
    let input = input.trim().to_string();

    if input.is_empty() {
        default.unwrap_or("").to_string()
    } else {
        input
    }
}

/// Prompt for a required string value. Keeps asking until non-empty.
pub fn ask_required(label: &str) -> String {
    loop {
        let val = ask(label, None);
        if !val.is_empty() {
            return val;
        }
        println!("{}", "  Required.".red());
    }
}

/// Prompt with a numbered choice list. Returns the chosen value.
pub fn ask_choice(label: &str, options: &[&str], default: Option<usize>) -> String {
    println!("{}:", label);
    for (i, opt) in options.iter().enumerate() {
        let marker = if Some(i) == default { " (default)" } else { "" };
        println!("  [{}] {}{}", i + 1, opt, marker.dimmed());
    }

    let def_display = default.map(|d| format!("{}", d + 1));
    let prompt = if let Some(ref d) = def_display {
        format!("Selection [{}]", d)
    } else {
        "Selection".to_string()
    };

    loop {
        let input = ask(&prompt, def_display.as_deref());
        if let Ok(n) = input.parse::<usize>() {
            if n >= 1 && n <= options.len() {
                return options[n - 1].to_string();
            }
        }
        // Also accept typing the option name directly
        let lower = input.to_lowercase();
        if let Some(opt) = options.iter().find(|o| o.to_lowercase() == lower) {
            return opt.to_string();
        }
        println!("{}", "  Invalid choice.".red());
    }
}

/// Prompt for yes/no. Returns true for yes.
#[allow(dead_code)]
pub fn ask_yn(label: &str, default_yes: bool) -> bool {
    let hint = if default_yes { "Y/n" } else { "y/N" };
    let input = ask(&format!("{} [{}]", label, hint), None);
    match input.to_lowercase().as_str() {
        "" => default_yes,
        "y" | "yes" => true,
        "n" | "no" => false,
        _ => default_yes,
    }
}

/// Display a seed phrase with a warning. Shown exactly once.
pub fn display_mnemonic_once(mnemonic: &str) {
    println!();
    println!(
        "{}",
        "⚠ SEED PHRASE — write this down NOW. It will not be shown again."
            .yellow()
            .bold()
    );
    println!(
        "{}",
        "  This is your wallet recovery backup. Store on metal plate in a safe location.".dimmed()
    );
    println!();

    let words: Vec<&str> = mnemonic.split_whitespace().collect();
    // Display in numbered columns for easy verification
    let half = words.len().div_ceil(2);
    for i in 0..half {
        let left = format!("  {:>2}. {:<12}", i + 1, words[i]);
        if i + half < words.len() {
            println!("{} {:>2}. {}", left, i + half + 1, words[i + half]);
        } else {
            println!("{}", left);
        }
    }

    println!();
}

/// Display a private key with a warning, wait for acknowledgment.
/// The key is displayed exactly once.
pub fn display_key_once(key: &str) {
    println!();
    println!(
        "{}",
        "⚠ PRIVATE KEY — displaying once, will not be stored or shown again:"
            .yellow()
            .bold()
    );
    println!();
    println!("  {}", key);
    println!();
}

/// Ask where the user wants the key to live. The three options are
/// orthogonal to wallet tier — any combination is valid:
///
///   - Software: live wallet app holds the key (MetaMask/Phantom/etc).
///     Common for day-to-day hot wallets where you also have the seed
///     phrase as backup.
///   - Physical: only the seed phrase exists, on paper or metal. Common
///     for cold/vault wallets where you want zero digital exposure.
///   - Bitwarden: encrypted backup of the raw key in your BW vault.
///     Appropriate when you have ONLY the private key (no seed phrase)
///     and need a recoverable backup. Works for hot, warm, AND burner
///     wallets — not a burner-only feature despite earlier labeling.
pub fn ask_key_disposition() -> KeyDisposition {
    let choice = ask_choice(
        "Where should the key live?",
        &[
            "wallet software (MetaMask, Phantom, etc.)",
            "seed phrase only (paper / metal plate)",
            "Bitwarden (encrypted backup of the raw key)",
        ],
        Some(0),
    );

    match choice.as_str() {
        "wallet software (MetaMask, Phantom, etc.)" => KeyDisposition::Software,
        "seed phrase only (paper / metal plate)" => KeyDisposition::Physical,
        "Bitwarden (encrypted backup of the raw key)" => KeyDisposition::Bitwarden,
        _ => KeyDisposition::Software,
    }
}

pub enum KeyDisposition {
    /// Key lives in wallet software (MetaMask, Phantom, etc.).
    /// User has the wallet app and ideally also the seed phrase
    /// as a recovery backup.
    Software,
    /// Key written down or stamped on metal plate. The wallet
    /// itself isn't kept on any digital device.
    Physical,
    /// Encrypted backup of the raw private key in Bitwarden.
    /// Used when you have only the key (no seed) and want a
    /// recoverable backup. Tier-independent — works for hot,
    /// warm, vault, and burner wallets.
    Bitwarden,
}
