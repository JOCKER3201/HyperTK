// HyperTK porting idiom, no upstream counterpart: an in-process simulated
// evdev device, the test-side stand-in for libevdev-uinput (libevdev 1.13.7,
// MIT, libevdev/libevdev-uinput.c; see LICENSES/libevdev-MIT.txt) and for
// the kernel's input core, uinput and evdev client buffers, so tests never
// touch /dev/uinput or real devices.
//
// A `SimDevice` is the kernel side of one input device: what
// `libevdev_uinput_create_from_device` hands to uinput, the input core's
// state and filtering, and the evdev node. Every `open()` is one evdev
// client (one open file description) with its own buffer, clock, grab and
// revocation. The fd a client hands out is one end of a socket pair that is
// readable while the client has a complete packet buffered, so it can sit in
// an epoll set; `Evdev` recognizes it and serves its reads and ioctls
// in-process. Closing every copy of that fd closes the client, as closing
// an evdev fd does.
//
// The behavior follows the kernel's documented interfaces (the input and
// uinput documentation, the evdev ioctl semantics and libevdev's
// expectations of them); no kernel code is translated:
// - uinput registers the name (at most 79 bytes), the ids, the properties,
//   the event types and codes, and the full axis information; there is no
//   phys or uniq, the driver version is EV_VERSION, KEY_RESERVED is never
//   enabled, codes of types that are not enabled are cleared, a device with
//   EV_REP gets the default repeat delay and period (250 ms, 33 ms), and a
//   device with ABS_MT_SLOT gets multitouch slots whose tracking ids are -1.
// - The input core drops events of types the device does not have and of
//   codes it does not have (key, relative, absolute, misc, switch, LED and
//   sound codes); key, switch and LED events pass only when they change the
//   state (key value 2, autorepeat, always passes), sound events always pass
//   and update the state, relative events with value 0 are dropped, repeat
//   events pass when they change the delay or period; absolute values pass
//   through the fuzz filter (a change within half the fuzz is dropped, one
//   within the fuzz moves a quarter of the way, one within twice the fuzz
//   moves half of the way) and are dropped when unchanged; ABS_MT_SLOT only
//   selects the slot and is reported lazily, right before the next
//   multitouch event of a different slot than the last reported one; per
//   slot values are filtered per slot.
// - Events are collected per frame and passed to the evdev clients at
//   SYN_REPORT (a report with nothing in it is not passed); a frame that
//   outgrows the device's packet estimate is passed early with a SYN_REPORT
//   appended.
// - Each evdev client buffer holds 8 packets of the estimated packet size
//   (at least 64 events, rounded up to a power of two); events are readable
//   once their packet is complete; when the buffer overflows everything but
//   the newest event is dropped and a SYN_DROPPED takes its place.
// - The sysrq input filter, documented with the magic SysRq key, sits
//   between the input core and the evdev clients of every device that is
//   not grabbed (a grab bypasses input filters): while an Alt key is down,
//   pressing SysRq starts a sysrq sequence. The filter then releases the
//   Alt key towards the clients and swallows every key event until SysRq is
//   released. If no other key was pressed in between (which would have run
//   a sysrq action), it then injects a plain Alt+SysRq press and release
//   (alt down, sysrq down, sysrq up, alt up), so the combination still
//   reaches applications as a key stroke. The injected events pass the
//   input core like any other event but not the filter again.
// - EVIOCGKEY/EVIOCGLED/EVIOCGSND/EVIOCGSW remove pending events of that
//   type from the client's buffer; EVIOCSCLOCKID with a different clock
//   replaces a non-empty buffer with a SYN_DROPPED; EVIOCSABS cannot change
//   ABS_MT_SLOT; EVIOCGRAB is exclusive per device; EVIOCREVOKE makes every
//   later read, write and ioctl of that client fail with ENODEV.
//
// PORT: the packet-size estimate follows the documented intent (one event per axis, per contact for multitouch axes, plus room for keys); it is not guaranteed to match the kernel's number exactly.
// PORT: the kernel's software autorepeat timer (value 2 key events while a key is held) is not simulated.
// PORT: events the input core passes to the device itself (LED, sound, force feedback writes) are not reported anywhere else.
// PORT: uinput's validation of axis ranges and slot counts is not simulated; every description creates a device.
// PORT: a read from a client without a complete packet fails with EAGAIN even when the fd is in blocking mode.
// PORT: the sysrq filter runs no sysrq actions, is always enabled (as with any nonzero kernel.sysrq setting) and injects synchronously where the kernel defers the injection to a work item; the Alt key it released counts as released, so pressing SysRq again while Alt is still physically held passes as a plain SysRq.

use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd, RawFd};
use std::os::unix::net::UnixStream;
use std::rc::{Rc, Weak};

use rustix::io::Errno;

use crate::event_codes::*;
use crate::libevdev::{CLOCK_BOOTTIME, CLOCK_MONOTONIC, CLOCK_REALTIME, Evdev, InputEvent};
use crate::libevdev_int::{bit_is_set, clear_bit, nlongs, set_bit, set_bit_state};
use crate::uapi::{InputAbsinfo, InputId};

/// First and last per-slot value of the input core (ABS_MT_TOUCH_MAJOR to
/// ABS_MT_TOOL_Y).
const ABS_MT_FIRST: u16 = ABS_MT_TOUCH_MAJOR;
const ABS_MT_LAST: u16 = ABS_MT_TOOL_Y;
const MT_VALUES: usize = (ABS_MT_LAST - ABS_MT_FIRST + 1) as usize;

/// uinput's name buffer (`UINPUT_MAX_NAME_SIZE`), including the NUL.
const UINPUT_MAX_NAME_SIZE: usize = 80;
/// Packets an evdev client buffer holds.
const EVDEV_BUF_PACKETS: usize = 8;
/// Smallest evdev client buffer, in events.
const EVDEV_MIN_BUFFER_SIZE: usize = 64;
/// The default software repeat of a device with EV_REP.
const DEFAULT_REP_DELAY: i32 = 250;
const DEFAULT_REP_PERIOD: i32 = 33;

