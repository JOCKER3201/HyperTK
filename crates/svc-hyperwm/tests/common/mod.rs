//! HyperTK, no upstream counterpart: a fake HyperWM for the tests of the
//! service. Two Unix listeners in a short temporary directory on threads:
//! the request socket answers like HyperWM's `crates/compositor/src/ipc/s1/s1.rs`
//! (one request per connection,
//! `[[BATCH]]` split at unescaped `;`, replies joined by three newlines,
//! the connection closed after the reply; `dispatch ...` and `eval ...`
//! answered `ok`, HyperWM's reply to code that neither prints nor returns
//! anything), the event socket writes
//! `EVENT>>DATA\n` lines to whoever is connected.

#![allow(dead_code)]

use std::collections::HashMap;
use std::io::{Read, Write};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::Path;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use hypertk_core::testing::ShortTempDir;
use hypertk_core::{EventLoop, Timer};
use hypertk_svc_hyperwm::SocketPaths;

/// A timer that fails the test instead of letting it hang.
pub fn watchdog(event_loop: &EventLoop) -> Timer {
    let timer = Timer::new(event_loop, || panic!("the test timed out")).unwrap();
    timer.start(Duration::from_secs(30));
    timer
}

/// Iterates the loop until `done` returns true (every wait is bounded by
/// the test's watchdog).
pub fn dispatch_until(event_loop: &EventLoop, done: impl Fn() -> bool) {
    while !done() {
        event_loop
            .dispatch(Some(Duration::from_millis(20)))
            .unwrap();
    }
}

/// Iterates the loop for `duration`.
pub fn dispatch_for(event_loop: &EventLoop, duration: Duration) {
    let end = Instant::now() + duration;
    while Instant::now() < end {
        event_loop
            .dispatch(Some(Duration::from_millis(10)))
            .unwrap();
    }
}

pub fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

#[derive(Default)]
struct Shared {
    /// Reply by request text without the batch framing (`j/monitors`).
    replies: Mutex<HashMap<String, String>>,
    /// Every request as received.
    requests: Mutex<Vec<String>>,
    /// Connected event peers.
    peers: Mutex<Vec<UnixStream>>,
    stop: AtomicBool,
    events_enabled: AtomicBool,
    requests_enabled: AtomicBool,
    request_delay_ms: AtomicU64,
}

pub struct FakeHyperwm {
    // Declared first so that the threads stop before the directory goes.
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
    pub dir: ShortTempDir,
    pub paths: SocketPaths,
}

impl FakeHyperwm {
    /// A compositor with the replies of the fixtures. `start` leaves the
    /// directory missing, for tests that start the compositor late.
    pub fn new(tag: &str) -> FakeHyperwm {
        let dir = ShortTempDir::new(tag).unwrap();
        let instance = dir.path().join("hyperwm");
        let paths = SocketPaths::in_dir(&instance);
        let shared = Arc::new(Shared::default());
        shared.events_enabled.store(true, Ordering::SeqCst);
        shared.requests_enabled.store(true, Ordering::SeqCst);
        let fake = FakeHyperwm {
            shared,
            threads: Vec::new(),
            dir,
            paths,
        };
        fake.set_default_replies();
        fake
    }

    pub fn set_default_replies(&self) {
        for (command, name) in [
            ("j/monitors", "monitors.json"),
            ("j/monitors all", "monitors.json"),
            ("j/workspaces", "workspaces.json"),
            ("j/activeworkspace", "activeworkspace.json"),
            ("j/clients", "clients.json"),
            ("j/activewindow", "activewindow.json"),
            ("j/layers", "layers.json"),
            ("j/devices", "devices.json"),
            ("j/workspacerules", "workspacerules.json"),
            ("j/locked", "locked_false.json"),
            ("j/submap", "submap_default.json"),
            ("j/version", "version.json"),
            ("version", "version.txt"),
            ("j/getoption general:gaps_out", "getoption_int.json"),
            (
                "j/getoption decoration:dim_strength",
                "getoption_float.json",
            ),
            (
                "j/getoption misc:font_family",
                "getoption_str_unescaped.json",
            ),
        ] {
            self.set_reply(command, &fixture(name));
        }
    }

