// HyperTK integration test, no upstream counterpart.
//
// The control services against a real compositor, in the test rig (labwc
// headless with Hyprland nested in it, a private bus and runtime directory;
// `cargo xtask rig run --instance svc-wayland-control -- cargo test -p
// hypertk-svc-wayland --test control_rig -- --ignored --test-threads=1`):
//
// - idle: a 1 s watch turns idle within 3 s without input and resumes at a
//   motion of the rig's virtual pointer (`hypertk-pointer`); an idle
//   inhibitor on a visible layer window keeps a watch that honours
//   inhibitors active while a watch that counts input only turns idle;
// - clipboard: text set through the service is pasted into a `TextInput`
//   (Ctrl+V typed by `hypertk-keyboard`), a selection set by the toolkit
//   (Ctrl+C in a `TextInput`) and by `wl-copy` appears in the service, and a
//   selection set by one `DataControl` is read by a second connection's;
// - gamma and CTM: accepted or refused as the nested Hyprland answers.
//
// Programs: `hypertk-pointer` (`$HYPERTK_POINTER`) and `hypertk-keyboard`
// (`$HYPERTK_KEYBOARD`), else next to the test binary's target directory
// (build them first with `cargo build -p hypertk-demo --bin hypertk-pointer
// --bin hypertk-keyboard`); `wl-copy` and `wl-paste` from `PATH` when
// installed (their steps are skipped without them).

use std::cell::{Cell, RefCell};
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::rc::Rc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use hypertk::core::geom::Size;
use hypertk::{
    Anchors, App, AppOptions, KeyboardInteractivity, Layer, LayerWindow, LayerWindowOptions,
    Screen, TextInput, WaylandSource, untracked,
};
use hypertk_core::Interest;
use hypertk_protocols::GlobalList;
use hypertk_protocols::wayland::{CcWlSeat, WL_SEAT_INTERFACE};
use hypertk_svc_wayland::{
    Ctm, CtmControl, DataControl, Error, GammaManager, GammaRamp, GammaState, IdleInhibitors,
    IdleNotifier, SelectionData, SelectionKind,
};
use hypertk_wayland_client::Connection;

/// The rig tests share one compositor.
static RIG: Mutex<()> = Mutex::new(());

fn rig_lock() -> std::sync::MutexGuard<'static, ()> {
    RIG.lock().unwrap_or_else(|poisoned| poisoned.into_inner())
}

fn app(id: &str) -> App {
    hypertk::core::log::init_for_tests();
    App::new(AppOptions {
        app_id: id.into(),
        disable_accessibility: true,
        ..AppOptions::default()
    })
    .expect("app (inside the rig?)")
}

/// Dispatches the app's loop until `done` holds; false after `timeout`.
fn run_until(app: &App, timeout: Duration, mut done: impl FnMut() -> bool) -> bool {
    let deadline = Instant::now() + timeout;
    let event_loop = app.event_loop();
    while !done() {
        if Instant::now() >= deadline {
            return false;
        }
        event_loop
            .dispatch(Some(Duration::from_millis(10)))
            .expect("dispatch");
    }
    true
}

/// A program from `var`, else next to the test binary's target directory.
fn helper(name: &str, var: &str) -> PathBuf {
    if let Some(path) = std::env::var_os(var).filter(|p| !p.is_empty()) {
        return PathBuf::from(path);
    }
    // CARGO_TARGET_TMPDIR is <target>/tmp; binaries are in <target>/<profile>.
    let target = Path::new(env!("CARGO_TARGET_TMPDIR"))
        .parent()
        .expect("the target directory");
    let candidates = [
        target.join("debug").join(name),
        target.join("release").join(name),
    ];
    candidates
        .iter()
        .find(|candidate| candidate.is_file())
        .cloned()
        .unwrap_or_else(|| {
            panic!(
                "{} missing: cargo build -p hypertk-demo --bin {name} (or set {var})",
                candidates[0].display()
            )
        })
}

