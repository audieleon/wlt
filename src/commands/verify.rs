//! `wlt verify-recovery` — prove the local DB can be rebuilt from
//! Bitwarden by doing a dry-run pull and diffing the result against
//! the live local cache. This is the answer to the question "is the
//! 'rebuildable from Bitwarden' claim actually true today?"
//!
//! Specifically it catches:
//!   - Wallets present locally but missing from Bitwarden (data loss
//!     on the next `wlt sync --pull --force`)
//!   - Wallets present in Bitwarden but missing locally (a previous
//!     pull dropped them — the local cache is incomplete)
//!   - Field-level drift between the two sides
//!   - Wallets marked `key_storage = bitwarden` whose BW item has no
//!     password set (the original burnt-finger failure mode)
//!
//! The local DB is read-only throughout. Nothing is written.

use std::collections::{HashMap, HashSet};

use colored::Colorize;
use rusqlite::Connection;

use crate::format;
use crate::store::bitwarden as bw;

#[derive(Debug, Default, PartialEq, Eq)]
struct WalletSnapshot {
    address: String,
    tier: String,
    wallet_type: String,
    chain_family: String,
    owner: String,
    status: String,
    origin: String,
    key_storage: String,
    purpose: Option<String>,
    /// Sorted list of (label, url) pairs for diff stability. Maps
    /// don't impl PartialEq in a stable order, so we sort once at
    /// construction time.
    links: Vec<(String, String)>,
}

#[derive(Debug, Default, PartialEq, Eq)]
struct ContactSnapshot {
    address: String,
    label: String,
    chain_family: String,
}

