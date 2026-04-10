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
    let max_distance = (target.len() / 3).max(2).min(3);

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
            curr[j + 1] = (curr[j] + 1)
                .min(prev[j + 1] + 1)
                .min(prev[j] + cost);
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
