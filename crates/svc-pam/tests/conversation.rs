//! HyperTK, no upstream counterpart: conversations against the scripted
//! fake libpam (`docs/api/hypertk-svc-pam.md`, section 5, tests 1 to 13
//! and 15 to 17). Expected values come from the scripts and from
//! Linux-PAM's documented call order and return codes.

mod support;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::rc::Rc;
use std::time::{Duration, Instant};

use hypertk_core::EventLoop;
use hypertk_svc_pam::{
    Conversation, Credentials, Error, Event, Failure, Message, MessageStyle, Outcome, Request,
    Secret, Stage, State,
};
use support::{
    Events, Variant, Watchdog, open, run_for, script_dir, transcript, until_finished, until_prompt,
    wait_line, wait_prefix, write_script,
};

const USER: &str = "tester";

fn request(dir: &Path, service: &str) -> Request {
    let mut request = Request::new(service, USER);
    request.config_directory = Some(dir.to_path_buf());
    request
}

fn message(style: MessageStyle, text: &str) -> Message {
    Message {
        style,
        text: text.to_owned(),
    }
}

fn failure(stage: Stage, code: i32) -> Outcome {
    Outcome::Error(Failure {
        stage,
        code,
        message: format!("fake pam error {code}"),
    })
}

/// Runs one conversation that answers every prompt from `answers`, in
/// order; returns the events and the transcript path.
fn converse(
    dir: &Path,
    service: &str,
    script: &str,
    configure: impl FnOnce(&mut Request),
    answers: &[&str],
) -> (Vec<Event>, PathBuf) {
    let log = write_script(dir, service, script);
    let event_loop = EventLoop::new().unwrap();
    let library = open(Variant::Full);
    let mut request = request(dir, service);
    configure(&mut request);
    let conversation = Conversation::start(&event_loop, &library, request).unwrap();
    let events = Events::collect(&conversation);
    for answer in answers {
        until_prompt(&event_loop, &conversation);
        conversation.respond(Secret::copy_from(answer)).unwrap();
    }
    until_finished(&event_loop, &events);
    assert!(
        wait_prefix(&log, "end status="),
        "no end in {:?}",
        transcript(&log)
    );
    (events.snapshot(), log)
}

fn outcome_of(events: &[Event]) -> Outcome {
    match events.last() {
        Some(Event::Finished(outcome)) => outcome.clone(),
        other => panic!("not finished: {other:?}"),
    }
}

#[test]
fn success() {
    let _watchdog = Watchdog::start("success");
    let dir = script_dir("success");
    let log = write_script(
        &dir,
        "login",
        "user \"tester\"\nauth\n  prompt-off \"Password: \" expect \"right\"\n",
    );
    let event_loop = EventLoop::new().unwrap();
    let library = open(Variant::Full);
    let conversation = Conversation::start(&event_loop, &library, request(&dir, "login")).unwrap();
    let events = Events::collect(&conversation);
    assert_eq!(conversation.state(), State::Running);
    until_prompt(&event_loop, &conversation);
    let prompt = message(MessageStyle::PromptEchoOff, "Password: ");
    assert_eq!(conversation.state(), State::Prompting(prompt.clone()));
    conversation.respond(Secret::copy_from("right")).unwrap();
    assert_eq!(conversation.state(), State::Running);
    assert_eq!(until_finished(&event_loop, &events), Outcome::Success);
    assert_eq!(
        events.snapshot(),
        vec![Event::Message(prompt), Event::Finished(Outcome::Success)]
    );
    assert_eq!(conversation.outcome(), Some(Outcome::Success));
    assert!(wait_line(&log, "end status=0"));
    assert_eq!(
        transcript(&log),
        [
            "start service=login user=tester confdir=yes",
            "authenticate flags=0",
            "conv messages=1 result=0",
            "answer 0 match",
            "get_item 2",
            "end status=0",
        ]
    );
}

