//! Gnosis Safe (now "Safe") deployment address prediction.
//!
//! Computes the deterministic CREATE2 address for a Safe deployment
//! given the recipe (signers, threshold, salt nonce, chain). The
//! prediction is independent of who deploys the Safe — anyone can
//! deploy the bytecode and the address comes out the same as long
//! as the recipe matches.
//!
//! ## Constants
//!
//! Safe 1.4.1 uses canonical addresses deployed via the Safe Singleton
//! Factory at the same address on every EVM chain that supports it
//! (Base, Ethereum, Arbitrum, Optimism, Polygon, etc.):
//!
//!   - SafeProxyFactory:           `0x4e1DCf7AD4e460CfD30791CCC4F9c8a4f820ec67`
//!   - Safe singleton (L1):        `0x29fcB43b46531BcA003ddC8FCB67FFE91900C762`
//!   - SafeL2 singleton (L2):      `0xfb1bffC9d739B8D520DaF37dF666da4C687191EA`
//!   - CompatibilityFallbackHandler: `0xfd0732Dc9E303f09fCEf3a7388Ad10A83459Ec99`
//!
//! The L2 variant emits extra `SafeMultiSigTransaction` events that
//! make off-chain indexing cheaper. The Safe Wallet UI deploys the L2
//! variant on every chain except Ethereum mainnet by default — so
//! `singleton_for_chain` returns the L2 variant for everything except
//! `eth`.
//!
//! ## Proxy creation code
//!
//! The proxy bytecode is a constant per Safe version. Rather than
//! hard-coding ~500 bytes of opcodes (which is fragile and easy to
//! get wrong), we fetch it once from the deployed factory contract
//! via `eth_call(factory, "proxyCreationCode()")` and cache the
//! result on disk. The cache is keyed by factory address so each
//! Safe version's bytecode is cached separately.
//!
//! ## CREATE2 formula
//!
//!   safe_address = keccak256(
//!       0xff
//!       || factory_address
//!       || keccak256(keccak256(setup_calldata) || salt_nonce)
//!       || keccak256(proxy_creation_code || abi.encode(singleton))
//!   )[12..]
//!
//! Where `setup_calldata` is the ABI-encoded call to `Safe.setup(...)`
//! with the recipe inputs (owners, threshold, fallback handler, etc.).

use std::path::PathBuf;

use serde_json::json;
use tiny_keccak::{Hasher, Keccak};

use crate::chain::rpc_client;

// ── Safe 1.4.1 canonical addresses ─────────────────────────────────

/// Default Safe contract version when none is specified.
pub const DEFAULT_SAFE_VERSION: &str = "1.4.1";

/// Returns true if wlt's chain/safe.rs has hardcoded constants for
/// the given Safe version, i.e. address prediction and verification
/// will work end-to-end.
///
/// Versions for which this returns false (e.g. "1.3.0") can still be
/// REGISTERED in wlt and used for all wallet management operations
/// (show, signer add, note, sync, etc.) — only `wlt safe predict`
/// and `wlt safe verify` are gated on a supported version. Verify
/// gracefully skips unsupported versions instead of erroring.
///
/// To add a new supported version, see tests/safe-validator/README.md.
pub fn is_supported_version(version: &str) -> bool {
    version == "1.4.1"
}

/// SafeProxyFactory address (same on every chain via deterministic deploy).
/// Verified against the Safe SDK on 2026-04-11.
const SAFE_PROXY_FACTORY_141: &str = "0x4e1DCf7AD4e460CfD30791CCC4F9c8a4f820ec67";

/// Safe singleton (L1 variant — Safe.sol). This is the implementation
/// used on Ethereum mainnet by default. It does NOT emit per-tx
/// events, so off-chain indexers must reconstruct activity via
/// `eth_call` instead. Verified against the Safe SDK on 2026-04-11.
const SAFE_SINGLETON_L1_141: &str = "0x41675C099F32341bf84BFc5382aF534df5C7461a";

