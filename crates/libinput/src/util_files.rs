// Ported from libinput 1.31.3 (MIT):
//   src/util-files.h
//   src/util-files.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `int` results (0 or a negative errno) are `Result<(), Errno>`; `char **` lists are `Vec<String>` and the
// PORT: count out-parameter is the length.
// PORT: nothing in the port calls these helpers (upstream uses them for the Lua plugin directories and the tools);
// PORT: they exist for the upstream tests of `test-utils.c`.

use std::sync::atomic::{AtomicU32, Ordering};

use rustix::fs::{Dir, Mode, OFlags};
use rustix::io::Errno;

use crate::libinput_versionsort::libinput_strverscmp;
use crate::util_strings::strendswith;

/// Equivalent of `dirname(3)` for the paths `mkdir_p` sees: the parent of `dir`, with trailing slashes removed.
fn dirname(dir: &str) -> &str {
    let trimmed = dir.trim_end_matches('/');
    if trimmed.is_empty() {
        // "/" and "//" are their own parent
        return if dir.starts_with('/') { "/" } else { "." };
    }
    match trimmed.rfind('/') {
        None => ".",
        Some(i) => {
            let parent = trimmed[..i].trim_end_matches('/');
            if parent.is_empty() { "/" } else { parent }
        }
    }
}

/// Creates `dir` and all missing parents with mode 0755. An existing directory is not an error.
pub fn mkdir_p(dir: &str) -> Result<(), Errno> {
    if dir == "/" {
        return Ok(());
    }
    // PORT: a relative path without a slash ends the recursion at "."; upstream's dirname() loop would never end
    if dir == "." || dir.is_empty() {
        return Ok(());
    }

    let parent = dirname(dir);
    mkdir_p(parent)?;

    match rustix::fs::mkdir(dir, Mode::from_raw_mode(0o755)) {
        Err(Errno::EXIST) => Ok(()),
        other => other,
    }
}

/// Removes the directory `dir` and everything below it.
pub fn rmdir_r(dir: &str) -> Result<(), Errno> {
    let fd = rustix::fs::open(
        dir,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    )?;
    let d = Dir::new(fd)?;

    let mut rc = Ok(());
    for entry in d {
        if rc.is_err() {
            break;
        }
        let entry = entry?;
        let name = String::from_utf8_lossy(entry.file_name().to_bytes()).into_owned();
        if name == "." || name == ".." {
            continue;
        }

        let path = format!("{dir}/{name}");

        // PORT: lstat instead of stat, so a symlink to a directory is unlinked and never followed
        let st = rustix::fs::lstat(path.as_str())?;
        if rustix::fs::FileType::from_raw_mode(st.st_mode as _) == rustix::fs::FileType::Directory {
            rc = rmdir_r(&path);
        } else {
            rc = rustix::fs::unlink(path.as_str());
        }
    }
    if let Err(e) = rustix::fs::rmdir(dir) {
        rc = Err(e);
    }

    rc
}

/// A temporary directory that is removed with its contents when dropped.
#[derive(Debug)]
pub struct Tmpdir {
    pub path: String,
}

impl Drop for Tmpdir {
    fn drop(&mut self) {
        // String check so we can't accidentally rm -rf
        if self.path.contains("tmpdir-") {
            let _ = rmdir_r(&self.path);
        }
    }
}

static TMPDIR_COUNTER: AtomicU32 = AtomicU32::new(0);

/// `mkdtemp(3)` for a `<basedir>/tmpdir-XXXXXX` template. Returns `None` if no directory could be created.
// PORT: the six random characters come from the process id, a counter and the clock; `mkdir` with mode 0700
// PORT: and a retry on EEXIST gives the same guarantee as `mkdtemp`.
fn mkdtemp(basedir: &str) -> Option<String> {
    use std::os::unix::fs::DirBuilderExt;

    const CHARS: &[u8] = b"abcdefghijklmnopqrstuvwxyzABCDEFGHIJKLMNOPQRSTUVWXYZ0123456789";
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map_or(0, |d| d.subsec_nanos() as u64);

    for attempt in 0..100u64 {
        let mut seed = (std::process::id() as u64) << 32
            | TMPDIR_COUNTER.fetch_add(1, Ordering::Relaxed) as u64
                ^ nanos.wrapping_mul(0x9e37_79b9_7f4a_7c15)
                ^ attempt.wrapping_mul(0x2545_f491_4f6c_dd1d);
        let mut suffix = String::new();
        for _ in 0..6 {
            seed = seed
                .wrapping_mul(6364136223846793005)
                .wrapping_add(1442695040888963407);
            suffix.push(CHARS[((seed >> 33) as usize) % CHARS.len()] as char);
        }
        let path = format!("{basedir}/tmpdir-{suffix}");
        match std::fs::DirBuilder::new().mode(0o700).create(&path) {
            Ok(()) => return Some(path),
            Err(e) if e.kind() == std::io::ErrorKind::AlreadyExists => continue,
            Err(_) => return None,
        }
    }
    None
}

/// Creates a temporary directory in `basedir`, or in the system's temporary directory if there is none.
// PORT: upstream's default base directory is the literal "/tmp"; here it is std's `temp_dir()`
pub fn tmpdir_create(basedir: Option<&str>) -> Option<Tmpdir> {
    let default = std::env::temp_dir();
    let base = basedir
        .map(str::to_owned)
        .unwrap_or_else(|| default.to_string_lossy().into_owned());
    let path = mkdtemp(base.trim_end_matches('/'))?;
    Some(Tmpdir { path })
}

struct File {
    name: String,
    directory: String,
}

/// Returns all files in the given directory that end with the given suffix, in version order of their names.
fn filenames(directory: &str, suffix: &str) -> Vec<File> {
    let mut files = Vec::new();

    let Ok(fd) = rustix::fs::open(
        directory,
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    ) else {
        return files;
    };
    let Ok(dir) = Dir::new(fd) else {
        return files;
    };

    let mut names: Vec<String> = dir
        .filter_map(Result::ok)
        .map(|e| String::from_utf8_lossy(e.file_name().to_bytes()).into_owned())
        .collect();
    // scandir(directory, &namelist, NULL, versionsort)
    names.sort_by(|a, b| libinput_strverscmp(a, b).cmp(&0));

    for name in names {
        if !strendswith(&name, suffix) {
            continue;
        }
        files.push(File {
            name,
            directory: directory.to_owned(),
        });
    }
    files
}

/// In the list of directories search for files with the given suffix and return a filename-ordered list of
/// those full paths.
///
/// The directories are given in descending priority order. Any file with a given filename shadows the same
/// file in another directory of lower sorting order.
pub fn list_files(directories: Option<&[&str]>, suffix: &str) -> Vec<String> {
    let mut files: Vec<File> = Vec::new();

    let Some(directories) = directories else {
        return Vec::new();
    };

    for d in directories {
        let mut new_files = filenames(d, suffix);

        for old_file in &files {
            if let Some(i) = new_files.iter().position(|f| f.name == old_file.name) {
                new_files.remove(i);
            }
        }
        files.append(&mut new_files);
    }

    files.sort_by(|a, b| libinput_strverscmp(&a.name, &b.name).cmp(&0));

    files
        .into_iter()
        .map(|f| format!("{}/{}", f.directory, f.name))
        .collect()
}
