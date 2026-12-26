//! HyperTK, no upstream counterpart: the notification server against a
//! private dbus-daemon.
//!
//! Expected behaviour comes from the Desktop Notifications Specification 1.2
//! (`Notify`, `CloseNotification`, `GetCapabilities`, `GetServerInformation`,
//! the signals `NotificationClosed`, `ActionInvoked` and `ActivationToken`,
//! the hints and the section "Icons and Images"), from the D-Bus
//! Specification (`RequestName` with queueing and replacement) and from
//! libnotify's `notify-send`. The clients are written here with zbus.

mod notify_support;

use std::cell::RefCell;
use std::collections::HashMap;
use std::process::{Command, Stdio};
use std::rc::Rc;
use std::time::Duration;

use hypertk_core::{EventLoop, sleep};
use hypertk_dbus::testing::PrivateBus;
use hypertk_dbus::zvariant::{StructureBuilder, Value};
use hypertk_dbus::{Bus, SignalWatch, signal_rule};
use hypertk_svc_system::notifications::{NOTIFICATIONS_NAME, NOTIFICATIONS_PATH};
use hypertk_svc_system::{
    Action, Capabilities, CloseReason, Expiry, NotificationEvent, NotificationImage,
    NotificationServer, ServerInfo, ServerOptions, ServerState, Urgency,
};
use notify_support::{fake_connection, record, run, until};

const INTERFACE: &str = "org.freedesktop.Notifications";

fn options() -> ServerOptions {
    ServerOptions {
        info: ServerInfo {
            name: "hypertk-test".to_owned(),
            vendor: "HyperTK".to_owned(),
            version: "0.0.1".to_owned(),
            spec_version: "1.2".to_owned(),
        },
        capabilities: Capabilities::default(),
        allow_replacement: false,
        replace_existing: false,
    }
}

/// The arguments of one `Notify` call; hints are added by the tests.
struct Call<'a> {
    app_name: &'a str,
    replaces_id: u32,
    app_icon: &'a str,
    summary: &'a str,
    body: &'a str,
    actions: Vec<&'a str>,
    hints: HashMap<&'a str, Value<'a>>,
    expire_timeout: i32,
}

impl<'a> Call<'a> {
    fn new(summary: &'a str) -> Call<'a> {
        Call {
            app_name: "app",
            replaces_id: 0,
            app_icon: "",
            summary,
            body: "",
            actions: Vec::new(),
            hints: HashMap::new(),
            expire_timeout: -1,
        }
    }

    fn hint(mut self, key: &'a str, value: impl Into<Value<'a>>) -> Self {
        self.hints.insert(key, value.into());
        self
    }

    async fn send(self, client: &Bus) -> u32 {
        client
            .call(
                NOTIFICATIONS_NAME,
                NOTIFICATIONS_PATH,
                INTERFACE,
                "Notify",
                &(
                    self.app_name,
                    self.replaces_id,
                    self.app_icon,
                    self.summary,
                    self.body,
                    self.actions,
                    self.hints,
                    self.expire_timeout,
                ),
            )
            .await
            .expect("Notify")
            .body()
            .deserialize()
            .expect("Notify's reply")
    }
}

/// A struct `(iiibiiay)`.
fn image(
    width: i32,
    height: i32,
    rowstride: i32,
    has_alpha: bool,
    bits: i32,
    channels: i32,
    data: &[u8],
) -> Value<'static> {
    Value::Structure(
        StructureBuilder::new()
            .add_field(width)
            .add_field(height)
            .add_field(rowstride)
            .add_field(has_alpha)
            .add_field(bits)
            .add_field(channels)
            .add_field(data.to_vec())
            .build()
            .unwrap(),
    )
}

/// A signal of the notification interface as a client sees it.
#[derive(Clone, PartialEq, Debug)]
enum Seen {
    Closed(u32, u32),
    Invoked(u32, String),
    Token(u32, String),
}

