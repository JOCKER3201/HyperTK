//! HyperTK, no upstream counterpart: the service against the nested HyperWM
//! of the rig (`cargo xtask rig run -- cargo test -p hypertk-svc-hyperwm --
//! --ignored`). The expected values are the compositor's own replies; when
//! `hyperctl` is in the rig's `PATH`, its JSON must be the same.

mod common;

use std::process::Command;
use std::sync::Mutex;
use std::time::Duration;

use common::{dispatch_for, dispatch_until, watchdog};
use futures_lite::future::block_on;
use hypertk_core::{EventLoop, Timer};
use hypertk_svc_hyperwm::{
    Change, ConnectionState, Event, Hyperwm, Ipc, IpcError, Monitor, OptionData, SocketPaths,
    Workspace,
};

/// The rig has one compositor: tests that change it take turns.
static RIG: Mutex<()> = Mutex::new(());

const IGNORE: &str =
    "needs the rig: cargo xtask rig run -- cargo test -p hypertk-svc-hyperwm -- --ignored";

struct Rig {
    _guard: std::sync::MutexGuard<'static, ()>,
    event_loop: EventLoop,
    hyperwm: Hyperwm,
    events: std::rc::Rc<std::cell::RefCell<Vec<Event>>>,
    _subscription: hypertk_svc_hyperwm::Subscription,
    _watchdog: Timer,
}

impl Rig {
    fn connect() -> Rig {
        let guard = RIG.lock().unwrap_or_else(|poisoned| poisoned.into_inner());
        assert!(
            SocketPaths::from_env().is_some(),
            "not in the rig: HYPERWM_INSTANCE_SIGNATURE is unset"
        );
        let event_loop = EventLoop::new().unwrap();
        let watchdog = watchdog(&event_loop);
        let hyperwm = Hyperwm::connect(&event_loop).unwrap();
        let events = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
        let sink = events.clone();
        let subscription =
            hyperwm.subscribe_events(move |event| sink.borrow_mut().push(event.clone()));
        dispatch_until(&event_loop, || {
            hyperwm.state() == ConnectionState::Connected
        });
        Rig {
            _guard: guard,
            event_loop,
            hyperwm,
            events,
            _subscription: subscription,
            _watchdog: watchdog,
        }
    }

    fn wait_for(&self, what: impl Fn() -> bool) {
        dispatch_until(&self.event_loop, what);
    }

    fn saw(&self, what: impl Fn(&Event) -> bool) -> bool {
        self.events.borrow().iter().any(what)
    }
}

/// Runs the rig's `hyperctl` (found in `PATH`); `None` without one.
fn hyperctl(args: &[&str]) -> Option<String> {
    let path = std::env::var_os("PATH")?;
    let program = std::env::split_paths(&path)
        .map(|dir| dir.join("hyperctl"))
        .find(|candidate| candidate.is_file())?;
    let mut command = Command::new(program);
    command.env_clear().args(args);
    for key in ["PATH", "XDG_RUNTIME_DIR", "HYPERWM_INSTANCE_SIGNATURE"] {
        if let Some(value) = std::env::var_os(key) {
            command.env(key, value);
        }
    }
    hypertk_core::reset_mask_in_child(&mut command);
    let output = command.output().ok()?;
    output
        .status
        .success()
        .then(|| String::from_utf8_lossy(&output.stdout).into_owned())
}

fn json(text: &str) -> serde_json::Value {
    serde_json::from_str(text).unwrap_or_else(|error| panic!("{error}: {text:?}"))
}

#[test]
#[ignore = "needs the rig: cargo xtask rig run -- cargo test -p hypertk-svc-hyperwm -- --ignored"]
fn the_rigs_monitors_and_workspaces_are_read() {
    let _ = IGNORE;
    let rig = Rig::connect();
    let monitors = rig.hyperwm.monitors();
    assert!(!monitors.is_empty(), "the rig has outputs");
    assert!(rig.hyperwm.focused_monitor().is_some());
    let focused = rig
        .hyperwm
        .monitor(&rig.hyperwm.focused_monitor().unwrap())
        .unwrap();
    assert!(focused.focused);
    assert!(focused.width > 0 && focused.height > 0 && focused.scale > 0.0);
    assert!(!focused.available_modes.is_empty());
    assert!(!rig.hyperwm.workspaces().is_empty());
    let active = rig.hyperwm.active_workspace().expect("an active workspace");
    assert_eq!(active.address, focused.active_workspace.address);
    assert_eq!(active.monitor, focused.name);

    let version = block_on(rig.hyperwm.ipc().version()).unwrap();
    let text = version["version"].as_str().expect("a version string");
    assert!(text.starts_with("0."), "{text}");
    assert!(version["flags"].is_array());
}

