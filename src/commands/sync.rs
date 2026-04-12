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

#[allow(clippy::too_many_arguments)]
pub fn run(
    pull: bool,
    push: bool,
    delete: bool,
    dry_run: bool,
    unlock: bool,
    backup: bool,
    force: bool,
) -> Result<(), String> {
    // Default to push if neither flag set
    let push = push || !pull;

    // --unlock removes a stale lock file from a crashed previous run
    // and continues with the sync. The lock file is harmless to delete
    // if no other wlt is actually running.
    if unlock {
        let path = local::data_dir().join("sync.lock");
        if path.exists() {
            std::fs::remove_file(&path).map_err(|e| format!("Failed to remove lock: {}", e))?;
            println!("{} stale sync.lock removed", "✓".green());
        } else {
            println!("{}", "no lock file found".dimmed());
        }
    }

    // Take an exclusive sync lock so two `wlt sync` invocations can't
    // race to create duplicate Bitwarden items. Skip the lock entirely
    // for dry-run since dry-run doesn't write anything.
    let _lock = if dry_run {
        None
    } else {
        Some(SyncLock::acquire()?)
    };

    // Need an active session
    let session = std::env::var("BW_SESSION")
        .map_err(|_| "BW_SESSION not set. Run: export BW_SESSION=$(bw unlock --raw)".to_string())?;
    if session.is_empty() {
        return Err("BW_SESSION is empty. Run: export BW_SESSION=$(bw unlock --raw)".to_string());
    }

    // Confirm session is actually unlocked
    if bw::get_status() != bw::BwStatus::Unlocked {
        return Err(
            "Bitwarden vault is locked. Run: export BW_SESSION=$(bw unlock --raw)".to_string(),
        );
    }

    if dry_run {
        println!("{}", "DRY RUN — no changes will be made".yellow().bold());
        println!();
    }

    // Pull first if requested (so push doesn't overwrite remote with stale local)
    if pull {
        if dry_run {
            preview_pull(&session)?;
        } else {
            // SAFETY: pull is destructive — it wipes the local DB and
            // rebuilds from Bitwarden. Refuse to proceed if there are
            // unpushed local changes, since those would be silently
            // lost. The user can pass --force to override.
            let conn = crate::util::db()?;
            let dirty = crate::util::count_dirty_wallets(&conn);
            drop(conn);
            if dirty > 0 && !force {
                return Err(format!(
                    "{} wallet{} ha{} unpushed changes that would be lost on pull. \
                     Run `wlt sync --push` first, or `wlt sync --pull --force` \
                     to discard local changes anyway.",
                    dirty,
                    if dirty == 1 { "" } else { "s" },
                    if dirty == 1 { "s" } else { "ve" },
                ));
            }
            // --backup writes a CSV snapshot before destructive ops so a
            // botched pull is recoverable. Defaults off, recommended on.
            if backup {
                write_local_backup()?;
            }
            pull_from_bitwarden(&session)?;
        }
    }

    if push {
        if dry_run {
            preview_push(&session)?;
        } else {
            push_to_bitwarden(&session, force)?;
        }

        // Delete propagation runs AFTER push so the push side has already
        // recorded any new bw_item_ids in the local DB. Otherwise we might
        // mistakenly think a freshly-pushed wallet is "missing locally".
        if delete {
            if dry_run {
                preview_delete(&session)?;
            } else {
                delete_orphaned_bitwarden_items(&session)?;
            }
        }
    }

    Ok(())
}

// ── Backup ──────────────────────────────────────────────────────────

fn write_local_backup() -> Result<(), String> {
    use std::io::Write;

    let conn = crate::util::db()?;
    let timestamp = chrono::Local::now().format("%Y%m%d-%H%M%S").to_string();
    let path = local::data_dir().join(format!("backup-{}.csv", timestamp));

    let mut file =
        std::fs::File::create(&path).map_err(|e| format!("Failed to create backup file: {}", e))?;

    writeln!(
        file,
        "name,owner,tier,wallet_type,chain_family,address,status,origin,key_storage,threshold,seed_ref,env_var,tags,created,last_audit"
    )
    .ok();

    let mut stmt = conn
        .prepare(
            "SELECT name, owner, tier, wallet_type, chain_family, address, status,
                    origin, key_storage, threshold, seed_ref, env_var, tags,
                    created, last_audit
             FROM wallets ORDER BY owner, tier, name",
        )
        .map_err(|e| format!("Query error: {}", e))?;

    let mut rows = stmt.query([]).map_err(|e| format!("Query error: {}", e))?;

    let mut count = 0;
    while let Some(row) = rows.next().map_err(|e| e.to_string())? {
        let fields: Vec<String> = (0..15)
            .map(|i| {
                row.get::<_, Option<String>>(i)
                    .ok()
                    .flatten()
                    .unwrap_or_default()
            })
            .collect();
        let escaped: Vec<String> = fields.iter().map(|f| csv_escape(f)).collect();
        writeln!(file, "{}", escaped.join(",")).ok();
        count += 1;
    }

    println!(
        "{} backup written: {} ({} wallets)",
        "✓".green(),
        path.display(),
        count
    );
    Ok(())
}

