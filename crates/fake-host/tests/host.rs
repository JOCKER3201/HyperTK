//! HyperTK, no upstream counterpart: the fake host's own tests
//! (docs/EMBEDDED.md, section 4). `harness = false`: the driver is selected
//! in `main` before any thread exists (lavapipe unless
//! `HYPERTK_TEST_REAL_GPU=1`); cases that need a device skip when lavapipe
//! is missing.

#![allow(
    clippy::field_reassign_with_default,
    reason = "each case configures its shell spec field by field, next to the assertions that use it"
)]

use std::cell::{Cell, RefCell};
use std::io::{Read as _, Write as _};
use std::os::fd::AsFd;
use std::os::unix::net::UnixStream;
use std::path::Path;
use std::rc::Rc;
use std::time::{Duration, Instant};

use ash::vk;
use hypertk_fake_host::hyperwm_embed::clipboard::{SelectionKind, SelectionOwner, SelectionSource};
use hypertk_fake_host::hyperwm_embed::color::{Ctm, GammaRamp};
use hypertk_fake_host::hyperwm_embed::event_loop::{FdInterest, FdReadiness};
use hypertk_fake_host::hyperwm_embed::geometry::{Edges, Point, Rect};
use hypertk_fake_host::hyperwm_embed::idle::{IdleTimeoutOptions, IdleTimeoutState};
use hypertk_fake_host::hyperwm_embed::input::{CursorShape, GrabKind, KeyState};
use hypertk_fake_host::hyperwm_embed::lock::{LockOwner, LockState};
use hypertk_fake_host::hyperwm_embed::overview::{OutputStyle, ShellTheme};
use hypertk_fake_host::hyperwm_embed::render::{
    FrameContext, ImageSync, RenderOutcome, ShellImage,
};
use hypertk_fake_host::hyperwm_embed::scene::{Element, ElementRole, SceneCommit, SceneLayer};
use hypertk_fake_host::hyperwm_embed::text_input::{Preedit, TextInputState};
use hypertk_fake_host::hyperwm_embed::{
    DispatchOutcome, ElementId, Event, Host, HostError, ImageId, InputDisposition, InputEvent,
    OutputId, Registration, RestartPolicy, Shell, ShellFactory, Snapshot, WindowId,
};
use hypertk_fake_host::hyperwm_vulkan::testing::run_cases;
use hypertk_fake_host::{
    ClientSelection, FakeHost, FakeHostOptions, FrameError, OutputSpec, monotonic_now, testing,
    window_info,
};

type RegisteredFn = Rc<dyn Fn(&Rc<dyn Host>, &Snapshot)>;
type EventFn = Rc<dyn Fn(&Rc<dyn Host>, &Event)>;
type InputFn = Rc<dyn Fn(&InputEvent) -> InputDisposition>;
type RenderFn = Rc<dyn Fn(&Rc<dyn Host>, &FrameContext) -> RenderOutcome>;

/// What the test shells saw, shared across restarts.
#[derive(Default)]
struct Log {
    snapshots: Vec<Snapshot>,
    events: Vec<Event>,
    inputs: usize,
    renders: usize,
    marks: Vec<String>,
    host: Option<Rc<dyn Host>>,
}

/// A configurable shell; every object the factory makes shares the log.
#[derive(Clone, Default)]
struct Spec {
    log: Rc<RefCell<Log>>,
    scene: bool,
    policy: Option<RestartPolicy>,
    on_registered: Option<RegisteredFn>,
    on_event: Option<EventFn>,
    on_input: Option<InputFn>,
    on_render: Option<RenderFn>,
}

struct TestShell {
    spec: Spec,
    host: Option<Rc<dyn Host>>,
}

impl Shell for TestShell {
    fn registration(&self) -> Registration {
        let mut r = Registration::new("test-shell");
        r.features.scene = self.spec.scene;
        r.features.lock_screen = true;
        r.restart_policy = self.spec.policy;
        r
    }

    fn registered(&mut self, host: Rc<dyn Host>, snapshot: Snapshot) {
        {
            let mut log = self.spec.log.borrow_mut();
            log.snapshots.push(snapshot.clone());
            log.host = Some(host.clone());
        }
        self.host = Some(host.clone());
        if let Some(f) = &self.spec.on_registered {
            f(&host, &snapshot);
        }
    }

    fn event(&mut self, event: &Event) {
        self.spec.log.borrow_mut().events.push(event.clone());
        if let (Some(f), Some(host)) = (&self.spec.on_event, &self.host) {
            f(host, event);
        }
    }

    fn input(&mut self, event: &InputEvent) -> InputDisposition {
        self.spec.log.borrow_mut().inputs += 1;
        match &self.spec.on_input {
            Some(f) => f(event),
            None => InputDisposition::Pass,
        }
    }

    fn render(&mut self, frame: &FrameContext) -> RenderOutcome {
        self.spec.log.borrow_mut().renders += 1;
        match (&self.spec.on_render, &self.host) {
            (Some(f), Some(host)) => f(host, frame),
            _ => RenderOutcome::default(),
        }
    }
}

fn factory(spec: &Spec) -> ShellFactory {
    let spec = spec.clone();
    Rc::new(move || {
        Box::new(TestShell {
            spec: spec.clone(),
            host: None,
        }) as Box<dyn Shell>
    })
}

fn options(outputs: Vec<OutputSpec>, degraded: bool) -> FakeHostOptions {
    let mut options = FakeHostOptions::with_outputs(outputs);
    options.degraded = degraded;
    options
}

fn custom(name: &str) -> Event {
    Event::Custom {
        name: name.into(),
        args: Vec::new(),
    }
}

fn key(keycode: u32) -> InputEvent {
    InputEvent::Key {
        time_ms: 1,
        keycode,
        state: KeyState::Pressed,
        device: None,
    }
}

fn element(id: u64, layer: SceneLayer, rect: Rect, image: Option<u64>) -> Element {
    let mut e = Element::new(ElementId(id), layer, rect);
    e.image = image.map(ImageId);
    e
}

fn rect(x: f64, y: f64, width: f64, height: f64) -> Rect {
    Rect {
        x,
        y,
        width,
        height,
    }
}

// --------------------------------------------------------------------- //
// Cases

fn registration_and_snapshot() {
    let mut opts = options(
        vec![
            OutputSpec::new("HEADLESS-1", 640, 480),
            OutputSpec::new("HEADLESS-2", 800, 600).with_scale(2.0),
        ],
        true,
    );
    opts.hidden_outputs = vec![OutputSpec::new("KIOSK-1", 320, 240)];
    let fake = FakeHost::new(opts);
    let spec = Spec::default();
    fake.start_shell(factory(&spec));

    assert!(fake.shell_active());
    assert_eq!(
        fake.registration().map(|r| r.name),
        Some("test-shell".into())
    );
    let log = spec.log.borrow();
    assert_eq!(log.snapshots.len(), 1);
    let snap = &log.snapshots[0];
    assert_eq!(snap.restarts, 0);
    assert_eq!(
        snap.host.contract,
        hypertk_fake_host::hyperwm_embed::CONTRACT_VERSION
    );
    let ids: Vec<i64> = snap.outputs.iter().map(|o| o.id.0).collect();
    assert_eq!(ids, vec![1, 2]);
    assert_eq!(snap.outputs[1].logical_size.width, 400.0);
    assert_eq!(snap.outputs[1].position.x, 640.0);
    assert_eq!(snap.workspaces.len(), 2);
    assert_eq!(snap.focus.output, Some(OutputId(1)));
    assert_eq!(snap.lock, LockState::Unlocked);
    let host = log.host.clone().unwrap();
    drop(log);
    assert_eq!(host.outputs().len(), 2);
    assert!(fake.calls().iter().any(|c| c.method == "outputs"));
}