/// A program of `PATH`, if there is one.
fn path_program(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// A child with only the rig's client variables.
fn rig_command(program: impl Into<OsString>) -> Command {
    let mut command = Command::new(program.into());
    command.env_clear();
    for key in [
        "PATH",
        "HOME",
        "XDG_RUNTIME_DIR",
        "WAYLAND_DISPLAY",
        "HYPRLAND_INSTANCE_SIGNATURE",
    ] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    command.stdin(Stdio::null());
    command
}

fn first_screen(app: &App) -> Screen {
    untracked(|| app.screens().list().first().cloned()).expect("a screen")
}

/// Runs `hypertk-pointer` on `screen` with `steps` while dispatching `app`.
fn pointer(app: &App, screen: &Screen, steps: &[&str]) {
    let width = screen.width().round().to_string();
    let height = screen.height().round().to_string();
    let mut child = rig_command(helper("hypertk-pointer", "HYPERTK_POINTER"))
        .args(["--output", &screen.name(), "--extent", &width, &height])
        .args(steps)
        .spawn()
        .expect("hypertk-pointer");
    finish(app, &mut child, "hypertk-pointer");
}

/// Runs `hypertk-keyboard` with `args` while dispatching `app`.
fn keyboard(app: &App, args: &[&str]) {
    let mut child = rig_command(helper("hypertk-keyboard", "HYPERTK_KEYBOARD"))
        .args(args)
        .spawn()
        .expect("hypertk-keyboard");
    finish(app, &mut child, "hypertk-keyboard");
}

fn finish(app: &App, child: &mut Child, name: &str) {
    let mut status = None;
    let finished = run_until(app, Duration::from_secs(20), || {
        status = child.try_wait().expect("status");
        status.is_some()
    });
    if !finished {
        let _ = child.kill();
        let _ = child.wait();
        panic!("{name} did not finish");
    }
    let status = status.expect("status");
    assert!(status.success(), "{name}: {status}");
}

/// The app's seat as the services take it.
fn wl_seat(app: &App) -> hypertk_wayland_client::Sp<CcWlSeat> {
    app.seat().wl_seat().expect("the app's wl_seat")
}

/// A small layer window that gets mapped (a surface for an inhibitor).
fn visible_window(app: &App, namespace: &str) -> LayerWindow {
    let window = LayerWindow::new(
        app,
        LayerWindowOptions {
            layer: Layer::Overlay,
            anchors: Anchors::TOP | Anchors::LEFT,
            size: Size::new(1.0, 1.0),
            namespace: namespace.into(),
            ..LayerWindowOptions::default()
        },
    )
    .expect("layer window");
    // Mapped for the compositor once a frame with a buffer was presented.
    let frames = Rc::new(Cell::new(0u32));
    {
        let frames = frames.clone();
        window
            .on_frame(move |_, _| frames.set(frames.get() + 1))
            .detach();
    }
    assert!(
        run_until(app, Duration::from_secs(10), || window.mapped()
            && frames.get() > 0),
        "the layer window was never mapped and drawn"
    );
    // Hyprland decides at the time of `create_inhibitor` whether the surface
    // is visible and does not look again when its fade-in ends, so an
    // inhibitor made right after the first frame can find the layer's alpha
    // still at 0 and not count. The shell's Keep awake window has been up
    // for long; the test lets this one settle.
    run_until(app, Duration::from_millis(500), || false);
    app.connection().roundtrip().expect("roundtrip");
    window
}

#[test]
#[ignore = "needs the rig: cargo xtask rig run -- cargo test -p hypertk-svc-wayland --test control_rig -- --ignored --test-threads=1"]
fn idle_fires_without_input_and_resumes_at_pointer_motion() {
    let _rig = rig_lock();
    let app = app("hypertk-rig-idle");
    let screen = first_screen(&app);
    let notifier =
        IdleNotifier::new(&app.connection(), &app.globals(), &wl_seat(&app)).expect("notifier");
    println!("ext_idle_notifier_v1 version {}", notifier.version());
    assert!(
        notifier.supports_input_idle(),
        "Hyprland 0.57.2 offers version 2"
    );

    // Input first, so that the watches start from a known state.
    pointer(&app, &screen, &["move", "10", "10"]);
    let watch = notifier.watch(Duration::from_secs(1), true).expect("watch");
    let transitions = Rc::new(RefCell::new(Vec::new()));
    let _subscription = {
        let transitions = transitions.clone();
        watch.subscribe(move |idle| transitions.borrow_mut().push((Instant::now(), *idle)))
    };
    assert!(!watch.is_idle(), "a watch starts active");
    let started = Instant::now();
    assert!(
        run_until(&app, Duration::from_secs(3), || watch.is_idle()),
        "no idled within 3 s of a 1 s timeout"
    );
    let waited = started.elapsed();
    assert!(
        waited >= Duration::from_millis(900),
        "idle after {waited:?}, before the 1 s timeout"
    );
    println!("idled after {waited:?}");

    pointer(&app, &screen, &["move", "200", "100", "wait", "100"]);
    assert!(
        run_until(&app, Duration::from_secs(3), || !watch.is_idle()),
        "no resumed after a pointer motion"
    );
    let log: Vec<bool> = transitions.borrow().iter().map(|(_, idle)| *idle).collect();
    assert_eq!(log, [true, false]);
}

#[test]
#[ignore = "needs the rig: cargo xtask rig run -- cargo test -p hypertk-svc-wayland --test control_rig -- --ignored --test-threads=1"]
fn an_inhibitor_on_a_visible_surface_stops_the_watch_that_honors_it() {
    let _rig = rig_lock();
    let app = app("hypertk-rig-inhibit");
    let screen = first_screen(&app);
    let seat = wl_seat(&app);
    let notifier = IdleNotifier::new(&app.connection(), &app.globals(), &seat).expect("notifier");
    let inhibitors = IdleInhibitors::new(&app.connection(), &app.globals()).expect("inhibitors");

    let window = visible_window(&app, "hypertk-rig-inhibit");
    let surface = window.surface().expect("the window's surface");
    let inhibitor = inhibitors.inhibit(&surface);
    // Let the compositor register the inhibitor before the watches start.
    app.connection().roundtrip().expect("roundtrip");
    pointer(&app, &screen, &["move", "20", "20"]);

    let honoring = notifier
        .watch(Duration::from_secs(1), true)
        .expect("watch that honors inhibitors");
    let input_only = notifier
        .watch(Duration::from_secs(1), false)
        .expect("watch that counts input only");
    // The input-only watch turns idle, the other one stays active for 3 s.
    assert!(
        run_until(&app, Duration::from_secs(3), || input_only.is_idle()),
        "the input-only watch did not turn idle"
    );
    let until = Instant::now() + Duration::from_secs(3);
    assert!(
        !run_until(&app, Duration::from_secs(3), || honoring.is_idle()),
        "the watch that honors inhibitors turned idle ({:?} left)",
        until.saturating_duration_since(Instant::now())
    );
    assert!(input_only.is_idle());

    // Without the inhibitor it turns idle too.
    drop(inhibitor);
    assert!(
        run_until(&app, Duration::from_secs(4), || honoring.is_idle()),
        "the watch did not turn idle after the inhibitor was dropped"
    );
    pointer(&app, &screen, &["move", "300", "150", "wait", "100"]);
    assert!(run_until(&app, Duration::from_secs(3), || {
        !honoring.is_idle() && !input_only.is_idle()
    }));
    window.close();
}

/// A second connection to the compositor, dispatched by `app`'s loop.
fn second_connection(app: &App) -> (Connection, GlobalList) {
    let conn = Connection::connect(None).expect("a second connection");
    let globals = GlobalList::new(&conn).expect("registry");
    app.event_loop()
        .add_source(
            conn.get_fd(),
            Interest::READABLE,
            WaylandSource::new(conn.clone()),
        )
        .expect("source")
        .detach();
    (conn, globals)
}

#[test]
#[ignore = "needs the rig: cargo xtask rig run -- cargo test -p hypertk-svc-wayland --test control_rig -- --ignored --test-threads=1"]
fn a_selection_set_by_one_client_is_read_by_another() {
    let _rig = rig_lock();
    let app = app("hypertk-rig-clipboard-a");
    let first = DataControl::new(&app.connection(), &app.globals(), &wl_seat(&app)).expect("first");
    println!("data control protocol: {:?}", first.protocol());

    let (conn, globals) = second_connection(&app);
    let seat = CcWlSeat::new(
        globals
            .bind(&WL_SEAT_INTERFACE, 1..=5)
            .expect("second seat"),
    );
    let second = DataControl::new(&conn, &globals, &seat).expect("second");
    conn.roundtrip().expect("roundtrip");

    first
        .set_selection(
            SelectionKind::Clipboard,
            SelectionData::text("one client to another")
                .with("application/x-hypertk-test", b"\x00\x01\x02binary".to_vec()),
        )
        .expect("set_selection");
    assert!(first.owns_selection(SelectionKind::Clipboard));
    assert!(
        run_until(&app, Duration::from_secs(5), || second
            .selection(SelectionKind::Clipboard)
            .is_some_and(|offer| offer
                .mime_types()
                .contains(&"application/x-hypertk-test".to_owned()))),
        "the second client never saw the selection"
    );
    let offer = second
        .selection(SelectionKind::Clipboard)
        .expect("the offer");
    let types = offer.mime_types();
    assert!(
        types.contains(&"text/plain;charset=utf-8".to_owned()),
        "{types:?}"
    );
    let text = app
        .event_loop()
        .block_on(offer.receive("text/plain;charset=utf-8", 1 << 16))
        .expect("loop")
        .expect("receive text");
    assert_eq!(text, b"one client to another");
    let binary = app
        .event_loop()
        .block_on(offer.receive("application/x-hypertk-test", 1 << 16))
        .expect("loop")
        .expect("receive binary");
    assert_eq!(binary, b"\x00\x01\x02binary");

    // The owner sees its own selection as an offer as well.
    assert!(run_until(&app, Duration::from_secs(5), || first
        .selection(SelectionKind::Clipboard)
        .is_some()));
    let own = first
        .selection(SelectionKind::Clipboard)
        .expect("own offer");
    let again = app
        .event_loop()
        .block_on(own.receive("text/plain", 1 << 16))
        .expect("loop")
        .expect("receive own");
    assert_eq!(again, b"one client to another");

    // A new selection by the second client takes over: the first is
    // cancelled.
    second
        .set_selection(SelectionKind::Clipboard, SelectionData::text("taken over"))
        .expect("second set");
    assert!(
        run_until(&app, Duration::from_secs(5), || !first
            .owns_selection(SelectionKind::Clipboard)),
        "the first client was not cancelled"
    );
    assert!(second.owns_selection(SelectionKind::Clipboard));
    assert!(run_until(&app, Duration::from_secs(5), || !offer.is_valid()));

    // The primary selection, where the compositor has it.
    if first.supports_primary() {
        first
            .set_selection(SelectionKind::Primary, SelectionData::text("primary text"))
            .expect("set primary");
        let seen = run_until(&app, Duration::from_secs(5), || {
            second.selection(SelectionKind::Primary).is_some()
        });
        println!("primary selection reached the second client: {seen}");
        if seen {
            let offer = second.selection(SelectionKind::Primary).expect("offer");
            let text = app
                .event_loop()
                .block_on(offer.receive("text/plain", 1 << 16))
                .expect("loop")
                .expect("receive primary");
            assert_eq!(text, b"primary text");
        }
    }
}

#[test]
#[ignore = "needs the rig: cargo xtask rig run -- cargo test -p hypertk-svc-wayland --test control_rig -- --ignored --test-threads=1"]
fn text_set_through_the_service_is_pasted_into_a_text_input() {
    let _rig = rig_lock();
    let app = app("hypertk-rig-clipboard-b");
    let window = LayerWindow::new(
        &app,
        LayerWindowOptions {
            layer: Layer::Overlay,
            anchors: Anchors::TOP | Anchors::LEFT,
            size: Size::new(400.0, 60.0),
            keyboard: KeyboardInteractivity::Exclusive,
            namespace: "hypertk-rig-clipboard-b".into(),
            ..LayerWindowOptions::default()
        },
    )
    .expect("layer window");
    let input = TextInput::new();
    input.item.width.set(380.0);
    input.item.height.set(40.0);
    window.add(&input);
    input.item.force_active_focus();
    assert!(
        run_until(&app, Duration::from_secs(10), || window.mapped()),
        "the layer window was never mapped"
    );

    let control =
        DataControl::new(&app.connection(), &app.globals(), &wl_seat(&app)).expect("control");
    control
        .set_selection(
            SelectionKind::Clipboard,
            SelectionData::text("pasted by the service"),
        )
        .expect("set_selection");
    // The rig has no keyboard until a virtual one exists: the window gets
    // keyboard focus, and with it the selection, while the helper waits.
    keyboard(&app, &["wait", "800", "key", "ctrl+v", "wait", "300"]);
    assert!(
        run_until(&app, Duration::from_secs(5), || input.text.get()
            == "pasted by the service"),
        "pasted text: {:?}",
        input.text.get()
    );
    assert!(control.owns_selection(SelectionKind::Clipboard));

    // The other way: the toolkit copies, the service sees the offer.
    keyboard(&app, &["key", "ctrl+a", "key", "ctrl+c", "wait", "300"]);
    assert!(
        run_until(&app, Duration::from_secs(5), || {
            control
                .selection(SelectionKind::Clipboard)
                .is_some_and(|_| !control.owns_selection(SelectionKind::Clipboard))
        }),
        "the toolkit's copy never reached the service (cancelled: {})",
        !control.owns_selection(SelectionKind::Clipboard)
    );
    let offer = control
        .selection(SelectionKind::Clipboard)
        .expect("the toolkit's offer");
    let types = offer.mime_types();
    let mime = ["text/plain;charset=utf-8", "UTF8_STRING", "text/plain"]
        .into_iter()
        .find(|mime| types.iter().any(|offered| offered == mime))
        .unwrap_or_else(|| panic!("no text type among {types:?}"));
    let text = app
        .event_loop()
        .block_on(offer.receive(mime, 1 << 16))
        .expect("loop")
        .expect("receive the toolkit's selection");
    assert_eq!(text, b"pasted by the service");
    window.close();
}

#[test]
#[ignore = "needs the rig: cargo xtask rig run -- cargo test -p hypertk-svc-wayland --test control_rig -- --ignored --test-threads=1"]
fn wl_clipboard_exchanges_selections_with_the_service() {
    let _rig = rig_lock();
    let (Some(wl_copy), Some(wl_paste)) = (path_program("wl-copy"), path_program("wl-paste"))
    else {
        println!("skipped: wl-copy and wl-paste are not installed");
        return;
    };
    let app = app("hypertk-rig-clipboard-c");
    let control =
        DataControl::new(&app.connection(), &app.globals(), &wl_seat(&app)).expect("control");
    let changes = Rc::new(Cell::new(0));
    let _subscription = {
        let changes = changes.clone();
        control.subscribe(move |_| changes.set(changes.get() + 1))
    };

    // wl-copy sets a selection, the service reads it.
    let mut copy = rig_command(&wl_copy)
        .args(["--type", "text/plain", "text from wl-copy"])
        .spawn()
        .expect("wl-copy");
    assert!(
        run_until(&app, Duration::from_secs(10), || control
            .selection(SelectionKind::Clipboard)
            .is_some()),
        "the service never saw wl-copy's selection"
    );
    let offer = control
        .selection(SelectionKind::Clipboard)
        .expect("wl-copy's offer");
    assert!(offer.mime_types().iter().any(|mime| mime == "text/plain"));
    let text = app
        .event_loop()
        .block_on(offer.receive("text/plain", 1 << 16))
        .expect("loop")
        .expect("receive");
    assert_eq!(text, b"text from wl-copy");
    let _ = copy.kill();
    let _ = copy.wait();

    // The service sets a selection, wl-paste reads it.
    control
        .set_selection(
            SelectionKind::Clipboard,
            SelectionData::text("text from the service"),
        )
        .expect("set_selection");
    let mut paste = rig_command(&wl_paste)
        .args(["--no-newline", "--type", "text/plain"])
        .stdout(Stdio::piped())
        .spawn()
        .expect("wl-paste");
    let mut stdout = paste.stdout.take().expect("stdout");
    let reader = std::thread::spawn(move || {
        let mut bytes = Vec::new();
        std::io::Read::read_to_end(&mut stdout, &mut bytes).expect("read wl-paste");
        bytes
    });
    assert!(
        run_until(&app, Duration::from_secs(10), || reader.is_finished()),
        "wl-paste did not finish"
    );
    let bytes = reader.join().expect("reader");
    let _ = paste.wait();
    assert_eq!(bytes, b"text from the service");
}

#[test]
#[ignore = "needs the rig: cargo xtask rig run -- cargo test -p hypertk-svc-wayland --test control_rig -- --ignored --test-threads=1"]
fn gamma_ramps_are_accepted_or_refused_as_the_compositor_reports() {
    let _rig = rig_lock();
    let app = app("hypertk-rig-gamma");
    let screen = first_screen(&app);
    let output = screen.wl_output().expect("the screen's wl_output");
    let manager = GammaManager::new(&app.connection(), &app.globals()).expect("gamma manager");
    let control = manager.control(&output.proxy().expect("output proxy"));
    assert!(
        run_until(&app, Duration::from_secs(5), || control.state()
            != GammaState::Pending),
        "neither gamma_size nor failed arrived"
    );
    match control.state() {
        GammaState::Ready { size } => {
            println!("gamma: ready, ramps of {size} entries");
            assert_eq!(control.size(), Some(size));
            control
                .set(&GammaRamp::from_temperature(size, 4000, 1.0))
                .expect("set a warm ramp");
            // A wrong size is refused locally, whatever the compositor.
            assert!(matches!(
                control.set(&GammaRamp::identity(size + 1)),
                Err(Error::Invalid(_))
            ));
            // The compositor took the file without a protocol error.
            app.connection()
                .roundtrip()
                .expect("roundtrip after set_gamma");
            assert_eq!(control.state(), GammaState::Ready { size });
            control
                .set(&GammaRamp::identity(size))
                .expect("set the identity ramp");
            app.connection()
                .roundtrip()
                .expect("roundtrip after the identity");
        }
        GammaState::Failed => {
            println!("skipped: the nested backend does not do gamma (failed)");
            assert!(matches!(
                control.set(&GammaRamp::identity(256)),
                Err(Error::Failed(_))
            ));
        }
        GammaState::Pending => unreachable!(),
    }
    // Another client asking for the same output while this one holds it is
    // refused (one gamma client per output).
    let other = manager.control(&output.proxy().expect("output proxy"));
    assert!(run_until(&app, Duration::from_secs(5), || other.state()
        != GammaState::Pending));
    println!("a second control on the same output: {:?}", other.state());
    drop(other);
    drop(control);
    app.connection()
        .roundtrip()
        .expect("roundtrip after destroy");
}

#[test]
#[ignore = "needs the rig: cargo xtask rig run -- cargo test -p hypertk-svc-wayland --test control_rig -- --ignored --test-threads=1"]
fn ctm_matrices_are_accepted_without_a_protocol_error() {
    let _rig = rig_lock();
    let app = app("hypertk-rig-ctm");
    let screen = first_screen(&app);
    let output = screen.wl_output().expect("the screen's wl_output");
    let output_proxy = output.proxy().expect("output proxy");
    let ctm = CtmControl::new(&app.connection(), &app.globals()).expect("ctm manager");

    ctm.set(&output_proxy, Ctm::from_temperature(3500))
        .expect("set a warm matrix");
    ctm.commit();
    app.connection()
        .roundtrip()
        .expect("roundtrip after commit");
    // A dimming matrix on top of it.
    ctm.set(
        &output_proxy,
        Ctm::from_temperature(3500).then(Ctm::diagonal(0.5, 0.5, 0.5)),
    )
    .expect("set a dimmed matrix");
    ctm.commit();
    app.connection()
        .roundtrip()
        .expect("roundtrip after the second commit");
    // Invalid matrices never reach the compositor, so the connection lives.
    assert!(matches!(
        ctm.set(&output_proxy, Ctm::diagonal(-1.0, 1.0, 1.0)),
        Err(Error::Invalid(_))
    ));
    ctm.reset(&output_proxy);
    ctm.commit();
    app.connection()
        .roundtrip()
        .expect("roundtrip after the reset");
    println!("ctm: set, commit and reset were accepted by the nested Hyprland");
    // Dropping the manager resets every output.
    drop(ctm);
    app.connection()
        .roundtrip()
        .expect("roundtrip after destroy");
}
