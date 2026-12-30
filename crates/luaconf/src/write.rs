//! The settings lock, reading for edit and atomic writes. HyperTK, no
//! upstream counterpart.
//!
//! The write sequence of the settings app and of the state file (spec 6.4):
//! 1. [`SettingsLock::acquire`] takes an exclusive `flock` on
//!    [`Locations::lock_path`] (`$XDG_RUNTIME_DIR/HyperDE/settings.lock`,
//!    else `$CFG/.settings.lock`);
//! 2. [`read_for_edit`] reads the file and hashes it;
//! 3. the caller edits the bytes;
//! 4. [`write_atomic`] re-reads the target under the lock, refuses with
//!    [`WriteError::Conflict`] when it changed since step 2 (editors ignore
//!    `flock`; the hash check covers them), and otherwise replaces it
//!    through a temporary file in the same directory: write, fsync, rename,
//!    fsync of the directory. Mode and owner are kept; a symlink keeps
//!    pointing at its target, which is the file written.
//!
//! The returned [`ContentHash`] goes to the watcher's echo suppression
//! (`watch::Watcher::mark_own_write`).

use std::fmt;
use std::fs::{self, DirBuilder, File, OpenOptions, TryLockError};
use std::io::{self, Write as _};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt, fchown};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{Duration, Instant};

use crate::paths::Locations;

/// Content hash + length; in-process comparisons only.
///
/// The hash is 64-bit FNV-1a: fast, fixed across runs and platforms, and
/// not cryptographic (it tells an own write from a foreign one, it does
/// not resist an adversary).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ContentHash {
    /// FNV-1a of the bytes.
    pub hash: u64,
    /// The number of bytes.
    pub len: u64,
}

/// The content hash of `bytes`.
pub fn content_hash(bytes: &[u8]) -> ContentHash {
    const OFFSET: u64 = 0xcbf2_9ce4_8422_2325;
    const PRIME: u64 = 0x0000_0100_0000_01b3;
    let hash = bytes
        .iter()
        .fold(OFFSET, |hash, &b| (hash ^ u64::from(b)).wrapping_mul(PRIME));
    ContentHash {
        hash,
        len: bytes.len() as u64,
    }
}

/// How long [`SettingsLock::acquire`] sleeps between attempts.
const LOCK_POLL: Duration = Duration::from_millis(10);

/// flock on Locations::lock_path(). Send.
///
/// The lock is released when the value is dropped (the file is closed).
#[derive(Debug)]
pub struct SettingsLock {
    path: PathBuf,
    _file: File,
}

impl SettingsLock {
    /// Takes the exclusive lock, polling until `timeout` has passed
    /// ([`WriteError::LockTimeout`]). Creates `$XDG_RUNTIME_DIR/HyperDE`
    /// with mode 0700 when needed; without a runtime directory the lock is
    /// `$CFG/.settings.lock`, and a missing `$CFG` is created (0755 under
    /// the umask).
    pub fn acquire(loc: &Locations, timeout: Duration) -> Result<SettingsLock, WriteError> {
        let path = loc.lock_path();
        match &loc.runtime_dir {
            Some(dir) => {
                DirBuilder::new()
                    .mode(0o700)
                    .create(dir)
                    .or_else(|e| {
                        if e.kind() == io::ErrorKind::AlreadyExists && dir.is_dir() {
                            Ok(())
                        } else {
                            Err(e)
                        }
                    })
                    .map_err(|e| io_error(dir, e))?;
            }
            None => create_dir_0755(&loc.config_dir)?,
        }
        let file = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .open(&path)
            .map_err(|e| io_error(&path, e))?;
        let start = Instant::now();
        loop {
            match file.try_lock() {
                Ok(()) => {
                    return Ok(SettingsLock { path, _file: file });
                }
                Err(TryLockError::WouldBlock) => {
                    let waited = start.elapsed();
                    if waited >= timeout {
                        return Err(WriteError::LockTimeout { path });
                    }
                    std::thread::sleep(LOCK_POLL.min(timeout - waited));
                }
                Err(TryLockError::Error(e)) => return Err(io_error(&path, e)),
            }
        }
    }

    /// The lock file.
    pub(crate) fn path(&self) -> &Path {
        &self.path
    }
}

/// A file as read for an edit.
#[derive(Clone, Debug)]
pub struct FileSnapshot {
    /// The path as given.
    pub path: PathBuf,
    /// Symlink resolved.
    pub target: PathBuf,
    /// Whether the target exists.
    pub exists: bool,
    /// Its content (empty when it does not exist).
    pub bytes: Vec<u8>,
    /// The hash of `bytes`.
    pub hash: ContentHash,
}

/// A missing file gives exists = false and empty bytes.
///
/// `target` is `path` with every symlink resolved, also a dangling one (the
/// file a write would create); for a missing file in an existing directory
/// it is the directory's real path joined with the name.
pub fn read_for_edit(path: &Path) -> Result<FileSnapshot, WriteError> {
    let target = resolve_target(path).map_err(|e| io_error(path, e))?;
    let (exists, bytes) = read_optional(&target)?;
    let hash = content_hash(&bytes);
    Ok(FileSnapshot {
        path: path.to_path_buf(),
        target,
        exists,
        bytes,
        hash,
    })
}

