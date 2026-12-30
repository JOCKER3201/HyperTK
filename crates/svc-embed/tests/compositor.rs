//! HyperTK, no upstream counterpart: `hypertk_svc_embed::Compositor` against a
//! recording host.

use std::cell::{Cell, RefCell};
use std::os::fd::{AsFd, OwnedFd};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::rc::Rc;
use std::sync::{Mutex, Once};
use std::thread::ThreadId;
use std::time::Duration;

use hypertk_svc_embed::hyperwm_embed::bell::BellSound;
use hypertk_svc_embed::hyperwm_embed::clipboard::{
    SelectionInfo, SelectionKind, SelectionOwner, SelectionSource,
};
use hypertk_svc_embed::hyperwm_embed::color::{Ctm, GammaRamp};
use hypertk_svc_embed::hyperwm_embed::dispatch::{DispatchOutcome, DispatchResult, DispatcherFn};
use hypertk_svc_embed::hyperwm_embed::effects::WindowTransform;
use hypertk_svc_embed::hyperwm_embed::event_loop::{FdCallback, FdInterest, TimerCallback};
use hypertk_svc_embed::hyperwm_embed::events::CustomArg;
use hypertk_svc_embed::hyperwm_embed::geometry::{Edges, Point, Rect};
use hypertk_svc_embed::hyperwm_embed::home::HomeState;
use hypertk_svc_embed::hyperwm_embed::idle::{
    IdleState, IdleTimeoutOptions, IdleTimeoutState, Inhibitor, InhibitorKind,
};
use hypertk_svc_embed::hyperwm_embed::input::{CursorShape, GrabKind};
use hypertk_svc_embed::hyperwm_embed::keyboard::KeyboardState;
use hypertk_svc_embed::hyperwm_embed::layer::LayerInfo;
use hypertk_svc_embed::hyperwm_embed::lock::{LockOwner, LockState};
use hypertk_svc_embed::hyperwm_embed::notification::CompositorNotification;
use hypertk_svc_embed::hyperwm_embed::output::OutputInfo;
use hypertk_svc_embed::hyperwm_embed::overview::{NavigationOutcome, OutputStyle, OverviewState};
use hypertk_svc_embed::hyperwm_embed::render::Presentation;
use hypertk_svc_embed::hyperwm_embed::scene::SceneCommit;
use hypertk_svc_embed::hyperwm_embed::snapshot::HostInfo;
use hypertk_svc_embed::hyperwm_embed::tablet::{Orientation, TabletModeState};
use hypertk_svc_embed::hyperwm_embed::text_input::{Preedit, TextInputState};
use hypertk_svc_embed::hyperwm_embed::window::{FullscreenMode, WindowInfo};
use hypertk_svc_embed::hyperwm_embed::workspace::WorkspaceInfo;
use hypertk_svc_embed::hyperwm_embed::{
    EffectId, ElementId, Event, FdWatchId, GrabId, Host, HostError, IdleTimeoutId, ImageId,
    InhibitorId, LayerId, OutputId, Snapshot, TimerId, WindowId, WorkspaceId,
};
use hypertk_svc_embed::{Change, Compositor};

// ---------------------------------------------------------------------- //
// A logger that keeps the records of every test thread apart

static RECORDS: Mutex<Vec<(ThreadId, log::Level, String)>> = Mutex::new(Vec::new());
static LOGGER_INIT: Once = Once::new();

struct CaptureLogger;

impl log::Log for CaptureLogger {
    fn enabled(&self, _: &log::Metadata) -> bool {
        true
    }

    fn log(&self, record: &log::Record) {
        RECORDS.lock().unwrap().push((
            std::thread::current().id(),
            record.level(),
            record.args().to_string(),
        ));
    }

    fn flush(&self) {}
}

fn init_logger() {
    LOGGER_INIT.call_once(|| {
        log::set_logger(&CaptureLogger).unwrap();
        log::set_max_level(log::LevelFilter::Debug);
    });
}

/// What this test's thread logged at `level`.
fn logged(level: log::Level) -> Vec<String> {
    let me = std::thread::current().id();
    RECORDS
        .lock()
        .unwrap()
        .iter()
        .filter(|(thread, record_level, _)| *thread == me && *record_level == level)
        .map(|(_, _, message)| message.clone())
        .collect()
}

// ---------------------------------------------------------------------- //
// The recording host

#[derive(Default)]
struct RecordingHost {
    calls: RefCell<Vec<String>>,
    /// Every call answers `NotSupported` (or nothing) when set.
    unsupported: Cell<bool>,
    selection: RefCell<Option<SelectionInfo>>,
    /// The host's stacking order (bottom first) that `Host::windows` lists.
    stacking: RefCell<Vec<WindowInfo>>,
    dispatchers: RefCell<Vec<(String, DispatcherFn)>>,
}

impl RecordingHost {
    fn record(&self, call: impl Into<String>) {
        self.calls.borrow_mut().push(call.into());
    }

    fn calls(&self) -> Vec<String> {
        self.calls.borrow().clone()
    }

    fn answer<T>(&self, method: &'static str, value: T) -> Result<T, HostError> {
        if self.unsupported.get() {
            Err(HostError::NotSupported(method))
        } else {
            Ok(value)
        }
    }
}

impl Host for RecordingHost {
    fn info(&self) -> HostInfo {
        self.record("info");
        let mut info = HostInfo::default();
        info.version = "test".to_string();
        info
    }

    fn windows(&self) -> Vec<WindowInfo> {
        self.stacking.borrow().clone()
    }

    fn dispatch(&self, dispatcher: &str, argument: &str) -> DispatchResult {
        self.record(format!("dispatch {dispatcher} {argument}"));
        if self.unsupported.get() {
            return Err("dispatchers are not supported by this host".into());
        }
        let handler = self
            .dispatchers
            .borrow()
            .iter()
            .find(|(name, _)| name == dispatcher)
            .map(|(_, handler)| handler.clone());
        match handler {
            Some(handler) => handler(argument),
            None => Ok(DispatchOutcome::new()),
        }
    }

    fn register_dispatcher(&self, name: &str, handler: DispatcherFn) -> Result<(), HostError> {
        self.record(format!("register_dispatcher {name}"));
        self.answer("register_dispatcher", ())?;
        self.dispatchers
            .borrow_mut()
            .push((name.to_string(), handler));
        Ok(())
    }

    fn unregister_dispatcher(&self, name: &str) -> Result<(), HostError> {
        self.record(format!("unregister_dispatcher {name}"));
        self.answer("unregister_dispatcher", ())
    }

    fn exec(&self, command: &str) -> Result<i32, HostError> {
        self.record(format!("exec {command}"));
        self.answer("exec", 4242)
    }

    fn set_reserved_area(&self, output: OutputId, edges: Edges) -> Result<(), HostError> {
        self.record(format!("set_reserved_area {} top={}", output.0, edges.top));
        self.answer("set_reserved_area", ())
    }

    fn set_gamma(&self, output: OutputId, ramp: Option<GammaRamp>) -> Result<(), HostError> {
        self.record(format!("set_gamma {} {}", output.0, ramp.is_some()));
        self.answer("set_gamma", ())
    }

    fn set_ctm(&self, output: OutputId, ctm: Option<Ctm>) -> Result<(), HostError> {
        self.record(format!("set_ctm {} {}", output.0, ctm.is_some()));
        self.answer("set_ctm", ())
    }

    fn set_output_power(&self, output: OutputId, on: bool) -> Result<(), HostError> {
        self.record(format!("set_output_power {} {on}", output.0));
        self.answer("set_output_power", ())
    }

    fn set_output_style(
        &self,
        output: OutputId,
        style: Option<OutputStyle>,
    ) -> Result<(), HostError> {
        self.record(format!("set_output_style {} {}", output.0, style.is_some()));
        self.answer("set_output_style", ())
    }

