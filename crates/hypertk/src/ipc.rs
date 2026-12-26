//! HyperTK, no upstream counterpart: IPC commands (the counterpart of
//! Quickshell's `IpcHandler` and `qs ipc call`). Group C (tk-windows).
//!
//! # Server
//!
//! [`IpcServer::bind`] listens on a Unix stream socket at
//! [`socket_path`]`(name)` = `$XDG_RUNTIME_DIR/hypertk-ipc/<name>.sock`
//! (the directory is created with mode 0700; `name` is the app id, `[A-Za-z0-9._-]+`).
//! If the path exists and a connection to it succeeds, another instance
//! runs: `io::ErrorKind::AddrInUse`; if it exists but nobody answers, it is
//! a stale socket and is replaced. The socket is removed when the server
//! drops. Connections are accepted and served on the event loop
//! (non-blocking, never blocking the main thread); handlers run on the main
//! thread inside a batch.
//!
//! Programs register targets with functions ([`IpcHandler`]); a handler
//! gets its arguments converted to the declared types and returns a value
//! of the declared return type (`IpcValue::Void` for none).
//!
//! # Wire format (version 1)
//!
//! One request per connection: the client writes one JSON object and a
//! `\n` (at most 1 MiB), the server answers with one JSON object and a
//! `\n`, then closes.
//!
//! - `{"call":{"target":"shell","function":"drawer","args":["a","1"]}}` →
//!   `{"ok":R}` with R `null` (void), a string, an integer, a number or a
//!   boolean; or `{"error":"<message>"}` (unknown target, unknown function,
//!   wrong number of arguments, an argument that does not parse).
//! - `{"show":null}` → `{"ok":[{"target":"shell","functions":[{"name":"drawer","params":[["panel","string"]],"returns":"void"}]}]}`
//!   (targets and functions in registration order; types `string`, `int`,
//!   `real`, `bool`, `void`).
//!
//! Arguments travel as strings and are parsed by the server: `int` as a
//! decimal `i64`, `real` as `f64` (Rust's `str::parse`), `bool` as
//! `true`/`false`/`1`/`0`, `string` as is.
//!
//! # Client
//!
//! [`call`] and [`show`] connect with blocking I/O and 5 s timeouts;
//! [`run_cli`] implements `<program> ipc call <target> <function> [args...]`
//! (also without the word `call`) and `<program> ipc show`: results are
//! printed to stdout (void: nothing; strings as is; others in Rust's
//! `Display` form), errors to stderr with exit code 1, usage errors with
//! exit code 2.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::fmt;
use std::io::{self, Read, Write};
use std::os::fd::AsFd;
use std::os::unix::fs::{DirBuilderExt, FileTypeExt, MetadataExt};
use std::os::unix::net::{UnixListener, UnixStream};
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::rc::{Rc, Weak};
use std::time::Duration;

use hypertk_core::{EventLoop, Interest, Readiness, Registration};
use serde_json::{Map, Value, json};

use crate::reactive::{Subscription, batch};

/// The version of the wire format.
pub const PROTOCOL_VERSION: u32 = 1;

/// The largest request a server reads.
pub const MAX_REQUEST: usize = 1 << 20;

/// An argument or return type.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum IpcType {
    /// `string`.
    String,
    /// `int` (`i64`).
    Int,
    /// `real` (`f64`).
    Real,
    /// `bool`.
    Bool,
    /// `void` (returns only).
    Void,
}

impl IpcType {
    /// The wire name (`string`, `int`, `real`, `bool`, `void`).
    pub fn name(self) -> &'static str {
        match self {
            IpcType::String => "string",
            IpcType::Int => "int",
            IpcType::Real => "real",
            IpcType::Bool => "bool",
            IpcType::Void => "void",
        }
    }
}

/// A value.
#[derive(Clone, PartialEq, Debug)]
pub enum IpcValue {
    /// No value.
    Void,
    /// A string.
    String(String),
    /// An integer.
    Int(i64),
    /// A number.
    Real(f64),
    /// A boolean.
    Bool(bool),
}

