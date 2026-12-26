// Ported from libevdev 1.13.7 (MIT):
//   test/test-libevdev-events.c
// See LICENSES/libevdev-MIT.txt.
//
// PORT: uinput devices are hypertk-evdev SimDevices (see tests/common/mod.rs); pipes are real pipes.
// PORT: `libevdev_next_event` returns `Result<(ReadStatus, InputEvent), Errno>`; where upstream reads `ev` after a call that left it untouched, the last returned event is kept.

mod common;

use std::os::fd::AsRawFd;

use common::*;
use hypertk_evdev::*;

const NONE: InputEvent = InputEvent {
    input_event_sec: 0,
    input_event_usec: 0,
    type_: 0,
    code: 0,
    value: 0,
};

/// One `libevdev_next_event` call as upstream writes it: the status (or
/// negative errno) and the event, which keeps its previous value on error.
fn next(dev: &mut Evdev, flags: ReadFlag, ev: &mut InputEvent) -> i32 {
    match dev.next_event(flags) {
        Ok((status, e)) => {
            if flags.0 & ReadFlag::FORCE_SYNC.0 == 0 {
                *ev = e;
            }
            status as i32
        }
        Err(e) => -e.raw_os_error(),
    }
}

const SUCCESS: i32 = ReadStatus::Success as i32;
const SYNC: i32 = ReadStatus::Sync as i32;

fn eagain() -> i32 {
    -Errno::AGAIN.raw_os_error()
}

#[test]
fn test_next_event() {
    let _guard = lock();
    let mut ev = NONE;

    let (uidev, mut dev) =
        test_create_device(&[(EV_REL, REL_X), (EV_REL, REL_Y), (EV_KEY, BTN_LEFT)]);

    let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
    assert_eq!(rc, eagain());

    uidev.event(EV_KEY, BTN_LEFT, 1);
    uidev.event(EV_SYN, SYN_REPORT, 0);
    let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
    assert_eq!(rc, SUCCESS);
    assert_event(&ev, EV_KEY, BTN_LEFT, 1);

    drop(dev);
    drop(uidev);
}

#[test]
fn test_next_event_invalid_fd() {
    let _guard = lock();
    let mut ev = NONE;

    set_log_function(Some(test_logfunc_ignore_error()));

    let mut dev = Evdev::new();
    let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
    assert_eq!(rc, -Errno::BADF.raw_os_error());
    drop(dev);

    let (uidev, mut dev) =
        test_create_device(&[(EV_REL, REL_X), (EV_REL, REL_Y), (EV_KEY, BTN_LEFT)]);

    // invalid (missing) flag
    let rc = next(&mut dev, ReadFlag(0x10), &mut ev);
    assert_eq!(rc, -Errno::INVAL.raw_os_error());

    // set an invalid fd
    // SAFETY: a negative fd is only stored.
    let rc = unsafe { dev.change_fd(-3) };
    assert_eq!(rc, Ok(()));
    let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
    assert_eq!(rc, -Errno::BADF.raw_os_error());

    set_log_function(Some(test_logfunc_abort_on_error()));

    drop(dev);
    drop(uidev);
}

#[test]
fn test_next_event_blocking() {
    let _guard = lock();
    let mut ev = NONE;

    let (uidev, mut dev) =
        test_create_device(&[(EV_REL, REL_X), (EV_REL, REL_Y), (EV_KEY, BTN_LEFT)]);

    let fd = dev.get_fd();
    let flags =
        rustix::fs::fcntl_getfl(borrow(fd)).expect("F_GETFL") & !rustix::fs::OFlags::NONBLOCK;
    let rc = rustix::fs::fcntl_setfl(borrow(fd), flags);
    assert_eq!(rc, Ok(()));

    uidev.event(EV_KEY, BTN_LEFT, 1);
    uidev.event(EV_SYN, SYN_REPORT, 0);
    let rc = next(&mut dev, ReadFlag::BLOCKING, &mut ev);
    assert_eq!(rc, SUCCESS);
    assert_event(&ev, EV_KEY, BTN_LEFT, 1);

    drop(dev);
    drop(uidev);
}

#[test]
fn test_syn_dropped_event() {
    let _guard = lock();
    let mut ev = NONE;

    let (uidev, mut dev) = test_create_device(&[
        (EV_SYN, SYN_REPORT),
        (EV_SYN, SYN_DROPPED),
        (EV_REL, REL_X),
        (EV_REL, REL_Y),
        (EV_KEY, BTN_LEFT),
    ]);

    // This is a bit complicated:
    // we can't get SYN_DROPPED through uinput, so we push two events down
    // uinput, and process those. Then write a SYN_DROPPED on a pipe,
    // switch the fd and read one event off the wire. Switch back, so
    // that when we do read off the SYN_DROPPED we have the fd back on
    // the device and the ioctls work.
    uidev.event(EV_KEY, BTN_LEFT, 1);
    uidev.event(EV_SYN, SYN_REPORT, 0);
    let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
    assert_eq!(rc, SUCCESS);
    assert_event(&ev, EV_KEY, BTN_LEFT, 1);

    let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
    assert_eq!(rc, SUCCESS);
    assert_event(&ev, EV_SYN, SYN_REPORT, 0);

    let (pipe_r, pipe_w) = pipe_nonblock();

    // SAFETY: the pipe outlives the device's use of it.
    let _ = unsafe { dev.change_fd(pipe_r.as_raw_fd()) };
    ev.type_ = EV_SYN;
    ev.code = SYN_DROPPED;
    ev.value = 0;
    let rc = write_events(&pipe_w, &[ev]);
    assert_eq!(rc, input_event_size());

    let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
    assert_eq!(rc, SYNC);
    assert_event(&ev, EV_SYN, SYN_DROPPED, 0);

    // SAFETY: `uidev` owns the fd and outlives `dev`.
    let _ = unsafe { dev.change_fd(uidev.get_fd()) };
    // only check for the rc, nothing actually changed on the device

    drop(dev);
    drop(uidev);

    drop(pipe_r);
    drop(pipe_w);
}

#[test]
fn test_event_type_filtered() {
    let _guard = lock();
    let mut ev = NONE;

    let (uidev, mut dev) =
        test_create_device(&[(EV_REL, REL_X), (EV_REL, REL_Y), (EV_KEY, BTN_LEFT)]);

    let _ = dev.disable_event_type(EV_REL);

    let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
    assert_eq!(rc, eagain());

    uidev.event(EV_REL, REL_X, 1);
    uidev.event(EV_KEY, REL_Y, 1);
    uidev.event(EV_SYN, SYN_REPORT, 0);
    let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
    assert_eq!(rc, SUCCESS);
    assert_event(&ev, EV_SYN, SYN_REPORT, 0);

    let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
    assert_eq!(rc, eagain());

    drop(dev);
    drop(uidev);
}

#[test]
fn test_event_code_filtered() {
    let _guard = lock();
    let mut ev = NONE;

    let (uidev, mut dev) =
        test_create_device(&[(EV_REL, REL_X), (EV_REL, REL_Y), (EV_KEY, BTN_LEFT)]);

    let _ = dev.disable_event_code(EV_REL, REL_X);

    let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
    assert_eq!(rc, eagain());

    uidev.event(EV_REL, REL_X, 1);
    uidev.event(EV_REL, REL_Y, 1);
    uidev.event(EV_SYN, SYN_REPORT, 0);
    let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
    assert_eq!(rc, SUCCESS);
    assert_event(&ev, EV_REL, REL_Y, 1);

    let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
    assert_eq!(rc, SUCCESS);
    assert_event(&ev, EV_SYN, SYN_REPORT, 0);

    let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
    assert_eq!(rc, eagain());

    drop(dev);
    drop(uidev);
}

#[test]
fn test_has_event_pending() {
    let _guard = lock();
    let mut ev = NONE;

    let (uidev, mut dev) =
        test_create_device(&[(EV_REL, REL_X), (EV_REL, REL_Y), (EV_KEY, BTN_LEFT)]);

    assert_eq!(dev.has_event_pending(), Ok(false));

    uidev.event(EV_REL, REL_X, 1);
    uidev.event(EV_REL, REL_Y, 1);
    uidev.event(EV_SYN, SYN_REPORT, 0);

    assert_eq!(dev.has_event_pending(), Ok(true));

    next(&mut dev, ReadFlag::NORMAL, &mut ev);

    assert_eq!(dev.has_event_pending(), Ok(true));

    while next(&mut dev, ReadFlag::NORMAL, &mut ev) != eagain() {}

    assert_eq!(dev.has_event_pending(), Ok(false));

    // SAFETY: a negative fd is only stored.
    let _ = unsafe { dev.change_fd(-1) };
    assert_eq!(dev.has_event_pending(), Err(Errno::BADF));

    drop(dev);
    drop(uidev);
}

#[test]
fn test_has_event_pending_invalid_fd() {
    let _guard = lock();

    set_log_function(Some(test_logfunc_ignore_error()));

    let dev = Evdev::new();
    let rc = dev.has_event_pending();
    assert_eq!(rc, Err(Errno::BADF));

    set_log_function(Some(test_logfunc_abort_on_error()));

    drop(dev);
}

