//! HyperTK, no upstream counterpart: the service against a fake HyperWM
//! (`common/mod.rs`) that speaks the formats of HyperWM's sockets.

mod common;

use std::cell::RefCell;
use std::rc::Rc;
use std::time::{Duration, Instant};

use common::{FakeHyperwm, dispatch_for, dispatch_until, fixture, watchdog};
use hypertk_core::{EventLoop, Timer};
use hypertk_svc_hyperwm::{
    Address, Change, ConnectionState, Event, Hyperwm, IpcError, OptionData, Subscription,
    WorkspaceKind,
};

const GAPS: &str = "general:gaps_out";
const KITTY: Address = Address(0x55d0c0ffee00);
const SCRATCH: Address = Address(0x55d0c0ffe000);

/// The one batch of the first fetch, in the order of the contract.
const FIRST_BATCH: &str = "j/monitors;j/workspaces;j/clients;j/activewindow;j/layers;j/devices;j/workspacerules;j/getoption general:gaps_out;j/locked;j/submap";

#[derive(Clone, Debug, PartialEq)]
enum Logged {
    Event(Event),
    Change(Change),
}

struct Harness {
    fake: FakeHyperwm,
    event_loop: EventLoop,
    hyperwm: Hyperwm,
    log: Rc<RefCell<Vec<Logged>>>,
    _subscriptions: Vec<Subscription>,
    _watchdog: Timer,
}

impl Harness {
    /// The service on a started fake, subscribed to everything, watching
    /// `general:gaps_out`; not yet connected.
    fn new(tag: &str) -> Harness {
        Harness::on(FakeHyperwm::started(tag))
    }

    fn on(fake: FakeHyperwm) -> Harness {
        let event_loop = EventLoop::new().unwrap();
        let watchdog = watchdog(&event_loop);
        let hyperwm = Hyperwm::connect_to(&event_loop, fake.paths.clone()).unwrap();
        hyperwm.watch_option(GAPS);
        let log = Rc::new(RefCell::new(Vec::new()));
        let sink = log.clone();
        let changes = hyperwm.subscribe(move |change| {
            sink.borrow_mut().push(Logged::Change(change.clone()));
        });
        let sink = log.clone();
        let events = hyperwm.subscribe_events(move |event| {
            sink.borrow_mut().push(Logged::Event(event.clone()));
        });
        Harness {
            fake,
            event_loop,
            hyperwm,
            log,
            _subscriptions: vec![changes, events],
            _watchdog: watchdog,
        }
    }

    /// New, and iterated until the first fetch landed.
    fn connected(tag: &str) -> Harness {
        let harness = Harness::new(tag);
        harness.wait_connected();
        harness
    }

    fn wait_connected(&self) {
        dispatch_until(&self.event_loop, || {
            self.hyperwm.state() == ConnectionState::Connected
        });
        // The fake accepts on its own thread: posts need the peer.
        dispatch_until(&self.event_loop, || self.fake.event_peers() >= 1);
    }

    fn wait_for(&self, what: impl Fn() -> bool) {
        dispatch_until(&self.event_loop, what);
    }

    fn wait_batches(&self, count: usize) {
        self.wait_for(|| self.fake.batches().len() >= count);
    }

    fn settle(&self) {
        dispatch_for(&self.event_loop, Duration::from_millis(150));
    }

    fn changes(&self) -> Vec<Change> {
        self.log
            .borrow()
            .iter()
            .filter_map(|entry| match entry {
                Logged::Change(change) => Some(change.clone()),
                Logged::Event(_) => None,
            })
            .collect()
    }

    fn events(&self) -> Vec<Event> {
        self.log
            .borrow()
            .iter()
            .filter_map(|entry| match entry {
                Logged::Event(event) => Some(event.clone()),
                Logged::Change(_) => None,
            })
            .collect()
    }

    fn clear_log(&self) {
        self.log.borrow_mut().clear();
    }

    fn event_count(&self) -> usize {
        self.events().len()
    }
}