fn event_ordering_and_queueing() {
    let fake = FakeHost::new(options(vec![OutputSpec::new("HEADLESS-1", 64, 64)], true));
    let mut spec = Spec::default();
    let pusher = fake.clone();
    let log = spec.log.clone();
    spec.on_event = Some(Rc::new(move |host, event| {
        let Event::Custom { name, .. } = event else {
            return;
        };
        log.borrow_mut().marks.push(format!("begin {name}"));
        if name == "first" {
            // Raised during the call: delivered after it, in order.
            pusher.push_event(custom("second"));
            host.set_rotation_lock(true).unwrap();
            pusher.push_event(custom("third"));
        }
        log.borrow_mut().marks.push(format!("end {name}"));
    }));
    fake.start_shell(factory(&spec));
    fake.push_event(custom("first"));

    let log = spec.log.borrow();
    assert_eq!(
        log.marks,
        [
            "begin first",
            "end first",
            "begin second",
            "end second",
            "begin third",
            "end third"
        ]
    );
    let order: Vec<String> = log
        .events
        .iter()
        .map(|e| match e {
            Event::Custom { name, .. } => name.clone(),
            Event::TabletModeChanged(_) => "tablet".into(),
            other => format!("{other:?}"),
        })
        .collect();
    assert_eq!(order, ["first", "second", "tablet", "third"]);
    drop(log);
    fake.stop_shell();
}

fn nested_call_refused() {
    let fake = FakeHost::new(options(vec![OutputSpec::new("HEADLESS-1", 64, 64)], true));
    let mut spec = Spec::default();
    let inner = fake.clone();
    let answers = Rc::new(RefCell::new(Vec::new()));
    let seen = answers.clone();
    spec.on_event = Some(Rc::new(move |_, event| {
        if matches!(event, Event::Custom { .. }) {
            seen.borrow_mut().push(inner.offer_input(key(30)));
            assert_eq!(inner.run_loop(Duration::ZERO), 0);
            assert!(inner.run_dispatcher("workspace", "1").is_err());
        }
    }));
    spec.on_input = Some(Rc::new(|_| InputDisposition::Consume));
    fake.start_shell(factory(&spec));
    fake.push_event(custom("nest"));

    assert_eq!(*answers.borrow(), vec![InputDisposition::Pass]);
    assert_eq!(fake.refused_calls(), 3);
    assert_eq!(spec.log.borrow().inputs, 0);
    assert!(fake.dispatched().is_empty());
    // Outside a call the same input reaches the shell.
    assert_eq!(fake.offer_input(key(30)), InputDisposition::Consume);
    fake.stop_shell();
}

fn input_disposition() {
    let fake = FakeHost::new(options(vec![OutputSpec::new("HEADLESS-1", 64, 64)], true));
    let mut spec = Spec::default();
    spec.on_input = Some(Rc::new(|event| match event {
        InputEvent::Key { .. } => InputDisposition::Consume,
        _ => InputDisposition::Pass,
    }));
    // Without a shell everything passes.
    assert_eq!(fake.offer_input(key(1)), InputDisposition::Pass);
    fake.start_shell(factory(&spec));
    let motion = InputEvent::PointerMotion {
        time_ms: 2,
        position: hypertk_fake_host::hyperwm_embed::geometry::Point { x: 10.0, y: 20.0 },
        delta: Default::default(),
        unaccelerated: Default::default(),
        device: None,
    };
    assert_eq!(fake.offer_input(key(2)), InputDisposition::Consume);
    assert_eq!(fake.offer_input(motion.clone()), InputDisposition::Pass);
    let offered = fake.offered();
    assert_eq!(offered.len(), 3);
    assert_eq!(offered[2], (motion, InputDisposition::Pass));
    assert_eq!(fake.model().cursor.x, 10.0);
    assert_eq!(spec.log.borrow().inputs, 2);
    fake.stop_shell();
}

fn degraded_answers() {
    let fake = FakeHost::new(options(vec![OutputSpec::new("HEADLESS-1", 64, 64)], true));
    let mut spec = Spec::default();
    spec.scene = true;
    fake.start_shell(factory(&spec));
    let host = spec.log.borrow().host.clone().unwrap();
    fake.add_window(hypertk_fake_host::window_info(0x10, "app", "Title", 1));

    assert!(host.vulkan_device().is_none());
    assert!(
        host.window_texture(hypertk_fake_host::hyperwm_embed::WindowId(0x10))
            .is_none()
    );
    let ns = |name| Err(HostError::NotSupported(name));
    assert_eq!(host.schedule_frame(OutputId(1)), ns("schedule_frame"));
    assert_eq!(
        host.watch_window_texture(hypertk_fake_host::hyperwm_embed::WindowId(0x10), true),
        ns("watch_window_texture")
    );
    assert_eq!(
        host.set_window_transform(hypertk_fake_host::hyperwm_embed::WindowId(0x10), None),
        ns("set_window_transform")
    );
    assert_eq!(host.finish_effect(Default::default()), ns("finish_effect"));
    let (a, _b) = UnixStream::pair().unwrap();
    assert_eq!(
        host.watch_fd(a.as_fd(), FdInterest::READABLE, Rc::new(|_| {}))
            .map(|_| ()),
        ns("watch_fd")
    );
    assert_eq!(
        host.update_fd_watch(Default::default(), FdInterest::NONE),
        ns("update_fd_watch")
    );
    assert_eq!(host.unwatch_fd(Default::default()), ns("unwatch_fd"));
    assert_eq!(
        host.add_timer(Duration::ZERO, Rc::new(|| {})).map(|_| ()),
        ns("add_timer")
    );
    assert_eq!(host.remove_timer(Default::default()), ns("remove_timer"));
    // What HyperWM answers today works.
    let commit = SceneCommit::new(
        OutputId(1),
        vec![element(
            1,
            SceneLayer::Panel,
            rect(0.0, 0.0, 64.0, 8.0),
            None,
        )],
    );
    assert_eq!(host.commit_scene(commit), Ok(()));
    assert_eq!(fake.scene(OutputId(1)).len(), 1);
    assert_eq!(host.set_keyboard_focus(Some(ElementId(1))), Ok(()));
    assert_eq!(fake.keyboard_focus(), Some(ElementId(1)));
    assert_eq!(
        host.set_keyboard_focus(Some(ElementId(9))),
        Err(HostError::NoSuchElement(ElementId(9)))
    );
    assert_eq!(host.dispatch("workspace", "2"), Ok(DispatchOutcome::new()));
    assert!(host.dispatch("nosuch", "").is_err());
    // No frames, no render calls.
    assert_eq!(fake.frame(OutputId(1)), Err(FrameError::Degraded));
    assert_eq!(spec.log.borrow().renders, 0);

    // The loop driver's wakes run as shell calls; dropping a guard cancels.
    let ran = Rc::new(Cell::new(0));
    let r = ran.clone();
    let _timer = fake.at(Instant::now(), Box::new(move || r.set(r.get() + 1)));
    let r = ran.clone();
    let cancelled = fake.at(Instant::now(), Box::new(move || r.set(r.get() + 100)));
    drop(cancelled);
    assert_eq!(fake.run_loop(Duration::ZERO), 1);
    assert_eq!(ran.get(), 1);
    let (mut c, d) = UnixStream::pair().unwrap();
    let r = ran.clone();
    let _readable = fake.when_readable(d.as_fd(), Box::new(move || r.set(r.get() + 10)));
    assert_eq!(fake.run_loop(Duration::ZERO), 0);
    c.write_all(b"x").unwrap();
    assert_eq!(fake.run_loop(Duration::from_secs(5)), 1);
    assert_eq!(ran.get(), 11);
    assert_eq!(fake.armed(), (0, 0, 0));
    fake.stop_shell();
}

