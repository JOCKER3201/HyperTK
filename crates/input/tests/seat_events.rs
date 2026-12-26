// HyperTK integration test, no upstream counterpart.
//
// The seat's event assembly against HyperWM's server core over a
// socketpair (no WAYLAND_DISPLAY, no compositor): a test server announces
// wl_compositor, wl_seat (pointer, keyboard, touch) and
// wp_cursor_shape_manager_v1, then sends a scripted sequence of pointer
// frames (enter, motion, buttons, wheel and finger axis sources, axis stop),
// touch frames (two fingers, shape, cancel) and keyboard events (keymap,
// repeat info, enter, modifiers, a key press that repeats on the loop's
// timer). A watchdog aborts the test if anything hangs.

use std::cell::RefCell;
use std::os::fd::AsRawFd;
use std::os::unix::net::UnixStream;
use std::rc::Rc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::thread;
use std::time::{Duration, Instant};

use hypertk_core::EventLoop;
use hypertk_core::geom::Point;
use hypertk_input::{
    Button, DeviceClass, InputEvent, KeyState, MotionAction, MotionEvent, ScrollSource, Seat,
};
use hypertk_protocols::GlobalList;
use hypertk_protocols::cursor_shape_v1::{
    WP_CURSOR_SHAPE_DEVICE_V1_INTERFACE, WP_CURSOR_SHAPE_MANAGER_V1_INTERFACE,
};
use hypertk_protocols::tablet_v2::{
    ZWP_TABLET_MANAGER_V2_INTERFACE, ZWP_TABLET_SEAT_V2_INTERFACE, ZWP_TABLET_TOOL_V2_INTERFACE,
    ZWP_TABLET_V2_INTERFACE,
};
use hypertk_protocols::wayland::{
    self, WL_KEYBOARD_INTERFACE, WL_POINTER_INTERFACE, WL_SEAT_INTERFACE, WL_TOUCH_INTERFACE,
};
use hypertk_wayland_client::{Connection, Fixed, RawArgument};
use hyperwm_wayland_server::{Display, Global, Resource};

const BTN_LEFT: u32 = 0x110;
const BTN_RIGHT: u32 = 0x111;
const BTN_STYLUS: u32 = 0x14b;

fn watchdog(done: Arc<AtomicBool>) {
    thread::spawn(move || {
        for _ in 0..300 {
            thread::sleep(Duration::from_millis(100));
            if done.load(Ordering::SeqCst) {
                return;
            }
        }
        eprintln!("seat_events: test hung for 30 s");
        std::process::abort();
    });
}

#[derive(Default)]
struct ServerObjects {
    surface: Option<Resource>,
    pointer: Option<Resource>,
    keyboard: Option<Resource>,
    touch: Option<Resource>,
    tablet: Option<Resource>,
    tool: Option<Resource>,
    sent: bool,
}

fn fx(v: f64) -> RawArgument {
    RawArgument::Fixed(Fixed::from_f64(v))
}

fn u(v: u32) -> RawArgument {
    RawArgument::Uint(v)
}

fn i(v: i32) -> RawArgument {
    RawArgument::Int(v)
}

