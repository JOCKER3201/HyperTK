// Ported from libevdev 1.13.7 (MIT):
//   test/test-int-queue.c
// See LICENSES/libevdev-MIT.txt.
//
// PORT: the queue of `struct libevdev` is `hypertk_evdev::libevdev_int::EventQueue`; memset patterns fill every member of an event with the byte.
// PORT: pointer identity checks compare against the queue storage.

use hypertk_evdev::Errno;
use hypertk_evdev::InputEvent;
use hypertk_evdev::libevdev_int::EventQueue;

/// `memset(e, byte, sizeof(*e))`.
fn fill(e: &mut InputEvent, byte: u8) {
    *e = pattern(byte);
}

fn pattern(byte: u8) -> InputEvent {
    InputEvent {
        input_event_sec: i64::from_ne_bytes([byte; 8]),
        input_event_usec: i64::from_ne_bytes([byte; 8]),
        type_: u16::from_ne_bytes([byte; 2]),
        code: u16::from_ne_bytes([byte; 2]),
        value: i32::from_ne_bytes([byte; 4]),
    }
}

#[test]
fn test_queue_alloc() {
    let mut dev = EventQueue::default();

    let rc = dev.queue_alloc(0);
    assert_eq!(rc, Err(Errno::NOMEM));

    let rc = dev.queue_alloc(100);
    assert_eq!(rc, Ok(()));

    assert_eq!(dev.queue_size(), 100);
    assert_eq!(dev.queue_num_elements(), 0);

    dev.queue_free();
    assert_eq!(dev.queue_size(), 0);
    assert_eq!(dev.queue_num_elements(), 0);
}

#[test]
fn test_queue_sizes() {
    let mut dev = EventQueue::default();

    let _ = dev.queue_alloc(0);
    assert_eq!(dev.queue_num_elements(), 0);
    assert_eq!(dev.queue_num_free_elements(), 0);
    assert_eq!(dev.queue_size(), 0);

    let _ = dev.queue_alloc(100);
    assert_eq!(dev.queue_num_elements(), 0);
    assert_eq!(dev.queue_num_free_elements(), 100);
    assert_eq!(dev.queue_size(), 100);

    dev.queue_free();

    assert_eq!(dev.queue_num_elements(), 0);
    assert_eq!(dev.queue_num_free_elements(), 0);
    assert_eq!(dev.queue_size(), 0);
}

#[test]
fn test_queue_push() {
    let mut dev = EventQueue::default();

    let _ = dev.queue_alloc(0);
    let ev = dev.queue_push().map(|e| e as *const InputEvent);
    assert!(ev.is_none());

    let _ = dev.queue_alloc(2);
    let ev = dev.queue_push().map(|e| e as *const InputEvent);
    assert_eq!(ev, Some(dev.queue().as_ptr()));
    assert_eq!(dev.queue_num_elements(), 1);
    assert_eq!(dev.queue_num_free_elements(), 1);

    let ev = dev.queue_push().map(|e| e as *const InputEvent);
    assert_eq!(ev, Some(dev.queue().as_ptr().wrapping_add(1)));

    let ev = dev.queue_push().map(|e| e as *const InputEvent);
    assert!(ev.is_none());

    dev.queue_free();
    let ev = dev.queue_push().map(|e| e as *const InputEvent);
    assert!(ev.is_none());
}

#[test]
fn test_queue_pop() {
    let mut dev = EventQueue::default();

    let _ = dev.queue_alloc(0);
    let rc = dev.queue_pop();
    assert!(rc.is_none());

    let _ = dev.queue_alloc(2);
    let e = dev.queue_push().expect("room");
    fill(e, 0xab);
    assert_eq!(dev.queue_num_elements(), 1);
    assert_eq!(dev.queue_num_free_elements(), 1);

    let ev = dev.queue_pop();
    assert!(ev.is_some());
    let tmp = pattern(0xab);
    assert_eq!(ev, Some(tmp));

    assert_eq!(dev.queue_num_elements(), 0);
    assert_eq!(dev.queue_num_free_elements(), 2);

    let rc = dev.queue_pop();
    assert!(rc.is_none());

    dev.queue_free();
}

