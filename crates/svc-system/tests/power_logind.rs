//! HyperTK, no upstream counterpart: `hypertk_svc_system::logind` against a
//! fake logind on a private bus.
//!
//! Expected behaviour comes from `org.freedesktop.login1(5)` (the manager's
//! `GetSession`, `GetSessionByPID`, `Inhibit`, `PowerOff` ... `Can*`
//! methods and `PrepareForSleep`; the session's `Lock`/`Unlock` signals,
//! `SetLockedHint`, `SetIdleHint`, `SetBrightness` and properties) and from
//! the task text of the contract (`docs/api/hypertk-svc-system.md`
//! section 5).

mod power_support;

use std::os::fd::OwnedFd;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use hypertk_core::EventLoop;
use hypertk_dbus::testing::PrivateBus;
use hypertk_dbus::zvariant::{self, OwnedObjectPath};
use hypertk_svc_system::logind::{LOGIN1_NAME, LOGIN1_PATH};
use hypertk_svc_system::{CanAnswer, InhibitMode, InhibitWhat, Logind, LogindEvent, PowerAction};
use power_support::{CallLog, announce, record, run, until};

const SESSION_PATH: &str = "/org/freedesktop/login1/session/_3c7";
const MANAGER: &str = "org.freedesktop.login1.Manager";
const SESSION: &str = "org.freedesktop.login1.Session";

/// What the fake answers and keeps.
#[derive(Default)]
struct State {
    log: CallLog,
    can: Mutex<std::collections::HashMap<&'static str, &'static str>>,
    active: Mutex<bool>,
    locked: Mutex<bool>,
    idle: Mutex<bool>,
    /// The read ends of the pipes handed out by `Inhibit`.
    pipes: Mutex<Vec<OwnedFd>>,
}

struct Manager {
    state: Arc<State>,
}

impl Manager {
    fn answer(&self, method: &'static str) -> String {
        self.state
            .can
            .lock()
            .unwrap()
            .get(method)
            .copied()
            .unwrap_or("yes")
            .to_owned()
    }
}

#[zbus::interface(name = "org.freedesktop.login1.Manager")]
impl Manager {
    #[zbus(name = "GetSessionByPID")]
    fn get_session_by_pid(&self, pid: u32) -> OwnedObjectPath {
        self.state.log.push(format!("GetSessionByPID({pid})"));
        OwnedObjectPath::try_from(SESSION_PATH).unwrap()
    }

    #[zbus(name = "GetSession")]
    fn get_session(&self, id: String) -> zbus::fdo::Result<OwnedObjectPath> {
        self.state.log.push(format!("GetSession({id})"));
        if id == "c7" {
            Ok(OwnedObjectPath::try_from(SESSION_PATH).unwrap())
        } else {
            Err(zbus::fdo::Error::Failed(format!("no session {id}")))
        }
    }

    #[zbus(name = "CanPowerOff")]
    fn can_power_off(&self) -> String {
        self.answer("CanPowerOff")
    }

    #[zbus(name = "CanReboot")]
    fn can_reboot(&self) -> String {
        self.answer("CanReboot")
    }

    #[zbus(name = "CanSuspend")]
    fn can_suspend(&self) -> String {
        self.answer("CanSuspend")
    }

    #[zbus(name = "CanHibernate")]
    fn can_hibernate(&self) -> String {
        self.answer("CanHibernate")
    }

    #[zbus(name = "CanHybridSleep")]
    fn can_hybrid_sleep(&self) -> String {
        self.answer("CanHybridSleep")
    }

    // There is no CanSuspendThenHibernate: an older logind.

    #[zbus(name = "PowerOff")]
    fn power_off(&self, interactive: bool) {
        self.state.log.push(format!("PowerOff({interactive})"));
    }

    #[zbus(name = "Reboot")]
    fn reboot(&self, interactive: bool) {
        self.state.log.push(format!("Reboot({interactive})"));
    }

    #[zbus(name = "Suspend")]
    fn suspend(&self, interactive: bool) {
        self.state.log.push(format!("Suspend({interactive})"));
    }