fn send_script(objects: &ServerObjects) {
    let surface = objects.surface.as_ref().expect("surface");
    let s = RawArgument::Object(surface.id());
    let pointer = objects.pointer.as_ref().expect("pointer");
    let keyboard = objects.keyboard.as_ref().expect("keyboard");
    let touch = objects.touch.as_ref().expect("touch");

    // Keyboard: keymap (an fd kept unparsed), repeat 50/s after 30 ms,
    // enter with KEY_A held, Shift, then KEY_A pressed again.
    let keymap =
        rustix::fs::memfd_create("keymap", rustix::fs::MemfdFlags::CLOEXEC).expect("memfd");
    rustix::io::write(&keymap, b"test").expect("write keymap");
    keyboard.post_event(0, vec![u(1), RawArgument::Fd(keymap.as_raw_fd()), u(4)]);
    keyboard.post_event(5, vec![i(50), i(30)]);
    keyboard.post_event(
        1,
        vec![
            u(10),
            s.clone(),
            RawArgument::Array(30u32.to_ne_bytes().to_vec()),
        ],
    );
    keyboard.post_event(4, vec![u(11), u(1), u(0), u(0), u(0)]);
    keyboard.post_event(3, vec![u(12), u(1000), u(30), u(1)]);

    // Pointer frames.
    let frame = || pointer.post_event(5, vec![]);
    pointer.post_event(0, vec![u(20), s.clone(), fx(10.0), fx(20.0)]);
    frame();
    pointer.post_event(2, vec![u(1001), fx(15.0), fx(25.0)]);
    frame();
    pointer.post_event(3, vec![u(21), u(1002), u(BTN_LEFT), u(1)]);
    frame();
    pointer.post_event(2, vec![u(1003), fx(30.0), fx(25.0)]);
    frame();
    pointer.post_event(3, vec![u(22), u(1004), u(BTN_RIGHT), u(1)]);
    frame();
    pointer.post_event(3, vec![u(23), u(1005), u(BTN_RIGHT), u(0)]);
    pointer.post_event(3, vec![u(24), u(1005), u(BTN_LEFT), u(0)]);
    frame();
    // A wheel notch: source wheel, value120 and pixels.
    pointer.post_event(6, vec![u(0)]);
    pointer.post_event(9, vec![u(0), i(120)]);
    pointer.post_event(4, vec![u(1006), u(0), fx(15.0)]);
    frame();
    // Two fingers on a touchpad, natural scrolling.
    pointer.post_event(6, vec![u(1)]);
    pointer.post_event(4, vec![u(1007), u(0), fx(3.5)]);
    pointer.post_event(10, vec![u(0), u(1)]);
    frame();
    pointer.post_event(2, vec![u(1008), fx(31.0), fx(25.0)]);
    frame();
    pointer.post_event(6, vec![u(1)]);
    pointer.post_event(7, vec![u(1009), u(0)]);
    frame();
    pointer.post_event(2, vec![u(1010), fx(32.0), fx(25.0)]);
    frame();

    // Touch frames. The compositor's ids 7 and 71 alias modulo 64; the
    // events carry pointer ids 0 and 1.
    let tframe = || touch.post_event(3, vec![]);
    touch.post_event(
        0,
        vec![u(30), u(2000), s.clone(), i(7), fx(100.0), fx(100.0)],
    );
    tframe();
    touch.post_event(
        0,
        vec![u(31), u(2001), s.clone(), i(71), fx(200.0), fx(100.0)],
    );
    touch.post_event(5, vec![i(71), fx(12.0), fx(10.0)]);
    tframe();
    touch.post_event(2, vec![u(2002), i(7), fx(105.0), fx(100.0)]);
    touch.post_event(2, vec![u(2002), i(71), fx(205.0), fx(100.0)]);
    tframe();
    touch.post_event(1, vec![u(32), u(2003), i(7)]);
    tframe();
    touch.post_event(1, vec![u(33), u(2004), i(71)]);
    tframe();
    touch.post_event(0, vec![u(34), u(2005), s, i(5), fx(1.0), fx(1.0)]);
    tframe();
    touch.post_event(4, vec![]);

    // A pen: proximity with hover distance and tilt, tip down with full
    // pressure, a move at half pressure, the barrel button, tip up,
    // proximity out.
    let tool = objects.tool.as_ref().expect("tool");
    let tablet = objects.tablet.as_ref().expect("tablet");
    let surface_arg = RawArgument::Object(surface.id());
    tool.post_event(
        6,
        vec![u(40), RawArgument::Object(tablet.id()), surface_arg],
    );
    tool.post_event(10, vec![fx(50.0), fx(60.0)]);
    tool.post_event(11, vec![u(0)]);
    tool.post_event(12, vec![u(32768)]);
    tool.post_event(13, vec![fx(10.0), fx(-5.0)]);
    tool.post_event(18, vec![u(3000)]);
    tool.post_event(8, vec![u(41)]);
    tool.post_event(11, vec![u(65535)]);
    tool.post_event(18, vec![u(3001)]);
    tool.post_event(10, vec![fx(55.0), fx(60.0)]);
    tool.post_event(11, vec![u(32768)]);
    tool.post_event(18, vec![u(3002)]);
    tool.post_event(17, vec![u(42), u(BTN_STYLUS), u(1)]);
    tool.post_event(18, vec![u(3003)]);
    tool.post_event(9, vec![]);
    tool.post_event(18, vec![u(3004)]);
    tool.post_event(7, vec![]);
    tool.post_event(18, vec![u(3005)]);
}

