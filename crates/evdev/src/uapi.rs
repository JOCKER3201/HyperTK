// The evdev part of the Linux kernel input uapi, written from the Linux 7.3.4
// header include/uapi/linux/input.h (structures and ioctl numbers; the event
// codes are generated into event_codes.rs). Used as any userspace program
// uses this header (Linux-syscall-note).
//
// PORT: `input_event` keeps the kernel's `__kernel_ulong_t` seconds and microseconds layout.

use std::ffi::{c_ulong, c_void};
use std::os::fd::BorrowedFd;

use rustix::io::Errno;
use rustix::ioctl::{self, Direction, Ioctl, IoctlOutput, Opcode, opcode};

/// `struct input_event`, as the kernel lays it out for this target.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct RawInputEvent {
    pub sec: c_ulong,
    pub usec: c_ulong,
    pub type_: u16,
    pub code: u16,
    pub value: i32,
}

/// `struct input_id`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InputId {
    pub bustype: u16,
    pub vendor: u16,
    pub product: u16,
    pub version: u16,
}

/// `struct input_absinfo`.
#[repr(C)]
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct InputAbsinfo {
    pub value: i32,
    pub minimum: i32,
    pub maximum: i32,
    pub fuzz: i32,
    pub flat: i32,
    pub resolution: i32,
}

const E: u8 = b'E';

pub(crate) const EVIOCGVERSION: Opcode = opcode::read::<i32>(E, 0x01);
pub(crate) const EVIOCGID: Opcode = opcode::read::<InputId>(E, 0x02);
pub(crate) const EVIOCGREP: Opcode = opcode::read::<[u32; 2]>(E, 0x03);

pub(crate) const fn eviocgname(len: usize) -> Opcode {
    opcode::from_components(Direction::Read, E, 0x06, len)
}
pub(crate) const fn eviocgphys(len: usize) -> Opcode {
    opcode::from_components(Direction::Read, E, 0x07, len)
}
pub(crate) const fn eviocguniq(len: usize) -> Opcode {
    opcode::from_components(Direction::Read, E, 0x08, len)
}
pub(crate) const fn eviocgprop(len: usize) -> Opcode {
    opcode::from_components(Direction::Read, E, 0x09, len)
}
pub(crate) const fn eviocgmtslots(len: usize) -> Opcode {
    opcode::from_components(Direction::Read, E, 0x0a, len)
}
pub(crate) const fn eviocgkey(len: usize) -> Opcode {
    opcode::from_components(Direction::Read, E, 0x18, len)
}
pub(crate) const fn eviocgled(len: usize) -> Opcode {
    opcode::from_components(Direction::Read, E, 0x19, len)
}
pub(crate) const fn eviocgsnd(len: usize) -> Opcode {
    opcode::from_components(Direction::Read, E, 0x1a, len)
}
pub(crate) const fn eviocgsw(len: usize) -> Opcode {
    opcode::from_components(Direction::Read, E, 0x1b, len)
}
pub(crate) const fn eviocgbit(ev: u16, len: usize) -> Opcode {
    opcode::from_components(Direction::Read, E, 0x20 + ev as u8, len)
}
pub(crate) const fn eviocgabs(abs: u16) -> Opcode {
    opcode::read::<InputAbsinfo>(E, 0x40 + abs as u8)
}
pub(crate) const fn eviocsabs(abs: u16) -> Opcode {
    opcode::write::<InputAbsinfo>(E, 0xc0 + abs as u8)
}
pub(crate) const EVIOCGRAB: Opcode = opcode::write::<i32>(E, 0x90);
pub(crate) const EVIOCSCLOCKID: Opcode = opcode::write::<i32>(E, 0xa0);

/// An ioctl that passes a pointer to a buffer of `len` bytes.
#[derive(Clone, Copy)]
struct PtrRequest {
    opcode: Opcode,
    ptr: *mut c_void,
}

// SAFETY: every constructor below pairs the opcode with a buffer that is at
// least as large as the size the opcode encodes (or the size the request
// documents for variable-length reads).
unsafe impl Ioctl for PtrRequest {
    type Output = IoctlOutput;

    const IS_MUTATING: bool = true;

    fn opcode(&self) -> Opcode {
        self.opcode
    }

    fn as_ptr(&mut self) -> *mut c_void {
        self.ptr
    }

    unsafe fn output_from_ptr(out: IoctlOutput, _: *mut c_void) -> rustix::io::Result<IoctlOutput> {
        Ok(out)
    }
}

