//! `wlt safe` family — Gnosis Safe deployment recipe management.
//!
//! - `wlt safe predict` computes the deterministic Safe address for
//!   a given recipe (signers + threshold + salt nonce + chain). Used
//!   to know the deployment address BEFORE clicking through the Safe
//!   Wallet UI, so you can pre-record it in wlt or pre-fund it.
//!
//! - `wlt safe verify` recomputes the address for an already-tracked
//!   Safe wallet (using its stored recipe) and asserts it matches the
//!   deployed address. Used after deployment to confirm nothing weird
//!   happened during the Safe UI step.
//!
//! Both commands fetch the proxy creation code from the deployed
//! factory contract via `eth_call` the first time they run on a
//! given factory, and cache it on disk. Subsequent runs are offline.

use colored::Colorize;

use crate::chain::safe::{
    is_supported_version, predict_safe_address, SafeRecipe, DEFAULT_SAFE_VERSION,
};
use crate::store::rpc;

/// Predict the Safe address for the given recipe.
///
/// Signers can be a comma-separated list of either local wallet names
/// (resolved to addresses via the local DB) or raw 0x addresses.
#[allow(clippy::too_many_arguments)]
pub fn predict(
    signers_arg: String,
    threshold: u64,
    salt_nonce: Option<String>,
    chain: String,
    version: Option<String>,
) -> Result<(), String> {
    let conn = crate::util::db()?;

    let owners = resolve_signers(&conn, &signers_arg)?;
    if owners.is_empty() {
        return Err("At least one signer required.".to_string());
    }
    if threshold == 0 || threshold > owners.len() as u64 {
        return Err(format!(
            "Threshold {} is invalid for {} signer{}",
            threshold,
            owners.len(),
            if owners.len() == 1 { "" } else { "s" }
        ));
    }

    let version = version.unwrap_or_else(|| DEFAULT_SAFE_VERSION.to_string());
    let salt_nonce_hex = salt_nonce.unwrap_or_else(|| "0x0".to_string());

    let recipe = SafeRecipe {
        version: version.clone(),
        chain: chain.clone(),
        owners: owners.iter().map(|(_, a)| a.to_lowercase()).collect(),
        threshold,
        salt_nonce_hex: salt_nonce_hex.clone(),
    };

    let rpc_url = rpc::resolve(&chain).ok_or_else(|| {
        format!(
            "No RPC endpoint configured for chain '{}'. \
             Run `wlt rpc set {} <url>` first.",
            chain, chain
        )
    })?;

    let predicted = predict_safe_address(&rpc_url, &recipe)?;

    println!("{}", "Safe address prediction".bold());
    println!();
    println!("  {} {}", "version:".dimmed(), version);
    println!("  {} {}", "chain:".dimmed(), chain);
    println!(
        "  {} {}-of-{}",
        "threshold:".dimmed(),
        threshold,
        owners.len()
    );
    println!("  {} {}", "salt nonce:".dimmed(), salt_nonce_hex);
    println!();
    println!("  {}", "signers:".dimmed());
    for (label, addr) in &owners {
        println!("    {} {}", addr.cyan(), label.dimmed());
    }
    println!();
    println!("  {} {}", "predicted →".green().bold(), predicted.green().bold());
    println!();
    println!(
        "{}",
        "Same address on every EVM chain that has Safe 1.4.1 deployed."
            .dimmed()
    );
    println!(
        "{}",
        "Deploy via app.safe.global. The Safe Wallet UI will produce the".dimmed()
    );
    println!(
        "{}",
        "same address as long as the recipe (signers, threshold, salt nonce)".dimmed()
    );
    println!(
        "{}",
        "stays the same. wlt's CREATE2 constants are cross-checked against".dimmed()
    );
    println!(
        "{}",
        "the @safe-global/protocol-kit reference implementation.".dimmed()
    );
    println!();
    println!(
        "{}",
        "After deployment, register with:".dimmed()
    );
    let signer_names: Vec<&str> = owners.iter().map(|(l, _)| l.as_str()).collect();
    println!(
        "  wlt register safe <name> --address {} \\",
        predicted.cyan()
    );
    println!(
        "      --tier vault --chains {} \\",
        chain
    );
    println!(
        "      --safe-version {} --salt-nonce {} \\",
        version, salt_nonce_hex
    );
    println!(
        "      --signers {}",
        signer_names.join(",")
    );

    Ok(())
}

