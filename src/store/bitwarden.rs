//! Bitwarden CLI integration — the durable encrypted store.
//!
//! All wallet data lives in Bitwarden as the source of truth.
//! This module wraps the `bw` CLI for authentication, folder
//! management, and CRUD operations on wallet entries.

use std::process::Command;

use serde::{Deserialize, Serialize};

/// A Bitwarden login item as returned by `bw get item` / `bw list items`.
///
/// The `type` field is required by `bw create item` — without it the CLI
/// can't determine which subtype object (login/secureNote/card/identity)
/// to read, and emits a misleading "Cannot read properties of undefined"
/// error. Type 1 = login, which is what we use for tracked wallets so
/// the address can live in the username field for searchability.
#[derive(Debug, Serialize, Deserialize)]
pub struct BwItem {
    #[serde(skip_serializing_if = "Option::is_none")]
    pub id: Option<String>,
    /// Item type: 1 = login, 2 = secure note, 3 = card, 4 = identity.
    /// Always 1 for wlt-managed items.
    #[serde(rename = "type")]
    pub item_type: u8,
    pub name: String,
    #[serde(rename = "folderId")]
    pub folder_id: Option<String>,
    #[serde(rename = "organizationId")]
    pub organization_id: Option<String>,
    #[serde(rename = "collectionIds")]
    pub collection_ids: Option<Vec<String>>,
    pub notes: Option<String>,
    pub login: Option<BwLogin>,
    /// 0 = no master password reprompt
    pub reprompt: u8,
    pub favorite: bool,
    /// Server-side revision timestamp. Returned by `bw get/list/create/edit`
    /// and used by wlt for compare-and-swap conflict detection on push.
    /// Skipped on serialize so we don't try to send it back to bw on
    /// create/update payloads (which would be ignored at best).
    #[serde(
        rename = "revisionDate",
        default,
        skip_serializing_if = "Option::is_none"
    )]
    pub revision_date: Option<String>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BwLogin {
    pub username: Option<String>,
    pub password: Option<String>,
    pub uris: Option<Vec<BwUri>>,
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub struct BwUri {
    pub uri: String,
}

#[derive(Debug, Serialize, Deserialize)]
pub struct BwFolder {
    pub id: String,
    pub name: String,
}

/// Check if `bw` is installed and accessible.
pub fn check_installed() -> bool {
    Command::new("bw")
        .arg("--version")
        .output()
        .map(|o| o.status.success())
        .unwrap_or(false)
}

/// Check if the user is currently logged in and the vault is unlocked.
/// Returns the session key if unlocked.
pub fn get_status() -> BwStatus {
    let output = Command::new("bw").args(["status"]).output();

    match output {
        Ok(out) if out.status.success() => {
            let stdout = String::from_utf8_lossy(&out.stdout);
            if let Ok(status) = serde_json::from_str::<BwStatusResponse>(&stdout) {
                match status.status.as_str() {
                    "unlocked" => BwStatus::Unlocked,
                    "locked" => BwStatus::Locked,
                    "unauthenticated" => BwStatus::NotLoggedIn,
                    _ => BwStatus::Unknown,
                }
            } else {
                BwStatus::Unknown
            }
        }
        _ => BwStatus::NotInstalled,
    }
}

#[derive(Debug, PartialEq)]
pub enum BwStatus {
    Unlocked,
    Locked,
    NotLoggedIn,
    NotInstalled,
    Unknown,
}

#[derive(Deserialize)]
struct BwStatusResponse {
    status: String,
}

/// Unlock the vault interactively. Returns the session key.
#[allow(dead_code)]
pub fn unlock() -> Result<String, String> {
    // bw unlock outputs a line like:
    // export BW_SESSION="..."
    let output = Command::new("bw")
        .args(["unlock", "--raw"])
        .stdin(std::process::Stdio::inherit())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::inherit())
        .output()
        .map_err(|e| format!("Failed to run bw unlock: {}", e))?;

    if output.status.success() {
        let session = String::from_utf8_lossy(&output.stdout).trim().to_string();
        if session.is_empty() {
            Err("bw unlock returned empty session".to_string())
        } else {
            Ok(session)
        }
    } else {
        Err("bw unlock failed".to_string())
    }
}

/// Login to Bitwarden interactively.
#[allow(dead_code)]
pub fn login() -> Result<(), String> {
    let status = Command::new("bw")
        .args(["login"])
        .stdin(std::process::Stdio::inherit())
        .stdout(std::process::Stdio::inherit())
        .stderr(std::process::Stdio::inherit())
        .status()
        .map_err(|e| format!("Failed to run bw login: {}", e))?;

    if status.success() {
        Ok(())
    } else {
        Err("bw login failed".to_string())
    }
}

