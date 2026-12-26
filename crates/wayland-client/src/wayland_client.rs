// Ported from libwayland 1.26.0 (MIT):
//   src/wayland-client.c
//   src/wayland-client-core.h
// See LICENSES/MIT-wayland.txt.
// The public handles and `Args` keep the shape of HyperWM's minimal client runtime
// (BSD-3-Clause, crates/protocols/tests/support/client_runtime.rs);
// see LICENSES/BSD-3-Clause-HyperWM.txt.
//
// PORT: `struct wl_display`, `wl_proxy` and `wl_event_queue` are `DisplayData`, `ProxyData` and
// PORT:   `QueueData` behind `Rc`; the public handles are `Connection`, `Proxy`, `EventQueue`.
// PORT: one thread per connection (the handles are !Send): no mutex; a `RefCell` borrow stands
// PORT:   for the lock and is never held across a dispatcher call (upstream unlocks there).
// PORT: read_events with other readers pending does not wait on reader_cond (no other thread
// PORT:   can read); the last reader reads, as upstream.
// PORT: proxies are reference counted by `Rc` (wl_proxy_unref, increase_closure_args_refcount);
// PORT:   a destroyed proxy drops its dispatcher at once instead of at its free.
// PORT: queues live as long as a handle or a proxy holds them: there is no proxy_list and no
// PORT:   wl_event_queue_destroy; Connection::disconnect releases the display's two queues.
// PORT: object.implementation is only ever the display's listener (`Listener::Display`);
// PORT:   wl_closure_invoke (libffi) is replaced by the dispatcher of generated code.
// PORT: set_dispatcher replaces an earlier dispatcher and ignores wrappers (docs/API.md);
// PORT:   upstream fails, and aborts on wrappers.
// PORT: requests on a destroyed proxy are dropped with a log message (upstream: use after free).
// PORT: WAYLAND_SOCKET is not removed from the environment (std::env::remove_var is unsafe).
// PORT: the text of wl_display.error is kept in ProtocolError (upstream only logs it).
// PORT: an unknown event opcode and an untyped new_id in an event fail with EPROTO/EINVAL
// PORT:   (upstream returns -1 with a stale errno, or creates a proxy without interface).

use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::ffi::OsString;
use std::fmt;
use std::hash::{Hash, Hasher};
use std::io::{self, IsTerminal as _};
use std::os::fd::{AsFd, BorrowedFd, FromRawFd, OwnedFd};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::rc::{Rc, Weak};
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use hyperwm_wayland_server::protocol::{WL_CALLBACK_INTERFACE, WL_DISPLAY_INTERFACE};
use hyperwm_wayland_server::wire::{ArgKind, DisplayError, Fixed, Interface, Message, RawArgument};
use rustix::event::{PollFd, PollFlags};
use rustix::io::{Errno, FdFlags};
use rustix::net::{AddressFamily, SocketAddrUnix, SocketType};

use crate::connection::{
    self, Closure, ClosureArg, WL_DEBUG_COLOR_BLUE, WL_DEBUG_COLOR_GREEN, WL_DEBUG_COLOR_MAGENTA,
    WL_DEBUG_COLOR_RED, WL_DEBUG_COLOR_RESET, WL_MAX_MESSAGE_SIZE,
};
use crate::wayland_os;
use crate::wayland_util::{
    Map, WL_MAP_CLIENT_SIDE, WL_MAP_ENTRY_ZOMBIE, WL_SERVER_ID_START, wl_abort, wl_log,
};

/// First id of objects the server creates (`WL_SERVER_ID_START`).
pub const SERVER_ID_START: u32 = WL_SERVER_ID_START;

/// `sizeof(((struct sockaddr_un *)0)->sun_path)`.
const SUN_PATH_SIZE: usize = 108;

/// `WL_MARSHAL_FLAG_DESTROY`.
const WL_MARSHAL_FLAG_DESTROY: u32 = 1 << 0;

// enum wl_proxy_flag
const WL_PROXY_FLAG_ID_DELETED: u32 = 1 << 0;
const WL_PROXY_FLAG_DESTROYED: u32 = 1 << 1;
const WL_PROXY_FLAG_WRAPPER: u32 = 1 << 2;

/// Port of `struct wl_zombie`: the number of fds of each event
/// (`event_count` is the length).
pub(crate) struct Zombie {
    fd_count: Vec<i32>,
}

/// What an entry of the client's object map holds: a proxy, or (with
/// `WL_MAP_ENTRY_ZOMBIE`) the zombie of a destroyed one.
#[derive(Clone)]
pub(crate) enum MapData {
    Proxy(Rc<ProxyData>),
    Zombie(Rc<Zombie>),
}

type Dispatcher = Rc<dyn Fn(u16, Args)>;

/// `object.implementation` and `dispatcher` of `struct wl_proxy`.
#[derive(Clone)]
enum Listener {
    None,
    /// `display_listener`.
    Display,
    Dispatcher(Dispatcher),
}

/// Port of `struct wl_proxy`.
pub(crate) struct ProxyData {
    /// `object.interface`.
    interface: Cell<&'static Interface>,
    /// `object.id`.
    id: Cell<u32>,
    display: Weak<DisplayData>,
    queue: RefCell<Option<Rc<QueueData>>>,
    flags: Cell<u32>,
    listener: RefCell<Listener>,
    version: u32,
    tag: Cell<Option<&'static str>>,
}

impl ProxyData {
    pub(crate) fn id(&self) -> u32 {
        self.id.get()
    }

    pub(crate) fn interface(&self) -> &'static Interface {
        self.interface.get()
    }

    fn has_listener(&self) -> bool {
        !matches!(*self.listener.borrow(), Listener::None)
    }
}

/// Port of `struct wl_event_queue` (without `proxy_list`).
struct QueueData {
    event_list: RefCell<VecDeque<Closure>>,
    display: Weak<DisplayData>,
    name: Option<String>,
}

/// The `protocol_error` member of `struct wl_display`, plus the message.
#[derive(Clone)]
struct ProtocolErrorState {
    code: u32,
    interface: Option<&'static Interface>,
    id: u32,
    message: String,
}

/// Port of `struct wl_display`.
struct DisplayData {
    proxy: Rc<ProxyData>,
    connection: RefCell<connection::Connection>,

    /// errno of the last wl_display error
    last_error: Cell<i32>,

    /// When display gets an error event from some object, it stores
    /// information about it here, so that client can get this
    /// information afterwards
    protocol_error: RefCell<Option<ProtocolErrorState>>,
    fd: Rc<OwnedFd>,
    objects: RefCell<Map<MapData>>,
    display_queue: Rc<QueueData>,
    default_queue: Rc<QueueData>,

    reader_count: Cell<i32>,
    read_serial: Cell<u32>,
}

impl Drop for DisplayData {
    // PORT: wl_display_disconnect frees the queues and their events. Here a queued closure holds
    // PORT:   its proxy and the proxy holds its queue, so the last handle's drop breaks that
    // PORT:   cycle: every proxy in the map loses its queue and dispatcher, the display's queues
    // PORT:   drop their events (closing their fds).
    fn drop(&mut self) {
        let mut proxies = Vec::new();
        self.objects.get_mut().for_each(|data, _| {
            if let MapData::Proxy(p) = data {
                proxies.push(p.clone());
            }
            true
        });
        for p in &proxies {
            p.flags.set(p.flags.get() | WL_PROXY_FLAG_DESTROYED);
            let queue = p.queue.borrow_mut().take();
            let listener = std::mem::replace(&mut *p.listener.borrow_mut(), Listener::None);
            drop(queue);
            drop(listener);
        }
        drop(proxies);
        wl_event_queue_release(&self.default_queue);
        wl_event_queue_release(&self.display_queue);
    }
}

static DEBUG_CLIENT: AtomicBool = AtomicBool::new(false);
static DEBUG_COLOR: AtomicBool = AtomicBool::new(false);

fn debug_client() -> bool {
    DEBUG_CLIENT.load(Ordering::Relaxed)
}

fn debug_color() -> bool {
    DEBUG_COLOR.load(Ordering::Relaxed)
}

fn errno_error(e: i32) -> io::Error {
    io::Error::from_raw_os_error(e)
}

fn errno_of(e: &io::Error) -> i32 {
    e.raw_os_error().unwrap_or(0)
}

