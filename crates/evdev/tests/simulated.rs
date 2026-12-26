// HyperTK porting idiom, no upstream counterpart: tests of SimDevice's
// emulation of the kernel's input core, uinput and evdev client buffers
// (the behavior libevdev's tests rely on, checked directly).

use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};

use hypertk_evdev::*;

fn absinfo(min: i32, max: i32, fuzz: i32) -> Option<CodeData> {
    Some(CodeData::Abs(InputAbsinfo {
        value: 0,
        minimum: min,
        maximum: max,
        fuzz,
        flat: 0,
        resolution: 0,
    }))
}

fn mouse() -> SimDevice {
    let mut dev = Evdev::new();
    dev.set_name("simulated mouse");
    for code in [REL_X, REL_Y] {
        dev.enable_event_code(EV_REL, code, None).unwrap();
    }
    for code in [BTN_LEFT, BTN_RIGHT] {
        dev.enable_event_code(EV_KEY, code, None).unwrap();
    }
    SimDevice::create_from_device(&dev)
}

fn keyboard() -> SimDevice {
    let mut dev = Evdev::new();
    dev.set_name("simulated keyboard");
    for code in [KEY_RESERVED, KEY_A, KEY_B] {
        dev.enable_event_code(EV_KEY, code, None).unwrap();
    }
    dev.enable_event_code(EV_LED, LED_CAPSL, None).unwrap();
    dev.enable_event_type(EV_REP).unwrap();
    SimDevice::create_from_device(&dev)
}

fn touchpad(fuzz: i32) -> SimDevice {
    let mut dev = Evdev::new();
    dev.set_name("simulated touchpad");
    dev.enable_event_code(EV_ABS, ABS_X, absinfo(0, 1000, fuzz))
        .unwrap();
    dev.enable_event_code(EV_ABS, ABS_MT_SLOT, absinfo(0, 2, 0))
        .unwrap();
    dev.enable_event_code(EV_ABS, ABS_MT_TRACKING_ID, absinfo(-1, 0xffff, 0))
        .unwrap();
    dev.enable_event_code(EV_ABS, ABS_MT_POSITION_X, absinfo(0, 1000, fuzz))
        .unwrap();
    SimDevice::create_from_device(&dev)
}

/// A client of `sim` with its fd (the fd must outlive the device).
fn client(sim: &SimDevice) -> (OwnedFd, Evdev) {
    let fd = sim.open().unwrap();
    // SAFETY: the caller keeps `fd` alive as long as the device.
    let dev = unsafe { Evdev::new_from_fd(fd.as_raw_fd()) }.unwrap();
    (fd, dev)
}

fn drain(dev: &mut Evdev) -> Vec<(u16, u16, i32)> {
    let mut out = Vec::new();
    while let Ok((_, ev)) = dev.next_event(ReadFlag::NORMAL) {
        out.push((ev.type_, ev.code, ev.value));
    }
    out
}

fn frame(sim: &SimDevice, events: &[(u16, u16, i32)]) {
    for &(t, c, v) in events {
        sim.write_event(t, c, v);
    }
    sim.write_event(EV_SYN, SYN_REPORT, 0);
}

fn readable(fd: BorrowedFd<'_>) -> bool {
    let mut fds = [rustix::event::PollFd::new(
        &fd,
        rustix::event::PollFlags::IN,
    )];
    let zero = rustix::time::Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    rustix::event::poll(&mut fds, Some(&zero)).unwrap() > 0
}

#[test]
fn registration_follows_uinput() {
    let sim = keyboard();
    let (_fd, dev) = client(&sim);
    assert!(!dev.has_event_code(EV_KEY, KEY_RESERVED));
    assert!(dev.has_event_code(EV_KEY, KEY_A));
    assert_eq!(dev.get_repeat(), Some((250, 33)));
    assert_eq!(dev.get_driver_version(), EV_VERSION);
    assert_eq!(dev.get_phys(), None);
    assert_eq!(dev.get_uniq(), None);
}

#[test]
fn fd_is_readable_with_a_complete_packet() {
    let sim = mouse();
    let (fd, mut dev) = client(&sim);
    assert!(!readable(fd.as_fd()));
    sim.write_event(EV_REL, REL_X, 1);
    assert!(!readable(fd.as_fd()), "an incomplete frame is not readable");
    sim.write_event(EV_SYN, SYN_REPORT, 0);
    assert!(readable(fd.as_fd()));
    assert_eq!(
        drain(&mut dev),
        vec![(EV_REL, REL_X, 1), (EV_SYN, SYN_REPORT, 0)]
    );
    assert!(!readable(fd.as_fd()));
}

