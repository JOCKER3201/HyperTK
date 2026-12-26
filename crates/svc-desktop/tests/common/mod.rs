//! HyperTK, no upstream counterpart: helpers shared by the tests of
//! `hypertk-svc-desktop`.

#![allow(dead_code)]

use std::fs;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use hypertk_core::{EventLoop, Timer};

/// A timer that aborts a hung test; keep it alive for the length of the test.
pub fn watchdog(event_loop: &EventLoop) -> Timer {
    let timer = Timer::new(event_loop, || panic!("the test timed out")).unwrap();
    timer.start(Duration::from_secs(30));
    timer
}

/// Iterates the loop until `done` returns true; panics after `limit`.
pub fn dispatch_until(event_loop: &EventLoop, limit: Duration, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < limit, "waited {limit:?} for nothing");
        event_loop
            .dispatch(Some(Duration::from_millis(20)))
            .unwrap();
    }
}

/// Iterates the loop for `time` (for "nothing happens" checks).
pub fn dispatch_for(event_loop: &EventLoop, time: Duration) {
    let start = Instant::now();
    while start.elapsed() < time {
        event_loop
            .dispatch(Some(Duration::from_millis(20)))
            .unwrap();
    }
}

/// A fresh, empty directory under cargo's per-target temporary directory.
pub fn scratch(name: &str) -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join(name);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    dir
}

/// Writes a file, creating its directories.
pub fn write(path: &Path, text: &str) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, text).unwrap();
}

/// The text of a desktop entry with a name and an `Exec`, plus `extra` lines.
pub fn desktop(name: &str, exec: &str, extra: &str) -> String {
    format!("[Desktop Entry]\nType=Application\nName={name}\nExec={exec}\n{extra}\n")
}

/// The `PATH` the children of the tests get.
pub const TEST_PATH: &str = "/usr/bin:/bin";
