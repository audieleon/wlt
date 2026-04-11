//! `wlt register` — track an existing address without generating a key.
//!
//! Use this for wallets you already have (MetaMask EOAs you set up years
//! ago, Safe multisigs you co-own, Squads vaults, exchange deposit
//! addresses you control). Sets origin = imported.

use chrono::Local;
use colored::Colorize;

use crate::model::*;
use crate::prompt;

#[allow(clippy::too_many_arguments)]
pub fn run(
    what_arg: Option<String>,
    name_arg: Option<String>,
    address_arg: Option<String>,
    tier_arg: Option<String>,
    owner_arg: Option<String>,
    chains_arg: Vec<String>,
    safe_version_arg: Option<String>,
    salt_nonce_arg: Option<String>,
) -> Result<(), String> {
    // Safe-specific recipe fields are only valid for multisig types.
    // Reject the flags up front for EOA registrations to avoid
    // silently storing recipe metadata that doesn't apply.
    let is_multisig = matches!(what_arg.as_deref(), Some("safe") | Some("squads"));
    if !is_multisig && (safe_version_arg.is_some() || salt_nonce_arg.is_some()) {
        return Err(
            "--safe-version and --salt-nonce are only valid for `wlt register safe` \
             or `wlt register squads`."
                .to_string(),
        );
    }
    // Validate any chains passed via --chains against the registry so
    // we never store typoed entries that scan/show can't resolve.
    for c in &chains_arg {
        crate::chain::registry::validate(c)?;
    }
    println!("{}", "wlt register".bold());
    println!();

    // Step 1: What are we registering?
    let what = match what_arg.as_deref() {
        Some("evm") => "evm".to_string(),
        Some("sol") | Some("solana") => "sol".to_string(),
        Some("safe") => "safe".to_string(),
        Some("squads") => "squads".to_string(),
        Some(other) => {
            return Err(format!(
                "Unknown type: {}. Use evm, sol, safe, or squads.",
                other
            ))
        }
        None => prompt::ask_choice("Type", &["evm", "sol", "safe", "squads"], Some(0)),
    };

    let (chain_family, wallet_type) = match what.as_str() {
        "evm" => (ChainFamily::Evm, WalletType::Eoa),
        "sol" => (ChainFamily::Solana, WalletType::Eoa),
        "safe" => (ChainFamily::Evm, WalletType::Safe),
        "squads" => (ChainFamily::Solana, WalletType::Squads),
        _ => unreachable!(),
    };

    // Step 2: Name
    let name = name_arg.unwrap_or_else(|| prompt::ask_required("Name"));

    // Check duplicate
    let conn = crate::util::db()?;
    let exists: bool = conn
        .query_row(
            "SELECT COUNT(*) FROM wallets WHERE name = ?1",
            [&name],
            |row| row.get::<_, i64>(0),
        )
        .map(|c| c > 0)
        .unwrap_or(false);
    if exists {
        return Err(format!("Wallet '{}' already exists.", name));
    }

    // Step 3: Address
    let address = address_arg.unwrap_or_else(|| prompt::ask_required("Address"));
    validate_address(&chain_family, &address)?;

    // Step 4: Tier
    let tier = match tier_arg.as_deref() {
        Some("vault") => Tier::Vault,
        Some("warm") => Tier::Warm,
        Some("hot") => Tier::Hot,
        Some("burner") => Tier::Burner,
        Some(other) => return Err(format!("Unknown tier: {}", other)),
        None => {
            let default = match wallet_type {
                WalletType::Safe | WalletType::Squads => 0, // multisigs default to vault
                _ => 2,                                     // EOAs default to hot
            };
            let choice =
                prompt::ask_choice("Tier", &["vault", "warm", "hot", "burner"], Some(default));
            match choice.as_str() {
                "vault" => Tier::Vault,
                "warm" => Tier::Warm,
                "hot" => Tier::Hot,
                "burner" => Tier::Burner,
                _ => Tier::Hot,
            }
        }
    };

    // Step 5: Owner
    let owner = owner_arg.unwrap_or_else(|| prompt::ask("Owner", Some("personal")));
    crate::util::validate_owner(&owner)?;

    // Step 6: Multisig threshold
    let threshold = match wallet_type {
        WalletType::Safe | WalletType::Squads => {
            let t = prompt::ask("Threshold (e.g., 2-of-3)", None);
            if t.is_empty() {
                None
            } else {
                Some(t)
            }
        }
        _ => None,
    };

    // Key storage:
    //   - Multisigs: none (no single key)
    //   - EOAs: ask once where the key lives
    //
    // Note: "Bitwarden" is intentionally NOT offered here. `wlt register`
    // is for tracking an existing address without access to the key —
    // if you have a key and want it in Bitwarden, use `wlt key import`
    // instead, which pushes the key synchronously. Offering "Bitwarden"
    // here was the cause of a data-loss bug: the flag got set but no
    // key ever reached Bitwarden because register never collects one.
    let key_storage = match wallet_type {
        WalletType::Safe | WalletType::Squads => KeyStorage::None,
        _ => {
            let choice = prompt::ask_choice(
                "Where does the private key live?",
                &[
                    "wallet software (MetaMask, Phantom, etc.)",
                    "hardware device (Ledger, etc.)",
                    "seed phrase only (metal/paper backup)",
                ],
                Some(0),
            );
            match choice.as_str() {
                "hardware device (Ledger, etc.)" => KeyStorage::Device,
                "seed phrase only (metal/paper backup)" => KeyStorage::SeedOnly,
                _ => KeyStorage::Software,
            }
        }
    };

    // Step 7: Build wallet
    let today = Local::now().date_naive();
    let now = Local::now().to_rfc3339();

    let wallet = Wallet {
        name: name.clone(),
        tier,
        wallet_type,
        chain_family,
        chains_deployed: chains_arg.clone(),
        chains_planned: Vec::new(),
        address: address.clone(),
        owner: owner.clone(),
        status: Status::Active,
        origin: Origin::Imported,
        key_storage,
        threshold: threshold.clone(),
        signers: Vec::new(),
        identities: Vec::new(),
        tags: Vec::new(),
        journal: vec![JournalEntry {
            date: today,
            text: "Imported by wlt register".to_string(),
            tx_hash: None,
            tx_chain: None,
        }],
        created: today,
        last_audit: Some(today),
        seed_ref: None,
        env_var: None,
        accept_risk: None,
        safe_version: safe_version_arg.clone().or_else(|| {
            if is_multisig {
                Some("1.4.1".to_string())
            } else {
                None
            }
        }),
        safe_salt_nonce: salt_nonce_arg.clone(),
        purpose: None,
        links: Vec::new(),
    };

    // P6: wrap insert + journal in a single transaction so a failure
    // mid-flight doesn't leave a wallet row with no creation journal
    // entry (or vice versa).
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| format!("Failed to begin register transaction: {}", e))?;

    tx.execute(
        "INSERT INTO wallets (
            name, tier, wallet_type, chain_family, chains_deployed, chains_planned,
            address, owner, status, origin, key_storage, threshold,
            created, last_audit, seed_ref, env_var, accept_risk, tags,
            safe_version, safe_salt_nonce, updated_at
        ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12,
            ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21
        )",
        rusqlite::params![
            wallet.name,
            wallet.tier.to_string(),
            wallet.wallet_type.to_string(),
            wallet.chain_family.to_string(),
            wallet.chains_deployed.join(","),
            wallet.chains_planned.join(","),
            wallet.address,
            wallet.owner,
            wallet.status.to_string(),
            wallet.origin.to_string(),
            wallet.key_storage.to_string(),
            wallet.threshold,
            wallet.created.to_string(),
            wallet.last_audit.map(|d| d.to_string()),
            wallet.seed_ref,
            wallet.env_var,
            wallet.accept_risk,
            wallet.tags.join(","),
            wallet.safe_version,
            wallet.safe_salt_nonce,
            now,
        ],
    )
    .map_err(|e| format!("Failed to insert wallet: {}", e))?;

    // Initial journal entry
    tx.execute(
        "INSERT INTO journal (wallet_name, date, text, tx_hash, tx_chain)
         VALUES (?1, ?2, ?3, NULL, NULL)",
        rusqlite::params![wallet.name, today.to_string(), wallet.journal[0].text],
    )
    .map_err(|e| format!("Failed to insert journal entry: {}", e))?;

    tx.commit()
        .map_err(|e| format!("Failed to commit register: {}", e))?;

    println!();
    println!("{} {} registered", "✓".green().bold(), name.bold());
    println!("  Address: {}", address.cyan());
    println!("  Type:    {}", what);
    if let Some(ref t) = threshold {
        println!("  Threshold: {}", t);
    }
    crate::util::print_sync_hint();

    Ok(())
}

fn validate_address(chain: &ChainFamily, address: &str) -> Result<(), String> {
    match chain {
        ChainFamily::Evm => {
            if !address.starts_with("0x") || address.len() != 42 {
                return Err(format!(
                    "Invalid EVM address: must be 0x followed by 40 hex chars (got {} chars)",
                    address.len()
                ));
            }
            if !address[2..].chars().all(|c| c.is_ascii_hexdigit()) {
                return Err("Invalid EVM address: contains non-hex characters".to_string());
            }
        }
        ChainFamily::Solana => {
            // Solana addresses are base58, typically 32-44 chars
            if address.len() < 32 || address.len() > 44 {
                return Err(format!(
                    "Invalid Solana address: expected 32-44 chars (got {})",
                    address.len()
                ));
            }
            // base58 character set
            const B58: &str = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
            if !address.chars().all(|c| B58.contains(c)) {
                return Err("Invalid Solana address: contains non-base58 characters".to_string());
            }
        }
        ChainFamily::Bitcoin => {
            // Loose validation — bech32, base58check, etc.
            if address.len() < 26 {
                return Err("Invalid Bitcoin address: too short".to_string());
            }
        }
    }
    Ok(())
}