    /// Creates the instance directory and starts both sockets.
    pub fn start(&mut self) {
        let instance = self.paths.instance_dir().unwrap().to_owned();
        std::fs::create_dir_all(&instance).unwrap();
        let listener = UnixListener::bind(&self.paths.request).unwrap();
        listener.set_nonblocking(true).unwrap();
        let shared = self.shared.clone();
        self.threads
            .push(thread::spawn(move || serve_requests(listener, &shared)));
        let shared = self.shared.clone();
        let path = self.paths.events.clone();
        self.threads
            .push(thread::spawn(move || serve_events(&path, &shared)));
        // The sockets are there when this returns.
        let deadline = Instant::now() + Duration::from_secs(5);
        while !self.paths.events.exists() {
            assert!(Instant::now() < deadline, "the event socket was not bound");
            thread::sleep(Duration::from_millis(1));
        }
    }

    /// Stops both sockets' threads (peers and listeners close; the socket
    /// files stay), so that `start` can run again: a compositor restart.
    pub fn stop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
        self.shared.peers.lock().unwrap().clear();
        self.shared.stop.store(false, Ordering::SeqCst);
    }

    pub fn started(tag: &str) -> FakeHyperwm {
        let mut fake = FakeHyperwm::new(tag);
        fake.start();
        fake
    }

    pub fn set_reply(&self, command: &str, reply: &str) {
        self.shared
            .replies
            .lock()
            .unwrap()
            .insert(command.to_owned(), reply.to_owned());
    }

    /// Delays every reply of the request socket.
    pub fn set_request_delay(&self, delay: Duration) {
        self.shared
            .request_delay_ms
            .store(delay.as_millis() as u64, Ordering::SeqCst);
    }

    /// While disabled the request socket closes connections without a reply.
    pub fn set_requests_enabled(&self, enabled: bool) {
        self.shared
            .requests_enabled
            .store(enabled, Ordering::SeqCst);
    }

    /// Disabling closes the listener (and removes its file) and every peer;
    /// enabling binds it again, which creates the file anew.
    pub fn set_events_enabled(&self, enabled: bool) {
        self.shared.events_enabled.store(enabled, Ordering::SeqCst);
    }

    /// Closes the connected event peers but leaves the listener up.
    pub fn drop_event_peers(&self) {
        self.shared.peers.lock().unwrap().clear();
    }

    pub fn event_peers(&self) -> usize {
        self.shared.peers.lock().unwrap().len()
    }

    /// Writes `line` and a newline to every peer.
    pub fn post(&self, line: &str) {
        self.post_raw(format!("{line}\n").as_bytes());
    }

    /// Writes bytes as they are (partial lines, many lines at once).
    pub fn post_raw(&self, bytes: &[u8]) {
        for peer in self.shared.peers.lock().unwrap().iter_mut() {
            // A peer that went away is the test's business, not an error here.
            let _ = peer.write_all(bytes);
        }
    }

    /// Every request received so far.
    pub fn requests(&self) -> Vec<String> {
        self.shared.requests.lock().unwrap().clone()
    }

    /// The requests that are batches, without the `[[BATCH]]` token.
    pub fn batches(&self) -> Vec<String> {
        self.requests()
            .iter()
            .filter_map(|request| request.strip_prefix("[[BATCH]]").map(str::to_owned))
            .collect()
    }
}

impl Drop for FakeHyperwm {
    fn drop(&mut self) {
        self.shared.stop.store(true, Ordering::SeqCst);
        for thread in self.threads.drain(..) {
            let _ = thread.join();
        }
    }
}