#[test]
#[ignore = "needs the rig: cargo xtask rig run -- cargo test -p hypertk-svc-hyperwm -- --ignored"]
fn every_model_request_parses_the_rigs_replies() {
    let rig = Rig::connect();
    let ipc = rig.hyperwm.ipc();
    let all = block_on(ipc.monitors(true)).unwrap();
    assert!(all.len() >= rig.hyperwm.monitors().len());
    let workspaces = block_on(ipc.workspaces()).unwrap();
    assert!(!workspaces.is_empty());
    block_on(ipc.active_workspace()).unwrap();
    block_on(ipc.clients()).unwrap();
    block_on(ipc.active_window()).unwrap();
    block_on(ipc.layers()).unwrap();
    block_on(ipc.devices()).unwrap();
    block_on(ipc.workspace_rules()).unwrap();
    assert!(!block_on(ipc.locked()).unwrap());
    let submap = block_on(ipc.submap()).unwrap();
    assert_eq!(submap, "default");

    let gaps = block_on(ipc.get_option("general:gaps_out")).unwrap();
    assert_eq!(gaps.option, "general:gaps_out");
    assert!(
        matches!(
            gaps.value,
            OptionData::Int(_) | OptionData::Custom(_) | OptionData::Css(_)
        ),
        "{gaps:?}"
    );
    match block_on(ipc.get_option("no:such_option")) {
        Err(IpcError::Command(reply)) => assert_eq!(reply, "no such option"),
        other => panic!("{other:?}"),
    }
    match block_on(ipc.dispatch("no_such_dispatcher")) {
        Err(IpcError::Command(reply)) => assert_eq!(
            reply,
            "Invalid dispatcher, requested \"no_such_dispatcher\" does not exist"
        ),
        other => panic!("{other:?}"),
    }
}

#[test]
#[ignore = "needs the rig: cargo xtask rig run -- cargo test -p hypertk-svc-hyperwm -- --ignored"]
fn hyperctl_gives_the_same_json() {
    let rig = Rig::connect();
    let ipc = rig.hyperwm.ipc();
    let mut compared = 0;
    for (command, args) in [
        ("j/monitors", ["-j", "monitors"]),
        ("j/workspaces", ["-j", "workspaces"]),
        ("j/layers", ["-j", "layers"]),
        ("j/devices", ["-j", "devices"]),
        ("j/version", ["-j", "version"]),
    ] {
        let Some(from_hyperctl) = hyperctl(&args) else {
            eprintln!("skipped: no hyperctl in PATH");
            return;
        };
        let reply = block_on(ipc.request(command)).unwrap();
        // `devices` holds a bare `none` that no JSON parser takes.
        if command == "j/devices" {
            let ours = block_on(ipc.devices()).unwrap();
            let theirs = hypertk_svc_hyperwm::Devices::parse_reply(&from_hyperctl).unwrap();
            assert_eq!(ours, theirs);
        } else {
            assert_eq!(json(&reply), json(&from_hyperctl), "{command}");
        }
        compared += 1;
    }
    assert_eq!(compared, 5);
    let ours: Vec<Monitor> = block_on(ipc.request_json("monitors")).unwrap();
    let theirs: Vec<Monitor> =
        serde_json::from_str(&hyperctl(&["-j", "monitors"]).unwrap()).unwrap();
    assert_eq!(ours, theirs);
    assert_eq!(rig.hyperwm.monitors(), ours);
}