thread_local! {
    /// Open simulated clients by the (device, inode) identity of their fd.
    static REGISTRY: RefCell<HashMap<(u64, u64), Weak<SimClient>>> = RefCell::new(HashMap::new());
}

fn now(clockid: i32) -> (i64, i64) {
    use rustix::time::{ClockId, clock_gettime};
    let id = match clockid {
        CLOCK_MONOTONIC => ClockId::Monotonic,
        CLOCK_BOOTTIME => ClockId::Boottime,
        _ => ClockId::Realtime,
    };
    let ts = clock_gettime(id);
    (ts.tv_sec, ts.tv_nsec / 1000)
}

/// The time of one event batch on every client clock, read once so that
/// every client of a device stamps the same batch with the same instant
/// (each on the clock it selected with `EVIOCSCLOCKID`).
struct BatchTime {
    realtime: (i64, i64),
    monotonic: (i64, i64),
    boottime: (i64, i64),
}

impl BatchTime {
    fn now() -> Self {
        Self {
            monotonic: now(CLOCK_MONOTONIC),
            realtime: now(CLOCK_REALTIME),
            boottime: now(CLOCK_BOOTTIME),
        }
    }

    fn get(&self, clockid: i32) -> (i64, i64) {
        match clockid {
            CLOCK_MONOTONIC => self.monotonic,
            CLOCK_BOOTTIME => self.boottime,
            _ => self.realtime,
        }
    }
}

/// Finds the simulated client behind `fd`, if it is one.
pub(crate) fn lookup(fd: BorrowedFd<'_>, raw: RawFd) -> Option<SimHandle> {
    let st = rustix::fs::fstat(fd).ok()?;
    if rustix::fs::FileType::from_raw_mode(st.st_mode) != rustix::fs::FileType::Socket {
        return None;
    }
    let key = (st.st_dev as u64, st.st_ino as u64);
    let client = REGISTRY.with(|r| r.borrow().get(&key).and_then(Weak::upgrade))?;
    if !client.is_open() {
        return None;
    }
    Some(SimHandle { client, fd: raw })
}

/// Discards the packets a simulated client has buffered, as libinput's `evdev_drain_fd()` does on a real evdev node
/// (a `read(2)` loop that stops at the first short read). Returns `false` when `fd` is not a simulated client.
pub fn drain_fd(fd: BorrowedFd<'_>) -> bool {
    use std::os::fd::AsRawFd;
    let Some(handle) = lookup(fd, fd.as_raw_fd()) else {
        return false;
    };
    let mut buf = [InputEvent::new(0, 0, 0, 0, 0); 24];
    while matches!(handle.read(&mut buf), Ok(n) if n == buf.len()) {
        // discard all pending events
    }
    true
}

/// `EVIOCREVOKE` on a simulated client's fd: `arg` must be 0. Later reads,
/// writes and ioctls of that client fail with ENODEV and its grab is
/// released. ENOTTY for an fd that is not a simulated client.
pub fn revoke(fd: BorrowedFd<'_>, arg: usize) -> Result<(), Errno> {
    use std::os::fd::AsRawFd;
    let Some(handle) = lookup(fd, fd.as_raw_fd()) else {
        return Err(Errno::NOTTY);
    };
    handle.check()?;
    if arg != 0 {
        return Err(Errno::INVAL);
    }
    let client = &handle.client;
    client.revoked.set(true);
    if let Some(d) = handle.device() {
        let mine = d
            .grab
            .borrow()
            .upgrade()
            .is_some_and(|g| Rc::ptr_eq(&g, client));
        if mine {
            *d.grab.borrow_mut() = Weak::new();
        }
    }
    // poll reports the revoked fd (EPOLLHUP | EPOLLERR)
    client.signal();
    Ok(())
}

/// Per-slot multitouch state of the input core.
struct Mt {
    num_slots: i32,
    slot: i32,
    slots: Vec<[i32; MT_VALUES]>,
}

/// The kernel's `struct input_dev` as far as evdev clients can observe it.
struct InputDev {
    name: String,
    id: InputId,
    propbit: [u64; nlongs(INPUT_PROP_CNT as usize)],
    evbit: [u64; nlongs(EV_CNT as usize)],
    /// Code bits by event type (KEY, REL, ABS, MSC, LED, SND, FF, SW).
    codebits: Vec<Vec<u64>>,
    key: [u64; nlongs(KEY_CNT as usize)],
    led: [u64; nlongs(LED_CNT as usize)],
    snd: [u64; nlongs(SND_CNT as usize)],
    sw: [u64; nlongs(SW_CNT as usize)],
    absinfo: [InputAbsinfo; ABS_CNT as usize],
    rep: [i32; REP_CNT as usize],
    mt: Option<Mt>,
    hint_events_per_packet: usize,
    max_vals: usize,
    /// The values of the current frame.
    vals: Vec<(u16, u16, i32)>,
}

fn code_cnt(type_: u16) -> Option<usize> {
    Some(match type_ {
        EV_KEY => KEY_CNT,
        EV_REL => REL_CNT,
        EV_ABS => ABS_CNT,
        EV_MSC => MSC_CNT,
        EV_LED => LED_CNT,
        EV_SND => SND_CNT,
        EV_FF => FF_CNT,
        EV_SW => SW_CNT,
        _ => return None,
    } as usize)
}

impl InputDev {
    fn has_type(&self, type_: u16) -> bool {
        type_ <= EV_MAX && bit_is_set(&self.evbit, type_ as usize)
    }

