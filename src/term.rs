//! Terminal escape sequence helpers.
//!
//! OSC 8 hyperlinks let supported terminals render text as clickable
//! links that open in the user's browser. The format is:
//!
//!   ESC ] 8 ; ; <URL> ESC \ <TEXT> ESC ] 8 ; ; ESC \
//!
//! Terminals that support OSC 8: iTerm2, WezTerm, Kitty, Alacritty,
//! gnome-terminal, modern macOS Terminal, foot, contour, Windows Terminal.
//! Unsupported terminals ignore the escape codes and just see the text.

/// Wrap text in an OSC 8 hyperlink escape sequence.
///
/// In supporting terminals, the returned string renders as clickable
/// text that opens `url`. In unsupporting terminals, only `text` is
/// visible (the escape codes are silently ignored).
pub fn hyperlink(text: &str, url: &str) -> String {
    format!("\x1b]8;;{}\x1b\\{}\x1b]8;;\x1b\\", url, text)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hyperlink_wraps_text_with_escape_codes() {
        let result = hyperlink("etherscan", "https://etherscan.io");
        assert!(result.contains("etherscan"));
        assert!(result.contains("https://etherscan.io"));
        assert!(result.starts_with("\x1b]8;;"));
        assert!(result.ends_with("\x1b]8;;\x1b\\"));
    }

    #[test]
    fn hyperlink_handles_empty_text() {
        let result = hyperlink("", "https://example.com");
        assert!(result.contains("https://example.com"));
    }
}
