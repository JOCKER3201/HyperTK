// HyperTK integration test support, no upstream counterpart.
//
// A fake compositor for the svc-wayland-capture tests: HyperWM's server
// core on its own thread over a socket pair, as hypertk-protocols'
// `client_roundtrip` test runs it. The fake globals are written by each
// test with the generated interface tables of hypertk-protocols; this
// module gives them a world to keep their objects in, a log of the
// requests they received, `wl_output`, `wl_seat`, `wl_compositor` and a
// `wl_shm` whose buffers the fake can write (through the pool's fd), and
// runs closures on the server thread. The client side is a
// `hypertk_core::EventLoop` with hypertk's `WaylandSource` dispatching the
// default queue. Nothing touches the user's session.

#![allow(dead_code)]

use std::cell::RefCell;
use std::collections::HashMap;
use std::os::fd::OwnedFd;
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, mpsc};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use hypertk::WaylandSource;
use hypertk_core::{EventLoop, Interest, Registration};
use hypertk_protocols::{GlobalList, wayland};
use hypertk_wayland_client::{Connection, Interface, RawArgument};
use hyperwm_wayland_server::{Client, Display, Global, Resource};

/// Aborts the process when a test runs longer than `seconds`.
pub fn watchdog(name: &'static str, seconds: u64) -> Arc<AtomicBool> {
    let done = Arc::new(AtomicBool::new(false));
    let flag = done.clone();
    thread::spawn(move || {
        let deadline = Instant::now() + Duration::from_secs(seconds);
        while Instant::now() < deadline {
            thread::sleep(Duration::from_millis(50));
            if flag.load(Ordering::SeqCst) {
                return;
            }
        }
        eprintln!("{name}: hung for {seconds} s");
        std::process::abort();
    });
    done
}

/// A `wl_shm` buffer the client created.
pub struct ShmBuffer {
    pub fd: OwnedFd,
    pub offset: i32,
    pub width: i32,
    pub height: i32,
    pub stride: i32,
    pub format: u32,
}

/// The fake compositor's state (server thread only).
pub struct World {
    pub client: RefCell<Option<Client>>,
    /// Named objects (`"wl_output"`, `"manager"`, ...): the last bound or
    /// created.
    pub objects: RefCell<HashMap<String, Resource>>,
    /// Every `wl_buffer` of `wl_shm`, by object id.
    pub buffers: RefCell<HashMap<u32, ShmBuffer>>,
    /// Settings the test changes between steps.
    pub config: RefCell<HashMap<String, i64>>,
    /// Byte strings the test hands to the fake (pixels to write).
    pub blobs: RefCell<HashMap<String, Vec<u8>>>,
    log: Arc<Mutex<Vec<String>>>,
}

impl World {
    /// Appends a request to the log.
    pub fn log(&self, line: impl Into<String>) {
        self.log.lock().unwrap().push(line.into());
    }

    pub fn object(&self, name: &str) -> Resource {
        self.objects
            .borrow()
            .get(name)
            .cloned()
            .unwrap_or_else(|| panic!("the fake has no {name}"))
    }

    pub fn set(&self, name: &str, resource: &Resource) {
        self.objects
            .borrow_mut()
            .insert(name.to_owned(), resource.clone());
    }

    pub fn config(&self, key: &str, default: i64) -> i64 {
        self.config.borrow().get(key).copied().unwrap_or(default)
    }

    pub fn client(&self) -> Client {
        self.client.borrow().clone().expect("the client connected")
    }

    /// A new server-side object of `interface` (a `new_id` event argument).
    pub fn create(&self, interface: &'static Interface, version: u32) -> Resource {
        Resource::create(&self.client(), interface, version, 0).expect("server object")
    }

    /// Writes `rows` (tightly packed rows of `row_bytes`) into the `wl_shm`
    /// buffer `buffer` through the pool's fd, at the buffer's stride.
    pub fn write_buffer(&self, buffer: u32, rows: &[u8], row_bytes: usize) {
        let buffers = self.buffers.borrow();
        let info = buffers.get(&buffer).expect("a wl_shm buffer");
        for (y, row) in rows.chunks(row_bytes).enumerate() {
            let offset = info.offset as u64 + y as u64 * info.stride as u64;
            let mut done = 0;
            while done < row.len() {
                done += rustix::io::pwrite(&info.fd, &row[done..], offset + done as u64)
                    .expect("pwrite into the client's pool");
            }
        }
    }
}

