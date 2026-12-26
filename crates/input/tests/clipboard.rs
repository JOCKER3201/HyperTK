// HyperTK integration test, no upstream counterpart.
//
// The clipboard and the primary selection against a test compositor on
// HyperWM's server core (wl_data_device_manager v3 and
// zwp_primary_selection_device_manager_v1 over a socketpair): offers and
// `selection`, receiving through a pipe, owning a selection and answering
// the compositor's `send`, `cancelled`, MAX_TRANSFER, cancelling a
// transfer, and the local-only clipboard without the protocols. Request
// and event semantics from wayland.xml and primary-selection-unstable-v1.

mod support;

use std::cell::RefCell;
use std::io;
use std::os::fd::{AsRawFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use hypertk_core::EventLoop;
use hypertk_input::{Clipboard, MAX_TRANSFER, Seat, SelectionData, SelectionKind, TEXT_MIME_TYPES};
use hypertk_protocols::GlobalList;
use hypertk_wayland_client::{Connection, RawArgument};
use support::{Server, ServerState};

struct Fixture {
    server: Server,
    conn: Connection,
    event_loop: EventLoop,
    seat: Seat,
    clipboard: Clipboard,
    changes: Rc<RefCell<Vec<SelectionKind>>>,
}

impl Fixture {
    fn new(selections: bool) -> Fixture {
        let (client_socket, server_socket) = UnixStream::pair().expect("socketpair");
        let server = Server::start_with(server_socket, selections);
        let event_loop = EventLoop::new().expect("event loop");
        let conn = Connection::connect_to_fd(client_socket.into()).expect("connect");
        let globals = GlobalList::new(&conn).expect("registry");
        let seat = Seat::new(&conn, &globals, &event_loop).expect("seat");
        let clipboard = Clipboard::new(&conn, &globals, &seat, &event_loop).expect("clipboard");
        let changes = Rc::new(RefCell::new(Vec::new()));
        let c = changes.clone();
        clipboard.set_change_handler(move |kind| c.borrow_mut().push(kind));
        conn.roundtrip().expect("roundtrip");
        conn.roundtrip().expect("roundtrip");
        Fixture {
            server,
            conn,
            event_loop,
            seat,
            clipboard,
            changes,
        }
    }

    fn post(&self, job: impl FnOnce(&mut ServerState) + Send + 'static) {
        self.server.run(job);
        self.conn.roundtrip().expect("roundtrip");
    }

    /// Dispatches the loop (and flushes the connection) until `cond`.
    fn wait(&self, what: &str, cond: impl Fn() -> bool) {
        let deadline = Instant::now() + Duration::from_secs(10);
        while !cond() {
            assert!(Instant::now() < deadline, "timed out waiting for {what}");
            self.conn.flush().ok();
            self.event_loop
                .dispatch(Some(Duration::from_millis(5)))
                .expect("loop dispatch");
        }
    }

    /// The receives the server has seen (moved out of the server).
    fn take_receives(&self) -> Vec<(u32, String, OwnedFd)> {
        self.server.query(|s| {
            support::collect(s);
            std::mem::take(&mut s.receives)
        })
    }

    fn destroyed_offers(&self) -> Vec<u32> {
        self.server.query(|s| {
            support::collect(s);
            s.destroyed_offers.clone()
        })
    }
}

fn write_all(fd: &OwnedFd, mut bytes: &[u8]) -> io::Result<()> {
    while !bytes.is_empty() {
        let n = rustix::io::write(fd, bytes)?;
        bytes = &bytes[n..];
    }
    Ok(())
}

fn read_all(fd: &OwnedFd) -> Vec<u8> {
    let mut out = Vec::new();
    let mut buf = [0u8; 4096];
    loop {
        match rustix::io::read(fd, &mut buf) {
            Ok(0) => return out,
            Ok(n) => out.extend_from_slice(&buf[..n]),
            Err(rustix::io::Errno::INTR) => continue,
            Err(e) => panic!("read: {e}"),
        }
    }
}

#[test]
fn offers_and_receiving() {
    let done = Arc::new(AtomicBool::new(false));
    support::watchdog("clipboard offers", 30, done.clone());
    let f = Fixture::new(true);
    assert!(f.clipboard.has_primary());
    assert!(f.clipboard.mime_types(SelectionKind::Clipboard).is_empty());
    assert!(!f.clipboard.has_text(SelectionKind::Clipboard));

    // An offer with a non-text and a text type becomes the selection.
    let first = f
        .server
        .query(|s| support::offer_selection(s, false, &["image/png", "text/plain;charset=utf-8"]));
    f.conn.roundtrip().expect("roundtrip");
    assert_eq!(
        f.clipboard.mime_types(SelectionKind::Clipboard),
        ["image/png", "text/plain;charset=utf-8"]
    );
    assert!(f.clipboard.has_text(SelectionKind::Clipboard));
    assert!(!f.clipboard.owns(SelectionKind::Clipboard));
    assert_eq!(*f.changes.borrow(), [SelectionKind::Clipboard]);

    // receive_text asks for the first text type the offer has and reads
    // what the other client writes until it closes the pipe.
    let text: Rc<RefCell<Option<Option<String>>>> = Rc::default();
    let t = text.clone();
    let transfer = f
        .clipboard
        .receive_text(SelectionKind::Clipboard, move |r| *t.borrow_mut() = Some(r));
    assert!(transfer.is_active());
    let receives = {
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            f.conn.flush().ok();
            let r = f.take_receives();
            if !r.is_empty() {
                break r;
            }
            assert!(Instant::now() < deadline, "no receive request");
        }
    };
    assert_eq!(receives.len(), 1);
    let (offer, mime, fd) = receives.into_iter().next().expect("receive");
    assert_eq!(offer, first);
    assert_eq!(mime, "text/plain;charset=utf-8");
    write_all(&fd, "héllo wörld".as_bytes()).expect("write");
    drop(fd);
    f.wait("the text", || text.borrow().is_some());
    assert_eq!(text.borrow().clone(), Some(Some("héllo wörld".to_owned())));
    assert!(!transfer.is_active());

    // A new selection replaces (and destroys) the previous offer.
    let second = f
        .server
        .query(|s| support::offer_selection(s, false, &["UTF8_STRING"]));
    f.conn.roundtrip().expect("roundtrip");
    f.conn.roundtrip().expect("roundtrip");
    assert_eq!(
        f.clipboard.mime_types(SelectionKind::Clipboard),
        ["UTF8_STRING"]
    );
    assert!(f.destroyed_offers().contains(&first));
    assert!(!f.destroyed_offers().contains(&second));

    // A receive with a mime type the offer has, as raw bytes.
    let bytes: Rc<RefCell<Option<io::Result<Vec<u8>>>>> = Rc::default();
    let b = bytes.clone();
    let _transfer = f
        .clipboard
        .receive(SelectionKind::Clipboard, "UTF8_STRING", move |r| {
            *b.borrow_mut() = Some(r)
        });
    f.conn.flush().ok();
    let (_, mime, fd) = loop {
        if let Some(r) = f.take_receives().pop() {
            break r;
        }
    };
    assert_eq!(mime, "UTF8_STRING");
    write_all(&fd, b"\x00\x01binary").expect("write");
    drop(fd);
    f.wait("the bytes", || bytes.borrow().is_some());
    assert_eq!(
        bytes.borrow_mut().take().expect("done").expect("ok"),
        b"\x00\x01binary"
    );

    // selection(null) clears it.
    f.changes.borrow_mut().clear();
    f.post(|s| support::clear_selection(s, false));
    assert!(f.clipboard.mime_types(SelectionKind::Clipboard).is_empty());
    assert_eq!(*f.changes.borrow(), [SelectionKind::Clipboard]);
    assert!(f.destroyed_offers().contains(&second));
    // With no selection, text is None (answered on the loop).
    let none: Rc<RefCell<Option<Option<String>>>> = Rc::default();
    let n = none.clone();
    let _t = f
        .clipboard
        .receive_text(SelectionKind::Clipboard, move |r| *n.borrow_mut() = Some(r));
    f.wait("the empty answer", || none.borrow().is_some());
    assert_eq!(none.borrow().clone(), Some(None));

    // The primary selection works the same way.
    f.changes.borrow_mut().clear();
    f.server
        .query(|s| support::offer_selection(s, true, &["text/plain", "TEXT"]));
    f.conn.roundtrip().expect("roundtrip");
    assert_eq!(*f.changes.borrow(), [SelectionKind::Primary]);
    assert_eq!(
        f.clipboard.mime_types(SelectionKind::Primary),
        ["text/plain", "TEXT"]
    );
    let primary: Rc<RefCell<Option<Option<String>>>> = Rc::default();
    let p = primary.clone();
    let _t = f
        .clipboard
        .receive_text(SelectionKind::Primary, move |r| *p.borrow_mut() = Some(r));
    f.conn.flush().ok();
    let (_, mime, fd) = loop {
        if let Some(r) = f.take_receives().pop() {
            break r;
        }
    };
    assert_eq!(mime, "text/plain", "first of TEXT_MIME_TYPES offered");
    write_all(&fd, b"middle").expect("write");
    drop(fd);
    f.wait("the primary text", || primary.borrow().is_some());
    assert_eq!(primary.borrow().clone(), Some(Some("middle".to_owned())));
    assert!(f.clipboard.mime_types(SelectionKind::Clipboard).is_empty());

    done.store(true, Ordering::SeqCst);
}

