//! HyperTK, no upstream counterpart: what the tests of `hypertk-svc-pam`
//! share: the fake libpam (built here with the toolchain's `rustc`), script
//! directories, the fake's transcript, a watchdog and an event collector.

// Each test binary uses a different part of this module.
#![allow(dead_code)]

use std::cell::RefCell;
use std::fs::{self, File};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::OnceLock;
use std::sync::mpsc;
use std::time::{Duration, Instant};

use hypertk_core::EventLoop;
use hypertk_svc_pam::{Conversation, Event, Library, Outcome, Subscription};

/// A build of the fake libpam (`docs/api/hypertk-svc-pam.md`, section 5).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Variant {
    /// Every symbol.
    Full,
    /// No `pam_start_confdir`.
    NoConfdir,
    /// No `pam_setcred`.
    NoSetcred,
}

impl Variant {
    fn name(self) -> &'static str {
        match self {
            Variant::Full => "full",
            Variant::NoConfdir => "no_confdir",
            Variant::NoSetcred => "no_setcred",
        }
    }

    fn cfg(self) -> Option<&'static str> {
        match self {
            Variant::Full => None,
            Variant::NoConfdir => Some("fake_pam_no_confdir"),
            Variant::NoSetcred => Some("fake_pam_no_setcred"),
        }
    }
}

/// Everything the tests write lives under here.
pub fn tmp_root() -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
}

/// The scripts directory a plain `pam_start` of the fake reads.
pub fn default_script_dir() -> PathBuf {
    tmp_root().join("fake-libpam").join("default-scripts")
}

fn fake_source() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fake_libpam/lib.rs")
}

/// The toolchain's `rustc`: the file next to `$CARGO`, else `rustc` on
/// `PATH`.
fn rustc() -> PathBuf {
    std::env::var_os("CARGO")
        .map(PathBuf::from)
        .and_then(|cargo| cargo.parent().map(|dir| dir.join("rustc")))
        .filter(|rustc| rustc.is_file())
        .unwrap_or_else(|| PathBuf::from("rustc"))
}

/// Holds an exclusive `flock` on a file until dropped.
struct BuildLock(File);

impl BuildLock {
    fn take(path: &Path) -> BuildLock {
        let file = File::create(path).expect("create the build lock");
        // SAFETY: a valid open file descriptor.
        let result = unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX) };
        assert_eq!(result, 0, "flock: {}", std::io::Error::last_os_error());
        BuildLock(file)
    }
}

impl Drop for BuildLock {
    fn drop(&mut self) {
        // SAFETY: a valid open file descriptor.
        unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_UN) };
    }
}

fn is_fresh(output: &Path, source: &Path) -> bool {
    let modified = |path: &Path| fs::metadata(path).and_then(|meta| meta.modified()).ok();
    match (modified(output), modified(source)) {
        (Some(output), Some(source)) => output >= source,
        _ => false,
    }
}

fn build(variant: Variant) -> PathBuf {
    let root = tmp_root().join("fake-libpam");
    let dir = root.join(variant.name());
    fs::create_dir_all(&dir).expect("create the fake's directory");
    fs::create_dir_all(default_script_dir()).expect("create the default scripts directory");
    let output = dir.join("libpam.so.0");
    let source = fake_source();
    // Parallel test binaries build the same files: one at a time, and a
    // fresh build from another binary is reused.
    let _lock = BuildLock::take(&root.join("build.lock"));
    if is_fresh(&output, &source) {
        return output;
    }
    let partial = dir.join("libpam.so.0.partial");
    let mut command = Command::new(rustc());
    command.env_clear();
    for name in [
        "PATH",
        "RUSTUP_TOOLCHAIN",
        "RUSTUP_HOME",
        "CARGO_HOME",
        "LIBRARY_PATH",
    ] {
        if let Some(value) = std::env::var_os(name) {
            command.env(name, value);
        }
    }
    command
        .env("HYPERTK_FAKE_PAM_DIR", default_script_dir())
        .args(["--edition", "2024", "--crate-type", "cdylib"])
        .args(["--crate-name", "pam_fake", "-C", "panic=abort"])
        .args(["-C", "opt-level=1", "-C", "target-feature=-crt-static"])
        .args([
            "--check-cfg",
            "cfg(fake_pam_no_confdir,fake_pam_no_setcred)",
        ]);
    if let Some(cfg) = variant.cfg() {
        command.args(["--cfg", cfg]);
    }
    command.arg("-o").arg(&partial).arg(&source);
    let result = command.output().expect("run rustc for the fake libpam");
    assert!(
        result.status.success(),
        "building the fake libpam ({}) failed:\n{}",
        variant.name(),
        String::from_utf8_lossy(&result.stderr)
    );
    fs::rename(&partial, &output).expect("move the fake libpam into place");
    output
}

