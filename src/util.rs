//! Small shared helpers used across many command modules.
//!
//! Anything that's a one-liner repeated more than 3 times belongs here:
//!   - `db()` opens the local SQLite cache with a uniform error message
//!   - `print_sync_hint()` prints the dimmed footer reminding the user
//!     to push to Bitwarden after a local mutation
//!   - `escape_like()` escapes SQL LIKE wildcards for safe substring search
//!   - `DynamicQuery` builds parameterized queries with positional binds
//!     without the `Vec<Box<dyn ToSql>>` boilerplate every dynamic query
//!     was reinventing

use std::fmt::Write as _;

use colored::Colorize;
use rusqlite::Connection;

use crate::store::local;

/// Open the local SQLite database with a consistent error message.
/// Replaces the `let conn = local::init_db().map_err(...)?` pattern that
/// was repeated in every command module.
pub fn db() -> Result<Connection, String> {
    local::init_db().map_err(|e| format!("Database error: {}", e))
}

/// Suggest a close wallet name match for a typo'd input. Returns the
/// best candidate from the wallets table within Levenshtein distance 3,
/// or None if no match is close enough. Used to enrich "wallet not
/// found" errors with a "did you mean...?" hint.
pub fn suggest_wallet_name(conn: &Connection, target: &str) -> Option<String> {
    let mut stmt = conn.prepare("SELECT name FROM wallets").ok()?;
    let names: Vec<String> = stmt
        .query_map([], |row| row.get::<_, String>(0))
        .ok()?
        .filter_map(|r| r.ok())
        .collect();

    let target_lower = target.to_lowercase();
    let max_distance = (target.len() / 3).clamp(2, 3);

    names
        .into_iter()
        .map(|name| {
            let dist = levenshtein(&target_lower, &name.to_lowercase());
            (name, dist)
        })
        .filter(|(_, d)| *d <= max_distance)
        .min_by_key(|(_, d)| *d)
        .map(|(name, _)| name)
}

/// Edit distance between two strings — used for typo suggestions.
/// Standard Wagner-Fischer DP, no allocations beyond two row vectors.
fn levenshtein(a: &str, b: &str) -> usize {
    let a: Vec<char> = a.chars().collect();
    let b: Vec<char> = b.chars().collect();
    if a.is_empty() {
        return b.len();
    }
    if b.is_empty() {
        return a.len();
    }
    let mut prev: Vec<usize> = (0..=b.len()).collect();
    let mut curr: Vec<usize> = vec![0; b.len() + 1];
    for (i, &ca) in a.iter().enumerate() {
        curr[0] = i + 1;
        for (j, &cb) in b.iter().enumerate() {
            let cost = if ca == cb { 0 } else { 1 };
            curr[j + 1] = (curr[j] + 1).min(prev[j + 1] + 1).min(prev[j] + cost);
        }
        std::mem::swap(&mut prev, &mut curr);
    }
    prev[b.len()]
}

/// Format an error message for a missing wallet, with a "did you mean"
/// hint if there's a close match in the DB.
pub fn wallet_not_found(conn: &Connection, name: &str) -> String {
    match suggest_wallet_name(conn, name) {
        Some(suggestion) => format!(
            "Wallet '{}' not found. Did you mean '{}'?",
            name, suggestion
        ),
        None => format!("Wallet '{}' not found.", name),
    }
}

/// Print the dimmed reminder that local changes need to be synced.
/// Use after any mutation that touches the local DB but not Bitwarden.
pub fn print_sync_hint() {
    println!();
    println!("{}", "Run `wlt sync` to push to Bitwarden.".dimmed());
}

/// Count wallets in the local DB that have unpushed changes.
///
/// "Dirty" means either:
///   - last_pushed_at IS NULL (never pushed), OR
///   - updated_at > last_pushed_at (modified after last successful push)
pub fn count_dirty_wallets(conn: &Connection) -> i64 {
    conn.query_row(
        "SELECT COUNT(*) FROM wallets
         WHERE last_pushed_at IS NULL
            OR updated_at > last_pushed_at",
        [],
        |row| row.get(0),
    )
    .unwrap_or(0)
}