#[test]
fn the_first_fetch_is_one_batch_of_every_model() {
    let h = Harness::connected("first");
    assert_eq!(h.fake.requests().len(), 1);
    assert_eq!(h.fake.batches(), [FIRST_BATCH]);

    assert_eq!(h.hyperwm.monitors().len(), 2);
    assert_eq!(h.hyperwm.focused_monitor().as_deref(), Some("DP-1"));
    assert_eq!(h.hyperwm.monitor("HDMI-A-1").unwrap().id, 1);
    assert!(h.hyperwm.monitor("nope").is_none());
    assert_eq!(h.hyperwm.workspaces().len(), 4);
    assert_eq!(
        h.hyperwm.workspace("special:magic").unwrap().kind,
        WorkspaceKind::Special
    );
    assert_eq!(h.hyperwm.active_workspace().unwrap().address, "1");
    assert_eq!(h.hyperwm.clients().len(), 2);
    assert_eq!(h.hyperwm.client(KITTY).unwrap().class, "kitty");
    assert!(h.hyperwm.client(Address(1)).is_none());
    assert_eq!(h.hyperwm.active_window(), Some(KITTY));
    assert_eq!(h.hyperwm.layers().len(), 4);
    assert_eq!(h.hyperwm.devices().keyboards.len(), 2);
    assert_eq!(h.hyperwm.workspace_rules().len(), 2);
    assert!(!h.hyperwm.locked());
    assert_eq!(h.hyperwm.submap(), "");
    let gaps = h.hyperwm.option(GAPS).unwrap();
    assert_eq!(gaps.value, OptionData::Int(20));
    assert_eq!(h.hyperwm.watched_options().len(), 1);

    assert_eq!(
        h.changes(),
        vec![
            Change::Connection(ConnectionState::Connected),
            Change::Monitors,
            Change::FocusedMonitor,
            Change::Workspaces,
            Change::Clients,
            Change::ActiveWindow,
            Change::Layers,
            Change::Devices,
            Change::WorkspaceRules,
            Change::Option(GAPS.to_owned()),
        ]
    );
    // Nothing else is asked for while nothing happens.
    h.settle();
    assert_eq!(h.fake.requests().len(), 1);
}

#[test]
fn events_before_the_first_fetch_are_applied_after_it() {
    let fake = FakeHyperwm::started("early");
    fake.set_request_delay(Duration::from_millis(400));
    let h = Harness::on(fake);
    h.wait_for(|| h.fake.event_peers() == 1);
    h.fake.post("activewindowv2>>55d0c0ffe000");
    h.fake.post("submap>>resize");
    h.wait_for(|| h.event_count() == 2);
    // The raw events are delivered at once, the models still wait.
    assert_ne!(h.hyperwm.state(), ConnectionState::Connected);
    assert_eq!(h.hyperwm.active_window(), None);
    h.wait_connected();
    assert_eq!(h.hyperwm.active_window(), Some(SCRATCH));
    assert_eq!(h.hyperwm.submap(), "resize");
    let log = h.log.borrow();
    let position = |wanted: &Logged| log.iter().position(|entry| entry == wanted).unwrap();
    let connected = position(&Logged::Change(Change::Connection(
        ConnectionState::Connected,
    )));
    assert!(
        position(&Logged::Event(Event::Submap {
            name: "resize".to_owned()
        })) < connected
    );
    let last_active = log
        .iter()
        .rposition(|entry| *entry == Logged::Change(Change::ActiveWindow))
        .unwrap();
    assert!(last_active > connected);
    assert_eq!(h.fake.batches().len(), 1);
}

#[test]
fn the_active_window_comes_from_activewindowv2_without_a_request() {
    let h = Harness::connected("actwin");
    h.clear_log();
    h.fake.post("activewindow>>org.example.scratch,scratch");
    h.fake.post("activewindowv2>>55d0c0ffe000");
    h.wait_for(|| h.hyperwm.active_window() == Some(SCRATCH));
    // The raw event comes before the change it causes.
    assert_eq!(
        h.log
            .borrow()
            .iter()
            .rev()
            .take(2)
            .cloned()
            .collect::<Vec<_>>(),
        vec![
            Logged::Change(Change::ActiveWindow),
            Logged::Event(Event::ActiveWindowV2 {
                address: Some(SCRATCH)
            }),
        ]
    );
    h.fake.post("activewindow>>,");
    h.fake.post("activewindowv2>>");
    h.wait_for(|| h.hyperwm.active_window().is_none());
    assert_eq!(
        h.changes(),
        vec![Change::ActiveWindow, Change::ActiveWindow]
    );
    h.settle();
    assert_eq!(h.fake.batches().len(), 1, "no model is stale after these");
}

#[test]
fn an_event_that_overtakes_a_full_refetch_is_not_lost() {
    let h = Harness::connected("overtake");
    h.fake.set_request_delay(Duration::from_millis(300));
    h.hyperwm.refresh();
    h.wait_batches(2);
    // The request in flight was answered with the old focus; the compositor
    // moves the focus afterwards.
    let clients: serde_json::Value = serde_json::from_str(&fixture("clients.json")).unwrap();
    h.fake.set_reply("j/activewindow", &clients[1].to_string());
    h.fake.set_reply("j/submap", "\"resize\"\n");
    h.fake.post("activewindowv2>>55d0c0ffe000");
    h.fake.post("submap>>resize");
    h.wait_batches(3);
    h.fake.set_request_delay(Duration::ZERO);
    h.wait_for(|| h.fake.batches().len() >= 3 && h.hyperwm.active_window() == Some(SCRATCH));
    h.settle();
    assert_eq!(h.hyperwm.active_window(), Some(SCRATCH));
    assert_eq!(h.hyperwm.submap(), "resize");
    assert_eq!(h.fake.batches()[2], "j/activewindow;j/submap");
}

