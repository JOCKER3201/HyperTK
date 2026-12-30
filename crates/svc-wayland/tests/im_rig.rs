// HyperTK integration test, no upstream counterpart.
//
// The input method and the virtual keyboard against a real compositor, in
// the test rig (labwc headless with HyperWM nested in it, a private bus and
// runtime directory; `cargo xtask rig run --instance input-method -- cargo
// test -p hypertk-svc-wayland --test im_rig -- --ignored --test-threads=1`).
//
// A fixture text client in the test process: an `App` with a
// `ToplevelWindow`; the test binds `zwp_text_input_manager_v3` on the App's
// connection itself (`hypertk::TextInput` does not speak text-input-v3 yet),
// enables it on `enter` with content type (multiline, email), a surrounding
// text and a cursor rectangle, and records `commit_string`,
// `delete_surrounding_text` and `done`; keys through the window's input
// handler. The input method and the virtual keyboard run on a second
// connection of the rig's environment. Expected values come from the
// protocols (input-method-unstable-v2, text-input-unstable-v3,
// virtual-keyboard-unstable-v1), from `linux/input-event-codes.h` for the
// keycodes, and from HyperWM's placement of input popups
// (`managers/input/input_method_popup.rs`, `update_box`: below the cursor rectangle when it fits, the
// rectangle sent relative to the popup).

use std::cell::{Cell, RefCell};
use std::os::fd::AsFd;
use std::path::PathBuf;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::sync::Mutex;
use std::time::{Duration, Instant};

use hypertk::core::geom::Size;
use hypertk::input::{InputEvent, KeyState, Keysym};
use hypertk::{App, AppOptions, ToplevelOptions, ToplevelWindow, WaylandSource};
use hypertk_core::Interest;
use hypertk_core::geom::IRect;
use hypertk_protocols::GlobalList;
use hypertk_protocols::text_input_unstable_v3::{
    CcZwpTextInputManagerV3, CcZwpTextInputV3, ZWP_TEXT_INPUT_MANAGER_V3_INTERFACE,
    ZwpTextInputV3ContentHint, ZwpTextInputV3ContentPurpose,
};
use hypertk_protocols::wayland::{
    CcWlBuffer, CcWlCompositor, CcWlSeat, CcWlShm, CcWlShmPool, CcWlSurface,
    WL_COMPOSITOR_INTERFACE, WL_SEAT_INTERFACE, WL_SHM_INTERFACE, WlShmFormat,
};
use hypertk_svc_wayland::{
    Availability, ContentHint, ContentPurpose, InputMethod, Modifiers, NamedKey, SurroundingText,
    UnavailableReason, VirtualKeyboard,
};
use hypertk_wayland_client::{Connection, Sp};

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

/// Another connection to the compositor, dispatched by `app`'s loop, and
/// its seat.
fn other_connection(app: &App) -> (Connection, GlobalList, Sp<CcWlSeat>) {
    let conn = Connection::connect(None).expect("another connection");
    let globals = GlobalList::new(&conn).expect("registry");
    app.event_loop()
        .add_source(
            conn.get_fd(),
            Interest::READABLE,
            WaylandSource::new(conn.clone()),
        )
        .expect("source")
        .detach();
    let seat = CcWlSeat::new(globals.bind(&WL_SEAT_INTERFACE, 1..=5).expect("seat"));
    conn.roundtrip().expect("roundtrip");
    (conn, globals, seat)
}

/// What the fixture text client received.
#[derive(Default)]
struct TextClient {
    entered: bool,
    commits: Vec<String>,
    deletes: Vec<(u32, u32)>,
    dones: Vec<u32>,
}

/// A key the window received.
#[derive(Clone, Debug)]
struct Key {
    keycode: u32,
    keysym: Keysym,
    shift: bool,
    ctrl: bool,
}

/// The cursor rectangle the text client sets (surface coordinates).
const CURSOR: IRect = IRect {
    x: 10,
    y: 20,
    width: 2,
    height: 18,
};

/// An opaque 40×20 buffer for a popup surface, with the `wl_shm` and the
/// pool it comes from (kept alive with it: dropping the last handle of a
/// `wl_shm` bound at version 1 would send `release`, which needs version 2).
fn popup_buffer(globals: &GlobalList) -> (Sp<CcWlShm>, Sp<CcWlShmPool>, Sp<CcWlBuffer>) {
    let (width, height) = (40, 20);
    let stride = width * 4;
    let size = stride * height;
    let shm = CcWlShm::new(globals.bind(&WL_SHM_INTERFACE, 1..=1).expect("wl_shm"));
    let fd =
        rustix::fs::memfd_create("im-rig-popup", rustix::fs::MemfdFlags::CLOEXEC).expect("memfd");
    let pixels: Vec<u8> = (0..width * height)
        .flat_map(|_| 0xffff_00ffu32.to_le_bytes())
        .collect();
    let mut written = 0;
    while written < pixels.len() {
        written += rustix::io::pwrite(&fd, &pixels[written..], written as u64).expect("pwrite");
    }
    let pool = CcWlShmPool::new(shm.send_create_pool(fd.as_fd(), size).expect("pool"));
    let buffer = CcWlBuffer::new(
        pool.send_create_buffer(0, width, height, stride, WlShmFormat::ARGB8888)
            .expect("buffer"),
    );
    (shm, pool, buffer)
}