#[test]
fn test_syn_delta_button() {
    let _guard = lock();
    let mut ev = NONE;

    let (uidev, mut dev) = test_create_device(&[
        (EV_SYN, SYN_REPORT),
        (EV_SYN, SYN_DROPPED),
        (EV_REL, REL_X),
        (EV_REL, REL_Y),
        (EV_KEY, BTN_LEFT),
        (EV_KEY, BTN_MIDDLE),
        (EV_KEY, BTN_RIGHT),
        (EV_KEY, KEY_MAX),
    ]);

    uidev.event(EV_KEY, BTN_LEFT, 1);
    uidev.event(EV_KEY, BTN_RIGHT, 1);
    uidev.event(EV_KEY, KEY_MAX, 1);
    uidev.event(EV_SYN, SYN_REPORT, 0);
    let rc = next(&mut dev, ReadFlag::FORCE_SYNC, &mut ev);
    assert_eq!(rc, SYNC);

    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, SYNC);
    assert_event(&ev, EV_KEY, BTN_LEFT, 1);
    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, SYNC);
    assert_event(&ev, EV_KEY, BTN_RIGHT, 1);
    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, SYNC);
    assert_event(&ev, EV_KEY, KEY_MAX, 1);
    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, SYNC);
    assert_event(&ev, EV_SYN, SYN_REPORT, 0);
    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, eagain());

    assert!(dev.get_event_value(EV_KEY, BTN_LEFT) != 0);
    assert!(dev.get_event_value(EV_KEY, BTN_RIGHT) != 0);
    assert!(dev.get_event_value(EV_KEY, BTN_MIDDLE) == 0);
    assert!(dev.get_event_value(EV_KEY, KEY_MAX) != 0);

    drop(uidev);
    drop(dev);
}

#[test]
fn test_syn_delta_abs() {
    let _guard = lock();
    let mut ev = NONE;
    let abs = [
        abs(ABS_X, 0, 1000),
        abs(ABS_Y, 0, 1000),
        abs(ABS_MAX, 0, 1000),
    ];

    let (uidev, mut dev) = test_create_abs_device(
        &abs,
        &[
            (EV_SYN, SYN_REPORT),
            (EV_SYN, SYN_DROPPED),
            (EV_KEY, BTN_LEFT),
            (EV_KEY, BTN_MIDDLE),
            (EV_KEY, BTN_RIGHT),
        ],
    );

    uidev.event(EV_ABS, ABS_X, 100);
    uidev.event(EV_ABS, ABS_Y, 500);
    uidev.event(EV_ABS, ABS_MAX, 700);
    uidev.event(EV_SYN, SYN_REPORT, 0);
    let rc = next(&mut dev, ReadFlag::FORCE_SYNC, &mut ev);
    assert_eq!(rc, SYNC);

    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, SYNC);
    assert_event(&ev, EV_ABS, ABS_X, 100);
    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, SYNC);
    assert_event(&ev, EV_ABS, ABS_Y, 500);
    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, SYNC);
    assert_eq!(ev.type_, EV_ABS);
    assert_eq!(ev.code, ABS_MAX);
    assert_eq!(ev.value, 700);
    assert_event(&ev, EV_ABS, ABS_MAX, 700);
    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, SYNC);
    assert_event(&ev, EV_SYN, SYN_REPORT, 0);
    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, eagain());

    drop(uidev);
    drop(dev);
}

fn mt_abs_2_slots() -> [InputAbsinfo; 6] {
    [
        abs(ABS_X, 0, 1000),
        abs(ABS_Y, 0, 1000),
        abs(ABS_MT_POSITION_X, 0, 1000),
        abs(ABS_MT_POSITION_Y, 0, 1000),
        abs(ABS_MT_SLOT, 0, 1),
        abs(ABS_MT_TRACKING_ID, -1, 2),
    ]
}

#[test]
fn test_syn_delta_mt() {
    let _guard = lock();
    let mut ev = NONE;
    let abs = mt_abs_2_slots();

    let (uidev, mut dev) = test_create_abs_device(&abs, &[(EV_SYN, SYN_REPORT)]);

    uidev.event_multiple(&[
        (EV_ABS, ABS_MT_SLOT, 0),
        (EV_ABS, ABS_X, 100),
        (EV_ABS, ABS_Y, 500),
        (EV_ABS, ABS_MT_POSITION_X, 100),
        (EV_ABS, ABS_MT_POSITION_Y, 500),
        (EV_ABS, ABS_MT_TRACKING_ID, 1),
        (EV_ABS, ABS_MT_SLOT, 1),
        (EV_ABS, ABS_X, 1),
        (EV_ABS, ABS_Y, 5),
        (EV_ABS, ABS_MT_POSITION_X, 1),
        (EV_ABS, ABS_MT_POSITION_Y, 5),
        (EV_ABS, ABS_MT_TRACKING_ID, 2),
        (EV_SYN, SYN_REPORT, 0),
    ]);

    let rc = next(&mut dev, ReadFlag::FORCE_SYNC, &mut ev);
    assert_eq!(rc, SYNC);

    assert_eq!(dev.get_current_slot(), 0);
    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, SYNC);
    assert_event(&ev, EV_ABS, ABS_X, 1);
    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, SYNC);
    assert_event(&ev, EV_ABS, ABS_Y, 5);
    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, SYNC);
    assert_event(&ev, EV_ABS, ABS_MT_SLOT, 0);
    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, SYNC);
    assert_event(&ev, EV_ABS, ABS_MT_POSITION_X, 100);
    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, SYNC);
    assert_event(&ev, EV_ABS, ABS_MT_POSITION_Y, 500);
    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, SYNC);
    assert_event(&ev, EV_ABS, ABS_MT_TRACKING_ID, 1);
    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, SYNC);
    assert_event(&ev, EV_ABS, ABS_MT_SLOT, 1);
    assert_eq!(dev.get_current_slot(), 1);

    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, SYNC);
    assert_event(&ev, EV_ABS, ABS_MT_POSITION_X, 1);
    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, SYNC);
    assert_event(&ev, EV_ABS, ABS_MT_POSITION_Y, 5);
    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, SYNC);
    assert_event(&ev, EV_ABS, ABS_MT_TRACKING_ID, 2);

    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, SYNC);
    assert_event(&ev, EV_SYN, SYN_REPORT, 0);
    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, eagain());

    drop(uidev);
    drop(dev);
}

#[test]
fn test_syn_delta_mt_reset_slot() {
    let _guard = lock();
    let mut ev = NONE;
    let mut last_slot_event = InputEvent { type_: 0, ..NONE };
    let abs = mt_abs_2_slots();

    let (uidev, mut dev) = test_create_abs_device(&abs, &[(EV_SYN, SYN_REPORT)]);

    uidev.event_multiple(&[
        (EV_ABS, ABS_MT_SLOT, 1),
        (EV_ABS, ABS_MT_POSITION_X, 100),
        (EV_ABS, ABS_MT_POSITION_Y, 500),
        (EV_ABS, ABS_MT_TRACKING_ID, 1),
        (EV_ABS, ABS_MT_SLOT, 0),
        (EV_ABS, ABS_MT_POSITION_X, 1),
        (EV_ABS, ABS_MT_POSITION_Y, 5),
        (EV_ABS, ABS_MT_TRACKING_ID, 2),
        (EV_SYN, SYN_REPORT, 0),
    ]);

    let rc = next(&mut dev, ReadFlag::FORCE_SYNC, &mut ev);
    assert_eq!(rc, SYNC);

    loop {
        let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
        if event_is_code(&ev, EV_ABS, ABS_MT_SLOT) {
            last_slot_event = ev;
        }
        if rc == eagain() {
            break;
        }
    }

    assert!(event_is_code(&last_slot_event, EV_ABS, ABS_MT_SLOT));
    assert_eq!(last_slot_event.value, 0);
    assert_eq!(dev.get_current_slot(), 0);

    last_slot_event.type_ = 0;

    // same thing again, this time swap the numbers
    uidev.event_multiple(&[
        (EV_ABS, ABS_MT_SLOT, 0),
        (EV_ABS, ABS_MT_POSITION_X, 100),
        (EV_ABS, ABS_MT_POSITION_Y, 500),
        (EV_ABS, ABS_MT_TRACKING_ID, 1),
        (EV_ABS, ABS_MT_SLOT, 1),
        (EV_ABS, ABS_MT_POSITION_X, 1),
        (EV_ABS, ABS_MT_POSITION_Y, 5),
        (EV_ABS, ABS_MT_TRACKING_ID, 2),
        (EV_SYN, SYN_REPORT, 0),
    ]);

    let rc = next(&mut dev, ReadFlag::FORCE_SYNC, &mut ev);
    assert_eq!(rc, SYNC);

    loop {
        let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
        if event_is_code(&ev, EV_ABS, ABS_MT_SLOT) {
            last_slot_event = ev;
        }
        if rc == eagain() {
            break;
        }
    }

    assert!(event_is_code(&last_slot_event, EV_ABS, ABS_MT_SLOT));
    assert_eq!(last_slot_event.value, 1);
    assert_eq!(dev.get_current_slot(), 1);

    drop(uidev);
    drop(dev);
}

#[test]
fn test_syn_delta_led() {
    let _guard = lock();
    let mut ev = NONE;

    let (uidev, mut dev) = test_create_device(&[
        (EV_SYN, SYN_REPORT),
        (EV_SYN, SYN_DROPPED),
        (EV_LED, LED_NUML),
        (EV_LED, LED_CAPSL),
        (EV_LED, LED_MAX),
    ]);

    uidev.event(EV_LED, LED_NUML, 1);
    uidev.event(EV_LED, LED_CAPSL, 1);
    uidev.event(EV_LED, LED_MAX, 1);
    uidev.event(EV_SYN, SYN_REPORT, 0);
    let rc = next(&mut dev, ReadFlag::FORCE_SYNC, &mut ev);
    assert_eq!(rc, SYNC);

    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, SYNC);
    assert_event(&ev, EV_LED, LED_NUML, 1);
    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, SYNC);
    assert_event(&ev, EV_LED, LED_CAPSL, 1);
    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, SYNC);
    assert_event(&ev, EV_LED, LED_MAX, 1);
    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, SYNC);
    assert_event(&ev, EV_SYN, SYN_REPORT, 0);
    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, eagain());

    assert_eq!(dev.get_event_value(EV_LED, LED_NUML), 1);
    assert_eq!(dev.get_event_value(EV_LED, LED_CAPSL), 1);
    assert_eq!(dev.get_event_value(EV_LED, LED_MAX), 1);

    drop(uidev);
    drop(dev);
}

