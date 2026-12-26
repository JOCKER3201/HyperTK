//! HyperTK, no upstream counterpart: child processes on the event loop
//! (QML's `Process`, `StdioCollector`, `SplitParser`, `execDetached`).

use std::cell::RefCell;
use std::ffi::OsString;
use std::future::Future;
use std::io;
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd, RawFd};
use std::os::unix::process::CommandExt;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::{Rc, Weak};
use std::task::Waker;
use std::time::Duration;

use hypertk_core::{EventLoop, Interest, Registration, Signal, Timer};
use rustix::fs::{Mode, OFlags, RawDir};
use rustix::io::{Errno, FdFlags};

use crate::reap;

/// How long after the exit a grandchild may keep a pipe open.
const PIPE_GRACE: Duration = Duration::from_secs(2);

/// How long a child gets between SIGTERM and SIGKILL at a timeout.
const KILL_GRACE: Duration = Duration::from_secs(2);

/// Reads of one readiness callback at most (a fast writer must not starve
/// the loop).
const READS_PER_WAKEUP: usize = 16;

/// How a child's stdin, stdout or stderr is connected.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub enum StdioMode {
    /// `/dev/null` (the default).
    #[default]
    Null,
    /// The parent's own.
    Inherit,
    /// A pipe: stdin written through [`Process::write_stdin`]; stdout and
    /// stderr read on the loop, delivered as lines and/or collected.
    Pipe,
}

/// A command to run.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ProcessBuilder {
    /// Program and arguments; the program is looked up in `PATH` when it has
    /// no `/`.
    pub argv: Vec<OsString>,
    /// Start from an empty environment instead of the inherited one.
    pub env_clear: bool,
    /// Variables set (after clearing).
    pub env: Vec<(OsString, OsString)>,
    /// Variables removed.
    pub env_remove: Vec<OsString>,
    pub working_dir: Option<PathBuf>,
    pub stdin: StdioMode,
    pub stdout: StdioMode,
    pub stderr: StdioMode,
    /// Keep the whole stdout/stderr for [`Output`] (pipes only).
    pub collect: bool,
    /// After this long: SIGTERM, then SIGKILL 2 s later; the exit reports
    /// `timed_out`.
    pub timeout: Option<Duration>,
    /// Start the child in a new session (`setsid`), as launched apps are.
    pub new_session: bool,
}

impl ProcessBuilder {
    /// A builder for `argv` with the defaults.
    pub fn new<I, S>(argv: I) -> ProcessBuilder
    where
        I: IntoIterator<Item = S>,
        S: Into<OsString>,
    {
        ProcessBuilder {
            argv: argv.into_iter().map(Into::into).collect(),
            ..ProcessBuilder::default()
        }
    }
}

/// How a child ended.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct ProcessExit {
    /// The exit code, when it exited.
    pub code: Option<i32>,
    /// The signal, when one killed it.
    pub signal: Option<i32>,
    /// The builder's timeout ended it.
    pub timed_out: bool,
}

impl ProcessExit {
    /// Exited with code 0.
    pub fn success(&self) -> bool {
        self.code == Some(0)
    }
}

/// A finished child with what it printed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Output {
    pub exit: ProcessExit,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}

/// A running (or finished) child: lines and exit arrive on the loop's
/// thread; the exit through a pidfd (`pidfd_open` + `waitid(P_PIDFD)`).
/// Dropping it sends SIGTERM to a child still running (QML's
/// `running = false`) unless [`Process::detach`] was called; reaping goes on
/// either way. `!Send`.
pub struct Process {
    inner: Rc<Inner>,
}

type LineCallback = Rc<RefCell<dyn FnMut(&str)>>;
type ExitCallback = Box<dyn FnOnce(&Output)>;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Which {
    Stdout,
    Stderr,
}

/// A child's stdout or stderr.
#[derive(Default)]
struct Stream {
    fd: Option<OwnedFd>,
    registration: Option<Registration>,
    /// Bytes of a line that has not ended yet.
    partial: Vec<u8>,
    collect: bool,
    collected: Vec<u8>,
    callbacks: Vec<LineCallback>,
}