fn watch_fd_and_timers_with_a_panic() {
    // The event loop needs no device: not degraded, never frames.
    let fake = FakeHost::new(options(vec![OutputSpec::new("HEADLESS-1", 64, 64)], false));
    let (mut writer, reader) = UnixStream::pair().unwrap();
    let reader = Rc::new(reader);
    let hits = Rc::new(RefCell::new(Vec::<String>::new()));
    let mut spec = Spec::default();
    let (r, h) = (reader.clone(), hits.clone());
    spec.on_registered = Some(Rc::new(move |host, snapshot| {
        if snapshot.restarts > 0 {
            return;
        }
        let hh = h.clone();
        let rr = r.clone();
        host.watch_fd(
            r.as_fd(),
            FdInterest::READABLE,
            Rc::new(move |readiness: FdReadiness| {
                assert!(readiness.contains(FdReadiness::READABLE));
                let mut buf = [0u8; 16];
                let n = (&*rr).read(&mut buf).unwrap();
                hh.borrow_mut().push(format!("read {n}"));
            }),
        )
        .unwrap();
        let hh = h.clone();
        host.add_timer(
            monotonic_now(),
            Rc::new(move || hh.borrow_mut().push("timer".into())),
        )
        .unwrap();
        let removed = host
            .add_timer(monotonic_now(), Rc::new(|| panic!("a removed timer fired")))
            .unwrap();
        host.remove_timer(removed).unwrap();
        assert_eq!(
            host.remove_timer(removed),
            Err(HostError::InvalidArgument(format!(
                "no timer {}",
                removed.0
            )))
        );
    }));
    fake.start_shell(factory(&spec));
    assert_eq!(fake.armed(), (1, 1, 0));

    assert_eq!(fake.run_loop(Duration::ZERO), 1);
    assert_eq!(*hits.borrow(), ["timer"]);
    assert_eq!(fake.run_loop(Duration::from_millis(20)), 0);
    writer.write_all(b"abc").unwrap();
    assert_eq!(fake.run_loop(Duration::from_secs(5)), 1);
    assert_eq!(*hits.borrow(), ["timer", "read 3"]);

    // A panicking timer callback restarts the shell; its watches and timers go.
    let host = spec.log.borrow().host.clone().unwrap();
    host.add_timer(monotonic_now(), Rc::new(|| panic!("timer callback panics")))
        .unwrap();
    assert_eq!(fake.armed(), (1, 1, 0));
    assert_eq!(fake.run_loop(Duration::ZERO), 1);
    assert_eq!(fake.restarts(), 1);
    assert!(fake.shell_active());
    assert_eq!(fake.armed(), (0, 0, 0));
    let log = spec.log.borrow();
    assert_eq!(log.snapshots.len(), 2);
    assert_eq!(log.snapshots[1].restarts, 1);
    drop(log);
    writer.write_all(b"z").unwrap();
    assert_eq!(fake.run_loop(Duration::from_millis(20)), 0);
    fake.stop_shell();
}

/// Premultiplied RGBA8 pixels of a 2x2 image: red, green / half blue,
/// transparent.
const QUAD: [u8; 16] = [255, 0, 0, 255, 0, 255, 0, 255, 0, 0, 128, 128, 0, 0, 0, 0];

fn frame_composition() {
    if !testing::device_or_skip() {
        return;
    }
    let fake = FakeHost::new(options(vec![OutputSpec::new("HEADLESS-1", 8, 4)], false));
    let quad = fake
        .create_test_image(vk::Format::R8G8B8A8_UNORM, 2, 2, &QUAD)
        .unwrap();
    // BGRA bytes of opaque blue.
    let dot = fake
        .create_test_image(vk::Format::B8G8R8A8_UNORM, 1, 1, &[255, 0, 0, 255])
        .unwrap();
    let images = vec![quad.shell_image(ImageId(1)), dot.shell_image(ImageId(2))];
    let mut spec = Spec::default();
    spec.scene = true;
    spec.on_render = Some(Rc::new(move |_, frame| {
        let mut outcome = RenderOutcome::default();
        if frame.sequence == 1 {
            outcome.images = images.clone();
            let scaled = element(1, SceneLayer::Desktop, rect(0.0, 0.0, 4.0, 4.0), Some(1));
            let mut faded = element(2, SceneLayer::Desktop, rect(4.0, 0.0, 4.0, 4.0), Some(1));
            faded.opacity = 0.5;
            let mut dot = element(3, SceneLayer::Panel, rect(7.0, 3.0, 1.0, 1.0), Some(2));
            dot.z = -5;
            let mut hidden = element(4, SceneLayer::Overlay, rect(0.0, 0.0, 8.0, 4.0), Some(2));
            hidden.visible = false;
            let mut background = element(5, SceneLayer::Overlay, rect(0.0, 0.0, 8.0, 4.0), Some(2));
            background.role = ElementRole::OverviewBackground;
            let mut clipped = element(6, SceneLayer::Raised, rect(0.0, 0.0, 8.0, 4.0), Some(1));
            clipped.source = Some(hypertk_fake_host::hyperwm_embed::geometry::PixelRect {
                x: 1,
                y: 0,
                width: 1,
                height: 1,
            });
            clipped.clip = Some(rect(0.0, 3.0, 1.0, 1.0));
            outcome.commit = Some(SceneCommit::new(
                frame.output,
                vec![dot, faded, scaled, hidden, background, clipped],
            ));
        }
        outcome
    }));
    fake.start_shell(factory(&spec));
    let host = spec.log.borrow().host.clone().unwrap();
    assert!(host.vulkan_device().is_some());
    host.schedule_frame(OutputId(1)).unwrap();
    assert!(fake.frame_pending(OutputId(1)));
    let info = fake.frame(OutputId(1)).unwrap();
    assert!(info.rendered);
    assert_eq!(info.sequence, 1);
    assert_eq!(info.drawn, 4);
    assert!(!fake.frame_pending(OutputId(1)));

    let pixels = fake.pixels(OutputId(1)).unwrap();
    // Element 1: the quad scaled 2x, nearest neighbour.
    assert_eq!(pixels.pixel(0, 0), [255, 0, 0, 255]);
    assert_eq!(pixels.pixel(1, 1), [255, 0, 0, 255]);
    assert_eq!(pixels.pixel(2, 0), [0, 255, 0, 255]);
    assert_eq!(pixels.pixel(1, 2), [0, 0, 128, 128]);
    assert_eq!(pixels.pixel(3, 3), [0, 0, 0, 0]);
    // Element 2 at half opacity: mul8(255, 128) = 128.
    assert_eq!(pixels.pixel(4, 0), [128, 0, 0, 128]);
    assert_eq!(pixels.pixel(6, 1), [0, 128, 0, 128]);
    assert_eq!(pixels.pixel(4, 2), [0, 0, 64, 64]);
    // Element 3 (Panel, over Desktop despite z): BGRA swizzled to blue.
    assert_eq!(pixels.pixel(7, 3), [0, 0, 255, 255]);
    // Element 6: source pixel (1, 0) (green) only inside the clip (0, 3).
    assert_eq!(pixels.pixel(0, 3), [0, 255, 0, 255]);
    assert_eq!(pixels.pixel(1, 3), [0, 0, 128, 128]);

    let log = spec.log.borrow();
    let presented: Vec<u64> = log
        .events
        .iter()
        .filter_map(|e| match e {
            Event::Presented(p) => Some(p.sequence),
            _ => None,
        })
        .collect();
    assert_eq!(presented, [1]);
    drop(log);

    // Locked: only lock-screen elements are drawn.
    host.lock().unwrap();
    fake.frame(OutputId(1)).unwrap();
    assert_eq!(fake.pixels(OutputId(1)).unwrap().pixel(0, 0), [0, 0, 0, 0]);
    fake.stop_shell();
    drop((quad, dot));
}

fn image_released_after_replacement() {
    if !testing::device_or_skip() {
        return;
    }
    let fake = FakeHost::new(options(vec![OutputSpec::new("HEADLESS-1", 2, 2)], false));
    let first = fake
        .create_test_image(vk::Format::R8G8B8A8_UNORM, 2, 2, &QUAD)
        .unwrap();
    let second = fake
        .create_test_image(vk::Format::R8G8B8A8_UNORM, 2, 2, &[255; 16])
        .unwrap();
    let (a, b) = (
        first.shell_image(ImageId(1)),
        second.shell_image(ImageId(2)),
    );
    let mut spec = Spec::default();
    spec.scene = true;
    spec.on_render = Some(Rc::new(move |_, frame| {
        let mut outcome = RenderOutcome::default();
        let (image, id): (&ShellImage, u64) = match frame.sequence {
            1 => (&a, 1),
            2 => (&b, 2),
            // The same id again: replaces the image in place.
            _ => (&b, 2),
        };
        outcome.images = vec![image.clone()];
        outcome.commit = Some(SceneCommit::new(
            frame.output,
            vec![element(
                1,
                SceneLayer::Desktop,
                rect(0.0, 0.0, 2.0, 2.0),
                Some(id),
            )],
        ));
        outcome
    }));
    fake.start_shell(factory(&spec));
    let released = |log: &Rc<RefCell<Log>>| -> Vec<u64> {
        log.borrow()
            .events
            .iter()
            .filter_map(|e| match e {
                Event::ImageReleased(id) => Some(id.0),
                _ => None,
            })
            .collect()
    };
    fake.frame(OutputId(1)).unwrap();
    assert_eq!(released(&spec.log), Vec::<u64>::new());
    assert_eq!(
        fake.pixels(OutputId(1)).unwrap().pixel(0, 0),
        [255, 0, 0, 255]
    );
    fake.frame(OutputId(1)).unwrap();
    assert_eq!(released(&spec.log), [1]);
    assert_eq!(
        fake.pixels(OutputId(1)).unwrap().pixel(0, 0),
        [255, 255, 255, 255]
    );
    assert_eq!(fake.images(), [ImageId(2)]);
    fake.frame(OutputId(1)).unwrap();
    assert_eq!(released(&spec.log), [1, 2]);
    // Stopping the shell drops its images (no events: the object is gone).
    fake.stop_shell();
    assert!(fake.images().is_empty());
    drop((first, second));
}

