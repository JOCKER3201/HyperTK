//! HyperTK, no upstream counterpart: reading the database stack.

use std::collections::BTreeSet;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::unix::fs::{DirBuilderExt, FileExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use hypertk_gvariant::Variant;
use hypertk_gvdb::GvdbFile;

use crate::paths::DconfPaths;
use crate::profile::{DbSource, Profile};
use crate::value;

/// Whether `s` is a dconf key (`/` first, no `//`, not ending in `/`).
pub fn is_key(s: &str) -> bool {
    s.starts_with('/') && !s.ends_with('/') && !s.contains("//")
}

/// Whether `s` is a dconf directory (`/` first and last, no `//`).
pub fn is_dir(s: &str) -> bool {
    s.starts_with('/') && s.ends_with('/') && !s.contains("//")
}

/// A key or a directory.
pub fn is_path(s: &str) -> bool {
    s.starts_with('/') && !s.contains("//")
}

/// What a mapped file was, to notice a replacement without a flag.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
struct Identity {
    dev: u64,
    ino: u64,
    size: u64,
    mtime: i64,
    mtime_nsec: i64,
}

impl Identity {
    fn of(path: &Path) -> Option<Identity> {
        let meta = fs::metadata(path).ok()?;
        Some(Identity {
            dev: meta.dev(),
            ino: meta.ino(),
            size: meta.size(),
            mtime: meta.mtime(),
            mtime_nsec: meta.mtime_nsec(),
        })
    }
}

/// One database of the stack.
struct Database {
    path: PathBuf,
    /// The invalidation flag (user and service databases).
    flag_path: Option<PathBuf>,
    flag: Option<File>,
    file: Option<GvdbFile>,
    identity: Option<Identity>,
}

impl Database {
    fn new(path: PathBuf, flag_path: Option<PathBuf>) -> Database {
        let mut db = Database {
            path,
            flag_path,
            flag: None,
            file: None,
            identity: None,
        };
        db.open();
        db
    }

    /// (Re-)opens the flag first, then the database, so that a change made
    /// in between sets the new flag and is seen on the next refresh.
    fn open(&mut self) {
        self.flag = self.flag_path.as_deref().and_then(open_flag);
        self.identity = Identity::of(&self.path);
        self.file = match GvdbFile::open(&self.path) {
            Ok(file) => Some(file),
            Err(e) => {
                if e.kind() != io::ErrorKind::NotFound {
                    log::warn!("dconf: cannot open {}: {e}", self.path.display());
                }
                None
            }
        };
    }

    /// Whether the database must be re-mapped: its flag is set, or the file
    /// was replaced, created or removed. Without a flag file (no runtime
    /// directory yet) it tries to open one.
    fn stale(&self) -> bool {
        let flagged = match &self.flag {
            Some(flag) => {
                let mut byte = [0u8; 1];
                matches!(flag.read_at(&mut byte, 0), Ok(1) if byte[0] != 0)
            }
            None => false,
        };
        flagged || Identity::of(&self.path) != self.identity
    }

    fn value(&self, key: &str) -> Option<Variant> {
        value::decode(self.file.as_ref()?.root().value(key)?)
    }

    fn locked(&self, key: &str) -> bool {
        self.file
            .as_ref()
            .and_then(|f| f.root().table(".locks"))
            .is_some_and(|locks| locks.has(key))
    }

    fn locks(&self) -> Vec<String> {
        self.file
            .as_ref()
            .and_then(|f| f.root().table(".locks"))
            .map(|locks| locks.names())
            .unwrap_or_default()
    }

    fn list(&self, dir: &str) -> Vec<String> {
        self.file
            .as_ref()
            .and_then(|f| f.root().list(dir))
            .unwrap_or_default()
    }
}

/// Opens (creating it when missing) the one-byte invalidation flag file.
fn open_flag(path: &Path) -> Option<File> {
    if let Some(dir) = path.parent() {
        let _ = fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir);
    }
    let file = OpenOptions::new()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(0o600)
        .open(path)
        .ok()?;
    if file.metadata().ok()?.len() == 0 {
        file.write_at(&[0], 0).ok()?;
    }
    Some(file)
}

/// Reads a profile's databases. Reads are memory reads of the mapped files;
/// a missing database is empty. `Send`.
pub struct Engine {
    profile: Profile,
    databases: Vec<Database>,
    /// Whether `databases[0]` is the writable user database.
    has_user: bool,
}