/// Watches the three signals on the client's connection, in arrival order.
async fn watch_signals(client: &Bus) -> (Rc<RefCell<Vec<Seen>>>, SignalWatch) {
    let seen = Rc::new(RefCell::new(Vec::new()));
    let sink = seen.clone();
    let rule = signal_rule(
        Some(NOTIFICATIONS_NAME),
        Some(NOTIFICATIONS_PATH),
        INTERFACE,
        None,
    )
    .unwrap();
    let watch = SignalWatch::new(client, rule, move |message| {
        let header = message.header();
        let member = header.member().map(|member| member.to_string());
        let body = message.body();
        let signal = match member.as_deref() {
            Some("NotificationClosed") => {
                let (id, reason): (u32, u32) = body.deserialize().unwrap();
                Seen::Closed(id, reason)
            }
            Some("ActionInvoked") => {
                let (id, key): (u32, String) = body.deserialize().unwrap();
                Seen::Invoked(id, key)
            }
            Some("ActivationToken") => {
                let (id, token): (u32, String) = body.deserialize().unwrap();
                Seen::Token(id, token)
            }
            other => panic!("unexpected signal {other:?}"),
        };
        sink.borrow_mut().push(signal);
    })
    .await
    .unwrap();
    (seen, watch)
}

/// `RequestName` by a plain connection; the daemon's reply code.
fn request_name(connection: &zbus::blocking::Connection, name: &str, flags: u32) -> u32 {
    connection
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "RequestName",
            &(name, flags),
        )
        .unwrap()
        .body()
        .deserialize()
        .unwrap()
}

fn release_name(connection: &zbus::blocking::Connection, name: &str) {
    connection
        .call_method(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            Some("org.freedesktop.DBus"),
            "ReleaseName",
            &(name,),
        )
        .unwrap();
}

#[test]
fn notifications_get_ids_and_replacements_keep_theirs() {
    let Some(daemon) = PrivateBus::start("ntids") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let server_bus = daemon.connect().await.unwrap();
        let client = daemon.connect().await.unwrap();
        let server = NotificationServer::start(&server_bus, options())
            .await
            .unwrap();
        assert_eq!(server.state(), ServerState::Active);
        let (events, callback) = record::<NotificationEvent>();
        let _subscription = server.subscribe(callback);

        let mut first = Call::new("one");
        first.app_name = "mail";
        first.app_icon = "mail-unread";
        first.body = "<b>hello</b>";
        first.expire_timeout = 1500;
        assert_eq!(first.send(&client).await, 1);
        assert_eq!(Call::new("two").send(&client).await, 2);

        let one = server.get(1).expect("tracked");
        assert_eq!(one.id(), 1);
        assert_eq!(one.app_name(), "mail");
        assert_eq!(one.app_icon(), "mail-unread");
        assert_eq!(one.summary(), "one");
        assert_eq!(one.body(), "<b>hello</b>");
        assert_eq!(one.expiry(), Expiry::After(Duration::from_millis(1500)));
        assert_eq!(one.generation(), 0);
        assert_eq!(Some(one.sender()), client.unique_name());
        assert_eq!(
            server
                .notifications()
                .iter()
                .map(|n| n.id())
                .collect::<Vec<_>>(),
            [1, 2]
        );

        // A replacement of a tracked id: same id, same handle, generation 1.
        let mut replacing = Call::new("one, again");
        replacing.replaces_id = 1;
        replacing.expire_timeout = 0;
        assert_eq!(replacing.send(&client).await, 1);
        assert_eq!(server.notifications().len(), 2);
        assert_eq!(server.get(1).unwrap(), one);
        assert_eq!(one.summary(), "one, again");
        assert_eq!(one.generation(), 1);
        assert_eq!(one.expiry(), Expiry::Never);

        // An unknown id gets a new one.
        let mut unknown = Call::new("three");
        unknown.replaces_id = 77;
        assert_eq!(unknown.send(&client).await, 3);

        let events = events.borrow();
        assert_eq!(events.len(), 4);
        assert!(matches!(&events[0], NotificationEvent::Added(n) if n.id() == 1));
        assert!(matches!(&events[1], NotificationEvent::Added(n) if n.id() == 2));
        assert!(matches!(&events[2], NotificationEvent::Replaced(n) if *n == one));
        assert!(matches!(&events[3], NotificationEvent::Added(n) if n.id() == 3));
    });
}