#[test]
#[ignore = "needs the rig: cargo xtask rig run -- cargo test -p hypertk-svc-hyperwm -- --ignored"]
fn a_batch_gives_the_replies_of_the_single_requests() {
    let rig = Rig::connect();
    let ipc = Ipc::new(rig.hyperwm.ipc().paths().clone());
    let replies = block_on(ipc.batch(&["j/monitors", "j/workspaces", "j/version"])).unwrap();
    assert_eq!(replies.len(), 3);
    assert_eq!(
        json(&replies[0]),
        json(&block_on(ipc.request("j/monitors")).unwrap())
    );
    assert_eq!(
        json(&replies[1]),
        json(&block_on(ipc.request("j/workspaces")).unwrap())
    );
    assert_eq!(
        json(&replies[2]),
        json(&block_on(ipc.request("j/version")).unwrap())
    );
}

#[test]
#[ignore = "needs the rig: cargo xtask rig run -- cargo test -p hypertk-svc-hyperwm -- --ignored"]
fn a_workspace_switch_is_seen_as_an_event_and_in_the_models() {
    let rig = Rig::connect();
    let changes = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = changes.clone();
    let _changes = rig
        .hyperwm
        .subscribe(move |change| sink.borrow_mut().push(change.clone()));
    let origin = rig.hyperwm.focused_monitor().unwrap();
    let current = rig.hyperwm.active_workspace().unwrap().address;
    // A workspace that no monitor shows yet: switching to it is a
    // `workspacev2` (one that another monitor shows moves the focus).
    let shown: Vec<String> = rig
        .hyperwm
        .monitors()
        .iter()
        .map(|monitor| monitor.active_workspace.address.clone())
        .collect();
    let target = (1..=9)
        .map(|number| number.to_string())
        .find(|number| !shown.contains(number))
        .unwrap();
    rig.events.borrow_mut().clear();
    changes.borrow_mut().clear();
    block_on(rig.hyperwm.dispatch(&format!("workspace {target}"))).unwrap();
    rig.wait_for(|| {
        rig.saw(|event| matches!(event, Event::WorkspaceV2 { address, .. } if *address == target))
    });
    assert!(rig.saw(|event| matches!(event, Event::Workspace { address } if *address == target)));
    // The event updates the monitor's active workspace; the re-fetch brings
    // the workspace itself.
    rig.wait_for(|| {
        rig.hyperwm
            .active_workspace()
            .is_some_and(|workspace| workspace.address == target)
    });
    rig.wait_for(|| rig.hyperwm.workspace(&target).is_some());
    let from_compositor: Workspace =
        block_on(rig.hyperwm.ipc().request_json("activeworkspace")).unwrap();
    assert_eq!(from_compositor.address, target);
    rig.wait_for(|| rig.hyperwm.active_workspace().as_ref() == Some(&from_compositor));
    assert!(changes.borrow().contains(&Change::Monitors));
    assert!(changes.borrow().contains(&Change::Workspaces));
    assert_eq!(
        rig.hyperwm.focused_monitor().as_deref(),
        Some(origin.as_str())
    );

    // A workspace that another monitor shows: the focus moves there.
    let other = rig
        .hyperwm
        .monitors()
        .into_iter()
        .find(|monitor| monitor.name != origin);
    if let Some(other) = other {
        let there = other.active_workspace.address.clone();
        rig.events.borrow_mut().clear();
        block_on(rig.hyperwm.dispatch(&format!("workspace {there}"))).unwrap();
        rig.wait_for(|| {
            rig.saw(|event| matches!(event, Event::FocusedMonV2 { monitor, .. } if *monitor == other.name))
        });
        rig.wait_for(|| rig.hyperwm.focused_monitor().as_deref() == Some(other.name.as_str()));
        rig.wait_for(|| {
            rig.hyperwm
                .active_workspace()
                .is_some_and(|workspace| workspace.address == there)
        });
        assert!(changes.borrow().contains(&Change::FocusedMonitor));
        // The compositor agrees about who is focused.
        let monitors = block_on(rig.hyperwm.ipc().monitors(false)).unwrap();
        let focused: Vec<_> = monitors.iter().filter(|m| m.focused).collect();
        assert_eq!(focused.len(), 1);
        assert_eq!(focused[0].name, other.name);
    }

    // And back to where it was: the monitor first (an emptied workspace is
    // gone and would come back on the focused monitor).
    block_on(rig.hyperwm.dispatch(&format!("focusmonitor {origin}"))).unwrap();
    rig.wait_for(|| rig.hyperwm.focused_monitor().as_deref() == Some(origin.as_str()));
    block_on(rig.hyperwm.dispatch(&format!("workspace {current}"))).unwrap();
    rig.wait_for(|| {
        rig.hyperwm
            .active_workspace()
            .is_some_and(|workspace| workspace.address == current)
    });
    rig.wait_for(|| rig.hyperwm.workspace(&current).is_some());
}