/// A function as `show` lists it.
#[derive(Clone, PartialEq, Debug)]
pub struct IpcFunctionInfo {
    /// The name.
    pub name: String,
    /// (parameter name, type).
    pub params: Vec<(String, IpcType)>,
    /// The return type.
    pub returns: IpcType,
}

/// A target as `show` lists it.
#[derive(Clone, PartialEq, Debug)]
pub struct IpcTargetInfo {
    /// The name.
    pub target: String,
    /// Its functions.
    pub functions: Vec<IpcFunctionInfo>,
}

impl fmt::Display for IpcValue {
    /// Strings as they are; numbers and booleans in Rust's `Display` form;
    /// `Void` as nothing.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            IpcValue::Void => Ok(()),
            IpcValue::String(s) => f.write_str(s),
            IpcValue::Int(i) => write!(f, "{i}"),
            IpcValue::Real(r) => write!(f, "{r}"),
            IpcValue::Bool(b) => write!(f, "{b}"),
        }
    }
}

impl IpcValue {
    /// The type of the value.
    fn ipc_type(&self) -> IpcType {
        match self {
            IpcValue::Void => IpcType::Void,
            IpcValue::String(_) => IpcType::String,
            IpcValue::Int(_) => IpcType::Int,
            IpcValue::Real(_) => IpcType::Real,
            IpcValue::Bool(_) => IpcType::Bool,
        }
    }

    /// The JSON form (`None` for numbers JSON cannot carry).
    fn to_json(&self) -> Option<Value> {
        Some(match self {
            IpcValue::Void => Value::Null,
            IpcValue::String(s) => Value::String(s.clone()),
            IpcValue::Int(i) => Value::from(*i),
            IpcValue::Real(r) => Value::Number(serde_json::Number::from_f64(*r)?),
            IpcValue::Bool(b) => Value::Bool(*b),
        })
    }

    /// A result as the server sent it.
    fn from_json(value: &Value) -> Option<IpcValue> {
        Some(match value {
            Value::Null => IpcValue::Void,
            Value::String(s) => IpcValue::String(s.clone()),
            Value::Bool(b) => IpcValue::Bool(*b),
            Value::Number(n) => match n.as_i64() {
                Some(i) if !n.is_f64() => IpcValue::Int(i),
                _ => IpcValue::Real(n.as_f64()?),
            },
            _ => return None,
        })
    }
}

impl IpcType {
    /// The type of a wire name.
    fn from_name(name: &str) -> Option<IpcType> {
        Some(match name {
            "string" => IpcType::String,
            "int" => IpcType::Int,
            "real" => IpcType::Real,
            "bool" => IpcType::Bool,
            "void" => IpcType::Void,
            _ => return None,
        })
    }

    /// Parses an argument of this type (see the module documentation).
    fn parse(self, text: &str) -> Option<IpcValue> {
        match self {
            IpcType::String => Some(IpcValue::String(text.to_owned())),
            IpcType::Int => text.parse().ok().map(IpcValue::Int),
            IpcType::Real => text.parse().ok().map(IpcValue::Real),
            IpcType::Bool => match text {
                "true" | "1" => Some(IpcValue::Bool(true)),
                "false" | "0" => Some(IpcValue::Bool(false)),
                _ => None,
            },
            IpcType::Void => None,
        }
    }
}

/// Whether `name` is a valid program name (`[A-Za-z0-9._-]+`, not `.` or
/// `..`).
fn valid_name(name: &str) -> bool {
    !name.is_empty()
        && name != "."
        && name != ".."
        && name
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'_' | b'-'))
}

