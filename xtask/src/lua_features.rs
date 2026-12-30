//! HyperTK, no upstream counterpart: the mlua feature check (the Lua
//! settings specification, section 5): mlua is built with exactly `lua55`
//! and `vendored`, never `send` or `async`, because HyperWM's Lua closures
//! are not `Send` and Cargo unifies features across a workspace.

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::io;
use std::path::Path;
use std::process::Command;

/// mlua features no workspace may enable.
pub const FORBIDDEN_FEATURES: &[&str] = &["send", "async"];

/// The features of `mlua` that `cargo tree -e features -i mlua` lists.
///
/// Each feature is a line `mlua feature "<name>"` below the root line, after
/// the tree-drawing characters; every other line is ignored.
pub fn parse_features(tree: &str) -> BTreeSet<String> {
    tree.lines()
        .filter_map(|line| {
            let text = line.trim_start_matches(|c: char| {
                c.is_whitespace() || matches!(c, '│' | '├' | '└' | '─')
            });
            let rest = text.strip_prefix("mlua feature \"")?;
            let end = rest.find('"')?;
            Some(rest[..end].to_owned())
        })
        .collect()
}

/// The forbidden features among `features`, in [`FORBIDDEN_FEATURES`] order.
pub fn forbidden(features: &BTreeSet<String>) -> Vec<String> {
    FORBIDDEN_FEATURES
        .iter()
        .filter(|feature| features.contains(**feature))
        .map(|feature| (*feature).to_owned())
        .collect()
}

/// Runs `cargo tree --workspace --target all -e features -i mlua --offline
/// --locked` in `workspace_root` (with the workspace members' default
/// features, as a workspace build resolves them; `--locked` so that the
/// check never rewrites Cargo.lock) and returns mlua's features; None when
/// mlua is not in the dependency graph.
pub fn mlua_features(workspace_root: &Path) -> io::Result<Option<BTreeSet<String>>> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"));
    let output = Command::new(cargo)
        .args([
            "tree",
            "--workspace",
            "--target",
            "all",
            "-e",
            "features",
            "-i",
            "mlua",
            "--offline",
            "--locked",
        ])
        .current_dir(workspace_root)
        .output()?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    // cargo tree reports an unknown package on stderr, with exit status 0.
    if stderr.contains("did not match any packages") {
        return Ok(None);
    }
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "cargo tree failed ({}): {}",
            output.status,
            stderr.trim()
        )));
    }
    Ok(Some(parse_features(&String::from_utf8_lossy(
        &output.stdout,
    ))))
}

#[cfg(test)]
mod tests {
    use super::*;

    const SAMPLE: &str = r#"mlua v0.12.3
├── mlua feature "default"
│   └── hypertk-luaconf v0.0.1 (/src/crates/luaconf)
│       ├── hypertk-luaconf feature "default" (command-line)
│       └── hypertk-luaconf feature "eval"
│           └── hypertk-luaconf feature "default" (command-line)
├── mlua feature "lua55"
│   └── hypertk-luaconf v0.0.1 (/src/crates/luaconf) (*)
└── mlua feature "vendored"
    └── hypertk-luaconf v0.0.1 (/src/crates/luaconf) (*)
"#;

    #[test]
    fn the_features_of_mlua_are_parsed_from_the_inverted_tree() {
        let features = parse_features(SAMPLE);
        let expected: BTreeSet<String> = ["default", "lua55", "vendored"]
            .iter()
            .map(|f| (*f).to_owned())
            .collect();
        assert_eq!(features, expected);
        assert!(forbidden(&features).is_empty());
    }

    #[test]
    fn send_and_async_are_found() {
        let tree = format!(
            "{SAMPLE}├── mlua feature \"send\"\n│   └── other v1.0.0\n└── mlua feature \"async\"\n    └── other v1.0.0 (*)\n"
        );
        let features = parse_features(&tree);
        assert_eq!(
            forbidden(&features),
            vec!["send".to_owned(), "async".to_owned()]
        );
    }

    #[test]
    fn dependents_features_are_not_mlua_features() {
        let features = parse_features(
            "mlua v0.12.3\n└── mlua feature \"lua55\"\n    └── app feature \"send\"\n",
        );
        assert_eq!(features.len(), 1);
        assert!(forbidden(&features).is_empty());
    }
}