    #[zbus(name = "Inhibit")]
    fn inhibit(
        &self,
        what: String,
        who: String,
        why: String,
        mode: String,
    ) -> zbus::fdo::Result<zvariant::OwnedFd> {
        self.state
            .log
            .push(format!("Inhibit({what},{who},{why},{mode})"));
        let (read, write) =
            rustix::pipe::pipe().map_err(|e| zbus::fdo::Error::Failed(e.to_string()))?;
        self.state.pipes.lock().unwrap().push(read);
        Ok(zvariant::OwnedFd::from(write))
    }
}

struct Session {
    state: Arc<State>,
}

#[zbus::interface(name = "org.freedesktop.login1.Session")]
impl Session {
    #[zbus(property)]
    fn id(&self) -> String {
        "c7".to_owned()
    }

    #[zbus(property)]
    fn name(&self) -> String {
        "tester".to_owned()
    }

    #[zbus(property)]
    fn user(&self) -> (u32, OwnedObjectPath) {
        (
            1234,
            OwnedObjectPath::try_from("/org/freedesktop/login1/user/_1234").unwrap(),
        )
    }

    #[zbus(property)]
    fn seat(&self) -> (String, OwnedObjectPath) {
        (
            "seat0".to_owned(),
            OwnedObjectPath::try_from("/org/freedesktop/login1/seat/seat0").unwrap(),
        )
    }

    #[zbus(property)]
    fn class(&self) -> String {
        "user".to_owned()
    }

    #[zbus(property, name = "Type")]
    fn kind(&self) -> String {
        "wayland".to_owned()
    }

    #[zbus(property)]
    fn state(&self) -> String {
        "active".to_owned()
    }

    #[zbus(property)]
    fn active(&self) -> bool {
        *self.state.active.lock().unwrap()
    }

    #[zbus(property)]
    fn locked_hint(&self) -> bool {
        *self.state.locked.lock().unwrap()
    }

    #[zbus(property)]
    fn idle_hint(&self) -> bool {
        *self.state.idle.lock().unwrap()
    }

    #[zbus(property)]
    fn idle_since_hint_monotonic(&self) -> u64 {
        if *self.state.idle.lock().unwrap() {
            5_000_000
        } else {
            0
        }
    }

    #[zbus(name = "Lock")]
    fn lock(&self) {
        self.state.log.push("Lock()");
    }

    #[zbus(name = "Unlock")]
    fn unlock(&self) {
        self.state.log.push("Unlock()");
    }

    #[zbus(name = "SetLockedHint")]
    fn set_locked_hint(&self, locked: bool) {
        self.state.log.push(format!("SetLockedHint({locked})"));
    }

    #[zbus(name = "SetIdleHint")]
    fn set_idle_hint(&self, idle: bool) {
        self.state.log.push(format!("SetIdleHint({idle})"));
    }

    #[zbus(name = "SetBrightness")]
    fn set_brightness(&self, subsystem: String, name: String, value: u32) {
        self.state
            .log
            .push(format!("SetBrightness({subsystem},{name},{value})"));
    }
}

fn fake_logind(daemon: &PrivateBus, state: &Arc<State>) -> zbus::blocking::Connection {
    zbus::blocking::connection::Builder::address(daemon.address())
        .unwrap()
        .serve_at(
            LOGIN1_PATH,
            Manager {
                state: state.clone(),
            },
        )
        .unwrap()
        .serve_at(
            SESSION_PATH,
            Session {
                state: state.clone(),
            },
        )
        .unwrap()
        .name(LOGIN1_NAME)
        .unwrap()
        .build()
        .unwrap()
}

fn emit(connection: &zbus::blocking::Connection, path: &str, interface: &str, member: &str) {
    connection
        .emit_signal(None::<&str>, path, interface, member, &())
        .unwrap();
}

fn prepare_for_sleep(connection: &zbus::blocking::Connection, start: bool) {
    connection
        .emit_signal(
            None::<&str>,
            LOGIN1_PATH,
            MANAGER,
            "PrepareForSleep",
            &(start,),
        )
        .unwrap();
}

