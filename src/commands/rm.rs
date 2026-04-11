//! `wlt rm <name>` — remove a wallet from both the local cache and
//! Bitwarden.
//!
//! Local cascades to journal, signers, identities, and wallet_activity
//! via foreign key constraints. By default the corresponding Bitwarden
//! item is ALSO moved to trash (recoverable for ~30 days) so the next
//! `wlt sync --pull` doesn't resurrect a wallet the user thought they'd
//! removed. Pass `--keep-remote` to leave Bitwarden untouched.

use std::io::{self, Write};

use colored::Colorize;

use crate::store::bitwarden as bw;

pub fn run(name: &str, force: bool, keep_remote: bool) -> Result<(), String> {
    let conn = crate::util::db()?;

    // Verify wallet exists and gather info for the confirmation prompt.
    // bw_item_id and bw_folder_id are needed to propagate the delete
    // to Bitwarden.
    #[allow(clippy::type_complexity)]
    let info: Option<(
        String,
        String,
        String,
        String,
        Option<String>,
        Option<String>,
    )> = conn
        .query_row(
            "SELECT name, address, tier, status, bw_item_id, bw_folder_id
             FROM wallets WHERE name = ?1",
            [name],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, String>(3)?,
                    row.get::<_, Option<String>>(4)?,
                    row.get::<_, Option<String>>(5)?,
                ))
            },
        )
        .ok();

    let Some((wname, addr, tier, status, bw_item_id, _bw_folder_id)) = info else {
        return Err(crate::util::wallet_not_found(&conn, name));
    };

    let journal_count: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM journal WHERE wallet_name = ?1",
            [name],
            |row| row.get(0),
        )
        .unwrap_or(0);

    // Decide up front whether we'll actually propagate the delete to
    // Bitwarden so the confirmation prompt shows the user what will
    // happen. We attempt BW delete when:
    //   - keep_remote is false, AND
    //   - the wallet has a bw_item_id (otherwise there's nothing to
    //     delete on the remote side)
    let delete_remote = !keep_remote && bw_item_id.as_deref().filter(|s| !s.is_empty()).is_some();

    if !force {
        println!("{}", "About to remove:".bold());
        println!("  {} {}", "name:".dimmed(), wname.cyan());
        println!("  {} {}", "address:".dimmed(), addr);
        println!("  {} {}", "tier:".dimmed(), tier);
        println!("  {} {}", "status:".dimmed(), status);
        println!("  {} {} entries", "journal:".dimmed(), journal_count);
        println!();
        if delete_remote {
            println!(
                "{}",
                "This removes the local record AND moves the Bitwarden item to trash.".yellow()
            );
            println!(
                "{}",
                "  (Bitwarden keeps trashed items recoverable for ~30 days.)".dimmed()
            );
        } else if keep_remote {
            println!(
                "{}",
                "This removes the local record only (--keep-remote).".yellow()
            );
            println!(
                "{}",
                "  The next `wlt sync --pull` will resurrect the wallet.".dimmed()
            );
        } else {
            println!(
                "{}",
                "This removes the local record. No Bitwarden item is linked.".yellow()
            );
        }
        println!();
        print!("Type the wallet name to confirm: ");
        io::stdout().flush().ok();

        let mut input = String::new();
        io::stdin()
            .read_line(&mut input)
            .map_err(|e| format!("Failed to read input: {}", e))?;
        if input.trim() != name {
            return Err("Removal cancelled.".to_string());
        }
    }

    // Propagate to Bitwarden FIRST. If the BW delete fails, we abort
    // and leave the local row intact so the user can retry or fall
    // back to --keep-remote. Deleting local first then finding BW
    // still has the item would be worst-case: the local "delete" is
    // silently undone on the next pull without the user knowing.
    //
    // Hold the process write lock for the duration of the BW delete
    // and the local delete so a concurrent `wlt sync --push` can't
    // observe a half-deleted state and re-push the wallet under us.
    let _lock = if delete_remote {
        Some(crate::util::WriteLock::acquire()?)
    } else {
        None
    };

    if delete_remote {
        let session = std::env::var("BW_SESSION").unwrap_or_default();
        if session.is_empty() || bw::get_status() != bw::BwStatus::Unlocked {
            return Err(format!(
                "Bitwarden session required to delete remote item for {}.\n\
                 Run: export BW_SESSION=$(bw unlock --raw) and try again,\n\
                 or pass --keep-remote to remove the local row only.",
                name
            ));
        }
        let id = bw_item_id.as_deref().unwrap_or_default();
        bw::delete_item(&session, id)
            .map_err(|e| format!("Failed to delete Bitwarden item {}: {}", id, e))?;
        bw::sync_vault(&session).ok();
        println!("  {} Bitwarden item {} moved to trash", "✓".dimmed(), name);
    }

    // Foreign keys cascade journal/signers/identities/wallet_activity
    // when ON DELETE CASCADE is enabled. Make sure FK enforcement is on
    // for this connection.
    conn.execute("PRAGMA foreign_keys = ON", [])
        .map_err(|e| format!("Failed to enable FK: {}", e))?;

    // Wrap local deletes in a transaction so a partial failure doesn't
    // leave orphaned child rows referencing a deleted wallet.
    let tx = conn
        .unchecked_transaction()
        .map_err(|e| format!("Failed to begin rm transaction: {}", e))?;

    // Belt and suspenders: clear dependent tables explicitly even if FKs
    // weren't on when the table was created.
    tx.execute("DELETE FROM journal WHERE wallet_name = ?1", [name])
        .map_err(|e| format!("Failed to delete journal: {}", e))?;
    tx.execute("DELETE FROM signers WHERE wallet_name = ?1", [name])
        .map_err(|e| format!("Failed to delete signers: {}", e))?;
    tx.execute("DELETE FROM identities WHERE wallet_name = ?1", [name])
        .map_err(|e| format!("Failed to delete identities: {}", e))?;
    tx.execute("DELETE FROM wallet_activity WHERE wallet_name = ?1", [name])
        .map_err(|e| format!("Failed to delete activity: {}", e))?;
    tx.execute("DELETE FROM wallet_links WHERE wallet_name = ?1", [name])
        .map_err(|e| format!("Failed to delete links: {}", e))?;
    tx.execute("DELETE FROM wallets WHERE name = ?1", [name])
        .map_err(|e| format!("Failed to delete wallet: {}", e))?;

    tx.commit()
        .map_err(|e| format!("Failed to commit rm: {}", e))?;

    println!("{} {} removed", "✓".green(), name.bold());
    Ok(())
}