/// `$XDG_RUNTIME_DIR/hypertk-ipc/<name>.sock` (`None` without
/// `XDG_RUNTIME_DIR` or with an invalid name).
pub fn socket_path(name: &str) -> Option<PathBuf> {
    if !valid_name(name) {
        return None;
    }
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").filter(|d| !d.is_empty())?;
    let runtime = PathBuf::from(runtime);
    if !runtime.is_absolute() {
        return None;
    }
    Some(runtime.join("hypertk-ipc").join(format!("{name}.sock")))
}

type IpcFn = Rc<dyn Fn(&[IpcValue]) -> IpcValue>;

struct FunctionEntry {
    name: String,
    params: Vec<(String, IpcType)>,
    returns: IpcType,
    handler: IpcFn,
}

struct TargetEntry {
    id: u64,
    name: String,
    functions: Vec<FunctionEntry>,
}

/// One client connection.
struct Connection {
    stream: UnixStream,
    input: Vec<u8>,
    output: Vec<u8>,
    written: usize,
    responding: bool,
    registration: Option<Registration>,
}

struct ServerInner {
    path: PathBuf,
    /// The socket file's device and inode (removed on drop only if it is
    /// still ours).
    identity: (u64, u64),
    listener: UnixListener,
    event_loop: EventLoop,
    registration: RefCell<Option<Registration>>,
    targets: RefCell<Vec<TargetEntry>>,
    next_id: Cell<u64>,
    connections: RefCell<HashMap<u64, Connection>>,
}

impl Drop for ServerInner {
    fn drop(&mut self) {
        self.registration.borrow_mut().take();
        self.connections.borrow_mut().clear();
        let ours = std::fs::symlink_metadata(&self.path)
            .is_ok_and(|m| (m.dev(), m.ino()) == self.identity);
        if ours && let Err(e) = std::fs::remove_file(&self.path) {
            log::debug!("IPC socket {}: {e}", self.path.display());
        }
    }
}

/// The IPC server of a program. Cheap to clone; the socket lives while a
/// handle exists.
#[derive(Clone)]
pub struct IpcServer {
    inner: Rc<ServerInner>,
}

impl fmt::Debug for IpcServer {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("IpcServer").field(&self.inner.path).finish()
    }
}

impl IpcServer {
    /// Binds the socket of `name` on the current event loop (see the module
    /// documentation).
    pub fn bind(name: &str) -> io::Result<IpcServer> {
        let path = socket_path(name).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("no IPC socket path for {name:?} (XDG_RUNTIME_DIR or the name)"),
            )
        })?;
        if let Some(dir) = path.parent() {
            std::fs::DirBuilder::new()
                .recursive(true)
                .mode(0o700)
                .create(dir)?;
        }
        IpcServer::bind_at(&path)
    }

    /// Binds an explicit socket path (tests; the same stale-socket rules).
    pub fn bind_at(path: &Path) -> io::Result<IpcServer> {
        let event_loop =
            EventLoop::current().ok_or_else(|| io::Error::other("no event loop on this thread"))?;
        if let Ok(metadata) = std::fs::symlink_metadata(path) {
            if !metadata.file_type().is_socket() {
                return Err(io::Error::new(
                    io::ErrorKind::AlreadyExists,
                    format!("{} exists and is not a socket", path.display()),
                ));
            }
            match UnixStream::connect(path) {
                Ok(_) => {
                    return Err(io::Error::new(
                        io::ErrorKind::AddrInUse,
                        format!("another instance serves {}", path.display()),
                    ));
                }
                Err(_) => {
                    log::info!("replacing the stale IPC socket {}", path.display());
                    std::fs::remove_file(path)?;
                }
            }
        }
        let listener = UnixListener::bind(path)?;
        listener.set_nonblocking(true)?;
        let metadata = std::fs::symlink_metadata(path)?;
        let inner = Rc::new(ServerInner {
            path: path.to_owned(),
            identity: (metadata.dev(), metadata.ino()),
            listener,
            event_loop: event_loop.clone(),
            registration: RefCell::new(None),
            targets: RefCell::new(Vec::new()),
            next_id: Cell::new(0),
            connections: RefCell::new(HashMap::new()),
        });
        let weak = Rc::downgrade(&inner);
        let registration =
            event_loop.add_fd(inner.listener.as_fd(), Interest::READABLE, move |_| {
                if let Some(inner) = weak.upgrade() {
                    ServerInner::accept(&inner);
                }
            })?;
        *inner.registration.borrow_mut() = Some(registration);
        log::debug!("IPC on {}", path.display());
        Ok(IpcServer { inner })
    }

    /// The socket's path.
    pub fn path(&self) -> PathBuf {
        self.inner.path.clone()
    }

    /// The registered targets.
    pub fn targets(&self) -> Vec<IpcTargetInfo> {
        self.inner.target_infos()
    }
}

