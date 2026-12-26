// HyperTK integration test, no upstream counterpart.
//
// Group D in the test rig (labwc headless with Hyprland nested in it;
// `cargo xtask rig run -- cargo test -p hypertk --test tk_text_rig --
// --ignored`): a layer window with exclusive keyboard interactivity holds
// a focused `TextInput`; `hypertk-keyboard` types into it through
// `zwp_virtual_keyboard_v1`, so the text travels the whole path: the
// virtual keyboard's keymap (xkeyboard-config's `us` and `pl`, compiled by
// hyperwm-xkb in the helper), Hyprland forwarding it as
// `wl_keyboard.keymap`, the seat compiling it again, keysyms and text,
// AltGr levels, key bindings, then the clipboard through Hyprland's data
// device (copy and paste within the field).
//
// `hypertk-keyboard`: `$HYPERTK_KEYBOARD`, else found in the target
// directory above the test binary (build it first with `cargo build -p
// hypertk-demo --bin hypertk-keyboard`).

use std::ffi::OsString;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use hypertk::core::geom::Size;
use hypertk::{
    Anchors, App, AppOptions, KeyboardInteractivity, Layer, LayerWindow, LayerWindowOptions,
    TextInput,
};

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

/// `hypertk-keyboard` from `$HYPERTK_KEYBOARD` or the target directory
/// (any ancestor of the test binary, or its `debug` directory).
fn keyboard_program() -> PathBuf {
    if let Some(path) = std::env::var_os("HYPERTK_KEYBOARD").filter(|p| !p.is_empty()) {
        return PathBuf::from(path);
    }
    let exe = std::env::current_exe().expect("test binary");
    exe.ancestors()
        .skip(1)
        .flat_map(|dir| {
            [
                dir.join("hypertk-keyboard"),
                dir.join("debug").join("hypertk-keyboard"),
            ]
        })
        .find(|candidate| candidate.is_file())
        .expect("hypertk-keyboard: build it with cargo build -p hypertk-demo --bin hypertk-keyboard, or set HYPERTK_KEYBOARD")
}

/// A child with only the rig's client variables.
fn rig_command(program: impl Into<OsString>) -> Command {
    let mut command = Command::new(program.into());
    command.env_clear();
    for key in ["PATH", "HOME", "XDG_RUNTIME_DIR", "WAYLAND_DISPLAY"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    command.stdin(Stdio::null());
    command
}

/// Runs `hypertk-keyboard` with `args` while dispatching the app.
fn keyboard(app: &App, args: &[&str]) {
    let mut child = rig_command(keyboard_program())
        .args(args)
        .spawn()
        .expect("starting hypertk-keyboard");
    let mut status = None;
    let finished = run_until(app, Duration::from_secs(20), || {
        status = child.try_wait().expect("hypertk-keyboard status");
        status.is_some()
    });
    if !finished {
        let _ = child.kill();
        let _ = child.wait();
        panic!("hypertk-keyboard {args:?} did not finish");
    }
    let status = status.expect("status");
    assert!(status.success(), "hypertk-keyboard {args:?}: {status}");
}

#[test]
#[ignore = "needs the rig: cargo xtask rig run -- cargo test -p hypertk --test tk_text_rig -- --ignored"]
fn typing_into_a_text_input() {
    let app = app("hypertk-rig-text");
    let window = LayerWindow::new(
        &app,
        LayerWindowOptions {
            layer: Layer::Overlay,
            anchors: Anchors::TOP | Anchors::LEFT,
            size: Size::new(400.0, 60.0),
            keyboard: KeyboardInteractivity::Exclusive,
            namespace: "hypertk-rig-text".into(),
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
    // The rig has no keyboard until a virtual one exists: the seat gains
    // its keyboard and the window keyboard focus while the helper waits.
    keyboard(&app, &["wait", "500", "type", "Hello, World 42!"]);
    assert!(window.active(), "the layer window got keyboard focus");
    assert!(input.item.active_focus().get());
    assert!(
        run_until(&app, Duration::from_secs(5), || input.text.get()
            == "Hello, World 42!"),
        "typed text: {:?}",
        input.text.get()
    );
    assert_eq!(
        app.seat().keyboard_layout().as_deref(),
        Some("English (US)"),
        "the virtual keyboard's keymap reached the seat"
    );
    keyboard(
        &app,
        &[
            "key",
            "BackSpace",
            "key",
            "ctrl+BackSpace",
            "key",
            "Home",
            "key",
            "Delete",
        ],
    );
    assert!(
        run_until(&app, Duration::from_secs(5), || input.text.get()
            == "ello, World "),
        "after the bindings: {:?}",
        input.text.get()
    );

    // pl: AltGr letters (level 3 on Mod5).
    keyboard(&app, &["--layout", "pl", "key", "End", "type", "zażółć"]);
    assert!(
        run_until(&app, Duration::from_secs(5), || input.text.get()
            == "ello, World zażółć"),
        "Polish text: {:?}",
        input.text.get()
    );
    assert_eq!(app.seat().keyboard_layout().as_deref(), Some("Polish"));

    // Clipboard through the compositor: select all, copy, paste at the end.
    keyboard(
        &app,
        &[
            "key", "ctrl+a", "key", "ctrl+c", "key", "End", "key", "ctrl+v",
        ],
    );
    assert!(
        run_until(&app, Duration::from_secs(5), || input.text.get()
            == "ello, World zażółćello, World zażółć"),
        "after copy and paste: {:?}",
        input.text.get()
    );
    assert!(
        app.clipboard()
            .owns(hypertk::input::SelectionKind::Clipboard)
    );
    window.close();
}