/// Adds a global whose bind creates a resource named `name` with `dispatch`.
pub fn global(
    display: &Display,
    world: &Rc<World>,
    interface: &'static Interface,
    version: u32,
    name: &'static str,
    dispatch: impl Fn(&Rc<World>, &Resource, u16, hyperwm_wayland_server::Args) + 'static,
) -> Global {
    let world = world.clone();
    let dispatch = Rc::new(dispatch);
    Global::create(display, interface, version, move |client, version, id| {
        let resource = Resource::create(client, interface, version, id).expect("bound resource");
        world.set(name, &resource);
        let (world, dispatch) = (world.clone(), dispatch.clone());
        resource
            .set_dispatcher(move |resource, opcode, args| dispatch(&world, resource, opcode, args));
    })
    .expect("global")
}

/// The globals every fake has: `wl_output` (v4), `wl_seat` (v7),
/// `wl_compositor` (v6) and `wl_shm` (v1) with buffer tracking.
pub fn core_globals(display: &Display, world: &Rc<World>) -> Vec<Global> {
    vec![
        global(
            display,
            world,
            &wayland::WL_OUTPUT_INTERFACE,
            4,
            "wl_output",
            |_, r, opcode, _| {
                if opcode == 0 {
                    r.destroy();
                }
            },
        ),
        global(
            display,
            world,
            &wayland::WL_SEAT_INTERFACE,
            7,
            "wl_seat",
            |_, r, opcode, _| {
                if opcode == 3 {
                    r.destroy();
                }
            },
        ),
        global(
            display,
            world,
            &wayland::WL_COMPOSITOR_INTERFACE,
            6,
            "wl_compositor",
            |world, r, opcode, mut args| {
                if opcode == 0 {
                    let id = args.new_id();
                    let surface = Resource::create(
                        &r.client().expect("client"),
                        &wayland::WL_SURFACE_INTERFACE,
                        r.version(),
                        id,
                    )
                    .expect("surface");
                    world.set("wl_surface", &surface);
                    surface.set_dispatcher(|r, opcode, _| {
                        if opcode == 0 {
                            r.destroy();
                        }
                    });
                }
            },
        ),
        global(
            display,
            world,
            &wayland::WL_SHM_INTERFACE,
            1,
            "wl_shm",
            |world, r, opcode, mut args| {
                if opcode != 0 {
                    return;
                }
                // create_pool(id, fd, size)
                let id = args.new_id();
                let fd = Rc::new(args.fd());
                let _size = args.int();
                let pool = Resource::create(
                    &r.client().expect("client"),
                    &wayland::WL_SHM_POOL_INTERFACE,
                    1,
                    id,
                )
                .expect("pool");
                let world = world.clone();
                pool.set_dispatcher(move |pool, opcode, mut args| match opcode {
                    0 => {
                        let id = args.new_id();
                        let (offset, width, height, stride, format) =
                            (args.int(), args.int(), args.int(), args.int(), args.uint());
                        let buffer = Resource::create(
                            &pool.client().expect("client"),
                            &wayland::WL_BUFFER_INTERFACE,
                            1,
                            id,
                        )
                        .expect("buffer");
                        world.buffers.borrow_mut().insert(
                            id,
                            ShmBuffer {
                                fd: fd.try_clone().expect("dup the pool fd"),
                                offset,
                                width,
                                height,
                                stride,
                                format,
                            },
                        );
                        let w = world.clone();
                        buffer.set_dispatcher(move |buffer, opcode, _| {
                            if opcode == 0 {
                                w.buffers.borrow_mut().remove(&buffer.id());
                                w.log(format!("wl_buffer.destroy {}", buffer.id()));
                                buffer.destroy();
                            }
                        });
                    }
                    1 => pool.destroy(),
                    _ => {}
                });
            },
        ),
    ]
}

type Command = Box<dyn FnOnce(&Rc<World>) + Send>;

