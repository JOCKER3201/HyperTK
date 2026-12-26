//! HyperTK, no upstream counterpart: hypertk-dbus against a private
//! dbus-daemon.
//!
//! Expected behaviour comes from the D-Bus Specification 0.43 (message bus
//! messages: `NameOwnerChanged`, `RequestName` replies 1 to 4, `NameLost`
//! and `NameAcquired` with queueing; `PropertiesChanged` with changed and
//! invalidated properties; `ObjectManager`'s `InterfacesAdded` and
//! `InterfacesRemoved`) and from what the daemon (the system's
//! `dbus-daemon`) does. Fake services run on zbus's blocking API with their
//! own executor thread; the code under test runs on an `EventLoop` in the
//! test. Every wait is bounded.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::future::Future;
use std::rc::Rc;
use std::time::Duration;

use hypertk_core::{EventLoop, sleep};
use hypertk_dbus::testing::PrivateBus;
use hypertk_dbus::zvariant::OwnedValue;
use hypertk_dbus::{
    NameFlags, NameOwnerChange, NameState, NameWatch, NamespaceWatch, ObjectManager,
    ObjectManagerChange, OwnedName, PropertiesChange, PropertyCache, Served, SignalWatch,
    forwarder, signal_rule,
};
use zbus::object_server::SignalEmitter;

/// Runs `future` on the loop, failing after 20 s.
fn run<F: Future>(event_loop: &EventLoop, future: F) -> F::Output {
    let bounded = futures_lite::future::or(async { Some(future.await) }, async {
        sleep(Duration::from_secs(20)).await;
        None
    });
    event_loop
        .block_on(bounded)
        .unwrap()
        .expect("the test timed out")
}

/// Waits until `done` is true.
async fn until(done: impl Fn() -> bool) {
    while !done() {
        sleep(Duration::from_millis(5)).await;
    }
}

fn record<T: Clone + 'static>() -> (Rc<RefCell<Vec<T>>>, impl FnMut(&T) + 'static) {
    let list = Rc::new(RefCell::new(Vec::new()));
    let sink = list.clone();
    (list, move |value: &T| sink.borrow_mut().push(value.clone()))
}

fn owner_of(bus: &zbus::blocking::Connection) -> String {
    bus.unique_name().expect("unique name").to_string()
}

#[test]
fn a_connection_has_a_unique_name_and_answers_calls() {
    let Some(daemon) = PrivateBus::start("dbconn") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let other = daemon.connect().await.unwrap();
        let name = bus.unique_name().unwrap();
        assert!(name.starts_with(":1."), "{name}");
        assert!(!bus.same(&other));
        assert!(bus.same(&bus.clone()));
        assert_eq!(bus.kind(), None);
        // org.freedesktop.DBus.Peer.Ping on the daemon itself.
        bus.call(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus.Peer",
            "Ping",
            &(),
        )
        .await
        .unwrap();
        // An error reply keeps its name.
        let error = bus
            .call(
                "org.hypertk.Nobody",
                "/",
                "org.hypertk.Nothing",
                "Nothing",
                &(),
            )
            .await
            .unwrap_err();
        assert!(error.is_no_owner(), "{error:?}");
    });
}

#[test]
fn a_name_watch_follows_the_owner() {
    let Some(daemon) = PrivateBus::start("dbname") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let other = daemon.blocking_connection().unwrap();
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let watch = NameWatch::new(&bus, "org.hypertk.Watched").unwrap();
        let (changes, callback) = record::<NameOwnerChange>();
        let _subscription = watch.subscribe(callback);
        until(|| watch.is_known()).await;
        assert_eq!(watch.owner(), None);
        assert!(changes.borrow().is_empty(), "no change without an owner");

        other.request_name("org.hypertk.Watched").unwrap();
        until(|| watch.has_owner()).await;
        assert_eq!(watch.owner(), Some(owner_of(&other)));
        other.release_name("org.hypertk.Watched").unwrap();
        until(|| !watch.has_owner()).await;
        {
            let changes = changes.borrow();
            assert_eq!(changes.len(), 2);
            assert_eq!(changes[0].old_owner, None);
            assert_eq!(changes[0].new_owner, Some(owner_of(&other)));
            assert_eq!(changes[1].old_owner, Some(owner_of(&other)));
            assert_eq!(changes[1].new_owner, None);
        }

        // A watch started while the name is owned reports the owner as a
        // change from nobody.
        other.request_name("org.hypertk.Watched").unwrap();
        let late = NameWatch::new(&bus, "org.hypertk.Watched").unwrap();
        let (late_changes, callback) = record::<NameOwnerChange>();
        let _late_subscription = late.subscribe(callback);
        until(|| late.is_known()).await;
        assert_eq!(late.owner(), Some(owner_of(&other)));
        assert_eq!(late_changes.borrow().len(), 1);
        assert!(NameWatch::new(&bus, "not a name").is_err());
    });
}