#[test]
fn test_syn_delta_sw() {
    let _guard = lock();
    let mut ev = NONE;

    let (uidev, mut dev) = test_create_device(&[
        (EV_SYN, SYN_REPORT),
        (EV_SYN, SYN_DROPPED),
        (EV_SW, SW_HEADPHONE_INSERT),
        (EV_SW, SW_MICROPHONE_INSERT),
        (EV_SW, SW_MACHINE_COVER), // Replace with SW_MAX once runners are on 6.16
    ]);

    uidev.event(EV_SW, SW_HEADPHONE_INSERT, 1);
    uidev.event(EV_SW, SW_MICROPHONE_INSERT, 1);
    uidev.event(EV_SW, SW_MACHINE_COVER, 1);
    uidev.event(EV_SYN, SYN_REPORT, 0);
    let rc = next(&mut dev, ReadFlag::FORCE_SYNC, &mut ev);
    assert_eq!(rc, SYNC);

    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, SYNC);
    assert_event(&ev, EV_SW, SW_HEADPHONE_INSERT, 1);
    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, SYNC);
    assert_event(&ev, EV_SW, SW_MICROPHONE_INSERT, 1);
    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, SYNC);
    assert_event(&ev, EV_SW, SW_MACHINE_COVER, 1);
    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, SYNC);
    assert_event(&ev, EV_SYN, SYN_REPORT, 0);
    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, eagain());

    assert_eq!(dev.get_event_value(EV_SW, SW_HEADPHONE_INSERT), 1);
    assert_eq!(dev.get_event_value(EV_SW, SW_MICROPHONE_INSERT), 1);
    assert_eq!(dev.get_event_value(EV_SW, SW_MACHINE_COVER), 1);

    drop(uidev);
    drop(dev);
}

#[test]
fn test_syn_delta_tracking_ids() {
    let _guard = lock();
    let mut ev = NONE;
    const NUM_SLOTS: i32 = 15;
    let mut terminated = [false; NUM_SLOTS as usize + 1];
    let mut restarted = [false; NUM_SLOTS as usize + 1];
    let abs = [
        abs(ABS_X, 0, 1000),
        abs(ABS_Y, 0, 1000),
        abs(ABS_MT_POSITION_X, 0, 1000),
        abs(ABS_MT_POSITION_Y, 0, 1000),
        abs(ABS_MT_SLOT, 0, NUM_SLOTS),
        abs(ABS_MT_TRACKING_ID, -1, 0xff),
    ];

    let (uidev, mut dev) = test_create_abs_device(&abs, &[(EV_SYN, SYN_REPORT)]);

    // Test the sync process to make sure we get touches terminated when
    // the tracking id changes:
    // 1) start a bunch of touch points
    // 2) read data into libevdev, make sure state is up-to-date
    // 3) change touchpoints
    // 3.1) change the tracking ID on some (indicating terminated and
    // re-started touchpoint)
    // 3.2) change the tracking ID to -1 on some (indicating termianted
    // touchpoint)
    // 3.3) just update the data on others
    // 4) force a sync on the device
    // 5) make sure we get the right tracking ID changes in the caller

    // Start a bunch of touch points
    for i in (0..=NUM_SLOTS).rev() {
        uidev.event_multiple(&[
            (EV_ABS, ABS_MT_SLOT, i),
            (EV_ABS, ABS_MT_TRACKING_ID, i),
            (EV_ABS, ABS_X, 100 + i),
            (EV_ABS, ABS_Y, 500 + i),
            (EV_ABS, ABS_MT_POSITION_X, 100 + i),
            (EV_ABS, ABS_MT_POSITION_Y, 500 + i),
            (EV_SYN, SYN_REPORT, 0),
        ]);
        loop {
            let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
            assert_ne!(rc, SYNC);
            if rc < 0 {
                break;
            }
        }
    }

    // we have a bunch of touches now, and libevdev knows it. Change all
    // touches
    for i in (0..=NUM_SLOTS).rev() {
        uidev.event(EV_ABS, ABS_MT_SLOT, i);
        if i % 3 == 0 {
            // change some slots with a new tracking id
            uidev.event_multiple(&[
                (EV_ABS, ABS_MT_TRACKING_ID, NUM_SLOTS + i),
                (EV_ABS, ABS_X, 200 + i),
                (EV_ABS, ABS_Y, 700 + i),
                (EV_ABS, ABS_MT_POSITION_X, 200 + i),
                (EV_ABS, ABS_MT_POSITION_Y, 700 + i),
            ]);
        } else if i % 3 == 1 {
            // stop others
            uidev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
        } else {
            // just update
            uidev.event_multiple(&[
                (EV_ABS, ABS_X, 200 + i),
                (EV_ABS, ABS_Y, 700 + i),
                (EV_ABS, ABS_MT_POSITION_X, 200 + i),
                (EV_ABS, ABS_MT_POSITION_Y, 700 + i),
            ]);
        }
        uidev.event(EV_SYN, SYN_REPORT, 0);
    }

    // Force sync
    let rc = next(&mut dev, ReadFlag::FORCE_SYNC, &mut ev);
    assert_eq!(rc, SYNC);

    // now check for the right tracking IDs
    let mut slot = -1;
    while next(&mut dev, ReadFlag::SYNC, &mut ev) != eagain() {
        if event_is_code(&ev, EV_SYN, SYN_REPORT) {
            continue;
        }

        if event_is_code(&ev, EV_ABS, ABS_MT_SLOT) {
            slot = ev.value;
            continue;
        }

        if event_is_code(&ev, EV_ABS, ABS_X) || event_is_code(&ev, EV_ABS, ABS_Y) {
            continue;
        }

        assert_ne!(slot, -1);

        if event_is_code(&ev, EV_ABS, ABS_MT_TRACKING_ID) {
            if slot % 3 == 0 {
                if !terminated[slot as usize] {
                    assert_eq!(ev.value, -1);
                    terminated[slot as usize] = true;
                } else {
                    assert_eq!(ev.value, NUM_SLOTS + slot);
                    restarted[slot as usize] = true;
                }
            } else if slot % 3 == 1 {
                assert!(!terminated[slot as usize]);
                assert_eq!(ev.value, -1);
                terminated[slot as usize] = true;
            } else {
                panic!("unexpected tracking id event {ev:?} in slot {slot}");
            }

            continue;
        }

        match ev.code {
            ABS_MT_POSITION_X => assert_eq!(ev.value, 200 + slot),
            ABS_MT_POSITION_Y => assert_eq!(ev.value, 700 + slot),
            _ => panic!("unexpected event {ev:?}"),
        }
    }

    for i in 0..NUM_SLOTS as usize {
        if i % 3 == 0 {
            assert!(terminated[i]);
            assert!(restarted[i]);
        } else if i % 3 == 1 {
            assert!(terminated[i]);
            assert!(!restarted[i]);
        } else {
            assert!(!terminated[i]);
            assert!(!restarted[i]);
        }
    }

    drop(uidev);
    drop(dev);
}

