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

    let stripped = hex.strip_prefix("0x").unwrap_or(hex);
    u64::from_str_radix(stripped, 16).map_err(|e| format!("bad hex nonce: {}", e))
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
    let stripped = hex.strip_prefix("0x").unwrap_or(hex);
    u64::from_str_radix(stripped, 16).map_err(|e| format!("bad hex block: {}", e))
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

// ── Internal ────────────────────────────────────────────────────────

fn post_json(url: &str, body: &Value) -> Result<Value, String> {
    let resp = ureq::post(url)
        .timeout(TIMEOUT)
        .set("content-type", "application/json")
        .send_string(&body.to_string())
        .map_err(|e| format!("request failed: {}", short(&e.to_string())))?;

    if resp.status() != 200 {
        return Err(format!("HTTP {}", resp.status()));
    }

    let value: Value = resp
        .into_json()
        .map_err(|e| format!("bad json: {}", short(&e.to_string())))?;

    if let Some(err) = value.get("error") {
        return Err(format!("rpc error: {}", short(&err.to_string())));
    }

    Ok(value)
}

fn short(s: &str) -> String {
    if s.len() > 100 {
        format!("{}…", &s[..100])
    } else {
        s.to_string()
    }
}
