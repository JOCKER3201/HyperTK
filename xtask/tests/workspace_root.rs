//! HyperTK, no upstream counterpart: `workspace_root` on directory trees.

use std::fs;
use std::path::{Path, PathBuf};

use hypertk_xtask::workspace_root;

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("workspace-root-{name}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn finds_the_enclosing_workspace() {
    let root = scratch("enclosing");
    fs::write(
        root.join("Cargo.toml"),
        "[workspace]\nmembers = [\"member\"]\n",
    )
    .unwrap();
    fs::create_dir_all(root.join("member/src")).unwrap();
    fs::write(
        root.join("member/Cargo.toml"),
        "[package]\nname = \"member\"\n",
    )
    .unwrap();
    // The scratch directory lies inside this workspace's target directory:
    // the nearest ancestor with a workspace table must be the scratch root.
    assert_eq!(workspace_root(&root.join("member")), Some(root.clone()));
    assert_eq!(workspace_root(&root.join("member/src")), Some(root.clone()));
    assert_eq!(workspace_root(&root), Some(root));
}

#[test]
fn the_nearest_workspace_wins() {
    let outer = scratch("nested");
    fs::write(outer.join("Cargo.toml"), "[workspace]\n").unwrap();
    let inner = outer.join("inner");
    fs::create_dir_all(&inner).unwrap();
    fs::write(
        inner.join("Cargo.toml"),
        "[workspace.package]\nversion = \"1\"\n",
    )
    .unwrap();
    assert_eq!(workspace_root(&inner), Some(inner));
}

#[test]
fn a_package_without_workspace_above_it_has_none_below_the_filesystem_root() {
    // /proc is a tree without any Cargo.toml.
    assert_eq!(workspace_root(Path::new("/proc/self")), None);
}
