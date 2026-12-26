// HyperTK integration test support, no upstream counterpart.
//
// A fake compositor for the input method's and the virtual keyboard's tests:
// HyperWM's server core on its own thread over a socketpair (no
// WAYLAND_DISPLAY, no compositor), as `tests/control_support/` runs it. It
// serves `wl_seat`, `wl_compositor`, `zwp_input_method_manager_v2` and
// `zwp_virtual_keyboard_manager_v1` with the client crate's interface tables
// and records every request with its arguments (keymap files are mapped and
// copied, as a compositor reads them). The test thread drives it with
// commands (`Fake::run`) and reads the records. A watchdog aborts the process
// when a test hangs.

// Each test binary that includes this module uses only part of it.
#![allow(dead_code)]

use std::cell::RefCell;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Condvar, Mutex};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use hypertk::WaylandSource;
use hypertk_core::{EventLoop, Interest};
use hypertk_protocols::GlobalList;
use hypertk_protocols::input_method_unstable_v2::{
    ZWP_INPUT_METHOD_MANAGER_V2_INTERFACE, ZWP_INPUT_METHOD_V2_INTERFACE,
    ZWP_INPUT_POPUP_SURFACE_V2_INTERFACE,
};
use hypertk_protocols::virtual_keyboard_unstable_v1::{
    ZWP_VIRTUAL_KEYBOARD_MANAGER_V1_INTERFACE, ZWP_VIRTUAL_KEYBOARD_V1_INTERFACE,
};
use hypertk_protocols::wayland::{
    WL_COMPOSITOR_INTERFACE, WL_SEAT_INTERFACE, WL_SURFACE_INTERFACE,
};
use hypertk_wayland_client::Connection;
use hyperwm_wayland_server::{Display, Global, RawArgument, Resource};

/// How long a test may take before the watchdog ends the process.
const WATCHDOG: Duration = Duration::from_secs(90);

/// `zwp_input_method_v2` events.
pub const ACTIVATE: u16 = 0;
pub const DEACTIVATE: u16 = 1;
pub const SURROUNDING_TEXT: u16 = 2;
pub const TEXT_CHANGE_CAUSE: u16 = 3;
pub const CONTENT_TYPE: u16 = 4;
pub const DONE: u16 = 5;
pub const UNAVAILABLE: u16 = 6;
/// `zwp_input_popup_surface_v2.text_input_rectangle`.
pub const TEXT_INPUT_RECTANGLE: u16 = 0;

/// A request the fake received.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    /// `zwp_input_method_manager_v2.get_input_method`.
    GetInputMethod { seat: u32, id: u32 },
    /// `zwp_input_method_manager_v2.destroy`.
    InputMethodManagerDestroy,
    /// `zwp_input_method_v2.commit_string`.
    CommitString(String),
    /// `zwp_input_method_v2.set_preedit_string`.
    SetPreeditString(String, i32, i32),
    /// `zwp_input_method_v2.delete_surrounding_text`.
    DeleteSurroundingText(u32, u32),
    /// `zwp_input_method_v2.commit`.
    Commit(u32),
    /// `zwp_input_method_v2.get_input_popup_surface`.
    GetInputPopupSurface { id: u32, surface: u32 },
    /// `zwp_input_method_v2.destroy`.
    InputMethodDestroy(u32),
    /// `zwp_input_popup_surface_v2.destroy`.
    PopupDestroy(u32),
    /// `zwp_virtual_keyboard_manager_v1.create_virtual_keyboard`.
    CreateVirtualKeyboard { seat: u32 },
    /// `zwp_virtual_keyboard_v1.keymap`: the file's bytes as mapped, and
    /// the file's own size and seals.
    Keymap {
        format: u32,
        size: u32,
        bytes: Vec<u8>,
        file_size: u64,
        sealed: bool,
    },
    /// `zwp_virtual_keyboard_v1.key`.
    Key { time: u32, key: u32, state: u32 },
    /// `zwp_virtual_keyboard_v1.modifiers`.
    Modifiers(u32, u32, u32, u32),
    /// `zwp_virtual_keyboard_v1.destroy`.
    VirtualKeyboardDestroy,
    /// `wl_surface.destroy`.
    SurfaceDestroy(u32),
}

/// The requests the fake received, with the time each arrived.
#[derive(Clone, Default)]
pub struct Recorder(Arc<(Mutex<Vec<Timed>>, Condvar)>);

