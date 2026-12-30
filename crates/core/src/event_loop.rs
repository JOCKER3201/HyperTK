//! HyperTK, no upstream counterpart: the event loop.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, VecDeque};
use std::future::Future;
use std::io;
use std::ops::{BitAnd, BitOr};
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::Path;
use std::pin::pin;
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::task::{Context, Poll, Wake};
use std::time::{Duration, Instant};

use rustix::buffer::spare_capacity;
use rustix::event::epoll::{self, EventData, EventFlags};
use rustix::io::Errno;
use rustix::time::{
    Itimerspec, TimerfdClockId, TimerfdFlags, TimerfdTimerFlags, Timespec, timerfd_create,
    timerfd_settime,
};

use crate::channel::{self, Sender, Waker};
use crate::executor::{ExecShared, Task};
use crate::signal::{Signal, SignalInfo, SignalState};
use crate::timer::TimerShared;
use crate::watch::{WatchEvent, WatchMask, WatchState};

/// What a source waits for (`EPOLLIN`, `EPOLLOUT`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Interest(pub u32);

impl Interest {
    /// Nothing (the source stays registered but is not polled).
    pub const NONE: Interest = Interest(0);
    /// The fd is readable.
    pub const READABLE: Interest = Interest(1);
    /// The fd is writable.
    pub const WRITABLE: Interest = Interest(2);

    /// Whether every bit of `other` is set.
    pub const fn contains(self, other: Interest) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether no bit is set.
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl BitOr for Interest {
    type Output = Interest;
    fn bitor(self, rhs: Interest) -> Interest {
        Interest(self.0 | rhs.0)
    }
}

impl BitAnd for Interest {
    type Output = Interest;
    fn bitand(self, rhs: Interest) -> Interest {
        Interest(self.0 & rhs.0)
    }
}

/// What epoll reported for a source.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub struct Readiness(pub u32);

impl Readiness {
    /// Not ready (a [`Source`] is dispatched with this after a wait in
    /// which its fd did not become ready).
    pub const EMPTY: Readiness = Readiness(0);
    /// `EPOLLIN`.
    pub const READABLE: Readiness = Readiness(1);
    /// `EPOLLOUT`.
    pub const WRITABLE: Readiness = Readiness(2);
    /// `EPOLLHUP` or `EPOLLRDHUP`.
    pub const HANGUP: Readiness = Readiness(4);
    /// `EPOLLERR`.
    pub const ERROR: Readiness = Readiness(8);

    /// Whether every bit of `other` is set.
    pub const fn contains(self, other: Readiness) -> bool {
        self.0 & other.0 == other.0
    }

    /// Whether no bit is set.
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

impl BitOr for Readiness {
    type Output = Readiness;
    fn bitor(self, rhs: Readiness) -> Readiness {
        Readiness(self.0 | rhs.0)
    }
}

/// A source with a prepare/dispatch protocol around every wait, for fds
/// that need work before the loop sleeps (the Wayland connection:
/// `prepare_read` and `flush` before, `read_events` or `cancel_read` after).
pub trait Source: 'static {
    /// Called before every wait. Returns `true` when the source already has
    /// work (the loop then does not block in this iteration).
    fn prepare(&mut self) -> bool {
        false
    }

    /// Asked after every `prepare`: the interest to poll the fd with in this
    /// wait, `None` to keep the current one (the Wayland source adds
    /// `WRITABLE` while its output is blocked). The loop updates epoll only
    /// when the answer changes.
    fn interest(&self) -> Option<Interest> {
        None
    }

    /// Called after every wait with what epoll reported for the fd,
    /// [`Readiness::EMPTY`] when it did not become ready.
    fn dispatch(&mut self, readiness: Readiness);
}

/// The kind of a registration, for removal and `is_active`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Key {
    /// An fd entry (fds, sources, wakers, channels).
    Fd(u64),
    /// A pending idle callback.
    Idle(u64),
    /// A signal handler.
    Signal(u64),
    /// An inotify watch.
    Watch(u64),
}

/// A registered fd, source, idle callback, signal handler or watch.
/// Dropping it removes the registration (also from inside the
/// registration's own callback); [`Registration::detach`] keeps it for the
/// loop's lifetime.
///
/// A callback that captures a strong [`EventLoop`] handle forms a reference
/// cycle with the loop for as long as it stays registered: capture
/// [`EventLoop::current`] inside the callback instead when the registration
/// is detached.
#[must_use = "dropping a Registration removes it from the loop"]
pub struct Registration {
    owner: Weak<Inner>,
    key: Key,
    armed: bool,
}

impl Registration {
    fn new(owner: &Rc<Inner>, key: Key) -> Registration {
        Registration {
            owner: Rc::downgrade(owner),
            key,
            armed: true,
        }
    }

    /// Keeps the registration until the loop is dropped.
    pub fn detach(mut self) {
        self.armed = false;
    }

    /// Whether the registration is still in the loop (an idle callback is
    /// removed after it ran; an inotify watch once the kernel dropped it,
    /// right after its event with [`WatchMask::IGNORED`] was delivered).
    pub fn is_active(&self) -> bool {
        self.owner
            .upgrade()
            .is_some_and(|inner| inner.is_registered(self.key))
    }
}

impl Drop for Registration {
    fn drop(&mut self) {
        if self.armed
            && let Some(inner) = self.owner.upgrade()
        {
            inner.remove(self.key);
        }
    }
}

/// A callback registered with `add_idle`.
type IdleCallback = Box<dyn FnOnce()>;

