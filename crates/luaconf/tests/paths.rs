//! The path matrix of spec 1.1 and 1.6. HyperTK, no upstream counterpart.

mod common;

use std::path::{Path, PathBuf};

use common::vars;
use hypertk_luaconf::paths::{Locations, PathError, Program, SessionMode};

fn datadir_defaults() -> PathBuf {
    Path::new(option_env!("HYPERDE_DATADIR").unwrap_or("/usr/share")).join("HyperDE/defaults")
}

fn resolve(pairs: &[(&str, &str)]) -> Result<Locations, PathError> {
    Locations::from_vars(&vars(pairs))
}

#[test]
fn only_home_gives_the_fallbacks() {
    let loc = resolve(&[("HOME", "/test-home")]).unwrap();
    assert_eq!(loc.config_dir, Path::new("/test-home/.config/HyperDE"));
    assert!(!loc.config_dir_overridden);
    assert_eq!(loc.state_dir, Path::new("/test-home/.local/state/HyperDE"));
    assert_eq!(loc.defaults_dir, datadir_defaults());
    assert_eq!(loc.runtime_dir, None);
    assert_eq!(loc.mode, SessionMode::Standalone);
    assert!(!loc.safe_mode);
    assert_eq!(
        loc.lock_path(),
        Path::new("/test-home/.config/HyperDE/.settings.lock")
    );
}

#[test]
fn empty_xdg_variables_are_ignored() {
    let loc = resolve(&[
        ("HOME", "/test-home"),
        ("XDG_CONFIG_HOME", ""),
        ("XDG_STATE_HOME", ""),
        ("XDG_RUNTIME_DIR", ""),
    ])
    .unwrap();
    assert_eq!(loc.config_dir, Path::new("/test-home/.config/HyperDE"));
    assert_eq!(loc.state_dir, Path::new("/test-home/.local/state/HyperDE"));
    assert_eq!(loc.runtime_dir, None);
}

#[test]
fn relative_xdg_variables_are_ignored() {
    let loc = resolve(&[
        ("HOME", "/test-home"),
        ("XDG_CONFIG_HOME", "config"),
        ("XDG_STATE_HOME", "./state"),
        ("XDG_RUNTIME_DIR", "run"),
    ])
    .unwrap();
    assert_eq!(loc.config_dir, Path::new("/test-home/.config/HyperDE"));
    assert_eq!(loc.state_dir, Path::new("/test-home/.local/state/HyperDE"));
    assert_eq!(loc.runtime_dir, None);
}

#[test]
fn absolute_xdg_variables_are_used() {
    let loc = resolve(&[
        ("HOME", "/test-home"),
        ("XDG_CONFIG_HOME", "/xdg/config"),
        ("XDG_STATE_HOME", "/xdg/state"),
        ("XDG_RUNTIME_DIR", "/run/user/1000"),
    ])
    .unwrap();
    assert_eq!(loc.config_dir, Path::new("/xdg/config/HyperDE"));
    assert_eq!(loc.state_dir, Path::new("/xdg/state/HyperDE"));
    assert_eq!(
        loc.runtime_dir.as_deref(),
        Some(Path::new("/run/user/1000/HyperDE"))
    );
    assert_eq!(
        loc.lock_path(),
        Path::new("/run/user/1000/HyperDE/settings.lock")
    );
}

#[test]
fn hyperde_overrides_win() {
    let loc = resolve(&[
        ("HOME", "/test-home"),
        ("XDG_CONFIG_HOME", "/xdg/config"),
        ("XDG_STATE_HOME", "/xdg/state"),
        ("HYPERDE_CONFIG_DIR", "/rig/cfg"),
        ("HYPERDE_STATE_DIR", "/rig/state"),
        ("HYPERDE_DEFAULTS_DIR", "/rig/defaults"),
    ])
    .unwrap();
    assert_eq!(loc.config_dir, Path::new("/rig/cfg"));
    assert!(loc.config_dir_overridden);
    assert_eq!(loc.state_dir, Path::new("/rig/state"));
    assert_eq!(loc.defaults_dir, Path::new("/rig/defaults"));
    assert_eq!(loc.lock_path(), Path::new("/rig/cfg/.settings.lock"));
}

#[test]
fn overrides_do_not_need_home() {
    let loc = resolve(&[
        ("HYPERDE_CONFIG_DIR", "/rig/cfg"),
        ("HYPERDE_STATE_DIR", "/rig/state"),
    ])
    .unwrap();
    assert_eq!(loc.config_dir, Path::new("/rig/cfg"));
    assert_eq!(loc.state_dir, Path::new("/rig/state"));
}

