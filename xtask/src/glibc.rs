//! HyperTK, no upstream counterpart: the glibc check (ARCHITECTURE.md
//! section 1): the workspace must build for `x86_64-unknown-linux-gnu` on
//! the musl host, all targets.

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The toolchain used when `$HYPERTK_GLIBC_TOOLCHAIN` is not set.
const DEFAULT_TOOLCHAIN: &str = "stable-x86_64-unknown-linux-musl";

/// The target the check builds for.
const TARGET: &str = "x86_64-unknown-linux-gnu";

/// The rustup toolchain the check runs with: `$HYPERTK_GLIBC_TOOLCHAIN`,
/// default `stable-x86_64-unknown-linux-musl`.
pub fn toolchain() -> String {
    toolchain_with(|name| std::env::var_os(name))
}

/// [`toolchain`] with an explicit environment lookup.
pub fn toolchain_with(lookup: impl Fn(&str) -> Option<OsString>) -> String {
    lookup("HYPERTK_GLIBC_TOOLCHAIN")
        .and_then(|toolchain| toolchain.into_string().ok())
        .filter(|toolchain| !toolchain.is_empty())
        .unwrap_or_else(|| DEFAULT_TOOLCHAIN.to_owned())
}

/// The command: rustup's cargo (`$HYPERTK_RUSTUP_CARGO`, else
/// `$CARGO_HOME/bin/cargo`, else `$HOME/.cargo/bin/cargo`) with
/// `+<toolchain> check --offline --workspace --all-targets --target
/// x86_64-unknown-linux-gnu --target-dir <workspace>/target/check-glibc`.
/// The environment is passed through unchanged (linker workarounds of the
/// machine stay in the caller's environment, never in the repository), with
/// one addition: when a `rustc` proxy lies next to rustup's `cargo`,
/// `RUSTC` names it, so that the toolchain wins even when the caller's
/// `PATH` starts with another Rust installation (the build of the workspace
/// itself uses the system toolchain).
pub fn command(workspace_root: &Path) -> io::Result<Command> {
    command_with(workspace_root, |name| std::env::var_os(name))
}

/// [`command`] with an explicit environment lookup (used to find the
/// toolchain and cargo; the child itself inherits the real environment).
pub fn command_with(
    workspace_root: &Path,
    lookup: impl Fn(&str) -> Option<OsString>,
) -> io::Result<Command> {
    let cargo = rustup_cargo(&lookup)?;
    let rustc = cargo.with_file_name("rustc");
    let mut command = Command::new(&cargo);
    if rustc.is_file() {
        command.env("RUSTC", rustc);
    }
    command
        .arg(format!("+{}", toolchain_with(&lookup)))
        .args([
            "check",
            "--offline",
            "--workspace",
            "--all-targets",
            "--target",
            TARGET,
        ])
        .arg("--target-dir")
        .arg(workspace_root.join("target").join("check-glibc"))
        .current_dir(workspace_root);
    Ok(command)
}

/// Rustup's `cargo` proxy: the system's `cargo` does not know `+toolchain`.
fn rustup_cargo(lookup: &impl Fn(&str) -> Option<OsString>) -> io::Result<PathBuf> {
    let non_empty = |name: &str| lookup(name).filter(|value| !value.is_empty());
    if let Some(cargo) = non_empty("HYPERTK_RUSTUP_CARGO") {
        return Ok(PathBuf::from(cargo));
    }
    if let Some(home) = non_empty("CARGO_HOME") {
        return Ok(PathBuf::from(home).join("bin").join("cargo"));
    }
    if let Some(home) = non_empty("HOME") {
        return Ok(PathBuf::from(home).join(".cargo").join("bin").join("cargo"));
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        "cannot find rustup's cargo: set HYPERTK_RUSTUP_CARGO, CARGO_HOME or HOME",
    ))
}

/// Runs the check; `Ok(true)` when it passed.
pub fn run(workspace_root: &Path) -> io::Result<bool> {
    Ok(command(workspace_root)?.status()?.success())
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;
    use std::ffi::OsStr;

    use super::*;

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let map: HashMap<String, OsString> = pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), OsString::from(*value)))
            .collect();
        move |key| map.get(key).cloned()
    }

    fn args(command: &Command) -> Vec<&OsStr> {
        command.get_args().collect()
    }

    #[test]
    fn the_default_toolchain_is_the_musl_host() {
        assert_eq!(
            toolchain_with(lookup(&[])),
            "stable-x86_64-unknown-linux-musl"
        );
        assert_eq!(
            toolchain_with(lookup(&[("HYPERTK_GLIBC_TOOLCHAIN", "")])),
            DEFAULT_TOOLCHAIN
        );
        assert_eq!(
            toolchain_with(lookup(&[("HYPERTK_GLIBC_TOOLCHAIN", "nightly")])),
            "nightly"
        );
    }

    #[test]
    fn the_command_checks_the_whole_workspace_for_glibc() {
        let root = Path::new("/work/space");
        let command = command_with(
            root,
            lookup(&[("HYPERTK_RUSTUP_CARGO", "/opt/rustup/cargo")]),
        )
        .unwrap();
        assert_eq!(command.get_program(), "/opt/rustup/cargo");
        assert_eq!(
            args(&command),
            [
                "+stable-x86_64-unknown-linux-musl",
                "check",
                "--offline",
                "--workspace",
                "--all-targets",
                "--target",
                "x86_64-unknown-linux-gnu",
                "--target-dir",
                "/work/space/target/check-glibc",
            ]
        );
        assert_eq!(command.get_current_dir(), Some(root));
        // The environment is inherited, not rewritten.
        assert_eq!(command.get_envs().count(), 0);
    }

    #[test]
    fn cargo_is_found_through_cargo_home_then_home() {
        let root = Path::new("/w");
        let from_cargo_home =
            command_with(root, lookup(&[("CARGO_HOME", "/c"), ("HOME", "/h")])).unwrap();
        assert_eq!(from_cargo_home.get_program(), "/c/bin/cargo");
        let from_home = command_with(root, lookup(&[("HOME", "/h")])).unwrap();
        assert_eq!(from_home.get_program(), "/h/.cargo/bin/cargo");
        let explicit = command_with(
            root,
            lookup(&[("HYPERTK_RUSTUP_CARGO", "/x/cargo"), ("CARGO_HOME", "/c")]),
        )
        .unwrap();
        assert_eq!(explicit.get_program(), "/x/cargo");
    }

    #[test]
    fn without_any_hint_cargo_is_not_found() {
        let error = command_with(Path::new("/w"), lookup(&[])).unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::NotFound);
    }

    #[test]
    fn the_toolchain_can_be_chosen() {
        let command = command_with(
            Path::new("/w"),
            lookup(&[("HOME", "/h"), ("HYPERTK_GLIBC_TOOLCHAIN", "1.99.1")]),
        )
        .unwrap();
        assert_eq!(args(&command)[0], "+1.99.1");
    }
}
