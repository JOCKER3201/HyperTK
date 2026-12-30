//! HyperTK, no upstream counterpart: the embedded backend against a host
//! without a device, as HyperWM answers today (docs/EMBEDDED.md sections 5
//! and 3.5): registration, elements per output, input, gestures, keyboard
//! focus, popup grabs, the lock, toplevels, the loop on the host's calls and
//! on a loop driver, and the degraded host.
//!
//! Most cases run on hypertk-fake-host (`on_fake_host`): degraded like
//! HyperWM today with the backend's loop on a `LoopDriver` over the fake
//! host's `when_readable` and `at`, or with its 1.5 loop calls run by
//! `FakeHost::run_loop`; the device case runs the test binary again with
//! the driver chosen in its environment (section 3.5). The cases the fake
//! host cannot express (methods refused one by one, a host without scene
//! commits, a device that appears later, a driver waking inside arming) use
//! a small local host (`support`): it records what the shell commits and
//! asks for, queues events until the running shell call returns, runs every
//! call under `catch_unwind` and restarts the shell from its factory, as
//! HyperWM's isolation does.

mod support {
    use std::cell::{Cell, RefCell};
    use std::collections::{BTreeMap, VecDeque};
    use std::os::fd::{AsRawFd, BorrowedFd, RawFd};
    use std::panic::{AssertUnwindSafe, catch_unwind};
    use std::rc::Rc;
    use std::sync::{Mutex, Once};
    use std::thread::ThreadId;
    use std::time::{Duration, Instant};

    use hypertk::embedded::contract::event_loop::{
        FdCallback, FdInterest, FdReadiness, TimerCallback,
    };
    use hypertk::embedded::contract::geometry::{Edges, Point, Size};
    use hypertk::embedded::contract::input::{CursorShape, GrabKind, KeyboardFocusMode};
    use hypertk::embedded::contract::lock::{LockOwner, LockState};
    use hypertk::embedded::contract::output::{Mode, OutputInfo};
    use hypertk::embedded::contract::scene::{Element, SceneCommit, SceneLayer};
    use hypertk::embedded::contract::{
        ElementId, Event, FdWatchId, GrabId, Host, HostError, InputDisposition, InputEvent,
        OutputId, Shell, ShellFactory, Snapshot, TimerId,
    };
    use hypertk::embedded::{LoopDriver, LoopGuard};

    /// Log lines of the calling thread (each test runs on its own).
    static LOGS: Mutex<Vec<(ThreadId, log::Level, String)>> = Mutex::new(Vec::new());

    struct Capture;

    impl log::Log for Capture {
        fn enabled(&self, metadata: &log::Metadata<'_>) -> bool {
            metadata.level() <= log::Level::Info
        }

        fn log(&self, record: &log::Record<'_>) {
            if self.enabled(record.metadata())
                && let Ok(mut logs) = LOGS.lock()
            {
                logs.push((
                    std::thread::current().id(),
                    record.level(),
                    record.args().to_string(),
                ));
            }
        }

        fn flush(&self) {}
    }

    /// Captures the log from now on.
    pub fn capture_log() {
        static INIT: Once = Once::new();
        INIT.call_once(|| {
            let _ = log::set_boxed_logger(Box::new(Capture));
            log::set_max_level(log::LevelFilter::Info);
        });
    }

    /// The info lines of this thread that contain `text`.
    pub fn info_lines(text: &str) -> usize {
        let me = std::thread::current().id();
        LOGS.lock().map_or(0, |logs| {
            logs.iter()
                .filter(|(id, level, line)| {
                    *id == me && *level == log::Level::Info && line.contains(text)
                })
                .count()
        })
    }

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
        /// The mode of the last focus given (contract 1.8).
        pub focus_mode: KeyboardFocusMode,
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
    /// `NotSupported` as in HyperWM today. With `refuse_scene` set,
    /// `commit_scene` answers `NotSupported` too (the trait's default); with
    /// `schedule_frames` set, `schedule_frame` succeeds (the test then calls
    /// `Shell::render` itself); the methods named in `refuse` answer
    /// `NotSupported`.
    pub struct TestHost {
        pub state: RefCell<HostState>,
        pub outputs: Vec<OutputInfo>,
        pub event_loop: bool,
        pub refuse_scene: Cell<bool>,
        pub schedule_frames: Cell<bool>,
        pub refuse: RefCell<Vec<&'static str>>,
        /// What `vulkan_device` answers (`None`, as HyperWM today, unless a
        /// device case hands it the fake host's device).
        pub device: RefCell<Option<hypertk::embedded::contract::render::VulkanDevice>>,
        /// What `input_layer_at` answers everywhere (contract 1.7; a new
        /// host answers `Some(SceneLayer::Desktop)`: nothing covers the
        /// shell). Not recorded: the shell asks on every pointer event.
        pub input_layer: Cell<Option<SceneLayer>>,
        /// `set_keyboard_focus` refuses to give an element the focus
        /// (`Locked`, as HyperWM answers while a client holds the lock);
        /// letting go is still taken.
        pub refuse_focus: Cell<bool>,
    }

    impl TestHost {
        pub fn new(outputs: Vec<OutputInfo>, event_loop: bool) -> Rc<TestHost> {
            Rc::new(TestHost {
                state: RefCell::new(HostState::default()),
                outputs,
                event_loop,
                refuse_scene: Cell::new(false),
                schedule_frames: Cell::new(false),
                refuse: RefCell::new(Vec::new()),
                device: RefCell::new(None),
                input_layer: Cell::new(Some(SceneLayer::Desktop)),
                refuse_focus: Cell::new(false),
            })
        }

        fn record(&self, method: &str) {
            self.state.borrow_mut().calls.push(method.to_owned());
        }

        /// Records the call; `NotSupported` when `method` is refused.
        fn call(&self, method: &'static str) -> Result<(), HostError> {
            self.record(method);
            if self.refuse.borrow().contains(&method) {
                return Err(HostError::NotSupported(method));
            }
            Ok(())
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
            if self.refuse_scene.get() {
                return Err(HostError::NotSupported("commit_scene"));
            }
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
            if self.schedule_frames.get() {
                return Ok(());
            }
            Err(HostError::NotSupported("schedule_frame"))
        }

        fn vulkan_device(&self) -> Option<hypertk::embedded::contract::render::VulkanDevice> {
            self.record("vulkan_device");
            self.device.borrow().clone()
        }

        fn set_reserved_area(&self, output: OutputId, edges: Edges) -> Result<(), HostError> {
            self.call("set_reserved_area")?;
            self.state.borrow_mut().reserved.insert(output, edges);
            Ok(())
        }

        fn set_keyboard_focus(&self, element: Option<ElementId>) -> Result<(), HostError> {
            self.call("set_keyboard_focus")?;
            if element.is_some() && self.refuse_focus.get() {
                return Err(HostError::Locked);
            }
            let mut state = self.state.borrow_mut();
            if let Some(element) = element
                && !state.scenes.values().flatten().any(|e| e.id == element)
            {
                return Err(HostError::NoSuchElement(element));
            }
            state.focus = element;
            Ok(())
        }

        /// Recorded as `set_keyboard_focus` too, so that the counts of the
        /// cases before contract 1.8 hold; the mode is kept.
        fn set_keyboard_focus_mode(
            &self,
            element: Option<ElementId>,
            mode: KeyboardFocusMode,
        ) -> Result<(), HostError> {
            self.set_keyboard_focus(element)?;
            if element.is_some() {
                self.state.borrow_mut().focus_mode = mode;
            }
            Ok(())
        }

        fn set_cursor_shape(&self, shape: CursorShape) -> Result<(), HostError> {
            self.call("set_cursor_shape")?;
            self.state.borrow_mut().cursor = Some(shape);
            Ok(())
        }

        fn input_layer_at(&self, _position: Point) -> Option<SceneLayer> {
            self.input_layer.get()
        }

        fn grab_input(&self, element: ElementId, _kind: GrabKind) -> Result<GrabId, HostError> {
            self.call("grab_input")?;
            let mut state = self.state.borrow_mut();
            let grab = GrabId(state.next());
            state.grabs.push((grab, element));
            Ok(grab)
        }

        fn release_grab(&self, grab: GrabId) -> Result<(), HostError> {
            self.call("release_grab")?;
            self.state.borrow_mut().grabs.retain(|(g, _)| *g != grab);
            Ok(())
        }

