//! Canonical chain registry — single source of truth for supported chains.
//!
//! Every chain we know about lives here. Validation, display, RPC config,
//! and scan all anchor to this list. Adding a new chain is a one-line edit.
//!
//! Naming convention:
//!   - Mainnet: short canonical name (eth, base, arb, sol, hedera, ...)
//!   - Testnet: name + suffix (eth-sepolia, base-sepolia, arb-sepolia, ...)
//!
//! The same naming convention is used in:
//!   - wallet.chains_deployed (which networks a wallet operates on)
//!   - rpc.toml keys (which RPC endpoint to use)
//!   - explorer URL lookups
//!   - the wallet_activity table

use crate::model::ChainFamily;

/// One supported chain.
#[derive(Debug, Clone)]
#[allow(dead_code)] // chain_id and explorer are public API for future use
pub struct Chain {
    /// Canonical short name. Used everywhere as the chain identifier.
    pub id: &'static str,
    /// Human-readable display name.
    pub display: &'static str,
    /// Which family this chain belongs to.
    pub family: ChainFamily,
    /// Mainnet vs testnet.
    pub testnet: bool,
    /// EIP-155 chain ID for EVM chains. None for non-EVM.
    pub chain_id: Option<u64>,
    /// Block explorer URL pattern. `{address}` is replaced for address links,
    /// `{tx}` for transaction links.
    pub explorer: &'static str,
    /// Alchemy subdomain (e.g. "eth-mainnet"). None if Alchemy doesn't support it.
    pub alchemy_network: Option<&'static str>,
    /// Free public RPC fallback. None if no good public option.
    pub public_rpc: Option<&'static str>,
}

impl Chain {
    /// Build the address explorer URL for a given address.
    pub fn address_url(&self, address: &str) -> String {
        self.explorer
            .replace("{address}", address)
            .replace("{tx}", "")
    }

    /// Build the transaction explorer URL for a given hash.
    pub fn tx_url(&self, tx_hash: &str) -> String {
        // Replace tx pattern; this assumes the explorer string contains
        // either {address} or {tx} as the placeholder for the path.
        // Chains define the explorer with the appropriate placeholder for
        // address links. For tx URLs we substitute the address segment.
        // Simpler: every chain has a base URL we can derive from explorer.
        let base = self
            .explorer
            .split("/address/")
            .next()
            .unwrap_or(self.explorer);
        format!("{}/tx/{}", base, tx_hash)
    }

    /// Build the Alchemy URL for this chain given an API key.
    /// Returns None if Alchemy doesn't support this chain.
    pub fn alchemy_url(&self, key: &str) -> Option<String> {
        self.alchemy_network
            .map(|net| format!("https://{}.g.alchemy.com/v2/{}", net, key))
    }
}

