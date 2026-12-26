//! HyperTK, no upstream counterpart: discovery of desktop entries
//! (Desktop Entry Specification 1.5, "Desktop File ID" and the XDG base
//! directories), kept current through inotify.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc;
use std::time::Duration;

use hypertk_core::{EventLoop, Registration, Sender, Timer, WatchMask, XdgDirs};

use crate::desktop_entry::{DesktopEntry, desktop_file_id};
use crate::locale::Locale;
use crate::subscription::Subscription;

/// How long after the last inotify event a rescan starts.
const RESCAN_DELAY: Duration = Duration::from_millis(200);

/// The inotify events that mean the applications may have changed.
const WATCH_MASK: WatchMask = WatchMask(
    WatchMask::CREATE.0
        | WatchMask::DELETE.0
        | WatchMask::MOVED_FROM.0
        | WatchMask::MOVED_TO.0
        | WatchMask::CLOSE_WRITE.0
        | WatchMask::DELETE_SELF.0
        | WatchMask::MOVE_SELF.0,
);

/// The events after which a watch no longer watches its path: the kernel
/// dropped it (the directory was deleted) or it follows the directory to
/// where it was moved. hypertk-core keeps such a registration "active", so
/// the service tracks this itself.
const STALE_MASK: WatchMask =
    WatchMask(WatchMask::DELETE_SELF.0 | WatchMask::MOVE_SELF.0 | WatchMask::IGNORED.0);

/// The `applications` directories, most important first:
/// `$XDG_DATA_HOME/applications`, then each `$XDG_DATA_DIRS/applications`.
pub fn application_dirs(xdg: &XdgDirs) -> Vec<PathBuf> {
    xdg.data_search_path()
        .into_iter()
        .map(|dir| dir.join("applications"))
        .collect()
}

/// The names of `XDG_CURRENT_DESKTOP` (`:` separated, empty items dropped,
/// case kept).
pub fn current_desktops(value: Option<&str>) -> Vec<String> {
    value
        .unwrap_or_default()
        .split(':')
        .filter(|name| !name.is_empty())
        .map(str::to_owned)
        .collect()
}

/// The `*.desktop` regular files under `root` (links followed) in a
/// deterministic order (directory entries sorted by name, depth first), and
/// every directory visited, `root` first. Only the directories on the way to
/// a file are checked for loops: a directory reachable twice without a loop
/// is walked twice.
pub(crate) fn walk_applications(root: &Path) -> (Vec<PathBuf>, Vec<PathBuf>) {
    fn walk(
        dir: &Path,
        ancestors: &mut Vec<PathBuf>,
        files: &mut Vec<PathBuf>,
        dirs: &mut Vec<PathBuf>,
    ) {
        let Ok(canonical) = dir.canonicalize() else {
            return;
        };
        if ancestors.contains(&canonical) {
            log::debug!("{}: a directory loop, not followed", dir.display());
            return;
        }
        let Ok(read) = std::fs::read_dir(dir) else {
            return;
        };
        dirs.push(dir.to_path_buf());
        let mut entries: Vec<_> = read
            .filter_map(Result::ok)
            .map(|entry| entry.path())
            .collect();
        entries.sort_by(|a, b| a.as_os_str().as_bytes().cmp(b.as_os_str().as_bytes()));
        ancestors.push(canonical);
        for path in entries {
            // `metadata` follows links; a dangling link is skipped.
            let Ok(metadata) = std::fs::metadata(&path) else {
                continue;
            };
            if metadata.is_dir() {
                walk(&path, ancestors, files, dirs);
            } else if metadata.is_file() && path.extension().is_some_and(|ext| ext == "desktop") {
                files.push(path);
            }
        }
        ancestors.pop();
    }
    let (mut files, mut dirs) = (Vec::new(), Vec::new());
    walk(root, &mut Vec::new(), &mut files, &mut dirs);
    (files, dirs)
}

/// One scan's result: every desktop file id with the entry of the most
/// important directory that has it. `Send + Sync`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AppCatalog {
    /// The scanned directories, most important first.
    pub dirs: Vec<PathBuf>,
    /// Entries by desktop file id. Files that fail to parse are left out
    /// (logged); a file that fails hides the same id of less important
    /// directories too, as the specification's precedence implies.
    pub entries: BTreeMap<String, Arc<DesktopEntry>>,
    /// The index in `dirs` each id came from.
    pub ranks: BTreeMap<String, usize>,
}

impl AppCatalog {
    /// Scans `dirs` (recursively, symbolic links followed, loops guarded)
    /// synchronously.
    pub fn scan(dirs: &[PathBuf], locale: Option<&Locale>) -> AppCatalog {
        scan_with_watches(dirs, locale).0
    }