/// The protocol error the server sent (`wl_display_get_protocol_error`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProtocolError {
    /// The error code of the object's interface.
    pub code: u32,
    /// The interface of the object the error is about; `None` when the
    /// client had already destroyed the object.
    pub interface: Option<&'static Interface>,
    /// The id of the object the error is about (0 when destroyed).
    pub id: u32,
    /// The message the server sent.
    pub message: String,
}

impl fmt::Display for ProtocolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let interface = self.interface.map_or("[destroyed object]", |i| i.name);
        write!(
            f,
            "{interface}#{}: error {}: {}",
            self.id, self.code, self.message
        )
    }
}

impl std::error::Error for ProtocolError {}

impl DisplayData {
    /// Port of `display_wakeup_threads`.
    fn display_wakeup_threads(&self) {
        // Thread can get sleeping only in read_events(). If we're
        // waking it up, it means that the read completed or was
        // canceled, so we must increase the read_serial.
        // This prevents from indefinite sleeping in read_events().
        self.read_serial.set(self.read_serial.get().wrapping_add(1));
    }

    /// Port of `display_fatal_error`: called for local errors (no memory,
    /// server hung up).
    fn display_fatal_error(&self, mut error: i32) {
        if self.last_error.get() != 0 {
            return;
        }

        if error == 0 {
            error = Errno::FAULT.raw_os_error();
        }

        self.last_error.set(error);

        self.display_wakeup_threads();
    }

    /// Port of `display_protocol_error`: called for error events.
    fn display_protocol_error(
        &self,
        code: u32,
        id: u32,
        intf: Option<&'static Interface>,
        message: String,
    ) {
        if self.last_error.get() != 0 {
            return;
        }

        // set correct errno
        let err = if intf.is_some_and(|i| *i == WL_DISPLAY_INTERFACE) {
            match DisplayError(code) {
                DisplayError::INVALID_OBJECT | DisplayError::INVALID_METHOD => Errno::INVAL,
                DisplayError::NO_MEMORY => Errno::NOMEM,
                DisplayError::IMPLEMENTATION => Errno::PROTO,
                _ => Errno::FAULT,
            }
        } else {
            Errno::PROTO
        };

        self.last_error.set(err.raw_os_error());

        *self.protocol_error.borrow_mut() = Some(ProtocolErrorState {
            code,
            interface: intf,
            id,
            message,
        });

        // here it is not necessary to wake up threads like in
        // display_fatal_error, because this function is called from
        // an event handler and that means that read_events() is done
        // and woke up all threads.
    }

    fn last_error(&self) -> io::Error {
        errno_error(self.last_error.get())
    }
}

/// Port of `wl_event_queue_init`.
fn wl_event_queue_init(display: Weak<DisplayData>, name: Option<&str>) -> QueueData {
    QueueData {
        event_list: RefCell::new(VecDeque::new()),
        display,
        name: name.map(str::to_owned),
    }
}

/// Port of `validate_closure_objects`.
fn validate_closure_objects(closure: &mut Closure) {
    for (i, arg) in closure.message.args().enumerate().take(closure.count) {
        match arg.kind {
            ArgKind::NewId | ArgKind::Object => {
                if let ClosureArg::Object(Some(proxy)) = &closure.args[i]
                    && proxy.flags.get() & WL_PROXY_FLAG_DESTROYED != 0
                {
                    closure.args[i] = ClosureArg::Object(None);
                }
            }
            _ => {}
        }
    }
}

/// Port of `destroy_queued_closure`: dropping the closure unrefs its
/// proxies and closes its fds.
fn destroy_queued_closure(closure: Closure) {
    drop(closure);
}

/// Port of `wl_event_queue_release`: discards the queued events.
fn wl_event_queue_release(queue: &QueueData) {
    let events = std::mem::take(&mut *queue.event_list.borrow_mut());
    for closure in events {
        destroy_queued_closure(closure);
    }
}

/// Port of `message_count_fds`.
fn message_count_fds(message: &Message) -> i32 {
    message.args().filter(|a| a.kind == ArgKind::Fd).count() as i32
}

/// Port of `prepare_zombie`.
fn prepare_zombie(proxy: &ProxyData) -> Option<Rc<Zombie>> {
    let interface = proxy.interface();
    let mut zombie: Option<Zombie> = None;

    // If we hit an event with an FD, ensure we have a zombie object and
    // fill the fd_count slot for that event with the number of FDs for
    // that event. Interfaces with no events containing FDs will not have
    // zombie objects created.
    for (i, message) in interface.events.iter().enumerate() {
        let count = message_count_fds(message);

        if count == 0 {
            continue;
        }

        let zombie = zombie.get_or_insert_with(|| Zombie {
            fd_count: vec![0; interface.events.len()],
        });

        zombie.fd_count[i] = count;
    }

    zombie.map(Rc::new)
}

/// Port of `proxy_create`.
fn proxy_create(
    factory: &ProxyData,
    interface: &'static Interface,
    version: u32,
) -> io::Result<Rc<ProxyData>> {
    let display = factory
        .display
        .upgrade()
        .ok_or_else(|| errno_error(Errno::PIPE.raw_os_error()))?;

    let proxy = Rc::new(ProxyData {
        interface: Cell::new(interface),
        id: Cell::new(0),
        display: factory.display.clone(),
        queue: RefCell::new(factory.queue.borrow().clone()),
        flags: Cell::new(0),
        listener: RefCell::new(Listener::None),
        version,
        tag: Cell::new(None),
    });

    let id = display
        .objects
        .borrow_mut()
        .insert_new(0, Some(MapData::Proxy(proxy.clone())))?;
    proxy.id.set(id);

    Ok(proxy)
}

/// Port of `wl_proxy_create_for_id`.
fn wl_proxy_create_for_id(
    factory: &ProxyData,
    id: u32,
    interface: &'static Interface,
) -> io::Result<Rc<ProxyData>> {
    let display = factory
        .display
        .upgrade()
        .ok_or_else(|| errno_error(Errno::PIPE.raw_os_error()))?;

    let proxy = Rc::new(ProxyData {
        interface: Cell::new(interface),
        id: Cell::new(id),
        display: factory.display.clone(),
        queue: RefCell::new(factory.queue.borrow().clone()),
        flags: Cell::new(0),
        listener: RefCell::new(Listener::None),
        version: factory.version,
        tag: Cell::new(None),
    });

    display
        .objects
        .borrow_mut()
        .insert_at(0, id, Some(MapData::Proxy(proxy.clone())))?;

    Ok(proxy)
}

/// Port of `proxy_destroy`.
fn proxy_destroy(display: &DisplayData, proxy: &ProxyData) {
    let id = proxy.id();
    {
        let mut objects = display.objects.borrow_mut();
        if proxy.flags.get() & WL_PROXY_FLAG_ID_DELETED != 0 {
            objects.remove(id);
        } else if id < WL_SERVER_ID_START {
            let zombie = prepare_zombie(proxy);

            // The map now contains the zombie entry, until the delete_id
            // event arrives.
            let _ = objects.insert_at(WL_MAP_ENTRY_ZOMBIE, id, zombie.map(MapData::Zombie));
        } else {
            let _ = objects.insert_at(0, id, None);
        }
    }

    proxy.flags.set(proxy.flags.get() | WL_PROXY_FLAG_DESTROYED);

    let queue = proxy.queue.borrow_mut().take();
    let listener = std::mem::replace(&mut *proxy.listener.borrow_mut(), Listener::None);
    drop(queue);
    drop(listener);
}

/// Port of `wl_proxy_destroy_caller_locks`.
fn wl_proxy_destroy_caller_locks(display: &DisplayData, proxy: &ProxyData) {
    if proxy.flags.get() & WL_PROXY_FLAG_WRAPPER != 0 {
        wl_abort("Tried to destroy wrapper with wl_proxy_destroy()\n");
    }

    proxy_destroy(display, proxy);
}

/// Port of `create_outgoing_proxy`.
fn create_outgoing_proxy(
    proxy: &ProxyData,
    message: &Message,
    args: &mut [RawArgument],
    interface: &'static Interface,
    version: u32,
) -> io::Result<Option<Rc<ProxyData>>> {
    let mut new_proxy = None;

    for (i, arg) in message.args().enumerate() {
        if arg.kind != ArgKind::NewId {
            continue;
        }

        let created = proxy_create(proxy, interface, version)?;

        args[i] = RawArgument::NewId(created.id());
        new_proxy = Some(created);
    }

    Ok(new_proxy)
}