    fn has_code(&self, type_: u16, code: u16) -> bool {
        match code_cnt(type_) {
            Some(cnt) => {
                (code as usize) < cnt && bit_is_set(&self.codebits[type_ as usize], code as usize)
            }
            None => false,
        }
    }

    fn is_mt_value(code: u16) -> bool {
        (ABS_MT_FIRST..=ABS_MT_LAST).contains(&code)
    }

    fn is_mt_axis(code: u16) -> bool {
        code == ABS_MT_SLOT || Self::is_mt_value(code)
    }

    /// An estimate of the events one frame of this device can carry.
    fn estimate_events_per_packet(&self) -> usize {
        // How many contacts a frame can describe.
        let contacts = if let Some(mt) = &self.mt {
            mt.num_slots.max(0) as usize
        } else if self.has_code(EV_ABS, ABS_MT_TRACKING_ID) {
            let range = self.absinfo[ABS_MT_TRACKING_ID as usize].maximum as i64
                - self.absinfo[ABS_MT_TRACKING_ID as usize].minimum as i64
                + 1;
            range.clamp(2, 32) as usize
        } else if self.has_code(EV_ABS, ABS_MT_POSITION_X) {
            2
        } else {
            0
        };

        // A contact separator per contact plus the report itself.
        let mut events = contacts + 1;
        if self.has_type(EV_ABS) {
            for code in 0..ABS_CNT {
                if self.has_code(EV_ABS, code) {
                    events += if Self::is_mt_axis(code) { contacts } else { 1 };
                }
            }
        }
        if self.has_type(EV_REL) {
            events += (0..REL_CNT).filter(|&c| self.has_code(EV_REL, c)).count();
        }
        // Room for buttons and misc events.
        events + 7
    }

    fn client_buffer_size(&self) -> usize {
        (self.hint_events_per_packet * EVDEV_BUF_PACKETS)
            .max(EVDEV_MIN_BUFFER_SIZE)
            .next_power_of_two()
    }

    /// The fuzz filter of absolute axes.
    fn defuzz(value: i32, old: i32, fuzz: i32) -> i32 {
        if fuzz != 0 {
            let (value, old, fuzz) = (value as i64, old as i64, fuzz as i64);
            let within = |range: i64| value > old - range && value < old + range;
            let result = if within(fuzz / 2) {
                old
            } else if within(fuzz) {
                (old * 3 + value) / 4
            } else if within(fuzz * 2) {
                (old + value) / 2
            } else {
                value
            };
            return result as i32;
        }
        value
    }
}

/// The state of the sysrq input filter of one device.
#[derive(Default)]
struct SysrqFilter {
    /// The Alt keys the clients currently see as down (left, right).
    alt: [bool; 2],
    /// A sysrq sequence is running: Alt was released towards the clients and
    /// key events are swallowed until SysRq is released.
    active: Option<SysrqSequence>,
}

/// A running sysrq sequence.
#[derive(Clone, Copy)]
struct SysrqSequence {
    /// The Alt key that started the sequence.
    alt: u16,
    /// No other key was pressed: Alt+SysRq is injected when SysRq is released.
    reinject: bool,
}

impl SysrqFilter {
    /// Filters one batch: returns the events the clients get and appends the
    /// events to inject into the input core afterwards to `inject`.
    fn filter(
        &mut self,
        vals: &[(u16, u16, i32)],
        inject: &mut Vec<(u16, u16, i32)>,
    ) -> Vec<(u16, u16, i32)> {
        vals.iter()
            .copied()
            .filter(|&ev| self.keep(ev, inject))
            .collect()
    }

    fn held_alt(&self) -> Option<u16> {
        match self.alt {
            [true, _] => Some(KEY_LEFTALT),
            [false, true] => Some(KEY_RIGHTALT),
            [false, false] => None,
        }
    }

    fn keep(
        &mut self,
        (type_, code, value): (u16, u16, i32),
        inject: &mut Vec<(u16, u16, i32)>,
    ) -> bool {
        if type_ != EV_KEY {
            return true;
        }
        let is_alt = matches!(code, KEY_LEFTALT | KEY_RIGHTALT);
        match self.active.as_mut() {
            None => {
                if is_alt {
                    if value != 2 {
                        self.alt[usize::from(code == KEY_RIGHTALT)] = value != 0;
                    }
                    true
                } else if code == KEY_SYSRQ
                    && value == 1
                    && let Some(alt) = self.held_alt()
                {
                    for (held, key) in self.alt.iter_mut().zip([KEY_LEFTALT, KEY_RIGHTALT]) {
                        if std::mem::take(held) {
                            inject.push((EV_KEY, key, 0));
                        }
                    }
                    inject.push((EV_SYN, SYN_REPORT, 0));
                    self.active = Some(SysrqSequence {
                        alt,
                        reinject: true,
                    });
                    false
                } else {
                    true
                }
            }
            Some(seq) => {
                if code == KEY_SYSRQ {
                    if value == 0 {
                        let seq = *seq;
                        self.active = None;
                        if seq.reinject {
                            inject.extend([
                                (EV_KEY, seq.alt, 1),
                                (EV_KEY, KEY_SYSRQ, 1),
                                (EV_SYN, SYN_REPORT, 0),
                                (EV_KEY, KEY_SYSRQ, 0),
                                (EV_KEY, seq.alt, 0),
                                (EV_SYN, SYN_REPORT, 0),
                            ]);
                        }
                    }
                } else if value == 1 && !is_alt {
                    // The key selects a sysrq action (not simulated).
                    seq.reinject = false;
                }
                false
            }
        }
    }
}

/// What the input core does with one event.
#[derive(Clone, Copy, Default)]
struct Disposition {
    pass: bool,
    slot: bool,
    flush: bool,
}

