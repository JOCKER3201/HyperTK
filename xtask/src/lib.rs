//! HyperTK, no upstream counterpart: workspace tasks (license gate, glibc
//! check, mlua feature check, test rig).
//!
//! The public interface is fixed in docs/API.md, section 16. hyper-shell-rust's xtask depends on this library
//! by path and calls [`cli::run`] with its own workspace root, so both
//! workspaces share one implementation.

#![forbid(unsafe_code)]

use std::path::{Path, PathBuf};

pub mod cli;
pub mod glibc;
pub mod license;
pub mod lua_features;
pub mod rig;

/// The version the tool reports.
pub const VERSION: &str = "0.0.1";

/// The workspace root of a crate inside it: the nearest ancestor of
/// `manifest_dir` (inclusive) whose `Cargo.toml` has a `[workspace]` table.
pub fn workspace_root(manifest_dir: &Path) -> Option<PathBuf> {
    manifest_dir
        .ancestors()
        .find(|directory| {
            std::fs::read_to_string(directory.join("Cargo.toml"))
                .is_ok_and(|manifest| declares_workspace(&manifest))
        })
        .map(Path::to_path_buf)
}

/// Whether a manifest has a `[workspace]` table (or a sub-table of it, which
/// makes the table exist too).
fn declares_workspace(manifest: &str) -> bool {
    manifest.lines().any(|line| {
        let line = line.trim();
        line == "[workspace]" || line.starts_with("[workspace.")
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_workspace_table_is_recognised_by_its_header() {
        assert!(declares_workspace("[workspace]\nmembers = []"));
        assert!(declares_workspace(
            "  [workspace.dependencies]\nlog = \"0.4\""
        ));
        assert!(!declares_workspace(
            "[package]\nname = \"x\"\n[dependencies]\n"
        ));
        assert!(!declares_workspace("# [workspace]\n"));
    }

    #[test]
    fn this_workspace_is_found_from_the_crate() {
        let root = workspace_root(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
        assert!(root.join("Cargo.toml").is_file());
        assert!(root.join("xtask").is_dir());
    }
}
