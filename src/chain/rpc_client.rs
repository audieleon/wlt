//! Thin JSON-RPC client used by `wlt scan` and `wlt screen`.
//!
//! Wraps `ureq` with the small set of methods we need:
//!   - `eth_getTransactionCount` (cheap nonce probe)
//!   - `alchemy_getAssetTransfers` (rich activity, Alchemy-only)
//!   - `getSignaturesForAddress` (Solana)
//!
//! All calls are blocking with a short timeout. Errors are returned as
//! plain `String` so callers can decide whether to surface or swallow.

use std::time::Duration;

use serde_json::{json, Value};

const TIMEOUT: Duration = Duration::from_secs(8);

/// Outgoing transaction count for an EVM address.
/// Cheap, available on every public RPC, no API key needed.
pub fn eth_get_transaction_count(rpc_url: &str, address: &str) -> Result<u64, String> {
    let body = json!({
        "jsonrpc": "2.0",
        "method": "eth_getTransactionCount",
        "params": [address, "latest"],
        "id": 1,
    });

    let value = post_json(rpc_url, &body)?;

    let hex = value
        .get("result")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "missing result in eth_getTransactionCount".to_string())?;

    parse_hex_u64(hex).map_err(|e| format!("RPC returned invalid nonce ({}): {}", hex, e))
}

/// Most recent block number — useful for sanity checks.
pub fn eth_block_number(rpc_url: &str) -> Result<u64, String> {
    let body = json!({
        "jsonrpc": "2.0",
        "method": "eth_blockNumber",
        "params": [],
        "id": 1,
    });

    let value = post_json(rpc_url, &body)?;
    let hex = value
        .get("result")
        .and_then(|v| v.as_str())
        .ok_or_else(|| "missing result in eth_blockNumber".to_string())?;
    parse_hex_u64(hex).map_err(|e| format!("RPC returned invalid block number ({}): {}", hex, e))
}

/// Parse a 0x-prefixed (or unprefixed) hex string into u64. Wraps the
/// parser error so the caller gets a clearer message than the raw
/// `from_str_radix` "number too large to fit in target type" output.
fn parse_hex_u64(hex: &str) -> Result<u64, String> {
    let stripped = hex.strip_prefix("0x").unwrap_or(hex);
    u64::from_str_radix(stripped, 16)
        .map_err(|e| format!("hex parse failed: {}", e))
}

/// One asset transfer record returned by alchemy_getAssetTransfers.
#[derive(Debug, Clone)]
#[allow(dead_code)]
pub struct AssetTransfer {
    pub hash: String,
    pub block_num: u64,
    pub from: String,
    pub to: String,
    pub value: Option<f64>,
    pub asset: Option<String>,
    pub category: String,
}

/// Fetch the most recent N transfers in/out of an address.
/// Requires an Alchemy RPC URL — fails fast on non-Alchemy endpoints.
pub fn alchemy_get_asset_transfers(
    rpc_url: &str,
    address: &str,
    direction: TransferDirection,
    max_count: u32,
) -> Result<Vec<AssetTransfer>, String> {
    if !rpc_url.contains("alchemy.com") {
        return Err("alchemy_getAssetTransfers requires an Alchemy endpoint".to_string());
    }

    let address_field = match direction {
        TransferDirection::From => "fromAddress",
        TransferDirection::To => "toAddress",
    };

    let body = json!({
        "jsonrpc": "2.0",
        "method": "alchemy_getAssetTransfers",
        "params": [{
            "fromBlock": "0x0",
            "toBlock": "latest",
            address_field: address,
            "category": ["external", "internal", "erc20", "erc721", "erc1155"],
            "order": "desc",
            "maxCount": format!("0x{:x}", max_count),
            "withMetadata": false,
        }],
        "id": 1,
    });

    let value = post_json(rpc_url, &body)?;
    let transfers = value
        .get("result")
        .and_then(|r| r.get("transfers"))
        .and_then(|t| t.as_array())
        .ok_or_else(|| "missing transfers in alchemy response".to_string())?;

    let mut out = Vec::with_capacity(transfers.len());
    for t in transfers {
        let hash = t
            .get("hash")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let block_num = t
            .get("blockNum")
            .and_then(|v| v.as_str())
            .and_then(|s| {
                let stripped = s.strip_prefix("0x").unwrap_or(s);
                u64::from_str_radix(stripped, 16).ok()
            })
            .unwrap_or(0);
        let from = t
            .get("from")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let to = t
            .get("to")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let value_num = t.get("value").and_then(|v| v.as_f64());
        let asset = t.get("asset").and_then(|v| v.as_str()).map(String::from);
        let category = t
            .get("category")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();

        out.push(AssetTransfer {
            hash,
            block_num,
            from,
            to,
            value: value_num,
            asset,
            category,
        });
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy)]
pub enum TransferDirection {
    From,
    To,
}

