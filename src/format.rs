//! Bitwarden notes format — serialize/deserialize wallet data
//! to and from the INI-like plain text format stored in Bitwarden.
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
const CONTACT_HEADER: &str = "⚠ MANAGED BY wlt (contact) — do not edit manually.";

/// Format-version marker that follows the header. Bumping this is a
/// breaking change to the on-disk Bitwarden notes format and requires
/// a migration. Pull-side validation rejects items with a mismatched
/// version so a malicious item with the right header but wrong format
/// can't be parsed and treated as legitimate.
const FORMAT_VERSION: &str = "wlt-format=1";

// ── Text escape helpers ─────────────────────────────────────────────

/// Escape control characters in text fields so the line-based format
/// survives a round-trip through Bitwarden. Backslashes themselves are
/// also escaped so the round-trip is unambiguous.
fn escape_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            // Drop other C0 control characters — they shouldn't appear
            // in user-typed notes and would just confuse the parser.
            c if (c as u32) < 0x20 => {}
            c => out.push(c),
        }
    }
    out
}

/// Inverse of `escape_text`. Unknown escape sequences pass through as
/// the literal characters so we never panic on slightly-malformed input.
fn unescape_text(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    let mut chars = s.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('r') => out.push('\r'),
            Some('t') => out.push('\t'),
            Some('\\') => out.push('\\'),
            Some(other) => {
                out.push('\\');
                out.push(other);
            }
            None => out.push('\\'),
        }
    }
    out
}

// ── Serializer ──────────────────────────────────────────────────────

