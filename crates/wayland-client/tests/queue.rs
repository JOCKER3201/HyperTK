// HyperTK, no upstream counterpart: integration test of
// hypertk-wayland-client's event queues against
// HyperWM's server core, after the client cases of libwayland 1.26.0's
// tests/queue-test.c and tests/proxy-test.c (MIT): events reach the queue
// of their proxy, roundtrips per queue, proxy wrappers, queue names,
// dispatch with a timeout, the prepare_read/read_events protocol and
// proxy tags.

mod support;

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use hypertk_wayland_client::core_interfaces::WL_CALLBACK_INTERFACE;
use hypertk_wayland_client::{Proxy, RawArgument};
use rustix::event::{PollFd, PollFlags};
use support::*;

fn counting(proxy: &Proxy) -> Rc<RefCell<Vec<u32>>> {
    let got: Rc<RefCell<Vec<u32>>> = Rc::default();
    let g = got.clone();
    proxy.set_dispatcher(move |opcode, mut args| {
        if opcode == PONG {
            g.borrow_mut().push(args.uint());
        }
    });
    got
}

#[test]
fn events_go_to_the_proxys_queue() {
    // queue-test.c queue_multiple_queues / queue_roundtrip.
    let _w = Watchdog::new("events_go_to_the_proxys_queue", 30);
    let (_server, conn) = connect_pair();
    let (_registry, compositor) = bind_compositor(&conn);
    let object = create_object(&compositor, b"", 0);
    conn.roundtrip().expect("roundtrip");
    let got = counting(&object);
    let queue = conn.create_queue(Some("side"));
    object.set_queue(Some(&queue));
    assert_eq!(object.queue(), queue);

    object.marshal(PING, vec![RawArgument::Uint(7)], None, 0);
    conn.roundtrip().expect("default roundtrip");
    assert!(
        got.borrow().is_empty(),
        "not dispatched from the default queue"
    );
    assert_eq!(queue.len(), 1, "read and queued on the side queue");

    assert_eq!(queue.dispatch_pending().expect("dispatch side"), 1);
    assert_eq!(*got.borrow(), vec![7]);

    object.marshal(PING, vec![RawArgument::Uint(8)], None, 0);
    queue.roundtrip().expect("roundtrip on the side queue");
    assert_eq!(*got.borrow(), vec![7, 8]);

    object.set_queue(None);
    assert_eq!(object.queue(), conn.default_queue());
    object.marshal(PING, vec![RawArgument::Uint(9)], None, 0);
    conn.roundtrip().expect("roundtrip");
    assert_eq!(*got.borrow(), vec![7, 8, 9]);
}

#[test]
fn proxy_wrapper_creates_on_its_queue() {
    // queue-test.c queue_set_queue_proxy_wrapper.
    let _w = Watchdog::new("proxy_wrapper_creates_on_its_queue", 30);
    let (_server, conn) = connect_pair();
    let queue = conn.create_queue(Some("wrapped"));
    let wrapper = conn.display().create_wrapper();
    assert!(wrapper.is_wrapper());
    assert_eq!(wrapper.id(), 1);
    assert_ne!(wrapper, conn.display(), "a different handle");
    wrapper.set_queue(Some(&queue));
    let callback = wrapper
        .marshal(
            0,
            vec![RawArgument::NewId(0)],
            Some(&WL_CALLBACK_INTERFACE),
            1,
        )
        .expect("sync through the wrapper");
    wrapper.destroy();
    assert!(wrapper.is_destroyed());
    assert!(!conn.display().is_destroyed(), "only the wrapper");
    assert_eq!(callback.queue(), queue);
    let done = Rc::new(Cell::new(false));
    let d = done.clone();
    callback.set_dispatcher(move |_, _| d.set(true));
    conn.roundtrip().expect("roundtrip");
    assert!(!done.get(), "the done event waits on the wrapped queue");
    assert_eq!(queue.len(), 1);
    queue.dispatch_pending().expect("dispatch");
    assert!(done.get());

    // A wrapper gets no dispatcher.
    let w2 = conn.display().create_wrapper();
    w2.set_dispatcher(|_, _| panic!("wrappers get no events"));
}

#[test]
fn queue_names() {
    // queue-test.c queue_names.
    let (_server, conn) = connect_pair();
    assert_eq!(
        conn.default_queue().name().as_deref(),
        Some("Default Queue")
    );
    assert_eq!(conn.create_queue(None).name(), None);
    assert_eq!(
        conn.create_queue(Some("Custom")).name().as_deref(),
        Some("Custom")
    );
    assert_eq!(conn.default_queue(), conn.display().queue());
    assert!(conn.create_queue(None).connection().is_some());
}

#[test]
fn dispatch_timeout_without_events() {
    // queue-test.c queue_dispatch_timeout.
    let _w = Watchdog::new("dispatch_timeout_without_events", 30);
    let (_server, conn) = connect_pair();
    conn.roundtrip().expect("roundtrip");
    let start = Instant::now();
    let n = conn
        .dispatch_timeout(Some(Duration::from_millis(50)))
        .expect("timeout is not an error");
    assert_eq!(n, 0);
    assert!(start.elapsed() >= Duration::from_millis(45));
}