    fn set_shell_overlay(&self, output: OutputId, open: bool) -> Result<(), HostError> {
        self.record(format!("set_shell_overlay {} {open}", output.0));
        self.answer("set_shell_overlay", ())
    }

    fn schedule_frame(&self, output: OutputId) -> Result<(), HostError> {
        self.record(format!("schedule_frame {}", output.0));
        self.answer("schedule_frame", ())
    }

    fn commit_scene(&self, commit: SceneCommit) -> Result<(), HostError> {
        self.record(format!("commit_scene {}", commit.output.0));
        self.answer("commit_scene", ())
    }

    fn watch_window_texture(&self, window: WindowId, watch: bool) -> Result<(), HostError> {
        self.record(format!("watch_window_texture {} {watch}", window.0));
        self.answer("watch_window_texture", ())
    }

    fn set_window_transform(
        &self,
        window: WindowId,
        transform: Option<WindowTransform>,
    ) -> Result<(), HostError> {
        self.record(format!(
            "set_window_transform {} {}",
            window.0,
            transform.is_some()
        ));
        self.answer("set_window_transform", ())
    }

    fn finish_effect(&self, effect: EffectId) -> Result<(), HostError> {
        self.record(format!("finish_effect {}", effect.0));
        self.answer("finish_effect", ())
    }

    fn set_keyboard_focus(&self, element: Option<ElementId>) -> Result<(), HostError> {
        self.record(format!("set_keyboard_focus {:?}", element.map(|e| e.0)));
        self.answer("set_keyboard_focus", ())
    }

    fn set_cursor_shape(&self, shape: CursorShape) -> Result<(), HostError> {
        self.record(format!("set_cursor_shape {shape:?}"));
        self.answer("set_cursor_shape", ())
    }

    fn grab_input(&self, element: ElementId, kind: GrabKind) -> Result<GrabId, HostError> {
        self.record(format!("grab_input {} {kind:?}", element.0));
        self.answer("grab_input", GrabId(7))
    }

    fn release_grab(&self, grab: GrabId) -> Result<(), HostError> {
        self.record(format!("release_grab {}", grab.0));
        self.answer("release_grab", ())
    }

    fn cursor_position(&self) -> Point {
        self.record("cursor_position");
        Point { x: 12.0, y: 34.0 }
    }

    fn warp_cursor(&self, position: Point) -> Result<(), HostError> {
        self.record(format!("warp_cursor {} {}", position.x, position.y));
        self.answer("warp_cursor", ())
    }

    fn text_input_commit(&self, text: &str) -> Result<(), HostError> {
        self.record(format!("text_input_commit {text}"));
        self.answer("text_input_commit", ())
    }

    fn text_input_preedit(&self, preedit: Option<Preedit>) -> Result<(), HostError> {
        self.record(format!("text_input_preedit {:?}", preedit.map(|p| p.text)));
        self.answer("text_input_preedit", ())
    }

    fn text_input_delete_surrounding(&self, before: u32, after: u32) -> Result<(), HostError> {
        self.record(format!("text_input_delete_surrounding {before} {after}"));
        self.answer("text_input_delete_surrounding", ())
    }

    fn selection(&self, kind: SelectionKind) -> Option<SelectionInfo> {
        self.record(format!("selection {kind:?}"));
        self.selection
            .borrow()
            .clone()
            .filter(|info| info.kind == kind)
    }

    fn read_selection(
        &self,
        kind: SelectionKind,
        mime_type: &str,
        _fd: OwnedFd,
    ) -> Result<(), HostError> {
        self.record(format!("read_selection {kind:?} {mime_type}"));
        self.answer("read_selection", ())
    }

    fn set_selection(
        &self,
        kind: SelectionKind,
        source: Option<Rc<dyn SelectionSource>>,
    ) -> Result<(), HostError> {
        self.record(format!("set_selection {kind:?} {}", source.is_some()));
        self.answer("set_selection", ())
    }

    fn add_idle_timeout(&self, options: IdleTimeoutOptions) -> Result<IdleTimeoutId, HostError> {
        self.record(format!("add_idle_timeout {:?}", options.timeout));
        self.answer("add_idle_timeout", IdleTimeoutId(5))
    }

    fn remove_idle_timeout(&self, timeout: IdleTimeoutId) -> Result<(), HostError> {
        self.record(format!("remove_idle_timeout {}", timeout.0));
        self.answer("remove_idle_timeout", ())
    }

    fn inhibit_idle(&self, reason: &str) -> Result<InhibitorId, HostError> {
        self.record(format!("inhibit_idle {reason}"));
        self.answer("inhibit_idle", InhibitorId(6))
    }

    fn uninhibit_idle(&self, inhibitor: InhibitorId) -> Result<(), HostError> {
        self.record(format!("uninhibit_idle {}", inhibitor.0));
        self.answer("uninhibit_idle", ())
    }

    fn notify_activity(&self) -> Result<(), HostError> {
        self.record("notify_activity");
        self.answer("notify_activity", ())
    }

    fn lock(&self) -> Result<(), HostError> {
        self.record("lock");
        self.answer("lock", ())
    }

    fn unlock(&self) -> Result<(), HostError> {
        self.record("unlock");
        self.answer("unlock", ())
    }

    fn set_rotation_lock(&self, locked: bool) -> Result<(), HostError> {
        self.record(format!("set_rotation_lock {locked}"));
        self.answer("set_rotation_lock", ())
    }

    fn watch_fd(
        &self,
        _fd: std::os::fd::BorrowedFd<'_>,
        interest: FdInterest,
        _callback: FdCallback,
    ) -> Result<FdWatchId, HostError> {
        self.record(format!("watch_fd {}", interest.0));
        self.answer("watch_fd", FdWatchId(8))
    }

    fn update_fd_watch(&self, watch: FdWatchId, interest: FdInterest) -> Result<(), HostError> {
        self.record(format!("update_fd_watch {} {}", watch.0, interest.0));
        self.answer("update_fd_watch", ())
    }

    fn unwatch_fd(&self, watch: FdWatchId) -> Result<(), HostError> {
        self.record(format!("unwatch_fd {}", watch.0));
        self.answer("unwatch_fd", ())
    }

    fn add_timer(
        &self,
        deadline: Duration,
        _callback: TimerCallback,
    ) -> Result<TimerId, HostError> {
        self.record(format!("add_timer {}", deadline.as_millis()));
        self.answer("add_timer", TimerId(9))
    }

    fn remove_timer(&self, timer: TimerId) -> Result<(), HostError> {
        self.record(format!("remove_timer {}", timer.0));
        self.answer("remove_timer", ())
    }
}

// ---------------------------------------------------------------------- //
// Fixtures

fn output(id: i64, name: &str) -> OutputInfo {
    let mut info = OutputInfo::default();
    info.id = OutputId(id);
    info.name = name.to_string();
    info.enabled = true;
    info
}

fn workspace(id: i64, name: &str, output: Option<i64>) -> WorkspaceInfo {
    let mut info = WorkspaceInfo::default();
    info.id = WorkspaceId(id);
    info.name = name.to_string();
    info.output = output.map(OutputId);
    info.special = name.starts_with("special:");
    info
}

fn window(id: u64, app_id: &str, workspace: i64) -> WindowInfo {
    let mut info = WindowInfo::default();
    info.id = WindowId(id);
    info.app_id = app_id.to_string();
    info.title = format!("{app_id} title");
    info.workspace = WorkspaceId(workspace);
    info.output = Some(OutputId(1));
    info.mapped = true;
    info
}

fn layer(id: u64, namespace: &str) -> LayerInfo {
    let mut info = LayerInfo::default();
    info.id = LayerId(id);
    info.namespace = namespace.to_string();
    info
}