        fn lock(&self) -> Result<(), HostError> {
            self.call("lock")?;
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
            self.call("unlock")?;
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
            self.call("add_timer")?;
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
    /// remove their wait when dropped. With `sync` set, a wait that is ready
    /// when armed wakes inside `when_readable` or `at` (counted in
    /// `sync_wakes`) and its guard is inert.
    #[derive(Clone, Default)]
    pub struct TestDriver {
        pub waits: Rc<RefCell<Vec<Wait>>>,
        next: Rc<Cell<u64>>,
        pub sync: Rc<Cell<bool>>,
        pub sync_wakes: Rc<Cell<u32>>,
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
            let ready = fd.is_some_and(readable) || at.is_some_and(|at| at <= Instant::now());
            if self.sync.get() && ready {
                self.sync_wakes.set(self.sync_wakes.get() + 1);
                wake();
            } else {
                self.waits.borrow_mut().push((id, fd, at, Some(wake)));
            }
            Box::new(Guard {
                id,
                waits: self.waits.clone(),
            })
        }

        /// The waits on a descriptor.
        pub fn readable_waits(&self) -> usize {
            self.waits
                .borrow()
                .iter()
                .filter(|(_, fd, ..)| fd.is_some())
                .count()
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

        pub fn event(&self, event: Event) {
            self.call(|shell| shell.event(&event));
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

        /// One round of a [`TestDriver`]: its readable and due waits.
        pub fn run_driver(&self, driver: &TestDriver) {
            let now = Instant::now();
            let wakes: Vec<Box<dyn FnOnce()>> = driver
                .waits
                .borrow_mut()
                .iter_mut()
                .filter(|(_, fd, at, _)| fd.is_some_and(readable) || at.is_some_and(|at| at <= now))
                .filter_map(|(_, _, _, wake)| wake.take())
                .collect();
            for wake in wakes {
                self.call(move |_| wake());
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
use std::io;
use std::rc::Rc;
use std::time::{Duration, Instant};

use hypertk::embedded::contract::geometry::{Edges, Point};
use hypertk::embedded::contract::gesture::{
    GestureEvent, GestureKind, GesturePhase, GestureSource,
};
use hypertk::embedded::contract::input::{
    Axis, AxisSource, ButtonState, KeyState, KeyboardFocusMode,
};
use hypertk::embedded::contract::keyboard::{
    KeyboardState, Keymap as ContractKeymap, ModifierState,
};
use hypertk::embedded::contract::render::FrameContext;
use hypertk::embedded::contract::scene::{ElementRole, SceneLayer};
use hypertk::embedded::contract::{
    ElementId, Event, InputDisposition, InputEvent, OutputId, WindowId,
};
use hypertk::embedded::{EmbeddedContext, EmbeddedOptions, LoopDriver, shell_factory};
use hypertk::input::{
    InputEvent as ToolkitEvent, KeyState as ToolkitKeyState, Keysym, MotionAction,
};
use hypertk::prelude::*;
use hypertk::{
    Anchors, App, AppOptions, Error, KeyboardInteractivity, Layer, LayerWindow, LayerWindowOptions,
    PopupEdge, PopupOptions, PopupWindow, SessionLock, ToplevelOptions, ToplevelWindow,
};
use support::{Harness, TestDriver, TestHost, output};

type Start = Rc<dyn Fn(&App, &EmbeddedContext) -> Result<Box<dyn Any>, Error>>;

fn options() -> EmbeddedOptions {
    let app = AppOptions {
        app_id: "embedded-test".into(),
        disable_accessibility: true,
        ..AppOptions::default()
    };
    EmbeddedOptions::new("embedded-test", app)
}

fn start(host: Rc<TestHost>, options: EmbeddedOptions, start: Start) -> Harness {
    Harness::start(host, shell_factory(options, start))
}

fn layer(app: &App, layer: Layer, anchors: Anchors, size: Size) -> LayerWindowOptions {
    let _ = app;
    LayerWindowOptions {
        layer,
        anchors,
        size,
        namespace: "test".into(),
        ..LayerWindowOptions::default()
    }
}

#[test]
fn registration_names_the_contract_and_the_features() {
    let host = TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 800.0, 600.0)], false);
    let factory = shell_factory(options(), Rc::new(|_, _| Ok(Box::new(()) as Box<dyn Any>)));
    let shell = factory();
    let registration = shell.registration();
    assert_eq!(registration.name, "embedded-test");
    assert_eq!(
        registration.contract,
        hypertk::embedded::contract::CONTRACT_VERSION
    );
    assert!(registration.features.scene);
    assert!(registration.features.lock_screen);
    assert!(!registration.features.notifications);
    assert!(!registration.features.window_effects);
    assert_eq!(registration.restart_policy, None);
    drop(shell);
    // Registered, the app is the thread's and the embedding is visible.
    let seen: Rc<RefCell<Option<(bool, u32)>>> = Rc::default();
    let record = seen.clone();
    let harness = start(
        host,
        options(),
        Rc::new(move |app, context| {
            *record.borrow_mut() = Some((app.is_embedded(), context.restarts()));
            assert!(App::current().is_some());
            assert!(hypertk::embedded::current().is_some());
            // The inert connection offers no globals.
            assert!(app.globals().list().is_empty());
            assert!(app.seat().wl_seat().is_none());
            Ok(Box::new(()))
        }),
    );
    assert_eq!(*seen.borrow(), Some((true, 0)));
    harness.stop();
    assert!(App::current().is_none());
    assert!(hypertk::embedded::current().is_none());
}

#[test]
fn layer_windows_become_elements_per_output() {
    let host = TestHost::new(
        vec![
            output(1, "HEADLESS-1", 0.0, 800.0, 600.0),
            output(2, "HEADLESS-2", 800.0, 1000.0, 500.0),
        ],
        false,
    );
    let windows: Rc<RefCell<Vec<LayerWindow>>> = Rc::default();
    let keep = windows.clone();
    let harness = start(
        host.clone(),
        options(),
        Rc::new(move |app, _| {
            let mut made = Vec::new();
            let mut wallpaper = layer(app, Layer::Background, Anchors::ALL, Size::ZERO);
            wallpaper.role = ElementRole::Wallpaper;
            made.push(LayerWindow::new(app, wallpaper)?);
            let mut bar = layer(
                app,
                Layer::Top,
                Anchors::TOP | Anchors::LEFT | Anchors::RIGHT,
                Size::new(0.0, 40.0),
            );
            bar.exclusive_zone = 40;
            made.push(LayerWindow::new(app, bar)?);
            let mut keyboard = layer(
                app,
                Layer::Top,
                Anchors::BOTTOM | Anchors::LEFT | Anchors::RIGHT,
                Size::new(0.0, 200.0),
            );
            keyboard.z = Some(-1);
            made.push(LayerWindow::new(app, keyboard)?);
            let mut raised = layer(app, Layer::Top, Anchors::ALL, Size::ZERO);
            raised.raised = true;
            made.push(LayerWindow::new(app, raised)?);
            let shade = layer(app, Layer::Overlay, Anchors::TOP, Size::new(300.0, 100.0));
            made.push(LayerWindow::new(app, shade)?);
            let mut second = layer(app, Layer::Bottom, Anchors::NONE, Size::new(100.0, 50.0));
            second.output = Some("HEADLESS-2".into());
            made.push(LayerWindow::new(app, second)?);
            *keep.borrow_mut() = made;
            Ok(Box::new(()))
        }),
    );
    let first = host.scene(1);
    assert_eq!(first.len(), 5, "{first:#?}");
    assert_eq!(first[0].layer, SceneLayer::Desktop);
    assert_eq!(first[0].role, ElementRole::Wallpaper);
    assert_eq!(first[0].rect.width, 800.0);
    assert_eq!(first[1].layer, SceneLayer::Panel);
    assert_eq!((first[1].rect.y, first[1].rect.height), (0.0, 40.0));
    assert_eq!(first[2].layer, SceneLayer::Panel);
    assert_eq!(first[2].z, -1);
    assert_eq!(first[2].rect.y, 400.0);
    assert_eq!(first[3].layer, SceneLayer::Raised);
    // Placed under the bar's exclusive zone.
    assert_eq!((first[3].rect.y, first[3].rect.height), (40.0, 560.0));
    assert_eq!(first[4].layer, SceneLayer::Overlay);
    assert_eq!((first[4].rect.x, first[4].rect.width), (250.0, 300.0));
    assert!(first.iter().all(|e| e.image.is_none()));
    let second = host.scene(2);
    assert_eq!(second.len(), 1);
    assert_eq!(second[0].rect.x, 450.0);
    // The bar's zone is the shell's reserved area.
    let edges = host
        .state
        .borrow()
        .reserved
        .get(&hypertk::embedded::contract::OutputId(1))
        .copied();
    assert_eq!(edges.map(|e| e.top), Some(40));
    // Windows are sized from their rectangles.
    assert_eq!(windows.borrow()[1].size(), Size::new(800.0, 40.0));
    // z, raised and role are props.
    windows.borrow()[4].props().z.set(Some(3));
    harness.event(Event::Submap(String::new()));
    assert_eq!(host.scene(1)[4].z, 3);
    windows.borrow()[4].props().raised.set(true);
    harness.event(Event::Submap(String::new()));
    assert_eq!(host.scene(1)[4].layer, SceneLayer::Raised);
    // An input region maps to rectangles on the output.
    windows.borrow()[1].set_input_region(Some(&[Rect::new(0.0, 0.0, 100.0, 40.0)]));
    harness.event(Event::Submap(String::new()));
    assert!(matches!(
        &host.scene(1)[1].input,
        hypertk::embedded::contract::scene::InputRegion::Rects(rects) if rects.len() == 1
    ));
    harness.stop();
    let _ = Edges::default();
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

fn button(state: ButtonState) -> InputEvent {
    InputEvent::PointerButton {
        time_ms: 20,
        button: 0x110,
        state,
        device: None,
    }
}

#[test]
fn input_over_elements_is_consumed_and_elsewhere_passed() {
    let host = TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 800.0, 600.0)], false);
    let events: Rc<RefCell<Vec<MotionAction>>> = Rc::default();
    let seen = events.clone();
    let window: Rc<RefCell<Option<LayerWindow>>> = Rc::default();
    let keep = window.clone();
    let harness = start(
        host.clone(),
        options(),
        Rc::new(move |app, _| {
            let bar = LayerWindow::new(
                app,
                layer(
                    app,
                    Layer::Top,
                    Anchors::TOP | Anchors::LEFT | Anchors::RIGHT,
                    Size::new(0.0, 40.0),
                ),
            )?;
            let seen = seen.clone();
            bar.on_input(move |_, event| {
                if let ToolkitEvent::Motion(motion) = event {
                    seen.borrow_mut().push(motion.action);
                }
            })
            .detach();
            *keep.borrow_mut() = Some(bar);
            Ok(Box::new(()))
        }),
    );
    assert_eq!(
        harness.input(motion(100.0, 300.0)),
        Some(InputDisposition::Pass)
    );
    assert_eq!(
        harness.input(motion(100.0, 20.0)),
        Some(InputDisposition::Consume)
    );
    // The cursor of the window under the pointer.
    window
        .borrow()
        .as_ref()
        .expect("a window")
        .set_cursor(hypertk::input::CursorShape::Pointer);
    assert_eq!(
        host.state.borrow().cursor,
        Some(hypertk::embedded::contract::input::CursorShape::Pointer)
    );
    assert_eq!(
        harness.input(button(ButtonState::Pressed)),
        Some(InputDisposition::Consume)
    );
    // The press decides the release, even when the pointer left.
    assert_eq!(
        harness.input(motion(100.0, 300.0)),
        Some(InputDisposition::Consume)
    );
    assert_eq!(
        harness.input(button(ButtonState::Released)),
        Some(InputDisposition::Consume)
    );
    assert_eq!(
        *events.borrow(),
        vec![
            MotionAction::HoverEnter,
            MotionAction::HoverMove,
            MotionAction::Down,
            MotionAction::Move,
            MotionAction::Up
        ]
    );
    // A press outside passes, and so does its release.
    assert_eq!(
        harness.input(motion(100.0, 300.0)),
        Some(InputDisposition::Pass)
    );
    assert_eq!(
        harness.input(button(ButtonState::Pressed)),
        Some(InputDisposition::Pass)
    );
    assert_eq!(
        harness.input(button(ButtonState::Released)),
        Some(InputDisposition::Pass)
    );
    // Keys without keyboard focus pass.
    let key = InputEvent::Key {
        time_ms: 30,
        keycode: 30,
        state: KeyState::Pressed,
        device: None,
    };
    assert_eq!(harness.input(key), Some(InputDisposition::Pass));
    harness.stop();
}

fn scroll() -> InputEvent {
    InputEvent::PointerAxis {
        time_ms: 30,
        source: AxisSource::Wheel,
        axis: Axis::Vertical,
        delta: 15.0,
        value120: 120,
        inverted: false,
        device: None,
    }
}

/// Starts a shell whose only window is a background window over the whole
/// output that takes input everywhere, as the shell's desktop does; the
/// pointer actions it receives go to the returned list.
fn desktop_shell(host: &Rc<TestHost>) -> (Harness, Rc<RefCell<Vec<MotionAction>>>) {
    let events: Rc<RefCell<Vec<MotionAction>>> = Rc::default();
    let seen = events.clone();
    let harness = start(
        host.clone(),
        options(),
        Rc::new(move |app, _| {
            let desktop =
                LayerWindow::new(app, layer(app, Layer::Background, Anchors::ALL, Size::ZERO))?;
            let seen = seen.clone();
            desktop
                .on_input(move |_, event| {
                    if let ToolkitEvent::Motion(motion) = event {
                        seen.borrow_mut().push(motion.action);
                    }
                })
                .detach();
            Ok(Box::new(desktop))
        }),
    );
    assert_eq!(host.scene(1)[0].layer, SceneLayer::Desktop);
    (harness, events)
}

#[test]
fn input_over_a_covered_desktop_element_reaches_the_client() {
    let host = TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 800.0, 600.0)], false);
    let (harness, events) = desktop_shell(&host);
    // A client's window covers the desktop there: the host leaves the panel
    // layer and those above it to the shell, so the pointer and the press
    // are the client's.
    host.input_layer.set(Some(SceneLayer::Panel));
    assert_eq!(
        harness.input(motion(100.0, 300.0)),
        Some(InputDisposition::Pass)
    );
    assert_eq!(
        harness.input(button(ButtonState::Pressed)),
        Some(InputDisposition::Pass)
    );
    assert_eq!(
        harness.input(button(ButtonState::Released)),
        Some(InputDisposition::Pass)
    );
    assert!(events.borrow().is_empty(), "{:?}", events.borrow());
    // Nothing covers the desktop: the same press is the shell's.
    host.input_layer.set(Some(SceneLayer::Desktop));
    assert_eq!(
        harness.input(motion(100.0, 300.0)),
        Some(InputDisposition::Consume)
    );
    assert_eq!(
        harness.input(button(ButtonState::Pressed)),
        Some(InputDisposition::Consume)
    );
    assert_eq!(
        harness.input(button(ButtonState::Released)),
        Some(InputDisposition::Consume)
    );
    assert_eq!(
        *events.borrow(),
        vec![
            MotionAction::HoverEnter,
            MotionAction::HoverMove,
            MotionAction::Down,
            MotionAction::Up
        ]
    );
    harness.stop();
}

