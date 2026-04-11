//! General application config.
//!
//! Stored in `config.toml` at the local data directory. NEVER synced to
//! Bitwarden — may contain API keys for sanctions screening, etc.
//!
//! This is a flat key-value store. Keys use dot notation:
//!   - device.name
//!   - default.owner
//!   - default.tier
//!   - chainalysis.api_key
//!   - etherscan.api_key
//!
//! Use `wlt config set <key> <value>` to write, `wlt config` to list.
//! Secret-shaped keys (containing "key", "token", "secret") are masked
//! on display unless --show-secrets is passed.

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::store::local;

/// Path to the config.toml file.
pub fn config_path() -> PathBuf {
    local::data_dir().join("config.toml")
}

/// Flat key-value config store.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct AppConfig {
    #[serde(default, flatten)]
    pub values: BTreeMap<String, String>,
}

impl AppConfig {
    /// Load config.toml. Returns empty config if missing.
    pub fn load() -> Result<Self, String> {
        let path = config_path();
        if !path.exists() {
            return Ok(Self::default());
        }
        let content = std::fs::read_to_string(&path)
            .map_err(|e| format!("Failed to read {}: {}", path.display(), e))?;
        toml::from_str(&content).map_err(|e| format!("Failed to parse {}: {}", path.display(), e))
    }

    /// Write config.toml. File is chmod'd to 0600 because it may
    /// contain API keys (chainalysis, etherscan).
    pub fn save(&self) -> Result<(), String> {
        let path = config_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create config dir: {}", e))?;
        }
        let content = toml::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize config: {}", e))?;
        std::fs::write(&path, content)
            .map_err(|e| format!("Failed to write {}: {}", path.display(), e))?;
        crate::util::restrict_file_permissions(&path);
        Ok(())
    }

    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(|s| s.as_str())
    }

    pub fn set(&mut self, key: &str, value: &str) {
        self.values.insert(key.to_string(), value.to_string());
    }

    pub fn unset(&mut self, key: &str) -> bool {
        self.values.remove(key).is_some()
    }
}

/// Heuristic: a key holds a secret if its name contains key/token/secret/password.
pub fn is_secret_key(key: &str) -> bool {
    let lower = key.to_lowercase();
    lower.contains("key")
        || lower.contains("token")
        || lower.contains("secret")
        || lower.contains("password")
}

/// Mask a secret value for display.
pub fn mask_value(value: &str) -> String {
    if value.len() <= 8 {
        "…".repeat(value.len().max(4))
    } else {
        let last4 = &value[value.len() - 4..];
        format!("…{}", last4)
    }
}

/// Resolve a value with env-var override.
/// Env var name: `WLT_<KEY>` with dots → underscores, uppercased.
///
/// If `config.toml` exists but is corrupt, prints a warning to stderr
/// before falling back. Previously the load Err arm was swallowed via
/// `.ok()`, so a typo'd config silently produced empty results.
pub fn resolve(key: &str) -> Option<String> {
    let env_key = format!("WLT_{}", key.to_uppercase().replace('.', "_"));
    if let Ok(v) = std::env::var(&env_key) {
        if !v.is_empty() {
            return Some(v);
        }
    }
    match AppConfig::load() {
        Ok(c) => c.get(key).map(String::from),
        Err(e) => {
            eprintln!(
                "warning: config.toml could not be loaded ({}); resolving '{}' as unset",
                e, key
            );
            None
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn detects_secret_keys() {
        assert!(is_secret_key("chainalysis.api_key"));
        assert!(is_secret_key("etherscan.api_key"));
        assert!(is_secret_key("auth.token"));
        assert!(is_secret_key("backup.password"));
        assert!(!is_secret_key("default.owner"));
        assert!(!is_secret_key("device.name"));
    }

    #[test]
    fn mask_keeps_last_four() {
        assert_eq!(mask_value("abcd1234efgh5678"), "…5678");
        // Short values are fully masked with one ellipsis per char (min 4)
        assert_eq!(mask_value("short").chars().count(), 5);
        assert_eq!(mask_value("ab").chars().count(), 4);
    }

    #[test]
    fn config_set_get_unset() {
        let mut cfg = AppConfig::default();
        cfg.set("default.owner", "w3");
        assert_eq!(cfg.get("default.owner"), Some("w3"));
        assert!(cfg.unset("default.owner"));
        assert!(cfg.get("default.owner").is_none());
        assert!(!cfg.unset("default.owner"));
    }

    #[test]
    fn resolve_env_override() {
        std::env::set_var("WLT_DEFAULT_OWNER", "from-env");
        let resolved = resolve("default.owner");
        assert_eq!(resolved, Some("from-env".to_string()));
        std::env::remove_var("WLT_DEFAULT_OWNER");
    }
}