fn snapshot() -> Snapshot {
    let mut first = output(1, "DP-1");
    first.active_workspace = Some(WorkspaceId(1));
    first.focused = true;
    let mut second = output(2, "HDMI-A-1");
    second.active_workspace = Some(WorkspaceId(2));
    second.home = true;

    let mut one = window(0x10, "org.example.Files", 1);
    one.focus_history_index = Some(1);
    let mut two = window(0x20, "org.example.Terminal", 1);
    two.focus_history_index = Some(0);

    let mut snapshot = Snapshot::default();
    snapshot.restarts = 2;
    snapshot.outputs = vec![first, second];
    snapshot.workspaces = vec![
        workspace(1, "1", Some(1)),
        workspace(2, "2", Some(2)),
        workspace(-98, "special:scratch", Some(1)),
    ];
    snapshot.windows = vec![one, two];
    snapshot.layers = vec![layer(1, "panel")];
    snapshot.focus.window = Some(WindowId(0x20));
    snapshot.focus.output = Some(OutputId(1));
    snapshot.focus.history = vec![WindowId(0x20), WindowId(0x10)];
    snapshot.lock = LockState::Locked {
        owner: LockOwner::Shell,
        owner_gone: false,
    };
    let mut idle = IdleState::default();
    idle.inhibited = true;
    idle.inhibitors = vec![Inhibitor::new(
        InhibitorId(3),
        InhibitorKind::Shell {
            reason: "video".to_string(),
        },
    )];
    snapshot.idle = idle;
    let mut tablet = TabletModeState::default();
    tablet.tablet_mode = true;
    tablet.orientation = Orientation::LeftUp;
    snapshot.tablet = tablet;
    let mut keyboard = KeyboardState::default();
    keyboard.repeat_rate = 25;
    snapshot.keyboard = Some(keyboard);
    snapshot.selections = vec![SelectionInfo::new(
        SelectionKind::Clipboard,
        vec!["text/plain".to_string()],
        SelectionOwner::Shell,
    )];
    snapshot.submap = "resize".to_string();
    snapshot
}

fn service() -> (Compositor, Rc<RecordingHost>) {
    init_logger();
    let host = Rc::new(RecordingHost::default());
    let compositor = Compositor::new(host.clone(), snapshot());
    (compositor, host)
}

/// Collects what the service notifies.
fn record(
    compositor: &Compositor,
) -> (
    Rc<RefCell<Vec<Change>>>,
    hypertk_core::subscription::Subscription,
) {
    let changes = Rc::new(RefCell::new(Vec::new()));
    let sink = changes.clone();
    let subscription = compositor.subscribe(move |change| sink.borrow_mut().push(change.clone()));
    (changes, subscription)
}

// ---------------------------------------------------------------------- //
// The model

#[test]
fn model_is_built_from_the_snapshot() {
    let (compositor, _host) = service();

    assert_eq!(compositor.snapshot(), snapshot());
    let outputs = compositor.outputs();
    assert_eq!(
        outputs.iter().map(|o| o.name.as_str()).collect::<Vec<_>>(),
        ["DP-1", "HDMI-A-1"]
    );
    assert_eq!(compositor.output(OutputId(2)).unwrap().name, "HDMI-A-1");
    assert!(compositor.output(OutputId(9)).is_none());
    assert_eq!(compositor.focused_output(), Some(OutputId(1)));
    assert_eq!(
        compositor.active_workspace(OutputId(1)),
        Some(WorkspaceId(1))
    );
    assert_eq!(
        compositor.active_workspace(OutputId(2)),
        Some(WorkspaceId(2))
    );
    assert_eq!(compositor.active_workspace(OutputId(9)), None);
    assert_eq!(compositor.workspaces().len(), 3);
    assert!(compositor.workspaces().iter().any(|w| w.special));
    assert_eq!(
        compositor
            .windows()
            .iter()
            .map(|w| w.id())
            .collect::<Vec<_>>(),
        [WindowId(0x10), WindowId(0x20)]
    );
    assert_eq!(
        compositor.window(WindowId(0x20)).unwrap().app_id(),
        "org.example.Terminal"
    );
    assert!(compositor.window(WindowId(0x30)).is_none());
    assert_eq!(compositor.focused_window(), Some(WindowId(0x20)));
    assert_eq!(compositor.layers().len(), 1);
    assert!(compositor.lock_state().is_locked());
    assert!(compositor.idle_state().inhibited);
    assert!(compositor.tablet_mode().tablet_mode);
    assert_eq!(compositor.tablet_mode().orientation, Orientation::LeftUp);
    assert_eq!(compositor.keyboard().unwrap().repeat_rate, 25);
    assert!(compositor.text_input().is_none());
    assert_eq!(compositor.selections().len(), 1);
    assert_eq!(compositor.submap(), "resize");
    assert!(compositor.is_home(OutputId(2)));
    assert!(!compositor.is_home(OutputId(1)));
    assert!(!compositor.is_home(OutputId(9)));
}

#[test]
fn focus_falls_back_to_the_outputs_flag_and_the_windows_indices() {
    init_logger();
    let mut snapshot = snapshot();
    snapshot.focus = Default::default();
    let compositor = Compositor::new(Rc::new(RecordingHost::default()), snapshot);
    assert_eq!(compositor.focused_output(), Some(OutputId(1)));
    assert_eq!(compositor.focused_window(), None);

    // The history comes from the indices: focusing the other window swaps them.
    compositor.handle_event(&Event::WindowFocused(Some(WindowId(0x10))));
    assert_eq!(
        compositor
            .window(WindowId(0x10))
            .unwrap()
            .focus_history_index(),
        Some(0)
    );
    assert_eq!(
        compositor
            .window(WindowId(0x20))
            .unwrap()
            .focus_history_index(),
        Some(1)
    );
}

#[test]
fn reset_replaces_the_model_and_notifies() {
    let (compositor, _host) = service();
    let (changes, _subscription) = record(&compositor);

    let mut next = Snapshot::default();
    next.outputs = vec![output(5, "eDP-1")];
    next.submap = String::new();
    compositor.reset(next.clone());

    assert_eq!(*changes.borrow(), [Change::Reset]);
    assert_eq!(compositor.snapshot(), next);
    assert_eq!(compositor.outputs().len(), 1);
    assert!(compositor.windows().is_empty());
    assert!(!compositor.lock_state().is_locked());
}

#[test]
fn output_events_update_the_model_and_notify() {
    let (compositor, _host) = service();
    let (changes, _subscription) = record(&compositor);

    let added = output(3, "DP-2");
    compositor.handle_event(&Event::OutputAdded(added.clone()));
    assert_eq!(compositor.outputs().len(), 3);
    assert_eq!(compositor.outputs()[2], added);

    let mut changed = added.clone();
    changed.scale = 2.0;
    compositor.handle_event(&Event::OutputChanged(changed.clone()));
    assert_eq!(compositor.outputs().len(), 3);
    assert_eq!(compositor.output(OutputId(3)).unwrap().scale, 2.0);

    compositor.handle_event(&Event::OutputFocused(OutputId(3)));
    assert_eq!(compositor.focused_output(), Some(OutputId(3)));
    assert!(compositor.output(OutputId(3)).unwrap().focused);
    assert!(!compositor.output(OutputId(1)).unwrap().focused);

    compositor.handle_event(&Event::OutputRemoved(OutputId(3)));
    assert_eq!(compositor.outputs().len(), 2);
    assert_eq!(compositor.focused_output(), None);

    assert_eq!(
        *changes.borrow(),
        [
            Change::Event(Event::OutputAdded(added)),
            Change::Event(Event::OutputChanged(changed)),
            Change::Event(Event::OutputFocused(OutputId(3))),
            Change::Event(Event::OutputRemoved(OutputId(3))),
        ]
    );
}

