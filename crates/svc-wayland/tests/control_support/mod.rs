// HyperTK integration test support, no upstream counterpart.
//
// A fake compositor for the control services' tests: HyperWM's server core on
// its own thread over a socketpair (no WAYLAND_DISPLAY, no compositor), as
// `crates/protocols/tests/client_roundtrip.rs` runs it. The test file builds
// the fake globals (`setup`), the thread owns their state, and the test
// thread drives it with commands (`Fake::run`) and reads what the fake
// received from a shared log. A watchdog aborts the process when a test hangs.

#![allow(dead_code)]

use std::os::unix::net::UnixStream;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use hypertk::WaylandSource;
use hypertk_core::{EventLoop, Interest};
use hypertk_protocols::GlobalList;
use hypertk_wayland_client::Connection;
use hyperwm_wayland_server::{Display, Global};

/// How long a test may take before the watchdog ends the process.
const WATCHDOG: Duration = Duration::from_secs(60);

/// A line log the fake writes and the test thread waits on.
#[derive(Clone, Default)]
pub struct Log(Arc<(Mutex<Vec<String>>, Condvar)>);

impl Log {
    /// Appends a line.
    pub fn push(&self, line: impl Into<String>) {
        let (lines, changed) = &*self.0;
        lines.lock().expect("log").push(line.into());
        changed.notify_all();
    }

    /// Every line so far.
    pub fn lines(&self) -> Vec<String> {
        self.0.0.lock().expect("log").clone()
    }

    /// How many lines start with `prefix`.
    pub fn count(&self, prefix: &str) -> usize {
        self.lines()
            .iter()
            .filter(|line| line.starts_with(prefix))
            .count()
    }

    /// The lines that start with `prefix`.
    pub fn with_prefix(&self, prefix: &str) -> Vec<String> {
        self.lines()
            .into_iter()
            .filter(|line| line.starts_with(prefix))
            .collect()
    }

    /// Forgets every line.
    pub fn clear(&self) {
        self.0.0.lock().expect("log").clear();
    }

    /// Waits until `predicate` holds for the lines; false after `timeout`.
    pub fn wait_for(&self, timeout: Duration, predicate: impl Fn(&[String]) -> bool) -> bool {
        let (lines, changed) = &*self.0;
        let deadline = Instant::now() + timeout;
        let mut guard = lines.lock().expect("log");
        loop {
            if predicate(&guard) {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            guard = changed.wait_timeout(guard, deadline - now).expect("log").0;
        }
    }

    /// Waits until a line starts with `prefix`; false after `timeout`.
    pub fn wait_for_prefix(&self, timeout: Duration, prefix: &str) -> bool {
        self.wait_for(timeout, |lines| {
            lines.iter().any(|line| line.starts_with(prefix))
        })
    }
}

type Command<S> = Box<dyn FnOnce(&S) + Send>;

/// The fake compositor's thread and the client side of the connection.
pub struct Fake<S: 'static> {
    pub conn: Connection,
    pub globals: GlobalList,
    pub log: Log,
    commands: Sender<(Command<S>, Sender<()>)>,
    stop: Arc<AtomicBool>,
    done: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

fn watchdog(name: &'static str, done: Arc<AtomicBool>) {
    thread::spawn(move || {
        let deadline = Instant::now() + WATCHDOG;
        while Instant::now() < deadline {
            thread::sleep(Duration::from_millis(100));
            if done.load(Ordering::SeqCst) {
                return;
            }
        }
        eprintln!("{name}: the test hung for {} s", WATCHDOG.as_secs());
        std::process::abort();
    });
}

impl<S: 'static> Fake<S> {
    /// Starts the fake compositor. `setup` runs on its thread and returns
    /// the globals (kept alive by the thread) and the state commands get.
    pub fn start(
        name: &'static str,
        setup: impl FnOnce(&Display, &Log) -> (Vec<Global>, S) + Send + 'static,
    ) -> Fake<S> {
        let done = Arc::new(AtomicBool::new(false));
        watchdog(name, done.clone());
        let (client_socket, server_socket) = UnixStream::pair().expect("socketpair");
        let (commands, command_receiver): (_, Receiver<(Command<S>, Sender<()>)>) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let log = Log::default();
        let thread = {
            let stop = stop.clone();
            let log = log.clone();
            thread::spawn(move || {
                let display = Display::create().expect("display");
                let (_globals, state) = setup(&display, &log);
                let _client = display.create_client(server_socket.into()).expect("client");
                let event_loop = display.get_event_loop();
                while !stop.load(Ordering::SeqCst) {
                    event_loop.dispatch(5).expect("server dispatch");
                    display.flush_clients();
                    while let Ok((command, ack)) = command_receiver.try_recv() {
                        command(&state);
                        display.flush_clients();
                        let _ = ack.send(());
                    }
                }
            })
        };
        let conn = Connection::connect_to_fd(client_socket.into()).expect("connect");
        let globals = GlobalList::new(&conn).expect("registry");
        Fake {
            conn,
            globals,
            log,
            commands,
            stop,
            done,
            thread: Some(thread),
        }
    }

    /// Runs `command` on the fake's thread and waits until it ran and its
    /// events were flushed.
    pub fn run(&self, command: impl FnOnce(&S) + Send + 'static) {
        let (ack, acked) = channel();
        self.commands
            .send((Box::new(command), ack))
            .expect("the fake compositor is gone");
        acked
            .recv_timeout(Duration::from_secs(10))
            .expect("the fake compositor did not run the command");
    }

    /// Dispatches the client's default queue until `condition` holds; false
    /// after `timeout`. Reads the socket directly, without an event loop.
    pub fn dispatch_until(&self, timeout: Duration, mut condition: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        loop {
            if condition() {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            let wait = (deadline - now).min(Duration::from_millis(20));
            self.conn.dispatch_timeout(Some(wait)).expect("dispatch");
            // Requests the client queued while handling events.
            let _ = self.conn.flush();
        }
    }

    /// A round trip: everything the client sent so far reached the fake, and
    /// its answers were dispatched.
    pub fn roundtrip(&self) {
        self.conn.roundtrip().expect("roundtrip");
    }

    /// The thread's event loop with the connection plugged in (for the
    /// services that wait on the loop).
    pub fn event_loop(&self) -> EventLoop {
        let event_loop = EventLoop::new().expect("event loop");
        event_loop
            .add_source(
                self.conn.get_fd(),
                Interest::READABLE,
                WaylandSource::new(self.conn.clone()),
            )
            .expect("wayland source")
            .detach();
        event_loop
    }
}

/// Dispatches `event_loop` until `condition` holds; false after `timeout`.
pub fn run_until(
    event_loop: &EventLoop,
    timeout: Duration,
    mut condition: impl FnMut() -> bool,
) -> bool {
    let deadline = Instant::now() + timeout;
    while !condition() {
        if Instant::now() >= deadline {
            return false;
        }
        event_loop
            .dispatch(Some(Duration::from_millis(10)))
            .expect("dispatch");
    }
    true
}

impl<S: 'static> Drop for Fake<S> {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        self.done.store(true, Ordering::SeqCst);
    }
}
