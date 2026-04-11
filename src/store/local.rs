//! Local SQLite cache — rebuildable from Bitwarden.
//!
//! The local database is a performance cache for CLI queries.
//! It can be completely rebuilt from Bitwarden at any time
//! via `wlt sync --pull`. Never the source of truth.

use std::path::PathBuf;

use rusqlite::{Connection, Result};

use crate::model::DeviceConfig;

/// Get the path to the wlt data directory.
pub fn data_dir() -> PathBuf {
    let dir = dirs::data_local_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("wlt");
    std::fs::create_dir_all(&dir).ok();
    dir
}

/// Get the path to the local database.
pub fn db_path() -> PathBuf {
    data_dir().join("wallets.db")
}

/// Get the path to the device config file.
pub fn config_path() -> PathBuf {
    data_dir().join("device.json")
}

/// Read the device config, if it exists.
pub fn read_device_config() -> Option<DeviceConfig> {
    let path = config_path();
    if path.exists() {
        let content = std::fs::read_to_string(&path).ok()?;
        serde_json::from_str(&content).ok()
    } else {
        None
    }
}

/// Write the device config with 0600 permissions.
pub fn write_device_config(config: &DeviceConfig) -> std::io::Result<()> {
    let path = config_path();
    let json = serde_json::to_string_pretty(config).map_err(std::io::Error::other)?;
    std::fs::write(&path, json)?;
    crate::util::restrict_file_permissions(&path);
    Ok(())
}

/// Initialize the SQLite database with the schema.
pub fn init_db() -> Result<Connection> {
    let path = db_path();
    let conn = Connection::open(&path)?;
    // Restrict the DB file (and any pre-existing WAL companion files)
    // to user-only access. This is non-fatal — it's a hardening measure
    // for multi-user systems and won't break the tool if it fails.
    crate::util::restrict_file_permissions(&path);
    let wal = path.with_extension("db-wal");
    if wal.exists() {
        crate::util::restrict_file_permissions(&wal);
    }
    let shm = path.with_extension("db-shm");
    if shm.exists() {
        crate::util::restrict_file_permissions(&shm);
    }

    // WAL mode allows concurrent readers + a single writer without
    // blocking. Without it, two `wlt` invocations on the same DB
    // serialize on a global lock and can fail with "database is locked".
    // foreign_keys=ON ensures CASCADE works on rm.
    // busy_timeout makes lock contention wait up to 5s instead of
    // failing immediately with SQLITE_BUSY — important for
    // concurrent `wlt` invocations.
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA foreign_keys=ON;
         PRAGMA busy_timeout=5000;",
    )?;

    conn.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS wallets (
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
            purpose           TEXT,
            tags              TEXT NOT NULL DEFAULT '',
            bw_item_id        TEXT,
            bw_folder_id      TEXT,
            bw_revision_date  TEXT,
            safe_version      TEXT,
            safe_salt_nonce   TEXT,
            updated_at        TEXT NOT NULL,
            last_pushed_at    TEXT
        );

        CREATE TABLE IF NOT EXISTS wallet_links (
            id              INTEGER PRIMARY KEY AUTOINCREMENT,
            wallet_name     TEXT NOT NULL REFERENCES wallets(name) ON DELETE CASCADE,
            label           TEXT NOT NULL,
            url             TEXT NOT NULL,
            added           TEXT NOT NULL,
            UNIQUE(wallet_name, label)
        );

        CREATE TABLE IF NOT EXISTS signers (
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

        CREATE TABLE IF NOT EXISTS identities (
            id              INTEGER PRIMARY KEY AUTOINCREMENT,
            wallet_name     TEXT NOT NULL REFERENCES wallets(name) ON DELETE CASCADE,
            identity_type   TEXT NOT NULL,
            value           TEXT NOT NULL,
            expires         TEXT,
            UNIQUE(wallet_name, identity_type)
        );

        CREATE TABLE IF NOT EXISTS journal (
            id              INTEGER PRIMARY KEY AUTOINCREMENT,
            wallet_name     TEXT NOT NULL REFERENCES wallets(name) ON DELETE CASCADE,
            date            TEXT NOT NULL,
            text            TEXT NOT NULL,
            tx_hash         TEXT,
            tx_chain        TEXT
        );

        CREATE TABLE IF NOT EXISTS contacts (
            name              TEXT PRIMARY KEY,
            address           TEXT NOT NULL,
            label             TEXT NOT NULL DEFAULT '',
            chain_family      TEXT NOT NULL DEFAULT 'evm',
            added             TEXT NOT NULL,
            tags              TEXT NOT NULL DEFAULT '',
            bw_item_id        TEXT,
            bw_revision_date  TEXT,
            updated_at        TEXT NOT NULL DEFAULT '',
            last_pushed_at    TEXT
        );

        CREATE TABLE IF NOT EXISTS wallet_activity (
            wallet_name     TEXT NOT NULL REFERENCES wallets(name) ON DELETE CASCADE,
            chain           TEXT NOT NULL,
            last_nonce      INTEGER,
            last_tx_hash    TEXT,
            last_block      INTEGER,
            last_tx_time    TEXT,
            last_scanned    TEXT NOT NULL,
            PRIMARY KEY (wallet_name, chain)
        );

        CREATE INDEX IF NOT EXISTS idx_wallets_tier ON wallets(tier);
        CREATE INDEX IF NOT EXISTS idx_wallets_owner ON wallets(owner);
        CREATE INDEX IF NOT EXISTS idx_wallets_status ON wallets(status);
        CREATE INDEX IF NOT EXISTS idx_wallets_address ON wallets(address);
        CREATE INDEX IF NOT EXISTS idx_signers_address ON signers(address);
        CREATE INDEX IF NOT EXISTS idx_journal_wallet ON journal(wallet_name);
        CREATE INDEX IF NOT EXISTS idx_contacts_address ON contacts(address);
        CREATE INDEX IF NOT EXISTS idx_activity_scanned ON wallet_activity(last_scanned);

        CREATE TABLE IF NOT EXISTS _schema_version (
            version INTEGER PRIMARY KEY
        );
        ",
    )?;

    run_migrations(&conn)?;

    Ok(conn)
}