#[test]
fn a_namespace_watch_lists_and_follows_names() {
    let Some(daemon) = PrivateBus::start("dbns") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let first = daemon.blocking_connection().unwrap();
    let second = daemon.blocking_connection().unwrap();
    first.request_name("org.hypertk.Players.first").unwrap();
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let watch = NamespaceWatch::new(&bus, "org.hypertk.Players").unwrap();
        let (changes, callback) = record::<NameOwnerChange>();
        let _subscription = watch.subscribe(callback);
        until(|| watch.is_known()).await;
        assert_eq!(
            watch.names(),
            vec![("org.hypertk.Players.first".to_owned(), owner_of(&first))]
        );
        second.request_name("org.hypertk.PlayersElsewhere").unwrap();
        second.request_name("org.hypertk.Players.second").unwrap();
        until(|| watch.names().len() == 2).await;
        assert_eq!(watch.names()[1].0, "org.hypertk.Players.second");
        assert_eq!(
            watch.owner_of("org.hypertk.Players.second"),
            Some(owner_of(&second))
        );
        assert_eq!(watch.owner_of("org.hypertk.PlayersElsewhere"), None);
        drop(first);
        until(|| watch.names().len() == 1).await;
        assert_eq!(watch.names()[0].0, "org.hypertk.Players.second");
        let names: Vec<String> = changes
            .borrow()
            .iter()
            .map(|change| change.name.clone())
            .collect();
        assert_eq!(
            names,
            [
                "org.hypertk.Players.first",
                "org.hypertk.Players.second",
                "org.hypertk.Players.first"
            ]
        );
    });
}

#[test]
fn a_namespace_watch_starts_while_owners_change_fast() {
    // More than 64 NameOwnerChanged signals arrive while the watch waits for
    // its ListNames and GetNameOwner replies: 200 names to ask for, and four
    // connections taking and releasing names of the namespace all the time.
    // zbus queues 64 messages per stream and then stops reading the
    // connection, so a watch that did not read its stream meanwhile never
    // got its replies.
    use std::sync::Arc;
    use std::sync::atomic::{AtomicBool, Ordering};

    let Some(daemon) = PrivateBus::start("dbnsfast") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let owner = daemon.blocking_connection().unwrap();
    let listed: Vec<String> = (0..200)
        .map(|i| format!("org.hypertk.Busy.listed{i}"))
        .collect();
    for name in &listed {
        owner.request_name(name.as_str()).unwrap();
    }
    let stop = Arc::new(AtomicBool::new(false));
    // Ends the flood also when the test fails.
    struct Stop(Arc<AtomicBool>);
    impl Drop for Stop {
        fn drop(&mut self) {
            self.0.store(true, Ordering::SeqCst);
        }
    }
    let _stop = Stop(stop.clone());
    let changes = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let flooders: Vec<_> = (0..4)
        .map(|i| {
            let connection = daemon.blocking_connection().unwrap();
            let (stop, changes) = (stop.clone(), changes.clone());
            std::thread::spawn(move || {
                let name = format!("org.hypertk.Busy.flood{i}");
                while !stop.load(Ordering::SeqCst) {
                    connection.request_name(name.as_str()).unwrap();
                    connection.release_name(name.as_str()).unwrap();
                    changes.fetch_add(2, Ordering::SeqCst);
                }
            })
        })
        .collect();
    // The flood runs before the watch starts.
    while changes.load(Ordering::SeqCst) < 200 {
        std::thread::sleep(Duration::from_millis(1));
    }
    let started = changes.load(Ordering::SeqCst);
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let watch = NamespaceWatch::new(&bus, "org.hypertk.Busy").unwrap();
        until(|| watch.is_known()).await;
        let during = changes.load(Ordering::SeqCst) - started;
        stop.store(true, Ordering::SeqCst);
        assert!(during > 64, "only {during} owner changes during the start");
        // The flood ends with its names released; the listed names stay.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        loop {
            let mut names: Vec<String> = watch.names().into_iter().map(|(name, _)| name).collect();
            names.sort();
            let mut expected = listed.clone();
            expected.sort();
            if names == expected {
                break;
            }
            assert!(
                std::time::Instant::now() < deadline,
                "the watch's names: {} of them, {:?}",
                names.len(),
                names
                    .iter()
                    .filter(|name| name.contains("flood"))
                    .collect::<Vec<_>>()
            );
            sleep(Duration::from_millis(20)).await;
        }
        assert_eq!(
            watch.owner_of("org.hypertk.Busy.listed7"),
            Some(owner_of(&owner))
        );
    });
    stop.store(true, Ordering::SeqCst);
    for flooder in flooders {
        flooder.join().unwrap();
    }
}