#[test]
fn input_core_filters_values() {
    let sim = mouse();
    let (_fd, mut dev) = client(&sim);
    // relative motion of 0 and an unchanged key are dropped, a frame left
    // empty is not delivered
    frame(&sim, &[(EV_REL, REL_X, 0), (EV_KEY, BTN_LEFT, 0)]);
    assert!(drain(&mut dev).is_empty());
    frame(&sim, &[(EV_KEY, BTN_LEFT, 1), (EV_KEY, BTN_LEFT, 1)]);
    assert_eq!(
        drain(&mut dev),
        vec![(EV_KEY, BTN_LEFT, 1), (EV_SYN, SYN_REPORT, 0)]
    );
    // autorepeat passes without changing the state
    frame(&sim, &[(EV_KEY, BTN_LEFT, 2)]);
    assert_eq!(
        drain(&mut dev),
        vec![(EV_KEY, BTN_LEFT, 2), (EV_SYN, SYN_REPORT, 0)]
    );
    // codes the device does not have are dropped
    frame(&sim, &[(EV_KEY, BTN_MIDDLE, 1), (EV_REL, REL_WHEEL, 1)]);
    assert!(drain(&mut dev).is_empty());
}

#[test]
fn slot_events_are_lazy() {
    let sim = touchpad(0);
    let (_fd, mut dev) = client(&sim);
    // selecting the current slot or a slot without events reports nothing
    frame(
        &sim,
        &[
            (EV_ABS, ABS_MT_SLOT, 1),
            (EV_ABS, ABS_MT_SLOT, 0),
            (EV_ABS, ABS_MT_TRACKING_ID, 4),
        ],
    );
    assert_eq!(
        drain(&mut dev),
        vec![(EV_ABS, ABS_MT_TRACKING_ID, 4), (EV_SYN, SYN_REPORT, 0)]
    );
    frame(
        &sim,
        &[
            (EV_ABS, ABS_MT_SLOT, 2),
            (EV_ABS, ABS_X, 5),
            (EV_ABS, ABS_MT_POSITION_X, 7),
        ],
    );
    assert_eq!(
        drain(&mut dev),
        vec![
            (EV_ABS, ABS_X, 5),
            (EV_ABS, ABS_MT_SLOT, 2),
            (EV_ABS, ABS_MT_POSITION_X, 7),
            (EV_SYN, SYN_REPORT, 0)
        ]
    );
    // per-slot values are filtered per slot
    frame(
        &sim,
        &[
            (EV_ABS, ABS_MT_POSITION_X, 7),
            (EV_ABS, ABS_MT_SLOT, 0),
            (EV_ABS, ABS_MT_POSITION_X, 7),
        ],
    );
    assert_eq!(
        drain(&mut dev),
        vec![
            (EV_ABS, ABS_MT_SLOT, 0),
            (EV_ABS, ABS_MT_POSITION_X, 7),
            (EV_SYN, SYN_REPORT, 0)
        ]
    );
    assert_eq!(sim.get_slot_value(2, ABS_MT_POSITION_X), Some(7));
    assert_eq!(sim.abs_info(ABS_MT_SLOT).map(|a| a.value), Some(0));
}

#[test]
fn fuzz_filters_absolute_axes() {
    let sim = touchpad(8);
    let (_fd, mut dev) = client(&sim);
    frame(&sim, &[(EV_ABS, ABS_X, 100)]);
    assert_eq!(
        drain(&mut dev),
        vec![(EV_ABS, ABS_X, 100), (EV_SYN, SYN_REPORT, 0)]
    );
    // within half the fuzz: dropped
    frame(&sim, &[(EV_ABS, ABS_X, 103)]);
    assert!(drain(&mut dev).is_empty());
    // within the fuzz: a quarter of the way
    frame(&sim, &[(EV_ABS, ABS_X, 106)]);
    assert_eq!(
        drain(&mut dev),
        vec![(EV_ABS, ABS_X, 101), (EV_SYN, SYN_REPORT, 0)]
    );
    // within twice the fuzz: half of the way
    frame(&sim, &[(EV_ABS, ABS_X, 113)]);
    assert_eq!(
        drain(&mut dev),
        vec![(EV_ABS, ABS_X, 107), (EV_SYN, SYN_REPORT, 0)]
    );
    // beyond: unfiltered
    frame(&sim, &[(EV_ABS, ABS_X, 200)]);
    assert_eq!(
        drain(&mut dev),
        vec![(EV_ABS, ABS_X, 200), (EV_SYN, SYN_REPORT, 0)]
    );
}