#[test]
fn a_window_that_opens_under_a_still_pointer_takes_the_press_and_the_scroll() {
    let host = TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 800.0, 600.0)], false);
    let (harness, events) = desktop_shell(&host);
    // The pointer rests over the desktop.
    assert_eq!(
        harness.input(motion(100.0, 300.0)),
        Some(InputDisposition::Consume)
    );
    // A client's window opens under it; the compositor sends no motion.
    host.input_layer.set(Some(SceneLayer::Panel));
    // The press is hit-tested where the pointer is: the client's, and the
    // desktop loses the hover.
    assert_eq!(
        harness.input(button(ButtonState::Pressed)),
        Some(InputDisposition::Pass)
    );
    assert_eq!(
        harness.input(button(ButtonState::Released)),
        Some(InputDisposition::Pass)
    );
    assert_eq!(harness.input(scroll()), Some(InputDisposition::Pass));
    assert_eq!(
        *events.borrow(),
        vec![
            MotionAction::HoverEnter,
            MotionAction::HoverMove,
            MotionAction::HoverExit
        ]
    );
    // The window closes again: the next scroll over the still pointer is the
    // desktop's, which gets the hover back.
    host.input_layer.set(Some(SceneLayer::Desktop));
    assert_eq!(harness.input(scroll()), Some(InputDisposition::Consume));
    assert_eq!(
        events.borrow()[3..],
        [MotionAction::HoverEnter, MotionAction::Scroll]
    );
    harness.stop();
}

#[test]
fn nothing_of_the_shell_takes_input_where_the_compositor_interface_does() {
    let host = TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 800.0, 600.0)], false);
    let (harness, events) = desktop_shell(&host);
    // The compositor's own interface (its overview) takes input there.
    host.input_layer.set(None);
    assert_eq!(
        harness.input(motion(100.0, 300.0)),
        Some(InputDisposition::Pass)
    );
    assert_eq!(
        harness.input(button(ButtonState::Pressed)),
        Some(InputDisposition::Pass)
    );
    assert_eq!(
        harness.input(button(ButtonState::Released)),
        Some(InputDisposition::Pass)
    );
    assert!(events.borrow().is_empty(), "{:?}", events.borrow());
    harness.stop();
}

fn gesture(phase: GesturePhase) -> InputEvent {
    let mut event = GestureEvent::new(
        5,
        GestureSource::Touchpad,
        GestureKind::Swipe { fingers: 3 },
        phase,
    );
    event.id = 7;
    InputEvent::Gesture(event)
}

#[test]
fn gestures_go_to_the_handler_first() {
    let host = TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 800.0, 600.0)], false);
    let phases: Rc<RefCell<Vec<GesturePhase>>> = Rc::default();
    let context: Rc<RefCell<Option<EmbeddedContext>>> = Rc::default();
    let keep = context.clone();
    let harness = start(
        host,
        options(),
        Rc::new(move |_, context| {
            *keep.borrow_mut() = Some(context.clone());
            Ok(Box::new(()))
        }),
    );
    // Without a handler every gesture passes.
    assert_eq!(
        harness.input(gesture(GesturePhase::Begin)),
        Some(InputDisposition::Pass)
    );
    assert_eq!(
        harness.input(gesture(GesturePhase::End)),
        Some(InputDisposition::Pass)
    );
    let seen = phases.clone();
    context
        .borrow()
        .as_ref()
        .expect("started")
        .set_gesture_handler(Some(Box::new(move |event| {
            seen.borrow_mut().push(event.phase);
            InputDisposition::Consume
        })));
    for phase in [GesturePhase::Begin, GesturePhase::Update, GesturePhase::End] {
        assert_eq!(
            harness.input(gesture(phase)),
            Some(InputDisposition::Consume)
        );
    }
    assert_eq!(
        *phases.borrow(),
        vec![GesturePhase::Begin, GesturePhase::Update, GesturePhase::End]
    );
    harness.stop();
}

#[test]
fn keyboard_focus_follows_interactivity_and_the_compositor() {
    let host = TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 800.0, 600.0)], false);
    let window: Rc<RefCell<Option<LayerWindow>>> = Rc::default();
    let keep = window.clone();
    let harness = start(
        host.clone(),
        options(),
        Rc::new(move |app, _| {
            let mut options = layer(app, Layer::Overlay, Anchors::ALL, Size::ZERO);
            options.keyboard = KeyboardInteractivity::Exclusive;
            *keep.borrow_mut() = Some(LayerWindow::new(app, options)?);
            Ok(Box::new(()))
        }),
    );
    let element = host.scene(1)[0].id;
    assert_eq!(host.state.borrow().focus, Some(element));
    assert!(window.borrow().as_ref().expect("a window").active());
    let key = |state| InputEvent::Key {
        time_ms: 30,
        keycode: 30,
        state,
        device: None,
    };
    assert_eq!(
        harness.input(key(KeyState::Pressed)),
        Some(InputDisposition::Consume)
    );
    assert_eq!(
        harness.input(key(KeyState::Released)),
        Some(InputDisposition::Consume)
    );
    let interactivity = |value| {
        window
            .borrow()
            .as_ref()
            .expect("a window")
            .props()
            .keyboard
            .set(value);
    };
    // Letting go returns the focus; asking again takes it.
    interactivity(KeyboardInteractivity::None);
    harness.event(Event::Submap(String::new()));
    assert_eq!(host.state.borrow().focus, None);
    assert!(!window.borrow().as_ref().expect("a window").active());
    interactivity(KeyboardInteractivity::Exclusive);
    harness.event(Event::Submap(String::new()));
    assert_eq!(host.state.borrow().focus, Some(element));
    assert_eq!(host.state.borrow().count("set_keyboard_focus"), 3);
    // A client took the keyboard: the host is told that the shell lets go,
    // and the shell does not take it back.
    harness.event(Event::WindowFocused(Some(WindowId(5))));
    assert!(!window.borrow().as_ref().expect("a window").active());
    assert_eq!(host.state.borrow().focus, None);
    assert_eq!(host.state.borrow().count("set_keyboard_focus"), 4);
    harness.event(Event::Submap(String::new()));
    assert_eq!(host.state.borrow().focus, None);
    assert_eq!(host.state.borrow().count("set_keyboard_focus"), 4);
    harness.stop();
}

/// Starts a shell whose only window is an on-demand bar along the top of
/// the output.
fn on_demand_bar(host: &Rc<TestHost>) -> (Harness, Rc<RefCell<Option<LayerWindow>>>) {
    let window: Rc<RefCell<Option<LayerWindow>>> = Rc::default();
    let keep = window.clone();
    let harness = start(
        host.clone(),
        options(),
        Rc::new(move |app, _| {
            let mut options = layer(
                app,
                Layer::Top,
                Anchors::TOP | Anchors::LEFT | Anchors::RIGHT,
                Size::new(0.0, 40.0),
            );
            options.keyboard = KeyboardInteractivity::OnDemand;
            *keep.borrow_mut() = Some(LayerWindow::new(app, options)?);
            Ok(Box::new(()))
        }),
    );
    (harness, window)
}

/// A click at (x, y); what the press was answered.
fn click(harness: &Harness, x: f64, y: f64) -> Option<InputDisposition> {
    harness.input(motion(x, y));
    let pressed = harness.input(button(ButtonState::Pressed));
    harness.input(button(ButtonState::Released));
    pressed
}

fn key_event(state: KeyState) -> InputEvent {
    InputEvent::Key {
        time_ms: 30,
        keycode: 30,
        state,
        device: None,
    }
}

#[test]
fn a_press_on_a_client_lets_the_on_demand_window_go() {
    let host = TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 800.0, 600.0)], false);
    let (harness, window) = on_demand_bar(&host);
    let element = host.scene(1)[0].id;
    let active = || window.borrow().as_ref().expect("a window").active();
    assert_eq!(host.state.borrow().focus, None, "no focus before a press");
    assert_eq!(
        click(&harness, 100.0, 20.0),
        Some(InputDisposition::Consume)
    );
    assert_eq!(host.state.borrow().focus, Some(element));
    assert_eq!(host.state.borrow().focus_mode, KeyboardFocusMode::OnDemand);
    assert!(active());
    // A press on a client passes, and the shell lets go of the keyboard
    // within that call, before the compositor handles the click.
    assert_eq!(
        harness.input(motion(100.0, 300.0)),
        Some(InputDisposition::Pass)
    );
    assert_eq!(
        harness.input(button(ButtonState::Pressed)),
        Some(InputDisposition::Pass)
    );
    assert_eq!(host.state.borrow().focus, None);
    assert!(!active());
    assert_eq!(
        harness.input(button(ButtonState::Released)),
        Some(InputDisposition::Pass)
    );
    assert_eq!(
        harness.input(key_event(KeyState::Pressed)),
        Some(InputDisposition::Pass)
    );
    assert_eq!(
        harness.input(key_event(KeyState::Released)),
        Some(InputDisposition::Pass)
    );
    // A touch that starts on a client does the same.
    assert_eq!(
        click(&harness, 100.0, 20.0),
        Some(InputDisposition::Consume)
    );
    assert_eq!(host.state.borrow().focus, Some(element));
    let touch = InputEvent::TouchDown {
        time_ms: 40,
        id: 1,
        position: Point { x: 100.0, y: 300.0 },
        output: None,
        device: None,
    };
    assert_eq!(harness.input(touch), Some(InputDisposition::Pass));
    assert_eq!(host.state.borrow().focus, None);
    assert!(!active());
    harness.stop();
}

#[test]
fn an_on_demand_window_lets_the_keyboard_go_when_it_stops_taking_it_or_hides() {
    let host = TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 800.0, 600.0)], false);
    let (harness, window) = on_demand_bar(&host);
    let element = host.scene(1)[0].id;
    let interactivity = |value| {
        window
            .borrow()
            .as_ref()
            .expect("a window")
            .props()
            .keyboard
            .set(value);
    };
    click(&harness, 100.0, 20.0);
    assert_eq!(host.state.borrow().focus, Some(element));
    // Its keyboard interactivity turned off (the desktop leaving home): the
    // keyboard goes back at once.
    interactivity(KeyboardInteractivity::None);
    harness.event(Event::Submap(String::new()));
    assert_eq!(host.state.borrow().focus, None);
    // On demand again, it waits for a press.
    interactivity(KeyboardInteractivity::OnDemand);
    harness.event(Event::Submap(String::new()));
    assert_eq!(host.state.borrow().focus, None);
    click(&harness, 100.0, 20.0);
    assert_eq!(host.state.borrow().focus, Some(element));
    // Hidden, it lets go of the focus the press gave it.
    window
        .borrow()
        .as_ref()
        .expect("a window")
        .visible()
        .set(false);
    harness.event(Event::Submap(String::new()));
    assert_eq!(host.state.borrow().focus, None);
    harness.stop();
}

#[test]
fn a_window_that_took_the_keyboard_exclusively_keeps_it_on_demand() {
    let host = TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 800.0, 600.0)], false);
    let (harness, window) = on_demand_bar(&host);
    let element = host.scene(1)[0].id;
    let interactivity = |value| {
        window
            .borrow()
            .as_ref()
            .expect("a window")
            .props()
            .keyboard
            .set(value);
    };
    interactivity(KeyboardInteractivity::Exclusive);
    harness.event(Event::Submap(String::new()));
    assert_eq!(host.state.borrow().focus, Some(element));
    assert_eq!(host.state.borrow().focus_mode, KeyboardFocusMode::Exclusive);
    let asked = host.state.borrow().count("set_keyboard_focus");
    // On demand now, as the desktop a moment after going home: it keeps the
    // keyboard, and the host only hears the new mode (contract 1.8).
    interactivity(KeyboardInteractivity::OnDemand);
    harness.event(Event::Submap(String::new()));
    assert_eq!(host.state.borrow().focus, Some(element));
    assert_eq!(host.state.borrow().focus_mode, KeyboardFocusMode::OnDemand);
    assert_eq!(host.state.borrow().count("set_keyboard_focus"), asked + 1);
    harness.event(Event::Submap(String::new()));
    assert_eq!(host.state.borrow().count("set_keyboard_focus"), asked + 1);
    // A press on a client takes it.
    assert_eq!(click(&harness, 100.0, 300.0), Some(InputDisposition::Pass));
    assert_eq!(host.state.borrow().focus, None);
    // Exclusive again it takes the keyboard; with the interactivity off it
    // lets it go.
    interactivity(KeyboardInteractivity::Exclusive);
    harness.event(Event::Submap(String::new()));
    assert_eq!(host.state.borrow().focus, Some(element));
    interactivity(KeyboardInteractivity::None);
    harness.event(Event::Submap(String::new()));
    assert_eq!(host.state.borrow().focus, None);
    harness.stop();
}

