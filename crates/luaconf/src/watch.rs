//! The inotify watcher, filtered to one program's files (spec 3.5; feature
//! `watch`). HyperTK, no upstream counterpart.
//!
//! A [`Watcher`] follows exactly one program's files:
//! - its main file, by name, in the main file's directory (the directory is
//!   watched and events for other names are dropped, so a save of
//!   `hyper-shell.lua` never wakes the watcher of `hyperwm.lua` next to it);
//! - its module directory `<file>.d/` (create, delete, both halves of a
//!   rename, close-after-write, attribute changes), and the later creation
//!   or removal of that directory (by its name in its parent);
//! - every helper and every symlink target ([`WatchSet::extra_files`]), each
//!   by name in its directory, so that a rename-over save is seen;
//! - its own files in the defaults directories ([`WatchSet::defaults`]: a
//!   path ending in `.d` is a module directory, anything else a file).
//!
//! Inside a module directory only module names count (they end in `.lua`,
//! do not start with `.` and do not end in `~`); that excludes every editor
//! temporary name (`.#*`, `*~`, `*.swp`, `4913`), which are also ignored
//! wherever a name is matched. A directory that does not exist yet is
//! followed through its nearest existing ancestor; when it appears (or a
//! watched directory goes away) the watches are rebuilt and the event counts
//! as a change, so a file written right after its directory was created is
//! never missed. Every rebuild (and every [`Watcher::update`]) checks that
//! each watched path still names the directory it watches, so a module
//! directory reached through a symlink follows the symlink when it is
//! pointed elsewhere.
//!
//! Events are debounced: a [`Trigger`] is due after [`Debounce::quiet`]
//! without events, at the latest [`Debounce::max`] after the first one.
//! The watcher is fd-based: register [`Watcher::fd`] for readability on any
//! event loop, call [`Watcher::on_readable`] when it is readable and
//! [`Watcher::poll`] at [`Watcher::deadline`]. With feature `core-loop`,
//! `attach` does both on a `hypertk_core::EventLoop`.
//!
//! Echo suppression: a writer passes the hash [`crate::write::write_atomic`]
//! returned to [`Watcher::mark_own_write`]. Marks are kept by resolved path,
//! so any spelling of the file matches (a module reached through a symlinked
//! module directory, marked by its real path). When the trigger is built, a
//! changed path whose current content hashes to its mark is the writer's own
//! write; [`Trigger::own_writes_only`] is true when every changed path was.
//! A mark is used up by the first trigger that names its file.

use std::collections::{BTreeMap, BTreeSet, HashMap};
use std::ffi::{OsStr, OsString};
use std::io;
use std::marker::PhantomData;
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};

use crate::write::{ContentHash, content_hash};

/// What one program's watcher follows ([`crate::plan::Plan::watch_set`]).
#[derive(Clone, Debug, PartialEq)]
pub struct WatchSet {
    /// The user main file (after the override).
    pub main: PathBuf,
    /// Its module directory.
    pub module_dir: PathBuf,
    /// Helpers + symlink targets.
    pub extra_files: Vec<PathBuf>,
    /// Defaults main files and .d dirs.
    pub defaults: Vec<PathBuf>,
}

/// When a burst of events becomes a reload.
#[derive(Clone, Copy, Debug)]
pub struct Debounce {
    /// Reload after this much quiet.
    pub quiet: Duration,
    /// Reload at the latest this long after the first event.
    pub max: Duration,
}

impl Default for Debounce {
    /// 150 ms of quiet, at the latest 1 s after the first event.
    fn default() -> Debounce {
        Debounce {
            quiet: Duration::from_millis(150),
            max: Duration::from_secs(1),
        }
    }
}

/// A debounced reload request.
#[derive(Clone, Debug)]
pub struct Trigger {
    /// The paths whose events made the trigger, in the order first seen.
    pub changed: Vec<PathBuf>,
    /// Every event matched a write marked with `mark_own_write`.
    pub own_writes_only: bool,
}

/// The events every watch asks for.
fn watch_mask() -> WatchFlags {
    WatchFlags::CREATE
        | WatchFlags::DELETE
        | WatchFlags::MOVED_FROM
        | WatchFlags::MOVED_TO
        | WatchFlags::CLOSE_WRITE
        | WatchFlags::ATTRIB
        | WatchFlags::DELETE_SELF
        | WatchFlags::MOVE_SELF
        | WatchFlags::ONLYDIR
}