/// What the loop does with the events of one fd.
#[derive(Clone)]
enum Handler {
    Callback(Rc<RefCell<dyn FnMut(Readiness)>>),
    Source(Rc<RefCell<dyn Source>>),
}

/// One fd of the epoll set (a duplicate owned by the loop).
struct FdEntry {
    fd: OwnedFd,
    interest: Interest,
    in_epoll: bool,
    handler: Handler,
}

/// The loop's state, shared by [`EventLoop`] handles and the registrations
/// (which hold it weakly).
pub(crate) struct Inner {
    epoll: OwnedFd,
    next_id: Cell<u64>,
    fds: RefCell<BTreeMap<u64, FdEntry>>,
    idles: RefCell<VecDeque<(u64, IdleCallback)>>,
    timers: RefCell<BTreeMap<(Instant, u64), Weak<TimerShared>>>,
    timerfd: OwnedFd,
    timer_armed: Cell<Option<Instant>>,
    /// `None` for a loop that takes no signals ([`EventLoop::new_without_signals`]).
    signals: RefCell<Option<SignalState>>,
    watches: RefCell<Option<WatchState>>,
    exec: Arc<ExecShared>,
    events: RefCell<Vec<epoll::Event>>,
    quit: Cell<Option<i32>>,
    running: Cell<bool>,
    active: Cell<bool>,
    dispatching: Cell<bool>,
    now: Cell<Instant>,
}

thread_local! {
    /// The calling thread's loop.
    static CURRENT: RefCell<Weak<Inner>> = const { RefCell::new(Weak::new()) };
}

/// The most epoll events fetched per wait (the rest stay ready for the next).
const EVENT_CAPACITY: usize = 64;

/// The smallest interval of a repeating timer.
const MIN_INTERVAL: Duration = Duration::from_micros(1);

fn epoll_flags(interest: Interest) -> EventFlags {
    let mut flags = EventFlags::empty();
    if interest.contains(Interest::READABLE) {
        flags |= EventFlags::IN | EventFlags::RDHUP;
    }
    if interest.contains(Interest::WRITABLE) {
        flags |= EventFlags::OUT;
    }
    flags
}

fn readiness_of(flags: EventFlags) -> Readiness {
    let mut bits = 0;
    if flags.intersects(EventFlags::IN | EventFlags::PRI) {
        bits |= Readiness::READABLE.0;
    }
    if flags.contains(EventFlags::OUT) {
        bits |= Readiness::WRITABLE.0;
    }
    if flags.intersects(EventFlags::HUP | EventFlags::RDHUP) {
        bits |= Readiness::HANGUP.0;
    }
    if flags.contains(EventFlags::ERR) {
        bits |= Readiness::ERROR.0;
    }
    Readiness(bits)
}

fn timespec_of(duration: Duration) -> Timespec {
    Timespec {
        tv_sec: i64::try_from(duration.as_secs()).unwrap_or(i64::MAX),
        tv_nsec: i64::from(duration.subsec_nanos()),
    }
}

/// `now + duration`, saturating far in the future instead of panicking.
pub(crate) fn instant_after(now: Instant, duration: Duration) -> Instant {
    now.checked_add(duration)
        .unwrap_or_else(|| now + Duration::from_secs(60 * 60 * 24 * 365 * 30))
}

/// Resets a flag when dropped (also while unwinding).
struct FlagGuard<'a>(&'a Cell<bool>);

impl Drop for FlagGuard<'_> {
    fn drop(&mut self) {
        self.0.set(false);
    }
}

impl Inner {
    fn create(take_signals: bool) -> io::Result<Rc<Inner>> {
        let epoll = epoll::create(epoll::CreateFlags::CLOEXEC)?;
        let timerfd = timerfd_create(
            TimerfdClockId::Monotonic,
            TimerfdFlags::CLOEXEC | TimerfdFlags::NONBLOCK,
        )?;
        let exec = Arc::new(ExecShared::new()?);
        let signals = if take_signals {
            Some(SignalState::new()?)
        } else {
            None
        };
        let inner = Rc::new(Inner {
            epoll,
            next_id: Cell::new(1),
            fds: RefCell::new(BTreeMap::new()),
            idles: RefCell::new(VecDeque::new()),
            timers: RefCell::new(BTreeMap::new()),
            timerfd,
            timer_armed: Cell::new(None),
            signals: RefCell::new(signals),
            watches: RefCell::new(None),
            exec,
            events: RefCell::new(Vec::with_capacity(EVENT_CAPACITY)),
            quit: Cell::new(None),
            running: Cell::new(false),
            active: Cell::new(false),
            dispatching: Cell::new(false),
            now: Cell::new(Instant::now()),
        });
        inner.register_internal_sources()?;
        Ok(inner)
    }

    /// The loop's own fds: the timerfd, the executor's eventfd, the signalfd.
    fn register_internal_sources(self: &Rc<Inner>) -> io::Result<()> {
        let weak = Rc::downgrade(self);
        let timer_weak = weak.clone();
        self.register_internal(&self.timerfd, move |_| {
            if let Some(inner) = timer_weak.upgrade() {
                inner.timer_armed.set(None);
                channel::drain_fd(&inner.timerfd);
            }
        })?;
        let exec = self.exec.clone();
        self.register_internal(self.exec.fd(), move |_| exec.drain())?;
        let signal_fd = match self.signals.borrow().as_ref() {
            Some(signals) => signals.fd().try_clone()?,
            None => return Ok(()),
        };
        let signal_weak = weak;
        self.register_internal(&signal_fd, move |_| {
            if let Some(inner) = signal_weak.upgrade() {
                inner.on_signals();
            }
        })?;
        Ok(())
    }

