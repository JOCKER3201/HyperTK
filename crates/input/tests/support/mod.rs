// HyperTK integration-test support, no upstream counterpart.
//
// A scriptable test compositor on HyperWM's server core, run on its own
// thread over a socketpair: wl_compositor, wl_seat (keyboard),
// wl_data_device_manager v3 and zwp_primary_selection_device_manager_v1.
// The client thread sends it closures (`Server::run`) that act on the
// server's objects; each returns once the closure ran and the server
// flushed, so a following client roundtrip sees its events in order.

#![allow(dead_code)]

use std::cell::RefCell;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

use hypertk_protocols::primary_selection_unstable_v1::{
    ZWP_PRIMARY_SELECTION_DEVICE_MANAGER_V1_INTERFACE, ZWP_PRIMARY_SELECTION_DEVICE_V1_INTERFACE,
    ZWP_PRIMARY_SELECTION_SOURCE_V1_INTERFACE,
};
use hypertk_protocols::wayland::{
    self, WL_DATA_DEVICE_INTERFACE, WL_DATA_DEVICE_MANAGER_INTERFACE, WL_DATA_SOURCE_INTERFACE,
    WL_KEYBOARD_INTERFACE, WL_SEAT_INTERFACE,
};
use hypertk_wayland_client::RawArgument;
use hyperwm_wayland_server::{Client, Display, Global, Resource};

/// Aborts the process when `done` is not set within `seconds`.
pub fn watchdog(name: &'static str, seconds: u64, done: Arc<AtomicBool>) {
    thread::spawn(move || {
        for _ in 0..seconds * 10 {
            thread::sleep(Duration::from_millis(100));
            if done.load(Ordering::SeqCst) {
                return;
            }
        }
        eprintln!("{name}: test hung for {seconds} s");
        std::process::abort();
    });
}

/// A source the client created, with the mime types it offered.
pub struct ServerSource {
    pub resource: Resource,
    pub mimes: Rc<RefCell<Vec<String>>>,
}

/// The server's objects.
#[derive(Default)]
pub struct ServerState {
    pub client: Option<Client>,
    pub surface: Option<Resource>,
    pub keyboard: Option<Resource>,
    pub data_device: Option<Resource>,
    pub primary_device: Option<Resource>,
    /// Sources by creation order (clipboard and primary).
    pub sources: Vec<ServerSource>,
    /// `set_selection` requests: (primary?, source id or 0, serial).
    pub selections: Vec<(bool, u32, u32)>,
    /// `receive` requests on offers: (offer id, mime, fd).
    pub receives: Vec<(u32, String, OwnedFd)>,
    /// Offers the client destroyed.
    pub destroyed_offers: Vec<u32>,
}

impl ServerState {
    pub fn source(&self, id: u32) -> Option<&ServerSource> {
        self.sources.iter().find(|s| s.resource.id() == id)
    }
}

type Job = Box<dyn FnOnce(&mut ServerState) + Send>;

/// The server thread and its job channel.
pub struct Server {
    jobs: mpsc::Sender<(Job, mpsc::Sender<()>)>,
    stop: Arc<AtomicBool>,
    thread: Option<thread::JoinHandle<()>>,
}

impl Server {
    /// Starts the server on `socket`.
    pub fn start(socket: UnixStream) -> Server {
        Server::start_with(socket, true)
    }

    /// Starts the server, with or without the selection globals.
    pub fn start_with(socket: UnixStream, selections: bool) -> Server {
        let (jobs, rx) = mpsc::channel::<(Job, mpsc::Sender<()>)>();
        let stop = Arc::new(AtomicBool::new(false));
        let s = stop.clone();
        let thread = thread::spawn(move || run_server(socket, rx, s, selections));
        Server {
            jobs,
            stop,
            thread: Some(thread),
        }
    }

    /// Runs `job` on the server thread; returns after the server flushed.
    pub fn run(&self, job: impl FnOnce(&mut ServerState) + Send + 'static) {
        let (ack, done) = mpsc::channel();
        self.jobs
            .send((Box::new(job), ack))
            .expect("server thread alive");
        done.recv_timeout(Duration::from_secs(10))
            .expect("server job acknowledged");
    }