impl Stream {
    fn is_open(&self) -> bool {
        self.fd.is_some()
    }

    /// Takes in bytes; complete lines go to `lines`.
    fn feed(&mut self, data: &[u8], lines: &mut Vec<String>) {
        if self.collect {
            self.collected.extend_from_slice(data);
        }
        // Only the new bytes can hold a newline: the unfinished line before
        // them was searched already (searching it again on every read made a
        // long line cost quadratic time).
        let mut searched = self.partial.len();
        self.partial.extend_from_slice(data);
        let mut start = 0;
        while let Some(at) = self.partial[searched..]
            .iter()
            .position(|byte| *byte == b'\n')
        {
            let end = searched + at;
            lines.push(String::from_utf8_lossy(&self.partial[start..end]).into_owned());
            start = end + 1;
            searched = start;
        }
        self.partial.drain(..start);
    }

    /// The end of the stream: the last line, then close.
    fn end(&mut self, lines: &mut Vec<String>) {
        if !self.partial.is_empty() {
            lines.push(String::from_utf8_lossy(&self.partial).into_owned());
            self.partial.clear();
        }
        self.registration = None;
        self.fd = None;
    }
}

/// The pipe to the child's stdin.
struct Stdin {
    fd: Option<OwnedFd>,
    registration: Option<Registration>,
    queue: StdinQueue,
    closing: bool,
}

/// Overwrites the whole allocation of `bytes` (its spare capacity too) with
/// zeros, in a way the optimiser may not drop as a dead store, and empties it.
fn wipe(bytes: &mut Vec<u8>) {
    let capacity = bytes.capacity();
    // Within the capacity: no reallocation.
    bytes.resize(capacity, 0);
    bytes.fill(0);
    std::hint::black_box(&*bytes);
    bytes.clear();
}

/// The bytes queued for a child's stdin. They may be a secret (a password a
/// dialog hands to a helper), so every byte is overwritten as soon as the pipe
/// took it, the buffer never grows in place (a reallocation would free the
/// old copy as it is) and dropping the queue overwrites the whole allocation.
/// Copies made elsewhere (the caller's slice, the pipe's kernel buffer) are
/// out of its reach.
#[derive(Default)]
struct StdinQueue {
    bytes: Vec<u8>,
    /// The bytes before this offset were written (and are zeros).
    start: usize,
}

impl StdinQueue {
    fn is_empty(&self) -> bool {
        self.start == self.bytes.len()
    }

    /// The bytes still to write.
    fn front(&self) -> &[u8] {
        &self.bytes[self.start..]
    }

    /// Queues `data` behind the unwritten bytes.
    fn push(&mut self, data: &[u8]) {
        let pending = self.bytes.len() - self.start;
        let needed = pending + data.len();
        if self.bytes.len() + data.len() > self.bytes.capacity() {
            if needed <= self.bytes.capacity() {
                // The written (zeroed) bytes at the front make room.
                self.bytes.copy_within(self.start.., 0);
                self.bytes[pending..].fill(0);
                self.bytes.truncate(pending);
                self.start = 0;
            } else {
                drop(self.grow(needed));
            }
        }
        self.bytes.extend_from_slice(data);
    }

    /// Moves the unwritten bytes into a new allocation with room for at least
    /// `needed` bytes and returns the old allocation, overwritten.
    fn grow(&mut self, needed: usize) -> Vec<u8> {
        let capacity = needed.max(self.bytes.capacity() * 2).max(64);
        let mut fresh = Vec::with_capacity(capacity);
        fresh.extend_from_slice(self.front());
        let mut old = std::mem::replace(&mut self.bytes, fresh);
        self.start = 0;
        let capacity = old.capacity();
        wipe(&mut old);
        // Handed back at its full length (zeros) so tests can look at it.
        old.resize(capacity, 0);
        old
    }