/// A program of `PATH`, if there is one.
fn program(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// A child with only the rig's client variables.
fn rig_command(program: &PathBuf) -> Command {
    let mut command = Command::new(program);
    command.env_clear();
    for key in [
        "PATH",
        "HOME",
        "XDG_RUNTIME_DIR",
        "WAYLAND_DISPLAY",
        "HYPERWM_INSTANCE_SIGNATURE",
    ] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    command.stdin(Stdio::null());
    command
}

/// The layout position (`at`) of the client with `class` in `hyperctl
/// clients -j`.
fn window_position(hyperctl: &PathBuf, class: &str) -> (i32, i32) {
    let output = rig_command(hyperctl)
        .args(["clients", "-j"])
        .output()
        .expect("hyperctl");
    assert!(output.status.success(), "hyperctl clients -j");
    let json = String::from_utf8_lossy(&output.stdout);
    // The top-level objects of the array (strings hold no braces here).
    let mut objects = Vec::new();
    let (mut depth, mut start) = (0, 0);
    for (index, c) in json.char_indices() {
        match c {
            '{' => {
                if depth == 0 {
                    start = index;
                }
                depth += 1;
            }
            '}' => {
                depth -= 1;
                if depth == 0 {
                    objects.push(&json[start..=index]);
                }
            }
            _ => {}
        }
    }
    let client = objects
        .into_iter()
        .find(|object| object.contains(&format!("\"class\": \"{class}\"")))
        .unwrap_or_else(|| panic!("no client of class {class}: {json}"));
    let json = client;
    let at = json
        .find("\"at\":")
        .unwrap_or_else(|| panic!("no position: {json}"));
    let open = json[at..].find('[').expect("[") + at;
    let close = json[open..].find(']').expect("]") + open;
    let values: Vec<i32> = json[open + 1..close]
        .split(',')
        .map(|value| value.trim().parse().expect("coordinate"))
        .collect();
    (values[0], values[1])
}

/// The RGB pixels of a layout region (`grim -t ppm -g REGION -`).
fn grab(grim: &PathBuf, region: &str) -> Vec<[u8; 3]> {
    let output = rig_command(grim)
        .args(["-t", "ppm", "-g", region, "-"])
        .output()
        .expect("grim");
    if !output.status.success() {
        return Vec::new();
    }
    let data = output.stdout;
    // A binary PPM: P6, width, height, maxval 255, then the pixels.
    let mut fields = Vec::new();
    let mut i = 0;
    while fields.len() < 4 && i < data.len() {
        while i < data.len() && data[i].is_ascii_whitespace() {
            i += 1;
        }
        let start = i;
        while i < data.len() && !data[i].is_ascii_whitespace() {
            i += 1;
        }
        fields.push(String::from_utf8_lossy(&data[start..i]).into_owned());
    }
    i += 1;
    if fields.len() < 4 || fields[0] != "P6" || i > data.len() {
        return Vec::new();
    }
    let (pixels, _) = data[i..].as_chunks::<3>();
    pixels.to_vec()
}

#[test]
#[ignore = "needs the rig: cargo xtask rig run --instance input-method -- cargo test -p hypertk-svc-wayland --test im_rig -- --ignored --test-threads=1"]
fn text_and_keys_reach_a_text_client() {
    let _rig = rig_lock();
    let app = app("hypertk-rig-input-method");

    // The input method and the virtual keyboard on their own connection.
    let (conn, globals, seat) = other_connection(&app);
    let input_method = InputMethod::new(&conn, &globals, &seat).expect("input method");
    let keyboard = VirtualKeyboard::new(&conn, &globals, &seat).expect("virtual keyboard");
    conn.roundtrip().expect("roundtrip");
    assert_eq!(input_method.availability(), Availability::Available);
    assert!(keyboard.is_available());

    // The fixture text client.
    let client = Rc::new(RefCell::new(TextClient::default()));
    let manager = CcZwpTextInputManagerV3::new(
        app.globals()
            .bind(&ZWP_TEXT_INPUT_MANAGER_V3_INTERFACE, 1..=1)
            .expect("text input manager"),
    );
    let app_seat = app.seat().wl_seat().expect("the app's seat");
    let text_input =
        CcZwpTextInputV3::new(manager.send_get_text_input(&app_seat).expect("text input"));
    {
        let client = client.clone();
        let conn = app.connection();
        text_input.set_enter(move |text_input, _surface| {
            text_input.send_enable();
            text_input.send_set_content_type(
                ZwpTextInputV3ContentHint(ContentHint::MULTILINE.0),
                ZwpTextInputV3ContentPurpose(ContentPurpose::EMAIL.0),
            );
            text_input.send_set_surrounding_text("hello", 5, 5);
            text_input.send_set_cursor_rectangle(CURSOR.x, CURSOR.y, CURSOR.width, CURSOR.height);
            text_input.send_commit();
            let _ = conn.flush();
            client.borrow_mut().entered = true;
        });
    }
    {
        let client = client.clone();
        text_input.set_commit_string(move |_, text| {
            client
                .borrow_mut()
                .commits
                .push(text.unwrap_or_default().to_owned());
        });
    }
    {
        let client = client.clone();
        text_input.set_delete_surrounding_text(move |_, before, after| {
            client.borrow_mut().deletes.push((before, after));
        });
    }
    {
        let client = client.clone();
        text_input.set_done(move |_, serial| client.borrow_mut().dones.push(serial));
    }

    let window = ToplevelWindow::new(
        &app,
        ToplevelOptions {
            title: "HyperTK input method test".into(),
            app_id: "org.example.hypertk-input-method".into(),
            size: Size::new(400.0, 300.0),
            ..ToplevelOptions::default()
        },
    )
    .expect("toplevel");
    let keys: Rc<RefCell<Vec<Key>>> = Rc::new(RefCell::new(Vec::new()));
    let _input = {
        let keys = keys.clone();
        window.window().on_input(move |_, event| {
            if let InputEvent::Key(key) = event
                && key.state == KeyState::Pressed
            {
                keys.borrow_mut().push(Key {
                    keycode: key.keycode,
                    keysym: key.keysym,
                    shift: key.modifiers.shift(),
                    ctrl: key.modifiers.ctrl(),
                });
            }
        })
    };
    let frames = Rc::new(Cell::new(0u32));
    let _frames = {
        let frames = frames.clone();
        window
            .window()
            .on_frame(move |_, _| frames.set(frames.get() + 1))
    };
    assert!(
        run_until(&app, Duration::from_secs(10), || window.window().mapped()
            && frames.get() > 0
            && client.borrow().entered),
        "the window did not map or take the keyboard focus"
    );

    // The text input's activation reaches the input method.
    assert!(
        run_until(&app, Duration::from_secs(5), || input_method.is_active()),
        "the input method was not activated"
    );
    let state = input_method.state();
    println!("input method state: {state:?}");
    assert_eq!(state.content_purpose, ContentPurpose::EMAIL);
    assert_eq!(state.content_hint, ContentHint::MULTILINE);
    assert_eq!(
        state.surrounding_text,
        Some(SurroundingText {
            text: "hello".to_owned(),
            cursor: 5,
            anchor: 5,
        })
    );
    assert!(state.serial >= 1);

    // Committed text.
    input_method.commit_text("zażółć").expect("commit_text");
    assert!(
        run_until(&app, Duration::from_secs(5), || client
            .borrow()
            .commits
            .contains(&"zażółć".to_owned())),
        "the text client got no commit_string"
    );
    let dones = client.borrow().dones.len();
    input_method
        .delete_surrounding_text(2, 0)
        .expect("delete_surrounding_text");
    input_method.commit().expect("commit");
    assert!(
        run_until(&app, Duration::from_secs(5), || client
            .borrow()
            .deletes
            .contains(&(2, 0))
            && client.borrow().dones.len() > dones),
        "the text client got no delete_surrounding_text"
    );

    // Keys of the virtual keyboard.
    keyboard.type_text("ab").expect("type_text");
    assert!(
        run_until(&app, Duration::from_secs(5), || keys.borrow().len() >= 2),
        "no keys reached the window"
    );
    let typed: Vec<Keysym> = keys.borrow().iter().map(|key| key.keysym).collect();
    assert_eq!(
        typed,
        [Keysym::from_char('a'), Keysym::from_char('b')],
        "{:?}",
        keys.borrow()
    );
    // Code points outside Latin-1 (Unicode keysyms) and a shortcut on its
    // US key (46 = KEY_C).
    keys.borrow_mut().clear();
    keyboard.type_text("żł").expect("type_text");
    keyboard
        .type_with_modifiers("c", Modifiers::CONTROL)
        .expect("Ctrl+C");
    assert!(run_until(&app, Duration::from_secs(5), || keys
        .borrow()
        .len()
        >= 3));
    let typed: Vec<(u32, Keysym, bool)> = keys
        .borrow()
        .iter()
        .map(|key| (key.keycode, key.keysym, key.ctrl))
        .collect();
    // Unicode keysyms (0x01000000 + code point), which decode to the text.
    assert_eq!(
        typed[0].1,
        Keysym(0x0100_0000 + u32::from('ż')),
        "{typed:?}"
    );
    assert_eq!(
        typed[1].1,
        Keysym(0x0100_0000 + u32::from('ł')),
        "{typed:?}"
    );
    assert_eq!(typed[0].1.to_char(), Some('ż'));
    assert_eq!(typed[1].1.to_char(), Some('ł'));
    assert!(!typed[0].2 && !typed[1].2);
    assert_eq!(typed[2], (46, Keysym::from_char('c'), true));
    keys.borrow_mut().clear();
    keyboard.key(NamedKey::Return).expect("Return");
    assert!(run_until(&app, Duration::from_secs(5), || !keys
        .borrow()
        .is_empty()));
    let key = keys.borrow()[0].clone();
    assert_eq!(key.keycode, 28, "Return on KEY_ENTER");
    assert_eq!(key.keysym, Keysym::from_name("Return").expect("Return"));
    keys.borrow_mut().clear();
    keyboard
        .key_with_modifiers(NamedKey::Left, Modifiers::SHIFT)
        .expect("Shift+Left");
    assert!(run_until(&app, Duration::from_secs(5), || !keys
        .borrow()
        .is_empty()));
    let key = keys.borrow()[0].clone();
    assert_eq!(key.keycode, 105, "Left on KEY_LEFT");
    assert_eq!(key.keysym, Keysym::from_name("Left").expect("Left"));
    assert!(key.shift, "Shift held: {key:?}");

    // A popup is placed at the cursor rectangle: below it, the rectangle
    // told relative to the popup.
    let compositor = CcWlCompositor::new(
        globals
            .bind(&WL_COMPOSITOR_INTERFACE, 4..=6)
            .expect("compositor"),
    );
    let surface = CcWlSurface::new(compositor.send_create_surface().expect("surface"));
    let popup = input_method.popup_surface(&surface).expect("popup");
    let (_shm, _pool, buffer) = popup_buffer(&globals);
    surface.send_attach(Some(&buffer), 0, 0);
    surface.send_damage_buffer(0, 0, 40, 20);
    surface.send_commit();
    conn.flush().expect("flush");
    let expected = IRect {
        x: 0,
        y: -CURSOR.height,
        width: CURSOR.width,
        height: CURSOR.height,
    };
    assert!(
        run_until(&app, Duration::from_secs(5), || popup
            .text_input_rectangle()
            .is_some()),
        "the popup got no text_input_rectangle"
    );
    assert!(
        run_until(&app, Duration::from_secs(2), || popup
            .text_input_rectangle()
            == Some(expected)),
        "rectangle {:?}, expected {expected:?}",
        popup.text_input_rectangle()
    );
    assert!(popup.is_alive());
    // On screen: the popup's pixels right below the cursor rectangle, at the
    // window's position (`hyperctl clients -j`) plus the rectangle.
    match (program("grim"), program("hyperctl")) {
        (Some(grim), Some(hyperctl)) => {
            let (x, y) = window_position(&hyperctl, "org.example.hypertk-input-method");
            // A 10×6 area inside the 40×20 popup below the cursor.
            let region = format!(
                "{},{} 10x6",
                x + CURSOR.x + 15,
                y + CURSOR.y + CURSOR.height + 7
            );
            let placed = run_until(&app, Duration::from_secs(3), || {
                let pixels = grab(&grim, &region);
                !pixels.is_empty()
                    && pixels
                        .iter()
                        .all(|[r, g, b]| *r > 200 && *g < 60 && *b > 200)
            });
            assert!(
                placed,
                "the popup is not below the cursor rectangle (region {region}: {:?})",
                &grab(&grim, &region)[..4]
            );
        }
        _ => println!("skipped: the screenshot check needs grim and hyperctl"),
    }

    // A second input method on a third connection is refused while the
    // first runs.
    let (third, third_globals, third_seat) = other_connection(&app);
    let second = InputMethod::new(&third, &third_globals, &third_seat).expect("second");
    assert!(
        run_until(&app, Duration::from_secs(5), || second.availability()
            == Availability::Unavailable(UnavailableReason::Taken)),
        "the second input method was not refused: {:?}",
        second.availability()
    );
    assert_eq!(input_method.availability(), Availability::Available);
    assert!(input_method.is_active());

    drop(popup);
    drop(second);
    drop(keyboard);
    drop(input_method);
    let _ = conn.roundtrip();
    let _ = third.roundtrip();
    window.window().close();
    app.connection().roundtrip().expect("roundtrip");
}