impl Engine {
    /// Opens the databases of `profile`.
    pub fn new(profile: Profile, paths: DconfPaths) -> io::Result<Engine> {
        let databases = profile
            .sources
            .iter()
            .map(|source| match source {
                DbSource::User(name) | DbSource::Service(name) => {
                    Database::new(paths.user_db(name), Some(paths.shm_flag(name)))
                }
                DbSource::System(name) => Database::new(paths.system_db(name), None),
                DbSource::File(path) => Database::new(path.clone(), None),
            })
            .collect();
        let has_user = matches!(profile.sources.first(), Some(DbSource::User(_)));
        Ok(Engine {
            profile,
            databases,
            has_user,
        })
    }

    /// The profile.
    pub fn profile(&self) -> &Profile {
        &self.profile
    }

    /// The index of the top-most database that `key` may be read from.
    fn first_readable(&self, key: &str) -> usize {
        self.databases
            .iter()
            .rposition(|db| db.locked(key))
            .unwrap_or(0)
    }

    /// Whether a system database locks `key`.
    pub(crate) fn is_locked(&self, key: &str) -> bool {
        self.databases.iter().any(|db| db.locked(key))
    }

    /// The value of a key: the top-most database that has it, except that a
    /// key locked in a system database is read from the databases below the
    /// lock only.
    pub fn read(&self, key: &str) -> Option<Variant> {
        if !is_key(key) {
            return None;
        }
        let start = self.first_readable(key);
        self.databases[start..].iter().find_map(|db| db.value(key))
    }

    /// The value in the writable database only.
    pub fn read_user(&self, key: &str) -> Option<Variant> {
        if !self.has_user || !is_key(key) {
            return None;
        }
        self.databases[0].value(key)
    }

    /// The value ignoring the writable database (the system default).
    pub fn read_default(&self, key: &str) -> Option<Variant> {
        if !is_key(key) {
            return None;
        }
        let skip = usize::from(self.has_user);
        let start = self.first_readable(key).max(skip);
        self.databases
            .get(start..)?
            .iter()
            .find_map(|db| db.value(key))
    }

    /// The names directly under `dir` in all databases (keys as names,
    /// directories with a trailing `/`), sorted, without duplicates.
    pub fn list(&self, dir: &str) -> Vec<String> {
        if !is_dir(dir) {
            return Vec::new();
        }
        let names: BTreeSet<String> = self.databases.iter().flat_map(|db| db.list(dir)).collect();
        names.into_iter().collect()
    }

    /// Whether `key` can be written: the profile has a user database and no
    /// system database locks the key.
    pub fn is_writable(&self, key: &str) -> bool {
        self.has_user && is_path(key) && !self.is_locked(key)
    }

    /// The locked keys under `dir`.
    pub fn list_locks(&self, dir: &str) -> Vec<String> {
        if !is_path(dir) {
            return Vec::new();
        }
        let locks: BTreeSet<String> = self
            .databases
            .iter()
            .flat_map(|db| db.locks())
            .filter(|key| {
                if is_dir(dir) {
                    key.starts_with(dir)
                } else {
                    key == dir
                }
            })
            .collect();
        locks.into_iter().collect()
    }

    /// Re-maps the databases whose invalidation flag is set (or that were
    /// missing and exist now). Returns whether anything was re-mapped.
    pub fn refresh(&mut self) -> bool {
        let mut changed = false;
        for db in &mut self.databases {
            if db.stale() {
                db.open();
                changed = true;
            } else if db.flag.is_none() && db.flag_path.is_some() {
                db.flag = db.flag_path.as_deref().and_then(open_flag);
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn path_predicates() {
        assert!(is_key("/a"));
        assert!(is_key("/a/b"));
        assert!(!is_key("/"));
        assert!(!is_key("/a/"));
        assert!(!is_key("a"));
        assert!(!is_key("/a//b"));
        assert!(!is_key(""));
        assert!(is_dir("/"));
        assert!(is_dir("/a/b/"));
        assert!(!is_dir("/a"));
        assert!(!is_dir("//"));
        assert!(is_path("/a"));
        assert!(is_path("/a/"));
        assert!(!is_path("a/"));
        assert!(!is_path(""));
    }

    fn assert_send<T: Send>() {}

    #[test]
    fn engine_is_send() {
        assert_send::<Engine>();
    }
}
