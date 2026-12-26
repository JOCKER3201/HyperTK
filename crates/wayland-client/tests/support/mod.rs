// HyperTK, no upstream counterpart: test support (libwayland's tests use
// their own test-runner and test-compositor; this plays their part).
//
// An in-process Wayland server built with HyperWM's server core runs on its
// own thread and serves two small test interfaces written by hand below:
// `test_compositor` (a global) and `test_object`. The client connects over a
// socketpair or a socket in a private short directory under /tmp; nothing
// touches WAYLAND_DISPLAY or the user's session. A watchdog aborts a test
// that hangs.

#![allow(dead_code)]

use std::os::fd::{AsFd, OwnedFd};
use std::os::unix::net::UnixStream;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, AtomicU32, Ordering};
use std::sync::mpsc::{Receiver, Sender, channel};
use std::sync::{Arc, Mutex};
use std::thread::{self, JoinHandle};
use std::time::Duration;

use hypertk_wayland_client::{Connection, Interface, Message, RawArgument};
use hyperwm_wayland_server::{Client, Display, Global, Resource};

/// `test_compositor` requests.
pub const CREATE_OBJECT: u16 = 0;
pub const KILL: u16 = 1;
pub const KILL_NOMEM: u16 = 2;

/// `test_object` requests.
pub const DESTROY: u16 = 0;
pub const PING: u16 = 1;
pub const ASK_FD: u16 = 2;
pub const MAKE_CHILD: u16 = 3;
pub const ECHO_PEER: u16 = 4;
pub const FLOOD: u16 = 5;

/// `test_object` events.
pub const PONG: u16 = 0;
pub const FD_EVENT: u16 = 1;
pub const SPAWN: u16 = 2;
pub const PEER: u16 = 3;

pub static TEST_COMPOSITOR_INTERFACE: Interface = Interface {
    name: "test_compositor",
    version: 3,
    requests: &COMPOSITOR_REQUESTS,
    events: &[],
};

static COMPOSITOR_REQUESTS: [Message; 3] = [
    // create_object(new_id test_object, fd data, uint extra): the server
    // reads what the fd holds and answers pong(bytes read + extra) on the
    // new object.
    Message {
        name: "create_object",
        signature: "nhu",
        types: &[Some(&TEST_OBJECT_INTERFACE), None, None],
    },
    // kill(uint code): a protocol error on this object.
    Message {
        name: "kill",
        signature: "u",
        types: &[None],
    },
    // kill_nomem(): wl_client_post_no_memory.
    Message {
        name: "kill_nomem",
        signature: "2",
        types: &[],
    },
];

pub static TEST_OBJECT_INTERFACE: Interface = Interface {
    name: "test_object",
    version: 3,
    requests: &OBJECT_REQUESTS,
    events: &OBJECT_EVENTS,
};

static OBJECT_REQUESTS: [Message; 6] = [
    Message {
        name: "destroy",
        signature: "",
        types: &[],
    },
    // ping(uint): pong(uint) right away.
    Message {
        name: "ping",
        signature: "u",
        types: &[None],
    },
    // ask_fd(): fd_event(fd) carrying the write end of a pipe whose read end
    // goes to the test through `TestServer::fds`.
    Message {
        name: "ask_fd",
        signature: "",
        types: &[],
    },
    // make_child(): spawn(new_id) with a server-created test_object.
    Message {
        name: "make_child",
        signature: "",
        types: &[],
    },
    // echo_peer(object ?test_object): peer(object) with the same id.
    Message {
        name: "echo_peer",
        signature: "?o",
        types: &[Some(&TEST_OBJECT_INTERFACE)],
    },
    // flood(uint count): count pong events.
    Message {
        name: "flood",
        signature: "u",
        types: &[None],
    },
];