fn csv_escape(field: &str) -> String {
    if field.contains(',') || field.contains('"') || field.contains('\n') {
        format!("\"{}\"", field.replace('"', "\"\""))
    } else {
        field.to_string()
    }
}

// ── Dry-run preview ─────────────────────────────────────────────────

fn preview_push(session: &str) -> Result<(), String> {
    println!("{}", "Push preview:".bold());
    println!();

    let conn = crate::util::db()?;
    let wallets = load_all_wallets(&conn)?;
    if wallets.is_empty() {
        println!("  (no wallets to push)");
        return Ok(());
    }

    let folders = bw::list_folders(session, "Wallets/").unwrap_or_default();
    let folder_names: std::collections::HashSet<String> =
        folders.into_iter().map(|f| f.name).collect();

    let mut new_count = 0;
    let mut update_count = 0;
    let mut new_folders = std::collections::HashSet::new();

    for wallet in &wallets {
        let folder_name = format!("Wallets/{}", capitalize(&wallet.owner));
        if !folder_names.contains(&folder_name) && !new_folders.contains(&folder_name) {
            println!("  {} folder {}", "+".green(), folder_name.cyan());
            new_folders.insert(folder_name.clone());
        }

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
                println!("  {} {}", "↻".yellow(), wallet.name);
                update_count += 1;
            }
            _ => {
                println!("  {} {}", "+".green(), wallet.name);
                new_count += 1;
            }
        }
    }

    println!();
    println!("Would push: {} new, {} updated", new_count, update_count);
    Ok(())
}

fn preview_pull(session: &str) -> Result<(), String> {
    println!("{}", "Pull preview:".bold());
    println!();

    bw::sync_vault(session).ok();
    let folders = bw::list_folders(session, "Wallets/").unwrap_or_default();
    let mut total = 0;
    let mut skipped = 0;

    for folder in &folders {
        if folder.name == "Wallets/Contacts" {
            continue;
        }
        let items = bw::list_items(session, &folder.id).unwrap_or_default();
        for item in items {
            let is_wlt = item
                .notes
                .as_deref()
                .map(|n| n.starts_with("⚠ MANAGED BY wlt"))
                .unwrap_or(false);
            if !is_wlt {
                skipped += 1;
                continue;
            }
            println!("  {} {} {}", "↓".cyan(), folder.name.dimmed(), item.name);
            total += 1;
        }
    }

    println!();
    println!(
        "Would pull: {} wallets ({} non-wlt items skipped)",
        total, skipped
    );
    println!(
        "{}",
        "  Note: --pull WIPES the local cache and rebuilds from Bitwarden.".yellow()
    );
    Ok(())
}

fn preview_delete(session: &str) -> Result<(), String> {
    println!();
    println!("{}", "Delete preview:".bold());
    println!();

    let conn = crate::util::db()?;
    let mut stmt = conn
        .prepare("SELECT name FROM wallets")
        .map_err(|e| format!("Query error: {}", e))?;
    let local_names: std::collections::HashSet<String> = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|e| format!("Query error: {}", e))?
        .filter_map(|r| r.ok())
        .collect();

    let folders = bw::list_folders(session, "Wallets/").unwrap_or_default();
    let mut orphans = 0;
    for folder in &folders {
        if folder.name == "Wallets/Contacts" {
            continue;
        }
        let items = bw::list_items(session, &folder.id).unwrap_or_default();
        for item in items {
            let is_wlt = item
                .notes
                .as_deref()
                .map(|n| n.starts_with("⚠ MANAGED BY wlt"))
                .unwrap_or(false);
            if !is_wlt || local_names.contains(&item.name) {
                continue;
            }
            println!(
                "  {} {} {}",
                "✗".red(),
                folder.name.dimmed(),
                item.name.cyan()
            );
            orphans += 1;
        }
    }

    if orphans == 0 {
        println!("  (no orphans)");
    }
    println!();
    println!("Would delete (move to trash): {} item(s)", orphans);
    Ok(())
}

// ── Push ────────────────────────────────────────────────────────────