#[test]
fn every_hint_reaches_the_notification() {
    let Some(daemon) = PrivateBus::start("nthints") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let server_bus = daemon.connect().await.unwrap();
        let client = daemon.connect().await.unwrap();
        let server = NotificationServer::start(&server_bus, options())
            .await
            .unwrap();

        // No hints: the defaults.
        let plain = Call::new("plain").send(&client).await;
        let hints = server.get(plain).unwrap().hints();
        assert_eq!(hints.urgency, Urgency::Normal);
        assert_eq!(hints.category, None);
        assert_eq!(hints.image, None);
        assert_eq!(server.get(plain).unwrap().expiry(), Expiry::Default);
        assert!(!hints.resident && !hints.transient && !hints.suppress_sound);
        assert!(hints.other.is_empty());

        let id = Call::new("all")
            .hint("urgency", 2u8)
            .hint("category", "email.arrived")
            .hint("desktop-entry", "org.example.App")
            .hint("resident", true)
            .hint("transient", true)
            .hint("x", 10i32)
            .hint("y", -20i32)
            .hint("sound-file", "/usr/share/sounds/ring.oga")
            .hint("sound-name", "message-new-instant")
            .hint("suppress-sound", true)
            .hint("action-icons", true)
            .hint("x-vendor-note", "kept raw")
            .send(&client)
            .await;
        let hints = server.get(id).unwrap().hints();
        assert_eq!(hints.urgency, Urgency::Critical);
        assert_eq!(hints.category.as_deref(), Some("email.arrived"));
        assert_eq!(hints.desktop_entry.as_deref(), Some("org.example.App"));
        assert!(hints.resident && hints.transient);
        assert_eq!(hints.position, Some((10, -20)));
        assert_eq!(
            hints.sound_file.as_deref(),
            Some(std::path::Path::new("/usr/share/sounds/ring.oga"))
        );
        assert_eq!(hints.sound_name.as_deref(), Some("message-new-instant"));
        assert!(hints.suppress_sound && hints.action_icons);
        assert_eq!(hints.other.len(), 1);
        assert_eq!(
            hints.other["x-vendor-note"],
            hypertk_dbus::zvariant::OwnedValue::try_from(Value::from("kept raw")).unwrap()
        );

        // The urgency bytes 0 and 1; `x` alone is no position.
        let low = Call::new("low")
            .hint("urgency", 0u8)
            .hint("x", 3i32)
            .send(&client)
            .await;
        let hints = server.get(low).unwrap().hints();
        assert_eq!(hints.urgency, Urgency::Low);
        assert_eq!(hints.position, None);
    });
}