#[test]
fn owning_and_serving() {
    let done = Arc::new(AtomicBool::new(false));
    support::watchdog("clipboard owning", 30, done.clone());
    let f = Fixture::new(true);

    assert!(f.clipboard.set_text(SelectionKind::Clipboard, "copied ✓"));
    assert!(f.clipboard.owns(SelectionKind::Clipboard));
    assert_eq!(*f.changes.borrow(), [SelectionKind::Clipboard]);
    assert_eq!(
        f.clipboard.mime_types(SelectionKind::Clipboard),
        TEXT_MIME_TYPES
    );
    f.conn.roundtrip().expect("roundtrip");
    let serial = f.seat.last_serial();
    let (source, mimes, selections) = f.server.query(|s| {
        let (primary, source, serial) = *s.selections.last().expect("set_selection");
        assert!(!primary);
        let mimes = s.source(source).expect("source").mimes.borrow().clone();
        (source, mimes, (source, serial))
    });
    assert_ne!(source, 0);
    assert_eq!(mimes, TEXT_MIME_TYPES, "offered in order of preference");
    assert_eq!(selections.1, serial, "the seat's last serial");

    // The compositor asks for the data: send(mime, fd).
    let read_end: Arc<Mutex<Option<OwnedFd>>> = Arc::default();
    let r = read_end.clone();
    f.post(move |s| {
        let (read, write) = rustix::pipe::pipe().expect("pipe");
        s.source(source).expect("source").resource.post_event(
            1,
            vec![
                RawArgument::Str(Some("UTF8_STRING".into())),
                RawArgument::Fd(write.as_raw_fd()),
            ],
        );
        *r.lock().unwrap() = Some(read);
    });
    let read = read_end.lock().unwrap().take().expect("read end");
    // The data is written on the loop; the fd is closed afterwards.
    f.event_loop
        .dispatch(Some(Duration::from_millis(20)))
        .expect("dispatch");
    assert_eq!(read_all(&read), "copied ✓".as_bytes());

    // A mime type the source does not have: the fd is just closed.
    let r = read_end.clone();
    f.post(move |s| {
        let (read, write) = rustix::pipe::pipe().expect("pipe");
        s.source(source).expect("source").resource.post_event(
            1,
            vec![
                RawArgument::Str(Some("image/png".into())),
                RawArgument::Fd(write.as_raw_fd()),
            ],
        );
        *r.lock().unwrap() = Some(read);
    });
    let read = read_end.lock().unwrap().take().expect("read end");
    assert!(read_all(&read).is_empty());

    // Reading back the own selection comes from memory on the loop.
    let own: Rc<RefCell<Option<Option<String>>>> = Rc::default();
    let o = own.clone();
    let _t = f
        .clipboard
        .receive_text(SelectionKind::Clipboard, move |r| *o.borrow_mut() = Some(r));
    assert!(own.borrow().is_none(), "not synchronous");
    f.wait("the own text", || own.borrow().is_some());
    assert_eq!(own.borrow().clone(), Some(Some("copied ✓".to_owned())));

    // A large selection is written in pieces as the reader drains the
    // pipe (more than a pipe's 64 KiB buffer).
    let big: Vec<u8> = (0..300_000u32).map(|i| (i % 251) as u8).collect();
    let data = SelectionData {
        entries: vec![("application/octet-stream".into(), Rc::from(big.clone()))],
    };
    assert!(f.clipboard.set_selection(SelectionKind::Clipboard, data));
    f.conn.roundtrip().expect("roundtrip");
    let big_source = f
        .server
        .query(|s| s.selections.last().expect("set_selection").1);
    assert_ne!(big_source, source, "a new source");
    let r = read_end.clone();
    f.post(move |s| {
        let (read, write) = rustix::pipe::pipe().expect("pipe");
        s.source(big_source).expect("source").resource.post_event(
            1,
            vec![
                RawArgument::Str(Some("application/octet-stream".into())),
                RawArgument::Fd(write.as_raw_fd()),
            ],
        );
        *r.lock().unwrap() = Some(read);
    });
    let read = read_end.lock().unwrap().take().expect("read end");
    let reader = std::thread::spawn(move || read_all(&read));
    let deadline = Instant::now() + Duration::from_secs(10);
    while !reader.is_finished() {
        assert!(Instant::now() < deadline, "large write did not finish");
        f.event_loop
            .dispatch(Some(Duration::from_millis(5)))
            .expect("dispatch");
    }
    assert_eq!(reader.join().expect("reader"), big);

    // Another client takes the selection: cancelled.
    f.changes.borrow_mut().clear();
    f.post(move |s| {
        s.source(big_source)
            .expect("source")
            .resource
            .post_event(2, vec![]);
    });
    assert!(!f.clipboard.owns(SelectionKind::Clipboard));
    assert_eq!(*f.changes.borrow(), [SelectionKind::Clipboard]);

    // The primary selection: set and clear.
    f.changes.borrow_mut().clear();
    assert!(f.clipboard.set_text(SelectionKind::Primary, "selected"));
    f.conn.roundtrip().expect("roundtrip");
    let (primary, psource, _) = f
        .server
        .query(|s| *s.selections.last().expect("set_selection"));
    assert!(primary);
    assert_ne!(psource, 0);
    f.clipboard.clear(SelectionKind::Primary);
    f.conn.roundtrip().expect("roundtrip");
    assert!(!f.clipboard.owns(SelectionKind::Primary));
    let last = f
        .server
        .query(|s| *s.selections.last().expect("set_selection"));
    assert_eq!((last.0, last.1), (true, 0), "set_selection(null)");
    assert_eq!(
        *f.changes.borrow(),
        [SelectionKind::Primary, SelectionKind::Primary]
    );

    done.store(true, Ordering::SeqCst);
}