#[test]
fn a_lost_keyboard_focus_is_let_go_without_a_call() {
    let host = TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 800.0, 600.0)], false);
    let (harness, window) = on_demand_bar(&host);
    let element = host.scene(1)[0].id;
    let active = || window.borrow().as_ref().expect("a window").active();
    click(&harness, 100.0, 20.0);
    assert_eq!(host.state.borrow().focus, Some(element));
    assert!(active());
    let asked = host.state.borrow().count("set_keyboard_focus");
    // A late event for another element changes nothing.
    harness.event(Event::KeyboardFocusLost(ElementId(element.0 + 100)));
    assert!(active());
    // The compositor gave a client the keyboard and dropped the element's
    // focus (contract 1.8): the shell lets go without a call, takes no keys,
    // and does not take the keyboard back.
    host.state.borrow_mut().focus = None;
    harness.event(Event::KeyboardFocusLost(element));
    assert!(!active());
    assert_eq!(host.state.borrow().count("set_keyboard_focus"), asked);
    assert_eq!(
        harness.input(key_event(KeyState::Pressed)),
        Some(InputDisposition::Pass)
    );
    harness.event(Event::Submap(String::new()));
    assert_eq!(host.state.borrow().focus, None);
    assert_eq!(host.state.borrow().count("set_keyboard_focus"), asked);
    // The client's window focused next asks nothing either.
    harness.event(Event::WindowFocused(Some(WindowId(5))));
    assert_eq!(host.state.borrow().count("set_keyboard_focus"), asked);
    // A new press takes the keyboard again.
    click(&harness, 100.0, 20.0);
    assert_eq!(host.state.borrow().focus, Some(element));
    harness.stop();
}

#[test]
fn an_exclusive_window_on_the_focused_output_takes_the_keyboard_first() {
    let host = TestHost::new(
        vec![
            output(1, "HEADLESS-1", 0.0, 800.0, 600.0),
            output(2, "HEADLESS-2", 800.0, 800.0, 600.0),
        ],
        false,
    );
    let harness = start(
        host.clone(),
        options(),
        Rc::new(move |app, _| {
            let mut made = Vec::new();
            for name in ["HEADLESS-1", "HEADLESS-2"] {
                let mut options = layer(app, Layer::Overlay, Anchors::TOP, Size::new(300.0, 100.0));
                options.keyboard = KeyboardInteractivity::Exclusive;
                options.output = Some(name.into());
                made.push(LayerWindow::new(app, options)?);
            }
            Ok(Box::new(made))
        }),
    );
    let (first, second) = (host.scene(1)[0].id, host.scene(2)[0].id);
    harness.event(Event::OutputFocused(OutputId(1)));
    assert_eq!(host.state.borrow().focus, Some(first));
    harness.event(Event::OutputFocused(OutputId(2)));
    assert_eq!(host.state.borrow().focus, Some(second));
    harness.event(Event::OutputFocused(OutputId(1)));
    assert_eq!(host.state.borrow().focus, Some(first));
    harness.stop();
}

#[test]
fn a_refused_keyboard_focus_takes_no_keys_and_is_asked_again() {
    let host = TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 800.0, 600.0)], false);
    host.refuse_focus.set(true);
    let window: Rc<RefCell<Option<LayerWindow>>> = Rc::default();
    let keep = window.clone();
    let harness = start(
        host.clone(),
        options(),
        Rc::new(move |app, _| {
            let mut options = layer(app, Layer::Overlay, Anchors::ALL, Size::ZERO);
            options.keyboard = KeyboardInteractivity::Exclusive;
            *keep.borrow_mut() = Some(LayerWindow::new(app, options)?);
            Ok(Box::new(()))
        }),
    );
    let element = host.scene(1)[0].id;
    let active = || window.borrow().as_ref().expect("a window").active();
    // Refused: the host keeps its focus, so the shell takes no keys.
    assert_eq!(host.state.borrow().focus, None);
    assert!(!active());
    assert_eq!(
        harness.input(key_event(KeyState::Pressed)),
        Some(InputDisposition::Pass)
    );
    assert_eq!(
        harness.input(key_event(KeyState::Released)),
        Some(InputDisposition::Pass)
    );
    // Asked again at the next call, and taken.
    let asked = host.state.borrow().count("set_keyboard_focus");
    assert!(
        asked >= 2,
        "asked once at the start and again later: {asked}"
    );
    host.refuse_focus.set(false);
    harness.event(Event::Submap(String::new()));
    assert_eq!(host.state.borrow().focus, Some(element));
    assert!(active());
    assert_eq!(host.state.borrow().count("set_keyboard_focus"), asked + 1);
    assert_eq!(
        harness.input(key_event(KeyState::Pressed)),
        Some(InputDisposition::Consume)
    );
    assert_eq!(
        harness.input(key_event(KeyState::Released)),
        Some(InputDisposition::Consume)
    );
    harness.stop();
}

#[test]
fn popups_take_a_grab_and_close_when_it_ends() {
    let host = TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 800.0, 600.0)], false);
    let popup: Rc<RefCell<Option<PopupWindow>>> = Rc::default();
    let keep = popup.clone();
    let harness = start(
        host.clone(),
        options(),
        Rc::new(move |app, _| {
            let bar = LayerWindow::new(
                app,
                layer(
                    app,
                    Layer::Top,
                    Anchors::TOP | Anchors::LEFT | Anchors::RIGHT,
                    Size::new(0.0, 40.0),
                ),
            )?;
            let options = PopupOptions {
                anchor_rect: Rect::new(10.0, 0.0, 50.0, 40.0),
                anchor: PopupEdge::BottomLeft,
                gravity: PopupEdge::BottomRight,
                size: Size::new(200.0, 100.0),
                grab: true,
                ..PopupOptions::default()
            };
            *keep.borrow_mut() = Some(PopupWindow::new(&bar, options)?);
            Ok(Box::new(bar))
        }),
    );
    let scene = host.scene(1);
    assert_eq!(scene.len(), 2);
    assert_eq!(scene[1].layer, scene[0].layer);
    assert!(scene[1].z > scene[0].z);
    assert_eq!((scene[1].rect.x, scene[1].rect.y), (10.0, 40.0));
    let grabs = host.state.borrow().grabs.clone();
    assert_eq!(grabs.len(), 1);
    assert_eq!(grabs[0].1, scene[1].id);
    // The popup has the keyboard.
    assert_eq!(host.state.borrow().focus, Some(scene[1].id));
    let dismissed = Rc::new(std::cell::Cell::new(false));
    {
        let dismissed = dismissed.clone();
        popup
            .borrow()
            .as_ref()
            .expect("a popup")
            .dismissed()
            .connect(move |_| dismissed.set(true))
            .detach();
    }
    harness.event(Event::GrabEnded(grabs[0].0));
    assert!(dismissed.get());
    assert!(popup.borrow().as_ref().expect("a popup").is_closed());
    assert_eq!(host.scene(1).len(), 1);
    harness.stop();
}

#[test]
fn the_lock_goes_through_the_host() {
    let host = TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 800.0, 600.0)], false);
    let lock: Rc<RefCell<Option<SessionLock>>> = Rc::default();
    let keep = lock.clone();
    let locked = Rc::new(std::cell::Cell::new(false));
    let seen = locked.clone();
    let harness = start(
        host.clone(),
        options(),
        Rc::new(move |app, _| {
            let lock = SessionLock::lock(app)?;
            let seen = seen.clone();
            lock.locked().connect(move |_| seen.set(true)).detach();
            lock.per_screen(|_| {});
            *keep.borrow_mut() = Some(lock);
            Ok(Box::new(()))
        }),
    );
    assert_eq!(host.state.borrow().count("lock"), 1);
    assert!(locked.get());
    let scene = host.scene(1);
    assert_eq!(scene.len(), 1);
    assert!(scene[0].lock_screen);
    assert_eq!(scene[0].layer, SceneLayer::Overlay);
    assert_eq!(scene[0].rect.width, 800.0);
    assert_eq!(host.state.borrow().focus, Some(scene[0].id));
    lock.borrow().as_ref().expect("a lock").unlock();
    harness.event(Event::Submap(String::new()));
    assert_eq!(host.state.borrow().count("unlock"), 1);
    assert!(!host.state.borrow().lock.is_locked());
    assert!(host.scene(1).is_empty());
    harness.stop();
}

#[test]
fn toplevels_are_unsupported() {
    let host = TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 800.0, 600.0)], false);
    let result: Rc<RefCell<Option<io::ErrorKind>>> = Rc::default();
    let keep = result.clone();
    let harness = start(
        host,
        options(),
        Rc::new(move |app, _| {
            match ToplevelWindow::new(app, ToplevelOptions::default()) {
                Err(Error::Io(e)) => *keep.borrow_mut() = Some(e.kind()),
                Err(e) => panic!("unexpected error {e}"),
                Ok(_) => panic!("a toplevel inside the compositor"),
            }
            assert!(app.windows().is_empty());
            Ok(Box::new(()))
        }),
    );
    assert_eq!(*result.borrow(), Some(io::ErrorKind::Unsupported));
    harness.stop();
}

/// A start that runs `ticks` on a zero timer of the app's loop.
fn timer_start(ticks: Rc<std::cell::Cell<u32>>) -> Start {
    Rc::new(move |app, _| {
        let ticks = ticks.clone();
        let timer =
            hypertk::core::Timer::new(&app.event_loop(), move || ticks.set(ticks.get() + 1))?;
        timer.start(Duration::from_millis(5));
        Ok(Box::new(timer))
    })
}

#[test]
fn the_loop_runs_on_the_hosts_watch_and_timer() {
    let host = TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 800.0, 600.0)], true);
    let ticks = Rc::new(std::cell::Cell::new(0));
    let harness = start(host.clone(), options(), timer_start(ticks.clone()));
    assert_eq!(host.state.borrow().count("watch_fd"), 1);
    assert_eq!(host.state.borrow().watches.len(), 1);
    // One timer at the loop's next deadline.
    assert_eq!(host.state.borrow().timers.len(), 1);
    let until = Instant::now() + Duration::from_secs(5);
    while ticks.get() == 0 && Instant::now() < until {
        harness.run_loop();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(ticks.get(), 1);
    // Nothing armed once nothing is due: no busy loop.
    harness.run_loop();
    assert!(host.state.borrow().timers.is_empty());
    harness.stop();
    assert!(host.state.borrow().watches.is_empty());
}

#[test]
fn the_loop_falls_back_to_the_driver() {
    let host = TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 800.0, 600.0)], false);
    let driver = TestDriver::default();
    let mut options = options();
    options.loop_driver = Some(Rc::new(driver.clone()) as Rc<dyn LoopDriver>);
    let ticks = Rc::new(std::cell::Cell::new(0));
    let harness = start(host.clone(), options, timer_start(ticks.clone()));
    assert_eq!(host.state.borrow().count("watch_fd"), 1);
    assert!(host.state.borrow().watches.is_empty());
    // A wait on the descriptor and one at the deadline.
    assert_eq!(driver.waits.borrow().len(), 2);
    let until = Instant::now() + Duration::from_secs(5);
    while ticks.get() == 0 && Instant::now() < until {
        harness.run_driver(&driver);
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(ticks.get(), 1);
    harness.run_driver(&driver);
    // Only the descriptor's wait stays.
    assert_eq!(driver.waits.borrow().len(), 1);
    harness.stop();
    assert!(driver.waits.borrow().is_empty());
}