#[test]
fn overflow_keeps_the_newest_event_behind_syn_dropped() {
    let sim = mouse();
    sim.set_buffer_size(8);
    let (_fd, mut dev) = client(&sim);
    for i in 1..=5 {
        frame(&sim, &[(EV_REL, REL_X, i)]);
    }
    let first = dev.next_event(ReadFlag::NORMAL).unwrap();
    assert_eq!((first.0, first.1.code), (ReadStatus::Sync, SYN_DROPPED));
}

#[test]
fn default_buffer_overflows_like_evdev() {
    let sim = mouse();
    let (_fd, mut dev) = client(&sim);
    // a mouse frame is estimated at 10 events, so the buffer holds 128
    for i in 1..=63 {
        frame(&sim, &[(EV_REL, REL_X, i)]);
    }
    assert_eq!(
        dev.next_event(ReadFlag::NORMAL).unwrap().0,
        ReadStatus::Success
    );
    let _ = drain(&mut dev);
    for i in 1..=64 {
        frame(&sim, &[(EV_REL, REL_X, i)]);
    }
    assert_eq!(
        dev.next_event(ReadFlag::NORMAL).unwrap().0,
        ReadStatus::Sync
    );
}

#[test]
fn state_ioctls_flush_pending_events_of_their_type() {
    let sim = mouse();
    let fd = sim.open().unwrap();
    frame(&sim, &[(EV_KEY, BTN_LEFT, 1), (EV_REL, REL_X, 1)]);
    frame(&sim, &[(EV_KEY, BTN_RIGHT, 1)]);
    // libevdev_set_fd reads the key state, which removes the key events
    // and the report they leave empty
    // SAFETY: `fd` outlives `dev`.
    let mut dev = unsafe { Evdev::new_from_fd(fd.as_raw_fd()) }.unwrap();
    assert_eq!(dev.get_event_value(EV_KEY, BTN_LEFT), 1);
    assert_eq!(
        drain(&mut dev),
        vec![(EV_REL, REL_X, 1), (EV_SYN, SYN_REPORT, 0)]
    );
}

#[test]
fn clock_change_replaces_pending_events() {
    let sim = mouse();
    let (_fd, mut dev) = client(&sim);
    frame(&sim, &[(EV_REL, REL_X, 1)]);
    dev.set_clock_id(CLOCK_MONOTONIC).unwrap();
    // the SYN_DROPPED becomes readable with the next report
    assert_eq!(dev.next_event(ReadFlag::NORMAL).err(), Some(Errno::AGAIN));
    frame(&sim, &[(EV_REL, REL_Y, 1)]);
    let (status, ev) = dev.next_event(ReadFlag::NORMAL).unwrap();
    assert_eq!((status, ev.code), (ReadStatus::Sync, SYN_DROPPED));
}

#[test]
fn grab_is_exclusive_and_injection_still_works() {
    let sim = keyboard();
    let (_fd1, mut a) = client(&sim);
    let (_fd2, mut b) = client(&sim);
    a.grab(GrabMode::Grab).unwrap();
    assert!(sim.is_grabbed());
    assert_eq!(b.grab(GrabMode::Grab), Err(Errno::BUSY));
    // a write by the client without the grab still reaches the input core
    b.write_events(&[
        InputEvent::new(0, 0, EV_KEY, KEY_A, 1),
        InputEvent::new(0, 0, EV_SYN, SYN_REPORT, 0),
    ])
    .unwrap();
    assert_eq!(
        drain(&mut a),
        vec![(EV_KEY, KEY_A, 1), (EV_SYN, SYN_REPORT, 0)]
    );
    assert!(drain(&mut b).is_empty());
    a.grab(GrabMode::Ungrab).unwrap();
    assert!(!sim.is_grabbed());
}

#[test]
fn closing_the_fd_closes_the_client() {
    let sim = mouse();
    let (fd, mut dev) = client(&sim);
    dev.grab(GrabMode::Grab).unwrap();
    assert_eq!(sim.client_count(), 1);
    drop(fd);
    assert_eq!(sim.client_count(), 0);
    assert!(!sim.is_grabbed());
    assert_eq!(dev.next_event(ReadFlag::NORMAL).err(), Some(Errno::BADF));
}