/// The fake libpam of `variant`, built once per test process.
pub fn fake_path(variant: Variant) -> PathBuf {
    static FULL: OnceLock<PathBuf> = OnceLock::new();
    static NO_CONFDIR: OnceLock<PathBuf> = OnceLock::new();
    static NO_SETCRED: OnceLock<PathBuf> = OnceLock::new();
    let cell = match variant {
        Variant::Full => &FULL,
        Variant::NoConfdir => &NO_CONFDIR,
        Variant::NoSetcred => &NO_SETCRED,
    };
    cell.get_or_init(|| build(variant)).clone()
}

/// The fake libpam of `variant`, opened.
pub fn open(variant: Variant) -> Library {
    Library::open(&fake_path(variant)).expect("open the fake libpam")
}

/// A fresh scripts directory for one test.
pub fn script_dir(test: &str) -> PathBuf {
    let dir = tmp_root().join("pam-scripts").join(test);
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).expect("create the scripts directory");
    dir
}

/// Writes the script for `service` into `dir`; returns its transcript path.
pub fn write_script(dir: &Path, service: &str, text: &str) -> PathBuf {
    fs::write(dir.join(service), text).expect("write the script");
    let log = dir.join(format!("{service}.log"));
    let _ = fs::remove_file(&log);
    log
}

/// The transcript's lines (none when it does not exist yet).
pub fn transcript(log: &Path) -> Vec<String> {
    fs::read_to_string(log)
        .map(|text| text.lines().map(str::to_owned).collect())
        .unwrap_or_default()
}

/// Waits (at most 5 s) until the transcript has `line`; returns whether it
/// came.
pub fn wait_line(log: &Path, line: &str) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if transcript(log).iter().any(|have| have == line) {
            return true;
        }
        if Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Waits (at most 5 s) until a transcript line starts with `prefix`.
pub fn wait_prefix(log: &Path, prefix: &str) -> bool {
    let deadline = Instant::now() + Duration::from_secs(5);
    loop {
        if transcript(log).iter().any(|have| have.starts_with(prefix)) {
            return true;
        }
        if Instant::now() > deadline {
            return false;
        }
        std::thread::sleep(Duration::from_millis(5));
    }
}

/// Aborts the test process when a test runs longer than 30 s.
pub struct Watchdog {
    done: Option<mpsc::Sender<()>>,
}

impl Watchdog {
    pub fn start(test: &'static str) -> Watchdog {
        let (done, wait) = mpsc::channel::<()>();
        std::thread::spawn(move || {
            if let Err(mpsc::RecvTimeoutError::Timeout) = wait.recv_timeout(Duration::from_secs(30))
            {
                eprintln!("{test}: the 30 s watchdog expired");
                std::process::abort();
            }
        });
        Watchdog { done: Some(done) }
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        if let Some(done) = self.done.take() {
            let _ = done.send(());
        }
    }
}

/// Collects a conversation's events.
pub struct Events {
    pub list: Rc<RefCell<Vec<Event>>>,
    _subscription: Subscription,
}

impl Events {
    pub fn collect(conversation: &Conversation) -> Events {
        let list = Rc::new(RefCell::new(Vec::new()));
        let pushed = list.clone();
        let subscription =
            conversation.subscribe(move |event| pushed.borrow_mut().push(event.clone()));
        Events {
            list,
            _subscription: subscription,
        }
    }

    pub fn snapshot(&self) -> Vec<Event> {
        self.list.borrow().clone()
    }

    pub fn len(&self) -> usize {
        self.list.borrow().len()
    }

    pub fn finished(&self) -> bool {
        self.list
            .borrow()
            .iter()
            .any(|event| matches!(event, Event::Finished(_)))
    }
}

/// Runs the loop until `done` holds (at most 10 s); returns whether it did.
pub fn run_until(event_loop: &EventLoop, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + Duration::from_secs(10);
    while !done() {
        if Instant::now() > deadline {
            return false;
        }
        event_loop
            .dispatch(Some(Duration::from_millis(10)))
            .expect("dispatch the loop");
    }
    true
}

/// Runs the loop until the conversation has a pending prompt.
pub fn until_prompt(event_loop: &EventLoop, conversation: &Conversation) {
    assert!(
        run_until(event_loop, || conversation.pending_prompt().is_some()
            || conversation.is_finished()),
        "no prompt within 10 s"
    );
    assert!(
        conversation.pending_prompt().is_some(),
        "finished instead of prompting: {:?}",
        conversation.state()
    );
}

/// Runs the loop until the conversation finished; returns the outcome.
pub fn until_finished(event_loop: &EventLoop, events: &Events) -> Outcome {
    assert!(
        run_until(event_loop, || events.finished()),
        "no outcome within 10 s"
    );
    match events.snapshot().last() {
        Some(Event::Finished(outcome)) => outcome.clone(),
        other => panic!("the last event is not Finished: {other:?}"),
    }
}

/// Runs the loop for `duration` (to see that nothing more arrives).
pub fn run_for(event_loop: &EventLoop, duration: Duration) {
    let deadline = Instant::now() + duration;
    while Instant::now() < deadline {
        event_loop
            .dispatch(Some(Duration::from_millis(10)))
            .expect("dispatch the loop");
    }
}