    fn register_internal(
        &self,
        fd: &OwnedFd,
        callback: impl FnMut(Readiness) + 'static,
    ) -> io::Result<()> {
        let dup = rustix::io::fcntl_dupfd_cloexec(fd, 0)?;
        self.add_entry(
            dup,
            Interest::READABLE,
            Handler::Callback(callback_rc(callback)),
        )?;
        Ok(())
    }

    pub(crate) fn alloc_id(&self) -> u64 {
        let id = self.next_id.get();
        self.next_id.set(id + 1);
        id
    }

    fn add_entry(&self, fd: OwnedFd, interest: Interest, handler: Handler) -> io::Result<u64> {
        let id = self.alloc_id();
        let mut entry = FdEntry {
            fd,
            interest: Interest(interest.0 & (Interest::READABLE.0 | Interest::WRITABLE.0)),
            in_epoll: false,
            handler,
        };
        self.sync_epoll(id, &mut entry)?;
        self.fds.borrow_mut().insert(id, entry);
        Ok(id)
    }

    /// Makes epoll's registration of `entry` match its interest.
    fn sync_epoll(&self, id: u64, entry: &mut FdEntry) -> io::Result<()> {
        if entry.interest.is_empty() {
            if entry.in_epoll {
                let _ = epoll::delete(&self.epoll, &entry.fd);
                entry.in_epoll = false;
            }
            return Ok(());
        }
        let data = EventData::new_u64(id);
        let flags = epoll_flags(entry.interest);
        if entry.in_epoll {
            epoll::modify(&self.epoll, &entry.fd, data, flags)?;
        } else {
            epoll::add(&self.epoll, &entry.fd, data, flags)?;
            entry.in_epoll = true;
        }
        Ok(())
    }