/// Port of `wl_proxy_marshal_array_flags`.
fn wl_proxy_marshal_array_flags(
    proxy: &Rc<ProxyData>,
    opcode: u32,
    interface: Option<&'static Interface>,
    version: u32,
    flags: u32,
    mut args: Vec<RawArgument>,
) -> Option<Rc<ProxyData>> {
    let disp = proxy.display.upgrade()?;
    if proxy.flags.get() & WL_PROXY_FLAG_DESTROYED != 0 {
        wl_log(&format!(
            "request {}.{} on a destroyed proxy {}#{} ignored\n",
            proxy.interface().name,
            proxy
                .interface()
                .requests
                .get(opcode as usize)
                .map_or("[unknown]", |m| m.name),
            proxy.interface().name,
            proxy.id()
        ));
        return None;
    }

    let mut new_proxy = None;
    let message = &proxy.interface().requests[opcode as usize];
    // PORT: upstream reads as many arguments as the signature has.
    assert_eq!(
        args.len(),
        message.arg_count(),
        "argument count of request {}.{}",
        proxy.interface().name,
        message.name
    );

    'err_unlock: {
        if let Some(interface) = interface {
            match create_outgoing_proxy(proxy, message, &mut args, interface, version) {
                Ok(Some(p)) => new_proxy = Some(p),
                // No new_id argument, or no id left: nothing is sent, as upstream.
                Ok(None) | Err(_) => break 'err_unlock,
            }
        }

        if disp.last_error.get() != 0 {
            break 'err_unlock;
        }

        let mut closure = match connection::closure_marshal(proxy.id(), opcode, args, message) {
            Ok(c) => c,
            Err(e) => {
                wl_log(&format!(
                    "Error marshalling request for {}.{}: {}\n",
                    proxy.interface().name,
                    message.name,
                    e
                ));
                disp.display_fatal_error(errno_of(&e));
                break 'err_unlock;
            }
        };

        if debug_client() {
            let queue_name = proxy.queue.borrow().as_ref().and_then(|q| q.name.clone());
            let objects = disp.objects.borrow();
            connection::closure_print(
                &closure,
                proxy.interface().name,
                proxy.id(),
                true,
                false,
                queue_name.as_deref(),
                debug_color(),
                &|id| match objects.lookup(id) {
                    Some(MapData::Proxy(p)) => Some(p.interface().name),
                    _ => None,
                },
            );
        }

        let sent = connection::closure_send(&mut closure, &mut disp.connection.borrow_mut());
        if let Err(e) = sent {
            wl_log(&format!(
                "Error sending request for {}.{}: {}\n",
                proxy.interface().name,
                message.name,
                e
            ));
            disp.display_fatal_error(errno_of(&e));
        }

        drop(closure);
    }

    if flags & WL_MARSHAL_FLAG_DESTROY != 0 {
        wl_proxy_destroy_caller_locks(&disp, proxy);
    }

    new_proxy
}

/// Port of `display_handle_error`.
fn display_handle_error(
    display: &DisplayData,
    proxy: Option<&ProxyData>,
    code: u32,
    message: Option<String>,
) {
    let message = message.unwrap_or_default();
    let (object_id, interface) = match proxy {
        Some(proxy) => {
            wl_log(&format!(
                "{}#{}: error {}: {}\n",
                proxy.interface().name,
                proxy.id(),
                code,
                message
            ));

            (proxy.id(), Some(proxy.interface()))
        }
        None => {
            wl_log(&format!("[destroyed object]: error {code}: {message}\n"));

            (0, None)
        }
    };

    display.display_protocol_error(code, object_id, interface, message);
}

/// Port of `display_handle_delete_id`.
fn display_handle_delete_id(display: &DisplayData, id: u32) {
    let mut objects = display.objects.borrow_mut();

    let proxy = objects.lookup(id);

    if connection::object_is_zombie(&objects, id) {
        // For zombie objects, the 'proxy' is actually the zombie
        // event-information structure, which we can free.
        objects.remove(id);
        drop(objects);
        drop(proxy);
    } else if let Some(MapData::Proxy(proxy)) = proxy {
        proxy
            .flags
            .set(proxy.flags.get() | WL_PROXY_FLAG_ID_DELETED);
    } else {
        wl_log(&format!(
            "error: received delete_id for unknown id ({id})\n"
        ));
    }
}

/// Port of `connect_to_socket`.
fn connect_to_socket(name: Option<&str>) -> io::Result<OwnedFd> {
    let name: OsString = match name {
        Some(n) => n.into(),
        None => std::env::var_os("WAYLAND_DISPLAY").unwrap_or_else(|| "wayland-0".into()),
    };

    let path_is_absolute = name.as_bytes().first() == Some(&b'/');

    let runtime_dir = std::env::var_os("XDG_RUNTIME_DIR");
    let runtime_ok = runtime_dir
        .as_ref()
        .is_some_and(|r| r.as_bytes().first() == Some(&b'/'));
    if !runtime_ok && !path_is_absolute {
        wl_log("error: XDG_RUNTIME_DIR is invalid or not set in the environment.\n");
        // to prevent programs reporting
        // "failed to create display: Success"
        return Err(errno_error(Errno::NOENT.raw_os_error()));
    }

    let fd = wayland_os::socket_cloexec(AddressFamily::UNIX, SocketType::STREAM)?;

    let path: Vec<u8> = if !path_is_absolute {
        let runtime_dir = runtime_dir.unwrap_or_default();
        let mut p = runtime_dir.into_vec();
        p.push(b'/');
        p.extend_from_slice(name.as_bytes());
        p
    } else {
        // absolute path
        name.as_bytes().to_vec()
    };
    let name_size = path.len() + 1;

    if name_size > SUN_PATH_SIZE {
        wl_log(&format!(
            "error: socket path \"{}\" plus null terminator exceeds {} bytes\n",
            String::from_utf8_lossy(&path),
            SUN_PATH_SIZE
        ));
        drop(fd);
        // to prevent programs reporting
        // "failed to add socket: Success"
        return Err(errno_error(Errno::NAMETOOLONG.raw_os_error()));
    }

    let addr = SocketAddrUnix::new(OsString::from_vec(path))?;

    rustix::net::connect(&fd, &addr)?;

    Ok(fd)
}

/// strtol(connection, &end, 10) with the checks of `wl_display_connect`:
/// the whole string must be a number.
fn parse_wayland_socket(s: &[u8]) -> Option<i32> {
    // strtol skips leading white space and takes an optional sign.
    let s = &s[s.iter().position(|c| !c.is_ascii_whitespace())?..];
    let (negative, digits) = match s.first() {
        Some(b'-') => (true, &s[1..]),
        Some(b'+') => (false, &s[1..]),
        _ => (false, s),
    };
    if digits.is_empty() || !digits.iter().all(u8::is_ascii_digit) {
        return None;
    }
    let mut value: i64 = 0;
    for d in digits {
        value = value.checked_mul(10)?.checked_add(i64::from(d - b'0'))?;
    }
    let value = if negative { -value } else { value };
    // PORT: the long is truncated to int by the assignment upstream; out-of-range is refused here.
    i32::try_from(value).ok()
}

/// The client end of a Wayland connection (`struct wl_display *`).
///
/// Cheap to clone; all clones are the same connection, and the socket is
/// closed when the last one is dropped. `!Send`: one thread owns a
/// connection and every proxy and queue on it.
#[derive(Clone)]
pub struct Connection(Rc<DisplayData>);

impl Connection {
    /// `wl_display_connect`: `$WAYLAND_SOCKET` (an inherited fd) first, then
    /// `name`, `$WAYLAND_DISPLAY` or `wayland-0`, relative to
    /// `$XDG_RUNTIME_DIR` unless absolute.
    pub fn connect(name: Option<&str>) -> io::Result<Connection> {
        let fd = if let Some(connection) = std::env::var_os("WAYLAND_SOCKET") {
            let Some(fd) = parse_wayland_socket(connection.as_bytes()) else {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "WAYLAND_SOCKET is not a file descriptor number",
                ));
            };
            if fd < 0 {
                return Err(errno_error(Errno::BADF.raw_os_error()));
            }