#[test]
fn test_syn_delta_tracking_ids_btntool() {
    let _guard = lock();
    let mut ev = NONE;
    const NUM_SLOTS: i32 = 5;
    let abs = [
        abs(ABS_X, 0, 1000),
        abs(ABS_Y, 0, 1000),
        abs(ABS_MT_POSITION_X, 0, 1000),
        abs(ABS_MT_POSITION_Y, 0, 1000),
        abs(ABS_MT_SLOT, 0, NUM_SLOTS),
        abs(ABS_MT_TRACKING_ID, -1, 0xffff),
    ];
    let mut have_doubletap = false;
    let mut have_quinttap = false;

    let (uidev, mut dev) = test_create_abs_device(
        &abs,
        &[
            (EV_KEY, BTN_TOOL_FINGER),
            (EV_KEY, BTN_TOOL_DOUBLETAP),
            (EV_KEY, BTN_TOOL_TRIPLETAP),
            (EV_KEY, BTN_TOOL_QUADTAP),
            (EV_KEY, BTN_TOOL_QUINTTAP),
            (EV_SYN, SYN_REPORT),
        ],
    );

    // Test the sync process to make sure we get the BTN_TOOL bits for
    // touches adjusted correctly when the tracking id changes:
    // 1) start a bunch of touch points
    // 2) read data into libevdev, make sure state is up-to-date
    // 3) change touchpoints
    // 3.1) change the tracking ID on some (indicating terminated and
    // re-started touchpoint)
    // 3.2) change the tracking ID to -1 on some (indicating termianted
    // touchpoint)
    // 3.3) just update the data on others
    // 4) force a sync on the device
    // 5) make sure we get the right BTN_TOOL_ changes in the caller
    for i in 0..NUM_SLOTS {
        uidev.event_multiple(&[
            (EV_ABS, ABS_MT_SLOT, i),
            (EV_ABS, ABS_MT_TRACKING_ID, 111),
            (EV_ABS, ABS_X, 100 + 10 * i),
            (EV_ABS, ABS_Y, 100 + 10 * i),
            (EV_ABS, ABS_MT_POSITION_X, 100),
            (EV_ABS, ABS_MT_POSITION_Y, 100),
        ]);
        match i {
            0 => uidev.event(EV_KEY, BTN_TOOL_FINGER, 1),
            1 => {
                uidev.event(EV_KEY, BTN_TOOL_FINGER, 0);
                uidev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 1);
            }
            2 => {
                uidev.event(EV_KEY, BTN_TOOL_DOUBLETAP, 0);
                uidev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 1);
            }
            3 => {
                uidev.event(EV_KEY, BTN_TOOL_TRIPLETAP, 0);
                uidev.event(EV_KEY, BTN_TOOL_QUADTAP, 1);
            }
            4 => {
                uidev.event(EV_KEY, BTN_TOOL_QUADTAP, 0);
                uidev.event(EV_KEY, BTN_TOOL_QUINTTAP, 1);
            }
            _ => panic!("unexpected slot {i}"),
        }
        uidev.event(EV_SYN, SYN_REPORT, 0);
    }

    loop {
        let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
        assert_ne!(rc, SYNC);
        if rc < 0 {
            break;
        }
    }

    // we have a bunch of touches now, and libevdev knows it.
    // - stop touch 0
    // - stop and restart touch 1 and 4
    // - leave 2, 3 unchanged
    uidev.event_multiple(&[
        (EV_ABS, ABS_MT_SLOT, 0),
        (EV_ABS, ABS_MT_TRACKING_ID, -1),
        (EV_KEY, BTN_TOOL_QUINTTAP, 0),
        (EV_KEY, BTN_TOOL_QUADTAP, 1),
        (EV_SYN, SYN_REPORT, 0),
    ]);
    uidev.event_multiple(&[
        (EV_ABS, ABS_MT_SLOT, 1),
        (EV_ABS, ABS_MT_TRACKING_ID, -1),
        (EV_KEY, BTN_TOOL_QUADTAP, 0),
        (EV_KEY, BTN_TOOL_TRIPLETAP, 1),
        (EV_SYN, SYN_REPORT, 0),
    ]);
    uidev.event_multiple(&[
        (EV_ABS, ABS_MT_SLOT, 1),
        (EV_ABS, ABS_MT_TRACKING_ID, 666),
        (EV_ABS, ABS_X, 666),
        (EV_ABS, ABS_Y, 666),
        (EV_ABS, ABS_MT_POSITION_X, 666),
        (EV_ABS, ABS_MT_POSITION_Y, 666),
        (EV_KEY, BTN_TOOL_TRIPLETAP, 0),
        (EV_KEY, BTN_TOOL_QUADTAP, 1),
        (EV_SYN, SYN_REPORT, 0),
    ]);
    uidev.event_multiple(&[
        (EV_ABS, ABS_MT_SLOT, 4),
        (EV_ABS, ABS_MT_TRACKING_ID, -1),
        (EV_KEY, BTN_TOOL_QUADTAP, 0),
        (EV_KEY, BTN_TOOL_TRIPLETAP, 1),
        (EV_SYN, SYN_REPORT, 0),
    ]);
    uidev.event_multiple(&[
        (EV_ABS, ABS_MT_SLOT, 4),
        (EV_ABS, ABS_MT_TRACKING_ID, 777),
        (EV_ABS, ABS_X, 777),
        (EV_ABS, ABS_Y, 777),
        (EV_ABS, ABS_MT_POSITION_X, 777),
        (EV_ABS, ABS_MT_POSITION_Y, 777),
        (EV_KEY, BTN_TOOL_QUADTAP, 1),
        (EV_KEY, BTN_TOOL_TRIPLETAP, 0),
        (EV_SYN, SYN_REPORT, 0),
    ]);

    // Force sync
    let rc = next(&mut dev, ReadFlag::FORCE_SYNC, &mut ev);
    assert_eq!(rc, SYNC);

    // In the first sync frame, we expect us to drop to 2 touches - we
    // started with 5, 1 stopped, 2 stopped+restarted
    while next(&mut dev, ReadFlag::SYNC, &mut ev) != eagain() {
        if event_is_code(&ev, EV_KEY, BTN_TOOL_QUINTTAP) {
            assert!(!have_quinttap);
            assert_event(&ev, EV_KEY, BTN_TOOL_QUINTTAP, 0);
            have_quinttap = true;
        }

        if event_is_code(&ev, EV_KEY, BTN_TOOL_TRIPLETAP) {
            panic!("unexpected BTN_TOOL_TRIPLETAP");
        }

        if event_is_code(&ev, EV_KEY, BTN_TOOL_DOUBLETAP) {
            assert!(!have_doubletap);
            assert_event(&ev, EV_KEY, BTN_TOOL_DOUBLETAP, 1);
            have_doubletap = true;
        }

        assert!(!event_is_code(&ev, EV_KEY, BTN_TOOL_TRIPLETAP));
        assert!(!event_is_code(&ev, EV_KEY, BTN_TOOL_QUADTAP));
        assert!(!event_is_code(&ev, EV_KEY, BTN_TOOL_FINGER));

        if event_is_code(&ev, EV_SYN, SYN_REPORT) {
            assert!(have_doubletap);
            assert!(have_quinttap);
            break;
        }
    }

    have_doubletap = false;
    let mut have_quadtap = false;

    // In the second sync frame, we expect to go back to 4 touches,
    // recovering the two stopped+started touches
    while next(&mut dev, ReadFlag::SYNC, &mut ev) != eagain() {
        if event_is_code(&ev, EV_KEY, BTN_TOOL_QUADTAP) {
            assert!(!have_quadtap);
            assert_event(&ev, EV_KEY, BTN_TOOL_QUADTAP, 1);
            have_quadtap = true;
        }

        if event_is_code(&ev, EV_KEY, BTN_TOOL_TRIPLETAP) {
            panic!("unexpected BTN_TOOL_TRIPLETAP");
        }

        if event_is_code(&ev, EV_KEY, BTN_TOOL_DOUBLETAP) {
            assert!(!have_doubletap);
            assert_event(&ev, EV_KEY, BTN_TOOL_DOUBLETAP, 0);
            have_doubletap = true;
        }

        assert!(!event_is_code(&ev, EV_KEY, BTN_TOOL_TRIPLETAP));
        assert!(!event_is_code(&ev, EV_KEY, BTN_TOOL_QUINTTAP));
        assert!(!event_is_code(&ev, EV_KEY, BTN_TOOL_FINGER));

        if event_is_code(&ev, EV_SYN, SYN_REPORT) {
            assert!(have_doubletap);
            assert!(have_quadtap);
            break;
        }
    }

    drop(uidev);
    drop(dev);
}

#[test]
fn test_syn_delta_mt_tool_type() {
    let _guard = lock();
    let mut ev = NONE;
    const NUM_SLOTS: i32 = 15;
    let mut terminated = [false; NUM_SLOTS as usize + 1];
    let abs = [
        abs(ABS_X, 0, 1000),
        abs(ABS_Y, 0, 1000),
        abs(ABS_MT_POSITION_X, 0, 1000),
        abs(ABS_MT_POSITION_Y, 0, 1000),
        abs(ABS_MT_TOOL_TYPE, 0, MT_TOOL_PALM),
        abs(ABS_MT_SLOT, 0, NUM_SLOTS),
        abs(ABS_MT_TRACKING_ID, -1, 0xff),
    ];

    let (uidev, mut dev) = test_create_abs_device(&abs, &[(EV_SYN, SYN_REPORT)]);

    for i in (0..=NUM_SLOTS).rev() {
        let tool_type = match i {
            0..=3 => MT_TOOL_FINGER,
            4..=7 => MT_TOOL_PALM,
            _ => MT_TOOL_FINGER,
        };
        uidev.event_multiple(&[
            (EV_ABS, ABS_MT_SLOT, i),
            (EV_ABS, ABS_MT_TRACKING_ID, i),
            (EV_ABS, ABS_X, 100 + i),
            (EV_ABS, ABS_Y, 500 + i),
            (EV_ABS, ABS_MT_POSITION_X, 100 + i),
            (EV_ABS, ABS_MT_POSITION_Y, 500 + i),
            (EV_ABS, ABS_MT_TOOL_TYPE, tool_type),
            (EV_SYN, SYN_REPORT, 0),
        ]);
        loop {
            let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
            assert_ne!(rc, SYNC);
            if rc < 0 {
                break;
            }
        }
    }

    // we have a bunch of touches now, and libevdev knows it. Change all
    // touches
    for i in (0..=NUM_SLOTS).rev() {
        uidev.event(EV_ABS, ABS_MT_SLOT, i);
        match i {
            // Slot 0 is a finger and stays a finger
            // Slot 4 is a palm and stays a palm
            0 | 4 => uidev.event_multiple(&[
                (EV_ABS, ABS_X, 200 + i),
                (EV_ABS, ABS_Y, 700 + i),
                (EV_ABS, ABS_MT_POSITION_X, 200 + i),
                (EV_ABS, ABS_MT_POSITION_Y, 700 + i),
            ]),
            // Slot 1 is a finger and changes active touch to palm
            1 => uidev.event(EV_ABS, ABS_MT_TOOL_TYPE, MT_TOOL_PALM),
            // Slot 2 is a finger and terminates
            // Slot 6 is a palm and terminates
            2 | 6 => uidev.event(EV_ABS, ABS_MT_TRACKING_ID, -1),
            // Slot 3 is a finger and restarts as finger
            // Slot 5 is a palm and restarts as finger
            3 | 5 => uidev.event_multiple(&[
                (EV_ABS, ABS_MT_TRACKING_ID, NUM_SLOTS + i),
                (EV_ABS, ABS_X, 200 + i),
                (EV_ABS, ABS_Y, 700 + i),
                (EV_ABS, ABS_MT_POSITION_X, 200 + i),
                (EV_ABS, ABS_MT_POSITION_Y, 700 + i),
                (EV_ABS, ABS_MT_TOOL_TYPE, MT_TOOL_FINGER),
            ]),
            // Slot 7 is a palm and restarts and terminates again as finger
            7 => {
                uidev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
                uidev.event(EV_SYN, SYN_REPORT, 0);
                uidev.event_multiple(&[
                    (EV_ABS, ABS_MT_TRACKING_ID, NUM_SLOTS + i),
                    (EV_ABS, ABS_X, 200 + i),
                    (EV_ABS, ABS_Y, 700 + i),
                    (EV_ABS, ABS_MT_POSITION_X, 200 + i),
                    (EV_ABS, ABS_MT_POSITION_Y, 700 + i),
                    (EV_ABS, ABS_MT_TOOL_TYPE, MT_TOOL_FINGER),
                ]);
                uidev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
                uidev.event(EV_SYN, SYN_REPORT, 0);
            }
            _ => {}
        }
        uidev.event(EV_SYN, SYN_REPORT, 0);
    }

    // Force sync
    let rc = next(&mut dev, ReadFlag::FORCE_SYNC, &mut ev);
    assert_eq!(rc, SYNC);

    // now check for the right tracking IDs
    let mut slot = -1;
    while next(&mut dev, ReadFlag::SYNC, &mut ev) != eagain() {
        if event_is_code(&ev, EV_SYN, SYN_REPORT) {
            continue;
        }

        if event_is_code(&ev, EV_ABS, ABS_MT_SLOT) {
            slot = ev.value;
            continue;
        }

        if event_is_code(&ev, EV_ABS, ABS_X) || event_is_code(&ev, EV_ABS, ABS_Y) {
            continue;
        }

        assert_ne!(slot, -1);

        if event_is_code(&ev, EV_ABS, ABS_MT_TRACKING_ID) {
            match slot {
                0 | 1 | 4 => panic!("No ABS_MT_TRACKING_ID expected for this slot"),
                2 | 6 | 7 => assert_eq!(ev.value, -1),
                3 | 5 => {
                    if !terminated[slot as usize] {
                        assert_eq!(ev.value, -1);
                        terminated[slot as usize] = true;
                    } else {
                        assert_eq!(ev.value, NUM_SLOTS + slot);
                    }
                }
                _ => {}
            }

            continue;
        }

        if event_is_code(&ev, EV_ABS, ABS_MT_TOOL_TYPE) {
            match slot {
                0 | 2 | 3 | 4 | 6 => panic!("No ABS_MT_TOOL_TYPE expected for this slot"),
                1 => assert_eq!(ev.value, MT_TOOL_PALM),
                5 | 7 => assert_eq!(ev.value, MT_TOOL_FINGER),
                _ => {}
            }
            continue;
        }

        match ev.code {
            ABS_MT_POSITION_X => assert_eq!(ev.value, 200 + slot),
            ABS_MT_POSITION_Y => assert_eq!(ev.value, 700 + slot),
            _ => panic!("unexpected event {ev:?}"),
        }
    }

    drop(uidev);
    drop(dev);
}