#[test]
fn an_unfocused_update_of_the_focused_output_clears_the_focus() {
    let (compositor, _host) = service();
    compositor.handle_event(&Event::OutputFocused(OutputId(2)));
    assert_eq!(compositor.focused_output(), Some(OutputId(2)));

    // Another output's update leaves the focus alone.
    let mut other = compositor.output(OutputId(1)).unwrap();
    other.focused = false;
    compositor.handle_event(&Event::OutputChanged(other));
    assert_eq!(compositor.focused_output(), Some(OutputId(2)));

    // The focused output reporting `focused == false` agrees with the query.
    let mut unfocused = compositor.output(OutputId(2)).unwrap();
    unfocused.focused = false;
    compositor.handle_event(&Event::OutputChanged(unfocused));
    assert_eq!(compositor.focused_output(), None);
    assert!(compositor.outputs().iter().all(|o| !o.focused));
}

#[test]
fn window_events_update_the_model_and_the_focus_history() {
    let (compositor, _host) = service();
    let (changes, _subscription) = record(&compositor);

    let opened = window(0x30, "org.example.Browser", 2);
    compositor.handle_event(&Event::WindowOpened(opened.clone()));
    assert_eq!(
        compositor
            .windows()
            .iter()
            .map(|w| w.id())
            .collect::<Vec<_>>(),
        [WindowId(0x10), WindowId(0x20), WindowId(0x30)]
    );

    let mut changed = opened.clone();
    changed.title = "Another page".to_string();
    compositor.handle_event(&Event::WindowChanged(changed.clone()));
    assert_eq!(
        compositor.window(WindowId(0x30)).unwrap().title(),
        "Another page"
    );
    assert_eq!(compositor.windows().len(), 3);

    compositor.handle_event(&Event::WindowFocused(Some(WindowId(0x30))));
    assert_eq!(compositor.focused_window(), Some(WindowId(0x30)));
    let index = |id| {
        compositor
            .window(WindowId(id))
            .unwrap()
            .focus_history_index()
    };
    assert_eq!(
        (index(0x30), index(0x20), index(0x10)),
        (Some(0), Some(1), Some(2))
    );

    compositor.handle_event(&Event::WindowClosed(WindowId(0x30)));
    assert_eq!(compositor.focused_window(), None);
    assert_eq!(compositor.windows().len(), 2);
    assert_eq!((index(0x20), index(0x10)), (Some(0), Some(1)));

    compositor.handle_event(&Event::WindowFocused(None));
    assert_eq!(compositor.focused_window(), None);

    assert_eq!(changes.borrow().len(), 5);
    assert_eq!(
        changes.borrow()[0],
        Change::Event(Event::WindowOpened(opened))
    );
    assert_eq!(
        changes.borrow()[4],
        Change::Event(Event::WindowFocused(None))
    );
}

#[test]
fn window_accessors_and_flags() {
    let (compositor, _host) = service();

    let mut info = window(0x40, "org.example.Player", 3);
    info.pid = 321;
    info.geometry = Rect::default();
    info.fullscreen = FullscreenMode::Fullscreen;
    info.urgent = true;
    info.focus_history_index = Some(4);
    compositor.handle_event(&Event::WindowOpened(info.clone()));
    let seen = compositor.window(WindowId(0x40)).unwrap();
    assert_eq!(seen.info, info);
    assert_eq!(seen.id(), WindowId(0x40));
    assert_eq!(seen.app_id(), "org.example.Player");
    assert_eq!(seen.title(), "org.example.Player title");
    assert_eq!(seen.pid(), 321);
    assert_eq!(seen.workspace(), WorkspaceId(3));
    assert_eq!(seen.output(), Some(OutputId(1)));
    assert_eq!(seen.geometry(), Rect::default());
    assert!(seen.fullscreen());
    assert!(!seen.maximized());
    assert!(!seen.minimized());
    assert!(seen.urgent());
    assert!(!seen.background());
    assert_eq!(seen.focus_history_index(), Some(4));

    let mut next = info.clone();
    next.fullscreen = FullscreenMode::Maximized;
    next.minimized = true;
    next.urgent = false;
    next.background = true;
    compositor.handle_event(&Event::WindowChanged(next));
    let seen = compositor.window(WindowId(0x40)).unwrap();
    assert!(!seen.fullscreen());
    assert!(seen.maximized());
    assert!(seen.minimized());
    assert!(!seen.urgent());
    assert!(seen.background());
    // The flags are the contract's, whatever else the window does.
    assert!(
        compositor
            .windows()
            .iter()
            .filter(|w| w.background())
            .count()
            == 1
    );
}

#[test]
fn opening_and_focusing_a_window_follow_the_hosts_stacking_order() {
    let (compositor, host) = service();
    let ids = |compositor: &Compositor| {
        compositor
            .windows()
            .iter()
            .map(|w| w.id())
            .collect::<Vec<_>>()
    };
    assert_eq!(ids(&compositor), [WindowId(0x10), WindowId(0x20)]);

    // A new window opens on top.
    let opened = window(0x30, "org.example.Browser", 2);
    *host.stacking.borrow_mut() = vec![window(0x10, "a", 1), window(0x20, "b", 1), opened.clone()];
    compositor.handle_event(&Event::WindowOpened(opened));
    assert_eq!(
        ids(&compositor),
        [WindowId(0x10), WindowId(0x20), WindowId(0x30)]
    );

    // Focusing raises: the host lists the focused window last.
    *host.stacking.borrow_mut() = vec![
        window(0x20, "b", 1),
        window(0x30, "c", 2),
        window(0x10, "a", 1),
    ];
    compositor.handle_event(&Event::WindowFocused(Some(WindowId(0x10))));
    assert_eq!(
        ids(&compositor),
        [WindowId(0x20), WindowId(0x30), WindowId(0x10)]
    );
    // The model keeps its own infos; only the order comes from the host.
    assert_eq!(
        compositor.window(WindowId(0x30)).unwrap().app_id(),
        "org.example.Browser"
    );

    // A host that lists nothing leaves the order alone.
    host.stacking.borrow_mut().clear();
    compositor.handle_event(&Event::WindowFocused(Some(WindowId(0x20))));
    assert_eq!(
        ids(&compositor),
        [WindowId(0x20), WindowId(0x30), WindowId(0x10)]
    );
}

#[test]
fn a_subscriber_owning_a_subscription_of_the_service_unsubscribes_without_a_panic() {
    let (compositor, _host) = service();

    // Outside a notification: dropping the owner drops the owned subscription.
    let inner = compositor.subscribe(|_| {});
    let owner = compositor.subscribe(move |_| {
        let _keep = &inner;
    });
    drop(owner);
    compositor.handle_event(&Event::ConfigReloaded);

    // Inside a notification: a subscriber drops another that owns one.
    let owned_calls = Rc::new(Cell::new(0));
    let counted = owned_calls.clone();
    let owned = compositor.subscribe(move |_| counted.set(counted.get() + 1));
    let nested: Rc<RefCell<Option<hypertk_core::subscription::Subscription>>> = Rc::default();
    let owner = compositor.subscribe(move |_| {
        let _keep = &owned;
    });
    *nested.borrow_mut() = Some(owner);
    let slot = nested.clone();
    let _dropper = compositor.subscribe(move |_| {
        slot.borrow_mut().take();
    });
    compositor.handle_event(&Event::ConfigReloaded);
    assert!(nested.borrow().is_none());
    // The owned subscriber heard the first change, and went with its owner.
    assert_eq!(owned_calls.get(), 1);
    compositor.handle_event(&Event::ConfigReloaded);
    assert_eq!(owned_calls.get(), 1);
}

