// Ported from libwayland 1.26.0 (MIT):
//   src/connection.c (client parts: ring buffers, wl_connection, closures, wl_closure_print,
//                     wl_check_env_token, wl_object_is_zombie, wl_closure_lookup_objects)
//   src/wayland-private.h (WL_MAX_MESSAGE_SIZE, WL_BUFFER_DEFAULT_*, WL_CLOSURE_MAX_ARGS,
//                          WL_DEBUG_COLOR_*)
// See LICENSES/MIT-wayland.txt.
//
// PORT: HyperWM's server keeps its port of connection.c private (pub(crate)), so the client
// PORT:   ports the client half itself; the wire types (Interface, Message, Fixed, RawArgument)
// PORT:   are HyperWM's.
// PORT: the data rings are byte rings with head/tail counters as upstream; the fd rings hold
// PORT:   OwnedFd in a VecDeque with upstream's size accounting (4 bytes per fd), so a dropped
// PORT:   entry closes its fd (close_fds, wl_closure_destroy).
// PORT: `union wl_argument` becomes `ClosureArg`; an object or new_id is `Id` (`.n`) until
// PORT:   wl_closure_lookup_objects or create_proxies turn it into `Object` (`.o`).
// PORT: requests are built from `RawArgument`s (ids instead of object pointers); the request
// PORT:   trace looks object classes up in the map by id.
// PORT: wl_closure_invoke (libffi) and wl_closure_queue (server only) are not ported;
// PORT:   wl_closure_dispatch is in wayland_client.rs (it builds the dispatcher's `Args`).
// PORT: the thread id of the trace ("thread_id" token, HAVE_GETTID) is not printed.

use std::collections::VecDeque;
use std::fmt::Write as _;
use std::io::{self, IoSlice, IoSliceMut};
use std::mem::MaybeUninit;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::rc::Rc;

use hyperwm_wayland_server::wire::{ArgKind, Fixed, Message, RawArgument};
use rustix::io::Errno;
use rustix::net::{
    RecvAncillaryBuffer, RecvFlags, SendAncillaryBuffer, SendAncillaryMessage, SendFlags,
};

use crate::wayland_client::{MapData, ProxyData};
use crate::wayland_os;
use crate::wayland_util::{
    Map, WL_MAP_ENTRY_ZOMBIE, WL_MAP_SERVER_SIDE, WL_SERVER_ID_START, wl_abort, wl_log,
};

/// `WL_MAX_MESSAGE_SIZE`.
pub(crate) const WL_MAX_MESSAGE_SIZE: usize = 4096;
/// `WL_BUFFER_DEFAULT_SIZE_POT`.
const WL_BUFFER_DEFAULT_SIZE_POT: u32 = 12;
/// `WL_BUFFER_DEFAULT_MAX_SIZE`.
const WL_BUFFER_DEFAULT_MAX_SIZE: usize = 1 << WL_BUFFER_DEFAULT_SIZE_POT;
/// `WL_CLOSURE_MAX_ARGS`.
const WL_CLOSURE_MAX_ARGS: usize = 20;
/// `MAX_FDS_OUT`.
pub(crate) const MAX_FDS_OUT: usize = 28;
/// `sizeof(int32_t)`: one fd in an fd ring.
const FD_SIZE: usize = 4;

pub(crate) const WL_DEBUG_COLOR_RESET: &str = "\x1B[0m";
pub(crate) const WL_DEBUG_COLOR_RED: &str = "\x1B[31m";
pub(crate) const WL_DEBUG_COLOR_GREEN: &str = "\x1B[32m";
pub(crate) const WL_DEBUG_COLOR_YELLOW: &str = "\x1B[33m";
pub(crate) const WL_DEBUG_COLOR_BLUE: &str = "\x1B[34m";
pub(crate) const WL_DEBUG_COLOR_MAGENTA: &str = "\x1B[35m";
pub(crate) const WL_DEBUG_COLOR_CYAN: &str = "\x1B[36m";

fn errno(e: Errno) -> io::Error {
    e.into()
}

/// Port of `div_roundup`.
fn div_roundup(n: u32, a: usize) -> u32 {
    // The cast to uint64_t is necessary to prevent overflow when rounding
    // values close to UINT32_MAX. After the division it is again safe to
    // cast back to uint32_t.
    (n as u64).div_ceil(a as u64) as u32
}

/// Port of `size_pot`.
fn size_pot(size_bits: u32) -> usize {
    if size_bits >= usize::BITS {
        wl_abort("Too many bits for size_t\n");
    }
    1usize << size_bits
}

/// Port of `get_max_size_bits_for_size`.
fn get_max_size_bits_for_size(buffer_size: usize) -> u32 {
    let mut max_size_bits = WL_BUFFER_DEFAULT_SIZE_POT;

    // buffer_size == 0 means unbound buffer size
    if buffer_size == 0 {
        return 0;
    }

    while max_size_bits < usize::BITS && size_pot(max_size_bits) < buffer_size {
        max_size_bits += 1;
    }

    max_size_bits
}

/// The size bookkeeping both kinds of ring share (`size_bits`,
/// `max_size_bits` of `struct wl_ring_buffer`).
#[derive(Clone, Copy, Default)]
struct SizeBits {
    size_bits: u32,
    /// 0 for unlimited.
    max_size_bits: u32,
}

impl SizeBits {
    /// Port of `ring_buffer_get_bits_for_size`.
    fn get_bits_for_size(&self, net_size: usize) -> u32 {
        let mut max_size_bits = get_max_size_bits_for_size(net_size);

        if max_size_bits < WL_BUFFER_DEFAULT_SIZE_POT {
            max_size_bits = WL_BUFFER_DEFAULT_SIZE_POT;
        }

        if self.max_size_bits > 0 && max_size_bits > self.max_size_bits {
            max_size_bits = self.max_size_bits;
        }

        max_size_bits
    }

    /// The checks of `ring_buffer_ensure_space`: the size bits needed for
    /// `count` more bytes, `None` when nothing has to be reallocated.
    fn ensure_space(&self, size: usize, count: usize) -> io::Result<Option<u32>> {
        let net_size = size + count;
        let size_bits = self.get_bits_for_size(net_size);

        // The 'size_bits' value represents the required size (in POT) to store
        // 'net_size', which depending whether the buffers are bounded or not
        // might not be sufficient (i.e. we might have reached the maximum size
        // allowed).
        if net_size > size_pot(size_bits) {
            wl_log(&format!(
                "Data too big for buffer ({} + {} > {}).\n",
                size,
                count,
                size_pot(size_bits)
            ));
            return Err(errno(Errno::TOOBIG));
        }

        // The following test here is a short-cut to avoid reallocating a buffer
        // of the same size.
        if size_bits == self.size_bits {
            return Ok(None);
        }

        // Otherwise, we (re)allocate the buffer to match the required size
        Ok(Some(size_bits))
    }
}

