//! HyperTK, no upstream counterpart: the evdev interface shared by
//! `switches.rs` and `gamepads.rs` (private), written from the kernel's
//! `include/uapi/linux/input.h` (`struct input_event`, the `EVIOC*`
//! requests) and `input-event-codes.h`. Constants are restated with the
//! names the headers give them (the uapi headers carry the
//! Linux-syscall-note: these are the user-space interface).
//!
//! The ioctls go through `rustix::ioctl` with the request numbers composed by
//! `rustix::ioctl::opcode` (the platform's `_IOC` layout); the unit tests
//! check them against the numbers of `input.h` on x86_64, as mpvbackground's
//! `ioctl_numbers_match_the_kernel_headers_on_x86_64` does.

use std::ffi::{c_long, c_ulong, c_void};
use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::Path;

use rustix::fs::{Mode, OFlags};
use rustix::ioctl::{Direction, Ioctl, IoctlOutput, Opcode, ioctl, opcode};

// include/uapi/linux/input-event-codes.h
pub(crate) const EV_SYN: u16 = 0x00;
pub(crate) const EV_KEY: u16 = 0x01;
pub(crate) const EV_ABS: u16 = 0x03;
pub(crate) const EV_SW: u16 = 0x05;
pub(crate) const EV_MAX: usize = 0x1f;
pub(crate) const KEY_MAX: usize = 0x2ff;
pub(crate) const ABS_MAX: usize = 0x3f;
pub(crate) const SW_MAX: usize = 0x10;
/// `SYN_REPORT`: the events of one device state change are complete.
pub(crate) const SYN_REPORT: u16 = 0;
/// `SYN_DROPPED`: the kernel's event buffer overflowed.
pub(crate) const SYN_DROPPED: u16 = 3;
pub(crate) const BTN_JOYSTICK: usize = 0x120;
pub(crate) const BTN_THUMBR: usize = 0x13e;

/// The size of the kernel's `struct input_event`: a `struct timeval` (two
/// `long`s) and `__u16 type`, `__u16 code`, `__s32 value`.
pub(crate) const INPUT_EVENT_SIZE: usize = 2 * size_of::<c_long>() + 8;

/// The size of `struct input_absinfo` (six `__s32`).
const ABSINFO_SIZE: usize = 24;

/// One `struct input_event` without its time stamp.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct InputEvent {
    pub(crate) kind: u16,
    pub(crate) code: u16,
    pub(crate) value: i32,
}

impl InputEvent {
    /// Decodes a record of [`INPUT_EVENT_SIZE`] bytes.
    pub(crate) fn parse(record: &[u8]) -> Option<InputEvent> {
        if record.len() < INPUT_EVENT_SIZE {
            return None;
        }
        let tail = &record[INPUT_EVENT_SIZE - 8..INPUT_EVENT_SIZE];
        Some(InputEvent {
            kind: u16::from_ne_bytes([tail[0], tail[1]]),
            code: u16::from_ne_bytes([tail[2], tail[3]]),
            value: i32::from_ne_bytes([tail[4], tail[5], tail[6], tail[7]]),
        })
    }

    /// The record the kernel would write (time stamp zero; tests).
    #[cfg(test)]
    pub(crate) fn encode(&self) -> Vec<u8> {
        let mut bytes = vec![0u8; INPUT_EVENT_SIZE - 8];
        bytes.extend_from_slice(&self.kind.to_ne_bytes());
        bytes.extend_from_slice(&self.code.to_ne_bytes());
        bytes.extend_from_slice(&self.value.to_ne_bytes());
        bytes
    }
}

/// The events one read of a descriptor gave, and why reading stopped.
#[derive(Debug)]
pub(crate) struct Drained {
    /// Every complete event read.
    pub(crate) events: Vec<InputEvent>,
    /// `Some` when the descriptor is finished or unusable: end of file
    /// (`UnexpectedEof`) or a failure such as `ENODEV` (the device went
    /// away). `None`: nothing more to read for now.
    pub(crate) failure: Option<io::Error>,
}