#[test]
fn workspace_events_update_the_model_and_notify() {
    let (compositor, _host) = service();
    let (changes, _subscription) = record(&compositor);

    let created = workspace(3, "3", Some(1));
    compositor.handle_event(&Event::WorkspaceCreated(created.clone()));
    assert_eq!(compositor.workspaces().len(), 4);

    let mut changed = created.clone();
    changed.windows = 2;
    compositor.handle_event(&Event::WorkspaceChanged(changed));
    assert_eq!(compositor.workspaces().len(), 4);
    assert_eq!(compositor.workspaces()[3].windows, 2);

    compositor.handle_event(&Event::WorkspaceActivated {
        output: OutputId(1),
        workspace: WorkspaceId(3),
    });
    assert_eq!(
        compositor.active_workspace(OutputId(1)),
        Some(WorkspaceId(3))
    );
    let visible: Vec<_> = compositor
        .workspaces()
        .iter()
        .filter(|w| w.visible)
        .map(|w| w.id)
        .collect();
    assert_eq!(visible, [WorkspaceId(3)]);

    compositor.handle_event(&Event::SpecialWorkspaceActivated {
        output: OutputId(1),
        workspace: Some(WorkspaceId(-98)),
    });
    assert_eq!(
        compositor
            .output(OutputId(1))
            .unwrap()
            .active_special_workspace,
        Some(WorkspaceId(-98))
    );
    assert!(
        compositor
            .workspaces()
            .iter()
            .find(|w| w.id == WorkspaceId(-98))
            .unwrap()
            .visible
    );
    compositor.handle_event(&Event::SpecialWorkspaceActivated {
        output: OutputId(1),
        workspace: None,
    });
    assert_eq!(
        compositor
            .output(OutputId(1))
            .unwrap()
            .active_special_workspace,
        None
    );
    assert!(
        !compositor
            .workspaces()
            .iter()
            .find(|w| w.id == WorkspaceId(-98))
            .unwrap()
            .visible
    );

    compositor.handle_event(&Event::WorkspaceRemoved(WorkspaceId(3)));
    assert_eq!(compositor.workspaces().len(), 3);
    assert_eq!(compositor.active_workspace(OutputId(1)), None);

    assert_eq!(changes.borrow().len(), 6);
}

#[test]
fn layer_events_update_the_model() {
    let (compositor, _host) = service();
    let (changes, _subscription) = record(&compositor);

    compositor.handle_event(&Event::LayerOpened(layer(2, "launcher")));
    assert_eq!(compositor.layers().len(), 2);
    let mut changed = layer(2, "launcher");
    changed.exclusive_zone = 40;
    compositor.handle_event(&Event::LayerChanged(changed));
    assert_eq!(compositor.layers().len(), 2);
    assert_eq!(compositor.layers()[1].exclusive_zone, 40);
    compositor.handle_event(&Event::LayerClosed(LayerId(1)));
    assert_eq!(
        compositor
            .layers()
            .iter()
            .map(|l| l.namespace.as_str())
            .collect::<Vec<_>>(),
        ["launcher"]
    );
    assert_eq!(changes.borrow().len(), 3);
}

#[test]
fn state_events_update_the_model() {
    let (compositor, host) = service();
    let (changes, _subscription) = record(&compositor);

    compositor.handle_event(&Event::Submap(String::new()));
    assert_eq!(compositor.submap(), "");

    let mut keyboard = KeyboardState::default();
    keyboard.repeat_rate = 40;
    compositor.handle_event(&Event::KeyboardChanged(keyboard));
    assert_eq!(compositor.keyboard().unwrap().repeat_rate, 40);

    let mut field = TextInputState::default();
    field.window = Some(WindowId(0x10));
    compositor.handle_event(&Event::TextInputChanged(Some(field.clone())));
    assert_eq!(compositor.text_input(), Some(field));
    compositor.handle_event(&Event::TextInputChanged(None));
    assert_eq!(compositor.text_input(), None);

    // A selection event names the kind; the model asks the host for the rest.
    *host.selection.borrow_mut() = Some(SelectionInfo::new(
        SelectionKind::Primary,
        vec!["text/plain".to_string()],
        SelectionOwner::Client { pid: 9 },
    ));
    compositor.handle_event(&Event::SelectionChanged(SelectionKind::Primary));
    assert_eq!(compositor.selections().len(), 2);
    assert!(host.calls().contains(&"selection Primary".to_string()));
    *host.selection.borrow_mut() = None;
    compositor.handle_event(&Event::SelectionChanged(SelectionKind::Clipboard));
    compositor.handle_event(&Event::SelectionChanged(SelectionKind::Primary));
    assert!(compositor.selections().is_empty());

    compositor.handle_event(&Event::IdleChanged(IdleState::default()));
    assert!(!compositor.idle_state().inhibited);

    compositor.handle_event(&Event::LockChanged(LockState::Unlocked));
    assert!(!compositor.lock_state().is_locked());

    let mut tablet = TabletModeState::default();
    tablet.rotation_lock = true;
    compositor.handle_event(&Event::TabletModeChanged(tablet));
    assert_eq!(compositor.tablet_mode(), tablet);

    assert_eq!(changes.borrow().len(), 10);
}

#[test]
fn events_that_change_nothing_are_forwarded() {
    let (compositor, _host) = service();
    let (changes, _subscription) = record(&compositor);
    let before = (
        compositor.outputs(),
        compositor.windows().len(),
        compositor.submap(),
    );

    let events = vec![
        Event::Overview {
            output: OutputId(1),
            state: OverviewState::Opened,
        },
        Event::Navigation {
            output: OutputId(1),
            outcome: NavigationOutcome::Overview,
        },
        Event::BellSound(BellSound::Default),
        Event::Bell(Some(WindowId(0x10))),
        Event::Custom {
            name: "custom".to_string(),
            args: vec![CustomArg::String("data".to_string())],
        },
        Event::IdleTimeout(IdleTimeoutState::new(IdleTimeoutId(5), true)),
        Event::ConfigReloaded,
        Event::Exit,
        Event::Presented(Presentation::default()),
        Event::WindowTextureUpdated {
            window: WindowId(0x10),
            generation: 3,
        },
        Event::BindTriggered {
            keys: "SUPER, Q".to_string(),
            dispatcher: "killactive".to_string(),
            argument: String::new(),
        },
        Event::GrabEnded(GrabId(7)),
        Event::ImageReleased(ImageId(4)),
        Event::Notification(CompositorNotification::default()),
        Event::Screencast {
            active: true,
            kind: 1,
            owner: "recorder".to_string(),
        },
    ];
    // The contract's enums are non-exhaustive, so an event this version does
    // not know cannot be built from outside the contract crate: the
    // "unknown variants are ignored" arm of `handle_event` has no test.
    for event in &events {
        compositor.handle_event(event);
    }

    let forwarded: Vec<_> = events.into_iter().map(Change::Event).collect();
    assert_eq!(*changes.borrow(), forwarded);
    assert_eq!(
        before,
        (
            compositor.outputs(),
            compositor.windows().len(),
            compositor.submap()
        )
    );
}

#[test]
fn home_is_tracked_per_output() {
    let (compositor, _host) = service();
    let (changes, _subscription) = record(&compositor);
    let home = |output, state| Event::Home {
        output: OutputId(output),
        state,
    };

    assert!(!compositor.is_home(OutputId(1)));
    compositor.handle_event(&home(1, HomeState::Entering));
    assert!(compositor.is_home(OutputId(1)));
    assert!(compositor.output(OutputId(1)).unwrap().home);
    compositor.handle_event(&home(1, HomeState::Entered));
    assert!(compositor.is_home(OutputId(1)));
    // The other output keeps its own state.
    assert!(compositor.is_home(OutputId(2)));
    compositor.handle_event(&home(2, HomeState::Left));
    assert!(!compositor.is_home(OutputId(2)));
    assert!(compositor.is_home(OutputId(1)));
    compositor.handle_event(&home(1, HomeState::Leaving));
    assert!(!compositor.is_home(OutputId(1)));
    compositor.handle_event(&home(1, HomeState::Left));
    assert!(!compositor.is_home(OutputId(1)));

    // An output that is gone changes nothing; the event is still forwarded.
    compositor.handle_event(&home(9, HomeState::Entered));
    assert!(!compositor.is_home(OutputId(9)));
    assert_eq!(changes.borrow().len(), 6);

    // A host that sends the output again carries its home state.
    let mut again = output(1, "DP-1");
    again.home = true;
    compositor.handle_event(&Event::OutputChanged(again));
    assert!(compositor.is_home(OutputId(1)));
}