#[test]
fn test_syn_delta_late_sync() {
    let _guard = lock();
    let mut ev = NONE;
    let abs = [
        abs(ABS_X, 0, 1000),
        abs(ABS_Y, 0, 1000),
        abs(ABS_MT_POSITION_X, 0, 1000),
        abs(ABS_MT_POSITION_Y, 0, 1000),
        abs(ABS_MT_SLOT, 0, 1),
        abs(ABS_MT_TRACKING_ID, -1, 0xff),
    ];

    let (uidev, mut dev) = test_create_abs_device(&abs, &[(EV_SYN, SYN_REPORT)]);

    // emulate a touch down, make sure libevdev sees it
    uidev.event_multiple(&[
        (EV_ABS, ABS_MT_SLOT, 0),
        (EV_ABS, ABS_MT_TRACKING_ID, 1),
        (EV_ABS, ABS_X, 100),
        (EV_ABS, ABS_Y, 500),
        (EV_ABS, ABS_MT_POSITION_X, 100),
        (EV_ABS, ABS_MT_POSITION_Y, 500),
        (EV_SYN, SYN_REPORT, 0),
    ]);
    loop {
        let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
        assert_ne!(rc, SYNC);
        if rc < 0 {
            break;
        }
    }

    // force enough events to trigger a SYN_DROPPED
    for i in 0..100 {
        uidev.event_multiple(&[
            (EV_ABS, ABS_X, 100 + i),
            (EV_ABS, ABS_Y, 500 + i),
            (EV_ABS, ABS_MT_POSITION_X, 100 + i),
            (EV_ABS, ABS_MT_POSITION_Y, 500 + i),
            (EV_SYN, SYN_REPORT, 0),
        ]);
    }

    let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
    assert_eq!(rc, SYNC);

    // trigger the tracking ID change after getting the SYN_DROPPED
    uidev.event_multiple(&[
        (EV_ABS, ABS_MT_SLOT, 0),
        (EV_ABS, ABS_MT_TRACKING_ID, -1),
        (EV_ABS, ABS_X, 200),
        (EV_ABS, ABS_Y, 600),
        (EV_ABS, ABS_MT_POSITION_X, 200),
        (EV_ABS, ABS_MT_POSITION_Y, 600),
        (EV_SYN, SYN_REPORT, 0),
    ]);

    let mut slot = 0;

    // Now sync the device, expect the data to be equal to the last event
    while next(&mut dev, ReadFlag::SYNC, &mut ev) != eagain() {
        if ev.type_ == EV_SYN {
            continue;
        }

        assert_eq!(ev.type_, EV_ABS);
        match ev.code {
            ABS_MT_SLOT => slot = ev.value,
            ABS_MT_TRACKING_ID => {
                if slot == 0 {
                    assert_eq!(ev.value, -1);
                }
            }
            ABS_X | ABS_MT_POSITION_X => assert_eq!(ev.value, 200),
            ABS_Y | ABS_MT_POSITION_Y => assert_eq!(ev.value, 600),
            _ => {}
        }
    }

    // And a new tracking ID
    uidev.event_multiple(&[
        (EV_ABS, ABS_MT_SLOT, 0),
        (EV_ABS, ABS_MT_TRACKING_ID, 2),
        (EV_ABS, ABS_X, 201),
        (EV_ABS, ABS_Y, 601),
        (EV_ABS, ABS_MT_POSITION_X, 201),
        (EV_ABS, ABS_MT_POSITION_Y, 601),
        (EV_SYN, SYN_REPORT, 0),
    ]);

    loop {
        let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
        if rc == eagain() {
            break;
        }
        assert_ne!(rc, SYNC);

        if ev.type_ == EV_SYN {
            continue;
        }

        assert_eq!(ev.type_, EV_ABS);

        match ev.code {
            ABS_MT_SLOT => assert_eq!(ev.value, 0),
            ABS_MT_TRACKING_ID => assert_eq!(ev.value, 2),
            ABS_X | ABS_MT_POSITION_X => assert_eq!(ev.value, 201),
            ABS_Y | ABS_MT_POSITION_Y => assert_eq!(ev.value, 601),
            _ => {}
        }
    }

    // Now we basically re-do the exact same test, just with the
    // tracking ID order inverted

    // drop the tracking ID, make sure libevdev sees it
    uidev.event(EV_ABS, ABS_MT_SLOT, 0);
    uidev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
    uidev.event(EV_SYN, SYN_REPORT, 0);
    loop {
        let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
        assert_ne!(rc, SYNC);
        if rc < 0 {
            break;
        }
    }

    // force enough events to trigger a SYN_DROPPED
    for i in 0..100 {
        uidev.event_multiple(&[
            (EV_ABS, ABS_X, 100 + i),
            (EV_ABS, ABS_Y, 500 + i),
            (EV_ABS, ABS_MT_POSITION_X, 100 + i),
            (EV_ABS, ABS_MT_POSITION_Y, 500 + i),
            (EV_SYN, SYN_REPORT, 0),
        ]);
    }

    let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
    assert_eq!(rc, SYNC);

    // trigger the new tracking ID after getting the SYN_DROPPED
    uidev.event_multiple(&[
        (EV_ABS, ABS_MT_SLOT, 0),
        (EV_ABS, ABS_MT_TRACKING_ID, 5),
        (EV_ABS, ABS_X, 200),
        (EV_ABS, ABS_Y, 600),
        (EV_ABS, ABS_MT_POSITION_X, 200),
        (EV_ABS, ABS_MT_POSITION_Y, 600),
        (EV_SYN, SYN_REPORT, 0),
    ]);

    slot = 0;

    // Now sync the device, expect the data to be equal to the last event
    while next(&mut dev, ReadFlag::SYNC, &mut ev) != eagain() {
        if ev.type_ == EV_SYN {
            continue;
        }

        assert_eq!(ev.type_, EV_ABS);
        match ev.code {
            ABS_MT_SLOT => slot = ev.value,
            ABS_MT_TRACKING_ID => {
                if slot == 0 {
                    assert_eq!(ev.value, 5);
                }
            }
            ABS_X | ABS_MT_POSITION_X => assert_eq!(ev.value, 200),
            ABS_Y | ABS_MT_POSITION_Y => assert_eq!(ev.value, 600),
            _ => {}
        }
    }

    // Drop the tracking ID
    uidev.event(EV_ABS, ABS_MT_SLOT, 0);
    uidev.event(EV_ABS, ABS_MT_TRACKING_ID, -1);
    uidev.event(EV_SYN, SYN_REPORT, 0);

    loop {
        let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
        if rc == eagain() {
            break;
        }
        assert_ne!(rc, SYNC);

        if ev.type_ == EV_SYN {
            continue;
        }

        assert_eq!(ev.type_, EV_ABS);

        match ev.code {
            ABS_MT_SLOT => assert_eq!(ev.value, 0),
            ABS_MT_TRACKING_ID => assert_eq!(ev.value, -1),
            _ => {}
        }
    }

    drop(uidev);
    drop(dev);
}