/// Port of `struct wl_ring_buffer` for data.
struct RingBuffer {
    data: Vec<u8>,
    head: usize,
    tail: usize,
    bits: SizeBits,
}

impl RingBuffer {
    fn new() -> RingBuffer {
        RingBuffer {
            data: Vec::new(),
            head: 0,
            tail: 0,
            bits: SizeBits::default(),
        }
    }

    /// Port of `ring_buffer_capacity`.
    fn capacity(&self) -> usize {
        size_pot(self.bits.size_bits)
    }

    /// Port of `ring_buffer_mask`.
    fn mask(&self, i: usize) -> usize {
        let m = self.capacity() - 1;
        i & m
    }

    /// Port of `ring_buffer_put`.
    fn put(&mut self, data: &[u8]) {
        let count = data.len();
        if count == 0 {
            return;
        }

        let head = self.mask(self.head);
        if head + count <= self.capacity() {
            self.data[head..head + count].copy_from_slice(data);
        } else {
            let size = self.capacity() - head;
            self.data[head..].copy_from_slice(&data[..size]);
            self.data[..count - size].copy_from_slice(&data[size..]);
        }

        self.head = self.head.wrapping_add(count);
    }

    /// Port of `ring_buffer_put_iov`: the free space as one or two slices.
    fn put_iov(&mut self) -> (&mut [u8], &mut [u8]) {
        let head = self.mask(self.head);
        let tail = self.mask(self.tail);
        let capacity = self.capacity();
        if head < tail {
            let (_, rest) = self.data.split_at_mut(head);
            (&mut rest[..tail - head], &mut [])
        } else if tail == 0 {
            (&mut self.data[head..capacity], &mut [])
        } else {
            let (first, second) = self.data.split_at_mut(head);
            (second, &mut first[..tail])
        }
    }

    /// Port of `ring_buffer_get_iov`: the stored bytes as one or two slices.
    fn get_iov(&self) -> (&[u8], &[u8]) {
        let head = self.mask(self.head);
        let tail = self.mask(self.tail);
        if tail < head {
            (&self.data[tail..head], &[])
        } else if head == 0 {
            (&self.data[tail..self.capacity()], &[])
        } else {
            (&self.data[tail..self.capacity()], &self.data[..head])
        }
    }

    /// Port of `ring_buffer_copy`.
    fn copy(&self, data: &mut [u8]) {
        let count = data.len();
        if count == 0 {
            return;
        }

        let tail = self.mask(self.tail);
        if tail + count <= self.capacity() {
            data.copy_from_slice(&self.data[tail..tail + count]);
        } else {
            let size = self.capacity() - tail;
            data[..size].copy_from_slice(&self.data[tail..]);
            data[size..].copy_from_slice(&self.data[..count - size]);
        }
    }

    /// Port of `ring_buffer_size`.
    fn size(&self) -> usize {
        self.head.wrapping_sub(self.tail)
    }

    /// Port of `ring_buffer_tail`: the byte at the tail.
    fn tail(&self) -> &[u8] {
        let tail = self.mask(self.tail);
        &self.data[tail..tail + 1]
    }

    /// Port of `ring_buffer_allocate`.
    fn allocate(&mut self, size_bits: u32) {
        let mut new_data = vec![0u8; size_pot(size_bits)];

        let size = self.size();
        self.copy(&mut new_data[..size]);
        self.data = new_data;
        self.bits.size_bits = size_bits;
        self.head = size;
        self.tail = 0;
    }

    /// Port of `ring_buffer_is_max_size_reached`.
    fn is_max_size_reached(&self) -> bool {
        let net_size = self.size() + 1;
        let size_bits = self.bits.get_bits_for_size(net_size);

        net_size >= size_pot(size_bits)
    }

    /// Port of `ring_buffer_ensure_space`.
    fn ensure_space(&mut self, count: usize) -> io::Result<()> {
        if let Some(size_bits) = self.bits.ensure_space(self.size(), count)? {
            self.allocate(size_bits);
        }
        Ok(())
    }
}

/// Port of `struct wl_ring_buffer` for fds.
struct FdRing {
    fds: VecDeque<OwnedFd>,
    bits: SizeBits,
}

impl FdRing {
    fn new() -> FdRing {
        FdRing {
            fds: VecDeque::new(),
            bits: SizeBits::default(),
        }
    }

    /// Port of `ring_buffer_size` (in bytes, 4 per fd).
    fn size(&self) -> usize {
        self.fds.len() * FD_SIZE
    }

    /// Port of `ring_buffer_ensure_space`.
    fn ensure_space(&mut self, count: usize) -> io::Result<()> {
        if let Some(size_bits) = self.bits.ensure_space(self.size(), count)? {
            // ring_buffer_allocate: the VecDeque grows on its own.
            self.bits.size_bits = size_bits;
        }
        Ok(())
    }

    /// Port of `close_fds`: closes at most `max` fds (all when `max` <= 0).
    fn close_fds(&mut self, max: i32) {
        let size = self.size();
        if size == 0 {
            return;
        }

        let mut count = (size / FD_SIZE) as i32;
        if max > 0 && max < count {
            count = max;
        }

        let closed: Vec<OwnedFd> = self.fds.drain(..count as usize).collect();
        drop(closed);
    }
}

/// Port of `struct wl_connection`.
pub(crate) struct Connection {
    in_: RingBuffer,
    out: RingBuffer,
    fds_in: FdRing,
    fds_out: FdRing,
    fd: Rc<OwnedFd>,
    want_flush: bool,
}

impl Connection {
    /// Port of `wl_connection_set_max_buffer_size`.
    pub(crate) fn set_max_buffer_size(&mut self, max_buffer_size: usize) {
        let max_size_bits = get_max_size_bits_for_size(max_buffer_size);

        self.fds_in.bits.max_size_bits = max_size_bits;
        let _ = self.fds_in.ensure_space(0);

        self.fds_out.bits.max_size_bits = max_size_bits;
        let _ = self.fds_out.ensure_space(0);

        self.in_.bits.max_size_bits = max_size_bits;
        let _ = self.in_.ensure_space(0);

        self.out.bits.max_size_bits = max_size_bits;
        let _ = self.out.ensure_space(0);
    }

    /// Port of `wl_connection_create`.
    pub(crate) fn create(fd: Rc<OwnedFd>, max_buffer_size: usize) -> Connection {
        let mut connection = Connection {
            in_: RingBuffer::new(),
            out: RingBuffer::new(),
            fds_in: FdRing::new(),
            fds_out: FdRing::new(),
            fd,
            want_flush: false,
        };

        connection.set_max_buffer_size(max_buffer_size);

        connection
    }

    /// Port of `wl_connection_close_fds_in`.
    pub(crate) fn close_fds_in(&mut self, max: i32) {
        self.fds_in.close_fds(max);
    }