fn push_to_bitwarden(session: &str, force: bool) -> Result<(), String> {
    println!("{}", "Push: local → Bitwarden".bold());
    println!();

    // Hold the process write lock for the duration of the push so two
    // `wlt sync` invocations on the same DB can't race on item create.
    let _lock = crate::util::WriteLock::acquire()?;

    let conn = crate::util::db()?;
    let wallets = load_all_wallets(&conn)?;

    if wallets.is_empty() {
        println!("No wallets to push.");
        return Ok(());
    }

    // Cache folder lookups so we don't hit `bw list folders` per wallet
    let mut folder_cache: HashMap<String, String> = HashMap::new();
    let mut existing_folders = bw::list_folders(session, "Wallets/")
        .map_err(crate::util::map_bw_session_error)
        .unwrap_or_default();
    for f in existing_folders.drain(..) {
        folder_cache.insert(f.name.clone(), f.id);
    }

    // Compare-and-swap: collect any wallets whose remote bw_revision_date
    // has changed since we last pulled or pushed them. Without --force,
    // we abort the whole push and tell the user to reconcile. This is
    // what makes two-device usage safe by default — without it, the
    // second device's push silently overwrites the first device's edits.
    let mut conflicts: Vec<(String, String, String)> = Vec::new();

    let mut created = 0;
    let mut updated = 0;

    for wallet in &wallets {
        let folder_name = format!("Wallets/{}", capitalize(&wallet.owner));

        // Get or create folder
        let folder_id = if let Some(id) = folder_cache.get(&folder_name) {
            id.clone()
        } else {
            print!("  Creating folder {}... ", folder_name.cyan());
            let id = bw::create_folder(session, &folder_name)
                .map_err(crate::util::map_bw_session_error)?;
            println!("{}", "OK".green());
            folder_cache.insert(folder_name.clone(), id.clone());
            id
        };

        // Build the BwItem. Mutable because the password-preservation
        // step below may patch in the existing key from BW.
        let mut item = build_bw_item(wallet, &folder_id);

        // Check existing item id and the revision we last saw locally.
        let (existing_id, local_rev): (Option<String>, Option<String>) = conn
            .query_row(
                "SELECT bw_item_id, bw_revision_date FROM wallets WHERE name = ?1",
                [&wallet.name],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap_or((None, None));

        match existing_id {
            Some(id) if !id.is_empty() => {
                // ALWAYS fetch the existing BW item before updating.
                // This serves two purposes:
                //
                // 1. Compare-and-swap conflict detection (when !force):
                //    check the revision_date and bail if it has moved.
                //
                // 2. Password preservation: the regular push builds
                //    the BW item via build_bw_item which sets password
                //    to None (the push path doesn't have the key). If
                //    we send password=None to `bw edit item`, it ERASES
                //    any private key previously stored by key store /
                //    key import. We must carry the existing password
                //    through to the update payload.
                //
                // The get_item call happens once and serves both needs.
                match bw::get_item(session, &id) {
                    Ok(remote) => {
                        // Conflict detection (skip when --force).
                        if !force {
                            let remote_rev = remote.revision_date.clone();
                            if remote_rev != local_rev {
                                conflicts.push((
                                    wallet.name.clone(),
                                    local_rev.clone().unwrap_or_else(|| "(none)".to_string()),
                                    remote_rev.unwrap_or_else(|| "(missing)".to_string()),
                                ));
                                continue;
                            }
                        }

                        // Preserve the existing password so sync --push
                        // doesn't destroy private keys stored by
                        // key store / key import.
                        if let Some(ref existing_login) = remote.login {
                            if let Some(ref l) = item.login {
                                if l.password.is_none() && existing_login.password.is_some() {
                                    let mut patched = l.clone();
                                    patched.password = existing_login.password.clone();
                                    item.login = Some(patched);
                                }
                            }
                        }
                    }
                    Err(e) => {
                        let lower = e.to_lowercase();
                        // 404-ish: item is gone server-side. Drop
                        // the stale id and let the create branch
                        // handle it on the next push.
                        if lower.contains("not found") || lower.contains("404") {
                            eprintln!(
                                "warning: BW item for {} is gone — will recreate on next push",
                                wallet.name
                            );
                            conn.execute(
                                "UPDATE wallets SET bw_item_id = NULL, bw_folder_id = NULL, bw_revision_date = NULL WHERE name = ?1",
                                [&wallet.name],
                            )
                            .ok();
                            continue;
                        }
                        // Anything else (network, auth, transient):
                        // refuse to overwrite blindly.
                        conflicts.push((
                            wallet.name.clone(),
                            "(verify failed)".to_string(),
                            crate::util::map_bw_session_error(e),
                        ));
                        continue;
                    }
                }

                let new_rev = bw::update_item(session, &id, &item)
                    .map_err(crate::util::map_bw_session_error)?;
                // Refresh bw_folder_id too — owner change earlier in
                // this function may have computed a new folder, and
                // the bw edit endpoint moved the item server-side.
                // Without this update, local thinks the item is in
                // the old folder until the next pull.
                conn.execute(
                    "UPDATE wallets SET bw_revision_date = ?1, bw_folder_id = ?2 WHERE name = ?3",
                    rusqlite::params![new_rev, folder_id, wallet.name],
                )
                .ok();
                println!("  {} {}", "↻".yellow(), wallet.name);
                updated += 1;
            }
            _ => {
                let (new_id, new_rev) =
                    bw::create_item(session, &item).map_err(crate::util::map_bw_session_error)?;
                conn.execute(
                    "UPDATE wallets
                        SET bw_item_id = ?1,
                            bw_folder_id = ?2,
                            bw_revision_date = ?3
                      WHERE name = ?4",
                    rusqlite::params![new_id, folder_id, new_rev, wallet.name],
                )
                .map_err(|e| format!("Failed to record bw_item_id: {}", e))?;
                println!("  {} {}", "+".green(), wallet.name);
                created += 1;
            }
        }

        // Mark this wallet as freshly synced regardless of new vs update.
        // After this, it's no longer "dirty" until the next local mutation.
        crate::util::mark_wallet_synced(&conn, &wallet.name).ok();
    }

    if !conflicts.is_empty() {
        // Some wallets succeeded, some conflicted — be honest about
        // both halves. Calling this "aborted" was misleading because
        // every non-conflicting wallet has already been committed
        // to BW with a fresh revision and marked synced locally.
        println!();
        let pushed = created + updated;
        if pushed > 0 {
            println!(
                "{}",
                format!(
                    "Partial push: {} succeeded, {} conflict{} need attention.",
                    pushed,
                    conflicts.len(),
                    if conflicts.len() == 1 { "" } else { "s" }
                )
                .yellow()
                .bold()
            );
        } else {
            println!(
                "{}",
                "Push held — remote changed since last sync:".red().bold()
            );
        }
        for (name, local_rev, remote_rev) in &conflicts {
            println!("  {} {}", "✗".red(), name.cyan());
            println!("    local : {}", local_rev.dimmed());
            println!("    remote: {}", remote_rev.dimmed());
        }
        println!();
        return Err(
            "Run `wlt sync --pull` first to reconcile, or `wlt sync --push --force` \
             to overwrite the remote with your local copy."
                .to_string(),
        );
    }

    // Push contacts too. Contacts use a separate format and live in
    // Wallets/Contacts. Same dirty-tracking semantics as wallets.
    let (contacts_new, contacts_updated) = push_contacts(session, &conn, &mut folder_cache, force)?;

    // Trigger remote sync so changes are immediately visible across devices
    bw::sync_vault(session)?;

    println!();
    println!(
        "{} {} wallet{} pushed ({} new, {} updated)",
        "✓".green().bold(),
        wallets.len(),
        if wallets.len() == 1 { "" } else { "s" },
        created,
        updated
    );
    if contacts_new + contacts_updated > 0 {
        println!(
            "  {} contact{} ({} new, {} updated)",
            contacts_new + contacts_updated,
            if contacts_new + contacts_updated == 1 {
                ""
            } else {
                "s"
            },
            contacts_new,
            contacts_updated
        );
    }

    Ok(())
}

fn build_bw_item(wallet: &Wallet, folder_id: &str) -> bw::BwItem {
    build_bw_item_with_key(wallet, folder_id, None)
}

/// Push every dirty contact to Bitwarden under Wallets/Contacts.
/// Returns (new_count, updated_count). Contacts use a separate
/// notes format from wallets — see format::contact_to_bitwarden_notes.
#[allow(clippy::type_complexity)]
fn push_contacts(
    session: &str,
    conn: &rusqlite::Connection,
    folder_cache: &mut std::collections::HashMap<String, String>,
    force: bool,
) -> Result<(usize, usize), String> {
    // Load all contacts. We push them all on every sync to keep this
    // simple — the BW item update is idempotent.
    let mut stmt = conn
        .prepare(
            "SELECT name, address, label, chain_family, added, tags,
                    bw_item_id, bw_revision_date
             FROM contacts ORDER BY name",
        )
        .map_err(|e| format!("Query error: {}", e))?;
    let contacts: Vec<(
        String,
        String,
        String,
        String,
        String,
        String,
        Option<String>,
        Option<String>,
    )> = stmt
        .query_map([], |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
                row.get(7)?,
            ))
        })
        .map_err(|e| format!("Query error: {}", e))?
        .filter_map(|r| r.ok())
        .collect();

    if contacts.is_empty() {
        return Ok((0, 0));
    }

    // Ensure Wallets/Contacts folder exists
    let folder_name = "Wallets/Contacts";
    let folder_id = if let Some(id) = folder_cache.get(folder_name) {
        id.clone()
    } else {
        let id =
            bw::create_folder(session, folder_name).map_err(crate::util::map_bw_session_error)?;
        folder_cache.insert(folder_name.to_string(), id.clone());
        id
    };

    let mut new_count = 0;
    let mut updated_count = 0;
    let mut conflicts: Vec<(String, String, String)> = Vec::new();

    for (name, address, label, chain_family, added, tags, existing_id, local_rev) in &contacts {
        let notes = format::contact_to_bitwarden_notes(address, label, chain_family, added, tags);
        let item = bw::BwItem {
            id: None,
            item_type: 1,
            name: name.clone(),
            folder_id: Some(folder_id.clone()),
            organization_id: None,
            collection_ids: None,
            notes: Some(notes),
            login: Some(bw::BwLogin {
                username: Some(address.clone()),
                password: None,
                uris: None,
            }),
            reprompt: 0,
            favorite: false,
            revision_date: None,
        };

        match existing_id {
            Some(id) if !id.is_empty() => {
                if !force {
                    if let Ok(remote) = bw::get_item(session, id) {
                        let remote_rev = remote.revision_date.clone();
                        if remote_rev.is_some() && remote_rev != *local_rev {
                            conflicts.push((
                                name.clone(),
                                local_rev.clone().unwrap_or_else(|| "(none)".to_string()),
                                remote_rev.unwrap_or_else(|| "(unknown)".to_string()),
                            ));
                            continue;
                        }
                    }
                }
                let new_rev = bw::update_item(session, id, &item)
                    .map_err(crate::util::map_bw_session_error)?;
                conn.execute(
                    "UPDATE contacts SET bw_revision_date = ?1 WHERE name = ?2",
                    rusqlite::params![new_rev, name],
                )
                .ok();
                println!("  {} contact {}", "↻".yellow(), name);
                updated_count += 1;
            }
            _ => {
                let (new_id, new_rev) =
                    bw::create_item(session, &item).map_err(crate::util::map_bw_session_error)?;
                conn.execute(
                    "UPDATE contacts SET bw_item_id = ?1, bw_revision_date = ?2 WHERE name = ?3",
                    rusqlite::params![new_id, new_rev, name],
                )
                .ok();
                println!("  {} contact {}", "+".green(), name);
                new_count += 1;
            }
        }

        // Mark contact as synced
        let now = chrono::Local::now().to_rfc3339();
        conn.execute(
            "UPDATE contacts SET last_pushed_at = ?1 WHERE name = ?2",
            rusqlite::params![now, name],
        )
        .ok();
    }

    if !conflicts.is_empty() {
        println!();
        println!(
            "{}",
            "Some contacts skipped — remote changed since last sync:"
                .red()
                .bold()
        );
        for (name, local_rev, remote_rev) in &conflicts {
            println!("  {} {}", "✗".red(), name.cyan());
            println!("    local : {}", local_rev.dimmed());
            println!("    remote: {}", remote_rev.dimmed());
        }
        println!();
        return Err(
            "Some contacts have remote conflicts. Run `wlt sync --pull` first, \
             or `wlt sync --push --force` to overwrite."
                .to_string(),
        );
    }

    Ok((new_count, updated_count))
}

