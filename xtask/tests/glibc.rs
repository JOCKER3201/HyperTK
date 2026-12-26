//! HyperTK, no upstream counterpart: the glibc check's command on files.

use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};

use hypertk_xtask::glibc::command_with;

fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("glibc-{name}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

fn lookup(cargo: &Path) -> impl Fn(&str) -> Option<std::ffi::OsString> {
    let cargo = cargo.as_os_str().to_owned();
    move |name| (name == "HYPERTK_RUSTUP_CARGO").then(|| cargo.clone())
}

#[test]
fn the_rustc_proxy_next_to_cargo_is_used() {
    let bin = scratch("proxy");
    let cargo = bin.join("cargo");
    fs::write(&cargo, b"").unwrap();
    fs::write(bin.join("rustc"), b"").unwrap();
    let command = command_with(Path::new("/w"), lookup(&cargo)).unwrap();
    let envs: Vec<_> = command.get_envs().collect();
    assert_eq!(
        envs,
        [(OsStr::new("RUSTC"), Some(bin.join("rustc").as_os_str()))]
    );
}

#[test]
fn without_a_proxy_the_environment_is_untouched() {
    let bin = scratch("no-proxy");
    let cargo = bin.join("cargo");
    fs::write(&cargo, b"").unwrap();
    let command = command_with(Path::new("/w"), lookup(&cargo)).unwrap();
    assert_eq!(command.get_envs().count(), 0);
}
