//! HyperTK, no upstream counterpart: helpers for tests of HyperTK crates.

use std::io;
use std::os::unix::fs::DirBuilderExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};

/// Makes directory names of one process unique.
static COUNTER: AtomicU32 = AtomicU32::new(0);

/// The most names tried when directories of that name exist already.
const ATTEMPTS: u32 = 64;

/// A private directory with a short path for runtime files and sockets
/// (Unix socket paths are limited to 108 bytes):
/// `/tmp/htk-<tag>-<pid>-<counter>`, mode 0700, removed with its contents
/// when dropped.
#[derive(Debug)]
pub struct ShortTempDir {
    path: PathBuf,
}

impl ShortTempDir {
    /// Creates the directory; `tag` is at most 8 bytes of `[a-z0-9]`.
    pub fn new(tag: &str) -> io::Result<ShortTempDir> {
        let valid = !tag.is_empty()
            && tag.len() <= 8
            && tag
                .bytes()
                .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit());
        if !valid {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "the tag must be 1 to 8 bytes of [a-z0-9]",
            ));
        }
        let pid = std::process::id();
        for _ in 0..ATTEMPTS {
            let counter = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = PathBuf::from(format!("/tmp/htk-{tag}-{pid}-{counter}"));
            match std::fs::DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Ok(ShortTempDir { path }),
                // A leftover of an earlier process with the same pid.
                Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {}
                Err(error) => return Err(error),
            }
        }
        Err(io::Error::new(
            io::ErrorKind::AlreadyExists,
            "no unused /tmp/htk-* name found",
        ))
    }

    /// The directory.
    pub fn path(&self) -> &Path {
        &self.path
    }
}

impl Drop for ShortTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.path);
    }
}

#[cfg(test)]
mod tests {
    use std::os::unix::fs::PermissionsExt;

    use super::*;

    #[test]
    fn directory_is_private_short_and_removed() {
        let path = {
            let dir = ShortTempDir::new("unit").unwrap();
            let path = dir.path().to_path_buf();
            assert!(path.to_str().unwrap().starts_with("/tmp/htk-unit-"));
            assert!(path.as_os_str().len() < 60);
            let mode = std::fs::metadata(&path).unwrap().permissions().mode();
            assert_eq!(mode & 0o777, 0o700);
            std::fs::write(path.join("file"), b"x").unwrap();
            path
        };
        assert!(!path.exists());
    }

    #[test]
    fn names_differ() {
        let first = ShortTempDir::new("unit").unwrap();
        let second = ShortTempDir::new("unit").unwrap();
        assert_ne!(first.path(), second.path());
    }

    #[test]
    fn bad_tags_are_refused() {
        for tag in ["", "UPPER", "with-dash", "toolongtag", "a/b"] {
            assert_eq!(
                ShortTempDir::new(tag).unwrap_err().kind(),
                io::ErrorKind::InvalidInput,
                "{tag}"
            );
        }
    }
}