impl ServerInner {
    fn next_id(&self) -> u64 {
        let id = self.next_id.get() + 1;
        self.next_id.set(id);
        id
    }

    fn target_infos(&self) -> Vec<IpcTargetInfo> {
        self.targets
            .borrow()
            .iter()
            .map(|t| IpcTargetInfo {
                target: t.name.clone(),
                functions: t
                    .functions
                    .iter()
                    .map(|f| IpcFunctionInfo {
                        name: f.name.clone(),
                        params: f.params.clone(),
                        returns: f.returns,
                    })
                    .collect(),
            })
            .collect()
    }

    /// Accepts every pending connection.
    fn accept(this: &Rc<ServerInner>) {
        loop {
            let stream = match this.listener.accept() {
                Ok((stream, _)) => stream,
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => return,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => {
                    log::warn!("IPC accept: {e}");
                    return;
                }
            };
            if let Err(e) = stream.set_nonblocking(true) {
                log::warn!("IPC connection: {e}");
                continue;
            }
            let id = this.next_id();
            let weak = Rc::downgrade(this);
            let registration =
                this.event_loop
                    .add_fd(stream.as_fd(), Interest::READABLE, move |readiness| {
                        if let Some(inner) = weak.upgrade() {
                            ServerInner::connection_event(&inner, id, readiness);
                        }
                    });
            let registration = match registration {
                Ok(registration) => registration,
                Err(e) => {
                    log::warn!("IPC connection: {e}");
                    continue;
                }
            };
            this.connections.borrow_mut().insert(
                id,
                Connection {
                    stream,
                    input: Vec::new(),
                    output: Vec::new(),
                    written: 0,
                    responding: false,
                    registration: Some(registration),
                },
            );
        }
    }

    /// Reads a request or writes the rest of a response.
    fn connection_event(this: &Rc<ServerInner>, id: u64, _readiness: Readiness) {
        enum Next {
            Wait,
            Close,
            Request(Vec<u8>),
            Reject(String),
        }
        let next = {
            let mut connections = this.connections.borrow_mut();
            let Some(connection) = connections.get_mut(&id) else {
                return;
            };
            if connection.responding {
                Next::Wait
            } else {
                let mut next = Next::Wait;
                let mut buffer = [0u8; 4096];
                loop {
                    match connection.stream.read(&mut buffer) {
                        Ok(0) => {
                            next = if connection.input.iter().all(u8::is_ascii_whitespace) {
                                Next::Close
                            } else {
                                Next::Request(std::mem::take(&mut connection.input))
                            };
                            break;
                        }
                        Ok(n) => {
                            connection.input.extend_from_slice(&buffer[..n]);
                            if let Some(end) = connection.input.iter().position(|b| *b == b'\n') {
                                connection.input.truncate(end);
                                next = Next::Request(std::mem::take(&mut connection.input));
                                break;
                            }
                            if connection.input.len() > MAX_REQUEST {
                                next = Next::Reject(format!(
                                    "request larger than {MAX_REQUEST} bytes"
                                ));
                                break;
                            }
                        }
                        Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(e) => {
                            log::debug!("IPC read: {e}");
                            next = Next::Close;
                            break;
                        }
                    }
                }
                next
            }
        };
        let response = match next {
            Next::Close => {
                this.connections.borrow_mut().remove(&id);
                return;
            }
            Next::Wait => None,
            Next::Request(request) => Some(this.handle_request(&request)),
            Next::Reject(message) => Some(json!({ "error": message })),
        };
        if let Some(response) = response {
            let mut connections = this.connections.borrow_mut();
            let Some(connection) = connections.get_mut(&id) else {
                return;
            };
            let mut text = response.to_string();
            text.push('\n');
            connection.output = text.into_bytes();
            connection.written = 0;
            connection.responding = true;
        }
        Self::write_response(this, id);
    }

