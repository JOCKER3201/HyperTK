// HyperTK integration test, no upstream counterpart.
//
// The virtual keyboard when its keymap cannot be sent: a test binary of its
// own, because it runs the process out of file descriptors for a moment
// (the memfd of the keymap fails with EMFILE), which would break tests
// running beside it. Expected values come from virtual-keyboard-unstable-v1
// (the compositor interprets keys with the last keymap it received) and
// the XKB keysym names the keymap uses (`U017C` for U+017C).

mod im_support;

use std::fs::File;

use hypertk_protocols::wayland::{CcWlSeat, WL_SEAT_INTERFACE};
use hypertk_svc_wayland::{Error, VirtualKeyboard};
use im_support::{Fake, Offer, Request};
use rustix::process::{Resource, Rlimit, getrlimit, setrlimit};

/// Runs `body` while no file descriptor can be opened: the soft limit is
/// lowered and every free descriptor below it is taken.
fn without_free_descriptors<T>(body: impl FnOnce() -> T) -> T {
    let saved = getrlimit(Resource::Nofile);
    setrlimit(
        Resource::Nofile,
        Rlimit {
            current: Some(256),
            maximum: saved.maximum,
        },
    )
    .expect("lower the descriptor limit");
    let null = File::open("/dev/null").expect("open /dev/null");
    let mut taken = Vec::new();
    loop {
        match null.try_clone() {
            Ok(file) => taken.push(file),
            Err(error) if error.raw_os_error() == Some(rustix::io::Errno::MFILE.raw_os_error()) => {
                break;
            }
            Err(error) => panic!("dup: {error}"),
        }
        assert!(taken.len() < 4096, "the limit does not hold");
    }
    let result = body();
    drop(taken);
    drop(null);
    setrlimit(Resource::Nofile, saved).expect("restore the descriptor limit");
    result
}

#[test]
fn a_keymap_that_could_not_be_sent_is_sent_before_the_next_key() {
    let fake = Fake::start(
        "im_keymap_failure",
        Offer {
            input_method: false,
            virtual_keyboard: true,
        },
    );
    let _event_loop = fake.event_loop();
    let seat = CcWlSeat::new(
        fake.globals
            .bind(&WL_SEAT_INTERFACE, 1..=5)
            .expect("bind wl_seat"),
    );
    let keyboard = VirtualKeyboard::new(&fake.conn, &fake.globals, &seat).expect("keyboard");
    fake.roundtrip();
    fake.recorder.clear();

    // The keymap holding 'ż' cannot be written: nothing is typed.
    let failed = without_free_descriptors(|| keyboard.type_text("ż"));
    assert!(matches!(failed, Err(Error::Io(_))), "{failed:?}");
    fake.roundtrip();
    assert_eq!(fake.recorder.all(), [], "nothing reached the compositor");

    // The same character again: its keymap must reach the compositor before
    // its key, or the key would be read with a keymap that lacks it.
    keyboard.type_text("ż").expect("type_text");
    fake.roundtrip();
    let requests = fake.recorder.all();
    let Some(Request::Keymap { bytes, .. }) = requests.first() else {
        panic!("no keymap before the key: {requests:?}");
    };
    let text = String::from_utf8_lossy(bytes);
    assert!(text.contains("U017C"), "the keymap lacks U+017C");
    assert!(
        requests[1..]
            .iter()
            .any(|request| matches!(request, Request::Key { state: 1, .. })),
        "{requests:?}"
    );
}
