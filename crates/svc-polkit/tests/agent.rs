//! HyperTK, no upstream counterpart: the agent's integration tests and the
//! fake `polkit-agent-helper-1` (this binary, run with
//! `HYPERTK_FAKE_POLKIT_HELPER` set; `docs/api/hypertk-svc-polkit.md`
//! section 6).
//!
//! The tests run against a fake polkitd and logind on private buses (never
//! the real ones), with the fake helper in place of the setuid helper: no
//! PAM conversation, `pkexec` or real account is involved. Expected values
//! come from polkit 128's `Authority.xml` and `AuthenticationAgent.xml`
//! (signatures, the error names `org.freedesktop.PolicyKit1.Error.*`), the
//! helper protocol facts in `docs/api/hypertk-svc-polkit.md` and GLib's
//! documented `g_strescape`, and the system's own tools (`id -un`), never
//! from running the code under test. Every wait is bounded.
//!
//! `harness = false`: `main` runs the tests one after the other (arguments
//! that do not start with `-` filter them by name; `--list` lists them).

mod support;

use std::cell::RefCell;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::rc::Rc;
use std::sync::mpsc::Receiver;
use std::time::Duration;

use hypertk_core::{EventLoop, sleep};
use hypertk_dbus::testing::PrivateBus;
use hypertk_dbus::{Bus, Secret};
use hypertk_svc_polkit::agent::{DEFAULT_AGENT_PATH, ERROR_CANCELLED, ERROR_FAILED};
use hypertk_svc_polkit::{
    AuthEvent, AuthRequest, AuthState, Error, Identity, PolkitAgent, PolkitAgentEvent,
    PolkitAgentOptions,
};

use support::fake_helper::{LOG_VARIABLE, SCENARIO_VARIABLE};
use support::fake_polkit::{Begin, FakeLogind, FakePolkit, Reply, call_agent, group, user};
use support::{record, run, until};

fn main() {
    if let Some(scenario) = std::env::var_os(SCENARIO_VARIABLE) {
        support::fake_helper::run(scenario);
    }
    let tests: &[(&str, fn())] = &[
        (
            "registers_with_the_given_session_and_locale",
            registers_with_the_given_session_and_locale,
        ),
        (
            "session_and_locale_come_from_the_environment",
            session_and_locale_come_from_the_environment,
        ),
        (
            "logind_wins_over_xdg_session_id",
            logind_wins_over_xdg_session_id,
        ),
        (
            "without_logind_xdg_session_id_names_the_session",
            without_logind_xdg_session_id_names_the_session,
        ),
        (
            "without_any_session_there_is_an_error",
            without_any_session_there_is_an_error,
        ),
        (
            "registers_again_with_a_new_polkitd",
            registers_again_with_a_new_polkitd,
        ),
        (
            "registration_failures_are_events",
            registration_failures_are_events,
        ),
        (
            "a_wrong_password_then_the_right_one",
            a_wrong_password_then_the_right_one,
        ),
        ("prompts_are_unescaped", prompts_are_unescaped),
        (
            "echo_prompts_are_marked_as_echoing",
            echo_prompts_are_marked_as_echoing,
        ),
        ("the_user_cancels", the_user_cancels),
        ("polkitd_cancels", polkitd_cancels),
        ("a_crashing_helper_is_retried", a_crashing_helper_is_retried),
        (
            "a_helper_that_fails_without_asking_is_backed_off",
            a_helper_that_fails_without_asking_is_backed_off,
        ),
        (
            "a_cookie_that_is_not_one_line_is_refused",
            a_cookie_that_is_not_one_line_is_refused,
        ),
        (
            "finished_requests_are_not_kept",
            finished_requests_are_not_kept,
        ),
        (
            "a_missing_helper_ends_the_request",
            a_missing_helper_ends_the_request,
        ),
        (
            "an_endless_line_fails_the_attempt",
            an_endless_line_fails_the_attempt,
        ),
        ("identities_and_their_choice", identities_and_their_choice),
        ("answers_are_checked", answers_are_checked),
        (
            "the_authority_is_answered_on_request",
            the_authority_is_answered_on_request,
        ),
        (
            "calls_from_other_connections_are_refused",
            calls_from_other_connections_are_refused,
        ),
        (
            "several_requests_are_independent",
            several_requests_are_independent,
        ),
        (
            "dropping_the_agent_cancels_and_unregisters",
            dropping_the_agent_cancels_and_unregisters,
        ),
        (
            "the_helper_socket_is_used_when_it_exists",
            the_helper_socket_is_used_when_it_exists,
        ),
        (
            "a_socket_that_does_not_connect_falls_back_to_the_helper",
            a_socket_that_does_not_connect_falls_back_to_the_helper,
        ),
        (
            "the_helper_gets_the_locale_variables_only",
            the_helper_gets_the_locale_variables_only,
        ),
    ];
    let args: Vec<String> = std::env::args().skip(1).collect();
    if args.iter().any(|arg| arg == "--list") {
        for (name, _) in tests {
            println!("{name}: test");
        }
        return;
    }
    let filters: Vec<&String> = args.iter().filter(|arg| !arg.starts_with('-')).collect();
    let selected: Vec<&(&str, fn())> = tests
        .iter()
        .filter(|(name, _)| filters.is_empty() || filters.iter().any(|f| name.contains(f.as_str())))
        .collect();
    println!("\nrunning {} tests", selected.len());
    let mut failed = Vec::new();
    for (name, test) in &selected {
        let outcome = std::panic::catch_unwind(*test);
        match outcome {
            Ok(()) => println!("test {name} ... ok"),
            Err(_) => {
                println!("test {name} ... FAILED");
                failed.push(*name);
            }
        }
    }
    if failed.is_empty() {
        println!("\ntest result: ok. {} passed; 0 failed\n", selected.len());
    } else {
        println!("\nfailures: {failed:?}");
        println!(
            "\ntest result: FAILED. {} passed; {} failed\n",
            selected.len() - failed.len(),
            failed.len()
        );
        std::process::exit(1);
    }
}

// ---------------------------------------------------------------------------
// Helpers.

/// The user name of this process, from the system's `id -un`.
fn own_name() -> String {
    let output = Command::new("id")
        .arg("-un")
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .output()
        .expect("run id -un");
    assert!(output.status.success());
    String::from_utf8(output.stdout).unwrap().trim().to_owned()
}

fn own_uid() -> u32 {
    rustix::process::getuid().as_raw()
}