#[test]
fn led_writes_reach_every_client() {
    let sim = keyboard();
    let (_fd1, mut a) = client(&sim);
    let (_fd2, mut b) = client(&sim);
    a.kernel_set_led_value(LED_CAPSL, LedValue::On).unwrap();
    assert_eq!(sim.get_event_value(EV_LED, LED_CAPSL), 1);
    assert_eq!(
        drain(&mut b),
        vec![(EV_LED, LED_CAPSL, 1), (EV_SYN, SYN_REPORT, 0)]
    );
    assert_eq!(
        drain(&mut a),
        vec![(EV_LED, LED_CAPSL, 1), (EV_SYN, SYN_REPORT, 0)]
    );
}

#[test]
fn slot_count_cannot_change() {
    let sim = touchpad(0);
    let (_fd, mut dev) = client(&sim);
    let abs = *dev.get_abs_info(ABS_MT_SLOT).unwrap();
    assert_eq!(
        dev.kernel_set_abs_info(ABS_MT_SLOT, &abs),
        Err(Errno::INVAL)
    );
}

#[test]
fn large_frames_are_split() {
    let mut desc = Evdev::new();
    desc.enable_event_code(EV_REL, REL_X, None).unwrap();
    for code in KEY_A..KEY_A + 20 {
        desc.enable_event_code(EV_KEY, code, None).unwrap();
    }
    let sim = SimDevice::create_from_device(&desc);
    let (_fd, mut dev) = client(&sim);
    // the estimate is 1 + 1 + 7 events, so a frame of 20 keys is passed early
    let keys: Vec<(u16, u16, i32)> = (KEY_A..KEY_A + 20).map(|c| (EV_KEY, c, 1)).collect();
    frame(&sim, &keys);
    let events = drain(&mut dev);
    let reports = events.iter().filter(|e| e.1 == SYN_REPORT).count();
    assert!(reports > 1, "{events:?}");
    assert_eq!(events.iter().filter(|e| e.0 == EV_KEY).count(), 20);
}

#[test]
fn inject_syn_dropped_resyncs() {
    let sim = keyboard();
    let (_fd, mut dev) = client(&sim);
    frame(&sim, &[(EV_KEY, KEY_A, 1)]);
    sim.inject_syn_dropped();
    let (status, ev) = dev.next_event(ReadFlag::NORMAL).unwrap();
    assert_eq!((status, ev.code), (ReadStatus::Sync, SYN_DROPPED));
    let (status, ev) = dev.next_event(ReadFlag::SYNC).unwrap();
    assert_eq!(
        (status, ev.type_, ev.code, ev.value),
        (ReadStatus::Sync, EV_KEY, KEY_A, 1)
    );
}

fn times(dev: &mut Evdev) -> Vec<(i64, i64)> {
    let mut out = Vec::new();
    while let Ok((_, ev)) = dev.next_event(ReadFlag::NORMAL) {
        out.push((ev.input_event_sec, ev.input_event_usec));
    }
    out
}

#[test]
fn clients_on_one_clock_share_the_batch_time() {
    let sim = mouse();
    let (_fd1, mut a) = client(&sim);
    let (_fd2, mut b) = client(&sim);
    for _ in 0..50 {
        frame(&sim, &[(EV_REL, REL_X, 1)]);
    }
    let (ta, tb) = (times(&mut a), times(&mut b));
    assert_eq!(ta.len(), 100);
    assert_eq!(ta, tb);
}

#[test]
fn clients_on_different_clocks_get_the_batch_time_of_their_clock() {
    let sim = mouse();
    let (_fd1, mut a) = client(&sim);
    let (_fd2, mut b) = client(&sim);
    a.set_clock_id(CLOCK_MONOTONIC).unwrap();
    b.set_clock_id(CLOCK_MONOTONIC).unwrap();
    let (_fd3, mut c) = client(&sim);
    frame(&sim, &[(EV_REL, REL_X, 1)]);
    let (ta, tb, tc) = (times(&mut a), times(&mut b), times(&mut c));
    assert_eq!(ta, tb);
    assert_eq!(ta.len(), tc.len());
    // the realtime client's timestamps lie decades after the monotonic ones
    assert!(tc[0].0 > ta[0].0);
}

#[test]
fn syn_dropped_injection_shares_the_time() {
    let sim = keyboard();
    let (_fd1, mut a) = client(&sim);
    let (_fd2, mut b) = client(&sim);
    sim.inject_syn_dropped();
    let (_, ea) = a.next_event(ReadFlag::NORMAL).unwrap();
    let (_, eb) = b.next_event(ReadFlag::NORMAL).unwrap();
    assert_eq!(ea.code, SYN_DROPPED);
    assert_eq!(
        (ea.input_event_sec, ea.input_event_usec),
        (eb.input_event_sec, eb.input_event_usec)
    );
}