/// The kernel side of a simulated device.
struct SimInner {
    dev: RefCell<InputDev>,
    clients: RefCell<Vec<Rc<SimClient>>>,
    grab: RefCell<Weak<SimClient>>,
    /// A buffer size forced with `set_buffer_size`.
    buffer_size_override: Cell<Option<usize>>,
    sysrq: RefCell<SysrqFilter>,
    /// The sysrq filter is injecting events, which do not pass it again.
    sysrq_injecting: Cell<bool>,
}

impl Drop for SimInner {
    /// The device goes away (`uinput` destroyed): every evdev node reports a hangup, so each client's fd becomes
    /// readable and its reads fail with ENODEV, as the kernel's `evdev_hangup` does.
    fn drop(&mut self) {
        for client in self.clients.get_mut().iter() {
            client.signal();
        }
    }
}

/// One open file description of a simulated device.
pub(crate) struct SimClient {
    device: Weak<SimInner>,
    buffer: RefCell<VecDeque<InputEvent>>,
    /// Number of events at the front of `buffer` that belong to complete
    /// packets (the kernel's packet_head).
    packet_len: Cell<usize>,
    bufsize: Cell<usize>,
    clk: Cell<i32>,
    revoked: Cell<bool>,
    /// Writes the readiness byte; HUP once every copy of the fd handed out
    /// is closed.
    signal_tx: UnixStream,
    signaled: Cell<bool>,
}

impl SimClient {
    /// Whether the fd handed out is still open somewhere.
    fn is_open(&self) -> bool {
        let mut fds = [rustix::event::PollFd::new(
            &self.signal_tx,
            rustix::event::PollFlags::empty(),
        )];
        let zero = rustix::time::Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        match rustix::event::poll(&mut fds, Some(&zero)) {
            Ok(_) => !fds[0]
                .revents()
                .intersects(rustix::event::PollFlags::HUP | rustix::event::PollFlags::ERR),
            Err(_) => false,
        }
    }

    /// Makes the fd readable.
    fn signal(&self) {
        if !self.signaled.get() {
            let _ = rustix::net::send(&self.signal_tx, &[1], rustix::net::SendFlags::NOSIGNAL);
            self.signaled.set(true);
        }
    }

    /// Makes the fd unreadable again once nothing is readable.
    fn unsignal_if_idle(&self, fd: RawFd) {
        if self.signaled.get() && self.packet_len.get() == 0 && !self.revoked.get() {
            // SAFETY: `fd` is the client's fd that the `Evdev` was given;
            // its owner keeps it open while the `Evdev` uses it.
            let fd = unsafe { BorrowedFd::borrow_raw(fd) };
            let mut byte = [0u8; 1];
            let _ = rustix::net::recv(fd, &mut byte, rustix::net::RecvFlags::DONTWAIT);
            self.signaled.set(false);
        }
    }

    /// The evdev handler passing one event into the client buffer.
    fn pass_event(&self, ev: InputEvent) {
        let mut buf = self.buffer.borrow_mut(); // leaf
        if ev.type_ == EV_SYN && ev.code == SYN_REPORT && self.packet_len.get() == buf.len() {
            // drop empty SYN_REPORT
            return;
        }
        buf.push_back(ev);
        if buf.len() >= self.bufsize.get() {
            // The buffer is full: keep the newest event behind a SYN_DROPPED
            // and stop reporting the partial packet.
            let newest = buf.pop_back().unwrap_or(ev);
            buf.clear();
            buf.push_back(InputEvent::new(
                newest.input_event_sec,
                newest.input_event_usec,
                EV_SYN,
                SYN_DROPPED,
                0,
            ));
            buf.push_back(newest);
            self.packet_len.set(0);
        }
        if ev.type_ == EV_SYN && ev.code == SYN_REPORT {
            self.packet_len.set(buf.len());
            drop(buf);
            self.signal();
        }
    }

    /// Removes pending events of `type_`, and the reports they leave empty
    /// (a report at the very front is kept).
    fn flush_type(&self, type_: u16) {
        let mut buf = self.buffer.borrow_mut(); // leaf
        let readable = self.packet_len.get();
        let mut kept: VecDeque<InputEvent> = VecDeque::with_capacity(buf.len());
        let mut since_report = 1usize;
        for ev in buf.iter().take(readable) {
            let is_report = ev.type_ == EV_SYN && ev.code == SYN_REPORT;
            if ev.type_ == type_ {
                continue;
            }
            if is_report && since_report == 0 {
                continue;
            }
            kept.push_back(*ev);
            since_report += 1;
            if is_report {
                since_report = 0;
            }
        }
        let new_readable = kept.len();
        kept.extend(buf.iter().skip(readable).filter(|e| e.type_ != type_));
        *buf = kept;
        self.packet_len.set(new_readable);
    }

    /// Replaces a non-empty buffer with a SYN_DROPPED (readable after the
    /// next report).
    fn queue_syn_dropped(&self) {
        let mut buf = self.buffer.borrow_mut(); // leaf
        if buf.is_empty() {
            return;
        }
        buf.clear();
        self.packet_len.set(0);
        let (sec, usec) = now(self.clk.get());
        buf.push_back(InputEvent::new(sec, usec, EV_SYN, SYN_DROPPED, 0));
    }
}

/// A simulated evdev device: the in-process counterpart of a uinput device
/// created with `libevdev_uinput_create_from_device`.
#[derive(Clone)]
pub struct SimDevice {
    inner: Rc<SimInner>,
}