/// Whether the write ends of a pipe are all closed (its read end sees end
/// of file).
fn writers_gone(read: &OwnedFd) -> bool {
    let mut fds = [rustix::event::PollFd::new(
        read,
        rustix::event::PollFlags::IN,
    )];
    let now = rustix::event::Timespec {
        tv_sec: 0,
        tv_nsec: 0,
    };
    if rustix::event::poll(&mut fds, Some(&now)).unwrap() == 0 {
        return false;
    }
    // Readable: nothing was written, so this is the end of file.
    let mut byte = [0u8; 1];
    rustix::io::read(read, &mut byte).is_ok_and(|count| count == 0)
}

#[test]
fn the_session_is_found_by_pid_or_by_id() {
    let Some(daemon) = PrivateBus::start("plsess") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let state = Arc::new(State::default());
    *state.active.lock().unwrap() = true;
    let _fake = fake_logind(&daemon, &state);
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let by_pid = Logind::connect(&bus, None).await.unwrap();
        assert!(
            state
                .log
                .contains(&format!("GetSessionByPID({})", std::process::id())),
            "{:?}",
            state.log.all()
        );
        let info = by_pid.session();
        assert_eq!(info.id, "c7");
        assert_eq!(info.path, SESSION_PATH);
        assert_eq!(info.user_name, "tester");
        assert_eq!(info.uid, 1234);
        assert_eq!(info.seat.as_deref(), Some("seat0"));
        assert_eq!(info.class, "user");
        assert_eq!(info.kind, "wayland");
        assert_eq!(info.state, "active");
        assert!(info.active && !info.locked_hint && !info.idle_hint);
        assert_eq!(info.idle_since, None);
        assert!(by_pid.is_connected());

        let by_id = Logind::connect(&bus, Some("c7")).await.unwrap();
        assert!(state.log.contains("GetSession(c7)"));
        assert_eq!(by_id.session().path, SESSION_PATH);

        // An id logind does not know falls back to the pid.
        let before = state
            .log
            .count(&format!("GetSessionByPID({})", std::process::id()));
        let fallback = Logind::connect(&bus, Some("nope")).await.unwrap();
        assert!(state.log.contains("GetSession(nope)"));
        assert_eq!(
            state
                .log
                .count(&format!("GetSessionByPID({})", std::process::id())),
            before + 1
        );
        assert_eq!(fallback.session().id, "c7");
    });
}

#[test]
fn session_properties_and_signals_reach_subscribers_in_order() {
    let Some(daemon) = PrivateBus::start("plsig") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let state = Arc::new(State::default());
    let fake = fake_logind(&daemon, &state);
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let logind = Logind::connect(&bus, None).await.unwrap();
        assert!(!logind.session().active);
        let (events, callback) = record::<LogindEvent>();
        let _subscription = logind.subscribe(callback);

        *state.active.lock().unwrap() = true;
        *state.locked.lock().unwrap() = true;
        *state.idle.lock().unwrap() = true;
        announce(
            &fake,
            SESSION_PATH,
            SESSION,
            vec![
                ("Active", true.into()),
                ("LockedHint", true.into()),
                ("IdleHint", true.into()),
                ("IdleSinceHintMonotonic", 5_000_000u64.into()),
            ],
        );
        until(|| logind.session().active).await;
        let info = logind.session();
        assert!(info.locked_hint && info.idle_hint);
        assert_eq!(info.idle_since, Some(Duration::from_secs(5)));
        assert!(events.borrow().contains(&LogindEvent::SessionChanged));
        events.borrow_mut().clear();

        // Interleaved on purpose: arrival order is delivery order.
        emit(&fake, SESSION_PATH, SESSION, "Lock");
        prepare_for_sleep(&fake, true);
        emit(&fake, SESSION_PATH, SESSION, "Unlock");
        prepare_for_sleep(&fake, false);
        fake.emit_signal(
            None::<&str>,
            LOGIN1_PATH,
            MANAGER,
            "PrepareForShutdown",
            &(true,),
        )
        .unwrap();
        // The session of another user is not ours.
        emit(
            &fake,
            "/org/freedesktop/login1/session/_3c9",
            SESSION,
            "Lock",
        );
        until(|| events.borrow().len() >= 5).await;
        // Give the other session's Lock time to (wrongly) arrive.
        hypertk_core::sleep(Duration::from_millis(100)).await;
        let order: Vec<LogindEvent> = events
            .borrow()
            .iter()
            .filter(|event| !matches!(event, LogindEvent::SessionChanged | LogindEvent::CanChanged))
            .cloned()
            .collect();
        assert_eq!(
            order,
            [
                LogindEvent::Lock,
                LogindEvent::PrepareForSleep(true),
                LogindEvent::Unlock,
                LogindEvent::PrepareForSleep(false),
                LogindEvent::PrepareForShutdown(true),
            ]
        );
    });
}