#[test]
fn an_event_burst_makes_one_refetch() {
    let h = Harness::connected("burst");
    let mut burst = String::new();
    for index in 0..20 {
        burst.push_str(&format!("windowtitlev2>>55d0c0ffee00,Title {index}\n"));
        burst.push_str("windowtitle>>55d0c0ffee00\n");
    }
    burst.push_str("openwindow>>55d0c0ffee99,1,kitty,x\n");
    h.fake.post_raw(burst.as_bytes());
    h.wait_batches(2);
    h.settle();
    assert_eq!(h.fake.batches().len(), 2);
    assert_eq!(h.fake.batches()[1], "j/workspaces;j/clients");
    assert_eq!(h.event_count(), 41);
}

#[test]
fn dirt_during_a_fetch_causes_one_more_fetch_after_it() {
    let h = Harness::connected("dirt");
    h.fake.set_request_delay(Duration::from_millis(300));
    h.fake.post("openlayer>>panel");
    h.wait_batches(2);
    // While that batch is in flight, more events arrive.
    h.fake.post("closewindow>>55d0c0ffee00");
    h.fake.post("activelayout>>acme-keyboard,Polish");
    h.wait_for(|| h.event_count() == 3);
    h.wait_batches(3);
    h.settle();
    h.fake.set_request_delay(Duration::ZERO);
    h.settle();
    let batches = h.fake.batches();
    assert_eq!(batches.len(), 3, "{batches:?}");
    assert_eq!(batches[1], "j/layers");
    assert_eq!(batches[2], "j/workspaces;j/clients;j/devices");
}

#[test]
fn title_changes_apply_before_the_refetch_lands() {
    let h = Harness::connected("title");
    h.fake.set_request_delay(Duration::from_millis(400));
    h.clear_log();
    h.fake.post("windowtitlev2>>55d0c0ffee00,New, title");
    h.wait_for(|| h.changes().contains(&Change::Clients));
    assert_eq!(h.hyperwm.client(KITTY).unwrap().title, "New, title");
    // The compositor's answer is the truth.
    h.wait_batches(2);
    dispatch_until(&h.event_loop, || {
        h.hyperwm.client(KITTY).unwrap().title == "Terminal, \"main\""
    });
}

#[test]
fn events_update_the_models_directly() {
    let h = Harness::connected("direct");
    h.fake.set_request_delay(Duration::from_millis(600));
    h.clear_log();
    for line in [
        "activewindowv2>>55d0c0ffe000",
        "changefloatingmode>>55d0c0ffee00,1",
        "pin>>55d0c0ffee00,1",
        "movewindowv2>>55d0c0ffee00,2,2",
        "focusedmonv2>>HDMI-A-1,2",
        "workspacev2>>1,1",
        "activespecialv2>>special:magic,special:magic,DP-1",
        "submap>>resize",
    ] {
        h.fake.post(line);
    }
    h.wait_for(|| h.event_count() == 8);
    let kitty = h.hyperwm.client(KITTY).unwrap();
    assert!(kitty.floating && kitty.pinned);
    assert_eq!(kitty.workspace.address, "2");
    assert_eq!(kitty.workspace.id, Some(2));
    assert_eq!(h.hyperwm.active_window(), Some(SCRATCH));
    assert_eq!(h.hyperwm.focused_monitor().as_deref(), Some("HDMI-A-1"));
    assert!(h.hyperwm.monitor("HDMI-A-1").unwrap().focused);
    assert!(!h.hyperwm.monitor("DP-1").unwrap().focused);
    // `workspacev2` is about the focused monitor.
    assert_eq!(
        h.hyperwm
            .monitor("HDMI-A-1")
            .unwrap()
            .active_workspace
            .address,
        "1"
    );
    assert_eq!(h.hyperwm.active_workspace().unwrap().address, "1");
    let special = h.hyperwm.monitor("DP-1").unwrap().special_workspace;
    assert_eq!(special.address, "special:magic");
    assert_eq!(special.kind, WorkspaceKind::Special);
    assert_eq!(h.hyperwm.submap(), "resize");
    let changes = h.changes();
    for wanted in [
        Change::ActiveWindow,
        Change::Clients,
        Change::Monitors,
        Change::FocusedMonitor,
        Change::Submap,
    ] {
        assert!(changes.contains(&wanted), "{wanted:?} in {changes:?}");
    }
    // A special workspace closing clears the monitor's field.
    h.fake.post("activespecialv2>>,,DP-1");
    h.wait_for(|| {
        h.hyperwm
            .monitor("DP-1")
            .unwrap()
            .special_workspace
            .address
            .is_empty()
    });
    assert_eq!(
        h.hyperwm.monitor("DP-1").unwrap().special_workspace.kind,
        WorkspaceKind::Unknown
    );
    h.fake.post("submap>>");
    h.wait_for(|| h.hyperwm.submap().is_empty());
}