    /// Writes as much of a response as the socket takes; closes when done.
    fn write_response(this: &Rc<ServerInner>, id: u64) {
        let finished = {
            let mut connections = this.connections.borrow_mut();
            let Some(connection) = connections.get_mut(&id) else {
                return;
            };
            if !connection.responding {
                return;
            }
            let mut finished = false;
            loop {
                if connection.written >= connection.output.len() {
                    finished = true;
                    break;
                }
                match connection
                    .stream
                    .write(&connection.output[connection.written..])
                {
                    Ok(0) => {
                        finished = true;
                        break;
                    }
                    Ok(n) => connection.written += n,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => {
                        log::debug!("IPC write: {e}");
                        finished = true;
                        break;
                    }
                }
            }
            if !finished
                && let Some(registration) = connection.registration.as_ref()
                && let Err(e) = this
                    .event_loop
                    .set_interest(registration, Interest::WRITABLE)
            {
                log::debug!("IPC: {e}");
                finished = true;
            }
            finished
        };
        if finished {
            let connection = this.connections.borrow_mut().remove(&id);
            if let Some(connection) = connection {
                let _ = connection.stream.shutdown(std::net::Shutdown::Both);
            }
        }
    }

    /// Answers one request.
    fn handle_request(&self, request: &[u8]) -> Value {
        let error = |message: String| json!({ "error": message });
        let value: Value = match serde_json::from_slice(request) {
            Ok(value) => value,
            Err(e) => return error(format!("invalid request: {e}")),
        };
        let Some(object) = value.as_object() else {
            return error("invalid request: not an object".into());
        };
        if object.contains_key("show") {
            let targets: Vec<Value> = self
                .target_infos()
                .iter()
                .map(|t| {
                    json!({
                        "target": t.target,
                        "functions": t.functions.iter().map(|f| json!({
                            "name": f.name,
                            "params": f.params.iter().map(|(n, ty)| json!([n, ty.name()])).collect::<Vec<_>>(),
                            "returns": f.returns.name(),
                        })).collect::<Vec<_>>(),
                    })
                })
                .collect();
            return json!({ "ok": targets });
        }
        let Some(call) = object.get("call").and_then(Value::as_object) else {
            return error("invalid request: neither call nor show".into());
        };
        match self.call(call) {
            Ok(value) => match value.to_json() {
                Some(json) => json!({ "ok": json }),
                None => error("the result is not a finite number".into()),
            },
            Err(message) => error(message),
        }
    }