    /// Port of `wl_connection_destroy`: closes the queued fds and drops the
    /// buffers. The socket itself belongs to the display.
    pub(crate) fn destroy(&mut self) {
        self.fds_out.close_fds(-1);
        self.out = RingBuffer::new();

        self.fds_in.close_fds(-1);
        self.in_ = RingBuffer::new();
    }

    /// Port of `wl_connection_copy`.
    pub(crate) fn copy(&self, data: &mut [u8]) {
        self.in_.copy(data);
    }

    /// Port of `wl_connection_consume`.
    pub(crate) fn consume(&mut self, size: usize) {
        self.in_.tail = self.in_.tail.wrapping_add(size);
    }

    /// Port of `wl_connection_flush`: the number of bytes sent.
    pub(crate) fn flush(&mut self) -> io::Result<usize> {
        if !self.want_flush {
            return Ok(0);
        }

        let tail = self.out.tail;
        while self.out.size() > 0 {
            // build_cmsg
            let count = self.fds_out.fds.len().min(MAX_FDS_OUT);
            let len = {
                let borrowed: Vec<BorrowedFd<'_>> = self
                    .fds_out
                    .fds
                    .iter()
                    .take(count)
                    .map(AsFd::as_fd)
                    .collect();
                let mut space =
                    [MaybeUninit::<u8>::uninit(); rustix::cmsg_space!(ScmRights(MAX_FDS_OUT))];
                let mut control = SendAncillaryBuffer::new(&mut space);
                if !borrowed.is_empty() {
                    let pushed = control.push(SendAncillaryMessage::ScmRights(&borrowed));
                    debug_assert!(pushed, "cmsg space for {count} fds");
                }

                let (first, second) = self.out.get_iov();
                let iov_two = [IoSlice::new(first), IoSlice::new(second)];
                let iov_one = [IoSlice::new(self.out.tail())];
                let iov: &[IoSlice<'_>] = if count >= MAX_FDS_OUT {
                    // UNIX domain sockets allows to send file descriptors
                    // using ancillary data.
                    //
                    // As per the UNIX domain sockets man page (man 7 unix),
                    // "at least one byte of real data should be sent when
                    // sending ancillary data".
                    //
                    // This is why we send only a single byte here, to ensure
                    // all file descriptors are sent before the bytes are
                    // cleared out.
                    //
                    // Otherwise This can fail to clear the file descriptors
                    // first if individual messages are allowed to have 224
                    // (8 bytes * MAX_FDS_OUT = 224) file descriptors .
                    &iov_one
                } else if second.is_empty() {
                    &iov_two[..1]
                } else {
                    &iov_two
                };

                loop {
                    match rustix::net::sendmsg(
                        self.fd.as_fd(),
                        iov,
                        &mut control,
                        SendFlags::NOSIGNAL | SendFlags::DONTWAIT,
                    ) {
                        Err(Errno::INTR) => continue,
                        Err(e) => return Err(e.into()),
                        Ok(len) => break len,
                    }
                }
            };

            self.fds_out.close_fds(MAX_FDS_OUT as i32);

            self.out.tail = self.out.tail.wrapping_add(len);
        }

        self.want_flush = false;

        Ok(self.out.head.wrapping_sub(tail))
    }

    /// Port of `wl_connection_pending_input` (only the tests need it here).
    #[cfg(test)]
    pub(crate) fn pending_input(&self) -> usize {
        self.in_.size()
    }

    /// Bytes queued for sending (`ring_buffer_size(&connection->out)`).
    pub(crate) fn pending_output(&self) -> usize {
        self.out.size()
    }

    /// Port of `decode_cmsg`.
    fn decode_cmsg(fds_in: &mut FdRing, groups: Vec<Vec<OwnedFd>>) -> io::Result<()> {
        let mut overflow = false;

        for fds in groups {
            let size = fds.len() * FD_SIZE;

            if overflow || fds_in.ensure_space(size).is_err() {
                overflow = true;
                drop(fds);
            } else {
                fds_in.fds.extend(fds);
            }
        }

        if overflow {
            return Err(errno(Errno::OVERFLOW));
        }

        Ok(())
    }

    /// Port of `wl_connection_read`: the number of bytes in the input buffer
    /// afterwards; `Ok(0)` when the peer hung up with nothing buffered.
    pub(crate) fn read(&mut self) -> io::Result<usize> {
        loop {
            let data_size = self.in_.size();

            // Stop once we've read the max buffer size.
            if self.in_.is_max_size_reached() {
                return Ok(data_size);
            }

            self.in_.ensure_space(1)?;

            let fd = self.fd.clone();
            let mut groups = Vec::new();
            let result = {
                let (first, second) = self.in_.put_iov();
                let mut iov = [IoSliceMut::new(first), IoSliceMut::new(second)];
                let count = if iov[1].is_empty() { 1 } else { 2 };
                let mut space =
                    [MaybeUninit::<u8>::uninit(); rustix::cmsg_space!(ScmRights(MAX_FDS_OUT))];
                let mut control = RecvAncillaryBuffer::new(&mut space);
                loop {
                    match wayland_os::recvmsg_cloexec(
                        fd.as_fd(),
                        &mut iov[..count],
                        &mut control,
                        RecvFlags::DONTWAIT,
                        &mut groups,
                    ) {
                        Err(e) if e.raw_os_error() == Some(Errno::INTR.raw_os_error()) => {
                            continue;
                        }
                        other => break other,
                    }
                }
            };

            let len = match result {
                // EOF, return previously read data first
                Ok(msg) if msg.bytes == 0 => return Ok(data_size),
                Ok(msg) => msg.bytes,
                // nothing new read, return previously read data
                Err(e) if e.kind() == io::ErrorKind::WouldBlock && data_size > 0 => {
                    return Ok(data_size);
                }
                Err(e) => return Err(e),
            };

            Self::decode_cmsg(&mut self.fds_in, groups)?;

            self.in_.head = self.in_.head.wrapping_add(len);
        }
    }

    /// Port of `wl_connection_write`.
    pub(crate) fn write(&mut self, data: &[u8]) -> io::Result<()> {
        self.queue(data)?;

        self.want_flush = true;

        Ok(())
    }

    /// Port of `wl_connection_queue`.
    pub(crate) fn queue(&mut self, data: &[u8]) -> io::Result<()> {
        // We want to try to flush when the buffer reaches the default maximum
        // size even if the buffer has been previously expanded.
        //
        // Otherwise the larger buffer will cause us to flush less frequently,
        // which could increase lag.
        //
        // We'd like to flush often and get the buffer size back down if possible.
        if self.out.size() + data.len() > WL_BUFFER_DEFAULT_MAX_SIZE {
            self.want_flush = true;
            if let Err(e) = self.flush()
                && e.kind() != io::ErrorKind::WouldBlock
            {
                return Err(e);
            }
        }

        self.out.ensure_space(data.len())?;

        self.out.put(data);
        Ok(())
    }