impl SimDevice {
    /// Creates a simulated device from `dev` (typically built with
    /// `Evdev::new()` and the `enable_*`/`set_*` calls), registering what
    /// `libevdev_uinput_create_from_device` hands to uinput.
    pub fn create_from_device(dev: &Evdev) -> SimDevice {
        let mut name = dev.get_name().as_bytes().to_vec();
        name.truncate(UINPUT_MAX_NAME_SIZE - 1);
        let id = InputId {
            bustype: dev.get_id_bustype() as u16,
            vendor: dev.get_id_vendor() as u16,
            product: dev.get_id_product() as u16,
            version: dev.get_id_version() as u16,
        };
        let mut d = InputDev {
            name: String::from_utf8_lossy(&name).into_owned(),
            id,
            propbit: [0; nlongs(INPUT_PROP_CNT as usize)],
            evbit: [0; nlongs(EV_CNT as usize)],
            codebits: (0..=EV_MAX)
                .map(|t| vec![0u64; code_cnt(t).map_or(0, nlongs)])
                .collect(),
            key: [0; nlongs(KEY_CNT as usize)],
            led: [0; nlongs(LED_CNT as usize)],
            snd: [0; nlongs(SND_CNT as usize)],
            sw: [0; nlongs(SW_CNT as usize)],
            absinfo: [InputAbsinfo::default(); ABS_CNT as usize],
            rep: [0; REP_CNT as usize],
            mt: None,
            hint_events_per_packet: 0,
            max_vals: 0,
            vals: Vec::new(),
        };

        // set_evbits()
        for type_ in 0..EV_CNT {
            if !dev.has_event_type(type_) {
                continue;
            }
            set_bit(&mut d.evbit, type_ as usize);
            // uinput can't set EV_REP
            if type_ == EV_REP {
                continue;
            }
            let Some(cnt) = code_cnt(type_) else { continue };
            for code in 0..cnt as u16 {
                if !dev.has_event_code(type_, code) {
                    continue;
                }
                set_bit(&mut d.codebits[type_ as usize], code as usize);
                if type_ == EV_ABS
                    && let Some(abs) = dev.get_abs_info(code)
                {
                    d.absinfo[code as usize] = *abs;
                }
            }
        }
        // set_props()
        for prop in 0..=INPUT_PROP_MAX {
            if dev.has_property(prop) {
                set_bit(&mut d.propbit, prop as usize);
            }
        }

        // Registration.
        set_bit(&mut d.evbit, EV_SYN as usize);
        clear_bit(&mut d.codebits[EV_KEY as usize], KEY_RESERVED as usize);
        for type_ in 0..=EV_MAX {
            if !d.has_type(type_) {
                for w in d.codebits[type_ as usize].iter_mut() {
                    *w = 0;
                }
            }
        }
        if d.has_code(EV_ABS, ABS_MT_SLOT) {
            let num_slots = d.absinfo[ABS_MT_SLOT as usize].maximum.saturating_add(1);
            let mut slot = [0i32; MT_VALUES];
            slot[(ABS_MT_TRACKING_ID - ABS_MT_FIRST) as usize] = -1;
            d.mt = Some(Mt {
                num_slots,
                slot: 0,
                slots: vec![slot; num_slots.max(0) as usize],
            });
        }
        if d.has_type(EV_REP) && d.rep == [0, 0] {
            d.rep = [DEFAULT_REP_DELAY, DEFAULT_REP_PERIOD];
        }
        d.hint_events_per_packet = d.estimate_events_per_packet();
        d.max_vals = d.hint_events_per_packet + 2;

        SimDevice {
            inner: Rc::new(SimInner {
                dev: RefCell::new(d),
                clients: RefCell::new(Vec::new()),
                grab: RefCell::new(Weak::new()),
                buffer_size_override: Cell::new(None),
                sysrq: RefCell::new(SysrqFilter::default()),
                sysrq_injecting: Cell::new(false),
            }),
        }
    }

    /// Opens a new evdev client and returns its fd. The fd is readable while
    /// the client has a complete packet buffered; pass it to
    /// `Evdev::new_from_fd`. Closing it closes the client.
    pub fn open(&self) -> std::io::Result<OwnedFd> {
        let (tx, rx) = UnixStream::pair()?;
        tx.set_nonblocking(true)?;
        rx.set_nonblocking(true)?;
        let st = rustix::fs::fstat(rx.as_fd())?;
        let key = (st.st_dev as u64, st.st_ino as u64);
        let bufsize = self
            .inner
            .buffer_size_override
            .get()
            .unwrap_or_else(|| self.inner.dev.borrow().client_buffer_size());
        let client = Rc::new(SimClient {
            device: Rc::downgrade(&self.inner),
            buffer: RefCell::new(VecDeque::new()),
            packet_len: Cell::new(0),
            bufsize: Cell::new(bufsize),
            clk: Cell::new(CLOCK_REALTIME),
            revoked: Cell::new(false),
            signal_tx: tx,
            signaled: Cell::new(false),
        });
        REGISTRY.with(|r| {
            let mut r = r.borrow_mut(); // leaf
            r.retain(|_, c| c.upgrade().is_some_and(|c| c.is_open()));
            r.insert(key, Rc::downgrade(&client));
        });
        self.inner.clients.borrow_mut().push(client);
        Ok(OwnedFd::from(rx))
    }

    /// Opens a new client and wraps it in an `Evdev` that owns the fd.
    pub fn new_evdev(&self) -> Result<Evdev, Errno> {
        let fd = self
            .open()
            .map_err(|e| Errno::from_io_error(&e).unwrap_or(Errno::IO))?;
        Evdev::new_owning_fd(fd)
    }

    /// Writes one event as `libevdev_uinput_write_event` does: it passes the
    /// input core and reaches the clients with its frame.
    pub fn write_event(&self, type_: u16, code: u16, value: i32) {
        // PORT: libevdev_uinput_write_event's EINVAL for a type or code above its maximum is a silent drop here.
        if type_ > EV_MAX {
            return;
        }
        let max = crate::libevdev::event_type_get_max(type_);
        if max == -1 || i32::from(code) > max {
            return;
        }
        self.inner.input_event(type_, code, value);
    }