#[test]
fn removals_are_applied_directly() {
    let h = Harness::connected("remove");
    h.fake.set_request_delay(Duration::from_millis(600));
    h.clear_log();
    h.fake.post("activewindowv2>>55d0c0ffe000");
    h.fake.post("closewindow>>55d0c0ffe000");
    h.fake.post("destroyworkspacev2>>name:work,work");
    h.fake.post("monitorremovedv2>>0,DP-1,Dell");
    h.wait_for(|| h.event_count() == 4);
    assert_eq!(h.hyperwm.clients().len(), 1);
    assert_eq!(h.hyperwm.active_window(), None);
    assert!(h.hyperwm.workspace("name:work").is_none());
    assert_eq!(h.hyperwm.monitors().len(), 1);
    // The focused monitor went away: nobody is focused until told.
    assert_eq!(h.hyperwm.focused_monitor(), None);
    assert!(h.hyperwm.active_workspace().is_none());
    assert_eq!(
        h.changes(),
        vec![
            Change::ActiveWindow,
            Change::Clients,
            Change::ActiveWindow,
            Change::Workspaces,
            Change::Monitors,
            Change::FocusedMonitor,
        ]
    );
}

#[test]
fn a_workspace_created_by_an_event_is_the_active_one_before_the_refetch() {
    let h = Harness::connected("newws");
    h.fake.set_request_delay(Duration::from_millis(500));
    h.fake.post("createworkspacev2>>5,5");
    h.fake.post("workspacev2>>5,5");
    h.wait_for(|| h.event_count() == 2);
    let active = h.hyperwm.active_workspace().unwrap();
    assert_eq!(active.address, "5");
    assert_eq!(active.id, Some(5));
    assert_eq!(active.kind, WorkspaceKind::Normal);
    assert_eq!(active.monitor, "DP-1");
}

#[test]
fn a_reloaded_configuration_refetches_what_depends_on_it() {
    let h = Harness::connected("reload");
    h.fake.set_reply(
        &format!("j/getoption {GAPS}"),
        r#"{"option": "general:gaps_out", "int": 8, "set": true }"#,
    );
    h.clear_log();
    h.fake.post("configreloaded>>");
    h.wait_for(|| h.changes().contains(&Change::ConfigReloaded));
    assert_eq!(
        h.fake.batches()[1],
        "j/monitors;j/workspaces;j/clients;j/layers;j/devices;j/workspacerules;j/getoption general:gaps_out"
    );
    assert_eq!(h.hyperwm.option(GAPS).unwrap().value, OptionData::Int(8));
    assert_eq!(
        h.changes(),
        vec![Change::Option(GAPS.to_owned()), Change::ConfigReloaded]
    );
    assert_eq!(h.events(), vec![Event::ConfigReloaded]);
}

#[test]
fn a_keyboard_layout_change_is_reported_and_the_devices_refetched() {
    let h = Harness::connected("layout");
    h.fake.set_reply(
        "j/devices",
        &fixture("devices.json").replace("\"English (US)\"", "\"Polish\""),
    );
    h.clear_log();
    h.fake.post("activelayout>>acme-keyboard,Polish");
    h.wait_for(|| h.changes().contains(&Change::Devices));
    assert_eq!(
        h.changes(),
        vec![
            Change::ActiveLayout {
                keyboard: "acme-keyboard".to_owned(),
                layout: "Polish".to_owned(),
            },
            Change::Devices,
        ]
    );
    assert_eq!(h.hyperwm.devices().keyboards[0].active_keymap, "Polish");
    assert_eq!(h.fake.batches()[1], "j/devices");
}

#[test]
fn monitor_events_refetch_monitors_workspaces_layers_and_rules() {
    let h = Harness::connected("monitor");
    let monitors: serde_json::Value = serde_json::from_str(&fixture("monitors.json")).unwrap();
    let remaining = serde_json::Value::Array(vec![monitors[0].clone()]);
    h.fake.set_reply("j/monitors", &remaining.to_string());
    h.clear_log();
    h.fake.post("monitorremovedv2>>1,HDMI-A-1,desc");
    h.fake.post("monitorremoved>>HDMI-A-1");
    h.wait_batches(2);
    h.settle();
    assert_eq!(h.fake.batches().len(), 2);
    assert_eq!(
        h.fake.batches()[1],
        "j/monitors;j/workspaces;j/layers;j/workspacerules"
    );
    assert_eq!(h.hyperwm.monitors().len(), 1);
    // Removed directly once; the fetch finds nothing more to change.
    assert_eq!(h.changes(), vec![Change::Monitors]);
    assert_eq!(h.hyperwm.focused_monitor().as_deref(), Some("DP-1"));
}

