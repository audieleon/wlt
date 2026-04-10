//! `wlt sync` — bridge between local SQLite and Bitwarden.
//!
//! Bitwarden is the durable source of truth. SQLite is a local cache
//! that exists for query performance and offline browsing.
//!
//! Modes:
//! - `wlt sync` (default) — push local changes to Bitwarden.
//! - `wlt sync --push`     — same as default.
//! - `wlt sync --pull`     — wipe local DB and rebuild from Bitwarden.

use std::collections::HashMap;

use chrono::{Local, NaiveDate};
use colored::Colorize;
use rusqlite::Connection;

use crate::format::{self, PartialWallet};
use crate::model::*;
use crate::store::{bitwarden as bw, local};

pub fn run(pull: bool, push: bool, delete: bool) -> Result<(), String> {
    // Default to push if neither flag set
    let push = push || !pull;

    // Take an exclusive sync lock so two `wlt sync` invocations can't
    // race to create duplicate Bitwarden items. The lock file is in the
    // data dir and is removed on Drop.
    let _lock = SyncLock::acquire()?;

    // Need an active session
    let session = std::env::var("BW_SESSION")
        .map_err(|_| "BW_SESSION not set. Run: export BW_SESSION=$(bw unlock --raw)".to_string())?;
    if session.is_empty() {
        return Err("BW_SESSION is empty. Run: export BW_SESSION=$(bw unlock --raw)".to_string());
    }

    // Confirm session is actually unlocked
    if bw::get_status() != bw::BwStatus::Unlocked {
        return Err("Bitwarden vault is locked. Run: export BW_SESSION=$(bw unlock --raw)".to_string());
    }

    // Pull first if requested (so push doesn't overwrite remote with stale local)
    if pull {
        pull_from_bitwarden(&session)?;
    }

    if push {
        push_to_bitwarden(&session)?;

        // Delete propagation runs AFTER push so the push side has already
        // recorded any new bw_item_ids in the local DB. Otherwise we might
        // mistakenly think a freshly-pushed wallet is "missing locally".
        if delete {
            delete_orphaned_bitwarden_items(&session)?;
        }
    }

    Ok(())
}

// ── Push ────────────────────────────────────────────────────────────

fn push_to_bitwarden(session: &str) -> Result<(), String> {
    println!("{}", "Push: local → Bitwarden".bold());
    println!();

    let conn = local::init_db().map_err(|e| format!("Database error: {}", e))?;
    let wallets = load_all_wallets(&conn)?;

    if wallets.is_empty() {
        println!("No wallets to push.");
        return Ok(());
    }

    // Cache folder lookups so we don't hit `bw list folders` per wallet
    let mut folder_cache: HashMap<String, String> = HashMap::new();
    let mut existing_folders = bw::list_folders(session, "Wallets/").unwrap_or_default();
    for f in existing_folders.drain(..) {
        folder_cache.insert(f.name.clone(), f.id);
    }

    let mut created = 0;
    let mut updated = 0;

    for wallet in &wallets {
        let folder_name = format!("Wallets/{}", capitalize(&wallet.owner));

        // Get or create folder
        let folder_id = if let Some(id) = folder_cache.get(&folder_name) {
            id.clone()
        } else {
            print!("  Creating folder {}... ", folder_name.cyan());
            let id = bw::create_folder(session, &folder_name)?;
            println!("{}", "OK".green());
            folder_cache.insert(folder_name.clone(), id.clone());
            id
        };

        // Build the BwItem
        let item = build_bw_item(wallet, &folder_id);

        // Check existing item id
        let existing_id: Option<String> = conn
            .query_row(
                "SELECT bw_item_id FROM wallets WHERE name = ?1",
                [&wallet.name],
                |row| row.get(0),
            )
            .ok()
            .flatten();

        match existing_id {
            Some(id) if !id.is_empty() => {
                bw::update_item(session, &id, &item)?;
                println!("  {} {}", "↻".yellow(), wallet.name);
                updated += 1;
            }
            _ => {
                let new_id = bw::create_item(session, &item)?;
                conn.execute(
                    "UPDATE wallets SET bw_item_id = ?1, bw_folder_id = ?2 WHERE name = ?3",
                    rusqlite::params![new_id, folder_id, wallet.name],
                )
                .map_err(|e| format!("Failed to record bw_item_id: {}", e))?;
                println!("  {} {}", "+".green(), wallet.name);
                created += 1;
            }
        }
    }

    // Trigger remote sync so changes are immediately visible across devices
    bw::sync_vault(session)?;

    println!();
    println!(
        "{} {} pushed ({} new, {} updated)",
        "✓".green().bold(),
        wallets.len(),
        created,
        updated
    );

    Ok(())
}