            // SAFETY: fd is not -1; fcntl(F_GETFD) on a number that is not
            // an open fd fails with EBADF and touches nothing.
            let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
            match rustix::io::fcntl_getfd(borrowed) {
                Err(Errno::BADF) => return Err(errno_error(Errno::BADF.raw_os_error())),
                Ok(flags) => {
                    let _ = rustix::io::fcntl_setfd(borrowed, flags | FdFlags::CLOEXEC);
                }
                Err(_) => {}
            }
            // SAFETY: WAYLAND_SOCKET hands this process an open, connected
            // socket that nothing else owns (the protocol's contract); it is
            // taken over here.
            unsafe { OwnedFd::from_raw_fd(fd) }
        } else {
            connect_to_socket(name)?
        };

        Connection::connect_to_fd(fd)
    }

    /// `wl_display_connect_to_fd`: takes a connected Unix socket.
    pub fn connect_to_fd(fd: OwnedFd) -> io::Result<Connection> {
        let non_empty = |name: &str| std::env::var_os(name).is_some_and(|v| !v.is_empty());
        let debug = std::env::var("WAYLAND_DEBUG").ok();
        if debug.is_some()
            && (connection::check_env_token(debug.as_deref(), "client")
                || connection::check_env_token(debug.as_deref(), "1"))
        {
            DEBUG_CLIENT.store(true, Ordering::Relaxed);
            if io::stderr().is_terminal() {
                DEBUG_COLOR.store(true, Ordering::Relaxed);
            }
        }

        if non_empty("FORCE_COLOR") {
            DEBUG_COLOR.store(true, Ordering::Relaxed);
        }

        if non_empty("NO_COLOR") {
            DEBUG_COLOR.store(false, Ordering::Relaxed);
        }

        let fd = Rc::new(fd);
        let mut objects: Map<MapData> = Map::init(WL_MAP_CLIENT_SIDE);
        objects.insert_at(0, 0, None)?;

        let display = Rc::new_cyclic(|weak: &Weak<DisplayData>| {
            let default_queue = Rc::new(wl_event_queue_init(weak.clone(), Some("Default Queue")));
            let display_queue = Rc::new(wl_event_queue_init(weak.clone(), Some("Display Queue")));
            let proxy = Rc::new(ProxyData {
                interface: Cell::new(&WL_DISPLAY_INTERFACE),
                id: Cell::new(0),
                display: weak.clone(),
                listener: RefCell::new(Listener::Display),
                queue: RefCell::new(Some(default_queue.clone())),
                flags: Cell::new(0),
                // We set this version to 0 for backwards compatibility.
                //
                // If a client is using old versions of protocol headers,
                // it will use unversioned API to create proxies.  Those
                // proxies will inherit this 0.
                //
                // A client could be passing these proxies into library
                // code newer than the headers that checks proxy
                // versions.  When the proxy version is reported as 0
                // the library will know that it can't reliably determine
                // the proxy version, and should do whatever fallback is
                // required.
                //
                // This trick forces wl_display to always report 0, but
                // since it's a special object that we can't bind
                // specific versions of anyway, this should be fine.
                version: 0,
                tag: Cell::new(None),
            });
            DisplayData {
                proxy,
                connection: RefCell::new(connection::Connection::create(fd.clone(), 0)),
                last_error: Cell::new(0),
                protocol_error: RefCell::new(None),
                fd,
                objects: RefCell::new(objects),
                display_queue,
                default_queue,
                reader_count: Cell::new(0),
                read_serial: Cell::new(0),
            }
        });

        let id = display
            .objects
            .borrow_mut()
            .insert_new(0, Some(MapData::Proxy(display.proxy.clone())))?;
        display.proxy.id.set(id);

        Ok(Connection(display))
    }

    /// The `wl_display` proxy (object 1).
    pub fn display(&self) -> Proxy {
        Proxy(self.0.proxy.clone())
    }

    /// `wl_display_get_fd`: the socket, for polling.
    pub fn get_fd(&self) -> BorrowedFd<'_> {
        self.0.fd.as_fd()
    }

    /// `wl_display_flush`: sends the buffered requests and returns the
    /// number of bytes sent. `WouldBlock` when the socket is full (poll for
    /// writability and flush again); not fatal.
    pub fn flush(&self) -> io::Result<usize> {
        let display = &self.0;
        if display.last_error.get() != 0 {
            return Err(display.last_error());
        }

        // We don't make EPIPE a fatal error here, so that we may try to
        // read events after the failed flush. When the compositor sends
        // an error it will close the socket, and if we make EPIPE fatal
        // here we don't get a chance to process the error.
        let ret = display.connection.borrow_mut().flush();
        if let Err(e) = &ret {
            let errno = errno_of(e);
            if errno != Errno::AGAIN.raw_os_error() && errno != Errno::PIPE.raw_os_error() {
                display.display_fatal_error(errno);
            }
        }

        ret
    }

    /// `wl_display_dispatch`: dispatches the default queue, blocking until
    /// at least one event arrives when none is queued.
    pub fn dispatch(&self) -> io::Result<usize> {
        self.default_queue().dispatch()
    }

    /// `wl_display_dispatch_timeout`: as [`Connection::dispatch`], waiting at
    /// most `timeout` (`None`: forever); `Ok(0)` on timeout.
    pub fn dispatch_timeout(&self, timeout: Option<Duration>) -> io::Result<usize> {
        self.default_queue().dispatch_timeout(timeout)
    }

    /// `wl_display_dispatch_pending`: dispatches what is queued, never reads.
    pub fn dispatch_pending(&self) -> io::Result<usize> {
        self.default_queue().dispatch_pending()
    }

    /// `wl_display_dispatch_pending_single`: dispatches at most one event
    /// of the default queue (after the display's own events).
    pub fn dispatch_pending_single(&self) -> io::Result<usize> {
        self.default_queue().dispatch_pending_single()
    }

    /// `wl_display_roundtrip`: sends `wl_display.sync` and dispatches the
    /// default queue until its `done` arrives. Returns the count of the
    /// last dispatch, as upstream.
    pub fn roundtrip(&self) -> io::Result<usize> {
        self.default_queue().roundtrip()
    }

    /// `wl_display_prepare_read`: announces a read of the socket. Fails with
    /// `WouldBlock` while the default queue holds events (dispatch them
    /// first). Every successful call is followed by exactly one
    /// [`Connection::read_events`] or [`Connection::cancel_read`].
    pub fn prepare_read(&self) -> io::Result<()> {
        self.default_queue().prepare_read()
    }

    /// `wl_display_read_events`: reads what the socket has and queues the
    /// events on their proxies' queues. Does not block.
    pub fn read_events(&self) -> io::Result<()> {
        let display = &self.0;

        if display.last_error.get() != 0 {
            display.cancel_read();

            return Err(display.last_error());
        }

        display.read_events()
    }

    /// `wl_display_cancel_read`.
    pub fn cancel_read(&self) {
        self.0.cancel_read();
    }

    /// `wl_display_get_error`: the error that broke the connection.
    pub fn get_error(&self) -> Option<io::Error> {
        let e = self.0.last_error.get();
        (e != 0).then(|| errno_error(e))
    }

    /// `wl_display_get_protocol_error`.
    pub fn protocol_error(&self) -> Option<ProtocolError> {
        self.0
            .protocol_error
            .borrow()
            .as_ref()
            .map(|e| ProtocolError {
                code: e.code,
                interface: e.interface,
                id: e.id,
                message: e.message.clone(),
            })
    }

    /// `wl_display_create_queue_with_name` (`wl_display_create_queue`
    /// without a name).
    pub fn create_queue(&self, name: Option<&str>) -> EventQueue {
        EventQueue(Rc::new(wl_event_queue_init(Rc::downgrade(&self.0), name)))
    }

    /// The queue proxies are on unless moved (`display->default_queue`).
    pub fn default_queue(&self) -> EventQueue {
        EventQueue(self.0.default_queue.clone())
    }

    /// `wl_display_set_max_buffer_size`: the largest the connection's
    /// buffers may grow (0: unbounded, the default); a request that does not
    /// fit while the socket is full fails the connection with `E2BIG`.
    pub fn set_max_buffer_size(&self, size: usize) {
        self.0.connection.borrow_mut().set_max_buffer_size(size);
    }

    /// Bytes queued and not yet sent.
    pub fn pending_output(&self) -> usize {
        self.0.connection.borrow().pending_output()
    }

    /// `wl_display_disconnect`: shuts the socket down at once, drops every
    /// queued event of the display's queues and every zombie, and marks all
    /// proxies destroyed (dropping their dispatchers). Handles stay valid as
    /// inert objects; every call fails with `EPIPE` afterwards; the fd is
    /// closed when the last clone of the connection is dropped.
    pub fn disconnect(&self) {
        let display = &self.0;
        // PORT: Rust handles outlive the display, so it is shut down and marked broken, not freed.
        let _ = rustix::net::shutdown(&*display.fd, rustix::net::Shutdown::Both);
        if display.last_error.get() == 0 {
            display.last_error.set(Errno::PIPE.raw_os_error());
        }

        display.connection.borrow_mut().destroy();

        let mut proxies = Vec::new();
        {
            let objects = display.objects.borrow();
            objects.for_each(|data, _| {
                if let MapData::Proxy(p) = data {
                    proxies.push(p.clone());
                }
                true
            });
        }
        let released = {
            let mut objects = display.objects.borrow_mut();
            let mut fresh = Map::init(WL_MAP_CLIENT_SIDE);
            // Id 0 stays reserved, as in wl_display_connect_to_fd.
            let _ = fresh.insert_at(0, 0, None);
            let mut old = std::mem::replace(&mut *objects, fresh);
            drop(objects);
            old.release();
            old
        };
        drop(released);

        wl_event_queue_release(&display.default_queue);
        wl_event_queue_release(&display.display_queue);

        let mut listeners = Vec::new();
        for p in &proxies {
            p.flags.set(p.flags.get() | WL_PROXY_FLAG_DESTROYED);
            listeners.push(std::mem::replace(
                &mut *p.listener.borrow_mut(),
                Listener::None,
            ));
        }
        drop(listeners);
        drop(proxies);
    }

    /// Whether `id` is still in the object map: a live proxy, or a destroyed
    /// one whose id waits for its `delete_id`.
    pub fn knows_id(&self, id: u32) -> bool {
        let objects = self.0.objects.borrow();
        objects.is_used(id)
            && (objects.lookup(id).is_some() || objects.lookup_flags(id) & WL_MAP_ENTRY_ZOMBIE != 0)
    }
}