static OBJECT_EVENTS: [Message; 4] = [
    Message {
        name: "pong",
        signature: "u",
        types: &[None],
    },
    Message {
        name: "fd_event",
        signature: "h",
        types: &[None],
    },
    Message {
        name: "spawn",
        signature: "n",
        types: &[Some(&TEST_OBJECT_INTERFACE)],
    },
    Message {
        name: "peer",
        signature: "?o",
        types: &[Some(&TEST_OBJECT_INTERFACE)],
    },
];

/// Aborts the process when a test runs longer than its bound.
pub struct Watchdog(Arc<AtomicBool>);

impl Watchdog {
    pub fn new(name: &'static str, seconds: u64) -> Watchdog {
        let done = Arc::new(AtomicBool::new(false));
        let flag = done.clone();
        thread::spawn(move || {
            for _ in 0..seconds * 20 {
                thread::sleep(Duration::from_millis(50));
                if flag.load(Ordering::SeqCst) {
                    return;
                }
            }
            eprintln!("{name}: test hung for {seconds} s");
            std::process::abort();
        });
        Watchdog(done)
    }
}

impl Drop for Watchdog {
    fn drop(&mut self) {
        self.0.store(true, Ordering::SeqCst);
    }
}

/// A private directory with a short path under /tmp (socket paths are
/// limited to 108 bytes), mode 0700, removed on drop.
pub struct ShortTempDir(PathBuf);