fn sysrq_keyboard() -> SimDevice {
    let mut dev = Evdev::new();
    dev.set_name("simulated sysrq keyboard");
    for code in [KEY_LEFTALT, KEY_RIGHTALT, KEY_SYSRQ, KEY_B] {
        dev.enable_event_code(EV_KEY, code, None).unwrap();
    }
    SimDevice::create_from_device(&dev)
}

const REPORT: (u16, u16, i32) = (EV_SYN, SYN_REPORT, 0);

#[test]
fn sysrq_filter_releases_alt_and_reinjects_alt_sysrq() {
    let sim = sysrq_keyboard();
    let (_fd, mut dev) = client(&sim);
    frame(&sim, &[(EV_KEY, KEY_LEFTALT, 1), (EV_KEY, KEY_SYSRQ, 1)]);
    assert_eq!(
        drain(&mut dev),
        vec![
            (EV_KEY, KEY_LEFTALT, 1),
            REPORT,
            (EV_KEY, KEY_LEFTALT, 0),
            REPORT
        ]
    );
    frame(&sim, &[(EV_KEY, KEY_LEFTALT, 0), (EV_KEY, KEY_SYSRQ, 0)]);
    assert_eq!(
        drain(&mut dev),
        vec![
            (EV_KEY, KEY_LEFTALT, 1),
            (EV_KEY, KEY_SYSRQ, 1),
            REPORT,
            (EV_KEY, KEY_SYSRQ, 0),
            (EV_KEY, KEY_LEFTALT, 0),
            REPORT
        ]
    );
    assert_eq!(sim.get_event_value(EV_KEY, KEY_LEFTALT), 0);
    assert_eq!(sim.get_event_value(EV_KEY, KEY_SYSRQ), 0);
}

#[test]
fn sysrq_filter_swallows_an_action_key() {
    let sim = sysrq_keyboard();
    let (_fd, mut dev) = client(&sim);
    frame(&sim, &[(EV_KEY, KEY_RIGHTALT, 1)]);
    frame(&sim, &[(EV_KEY, KEY_SYSRQ, 1)]);
    frame(&sim, &[(EV_KEY, KEY_B, 1)]);
    frame(&sim, &[(EV_KEY, KEY_B, 0)]);
    frame(&sim, &[(EV_KEY, KEY_SYSRQ, 0)]);
    frame(&sim, &[(EV_KEY, KEY_RIGHTALT, 0)]);
    // no reinjection after an action key; the keys after the sequence pass again
    frame(&sim, &[(EV_KEY, KEY_B, 1)]);
    assert_eq!(
        drain(&mut dev),
        vec![
            (EV_KEY, KEY_RIGHTALT, 1),
            REPORT,
            (EV_KEY, KEY_RIGHTALT, 0),
            REPORT,
            (EV_KEY, KEY_B, 1),
            REPORT
        ]
    );
}

#[test]
fn sysrq_without_alt_passes() {
    let sim = sysrq_keyboard();
    let (_fd, mut dev) = client(&sim);
    frame(&sim, &[(EV_KEY, KEY_SYSRQ, 1)]);
    frame(&sim, &[(EV_KEY, KEY_SYSRQ, 0)]);
    assert_eq!(
        drain(&mut dev),
        vec![
            (EV_KEY, KEY_SYSRQ, 1),
            REPORT,
            (EV_KEY, KEY_SYSRQ, 0),
            REPORT
        ]
    );
}

#[test]
fn grab_bypasses_the_sysrq_filter() {
    let sim = sysrq_keyboard();
    let (_fd, mut dev) = client(&sim);
    dev.grab(GrabMode::Grab).unwrap();
    frame(&sim, &[(EV_KEY, KEY_LEFTALT, 1), (EV_KEY, KEY_SYSRQ, 1)]);
    frame(&sim, &[(EV_KEY, KEY_LEFTALT, 0), (EV_KEY, KEY_SYSRQ, 0)]);
    assert_eq!(
        drain(&mut dev),
        vec![
            (EV_KEY, KEY_LEFTALT, 1),
            (EV_KEY, KEY_SYSRQ, 1),
            REPORT,
            (EV_KEY, KEY_LEFTALT, 0),
            (EV_KEY, KEY_SYSRQ, 0),
            REPORT
        ]
    );
}
