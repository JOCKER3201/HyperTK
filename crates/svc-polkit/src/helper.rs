//! HyperTK, no upstream counterpart: the pure parts of the agent helper's
//! protocol, as polkit 128's sources state it (read for the protocol facts
//! only):
//!
//! - The helper runs as `polkit-agent-helper-1 <user name>`
//!   (`polkitagentsession.c` passes the identity's user name as the only
//!   argument; a third argument, the cookie, is the old form and is not
//!   used).
//! - The agent writes the cookie as the first line on the helper's stdin
//!   (`<cookie>\n`; `polkitagenthelperprivate.c` reads at most 4096 bytes
//!   and requires the newline).
//! - The helper writes one message per line on stdout: `PAM_PROMPT_ECHO_OFF
//!   <text>`, `PAM_PROMPT_ECHO_ON <text>`, `PAM_ERROR_MSG <text>`,
//!   `PAM_TEXT_INFO <text>`, where `<text>` is the PAM message with one
//!   trailing newline removed and escaped with GLib's `g_strescape` (as its
//!   documentation describes it: `\b \f \n \r \t \v \\ \"` get a backslash,
//!   bytes 0x01 to 0x1f and 0x7f to 0xff become a backslash and three octal
//!   digits); the agent reads it back with `g_strcompress`'s documented
//!   rules (those escapes, octal of one to three digits, any other `\c` →
//!   `c`) and decodes the bytes as UTF-8 (lossy).
//! - After a prompt the agent writes the answer and a newline (`<answer>\n`;
//!   no newline is added when the answer already ends in one).
//! - The last line is `SUCCESS` or `FAILURE`; on success the helper itself
//!   has told the Authority (`AuthenticationAgentResponse2`).
//! - With polkit's socket-activated helper (`/run/polkit/agent-helper.socket`
//!   when it exists), the agent connects to the socket and writes the user
//!   name line first, then the cookie line; the rest is the same protocol on
//!   the socket.

/// One line from the helper.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum HelperMessage {
    /// `PAM_PROMPT_ECHO_OFF`: ask for a secret (a password), masked.
    PromptEchoOff(String),
    /// `PAM_PROMPT_ECHO_ON`: ask for text shown as typed (a user name).
    PromptEchoOn(String),
    /// `PAM_ERROR_MSG`.
    Error(String),
    /// `PAM_TEXT_INFO`.
    Info(String),
    /// `SUCCESS`.
    Success,
    /// `FAILURE`.
    Failure,
    /// Anything else (logged at warning level, ignored).
    Unknown(String),
}

/// Parses one line (without its newline; a trailing `\r` is not removed).
/// The prefix is matched with its space (`"PAM_ERROR_MSG "`); `SUCCESS` and
/// `FAILURE` are matched as prefixes, as polkit's agent does.
pub fn parse_line(line: &[u8]) -> HelperMessage {
    let text = |rest: &[u8]| String::from_utf8_lossy(&unescape(rest)).into_owned();
    if let Some(rest) = line.strip_prefix(b"PAM_PROMPT_ECHO_OFF ") {
        HelperMessage::PromptEchoOff(text(rest))
    } else if let Some(rest) = line.strip_prefix(b"PAM_PROMPT_ECHO_ON ") {
        HelperMessage::PromptEchoOn(text(rest))
    } else if let Some(rest) = line.strip_prefix(b"PAM_ERROR_MSG ") {
        HelperMessage::Error(text(rest))
    } else if let Some(rest) = line.strip_prefix(b"PAM_TEXT_INFO ") {
        HelperMessage::Info(text(rest))
    } else if line.starts_with(b"SUCCESS") {
        HelperMessage::Success
    } else if line.starts_with(b"FAILURE") {
        HelperMessage::Failure
    } else {
        HelperMessage::Unknown(String::from_utf8_lossy(line).into_owned())
    }
}

/// `g_strcompress` as documented (see the module docs), to bytes.
pub fn unescape(text: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(text.len());
    let mut bytes = text.iter().copied().peekable();
    while let Some(byte) = bytes.next() {
        if byte != b'\\' {
            out.push(byte);
            continue;
        }
        let Some(next) = bytes.next() else {
            // A trailing backslash escapes nothing and is dropped.
            break;
        };
        match next {
            b'0'..=b'7' => {
                // One to three octal digits; the value wraps like a `char`.
                let mut value = next - b'0';
                for _ in 0..2 {
                    match bytes.peek() {
                        Some(digit @ b'0'..=b'7') => {
                            value = value.wrapping_mul(8).wrapping_add(digit - b'0');
                            bytes.next();
                        }
                        _ => break,
                    }
                }
                out.push(value);
            }
            b'b' => out.push(0x08),
            b'f' => out.push(0x0c),
            b'n' => out.push(b'\n'),
            b'r' => out.push(b'\r'),
            b't' => out.push(b'\t'),
            b'v' => out.push(0x0b),
            other => out.push(other),
        }
    }
    out
}