/// The canonical list of all supported chains.
///
/// Order is intentional: mainnet first within each family, testnets after,
/// most-used at top. Iteration order matters for `wlt rpc list` and friends.
pub const CHAINS: &[Chain] = &[
    // ── EVM mainnets ────────────────────────────────────────────────
    Chain {
        id: "eth",
        display: "Ethereum",
        family: ChainFamily::Evm,
        testnet: false,
        chain_id: Some(1),
        explorer: "https://etherscan.io/address/{address}",
        alchemy_network: Some("eth-mainnet"),
        // publicnode.com is more reliable than cloudflare-eth.com which
        // has been throttling/disabling endpoints. Both work without auth.
        public_rpc: Some("https://ethereum-rpc.publicnode.com"),
    },
    Chain {
        id: "arb",
        display: "Arbitrum One",
        family: ChainFamily::Evm,
        testnet: false,
        chain_id: Some(42161),
        explorer: "https://arbiscan.io/address/{address}",
        alchemy_network: Some("arb-mainnet"),
        public_rpc: Some("https://arb1.arbitrum.io/rpc"),
    },
    Chain {
        id: "base",
        display: "Base",
        family: ChainFamily::Evm,
        testnet: false,
        chain_id: Some(8453),
        explorer: "https://basescan.org/address/{address}",
        alchemy_network: Some("base-mainnet"),
        public_rpc: Some("https://mainnet.base.org"),
    },
    Chain {
        id: "opt",
        display: "Optimism",
        family: ChainFamily::Evm,
        testnet: false,
        chain_id: Some(10),
        explorer: "https://optimistic.etherscan.io/address/{address}",
        alchemy_network: Some("opt-mainnet"),
        public_rpc: Some("https://mainnet.optimism.io"),
    },
    Chain {
        id: "polygon",
        display: "Polygon",
        family: ChainFamily::Evm,
        testnet: false,
        chain_id: Some(137),
        explorer: "https://polygonscan.com/address/{address}",
        alchemy_network: Some("polygon-mainnet"),
        public_rpc: Some("https://polygon-rpc.com"),
    },
    Chain {
        id: "avax",
        display: "Avalanche C-Chain",
        family: ChainFamily::Evm,
        testnet: false,
        chain_id: Some(43114),
        explorer: "https://snowtrace.io/address/{address}",
        alchemy_network: Some("avax-mainnet"),
        public_rpc: Some("https://api.avax.network/ext/bc/C/rpc"),
    },
    Chain {
        id: "bnb",
        display: "BNB Smart Chain",
        family: ChainFamily::Evm,
        testnet: false,
        chain_id: Some(56),
        explorer: "https://bscscan.com/address/{address}",
        alchemy_network: Some("bnb-mainnet"),
        public_rpc: Some("https://bsc-dataseed.binance.org"),
    },
    Chain {
        id: "hedera",
        display: "Hedera Mainnet",
        family: ChainFamily::Evm,
        testnet: false,
        chain_id: Some(295),
        explorer: "https://hashscan.io/mainnet/account/{address}",
        alchemy_network: None, // Alchemy doesn't host Hedera
        public_rpc: Some("https://mainnet.hashio.io/api"),
    },
    // ── EVM testnets ────────────────────────────────────────────────
    Chain {
        id: "eth-sepolia",
        display: "Ethereum Sepolia",
        family: ChainFamily::Evm,
        testnet: true,
        chain_id: Some(11155111),
        explorer: "https://sepolia.etherscan.io/address/{address}",
        alchemy_network: Some("eth-sepolia"),
        public_rpc: Some("https://rpc.sepolia.org"),
    },
    Chain {
        id: "arb-sepolia",
        display: "Arbitrum Sepolia",
        family: ChainFamily::Evm,
        testnet: true,
        chain_id: Some(421614),
        explorer: "https://sepolia.arbiscan.io/address/{address}",
        alchemy_network: Some("arb-sepolia"),
        public_rpc: Some("https://sepolia-rollup.arbitrum.io/rpc"),
    },
    Chain {
        id: "base-sepolia",
        display: "Base Sepolia",
        family: ChainFamily::Evm,
        testnet: true,
        chain_id: Some(84532),
        explorer: "https://sepolia.basescan.org/address/{address}",
        alchemy_network: Some("base-sepolia"),
        public_rpc: Some("https://sepolia.base.org"),
    },
    Chain {
        id: "opt-sepolia",
        display: "Optimism Sepolia",
        family: ChainFamily::Evm,
        testnet: true,
        chain_id: Some(11155420),
        explorer: "https://sepolia-optimism.etherscan.io/address/{address}",
        alchemy_network: Some("opt-sepolia"),
        public_rpc: Some("https://sepolia.optimism.io"),
    },
    Chain {
        id: "polygon-amoy",
        display: "Polygon Amoy",
        family: ChainFamily::Evm,
        testnet: true,
        chain_id: Some(80002),
        explorer: "https://amoy.polygonscan.com/address/{address}",
        alchemy_network: Some("polygon-amoy"),
        public_rpc: Some("https://rpc-amoy.polygon.technology"),
    },
    Chain {
        id: "avax-fuji",
        display: "Avalanche Fuji",
        family: ChainFamily::Evm,
        testnet: true,
        chain_id: Some(43113),
        explorer: "https://testnet.snowtrace.io/address/{address}",
        alchemy_network: Some("avax-fuji"),
        public_rpc: Some("https://api.avax-test.network/ext/bc/C/rpc"),
    },
    Chain {
        id: "bnb-testnet",
        display: "BNB Testnet",
        family: ChainFamily::Evm,
        testnet: true,
        chain_id: Some(97),
        explorer: "https://testnet.bscscan.com/address/{address}",
        alchemy_network: Some("bnb-testnet"),
        public_rpc: Some("https://data-seed-prebsc-1-s1.binance.org:8545"),
    },
    Chain {
        id: "hedera-testnet",
        display: "Hedera Testnet",
        family: ChainFamily::Evm,
        testnet: true,
        chain_id: Some(296),
        explorer: "https://hashscan.io/testnet/account/{address}",
        alchemy_network: None,
        public_rpc: Some("https://testnet.hashio.io/api"),
    },
    // ── Solana ──────────────────────────────────────────────────────
    Chain {
        id: "sol",
        display: "Solana Mainnet",
        family: ChainFamily::Solana,
        testnet: false,
        chain_id: None,
        explorer: "https://solscan.io/account/{address}",
        alchemy_network: Some("solana-mainnet"),
        public_rpc: Some("https://api.mainnet-beta.solana.com"),
    },
    Chain {
        id: "sol-devnet",
        display: "Solana Devnet",
        family: ChainFamily::Solana,
        testnet: true,
        chain_id: None,
        explorer: "https://solscan.io/account/{address}?cluster=devnet",
        alchemy_network: Some("solana-devnet"),
        public_rpc: Some("https://api.devnet.solana.com"),
    },
];

