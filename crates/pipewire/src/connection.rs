// Ported from PipeWire 1.6.12 (MIT):
//   src/modules/module-protocol-native/connection.c
//   src/modules/module-protocol-native/local-socket.c
//   src/modules/module-protocol-native/protocol-footer.c
// See LICENSES/MIT-pipewire.txt.
//
// PORT: the environment is read through ConnectOptions (tests pass values
// PORT: instead of setting variables); reading and writing are driven by
// PORT: the caller's readiness callback.
// PORT: only protocol version 3 (16-byte headers) is spoken; the version 0
// PORT: fallback of prepare_packet is left out.
// PORT: the remote.intention "manager" retry and the remote.name property
// PORT: of get_remote/try_connect_name are left out (a client of the shell
// PORT: has neither).
// PORT: the input buffer grows as needed instead of MAX_BUFFER_SIZE steps;
// PORT: one receive call reads at most 64 times before it returns.
// PORT: the JSON array of remote names is read by a small parser of SPA's
// PORT: relaxed JSON strings (quoted with escapes, or bare words).
//
// Owner: pipewire-protocol.

//! The socket and the framing of the native protocol.
//!
//! **Finding the socket** (`local-socket.c`): the remote name is
//! `PIPEWIRE_REMOTE`, else `pipewire-0` (`PW_DEFAULT_REMOTE`). A name that
//! starts with `/` is a path; one that starts with `@` is an abstract
//! socket (the `@` becomes a NUL); any other name is tried first in the
//! runtime directory (`PIPEWIRE_RUNTIME_DIR`, else `XDG_RUNTIME_DIR`, else
//! `USERPROFILE`) and then in `/run/pipewire`. A remote name that is a JSON
//! array (`["a", "b"]`) is tried name by name. Sockets are `AF_UNIX`,
//! `SOCK_STREAM | SOCK_CLOEXEC | SOCK_NONBLOCK`; `ENOENT` counts as "no
//! daemon" (`EHOSTDOWN` upstream) and the next candidate is tried.
//!
//! **Framing** (`connection.c`, protocol version 3): every message is a
//! 16-byte header of four native-endian `u32` (`id`; `opcode << 24 | size`
//! with `size` the body's length, at most 0xffffff; `seq`; `n_fds`)
//! followed by the body (a `Struct` POD with the arguments, then for version
//! 3 an optional footer POD). File descriptors travel as `SCM_RIGHTS`
//! ancillary data with the bytes of the message they belong to, at most 28
//! per `sendmsg` (`MAX_FDS_MSG`), 1024 in flight (`MAX_FDS`); `Fd` PODs are
//! indexes into the message's fds. The client numbers its messages with a
//! `seq` that starts at 0 and grows by one per message sent.
//!
//! **Footers** (`protocol-footer.c`): a `Struct` of (`Id` opcode, `Struct`
//! args) pairs after the body; the daemon sends
//! `FOOTER_CORE_OPCODE_GENERATION` (0) with the registry generation
//! (`Long`), and the client sends `FOOTER_CLIENT_OPCODE_GENERATION` (0)
//! with the last generation it received in every message after it changed,
//! so the daemon can refuse to bind an id that was reused meanwhile.
//!
//! **Broken input.** [`Connection::receive`] fails with `InvalidData` when a
//! header announces more fds than have arrived or more than `MAX_FDS`, or
//! when the kernel truncated the ancillary data; the received fds are
//! closed then. The caller closes the connection.

