//! ENS reverse resolution for EVM addresses.
//!
//! Performs the standard 3-step ENS reverse lookup against mainnet:
//!
//!   1. Compute namehash of `<addr-no-0x-lowercase>.addr.reverse`
//!   2. eth_call to ENS Registry: `resolver(bytes32 node)` → resolver address
//!   3. eth_call to that resolver: `name(bytes32 node)` → name string
//!
//! Optionally forward-verifies the result by namehashing the returned
//! name and calling `addr(bytes32)` on its resolver, comparing to the
//! original address. Without this verification, a malicious resolver
//! could return any name they want.
//!
//! All calls go through the eth RPC endpoint configured in rpc.toml.

use serde_json::json;
use tiny_keccak::{Hasher, Keccak};

use crate::chain::rpc_client;

const REGISTRY: &str = "0x00000000000C2E074eC69A0dFb2997BA6C7d2e1e";

/// Result of an ENS reverse lookup.
pub struct ReverseLookup {
    pub name: String,
    /// True if we successfully forward-verified that the name resolves
    /// back to the original address. False means the name might be
    /// spoofed by the resolver and shouldn't be trusted.
    pub verified: bool,
}

/// Perform a reverse ENS lookup for the given address.
/// Returns Ok(None) if the address has no reverse record set.
pub fn reverse_lookup(rpc_url: &str, address: &str) -> Result<Option<ReverseLookup>, String> {
    let addr_lower = address.trim_start_matches("0x").to_lowercase();
    if addr_lower.len() != 40 {
        return Err("Invalid EVM address length".to_string());
    }

    // Step 1: namehash of "<addr>.addr.reverse"
    let reverse_name = format!("{}.addr.reverse", addr_lower);
    let node = namehash(&reverse_name);
    let node_hex = hex::encode(node);

    // Step 2: registry.resolver(node)
    let resolver_addr = call_resolver(rpc_url, REGISTRY, &node_hex)?;
    if resolver_addr == "0x0000000000000000000000000000000000000000" {
        return Ok(None);
    }

    // Step 3: resolver.name(node)
    let name = call_name(rpc_url, &resolver_addr, &node_hex)?;
    if name.is_empty() {
        return Ok(None);
    }

    // Step 4: forward-verify by namehashing the returned name and
    // calling addr(bytes32) on its resolver
    let verified = forward_verify(rpc_url, &name, address).unwrap_or_default();

    Ok(Some(ReverseLookup { name, verified }))
}

// ── ENS namehash ────────────────────────────────────────────────────

/// EIP-137 namehash. Recursively hashes domain labels right-to-left to
/// produce a 32-byte node identifier.
///
///   namehash("")              = 0x0000...0000  (root)
///   namehash("eth")           = keccak(0x00..00 || keccak("eth"))
///   namehash("foo.eth")       = keccak(namehash("eth") || keccak("foo"))
///   namehash("bar.foo.eth")   = keccak(namehash("foo.eth") || keccak("bar"))
///
/// Why right-to-left? DNS naming is hierarchical with the root on the
/// right. ENS mirrors this so that a parent domain's namehash is a
/// prefix of the construction for any child — `namehash("eth")` is
/// computed exactly the same way regardless of which subdomain you're
/// resolving, which lets resolvers cache parent nodes efficiently.
///
/// Tested against the canonical EIP-137 vectors for "eth" and "foo.eth"
/// in the unit tests below.
pub fn namehash(name: &str) -> [u8; 32] {
    let mut node = [0u8; 32];
    if name.is_empty() {
        return node;
    }
    // Iterate labels right-to-left so we build up from the root.
    // `rsplit('.')` yields "eth" then "foo" for "foo.eth".
    for label in name.rsplit('.') {
        let label_hash = keccak256(label.as_bytes());
        // node = keccak256(parent_node || keccak256(label))
        let mut combined = [0u8; 64];
        combined[..32].copy_from_slice(&node);
        combined[32..].copy_from_slice(&label_hash);
        node = keccak256(&combined);
    }
    node
}

fn keccak256(data: &[u8]) -> [u8; 32] {
    let mut hasher = Keccak::v256();
    let mut out = [0u8; 32];
    hasher.update(data);
    hasher.finalize(&mut out);
    out
}

// ── eth_call wrappers ───────────────────────────────────────────────

/// Call ENS Registry: resolver(bytes32 node) → address
fn call_resolver(rpc_url: &str, registry: &str, node_hex: &str) -> Result<String, String> {
    // Function selector: keccak256("resolver(bytes32)")[..4] = 0x0178b8bf
    let calldata = format!("0x0178b8bf{}", node_hex);
    let result = eth_call(rpc_url, registry, &calldata)?;
    decode_address(&result)
}

/// Call resolver: name(bytes32 node) → string
fn call_name(rpc_url: &str, resolver: &str, node_hex: &str) -> Result<String, String> {
    // Function selector: keccak256("name(bytes32)")[..4] = 0x691f3431
    let calldata = format!("0x691f3431{}", node_hex);
    let result = eth_call(rpc_url, resolver, &calldata)?;
    decode_string(&result)
}

/// Call resolver: addr(bytes32 node) → address
fn call_addr(rpc_url: &str, resolver: &str, node_hex: &str) -> Result<String, String> {
    // Function selector: keccak256("addr(bytes32)")[..4] = 0x3b3b57de
    let calldata = format!("0x3b3b57de{}", node_hex);
    let result = eth_call(rpc_url, resolver, &calldata)?;
    decode_address(&result)
}