    /// An entry by id (with or without `.desktop`).
    pub fn get(&self, id: &str) -> Option<&Arc<DesktopEntry>> {
        match self.entries.get(id) {
            Some(entry) => Some(entry),
            None if !id.ends_with(".desktop") => self.entries.get(&format!("{id}.desktop")),
            None => None,
        }
    }

    /// An entry by id, compared exactly first, then case-insensitively; a
    /// `Hidden=true` entry counts as not installed.
    pub(crate) fn installed(&self, id: &str) -> Option<&Arc<DesktopEntry>> {
        let id = if id.ends_with(".desktop") {
            id.to_owned()
        } else {
            format!("{id}.desktop")
        };
        if let Some(entry) = self.entries.get(&id) {
            return (!entry.hidden).then_some(entry);
        }
        let lower = id.to_lowercase();
        self.entries
            .iter()
            .find(|(own, entry)| !entry.hidden && own.to_lowercase() == lower)
            .map(|(_, entry)| entry)
    }

    /// The entries a launcher shows in `desktops`: `should_show` and
    /// `try_exec_ok` against `path_env`, sorted by id.
    pub fn visible(
        &self,
        desktops: &[String],
        path_env: Option<&std::ffi::OsStr>,
    ) -> Vec<Arc<DesktopEntry>> {
        self.entries
            .values()
            .filter(|entry| entry.should_show(desktops) && entry.try_exec_ok(path_env))
            .cloned()
            .collect()
    }

    /// The entry of a window's class or app id: `StartupWMClass` equal to
    /// it, else the id (without `.desktop`) equal to it, else the last
    /// dot-separated part of the id equal to it, each case-insensitively.
    pub fn find_by_window_class(&self, class: &str) -> Option<&Arc<DesktopEntry>> {
        if class.is_empty() {
            return None;
        }
        let class = class.to_lowercase();
        let shown = || self.entries.iter().filter(|(_, entry)| !entry.hidden);
        let by_wm_class = shown().find(|(_, entry)| {
            entry
                .startup_wm_class
                .as_deref()
                .is_some_and(|wm_class| wm_class.to_lowercase() == class)
        });
        let stem = |id: &str| id.strip_suffix(".desktop").unwrap_or(id).to_lowercase();
        by_wm_class
            .or_else(|| shown().find(|(id, _)| stem(id) == class))
            .or_else(|| {
                shown().find(|(id, _)| {
                    stem(id)
                        .rsplit('.')
                        .next()
                        .is_some_and(|last| last == class)
                })
            })
            .map(|(_, entry)| entry)
    }
}

/// Options of [`Applications::with_options`].
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ApplicationsOptions {
    pub xdg: XdgDirs,
    /// `XDG_CURRENT_DESKTOP`'s names.
    pub desktops: Vec<String>,
    pub locale: Option<Locale>,
    /// The `PATH` for `TryExec`.
    pub path_env: Option<std::ffi::OsString>,
}

impl ApplicationsOptions {
    /// From the process environment.
    pub fn from_env() -> ApplicationsOptions {
        ApplicationsOptions {
            xdg: XdgDirs::from_env(),
            desktops: current_desktops(std::env::var("XDG_CURRENT_DESKTOP").ok().as_deref()),
            locale: Locale::from_env(),
            path_env: std::env::var_os("PATH"),
        }
    }
}

/// What a rescan changed (ids with `.desktop`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ApplicationsChange {
    /// The first scan finished (every id is in `added`).
    pub initial: bool,
    pub added: Vec<String>,
    pub removed: Vec<String>,
    pub changed: Vec<String>,
}

/// A scan that also says which directories to watch.
fn scan_with_watches(dirs: &[PathBuf], locale: Option<&Locale>) -> (AppCatalog, Vec<PathBuf>) {
    let mut catalog = AppCatalog {
        dirs: dirs.to_vec(),
        ..AppCatalog::default()
    };
    let mut watches = BTreeSet::new();
    // Every id seen, also those whose file failed: the most important
    // directory decides.
    let mut seen = BTreeSet::new();
    for (rank, dir) in dirs.iter().enumerate() {
        if dir.is_dir() {
            let (files, visited) = walk_applications(dir);
            watches.extend(visited);
            for path in files {
                let Some(id) = desktop_file_id(dir, &path) else {
                    continue;
                };
                if !seen.insert(id.clone()) {
                    continue;
                }
                match DesktopEntry::load(&path, &id, locale) {
                    Ok(entry) => {
                        catalog.ranks.insert(id.clone(), rank);
                        catalog.entries.insert(id, Arc::new(entry));
                    }
                    Err(error) => log::warn!("{}: {error}", path.display()),
                }
            }
        } else if let Some(ancestor) = dir.ancestors().skip(1).find(|ancestor| ancestor.is_dir()) {
            // Creating the directory (or a parent on the way) is noticed there.
            watches.insert(ancestor.to_path_buf());
        }
    }
    (catalog, watches.into_iter().collect())
}

