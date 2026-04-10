//! `wlt open <name>` — open a wallet in the browser.
//!
//! Default: opens the primary explorer for the wallet's chain.
//! With flags:
//!   --ui          Safe / Squads UI (for multisigs)
//!   --portfolio   Debank portfolio view
//!   --approvals   revoke.cash approval manager
//!   --chain X     specific chain explorer (eth, arb, base, etc.)

use colored::Colorize;

use crate::chain::registry;
use crate::store::local;

pub fn run(
    name: &str,
    ui: bool,
    portfolio: bool,
    approvals: bool,
    chain: Option<String>,
) -> Result<(), String> {
    let conn = local::init_db().map_err(|e| format!("Database error: {}", e))?;

    let row: (String, String, String) = conn
        .query_row(
            "SELECT address, wallet_type, chain_family FROM wallets WHERE name = ?1",
            [name],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(|_| format!("Wallet '{}' not found.", name))?;

    let (address, wallet_type, chain_family) = row;

    let url = if ui {
        match wallet_type.as_str() {
            "safe" => format!("https://app.safe.global/eth:{}", address),
            "squads" => format!("https://v4.squads.so/squad/{}", address),
            _ => {
                return Err(format!(
                    "--ui only applies to multisig wallets (got {})",
                    wallet_type
                ))
            }
        }
    } else if portfolio {
        format!("https://debank.com/profile/{}", address)
    } else if approvals {
        format!("https://revoke.cash/address/{}", address)
    } else if let Some(c) = chain {
        let chain_info = registry::validate(&c)?;
        chain_info.address_url(&address)
    } else {
        // Default: primary explorer for chain family
        match chain_family.as_str() {
            "solana" => format!("https://solscan.io/account/{}", address),
            "bitcoin" => format!("https://mempool.space/address/{}", address),
            _ => format!("https://etherscan.io/address/{}", address),
        }
    };

    println!("Opening {}", url.cyan());
    open::that(&url).map_err(|e| format!("Failed to open browser: {}", e))?;
    Ok(())
}