#[test]
fn a_requested_name_moves_through_its_states() {
    let Some(daemon) = PrivateBus::start("dbown") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let other = daemon.blocking_connection().unwrap();
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let name = OwnedName::request(
            &bus,
            "org.hypertk.Owned",
            NameFlags {
                allow_replacement: true,
                ..NameFlags::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(name.state(), NameState::Owner);
        let (states, callback) = record::<NameState>();
        let _subscription = name.subscribe(callback);

        // Replaced by a connection that asks with REPLACE_EXISTING: we are
        // queued (not DO_NOT_QUEUE) and get the name back when it leaves.
        other
            .request_name_with_flags(
                "org.hypertk.Owned",
                zbus::fdo::RequestNameFlags::ReplaceExisting.into(),
            )
            .unwrap();
        until(|| name.state() == NameState::Queued).await;
        other.release_name("org.hypertk.Owned").unwrap();
        until(|| name.is_owner()).await;
        assert_eq!(*states.borrow(), [NameState::Queued, NameState::Owner]);

        // Taken, not queued.
        other.request_name("org.hypertk.Taken").unwrap();
        let taken = OwnedName::request(
            &bus,
            "org.hypertk.Taken",
            NameFlags {
                do_not_queue: true,
                ..NameFlags::default()
            },
        )
        .await
        .unwrap();
        assert_eq!(taken.state(), NameState::Unavailable);
        // Queued behind the owner.
        let queued = OwnedName::request(&bus, "org.hypertk.Taken", NameFlags::default())
            .await
            .unwrap();
        assert_eq!(queued.state(), NameState::Queued);

        // Dropping releases.
        drop(name);
        let watch = NameWatch::new(&bus, "org.hypertk.Owned").unwrap();
        until(|| watch.is_known() && !watch.has_owner()).await;
        // Releasing explicitly.
        queued.release().await.unwrap();
        drop(taken);
    });
}

/// The fake service of the property tests.
struct Props {
    count: u32,
    label: String,
}

#[zbus::interface(name = "org.hypertk.Props")]
impl Props {
    #[zbus(property)]
    fn count(&self) -> u32 {
        self.count
    }

    #[zbus(property)]
    fn set_count(&mut self, value: u32) {
        self.count = value;
    }

    #[zbus(property(emits_changed_signal = "invalidates"))]
    fn label(&self) -> String {
        self.label.clone()
    }

    #[zbus(property)]
    fn set_label(&mut self, value: String) {
        self.label = value;
    }
}

fn props_service(daemon: &PrivateBus) -> zbus::blocking::Connection {
    zbus::blocking::connection::Builder::address(daemon.address())
        .unwrap()
        .serve_at(
            "/org/hypertk/props",
            Props {
                count: 1,
                label: "one".into(),
            },
        )
        .unwrap()
        .name("org.hypertk.Props")
        .unwrap()
        .build()
        .unwrap()
}

#[test]
fn a_property_cache_loads_follows_and_resets() {
    let Some(daemon) = PrivateBus::start("dbprop") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let service = props_service(&daemon);
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let cache = PropertyCache::new(
            &bus,
            "org.hypertk.Props",
            "/org/hypertk/props",
            "org.hypertk.Props",
        )
        .unwrap();
        let (changes, callback) = record::<PropertiesChange>();
        let _subscription = cache.subscribe(callback);
        until(|| cache.is_loaded()).await;
        assert_eq!(cache.get_as::<u32>("Count"), Some(1));
        assert_eq!(cache.get_as::<String>("Label").as_deref(), Some("one"));
        assert_eq!(cache.names(), ["Count", "Label"]);
        assert_eq!(
            changes.borrow()[0],
            PropertiesChange {
                changed: vec!["Count".into(), "Label".into()],
                reset: true
            }
        );

        // A changed value arrives in PropertiesChanged.
        cache.set("Count", 5u32).await.unwrap();
        until(|| cache.get_as::<u32>("Count") == Some(5)).await;
        // An invalidated one is fetched again.
        cache.set("Label", "five").await.unwrap();
        until(|| cache.get_as::<String>("Label").as_deref() == Some("five")).await;
        {
            let changes = changes.borrow();
            assert_eq!(changes[1].changed, ["Count"]);
            assert!(!changes[1].reset);
            assert_eq!(changes[2].changed, ["Label"]);
        }

        // The service goes away: cleared; it comes back: loaded again.
        service.release_name("org.hypertk.Props").unwrap();
        until(|| !cache.is_loaded()).await;
        assert_eq!(cache.get("Count"), None);
        service.request_name("org.hypertk.Props").unwrap();
        until(|| cache.is_loaded()).await;
        assert_eq!(cache.get_as::<u32>("Count"), Some(5));
        let changes = changes.borrow();
        assert!(changes[3].reset && changes[4].reset, "{changes:?}");
    });
}