fn run_server(socket: UnixStream, stop: Arc<AtomicBool>, shapes: Arc<Mutex<Vec<(u32, u32)>>>) {
    let display = Display::create().expect("display");
    let objects = Rc::new(RefCell::new(ServerObjects::default()));

    let o = objects.clone();
    let _compositor = Global::create(
        &display,
        &wayland::WL_COMPOSITOR_INTERFACE,
        6,
        move |client, version, id| {
            let compositor =
                Resource::create(client, &wayland::WL_COMPOSITOR_INTERFACE, version, id)
                    .expect("compositor");
            let o = o.clone();
            compositor.set_dispatcher(move |resource, opcode, mut args| {
                if opcode == 0 {
                    let id = args.new_id();
                    let client = resource.client().expect("client");
                    let surface = Resource::create(
                        &client,
                        &wayland::WL_SURFACE_INTERFACE,
                        resource.version(),
                        id,
                    )
                    .expect("surface");
                    o.borrow_mut().surface = Some(surface);
                }
            });
        },
    )
    .expect("compositor global");

    let o = objects.clone();
    let _seat = Global::create(
        &display,
        &WL_SEAT_INTERFACE,
        9,
        move |client, version, id| {
            let seat = Resource::create(client, &WL_SEAT_INTERFACE, version, id).expect("seat");
            let o = o.clone();
            seat.set_dispatcher(move |resource, opcode, mut args| {
                let client = resource.client().expect("client");
                let interface = match opcode {
                    0 => &WL_POINTER_INTERFACE,
                    1 => &WL_KEYBOARD_INTERFACE,
                    2 => &WL_TOUCH_INTERFACE,
                    _ => return,
                };
                let id = args.new_id();
                let device =
                    Resource::create(&client, interface, resource.version(), id).expect("device");
                device.set_dispatcher(|resource, opcode, _args| {
                    // release
                    let release = if resource.interface().name == "wl_pointer" {
                        1
                    } else {
                        0
                    };
                    if opcode == release {
                        resource.destroy();
                    }
                });
                let mut o = o.borrow_mut();
                match opcode {
                    0 => o.pointer = Some(device),
                    1 => o.keyboard = Some(device),
                    _ => o.touch = Some(device),
                }
            });
            // capabilities: pointer | keyboard | touch, then the name.
            seat.post_event(0, vec![RawArgument::Uint(7)]);
            seat.post_event(1, vec![RawArgument::Str(Some("seat-test".into()))]);
        },
    )
    .expect("seat global");

    let _shape = Global::create(
        &display,
        &WP_CURSOR_SHAPE_MANAGER_V1_INTERFACE,
        2,
        move |client, version, id| {
            let manager =
                Resource::create(client, &WP_CURSOR_SHAPE_MANAGER_V1_INTERFACE, version, id)
                    .expect("manager");
            let shapes = shapes.clone();
            manager.set_dispatcher(move |resource, opcode, mut args| {
                if opcode == 1 || opcode == 2 {
                    let id = args.new_id();
                    let client = resource.client().expect("client");
                    let device = Resource::create(
                        &client,
                        &WP_CURSOR_SHAPE_DEVICE_V1_INTERFACE,
                        resource.version(),
                        id,
                    )
                    .expect("shape device");
                    let shapes = shapes.clone();
                    device.set_dispatcher(move |_, opcode, mut args| {
                        if opcode == 1 {
                            let serial = args.uint();
                            let shape = args.uint();
                            shapes.lock().expect("shapes").push((serial, shape));
                        }
                    });
                }
            });
        },
    )
    .expect("cursor shape global");

    let o = objects.clone();
    let _tablet = Global::create(
        &display,
        &ZWP_TABLET_MANAGER_V2_INTERFACE,
        1,
        move |client, version, id| {
            let manager = Resource::create(client, &ZWP_TABLET_MANAGER_V2_INTERFACE, version, id)
                .expect("tablet manager");
            let o = o.clone();
            manager.set_dispatcher(move |resource, opcode, mut args| {
                if opcode != 0 {
                    return;
                }
                let id = args.new_id();
                let client = resource.client().expect("client");
                let seat = Resource::create(&client, &ZWP_TABLET_SEAT_V2_INTERFACE, 1, id)
                    .expect("tablet seat");
                let tablet =
                    Resource::create(&client, &ZWP_TABLET_V2_INTERFACE, 1, 0).expect("tablet");
                seat.post_event(0, vec![RawArgument::NewId(tablet.id())]);
                tablet.post_event(3, vec![]);
                let tool =
                    Resource::create(&client, &ZWP_TABLET_TOOL_V2_INTERFACE, 1, 0).expect("tool");
                seat.post_event(1, vec![RawArgument::NewId(tool.id())]);
                // type pen, done
                tool.post_event(0, vec![RawArgument::Uint(0x140)]);
                tool.post_event(4, vec![]);
                let mut o = o.borrow_mut();
                o.tablet = Some(tablet);
                o.tool = Some(tool);
            });
        },
    )
    .expect("tablet global");

    let _client = display.create_client(socket.into()).expect("client");
    let event_loop = display.get_event_loop();
    while !stop.load(Ordering::SeqCst) {
        event_loop.dispatch(5).expect("server dispatch");
        {
            let mut o = objects.borrow_mut();
            if !o.sent
                && o.surface.is_some()
                && o.pointer.is_some()
                && o.keyboard.is_some()
                && o.touch.is_some()
                && o.tool.is_some()
            {
                send_script(&o);
                o.sent = true;
            }
        }
        display.flush_clients();
    }
}