/// Forward-verify a reverse lookup result.
/// Returns true if namehash(name) → resolver → addr() matches `address`.
fn forward_verify(rpc_url: &str, name: &str, address: &str) -> Result<bool, String> {
    let forward_node = namehash(name);
    let forward_node_hex = hex::encode(forward_node);

    // Get the resolver for the forward name
    let forward_resolver = call_resolver(rpc_url, REGISTRY, &forward_node_hex)?;
    if forward_resolver == "0x0000000000000000000000000000000000000000" {
        return Ok(false);
    }

    // Get the address that the forward name resolves to
    let resolved = call_addr(rpc_url, &forward_resolver, &forward_node_hex)?;
    Ok(resolved.to_lowercase() == address.to_lowercase())
}

/// Generic eth_call.
fn eth_call(rpc_url: &str, to: &str, data: &str) -> Result<String, String> {
    let body = json!({
        "jsonrpc": "2.0",
        "method": "eth_call",
        "params": [
            { "to": to, "data": data },
            "latest"
        ],
        "id": 1,
    });

    let resp = ureq::post(rpc_url)
        .timeout(std::time::Duration::from_secs(8))
        .set("content-type", "application/json")
        .send_string(&body.to_string())
        .map_err(|e| format!("eth_call request failed: {}", e))?;

    if resp.status() != 200 {
        return Err(format!("eth_call HTTP {}", resp.status()));
    }

    let value: serde_json::Value = resp
        .into_json()
        .map_err(|e| format!("eth_call bad json: {}", e))?;

    if let Some(err) = value.get("error") {
        return Err(format!("eth_call rpc error: {}", err));
    }

    value
        .get("result")
        .and_then(|v| v.as_str())
        .map(|s| s.to_string())
        .ok_or_else(|| "eth_call missing result".to_string())
}

// ── Minimal ABI decoders ────────────────────────────────────────────

/// Decode a 32-byte word as an address (last 20 bytes, 0x-prefixed lowercase).
fn decode_address(hex_result: &str) -> Result<String, String> {
    let stripped = hex_result.trim_start_matches("0x");
    if stripped.len() < 64 {
        return Err(format!("address result too short: {}", stripped.len()));
    }
    // Address is the last 20 bytes (40 hex chars) of the 32-byte word
    let addr = &stripped[24..64];
    Ok(format!("0x{}", addr))
}

/// Decode an ABI-encoded `string`. Layout:
///   [0..32]:  offset (always 0x20 for a single string return)
///   [32..64]: length in bytes
///   [64..]:   string bytes, padded to a multiple of 32
fn decode_string(hex_result: &str) -> Result<String, String> {
    const MAX_STRING_LEN: usize = 4096; // ENS names are at most ~255 chars; 4KB is generous

    let stripped = hex_result.trim_start_matches("0x");
    if stripped.len() < 128 {
        return Ok(String::new());
    }
    let len_hex = &stripped[64..128];
    let len =
        usize::from_str_radix(len_hex, 16).map_err(|e| format!("bad string length: {}", e))?;
    if len == 0 {
        return Ok(String::new());
    }
    if len > MAX_STRING_LEN {
        return Err(format!(
            "string length {} exceeds max {}",
            len, MAX_STRING_LEN
        ));
    }
    // Use checked arithmetic so a malicious resolver can't trigger an overflow
    // panic by returning a giant length.
    let end = 128usize
        .checked_add(len.checked_mul(2).ok_or("string length overflow")?)
        .ok_or("string length overflow")?;
    if end > stripped.len() {
        return Err(format!(
            "string bytes truncated: need {}, have {}",
            end,
            stripped.len()
        ));
    }
    let bytes_hex = &stripped[128..end];
    let bytes = hex::decode(bytes_hex).map_err(|e| format!("bad string hex: {}", e))?;
    String::from_utf8(bytes).map_err(|e| format!("bad string utf8: {}", e))
}

#[allow(dead_code)]
fn _suppress_unused() {
    let _ = call_addr;
    let _ = rpc_client::eth_block_number;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn namehash_empty_is_zero() {
        let h = namehash("");
        assert_eq!(h, [0u8; 32]);
    }

    #[test]
    fn namehash_eth_known_vector() {
        // EIP-137 test vector for "eth"
        let h = namehash("eth");
        let expected =
            hex::decode("93cdeb708b7545dc668eb9280176169d1c33cfd8ed6f04690a0bcc88a93fc4ae")
                .unwrap();
        assert_eq!(h.as_slice(), expected.as_slice());
    }

    #[test]
    fn namehash_foo_eth_known_vector() {
        // EIP-137 test vector for "foo.eth"
        let h = namehash("foo.eth");
        let expected =
            hex::decode("de9b09fd7c5f901e23a3f19fecc54828e9c848539801e86591bd9801b019f84f")
                .unwrap();
        assert_eq!(h.as_slice(), expected.as_slice());
    }

    #[test]
    fn decode_address_extracts_last_20_bytes() {
        let result = "0x000000000000000000000000d8da6bf26964af9d7eed9e03e53415d37aa96045";
        let addr = decode_address(result).unwrap();
        assert_eq!(addr, "0xd8da6bf26964af9d7eed9e03e53415d37aa96045");
    }

    #[test]
    fn decode_string_handles_short_string() {
        // Encoded "vitalik.eth": offset(0x20) + length(11) + bytes padded
        let bytes = b"vitalik.eth";
        let mut padded = vec![0u8; 32];
        padded[..bytes.len()].copy_from_slice(bytes);
        let mut encoded = String::from("0x");
        // offset = 0x20
        encoded.push_str(&"00".repeat(31));
        encoded.push_str("20");
        // length = 11
        encoded.push_str(&"00".repeat(31));
        encoded.push_str("0b");
        // bytes
        encoded.push_str(&hex::encode(&padded));

        let s = decode_string(&encoded).unwrap();
        assert_eq!(s, "vitalik.eth");
    }
}