#[test]
fn dispatch_pending_single() {
    // queue-test.c queue_dispatch_simple.
    let _w = Watchdog::new("dispatch_pending_single", 30);
    let (_server, conn) = connect_pair();
    let (_registry, compositor) = bind_compositor(&conn);
    let object = create_object(&compositor, b"", 0);
    conn.roundtrip().expect("roundtrip");
    let got = counting(&object);
    let queue = conn.create_queue(None);
    object.set_queue(Some(&queue));
    object.marshal(FLOOD, vec![RawArgument::Uint(3)], None, 0);
    conn.roundtrip().expect("roundtrip");
    assert_eq!(queue.len(), 3);
    assert_eq!(queue.dispatch_pending_single().expect("one"), 1);
    assert_eq!(*got.borrow(), vec![0]);
    assert_eq!(queue.dispatch_pending_single().expect("one"), 1);
    assert_eq!(queue.dispatch_pending_single().expect("one"), 1);
    assert_eq!(queue.dispatch_pending_single().expect("none"), 0);
    assert_eq!(*got.borrow(), vec![0, 1, 2]);
}

#[test]
fn prepare_read_and_read_events() {
    let _w = Watchdog::new("prepare_read_and_read_events", 30);
    let (_server, conn) = connect_pair();
    let (_registry, compositor) = bind_compositor(&conn);
    let object = create_object(&compositor, b"", 0);
    conn.roundtrip().expect("roundtrip");
    let got = counting(&object);

    object.marshal(PING, vec![RawArgument::Uint(1)], None, 0);
    conn.flush().expect("flush");
    // The loop of a toolkit: prepare, poll, read, dispatch.
    while got.borrow().is_empty() {
        while conn.prepare_read().is_err() {
            conn.dispatch_pending().expect("dispatch pending");
        }
        let fd = conn.get_fd();
        let mut fds = [PollFd::new(&fd, PollFlags::IN)];
        let ready = rustix::event::poll(&mut fds, None).expect("poll");
        if ready > 0 {
            conn.read_events().expect("read_events");
        } else {
            conn.cancel_read();
        }
        conn.dispatch_pending().expect("dispatch pending");
    }
    assert_eq!(*got.borrow(), vec![1]);

    // prepare_read refuses while the queue holds events.
    object.marshal(FLOOD, vec![RawArgument::Uint(2)], None, 0);
    let queue = conn.create_queue(None);
    object.set_queue(Some(&queue));
    conn.roundtrip().expect("roundtrip");
    assert_eq!(queue.len(), 2);
    let err = queue.prepare_read().expect_err("events are queued");
    assert_eq!(err.kind(), std::io::ErrorKind::WouldBlock);
    assert!(conn.prepare_read().is_ok(), "the default queue is empty");
    conn.cancel_read();
    queue.dispatch_pending().expect("dispatch");
    assert!(queue.prepare_read().is_ok());
    queue.connection().expect("alive").cancel_read();
}

#[test]
fn two_readers_on_one_thread() {
    // The multi-reader bookkeeping: only the last of several prepared
    // readers reads (display-test.c threading_* on one thread).
    let _w = Watchdog::new("two_readers_on_one_thread", 30);
    let (_server, conn) = connect_pair();
    let (_registry, compositor) = bind_compositor(&conn);
    let object = create_object(&compositor, b"", 0);
    conn.roundtrip().expect("roundtrip");
    let got = counting(&object);
    let queue = conn.create_queue(None);
    object.set_queue(Some(&queue));

    object.marshal(PING, vec![RawArgument::Uint(3)], None, 0);
    conn.flush().expect("flush");
    conn.prepare_read().expect("first reader");
    queue.prepare_read().expect("second reader");
    let fd = conn.get_fd();
    let mut fds = [PollFd::new(&fd, PollFlags::IN)];
    rustix::event::poll(&mut fds, None).expect("poll");
    conn.read_events()
        .expect("the first reader leaves the read to the other");
    assert_eq!(queue.len(), 0);
    conn.read_events().expect("the last reader reads");
    assert_eq!(queue.len(), 1);
    queue.dispatch_pending().expect("dispatch");
    assert_eq!(*got.borrow(), vec![3]);
}

#[test]
fn dispatcher_may_destroy_and_dispatch_again() {
    // queue-test.c queue_proxy_destroy: a dispatcher destroys a proxy whose
    // events are still queued; they are discarded.
    let _w = Watchdog::new("dispatcher_may_destroy_and_dispatch_again", 30);
    let (_server, conn) = connect_pair();
    let (_registry, compositor) = bind_compositor(&conn);
    let first = create_object(&compositor, b"", 0);
    let second = create_object(&compositor, b"", 0);
    conn.roundtrip().expect("roundtrip");
    let second_got = counting(&second);
    let victim = second.clone();
    let c = conn.clone();
    let first_calls = Rc::new(Cell::new(0));
    let fc = first_calls.clone();
    first.set_dispatcher(move |_, _| {
        fc.set(fc.get() + 1);
        victim.destroy();
        // Re-entering the connection from a dispatcher is allowed.
        let _ = c.dispatch_pending();
    });
    first.marshal(PING, vec![RawArgument::Uint(1)], None, 0);
    second.marshal(PING, vec![RawArgument::Uint(2)], None, 0);
    conn.roundtrip().expect("roundtrip");
    assert_eq!(first_calls.get(), 1);
    assert!(second_got.borrow().is_empty(), "discarded after destroy");
    assert!(second.is_destroyed());
    first.set_dispatcher(|_, _| {});
}

#[test]
fn proxy_tag() {
    // proxy-test.c proxy_tag.
    static TAG: &str = "hypertk test tag";
    let (_server, conn) = connect_pair();
    let display = conn.display();
    assert_eq!(display.tag(), None);
    display.set_tag(Some(TAG));
    assert!(std::ptr::eq(display.tag().expect("tag"), TAG));
}