/// The fake compositor and the client connection to it.
pub struct Fake {
    pub conn: Connection,
    pub globals: GlobalList,
    pub event_loop: EventLoop,
    _source: Registration,
    commands: mpsc::Sender<Command>,
    acks: mpsc::Receiver<()>,
    log: Arc<Mutex<Vec<String>>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl Fake {
    /// Starts the server with the globals `setup` creates (plus
    /// [`core_globals`]) and connects to it; the thread's event loop
    /// (created here) dispatches the connection.
    pub fn start(setup: impl FnOnce(&Display, &Rc<World>) -> Vec<Global> + Send + 'static) -> Fake {
        let (client_socket, server_socket) = UnixStream::pair().expect("socketpair");
        let log = Arc::new(Mutex::new(Vec::new()));
        let stop = Arc::new(AtomicBool::new(false));
        let (commands, command_rx) = mpsc::channel::<Command>();
        let (ack_tx, acks) = mpsc::channel();
        let thread = {
            let (log, stop) = (log.clone(), stop.clone());
            thread::spawn(move || {
                let display = Display::create().expect("display");
                let world = Rc::new(World {
                    client: RefCell::new(None),
                    objects: RefCell::new(HashMap::new()),
                    buffers: RefCell::new(HashMap::new()),
                    config: RefCell::new(HashMap::new()),
                    blobs: RefCell::new(HashMap::new()),
                    log,
                });
                let mut globals = core_globals(&display, &world);
                globals.extend(setup(&display, &world));
                let client = display.create_client(server_socket.into()).expect("client");
                *world.client.borrow_mut() = Some(client);
                let event_loop = display.get_event_loop();
                while !stop.load(Ordering::SeqCst) {
                    event_loop.dispatch(5).expect("server dispatch");
                    while let Ok(command) = command_rx.try_recv() {
                        command(&world);
                        let _ = ack_tx.send(());
                    }
                    display.flush_clients();
                }
                drop(globals);
            })
        };
        let event_loop = EventLoop::new().expect("event loop");
        let conn = Connection::connect_to_fd(client_socket.into()).expect("connect");
        let source = event_loop
            .add_source(
                conn.get_fd(),
                Interest::READABLE,
                WaylandSource::new(conn.clone()),
            )
            .expect("wayland source");
        let globals = GlobalList::new(&conn).expect("registry");
        Fake {
            conn,
            globals,
            event_loop,
            _source: source,
            commands,
            acks,
            log,
            stop,
            thread: Some(thread),
        }
    }

    /// Runs `command` on the server thread (its events are flushed before
    /// this returns), then lets the client dispatch them.
    pub fn run(&self, command: impl FnOnce(&Rc<World>) + Send + 'static) {
        self.commands.send(Box::new(command)).expect("server alive");
        self.acks
            .recv_timeout(Duration::from_secs(10))
            .expect("the server ran the command");
        self.settle();
    }

    /// Dispatches until the server answered a round trip.
    pub fn settle(&self) {
        let done = Rc::new(std::cell::Cell::new(false));
        let display = wayland::CcWlDisplay::new(self.conn.display().create_wrapper());
        let callback = wayland::CcWlCallback::new(display.send_sync().expect("sync"));
        let d = done.clone();
        callback.set_done(move |_, _| d.set(true));
        assert!(
            self.pump_until(Duration::from_secs(10), || done.get()),
            "the fake answered the round trip"
        );
    }

    /// Dispatches the client loop until `done` holds (false after
    /// `timeout`).
    pub fn pump_until(&self, timeout: Duration, mut done: impl FnMut() -> bool) -> bool {
        let deadline = Instant::now() + timeout;
        while !done() {
            if Instant::now() >= deadline {
                return false;
            }
            self.event_loop
                .dispatch(Some(Duration::from_millis(5)))
                .expect("client dispatch");
        }
        true
    }

    /// Sets a fake setting.
    pub fn config(&self, key: &'static str, value: i64) {
        self.run(move |world| {
            world.config.borrow_mut().insert(key.to_owned(), value);
        });
    }

    /// Hands bytes to the fake.
    pub fn blob(&self, key: &'static str, bytes: Vec<u8>) {
        self.run(move |world| {
            world.blobs.borrow_mut().insert(key.to_owned(), bytes);
        });
    }

    /// The requests logged so far.
    pub fn log(&self) -> Vec<String> {
        self.log.lock().unwrap().clone()
    }

    /// Dispatches until a logged request starts with `prefix`; returns it.
    pub fn wait_log(&self, prefix: &str) -> String {
        let mut found = None;
        let ok = self.pump_until(Duration::from_secs(10), || {
            found = self
                .log
                .lock()
                .unwrap()
                .iter()
                .find(|l| l.starts_with(prefix))
                .cloned();
            found.is_some()
        });
        assert!(ok, "no request {prefix:?} in {:?}", self.log());
        found.expect("found")
    }

    /// How many logged requests start with `prefix`.
    pub fn count_log(&self, prefix: &str) -> usize {
        self.log
            .lock()
            .unwrap()
            .iter()
            .filter(|l| l.starts_with(prefix))
            .count()
    }
}

impl Drop for Fake {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// `RawArgument::Array` of native-endian `u32`s (`state` arrays).
pub fn u32_array(values: &[u32]) -> RawArgument {
    RawArgument::Array(values.iter().flat_map(|v| v.to_ne_bytes()).collect())
}