    /// Port of `wl_connection_put_fd`.
    fn put_fd(&mut self, fd: OwnedFd) -> io::Result<()> {
        if self.fds_out.size() >= MAX_FDS_OUT * FD_SIZE {
            self.want_flush = true;
            if let Err(e) = self.flush()
                && e.kind() != io::ErrorKind::WouldBlock
            {
                return Err(e);
            }
        }

        self.fds_out.ensure_space(FD_SIZE)?;

        self.fds_out.fds.push_back(fd);
        Ok(())
    }

    /// Port of `wl_connection_demarshal`: decodes the message of `size`
    /// bytes at the head of the input as `message`, reserving the server ids
    /// of its new_id arguments in `objects`, and consumes it.
    pub(crate) fn demarshal(
        &mut self,
        size: usize,
        objects: &mut Map<MapData>,
        message: &'static Message,
    ) -> io::Result<Closure> {
        // Space for sender_id and opcode
        if size < 2 * 4 {
            wl_log("message too short, invalid header\n");
            self.consume(size);
            return Err(errno(Errno::INVAL));
        }

        let mut closure = match closure_init(message) {
            Ok(c) => c,
            Err(e) => {
                self.consume(size);
                return Err(e);
            }
        };

        let count = closure.count;

        let mut bytes = vec![0u8; size];
        self.copy(&mut bytes);
        let word = |i: usize| -> u32 {
            u32::from_ne_bytes([
                bytes[i * 4],
                bytes[i * 4 + 1],
                bytes[i * 4 + 2],
                bytes[i * 4 + 3],
            ])
        };
        let end = size / 4;
        let mut p = 0usize;
        closure.sender_id = word(p);
        p += 1;
        closure.opcode = word(p) & 0x0000_ffff;
        p += 1;

        let result = (|| -> io::Result<()> {
            for (i, arg) in message.args().enumerate().take(count) {
                if arg.kind != ArgKind::Fd && p >= end {
                    wl_log(&format!(
                        "message too short, object ({}), message {}({})\n",
                        closure.sender_id, message.name, message.signature
                    ));
                    return Err(errno(Errno::INVAL));
                }

                let value = match arg.kind {
                    ArgKind::Uint => {
                        let v = word(p);
                        p += 1;
                        ClosureArg::Uint(v)
                    }
                    ArgKind::Int => {
                        let v = word(p) as i32;
                        p += 1;
                        ClosureArg::Int(v)
                    }
                    ArgKind::Fixed => {
                        let v = word(p) as i32;
                        p += 1;
                        ClosureArg::Fixed(Fixed(v))
                    }
                    ArgKind::Str => {
                        let length = word(p);
                        p += 1;

                        if length == 0 && !arg.nullable {
                            wl_log(&format!(
                                "NULL string received on non-nullable type, message {}({})\n",
                                message.name, message.signature
                            ));
                            return Err(errno(Errno::INVAL));
                        }
                        if length == 0 {
                            ClosureArg::Str(None)
                        } else {
                            let length_in_u32 = div_roundup(length, 4) as usize;
                            if end - p < length_in_u32 {
                                wl_log(&format!(
                                    "message too short, object ({}), message {}({})\n",
                                    closure.sender_id, message.name, message.signature
                                ));
                                return Err(errno(Errno::INVAL));
                            }
                            let next = p + length_in_u32;

                            let s = &bytes[p * 4..p * 4 + length as usize];

                            if s[length as usize - 1] != 0 {
                                wl_log(&format!(
                                    "string not nul-terminated, message {}({})\n",
                                    message.name, message.signature
                                ));
                                return Err(errno(Errno::INVAL));
                            }

                            let strlen = s.iter().position(|&b| b == 0).unwrap_or(s.len());
                            if strlen != length as usize - 1 {
                                wl_log(&format!(
                                    "string has embedded nul at offset {}, message {}({})\n",
                                    strlen, message.name, message.signature
                                ));
                                return Err(errno(Errno::INVAL));
                            }

                            // PORT: strings are handed out as Rust strings, decoded lossily.
                            let s = String::from_utf8_lossy(&s[..strlen]).into_owned();
                            p = next;
                            ClosureArg::Str(Some(s))
                        }
                    }
                    ArgKind::Object => {
                        let id = word(p);
                        p += 1;

                        if id == 0 && !arg.nullable {
                            wl_log(&format!(
                                "NULL object received on non-nullable type, message {}({})\n",
                                message.name, message.signature
                            ));
                            return Err(errno(Errno::INVAL));
                        }
                        ClosureArg::Id(id)
                    }
                    ArgKind::NewId => {
                        let id = word(p);
                        p += 1;

                        if id == 0 {
                            wl_log(&format!(
                                "NULL new ID received on non-nullable type, message {}({})\n",
                                message.name, message.signature
                            ));
                            return Err(errno(Errno::INVAL));
                        }

                        if let Err(e) = objects.reserve_new(id) {
                            if e.raw_os_error() == Some(Errno::INVAL.raw_os_error()) {
                                wl_log(&format!(
                                    "not a valid new object id ({}), message {}({})\n",
                                    id, message.name, message.signature
                                ));
                            }
                            return Err(e);
                        }

                        ClosureArg::Id(id)
                    }
                    ArgKind::Array => {
                        let length = word(p);
                        p += 1;

                        let length_in_u32 = div_roundup(length, 4) as usize;
                        if end - p < length_in_u32 {
                            wl_log(&format!(
                                "message too short, object ({}), message {}({})\n",
                                closure.sender_id, message.name, message.signature
                            ));
                            return Err(errno(Errno::INVAL));
                        }
                        let next = p + length_in_u32;

                        let data = bytes[p * 4..p * 4 + length as usize].to_vec();
                        p = next;
                        ClosureArg::Array(data)
                    }
                    ArgKind::Fd => {
                        let Some(fd) = self.fds_in.fds.pop_front() else {
                            wl_log(&format!(
                                "file descriptor expected, object ({}), message {}({})\n",
                                closure.sender_id, message.name, message.signature
                            ));
                            return Err(errno(Errno::INVAL));
                        };
                        ClosureArg::Fd(Some(fd))
                    }
                };
                closure.args[i] = value;
            }
            Ok(())
        })();

        self.consume(size);

        // On error the closure is dropped (wl_closure_destroy closes its fds).
        result.map(|()| closure)
    }
}

/// Port of `union wl_argument` as a closure holds it.
pub(crate) enum ClosureArg {
    /// `i`.
    Int(i32),
    /// `u`.
    Uint(u32),
    /// `f`.
    Fixed(Fixed),
    /// `s`; `None` is NULL.
    Str(Option<String>),
    /// `n` of an object or new_id argument: a request's ids, and an event's
    /// before its objects are looked up.
    Id(u32),
    /// `o` of an object or new_id argument after the lookup.
    Object(Option<Rc<ProxyData>>),
    /// `a`.
    Array(Vec<u8>),
    /// `h`; `None` is -1 (the fd was handed on).
    Fd(Option<OwnedFd>),
}

