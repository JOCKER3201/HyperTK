// Ported from libevdev 1.13.7 (MIT):
//   libevdev/libevdev.c (the implementation) and libevdev/libevdev.h (the
//   public types and their documentation)
// See LICENSES/libevdev-MIT.txt.
//
// PORT: functions are methods of `Evdev` (or free functions) without the `libevdev_` prefix; `libevdev_free` is `Drop`.
// PORT: integer returns become `Result<_, Errno>`, `bool`, `Option`; `-1` failures become `Err(Errno::INVAL)`.
// PORT: event types and codes are `u16` (the kernel's `input_event` field width), values `i32`.
// PORT: as in libevdev the fd is the caller's: it is stored, never duplicated or closed, so `set_fd`/`new_from_fd`/`change_fd` are `unsafe` and take a raw fd.
// PORT: an fd from `SimDevice::open` is served by the in-process simulated device; every other fd goes to the kernel.
// PORT: log handlers receive the formatted message (with libevdev's "BUG: " prefix and trailing newline) but no file, line and function; userdata is whatever the closure captures.
// PORT: `kernel_set_led_values` takes a slice of pairs instead of a -1 terminated vararg list.
// PORT: the enums that libevdev's tests drive with out-of-range values (log priority, grab mode, LED value) are integer newtypes with associated constants.

use std::os::fd::{BorrowedFd, OwnedFd, RawFd};
use std::sync::atomic::{AtomicI32, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use rustix::io::Errno;

use crate::event_codes::*;
use crate::libevdev_int::*;
use crate::simulated::{self, SimHandle};
use crate::uapi::{self, InputAbsinfo, InputId, RawInputEvent};

const MAX_SLOTS: i32 = 256;

/// `CLOCK_REALTIME`, the default clock of an evdev fd.
pub const CLOCK_REALTIME: i32 = 0;
/// `CLOCK_MONOTONIC`.
pub const CLOCK_MONOTONIC: i32 = 1;
/// `CLOCK_MONOTONIC_RAW` (not accepted by evdev).
pub const CLOCK_MONOTONIC_RAW: i32 = 4;
/// `CLOCK_BOOTTIME`.
pub const CLOCK_BOOTTIME: i32 = 7;

/// `struct input_event` with the libinput spelling of the time members.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct InputEvent {
    pub input_event_sec: i64,
    pub input_event_usec: i64,
    pub type_: u16,
    pub code: u16,
    pub value: i32,
}

impl InputEvent {
    /// An event with the given time in seconds and microseconds.
    pub fn new(sec: i64, usec: i64, type_: u16, code: u16, value: i32) -> Self {
        Self {
            input_event_sec: sec,
            input_event_usec: usec,
            type_,
            code,
            value,
        }
    }

    pub(crate) fn from_raw(raw: &RawInputEvent) -> Self {
        Self::new(
            raw.sec as i64,
            raw.usec as i64,
            raw.type_,
            raw.code,
            raw.value,
        )
    }

    pub(crate) fn to_raw(self) -> RawInputEvent {
        RawInputEvent {
            sec: self.input_event_sec as _,
            usec: self.input_event_usec as _,
            type_: self.type_,
            code: self.code,
            value: self.value,
        }
    }

    /// The bytes of the kernel's `struct input_event` for this target, as
    /// `write(2)` on an evdev fd (or a pipe standing in for one) expects.
    pub fn to_raw_bytes(self) -> Vec<u8> {
        let raw = self.to_raw();
        // SAFETY: `RawInputEvent` is `repr(C)` plain old data.
        unsafe {
            std::slice::from_raw_parts(
                (&raw as *const RawInputEvent).cast::<u8>(),
                size_of::<RawInputEvent>(),
            )
        }
        .to_vec()
    }
}

/// `enum libevdev_read_flag`, combinable with `|`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ReadFlag(pub u32);

impl ReadFlag {
    /// Process data in sync mode.
    pub const SYNC: ReadFlag = ReadFlag(1);
    /// Process data in normal mode.
    pub const NORMAL: ReadFlag = ReadFlag(2);
    /// Pretend the next event is a SYN_DROPPED and require the caller to sync.
    pub const FORCE_SYNC: ReadFlag = ReadFlag(4);
    /// The fd is not in O_NONBLOCK and a read may block.
    pub const BLOCKING: ReadFlag = ReadFlag(8);

    fn has(self, other: ReadFlag) -> bool {
        self.0 & other.0 != 0
    }
}

impl std::ops::BitOr for ReadFlag {
    type Output = ReadFlag;
    fn bitor(self, rhs: ReadFlag) -> ReadFlag {
        ReadFlag(self.0 | rhs.0)
    }
}

/// `enum libevdev_read_status`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ReadStatus {
    /// `next_event` has finished without an error and an event is available.
    Success = 0,
    /// Depending on the flags: a SYN_DROPPED was read (normal mode), or a
    /// synced event was returned (sync mode).
    Sync = 1,
}

/// `enum libevdev_log_priority`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct LogPriority(pub i32);

#[allow(non_upper_case_globals)]
impl LogPriority {
    /// critical errors and application bugs
    pub const Error: LogPriority = LogPriority(10);
    /// informational messages
    pub const Info: LogPriority = LogPriority(20);
    /// debug information
    pub const Debug: LogPriority = LogPriority(30);
}

/// `enum libevdev_grab_mode`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct GrabMode(pub i32);

#[allow(non_upper_case_globals)]
impl GrabMode {
    /// Grab the device if not currently grabbed.
    pub const Grab: GrabMode = GrabMode(3);
    /// Ungrab the device if currently grabbed.
    pub const Ungrab: GrabMode = GrabMode(4);
}

/// `enum libevdev_led_value`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct LedValue(pub i32);

#[allow(non_upper_case_globals)]
impl LedValue {
    /// Turn the LED on.
    pub const On: LedValue = LedValue(3);
    /// Turn the LED off.
    pub const Off: LedValue = LedValue(4);
}

/// The `data` argument of `enable_event_code`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum CodeData {
    /// For `EV_ABS`: the axis information.
    Abs(InputAbsinfo),
    /// For `EV_REP`: the repeat delay or period.
    Rep(i32),
}

/// A global log handler (`libevdev_log_func_t`).
pub type LogFunc = Box<dyn Fn(LogPriority, &str) + Send + Sync>;
/// A per-device log handler (`libevdev_device_log_func_t`); it receives the
/// device that logs.
pub type DeviceLogFunc = Box<dyn Fn(&Evdev, LogPriority, &str)>;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum EventFilterStatus {
    /// Event untouched by filters
    None,
    /// Event was modified
    Modified,
    /// Discard current event
    Discard,
}

/// Keeps a record of touches during SYN_DROPPED
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum TouchState {
    #[default]
    Off,
    /// Started during SYN_DROPPED
    Started,
    /// Stopped during SYN_DROPPED
    Stopped,
    /// Existed before, still have same tracking ID
    Ongoing,
    /// Existed before but have new tracking ID now, so stopped + started in that slot
    Changed,
}

#[derive(Clone, Copy, Debug, Default)]
struct SlotChangeState {
    state: TouchState,
    /// bitmask for updated axes
    axes: [u64; nlongs(ABS_CNT as usize)],
}

/// A global handler shared with the logging call in progress.
type SharedLogFunc = Arc<dyn Fn(LogPriority, &str) + Send + Sync>;

/// The global handler: libevdev's default stderr handler or the caller's.
#[derive(Clone)]
enum GlobalHandler {
    Default,
    Custom(SharedLogFunc),
}

/// The global `struct logdata`: priority and handler.
static LOG_PRIORITY: AtomicI32 = AtomicI32::new(LogPriority::Info.0);
static LOG_HANDLER: Mutex<Option<GlobalHandler>> = Mutex::new(Some(GlobalHandler::Default));

/// The per-device `struct logdata`.
struct DeviceLogData {
    /// minimum logging priority
    priority: LogPriority,
    /// per-device handler function
    device_handler: Option<DeviceLogFunc>,
}

/// `libevdev_dflt_log_func`.
fn libevdev_dflt_log_func(priority: LogPriority, file: &str, line: u32, func: &str, msg: &str) {
    let prefix = match priority {
        LogPriority::Error => "libevdev error",
        LogPriority::Info => "libevdev info",
        LogPriority::Debug => "libevdev debug",
        _ => "libevdev INVALID LOG PRIORITY",
    };
    // default logging format:
    //   libevev error in libevdev_some_func: blah blah
    //   libevev info in libevdev_some_func: blah blah
    //   libevev debug in file.c:123:libevdev_some_func: blah blah
    let mut out = format!("{prefix} in ");
    if priority == LogPriority::Debug {
        out.push_str(&format!("{file}:{line}:"));
    }
    out.push_str(&format!("{func}: {msg}"));
    eprint!("{out}");
}

/// `_libevdev_log_msg`.
fn libevdev_log_msg(
    dev: Option<&Evdev>,
    priority: LogPriority,
    file: &str,
    line: u32,
    func: &str,
    args: std::fmt::Arguments<'_>,
) {
    // PORT: a global and a device handler cannot both be set on one logdata here, so the abort() checks are gone.
    if let Some(dev) = dev
        && dev.log.device_handler.is_some()
    {
        if priority > dev.log.priority {
            return;
        }
        let msg = std::fmt::format(args);
        if let Some(handler) = &dev.log.device_handler {
            handler(dev, priority, &msg);
        }
        return;
    }

    let handler = LOG_HANDLER
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    let Some(handler) = handler else { return };
    if priority.0 > LOG_PRIORITY.load(Ordering::Relaxed) {
        return;
    }

    let msg = std::fmt::format(args);
    match handler {
        GlobalHandler::Default => libevdev_dflt_log_func(priority, file, line, func, &msg),
        GlobalHandler::Custom(f) => f(priority, &msg),
    }
}

/// `_libevdev_log_priority`.
fn libevdev_log_priority(dev: Option<&Evdev>) -> LogPriority {
    if let Some(dev) = dev
        && dev.log.device_handler.is_some()
    {
        return dev.log.priority;
    }
    get_log_priority()
}

