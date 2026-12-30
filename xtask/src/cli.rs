//! HyperTK, no upstream counterpart: the command line of `cargo xtask`.

use std::path::Path;
use std::process::ExitCode;

use crate::{glibc, license, lua_features, rig};

const USAGE: &str = "\
cargo xtask <task>

Tasks:
  license-check       fail on a dependency whose license is outside the allowlist
                      (docs/ARCHITECTURE.md, section 1) or that is a Smithay crate
  check-glibc         check the whole workspace for x86_64-unknown-linux-gnu with
                      rustup's musl toolchain (HYPERTK_GLIBC_TOOLCHAIN,
                      HYPERTK_RUSTUP_CARGO choose another)
  check-lua-features  fail when mlua is built with the `send` or `async` feature
                      (cargo tree -e features -i mlua over the workspace)
  rig start           start the nested test compositor and print the client
                      environment as KEY=value lines
  rig run -- <cmd>    run a command inside the test compositor's environment
  help                this text
  version             print the version
";

/// Runs a task: `license-check`, `check-glibc`, `check-lua-features`,
/// `rig start`, `rig run -- <command...>`, `help`. `args` excludes the
/// program name; `workspace_root` is the workspace the task applies to.
pub fn run(args: &[String], workspace_root: &Path) -> ExitCode {
    match args.first().map(String::as_str) {
        Some("license-check") => license_check(workspace_root),
        Some("check-glibc") => check_glibc(workspace_root),
        Some("check-lua-features") => check_lua_features(workspace_root),
        Some("rig") => rig::run_cli(&args[1..], workspace_root),
        Some("help" | "--help" | "-h") => {
            print!("{USAGE}");
            ExitCode::SUCCESS
        }
        Some("version" | "--version" | "-V") => {
            println!("hypertk-xtask {}", crate::VERSION);
            ExitCode::SUCCESS
        }
        Some(other) => {
            eprintln!("xtask: unknown task `{other}`\n\n{USAGE}");
            ExitCode::from(2)
        }
        None => {
            eprint!("{USAGE}");
            ExitCode::from(2)
        }
    }
}

fn license_check(workspace_root: &Path) -> ExitCode {
    match license::check_workspace(workspace_root) {
        Ok(violations) if violations.is_empty() => {
            println!("license-check: every dependency has an allowed license");
            ExitCode::SUCCESS
        }
        Ok(violations) => {
            for violation in &violations {
                eprintln!("{violation}");
            }
            eprintln!("license-check: {} violation(s)", violations.len());
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("license-check: {error}");
            ExitCode::FAILURE
        }
    }
}

fn check_glibc(workspace_root: &Path) -> ExitCode {
    match glibc::run(workspace_root) {
        Ok(true) => {
            println!("check-glibc: the workspace builds for x86_64-unknown-linux-gnu");
            ExitCode::SUCCESS
        }
        Ok(false) => {
            eprintln!("check-glibc: the check failed");
            ExitCode::FAILURE
        }
        Err(error) => {
            eprintln!("check-glibc: {error}");
            ExitCode::FAILURE
        }
    }
}

fn check_lua_features(workspace_root: &Path) -> ExitCode {
    match lua_features::mlua_features(workspace_root) {
        Ok(None) => {
            println!("check-lua-features: mlua is not in the dependency graph");
            ExitCode::SUCCESS
        }
        Ok(Some(features)) => {
            let forbidden = lua_features::forbidden(&features);
            if forbidden.is_empty() {
                let list: Vec<&str> = features.iter().map(String::as_str).collect();
                println!("check-lua-features: mlua features: {}", list.join(", "));
                ExitCode::SUCCESS
            } else {
                eprintln!(
                    "check-lua-features: mlua is built with the forbidden feature(s): {}",
                    forbidden.join(", ")
                );
                ExitCode::FAILURE
            }
        }
        Err(error) => {
            eprintln!("check-lua-features: {error}");
            ExitCode::FAILURE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn run_args(args: &[&str]) -> ExitCode {
        let args: Vec<String> = args.iter().map(|arg| (*arg).to_owned()).collect();
        run(&args, Path::new("/nonexistent"))
    }

    #[test]
    fn help_and_version_succeed() {
        assert_eq!(run_args(&["help"]), ExitCode::SUCCESS);
        assert_eq!(run_args(&["--version"]), ExitCode::SUCCESS);
    }

    #[test]
    fn unknown_tasks_and_no_task_fail_with_usage() {
        assert_eq!(run_args(&["frobnicate"]), ExitCode::from(2));
        assert_eq!(run_args(&[]), ExitCode::from(2));
    }

    #[test]
    fn the_usage_names_every_task() {
        for task in [
            "license-check",
            "check-glibc",
            "check-lua-features",
            "rig start",
            "rig run",
            "help",
        ] {
            assert!(USAGE.contains(task), "{task}");
        }
    }
}
