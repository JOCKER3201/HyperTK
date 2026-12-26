//! HyperTK, no upstream counterpart: tests of the socket lookup and the
//! framing. Expectations: the rules of PipeWire 1.6.12's
//! `src/modules/module-protocol-native/local-socket.c` (`get_remote`,
//! `get_runtime_dir`, `try_connect_name`) and the header layout of
//! `connection.c` (written out by hand, little endian).

#![cfg(target_endian = "little")]

mod protocol_support;

use std::ffi::OsString;
use std::io::{ErrorKind, Read, Write};
use std::os::fd::OwnedFd;
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::PathBuf;
use std::time::{Duration, Instant};

use hypertk_core::testing::ShortTempDir;
use hypertk_pipewire::connection::{
    Connection, Message, SocketAddress, decode_header, encode_header,
};
use hypertk_pipewire::{ConnectOptions, Error, socket_candidates};

fn path(text: &str) -> SocketAddress {
    SocketAddress::Path(PathBuf::from(text))
}

fn with_runtime(remote: Option<&str>) -> ConnectOptions {
    ConnectOptions {
        remote: remote.map(str::to_string),
        xdg_runtime_dir: Some(PathBuf::from("/r")),
        ..ConnectOptions::default()
    }
}

#[test]
fn socket_lookup_follows_local_socket_c() {
    assert_eq!(
        socket_candidates(&with_runtime(None)),
        vec![path("/r/pipewire-0"), path("/run/pipewire/pipewire-0")]
    );
    let mut options = with_runtime(None);
    options.pipewire_runtime_dir = Some(PathBuf::from("/p"));
    options.user_profile = Some(PathBuf::from("/u"));
    assert_eq!(
        socket_candidates(&options),
        vec![path("/p/pipewire-0"), path("/run/pipewire/pipewire-0")]
    );
    options.pipewire_runtime_dir = None;
    assert_eq!(
        socket_candidates(&options),
        vec![path("/r/pipewire-0"), path("/run/pipewire/pipewire-0")]
    );
    options.xdg_runtime_dir = None;
    assert_eq!(
        socket_candidates(&options),
        vec![path("/u/pipewire-0"), path("/run/pipewire/pipewire-0")]
    );
    assert_eq!(
        socket_candidates(&ConnectOptions::default()),
        vec![path("/run/pipewire/pipewire-0")]
    );
    assert_eq!(
        socket_candidates(&with_runtime(Some("/abs/sock"))),
        vec![path("/abs/sock")]
    );
    assert_eq!(
        socket_candidates(&with_runtime(Some("@name"))),
        vec![SocketAddress::Abstract(b"name".to_vec())]
    );
    assert_eq!(
        socket_candidates(&with_runtime(Some("pipewire-1"))),
        vec![path("/r/pipewire-1"), path("/run/pipewire/pipewire-1")]
    );
    assert_eq!(
        socket_candidates(&with_runtime(Some(r#"["a", "/b"]"#))),
        vec![path("/r/a"), path("/run/pipewire/a"), path("/b")]
    );
    // An empty remote is the default.
    assert_eq!(
        socket_candidates(&with_runtime(Some(""))),
        vec![path("/r/pipewire-0"), path("/run/pipewire/pipewire-0")]
    );
}

#[test]
fn options_from_a_lookup() {
    let lookup = |values: &'static [(&'static str, &'static str)]| {
        move |name: &str| {
            values
                .iter()
                .find(|(key, _)| *key == name)
                .map(|(_, value)| OsString::from(value))
        }
    };
    let options = ConnectOptions::from_lookup(lookup(&[
        ("PIPEWIRE_REMOTE", ""),
        ("XDG_RUNTIME_DIR", "/r"),
        ("PIPEWIRE_RUNTIME_DIR", "/p"),
        ("USERPROFILE", "/u"),
    ]));
    assert_eq!(options.remote, None);
    assert_eq!(options.xdg_runtime_dir, Some(PathBuf::from("/r")));
    assert_eq!(options.pipewire_runtime_dir, Some(PathBuf::from("/p")));
    assert_eq!(options.user_profile, Some(PathBuf::from("/u")));
    assert!(options.properties.is_empty());
    let options = ConnectOptions::from_lookup(lookup(&[("PIPEWIRE_REMOTE", "custom")]));
    assert_eq!(options.remote.as_deref(), Some("custom"));
    assert_eq!(options.xdg_runtime_dir, None);
}

#[test]
fn header_layout() {
    let header = encode_header(0, 1, 24, 0, 0);
    assert_eq!(
        header,
        [0, 0, 0, 0, 0x18, 0, 0, 0x01, 0, 0, 0, 0, 0, 0, 0, 0]
    );
    assert_eq!(decode_header(&header), (0, 1, 24, 0, 0));
    let header = encode_header(7, 0xff, 0x00ff_ffff, 9, 2);
    assert_eq!(decode_header(&header), (7, 0xff, 0x00ff_ffff, 9, 2));
}

/// A connected pair: a `Connection` and the raw other end.
fn pair() -> (Connection, UnixStream) {
    let (ours, theirs) = UnixStream::pair().expect("socketpair");
    let connection = Connection::new(OwnedFd::from(ours)).expect("connection");
    theirs
        .set_read_timeout(Some(Duration::from_secs(10)))
        .expect("timeout");
    (connection, theirs)
}

/// Receives until at least `count` messages arrived (bounded).
fn receive(connection: &mut Connection, count: usize) -> Vec<Message> {
    let deadline = Instant::now() + Duration::from_secs(10);
    let mut messages = Vec::new();
    while messages.len() < count {
        assert!(Instant::now() < deadline, "timed out receiving");
        messages.extend(connection.receive().expect("receive"));
        if messages.len() < count {
            std::thread::sleep(Duration::from_millis(5));
        }
    }
    messages
}

fn frame(id: u32, opcode: u8, seq: u32, body: &[u8]) -> Vec<u8> {
    let mut bytes = encode_header(id, opcode, body.len() as u32, seq, 0).to_vec();
    bytes.extend_from_slice(body);
    bytes
}

#[test]
fn message_split_over_two_reads() {
    let (mut connection, mut peer) = pair();
    let bytes = frame(3, 2, 5, &[1, 2, 3, 4, 5, 6, 7, 8]);
    peer.write_all(&bytes[..10]).unwrap();
    assert!(connection.receive().unwrap().is_empty());
    peer.write_all(&bytes[10..]).unwrap();
    let messages = receive(&mut connection, 1);
    assert_eq!(messages.len(), 1);
    assert_eq!(messages[0].id, 3);
    assert_eq!(messages[0].opcode, 2);
    assert_eq!(messages[0].seq, 5);
    assert_eq!(messages[0].body, [1, 2, 3, 4, 5, 6, 7, 8]);
    assert!(messages[0].fds.is_empty());
}

#[test]
fn two_messages_in_one_read() {
    let (mut connection, mut peer) = pair();
    let mut bytes = frame(0, 1, 0, &[9; 8]);
    bytes.extend(frame(1, 0, 1, &[]));
    peer.write_all(&bytes).unwrap();
    let messages = receive(&mut connection, 2);
    assert_eq!(messages.len(), 2);
    assert_eq!(
        (messages[0].id, messages[0].opcode, messages[0].seq),
        (0, 1, 0)
    );
    assert_eq!(messages[0].body, [9; 8]);
    assert_eq!(
        (messages[1].id, messages[1].opcode, messages[1].seq),
        (1, 0, 1)
    );
    assert!(messages[1].body.is_empty());
}

#[test]
fn message_with_two_fds() {
    let (ours, theirs) = UnixStream::pair().expect("socketpair");
    let mut sender = Connection::new(OwnedFd::from(ours)).unwrap();
    let mut receiver = Connection::new(OwnedFd::from(theirs)).unwrap();
    let (read_end, write_end) = rustix::pipe::pipe().expect("pipe");
    sender
        .send(Message {
            id: 4,
            opcode: 6,
            seq: 2,
            body: vec![0; 16],
            fds: vec![read_end, write_end],
        })
        .unwrap();
    assert!(!sender.wants_write());
    let mut messages = receive(&mut receiver, 1);
    let message = messages.remove(0);
    assert_eq!((message.id, message.opcode, message.seq), (4, 6, 2));
    assert_eq!(message.fds.len(), 2);
    // The fds are the pipe's ends: what goes into the second comes out of
    // the first.
    let mut fds = message.fds.into_iter();
    let read_end = std::fs::File::from(fds.next().unwrap());
    let mut write_end = std::fs::File::from(fds.next().unwrap());
    write_end.write_all(b"hi").unwrap();
    drop(write_end);
    let mut text = String::new();
    (&read_end).read_to_string(&mut text).unwrap();
    assert_eq!(text, "hi");
}

#[test]
fn more_fds_announced_than_received_is_broken_framing() {
    let (mut connection, mut peer) = pair();
    let mut bytes = encode_header(2, 0, 0, 0, 1).to_vec();
    bytes.extend_from_slice(&[]);
    peer.write_all(&bytes).unwrap();
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        match connection.receive() {
            Err(error) => {
                assert_eq!(error.kind(), ErrorKind::InvalidData);
                break;
            }
            Ok(messages) => assert!(messages.is_empty()),
        }
        assert!(Instant::now() < deadline);
        std::thread::sleep(Duration::from_millis(5));
    }
}

#[test]
fn peer_closing_is_unexpected_eof() {
    let (mut connection, mut peer) = pair();
    peer.write_all(&frame(0, 1, 0, &[])).unwrap();
    drop(peer);
    // The message that came before the close is delivered first.
    let messages = connection.receive().unwrap();
    assert_eq!(messages.len(), 1);
    let error = connection.receive().unwrap_err();
    assert_eq!(error.kind(), ErrorKind::UnexpectedEof);
}

#[test]
fn sent_messages_arrive_framed() {
    let (mut connection, mut peer) = pair();
    connection
        .send(Message {
            id: 0,
            opcode: 2,
            seq: 7,
            body: vec![1, 2, 3, 4, 5, 6, 7, 8],
            fds: Vec::new(),
        })
        .unwrap();
    assert!(connection.flush().unwrap());
    let mut bytes = [0u8; 24];
    peer.read_exact(&mut bytes).unwrap();
    assert_eq!(&bytes[..16], &encode_header(0, 2, 8, 7, 0));
    assert_eq!(&bytes[16..], &[1, 2, 3, 4, 5, 6, 7, 8]);
}

#[test]
fn a_full_socket_queues_and_flushes_later() {
    let (mut connection, mut peer) = pair();
    let body = vec![0x5a; 64 * 1024];
    let mut sent = 0;
    while !connection.wants_write() {
        connection
            .send(Message {
                id: 2,
                opcode: 1,
                seq: sent,
                body: body.clone(),
                fds: Vec::new(),
            })
            .unwrap();
        sent += 1;
        assert!(sent < 1000, "the socket never filled");
    }
    let total = sent as usize * (16 + body.len());
    let reader = std::thread::spawn(move || {
        let mut received = vec![0u8; total];
        peer.read_exact(&mut received).unwrap();
        received
    });
    let deadline = Instant::now() + Duration::from_secs(10);
    while !connection.flush().unwrap() {
        assert!(Instant::now() < deadline, "flush never finished");
        std::thread::sleep(Duration::from_millis(1));
    }
    let received = reader.join().unwrap();
    for index in 0..sent as usize {
        let at = index * (16 + body.len());
        let header: [u8; 16] = received[at..at + 16].try_into().unwrap();
        assert_eq!(
            decode_header(&header),
            (2, 1, body.len() as u32, index as u32, 0)
        );
    }
}

#[test]
fn connect_finds_a_listening_socket_and_reports_no_daemon() {
    let dir = ShortTempDir::new("pwconn").unwrap();
    let listener = UnixListener::bind(dir.path().join("pipewire-0")).unwrap();
    let options = ConnectOptions {
        xdg_runtime_dir: Some(dir.path().to_path_buf()),
        ..ConnectOptions::default()
    };
    let connection = Connection::connect(&options).expect("connect");
    let (_accepted, _) = listener.accept().unwrap();
    drop(connection);

    let options = ConnectOptions {
        remote: Some(dir.path().join("missing").to_string_lossy().into_owned()),
        ..ConnectOptions::default()
    };
    match Connection::connect(&options) {
        Err(Error::NoDaemon(error)) => assert_eq!(error.kind(), ErrorKind::NotFound),
        Err(other) => panic!("unexpected error {other}"),
        Ok(_) => panic!("connected to a missing socket"),
    }
}