#[test]
fn test_syn_delta_fake_mt() {
    let _guard = lock();
    let mut ev = NONE;
    let abs = [
        abs(ABS_X, 0, 1000),
        abs(ABS_Y, 0, 1000),
        abs(ABS_MT_POSITION_X, 0, 1000),
        abs(ABS_MT_POSITION_Y, 0, 1000),
        abs(ABS_MT_SLOT - 1, 0, 2),
    ];
    // don't set ABS_MT_SLOT here, otherwise uinput will init
    // slots and the behavior is different to real devices with
    // such events
    let mut received = [false; ABS_CNT as usize];

    let (uidev, mut dev) = test_create_abs_device(&abs, &[]);
    // first set of events
    uidev.event_multiple(&[
        (EV_ABS, ABS_X, 200),
        (EV_ABS, ABS_Y, 400),
        (EV_ABS, ABS_MT_POSITION_X, 100),
        (EV_ABS, ABS_MT_POSITION_Y, 500),
        (EV_ABS, ABS_MT_SLOT - 1, 1),
        (EV_SYN, SYN_REPORT, 0),
    ]);

    // second set of events
    uidev.event_multiple(&[
        (EV_ABS, ABS_X, 201),
        (EV_ABS, ABS_Y, 401),
        (EV_ABS, ABS_MT_POSITION_X, 101),
        (EV_ABS, ABS_MT_POSITION_Y, 501),
        (EV_ABS, ABS_MT_SLOT - 1, 2),
        (EV_SYN, SYN_REPORT, 0),
    ]);

    let rc = next(&mut dev, ReadFlag::FORCE_SYNC, &mut ev);
    assert_eq!(rc, SYNC);

    // upstream passes LIBEVDEV_READ_STATUS_SYNC, which is LIBEVDEV_READ_FLAG_SYNC's value
    while next(&mut dev, ReadFlag(ReadStatus::Sync as u32), &mut ev) != eagain() {
        if ev.type_ != EV_ABS {
            continue;
        }

        assert!(!received[ev.code as usize]);

        match ev.code {
            // see comment below for ABS_MT_POSITION_X
            // and ABS_MT_POSITION_Y
            ABS_MT_POSITION_X | ABS_MT_POSITION_Y => panic!("unexpected {ev:?}"),

            c if c == ABS_MT_SLOT - 1 => assert_eq!(ev.value, 2),
            ABS_X => assert_eq!(ev.value, 201),
            ABS_Y => assert_eq!(ev.value, 401),
            _ => panic!("unexpected {ev:?}"),
        }

        received[ev.code as usize] = true;
    }

    // Dont' expect ABS_MT values, they are ignored during the sync
    // process
    assert!(!received[ABS_MT_POSITION_X as usize]);
    assert!(!received[ABS_MT_POSITION_Y as usize]);
    assert!(received[(ABS_MT_SLOT - 1) as usize]);
    assert!(received[ABS_X as usize]);
    assert!(received[ABS_Y as usize]);

    assert_eq!(dev.get_event_value(EV_ABS, ABS_X), 201);
    assert_eq!(dev.get_event_value(EV_ABS, ABS_Y), 401);
    assert_eq!(dev.get_event_value(EV_ABS, ABS_MT_SLOT - 1), 2);

    drop(uidev);
    drop(dev);
}

fn abs_xy_1000() -> [InputAbsinfo; 2] {
    [abs(ABS_X, 0, 1000), abs(ABS_Y, 0, 1000)]
}

#[test]
fn test_skipped_sync() {
    let _guard = lock();
    let mut ev = NONE;
    let abs = abs_xy_1000();

    let (uidev, mut dev) = test_create_abs_device(
        &abs,
        &[
            (EV_SYN, SYN_REPORT),
            (EV_SYN, SYN_DROPPED),
            (EV_KEY, BTN_LEFT),
            (EV_KEY, BTN_MIDDLE),
            (EV_KEY, BTN_RIGHT),
        ],
    );

    uidev.event(EV_KEY, BTN_LEFT, 1);
    uidev.event(EV_ABS, ABS_X, 100);
    uidev.event(EV_ABS, ABS_Y, 500);
    uidev.event(EV_SYN, SYN_REPORT, 0);
    let rc = next(&mut dev, ReadFlag::FORCE_SYNC, &mut ev);
    assert_eq!(rc, SYNC);

    let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
    assert_eq!(rc, eagain());

    assert_eq!(dev.get_event_value(EV_KEY, BTN_LEFT), 1);
    assert_eq!(dev.get_event_value(EV_ABS, ABS_X), 100);
    assert_eq!(dev.get_event_value(EV_ABS, ABS_Y), 500);

    drop(uidev);
    drop(dev);
}

#[test]
fn test_incomplete_sync() {
    let _guard = lock();
    let mut ev = NONE;
    let abs = abs_xy_1000();

    let (uidev, mut dev) = test_create_abs_device(
        &abs,
        &[
            (EV_SYN, SYN_REPORT),
            (EV_SYN, SYN_DROPPED),
            (EV_KEY, BTN_LEFT),
            (EV_KEY, BTN_MIDDLE),
            (EV_KEY, BTN_RIGHT),
        ],
    );

    uidev.event(EV_KEY, BTN_LEFT, 1);
    uidev.event(EV_ABS, ABS_X, 100);
    uidev.event(EV_ABS, ABS_Y, 500);
    uidev.event(EV_SYN, SYN_REPORT, 0);
    let rc = next(&mut dev, ReadFlag::FORCE_SYNC, &mut ev);
    assert_eq!(rc, SYNC);

    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, SYNC);
    assert_event(&ev, EV_KEY, BTN_LEFT, 1);

    let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
    assert_eq!(rc, eagain());

    assert_eq!(dev.get_event_value(EV_KEY, BTN_LEFT), 1);
    assert_eq!(dev.get_event_value(EV_ABS, ABS_X), 100);
    assert_eq!(dev.get_event_value(EV_ABS, ABS_Y), 500);

    drop(uidev);
    drop(dev);
}

#[test]
fn test_empty_sync() {
    let _guard = lock();
    let mut ev = NONE;

    let (uidev, mut dev) = test_create_device(&[
        (EV_SYN, SYN_REPORT),
        (EV_SYN, SYN_DROPPED),
        (EV_KEY, BTN_LEFT),
        (EV_KEY, BTN_MIDDLE),
        (EV_KEY, BTN_RIGHT),
    ]);

    let rc = next(&mut dev, ReadFlag::FORCE_SYNC, &mut ev);
    assert_eq!(rc, SYNC);

    let rc = next(&mut dev, ReadFlag::SYNC, &mut ev);
    assert_eq!(rc, eagain());

    drop(uidev);
    drop(dev);
}

const ABS_MOUSE_EVENTS: &[(u16, u16)] = &[
    (EV_SYN, SYN_REPORT),
    (EV_SYN, SYN_DROPPED),
    (EV_REL, REL_X),
    (EV_REL, REL_Y),
    (EV_KEY, BTN_LEFT),
    (EV_KEY, BTN_MIDDLE),
    (EV_KEY, BTN_RIGHT),
];

#[test]
fn test_event_values() {
    let _guard = lock();
    let mut ev = NONE;
    let abs = abs_xy_1000();

    let (uidev, mut dev) = test_create_abs_device(&abs, ABS_MOUSE_EVENTS);

    uidev.event(EV_KEY, BTN_LEFT, 1);
    uidev.event(EV_ABS, ABS_X, 100);
    uidev.event(EV_ABS, ABS_Y, 500);
    uidev.event(EV_SYN, SYN_REPORT, 0);

    // must still be on old values
    assert_eq!(dev.get_event_value(EV_KEY, BTN_LEFT), 0);
    assert_eq!(dev.get_event_value(EV_ABS, ABS_X), 0);
    assert_eq!(dev.get_event_value(EV_ABS, ABS_Y), 0);
    assert_eq!(dev.get_event_value(EV_REL, REL_X), 0);
    assert_eq!(dev.get_event_value(EV_REL, REL_Y), 0);

    assert_eq!(dev.fetch_event_value(EV_KEY, BTN_LEFT), Some(0));

    let rc = loop {
        let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
        if rc != 0 {
            break rc;
        }
    };
    assert_eq!(rc, eagain());

    assert_eq!(dev.get_event_value(EV_KEY, BTN_LEFT), 1);
    assert_eq!(dev.get_event_value(EV_ABS, ABS_X), 100);
    assert_eq!(dev.get_event_value(EV_ABS, ABS_Y), 500);

    // always 0
    assert_eq!(dev.get_event_value(EV_REL, REL_X), 0);
    assert_eq!(dev.get_event_value(EV_REL, REL_Y), 0);

    assert_eq!(dev.fetch_event_value(EV_KEY, BTN_LEFT), Some(1));
    assert_eq!(dev.fetch_event_value(EV_ABS, ABS_X), Some(100));
    assert_eq!(dev.fetch_event_value(EV_ABS, ABS_Y), Some(500));

    drop(uidev);
    drop(dev);
}

#[test]
fn test_event_values_invalid() {
    let _guard = lock();
    let abs = abs_xy_1000();

    let (uidev, dev) = test_create_abs_device(&abs, ABS_MOUSE_EVENTS);

    assert_eq!(dev.get_event_value(EV_KEY, BTN_EXTRA), 0);
    assert_eq!(dev.get_event_value(EV_ABS, ABS_Z), 0);
    assert_eq!(dev.get_event_value(EV_REL, REL_Z), 0);

    let value = 0xab;
    assert_eq!(dev.fetch_event_value(EV_KEY, BTN_EXTRA), None);
    assert_eq!(value, 0xab);
    assert_eq!(dev.fetch_event_value(EV_ABS, ABS_Z), None);
    assert_eq!(value, 0xab);
    assert_eq!(dev.fetch_event_value(EV_REL, REL_Z), None);
    assert_eq!(value, 0xab);

    drop(uidev);
    drop(dev);
}

