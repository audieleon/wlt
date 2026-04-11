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

pub fn run(name: &str, copy: bool) -> Result<(), String> {
    let conn = crate::util::db()?;

    let address: String = conn
        .query_row(
            "SELECT address FROM wallets WHERE name = ?1",
            [name],
            |row| row.get(0),
        )
        .map_err(|_| crate::util::wallet_not_found(&conn, name))?;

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
    // Track the last real error so a "found but failed" outcome
    // produces a useful message instead of the generic
    // "no clipboard utility found".
    let mut last_err: Option<String> = None;
    for (cmd, args) in &[
        ("pbcopy", vec![]),
        ("xclip", vec!["-selection", "clipboard"]),
        ("xsel", vec!["--clipboard", "--input"]),
    ] {
        let spawn_result = Command::new(cmd)
            .args(args)
            .stdin(Stdio::piped())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn();
        let mut child = match spawn_result {
            Ok(c) => c,
            Err(_) => continue, // command not found — try the next
        };
        if let Some(mut stdin) = child.stdin.take() {
            if let Err(e) = stdin.write_all(text.as_bytes()) {
                last_err = Some(format!("{}: write failed: {}", cmd, e));
                continue;
            }
        }
        match child.wait() {
            Ok(s) if s.success() => return Ok(()),
            Ok(s) => {
                last_err = Some(format!("{} exited {}", cmd, s));
            }
            Err(e) => {
                last_err = Some(format!("{}: wait failed: {}", cmd, e));
            }
        }
    }
    Err(match last_err {
        Some(e) => format!("Clipboard copy failed: {}", e),
        None => "No clipboard utility found (tried pbcopy, xclip, xsel).".to_string(),
    })
}
