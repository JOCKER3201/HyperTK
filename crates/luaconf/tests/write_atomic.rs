//! The settings lock, reading for edit, atomic writes and exclusive
//! creation (spec 6.4, 9.2). HyperTK, no upstream counterpart.

mod common;

use std::fs::{self, DirBuilder, OpenOptions};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt, symlink};
use std::path::Path;
use std::time::Duration;

use common::{locations, set_mode, tmp_dir, vars, write_file};
use hypertk_luaconf::paths::Locations;
use hypertk_luaconf::write::{
    SettingsLock, WriteError, content_hash, create_exclusive, read_for_edit, write_atomic,
};

fn mode_of(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

/// The mode a new file gets with `mode` under this process's umask.
fn umasked_file_mode(dir: &Path, mode: u32) -> u32 {
    let probe = dir.join(".probe-file");
    let _ = fs::remove_file(&probe);
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&probe)
        .unwrap();
    let result = mode_of(&probe);
    fs::remove_file(&probe).unwrap();
    result
}

fn umasked_dir_mode(dir: &Path, mode: u32) -> u32 {
    let probe = dir.join(".probe-dir");
    let _ = fs::remove_dir(&probe);
    DirBuilder::new().mode(mode).create(&probe).unwrap();
    let result = mode_of(&probe);
    fs::remove_dir(&probe).unwrap();
    result
}

fn lock(loc: &Locations) -> SettingsLock {
    SettingsLock::acquire(loc, Duration::from_secs(2)).expect("the settings lock")
}