/// Build a Bitwarden item with an optional private key in the password
/// field. Used by `wlt key import` and `wlt create burner` to push the
/// key to Bitwarden synchronously during the import flow — the key
/// must reach Bitwarden BEFORE it gets zeroized in memory.
fn build_bw_item_with_key(
    wallet: &Wallet,
    folder_id: &str,
    private_key: Option<String>,
) -> bw::BwItem {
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
            password: private_key,
            uris: uri.map(|u| vec![bw::BwUri { uri: u }]),
        }),
        reprompt: 0,
        favorite: false,
        revision_date: None,
    }
}

/// Push a wallet to Bitwarden with the private key in the password
/// field. Returns `(bw_item_id, bw_folder_id)` — does NOT touch the
/// local DB. The caller is responsible for persisting the IDs locally.
///
/// This separation is intentional: the BW write happens FIRST so that
/// if the process is killed (or the local INSERT fails) before the
/// caller's local persistence, the truth lives in Bitwarden and a
/// `wlt sync --pull` will reconcile. The previous order — local
/// INSERT first, then BW push — created a window where local had a
/// wallet record but BW had no key, which is the exact failure that
/// originally cost a real burner key.
///
/// Requires `BW_SESSION` to be set; returns an error if not.
pub fn push_wallet_with_key(
    wallet: &Wallet,
    private_key: String,
) -> Result<(String, String, Option<String>), String> {
    // Hold a process-wide write lock for the duration of any BW write
    // so two `wlt` invocations on the same DB can't both be writing
    // to BW at the same time and racing on item creation.
    let _lock = crate::util::WriteLock::acquire()?;

    let session = std::env::var("BW_SESSION").map_err(|_| {
        "BW_SESSION not set. To store the key in Bitwarden, run: \
         export BW_SESSION=$(bw unlock --raw) and try again"
            .to_string()
    })?;
    if session.is_empty() {
        return Err("BW_SESSION is empty. Run: export BW_SESSION=$(bw unlock --raw)".to_string());
    }
    if bw::get_status() != bw::BwStatus::Unlocked {
        return Err(crate::util::session_expired_msg());
    }

    // Find or create the target folder
    let folder_name = format!("Wallets/{}", capitalize(&wallet.owner));
    let existing_folders =
        bw::list_folders(&session, "Wallets/").map_err(crate::util::map_bw_session_error)?;
    let folder_id = match existing_folders.iter().find(|f| f.name == folder_name) {
        Some(f) => f.id.clone(),
        None => {
            bw::create_folder(&session, &folder_name).map_err(crate::util::map_bw_session_error)?
        }
    };

    // Defensive: check if an item with this name already exists in the
    // target folder BEFORE calling create_item. This handles the
    // retry-after-partial-failure case: a previous push_wallet_with_key
    // may have succeeded at create_item but the caller's local INSERT
    // failed afterwards, leaving an orphaned BW item with no local
    // bw_item_id. Without this check, the retry would create a SECOND
    // BW item, duplicating.
    //
    // We don't do compare-and-swap conflict detection here because the
    // caller is in the middle of an interactive create/import flow and
    // has a private key in memory — bailing on a conflict would force
    // the user to retype the secret. The new revision_date is captured
    // from the response and stored, so subsequent pushes via regular
    // `wlt sync` use compare-and-swap normally.
    let item = build_bw_item_with_key(wallet, &folder_id, Some(private_key));
    let (bw_item_id, bw_revision_date): (String, Option<String>) =
        match bw::list_items(&session, &folder_id) {
            Ok(items) => {
                if let Some(existing) = items.into_iter().find(|i| i.name == wallet.name) {
                    if let Some(id) = existing.id {
                        let rev = bw::update_item(&session, &id, &item)
                            .map_err(crate::util::map_bw_session_error)?;
                        (id, rev)
                    } else {
                        let (new_id, rev) = bw::create_item(&session, &item)
                            .map_err(crate::util::map_bw_session_error)?;
                        (new_id, rev)
                    }
                } else {
                    let (new_id, rev) = bw::create_item(&session, &item)
                        .map_err(crate::util::map_bw_session_error)?;
                    (new_id, rev)
                }
            }
            Err(e) => return Err(crate::util::map_bw_session_error(e)),
        };

    // Trigger remote sync so other devices see the new item
    bw::sync_vault(&session).ok();

    Ok((bw_item_id, folder_id, bw_revision_date))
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

    let conn = crate::util::db()?;

    // Build the set of names that exist locally
    let mut stmt = conn
        .prepare("SELECT name FROM wallets")
        .map_err(|e| format!("Query error: {}", e))?;
    let local_names: std::collections::HashSet<String> = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|e| format!("Query error: {}", e))?
        .filter_map(|r| r.ok())
        .collect();

    // Build the local contact name set as well so we can detect
    // orphaned contact items in Wallets/Contacts
    let mut contact_stmt = conn
        .prepare("SELECT name FROM contacts")
        .map_err(|e| format!("Query error: {}", e))?;
    let local_contact_names: std::collections::HashSet<String> = contact_stmt
        .query_map([], |row| row.get::<_, String>(0))
        .map_err(|e| format!("Query error: {}", e))?
        .filter_map(|r| r.ok())
        .collect();

    // Walk every Wallets/* folder (including Contacts) and find orphans
    let folders = bw::list_folders(session, "Wallets/").unwrap_or_default();
    let mut orphans: Vec<(String, String, String)> = Vec::new(); // (folder, item_name, item_id)

    for folder in &folders {
        let is_contacts_folder = folder.name == "Wallets/Contacts";
        let items = match bw::list_items(session, &folder.id) {
            Ok(v) => v,
            Err(_) => continue,
        };
        for item in items {
            // Only consider items that look like wlt-managed (have our header).
            // Wallet items start with "⚠ MANAGED BY wlt" but NOT
            // "⚠ MANAGED BY wlt (contact)". Contact items start with the
            // longer prefix. We dispatch on folder name instead — items
            // in Wallets/Contacts are checked against local contact names,
            // items elsewhere against local wallet names.
            let header_ok = item
                .notes
                .as_deref()
                .map(|n| n.starts_with("⚠ MANAGED BY wlt"))
                .unwrap_or(false);
            if !header_ok {
                continue;
            }
            let is_local = if is_contacts_folder {
                local_contact_names.contains(&item.name)
            } else {
                local_names.contains(&item.name)
            };
            if is_local {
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

    println!(
        "  Found {} orphaned item{}:",
        orphans.len(),
        if orphans.len() == 1 { "" } else { "s" }
    );
    for (folder, name, _) in &orphans {
        println!("    {} {} {}", "✗".red(), folder.dimmed(), name.cyan());
    }
    println!();
    println!(
        "{}",
        "These items will be moved to Bitwarden's trash (recoverable for ~30 days).".yellow()
    );
    print!(
        "Proceed? Type the number {} to confirm: ",
        orphans.len().to_string().bold()
    );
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

/// Buffered wallet ready to be inserted into the local DB during pull.
struct PendingWallet {
    name: String,
    address: String,
    bw_item_id: Option<String>,
    bw_folder_id: String,
    bw_revision_date: Option<String>,
    parsed: format::PartialWallet,
}

/// Buffered contact ready to be inserted into the local DB during pull.
struct PendingContact {
    name: String,
    bw_item_id: Option<String>,
    bw_revision_date: Option<String>,
    parsed: format::PartialContact,
}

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

    // PHASE 1 — fetch and parse everything into memory BEFORE touching
    // the local DB. Network calls happen here, no DB locks held. If any
    // fetch or parse fails partway, the local DB is untouched.
    let mut pending_wallets: Vec<PendingWallet> = Vec::new();
    let mut pending_contacts: Vec<PendingContact> = Vec::new();
    let mut skipped = 0;

    for folder in &folders {
        let owner = folder
            .name
            .strip_prefix("Wallets/")
            .map(|s| s.to_lowercase())
            .unwrap_or_else(|| "personal".to_string());

        let items = bw::list_items(session, &folder.id)?;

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
                pending_contacts.push(PendingContact {
                    name: item.name,
                    bw_item_id: item.id,
                    bw_revision_date: item.revision_date,
                    parsed,
                });
            }
            continue;
        }

        for item in items {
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
            pending_wallets.push(PendingWallet {
                name: item.name,
                address,
                bw_item_id: item.id,
                bw_folder_id: folder.id.clone(),
                bw_revision_date: item.revision_date,
                parsed,
            });
        }
    }

    // PHASE 2 — atomic local DB swap. Wipe and rebuild inside a single
    // transaction so a mid-flight failure rolls back to the prior state
    // instead of leaving a half-empty DB.
    //
    // wallet_activity is per-device on-chain history (populated by
    // `wlt scan`) and not stored in Bitwarden. By default the wallets
    // wipe would CASCADE-delete it, losing scan history. We snapshot
    // it first and re-insert any rows whose wallet still exists after
    // the pull.
    let conn = crate::util::db()?;

    // Snapshot wallet_activity before the wipe.
    #[allow(clippy::type_complexity)]
    let activity_snapshot: Vec<(
        String,
        String,
        Option<i64>,
        Option<String>,
        Option<i64>,
        Option<String>,
        String,
    )> = {
        let mut stmt = conn
            .prepare(
                "SELECT wallet_name, chain, last_nonce, last_tx_hash,
                        last_block, last_tx_time, last_scanned
                 FROM wallet_activity",
            )
            .map_err(|e| format!("Query error: {}", e))?;
        let collected: Vec<_> = stmt
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get(1)?,
                    row.get(2)?,
                    row.get(3)?,
                    row.get(4)?,
                    row.get(5)?,
                    row.get(6)?,
                ))
            })
            .map_err(|e| format!("Query error: {}", e))?
            .filter_map(|r| r.ok())
            .collect();
        collected
    };

    let tx = conn
        .unchecked_transaction()
        .map_err(|e| format!("Failed to begin pull transaction: {}", e))?;

    tx.execute_batch(
        "DELETE FROM journal;
         DELETE FROM identities;
         DELETE FROM signers;
         DELETE FROM wallet_links;
         DELETE FROM wallets;
         DELETE FROM contacts;",
    )
    .map_err(|e| format!("Failed to clear local cache: {}", e))?;

    let mut total_wallets = 0;
    for pw in &pending_wallets {
        // Transaction derefs to Connection so insert_wallet works inside the tx.
        insert_wallet(
            &tx,
            &pw.name,
            &pw.address,
            pw.bw_item_id.as_deref(),
            &pw.bw_folder_id,
            pw.bw_revision_date.as_deref(),
            &pw.parsed,
        )?;
        println!("  {} {}", "↓".cyan(), pw.name);
        total_wallets += 1;
    }

    let mut contacts_pulled = 0;
    let now = chrono::Local::now().to_rfc3339();
    for pc in &pending_contacts {
        tx.execute(
            "INSERT INTO contacts (
                name, address, label, chain_family, added, tags,
                bw_item_id, bw_revision_date, updated_at, last_pushed_at
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)",
            rusqlite::params![
                pc.name,
                pc.parsed.address,
                pc.parsed.label,
                pc.parsed.chain_family,
                pc.parsed
                    .added
                    .map(|d| d.to_string())
                    .unwrap_or_else(|| chrono::Local::now().date_naive().to_string()),
                pc.parsed.tags.join(","),
                pc.bw_item_id,
                pc.bw_revision_date,
                now,
            ],
        )
        .map_err(|e| format!("Failed to insert contact {}: {}", pc.name, e))?;
        println!("  {} contact {}", "↓".cyan(), pc.name);
        contacts_pulled += 1;
    }

    // Re-insert wallet_activity for wallets that still exist after the pull.
    // Activity for wallets that no longer exist (deleted from BW since the
    // last scan) is dropped — they're gone anyway.
    let surviving_names: std::collections::HashSet<&str> =
        pending_wallets.iter().map(|w| w.name.as_str()).collect();
    let mut activity_restored = 0;
    for (wallet_name, chain, nonce, tx_hash, block, tx_time, scanned) in &activity_snapshot {
        if !surviving_names.contains(wallet_name.as_str()) {
            continue;
        }
        tx.execute(
            "INSERT INTO wallet_activity (
                wallet_name, chain, last_nonce, last_tx_hash,
                last_block, last_tx_time, last_scanned
            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            rusqlite::params![wallet_name, chain, nonce, tx_hash, block, tx_time, scanned],
        )
        .map_err(|e| format!("Failed to restore activity for {}: {}", wallet_name, e))?;
        activity_restored += 1;
    }

    tx.commit()
        .map_err(|e| format!("Failed to commit pull: {}", e))?;

    println!();
    println!(
        "{} {} wallet{} pulled ({} non-wlt items skipped)",
        "✓".green().bold(),
        total_wallets,
        if total_wallets == 1 { "" } else { "s" },
        skipped
    );
    if contacts_pulled > 0 {
        println!(
            "  {} contact{} pulled",
            contacts_pulled,
            if contacts_pulled == 1 { "" } else { "s" }
        );
    }
    if activity_restored > 0 {
        println!(
            "  {} scan record{} preserved",
            activity_restored,
            if activity_restored == 1 { "" } else { "s" }
        );
    }

    Ok(())
}