    /// The pipe took `count` bytes from the front: they are overwritten.
    fn consume(&mut self, count: usize) {
        let end = (self.start + count).min(self.bytes.len());
        self.bytes[self.start..end].fill(0);
        std::hint::black_box(&self.bytes[self.start..end]);
        self.start = end;
        if self.start == self.bytes.len() {
            // All zeros: the allocation is kept for the next write.
            self.bytes.clear();
            self.start = 0;
        }
    }

    /// Discards everything (a broken pipe), overwriting it.
    fn clear(&mut self) {
        wipe(&mut self.bytes);
        self.start = 0;
    }
}

impl Drop for StdinQueue {
    fn drop(&mut self) {
        wipe(&mut self.bytes);
    }
}

struct State {
    exit: Option<ProcessExit>,
    output: Option<Output>,
    detached: bool,
    timed_out: bool,
    /// 0: before the timeout's SIGTERM, 1: before SIGKILL.
    kill_stage: u8,
    stdout: Stream,
    stderr: Stream,
    stdin: Option<Stdin>,
    on_exit: Vec<ExitCallback>,
    wakers: Vec<Waker>,
    timeout: Option<Timer>,
    grace: Option<Timer>,
}

impl State {
    fn stream(&mut self, which: Which) -> &mut Stream {
        match which {
            Which::Stdout => &mut self.stdout,
            Which::Stderr => &mut self.stderr,
        }
    }
}

struct Inner {
    event_loop: EventLoop,
    pid: u32,
    pidfd: Rc<OwnedFd>,
    hold: std::cell::Cell<u64>,
    state: RefCell<State>,
}

fn stdio(mode: StdioMode) -> Stdio {
    match mode {
        StdioMode::Null => Stdio::null(),
        StdioMode::Inherit => Stdio::inherit(),
        StdioMode::Pipe => Stdio::piped(),
    }
}

/// The parent's end of a pipe, non-blocking.
fn parent_end(fd: impl Into<OwnedFd>) -> io::Result<OwnedFd> {
    let fd = fd.into();
    let flags = rustix::fs::fcntl_getfl(&fd)?;
    rustix::fs::fcntl_setfl(&fd, flags | OFlags::NONBLOCK)?;
    Ok(fd)
}