    /// Runs a call (see the module documentation for the errors).
    fn call(&self, call: &Map<String, Value>) -> Result<IpcValue, String> {
        let target = call
            .get("target")
            .and_then(Value::as_str)
            .ok_or("invalid request: no target")?;
        let function = call
            .get("function")
            .and_then(Value::as_str)
            .ok_or("invalid request: no function")?;
        let args: Vec<String> = match call.get("args") {
            None | Some(Value::Null) => Vec::new(),
            Some(Value::Array(args)) => args
                .iter()
                .map(|a| match a {
                    Value::String(s) => Ok(s.clone()),
                    Value::Number(n) => Ok(n.to_string()),
                    Value::Bool(b) => Ok(b.to_string()),
                    _ => Err("invalid request: arguments must be strings".to_owned()),
                })
                .collect::<Result<_, _>>()?,
            Some(_) => return Err("invalid request: args is not an array".into()),
        };
        let (params, returns, handler) = {
            let targets = self.targets.borrow();
            let entry = targets
                .iter()
                .find(|t| t.name == target)
                .ok_or_else(|| format!("no target {target}"))?;
            let f = entry
                .functions
                .iter()
                .find(|f| f.name == function)
                .ok_or_else(|| format!("target {target} has no function {function}"))?;
            (f.params.clone(), f.returns, f.handler.clone())
        };
        if args.len() != params.len() {
            return Err(format!(
                "{target}.{function} takes {} argument{}, got {}",
                params.len(),
                if params.len() == 1 { "" } else { "s" },
                args.len()
            ));
        }
        let values = params
            .iter()
            .zip(&args)
            .map(|((name, ty), text)| {
                ty.parse(text)
                    .ok_or_else(|| format!("argument {name}: expected {}, got {text:?}", ty.name()))
            })
            .collect::<Result<Vec<_>, _>>()?;
        let result = batch(|| handler(&values));
        match (returns, result) {
            (IpcType::Void, _) => Ok(IpcValue::Void),
            (IpcType::Real, IpcValue::Int(i)) => Ok(IpcValue::Real(i as f64)),
            (declared, value) if value.ipc_type() == declared => Ok(value),
            (declared, value) => Err(format!(
                "{target}.{function} returned {}, declared {}",
                value.ipc_type().name(),
                declared.name()
            )),
        }
    }
}

struct HandlerInner {
    server: Weak<ServerInner>,
    id: u64,
    target: String,
}

impl Drop for HandlerInner {
    fn drop(&mut self) {
        if let Some(server) = self.server.upgrade() {
            server.targets.borrow_mut().retain(|t| t.id != self.id);
        }
    }
}

/// The functions of one target (Quickshell `IpcHandler { target: ... }`).
/// Dropping it unregisters the target. A second handler of the same target
/// name replaces the first (logged).
pub struct IpcHandler {
    inner: Rc<HandlerInner>,
}

impl fmt::Debug for IpcHandler {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_tuple("IpcHandler")
            .field(&self.inner.target)
            .finish()
    }
}

impl IpcHandler {
    /// Registers `target` on `server`.
    pub fn new(server: &IpcServer, target: &str) -> IpcHandler {
        let id = server.inner.next_id();
        {
            let mut targets = server.inner.targets.borrow_mut();
            if targets.iter().any(|t| t.name == target) {
                log::warn!(
                    "IPC target {target} registered again: the new handler replaces the old"
                );
                targets.retain(|t| t.name != target);
            }
            targets.push(TargetEntry {
                id,
                name: target.to_owned(),
                functions: Vec::new(),
            });
        }
        IpcHandler {
            inner: Rc::new(HandlerInner {
                server: Rc::downgrade(&server.inner),
                id,
                target: target.to_owned(),
            }),
        }
    }

    /// Adds a function (replacing one of the same name).
    pub fn function(
        &self,
        name: &str,
        params: &[(&str, IpcType)],
        returns: IpcType,
        handler: impl Fn(&[IpcValue]) -> IpcValue + 'static,
    ) -> &IpcHandler {
        if params.iter().any(|(_, ty)| *ty == IpcType::Void) {
            log::warn!("IPC function {name}: void parameters never parse");
        }
        let Some(server) = self.inner.server.upgrade() else {
            return self;
        };
        let mut targets = server.targets.borrow_mut();
        let Some(entry) = targets.iter_mut().find(|t| t.id == self.inner.id) else {
            return self;
        };
        let function = FunctionEntry {
            name: name.to_owned(),
            params: params
                .iter()
                .map(|(n, ty)| ((*n).to_owned(), *ty))
                .collect(),
            returns,
            handler: Rc::new(handler),
        };
        match entry.functions.iter_mut().find(|f| f.name == name) {
            Some(existing) => *existing = function,
            None => entry.functions.push(function),
        }
        self
    }