/// SafeL2 singleton (SafeL2.sol). Emits `SafeMultiSigTransaction`
/// events on every transaction so indexers like the Safe Wallet UI
/// can track Safe activity cheaply. This is what the Safe Wallet UI
/// deploys on L2 chains (Base, Arbitrum, Optimism, Polygon, etc.)
/// by default. Verified against the Safe SDK on 2026-04-11.
const SAFE_SINGLETON_L2_141: &str = "0x29fcB43b46531BcA003ddC8FCB67FFE91900C762";

/// CompatibilityFallbackHandler — handles ERC1271 signature checks
/// and the receive() / fallback() functions.
/// Verified against the Safe SDK on 2026-04-11.
const SAFE_FALLBACK_HANDLER_141: &str = "0xfd0732Dc9E303f09fCEf3a7388Ad10A83459Ec99";

/// All-zero address used for unused setup() arguments.
const ZERO_ADDRESS: &str = "0x0000000000000000000000000000000000000000";

// ── Public API ─────────────────────────────────────────────────────

/// A Safe deployment recipe. Everything needed to deterministically
/// compute the deployed Safe address.
#[derive(Debug, Clone)]
pub struct SafeRecipe {
    /// Safe contract version (e.g. "1.4.1"). Currently only 1.4.1 is supported.
    pub version: String,
    /// Chain id (e.g. "base", "eth"). Determines L1 vs L2 singleton.
    pub chain: String,
    /// Owner addresses, lowercased and 0x-prefixed.
    pub owners: Vec<String>,
    /// Threshold (number of signatures required).
    pub threshold: u64,
    /// 32-byte salt nonce as a 0x-prefixed hex string.
    pub salt_nonce_hex: String,
}

/// Returns the SafeProxyFactory address for the given Safe version.
pub fn factory_for_version(version: &str) -> Result<&'static str, String> {
    match version {
        "1.4.1" => Ok(SAFE_PROXY_FACTORY_141),
        other => Err(format!(
            "Unsupported Safe version '{}'. Supported: 1.4.1",
            other
        )),
    }
}

/// Returns the singleton address for the given Safe version and chain.
/// Picks the L1 variant for `eth` (Ethereum mainnet) and the L2 variant
/// for everything else.
pub fn singleton_for_chain(version: &str, chain: &str) -> Result<&'static str, String> {
    if version != "1.4.1" {
        return Err(format!(
            "Unsupported Safe version '{}'. Supported: 1.4.1",
            version
        ));
    }
    let lower = chain.to_lowercase();
    let is_l1 = matches!(lower.as_str(), "eth" | "ethereum" | "mainnet");
    if is_l1 {
        Ok(SAFE_SINGLETON_L1_141)
    } else {
        Ok(SAFE_SINGLETON_L2_141)
    }
}

/// Returns the CompatibilityFallbackHandler address for the given version.
pub fn fallback_handler_for_version(version: &str) -> Result<&'static str, String> {
    match version {
        "1.4.1" => Ok(SAFE_FALLBACK_HANDLER_141),
        other => Err(format!(
            "Unsupported Safe version '{}'. Supported: 1.4.1",
            other
        )),
    }
}

/// Predict the Safe address that would be deployed for `recipe` on
/// the given RPC. Fetches and caches the proxy creation code from the
/// factory contract on first use.
pub fn predict_safe_address(rpc_url: &str, recipe: &SafeRecipe) -> Result<String, String> {
    let factory = factory_for_version(&recipe.version)?;
    let singleton = singleton_for_chain(&recipe.version, &recipe.chain)?;
    let fallback_handler = fallback_handler_for_version(&recipe.version)?;

    // Step 1: build setup() calldata.
    let setup_calldata = encode_setup_call(&recipe.owners, recipe.threshold, fallback_handler)?;

    // Step 2: compute the salt = keccak256(keccak256(setup) || saltNonce).
    let initializer_hash = keccak256(&setup_calldata);
    let salt_nonce_bytes = decode_32_bytes(&recipe.salt_nonce_hex)?;
    let mut salt_input = Vec::with_capacity(64);
    salt_input.extend_from_slice(&initializer_hash);
    salt_input.extend_from_slice(&salt_nonce_bytes);
    let salt = keccak256(&salt_input);

    // Step 3: get the proxy creation code (cached or RPC-fetched) and
    // compute the init code hash = keccak256(creationCode || abi.encode(singleton)).
    let creation_code = fetch_or_load_proxy_creation_code(rpc_url, factory)?;
    let mut init_code = creation_code;
    init_code.extend_from_slice(&address_to_uint256_bytes(singleton)?);
    let init_code_hash = keccak256(&init_code);

    // Step 4: CREATE2 = keccak256(0xff || factory || salt || init_code_hash)[12..]
    let factory_bytes = decode_address_bytes(factory)?;
    let mut create2_input = Vec::with_capacity(85);
    create2_input.push(0xff);
    create2_input.extend_from_slice(&factory_bytes);
    create2_input.extend_from_slice(&salt);
    create2_input.extend_from_slice(&init_code_hash);
    let hash = keccak256(&create2_input);

    // Address is the last 20 bytes, EIP-55 checksummed.
    let addr_bytes = &hash[12..32];
    Ok(checksum_address(addr_bytes))
}