#[test]
fn pictures_follow_the_specifications_precedence() {
    let Some(daemon) = PrivateBus::start("ntimg") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let server_bus = daemon.connect().await.unwrap();
        let client = daemon.connect().await.unwrap();
        let server = NotificationServer::start(&server_bus, options())
            .await
            .unwrap();
        let picture = |id: u32| server.get(id).unwrap().hints().image;

        // 2x1 RGB, rowstride 8 (two padding bytes per row, ignored).
        let rgb = [10, 20, 30, 40, 50, 60, 0xAA, 0xBB];
        let id = Call::new("rgb")
            .hint("image-data", image(2, 1, 8, false, 8, 3, &rgb))
            .send(&client)
            .await;
        let Some(NotificationImage::Pixmap(pixmap)) = picture(id) else {
            panic!("expected pixels");
        };
        assert_eq!((pixmap.width, pixmap.height), (2, 1));
        assert_eq!(pixmap.data, [10, 20, 30, 255, 40, 50, 60, 255]);

        // A second row starts at the rowstride, not at width * channels.
        let two_rows = [1, 2, 3, 0xEE, 4, 5, 6, 0xEE];
        let id = Call::new("rows")
            .hint("image-data", image(1, 2, 4, false, 8, 3, &two_rows))
            .send(&client)
            .await;
        let Some(NotificationImage::Pixmap(pixmap)) = picture(id) else {
            panic!("expected pixels");
        };
        assert_eq!(pixmap.data, [1, 2, 3, 255, 4, 5, 6, 255]);

        // 1x1 RGBA (200, 100, 50, 128) is premultiplied: c * a / 255, rounded.
        let id = Call::new("rgba")
            .hint(
                "image-data",
                image(1, 1, 4, true, 8, 4, &[200, 100, 50, 128]),
            )
            .send(&client)
            .await;
        let Some(NotificationImage::Pixmap(pixmap)) = picture(id) else {
            panic!("expected pixels");
        };
        assert_eq!(pixmap.data, [100, 50, 25, 128]);

        // Malformed data is ignored: 16 bits per sample, too little data,
        // a rowstride below the row.
        for bad in [
            image(1, 1, 8, true, 16, 4, &[0; 8]),
            image(2, 2, 8, true, 8, 4, &[0; 8]),
            image(2, 1, 4, true, 8, 4, &[0; 8]),
            image(0, 1, 4, true, 8, 4, &[0; 4]),
        ] {
            let id = Call::new("bad").hint("image-data", bad).send(&client).await;
            assert_eq!(picture(id), None);
        }

        // image-path: a file URI, a plain path, an icon name.
        let id = Call::new("uri")
            .hint("image-path", "file:///x/y.png")
            .send(&client)
            .await;
        assert_eq!(
            picture(id),
            Some(NotificationImage::Path("/x/y.png".into()))
        );
        let id = Call::new("path")
            .hint("image-path", "/a/b.png")
            .send(&client)
            .await;
        assert_eq!(
            picture(id),
            Some(NotificationImage::Path("/a/b.png".into()))
        );
        let id = Call::new("icon")
            .hint("image-path", "dialog-information")
            .send(&client)
            .await;
        assert_eq!(
            picture(id),
            Some(NotificationImage::IconName("dialog-information".into()))
        );

        // image-data beats image-path beats icon_data; app_icon stays apart.
        let pixel = |value: u8| image(1, 1, 4, true, 8, 4, &[value, 0, 0, 255]);
        let mut call = Call::new("all three")
            .hint("icon_data", pixel(3))
            .hint("image-path", "some-icon")
            .hint("image-data", pixel(1));
        call.app_icon = "app-icon";
        let id = call.send(&client).await;
        let Some(NotificationImage::Pixmap(pixmap)) = picture(id) else {
            panic!("expected pixels");
        };
        assert_eq!(pixmap.data, [1, 0, 0, 255]);
        assert_eq!(server.get(id).unwrap().app_icon(), "app-icon");
        let id = Call::new("path and icon_data")
            .hint("icon_data", pixel(3))
            .hint("image-path", "some-icon")
            .send(&client)
            .await;
        assert_eq!(
            picture(id),
            Some(NotificationImage::IconName("some-icon".into()))
        );
        let id = Call::new("icon_data")
            .hint("icon_data", pixel(3))
            .send(&client)
            .await;
        let Some(NotificationImage::Pixmap(pixmap)) = picture(id) else {
            panic!("expected pixels");
        };
        assert_eq!(pixmap.data, [3, 0, 0, 255]);

        // The deprecated spellings of the 1.1 specification.
        let id = Call::new("old")
            .hint("image_data", pixel(9))
            .hint("image_path", "ignored-for-data")
            .send(&client)
            .await;
        let Some(NotificationImage::Pixmap(pixmap)) = picture(id) else {
            panic!("expected pixels");
        };
        assert_eq!(pixmap.data, [9, 0, 0, 255]);
        let id = Call::new("old path")
            .hint("image_path", "old-icon")
            .send(&client)
            .await;
        assert_eq!(
            picture(id),
            Some(NotificationImage::IconName("old-icon".into()))
        );
    });
}

