//! `wlt emergency` — display the emergency response runbook.
//!
//! When something goes wrong (key compromise, suspicious activity, drained
//! wallet), you need a checklist of immediate actions. This command prints
//! that checklist with links and current wallet inventory so you can act
//! fast without having to remember the procedure.

use colored::Colorize;

pub fn run() -> Result<(), String> {
    let conn = crate::util::db()?;

    println!();
    println!("{}", "═══ EMERGENCY RUNBOOK ═══".red().bold());
    println!();
    println!(
        "{}",
        "If a key is compromised or you see unauthorized activity:".bold()
    );
    println!();

    // Step 1
    println!("{} {}", "1.".red().bold(), "STOP USING THE WALLET".bold());
    println!("     Disconnect from any active dapp sessions.");
    println!("     Don't sign anything else from this address.");
    println!();

    // Step 2
    println!("{} {}", "2.".red().bold(), "REVOKE APPROVALS".bold());
    println!("     Open revoke.cash for each affected address:");
    let active_wallets = active_wallet_addresses(&conn);
    if active_wallets.is_empty() {
        println!("     {}", "  (no wallets tracked)".dimmed());
    } else {
        for (name, address, family) in &active_wallets {
            if family == "evm" {
                println!(
                    "     {} {}  https://revoke.cash/address/{}",
                    name.cyan(),
                    "→".dimmed(),
                    address
                );
            }
        }
    }
    println!();

    // Step 3
    println!("{} {}", "3.".red().bold(), "SWEEP REMAINING FUNDS".bold());
    println!("     Move what's left to a fresh wallet you control.");
    println!(
        "     Generate one (interactive): {}",
        "wlt create evm".cyan()
    );
    println!(
        "     Or import an existing safe address (interactive): {}",
        "wlt register evm".cyan()
    );
    println!();

    // Step 4
    println!("{} {}", "4.".red().bold(), "MARK COMPROMISED".bold());
    println!("     Tag the affected wallet so you and tools know not to use it:");
    println!("     {}", "wlt compromise NAME".cyan());
    println!();

    // Step 5
    println!("{} {}", "5.".red().bold(), "FILE A JOURNAL ENTRY".bold());
    println!("     Record what happened, when you discovered it, and what you did:");
    println!(
        "     {}",
        "wlt note NAME \"Compromised on YYYY-MM-DD: what happened\"".cyan()
    );
    println!();

    // Step 6
    println!(
        "{} {}",
        "6.".red().bold(),
        "ROTATE RELATED CREDENTIALS".bold()
    );
    println!("     If a seed phrase or backup was exposed, ALL addresses derived");
    println!("     from it are at risk. Replace each one with `wlt replace <name>`.");
    println!();

    // Step 7
    println!("{} {}", "7.".red().bold(), "SYNC TO BITWARDEN".bold());
    println!("     Push the compromised status and journal entry so other devices");
    println!("     and future you see the warning:");
    println!("     {}", "wlt sync --push".cyan());
    println!();

    // Step 8
    println!(
        "{} {}",
        "8.".red().bold(),
        "REVIEW THE CHAIN OF CUSTODY".bold()
    );
    println!("     Where was the key when it was used last?");
    println!("     Which device, browser, software, derivation path?");
    println!("     Was the seed phrase ever stored digitally?");
    println!("     Did you reuse this address across services?");
    println!("     {}", "wlt show <name>".cyan());
    println!();

    // Already-compromised reminder
    let compromised = compromised_wallets(&conn);
    if !compromised.is_empty() {
        println!("{}", "═══════════════════════".red());
        println!();
        println!(
            "{}",
            "⚠ Wallets currently marked compromised:".yellow().bold()
        );
        for (name, address) in &compromised {
            println!("    {} {}", name.cyan(), address.dimmed());
        }
        println!();
    }

    Ok(())
}

fn active_wallet_addresses(conn: &rusqlite::Connection) -> Vec<(String, String, String)> {
    let mut stmt = match conn.prepare(
        "SELECT name, address, chain_family FROM wallets
         WHERE status = 'active' ORDER BY tier, name",
    ) {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };
    stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
        .map(|iter| iter.filter_map(|r| r.ok()).collect())
        .unwrap_or_default()
}

fn compromised_wallets(conn: &rusqlite::Connection) -> Vec<(String, String)> {
    let mut stmt = match conn
        .prepare("SELECT name, address FROM wallets WHERE status = 'compromised' ORDER BY name")
    {
        Ok(s) => s,
        Err(_) => return Vec::new(),
    };
    stmt.query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
        .map(|iter| iter.filter_map(|r| r.ok()).collect())
        .unwrap_or_default()
}