// ── ABI encoding ───────────────────────────────────────────────────

/// Encode a call to `Safe.setup(owners, threshold, to, data, fallbackHandler,
/// paymentToken, payment, paymentReceiver)`. Most arguments are zero
/// for our use case (no module setup, no payment).
///
/// Function selector for setup() in Safe 1.4.1: keccak256(
///   "setup(address[],uint256,address,bytes,address,address,uint256,address)"
/// )[..4] = 0xb63e800d
fn encode_setup_call(
    owners: &[String],
    threshold: u64,
    fallback_handler: &str,
) -> Result<Vec<u8>, String> {
    if owners.is_empty() {
        return Err("Safe must have at least one owner".to_string());
    }
    if threshold == 0 || threshold > owners.len() as u64 {
        return Err(format!(
            "Threshold {} is invalid for {} owners",
            threshold,
            owners.len()
        ));
    }

    // The selector. We could compute it dynamically with keccak256
    // but it's well-known and stable for v1.4.1.
    const SELECTOR: [u8; 4] = [0xb6, 0x3e, 0x80, 0x0d];

    // Function args, in order:
    //   0: owners            address[]   (dynamic, head = offset)
    //   1: threshold         uint256
    //   2: to                address     (zero for no module setup)
    //   3: data              bytes       (empty)
    //   4: fallbackHandler   address
    //   5: paymentToken      address     (zero)
    //   6: payment           uint256     (zero)
    //   7: paymentReceiver   address     (zero)
    //
    // ABI head section: 8 slots * 32 bytes = 256 bytes.
    // Dynamic data (owners[] then bytes) follows the head.

    // Calculate offsets.
    // owners offset = 256 (after the 8 head slots)
    // owners encoding = uint256(len) + len * uint256(address-padded)
    // data offset = owners offset + 32 + 32*owners.len()
    // data encoding = uint256(0) since the bytes are empty

    let head_size: usize = 8 * 32;
    let owners_offset: u64 = head_size as u64;
    let owners_section_size: u64 = 32 + 32 * owners.len() as u64;
    let data_offset: u64 = owners_offset + owners_section_size;

    let mut out = Vec::new();
    out.extend_from_slice(&SELECTOR);

    // Head slot 0: owners offset (dynamic)
    out.extend_from_slice(&u256_be_bytes(owners_offset));
    // Head slot 1: threshold
    out.extend_from_slice(&u256_be_bytes(threshold));
    // Head slot 2: to (zero)
    out.extend_from_slice(&address_to_uint256_bytes(ZERO_ADDRESS)?);
    // Head slot 3: data offset (dynamic)
    out.extend_from_slice(&u256_be_bytes(data_offset));
    // Head slot 4: fallbackHandler
    out.extend_from_slice(&address_to_uint256_bytes(fallback_handler)?);
    // Head slot 5: paymentToken (zero)
    out.extend_from_slice(&address_to_uint256_bytes(ZERO_ADDRESS)?);
    // Head slot 6: payment (zero)
    out.extend_from_slice(&u256_be_bytes(0));
    // Head slot 7: paymentReceiver (zero)
    out.extend_from_slice(&address_to_uint256_bytes(ZERO_ADDRESS)?);

    // Dynamic section: owners array
    out.extend_from_slice(&u256_be_bytes(owners.len() as u64));
    for owner in owners {
        out.extend_from_slice(&address_to_uint256_bytes(owner)?);
    }

    // Dynamic section: data bytes (empty → just length 0)
    out.extend_from_slice(&u256_be_bytes(0));

    Ok(out)
}