pub fn run() -> Result<(), String> {
    println!("{}", "wlt verify-recovery".bold());
    println!();
    println!(
        "{}",
        "Compares the local cache against a fresh fetch from Bitwarden.".dimmed()
    );
    println!(
        "{}",
        "Read-only — nothing is written to either side.".dimmed()
    );
    println!();

    // Need an active session — same checks as `wlt sync`.
    let session = std::env::var("BW_SESSION")
        .map_err(|_| "BW_SESSION not set. Run: export BW_SESSION=$(bw unlock --raw)".to_string())?;
    if session.is_empty() {
        return Err("BW_SESSION is empty. Run: export BW_SESSION=$(bw unlock --raw)".to_string());
    }
    if bw::get_status() != bw::BwStatus::Unlocked {
        return Err(crate::util::session_expired_msg());
    }

    // Local snapshot
    let conn = crate::util::db()?;
    let local_wallets = load_local_wallets(&conn)?;
    let local_contacts = load_local_contacts(&conn)?;
    let local_keystore: HashMap<String, (String, Option<String>)> = load_local_key_storage(&conn)?;

    println!("Local cache:");
    println!("  {} wallets", local_wallets.len());
    println!("  {} contacts", local_contacts.len());
    println!();

    // Fetch from Bitwarden (same code path as pull, in-memory only)
    bw::sync_vault(&session)
        .map_err(crate::util::map_bw_session_error)
        .ok();
    let folders = bw::list_folders(&session, "Wallets/")
        .map_err(crate::util::map_bw_session_error)
        .unwrap_or_default();

    let mut bw_wallets: HashMap<String, WalletSnapshot> = HashMap::new();
    let mut bw_contacts: HashMap<String, ContactSnapshot> = HashMap::new();
    // For key-storage check: bw_item_id -> Option<password>
    let mut bw_passwords: HashMap<String, Option<String>> = HashMap::new();
    let mut skipped = 0;

    for folder in &folders {
        let owner = folder
            .name
            .strip_prefix("Wallets/")
            .map(|s| s.to_lowercase())
            .unwrap_or_else(|| "personal".to_string());

        let items =
            bw::list_items(&session, &folder.id).map_err(crate::util::map_bw_session_error)?;

        if owner == "contacts" {
            for item in items {
                let Some(notes) = item.notes.as_deref() else {
                    skipped += 1;
                    continue;
                };
                let Some(parsed) = format::contact_from_bitwarden_notes(notes) else {
                    skipped += 1;
                    continue;
                };
                bw_contacts.insert(
                    item.name,
                    ContactSnapshot {
                        address: parsed.address,
                        label: parsed.label,
                        chain_family: parsed.chain_family,
                    },
                );
            }
            continue;
        }

        for item in items {
            let item_id = item.id.clone();
            let password = item.login.as_ref().and_then(|l| l.password.clone());
            if let Some(id) = item_id {
                bw_passwords.insert(id, password);
            }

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

            // Sort the parsed links by label so the resulting Vec
            // matches the local-side ordering convention. Both sides
            // sorted means PartialEq does the right set comparison.
            let mut links_vec: Vec<(String, String)> = parsed
                .links
                .iter()
                .map(|l| (l.label.clone(), l.url.clone()))
                .collect();
            links_vec.sort();

            bw_wallets.insert(
                item.name,
                WalletSnapshot {
                    address,
                    tier: parsed.tier.to_string(),
                    wallet_type: parsed.wallet_type.to_string(),
                    chain_family: parsed.chain_family.to_string(),
                    owner: parsed.owner,
                    status: parsed.status.to_string(),
                    origin: parsed.origin.to_string(),
                    key_storage: parsed.key_storage.to_string(),
                    purpose: parsed.purpose,
                    links: links_vec,
                },
            );
        }
    }

    println!("Bitwarden:");
    println!("  {} wallets", bw_wallets.len());
    println!("  {} contacts", bw_contacts.len());
    if skipped > 0 {
        println!("  {} non-wlt items skipped", skipped);
    }
    println!();

    // ── Diff ────────────────────────────────────────────────────────
    let local_names: HashSet<&str> = local_wallets.keys().map(|s| s.as_str()).collect();
    let bw_names: HashSet<&str> = bw_wallets.keys().map(|s| s.as_str()).collect();

    let local_only: Vec<&str> = local_names.difference(&bw_names).copied().collect();
    let bw_only: Vec<&str> = bw_names.difference(&local_names).copied().collect();
    let both: Vec<&str> = local_names.intersection(&bw_names).copied().collect();

    let mut field_drift: Vec<(String, String)> = Vec::new();
    for name in &both {
        let l = &local_wallets[*name];
        let b = &bw_wallets[*name];
        if l != b {
            field_drift.push((name.to_string(), describe_diff(l, b)));
        }
    }

    // Key-storage integrity check: every local wallet that claims its
    // key is in Bitwarden must actually have a password set in its BW
    // item. This catches the "code says BW has the key, but BW item
    // has empty password" failure that originally lost a real burner.
    let mut missing_keys: Vec<String> = Vec::new();
    for (name, (key_storage, bw_item_id)) in &local_keystore {
        if key_storage != "bitwarden" {
            continue;
        }
        let Some(id) = bw_item_id else {
            // No bw_item_id locally — this is dirty / never pushed.
            // Surface as a separate warning.
            missing_keys.push(format!("{} (no bw_item_id locally)", name));
            continue;
        };
        match bw_passwords.get(id) {
            Some(Some(pw)) if !pw.is_empty() => { /* ok */ }
            Some(_) => missing_keys.push(format!("{} (BW password is empty)", name)),
            None => missing_keys.push(format!("{} (BW item id {} not found)", name, id)),
        }
    }

    // Contact diff
    let local_contact_names: HashSet<&str> = local_contacts.keys().map(|s| s.as_str()).collect();
    let bw_contact_names: HashSet<&str> = bw_contacts.keys().map(|s| s.as_str()).collect();
    let contacts_local_only: Vec<&str> = local_contact_names
        .difference(&bw_contact_names)
        .copied()
        .collect();
    let contacts_bw_only: Vec<&str> = bw_contact_names
        .difference(&local_contact_names)
        .copied()
        .collect();

    // ── Report ──────────────────────────────────────────────────────
    let mut findings = 0;

    if !local_only.is_empty() {
        println!("{}", "Wallets local-only (not in Bitwarden):".red().bold());
        println!(
            "{}",
            "  These would be lost if you ran `wlt sync --pull --force` right now.".dimmed()
        );
        for name in &local_only {
            println!("  {} {}", "✗".red(), name);
            findings += 1;
        }
        println!();
    }

    if !bw_only.is_empty() {
        println!(
            "{}",
            "Wallets in Bitwarden but missing from local cache:"
                .yellow()
                .bold()
        );
        println!(
            "{}",
            "  Run `wlt sync --pull` to bring them into the local cache.".dimmed()
        );
        for name in &bw_only {
            println!("  {} {}", "↓".yellow(), name);
            findings += 1;
        }
        println!();
    }

    if !field_drift.is_empty() {
        println!(
            "{}",
            "Wallets with field-level drift between local and Bitwarden:"
                .yellow()
                .bold()
        );
        for (name, diff) in &field_drift {
            println!("  {} {}", "≠".yellow(), name.cyan());
            for line in diff.lines() {
                println!("      {}", line.dimmed());
            }
            findings += 1;
        }
        println!();
    }

    if !missing_keys.is_empty() {
        println!(
            "{}",
            "Wallets claim key_storage=bitwarden but the key is NOT in BW:"
                .red()
                .bold()
        );
        println!(
            "{}",
            "  This is the original burnt-finger failure mode. Re-import via \
             `wlt key store <name>` to recover."
                .dimmed()
        );
        for entry in &missing_keys {
            println!("  {} {}", "✗".red(), entry);
            findings += 1;
        }
        println!();
    }

    if !contacts_local_only.is_empty() {
        println!("{}", "Contacts local-only:".yellow().bold());
        for name in &contacts_local_only {
            println!("  {} {}", "✗".yellow(), name);
            findings += 1;
        }
        println!();
    }

    if !contacts_bw_only.is_empty() {
        println!(
            "{}",
            "Contacts in Bitwarden but missing locally:".yellow().bold()
        );
        for name in &contacts_bw_only {
            println!("  {} {}", "↓".yellow(), name);
            findings += 1;
        }
        println!();
    }

    if findings == 0 {
        println!(
            "{} local cache and Bitwarden are in sync.",
            "✓".green().bold()
        );
        println!(
            "  {} wallets and {} contacts verified.",
            local_wallets.len(),
            local_contacts.len()
        );
        println!(
            "  {}",
            "Recovery from Bitwarden would reproduce the current local state.".dimmed()
        );
        Ok(())
    } else {
        Err(format!(
            "{} divergence{} found between local and Bitwarden",
            findings,
            if findings == 1 { "" } else { "s" }
        ))
    }
}