    fn set_entry_interest(&self, id: u64, interest: Interest) -> io::Result<()> {
        let interest = Interest(interest.0 & (Interest::READABLE.0 | Interest::WRITABLE.0));
        let mut fds = self.fds.borrow_mut();
        let entry = fds
            .get_mut(&id)
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "registration was removed"))?;
        if entry.interest == interest {
            return Ok(());
        }
        let previous = entry.interest;
        entry.interest = interest;
        self.sync_epoll(id, entry)
            .inspect_err(|_| entry.interest = previous)
    }

    fn is_registered(&self, key: Key) -> bool {
        match key {
            Key::Fd(id) => self.fds.borrow().contains_key(&id),
            Key::Idle(id) => self.idles.borrow().iter().any(|(idle, _)| *idle == id),
            Key::Signal(id) => self
                .signals
                .borrow()
                .as_ref()
                .is_some_and(|signals| signals.has_handler(id)),
            Key::Watch(id) => self
                .watches
                .borrow()
                .as_ref()
                .is_some_and(|watches| watches.contains(id)),
        }
    }

    fn remove(&self, key: Key) {
        match key {
            Key::Fd(id) => {
                let entry = self.fds.borrow_mut().remove(&id);
                if let Some(entry) = entry {
                    // The duplicate shares its open file description with the
                    // caller's fd: closing it would not drop the epoll
                    // registration, so it is deleted explicitly.
                    if entry.in_epoll {
                        let _ = epoll::delete(&self.epoll, &entry.fd);
                    }
                    // The handler (and what its closure owns) is dropped
                    // outside the map's borrow.
                    drop(entry);
                }
            }
            Key::Idle(id) => {
                let callback = {
                    let mut idles = self.idles.borrow_mut();
                    idles
                        .iter()
                        .position(|(idle, _)| *idle == id)
                        .and_then(|index| idles.remove(index))
                };
                drop(callback);
            }
            Key::Signal(id) => {
                let handler = self
                    .signals
                    .borrow_mut()
                    .as_mut()
                    .and_then(|signals| signals.remove_handler(id));
                drop(handler);
            }
            Key::Watch(id) => {
                let watcher = self
                    .watches
                    .borrow_mut()
                    .as_mut()
                    .and_then(|watches| watches.remove(id));
                drop(watcher);
            }
        }
    }

    pub(crate) fn schedule_timer(
        &self,
        shared: &Rc<TimerShared>,
        deadline: Instant,
        interval: Option<Duration>,
    ) {
        let mut timers = self.timers.borrow_mut();
        if let Some(old) = shared.deadline() {
            timers.remove(&(old, shared.id()));
        }
        shared.set_state(Some(deadline), interval);
        timers.insert((deadline, shared.id()), Rc::downgrade(shared));
    }

    pub(crate) fn unschedule_timer(&self, shared: &Rc<TimerShared>) {
        if let Some(old) = shared.deadline() {
            self.timers.borrow_mut().remove(&(old, shared.id()));
        }
        shared.set_state(None, None);
    }

    /// Arms the timerfd for the earliest deadline (or disarms it).
    fn arm_timerfd(&self, earliest: Option<Instant>, now: Instant) {
        if self.timer_armed.get() == earliest {
            return;
        }
        let value = match earliest {
            // A zero `it_value` would disarm the timer.
            Some(deadline) => timespec_of(
                deadline
                    .saturating_duration_since(now)
                    .max(Duration::from_nanos(1)),
            ),
            None => timespec_of(Duration::ZERO),
        };
        let spec = Itimerspec {
            it_interval: timespec_of(Duration::ZERO),
            it_value: value,
        };
        match timerfd_settime(&self.timerfd, TimerfdTimerFlags::empty(), &spec) {
            Ok(_) => self.timer_armed.set(earliest),
            Err(error) => log::warn!("timerfd_settime failed: {error}"),
        }
    }

    /// Runs every timer whose deadline is not after `now`, in deadline order.
    fn fire_timers(&self, now: Instant) {
        loop {
            let shared = {
                let mut timers = self.timers.borrow_mut();
                let Some(first) = timers.first_entry() else {
                    break;
                };
                if first.key().0 > now {
                    break;
                }
                first.remove().upgrade()
            };
            let Some(shared) = shared else {
                continue;
            };
            let (deadline, interval) = shared.state();
            let Some(deadline) = deadline else {
                continue;
            };
            match interval {
                Some(interval) => {
                    let next = next_repeat(deadline, interval, now);
                    shared.set_state(Some(next), Some(interval));
                    self.timers
                        .borrow_mut()
                        .insert((next, shared.id()), Rc::downgrade(&shared));
                }
                None => shared.set_state(None, None),
            }
            shared.call();
        }
        if self.timer_armed.get().is_some_and(|armed| armed <= now) {
            self.timer_armed.set(None);
        }
    }

    fn on_signals(&self) {
        let infos = self
            .signals
            .borrow()
            .as_ref()
            .map(SignalState::read)
            .unwrap_or_default();
        for info in infos {
            let handlers = self
                .signals
                .borrow()
                .as_ref()
                .map(|signals| signals.handlers_for(info.signal))
                .unwrap_or_default();
            if handlers.is_empty() {
                if matches!(info.signal, Signal::Term | Signal::Int) && self.quit.get().is_none() {
                    self.quit.set(Some(128 + info.signal.number()));
                }
                continue;
            }
            for (id, callback) in handlers {
                let registered = self
                    .signals
                    .borrow()
                    .as_ref()
                    .is_some_and(|signals| signals.has_handler(id));
                if !registered {
                    continue;
                }
                if let Ok(mut callback) = callback.try_borrow_mut() {
                    callback(&info);
                }
            }
        }
    }

    fn on_watch_events(&self) {
        let deliveries = {
            let mut watches = self.watches.borrow_mut();
            match watches.as_mut() {
                Some(watches) => watches.read_events(),
                None => return,
            }
        };
        for (id, callback, event) in deliveries {
            let still_there = self
                .watches
                .borrow()
                .as_ref()
                .is_some_and(|watches| watches.contains(id));
            if !still_there {
                continue;
            }
            if let Ok(mut callback) = callback.try_borrow_mut() {
                callback(&event);
            }
        }
        // Watches the kernel dropped (their `IGNORED` event was delivered
        // above) leave the loop, so that `Registration::is_active` says so.
        let dead = self
            .watches
            .borrow_mut()
            .as_mut()
            .map(|watches| watches.take_dead())
            .unwrap_or_default();
        drop(dead);
    }

    fn run_idle_callbacks(&self) {
        // Callbacks added by these callbacks run in the next iteration.
        let limit = self.next_id.get();
        loop {
            let next = {
                let mut idles = self.idles.borrow_mut();
                match idles.front() {
                    Some((id, _)) if *id < limit => idles.pop_front(),
                    _ => None,
                }
            };
            match next {
                Some((_, callback)) => callback(),
                None => break,
            }
        }
    }

    fn run_tasks(&self) {
        for runnable in self.exec.take_queue() {
            runnable.run();
        }
    }

    fn iterate(&self, timeout: Option<Duration>) -> io::Result<()> {
        self.now.set(Instant::now());
        self.run_idle_callbacks();

        // Sources: prepare, then adopt the interest they ask for.
        let sources: Vec<(u64, Rc<RefCell<dyn Source>>)> = self
            .fds
            .borrow()
            .iter()
            .filter_map(|(id, entry)| match &entry.handler {
                Handler::Source(source) => Some((*id, source.clone())),
                Handler::Callback(_) => None,
            })
            .collect();
        let mut prepared = Vec::with_capacity(sources.len());
        let mut have_work = false;
        for (id, source) in sources {
            if !self.fds.borrow().contains_key(&id) {
                continue;
            }
            let (work, interest) = match source.try_borrow_mut() {
                Ok(mut source) => (source.prepare(), source.interest()),
                Err(_) => continue,
            };
            have_work |= work;
            if let Some(interest) = interest
                && let Err(error) = self.set_entry_interest(id, interest)
            {
                log::warn!("cannot change the interest of a source: {error}");
            }
            prepared.push((id, source));
        }
        // A quit asked for by a callback of this iteration (an idle
        // callback, a source's prepare) ends `run` without waiting.
        have_work |=
            !self.idles.borrow().is_empty() || self.exec.has_work() || self.quit.get().is_some();

        // Timers: one timerfd for the earliest deadline.
        let before = Instant::now();
        let earliest = self
            .timers
            .borrow()
            .keys()
            .next()
            .map(|(deadline, _)| *deadline);
        let timers_due = earliest.is_some_and(|deadline| deadline <= before);
        if !timers_due {
            self.arm_timerfd(earliest, before);
        }

        let wait = if have_work || timers_due {
            Some(timespec_of(Duration::ZERO))
        } else {
            timeout.map(timespec_of)
        };
        let ready = self.wait(wait.as_ref())?;
        let now = Instant::now();
        self.now.set(now);

        // Ready fds.
        let mut source_readiness: Vec<(u64, Readiness)> = Vec::new();
        for (id, readiness) in ready {
            let handler = self
                .fds
                .borrow()
                .get(&id)
                .map(|entry| entry.handler.clone());
            match handler {
                Some(Handler::Callback(callback)) => {
                    if let Ok(mut callback) = callback.try_borrow_mut() {
                        callback(readiness);
                    }
                }
                Some(Handler::Source(_)) => source_readiness.push((id, readiness)),
                None => {}
            }
        }

        // Expired timers, then the sources.
        self.fire_timers(now);
        for (id, source) in prepared {
            if !self.fds.borrow().contains_key(&id) {
                continue;
            }
            let readiness = source_readiness
                .iter()
                .find(|(ready, _)| *ready == id)
                .map_or(Readiness::EMPTY, |(_, readiness)| *readiness);
            if let Ok(mut source) = source.try_borrow_mut() {
                source.dispatch(readiness);
            }
        }

        self.run_tasks();
        Ok(())
    }

    /// `epoll_wait`; `EINTR` counts as no events.
    fn wait(&self, timeout: Option<&Timespec>) -> io::Result<Vec<(u64, Readiness)>> {
        let mut events = std::mem::take(&mut *self.events.borrow_mut());
        events.clear();
        let result = epoll::wait(&self.epoll, spare_capacity(&mut events), timeout);
        let ready = match result {
            Ok(_) | Err(Errno::INTR) => events
                .iter()
                .map(|event| {
                    // The event is packed on x86-64: copy the fields out.
                    let (data, flags) = (event.data, event.flags);
                    (data.u64(), readiness_of(flags))
                })
                .collect(),
            Err(error) => {
                *self.events.borrow_mut() = events;
                return Err(error.into());
            }
        };
        *self.events.borrow_mut() = events;
        Ok(ready)
    }
}