/// True if a specific wallet has unpushed changes.
pub fn is_wallet_dirty(conn: &Connection, name: &str) -> bool {
    conn.query_row(
        "SELECT 1 FROM wallets
         WHERE name = ?1
           AND (last_pushed_at IS NULL OR updated_at > last_pushed_at)",
        [name],
        |row| row.get::<_, i64>(0),
    )
    .is_ok()
}

/// Mark a wallet as freshly synced (sets last_pushed_at to NOW).
/// Called from sync push after each successful BW item write.
pub fn mark_wallet_synced(conn: &Connection, name: &str) -> Result<(), String> {
    let now = chrono::Local::now().to_rfc3339();
    conn.execute(
        "UPDATE wallets SET last_pushed_at = ?1 WHERE name = ?2",
        rusqlite::params![now, name],
    )
    .map(|_| ())
    .map_err(|e| format!("Failed to mark wallet synced: {}", e))
}

/// Validate that an `owner` string is safe to use as a Bitwarden folder
/// name segment. Allows ASCII letters, digits, hyphens, and underscores
/// only — rejects path separators, dot-traversal, whitespace, and other
/// special characters that could confuse downstream tools.
pub fn validate_owner(owner: &str) -> Result<(), String> {
    validate_identifier("owner", owner)
}

/// Validate that a `name` string is safe to use as a wallet name. Same
/// rules as `validate_owner`: ASCII letters, digits, hyphen, underscore,
/// 1-64 chars. Used by wlt create / register / rename to keep names
/// safe for SQL primary keys, Bitwarden item names, and shell args.
pub fn validate_wallet_name(name: &str) -> Result<(), String> {
    validate_identifier("wallet name", name)
}

/// Shared identifier validator. Allows ASCII letters, digits, hyphen,
/// underscore. 1-64 chars. The `field` argument is used in error
/// messages so the user knows whether they got "owner" or "wallet name"
/// rules wrong.
fn validate_identifier(field: &str, value: &str) -> Result<(), String> {
    if value.is_empty() {
        return Err(format!("{} cannot be empty", field));
    }
    if value.len() > 64 {
        return Err(format!("{} cannot exceed 64 characters", field));
    }
    if !value
        .chars()
        .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
    {
        return Err(format!(
            "{} must be ASCII letters, digits, '-', or '_' (got '{}')",
            field, value
        ));
    }
    Ok(())
}

/// Tighten file permissions on a file containing secrets to user-only
/// read/write (0600 on Unix). Files holding API keys (rpc.toml,
/// config.toml), wallet metadata (wallets.db), and the device config
/// must not be world- or group-readable on multi-user systems.
///
/// On Windows this is a no-op — Windows ACLs work differently and the
/// per-user data dir already restricts access. Failure to chmod is
/// non-fatal: we log a warning but don't break the operation.
pub fn restrict_file_permissions(path: &std::path::Path) {
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        if let Ok(metadata) = std::fs::metadata(path) {
            let mut perms = metadata.permissions();
            perms.set_mode(0o600);
            if let Err(e) = std::fs::set_permissions(path, perms) {
                eprintln!(
                    "warning: failed to restrict permissions on {}: {}",
                    path.display(),
                    e
                );
            }
        }
    }
    #[cfg(not(unix))]
    {
        let _ = path;
    }
}

// ── Bitwarden session error helpers (P5) ────────────────────────────

/// Standard message instructing the user to re-unlock their vault.
/// Use this whenever a BW operation fails because the session is gone
/// so all sites surface the same recovery instructions.
pub fn session_expired_msg() -> String {
    "Bitwarden session expired or vault is locked.\n\
     Run: export BW_SESSION=$(bw unlock --raw) and try the command again."
        .to_string()
}