#[test]
fn a_degraded_host_logs_once_and_does_not_spin() {
    support::capture_log();
    let host = TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 800.0, 600.0)], true);
    let window: Rc<RefCell<Option<LayerWindow>>> = Rc::default();
    let keep = window.clone();
    let harness = start(
        host.clone(),
        options(),
        Rc::new(move |app, _| {
            let options = layer(app, Layer::Top, Anchors::TOP, Size::new(100.0, 40.0));
            *keep.borrow_mut() = Some(LayerWindow::new(app, options)?);
            Ok(Box::new(()))
        }),
    );
    assert_eq!(support::info_lines("the host cannot take images yet"), 1);
    // The device is looked for again only after output events.
    harness.event(Event::Submap(String::new()));
    harness.event(Event::Submap(String::new()));
    assert_eq!(host.state.borrow().count("vulkan_device"), 1);
    harness.event(Event::OutputChanged(output(
        1,
        "HEADLESS-1",
        0.0,
        800.0,
        600.0,
    )));
    assert_eq!(host.state.borrow().count("vulkan_device"), 2);
    assert_eq!(support::info_lines("the host cannot take images yet"), 1);
    // Frames: one `schedule_frame`, then the timer, which stops once
    // nothing animates.
    window.borrow().as_ref().expect("a window").request_frame();
    harness.event(Event::Submap(String::new()));
    let until = Instant::now() + Duration::from_millis(300);
    while Instant::now() < until {
        harness.run_loop();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(host.state.borrow().count("schedule_frame") <= 1);
    assert!(
        host.state.borrow().timers.is_empty(),
        "the loop keeps waking"
    );
    assert!(host.scene(1).iter().all(|e| e.image.is_none()));
    harness.stop();
}

#[test]
fn a_gesture_handler_may_replace_or_remove_itself() {
    let host = TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 800.0, 600.0)], false);
    let context: Rc<RefCell<Option<EmbeddedContext>>> = Rc::default();
    let keep = context.clone();
    let harness = start(
        host,
        options(),
        Rc::new(move |_, context| {
            *keep.borrow_mut() = Some(context.clone());
            Ok(Box::new(()))
        }),
    );
    let calls: Rc<RefCell<Vec<&'static str>>> = Rc::default();
    let (first_calls, first_context) = (calls.clone(), context.clone());
    // The first handler replaces itself on `Begin`; its replacement removes
    // itself on `End`.
    let first: hypertk::embedded::GestureHandler = Box::new(move |_| {
        first_calls.borrow_mut().push("first");
        let (second_calls, second_context) = (first_calls.clone(), first_context.clone());
        let second: hypertk::embedded::GestureHandler = Box::new(move |event| {
            second_calls.borrow_mut().push("second");
            if event.phase == GesturePhase::End
                && let Some(context) = second_context.borrow().as_ref()
            {
                context.set_gesture_handler(None);
            }
            InputDisposition::Consume
        });
        if let Some(context) = first_context.borrow().as_ref() {
            context.set_gesture_handler(Some(second));
        }
        InputDisposition::Consume
    });
    context
        .borrow()
        .as_ref()
        .expect("started")
        .set_gesture_handler(Some(first));
    for phase in [GesturePhase::Begin, GesturePhase::Update, GesturePhase::End] {
        assert_eq!(
            harness.input(gesture(phase)),
            Some(InputDisposition::Consume)
        );
    }
    assert_eq!(*calls.borrow(), vec!["first", "second", "second"]);
    assert_eq!(harness.restarts.get(), 0);
    // The removal sticks.
    assert_eq!(
        harness.input(gesture(GesturePhase::Begin)),
        Some(InputDisposition::Pass)
    );
    assert_eq!(calls.borrow().len(), 3);
    *context.borrow_mut() = None;
    harness.stop();
}

/// A start with a top layer window whose frame handler counts its passes in
/// `passes` and asks for another frame inside the pass until `frames` ran
/// (an animation).
fn animation_start(
    frames: u32,
    passes: Rc<Cell<u32>>,
    window: Rc<RefCell<Option<LayerWindow>>>,
) -> Start {
    Rc::new(move |app, _| {
        let options = layer(app, Layer::Top, Anchors::TOP, Size::new(100.0, 40.0));
        let layer_window = LayerWindow::new(app, options)?;
        let passes = passes.clone();
        let subscription = layer_window.on_frame(move |window, _| {
            passes.set(passes.get() + 1);
            if passes.get() < frames {
                window.request_frame();
            }
        });
        *window.borrow_mut() = Some(layer_window);
        Ok(Box::new(subscription))
    })
}

#[test]
fn animations_run_on_consecutive_host_frames() {
    let host = TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 800.0, 600.0)], false);
    host.schedule_frames.set(true);
    let passes = Rc::new(Cell::new(0));
    let window: Rc<RefCell<Option<LayerWindow>>> = Rc::default();
    let harness = start(
        host.clone(),
        options(),
        animation_start(5, passes.clone(), window.clone()),
    );
    assert_eq!(host.state.borrow().count("schedule_frame"), 1);
    let mut frame = FrameContext::default();
    frame.output = OutputId(1);
    let mut seen = Vec::new();
    for _ in 0..8 {
        let outcome = harness
            .call(|shell| shell.render(&frame))
            .expect("render does not panic");
        seen.push((passes.get(), outcome.needs_frame));
    }
    // One pass per frame while the animation runs, none after it.
    assert_eq!(
        seen,
        vec![
            (1, true),
            (2, true),
            (3, true),
            (4, true),
            (5, false),
            (5, false),
            (5, false),
            (5, false),
        ]
    );
    // `needs_frame` asks for the frames: no further `schedule_frame`.
    assert_eq!(host.state.borrow().count("schedule_frame"), 1);
    harness.stop();
}

#[test]
fn animations_run_on_consecutive_fallback_ticks() {
    let host = TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 800.0, 600.0)], true);
    let passes = Rc::new(Cell::new(0));
    let window: Rc<RefCell<Option<LayerWindow>>> = Rc::default();
    let harness = start(
        host.clone(),
        options(),
        animation_start(5, passes.clone(), window.clone()),
    );
    window.borrow().as_ref().expect("a window").request_frame();
    harness.event(Event::Submap(String::new()));
    let until = Instant::now() + Duration::from_secs(5);
    while passes.get() < 5 && Instant::now() < until {
        harness.run_loop();
        std::thread::sleep(Duration::from_millis(1));
    }
    assert_eq!(passes.get(), 5);
    // The timer stops with the animation.
    let until = Instant::now() + Duration::from_millis(100);
    while Instant::now() < until {
        harness.run_loop();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert_eq!(passes.get(), 5);
    assert!(
        host.state.borrow().timers.is_empty(),
        "the loop keeps waking"
    );
    harness.stop();
}

#[test]
fn a_driver_wake_inside_arming_keeps_the_next_wait() {
    let host = TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 800.0, 600.0)], false);
    let driver = TestDriver::default();
    driver.sync.set(true);
    let mut options = options();
    options.loop_driver = Some(Rc::new(driver.clone()) as Rc<dyn LoopDriver>);
    let first = Rc::new(Cell::new(0_u32));
    let second = Rc::new(Cell::new(0_u32));
    let waker: Rc<RefCell<Option<hypertk::core::Waker>>> = Rc::default();
    let (first_count, second_count, keep) = (first.clone(), second.clone(), waker.clone());
    let harness = start(
        host,
        options,
        Rc::new(move |app, _| {
            let event_loop = app.event_loop();
            let count = second_count.clone();
            let (second_waker, second_watch) =
                event_loop.waker(move || count.set(count.get() + 1))?;
            let count = first_count.clone();
            // Wakes the second waker from inside a dispatch: the loop's
            // descriptor is readable again when the wake re-arms.
            let (first_waker, first_watch) = event_loop.waker(move || {
                count.set(count.get() + 1);
                second_waker.wake();
            })?;
            *keep.borrow_mut() = Some(first_waker);
            Ok(Box::new((first_watch, second_watch)))
        }),
    );
    assert_eq!(driver.readable_waits(), 1);
    let wake = || waker.borrow().as_ref().expect("started").wake();
    wake();
    harness.run_driver(&driver);
    assert_eq!((first.get(), second.get()), (1, 1));
    assert!(driver.sync_wakes.get() >= 1, "no wake inside arming");
    assert_eq!(driver.readable_waits(), 1, "no live wait on the descriptor");
    // The loop still runs on the driver.
    wake();
    harness.run_driver(&driver);
    assert_eq!((first.get(), second.get()), (2, 2));
    assert_eq!(driver.readable_waits(), 1);
    harness.stop();
    assert!(driver.waits.borrow().is_empty());
}

#[test]
fn a_host_without_scene_commits_or_frames_does_not_spin() {
    support::capture_log();
    let host = TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 800.0, 600.0)], true);
    host.refuse_scene.set(true);
    let window: Rc<RefCell<Option<LayerWindow>>> = Rc::default();
    let keep = window.clone();
    let harness = start(
        host.clone(),
        options(),
        Rc::new(move |app, _| {
            let options = layer(app, Layer::Top, Anchors::TOP, Size::new(100.0, 40.0));
            *keep.borrow_mut() = Some(LayerWindow::new(app, options)?);
            Ok(Box::new(()))
        }),
    );
    window.borrow().as_ref().expect("a window").request_frame();
    harness.event(Event::Submap(String::new()));
    let until = Instant::now() + Duration::from_millis(300);
    while Instant::now() < until {
        harness.run_loop();
        std::thread::sleep(Duration::from_millis(2));
    }
    assert!(
        host.state.borrow().timers.is_empty(),
        "the loop keeps waking"
    );
    assert!(host.state.borrow().count("schedule_frame") <= 1);
    assert_eq!(
        support::info_lines("neither takes scene commits nor schedules frames"),
        1
    );
    // The unchanged scene is not offered again.
    let commits = host.state.borrow().count("commit_scene");
    for _ in 0..5 {
        harness.event(Event::Submap(String::new()));
        harness.run_loop();
    }
    assert_eq!(host.state.borrow().count("commit_scene"), commits);
    harness.stop();
}

/// The compositor's keyboard state with `keymap` and the modifiers.
fn keyboard_state(keymap: &hypertk::input::Keymap) -> KeyboardState {
    let mut map = ContractKeymap::default();
    map.text = keymap.to_text().expect("the keymap serialises").into();
    let mut state = KeyboardState::default();
    state.keymap = map;
    state
}

fn modifiers(depressed: u32, locked: u32) -> InputEvent {
    InputEvent::Modifiers(ModifierState {
        depressed,
        latched: 0,
        locked,
        group: 0,
    })
}