#[test]
fn actions_and_the_default_action() {
    let Some(daemon) = PrivateBus::start("ntact") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let server_bus = daemon.connect().await.unwrap();
        let client = daemon.connect().await.unwrap();
        let server = NotificationServer::start(&server_bus, options())
            .await
            .unwrap();
        let mut call = Call::new("actions");
        // A key without a label at the end is dropped.
        call.actions = vec!["default", "Open", "reply", "Reply", "mute", "Mute", "stray"];
        let id = call.send(&client).await;
        let notification = server.get(id).unwrap();
        assert_eq!(
            notification.default_action(),
            Some(Action {
                key: "default".into(),
                label: "Open".into()
            })
        );
        assert_eq!(
            notification.actions(),
            [
                Action {
                    key: "reply".into(),
                    label: "Reply".into()
                },
                Action {
                    key: "mute".into(),
                    label: "Mute".into()
                }
            ]
        );
        let id = Call::new("none").send(&client).await;
        let notification = server.get(id).unwrap();
        assert_eq!(notification.default_action(), None);
        assert!(notification.actions().is_empty());
    });
}

#[test]
fn closing_sends_the_reason() {
    let Some(daemon) = PrivateBus::start("ntclose") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let server_bus = daemon.connect().await.unwrap();
        let client = daemon.connect().await.unwrap();
        let server = NotificationServer::start(&server_bus, options())
            .await
            .unwrap();
        let (seen, _watch) = watch_signals(&client).await;
        let (events, callback) = record::<NotificationEvent>();
        let _subscription = server.subscribe(callback);
        for summary in ["a", "b", "c", "d"] {
            Call::new(summary).send(&client).await;
        }

        // CloseNotification: reason 3 (closed by a call of the method).
        client
            .call(
                NOTIFICATIONS_NAME,
                NOTIFICATIONS_PATH,
                INTERFACE,
                "CloseNotification",
                &(1u32,),
            )
            .await
            .unwrap();
        // An unknown id: an empty D-Bus error (the specification 1.2: "If the notification no longer exists, an
        // empty D-BUS Error message is sent back"), and nothing is sent.
        let error = client
            .call(
                NOTIFICATIONS_NAME,
                NOTIFICATIONS_PATH,
                INTERFACE,
                "CloseNotification",
                &(999u32,),
            )
            .await
            .unwrap_err();
        assert!(
            matches!(
                &error,
                hypertk_dbus::Error::Method { name, message: None }
                    if name == "org.freedesktop.Notifications.Error.NotFound"
            ),
            "{error:?}"
        );
        // The same for an id closed already.
        assert!(
            client
                .call(
                    NOTIFICATIONS_NAME,
                    NOTIFICATIONS_PATH,
                    INTERFACE,
                    "CloseNotification",
                    &(1u32,),
                )
                .await
                .is_err()
        );
        let second = server.get(2).unwrap();
        second.dismiss();
        server.get(3).unwrap().expire();
        assert!(server.close(4, CloseReason::Undefined));
        assert!(!server.close(4, CloseReason::Undefined));
        assert!(second.is_closed());
        assert!(server.get(2).is_none());
        assert!(server.notifications().is_empty());
        // A closed notification ignores further requests.
        second.dismiss();
        second.invoke("default", None);

        until(|| seen.borrow().len() == 4).await;
        // Ordered as the calls happened.
        assert_eq!(
            *seen.borrow(),
            [
                Seen::Closed(1, 3),
                Seen::Closed(2, 2),
                Seen::Closed(3, 1),
                Seen::Closed(4, 4)
            ]
        );
        let reasons: Vec<CloseReason> = events
            .borrow()
            .iter()
            .filter_map(|event| match event {
                NotificationEvent::Closed(_, reason) => Some(*reason),
                _ => None,
            })
            .collect();
        assert_eq!(
            reasons,
            [
                CloseReason::Closed,
                CloseReason::Dismissed,
                CloseReason::Expired,
                CloseReason::Undefined
            ]
        );
        // Nothing else was sent.
        sleep(Duration::from_millis(100)).await;
        assert_eq!(seen.borrow().len(), 4);
    });
}

