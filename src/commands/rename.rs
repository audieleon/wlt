//! `wlt rename <old> <new>` — rename a wallet locally and in Bitwarden.
//!
//! Renames the row in the `wallets` table, propagates the new name to
//! every child row (`journal`, `signers`, `identities`, `wallet_activity`),
//! and pushes the rename to Bitwarden by editing the BW item's name in
//! place. The whole operation runs inside a single SQLite transaction
//! with `defer_foreign_keys = ON` so the FK references can be updated
//! in any order without violating constraints mid-statement.
//!
//! The Bitwarden push happens BEFORE the local commit so a BW failure
//! aborts cleanly with no local change. Holds the process write lock
//! around the BW push so a concurrent `wlt sync --push` can't observe
//! a half-renamed state.
//!
//! Records a journal entry on the renamed wallet so the rename is
//! visible in `wlt notes <new>`. Bumps `last_pushed_at` to mark the
//! wallet as freshly synced (the rename IS a push), so the dirty
//! counter doesn't immediately re-flag it.

use chrono::Local;
use colored::Colorize;
use rusqlite::Connection;

use crate::store::bitwarden as bw;

pub fn run(old: &str, new: &str) -> Result<(), String> {
    // Trim and validate the new name first so we fail fast on bad
    // input before touching anything.
    let new = new.trim();
    crate::util::validate_wallet_name(new)?;
    if old == new {
        return Err("New name is the same as the old name.".to_string());
    }

    let conn = crate::util::db()?;

    // Check old exists, fetch bw_item_id for the BW push.
    let bw_item_id: Option<String> = match conn.query_row(
        "SELECT bw_item_id FROM wallets WHERE name = ?1",
        [old],
        |row| row.get::<_, Option<String>>(0),
    ) {
        Ok(id) => id,
        Err(_) => return Err(crate::util::wallet_not_found(&conn, old)),
    };

    // Check new doesn't already exist (would violate PRIMARY KEY).
    let new_exists: i64 = conn
        .query_row(
            "SELECT COUNT(*) FROM wallets WHERE name = ?1",
            [new],
            |row| row.get(0),
        )
        .unwrap_or(0);
    if new_exists > 0 {
        return Err(format!(
            "Wallet '{}' already exists. Pick a different new name.",
            new
        ));
    }

    // If the wallet has a Bitwarden item, propagate the rename FIRST.
    // Local rollback on BW failure is automatic because we haven't
    // begun the local transaction yet. If BW push succeeds but the
    // local update fails afterwards, BW has the new name and local
    // has the old; verify-recovery will catch it and the user can
    // run `wlt sync --pull --force` to reconcile.
    let mut new_bw_revision_date: Option<String> = None;
    if let Some(id) = bw_item_id.as_deref().filter(|s| !s.is_empty()) {
        // Hold the process write lock for the duration of the BW
        // edit so a concurrent `wlt sync --push` can't observe a
        // half-renamed state.
        let _lock = crate::util::WriteLock::acquire()?;
        let session = std::env::var("BW_SESSION").unwrap_or_default();
        if session.is_empty() || bw::get_status() != bw::BwStatus::Unlocked {
            return Err(format!(
                "Bitwarden session required to rename remote item for {}.\n\
                 Run: export BW_SESSION=$(bw unlock --raw) and try again.",
                old
            ));
        }

        // Fetch the current BW item, mutate the name, push back.
        let mut item = bw::get_item(&session, id).map_err(crate::util::map_bw_session_error)?;
        item.name = new.to_string();

        new_bw_revision_date =
            bw::update_item(&session, id, &item).map_err(crate::util::map_bw_session_error)?;

        bw::sync_vault(&session).ok();
        println!(
            "  {} Bitwarden item renamed: {} → {}",
            "✓".dimmed(),
            old.dimmed(),
            new.cyan()
        );
    }

    rename_local(&conn, old, new, new_bw_revision_date.as_deref()).map_err(|e| {
        // If the local rename fails AFTER the BW push succeeded,
        // BW has the new name and local has the old name. Print a
        // recovery hint so the user can reconcile manually.
        if bw_item_id.as_deref().filter(|s| !s.is_empty()).is_some() {
            format!(
                "{}\n\
                 Bitwarden item may already be renamed — run `wlt sync --pull --force` \
                 to reconcile.",
                e
            )
        } else {
            e
        }
    })?;

    println!(
        "{} {} → {}",
        "✓".green().bold(),
        old.dimmed(),
        new.bold().cyan()
    );
    Ok(())
}