#[test]
fn keys_carry_keysyms_and_text_from_the_compositors_keymap() {
    let host = TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 800.0, 600.0)], false);
    type Seen = Rc<RefCell<Vec<(Keysym, Option<String>, bool)>>>;
    let keys: Seen = Rc::default();
    let seen = keys.clone();
    let harness = start(
        host.clone(),
        options(),
        Rc::new(move |app, _| {
            let mut options = layer(app, Layer::Overlay, Anchors::ALL, Size::ZERO);
            options.keyboard = KeyboardInteractivity::Exclusive;
            let window = LayerWindow::new(app, options)?;
            let root = window.content_item();
            root.force_active_focus();
            let seen = seen.clone();
            let subscription = root.on_key(move |event| {
                seen.borrow_mut().push((
                    event.keysym,
                    event.text.clone(),
                    event.state == ToolkitKeyState::Pressed,
                ));
                true
            });
            Ok(Box::new((window, subscription)))
        }),
    );
    let press = |keycode| {
        for state in [KeyState::Pressed, KeyState::Released] {
            harness.input(InputEvent::Key {
                time_ms: 40,
                keycode,
                state,
                device: None,
            });
        }
    };
    let sym = |name| Keysym::from_name(name).expect("a keysym name");
    let text = |t: &str| Some(t.to_owned());
    // Evdev codes: A 30, 1 2, Escape 1, Enter 28, Backspace 14, Left 105.
    let us = hypertk::input::Keymap::from_names("us", "", "")
        .expect("the system's XKB data has the us layout");
    let (shift, lock, control) = (
        us.modifier_mask("Shift"),
        us.modifier_mask("Lock"),
        us.modifier_mask("Control"),
    );
    harness.event(Event::KeyboardChanged(keyboard_state(&us)));
    press(30);
    harness.input(modifiers(shift, 0));
    press(30);
    press(2);
    harness.input(modifiers(0, lock));
    press(30);
    harness.input(modifiers(shift, lock));
    press(30);
    harness.input(modifiers(control, 0));
    press(30);
    harness.input(modifiers(0, 0));
    for keycode in [1, 28, 14, 105] {
        press(keycode);
    }
    // A layout with a third level (AltGr).
    let pl = hypertk::input::Keymap::from_names("pl", "", "")
        .expect("the system's XKB data has the pl layout");
    let level3 = pl.modifier_mask("LevelThree");
    assert_ne!(level3, 0);
    harness.event(Event::KeyboardChanged(keyboard_state(&pl)));
    harness.input(modifiers(level3, 0));
    press(30);
    harness.input(modifiers(level3 | pl.modifier_mask("Shift"), 0));
    press(30);
    let keys = keys.borrow();
    let pressed: Vec<(Keysym, Option<String>)> = keys
        .iter()
        .filter(|(_, _, pressed)| *pressed)
        .map(|(keysym, text, _)| (*keysym, text.clone()))
        .collect();
    assert_eq!(
        pressed,
        vec![
            (sym("a"), text("a")),
            (sym("A"), text("A")),
            (sym("exclam"), text("!")),
            (sym("A"), text("A")),
            (sym("a"), text("a")),
            (sym("a"), None),
            (sym("Escape"), None),
            (sym("Return"), None),
            (sym("BackSpace"), None),
            (sym("Left"), None),
            (sym("aogonek"), text("\u{105}")),
            (sym("Aogonek"), text("\u{104}")),
        ]
    );
    assert!(
        keys.iter()
            .filter(|(_, _, pressed)| !*pressed)
            .all(|(keysym, text, _)| *keysym != Keysym::NONE && text.is_none()),
        "releases carry the keysym and no text"
    );
    drop(keys);
    harness.stop();
}

/// The compositor sends no repeats: a held key repeats in the backend after the delay, at the compositor's rate,
/// until the release, another press or a focus change; none at rate 0.
#[test]
fn held_keys_repeat_at_the_compositors_rate() {
    let host = TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 800.0, 600.0)], false);
    type Seen = Rc<RefCell<Vec<(Keysym, ToolkitKeyState)>>>;
    let keys: Seen = Rc::default();
    let seen = keys.clone();
    let harness = start(
        host.clone(),
        options(),
        Rc::new(move |app, _| {
            let mut options = layer(app, Layer::Overlay, Anchors::ALL, Size::ZERO);
            options.keyboard = KeyboardInteractivity::Exclusive;
            let window = LayerWindow::new(app, options)?;
            let root = window.content_item();
            root.force_active_focus();
            let seen = seen.clone();
            let subscription = root.on_key(move |event| {
                seen.borrow_mut().push((event.keysym, event.state));
                true
            });
            Ok(Box::new((window, subscription)))
        }),
    );
    let key = |keycode, state| {
        harness.input(InputEvent::Key {
            time_ms: 40,
            keycode,
            state,
            device: None,
        });
    };
    // Shell calls for `duration`: the degraded host runs the app's loop at the end of each.
    let pump = |duration: Duration| {
        let until = Instant::now() + duration;
        while Instant::now() < until {
            harness.event(Event::Submap(String::new()));
            std::thread::sleep(Duration::from_millis(2));
        }
    };
    let repeats = |keysym: Keysym| {
        keys.borrow()
            .iter()
            .filter(|(k, state)| *k == keysym && *state == ToolkitKeyState::Repeated)
            .count()
    };
    let sym = |name| Keysym::from_name(name).expect("a keysym name");
    let us = hypertk::input::Keymap::from_names("us", "", "")
        .expect("the system's XKB data has the us layout");
    let mut keyboard = keyboard_state(&us);
    keyboard.repeat_rate = 50;
    keyboard.repeat_delay = 40;
    harness.event(Event::KeyboardChanged(keyboard.clone()));

    // Evdev codes: Backspace 14, A 30.
    key(14, KeyState::Pressed);
    assert_eq!(repeats(sym("BackSpace")), 0, "nothing before the delay");
    pump(Duration::from_millis(250));
    let held = repeats(sym("BackSpace"));
    assert!(held >= 2, "a held key repeats: {held} repeats");
    // Another press takes over the repeat.
    key(30, KeyState::Pressed);
    pump(Duration::from_millis(150));
    assert_eq!(repeats(sym("BackSpace")), held, "the earlier key stops");
    assert!(repeats(sym("a")) >= 1, "the new key repeats");
    key(30, KeyState::Released);
    key(14, KeyState::Released);
    let after_release = repeats(sym("a"));
    pump(Duration::from_millis(120));
    assert_eq!(
        repeats(sym("a")),
        after_release,
        "the release stops the repeat"
    );

    // A client taking the keyboard stops it too.
    key(14, KeyState::Pressed);
    pump(Duration::from_millis(120));
    let before_focus = repeats(sym("BackSpace"));
    harness.event(Event::WindowFocused(Some(WindowId(9))));
    pump(Duration::from_millis(120));
    assert_eq!(
        repeats(sym("BackSpace")),
        before_focus,
        "a focus change stops the repeat"
    );
    key(14, KeyState::Released);

    // Rate 0: no repeat at all.
    keyboard.repeat_rate = 0;
    harness.event(Event::KeyboardChanged(keyboard));
    harness.input(InputEvent::Key {
        time_ms: 50,
        keycode: 30,
        state: KeyState::Pressed,
        device: None,
    });
    let before = repeats(sym("a"));
    pump(Duration::from_millis(150));
    assert_eq!(repeats(sym("a")), before, "rate 0 repeats nothing");
    harness.stop();
}

#[test]
fn unsupported_host_methods_are_logged_once_each() {
    support::capture_log();
    let host = TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 800.0, 600.0)], true);
    *host.refuse.borrow_mut() = vec![
        "set_cursor_shape",
        "set_keyboard_focus",
        "set_reserved_area",
        "lock",
        "unlock",
        "add_timer",
    ];
    let window: Rc<RefCell<Option<LayerWindow>>> = Rc::default();
    let keep = window.clone();
    let harness = start(
        host.clone(),
        options(),
        Rc::new(move |app, _| {
            let mut options = layer(app, Layer::Top, Anchors::TOP, Size::new(0.0, 40.0));
            options.anchors = Anchors::TOP | Anchors::LEFT | Anchors::RIGHT;
            options.exclusive_zone = 40;
            options.keyboard = KeyboardInteractivity::Exclusive;
            *keep.borrow_mut() = Some(LayerWindow::new(app, options)?);
            let timer = hypertk::core::Timer::new(&app.event_loop(), || {})?;
            timer.start(Duration::from_secs(60));
            Ok(Box::new(timer))
        }),
    );
    let interactivity = |value| {
        window
            .borrow()
            .as_ref()
            .expect("a window")
            .props()
            .keyboard
            .set(value);
    };
    for _ in 0..3 {
        harness.input(motion(100.0, 20.0));
        harness.input(motion(100.0, 300.0));
        interactivity(KeyboardInteractivity::None);
        harness.event(Event::Submap(String::new()));
        interactivity(KeyboardInteractivity::Exclusive);
        harness.event(Event::Submap(String::new()));
        let app = App::current().expect("the embedded app");
        assert!(SessionLock::lock(&app).is_err());
    }
    for method in [
        "set_cursor_shape",
        "set_keyboard_focus",
        "set_reserved_area",
        "lock",
        "add_timer",
    ] {
        assert_eq!(
            support::info_lines(&format!("does not support {method} yet")),
            1,
            "{method}"
        );
    }
    let state = host.state.borrow();
    assert!(state.count("set_keyboard_focus") >= 3);
    assert_eq!(state.count("lock"), 3);
    assert_eq!(
        state.count("add_timer"),
        1,
        "a refused timer is not asked for again"
    );
    assert_eq!(state.watches.len(), 1, "the loop keeps the host's watch");
    drop(state);
    harness.stop();
}

// ------------------------------------------------------------------------
// The same backend on hypertk-fake-host (docs/EMBEDDED.md section 4): the
// fake HyperWM registers the shell from its factory, records its calls,
// composes its scene, routes input with its own rules and runs its loop
// through `FakeHost::run_loop`. A degraded fake host answers like HyperWM
// today; the backend's loop then runs on `FakeDriver`.

mod on_fake_host {
    use std::rc::Weak;

    use hypertk::Screen;
    use hypertk::embedded::contract::color::{ColorDescription, HdrMetadata, TransferFunction};
    use hypertk::embedded::contract::input::{Axis, AxisSource};
    use hypertk::embedded::contract::scene::InputRegion;
    use hypertk::embedded::contract::{Host, ImageId};
    use hypertk::embedded::{ExternalImage, LoopGuard, set_external_image};
    use hypertk_fake_host::hyperwm_vulkan::vk;
    use hypertk_fake_host::{FakeHost, FakeHostOptions, OutputSpec, window_info};

    use super::*;

    /// The degraded host's loop for the backend: the fake host's own
    /// `when_readable` and `at`, run by `FakeHost::run_loop` (weak, so the
    /// shell does not keep its host alive).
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

    const FIRST: OutputId = OutputId(1);

    fn outputs() -> Vec<OutputSpec> {
        vec![OutputSpec::new("HEADLESS-1", 800, 600)]
    }

    /// A degraded fake host and options whose loop runs on it.
    fn degraded() -> (Rc<FakeHost>, EmbeddedOptions) {
        let mut host_options = FakeHostOptions::with_outputs(outputs());
        host_options.degraded = true;
        let host = Rc::new(FakeHost::new(host_options));
        let mut options = options();
        options.loop_driver = Some(Rc::new(FakeDriver(Rc::downgrade(&host))) as Rc<dyn LoopDriver>);
        (host, options)
    }

    /// Runs the fake host's loop until `done` or five seconds passed.
    fn run_until(host: &FakeHost, done: impl Fn() -> bool) {
        let until = Instant::now() + Duration::from_secs(5);
        while !done() && Instant::now() < until {
            host.run_loop(Duration::from_millis(10));
        }
    }

    /// Something that makes the backend flush its scene (a shell call).
    fn flush(host: &FakeHost) {
        host.push_event(Event::Submap(String::new()));
    }

    type Seen = Rc<RefCell<Vec<(&'static str, MotionAction)>>>;

    fn recording(window: &LayerWindow, name: &'static str, seen: &Seen) {
        let seen = seen.clone();
        window
            .on_input(move |_, event| {
                if let ToolkitEvent::Motion(motion) = event {
                    seen.borrow_mut().push((name, motion.action));
                }
            })
            .detach();
    }

    fn last(seen: &Seen) -> Option<(&'static str, MotionAction)> {
        seen.borrow().last().copied()
    }

    /// Offers a motion to (`x`, `y`) and returns the window it hovers.
    fn hovered(host: &FakeHost, seen: &Seen, x: f64, y: f64) -> Option<&'static str> {
        seen.borrow_mut().clear();
        host.offer_input(motion(x, y));
        let seen = seen.borrow();
        seen.iter()
            .filter(|(_, action)| *action != MotionAction::HoverExit)
            .map(|(name, _)| *name)
            .next_back()
    }