/// A log file of the fake helper for one test (removed first).
fn log_path(test: &str) -> PathBuf {
    let path = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!("polkit-{test}.log"));
    let _ = std::fs::remove_file(&path);
    path
}

fn log_lines(path: &Path) -> Vec<String> {
    std::fs::read_to_string(path)
        .unwrap_or_default()
        .lines()
        .map(str::to_owned)
        .collect()
}

/// Options that run this binary as the helper with `scenario`.
fn options(scenario: &str, log: &Path) -> PolkitAgentOptions {
    PolkitAgentOptions {
        session_id: Some(String::from("c2")),
        locale: Some(String::from("en_US.UTF-8")),
        helper: std::env::current_exe().unwrap(),
        helper_socket: None,
        helper_env: vec![
            (SCENARIO_VARIABLE.into(), scenario.into()),
            (LOG_VARIABLE.into(), log.as_os_str().to_owned()),
        ],
        ..PolkitAgentOptions::default()
    }
}

/// Requests the prompt callback got, in order.
#[derive(Clone, Default)]
struct Prompts {
    requests: Rc<RefCell<Vec<AuthRequest>>>,
    /// Events of every request, subscribed in the callback.
    events: Rc<RefCell<Vec<AuthEvent>>>,
    subscriptions: Rc<RefCell<Vec<hypertk_svc_polkit::Subscription>>>,
}

impl Prompts {
    fn callback(&self) -> impl FnMut(AuthRequest) + 'static {
        let this = self.clone();
        move |request| {
            let events = this.events.clone();
            let subscription =
                request.subscribe(move |event| events.borrow_mut().push(event.clone()));
            this.subscriptions.borrow_mut().push(subscription);
            this.requests.borrow_mut().push(request);
        }
    }

    fn count(&self) -> usize {
        self.requests.borrow().len()
    }

    fn request(&self, index: usize) -> AuthRequest {
        self.requests.borrow()[index].clone()
    }

    fn events(&self) -> Vec<AuthEvent> {
        self.events.borrow().clone()
    }

    fn has(&self, event: &AuthEvent) -> bool {
        self.events.borrow().contains(event)
    }
}

/// Waits for the reply of a call made on a worker thread.
async fn wait_reply(receiver: &Receiver<Reply>) -> Reply {
    loop {
        if let Ok(reply) = receiver.try_recv() {
            return reply;
        }
        sleep(Duration::from_millis(5)).await;
    }
}

fn error_name(reply: &Reply) -> String {
    match reply {
        Err(zbus::Error::MethodError(name, _, _)) => name.to_string(),
        other => panic!("expected an error reply, got {other:?}"),
    }
}

struct Setup {
    bus: PrivateBus,
    polkit: FakePolkit,
}

fn start(tag: &str) -> Option<Setup> {
    let bus = PrivateBus::start(tag)?;
    let polkit = FakePolkit::start(&bus);
    Some(Setup { bus, polkit })
}

/// A registered agent running `scenario`.
async fn agent(setup: &Setup, test: &str, scenario: &str) -> (Bus, PolkitAgent, Prompts, PathBuf) {
    let system = setup.bus.connect().await.unwrap();
    let log = log_path(test);
    let prompts = Prompts::default();
    let agent = PolkitAgent::register(&system, options(scenario, &log), prompts.callback())
        .await
        .unwrap();
    until(|| agent.is_registered()).await;
    (system, agent, prompts, log)
}

/// The name of the connection the fake polkitd calls (the agent's bus).
fn agent_name(system: &Bus) -> String {
    system.unique_name().unwrap()
}

// ---------------------------------------------------------------------------
// Registration.

fn registers_with_the_given_session_and_locale() {
    let Some(setup) = start("pkreg") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let system = setup.bus.connect().await.unwrap();
        let me = agent_name(&system);
        let mut opts = options("ok", &log_path("reg"));
        opts.locale = Some(String::from("de_DE.UTF-8"));
        let agent = PolkitAgent::register(&system, opts, |_| {}).await.unwrap();
        let (events, callback) = record::<PolkitAgentEvent>();
        let _subscription = agent.subscribe(callback);
        until(|| agent.is_registered()).await;
        assert_eq!(agent.session_id(), "c2");
        assert_eq!(
            events.borrow().as_slice(),
            [PolkitAgentEvent::Registered(setup.polkit.unique_name())]
        );
        let calls = setup.polkit.calls();
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].sender, me);
        assert_eq!(
            calls[0].text,
            "RegisterAuthenticationAgent unix-session session-id=c2 locale=de_DE.UTF-8 \
             path=/org/freedesktop/PolicyKit1/AuthenticationAgent"
        );

        drop(agent);
        until(|| setup.polkit.count_calls("UnregisterAuthenticationAgent") == 1).await;
        assert_eq!(
            setup.polkit.calls()[1].text,
            "UnregisterAuthenticationAgent unix-session session-id=c2 \
             path=/org/freedesktop/PolicyKit1/AuthenticationAgent"
        );
    });
}

/// Marks a test process that [`in_child`] started: the cases that depend on
/// the process's environment run there, in an environment the test chose.
const CHILD_VARIABLE: &str = "HYPERTK_POLKIT_TEST_CHILD";

/// Runs the test `name` of this binary in a child process whose whole
/// environment is `PATH` (for `dbus-daemon`), the child marker and `env`,
/// and asserts that it passed (the one thing that may skip it is a missing
/// `dbus-daemon`, as in every test). The test process's own environment is
/// never changed. Returns `true` in the parent (the child did the work);
/// `false` in the child, which then runs the test's body.
fn in_child(name: &str, env: &[(&str, &str)]) -> bool {
    if std::env::var_os(CHILD_VARIABLE).is_some() {
        return false;
    }
    let output = Command::new(std::env::current_exe().unwrap())
        .arg(name)
        .env_clear()
        .env("PATH", std::env::var_os("PATH").unwrap_or_default())
        .env(CHILD_VARIABLE, "1")
        .envs(env.iter().copied())
        .output()
        .expect("run the test in a child process");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success() && stdout.contains(&format!("test {name} ... ok")),
        "{name} failed in its child process:\n{stdout}\n{stderr}"
    );
    true
}