/// Local-only rename: updates the `wallets` row plus every child
/// table that has a `wallet_name` FK reference. Wrapped in a single
/// SQLite transaction with `defer_foreign_keys = ON` so the FK
/// constraint is checked at COMMIT instead of per-statement, letting
/// us update parent and children in any order.
///
/// Extracted from `run` so it can be unit-tested with an in-memory
/// database without requiring a Bitwarden session.
fn rename_local(
    conn: &Connection,
    old: &str,
    new: &str,
    new_bw_revision_date: Option<&str>,
) -> Result<(), String> {
    conn.execute("PRAGMA foreign_keys = ON", [])
        .map_err(|e| format!("Failed to enable FK: {}", e))?;

    let tx = conn
        .unchecked_transaction()
        .map_err(|e| format!("Failed to begin rename transaction: {}", e))?;

    tx.execute("PRAGMA defer_foreign_keys = ON", [])
        .map_err(|e| format!("Failed to defer FKs: {}", e))?;

    let now = Local::now().to_rfc3339();
    let today = Local::now().date_naive().to_string();

    // Update the parent row first, then propagate to children. With
    // defer_foreign_keys=ON, the order doesn't matter — SQLite checks
    // referential integrity at COMMIT.
    let parent_rows = tx
        .execute(
            "UPDATE wallets
                SET name = ?1,
                    updated_at = ?2,
                    last_pushed_at = ?3,
                    bw_revision_date = COALESCE(?4, bw_revision_date)
              WHERE name = ?5",
            rusqlite::params![new, now, now, new_bw_revision_date, old],
        )
        .map_err(|e| format!("Failed to rename wallets row: {}", e))?;
    if parent_rows == 0 {
        return Err(format!("Wallet '{}' disappeared mid-rename.", old));
    }

    // Children: every table that has a wallet_name FK pointing at wallets.
    tx.execute(
        "UPDATE journal SET wallet_name = ?1 WHERE wallet_name = ?2",
        rusqlite::params![new, old],
    )
    .map_err(|e| format!("Failed to update journal references: {}", e))?;

    tx.execute(
        "UPDATE signers SET wallet_name = ?1 WHERE wallet_name = ?2",
        rusqlite::params![new, old],
    )
    .map_err(|e| format!("Failed to update signers references: {}", e))?;

    tx.execute(
        "UPDATE identities SET wallet_name = ?1 WHERE wallet_name = ?2",
        rusqlite::params![new, old],
    )
    .map_err(|e| format!("Failed to update identities references: {}", e))?;

    tx.execute(
        "UPDATE wallet_activity SET wallet_name = ?1 WHERE wallet_name = ?2",
        rusqlite::params![new, old],
    )
    .map_err(|e| format!("Failed to update wallet_activity references: {}", e))?;

    tx.execute(
        "UPDATE wallet_links SET wallet_name = ?1 WHERE wallet_name = ?2",
        rusqlite::params![new, old],
    )
    .map_err(|e| format!("Failed to update wallet_links references: {}", e))?;

    // Add an audit-trail journal entry on the renamed wallet so the
    // history shows where the name came from.
    tx.execute(
        "INSERT INTO journal (wallet_name, date, text, tx_hash, tx_chain)
         VALUES (?1, ?2, ?3, NULL, NULL)",
        rusqlite::params![new, today, format!("Renamed from '{}'", old)],
    )
    .map_err(|e| format!("Failed to journal rename: {}", e))?;

    tx.commit()
        .map_err(|e| format!("Failed to commit rename: {}", e))?;

    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Build an in-memory DB with the minimal schema needed to test
    /// the rename cascade. Mirrors the production schema for the
    /// columns that matter to this test.
    fn setup_test_db() -> Connection {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "
            PRAGMA foreign_keys = ON;
            CREATE TABLE wallets (
                name              TEXT PRIMARY KEY,
                tier              TEXT NOT NULL,
                wallet_type       TEXT NOT NULL,
                chain_family      TEXT NOT NULL,
                chains_deployed   TEXT NOT NULL DEFAULT '',
                chains_planned    TEXT NOT NULL DEFAULT '',
                address           TEXT NOT NULL,
                owner             TEXT NOT NULL DEFAULT 'personal',
                status            TEXT NOT NULL DEFAULT 'active',
                origin            TEXT NOT NULL DEFAULT 'created',
                key_storage       TEXT NOT NULL DEFAULT 'none',
                threshold         TEXT,
                created           TEXT NOT NULL,
                last_audit        TEXT,
                seed_ref          TEXT,
                env_var           TEXT,
                accept_risk       TEXT,
                tags              TEXT NOT NULL DEFAULT '',
                bw_item_id        TEXT,
                bw_folder_id      TEXT,
                bw_revision_date  TEXT,
                updated_at        TEXT NOT NULL,
                last_pushed_at    TEXT
            );
            CREATE TABLE signers (
                id              INTEGER PRIMARY KEY AUTOINCREMENT,
                wallet_name     TEXT NOT NULL REFERENCES wallets(name) ON DELETE CASCADE,
                name            TEXT NOT NULL,
                address         TEXT NOT NULL,
                device          TEXT NOT NULL,
                software        TEXT NOT NULL,
                browser_profile TEXT,
                derivation_path TEXT,
                UNIQUE(wallet_name, name)
            );
            CREATE TABLE identities (
                id              INTEGER PRIMARY KEY AUTOINCREMENT,
                wallet_name     TEXT NOT NULL REFERENCES wallets(name) ON DELETE CASCADE,
                identity_type   TEXT NOT NULL,
                value           TEXT NOT NULL,
                expires         TEXT,
                UNIQUE(wallet_name, identity_type)
            );
            CREATE TABLE journal (
                id              INTEGER PRIMARY KEY AUTOINCREMENT,
                wallet_name     TEXT NOT NULL REFERENCES wallets(name) ON DELETE CASCADE,
                date            TEXT NOT NULL,
                text            TEXT NOT NULL,
                tx_hash         TEXT,
                tx_chain        TEXT
            );
            CREATE TABLE wallet_activity (
                wallet_name     TEXT NOT NULL REFERENCES wallets(name) ON DELETE CASCADE,
                chain           TEXT NOT NULL,
                last_nonce      INTEGER,
                last_tx_hash    TEXT,
                last_block      INTEGER,
                last_tx_time    TEXT,
                last_scanned    TEXT NOT NULL,
                PRIMARY KEY (wallet_name, chain)
            );
            CREATE TABLE wallet_links (
                id              INTEGER PRIMARY KEY AUTOINCREMENT,
                wallet_name     TEXT NOT NULL REFERENCES wallets(name) ON DELETE CASCADE,
                label           TEXT NOT NULL,
                url             TEXT NOT NULL,
                added           TEXT NOT NULL,
                UNIQUE(wallet_name, label)
            );
            ",
        )
        .unwrap();
        conn
    }

    /// Insert a wallet plus one row in every child table, all
    /// referencing `name`. Used by the cascade tests below.
    fn insert_wallet_with_children(conn: &Connection, name: &str) {
        conn.execute(
            "INSERT INTO wallets (name, tier, wallet_type, chain_family, address, created, updated_at)
             VALUES (?1, 'hot', 'eoa', 'evm', '0xabc', '2026-01-01', '2026-01-01T00:00:00Z')",
            [name],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO journal (wallet_name, date, text) VALUES (?1, '2026-01-01', 'first')",
            [name],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO signers (wallet_name, name, address, device, software)
             VALUES (?1, 'sig-a', '0xdef', 'ledger', 'ledger-live')",
            [name],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO identities (wallet_name, identity_type, value)
             VALUES (?1, 'ens', 'audieleon.eth')",
            [name],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO wallet_activity (wallet_name, chain, last_scanned)
             VALUES (?1, 'eth', '2026-01-01T00:00:00Z')",
            [name],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO wallet_links (wallet_name, label, url, added)
             VALUES (?1, 'dashboard', 'https://example.com/dash', '2026-01-01')",
            [name],
        )
        .unwrap();
    }

    fn count_with_name(conn: &Connection, table: &str, name: &str) -> i64 {
        let q = format!("SELECT COUNT(*) FROM {} WHERE wallet_name = ?1", table);
        conn.query_row(&q, [name], |row| row.get(0)).unwrap()
    }

    #[test]
    fn rename_propagates_to_all_child_tables() {
        let conn = setup_test_db();
        insert_wallet_with_children(&conn, "old-name");

        rename_local(&conn, "old-name", "new-name", None).expect("rename should succeed");

        // Parent moved
        let parent_rows: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM wallets WHERE name = ?1",
                ["new-name"],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(parent_rows, 1, "wallet row should be at the new name");

        let old_rows: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM wallets WHERE name = ?1",
                ["old-name"],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(old_rows, 0, "wallet row should be gone from the old name");

        // Children all moved
        assert_eq!(count_with_name(&conn, "signers", "new-name"), 1);
        assert_eq!(count_with_name(&conn, "identities", "new-name"), 1);
        // journal has the original entry PLUS the auto-added rename audit entry
        assert_eq!(count_with_name(&conn, "journal", "new-name"), 2);
        assert_eq!(count_with_name(&conn, "wallet_activity", "new-name"), 1);
        assert_eq!(count_with_name(&conn, "wallet_links", "new-name"), 1);

        // Old children all gone
        assert_eq!(count_with_name(&conn, "signers", "old-name"), 0);
        assert_eq!(count_with_name(&conn, "identities", "old-name"), 0);
        assert_eq!(count_with_name(&conn, "journal", "old-name"), 0);
        assert_eq!(count_with_name(&conn, "wallet_activity", "old-name"), 0);
        assert_eq!(count_with_name(&conn, "wallet_links", "old-name"), 0);
    }

    #[test]
    fn rename_writes_audit_journal_entry() {
        let conn = setup_test_db();
        insert_wallet_with_children(&conn, "alpha");
        rename_local(&conn, "alpha", "beta", None).unwrap();

        let audit_text: String = conn
            .query_row(
                "SELECT text FROM journal WHERE wallet_name = 'beta' AND text LIKE 'Renamed%'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert!(
            audit_text.contains("alpha"),
            "audit entry should mention old name, got: {}",
            audit_text
        );
    }

    #[test]
    fn rename_marks_wallet_as_synced() {
        let conn = setup_test_db();
        insert_wallet_with_children(&conn, "x");
        rename_local(&conn, "x", "y", Some("2026-04-10T12:00:00Z")).unwrap();

        let (updated_at, last_pushed_at, bw_revision_date): (
            String,
            Option<String>,
            Option<String>,
        ) = conn
            .query_row(
                "SELECT updated_at, last_pushed_at, bw_revision_date FROM wallets WHERE name = 'y'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .unwrap();

        assert_eq!(
            updated_at,
            last_pushed_at.unwrap_or_default(),
            "rename should leave the wallet in synced state (updated_at == last_pushed_at)"
        );
        assert_eq!(
            bw_revision_date.as_deref(),
            Some("2026-04-10T12:00:00Z"),
            "rename should record the new bw_revision_date when one is supplied"
        );
    }

    #[test]
    fn rename_missing_wallet_errors_cleanly() {
        let conn = setup_test_db();
        // No insert.
        let err = rename_local(&conn, "ghost", "new", None)
            .expect_err("rename of nonexistent wallet should fail");
        assert!(err.contains("disappeared") || err.contains("ghost"));
    }

    #[test]
    fn rename_to_existing_name_fails_at_commit() {
        // The pre-flight name-collision check is in `run`, not in
        // rename_local. At the SQL layer, attempting to rename to
        // an existing name violates the PRIMARY KEY and the COMMIT
        // (or the parent UPDATE) errors out.
        let conn = setup_test_db();
        insert_wallet_with_children(&conn, "first");
        // Insert a second wallet with no children, just to occupy the
        // target name.
        conn.execute(
            "INSERT INTO wallets (name, tier, wallet_type, chain_family, address, created, updated_at)
             VALUES ('second', 'hot', 'eoa', 'evm', '0xdef', '2026-01-01', '2026-01-01T00:00:00Z')",
            [],
        )
        .unwrap();

        let result = rename_local(&conn, "first", "second", None);
        assert!(
            result.is_err(),
            "renaming onto an existing name should error"
        );

        // Make sure the failed rename didn't half-commit anything.
        // 'first' should still exist, 'second' should still be the
        // unrelated wallet.
        let first_rows: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM wallets WHERE name = 'first'",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(first_rows, 1, "rollback should preserve 'first'");
    }

    #[test]
    fn rename_cascades_multiple_links() {
        // Sanity check: the wallet_links UPDATE works on multiple
        // rows for a single wallet, not just the one inserted by the
        // standard helper. The SQL is the same for any row count, but
        // a regression in the WHERE clause (e.g., adding a wrong AND)
        // would silently leave some rows behind.
        let conn = setup_test_db();
        insert_wallet_with_children(&conn, "multi");
        // Add two more links beyond the one the helper inserts.
        conn.execute(
            "INSERT INTO wallet_links (wallet_name, label, url, added)
             VALUES ('multi', 'safe', 'https://app.safe.global/x', '2026-01-02')",
            [],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO wallet_links (wallet_name, label, url, added)
             VALUES ('multi', 'explorer', 'https://etherscan.io/y', '2026-01-03')",
            [],
        )
        .unwrap();
        assert_eq!(count_with_name(&conn, "wallet_links", "multi"), 3);

        rename_local(&conn, "multi", "renamed", None).unwrap();

        assert_eq!(count_with_name(&conn, "wallet_links", "multi"), 0);
        assert_eq!(count_with_name(&conn, "wallet_links", "renamed"), 3);

        // Spot-check that the actual link rows are intact, not just
        // the row count.
        let labels: Vec<String> = {
            let mut stmt = conn
                .prepare(
                    "SELECT label FROM wallet_links WHERE wallet_name = 'renamed' ORDER BY label",
                )
                .unwrap();
            stmt.query_map([], |row| row.get::<_, String>(0))
                .unwrap()
                .filter_map(|r| r.ok())
                .collect()
        };
        assert_eq!(labels, vec!["dashboard", "explorer", "safe"]);
    }

    #[test]
    fn rename_preserves_unrelated_wallets() {
        let conn = setup_test_db();
        insert_wallet_with_children(&conn, "target");
        insert_wallet_with_children(&conn, "bystander");

        rename_local(&conn, "target", "renamed", None).unwrap();

        // Bystander untouched
        assert_eq!(count_with_name(&conn, "signers", "bystander"), 1);
        assert_eq!(count_with_name(&conn, "identities", "bystander"), 1);
        assert_eq!(count_with_name(&conn, "journal", "bystander"), 1);
        assert_eq!(count_with_name(&conn, "wallet_activity", "bystander"), 1);
    }
}
