//! Shared helpers of the integration tests. HyperTK, no upstream counterpart.

#![allow(dead_code)]

use std::collections::HashMap;
use std::ffi::OsString;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};

use hypertk_luaconf::paths::Locations;

/// A fresh, empty directory under CARGO_TARGET_TMPDIR (mode 0755).
pub fn tmp_dir(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("luaconf-{name}"));
    if dir.exists() {
        // Directories a test made unreadable or open are reset first.
        set_mode(&dir, 0o755);
        fs::remove_dir_all(&dir).expect("remove the old test directory");
    }
    fs::create_dir_all(&dir).expect("create the test directory");
    set_mode(&dir, 0o755);
    // The real path, so that comparisons with resolved paths hold.
    fs::canonicalize(&dir).expect("resolve the test directory")
}

pub fn set_mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).expect("set the mode");
}

/// Creates `dir` and its missing parents with mode 0755.
pub fn make_dir(dir: &Path) {
    let mut missing = Vec::new();
    let mut current = dir;
    while !current.exists() {
        missing.push(current.to_path_buf());
        match current.parent() {
            Some(parent) => current = parent,
            None => break,
        }
    }
    for path in missing.into_iter().rev() {
        fs::create_dir(&path).expect("create a directory");
        set_mode(&path, 0o755);
    }
}

/// Writes `text` to `path` (mode 0644), creating the parents (0755).
pub fn write_file(path: &Path, text: &str) {
    make_dir(path.parent().expect("a parent"));
    fs::write(path, text).expect("write a file");
    set_mode(path, 0o644);
}

/// A variable lookup over fixed pairs.
pub fn vars(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> + use<> {
    let map: HashMap<String, OsString> = pairs
        .iter()
        .map(|(k, v)| (k.to_string(), OsString::from(v)))
        .collect();
    move |name: &str| map.get(name).cloned()
}

/// Locations with `$CFG = root/cfg`, `$STATE = root/state`,
/// `$DEFAULTS = root/defaults`, and the given mode and safe mode.
pub fn locations(root: &Path, mode: Option<&str>, safe: bool) -> Locations {
    let cfg = root.join("cfg");
    let state = root.join("state");
    let defaults = root.join("defaults");
    let mut pairs: Vec<(&str, &str)> = vec![
        ("HYPERDE_CONFIG_DIR", cfg.to_str().unwrap()),
        ("HYPERDE_STATE_DIR", state.to_str().unwrap()),
        ("HYPERDE_DEFAULTS_DIR", defaults.to_str().unwrap()),
    ];
    if let Some(mode) = mode {
        pairs.push(("HYPERDE_MODE", mode));
    }
    if safe {
        pairs.push(("HYPERDE_SAFE_MODE", "1"));
    }
    Locations::from_vars(&vars(&pairs)).expect("locations")
}
