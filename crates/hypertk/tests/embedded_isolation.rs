//! HyperTK, no upstream counterpart: isolation of the embedded backend
//! (docs/EMBEDDED.md section 7): a panic in a shell call and in a loop wake
//! restarts the shell through the host's isolation, the restart counts in
//! the snapshot, the lock windows come back while locked, and a dropped
//! shell object leaves no thread-local, watch, timer or loop guard behind.
//!
//! The cases run twice: on hypertk-fake-host (`on_fake_host`), whose own
//! isolation catches the panic, restarts from the factory and keeps the
//! lock, in both its degraded and its loop-call modes; and on the same small
//! local host as in `embedded_backend.rs`, which also checks the loop driver
//! and the font database: every call runs under `catch_unwind`, and a panic
//! drops what the shell registered, drops the shell object and registers a
//! new one from the factory with `Snapshot::restarts` incremented and the
//! lock kept.

mod support {
    use std::cell::{Cell, RefCell};
    use std::collections::{BTreeMap, VecDeque};
    use std::os::fd::{AsRawFd, BorrowedFd, RawFd};
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::rc::Rc;
    use std::time::{Duration, Instant};

    use hypertk::embedded::contract::event_loop::{
        FdCallback, FdInterest, FdReadiness, TimerCallback,
    };
    use hypertk::embedded::contract::geometry::{Edges, Point, Size};
    use hypertk::embedded::contract::input::{CursorShape, GrabKind};
    use hypertk::embedded::contract::lock::{LockOwner, LockState};
    use hypertk::embedded::contract::output::{Mode, OutputInfo};
    use hypertk::embedded::contract::scene::{Element, SceneCommit};
    use hypertk::embedded::contract::{
        ElementId, Event, FdWatchId, GrabId, Host, HostError, InputDisposition, InputEvent,
        OutputId, Shell, ShellFactory, Snapshot, TimerId,
    };
    use hypertk::embedded::{LoopDriver, LoopGuard};

    /// An output of `width` x `height` logical pixels at `x`.
    pub fn output(id: i64, name: &str, x: f64, width: f64, height: f64) -> OutputInfo {
        let mut info = OutputInfo::default();
        info.id = OutputId(id);
        info.name = name.into();
        info.enabled = true;
        info.position = Point { x, y: 0.0 };
        info.logical_size = Size { width, height };
        info.scale = 1.0;
        let mut mode = Mode::default();
        mode.width = width as i32;
        mode.height = height as i32;
        mode.refresh_mhz = 60_000;
        info.mode = Some(mode);
        info
    }

    #[derive(Default)]
    pub struct HostState {
        pub calls: Vec<String>,
        pub scenes: BTreeMap<OutputId, Vec<Element>>,
        pub focus: Option<ElementId>,
        pub cursor: Option<CursorShape>,
        pub grabs: Vec<(GrabId, ElementId)>,
        pub reserved: BTreeMap<OutputId, Edges>,
        pub lock: LockState,
        pub events: VecDeque<Event>,
        pub watches: Vec<(FdWatchId, RawFd, FdCallback)>,
        pub timers: Vec<(TimerId, Duration, TimerCallback)>,
        next_id: u64,
    }

    impl HostState {
        fn next(&mut self) -> u64 {
            self.next_id += 1;
            self.next_id
        }

        /// How often `method` was called.
        pub fn count(&self, method: &str) -> usize {
            self.calls.iter().filter(|c| c.as_str() == method).count()
        }
    }

    /// A host without a device (module documentation); `event_loop`
    /// answers the contract 1.5 loop calls, otherwise they are
    /// `NotSupported` as in HyperWM today.
    pub struct TestHost {
        pub state: RefCell<HostState>,
        pub outputs: Vec<OutputInfo>,
        pub event_loop: bool,
    }