fn build_bw_item(wallet: &Wallet, folder_id: &str) -> bw::BwItem {
    let notes = format::to_bitwarden_notes(wallet);

    let uri = explorer_uri(&wallet.chain_family, &wallet.address);

    bw::BwItem {
        id: None,
        item_type: 1, // login
        name: wallet.name.clone(),
        folder_id: Some(folder_id.to_string()),
        organization_id: None,
        collection_ids: None,
        notes: Some(notes),
        login: Some(bw::BwLogin {
            username: Some(wallet.address.clone()),
            password: None, // private keys are never written by sync; key import handles them
            uris: uri.map(|u| vec![bw::BwUri { uri: u }]),
        }),
        reprompt: 0,
        favorite: false,
    }
}

fn explorer_uri(chain: &ChainFamily, address: &str) -> Option<String> {
    match chain {
        ChainFamily::Evm => Some(format!("https://etherscan.io/address/{}", address)),
        ChainFamily::Solana => Some(format!("https://solscan.io/account/{}", address)),
        ChainFamily::Bitcoin => Some(format!("https://mempool.space/address/{}", address)),
    }
}

// ── Delete propagation ──────────────────────────────────────────────

fn delete_orphaned_bitwarden_items(session: &str) -> Result<(), String> {
    use std::io::{self, Write};

    println!();
    println!("{}", "Delete propagation: Bitwarden → trash".bold());
    println!();

    let conn = local::init_db().map_err(|e| format!("Database error: {}", e))?;

    // Build the set of names that exist locally
    let mut stmt = conn
        .prepare("SELECT name FROM wallets")
        .map_err(|e| format!("Query error: {}", e))?;
    let local_names: std::collections::HashSet<String> = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|e| format!("Query error: {}", e))?
        .filter_map(|r| r.ok())
        .collect();

    // Walk every Wallets/* folder and find orphaned wlt items
    let folders = bw::list_folders(session, "Wallets/").unwrap_or_default();
    let mut orphans: Vec<(String, String, String)> = Vec::new(); // (folder, item_name, item_id)

    for folder in &folders {
        // Skip Wallets/Contacts — those aren't wallets
        if folder.name == "Wallets/Contacts" {
            continue;
        }
        let items = match bw::list_items(session, &folder.id) {
            Ok(v) => v,
            Err(_) => continue,
        };
        for item in items {
            // Only consider items that look like wlt-managed (have our header)
            let is_wlt = item
                .notes
                .as_deref()
                .map(|n| n.starts_with("⚠ MANAGED BY wlt"))
                .unwrap_or(false);
            if !is_wlt {
                continue;
            }
            if local_names.contains(&item.name) {
                continue;
            }
            if let Some(id) = item.id {
                orphans.push((folder.name.clone(), item.name, id));
            }
        }
    }

    if orphans.is_empty() {
        println!("  No orphaned wlt items in Bitwarden.");
        return Ok(());
    }

    println!("  Found {} orphaned item{}:", orphans.len(), if orphans.len() == 1 { "" } else { "s" });
    for (folder, name, _) in &orphans {
        println!("    {} {} {}", "✗".red(), folder.dimmed(), name.cyan());
    }
    println!();
    println!(
        "{}",
        "These items will be moved to Bitwarden's trash (recoverable for ~30 days)."
            .yellow()
    );
    print!("Proceed? Type the number {} to confirm: ", orphans.len().to_string().bold());
    io::stdout().flush().ok();

    let mut input = String::new();
    io::stdin()
        .read_line(&mut input)
        .map_err(|e| format!("Failed to read input: {}", e))?;
    if input.trim() != orphans.len().to_string() {
        println!("Cancelled.");
        return Ok(());
    }

    println!();
    let mut deleted = 0;
    for (_, name, id) in &orphans {
        match bw::delete_item(session, id) {
            Ok(()) => {
                println!("  {} {} moved to trash", "✓".green(), name);
                deleted += 1;
            }
            Err(e) => {
                println!("  {} {} {}", "✗".red(), name, e.dimmed());
            }
        }
    }

    bw::sync_vault(session).ok();

    println!();
    println!(
        "{} {} item{} deleted",
        "✓".green().bold(),
        deleted,
        if deleted == 1 { "" } else { "s" }
    );
    Ok(())
}

// ── Pull ────────────────────────────────────────────────────────────