/// Reads everything pending from `fd` (non-blocking). `carry` keeps the
/// bytes of an incomplete record between calls (a stream socket may split
/// one; the kernel's event devices never do).
pub(crate) fn drain(fd: BorrowedFd<'_>, carry: &mut Vec<u8>) -> Drained {
    const BATCH: usize = 64;
    let mut buffer = [0u8; INPUT_EVENT_SIZE * BATCH];
    let mut events = Vec::new();
    let failure = loop {
        match rustix::io::read(fd, &mut buffer[..]) {
            Ok(0) => break Some(io::Error::from(io::ErrorKind::UnexpectedEof)),
            Ok(count) => {
                carry.extend_from_slice(&buffer[..count]);
                let whole = carry.len() / INPUT_EVENT_SIZE * INPUT_EVENT_SIZE;
                let (records, _) = carry[..whole].as_chunks::<INPUT_EVENT_SIZE>();
                events.extend(
                    records
                        .iter()
                        .filter_map(|record| InputEvent::parse(record)),
                );
                carry.drain(..whole);
            }
            Err(rustix::io::Errno::AGAIN) => break None,
            Err(rustix::io::Errno::INTR) => {}
            Err(errno) => break Some(io::Error::from(errno)),
        }
    };
    Drained { events, failure }
}

/// `ENODEV`: the device was unplugged.
pub(crate) fn is_device_gone(error: &io::Error) -> bool {
    error.raw_os_error() == Some(rustix::io::Errno::NODEV.raw_os_error())
}

/// Opens an event device read-only, non-blocking and close-on-exec.
pub(crate) fn open_event_device(path: &Path) -> io::Result<OwnedFd> {
    Ok(rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )?)
}

// ---------------------------------------------------------------------------
// ioctls
// ---------------------------------------------------------------------------

/// `EVIOCGBIT(ev, len)`: the code bitmap of event type `ev` (0: the
/// supported event types).
pub(crate) fn eviocgbit(ev: u16, len: usize) -> Opcode {
    opcode::from_components(Direction::Read, b'E', 0x20 + ev as u8, len)
}

/// `EVIOCGABS(abs)`: `struct input_absinfo` of the axis.
pub(crate) fn eviocgabs(axis: u16) -> Opcode {
    opcode::from_components(Direction::Read, b'E', 0x40 + axis as u8, ABSINFO_SIZE)
}

/// `EVIOCGNAME(len)`: the device name.
pub(crate) fn eviocgname(len: usize) -> Opcode {
    opcode::from_components(Direction::Read, b'E', 0x06, len)
}

/// `EVIOCGSW(len)`: the switch states, one bit each.
pub(crate) fn eviocgsw(len: usize) -> Opcode {
    opcode::from_components(Direction::Read, b'E', 0x1b, len)
}

/// A read-direction request whose size is the length of the buffer.
struct ReadInto<'a> {
    opcode: Opcode,
    buffer: &'a mut [u8],
}

// SAFETY: every `ReadInto` is built by `read_into` below with an opcode whose
// size field is the length of `buffer` and whose direction is read, so the
// kernel writes at most `buffer.len()` bytes through the pointer and returns
// nothing else; the output is `()`.
unsafe impl Ioctl for ReadInto<'_> {
    type Output = ();
    const IS_MUTATING: bool = true;

    fn opcode(&self) -> Opcode {
        self.opcode
    }

    fn as_ptr(&mut self) -> *mut c_void {
        self.buffer.as_mut_ptr().cast()
    }

    unsafe fn output_from_ptr(_: IoctlOutput, _: *mut c_void) -> rustix::io::Result<()> {
        Ok(())
    }
}

/// Runs a read-direction request `opcode` (its size field must be
/// `buffer.len()`: the `eviocg*` functions make it so).
fn read_into(fd: BorrowedFd<'_>, opcode: Opcode, buffer: &mut [u8]) -> io::Result<()> {
    // SAFETY: the opcodes this module passes come from the `eviocg*`
    // functions, which put the buffer's length (or, for `EVIOCGABS`, the
    // 24 bytes of `input_absinfo` the callers allocate) in the size field of
    // a read-direction request; `ReadInto` explains the rest.
    unsafe { ioctl(fd, ReadInto { opcode, buffer }) }.map_err(io::Error::from)
}

/// The bitmap of the event types the device supports.
pub(crate) fn event_types(fd: BorrowedFd<'_>) -> io::Result<[u8; EV_MAX / 8 + 1]> {
    let mut bits = [0u8; EV_MAX / 8 + 1];
    read_into(fd, eviocgbit(0, bits.len()), &mut bits)?;
    Ok(bits)
}