    impl TestHost {
        pub fn new(outputs: Vec<OutputInfo>, event_loop: bool) -> Rc<TestHost> {
            Rc::new(TestHost {
                state: RefCell::new(HostState::default()),
                outputs,
                event_loop,
            })
        }

        fn record(&self, method: &str) {
            self.state.borrow_mut().calls.push(method.to_owned());
        }

        /// The committed elements of `output`.
        pub fn scene(&self, output: i64) -> Vec<Element> {
            self.state
                .borrow()
                .scenes
                .get(&OutputId(output))
                .cloned()
                .unwrap_or_default()
        }
    }

    impl Host for TestHost {
        fn outputs(&self) -> Vec<OutputInfo> {
            self.outputs.clone()
        }

        fn output(&self, output: OutputId) -> Option<OutputInfo> {
            self.outputs.iter().find(|o| o.id == output).cloned()
        }

        fn commit_scene(&self, commit: SceneCommit) -> Result<(), HostError> {
            self.record("commit_scene");
            if !self.outputs.iter().any(|o| o.id == commit.output) {
                return Err(HostError::NoSuchOutput(commit.output));
            }
            self.state
                .borrow_mut()
                .scenes
                .insert(commit.output, commit.elements);
            Ok(())
        }

        fn schedule_frame(&self, _output: OutputId) -> Result<(), HostError> {
            self.record("schedule_frame");
            Err(HostError::NotSupported("schedule_frame"))
        }

        fn vulkan_device(&self) -> Option<hypertk::embedded::contract::render::VulkanDevice> {
            self.record("vulkan_device");
            None
        }

        fn set_reserved_area(&self, output: OutputId, edges: Edges) -> Result<(), HostError> {
            self.record("set_reserved_area");
            self.state.borrow_mut().reserved.insert(output, edges);
            Ok(())
        }

        fn set_keyboard_focus(&self, element: Option<ElementId>) -> Result<(), HostError> {
            self.record("set_keyboard_focus");
            let mut state = self.state.borrow_mut();
            if let Some(element) = element
                && !state.scenes.values().flatten().any(|e| e.id == element)
            {
                return Err(HostError::NoSuchElement(element));
            }
            state.focus = element;
            Ok(())
        }

        fn set_cursor_shape(&self, shape: CursorShape) -> Result<(), HostError> {
            self.record("set_cursor_shape");
            self.state.borrow_mut().cursor = Some(shape);
            Ok(())
        }

        fn grab_input(&self, element: ElementId, _kind: GrabKind) -> Result<GrabId, HostError> {
            self.record("grab_input");
            let mut state = self.state.borrow_mut();
            let grab = GrabId(state.next());
            state.grabs.push((grab, element));
            Ok(grab)
        }

        fn release_grab(&self, grab: GrabId) -> Result<(), HostError> {
            self.record("release_grab");
            self.state.borrow_mut().grabs.retain(|(g, _)| *g != grab);
            Ok(())
        }

        fn lock(&self) -> Result<(), HostError> {
            self.record("lock");
            let locked = LockState::Locked {
                owner: LockOwner::Shell,
                owner_gone: false,
            };
            let mut state = self.state.borrow_mut();
            if state.lock != locked {
                state.lock = locked;
                state.events.push_back(Event::LockChanged(locked));
            }
            Ok(())
        }

        fn unlock(&self) -> Result<(), HostError> {
            self.record("unlock");
            let mut state = self.state.borrow_mut();
            if state.lock.is_locked() {
                state.lock = LockState::Unlocked;
                state
                    .events
                    .push_back(Event::LockChanged(LockState::Unlocked));
            }
            Ok(())
        }

        fn lock_state(&self) -> LockState {
            self.state.borrow().lock
        }

        fn watch_fd(
            &self,
            fd: BorrowedFd<'_>,
            interest: FdInterest,
            callback: FdCallback,
        ) -> Result<FdWatchId, HostError> {
            self.record("watch_fd");
            if !self.event_loop {
                return Err(HostError::NotSupported("watch_fd"));
            }
            assert_eq!(interest, FdInterest::READABLE);
            let mut state = self.state.borrow_mut();
            let watch = FdWatchId(state.next());
            state.watches.push((watch, fd.as_raw_fd(), callback));
            Ok(watch)
        }