#[test]
fn an_object_manager_follows_objects_and_properties() {
    let Some(daemon) = PrivateBus::start("dbom") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let service = zbus::blocking::connection::Builder::address(daemon.address())
        .unwrap()
        .serve_at("/org/hypertk/om", zbus::fdo::ObjectManager)
        .unwrap()
        .serve_at(
            "/org/hypertk/om/first",
            Props {
                count: 1,
                label: "first".into(),
            },
        )
        .unwrap()
        .name("org.hypertk.Objects")
        .unwrap()
        .build()
        .unwrap();
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let manager = ObjectManager::new(&bus, "org.hypertk.Objects", "/org/hypertk/om").unwrap();
        let (changes, callback) = record::<ObjectManagerChange>();
        let _subscription = manager.subscribe(callback);
        until(|| manager.is_loaded()).await;
        assert_eq!(manager.paths(), ["/org/hypertk/om/first"]);
        assert!(
            manager
                .interfaces("/org/hypertk/om/first")
                .contains(&"org.hypertk.Props".to_owned())
        );
        assert_eq!(
            manager.property_as::<u32>("/org/hypertk/om/first", "org.hypertk.Props", "Count"),
            Some(1)
        );

        service
            .object_server()
            .at(
                "/org/hypertk/om/second",
                Props {
                    count: 2,
                    label: "second".into(),
                },
            )
            .unwrap();
        until(|| manager.paths().len() == 2).await;
        assert_eq!(manager.objects_with("org.hypertk.Props").len(), 2);

        // A property of a managed object changes.
        let client = PropertyCache::new(
            &bus,
            "org.hypertk.Objects",
            "/org/hypertk/om/second",
            "org.hypertk.Props",
        )
        .unwrap();
        until(|| client.is_loaded()).await;
        client.set("Count", 3u32).await.unwrap();
        until(|| {
            manager.property_as::<u32>("/org/hypertk/om/second", "org.hypertk.Props", "Count")
                == Some(3)
        })
        .await;
        client.set("Label", "changed").await.unwrap();
        until(|| {
            manager
                .property_as::<String>("/org/hypertk/om/second", "org.hypertk.Props", "Label")
                .as_deref()
                == Some("changed")
        })
        .await;

        service
            .object_server()
            .remove::<Props, _>("/org/hypertk/om/second")
            .unwrap();
        until(|| manager.paths().len() == 1).await;

        let changes = changes.borrow();
        assert_eq!(changes[0], ObjectManagerChange::Reset);
        assert!(changes.contains(&ObjectManagerChange::PropertiesChanged {
            path: "/org/hypertk/om/second".into(),
            interface: "org.hypertk.Props".into(),
            changed: vec!["Count".into()],
        }));
        assert!(changes.contains(&ObjectManagerChange::PropertiesChanged {
            path: "/org/hypertk/om/second".into(),
            interface: "org.hypertk.Props".into(),
            changed: vec!["Label".into()],
        }));
        let added = changes
            .iter()
            .any(|change| matches!(change, ObjectManagerChange::Added { path, .. } if path == "/org/hypertk/om/second"));
        let removed = changes.iter().any(|change| {
            matches!(change, ObjectManagerChange::Removed { path, interfaces }
                if path == "/org/hypertk/om/second" && interfaces.contains(&"org.hypertk.Props".to_owned()))
        });
        assert!(added && removed, "{changes:?}");
    });
}

/// Requests the served interface forwards to the main thread.
enum EchoRequest {
    Double(u32, hypertk_dbus::Reply<u32>),
}

/// An interface served from the main thread.
struct Echo {
    forward: hypertk_dbus::Forwarder<EchoRequest>,
    name: String,
}

#[zbus::interface(name = "org.hypertk.Echo")]
impl Echo {
    async fn double(&self, value: u32) -> zbus::fdo::Result<u32> {
        Ok(self
            .forward
            .call(|reply| EchoRequest::Double(value, reply))
            .await?)
    }

    #[zbus(property)]
    fn name(&self) -> String {
        self.name.clone()
    }