/// Re-reads target under the lock; Conflict when its hash differs from base.hash; else temp
/// file in the same dir, fsync, rename; keeps mode/owner (new: 0644 under umask; creates the
/// parent dir 0755). Returns the new hash for Watcher::mark_own_write.
///
/// A file that appeared or vanished since `base` was read is a conflict
/// too, and so is a path that resolves to another file now (a symlink
/// pointed elsewhere). The directory is fsynced after the rename. A file
/// the caller may not write (a read-only file: the rename would replace it
/// anyway) is [`WriteError::NotWritable`], and so is a file whose owner or
/// group cannot be kept (another user's file); nothing is written then.
pub fn write_atomic(
    lock: &SettingsLock,
    base: &FileSnapshot,
    new: &[u8],
) -> Result<ContentHash, WriteError> {
    log::debug!(
        "writing {} under the lock {}",
        base.target.display(),
        lock.path().display()
    );
    let target = &base.target;
    let conflict = || WriteError::Conflict {
        path: base.path.clone(),
    };
    let (exists, current) = read_optional(target)?;
    if exists != base.exists || content_hash(&current) != base.hash {
        return Err(conflict());
    }
    if exists && resolve_target(&base.path).ok().as_ref() != Some(target) {
        return Err(conflict());
    }
    let (dir, name) = match (target.parent(), target.file_name()) {
        (Some(dir), Some(name)) => (dir, name),
        _ => {
            return Err(WriteError::NotWritable {
                path: base.path.clone(),
                reason: "the path does not name a file".to_owned(),
            });
        }
    };
    let old = if exists {
        match rustix::fs::access(target, rustix::fs::Access::WRITE_OK) {
            Ok(()) => {}
            Err(e @ (rustix::io::Errno::ACCESS | rustix::io::Errno::ROFS)) => {
                return Err(WriteError::NotWritable {
                    path: base.path.clone(),
                    reason: io::Error::from(e).to_string(),
                });
            }
            Err(e) => return Err(io_error(target, e.into())),
        }
        Some(fs::metadata(target).map_err(|e| io_error(target, e))?)
    } else {
        create_dir_0755(dir)?;
        None
    };

    let temp = temp_path(dir, name);
    let mode = if old.is_some() { 0o600 } else { 0o644 };
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(mode)
        .open(&temp)
        .map_err(|e| classify(dir, e))?;
    let written = (|| -> Result<(), WriteError> {
        if let Some(old) = &old {
            let mine = file.metadata().map_err(|e| io_error(&temp, e))?;
            if mine.uid() != old.uid() || mine.gid() != old.gid() {
                fchown(&file, Some(old.uid()), Some(old.gid())).map_err(|e| {
                    WriteError::NotWritable {
                        path: base.path.clone(),
                        reason: format!("cannot keep the file's owner and group: {e}"),
                    }
                })?;
            }
            file.set_permissions(fs::Permissions::from_mode(old.mode() & 0o7777))
                .map_err(|e| io_error(&temp, e))?;
        }
        file.write_all(new).map_err(|e| io_error(&temp, e))?;
        file.sync_all().map_err(|e| io_error(&temp, e))?;
        fs::rename(&temp, target).map_err(|e| classify(target, e))?;
        Ok(())
    })();
    drop(file);
    if let Err(e) = written {
        let _ = fs::remove_file(&temp);
        return Err(e);
    }
    sync_dir(dir);
    Ok(content_hash(new))
}

/// O_EXCL create (skeletons); Ok(false) when it exists.
///
/// The file is created 0644 under the umask, a missing parent directory
/// 0755; the content is fsynced. A failed write removes the file again.
pub fn create_exclusive(path: &Path, bytes: &[u8]) -> Result<bool, WriteError> {
    if let Some(dir) = path.parent() {
        create_dir_0755(dir)?;
    }
    let mut file = match OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o644)
        .open(path)
    {
        Ok(file) => file,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => return Ok(false),
        Err(e) => return Err(classify(path, e)),
    };
    if let Err(e) = file.write_all(bytes).and_then(|()| file.sync_all()) {
        drop(file);
        let _ = fs::remove_file(path);
        return Err(io_error(path, e));
    }
    if let Some(dir) = path.parent() {
        sync_dir(dir);
    }
    Ok(true)
}

/// Why a write failed.
#[derive(Debug)]
pub enum WriteError {
    /// The file changed since it was read.
    Conflict {
        /// The path as given to [`read_for_edit`].
        path: PathBuf,
    },
    /// The settings lock stayed taken for the whole timeout.
    LockTimeout {
        /// The lock file.
        path: PathBuf,
    },
    /// The file cannot be written (permissions, a read-only file system, an
    /// owner that cannot be kept, a value the file cannot hold).
    NotWritable {
        /// The file.
        path: PathBuf,
        /// Why.
        reason: String,
    },
    /// Another system error.
    Io {
        /// The file or directory the error is about.
        path: PathBuf,
        /// The error.
        source: io::Error,
    },
}