/// Inspect a raw error string from a `bw` subprocess call and, if it
/// looks like a session/auth failure, replace it with `session_expired_msg`.
/// Other errors pass through unchanged.
pub fn map_bw_session_error(err: String) -> String {
    let lower = err.to_lowercase();
    if lower.contains("not logged in")
        || lower.contains("session is invalid")
        || lower.contains("session key")
        || lower.contains("vault is locked")
        || lower.contains("unauthorized")
        || lower.contains("401")
    {
        session_expired_msg()
    } else {
        err
    }
}

// ── Process write lock (P3) ─────────────────────────────────────────

/// File-based advisory lock held for the duration of any Bitwarden
/// write operation. Two `wlt` invocations on the same data dir
/// serialize on this lock so they can't both be writing to BW at the
/// same time and racing on item creation.
///
/// Read-only commands (show, ls, dashboard) do NOT acquire this lock.
/// SQLite WAL handles their concurrency with writers at the DB layer.
///
/// Backed by `fs2::FileExt::try_lock_exclusive` so we get cross-
/// platform advisory locking without any unsafe code.
pub struct WriteLock {
    _file: std::fs::File,
}

impl WriteLock {
    /// Acquire the lock, retrying briefly if another wlt holds it.
    /// Times out after ~10 seconds with a clear error so a hung
    /// process doesn't wedge the user forever. The lock is released
    /// automatically when the WriteLock is dropped.
    pub fn acquire() -> Result<Self, String> {
        use fs2::FileExt;
        let lock_path = crate::store::local::data_dir().join("wlt.lock");
        let file = std::fs::OpenOptions::new()
            .create(true)
            .read(true)
            .write(true)
            .truncate(false)
            .open(&lock_path)
            .map_err(|e| format!("Failed to open lock file: {}", e))?;

        // Non-blocking try with a retry loop so we can surface a clear
        // error instead of hanging silently.
        let mut attempts = 0;
        loop {
            match file.try_lock_exclusive() {
                Ok(()) => return Ok(WriteLock { _file: file }),
                Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => {
                    attempts += 1;
                    if attempts >= 100 {
                        return Err(
                            "Another wlt process is currently writing to Bitwarden. \
                             Wait for it to finish and retry, or run `pgrep wlt` to \
                             investigate a hung process."
                                .to_string(),
                        );
                    }
                    std::thread::sleep(std::time::Duration::from_millis(100));
                }
                Err(e) => return Err(format!("Failed to acquire write lock: {}", e)),
            }
        }
    }
}

impl Drop for WriteLock {
    fn drop(&mut self) {
        // Best-effort release. If it fails, closing the file will let
        // the OS clean up the advisory lock anyway.
        let _ = fs2::FileExt::unlock(&self._file);
    }
}

/// Shorten a string to "first6...last4" for compact display.
/// Char-aware (not byte-aware) so a non-ASCII string can't panic
/// at a non-char-boundary. Used for wallet addresses and similar
/// short identifiers in `show`, `ls`, and `dashboard` rendering.
pub fn shorten_for_display(s: &str) -> String {
    let count = s.chars().count();
    if count > 12 {
        let head: String = s.chars().take(6).collect();
        let tail: String = s.chars().skip(count - 4).collect();
        format!("{}...{}", head, tail)
    } else {
        s.to_string()
    }
}

/// Escape SQL LIKE wildcards (`%`, `_`, `\`) so user input matches literally.
/// Pair with `LIKE '%' || ? || '%' ESCAPE '\\'` clauses.
pub fn escape_like(input: &str) -> String {
    input
        .replace('\\', "\\\\")
        .replace('%', "\\%")
        .replace('_', "\\_")
}

/// Builder for parameterized SQL queries with positional binds.
///
/// Currently used by the unit tests only — pending refactor of ls.rs,
/// notes.rs, update.rs, and signer.rs to share this code path.
#[allow(dead_code)]
///
/// Replaces the hand-rolled pattern of `Vec<Box<dyn ToSql>>` + manual
/// `?N` numbering that several command modules duplicated. Bind values
/// are kept as owned strings (the only ToSql shape we currently use)
/// and the bind index is tracked automatically.
///
/// ```ignore
/// let mut q = DynamicQuery::new("SELECT name FROM wallets WHERE 1=1");
/// q.and("status = ?", "active");
/// q.and("tier = ?", "vault");
/// let (sql, params) = q.build();
/// ```
pub struct DynamicQuery {
    base: String,
    where_clauses: Vec<String>,
    binds: Vec<String>,
}