    #[zbus(signal)]
    async fn pinged(emitter: &SignalEmitter<'_>, value: u32) -> zbus::Result<()>;
}

/// A call sent right after `Served::new` returned is answered. The object server's dispatch task starts on the
/// connection's executor when the interface is added and subscribes to the method calls when it first runs; a call
/// the connection read before that was lost, and its caller waited for a reply that never came (a polkit agent is
/// called the moment its registration is answered). The test calls the connection itself, through the bus, the
/// instant `Served::new` returns: without the wait for the dispatch task, most rounds lose the call.
#[test]
fn a_call_right_after_served_new_is_answered() {
    let Some(daemon) = PrivateBus::start("dbfirst") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    for round in 0..40 {
        let (forward, _registration) =
            forwarder(&event_loop, |request: EchoRequest| match request {
                EchoRequest::Double(value, reply) => reply.send(value * 2),
            })
            .unwrap();
        let answer = run(&event_loop, async {
            let bus = daemon.connect().await.unwrap();
            let unique = bus.unique_name().expect("a unique name");
            let served = Served::new(
                &bus,
                "/org/hypertk/echo",
                Echo {
                    forward,
                    name: "first".into(),
                },
            )
            .await
            .unwrap();
            let call = async {
                bus.call(
                    &unique,
                    "/org/hypertk/echo",
                    "org.hypertk.Echo",
                    "Double",
                    &(21u32,),
                )
                .await
                .ok()
                .map(|reply| reply.body().deserialize::<u32>().unwrap())
            };
            let lost = async {
                sleep(Duration::from_secs(2)).await;
                None
            };
            let answer = futures_lite::future::or(call, lost).await;
            drop(served);
            answer
        });
        assert_eq!(answer, Some(42), "round {round}: the call was not answered");
    }
}

#[test]
fn an_interface_is_served_from_the_main_thread() {
    let Some(daemon) = PrivateBus::start("dbserve") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let main_thread = std::thread::current().id();
    let calls = Rc::new(Cell::new(0u32));
    let handled = calls.clone();
    let (forward, _registration) = forwarder(&event_loop, move |request: EchoRequest| {
        assert_eq!(std::thread::current().id(), main_thread);
        match request {
            EchoRequest::Double(value, reply) => {
                handled.set(handled.get() + 1);
                reply.send(value * 2);
            }
        }
    })
    .unwrap();
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let served = Served::new(
            &bus,
            "/org/hypertk/echo",
            Echo {
                forward,
                name: "first".into(),
            },
        )
        .await
        .unwrap();
        let _name = OwnedName::request(&bus, "org.hypertk.Echo", NameFlags::default())
            .await
            .unwrap();
        let client = daemon.connect().await.unwrap();
        let reply = client
            .call(
                "org.hypertk.Echo",
                "/org/hypertk/echo",
                "org.hypertk.Echo",
                "Double",
                &(21u32,),
            )
            .await
            .unwrap();
        assert_eq!(reply.body().deserialize::<u32>().unwrap(), 42);
        assert_eq!(calls.get(), 1);

        // The property reads the snapshot the main thread wrote.
        let cache = PropertyCache::new(
            &client,
            "org.hypertk.Echo",
            "/org/hypertk/echo",
            "org.hypertk.Echo",
        )
        .unwrap();
        until(|| cache.is_loaded()).await;
        assert_eq!(cache.get_as::<String>("Name").as_deref(), Some("first"));
        served
            .update(|echo| echo.name = "second".into())
            .await
            .unwrap();
        let emitter = served.emitter().clone();
        let reference = bus
            .connection()
            .object_server()
            .interface::<_, Echo>("/org/hypertk/echo")
            .await
            .unwrap();
        reference.get().await.name_changed(&emitter).await.unwrap();
        until(|| cache.get_as::<String>("Name").as_deref() == Some("second")).await;
        assert_eq!(
            served.get(|echo| echo.name.clone()).await.unwrap(),
            "second"
        );

        // A signal reaches a SignalWatch added before it was sent.
        let pings = Rc::new(RefCell::new(Vec::new()));
        let sink = pings.clone();
        let rule = signal_rule(
            Some("org.hypertk.Echo"),
            Some("/org/hypertk/echo"),
            "org.hypertk.Echo",
            Some("Pinged"),
        )
        .unwrap();
        let _watch = SignalWatch::new(&client, rule, move |message| {
            sink.borrow_mut()
                .push(message.body().deserialize::<u32>().unwrap());
        })
        .await
        .unwrap();
        Echo::pinged(served.emitter(), 7).await.unwrap();
        until(|| !pings.borrow().is_empty()).await;
        assert_eq!(*pings.borrow(), [7]);

        // Removing the interface: calls fail with UnknownObject/Interface.
        served.remove().await.unwrap();
        let error = client
            .call(
                "org.hypertk.Echo",
                "/org/hypertk/echo",
                "org.hypertk.Echo",
                "Double",
                &(1u32,),
            )
            .await
            .unwrap_err();
        assert!(error.is_unknown(), "{error:?}");
    });
}