impl Process {
    /// Spawns the child (with `reset_mask_in_child`). Callbacks registered
    /// before the loop's next iteration see every line and the exit.
    pub fn spawn(event_loop: &EventLoop, builder: ProcessBuilder) -> io::Result<Process> {
        let (program, args) = builder
            .argv
            .split_first()
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "an empty argv"))?;
        let mut command = Command::new(program);
        command.args(args);
        if builder.env_clear {
            command.env_clear();
        }
        command.envs(builder.env.iter().map(|(key, value)| (key, value)));
        for key in &builder.env_remove {
            command.env_remove(key);
        }
        if let Some(dir) = &builder.working_dir {
            command.current_dir(dir);
        }
        command
            .stdin(stdio(builder.stdin))
            .stdout(stdio(builder.stdout))
            .stderr(stdio(builder.stderr));
        reap::prepare_child(&mut command, builder.new_session);
        close_inherited_descriptors(&mut command);
        let mut child = command.spawn()?;
        let pid = child.id();

        let ends = (|| -> io::Result<_> {
            Ok((
                child.stdin.take().map(parent_end).transpose()?,
                child.stdout.take().map(parent_end).transpose()?,
                child.stderr.take().map(parent_end).transpose()?,
            ))
        })();
        let (stdin, stdout, stderr) = match ends {
            Ok(ends) => ends,
            Err(error) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(error);
            }
        };
        // `Child` is only the handle `std` gave us: dropping it neither waits
        // nor kills; the pidfd below reaps.
        drop(child);

        let weak_slot: Rc<RefCell<Weak<Inner>>> = Rc::new(RefCell::new(Weak::new()));
        let slot = Rc::clone(&weak_slot);
        let pidfd = reap::watch_exit(event_loop, pid, move |exit| {
            if let Some(inner) = slot.borrow().upgrade() {
                Inner::exited(&inner, exit);
            }
        });
        let pidfd = match pidfd {
            Ok(pidfd) => pidfd,
            Err(error) => {
                // The child cannot be reaped without a pidfd: do not leave it.
                if let Ok(raw) = i32::try_from(pid)
                    && let Some(raw) = rustix::process::Pid::from_raw(raw)
                {
                    let _ = rustix::process::kill_process(raw, rustix::process::Signal::KILL);
                }
                return Err(error);
            }
        };

        let stream = |fd: Option<OwnedFd>| Stream {
            fd,
            collect: builder.collect,
            ..Stream::default()
        };
        let inner = Rc::new(Inner {
            event_loop: event_loop.clone(),
            pid,
            pidfd,
            hold: std::cell::Cell::new(0),
            state: RefCell::new(State {
                exit: None,
                output: None,
                detached: false,
                timed_out: false,
                kill_stage: 0,
                stdout: stream(stdout),
                stderr: stream(stderr),
                stdin: stdin.map(|fd| Stdin {
                    fd: Some(fd),
                    registration: None,
                    queue: StdinQueue::default(),
                    closing: false,
                }),
                on_exit: Vec::new(),
                wakers: Vec::new(),
                timeout: None,
                grace: None,
            }),
        });
        *weak_slot.borrow_mut() = Rc::downgrade(&inner);
        inner.hold.set(reap::hold(inner.clone()));
        let process = Process { inner };
        // From here on the handle's drop cleans up after a failure.
        process.inner.register_pipes()?;
        if let Some(timeout) = builder.timeout {
            process.inner.arm_timeout(timeout)?;
        }
        Ok(process)
    }

    /// The child's pid.
    pub fn pid(&self) -> u32 {
        self.inner.pid
    }

    /// Each stdout line (without `\n`; a last line without one at EOF;
    /// invalid UTF-8 replaced).
    pub fn on_stdout_line(&self, callback: impl FnMut(&str) + 'static) {
        self.inner
            .state
            .borrow_mut()
            .stdout
            .callbacks
            .push(Rc::new(RefCell::new(callback)));
    }

    /// Each stderr line.
    pub fn on_stderr_line(&self, callback: impl FnMut(&str) + 'static) {
        self.inner
            .state
            .borrow_mut()
            .stderr
            .callbacks
            .push(Rc::new(RefCell::new(callback)));
    }

    /// Runs once after the child exited and its pipes reached EOF.
    pub fn on_exit(&self, callback: impl FnOnce(&Output) + 'static) {
        let finished = self.inner.state.borrow().output.clone();
        match finished {
            // Already over: nothing will call it later.
            Some(output) => callback(&output),
            None => self
                .inner
                .state
                .borrow_mut()
                .on_exit
                .push(Box::new(callback)),
        }
    }

    /// Queues bytes for stdin (written on the loop as the pipe accepts them).
    pub fn write_stdin(&self, bytes: &[u8]) -> io::Result<()> {
        {
            let mut state = self.inner.state.borrow_mut();
            match state.stdin.as_mut() {
                None => {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "stdin is not a pipe",
                    ));
                }
                Some(stdin) if stdin.fd.is_none() || stdin.closing => {
                    return Err(io::Error::new(io::ErrorKind::BrokenPipe, "stdin is closed"));
                }
                Some(stdin) => stdin.queue.push(bytes),
            }
        }
        Inner::pump_stdin(&self.inner);
        Ok(())
    }

    /// Closes stdin after the queued bytes.
    pub fn close_stdin(&self) {
        if let Some(stdin) = self.inner.state.borrow_mut().stdin.as_mut() {
            stdin.closing = true;
        }
        Inner::pump_stdin(&self.inner);
    }

    /// Sends a signal through the pidfd (`pidfd_send_signal`); `Ok` when the
    /// child already exited.
    pub fn kill(&self, signal: Signal) -> io::Result<()> {
        if self.inner.state.borrow().exit.is_some() {
            return Ok(());
        }
        let signal = rustix::process::Signal::from_named_raw(signal.number())
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "an unknown signal"))?;
        reap::send_signal(&self.inner.pidfd, signal)
    }

    /// Whether the child has not been reaped yet.
    pub fn is_running(&self) -> bool {
        self.inner.state.borrow().exit.is_none()
    }

    /// Resolves with the output after the exit (await it on the loop's executor).
    pub fn wait(&self) -> impl Future<Output = Output> + 'static + use<> {
        let inner = Rc::clone(&self.inner);
        std::future::poll_fn(move |context| {
            let mut state = inner.state.borrow_mut();
            match &state.output {
                Some(output) => std::task::Poll::Ready(output.clone()),
                None => {
                    state.wakers.push(context.waker().clone());
                    std::task::Poll::Pending
                }
            }
        })
    }

    /// Lets the child outlive this handle (no SIGTERM on drop).
    pub fn detach(self) {
        self.inner.state.borrow_mut().detached = true;
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let terminate = {
            let state = self.inner.state.borrow();
            state.exit.is_none() && !state.detached
        };
        if terminate
            && let Err(error) = reap::send_signal(&self.inner.pidfd, rustix::process::Signal::TERM)
        {
            log::debug!("SIGTERM to child {}: {error}", self.inner.pid);
        }
    }
}