// ---------------------------------------------------------------------- //
// Subscribers

#[test]
fn subscribers_are_notified_in_order() {
    let (compositor, _host) = service();
    let order = Rc::new(RefCell::new(Vec::new()));
    let subscriptions: Vec<_> = ["a", "b", "c"]
        .into_iter()
        .map(|tag| {
            let order = order.clone();
            compositor.subscribe(move |change| {
                if let Change::Event(Event::Submap(name)) = change {
                    order.borrow_mut().push(format!("{tag}:{name}"));
                }
            })
        })
        .collect();

    compositor.handle_event(&Event::Submap("one".to_string()));
    compositor.handle_event(&Event::Submap("two".to_string()));
    assert_eq!(
        *order.borrow(),
        ["a:one", "b:one", "c:one", "a:two", "b:two", "c:two"]
    );

    drop(subscriptions);
    compositor.handle_event(&Event::Submap("three".to_string()));
    assert_eq!(order.borrow().len(), 6);
}

#[test]
fn dropping_a_subscription_stops_it_and_detach_keeps_it() {
    let (compositor, _host) = service();
    let count = Rc::new(Cell::new(0));
    let counted = count.clone();
    let subscription = compositor.subscribe(move |_| counted.set(counted.get() + 1));
    compositor.handle_event(&Event::ConfigReloaded);
    drop(subscription);
    compositor.handle_event(&Event::ConfigReloaded);
    assert_eq!(count.get(), 1);

    let counted = count.clone();
    compositor
        .subscribe(move |_| counted.set(counted.get() + 1))
        .detach();
    compositor.handle_event(&Event::ConfigReloaded);
    assert_eq!(count.get(), 2);
}

#[test]
fn a_subscriber_may_query_and_unsubscribe_while_notified() {
    let (compositor, _host) = service();

    // Queries answer with the event already applied.
    let seen = Rc::new(RefCell::new(Vec::new()));
    let (sink, service) = (seen.clone(), compositor.clone());
    let _queries = compositor.subscribe(move |_| {
        sink.borrow_mut()
            .push((service.windows().len(), service.focused_window()));
    });

    // A subscriber that drops its own subscription on the first change.
    let own: Rc<RefCell<Option<hypertk_core::subscription::Subscription>>> = Rc::default();
    let calls = Rc::new(Cell::new(0));
    let (slot, counted) = (own.clone(), calls.clone());
    *own.borrow_mut() = Some(compositor.subscribe(move |_| {
        counted.set(counted.get() + 1);
        slot.borrow_mut().take();
    }));

    // One that drops a later subscriber before its turn: that one is skipped.
    let victim_calls = Rc::new(Cell::new(0));
    let victim: Rc<RefCell<Option<hypertk_core::subscription::Subscription>>> = Rc::default();
    let slot = victim.clone();
    let _killer = compositor.subscribe(move |_| {
        slot.borrow_mut().take();
    });
    let counted = victim_calls.clone();
    *victim.borrow_mut() = Some(compositor.subscribe(move |_| counted.set(counted.get() + 1)));

    // One that subscribes during a notification: it hears the next change.
    let late = Rc::new(Cell::new(0));
    let late_subscription: Rc<RefCell<Option<hypertk_core::subscription::Subscription>>> =
        Rc::default();
    let (service, counted, slot) = (compositor.clone(), late.clone(), late_subscription.clone());
    let _adder = compositor.subscribe(move |_| {
        if slot.borrow().is_none() {
            let counted = counted.clone();
            *slot.borrow_mut() = Some(service.subscribe(move |_| counted.set(counted.get() + 1)));
        }
    });

    compositor.handle_event(&Event::WindowOpened(window(0x50, "org.example.Notes", 1)));
    compositor.handle_event(&Event::WindowFocused(Some(WindowId(0x50))));

    assert_eq!(
        *seen.borrow(),
        [(3, Some(WindowId(0x20))), (3, Some(WindowId(0x50)))]
    );
    assert_eq!(calls.get(), 1);
    assert_eq!(victim_calls.get(), 0);
    assert_eq!(late.get(), 1);
}

#[test]
fn an_event_fed_back_by_a_subscriber_is_delivered_after_the_current_one() {
    let (compositor, _host) = service();
    let order = Rc::new(RefCell::new(Vec::new()));

    let (sink, service) = (order.clone(), compositor.clone());
    let _first = compositor.subscribe(move |change| {
        if let Change::Event(Event::Submap(name)) = change {
            sink.borrow_mut().push(format!("first:{name}"));
            if name == "outer" {
                service.handle_event(&Event::Submap("inner".to_string()));
            }
        }
    });
    let sink = order.clone();
    let _second = compositor.subscribe(move |change| {
        if let Change::Event(Event::Submap(name)) = change {
            sink.borrow_mut().push(format!("second:{name}"));
        }
    });

    compositor.handle_event(&Event::Submap("outer".to_string()));
    assert_eq!(
        *order.borrow(),
        ["first:outer", "second:outer", "first:inner", "second:inner"]
    );
}

#[test]
fn a_panicking_subscriber_does_not_stop_later_deliveries() {
    let (compositor, _host) = service();
    let armed = Rc::new(Cell::new(true));
    let flag = armed.clone();
    let _subscription = compositor.subscribe(move |_| {
        if flag.replace(false) {
            panic!("a subscriber failed");
        }
    });
    let (changes, _recorder) = record(&compositor);

    let result = catch_unwind(AssertUnwindSafe(|| {
        compositor.handle_event(&Event::ConfigReloaded)
    }));
    assert!(result.is_err());
    compositor.handle_event(&Event::Exit);
    assert_eq!(*changes.borrow(), [Change::Event(Event::Exit)]);
}

// ---------------------------------------------------------------------- //
// The wrappers