impl fmt::Display for WriteError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            WriteError::Conflict { path } => write!(
                f,
                "{} changed on disk; the change was not saved",
                path.display()
            ),
            WriteError::LockTimeout { path } => write!(
                f,
                "the settings lock {} is held by another program",
                path.display()
            ),
            WriteError::NotWritable { path, reason } => {
                write!(f, "{} cannot be written: {reason}", path.display())
            }
            WriteError::Io { path, source } => write!(f, "{}: {source}", path.display()),
        }
    }
}

impl std::error::Error for WriteError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            WriteError::Io { source, .. } => Some(source),
            _ => None,
        }
    }
}

fn io_error(path: &Path, source: io::Error) -> WriteError {
    WriteError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// Permission problems become [`WriteError::NotWritable`], the rest
/// [`WriteError::Io`].
fn classify(path: &Path, e: io::Error) -> WriteError {
    match e.kind() {
        io::ErrorKind::PermissionDenied | io::ErrorKind::ReadOnlyFilesystem => {
            WriteError::NotWritable {
                path: path.to_path_buf(),
                reason: e.to_string(),
            }
        }
        _ => io_error(path, e),
    }
}

/// Reads `path`; a missing file is `(false, [])`.
fn read_optional(path: &Path) -> Result<(bool, Vec<u8>), WriteError> {
    match fs::read(path) {
        Ok(bytes) => Ok((true, bytes)),
        Err(e) if e.kind() == io::ErrorKind::NotFound => Ok((false, Vec::new())),
        Err(e) => Err(io_error(path, e)),
    }
}

/// Creates `dir` and its missing parents with mode 0755 (under the umask).
pub(crate) fn create_dir_0755(dir: &Path) -> Result<(), WriteError> {
    if dir.is_dir() {
        return Ok(());
    }
    DirBuilder::new()
        .recursive(true)
        .mode(0o755)
        .create(dir)
        .map_err(|e| classify(dir, e))
}

/// The most symlinks followed while resolving one path.
const MAX_SYMLINKS: usize = 40;

/// `path` with every symlink resolved; a dangling link resolves to where it
/// points; a missing file to its directory's real path plus its name.
fn resolve_target(path: &Path) -> io::Result<PathBuf> {
    let mut current = std::path::absolute(path)?;
    for _ in 0..MAX_SYMLINKS {
        match fs::canonicalize(&current) {
            Ok(real) => return Ok(real),
            Err(e) if e.kind() == io::ErrorKind::NotFound => {}
            Err(e) => return Err(e),
        }
        let (Some(dir), Some(name)) = (current.parent(), current.file_name()) else {
            return Ok(current);
        };
        let dir = match fs::canonicalize(dir) {
            Ok(dir) => dir,
            // The directory is missing too: the path is what a write creates.
            Err(e) if e.kind() == io::ErrorKind::NotFound => return Ok(current),
            Err(e) => return Err(e),
        };
        let joined = dir.join(name);
        match fs::symlink_metadata(&joined) {
            Ok(meta) if meta.file_type().is_symlink() => {
                let link = fs::read_link(&joined)?;
                current = dir.join(link);
            }
            _ => return Ok(joined),
        }
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidInput,
        "too many levels of symbolic links",
    ))
}

/// A fresh temporary name next to the target: `.<name>.tmp-<pid>-<n>`.
fn temp_path(dir: &Path, name: &std::ffi::OsStr) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    let mut file = std::ffi::OsString::from(".");
    file.push(name);
    file.push(format!(".tmp-{}-{n}", std::process::id()));
    dir.join(file)
}

/// fsyncs a directory so that a rename in it is durable. Failures are only
/// logged: the data itself is already synced.
fn sync_dir(dir: &Path) {
    if let Err(e) = File::open(dir).and_then(|d| d.sync_all()) {
        log::warn!("cannot sync the directory {}: {e}", dir.display());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fnv1a_known_values() {
        assert_eq!(content_hash(b"").hash, 0xcbf2_9ce4_8422_2325);
        assert_eq!(content_hash(b"a").hash, 0xaf63_dc4c_8601_ec8c);
        assert_eq!(content_hash(b"foobar").hash, 0x8594_4171_f739_67e8);
        assert_eq!(content_hash(b"foobar").len, 6);
    }

    #[test]
    fn temp_names_are_hidden_and_unique() {
        let a = temp_path(Path::new("/x"), std::ffi::OsStr::new("f.lua"));
        let b = temp_path(Path::new("/x"), std::ffi::OsStr::new("f.lua"));
        assert_ne!(a, b);
        assert!(
            a.file_name()
                .unwrap()
                .to_str()
                .unwrap()
                .starts_with(".f.lua.tmp-")
        );
    }
}
