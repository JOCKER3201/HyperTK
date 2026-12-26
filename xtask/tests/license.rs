//! HyperTK, no upstream counterpart: the license gate as a test, so that
//! `cargo test --workspace` fails on a bad dependency.

use std::path::Path;

use hypertk_xtask::license::check_workspace;
use hypertk_xtask::workspace_root;

#[test]
fn every_dependency_of_the_workspace_has_an_allowed_license() {
    let root = workspace_root(Path::new(env!("CARGO_MANIFEST_DIR"))).unwrap();
    let violations = check_workspace(&root).unwrap();
    let report: Vec<String> = violations.iter().map(ToString::to_string).collect();
    assert!(
        violations.is_empty(),
        "license violations:\n{}",
        report.join("\n")
    );
}
