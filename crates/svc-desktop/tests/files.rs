//! HyperTK, no upstream counterpart: atomic writes, reads, file watches and
//! program lookup.

mod common;

use std::cell::RefCell;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use common::{dispatch_for, dispatch_until, scratch, watchdog, write};
use hypertk_core::EventLoop;
use hypertk_svc_desktop::files::find_program_in;
use hypertk_svc_desktop::{FileEvent, read_file, read_to_string, watch_file, write_atomic};

fn mode(path: &Path) -> u32 {
    fs::metadata(path).unwrap().permissions().mode() & 0o7777
}

fn entries(dir: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    names
}

fn is_root() -> bool {
    rustix::process::geteuid().is_root()
}

#[test]
fn write_atomic_creates_and_replaces() {
    let dir = scratch("files-write");
    let path = dir.join("settings.json");
    write_atomic(&path, b"first").unwrap();
    assert_eq!(read_file(&path).unwrap(), b"first");
    write_atomic(&path, b"second, longer than the first").unwrap();
    assert_eq!(
        read_to_string(&path).unwrap(),
        "second, longer than the first"
    );
    write_atomic(&path, b"").unwrap();
    assert_eq!(read_file(&path).unwrap(), b"");
    // No temporary file is left.
    assert_eq!(entries(&dir), ["settings.json"]);
    // A large file.
    let big: Vec<u8> = (0..3_000_000u32).map(|n| (n % 253) as u8).collect();
    write_atomic(&path, &big).unwrap();
    assert_eq!(read_file(&path).unwrap(), big);
}

#[test]
fn write_atomic_keeps_the_mode() {
    let dir = scratch("files-mode");
    let path = dir.join("secret");
    write_atomic(&path, b"one").unwrap();
    // A new file: 0644 (before the umask).
    assert_eq!(mode(&path) & 0o600, 0o600);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600)).unwrap();
    write_atomic(&path, b"two").unwrap();
    assert_eq!(mode(&path), 0o600);
    fs::set_permissions(&path, fs::Permissions::from_mode(0o751)).unwrap();
    write_atomic(&path, b"three").unwrap();
    assert_eq!(mode(&path), 0o751);
    assert_eq!(read_to_string(&path).unwrap(), "three");
}

#[test]
fn write_atomic_without_a_parent_directory_fails_cleanly() {
    let dir = scratch("files-noparent");
    let error = write_atomic(&dir.join("missing/file"), b"x").unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
    assert!(entries(&dir).is_empty());
    let error = write_atomic(Path::new("/"), b"x").unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput);
}

#[test]
fn a_failed_write_leaves_the_old_content_and_no_temporary_file() {
    let dir = scratch("files-failure");
    // The rename fails: the target is a directory (the temporary file was
    // written and has to be removed again).
    let target = dir.join("target");
    fs::create_dir(&target).unwrap();
    write(&target.join("inside"), "kept");
    assert!(write_atomic(&target, b"data").is_err());
    assert_eq!(entries(&dir), ["target"]);
    assert_eq!(read_to_string(&target.join("inside")).unwrap(), "kept");

    // The temporary file cannot be created: a read-only directory.
    if is_root() {
        eprintln!("skipped the read-only directory case: running as root");
        return;
    }
    let locked = dir.join("locked");
    fs::create_dir(&locked).unwrap();
    let file = locked.join("old");
    write(&file, "old content");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o555)).unwrap();
    let result = write_atomic(&file, b"new content");
    fs::set_permissions(&locked, fs::Permissions::from_mode(0o755)).unwrap();
    assert_eq!(
        result.unwrap_err().kind(),
        std::io::ErrorKind::PermissionDenied
    );
    assert_eq!(read_to_string(&file).unwrap(), "old content");
    assert_eq!(entries(&locked), ["old"]);
}

#[test]
fn readers_report_errors() {
    let dir = scratch("files-read");
    assert_eq!(
        read_file(&dir.join("absent")).unwrap_err().kind(),
        std::io::ErrorKind::NotFound
    );
    let latin1 = dir.join("latin1");
    fs::write(&latin1, b"caf\xe9").unwrap();
    assert_eq!(read_file(&latin1).unwrap(), b"caf\xe9");
    assert_eq!(
        read_to_string(&latin1).unwrap_err().kind(),
        std::io::ErrorKind::InvalidData
    );
}

// find_program

fn executable(path: &Path) {
    write(path, "#!/bin/sh\n");
    fs::set_permissions(path, fs::Permissions::from_mode(0o755)).unwrap();
}

#[test]
fn programs_are_found_in_the_path() {
    let dir = scratch("files-program");
    let (first, second) = (dir.join("first"), dir.join("second"));
    executable(&first.join("tool"));
    executable(&second.join("tool"));
    executable(&second.join("only-second"));
    write(&first.join("plain"), "text");
    fs::set_permissions(first.join("plain"), fs::Permissions::from_mode(0o644)).unwrap();
    fs::create_dir(first.join("folder")).unwrap();
    let path = std::env::join_paths([&first, &second]).unwrap();
    let find = |name: &str| find_program_in(name, Some(&path));
    assert_eq!(find("tool"), Some(first.join("tool")));
    assert_eq!(find("only-second"), Some(second.join("only-second")));
    // A file without the execute bit and a directory are no programs.
    assert_eq!(find("plain"), None);
    assert_eq!(find("folder"), None);
    assert_eq!(find("absent"), None);
    assert_eq!(find(""), None);
    // No `PATH`: nothing is found, unless the name has a slash.
    assert_eq!(find_program_in("tool", None), None);
    // A name with a slash is not searched for.
    let explicit = second.join("tool");
    assert_eq!(
        find_program_in(explicit.to_str().unwrap(), None),
        Some(explicit.clone())
    );
    assert_eq!(
        find_program_in(first.join("plain").to_str().unwrap(), Some(&path)),
        None
    );
    assert_eq!(find_program_in("first/tool", Some(&path)), None);
    // A link to a program counts.
    std::os::unix::fs::symlink(&explicit, first.join("linked")).unwrap();
    assert_eq!(find("linked"), Some(first.join("linked")));
    // The system's shell, through the system's own search path.
    assert!(find_program_in("sh", Some(common::TEST_PATH.as_ref())).is_some());
}