#[test]
#[ignore = "needs the rig: cargo xtask rig run -- cargo test -p hypertk-svc-hyperwm -- --ignored"]
fn a_created_headless_output_is_announced_and_removed_again() {
    let rig = Rig::connect();
    let before = rig.hyperwm.monitors().len();
    rig.events.borrow_mut().clear();
    let name = "HTK-test";
    let reply = block_on(
        rig.hyperwm
            .ipc()
            .request(&format!("output create headless {name}")),
    )
    .unwrap();
    assert_eq!(reply, "ok");
    rig.wait_for(|| {
        rig.saw(|event| matches!(event, Event::MonitorAddedV2 { name: n, .. } if n == name))
    });
    assert!(rig.saw(|event| matches!(event, Event::MonitorAdded { name: n } if n == name)));
    rig.wait_for(|| rig.hyperwm.monitor(name).is_some());
    assert_eq!(rig.hyperwm.monitors().len(), before + 1);
    let added = rig.hyperwm.monitor(name).unwrap();
    assert!(added.width > 0);

    let reply = block_on(rig.hyperwm.ipc().request(&format!("output remove {name}"))).unwrap();
    assert_eq!(reply, "ok");
    rig.wait_for(|| {
        rig.saw(|event| matches!(event, Event::MonitorRemovedV2 { name: n, .. } if n == name))
    });
    rig.wait_for(|| rig.hyperwm.monitor(name).is_none());
    assert_eq!(rig.hyperwm.monitors().len(), before);
    dispatch_for(&rig.event_loop, Duration::from_millis(200));
    assert_eq!(rig.hyperwm.state(), ConnectionState::Connected);
}

#[test]
#[ignore = "needs the rig: cargo xtask rig run -- cargo test -p hypertk-svc-hyperwm -- --ignored"]
fn watched_options_are_fetched_again_after_a_reload_and_eval_runs_lua() {
    let rig = Rig::connect();
    let changes = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let sink = changes.clone();
    let _changes = rig
        .hyperwm
        .subscribe(move |change| sink.borrow_mut().push(change.clone()));
    rig.hyperwm.watch_option("general:gaps_out");
    rig.wait_for(|| rig.hyperwm.option("general:gaps_out").is_some());
    let original = rig.hyperwm.option("general:gaps_out").unwrap();
    // The expected value is the compositor's own reply.
    let direct = block_on(rig.hyperwm.ipc().get_option("general:gaps_out")).unwrap();
    assert_eq!(original, direct);
    if let Some(from_hyperctl) = hyperctl(&["-j", "getoption", "general:gaps_out"]) {
        assert_eq!(
            hypertk_svc_hyperwm::OptionValue::parse_reply(&from_hyperctl).unwrap(),
            original
        );
    }

    // HyperWM keeps its settings in hyperwm.lua and reloads by itself after
    // a write; the client only follows `configreloaded`. A `reload` request
    // produces the same event without writing anything: the service fetches
    // the watched options again and then reports `ConfigReloaded`.
    rig.events.borrow_mut().clear();
    changes.borrow_mut().clear();
    let reply = block_on(rig.hyperwm.ipc().request("reload")).unwrap();
    assert_eq!(reply, "ok");
    rig.wait_for(|| rig.saw(|event| *event == Event::ConfigReloaded));
    rig.wait_for(|| changes.borrow().contains(&Change::ConfigReloaded));
    assert_eq!(rig.hyperwm.option("general:gaps_out"), Some(direct));

    // `eval` runs Lua in HyperWM's engine (its docs/SCRIPTING.md section 5):
    // an expression is evaluated as `return <code>` and its value is the reply.
    let reply = block_on(rig.hyperwm.ipc().request("eval 1 + 2")).unwrap();
    assert_eq!(reply, "3");
}