#[test]
fn invoking_an_action_sends_token_action_and_close_in_order() {
    let Some(daemon) = PrivateBus::start("ntinvoke") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let server_bus = daemon.connect().await.unwrap();
        let client = daemon.connect().await.unwrap();
        let server = NotificationServer::start(&server_bus, options())
            .await
            .unwrap();
        let (seen, _watch) = watch_signals(&client).await;

        let mut call = Call::new("invoke");
        call.actions = vec!["default", "Open", "reply", "Reply"];
        let id = call.send(&client).await;
        let notification = server.get(id).unwrap();
        // An unknown key does nothing.
        notification.invoke("nope", Some("tok"));
        assert!(!notification.is_closed());
        notification.invoke("default", Some("tok"));
        assert!(notification.is_closed());
        until(|| seen.borrow().len() == 3).await;
        assert_eq!(
            *seen.borrow(),
            [
                Seen::Token(id, "tok".into()),
                Seen::Invoked(id, "default".into()),
                Seen::Closed(id, 2)
            ]
        );

        // Without a token: no ActivationToken.
        seen.borrow_mut().clear();
        let mut call = Call::new("no token");
        call.actions = vec!["reply", "Reply"];
        let id = call.send(&client).await;
        server.get(id).unwrap().invoke("reply", None);
        until(|| seen.borrow().len() == 2).await;
        assert_eq!(
            *seen.borrow(),
            [Seen::Invoked(id, "reply".into()), Seen::Closed(id, 2)]
        );

        // A resident notification stays after its action.
        seen.borrow_mut().clear();
        let mut call = Call::new("resident").hint("resident", true);
        call.actions = vec!["default", "Open"];
        let id = call.send(&client).await;
        let notification = server.get(id).unwrap();
        notification.invoke("default", Some("t2"));
        until(|| seen.borrow().len() == 2).await;
        sleep(Duration::from_millis(100)).await;
        assert_eq!(
            *seen.borrow(),
            [
                Seen::Token(id, "t2".into()),
                Seen::Invoked(id, "default".into())
            ]
        );
        assert!(!notification.is_closed());
        assert!(server.get(id).is_some());
    });
}

#[test]
fn capabilities_and_server_information() {
    let Some(daemon) = PrivateBus::start("ntcaps") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let server_bus = daemon.connect().await.unwrap();
        let client = daemon.connect().await.unwrap();
        let _server = NotificationServer::start(&server_bus, options())
            .await
            .unwrap();
        let reply = client
            .call(
                NOTIFICATIONS_NAME,
                NOTIFICATIONS_PATH,
                INTERFACE,
                "GetCapabilities",
                &(),
            )
            .await
            .unwrap();
        let list: Vec<String> = reply.body().deserialize().unwrap();
        assert_eq!(
            list,
            [
                "body",
                "body-markup",
                "body-hyperlinks",
                "actions",
                "persistence"
            ]
        );
        assert_eq!(list, Capabilities::default().to_list());
        let reply = client
            .call(
                NOTIFICATIONS_NAME,
                NOTIFICATIONS_PATH,
                INTERFACE,
                "GetServerInformation",
                &(),
            )
            .await
            .unwrap();
        let info: (String, String, String, String) = reply.body().deserialize().unwrap();
        assert_eq!(
            info,
            (
                "hypertk-test".to_owned(),
                "HyperTK".to_owned(),
                "0.0.1".to_owned(),
                "1.2".to_owned()
            )
        );
    });
}