#[test]
fn wrong_password_then_success() {
    let _watchdog = Watchdog::start("wrong_password_then_success");
    let dir = script_dir("wrong-then-right");
    let script = "auth\n  prompt-off \"Password: \" expect \"right\"\n";
    let (events, log) = converse(&dir, "login", script, |_| {}, &["wrong"]);
    assert_eq!(outcome_of(&events), Outcome::Failed);
    let lines = transcript(&log);
    assert!(lines.contains(&"answer 0 mismatch".to_owned()), "{lines:?}");
    assert!(lines.contains(&"end status=7".to_owned()), "{lines:?}");
    assert!(!lines.contains(&"get_item 2".to_owned()), "{lines:?}");

    let (events, log) = converse(&dir, "login", script, |_| {}, &["right"]);
    assert_eq!(outcome_of(&events), Outcome::Success);
    assert!(transcript(&log).contains(&"end status=0".to_owned()));
}

#[test]
fn several_prompts_and_messages() {
    let _watchdog = Watchdog::start("several_prompts_and_messages");
    let dir = script_dir("several");
    let log = write_script(
        &dir,
        "login",
        "auth\n  call info \"Welcome\" | prompt-off \"Password: \" expect \"a\"\n  prompt-on \"Code: \" expect \"123456\"\n",
    );
    let event_loop = EventLoop::new().unwrap();
    let library = open(Variant::Full);
    let conversation = Conversation::start(&event_loop, &library, request(&dir, "login")).unwrap();
    // Every event with the state the conversation had when it arrived.
    let seen: Rc<RefCell<Vec<(Event, State)>>> = Rc::default();
    let pushed = seen.clone();
    let observed = conversation.clone();
    let subscription = conversation.subscribe(move |event| {
        pushed.borrow_mut().push((event.clone(), observed.state()));
    });

    until_prompt(&event_loop, &conversation);
    let password = message(MessageStyle::PromptEchoOff, "Password: ");
    assert_eq!(conversation.pending_prompt(), Some(password.clone()));
    assert!(!password.echo());
    conversation.respond(Secret::copy_from("a")).unwrap();
    assert_eq!(conversation.state(), State::Running);
    assert_eq!(conversation.pending_prompt(), None);
    until_prompt(&event_loop, &conversation);
    let code = message(MessageStyle::PromptEchoOn, "Code: ");
    assert!(code.echo());
    conversation.respond(Secret::copy_from("123456")).unwrap();
    assert!(support::run_until(&event_loop, || conversation.is_finished()));
    drop(subscription);

    let welcome = message(MessageStyle::Info, "Welcome");
    assert_eq!(
        seen.borrow().clone(),
        vec![
            (Event::Message(welcome), State::Running),
            (Event::Message(password.clone()), State::Prompting(password)),
            (Event::Message(code.clone()), State::Prompting(code)),
            (
                Event::Finished(Outcome::Success),
                State::Finished(Outcome::Success)
            ),
        ]
    );
    assert!(wait_prefix(&log, "end status="));
    let lines = transcript(&log);
    assert_eq!(
        lines,
        [
            "start service=login user=tester confdir=yes",
            "authenticate flags=0",
            "conv messages=2 result=0",
            "answer 1 match",
            "conv messages=1 result=0",
            "answer 0 match",
            "get_item 2",
            "end status=0",
        ]
    );
}

#[test]
fn info_and_error_messages_need_no_answer() {
    let _watchdog = Watchdog::start("info_and_error_messages_need_no_answer");
    let dir = script_dir("info-error");
    write_script(
        &dir,
        "login",
        "auth\n  info \"Hello\"\n  error \"Bad thing\"\n",
    );
    let event_loop = EventLoop::new().unwrap();
    let library = open(Variant::Full);
    let conversation = Conversation::start(&event_loop, &library, request(&dir, "login")).unwrap();
    let events = Events::collect(&conversation);
    assert!(matches!(
        conversation.respond(Secret::copy_from("nothing")),
        Err(Error::NoPrompt)
    ));
    assert_eq!(until_finished(&event_loop, &events), Outcome::Success);
    let hello = message(MessageStyle::Info, "Hello");
    let bad = message(MessageStyle::Error, "Bad thing");
    assert!(!hello.needs_answer() && !hello.is_error());
    assert!(!bad.needs_answer() && bad.is_error());
    assert_eq!(
        events.snapshot(),
        vec![
            Event::Message(hello),
            Event::Message(bad),
            Event::Finished(Outcome::Success)
        ]
    );
    assert!(matches!(
        conversation.respond(Secret::copy_from("late")),
        Err(Error::Finished)
    ));
}