fn pull_from_bitwarden(session: &str) -> Result<(), String> {
    println!("{}", "Pull: Bitwarden → local".bold());
    println!();

    // Make sure our local cache reflects the server first
    bw::sync_vault(session)?;

    let folders = bw::list_folders(session, "Wallets/").unwrap_or_default();
    if folders.is_empty() {
        println!("No Wallets/* folders found in Bitwarden.");
        return Ok(());
    }

    let conn = local::init_db().map_err(|e| format!("Database error: {}", e))?;

    // Wipe existing wallet data — Bitwarden is authoritative on pull
    conn.execute_batch(
        "DELETE FROM journal;
         DELETE FROM identities;
         DELETE FROM signers;
         DELETE FROM wallets;",
    )
    .map_err(|e| format!("Failed to clear local cache: {}", e))?;

    let mut total = 0;
    let mut skipped = 0;

    for folder in &folders {
        // Folder name like "Wallets/Personal" → owner "personal"
        let owner = folder
            .name
            .strip_prefix("Wallets/")
            .map(|s| s.to_lowercase())
            .unwrap_or_else(|| "personal".to_string());

        // Skip Wallets/Contacts — those are not wallets
        if owner == "contacts" {
            continue;
        }

        let items = bw::list_items(session, &folder.id)?;

        for item in &items {
            let Some(notes) = item.notes.as_deref() else {
                skipped += 1;
                continue;
            };

            let Some(parsed) = format::from_bitwarden_notes(notes) else {
                skipped += 1;
                continue;
            };

            let address = item
                .login
                .as_ref()
                .and_then(|l| l.username.clone())
                .unwrap_or_default();

            insert_wallet(&conn, &item.name, &address, item.id.as_deref(), &folder.id, &parsed)?;
            println!("  {} {}", "↓".cyan(), item.name);
            total += 1;
        }
    }

    println!();
    println!(
        "{} {} wallets pulled ({} non-wlt items skipped)",
        "✓".green().bold(),
        total,
        skipped
    );

    Ok(())
}

fn insert_wallet(
    conn: &Connection,
    name: &str,
    address: &str,
    bw_item_id: Option<&str>,
    bw_folder_id: &str,
    p: &PartialWallet,
) -> Result<(), String> {
    let now = Local::now().to_rfc3339();
    let owner = p.owner.clone();
    let created = p
        .created
        .unwrap_or_else(|| Local::now().date_naive())
        .to_string();

    conn.execute(
        "INSERT INTO wallets (
            name, tier, wallet_type, chain_family, chains_deployed, chains_planned,
            address, owner, status, origin, key_storage, threshold,
            created, last_audit, seed_ref, env_var, accept_risk, tags,
            bw_item_id, bw_folder_id, updated_at
        ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12,
            ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21
        )",
        rusqlite::params![
            name,
            tier_to_str(&p.tier),
            wallet_type_to_str(&p.wallet_type),
            chain_family_to_str(&p.chain_family),
            p.chains_deployed.join(","),
            p.chains_planned.join(","),
            address,
            owner,
            status_to_str(&p.status),
            origin_to_str(&p.origin),
            key_storage_to_str(&p.key_storage),
            p.threshold,
            created,
            p.last_audit.map(|d: NaiveDate| d.to_string()),
            p.seed_ref,
            p.env_var,
            p.accept_risk,
            p.tags.join(","),
            bw_item_id,
            bw_folder_id,
            now,
        ],
    )
    .map_err(|e| format!("Failed to insert wallet {}: {}", name, e))?;

    for s in &p.signers {
        conn.execute(
            "INSERT INTO signers (wallet_name, name, address, device, software, browser_profile, derivation_path)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![
                name,
                s.name,
                s.address,
                s.device,
                s.software,
                s.browser_profile,
                s.derivation_path,
            ],
        )
        .map_err(|e| format!("Failed to insert signer for {}: {}", name, e))?;
    }

    for id in &p.identities {
        conn.execute(
            "INSERT INTO identities (wallet_name, identity_type, value, expires)
             VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![
                name,
                id.identity_type,
                id.value,
                id.expires.map(|d| d.to_string()),
            ],
        )
        .map_err(|e| format!("Failed to insert identity for {}: {}", name, e))?;
    }

    for entry in &p.journal {
        conn.execute(
            "INSERT INTO journal (wallet_name, date, text, tx_hash, tx_chain)
             VALUES (?1, ?2, ?3, ?4, ?5)",
            rusqlite::params![
                name,
                entry.date.to_string(),
                entry.text,
                entry.tx_hash,
                entry.tx_chain,
            ],
        )
        .map_err(|e| format!("Failed to insert journal entry for {}: {}", name, e))?;
    }

    Ok(())
}