impl fmt::Debug for Connection {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Connection")
            .field("fd", &*self.0.fd)
            .field("last_error", &self.0.last_error.get())
            .finish()
    }
}

impl DisplayData {
    /// Port of `sync_callback` and `wl_display_roundtrip_queue`.
    fn roundtrip_queue(self: &Rc<Self>, queue: &EventQueue) -> io::Result<usize> {
        let done = Rc::new(Cell::new(false));
        let mut ret: io::Result<usize> = Ok(0);

        let display_wrapper = Proxy(self.proxy.clone()).create_wrapper();

        display_wrapper.set_queue(Some(queue));
        // wl_display_sync(display_wrapper)
        let callback = wl_proxy_marshal_array_flags(
            &display_wrapper.0,
            0,
            Some(&WL_CALLBACK_INTERFACE),
            display_wrapper.version(),
            0,
            vec![RawArgument::NewId(0)],
        );
        display_wrapper.destroy();

        let Some(callback) = callback.map(Proxy) else {
            return Err(self.error_or(Errno::NOMEM));
        };

        let flag = done.clone();
        let weak = Rc::downgrade(&callback.0);
        callback.set_dispatcher(move |_, _| {
            // sync_callback
            flag.set(true);
            if let Some(callback) = weak.upgrade() {
                Proxy(callback).destroy();
            }
        });
        while !done.get() && ret.is_ok() {
            ret = queue.dispatch();
        }

        if ret.is_err() && !done.get() {
            callback.destroy();
        }

        ret
    }

    /// The error a failed call reports: `last_error`, or `fallback` when
    /// the connection is not broken.
    fn error_or(&self, fallback: Errno) -> io::Error {
        match self.last_error.get() {
            0 => fallback.into(),
            e => errno_error(e),
        }
    }

    /// Port of `create_proxies`.
    fn create_proxies(&self, sender: &ProxyData, closure: &mut Closure) -> io::Result<()> {
        let message = closure.message;
        for (i, arg) in message.args().enumerate() {
            if arg.kind != ArgKind::NewId {
                continue;
            }

            let ClosureArg::Id(id) = closure.args[i] else {
                continue;
            };
            if id == 0 {
                closure.args[i] = ClosureArg::Object(None);
                continue;
            }
            let Some(Some(interface)) = message.types.get(i).copied() else {
                wl_log(&format!(
                    "new id ({}) without interface, message {}({})\n",
                    id, message.name, message.signature
                ));
                return Err(Errno::INVAL.into());
            };
            let proxy = wl_proxy_create_for_id(sender, id, interface)?;
            closure.args[i] = ClosureArg::Object(Some(proxy));
        }

        Ok(())
    }

    /// Port of `queue_event`: queues the message at the head of the input
    /// (`len` bytes available). `Ok(0)` when it is not complete yet,
    /// otherwise its size.
    fn queue_event(&self, len: usize) -> io::Result<usize> {
        let mut p = [0u8; 8];
        self.connection.borrow().copy(&mut p);
        let id = u32::from_ne_bytes([p[0], p[1], p[2], p[3]]);
        let p1 = u32::from_ne_bytes([p[4], p[5], p[6], p[7]]);
        let opcode = (p1 & 0xffff) as usize;
        let size = (p1 >> 16) as usize;

        // If the message is larger than the maximum size of the
        // connection buffer, the connection buffer will fill to
        // its max size and stay there, with no message ever
        // successfully being processed.  If the user of
        // libwayland-client uses a level-triggered event loop,
        // this will cause the client to enter a loop that
        // consumes CPU.  To avoid this, immediately drop the
        // connection.  Since the maximum size of a message should
        // not depend on the max buffer size chosen by the client,
        // always compare the message size against the
        // limit enforced by libwayland 1.22 and below (4096),
        // rather than the actual value the client chose.
        if size > WL_MAX_MESSAGE_SIZE {
            wl_log(&format!(
                "Message length {size} exceeds limit {WL_MAX_MESSAGE_SIZE}\n"
            ));
            return Err(Errno::TOOBIG.into());
        }

        if len < size {
            return Ok(0);
        }

        // If our proxy is gone or a zombie, just eat the event (and any FDs,
        // if applicable).
        let (proxy, is_zombie, zombie) = {
            let objects = self.objects.borrow();
            let entry = objects.lookup(id);
            let is_zombie = connection::object_is_zombie(&objects, id);
            match entry {
                Some(MapData::Proxy(p)) => (Some(p), is_zombie, None),
                Some(MapData::Zombie(z)) => (None, is_zombie, Some(z)),
                None => (None, is_zombie, None),
            }
        };
        let proxy = match proxy {
            Some(proxy) if !is_zombie => proxy,
            _ => {
                let num_zombie_fds = match &zombie {
                    Some(z) if opcode < z.fd_count.len() => z.fd_count[opcode],
                    _ => 0,
                };

                if debug_client() {
                    let (tv_sec, tv_nsec) = connection::realtime();
                    let color = debug_color();
                    let c = |code: &'static str| if color { code } else { "" };
                    eprintln!(
                        "{}[{:02}:{:02}:{:02}.{:06}] {}discarded {}[{}]{}#{}{}.[event {}]{}({} fd, {} byte)",
                        c(WL_DEBUG_COLOR_GREEN),
                        ((tv_sec / 3600) % 24) as u32,
                        ((tv_sec / 60) % 60) as u32,
                        (tv_sec % 60) as u32,
                        (tv_nsec / 1000) as u32,
                        c(WL_DEBUG_COLOR_RED),
                        c(WL_DEBUG_COLOR_BLUE),
                        if zombie.is_some() {
                            "zombie"
                        } else {
                            "unknown"
                        },
                        c(WL_DEBUG_COLOR_MAGENTA),
                        id,
                        c(WL_DEBUG_COLOR_BLUE),
                        opcode,
                        c(WL_DEBUG_COLOR_RESET),
                        num_zombie_fds,
                        size
                    );
                }
                let mut connection = self.connection.borrow_mut();
                if num_zombie_fds > 0 {
                    connection.close_fds_in(num_zombie_fds);
                }

                connection.consume(size);
                return Ok(size);
            }
        };

        let interface = proxy.interface();
        if opcode >= interface.events.len() {
            wl_log(&format!(
                "interface '{}' has no event {}\n",
                interface.name, opcode
            ));
            return Err(Errno::PROTO.into());
        }

        let message = &interface.events[opcode];
        let mut closure = {
            let mut objects = self.objects.borrow_mut();
            self.connection
                .borrow_mut()
                .demarshal(size, &mut objects, message)?
        };

        self.create_proxies(&proxy, &mut closure)?;

        connection::closure_lookup_objects(&mut closure, &self.objects.borrow())?;

        let queue = if Rc::ptr_eq(&proxy, &self.proxy) {
            Some(self.display_queue.clone())
        } else {
            proxy.queue.borrow().clone()
        };
        closure.proxy = Some(proxy);

        let Some(queue) = queue else {
            wl_abort("Tried to add event to destroyed queue\n");
        };

        queue.event_list.borrow_mut().push_back(closure);

        Ok(size)
    }

