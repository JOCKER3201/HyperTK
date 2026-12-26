//! HyperTK, no upstream counterpart: native replacements for command lines
//! the QML shell ran in this crate's domain (hyper-shell-rust's
//! `docs/PORT-MAP.md`, section 3). Each one returns what the ported parser
//! of hyper-shell-logic expects, or the result that parser computed.
//!
//! | QML shell | here |
//! |---|---|
//! | `sh -c 'command -v "$1"'` (DiskUsage, NightLight, ScreenRecorder, ...) | [`crate::find_program`] |
//! | DockDefaults' `READ_SCRIPT` (mimeapps and terminal lists, desktop files' `MimeType`) | [`default_apps_scan`] |
//! | `childProcess.js` `REAP_SCRIPT` / `WRITE_SCRIPT` (PidFile.qml) | [`reap_pid_file`], [`write_pid_file`] |
//! | `df -P -k -l` (DiskUsage) | [`local_disks`] |

use std::cell::{Cell, RefCell};
use std::collections::BTreeMap;
use std::future::Future;
use std::io;
use std::os::fd::AsFd;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::task::{Poll, Waker};
use std::time::Duration;

use hypertk_core::{EventLoop, Interest, Signal, XdgDirs, sleep};
use rustix::process::{Pid, PidfdFlags, pidfd_open};

use crate::applications::{application_dirs, walk_applications};
use crate::files::write_atomic;
use crate::mimeapps::mimeapps_files;
use crate::terminals::terminal_list_files;

/// What DockDefaults' `READ_SCRIPT` printed, structured: the readable files
/// among `files` with their texts, and every `*.desktop` regular file under
/// each `<dir>/applications` (links followed) with its `MimeType` values
/// (split on `;`, trimmed, lowercased, empty dropped).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct DefaultAppsScan {
    pub files: BTreeMap<PathBuf, String>,
    /// `(path, mime types)`, by data directory in order, then path.
    pub desktop_files: Vec<(PathBuf, Vec<String>)>,
}

/// Reads [`crate::mimeapps::mimeapps_files`] and
/// [`crate::terminals::terminal_list_files`] and scans the data directories
/// (`$XDG_DATA_HOME`, `$XDG_DATA_DIRS`), synchronously (call it on a worker).
pub fn default_apps_scan(xdg: &XdgDirs, desktops: &[String]) -> DefaultAppsScan {
    let mut scan = DefaultAppsScan::default();
    let lists = mimeapps_files(xdg, desktops)
        .into_iter()
        .chain(terminal_list_files(xdg, desktops));
    for path in lists {
        // `[ -f ] && [ -r ]` and `cat`: a regular file that can be read.
        if !path.is_file() {
            continue;
        }
        if let Ok(bytes) = std::fs::read(&path) {
            scan.files
                .insert(path, String::from_utf8_lossy(&bytes).into_owned());
        }
    }
    for dir in application_dirs(xdg) {
        if !dir.is_dir() {
            continue;
        }
        let (mut files, _) = walk_applications(&dir);
        files.sort_by(|a, b| a.as_os_str().as_bytes().cmp(b.as_os_str().as_bytes()));
        for path in files {
            // `awk` prints nothing for a file it cannot read or that has no lines.
            let Ok(bytes) = std::fs::read(&path) else {
                continue;
            };
            if bytes.is_empty() {
                continue;
            }
            let text = String::from_utf8_lossy(&bytes);
            // The first line that starts with `MimeType=` (`^MimeType=`).
            let mime_types = text
                .split('\n')
                .find_map(|line| line.strip_prefix("MimeType="))
                .map(|list| {
                    list.split(';')
                        .map(|mime| mime.trim().to_lowercase())
                        .filter(|mime| !mime.is_empty())
                        .collect()
                })
                .unwrap_or_default();
            scan.desktop_files.push((path, mime_types));
        }
    }
    scan
}

/// `REAP_SCRIPT`: reads the pid file (first line the pid, second the extra
/// line), removes it in any case; when the pid's `/proc/<pid>/cmdline` has
/// `program`'s base name as the base name of its first or second word,
/// sends `signal` and waits up to 5 s (through a pidfd) for it to end.
/// Resolves to `Some(extra)` when it ended such a process, else `None`.
pub fn reap_pid_file(
    path: &Path,
    program: &str,
    signal: Signal,
) -> impl Future<Output = io::Result<Option<String>>> + 'static + use<> {
    let path = path.to_path_buf();
    let program = program.to_string();
    async move {
        // `[ -r "$f" ] || exit 0`
        let Ok(bytes) = std::fs::read(&path) else {
            return Ok(None);
        };
        let text = String::from_utf8_lossy(&bytes);
        let mut lines = text.split('\n');
        let pid = lines.next().unwrap_or_default();
        let extra = lines.next().unwrap_or_default().to_owned();
        // The file goes in any case.
        let _ = std::fs::remove_file(&path);
        // `case $pid in "" | *[!0-9]*) exit 0 ;; esac`
        if pid.is_empty() || !pid.bytes().all(|byte| byte.is_ascii_digit()) {
            return Ok(None);
        }
        let Some(raw) = pid.parse::<i32>().ok().and_then(Pid::from_raw) else {
            return Ok(None);
        };
        // The pidfd first, so that the process checked is the process signalled.
        let Ok(pidfd) = pidfd_open(raw, PidfdFlags::empty()) else {
            return Ok(None);
        };
        let Ok(cmdline) = std::fs::read(format!("/proc/{pid}/cmdline")) else {
            return Ok(None);
        };
        if !runs_program(&cmdline, &program) {
            return Ok(None);
        }
        let Some(number) = rustix::process::Signal::from_named_raw(signal.number()) else {
            return Ok(None);
        };
        // `kill -s "$sig" "$pid" || exit 0`
        if rustix::process::pidfd_send_signal(&pidfd, number).is_err() {
            return Ok(None);
        }
        wait_for_exit(&pidfd, REAP_WAIT).await?;
        Ok(Some(extra))
    }
}