    #[test]
    fn the_fake_host_registers_the_shell_and_composes_its_layers() {
        let _device = hypertk_fake_host::testing::one_device_at_a_time();
        let (host, options) = degraded();
        let windows: Rc<RefCell<Vec<LayerWindow>>> = Rc::default();
        let keep = windows.clone();
        host.start_shell(shell_factory(
            options,
            Rc::new(move |app, _| {
                let mut wallpaper = layer(app, Layer::Background, Anchors::ALL, Size::ZERO);
                wallpaper.role = ElementRole::Wallpaper;
                let mut bar = layer(
                    app,
                    Layer::Top,
                    Anchors::TOP | Anchors::LEFT | Anchors::RIGHT,
                    Size::new(0.0, 40.0),
                );
                bar.exclusive_zone = 40;
                let mut raised = layer(app, Layer::Top, Anchors::ALL, Size::ZERO);
                raised.raised = true;
                raised.z = Some(2);
                let shade = layer(app, Layer::Overlay, Anchors::TOP, Size::new(300.0, 100.0));
                for options in [wallpaper, bar, raised, shade] {
                    keep.borrow_mut().push(LayerWindow::new(app, options)?);
                }
                Ok(Box::new(()))
            }),
        ));
        assert!(host.shell_active());
        let registration = host.registration().expect("registered");
        assert_eq!(registration.name, "embedded-test");
        assert_eq!(
            registration.contract,
            hypertk::embedded::contract::CONTRACT_VERSION
        );
        assert!(registration.features.scene && registration.features.lock_screen);
        let scene = host.scene(FIRST);
        assert_eq!(scene.len(), 4, "{scene:#?}");
        assert_eq!(
            scene.iter().map(|e| e.layer).collect::<Vec<_>>(),
            vec![
                SceneLayer::Desktop,
                SceneLayer::Panel,
                SceneLayer::Raised,
                SceneLayer::Overlay
            ]
        );
        assert_eq!(scene[0].role, ElementRole::Wallpaper);
        assert_eq!(scene[2].z, 2);
        assert_eq!((scene[2].rect.y, scene[2].rect.height), (40.0, 560.0));
        assert_eq!((scene[3].rect.x, scene[3].rect.width), (250.0, 300.0));
        assert!(
            scene.iter().all(|e| e.image.is_none()),
            "no device, no images"
        );
        assert_eq!(host.calls_of("set_reserved_area").len(), 1);
        // The props are read again on the next flush.
        windows.borrow()[1].props().z.set(Some(-4));
        windows.borrow()[1].set_input_region(Some(&[Rect::new(0.0, 0.0, 50.0, 40.0)]));
        flush(&host);
        let bar = &host.scene(FIRST)[1];
        assert_eq!(bar.z, -4);
        assert!(matches!(&bar.input, InputRegion::Rects(rects) if rects.len() == 1));
        host.stop_shell();
        assert!(App::current().is_none());
        assert_eq!(host.armed(), (0, 0, 0));
    }

    #[test]
    fn hits_follow_layers_z_and_creation_order_and_touch_and_axis_pair() {
        let _device = hypertk_fake_host::testing::one_device_at_a_time();
        let (host, options) = degraded();
        let seen: Seen = Rc::default();
        let windows: Rc<RefCell<Vec<LayerWindow>>> = Rc::default();
        let keep = windows.clone();
        let record = seen.clone();
        host.start_shell(shell_factory(
            options,
            Rc::new(move |app, _| {
                let full = Anchors::TOP | Anchors::LEFT | Anchors::RIGHT;
                let corner = Anchors::TOP | Anchors::LEFT;
                let a = LayerWindow::new(app, layer(app, Layer::Top, full, Size::new(0.0, 40.0)))?;
                let b =
                    LayerWindow::new(app, layer(app, Layer::Top, corner, Size::new(200.0, 40.0)))?;
                let c = LayerWindow::new(
                    app,
                    layer(app, Layer::Overlay, corner, Size::new(100.0, 40.0)),
                )?;
                recording(&a, "a", &record);
                recording(&b, "b", &record);
                recording(&c, "c", &record);
                keep.borrow_mut().extend([a, b, c]);
                Ok(Box::new(()))
            }),
        ));
        // The overlay over both panels; of the panels, the later one.
        assert_eq!(hovered(&host, &seen, 50.0, 20.0), Some("c"));
        assert_eq!(hovered(&host, &seen, 150.0, 20.0), Some("b"));
        assert_eq!(hovered(&host, &seen, 400.0, 20.0), Some("a"));
        // A higher z wins within the layer.
        windows.borrow()[0].props().z.set(Some(1));
        flush(&host);
        assert_eq!(hovered(&host, &seen, 150.0, 20.0), Some("a"));
        // Scrolling goes to the hovered window; elsewhere it passes.
        let axis = InputEvent::PointerAxis {
            time_ms: 40,
            source: AxisSource::Wheel,
            axis: Axis::Vertical,
            delta: 15.0,
            value120: 120,
            inverted: false,
            device: None,
        };
        assert_eq!(host.offer_input(axis.clone()), InputDisposition::Consume);
        assert_eq!(last(&seen), Some(("a", MotionAction::Scroll)));
        assert_eq!(
            host.offer_input(InputEvent::PointerFrame),
            InputDisposition::Consume
        );
        assert_eq!(
            host.offer_input(motion(400.0, 300.0)),
            InputDisposition::Pass
        );
        assert_eq!(host.offer_input(axis), InputDisposition::Pass);
        assert_eq!(
            host.offer_input(InputEvent::PointerFrame),
            InputDisposition::Pass
        );
        // Touch: the down decides the rest of the sequence.
        let down = |id, x, y| InputEvent::TouchDown {
            time_ms: 50,
            id,
            position: Point { x, y },
            output: Some(FIRST),
            device: None,
        };
        let moved = |id, x, y| InputEvent::TouchMotion {
            time_ms: 51,
            id,
            position: Point { x, y },
        };
        let up = |id| InputEvent::TouchUp { time_ms: 52, id };
        seen.borrow_mut().clear();
        assert_eq!(
            host.offer_input(down(1, 400.0, 20.0)),
            InputDisposition::Consume
        );
        assert_eq!(
            host.offer_input(moved(1, 400.0, 300.0)),
            InputDisposition::Consume
        );
        assert_eq!(
            host.offer_input(InputEvent::TouchFrame),
            InputDisposition::Consume
        );
        assert_eq!(host.offer_input(up(1)), InputDisposition::Consume);
        assert_eq!(
            *seen.borrow(),
            vec![
                ("a", MotionAction::Down),
                ("a", MotionAction::Move),
                ("a", MotionAction::Up)
            ]
        );
        assert_eq!(
            host.offer_input(InputEvent::TouchFrame),
            InputDisposition::Pass
        );
        assert_eq!(
            host.offer_input(down(2, 400.0, 300.0)),
            InputDisposition::Pass
        );
        assert_eq!(
            host.offer_input(moved(2, 400.0, 20.0)),
            InputDisposition::Pass
        );
        assert_eq!(host.offer_input(up(2)), InputDisposition::Pass);
        seen.borrow_mut().clear();
        host.offer_input(down(3, 50.0, 20.0));
        host.offer_input(InputEvent::TouchCancel);
        assert_eq!(
            *seen.borrow(),
            vec![("c", MotionAction::Down), ("c", MotionAction::Cancel)]
        );
        assert_eq!(host.offer_input(up(3)), InputDisposition::Pass);
        host.stop_shell();
    }

    #[test]
    fn while_locked_only_the_lock_screen_is_hit_and_client_focus_stays() {
        let _device = hypertk_fake_host::testing::one_device_at_a_time();
        let (host, options) = degraded();
        let seen: Seen = Rc::default();
        let record = seen.clone();
        let lock: Rc<RefCell<Option<SessionLock>>> = Rc::default();
        let keep_lock = lock.clone();
        let window: Rc<RefCell<Option<LayerWindow>>> = Rc::default();
        let keep = window.clone();
        host.start_shell(shell_factory(
            options,
            Rc::new(move |app, _| {
                let mut options = layer(app, Layer::Top, Anchors::ALL, Size::ZERO);
                options.keyboard = KeyboardInteractivity::OnDemand;
                let bar = LayerWindow::new(app, options)?;
                recording(&bar, "bar", &record);
                *keep.borrow_mut() = Some(bar);
                let lock = SessionLock::lock(app)?;
                lock.per_screen(|_| {});
                *keep_lock.borrow_mut() = Some(lock);
                Ok(Box::new(()))
            }),
        ));
        assert!(host.calls_of("lock").len() == 1);
        let lock_element = host
            .scene(FIRST)
            .iter()
            .find(|e| e.lock_screen)
            .map(|e| e.id)
            .expect("a lock-screen element");
        assert_eq!(host.keyboard_focus(), Some(lock_element));
        assert_eq!(
            host.offer_input(motion(10.0, 10.0)),
            InputDisposition::Consume
        );
        assert!(seen.borrow().is_empty(), "the bar is under the lock");
        lock.borrow().as_ref().expect("a lock").unlock();
        flush(&host);
        assert_eq!(host.calls_of("unlock").len(), 1);
        assert!(host.scene(FIRST).iter().all(|e| !e.lock_screen));
        assert_eq!(hovered(&host, &seen, 20.0, 20.0), Some("bar"));
        // A click gives the on-demand bar the keyboard ...
        host.offer_input(button(ButtonState::Pressed));
        host.offer_input(button(ButtonState::Released));
        let bar = window.borrow().as_ref().expect("a bar").clone();
        assert!(bar.active());
        let focus_calls = host.calls_of("set_keyboard_focus").len();
        // ... until a client is focused: the host is told that the shell lets
        // go, and the shell does not take it back.
        host.add_window(window_info(5, "client", "a client", 1));
        host.focus_window(Some(WindowId(5)));
        assert!(!bar.active());
        assert_eq!(host.calls_of("set_keyboard_focus").len(), focus_calls + 1);
        assert_eq!(host.keyboard_focus(), None);
        flush(&host);
        flush(&host);
        assert_eq!(host.calls_of("set_keyboard_focus").len(), focus_calls + 1);
        host.stop_shell();
    }