/// The size of the event buffer (many events per read; at least one event
/// with the longest name).
const EVENT_BUFFER: usize = 16 * 1024;

/// What counts inside one watched directory.
#[derive(Clone, Debug, Default, PartialEq)]
struct DirWant {
    /// Exact names that are change sources (files).
    names: BTreeSet<OsString>,
    /// Every module name counts (a module directory).
    modules: bool,
    /// Names whose events change the watch layout (directories that appear
    /// or vanish); they count as changes too.
    structural: BTreeSet<OsString>,
}

impl DirWant {
    fn merge(&mut self, other: &DirWant) {
        self.names.extend(other.names.iter().cloned());
        self.modules |= other.modules;
        self.structural.extend(other.structural.iter().cloned());
    }
}

/// The directories a watch set asks for, before existence is checked.
fn wanted_dirs(set: &WatchSet) -> BTreeMap<PathBuf, DirWant> {
    let mut wanted: BTreeMap<PathBuf, DirWant> = BTreeMap::new();
    let add_file = |wanted: &mut BTreeMap<PathBuf, DirWant>, file: &Path| {
        if let (Some(dir), Some(name)) = (file.parent(), file.file_name()) {
            wanted
                .entry(dir.to_path_buf())
                .or_default()
                .names
                .insert(name.to_os_string());
        }
    };
    let add_module_dir = |wanted: &mut BTreeMap<PathBuf, DirWant>, dir: &Path| {
        wanted.entry(dir.to_path_buf()).or_default().modules = true;
        if let (Some(parent), Some(name)) = (dir.parent(), dir.file_name()) {
            wanted
                .entry(parent.to_path_buf())
                .or_default()
                .structural
                .insert(name.to_os_string());
        }
    };
    add_file(&mut wanted, &set.main);
    add_module_dir(&mut wanted, &set.module_dir);
    for file in &set.extra_files {
        add_file(&mut wanted, file);
    }
    for path in &set.defaults {
        if path.extension() == Some(OsStr::new("d")) {
            add_module_dir(&mut wanted, path);
        } else {
            add_file(&mut wanted, path);
        }
    }
    wanted
}

/// Resolves the wanted directories against the file system: an existing
/// directory is watched itself; a missing one through its nearest existing
/// ancestor, with the next path component as a structural name.
fn effective_dirs(wanted: &BTreeMap<PathBuf, DirWant>) -> BTreeMap<PathBuf, DirWant> {
    let mut effective: BTreeMap<PathBuf, DirWant> = BTreeMap::new();
    for (dir, want) in wanted {
        if dir.is_dir() {
            effective.entry(dir.clone()).or_default().merge(want);
            continue;
        }
        let mut child: &Path = dir;
        while let Some(parent) = child.parent() {
            if parent.is_dir() {
                if let Some(name) = child.file_name() {
                    effective
                        .entry(parent.to_path_buf())
                        .or_default()
                        .structural
                        .insert(name.to_os_string());
                }
                break;
            }
            child = parent;
        }
    }
    effective
}

/// True for a module name: ends in `.lua`, does not start with `.`, does
/// not end in `~`.
fn is_module_name(name: &[u8]) -> bool {
    name.ends_with(b".lua") && !name.starts_with(b".") && !name.ends_with(b"~")
}

/// Editor temporary names: `.#*`, `*~`, `*.swp`, `4913`.
fn is_editor_temp(name: &[u8]) -> bool {
    name.starts_with(b".#") || name.ends_with(b"~") || name.ends_with(b".swp") || name == b"4913"
}

/// The key of an echo mark: the resolved path, or the path as given when
/// it does not resolve.
fn mark_key(path: &Path) -> PathBuf {
    std::fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf())
}

/// The device and inode a path names now (symlinks followed), or None.
fn dir_id(dir: &Path) -> Option<(u64, u64)> {
    std::fs::metadata(dir)
        .ok()
        .map(|meta| (meta.dev(), meta.ino()))
}

