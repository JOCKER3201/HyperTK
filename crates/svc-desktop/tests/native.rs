//! HyperTK, no upstream counterpart: the native replacements of the shell's
//! command lines, checked against the system's own tools.

mod common;

use std::collections::BTreeMap;
use std::os::unix::fs::PermissionsExt;
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use common::{TEST_PATH, scratch, watchdog, write};
use hypertk_core::{EventLoop, Signal};
use hypertk_svc_desktop::native::{local_disks, reap_pid_file, write_pid_file};

// Pid files

#[test]
fn pid_files_are_written_whole() {
    let dir = scratch("native-pidfile");
    let path = dir.join("nested/dir/recorder.pid");
    write_pid_file(&path, Some(4242), "/videos/out.mkv").unwrap();
    assert_eq!(
        std::fs::read_to_string(&path).unwrap(),
        "4242\n/videos/out.mkv\n"
    );
    // The directory is created with mode 0700; no temporary file is left.
    let parent = path.parent().unwrap();
    let mode = std::fs::metadata(parent).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);
    assert_eq!(std::fs::read_dir(parent).unwrap().count(), 1);
    // Newlines of the extra line become spaces.
    write_pid_file(&path, Some(7), "a\nb\nc").unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "7\na b c\n");
    write_pid_file(&path, Some(8), "").unwrap();
    assert_eq!(std::fs::read_to_string(&path).unwrap(), "8\n\n");
    // `None` removes the file; an absent file is fine.
    write_pid_file(&path, None, "").unwrap();
    assert!(!path.exists());
    write_pid_file(&path, None, "").unwrap();
}

/// Starts a child the way the crate does: the loop blocks SIGTERM in the
/// test's thread, and a child that inherits the mask cannot be stopped.
fn start(command: &mut Command) -> Child {
    command
        .env_clear()
        .env("PATH", TEST_PATH)
        .stdin(Stdio::null());
    hypertk_core::reset_mask_in_child(command);
    command.spawn().unwrap()
}

fn sleeper() -> Child {
    start(Command::new("sleep").arg("60"))
}

fn reap(event_loop: &EventLoop, path: &std::path::Path, program: &str) -> Option<String> {
    let future = reap_pid_file(path, program, Signal::Term);
    event_loop.block_on(future).unwrap().unwrap()
}

#[test]
fn reaping_a_pid_file_ends_the_process_it_names() {
    let dir = scratch("native-reap");
    let path = dir.join("sleeper.pid");
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let mut child = sleeper();
    write_pid_file(&path, Some(child.id()), "the extra line").unwrap();
    let start = Instant::now();
    // The program's base name is compared with the command line's first word.
    let extra = reap(&event_loop, &path, "/usr/bin/sleep");
    assert_eq!(extra.as_deref(), Some("the extra line"));
    assert!(start.elapsed() < Duration::from_secs(4));
    // The file is removed, and the process got SIGTERM.
    assert!(!path.exists());
    let status = child.wait().unwrap();
    assert_eq!(
        std::os::unix::process::ExitStatusExt::signal(&status),
        Some(15)
    );
}

#[test]
fn the_program_may_be_the_second_word_of_the_command_line() {
    let dir = scratch("native-reap-second");
    let path = dir.join("script.pid");
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    // A script's process runs its interpreter: `sh /some/dir/my-script 60`.
    let script = dir.join("my-script");
    write(&script, "while :; do sleep 1; done\n");
    let mut child = start(Command::new("sh").arg(&script));
    // Let it exec the interpreter and keep its command line.
    std::thread::sleep(Duration::from_millis(200));
    write_pid_file(&path, Some(child.id()), "x").unwrap();
    assert_eq!(reap(&event_loop, &path, "my-script").as_deref(), Some("x"));
    child.wait().unwrap();
}

#[test]
fn a_process_that_does_not_match_is_left_alone() {
    let dir = scratch("native-reap-mismatch");
    let path = dir.join("other.pid");
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let mut child = sleeper();
    write_pid_file(&path, Some(child.id()), "extra").unwrap();
    assert_eq!(reap(&event_loop, &path, "wf-recorder"), None);
    // The file goes in any case; the process lives on.
    assert!(!path.exists());
    assert!(child.try_wait().unwrap().is_none());
    child.kill().unwrap();
    child.wait().unwrap();
}

#[test]
fn bad_pid_files_reap_nothing() {
    let dir = scratch("native-reap-bad");
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    let path = dir.join("x.pid");
    // No file: nothing, and nothing created.
    assert_eq!(reap(&event_loop, &path, "sleep"), None);
    // Not a number, empty, a number with other characters, zero, a pid that
    // is not running: nothing, and the file is removed.
    let mut finished = start(&mut Command::new("true"));
    finished.wait().unwrap();
    let stale = format!("{}\nextra\n", finished.id());
    for content in [
        "abc\nx\n",
        "\nx\n",
        "",
        "12 34\nx\n",
        "-5\nx\n",
        "0\nx\n",
        "99999999999999999999\nx\n",
        stale.as_str(),
    ] {
        write(&path, content);
        assert_eq!(reap(&event_loop, &path, "sleep"), None, "{content:?}");
        assert!(!path.exists(), "{content:?}");
    }
}