/// What the worker thread sends back.
struct ScanResult {
    catalog: AppCatalog,
    watches: Vec<PathBuf>,
}

type Callback = Rc<RefCell<dyn FnMut(&ApplicationsChange)>>;

/// A directory's watch and whether it went stale ([`STALE_MASK`]).
type DirWatch = (Registration, Rc<Cell<bool>>);

struct Inner {
    options: ApplicationsOptions,
    dirs: Vec<PathBuf>,
    catalog: RefCell<Arc<AppCatalog>>,
    ready: Cell<bool>,
    subscribers: RefCell<Vec<(u64, Callback)>>,
    next_subscriber: Cell<u64>,
    /// Asks the worker for a scan; the worker ends when this is dropped.
    requests: mpsc::Sender<()>,
    /// A watch per directory, with whether it went stale ([`STALE_MASK`]).
    watches: RefCell<BTreeMap<PathBuf, DirWatch>>,
    debounce: RefCell<Option<Timer>>,
    event_loop: EventLoop,
    /// Keeps the result channel in the loop.
    results: RefCell<Option<Registration>>,
}

/// The installed applications, kept current: scans run on a worker thread
/// (the first right away), inotify watches on every applications directory
/// and its subdirectories (and on missing directories' nearest existing
/// parent) trigger a rescan, debounced by 200 ms. `!Send`, cheap to clone.
#[derive(Clone)]
pub struct Applications {
    inner: Rc<Inner>,
}

impl Applications {
    /// With [`ApplicationsOptions::from_env`].
    pub fn new(event_loop: &EventLoop) -> io::Result<Applications> {
        Applications::with_options(event_loop, ApplicationsOptions::from_env())
    }

    /// With explicit directories, desktops and locale.
    pub fn with_options(
        event_loop: &EventLoop,
        options: ApplicationsOptions,
    ) -> io::Result<Applications> {
        let dirs = application_dirs(&options.xdg);
        let (requests, wanted) = mpsc::channel::<()>();
        let inner = Rc::new(Inner {
            options: options.clone(),
            dirs: dirs.clone(),
            catalog: RefCell::new(Arc::new(AppCatalog {
                dirs: dirs.clone(),
                ..AppCatalog::default()
            })),
            ready: Cell::new(false),
            subscribers: RefCell::new(Vec::new()),
            next_subscriber: Cell::new(0),
            requests,
            watches: RefCell::new(BTreeMap::new()),
            debounce: RefCell::new(None),
            event_loop: event_loop.clone(),
            results: RefCell::new(None),
        });
        let weak = Rc::downgrade(&inner);
        let (sender, registration) = event_loop.channel(move |result: ScanResult| {
            if let Some(inner) = weak.upgrade() {
                Inner::apply(&inner, result);
            }
        })?;
        *inner.results.borrow_mut() = Some(registration);
        let weak = Rc::downgrade(&inner);
        let timer = Timer::new(event_loop, move || {
            if let Some(inner) = weak.upgrade() {
                // A closed channel means the worker is gone with the service.
                let _ = inner.requests.send(());
            }
        })?;
        *inner.debounce.borrow_mut() = Some(timer);
        let locale = options.locale.clone();
        std::thread::Builder::new()
            .name("htk-applications".to_owned())
            .spawn(move || worker(&wanted, &dirs, locale.as_ref(), &sender))?;
        // The first scan.
        let _ = inner.requests.send(());
        Ok(Applications { inner })
    }

    /// Whether the first scan has finished.
    pub fn is_ready(&self) -> bool {
        self.inner.ready.get()
    }

    /// The latest scan (empty before the first finishes).
    pub fn catalog(&self) -> Arc<AppCatalog> {
        self.inner.catalog.borrow().clone()
    }

    /// [`AppCatalog::visible`] with the service's desktops and `PATH`.
    pub fn visible(&self) -> Vec<Arc<DesktopEntry>> {
        self.catalog().visible(
            &self.inner.options.desktops,
            self.inner.options.path_env.as_deref(),
        )
    }