// ── Loaders ─────────────────────────────────────────────────────────

fn load_all_wallets(conn: &Connection) -> Result<Vec<Wallet>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT name, tier, wallet_type, chain_family, chains_deployed, chains_planned,
                    address, owner, status, origin, key_storage, threshold,
                    created, last_audit, seed_ref, env_var, accept_risk, tags
             FROM wallets ORDER BY name",
        )
        .map_err(|e| format!("Query error: {}", e))?;

    let names: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|e| format!("Query error: {}", e))?
        .filter_map(|r| r.ok())
        .collect();
    drop(stmt);

    let mut wallets = Vec::with_capacity(names.len());
    for n in &names {
        wallets.push(load_wallet(conn, n)?);
    }
    Ok(wallets)
}

fn load_wallet(conn: &Connection, name: &str) -> Result<Wallet, String> {
    let mut wallet = conn
        .query_row(
            "SELECT name, tier, wallet_type, chain_family, chains_deployed, chains_planned,
                    address, owner, status, origin, key_storage, threshold,
                    created, last_audit, seed_ref, env_var, accept_risk, tags
             FROM wallets WHERE name = ?1",
            [name],
            |row| {
                let chains_deployed: String = row.get(4)?;
                let chains_planned: String = row.get(5)?;
                let tags: String = row.get(17)?;
                let created_str: String = row.get(12)?;
                let last_audit_str: Option<String> = row.get(13)?;
                Ok(Wallet {
                    name: row.get(0)?,
                    tier: parse_tier(&row.get::<_, String>(1)?),
                    wallet_type: parse_wallet_type(&row.get::<_, String>(2)?),
                    chain_family: parse_chain_family(&row.get::<_, String>(3)?),
                    chains_deployed: split_csv(&chains_deployed),
                    chains_planned: split_csv(&chains_planned),
                    address: row.get(6)?,
                    owner: row.get(7)?,
                    status: parse_status(&row.get::<_, String>(8)?),
                    origin: parse_origin(&row.get::<_, String>(9)?),
                    key_storage: parse_key_storage(&row.get::<_, String>(10)?),
                    threshold: row.get(11)?,
                    signers: Vec::new(),
                    identities: Vec::new(),
                    tags: split_csv(&tags),
                    journal: Vec::new(),
                    created: NaiveDate::parse_from_str(&created_str, "%Y-%m-%d")
                        .unwrap_or_else(|_| Local::now().date_naive()),
                    last_audit: last_audit_str
                        .and_then(|s| NaiveDate::parse_from_str(&s, "%Y-%m-%d").ok()),
                    seed_ref: row.get(14)?,
                    env_var: row.get(15)?,
                    accept_risk: row.get(16)?,
                })
            },
        )
        .map_err(|e| format!("Failed to load wallet {}: {}", name, e))?;

    // Load signers
    let mut signer_stmt = conn
        .prepare(
            "SELECT name, address, device, software, browser_profile, derivation_path
             FROM signers WHERE wallet_name = ?1 ORDER BY name",
        )
        .map_err(|e| format!("Query error: {}", e))?;
    wallet.signers = signer_stmt
        .query_map([name], |row| {
            Ok(Signer {
                name: row.get(0)?,
                address: row.get(1)?,
                device: row.get(2)?,
                software: row.get(3)?,
                browser_profile: row.get(4)?,
                derivation_path: row.get(5)?,
            })
        })
        .map_err(|e| format!("Query error: {}", e))?
        .filter_map(|r| r.ok())
        .collect();

    // Load identities
    let mut id_stmt = conn
        .prepare(
            "SELECT identity_type, value, expires FROM identities WHERE wallet_name = ?1",
        )
        .map_err(|e| format!("Query error: {}", e))?;
    wallet.identities = id_stmt
        .query_map([name], |row| {
            let expires: Option<String> = row.get(2)?;
            Ok(Identity {
                identity_type: row.get(0)?,
                value: row.get(1)?,
                expires: expires.and_then(|s| NaiveDate::parse_from_str(&s, "%Y-%m-%d").ok()),
            })
        })
        .map_err(|e| format!("Query error: {}", e))?
        .filter_map(|r| r.ok())
        .collect();

    // Load journal
    let mut journal_stmt = conn
        .prepare(
            "SELECT date, text, tx_hash, tx_chain FROM journal
             WHERE wallet_name = ?1 ORDER BY date, id",
        )
        .map_err(|e| format!("Query error: {}", e))?;
    wallet.journal = journal_stmt
        .query_map([name], |row| {
            let date_str: String = row.get(0)?;
            Ok(JournalEntry {
                date: NaiveDate::parse_from_str(&date_str, "%Y-%m-%d")
                    .unwrap_or_else(|_| Local::now().date_naive()),
                text: row.get(1)?,
                tx_hash: row.get(2)?,
                tx_chain: row.get(3)?,
            })
        })
        .map_err(|e| format!("Query error: {}", e))?
        .filter_map(|r| r.ok())
        .collect();

    Ok(wallet)
}