/// One watched directory.
#[derive(Clone, Copy, Debug)]
struct Watched {
    wd: i32,
    /// The directory's identity when the watch was added (stat before
    /// `add_watch`, so a race errs towards watching it again).
    id: Option<(u64, u64)>,
}

/// The pending burst of events.
#[derive(Clone, Copy, Debug, Default)]
struct Burst {
    first: Option<Instant>,
    last: Option<Instant>,
}

impl Burst {
    fn note(&mut self, now: Instant) {
        if self.first.is_none() {
            self.first = Some(now);
        }
        self.last = Some(now);
    }

    fn deadline(&self, debounce: &Debounce) -> Option<Instant> {
        let first = self.first?;
        let last = self.last.unwrap_or(first);
        let quiet = last.checked_add(debounce.quiet).unwrap_or(last);
        let max = first.checked_add(debounce.max).unwrap_or(first);
        Some(quiet.min(max))
    }

    fn clear(&mut self) {
        *self = Burst::default();
    }
}

/// inotify watcher filtered to one program's files (spec 3.5). Send; not Sync.
pub struct Watcher {
    fd: OwnedFd,
    debounce: Debounce,
    enabled: bool,
    /// The user main file (named by a trigger after lost events).
    main: PathBuf,
    /// The watch set's directories, before existence is checked.
    wanted: BTreeMap<PathBuf, DirWant>,
    /// The directories watched now, and what counts in each.
    effective: BTreeMap<PathBuf, DirWant>,
    /// Watch descriptor to directories (one inode can have several paths).
    by_wd: HashMap<i32, Vec<PathBuf>>,
    /// The watch of each watched directory.
    wds: BTreeMap<PathBuf, Watched>,
    /// The changed paths of the pending burst, in the order first seen.
    changed: Vec<PathBuf>,
    burst: Burst,
    /// The watch layout must be rebuilt after the current drain.
    resync: bool,
    /// Echo marks: resolved path to the hash of the writer's own content.
    marks: HashMap<PathBuf, ContentHash>,
    buffer: Box<[MaybeUninit<u8>]>,
    _not_sync: PhantomData<std::cell::Cell<()>>,
}

impl std::fmt::Debug for Watcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Watcher")
            .field("debounce", &self.debounce)
            .field("enabled", &self.enabled)
            .field("watched", &self.wds.keys().collect::<Vec<_>>())
            .field("changed", &self.changed)
            .finish_non_exhaustive()
    }
}

impl Watcher {
    /// A watcher (non-blocking, close-on-exec inotify descriptor) following
    /// `set`.
    pub fn new(set: &WatchSet, debounce: Debounce) -> io::Result<Watcher> {
        let fd = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?;
        let mut watcher = Watcher {
            fd,
            debounce,
            enabled: true,
            main: set.main.clone(),
            wanted: BTreeMap::new(),
            effective: BTreeMap::new(),
            by_wd: HashMap::new(),
            wds: BTreeMap::new(),
            changed: Vec::new(),
            burst: Burst::default(),
            resync: false,
            marks: HashMap::new(),
            buffer: vec![MaybeUninit::uninit(); EVENT_BUFFER + 16].into_boxed_slice(),
            _not_sync: PhantomData,
        };
        watcher.update(set)?;
        Ok(watcher)
    }

    /// After every generation: follow the new watch set (helpers can
    /// change). A pending burst is kept.
    pub fn update(&mut self, set: &WatchSet) -> io::Result<()> {
        self.main = set.main.clone();
        self.wanted = wanted_dirs(set);
        self.rebuild()
    }