        fn unwatch_fd(&self, watch: FdWatchId) -> Result<(), HostError> {
            self.record("unwatch_fd");
            self.state
                .borrow_mut()
                .watches
                .retain(|(w, _, _)| *w != watch);
            Ok(())
        }

        fn add_timer(
            &self,
            deadline: Duration,
            callback: TimerCallback,
        ) -> Result<TimerId, HostError> {
            self.record("add_timer");
            if !self.event_loop {
                return Err(HostError::NotSupported("add_timer"));
            }
            let mut state = self.state.borrow_mut();
            let timer = TimerId(state.next());
            state.timers.push((timer, deadline, callback));
            Ok(timer)
        }

        fn remove_timer(&self, timer: TimerId) -> Result<(), HostError> {
            self.record("remove_timer");
            self.state
                .borrow_mut()
                .timers
                .retain(|(t, _, _)| *t != timer);
            Ok(())
        }
    }

    /// `CLOCK_MONOTONIC` now.
    pub fn monotonic_now() -> Duration {
        let ts = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
        Duration::new(ts.tv_sec as u64, ts.tv_nsec as u32)
    }

    /// Whether `fd` is readable now.
    fn readable(fd: RawFd) -> bool {
        // SAFETY: the shell keeps the watched descriptor open while it is
        // watched (the contract's rule).
        let fd = unsafe { BorrowedFd::borrow_raw(fd) };
        let mut fds = [rustix::event::PollFd::new(
            &fd,
            rustix::event::PollFlags::IN,
        )];
        rustix::event::poll(
            &mut fds,
            Some(&rustix::time::Timespec {
                tv_sec: 0,
                tv_nsec: 0,
            }),
        )
        .is_ok_and(|n| n > 0)
    }

    type Wait = (
        u64,
        Option<RawFd>,
        Option<Instant>,
        Option<Box<dyn FnOnce()>>,
    );

    /// A loop driver whose waits the harness runs (`run_driver`); its guards
    /// remove their wait when dropped.
    #[derive(Clone, Default)]
    pub struct TestDriver {
        pub waits: Rc<RefCell<Vec<Wait>>>,
        next: Rc<Cell<u64>>,
    }

    struct Guard {
        id: u64,
        waits: Rc<RefCell<Vec<Wait>>>,
    }

    impl Drop for Guard {
        fn drop(&mut self) {
            self.waits.borrow_mut().retain(|(id, ..)| *id != self.id);
        }
    }

    impl TestDriver {
        fn add(
            &self,
            fd: Option<RawFd>,
            at: Option<Instant>,
            wake: Box<dyn FnOnce()>,
        ) -> LoopGuard {
            let id = self.next.get() + 1;
            self.next.set(id);
            self.waits.borrow_mut().push((id, fd, at, Some(wake)));
            Box::new(Guard {
                id,
                waits: self.waits.clone(),
            })
        }
    }

    impl LoopDriver for TestDriver {
        fn when_readable(&self, fd: BorrowedFd<'_>, wake: Box<dyn FnOnce()>) -> LoopGuard {
            self.add(Some(fd.as_raw_fd()), None, wake)
        }

        fn at(&self, deadline: Instant, wake: Box<dyn FnOnce()>) -> LoopGuard {
            self.add(None, Some(deadline), wake)
        }
    }

    /// Runs shells on a [`TestHost`] with HyperWM's isolation rules.
    pub struct Harness {
        pub host: Rc<TestHost>,
        factory: ShellFactory,
        shell: RefCell<Option<Box<dyn Shell>>>,
        pub restarts: Cell<u32>,
    }