/// Port of `struct wl_closure`.
pub(crate) struct Closure {
    pub(crate) count: usize,
    pub(crate) message: &'static Message,
    pub(crate) opcode: u32,
    pub(crate) sender_id: u32,
    pub(crate) args: Vec<ClosureArg>,
    /// The proxy an event was queued for.
    pub(crate) proxy: Option<Rc<ProxyData>>,
}

/// Port of `wl_closure_init` (the arguments start as `Id(0)`, the fds as -1).
fn closure_init(message: &'static Message) -> io::Result<Closure> {
    let count = message.arg_count();
    if count > WL_CLOSURE_MAX_ARGS {
        wl_log(&format!(
            "too many args ({}) for {} (signature {})\n",
            count, message.name, message.signature
        ));
        return Err(errno(Errno::INVAL));
    }

    let args = (0..count).map(|_| ClosureArg::Id(0)).collect();

    Ok(Closure {
        count,
        message,
        opcode: 0,
        sender_id: 0,
        args,
        proxy: None,
    })
}

/// Port of `wl_closure_marshal`: builds the closure of a request from its
/// arguments. Fds are duplicated (`wl_os_dupfd_cloexec`), so the caller
/// keeps its own.
pub(crate) fn closure_marshal(
    sender_id: u32,
    opcode: u32,
    args: Vec<RawArgument>,
    message: &'static Message,
) -> io::Result<Closure> {
    let mut closure = closure_init(message)?;

    let count = closure.count;
    // PORT: upstream reads `count` arguments whatever the caller passed; a mismatch is a caller bug.
    assert_eq!(
        args.len(),
        count,
        "argument count of request {} (signature {})",
        message.name,
        message.signature
    );

    for (i, (arg, value)) in message.args().zip(args).enumerate() {
        let null = || {
            wl_log(&format!(
                "error marshalling arguments for {} (signature {}): null value passed for arg {}\n",
                message.name, message.signature, i
            ));
            Err(errno(Errno::INVAL))
        };
        closure.args[i] = match (arg.kind, value) {
            (ArgKind::Fixed, RawArgument::Fixed(f)) => ClosureArg::Fixed(f),
            (ArgKind::Uint, RawArgument::Uint(u)) => ClosureArg::Uint(u),
            // PORT: the union lets int and uint alias; generated code passes either.
            (ArgKind::Uint, RawArgument::Int(i)) => ClosureArg::Uint(i as u32),
            (ArgKind::Int, RawArgument::Int(i)) => ClosureArg::Int(i),
            (ArgKind::Int, RawArgument::Uint(u)) => ClosureArg::Int(u as i32),
            (ArgKind::Str, RawArgument::Str(s)) => {
                if !arg.nullable && s.is_none() {
                    return null();
                }
                ClosureArg::Str(s)
            }
            (ArgKind::Object, RawArgument::Object(id)) => {
                if !arg.nullable && id == 0 {
                    return null();
                }
                ClosureArg::Id(id)
            }
            (ArgKind::NewId, RawArgument::NewId(id)) => {
                if id == 0 {
                    return null();
                }

                ClosureArg::Id(id)
            }
            (ArgKind::Array, RawArgument::Array(a)) => ClosureArg::Array(a),
            (ArgKind::Fd, RawArgument::Fd(fd)) => {
                let dup_fd = if fd < 0 {
                    // PORT: dup(-1) fails with EBADF; BorrowedFd cannot hold -1.
                    Err(errno(Errno::BADF))
                } else {
                    // SAFETY: the caller passes an fd it keeps open for the
                    // duration of this call (generated senders take a
                    // `BorrowedFd`); it is only duplicated here.
                    let borrowed = unsafe { BorrowedFd::borrow_raw(fd) };
                    wayland_os::dupfd_cloexec(borrowed)
                };
                match dup_fd {
                    Ok(dup_fd) => ClosureArg::Fd(Some(dup_fd)),
                    Err(e) => {
                        wl_log(&format!(
                            "error marshalling arguments for {}: dup failed: {}\n",
                            message.name, e
                        ));
                        return Err(e);
                    }
                }
            }
            (kind, value) => panic!(
                "request {} (signature {}): argument {i} is {value:?}, the signature says {kind:?}",
                message.name, message.signature
            ),
        };
    }

    closure.sender_id = sender_id;
    closure.opcode = opcode;

    Ok(closure)
}

/// Port of `wl_object_is_zombie`.
pub(crate) fn object_is_zombie(map: &Map<MapData>, id: u32) -> bool {
    // Zombie objects only exist on the client side.
    if map.side() == WL_MAP_SERVER_SIDE {
        return false;
    }

    // Zombie objects can only have been created by the client.
    if id >= WL_SERVER_ID_START {
        return false;
    }

    let flags = map.lookup_flags(id);
    flags & WL_MAP_ENTRY_ZOMBIE != 0
}

/// Port of `wl_closure_lookup_objects`.
pub(crate) fn closure_lookup_objects(
    closure: &mut Closure,
    objects: &Map<MapData>,
) -> io::Result<()> {
    let message = closure.message;
    for (i, arg) in message.args().enumerate() {
        if arg.kind != ArgKind::Object {
            continue;
        }

        let ClosureArg::Id(id) = closure.args[i] else {
            continue;
        };
        closure.args[i] = ClosureArg::Object(None);

        let mut object = match objects.lookup(id) {
            Some(MapData::Proxy(p)) => Some(p),
            _ => None,
        };
        if object_is_zombie(objects, id) {
            // references object we've already
            // destroyed client side
            object = None;
        } else if object.is_none() && id != 0 {
            wl_log(&format!(
                "unknown object ({}), message {}({})\n",
                id, message.name, message.signature
            ));
            return Err(errno(Errno::INVAL));
        }

        if let Some(o) = &object
            && let Some(Some(expected)) = message.types.get(i)
            && o.interface() != *expected
        {
            wl_log(&format!(
                "invalid object ({}), type ({}), message {}({})\n",
                id,
                o.interface().name,
                message.name,
                message.signature
            ));
            return Err(errno(Errno::INVAL));
        }
        closure.args[i] = ClosureArg::Object(object);
    }

    Ok(())
}

/// Port of `copy_fds_to_connection`.
fn copy_fds_to_connection(closure: &mut Closure, connection: &mut Connection) -> io::Result<()> {
    for (i, arg) in closure.message.args().enumerate() {
        if arg.kind != ArgKind::Fd {
            continue;
        }

        let ClosureArg::Fd(fd) = &mut closure.args[i] else {
            continue;
        };
        let Some(fd) = fd.take() else { continue };
        if let Err(e) = connection.put_fd(fd) {
            wl_log("request could not be marshaled: can't send file descriptor\n");
            return Err(e);
        }
    }

    Ok(())
}

