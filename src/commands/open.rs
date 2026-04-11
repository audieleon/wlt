//! `wlt open <name>` — open a wallet in the browser.
//!
//! Default: opens the primary explorer for the wallet's chain.
//! With flags:
//!   --ui          Safe / Squads UI (for multisigs)
//!   --portfolio   Debank portfolio view
//!   --approvals   revoke.cash approval manager
//!   --chain X     specific chain explorer (eth, arb, base, etc.)
//!   --link L      one of the user-defined links from `wlt link add`

use colored::Colorize;

use crate::chain::registry;

#[allow(clippy::too_many_arguments)]
pub fn run(
    name: &str,
    ui: bool,
    portfolio: bool,
    approvals: bool,
    chain: Option<String>,
    link: Option<String>,
) -> Result<(), String> {
    let conn = crate::util::db()?;

    let row: (String, String, String) = conn
        .query_row(
            "SELECT address, wallet_type, chain_family FROM wallets WHERE name = ?1",
            [name],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .map_err(|_| crate::util::wallet_not_found(&conn, name))?;

    let (address, wallet_type, chain_family) = row;

    let url = if let Some(label) = link {
        // Look up the user-defined link by label. Errors clearly if
        // the label doesn't exist on this wallet.
        let url: String = conn
            .query_row(
                "SELECT url FROM wallet_links WHERE wallet_name = ?1 AND label = ?2",
                [name, &label],
                |row| row.get(0),
            )
            .map_err(|_| {
                format!(
                    "No link '{}' on wallet '{}'. Run `wlt link ls {}` to see all links.",
                    label, name, name
                )
            })?;
        url
    } else if ui {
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