#[test]
fn can_answers_map_and_power_calls_reach_the_manager() {
    let Some(daemon) = PrivateBus::start("plcan") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let state = Arc::new(State::default());
    {
        let mut can = state.can.lock().unwrap();
        can.insert("CanPowerOff", "yes");
        can.insert("CanReboot", "no");
        can.insert("CanSuspend", "challenge");
        can.insert("CanHibernate", "na");
        can.insert("CanHybridSleep", "maybe");
    }
    let fake = fake_logind(&daemon, &state);
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let logind = Logind::connect(&bus, None).await.unwrap();
        assert_eq!(logind.can(PowerAction::PowerOff), CanAnswer::Yes);
        assert_eq!(logind.can(PowerAction::Reboot), CanAnswer::No);
        assert_eq!(logind.can(PowerAction::Suspend), CanAnswer::Challenge);
        assert_eq!(logind.can(PowerAction::Hibernate), CanAnswer::Na);
        assert_eq!(
            logind.can(PowerAction::HybridSleep),
            CanAnswer::Other("maybe".into())
        );
        // The fake has no such method.
        assert_eq!(logind.can(PowerAction::SuspendThenHibernate), CanAnswer::Na);
        assert!(CanAnswer::Yes.is_possible() && CanAnswer::Challenge.is_possible());
        assert!(!CanAnswer::No.is_possible() && !CanAnswer::Na.is_possible());

        logind.power(PowerAction::Suspend, true).await.unwrap();
        logind.power(PowerAction::PowerOff, false).await.unwrap();
        logind.power(PowerAction::Reboot, true).await.unwrap();
        // An action the manager lacks is an error reply, not a panic.
        let error = logind
            .power(PowerAction::Hibernate, true)
            .await
            .unwrap_err();
        assert!(error.is_unknown(), "{error:?}");
        let calls = state.log.all();
        assert!(calls.contains(&"Suspend(true)".to_owned()), "{calls:?}");
        assert!(calls.contains(&"PowerOff(false)".to_owned()));
        assert!(calls.contains(&"Reboot(true)".to_owned()));

        // After resuming the answers are asked again and a difference is
        // reported.
        let (events, callback) = record::<LogindEvent>();
        let _subscription = logind.subscribe(callback);
        state.can.lock().unwrap().insert("CanReboot", "yes");
        prepare_for_sleep(&fake, false);
        until(|| logind.can(PowerAction::Reboot) == CanAnswer::Yes).await;
        until(|| events.borrow().contains(&LogindEvent::CanChanged)).await;
        assert_eq!(events.borrow()[0], LogindEvent::PrepareForSleep(false));

        // Explicitly.
        state.can.lock().unwrap().insert("CanReboot", "no");
        logind.refresh_can().await.unwrap();
        assert_eq!(logind.can(PowerAction::Reboot), CanAnswer::No);
    });
}