fn session_and_locale_come_from_the_environment() {
    // The agent asks logind for this process's session when there is no
    // option; the locale is the first non-empty of LC_ALL, LC_MESSAGES and
    // LANG (locale(7)): here LC_MESSAGES.
    let env = [
        ("LC_ALL", ""),
        ("LC_MESSAGES", "pl_PL.UTF-8"),
        ("LANG", "en_GB.UTF-8"),
    ];
    if in_child("session_and_locale_come_from_the_environment", &env) {
        return;
    }
    assert!(std::env::var_os("XDG_SESSION_ID").is_none());
    let Some(setup) = start("pkenv") else { return };
    let logind = FakeLogind::start(&setup.bus);
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let system = setup.bus.connect().await.unwrap();
        let mut opts = options("ok", &log_path("env"));
        opts.session_id = None;
        opts.locale = None;
        let agent = PolkitAgent::register(&system, opts, |_| {}).await.unwrap();
        until(|| agent.is_registered()).await;
        // logind was asked about this process; its session id was used.
        assert_eq!(logind.pids(), [std::process::id()]);
        assert_eq!(agent.session_id(), "c7");
        assert_eq!(
            setup.polkit.call_texts(),
            [String::from(
                "RegisterAuthenticationAgent unix-session session-id=c7 locale=pl_PL.UTF-8 \
                 path=/org/freedesktop/PolicyKit1/AuthenticationAgent"
            )]
        );
    });
}

fn logind_wins_over_xdg_session_id() {
    // logind's session of this process names the session although
    // `XDG_SESSION_ID` names another one (inherited from another session):
    // polkitd compares the subject with the session logind gives the caller.
    // With LC_ALL and LC_MESSAGES unset, LANG is the locale.
    let env = [("XDG_SESSION_ID", "c9"), ("LANG", "fr_FR.UTF-8")];
    if in_child("logind_wins_over_xdg_session_id", &env) {
        return;
    }
    assert_eq!(std::env::var("XDG_SESSION_ID").as_deref(), Ok("c9"));
    let Some(setup) = start("pkxdg") else { return };
    let logind = FakeLogind::start(&setup.bus);
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let system = setup.bus.connect().await.unwrap();
        let mut opts = options("ok", &log_path("xdg"));
        opts.session_id = None;
        opts.locale = None;
        let agent = PolkitAgent::register(&system, opts, |_| {}).await.unwrap();
        until(|| agent.is_registered()).await;
        assert_eq!(logind.pids(), [std::process::id()]);
        assert_eq!(agent.session_id(), "c7");
        assert_eq!(
            setup.polkit.call_texts(),
            [String::from(
                "RegisterAuthenticationAgent unix-session session-id=c7 locale=fr_FR.UTF-8 \
                 path=/org/freedesktop/PolicyKit1/AuthenticationAgent"
            )]
        );
    });
}

fn without_logind_xdg_session_id_names_the_session() {
    // No logind on the bus: `XDG_SESSION_ID` (set by the login manager)
    // names the session.
    let env = [("XDG_SESSION_ID", "c9"), ("LANG", "fr_FR.UTF-8")];
    if in_child("without_logind_xdg_session_id_names_the_session", &env) {
        return;
    }
    assert_eq!(std::env::var("XDG_SESSION_ID").as_deref(), Ok("c9"));
    let Some(setup) = start("pkxdn") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let system = setup.bus.connect().await.unwrap();
        let mut opts = options("ok", &log_path("xdn"));
        opts.session_id = None;
        opts.locale = None;
        let agent = PolkitAgent::register(&system, opts, |_| {}).await.unwrap();
        until(|| agent.is_registered()).await;
        assert_eq!(agent.session_id(), "c9");
        assert_eq!(
            setup.polkit.call_texts(),
            [String::from(
                "RegisterAuthenticationAgent unix-session session-id=c9 locale=fr_FR.UTF-8 \
                 path=/org/freedesktop/PolicyKit1/AuthenticationAgent"
            )]
        );
    });
}

fn without_any_session_there_is_an_error() {
    if in_child("without_any_session_there_is_an_error", &[]) {
        return;
    }
    assert!(std::env::var_os("XDG_SESSION_ID").is_none());
    // No option, no variable and no logind: NoSession.
    let Some(setup) = start("pknos") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let system = setup.bus.connect().await.unwrap();
        let mut opts = options("ok", &log_path("nos"));
        opts.session_id = None;
        let result = PolkitAgent::register(&system, opts, |_| {}).await;
        assert!(
            matches!(result, Err(Error::NoSession)),
            "{:?}",
            result.err()
        );
    });
}

fn registers_again_with_a_new_polkitd() {
    let Some(setup) = start("pkown") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let (system, agent, prompts, _log) = agent(&setup, "own", "hang").await;
        let me = agent_name(&system);
        let (events, callback) = record::<PolkitAgentEvent>();
        let _subscription = agent.subscribe(callback);

        // A request pending when polkitd goes is over.
        let call = setup.polkit.begin(
            &me,
            DEFAULT_AGENT_PATH,
            Begin::new("cookie-1", vec![user(own_uid())]),
        );
        until(|| prompts.count() == 1).await;
        setup.polkit.release_name();
        until(|| !agent.is_registered()).await;
        assert_eq!(error_name(&wait_reply(&call).await), ERROR_CANCELLED);
        assert!(prompts.has(&AuthEvent::Canceled { by_daemon: true }));
        assert!(agent.pending().is_empty());

        let second = FakePolkit::start(&setup.bus);
        until(|| agent.is_registered()).await;
        assert_eq!(
            events.borrow().as_slice(),
            [
                PolkitAgentEvent::Unregistered,
                PolkitAgentEvent::Registered(second.unique_name()),
            ]
        );
        assert_eq!(second.count_calls("RegisterAuthenticationAgent"), 1);
    });
}

fn registration_failures_are_events() {
    let Some(setup) = start("pkfail") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        setup.polkit.fail_next(
            "RegisterAuthenticationAgent",
            "org.freedesktop.PolicyKit1.Error.Failed",
        );
        let system = setup.bus.connect().await.unwrap();
        let agent = PolkitAgent::register(&system, options("ok", &log_path("fail")), |_| {})
            .await
            .unwrap();
        let (events, callback) = record::<PolkitAgentEvent>();
        let _subscription = agent.subscribe(callback);
        until(|| !events.borrow().is_empty()).await;
        assert!(matches!(
            events.borrow().as_slice(),
            [PolkitAgentEvent::RegistrationFailed(text)] if text.contains("PolicyKit1.Error.Failed")
        ));
        assert!(!agent.is_registered());
    });
}

// ---------------------------------------------------------------------------
// The conversation.