fn load_local_wallets(conn: &Connection) -> Result<HashMap<String, WalletSnapshot>, String> {
    let mut stmt = conn
        .prepare(
            "SELECT name, address, tier, wallet_type, chain_family,
                    owner, status, origin, key_storage, purpose
             FROM wallets",
        )
        .map_err(|e| format!("Query error: {}", e))?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                WalletSnapshot {
                    address: row.get(1)?,
                    tier: row.get(2)?,
                    wallet_type: row.get(3)?,
                    chain_family: row.get(4)?,
                    owner: row.get(5)?,
                    status: row.get(6)?,
                    origin: row.get(7)?,
                    key_storage: row.get(8)?,
                    purpose: row.get(9)?,
                    links: Vec::new(),
                },
            ))
        })
        .map_err(|e| format!("Query error: {}", e))?;
    let mut out: HashMap<String, WalletSnapshot> = HashMap::new();
    for r in rows {
        let (name, snap) = r.map_err(|e| format!("Row error: {}", e))?;
        out.insert(name, snap);
    }

    // Pull links separately and attach them to each wallet's snapshot.
    // Sorted by (label) so the resulting Vec<(String, String)> is in
    // a deterministic order — needed for the PartialEq comparison
    // against the BW-side snapshot to work as set equality.
    let mut link_stmt = conn
        .prepare("SELECT wallet_name, label, url FROM wallet_links ORDER BY wallet_name, label")
        .map_err(|e| format!("Query error: {}", e))?;
    let link_rows = link_stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
            ))
        })
        .map_err(|e| format!("Query error: {}", e))?;
    for r in link_rows {
        let (wallet_name, label, url) = r.map_err(|e| format!("Row error: {}", e))?;
        if let Some(snap) = out.get_mut(&wallet_name) {
            snap.links.push((label, url));
        }
    }
    // Already sorted by the SQL ORDER BY, but explicit sort makes the
    // invariant local and obvious.
    for snap in out.values_mut() {
        snap.links.sort();
    }
    Ok(out)
}

