//! HyperTK, no upstream counterpart: `cargo xtask`, the workspace tasks.

use std::path::Path;
use std::process::ExitCode;

fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let manifest_dir = Path::new(env!("CARGO_MANIFEST_DIR"));
    let root =
        hypertk_xtask::workspace_root(manifest_dir).unwrap_or_else(|| manifest_dir.join(".."));
    hypertk_xtask::cli::run(&args, &root)
}