#[test]
fn authentication_outcomes() {
    let _watchdog = Watchdog::start("authentication_outcomes");
    let dir = script_dir("auth-outcomes");
    let (events, _) = converse(
        &dir,
        "maxtries",
        "auth\n  prompt-off \"Password: \" expect \"x\" else PAM_MAXTRIES\n",
        |_| {},
        &["y"],
    );
    assert_eq!(outcome_of(&events), Outcome::MaxTries);

    let (events, log) = converse(&dir, "abort", "auth\n  return PAM_ABORT\n", |_| {}, &[]);
    assert_eq!(events, vec![Event::Finished(Outcome::Aborted)]);
    assert!(transcript(&log).contains(&"end status=26".to_owned()));

    let (events, _) = converse(
        &dir,
        "unknown",
        "auth\n  return PAM_USER_UNKNOWN\n",
        |_| {},
        &[],
    );
    assert_eq!(outcome_of(&events), failure(Stage::Authenticate, 10));

    let (events, _) = converse(
        &dir,
        "denied",
        "auth\n  return PAM_PERM_DENIED\n",
        |_| {},
        &[],
    );
    assert_eq!(outcome_of(&events), Outcome::PermissionDenied);

    // `user` names another user than the request's: the fake's
    // authentication reports PAM_USER_UNKNOWN.
    let (events, _) = converse(&dir, "nouser", "user \"someone\"\n", |_| {}, &[]);
    assert_eq!(outcome_of(&events), failure(Stage::Authenticate, 10));
}

#[test]
fn account_outcomes() {
    let _watchdog = Watchdog::start("account_outcomes");
    let dir = script_dir("account");
    let cases = [
        ("PAM_ACCT_EXPIRED", Outcome::AccountExpired),
        ("PAM_NEW_AUTHTOK_REQD", Outcome::NewPasswordRequired),
        ("PAM_PERM_DENIED", Outcome::PermissionDenied),
        ("PAM_AUTHINFO_UNAVAIL", failure(Stage::Account, 9)),
    ];
    for (code, expected) in cases {
        let script = format!("acct\n  return {code}\n");
        let (events, log) = converse(
            &dir,
            "account",
            &script,
            |request| request.check_account = true,
            &[],
        );
        assert_eq!(outcome_of(&events), expected, "{code}");
        assert!(transcript(&log).contains(&"acct_mgmt flags=0".to_owned()));
    }

    // Without the check, `pam_acct_mgmt` is never called.
    let (events, log) = converse(
        &dir,
        "account",
        "acct\n  return PAM_ACCT_EXPIRED\n",
        |_| {},
        &[],
    );
    assert_eq!(outcome_of(&events), Outcome::Success);
    assert!(
        !transcript(&log)
            .iter()
            .any(|line| line.starts_with("acct_mgmt"))
    );

    // An account section's message is delivered.
    let (events, log) = converse(
        &dir,
        "account",
        "acct\n  info \"Your account expires soon\"\n",
        |request| request.check_account = true,
        &[],
    );
    assert_eq!(
        events,
        vec![
            Event::Message(message(MessageStyle::Info, "Your account expires soon")),
            Event::Finished(Outcome::Success)
        ]
    );
    let lines = transcript(&log);
    let get_item = lines.iter().position(|line| line == "get_item 2").unwrap();
    let acct = lines
        .iter()
        .position(|line| line == "acct_mgmt flags=0")
        .unwrap();
    assert!(get_item < acct, "{lines:?}");
}