#[test]
fn layer_events_refetch_the_layers() {
    let h = Harness::connected("layers");
    h.fake.set_reply("j/layers", "{\n\n}\n");
    h.clear_log();
    h.fake.post("closelayer>>panel");
    h.wait_for(|| h.changes().contains(&Change::Layers));
    assert!(h.hyperwm.layers().is_empty());
    assert_eq!(h.fake.batches()[1], "j/layers");
}

#[test]
fn locked_is_fetched_on_demand() {
    let h = Harness::connected("locked");
    h.fake.set_reply("j/locked", &fixture("locked_true.json"));
    h.clear_log();
    h.hyperwm.refresh_locked();
    h.wait_for(|| h.hyperwm.locked());
    assert_eq!(h.fake.batches()[1], "j/locked");
    assert_eq!(h.changes(), vec![Change::Locked]);
}

#[test]
fn refresh_refetches_everything_in_one_batch() {
    let h = Harness::connected("refresh");
    h.hyperwm.refresh();
    h.wait_batches(2);
    h.settle();
    assert_eq!(h.fake.batches().len(), 2);
    assert_eq!(h.fake.batches()[1], FIRST_BATCH);
    // Nothing differed: nothing was reported beyond the first fetch.
    assert_eq!(h.changes().len(), 10);
}

#[test]
fn watched_options_are_fetched_and_reported() {
    let h = Harness::connected("options");
    h.clear_log();
    h.hyperwm.watch_option("decoration:dim_strength");
    h.wait_for(|| h.hyperwm.option("decoration:dim_strength").is_some());
    assert_eq!(
        h.fake.batches()[1],
        "j/getoption decoration:dim_strength;j/getoption general:gaps_out"
    );
    assert_eq!(
        h.changes(),
        vec![Change::Option("decoration:dim_strength".to_owned())]
    );
    assert_eq!(
        h.hyperwm.option("decoration:dim_strength").unwrap().value,
        OptionData::Float(0.5)
    );

    // An option the compositor does not know has no value.
    h.hyperwm.watch_option("no:such");
    h.wait_batches(3);
    h.settle();
    assert!(h.hyperwm.option("no:such").is_none());
    assert_eq!(h.hyperwm.watched_options().len(), 3);

    // A string with quotes that HyperWM did not escape.
    h.hyperwm.watch_option("misc:font_family");
    h.wait_for(|| h.hyperwm.option("misc:font_family").is_some());
    assert_eq!(
        h.hyperwm.option("misc:font_family").unwrap().value,
        OptionData::Str("Sans \"Bold\" \\ x".to_owned())
    );

    h.hyperwm.unwatch_option("decoration:dim_strength");
    assert!(h.hyperwm.option("decoration:dim_strength").is_none());
    assert!(
        !h.hyperwm
            .watched_options()
            .contains("decoration:dim_strength")
    );
}

// Review regression: an option watched and unwatched before the fetch ran
// left a fetch with nothing to ask for; the empty batch was answered
// "unknown request", counted as a failure and retried for ever.
#[test]
fn an_option_unwatched_before_its_fetch_sends_no_empty_batch() {
    // No option watched from the start (the harness watches one).
    let fake = FakeHyperwm::started("unwatch");
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let hyperwm = Hyperwm::connect_to(&event_loop, fake.paths.clone()).unwrap();
    dispatch_until(&event_loop, || {
        hyperwm.state() == ConnectionState::Connected
    });
    let before = fake.requests().len();
    hyperwm.watch_option("decoration:dim_strength");
    hyperwm.unwatch_option("decoration:dim_strength");
    dispatch_for(&event_loop, Duration::from_millis(1200));
    assert_eq!(fake.requests().len(), before, "{:?}", fake.requests());
    assert_eq!(hyperwm.state(), ConnectionState::Connected);
    // Later fetches still work.
    hyperwm.watch_option("decoration:dim_strength");
    dispatch_until(&event_loop, || {
        hyperwm.option("decoration:dim_strength").is_some()
    });
}