fn isolation_restart_with_the_lock_held() {
    let fake = FakeHost::new(options(vec![OutputSpec::new("HEADLESS-1", 64, 64)], true));
    let mut spec = Spec::default();
    spec.on_registered = Some(Rc::new(|host, snapshot| {
        if snapshot.restarts > 0 {
            // The restarted shell takes the lock again.
            host.lock().unwrap();
            return;
        }
        host.lock().unwrap();
        host.register_dispatcher("boom", Rc::new(|_| panic!("dispatcher panics")))
            .unwrap();
        host.register_dispatcher("fine", Rc::new(|_| Ok(DispatchOutcome::new())))
            .unwrap();
        host.inhibit_idle("video").unwrap();
        host.set_cursor_shape(CursorShape::Pointer).unwrap();
        let mut lock_element = element(7, SceneLayer::Overlay, rect(0.0, 0.0, 64.0, 64.0), None);
        lock_element.lock_screen = true;
        let panel = element(8, SceneLayer::Panel, rect(0.0, 0.0, 64.0, 8.0), None);
        host.commit_scene(SceneCommit::new(OutputId(1), vec![lock_element, panel]))
            .unwrap();
        assert_eq!(
            host.set_keyboard_focus(Some(ElementId(8))),
            Err(HostError::Locked)
        );
        host.set_keyboard_focus(Some(ElementId(7))).unwrap();
        host.grab_input(ElementId(7), Default::default()).unwrap();
    }));
    fake.start_shell(factory(&spec));
    assert_eq!(fake.dispatchers(), ["boom", "fine"]);
    assert_eq!(fake.keyboard_focus(), Some(ElementId(7)));
    assert_eq!(fake.grabs().len(), 1);

    assert!(fake.run_dispatcher("boom", "").is_err());
    assert_eq!(fake.restarts(), 1);
    assert!(fake.shell_active());
    let log = spec.log.borrow();
    let snap = &log.snapshots[1];
    assert_eq!(snap.restarts, 1);
    assert_eq!(
        snap.lock,
        LockState::Locked {
            owner: LockOwner::Shell,
            owner_gone: true
        }
    );
    assert!(snap.idle.inhibitors.is_empty());
    assert_eq!(snap.focus.element, None);
    drop(log);
    assert!(fake.dispatchers().is_empty());
    assert!(fake.scene(OutputId(1)).is_empty());
    assert_eq!(fake.keyboard_focus(), None);
    assert!(fake.grabs().is_empty());
    assert_eq!(fake.cursor_shape(), CursorShape::default());
    let host = spec.log.borrow().host.clone().unwrap();
    assert_eq!(
        host.lock_state(),
        LockState::Locked {
            owner: LockOwner::Shell,
            owner_gone: false
        }
    );
    fake.stop_shell();
    // The lock outlives the shell object.
    assert!(fake.model().outputs.len() == 1 && host.lock_state().is_locked());
}

fn nested_panic_restarts_when_the_outer_call_returns() {
    // The event loop needs no device: not degraded, never frames.
    let fake = FakeHost::new(options(vec![OutputSpec::new("HEADLESS-1", 64, 64)], false));
    let mut spec = Spec::default();
    spec.on_registered = Some(Rc::new(|host, _| {
        host.register_dispatcher("boom", Rc::new(|_| panic!("dispatcher panics")))
            .unwrap();
        let h = host.clone();
        host.register_dispatcher("outer", Rc::new(move |_| h.dispatch("boom", "")))
            .unwrap();
    }));
    fake.start_shell(factory(&spec));
    let host = || spec.log.borrow().host.clone().unwrap();

    // A dispatcher run from a key binding calls the panicking one.
    assert!(fake.run_dispatcher("outer", "").is_err());
    assert_eq!(fake.restarts(), 1);
    assert_eq!(spec.log.borrow().snapshots.len(), 2);

    // A timer callback does.
    let h = host();
    host()
        .add_timer(
            monotonic_now(),
            Rc::new(move || assert!(h.dispatch("boom", "").is_err())),
        )
        .unwrap();
    assert_eq!(fake.run_loop(Duration::ZERO), 1);
    assert_eq!(fake.restarts(), 2);
    assert_eq!(fake.armed(), (0, 0, 0));

    // A loop-driver wake does.
    let h = host();
    let wait = fake.at(
        Instant::now(),
        Box::new(move || assert!(h.dispatch("boom", "").is_err())),
    );
    assert_eq!(fake.run_loop(Duration::ZERO), 1);
    assert_eq!(fake.restarts(), 3);
    drop(wait);
    assert!(fake.shell_active());

    // `stop_shell` asked for inside a wake is carried out when it returns.
    let f = fake.clone();
    let wait = fake.at(Instant::now(), Box::new(move || f.stop_shell()));
    assert_eq!(fake.run_loop(Duration::ZERO), 1);
    assert!(!fake.shell_active());
    assert_eq!(fake.restarts(), 3);
    drop(wait);
}

fn render_outcome_of_a_restarted_shell_dropped() {
    if !testing::device_or_skip() {
        return;
    }
    let fake = FakeHost::new(options(vec![OutputSpec::new("HEADLESS-1", 2, 2)], false));
    let quad = fake
        .create_test_image(vk::Format::R8G8B8A8_UNORM, 2, 2, &QUAD)
        .unwrap();
    let image = quad.shell_image(ImageId(1));
    let mut spec = Spec::default();
    spec.scene = true;
    spec.on_registered = Some(Rc::new(|host, _| {
        host.register_dispatcher("boom", Rc::new(|_| panic!("dispatcher panics")))
            .unwrap();
    }));
    spec.on_render = Some(Rc::new(move |host, frame| {
        let mut outcome = RenderOutcome::default();
        outcome.images = vec![image.clone()];
        outcome.commit = Some(SceneCommit::new(
            frame.output,
            vec![element(
                1,
                SceneLayer::Desktop,
                rect(0.0, 0.0, 2.0, 2.0),
                Some(1),
            )],
        ));
        // The first shell object goes during its own render call.
        if frame.sequence == 1 {
            assert!(host.dispatch("boom", "").is_err());
        }
        outcome
    }));
    fake.start_shell(factory(&spec));
    let info = fake.frame(OutputId(1)).unwrap();
    assert_eq!(fake.restarts(), 1);
    assert!(!info.rendered);
    assert_eq!(info.drawn, 0);
    assert!(fake.images().is_empty());
    assert!(fake.scene(OutputId(1)).is_empty());
    assert_eq!(fake.pixels(OutputId(1)).unwrap().pixel(0, 0), [0, 0, 0, 0]);
    assert!(
        !spec
            .log
            .borrow()
            .events
            .iter()
            .any(|e| matches!(e, Event::ImageReleased(_)))
    );

    // The restarted shell's frame draws as usual.
    let info = fake.frame(OutputId(1)).unwrap();
    assert!(info.rendered);
    assert_eq!(info.drawn, 1);
    assert_eq!(
        fake.pixels(OutputId(1)).unwrap().pixel(0, 0),
        [255, 0, 0, 255]
    );
    fake.stop_shell();
    drop(quad);
}