#[test]
fn credentials_and_flags() {
    let _watchdog = Watchdog::start("credentials_and_flags");
    let dir = script_dir("credentials");
    for (credentials, line) in [
        (Credentials::Reinitialize, "setcred flags=8"),
        (Credentials::Establish, "setcred flags=2"),
        (Credentials::Refresh, "setcred flags=16"),
    ] {
        let (events, log) = converse(
            &dir,
            "creds",
            "",
            |request| request.credentials = Some(credentials),
            &[],
        );
        assert_eq!(outcome_of(&events), Outcome::Success);
        let lines = transcript(&log);
        assert!(lines.contains(&line.to_owned()), "{lines:?}");
        assert!(lines.contains(&"end status=0".to_owned()), "{lines:?}");
    }

    let (events, log) = converse(
        &dir,
        "creds",
        "setcred\n  return PAM_CRED_ERR\n",
        |request| request.credentials = Some(Credentials::Establish),
        &[],
    );
    assert_eq!(outcome_of(&events), failure(Stage::Credentials, 17));
    assert!(transcript(&log).contains(&"end status=17".to_owned()));

    // `silent` adds PAM_SILENT (0x8000) to every call's flags.
    let (events, log) = converse(
        &dir,
        "creds",
        "auth\n  expect-flags 32768\n",
        |request| {
            request.silent = true;
            request.check_account = true;
            request.credentials = Some(Credentials::Reinitialize);
        },
        &[],
    );
    assert_eq!(outcome_of(&events), Outcome::Success);
    let lines = transcript(&log);
    for line in [
        "authenticate flags=32768",
        "acct_mgmt flags=32768",
        "setcred flags=32776",
    ] {
        assert!(lines.contains(&line.to_owned()), "{line} in {lines:?}");
    }

    // `disallow_empty_password` adds PAM_DISALLOW_NULL_AUTHTOK (1) to
    // `pam_authenticate` and `pam_acct_mgmt`, not to `pam_setcred`.
    let (events, log) = converse(
        &dir,
        "creds",
        "acct\n  expect-flags 1\n",
        |request| {
            request.disallow_empty_password = true;
            request.check_account = true;
            request.credentials = Some(Credentials::Reinitialize);
        },
        &[],
    );
    assert_eq!(outcome_of(&events), Outcome::Success);
    let lines = transcript(&log);
    for line in [
        "authenticate flags=1",
        "acct_mgmt flags=1",
        "setcred flags=8",
    ] {
        assert!(lines.contains(&line.to_owned()), "{line} in {lines:?}");
    }

    // Both.
    let (events, log) = converse(
        &dir,
        "creds",
        "",
        |request| {
            request.silent = true;
            request.disallow_empty_password = true;
        },
        &[],
    );
    assert_eq!(outcome_of(&events), Outcome::Success);
    assert!(transcript(&log).contains(&"authenticate flags=32769".to_owned()));
}

#[test]
fn start_failure_has_no_handle() {
    let _watchdog = Watchdog::start("start_failure_has_no_handle");
    let dir = script_dir("start-failure");
    let log = write_script(&dir, "broken", "start PAM_SYSTEM_ERR\n");
    let event_loop = EventLoop::new().unwrap();
    let library = open(Variant::Full);
    let conversation = Conversation::start(&event_loop, &library, request(&dir, "broken")).unwrap();
    let events = Events::collect(&conversation);
    assert_eq!(
        until_finished(&event_loop, &events),
        Outcome::Error(Failure {
            stage: Stage::Start,
            code: 4,
            message: String::new(),
        })
    );
    run_for(&event_loop, Duration::from_millis(50));
    assert_eq!(
        transcript(&log),
        ["start service=broken user=tester confdir=yes"]
    );

    // A service without a script: libpam's failed start.
    let conversation =
        Conversation::start(&event_loop, &library, request(&dir, "missing")).unwrap();
    let events = Events::collect(&conversation);
    assert_eq!(
        until_finished(&event_loop, &events),
        Outcome::Error(Failure {
            stage: Stage::Start,
            code: 4,
            message: String::new(),
        })
    );
}

#[test]
fn cancel_at_a_prompt() {
    let _watchdog = Watchdog::start("cancel_at_a_prompt");
    let dir = script_dir("cancel-prompt");
    let log = write_script(
        &dir,
        "login",
        "auth\n  prompt-off \"Password: \" expect \"right\"\n",
    );
    let event_loop = EventLoop::new().unwrap();
    let library = open(Variant::Full);
    let conversation = Conversation::start(&event_loop, &library, request(&dir, "login")).unwrap();
    let events = Events::collect(&conversation);
    until_prompt(&event_loop, &conversation);
    conversation.cancel();
    // Delivered before `cancel` returned.
    assert_eq!(
        events.snapshot().last(),
        Some(&Event::Finished(Outcome::Cancelled))
    );
    assert_eq!(conversation.state(), State::Finished(Outcome::Cancelled));
    assert!(wait_line(&log, "conv messages=1 result=19"));
    assert!(wait_prefix(&log, "end status="));
    let count = events.len();
    run_for(&event_loop, Duration::from_millis(100));
    assert_eq!(events.len(), count);
    assert_eq!(events.len(), 2);
    assert!(matches!(
        conversation.respond(Secret::copy_from("right")),
        Err(Error::Finished)
    ));
    // A second cancel changes nothing.
    conversation.cancel();
    assert_eq!(events.len(), 2);
    assert!(!transcript(&log).contains(&"get_item 2".to_owned()));
}