    /// Ties the handler's lifetime to a subscription (for scopes).
    pub fn into_subscription(self) -> Subscription {
        Subscription::new(move || drop(self))
    }
}

/// The client timeout of every connect, read and write.
const CLIENT_TIMEOUT: Duration = Duration::from_secs(5);

/// Sends one request and reads the answer.
fn exchange(path: &Path, request: &Value) -> io::Result<Value> {
    let mut stream = UnixStream::connect(path)?;
    stream.set_read_timeout(Some(CLIENT_TIMEOUT))?;
    stream.set_write_timeout(Some(CLIENT_TIMEOUT))?;
    let mut text = request.to_string();
    text.push('\n');
    stream.write_all(text.as_bytes())?;
    let mut answer = Vec::new();
    (&mut stream)
        .take(MAX_REQUEST as u64 * 16)
        .read_to_end(&mut answer)?;
    let end = answer
        .iter()
        .position(|b| *b == b'\n')
        .unwrap_or(answer.len());
    serde_json::from_slice(&answer[..end])
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, format!("invalid answer: {e}")))
}

/// The server's answer: `ok`'s value or `error`'s message.
fn answer(value: &Value) -> io::Result<Result<&Value, String>> {
    if let Some(ok) = value.get("ok") {
        return Ok(Ok(ok));
    }
    if let Some(message) = value.get("error") {
        return Ok(Err(message
            .as_str()
            .map_or_else(|| message.to_string(), str::to_owned)));
    }
    Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "an answer without ok or error",
    ))
}

fn no_socket(name: &str) -> io::Error {
    io::Error::new(
        io::ErrorKind::NotFound,
        format!("no IPC socket path for {name:?} (XDG_RUNTIME_DIR or the name)"),
    )
}

/// Calls a function of the program `name`: `Ok(Ok(value))`, or
/// `Ok(Err(message))` for the server's errors; `Err` for I/O (no server,
/// timeout).
pub fn call(
    name: &str,
    target: &str,
    function: &str,
    args: &[String],
) -> io::Result<Result<IpcValue, String>> {
    let path = socket_path(name).ok_or_else(|| no_socket(name))?;
    call_at(&path, target, function, args)
}

/// Lists the targets of the program `name`.
pub fn show(name: &str) -> io::Result<Vec<IpcTargetInfo>> {
    let path = socket_path(name).ok_or_else(|| no_socket(name))?;
    show_at(&path)
}

/// The same as [`show`] against an explicit socket path.
pub(crate) fn show_at(path: &Path) -> io::Result<Vec<IpcTargetInfo>> {
    let value = exchange(path, &json!({ "show": null }))?;
    let targets = match answer(&value)? {
        Ok(targets) => targets,
        Err(message) => return Err(io::Error::other(message)),
    };
    let invalid = || io::Error::new(io::ErrorKind::InvalidData, "an invalid target list");
    targets
        .as_array()
        .ok_or_else(invalid)?
        .iter()
        .map(|t| {
            let target = t
                .get("target")
                .and_then(Value::as_str)
                .ok_or_else(invalid)?;
            let functions = t
                .get("functions")
                .and_then(Value::as_array)
                .ok_or_else(invalid)?
                .iter()
                .map(|f| {
                    let name = f.get("name").and_then(Value::as_str).ok_or_else(invalid)?;
                    let returns = f
                        .get("returns")
                        .and_then(Value::as_str)
                        .and_then(IpcType::from_name)
                        .ok_or_else(invalid)?;
                    let params = f
                        .get("params")
                        .and_then(Value::as_array)
                        .ok_or_else(invalid)?
                        .iter()
                        .map(|p| {
                            let name = p.get(0).and_then(Value::as_str);
                            let ty = p
                                .get(1)
                                .and_then(Value::as_str)
                                .and_then(IpcType::from_name);
                            match (name, ty) {
                                (Some(name), Some(ty)) => Ok((name.to_owned(), ty)),
                                _ => Err(invalid()),
                            }
                        })
                        .collect::<io::Result<Vec<_>>>()?;
                    Ok(IpcFunctionInfo {
                        name: name.to_owned(),
                        params,
                        returns,
                    })
                })
                .collect::<io::Result<Vec<_>>>()?;
            Ok(IpcTargetInfo {
                target: target.to_owned(),
                functions,
            })
        })
        .collect()
}