/// Look up a chain by canonical id. Case-insensitive.
pub fn get(id: &str) -> Option<&'static Chain> {
    let lower = id.to_lowercase();
    CHAINS.iter().find(|c| c.id == lower)
}

/// All chains in a given family.
#[allow(dead_code)]
pub fn family(f: ChainFamily) -> impl Iterator<Item = &'static Chain> {
    CHAINS.iter().filter(move |c| c.family == f)
}

/// All mainnet chains.
#[allow(dead_code)]
pub fn mainnets() -> impl Iterator<Item = &'static Chain> {
    CHAINS.iter().filter(|c| !c.testnet)
}

/// All testnet chains.
#[allow(dead_code)]
pub fn testnets() -> impl Iterator<Item = &'static Chain> {
    CHAINS.iter().filter(|c| c.testnet)
}

/// All chains supported by Alchemy.
pub fn alchemy_supported() -> impl Iterator<Item = &'static Chain> {
    CHAINS.iter().filter(|c| c.alchemy_network.is_some())
}

/// Validate that a chain id exists in the registry.
pub fn validate(id: &str) -> Result<&'static Chain, String> {
    get(id).ok_or_else(|| format!("Unknown chain: {}. See `wlt rpc list --all`.", id))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn registry_has_no_duplicate_ids() {
        let mut ids: Vec<&str> = CHAINS.iter().map(|c| c.id).collect();
        ids.sort();
        let len_before = ids.len();
        ids.dedup();
        assert_eq!(len_before, ids.len(), "duplicate chain id in registry");
    }

    #[test]
    fn registry_has_no_duplicate_chain_ids() {
        // EVM chain_ids must be unique within EVM family
        let mut chain_ids: Vec<u64> = CHAINS
            .iter()
            .filter(|c| c.family == ChainFamily::Evm)
            .filter_map(|c| c.chain_id)
            .collect();
        chain_ids.sort();
        let len_before = chain_ids.len();
        chain_ids.dedup();
        assert_eq!(len_before, chain_ids.len(), "duplicate EIP-155 chain_id");
    }

    #[test]
    fn lookup_canonical_chains() {
        assert_eq!(get("eth").unwrap().display, "Ethereum");
        assert_eq!(get("ETH").unwrap().display, "Ethereum"); // case-insensitive
        assert!(get("base-sepolia").unwrap().testnet);
        assert_eq!(get("hedera").unwrap().alchemy_network, None);
        assert!(get("nonexistent").is_none());
    }

    #[test]
    fn alchemy_url_construction() {
        let eth = get("eth").unwrap();
        assert_eq!(
            eth.alchemy_url("ABC123"),
            Some("https://eth-mainnet.g.alchemy.com/v2/ABC123".to_string())
        );

        let hedera = get("hedera").unwrap();
        assert_eq!(hedera.alchemy_url("ABC123"), None);
    }

    #[test]
    fn explorer_url_construction() {
        let eth = get("eth").unwrap();
        assert_eq!(
            eth.address_url("0xabcd"),
            "https://etherscan.io/address/0xabcd"
        );
        assert_eq!(eth.tx_url("0x1234"), "https://etherscan.io/tx/0x1234");
    }

    #[test]
    fn alchemy_supported_includes_bnb_excludes_hedera() {
        let ids: Vec<&str> = alchemy_supported().map(|c| c.id).collect();
        assert!(ids.contains(&"eth"));
        assert!(ids.contains(&"bnb"));
        assert!(ids.contains(&"sol"));
        assert!(!ids.contains(&"hedera"));
    }

    #[test]
    fn mainnet_count_matches_expected() {
        // 8 EVM mainnets + 1 Solana mainnet = 9
        assert_eq!(mainnets().count(), 9);
    }
}
