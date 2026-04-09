//! Bitwarden notes format — serialize/deserialize wallet data
//! to and from the INI-like plain text format stored in Bitwarden.
//!
//! Format:
//! ```text
//! ⚠ MANAGED BY wlt — do not edit manually. Use `wlt update` or `wlt note`.
//!
//! [wallet]
//! tier = vault
//! type = safe
//! chains_deployed = eth, avax, base
//! chains_planned = arb
//! owner = personal
//! threshold = 2-of-3
//! status = active
//! origin = created
//! key_storage = none
//! created = 2026-04-09
//! last_audit = 2026-04-09
//! seed_ref = metal-plate-alpha
//!
//! [signers]
//! desktop-metamask = 0xaaaa...1234 | mbp-m4 | metamask | crypto-personal
//! phone-phantom = 0xbbbb...5678 | iphone-15 | phantom
//!
//! [identities]
//! ens = audieleon.eth | expires 2027-03-15
//!
//! [tags]
//! kim-knows, settlement
//!
//! [journal]
//! 2026-04-09 | Created after wallet drain incident
//! 2026-04-10 | tx:0xabcd...ef01:eth | Funded with 2 ETH from recovery
//! ```
//!
//! Design constraints:
//! - No indentation sensitivity (Bitwarden can mangle whitespace)
//! - Pipe-delimited fields (no nested structures)
//! - Append-only journal (new entries at the bottom)
//! - Human-readable when viewed directly in Bitwarden
//! - Machine-parseable by wlt

use crate::model::*;
use chrono::NaiveDate;

const HEADER: &str = "⚠ MANAGED BY wlt — do not edit manually. Use `wlt update` or `wlt note`.";

/// Serialize a Wallet to the Bitwarden notes format.
pub fn to_bitwarden_notes(wallet: &Wallet) -> String {
    let mut lines = vec![HEADER.to_string(), String::new()];

    // [wallet] section
    lines.push("[wallet]".to_string());
    lines.push(format!("tier = {:?}", wallet.tier).to_lowercase());
    lines.push(format!(
        "type = {}",
        match wallet.wallet_type {
            WalletType::Eoa => "eoa",
            WalletType::Safe => "safe",
            WalletType::Squads => "squads",
        }
    ));
    lines.push(format!("chain_family = {:?}", wallet.chain_family).to_lowercase());
    if !wallet.chains_deployed.is_empty() {
        lines.push(format!(
            "chains_deployed = {}",
            wallet.chains_deployed.join(", ")
        ));
    }
    if !wallet.chains_planned.is_empty() {
        lines.push(format!(
            "chains_planned = {}",
            wallet.chains_planned.join(", ")
        ));
    }
    lines.push(format!("owner = {}", wallet.owner));
    lines.push(format!(
        "status = {}",
        match wallet.status {
            Status::Active => "active",
            Status::Compromised => "compromised",
            Status::Retired => "retired",
            Status::WindingDown => "winding-down",
        }
    ));
    lines.push(format!(
        "origin = {}",
        match wallet.origin {
            Origin::Created => "created",
            Origin::Imported => "imported",
        }
    ));
    lines.push(format!(
        "key_storage = {}",
        match wallet.key_storage {
            KeyStorage::Bitwarden => "bitwarden",
            KeyStorage::Software => "software",
            KeyStorage::Device => "device",
            KeyStorage::SeedOnly => "seed-only",
            KeyStorage::None => "none",
        }
    ));
    lines.push(format!("created = {}", wallet.created));
    if let Some(ref audit) = wallet.last_audit {
        lines.push(format!("last_audit = {}", audit));
    }
    if let Some(ref seed) = wallet.seed_ref {
        lines.push(format!("seed_ref = {}", seed));
    }
    if let Some(ref env) = wallet.env_var {
        lines.push(format!("env_var = {}", env));
    }
    if let Some(ref threshold) = wallet.threshold {
        lines.push(format!("threshold = {}", threshold));
    }
    if let Some(ref risk) = wallet.accept_risk {
        lines.push(format!("accept_risk = {}", risk));
    }

    // [signers] section
    if !wallet.signers.is_empty() {
        lines.push(String::new());
        lines.push("[signers]".to_string());
        for s in &wallet.signers {
            let mut parts = vec![
                s.address.clone(),
                s.device.clone(),
                s.software.clone(),
            ];
            if let Some(ref bp) = s.browser_profile {
                parts.push(bp.clone());
            }
            lines.push(format!("{} = {}", s.name, parts.join(" | ")));
        }
    }

    // [identities] section
    if !wallet.identities.is_empty() {
        lines.push(String::new());
        lines.push("[identities]".to_string());
        for id in &wallet.identities {
            let mut val = id.value.clone();
            if let Some(ref exp) = id.expires {
                val = format!("{} | expires {}", val, exp);
            }
            lines.push(format!("{} = {}", id.identity_type, val));
        }
    }

    // [tags] section
    if !wallet.tags.is_empty() {
        lines.push(String::new());
        lines.push("[tags]".to_string());
        lines.push(wallet.tags.join(", "));
    }

    // [journal] section
    if !wallet.journal.is_empty() {
        lines.push(String::new());
        lines.push("[journal]".to_string());
        for entry in &wallet.journal {
            let mut line = format!("{}", entry.date);
            if let Some(ref tx) = entry.tx_hash {
                let chain = entry.tx_chain.as_deref().unwrap_or("eth");
                line = format!("{} | tx:{}:{}", line, tx, chain);
            }
            line = format!("{} | {}", line, entry.text);
            lines.push(line);
        }
    }

    lines.join("\n")
}

/// Parse Bitwarden notes back into wallet metadata.
/// Returns None if the notes don't start with our header.
pub fn from_bitwarden_notes(notes: &str) -> Option<PartialWallet> {
    if !notes.starts_with("⚠ MANAGED BY wlt") {
        return None;
    }
    // TODO: implement full parser in Phase 0
    // For now, return None — will be implemented before first sync
    None
}

/// Partial wallet data parsed from Bitwarden notes.
/// Combined with the entry's name, username (address), URL, and folder
/// to reconstruct a full Wallet.
pub struct PartialWallet {
    pub tier: Tier,
    pub wallet_type: WalletType,
    pub chain_family: ChainFamily,
    pub chains_deployed: Vec<String>,
    pub chains_planned: Vec<String>,
    pub owner: String,
    pub status: Status,
    pub origin: Origin,
    pub key_storage: KeyStorage,
    pub threshold: Option<String>,
    pub signers: Vec<Signer>,
    pub identities: Vec<Identity>,
    pub tags: Vec<String>,
    pub journal: Vec<JournalEntry>,
    pub created: NaiveDate,
    pub last_audit: Option<NaiveDate>,
    pub seed_ref: Option<String>,
    pub env_var: Option<String>,
    pub accept_risk: Option<String>,
}