/// The bitmap of the codes of event type `ev` (`buffer.len()` bytes).
pub(crate) fn code_bits(fd: BorrowedFd<'_>, ev: u16, buffer: &mut [u8]) -> io::Result<()> {
    read_into(fd, eviocgbit(ev, buffer.len()), buffer)
}

/// `struct input_absinfo`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) struct AbsInfo {
    pub(crate) value: i32,
    pub(crate) minimum: i32,
    pub(crate) maximum: i32,
    pub(crate) flat: i32,
}

/// The range and current value of an absolute axis.
pub(crate) fn abs_info(fd: BorrowedFd<'_>, axis: u16) -> io::Result<AbsInfo> {
    let mut bytes = [0u8; ABSINFO_SIZE];
    read_into(fd, eviocgabs(axis), &mut bytes)?;
    let field = |index: usize| {
        i32::from_ne_bytes([
            bytes[index * 4],
            bytes[index * 4 + 1],
            bytes[index * 4 + 2],
            bytes[index * 4 + 3],
        ])
    };
    // struct input_absinfo { value, minimum, maximum, fuzz, flat, resolution }
    Ok(AbsInfo {
        value: field(0),
        minimum: field(1),
        maximum: field(2),
        flat: field(4),
    })
}

/// The device's name.
pub(crate) fn device_name(fd: BorrowedFd<'_>) -> io::Result<String> {
    let mut bytes = [0u8; 256];
    read_into(fd, eviocgname(bytes.len()), &mut bytes)?;
    let end = bytes
        .iter()
        .position(|&byte| byte == 0)
        .unwrap_or(bytes.len());
    Ok(String::from_utf8_lossy(&bytes[..end]).into_owned())
}

/// The state of switch `code` (`EVIOCGSW`).
pub(crate) fn switch_state(fd: impl AsFd, code: u16) -> io::Result<bool> {
    let mut bits = [0u8; SW_MAX / 8 + 1];
    read_into(fd.as_fd(), eviocgsw(bits.len()), &mut bits)?;
    Ok(bit_is_set(&bits, usize::from(code)))
}

// ---------------------------------------------------------------------------
// Bitmaps
// ---------------------------------------------------------------------------

/// Bit `bit` of a little-endian bitmap as `EVIOCGBIT` returns it.
pub(crate) fn bit_is_set(bits: &[u8], bit: usize) -> bool {
    bits.get(bit / 8)
        .is_some_and(|byte| byte & (1 << (bit % 8)) != 0)
}

/// Whether any bit in `low..=high` is set.
pub(crate) fn any_bit_set(bits: &[u8], low: usize, high: usize) -> bool {
    (low..=high).any(|bit| bit_is_set(bits, bit))
}

/// Parses a sysfs capability bitmap
/// (`/sys/class/input/eventN/device/capabilities/*`): hexadecimal
/// `unsigned long` words separated by spaces, the most significant word
/// first; returns the little-endian bitmap in `EVIOCGBIT` layout.
pub(crate) fn parse_sysfs_bitmap(text: &str) -> Option<Vec<u8>> {
    let word_bytes = size_of::<c_ulong>();
    let mut words = text
        .split_whitespace()
        .map(|word| u64::from_str_radix(word, 16).ok())
        .collect::<Option<Vec<_>>>()?;
    words.reverse();
    Some(
        words
            .into_iter()
            .flat_map(|word| word.to_le_bytes().into_iter().take(word_bytes))
            .collect(),
    )
}