impl Drop for Inner {
    fn drop(&mut self) {
        self.exec.close();
    }
}

/// The first repeat of a timer after `now`, a whole number of intervals
/// after `deadline` (missed expirations coalesce into one).
fn next_repeat(deadline: Instant, interval: Duration, now: Instant) -> Instant {
    let interval = interval.max(MIN_INTERVAL);
    let missed = now.saturating_duration_since(deadline).as_nanos() / interval.as_nanos() + 1;
    let total = interval.as_nanos().saturating_mul(missed);
    let seconds = u64::try_from(total / 1_000_000_000).unwrap_or(u64::MAX);
    // The remainder is below 1e9.
    let nanos = (total % 1_000_000_000) as u32;
    instant_after(deadline, Duration::new(seconds, nanos))
}

fn callback_rc(callback: impl FnMut(Readiness) + 'static) -> Rc<RefCell<dyn FnMut(Readiness)>> {
    Rc::new(RefCell::new(callback))
}

/// Wakes the loop's `block_on` and makes its executor run.
struct BlockOnWake {
    woken: AtomicBool,
    exec: Arc<ExecShared>,
}

impl Wake for BlockOnWake {
    fn wake(self: Arc<Self>) {
        self.wake_by_ref();
    }

    fn wake_by_ref(self: &Arc<Self>) {
        self.woken.store(true, Ordering::SeqCst);
        self.exec.notify();
    }
}

/// The event loop of one thread. Cheap to clone (a handle); `!Send`.
///
/// Callbacks run on the loop's thread and may call any method of the loop,
/// including dropping registrations and starting timers; only `run`,
/// `dispatch` and `block_on` must not be nested.
#[derive(Clone)]
pub struct EventLoop {
    inner: Rc<Inner>,
}