/// A request and the time it arrived.
pub type Timed = (Instant, Request);

impl Recorder {
    pub fn push(&self, request: Request) {
        let (requests, changed) = &*self.0;
        requests
            .lock()
            .expect("recorder")
            .push((Instant::now(), request));
        changed.notify_all();
    }

    /// Every request so far.
    pub fn all(&self) -> Vec<Request> {
        self.timed().into_iter().map(|(_, r)| r).collect()
    }

    /// Every request so far with the time it arrived.
    pub fn timed(&self) -> Vec<Timed> {
        self.0.0.lock().expect("recorder").clone()
    }

    /// The number of requests so far.
    pub fn len(&self) -> usize {
        self.0.0.lock().expect("recorder").len()
    }

    /// Forgets every request.
    pub fn clear(&self) {
        self.0.0.lock().expect("recorder").clear();
    }

    /// Waits until `predicate` holds; false after `timeout`.
    pub fn wait_for(&self, timeout: Duration, predicate: impl Fn(&[Timed]) -> bool) -> bool {
        let (requests, changed) = &*self.0;
        let deadline = Instant::now() + timeout;
        let mut guard = requests.lock().expect("recorder");
        loop {
            if predicate(&guard) {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            guard = changed
                .wait_timeout(guard, deadline - now)
                .expect("recorder")
                .0;
        }
    }
}

/// Which globals the fake offers.
#[derive(Clone, Copy)]
pub struct Offer {
    pub input_method: bool,
    pub virtual_keyboard: bool,
}

/// What the fake's thread keeps for the commands.
#[derive(Default)]
pub struct State {
    /// Every `zwp_input_method_v2` created, in order.
    pub input_methods: RefCell<Vec<Resource>>,
    /// Every `zwp_input_popup_surface_v2` created, in order.
    pub popups: RefCell<Vec<Resource>>,
    /// The globals by interface name.
    pub globals: RefCell<Vec<(&'static str, Global)>>,
}

impl State {
    /// The latest input method.
    pub fn input_method(&self) -> Resource {
        self.input_methods
            .borrow()
            .last()
            .cloned()
            .expect("an input method")
    }

    /// Sends `events` (opcode and arguments) to the latest input method.
    pub fn send(&self, events: Vec<(u16, Vec<RawArgument>)>) {
        let input_method = self.input_method();
        for (opcode, args) in events {
            input_method.post_event(opcode, args);
        }
    }