#[test]
fn cancel_from_a_callback_follows_the_current_event() {
    let _watchdog = Watchdog::start("cancel_from_a_callback_follows_the_current_event");
    let dir = script_dir("cancel-callback");
    let log = write_script(
        &dir,
        "login",
        "auth\n  info \"First\"\n  prompt-off \"Password: \" expect \"right\"\n",
    );
    let event_loop = EventLoop::new().unwrap();
    let library = open(Variant::Full);
    let conversation = Conversation::start(&event_loop, &library, request(&dir, "login")).unwrap();
    let canceller = conversation.clone();
    let cancel = conversation.subscribe(move |event| {
        if matches!(event, Event::Message(_)) {
            canceller.cancel();
        }
    });
    let events = Events::collect(&conversation);
    assert!(support::run_until(&event_loop, || events.finished()));
    drop(cancel);
    assert_eq!(
        events.snapshot(),
        vec![
            Event::Message(message(MessageStyle::Info, "First")),
            Event::Finished(Outcome::Cancelled)
        ]
    );
    assert!(wait_prefix(&log, "end status="));
    run_for(&event_loop, Duration::from_millis(50));
    assert_eq!(events.len(), 2);
}

#[test]
fn drop_at_a_prompt() {
    let _watchdog = Watchdog::start("drop_at_a_prompt");
    let dir = script_dir("drop-prompt");
    let log = write_script(
        &dir,
        "login",
        "auth\n  prompt-off \"Password: \" expect \"right\"\n",
    );
    let event_loop = EventLoop::new().unwrap();
    let library = open(Variant::Full);
    let conversation = Conversation::start(&event_loop, &library, request(&dir, "login")).unwrap();
    let events = Events::collect(&conversation);
    until_prompt(&event_loop, &conversation);
    drop(conversation);
    assert!(wait_line(&log, "conv messages=1 result=19"));
    assert!(wait_prefix(&log, "end status="));
    run_for(&event_loop, Duration::from_millis(50));
    assert_eq!(events.len(), 1, "{:?}", events.snapshot());
    assert!(!events.finished());
}

#[test]
fn cancel_during_a_module_delay() {
    let _watchdog = Watchdog::start("cancel_during_a_module_delay");
    let dir = script_dir("cancel-sleep");
    let log = write_script(&dir, "login", "auth\n  sleep 300\n");
    let event_loop = EventLoop::new().unwrap();
    let library = open(Variant::Full);
    let conversation = Conversation::start(&event_loop, &library, request(&dir, "login")).unwrap();
    let events = Events::collect(&conversation);
    assert!(wait_line(&log, "authenticate flags=0"));
    let started = Instant::now();
    conversation.cancel();
    let took = started.elapsed();
    assert!(took < Duration::from_millis(50), "cancel took {took:?}");
    assert_eq!(conversation.outcome(), Some(Outcome::Cancelled));
    assert_eq!(events.snapshot(), vec![Event::Finished(Outcome::Cancelled)]);
    // The module's delay cannot be interrupted: `pam_end` follows it.
    assert!(
        !transcript(&log)
            .iter()
            .any(|line| line.starts_with("end status=")),
        "pam_end before the module's delay ended"
    );
    assert!(wait_prefix(&log, "end status="));
    let lines = transcript(&log);
    assert!(!lines.contains(&"get_item 2".to_owned()), "{lines:?}");
    run_for(&event_loop, Duration::from_millis(50));
    assert_eq!(events.len(), 1);
}

#[test]
fn refused_answers() {
    let _watchdog = Watchdog::start("refused_answers");
    let dir = script_dir("refused");
    let long = "a".repeat(512);
    let longest = "a".repeat(511);
    let script = format!("auth\n  prompt-off \"Password: \" expect \"{longest}\"\n");
    for answer in [long.as_str(), "ab\0cd"] {
        let (events, log) = converse(&dir, "login", &script, |_| {}, &[answer]);
        assert_eq!(outcome_of(&events), failure(Stage::Authenticate, 19));
        let lines = transcript(&log);
        assert!(
            lines.contains(&"conv messages=1 result=19".to_owned()),
            "{lines:?}"
        );
        assert!(lines.contains(&"end status=19".to_owned()), "{lines:?}");
    }
    // `PAM_MAX_RESP_SIZE - 1` bytes is the longest answer.
    let (events, log) = converse(&dir, "login", &script, |_| {}, &[longest.as_str()]);
    assert_eq!(outcome_of(&events), Outcome::Success);
    assert!(transcript(&log).contains(&"answer 0 match".to_owned()));
    // An empty answer is an answer.
    let (events, _) = converse(
        &dir,
        "empty",
        "auth\n  prompt-off \"Password: \" expect \"\"\n",
        |_| {},
        &[""],
    );
    assert_eq!(outcome_of(&events), Outcome::Success);
}