    /// Runs `job` and returns its result.
    pub fn query<T: Send + 'static>(
        &self,
        job: impl FnOnce(&mut ServerState) -> T + Send + 'static,
    ) -> T {
        let (tx, rx) = mpsc::channel();
        self.run(move |s| {
            let _ = tx.send(job(s));
        });
        rx.recv_timeout(Duration::from_secs(10)).expect("result")
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

fn run_server(
    socket: UnixStream,
    jobs: mpsc::Receiver<(Job, mpsc::Sender<()>)>,
    stop: Arc<AtomicBool>,
    selections: bool,
) {
    let display = Display::create().expect("display");
    let state = Rc::new(RefCell::new(ServerState::default()));

    let st = state.clone();
    let _compositor = Global::create(
        &display,
        &wayland::WL_COMPOSITOR_INTERFACE,
        6,
        move |client, version, id| {
            let compositor =
                Resource::create(client, &wayland::WL_COMPOSITOR_INTERFACE, version, id)
                    .expect("compositor");
            let st = st.clone();
            compositor.set_dispatcher(move |resource, opcode, mut args| {
                if opcode == 0 {
                    let id = args.new_id();
                    let client = resource.client().expect("client");
                    let surface = Resource::create(
                        &client,
                        &wayland::WL_SURFACE_INTERFACE,
                        resource.version(),
                        id,
                    )
                    .expect("surface");
                    st.borrow_mut().surface = Some(surface);
                }
            });
        },
    )
    .expect("compositor global");

    let st = state.clone();
    let _seat = Global::create(
        &display,
        &WL_SEAT_INTERFACE,
        9,
        move |client, version, id| {
            let seat = Resource::create(client, &WL_SEAT_INTERFACE, version, id).expect("seat");
            let st = st.clone();
            seat.set_dispatcher(move |resource, opcode, mut args| {
                if opcode != 1 {
                    return;
                }
                let client = resource.client().expect("client");
                let id = args.new_id();
                let keyboard =
                    Resource::create(&client, &WL_KEYBOARD_INTERFACE, resource.version(), id)
                        .expect("keyboard");
                keyboard.set_dispatcher(|resource, opcode, _| {
                    if opcode == 0 {
                        resource.destroy();
                    }
                });
                st.borrow_mut().keyboard = Some(keyboard);
            });
            // capabilities: keyboard; name.
            seat.post_event(0, vec![RawArgument::Uint(2)]);
            seat.post_event(1, vec![RawArgument::Str(Some("seat-test".into()))]);
        },
    )
    .expect("seat global");

    let st = state.clone();
    let _data = selections.then(|| {
        Global::create(
            &display,
            &WL_DATA_DEVICE_MANAGER_INTERFACE,
            3,
            move |client, version, id| {
                let manager =
                    Resource::create(client, &WL_DATA_DEVICE_MANAGER_INTERFACE, version, id)
                        .expect("data device manager");
                let st = st.clone();
                manager.set_dispatcher(move |resource, opcode, mut args| {
                    let client = resource.client().expect("client");
                    let id = args.new_id();
                    match opcode {
                        0 => {
                            let source = Resource::create(
                                &client,
                                &WL_DATA_SOURCE_INTERFACE,
                                resource.version(),
                                id,
                            )
                            .expect("data source");
                            add_source(&st, source);
                        }
                        1 => {
                            let device = Resource::create(
                                &client,
                                &WL_DATA_DEVICE_INTERFACE,
                                resource.version(),
                                id,
                            )
                            .expect("data device");
                            let st2 = st.clone();
                            device.set_dispatcher(move |resource, opcode, mut args| match opcode {
                                1 => {
                                    let source = args.object().map_or(0, |s| s.id());
                                    let serial = args.uint();
                                    st2.borrow_mut().selections.push((false, source, serial));
                                }
                                2 => resource.destroy(),
                                _ => {}
                            });
                            st.borrow_mut().data_device = Some(device);
                        }
                        _ => {}
                    }
                });
            },
        )
        .expect("data device manager global")
    });

    let st = state.clone();
    let _primary = selections.then(|| {
        Global::create(
            &display,
            &ZWP_PRIMARY_SELECTION_DEVICE_MANAGER_V1_INTERFACE,
            1,
            move |client, version, id| {
                let manager = Resource::create(
                    client,
                    &ZWP_PRIMARY_SELECTION_DEVICE_MANAGER_V1_INTERFACE,
                    version,
                    id,
                )
                .expect("primary manager");
                let st = st.clone();
                manager.set_dispatcher(move |resource, opcode, mut args| {
                    let client = resource.client().expect("client");
                    match opcode {
                        0 => {
                            let id = args.new_id();
                            let source = Resource::create(
                                &client,
                                &ZWP_PRIMARY_SELECTION_SOURCE_V1_INTERFACE,
                                1,
                                id,
                            )
                            .expect("primary source");
                            add_source(&st, source);
                        }
                        1 => {
                            let id = args.new_id();
                            let device = Resource::create(
                                &client,
                                &ZWP_PRIMARY_SELECTION_DEVICE_V1_INTERFACE,
                                1,
                                id,
                            )
                            .expect("primary device");
                            let st2 = st.clone();
                            device.set_dispatcher(move |resource, opcode, mut args| match opcode {
                                0 => {
                                    let source = args.object().map_or(0, |s| s.id());
                                    let serial = args.uint();
                                    st2.borrow_mut().selections.push((true, source, serial));
                                }
                                1 => resource.destroy(),
                                _ => {}
                            });
                            st.borrow_mut().primary_device = Some(device);
                        }
                        _ => resource.destroy(),
                    }
                });
            },
        )
        .expect("primary manager global")
    });

    let client = display.create_client(socket.into()).expect("client");
    state.borrow_mut().client = Some(client);
    let event_loop = display.get_event_loop();
    while !stop.load(Ordering::SeqCst) {
        // Jobs first, so that a roundtrip the client sends after a job's
        // acknowledgement is answered after the job's events.
        while let Ok((job, ack)) = jobs.try_recv() {
            job(&mut state.borrow_mut());
            display.flush_clients();
            let _ = ack.send(());
        }
        event_loop.dispatch(5).expect("server dispatch");
        display.flush_clients();
    }
}

/// Records a source and its `offer`s (both protocols: offer is opcode 0,
/// destroy opcode 1).
fn add_source(state: &Rc<RefCell<ServerState>>, source: Resource) {
    let mimes: Rc<RefCell<Vec<String>>> = Rc::default();
    let m = mimes.clone();
    source.set_dispatcher(move |resource, opcode, mut args| match opcode {
        0 => m.borrow_mut().push(args.string().unwrap_or_default()),
        1 => resource.destroy(),
        _ => {}
    });
    state.borrow_mut().sources.push(ServerSource {
        resource: source,
        mimes,
    });
}

/// Sends a new offer with `mimes` on a device and selects it
/// (`data_offer`, `offer`s, `selection`); the offer records `receive`s.
/// Returns the offer's id.
pub fn offer_selection(state: &mut ServerState, primary: bool, mimes: &[&str]) -> u32 {
    let client = state.client.clone().expect("client");
    let (device, interface, receive_op, destroy_op, selection_op) = if primary {
        (
            state.primary_device.clone().expect("primary device"),
            &hypertk_protocols::primary_selection_unstable_v1::ZWP_PRIMARY_SELECTION_OFFER_V1_INTERFACE,
            0,
            1,
            1,
        )
    } else {
        (
            state.data_device.clone().expect("data device"),
            &wayland::WL_DATA_OFFER_INTERFACE,
            1,
            2,
            5,
        )
    };
    let offer = Resource::create(&client, interface, device.version(), 0).expect("offer");
    device.post_event(0, vec![RawArgument::NewId(offer.id())]);
    for mime in mimes {
        offer.post_event(0, vec![RawArgument::Str(Some((*mime).into()))]);
    }
    device.post_event(selection_op, vec![RawArgument::Object(offer.id())]);
    let id = offer.id();
    offer.set_dispatcher(move |resource, opcode, mut args| {
        if opcode == receive_op {
            let mime = args.string().unwrap_or_default();
            let fd = args.fd();
            PENDING_RECEIVES.with(|r| r.borrow_mut().push((resource.id(), mime, fd)));
        } else if opcode == destroy_op {
            PENDING_DESTROYS.with(|d| d.borrow_mut().push(resource.id()));
            resource.destroy();
        }
    });
    id
}

/// Clears the selection of a device (`selection` with a null offer).
pub fn clear_selection(state: &mut ServerState, primary: bool) {
    let device = if primary {
        state.primary_device.clone().expect("primary device")
    } else {
        state.data_device.clone().expect("data device")
    };
    device.post_event(if primary { 1 } else { 5 }, vec![RawArgument::Object(0)]);
}

thread_local! {
    static PENDING_RECEIVES: RefCell<Vec<(u32, String, OwnedFd)>> = const { RefCell::new(Vec::new()) };
    static PENDING_DESTROYS: RefCell<Vec<u32>> = const { RefCell::new(Vec::new()) };
}

/// Moves the receives and destroys the offers recorded into the state.
pub fn collect(state: &mut ServerState) {
    PENDING_RECEIVES.with(|r| state.receives.append(&mut r.borrow_mut()));
    PENDING_DESTROYS.with(|d| state.destroyed_offers.append(&mut d.borrow_mut()));
}