#[test]
fn transfer_limits_and_cancelling() {
    let done = Arc::new(AtomicBool::new(false));
    support::watchdog("clipboard limits", 60, done.clone());
    let f = Fixture::new(true);
    f.server
        .query(|s| support::offer_selection(s, false, &["application/octet-stream"]));
    f.conn.roundtrip().expect("roundtrip");

    // More than MAX_TRANSFER bytes: an error, and reading stops.
    let result: Rc<RefCell<Option<io::Result<Vec<u8>>>>> = Rc::default();
    let r = result.clone();
    let transfer = f.clipboard.receive(
        SelectionKind::Clipboard,
        "application/octet-stream",
        move |res| *r.borrow_mut() = Some(res),
    );
    f.conn.flush().ok();
    let (_, _, fd) = loop {
        if let Some(r) = f.take_receives().pop() {
            break r;
        }
    };
    let writer = std::thread::spawn(move || {
        let chunk = vec![7u8; 1 << 20];
        let mut total = 0usize;
        while total <= MAX_TRANSFER {
            match rustix::io::write(&fd, &chunk) {
                Ok(n) => total += n,
                Err(rustix::io::Errno::INTR) => {}
                // The reader closed the pipe.
                Err(_) => break,
            }
        }
        total
    });
    f.wait("the size error", || result.borrow().is_some());
    let err = result
        .borrow_mut()
        .take()
        .expect("done")
        .expect_err("too large");
    assert_eq!(err.kind(), io::ErrorKind::InvalidData);
    drop(transfer);
    let written = writer.join().expect("writer");
    assert!(written > MAX_TRANSFER - (1 << 20));

    // Dropping a Transfer cancels it: the callback never runs.
    let called = Rc::new(RefCell::new(false));
    let c = called.clone();
    let transfer = f.clipboard.receive(
        SelectionKind::Clipboard,
        "application/octet-stream",
        move |_| *c.borrow_mut() = true,
    );
    drop(transfer);
    f.conn.flush().ok();
    let start = Instant::now();
    let fd = loop {
        if let Some(r) = f.take_receives().pop() {
            break r.2;
        }
        assert!(start.elapsed() < Duration::from_secs(5), "no receive");
    };
    // The pipe's read end is gone: writing fails (EPIPE) or is ignored.
    let _ = rustix::io::write(&fd, b"late");
    drop(fd);
    let end = Instant::now() + Duration::from_millis(100);
    while Instant::now() < end {
        f.event_loop
            .dispatch(Some(Duration::from_millis(5)))
            .expect("dispatch");
    }
    assert!(!*called.borrow(), "cancelled transfers do not call back");

    done.store(true, Ordering::SeqCst);
}