/// `/proc/<pid>/cmdline` names the program as its first or second word,
/// compared by base name (a script's process runs its interpreter first).
fn runs_program(cmdline: &[u8], program: &str) -> bool {
    let base = |word: &[u8]| -> Vec<u8> {
        word.rsplit(|byte| *byte == b'/')
            .next()
            .unwrap_or_default()
            .to_vec()
    };
    let wanted = base(program.as_bytes());
    cmdline
        .split(|byte| *byte == 0)
        .take(2)
        .filter(|word| !word.is_empty())
        .any(|word| base(word) == wanted)
}

/// Waits until the process behind `pidfd` has ended or `limit` has passed
/// (the script's `kill -0` loop of 50 times 0.1 s).
async fn wait_for_exit(pidfd: &std::os::fd::OwnedFd, limit: Duration) -> io::Result<()> {
    let event_loop = EventLoop::current()
        .ok_or_else(|| io::Error::other("reaping needs a running event loop"))?;
    let ended = Rc::new(Cell::new(false));
    let waker: Rc<RefCell<Option<Waker>>> = Rc::new(RefCell::new(None));
    let (flag, slot) = (Rc::clone(&ended), Rc::clone(&waker));
    let _registration = event_loop.add_fd(pidfd.as_fd(), Interest::READABLE, move |_| {
        flag.set(true);
        if let Some(waker) = slot.borrow_mut().take() {
            waker.wake();
        }
    })?;
    let mut timeout = Box::pin(sleep(limit));
    std::future::poll_fn(|context| {
        if ended.get() || timeout.as_mut().poll(context).is_ready() {
            return Poll::Ready(());
        }
        *waker.borrow_mut() = Some(context.waker().clone());
        Poll::Pending
    })
    .await;
    Ok(())
}

/// How long [`reap_pid_file`] waits for the process to end.
pub const REAP_WAIT: Duration = Duration::from_secs(5);

/// `WRITE_SCRIPT`: `Some(pid)` writes `"<pid>\n<extra>\n"` atomically
/// (newlines in `extra` become spaces; the parent directory is created,
/// mode 0700); `None` removes the file (absent is fine).
pub fn write_pid_file(path: &Path, pid: Option<u32>, extra: &str) -> io::Result<()> {
    let Some(pid) = pid else {
        return match std::fs::remove_file(path) {
            Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
            _ => Ok(()),
        };
    };
    if let Some(dir) = path.parent().filter(|dir| !dir.as_os_str().is_empty()) {
        use std::os::unix::fs::DirBuilderExt;
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(dir)?;
    }
    let extra = extra.replace('\n', " ");
    write_atomic(path, format!("{pid}\n{extra}\n").as_bytes())
}

/// One local disk, as hyper-shell-logic's `core::disk_usage::Mount` holds it.
#[derive(Clone, Debug, PartialEq)]
pub struct Disk {
    /// The device (`/dev/nvme0n1p2`).
    pub filesystem: String,
    /// Bytes: `f_blocks * f_frsize`.
    pub size: f64,
    /// Bytes: `(f_blocks - f_bfree) * f_frsize`.
    pub used: f64,
    /// Bytes: `f_bavail * f_frsize`.
    pub available: f64,
    /// df's capacity: `ceil(used * 100 / (used + available))`, 0 when both are 0.
    pub percent: f64,
    /// The mount point (octal escapes of `/proc/self/mounts` decoded).
    pub mount: String,
}

/// `df -P -k -l` as `parse_df` reduces it: the mounts of
/// `/proc/self/mounts` whose source is a `/dev/` path but not `/dev/loop*`,
/// with `statvfs` sizes (size > 0), each device once at its shortest mount
/// point, in the order the devices first appear. Synchronous (a worker).
pub fn local_disks() -> io::Result<Vec<Disk>> {
    let mounts = std::fs::read("/proc/self/mounts")?;
    Ok(disks_of(&String::from_utf8_lossy(&mounts), |mount| {
        rustix::fs::statvfs(mount).ok().map(|stat| {
            let unit = stat.f_frsize as f64;
            (
                stat.f_blocks as f64 * unit,
                stat.f_bfree as f64 * unit,
                stat.f_bavail as f64 * unit,
            )
        })
    }))
}