fn serve_requests(listener: UnixListener, shared: &Shared) {
    while !shared.stop.load(Ordering::SeqCst) {
        match listener.accept() {
            Ok((mut stream, _)) => handle_request(&mut stream, shared),
            Err(error) if error.kind() == std::io::ErrorKind::WouldBlock => {
                thread::sleep(Duration::from_millis(2))
            }
            Err(error) => panic!("request socket: {error}"),
        }
    }
}

/// One request: read what arrived in one piece (the client writes it in
/// one), answer, close.
fn handle_request(stream: &mut UnixStream, shared: &Shared) {
    stream.set_nonblocking(false).unwrap();
    stream
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    let mut buffer = vec![0u8; 1024 * 1024 + 1];
    let Ok(count) = stream.read(&mut buffer) else {
        return;
    };
    if count == 0 {
        return;
    }
    let request = String::from_utf8_lossy(&buffer[..count]).into_owned();
    shared.requests.lock().unwrap().push(request.clone());
    // The reply is what the compositor knows when the request arrives, even
    // when it is written later.
    let reply = answer(&request, shared);
    let delay = shared.request_delay_ms.load(Ordering::SeqCst);
    if delay > 0 {
        thread::sleep(Duration::from_millis(delay));
    }
    if !shared.requests_enabled.load(Ordering::SeqCst) {
        return;
    }
    let _ = stream.write_all(reply.as_bytes());
}

/// `dispatch_batch` and `dispatch_single` of `s1.rs`.
fn answer(request: &str, shared: &Shared) -> String {
    let Some(batch) = request.strip_prefix("[[BATCH]]") else {
        return answer_single(request, shared);
    };
    let batch: Vec<char> = batch.chars().collect();
    let mut commands = Vec::new();
    let mut current = String::new();
    let mut i = 0;
    while i <= batch.len() {
        if i == batch.len() || batch[i] == ';' {
            commands.push(current.trim().to_owned());
            current.clear();
            i += 1;
            continue;
        }
        if batch[i] == '\\' && i + 1 < batch.len() && matches!(batch[i + 1], '\\' | ';') {
            i += 1;
        }
        current.push(batch[i]);
        i += 1;
    }
    commands
        .iter()
        .map(|command| answer_single(command, shared))
        .collect::<Vec<_>>()
        .join("\n\n\n")
}

/// HyperWM's answer to an `eval` whose code neither prints nor returns
/// anything (`eval_request` in its `crates/compositor/src/ipc/s1/commands.rs`,
/// docs/SCRIPTING.md section 5); the fake runs no Lua.
pub const EVAL_NOTHING: &str = "ok";

fn answer_single(command: &str, shared: &Shared) -> String {
    if let Some(reply) = shared.replies.lock().unwrap().get(command) {
        return reply.clone();
    }
    if command.starts_with("dispatch ") {
        return "ok".to_owned();
    }
    if command == "eval" || command.starts_with("eval ") {
        return EVAL_NOTHING.to_owned();
    }
    if command.starts_with("j/getoption ") {
        return "no such option".to_owned();
    }
    "unknown request".to_owned()
}

/// The event socket: bound while enabled, peers collected.
fn serve_events(path: &Path, shared: &Shared) {
    let mut listener: Option<UnixListener> = None;
    while !shared.stop.load(Ordering::SeqCst) {
        let wanted = shared.events_enabled.load(Ordering::SeqCst);
        if wanted && listener.is_none() {
            let _ = std::fs::remove_file(path);
            let bound = UnixListener::bind(path).unwrap();
            bound.set_nonblocking(true).unwrap();
            listener = Some(bound);
        } else if !wanted && listener.is_some() {
            listener = None;
            let _ = std::fs::remove_file(path);
            shared.peers.lock().unwrap().clear();
        }
        if let Some(listener) = &listener {
            while let Ok((stream, _)) = listener.accept() {
                stream.set_nonblocking(false).unwrap();
                shared.peers.lock().unwrap().push(stream);
            }
        }
        thread::sleep(Duration::from_millis(2));
    }
}