impl std::fmt::Debug for Process {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Process")
            .field("pid", &self.inner.pid)
            .field("running", &self.is_running())
            .finish_non_exhaustive()
    }
}

impl Inner {
    /// Puts the child's output pipes into the loop.
    fn register_pipes(self: &Rc<Inner>) -> io::Result<()> {
        for which in [Which::Stdout, Which::Stderr] {
            let weak = Rc::downgrade(self);
            let mut state = self.state.borrow_mut();
            let Some(fd) = state.stream(which).fd.as_ref().map(|fd| fd.as_fd()) else {
                continue;
            };
            let registration = self.event_loop.add_fd(fd, Interest::READABLE, move |_| {
                if let Some(inner) = weak.upgrade() {
                    Inner::readable(&inner, which);
                }
            })?;
            state.stream(which).registration = Some(registration);
        }
        Ok(())
    }

    /// Reads what a pipe has; delivers complete lines.
    fn readable(this: &Rc<Inner>, which: Which) {
        let mut lines = Vec::new();
        let mut ended = false;
        let callbacks = {
            let mut state = this.state.borrow_mut();
            let stream = state.stream(which);
            // The fd is out of the stream while it is read from.
            let Some(fd) = stream.fd.take() else {
                return;
            };
            let mut buffer = vec![0u8; 64 * 1024];
            for _ in 0..READS_PER_WAKEUP {
                match rustix::io::read(&fd, &mut buffer) {
                    Ok(0) => {
                        ended = true;
                        break;
                    }
                    Ok(count) => stream.feed(&buffer[..count], &mut lines),
                    Err(Errno::INTR) => {}
                    Err(Errno::AGAIN) => break,
                    Err(error) => {
                        log::debug!("reading a child's pipe: {error}");
                        ended = true;
                        break;
                    }
                }
            }
            if ended {
                stream.end(&mut lines);
            } else {
                stream.fd = Some(fd);
            }
            stream.callbacks.clone()
        };
        deliver(&callbacks, &lines);
        if ended {
            Inner::check_finished(this);
        }
    }

    /// The child was reaped.
    fn exited(this: &Rc<Inner>, mut exit: ProcessExit) {
        let pipes_open = {
            let mut state = this.state.borrow_mut();
            exit.timed_out = state.timed_out;
            state.exit = Some(exit);
            state.timeout = None;
            state.stdout.is_open() || state.stderr.is_open()
        };
        if pipes_open && let Err(error) = this.arm_grace() {
            log::debug!("arming the pipe grace timer: {error}");
        }
        Inner::check_finished(this);
    }

    /// 2 s after the exit, pipes a grandchild still holds are closed.
    fn arm_grace(self: &Rc<Inner>) -> io::Result<()> {
        let weak = Rc::downgrade(self);
        let timer = Timer::new(&self.event_loop, move || {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            for which in [Which::Stdout, Which::Stderr] {
                let mut lines = Vec::new();
                let callbacks = {
                    let mut state = inner.state.borrow_mut();
                    let stream = state.stream(which);
                    if !stream.is_open() {
                        continue;
                    }
                    stream.end(&mut lines);
                    stream.callbacks.clone()
                };
                deliver(&callbacks, &lines);
            }
            Inner::check_finished(&inner);
        })?;
        timer.start(PIPE_GRACE);
        self.state.borrow_mut().grace = Some(timer);
        Ok(())
    }