#[test]
fn a_process_that_ignores_the_signal_is_waited_for_up_to_five_seconds() {
    let dir = scratch("native-reap-stubborn");
    let path = dir.join("stubborn.pid");
    let event_loop = EventLoop::new().unwrap();
    let _guard = watchdog(&event_loop);
    // `sleep` started with SIGTERM ignored (the disposition survives `exec`).
    let mut child = start(Command::new("sh").args(["-c", "trap '' TERM; exec sleep 60"]));
    std::thread::sleep(Duration::from_millis(300));
    write_pid_file(&path, Some(child.id()), "e").unwrap();
    let start = Instant::now();
    // The script prints "ended" after the wait whatever the outcome.
    assert_eq!(reap(&event_loop, &path, "sleep").as_deref(), Some("e"));
    let waited = start.elapsed();
    assert!(waited >= Duration::from_millis(4900), "{waited:?}");
    assert!(waited < Duration::from_secs(8), "{waited:?}");
    assert!(child.try_wait().unwrap().is_none());
    child.kill().unwrap();
    child.wait().unwrap();
}

// Disks

/// What `parse_df` of the QML shell's logic makes of `df -P -k -l`
/// (restated): `/dev/` sources that are not loop devices, one per device at
/// its shortest mount point, in the order they first appear, sizes in bytes.
#[derive(Debug, PartialEq)]
struct DfDisk {
    filesystem: String,
    size: f64,
    used: f64,
    available: f64,
    percent: f64,
    mount: String,
}

fn df() -> Option<Vec<DfDisk>> {
    let df = hypertk_svc_desktop::find_program("df")?;
    let output = Command::new(df)
        .args(["-P", "-k", "-l"])
        .env_clear()
        .env("PATH", TEST_PATH)
        .env("LC_ALL", "C")
        .output()
        .ok()?;
    let text = String::from_utf8(output.stdout).ok()?;
    let mut disks: Vec<DfDisk> = Vec::new();
    for line in text.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();
        if fields.len() < 6 {
            continue;
        }
        let filesystem = fields[0];
        if !filesystem.starts_with("/dev/") || filesystem.starts_with("/dev/loop") {
            continue;
        }
        let number = |field: &str| field.parse::<f64>().unwrap() * 1024.0;
        let size = number(fields[1]);
        if size <= 0.0 {
            continue;
        }
        let disk = DfDisk {
            filesystem: filesystem.to_owned(),
            size,
            used: number(fields[2]),
            available: number(fields[3]),
            percent: fields[4].trim_end_matches('%').parse().unwrap(),
            mount: fields[5..].join(" "),
        };
        match disks
            .iter()
            .position(|known| known.filesystem == filesystem)
        {
            None => disks.push(disk),
            Some(at)
                if disk.mount.encode_utf16().count() < disks[at].mount.encode_utf16().count() =>
            {
                disks[at] = disk;
            }
            Some(_) => {}
        }
    }
    Some(disks)
}

fn close(a: f64, b: f64) -> bool {
    // The blocks written between the two reads, and df's rounding to 1 KiB.
    (a - b).abs() <= a.max(b) * 0.01 + 1024.0 * 1024.0
}

#[test]
fn local_disks_match_df() {
    let Some(expected) = df() else {
        eprintln!("skipped: df is not available");
        return;
    };
    let disks = local_disks().unwrap();
    // Same devices in the same order, at the same mount points. A mount
    // point that exists twice with the same name length may differ by which
    // is first, so compare the sets by device and length of the mount name.
    let ours: Vec<&str> = disks.iter().map(|disk| disk.filesystem.as_str()).collect();
    let theirs: Vec<&str> = expected
        .iter()
        .map(|disk| disk.filesystem.as_str())
        .collect();
    assert_eq!(ours, theirs);
    let by_device: BTreeMap<&str, &hypertk_svc_desktop::native::Disk> = disks
        .iter()
        .map(|disk| (disk.filesystem.as_str(), disk))
        .collect();
    for want in &expected {
        let got = by_device[want.filesystem.as_str()];
        assert_eq!(
            got.mount.encode_utf16().count(),
            want.mount.encode_utf16().count(),
            "{}: {} against {}",
            want.filesystem,
            got.mount,
            want.mount
        );
        assert!(
            close(got.size, want.size),
            "{}: size {} against {}",
            want.filesystem,
            got.size,
            want.size
        );
        assert!(
            close(got.used, want.used),
            "{}: used {} against {}",
            want.filesystem,
            got.used,
            want.used
        );
        assert!(
            close(got.available, want.available),
            "{}: available {} against {}",
            want.filesystem,
            got.available,
            want.available
        );
        assert!(
            (got.percent - want.percent).abs() <= 1.0 + 1.0,
            "{}: {}% against {}%",
            want.filesystem,
            got.percent,
            want.percent
        );
        assert!(got.size > 0.0 && got.used <= got.size);
    }
}