/// Verify a tracked Safe wallet's deployed address against its recipe.
pub fn verify(name: &str) -> Result<(), String> {
    let conn = crate::util::db()?;

    // Load the wallet's address, recipe fields, and signer addresses.
    let (address, version, salt_nonce, threshold_str, chains_deployed, wallet_type): (
        String,
        Option<String>,
        Option<String>,
        Option<String>,
        String,
        String,
    ) = conn
        .query_row(
            "SELECT address, safe_version, safe_salt_nonce, threshold, chains_deployed, wallet_type
             FROM wallets WHERE name = ?1",
            [name],
            |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                ))
            },
        )
        .map_err(|_| crate::util::wallet_not_found(&conn, name))?;

    if wallet_type != "safe" {
        return Err(format!(
            "'{}' is a {}, not a Safe — verify only applies to multisig Safes.",
            name, wallet_type
        ));
    }

    let version = version.ok_or_else(|| {
        format!(
            "'{}' has no safe_version recorded. Update it with: \
             wlt update {} --safe-version 1.4.1",
            name, name
        )
    })?;

    // Graceful skip for Safe versions wlt doesn't have hardcoded
    // constants for. v1.3.0 in particular has per-chain addresses
    // (it predates the Singleton Factory pattern) and would require
    // a per-chain dispatch refactor in chain/safe.rs to support.
    //
    // Returning Ok here means audits and scripted sweeps over many
    // wallets aren't broken by one legacy Safe — the operator just
    // sees a clear "skipped" line in the output and moves on. The
    // wallet itself is still tracked, displayed, synced, etc. like
    // any other.
    if !is_supported_version(&version) {
        println!("{}", "Safe verification".bold());
        println!();
        println!("  {} {}", "wallet:".dimmed(), name.cyan());
        println!("  {} {}", "version:".dimmed(), version);
        println!();
        println!(
            "{} {} {}",
            "○ skipped:".yellow().bold(),
            "address verification not supported for Safe version".dimmed(),
            version.yellow()
        );
        println!(
            "{}",
            "  This wallet is still tracked normally — every wlt command".dimmed()
        );
        println!(
            "{}",
            "  except `safe predict`/`safe verify` works on it. To enable".dimmed()
        );
        println!(
            "{}",
            "  verification, add the version's constants to chain/safe.rs.".dimmed()
        );
        println!(
            "{}",
            "  See tests/safe-validator/README.md for the procedure.".dimmed()
        );
        return Ok(());
    }

    let salt_nonce_hex = salt_nonce.ok_or_else(|| {
        format!(
            "'{}' has no salt_nonce recorded. Cannot verify without the original recipe.",
            name
        )
    })?;
    let threshold_str = threshold_str.ok_or_else(|| {
        format!("'{}' has no threshold recorded.", name)
    })?;
    let threshold = parse_threshold(&threshold_str)?;

    // The chain comes from chains_deployed (first entry). Multisigs
    // sometimes span multiple chains; for verify we use the first one
    // since CREATE2 is chain-agnostic at the contract level — the
    // chain only affects which singleton (L1 vs L2) we look up.
    let chain = chains_deployed
        .split(',')
        .next()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .ok_or_else(|| {
            format!(
                "'{}' has no chains_deployed recorded. Update with: \
                 wlt update {} --chains base",
                name, name
            )
        })?;

    // Load the signer addresses from the signers table, in the order
    // they were added (by the autoincrement id).
    let mut stmt = conn
        .prepare(
            "SELECT address FROM signers WHERE wallet_name = ?1 ORDER BY id",
        )
        .map_err(|e| format!("Query error: {}", e))?;
    let owners: Vec<String> = stmt
        .query_map([name], |row| row.get::<_, String>(0))
        .map_err(|e| format!("Query error: {}", e))?
        .filter_map(|r| r.ok())
        .map(|a| a.to_lowercase())
        .collect();
    drop(stmt);

    if owners.is_empty() {
        return Err(format!(
            "'{}' has no signers recorded. Add them with: wlt signer add {}",
            name, name
        ));
    }

    let recipe = SafeRecipe {
        version: version.clone(),
        chain: chain.clone(),
        owners,
        threshold,
        salt_nonce_hex: salt_nonce_hex.clone(),
    };

    let rpc_url = rpc::resolve(&chain).ok_or_else(|| {
        format!(
            "No RPC endpoint configured for chain '{}'. \
             Run `wlt rpc set {} <url>` first.",
            chain, chain
        )
    })?;

    let predicted = predict_safe_address(&rpc_url, &recipe)?;

    println!("{}", "Safe verification".bold());
    println!();
    println!("  {} {}", "wallet:".dimmed(), name.cyan());
    println!("  {} {}", "version:".dimmed(), version);
    println!("  {} {}", "chain:".dimmed(), chain);
    println!("  {} {}", "salt nonce:".dimmed(), salt_nonce_hex);
    println!();
    println!("  {} {}", "deployed: ".dimmed(), address);
    println!("  {} {}", "predicted:".dimmed(), predicted);
    println!();

    if address.to_lowercase() == predicted.to_lowercase() {
        println!(
            "{} recipe matches deployed address",
            "✓".green().bold()
        );
        Ok(())
    } else {
        Err(format!(
            "{}\n\
             Deployed:  {}\n\
             Predicted: {}\n\
             The recorded recipe does not produce the deployed address. \
             Either the recipe is wrong, the Safe was deployed with different \
             inputs than recorded, or the constants in chain::safe are wrong.",
            "✗ MISMATCH".red().bold(),
            address,
            predicted
        ))
    }
}