use std::collections::VecDeque;
use std::ffi::OsString;
use std::io;
use std::io::{IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::PathBuf;

use rustix::net::{
    AddressFamily, RecvAncillaryBuffer, RecvAncillaryMessage, RecvFlags, ReturnFlags,
    SendAncillaryBuffer, SendAncillaryMessage, SendFlags, SocketAddrUnix, SocketFlags, SocketType,
};

use crate::error::Error;
use crate::properties::Properties;

/// `HDR_SIZE`.
pub const HEADER_SIZE: usize = 16;
/// `MAX_FDS_MSG`: fds per `sendmsg`.
pub const MAX_FDS_PER_MESSAGE: usize = 28;
/// `MAX_FDS`: fds in flight.
pub const MAX_FDS: usize = 1024;
/// `PW_DEFAULT_REMOTE`.
pub const DEFAULT_REMOTE: &str = "pipewire-0";
/// `DEFAULT_SYSTEM_RUNTIME_DIR`.
pub const SYSTEM_RUNTIME_DIR: &str = "/run/pipewire";

/// The largest body a header can carry (`size` is 24 bits).
const MAX_BODY_SIZE: usize = 0x00ff_ffff;
/// Bytes read per `recvmsg` (`MAX_BUFFER_SIZE`).
const READ_CHUNK: usize = 32 * 1024;
/// `recvmsg` calls per [`Connection::receive`].
const MAX_READS: usize = 64;

/// Where and how to connect.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ConnectOptions {
    /// `PIPEWIRE_REMOTE`'s value (a name, a path, `@abstract`, or a JSON
    /// array of them); `None`: `pipewire-0`.
    pub remote: Option<String>,
    /// `PIPEWIRE_RUNTIME_DIR`.
    pub pipewire_runtime_dir: Option<PathBuf>,
    /// `XDG_RUNTIME_DIR`.
    pub xdg_runtime_dir: Option<PathBuf>,
    /// `USERPROFILE`.
    pub user_profile: Option<PathBuf>,
    /// The client's properties, sent with `client.update_properties` after
    /// `hello` (`application.name` and the like; the process id and binary
    /// are added by [`Core::connect`](crate::Core::connect) when missing:
    /// `application.process.id`, `application.process.binary`).
    pub properties: Properties,
}

impl ConnectOptions {
    /// The four variables read from the process environment
    /// (`std::env::var_os`; empty values count as unset for
    /// `PIPEWIRE_REMOTE`, as `get_remote` does), no properties.
    pub fn from_env() -> ConnectOptions {
        ConnectOptions::from_lookup(|name| std::env::var_os(name))
    }

    /// The same from any lookup (tests).
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<OsString>) -> ConnectOptions {
        let remote = lookup("PIPEWIRE_REMOTE")
            .filter(|value| !value.is_empty())
            .map(|value| value.to_string_lossy().into_owned());
        ConnectOptions {
            remote,
            pipewire_runtime_dir: lookup("PIPEWIRE_RUNTIME_DIR").map(PathBuf::from),
            xdg_runtime_dir: lookup("XDG_RUNTIME_DIR").map(PathBuf::from),
            user_profile: lookup("USERPROFILE").map(PathBuf::from),
            properties: Properties::new(),
        }
    }

    /// `get_runtime_dir`.
    fn runtime_dir(&self) -> Option<&PathBuf> {
        self.pipewire_runtime_dir
            .as_ref()
            .or(self.xdg_runtime_dir.as_ref())
            .or(self.user_profile.as_ref())
    }
}

/// A socket address to try.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SocketAddress {
    /// A path.
    Path(PathBuf),
    /// An abstract socket name (without the leading NUL).
    Abstract(Vec<u8>),
}

/// The addresses to try, in order (the module docs' rule).
pub fn socket_candidates(options: &ConnectOptions) -> Vec<SocketAddress> {
    let remote = options
        .remote
        .as_deref()
        .filter(|name| !name.is_empty())
        .unwrap_or(DEFAULT_REMOTE);
    let names = json_array_strings(remote).unwrap_or_else(|| vec![remote.to_string()]);
    let mut candidates = Vec::new();
    for name in names {
        // try_connect_name
        if let Some(abstract_name) = name.strip_prefix('@') {
            candidates.push(SocketAddress::Abstract(abstract_name.as_bytes().to_vec()));
        } else if name.starts_with('/') {
            candidates.push(SocketAddress::Path(PathBuf::from(name)));
        } else {
            if let Some(dir) = options.runtime_dir() {
                // snprintf("%s/%s", runtime_dir, name)
                let mut path = dir.clone().into_os_string();
                path.push("/");
                path.push(&name);
                candidates.push(SocketAddress::Path(PathBuf::from(path)));
            }
            candidates.push(SocketAddress::Path(PathBuf::from(format!(
                "{SYSTEM_RUNTIME_DIR}/{name}"
            ))));
        }
    }
    candidates
}