fn restart_policy_leaves_the_shell_down() {
    let mut opts = options(vec![OutputSpec::new("HEADLESS-1", 64, 64)], true);
    opts.restart_policy = Some(RestartPolicy::new(2, Duration::from_secs(60)));
    let fake = FakeHost::new(opts);
    let mut spec = Spec::default();
    spec.on_registered = Some(Rc::new(|_, _| panic!("registration panics")));
    fake.start_shell(factory(&spec));
    assert_eq!(fake.restarts(), 2);
    assert!(!fake.shell_active());
    assert_eq!(spec.log.borrow().snapshots.len(), 3);
}

fn kiosk_output_absent() {
    let mut opts = options(vec![OutputSpec::new("HEADLESS-1", 64, 64)], false);
    opts.hidden_outputs = vec![OutputSpec::new("KIOSK-1", 32, 32)];
    let fake = FakeHost::new(opts);
    let mut spec = Spec::default();
    spec.on_registered = Some(Rc::new(|host, snapshot| {
        // The shell places an element on every output it knows.
        for output in &snapshot.outputs {
            let e = element(
                output.id.0 as u64,
                SceneLayer::Panel,
                rect(0.0, 0.0, 8.0, 8.0),
                None,
            );
            host.commit_scene(SceneCommit::new(output.id, vec![e]))
                .unwrap();
        }
    }));
    spec.on_event = Some(Rc::new(|host, event| {
        if let Event::OutputAdded(info) = event {
            let e = element(
                info.id.0 as u64,
                SceneLayer::Panel,
                rect(0.0, 0.0, 8.0, 8.0),
                None,
            );
            host.commit_scene(SceneCommit::new(info.id, vec![e]))
                .unwrap();
        }
    }));
    fake.start_shell(factory(&spec));
    let kiosk = fake.model().hidden_outputs[0].id;
    assert_eq!(kiosk, OutputId(2));
    let host = spec.log.borrow().host.clone().unwrap();
    assert!(host.outputs().iter().all(|o| o.id != kiosk));
    assert!(host.output(kiosk).is_none());
    assert!(
        spec.log.borrow().snapshots[0]
            .outputs
            .iter()
            .all(|o| o.id != kiosk)
    );
    let added = fake.add_output(&OutputSpec::new("HEADLESS-2", 16, 16));
    assert_eq!(added, OutputId(3));
    assert!(
        spec.log
            .borrow()
            .events
            .iter()
            .all(|e| !matches!(e, Event::OutputAdded(o) if o.id == kiosk))
    );
    assert_eq!(
        host.commit_scene(SceneCommit::new(kiosk, Vec::new())),
        Err(HostError::NoSuchOutput(kiosk))
    );
    assert_eq!(
        host.schedule_frame(kiosk),
        Err(HostError::NoSuchOutput(kiosk))
    );
    assert_eq!(fake.frame(kiosk), Err(FrameError::NoSuchOutput(kiosk)));
    let kiosk_text = format!("output: OutputId({})", kiosk.0);
    let commits = fake.calls_of("commit_scene");
    assert_eq!(commits.len(), 3);
    assert!(
        commits
            .iter()
            .filter(|c| c.args.contains(&kiosk_text))
            .count()
            == 1,
        "only the refused test commit names the kiosk"
    );
    assert!(fake.scene(kiosk).is_empty());
    fake.stop_shell();
}

fn event_loop_watch_semantics() {
    let fake = FakeHost::new(options(vec![OutputSpec::new("HEADLESS-1", 64, 64)], false));
    let spec = Spec::default();
    fake.start_shell(factory(&spec));
    let host = spec.log.borrow().host.clone().unwrap();
    let seen = Rc::new(RefCell::new(Vec::<FdReadiness>::new()));
    let record = |seen: &Rc<RefCell<Vec<FdReadiness>>>| {
        let seen = seen.clone();
        Rc::new(move |readiness: FdReadiness| seen.borrow_mut().push(readiness))
            as Rc<dyn Fn(FdReadiness)>
    };

    // Level-triggered: unread data reports on every iteration.
    let (socket, mut peer) = UnixStream::pair().unwrap();
    let watch = host
        .watch_fd(socket.as_fd(), FdInterest::READABLE, record(&seen))
        .unwrap();
    assert_eq!(fake.run_loop(Duration::from_millis(20)), 0);
    peer.write_all(b"x").unwrap();
    assert_eq!(fake.run_loop(Duration::from_secs(5)), 1);
    assert_eq!(fake.run_loop(Duration::ZERO), 1);
    assert_eq!(
        *seen.borrow(),
        [FdReadiness::READABLE, FdReadiness::READABLE]
    );

    // NONE keeps the watch silent; WRITABLE reports only writability.
    host.update_fd_watch(watch, FdInterest::NONE).unwrap();
    assert_eq!(fake.run_loop(Duration::from_millis(20)), 0);
    host.update_fd_watch(watch, FdInterest::WRITABLE).unwrap();
    assert_eq!(fake.run_loop(Duration::ZERO), 1);
    assert_eq!(seen.borrow().last(), Some(&FdReadiness::WRITABLE));

    // Unwatched: silent, and the id is unknown afterwards.
    host.unwatch_fd(watch).unwrap();
    assert_eq!(fake.run_loop(Duration::from_millis(20)), 0);
    let unknown = Err(HostError::InvalidArgument(format!(
        "no fd watch {}",
        watch.0
    )));
    assert_eq!(host.unwatch_fd(watch), unknown);
    assert_eq!(host.update_fd_watch(watch, FdInterest::READABLE), unknown);

    // A hang-up is reported without interest in it (a pipe's read end is
    // never writable).
    seen.borrow_mut().clear();
    let (reader, writer) = std::io::pipe().unwrap();
    let pipe_watch = host
        .watch_fd(reader.as_fd(), FdInterest::WRITABLE, record(&seen))
        .unwrap();
    assert_eq!(fake.run_loop(Duration::from_millis(20)), 0);
    drop(writer);
    assert_eq!(fake.run_loop(Duration::from_secs(5)), 1);
    let readiness = seen.borrow()[0];
    assert!(readiness.contains(FdReadiness::HANGUP));
    assert!(!readiness.contains(FdReadiness::WRITABLE));
    host.unwatch_fd(pipe_watch).unwrap();

    // The record names the descriptor's kind, not its number.
    let watches = fake.calls_of("watch_fd");
    assert!(
        watches[0].args.starts_with("<socket>, "),
        "{:?}",
        watches[0]
    );
    assert!(watches[1].args.starts_with("<pipe>, "), "{:?}", watches[1]);

    // Due timers run earliest deadline first, whatever the order they were
    // added in; a future one waits for its deadline.
    let order = Rc::new(RefCell::new(Vec::<&str>::new()));
    let now = monotonic_now();
    for (name, deadline) in [
        ("late", now.saturating_sub(Duration::from_millis(1))),
        ("early", now.saturating_sub(Duration::from_millis(2))),
    ] {
        let order = order.clone();
        host.add_timer(deadline, Rc::new(move || order.borrow_mut().push(name)))
            .unwrap();
    }
    assert_eq!(fake.run_loop(Duration::ZERO), 2);
    assert_eq!(*order.borrow(), ["early", "late"]);
    let o = order.clone();
    host.add_timer(
        monotonic_now() + Duration::from_millis(30),
        Rc::new(move || o.borrow_mut().push("future")),
    )
    .unwrap();
    assert_eq!(fake.run_loop(Duration::ZERO), 0);
    assert_eq!(fake.run_loop(Duration::from_secs(5)), 1);
    assert_eq!(*order.borrow(), ["early", "late", "future"]);
    assert_eq!(fake.armed(), (0, 0, 0));
    fake.stop_shell();
}

/// A shell selection source for the tests.
struct TestSource {
    text: &'static str,
    panic_on_types: bool,
    cancelled: Cell<u32>,
}

impl TestSource {
    fn new(text: &'static str) -> Rc<TestSource> {
        Rc::new(TestSource {
            text,
            panic_on_types: false,
            cancelled: Cell::new(0),
        })
    }
}