/// Names in `dir`, sorted.
fn names(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

#[test]
fn atomic_write_replaces_and_keeps_the_mode() {
    let root = tmp_dir("write-atomic");
    let loc = locations(&root, None, false);
    let file = root.join("cfg/hyper-shell.lua");
    write_file(&file, "old\n");
    set_mode(&file, 0o640);
    let inode = fs::metadata(&file).unwrap().ino();
    let uid = fs::metadata(&file).unwrap().uid();
    let gid = fs::metadata(&file).unwrap().gid();

    let lock = lock(&loc);
    let base = read_for_edit(&file).unwrap();
    assert!(base.exists);
    assert_eq!(base.bytes, b"old\n");
    assert_eq!(base.hash, content_hash(b"old\n"));
    let hash = write_atomic(&lock, &base, b"new\n").unwrap();
    assert_eq!(hash, content_hash(b"new\n"));

    assert_eq!(fs::read(&file).unwrap(), b"new\n");
    assert_eq!(mode_of(&file), 0o640);
    let meta = fs::metadata(&file).unwrap();
    assert_eq!((meta.uid(), meta.gid()), (uid, gid));
    // Replaced by a rename, not rewritten in place; no temporary is left.
    assert_ne!(meta.ino(), inode);
    assert_eq!(
        names(&root.join("cfg")),
        vec![".settings.lock", "hyper-shell.lua"]
    );
}

#[test]
fn new_file_and_parent_directory_modes() {
    let root = tmp_dir("write-new");
    let loc = locations(&root, None, false);
    let file = root.join("cfg/sub/hyperde.lua");

    let lock = lock(&loc);
    let base = read_for_edit(&file).unwrap();
    assert!(!base.exists);
    assert!(base.bytes.is_empty());
    write_atomic(&lock, &base, b"-- new\n").unwrap();

    assert_eq!(fs::read(&file).unwrap(), b"-- new\n");
    assert_eq!(mode_of(&file), umasked_file_mode(&root, 0o644));
    assert_eq!(
        mode_of(&root.join("cfg/sub")),
        umasked_dir_mode(&root, 0o755)
    );
}

#[test]
fn symlink_target_is_written_and_the_link_stays() {
    let root = tmp_dir("write-symlink");
    let loc = locations(&root, None, false);
    let real = root.join("dotfiles/hyperwm.lua");
    let link = root.join("cfg/hyperwm.lua");
    write_file(&real, "old\n");
    fs::create_dir_all(root.join("cfg")).unwrap();
    symlink("../dotfiles/hyperwm.lua", &link).unwrap();

    let lock = lock(&loc);
    let base = read_for_edit(&link).unwrap();
    assert_eq!(base.path, link);
    assert_eq!(base.target, real);
    write_atomic(&lock, &base, b"new\n").unwrap();

    assert!(
        fs::symlink_metadata(&link)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(fs::read(&real).unwrap(), b"new\n");
    assert_eq!(fs::read(&link).unwrap(), b"new\n");

    // A dangling link: the write creates the file it points to.
    let dangling = root.join("cfg/hyperde.lua");
    symlink(root.join("dotfiles/hyperde.lua"), &dangling).unwrap();
    let base = read_for_edit(&dangling).unwrap();
    assert!(!base.exists);
    assert_eq!(base.target, root.join("dotfiles/hyperde.lua"));
    write_atomic(&lock, &base, b"-- de\n").unwrap();
    assert!(
        fs::symlink_metadata(&dangling)
            .unwrap()
            .file_type()
            .is_symlink()
    );
    assert_eq!(
        fs::read(root.join("dotfiles/hyperde.lua")).unwrap(),
        b"-- de\n"
    );
}

#[test]
fn concurrent_change_is_a_conflict() {
    let root = tmp_dir("write-conflict");
    let loc = locations(&root, None, false);
    let file = root.join("cfg/hyperwm.lua");
    write_file(&file, "one\n");

    let lock = lock(&loc);
    let base = read_for_edit(&file).unwrap();
    fs::write(&file, "two (an editor)\n").unwrap();
    match write_atomic(&lock, &base, b"three\n") {
        Err(WriteError::Conflict { path }) => assert_eq!(path, file),
        other => panic!("expected a conflict, got {other:?}"),
    }
    assert_eq!(fs::read(&file).unwrap(), b"two (an editor)\n");

    // A file that appeared since the read is a conflict too, even empty.
    let new = root.join("cfg/hyperde.lua");
    let base = read_for_edit(&new).unwrap();
    fs::write(&new, "").unwrap();
    assert!(matches!(
        write_atomic(&lock, &base, b"x\n"),
        Err(WriteError::Conflict { .. })
    ));

    // And one that vanished.
    let base = read_for_edit(&file).unwrap();
    fs::remove_file(&file).unwrap();
    assert!(matches!(
        write_atomic(&lock, &base, b"x\n"),
        Err(WriteError::Conflict { .. })
    ));
    assert!(!file.exists());
}

#[test]
fn retargeted_symlink_is_a_conflict() {
    let root = tmp_dir("write-retarget");
    let loc = locations(&root, None, false);
    let (first, second) = (root.join("dotfiles/a.lua"), root.join("dotfiles/b.lua"));
    let link = root.join("cfg/hyperwm.lua");
    write_file(&first, "same\n");
    write_file(&second, "same\n");
    fs::create_dir_all(root.join("cfg")).unwrap();
    symlink(&first, &link).unwrap();

    let lock = lock(&loc);
    let base = read_for_edit(&link).unwrap();
    assert_eq!(base.target, first);
    // Pointed at another file with the same content: the edit was made for
    // the old target, which the program no longer reads.
    fs::remove_file(&link).unwrap();
    symlink(&second, &link).unwrap();
    assert!(matches!(
        write_atomic(&lock, &base, b"new\n"),
        Err(WriteError::Conflict { .. })
    ));
    assert_eq!(fs::read(&first).unwrap(), b"same\n");
    assert_eq!(fs::read(&second).unwrap(), b"same\n");
}

#[test]
fn read_only_file_is_not_writable() {
    let root = tmp_dir("write-readonly-file");
    let loc = locations(&root, None, false);
    let file = root.join("cfg/hyperwm.lua");
    write_file(&file, "old\n");
    set_mode(&file, 0o444);
    let lock = lock(&loc);
    let base = read_for_edit(&file).unwrap();
    let result = write_atomic(&lock, &base, b"new\n");
    // Root may write anyway; everyone else gets NotWritable, although the
    // directory would allow the rename.
    if rustix::process::geteuid().is_root() {
        return;
    }
    assert!(
        matches!(result, Err(WriteError::NotWritable { .. })),
        "{result:?}"
    );
    assert_eq!(fs::read(&file).unwrap(), b"old\n");
    assert_eq!(mode_of(&file), 0o444);
}

#[test]
fn unwritable_directory_is_not_writable() {
    let root = tmp_dir("write-readonly");
    let loc = locations(&root, None, false);
    let file = root.join("cfg/locked/hyperwm.lua");
    write_file(&file, "old\n");
    set_mode(&root.join("cfg/locked"), 0o555);
    let lock = lock(&loc);
    let base = read_for_edit(&file).unwrap();
    let result = write_atomic(&lock, &base, b"new\n");
    set_mode(&root.join("cfg/locked"), 0o755);
    // Root may write anyway; everyone else gets NotWritable.
    if rustix::process::geteuid().is_root() {
        return;
    }
    assert!(
        matches!(result, Err(WriteError::NotWritable { .. })),
        "{result:?}"
    );
    assert_eq!(fs::read(&file).unwrap(), b"old\n");
}

#[test]
fn lock_falls_back_to_the_config_directory() {
    let root = tmp_dir("write-lock-fallback");
    let cfg = root.join("cfg");
    let state = root.join("state");
    let defaults = root.join("defaults");
    let loc = Locations::from_vars(&vars(&[
        ("HYPERDE_CONFIG_DIR", cfg.to_str().unwrap()),
        ("HYPERDE_STATE_DIR", state.to_str().unwrap()),
        ("HYPERDE_DEFAULTS_DIR", defaults.to_str().unwrap()),
    ]))
    .unwrap();
    assert!(loc.runtime_dir.is_none());
    assert_eq!(loc.lock_path(), cfg.join(".settings.lock"));

    // $CFG does not exist yet: the lock creates it.
    let first = lock(&loc);
    assert!(cfg.join(".settings.lock").is_file());

    // flock conflicts between open files, even in one process.
    match SettingsLock::acquire(&loc, Duration::from_millis(60)) {
        Err(WriteError::LockTimeout { path }) => assert_eq!(path, cfg.join(".settings.lock")),
        other => panic!("expected a timeout, got {other:?}"),
    }
    drop(first);
    let _again = SettingsLock::acquire(&loc, Duration::from_millis(500)).unwrap();
}

#[test]
fn lock_in_the_runtime_directory() {
    let root = tmp_dir("write-lock-runtime");
    let run = root.join("run");
    fs::create_dir(&run).unwrap();
    set_mode(&run, 0o700);
    let cfg = root.join("cfg");
    let loc = Locations::from_vars(&vars(&[
        ("HYPERDE_CONFIG_DIR", cfg.to_str().unwrap()),
        ("HYPERDE_STATE_DIR", root.join("state").to_str().unwrap()),
        (
            "HYPERDE_DEFAULTS_DIR",
            root.join("defaults").to_str().unwrap(),
        ),
        ("XDG_RUNTIME_DIR", run.to_str().unwrap()),
    ]))
    .unwrap();

    let first = lock(&loc);
    assert!(run.join("HyperDE/settings.lock").is_file());
    assert_eq!(mode_of(&run.join("HyperDE")), 0o700);
    assert!(!cfg.exists());

    // A waiter gets the lock once it is released.
    let loc2 = loc.clone();
    let waiter = std::thread::spawn(move || {
        SettingsLock::acquire(&loc2, Duration::from_secs(3)).map(|_| ())
    });
    std::thread::sleep(Duration::from_millis(50));
    drop(first);
    waiter.join().unwrap().expect("the lock after release");
}

#[test]
fn create_exclusive_never_replaces() {
    let root = tmp_dir("write-exclusive");
    let file = root.join("cfg/hyperwm.lua");
    assert!(create_exclusive(&file, b"-- skeleton\n").unwrap());
    assert_eq!(fs::read(&file).unwrap(), b"-- skeleton\n");
    assert_eq!(mode_of(&file), umasked_file_mode(&root, 0o644));
    assert!(!create_exclusive(&file, b"-- other\n").unwrap());
    assert_eq!(fs::read(&file).unwrap(), b"-- skeleton\n");

    // A dangling symlink counts as existing (O_EXCL does not follow it).
    let link = root.join("cfg/hyperde.lua");
    symlink(root.join("nowhere.lua"), &link).unwrap();
    assert!(!create_exclusive(&link, b"x").unwrap());
    assert!(!root.join("nowhere.lua").exists());
}

#[test]
fn lock_and_snapshot_are_send() {
    fn send<T: Send>() {}
    send::<SettingsLock>();
    send::<hypertk_luaconf::write::FileSnapshot>();
    send::<WriteError>();
}

#[test]
fn errors_display_the_path() {
    let error = WriteError::Conflict {
        path: "/cfg/hyperwm.lua".into(),
    };
    assert_eq!(
        error.to_string(),
        "/cfg/hyperwm.lua changed on disk; the change was not saved"
    );
    let error = WriteError::Io {
        path: "/cfg".into(),
        source: std::io::Error::from(std::io::ErrorKind::NotFound),
    };
    assert!(std::error::Error::source(&error).is_some());
}