fn a_wrong_password_then_the_right_one() {
    let Some(setup) = start("pkconv") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let (system, agent, prompts, log) = agent(&setup, "conv", "ok").await;
        let me = agent_name(&system);
        let name = own_name();
        let call = setup.polkit.begin(
            &me,
            DEFAULT_AGENT_PATH,
            Begin::new("cookie-1", vec![user(own_uid())]),
        );
        until(|| prompts.count() == 1).await;
        let request = prompts.request(0);
        assert_eq!(request.action_id(), "org.example.run");
        assert_eq!(request.message(), "Authentication is needed");
        assert_eq!(request.icon_name(), "dialog-password");
        assert_eq!(request.details()["program"], "/usr/bin/true");
        let identity = Identity::UnixUser {
            uid: own_uid(),
            name: Some(name.clone()),
        };
        assert_eq!(request.identities(), std::slice::from_ref(&identity));
        assert_eq!(request.default_identity(), Some(identity.clone()));
        assert_eq!(agent.pending().len(), 1);
        assert!(agent.pending()[0].same(&request));

        let prompt = AuthEvent::Prompt {
            text: String::from("Password: "),
            echo: false,
        };
        until(|| prompts.has(&prompt)).await;
        assert_eq!(
            prompts.events(),
            [
                AuthEvent::Started(identity.clone()),
                AuthEvent::Info(String::from("Welcome")),
                prompt.clone(),
            ]
        );
        assert_eq!(request.identity(), Some(identity.clone()));
        assert_eq!(
            request.state(),
            AuthState::Prompting {
                text: String::from("Password: "),
                echo: false
            }
        );

        request.respond(Secret::copy_from("wrong")).unwrap();
        assert_eq!(request.state(), AuthState::Checking);
        // After the wrong answer: the error, the failed attempt, and the
        // same conversation again.
        until(|| prompts.events().len() == 8).await;
        assert_eq!(
            prompts.events()[3..],
            [
                AuthEvent::Error(String::from("Authentication failure")),
                AuthEvent::Failed { attempts: 1 },
                AuthEvent::Started(identity.clone()),
                AuthEvent::Info(String::from("Welcome")),
                prompt.clone(),
            ]
        );
        assert_eq!(request.attempts(), 1);
        assert!(!request.is_finished());

        request
            .respond(Secret::copy_from("right-password"))
            .unwrap();
        until(|| request.is_finished()).await;
        assert_eq!(prompts.events().last(), Some(&AuthEvent::Succeeded));
        assert_eq!(request.state(), AuthState::Succeeded);
        // The call returns an empty reply.
        let reply = wait_reply(&call).await.unwrap();
        assert!(reply.body().signature().to_string().is_empty());
        assert!(agent.pending().is_empty());

        // The helper's side: argv twice, the cookie twice, no password.
        let lines = log_lines(&log);
        let argv = format!("argv {name}");
        assert_eq!(lines.iter().filter(|l| **l == argv).count(), 2, "{lines:?}");
        assert_eq!(
            lines.iter().filter(|l| *l == "cookie cookie-1").count(),
            2,
            "{lines:?}"
        );
        assert!(lines.contains(&String::from("answer mismatch")));
        assert!(lines.contains(&String::from("answer match")));
        let everything = lines.join("\n");
        assert!(!everything.contains("wrong") && !everything.contains("right-password"));
        // The polkitd fake saw no response call: the helper does that.
        assert_eq!(setup.polkit.count_calls("AuthenticationAgentResponse2"), 0);
    });
}

fn prompts_are_unescaped() {
    let Some(setup) = start("pkesc") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let (system, _agent, prompts, _log) = agent(&setup, "esc", "escape").await;
        let me = agent_name(&system);
        let call = setup.polkit.begin(
            &me,
            DEFAULT_AGENT_PATH,
            Begin::new("cookie-1", vec![user(own_uid())]),
        );
        let prompt = AuthEvent::Prompt {
            text: String::from("Pass\twörd:"),
            echo: false,
        };
        until(|| prompts.has(&prompt)).await;
        prompts.request(0).respond(Secret::copy_from("x")).unwrap();
        wait_reply(&call).await.unwrap();
    });
}

fn echo_prompts_are_marked_as_echoing() {
    let Some(setup) = start("pkecho") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let (system, _agent, prompts, _log) = agent(&setup, "echo", "echo").await;
        let me = agent_name(&system);
        let call = setup.polkit.begin(
            &me,
            DEFAULT_AGENT_PATH,
            Begin::new("cookie-1", vec![user(own_uid())]),
        );
        let prompt = AuthEvent::Prompt {
            text: String::from("login: "),
            echo: true,
        };
        until(|| prompts.has(&prompt)).await;
        assert_eq!(
            prompts.request(0).state(),
            AuthState::Prompting {
                text: String::from("login: "),
                echo: true
            }
        );
        prompts.request(0).respond(Secret::copy_from("me")).unwrap();
        wait_reply(&call).await.unwrap();
    });
}

/// The pid the fake helper logged last.
fn last_pid(log: &Path) -> rustix::process::Pid {
    let line = log_lines(log)
        .into_iter()
        .rev()
        .find_map(|line| line.strip_prefix("pid ").map(str::to_owned))
        .expect("the helper logged its pid");
    rustix::process::Pid::from_raw(line.parse().unwrap()).unwrap()
}

fn the_user_cancels() {
    let Some(setup) = start("pkcncl") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let (system, agent, prompts, log) = agent(&setup, "cncl", "hang").await;
        let me = agent_name(&system);
        let call = setup.polkit.begin(
            &me,
            DEFAULT_AGENT_PATH,
            Begin::new("cookie-1", vec![user(own_uid())]),
        );
        let prompt = AuthEvent::Prompt {
            text: String::from("Password: "),
            echo: false,
        };
        until(|| prompts.has(&prompt)).await;
        let pid = last_pid(&log);
        // The helper runs.
        assert!(rustix::process::test_kill_process(pid).is_ok());

        let request = prompts.request(0);
        request.cancel();
        assert_eq!(request.state(), AuthState::Canceled);
        assert!(request.is_finished());
        assert_eq!(
            prompts.events().last(),
            Some(&AuthEvent::Canceled { by_daemon: false })
        );
        assert_eq!(error_name(&wait_reply(&call).await), ERROR_CANCELLED);
        // The helper was stopped and reaped (a zombie would still answer
        // signal 0).
        until(|| rustix::process::test_kill_process(pid).is_err()).await;
        assert!(agent.pending().is_empty());
        // Nothing more is possible.
        assert!(matches!(
            request.respond(Secret::copy_from("x")),
            Err(Error::Finished)
        ));
        request.cancel();
        assert_eq!(
            prompts
                .events()
                .iter()
                .filter(|e| matches!(e, AuthEvent::Canceled { .. }))
                .count(),
            1
        );
    });
}