impl SelectionSource for TestSource {
    fn mime_types(&self) -> Vec<String> {
        assert!(!self.panic_on_types, "mime_types panics");
        vec!["text/plain".into()]
    }

    fn send(&self, _mime_type: &str, fd: std::os::fd::OwnedFd) {
        std::fs::File::from(fd)
            .write_all(self.text.as_bytes())
            .unwrap();
    }

    fn cancelled(&self) {
        self.cancelled.set(self.cancelled.get() + 1);
    }
}

fn read_clipboard(host: &Rc<dyn Host>, mime_type: &str) -> Result<String, HostError> {
    let (mut reader, writer) = std::io::pipe().unwrap();
    host.read_selection(SelectionKind::Clipboard, mime_type, writer.into())?;
    let mut text = String::new();
    reader.read_to_string(&mut text).unwrap();
    Ok(text)
}

fn selections() {
    let fake = FakeHost::new(options(vec![OutputSpec::new("HEADLESS-1", 64, 64)], true));
    let spec = Spec::default();
    fake.start_shell(factory(&spec));
    let host = spec.log.borrow().host.clone().unwrap();
    let changed = |spec: &Spec| {
        spec.log
            .borrow()
            .events
            .iter()
            .filter(|e| matches!(e, Event::SelectionChanged(SelectionKind::Clipboard)))
            .count()
    };

    assert_eq!(host.selection(SelectionKind::Clipboard), None);
    assert!(read_clipboard(&host, "text/plain").is_err());

    // The shell's source.
    let first = TestSource::new("from the shell");
    host.set_selection(SelectionKind::Clipboard, Some(first.clone()))
        .unwrap();
    let info = host.selection(SelectionKind::Clipboard).unwrap();
    assert_eq!(info.mime_types, ["text/plain"]);
    assert_eq!(info.owner, SelectionOwner::Shell);
    assert_eq!(changed(&spec), 1);
    assert_eq!(
        read_clipboard(&host, "text/plain").unwrap(),
        "from the shell"
    );
    assert!(matches!(
        read_clipboard(&host, "image/png"),
        Err(HostError::Failed(_))
    ));
    assert_eq!(
        fake.calls_of("read_selection")[0].args,
        "Clipboard, \"text/plain\", <fd>"
    );

    // A client takes it: the shell's source is cancelled.
    fake.set_client_selection(ClientSelection {
        kind: SelectionKind::Clipboard,
        pid: 42,
        data: vec![("text/plain".into(), b"from a client".to_vec())],
    });
    assert_eq!(first.cancelled.get(), 1);
    assert_eq!(changed(&spec), 2);
    let info = host.selection(SelectionKind::Clipboard).unwrap();
    assert_eq!(info.owner, SelectionOwner::Client { pid: 42 });
    assert_eq!(
        read_clipboard(&host, "text/plain").unwrap(),
        "from a client"
    );

    // The shell takes it back, then replaces its own source, then clears.
    let second = TestSource::new("second");
    host.set_selection(SelectionKind::Clipboard, Some(second.clone()))
        .unwrap();
    assert!(fake.model().client_selections.is_empty());
    let third = TestSource::new("third");
    host.set_selection(SelectionKind::Clipboard, Some(third.clone()))
        .unwrap();
    assert_eq!(second.cancelled.get(), 1);
    assert_eq!(read_clipboard(&host, "text/plain").unwrap(), "third");
    host.set_selection(SelectionKind::Clipboard, None).unwrap();
    assert_eq!(third.cancelled.get(), 1);
    assert_eq!(host.selection(SelectionKind::Clipboard), None);
    assert_eq!(changed(&spec), 5);

    // A source whose mime_types panics restarts the shell and is not
    // registered.
    let broken = Rc::new(TestSource {
        text: "",
        panic_on_types: true,
        cancelled: Cell::new(0),
    });
    assert!(matches!(
        host.set_selection(SelectionKind::Clipboard, Some(broken)),
        Err(HostError::Failed(_))
    ));
    assert_eq!(fake.restarts(), 1);
    assert_eq!(host.selection(SelectionKind::Clipboard), None);
    fake.stop_shell();
}

fn idle_timeouts_and_inhibitors() {
    let fake = FakeHost::new(options(vec![OutputSpec::new("HEADLESS-1", 64, 64)], true));
    let spec = Spec::default();
    fake.start_shell(factory(&spec));
    let host = spec.log.borrow().host.clone().unwrap();
    let take_events = |spec: &Spec| std::mem::take(&mut spec.log.borrow_mut().events);

    assert!(matches!(
        host.add_idle_timeout(IdleTimeoutOptions::new(Duration::ZERO)),
        Err(HostError::InvalidArgument(_))
    ));
    let respecting = host
        .add_idle_timeout(IdleTimeoutOptions::new(Duration::from_secs(10)))
        .unwrap();
    take_events(&spec);
    fake.advance_clock(Duration::from_secs(9));
    assert!(take_events(&spec).is_empty());
    fake.advance_clock(Duration::from_secs(1));
    assert_eq!(
        take_events(&spec),
        [Event::IdleTimeout(IdleTimeoutState::new(respecting, true))]
    );
    assert_eq!(fake.idle_timeouts(), [(respecting, true)]);

    // User activity ends it.
    fake.offer_input(key(30));
    assert_eq!(
        take_events(&spec),
        [Event::IdleTimeout(IdleTimeoutState::new(respecting, false))]
    );

    // An inhibitor holds back only the timeout that respects inhibitors.
    let inhibitor = host.inhibit_idle("video").unwrap();
    let events = take_events(&spec);
    assert!(matches!(&events[..], [Event::IdleChanged(state)] if state.inhibited));
    assert!(host.idle_state().inhibited);
    let mut options = IdleTimeoutOptions::new(Duration::from_secs(5));
    options.respect_inhibitors = false;
    let ignoring = host.add_idle_timeout(options).unwrap();
    fake.advance_clock(Duration::from_secs(20));
    assert_eq!(
        take_events(&spec),
        [Event::IdleTimeout(IdleTimeoutState::new(ignoring, true))]
    );
    host.uninhibit_idle(inhibitor).unwrap();
    let events = take_events(&spec);
    assert!(matches!(&events[..], [Event::IdleChanged(state)] if !state.inhibited));
    assert!(matches!(
        host.uninhibit_idle(inhibitor),
        Err(HostError::InvalidArgument(_))
    ));
    host.remove_idle_timeout(ignoring).unwrap();
    assert!(host.remove_idle_timeout(ignoring).is_err());
    assert_eq!(fake.calls_of("inhibit_idle")[0].args, "\"video\"");
    fake.stop_shell();
}

