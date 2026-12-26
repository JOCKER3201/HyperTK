// Ported from libinput 1.31.3 (MIT):
//   test/litest.c (litest_logcapture_*, litest_assert_logcapture_no_errors, litest_assert_strv_substring,
//                  litest_assert_strv_no_substring)
//   test/litest.h (struct litest_logcapture, litest_with_logcapture)
// See LICENSES/libinput-MIT.txt.
//
// PORT: the capture lives in the log handler's closure instead of the context's user data; the messages are
// PORT: `String`s and the C `NULL` string vector is an empty one.
// PORT: `litest_with_logcapture(li, capture) { ... }` is `litest_with_logcapture(li, |capture| { ... })`.

//! Capturing libinput's log messages in a test.

use super::litest::litest_restore_log_handler;
use hypertk_libinput::libinput::{LibinputLogPriority, libinput_log_set_handler};
use hypertk_libinput::libinput_private::Libinput;
use std::cell::RefCell;
use std::rc::Rc;

#[derive(Default)]
struct Captured {
    errors: Vec<String>,
    infos: Vec<String>,
    debugs: Vec<String>,
    bugs: Vec<String>,
}

/// `struct litest_logcapture`: the messages libinput logged since the capture was set up.
#[derive(Clone, Default)]
pub struct LogCapture {
    inner: Rc<RefCell<Captured>>,
}

impl LogCapture {
    /// The messages of priority error.
    pub fn errors(&self) -> Vec<String> {
        self.inner.borrow().errors.clone()
    }

    /// The messages of priority info.
    pub fn infos(&self) -> Vec<String> {
        self.inner.borrow().infos.clone()
    }

    /// The messages of priority debug.
    pub fn debugs(&self) -> Vec<String> {
        self.inner.borrow().debugs.clone()
    }

    /// The messages that say they are a kernel, client, libinput or plugin bug (they are also in one of the other
    /// lists).
    pub fn bugs(&self) -> Vec<String> {
        self.inner.borrow().bugs.clone()
    }
}

/// `litest_log_handler_msgcapture`
fn capture_message(capture: &LogCapture, pri: LibinputLogPriority, msg: &str) {
    let priority = match pri {
        LibinputLogPriority::Error => "error ",
        LibinputLogPriority::Info => "info ",
        LibinputLogPriority::Debug => "debug ",
    };
    eprint!("litest captured: {priority:<6} {msg}");

    let mut c = capture.inner.borrow_mut();
    if msg.contains("kernel bug: ")
        || msg.contains("client bug: ")
        || msg.contains("libinput bug: ")
        || msg.contains("plugin bug: ")
    {
        c.bugs.push(msg.to_owned());
    }

    match pri {
        LibinputLogPriority::Error => c.errors.push(msg.to_owned()),
        LibinputLogPriority::Info => c.infos.push(msg.to_owned()),
        LibinputLogPriority::Debug => c.debugs.push(msg.to_owned()),
    }
}

/// `litest_logcapture_setup`
pub fn litest_logcapture_setup(li: &Libinput) -> LogCapture {
    let capture = LogCapture::default();
    let handler_capture = capture.clone();
    libinput_log_set_handler(
        li,
        Some(Rc::new(
            move |_li: &Libinput, pri: LibinputLogPriority, msg: &str| {
                capture_message(&handler_capture, pri, msg)
            },
        )),
    );
    capture
}

/// `litest_logcapture_remove`: back to the litest log handler.
pub fn litest_logcapture_remove(li: &Libinput, capture: LogCapture) {
    litest_restore_log_handler(li);
    drop(capture);
}

/// `litest_with_logcapture`: runs `f` with a capture that is removed when `f` returns (or unwinds).
pub fn litest_with_logcapture<R>(li: &Libinput, f: impl FnOnce(&LogCapture) -> R) -> R {
    struct Restore<'a>(&'a Libinput);
    impl Drop for Restore<'_> {
        fn drop(&mut self) {
            litest_restore_log_handler(self.0);
        }
    }

    let capture = litest_logcapture_setup(li);
    let _restore = Restore(li);
    f(&capture)
}

/// `litest_assert_logcapture_no_errors`: errors other than the late timer messages of a slow machine fail.
#[track_caller]
pub fn litest_assert_logcapture_no_errors(capture: &LogCapture) {
    let errors = capture.errors();
    // is_actual_error(): We don't want to abort on these errors
    let actual: Vec<&String> = errors
        .iter()
        .filter(|e| !e.contains("event processing lagging behind"))
        .collect();
    if !actual.is_empty() {
        let joined = actual
            .iter()
            .map(|s| s.as_str())
            .collect::<Vec<_>>()
            .join("\n");
        panic!("Unexpected errors in log capture:\n{joined}\n");
    }
}

/// `litest_assert_strv_substring`
#[track_caller]
pub fn litest_assert_strv_substring(strv: &[String], substring: &str) {
    if strv.is_empty() {
        panic!("Expected substring '{substring}' but strv is NULL");
    }
    if !strv.iter().any(|s| s.contains(substring)) {
        panic!(
            "Expected substring '{substring}' not found in strv: ['{}']",
            strv.join("', '")
        );
    }
}

/// `litest_assert_strv_no_substring`
#[track_caller]
pub fn litest_assert_strv_no_substring(strv: &[String], substring: &str) {
    if let Some(index) = strv.iter().position(|s| s.contains(substring)) {
        panic!(
            "Unexpected substring '{substring}' present at index {index} in strv: ['{}']",
            strv.join("', '")
        );
    }
}