#[test]
fn an_inhibitor_holds_a_pipe_until_it_drops() {
    let Some(daemon) = PrivateBus::start("plinh") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let state = Arc::new(State::default());
    let _fake = fake_logind(&daemon, &state);
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let logind = Logind::connect(&bus, None).await.unwrap();
        let inhibitor = logind
            .inhibit(
                InhibitWhat::SLEEP | InhibitWhat::IDLE,
                "who",
                "why",
                InhibitMode::Delay,
            )
            .await
            .unwrap();
        assert!(
            state.log.contains("Inhibit(sleep:idle,who,why,delay)"),
            "{:?}",
            state.log.all()
        );
        assert_eq!(inhibitor.what(), InhibitWhat::SLEEP | InhibitWhat::IDLE);
        assert_eq!(inhibitor.mode(), InhibitMode::Delay);
        // The fake sees the other end open while the inhibitor lives ...
        until(|| !state.pipes.lock().unwrap().is_empty()).await;
        assert!(!writers_gone(&state.pipes.lock().unwrap()[0]));
        inhibitor.release();
        // ... and hung up (no duplicate of the descriptor is left) after. Waited for (bounded by `run`): zbus
        // receives descriptors without MSG_CMSG_CLOEXEC, so a child that another test's thread spawns (its
        // dbus-daemon) while the reply is read inherits a copy until it exits; a duplicate kept here never closes.
        until(|| writers_gone(&state.pipes.lock().unwrap()[0])).await;

        let second = logind
            .inhibit(InhibitWhat::SHUTDOWN, "w", "y", InhibitMode::Block)
            .await
            .unwrap();
        assert!(state.log.contains("Inhibit(shutdown,w,y,block)"));
        drop(second);
        until(|| writers_gone(&state.pipes.lock().unwrap()[1])).await;
    });
}

#[test]
fn the_session_methods_reach_logind() {
    let Some(daemon) = PrivateBus::start("plmeth") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let state = Arc::new(State::default());
    let _fake = fake_logind(&daemon, &state);
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let logind = Logind::connect(&bus, None).await.unwrap();
        logind
            .set_brightness("backlight", "intel_backlight", 120)
            .await
            .unwrap();
        logind.set_locked_hint(true).await.unwrap();
        logind.set_idle_hint(false).await.unwrap();
        logind.lock_session().await.unwrap();
        logind.unlock_session().await.unwrap();
        assert!(state.log.contains("Lock()") && state.log.contains("Unlock()"));
        let calls = state.log.all();
        assert!(
            calls.contains(&"SetBrightness(backlight,intel_backlight,120)".to_owned()),
            "{calls:?}"
        );
        assert!(calls.contains(&"SetLockedHint(true)".to_owned()));
        assert!(calls.contains(&"SetIdleHint(false)".to_owned()));
    });
}

#[test]
fn logind_leaving_and_coming_back_reloads() {
    let Some(daemon) = PrivateBus::start("plgone") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let state = Arc::new(State::default());
    *state.active.lock().unwrap() = true;
    let fake = fake_logind(&daemon, &state);
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let logind = Logind::connect(&bus, None).await.unwrap();
        let (events, callback) = record::<LogindEvent>();
        let _subscription = logind.subscribe(callback);
        // Let the watch of the name settle: it must not report a change.
        hypertk_core::sleep(Duration::from_millis(100)).await;
        assert!(
            !events.borrow().contains(&LogindEvent::Connection(true))
                && !events.borrow().contains(&LogindEvent::Connection(false)),
            "{:?}",
            events.borrow()
        );

        fake.release_name(LOGIN1_NAME).unwrap();
        until(|| !logind.is_connected()).await;
        // The last known session stays readable.
        assert_eq!(logind.session().id, "c7");

        *state.locked.lock().unwrap() = true;
        state.can.lock().unwrap().insert("CanSuspend", "no");
        fake.request_name(LOGIN1_NAME).unwrap();
        until(|| logind.is_connected()).await;
        let connection: Vec<LogindEvent> = events
            .borrow()
            .iter()
            .filter(|event| matches!(event, LogindEvent::Connection(_)))
            .cloned()
            .collect();
        assert_eq!(
            connection,
            [
                LogindEvent::Connection(false),
                LogindEvent::Connection(true)
            ]
        );
        // Both the session and the answers were reloaded before the event.
        assert!(logind.session().locked_hint);
        assert_eq!(logind.can(PowerAction::Suspend), CanAnswer::No);
    });
}