fn motions(events: &[InputEvent], filter: impl Fn(&MotionEvent) -> bool) -> Vec<MotionEvent> {
    events
        .iter()
        .filter_map(|e| match e {
            InputEvent::Motion(m) if filter(m) => Some(m.clone()),
            _ => None,
        })
        .collect()
}

#[test]
fn seat_assembles_frames_against_hyperwm_server() {
    let done = Arc::new(AtomicBool::new(false));
    watchdog(done.clone());
    let (client_socket, server_socket) = UnixStream::pair().expect("socketpair");
    let stop = Arc::new(AtomicBool::new(false));
    let shapes = Arc::new(Mutex::new(Vec::new()));
    let server = {
        let stop = stop.clone();
        let shapes = shapes.clone();
        thread::spawn(move || run_server(server_socket, stop, shapes))
    };

    let event_loop = EventLoop::new().expect("event loop");
    let conn = Connection::connect_to_fd(client_socket.into()).expect("connect");
    let globals = GlobalList::new(&conn).expect("registry");
    let seat = Seat::new(&conn, &globals, &event_loop).expect("seat");
    let events = Rc::new(RefCell::new(Vec::new()));
    {
        let events = events.clone();
        seat.set_handler(move |e| events.borrow_mut().push(e));
    }
    let compositor = wayland::CcWlCompositor::new(
        globals
            .bind(&wayland::WL_COMPOSITOR_INTERFACE, 4..=6)
            .expect("compositor"),
    );
    let surface = wayland::CcWlSurface::new(compositor.send_create_surface().expect("surface"));
    let surface_proxy = surface.proxy().expect("surface proxy");
    conn.roundtrip().expect("roundtrip");
    assert_eq!(seat.name().as_deref(), Some("seat-test"));
    let caps = seat.capabilities();
    assert!(caps.pointer && caps.keyboard && caps.touch && caps.tablet);

    // Dispatch until the pen left proximity (the end of the script).
    let deadline = Instant::now() + Duration::from_secs(10);
    let cancelled = |events: &[InputEvent]| {
        events.iter().any(|e| {
            matches!(e, InputEvent::Motion(m) if m.action == MotionAction::HoverExit
                && m.device == DeviceClass::Stylus)
        })
    };
    while !cancelled(&events.borrow()) {
        assert!(Instant::now() < deadline, "script did not arrive");
        conn.flush().ok();
        conn.dispatch_timeout(Some(Duration::from_millis(50)))
            .expect("dispatch");
    }
    // Key repeat: the press at 1000 ms repeats at 1030 and 1050 (50/s).
    let deadline = Instant::now() + Duration::from_secs(5);
    let repeats = |events: &[InputEvent]| {
        events
            .iter()
            .filter(|e| matches!(e, InputEvent::Key(k) if k.state == KeyState::Repeated))
            .count()
    };
    while repeats(&events.borrow()) < 2 {
        assert!(Instant::now() < deadline, "no key repeat");
        event_loop
            .dispatch(Some(Duration::from_millis(10)))
            .expect("loop dispatch");
    }
    conn.flush().ok();
    conn.roundtrip().expect("roundtrip");

    let events = events.borrow().clone();

    // Keyboard.
    assert!(events.iter().any(|e| matches!(e,
        InputEvent::KeyboardEnter { keys, serial: 10, surface } if keys == &vec![30] && surface == &surface_proxy)));
    assert!(
        events
            .iter()
            .any(|e| matches!(e, InputEvent::Modifiers(m) if m.shift() && !m.ctrl()))
    );
    let keys: Vec<_> = events
        .iter()
        .filter_map(|e| match e {
            InputEvent::Key(k) => Some(k.clone()),
            _ => None,
        })
        .collect();
    assert_eq!(keys[0].state, KeyState::Pressed);
    assert_eq!(keys[0].keycode, 30);
    assert_eq!(keys[0].time, Duration::from_millis(1000));
    assert!(keys[0].modifiers.shift());
    assert_eq!(keys[0].text, None);
    assert_eq!(keys[1].state, KeyState::Repeated);
    assert_eq!(keys[1].time, Duration::from_millis(1030));
    assert_eq!(keys[2].time, Duration::from_millis(1050));
    let info = seat.repeat_info();
    assert_eq!((info.rate, info.delay), (50, Duration::from_millis(30)));
    let (_fd, size) = seat.keymap().expect("keymap kept");
    assert_eq!(size, 4);

    // Pointer.
    let pointer = motions(&events, |m| {
        matches!(m.device, DeviceClass::Mouse | DeviceClass::TouchPad)
    });
    let summary: Vec<_> = pointer.iter().map(|m| (m.action, m.device)).collect();
    use DeviceClass::{Mouse, TouchPad};
    use MotionAction::*;
    assert_eq!(
        summary,
        vec![
            (HoverEnter, Mouse),
            (HoverMove, Mouse),
            (Down, Mouse),
            (Move, Mouse),
            (ButtonPress, Mouse),
            (ButtonRelease, Mouse),
            (Up, Mouse),
            (Scroll, Mouse),
            (Scroll, TouchPad),
            (HoverMove, TouchPad),
            (Scroll, TouchPad),
            (HoverMove, Mouse),
        ]
    );
    assert_eq!(pointer[0].position(), Point::new(10.0, 20.0));
    assert_eq!(pointer[0].surface, surface_proxy);
    assert_eq!(pointer[2].action_button, Some(Button::Primary));
    assert_eq!(pointer[2].serial, 21);
    assert_eq!(pointer[2].down_time, Duration::from_millis(1002));
    assert_eq!(pointer[3].position(), Point::new(30.0, 25.0));
    assert!(pointer[4].buttons.contains(Button::Secondary));
    assert_eq!(pointer[5].action_button, Some(Button::Secondary));
    assert_eq!(pointer[6].action_button, Some(Button::Primary));
    assert!(pointer[6].buttons.is_empty());
    let wheel = pointer[7].scroll.expect("wheel scroll");
    assert_eq!(wheel.source, ScrollSource::Wheel);
    assert_eq!(wheel.value120, (0, 120));
    assert_eq!(wheel.delta, Point::new(0.0, 15.0));
    assert!(!wheel.inverted);
    let finger = pointer[8].scroll.expect("finger scroll");
    assert_eq!(finger.source, ScrollSource::Finger);
    assert_eq!(finger.value120, (0, 0), "pixels only for touchpads");
    assert_eq!(finger.delta, Point::new(0.0, 3.5));
    assert!(finger.inverted);
    assert!(pointer[10].scroll.expect("stop").stop);
    assert_eq!(seat.last_serial(), 41, "the last down: the pen's tip");

    // Touch.
    let touch = motions(&events, |m| m.device == DeviceClass::TouchScreen);
    let summary: Vec<_> = touch
        .iter()
        .map(|m| (m.action, m.action_index, m.pointers.len()))
        .collect();
    assert_eq!(
        summary,
        vec![
            (Down, 0, 1),
            (PointerDown, 1, 2),
            (Move, 0, 2),
            (PointerUp, 0, 2),
            (Up, 0, 1),
            (Down, 0, 1),
            (Cancel, 0, 1),
        ]
    );
    assert_eq!(touch[2].pointers[0].position, Point::new(105.0, 100.0));
    assert_eq!(touch[2].pointers[1].position, Point::new(205.0, 100.0));
    assert_eq!(touch[2].pointers[1].size, 12.0, "shape applied");
    assert_eq!(touch[4].pointers[0].id, 1);
    let ids: Vec<i32> = touch[1].pointers.iter().map(|p| p.id).collect();
    assert_eq!(ids, [0, 1], "small pointer ids, whatever the compositor's");
    assert_eq!(touch[5].pointers[0].id, 0, "id 0 is free again");
    assert_eq!(touch[1].down_time, Duration::from_millis(2000));

    // Tablet tool.
    let pen = motions(&events, |m| m.device == DeviceClass::Stylus);
    let summary: Vec<_> = pen.iter().map(|m| m.action).collect();
    assert_eq!(
        summary,
        vec![HoverEnter, Down, Move, ButtonPress, Up, HoverExit]
    );
    let hover = pen[0].pointers[0];
    assert_eq!(hover.position, Point::new(50.0, 60.0));
    assert!((hover.distance - 32768.0 / 65535.0).abs() < 1e-6);
    assert_eq!(hover.tilt, (10.0, -5.0));
    assert_eq!(pen[0].serial, 40);
    assert_eq!(pen[1].pointers[0].pressure, 1.0, "pressure normalised");
    assert_eq!(pen[1].serial, 41);
    assert!((pen[2].pointers[0].pressure - 32768.0 / 65535.0).abs() < 1e-6);
    assert_eq!(pen[2].position(), Point::new(55.0, 60.0));
    assert_eq!(pen[3].action_button, Some(Button::StylusPrimary));
    assert!(pen[3].buttons.contains(Button::StylusPrimary));
    assert_eq!(pen[4].down_time, Duration::from_millis(3001));

    // Cursor shapes: the default on pointer enter and on proximity in (each
    // with its serial), then the requested one for the pointer.
    seat.set_cursor(hypertk_input::CursorShape::Pointer);
    conn.roundtrip().expect("roundtrip");
    conn.roundtrip().expect("roundtrip");
    assert_eq!(
        *shapes.lock().expect("shapes"),
        vec![(20, 1), (40, 1), (20, 4)]
    );

    stop.store(true, Ordering::SeqCst);
    server.join().expect("server thread");
    done.store(true, Ordering::SeqCst);
}
