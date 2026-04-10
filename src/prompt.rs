//! Interactive prompt helpers for the CLI.
//!
//! Every command that needs user input uses these. When a value
//! is already provided via CLI flags, the prompt is skipped.

use std::io::{self, Write};

use colored::Colorize;

/// Prompt for a string value. Returns the default if the user presses enter.
pub fn ask(label: &str, default: Option<&str>) -> String {
    if let Some(def) = default {
        print!("{} [{}]: ", label, def.cyan());
    } else {
        print!("{}: ", label);
    }
    io::stdout().flush().ok();

    let mut input = String::new();
    io::stdin().read_line(&mut input).ok();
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

/// Ask what the user did with the key.
pub fn ask_key_disposition() -> KeyDisposition {
    let choice = ask_choice(
        "What did you do with it?",
        &[
            "Imported into wallet software",
            "Wrote it down / metal plate",
            "It's a burner — store in Bitwarden",
        ],
        Some(0),
    );

    match choice.as_str() {
        "Imported into wallet software" => KeyDisposition::Software,
        "Wrote it down / metal plate" => KeyDisposition::Physical,
        "It's a burner — store in Bitwarden" => KeyDisposition::Bitwarden,
        _ => KeyDisposition::Software,
    }
}

pub enum KeyDisposition {
    /// Key imported into wallet software (MetaMask, Phantom, etc.)
    Software,
    /// Key written down or stamped on metal plate
    Physical,
    /// Key should be stored in Bitwarden (burner wallets)
    Bitwarden,
}
