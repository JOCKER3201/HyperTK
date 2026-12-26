//! HyperTK, no upstream counterpart: files.

use std::cell::Cell;
use std::ffi::OsStr;
use std::io::{self, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use hypertk_core::{EventLoop, Registration, WatchMask};
use rustix::fs::Access;

/// Writes `contents` to `path` atomically: a temporary file in the same
/// directory (`.<name>.tmp-<pid>-<counter>`, `O_CLOEXEC | O_EXCL`, the old
/// file's mode or 0644), write all, `fsync`, `rename` over `path`, `fsync`
/// of the directory. The temporary file is removed on failure. Parent
/// directories are not created.
pub fn write_atomic(path: &Path, contents: &[u8]) -> io::Result<()> {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "a path without a file name"))?;
    let dir = parent_of(path);
    let mut temporary_name = std::ffi::OsString::from(".");
    temporary_name.push(name);
    temporary_name.push(format!(
        ".tmp-{}-{}",
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    ));
    let temporary = dir.join(temporary_name);
    // The mode of the file that is replaced, else 0644 (before the umask).
    let mode = std::fs::metadata(path)
        .ok()
        .filter(|metadata| metadata.is_file())
        .map(|metadata| metadata.permissions().mode() & 0o7777);

    let write = || -> io::Result<()> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(mode.unwrap_or(0o644))
            .open(&temporary)?;
        if let Some(mode) = mode {
            // `open` applied the umask: set the exact mode.
            file.set_permissions(std::fs::Permissions::from_mode(mode))?;
        }
        file.write_all(contents)?;
        file.sync_all()?;
        std::fs::rename(&temporary, path)
    };
    if let Err(error) = write() {
        let _ = std::fs::remove_file(&temporary);
        return Err(error);
    }
    // The rename is on disk once its directory is.
    std::fs::File::open(dir)?.sync_all()
}

/// The directory a path is in (`.` for a bare file name).
fn parent_of(path: &Path) -> &Path {
    match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    }
}

/// The whole file.
pub fn read_file(path: &Path) -> io::Result<Vec<u8>> {
    std::fs::read(path)
}

/// The whole file as UTF-8 (`InvalidData` otherwise).
pub fn read_to_string(path: &Path) -> io::Result<String> {
    std::fs::read_to_string(path)
}

/// What happened to a watched file.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FileEvent {
    /// It appeared (created, or renamed into place).
    Created,
    /// Its contents changed (closed after writing, or replaced by a rename).
    Changed,
    /// It went away (deleted, or renamed elsewhere).
    Removed,
}

/// A watch of [`watch_file`]; dropping it ends the watch. `!Send`.
pub struct FileWatch {
    registration: Registration,
}

/// Watches one file through inotify on `event_loop` (hypertk-core's
/// `watch_path`) by watching its directory and filtering by name, so it
/// works before the file exists and across atomic replacements: `CREATE`,
/// `MOVED_TO` (`Created`, or `Changed` when it existed), `CLOSE_WRITE`
/// (`Changed`), `DELETE`, `MOVED_FROM` (`Removed`). The directory must exist.
pub fn watch_file(
    event_loop: &EventLoop,
    path: &Path,
    mut callback: impl FnMut(FileEvent) + 'static,
) -> io::Result<FileWatch> {
    let name = path
        .file_name()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "a path without a file name"))?
        .to_owned();
    let existed = Cell::new(path.symlink_metadata().is_ok());
    let mask = WatchMask(
        WatchMask::CREATE.0
            | WatchMask::MOVED_TO.0
            | WatchMask::CLOSE_WRITE.0
            | WatchMask::DELETE.0
            | WatchMask::MOVED_FROM.0,
    );
    let registration = event_loop.watch_path(parent_of(path), mask, move |event| {
        if event.name.as_deref() != Some(name.as_os_str()) {
            return;
        }
        if event
            .mask
            .intersects(WatchMask(WatchMask::DELETE.0 | WatchMask::MOVED_FROM.0))
        {
            existed.set(false);
            callback(FileEvent::Removed);
        } else if event
            .mask
            .intersects(WatchMask(WatchMask::CREATE.0 | WatchMask::MOVED_TO.0))
        {
            let event = if existed.replace(true) {
                FileEvent::Changed
            } else {
                FileEvent::Created
            };
            callback(event);
        } else if event.mask.intersects(WatchMask::CLOSE_WRITE) {
            existed.set(true);
            callback(FileEvent::Changed);
        }
    })?;
    Ok(FileWatch { registration })
}

/// `command -v NAME` for programs: `name` itself when it contains a `/` and
/// is an executable regular file; else the first `<dir>/<name>` of the
/// process's `PATH` that is one. Empty `PATH` entries mean the current
/// directory, as POSIX says.
pub fn find_program(name: &str) -> Option<PathBuf> {
    find_program_in(name, std::env::var_os("PATH").as_deref())
}

/// [`find_program`] with an explicit `PATH` value (`None`: not found
/// unless `name` has a `/`).
pub fn find_program_in(name: &str, path_env: Option<&OsStr>) -> Option<PathBuf> {
    if name.is_empty() {
        return None;
    }
    if name.contains('/') {
        return is_executable_file(Path::new(name)).then(|| PathBuf::from(name));
    }
    // An empty entry is the current directory: `join` of "" is `name` itself.
    std::env::split_paths(path_env?)
        .map(|dir| dir.join(name))
        .find(|candidate| is_executable_file(candidate))
}

/// A regular file (links followed) that `access(X_OK)` allows.
pub(crate) fn is_executable_file(path: &Path) -> bool {
    std::fs::metadata(path).is_ok_and(|metadata| metadata.is_file())
        && rustix::fs::access(path, Access::EXEC_OK).is_ok()
}

impl std::fmt::Debug for FileWatch {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("FileWatch")
            .field("active", &self.registration.is_active())
            .finish()
    }
}
