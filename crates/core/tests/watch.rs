//! HyperTK, no upstream counterpart: inotify watches through the loop.

mod common;

use std::cell::RefCell;
use std::fs;
use std::io::Write;
use std::os::unix::fs::PermissionsExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::Duration;

use common::{dispatch_until, watchdog};
use hypertk_core::{EventLoop, WatchEvent, WatchMask};

/// A fresh directory under cargo's per-target temporary directory.
fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(format!("watch-{name}"));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

type Events = Rc<RefCell<Vec<WatchEvent>>>;

fn collect() -> (Events, impl FnMut(&WatchEvent) + 'static) {
    let events: Events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    (events, move |event: &WatchEvent| {
        sink.borrow_mut().push(event.clone())
    })
}

#[test]
fn a_modified_file_is_reported() {
    let dir = scratch("modify");
    let file = dir.join("settings");
    fs::write(&file, b"one").unwrap();
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let (events, callback) = collect();
    let registration = event_loop
        .watch_path(&file, WatchMask::MODIFY | WatchMask::CLOSE_WRITE, callback)
        .unwrap();
    assert!(registration.is_active());
    fs::OpenOptions::new()
        .append(true)
        .open(&file)
        .unwrap()
        .write_all(b"two")
        .unwrap();
    dispatch_until(&event_loop, || {
        events
            .borrow()
            .iter()
            .any(|event| event.mask.contains(WatchMask::CLOSE_WRITE))
    });
    let events = events.borrow();
    assert!(events.iter().all(|event| event.path == file));
    assert!(events.iter().all(|event| event.name.is_none()));
    assert!(
        events
            .iter()
            .any(|event| event.mask.contains(WatchMask::MODIFY))
    );
}

#[test]
fn entries_of_a_watched_directory_carry_their_names() {
    let dir = scratch("create");
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let (events, callback) = collect();
    let _registration = event_loop
        .watch_path(&dir, WatchMask::CREATE | WatchMask::DELETE, callback)
        .unwrap();
    fs::write(dir.join("new.txt"), b"x").unwrap();
    fs::remove_file(dir.join("new.txt")).unwrap();
    dispatch_until(&event_loop, || events.borrow().len() >= 2);
    let events = events.borrow();
    assert_eq!(events[0].path, dir);
    assert!(events[0].mask.contains(WatchMask::CREATE));
    assert_eq!(events[0].name.as_deref(), Some("new.txt".as_ref()));
    assert!(events[1].mask.contains(WatchMask::DELETE));
    assert_eq!(events[1].name.as_deref(), Some("new.txt".as_ref()));
}

#[test]
fn a_rename_pairs_its_halves_by_cookie() {
    let dir = scratch("rename");
    fs::write(dir.join("a"), b"x").unwrap();
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let (events, callback) = collect();
    let _registration = event_loop
        .watch_path(&dir, WatchMask::MOVED_FROM | WatchMask::MOVED_TO, callback)
        .unwrap();
    fs::rename(dir.join("a"), dir.join("b")).unwrap();
    dispatch_until(&event_loop, || events.borrow().len() >= 2);
    let events = events.borrow();
    assert!(events[0].mask.contains(WatchMask::MOVED_FROM));
    assert_eq!(events[0].name.as_deref(), Some("a".as_ref()));
    assert!(events[1].mask.contains(WatchMask::MOVED_TO));
    assert_eq!(events[1].name.as_deref(), Some("b".as_ref()));
    assert_ne!(events[0].cookie, 0);
    assert_eq!(events[0].cookie, events[1].cookie);
}

#[test]
fn the_content_mask_sees_a_replaced_file() {
    let dir = scratch("content");
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let (events, callback) = collect();
    let _registration = event_loop
        .watch_path(&dir, WatchMask::CONTENT, callback)
        .unwrap();
    // The atomic write pattern: a temporary file renamed over the target.
    fs::write(dir.join("config.tmp"), b"new").unwrap();
    fs::rename(dir.join("config.tmp"), dir.join("config")).unwrap();
    dispatch_until(&event_loop, || {
        events
            .borrow()
            .iter()
            .any(|event| event.name.as_deref() == Some("config".as_ref()))
    });
    let events = events.borrow();
    let replaced = events
        .iter()
        .find(|event| event.name.as_deref() == Some("config".as_ref()))
        .unwrap();
    assert!(replaced.mask.contains(WatchMask::MOVED_TO));
}

#[test]
fn watchers_of_one_path_only_get_their_own_events() {
    let dir = scratch("shared");
    let file = dir.join("file");
    fs::write(&file, b"x").unwrap();
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let (modified, modify_callback) = collect();
    let (attributes, attribute_callback) = collect();
    let modify_registration = event_loop
        .watch_path(&file, WatchMask::MODIFY, modify_callback)
        .unwrap();
    let _attribute_registration = event_loop
        .watch_path(&file, WatchMask::ATTRIB, attribute_callback)
        .unwrap();

    fs::OpenOptions::new()
        .append(true)
        .open(&file)
        .unwrap()
        .write_all(b"y")
        .unwrap();
    dispatch_until(&event_loop, || !modified.borrow().is_empty());
    assert!(attributes.borrow().is_empty());

    fs::set_permissions(&file, fs::Permissions::from_mode(0o600)).unwrap();
    dispatch_until(&event_loop, || !attributes.borrow().is_empty());
    assert!(attributes.borrow()[0].mask.contains(WatchMask::ATTRIB));
    assert_eq!(modified.borrow().len(), 1);

    // Dropping one watcher keeps the other's watch alive.
    drop(modify_registration);
    let before = attributes.borrow().len();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o644)).unwrap();
    dispatch_until(&event_loop, || attributes.borrow().len() > before);
    assert_eq!(modified.borrow().len(), 1);
}