    /// Register readable on any loop.
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }

    /// Drain events; ignore foreign names. `now` is the time of the events
    /// (it starts or extends the debounce). While disabled, the events are
    /// read and dropped.
    pub fn on_readable(&mut self, now: Instant) -> io::Result<()> {
        let mut events: Vec<(i32, ReadFlags, Option<OsString>)> = Vec::new();
        {
            let mut reader = inotify::Reader::new(&self.fd, &mut self.buffer);
            loop {
                match reader.next() {
                    Ok(event) => events.push((
                        event.wd(),
                        event.events(),
                        event
                            .file_name()
                            .map(|name| OsStr::from_bytes(name.to_bytes()).to_os_string()),
                    )),
                    Err(rustix::io::Errno::AGAIN) => break,
                    Err(rustix::io::Errno::INTR) => continue,
                    Err(e) => return Err(e.into()),
                }
            }
        }
        for (wd, flags, name) in events {
            self.handle(now, wd, flags, name.as_deref());
        }
        if self.resync {
            self.resync = false;
            self.rebuild()?;
        }
        Ok(())
    }

    /// When poll must run next.
    pub fn deadline(&self) -> Option<Instant> {
        self.burst.deadline(&self.debounce)
    }

    /// The trigger, once the burst is due at `now`.
    pub fn poll(&mut self, now: Instant) -> Option<Trigger> {
        let deadline = self.deadline()?;
        if now < deadline {
            return None;
        }
        self.burst.clear();
        let changed = std::mem::take(&mut self.changed);
        let mut own_writes_only = !changed.is_empty();
        let mut used = Vec::with_capacity(changed.len());
        for path in &changed {
            let key = mark_key(path);
            let own = match self.marks.get(&key) {
                Some(mark) => std::fs::read(path).is_ok_and(|bytes| content_hash(&bytes) == *mark),
                None => false,
            };
            own_writes_only &= own;
            used.push(key);
        }
        // Only now: one file can be named twice (through a symlinked
        // directory and by its real path).
        for key in used {
            self.marks.remove(&key);
        }
        Some(Trigger {
            changed,
            own_writes_only,
        })
    }

    /// Echo suppression: `hash` is the content the caller just wrote to
    /// `path` (the result of [`crate::write::write_atomic`]). The mark is
    /// kept by the resolved path, so a trigger naming any spelling of the
    /// file finds it.
    pub fn mark_own_write(&mut self, path: &Path, hash: ContentHash) {
        self.marks.insert(mark_key(path), hash);
    }

    /// misc:disable_autoreload
    ///
    /// `false` drops the pending burst; until `true` again, events are
    /// drained and dropped (the watches stay, so enabling is immediate).
    pub fn set_enabled(&mut self, on: bool) {
        self.enabled = on;
        if !on {
            self.burst.clear();
            self.changed.clear();
        }
    }

    /// One event: decide whether it is a change of this program's files.
    fn handle(&mut self, now: Instant, wd: i32, flags: ReadFlags, name: Option<&OsStr>) {
        if flags.contains(ReadFlags::QUEUE_OVERFLOW) {
            // Events were lost: rebuild and reload to be safe.
            log::warn!("inotify queue overflow; reloading");
            self.resync = true;
            self.note(now, self.main.clone());
            return;
        }
        let Some(dirs) = self.by_wd.get(&wd).cloned() else {
            return;
        };
        if flags.intersects(ReadFlags::IGNORED | ReadFlags::DELETE_SELF | ReadFlags::MOVE_SELF) {
            // A watched directory went away (or the kernel dropped the
            // watch): rebuild the layout.
            // The watch is forgotten at once, so that a directory created
            // again under the same name gets a fresh watch.
            self.resync = true;
            self.by_wd.remove(&wd);
            self.wds.retain(|_, w| w.wd != wd);
            if flags.contains(ReadFlags::MOVE_SELF) {
                // A moved directory keeps its watch; it is no longer ours.
                let _ = inotify::remove_watch(&self.fd, wd);
            }
            for dir in dirs {
                self.note(now, dir);
            }
            return;
        }
        let Some(name) = name else {
            return;
        };
        let bytes = name.as_bytes();
        for dir in dirs {
            let Some(want) = self.effective.get(&dir) else {
                continue;
            };
            let path = dir.join(name);
            if want.structural.contains(name) {
                self.resync = true;
                self.note(now, path);
            } else if is_editor_temp(bytes) {
                continue;
            } else if want.names.contains(name) || (want.modules && is_module_name(bytes)) {
                self.note(now, path);
            }
        }
    }

    /// Records a changed path (dropped while disabled).
    fn note(&mut self, now: Instant, path: PathBuf) {
        if !self.enabled {
            return;
        }
        if !self.changed.contains(&path) {
            self.changed.push(path);
        }
        self.burst.note(now);
    }

    /// Re-resolves the wanted directories and adds or removes watches.
    fn rebuild(&mut self) -> io::Result<()> {
        let mut first_error: Option<io::Error> = None;
        // A directory may vanish between the check and add_watch: retry
        // until the layout is stable (bounded).
        let mut effective = effective_dirs(&self.wanted);
        for _ in 0..8 {
            let mut vanished = false;
            for dir in effective.keys() {
                let id = dir_id(dir);
                if let Some(watched) = self.wds.get(dir).copied() {
                    if watched.id == id {
                        continue;
                    }
                    // The path names another directory now (a symlink
                    // pointed elsewhere, a directory replaced between two
                    // reads): the old watch is not this path's any more.
                    self.detach(dir, watched.wd);
                }
                match inotify::add_watch(&self.fd, dir, watch_mask()) {
                    Ok(wd) => {
                        self.wds.insert(dir.clone(), Watched { wd, id });
                        self.by_wd.entry(wd).or_default().push(dir.clone());
                    }
                    Err(rustix::io::Errno::NOENT | rustix::io::Errno::NOTDIR) => vanished = true,
                    Err(e) => {
                        log::warn!("cannot watch {}: {e}", dir.display());
                        if e != rustix::io::Errno::ACCESS && first_error.is_none() {
                            first_error = Some(e.into());
                        }
                    }
                }
            }
            if !vanished {
                break;
            }
            effective = effective_dirs(&self.wanted);
        }
        let stale: Vec<(PathBuf, i32)> = self
            .wds
            .iter()
            .filter(|(dir, _)| !effective.contains_key(*dir))
            .map(|(dir, watched)| (dir.clone(), watched.wd))
            .collect();
        for (dir, wd) in stale {
            self.detach(&dir, wd);
        }
        self.effective = effective;
        match first_error {
            Some(e) => Err(e),
            None => Ok(()),
        }
    }

    /// Stops watching `dir` through `wd`; the watch itself is removed when
    /// no other path shares it (one inode can have several paths).
    fn detach(&mut self, dir: &Path, wd: i32) {
        self.wds.remove(dir);
        let still_used = match self.by_wd.get_mut(&wd) {
            Some(dirs) => {
                dirs.retain(|d| d != dir);
                !dirs.is_empty()
            }
            None => false,
        };
        if !still_used {
            self.by_wd.remove(&wd);
            // The watch may already be gone with its directory.
            let _ = inotify::remove_watch(&self.fd, wd);
        }
    }
}

