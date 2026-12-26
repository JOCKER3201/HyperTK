// HyperTK, no upstream counterpart: integration test of object ids,
// delete_id and zombie objects in
// hypertk-wayland-client against HyperWM's server core, after
// libwayland 1.26.0's tests/display-test.c (MIT) zombie_fd and
// zombie_fd_errant_consumption: events for a proxy the client destroyed are
// consumed with their fds closed, the id stays reserved until delete_id and
// is reused afterwards, and object arguments naming a destroyed proxy are
// null.

mod support;

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use hypertk_wayland_client::RawArgument;
use support::*;

#[test]
fn zombie_fd_is_closed() {
    let _w = Watchdog::new("zombie_fd_is_closed", 30);
    let (server, conn) = connect_pair();
    let (_registry, compositor) = bind_compositor(&conn);
    let object = create_object(&compositor, b"", 0);
    conn.roundtrip().expect("roundtrip");
    let id = object.id();

    // ask_fd, then the destructor in the same flush: the server answers
    // fd_event before it handles the destroy.
    object.marshal(ASK_FD, vec![], None, 0);
    object.marshal_destroy(DESTROY, vec![]);
    assert!(object.is_destroyed());
    assert!(conn.knows_id(id), "the zombie keeps the id");

    conn.roundtrip().expect("roundtrip");
    let read_end = server.fds.try_recv().expect("the server sent a pipe");
    assert!(
        writer_closed(&read_end),
        "the fd of the zombie's event was closed"
    );
    assert!(!conn.knows_id(id), "delete_id freed the zombie");
    assert_eq!(server.seen().last(), Some(&Seen::Destroyed(id)));

    // The id is free again. The roundtrip's callback was freed after it
    // (done is dispatched after the display queue's delete_ids), so the
    // free list hands out the callback's id first, then this one.
    let callback_id = id + 1;
    let next = create_object(&compositor, b"", 0);
    let after = create_object(&compositor, b"", 0);
    assert_eq!((next.id(), after.id()), (callback_id, id));
    conn.roundtrip().expect("roundtrip");
}

#[test]
fn fd_event_received_while_alive() {
    let _w = Watchdog::new("fd_event_received_while_alive", 30);
    let (server, conn) = connect_pair();
    let (_registry, compositor) = bind_compositor(&conn);
    let object = create_object(&compositor, b"", 0);
    let fd = Rc::new(RefCell::new(None));
    let f = fd.clone();
    object.set_dispatcher(move |opcode, mut args| {
        if opcode == FD_EVENT {
            *f.borrow_mut() = Some(args.fd());
        }
    });
    object.marshal(ASK_FD, vec![], None, 0);
    conn.roundtrip().expect("roundtrip");
    let read_end = server.fds.try_recv().expect("pipe");
    let write_end = fd.borrow_mut().take().expect("the dispatcher owns the fd");
    assert!(!writer_closed(&read_end), "the client holds the write end");
    rustix::io::write(&write_end, b"ok").expect("write");
    let mut buf = [0u8; 2];
    assert_eq!(rustix::io::read(&read_end, &mut buf).expect("read"), 2);
    drop(write_end);
    assert!(writer_closed(&read_end));
}

#[test]
fn queued_events_of_a_destroyed_proxy_are_discarded() {
    // zombie_fd_errant_consumption: the fd event is already queued when the
    // proxy is destroyed; dispatch drops it and closes the fd.
    let _w = Watchdog::new("queued_events_of_a_destroyed_proxy_are_discarded", 30);
    let (server, conn) = connect_pair();
    let (_registry, compositor) = bind_compositor(&conn);
    let object = create_object(&compositor, b"", 0);
    conn.roundtrip().expect("roundtrip");
    let queue = conn.create_queue(Some("held"));
    object.set_queue(Some(&queue));
    let calls = Rc::new(Cell::new(0));
    let c = calls.clone();
    object.set_dispatcher(move |_, _| c.set(c.get() + 1));
    object.marshal(ASK_FD, vec![], None, 0);
    conn.roundtrip().expect("roundtrip on the default queue");
    assert_eq!(queue.len(), 1, "fd_event waits on the held queue");
    let read_end = server.fds.try_recv().expect("pipe");
    assert!(!writer_closed(&read_end), "the queued event holds the fd");
    object.marshal_destroy(DESTROY, vec![]);
    assert_eq!(queue.dispatch_pending().expect("dispatch"), 1);
    assert_eq!(calls.get(), 0, "discarded");
    assert!(writer_closed(&read_end), "and its fd closed");
    conn.roundtrip().expect("roundtrip");
}

