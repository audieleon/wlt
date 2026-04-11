//! RPC endpoint configuration.
//!
//! Stored in `rpc.toml` at the local data directory. NEVER synced to
//! Bitwarden — these contain API keys.
//!
//! Resolution order for `get(chain)`:
//!   1. Env var override: `WLT_RPC_<CHAIN>` (uppercase, hyphens → underscores)
//!   2. Configured value in rpc.toml
//!   3. Built-in public fallback from the chain registry
//!   4. None (chain has no public RPC and isn't configured)

use std::collections::BTreeMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

use crate::chain::registry;
use crate::store::local;

/// Path to the rpc.toml file.
pub fn config_path() -> PathBuf {
    local::data_dir().join("rpc.toml")
}

/// The on-disk shape of rpc.toml.
#[derive(Debug, Default, Serialize, Deserialize)]
pub struct RpcConfig {
    #[serde(default)]
    pub rpc: BTreeMap<String, String>,
}

impl RpcConfig {
    /// Load rpc.toml. Returns an empty config if the file doesn't exist.
    pub fn load() -> Result<Self, String> {
        let path = config_path();
        if !path.exists() {
            return Ok(Self::default());
        }
        let content = std::fs::read_to_string(&path)
            .map_err(|e| format!("Failed to read {}: {}", path.display(), e))?;
        toml::from_str(&content).map_err(|e| format!("Failed to parse {}: {}", path.display(), e))
    }

    /// Write rpc.toml to disk, creating parent dirs as needed.
    /// File is chmod'd to 0600 because it contains API keys.
    pub fn save(&self) -> Result<(), String> {
        let path = config_path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| format!("Failed to create config dir: {}", e))?;
        }
        let content = toml::to_string_pretty(self)
            .map_err(|e| format!("Failed to serialize rpc config: {}", e))?;
        std::fs::write(&path, content)
            .map_err(|e| format!("Failed to write {}: {}", path.display(), e))?;
        crate::util::restrict_file_permissions(&path);
        Ok(())
    }

    /// Set an endpoint for a chain. Validates against the registry.
    pub fn set(&mut self, chain_id: &str, url: &str) -> Result<(), String> {
        registry::validate(chain_id)?;
        self.rpc.insert(chain_id.to_string(), url.to_string());
        Ok(())
    }

    /// Remove an endpoint for a chain.
    pub fn unset(&mut self, chain_id: &str) -> bool {
        self.rpc.remove(chain_id).is_some()
    }
}

/// Resolve the active RPC URL for a chain, applying env override and
/// public fallback from the registry.
pub fn resolve(chain_id: &str) -> Option<String> {
    // 1. Env var override
    let env_key = format!("WLT_RPC_{}", chain_id.to_uppercase().replace('-', "_"));
    if let Ok(v) = std::env::var(&env_key) {
        if !v.is_empty() {
            return Some(v);
        }
    }

    // 2. rpc.toml
    // Distinguish "file doesn't exist" (fine, fall through) from
    // "file is corrupt" (warn loudly so the user knows their custom
    // RPC config isn't being honored). Previously the Err arm was
    // silently swallowed via `if let Ok(...)`, which let typo'd
    // rpc.toml files quietly fall back to the public RPC without
    // any signal that the user's intended override wasn't applied.
    match RpcConfig::load() {
        Ok(cfg) => {
            if let Some(v) = cfg.rpc.get(chain_id) {
                return Some(v.clone());
            }
        }
        Err(e) => {
            eprintln!(
                "warning: rpc.toml could not be loaded ({}); falling back to public RPC",
                e
            );
        }
    }

    // 3. Built-in public fallback
    registry::get(chain_id).and_then(|c| c.public_rpc.map(|s| s.to_string()))
}

/// Mask an RPC URL for display: keeps the host but redacts any path
/// segment that looks like an API key (8+ alphanumeric chars).
pub fn mask_url(url: &str) -> String {
    // Strategy: split on '/' and replace any segment that's 16+ chars and
    // alphanumeric (typical Alchemy/Infura key shape) with "...{last 4}".
    url.split('/')
        .map(|seg| {
            if seg.len() >= 16
                && seg
                    .chars()
                    .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
            {
                let last4 = &seg[seg.len().saturating_sub(4)..];
                format!("…{}", last4)
            } else {
                seg.to_string()
            }
        })
        .collect::<Vec<_>>()
        .join("/")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mask_alchemy_key() {
        let url = "https://eth-mainnet.g.alchemy.com/v2/abc123def456ghi789jklmno";
        let masked = mask_url(url);
        assert!(masked.contains("eth-mainnet.g.alchemy.com"));
        assert!(masked.contains("…"));
        assert!(masked.contains("lmno"));
        assert!(!masked.contains("abc123def456"));
    }

    #[test]
    fn mask_public_endpoint_unchanged() {
        // Public endpoints have no key segment, should pass through.
        let url = "https://cloudflare-eth.com";
        assert_eq!(mask_url(url), url);
    }

    #[test]
    fn config_set_validates_chain() {
        let mut cfg = RpcConfig::default();
        assert!(cfg.set("eth", "https://example.com").is_ok());
        assert!(cfg.set("not-a-chain", "https://example.com").is_err());
    }

    #[test]
    fn config_set_and_unset() {
        let mut cfg = RpcConfig::default();
        cfg.set("eth", "https://example.com").unwrap();
        assert_eq!(
            cfg.rpc.get("eth").map(|s| s.as_str()),
            Some("https://example.com")
        );
        assert!(cfg.unset("eth"));
        assert!(!cfg.rpc.contains_key("eth"));
        assert!(!cfg.unset("eth")); // already gone
    }

    #[test]
    fn resolve_falls_back_to_public_rpc() {
        // Without any config, eth should resolve to its public fallback.
        // Note: this depends on rpc.toml not having an eth entry.
        // Use a fresh chain with no env override.
        std::env::remove_var("WLT_RPC_HEDERA");
        // Hedera has a public fallback in the registry (hashio.io)
        let resolved = resolve("hedera");
        assert!(resolved.is_some());
        assert!(resolved.unwrap().contains("hashio.io"));
    }

    #[test]
    fn resolve_env_var_takes_precedence() {
        std::env::set_var("WLT_RPC_ETH", "https://override.example.com");
        let resolved = resolve("eth");
        assert_eq!(resolved, Some("https://override.example.com".to_string()));
        std::env::remove_var("WLT_RPC_ETH");
    }
}