/// Port of `buffer_size_for_closure` (in 32-bit words).
fn buffer_size_for_closure(closure: &Closure) -> usize {
    let mut buffer_size = 0usize;

    for (i, arg) in closure.message.args().enumerate() {
        match (arg.kind, &closure.args[i]) {
            (ArgKind::Fd, _) => {}
            (ArgKind::Str, ClosureArg::Str(None)) => buffer_size += 1,
            (ArgKind::Str, ClosureArg::Str(Some(s))) => {
                let size = s.len() as u32 + 1;
                buffer_size += 1 + div_roundup(size, 4) as usize;
            }
            (ArgKind::Array, ClosureArg::Array(a)) => {
                let size = a.len() as u32;
                buffer_size += 1 + div_roundup(size, 4) as usize;
            }
            _ => buffer_size += 1,
        }
    }

    buffer_size + 2
}

/// Port of `serialize_closure`: the message in native byte order.
fn serialize_closure(closure: &Closure, buffer_count: usize) -> io::Result<Vec<u8>> {
    let message = closure.message;
    let overflow = || {
        wl_log(&format!(
            "serialize_closure overflow for {} (signature {})\n",
            message.name, message.signature
        ));
        Err(errno(Errno::RANGE))
    };

    if buffer_count < 2 {
        return overflow();
    }

    let mut buffer: Vec<u8> = Vec::with_capacity(buffer_count * 4);
    buffer.extend_from_slice(&[0u8; 8]);
    let end = buffer_count * 4;
    let push_padded = |buffer: &mut Vec<u8>, data: &[u8]| {
        buffer.extend_from_slice(data);
        buffer.resize(buffer.len().next_multiple_of(4), 0);
    };

    for (i, arg) in message.args().enumerate() {
        if arg.kind == ArgKind::Fd {
            continue;
        }

        if buffer.len() >= end {
            return overflow();
        }

        match &closure.args[i] {
            ClosureArg::Uint(u) => buffer.extend_from_slice(&u.to_ne_bytes()),
            ClosureArg::Int(v) => buffer.extend_from_slice(&v.to_ne_bytes()),
            ClosureArg::Fixed(f) => buffer.extend_from_slice(&f.0.to_ne_bytes()),
            ClosureArg::Id(id) => buffer.extend_from_slice(&id.to_ne_bytes()),
            ClosureArg::Object(o) => {
                let id = o.as_ref().map_or(0, |o| o.id());
                buffer.extend_from_slice(&id.to_ne_bytes());
            }
            ClosureArg::Str(None) => buffer.extend_from_slice(&0u32.to_ne_bytes()),
            ClosureArg::Str(Some(s)) => {
                let size = s.len() as u32 + 1;
                buffer.extend_from_slice(&size.to_ne_bytes());

                if div_roundup(size, 4) as usize * 4 > end - buffer.len() {
                    return overflow();
                }

                let mut data = Vec::with_capacity(size as usize);
                data.extend_from_slice(s.as_bytes());
                data.push(0);
                push_padded(&mut buffer, &data);
            }
            ClosureArg::Array(a) => {
                let size = a.len() as u32;
                buffer.extend_from_slice(&size.to_ne_bytes());

                if div_roundup(size, 4) as usize * 4 > end - buffer.len() {
                    return overflow();
                }

                push_padded(&mut buffer, a);
            }
            ClosureArg::Fd(_) => {}
        }
    }

    let size = buffer.len() as u32;

    buffer[0..4].copy_from_slice(&closure.sender_id.to_ne_bytes());
    buffer[4..8].copy_from_slice(&((size << 16) | (closure.opcode & 0x0000_ffff)).to_ne_bytes());

    Ok(buffer)
}

/// Port of `wl_closure_send`.
pub(crate) fn closure_send(closure: &mut Closure, connection: &mut Connection) -> io::Result<()> {
    copy_fds_to_connection(closure, connection)?;

    let buffer_size = buffer_size_for_closure(closure);

    let buffer = serialize_closure(closure, buffer_size)?;

    connection.write(&buffer)
}

/// Port of `wl_check_env_token`.
pub(crate) fn check_env_token(env: Option<&str>, token: &str) -> bool {
    let Some(env) = env else {
        return false;
    };

    // Scan the string for comma-separated tokens and look for a match.
    env.split(',').any(|t| !t.is_empty() && t == token)
}

/// The class of the object with an id, for the trace of requests (whose
/// object arguments are ids here, pointers upstream).
pub(crate) type ClassLookup<'a> = &'a dyn Fn(u32) -> Option<&'static str>;

/// Port of `wl_closure_print` up to the `fprintf(stderr, ...)`: one trace
/// line, `tp` being the `CLOCK_REALTIME` time.
#[allow(clippy::too_many_arguments)]
pub(crate) fn closure_format(
    closure: &Closure,
    target_class: &str,
    target_id: u32,
    send: bool,
    discarded: bool,
    queue_name: Option<&str>,
    color: bool,
    class_of: ClassLookup<'_>,
    tp: (i64, i64),
) -> String {
    let c = |code: &'static str| if color { code } else { "" };
    let mut f = String::new();

    let (tv_sec, tv_nsec) = tp;
    let _ = write!(
        f,
        "{}[{:02}:{:02}:{:02}.{:06}] ",
        c(WL_DEBUG_COLOR_GREEN),
        ((tv_sec / 3600) % 24) as u32,
        ((tv_sec / 60) % 60) as u32,
        (tv_sec % 60) as u32,
        (tv_nsec / 1000) as u32
    );

    if let Some(queue_name) = queue_name {
        let _ = write!(f, "{}{{{}}} ", c(WL_DEBUG_COLOR_YELLOW), queue_name);
    }

    let _ = write!(
        f,
        "{}{}{}{}{}{}{}#{}{}.{}{}(",
        c(WL_DEBUG_COLOR_RED),
        if discarded { "discarded " } else { "" },
        c(WL_DEBUG_COLOR_RESET),
        if send { " -> " } else { "" },
        c(WL_DEBUG_COLOR_BLUE),
        target_class,
        c(WL_DEBUG_COLOR_MAGENTA),
        target_id,
        c(WL_DEBUG_COLOR_CYAN),
        closure.message.name,
        c(WL_DEBUG_COLOR_RESET)
    );

    for (i, arg) in closure.message.args().enumerate().take(closure.count) {
        if i > 0 {
            f.push_str(", ");
        }

        let value = &closure.args[i];
        let _ = match (arg.kind, value) {
            (ArgKind::Uint, ClosureArg::Uint(u)) => write!(f, "{u}"),
            (ArgKind::Int, ClosureArg::Int(v)) => write!(f, "{v}"),
            (ArgKind::Fixed, ClosureArg::Fixed(Fixed(v))) => {
                // The magic number 390625 is 1e8 / 256
                if *v >= 0 {
                    write!(f, "{}.{:08}", v / 256, 390625 * (v % 256))
                } else {
                    write!(f, "-{}.{:08}", v / -256, -390625 * (v % 256))
                }
            }
            (ArgKind::Str, ClosureArg::Str(Some(s))) => write!(f, "\"{s}\""),
            (ArgKind::Str, _) => write!(f, "nil"),
            (ArgKind::Object, ClosureArg::Object(Some(o))) => {
                write!(f, "{}#{}", o.interface().name, o.id())
            }
            (ArgKind::Object, ClosureArg::Id(id)) if *id != 0 => {
                write!(f, "{}#{}", class_of(*id).unwrap_or("[unknown]"), id)
            }
            (ArgKind::Object, _) => write!(f, "nil"),
            (ArgKind::NewId, value) => {
                // PORT: n_parse (id_from_object for events) is the match on the argument's form.
                let nval = match value {
                    ClosureArg::Id(n) => *n,
                    ClosureArg::Object(o) => o.as_ref().map_or(0, |o| o.id()),
                    _ => 0,
                };

                let _ = write!(
                    f,
                    "new id {}#",
                    arg.interface.map_or("[unknown]", |i| i.name)
                );
                if nval != 0 {
                    write!(f, "{nval}")
                } else {
                    write!(f, "nil")
                }
            }
            (ArgKind::Array, ClosureArg::Array(a)) => write!(f, "array[{}]", a.len()),
            (ArgKind::Fd, ClosureArg::Fd(fd)) => {
                use std::os::fd::AsRawFd as _;
                write!(f, "fd {}", fd.as_ref().map_or(-1, |fd| fd.as_raw_fd()))
            }
            _ => write!(f, "?"),
        };
    }

    let _ = writeln!(f, "){}", c(WL_DEBUG_COLOR_RESET));
    f
}