#[test]
fn an_empty_path_entry_means_the_current_directory() {
    // The working directory of the tests is the crate's: `Cargo.toml` is in
    // it, but a file without the execute bit is no program.
    let path = std::env::join_paths([PathBuf::new(), PathBuf::from("/usr/bin")]).unwrap();
    assert!(Path::new("Cargo.toml").exists());
    assert_eq!(find_program_in("Cargo.toml", Some(&path)), None);
}

// watch_file

type Events = Rc<RefCell<Vec<FileEvent>>>;

fn watch(event_loop: &EventLoop, path: &Path) -> (hypertk_svc_desktop::FileWatch, Events) {
    let events: Events = Rc::default();
    let sink = Rc::clone(&events);
    let watch = watch_file(event_loop, path, move |event| sink.borrow_mut().push(event)).unwrap();
    (watch, events)
}

const LIMIT: Duration = Duration::from_secs(10);

fn wait_for(event_loop: &EventLoop, events: &Events, count: usize) {
    dispatch_until(event_loop, LIMIT, || events.borrow().len() >= count);
}

#[test]
fn a_watch_sees_creation_changes_replacement_and_removal() {
    let dir = scratch("files-watch");
    let path = dir.join("config");
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    // The file does not exist yet: the watch is on its directory.
    let (_watch, events) = watch(&event_loop, &path);

    fs::write(&path, b"one").unwrap();
    // Created, then the closed write is a change.
    wait_for(&event_loop, &events, 2);
    assert_eq!(*events.borrow(), [FileEvent::Created, FileEvent::Changed]);
    events.borrow_mut().clear();

    // A write in place.
    fs::write(&path, b"two").unwrap();
    wait_for(&event_loop, &events, 1);
    assert_eq!(events.borrow()[0], FileEvent::Changed);
    dispatch_for(&event_loop, Duration::from_millis(100));
    assert!(
        events
            .borrow()
            .iter()
            .all(|event| *event == FileEvent::Changed)
    );
    events.borrow_mut().clear();

    // An atomic replacement: a rename onto an existing file is a change.
    write_atomic(&path, b"three").unwrap();
    dispatch_until(&event_loop, LIMIT, || {
        events.borrow().contains(&FileEvent::Changed)
    });
    assert!(!events.borrow().contains(&FileEvent::Created));
    assert!(!events.borrow().contains(&FileEvent::Removed));
    events.borrow_mut().clear();

    // Removal.
    fs::remove_file(&path).unwrap();
    wait_for(&event_loop, &events, 1);
    assert_eq!(*events.borrow(), [FileEvent::Removed]);
    events.borrow_mut().clear();

    // Renamed into place when it did not exist: created.
    let staging = dir.join("staging");
    fs::write(&staging, b"four").unwrap();
    dispatch_for(&event_loop, Duration::from_millis(100));
    events.borrow_mut().clear();
    fs::rename(&staging, &path).unwrap();
    wait_for(&event_loop, &events, 1);
    assert_eq!(*events.borrow(), [FileEvent::Created]);
    events.borrow_mut().clear();

    // Renamed away: removed.
    fs::rename(&path, dir.join("elsewhere")).unwrap();
    wait_for(&event_loop, &events, 1);
    assert_eq!(*events.borrow(), [FileEvent::Removed]);
}

#[test]
fn a_watch_ignores_other_files_and_ends_with_the_handle() {
    let dir = scratch("files-watch-filter");
    let path = dir.join("wanted");
    write(&path, "exists");
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let (watch, events) = watch(&event_loop, &path);
    write(&dir.join("other"), "noise");
    write(&dir.join("wanted2"), "noise");
    dispatch_for(&event_loop, Duration::from_millis(300));
    assert!(events.borrow().is_empty());
    // The file existed when the watch began: creating it again is a change.
    fs::remove_file(&path).unwrap();
    wait_for(&event_loop, &events, 1);
    events.borrow_mut().clear();
    drop(watch);
    write(&path, "again");
    dispatch_for(&event_loop, Duration::from_millis(300));
    assert!(events.borrow().is_empty());
}

#[test]
fn a_watch_needs_an_existing_directory() {
    let dir = scratch("files-watch-missing");
    let event_loop = EventLoop::new().unwrap();
    let result = watch_file(&event_loop, &dir.join("no/such/file"), |_| {});
    assert!(result.is_err());
    let result = watch_file(&event_loop, Path::new("/"), |_| {});
    assert_eq!(result.unwrap_err().kind(), std::io::ErrorKind::InvalidInput);
}