/// The disks of a `/proc/self/mounts` text; `sizes` gives a mount point's
/// `(total, free, available)` bytes.
fn disks_of(mounts: &str, sizes: impl Fn(&str) -> Option<(f64, f64, f64)>) -> Vec<Disk> {
    let length = |text: &str| text.encode_utf16().count();
    let mut disks: Vec<Disk> = Vec::new();
    for line in mounts.lines() {
        let mut fields = line.split(' ');
        let (Some(source), Some(mount)) = (fields.next(), fields.next()) else {
            continue;
        };
        let (source, mount) = (unescape_mount(source), unescape_mount(mount));
        if !source.starts_with("/dev/") || source.starts_with("/dev/loop") {
            continue;
        }
        let Some((total, free, available)) = sizes(&mount) else {
            continue;
        };
        if total <= 0.0 {
            continue;
        }
        let used = total - free;
        let percent = if used + available > 0.0 {
            (used * 100.0 / (used + available)).ceil()
        } else {
            0.0
        };
        let disk = Disk {
            filesystem: source,
            size: total,
            used,
            available,
            percent,
            mount,
        };
        match disks
            .iter()
            .position(|known| known.filesystem == disk.filesystem)
        {
            None => disks.push(disk),
            Some(at) if length(&disk.mount) < length(&disks[at].mount) => disks[at] = disk,
            Some(_) => {}
        }
    }
    disks
}

/// Decodes the `\040` style octal escapes of `/proc/self/mounts` fields.
fn unescape_mount(field: &str) -> String {
    let bytes = field.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let octal = |offset: usize| {
            bytes
                .get(at + offset)
                .filter(|digit| (b'0'..=b'7').contains(digit))
                .map(|digit| u32::from(digit - b'0'))
        };
        match (bytes[at], octal(1), octal(2), octal(3)) {
            (b'\\', Some(a), Some(b), Some(c)) => {
                decoded.push(((a << 6) | (b << 3) | c) as u8);
                at += 4;
            }
            (byte, ..) => {
                decoded.push(byte);
                at += 1;
            }
        }
    }
    String::from_utf8_lossy(&decoded).into_owned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn mount_fields_are_unescaped() {
        assert_eq!(unescape_mount("/mnt/my\\040disk"), "/mnt/my disk");
        assert_eq!(unescape_mount("/a\\011b\\012c\\134d"), "/a\tb\nc\\d");
        // Not an escape: too few digits, a digit above 7.
        assert_eq!(unescape_mount("/x\\04"), "/x\\04");
        assert_eq!(unescape_mount("/x\\089"), "/x\\089");
        assert_eq!(unescape_mount("/plain"), "/plain");
    }

    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;

    #[test]
    fn disks_follow_the_rules_of_parse_df() {
        let mounts = "\
sysfs /sys sysfs rw 0 0
/dev/loop3 /snap/core snap ro 0 0
/dev/nvme0n1p2 /srv/sub btrfs rw 0 0
/dev/sda1 /mnt/my\\040disk ext4 rw 0 0
/dev/nvme0n1p2 / btrfs rw 0 0
/dev/nvme0n1p2 /data/long/name btrfs rw 0 0
/dev/empty /mnt/empty ext4 rw 0 0
/dev/gone /mnt/gone ext4 rw 0 0
tmpfs /tmp tmpfs rw 0 0
";
        let sizes = |mount: &str| match mount {
            "/mnt/empty" => Some((0.0, 0.0, 0.0)),
            "/mnt/gone" => None,
            "/mnt/my disk" => Some((10.0 * GIB, 4.0 * GIB, 3.0 * GIB)),
            _ => Some((100.0 * GIB, 60.0 * GIB, 30.0 * GIB)),
        };
        let disks = disks_of(mounts, sizes);
        let devices: Vec<(&str, &str)> = disks
            .iter()
            .map(|disk| (disk.filesystem.as_str(), disk.mount.as_str()))
            .collect();
        // Devices in the order they first appear, each at its shortest mount
        // point; loop devices, other sources, empty and unreadable ones left out.
        assert_eq!(
            devices,
            [("/dev/nvme0n1p2", "/"), ("/dev/sda1", "/mnt/my disk")]
        );
        // used = total - free; capacity rounds used / (used + available) up.
        let root = &disks[0];
        assert_eq!(root.size, 100.0 * GIB);
        assert_eq!(root.used, 40.0 * GIB);
        assert_eq!(root.available, 30.0 * GIB);
        assert_eq!(root.percent, 58.0);
        assert_eq!(disks[1].percent, 67.0);
    }

    #[test]
    fn capacity_of_an_empty_filesystem_is_zero() {
        let disks = disks_of("/dev/x /x ext4 rw 0 0\n", |_| Some((1.0, 1.0, 0.0)));
        assert_eq!(disks[0].percent, 0.0);
    }
}