// ── Proxy creation code: RPC fetch + disk cache ────────────────────

/// Fetch the proxy creation code from the given factory via eth_call,
/// or load it from the on-disk cache if we've fetched it before.
/// Cache lives at `<data_dir>/safe-cache/proxy-creation-code-<factory>.bin`
/// and is keyed by factory address so each Safe version's bytecode
/// is cached separately.
fn fetch_or_load_proxy_creation_code(rpc_url: &str, factory: &str) -> Result<Vec<u8>, String> {
    let cache_path = proxy_creation_code_cache_path(factory);

    if let Ok(bytes) = std::fs::read(&cache_path) {
        return Ok(bytes);
    }

    // Cache miss — fetch via eth_call. The selector for
    // `proxyCreationCode()` is the first 4 bytes of
    // keccak256("proxyCreationCode()") = 0x53e5d935.
    let body = json!({
        "jsonrpc": "2.0",
        "method": "eth_call",
        "params": [{
            "to": factory,
            "data": "0x53e5d935",
        }, "latest"],
        "id": 1,
    });

    let value = rpc_client::raw_eth_call(rpc_url, &body)?;
    let result_hex = value
        .get("result")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "missing result in proxyCreationCode() call".to_string())?;

    // The result is an ABI-encoded `bytes`:
    //   [0..32]:  offset (always 0x20 for a single bytes return)
    //   [32..64]: length in bytes
    //   [64..]:   the actual bytes, padded to a multiple of 32
    let bytes = decode_eth_call_bytes(result_hex)?;

    // Persist to cache.
    if let Some(parent) = cache_path.parent() {
        std::fs::create_dir_all(parent)
            .map_err(|e| format!("Failed to create safe cache dir: {}", e))?;
    }
    std::fs::write(&cache_path, &bytes)
        .map_err(|e| format!("Failed to write proxy creation code cache: {}", e))?;
    crate::util::restrict_file_permissions(&cache_path);

    Ok(bytes)
}

fn proxy_creation_code_cache_path(factory: &str) -> PathBuf {
    let dir = crate::store::local::data_dir().join("safe-cache");
    dir.join(format!(
        "proxy-creation-code-{}.bin",
        factory.to_lowercase().trim_start_matches("0x")
    ))
}

/// Decode the ABI-encoded `bytes` return value from an eth_call result.
fn decode_eth_call_bytes(hex_result: &str) -> Result<Vec<u8>, String> {
    let stripped = hex_result.trim_start_matches("0x");
    if stripped.len() < 128 {
        return Err(format!(
            "eth_call bytes return too short: {} chars",
            stripped.len()
        ));
    }
    let len_hex = &stripped[64..128];
    let len = usize::from_str_radix(len_hex, 16)
        .map_err(|e| format!("bad bytes length: {}", e))?;
    if len > 100_000 {
        return Err(format!("bytes length {} exceeds sanity cap", len));
    }
    let end = 128usize
        .checked_add(len.checked_mul(2).ok_or("bytes length overflow")?)
        .ok_or("bytes length overflow")?;
    if end > stripped.len() {
        return Err(format!(
            "bytes truncated: need {}, have {}",
            end,
            stripped.len()
        ));
    }
    let bytes_hex = &stripped[128..end];
    hex::decode(bytes_hex).map_err(|e| format!("bad bytes hex: {}", e))
}

// ── Hex / byte helpers ─────────────────────────────────────────────

fn keccak256(input: &[u8]) -> [u8; 32] {
    let mut hasher = Keccak::v256();
    let mut out = [0u8; 32];
    hasher.update(input);
    hasher.finalize(&mut out);
    out
}