#[test]
fn test_queue_peek() {
    let mut dev = EventQueue::default();

    let _ = dev.queue_alloc(0);
    let rc = dev.queue_peek(0);
    assert!(rc.is_none());

    let _ = dev.queue_alloc(2);
    let e = dev.queue_push().expect("room");
    fill(e, 0xab);

    let ev = dev.queue_peek(0);
    assert_eq!(ev, Some(pattern(0xab)));

    assert_eq!(dev.queue_num_elements(), 1);
    let e = dev.queue_push().expect("room");
    fill(e, 0xbc);

    let ev = dev.queue_peek(1);
    assert_eq!(ev, Some(pattern(0xbc)));

    let ev = dev.queue_peek(0);
    assert_eq!(ev, Some(pattern(0xab)));

    assert_eq!(dev.queue_num_elements(), 2);

    dev.queue_free();
}

#[test]
fn test_queue_shift() {
    let mut dev = EventQueue::default();

    assert!(dev.queue_shift().is_none());

    let _ = dev.queue_alloc(10);
    assert!(dev.queue_shift().is_none());

    let first = dev.queue_push().expect("room");
    fill(first, 0xab);
    let e1 = *first;

    let second = dev.queue_push().expect("room");
    fill(second, 0x12);
    let e2 = *second;

    let ev = dev.queue_shift();
    assert_eq!(ev, Some(e1));

    let ev = dev.queue_shift();
    assert_eq!(ev, Some(e2));

    assert!(dev.queue_shift().is_none());

    dev.queue_free();
}

#[test]
fn test_queue_shift_multiple() {
    let mut dev = EventQueue::default();
    let mut ev = [InputEvent::default()];
    let mut events = [InputEvent::default(); 5];

    assert_eq!(dev.queue_shift_multiple(1, Some(&mut ev)), 0);
    assert_eq!(dev.queue_shift_multiple(0, Some(&mut ev)), 0);

    let _ = dev.queue_alloc(10);
    assert_eq!(dev.queue_shift_multiple(1, Some(&mut ev)), 0);
    assert_eq!(dev.queue_shift_multiple(0, Some(&mut ev)), 0);

    let first = dev.queue_push().expect("room");
    fill(first, 0xab);
    let e1 = *first;

    let second = dev.queue_push().expect("room");
    fill(second, 0x12);
    let e2 = *second;

    let rc = dev.queue_shift_multiple(5, Some(&mut events));
    assert_eq!(rc, 2);
    assert_eq!(events[0], e1);
    assert_eq!(events[1], e2);

    let first = dev.queue_push().expect("room");
    fill(first, 0xab);
    let e1 = *first;

    let second = dev.queue_push().expect("room");
    fill(second, 0x12);
    let e2 = *second;

    let rc = dev.queue_shift_multiple(1, Some(&mut events));
    assert_eq!(rc, 1);
    assert_eq!(events[0], e1);

    let rc = dev.queue_shift_multiple(1, Some(&mut events));
    assert_eq!(rc, 1);
    assert_eq!(events[0], e2);

    assert_eq!(dev.queue_shift_multiple(1, Some(&mut events)), 0);

    dev.queue_free();
}

#[test]
fn test_queue_next_element() {
    let mut dev = EventQueue::default();

    let _ = dev.queue_alloc(0);
    let first = dev.queue_next_element();
    assert!(first.is_none());

    let _ = dev.queue_alloc(2);
    let first = dev.queue_next_element().expect("room");
    fill(first, 0xab);

    let second = dev.queue_next_element().expect("room");
    fill(second, 0xbc);

    // queue_next_element does not advance, so we overwrite
    assert_eq!(dev.queue()[0], pattern(0xbc));

    assert_eq!(dev.queue_num_elements(), 0);

    let first = dev.queue_next_element().expect("room");
    fill(first, 0xab);

    dev.queue_set_num_elements(1);
    assert_eq!(dev.queue_num_elements(), 1);

    let second = dev.queue_next_element().expect("room");
    fill(second, 0xbc);

    assert_eq!(dev.queue()[0], pattern(0xab));

    dev.queue_free();
}

#[test]
fn test_queue_set_num_elements() {
    let mut dev = EventQueue::default();

    let _ = dev.queue_alloc(0);
    assert!(!dev.queue_set_num_elements(1));

    let _ = dev.queue_alloc(2);
    assert!(!dev.queue_set_num_elements(3));
    assert!(dev.queue_set_num_elements(2));

    dev.queue_free();
}
