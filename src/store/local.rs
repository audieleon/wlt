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

/// Write the device config.
pub fn write_device_config(config: &DeviceConfig) -> std::io::Result<()> {
    let path = config_path();
    let json = serde_json::to_string_pretty(config)
        .map_err(|e| std::io::Error::new(std::io::ErrorKind::Other, e))?;
    std::fs::write(path, json)
}

/// Initialize the SQLite database with the schema.
pub fn init_db() -> Result<Connection> {
    let conn = Connection::open(db_path())?;

    // WAL mode allows concurrent readers + a single writer without
    // blocking. Without it, two `wlt` invocations on the same DB
    // serialize on a global lock and can fail with "database is locked".
    // foreign_keys=ON ensures CASCADE works on rm.
    conn.execute_batch(
        "PRAGMA journal_mode=WAL;
         PRAGMA foreign_keys=ON;",
    )?;

    conn.execute_batch(
        "
        CREATE TABLE IF NOT EXISTS wallets (
            name            TEXT PRIMARY KEY,
            tier            TEXT NOT NULL,
            wallet_type     TEXT NOT NULL,
            chain_family    TEXT NOT NULL,
            chains_deployed TEXT NOT NULL DEFAULT '',
            chains_planned  TEXT NOT NULL DEFAULT '',
            address         TEXT NOT NULL,
            owner           TEXT NOT NULL DEFAULT 'personal',
            status          TEXT NOT NULL DEFAULT 'active',
            origin          TEXT NOT NULL DEFAULT 'created',
            key_storage     TEXT NOT NULL DEFAULT 'none',
            threshold       TEXT,
            created         TEXT NOT NULL,
            last_audit      TEXT,
            seed_ref        TEXT,
            env_var         TEXT,
            accept_risk     TEXT,
            tags            TEXT NOT NULL DEFAULT '',
            bw_item_id      TEXT,
            bw_folder_id    TEXT,
            updated_at      TEXT NOT NULL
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
            name            TEXT PRIMARY KEY,
            address         TEXT NOT NULL,
            label           TEXT NOT NULL DEFAULT '',
            chain_family    TEXT NOT NULL DEFAULT 'evm',
            added           TEXT NOT NULL,
            tags            TEXT NOT NULL DEFAULT '',
            bw_item_id      TEXT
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
        ",
    )?;

    Ok(conn)
}