    /// Removes the global of `interface` (`global_remove` to the client).
    pub fn remove_global(&self, interface: &str) {
        let globals = self.globals.borrow();
        let (_, global) = globals
            .iter()
            .find(|(name, _)| *name == interface)
            .expect("the global");
        global.remove();
    }
}

/// A string argument.
pub fn string(text: &str) -> RawArgument {
    RawArgument::Str(Some(text.to_owned()))
}

/// The bytes of a keymap file, mapped read-only and private as a compositor
/// maps it, with the file's size and whether it is sealed against writes.
fn read_keymap(fd: &OwnedFd, size: u32) -> (Vec<u8>, u64, bool) {
    let stat = rustix::fs::fstat(fd).expect("fstat of the keymap");
    let seals = rustix::fs::fcntl_get_seals(fd).expect("seals of the keymap");
    let sealed = seals.contains(
        rustix::fs::SealFlags::SHRINK | rustix::fs::SealFlags::GROW | rustix::fs::SealFlags::WRITE,
    );
    let len = size as usize;
    // SAFETY: a fresh private read-only mapping of `len` bytes of a file the
    // test owns; it is copied out and unmapped before the function returns,
    // and the file is sealed against shrinking (checked by the caller).
    let bytes = unsafe {
        let map = rustix::mm::mmap(
            std::ptr::null_mut(),
            len,
            rustix::mm::ProtFlags::READ,
            rustix::mm::MapFlags::PRIVATE,
            fd,
            0,
        )
        .expect("mmap of the keymap");
        let bytes = std::slice::from_raw_parts(map.cast::<u8>(), len).to_vec();
        rustix::mm::munmap(map, len).expect("munmap");
        bytes
    };
    (bytes, stat.st_size as u64, sealed)
}

fn setup(display: &Display, recorder: &Recorder, offer: Offer) -> Rc<State> {
    let state = Rc::new(State::default());
    let mut globals = state.globals.borrow_mut();

    globals.push((
        "wl_seat",
        Global::create(display, &WL_SEAT_INTERFACE, 5, |client, version, id| {
            let seat = Resource::create(client, &WL_SEAT_INTERFACE, version, id).expect("seat");
            seat.set_dispatcher(|resource, opcode, _| {
                // `release` (version 5) when the last handle is dropped.
                if opcode == 3 {
                    resource.destroy();
                }
            });
        })
        .expect("seat global"),
    ));

    let surface_recorder = recorder.clone();
    globals.push((
        "wl_compositor",
        Global::create(
            display,
            &WL_COMPOSITOR_INTERFACE,
            4,
            move |client, version, id| {
                let compositor = Resource::create(client, &WL_COMPOSITOR_INTERFACE, version, id)
                    .expect("compositor");
                let recorder = surface_recorder.clone();
                compositor.set_dispatcher(move |resource, opcode, mut args| {
                    if opcode == 0 {
                        let id = args.new_id();
                        let client = resource.client().expect("client");
                        let surface = Resource::create(
                            &client,
                            &WL_SURFACE_INTERFACE,
                            resource.version(),
                            id,
                        )
                        .expect("surface");
                        let recorder = recorder.clone();
                        surface.set_dispatcher(move |resource, opcode, _| {
                            if opcode == 0 {
                                recorder.push(Request::SurfaceDestroy(resource.id()));
                                resource.destroy();
                            }
                        });
                    }
                });
            },
        )
        .expect("compositor global"),
    ));

    if offer.input_method {
        let recorder = recorder.clone();
        let im_state = state.clone();
        globals.push((
            "zwp_input_method_manager_v2",
            Global::create(
                display,
                &ZWP_INPUT_METHOD_MANAGER_V2_INTERFACE,
                1,
                move |client, version, id| {
                    let manager = Resource::create(
                        client,
                        &ZWP_INPUT_METHOD_MANAGER_V2_INTERFACE,
                        version,
                        id,
                    )
                    .expect("input method manager");
                    let recorder = recorder.clone();
                    let state = im_state.clone();
                    manager.set_dispatcher(move |resource, opcode, mut args| match opcode {
                        0 => {
                            let seat = args.object().expect("seat");
                            let id = args.new_id();
                            recorder.push(Request::GetInputMethod {
                                seat: seat.id(),
                                id,
                            });
                            let client = resource.client().expect("client");
                            let input_method = Resource::create(
                                &client,
                                &ZWP_INPUT_METHOD_V2_INTERFACE,
                                resource.version(),
                                id,
                            )
                            .expect("input method");
                            let recorder = recorder.clone();
                            let popup_state = state.clone();
                            input_method.set_dispatcher(move |resource, opcode, mut args| {
                                match opcode {
                                    0 => recorder.push(Request::CommitString(
                                        args.string().unwrap_or_default(),
                                    )),
                                    1 => {
                                        let text = args.string().unwrap_or_default();
                                        let begin = args.int();
                                        let end = args.int();
                                        recorder.push(Request::SetPreeditString(text, begin, end));
                                    }
                                    2 => {
                                        let before = args.uint();
                                        let after = args.uint();
                                        recorder
                                            .push(Request::DeleteSurroundingText(before, after));
                                    }
                                    3 => recorder.push(Request::Commit(args.uint())),
                                    4 => {
                                        let id = args.new_id();
                                        let surface = args.object().expect("surface");
                                        recorder.push(Request::GetInputPopupSurface {
                                            id,
                                            surface: surface.id(),
                                        });
                                        let client = resource.client().expect("client");
                                        let popup = Resource::create(
                                            &client,
                                            &ZWP_INPUT_POPUP_SURFACE_V2_INTERFACE,
                                            resource.version(),
                                            id,
                                        )
                                        .expect("popup");
                                        let recorder = recorder.clone();
                                        popup.set_dispatcher(move |resource, opcode, _| {
                                            if opcode == 0 {
                                                recorder.push(Request::PopupDestroy(resource.id()));
                                                resource.destroy();
                                            }
                                        });
                                        popup_state.popups.borrow_mut().push(popup);
                                    }
                                    6 => {
                                        recorder.push(Request::InputMethodDestroy(resource.id()));
                                        resource.destroy();
                                    }
                                    _ => {}
                                }
                            });
                            state.input_methods.borrow_mut().push(input_method);
                        }
                        1 => {
                            recorder.push(Request::InputMethodManagerDestroy);
                            resource.destroy();
                        }
                        _ => {}
                    });
                },
            )
            .expect("input method manager global"),
        ));
    }

    if offer.virtual_keyboard {
        let recorder = recorder.clone();
        globals.push((
            "zwp_virtual_keyboard_manager_v1",
            Global::create(
                display,
                &ZWP_VIRTUAL_KEYBOARD_MANAGER_V1_INTERFACE,
                1,
                move |client, version, id| {
                    let manager = Resource::create(
                        client,
                        &ZWP_VIRTUAL_KEYBOARD_MANAGER_V1_INTERFACE,
                        version,
                        id,
                    )
                    .expect("virtual keyboard manager");
                    let recorder = recorder.clone();
                    manager.set_dispatcher(move |resource, opcode, mut args| {
                        if opcode != 0 {
                            return;
                        }
                        let seat = args.object().expect("seat");
                        let id = args.new_id();
                        recorder.push(Request::CreateVirtualKeyboard { seat: seat.id() });
                        let client = resource.client().expect("client");
                        let keyboard = Resource::create(
                            &client,
                            &ZWP_VIRTUAL_KEYBOARD_V1_INTERFACE,
                            resource.version(),
                            id,
                        )
                        .expect("virtual keyboard");
                        let recorder = recorder.clone();
                        keyboard.set_dispatcher(move |resource, opcode, mut args| match opcode {
                            0 => {
                                let format = args.uint();
                                let fd = args.fd();
                                let size = args.uint();
                                let (bytes, file_size, sealed) = read_keymap(&fd, size);
                                recorder.push(Request::Keymap {
                                    format,
                                    size,
                                    bytes,
                                    file_size,
                                    sealed,
                                });
                            }
                            1 => {
                                let time = args.uint();
                                let key = args.uint();
                                let state = args.uint();
                                recorder.push(Request::Key { time, key, state });
                            }
                            2 => {
                                let depressed = args.uint();
                                let latched = args.uint();
                                let locked = args.uint();
                                let group = args.uint();
                                recorder
                                    .push(Request::Modifiers(depressed, latched, locked, group));
                            }
                            3 => {
                                recorder.push(Request::VirtualKeyboardDestroy);
                                resource.destroy();
                            }
                            _ => {}
                        });
                    });
                },
            )
            .expect("virtual keyboard manager global"),
        ));
    }
    drop(globals);
    state
}

type Command = Box<dyn FnOnce(&State) + Send>;

/// The fake compositor's thread and the client side of the connection.
pub struct Fake {
    pub conn: Connection,
    pub globals: GlobalList,
    pub recorder: Recorder,
    commands: Sender<(Command, Sender<()>)>,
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

impl Fake {
    /// Starts the fake compositor with the globals of `offer`.
    pub fn start(name: &'static str, offer: Offer) -> Fake {
        let done = Arc::new(AtomicBool::new(false));
        watchdog(name, done.clone());
        let (client_socket, server_socket) = UnixStream::pair().expect("socketpair");
        let (commands, command_receiver): (_, Receiver<(Command, Sender<()>)>) = channel();
        let stop = Arc::new(AtomicBool::new(false));
        let recorder = Recorder::default();
        let thread = {
            let stop = stop.clone();
            let recorder = recorder.clone();
            thread::spawn(move || {
                let display = Display::create().expect("display");
                let state = setup(&display, &recorder, offer);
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
            recorder,
            commands,
            stop,
            done,
            thread: Some(thread),
        }
    }

    /// Runs `command` on the fake's thread and waits until it ran and its
    /// events were flushed.
    pub fn run(&self, command: impl FnOnce(&State) + Send + 'static) {
        let (ack, acked) = channel();
        self.commands
            .send((Box::new(command), ack))
            .expect("the fake compositor is gone");
        acked
            .recv_timeout(Duration::from_secs(10))
            .expect("the fake compositor did not run the command");
    }

    /// A round trip: everything the client sent so far reached the fake, and
    /// its answers were dispatched.
    pub fn roundtrip(&self) {
        self.conn.roundtrip().expect("roundtrip");
    }

    /// The thread's event loop with the connection plugged in.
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
            .dispatch(Some(Duration::from_millis(5)))
            .expect("dispatch");
    }
    true
}

/// Dispatches `event_loop` for `duration`.
pub fn run_for(event_loop: &EventLoop, duration: Duration) {
    run_until(event_loop, duration, || false);
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
        self.done.store(true, Ordering::SeqCst);
    }
}