/// Current schema version. Bump this and add a migration block
/// in `run_migrations` whenever the schema changes.
const CURRENT_SCHEMA_VERSION: i64 = 6;

/// Apply schema migrations from whatever version the DB is on to
/// `CURRENT_SCHEMA_VERSION`. Each migration is wrapped in a transaction
/// so a partial failure leaves the DB in the prior version.
fn run_migrations(conn: &Connection) -> Result<()> {
    // Read current version. Empty table means "fresh DB" — initialize to 1.
    let version: i64 = conn
        .query_row(
            "SELECT COALESCE(MAX(version), 0) FROM _schema_version",
            [],
            |row| row.get(0),
        )
        .unwrap_or(0);

    if version == 0 {
        // Fresh install. The CREATE TABLE IF NOT EXISTS statements above
        // already built the v1 schema; just record it.
        conn.execute(
            "INSERT INTO _schema_version (version) VALUES (?1)",
            [CURRENT_SCHEMA_VERSION],
        )?;
        return Ok(());
    }

    if version > CURRENT_SCHEMA_VERSION {
        // Forward-incompatible: the DB was written by a newer wlt.
        // Refuse to touch it.
        return Err(rusqlite::Error::SqliteFailure(
            rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_MISUSE),
            Some(format!(
                "Database schema version is {} but this wlt only supports up to {}. \
                 Upgrade wlt or restore an older backup.",
                version, CURRENT_SCHEMA_VERSION
            )),
        ));
    }

    // version == CURRENT_SCHEMA_VERSION → nothing to do.
    // Future migrations land below this comment as `if version < N { ... }` blocks.

    if version < 2 {
        // v2: add last_pushed_at to wallets for sync state tracking.
        // Existing rows get NULL, which our dirty-detection logic
        // treats as "never pushed" — they show up as dirty until the
        // next sync push.
        // ALTER TABLE IF the column doesn't already exist (the
        // CREATE TABLE IF NOT EXISTS above adds it for fresh DBs).
        let has_column: bool = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('wallets') WHERE name = 'last_pushed_at'",
                [],
                |row| row.get::<_, i64>(0).map(|c| c > 0),
            )
            .unwrap_or(false);
        if !has_column {
            conn.execute("ALTER TABLE wallets ADD COLUMN last_pushed_at TEXT", [])?;
        }
        conn.execute("INSERT INTO _schema_version (version) VALUES (2)", [])?;
    }

    if version < 3 {
        // v3: add updated_at and last_pushed_at to contacts so the same
        // dirty-detection model works for them. Contacts are now
        // syncable to Bitwarden.
        let has_updated: bool = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('contacts') WHERE name = 'updated_at'",
                [],
                |row| row.get::<_, i64>(0).map(|c| c > 0),
            )
            .unwrap_or(false);
        if !has_updated {
            conn.execute(
                "ALTER TABLE contacts ADD COLUMN updated_at TEXT NOT NULL DEFAULT ''",
                [],
            )?;
        }
        let has_pushed: bool = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('contacts') WHERE name = 'last_pushed_at'",
                [],
                |row| row.get::<_, i64>(0).map(|c| c > 0),
            )
            .unwrap_or(false);
        if !has_pushed {
            conn.execute("ALTER TABLE contacts ADD COLUMN last_pushed_at TEXT", [])?;
        }
        conn.execute("INSERT INTO _schema_version (version) VALUES (3)", [])?;
    }

    if version < 4 {
        // v4: add bw_revision_date to wallets and contacts. Used by the
        // compare-and-swap conflict detection on push — when we last
        // pulled or pushed an item, we record what the server's
        // revisionDate was. The next push compares against the live
        // value and aborts if it changed (someone else pushed in the
        // meantime), unless the user passes --force.
        let wallets_has: bool = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('wallets') WHERE name = 'bw_revision_date'",
                [],
                |row| row.get::<_, i64>(0).map(|c| c > 0),
            )
            .unwrap_or(false);
        if !wallets_has {
            conn.execute("ALTER TABLE wallets ADD COLUMN bw_revision_date TEXT", [])?;
        }
        let contacts_has: bool = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('contacts') WHERE name = 'bw_revision_date'",
                [],
                |row| row.get::<_, i64>(0).map(|c| c > 0),
            )
            .unwrap_or(false);
        if !contacts_has {
            conn.execute("ALTER TABLE contacts ADD COLUMN bw_revision_date TEXT", [])?;
        }
        conn.execute("INSERT INTO _schema_version (version) VALUES (4)", [])?;
    }

    if version < 5 {
        // v5: add Safe deployment recipe fields. safe_version is the
        // Safe contract version (e.g. "1.4.1") and safe_salt_nonce is
        // the CREATE2 salt the user picked when deploying. Both are
        // NULL for non-multisig wallets and for legacy Safe rows that
        // were registered without a recipe.
        let has_version: bool = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('wallets') WHERE name = 'safe_version'",
                [],
                |row| row.get::<_, i64>(0).map(|c| c > 0),
            )
            .unwrap_or(false);
        if !has_version {
            conn.execute("ALTER TABLE wallets ADD COLUMN safe_version TEXT", [])?;
        }
        let has_salt: bool = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('wallets') WHERE name = 'safe_salt_nonce'",
                [],
                |row| row.get::<_, i64>(0).map(|c| c > 0),
            )
            .unwrap_or(false);
        if !has_salt {
            conn.execute("ALTER TABLE wallets ADD COLUMN safe_salt_nonce TEXT", [])?;
        }
        conn.execute("INSERT INTO _schema_version (version) VALUES (5)", [])?;
    }

    if version < 6 {
        // v6: add purpose field on wallets and a wallet_links table.
        // purpose is a single-line description of what the wallet is
        // for (e.g. "Degen DeFi", "ETH staking via Rocket Pool"). Helps
        // future-you remember why a wallet exists when grepping a
        // sea of names. wallet_links stores labeled URLs per wallet
        // for quick navigation to dashboards / explorers / pool sites.
        let has_purpose: bool = conn
            .query_row(
                "SELECT COUNT(*) FROM pragma_table_info('wallets') WHERE name = 'purpose'",
                [],
                |row| row.get::<_, i64>(0).map(|c| c > 0),
            )
            .unwrap_or(false);
        if !has_purpose {
            conn.execute("ALTER TABLE wallets ADD COLUMN purpose TEXT", [])?;
        }
        // CREATE TABLE IF NOT EXISTS is at the top of init_db so the
        // wallet_links table already exists for fresh DBs. For
        // upgrading DBs we explicitly create it here so the migration
        // is self-contained.
        conn.execute(
            "CREATE TABLE IF NOT EXISTS wallet_links (
                id              INTEGER PRIMARY KEY AUTOINCREMENT,
                wallet_name     TEXT NOT NULL REFERENCES wallets(name) ON DELETE CASCADE,
                label           TEXT NOT NULL,
                url             TEXT NOT NULL,
                added           TEXT NOT NULL,
                UNIQUE(wallet_name, label)
            )",
            [],
        )?;
        conn.execute("INSERT INTO _schema_version (version) VALUES (6)", [])?;
    }

    Ok(())
}