#[test]
fn property_values_compare_by_value() {
    // The cache reports a change only when a value differs (OwnedValue's
    // equality), which the tests above rely on.
    let mut map: HashMap<&str, OwnedValue> = HashMap::new();
    map.insert("a", OwnedValue::from(1u32));
    assert_eq!(map["a"], OwnedValue::from(1u32));
    assert_ne!(map["a"], OwnedValue::from(2u32));
}

// ---------------------------------------------------------------------------
// Review regressions: senders, ordering, a full signal queue.

const PROPERTIES: &str = "org.freedesktop.DBus.Properties";

/// Sends a signal from `connection` to one destination only (a unicast
/// signal, which the bus delivers whatever the destination's match rules
/// say), then waits until the bus has passed it on: the bus handles one
/// connection's messages in order, so the reply to a later call comes after.
fn send_unicast<B>(
    connection: &zbus::blocking::Connection,
    destination: &str,
    path: &str,
    interface: &str,
    member: &str,
    body: &B,
) where
    B: zbus::export::serde::Serialize + zbus::zvariant::DynamicType,
{
    connection
        .emit_signal(Some(destination), path, interface, member, body)
        .unwrap();
    connection
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus.Peer"),
            "Ping",
            &(),
        )
        .unwrap();
}

fn changed_body(
    interface: &str,
    name: &str,
    value: u32,
) -> (
    String,
    HashMap<String, zbus::zvariant::Value<'static>>,
    Vec<String>,
) {
    let mut changed = HashMap::new();
    changed.insert(name.to_owned(), zbus::zvariant::Value::U32(value));
    (interface.to_owned(), changed, Vec::new())
}

#[test]
fn signals_from_other_senders_are_dropped() {
    // D-Bus Specification, "Message Bus Routing": a signal with a
    // destination goes to that connection whatever its match rules say, so
    // a rule's sender has to be checked on arrival: a well-known name's
    // signals carry the unique name of its owner as their sender. (The bus
    // driver's carry org.freedesktop.DBus, which zbus checks itself; the
    // forged NameOwnerChanged and NameLost below keep it that way.)
    let Some(daemon) = PrivateBus::start("dbforge") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let service = props_service(&daemon);
    let objects = zbus::blocking::connection::Builder::address(daemon.address())
        .unwrap()
        .serve_at("/org/hypertk/om", zbus::fdo::ObjectManager)
        .unwrap()
        .name("org.hypertk.Objects")
        .unwrap()
        .build()
        .unwrap();
    let forger = daemon.blocking_connection().unwrap();
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let me = bus.unique_name().unwrap();
        let manager = ObjectManager::new(&bus, "org.hypertk.Objects", "/org/hypertk/om").unwrap();
        until(|| manager.is_loaded()).await;

        // A property cache of a well-known name.
        let cache = PropertyCache::new(
            &bus,
            "org.hypertk.Props",
            "/org/hypertk/props",
            "org.hypertk.Props",
        )
        .unwrap();
        until(|| cache.is_loaded()).await;
        let counts = Rc::new(RefCell::new(Vec::new()));
        let _cache_subscription = cache.subscribe({
            let cache = cache.clone();
            let counts = counts.clone();
            move |_| counts.borrow_mut().push(cache.get_as::<u32>("Count"))
        });
        // A signal watch whose rule names a well-known sender.
        let seen = Rc::new(RefCell::new(Vec::new()));
        let sink = seen.clone();
        let rule = signal_rule(
            Some("org.hypertk.Props"),
            Some("/org/hypertk/props"),
            "org.hypertk.Props",
            Some("Ping"),
        )
        .unwrap();
        let _watch = SignalWatch::new(&bus, rule, move |message| {
            sink.borrow_mut()
                .push(message.body().deserialize::<u32>().unwrap());
        })
        .await
        .unwrap();
        // A name watch and a requested name (the bus driver's signals).
        let watch = NameWatch::new(&bus, "org.hypertk.Props").unwrap();
        until(|| watch.is_known()).await;
        let owned = OwnedName::request(&bus, "org.hypertk.Mine", NameFlags::default())
            .await
            .unwrap();
        assert!(owned.is_owner());

        // The forgeries.
        send_unicast(
            &forger,
            &me,
            "/org/hypertk/props",
            PROPERTIES,
            "PropertiesChanged",
            &changed_body("org.hypertk.Props", "Count", 99),
        );
        send_unicast(
            &forger,
            &me,
            "/org/hypertk/props",
            "org.hypertk.Props",
            "Ping",
            &(99u32,),
        );
        let no_interfaces: HashMap<String, HashMap<String, zbus::zvariant::Value<'_>>> =
            [("org.hypertk.Props".to_owned(), HashMap::new())].into();
        send_unicast(
            &forger,
            &me,
            "/org/hypertk/om",
            "org.freedesktop.DBus.ObjectManager",
            "InterfacesAdded",
            &(
                zbus::zvariant::ObjectPath::try_from("/org/hypertk/om/forged").unwrap(),
                no_interfaces,
            ),
        );
        send_unicast(
            &forger,
            &me,
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "NameOwnerChanged",
            &("org.hypertk.Props", owner_of(&service), ""),
        );
        send_unicast(
            &forger,
            &me,
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "NameLost",
            &("org.hypertk.Mine",),
        );

        // The real ones, after them.
        service
            .emit_signal(
                None::<&str>,
                "/org/hypertk/props",
                PROPERTIES,
                "PropertiesChanged",
                &changed_body("org.hypertk.Props", "Count", 7),
            )
            .unwrap();
        service
            .emit_signal(
                None::<&str>,
                "/org/hypertk/props",
                "org.hypertk.Props",
                "Ping",
                &(7u32,),
            )
            .unwrap();
        objects
            .object_server()
            .at(
                "/org/hypertk/om/real",
                Props {
                    count: 1,
                    label: "real".into(),
                },
            )
            .unwrap();
        until(|| cache.get_as::<u32>("Count") == Some(7) && !seen.borrow().is_empty()).await;
        until(|| !manager.paths().is_empty()).await;
        sleep(Duration::from_millis(50)).await;
        assert_eq!(*seen.borrow(), [7], "the forged Ping was delivered");
        assert_eq!(*counts.borrow(), [Some(7)], "the cache took a forged value");
        assert!(cache.is_loaded());
        assert_eq!(watch.owner(), Some(owner_of(&service)));
        assert_eq!(owned.state(), NameState::Owner);
        assert_eq!(manager.paths(), ["/org/hypertk/om/real"]);
    });
}