    /// Port of `wl_closure_dispatch` for the generated dispatchers: the
    /// closure's arguments become the dispatcher's `Args` (the fds move
    /// with them, `wl_closure_clear_fds`).
    fn closure_dispatch(closure: Closure, dispatcher: &Dispatcher, opcode: u16) {
        let message = closure.message;
        let args = message
            .args()
            .zip(closure.args)
            .map(|(spec, arg)| match (spec.kind, arg) {
                (_, ClosureArg::Int(v)) => Argument::Int(v),
                (_, ClosureArg::Uint(v)) => Argument::Uint(v),
                (_, ClosureArg::Fixed(v)) => Argument::Fixed(v),
                (_, ClosureArg::Str(v)) => Argument::Str(v),
                (ArgKind::NewId, ClosureArg::Object(p)) => Argument::NewId(p.map(Proxy)),
                (_, ClosureArg::Object(p)) => Argument::Object(p.map(Proxy)),
                (ArgKind::NewId, ClosureArg::Id(_)) => Argument::NewId(None),
                (_, ClosureArg::Id(_)) => Argument::Object(None),
                (_, ClosureArg::Array(v)) => Argument::Array(v),
                (_, ClosureArg::Fd(fd)) => {
                    Argument::Fd(fd.expect("wl_connection_demarshal takes an fd for every h"))
                }
            })
            .collect();
        dispatcher(opcode, Args::new(args));
    }

    /// The `wl_closure_invoke` of `display_listener`.
    fn invoke_display_listener(&self, mut closure: Closure) {
        match closure.opcode {
            0 => {
                let mut args = closure.args.drain(..);
                let object = match args.next() {
                    Some(ClosureArg::Object(o)) => o,
                    _ => None,
                };
                let code = match args.next() {
                    Some(ClosureArg::Uint(c)) => c,
                    _ => 0,
                };
                let message = match args.next() {
                    Some(ClosureArg::Str(s)) => s,
                    _ => None,
                };
                drop(args);
                display_handle_error(self, object.as_deref(), code, message);
            }
            1 => {
                if let Some(ClosureArg::Uint(id)) = closure.args.first() {
                    let id = *id;
                    display_handle_delete_id(self, id);
                }
            }
            _ => {}
        }
        destroy_queued_closure(closure);
    }

    /// Port of `dispatch_event`.
    fn dispatch_event(&self, queue: &QueueData) {
        let Some(mut closure) = queue.event_list.borrow_mut().pop_front() else {
            return;
        };
        let opcode = closure.opcode as u16;

        // Verify that the receiving object is still valid by checking if has
        // been destroyed by the application.
        validate_closure_objects(&mut closure);
        let proxy = closure
            .proxy
            .clone()
            .expect("queue_event sets the proxy of every queued closure");
        let proxy_destroyed = proxy.flags.get() & WL_PROXY_FLAG_DESTROYED != 0;

        if debug_client() {
            let discarded = proxy_destroyed || !proxy.has_listener();

            connection::closure_print(
                &closure,
                proxy.interface().name,
                proxy.id(),
                false,
                discarded,
                queue.name.as_deref(),
                debug_color(),
                &|_| None,
            );
        }

        if proxy_destroyed {
            destroy_queued_closure(closure);
            return;
        }

        // The lock is released here upstream: no borrow is held below.
        let listener = proxy.listener.borrow().clone();
        match listener {
            Listener::Dispatcher(dispatcher) => {
                Self::closure_dispatch(closure, &dispatcher, opcode);
            }
            Listener::Display => self.invoke_display_listener(closure),
            Listener::None => destroy_queued_closure(closure),
        }
    }

    /// Port of `read_events`.
    fn read_events(&self) -> io::Result<()> {
        self.reader_count.set(self.reader_count.get() - 1);
        if self.reader_count.get() == 0 {
            let total = self.connection.borrow_mut().read();
            let total = match total {
                Err(e) => {
                    if e.kind() == io::ErrorKind::WouldBlock {
                        // we must wake up threads whenever
                        // the reader_count dropped to 0
                        self.display_wakeup_threads();

                        return Ok(());
                    }

                    self.display_fatal_error(errno_of(&e));
                    return Err(e);
                }
                Ok(0) => {
                    // The compositor has closed the socket. This
                    // should be considered an error so we'll fake
                    // an errno
                    let e = Errno::PIPE.raw_os_error();
                    self.display_fatal_error(e);
                    return Err(errno_error(e));
                }
                Ok(total) => total,
            };

            let mut rem = total;
            while rem >= 8 {
                match self.queue_event(rem) {
                    Err(e) => {
                        self.display_fatal_error(errno_of(&e));
                        return Err(e);
                    }
                    Ok(0) => break,
                    Ok(size) => rem -= size,
                }
            }

            self.display_wakeup_threads();
        } else if self.last_error.get() != 0 {
            // PORT: no reader_cond wait: another reader on this thread reads later.
            return Err(self.last_error());
        }

        Ok(())
    }

    /// Port of `cancel_read`.
    fn cancel_read(&self) {
        self.reader_count.set(self.reader_count.get() - 1);
        if self.reader_count.get() == 0 {
            self.display_wakeup_threads();
        }
    }

    /// Port of `dispatch_queue`.
    fn dispatch_queue(&self, queue: &QueueData) -> io::Result<usize> {
        if self.last_error.get() != 0 {
            return Err(self.last_error());
        }

        let mut count = 0;
        while !self.display_queue.event_list.borrow().is_empty() {
            self.dispatch_event(&self.display_queue);
            if self.last_error.get() != 0 {
                return Err(self.last_error());
            }
            count += 1;
        }

        while !queue.event_list.borrow().is_empty() {
            self.dispatch_event(queue);
            if self.last_error.get() != 0 {
                return Err(self.last_error());
            }
            count += 1;
        }

        Ok(count)
    }

    /// Port of `dispatch_queue_single`.
    fn dispatch_queue_single(&self, queue: &QueueData) -> io::Result<usize> {
        if self.last_error.get() != 0 {
            return Err(self.last_error());
        }

        while !self.display_queue.event_list.borrow().is_empty() {
            self.dispatch_event(&self.display_queue);
            if self.last_error.get() != 0 {
                return Err(self.last_error());
            }
        }

        if !queue.event_list.borrow().is_empty() {
            self.dispatch_event(queue);
            if self.last_error.get() != 0 {
                return Err(self.last_error());
            }
            Ok(1)
        } else {
            Ok(0)
        }
    }

    /// Port of `wl_display_prepare_read_queue`.
    fn prepare_read_queue(&self, queue: &QueueData) -> io::Result<()> {
        if !queue.event_list.borrow().is_empty() {
            Err(Errno::AGAIN.into())
        } else {
            self.reader_count.set(self.reader_count.get() + 1);
            Ok(())
        }
    }

    /// Port of `wl_display_poll`: the number of ready fds (0 on timeout).
    fn poll(&self, events: PollFlags, deadline: Option<Instant>) -> io::Result<usize> {
        loop {
            let remaining_timeout = deadline.map(|d| {
                let left = d.saturating_duration_since(Instant::now());
                rustix::time::Timespec {
                    tv_sec: left.as_secs() as i64,
                    tv_nsec: i64::from(left.subsec_nanos()),
                }
            });
            let mut pfd = [PollFd::new(&*self.fd, events)];
            match rustix::event::poll(&mut pfd, remaining_timeout.as_ref()) {
                Err(Errno::INTR) => continue,
                Err(e) => return Err(e.into()),
                Ok(n) => return Ok(n),
            }
        }
    }