fn mt_abs_3_slots() -> [InputAbsinfo; 5] {
    [
        abs(ABS_X, 0, 1000),
        abs(ABS_Y, 0, 1000),
        abs(ABS_MT_POSITION_X, 0, 1000),
        abs(ABS_MT_POSITION_Y, 0, 1000),
        abs(ABS_MT_SLOT, 0, 2),
    ]
}

#[test]
fn test_mt_event_values() {
    let _guard = lock();
    let mut ev = NONE;
    let abs = mt_abs_3_slots();
    let (uidev, mut dev) = test_create_abs_device(&abs, &[(EV_SYN, SYN_REPORT)]);

    uidev.event_multiple(&[
        (EV_ABS, ABS_MT_SLOT, 0),
        (EV_ABS, ABS_X, 100),
        (EV_ABS, ABS_Y, 500),
        (EV_ABS, ABS_MT_POSITION_X, 100),
        (EV_ABS, ABS_MT_POSITION_Y, 500),
        (EV_ABS, ABS_MT_SLOT, 1),
        (EV_ABS, ABS_X, 1),
        (EV_ABS, ABS_Y, 5),
        (EV_ABS, ABS_MT_POSITION_X, 1),
        (EV_ABS, ABS_MT_POSITION_Y, 5),
        (EV_SYN, SYN_REPORT, 0),
    ]);

    // must still be on old values
    assert_eq!(dev.get_current_slot(), 0);
    assert_eq!(dev.get_slot_value(0, ABS_MT_POSITION_X), 0);
    assert_eq!(dev.get_slot_value(0, ABS_MT_POSITION_Y), 0);
    assert_eq!(dev.get_slot_value(1, ABS_MT_POSITION_X), 0);
    assert_eq!(dev.get_slot_value(1, ABS_MT_POSITION_Y), 0);

    let rc = loop {
        let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
        if rc != SUCCESS {
            break rc;
        }
    };
    assert_eq!(rc, eagain());

    assert_eq!(dev.get_current_slot(), 1);
    assert_eq!(dev.get_slot_value(0, ABS_MT_POSITION_X), 100);
    assert_eq!(dev.get_slot_value(0, ABS_MT_POSITION_Y), 500);
    assert_eq!(dev.get_slot_value(1, ABS_MT_POSITION_X), 1);
    assert_eq!(dev.get_slot_value(1, ABS_MT_POSITION_Y), 5);

    assert_eq!(dev.fetch_slot_value(0, ABS_MT_POSITION_X), Some(100));
    assert_eq!(dev.fetch_slot_value(0, ABS_MT_POSITION_Y), Some(500));
    assert_eq!(dev.fetch_slot_value(1, ABS_MT_POSITION_X), Some(1));
    assert_eq!(dev.fetch_slot_value(1, ABS_MT_POSITION_Y), Some(5));

    drop(uidev);
    drop(dev);
}

#[test]
fn test_mt_event_values_invalid() {
    let _guard = lock();
    let abs = mt_abs_3_slots();

    let (uidev, dev) = test_create_abs_device(&abs, &[(EV_SYN, SYN_REPORT)]);

    assert_eq!(dev.get_current_slot(), 0);
    assert_eq!(dev.get_slot_value(0, ABS_MT_TOUCH_MINOR), 0);
    let value = 0xab;
    assert_eq!(dev.fetch_slot_value(0, ABS_MT_TOUCH_MINOR), None);
    assert_eq!(value, 0xab);

    assert_eq!(dev.get_slot_value(10, ABS_MT_POSITION_X), 0);
    assert_eq!(dev.get_slot_value(0, ABS_X), 0);

    drop(uidev);
    drop(dev);
}

#[test]
fn test_mt_slot_ranges_invalid() {
    let _guard = lock();
    let mut ev = [NONE; 2];
    let num_slots = 2;
    let abs = [
        abs(ABS_X, 0, 1000),
        abs(ABS_Y, 0, 1000),
        abs(ABS_MT_POSITION_X, 0, 1000),
        abs(ABS_MT_POSITION_Y, 0, 1000),
        abs(ABS_MT_SLOT, 0, num_slots - 1),
    ];

    let (uidev, mut dev) = test_create_abs_device(&abs, &[(EV_SYN, SYN_REPORT)]);

    let (pipe_r, pipe_w) = pipe_nonblock();
    // SAFETY: the pipe outlives the device's use of it.
    let _ = unsafe { dev.change_fd(pipe_r.as_raw_fd()) };

    ev[0].type_ = EV_ABS;
    ev[0].code = ABS_MT_SLOT;
    ev[0].value = num_slots;
    ev[1].type_ = EV_SYN;
    ev[1].code = SYN_REPORT;
    ev[1].value = 0;
    let rc = write_events(&pipe_w, &ev);
    assert_eq!(rc, 2 * input_event_size());

    set_log_function(Some(test_logfunc_ignore_error()));

    next(&mut dev, ReadFlag::NORMAL, &mut ev[0]);
    assert!(event_is_code(&ev[0], EV_ABS, ABS_MT_SLOT));
    assert_eq!(ev[0].value, num_slots - 1);

    // drain the EV_SYN
    next(&mut dev, ReadFlag::NORMAL, &mut ev[0]);

    ev[0].type_ = EV_ABS;
    ev[0].code = ABS_MT_SLOT;
    ev[0].value = -1;
    ev[1].type_ = EV_SYN;
    ev[1].code = SYN_REPORT;
    ev[1].value = 0;
    let rc = write_events(&pipe_w, &ev);
    assert_eq!(rc, 2 * input_event_size());

    next(&mut dev, ReadFlag::NORMAL, &mut ev[0]);
    assert!(event_is_code(&ev[0], EV_ABS, ABS_MT_SLOT));
    assert_eq!(ev[0].value, num_slots - 1);

    assert_eq!(dev.get_current_slot(), num_slots - 1);

    assert_eq!(
        dev.set_event_value(EV_ABS, ABS_MT_SLOT, num_slots),
        Err(Errno::INVAL)
    );
    assert_eq!(
        dev.set_event_value(EV_ABS, ABS_MT_SLOT, -1),
        Err(Errno::INVAL)
    );

    set_log_function(Some(test_logfunc_abort_on_error()));

    drop(uidev);
    drop(dev);
}

fn mt_abs_11_slots() -> [InputAbsinfo; 6] {
    [
        abs(ABS_X, 0, 1000),
        abs(ABS_Y, 0, 1000),
        abs(ABS_MT_POSITION_X, 0, 1000),
        abs(ABS_MT_POSITION_Y, 0, 1000),
        abs(ABS_MT_SLOT, 0, 10),
        abs(ABS_MT_TRACKING_ID, -1, 500),
    ]
}

#[test]
fn test_mt_tracking_id_discard() {
    let _guard = lock();
    let mut ev = NONE;
    let abs = mt_abs_11_slots();

    let (uidev, mut dev) = test_create_abs_device(&abs, &[(EV_SYN, SYN_REPORT)]);

    uidev.event(EV_ABS, ABS_MT_SLOT, 1);
    uidev.event(EV_ABS, ABS_MT_TRACKING_ID, 1);
    uidev.event(EV_SYN, SYN_REPORT, 0);

    // second tracking ID on same slot
    uidev.event(EV_ABS, ABS_MT_TRACKING_ID, 2);
    uidev.event(EV_SYN, SYN_REPORT, 0);

    set_log_function(Some(test_logfunc_ignore_error()));

    let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
    assert_eq!(rc, SUCCESS);
    assert_event(&ev, EV_ABS, ABS_MT_SLOT, 1);

    let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
    assert_eq!(rc, SUCCESS);
    assert_event(&ev, EV_ABS, ABS_MT_TRACKING_ID, 1);

    let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
    assert_eq!(rc, SUCCESS);
    assert_event(&ev, EV_SYN, SYN_REPORT, 0);

    // expect tracking ID discarded

    let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
    assert_eq!(rc, SUCCESS);
    assert_event(&ev, EV_SYN, SYN_REPORT, 0);

    let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
    assert_eq!(rc, eagain());

    set_log_function(Some(test_logfunc_abort_on_error()));

    drop(uidev);
    drop(dev);
}

#[test]
fn test_mt_tracking_id_discard_neg_1() {
    let _guard = lock();
    let mut ev = NONE;
    let abs = mt_abs_11_slots();
    let events = [
        InputEvent {
            type_: EV_ABS,
            code: ABS_MT_TRACKING_ID,
            value: -1,
            ..NONE
        },
        InputEvent {
            type_: EV_SYN,
            code: SYN_REPORT,
            value: 0,
            ..NONE
        },
    ];

    let (pipe_r, pipe_w) = pipe_nonblock();

    let (uidev, mut dev) = test_create_abs_device(&abs, &[(EV_SYN, SYN_REPORT)]);
    uidev.event(EV_ABS, ABS_MT_SLOT, 1);
    uidev.event(EV_ABS, ABS_MT_TRACKING_ID, 1);
    uidev.event(EV_SYN, SYN_REPORT, 0);

    while next(&mut dev, ReadFlag::NORMAL, &mut ev) != eagain() {}

    set_log_function(Some(test_logfunc_ignore_error()));

    // two -1 tracking ids, need to use the pipe here, the kernel will
    // filter it otherwise
    // SAFETY: the pipe outlives the device's use of it.
    let _ = unsafe { dev.change_fd(pipe_r.as_raw_fd()) };

    let rc = write_events(&pipe_w, &events);
    assert_eq!(rc, 2 * input_event_size());
    let rc = write_events(&pipe_w, &events);
    assert_eq!(rc, 2 * input_event_size());

    let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
    assert_eq!(rc, SUCCESS);
    assert_event(&ev, EV_ABS, ABS_MT_TRACKING_ID, -1);
    let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
    assert_eq!(rc, SUCCESS);
    assert_event(&ev, EV_SYN, SYN_REPORT, 0);

    // expect second tracking ID discarded

    let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
    assert_eq!(rc, SUCCESS);
    assert_event(&ev, EV_SYN, SYN_REPORT, 0);

    let rc = next(&mut dev, ReadFlag::NORMAL, &mut ev);
    assert_eq!(rc, eagain());

    set_log_function(Some(test_logfunc_abort_on_error()));

    drop(uidev);
    drop(dev);
}