impl EventLoop {
    /// Creates the thread's loop: an epoll set, the executor's eventfd and a
    /// signalfd. Blocks SIGTERM, SIGINT and SIGCHLD in the calling thread
    /// (threads created afterwards inherit the mask, so call it first in
    /// `main`); without a handler, SIGTERM and SIGINT quit the loop with exit
    /// code 128 + signal number. Fails with `AlreadyExists` while another
    /// loop of the calling thread exists (a dropped loop can be replaced).
    pub fn new() -> io::Result<EventLoop> {
        if CURRENT.with(|current| current.borrow().upgrade().is_some()) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "this thread already has an event loop",
            ));
        }
        EventLoop::create(true)
    }

    /// Creates the thread's loop like [`EventLoop::new`], but one that takes
    /// no signals: it blocks none and has no signalfd, SIGTERM and SIGINT do
    /// not quit it, and [`EventLoop::add_signal`] fails with `Unsupported`.
    /// For a loop that runs inside another program's loop (HyperTK's
    /// embedded backend inside the compositor, whose own signalfd must get
    /// SIGTERM, SIGINT and SIGCHLD).
    pub fn new_without_signals() -> io::Result<EventLoop> {
        EventLoop::create(false)
    }

    fn create(take_signals: bool) -> io::Result<EventLoop> {
        if CURRENT.with(|current| current.borrow().upgrade().is_some()) {
            return Err(io::Error::new(
                io::ErrorKind::AlreadyExists,
                "this thread already has an event loop",
            ));
        }
        let inner = Inner::create(take_signals)?;
        CURRENT.with(|current| *current.borrow_mut() = Rc::downgrade(&inner));
        Ok(EventLoop { inner })
    }

    /// Stops being the calling thread's loop, when it is: [`EventLoop::current`]
    /// answers `None` and [`EventLoop::new`] may create another loop although
    /// handles of this one still exist (caches that outlive their owner).
    /// The loop keeps its registrations; it is simply no longer found.
    pub fn release_current(&self) {
        CURRENT.with(|current| {
            let mut current = current.borrow_mut();
            if std::ptr::eq(current.as_ptr(), Rc::as_ptr(&self.inner)) {
                *current = Weak::new();
            }
        });
    }

    /// The loop's epoll descriptor, for running the loop inside another
    /// one: it is readable whenever one of the loop's descriptors is ready,
    /// including its timer descriptor once the earliest timer that the last
    /// iteration armed is due. The other loop calls
    /// [`EventLoop::dispatch`] with a zero timeout when it is readable, and
    /// also at [`EventLoop::next_deadline`] (timers started since the last
    /// iteration and idle callbacks do not make it readable).
    pub fn poll_fd(&self) -> BorrowedFd<'_> {
        self.inner.epoll.as_fd()
    }

    /// When the loop next has work without any descriptor becoming ready:
    /// now while idle callbacks or runnable tasks are pending, else the
    /// earliest timer deadline; `None` when there is neither. Together with
    /// [`EventLoop::poll_fd`] it is what another loop waits for.
    pub fn next_deadline(&self) -> Option<Instant> {
        let inner = &*self.inner;
        if !inner.idles.borrow().is_empty() || inner.exec.has_work() {
            return Some(Instant::now());
        }
        inner
            .timers
            .borrow()
            .keys()
            .next()
            .map(|(deadline, _)| *deadline)
    }

    /// The loop of the calling thread, if it has one.
    pub fn current() -> Option<EventLoop> {
        CURRENT
            .with(|current| current.borrow().upgrade())
            .map(|inner| EventLoop { inner })
    }

    /// Runs until [`EventLoop::quit`]; returns the exit code given to it.
    /// A `quit` made before `run` makes it return at once. Panics when
    /// called from inside one of the loop's callbacks or while the loop
    /// already runs.
    pub fn run(&self) -> io::Result<i32> {
        let inner = &*self.inner;
        assert!(
            !inner.dispatching.get() && !inner.active.get(),
            "EventLoop::run called while the loop is already running"
        );
        inner.active.set(true);
        inner.running.set(true);
        let _active = FlagGuard(&inner.active);
        let _running = FlagGuard(&inner.running);
        loop {
            if let Some(code) = inner.quit.take() {
                return Ok(code);
            }
            self.dispatch_unchecked(None)?;
        }
    }

    /// Makes [`EventLoop::run`] return `code` after the current iteration.
    pub fn quit(&self, code: i32) {
        self.inner.quit.set(Some(code));
    }

    /// Whether [`EventLoop::run`] is running.
    pub fn is_running(&self) -> bool {
        self.inner.running.get()
    }

    /// One iteration: idle callbacks, sources' `prepare`, `epoll_wait` (at
    /// most `timeout`, `None`: until something happens; zero when a source
    /// or idle callback has work), callbacks of ready fds, expired timers,
    /// sources' `dispatch`, runnable tasks. Panics when nested.
    pub fn dispatch(&self, timeout: Option<Duration>) -> io::Result<()> {
        assert!(
            !self.inner.active.get(),
            "EventLoop::dispatch called while the loop runs"
        );
        self.dispatch_unchecked(timeout)
    }

    fn dispatch_unchecked(&self, timeout: Option<Duration>) -> io::Result<()> {
        let inner = &*self.inner;
        assert!(
            !inner.dispatching.replace(true),
            "EventLoop::dispatch called from inside a callback of the loop"
        );
        let _dispatching = FlagGuard(&inner.dispatching);
        inner.iterate(timeout)
    }

    /// Runs the loop until `future` completes (startup, tests). Fails with
    /// `Interrupted` when the loop is asked to quit first (a SIGTERM
    /// without handler, [`EventLoop::quit`]); the quit request stays
    /// pending for [`EventLoop::run`]. Panics when nested.
    pub fn block_on<F: Future>(&self, future: F) -> io::Result<F::Output> {
        let inner = &*self.inner;
        assert!(
            !inner.dispatching.get() && !inner.active.get(),
            "EventLoop::block_on called while the loop is already running"
        );
        inner.active.set(true);
        let _active = FlagGuard(&inner.active);
        let mut future = pin!(future);
        let wake = Arc::new(BlockOnWake {
            woken: AtomicBool::new(true),
            exec: inner.exec.clone(),
        });
        let waker = std::task::Waker::from(wake.clone());
        let mut cx = Context::from_waker(&waker);
        loop {
            if wake.woken.swap(false, Ordering::SeqCst)
                && let Poll::Ready(output) = future.as_mut().poll(&mut cx)
            {
                return Ok(output);
            }
            if inner.quit.get().is_some() {
                return Err(io::Error::new(
                    io::ErrorKind::Interrupted,
                    "the event loop was asked to quit",
                ));
            }
            self.dispatch_unchecked(None)?;
        }
    }

    /// Watches `fd` (through a duplicate made with `F_DUPFD_CLOEXEC`, so
    /// the caller keeps its fd); `callback` gets the readiness.
    pub fn add_fd(
        &self,
        fd: BorrowedFd<'_>,
        interest: Interest,
        callback: impl FnMut(Readiness) + 'static,
    ) -> io::Result<Registration> {
        let dup = rustix::io::fcntl_dupfd_cloexec(fd, 0)?;
        let id = self
            .inner
            .add_entry(dup, interest, Handler::Callback(callback_rc(callback)))?;
        Ok(Registration::new(&self.inner, Key::Fd(id)))
    }

    /// Watches `fd` with a [`Source`]'s prepare/dispatch protocol.
    pub fn add_source(
        &self,
        fd: BorrowedFd<'_>,
        interest: Interest,
        source: impl Source,
    ) -> io::Result<Registration> {
        let dup = rustix::io::fcntl_dupfd_cloexec(fd, 0)?;
        let source: Rc<RefCell<dyn Source>> = Rc::new(RefCell::new(source));
        let id = self
            .inner
            .add_entry(dup, interest, Handler::Source(source))?;
        Ok(Registration::new(&self.inner, Key::Fd(id)))
    }

    /// Changes what an fd registration waits for (`EPOLL_CTL_MOD`).
    pub fn set_interest(&self, registration: &Registration, interest: Interest) -> io::Result<()> {
        let ours = registration
            .owner
            .upgrade()
            .is_some_and(|owner| Rc::ptr_eq(&owner, &self.inner));
        match registration.key {
            Key::Fd(id) if ours => self.inner.set_entry_interest(id, interest),
            _ => Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "not an fd registration of this loop",
            )),
        }
    }

    /// Runs `callback` once at the start of the next iteration, before the
    /// loop waits.
    pub fn add_idle(&self, callback: impl FnOnce() + 'static) -> Registration {
        let id = self.inner.alloc_id();
        self.inner
            .idles
            .borrow_mut()
            .push_back((id, Box::new(callback)));
        Registration::new(&self.inner, Key::Idle(id))
    }

    /// Delivers `signal` through the loop's signalfd (blocking it in the
    /// calling thread when it is not one of the three blocked by
    /// [`EventLoop::new`]; threads that exist already keep their mask, so
    /// block it in them before they start). Several handlers of one signal
    /// all run. Standard signals coalesce: one SIGCHLD may stand for several
    /// children, so a handler reaps with `waitpid` until nothing is left.
    pub fn add_signal(
        &self,
        signal: Signal,
        callback: impl FnMut(&SignalInfo) + 'static,
    ) -> io::Result<Registration> {
        let id = self.inner.alloc_id();
        self.inner
            .signals
            .borrow_mut()
            .as_mut()
            .ok_or_else(|| {
                io::Error::new(
                    io::ErrorKind::Unsupported,
                    "this event loop takes no signals",
                )
            })?
            .add_handler(id, signal, Rc::new(RefCell::new(callback)))?;
        Ok(Registration::new(&self.inner, Key::Signal(id)))
    }

    /// Watches a file or directory with inotify. The watch ends when the
    /// kernel drops it (the file was deleted or its file system unmounted):
    /// the callback gets a last event with [`WatchMask::IGNORED`] set, and
    /// from then on [`Registration::is_active`] is false.
    pub fn watch_path(
        &self,
        path: &Path,
        mask: WatchMask,
        callback: impl FnMut(&WatchEvent) + 'static,
    ) -> io::Result<Registration> {
        let id = self.inner.alloc_id();
        let mut watches = self.inner.watches.borrow_mut();
        if watches.is_none() {
            let state = WatchState::new()?;
            let weak = Rc::downgrade(&self.inner);
            let fd = state.fd().try_clone()?;
            self.inner.register_internal(&fd, move |_| {
                if let Some(inner) = weak.upgrade() {
                    inner.on_watch_events();
                }
            })?;
            *watches = Some(state);
        }
        if let Some(state) = watches.as_mut() {
            state.add(id, path, mask, Rc::new(RefCell::new(callback)))?;
        }
        Ok(Registration::new(&self.inner, Key::Watch(id)))
    }

    /// An eventfd-backed waker for other threads; `callback` runs on this
    /// thread once per iteration in which the waker was woken.
    pub fn waker(&self, mut callback: impl FnMut() + 'static) -> io::Result<(Waker, Registration)> {
        let waker = Waker::new()?;
        let fd = rustix::io::fcntl_dupfd_cloexec(waker.fd(), 0)?;
        let watched = waker.clone();
        let handler = Handler::Callback(callback_rc(move |_| {
            watched.reset();
            callback();
        }));
        let id = self.inner.add_entry(fd, Interest::READABLE, handler)?;
        Ok((waker, Registration::new(&self.inner, Key::Fd(id))))
    }

    /// A channel from any thread to this loop: `callback` runs on this
    /// thread for every value sent, in order.
    pub fn channel<T: Send + 'static>(
        &self,
        callback: impl FnMut(T) + 'static,
    ) -> io::Result<(Sender<T>, Registration)> {
        let (sender, mut receiver) = channel::pair(callback)?;
        let fd = rustix::io::fcntl_dupfd_cloexec(sender.fd(), 0)?;
        let handler = Handler::Callback(callback_rc(move |_| receiver.drain()));
        let id = self.inner.add_entry(fd, Interest::READABLE, handler)?;
        Ok((sender, Registration::new(&self.inner, Key::Fd(id))))
    }

    /// Spawns a task on this loop's local executor (zbus futures, process
    /// pipes). It is polled on this thread whenever its waker fires, from
    /// any thread.
    pub fn spawn_local<F: Future + 'static>(&self, future: F) -> Task<F::Output> {
        self.inner.exec.spawn_local(future)
    }

    /// `CLOCK_MONOTONIC` at the start of the current iteration.
    pub fn now(&self) -> Instant {
        self.inner.now.get()
    }

    pub(crate) fn inner(&self) -> &Rc<Inner> {
        &self.inner
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repeats_land_on_the_interval_grid() {
        let start = Instant::now();
        let ten = Duration::from_millis(10);
        // Not yet expired: one interval after the deadline.
        assert_eq!(next_repeat(start, ten, start), start + ten);
        assert_eq!(next_repeat(start, ten, start + ten), start + ten * 2);
        // Four missed expirations coalesce into the next grid point.
        assert_eq!(
            next_repeat(start, ten, start + Duration::from_millis(45)),
            start + Duration::from_millis(50)
        );
    }

    #[test]
    fn a_zero_interval_does_not_divide_by_zero() {
        let start = Instant::now();
        let next = next_repeat(start, Duration::ZERO, start + Duration::from_millis(1));
        assert!(next > start + Duration::from_millis(1));
    }

    #[test]
    fn far_deadlines_do_not_overflow() {
        let now = Instant::now();
        assert!(instant_after(now, Duration::MAX) > now);
    }

    #[test]
    fn interest_and_readiness_bits() {
        let both = Interest::READABLE | Interest::WRITABLE;
        assert!(both.contains(Interest::READABLE));
        assert!(both.contains(Interest::WRITABLE));
        assert!(!Interest::READABLE.contains(Interest::WRITABLE));
        assert!(Interest::NONE.is_empty());
        assert_eq!(both & Interest::WRITABLE, Interest::WRITABLE);
        let ready = Readiness::READABLE | Readiness::HANGUP;
        assert!(ready.contains(Readiness::HANGUP));
        assert!(!ready.contains(Readiness::ERROR));
        assert!(Readiness::EMPTY.is_empty());
    }

    #[test]
    fn epoll_flags_translate() {
        assert_eq!(epoll_flags(Interest::NONE), EventFlags::empty());
        assert!(epoll_flags(Interest::READABLE).contains(EventFlags::IN));
        assert!(epoll_flags(Interest::WRITABLE).contains(EventFlags::OUT));
        assert_eq!(
            readiness_of(EventFlags::IN | EventFlags::HUP),
            Readiness::READABLE | Readiness::HANGUP
        );
        assert_eq!(readiness_of(EventFlags::ERR), Readiness::ERROR);
    }

    /// Whether `fd` is readable now (a zero-timeout poll).
    fn readable_now(fd: BorrowedFd<'_>) -> bool {
        let mut fds = [rustix::event::PollFd::new(
            &fd,
            rustix::event::PollFlags::IN,
        )];
        let zero = rustix::event::Timespec {
            tv_sec: 0,
            tv_nsec: 0,
        };
        rustix::event::poll(&mut fds, Some(&zero)).expect("poll") == 1
            && fds[0].revents().contains(rustix::event::PollFlags::IN)
    }

    #[test]
    fn next_deadline_is_now_with_work_else_the_earliest_timer() {
        let event_loop = EventLoop::new_without_signals().expect("loop");
        assert_eq!(event_loop.next_deadline(), None, "nothing to do");
        let later = crate::Timer::new(&event_loop, || {}).expect("timer");
        later.start(Duration::from_secs(60));
        let sooner = crate::Timer::new(&event_loop, || {}).expect("timer");
        sooner.start(Duration::from_secs(30));
        let before = Instant::now();
        let deadline = event_loop.next_deadline().expect("a timer is pending");
        assert!(deadline > before + Duration::from_secs(29));
        assert!(deadline <= Instant::now() + Duration::from_secs(30));
        let _idle = event_loop.add_idle(|| {});
        assert!(event_loop.next_deadline().expect("an idle callback") <= Instant::now());
        event_loop.dispatch(Some(Duration::ZERO)).expect("dispatch");
        assert!(event_loop.next_deadline().expect("the timers") > Instant::now());
        drop((later, sooner));
        assert_eq!(event_loop.next_deadline(), None, "stopped timers are gone");
    }

    #[test]
    fn the_poll_descriptor_becomes_readable_when_a_timer_is_due() {
        let event_loop = EventLoop::new_without_signals().expect("loop");
        let fired = Rc::new(Cell::new(0));
        let count = fired.clone();
        let timer =
            crate::Timer::new(&event_loop, move || count.set(count.get() + 1)).expect("timer");
        timer.start(Duration::from_millis(5));
        // The iteration arms the timer descriptor.
        event_loop.dispatch(Some(Duration::ZERO)).expect("dispatch");
        assert!(!readable_now(event_loop.poll_fd()));
        std::thread::sleep(Duration::from_millis(20));
        assert!(
            readable_now(event_loop.poll_fd()),
            "the due timer wakes the poll descriptor"
        );
        event_loop.dispatch(Some(Duration::ZERO)).expect("dispatch");
        assert_eq!(fired.get(), 1);
        assert!(
            !readable_now(event_loop.poll_fd()),
            "drained by the iteration"
        );
    }

    #[test]
    fn a_loop_without_signals_has_no_signalfd() {
        let event_loop = EventLoop::new_without_signals().expect("loop");
        assert!(event_loop.inner.signals.borrow().is_none());
        let error = event_loop.add_signal(Signal::Term, |_| {}).err();
        assert_eq!(error.map(|e| e.kind()), Some(io::ErrorKind::Unsupported));
    }

    #[test]
    fn a_released_loop_lets_the_thread_create_another() {
        let first = EventLoop::new_without_signals().expect("loop");
        assert_eq!(
            EventLoop::new_without_signals().err().map(|e| e.kind()),
            Some(io::ErrorKind::AlreadyExists)
        );
        assert!(EventLoop::current().is_some());
        first.release_current();
        assert!(EventLoop::current().is_none());
        let second = EventLoop::new_without_signals().expect("a new loop after the release");
        assert!(Rc::ptr_eq(
            &EventLoop::current().expect("current").inner,
            &second.inner
        ));
        // Releasing a loop that is not the current one changes nothing.
        first.release_current();
        assert!(EventLoop::current().is_some());
    }
}