    /// Port of `wl_display_dispatch_queue_timeout`.
    fn dispatch_queue_timeout(
        self: &Rc<Self>,
        queue: &QueueData,
        timeout: Option<Duration>,
    ) -> io::Result<usize> {
        let deadline = timeout.map(|t| Instant::now() + t);
        let display = Connection(self.clone());

        if self.prepare_read_queue(queue).is_err() {
            return self.dispatch_queue_pending(queue);
        }

        let mut ret;
        loop {
            ret = display.flush();

            match &ret {
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {}
                _ => break,
            }

            match self.poll(PollFlags::OUT, deadline) {
                Ok(0) => {
                    display.cancel_read();
                    return Ok(0);
                }
                Err(e) => {
                    display.cancel_read();
                    return Err(e);
                }
                Ok(_) => {}
            }
        }

        // Don't stop if flushing hits an EPIPE; continue so we can read any
        // protocol error that may have triggered it.
        if let Err(e) = &ret
            && errno_of(e) != Errno::PIPE.raw_os_error()
        {
            display.cancel_read();
            return Err(errno_error(errno_of(e)));
        }

        loop {
            match self.poll(PollFlags::IN, deadline) {
                Ok(0) => {
                    display.cancel_read();
                    return Ok(0);
                }
                Err(e) => {
                    display.cancel_read();
                    return Err(e);
                }
                Ok(_) => {}
            }

            display.read_events()?;

            let ret = self.dispatch_queue_pending(queue)?;
            if ret != 0 {
                return Ok(ret);
            }

            // We managed to read data from the display but there is no
            // complete event to dispatch yet. Try reading again.
            if self.prepare_read_queue(queue).is_err() {
                return self.dispatch_queue_pending(queue);
            }
        }
    }

    /// Port of `wl_display_dispatch_queue_pending`.
    fn dispatch_queue_pending(&self, queue: &QueueData) -> io::Result<usize> {
        self.dispatch_queue(queue)
    }
}

/// An event queue (`struct wl_event_queue *`). Events of a proxy go to its
/// queue when they are read; dispatching a queue calls their dispatchers.
#[derive(Clone)]
pub struct EventQueue(Rc<QueueData>);

impl EventQueue {
    fn display(&self) -> io::Result<Rc<DisplayData>> {
        self.0
            .display
            .upgrade()
            .ok_or_else(|| errno_error(Errno::PIPE.raw_os_error()))
    }

    /// `wl_event_queue_get_name`.
    pub fn name(&self) -> Option<String> {
        self.0.name.clone()
    }

    /// Number of events waiting on this queue.
    pub fn len(&self) -> usize {
        self.0.event_list.borrow().len()
    }

    /// Whether no event waits on this queue.
    pub fn is_empty(&self) -> bool {
        self.0.event_list.borrow().is_empty()
    }

    /// `wl_display_dispatch_queue_pending`: dispatches the display's own
    /// events, then this queue's, without reading. Returns the count.
    pub fn dispatch_pending(&self) -> io::Result<usize> {
        self.display()?.dispatch_queue_pending(&self.0)
    }

    /// `wl_display_dispatch_queue_pending_single`: as
    /// [`EventQueue::dispatch_pending`], but at most one event of this queue.
    pub fn dispatch_pending_single(&self) -> io::Result<usize> {
        self.display()?.dispatch_queue_single(&self.0)
    }

    /// `wl_display_dispatch_queue`: flushes, then blocks until events for
    /// this queue are read and dispatches them.
    pub fn dispatch(&self) -> io::Result<usize> {
        let ret = self.dispatch_timeout(None);
        debug_assert!(
            !matches!(ret, Ok(0)),
            "wl_display_dispatch_queue returned 0"
        );
        ret
    }

    /// `wl_display_dispatch_queue_timeout`: `Ok(0)` when `timeout` passed
    /// without an event.
    pub fn dispatch_timeout(&self, timeout: Option<Duration>) -> io::Result<usize> {
        self.display()?.dispatch_queue_timeout(&self.0, timeout)
    }

    /// `wl_display_roundtrip_queue`.
    pub fn roundtrip(&self) -> io::Result<usize> {
        self.display()?.roundtrip_queue(self)
    }

    /// `wl_display_prepare_read_queue`: `WouldBlock` while this queue holds
    /// events.
    pub fn prepare_read(&self) -> io::Result<()> {
        self.display()?.prepare_read_queue(&self.0)
    }

    /// The connection this queue belongs to.
    pub fn connection(&self) -> Option<Connection> {
        self.0.display.upgrade().map(Connection)
    }
}

impl PartialEq for EventQueue {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for EventQueue {}

impl fmt::Debug for EventQueue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("EventQueue")
            .field("name", &self.0.name)
            .field("len", &self.len())
            .finish()
    }
}

/// A client-side object (`struct wl_proxy *`).
///
/// A handle: clones are the same proxy; equality and hashing are by
/// identity. A proxy wrapper ([`Proxy::create_wrapper`]) is a different
/// handle for the same object id.
#[derive(Clone)]
pub struct Proxy(Rc<ProxyData>);

impl Proxy {
    /// `wl_proxy_get_id`.
    pub fn id(&self) -> u32 {
        self.0.id()
    }

    /// `wl_proxy_get_version` (0 for the display).
    pub fn version(&self) -> u32 {
        self.0.version
    }