/// The strings of a SPA JSON array (`spa_json_begin_array` +
/// `spa_json_get_string`), or `None` when `text` is not an array.
fn json_array_strings(text: &str) -> Option<Vec<String>> {
    let inner = text.trim_start().strip_prefix('[')?;
    let mut names = Vec::new();
    let mut chars = inner.chars().peekable();
    loop {
        while matches!(chars.peek(), Some(c) if c.is_whitespace() || *c == ',' || *c == ':') {
            chars.next();
        }
        match chars.peek() {
            None | Some(']') => break,
            Some('"') => {
                chars.next();
                let mut value = String::new();
                while let Some(c) = chars.next() {
                    match c {
                        '"' => break,
                        '\\' => match chars.next() {
                            Some('n') => value.push('\n'),
                            Some('t') => value.push('\t'),
                            Some('r') => value.push('\r'),
                            Some('b') => value.push('\u{8}'),
                            Some('f') => value.push('\u{c}'),
                            Some('u') => {
                                let hex: String = chars.by_ref().take(4).collect();
                                if let Some(c) =
                                    u32::from_str_radix(&hex, 16).ok().and_then(char::from_u32)
                                {
                                    value.push(c);
                                }
                            }
                            Some(other) => value.push(other),
                            None => break,
                        },
                        other => value.push(other),
                    }
                }
                names.push(value);
            }
            Some(_) => {
                let mut value = String::new();
                while let Some(&c) = chars.peek() {
                    if c.is_whitespace() || matches!(c, ',' | ':' | ']' | '"') {
                        break;
                    }
                    value.push(c);
                    chars.next();
                }
                names.push(value);
            }
        }
    }
    Some(names)
}

/// One message.
#[derive(Debug)]
pub struct Message {
    /// The object id.
    pub id: u32,
    /// The method (client to daemon) or event (daemon to client) opcode.
    pub opcode: u8,
    /// The sequence number.
    pub seq: u32,
    /// The body: the arguments' `Struct` POD and, when present, the footer.
    pub body: Vec<u8>,
    /// The fds sent with it.
    pub fds: Vec<OwnedFd>,
}

/// Encodes a header (`connection.c`'s `pw_protocol_native_connection_end`).
pub fn encode_header(id: u32, opcode: u8, size: u32, seq: u32, n_fds: u32) -> [u8; HEADER_SIZE] {
    let mut header = [0u8; HEADER_SIZE];
    header[0..4].copy_from_slice(&id.to_ne_bytes());
    header[4..8].copy_from_slice(&((u32::from(opcode) << 24) | (size & 0x00ff_ffff)).to_ne_bytes());
    header[8..12].copy_from_slice(&seq.to_ne_bytes());
    header[12..16].copy_from_slice(&n_fds.to_ne_bytes());
    header
}

/// Decodes a header: `(id, opcode, size, seq, n_fds)`.
pub fn decode_header(bytes: &[u8; HEADER_SIZE]) -> (u32, u8, u32, u32, u32) {
    let word =
        |at: usize| u32::from_ne_bytes([bytes[at], bytes[at + 1], bytes[at + 2], bytes[at + 3]]);
    let id = word(0);
    let opcode_size = word(4);
    (
        (id),
        (opcode_size >> 24) as u8,
        opcode_size & 0x00ff_ffff,
        word(8),
        word(12),
    )
}

/// A framed, non-blocking connection over a stream socket: the client side
/// of [`Core`](crate::Core), and the daemon side of tests that play the
/// daemon over a `socketpair`. `!Send`.
pub struct Connection {
    fd: OwnedFd,
    /// Bytes waiting to be written.
    out: Vec<u8>,
    /// Fds waiting to be sent, in message order.
    out_fds: VecDeque<OwnedFd>,
    /// Bytes read and not yet framed.
    input: Vec<u8>,
    /// Fds received and not yet attached to a message.
    in_fds: VecDeque<OwnedFd>,
    /// The peer closed its end.
    eof: bool,
    /// Keeps the type `!Send` as documented.
    _not_send: std::marker::PhantomData<*const ()>,
}

impl Connection {
    /// Wraps a connected stream socket (made non-blocking and close-on-exec
    /// here).
    pub fn new(fd: OwnedFd) -> std::io::Result<Connection> {
        rustix::io::fcntl_setfd(&fd, rustix::io::FdFlags::CLOEXEC)?;
        let flags = rustix::fs::fcntl_getfl(&fd)?;
        rustix::fs::fcntl_setfl(&fd, flags | rustix::fs::OFlags::NONBLOCK)?;
        Ok(Connection {
            fd,
            out: Vec::new(),
            out_fds: VecDeque::new(),
            input: Vec::new(),
            in_fds: VecDeque::new(),
            eof: false,
            _not_send: std::marker::PhantomData,
        })
    }