macro_rules! log_msg_cond {
    ($dev:expr, $priority:expr, $func:expr, $($arg:tt)*) => {
        if libevdev_log_priority($dev) >= $priority {
            libevdev_log_msg($dev, $priority, file!(), line!(), $func, format_args!($($arg)*));
        }
    };
}

macro_rules! log_error {
    ($dev:expr, $func:expr, $($arg:tt)*) => { log_msg_cond!($dev, LogPriority::Error, $func, $($arg)*) };
}

macro_rules! log_info {
    ($dev:expr, $func:expr, $($arg:tt)*) => { log_msg_cond!($dev, LogPriority::Info, $func, $($arg)*) };
}

macro_rules! log_bug {
    ($dev:expr, $func:expr, $fmt:literal $($arg:tt)*) => {
        log_msg_cond!($dev, LogPriority::Error, $func, concat!("BUG: ", $fmt) $($arg)*)
    };
}

/// `libevdev_set_device_log_function` with the device as an `Option`, the
/// Rust spelling of C's nullable `struct libevdev *`: without a device it
/// logs a bug through the global handler and returns, as libevdev does for a
/// NULL device. [`Evdev::set_device_log_function`] is the usual entry point.
pub fn set_device_log_function(
    dev: Option<&mut Evdev>,
    logfunc: Option<DeviceLogFunc>,
    priority: LogPriority,
) {
    let Some(dev) = dev else {
        log_bug!(
            None,
            "libevdev_set_device_log_function",
            "device must not be NULL\n"
        );
        return;
    };

    dev.log.priority = priority;
    dev.log.device_handler = logfunc;
}

/// Sets the global log handler; `None` turns global logging off.
pub fn set_log_function(logfunc: Option<LogFunc>) {
    *LOG_HANDLER.lock().unwrap_or_else(PoisonError::into_inner) =
        logfunc.map(|f| GlobalHandler::Custom(Arc::from(f)));
}

/// Sets the global log priority; messages above it are not passed on.
/// Priorities above `LogPriority::Debug` are clamped.
pub fn set_log_priority(priority: LogPriority) {
    let priority = if priority > LogPriority::Debug {
        LogPriority::Debug
    } else {
        priority
    };
    LOG_PRIORITY.store(priority.0, Ordering::Relaxed);
}

/// Returns the global log priority.
pub fn get_log_priority() -> LogPriority {
    LogPriority(LOG_PRIORITY.load(Ordering::Relaxed))
}

/// The ioctls and reads of `struct libevdev`'s fd, served by the kernel or
/// by the in-process simulated device behind the fd.
enum Backend {
    None,
    Kernel(RawFd),
    Simulated(SimHandle),
}

/// Borrows the caller's fd for the duration of one call.
fn kernel_fd<'a>(fd: RawFd) -> BorrowedFd<'a> {
    debug_assert!(fd >= 0);
    // SAFETY: `fd` is not negative, and `set_fd`/`change_fd` (both `unsafe`)
    // require the caller to keep it open while the `Evdev` uses it.
    unsafe { BorrowedFd::borrow_raw(fd) }
}

