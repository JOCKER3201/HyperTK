//! The watcher: one program's files only, module directories, helpers and
//! symlink targets, editor temporaries, debounce, echo marks, the enable
//! flag and the event-loop adapter (spec 3.5). HyperTK, no upstream
//! counterpart.
//!
//! Every wait is bounded; no test can hang.

#![cfg(feature = "watch")]

mod common;

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use common::{locations, make_dir, tmp_dir, write_file};
use hypertk_luaconf::paths::{Locations, Program};
use hypertk_luaconf::plan::Plan;
use hypertk_luaconf::watch::{Debounce, Trigger, WatchSet, Watcher};
use hypertk_luaconf::write::{SettingsLock, read_for_edit, write_atomic};

/// Short debounce for tests.
fn fast() -> Debounce {
    Debounce {
        quiet: Duration::from_millis(40),
        max: Duration::from_millis(400),
    }
}

/// How long a test waits for a trigger that must come.
const MUST: Duration = Duration::from_secs(3);
/// How long a test waits to be sure that no trigger comes.
const MUST_NOT: Duration = Duration::from_millis(350);

/// Drains events and polls until a trigger or `limit`.
fn wait(watcher: &mut Watcher, limit: Duration) -> Option<Trigger> {
    let end = Instant::now() + limit;
    loop {
        watcher.on_readable(Instant::now()).expect("read events");
        if let Some(trigger) = watcher.poll(Instant::now()) {
            return Some(trigger);
        }
        if Instant::now() >= end {
            return None;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

fn must(watcher: &mut Watcher) -> Trigger {
    wait(watcher, MUST).expect("a trigger")
}

fn must_not(watcher: &mut Watcher) {
    if let Some(trigger) = wait(watcher, MUST_NOT) {
        panic!("unexpected trigger: {trigger:?}");
    }
}

fn set_of(program: Program, loc: &Locations, required: &[PathBuf]) -> WatchSet {
    Plan::build(program, loc, None).watch_set(required)
}

/// Replaces `path` the way most editors save: a new file renamed over it.
fn rename_over(path: &Path, text: &str) {
    let temp = path.with_file_name(format!(
        ".{}.new",
        path.file_name().unwrap().to_string_lossy()
    ));
    fs::write(&temp, text).unwrap();
    fs::rename(&temp, path).unwrap();
}

#[test]
fn another_programs_save_does_not_trigger() {
    let root = tmp_dir("watch-foreign");
    let loc = locations(&root, None, false);
    let cfg = root.join("cfg");
    write_file(&cfg.join("hyperwm.lua"), "-- wm\n");
    write_file(&cfg.join("hyper-shell.lua"), "-- shell\n");
    make_dir(&cfg.join("hyperwm.lua.d"));
    let mut watcher = Watcher::new(&set_of(Program::HyperWm, &loc, &[]), fast()).unwrap();

    fs::write(cfg.join("hyper-shell.lua"), "-- shell 2\n").unwrap();
    rename_over(&cfg.join("hyper-shell.lua"), "-- shell 3\n");
    write_file(&cfg.join("hyper-shell.lua.d/10-x.lua"), "-- x\n");
    write_file(&cfg.join("hyperde.lua"), "-- de\n");
    write_file(&cfg.join("notes.txt"), "x\n");
    must_not(&mut watcher);

    fs::write(cfg.join("hyperwm.lua"), "-- wm 2\n").unwrap();
    let trigger = must(&mut watcher);
    assert_eq!(trigger.changed, vec![cfg.join("hyperwm.lua")]);
    assert!(!trigger.own_writes_only);
}

#[test]
fn module_directory_create_delete_and_rename_over() {
    let root = tmp_dir("watch-modules");
    let loc = locations(&root, None, false);
    let dir = root.join("cfg/hyperwm.lua.d");
    write_file(&dir.join("10-a.lua"), "-- a\n");
    let mut watcher = Watcher::new(&set_of(Program::HyperWm, &loc, &[]), fast()).unwrap();

    write_file(&dir.join("20-b.lua"), "-- b\n");
    assert_eq!(must(&mut watcher).changed, vec![dir.join("20-b.lua")]);

    fs::remove_file(dir.join("20-b.lua")).unwrap();
    assert_eq!(must(&mut watcher).changed, vec![dir.join("20-b.lua")]);

    rename_over(&dir.join("10-a.lua"), "-- a 2\n");
    assert_eq!(must(&mut watcher).changed, vec![dir.join("10-a.lua")]);

    // A module renamed away is a change too (moved from).
    fs::rename(dir.join("10-a.lua"), dir.join("10-a.lua.off")).unwrap();
    assert_eq!(must(&mut watcher).changed, vec![dir.join("10-a.lua")]);

    // Names that are not modules do not count.
    write_file(&dir.join("README"), "x\n");
    write_file(&dir.join(".hidden.lua"), "x\n");
    must_not(&mut watcher);
}

#[test]
fn module_directory_created_later() {
    let root = tmp_dir("watch-later");
    let loc = locations(&root, None, false);
    let cfg = root.join("cfg");
    // Not even $CFG exists yet.
    let mut watcher = Watcher::new(&set_of(Program::HyperWm, &loc, &[]), fast()).unwrap();

    make_dir(&cfg);
    must(&mut watcher);

    let dir = cfg.join("hyperwm.lua.d");
    make_dir(&dir);
    assert_eq!(must(&mut watcher).changed, vec![dir.clone()]);

    // The new directory is watched now.
    write_file(&dir.join("10-a.lua"), "-- a\n");
    assert_eq!(must(&mut watcher).changed, vec![dir.join("10-a.lua")]);

    fs::remove_file(dir.join("10-a.lua")).unwrap();
    must(&mut watcher);
    fs::remove_dir(&dir).unwrap();
    assert!(must(&mut watcher).changed.contains(&dir));

    // Created again under the same name: watched again.
    make_dir(&dir);
    must(&mut watcher);
    write_file(&dir.join("20-b.lua"), "-- b\n");
    assert_eq!(must(&mut watcher).changed, vec![dir.join("20-b.lua")]);
}

#[test]
fn main_file_created_in_a_new_directory_is_seen() {
    let root = tmp_dir("watch-new-cfg");
    let loc = locations(&root, None, false);
    let cfg = root.join("cfg");
    let mut watcher = Watcher::new(&set_of(Program::HyperWm, &loc, &[]), fast()).unwrap();

    // Directory and file in one go: the trigger must still come.
    write_file(&cfg.join("hyperwm.lua"), "-- wm\n");
    must(&mut watcher);
    fs::write(cfg.join("hyperwm.lua"), "-- wm 2\n").unwrap();
    assert_eq!(must(&mut watcher).changed, vec![cfg.join("hyperwm.lua")]);
}

#[test]
fn helper_files_and_symlink_targets() {
    let root = tmp_dir("watch-helpers");
    let loc = locations(&root, None, false);
    let cfg = root.join("cfg");
    let elsewhere = root.join("dotfiles");
    write_file(&elsewhere.join("wm.lua"), "-- real main\n");
    write_file(&elsewhere.join("module.lua"), "-- real module\n");
    make_dir(&cfg.join("hyperwm.lua.d"));
    symlink(elsewhere.join("wm.lua"), cfg.join("hyperwm.lua")).unwrap();
    symlink(
        elsewhere.join("module.lua"),
        cfg.join("hyperwm.lua.d/10-linked.lua"),
    )
    .unwrap();
    let helper = cfg.join("hyperwm.lua.d/lib/util.lua");
    write_file(&helper, "return {}\n");

    let set = set_of(Program::HyperWm, &loc, std::slice::from_ref(&helper));
    assert!(set.extra_files.contains(&elsewhere.join("wm.lua")));
    let mut watcher = Watcher::new(&set, fast()).unwrap();

    fs::write(&helper, "return { x = 1 }\n").unwrap();
    assert_eq!(must(&mut watcher).changed, vec![helper.clone()]);

    rename_over(&helper, "return { x = 2 }\n");
    assert_eq!(must(&mut watcher).changed, vec![helper.clone()]);

    fs::write(elsewhere.join("wm.lua"), "-- real main 2\n").unwrap();
    assert_eq!(must(&mut watcher).changed, vec![elsewhere.join("wm.lua")]);

    fs::write(elsewhere.join("module.lua"), "-- real module 2\n").unwrap();
    assert_eq!(
        must(&mut watcher).changed,
        vec![elsewhere.join("module.lua")]
    );

    // Other files next to the targets and helpers do not count.
    write_file(&elsewhere.join("unrelated.lua"), "-- x\n");
    write_file(&cfg.join("hyperwm.lua.d/lib/other.lua"), "-- x\n");
    must_not(&mut watcher);

    // After update without the helper, it no longer counts.
    watcher
        .update(&set_of(Program::HyperWm, &loc, &[]))
        .unwrap();
    fs::write(&helper, "return { x = 3 }\n").unwrap();
    must_not(&mut watcher);
}

#[test]
fn symlinked_module_directory_follows_a_retarget() {
    let root = tmp_dir("watch-retarget");
    let loc = locations(&root, None, false);
    let cfg = root.join("cfg");
    let (old, new) = (root.join("old"), root.join("new"));
    write_file(&old.join("10-x.lua"), "-- old\n");
    write_file(&new.join("10-x.lua"), "-- new\n");
    make_dir(&cfg);
    symlink(&old, cfg.join("hyperwm.lua.d")).unwrap();
    let mut watcher = Watcher::new(&set_of(Program::HyperWm, &loc, &[]), fast()).unwrap();

    // The symlink is pointed elsewhere: its name in $CFG changed.
    fs::remove_file(cfg.join("hyperwm.lua.d")).unwrap();
    symlink(&new, cfg.join("hyperwm.lua.d")).unwrap();
    assert!(
        must(&mut watcher)
            .changed
            .contains(&cfg.join("hyperwm.lua.d"))
    );
    // The reload's generation updates the watcher.
    watcher
        .update(&set_of(Program::HyperWm, &loc, &[]))
        .unwrap();

    // A new module in the new target is seen through the module directory.
    write_file(&new.join("20-y.lua"), "-- y\n");
    assert_eq!(
        must(&mut watcher).changed,
        vec![cfg.join("hyperwm.lua.d/20-y.lua")]
    );
    // The old target is no longer followed.
    fs::write(old.join("10-x.lua"), "-- old 2\n").unwrap();
    write_file(&old.join("30-z.lua"), "-- z\n");
    must_not(&mut watcher);
}

#[test]
fn watcher_is_send() {
    fn send<T: Send>() {}
    send::<Watcher>();
    send::<Trigger>();
}

#[test]
fn packaged_defaults_are_watched() {
    let root = tmp_dir("watch-defaults");
    let loc = locations(&root, None, false);
    let defaults = root.join("defaults");
    write_file(&defaults.join("hyperwm.lua"), "-- defaults\n");
    let mut watcher = Watcher::new(&set_of(Program::HyperWm, &loc, &[]), fast()).unwrap();

    rename_over(&defaults.join("hyperwm.lua"), "-- defaults 2\n");
    assert_eq!(
        must(&mut watcher).changed,
        vec![defaults.join("hyperwm.lua")]
    );

    write_file(&defaults.join("hyperwm.lua.d/50-pkg.lua"), "-- pkg\n");
    must(&mut watcher);
    fs::write(defaults.join("hyperwm.lua.d/50-pkg.lua"), "-- pkg 2\n").unwrap();
    assert_eq!(
        must(&mut watcher).changed,
        vec![defaults.join("hyperwm.lua.d/50-pkg.lua")]
    );

    // Another program's defaults do not count.
    write_file(&defaults.join("hyper-shell.lua"), "-- shell defaults\n");
    must_not(&mut watcher);
}

#[test]
fn editor_temporary_names_are_ignored() {
    let root = tmp_dir("watch-temp");
    let loc = locations(&root, None, false);
    let cfg = root.join("cfg");
    let dir = cfg.join("hyperwm.lua.d");
    write_file(&cfg.join("hyperwm.lua"), "-- wm\n");
    make_dir(&dir);
    let mut watcher = Watcher::new(&set_of(Program::HyperWm, &loc, &[]), fast()).unwrap();

    for name in [".#hyperwm.lua", "hyperwm.lua~", ".hyperwm.lua.swp", "4913"] {
        write_file(&cfg.join(name), "x\n");
        fs::remove_file(cfg.join(name)).unwrap();
    }
    for name in [".#10-a.lua", "10-a.lua~", ".10-a.lua.swp", "4913"] {
        write_file(&dir.join(name), "x\n");
        fs::remove_file(dir.join(name)).unwrap();
    }
    must_not(&mut watcher);
}

#[test]
fn debounce_waits_for_quiet() {
    let root = tmp_dir("watch-quiet");
    let loc = locations(&root, None, false);
    let main = root.join("cfg/hyperwm.lua");
    write_file(&main, "-- wm\n");
    let debounce = Debounce {
        quiet: Duration::from_millis(100),
        max: Duration::from_secs(1),
    };
    let mut watcher = Watcher::new(&set_of(Program::HyperWm, &loc, &[]), debounce).unwrap();
    assert_eq!(watcher.deadline(), None);

    fs::write(&main, "-- wm 2\n").unwrap();
    let start = Instant::now();
    while watcher.deadline().is_none() && start.elapsed() < MUST {
        std::thread::sleep(Duration::from_millis(5));
        watcher.on_readable(start).unwrap();
    }
    let deadline = watcher.deadline().expect("an event");
    assert_eq!(deadline, start + debounce.quiet);
    assert!(watcher.poll(deadline - Duration::from_millis(1)).is_none());

    // A later event moves the deadline.
    fs::write(&main, "-- wm 3\n").unwrap();
    let later = start + Duration::from_millis(60);
    let begin = Instant::now();
    while watcher.deadline() == Some(deadline) && begin.elapsed() < MUST {
        std::thread::sleep(Duration::from_millis(5));
        watcher.on_readable(later).unwrap();
    }
    assert_eq!(watcher.deadline(), Some(later + debounce.quiet));
    assert!(watcher.poll(deadline).is_none());
    let trigger = watcher.poll(later + debounce.quiet).expect("due");
    assert_eq!(trigger.changed, vec![main]);
    assert_eq!(watcher.deadline(), None);
}

#[test]
fn debounce_maximum_bounds_a_long_burst() {
    let root = tmp_dir("watch-max");
    let loc = locations(&root, None, false);
    let main = root.join("cfg/hyperwm.lua");
    write_file(&main, "-- wm\n");
    let debounce = Debounce {
        quiet: Duration::from_millis(100),
        max: Duration::from_millis(300),
    };
    let mut watcher = Watcher::new(&set_of(Program::HyperWm, &loc, &[]), debounce).unwrap();

    // One write every 30 ms (as event times) never leaves 100 ms of quiet:
    // the deadline follows the quiet rule until the maximum caps it.
    let start = Instant::now();
    for n in 0..10u32 {
        fs::write(&main, format!("-- wm {n}\n")).unwrap();
        let at = start + Duration::from_millis(30 * u64::from(n));
        let expected = (at + debounce.quiet).min(start + debounce.max);
        let begin = Instant::now();
        while watcher.deadline() != Some(expected) && begin.elapsed() < MUST {
            std::thread::sleep(Duration::from_millis(2));
            watcher.on_readable(at).unwrap();
        }
        assert_eq!(watcher.deadline(), Some(expected), "write {n}");
        assert!(watcher.poll(at).is_none(), "early trigger at write {n}");
    }
    // Late events of the burst do not move the capped deadline.
    std::thread::sleep(Duration::from_millis(20));
    watcher
        .on_readable(start + Duration::from_millis(290))
        .unwrap();
    assert_eq!(watcher.deadline(), Some(start + debounce.max));
    assert!(
        watcher
            .poll(start + debounce.max - Duration::from_millis(1))
            .is_none()
    );
    let trigger = watcher
        .poll(start + debounce.max)
        .expect("due at the maximum");
    assert_eq!(trigger.changed, vec![main]);
    assert_eq!(watcher.deadline(), None);
}

#[test]
fn echo_marks_tell_own_writes() {
    let root = tmp_dir("watch-echo");
    let loc = locations(&root, None, false);
    let main = root.join("cfg/hyperwm.lua");
    write_file(&main, "-- wm\n");
    let mut watcher = Watcher::new(&set_of(Program::HyperWm, &loc, &[]), fast()).unwrap();

    let lock = SettingsLock::acquire(&loc, Duration::from_secs(1)).unwrap();
    let base = read_for_edit(&main).unwrap();
    let hash = write_atomic(&lock, &base, b"-- wm, written by the app\n").unwrap();
    watcher.mark_own_write(&main, hash);
    let trigger = must(&mut watcher);
    assert_eq!(trigger.changed, vec![main.clone()]);
    assert!(trigger.own_writes_only);

    // The mark is used up: the same change again is not ours.
    fs::write(&main, "-- wm, by hand\n").unwrap();
    assert!(!must(&mut watcher).own_writes_only);

    // An own write that an editor overwrote before the reload is not ours.
    let base = read_for_edit(&main).unwrap();
    let hash = write_atomic(&lock, &base, b"-- wm, app again\n").unwrap();
    watcher.mark_own_write(&main, hash);
    fs::write(&main, "-- wm, editor\n").unwrap();
    assert!(!must(&mut watcher).own_writes_only);

    // An own write together with a foreign module change is not only ours.
    let module = root.join("cfg/hyperwm.lua.d/10-a.lua");
    write_file(&module, "-- a\n");
    must(&mut watcher);
    let base = read_for_edit(&main).unwrap();
    let hash = write_atomic(&lock, &base, b"-- wm, app third\n").unwrap();
    watcher.mark_own_write(&main, hash);
    fs::write(&module, "-- a 2\n").unwrap();
    let trigger = must(&mut watcher);
    assert_eq!(trigger.changed.len(), 2);
    assert!(!trigger.own_writes_only);
}

#[test]
fn echo_marks_through_a_symlinked_main_file() {
    let root = tmp_dir("watch-echo-link");
    let loc = locations(&root, None, false);
    let real = root.join("dotfiles/wm.lua");
    let main = root.join("cfg/hyperwm.lua");
    write_file(&real, "-- wm\n");
    make_dir(&root.join("cfg"));
    symlink(&real, &main).unwrap();
    let mut watcher = Watcher::new(&set_of(Program::HyperWm, &loc, &[]), fast()).unwrap();

    let lock = SettingsLock::acquire(&loc, Duration::from_secs(1)).unwrap();
    let base = read_for_edit(&main).unwrap();
    assert_eq!(base.target, real);
    let hash = write_atomic(&lock, &base, b"-- wm 2\n").unwrap();
    watcher.mark_own_write(&main, hash);
    let trigger = must(&mut watcher);
    assert_eq!(trigger.changed, vec![real]);
    assert!(trigger.own_writes_only);
}

#[test]
fn echo_marks_by_real_path_through_a_symlinked_module_directory() {
    let root = tmp_dir("watch-echo-module-link");
    let loc = locations(&root, None, false);
    let real_dir = root.join("dotfiles/wm.d");
    let real = real_dir.join("10-a.lua");
    let cfg = root.join("cfg");
    write_file(&real, "-- a\n");
    make_dir(&cfg);
    symlink(&real_dir, cfg.join("hyperwm.lua.d")).unwrap();
    let mut watcher = Watcher::new(&set_of(Program::HyperWm, &loc, &[]), fast()).unwrap();

    // The settings app edits the file its provenance names: the real path.
    let lock = SettingsLock::acquire(&loc, Duration::from_secs(1)).unwrap();
    let base = read_for_edit(&real).unwrap();
    let hash = write_atomic(&lock, &base, b"-- a, by the app\n").unwrap();
    watcher.mark_own_write(&real, hash);
    let trigger = must(&mut watcher);
    // Named through the module directory and by its real path (a symlink
    // target); both are the marked write.
    assert!(
        trigger
            .changed
            .contains(&cfg.join("hyperwm.lua.d/10-a.lua")),
        "{trigger:?}"
    );
    assert!(trigger.changed.contains(&real), "{trigger:?}");
    assert!(trigger.own_writes_only, "{trigger:?}");
}

#[test]
fn disabled_watcher_drops_events() {
    let root = tmp_dir("watch-enabled");
    let loc = locations(&root, None, false);
    let main = root.join("cfg/hyperwm.lua");
    write_file(&main, "-- wm\n");
    let mut watcher = Watcher::new(&set_of(Program::HyperWm, &loc, &[]), fast()).unwrap();

    // A pending burst is dropped by disabling.
    fs::write(&main, "-- wm 2\n").unwrap();
    let start = Instant::now();
    while watcher.deadline().is_none() && start.elapsed() < MUST {
        std::thread::sleep(Duration::from_millis(5));
        watcher.on_readable(Instant::now()).unwrap();
    }
    assert!(watcher.deadline().is_some());
    watcher.set_enabled(false);
    assert_eq!(watcher.deadline(), None);

    fs::write(&main, "-- wm 3\n").unwrap();
    must_not(&mut watcher);

    watcher.set_enabled(true);
    must_not(&mut watcher);
    fs::write(&main, "-- wm 4\n").unwrap();
    assert_eq!(must(&mut watcher).changed, vec![main]);
}

#[cfg(feature = "core-loop")]
#[test]
fn attach_runs_on_an_event_loop() {
    use std::cell::RefCell;
    use std::rc::Rc;

    use hypertk_core::EventLoop;
    use hypertk_luaconf::watch::attach;

    let root = tmp_dir("watch-attach");
    let loc = locations(&root, None, false);
    let main = root.join("cfg/hyperwm.lua");
    write_file(&main, "-- wm\n");
    let event_loop = EventLoop::new_without_signals().unwrap();
    let watcher = Rc::new(RefCell::new(
        Watcher::new(&set_of(Program::HyperWm, &loc, &[]), fast()).unwrap(),
    ));
    let triggers: Rc<RefCell<Vec<Trigger>>> = Rc::new(RefCell::new(Vec::new()));
    let seen = Rc::clone(&triggers);
    let inner = Rc::clone(&watcher);
    let loc2 = loc.clone();
    let registrations = attach(&event_loop, Rc::clone(&watcher), move |trigger| {
        // The callback may use the watcher (no borrow is held).
        inner
            .borrow_mut()
            .update(&set_of(Program::HyperWm, &loc2, &[]))
            .unwrap();
        seen.borrow_mut().push(trigger);
    })
    .unwrap();
    assert_eq!(registrations.len(), 1);

    let run_until = |count: usize| {
        let start = Instant::now();
        while triggers.borrow().len() < count && start.elapsed() < MUST {
            event_loop
                .dispatch(Some(Duration::from_millis(20)))
                .unwrap();
        }
    };

    fs::write(&main, "-- wm 2\n").unwrap();
    run_until(1);
    assert_eq!(triggers.borrow().len(), 1);
    assert_eq!(triggers.borrow()[0].changed, vec![main.clone()]);

    fs::write(&main, "-- wm 3\n").unwrap();
    run_until(2);
    assert_eq!(triggers.borrow().len(), 2);

    // Dropping the registrations stops the watcher's delivery.
    drop(registrations);
    fs::write(&main, "-- wm 4\n").unwrap();
    let start = Instant::now();
    while start.elapsed() < MUST_NOT {
        event_loop
            .dispatch(Some(Duration::from_millis(20)))
            .unwrap();
    }
    assert_eq!(triggers.borrow().len(), 2);
}