    /// Simulates an overflow of every open client's buffer: buffered events
    /// are dropped and a readable `SYN_DROPPED` is queued. The device state
    /// keeps every event written so far, as the kernel does.
    pub fn inject_syn_dropped(&self) {
        let time = BatchTime::now();
        for client in self.inner.live_clients() {
            let (sec, usec) = time.get(client.clk.get());
            {
                let mut buf = client.buffer.borrow_mut(); // leaf
                buf.clear();
                buf.push_back(InputEvent::new(sec, usec, EV_SYN, SYN_DROPPED, 0));
                client.packet_len.set(buf.len());
            }
            client.signal();
        }
    }

    /// Sets the buffer size, in events, of every current and future client
    /// (instead of the size derived from the device).
    pub fn set_buffer_size(&self, events: usize) {
        let events = events.max(2);
        self.inner.buffer_size_override.set(Some(events));
        for client in self.inner.live_clients() {
            client.bufsize.set(events);
        }
    }

    /// The device name.
    pub fn name(&self) -> String {
        self.inner.dev.borrow().name.clone()
    }

    /// Whether a client currently holds a grab.
    pub fn is_grabbed(&self) -> bool {
        self.inner.grabber().is_some()
    }

    /// The number of open clients.
    pub fn client_count(&self) -> usize {
        self.inner.live_clients().len()
    }

    /// The kernel-side value of a key, LED, switch, sound or axis.
    pub fn get_event_value(&self, type_: u16, code: u16) -> i32 {
        let d = self.inner.dev.borrow(); // leaf
        match type_ {
            EV_ABS => d.absinfo.get(code as usize).map_or(0, |a| a.value),
            EV_KEY if code < KEY_CNT => i32::from(bit_is_set(&d.key, code as usize)),
            EV_LED if code < LED_CNT => i32::from(bit_is_set(&d.led, code as usize)),
            EV_SW if code < SW_CNT => i32::from(bit_is_set(&d.sw, code as usize)),
            EV_SND if code < SND_CNT => i32::from(bit_is_set(&d.snd, code as usize)),
            _ => 0,
        }
    }

    /// The kernel-side value of a multitouch axis in a slot.
    pub fn get_slot_value(&self, slot: u32, code: u16) -> Option<i32> {
        if !InputDev::is_mt_value(code) {
            return None;
        }
        let d = self.inner.dev.borrow(); // leaf
        d.mt.as_ref()?
            .slots
            .get(slot as usize)
            .map(|s| s[(code - ABS_MT_FIRST) as usize])
    }

    /// The kernel-side axis information.
    pub fn abs_info(&self, code: u16) -> Option<InputAbsinfo> {
        self.inner.dev.borrow().absinfo.get(code as usize).copied()
    }
}

impl SimInner {
    fn live_clients(&self) -> Vec<Rc<SimClient>> {
        self.clients.borrow_mut().retain(|c| c.is_open());
        self.clients.borrow().clone()
    }

    fn grabber(&self) -> Option<Rc<SimClient>> {
        self.grab
            .borrow()
            .upgrade()
            .filter(|g| g.is_open() && !g.revoked.get())
    }

    /// `input_event()`: an event from the device (uinput) or injected by a
    /// client (evdev write).
    fn input_event(&self, type_: u16, code: u16, value: i32) {
        let supported = self.dev.borrow().has_type(type_);
        if supported {
            self.handle_event(type_, code, value);
        }
    }

    fn get_disposition(
        &self,
        d: &mut InputDev,
        type_: u16,
        code: u16,
        value: &mut i32,
    ) -> Disposition {
        let mut disp = Disposition::default();
        match type_ {
            EV_SYN => match code {
                SYN_CONFIG => disp.pass = true,
                SYN_REPORT => {
                    disp.pass = true;
                    disp.flush = true;
                }
                SYN_MT_REPORT => disp.pass = true,
                _ => {}
            },
            EV_KEY => {
                if d.has_code(EV_KEY, code) {
                    // auto-repeat bypasses state updates
                    if *value == 2 {
                        disp.pass = true;
                    } else if bit_is_set(&d.key, code as usize) != (*value != 0) {
                        set_bit_state(&mut d.key, code as usize, *value != 0);
                        disp.pass = true;
                    }
                }
            }
            EV_SW => {
                if d.has_code(EV_SW, code) && bit_is_set(&d.sw, code as usize) != (*value != 0) {
                    set_bit_state(&mut d.sw, code as usize, *value != 0);
                    disp.pass = true;
                }
            }
            EV_ABS => {
                if d.has_code(EV_ABS, code) {
                    disp = Self::handle_abs_event(d, code, value);
                }
            }
            EV_REL => {
                if d.has_code(EV_REL, code) && *value != 0 {
                    disp.pass = true;
                }
            }
            EV_MSC => {
                if d.has_code(EV_MSC, code) {
                    disp.pass = true;
                }
            }
            EV_LED => {
                if d.has_code(EV_LED, code) && bit_is_set(&d.led, code as usize) != (*value != 0) {
                    set_bit_state(&mut d.led, code as usize, *value != 0);
                    disp.pass = true;
                }
            }
            EV_SND => {
                if d.has_code(EV_SND, code) {
                    set_bit_state(&mut d.snd, code as usize, *value != 0);
                    disp.pass = true;
                }
            }
            EV_REP => {
                if code <= REP_MAX && *value >= 0 && d.rep[code as usize] != *value {
                    d.rep[code as usize] = *value;
                    disp.pass = true;
                }
            }
            EV_FF => {
                if *value >= 0 {
                    disp.pass = true;
                }
            }
            EV_PWR => disp.pass = true,
            _ => {}
        }
        disp
    }