    /// An entry by id.
    pub fn get(&self, id: &str) -> Option<Arc<DesktopEntry>> {
        self.catalog().get(id).cloned()
    }

    /// The options in use.
    pub fn options(&self) -> ApplicationsOptions {
        self.inner.options.clone()
    }

    /// Rescans now (still on the worker).
    pub fn rescan(&self) {
        if let Some(timer) = self.inner.debounce.borrow().as_ref() {
            timer.stop();
        }
        let _ = self.inner.requests.send(());
    }

    /// Runs `callback` after each scan that changed something (and after the first).
    pub fn subscribe(&self, callback: impl FnMut(&ApplicationsChange) + 'static) -> Subscription {
        let id = self.inner.next_subscriber.get();
        self.inner.next_subscriber.set(id + 1);
        self.inner
            .subscribers
            .borrow_mut()
            .push((id, Rc::new(RefCell::new(callback))));
        let weak = Rc::downgrade(&self.inner);
        Subscription::new(move || {
            if let Some(inner) = weak.upgrade() {
                inner.subscribers.borrow_mut().retain(|(own, _)| *own != id);
            }
        })
    }
}

impl std::fmt::Debug for Applications {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Applications")
            .field("ready", &self.inner.ready.get())
            .field("dirs", &self.inner.dirs)
            .finish_non_exhaustive()
    }
}

/// The worker thread: one scan per batch of requests.
fn worker(
    requests: &mpsc::Receiver<()>,
    dirs: &[PathBuf],
    locale: Option<&Locale>,
    results: &Sender<ScanResult>,
) {
    while requests.recv().is_ok() {
        // Requests that piled up while scanning make one scan.
        while requests.try_recv().is_ok() {}
        let (catalog, watches) = scan_with_watches(dirs, locale);
        if results.send(ScanResult { catalog, watches }).is_err() {
            return;
        }
    }
}

impl Inner {
    /// A scan arrived: replace the catalog, re-arm the watches, tell the
    /// subscribers what changed.
    fn apply(this: &Rc<Inner>, result: ScanResult) {
        let ScanResult { catalog, watches } = result;
        let initial = !this.ready.replace(true);
        let change = {
            let old = this.catalog.borrow();
            let mut change = ApplicationsChange {
                initial,
                ..ApplicationsChange::default()
            };
            for (id, entry) in &catalog.entries {
                match old.entries.get(id) {
                    None => change.added.push(id.clone()),
                    Some(known) if **known != **entry => change.changed.push(id.clone()),
                    Some(_) => {}
                }
            }
            change.removed = old
                .entries
                .keys()
                .filter(|id| !catalog.entries.contains_key(*id))
                .cloned()
                .collect();
            change
        };
        *this.catalog.borrow_mut() = Arc::new(catalog);
        this.arm_watches(&watches);
        if initial
            || !(change.added.is_empty() && change.removed.is_empty() && change.changed.is_empty())
        {
            this.notify(&change);
        }
    }

    /// Watches exactly `wanted`: new directories get a watch, vanished ones
    /// lose theirs, a watch that went stale (the directory was deleted or
    /// moved, maybe made again under the same path) is made again.
    fn arm_watches(self: &Rc<Inner>, wanted: &[PathBuf]) {
        let mut watches = self.watches.borrow_mut();
        watches.retain(|dir, (registration, stale)| {
            registration.is_active() && !stale.get() && wanted.iter().any(|path| path == dir)
        });
        for dir in wanted {
            if watches.contains_key(dir) {
                continue;
            }
            let weak = Rc::downgrade(self);
            let stale = Rc::new(Cell::new(false));
            let mark = Rc::clone(&stale);
            let registration = self.event_loop.watch_path(dir, WATCH_MASK, move |event| {
                if event.mask.intersects(STALE_MASK) {
                    mark.set(true);
                }
                if let Some(inner) = weak.upgrade()
                    && let Some(timer) = inner.debounce.borrow().as_ref()
                {
                    timer.start(RESCAN_DELAY);
                }
            });
            match registration {
                Ok(registration) => {
                    watches.insert(dir.clone(), (registration, stale));
                }
                Err(error) => log::debug!("{}: cannot watch: {error}", dir.display()),
            }
        }
    }

    fn notify(&self, change: &ApplicationsChange) {
        let callbacks: Vec<(u64, Callback)> = self.subscribers.borrow().clone();
        for (id, callback) in callbacks {
            // A callback earlier in the list may have dropped this one's
            // subscription.
            if self.subscribers.borrow().iter().any(|(own, _)| *own == id) {
                (callback.borrow_mut())(change);
            }
        }
    }
}