/// `g_strescape` as documented (no exceptions): the helper's side, for
/// tests and the fake helper.
pub fn escape(text: &[u8]) -> String {
    let mut out = String::with_capacity(text.len());
    for &byte in text {
        match byte {
            0x08 => out.push_str("\\b"),
            0x0c => out.push_str("\\f"),
            b'\n' => out.push_str("\\n"),
            b'\r' => out.push_str("\\r"),
            b'\t' => out.push_str("\\t"),
            0x0b => out.push_str("\\v"),
            b'\\' => out.push_str("\\\\"),
            b'"' => out.push_str("\\\""),
            0x00..=0x1f | 0x7f..=0xff => {
                out.push('\\');
                out.push(char::from(b'0' + (byte >> 6)));
                out.push(char::from(b'0' + ((byte >> 3) & 7)));
                out.push(char::from(b'0' + (byte & 7)));
            }
            _ => out.push(char::from(byte)),
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_every_message_kind() {
        assert_eq!(
            parse_line(b"PAM_PROMPT_ECHO_OFF Password: "),
            HelperMessage::PromptEchoOff(String::from("Password: "))
        );
        assert_eq!(
            parse_line(b"PAM_PROMPT_ECHO_ON login: "),
            HelperMessage::PromptEchoOn(String::from("login: "))
        );
        assert_eq!(
            parse_line(b"PAM_ERROR_MSG Authentication failure"),
            HelperMessage::Error(String::from("Authentication failure"))
        );
        assert_eq!(
            parse_line(b"PAM_TEXT_INFO Welcome"),
            HelperMessage::Info(String::from("Welcome"))
        );
        assert_eq!(parse_line(b"SUCCESS"), HelperMessage::Success);
        assert_eq!(parse_line(b"FAILURE"), HelperMessage::Failure);
    }

    #[test]
    fn success_and_failure_match_as_prefixes() {
        assert_eq!(parse_line(b"SUCCESS and more"), HelperMessage::Success);
        assert_eq!(parse_line(b"FAILURE\r"), HelperMessage::Failure);
    }

    #[test]
    fn unknown_lines_are_kept_as_text() {
        assert_eq!(
            parse_line(b"hello"),
            HelperMessage::Unknown(String::from("hello"))
        );
        // The prefix needs its space.
        assert_eq!(
            parse_line(b"PAM_TEXT_INFO"),
            HelperMessage::Unknown(String::from("PAM_TEXT_INFO"))
        );
        assert_eq!(parse_line(b""), HelperMessage::Unknown(String::new()));
        // Not UTF-8: replaced, not an error.
        assert_eq!(
            parse_line(b"\xff"),
            HelperMessage::Unknown(String::from("\u{fffd}"))
        );
    }

    #[test]
    fn prompts_are_unescaped() {
        // `Pass\tw\303\266rd:` is "Pass<tab>wörd:" (the octal bytes are UTF-8).
        assert_eq!(
            parse_line(b"PAM_PROMPT_ECHO_OFF Pass\\tw\\303\\266rd:"),
            HelperMessage::PromptEchoOff(String::from("Pass\twörd:"))
        );
    }

    #[test]
    fn unescape_follows_g_strcompress() {
        assert_eq!(unescape(b"\\b\\f\\n\\r\\t\\v"), b"\x08\x0c\n\r\t\x0b");
        assert_eq!(unescape(b"\\\\ \\\""), b"\\ \"");
        assert_eq!(unescape(b"\\303\\266"), "ö".as_bytes());
        // One and two octal digits.
        assert_eq!(unescape(b"\\0"), [0]);
        assert_eq!(unescape(b"\\12"), [0o12]);
        assert_eq!(unescape(b"\\12x"), b"\nx");
        // At most three digits are taken.
        assert_eq!(unescape(b"\\1234"), [0o123, b'4']);
        // Unknown escapes keep the character; a trailing backslash goes.
        assert_eq!(unescape(b"\\q"), b"q");
        assert_eq!(unescape(b"ab\\"), b"ab");
        // A digit that is not octal ends the number.
        assert_eq!(unescape(b"\\18"), [1, b'8']);
        // The value wraps like a char (`\777` is 0x1ff, kept as 0xff).
        assert_eq!(unescape(b"\\777"), [0xff]);
    }

    #[test]
    fn escape_follows_g_strescape() {
        assert_eq!(escape(b"a\tb"), "a\\tb");
        assert_eq!(escape(b"\x08\x0c\n\r\t\x0b"), "\\b\\f\\n\\r\\t\\v");
        assert_eq!(escape(b"\\\""), "\\\\\\\"");
        assert_eq!(escape("ö".as_bytes()), "\\303\\266");
        assert_eq!(escape(&[0x01, 0x7f, 0xff]), "\\001\\177\\377");
        assert_eq!(escape(b"plain text: 1"), "plain text: 1");
    }

    #[test]
    fn escaped_forms_round_trip() {
        for escaped in [
            "Pass\\tw\\303\\266rd:",
            "line\\nbreak \\\\ \\\" \\001",
            "\\b\\f\\r\\v",
        ] {
            assert_eq!(escape(&unescape(escaped.as_bytes())), escaped);
        }
        // Every byte value except NUL.
        let all: Vec<u8> = (1..=255).collect();
        assert_eq!(unescape(escape(&all).as_bytes()), all);
    }
}