    /// Starts the timeout: SIGTERM when it expires, SIGKILL 2 s later.
    fn arm_timeout(self: &Rc<Inner>, timeout: Duration) -> io::Result<()> {
        let weak = Rc::downgrade(self);
        let timer = Timer::new(&self.event_loop, move || {
            let Some(inner) = weak.upgrade() else {
                return;
            };
            let signal = {
                let mut state = inner.state.borrow_mut();
                if state.exit.is_some() {
                    return;
                }
                state.timed_out = true;
                let stage = state.kill_stage;
                state.kill_stage += 1;
                if stage == 0 {
                    if let Some(timer) = &state.timeout {
                        timer.start(KILL_GRACE);
                    }
                    rustix::process::Signal::TERM
                } else {
                    rustix::process::Signal::KILL
                }
            };
            if let Err(error) = reap::send_signal(&inner.pidfd, signal) {
                log::debug!("signal for the timeout of child {}: {error}", inner.pid);
            }
        })?;
        timer.start(timeout);
        self.state.borrow_mut().timeout = Some(timer);
        Ok(())
    }

    /// Writes queued stdin bytes as far as the pipe takes them.
    fn pump_stdin(this: &Rc<Inner>) {
        let mut state = this.state.borrow_mut();
        let Some(stdin) = state.stdin.as_mut() else {
            return;
        };
        let Some(fd) = stdin.fd.as_ref().map(|fd| fd.as_fd()) else {
            return;
        };
        let mut broken = false;
        while !stdin.queue.is_empty() {
            match rustix::io::write(fd, stdin.queue.front()) {
                Ok(count) => stdin.queue.consume(count),
                Err(Errno::INTR) => {}
                Err(Errno::AGAIN) => break,
                Err(error) => {
                    log::debug!("writing a child's stdin: {error}");
                    broken = true;
                    break;
                }
            }
        }
        if broken {
            stdin.queue.clear();
        }
        if stdin.queue.is_empty() {
            // Nothing left to wait for: close it when asked to (or broken).
            stdin.registration = None;
            if stdin.closing || broken {
                stdin.fd = None;
            }
        } else if stdin.registration.is_none() {
            let weak = Rc::downgrade(this);
            match this.event_loop.add_fd(fd, Interest::WRITABLE, move |_| {
                if let Some(inner) = weak.upgrade() {
                    Inner::pump_stdin(&inner);
                }
            }) {
                Ok(registration) => stdin.registration = Some(registration),
                Err(error) => {
                    log::debug!("watching a child's stdin: {error}");
                    stdin.queue.clear();
                    stdin.fd = None;
                }
            }
        }
    }

    /// Reports the end once the exit is known and every pipe is at EOF.
    fn check_finished(this: &Rc<Inner>) {
        let (output, callbacks, wakers) = {
            let mut state = this.state.borrow_mut();
            let Some(exit) = state.exit else {
                return;
            };
            if state.output.is_some() || state.stdout.is_open() || state.stderr.is_open() {
                return;
            }
            let output = Output {
                exit,
                stdout: std::mem::take(&mut state.stdout.collected),
                stderr: std::mem::take(&mut state.stderr.collected),
            };
            state.output = Some(output.clone());
            state.timeout = None;
            state.grace = None;
            state.stdin = None;
            (
                output,
                std::mem::take(&mut state.on_exit),
                std::mem::take(&mut state.wakers),
            )
        };
        reap::release(this.hold.get());
        for callback in callbacks {
            callback(&output);
        }
        for waker in wakers {
            waker.wake();
        }
    }
}

/// Calls every callback for every line, outside any state borrow.
fn deliver(callbacks: &[LineCallback], lines: &[String]) {
    for line in lines {
        for callback in callbacks {
            (callback.borrow_mut())(line);
        }
    }
}