fn output_and_input_calls() {
    let fake = FakeHost::new(options(
        vec![
            OutputSpec::new("HEADLESS-1", 64, 64),
            OutputSpec::new("HEADLESS-2", 64, 64),
        ],
        true,
    ));
    let spec = Spec::default();
    fake.start_shell(factory(&spec));
    let host = spec.log.borrow().host.clone().unwrap();
    let take_events = |spec: &Spec| std::mem::take(&mut spec.log.borrow_mut().events);
    let (one, two, missing) = (OutputId(1), OutputId(2), OutputId(99));

    // Gamma and CTM.
    let ramp = |size: usize| GammaRamp::new(vec![0; size], vec![0; size], vec![0; size]);
    host.set_gamma(one, Some(ramp(256))).unwrap();
    assert_eq!(fake.gamma(one), Some(ramp(256)));
    assert!(matches!(
        host.set_gamma(one, Some(ramp(255))),
        Err(HostError::InvalidArgument(_))
    ));
    assert_eq!(
        host.set_gamma(missing, None),
        Err(HostError::NoSuchOutput(missing))
    );
    host.set_gamma(one, None).unwrap();
    assert_eq!(fake.gamma(one), None);
    host.set_ctm(one, Some(Ctm::IDENTITY)).unwrap();
    assert_eq!(fake.ctm(one), Some(Ctm::IDENTITY));
    for bad in [-1.0, f64::NAN, f64::INFINITY] {
        let mut m = Ctm::IDENTITY;
        m.0[4] = bad;
        assert!(matches!(
            host.set_ctm(one, Some(m)),
            Err(HostError::InvalidArgument(_))
        ));
    }
    assert_eq!(fake.ctm(one), Some(Ctm::IDENTITY));
    assert_eq!(fake.calls_of("set_gamma").len(), 4);

    // Reserved area: OutputChanged only on a change.
    take_events(&spec);
    let edges = Edges {
        top: 30,
        right: 0,
        bottom: 0,
        left: 0,
    };
    host.set_reserved_area(one, edges).unwrap();
    host.set_reserved_area(one, edges).unwrap();
    let events = take_events(&spec);
    assert!(
        matches!(&events[..], [Event::OutputChanged(o)] if o.id == one && o.shell_reserved == edges)
    );
    let negative = Edges { left: -1, ..edges };
    assert!(matches!(
        host.set_reserved_area(one, negative),
        Err(HostError::InvalidArgument(_))
    ));
    assert_eq!(
        host.set_reserved_area(missing, edges),
        Err(HostError::NoSuchOutput(missing))
    );

    // Overview style and the shell overlay.
    host.set_output_style(one, Some(OutputStyle::new(2.0, 8.0, false)))
        .unwrap();
    assert_eq!(
        fake.output_style(one),
        Some(OutputStyle::new(2.0, 8.0, false))
    );
    for bad in [
        OutputStyle::new(0.0, 8.0, false),
        OutputStyle::new(f64::NAN, 8.0, false),
        OutputStyle::new(2.0, -1.0, false),
    ] {
        assert!(matches!(
            host.set_output_style(one, Some(bad)),
            Err(HostError::InvalidArgument(_))
        ));
    }
    host.set_shell_overlay(one, true).unwrap();
    assert!(fake.shell_overlay(one));
    assert_eq!(
        host.set_shell_overlay(missing, true),
        Err(HostError::NoSuchOutput(missing))
    );

    // exec starts nothing; the cursor warps.
    assert_eq!(host.exec("terminal --hold"), Ok(10_001));
    assert_eq!(fake.executed(), ["terminal --hold"]);
    assert_eq!(fake.calls_of("exec")[0].args, "\"terminal --hold\"");
    let point = Point { x: 12.5, y: 7.0 };
    host.warp_cursor(point).unwrap();
    assert_eq!(host.cursor_position(), point);

    // Text input needs a focused field.
    assert!(host.text_input_commit("a").is_err());
    fake.set_text_input(Some(TextInputState::default()));
    assert!(
        take_events(&spec)
            .iter()
            .any(|e| matches!(e, Event::TextInputChanged(Some(_))))
    );
    host.text_input_commit("a").unwrap();
    host.text_input_preedit(Some(Preedit::new("b"))).unwrap();
    host.text_input_delete_surrounding(1, 0).unwrap();
    fake.set_text_input(None);
    assert!(host.text_input_preedit(None).is_err());

    // Rotation lock: TabletModeChanged only on a change.
    take_events(&spec);
    host.set_rotation_lock(true).unwrap();
    host.set_rotation_lock(true).unwrap();
    let events = take_events(&spec);
    assert!(matches!(&events[..], [Event::TabletModeChanged(t)] if t.rotation_lock));
    assert!(host.tablet_mode().rotation_lock);

    // Grabs: released by the shell, or ended by the compositor.
    host.commit_scene(SceneCommit::new(
        one,
        vec![element(
            1,
            SceneLayer::Panel,
            rect(0.0, 0.0, 8.0, 8.0),
            None,
        )],
    ))
    .unwrap();
    assert_eq!(
        host.grab_input(ElementId(9), GrabKind::Popup),
        Err(HostError::NoSuchElement(ElementId(9)))
    );
    let grab = host.grab_input(ElementId(1), GrabKind::Popup).unwrap();
    assert_eq!(fake.grabs(), [(grab, ElementId(1))]);
    host.release_grab(grab).unwrap();
    assert_eq!(
        host.release_grab(grab),
        Err(HostError::InvalidArgument(format!("no grab {}", grab.0)))
    );
    let grab = host.grab_input(ElementId(1), GrabKind::Popup).unwrap();
    take_events(&spec);
    fake.end_grab(grab);
    assert_eq!(take_events(&spec), [Event::GrabEnded(grab)]);
    assert!(fake.grabs().is_empty());

    // Windows: events and the focus history index.
    fake.add_window(window_info(1, "editor", "notes", 1));
    fake.add_window(window_info(2, "terminal", "shell", 1));
    fake.focus_window(Some(WindowId(1)));
    fake.focus_window(Some(WindowId(2)));
    let events = take_events(&spec);
    assert!(matches!(&events[0], Event::WindowOpened(w) if w.id == WindowId(1)));
    assert!(matches!(&events[1], Event::WindowOpened(w) if w.id == WindowId(2)));
    assert_eq!(
        events[2..],
        [
            Event::WindowFocused(Some(WindowId(1))),
            Event::WindowFocused(Some(WindowId(2)))
        ]
    );
    let index = |id: u64| host.window(WindowId(id)).unwrap().focus_history_index;
    assert_eq!((index(1), index(2)), (Some(1), Some(0)));
    fake.remove_window(WindowId(2));
    assert_eq!(
        take_events(&spec),
        [Event::WindowFocused(None), Event::WindowClosed(WindowId(2))]
    );
    assert_eq!(index(1), Some(0));
    assert_eq!(host.windows().len(), 1);

    // Outputs: an added one is announced; a removed one takes the shell's
    // focus, grabs, settings and workspaces with it.
    let three = fake.add_output(&OutputSpec::new("HEADLESS-3", 32, 32));
    assert_eq!(three, OutputId(3));
    assert!(matches!(&take_events(&spec)[..], [Event::OutputAdded(o)] if o.id == three));
    host.commit_scene(SceneCommit::new(
        two,
        vec![element(
            2,
            SceneLayer::Panel,
            rect(0.0, 0.0, 8.0, 8.0),
            None,
        )],
    ))
    .unwrap();
    host.set_keyboard_focus(Some(ElementId(2))).unwrap();
    let grab = host.grab_input(ElementId(2), GrabKind::Popup).unwrap();
    host.set_gamma(two, Some(ramp(256))).unwrap();
    fake.edit_model(|m| m.focused_output = Some(two));
    let moved = fake
        .model()
        .workspaces
        .iter()
        .find(|w| w.output == Some(two))
        .map(|w| w.id)
        .unwrap();
    take_events(&spec);
    fake.remove_output(two);
    let events = take_events(&spec);
    assert_eq!(events[0], Event::OutputRemoved(two));
    assert_eq!(events[1], Event::GrabEnded(grab));
    assert!(
        matches!(&events[2], Event::WorkspaceChanged(w) if w.id == moved && w.output == Some(one) && !w.visible)
    );
    assert_eq!(events[3], Event::OutputFocused(one));
    assert_eq!(events.len(), 4);
    assert_eq!(fake.keyboard_focus(), None);
    assert!(fake.grabs().is_empty());
    assert!(fake.scene(two).is_empty());
    assert_eq!(fake.gamma(two), None);
    assert_eq!(fake.model().focused_output, Some(one));
    fake.remove_output(two);
    assert!(take_events(&spec).is_empty());
    fake.stop_shell();
}