    /// `wl_proxy_get_interface`.
    pub fn interface(&self) -> &'static Interface {
        self.0.interface()
    }

    /// `wl_proxy_get_class`: the interface name.
    pub fn class(&self) -> &'static str {
        self.0.interface().name
    }

    /// `wl_proxy_get_display`.
    pub fn connection(&self) -> Option<Connection> {
        self.0.display.upgrade().map(Connection)
    }

    /// Whether this handle is a proxy wrapper.
    pub fn is_wrapper(&self) -> bool {
        self.0.flags.get() & WL_PROXY_FLAG_WRAPPER != 0
    }

    /// Whether [`Proxy::destroy`] (or a destructor request) ran.
    pub fn is_destroyed(&self) -> bool {
        self.0.flags.get() & WL_PROXY_FLAG_DESTROYED != 0
    }

    /// `wl_proxy_marshal_flags` without `WL_MARSHAL_FLAG_DESTROY`: sends
    /// request `opcode`. With `new_interface`, a new proxy with that
    /// interface and `version` is created on this proxy's queue for every
    /// `new_id` argument (whose `RawArgument::NewId` placeholder gets its id)
    /// and the last one is returned.
    pub fn marshal(
        &self,
        opcode: u16,
        args: Vec<RawArgument>,
        new_interface: Option<&'static Interface>,
        version: u32,
    ) -> Option<Proxy> {
        wl_proxy_marshal_array_flags(&self.0, u32::from(opcode), new_interface, version, 0, args)
            .map(Proxy)
    }

    /// `wl_proxy_marshal_flags` with `WL_MARSHAL_FLAG_DESTROY`: sends a
    /// destructor request, then destroys the proxy.
    pub fn marshal_destroy(&self, opcode: u16, args: Vec<RawArgument>) {
        if self.is_wrapper() {
            // PORT: upstream aborts (a wrapper cannot be destroyed by a request).
            wl_log(&format!(
                "destructor request on the wrapper {}#{} ignored\n",
                self.class(),
                self.id()
            ));
            return;
        }
        wl_proxy_marshal_array_flags(
            &self.0,
            u32::from(opcode),
            None,
            0,
            WL_MARSHAL_FLAG_DESTROY,
            args,
        );
    }

    /// `wl_proxy_add_dispatcher`: `f(opcode, args)` is called for every
    /// event of this proxy dispatched from its queue. Replaces an earlier
    /// dispatcher. Ignored (with a log message) on wrappers and on the
    /// display, whose events libwayland handles itself.
    pub fn set_dispatcher(&self, f: impl Fn(u16, Args) + 'static) {
        if self.is_wrapper() {
            wl_log(&format!(
                "proxy {}#{} is a wrapper and gets no events\n",
                self.class(),
                self.id()
            ));
            return;
        }

        if matches!(*self.0.listener.borrow(), Listener::Display) {
            wl_log(&format!(
                "proxy {}#{} already has listener\n",
                self.class(),
                self.id()
            ));
            return;
        }

        let old = std::mem::replace(
            &mut *self.0.listener.borrow_mut(),
            Listener::Dispatcher(Rc::new(f)),
        );
        drop(old);
    }

    /// `wl_proxy_destroy` (for a wrapper: `wl_proxy_wrapper_destroy`).
    /// Events that are queued or arrive later are discarded and their fds
    /// closed; the id is reused only after the server's `delete_id`.
    /// Ignored on the display proxy and on a destroyed proxy.
    pub fn destroy(&self) {
        let data = &self.0;
        if data.flags.get() & WL_PROXY_FLAG_DESTROYED != 0 {
            // PORT: upstream frees the proxy; a second destroy is a use after free.
            return;
        }
        if data.flags.get() & WL_PROXY_FLAG_WRAPPER != 0 {
            self.wrapper_destroy();
            return;
        }
        let Some(display) = data.display.upgrade() else {
            data.flags.set(data.flags.get() | WL_PROXY_FLAG_DESTROYED);
            return;
        };
        if Rc::ptr_eq(data, &display.proxy) {
            // PORT: libwayland's display proxy is freed only by wl_display_disconnect.
            return;
        }

        wl_proxy_destroy_caller_locks(&display, data);
    }

    /// Port of `wl_proxy_wrapper_destroy`.
    fn wrapper_destroy(&self) {
        let wrapper = &self.0;
        if wrapper.flags.get() & WL_PROXY_FLAG_WRAPPER == 0 {
            wl_abort("Tried to destroy non-wrapper proxy with wl_proxy_wrapper_destroy\n");
        }

        // PORT: the wrapper is not freed while handles exist; it is marked inert.
        wrapper
            .flags
            .set(wrapper.flags.get() | WL_PROXY_FLAG_DESTROYED);
        let queue = wrapper.queue.borrow_mut().take();
        drop(queue);
    }

    /// `wl_proxy_set_tag`.
    pub fn set_tag(&self, tag: Option<&'static str>) {
        self.0.tag.set(tag);
    }

    /// `wl_proxy_get_tag`.
    pub fn tag(&self) -> Option<&'static str> {
        self.0.tag.get()
    }

    /// `wl_proxy_set_queue`; `None` moves it back to the default queue.
    pub fn set_queue(&self, queue: Option<&EventQueue>) {
        let Some(display) = self.0.display.upgrade() else {
            return;
        };
        let queue = match queue {
            Some(q) => {
                if !q.0.display.ptr_eq(&self.0.display) {
                    wl_abort("Proxy and queue point to different wl_displays");
                }
                q.0.clone()
            }
            None => display.default_queue.clone(),
        };

        let old = self.0.queue.borrow_mut().replace(queue);
        drop(old);
    }

    /// `wl_proxy_get_queue`. A destroyed proxy has no queue upstream; here
    /// it reports the default queue of its connection.
    pub fn queue(&self) -> EventQueue {
        if let Some(q) = self.0.queue.borrow().clone() {
            return EventQueue(q);
        }
        match self.0.display.upgrade() {
            Some(display) => EventQueue(display.default_queue.clone()),
            None => EventQueue(Rc::new(wl_event_queue_init(Weak::new(), None))),
        }
    }

    /// `wl_proxy_create_wrapper`: a handle for the same object whose
    /// requests create new proxies on the wrapper's queue, so that a
    /// different queue can be set without racing with event dispatch.
    pub fn create_wrapper(&self) -> Proxy {
        let wrapped_proxy = &self.0;
        Proxy(Rc::new(ProxyData {
            interface: Cell::new(wrapped_proxy.interface()),
            id: Cell::new(wrapped_proxy.id()),
            version: wrapped_proxy.version,
            display: wrapped_proxy.display.clone(),
            queue: RefCell::new(wrapped_proxy.queue.borrow().clone()),
            flags: Cell::new(WL_PROXY_FLAG_WRAPPER),
            listener: RefCell::new(Listener::None),
            tag: Cell::new(None),
        }))
    }

    /// Sets the interface of a proxy that was created with a more generic
    /// one (generated wrappers do this for `wl_registry.bind` results).
    pub(crate) fn set_interface(&self, interface: &'static Interface) {
        if !self.is_wrapper() {
            self.0.interface.set(interface);
        }
    }
}

impl PartialEq for Proxy {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for Proxy {}

impl Hash for Proxy {
    fn hash<H: Hasher>(&self, state: &mut H) {
        Rc::as_ptr(&self.0).hash(state)
    }
}

impl fmt::Debug for Proxy {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}#{}", self.class(), self.id())
    }
}

/// A decoded event argument.
pub enum Argument {
    /// `int`.
    Int(i32),
    /// `uint`.
    Uint(u32),
    /// `fixed`.
    Fixed(Fixed),
    /// `string`; `None` for a null string.
    Str(Option<String>),
    /// `object`; `None` for null and for a proxy destroyed client side.
    Object(Option<Proxy>),
    /// `new_id`: the proxy created for the server's new object.
    NewId(Option<Proxy>),
    /// `array`.
    Array(Vec<u8>),
    /// `fd`, owned by the receiver.
    Fd(OwnedFd),
}

/// The arguments of one event, taken in order by generated dispatch code.
/// Each accessor panics on a kind mismatch: the runtime decoded the message
/// by its signature, so a mismatch is a bug in generated code.
pub struct Args(VecDeque<Argument>);

macro_rules! accessor {
    ($(#[$doc:meta])* $name:ident, $variant:ident, $ty:ty) => {
        $(#[$doc])*
        #[track_caller]
        pub fn $name(&mut self) -> $ty {
            match self.0.pop_front() {
                Some(Argument::$variant(v)) => v,
                _ => panic!(concat!("event argument kind mismatch: expected ", stringify!($variant))),
            }
        }
    };
}

impl Args {
    /// Wraps decoded arguments.
    pub fn new(args: Vec<Argument>) -> Args {
        Args(args.into())
    }

    /// Arguments not yet taken.
    pub fn remaining(&self) -> usize {
        self.0.len()
    }

    accessor!(/// Takes an `int`.
        int, Int, i32);
    accessor!(/// Takes a `uint`.
        uint, Uint, u32);
    accessor!(/// Takes a `fixed`.
        fixed, Fixed, Fixed);
    accessor!(/// Takes a `string`.
        string, Str, Option<String>);
    accessor!(/// Takes an `object`.
        object, Object, Option<Proxy>);
    accessor!(/// Takes a `new_id`.
        new_id, NewId, Option<Proxy>);
    accessor!(/// Takes an `array`.
        array, Array, Vec<u8>);
    accessor!(/// Takes an `fd`.
        fd, Fd, OwnedFd);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn wayland_socket_parsing_follows_strtol() {
        assert_eq!(parse_wayland_socket(b"5"), Some(5));
        assert_eq!(parse_wayland_socket(b"  12"), Some(12));
        assert_eq!(parse_wayland_socket(b"+3"), Some(3));
        assert_eq!(parse_wayland_socket(b"-1"), Some(-1));
        assert_eq!(parse_wayland_socket(b""), None);
        assert_eq!(parse_wayland_socket(b"5x"), None);
        assert_eq!(parse_wayland_socket(b"x"), None);
        assert_eq!(parse_wayland_socket(b"99999999999"), None);
    }

    #[test]
    fn display_is_object_one_with_version_zero() {
        let (a, _b) = std::os::unix::net::UnixStream::pair().unwrap();
        let conn = Connection::connect_to_fd(a.into()).unwrap();
        let display = conn.display();
        assert_eq!(display.id(), 1);
        assert_eq!(display.version(), 0);
        assert_eq!(display.class(), "wl_display");
        assert!(conn.knows_id(1));
        assert!(!conn.knows_id(2));
        display.destroy();
        assert!(!display.is_destroyed(), "destroying the display is ignored");
        assert_eq!(
            conn.default_queue().name().as_deref(),
            Some("Default Queue")
        );
        assert_eq!(conn.create_queue(Some("q")).name().as_deref(), Some("q"));
        assert_eq!(conn.create_queue(None).name(), None);
    }
}