/// The `CLOCK_REALTIME` time as (seconds, nanoseconds).
pub(crate) fn realtime() -> (i64, i64) {
    let tp = rustix::time::clock_gettime(rustix::time::ClockId::Realtime);
    (tp.tv_sec, tp.tv_nsec)
}

/// Port of `wl_closure_print`.
#[allow(clippy::too_many_arguments)]
pub(crate) fn closure_print(
    closure: &Closure,
    target_class: &str,
    target_id: u32,
    send: bool,
    discarded: bool,
    queue_name: Option<&str>,
    color: bool,
    class_of: ClassLookup<'_>,
) {
    let line = closure_format(
        closure,
        target_class,
        target_id,
        send,
        discarded,
        queue_name,
        color,
        class_of,
        realtime(),
    );
    eprint!("{line}");
}

#[cfg(test)]
mod tests {
    // Client-relevant cases of libwayland's tests/connection-test.c.
    use super::*;
    use crate::wayland_util::WL_MAP_CLIENT_SIDE;
    use hyperwm_wayland_server::wire::Interface;
    use std::os::unix::net::UnixStream;

    static TEST_IFACE: Interface = Interface {
        name: "test_iface",
        version: 1,
        requests: &REQUESTS,
        events: &REQUESTS,
    };
    static REQUESTS: [Message; 3] = [
        Message {
            name: "all",
            signature: "iufs?sa",
            types: &[None, None, None, None, None, None],
        },
        Message {
            name: "fds",
            signature: "hhu",
            types: &[None, None, None],
        },
        Message {
            name: "create",
            signature: "n?o",
            types: &[Some(&TEST_IFACE), Some(&TEST_IFACE)],
        },
    ];

    fn pair() -> (Connection, Connection) {
        let (a, b) = UnixStream::pair().unwrap();
        (
            Connection::create(Rc::new(a.into()), 0),
            Connection::create(Rc::new(b.into()), 0),
        )
    }

    fn header(c: &Connection) -> (u32, u32, usize) {
        let mut p = [0u8; 8];
        c.copy(&mut p);
        let id = u32::from_ne_bytes(p[0..4].try_into().unwrap());
        let w = u32::from_ne_bytes(p[4..8].try_into().unwrap());
        (id, w & 0xffff, (w >> 16) as usize)
    }

    #[test]
    fn ring_buffer_wraps_and_grows() {
        let mut b = RingBuffer::new();
        b.ensure_space(0).unwrap();
        assert_eq!(b.capacity(), 4096);
        let chunk: Vec<u8> = (0..3000u32).map(|i| i as u8).collect();
        b.put(&chunk);
        b.tail = b.tail.wrapping_add(2500);
        b.put(&chunk);
        assert_eq!(b.size(), 3500);
        let (first, second) = b.get_iov();
        assert_eq!(first.len() + second.len(), 3500);
        assert!(!second.is_empty(), "the data wraps");
        let mut out = vec![0u8; 3500];
        b.copy(&mut out);
        assert_eq!(&out[..500], &chunk[2500..]);
        assert_eq!(&out[500..], &chunk[..]);
        b.ensure_space(1000).unwrap();
        assert_eq!(b.capacity(), 8192, "unbounded rings grow");
        let mut again = vec![0u8; 3500];
        b.copy(&mut again);
        assert_eq!(out, again, "growing keeps the data in order");
        b.bits.max_size_bits = 13;
        assert_eq!(
            b.ensure_space(5000).unwrap_err().raw_os_error(),
            Some(Errno::TOOBIG.raw_os_error())
        );
    }

    #[test]
    fn marshal_and_demarshal_round_trip() {
        let (mut a, mut b) = pair();
        let mut closure = closure_marshal(
            7,
            0,
            vec![
                RawArgument::Int(-5),
                RawArgument::Uint(0xdead_beef),
                RawArgument::Fixed(Fixed::from_f64(-2.5)),
                RawArgument::Str(Some("hello".into())),
                RawArgument::Str(None),
                RawArgument::Array(vec![1, 2, 3, 4, 5]),
            ],
            &REQUESTS[0],
        )
        .unwrap();
        closure_send(&mut closure, &mut a).unwrap();
        assert_eq!(a.flush().unwrap(), 8 + 4 + 4 + 4 + 12 + 4 + 12);
        assert!(b.read().unwrap() > 0);
        let (id, opcode, size) = header(&b);
        assert_eq!((id, opcode, size), (7, 0, 48));
        let mut map = Map::init(WL_MAP_CLIENT_SIDE);
        let c = b.demarshal(size, &mut map, &REQUESTS[0]).unwrap();
        assert_eq!(b.pending_input(), 0);
        assert!(matches!(c.args[0], ClosureArg::Int(-5)));
        assert!(matches!(c.args[1], ClosureArg::Uint(0xdead_beef)));
        assert!(matches!(c.args[2], ClosureArg::Fixed(Fixed(-640))));
        assert!(matches!(&c.args[3], ClosureArg::Str(Some(s)) if s == "hello"));
        assert!(matches!(c.args[4], ClosureArg::Str(None)));
        assert!(matches!(&c.args[5], ClosureArg::Array(v) if v == &[1, 2, 3, 4, 5]));
        let line = closure_format(
            &c,
            "test_iface",
            7,
            false,
            false,
            Some("Q"),
            false,
            &|_| None,
            (3723, 4_000_000),
        );
        assert_eq!(
            line,
            "[01:02:03.004000] {Q} test_iface#7.all(-5, 3735928559, -2.50000000, \"hello\", nil, array[5])\n"
        );
    }