// ── Small helpers ───────────────────────────────────────────────────

fn capitalize(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        None => String::new(),
        Some(c) => c.to_uppercase().collect::<String>() + chars.as_str(),
    }
}

fn split_csv(s: &str) -> Vec<String> {
    s.split(',')
        .map(|p| p.trim().to_string())
        .filter(|p| !p.is_empty())
        .collect()
}

fn parse_tier(s: &str) -> Tier {
    match s {
        "vault" => Tier::Vault,
        "warm" => Tier::Warm,
        "burner" => Tier::Burner,
        _ => Tier::Hot,
    }
}

fn parse_wallet_type(s: &str) -> WalletType {
    match s {
        "safe" => WalletType::Safe,
        "squads" => WalletType::Squads,
        _ => WalletType::Eoa,
    }
}

fn parse_chain_family(s: &str) -> ChainFamily {
    match s {
        "solana" => ChainFamily::Solana,
        "bitcoin" => ChainFamily::Bitcoin,
        _ => ChainFamily::Evm,
    }
}

fn parse_status(s: &str) -> Status {
    match s {
        "compromised" => Status::Compromised,
        "retired" => Status::Retired,
        "winding-down" | "windingdown" => Status::WindingDown,
        _ => Status::Active,
    }
}

fn parse_origin(s: &str) -> Origin {
    match s {
        "imported" => Origin::Imported,
        _ => Origin::Created,
    }
}

fn parse_key_storage(s: &str) -> KeyStorage {
    match s {
        "bitwarden" => KeyStorage::Bitwarden,
        "software" => KeyStorage::Software,
        "device" => KeyStorage::Device,
        "seed-only" | "seedonly" => KeyStorage::SeedOnly,
        _ => KeyStorage::None,
    }
}

fn tier_to_str(t: &Tier) -> &'static str {
    match t {
        Tier::Vault => "vault",
        Tier::Warm => "warm",
        Tier::Hot => "hot",
        Tier::Burner => "burner",
    }
}

fn wallet_type_to_str(t: &WalletType) -> &'static str {
    match t {
        WalletType::Eoa => "eoa",
        WalletType::Safe => "safe",
        WalletType::Squads => "squads",
    }
}

fn chain_family_to_str(c: &ChainFamily) -> &'static str {
    match c {
        ChainFamily::Evm => "evm",
        ChainFamily::Solana => "solana",
        ChainFamily::Bitcoin => "bitcoin",
    }
}

fn status_to_str(s: &Status) -> &'static str {
    match s {
        Status::Active => "active",
        Status::Compromised => "compromised",
        Status::Retired => "retired",
        Status::WindingDown => "winding-down",
    }
}

fn origin_to_str(o: &Origin) -> &'static str {
    match o {
        Origin::Created => "created",
        Origin::Imported => "imported",
    }
}

fn key_storage_to_str(k: &KeyStorage) -> &'static str {
    match k {
        KeyStorage::Bitwarden => "bitwarden",
        KeyStorage::Software => "software",
        KeyStorage::Device => "device",
        KeyStorage::SeedOnly => "seed-only",
        KeyStorage::None => "none",
    }
}

/// Best-effort exclusive lock for `wlt sync`. Created at data_dir/sync.lock
/// using O_CREAT|O_EXCL so a second concurrent invocation fails fast
/// instead of producing duplicate Bitwarden items. Removed on Drop, so
/// even a panic in the middle of a sync cleans up.
struct SyncLock {
    path: std::path::PathBuf,
}

impl SyncLock {
    fn acquire() -> Result<Self, String> {
        let path = local::data_dir().join("sync.lock");
        match std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .open(&path)
        {
            Ok(_) => Ok(SyncLock { path }),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => Err(format!(
                "Another `wlt sync` is already running (lock file at {}). \
                 If no other process is running, delete the file manually.",
                path.display()
            )),
            Err(e) => Err(format!("Failed to create sync lock: {}", e)),
        }
    }
}

impl Drop for SyncLock {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.path);
    }
}