fn frame_formats_and_roles() {
    if !testing::device_or_skip() {
        return;
    }
    let mut opts = options(vec![OutputSpec::new("HEADLESS-1", 4, 1)], false);
    opts.background = [0, 0, 40, 255];
    let fake = FakeHost::new(opts);
    // Half floats 1.0, 0.5, 2.0 (clamped to 1), 1.0.
    let halves: Vec<u8> = [0x3c00u16, 0x3800, 0x4000, 0x3c00]
        .iter()
        .flat_map(|h| h.to_le_bytes())
        .collect();
    let float = fake
        .create_test_image(vk::Format::R16G16B16A16_SFLOAT, 1, 1, &halves)
        .unwrap();
    let straight = fake
        .create_test_image(vk::Format::R8G8B8A8_UNORM, 1, 1, &[200, 100, 0, 128])
        .unwrap();
    let green = fake
        .create_test_image(vk::Format::R8G8B8A8_SRGB, 1, 1, &[0, 255, 0, 255])
        .unwrap();
    let red = fake
        .create_test_image(vk::Format::R8G8B8A8_UNORM, 1, 1, &[255, 0, 0, 255])
        .unwrap();
    let context = fake.vulkan_context().unwrap();
    let mut timeline = vk::SemaphoreTypeCreateInfo::default()
        .semaphore_type(vk::SemaphoreType::TIMELINE)
        .initial_value(1);
    // SAFETY: a valid device; the semaphore is destroyed below, after the
    // shell stopped and the device is idle.
    let semaphore = unsafe {
        context.device().create_semaphore(
            &vk::SemaphoreCreateInfo::default().push_next(&mut timeline),
            None,
        )
    }
    .unwrap();

    let mut straight_image = straight.shell_image(ImageId(2));
    straight_image.premultiplied = false;
    let mut synced = green.shell_image(ImageId(3));
    synced.sync = ImageSync::Timeline {
        semaphore,
        value: 1,
    };
    let images = vec![
        float.shell_image(ImageId(1)),
        straight_image,
        synced,
        red.shell_image(ImageId(4)),
    ];
    let mut spec = Spec::default();
    spec.scene = true;
    spec.on_render = Some(Rc::new(move |_, frame| {
        let mut outcome = RenderOutcome::default();
        if frame.sequence == 1 {
            outcome.images = images.clone();
            let mut locked = element(3, SceneLayer::Overlay, rect(2.0, 0.0, 1.0, 1.0), Some(3));
            locked.lock_screen = true;
            let mut wallpaper = element(4, SceneLayer::Desktop, rect(3.0, 0.0, 1.0, 1.0), Some(4));
            wallpaper.role = ElementRole::Wallpaper;
            outcome.commit = Some(SceneCommit::new(
                frame.output,
                vec![
                    element(1, SceneLayer::Desktop, rect(0.0, 0.0, 1.0, 1.0), Some(1)),
                    element(2, SceneLayer::Desktop, rect(1.0, 0.0, 1.0, 1.0), Some(2)),
                    locked,
                    wallpaper,
                ],
            ));
            outcome.needs_frame = true;
        }
        outcome
    }));
    fake.start_shell(factory(&spec));
    let host = spec.log.borrow().host.clone().unwrap();

    let info = fake.frame(OutputId(1)).unwrap();
    assert_eq!(info.drawn, 4);
    assert!(info.needs_frame);
    assert!(fake.frame_pending(OutputId(1)));
    let pixels = fake.pixels(OutputId(1)).unwrap();
    // SFLOAT: floor(v·255 + 0.5), clamped.
    assert_eq!(pixels.pixel(0, 0), [255, 128, 255, 255]);
    // Straight alpha premultiplied to [100, 50, 0, 128], over the
    // background: b = mul8(40, 127) = 20, a = 128 + mul8(255, 127) = 255.
    assert_eq!(pixels.pixel(1, 0), [100, 50, 20, 255]);
    // SRGB keeps its bytes; the timeline wait completed.
    assert_eq!(pixels.pixel(2, 0), [0, 255, 0, 255]);
    // A wallpaper element is drawn.
    assert_eq!(pixels.pixel(3, 0), [255, 0, 0, 255]);

    // The pending frame runs; it draws the same scene.
    assert_eq!(fake.run_pending_frames(), Ok(1));
    assert!(!fake.frame_pending(OutputId(1)));
    assert_eq!(fake.run_pending_frames(), Ok(0));

    // Locked: only the lock-screen element over the background.
    host.lock().unwrap();
    let info = fake.frame(OutputId(1)).unwrap();
    assert_eq!(info.drawn, 1);
    let pixels = fake.pixels(OutputId(1)).unwrap();
    assert_eq!(pixels.pixel(0, 0), [0, 0, 40, 255]);
    assert_eq!(pixels.pixel(1, 0), [0, 0, 40, 255]);
    assert_eq!(pixels.pixel(2, 0), [0, 255, 0, 255]);
    assert_eq!(pixels.pixel(3, 0), [0, 0, 40, 255]);
    host.unlock().unwrap();
    fake.stop_shell();
    // SAFETY: the shell stopped with the device idle; nothing uses the
    // semaphore any more.
    unsafe { context.device().destroy_semaphore(semaphore, None) };
    drop((float, straight, green, red));
}

fn shell_theme_calls() {
    let fake = FakeHost::new(options(vec![OutputSpec::new("HEADLESS-1", 64, 64)], false));
    let spec = Spec::default();
    fake.start_shell(factory(&spec));
    let host = spec.log.borrow().host.clone().unwrap();
    assert_eq!(fake.shell_theme(), None);
    assert!(fake.shell_themes().is_empty());

    // The theme replaces the overview's own reading; the call is recorded.
    let dark = ShellTheme::default();
    host.set_shell_theme(dark.clone()).unwrap();
    assert_eq!(fake.shell_theme(), Some(dark.clone()));
    assert_eq!(fake.calls_of("set_shell_theme").len(), 1);
    let mut light = dark.clone();
    light.dark_mode = false;
    light.icon_theme = "Example Icons".into();
    host.set_shell_theme(light.clone()).unwrap();
    // The same theme again is a call but no change, as in HyperWM.
    host.set_shell_theme(light.clone()).unwrap();
    assert_eq!(fake.shell_theme(), Some(light.clone()));
    assert_eq!(fake.shell_themes(), [dark.clone(), light.clone()]);
    assert_eq!(fake.calls_of("set_shell_theme").len(), 3);

    // The theme goes with the shell object: a stopped shell leaves none, and
    // a call without a shell is refused.
    fake.stop_shell();
    assert_eq!(fake.shell_theme(), None);
    assert_eq!(fake.shell_themes(), [dark, light]);
    assert!(matches!(
        host.set_shell_theme(ShellTheme::default()),
        Err(HostError::Failed(_))
    ));

    // A compositor older than contract 1.10 answers NotSupported.
    let mut old = options(vec![OutputSpec::new("HEADLESS-1", 64, 64)], false);
    old.without_shell_theme = true;
    let fake = FakeHost::new(old);
    let spec = Spec::default();
    fake.start_shell(factory(&spec));
    let host = spec.log.borrow().host.clone().unwrap();
    assert_eq!(
        host.set_shell_theme(ShellTheme::default()),
        Err(HostError::NotSupported("set_shell_theme"))
    );
    assert_eq!(fake.shell_theme(), None);
    assert!(fake.shell_themes().is_empty());
    assert_eq!(fake.calls_of("set_shell_theme").len(), 1);
    fake.stop_shell();
}

fn main() {
    // SAFETY: the first statement of main; no other thread exists yet.
    let driver = unsafe { testing::select_driver(Some(Path::new(env!("CARGO_TARGET_TMPDIR")))) };
    println!("driver: {driver:?}");
    run_cases(&[
        ("registration_and_snapshot", &registration_and_snapshot),
        ("event_ordering_and_queueing", &event_ordering_and_queueing),
        ("nested_call_refused", &nested_call_refused),
        ("input_disposition", &input_disposition),
        ("degraded_answers", &degraded_answers),
        (
            "watch_fd_and_timers_with_a_panic",
            &watch_fd_and_timers_with_a_panic,
        ),
        ("frame_composition", &frame_composition),
        (
            "image_released_after_replacement",
            &image_released_after_replacement,
        ),
        (
            "isolation_restart_with_the_lock_held",
            &isolation_restart_with_the_lock_held,
        ),
        (
            "nested_panic_restarts_when_the_outer_call_returns",
            &nested_panic_restarts_when_the_outer_call_returns,
        ),
        (
            "render_outcome_of_a_restarted_shell_dropped",
            &render_outcome_of_a_restarted_shell_dropped,
        ),
        (
            "restart_policy_leaves_the_shell_down",
            &restart_policy_leaves_the_shell_down,
        ),
        ("kiosk_output_absent", &kiosk_output_absent),
        ("event_loop_watch_semantics", &event_loop_watch_semantics),
        ("selections", &selections),
        (
            "idle_timeouts_and_inhibitors",
            &idle_timeouts_and_inhibitors,
        ),
        ("output_and_input_calls", &output_and_input_calls),
        ("shell_theme_calls", &shell_theme_calls),
        ("frame_formats_and_roles", &frame_formats_and_roles),
    ]);
}