/// Makes the child close, at its `exec`, every descriptor it inherits but
/// stdin, stdout and stderr (the only ones a [`ProcessBuilder`] passes on
/// purpose). Descriptors the parent's threads open without `O_CLOEXEC` would
/// otherwise reach the child: `zbus` receives file descriptors without
/// `MSG_CMSG_CLOEXEC`, and a logind inhibitor's descriptor inherited by a
/// child keeps the inhibition held for as long as the child lives.
///
/// The forked child marks every descriptor from 3 on close-on-exec, which
/// leaves `std`'s own error pipe (close-on-exec already) working, so a failed
/// `exec` is still reported to `spawn`. `close_range(2)` with
/// `CLOSE_RANGE_CLOEXEC` is not reachable through `rustix` 1.1 (the crate's
/// system interface): the child lists `/proc/self/fd` instead, with
/// `getdents64` into a buffer on its stack (no allocation between `fork` and
/// `exec`), and where `/proc` is not mounted it marks every number below its
/// `RLIMIT_NOFILE` soft limit (capped at [`FALLBACK_FD_LIMIT`]).
pub(crate) fn close_inherited_descriptors(command: &mut Command) {
    // SAFETY: the hook runs in the forked child before `exec`. It only makes
    // system calls (`openat`, `getdents64`, `fcntl`, `close`, `prlimit64`)
    // through `rustix`'s raw backend on buffers that live on its stack: it
    // allocates nothing and takes no lock of the parent.
    unsafe {
        command.pre_exec(|| {
            mark_inherited_close_on_exec(FIRST_INHERITED_FD);
            Ok(())
        });
    }
}

/// The first descriptor that is not stdio.
const FIRST_INHERITED_FD: RawFd = 3;

/// The highest descriptor number the fallback without `/proc` marks.
const FALLBACK_FD_LIMIT: u64 = 1 << 16;

/// Sets `FD_CLOEXEC` on every open descriptor from `first` on (in the forked
/// child; see [`close_inherited_descriptors`]).
fn mark_inherited_close_on_exec(first: RawFd) {
    let listed = rustix::fs::open(
        c"/proc/self/fd",
        OFlags::RDONLY | OFlags::DIRECTORY | OFlags::CLOEXEC,
        Mode::empty(),
    );
    let Ok(dir) = listed else {
        mark_numbers_close_on_exec(first);
        return;
    };
    let own = dir.as_raw_fd();
    let mut buffer = [MaybeUninit::<u8>::uninit(); 4096];
    let mut entries = RawDir::new(&dir, &mut buffer);
    while let Some(entry) = entries.next() {
        let Ok(entry) = entry else {
            // A listing that fails half way: the numbers cover the rest.
            mark_numbers_close_on_exec(first);
            return;
        };
        if let Some(fd) = parse_fd(entry.file_name().to_bytes())
            && fd >= first
            && fd != own
        {
            set_close_on_exec(fd);
        }
    }
}

/// The fallback without `/proc`: every number from `first` below the soft
/// `RLIMIT_NOFILE` (at most [`FALLBACK_FD_LIMIT`]).
fn mark_numbers_close_on_exec(first: RawFd) {
    let limit = rustix::process::getrlimit(rustix::process::Resource::Nofile)
        .current
        .unwrap_or(FALLBACK_FD_LIMIT)
        .min(FALLBACK_FD_LIMIT);
    let last = RawFd::try_from(limit).unwrap_or(RawFd::MAX);
    for fd in first..last {
        set_close_on_exec(fd);
    }
}

/// A descriptor number from a `/proc/self/fd` entry's name (`.` and `..` are
/// none).
fn parse_fd(name: &[u8]) -> Option<RawFd> {
    if name.is_empty() || name.len() > 10 {
        return None;
    }
    let mut value: RawFd = 0;
    for &digit in name {
        if !digit.is_ascii_digit() {
            return None;
        }
        value = value
            .checked_mul(10)?
            .checked_add(RawFd::from(digit - b'0'))?;
    }
    Some(value)
}