    fn handle_abs_event(d: &mut InputDev, code: u16, value: &mut i32) -> Disposition {
        let is_mt_event = InputDev::is_mt_value(code);

        if code == ABS_MT_SLOT {
            // Selecting a slot is reported lazily, with the next slot event.
            if let Some(mt) = d.mt.as_mut()
                && *value >= 0
                && *value < mt.num_slots
            {
                mt.slot = *value;
            }
            return Disposition::default();
        }

        let fuzz = d.absinfo[code as usize].fuzz;
        let old: Option<&mut i32> = if !is_mt_event {
            Some(&mut d.absinfo[code as usize].value)
        } else if let Some(mt) = d.mt.as_mut() {
            let slot = mt.slot as usize;
            Some(&mut mt.slots[slot][(code - ABS_MT_FIRST) as usize])
        } else {
            // Multitouch events without slots bypass the filter.
            None
        };

        if let Some(old) = old {
            *value = InputDev::defuzz(*value, *old, fuzz);
            if *old == *value {
                return Disposition::default();
            }
            *old = *value;
        }

        // Report the slot first if it changed since the last report.
        if is_mt_event
            && let Some(mt) = d.mt.as_ref()
            && mt.slot != d.absinfo[ABS_MT_SLOT as usize].value
        {
            let slot = mt.slot;
            d.absinfo[ABS_MT_SLOT as usize].value = slot;
            return Disposition {
                pass: true,
                slot: true,
                flush: false,
            };
        }

        Disposition {
            pass: true,
            slot: false,
            flush: false,
        }
    }

    /// `input_handle_event()`: filters, updates the state and batches.
    fn handle_event(&self, type_: u16, code: u16, value: i32) {
        let mut value = value;
        let batch = {
            let mut d = self.dev.borrow_mut(); // leaf
            let disp = self.get_disposition(&mut d, type_, code, &mut value);

            if disp.pass {
                if disp.slot {
                    let slot = d.mt.as_ref().map_or(0, |mt| mt.slot);
                    d.vals.push((EV_ABS, ABS_MT_SLOT, slot));
                }
                d.vals.push((type_, code, value));
            }

            if disp.flush {
                let vals = std::mem::take(&mut d.vals);
                (vals.len() >= 2).then_some(vals)
            } else if d.vals.len() >= d.max_vals.saturating_sub(2) {
                d.vals.push((EV_SYN, SYN_REPORT, 0));
                Some(std::mem::take(&mut d.vals))
            } else {
                None
            }
        };
        if let Some(vals) = batch {
            self.pass_values(&vals);
        }
    }

    /// The evdev handler: delivers a batch to the grabbing client, or
    /// through the sysrq filter to every client.
    fn pass_values(&self, vals: &[(u16, u16, i32)]) {
        let mut inject = Vec::new();
        let filtered;
        let (targets, vals) = match self.grabber() {
            Some(g) => (vec![g], vals),
            None if self.sysrq_injecting.get() => (self.live_clients(), vals),
            None => {
                filtered = self.sysrq.borrow_mut().filter(vals, &mut inject); // leaf
                // A report the filter emptied is not passed.
                let emptied =
                    filtered.len() < vals.len() && filtered.iter().all(|&(t, _, _)| t == EV_SYN);
                let targets = if emptied {
                    Vec::new()
                } else {
                    self.live_clients()
                };
                (targets, &filtered[..])
            }
        };
        self.deliver(&targets, vals);
        if !inject.is_empty() {
            self.sysrq_injecting.set(true);
            for (t, c, v) in inject {
                self.input_event(t, c, v);
            }
            self.sysrq_injecting.set(false);
        }
    }

    fn deliver(&self, targets: &[Rc<SimClient>], vals: &[(u16, u16, i32)]) {
        let time = BatchTime::now();
        for client in targets {
            if client.revoked.get() {
                continue;
            }
            let (sec, usec) = time.get(client.clk.get());
            for &(t, c, v) in vals {
                client.pass_event(InputEvent::new(sec, usec, t, c, v));
            }
        }
    }
}

/// An `Evdev`'s binding to a simulated client: the evdev node's read, write
/// and ioctl handlers.
pub(crate) struct SimHandle {
    client: Rc<SimClient>,
    fd: RawFd,
}

impl SimHandle {
    fn device(&self) -> Option<Rc<SimInner>> {
        self.client.device.upgrade()
    }

    /// The checks every handler starts with.
    fn check(&self) -> Result<Rc<SimInner>, Errno> {
        if !self.client.is_open() {
            return Err(Errno::BADF);
        }
        let d = self.device().ok_or(Errno::NODEV)?;
        if self.client.revoked.get() {
            return Err(Errno::NODEV);
        }
        Ok(d)
    }

    fn copy_bits(src: &[u64], dst: &mut [u64]) {
        for (i, w) in dst.iter_mut().enumerate() {
            *w = src.get(i).copied().unwrap_or(0);
        }
    }

    /// `EVIOCGBIT`.
    pub fn gbit(&self, ev: u16, words: &mut [u64]) -> Result<(), Errno> {
        let d = self.check()?;
        let d = d.dev.borrow(); // leaf
        if ev == 0 {
            Self::copy_bits(&d.evbit, words);
            return Ok(());
        }
        if code_cnt(ev).is_none() {
            return Err(Errno::INVAL);
        }
        Self::copy_bits(&d.codebits[ev as usize], words);
        Ok(())
    }

    /// `EVIOCGNAME`, `EVIOCGPHYS`, `EVIOCGUNIQ` with a buffer of `len` bytes.
    pub fn gstring(&self, which: u8, len: usize) -> Result<String, Errno> {
        let d = self.check()?;
        let d = d.dev.borrow(); // leaf
        match which {
            b'n' => {
                let mut name = d.name.as_bytes().to_vec();
                name.truncate(len.saturating_sub(1));
                Ok(String::from_utf8_lossy(&name).into_owned())
            }
            // uinput devices have neither phys nor uniq
            _ => Err(Errno::NOENT),
        }
    }