#[test]
fn the_capability_list_follows_the_fields() {
    let all = Capabilities {
        body: true,
        body_markup: true,
        body_hyperlinks: true,
        body_images: true,
        actions: true,
        action_icons: true,
        icon_static: true,
        icon_multi: true,
        persistence: true,
        sound: true,
        extra: vec!["inline-reply".into(), "x-vendor-thing".into()],
    };
    assert_eq!(
        all.to_list(),
        [
            "body",
            "body-markup",
            "body-hyperlinks",
            "body-images",
            "actions",
            "action-icons",
            "icon-static",
            "icon-multi",
            "persistence",
            "sound",
            "inline-reply",
            "x-vendor-thing"
        ]
    );
    let none = Capabilities {
        body: false,
        body_markup: false,
        body_hyperlinks: false,
        body_images: false,
        actions: false,
        action_icons: false,
        icon_static: false,
        icon_multi: false,
        persistence: false,
        sound: false,
        extra: Vec::new(),
    };
    assert!(none.to_list().is_empty());
}

#[test]
fn another_owner_of_the_name_makes_the_server_wait() {
    let Some(daemon) = PrivateBus::start("ntwait") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let other = fake_connection(&daemon);
    // Another server owns the name first (no replacement allowed).
    assert_eq!(request_name(&other, NOTIFICATIONS_NAME, 0), 1);
    run(&event_loop, async {
        let server_bus = daemon.connect().await.unwrap();
        let server = NotificationServer::start(&server_bus, options())
            .await
            .unwrap();
        assert_eq!(server.state(), ServerState::Waiting);
        let (events, callback) = record::<NotificationEvent>();
        let _subscription = server.subscribe(callback);

        // The other server leaves: this one takes the name.
        release_name(&other, NOTIFICATIONS_NAME);
        until(|| server.state() == ServerState::Active).await;
        assert!(
            events
                .borrow()
                .contains(&NotificationEvent::State(ServerState::Active))
        );

        // And serves.
        let client = daemon.connect().await.unwrap();
        assert_eq!(Call::new("served").send(&client).await, 1);
    });
}

#[test]
fn a_second_server_waits_behind_ours_and_takes_over_when_ours_stops() {
    let Some(daemon) = PrivateBus::start("nttwo") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let first_bus = daemon.connect().await.unwrap();
        let second_bus = daemon.connect().await.unwrap();
        let client = daemon.connect().await.unwrap();
        let first = NotificationServer::start(&first_bus, options())
            .await
            .unwrap();
        let second = NotificationServer::start(&second_bus, options())
            .await
            .unwrap();
        assert_eq!(first.state(), ServerState::Active);
        assert_eq!(second.state(), ServerState::Waiting);

        // The calls reach the owner only.
        assert_eq!(Call::new("to the first").send(&client).await, 1);
        assert_eq!(first.notifications().len(), 1);
        assert!(second.notifications().is_empty());

        // Stopping closes what is open (reason 4), releases the name and
        // removes the interface; the queued server becomes active.
        let (seen, _watch) = watch_signals(&client).await;
        let (events, callback) = record::<NotificationEvent>();
        let _subscription = first.subscribe(callback);
        first.stop().await.unwrap();
        assert_eq!(first.state(), ServerState::Stopped);
        assert!(first.notifications().is_empty());
        until(|| second.state() == ServerState::Active).await;
        until(|| !seen.borrow().is_empty()).await;
        assert_eq!(*seen.borrow(), [Seen::Closed(1, 4)]);
        {
            let events = events.borrow();
            assert!(matches!(
                events[0],
                NotificationEvent::Closed(_, CloseReason::Undefined)
            ));
            assert_eq!(events[1], NotificationEvent::State(ServerState::Stopped));
        }
        // A second stop is nothing.
        first.stop().await.unwrap();

        assert_eq!(Call::new("to the second").send(&client).await, 1);
        assert_eq!(second.notifications().len(), 1);
    });
}