#[test]
fn the_service_reconnects_when_the_event_socket_comes_back() {
    let h = Harness::connected("reconn");
    h.clear_log();
    h.fake.set_events_enabled(false);
    h.wait_for(|| h.hyperwm.state() == ConnectionState::Disconnected);
    assert_eq!(
        h.changes(),
        vec![Change::Connection(ConnectionState::Disconnected)]
    );
    // The models are kept, stale.
    assert_eq!(h.hyperwm.monitors().len(), 2);
    assert_eq!(h.hyperwm.clients().len(), 2);

    // The timer keeps failing and backing off while the socket is gone.
    dispatch_for(&h.event_loop, Duration::from_millis(1000));
    assert_eq!(h.hyperwm.state(), ConnectionState::Disconnected);

    // The compositor "restarts" with other windows.
    let clients: serde_json::Value = serde_json::from_str(&fixture("clients.json")).unwrap();
    h.fake.set_reply(
        "j/clients",
        &serde_json::Value::Array(vec![clients[1].clone()]).to_string(),
    );
    h.clear_log();
    let enabled_at = Instant::now();
    h.fake.set_events_enabled(true);
    h.wait_connected();
    // The inotify watch makes it immediate; the timer would still wait.
    assert!(
        enabled_at.elapsed() < Duration::from_millis(600),
        "reconnected after {:?}",
        enabled_at.elapsed()
    );
    assert_eq!(h.hyperwm.clients().len(), 1);
    let changes = h.changes();
    assert_eq!(changes[0], Change::Connection(ConnectionState::Connected));
    assert!(changes.contains(&Change::Clients));
    assert_eq!(h.fake.batches().last().unwrap(), FIRST_BATCH);
    // Events flow again.
    h.fake.post("submap>>resize");
    h.wait_for(|| h.hyperwm.submap() == "resize");
}

// Review regression: when the instance directory was deleted, the kernel
// dropped its watch but the service kept the dead registration and never
// watched the directory again, so a compositor coming back under the same
// directory was only noticed by the backed-off timer.
#[test]
fn the_instance_directory_is_watched_again_after_it_was_deleted() {
    let mut h = Harness::connected("rewatch");
    let instance = h.fake.paths.instance_dir().unwrap().to_owned();
    h.fake.stop();
    h.wait_for(|| h.hyperwm.state() == ConnectionState::Disconnected);
    std::fs::remove_dir_all(&instance).unwrap();
    std::fs::create_dir(&instance).unwrap();
    // Reconnect attempts at 0.25, 0.75 and 1.75 s fail; the next one would
    // come at 3.75 s.
    dispatch_for(&h.event_loop, Duration::from_millis(2000));
    assert_eq!(h.hyperwm.state(), ConnectionState::Disconnected);
    let started = Instant::now();
    h.fake.start();
    h.wait_connected();
    assert!(
        started.elapsed() < Duration::from_millis(1000),
        "reconnected after {:?}",
        started.elapsed()
    );
}

#[test]
fn the_service_reconnects_by_timer_when_the_peer_drops() {
    let h = Harness::connected("dropped");
    h.clear_log();
    h.fake.drop_event_peers();
    h.wait_for(|| h.hyperwm.state() == ConnectionState::Disconnected);
    h.wait_connected();
    assert_eq!(
        h.changes()
            .into_iter()
            .filter(|change| matches!(change, Change::Connection(_)))
            .collect::<Vec<_>>(),
        vec![
            Change::Connection(ConnectionState::Disconnected),
            Change::Connection(ConnectionState::Connected),
        ]
    );
    assert_eq!(h.fake.batches().len(), 2);
    assert_eq!(h.fake.batches()[1], FIRST_BATCH);
    h.wait_for(|| h.fake.event_peers() == 1);
}

#[test]
fn the_service_starts_disconnected_without_a_compositor() {
    let mut fake = FakeHyperwm::new("late");
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let hyperwm = Hyperwm::connect_to(&event_loop, fake.paths.clone()).unwrap();
    assert_eq!(hyperwm.state(), ConnectionState::Disconnected);
    assert!(hyperwm.monitors().is_empty());
    assert!(hyperwm.focused_monitor().is_none());
    assert!(hyperwm.active_workspace().is_none());
    dispatch_for(&event_loop, Duration::from_millis(300));
    assert_eq!(hyperwm.state(), ConnectionState::Disconnected);
    fake.start();
    dispatch_until(&event_loop, || {
        hyperwm.state() == ConnectionState::Connected
    });
    assert_eq!(hyperwm.monitors().len(), 2);
}

#[test]
fn a_dead_request_socket_keeps_the_service_from_connecting_and_it_retries() {
    let fake = FakeHyperwm::started("norequ");
    fake.set_requests_enabled(false);
    let h = Harness::on(fake);
    dispatch_for(&h.event_loop, Duration::from_millis(900));
    assert_ne!(h.hyperwm.state(), ConnectionState::Connected);
    assert!(!h.fake.requests().is_empty(), "it tried");
    assert!(h.hyperwm.monitors().is_empty());
    h.fake.set_requests_enabled(true);
    h.wait_connected();
    assert_eq!(h.hyperwm.monitors().len(), 2);
}

#[test]
fn a_failed_refetch_while_connected_is_retried() {
    let h = Harness::connected("retry");
    h.fake.set_requests_enabled(false);
    h.fake.post("openlayer>>panel");
    h.wait_batches(2);
    h.settle();
    // The event socket is fine: the service stays connected and waits.
    assert_eq!(h.hyperwm.state(), ConnectionState::Connected);
    assert_eq!(h.hyperwm.layers().len(), 4);
    h.fake.set_reply("j/layers", "{\n\n}\n");
    h.fake.set_requests_enabled(true);
    h.clear_log();
    h.wait_for(|| h.changes().contains(&Change::Layers));
    assert!(h.hyperwm.layers().is_empty());
    assert_eq!(h.hyperwm.state(), ConnectionState::Connected);
}

