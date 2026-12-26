//! HyperTK, no upstream counterpart: a PipeWire daemon played by the test
//! over a `socketpair` (no PipeWire involved), shared by the proxy tests
//! (`protocol_proxies.rs`) and the audio model's route tests
//! (`audio_route.rs`, which includes this file by path). The message
//! layouts are those of PipeWire 1.6.12's `protocol-native.c`; the opcodes
//! are `PW_*_EVENT_*` / `PW_*_METHOD_*` of `core.h`, `node.h`, `device.h`,
//! `port.h` and `client.h`.
//!
//! [`FakeDaemon::pump`] answers the client's `core.sync` with `done` and
//! records its `registry.bind` calls (global id to proxy id); every other
//! message is kept in [`FakeDaemon::calls`], so a test reads what the
//! client sent after the fact.

#![allow(dead_code, reason = "each test binary uses a part of the support")]

use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::time::{Duration, Instant};

use hypertk_core::EventLoop;
use hypertk_pipewire::connection::{Connection, Message};
use hypertk_pipewire::spa::interface;
use hypertk_pipewire::{Core, PodBuilder, PodParser, Properties, Registry};

/// How long a test waits for the client.
const TIMEOUT: Duration = Duration::from_secs(10);

/// A message of the client that the daemon did not answer itself.
#[derive(Clone, Debug)]
pub struct Call {
    /// The proxy id the method was sent to.
    pub id: u32,
    pub opcode: u8,
    pub body: Vec<u8>,
}

/// One `registry.bind` of the client.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Bind {
    pub global: u32,
    pub type_name: String,
    pub version: u32,
    pub new_id: u32,
}

/// The daemon's end: a `Connection`, the `seq` of its next event and what
/// the client sent.
pub struct FakeDaemon {
    connection: Connection,
    seq: u32,
    /// The client's `registry.bind` calls, in order.
    pub binds: Vec<Bind>,
    /// Global id to the client's proxy id.
    pub bound: HashMap<u32, u32>,
    /// Everything except `core.sync` and `registry.bind`, in order.
    pub calls: Vec<Call>,
    /// The client's `core.sync` messages answered so far.
    pub syncs: usize,
}

impl FakeDaemon {
    /// Sends an event of object `id`.
    pub fn event(&mut self, id: u32, opcode: u8, body: Vec<u8>) {
        self.connection
            .send(Message {
                id,
                opcode,
                seq: self.seq,
                body,
                fds: Vec::new(),
            })
            .expect("send event");
        self.seq += 1;
    }

    /// The next `count` messages of the client (dispatching the loop).
    pub fn receive(&mut self, event_loop: &EventLoop, count: usize) -> Vec<Message> {
        let deadline = Instant::now() + TIMEOUT;
        let mut messages = Vec::new();
        while messages.len() < count {
            assert!(
                Instant::now() < deadline,
                "timed out waiting for the client"
            );
            event_loop.dispatch(Some(Duration::from_millis(5))).unwrap();
            messages.extend(self.connection.receive().expect("receive"));
        }
        messages
    }

    /// Answers `core.sync` (`done` with the same seq).
    pub fn answer_sync(&mut self, message: &Message) {
        let mut args = PodParser::new(&message.body).push_struct().unwrap();
        assert_eq!(args.int(), Ok(0));
        let seq = args.int().unwrap();
        self.event(
            0,
            1,
            structure(|b| {
                b.int(0);
                b.int(seq);
            }),
        );
        self.syncs += 1;
    }

    /// Dispatches the loop once and handles what the client sent.
    pub fn pump(&mut self, event_loop: &EventLoop) {
        event_loop.dispatch(Some(Duration::from_millis(5))).unwrap();
        for message in self.connection.receive().expect("receive") {
            match (message.id, message.opcode) {
                (0, 2) => self.answer_sync(&message),
                // registry.bind (the registry is always id 2).
                (2, 1) => {
                    let mut args = PodParser::new(&message.body).push_struct().unwrap();
                    let bind = Bind {
                        global: args.int().unwrap() as u32,
                        type_name: args.string().unwrap().unwrap(),
                        version: args.int().unwrap() as u32,
                        new_id: args.int().unwrap() as u32,
                    };
                    self.bound.insert(bind.global, bind.new_id);
                    self.binds.push(bind);
                }
                _ => self.calls.push(Call {
                    id: message.id,
                    opcode: message.opcode,
                    body: message.body,
                }),
            }
        }
    }

    /// Pumps until `done` holds; panics after the timeout naming `what`.
    pub fn wait(
        &mut self,
        event_loop: &EventLoop,
        what: &str,
        mut done: impl FnMut(&mut FakeDaemon) -> bool,
    ) {
        let deadline = Instant::now() + TIMEOUT;
        while !done(self) {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            self.pump(event_loop);
        }
    }