/// Sets `FD_CLOEXEC` on `fd` when it is open.
fn set_close_on_exec(fd: RawFd) {
    // SAFETY: the number is only used for the two `fcntl` calls below, which
    // fail with `EBADF` when nothing is open under it; nothing closes it
    // meanwhile (the child runs one thread).
    let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
    if let Ok(flags) = rustix::io::fcntl_getfd(borrowed)
        && !flags.contains(FdFlags::CLOEXEC)
    {
        let _ = rustix::io::fcntl_setfd(borrowed, flags | FdFlags::CLOEXEC);
    }
}

/// Spawns, collects stdout and stderr (pipes, `collect`), and resolves
/// with the output: QML's `Process` + `StdioCollector`.
pub fn run(
    event_loop: &EventLoop,
    mut builder: ProcessBuilder,
) -> io::Result<impl Future<Output = Output> + 'static + use<>> {
    builder.stdout = StdioMode::Pipe;
    builder.stderr = StdioMode::Pipe;
    builder.collect = true;
    let process = Process::spawn(event_loop, builder)?;
    let wait = process.wait();
    Ok(async move {
        let _process = process;
        wait.await
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn secret_queue(text: &[u8], capacity: usize) -> StdinQueue {
        let mut queue = StdinQueue {
            bytes: Vec::with_capacity(capacity),
            start: 0,
        };
        queue.push(text);
        queue
    }

    #[test]
    fn written_stdin_bytes_are_overwritten() {
        let mut queue = secret_queue(b"hunter22", 32);
        queue.consume(3);
        assert_eq!(queue.front(), b"ter22");
        assert!(queue.bytes[..3].iter().all(|&byte| byte == 0));
        queue.consume(5);
        assert!(queue.is_empty());
        // Everything was written: the bytes that held it are zeros.
        let capacity = queue.bytes.capacity();
        // SAFETY: the `Vec` still owns its allocation, and its first eight
        // bytes were written by `push` and overwritten by `consume`: they are
        // initialised.
        let written = unsafe { std::slice::from_raw_parts(queue.bytes.as_ptr(), 8) };
        assert!(capacity >= 8 && written.iter().all(|&byte| byte == 0));
    }

    #[test]
    fn compacting_leaves_no_copy_behind() {
        let mut queue = secret_queue(b"abcdefgh", 8);
        queue.consume(4);
        // Room only after moving "efgh" to the front.
        queue.push(b"ij");
        assert_eq!(queue.bytes.capacity(), 8);
        assert_eq!(queue.front(), b"efghij");
        queue.consume(6);
        assert!(queue.is_empty());
    }

    #[test]
    fn growing_overwrites_the_old_allocation() {
        let mut queue = secret_queue(b"secret-pin", 10);
        queue.consume(2);
        let old = queue.grow(64);
        assert_eq!(old.len(), old.capacity());
        assert!(old.iter().all(|&byte| byte == 0), "the old buffer is wiped");
        assert_eq!(queue.front(), b"cret-pin");
        // `push` grows the same way when the buffer is full.
        let mut queue = secret_queue(b"0123456789", 10);
        queue.push(b"more");
        assert_eq!(queue.front(), b"0123456789more");
    }

    #[test]
    fn clearing_overwrites_everything() {
        let mut queue = secret_queue(b"password", 16);
        queue.clear();
        assert!(queue.is_empty());
        let capacity = queue.bytes.capacity();
        // SAFETY: `clear` wrote zeros up to the capacity before emptying the
        // `Vec`, which still owns the allocation: every byte read is
        // initialised.
        let all = unsafe { std::slice::from_raw_parts(queue.bytes.as_ptr(), capacity) };
        assert!(capacity >= 8 && all.iter().all(|&byte| byte == 0));
    }

    #[test]
    fn descriptor_names_are_parsed() {
        assert_eq!(parse_fd(b"0"), Some(0));
        assert_eq!(parse_fd(b"17"), Some(17));
        assert_eq!(parse_fd(b"."), None);
        assert_eq!(parse_fd(b".."), None);
        assert_eq!(parse_fd(b""), None);
        assert_eq!(parse_fd(b"99999999999"), None);
    }
}