#[test]
fn every_wrapper_reaches_the_host() {
    let (compositor, host) = service();
    let (read, _write) = std::os::unix::net::UnixStream::pair().unwrap();
    let fd: OwnedFd = read.into();
    let output = OutputId(1);

    assert_eq!(compositor.info().version, "test");
    assert!(compositor.dispatch("workspace", "e+1").is_ok());
    let handler: DispatcherFn = Rc::new(|argument| {
        assert_eq!(argument, "go");
        Ok(DispatchOutcome::new())
    });
    assert!(compositor.register_dispatcher("shell_go", handler).is_ok());
    assert!(compositor.dispatch("shell_go", "go").is_ok());
    assert!(compositor.unregister_dispatcher("shell_go").is_ok());
    assert_eq!(compositor.exec("true"), Ok(4242));

    let edges = Edges {
        top: 32,
        ..Default::default()
    };
    assert!(compositor.set_reserved_area(output, edges).is_ok());
    assert!(
        compositor
            .set_gamma(output, Some(GammaRamp::default()))
            .is_ok()
    );
    assert!(compositor.set_ctm(output, Some(Ctm::IDENTITY)).is_ok());
    assert!(compositor.set_output_power(output, false).is_ok());
    assert!(
        compositor
            .set_output_style(output, Some(OutputStyle::new(1.0, 12.0, true)))
            .is_ok()
    );
    assert!(compositor.set_shell_overlay(output, true).is_ok());

    assert!(compositor.set_keyboard_focus(Some(ElementId(3))).is_ok());
    assert!(compositor.text_input_commit("hello").is_ok());
    assert!(
        compositor
            .text_input_preedit(Some(Preedit::new("he")))
            .is_ok()
    );
    assert!(compositor.text_input_delete_surrounding(1, 2).is_ok());

    assert!(
        compositor
            .read_selection(SelectionKind::Clipboard, "text/plain", fd)
            .is_ok()
    );
    assert!(
        compositor
            .set_selection(SelectionKind::Primary, None)
            .is_ok()
    );

    assert_eq!(
        compositor.add_idle_timeout(IdleTimeoutOptions::new(Duration::from_secs(300))),
        Ok(IdleTimeoutId(5))
    );
    assert!(compositor.remove_idle_timeout(IdleTimeoutId(5)).is_ok());
    assert_eq!(compositor.inhibit_idle("video"), Ok(InhibitorId(6)));
    assert!(compositor.uninhibit_idle(InhibitorId(6)).is_ok());
    assert!(compositor.notify_activity().is_ok());
    assert!(compositor.lock().is_ok());
    assert!(compositor.unlock().is_ok());
    assert!(compositor.set_rotation_lock(true).is_ok());

    // The remaining calls of the host.
    assert!(compositor.schedule_frame(output).is_ok());
    assert!(
        compositor
            .commit_scene(SceneCommit::new(output, Vec::new()))
            .is_ok()
    );
    assert!(
        compositor
            .watch_window_texture(WindowId(0x10), true)
            .is_ok()
    );
    assert!(
        compositor
            .set_window_transform(WindowId(0x10), Some(WindowTransform::identity()))
            .is_ok()
    );
    assert!(compositor.finish_effect(EffectId(2)).is_ok());
    assert!(compositor.set_cursor_shape(CursorShape::Pointer).is_ok());
    assert_eq!(
        compositor.grab_input(ElementId(3), GrabKind::Popup),
        Ok(GrabId(7))
    );
    assert!(compositor.release_grab(GrabId(7)).is_ok());
    assert_eq!(compositor.cursor_position().x, 12.0);
    assert!(compositor.warp_cursor(Point::default()).is_ok());
    let callback: FdCallback = Rc::new(|_| {});
    let file = std::fs::File::open(".").unwrap();
    assert_eq!(
        compositor.watch_fd(file.as_fd(), FdInterest::READABLE, callback),
        Ok(FdWatchId(8))
    );
    assert!(
        compositor
            .update_fd_watch(FdWatchId(8), FdInterest::WRITABLE)
            .is_ok()
    );
    assert!(compositor.unwatch_fd(FdWatchId(8)).is_ok());
    assert_eq!(
        compositor.add_timer(Duration::from_millis(5), Rc::new(|| {})),
        Ok(TimerId(9))
    );
    assert!(compositor.remove_timer(TimerId(9)).is_ok());

    let calls = host.calls();
    for expected in [
        "info",
        "dispatch workspace e+1",
        "register_dispatcher shell_go",
        "dispatch shell_go go",
        "unregister_dispatcher shell_go",
        "exec true",
        "set_reserved_area 1 top=32",
        "set_gamma 1 true",
        "set_ctm 1 true",
        "set_output_power 1 false",
        "set_output_style 1 true",
        "set_shell_overlay 1 true",
        "set_keyboard_focus Some(3)",
        "text_input_commit hello",
        "text_input_preedit Some(\"he\")",
        "text_input_delete_surrounding 1 2",
        "read_selection Clipboard text/plain",
        "set_selection Primary false",
        "add_idle_timeout 300s",
        "remove_idle_timeout 5",
        "inhibit_idle video",
        "uninhibit_idle 6",
        "notify_activity",
        "lock",
        "unlock",
        "set_rotation_lock true",
        "schedule_frame 1",
        "commit_scene 1",
        "watch_window_texture 16 true",
        "set_window_transform 16 true",
        "finish_effect 2",
        "set_cursor_shape Pointer",
        "grab_input 3 Popup",
        "release_grab 7",
        "cursor_position",
        "warp_cursor 0 0",
        "watch_fd 1",
        "update_fd_watch 8 2",
        "unwatch_fd 8",
        "add_timer 5",
        "remove_timer 9",
    ] {
        assert!(
            calls.contains(&expected.to_string()),
            "the host got no {expected:?}: {calls:?}"
        );
    }
    assert!(logged(log::Level::Info).is_empty());
}

#[test]
fn the_dispatcher_handler_reaches_the_host_unchanged_and_its_panic_propagates() {
    let (compositor, host) = service();
    let handler: DispatcherFn = Rc::new(|_| panic!("the handler failed"));
    compositor
        .register_dispatcher("shell_boom", handler.clone())
        .unwrap();
    let stored = host.dispatchers.borrow()[0].1.clone();
    assert!(Rc::ptr_eq(&handler, &stored));

    // The service does not catch it: isolating it is the host's job.
    let result = catch_unwind(AssertUnwindSafe(|| compositor.dispatch("shell_boom", "")));
    assert!(result.is_err());
}

#[test]
fn a_dispatch_error_goes_back_to_the_caller_and_is_logged_at_debug() {
    let (compositor, host) = service();
    host.unsupported.set(true);
    let error = compositor.dispatch("workspace", "1").unwrap_err();
    assert!(error.contains("not supported"));
    assert!(
        logged(log::Level::Debug)
            .iter()
            .any(|line| line.contains("workspace"))
    );
    // Dispatch errors are the host's strings, not a NotSupported answer.
    assert_eq!(compositor.not_supported_count("dispatch"), 0);
}

#[test]
fn not_supported_is_returned_logged_once_per_method_and_counted() {
    let (compositor, host) = service();
    host.unsupported.set(true);

    assert_eq!(
        compositor.set_gamma(OutputId(1), None),
        Err(HostError::NotSupported("set_gamma"))
    );
    assert_eq!(
        compositor.set_gamma(OutputId(1), None),
        Err(HostError::NotSupported("set_gamma"))
    );
    assert_eq!(
        compositor.exec("true"),
        Err(HostError::NotSupported("exec"))
    );
    assert!(compositor.lock().is_err());
    assert!(
        compositor
            .add_timer(Duration::ZERO, Rc::new(|| {}))
            .is_err()
    );

    // Every answer is counted, the first one of a method is logged.
    assert_eq!(compositor.not_supported_count("set_gamma"), 2);
    assert_eq!(compositor.not_supported_count("exec"), 1);
    assert_eq!(compositor.not_supported_count("lock"), 1);
    assert_eq!(compositor.not_supported_count("add_timer"), 1);
    assert_eq!(compositor.not_supported_count("set_ctm"), 0);

    let info = logged(log::Level::Info);
    let about = |method: &str| info.iter().filter(|line| line.contains(method)).count();
    assert_eq!(about("set_gamma"), 1);
    assert_eq!(about("exec"), 1);
    assert_eq!(about("lock"), 1);
    assert_eq!(about("add_timer"), 1);
    assert_eq!(info.len(), 4);

    // The counter belongs to the service: another one logs again.
    let (other, other_host) = service();
    other_host.unsupported.set(true);
    let _ = other.set_gamma(OutputId(1), None);
    assert_eq!(other.not_supported_count("set_gamma"), 1);
    assert_eq!(logged(log::Level::Info).len(), 5);

    // Other errors are not NotSupported answers.
    let (compositor, _host) = service();
    assert_eq!(compositor.not_supported_count("exec"), 0);
}