    impl Harness {
        pub fn start(host: Rc<TestHost>, factory: ShellFactory) -> Harness {
            let harness = Harness {
                host,
                factory,
                shell: RefCell::new(None),
                restarts: Cell::new(0),
            };
            harness.register();
            harness
        }

        fn snapshot(&self) -> Snapshot {
            let mut snapshot = Snapshot::default();
            snapshot.restarts = self.restarts.get();
            snapshot.outputs = self.host.outputs.clone();
            snapshot.focus.output = self.host.outputs.first().map(|o| o.id);
            snapshot.lock = self.host.state.borrow().lock;
            snapshot
        }

        fn register(&self) {
            let shell = (self.factory)();
            *self.shell.borrow_mut() = Some(shell);
            let host: Rc<dyn Host> = self.host.clone();
            let snapshot = self.snapshot();
            self.call(move |shell| shell.registered(host, snapshot));
        }

        /// A call into the shell under `catch_unwind`; `None` when it
        /// panicked (the shell is restarted then).
        pub fn call<R>(&self, f: impl FnOnce(&mut dyn Shell) -> R) -> Option<R> {
            let mut shell = self.shell.borrow_mut().take()?;
            let result = catch_unwind(AssertUnwindSafe(|| f(shell.as_mut())));
            match result {
                Ok(value) => {
                    *self.shell.borrow_mut() = Some(shell);
                    self.flush_events();
                    Some(value)
                }
                Err(_) => {
                    self.drop_shell(shell);
                    self.restarts.set(self.restarts.get() + 1);
                    self.register();
                    None
                }
            }
        }

        /// Drops what the shell registered, then the shell object.
        fn drop_shell(&self, shell: Box<dyn Shell>) {
            {
                let mut state = self.host.state.borrow_mut();
                state.scenes.clear();
                state.watches.clear();
                state.timers.clear();
                state.grabs.clear();
                state.focus = None;
                state.cursor = None;
                state.reserved.clear();
                state.events.clear();
            }
            if catch_unwind(AssertUnwindSafe(move || drop(shell))).is_err() {
                panic!("dropping the shell panicked");
            }
        }

        fn flush_events(&self) {
            loop {
                let Some(event) = self.host.state.borrow_mut().events.pop_front() else {
                    break;
                };
                if self.call(|shell| shell.event(&event)).is_none() {
                    break;
                }
            }
        }

        pub fn input(&self, event: InputEvent) -> Option<InputDisposition> {
            self.call(|shell| shell.input(&event))
        }

        /// One round of the host's loop: readable watches, due timers.
        pub fn run_loop(&self) {
            let ready: Vec<FdCallback> = self
                .host
                .state
                .borrow()
                .watches
                .iter()
                .filter(|(_, fd, _)| readable(*fd))
                .map(|(_, _, callback)| callback.clone())
                .collect();
            for callback in ready {
                self.call(|_| callback(FdReadiness::READABLE));
            }
            let now = monotonic_now();
            let due: Vec<TimerCallback> = {
                let mut state = self.host.state.borrow_mut();
                let (due, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut state.timers)
                    .into_iter()
                    .partition(|(_, deadline, _)| *deadline <= now);
                state.timers = rest;
                due.into_iter().map(|(_, _, callback)| callback).collect()
            };
            for callback in due {
                self.call(|_| callback());
            }
        }

        /// Drops the shell (as at shutdown, without restart).
        pub fn stop(&self) {
            if let Some(shell) = self.shell.borrow_mut().take() {
                self.drop_shell(shell);
            }
        }
    }
}

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::time::{Duration, Instant};

use hypertk::core::EventLoop;
use hypertk::embedded::contract::InputEvent;
use hypertk::embedded::contract::geometry::Point;
use hypertk::embedded::{EmbeddedContext, EmbeddedOptions, LoopDriver, shell_factory};
use hypertk::input::{InputEvent as ToolkitEvent, MotionAction};
use hypertk::prelude::*;
use hypertk::{
    Anchors, App, AppOptions, Error, Layer, LayerWindow, LayerWindowOptions, SessionLock,
};
use support::{Harness, TestDriver, TestHost, output};