/// List all folders, filtered by prefix.
pub fn list_folders(session: &str, prefix: &str) -> Result<Vec<BwFolder>, String> {
    let output = bw_cmd(session, &["list", "folders"])?;
    let folders: Vec<BwFolder> =
        serde_json::from_str(&output).map_err(|e| format!("Failed to parse folders: {}", e))?;
    Ok(folders
        .into_iter()
        .filter(|f| f.name.starts_with(prefix))
        .collect())
}

/// Create a folder. Returns the folder ID.
pub fn create_folder(session: &str, name: &str) -> Result<String, String> {
    // Use serde_json to encode the payload so folder names containing
    // double quotes, backslashes, or other JSON-special characters are
    // properly escaped. The previous string-formatting approach would
    // produce malformed JSON for any name with a `"` in it.
    let payload = serde_json::to_string(&serde_json::json!({ "name": name }))
        .map_err(|e| format!("Failed to encode folder payload: {}", e))?;
    let encoded = base64_encode(&payload);
    let output = bw_cmd(session, &["create", "folder", &encoded])?;
    let folder: BwFolder =
        serde_json::from_str(&output).map_err(|e| format!("Failed to parse folder: {}", e))?;
    Ok(folder.id)
}

/// List items in a specific folder.
pub fn list_items(session: &str, folder_id: &str) -> Result<Vec<BwItem>, String> {
    let output = bw_cmd(session, &["list", "items", "--folderid", folder_id])?;
    serde_json::from_str(&output).map_err(|e| format!("Failed to parse items: {}", e))
}

/// Fetch a single item by id. Used by the conflict-detection path on
/// push to read the server's current `revisionDate` before overwriting.
/// Returns Err if the item doesn't exist (so the caller can decide
/// whether that's an orphaned local row or a real failure).
pub fn get_item(session: &str, id: &str) -> Result<BwItem, String> {
    let output = bw_cmd(session, &["get", "item", id])?;
    serde_json::from_str(&output).map_err(|e| format!("Failed to parse item: {}", e))
}

/// Create a new login item. Returns the item ID and the server's
/// initial `revisionDate` so the caller can record both locally for
/// future conflict detection.
pub fn create_item(session: &str, item: &BwItem) -> Result<(String, Option<String>), String> {
    let json = serde_json::to_string(item).map_err(|e| format!("Failed to serialize: {}", e))?;
    let encoded = base64_encode(&json);
    let output = bw_cmd(session, &["create", "item", &encoded])?;
    let created: BwItem = serde_json::from_str(&output)
        .map_err(|e| format!("Failed to parse created item: {}", e))?;
    Ok((created.id.unwrap_or_default(), created.revision_date))
}

/// Update an existing item. Returns the new `revisionDate` so the
/// caller can store it locally and the next push can compare against it.
pub fn update_item(session: &str, id: &str, item: &BwItem) -> Result<Option<String>, String> {
    let json = serde_json::to_string(item).map_err(|e| format!("Failed to serialize: {}", e))?;
    let encoded = base64_encode(&json);
    let output = bw_cmd(session, &["edit", "item", id, &encoded])?;
    // bw edit returns the updated item; pull the new revisionDate out.
    // If parsing fails (older bw versions might emit nothing on edit),
    // fall through with None — the next pull will reconcile.
    let updated: Option<BwItem> = serde_json::from_str(&output).ok();
    Ok(updated.and_then(|i| i.revision_date))
}

/// Sync the local Bitwarden cache with the server.
pub fn sync_vault(session: &str) -> Result<(), String> {
    bw_cmd(session, &["sync"])?;
    Ok(())
}

/// Delete an item by id. Soft-delete (moves to trash) by default with bw,
/// which is recoverable from the Bitwarden UI for ~30 days.
pub fn delete_item(session: &str, id: &str) -> Result<(), String> {
    bw_cmd(session, &["delete", "item", id])?;
    Ok(())
}

/// Run a `bw` command with the session key and return stdout.
fn bw_cmd(session: &str, args: &[&str]) -> Result<String, String> {
    // Reject sessions containing null bytes — POSIX env vars can't
    // contain `\0` and Command::env() will error confusingly. A null
    // byte in BW_SESSION would only happen via tampering, but the
    // explicit check produces a better error message and protects
    // against subprocess implementation quirks.
    if session.contains('\0') {
        return Err("BW_SESSION contains a null byte; refusing to invoke bw".to_string());
    }

    let output = Command::new("bw")
        .args(args)
        .env("BW_SESSION", session)
        .output()
        .map_err(|e| format!("Failed to run bw: {}", e))?;

    if output.status.success() {
        Ok(String::from_utf8_lossy(&output.stdout).to_string())
    } else {
        let stderr = String::from_utf8_lossy(&output.stderr);
        Err(format!("bw {} failed: {}", args.join(" "), stderr))
    }
}

/// Base64 encode a string (bw CLI requires base64-encoded JSON for create/edit).
fn base64_encode(input: &str) -> String {
    use base64::Engine;
    base64::engine::general_purpose::STANDARD.encode(input.as_bytes())
}