fn load_local_contacts(conn: &Connection) -> Result<HashMap<String, ContactSnapshot>, String> {
    let mut stmt = conn
        .prepare("SELECT name, address, label, chain_family FROM contacts")
        .map_err(|e| format!("Query error: {}", e))?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                ContactSnapshot {
                    address: row.get(1)?,
                    label: row.get(2)?,
                    chain_family: row.get(3)?,
                },
            ))
        })
        .map_err(|e| format!("Query error: {}", e))?;
    let mut out = HashMap::new();
    for r in rows {
        let (name, snap) = r.map_err(|e| format!("Row error: {}", e))?;
        out.insert(name, snap);
    }
    Ok(out)
}

fn load_local_key_storage(
    conn: &Connection,
) -> Result<HashMap<String, (String, Option<String>)>, String> {
    let mut stmt = conn
        .prepare("SELECT name, key_storage, bw_item_id FROM wallets")
        .map_err(|e| format!("Query error: {}", e))?;
    let rows = stmt
        .query_map([], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, Option<String>>(2)?,
            ))
        })
        .map_err(|e| format!("Query error: {}", e))?;
    let mut out = HashMap::new();
    for r in rows {
        let (name, ks, id) = r.map_err(|e| format!("Row error: {}", e))?;
        out.insert(name, (ks, id));
    }
    Ok(out)
}

fn describe_diff(local: &WalletSnapshot, remote: &WalletSnapshot) -> String {
    let mut parts = Vec::new();
    if local.address != remote.address {
        parts.push(format!("address: {} → {}", local.address, remote.address));
    }
    if local.tier != remote.tier {
        parts.push(format!("tier: {} → {}", local.tier, remote.tier));
    }
    if local.wallet_type != remote.wallet_type {
        parts.push(format!(
            "wallet_type: {} → {}",
            local.wallet_type, remote.wallet_type
        ));
    }
    if local.chain_family != remote.chain_family {
        parts.push(format!(
            "chain_family: {} → {}",
            local.chain_family, remote.chain_family
        ));
    }
    if local.owner != remote.owner {
        parts.push(format!("owner: {} → {}", local.owner, remote.owner));
    }
    if local.status != remote.status {
        parts.push(format!("status: {} → {}", local.status, remote.status));
    }
    if local.origin != remote.origin {
        parts.push(format!("origin: {} → {}", local.origin, remote.origin));
    }
    if local.key_storage != remote.key_storage {
        parts.push(format!(
            "key_storage: {} → {}",
            local.key_storage, remote.key_storage
        ));
    }
    if local.purpose != remote.purpose {
        parts.push(format!(
            "purpose: {} → {}",
            local.purpose.as_deref().unwrap_or("(none)"),
            remote.purpose.as_deref().unwrap_or("(none)")
        ));
    }
    if local.links != remote.links {
        // Diff at the link level so the user sees which specific
        // labels are out of sync, not just "links differ".
        let local_set: std::collections::BTreeSet<&(String, String)> = local.links.iter().collect();
        let remote_set: std::collections::BTreeSet<&(String, String)> =
            remote.links.iter().collect();
        let local_only: Vec<_> = local_set.difference(&remote_set).collect();
        let remote_only: Vec<_> = remote_set.difference(&local_set).collect();
        for (label, url) in &local_only {
            parts.push(format!("link local-only: {} = {}", label, url));
        }
        for (label, url) in &remote_only {
            parts.push(format!("link bw-only:    {} = {}", label, url));
        }
    }
    parts.join("\n")
}