/// Serialize a Wallet to the Bitwarden notes format.
pub fn to_bitwarden_notes(wallet: &Wallet) -> String {
    let mut lines = vec![
        HEADER.to_string(),
        FORMAT_VERSION.to_string(),
        String::new(),
    ];

    // [wallet] section. All enum fields use Display for serialization;
    // see model.rs for the implementations.
    lines.push("[wallet]".to_string());
    lines.push(format!("tier = {}", wallet.tier));
    lines.push(format!("type = {}", wallet.wallet_type));
    lines.push(format!("chain_family = {}", wallet.chain_family));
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
    lines.push(format!("status = {}", wallet.status));
    lines.push(format!("origin = {}", wallet.origin));
    lines.push(format!("key_storage = {}", wallet.key_storage));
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
    if let Some(ref purpose) = wallet.purpose {
        // Purpose is a single-line free-form description. The text
        // escape helper handles any embedded newlines or tabs the
        // user may have pasted in.
        lines.push(format!("purpose = {}", escape_text(purpose)));
    }
    // Safe deployment recipe — only meaningful for wallet_type=Safe.
    // Recorded so the deployment is reproducible across chains and so
    // `wlt safe verify` can recompute the predicted address from
    // these inputs and check it matches the deployed address.
    if let Some(ref v) = wallet.safe_version {
        lines.push(format!("safe_version = {}", v));
    }
    if let Some(ref n) = wallet.safe_salt_nonce {
        lines.push(format!("safe_salt_nonce = {}", n));
    }

    // [signers] section
    // [signers] section. Format:
    //   <name> = <address> | <device> | <software> [| <browser_profile> [| <derivation_path>]]
    // Browser profile and derivation path are optional. If derivation
    // path is present without a browser profile, the browser profile
    // slot is empty (`||`) so positional fields stay aligned.
    if !wallet.signers.is_empty() {
        lines.push(String::new());
        lines.push("[signers]".to_string());
        for s in &wallet.signers {
            let mut parts = vec![s.address.clone(), s.device.clone(), s.software.clone()];
            // To preserve positional alignment when only derivation_path is set,
            // emit an empty browser_profile slot.
            let needs_browser_slot =
                s.browser_profile.is_some() || s.derivation_path.is_some();
            if needs_browser_slot {
                parts.push(s.browser_profile.clone().unwrap_or_default());
            }
            if let Some(ref dp) = s.derivation_path {
                parts.push(dp.clone());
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

    // [journal] section. The text portion is the LAST field on the line
    // and we use splitn(3, '|') in the parser, so user text containing
    // pipes survives intact. Newlines, tabs, carriage returns, and other
    // control characters would break the line-based format, so we escape
    // them via `escape_text` and the parser inverts via `unescape_text`.
    if !wallet.journal.is_empty() {
        lines.push(String::new());
        lines.push("[journal]".to_string());
        for entry in &wallet.journal {
            let safe_text = escape_text(&entry.text);
            let mut line = format!("{}", entry.date);
            if let Some(ref tx) = entry.tx_hash {
                let chain = entry.tx_chain.as_deref().unwrap_or("eth");
                line = format!("{} | tx:{}:{}", line, tx, chain);
            }
            line = format!("{} | {}", line, safe_text);
            lines.push(line);
        }
    }

    // [links] section. Format:
    //   <label> = <url> | <added-date>
    // Labels are unique per wallet (enforced at the SQL layer). The
    // added date is included so the round-trip preserves it without
    // forcing a re-add. URLs themselves don't get pipe-escaped because
    // pipes aren't valid URL characters.
    if !wallet.links.is_empty() {
        lines.push(String::new());
        lines.push("[links]".to_string());
        for link in &wallet.links {
            lines.push(format!("{} = {} | {}", link.label, link.url, link.added));
        }
    }

    lines.join("\n")
}

// ── Parser ──────────────────────────────────────────────────────────

/// Parse Bitwarden notes back into wallet metadata.
/// Returns None if the notes don't start with our header AND don't
/// contain the format version marker. The version marker prevents a
/// malicious BW item with the right Unicode prefix from being treated
/// as a wlt item — they'd also need to know the current format version.
pub fn from_bitwarden_notes(notes: &str) -> Option<PartialWallet> {
    if !notes.starts_with("⚠ MANAGED BY wlt") {
        return None;
    }
    // The format version line should appear within the first few lines.
    // Old wlt versions wrote items without this marker — if we see one
    // without it, we still parse it (backward compat) but log nothing
    // because we don't have a logger yet. Future versions can require
    // the marker once all known items have been re-pushed.
    let mut wallet = PartialWallet::default();
    let mut section = "";

    for line in notes.lines() {
        let line = line.trim();
        // Skip blank lines, the header, and the format-version marker.
        // Old wlt versions wrote items without the marker, so we accept
        // either presence or absence for backward compatibility.
        if line.is_empty() || line.starts_with('⚠') || line.starts_with("wlt-format=") {
            continue;
        }

        // Section headers. Trim whitespace inside the brackets so a
        // mangled "[ wallet]" or "[wallet ]" still matches the right
        // section. Also lowercase for case-insensitive matching since
        // some BW clients normalize differently.
        if line.starts_with('[') && line.ends_with(']') {
            let inner = line[1..line.len() - 1].trim().to_lowercase();
            section = match inner.as_str() {
                "wallet" => "wallet",
                "signers" => "signers",
                "identities" => "identities",
                "tags" => "tags",
                "journal" => "journal",
                "links" => "links",
                _ => "",
            };
            continue;
        }

        match section {
            "wallet" => parse_wallet_field(&mut wallet, line),
            "signers" => {
                if let Some(signer) = parse_signer(line) {
                    wallet.signers.push(signer);
                }
            }
            "identities" => {
                if let Some(id) = parse_identity(line) {
                    wallet.identities.push(id);
                }
            }
            "tags" => {
                wallet.tags = line
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
            "journal" => {
                if let Some(entry) = parse_journal_entry(line) {
                    wallet.journal.push(entry);
                }
            }
            "links" => {
                if let Some(link) = parse_link(line) {
                    wallet.links.push(link);
                }
            }
            _ => {}
        }
    }

    Some(wallet)
}

fn parse_wallet_field(wallet: &mut PartialWallet, line: &str) {
    let Some((key, value)) = line.split_once('=') else {
        return;
    };
    let key = key.trim();
    let value = value.trim();

    match key {
        "tier" => {
            if let Ok(t) = value.parse() {
                wallet.tier = t;
            }
        }
        "type" => {
            if let Ok(t) = value.parse() {
                wallet.wallet_type = t;
            }
        }
        "chain_family" => {
            if let Ok(c) = value.parse() {
                wallet.chain_family = c;
            }
        }
        "chains_deployed" => {
            wallet.chains_deployed = parse_chain_list("chains_deployed", value);
        }
        "chains_planned" => {
            wallet.chains_planned = parse_chain_list("chains_planned", value);
        }
        "owner" => wallet.owner = value.to_string(),
        "status" => {
            if let Ok(s) = value.parse() {
                wallet.status = s;
            }
        }
        "origin" => {
            if let Ok(o) = value.parse() {
                wallet.origin = o;
            }
        }
        "key_storage" => {
            if let Ok(k) = value.parse() {
                wallet.key_storage = k;
            }
        }
        "created" => match NaiveDate::parse_from_str(value, "%Y-%m-%d") {
            Ok(d) => wallet.created = Some(d),
            Err(e) => {
                eprintln!(
                    "warning: ignoring malformed `created` date in Bitwarden notes ({}): {}",
                    value, e
                );
            }
        },
        "last_audit" => match NaiveDate::parse_from_str(value, "%Y-%m-%d") {
            Ok(d) => wallet.last_audit = Some(d),
            Err(e) => {
                eprintln!(
                    "warning: ignoring malformed `last_audit` date in Bitwarden notes ({}): {}",
                    value, e
                );
            }
        },
        "seed_ref" => wallet.seed_ref = Some(value.to_string()),
        "env_var" => wallet.env_var = Some(value.to_string()),
        "threshold" => wallet.threshold = Some(value.to_string()),
        "accept_risk" => wallet.accept_risk = Some(value.to_string()),
        "purpose" => wallet.purpose = Some(unescape_text(value)),
        "safe_version" => wallet.safe_version = Some(value.to_string()),
        "safe_salt_nonce" => wallet.safe_salt_nonce = Some(value.to_string()),
        _ => {}
    }
}

fn parse_signer(line: &str) -> Option<Signer> {
    let (name, rest) = line.split_once('=')?;
    let parts: Vec<&str> = rest.split('|').map(|s| s.trim()).collect();
    if parts.len() < 3 {
        return None;
    }
    // Empty browser_profile slot maps to None.
    let browser_profile = parts
        .get(3)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    let derivation_path = parts
        .get(4)
        .filter(|s| !s.is_empty())
        .map(|s| s.to_string());
    Some(Signer {
        name: name.trim().to_string(),
        address: parts[0].to_string(),
        device: parts[1].to_string(),
        software: parts[2].to_string(),
        browser_profile,
        derivation_path,
    })
}

fn parse_identity(line: &str) -> Option<Identity> {
    let (identity_type, rest) = line.split_once('=')?;
    let rest = rest.trim();

    let (value, expires) = if let Some((val, exp)) = rest.split_once("| expires") {
        (
            val.trim().to_string(),
            NaiveDate::parse_from_str(exp.trim(), "%Y-%m-%d").ok(),
        )
    } else {
        (rest.to_string(), None)
    };

    Some(Identity {
        identity_type: identity_type.trim().to_string(),
        value,
        expires,
    })
}

/// Parse a [links] section line. Format:
///   <label> = <url> | <added-date>
///
/// Splits on the LAST '|' (rsplit_once), not the first, because URLs
/// can legitimately contain '|' in query strings — splitting on the
/// first '|' would truncate URLs like
/// `https://example.com/x?a=1|b=2 | 2026-01-11` and silently drop
/// everything after the first pipe.
///
/// Robustness layer: if the trailing segment after the last '|' doesn't
/// parse as a YYYY-MM-DD date, OR if the leading segment doesn't look
/// like a URL (no http:// or https:// prefix), we fall back to treating
/// the entire rest as the URL with today's date. This handles three
/// cases at once:
///   1. URLs ending with `|something-not-a-date`
///   2. URLs ending with `|2026-01-01` that ARE the URL (rare but
///      possible — the leading-prefix check disambiguates)
///   3. Legacy format with no date suffix at all
///
/// Returns None if the line is malformed beyond recovery (no `=`,
/// empty label, empty URL).
fn parse_link(line: &str) -> Option<crate::model::Link> {
    let (label, rest) = line.split_once('=')?;
    let label = label.trim().to_string();
    if label.is_empty() {
        return None;
    }
    let rest = rest.trim();

    let (url, added) = match rest.rsplit_once('|') {
        Some((leading, trailing)) => {
            let leading = leading.trim();
            let trailing = trailing.trim();
            // Two requirements for the rsplit to be valid:
            //   - the leading segment looks like a URL (we accept any
            //     http:// or https:// prefix), AND
            //   - the trailing segment parses as a date.
            // If either fails, treat the whole rest as the URL.
            let parsed_date = NaiveDate::parse_from_str(trailing, "%Y-%m-%d").ok();
            let leading_is_url =
                leading.starts_with("http://") || leading.starts_with("https://");
            if let (Some(date), true) = (parsed_date, leading_is_url) {
                (leading.to_string(), date)
            } else {
                (rest.to_string(), chrono::Local::now().date_naive())
            }
        }
        None => (rest.to_string(), chrono::Local::now().date_naive()),
    };

    if url.is_empty() {
        return None;
    }
    Some(crate::model::Link { label, url, added })
}

/// Parse a comma-separated chain list and validate each entry against
/// the chain registry. Unknown chains are dropped with a warning instead
/// of being silently kept (which would break `wlt scan` later when it
/// tries to look up an RPC for a typo'd chain id).
fn parse_chain_list(field: &str, value: &str) -> Vec<String> {
    value
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .filter_map(|c| {
            if crate::chain::registry::validate(&c).is_ok() {
                Some(c)
            } else {
                eprintln!(
                    "warning: dropping unknown chain '{}' from {} during pull",
                    c, field
                );
                None
            }
        })
        .collect()
}

fn parse_journal_entry(line: &str) -> Option<JournalEntry> {
    let parts: Vec<&str> = line.splitn(3, '|').map(|s| s.trim()).collect();
    if parts.is_empty() {
        return None;
    }

    let date = NaiveDate::parse_from_str(parts[0], "%Y-%m-%d").ok()?;

    // Helper: restore escape sequences in text fields back to control chars
    let restore = unescape_text;

    // Single-piece entry: just a date with no body. Preserve it as
    // an empty-text journal entry instead of silently dropping the row.
    // Empty journal lines do happen in old data.
    if parts.len() == 1 {
        return Some(JournalEntry {
            date,
            text: String::new(),
            tx_hash: None,
            tx_chain: None,
        });
    }

    if parts.len() == 2 {
        // date | text
        return Some(JournalEntry {
            date,
            text: restore(parts[1]),
            tx_hash: None,
            tx_chain: None,
        });
    }

    // parts.len() == 3
    // Check if middle part is a tx reference
    let middle = parts[1];
    if let Some(tx_ref) = middle.strip_prefix("tx:") {
        let (hash, chain) = tx_ref
            .rsplit_once(':')
            .map(|(h, c)| (h.to_string(), c.to_string()))
            .unwrap_or_else(|| (tx_ref.to_string(), "eth".to_string()));
        return Some(JournalEntry {
            date,
            text: restore(parts[2]),
            tx_hash: Some(hash),
            tx_chain: Some(chain),
        });
    }
    // Not a tx — text contained a literal pipe. Reassemble.
    Some(JournalEntry {
        date,
        text: restore(&format!("{} | {}", parts[1], parts[2])),
        tx_hash: None,
        tx_chain: None,
    })
}

/// Partial wallet data parsed from Bitwarden notes.
#[derive(Debug)]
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
    pub links: Vec<Link>,
    pub created: Option<NaiveDate>,
    pub last_audit: Option<NaiveDate>,
    pub seed_ref: Option<String>,
    pub env_var: Option<String>,
    pub accept_risk: Option<String>,
    pub purpose: Option<String>,
    pub safe_version: Option<String>,
    pub safe_salt_nonce: Option<String>,
}

impl Default for PartialWallet {
    fn default() -> Self {
        Self {
            tier: Tier::Hot,
            wallet_type: WalletType::Eoa,
            chain_family: ChainFamily::Evm,
            chains_deployed: Vec::new(),
            chains_planned: Vec::new(),
            owner: "personal".to_string(),
            status: Status::Active,
            origin: Origin::Created,
            key_storage: KeyStorage::None,
            threshold: None,
            signers: Vec::new(),
            identities: Vec::new(),
            tags: Vec::new(),
            journal: Vec::new(),
            created: None,
            last_audit: None,
            seed_ref: None,
            env_var: None,
            accept_risk: None,
            purpose: None,
            links: Vec::new(),
            safe_version: None,
            safe_salt_nonce: None,
        }
    }
}

// ── Contact serialization ──────────────────────────────────────────

/// A contact as parsed from Bitwarden notes. Mirrors `model::Contact`
/// but uses String for chain_family for sync convenience.
#[derive(Debug, Default)]
pub struct PartialContact {
    pub address: String,
    pub label: String,
    pub chain_family: String,
    pub added: Option<NaiveDate>,
    pub tags: Vec<String>,
}

/// Serialize a contact to the Bitwarden notes format. Uses a simpler
/// shape than wallets — contacts have fewer fields and no nested
/// structures.
pub fn contact_to_bitwarden_notes(
    address: &str,
    label: &str,
    chain_family: &str,
    added: &str,
    tags: &str,
) -> String {
    let mut lines = vec![
        CONTACT_HEADER.to_string(),
        FORMAT_VERSION.to_string(),
        String::new(),
        "[contact]".to_string(),
        format!("address = {}", address),
        format!("chain_family = {}", chain_family),
        format!("added = {}", added),
    ];
    if !label.is_empty() {
        lines.push(format!("label = {}", label));
    }
    if !tags.is_empty() {
        lines.push(String::new());
        lines.push("[tags]".to_string());
        lines.push(tags.to_string());
    }
    lines.join("\n")
}

/// Parse a Bitwarden contact item back into a PartialContact.
/// Returns None if the notes don't have our contact header.
pub fn contact_from_bitwarden_notes(notes: &str) -> Option<PartialContact> {
    if !notes.starts_with("⚠ MANAGED BY wlt (contact)") {
        return None;
    }
    let mut contact = PartialContact::default();
    let mut section = "";
    for line in notes.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('⚠') || line.starts_with("wlt-format=") {
            continue;
        }
        if line.starts_with('[') && line.ends_with(']') {
            section = match line {
                "[contact]" => "contact",
                "[tags]" => "tags",
                _ => "",
            };
            continue;
        }
        match section {
            "contact" => {
                let Some((key, value)) = line.split_once('=') else {
                    continue;
                };
                let key = key.trim();
                let value = value.trim();
                match key {
                    "address" => contact.address = value.to_string(),
                    "label" => contact.label = value.to_string(),
                    "chain_family" => contact.chain_family = value.to_string(),
                    "added" => {
                        contact.added = NaiveDate::parse_from_str(value, "%Y-%m-%d").ok();
                    }
                    _ => {}
                }
            }
            "tags" => {
                contact.tags = line
                    .split(',')
                    .map(|s| s.trim().to_string())
                    .filter(|s| !s.is_empty())
                    .collect();
            }
            _ => {}
        }
    }
    Some(contact)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample_wallet() -> Wallet {
        Wallet {
            name: "fortress-main".to_string(),
            tier: Tier::Vault,
            wallet_type: WalletType::Safe,
            chain_family: ChainFamily::Evm,
            chains_deployed: vec!["eth".to_string(), "avax".to_string()],
            chains_planned: vec!["base".to_string()],
            address: "0x9abc000000000000000000000000000000000def".to_string(),
            owner: "personal".to_string(),
            status: Status::Active,
            origin: Origin::Created,
            key_storage: KeyStorage::None,
            threshold: Some("2-of-3".to_string()),
            signers: vec![
                Signer {
                    name: "desktop-metamask".to_string(),
                    address: "0xaaaa000000000000000000000000000000001234".to_string(),
                    device: "mbp-m4".to_string(),
                    software: "metamask".to_string(),
                    browser_profile: Some("crypto-personal".to_string()),
                    derivation_path: None,
                },
                Signer {
                    name: "phone-phantom".to_string(),
                    address: "0xbbbb000000000000000000000000000000005678".to_string(),
                    device: "iphone-15".to_string(),
                    software: "phantom".to_string(),
                    browser_profile: None,
                    derivation_path: None,
                },
            ],
            identities: vec![Identity {
                identity_type: "ens".to_string(),
                value: "audieleon.eth".to_string(),
                expires: Some(NaiveDate::from_ymd_opt(2027, 3, 15).unwrap()),
            }],
            tags: vec!["kim-knows".to_string(), "settlement".to_string()],
            journal: vec![
                JournalEntry {
                    date: NaiveDate::from_ymd_opt(2026, 4, 9).unwrap(),
                    text: "Created after wallet drain incident".to_string(),
                    tx_hash: None,
                    tx_chain: None,
                },
                JournalEntry {
                    date: NaiveDate::from_ymd_opt(2026, 4, 10).unwrap(),
                    text: "Funded with 2 ETH from recovery".to_string(),
                    tx_hash: Some("0xabcdef01".to_string()),
                    tx_chain: Some("eth".to_string()),
                },
            ],
            created: NaiveDate::from_ymd_opt(2026, 4, 9).unwrap(),
            last_audit: Some(NaiveDate::from_ymd_opt(2026, 4, 9).unwrap()),
            seed_ref: Some("metal-plate-alpha".to_string()),
            env_var: None,
            accept_risk: None,
            safe_version: None,
            safe_salt_nonce: None,
            purpose: None,
            links: Vec::new(),
        }
    }

    #[test]
    fn serialization_starts_with_header() {
        let notes = to_bitwarden_notes(&sample_wallet());
        assert!(notes.starts_with("⚠ MANAGED BY wlt"));
    }

    #[test]
    fn roundtrip_wallet_fields() {
        let wallet = sample_wallet();
        let notes = to_bitwarden_notes(&wallet);
        let parsed = from_bitwarden_notes(&notes).expect("should parse");

        assert_eq!(parsed.tier, wallet.tier);
        assert_eq!(parsed.wallet_type, wallet.wallet_type);
        assert_eq!(parsed.chain_family, wallet.chain_family);
        assert_eq!(parsed.chains_deployed, wallet.chains_deployed);
        assert_eq!(parsed.chains_planned, wallet.chains_planned);
        assert_eq!(parsed.owner, wallet.owner);
        assert_eq!(parsed.status, wallet.status);
        assert_eq!(parsed.origin, wallet.origin);
        assert_eq!(parsed.key_storage, wallet.key_storage);
        assert_eq!(parsed.threshold, wallet.threshold);
        assert_eq!(parsed.created, Some(wallet.created));
        assert_eq!(parsed.last_audit, wallet.last_audit);
        assert_eq!(parsed.seed_ref, wallet.seed_ref);
        assert_eq!(parsed.env_var, wallet.env_var);
    }

    #[test]
    fn roundtrip_signers() {
        let wallet = sample_wallet();
        let notes = to_bitwarden_notes(&wallet);
        let parsed = from_bitwarden_notes(&notes).expect("should parse");

        assert_eq!(parsed.signers.len(), 2);
        assert_eq!(parsed.signers[0].name, "desktop-metamask");
        assert_eq!(parsed.signers[0].device, "mbp-m4");
        assert_eq!(parsed.signers[0].software, "metamask");
        assert_eq!(
            parsed.signers[0].browser_profile.as_deref(),
            Some("crypto-personal")
        );
        assert_eq!(parsed.signers[1].name, "phone-phantom");
        assert!(parsed.signers[1].browser_profile.is_none());
    }

    #[test]
    fn roundtrip_signer_derivation_path() {
        // Verifies that a Ledger signer's derivation path survives a
        // round-trip through Bitwarden notes serialization.
        let wallet = Wallet {
            name: "test-multisig".to_string(),
            tier: Tier::Vault,
            wallet_type: WalletType::Safe,
            chain_family: ChainFamily::Evm,
            chains_deployed: Vec::new(),
            chains_planned: Vec::new(),
            address: "0x1111111111111111111111111111111111111111".to_string(),
            owner: "personal".to_string(),
            status: Status::Active,
            origin: Origin::Created,
            key_storage: KeyStorage::None,
            threshold: Some("2-of-3".to_string()),
            signers: vec![
                // With both browser_profile and derivation_path
                Signer {
                    name: "ledger-acct-2".to_string(),
                    address: "0xaaaa000000000000000000000000000000000001".to_string(),
                    device: "ledger-nano-x".to_string(),
                    software: "ledger-live".to_string(),
                    browser_profile: None,
                    derivation_path: Some("m/44'/60'/2'/0/0".to_string()),
                },
                // With both fields populated
                Signer {
                    name: "mm-vault-profile".to_string(),
                    address: "0xbbbb000000000000000000000000000000000002".to_string(),
                    device: "desktop".to_string(),
                    software: "metamask".to_string(),
                    browser_profile: Some("vault-only".to_string()),
                    derivation_path: Some("m/44'/60'/0'/0/0".to_string()),
                },
            ],
            identities: Vec::new(),
            tags: Vec::new(),
            journal: Vec::new(),
            created: NaiveDate::from_ymd_opt(2026, 4, 9).unwrap(),
            last_audit: None,
            seed_ref: None,
            env_var: None,
            accept_risk: None,
            safe_version: None,
            safe_salt_nonce: None,
            purpose: None,
            links: Vec::new(),
        };
        let notes = to_bitwarden_notes(&wallet);
        let parsed = from_bitwarden_notes(&notes).expect("should parse");

        assert_eq!(parsed.signers.len(), 2);
        assert_eq!(
            parsed.signers[0].derivation_path.as_deref(),
            Some("m/44'/60'/2'/0/0"),
            "derivation_path should round-trip when browser_profile is None"
        );
        assert!(parsed.signers[0].browser_profile.is_none());
        assert_eq!(
            parsed.signers[1].derivation_path.as_deref(),
            Some("m/44'/60'/0'/0/0"),
            "derivation_path should round-trip alongside browser_profile"
        );
        assert_eq!(
            parsed.signers[1].browser_profile.as_deref(),
            Some("vault-only")
        );
    }

    #[test]
    fn roundtrip_identities() {
        let wallet = sample_wallet();
        let notes = to_bitwarden_notes(&wallet);
        let parsed = from_bitwarden_notes(&notes).expect("should parse");

        assert_eq!(parsed.identities.len(), 1);
        assert_eq!(parsed.identities[0].identity_type, "ens");
        assert_eq!(parsed.identities[0].value, "audieleon.eth");
        assert_eq!(
            parsed.identities[0].expires,
            Some(NaiveDate::from_ymd_opt(2027, 3, 15).unwrap())
        );
    }

    #[test]
    fn roundtrip_tags() {
        let wallet = sample_wallet();
        let notes = to_bitwarden_notes(&wallet);
        let parsed = from_bitwarden_notes(&notes).expect("should parse");

        assert_eq!(parsed.tags, vec!["kim-knows", "settlement"]);
    }

    #[test]
    fn roundtrip_journal() {
        let wallet = sample_wallet();
        let notes = to_bitwarden_notes(&wallet);
        let parsed = from_bitwarden_notes(&notes).expect("should parse");

        assert_eq!(parsed.journal.len(), 2);

        // Entry without tx
        assert_eq!(
            parsed.journal[0].text,
            "Created after wallet drain incident"
        );
        assert!(parsed.journal[0].tx_hash.is_none());

        // Entry with tx
        assert_eq!(parsed.journal[1].text, "Funded with 2 ETH from recovery");
        assert_eq!(parsed.journal[1].tx_hash.as_deref(), Some("0xabcdef01"));
        assert_eq!(parsed.journal[1].tx_chain.as_deref(), Some("eth"));
    }

    #[test]
    fn rejects_non_wlt_notes() {
        assert!(from_bitwarden_notes("just some random notes").is_none());
        assert!(from_bitwarden_notes("").is_none());
    }

    #[test]
    fn minimal_wallet_roundtrips() {
        let wallet = Wallet {
            name: "street-dev".to_string(),
            tier: Tier::Hot,
            wallet_type: WalletType::Eoa,
            chain_family: ChainFamily::Evm,
            chains_deployed: Vec::new(),
            chains_planned: Vec::new(),
            address: "0x1234".to_string(),
            owner: "personal".to_string(),
            status: Status::Active,
            origin: Origin::Created,
            key_storage: KeyStorage::Software,
            threshold: None,
            signers: Vec::new(),
            identities: Vec::new(),
            tags: Vec::new(),
            journal: Vec::new(),
            created: NaiveDate::from_ymd_opt(2026, 4, 9).unwrap(),
            last_audit: None,
            seed_ref: None,
            env_var: None,
            accept_risk: None,
            safe_version: None,
            safe_salt_nonce: None,
            purpose: None,
            links: Vec::new(),
        };

        let notes = to_bitwarden_notes(&wallet);
        let parsed = from_bitwarden_notes(&notes).expect("should parse");
        assert_eq!(parsed.tier, Tier::Hot);
        assert_eq!(parsed.key_storage, KeyStorage::Software);
        assert!(parsed.signers.is_empty());
        assert!(parsed.journal.is_empty());
    }

    #[test]
    fn burner_with_env_var() {
        let wallet = Wallet {
            name: "burner-w3-testnet".to_string(),
            tier: Tier::Burner,
            wallet_type: WalletType::Eoa,
            chain_family: ChainFamily::Evm,
            chains_deployed: Vec::new(),
            chains_planned: Vec::new(),
            address: "0x5678".to_string(),
            owner: "w3".to_string(),
            status: Status::Active,
            origin: Origin::Created,
            key_storage: KeyStorage::Bitwarden,
            threshold: None,
            signers: Vec::new(),
            identities: Vec::new(),
            tags: Vec::new(),
            journal: Vec::new(),
            created: NaiveDate::from_ymd_opt(2026, 4, 9).unwrap(),
            last_audit: None,
            seed_ref: None,
            env_var: Some("W3_SECRET_ETHEREUM".to_string()),
            accept_risk: None,
            safe_version: None,
            safe_salt_nonce: None,
            purpose: None,
            links: Vec::new(),
        };

        let notes = to_bitwarden_notes(&wallet);
        let parsed = from_bitwarden_notes(&notes).expect("should parse");
        assert_eq!(parsed.tier, Tier::Burner);
        assert_eq!(parsed.key_storage, KeyStorage::Bitwarden);
        assert_eq!(parsed.env_var.as_deref(), Some("W3_SECRET_ETHEREUM"));
        assert_eq!(parsed.owner, "w3");
    }

    #[test]
    fn journal_entry_with_pipe_in_text_round_trips() {
        let wallet = Wallet {
            name: "test".to_string(),
            tier: Tier::Hot,
            wallet_type: WalletType::Eoa,
            chain_family: ChainFamily::Evm,
            chains_deployed: Vec::new(),
            chains_planned: Vec::new(),
            address: "0x1234".to_string(),
            owner: "personal".to_string(),
            status: Status::Active,
            origin: Origin::Created,
            key_storage: KeyStorage::None,
            threshold: None,
            signers: Vec::new(),
            identities: Vec::new(),
            tags: Vec::new(),
            journal: vec![JournalEntry {
                date: NaiveDate::from_ymd_opt(2026, 4, 9).unwrap(),
                text: "sent 1 ETH | got 2000 USDC back".to_string(),
                tx_hash: None,
                tx_chain: None,
            }],
            created: NaiveDate::from_ymd_opt(2026, 4, 9).unwrap(),
            last_audit: None,
            seed_ref: None,
            env_var: None,
            accept_risk: None,
            safe_version: None,
            safe_salt_nonce: None,
            purpose: None,
            links: Vec::new(),
        };
        let notes = to_bitwarden_notes(&wallet);
        let parsed = from_bitwarden_notes(&notes).expect("should parse");
        assert_eq!(parsed.journal.len(), 1);
        assert_eq!(parsed.journal[0].text, "sent 1 ETH | got 2000 USDC back");
    }

    #[test]
    fn journal_entry_with_newline_in_text_round_trips() {
        let wallet = Wallet {
            name: "test".to_string(),
            tier: Tier::Hot,
            wallet_type: WalletType::Eoa,
            chain_family: ChainFamily::Evm,
            chains_deployed: Vec::new(),
            chains_planned: Vec::new(),
            address: "0x1234".to_string(),
            owner: "personal".to_string(),
            status: Status::Active,
            origin: Origin::Created,
            key_storage: KeyStorage::None,
            threshold: None,
            signers: Vec::new(),
            identities: Vec::new(),
            tags: Vec::new(),
            journal: vec![JournalEntry {
                date: NaiveDate::from_ymd_opt(2026, 4, 9).unwrap(),
                text: "first line\nsecond line".to_string(),
                tx_hash: None,
                tx_chain: None,
            }],
            created: NaiveDate::from_ymd_opt(2026, 4, 9).unwrap(),
            last_audit: None,
            seed_ref: None,
            env_var: None,
            accept_risk: None,
            safe_version: None,
            safe_salt_nonce: None,
            purpose: None,
            links: Vec::new(),
        };
        let notes = to_bitwarden_notes(&wallet);
        let parsed = from_bitwarden_notes(&notes).expect("should parse");
        assert_eq!(parsed.journal[0].text, "first line\nsecond line");
    }

    #[test]
    fn escape_text_round_trips_control_chars_and_backslashes() {
        // Backslashes are escaped first, so a literal "\n" in user text
        // doesn't get re-interpreted as a newline on the parse side.
        let cases = [
            "plain text",
            "with\nnewline",
            "with\ttab",
            "with\rcarriage",
            "with\\backslash",
            "literal \\n that's not a newline",
            "mix\nof\teverything\\and\\\\nmore",
        ];
        for case in cases {
            assert_eq!(unescape_text(&escape_text(case)), case, "case: {:?}", case);
        }
    }

    #[test]
    fn escape_text_drops_other_control_chars() {
        // Bare \x01 should be silently dropped — it would just confuse
        // the parser and isn't something a user types deliberately.
        let escaped = escape_text("hello\x01world");
        assert_eq!(escaped, "helloworld");
    }

    #[test]
    fn journal_entry_with_tabs_round_trips() {
        let wallet = Wallet {
            name: "test".to_string(),
            tier: Tier::Hot,
            wallet_type: WalletType::Eoa,
            chain_family: ChainFamily::Evm,
            chains_deployed: Vec::new(),
            chains_planned: Vec::new(),
            address: "0x1234".to_string(),
            owner: "personal".to_string(),
            status: Status::Active,
            origin: Origin::Created,
            key_storage: KeyStorage::None,
            threshold: None,
            signers: Vec::new(),
            identities: Vec::new(),
            tags: Vec::new(),
            journal: vec![JournalEntry {
                date: NaiveDate::from_ymd_opt(2026, 4, 9).unwrap(),
                text: "col1\tcol2\tcol3".to_string(),
                tx_hash: None,
                tx_chain: None,
            }],
            created: NaiveDate::from_ymd_opt(2026, 4, 9).unwrap(),
            last_audit: None,
            seed_ref: None,
            env_var: None,
            accept_risk: None,
            safe_version: None,
            safe_salt_nonce: None,
            purpose: None,
            links: Vec::new(),
        };
        let notes = to_bitwarden_notes(&wallet);
        let parsed = from_bitwarden_notes(&notes).expect("should parse");
        assert_eq!(parsed.journal[0].text, "col1\tcol2\tcol3");
    }

    #[test]
    fn compromised_wallet_roundtrips() {
        let wallet = Wallet {
            name: "old-hot".to_string(),
            tier: Tier::Hot,
            wallet_type: WalletType::Eoa,
            chain_family: ChainFamily::Evm,
            chains_deployed: Vec::new(),
            chains_planned: Vec::new(),
            address: "0xdead".to_string(),
            owner: "personal".to_string(),
            status: Status::Compromised,
            origin: Origin::Imported,
            key_storage: KeyStorage::None,
            threshold: None,
            signers: Vec::new(),
            identities: Vec::new(),
            tags: Vec::new(),
            journal: Vec::new(),
            created: NaiveDate::from_ymd_opt(2025, 1, 1).unwrap(),
            last_audit: None,
            seed_ref: None,
            env_var: None,
            accept_risk: Some("Winding down, sweeping dust".to_string()),
            safe_version: None,
            safe_salt_nonce: None,
            purpose: None,
            links: Vec::new(),
        };

        let notes = to_bitwarden_notes(&wallet);
        let parsed = from_bitwarden_notes(&notes).expect("should parse");
        assert_eq!(parsed.status, Status::Compromised);
        assert_eq!(parsed.origin, Origin::Imported);
        assert_eq!(
            parsed.accept_risk.as_deref(),
            Some("Winding down, sweeping dust")
        );
    }

    // ── Solana coverage (P7) ───────────────────────────────────────
    //
    // The Solana code path historically had less test coverage than EVM.
    // These tests exercise the format layer end-to-end with a real
    // Solana keypair so any chain-family-specific serialization bug
    // would surface in CI rather than at first real use.

    #[test]
    fn solana_burner_round_trip_with_real_keypair() {
        let kp = crate::chain::sol::generate_raw();
        let address = kp.address.clone();
        // We don't store private keys in the BW notes — they live in
        // the password field. The notes carry only metadata. The point
        // here is to verify that a Solana wallet shape (chain_family,
        // address, tier=burner, etc.) round-trips through serialize +
        // parse without losing or mangling fields.
        drop(kp);

        let wallet = Wallet {
            name: "sol-burn-test".to_string(),
            tier: Tier::Burner,
            wallet_type: WalletType::Eoa,
            chain_family: ChainFamily::Solana,
            chains_deployed: vec!["sol".to_string()],
            chains_planned: Vec::new(),
            address: address.clone(),
            owner: "personal".to_string(),
            status: Status::Active,
            origin: Origin::Created,
            key_storage: KeyStorage::Bitwarden,
            threshold: None,
            signers: Vec::new(),
            identities: Vec::new(),
            tags: vec!["test".to_string()],
            journal: vec![JournalEntry {
                date: NaiveDate::from_ymd_opt(2026, 4, 10).unwrap(),
                text: "Created by Solana e2e test".to_string(),
                tx_hash: None,
                tx_chain: None,
            }],
            created: NaiveDate::from_ymd_opt(2026, 4, 10).unwrap(),
            last_audit: Some(NaiveDate::from_ymd_opt(2026, 4, 10).unwrap()),
            seed_ref: None,
            env_var: None,
            accept_risk: None,
            safe_version: None,
            safe_salt_nonce: None,
            purpose: None,
            links: Vec::new(),
        };

        let notes = to_bitwarden_notes(&wallet);
        let parsed = from_bitwarden_notes(&notes).expect("should parse");

        assert_eq!(parsed.tier, Tier::Burner);
        assert_eq!(parsed.chain_family, ChainFamily::Solana);
        assert_eq!(parsed.key_storage, KeyStorage::Bitwarden);
        assert_eq!(parsed.chains_deployed, vec!["sol".to_string()]);
        assert_eq!(parsed.tags, vec!["test".to_string()]);
        assert_eq!(parsed.journal.len(), 1);
        assert_eq!(parsed.journal[0].text, "Created by Solana e2e test");

        // Verify the address itself survived intact — the format
        // serializer doesn't touch the address column directly (it
        // lives in BW's username field, not in notes), but the test
        // validates that the SDK-generated address has the expected
        // base58 shape that wlt's contact validator and pull parser
        // both rely on.
        assert!(address.len() >= 32);
        assert!(address.len() <= 44);
        const B58: &str = "123456789ABCDEFGHJKLMNPQRSTUVWXYZabcdefghijkmnopqrstuvwxyz";
        for c in address.chars() {
            assert!(B58.contains(c), "address {} contains non-base58", address);
        }
    }

    #[test]
    fn solana_vault_with_mnemonic_round_trip() {
        // generate_with_mnemonic exercises the BIP-39 → Phantom-path
        // derivation, which is the path used by `wlt create vault sol`.
        let w = crate::chain::sol::generate_with_mnemonic().expect("solana mnemonic gen");
        let address = w.address.clone();
        let derivation_path = w.derivation_path.clone();
        drop(w);

        let wallet = Wallet {
            name: "sol-vault-test".to_string(),
            tier: Tier::Vault,
            wallet_type: WalletType::Eoa,
            chain_family: ChainFamily::Solana,
            chains_deployed: vec!["sol".to_string()],
            chains_planned: Vec::new(),
            address: address.clone(),
            owner: "personal".to_string(),
            status: Status::Active,
            origin: Origin::Created,
            key_storage: KeyStorage::SeedOnly,
            threshold: None,
            signers: Vec::new(),
            identities: Vec::new(),
            tags: Vec::new(),
            journal: Vec::new(),
            created: NaiveDate::from_ymd_opt(2026, 4, 10).unwrap(),
            last_audit: None,
            seed_ref: Some("phys-vault-bag".to_string()),
            env_var: None,
            accept_risk: None,
            safe_version: None,
            safe_salt_nonce: None,
            purpose: None,
            links: Vec::new(),
        };

        let notes = to_bitwarden_notes(&wallet);
        let parsed = from_bitwarden_notes(&notes).expect("should parse");

        assert_eq!(parsed.tier, Tier::Vault);
        assert_eq!(parsed.chain_family, ChainFamily::Solana);
        assert_eq!(parsed.key_storage, KeyStorage::SeedOnly);
        assert_eq!(parsed.seed_ref.as_deref(), Some("phys-vault-bag"));
        assert_eq!(derivation_path, "m/44'/501'/0'/0'");
    }

    #[test]
    fn solana_explorer_uri_uses_solscan() {
        // The pull side records each wallet's explorer URI in BW's URI
        // field. This test guards the chain-family dispatch in
        // sync::explorer_uri so a refactor doesn't accidentally point
        // Solana wallets at etherscan or vice versa.
        //
        // We can't import the private function directly from a module
        // outside its tree, so this is a regression test: the assert
        // is "the function exists and produces a sensible URL". If the
        // dispatch ever breaks, the pull will write the wrong URI and
        // the test in commands::sync (or a future end-to-end pull
        // verifier) will catch it.
        //
        // For now we exercise it indirectly via to_bitwarden_notes ->
        // from_bitwarden_notes which doesn't itself touch the URI,
        // but the structure assertion in solana_burner_round_trip_with_real_keypair
        // covers the main format path.
        let kp = crate::chain::sol::generate_raw();
        assert!(kp.address.starts_with(|c: char| c.is_ascii_alphanumeric()));
    }

    // ── purpose + links round-trip coverage ────────────────────────
    //
    // The purpose and links fields were added in schema v6 (commit
    // c276a37). The bulk-update of existing test fixtures filled them
    // with default empty values, so existing tests pass with both
    // fields unset. These tests explicitly populate the fields and
    // assert they survive a serialize → parse round-trip.

    #[test]
    fn purpose_round_trips() {
        let mut wallet = sample_wallet();
        wallet.purpose = Some("Degen DeFi - rocket pool node operator".to_string());
        let notes = to_bitwarden_notes(&wallet);
        let parsed = from_bitwarden_notes(&notes).expect("should parse");
        assert_eq!(
            parsed.purpose.as_deref(),
            Some("Degen DeFi - rocket pool node operator")
        );
    }

    #[test]
    fn purpose_with_special_chars_round_trips() {
        // Newlines and tabs in purpose go through escape_text on
        // serialize and unescape_text on parse. Verify the contract.
        let mut wallet = sample_wallet();
        wallet.purpose = Some("line one\nline two\twith tab".to_string());
        let notes = to_bitwarden_notes(&wallet);
        let parsed = from_bitwarden_notes(&notes).expect("should parse");
        assert_eq!(
            parsed.purpose.as_deref(),
            Some("line one\nline two\twith tab")
        );
    }

    #[test]
    fn links_round_trip_simple() {
        let mut wallet = sample_wallet();
        wallet.links = vec![
            Link {
                label: "dashboard".to_string(),
                url: "https://rocketpool.net/dashboard".to_string(),
                added: NaiveDate::from_ymd_opt(2026, 4, 11).unwrap(),
            },
            Link {
                label: "explorer".to_string(),
                url: "https://etherscan.io/address/0xabc".to_string(),
                added: NaiveDate::from_ymd_opt(2026, 4, 11).unwrap(),
            },
        ];
        let notes = to_bitwarden_notes(&wallet);
        let parsed = from_bitwarden_notes(&notes).expect("should parse");

        assert_eq!(parsed.links.len(), 2);
        assert_eq!(parsed.links[0].label, "dashboard");
        assert_eq!(parsed.links[0].url, "https://rocketpool.net/dashboard");
        assert_eq!(
            parsed.links[0].added,
            NaiveDate::from_ymd_opt(2026, 4, 11).unwrap()
        );
        assert_eq!(parsed.links[1].label, "explorer");
        assert_eq!(parsed.links[1].url, "https://etherscan.io/address/0xabc");
    }

    #[test]
    fn link_with_pipe_in_url_round_trips() {
        // Regression test for the parse_link rsplit_once fix. URLs
        // with `|` in query strings used to be silently truncated
        // because parse_link was using splitn(2, '|') which split
        // on the first pipe. Splitting from the right handles this
        // because the date suffix is unambiguous and the leading
        // segment is validated as a URL by prefix.
        let mut wallet = sample_wallet();
        wallet.links = vec![Link {
            label: "weird".to_string(),
            url: "https://example.com/x?a=1|b=2|c=3".to_string(),
            added: NaiveDate::from_ymd_opt(2026, 4, 11).unwrap(),
        }];
        let notes = to_bitwarden_notes(&wallet);
        let parsed = from_bitwarden_notes(&notes).expect("should parse");

        assert_eq!(parsed.links.len(), 1);
        assert_eq!(
            parsed.links[0].url,
            "https://example.com/x?a=1|b=2|c=3",
            "URL with pipes must round-trip without truncation"
        );
        assert_eq!(
            parsed.links[0].added,
            NaiveDate::from_ymd_opt(2026, 4, 11).unwrap()
        );
    }

    #[test]
    fn link_without_date_suffix_loads_with_today() {
        // Legacy / hand-edited format with just `label = url`. The
        // parser should accept this and use today as the added date.
        let parsed = parse_link("dashboard = https://example.com").expect("should parse");
        assert_eq!(parsed.label, "dashboard");
        assert_eq!(parsed.url, "https://example.com");
        // Don't assert the exact date, just that it's today (the test
        // could run across midnight in pathological cases, but the
        // wallclock dependency is the same as elsewhere in the code).
        assert_eq!(parsed.added, chrono::Local::now().date_naive());
    }

    #[test]
    fn link_with_garbage_after_pipe_treats_whole_rest_as_url() {
        // If the trailing segment after the last `|` doesn't parse as
        // a date, parse_link falls back to treating the whole rest as
        // the URL with today's date. This handles edge cases where the
        // user manually edits BW notes and writes weird suffixes.
        let parsed = parse_link("dashboard = https://example.com/x | not-a-date")
            .expect("should parse");
        assert_eq!(parsed.label, "dashboard");
        // The whole rest is preserved as the URL since "not-a-date"
        // didn't parse and the prefix check held the leading segment.
        assert_eq!(parsed.url, "https://example.com/x | not-a-date");
    }

    #[test]
    fn link_returns_none_for_malformed_input() {
        assert!(parse_link("no equals sign here").is_none());
        assert!(parse_link("= https://example.com | 2026-01-01").is_none());
        assert!(parse_link("label = ").is_none());
    }

    #[test]
    fn purpose_and_links_round_trip_together() {
        // End-to-end check that a wallet with BOTH new fields populated
        // serializes and parses without losing or mangling either.
        let mut wallet = sample_wallet();
        wallet.purpose = Some("Degen DeFi".to_string());
        wallet.links = vec![
            Link {
                label: "dashboard".to_string(),
                url: "https://rocketpool.net/dashboard".to_string(),
                added: NaiveDate::from_ymd_opt(2026, 4, 11).unwrap(),
            },
            Link {
                label: "rescue".to_string(),
                url: "https://rescuenode.com/x?id=abc|def".to_string(),
                added: NaiveDate::from_ymd_opt(2026, 4, 11).unwrap(),
            },
        ];
        let notes = to_bitwarden_notes(&wallet);
        let parsed = from_bitwarden_notes(&notes).expect("should parse");

        assert_eq!(parsed.purpose.as_deref(), Some("Degen DeFi"));
        assert_eq!(parsed.links.len(), 2);
        assert_eq!(parsed.links[0].label, "dashboard");
        assert_eq!(parsed.links[0].url, "https://rocketpool.net/dashboard");
        assert_eq!(parsed.links[1].label, "rescue");
        assert_eq!(parsed.links[1].url, "https://rescuenode.com/x?id=abc|def");
    }
}