#[allow(dead_code)]
impl DynamicQuery {
    pub fn new(base: impl Into<String>) -> Self {
        Self {
            base: base.into(),
            where_clauses: Vec::new(),
            binds: Vec::new(),
        }
    }

    /// Add a `WHERE` (or `AND`) clause with a single positional bind.
    /// The `?` in `clause_template` is replaced with the appropriate
    /// `?N` based on the current bind count.
    pub fn and(&mut self, clause_template: &str, value: impl Into<String>) {
        self.binds.push(value.into());
        let placeholder = format!("?{}", self.binds.len());
        let clause = clause_template.replacen('?', &placeholder, 1);
        self.where_clauses.push(clause);
    }

    /// Add a clause with no binds (e.g. a constant filter).
    pub fn and_raw(&mut self, clause: &str) {
        self.where_clauses.push(clause.to_string());
    }

    /// Build the final SQL string and the bind list.
    pub fn build(self) -> (String, Vec<String>) {
        let mut sql = self.base;
        if !self.where_clauses.is_empty() {
            write!(sql, " WHERE {}", self.where_clauses.join(" AND ")).ok();
        }
        (sql, self.binds)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn escape_like_handles_wildcards() {
        assert_eq!(escape_like("foo"), "foo");
        assert_eq!(escape_like("100%"), "100\\%");
        assert_eq!(escape_like("a_b"), "a\\_b");
        assert_eq!(escape_like("\\path"), "\\\\path");
    }

    #[test]
    fn dynamic_query_increments_placeholders() {
        let mut q = DynamicQuery::new("SELECT * FROM wallets");
        q.and("tier = ?", "vault");
        q.and("owner = ?", "personal");
        let (sql, binds) = q.build();
        assert_eq!(sql, "SELECT * FROM wallets WHERE tier = ?1 AND owner = ?2");
        assert_eq!(binds, vec!["vault", "personal"]);
    }

    #[test]
    fn dynamic_query_supports_raw_clauses() {
        let mut q = DynamicQuery::new("SELECT * FROM wallets");
        q.and_raw("status != 'retired'");
        q.and("owner = ?", "w3");
        let (sql, _) = q.build();
        assert!(sql.contains("status != 'retired'"));
        assert!(sql.contains("owner = ?1"));
    }

    #[test]
    fn dynamic_query_no_clauses() {
        let q = DynamicQuery::new("SELECT * FROM wallets");
        let (sql, binds) = q.build();
        assert_eq!(sql, "SELECT * FROM wallets");
        assert!(binds.is_empty());
    }

    #[test]
    fn validate_owner_accepts_normal() {
        assert!(validate_owner("personal").is_ok());
        assert!(validate_owner("w3").is_ok());
        assert!(validate_owner("test-acct").is_ok());
        assert!(validate_owner("acct_42").is_ok());
    }

    #[test]
    fn validate_owner_rejects_dangerous() {
        assert!(validate_owner("").is_err());
        assert!(validate_owner("../../etc").is_err());
        assert!(validate_owner("with space").is_err());
        assert!(validate_owner("with/slash").is_err());
        assert!(validate_owner("with\\backslash").is_err());
        assert!(validate_owner(&"a".repeat(65)).is_err());
    }

    #[test]
    fn levenshtein_basic() {
        assert_eq!(levenshtein("", ""), 0);
        assert_eq!(levenshtein("a", ""), 1);
        assert_eq!(levenshtein("", "a"), 1);
        assert_eq!(levenshtein("kitten", "sitting"), 3);
        assert_eq!(levenshtein("foo", "foo"), 0);
        assert_eq!(levenshtein("foo", "fou"), 1);
        assert_eq!(levenshtein("fortress-main", "fortress-mainn"), 1);
    }
}
