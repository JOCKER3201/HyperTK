//! HyperTK, no upstream counterpart: a watcher of the `applications` directories for a foreign event loop.
//!
//! [`Applications`](crate::Applications) keeps the catalog current on a hypertk-core [`EventLoop`](hypertk_core::EventLoop).
//! A program that runs its own loop (the compositor hosting the shell, a poll-based daemon) has no such loop: it gets an
//! [`ApplicationsWatcher`], which owns an inotify descriptor ([`AsFd`]) to put into its own `poll(2)` set and a
//! [`ApplicationsWatcher::poll`] to call when the descriptor is readable. `poll` reads the events, rescans the catalog
//! when there were any, re-arms the watches and tells whether the catalog changed. Nothing here blocks except the scan
//! itself, which runs on the calling thread.

use std::collections::{BTreeMap, BTreeSet};
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd};
use std::path::PathBuf;
use std::sync::Arc;

use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
use rustix::io::Errno;

use crate::applications::{AppCatalog, ApplicationsOptions, application_dirs, walk_applications};
use crate::desktop_entry::DesktopEntry;

/// The events that mean the applications may have changed.
const WATCH_FLAGS: WatchFlags = WatchFlags::CREATE
    .union(WatchFlags::DELETE)
    .union(WatchFlags::MOVED_FROM)
    .union(WatchFlags::MOVED_TO)
    .union(WatchFlags::CLOSE_WRITE)
    .union(WatchFlags::DELETE_SELF)
    .union(WatchFlags::MOVE_SELF);

/// The catalog of the installed applications, kept current by an inotify descriptor the caller polls. It is used from
/// one thread: the one whose loop polls the descriptor.
pub struct ApplicationsWatcher {
    options: ApplicationsOptions,
    dirs: Vec<PathBuf>,
    inotify: OwnedFd,
    /// The directories watched, with their watch descriptors.
    watches: BTreeMap<PathBuf, i32>,
    catalog: Arc<AppCatalog>,
}

impl ApplicationsWatcher {
    /// A watcher with [`ApplicationsOptions::from_env`].
    pub fn new() -> io::Result<ApplicationsWatcher> {
        ApplicationsWatcher::with_options(ApplicationsOptions::from_env())
    }

    /// A watcher of the directories `options.xdg` names. The first scan runs before it returns.
    pub fn with_options(options: ApplicationsOptions) -> io::Result<ApplicationsWatcher> {
        let dirs = application_dirs(&options.xdg);
        let inotify = inotify::init(CreateFlags::CLOEXEC | CreateFlags::NONBLOCK)?;
        let mut watcher = ApplicationsWatcher {
            catalog: Arc::new(AppCatalog {
                dirs: dirs.clone(),
                ..AppCatalog::default()
            }),
            options,
            dirs,
            inotify,
            watches: BTreeMap::new(),
        };
        // Arm the watches first, so that a change during the scan is not lost.
        watcher.arm();
        watcher.catalog = Arc::new(watcher.scan());
        Ok(watcher)
    }

    /// The latest scan.
    pub fn catalog(&self) -> Arc<AppCatalog> {
        Arc::clone(&self.catalog)
    }

    /// [`AppCatalog::visible`] with the options' desktops and `PATH`.
    pub fn visible(&self) -> Vec<Arc<DesktopEntry>> {
        self.catalog
            .visible(&self.options.desktops, self.options.path_env.as_deref())
    }

    /// The options in use.
    pub fn options(&self) -> &ApplicationsOptions {
        &self.options
    }

    /// The directories whose changes trigger a rescan (every applications directory and its subdirectories, a missing
    /// directory's nearest existing parent).
    pub fn watched(&self) -> Vec<PathBuf> {
        self.watches.keys().cloned().collect()
    }

    /// Reads the pending inotify events without blocking. When there were any that concern a watched directory, rescans,
    /// re-arms the watches and returns whether the catalog is different from before. Call it when
    /// [`AsFd::as_fd`] is readable; calling it at other times is harmless (it returns false).
    pub fn poll(&mut self) -> bool {
        if !self.drain() {
            return false;
        }
        self.arm();
        let scanned = self.scan();
        if scanned == *self.catalog {
            return false;
        }
        self.catalog = Arc::new(scanned);
        true
    }

    /// Rescans now, whatever the events were. Returns whether the catalog changed.
    pub fn rescan(&mut self) -> bool {
        self.arm();
        let scanned = self.scan();
        if scanned == *self.catalog {
            return false;
        }
        self.catalog = Arc::new(scanned);
        true
    }

    fn scan(&self) -> AppCatalog {
        AppCatalog::scan(&self.dirs, self.options.locale.as_ref())
    }

    /// Reads every pending event; whether one of them is for a directory in `watches`.
    fn drain(&self) -> bool {
        let known: BTreeSet<i32> = self.watches.values().copied().collect();
        let mut relevant = false;
        let mut buffer = [MaybeUninit::<u8>::uninit(); 4096];
        let mut reader = inotify::Reader::new(&self.inotify, &mut buffer);
        loop {
            match reader.next() {
                Ok(event) => {
                    // The kernel's `IN_IGNORED` for a watch this watcher removed itself is for a descriptor that is
                    // not in `known`, and so is not news.
                    if event.events().contains(ReadFlags::QUEUE_OVERFLOW)
                        || known.contains(&event.wd())
                    {
                        relevant = true;
                    }
                }
                Err(Errno::AGAIN) => break,
                Err(error) => {
                    log::debug!("reading inotify events failed: {error}");
                    break;
                }
            }
        }
        relevant
    }

    /// Makes the watches exactly the directories a scan visits: every applications directory and its subdirectories,
    /// and the nearest existing ancestor of a directory that does not exist. Adding a path that is watched already
    /// returns its descriptor; one whose directory was replaced gets a new one.
    fn arm(&mut self) {
        let mut wanted = BTreeSet::new();
        for dir in &self.dirs {
            if dir.is_dir() {
                wanted.extend(walk_applications(dir).1);
            } else if let Some(ancestor) =
                dir.ancestors().skip(1).find(|ancestor| ancestor.is_dir())
            {
                wanted.insert(ancestor.to_path_buf());
            }
        }
        let mut current = BTreeMap::new();
        for path in wanted {
            match inotify::add_watch(&self.inotify, &path, WATCH_FLAGS) {
                Ok(wd) => {
                    current.insert(path, wd);
                }
                Err(error) => log::debug!("{}: cannot watch: {error}", path.display()),
            }
        }
        let kept: BTreeSet<i32> = current.values().copied().collect();
        for wd in self.watches.values() {
            if !kept.contains(wd) {
                // The directory may be gone already (the kernel dropped the watch).
                let _ = inotify::remove_watch(&self.inotify, *wd);
            }
        }
        self.watches = current;
    }
}

impl AsFd for ApplicationsWatcher {
    /// The inotify descriptor: readable when [`ApplicationsWatcher::poll`] has something to read.
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.inotify.as_fd()
    }
}

impl AsRawFd for ApplicationsWatcher {
    fn as_raw_fd(&self) -> RawFd {
        self.inotify.as_raw_fd()
    }
}

impl std::fmt::Debug for ApplicationsWatcher {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ApplicationsWatcher")
            .field("dirs", &self.dirs)
            .field("watched", &self.watches.len())
            .field("entries", &self.catalog.entries.len())
            .finish_non_exhaustive()
    }
}