#[cfg(feature = "core-loop")]
mod core_loop {
    use super::{Trigger, Watcher};
    use std::cell::{OnceCell, RefCell};
    use std::io;
    use std::rc::{Rc, Weak};
    use std::time::Instant;

    use hypertk_core::{EventLoop, Interest, Registration, Timer};

    /// What the fd callback and the timer share.
    struct Attached {
        watcher: Rc<RefCell<Watcher>>,
        on_trigger: RefCell<Box<dyn FnMut(Trigger)>>,
        timer: OnceCell<Timer>,
    }

    impl Attached {
        /// Delivers due triggers, then arms the timer for the next deadline.
        fn fire(&self) {
            loop {
                let trigger = self.watcher.borrow_mut().poll(Instant::now());
                match trigger {
                    // No borrow of the watcher is held here: the callback
                    // may update it or mark its own writes.
                    Some(trigger) => (self.on_trigger.borrow_mut())(trigger),
                    None => break,
                }
            }
            self.arm();
        }

        fn arm(&self) {
            let deadline = self.watcher.borrow().deadline();
            if let Some(timer) = self.timer.get() {
                match deadline {
                    Some(deadline) => timer.start_at(deadline),
                    None => timer.stop(),
                }
            }
        }
    }

    /// Registers the watcher's fd on `event_loop` and a timer for the
    /// debounce deadline; `on_trigger` runs on the loop's thread with every
    /// trigger.
    ///
    /// The result holds one [`Registration`] (the fd); the timer lives as
    /// long as it, so dropping the registrations stops everything.
    /// `on_trigger` may borrow the watcher (for `update` or
    /// `mark_own_write`): no borrow is held while it runs.
    pub fn attach(
        event_loop: &EventLoop,
        watcher: Rc<RefCell<Watcher>>,
        on_trigger: impl FnMut(Trigger) + 'static,
    ) -> io::Result<Vec<Registration>> {
        let attached = Rc::new(Attached {
            watcher,
            on_trigger: RefCell::new(Box::new(on_trigger)),
            timer: OnceCell::new(),
        });
        let weak: Weak<Attached> = Rc::downgrade(&attached);
        let timer = Timer::new(event_loop, move || {
            if let Some(attached) = weak.upgrade() {
                attached.fire();
            }
        })?;
        let _ = attached.timer.set(timer);
        let registration = {
            let watcher = attached.watcher.borrow();
            let state = Rc::clone(&attached);
            event_loop.add_fd(watcher.fd(), Interest::READABLE, move |_| {
                let result = state.watcher.borrow_mut().on_readable(Instant::now());
                if let Err(e) = result {
                    log::warn!("cannot read the settings watcher's events: {e}");
                }
                state.fire();
            })?
        };
        // A burst pending from before the attach still gets its trigger.
        attached.arm();
        Ok(vec![registration])
    }
}