fn c_string(buf: &[u8]) -> String {
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    // PORT: a name that is not UTF-8 is converted lossily.
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

impl Backend {
    fn resolve(fd: RawFd) -> Backend {
        if fd < 0 {
            return Backend::None;
        }
        match simulated::lookup(kernel_fd(fd), fd) {
            Some(handle) => Backend::Simulated(handle),
            None => Backend::Kernel(fd),
        }
    }

    fn gbit(&self, ev: u16, words: &mut [u64]) -> Result<(), Errno> {
        match self {
            Backend::None => Err(Errno::BADF),
            Backend::Kernel(fd) => {
                uapi::read_bits(kernel_fd(*fd), |len| uapi::eviocgbit(ev, len), words)
            }
            Backend::Simulated(h) => h.gbit(ev, words),
        }
    }

    /// EVIOCGNAME/EVIOCGPHYS/EVIOCGUNIQ with a `MAX_NAME - 1` byte buffer.
    fn gstring(&self, which: u8) -> Result<String, Errno> {
        match self {
            Backend::None => Err(Errno::BADF),
            Backend::Kernel(fd) => {
                let mut buf = [0u8; MAX_NAME];
                let op = match which {
                    b'n' => uapi::eviocgname,
                    b'p' => uapi::eviocgphys,
                    _ => uapi::eviocguniq,
                };
                uapi::read_bytes(kernel_fd(*fd), op, &mut buf[..MAX_NAME - 1])?;
                Ok(c_string(&buf))
            }
            Backend::Simulated(h) => h.gstring(which, MAX_NAME - 1),
        }
    }

    fn gid(&self) -> Result<InputId, Errno> {
        match self {
            Backend::None => Err(Errno::BADF),
            Backend::Kernel(fd) => {
                let mut id = InputId::default();
                uapi::read_struct(kernel_fd(*fd), uapi::EVIOCGID, &mut id)?;
                Ok(id)
            }
            Backend::Simulated(h) => h.gid(),
        }
    }

    fn gversion(&self) -> Result<i32, Errno> {
        match self {
            Backend::None => Err(Errno::BADF),
            Backend::Kernel(fd) => {
                let mut v = 0i32;
                uapi::read_struct(kernel_fd(*fd), uapi::EVIOCGVERSION, &mut v)?;
                Ok(v)
            }
            Backend::Simulated(h) => h.gversion(),
        }
    }

    fn gprop(&self, words: &mut [u64]) -> Result<(), Errno> {
        match self {
            Backend::None => Err(Errno::BADF),
            Backend::Kernel(fd) => uapi::read_bits(kernel_fd(*fd), uapi::eviocgprop, words),
            Backend::Simulated(h) => h.gprop(words),
        }
    }

    /// EVIOCGKEY, EVIOCGLED, EVIOCGSW.
    fn gstate(&self, type_: u16, words: &mut [u64]) -> Result<(), Errno> {
        match self {
            Backend::None => Err(Errno::BADF),
            Backend::Kernel(fd) => {
                let op = match type_ {
                    EV_KEY => uapi::eviocgkey,
                    EV_LED => uapi::eviocgled,
                    EV_SND => uapi::eviocgsnd,
                    _ => uapi::eviocgsw,
                };
                uapi::read_bits(kernel_fd(*fd), op, words)
            }
            Backend::Simulated(h) => h.gstate(type_, words),
        }
    }

    fn grep(&self) -> Result<[i32; 2], Errno> {
        match self {
            Backend::None => Err(Errno::BADF),
            Backend::Kernel(fd) => {
                let mut rep = [0i32; 2];
                uapi::read_struct(kernel_fd(*fd), uapi::EVIOCGREP, &mut rep)?;
                Ok(rep)
            }
            Backend::Simulated(h) => h.grep(),
        }
    }

    fn gabs(&self, code: u16) -> Result<InputAbsinfo, Errno> {
        match self {
            Backend::None => Err(Errno::BADF),
            Backend::Kernel(fd) => {
                let mut abs = InputAbsinfo::default();
                uapi::read_struct(kernel_fd(*fd), uapi::eviocgabs(code), &mut abs)?;
                Ok(abs)
            }
            Backend::Simulated(h) => h.gabs(code),
        }
    }

    fn sabs(&self, code: u16, abs: &InputAbsinfo) -> Result<(), Errno> {
        match self {
            Backend::None => Err(Errno::BADF),
            Backend::Kernel(fd) => uapi::write_struct(kernel_fd(*fd), uapi::eviocsabs(code), abs),
            Backend::Simulated(h) => h.sabs(code, abs),
        }
    }

    fn gmtslots(&self, code: u16, values: &mut [i32]) -> Result<(), Errno> {
        match self {
            Backend::None => Err(Errno::BADF),
            Backend::Kernel(fd) => uapi::read_mt_slots(kernel_fd(*fd), code, values),
            Backend::Simulated(h) => h.gmtslots(code, values),
        }
    }

    fn grab(&self, arg: usize) -> Result<(), Errno> {
        match self {
            Backend::None => Err(Errno::BADF),
            Backend::Kernel(fd) => uapi::write_value(kernel_fd(*fd), uapi::EVIOCGRAB, arg),
            Backend::Simulated(h) => h.grab(arg),
        }
    }

    fn sclockid(&self, clockid: i32) -> Result<(), Errno> {
        match self {
            Backend::None => Err(Errno::BADF),
            Backend::Kernel(fd) => {
                uapi::write_struct(kernel_fd(*fd), uapi::EVIOCSCLOCKID, &clockid)
            }
            Backend::Simulated(h) => h.sclockid(clockid),
        }
    }

    /// `read(2)` into `out`; returns the number of bytes read.
    fn read(&self, out: &mut [InputEvent]) -> Result<usize, Errno> {
        match self {
            Backend::None => Err(Errno::BADF),
            Backend::Kernel(fd) => {
                let mut raw = vec![RawInputEvent::default(); out.len()];
                // SAFETY: `RawInputEvent` is plain old data; the kernel (or
                // any other writer) can only store bytes into it.
                let bytes = unsafe {
                    std::slice::from_raw_parts_mut(
                        raw.as_mut_ptr().cast::<u8>(),
                        size_of_val(raw.as_slice()),
                    )
                };
                let len = rustix::io::read(kernel_fd(*fd), bytes)?;
                let count = len / size_of::<RawInputEvent>();
                for (o, r) in out.iter_mut().zip(&raw[..count]) {
                    *o = InputEvent::from_raw(r);
                }
                Ok(len)
            }
            Backend::Simulated(h) => h.read(out).map(|n| n * size_of::<RawInputEvent>()),
        }
    }

    /// `write(2)` of `events`; returns the number of bytes written.
    fn write(&self, events: &[InputEvent]) -> Result<usize, Errno> {
        match self {
            Backend::None => Err(Errno::BADF),
            Backend::Kernel(fd) => {
                let raw: Vec<RawInputEvent> = events.iter().map(|e| e.to_raw()).collect();
                // SAFETY: `RawInputEvent` is `repr(C)` plain old data.
                let bytes = unsafe {
                    std::slice::from_raw_parts(
                        raw.as_ptr().cast::<u8>(),
                        size_of_val(raw.as_slice()),
                    )
                };
                rustix::io::write(kernel_fd(*fd), bytes)
            }
            Backend::Simulated(h) => h.write(events).map(|n| n * size_of::<RawInputEvent>()),
        }
    }

    /// `poll(2)` for POLLIN with a zero timeout: the number of ready fds.
    fn poll(&self) -> Result<i32, Errno> {
        match self {
            Backend::None => Err(Errno::BADF),
            Backend::Kernel(fd) => {
                let fd = kernel_fd(*fd);
                let mut fds = [rustix::event::PollFd::new(
                    &fd,
                    rustix::event::PollFlags::IN,
                )];
                let zero = rustix::time::Timespec {
                    tv_sec: 0,
                    tv_nsec: 0,
                };
                Ok(rustix::event::poll(&mut fds, Some(&zero))? as i32)
            }
            Backend::Simulated(h) => h.poll(),
        }
    }
}

/// `struct libevdev`: an evdev device.
pub struct Evdev {
    fd: RawFd,
    backend: Backend,
    initialized: bool,
    name: Option<String>,
    phys: Option<String>,
    uniq: Option<String>,
    ids: InputId,
    driver_version: i32,
    bits: [u64; nlongs(EV_CNT as usize)],
    props: [u64; nlongs(INPUT_PROP_CNT as usize)],
    key_bits: [u64; nlongs(KEY_CNT as usize)],
    rel_bits: [u64; nlongs(REL_CNT as usize)],
    abs_bits: [u64; nlongs(ABS_CNT as usize)],
    led_bits: [u64; nlongs(LED_CNT as usize)],
    msc_bits: [u64; nlongs(MSC_CNT as usize)],
    sw_bits: [u64; nlongs(SW_CNT as usize)],
    /// convenience, always 1
    rep_bits: [u64; nlongs(REP_CNT as usize)],
    ff_bits: [u64; nlongs(FF_CNT as usize)],
    snd_bits: [u64; nlongs(SND_CNT as usize)],
    key_values: [u64; nlongs(KEY_CNT as usize)],
    led_values: [u64; nlongs(LED_CNT as usize)],
    sw_values: [u64; nlongs(SW_CNT as usize)],
    abs_info: [InputAbsinfo; ABS_CNT as usize],
    /// [num_slots * ABS_MT_CNT]
    mt_slot_vals: Vec<i32>,
    /// valid slots in mt_slot_vals
    num_slots: i32,
    current_slot: i32,
    rep_values: [i32; REP_CNT as usize],

    sync_state: SyncState,
    grabbed: GrabMode,

    queue: EventQueue,
    /// number of sync events
    queue_nsync: usize,

    last_event_time: (i64, i64),

    log: DeviceLogData,

    // PORT: `SimDevice::new_evdev` hands out an `Evdev` that owns its client's fd.
    owned_fd: Option<OwnedFd>,
}

impl Default for Evdev {
    fn default() -> Self {
        Self::new()
    }
}

impl Drop for Evdev {
    /// `libevdev_free`.
    fn drop(&mut self) {
        self.queue.queue_free();
    }
}

impl Evdev {
    fn blank() -> Evdev {
        Evdev {
            fd: -1,
            backend: Backend::None,
            initialized: false,
            name: None,
            phys: None,
            uniq: None,
            ids: InputId::default(),
            driver_version: 0,
            bits: [0; nlongs(EV_CNT as usize)],
            props: [0; nlongs(INPUT_PROP_CNT as usize)],
            key_bits: [0; nlongs(KEY_CNT as usize)],
            rel_bits: [0; nlongs(REL_CNT as usize)],
            abs_bits: [0; nlongs(ABS_CNT as usize)],
            led_bits: [0; nlongs(LED_CNT as usize)],
            msc_bits: [0; nlongs(MSC_CNT as usize)],
            sw_bits: [0; nlongs(SW_CNT as usize)],
            rep_bits: [0; nlongs(REP_CNT as usize)],
            ff_bits: [0; nlongs(FF_CNT as usize)],
            snd_bits: [0; nlongs(SND_CNT as usize)],
            key_values: [0; nlongs(KEY_CNT as usize)],
            led_values: [0; nlongs(LED_CNT as usize)],
            sw_values: [0; nlongs(SW_CNT as usize)],
            abs_info: [InputAbsinfo::default(); ABS_CNT as usize],
            mt_slot_vals: Vec::new(),
            num_slots: -1,
            current_slot: -1,
            rep_values: [0; REP_CNT as usize],
            sync_state: SyncState::None,
            grabbed: GrabMode::Ungrab,
            queue: EventQueue::default(),
            queue_nsync: 0,
            last_event_time: (0, 0),
            log: DeviceLogData {
                priority: LogPriority(0),
                device_handler: None,
            },
            owned_fd: None,
        }
    }

    /// The index of `axis` of `slot` in `mt_slot_vals` (`slot_value`).
    fn slot_value(&self, slot: i32, axis: u16) -> usize {
        let mut slot = slot;
        let mut axis = axis;
        if slot >= self.num_slots {
            log_bug!(
                Some(self),
                "slot_value",
                "Slot {} exceeds number of slots ({})\n",
                slot,
                self.num_slots
            );
            slot = 0;
        }
        if !(ABS_MT_MIN..=ABS_MT_MAX).contains(&axis) {
            log_bug!(
                Some(self),
                "slot_value",
                "MT axis {} is outside the valid range [{},{}]\n",
                axis,
                ABS_MT_MIN,
                ABS_MT_MAX
            );
            axis = ABS_MT_MIN;
        }
        // A negative slot is out of bounds, as in C.
        (slot as isize * ABS_MT_CNT as isize + (axis - ABS_MT_MIN) as isize) as usize
    }

    fn init_event_queue(&mut self) -> Result<(), Errno> {
        const MIN_QUEUE_SIZE: usize = 256;
        let mut nevents = 1; // terminating SYN_REPORT

        // count the number of axes, keys, etc. to get a better idea at how
        // many events per EV_SYN we could possibly get. That's the max we
        // may get during SYN_DROPPED too. Use double that, just so we have
        // room for events while syncing a device.
        for type_ in EV_KEY..EV_MAX {
            let max = event_type_get_max(type_);
            let mut code = 0;
            while max > 0 && code < max {
                if self.has_event_code(type_, code as u16) {
                    nevents += 1;
                }
                code += 1;
            }
        }

        let nslots = self.get_num_slots();
        if nslots > 1 {
            let mut num_mt_axes = 0;

            for code in ABS_MT_SLOT..=ABS_MAX {
                if self.has_event_code(EV_ABS, code) {
                    num_mt_axes += 1;
                }
            }

            // We already counted the first slot in the initial count
            nevents += num_mt_axes * (nslots as usize - 1);
        }

        self.queue.queue_alloc(MIN_QUEUE_SIZE.max(nevents * 2))
    }

    fn fix_invalid_absinfo(&self, axis: u16, abs_info: &mut InputAbsinfo) {
        // The reported absinfo for ABS_MT_TRACKING_ID is sometimes
        // uninitialized for certain mtk-soc, due to init code mangling
        // in the vendor kernel.
        if axis == ABS_MT_TRACKING_ID && abs_info.maximum == abs_info.minimum {
            abs_info.minimum = -1;
            abs_info.maximum = 0xFFFF;
            log_bug!(
                Some(self),
                "fix_invalid_absinfo",
                "Device \"{}\" has invalid ABS_MT_TRACKING_ID range",
                self.get_name()
            );
        }
    }

    /// `libevdev_reset`.
    fn reset(&mut self) {
        let pri = self.log.priority;
        let handler = self.log.device_handler.take();
        let owned_fd = self.owned_fd.take();

        let queue = std::mem::take(&mut self.queue);
        *self = Evdev::blank();
        // PORT: libevdev memsets the struct but leaks nothing; the queue storage is dropped here.
        drop(queue);
        self.fd = -1;
        self.initialized = false;
        self.num_slots = -1;
        self.current_slot = -1;
        self.grabbed = GrabMode::Ungrab;
        self.sync_state = SyncState::None;
        self.log.priority = pri;
        self.log.device_handler = handler;
        self.owned_fd = owned_fd;
        let _ = self.enable_event_type(EV_SYN);
    }

    /// `libevdev_new`: a device without an fd, for `set_fd` or for
    /// describing a device from scratch.
    pub fn new() -> Evdev {
        let mut dev = Evdev::blank();

        dev.reset();

        dev
    }

    /// `libevdev_new_from_fd`: a device initialized from `fd`.
    ///
    /// # Safety
    ///
    /// As with libevdev, `fd` stays the caller's: it is neither duplicated
    /// nor closed. The caller must keep it open (referring to the same open
    /// file) for as long as this `Evdev` uses it, i.e. until it is replaced
    /// with `change_fd` or the `Evdev` is dropped.
    pub unsafe fn new_from_fd(fd: RawFd) -> Result<Evdev, Errno> {
        let mut d = Evdev::new();

        // SAFETY: forwarded from the caller.
        let rc = unsafe { d.set_fd(fd) };
        rc.map(|()| d)
    }

    /// Wraps an fd that the returned device owns: `libevdev_new_from_fd` plus
    /// closing the fd with the device. Used by `SimDevice::new_evdev` and by
    /// callers that forbid unsafe code (hypertk-uevent).
    // PORT: libevdev leaves the fd to the caller; ownership makes the safe spelling possible.
    pub fn new_owning_fd(fd: OwnedFd) -> Result<Evdev, Errno> {
        use std::os::fd::AsRawFd;
        let raw = fd.as_raw_fd();
        let mut d = Evdev::new();
        d.owned_fd = Some(fd);
        // SAFETY: the device owns the fd, so it stays open as long as the
        // device uses it.
        unsafe { d.set_fd(raw) }.map(|()| d)
    }

    /// `libevdev_set_device_log_function`: a log handler for this device
    /// only, receiving messages up to `priority`.
    /// See the free function [`set_device_log_function`] for the variant
    /// that accepts no device, as the C function accepts NULL.
    pub fn set_device_log_function(
        &mut self,
        logfunc: Option<DeviceLogFunc>,
        priority: LogPriority,
    ) {
        set_device_log_function(Some(self), logfunc, priority);
    }

    /// `libevdev_change_fd`: switches to `fd` without re-reading the device.
    /// Use `ReadFlag::FORCE_SYNC` afterwards.
    ///
    /// # Safety
    ///
    /// The same contract as `new_from_fd` applies to the new `fd` (negative
    /// values are accepted and make later calls fail with EBADF).
    pub unsafe fn change_fd(&mut self, fd: RawFd) -> Result<(), Errno> {
        if !self.initialized {
            log_bug!(
                Some(&*self),
                "libevdev_change_fd",
                "device not initialized. call libevdev_set_fd() first\n"
            );
            return Err(Errno::INVAL);
        }
        self.fd = fd;
        self.backend = Backend::resolve(fd);
        self.grabbed = GrabMode::Ungrab;
        Ok(())
    }

    fn reset_tracking_ids(&mut self) {
        if self.num_slots == -1 || !self.has_event_code(EV_ABS, ABS_MT_TRACKING_ID) {
            return;
        }

        for slot in 0..self.num_slots {
            let _ = self.set_slot_value(slot as u32, ABS_MT_TRACKING_ID, -1);
        }
    }

    fn free_slots(&mut self) {
        self.num_slots = -1;
        self.mt_slot_vals = Vec::new();
    }

    fn init_slots(&mut self) -> Result<(), Errno> {
        self.mt_slot_vals = Vec::new();

        // devices with ABS_RESERVED aren't MT devices,
        // see the documentation for multitouch-related
        // functions for more details
        if self.has_event_code(EV_ABS, ABS_RESERVED) || !self.has_event_code(EV_ABS, ABS_MT_SLOT) {
            if self.num_slots != -1 {
                self.free_slots();
            }
            return Ok(());
        }

        let abs_info = self.abs_info[ABS_MT_SLOT as usize];

        self.free_slots();
        self.num_slots = abs_info.maximum.wrapping_add(1);
        if self.num_slots > MAX_SLOTS {
            return Err(Errno::NOMEM);
        }

        self.mt_slot_vals = vec![0; self.num_slots.max(0) as usize * ABS_MT_CNT];
        self.current_slot = abs_info.value;

        self.reset_tracking_ids();
        Ok(())
    }

    /// `libevdev_set_fd`: initializes the device from `fd`.
    ///
    /// # Safety
    ///
    /// The same contract as `new_from_fd`.
    pub unsafe fn set_fd(&mut self, fd: RawFd) -> Result<(), Errno> {
        if self.initialized {
            log_bug!(
                Some(&*self),
                "libevdev_set_fd",
                "device already initialized.\n"
            );
            return Err(Errno::BADF);
        }

        if fd < 0 {
            return Err(Errno::BADF);
        }

        self.reset();

        let rc = self.set_fd_body(fd);
        if rc.is_err() {
            self.reset();
        }
        rc
    }

    fn set_fd_body(&mut self, fd: RawFd) -> Result<(), Errno> {
        // PORT: the fd is classified (kernel or simulated) once here; libevdev talks to it directly.
        self.backend = Backend::resolve(fd);

        let mut bits = [0u64; nlongs(EV_CNT as usize)];
        self.backend.gbit(0, &mut bits)?;
        self.bits = bits;

        self.name = Some(self.backend.gstring(b'n')?);

        self.phys = None;
        match self.backend.gstring(b'p') {
            Ok(s) => self.phys = Some(s),
            // uinput has no phys
            Err(e) if e != Errno::NOENT => return Err(e),
            Err(_) => {}
        }

        self.uniq = None;
        match self.backend.gstring(b'u') {
            Ok(s) => self.uniq = Some(s),
            Err(e) if e != Errno::NOENT => return Err(e),
            Err(_) => {}
        }

        self.ids = self.backend.gid()?;

        self.driver_version = self.backend.gversion()?;

        // Built on a kernel with props, running against a kernel without property
        // support. This should not be a fatal case, we'll be missing properties but other
        // than that everything is as expected.
        let mut props = [0u64; nlongs(INPUT_PROP_CNT as usize)];
        match self.backend.gprop(&mut props) {
            Err(e) if e != Errno::INVAL => return Err(e),
            _ => {}
        }
        self.props = props;

        let mut rel = self.rel_bits;
        self.backend.gbit(EV_REL, &mut rel)?;
        self.rel_bits = rel;

        let mut abs = self.abs_bits;
        self.backend.gbit(EV_ABS, &mut abs)?;
        self.abs_bits = abs;

        let mut led = self.led_bits;
        self.backend.gbit(EV_LED, &mut led)?;
        self.led_bits = led;

        let mut key = self.key_bits;
        self.backend.gbit(EV_KEY, &mut key)?;
        self.key_bits = key;

        let mut sw = self.sw_bits;
        self.backend.gbit(EV_SW, &mut sw)?;
        self.sw_bits = sw;

        let mut msc = self.msc_bits;
        self.backend.gbit(EV_MSC, &mut msc)?;
        self.msc_bits = msc;

        let mut ff = self.ff_bits;
        self.backend.gbit(EV_FF, &mut ff)?;
        self.ff_bits = ff;

        let mut snd = self.snd_bits;
        self.backend.gbit(EV_SND, &mut snd)?;
        self.snd_bits = snd;

        let mut key_values = self.key_values;
        self.backend.gstate(EV_KEY, &mut key_values)?;
        self.key_values = key_values;

        let mut led_values = self.led_values;
        self.backend.gstate(EV_LED, &mut led_values)?;
        self.led_values = led_values;

        let mut sw_values = self.sw_values;
        self.backend.gstate(EV_SW, &mut sw_values)?;
        self.sw_values = sw_values;

        // rep is a special case, always set it to 1 for both values if EV_REP is set
        if bit_is_set(&self.bits, EV_REP as usize) {
            for i in 0..REP_CNT as usize {
                set_bit(&mut self.rep_bits, i);
            }
            self.rep_values = self.backend.grep()?;
        }

        for i in ABS_X..=ABS_MAX {
            if bit_is_set(&self.abs_bits, i as usize) {
                let mut abs_info = self.backend.gabs(i)?;

                self.fix_invalid_absinfo(i, &mut abs_info);

                self.abs_info[i as usize] = abs_info;
            }
        }

        self.fd = fd;

        self.init_slots()?;

        if self.num_slots != -1 {
            let mut unused = vec![SlotChangeState::default(); self.num_slots as usize];
            let _ = self.sync_mt_state(&mut unused);
        }

        if let Err(e) = self.init_event_queue() {
            self.fd = -1;
            return Err(e);
        }

        // not copying key state because we won't know when we'll start to
        // use this fd and key's are likely to change state by then.
        // Same with the valuators, really, but they may not change.

        self.initialized = true;
        Ok(())
    }

    /// `libevdev_get_fd`: the fd events are read from, -1 before
    /// initialization.
    pub fn get_fd(&self) -> RawFd {
        self.fd
    }

    fn queue_push_event(&mut self, type_: u16, code: u16, value: i32) -> bool {
        let time = self.last_event_time;
        self.queue.queue_push_event(time, type_, code, value)
    }

    fn sync_key_state(&mut self) -> Result<(), Errno> {
        let mut keystate = [0u64; nlongs(KEY_CNT as usize)];

        self.backend.gstate(EV_KEY, &mut keystate)?;

        for i in 0..KEY_CNT as usize {
            let old = bit_is_set(&self.key_values, i);
            let new = bit_is_set(&keystate, i);
            if old ^ new {
                self.queue_push_event(EV_KEY, i as u16, i32::from(new));
            }
        }

        self.key_values = keystate;

        Ok(())
    }

    fn sync_sw_state(&mut self) -> Result<(), Errno> {
        let mut swstate = [0u64; nlongs(SW_CNT as usize)];

        self.backend.gstate(EV_SW, &mut swstate)?;

        for i in 0..SW_CNT as usize {
            let old = bit_is_set(&self.sw_values, i);
            let new = bit_is_set(&swstate, i);
            if old ^ new {
                self.queue_push_event(EV_SW, i as u16, i32::from(new));
            }
        }

        self.sw_values = swstate;

        Ok(())
    }

    fn sync_led_state(&mut self) -> Result<(), Errno> {
        let mut ledstate = [0u64; nlongs(LED_CNT as usize)];

        self.backend.gstate(EV_LED, &mut ledstate)?;

        for i in 0..LED_CNT as usize {
            let old = bit_is_set(&self.led_values, i);
            let new = bit_is_set(&ledstate, i);
            if old ^ new {
                self.queue_push_event(EV_LED, i as u16, i32::from(new));
            }
        }

        self.led_values = ledstate;

        Ok(())
    }

    fn sync_abs_state(&mut self) -> Result<(), Errno> {
        for i in ABS_X..ABS_CNT {
            if (ABS_MT_MIN..=ABS_MT_MAX).contains(&i) {
                continue;
            }

            if !bit_is_set(&self.abs_bits, i as usize) {
                continue;
            }

            let abs_info = self.backend.gabs(i)?;

            if self.abs_info[i as usize].value != abs_info.value {
                self.queue_push_event(EV_ABS, i, abs_info.value);
                self.abs_info[i as usize].value = abs_info.value;
            }
        }

        Ok(())
    }

    fn sync_mt_state(&mut self, changes_out: &mut [SlotChangeState]) -> Result<(), Errno> {
        let mut changes = vec![SlotChangeState::default(); MAX_SLOTS as usize];
        let nslots = MAX_SLOTS.min(self.num_slots).max(0) as usize;

        for axis in ABS_MT_MIN..=ABS_MT_MAX {
            // EVIOCGMTSLOTS required format
            let mut mt_state = [0i32; MAX_SLOTS as usize];

            if axis == ABS_MT_SLOT || !self.has_event_code(EV_ABS, axis) {
                continue;
            }

            self.backend.gmtslots(axis, &mut mt_state)?;

            for slot in 0..nslots {
                let idx = self.slot_value(slot as i32, axis);
                let val_before = self.mt_slot_vals[idx];
                let val_after = mt_state[slot];

                if axis == ABS_MT_TRACKING_ID {
                    changes[slot].state = if val_before == -1 && val_after != -1 {
                        TouchState::Started
                    } else if val_before != -1 && val_after == -1 {
                        TouchState::Stopped
                    } else if val_before != -1 && val_after != -1 && val_before == val_after {
                        TouchState::Ongoing
                    } else if val_before != -1 && val_after != -1 && val_before != val_after {
                        TouchState::Changed
                    } else {
                        TouchState::Off
                    };
                }

                if val_before == val_after {
                    continue;
                }

                self.mt_slot_vals[idx] = val_after;

                set_bit(&mut changes[slot].axes, axis as usize);
                // note that this slot has updates
                set_bit(&mut changes[slot].axes, ABS_MT_SLOT as usize);
            }
        }

        if self.num_slots > MAX_SLOTS {
            for c in changes_out.iter_mut() {
                *c = SlotChangeState::default();
            }
        }

        changes_out[..nslots].copy_from_slice(&changes[..nslots]);
        Ok(())
    }

    fn terminate_slots(&mut self, changes: &[SlotChangeState], last_reported_slot: &mut i32) {
        const MAP: [u16; 5] = [
            BTN_TOOL_FINGER,
            BTN_TOOL_DOUBLETAP,
            BTN_TOOL_TRIPLETAP,
            BTN_TOOL_QUADTAP,
            BTN_TOOL_QUINTTAP,
        ];
        let mut touches_stopped = false;
        let mut ntouches_before = 0;
        let mut ntouches_after = 0;

        // For BTN_TOOL_* emulation, we need to know how many touches we had
        // before and how many we have left once we terminate all the ones
        // that changed and all the ones that stopped.
        for slot in 0..self.num_slots {
            match changes[slot as usize].state {
                TouchState::Off => {}
                TouchState::Changed | TouchState::Stopped => {
                    self.queue_push_event(EV_ABS, ABS_MT_SLOT, slot);
                    self.queue_push_event(EV_ABS, ABS_MT_TRACKING_ID, -1);

                    *last_reported_slot = slot;
                    touches_stopped = true;
                    ntouches_before += 1;
                }
                TouchState::Ongoing => {
                    ntouches_before += 1;
                    ntouches_after += 1;
                }
                TouchState::Started => {}
            }
        }

        // If any of the touches stopped, we need to split the sync state
        // into two frames - one with all the stopped touches, one with the
        // new touches starting (if any)
        if touches_stopped {
            // Send through the required BTN_TOOL_ 0 and 1 events for
            // the previous and current number of fingers. And update
            // our own key state accordingly, so that during the second
            // sync event frame sync_key_state() sets everything correctly
            // for the *real* number of touches.
            if ntouches_before > 0 && ntouches_before <= 5 {
                let ev = InputEvent {
                    type_: EV_KEY,
                    code: MAP[ntouches_before - 1],
                    value: 0,
                    ..Default::default()
                };
                self.queue_push_event(ev.type_, ev.code, ev.value);
                self.update_key_state(&ev);
            }

            if ntouches_after > 0 && ntouches_after <= 5 {
                let ev = InputEvent {
                    type_: EV_KEY,
                    code: MAP[ntouches_after - 1],
                    value: 1,
                    ..Default::default()
                };
                self.queue_push_event(ev.type_, ev.code, ev.value);
                self.update_key_state(&ev);
            }

            self.queue_push_event(EV_SYN, SYN_REPORT, 0);
        }
    }

    fn push_mt_sync_events(
        &mut self,
        changes: &[SlotChangeState],
        last_reported_slot: i32,
    ) -> Result<(), Errno> {
        let mut last_reported_slot = last_reported_slot;

        for slot in 0..self.num_slots {
            let mut have_slot_event = false;

            if !bit_is_set(&changes[slot as usize].axes, ABS_MT_SLOT as usize) {
                continue;
            }

            for axis in ABS_MT_MIN..=ABS_MT_MAX {
                if axis == ABS_MT_SLOT || !self.has_event_code(EV_ABS, axis) {
                    continue;
                }

                if bit_is_set(&changes[slot as usize].axes, axis as usize) {
                    // We already sent the tracking id -1 in
                    // terminate_slots so don't do that again. There
                    // may be other axes like ABS_MT_TOOL_TYPE that
                    // need to be synced despite no touch being active
                    if axis == ABS_MT_TRACKING_ID
                        && self.mt_slot_vals[self.slot_value(slot, axis)] == -1
                    {
                        continue;
                    }

                    if !have_slot_event {
                        self.queue_push_event(EV_ABS, ABS_MT_SLOT, slot);
                        last_reported_slot = slot;
                        have_slot_event = true;
                    }

                    let value = self.mt_slot_vals[self.slot_value(slot, axis)];
                    self.queue_push_event(EV_ABS, axis, value);
                }
            }
        }

        // add one last slot event to make sure the client is on the same
        // slot as the kernel

        let abs_info = self.backend.gabs(ABS_MT_SLOT)?;

        self.current_slot = abs_info.value;

        if self.current_slot != last_reported_slot {
            let current = self.current_slot;
            self.queue_push_event(EV_ABS, ABS_MT_SLOT, current);
        }

        Ok(())
    }

    fn read_more_events(&mut self) -> Result<(), Errno> {
        let free_elem = self.queue.queue_num_free_elements();
        if free_elem == 0 {
            return Ok(());
        }

        let next = self.queue.queue_free_elements_mut();
        let len = self.backend.read(next)?;

        if len > 0 && len % size_of::<RawInputEvent>() != 0 {
            return Err(Errno::INVAL);
        }

        if len > 0 {
            let nev = len / size_of::<RawInputEvent>();
            let n = self.queue.queue_num_elements() + nev;
            self.queue.queue_set_num_elements(n);
        }

        Ok(())
    }

    fn drain_events(&mut self) {
        let mut iterations = 0;
        // EVDEV_BUF_PACKETS in kernel/drivers/input/evedev.c
        let max_iterations = 8;

        let n = self.queue.queue_num_elements();
        self.queue.queue_shift_multiple(n, None);

        loop {
            match self.read_more_events() {
                Err(Errno::AGAIN) => return,
                Err(_) => {
                    log_error!(
                        Some(&*self),
                        "drain_events",
                        "Failed to drain events before sync.\n"
                    );
                    return;
                }
                Ok(()) => {}
            }

            let nelem = self.queue.queue_num_elements();
            self.queue.queue_shift_multiple(nelem, None);

            let again = iterations < max_iterations && nelem >= self.queue.queue_size();
            iterations += 1;
            if !again {
                break;
            }
        }

        // Our buffer should be roughly the same or bigger than the kernel
        // buffer in most cases, so we usually don't expect to recurse. If
        // we do, make sure we stop after max_iterations and proceed with
        // what we have.  This could happen if events queue up faster than
        // we can drain them.
        if iterations >= max_iterations {
            log_info!(
                Some(&*self),
                "drain_events",
                "Unable to drain events, buffer size mismatch.\n"
            );
        }
    }

    fn sync_state(&mut self) -> Result<(), Errno> {
        let mut rc = Ok(());
        let mut want_mt_sync = false;
        let mut last_reported_slot = 0;
        let mut changes = vec![
            SlotChangeState::default();
            if self.num_slots > 0 {
                self.num_slots as usize
            } else {
                1
            }
        ];

        // see section "Discarding events before synchronizing" in
        // libevdev/libevdev.h
        self.drain_events();

        // We generate one or two event frames during sync.
        // The first one (if it exists) terminates all slots that have
        // either terminated during SYN_DROPPED or changed their tracking
        // ID.
        //
        // The second frame syncs everything up to the current state of the
        // device - including re-starting those slots that have a changed
        // tracking id.
        if self.num_slots > -1 && self.has_event_code(EV_ABS, ABS_MT_SLOT) {
            want_mt_sync = true;
            rc = self.sync_mt_state(&mut changes);
            if rc.is_ok() {
                self.terminate_slots(&changes, &mut last_reported_slot);
            } else {
                want_mt_sync = false;
            }
        }

        if self.has_event_type(EV_KEY) {
            rc = self.sync_key_state();
        }
        if self.has_event_type(EV_LED) {
            rc = self.sync_led_state();
        }
        if self.has_event_type(EV_SW) {
            rc = self.sync_sw_state();
        }
        if rc.is_ok() && self.has_event_type(EV_ABS) {
            rc = self.sync_abs_state();
        }
        if rc.is_ok() && want_mt_sync {
            let _ = self.push_mt_sync_events(&changes, last_reported_slot);
        }

        self.queue_nsync = self.queue.queue_num_elements();

        if self.queue_nsync > 0 {
            self.queue_push_event(EV_SYN, SYN_REPORT, 0);
            self.queue_nsync += 1;
        }

        rc
    }

    fn update_key_state(&mut self, e: &InputEvent) -> i32 {
        if !self.has_event_type(EV_KEY) {
            return 1;
        }

        if e.code > KEY_MAX {
            return 1;
        }

        set_bit_state(&mut self.key_values, e.code as usize, e.value != 0);

        0
    }

    fn update_mt_state(&mut self, e: &InputEvent) -> i32 {
        if e.code == ABS_MT_SLOT && self.num_slots > -1 {
            self.current_slot = e.value;
            // sync abs_info with the current slot values
            for i in ABS_MT_SLOT + 1..=ABS_MT_MAX {
                if self.has_event_code(EV_ABS, i) {
                    self.abs_info[i as usize].value =
                        self.mt_slot_vals[self.slot_value(self.current_slot, i)];
                }
            }

            return 0;
        }

        if self.current_slot == -1 {
            return 1;
        }

        let idx = self.slot_value(self.current_slot, e.code);
        self.mt_slot_vals[idx] = e.value;

        0
    }

    fn update_abs_state(&mut self, e: &InputEvent) -> i32 {
        if !self.has_event_type(EV_ABS) {
            return 1;
        }

        if e.code > ABS_MAX {
            return 1;
        }

        if (ABS_MT_MIN..=ABS_MT_MAX).contains(&e.code) {
            self.update_mt_state(e);
        }

        self.abs_info[e.code as usize].value = e.value;

        0
    }

    fn update_led_state(&mut self, e: &InputEvent) -> i32 {
        if !self.has_event_type(EV_LED) {
            return 1;
        }

        if e.code > LED_MAX {
            return 1;
        }

        set_bit_state(&mut self.led_values, e.code as usize, e.value != 0);

        0
    }

    fn update_sw_state(&mut self, e: &InputEvent) -> i32 {
        if !self.has_event_type(EV_SW) {
            return 1;
        }

        if e.code > SW_MAX {
            return 1;
        }

        set_bit_state(&mut self.sw_values, e.code as usize, e.value != 0);

        0
    }

    fn update_state(&mut self, e: &InputEvent) -> i32 {
        let rc = match e.type_ {
            EV_SYN | EV_REL => 0,
            EV_KEY => self.update_key_state(e),
            EV_ABS => self.update_abs_state(e),
            EV_LED => self.update_led_state(e),
            EV_SW => self.update_sw_state(e),
            _ => 0,
        };

        self.last_event_time = (e.input_event_sec, e.input_event_usec);

        rc
    }

    /// Sanitize/modify events where needed.
    fn sanitize_event(&self, ev: &mut InputEvent, sync_state: SyncState) -> EventFilterStatus {
        if !self.has_event_code(ev.type_, ev.code) {
            return EventFilterStatus::Discard;
        }

        if self.num_slots > -1
            && event_is_code(ev, EV_ABS, ABS_MT_SLOT)
            && (ev.value < 0 || ev.value >= self.num_slots)
        {
            log_bug!(
                Some(self),
                "sanitize_event",
                "Device \"{}\" received an invalid slot index {}.Capping to announced max slot number {}.\n",
                self.get_name(),
                ev.value,
                self.num_slots - 1
            );
            ev.value = self.num_slots - 1;
            return EventFilterStatus::Modified;

            // Drop any invalid tracking IDs, they are only supposed to go from
            // N to -1 or from -1 to N. Never from -1 to -1, or N to M. Very
            // unlikely to ever happen from a real device.
        }

        if sync_state == SyncState::None
            && self.num_slots > -1
            && event_is_code(ev, EV_ABS, ABS_MT_TRACKING_ID)
            && ((ev.value == -1
                && self.mt_slot_vals[self.slot_value(self.current_slot, ABS_MT_TRACKING_ID)] == -1)
                || (ev.value != -1
                    && self.mt_slot_vals[self.slot_value(self.current_slot, ABS_MT_TRACKING_ID)]
                        != -1))
        {
            log_bug!(
                Some(self),
                "sanitize_event",
                "Device \"{}\" received a double tracking ID {} in slot {}.\n",
                self.get_name(),
                ev.value,
                self.current_slot
            );
            return EventFilterStatus::Discard;
        }

        EventFilterStatus::None
    }

    /// `libevdev_next_event`.
    ///
    /// PORT: with `ReadFlag::FORCE_SYNC` libevdev leaves the caller's event untouched; the event returned here is all zeros.
    pub fn next_event(&mut self, flags: ReadFlag) -> Result<(ReadStatus, InputEvent), Errno> {
        let mut rc;
        let mut filter_status;
        let valid_flags =
            ReadFlag::NORMAL.0 | ReadFlag::SYNC.0 | ReadFlag::FORCE_SYNC.0 | ReadFlag::BLOCKING.0;
        let mut ev = InputEvent::default();

        if !self.initialized {
            log_bug!(
                Some(&*self),
                "libevdev_next_event",
                "device not initialized. call libevdev_set_fd() first\n"
            );
            return Err(Errno::BADF);
        }

        if self.fd < 0 {
            return Err(Errno::BADF);
        }

        if flags.0 & valid_flags == 0 {
            log_bug!(
                Some(&*self),
                "libevdev_next_event",
                "invalid flags {:#x}.\n",
                flags.0
            );
            return Err(Errno::INVAL);
        }

        if flags.has(ReadFlag::SYNC) {
            if self.sync_state == SyncState::Needed {
                self.sync_state()?;
                self.sync_state = SyncState::InProgress;
            }

            if self.queue_nsync == 0 {
                self.sync_state = SyncState::None;
                return Err(Errno::AGAIN);
            }
        } else if self.sync_state != SyncState::None {
            // call update_state for all events here, otherwise the library has the wrong view
            // of the device too
            while let Some(mut e) = self.queue.queue_shift() {
                self.queue_nsync = self.queue_nsync.wrapping_sub(1);
                if self.sanitize_event(&mut e, self.sync_state) != EventFilterStatus::Discard {
                    self.update_state(&e);
                }
            }

            self.sync_state = SyncState::None;
        }

        // Always read in some more events. Best case this smoothes over a potential SYN_DROPPED,
        // worst case we don't read fast enough and end up with SYN_DROPPED anyway.
        //
        // Except if the fd is in blocking mode and we still have events from the last read, don't
        // read in any more.
        loop {
            if self.queue.queue_num_elements() == 0 {
                match self.read_more_events() {
                    Err(e) if e != Errno::AGAIN => return Err(e),
                    _ => {}
                }
            }

            if flags.has(ReadFlag::FORCE_SYNC) {
                self.sync_state = SyncState::Needed;
                return Ok((ReadStatus::Sync, ev));
            }

            let Some(e) = self.queue.queue_shift() else {
                return Err(Errno::AGAIN);
            };
            ev = e;

            filter_status = self.sanitize_event(&mut ev, self.sync_state);
            if filter_status != EventFilterStatus::Discard {
                self.update_state(&ev);
            }

            // if we disabled a code, get the next event instead
            if !(filter_status == EventFilterStatus::Discard
                || !self.has_event_code(ev.type_, ev.code))
            {
                break;
            }
        }

        rc = ReadStatus::Success;
        if ev.type_ == EV_SYN && ev.code == SYN_DROPPED {
            self.sync_state = SyncState::Needed;
            rc = ReadStatus::Sync;
        }

        if flags.has(ReadFlag::SYNC) && self.queue_nsync > 0 {
            self.queue_nsync -= 1;
            rc = ReadStatus::Sync;
            if self.queue_nsync == 0 {
                self.sync_state = SyncState::None;
            }
        }

        Ok((rc, ev))
    }

    /// `libevdev_has_event_pending`.
    pub fn has_event_pending(&self) -> Result<bool, Errno> {
        if !self.initialized {
            log_bug!(
                Some(self),
                "libevdev_has_event_pending",
                "device not initialized. call libevdev_set_fd() first\n"
            );
            return Err(Errno::BADF);
        }

        if self.fd < 0 {
            return Err(Errno::BADF);
        }

        if self.queue.queue_num_elements() != 0 {
            return Ok(true);
        }

        self.backend.poll().map(|rc| rc != 0)
    }

    /// `libevdev_get_name`.
    pub fn get_name(&self) -> &str {
        self.name.as_deref().unwrap_or("")
    }

    /// `libevdev_get_phys`.
    pub fn get_phys(&self) -> Option<&str> {
        self.phys.as_deref()
    }

    /// `libevdev_get_uniq`.
    pub fn get_uniq(&self) -> Option<&str> {
        self.uniq.as_deref()
    }

    /// `libevdev_set_name`.
    pub fn set_name(&mut self, name: &str) {
        self.name = Some(name.to_owned());
    }

    /// `libevdev_set_phys`: `None` leaves the value unchanged.
    pub fn set_phys(&mut self, phys: Option<&str>) {
        let Some(phys) = phys else { return };
        self.phys = Some(phys.to_owned());
    }

    /// `libevdev_set_uniq`: `None` leaves the value unchanged.
    pub fn set_uniq(&mut self, uniq: Option<&str>) {
        let Some(uniq) = uniq else { return };
        self.uniq = Some(uniq.to_owned());
    }

    /// `libevdev_get_id_product`.
    pub fn get_id_product(&self) -> i32 {
        i32::from(self.ids.product)
    }

    /// `libevdev_get_id_vendor`.
    pub fn get_id_vendor(&self) -> i32 {
        i32::from(self.ids.vendor)
    }

    /// `libevdev_get_id_bustype`.
    pub fn get_id_bustype(&self) -> i32 {
        i32::from(self.ids.bustype)
    }

    /// `libevdev_get_id_version`.
    pub fn get_id_version(&self) -> i32 {
        i32::from(self.ids.version)
    }

    /// `libevdev_set_id_product`.
    pub fn set_id_product(&mut self, product_id: i32) {
        self.ids.product = product_id as u16;
    }

    /// `libevdev_set_id_vendor`.
    pub fn set_id_vendor(&mut self, vendor_id: i32) {
        self.ids.vendor = vendor_id as u16;
    }

    /// `libevdev_set_id_bustype`.
    pub fn set_id_bustype(&mut self, bustype: i32) {
        self.ids.bustype = bustype as u16;
    }

    /// `libevdev_set_id_version`.
    pub fn set_id_version(&mut self, version: i32) {
        self.ids.version = version as u16;
    }

    /// `libevdev_get_driver_version`.
    pub fn get_driver_version(&self) -> i32 {
        self.driver_version
    }

    /// `libevdev_has_property`.
    pub fn has_property(&self, prop: u16) -> bool {
        prop <= INPUT_PROP_MAX && bit_is_set(&self.props, prop as usize)
    }

    /// `libevdev_enable_property`.
    pub fn enable_property(&mut self, prop: u16) -> Result<(), Errno> {
        if prop > INPUT_PROP_MAX {
            return Err(Errno::INVAL);
        }

        set_bit(&mut self.props, prop as usize);
        Ok(())
    }

    /// `libevdev_disable_property`.
    pub fn disable_property(&mut self, prop: u16) -> Result<(), Errno> {
        if prop > INPUT_PROP_MAX {
            return Err(Errno::INVAL);
        }

        clear_bit(&mut self.props, prop as usize);
        Ok(())
    }

    /// `libevdev_has_event_type`.
    pub fn has_event_type(&self, type_: u16) -> bool {
        type_ == EV_SYN || (type_ <= EV_MAX && bit_is_set(&self.bits, type_ as usize))
    }

    /// `type_to_mask_const`: the code bits and maximum code of `type_`.
    fn type_to_mask_const(&self, type_: u16) -> Option<(&[u64], i32)> {
        let mask: &[u64] = match type_ {
            EV_ABS => &self.abs_bits,
            EV_REL => &self.rel_bits,
            EV_KEY => &self.key_bits,
            EV_LED => &self.led_bits,
            EV_MSC => &self.msc_bits,
            EV_SW => &self.sw_bits,
            EV_FF => &self.ff_bits,
            EV_REP => &self.rep_bits,
            EV_SND => &self.snd_bits,
            _ => return None,
        };
        Some((mask, event_type_get_max(type_)))
    }

    /// `type_to_mask`.
    fn type_to_mask(&mut self, type_: u16) -> Option<(&mut [u64], i32)> {
        let max = event_type_get_max(type_);
        let mask: &mut [u64] = match type_ {
            EV_ABS => &mut self.abs_bits,
            EV_REL => &mut self.rel_bits,
            EV_KEY => &mut self.key_bits,
            EV_LED => &mut self.led_bits,
            EV_MSC => &mut self.msc_bits,
            EV_SW => &mut self.sw_bits,
            EV_FF => &mut self.ff_bits,
            EV_REP => &mut self.rep_bits,
            EV_SND => &mut self.snd_bits,
            _ => return None,
        };
        Some((mask, max))
    }

    /// `libevdev_has_event_code`.
    pub fn has_event_code(&self, type_: u16, code: u16) -> bool {
        if !self.has_event_type(type_) {
            return false;
        }

        if type_ == EV_SYN {
            return true;
        }

        let Some((mask, max)) = self.type_to_mask_const(type_) else {
            return false;
        };

        if max == -1 || i32::from(code) > max {
            return false;
        }

        bit_is_set(mask, code as usize)
    }

    /// `libevdev_get_event_value`: 0 for a type or code the device does
    /// not have.
    pub fn get_event_value(&self, type_: u16, code: u16) -> i32 {
        if !self.has_event_type(type_) || !self.has_event_code(type_, code) {
            return 0;
        }

        match type_ {
            EV_ABS => self.abs_info[code as usize].value,
            EV_KEY => i32::from(bit_is_set(&self.key_values, code as usize)),
            EV_LED => i32::from(bit_is_set(&self.led_values, code as usize)),
            EV_SW => i32::from(bit_is_set(&self.sw_values, code as usize)),
            EV_REP => match code {
                REP_DELAY => self.get_repeat().map_or(0, |(delay, _)| delay),
                REP_PERIOD => self.get_repeat().map_or(0, |(_, period)| period),
                _ => 0,
            },
            _ => 0,
        }
    }

    /// `libevdev_set_event_value`.
    pub fn set_event_value(&mut self, type_: u16, code: u16, value: i32) -> Result<(), Errno> {
        if !self.has_event_type(type_) || !self.has_event_code(type_, code) {
            return Err(Errno::INVAL);
        }

        let mut e = InputEvent {
            type_,
            code,
            value,
            ..Default::default()
        };

        if self.sanitize_event(&mut e, SyncState::None) != EventFilterStatus::None {
            return Err(Errno::INVAL);
        }

        let rc = match type_ {
            EV_ABS => self.update_abs_state(&e),
            EV_KEY => self.update_key_state(&e),
            EV_LED => self.update_led_state(&e),
            EV_SW => self.update_sw_state(&e),
            _ => -1,
        };

        if rc == 0 { Ok(()) } else { Err(Errno::INVAL) }
    }

    /// `libevdev_fetch_event_value`.
    pub fn fetch_event_value(&self, type_: u16, code: u16) -> Option<i32> {
        if self.has_event_type(type_) && self.has_event_code(type_, code) {
            return Some(self.get_event_value(type_, code));
        }

        None
    }

    /// `libevdev_get_slot_value`: 0 where libevdev's result is undefined.
    pub fn get_slot_value(&self, slot: u32, code: u16) -> i32 {
        if !self.has_event_type(EV_ABS) || !self.has_event_code(EV_ABS, code) {
            return 0;
        }

        if self.num_slots < 0 || slot >= self.num_slots as u32 {
            return 0;
        }

        if !(ABS_MT_MIN..=ABS_MT_MAX).contains(&code) {
            return 0;
        }

        self.mt_slot_vals[self.slot_value(slot as i32, code)]
    }

    /// `libevdev_set_slot_value`.
    pub fn set_slot_value(&mut self, slot: u32, code: u16, value: i32) -> Result<(), Errno> {
        if !self.has_event_type(EV_ABS) || !self.has_event_code(EV_ABS, code) {
            return Err(Errno::INVAL);
        }

        if self.num_slots == -1 || slot >= self.num_slots as u32 {
            return Err(Errno::INVAL);
        }

        if !(ABS_MT_MIN..=ABS_MT_MAX).contains(&code) {
            return Err(Errno::INVAL);
        }

        if code == ABS_MT_SLOT {
            if value < 0 || value >= self.get_num_slots() {
                return Err(Errno::INVAL);
            }
            self.current_slot = value;
        }

        let idx = self.slot_value(slot as i32, code);
        self.mt_slot_vals[idx] = value;

        Ok(())
    }

    /// `libevdev_fetch_slot_value`.
    pub fn fetch_slot_value(&self, slot: u32, code: u16) -> Option<i32> {
        if self.has_event_type(EV_ABS)
            && self.has_event_code(EV_ABS, code)
            && self.num_slots >= 0
            && slot < self.num_slots as u32
        {
            return Some(self.get_slot_value(slot, code));
        }

        None
    }

    /// `libevdev_get_num_slots`: -1 if the device has no slots.
    pub fn get_num_slots(&self) -> i32 {
        self.num_slots
    }

    /// `libevdev_get_current_slot`.
    pub fn get_current_slot(&self) -> i32 {
        self.current_slot
    }

    /// `libevdev_get_abs_info`: `None` if the axis is not enabled.
    pub fn get_abs_info(&self, code: u16) -> Option<&InputAbsinfo> {
        if !self.has_event_type(EV_ABS) || !self.has_event_code(EV_ABS, code) {
            return None;
        }

        Some(&self.abs_info[code as usize])
    }

    /// `libevdev_get_abs_maximum`.
    pub fn get_abs_maximum(&self, code: u16) -> i32 {
        self.get_abs_info(code).map_or(0, |a| a.maximum)
    }

    /// `libevdev_get_abs_minimum`.
    pub fn get_abs_minimum(&self, code: u16) -> i32 {
        self.get_abs_info(code).map_or(0, |a| a.minimum)
    }

    /// `libevdev_get_abs_fuzz`.
    pub fn get_abs_fuzz(&self, code: u16) -> i32 {
        self.get_abs_info(code).map_or(0, |a| a.fuzz)
    }

    /// `libevdev_get_abs_flat`.
    pub fn get_abs_flat(&self, code: u16) -> i32 {
        self.get_abs_info(code).map_or(0, |a| a.flat)
    }

    /// `libevdev_get_abs_resolution`.
    pub fn get_abs_resolution(&self, code: u16) -> i32 {
        self.get_abs_info(code).map_or(0, |a| a.resolution)
    }

    /// `libevdev_set_abs_maximum`.
    pub fn set_abs_maximum(&mut self, code: u16, val: i32) {
        if !self.has_event_code(EV_ABS, code) {
            return;
        }
        self.abs_info[code as usize].maximum = val;
    }

    /// `libevdev_set_abs_minimum`.
    pub fn set_abs_minimum(&mut self, code: u16, val: i32) {
        if !self.has_event_code(EV_ABS, code) {
            return;
        }
        self.abs_info[code as usize].minimum = val;
    }

    /// `libevdev_set_abs_fuzz`.
    pub fn set_abs_fuzz(&mut self, code: u16, val: i32) {
        if !self.has_event_code(EV_ABS, code) {
            return;
        }
        self.abs_info[code as usize].fuzz = val;
    }

    /// `libevdev_set_abs_flat`.
    pub fn set_abs_flat(&mut self, code: u16, val: i32) {
        if !self.has_event_code(EV_ABS, code) {
            return;
        }
        self.abs_info[code as usize].flat = val;
    }

    /// `libevdev_set_abs_resolution`.
    pub fn set_abs_resolution(&mut self, code: u16, val: i32) {
        if !self.has_event_code(EV_ABS, code) {
            return;
        }
        self.abs_info[code as usize].resolution = val;
    }

    /// `libevdev_set_abs_info`.
    pub fn set_abs_info(&mut self, code: u16, abs: &InputAbsinfo) {
        if !self.has_event_code(EV_ABS, code) {
            return;
        }

        self.abs_info[code as usize] = *abs;
    }

    /// `libevdev_enable_event_type`.
    pub fn enable_event_type(&mut self, type_: u16) -> Result<(), Errno> {
        if type_ > EV_MAX {
            return Err(Errno::INVAL);
        }

        if self.has_event_type(type_) {
            return Ok(());
        }

        let max = event_type_get_max(type_);
        if max == -1 {
            return Err(Errno::INVAL);
        }

        set_bit(&mut self.bits, type_ as usize);

        if type_ == EV_REP {
            let delay = 0;
            let period = 0;
            let _ = self.enable_event_code(EV_REP, REP_DELAY, Some(CodeData::Rep(delay)));
            let _ = self.enable_event_code(EV_REP, REP_PERIOD, Some(CodeData::Rep(period)));
        }
        Ok(())
    }

    /// `libevdev_disable_event_type`. Disabling `EV_SYN` fails.
    pub fn disable_event_type(&mut self, type_: u16) -> Result<(), Errno> {
        if type_ > EV_MAX || type_ == EV_SYN {
            return Err(Errno::INVAL);
        }

        let max = event_type_get_max(type_);
        if max == -1 {
            return Err(Errno::INVAL);
        }

        clear_bit(&mut self.bits, type_ as usize);

        Ok(())
    }

    /// `libevdev_enable_event_code`. `data` must be `CodeData::Abs` for
    /// `EV_ABS`, `CodeData::Rep` (or an absinfo, whose first member is
    /// read) for `EV_REP` and `None` otherwise.
    pub fn enable_event_code(
        &mut self,
        type_: u16,
        code: u16,
        data: Option<CodeData>,
    ) -> Result<(), Errno> {
        if self.enable_event_type(type_).is_err() {
            return Err(Errno::INVAL);
        }

        match type_ {
            EV_SYN => return Ok(()),
            EV_ABS | EV_REP => {
                if data.is_none() {
                    return Err(Errno::INVAL);
                }
                // PORT: libevdev reads an absinfo from whatever data points to; a repeat value for EV_ABS is rejected.
                if type_ == EV_ABS && matches!(data, Some(CodeData::Rep(_))) {
                    return Err(Errno::INVAL);
                }
            }
            _ => {
                if data.is_some() {
                    return Err(Errno::INVAL);
                }
            }
        }

        let Some((mask, max)) = self.type_to_mask(type_) else {
            return Err(Errno::INVAL);
        };

        if max == -1 || i32::from(code) > max {
            return Err(Errno::INVAL);
        }

        set_bit(mask, code as usize);

        if type_ == EV_ABS {
            let Some(CodeData::Abs(abs)) = data else {
                return Err(Errno::INVAL);
            };
            self.abs_info[code as usize] = abs;
            if code == ABS_MT_SLOT {
                if self.init_slots().is_err() {
                    return Err(Errno::INVAL);
                }
            } else if code == ABS_MT_TRACKING_ID {
                self.reset_tracking_ids();
            }
        } else if type_ == EV_REP {
            let value = match data {
                Some(CodeData::Rep(v)) => v,
                Some(CodeData::Abs(a)) => a.value,
                None => 0,
            };
            self.rep_values[code as usize] = value;
        }

        Ok(())
    }

    /// `libevdev_disable_event_code`. Disabling `EV_SYN` codes fails.
    pub fn disable_event_code(&mut self, type_: u16, code: u16) -> Result<(), Errno> {
        if type_ > EV_MAX || type_ == EV_SYN {
            return Err(Errno::INVAL);
        }

        let Some((mask, max)) = self.type_to_mask(type_) else {
            return Err(Errno::INVAL);
        };

        if max == -1 || i32::from(code) > max {
            return Err(Errno::INVAL);
        }

        clear_bit(mask, code as usize);

        if type_ == EV_ABS {
            if code == ABS_MT_SLOT {
                if self.init_slots().is_err() {
                    return Err(Errno::INVAL);
                }
            } else if code == ABS_MT_TRACKING_ID {
                self.reset_tracking_ids();
            }
        }

        Ok(())
    }

    /// `libevdev_kernel_set_abs_info`: writes the axis to the kernel and,
    /// on success, enables it in this representation.
    pub fn kernel_set_abs_info(&mut self, code: u16, abs: &InputAbsinfo) -> Result<(), Errno> {
        if !self.initialized {
            log_bug!(
                Some(&*self),
                "libevdev_kernel_set_abs_info",
                "device not initialized. call libevdev_set_fd() first\n"
            );
            return Err(Errno::BADF);
        }

        if self.fd < 0 {
            return Err(Errno::BADF);
        }

        if code > ABS_MAX {
            return Err(Errno::INVAL);
        }

        self.backend.sabs(code, abs)?;
        self.enable_event_code(EV_ABS, code, Some(CodeData::Abs(*abs)))
    }

    /// `libevdev_grab`.
    pub fn grab(&mut self, grab: GrabMode) -> Result<(), Errno> {
        if !self.initialized {
            log_bug!(
                Some(&*self),
                "libevdev_grab",
                "device not initialized. call libevdev_set_fd() first\n"
            );
            return Err(Errno::BADF);
        }

        if self.fd < 0 {
            return Err(Errno::BADF);
        }

        if grab != GrabMode::Grab && grab != GrabMode::Ungrab {
            log_bug!(
                Some(&*self),
                "libevdev_grab",
                "invalid grab parameter {:#x}\n",
                grab.0
            );
            return Err(Errno::INVAL);
        }

        if grab == self.grabbed {
            return Ok(());
        }

        let rc = if grab == GrabMode::Grab {
            self.backend.grab(1)
        } else {
            self.backend.grab(0)
        };

        if rc.is_ok() {
            self.grabbed = grab;
        }

        rc
    }

    /// `libevdev_get_repeat`: the repeat delay and period, if the device
    /// has `EV_REP`.
    pub fn get_repeat(&self) -> Option<(i32, i32)> {
        if !self.has_event_type(EV_REP) {
            return None;
        }

        Some((
            self.rep_values[REP_DELAY as usize],
            self.rep_values[REP_PERIOD as usize],
        ))
    }

    /// `libevdev_kernel_set_led_value`.
    pub fn kernel_set_led_value(&mut self, code: u16, value: LedValue) -> Result<(), Errno> {
        self.kernel_set_led_values(&[(code, value)])
    }

    /// `libevdev_kernel_set_led_values`: switches several LEDs at once.
    pub fn kernel_set_led_values(&mut self, leds: &[(u16, LedValue)]) -> Result<(), Errno> {
        let mut ev: Vec<InputEvent> = Vec::new();
        let mut rc = Ok(());

        if !self.initialized {
            log_bug!(
                Some(&*self),
                "libevdev_kernel_set_led_values",
                "device not initialized. call libevdev_set_fd() first\n"
            );
            return Err(Errno::BADF);
        }

        if self.fd < 0 {
            return Err(Errno::BADF);
        }

        for &(code, val) in leds {
            if code > LED_MAX {
                rc = Err(Errno::INVAL);
                break;
            }
            if val != LedValue::On && val != LedValue::Off {
                rc = Err(Errno::INVAL);
                break;
            }

            if self.has_event_code(EV_LED, code) {
                let value = i32::from(val == LedValue::On);
                match ev.iter_mut().find(|e| e.code == code) {
                    Some(e) => e.value = value,
                    None => ev.push(InputEvent {
                        type_: EV_LED,
                        code,
                        value,
                        ..Default::default()
                    }),
                }
            }
        }

        if rc.is_ok() && !ev.is_empty() {
            let nleds = ev.len();
            ev.push(InputEvent {
                type_: EV_SYN,
                code: SYN_REPORT,
                ..Default::default()
            });

            let written = self.backend.write(&ev);
            if let Ok(n) = written
                && n > 0
            {
                // last is EV_SYN
                for e in ev[..nleds].iter().rev() {
                    self.update_led_state(e);
                }
            }
            rc = written.map(|_| ());
        }

        rc
    }

    /// `libevdev_set_clock_id`.
    pub fn set_clock_id(&mut self, clockid: i32) -> Result<(), Errno> {
        if !self.initialized {
            log_bug!(
                Some(&*self),
                "libevdev_set_clock_id",
                "device not initialized. call libevdev_set_fd() first\n"
            );
            return Err(Errno::BADF);
        }

        if self.fd < 0 {
            return Err(Errno::BADF);
        }

        self.backend.sclockid(clockid)
    }

    /// Writes events to the fd, as `write(2)` on `libevdev_get_fd()` does
    /// (libinput writes `SW_LID` this way).
    pub fn write_events(&self, events: &[InputEvent]) -> Result<(), Errno> {
        // PORT: callers write(2) the fd directly; this goes through the backend so simulated devices receive it too.
        if self.fd < 0 {
            return Err(Errno::BADF);
        }
        self.backend.write(events).map(|_| ())
    }
}

/// `libevdev_event_is_type`.
pub fn event_is_type(ev: &InputEvent, type_: u16) -> bool {
    type_ < EV_CNT && ev.type_ == type_
}

/// `libevdev_event_is_code`.
pub fn event_is_code(ev: &InputEvent, type_: u16, code: u16) -> bool {
    if !event_is_type(ev, type_) {
        return false;
    }

    let max = event_type_get_max(type_);
    max > -1 && i32::from(code) <= max && ev.code == code
}

fn map_lookup(map: &'static [(u16, &'static str)], value: u16) -> Option<&'static str> {
    map.binary_search_by(|(v, _)| v.cmp(&value))
        .ok()
        .map(|i| map[i].1)
}

