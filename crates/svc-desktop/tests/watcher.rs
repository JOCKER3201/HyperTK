//! HyperTK, no upstream counterpart: the applications watcher for a foreign event loop, over trees written under the
//! target's temporary directory.

mod common;

use std::fs;
use std::os::fd::AsFd;
use std::time::{Duration, Instant};

use common::{desktop, scratch, write};
use hypertk_core::XdgDirs;
use hypertk_svc_desktop::{ApplicationsOptions, ApplicationsWatcher};
use rustix::event::{PollFd, PollFlags, poll};

fn options(root: &std::path::Path) -> ApplicationsOptions {
    ApplicationsOptions {
        xdg: XdgDirs {
            home: Some(root.join("home")),
            data_home: Some(root.join("home/.local/share")),
            data_dirs: vec![root.join("usr/share")],
            config_home: Some(root.join("home/.config")),
            config_dirs: vec![root.join("etc")],
            ..XdgDirs::default()
        },
        ..ApplicationsOptions::default()
    }
}

/// Waits (in the caller's `poll(2)`, as a foreign loop would) until the watcher's descriptor is readable or `limit`
/// passes; whether it became readable.
fn readable(watcher: &ApplicationsWatcher, limit: Duration) -> bool {
    let fd = watcher.as_fd();
    let mut fds = [PollFd::new(&fd, PollFlags::IN)];
    let timeout = rustix::event::Timespec {
        tv_sec: limit.as_secs() as i64,
        tv_nsec: i64::from(limit.subsec_nanos()),
    };
    poll(&mut fds, Some(&timeout)).unwrap() > 0
}

/// Polls until the watcher reports a change; panics after a few seconds.
fn next_change(watcher: &mut ApplicationsWatcher) {
    let start = Instant::now();
    while start.elapsed() < Duration::from_secs(10) {
        if readable(watcher, Duration::from_millis(100)) && watcher.poll() {
            return;
        }
    }
    panic!("the catalog did not change");
}

#[test]
fn the_first_scan_runs_before_new_returns() {
    let root = scratch("watcher-first-scan");
    write(
        &root.join("usr/share/applications/one.desktop"),
        &desktop("One", "one", ""),
    );
    let watcher = ApplicationsWatcher::with_options(options(&root)).unwrap();
    assert!(watcher.catalog().get("one.desktop").is_some());
    assert!(!watcher.watched().is_empty());
}

#[test]
fn nothing_to_read_means_no_change() {
    let root = scratch("watcher-idle");
    let mut watcher = ApplicationsWatcher::with_options(options(&root)).unwrap();
    assert!(!readable(&watcher, Duration::from_millis(50)));
    assert!(!watcher.poll());
}

#[test]
fn a_new_desktop_file_is_found_and_a_removed_one_is_gone() {
    let root = scratch("watcher-add-remove");
    let dir = root.join("usr/share/applications");
    write(&dir.join("one.desktop"), &desktop("One", "one", ""));
    let mut watcher = ApplicationsWatcher::with_options(options(&root)).unwrap();

    write(&dir.join("two.desktop"), &desktop("Two", "two", ""));
    next_change(&mut watcher);
    assert!(watcher.catalog().get("two.desktop").is_some());

    fs::remove_file(dir.join("one.desktop")).unwrap();
    next_change(&mut watcher);
    assert!(watcher.catalog().get("one.desktop").is_none());
    assert!(watcher.catalog().get("two.desktop").is_some());
}

#[test]
fn an_edited_entry_changes_the_catalog() {
    let root = scratch("watcher-edit");
    let dir = root.join("usr/share/applications");
    write(&dir.join("one.desktop"), &desktop("One", "one", ""));
    let mut watcher = ApplicationsWatcher::with_options(options(&root)).unwrap();

    write(&dir.join("one.desktop"), &desktop("Renamed", "one", ""));
    next_change(&mut watcher);
    assert_eq!(watcher.catalog().get("one").unwrap().name, "Renamed");
}

#[test]
fn a_write_that_changes_nothing_reports_no_change() {
    let root = scratch("watcher-same");
    let dir = root.join("usr/share/applications");
    write(&dir.join("one.desktop"), &desktop("One", "one", ""));
    let mut watcher = ApplicationsWatcher::with_options(options(&root)).unwrap();

    write(&dir.join("one.desktop"), &desktop("One", "one", ""));
    assert!(readable(&watcher, Duration::from_secs(5)));
    assert!(!watcher.poll());
}

#[test]
fn directories_made_later_are_watched() {
    let root = scratch("watcher-late-dirs");
    // Neither `usr/share/applications` nor `usr/share` exist.
    fs::create_dir_all(root.join("usr")).unwrap();
    let mut watcher = ApplicationsWatcher::with_options(options(&root)).unwrap();
    assert!(watcher.catalog().entries.is_empty());

    let dir = root.join("usr/share/applications/sub");
    fs::create_dir_all(&dir).unwrap();
    // The directories appear one by one: poll until the catalog is final.
    write(&dir.join("late.desktop"), &desktop("Late", "late", ""));
    next_change(&mut watcher);
    assert!(watcher.catalog().get("sub-late.desktop").is_some());

    // A subdirectory made after the first scan is watched too.
    write(
        &root.join("usr/share/applications/sub/deeper/more.desktop"),
        &desktop("More", "more", ""),
    );
    next_change(&mut watcher);
    assert!(watcher.catalog().get("sub-deeper-more.desktop").is_some());
}

#[test]
fn a_deleted_and_recreated_directory_is_watched_again() {
    let root = scratch("watcher-recreate");
    let dir = root.join("usr/share/applications");
    write(&dir.join("one.desktop"), &desktop("One", "one", ""));
    let mut watcher = ApplicationsWatcher::with_options(options(&root)).unwrap();

    fs::remove_dir_all(&dir).unwrap();
    next_change(&mut watcher);
    assert!(watcher.catalog().entries.is_empty());

    write(&dir.join("back.desktop"), &desktop("Back", "back", ""));
    next_change(&mut watcher);
    assert!(watcher.catalog().get("back.desktop").is_some());
}

#[test]
fn rescan_picks_up_changes_without_events() {
    let root = scratch("watcher-rescan");
    let dir = root.join("usr/share/applications");
    write(&dir.join("one.desktop"), &desktop("One", "one", ""));
    let mut watcher = ApplicationsWatcher::with_options(options(&root)).unwrap();
    assert!(!watcher.rescan());
    write(&dir.join("two.desktop"), &desktop("Two", "two", ""));
    assert!(watcher.rescan());
    assert!(watcher.catalog().get("two.desktop").is_some());
}