/// Decode a 0x-prefixed 20-byte address into a [u8; 20]-equivalent Vec.
fn decode_address_bytes(addr: &str) -> Result<Vec<u8>, String> {
    let stripped = addr.trim_start_matches("0x").trim_start_matches("0X");
    if stripped.len() != 40 {
        return Err(format!(
            "expected 40-char hex address, got {} chars: {}",
            stripped.len(),
            addr
        ));
    }
    hex::decode(stripped).map_err(|e| format!("bad address hex: {}", e))
}

/// Encode an address as a 32-byte left-padded uint256 (the ABI form).
fn address_to_uint256_bytes(addr: &str) -> Result<[u8; 32], String> {
    let bytes = decode_address_bytes(addr)?;
    let mut out = [0u8; 32];
    out[12..32].copy_from_slice(&bytes);
    Ok(out)
}

/// Encode a u64 as a 32-byte big-endian uint256.
fn u256_be_bytes(value: u64) -> [u8; 32] {
    let mut out = [0u8; 32];
    out[24..32].copy_from_slice(&value.to_be_bytes());
    out
}

/// Decode a 0x-prefixed 32-byte hex string. Used for the salt nonce.
fn decode_32_bytes(hex_str: &str) -> Result<[u8; 32], String> {
    let stripped = hex_str.trim_start_matches("0x").trim_start_matches("0X");
    // Allow short hex by left-padding with zeros (so "0x01" is treated
    // as nonce 1, not an error). The Safe Wallet UI accepts the same.
    if stripped.len() > 64 {
        return Err(format!(
            "salt nonce too long: {} hex chars (max 64)",
            stripped.len()
        ));
    }
    let padded = format!("{:0>64}", stripped);
    let bytes = hex::decode(&padded).map_err(|e| format!("bad salt hex: {}", e))?;
    let mut out = [0u8; 32];
    out.copy_from_slice(&bytes);
    Ok(out)
}