/// `libevdev_event_type_get_name`.
pub fn event_type_get_name(type_: u16) -> Option<&'static str> {
    if type_ > EV_MAX {
        return None;
    }

    map_lookup(EV_MAP, type_)
}

/// `libevdev_event_code_get_name`.
pub fn event_code_get_name(type_: u16, code: u16) -> Option<&'static str> {
    let max = event_type_get_max(type_);

    if max == -1 || i32::from(code) > max {
        return None;
    }

    map_lookup(event_type_map(type_)?, code)
}

/// `libevdev_event_value_get_name`: only `EV_ABS`/`ABS_MT_TOOL_TYPE` has
/// named values.
pub fn event_value_get_name(type_: u16, code: u16, value: i32) -> Option<&'static str> {
    // This is a simplified version because nothing else
    // is an enum like ABS_MT_TOOL_TYPE so we don't need
    // a generic lookup
    if type_ != EV_ABS || code != ABS_MT_TOOL_TYPE {
        return None;
    }

    if !(0..=MT_TOOL_MAX).contains(&value) {
        return None;
    }

    map_lookup(MT_TOOL_MAP, value as u16)
}

/// `libevdev_property_get_name`.
pub fn property_get_name(prop: u16) -> Option<&'static str> {
    if prop > INPUT_PROP_MAX {
        return None;
    }

    map_lookup(INPUT_PROP_MAP, prop)
}

/// `libevdev_event_type_get_max`: the highest code of `type_`, or -1.
pub fn event_type_get_max(type_: u16) -> i32 {
    if type_ > EV_MAX {
        return -1;
    }

    EV_MAX_TABLE[type_ as usize]
}