    #[test]
    fn screens_follow_the_compositors_outputs() {
        let _device = hypertk_fake_host::testing::one_device_at_a_time();
        let (host, options) = degraded();
        let app_seen: Rc<RefCell<Option<App>>> = Rc::default();
        let keep = app_seen.clone();
        let window: Rc<RefCell<Option<LayerWindow>>> = Rc::default();
        let keep_window = window.clone();
        host.start_shell(shell_factory(
            options,
            Rc::new(move |app, _| {
                *keep.borrow_mut() = Some(app.clone());
                let _ = &keep_window;
                Ok(Box::new(()))
            }),
        ));
        let app = app_seen.borrow().clone().expect("started");
        let names = |app: &App| {
            app.screens()
                .list()
                .iter()
                .map(Screen::name)
                .collect::<Vec<_>>()
        };
        assert_eq!(names(&app), vec!["HEADLESS-1".to_string()]);
        let first = app.screens().by_name("HEADLESS-1").expect("a screen");
        assert_eq!(first.color_description(), Some(ColorDescription::srgb()));
        assert_eq!(first.hdr(), None);
        assert!(first.wl_output().is_none());
        assert_eq!(first.logical_geometry(), Rect::new(0.0, 0.0, 800.0, 600.0));
        // Added, then switched to HDR.
        let second = host.add_output(&OutputSpec::new("HEADLESS-2", 640, 480));
        assert_eq!(
            names(&app),
            vec!["HEADLESS-1".to_string(), "HEADLESS-2".to_string()]
        );
        let mut hdr = HdrMetadata::default();
        hdr.transfer = TransferFunction::St2084Pq;
        hdr.max_cll = 1000.0;
        let info = host.edit_model(|model| {
            let info = model
                .outputs
                .iter_mut()
                .find(|o| o.id == second)
                .expect("the added output");
            info.color = ColorDescription::bt2020_pq();
            info.hdr = Some(hdr);
            info.hdr_capable = true;
            info.clone()
        });
        host.push_event(Event::OutputChanged(info.clone()));
        let screen = app.screens().by_name("HEADLESS-2").expect("the new screen");
        assert_eq!(
            screen.color_description(),
            Some(ColorDescription::bt2020_pq())
        );
        assert_eq!(screen.hdr(), Some(hdr));
        assert_eq!(screen.logical_geometry().x, 800.0);
        // A window on it is placed there; a disabled output is no screen.
        let on_second = {
            let mut options = layer(&app, Layer::Top, Anchors::NONE, Size::new(100.0, 50.0));
            options.output = Some("HEADLESS-2".into());
            LayerWindow::new(&app, options).expect("a window")
        };
        flush(&host);
        assert_eq!(host.scene(second).len(), 1);
        let mut disabled = info.clone();
        disabled.enabled = false;
        host.push_event(Event::OutputChanged(disabled));
        assert_eq!(names(&app), vec!["HEADLESS-1".to_string()]);
        host.push_event(Event::OutputChanged(info));
        assert_eq!(names(&app).len(), 2);
        // Removed: the screen goes, and its window leaves the elements.
        host.clear_calls();
        host.remove_output(second);
        flush(&host);
        assert_eq!(names(&app), vec!["HEADLESS-1".to_string()]);
        assert!(
            host.calls_of("commit_scene")
                .iter()
                .all(|c| !c.args.contains("OutputId(2)")),
            "{:?}",
            host.calls_of("commit_scene")
        );
        assert!(host.scene(FIRST).is_empty());
        drop(on_second);
        drop(app);
        host.stop_shell();
    }

    #[test]
    fn the_loop_runs_on_the_fake_hosts_loop_calls() {
        let _device = hypertk_fake_host::testing::one_device_at_a_time();
        // Not degraded: the 1.5 loop calls answer (no driver is selected in
        // this process, so the fake host has no device).
        let host = FakeHost::new(FakeHostOptions::with_outputs(outputs()));
        let ticks = Rc::new(Cell::new(0));
        host.start_shell(shell_factory(options(), timer_start(ticks.clone())));
        assert_eq!(host.calls_of("watch_fd").len(), 1);
        assert!(host.armed().0 == 1, "{:?}", host.armed());
        run_until(&host, || ticks.get() > 0);
        assert!(ticks.get() > 0);
        assert_eq!(host.restarts(), 0);
        host.stop_shell();
        assert_eq!(host.armed(), (0, 0, 0));
    }

    #[test]
    fn a_degraded_fake_host_runs_the_loop_on_the_driver_and_does_not_spin() {
        let _device = hypertk_fake_host::testing::one_device_at_a_time();
        support::capture_log();
        let (host, options) = degraded();
        let ticks = Rc::new(Cell::new(0));
        let window: Rc<RefCell<Option<LayerWindow>>> = Rc::default();
        let keep = window.clone();
        let start_ticks = timer_start(ticks.clone());
        host.start_shell(shell_factory(
            options,
            Rc::new(move |app, context| {
                let value = start_ticks(app, context)?;
                let options = layer(app, Layer::Top, Anchors::TOP, Size::new(100.0, 40.0));
                *keep.borrow_mut() = Some(LayerWindow::new(app, options)?);
                Ok(value)
            }),
        ));
        assert!(host.calls_of("watch_fd").len() <= 1);
        let (watches, timers, wakes) = host.armed();
        assert_eq!((watches, timers), (0, 0));
        assert!(wakes >= 1, "the driver waits on the app's loop");
        run_until(&host, || ticks.get() > 0);
        assert!(ticks.get() > 0);
        // A frame request falls back to a timer once; then nothing wakes.
        window.borrow().as_ref().expect("a window").request_frame();
        flush(&host);
        let until = Instant::now() + Duration::from_millis(300);
        while Instant::now() < until {
            host.run_loop(Duration::from_millis(10));
        }
        assert!(host.calls_of("schedule_frame").len() <= 1);
        let ran = host.run_loop(Duration::from_millis(50));
        assert_eq!(ran, 0, "the loop keeps waking");
        assert_eq!(support::info_lines("the host cannot take images yet"), 1);
        assert_eq!(host.restarts(), 0);
        host.stop_shell();
        assert_eq!(host.armed(), (0, 0, 0));
    }

    #[test]
    fn a_host_without_scene_commits_gets_the_scene_through_render() {
        let _device = hypertk_fake_host::testing::one_device_at_a_time();
        let host = TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 800.0, 600.0)], true);
        host.refuse_scene.set(true);
        host.schedule_frames.set(true);
        let harness = start(
            host.clone(),
            options(),
            Rc::new(|app, _| {
                let options = layer(app, Layer::Top, Anchors::TOP, Size::new(100.0, 40.0));
                Ok(Box::new(LayerWindow::new(app, options)?))
            }),
        );
        assert!(host.state.borrow().count("schedule_frame") >= 1);
        let mut frame = FrameContext::default();
        frame.output = FIRST;
        let outcome = harness
            .call(|shell| shell.render(&frame))
            .expect("render does not panic");
        let commit = outcome.commit.expect("the scene comes with the frame");
        assert_eq!(commit.output, FIRST);
        assert_eq!(commit.elements.len(), 1);
        assert_eq!(commit.elements[0].rect.width, 100.0);
        harness.stop();
    }

    // --------------------------------------------------------------------
    // With a device: the test binary runs itself again with the driver
    // chosen in its environment (lavapipe, or the real GPU with
    // HYPERTK_TEST_REAL_GPU=1; docs/EMBEDDED.md section 3.5).

    const DEVICE_CHILD: &str = "HYPERTK_EMBEDDED_DEVICE_CHILD";

    #[test]
    fn a_device_is_found_and_images_go_through_render() {
        let _device = hypertk_fake_host::testing::one_device_at_a_time();
        let exe = std::env::current_exe().expect("the test binary");
        let mut command = std::process::Command::new(exe);
        command.args([
            "on_fake_host::device_child",
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ]);
        if hypertk_fake_host::testing::real_gpu_requested() {
            command.env(DEVICE_CHILD, "1");
        } else {
            let Some(environment) = hypertk_render::testing::lavapipe_child_environment() else {
                println!("skipped: lavapipe not installed");
                return;
            };
            command
                .env_clear()
                .envs(environment.set)
                .env(DEVICE_CHILD, "1");
        }
        let output = command.output().expect("run the child");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "the device child failed:\n{stdout}\n{stderr}"
        );
        assert!(stdout.contains("1 passed"), "{stdout}");
        if stdout.contains("skipped") {
            println!("skipped: no device in the child");
        } else {
            assert!(stdout.contains("embedded device: ok"), "{stdout}\n{stderr}");
        }
    }

    #[test]
    #[ignore = "run by a_device_is_found_and_images_go_through_render in a child process"]
    fn device_child() {
        let _device = hypertk_fake_host::testing::one_device_at_a_time();
        if std::env::var_os(DEVICE_CHILD).is_none_or(|v| v != "1") {
            return;
        }
        support::capture_log();
        if !hypertk_fake_host::testing::device_or_skip() {
            return;
        }
        let fake = FakeHost::new(FakeHostOptions::with_outputs(vec![OutputSpec::new(
            "HEADLESS-1",
            64,
            48,
        )]));
        let Some(device) = Host::vulkan_device(&fake) else {
            println!("skipped: the fake host has no device");
            return;
        };

        // The device appears after OutputChanged (HyperWM gets its renderer
        // while the shell runs): one cheap lookup, then every window draws.
        let host = TestHost::new(vec![output(1, "HEADLESS-1", 0.0, 64.0, 48.0)], true);
        host.schedule_frames.set(true);
        let harness = start(
            host.clone(),
            options(),
            Rc::new(|app, _| {
                let options = layer(app, Layer::Background, Anchors::ALL, Size::ZERO);
                Ok(Box::new(LayerWindow::new(app, options)?))
            }),
        );
        assert_eq!(support::info_lines("the host cannot take images yet"), 1);
        let lookups = host.state.borrow().count("vulkan_device");
        harness.event(Event::Submap(String::new()));
        assert_eq!(host.state.borrow().count("vulkan_device"), lookups);
        // The first frame is made (without a device, nothing to draw).
        let mut frame = FrameContext::default();
        frame.output = FIRST;
        let outcome = harness
            .call(|shell| shell.render(&frame))
            .expect("render does not panic");
        assert!(outcome.images.is_empty());
        *host.device.borrow_mut() = Some(device);
        let frames = host.state.borrow().count("schedule_frame");
        harness.event(Event::OutputChanged(output(
            1,
            "HEADLESS-1",
            0.0,
            64.0,
            48.0,
        )));
        assert_eq!(host.state.borrow().count("vulkan_device"), lookups + 1);
        assert_eq!(support::info_lines("drawing on the compositor's device"), 1);
        assert!(
            host.state.borrow().count("schedule_frame") > frames,
            "damage_all asks for a frame"
        );
        harness.stop();

        // On the fake host with its device from the start: an external
        // image goes out with the frame, is composed, and comes back with
        // ImageReleased when it is replaced.
        let window: Rc<RefCell<Option<LayerWindow>>> = Rc::default();
        let keep = window.clone();
        fake.start_shell(shell_factory(
            options(),
            Rc::new(move |app, _| {
                let options = layer(app, Layer::Background, Anchors::ALL, Size::ZERO);
                *keep.borrow_mut() = Some(LayerWindow::new(app, options)?);
                Ok(Box::new(()))
            }),
        ));
        assert!(fake.frame_pending(FIRST), "the first image is asked for");
        let fill = |rgba: [u8; 4]| rgba.repeat(64 * 48);
        let red = fake
            .create_test_image(vk::Format::R8G8B8A8_UNORM, 64, 48, &fill([255, 0, 0, 255]))
            .expect("a red image");
        let green = fake
            .create_test_image(vk::Format::R8G8B8A8_UNORM, 64, 48, &fill([0, 255, 0, 255]))
            .expect("a green image");
        let released = Rc::new(Cell::new(0));
        let external = |image: &hypertk_fake_host::TestImage| {
            let mut external = ExternalImage::new(image.shell_image(ImageId(0)));
            let released = released.clone();
            external.on_released = Some(Box::new(move || released.set(released.get() + 1)));
            external
        };
        let bar = window.borrow().clone().expect("a window");
        set_external_image(&bar, Some(external(&red))).expect("a device");
        flush(&fake);
        let info = fake.frame(FIRST).expect("a frame");
        assert!(info.rendered);
        assert_eq!(info.drawn, 1);
        let element = &fake.scene(FIRST)[0];
        assert!(element.image.is_some(), "{element:#?}");
        let pixels = fake.pixels(FIRST).expect("pixels");
        assert_eq!(pixels.pixel(10, 10), [255, 0, 0, 255]);
        set_external_image(&bar, Some(external(&green))).expect("a device");
        flush(&fake);
        fake.frame(FIRST).expect("a frame");
        assert_eq!(
            fake.pixels(FIRST).expect("pixels").pixel(10, 10),
            [0, 255, 0, 255]
        );
        // The replaced image comes back.
        let until = Instant::now() + Duration::from_secs(5);
        while released.get() == 0 && Instant::now() < until {
            fake.run_pending_frames().expect("frames");
            flush(&fake);
            std::thread::sleep(Duration::from_millis(5));
        }
        assert_eq!(released.get(), 1);
        drop(bar);
        fake.stop_shell();
        drop((red, green));
        println!("embedded device: ok");
    }
}