fn polkitd_cancels() {
    let Some(setup) = start("pkdmn") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let (system, _agent, prompts, log) = agent(&setup, "dmn", "hang").await;
        let me = agent_name(&system);
        let call = setup.polkit.begin(
            &me,
            DEFAULT_AGENT_PATH,
            Begin::new("cookie-1", vec![user(own_uid())]),
        );
        let prompt = AuthEvent::Prompt {
            text: String::from("Password: "),
            echo: false,
        };
        until(|| prompts.has(&prompt)).await;
        let pid = last_pid(&log);
        let cancel = setup.polkit.cancel(&me, DEFAULT_AGENT_PATH, "cookie-1");
        wait_reply(&cancel).await.unwrap();
        assert_eq!(error_name(&wait_reply(&call).await), ERROR_CANCELLED);
        assert_eq!(
            prompts.events().last(),
            Some(&AuthEvent::Canceled { by_daemon: true })
        );
        until(|| rustix::process::test_kill_process(pid).is_err()).await;

        // An unknown cookie is an error of the cancel call.
        let unknown = setup.polkit.cancel(&me, DEFAULT_AGENT_PATH, "nope");
        assert_eq!(error_name(&wait_reply(&unknown).await), ERROR_FAILED);
    });
}

fn a_crashing_helper_is_retried() {
    let Some(setup) = start("pkcrash") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let (system, _agent, prompts, log) = agent(&setup, "crash", "crash").await;
        let me = agent_name(&system);
        let call = setup.polkit.begin(
            &me,
            DEFAULT_AGENT_PATH,
            Begin::new("cookie-1", vec![user(own_uid())]),
        );
        until(|| prompts.has(&AuthEvent::Failed { attempts: 2 })).await;
        let request = prompts.request(0);
        assert!(request.attempts() >= 2);
        assert!(!request.is_finished());
        let events = prompts.events();
        assert!(matches!(events[0], AuthEvent::Started(_)));
        assert_eq!(events[1], AuthEvent::Failed { attempts: 1 });
        assert!(matches!(events[2], AuthEvent::Started(_)));
        assert_eq!(events[3], AuthEvent::Failed { attempts: 2 });
        // Two helpers ran.
        let started = log_lines(&log)
            .iter()
            .filter(|line| line.starts_with("pid "))
            .count();
        assert!(started >= 2);
        request.cancel();
        assert_eq!(error_name(&wait_reply(&call).await), ERROR_CANCELLED);
        let attempts = request.attempts();
        // Cancelling stops the retries.
        sleep(Duration::from_millis(500)).await;
        assert_eq!(request.attempts(), attempts);
    });
}

fn a_helper_that_fails_without_asking_is_backed_off() {
    // polkit's helper writes `FAILURE` alone (no prompt) when it cannot
    // start PAM or is not setuid (`polkitagenthelper-pam.c`, its `error:`
    // path). That line must not count as a conversation: such a helper is
    // restarted with the backoff, not in a tight loop.
    let Some(setup) = start("pkfail0") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let (system, _agent, prompts, log) = agent(&setup, "fail0", "fail").await;
        let call = setup.polkit.begin(
            &agent_name(&system),
            DEFAULT_AGENT_PATH,
            Begin::new("cookie-1", vec![user(own_uid())]),
        );
        until(|| prompts.count() == 1).await;
        sleep(Duration::from_millis(1000)).await;
        let started = log_lines(&log)
            .iter()
            .filter(|line| line.starts_with("pid "))
            .count();
        // Two at once, then after 200 ms and 600 ms (and maybe a fifth
        // when the machine is slow to count): never dozens in a second.
        assert!((3..=6).contains(&started), "{started} helpers in 1 s");
        let request = prompts.request(0);
        assert!(!request.is_finished());
        assert!(
            !prompts
                .events()
                .iter()
                .any(|e| matches!(e, AuthEvent::Prompt { .. }))
        );
        request.cancel();
        assert_eq!(error_name(&wait_reply(&call).await), ERROR_CANCELLED);
    });
}

fn a_cookie_that_is_not_one_line_is_refused() {
    // The cookie is the helper's first stdin line: a newline in it would
    // hand its rest to the helper as the answer to the first prompt.
    let Some(setup) = start("pkcook") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let (system, agent, prompts, log) = agent(&setup, "cook", "ok").await;
        let me = agent_name(&system);
        for cookie in ["cookie\nright-password", "", &"c".repeat(4096)] {
            let call = setup.polkit.begin(
                &me,
                DEFAULT_AGENT_PATH,
                Begin::new(cookie, vec![user(own_uid())]),
            );
            assert_eq!(error_name(&wait_reply(&call).await), ERROR_FAILED);
        }
        assert_eq!(prompts.count(), 0);
        assert!(agent.pending().is_empty());
        // No helper ran.
        assert!(
            !log_lines(&log).iter().any(|line| line.starts_with("pid ")),
            "{:?}",
            log_lines(&log)
        );
    });
}

fn finished_requests_are_not_kept() {
    // A request that is over is not kept by the agent (with what the
    // prompt subscribed to it), whether or not `pending()` is ever called.
    let Some(setup) = start("pkkeep") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let system = setup.bus.connect().await.unwrap();
        let marker = Rc::new(());
        let subscriptions: Rc<RefCell<Vec<hypertk_svc_polkit::Subscription>>> = Rc::default();
        let prompted = Rc::new(std::cell::Cell::new(0));
        let prompt = {
            let marker = marker.clone();
            let subscriptions = subscriptions.clone();
            let prompted = prompted.clone();
            move |request: AuthRequest| {
                // The callback keeps only its subscription, not the request.
                let held = marker.clone();
                subscriptions.borrow_mut().push(request.subscribe(move |_| {
                    let _ = &held;
                }));
                prompted.set(prompted.get() + 1);
            }
        };
        let agent = PolkitAgent::register(&system, options("hang", &log_path("keep")), prompt)
            .await
            .unwrap();
        until(|| agent.is_registered()).await;
        // This test's and the prompt closure's.
        let base = Rc::strong_count(&marker);
        let me = agent_name(&system);
        let first = setup.polkit.begin(
            &me,
            DEFAULT_AGENT_PATH,
            Begin::new("cookie-1", vec![user(own_uid())]),
        );
        until(|| prompted.get() == 1).await;
        assert_eq!(Rc::strong_count(&marker), base + 1);
        let cancel = setup.polkit.cancel(&me, DEFAULT_AGENT_PATH, "cookie-1");
        wait_reply(&cancel).await.unwrap();
        assert_eq!(error_name(&wait_reply(&first).await), ERROR_CANCELLED);

        let second = setup.polkit.begin(
            &me,
            DEFAULT_AGENT_PATH,
            Begin::new("cookie-2", vec![user(own_uid())]),
        );
        until(|| prompted.get() == 2).await;
        // The first request is gone with its callback; the second holds one.
        assert_eq!(Rc::strong_count(&marker), base + 1);
        let cancel = setup.polkit.cancel(&me, DEFAULT_AGENT_PATH, "cookie-2");
        wait_reply(&cancel).await.unwrap();
        assert_eq!(error_name(&wait_reply(&second).await), ERROR_CANCELLED);
        drop(agent);
    });
}

