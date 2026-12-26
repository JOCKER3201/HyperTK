//! HyperTK, no upstream counterpart: file watches through inotify.

use std::cell::RefCell;
use std::ffi::OsString;
use std::io;
use std::mem::MaybeUninit;
use std::ops::BitOr;
use std::os::fd::OwnedFd;
use std::os::unix::ffi::OsStringExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use rustix::fs::inotify::{self, CreateFlags, ReadFlags, WatchFlags};
use rustix::io::Errno;

/// inotify event bits (the kernel's values).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct WatchMask(pub u32);

impl WatchMask {
    /// `IN_ACCESS`.
    pub const ACCESS: WatchMask = WatchMask(0x0000_0001);
    /// `IN_MODIFY`.
    pub const MODIFY: WatchMask = WatchMask(0x0000_0002);
    /// `IN_ATTRIB`.
    pub const ATTRIB: WatchMask = WatchMask(0x0000_0004);
    /// `IN_CLOSE_WRITE`.
    pub const CLOSE_WRITE: WatchMask = WatchMask(0x0000_0008);
    /// `IN_MOVED_FROM`.
    pub const MOVED_FROM: WatchMask = WatchMask(0x0000_0040);
    /// `IN_MOVED_TO`.
    pub const MOVED_TO: WatchMask = WatchMask(0x0000_0080);
    /// `IN_CREATE`.
    pub const CREATE: WatchMask = WatchMask(0x0000_0100);
    /// `IN_DELETE`.
    pub const DELETE: WatchMask = WatchMask(0x0000_0200);
    /// `IN_DELETE_SELF`.
    pub const DELETE_SELF: WatchMask = WatchMask(0x0000_0400);
    /// `IN_MOVE_SELF`.
    pub const MOVE_SELF: WatchMask = WatchMask(0x0000_0800);
    /// `IN_IGNORED` (reported only: the watch is gone).
    pub const IGNORED: WatchMask = WatchMask(0x0000_8000);
    /// A file's content was replaced or rewritten: `CLOSE_WRITE | MOVED_TO | CREATE`.
    pub const CONTENT: WatchMask = WatchMask(0x0000_0188);

    /// Whether every bit of `other` is set.
    pub const fn contains(self, other: WatchMask) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether any bit of `other` is set.
    pub const fn intersects(self, other: WatchMask) -> bool {
        self.0 & other.0 != 0
    }
}

impl BitOr for WatchMask {
    type Output = WatchMask;
    fn bitor(self, rhs: WatchMask) -> WatchMask {
        WatchMask(self.0 | rhs.0)
    }
}

/// One inotify event.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WatchEvent {
    /// The watched path the event is about.
    pub path: PathBuf,
    /// The event bits.
    pub mask: WatchMask,
    /// For a watched directory: the name of the entry inside it.
    pub name: Option<OsString>,
    /// Pairs `MOVED_FROM` with `MOVED_TO`.
    pub cookie: u32,
}

type Callback = Rc<RefCell<dyn FnMut(&WatchEvent)>>;

struct Watcher {
    id: u64,
    /// The inotify watch descriptor, `-1` once the kernel dropped the watch.
    wd: i32,
    path: PathBuf,
    mask: WatchMask,
    callback: Callback,
}

/// The loop's inotify instance and its watchers.
pub(crate) struct WatchState {
    fd: OwnedFd,
    watchers: Vec<Watcher>,
}

/// An event for one watcher: its id, callback and the event.
pub(crate) type Delivery = (u64, Callback, WatchEvent);

/// The bits that make the kernel accept a watch (`IN_IGNORED` is only
/// reported).
const WATCHABLE: u32 = !WatchMask::IGNORED.0;

impl WatchState {
    pub(crate) fn new() -> io::Result<WatchState> {
        Ok(WatchState {
            fd: inotify::init(CreateFlags::NONBLOCK | CreateFlags::CLOEXEC)?,
            watchers: Vec::new(),
        })
    }

    pub(crate) fn fd(&self) -> &OwnedFd {
        &self.fd
    }

    pub(crate) fn contains(&self, id: u64) -> bool {
        self.watchers.iter().any(|watcher| watcher.id == id)
    }

    /// Adds a watcher. A path that is watched already keeps the events of
    /// the earlier watchers (`IN_MASK_ADD`); each watcher only gets the
    /// events of its own mask.
    pub(crate) fn add(
        &mut self,
        id: u64,
        path: &Path,
        mask: WatchMask,
        callback: Callback,
    ) -> io::Result<()> {
        let flags = WatchFlags::from_bits_retain(mask.0 & WATCHABLE) | WatchFlags::MASK_ADD;
        let wd = inotify::add_watch(&self.fd, path, flags)?;
        self.watchers.push(Watcher {
            id,
            wd,
            path: path.to_path_buf(),
            mask,
            callback,
        });
        Ok(())
    }

    /// Removes a watcher; the kernel watch goes with the last one.
    pub(crate) fn remove(&mut self, id: u64) -> Option<Callback> {
        let index = self.watchers.iter().position(|watcher| watcher.id == id)?;
        let watcher = self.watchers.remove(index);
        let shared = watcher.wd >= 0 && self.watchers.iter().any(|other| other.wd == watcher.wd);
        if watcher.wd >= 0 && !shared {
            let _ = inotify::remove_watch(&self.fd, watcher.wd);
        }
        Some(watcher.callback)
    }

    /// Removes the watchers whose kernel watch is gone (after `IN_IGNORED`)
    /// and returns their callbacks, to be dropped outside the borrow.
    pub(crate) fn take_dead(&mut self) -> Vec<Callback> {
        let mut dead = Vec::new();
        self.watchers.retain(|watcher| {
            if watcher.wd < 0 {
                dead.push(watcher.callback.clone());
                false
            } else {
                true
            }
        });
        dead
    }

    /// Reads the pending events and matches them with the watchers.
    pub(crate) fn read_events(&mut self) -> Vec<Delivery> {
        let mut deliveries = Vec::new();
        let mut buffer = [MaybeUninit::<u8>::uninit(); 4096];
        let mut reader = inotify::Reader::new(&self.fd, &mut buffer);
        loop {
            let event = match reader.next() {
                Ok(event) => event,
                Err(Errno::WOULDBLOCK) => break,
                Err(error) => {
                    log::warn!("reading inotify events failed: {error}");
                    break;
                }
            };
            let wd = event.wd();
            let bits = event.events();
            if bits.contains(ReadFlags::QUEUE_OVERFLOW) {
                log::warn!("the inotify queue overflowed, events were lost");
                continue;
            }
            let name = event
                .file_name()
                .map(|name| OsString::from_vec(name.to_bytes().to_vec()));
            let cookie = event.cookie();
            for watcher in self.watchers.iter().filter(|watcher| watcher.wd == wd) {
                let wanted = watcher.mask.0 | WatchMask::IGNORED.0;
                if bits.bits() & wanted == 0 {
                    continue;
                }
                deliveries.push((
                    watcher.id,
                    watcher.callback.clone(),
                    WatchEvent {
                        path: watcher.path.clone(),
                        mask: WatchMask(bits.bits()),
                        name: name.clone(),
                        cookie,
                    },
                ));
            }
            if bits.contains(ReadFlags::IGNORED) {
                for watcher in self.watchers.iter_mut().filter(|watcher| watcher.wd == wd) {
                    watcher.wd = -1;
                }
            }
        }
        deliveries
    }
}