#[test]
fn unknown_events_and_split_lines_are_delivered() {
    let h = Harness::connected("rawev");
    h.clear_log();
    h.fake.post_raw(b"bottomswipe>>1\nworkspacev2>>2");
    h.wait_for(|| h.event_count() == 1);
    h.settle();
    assert_eq!(h.event_count(), 1, "a partial line waits");
    h.fake
        .post_raw(b",2\nnot an event\nwindowtitlev2>>55d0c0ffee00,caf\xc3\n");
    h.wait_for(|| h.event_count() == 3);
    assert_eq!(
        h.events(),
        vec![
            Event::Unknown {
                name: "bottomswipe".to_owned(),
                data: "1".to_owned(),
            },
            Event::WorkspaceV2 {
                address: "2".to_owned(),
                name: "2".to_owned(),
            },
            Event::WindowTitleV2 {
                address: KITTY,
                title: "caf\u{fffd}".to_owned(),
            },
        ]
    );
}

#[test]
fn raw_events_come_in_wire_order() {
    let h = Harness::connected("order");
    h.clear_log();
    let lines = [
        "workspace>>2",
        "workspacev2>>2,2",
        "focusedmon>>DP-1,2",
        "focusedmonv2>>DP-1,2",
        "openwindow>>55d0c0ffee99,2,kitty,x, y",
        "closewindow>>55d0c0ffee99",
        "custom>>a>>b",
    ];
    for line in lines {
        h.fake.post(line);
    }
    h.wait_for(|| h.event_count() == lines.len());
    let names: Vec<_> = h.events().iter().map(|e| e.name().to_owned()).collect();
    assert_eq!(
        names,
        [
            "workspace",
            "workspacev2",
            "focusedmon",
            "focusedmonv2",
            "openwindow",
            "closewindow",
            "custom"
        ]
    );
}

#[test]
fn dispatch_goes_through_the_request_socket() {
    let h = Harness::connected("dispatch");
    h.event_loop
        .block_on(h.hyperwm.dispatch("workspace 2"))
        .unwrap()
        .unwrap();
    let requests = h.fake.requests();
    assert!(requests.contains(&"dispatch workspace 2".to_owned()));

    let unknown = "Invalid dispatcher, requested \"nonsense\" does not exist";
    h.fake.set_reply("dispatch nonsense", unknown);
    let error = h
        .event_loop
        .block_on(h.hyperwm.dispatch("nonsense"))
        .unwrap()
        .unwrap_err();
    match error {
        IpcError::Command(reply) => assert_eq!(reply, unknown),
        other => panic!("{other:?}"),
    }

    h.hyperwm.dispatch_detached("workspace 3");
    h.hyperwm.dispatch_detached("nonsense");
    h.wait_for(|| {
        let requests = h.fake.requests();
        requests.contains(&"dispatch workspace 3".to_owned())
            && requests
                .iter()
                .filter(|r| *r == "dispatch nonsense")
                .count()
                == 2
    });
    assert_eq!(h.hyperwm.ipc().paths(), &h.fake.paths);
}

#[test]
fn a_dropped_subscription_gets_no_more_calls() {
    let h = Harness::connected("unsub");
    let count = Rc::new(RefCell::new(0));
    let counter = count.clone();
    let subscription = h.hyperwm.subscribe(move |_| *counter.borrow_mut() += 1);
    h.fake.post("submap>>a");
    h.wait_for(|| *count.borrow() == 1);
    drop(subscription);
    h.fake.post("submap>>b");
    h.wait_for(|| h.hyperwm.submap() == "b");
    assert_eq!(*count.borrow(), 1);
}

#[test]
fn a_detached_subscription_stays() {
    let h = Harness::connected("detach");
    let count = Rc::new(RefCell::new(0));
    let counter = count.clone();
    h.hyperwm
        .subscribe(move |_| *counter.borrow_mut() += 1)
        .detach();
    h.fake.post("submap>>a");
    h.wait_for(|| *count.borrow() == 1);
    h.fake.post("submap>>b");
    h.wait_for(|| *count.borrow() == 2);
}

#[test]
fn callbacks_run_in_subscription_order() {
    let h = Harness::connected("sorder");
    let order = Rc::new(RefCell::new(Vec::new()));
    let (first, second) = (order.clone(), order.clone());
    let _a = h.hyperwm.subscribe(move |_| first.borrow_mut().push(1));
    let _b = h.hyperwm.subscribe(move |_| second.borrow_mut().push(2));
    h.fake.post("submap>>a");
    h.wait_for(|| order.borrow().len() == 2);
    assert_eq!(*order.borrow(), [1, 2]);
}