#[test]
fn local_only_without_the_protocols() {
    let done = Arc::new(AtomicBool::new(false));
    support::watchdog("clipboard local", 30, done.clone());
    let f = Fixture::new(false);
    assert!(!f.clipboard.has_primary());
    assert!(
        !f.clipboard.set_text(SelectionKind::Clipboard, "local"),
        "false: no protocol"
    );
    assert!(f.clipboard.owns(SelectionKind::Clipboard));
    assert!(f.clipboard.has_text(SelectionKind::Clipboard));
    let text: Rc<RefCell<Option<Option<String>>>> = Rc::default();
    let t = text.clone();
    let _t = f
        .clipboard
        .receive_text(SelectionKind::Clipboard, move |r| *t.borrow_mut() = Some(r));
    f.wait("the local text", || text.borrow().is_some());
    assert_eq!(text.borrow().clone(), Some(Some("local".to_owned())));
    // A mime type it does not have.
    let missing: Rc<RefCell<Option<io::Result<Vec<u8>>>>> = Rc::default();
    let m = missing.clone();
    let _t = f
        .clipboard
        .receive(SelectionKind::Clipboard, "image/png", move |r| {
            *m.borrow_mut() = Some(r)
        });
    f.wait("the missing type", || missing.borrow().is_some());
    assert_eq!(
        missing
            .borrow_mut()
            .take()
            .expect("done")
            .expect_err("no such type")
            .kind(),
        io::ErrorKind::NotFound
    );
    f.clipboard.clear(SelectionKind::Clipboard);
    assert!(!f.clipboard.owns(SelectionKind::Clipboard));
    assert!(f.clipboard.mime_types(SelectionKind::Clipboard).is_empty());
    done.store(true, Ordering::SeqCst);
}
