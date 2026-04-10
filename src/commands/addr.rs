//! `wlt addr <name>` — print a wallet's raw address.
//!
//! Outputs ONLY the address to stdout (no banner, no color, no newline
//! decoration beyond a single trailing newline). Errors go to stderr so
//! the address is the only thing on stdout — making it safe for
//! shell pipelines like `wlt addr foo | pbcopy`.
//!
//! With `--copy`, pipes the address into `pbcopy` (macOS) or `xclip -sel
//! clipboard` (Linux) so you don't need to remember the pipe yourself.

use std::io::Write;
use std::process::{Command, Stdio};

use crate::store::local;

pub fn run(name: &str, copy: bool) -> Result<(), String> {
    let conn = local::init_db().map_err(|e| format!("Database error: {}", e))?;

    let address: String = conn
        .query_row(
            "SELECT address FROM wallets WHERE name = ?1",
            [name],
            |row| row.get(0),
        )
        .map_err(|_| format!("Wallet '{}' not found.", name))?;

    if copy {
        copy_to_clipboard(&address)?;
        eprintln!("Copied {} to clipboard.", address);
    } else {
        // Plain stdout, single trailing newline.
        println!("{}", address);
    }

    Ok(())
}

fn copy_to_clipboard(text: &str) -> Result<(), String> {
    // Try pbcopy first (macOS), fall back to xclip (Linux), then xsel.
    for (cmd, args) in &[
        ("pbcopy", vec![]),
        ("xclip", vec!["-selection", "clipboard"]),
        ("xsel", vec!["--clipboard", "--input"]),
    ] {
        if let Ok(mut child) = Command::new(cmd)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
        {
            if let Some(mut stdin) = child.stdin.take() {
                let _ = stdin.write_all(text.as_bytes());
            }
            let status = child
                .wait()
                .map_err(|e| format!("Clipboard command failed: {}", e))?;
            if status.success() {
                return Ok(());
            }
        }
    }
    Err("No clipboard utility found (tried pbcopy, xclip, xsel).".to_string())
}