type Start = Rc<dyn Fn(&App, &EmbeddedContext) -> Result<Box<dyn Any>, Error>>;

fn options() -> EmbeddedOptions {
    let app = AppOptions {
        app_id: "isolation-test".into(),
        disable_accessibility: true,
        ..AppOptions::default()
    };
    EmbeddedOptions::new("isolation-test", app)
}

fn host(event_loop: bool) -> Rc<TestHost> {
    TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 800.0, 600.0)], event_loop)
}

/// A bar whose input handler panics on the first registration.
fn panicking_bar(restarts_seen: Rc<RefCell<Vec<u32>>>) -> Start {
    Rc::new(move |app, context| {
        restarts_seen.borrow_mut().push(context.restarts());
        let bar = LayerWindow::new(
            app,
            LayerWindowOptions {
                layer: Layer::Top,
                anchors: Anchors::TOP | Anchors::LEFT | Anchors::RIGHT,
                size: Size::new(0.0, 40.0),
                namespace: "bar".into(),
                ..LayerWindowOptions::default()
            },
        )?;
        let first = context.restarts() == 0;
        bar.on_input(move |_, event| {
            if first
                && let ToolkitEvent::Motion(motion) = event
                && motion.action == MotionAction::HoverEnter
            {
                panic!("a test panic in a shell call");
            }
        })
        .detach();
        Ok(Box::new(bar))
    })
}

fn motion(x: f64, y: f64) -> InputEvent {
    InputEvent::PointerMotion {
        time_ms: 10,
        position: Point { x, y },
        delta: Point::default(),
        unaccelerated: Point::default(),
        device: None,
    }
}

#[test]
fn a_panic_in_a_shell_call_restarts_the_shell() {
    let host = host(false);
    let seen: Rc<RefCell<Vec<u32>>> = Rc::default();
    let harness = Harness::start(
        host.clone(),
        shell_factory(options(), panicking_bar(seen.clone())),
    );
    assert_eq!(host.scene(1).len(), 1);
    assert_eq!(harness.input(motion(10.0, 10.0)), None, "the call panicked");
    assert_eq!(harness.restarts.get(), 1);
    // The new shell object started from a snapshot that counts the restart.
    assert_eq!(*seen.borrow(), vec![0, 1]);
    assert_eq!(host.scene(1).len(), 1);
    assert!(App::current().is_some());
    assert_eq!(
        hypertk::embedded::current().map(|context| context.restarts()),
        Some(1)
    );
    harness.stop();
}

