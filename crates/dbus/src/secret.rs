//! HyperTK, no upstream counterpart: a text secret (a password, a PIN, a
//! Wi-Fi or VPN key) that is cleared when dropped and never printed.
//!
//! The agents of batch 4 (`hypertk-svc-network`'s secret agent,
//! `hypertk-svc-bluetooth`'s pairing agent, `hypertk-svc-polkit`'s
//! authentication agent) take and hand out secrets as [`Secret`]s, so that
//! a secret never reaches a log, a panic message or a `Debug` dump by
//! accident, and the buffer that held it is overwritten when it is dropped.
//!
//! Clearing is best effort: the bytes this value owns are zeroed on drop
//! (and by [`Secret::clear`]); copies made elsewhere (a `String` that grew
//! and reallocated before it was turned into a `Secret`, a D-Bus message
//! buffer inside `zbus`, a pipe's kernel buffer) are out of its reach. Build
//! a `Secret` once from the text field's buffer ([`Secret::new`] takes the
//! `String` without copying) and pass it on by value.

use std::fmt;

/// A secret text, zeroed when dropped; `Debug` and `Display` print
/// `Secret(..)` only. Not `Clone` (every copy is one more buffer to clear),
/// not comparable (no timing side channel through `==`). `Send + Sync`.
pub struct Secret {
    // UTF-8, checked at construction.
    bytes: Vec<u8>,
}

impl Secret {
    /// Takes `text` without copying it.
    pub fn new(text: String) -> Secret {
        Secret {
            bytes: text.into_bytes(),
        }
    }

    /// Copies `text` (the caller clears its own buffer).
    pub fn copy_from(text: &str) -> Secret {
        Secret {
            bytes: text.as_bytes().to_vec(),
        }
    }

    /// An empty secret (an empty password is a valid answer to a prompt).
    pub fn empty() -> Secret {
        Secret { bytes: Vec::new() }
    }

    /// The text, for the one place that must send it.
    pub fn expose(&self) -> &str {
        // The bytes come from a `String` or a `&str` and are never changed
        // except by `clear`, which leaves an empty (valid) text.
        std::str::from_utf8(&self.bytes).unwrap_or("")
    }

    /// The length in bytes.
    pub fn len(&self) -> usize {
        self.bytes.len()
    }

    /// Whether the secret is empty.
    pub fn is_empty(&self) -> bool {
        self.bytes.is_empty()
    }

    /// Overwrites and empties the secret now.
    pub fn clear(&mut self) {
        wipe(&mut self.bytes);
        self.bytes.clear();
    }
}

/// Overwrites the whole allocation of `bytes` (its spare capacity too) with
/// zeros, in a way the optimiser may not drop as a dead store.
pub(crate) fn wipe(bytes: &mut Vec<u8>) {
    let capacity = bytes.capacity();
    bytes.resize(capacity, 0);
    bytes.fill(0);
    std::hint::black_box(&*bytes);
}

impl Drop for Secret {
    fn drop(&mut self) {
        wipe(&mut self.bytes);
    }
}

impl From<String> for Secret {
    fn from(text: String) -> Secret {
        Secret::new(text)
    }
}

impl Default for Secret {
    fn default() -> Secret {
        Secret::empty()
    }
}

impl fmt::Debug for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

impl fmt::Display for Secret {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str("Secret(..)")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exposes_the_text_and_hides_it_from_formatting() {
        let secret = Secret::new(String::from("hunter2"));
        assert_eq!(secret.expose(), "hunter2");
        assert_eq!(secret.len(), 7);
        assert_eq!(format!("{secret:?}"), "Secret(..)");
        assert_eq!(format!("{secret}"), "Secret(..)");
    }

    #[test]
    fn clear_empties_it() {
        let mut secret = Secret::copy_from("pin");
        secret.clear();
        assert!(secret.is_empty());
        assert_eq!(secret.expose(), "");
    }

    #[test]
    fn wipe_zeroes_the_whole_allocation() {
        let mut bytes = Vec::with_capacity(16);
        bytes.extend_from_slice(b"secret");
        wipe(&mut bytes);
        assert_eq!(bytes.len(), bytes.capacity());
        assert!(bytes.iter().all(|&b| b == 0));
    }

    #[test]
    fn is_send_and_sync() {
        fn check<T: Send + Sync>() {}
        check::<Secret>();
    }
}