#[test]
fn inhibit_words_round_trip() {
    // The inhibitor may be handed to another thread (it is a descriptor).
    fn assert_send<T: Send>() {}
    assert_send::<hypertk_svc_system::Inhibitor>();
    let all = InhibitWhat::SHUTDOWN
        | InhibitWhat::SLEEP
        | InhibitWhat::IDLE
        | InhibitWhat::HANDLE_POWER_KEY
        | InhibitWhat::HANDLE_SUSPEND_KEY
        | InhibitWhat::HANDLE_HIBERNATE_KEY
        | InhibitWhat::HANDLE_LID_SWITCH;
    assert_eq!(
        all.to_logind(),
        "shutdown:sleep:idle:handle-power-key:handle-suspend-key:handle-hibernate-key:handle-lid-switch"
    );
    assert_eq!(InhibitWhat::parse(&all.to_logind()), all);
    assert_eq!(InhibitWhat::default().to_logind(), "");
    assert_eq!(
        InhibitWhat::parse("idle:bogus:sleep"),
        InhibitWhat::SLEEP | InhibitWhat::IDLE
    );
    assert!(all.contains(InhibitWhat::IDLE | InhibitWhat::SLEEP));
    assert!(!InhibitWhat::SLEEP.contains(InhibitWhat::IDLE));
    assert_eq!(InhibitMode::Block.as_str(), "block");
    assert_eq!(InhibitMode::Delay.as_str(), "delay");
}

/// Sends a unicast signal (destination: the code under test) from another
/// peer, then waits until the bus passed it on (the bus handles one
/// connection's messages in order).
fn forge<B>(
    forger: &zbus::blocking::Connection,
    destination: &str,
    path: &str,
    interface: &str,
    member: &str,
    body: &B,
) where
    B: serde::Serialize + zvariant::DynamicType,
{
    forger
        .emit_signal(Some(destination), path, interface, member, body)
        .unwrap();
    forger
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus.Peer"),
            "Ping",
            &(),
        )
        .unwrap();
}

#[test]
fn signals_forged_by_another_peer_are_ignored() {
    // The system bus's default policy lets any peer send signals, and a
    // signal with a destination is delivered whatever the destination's
    // match rules say (D-Bus Specification, "Message Bus Routing"). Only
    // the signals of logind's unique name may lock, unlock or announce
    // sleep; a forged Unlock must not hide the lock screen.
    let Some(daemon) = PrivateBus::start("plforge") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let state = Arc::new(State::default());
    let fake = fake_logind(&daemon, &state);
    let forger = daemon.blocking_connection().unwrap();
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let me = bus.unique_name().unwrap();
        let logind = Logind::connect(&bus, None).await.unwrap();
        let (events, callback) = record::<LogindEvent>();
        let _subscription = logind.subscribe(callback);

        forge(&forger, &me, SESSION_PATH, SESSION, "Unlock", &());
        forge(
            &forger,
            &me,
            LOGIN1_PATH,
            MANAGER,
            "PrepareForSleep",
            &(true,),
        );
        let mut changed: std::collections::HashMap<&str, zvariant::Value<'_>> =
            std::collections::HashMap::new();
        changed.insert("LockedHint", true.into());
        forge(
            &forger,
            &me,
            SESSION_PATH,
            "org.freedesktop.DBus.Properties",
            "PropertiesChanged",
            &(SESSION, changed, Vec::<&str>::new()),
        );
        // logind's own signal, after the forgeries.
        emit(&fake, SESSION_PATH, SESSION, "Lock");
        until(|| !events.borrow().is_empty()).await;
        hypertk_core::sleep(Duration::from_millis(50)).await;
        assert_eq!(*events.borrow(), [LogindEvent::Lock]);
        assert!(!logind.session().locked_hint);
    });
}