/// `<program> ipc ...`: `args` are the words after `ipc` (see the module
/// documentation).
pub fn run_cli(name: &str, args: &[String]) -> ExitCode {
    let code = run_cli_with(
        name,
        socket_path(name),
        args,
        &mut io::stdout().lock(),
        &mut io::stderr().lock(),
    );
    ExitCode::from(code)
}

/// [`run_cli`] against an explicit socket path and output streams; returns
/// the exit code.
pub(crate) fn run_cli_with(
    name: &str,
    socket: Option<PathBuf>,
    args: &[String],
    out: &mut dyn Write,
    err: &mut dyn Write,
) -> u8 {
    let usage = |err: &mut dyn Write| {
        let _ = writeln!(
            err,
            "usage: {name} ipc call <target> <function> [arguments...]\n       \
             {name} ipc <target> <function> [arguments...]\n       \
             {name} ipc show"
        );
        2
    };
    let words: Vec<&str> = args.iter().map(String::as_str).collect();
    enum Command<'a> {
        Show,
        Call(&'a str, &'a str, &'a [String]),
    }
    let command = match words.as_slice() {
        ["help" | "--help" | "-h"] => {
            let _ = usage(out);
            return 0;
        }
        ["show"] => Command::Show,
        ["show", ..] => return usage(err),
        ["call", target, function, ..] => Command::Call(target, function, &args[3..]),
        ["call", ..] => return usage(err),
        [target, function, ..] => Command::Call(target, function, &args[2..]),
        _ => return usage(err),
    };
    let Some(socket) = socket else {
        let _ = writeln!(err, "{name}: {}", no_socket(name));
        return 1;
    };
    match command {
        Command::Show => match show_at(&socket) {
            Ok(targets) => {
                for target in targets {
                    let _ = writeln!(out, "target {}", target.target);
                    for f in target.functions {
                        let params: Vec<String> = f
                            .params
                            .iter()
                            .map(|(n, ty)| format!("{n}: {}", ty.name()))
                            .collect();
                        let _ = writeln!(
                            out,
                            "  function {}({}): {}",
                            f.name,
                            params.join(", "),
                            f.returns.name()
                        );
                    }
                }
                0
            }
            Err(e) => {
                let _ = writeln!(err, "{name}: {e}");
                1
            }
        },
        Command::Call(target, function, call_args) => {
            match call_at(&socket, target, function, call_args) {
                Ok(Ok(IpcValue::Void)) => 0,
                Ok(Ok(value)) => {
                    let _ = writeln!(out, "{value}");
                    0
                }
                Ok(Err(message)) => {
                    let _ = writeln!(err, "{name}: {message}");
                    1
                }
                Err(e) => {
                    let _ = writeln!(err, "{name}: {e}");
                    1
                }
            }
        }
    }
}

/// The same as [`call`] against an explicit socket path (tests).
pub fn call_at(
    path: &Path,
    target: &str,
    function: &str,
    args: &[String],
) -> io::Result<Result<IpcValue, String>> {
    let request = json!({
        "call": { "target": target, "function": function, "args": args }
    });
    let value = exchange(path, &request)?;
    Ok(match answer(&value)? {
        Ok(result) => Ok(IpcValue::from_json(result)
            .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidData, "an invalid result"))?),
        Err(message) => Err(message),
    })
}