fn a_missing_helper_ends_the_request() {
    let Some(setup) = start("pkmiss") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let system = setup.bus.connect().await.unwrap();
        let mut opts = options("ok", &log_path("miss"));
        opts.helper = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("no-such-helper");
        let prompts = Prompts::default();
        let agent = PolkitAgent::register(&system, opts, prompts.callback())
            .await
            .unwrap();
        until(|| agent.is_registered()).await;
        let call = setup.polkit.begin(
            &agent_name(&system),
            DEFAULT_AGENT_PATH,
            Begin::new("cookie-1", vec![user(own_uid())]),
        );
        let reply = wait_reply(&call).await;
        assert_eq!(error_name(&reply), ERROR_FAILED);
        let request = prompts.request(0);
        assert_eq!(request.state(), AuthState::Failed);
        assert!(request.is_finished());
        assert!(
            prompts
                .events()
                .iter()
                .any(|e| matches!(e, AuthEvent::HelperError(text) if !text.is_empty())),
            "{:?}",
            prompts.events()
        );
        // No retry without a helper.
        assert!(
            !prompts
                .events()
                .iter()
                .any(|e| matches!(e, AuthEvent::Failed { .. }))
        );
        assert!(agent.pending().is_empty());
    });
}

fn an_endless_line_fails_the_attempt() {
    let Some(setup) = start("pkflood") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let (system, _agent, prompts, log) = agent(&setup, "flood", "flood").await;
        let call = setup.polkit.begin(
            &agent_name(&system),
            DEFAULT_AGENT_PATH,
            Begin::new("cookie-1", vec![user(own_uid())]),
        );
        // A line over 64 KiB ends the attempt as a failure; the helper is
        // stopped and a new one starts.
        until(|| prompts.has(&AuthEvent::Failed { attempts: 1 })).await;
        let pid_lines = || {
            log_lines(&log)
                .iter()
                .filter(|line| line.starts_with("pid "))
                .count()
        };
        until(|| pid_lines() >= 2).await;
        prompts.request(0).cancel();
        assert_eq!(error_name(&wait_reply(&call).await), ERROR_CANCELLED);
    });
}

// ---------------------------------------------------------------------------
// Identities, answers, the Authority.

fn identities_and_their_choice() {
    let Some(setup) = start("pkident") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let (system, _agent, prompts, log) = agent(&setup, "ident", "hang").await;
        let me = agent_name(&system);
        let name = own_name();
        let own = Identity::UnixUser {
            uid: own_uid(),
            name: Some(name.clone()),
        };

        // A group first, then the user: the default identity is the user.
        let call = setup.polkit.begin(
            &me,
            DEFAULT_AGENT_PATH,
            Begin::new("cookie-1", vec![group(0), user(own_uid())]),
        );
        until(|| prompts.count() == 1).await;
        let request = prompts.request(0);
        assert_eq!(request.default_identity(), Some(own.clone()));
        let identities = request.identities();
        assert_eq!(identities.len(), 2);
        assert!(matches!(identities[0], Identity::UnixGroup { gid: 0, .. }));
        assert_eq!(identities[1], own);
        until(|| request.identity() == Some(own.clone())).await;

        // A group cannot be started; the request is unharmed.
        let result = request.start(&identities[0]);
        assert!(
            matches!(result, Err(Error::UnsupportedIdentity(_))),
            "{result:?}"
        );
        // Neither can an identity that was not offered.
        let stranger = Identity::UnixUser {
            uid: 4_294_967_294,
            name: Some(String::from("stranger")),
        };
        assert!(matches!(
            request.start(&stranger),
            Err(Error::UnsupportedIdentity(_))
        ));
        assert!(!request.is_finished());
        request.cancel();
        wait_reply(&call).await.ok();

        // Two users: start the one that is not the default. Restarting does
        // not count as a failed attempt.
        let call = setup.polkit.begin(
            &me,
            DEFAULT_AGENT_PATH,
            Begin::new("cookie-2", vec![user(own_uid()), user(0)]),
        );
        until(|| prompts.count() == 2).await;
        let request = prompts.request(1);
        let root = request.identities()[1].clone();
        assert_eq!(root.user_name(), Some("root"));
        until(|| request.identity() == Some(own.clone())).await;
        request.start(&root).unwrap();
        assert_eq!(request.identity(), Some(root.clone()));
        assert_eq!(request.attempts(), 0);
        let started = |identity: &Identity| {
            let argv = format!("argv {}", identity.user_name().unwrap());
            log_lines(&log).iter().filter(|l| **l == argv).count()
        };
        until(|| started(&root) == 1).await;
        assert!(
            prompts
                .events()
                .iter()
                .any(|e| *e == AuthEvent::Started(root.clone()))
        );
        assert!(
            !prompts
                .events()
                .iter()
                .any(|e| matches!(e, AuthEvent::Failed { .. }))
        );
        request.cancel();
        wait_reply(&call).await.ok();

        // An identity of the wrong value type is `Other`; with nothing else
        // to start, the request waits for a choice or a cancel.
        let wrong = (
            String::from("unix-user"),
            std::collections::HashMap::from([(
                String::from("uid"),
                hypertk_dbus::zvariant::Value::from("zero")
                    .try_into()
                    .unwrap(),
            )]),
        );
        let call = setup
            .polkit
            .begin(&me, DEFAULT_AGENT_PATH, Begin::new("cookie-3", vec![wrong]));
        until(|| prompts.count() == 3).await;
        let request = prompts.request(2);
        assert_eq!(
            request.identities(),
            [Identity::Other {
                kind: String::from("unix-user")
            }]
        );
        assert_eq!(request.default_identity(), None);
        sleep(Duration::from_millis(100)).await;
        assert_eq!(request.state(), AuthState::Idle);
        assert_eq!(request.identity(), None);
        request.cancel();
        wait_reply(&call).await.ok();
    });
}