#[test]
fn another_user_does_not_unlock() {
    let _watchdog = Watchdog::start("another_user_does_not_unlock");
    let dir = script_dir("wrong-user");
    let (events, log) = converse(
        &dir,
        "login",
        "auth\n  set-user \"other\"\n",
        |request| {
            request.check_account = true;
            request.credentials = Some(Credentials::Reinitialize);
        },
        &[],
    );
    assert_eq!(outcome_of(&events), Outcome::WrongUser);
    let lines = transcript(&log);
    assert!(lines.contains(&"get_item 2".to_owned()), "{lines:?}");
    assert!(!lines.iter().any(|line| line.starts_with("acct_mgmt")));
    assert!(!lines.iter().any(|line| line.starts_with("setcred")));
}

#[test]
fn configuration_directory() {
    let _watchdog = Watchdog::start("configuration_directory");
    let dir = script_dir("confdir");
    let (events, log) = converse(&dir, "login", "", |_| {}, &[]);
    assert_eq!(outcome_of(&events), Outcome::Success);
    assert_eq!(
        transcript(&log)[0],
        "start service=login user=tester confdir=yes"
    );

    let event_loop = EventLoop::new().unwrap();
    let library = open(Variant::NoConfdir);
    let log = write_script(&dir, "noconfdir", "");
    match Conversation::start(&event_loop, &library, request(&dir, "noconfdir")) {
        Err(Error::Invalid(_)) => {}
        other => panic!("expected Error::Invalid, got {other:?}"),
    }
    std::thread::sleep(Duration::from_millis(50));
    assert!(transcript(&log).is_empty(), "a thread was started");

    // Without a directory, the fake's compiled-in scripts directory.
    let service = "conversation-no-confdir";
    let default_log = write_script(&support::default_script_dir(), service, "");
    let conversation =
        Conversation::start(&event_loop, &library, Request::new(service, USER)).unwrap();
    let events = Events::collect(&conversation);
    assert_eq!(until_finished(&event_loop, &events), Outcome::Success);
    assert!(wait_prefix(&default_log, "end status="));
    assert_eq!(
        transcript(&default_log)[0],
        format!("start service={service} user=tester confdir=no")
    );
}

#[test]
fn tty_and_display_items() {
    let _watchdog = Watchdog::start("tty_and_display_items");
    let dir = script_dir("items");
    let (events, log) = converse(
        &dir,
        "login",
        "",
        |request| {
            request.tty = Some("tty7".to_owned());
            request.display = Some(":1".to_owned());
        },
        &[],
    );
    assert_eq!(outcome_of(&events), Outcome::Success);
    assert_eq!(
        transcript(&log),
        [
            "start service=login user=tester confdir=yes",
            "set_item 3 \"tty7\"",
            "set_item 11 \":1\"",
            "authenticate flags=0",
            "get_item 2",
            "end status=0",
        ]
    );
}

#[test]
fn invalid_requests() {
    let _watchdog = Watchdog::start("invalid_requests");
    let event_loop = EventLoop::new().unwrap();
    let library = open(Variant::Full);
    let dir = script_dir("invalid");
    let mut requests = vec![Request::new("", USER), Request::new("login", "")];
    requests.push(Request::new("log\0in", USER));
    requests.push(Request::new("login", "te\0ster"));
    let mut tty = Request::new("login", USER);
    tty.tty = Some("tty\x007".to_owned());
    requests.push(tty);
    let mut display = Request::new("login", USER);
    display.display = Some(":\x001".to_owned());
    requests.push(display);
    let mut directory = request(&dir, "login");
    directory.config_directory = Some(dir.join("a\0b"));
    requests.push(directory);
    for request in requests {
        let shown = format!("{request:?}");
        match Conversation::start(&event_loop, &library, request) {
            Err(Error::Invalid(_)) => {}
            other => panic!("{shown}: expected Error::Invalid, got {other:?}"),
        }
    }
}