#[cfg(feature = "core-loop")]
pub use core_loop::attach;

#[cfg(test)]
mod tests {
    use super::*;

    fn debounce() -> Debounce {
        Debounce {
            quiet: Duration::from_millis(150),
            max: Duration::from_secs(1),
        }
    }

    #[test]
    fn burst_waits_for_quiet() {
        let t0 = Instant::now();
        let mut burst = Burst::default();
        assert_eq!(burst.deadline(&debounce()), None);
        burst.note(t0);
        assert_eq!(
            burst.deadline(&debounce()),
            Some(t0 + Duration::from_millis(150))
        );
        burst.note(t0 + Duration::from_millis(100));
        assert_eq!(
            burst.deadline(&debounce()),
            Some(t0 + Duration::from_millis(250))
        );
    }

    #[test]
    fn burst_is_due_at_the_maximum() {
        let t0 = Instant::now();
        let mut burst = Burst::default();
        for ms in (0..=1200).step_by(100) {
            burst.note(t0 + Duration::from_millis(ms));
        }
        assert_eq!(
            burst.deadline(&debounce()),
            Some(t0 + Duration::from_secs(1))
        );
    }

    #[test]
    fn module_and_temp_names() {
        assert!(is_module_name(b"00-a.lua"));
        assert!(!is_module_name(b".00-a.lua"));
        assert!(!is_module_name(b"a.lua~"));
        assert!(!is_module_name(b"a.lua.swp"));
        assert!(!is_module_name(b"4913"));
        assert!(is_editor_temp(b".#hyperwm.lua"));
        assert!(is_editor_temp(b"hyperwm.lua~"));
        assert!(is_editor_temp(b".hyperwm.lua.swp"));
        assert!(is_editor_temp(b"4913"));
        assert!(!is_editor_temp(b"hyperwm.lua"));
    }

    #[test]
    fn wanted_directories_of_a_set() {
        let set = WatchSet {
            main: PathBuf::from("/c/hyperwm.lua"),
            module_dir: PathBuf::from("/c/hyperwm.lua.d"),
            extra_files: vec![PathBuf::from("/c/hyperwm.lua.d/lib/x.lua")],
            defaults: vec![
                PathBuf::from("/d/hyperwm.lua"),
                PathBuf::from("/d/hyperwm.lua.d"),
            ],
        };
        let wanted = wanted_dirs(&set);
        let c = &wanted[Path::new("/c")];
        assert!(c.names.contains(OsStr::new("hyperwm.lua")));
        assert!(c.structural.contains(OsStr::new("hyperwm.lua.d")));
        assert!(!c.modules);
        assert!(wanted[Path::new("/c/hyperwm.lua.d")].modules);
        assert!(
            wanted[Path::new("/c/hyperwm.lua.d/lib")]
                .names
                .contains(OsStr::new("x.lua"))
        );
        let d = &wanted[Path::new("/d")];
        assert!(d.names.contains(OsStr::new("hyperwm.lua")));
        assert!(d.structural.contains(OsStr::new("hyperwm.lua.d")));
        assert!(wanted[Path::new("/d/hyperwm.lua.d")].modules);
    }
}