/// An ioctl whose argument is an integer passed by value (`EVIOCGRAB`).
#[derive(Clone, Copy)]
struct ValueRequest {
    opcode: Opcode,
    value: usize,
}

// SAFETY: the kernel interprets the argument as an integer, never as a pointer.
unsafe impl Ioctl for ValueRequest {
    type Output = IoctlOutput;

    const IS_MUTATING: bool = false;

    fn opcode(&self) -> Opcode {
        self.opcode
    }

    fn as_ptr(&mut self) -> *mut c_void {
        self.value as *mut c_void
    }

    unsafe fn output_from_ptr(out: IoctlOutput, _: *mut c_void) -> rustix::io::Result<IoctlOutput> {
        Ok(out)
    }
}

fn run<R: Ioctl<Output = IoctlOutput> + Copy>(
    fd: BorrowedFd<'_>,
    request: R,
) -> Result<IoctlOutput, Errno> {
    loop {
        // SAFETY: see the `Ioctl` impls; the buffers outlive the call.
        let r = unsafe { ioctl::ioctl(fd, request) };
        match r {
            Err(Errno::INTR) => continue,
            r => return r,
        }
    }
}

/// Reads into `buf` with a read request whose size is `buf`'s size in bytes.
pub(crate) fn read_bytes(
    fd: BorrowedFd<'_>,
    op: impl Fn(usize) -> Opcode,
    buf: &mut [u8],
) -> Result<usize, Errno> {
    let len = buf.len();
    let request = PtrRequest {
        opcode: op(len),
        ptr: buf.as_mut_ptr().cast(),
    };
    run(fd, request).map(|n| n.max(0) as usize)
}

/// Reads a bit array (`EVIOCGBIT`, `EVIOCGKEY`, ...) into `words`.
pub(crate) fn read_bits(
    fd: BorrowedFd<'_>,
    op: impl Fn(usize) -> Opcode,
    words: &mut [u64],
) -> Result<(), Errno> {
    let mut bytes = vec![0u8; words.len() * 8];
    let n = read_bytes(fd, op, &mut bytes)?;
    bytes.truncate(n.min(words.len() * 8));
    bytes.resize(words.len() * 8, 0);
    for (w, chunk) in words.iter_mut().zip(bytes.as_chunks::<8>().0) {
        // The kernel writes `unsigned long` arrays in native byte order; on
        // 32-bit targets two longs form one u64 in the same bit order.
        *w = u64::from_ne_bytes(*chunk);
        if cfg!(target_endian = "big") && size_of::<c_ulong>() == 4 {
            *w = w.rotate_left(32);
        }
    }
    Ok(())
}

/// Reads a fixed-size structure.
pub(crate) fn read_struct<T: Copy>(
    fd: BorrowedFd<'_>,
    opcode: Opcode,
    value: &mut T,
) -> Result<(), Errno> {
    let request = PtrRequest {
        opcode,
        ptr: (value as *mut T).cast(),
    };
    run(fd, request).map(|_| ())
}

/// Writes a fixed-size structure (`EVIOCSABS`, `EVIOCSCLOCKID`).
pub(crate) fn write_struct<T: Copy>(
    fd: BorrowedFd<'_>,
    opcode: Opcode,
    value: &T,
) -> Result<(), Errno> {
    let mut copy = *value;
    let request = PtrRequest {
        opcode,
        ptr: (&mut copy as *mut T).cast(),
    };
    run(fd, request).map(|_| ())
}

/// An ioctl with an integer argument passed by value.
pub(crate) fn write_value(fd: BorrowedFd<'_>, opcode: Opcode, value: usize) -> Result<(), Errno> {
    run(fd, ValueRequest { opcode, value }).map(|_| ())
}

/// `EVIOCGMTSLOTS`: the values of `code` for the first `values.len()` slots.
pub(crate) fn read_mt_slots(
    fd: BorrowedFd<'_>,
    code: u16,
    values: &mut [i32],
) -> Result<(), Errno> {
    let mut buf = vec![0i32; values.len() + 1];
    buf[0] = i32::from(code);
    let len = buf.len() * 4;
    let request = PtrRequest {
        opcode: eviocgmtslots(len),
        ptr: buf.as_mut_ptr().cast(),
    };
    run(fd, request)?;
    values.copy_from_slice(&buf[1..]);
    Ok(())
}
