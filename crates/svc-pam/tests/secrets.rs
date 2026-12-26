//! HyperTK, no upstream counterpart: answers never reach a log record, a
//! `Debug` dump or the fake's transcript (`docs/api/hypertk-svc-pam.md`,
//! section 5, test 18). A test binary of its own: it installs a capturing
//! logger at `trace` before any conversation starts.

mod support;

use std::sync::{Mutex, Once};

use hypertk_core::EventLoop;
use hypertk_svc_pam::{Conversation, Event, Request, Secret};
use support::{
    Events, Variant, Watchdog, open, script_dir, transcript, until_finished, until_prompt,
    wait_prefix, write_script,
};

const MARKER: &str = "MarkerQ7vZ-not-a-password";

struct Capture {
    records: Mutex<Vec<String>>,
}

impl log::Log for Capture {
    fn enabled(&self, _: &log::Metadata<'_>) -> bool {
        true
    }

    fn log(&self, record: &log::Record<'_>) {
        let line = format!("{} {}: {}", record.level(), record.target(), record.args());
        self.records
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .push(line);
    }

    fn flush(&self) {}
}

static CAPTURE: Capture = Capture {
    records: Mutex::new(Vec::new()),
};

fn install() {
    static ONCE: Once = Once::new();
    ONCE.call_once(|| {
        log::set_logger(&CAPTURE).expect("install the capturing logger");
        log::set_max_level(log::LevelFilter::Trace);
    });
}

fn records() -> Vec<String> {
    CAPTURE
        .records
        .lock()
        .unwrap_or_else(|poisoned| poisoned.into_inner())
        .clone()
}

/// One conversation answered with `answer`; returns every `Debug` dump of
/// its public values and the transcript.
fn answered_with(test: &str, answer: String, script: &str) -> (Vec<String>, Vec<String>) {
    let dir = script_dir(test);
    let log = write_script(&dir, "login", script);
    let event_loop = EventLoop::new().unwrap();
    let library = open(Variant::Full);
    let mut request = Request::new("login", "tester");
    request.config_directory = Some(dir.clone());
    request.check_account = true;
    let conversation = Conversation::start(&event_loop, &library, request).unwrap();
    let events = Events::collect(&conversation);
    let mut dumps = vec![format!("{conversation:?}"), format!("{library:?}")];
    until_prompt(&event_loop, &conversation);
    dumps.push(format!("{:?}", conversation.state()));
    let secret = Secret::new(answer);
    dumps.push(format!("{secret:?}"));
    conversation.respond(secret).unwrap();
    dumps.push(format!("{:?}", conversation.state()));
    let outcome = until_finished(&event_loop, &events);
    dumps.push(format!("{outcome:?}"));
    dumps.push(format!("{:?}", conversation.state()));
    dumps.push(format!("{conversation:?}"));
    for event in events.snapshot() {
        dumps.push(format!("{event:?}"));
        if let Event::Finished(outcome) = event {
            dumps.push(format!("{outcome:?}"));
        }
    }
    assert!(wait_prefix(&log, "end status="));
    (dumps, transcript(&log))
}

fn assert_clean(dumps: &[String], lines: &[String]) {
    for record in records() {
        assert!(!record.contains(MARKER), "a log record holds the answer");
    }
    for dump in dumps {
        assert!(!dump.contains(MARKER), "a Debug dump holds the answer");
    }
    for line in lines {
        assert!(!line.contains(MARKER), "the transcript holds the answer");
    }
}

#[test]
fn answers_stay_secret() {
    install();
    let _watchdog = Watchdog::start("answers_stay_secret");
    let script =
        format!("auth\n  info \"Welcome\"\n  prompt-off \"Password: \" expect \"{MARKER}\"\n");
    let (dumps, lines) = answered_with("secret-right", MARKER.to_owned(), &script);
    assert!(lines.contains(&"answer 0 match".to_owned()), "{lines:?}");
    assert_clean(&dumps, &lines);

    // A wrong answer and a refused one leave no trace either.
    let (dumps, lines) = answered_with("secret-wrong", format!("{MARKER}-wrong"), &script);
    assert!(lines.contains(&"answer 0 mismatch".to_owned()), "{lines:?}");
    assert_clean(&dumps, &lines);
    let (dumps, lines) = answered_with(
        "secret-refused",
        format!("{MARKER}{}", "x".repeat(600)),
        &script,
    );
    assert!(
        lines.contains(&"conv messages=1 result=19".to_owned()),
        "{lines:?}"
    );
    assert_clean(&dumps, &lines);

    // The logger did capture this crate's records (so the check above saw
    // them): the starts and the outcomes.
    let records = records();
    assert!(
        records
            .iter()
            .any(|record| record.contains("hypertk_svc_pam") && record.contains("starting")),
        "{records:?}"
    );
    assert!(
        records
            .iter()
            .any(|record| record.contains("WARN") && record.contains("19")),
        "{records:?}"
    );
}