#[test]
fn every_wrapper_counts_not_supported_under_its_own_name() {
    let (compositor, host) = service();
    host.unsupported.set(true);
    let output = OutputId(1);
    let window = WindowId(0x10);

    type Call = Box<dyn Fn(&Compositor) -> Result<(), HostError>>;
    let calls: Vec<(&str, Call)> = vec![
        (
            "register_dispatcher",
            Box::new(|c| {
                c.register_dispatcher("shell_go", Rc::new(|_| Ok(DispatchOutcome::new())))
            }),
        ),
        (
            "unregister_dispatcher",
            Box::new(|c| c.unregister_dispatcher("shell_go")),
        ),
        ("exec", Box::new(|c| c.exec("true").map(drop))),
        (
            "set_reserved_area",
            Box::new(move |c| c.set_reserved_area(output, Edges::default())),
        ),
        ("set_gamma", Box::new(move |c| c.set_gamma(output, None))),
        ("set_ctm", Box::new(move |c| c.set_ctm(output, None))),
        (
            "set_output_power",
            Box::new(move |c| c.set_output_power(output, true)),
        ),
        (
            "set_output_style",
            Box::new(move |c| c.set_output_style(output, None)),
        ),
        (
            "set_shell_overlay",
            Box::new(move |c| c.set_shell_overlay(output, true)),
        ),
        (
            "set_keyboard_focus",
            Box::new(|c| c.set_keyboard_focus(None)),
        ),
        (
            "text_input_commit",
            Box::new(|c| c.text_input_commit("text")),
        ),
        (
            "text_input_preedit",
            Box::new(|c| c.text_input_preedit(None)),
        ),
        (
            "text_input_delete_surrounding",
            Box::new(|c| c.text_input_delete_surrounding(1, 1)),
        ),
        (
            "read_selection",
            Box::new(|c| {
                let (read, _write) = std::os::unix::net::UnixStream::pair().unwrap();
                c.read_selection(SelectionKind::Clipboard, "text/plain", read.into())
            }),
        ),
        (
            "set_selection",
            Box::new(|c| c.set_selection(SelectionKind::Clipboard, None)),
        ),
        (
            "add_idle_timeout",
            Box::new(|c| {
                c.add_idle_timeout(IdleTimeoutOptions::new(Duration::from_secs(1)))
                    .map(drop)
            }),
        ),
        (
            "remove_idle_timeout",
            Box::new(|c| c.remove_idle_timeout(IdleTimeoutId(5))),
        ),
        (
            "inhibit_idle",
            Box::new(|c| c.inhibit_idle("why").map(drop)),
        ),
        (
            "uninhibit_idle",
            Box::new(|c| c.uninhibit_idle(InhibitorId(6))),
        ),
        ("notify_activity", Box::new(|c| c.notify_activity())),
        ("lock", Box::new(|c| c.lock())),
        ("unlock", Box::new(|c| c.unlock())),
        ("set_rotation_lock", Box::new(|c| c.set_rotation_lock(true))),
        (
            "schedule_frame",
            Box::new(move |c| c.schedule_frame(output)),
        ),
        (
            "commit_scene",
            Box::new(move |c| c.commit_scene(SceneCommit::new(output, Vec::new()))),
        ),
        (
            "watch_window_texture",
            Box::new(move |c| c.watch_window_texture(window, true)),
        ),
        (
            "set_window_transform",
            Box::new(move |c| c.set_window_transform(window, None)),
        ),
        ("finish_effect", Box::new(|c| c.finish_effect(EffectId(2)))),
        (
            "set_cursor_shape",
            Box::new(|c| c.set_cursor_shape(CursorShape::Pointer)),
        ),
        (
            "grab_input",
            Box::new(|c| c.grab_input(ElementId(3), GrabKind::Popup).map(drop)),
        ),
        ("release_grab", Box::new(|c| c.release_grab(GrabId(7)))),
        ("warp_cursor", Box::new(|c| c.warp_cursor(Point::default()))),
        (
            "watch_fd",
            Box::new(|c| {
                let file = std::fs::File::open(".").unwrap();
                c.watch_fd(file.as_fd(), FdInterest::READABLE, Rc::new(|_| {}))
                    .map(drop)
            }),
        ),
        (
            "update_fd_watch",
            Box::new(|c| c.update_fd_watch(FdWatchId(8), FdInterest::WRITABLE)),
        ),
        ("unwatch_fd", Box::new(|c| c.unwatch_fd(FdWatchId(8)))),
        (
            "add_timer",
            Box::new(|c| c.add_timer(Duration::ZERO, Rc::new(|| {})).map(drop)),
        ),
        ("remove_timer", Box::new(|c| c.remove_timer(TimerId(9)))),
    ];

    for (name, call) in &calls {
        assert_eq!(
            call(&compositor),
            Err(HostError::NotSupported(name)),
            "{name} returns the host's answer"
        );
        assert_eq!(
            compositor.not_supported_count(name),
            1,
            "{name} is counted under its own name"
        );
    }
    // Each method was logged once, and nothing else was counted.
    assert_eq!(logged(log::Level::Info).len(), calls.len());
    assert_eq!(compositor.not_supported_count("vulkan_device"), 0);
}

#[test]
fn an_empty_answer_of_the_renderer_calls_counts_like_not_supported() {
    let (compositor, _host) = service();
    // The recording host keeps the trait's default bodies: no device, no texture.
    assert!(compositor.vulkan_device().is_none());
    assert!(compositor.vulkan_device().is_none());
    assert!(compositor.window_texture(WindowId(0x10)).is_none());
    assert_eq!(compositor.not_supported_count("vulkan_device"), 2);
    assert_eq!(compositor.not_supported_count("window_texture"), 1);
    let info = logged(log::Level::Info);
    assert_eq!(
        info.iter()
            .filter(|line| line.contains("vulkan_device"))
            .count(),
        1
    );
    assert_eq!(
        info.iter()
            .filter(|line| line.contains("window_texture"))
            .count(),
        1
    );
}

// ---------------------------------------------------------------------- //
// Detached

#[test]
fn a_detached_service_answers_empty_and_fails_its_calls() {
    init_logger();
    let compositor = Compositor::detached();

    assert!(compositor.host().is_none());
    assert_eq!(compositor.snapshot(), Snapshot::default());
    assert!(compositor.outputs().is_empty());
    assert!(compositor.output(OutputId(1)).is_none());
    assert!(compositor.focused_output().is_none());
    assert!(!compositor.is_home(OutputId(1)));
    assert!(compositor.workspaces().is_empty());
    assert!(compositor.active_workspace(OutputId(1)).is_none());
    assert!(compositor.windows().is_empty());
    assert!(compositor.window(WindowId(1)).is_none());
    assert!(compositor.focused_window().is_none());
    assert!(compositor.layers().is_empty());
    assert!(!compositor.lock_state().is_locked());
    assert_eq!(compositor.idle_state(), IdleState::default());
    assert_eq!(compositor.tablet_mode(), TabletModeState::default());
    assert!(compositor.keyboard().is_none());
    assert!(compositor.text_input().is_none());
    assert!(compositor.selections().is_empty());
    assert_eq!(compositor.submap(), "");
    assert_eq!(compositor.info(), HostInfo::default());
    assert!(compositor.vulkan_device().is_none());
    assert_eq!(compositor.cursor_position(), Point::default());

    assert!(compositor.dispatch("workspace", "1").is_err());
    assert!(matches!(compositor.exec("true"), Err(HostError::Failed(_))));
    assert!(matches!(compositor.lock(), Err(HostError::Failed(_))));
    assert!(matches!(
        compositor.set_gamma(OutputId(1), None),
        Err(HostError::Failed(_))
    ));
    assert!(matches!(
        compositor.register_dispatcher("x", Rc::new(|_| Ok(DispatchOutcome::new()))),
        Err(HostError::Failed(_))
    ));
    assert!(matches!(
        compositor.add_idle_timeout(IdleTimeoutOptions::new(Duration::ZERO)),
        Err(HostError::Failed(_))
    ));
    // Nothing is unsupported, there is just no host: nothing counted or logged.
    assert_eq!(compositor.not_supported_count("exec"), 0);
    assert!(logged(log::Level::Info).is_empty());

    // The model still takes events.
    let (changes, _subscription) = record(&compositor);
    compositor.handle_event(&Event::OutputAdded(output(1, "DP-1")));
    assert_eq!(compositor.outputs().len(), 1);
    assert_eq!(changes.borrow().len(), 1);
}