#[test]
fn a_panic_in_a_loop_wake_restarts_the_shell() {
    let host = host(true);
    let seen: Rc<RefCell<Vec<u32>>> = Rc::default();
    let record = seen.clone();
    let start: Start = Rc::new(move |app, context| {
        record.borrow_mut().push(context.restarts());
        let first = context.restarts() == 0;
        let timer = hypertk::core::Timer::new(&app.event_loop(), move || {
            if first {
                panic!("a test panic in a loop wake");
            }
        })?;
        timer.start(Duration::from_millis(2));
        Ok(Box::new(timer))
    });
    let harness = Harness::start(host.clone(), shell_factory(options(), start));
    let until = Instant::now() + Duration::from_secs(5);
    while harness.restarts.get() == 0 && Instant::now() < until {
        harness.run_loop();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(harness.restarts.get(), 1);
    assert_eq!(*seen.borrow(), vec![0, 1]);
    // The restarted shell watches its own loop again.
    assert_eq!(host.state.borrow().watches.len(), 1);
    harness.stop();
}

#[test]
fn the_lock_windows_come_back_while_locked() {
    let host = host(false);
    let locks: Rc<RefCell<Vec<SessionLock>>> = Rc::default();
    let keep = locks.clone();
    let seen: Rc<RefCell<Vec<u32>>> = Rc::default();
    let bar = panicking_bar(seen.clone());
    let locked_signals = Rc::new(Cell::new(0));
    let count = locked_signals.clone();
    let start: Start = Rc::new(move |app, context| {
        let value = bar(app, context)?;
        // Locks at the first start; a restarted shell finds the lock in
        // its snapshot and shows its lock screen again.
        let snapshot_locked = context.compositor().snapshot().lock.is_locked();
        if context.restarts() == 0 || snapshot_locked {
            let lock = SessionLock::lock(app)?;
            let count = count.clone();
            lock.locked()
                .connect(move |_| count.set(count.get() + 1))
                .detach();
            lock.per_screen(|_| {});
            keep.borrow_mut().push(lock);
        }
        Ok(value)
    });
    let harness = Harness::start(host.clone(), shell_factory(options(), start));
    let lock_elements = |host: &TestHost| host.scene(1).iter().filter(|e| e.lock_screen).count();
    assert_eq!(lock_elements(&host), 1);
    assert_eq!(locked_signals.get(), 1);
    // While locked only lock-screen elements take input: the panicking bar
    // is not reached.
    assert_eq!(
        harness.input(motion(10.0, 10.0)),
        Some(hypertk::embedded::contract::InputDisposition::Consume)
    );
    assert_eq!(harness.restarts.get(), 0);
    // A panic elsewhere: a dispatcher-like shell call of the test.
    harness.call(|_| panic!("a test panic while locked"));
    assert_eq!(harness.restarts.get(), 1);
    assert!(host.state.borrow().lock.is_locked());
    assert_eq!(lock_elements(&host), 1);
    assert_eq!(locked_signals.get(), 2);
    harness.stop();
}

#[test]
fn a_dropped_shell_leaves_no_thread_local() {
    let host = host(false);
    let seen: Rc<RefCell<Vec<u32>>> = Rc::default();
    let harness = Harness::start(host, shell_factory(options(), panicking_bar(seen)));
    assert!(App::current().is_some());
    assert!(EventLoop::current().is_some());
    hypertk::animation::set_duration_scale(0.25);
    harness.stop();
    assert!(App::current().is_none());
    assert!(EventLoop::current().is_none());
    assert!(hypertk::embedded::current().is_none());
    assert_eq!(hypertk::animation::duration_scale(), 1.0);
    let fonts = hypertk::elements::font_db().expect("an empty font database replaces the app's");
    assert!(
        fonts.borrow().faces().is_empty(),
        "the app's fonts are released"
    );
    assert!(
        hypertk::elements::image_loader().is_none(),
        "the image loader, which holds the app's loop, is gone"
    );
    // A new shell object starts on the same thread.
    let seen: Rc<RefCell<Vec<u32>>> = Rc::default();
    let host = support::TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 800.0, 600.0)], false);
    let harness = Harness::start(
        host.clone(),
        shell_factory(options(), panicking_bar(seen.clone())),
    );
    assert_eq!(*seen.borrow(), vec![0]);
    assert_eq!(host.scene(1).len(), 1);
    harness.stop();
    assert!(App::current().is_none());
}

#[test]
fn nothing_stays_armed_after_the_drop() {
    // On the host's loop calls.
    let host = host(true);
    let start: Start = Rc::new(|app, _| {
        let timer = hypertk::core::Timer::new(&app.event_loop(), || {})?;
        timer.start(Duration::from_secs(60));
        Ok(Box::new(timer))
    });
    let harness = Harness::start(host.clone(), shell_factory(options(), start.clone()));
    assert_eq!(host.state.borrow().watches.len(), 1);
    assert_eq!(host.state.borrow().timers.len(), 1);
    harness.stop();
    assert!(host.state.borrow().watches.is_empty());
    assert!(host.state.borrow().timers.is_empty());
    assert_eq!(host.state.borrow().count("unwatch_fd"), 1);
    // On a loop driver.
    let host = support::TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 800.0, 600.0)], false);
    let driver = TestDriver::default();
    let mut options = options();
    options.loop_driver = Some(Rc::new(driver.clone()) as Rc<dyn LoopDriver>);
    let harness = Harness::start(host, shell_factory(options, start));
    assert_eq!(driver.waits.borrow().len(), 2);
    harness.stop();
    assert!(driver.waits.borrow().is_empty());
}