/// `eventN` names only.
pub(crate) fn is_event_node_name(name: &str) -> bool {
    name.strip_prefix("event").is_some_and(|digits| {
        !digits.is_empty() && digits.bytes().all(|byte| byte.is_ascii_digit())
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn requests_match_the_kernel_headers_on_x86_64() {
        // include/uapi/linux/input.h: EVIOCGVERSION is _IOR('E', 0x01, int),
        // EVIOCGNAME(len) _IOC(_IOC_READ, 'E', 0x06, len), EVIOCGSW(len)
        // _IOC(_IOC_READ, 'E', 0x1b, len), EVIOCGBIT(ev, len)
        // _IOC(_IOC_READ, 'E', 0x20 + (ev), len), EVIOCGABS(abs)
        // _IOR('E', 0x40 + (abs), struct input_absinfo).
        let numbers = [
            (opcode::read::<i32>(b'E', 0x01) as u32, 0x8004_4501),
            (opcode::read::<[u8; 8]>(b'E', 0x02) as u32, 0x8008_4502),
            (eviocgname(256) as u32, 0x8100_4506),
            (eviocgsw(8) as u32, 0x8008_451b),
            (eviocgabs(0) as u32, 0x8018_4540),
            (eviocgabs(0x10) as u32, 0x8018_4550),
            (eviocgbit(0, 4) as u32, 0x8004_4520),
            (eviocgbit(EV_KEY, KEY_MAX / 8 + 1) as u32, 0x8060_4521),
            (eviocgbit(EV_ABS, ABS_MAX / 8 + 1) as u32, 0x8008_4523),
            (eviocgbit(EV_SW, 4) as u32, 0x8004_4525),
        ];
        // The numbers are those of the generic _IOC layout (x86_64, aarch64,
        // riscv64); other layouts (mips, powerpc) differ.
        if cfg!(any(
            target_arch = "x86_64",
            target_arch = "aarch64",
            target_arch = "riscv64"
        )) {
            for (index, (got, want)) in numbers.into_iter().enumerate() {
                assert_eq!(got, want, "request {index}");
            }
        }
    }

    #[test]
    fn input_event_has_the_kernel_layout() {
        // struct input_event { struct timeval time; __u16 type, code; __s32
        // value; }: 24 bytes with a 64-bit timeval.
        if cfg!(target_pointer_width = "64") {
            assert_eq!(INPUT_EVENT_SIZE, 24);
        }
        let event = InputEvent {
            kind: EV_SW,
            code: 1,
            value: -1,
        };
        let bytes = event.encode();
        assert_eq!(bytes.len(), INPUT_EVENT_SIZE);
        assert_eq!(InputEvent::parse(&bytes), Some(event));
        assert_eq!(InputEvent::parse(&bytes[1..]), None);
    }

    fn bits_with(set: &[usize], len: usize) -> Vec<u8> {
        let mut bits = vec![0u8; len];
        for &bit in set {
            bits[bit / 8] |= 1 << (bit % 8);
        }
        bits
    }

    #[test]
    fn bit_tests() {
        let bits = bits_with(&[0, 7, 8, 0x130], 0x300 / 8);
        for set in [0, 7, 8, 0x130] {
            assert!(bit_is_set(&bits, set), "{set}");
        }
        for clear in [1, 6, 9, 0x12f, 0x131] {
            assert!(!bit_is_set(&bits, clear), "{clear}");
        }
        assert!(!bit_is_set(&bits, 100_000), "out of range is clear");
        assert!(any_bit_set(&bits, 0x120, 0x13e));
        assert!(!any_bit_set(&bits, 0x120, 0x12f));
    }

    #[test]
    fn sysfs_bitmaps() {
        // Word 2 has bit 17 set: bit 128 + 17 on 64-bit longs.
        let bytes = parse_sysfs_bitmap("20000 0 0\n").unwrap();
        if size_of::<c_ulong>() == 8 {
            assert!(bit_is_set(&bytes, 145));
            assert!(!bit_is_set(&bytes, 144));
            assert_eq!(bytes.len(), 24);
        }
        // The least significant word is last: "2" is bit 1.
        let bytes = parse_sysfs_bitmap("2").unwrap();
        assert!(bit_is_set(&bytes, 1));
        assert!(!bit_is_set(&bytes, 0));
        let bytes = parse_sysfs_bitmap("3e000b00000000 0 0 0").unwrap();
        assert!(!bit_is_set(&bytes, 0));
        assert_eq!(parse_sysfs_bitmap("zz"), None);
        assert_eq!(parse_sysfs_bitmap("").unwrap().len(), 0);
    }

    #[test]
    fn event_node_names() {
        assert!(is_event_node_name("event0"));
        assert!(is_event_node_name("event123"));
        assert!(!is_event_node_name("event"));
        assert!(!is_event_node_name("mouse0"));
        assert!(!is_event_node_name("js0"));
        assert!(!is_event_node_name("event1x"));
        assert!(!is_event_node_name("by-id"));
    }

    #[test]
    fn a_gone_device_is_enodev() {
        assert!(is_device_gone(&io::Error::from_raw_os_error(19)));
        assert!(!is_device_gone(&io::Error::from_raw_os_error(13)));
    }
}