#[test]
fn missing_home_is_an_error() {
    assert!(matches!(resolve(&[]), Err(PathError::NoHome)));
    assert!(matches!(resolve(&[("HOME", "")]), Err(PathError::NoHome)));
    // The state directory still falls back to HOME.
    assert!(matches!(
        resolve(&[("HYPERDE_CONFIG_DIR", "/rig/cfg")]),
        Err(PathError::NoHome)
    ));
    // XDG variables cover both directories.
    let loc = resolve(&[("XDG_CONFIG_HOME", "/x/c"), ("XDG_STATE_HOME", "/x/s")]).unwrap();
    assert_eq!(loc.config_dir, Path::new("/x/c/HyperDE"));
}

#[test]
fn relative_overrides_are_errors() {
    for var in [
        "HYPERDE_CONFIG_DIR",
        "HYPERDE_STATE_DIR",
        "HYPERDE_DEFAULTS_DIR",
    ] {
        for value in ["relative/dir", ""] {
            match resolve(&[("HOME", "/test-home"), (var, value)]) {
                Err(PathError::NotAbsolute {
                    var: name,
                    value: got,
                }) => {
                    assert_eq!(name, var);
                    assert_eq!(got, value);
                }
                other => panic!("{var}={value:?}: {other:?}"),
            }
        }
    }
    let message = resolve(&[("HYPERDE_CONFIG_DIR", "cfg")])
        .unwrap_err()
        .to_string();
    assert!(message.contains("HYPERDE_CONFIG_DIR"), "{message}");
}

#[test]
fn relative_home_is_an_error() {
    assert!(matches!(
        resolve(&[("HOME", "home")]),
        Err(PathError::NotAbsolute { var: "HOME", .. })
    ));
}

#[test]
fn session_mode_and_safe_mode() {
    let mode = |value: &str| {
        resolve(&[("HOME", "/h"), ("HYPERDE_MODE", value)])
            .unwrap()
            .mode
    };
    assert_eq!(mode("hyperde"), SessionMode::HyperDe);
    assert_eq!(mode("standalone"), SessionMode::Standalone);
    assert_eq!(mode("HyperDE"), SessionMode::Standalone);
    assert_eq!(mode(""), SessionMode::Standalone);

    let safe = |value: &str| {
        resolve(&[("HOME", "/h"), ("HYPERDE_SAFE_MODE", value)])
            .unwrap()
            .safe_mode
    };
    assert!(safe("1"));
    assert!(!safe("0"));
    assert!(!safe("yes"));

    let loc = resolve(&[("HOME", "/h")]).unwrap();
    assert!(loc.clone().with_safe_mode(true).safe_mode);
    assert!(!loc.with_safe_mode(false).safe_mode);
    let loc = resolve(&[("HOME", "/h"), ("HYPERDE_SAFE_MODE", "1")]).unwrap();
    assert!(
        loc.with_safe_mode(false).safe_mode,
        "the flag only turns safe mode on"
    );
}

#[test]
fn file_locations() {
    let loc = resolve(&[("HYPERDE_CONFIG_DIR", "/c"), ("HYPERDE_STATE_DIR", "/s")]).unwrap();
    assert_eq!(loc.main_file(Program::HyperWm), Path::new("/c/hyperwm.lua"));
    assert_eq!(
        loc.main_file(Program::HyperShell),
        Path::new("/c/hyper-shell.lua")
    );
    assert_eq!(loc.main_file(Program::HyperDe), Path::new("/c/hyperde.lua"));
    assert_eq!(
        loc.state_file("hyper-shell-state"),
        Path::new("/s/hyper-shell-state.lua")
    );
    assert_eq!(loc.migration_dir(), Path::new("/s/migration"));
    assert_eq!(
        loc.migration_marker("hyper-shell"),
        Path::new("/s/migration/hyper-shell.done")
    );
}

#[test]
fn program_names() {
    assert_eq!(Program::HyperWm.file_name(), "hyperwm.lua");
    assert_eq!(Program::HyperShell.module_dir_name(), "hyper-shell.lua.d");
    assert_eq!(Program::HyperDe.module_dir_name(), "hyperde.lua.d");
    assert_eq!(Program::HyperWm.api_global(), "hyperwm");
    assert_eq!(Program::HyperShell.api_global(), "hypershell");
    assert_eq!(Program::HyperDe.api_global(), "hyperde");
}