/// Solana: most recent signature for an address.
/// Returns (signature, slot, block_time).
pub fn sol_get_signatures(rpc_url: &str, address: &str) -> Result<Vec<SolSignature>, String> {
    let body = json!({
        "jsonrpc": "2.0",
        "method": "getSignaturesForAddress",
        "params": [address, { "limit": 5 }],
        "id": 1,
    });

    let value = post_json(rpc_url, &body)?;
    let sigs = value
        .get("result")
        .and_then(|v| v.as_array())
        .ok_or_else(|| "missing result in getSignaturesForAddress".to_string())?;

    let mut out = Vec::with_capacity(sigs.len());
    for s in sigs {
        let signature = s
            .get("signature")
            .and_then(|v| v.as_str())
            .unwrap_or("")
            .to_string();
        let slot = s.get("slot").and_then(|v| v.as_u64()).unwrap_or(0);
        let block_time = s.get("blockTime").and_then(|v| v.as_i64());
        out.push(SolSignature {
            signature,
            slot,
            block_time,
        });
    }
    Ok(out)
}

#[derive(Debug, Clone)]
pub struct SolSignature {
    pub signature: String,
    pub slot: u64,
    pub block_time: Option<i64>,
}

/// Public eth_call escape hatch for callers that need to issue a
/// custom JSON-RPC request and get the raw result back. Used by
/// `chain::safe` to call `proxyCreationCode()` on the Safe factory.
/// The body must be a complete JSON-RPC request with method, params,
/// id, etc.
pub fn raw_eth_call(rpc_url: &str, body: &Value) -> Result<Value, String> {
    post_json(rpc_url, body)
}

// ── Internal ────────────────────────────────────────────────────────

fn post_json(url: &str, body: &Value) -> Result<Value, String> {
    let resp = ureq::post(url)
        .timeout(TIMEOUT)
        .set("content-type", "application/json")
        .send_string(&body.to_string())
        // ureq's Display impl includes the request URL, which for
        // Alchemy/Infura/etc. embeds the API key. Mask the URL out
        // of the error string before surfacing to the caller.
        .map_err(|e| format!("request failed: {}", short(&scrub_url(&e.to_string(), url))))?;

    if resp.status() != 200 {
        return Err(format!("HTTP {} from {}", resp.status(), masked_host(url)));
    }

    let value: Value = resp
        .into_json()
        .map_err(|e| format!("bad json: {}", short(&e.to_string())))?;

    if let Some(err) = value.get("error") {
        // RPC-level errors can also echo back parts of the request
        // URL on some providers; scrub for safety.
        return Err(format!(
            "rpc error: {}",
            short(&scrub_url(&err.to_string(), url))
        ));
    }

    Ok(value)
}

/// Replace any occurrence of `secret_url` (the full RPC URL with API
/// key) inside `text` with the masked form. Used so error messages
/// don't accidentally surface the API key when ureq or the RPC server
/// echoes the request URL back in its error string.
fn scrub_url(text: &str, secret_url: &str) -> String {
    let masked = crate::store::rpc::mask_url(secret_url);
    text.replace(secret_url, &masked)
}

/// Return only the host portion of an RPC URL, with the API key
/// masked. Suitable for "HTTP 401 from <host>" style messages.
fn masked_host(url: &str) -> String {
    crate::store::rpc::mask_url(url)
}

fn short(s: &str) -> String {
    // Char-aware truncation so a multibyte UTF-8 char straddling
    // byte index 100 doesn't panic at a non-char boundary.
    let max_chars = 100;
    if s.chars().count() > max_chars {
        let head: String = s.chars().take(max_chars).collect();
        format!("{}…", head)
    } else {
        s.to_string()
    }
}
