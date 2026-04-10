//! `wlt register` — track an existing address without generating a key.
//!
//! Use this for wallets you already have (MetaMask EOAs you set up years
//! ago, Safe multisigs you co-own, Squads vaults, exchange deposit
//! addresses you control). Sets origin = imported.

use chrono::Local;
use colored::Colorize;

use crate::model::*;
use crate::prompt;
use crate::store::local;

pub fn run(
    what_arg: Option<String>,
    name_arg: Option<String>,
    address_arg: Option<String>,
    tier_arg: Option<String>,
    owner_arg: Option<String>,
) -> Result<(), String> {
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
    let conn = local::init_db().map_err(|e| format!("Database error: {}", e))?;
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
                _ => 2,                                      // EOAs default to hot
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
    let key_storage = match wallet_type {
        WalletType::Safe | WalletType::Squads => KeyStorage::None,
        _ => {
            let choice = prompt::ask_choice(
                "Where does the private key live?",
                &[
                    "wallet software (MetaMask, Phantom, etc.)",
                    "hardware device (Ledger, etc.)",
                    "seed phrase only (metal/paper backup)",
                    "Bitwarden (burner)",
                ],
                Some(0),
            );
            match choice.as_str() {
                "hardware device (Ledger, etc.)" => KeyStorage::Device,
                "seed phrase only (metal/paper backup)" => KeyStorage::SeedOnly,
                "Bitwarden (burner)" => KeyStorage::Bitwarden,
                _ => KeyStorage::Software,
            }
        }
    };

    // Step 7: Build wallet
    let today = Local::now().date_naive();
    let now = Local::now().to_rfc3339();

    let wallet = Wallet {
        name: name.clone(),
        tier: tier.clone(),
        wallet_type: wallet_type.clone(),
        chain_family: chain_family.clone(),
        chains_deployed: Vec::new(),
        chains_planned: Vec::new(),
        address: address.clone(),
        owner: owner.clone(),
        status: Status::Active,
        origin: Origin::Imported,
        key_storage: key_storage.clone(),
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
    };

    // Insert
    conn.execute(
        "INSERT INTO wallets (
            name, tier, wallet_type, chain_family, chains_deployed, chains_planned,
            address, owner, status, origin, key_storage, threshold,
            created, last_audit, seed_ref, env_var, accept_risk, tags, updated_at
        ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12,
            ?13, ?14, ?15, ?16, ?17, ?18, ?19
        )",
        rusqlite::params![
            wallet.name,
            tier_str(&wallet.tier),
            wallet_type_str(&wallet.wallet_type),
            chain_family_str(&wallet.chain_family),
            "",
            "",
            wallet.address,
            wallet.owner,
            "active",
            "imported",
            key_storage_str(&wallet.key_storage),
            wallet.threshold,
            wallet.created.to_string(),
            wallet.last_audit.map(|d| d.to_string()),
            wallet.seed_ref,
            wallet.env_var,
            wallet.accept_risk,
            "",
            now,
        ],
    )
    .map_err(|e| format!("Failed to insert wallet: {}", e))?;

    // Initial journal entry
    conn.execute(
        "INSERT INTO journal (wallet_name, date, text, tx_hash, tx_chain)
         VALUES (?1, ?2, ?3, NULL, NULL)",
        rusqlite::params![wallet.name, today.to_string(), wallet.journal[0].text],
    )
    .map_err(|e| format!("Failed to insert journal entry: {}", e))?;

    println!();
    println!("{} {} registered", "✓".green().bold(), name.bold());
    println!("  Address: {}", address.cyan());
    println!("  Type:    {}", what);
    if let Some(ref t) = threshold {
        println!("  Threshold: {}", t);
    }
    println!();
    println!("{}", "Run `wlt sync` to push to Bitwarden.".dimmed());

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

fn tier_str(t: &Tier) -> &'static str {
    match t {
        Tier::Vault => "vault",
        Tier::Warm => "warm",
        Tier::Hot => "hot",
        Tier::Burner => "burner",
    }
}

fn wallet_type_str(t: &WalletType) -> &'static str {
    match t {
        WalletType::Eoa => "eoa",
        WalletType::Safe => "safe",
        WalletType::Squads => "squads",
    }
}

fn chain_family_str(c: &ChainFamily) -> &'static str {
    match c {
        ChainFamily::Evm => "evm",
        ChainFamily::Solana => "solana",
        ChainFamily::Bitcoin => "bitcoin",
    }
}

fn key_storage_str(k: &KeyStorage) -> &'static str {
    match k {
        KeyStorage::Bitwarden => "bitwarden",
        KeyStorage::Software => "software",
        KeyStorage::Device => "device",
        KeyStorage::SeedOnly => "seed-only",
        KeyStorage::None => "none",
    }
}