impl ShortTempDir {
    pub fn new(tag: &str) -> ShortTempDir {
        static COUNTER: AtomicU32 = AtomicU32::new(0);
        let n = COUNTER.fetch_add(1, Ordering::SeqCst);
        let path = PathBuf::from(format!("/tmp/htk-{tag}-{}-{n}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir(&path).expect("create the short temporary directory");
        rustix::fs::chmod(&path, rustix::fs::Mode::from_raw_mode(0o700)).expect("chmod 0700");
        ShortTempDir(path)
    }

    pub fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ShortTempDir {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

/// Code run on the server thread with the (first) client.
pub type Command = Box<dyn FnOnce(&Client) + Send>;

/// Requests the server saw, in order, for the test to check.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Seen {
    Created { id: u32, bytes: usize, extra: u32 },
    Destroyed(u32),
    Ping(u32),
}

/// The server thread and its channels.
pub struct TestServer {
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
    commands: Sender<Command>,
    /// Read ends of the pipes whose write ends went out in `fd_event`.
    pub fds: Receiver<OwnedFd>,
    /// The requests the server handled.
    pub seen: Arc<Mutex<Vec<Seen>>>,
}

impl TestServer {
    /// Runs `f` with the client on the server thread (before its next
    /// flush).
    pub fn run(&self, f: impl FnOnce(&Client) + Send + 'static) {
        self.commands
            .send(Box::new(f))
            .expect("server thread alive");
    }

    pub fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    /// Waits until the server saw `n` requests (bounded).
    pub fn wait_seen(&self, n: usize) -> Vec<Seen> {
        for _ in 0..400 {
            let seen = self.seen();
            if seen.len() >= n {
                return seen;
            }
            thread::sleep(Duration::from_millis(5));
        }
        panic!("the server saw {:?}, expected {n} requests", self.seen());
    }
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn object_dispatch(
    fds: Sender<OwnedFd>,
    seen: Arc<Mutex<Vec<Seen>>>,
) -> impl Fn(&Resource, u16, hyperwm_wayland_server::Args) + Clone + 'static {
    move |resource: &Resource, opcode: u16, mut args: hyperwm_wayland_server::Args| match opcode {
        DESTROY => {
            seen.lock().unwrap().push(Seen::Destroyed(resource.id()));
            resource.destroy();
        }
        PING => {
            let v = args.uint();
            seen.lock().unwrap().push(Seen::Ping(v));
            resource.post_event(PONG, vec![RawArgument::Uint(v)]);
        }
        ASK_FD => {
            let (r, w) = rustix::pipe::pipe().expect("pipe");
            use std::os::fd::AsRawFd as _;
            resource.post_event(FD_EVENT, vec![RawArgument::Fd(w.as_raw_fd())]);
            drop(w);
            let _ = fds.send(r);
        }
        MAKE_CHILD => {
            let client = resource.client().expect("client");
            let child = Resource::create(&client, &TEST_OBJECT_INTERFACE, resource.version(), 0)
                .expect("server-side child");
            child.set_dispatcher(object_dispatch(fds.clone(), seen.clone()));
            resource.post_event(SPAWN, vec![RawArgument::NewId(child.id())]);
        }
        ECHO_PEER => {
            let peer = args.object().map_or(0, |r| r.id());
            resource.post_event(PEER, vec![RawArgument::Object(peer)]);
        }
        FLOOD => {
            let count = args.uint();
            for i in 0..count {
                resource.post_event(PONG, vec![RawArgument::Uint(i)]);
            }
        }
        _ => {}
    }
}

fn compositor_dispatch(
    fds: Sender<OwnedFd>,
    seen: Arc<Mutex<Vec<Seen>>>,
) -> impl Fn(&Resource, u16, hyperwm_wayland_server::Args) + 'static {
    move |resource: &Resource, opcode: u16, mut args: hyperwm_wayland_server::Args| match opcode {
        CREATE_OBJECT => {
            let id = args.new_id();
            let fd = args.fd();
            let extra = args.uint();
            let mut buf = [0u8; 64];
            let bytes = rustix::io::read(fd.as_fd(), &mut buf).unwrap_or(0);
            seen.lock()
                .unwrap()
                .push(Seen::Created { id, bytes, extra });
            let client = resource.client().expect("client");
            let object = Resource::create(&client, &TEST_OBJECT_INTERFACE, resource.version(), id)
                .expect("test_object");
            object.set_dispatcher(object_dispatch(fds.clone(), seen.clone()));
            object.post_event(PONG, vec![RawArgument::Uint(bytes as u32 + extra)]);
        }
        KILL => {
            let code = args.uint();
            resource.post_error(code, "killed by the test");
        }
        KILL_NOMEM => {
            if let Some(client) = resource.client() {
                client.post_no_memory();
            }
        }
        _ => {}
    }
}

/// How the client reaches the server.
pub enum Listen {
    /// A socketpair; the client end is returned.
    Pair,
    /// A listening socket `<dir>/<name>`.
    Socket(PathBuf, String),
}

/// Starts the server thread. With `Listen::Pair` the client end of the
/// socketpair is returned.
pub fn start(listen: Listen) -> (TestServer, Option<OwnedFd>) {
    let stop = Arc::new(AtomicBool::new(false));
    let (commands, command_rx) = channel::<Command>();
    let (fd_tx, fds) = channel::<OwnedFd>();
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (ready_tx, ready_rx) = channel::<()>();
    let (client_end, server_end) = match listen {
        Listen::Pair => {
            let (a, b) = UnixStream::pair().expect("socketpair");
            (Some(OwnedFd::from(a)), Some(OwnedFd::from(b)))
        }
        Listen::Socket(..) => (None, None),
    };
    let socket = match &listen {
        Listen::Socket(dir, name) => Some((dir.clone(), name.clone())),
        Listen::Pair => None,
    };

    let thread = {
        let stop = stop.clone();
        let seen = seen.clone();
        thread::spawn(move || {
            let display = Display::create().expect("display");
            let global_fds = fd_tx.clone();
            let global_seen = seen.clone();
            let _global = Global::create(
                &display,
                &TEST_COMPOSITOR_INTERFACE,
                3,
                move |client, version, id| {
                    let compositor =
                        Resource::create(client, &TEST_COMPOSITOR_INTERFACE, version, id)
                            .expect("compositor");
                    compositor.set_dispatcher(compositor_dispatch(
                        global_fds.clone(),
                        global_seen.clone(),
                    ));
                },
            )
            .expect("global");
            if let Some((dir, name)) = socket {
                display
                    .add_socket_in(&dir, &name)
                    .expect("listening socket");
            }
            if let Some(fd) = server_end {
                display.create_client(fd).expect("client");
            }
            let _ = ready_tx.send(());
            let event_loop = display.get_event_loop();
            while !stop.load(Ordering::SeqCst) {
                event_loop.dispatch(5).expect("server dispatch");
                while let Ok(command) = command_rx.try_recv() {
                    let client = display.get_client_list().into_iter().next();
                    if let Some(client) = client {
                        command(&client);
                    }
                }
                display.flush_clients();
            }
            drop(_global);
            display.destroy();
        })
    };
    ready_rx
        .recv_timeout(Duration::from_secs(10))
        .expect("server ready");

    (
        TestServer {
            stop,
            thread: Some(thread),
            commands,
            fds,
            seen,
        },
        client_end,
    )
}

/// A server on a socketpair and the client connected to it.
pub fn connect_pair() -> (TestServer, Connection) {
    let (server, fd) = start(Listen::Pair);
    let conn = Connection::connect_to_fd(fd.expect("client end")).expect("connect_to_fd");
    (server, conn)
}

/// Binds `test_compositor` through a registry: returns the registry and
/// compositor proxies.
pub fn bind_compositor(
    conn: &Connection,
) -> (hypertk_wayland_client::Proxy, hypertk_wayland_client::Proxy) {
    use hypertk_wayland_client::core_interfaces::WL_REGISTRY_INTERFACE;
    use std::cell::RefCell;
    use std::rc::Rc;

    let registry = conn
        .display()
        .marshal(
            1,
            vec![RawArgument::NewId(0)],
            Some(&WL_REGISTRY_INTERFACE),
            1,
        )
        .expect("registry");
    let globals: Rc<RefCell<Vec<(u32, String, u32)>>> = Rc::default();
    let g = globals.clone();
    registry.set_dispatcher(move |opcode, mut args| {
        if opcode == 0 {
            let name = args.uint();
            let interface = args.string().unwrap_or_default();
            let version = args.uint();
            g.borrow_mut().push((name, interface, version));
        }
    });
    conn.roundtrip().expect("roundtrip");
    let (name, _, version) = globals
        .borrow()
        .iter()
        .find(|(_, i, _)| i == "test_compositor")
        .cloned()
        .expect("test_compositor announced");
    let compositor = registry
        .marshal(
            0,
            vec![
                RawArgument::Uint(name),
                RawArgument::Str(Some("test_compositor".into())),
                RawArgument::Uint(version),
                RawArgument::NewId(0),
            ],
            Some(&TEST_COMPOSITOR_INTERFACE),
            version,
        )
        .expect("bind");
    (registry, compositor)
}

/// `create_object` with `data` written into a pipe whose read end is sent.
pub fn create_object(
    compositor: &hypertk_wayland_client::Proxy,
    data: &[u8],
    extra: u32,
) -> hypertk_wayland_client::Proxy {
    use std::os::fd::AsRawFd as _;
    let (r, w) = rustix::pipe::pipe().expect("pipe");
    rustix::io::write(&w, data).expect("write the pipe");
    drop(w);
    let object = compositor
        .marshal(
            CREATE_OBJECT,
            vec![
                RawArgument::NewId(0),
                RawArgument::Fd(r.as_raw_fd()),
                RawArgument::Uint(extra),
            ],
            Some(&TEST_OBJECT_INTERFACE),
            compositor.version(),
        )
        .expect("create_object");
    // The runtime duplicated the fd; ours is closed here.
    drop(r);
    object
}

/// Whether the pipe whose read end this is has no writer left (a read
/// returns end of file instead of `EAGAIN`).
pub fn writer_closed(read_end: &OwnedFd) -> bool {
    let flags = rustix::fs::fcntl_getfl(read_end).expect("getfl");
    rustix::fs::fcntl_setfl(read_end, flags | rustix::fs::OFlags::NONBLOCK).expect("setfl");
    let mut buf = [0u8; 8];
    matches!(rustix::io::read(read_end, &mut buf), Ok(0))
}