/// What the raw fake of the burst test answers.
fn burst_body(count: u32) -> HashMap<String, zbus::zvariant::Value<'static>> {
    let mut values = HashMap::new();
    values.insert("Count".to_owned(), zbus::zvariant::Value::U32(count));
    values
}

#[test]
fn a_burst_of_signals_during_a_call_does_not_stall_the_connection() {
    // zbus keeps at most 64 messages per match rule; when a stream is full,
    // its socket reader waits and reads nothing else. A cache that awaited
    // GetAll or Get while its own signals piled up never got the reply.
    let Some(daemon) = PrivateBus::start("dbburst") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let service = daemon.blocking_connection().unwrap();
    service.request_name("org.hypertk.Burst").unwrap();
    let calls = zbus::blocking::MessageIterator::for_match_rule(
        zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::MethodCall)
            .build(),
        &service,
        Some(1024),
    )
    .unwrap();
    let fake = service.clone();
    std::thread::spawn(move || {
        let emit_burst = |from: u32| {
            for count in from..from + 200 {
                fake.emit_signal(
                    None::<&str>,
                    "/org/hypertk/burst",
                    PROPERTIES,
                    "PropertiesChanged",
                    &changed_body("org.hypertk.Burst", "Count", count),
                )
                .unwrap();
            }
        };
        for message in calls {
            let Ok(message) = message else { break };
            let header = message.header();
            match header.member().map(|member| member.as_str()) {
                // 200 signals, then the answer: 1000.
                Some("GetAll") => {
                    emit_burst(0);
                    let _ = fake.reply(&header, &burst_body(1000));
                }
                // 200 signals, then the answer: 2000.
                Some("Get") => {
                    emit_burst(1000);
                    let _ = fake.reply(&header, &zbus::zvariant::Value::U32(2000));
                }
                _ => {}
            }
        }
    });
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let cache = PropertyCache::new(
            &bus,
            "org.hypertk.Burst",
            "/org/hypertk/burst",
            "org.hypertk.Burst",
        )
        .unwrap();
        until(|| cache.is_loaded()).await;
        // The burst came before the reply: older, skipped.
        assert_eq!(cache.get_as::<u32>("Count"), Some(1000));
        // An invalidated property is fetched while 200 signals arrive.
        service
            .emit_signal(
                None::<&str>,
                "/org/hypertk/burst",
                PROPERTIES,
                "PropertiesChanged",
                &(
                    "org.hypertk.Burst",
                    HashMap::<String, zbus::zvariant::Value<'_>>::new(),
                    vec!["Count"],
                ),
            )
            .unwrap();
        until(|| cache.get_as::<u32>("Count") == Some(2000)).await;
        // The burst came before Get's reply: older, it changes nothing.
        sleep(Duration::from_millis(100)).await;
        assert_eq!(cache.get_as::<u32>("Count"), Some(2000));
        // A later change is followed.
        service
            .emit_signal(
                None::<&str>,
                "/org/hypertk/burst",
                PROPERTIES,
                "PropertiesChanged",
                &changed_body("org.hypertk.Burst", "Count", 5),
            )
            .unwrap();
        until(|| cache.get_as::<u32>("Count") == Some(5)).await;
        // The connection still answers.
        bus.call(
            "org.freedesktop.DBus",
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus.Peer",
            "Ping",
            &(),
        )
        .await
        .unwrap();
    });
}