    #[test]
    fn null_arguments_are_refused() {
        let err = closure_marshal(
            7,
            0,
            vec![
                RawArgument::Int(0),
                RawArgument::Uint(0),
                RawArgument::Fixed(Fixed(0)),
                RawArgument::Str(None),
                RawArgument::Str(None),
                RawArgument::Array(vec![]),
            ],
            &REQUESTS[0],
        )
        .err()
        .expect("null string refused");
        assert_eq!(err.raw_os_error(), Some(Errno::INVAL.raw_os_error()));
        assert!(
            closure_marshal(
                1,
                2,
                vec![RawArgument::NewId(0), RawArgument::Object(0)],
                &REQUESTS[2]
            )
            .is_err()
        );
    }

    #[test]
    fn fds_travel_and_the_sender_keeps_its_own() {
        let (mut a, mut b) = pair();
        let (r, w) = rustix::pipe::pipe().unwrap();
        use std::os::fd::AsRawFd as _;
        let mut closure = closure_marshal(
            3,
            1,
            vec![
                RawArgument::Fd(r.as_raw_fd()),
                RawArgument::Fd(w.as_raw_fd()),
                RawArgument::Uint(9),
            ],
            &REQUESTS[1],
        )
        .unwrap();
        closure_send(&mut closure, &mut a).unwrap();
        a.flush().unwrap();
        b.read().unwrap();
        let (_, _, size) = header(&b);
        assert_eq!(size, 12);
        let mut map = Map::init(WL_MAP_CLIENT_SIDE);
        let mut c = b.demarshal(size, &mut map, &REQUESTS[1]).unwrap();
        let ClosureArg::Fd(Some(rr)) = std::mem::replace(&mut c.args[0], ClosureArg::Fd(None))
        else {
            panic!("fd")
        };
        let ClosureArg::Fd(Some(ww)) = std::mem::replace(&mut c.args[1], ClosureArg::Fd(None))
        else {
            panic!("fd")
        };
        assert_eq!(rustix::io::write(&ww, b"x").unwrap(), 1);
        let mut buf = [0u8; 1];
        assert_eq!(rustix::io::read(&r, &mut buf).unwrap(), 1, "same pipe");
        assert_eq!(rustix::io::write(&w, b"y").unwrap(), 1);
        assert_eq!(rustix::io::read(&rr, &mut buf).unwrap(), 1);
        assert_eq!(&buf, b"y");
    }

    #[test]
    fn new_ids_from_the_server_are_reserved_and_checked() {
        let (mut a, mut b) = pair();
        let mut map: Map<MapData> = Map::init(WL_MAP_CLIENT_SIDE);
        // A client-range id is not a valid new id from the server.
        let mut closure = closure_marshal(
            1,
            2,
            vec![RawArgument::NewId(5), RawArgument::Object(0)],
            &REQUESTS[2],
        )
        .unwrap();
        closure_send(&mut closure, &mut a).unwrap();
        let mut closure = closure_marshal(
            1,
            2,
            vec![
                RawArgument::NewId(WL_SERVER_ID_START),
                RawArgument::Object(0),
            ],
            &REQUESTS[2],
        )
        .unwrap();
        closure_send(&mut closure, &mut a).unwrap();
        a.flush().unwrap();
        b.read().unwrap();
        let (_, _, size) = header(&b);
        let err = b
            .demarshal(size, &mut map, &REQUESTS[2])
            .err()
            .expect("client id refused");
        assert_eq!(err.raw_os_error(), Some(Errno::INVAL.raw_os_error()));
        let (_, _, size) = header(&b);
        let c = b.demarshal(size, &mut map, &REQUESTS[2]).unwrap();
        assert!(matches!(c.args[0], ClosureArg::Id(WL_SERVER_ID_START)));
        assert!(map.is_used(WL_SERVER_ID_START));
    }

    #[test]
    fn malformed_strings_are_refused() {
        let (mut a, mut b) = pair();
        // "all" with a string of length 3 holding "ab" + NUL + garbage past it.
        let mut msg = Vec::new();
        msg.extend_from_slice(&7u32.to_ne_bytes());
        // Size 36, opcode 0.
        msg.extend_from_slice(&(36u32 << 16).to_ne_bytes());
        for w in [1u32, 2, 3, 4] {
            msg.extend_from_slice(&w.to_ne_bytes());
        }
        msg.extend_from_slice(b"a\0b\0");
        msg.extend_from_slice(&0u32.to_ne_bytes());
        msg.extend_from_slice(&0u32.to_ne_bytes());
        a.write(&msg).unwrap();
        a.flush().unwrap();
        b.read().unwrap();
        let mut map = Map::init(WL_MAP_CLIENT_SIDE);
        let err = b
            .demarshal(36, &mut map, &REQUESTS[0])
            .err()
            .expect("embedded nul");
        assert_eq!(err.raw_os_error(), Some(Errno::INVAL.raw_os_error()));
        assert_eq!(b.pending_input(), 0, "the bad message is consumed");
    }

    #[test]
    fn env_tokens() {
        assert!(check_env_token(Some("1"), "1"));
        assert!(check_env_token(Some("server,client"), "client"));
        assert!(check_env_token(Some(",,client,"), "client"));
        assert!(!check_env_token(Some("clientx"), "client"));
        assert!(!check_env_token(Some(""), "client"));
        assert!(!check_env_token(None, "client"));
    }

    #[test]
    fn many_fds_go_out_in_batches_of_max_fds_out() {
        let (mut a, mut b) = pair();
        let (r, _w) = rustix::pipe::pipe().unwrap();
        use std::os::fd::AsRawFd as _;
        for _ in 0..20 {
            let mut closure = closure_marshal(
                3,
                1,
                vec![
                    RawArgument::Fd(r.as_raw_fd()),
                    RawArgument::Fd(r.as_raw_fd()),
                    RawArgument::Uint(1),
                ],
                &REQUESTS[1],
            )
            .unwrap();
            closure_send(&mut closure, &mut a).unwrap();
        }
        a.flush().unwrap();
        assert_eq!(a.fds_out.fds.len(), 0);
        let mut map = Map::init(WL_MAP_CLIENT_SIDE);
        let mut got = 0;
        while got < 20 {
            b.read().unwrap();
            while b.pending_input() >= 8 {
                let (_, _, size) = header(&b);
                if b.pending_input() < size {
                    break;
                }
                b.demarshal(size, &mut map, &REQUESTS[1]).unwrap();
                got += 1;
            }
        }
        assert_eq!(b.fds_in.fds.len(), 0, "40 fds received, all consumed");
    }
}