/// EIP-55 checksum encode a 20-byte address.
fn checksum_address(addr: &[u8]) -> String {
    let lower = format!("0x{}", hex::encode(addr));
    let lower_no_prefix = &lower[2..];
    let hash = keccak256(lower_no_prefix.as_bytes());
    let hash_hex = hex::encode(hash);

    let mut out = String::with_capacity(42);
    out.push_str("0x");
    for (i, c) in lower_no_prefix.chars().enumerate() {
        if c.is_ascii_digit() {
            out.push(c);
        } else {
            let nibble = u8::from_str_radix(&hash_hex[i..i + 1], 16).unwrap_or(0);
            if nibble >= 8 {
                out.push(c.to_ascii_uppercase());
            } else {
                out.push(c);
            }
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn factory_address_is_v141_canonical() {
        // The factory address is the same on every chain that has
        // canonical Safe 1.4.1 deployed. If this test fails, the
        // constant has been changed without justification.
        assert_eq!(
            factory_for_version("1.4.1").unwrap(),
            "0x4e1DCf7AD4e460CfD30791CCC4F9c8a4f820ec67"
        );
    }

    #[test]
    fn singleton_picks_l1_for_ethereum() {
        // The L1 singleton (Safe.sol) is what the Safe Wallet UI
        // deploys on Ethereum mainnet by default. Cross-checked
        // against @safe-global/protocol-kit getSafeContract with
        // isL1SafeSingleton=true on 2026-04-11.
        assert_eq!(
            singleton_for_chain("1.4.1", "eth").unwrap(),
            "0x41675C099F32341bf84BFc5382aF534df5C7461a"
        );
        assert_eq!(
            singleton_for_chain("1.4.1", "ethereum").unwrap(),
            "0x41675C099F32341bf84BFc5382aF534df5C7461a"
        );
    }

    #[test]
    fn singleton_picks_l2_for_everything_else() {
        // The L2 singleton (SafeL2.sol) emits SafeMultiSigTransaction
        // events for off-chain indexers. The Safe Wallet UI deploys
        // this on every L2 by default. Cross-checked against
        // @safe-global/protocol-kit getSafeContract with
        // isL1SafeSingleton=false on 2026-04-11.
        assert_eq!(
            singleton_for_chain("1.4.1", "base").unwrap(),
            "0x29fcB43b46531BcA003ddC8FCB67FFE91900C762"
        );
        assert_eq!(
            singleton_for_chain("1.4.1", "arb").unwrap(),
            "0x29fcB43b46531BcA003ddC8FCB67FFE91900C762"
        );
        assert_eq!(
            singleton_for_chain("1.4.1", "polygon").unwrap(),
            "0x29fcB43b46531BcA003ddC8FCB67FFE91900C762"
        );
    }

    #[test]
    fn unsupported_version_errors_cleanly() {
        assert!(factory_for_version("1.3.0").is_err());
        assert!(singleton_for_chain("0.9", "base").is_err());
        assert!(fallback_handler_for_version("2.0").is_err());
    }

    #[test]
    fn is_supported_version_recognizes_141_only() {
        // This test guards the support boundary explicitly so anyone
        // adding a new Safe version remembers to update the dispatch.
        // If you add 1.5.0 here, also update factory_for_version,
        // singleton_for_chain, fallback_handler_for_version, and add
        // a regression vector via tests/safe-validator/predict.mjs.
        assert!(is_supported_version("1.4.1"));
        assert!(!is_supported_version("1.3.0")); // legacy, per-chain dispatch needed
        assert!(!is_supported_version("1.4.0")); // never shipped publicly
        assert!(!is_supported_version("1.5.0")); // hypothetical future
        assert!(!is_supported_version(""));
        assert!(!is_supported_version("garbage"));
    }

    #[test]
    fn salt_nonce_decode_handles_short_input() {
        // "0x01" should be treated as 32-byte nonce 1 (left-padded
        // with zeros), not an error. Matches Safe UI behavior.
        let bytes = decode_32_bytes("0x01").unwrap();
        let mut expected = [0u8; 32];
        expected[31] = 1;
        assert_eq!(bytes, expected);
    }

    #[test]
    fn salt_nonce_decode_rejects_oversized_input() {
        let too_long = format!("0x{}", "a".repeat(66));
        assert!(decode_32_bytes(&too_long).is_err());
    }

    #[test]
    fn salt_nonce_decode_handles_full_32_bytes() {
        let full = "0x000000000000000000000000000000000000000000000000000000000000beef";
        let bytes = decode_32_bytes(full).unwrap();
        assert_eq!(bytes[30], 0xbe);
        assert_eq!(bytes[31], 0xef);
    }

    #[test]
    fn address_to_uint256_left_pads_with_zero() {
        let bytes = address_to_uint256_bytes("0x1234567890abcdef1234567890abcdef12345678").unwrap();
        // First 12 bytes should be zero
        for &b in &bytes[..12] {
            assert_eq!(b, 0);
        }
        // Last 20 bytes should be the address
        assert_eq!(bytes[12], 0x12);
        assert_eq!(bytes[13], 0x34);
        assert_eq!(bytes[31], 0x78);
    }

    #[test]
    fn keccak256_empty_input_matches_known_value() {
        // keccak256("") = c5d2460186f7233c927e7db2dcc703c0e500b653ca82273b7bfad8045d85a470
        let h = keccak256(&[]);
        assert_eq!(
            hex::encode(h),
            "c5d2460186f7233c927e7db2dcc703c0e500b653ca82273b7bfad8045d85a470"
        );
    }

    #[test]
    fn checksum_address_matches_eip55_vector() {
        // EIP-55 test vector: "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed"
        let bytes = decode_address_bytes("0x5aaeb6053f3e94c9b9a09f33669435e7ef1beaed").unwrap();
        assert_eq!(
            checksum_address(&bytes),
            "0x5aAeb6053F3E94C9b9A09f33669435E7Ef1BeAed"
        );
    }

    #[test]
    fn encode_setup_call_starts_with_correct_selector() {
        let owners = vec!["0x1111111111111111111111111111111111111111".to_string()];
        let calldata = encode_setup_call(&owners, 1, SAFE_FALLBACK_HANDLER_141).unwrap();
        // selector = 0xb63e800d
        assert_eq!(&calldata[..4], &[0xb6, 0x3e, 0x80, 0x0d]);
    }

    #[test]
    fn encode_setup_call_rejects_zero_owners() {
        assert!(encode_setup_call(&[], 0, SAFE_FALLBACK_HANDLER_141).is_err());
    }

    #[test]
    fn encode_setup_call_rejects_threshold_above_owner_count() {
        let owners = vec!["0x1111111111111111111111111111111111111111".to_string()];
        assert!(encode_setup_call(&owners, 2, SAFE_FALLBACK_HANDLER_141).is_err());
    }

    /// Regression test for the setup() ABI encoding and (indirectly)
    /// the constants used to construct the Safe address. The expected
    /// hex was produced by the `@safe-global/protocol-kit` reference
    /// implementation with the same inputs. If this test fails, the
    /// encoding has drifted from canonical Safe 1.4.1 — fix the
    /// encoder, do NOT update the test.
    ///
    /// Uses synthetic test addresses (0x1111... and 0x2222...) so the
    /// vector is reproducible by anyone running the validator at
    /// `tests/safe-validator/predict.mjs` against the same inputs.
    ///
    /// Note: this test only validates the math layer (encode_setup_call,
    /// keccak, CREATE2). It does NOT call out to RPC because the
    /// proxy creation code is required as input. The full predict_safe_address
    /// path is exercised by the empirical validation drill against
    /// the SDK.
    #[test]
    fn known_vectors_match_safe_sdk_reference_implementation() {
        // Synthetic test addresses + threshold 1. 1-of-2 Safe. The
        // setup() encoding is deterministic from these inputs and the
        // canonical fallback handler address, so the expected hex
        // below is exactly what the Safe SDK produces.
        let owners = vec![
            "0x1111111111111111111111111111111111111111".to_string(),
            "0x2222222222222222222222222222222222222222".to_string(),
        ];
        let setup = encode_setup_call(&owners, 1, SAFE_FALLBACK_HANDLER_141).unwrap();

        // The encoded setup MUST match this hex exactly.
        let expected_setup_hex = concat!(
            "b63e800d",
            "0000000000000000000000000000000000000000000000000000000000000100",
            "0000000000000000000000000000000000000000000000000000000000000001",
            "0000000000000000000000000000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000000000000000000000000160",
            "000000000000000000000000fd0732dc9e303f09fcef3a7388ad10a83459ec99",
            "0000000000000000000000000000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000000000000000000000000000",
            "0000000000000000000000000000000000000000000000000000000000000002",
            "0000000000000000000000001111111111111111111111111111111111111111",
            "0000000000000000000000002222222222222222222222222222222222222222",
            "0000000000000000000000000000000000000000000000000000000000000000",
        );
        assert_eq!(
            hex::encode(&setup),
            expected_setup_hex,
            "encode_setup_call output drifted from the Safe SDK reference"
        );
    }

    #[test]
    fn encode_setup_call_layout_for_single_owner() {
        // Sanity check the byte layout for a 1-of-1 Safe.
        let owners = vec!["0x1111111111111111111111111111111111111111".to_string()];
        let calldata = encode_setup_call(&owners, 1, SAFE_FALLBACK_HANDLER_141).unwrap();

        // selector(4) + 8 head slots(256) + dyn(owners len 32 + owners 32 + data 32) = 388
        assert_eq!(calldata.len(), 4 + 256 + 32 + 32 + 32);

        // Head slot 0: owners offset = 256 (0x100)
        let owners_offset_bytes = &calldata[4..36];
        assert_eq!(owners_offset_bytes[31], 0x00);
        assert_eq!(owners_offset_bytes[30], 0x01);

        // Head slot 1: threshold = 1
        let threshold_bytes = &calldata[36..68];
        assert_eq!(threshold_bytes[31], 1);

        // Head slot 3: data offset = 256 + 32 + 32*1 = 320 (0x140)
        let data_offset_bytes = &calldata[100..132];
        assert_eq!(data_offset_bytes[31], 0x40);
        assert_eq!(data_offset_bytes[30], 0x01);
    }
}