#[test]
fn a_callback_may_drop_its_own_subscription() {
    let h = Harness::connected("selfdrop");
    let slot: Rc<RefCell<Option<Subscription>>> = Rc::new(RefCell::new(None));
    let calls = Rc::new(RefCell::new(0));
    let (own, counter) = (slot.clone(), calls.clone());
    *slot.borrow_mut() = Some(h.hyperwm.subscribe(move |_| {
        *counter.borrow_mut() += 1;
        own.borrow_mut().take();
    }));
    let later = Rc::new(RefCell::new(0));
    let counter = later.clone();
    let _other = h.hyperwm.subscribe(move |_| *counter.borrow_mut() += 1);
    h.fake.post("submap>>a");
    h.wait_for(|| *later.borrow() == 1);
    h.fake.post("submap>>b");
    h.wait_for(|| *later.borrow() == 2);
    assert_eq!(*calls.borrow(), 1);
}

#[test]
fn a_callback_may_drop_the_service() {
    let h = Harness::connected("dropsvc");
    let holder: Rc<RefCell<Option<Hyperwm>>> = Rc::new(RefCell::new(Some(h.hyperwm.clone())));
    let own = holder.clone();
    let hit = Rc::new(RefCell::new(false));
    let flag = hit.clone();
    let _subscription = h.hyperwm.subscribe_events(move |_| {
        own.borrow_mut().take();
        *flag.borrow_mut() = true;
    });
    // The harness still holds one clone; dropping the callback's clone and
    // the loop going on must be harmless.
    h.fake.post("submap>>a");
    h.wait_for(|| *hit.borrow());
    assert!(holder.borrow().is_none());
    h.settle();
    assert_eq!(h.hyperwm.state(), ConnectionState::Connected);
}

#[test]
fn dropping_the_service_leaves_the_loop_quiet() {
    let Harness {
        fake,
        event_loop,
        hyperwm,
        log,
        _subscriptions,
        _watchdog,
    } = Harness::connected("dropped2");
    drop(_subscriptions);
    drop(hyperwm);
    fake.post("submap>>a");
    fake.set_events_enabled(false);
    dispatch_for(&event_loop, Duration::from_millis(300));
    assert!(
        log.borrow()
            .iter()
            .all(|entry| !matches!(entry, Logged::Event(Event::Submap { .. })))
    );
    // The fake closes the listener; nobody reconnects.
    fake.set_events_enabled(true);
    dispatch_for(&event_loop, Duration::from_millis(400));
    assert_eq!(fake.event_peers(), 0);
}

#[test]
fn connect_without_the_environment_is_not_found() {
    // The variables of the test process are not HyperWM's; the lookup is
    // exercised through `SocketPaths::from_lookup_with_uid` in the unit
    // tests.
    if std::env::var_os("HYPERWM_INSTANCE_SIGNATURE").is_some() {
        return;
    }
    let event_loop = EventLoop::new().unwrap();
    let error = Hyperwm::connect(&event_loop).err().unwrap();
    assert_eq!(error.kind(), std::io::ErrorKind::NotFound);
}

#[test]
fn the_rounding_is_followed_through_reloads() {
    let fake = FakeHyperwm::started("rounding");
    fake.set_reply(
        "j/getoption decoration:rounding",
        r#"{"option": "decoration:rounding", "int": 10, "set": true}"#,
    );
    let event_loop = EventLoop::new().unwrap();
    let _watchdog = watchdog(&event_loop);
    let hyperwm = Hyperwm::connect_to(&event_loop, fake.paths.clone()).unwrap();
    let seen = Rc::new(RefCell::new(Vec::new()));
    let sink = seen.clone();
    let _follow = hyperwm.follow_rounding(move |rounding| sink.borrow_mut().push(rounding));
    // Unknown before the compositor has answered.
    assert_eq!(*seen.borrow(), vec![None]);
    dispatch_until(&event_loop, || hyperwm.rounding().is_some());
    assert_eq!(*seen.borrow(), vec![None, Some(10.0)]);

    // A reload that changes the option is followed; one that does not is silent.
    dispatch_until(&event_loop, || fake.event_peers() >= 1);
    fake.set_reply(
        "j/getoption decoration:rounding",
        r#"{"option": "decoration:rounding", "int": 0, "set": true}"#,
    );
    fake.post("configreloaded>>");
    dispatch_until(&event_loop, || seen.borrow().len() == 3);
    assert_eq!(seen.borrow()[2], Some(0.0));
    fake.post("configreloaded>>");
    dispatch_for(&event_loop, Duration::from_millis(300));
    assert_eq!(seen.borrow().len(), 3);
    assert_eq!(hyperwm.rounding(), Some(0.0));
}