/// The second owner of the restart test: tells when its properties were
/// read.
struct Restarted {
    read: std::sync::mpsc::Sender<()>,
}

#[zbus::interface(name = "org.hypertk.Restart")]
impl Restarted {
    #[zbus(property)]
    fn count(&self) -> u32 {
        let _ = self.read.send(());
        42
    }
}

#[test]
fn signals_of_a_previous_owner_do_not_outlive_the_reload() {
    // The cache reloads when its well-known name gets a new owner; a signal
    // the old owner sent before it left is older than the reload's GetAll
    // reply and must not be applied after it.
    let Some(daemon) = PrivateBus::start("dbstale") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let old = daemon.blocking_connection().unwrap();
    old.request_name("org.hypertk.Restart").unwrap();
    let calls = zbus::blocking::MessageIterator::for_match_rule(
        zbus::MatchRule::builder()
            .msg_type(zbus::message::Type::MethodCall)
            .build(),
        &old,
        Some(64),
    )
    .unwrap();
    let address = daemon.address().to_owned();
    let (keep_sender, keep) = std::sync::mpsc::channel();
    let fake = old.clone();
    std::thread::spawn(move || {
        for message in calls {
            let Ok(message) = message else { break };
            let header = message.header();
            match header.member().map(|member| member.as_str()) {
                Some("GetAll") => {
                    let _ = fake.reply(&header, &burst_body(1));
                }
                // Invalidated "Label": before answering, the old owner
                // announces Count 7 and leaves; a new owner (Count 42)
                // takes the name and is read.
                Some("Get") => {
                    fake.emit_signal(
                        None::<&str>,
                        "/org/hypertk/restart",
                        PROPERTIES,
                        "PropertiesChanged",
                        &changed_body("org.hypertk.Restart", "Count", 7),
                    )
                    .unwrap();
                    fake.release_name("org.hypertk.Restart").unwrap();
                    let (read_sender, read) = std::sync::mpsc::channel();
                    let new = zbus::blocking::connection::Builder::address(address.as_str())
                        .unwrap()
                        .serve_at("/org/hypertk/restart", Restarted { read: read_sender })
                        .unwrap()
                        .name("org.hypertk.Restart")
                        .unwrap()
                        .build()
                        .unwrap();
                    // A cache that reloads concurrently has read the new
                    // owner by now (and applied it a moment later); one that
                    // works in order reads it only after this reply.
                    if read.recv_timeout(Duration::from_secs(1)).is_ok() {
                        std::thread::sleep(Duration::from_millis(200));
                    }
                    let _ = fake.reply(&header, &zbus::zvariant::Value::from("label"));
                    let _ = keep_sender.send(new);
                }
                _ => {}
            }
        }
    });
    run(&event_loop, async {
        let bus = daemon.connect().await.unwrap();
        let cache = PropertyCache::new(
            &bus,
            "org.hypertk.Restart",
            "/org/hypertk/restart",
            "org.hypertk.Restart",
        )
        .unwrap();
        until(|| cache.is_loaded()).await;
        assert_eq!(cache.get_as::<u32>("Count"), Some(1));
        old.emit_signal(
            None::<&str>,
            "/org/hypertk/restart",
            PROPERTIES,
            "PropertiesChanged",
            &(
                "org.hypertk.Restart",
                HashMap::<String, zbus::zvariant::Value<'_>>::new(),
                vec!["Label"],
            ),
        )
        .unwrap();
        until(|| cache.get_as::<u32>("Count") == Some(42)).await;
        sleep(Duration::from_millis(200)).await;
        assert_eq!(cache.get_as::<u32>("Count"), Some(42));
        drop(keep);
    });
}