fn answers_are_checked() {
    let Some(setup) = start("pkans") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let (system, _agent, prompts, _log) = agent(&setup, "ans", "hang").await;
        let me = agent_name(&system);
        let call = setup.polkit.begin(
            &me,
            DEFAULT_AGENT_PATH,
            Begin::new("cookie-1", vec![user(own_uid())]),
        );
        until(|| prompts.count() == 1).await;
        let request = prompts.request(0);
        // Before the prompt arrives an answer is refused, not queued.
        if request.state() == AuthState::Idle {
            let refused = request.respond(Secret::copy_from("early"));
            assert!(
                matches!(&refused, Err(Error::Helper(e)) if e.kind() == std::io::ErrorKind::InvalidInput),
                "{refused:?}"
            );
        }
        until(|| matches!(request.state(), AuthState::Prompting { .. })).await;
        request.respond(Secret::copy_from("one")).unwrap();
        // Checking: a second answer has no prompt.
        let again = request.respond(Secret::copy_from("two"));
        assert!(
            matches!(&again, Err(Error::Helper(e)) if e.kind() == std::io::ErrorKind::InvalidInput),
            "{again:?}"
        );
        request.cancel();
        wait_reply(&call).await.ok();
        assert!(matches!(
            request.start(&request.identities()[0]),
            Err(Error::Finished)
        ));
    });
}

fn the_authority_is_answered_on_request() {
    let Some(setup) = start("pkresp") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let system = setup.bus.connect().await.unwrap();
        let log = log_path("resp");
        let mut opts = options("ok", &log);
        opts.respond_to_authority = true;
        let prompts = Prompts::default();
        let agent = PolkitAgent::register(&system, opts, prompts.callback())
            .await
            .unwrap();
        until(|| agent.is_registered()).await;
        let call = setup.polkit.begin(
            &agent_name(&system),
            DEFAULT_AGENT_PATH,
            Begin::new("cookie-1", vec![user(own_uid())]),
        );
        let prompt = AuthEvent::Prompt {
            text: String::from("Password: "),
            echo: false,
        };
        until(|| prompts.has(&prompt)).await;
        prompts
            .request(0)
            .respond(Secret::copy_from("right-password"))
            .unwrap();
        wait_reply(&call).await.unwrap();
        // The response reached the Authority before the reply.
        assert_eq!(
            setup
                .polkit
                .find_call("AuthenticationAgentResponse2")
                .unwrap()
                .text,
            format!(
                "AuthenticationAgentResponse2 uid={uid} cookie=cookie-1 unix-user uid={uid}",
                uid = own_uid()
            )
        );
        assert_eq!(prompts.events().last(), Some(&AuthEvent::Succeeded));

        // Its failure is only logged: the request still succeeds.
        setup.polkit.fail_next(
            "AuthenticationAgentResponse2",
            "org.freedesktop.PolicyKit1.Error.NotAuthorized",
        );
        let call = setup.polkit.begin(
            &agent_name(&system),
            DEFAULT_AGENT_PATH,
            Begin::new("cookie-2", vec![user(own_uid())]),
        );
        until(|| prompts.count() == 2).await;
        until(|| matches!(prompts.request(1).state(), AuthState::Prompting { .. })).await;
        prompts
            .request(1)
            .respond(Secret::copy_from("right-password"))
            .unwrap();
        wait_reply(&call).await.unwrap();
        assert_eq!(setup.polkit.count_calls("AuthenticationAgentResponse2"), 2);
    });
}

fn calls_from_other_connections_are_refused() {
    let Some(setup) = start("pkdeny") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let (system, _agent, prompts, _log) = agent(&setup, "deny", "ok").await;
        let me = agent_name(&system);
        let stranger = setup.bus.blocking_connection().unwrap();
        let begin = call_agent(
            &stranger,
            &me,
            DEFAULT_AGENT_PATH,
            "BeginAuthentication",
            (
                "org.example.run".to_owned(),
                "message".to_owned(),
                String::new(),
                std::collections::HashMap::<String, String>::new(),
                "cookie-x".to_owned(),
                vec![user(own_uid())],
            ),
        );
        assert_eq!(
            error_name(&wait_reply(&begin).await),
            "org.freedesktop.DBus.Error.AccessDenied"
        );
        let cancel = call_agent(
            &stranger,
            &me,
            DEFAULT_AGENT_PATH,
            "CancelAuthentication",
            ("cookie-x".to_owned(),),
        );
        assert_eq!(
            error_name(&wait_reply(&cancel).await),
            "org.freedesktop.DBus.Error.AccessDenied"
        );
        sleep(Duration::from_millis(50)).await;
        assert_eq!(prompts.count(), 0);
    });
}

fn several_requests_are_independent() {
    let Some(setup) = start("pkmany") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let (system, agent, prompts, _log) = agent(&setup, "many", "hang").await;
        let me = agent_name(&system);
        let first = setup.polkit.begin(
            &me,
            DEFAULT_AGENT_PATH,
            Begin::new("cookie-1", vec![user(own_uid())]),
        );
        // The calls come from threads: the second waits for the first.
        until(|| prompts.count() == 1).await;
        let second = setup.polkit.begin(
            &me,
            DEFAULT_AGENT_PATH,
            Begin::new("cookie-2", vec![user(own_uid())]),
        );
        until(|| prompts.count() == 2).await;
        let pending = agent.pending();
        assert_eq!(pending.len(), 2);
        assert!(pending[0].same(&prompts.request(0)));
        assert!(pending[1].same(&prompts.request(1)));

        // The same cookie twice is refused.
        let duplicate = setup.polkit.begin(
            &me,
            DEFAULT_AGENT_PATH,
            Begin::new("cookie-2", vec![user(own_uid())]),
        );
        assert_eq!(error_name(&wait_reply(&duplicate).await), ERROR_FAILED);
        assert_eq!(agent.pending().len(), 2);

        // Finishing one leaves the other.
        prompts.request(0).cancel();
        assert_eq!(error_name(&wait_reply(&first).await), ERROR_CANCELLED);
        let pending = agent.pending();
        assert_eq!(pending.len(), 1);
        assert!(pending[0].same(&prompts.request(1)));
        assert!(!prompts.request(1).is_finished());
        prompts.request(1).cancel();
        assert_eq!(error_name(&wait_reply(&second).await), ERROR_CANCELLED);
        assert!(agent.pending().is_empty());
    });
}