#[test]
fn two_conversations_at_once() {
    let _watchdog = Watchdog::start("two_conversations_at_once");
    let dir = script_dir("two");
    let first_log = write_script(
        &dir,
        "first",
        "auth\n  prompt-off \"First: \" expect \"one\"\n",
    );
    let second_log = write_script(
        &dir,
        "second",
        "auth\n  prompt-off \"Second: \" expect \"two\"\n",
    );
    let event_loop = EventLoop::new().unwrap();
    let library = open(Variant::Full);
    let first = Conversation::start(&event_loop, &library, request(&dir, "first")).unwrap();
    let second = Conversation::start(&event_loop, &library, request(&dir, "second")).unwrap();
    assert!(!first.same(&second));
    assert!(first.same(&first.clone()));
    let first_events = Events::collect(&first);
    let second_events = Events::collect(&second);
    assert!(support::run_until(&event_loop, || {
        first.pending_prompt().is_some() && second.pending_prompt().is_some()
    }));
    assert_eq!(
        second.pending_prompt(),
        Some(message(MessageStyle::PromptEchoOff, "Second: "))
    );
    second.respond(Secret::copy_from("two")).unwrap();
    assert_eq!(
        until_finished(&event_loop, &second_events),
        Outcome::Success
    );
    assert_eq!(
        first.pending_prompt(),
        Some(message(MessageStyle::PromptEchoOff, "First: "))
    );
    first.respond(Secret::copy_from("wrong")).unwrap();
    assert_eq!(until_finished(&event_loop, &first_events), Outcome::Failed);
    assert!(wait_line(&first_log, "end status=7"));
    assert!(wait_line(&second_log, "end status=0"));
    assert_eq!(first_events.len(), 2);
    assert_eq!(second_events.len(), 2);
}

#[test]
fn request_defaults_match_the_qml_lock() {
    let request = Request::new("hyper-shell", USER);
    assert_eq!(request.service, "hyper-shell");
    assert_eq!(request.user, USER);
    assert_eq!(request.config_directory, None);
    assert_eq!(request.tty, None);
    assert_eq!(request.display, None);
    assert!(!request.check_account);
    assert_eq!(request.credentials, None);
    assert!(!request.silent);
    assert!(!request.disallow_empty_password);
}

/// Sets its flag when dropped.
struct DropFlag(Rc<std::cell::Cell<bool>>);

impl Drop for DropFlag {
    fn drop(&mut self) {
        self.0.set(true);
    }
}

#[test]
fn subscribers_are_let_go_once_finished() {
    // A subscriber that answers the prompts holds a clone of the
    // conversation; once `Finished` is delivered no callback runs again, so
    // nothing may keep that cycle (the conversation and its callbacks)
    // alive.
    let _watchdog = Watchdog::start("subscribers_are_let_go_once_finished");
    let dir = script_dir("let-go");
    let log = write_script(
        &dir,
        "login",
        "auth\n  prompt-off \"Password: \" expect \"right\"\n",
    );
    let event_loop = EventLoop::new().unwrap();
    let library = open(Variant::Full);
    let conversation = Conversation::start(&event_loop, &library, request(&dir, "login")).unwrap();
    let dropped = Rc::new(std::cell::Cell::new(false));
    let answerer = {
        let conversation = conversation.clone();
        let flag = DropFlag(dropped.clone());
        conversation.clone().subscribe(move |event| {
            let _ = &flag;
            if let Event::Message(message) = event
                && message.needs_answer()
            {
                conversation.respond(Secret::copy_from("right")).unwrap();
            }
        })
    };
    answerer.detach();
    let events = Events::collect(&conversation);
    assert_eq!(until_finished(&event_loop, &events), Outcome::Success);
    assert!(wait_prefix(&log, "end status="));
    assert!(dropped.get(), "the callback outlived the last event");

    // A subscriber added afterwards is not kept either.
    let late = Rc::new(std::cell::Cell::new(false));
    let flag = DropFlag(late.clone());
    let subscription = conversation.subscribe(move |_| {
        let _ = &flag;
    });
    assert!(late.get());
    drop(subscription);
}