#[test]
fn object_argument_naming_a_destroyed_proxy_is_null() {
    let _w = Watchdog::new("object_argument_naming_a_destroyed_proxy_is_null", 30);
    let (_server, conn) = connect_pair();
    let (_registry, compositor) = bind_compositor(&conn);
    let object = create_object(&compositor, b"", 0);
    let peer = create_object(&compositor, b"", 0);
    conn.roundtrip().expect("roundtrip");
    let got: Rc<RefCell<Vec<Option<u32>>>> = Rc::default();
    let g = got.clone();
    object.set_dispatcher(move |opcode, mut args| {
        if opcode == PEER {
            g.borrow_mut().push(args.object().map(|p| p.id()));
        }
    });

    object.marshal(ECHO_PEER, vec![RawArgument::Object(peer.id())], None, 0);
    conn.roundtrip().expect("roundtrip");
    assert_eq!(*got.borrow(), vec![Some(peer.id())]);

    // The event arrives after the client destroyed the peer (zombie).
    object.marshal(ECHO_PEER, vec![RawArgument::Object(peer.id())], None, 0);
    peer.destroy();
    conn.roundtrip().expect("roundtrip");
    assert_eq!(*got.borrow(), vec![Some(peer.id()), None]);

    // Queued before the destroy: validate_closure_objects nulls it.
    let queue = conn.create_queue(None);
    object.set_queue(Some(&queue));
    let third = create_object(&compositor, b"", 0);
    conn.roundtrip().expect("roundtrip");
    object.marshal(ECHO_PEER, vec![RawArgument::Object(third.id())], None, 0);
    conn.roundtrip().expect("roundtrip");
    assert_eq!(queue.len(), 1);
    third.destroy();
    queue.dispatch_pending().expect("dispatch");
    assert_eq!(*got.borrow(), vec![Some(peer.id()), None, None]);

    // A null object stays null.
    object.marshal(ECHO_PEER, vec![RawArgument::Object(0)], None, 0);
    queue.roundtrip().expect("roundtrip");
    assert_eq!(got.borrow().last(), Some(&None));
}

#[test]
fn ids_are_reused_last_freed_first() {
    let _w = Watchdog::new("ids_are_reused_last_freed_first", 30);
    let (_server, conn) = connect_pair();
    let (_registry, compositor) = bind_compositor(&conn);
    let a = create_object(&compositor, b"", 0);
    let b = create_object(&compositor, b"", 0);
    let c = create_object(&compositor, b"", 0);
    conn.roundtrip().expect("roundtrip");
    let (ida, idb, idc) = (a.id(), b.id(), c.id());
    assert_eq!((idb, idc), (ida + 1, ida + 2));
    a.marshal_destroy(DESTROY, vec![]);
    c.marshal_destroy(DESTROY, vec![]);
    // Not before delete_id: d takes the id the last roundtrip's callback
    // freed, which is a new one.
    let d = create_object(&compositor, b"", 0);
    assert_eq!(d.id(), idc + 1);
    assert!(conn.knows_id(ida) && conn.knows_id(idc), "zombies");
    conn.roundtrip().expect("roundtrip");
    // wl_map's free list: the last id freed comes back first. The display
    // queue (delete_id a, delete_id c) is dispatched before done, whose
    // handler destroys the callback (id d + 1) last.
    let e = create_object(&compositor, b"", 0);
    let f = create_object(&compositor, b"", 0);
    let g = create_object(&compositor, b"", 0);
    assert_eq!((e.id(), f.id(), g.id()), (d.id() + 1, idc, ida));
    conn.roundtrip().expect("roundtrip");
}

#[test]
fn dropping_the_connection_frees_queued_events() {
    // wl_display_disconnect frees the queues with their events. Dropping
    // every handle must do the same: a queued event holds its proxy, and the
    // proxy holds its queue, so without the release the fd of the event
    // would stay open for the life of the process.
    let _w = Watchdog::new("dropping_the_connection_frees_queued_events", 30);
    let (server, conn) = connect_pair();
    let (registry, compositor) = bind_compositor(&conn);
    let object = create_object(&compositor, b"", 0);
    conn.roundtrip().expect("roundtrip");
    let queue = conn.create_queue(Some("held"));
    object.set_queue(Some(&queue));
    let sentinel = Rc::new(());
    let s = sentinel.clone();
    object.set_dispatcher(move |_, _| {
        let _ = &s;
    });
    object.marshal(ASK_FD, vec![], None, 0);
    conn.roundtrip().expect("roundtrip on the default queue");
    assert_eq!(queue.len(), 1, "fd_event waits on the held queue");
    let read_end = server.fds.try_recv().expect("pipe");
    assert!(!writer_closed(&read_end), "the queued event holds the fd");

    drop((queue, object, compositor, registry, conn));
    assert!(writer_closed(&read_end), "the queued event's fd was closed");
    assert_eq!(Rc::strong_count(&sentinel), 1, "the dispatcher was dropped");
}