    /// Connects to the first candidate that accepts.
    pub fn connect(options: &ConnectOptions) -> Result<Connection, crate::error::Error> {
        let mut last_error = io::Error::from(io::ErrorKind::NotFound);
        for candidate in socket_candidates(options) {
            match try_connect(&candidate) {
                Ok(fd) => return Connection::new(fd).map_err(Error::from),
                Err(error) => {
                    log::debug!("cannot connect to {candidate:?}: {error}");
                    last_error = error;
                }
            }
        }
        Err(Error::NoDaemon(std::sync::Arc::new(last_error)))
    }

    /// The socket (for `EventLoop::add_fd`).
    pub fn fd(&self) -> std::os::fd::BorrowedFd<'_> {
        self.fd.as_fd()
    }

    /// Queues a message (its `seq` is the caller's) and writes as much as
    /// the socket takes.
    pub fn send(&mut self, message: Message) -> std::io::Result<()> {
        if message.body.len() > MAX_BODY_SIZE {
            // pw_protocol_native_connection_end: -ENOSPC
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "message body larger than 0xffffff bytes",
            ));
        }
        if self.out_fds.len() + message.fds.len() > MAX_FDS {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "too many fds in flight",
            ));
        }
        let header = encode_header(
            message.id,
            message.opcode,
            message.body.len() as u32,
            message.seq,
            message.fds.len() as u32,
        );
        self.out.extend_from_slice(&header);
        self.out.extend_from_slice(&message.body);
        self.out_fds.extend(message.fds);
        self.flush().map(|_| ())
    }

    /// Writes queued bytes; `Ok(true)` when the queue is empty.
    pub fn flush(&mut self) -> std::io::Result<bool> {
        while !self.out.is_empty() {
            // pw_protocol_native_connection_flush: more fds than one sendmsg
            // takes go out with a few bytes each.
            let (n_fds, size) = if self.out_fds.len() > MAX_FDS_PER_MESSAGE {
                (MAX_FDS_PER_MESSAGE, self.out.len().min(4))
            } else {
                (self.out_fds.len(), self.out.len())
            };
            let fds: Vec<BorrowedFd<'_>> = self
                .out_fds
                .iter()
                .take(n_fds)
                .map(|fd| fd.as_fd())
                .collect();
            let mut space =
                [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_FDS_PER_MESSAGE))];
            let mut control = SendAncillaryBuffer::new(&mut space);
            if !fds.is_empty() && !control.push(SendAncillaryMessage::ScmRights(&fds)) {
                return Err(io::Error::other("ancillary buffer too small"));
            }
            let iov = [IoSlice::new(&self.out[..size])];
            let sent = loop {
                match rustix::net::sendmsg(
                    &self.fd,
                    &iov,
                    &mut control,
                    SendFlags::NOSIGNAL | SendFlags::DONTWAIT,
                ) {
                    Ok(sent) => break sent,
                    Err(rustix::io::Errno::INTR) => continue,
                    Err(rustix::io::Errno::AGAIN) => return Ok(false),
                    Err(error) => return Err(error.into()),
                }
            };
            drop(fds);
            self.out.drain(..sent);
            // The fds went out with the first byte; closing ours now.
            self.out_fds.drain(..n_fds);
        }
        Ok(true)
    }

    /// Whether bytes wait to be written (register for `WRITABLE` then).
    pub fn wants_write(&self) -> bool {
        !self.out.is_empty()
    }

    /// Reads what the socket has and returns the complete messages, in
    /// order; `Ok(empty)` when nothing complete arrived; an error of kind
    /// `UnexpectedEof` when the peer closed.
    pub fn receive(&mut self) -> std::io::Result<Vec<Message>> {
        if !self.eof {
            self.refill()?;
        }
        let messages = self.split()?;
        if messages.is_empty() && self.eof {
            return Err(io::Error::new(
                io::ErrorKind::UnexpectedEof,
                "the peer closed the connection",
            ));
        }
        Ok(messages)
    }

    /// `refill_buffer`, until the socket has nothing more (or after
    /// [`MAX_READS`] reads).
    fn refill(&mut self) -> io::Result<()> {
        let mut chunk = vec![0u8; READ_CHUNK];
        for _ in 0..MAX_READS {
            let mut space =
                [MaybeUninit::uninit(); rustix::cmsg_space!(ScmRights(MAX_FDS_PER_MESSAGE))];
            let mut control = RecvAncillaryBuffer::new(&mut space);
            let mut iov = [IoSliceMut::new(&mut chunk)];
            let received = match rustix::net::recvmsg(
                &self.fd,
                &mut iov,
                &mut control,
                RecvFlags::CMSG_CLOEXEC | RecvFlags::DONTWAIT,
            ) {
                Ok(received) => received,
                Err(rustix::io::Errno::INTR) => continue,
                Err(rustix::io::Errno::AGAIN) => return Ok(()),
                Err(error) => return Err(error.into()),
            };
            let mut fds = Vec::new();
            for message in control.drain() {
                if let RecvAncillaryMessage::ScmRights(received_fds) = message {
                    fds.extend(received_fds);
                }
            }
            if received.flags.contains(ReturnFlags::CTRUNC) {
                // cmsgs_truncated: the fds that came are closed (dropped).
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "ancillary data truncated",
                ));
            }
            if self.in_fds.len() + fds.len() > MAX_FDS {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    "too many fds received",
                ));
            }
            self.in_fds.extend(fds);
            if received.bytes == 0 {
                self.eof = true;
                return Ok(());
            }
            self.input
                .extend_from_slice(&chunk[..received.bytes.min(chunk.len())]);
        }
        Ok(())
    }

    /// `prepare_packet` over the buffered bytes: every complete message.
    fn split(&mut self) -> io::Result<Vec<Message>> {
        let mut messages = Vec::new();
        let mut offset = 0;
        while self.input.len() - offset >= HEADER_SIZE {
            let mut header = [0u8; HEADER_SIZE];
            header.copy_from_slice(&self.input[offset..offset + HEADER_SIZE]);
            let (id, opcode, size, seq, n_fds) = decode_header(&header);
            let n_fds = n_fds as usize;
            if n_fds > MAX_FDS || n_fds > self.in_fds.len() {
                self.input.drain(..offset);
                return Err(io::Error::new(
                    io::ErrorKind::InvalidData,
                    format!(
                        "message announces {n_fds} fds, {} arrived",
                        self.in_fds.len()
                    ),
                ));
            }
            let start = offset + HEADER_SIZE;
            let end = start + size as usize;
            if end > self.input.len() {
                break;
            }
            messages.push(Message {
                id,
                opcode,
                seq,
                body: self.input[start..end].to_vec(),
                fds: self.in_fds.drain(..n_fds).collect(),
            });
            offset = end;
        }
        self.input.drain(..offset);
        Ok(messages)
    }
}