fn insert_wallet(
    conn: &Connection,
    name: &str,
    address: &str,
    bw_item_id: Option<&str>,
    bw_folder_id: &str,
    bw_revision_date: Option<&str>,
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
            created, last_audit, seed_ref, env_var, accept_risk, purpose, tags,
            bw_item_id, bw_folder_id, bw_revision_date,
            safe_version, safe_salt_nonce,
            updated_at, last_pushed_at
        ) VALUES (
            ?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12,
            ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22,
            ?23, ?24,
            ?25, ?25
        )",
        rusqlite::params![
            name,
            p.tier.to_string(),
            p.wallet_type.to_string(),
            p.chain_family.to_string(),
            p.chains_deployed.join(","),
            p.chains_planned.join(","),
            address,
            owner,
            p.status.to_string(),
            p.origin.to_string(),
            p.key_storage.to_string(),
            p.threshold,
            created,
            p.last_audit.map(|d: NaiveDate| d.to_string()),
            p.seed_ref,
            p.env_var,
            p.accept_risk,
            p.purpose,
            p.tags.join(","),
            bw_item_id,
            bw_folder_id,
            bw_revision_date,
            p.safe_version,
            p.safe_salt_nonce,
            now,
        ],
    )
    .map_err(|e| format!("Failed to insert wallet {}: {}", name, e))?;

    // Insert wallet_links rows from the parsed [links] section.
    // INSERT OR IGNORE for the same robustness reason as signers/
    // identities — a manually-edited BW item with two links sharing
    // the same label shouldn't abort the entire pull transaction.
    for link in &p.links {
        let rows = conn
            .execute(
                "INSERT OR IGNORE INTO wallet_links (wallet_name, label, url, added)
                 VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![name, link.label, link.url, link.added.to_string()],
            )
            .map_err(|e| format!("Failed to insert link for {}: {}", name, e))?;
        if rows == 0 {
            eprintln!(
                "warning: duplicate link label '{}' on '{}' — kept the first, dropped the rest",
                link.label, name
            );
        }
    }

    // Use INSERT OR IGNORE for signers and identities so a duplicate
    // name (which can happen if a BW item was manually edited and
    // saved with two signers sharing the same name) doesn't abort
    // the entire pull transaction. The first occurrence wins; we
    // print a warning so the user knows to investigate.
    for s in &p.signers {
        let rows = conn
            .execute(
                "INSERT OR IGNORE INTO signers (wallet_name, name, address, device, software, browser_profile, derivation_path)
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
        if rows == 0 {
            eprintln!(
                "warning: duplicate signer '{}' on '{}' — kept the first occurrence, dropped the rest",
                s.name, name
            );
        }
    }

    for id in &p.identities {
        let rows = conn
            .execute(
                "INSERT OR IGNORE INTO identities (wallet_name, identity_type, value, expires)
                 VALUES (?1, ?2, ?3, ?4)",
                rusqlite::params![
                    name,
                    id.identity_type,
                    id.value,
                    id.expires.map(|d| d.to_string()),
                ],
            )
            .map_err(|e| format!("Failed to insert identity for {}: {}", name, e))?;
        if rows == 0 {
            eprintln!(
                "warning: duplicate identity '{}' on '{}' — kept the first occurrence, dropped the rest",
                id.identity_type, name
            );
        }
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
                    created, last_audit, seed_ref, env_var, accept_risk, tags,
                    safe_version, safe_salt_nonce, purpose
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
                    tier: row.get::<_, String>(1)?.parse().unwrap_or(Tier::Hot),
                    wallet_type: row.get::<_, String>(2)?.parse().unwrap_or(WalletType::Eoa),
                    chain_family: row.get::<_, String>(3)?.parse().unwrap_or(ChainFamily::Evm),
                    chains_deployed: split_csv(&chains_deployed),
                    chains_planned: split_csv(&chains_planned),
                    address: row.get(6)?,
                    owner: row.get(7)?,
                    status: row.get::<_, String>(8)?.parse().unwrap_or(Status::Active),
                    origin: row.get::<_, String>(9)?.parse().unwrap_or(Origin::Created),
                    key_storage: row
                        .get::<_, String>(10)?
                        .parse()
                        .unwrap_or(KeyStorage::None),
                    threshold: row.get(11)?,
                    signers: Vec::new(),
                    identities: Vec::new(),
                    tags: split_csv(&tags),
                    journal: Vec::new(),
                    links: Vec::new(),
                    created: NaiveDate::parse_from_str(&created_str, "%Y-%m-%d")
                        .unwrap_or_else(|_| Local::now().date_naive()),
                    last_audit: last_audit_str
                        .and_then(|s| NaiveDate::parse_from_str(&s, "%Y-%m-%d").ok()),
                    seed_ref: row.get(14)?,
                    env_var: row.get(15)?,
                    accept_risk: row.get(16)?,
                    safe_version: row.get(18)?,
                    safe_salt_nonce: row.get(19)?,
                    purpose: row.get(20)?,
                })
            },
        )
        .map_err(|e| format!("Failed to load wallet {}: {}", name, e))?;

    // Load wallet_links — labeled URLs added via `wlt link add`.
    let mut link_stmt = conn
        .prepare("SELECT label, url, added FROM wallet_links WHERE wallet_name = ?1 ORDER BY id")
        .map_err(|e| format!("Query error: {}", e))?;
    wallet.links = link_stmt
        .query_map([name], |row| {
            let added_str: String = row.get(2)?;
            Ok(crate::model::Link {
                label: row.get(0)?,
                url: row.get(1)?,
                added: NaiveDate::parse_from_str(&added_str, "%Y-%m-%d")
                    .unwrap_or_else(|_| Local::now().date_naive()),
            })
        })
        .map_err(|e| format!("Query error: {}", e))?
        .filter_map(|r| r.ok())
        .collect();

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
        .prepare("SELECT identity_type, value, expires FROM identities WHERE wallet_name = ?1")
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