// ------------------------------------------------------------------------
// The same isolation on hypertk-fake-host (docs/EMBEDDED.md section 4): the
// fake HyperWM catches the panic itself, drops the shell object, and
// registers a new one from the factory with the restart in its snapshot
// and the lock kept.

mod on_fake_host {
    use std::rc::Weak;

    use hypertk::embedded::LoopGuard;
    use hypertk::embedded::contract::Host;
    use hypertk::embedded::contract::lock::{LockOwner, LockState};
    use hypertk_fake_host::{FakeHost, FakeHostOptions, OutputSpec};

    use super::*;

    /// The degraded host's loop for the backend: the fake host's own
    /// `when_readable` and `at`, run by `FakeHost::run_loop`.
    struct FakeDriver(Weak<FakeHost>);

    impl LoopDriver for FakeDriver {
        fn when_readable(
            &self,
            fd: std::os::fd::BorrowedFd<'_>,
            wake: Box<dyn FnOnce()>,
        ) -> LoopGuard {
            match self.0.upgrade() {
                Some(host) => host.when_readable(fd, wake),
                None => Box::new(()),
            }
        }

        fn at(&self, deadline: Instant, wake: Box<dyn FnOnce()>) -> LoopGuard {
            match self.0.upgrade() {
                Some(host) => host.at(deadline, wake),
                None => Box::new(()),
            }
        }
    }

    const FIRST: hypertk::embedded::contract::OutputId = hypertk::embedded::contract::OutputId(1);

    fn fake(degraded: bool) -> (Rc<FakeHost>, EmbeddedOptions) {
        let mut host_options =
            FakeHostOptions::with_outputs(vec![OutputSpec::new("HEADLESS-1", 800, 600)]);
        host_options.degraded = degraded;
        let host = Rc::new(FakeHost::new(host_options));
        let mut options = options();
        if degraded {
            options.loop_driver =
                Some(Rc::new(FakeDriver(Rc::downgrade(&host))) as Rc<dyn LoopDriver>);
        }
        (host, options)
    }

    fn run_until(host: &FakeHost, done: impl Fn() -> bool) {
        let until = Instant::now() + Duration::from_secs(5);
        while !done() && Instant::now() < until {
            host.run_loop(Duration::from_millis(10));
        }
    }

    /// A start whose loop timer panics in the first shell object.
    fn panicking_timer(seen: Rc<RefCell<Vec<u32>>>, inner: Start) -> Start {
        Rc::new(move |app, context| {
            seen.borrow_mut().push(context.restarts());
            let value = inner(app, context)?;
            let first = context.restarts() == 0;
            let timer = hypertk::core::Timer::new(&app.event_loop(), move || {
                if first {
                    panic!("a test panic in a loop wake");
                }
            })?;
            timer.start(Duration::from_millis(2));
            Ok(Box::new((value, timer)))
        })
    }