/// `try_connect`: a non-blocking stream socket connected to `address`.
fn try_connect(address: &SocketAddress) -> io::Result<OwnedFd> {
    let socket_address = match address {
        SocketAddress::Path(path) => SocketAddrUnix::new(path.as_path())?,
        SocketAddress::Abstract(name) => SocketAddrUnix::new_abstract_name(name)?,
    };
    let fd = rustix::net::socket_with(
        AddressFamily::UNIX,
        SocketType::STREAM,
        SocketFlags::CLOEXEC | SocketFlags::NONBLOCK,
        None,
    )?;
    match rustix::net::connect(&fd, &socket_address) {
        // EAGAIN: the connection is in progress, as upstream accepts it.
        Ok(()) | Err(rustix::io::Errno::AGAIN) => Ok(fd),
        Err(error) => Err(error.into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn json_arrays() {
        assert_eq!(json_array_strings("pipewire-0"), None);
        assert_eq!(
            json_array_strings(r#"["a", "/b"]"#),
            Some(vec!["a".to_string(), "/b".to_string()])
        );
        assert_eq!(
            json_array_strings(r#"[ a "b\"c" ]"#),
            Some(vec!["a".to_string(), "b\"c".to_string()])
        );
        assert_eq!(json_array_strings("[]"), Some(Vec::new()));
    }

    #[test]
    fn header_round_trip() {
        let header = encode_header(7, 3, 0x123456, 9, 2);
        assert_eq!(decode_header(&header), (7, 3, 0x123456, 9, 2));
    }
}