    /// `EVIOCGID`.
    pub fn gid(&self) -> Result<InputId, Errno> {
        let d = self.check()?;
        Ok(d.dev.borrow().id)
    }

    /// `EVIOCGVERSION`.
    pub fn gversion(&self) -> Result<i32, Errno> {
        self.check()?;
        Ok(EV_VERSION)
    }

    /// `EVIOCGPROP`.
    pub fn gprop(&self, words: &mut [u64]) -> Result<(), Errno> {
        let d = self.check()?;
        Self::copy_bits(&d.dev.borrow().propbit, words);
        Ok(())
    }

    /// `EVIOCGKEY`, `EVIOCGLED`, `EVIOCGSND`, `EVIOCGSW`: the state, with
    /// the client's pending events of that type flushed.
    pub fn gstate(&self, type_: u16, words: &mut [u64]) -> Result<(), Errno> {
        let d = self.check()?;
        {
            let d = d.dev.borrow(); // leaf
            let src: &[u64] = match type_ {
                EV_KEY => &d.key,
                EV_LED => &d.led,
                EV_SND => &d.snd,
                _ => &d.sw,
            };
            Self::copy_bits(src, words);
        }
        self.client.flush_type(type_);
        self.client.unsignal_if_idle(self.fd);
        Ok(())
    }

    /// `EVIOCGREP`.
    pub fn grep(&self) -> Result<[i32; 2], Errno> {
        let d = self.check()?;
        let d = d.dev.borrow(); // leaf
        if !d.has_type(EV_REP) {
            return Err(Errno::NOSYS);
        }
        Ok(d.rep)
    }

    /// `EVIOCGABS`.
    pub fn gabs(&self, code: u16) -> Result<InputAbsinfo, Errno> {
        let d = self.check()?;
        let d = d.dev.borrow(); // leaf
        if !d.has_type(EV_ABS) {
            return Err(Errno::INVAL);
        }
        Ok(d.absinfo[(code & ABS_MAX) as usize])
    }

    /// `EVIOCSABS`: the slot count cannot change.
    pub fn sabs(&self, code: u16, abs: &InputAbsinfo) -> Result<(), Errno> {
        let d = self.check()?;
        let mut d = d.dev.borrow_mut(); // leaf
        if !d.has_type(EV_ABS) {
            return Err(Errno::INVAL);
        }
        let code = code & ABS_MAX;
        if code == ABS_MT_SLOT {
            return Err(Errno::INVAL);
        }
        d.absinfo[code as usize] = *abs;
        Ok(())
    }

    /// `EVIOCGMTSLOTS`: the values of `code` for the first slots.
    pub fn gmtslots(&self, code: u16, values: &mut [i32]) -> Result<(), Errno> {
        let d = self.check()?;
        let d = d.dev.borrow(); // leaf
        let Some(mt) = d.mt.as_ref() else {
            return Err(Errno::INVAL);
        };
        if !InputDev::is_mt_value(code) {
            return Err(Errno::INVAL);
        }
        for (v, slot) in values.iter_mut().zip(&mt.slots) {
            *v = slot[(code - ABS_MT_FIRST) as usize];
        }
        Ok(())
    }

    /// `EVIOCGRAB`: EBUSY if a client holds the grab, EINVAL when releasing
    /// a grab this client does not hold.
    pub fn grab(&self, arg: usize) -> Result<(), Errno> {
        let d = self.check()?;
        let holder = d.grabber();
        if arg != 0 {
            if holder.is_some() {
                return Err(Errno::BUSY);
            }
            *d.grab.borrow_mut() = Rc::downgrade(&self.client);
        } else {
            if !holder.is_some_and(|h| Rc::ptr_eq(&h, &self.client)) {
                return Err(Errno::INVAL);
            }
            *d.grab.borrow_mut() = Weak::new();
        }
        Ok(())
    }

    /// `EVIOCSCLOCKID`.
    pub fn sclockid(&self, clockid: i32) -> Result<(), Errno> {
        self.check()?;
        if !matches!(clockid, CLOCK_REALTIME | CLOCK_MONOTONIC | CLOCK_BOOTTIME) {
            return Err(Errno::INVAL);
        }
        if self.client.clk.get() != clockid {
            self.client.clk.set(clockid);
            self.client.queue_syn_dropped();
            self.client.unsignal_if_idle(self.fd);
        }
        Ok(())
    }

    /// `read(2)`: complete packets, as many events as fit; returns the
    /// number of events.
    pub fn read(&self, out: &mut [InputEvent]) -> Result<usize, Errno> {
        self.check()?;
        if out.is_empty() {
            return Err(Errno::INVAL);
        }
        let n = {
            let mut buf = self.client.buffer.borrow_mut(); // leaf
            let n = self.client.packet_len.get().min(out.len());
            if n == 0 {
                return Err(Errno::AGAIN);
            }
            for (o, e) in out.iter_mut().zip(buf.drain(..n)) {
                *o = e;
            }
            self.client.packet_len.set(self.client.packet_len.get() - n);
            n
        };
        self.client.unsignal_if_idle(self.fd);
        Ok(n)
    }

    /// `write(2)`: every event is injected into the input core; returns the
    /// number of events.
    pub fn write(&self, events: &[InputEvent]) -> Result<usize, Errno> {
        let d = self.check()?;
        for ev in events {
            d.input_event(ev.type_, ev.code, ev.value);
        }
        Ok(events.len())
    }

    /// `poll(2)` for POLLIN: 1 when a packet is readable or the client is
    /// revoked.
    pub fn poll(&self) -> Result<i32, Errno> {
        if !self.client.is_open() {
            return Err(Errno::BADF);
        }
        let ready = self.client.revoked.get()
            || self.device().is_none()
            || self.client.packet_len.get() > 0;
        Ok(i32::from(ready))
    }
}