    #[test]
    fn the_fake_host_restarts_a_shell_that_panics_in_a_call() {
        let _device = hypertk_fake_host::testing::one_device_at_a_time();
        let (host, options) = fake(true);
        let seen: Rc<RefCell<Vec<u32>>> = Rc::default();
        host.start_shell(shell_factory(options, panicking_bar(seen.clone())));
        assert_eq!(host.scene(FIRST).len(), 1);
        assert_eq!(
            host.offer_input(motion(10.0, 10.0)),
            hypertk::embedded::contract::InputDisposition::Pass,
            "the call panicked"
        );
        assert_eq!(host.restarts(), 1);
        assert!(host.shell_active());
        assert_eq!(*seen.borrow(), vec![0, 1]);
        assert_eq!(host.scene(FIRST).len(), 1);
        assert_eq!(
            hypertk::embedded::current().map(|context| context.restarts()),
            Some(1)
        );
        // The new object takes input and does not panic.
        assert_eq!(
            host.offer_input(motion(12.0, 10.0)),
            hypertk::embedded::contract::InputDisposition::Consume
        );
        host.stop_shell();
        assert!(App::current().is_none());
        assert!(EventLoop::current().is_none());
        assert!(hypertk::embedded::current().is_none());
        assert_eq!(host.armed(), (0, 0, 0));
    }

    #[test]
    fn the_fake_host_restarts_a_shell_that_panics_in_a_loop_wake() {
        let _device = hypertk_fake_host::testing::one_device_at_a_time();
        for degraded in [false, true] {
            let (host, options) = fake(degraded);
            let seen: Rc<RefCell<Vec<u32>>> = Rc::default();
            let start = panicking_timer(seen.clone(), Rc::new(|_, _| Ok(Box::new(()))));
            host.start_shell(shell_factory(options, start));
            run_until(&host, || host.restarts() > 0);
            assert_eq!(host.restarts(), 1, "degraded: {degraded}");
            assert_eq!(*seen.borrow(), vec![0, 1]);
            // The restarted object waits on its own loop again.
            let (watches, _, wakes) = host.armed();
            if degraded {
                assert!(wakes >= 1 && watches == 0);
            } else {
                assert_eq!(watches, 1);
            }
            host.stop_shell();
            assert_eq!(host.armed(), (0, 0, 0));
            assert!(App::current().is_none());
        }
    }

    #[test]
    fn the_fake_host_keeps_the_lock_and_the_lock_screen_comes_back() {
        let _device = hypertk_fake_host::testing::one_device_at_a_time();
        let (host, options) = fake(false);
        let seen: Rc<RefCell<Vec<u32>>> = Rc::default();
        let locks: Rc<RefCell<Vec<SessionLock>>> = Rc::default();
        let keep = locks.clone();
        let snapshots: Rc<RefCell<Vec<bool>>> = Rc::default();
        let record = snapshots.clone();
        let lock_start: Start = Rc::new(move |app, context| {
            let snapshot_locked = context.compositor().snapshot().lock.is_locked();
            record.borrow_mut().push(snapshot_locked);
            if context.restarts() == 0 || snapshot_locked {
                let lock = SessionLock::lock(app)?;
                lock.per_screen(|_| {});
                keep.borrow_mut().push(lock);
            }
            Ok(Box::new(()))
        });
        host.start_shell(shell_factory(
            options,
            panicking_timer(seen.clone(), lock_start),
        ));
        let lock_elements = || host.scene(FIRST).iter().filter(|e| e.lock_screen).count();
        assert_eq!(lock_elements(), 1);
        run_until(&host, || host.restarts() > 0);
        assert_eq!(host.restarts(), 1);
        // The lock survived the panic; the new object found it in its
        // snapshot and covers the outputs again.
        assert_eq!(*snapshots.borrow(), vec![false, true]);
        assert!(matches!(
            Host::lock_state(&*host),
            LockState::Locked {
                owner: LockOwner::Shell,
                ..
            }
        ));
        assert_eq!(lock_elements(), 1);
        assert_eq!(
            host.keyboard_focus(),
            host.scene(FIRST)
                .iter()
                .find(|e| e.lock_screen)
                .map(|e| e.id)
        );
        locks.borrow().last().expect("a lock").unlock();
        host.push_event(hypertk::embedded::contract::Event::Submap(String::new()));
        assert_eq!(lock_elements(), 0);
        host.stop_shell();
    }
}