#[test]
fn test_ev_rep_values() {
    let _guard = lock();

    let delay = 500;
    let period = 200;
    let (uidev, mut dev) = test_create_device(&[
        (EV_KEY, BTN_LEFT),
        (EV_REL, REL_X),
        (EV_REL, REL_Y),
        (EV_SYN, SYN_REPORT),
    ]);

    let _ = dev.enable_event_code(EV_REP, REP_DELAY, Some(CodeData::Rep(delay)));
    let _ = dev.enable_event_code(EV_REP, REP_PERIOD, Some(CodeData::Rep(period)));

    assert!(dev.has_event_type(EV_REP));
    assert!(dev.has_event_code(EV_REP, REP_DELAY));
    assert!(dev.has_event_code(EV_REP, REP_PERIOD));
    assert_eq!(dev.get_event_value(EV_REP, REP_DELAY), 500);
    assert_eq!(dev.get_event_value(EV_REP, REP_PERIOD), 200);

    drop(uidev);
    drop(dev);
}

#[test]
fn test_event_value_setters() {
    let _guard = lock();
    let abs = abs_xy_1000();

    let (uidev, mut dev) = test_create_abs_device(
        &abs,
        &[
            (EV_SYN, SYN_REPORT),
            (EV_REL, REL_X),
            (EV_REL, REL_Y),
            (EV_KEY, BTN_LEFT),
            (EV_KEY, BTN_MIDDLE),
            (EV_KEY, BTN_RIGHT),
            (EV_LED, LED_NUML),
            (EV_LED, LED_CAPSL),
            (EV_SW, SW_HEADPHONE_INSERT),
            (EV_SW, SW_TABLET_MODE),
        ],
    );

    assert_eq!(dev.get_event_value(EV_KEY, BTN_LEFT), 0);
    assert_eq!(dev.get_event_value(EV_ABS, ABS_X), 0);
    assert_eq!(dev.get_event_value(EV_ABS, ABS_Y), 0);
    assert_eq!(dev.get_event_value(EV_REL, REL_X), 0);
    assert_eq!(dev.get_event_value(EV_REL, REL_Y), 0);

    assert_eq!(dev.set_event_value(EV_KEY, BTN_LEFT, 1), Ok(()));
    assert_eq!(dev.set_event_value(EV_KEY, BTN_RIGHT, 1), Ok(()));

    assert_eq!(dev.get_event_value(EV_KEY, BTN_LEFT), 1);
    assert_eq!(dev.get_event_value(EV_KEY, BTN_RIGHT), 1);

    assert_eq!(dev.set_event_value(EV_ABS, ABS_X, 10), Ok(()));
    assert_eq!(dev.set_event_value(EV_ABS, ABS_Y, 20), Ok(()));

    assert_eq!(dev.get_event_value(EV_ABS, ABS_X), 10);
    assert_eq!(dev.get_event_value(EV_ABS, ABS_Y), 20);

    assert_eq!(dev.set_event_value(EV_LED, LED_NUML, 1), Ok(()));
    assert_eq!(dev.set_event_value(EV_LED, LED_CAPSL, 1), Ok(()));

    assert_eq!(dev.get_event_value(EV_LED, LED_NUML), 1);
    assert_eq!(dev.get_event_value(EV_LED, LED_CAPSL), 1);

    assert_eq!(dev.set_event_value(EV_SW, SW_HEADPHONE_INSERT, 1), Ok(()));
    assert_eq!(dev.set_event_value(EV_SW, SW_TABLET_MODE, 1), Ok(()));

    assert_eq!(dev.get_event_value(EV_SW, SW_HEADPHONE_INSERT), 1);
    assert_eq!(dev.get_event_value(EV_SW, SW_TABLET_MODE), 1);

    drop(uidev);
    drop(dev);
}

#[test]
fn test_event_value_setters_invalid() {
    let _guard = lock();
    let abs = abs_xy_1000();

    let (uidev, mut dev) = test_create_abs_device(
        &abs,
        &[
            (EV_SYN, SYN_REPORT),
            (EV_REL, REL_X),
            (EV_REL, REL_Y),
            (EV_KEY, BTN_LEFT),
            (EV_KEY, BTN_MIDDLE),
            (EV_KEY, BTN_RIGHT),
        ],
    );

    assert_eq!(dev.set_event_value(EV_REL, REL_X, 1), Err(Errno::INVAL));
    assert_eq!(dev.set_event_value(EV_SW, SW_DOCK, 1), Err(Errno::INVAL));
    assert_eq!(dev.set_event_value(EV_ABS, ABS_Z, 1), Err(Errno::INVAL));
    assert_eq!(dev.set_event_value(EV_MAX + 1, 0, 1), Err(Errno::INVAL));
    assert_eq!(
        dev.set_event_value(EV_SYN, SYN_REPORT, 0),
        Err(Errno::INVAL)
    );

    drop(uidev);
    drop(dev);
}

#[test]
fn test_event_mt_value_setters() {
    let _guard = lock();
    let abs = mt_abs_3_slots();

    let (uidev, mut dev) = test_create_abs_device(&abs, &[(EV_SYN, SYN_REPORT)]);

    assert_eq!(dev.set_slot_value(1, ABS_MT_POSITION_X, 1), Ok(()));
    assert_eq!(dev.set_slot_value(1, ABS_MT_POSITION_Y, 2), Ok(()));
    assert_eq!(dev.set_slot_value(0, ABS_MT_POSITION_X, 3), Ok(()));
    assert_eq!(dev.set_slot_value(0, ABS_MT_POSITION_Y, 4), Ok(()));

    assert_eq!(dev.get_slot_value(1, ABS_MT_POSITION_X), 1);
    assert_eq!(dev.get_slot_value(1, ABS_MT_POSITION_Y), 2);
    assert_eq!(dev.get_slot_value(0, ABS_MT_POSITION_X), 3);
    assert_eq!(dev.get_slot_value(0, ABS_MT_POSITION_Y), 4);

    assert_eq!(dev.set_slot_value(1, ABS_MT_SLOT, 1), Ok(()));
    assert_eq!(dev.get_slot_value(1, ABS_MT_SLOT), 1);
    assert_eq!(dev.get_current_slot(), 1);

    drop(uidev);
    drop(dev);
}

#[test]
fn test_event_mt_value_setters_invalid() {
    let _guard = lock();
    let abs = mt_abs_3_slots();

    let (uidev, mut dev) = test_create_abs_device(&abs, &[(EV_SYN, SYN_REPORT)]);

    // invalid axis
    assert_eq!(dev.set_slot_value(1, ABS_Z, 1), Err(Errno::INVAL));
    // valid, but non-mt axis
    assert_eq!(dev.set_slot_value(1, ABS_X, 1), Err(Errno::INVAL));
    // invalid mt axis
    assert_eq!(dev.set_slot_value(1, ABS_MT_PRESSURE, 1), Err(Errno::INVAL));
    // invalid slot no
    assert_eq!(dev.set_slot_value(4, ABS_X, 1), Err(Errno::INVAL));

    drop(uidev);
    drop(dev);
}

#[test]
fn test_event_mt_value_setters_current_slot() {
    let _guard = lock();
    let abs = mt_abs_3_slots();

    let (uidev, mut dev) = test_create_abs_device(&abs, &[(EV_SYN, SYN_REPORT)]);

    // set_event_value/get_event_value works on the current slot

    assert_eq!(dev.get_current_slot(), 0);
    assert_eq!(dev.set_event_value(EV_ABS, ABS_MT_POSITION_X, 1), Ok(()));
    assert_eq!(dev.get_event_value(EV_ABS, ABS_MT_POSITION_X), 1);
    assert_eq!(dev.get_slot_value(0, ABS_MT_POSITION_X), 1);

    assert_eq!(dev.set_event_value(EV_ABS, ABS_MT_SLOT, 1), Ok(()));
    assert_eq!(dev.get_current_slot(), 1);
    assert_eq!(dev.set_event_value(EV_ABS, ABS_MT_POSITION_X, 2), Ok(()));
    assert_eq!(dev.get_event_value(EV_ABS, ABS_MT_POSITION_X), 2);
    assert_eq!(dev.get_slot_value(1, ABS_MT_POSITION_X), 2);

    // set slot 0, but current is still slot 1
    assert_eq!(dev.set_slot_value(0, ABS_MT_POSITION_X, 3), Ok(()));
    assert_eq!(dev.get_event_value(EV_ABS, ABS_MT_POSITION_X), 2);

    assert_eq!(dev.set_event_value(EV_ABS, ABS_MT_SLOT, 0), Ok(()));
    assert_eq!(dev.get_current_slot(), 0);
    assert_eq!(dev.get_event_value(EV_ABS, ABS_MT_POSITION_X), 3);

    drop(uidev);
    drop(dev);
}