#[test]
fn a_replaced_server_waits_and_keeps_its_notifications() {
    let Some(daemon) = PrivateBus::start("ntrepl") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let other = fake_connection(&daemon);
    run(&event_loop, async {
        let server_bus = daemon.connect().await.unwrap();
        let client = daemon.connect().await.unwrap();
        let mut allowing = options();
        allowing.allow_replacement = true;
        let server = NotificationServer::start(&server_bus, allowing)
            .await
            .unwrap();
        assert_eq!(server.state(), ServerState::Active);
        Call::new("kept").send(&client).await;

        // DBUS_NAME_FLAG_REPLACE_EXISTING = 2.
        assert_eq!(request_name(&other, NOTIFICATIONS_NAME, 2), 1);
        until(|| server.state() == ServerState::Waiting).await;
        assert_eq!(server.notifications().len(), 1);

        // The replacing server leaves; this one is first in the queue again.
        release_name(&other, NOTIFICATIONS_NAME);
        until(|| server.state() == ServerState::Active).await;
    });
}

#[test]
fn a_server_that_replaces_takes_the_name_from_one_that_allows_it() {
    let Some(daemon) = PrivateBus::start("ntrepl2") else {
        return;
    };
    let event_loop = EventLoop::new().unwrap();
    let other = fake_connection(&daemon);
    // DBUS_NAME_FLAG_ALLOW_REPLACEMENT = 1.
    assert_eq!(request_name(&other, NOTIFICATIONS_NAME, 1), 1);
    run(&event_loop, async {
        let server_bus = daemon.connect().await.unwrap();
        let mut replacing = options();
        replacing.replace_existing = true;
        let server = NotificationServer::start(&server_bus, replacing)
            .await
            .unwrap();
        assert_eq!(server.state(), ServerState::Active);
    });
}

#[test]
fn notify_send_arrives_with_its_values() {
    let Some(daemon) = PrivateBus::start("ntsend") else {
        return;
    };
    let probe = Command::new("notify-send")
        .arg("--version")
        .env_clear()
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status();
    if probe.is_err() {
        eprintln!("skipped: notify-send not found");
        return;
    }
    let event_loop = EventLoop::new().unwrap();
    run(&event_loop, async {
        let server_bus = daemon.connect().await.unwrap();
        let server = NotificationServer::start(&server_bus, options())
            .await
            .unwrap();
        let mut child = Command::new("notify-send")
            .args([
                "-a",
                "app",
                "-u",
                "critical",
                "-h",
                "string:desktop-entry:org.example.App",
                "-t",
                "1500",
                "Summary",
                "Body",
            ])
            .env_clear()
            .env("DBUS_SESSION_BUS_ADDRESS", daemon.address())
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .expect("spawn notify-send");
        // The server runs on this thread: poll the child, never wait for it.
        until(|| !server.notifications().is_empty()).await;
        let notification = server.get(1).expect("notification 1");
        assert_eq!(notification.app_name(), "app");
        assert_eq!(notification.summary(), "Summary");
        assert_eq!(notification.body(), "Body");
        assert_eq!(
            notification.expiry(),
            Expiry::After(Duration::from_millis(1500))
        );
        let hints = notification.hints();
        assert_eq!(hints.urgency, Urgency::Critical);
        assert_eq!(hints.desktop_entry.as_deref(), Some("org.example.App"));
        loop {
            match child.try_wait().unwrap() {
                Some(status) => {
                    assert!(status.success(), "{status:?}");
                    break;
                }
                None => sleep(Duration::from_millis(10)).await,
            }
        }
    });
}