fn dropping_the_agent_cancels_and_unregisters() {
    let Some(setup) = start("pkdrop") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let (system, agent, prompts, log) = agent(&setup, "drop", "hang").await;
        let me = agent_name(&system);
        let call = setup.polkit.begin(
            &me,
            DEFAULT_AGENT_PATH,
            Begin::new("cookie-1", vec![user(own_uid())]),
        );
        let prompt = AuthEvent::Prompt {
            text: String::from("Password: "),
            echo: false,
        };
        until(|| prompts.has(&prompt)).await;
        let pid = last_pid(&log);
        let request = prompts.request(0);
        drop(agent);
        assert!(request.is_finished());
        assert_eq!(error_name(&wait_reply(&call).await), ERROR_CANCELLED);
        until(|| rustix::process::test_kill_process(pid).is_err()).await;
        until(|| setup.polkit.count_calls("UnregisterAuthenticationAgent") == 1).await;
    });
}

fn the_helper_socket_is_used_when_it_exists() {
    // polkit's socket-activated helper: the user name line, then the
    // cookie line, then the same protocol on the socket.
    use std::io::{BufRead, BufReader, Write};
    use std::os::unix::net::UnixListener;

    let Some(setup) = start("pksock") else { return };
    let dir = hypertk_core::testing::ShortTempDir::new("pksock").unwrap();
    let socket = dir.path().join("helper.sock");
    let listener = UnixListener::bind(&socket).unwrap();
    let served = std::thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        let mut writer = stream.try_clone().unwrap();
        let mut reader = BufReader::new(stream);
        let mut user_line = String::new();
        let mut cookie_line = String::new();
        reader.read_line(&mut user_line).unwrap();
        reader.read_line(&mut cookie_line).unwrap();
        writer
            .write_all(b"PAM_PROMPT_ECHO_OFF Password: \n")
            .unwrap();
        let mut answer = String::new();
        reader.read_line(&mut answer).unwrap();
        let verdict: &[u8] = if answer == "right-password\n" {
            b"SUCCESS\n"
        } else {
            b"FAILURE\n"
        };
        writer.write_all(verdict).unwrap();
        (user_line, cookie_line)
    });
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let system = setup.bus.connect().await.unwrap();
        let mut opts = options("ok", &log_path("sock"));
        // The program does not exist: only the socket can work.
        opts.helper = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("no-such-helper");
        opts.helper_socket = Some(socket.clone());
        let prompts = Prompts::default();
        let agent = PolkitAgent::register(&system, opts, prompts.callback())
            .await
            .unwrap();
        until(|| agent.is_registered()).await;
        let call = setup.polkit.begin(
            &agent_name(&system),
            DEFAULT_AGENT_PATH,
            Begin::new("cookie-1", vec![user(own_uid())]),
        );
        let prompt = AuthEvent::Prompt {
            text: String::from("Password: "),
            echo: false,
        };
        until(|| prompts.has(&prompt)).await;
        prompts
            .request(0)
            .respond(Secret::copy_from("right-password"))
            .unwrap();
        wait_reply(&call).await.unwrap();
    });
    let (user_line, cookie_line) = served.join().unwrap();
    assert_eq!(user_line, format!("{}\n", own_name()));
    assert_eq!(cookie_line, "cookie-1\n");
}

fn a_socket_that_does_not_connect_falls_back_to_the_helper() {
    // polkit's agent session (`polkitagentsession.c`) warns and spawns the
    // setuid helper when the socket path exists but the connection fails: a
    // stale socket file (bound once, nobody listens) is such a path.
    use std::os::unix::net::UnixListener;

    let Some(setup) = start("pkstale") else {
        return;
    };
    let dir = hypertk_core::testing::ShortTempDir::new("pkstale").unwrap();
    let socket = dir.path().join("helper.sock");
    drop(UnixListener::bind(&socket).unwrap());
    assert!(socket.exists());
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let system = setup.bus.connect().await.unwrap();
        let log = log_path("stale");
        let mut opts = options("ok", &log);
        opts.helper_socket = Some(socket.clone());
        let prompts = Prompts::default();
        let agent = PolkitAgent::register(&system, opts, prompts.callback())
            .await
            .unwrap();
        until(|| agent.is_registered()).await;
        let call = setup.polkit.begin(
            &agent_name(&system),
            DEFAULT_AGENT_PATH,
            Begin::new("cookie-1", vec![user(own_uid())]),
        );
        let prompt = AuthEvent::Prompt {
            text: String::from("Password: "),
            echo: false,
        };
        until(|| prompts.has(&prompt)).await;
        assert!(
            !prompts
                .events()
                .iter()
                .any(|e| matches!(e, AuthEvent::HelperError(_)))
        );
        prompts
            .request(0)
            .respond(Secret::copy_from("right-password"))
            .unwrap();
        wait_reply(&call).await.unwrap();
        // The program ran, with the user name as its only argument.
        let argv = format!("argv {}", own_name());
        assert!(log_lines(&log).contains(&argv), "{:?}", log_lines(&log));
    });
}

fn the_helper_gets_the_locale_variables_only() {
    // polkit's helper reads LANG, LANGUAGE and LC_MESSAGES from its caller
    // (`polkitagenthelper-pam.c`) and nothing else survives its clearenv:
    // the agent passes these three from its own environment, no other
    // variable of the agent, and the options' variables on top.
    let env = [
        ("LANG", "en_GB.UTF-8"),
        ("LANGUAGE", "pl:en"),
        ("LC_MESSAGES", "pl_PL.UTF-8"),
        ("HYPERTK_UNRELATED_VARIABLE", "must-not-pass"),
    ];
    if in_child("the_helper_gets_the_locale_variables_only", &env) {
        return;
    }
    let Some(setup) = start("pklang") else { return };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let (system, _agent, prompts, log) = agent(&setup, "lang", "ok").await;
        let call = setup.polkit.begin(
            &agent_name(&system),
            DEFAULT_AGENT_PATH,
            Begin::new("cookie-1", vec![user(own_uid())]),
        );
        let prompt = AuthEvent::Prompt {
            text: String::from("Password: "),
            echo: false,
        };
        until(|| prompts.has(&prompt)).await;
        prompts
            .request(0)
            .respond(Secret::copy_from("right-password"))
            .unwrap();
        wait_reply(&call).await.unwrap();
        let lines = log_lines(&log);
        assert!(
            lines.contains(&String::from(
                "env LANG=en_GB.UTF-8 LANGUAGE=pl:en LC_MESSAGES=pl_PL.UTF-8"
            )),
            "{lines:?}"
        );
        assert!(lines.contains(&String::from("env-other ")), "{lines:?}");
    });
}