#[test]
fn a_deleted_file_ends_its_watch_with_ignored() {
    let dir = scratch("delete");
    let file = dir.join("doomed");
    fs::write(&file, b"x").unwrap();
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let (events, callback) = collect();
    let _registration = event_loop
        .watch_path(&file, WatchMask::DELETE_SELF, callback)
        .unwrap();
    fs::remove_file(&file).unwrap();
    dispatch_until(&event_loop, || {
        events
            .borrow()
            .iter()
            .any(|event| event.mask.contains(WatchMask::IGNORED))
    });
    let events = events.borrow();
    assert!(events[0].mask.contains(WatchMask::DELETE_SELF));
    assert!(events.last().unwrap().mask.contains(WatchMask::IGNORED));
}

/// Regression: `is_active` stayed true after the kernel dropped the watch
/// (`IN_IGNORED`), so services that re-arm dead watches by asking it (the
/// applications scan, the Hyprland instance directory) could not rely on it.
#[test]
fn a_watch_the_kernel_dropped_is_no_longer_active() {
    let dir = scratch("inactive");
    let watched = dir.join("watched");
    fs::create_dir(&watched).unwrap();
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let (events, callback) = collect();
    let registration = event_loop
        .watch_path(&watched, WatchMask::CREATE, callback)
        .unwrap();
    let (other_events, other_callback) = collect();
    let other = event_loop
        .watch_path(&dir, WatchMask::DELETE, other_callback)
        .unwrap();
    assert!(registration.is_active());
    // The IGNORED event is delivered even though the mask does not ask for
    // it; once it was, the registration is no longer active.
    fs::remove_dir(&watched).unwrap();
    dispatch_until(&event_loop, || {
        events
            .borrow()
            .iter()
            .any(|event| event.mask.contains(WatchMask::IGNORED))
    });
    assert!(!registration.is_active());
    // Other watches are not affected.
    dispatch_until(&event_loop, || !other_events.borrow().is_empty());
    assert!(other.is_active());
    // Dropping the dead registration later is harmless, and a new watch on
    // the re-created path works.
    drop(registration);
    fs::create_dir(&watched).unwrap();
    let (new_events, new_callback) = collect();
    let renewed = event_loop
        .watch_path(&watched, WatchMask::CREATE, new_callback)
        .unwrap();
    fs::write(watched.join("file"), b"x").unwrap();
    dispatch_until(&event_loop, || !new_events.borrow().is_empty());
    assert!(renewed.is_active());
    assert_eq!(
        new_events.borrow()[0].name.as_deref(),
        Some(std::ffi::OsStr::new("file"))
    );
}

#[test]
fn a_dropped_watch_is_silent() {
    let dir = scratch("dropped");
    let file = dir.join("file");
    fs::write(&file, b"x").unwrap();
    let event_loop = EventLoop::new().unwrap();
    let (events, callback) = collect();
    let registration = event_loop
        .watch_path(&file, WatchMask::MODIFY, callback)
        .unwrap();
    drop(registration);
    fs::write(&file, b"changed").unwrap();
    event_loop
        .dispatch(Some(Duration::from_millis(30)))
        .unwrap();
    assert!(events.borrow().is_empty());
}

#[test]
fn a_missing_path_cannot_be_watched() {
    let dir = scratch("missing");
    let event_loop = EventLoop::new().unwrap();
    let error = event_loop
        .watch_path(&dir.join("nothing"), WatchMask::MODIFY, |_| {})
        .err()
        .unwrap();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
}

#[test]
fn a_callback_can_drop_its_own_watch() {
    let dir = scratch("selfdrop");
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let slot: Rc<RefCell<Option<hypertk_core::Registration>>> = Rc::new(RefCell::new(None));
    let calls = Rc::new(RefCell::new(0));
    let registration = {
        let slot = slot.clone();
        let calls = calls.clone();
        event_loop
            .watch_path(&dir, WatchMask::CREATE, move |_| {
                *calls.borrow_mut() += 1;
                slot.borrow_mut().take();
            })
            .unwrap()
    };
    *slot.borrow_mut() = Some(registration);
    fs::write(dir.join("one"), b"x").unwrap();
    fs::write(dir.join("two"), b"x").unwrap();
    dispatch_until(&event_loop, || *calls.borrow() >= 1);
    event_loop
        .dispatch(Some(Duration::from_millis(20)))
        .unwrap();
    assert_eq!(*calls.borrow(), 1, "the second event found no watcher");
}