/// Parse a threshold string like "2-of-3" or "2" into the numeric
/// threshold. The denominator is ignored — it's only used for display.
fn parse_threshold(s: &str) -> Result<u64, String> {
    let primary = s
        .split('-')
        .next()
        .ok_or_else(|| format!("invalid threshold format: {}", s))?
        .trim();
    primary
        .parse::<u64>()
        .map_err(|e| format!("invalid threshold '{}': {}", s, e))
}

/// Resolve a comma-separated signer list into (label, address) pairs.
/// Each entry is either:
///   - a local wallet name (looked up in the wallets table → address)
///   - a raw 0x-prefixed EVM address
///
/// Used by `predict` so the user can write `--signers warm-1,phone-1,ledger-acct-0`
/// instead of pasting three full addresses.
fn resolve_signers(
    conn: &rusqlite::Connection,
    arg: &str,
) -> Result<Vec<(String, String)>, String> {
    let mut out = Vec::new();
    for token in arg.split(',') {
        let token = token.trim();
        if token.is_empty() {
            continue;
        }

        if token.starts_with("0x") || token.starts_with("0X") {
            // Looks like a raw address. Validate length & hex.
            if token.len() != 42 {
                return Err(format!(
                    "'{}' looks like an address but is {} chars (expected 42)",
                    token,
                    token.len()
                ));
            }
            if !token[2..].chars().all(|c| c.is_ascii_hexdigit()) {
                return Err(format!("'{}' contains non-hex characters", token));
            }
            out.push((token.to_string(), token.to_string()));
            continue;
        }

        // Local wallet name lookup.
        let address: Option<String> = conn
            .query_row(
                "SELECT address FROM wallets WHERE name = ?1",
                [token],
                |row| row.get(0),
            )
            .ok();

        match address {
            Some(addr) => out.push((token.to_string(), addr)),
            None => {
                return Err(crate::util::wallet_not_found(conn, token));
            }
        }
    }
    Ok(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parse_threshold_handles_x_of_y() {
        assert_eq!(parse_threshold("2-of-3").unwrap(), 2);
        assert_eq!(parse_threshold("1-of-1").unwrap(), 1);
        assert_eq!(parse_threshold("5-of-7").unwrap(), 5);
    }

    #[test]
    fn parse_threshold_handles_bare_number() {
        assert_eq!(parse_threshold("2").unwrap(), 2);
        assert_eq!(parse_threshold("1").unwrap(), 1);
    }

    #[test]
    fn parse_threshold_rejects_garbage() {
        assert!(parse_threshold("foo").is_err());
        assert!(parse_threshold("").is_err());
    }

    fn setup_resolver_db() -> rusqlite::Connection {
        let conn = rusqlite::Connection::open_in_memory().unwrap();
        conn.execute(
            "CREATE TABLE wallets (
                name TEXT PRIMARY KEY,
                address TEXT NOT NULL
            )",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO wallets (name, address) VALUES
                ('warm-1', '0x1111111111111111111111111111111111111111'),
                ('phone-1', '0x2222222222222222222222222222222222222222')",
            [],
        )
        .unwrap();
        conn
    }

    #[test]
    fn resolve_signers_handles_wallet_names() {
        let conn = setup_resolver_db();
        let result = resolve_signers(&conn, "warm-1,phone-1").unwrap();
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].0, "warm-1");
        assert_eq!(
            result[0].1,
            "0x1111111111111111111111111111111111111111"
        );
        assert_eq!(result[1].0, "phone-1");
    }

    #[test]
    fn resolve_signers_handles_raw_addresses() {
        let conn = setup_resolver_db();
        let result = resolve_signers(
            &conn,
            "0x3333333333333333333333333333333333333333,0x4444444444444444444444444444444444444444",
        )
        .unwrap();
        assert_eq!(result.len(), 2);
        assert_eq!(result[0].0, "0x3333333333333333333333333333333333333333");
    }

    #[test]
    fn resolve_signers_mixes_names_and_addresses() {
        let conn = setup_resolver_db();
        let result = resolve_signers(
            &conn,
            "warm-1,0x3333333333333333333333333333333333333333,phone-1",
        )
        .unwrap();
        assert_eq!(result.len(), 3);
        assert_eq!(result[1].0, "0x3333333333333333333333333333333333333333");
    }

    #[test]
    fn resolve_signers_rejects_unknown_name() {
        let conn = setup_resolver_db();
        assert!(resolve_signers(&conn, "ghost").is_err());
    }

    #[test]
    fn resolve_signers_rejects_malformed_address() {
        let conn = setup_resolver_db();
        assert!(resolve_signers(&conn, "0xtoo-short").is_err());
        assert!(resolve_signers(
            &conn,
            "0xZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZZ"
        )
        .is_err());
    }

    #[test]
    fn resolve_signers_skips_empty_tokens() {
        let conn = setup_resolver_db();
        let result = resolve_signers(&conn, "warm-1,,phone-1,").unwrap();
        assert_eq!(result.len(), 2);
    }
}