    /// The calls sent to proxy `id`, in order.
    pub fn calls_to(&self, id: u32) -> Vec<Call> {
        self.calls
            .iter()
            .filter(|call| call.id == id)
            .cloned()
            .collect()
    }

    /// `registry.global_remove(id)`.
    pub fn global_remove(&mut self, id: u32) {
        self.event(
            2,
            1,
            structure(|b| {
                b.int(id as i32);
            }),
        );
    }

    /// `core.remove_id(id)`.
    pub fn remove_id(&mut self, id: u32) {
        self.event(
            0,
            4,
            structure(|b| {
                b.int(id as i32);
            }),
        );
    }
}

/// A message body: one struct built by `build`.
pub fn structure(build: impl FnOnce(&mut PodBuilder)) -> Vec<u8> {
    let mut builder = PodBuilder::new();
    let frame = builder.push_struct();
    build(&mut builder);
    builder.pop(frame);
    builder.finish()
}

/// A dict as `push_dict` writes it.
pub fn dict(builder: &mut PodBuilder, pairs: &[(&str, &str)]) {
    let frame = builder.push_struct();
    builder.int(pairs.len() as i32);
    for (key, value) in pairs {
        builder.string(Some(key));
        builder.string(Some(value));
    }
    builder.pop(frame);
}

/// The `n_params` struct of an info: `Int n` and `(Id, Int flags)` pairs.
pub fn params(builder: &mut PodBuilder, entries: &[(u32, u32)]) {
    let frame = builder.push_struct();
    builder.int(entries.len() as i32);
    for (id, flags) in entries {
        builder.id(*id);
        builder.int(*flags as i32);
    }
    builder.pop(frame);
}

/// `registry.global(id, permissions, type, version, props)`.
pub fn global(id: u32, type_name: &str, version: u32, props: &[(&str, &str)]) -> Vec<u8> {
    structure(|b| {
        b.int(id as i32);
        b.int(0o710);
        b.string(Some(type_name));
        b.int(version as i32);
        dict(b, props);
    })
}

/// A global the daemon announces.
pub struct Announce<'a> {
    pub id: u32,
    pub type_name: &'static str,
    pub version: u32,
    pub props: &'a [(&'a str, &'a str)],
}

/// A loop, a core over a socketpair and the daemon's end, with the hello
/// and the client properties read.
pub fn setup() -> (EventLoop, Core, FakeDaemon) {
    let event_loop = EventLoop::new().expect("loop");
    let (ours, theirs) = UnixStream::pair().expect("socketpair");
    let core = Core::from_fd(OwnedFd::from(ours), Properties::new()).expect("core");
    let mut daemon = FakeDaemon {
        connection: Connection::new(OwnedFd::from(theirs)).unwrap(),
        seq: 0,
        binds: Vec::new(),
        bound: HashMap::new(),
        calls: Vec::new(),
        syncs: 0,
    };
    let hello = daemon.receive(&event_loop, 2);
    assert_eq!((hello[0].id, hello[0].opcode), (0, 1), "core.hello");
    assert_eq!(
        (hello[1].id, hello[1].opcode),
        (1, 2),
        "client.update_properties"
    );
    (event_loop, core, daemon)
}

/// Announces `globals` on the registry the client asked for (it must have
/// sent `get_registry` and its `sync` and nothing else since `setup`:
/// `core.registry()` was called, or an `Audio` was made), then completes
/// the registry's initial sync, so that the globals come before `Synced`.
pub fn announce(
    event_loop: &EventLoop,
    daemon: &mut FakeDaemon,
    registry: &Registry,
    globals: &[Announce<'_>],
) {
    let messages = daemon.receive(event_loop, 2);
    assert_eq!((messages[0].id, messages[0].opcode), (0, 5), "get_registry");
    let mut args = PodParser::new(&messages[0].body).push_struct().unwrap();
    assert_eq!(args.int(), Ok(3), "the registry's version");
    assert_eq!(args.int(), Ok(2), "the registry's id");
    for entry in globals {
        daemon.event(
            2,
            0,
            global(entry.id, entry.type_name, entry.version, entry.props),
        );
    }
    assert_eq!((messages[1].id, messages[1].opcode), (0, 2), "core.sync");
    daemon.answer_sync(&messages[1]);
    let deadline = Instant::now() + TIMEOUT;
    while !registry.is_synced() {
        assert!(Instant::now() < deadline, "timed out waiting for the sync");
        event_loop.dispatch(Some(Duration::from_millis(5))).unwrap();
    }
}

/// The interface names, for tests that build `Announce` entries.
pub const NODE: &str = interface::NODE;
pub const DEVICE: &str = interface::DEVICE;
pub const PORT: &str = interface::PORT;
pub const CLIENT: &str = interface::CLIENT;
pub const METADATA: &str = interface::METADATA;
pub const LINK: &str = interface::LINK;
