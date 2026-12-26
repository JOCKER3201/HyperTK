//! HyperTK, no upstream counterpart: the gallery's services window
//! (`hypertk-gallery --services`), the batch-3 services in one layer
//! window, each seen working.
//!
//! Layout (logical pixels of the 960×600 layer window; the end-to-end test
//! reads pixels at these places, so they are part of the design):
//!
//! - title at (24, 14);
//! - the toplevels (`hypertk-svc-wayland` `Toplevels`): a
//!   `surfaceContainer` panel at (24, 56, 440, 168) with up to five
//!   32-pixel rows (`app id — title`, the activated one in `primary`);
//! - the live thumbnail of the newest toplevel (`Capture::live` into a
//!   `CaptureView`, aspect-fit): a `surfaceContainerLow` panel at (24, 240,
//!   440, 336) holding the view at (8, 8, 424, 320);
//! - the notifications (`NotificationServer`, the newest first): a panel at
//!   (488, 56, 448, 136) with up to four rows (`summary — body`, the body's
//!   markup as plain text);
//! - the tray (`SystemTray`): a panel at (488, 208, 448, 56): per item a
//!   24×24 theme icon and its title, from (12, 16) with a step of 144;
//! - the media player (`Mpris`, the first player): a panel at (488, 280,
//!   448, 56): `identity: state — title — artist`;
//! - the battery (`UPower`'s display device on the system bus): a panel at
//!   (488, 352, 448, 56) with its text and a bar (8, 40, 432 × fraction, 8)
//!   in `primary`;
//! - idle (`IdleInhibitors` on this window's surface with `--inhibit-idle`,
//!   made once the window has shown for 500 ms; an `IdleWatch` of 2 s
//!   honouring inhibitors), the clipboard
//!   (`DataControl`'s selection as text) and the backlights
//!   (`hypertk-svc-hardware`, read only): three lines at (488, 424), (488,
//!   456) and (488, 488).
//!
//! Everything a service reports is also logged at `info` (`toplevel added:
//! APP_ID TITLE`, `thumbnail: frame N WxH via BACKEND`, `notification ID:
//! SUMMARY — BODY`, `tray: ID TITLE`, `mpris: IDENTITY STATE TITLE`,
//! `battery: PERCENT% STATE laptop=BOOL`, `idle: idle|active`, `idle
//! inhibitor on`, `clipboard: TEXT`, `backlights: N`); the end-to-end test
//! reads that log.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use hypertk::core::Timer;
use hypertk::core::geom::{Insets, Rect, Size};
use hypertk::scene::FillMode;
use hypertk::{
    Anchors, App, CaptureView, Icon, IconSource, Item, KeyboardInteractivity, Layer, LayerWindow,
    LayerWindowOptions, Prop, Rectangle, Text,
};
use hypertk_svc_system::{
    Bus, Mpris, MprisChange, NotificationEvent, NotificationServer, PlaybackState, ServerInfo,
    ServerOptions, SystemTray, TrayChange, TrayOptions, UPower,
};
use hypertk_svc_wayland::{
    Capture, CaptureEvent, CaptureSource, DataControl, IdleInhibitors, IdleNotifier, LiveCapture,
    LiveOptions, SelectionKind, Toplevel, Toplevels, ToplevelsChange,
};

use crate::theme::{Palette, color};

/// The window's logical size.
pub const WINDOW_SIZE: Size = Size::new(960.0, 600.0);
/// The window's distance from the output's top-left corner.
pub const WINDOW_MARGIN: f32 = 40.0;
/// A list row's height.
pub const ROW_HEIGHT: f32 = 32.0;
/// The toplevel rows shown.
pub const TOPLEVEL_ROWS: usize = 5;
/// The notification rows shown.
pub const NOTIFICATION_ROWS: usize = 4;
/// The thumbnail view inside the window.
pub const THUMBNAIL: Rect = Rect::new(32.0, 248.0, 424.0, 320.0);
/// The idle watch's timeout.
pub const IDLE_TIMEOUT_MS: u64 = 2000;
/// How long after its first drawn frame the window takes its idle
/// inhibitor (the layer's fade-in).
pub const INHIBIT_DELAY_MS: u64 = 500;

/// What the services window keeps alive.
pub struct Services {
    pub window: LayerWindow,
    _keep: Vec<Box<dyn std::any::Any>>,
}

fn rect(parent: &Item, area: Rect, fill: u32, radius: f32) -> Rectangle {
    let r = Rectangle::new();
    r.x.set(area.x);
    r.y.set(area.y);
    r.width.set(area.width);
    r.height.set(area.height);
    r.color.set(color(fill));
    r.radius.set(radius);
    parent.add_child(&r);
    r
}

fn label(parent: &Item, area: Rect, text: &str, fill: u32, size: f32) -> Text {
    let t = Text::new();
    t.x.set(area.x);
    t.y.set(area.y);
    t.width.set(area.width);
    t.height.set(area.height);
    t.text.set(text.into());
    t.color.set(color(fill));
    t.font_size.set(size);
    t.vertical_alignment.set(hypertk::VAlign::Center);
    t.elide.set(hypertk::text::Elide::End);
    parent.add_child(&t);
    t
}

/// A toplevel's row text.
pub fn toplevel_row(app_id: &str, title: &str) -> String {
    if title.is_empty() {
        app_id.to_owned()
    } else {
        format!("{app_id} — {title}")
    }
}

/// A notification's row text: the summary, and the body as plain text.
pub fn notification_row(summary: &str, body: &str) -> String {
    let body = hypertk_svc_system::markup::to_plain(body);
    if body.is_empty() {
        summary.to_owned()
    } else {
        format!("{summary} — {body}")
    }
}

/// The media player's line.
pub fn player_line(
    identity: &str,
    state: PlaybackState,
    title: &str,
    artists: &[String],
) -> String {
    let state = match state {
        PlaybackState::Playing => "playing",
        PlaybackState::Paused => "paused",
        PlaybackState::Stopped => "stopped",
    };
    let mut line = format!("{identity}: {state}");
    if !title.is_empty() {
        line.push_str(" — ");
        line.push_str(title);
    }
    if !artists.is_empty() {
        line.push_str(" — ");
        line.push_str(&artists.join(", "));
    }
    line
}

/// The battery's line: `57% discharging`, or `no battery`.
pub fn battery_line(
    present: bool,
    percentage: f64,
    state: hypertk_svc_system::DeviceState,
) -> String {
    if !present {
        return "no battery".to_owned();
    }
    let state = format!("{state:?}").to_lowercase();
    format!("{}% {state}", percentage.round())
}

/// Builds the services window on `output` (the compositor's choice when
/// `None`); `inhibit_idle` keeps the session from idling while it shows.
pub fn build(
    app: &App,
    palette: Palette,
    output: Option<String>,
    inhibit_idle: bool,
) -> Result<Services, hypertk::Error> {
    let window = LayerWindow::new(
        app,
        LayerWindowOptions {
            layer: Layer::Top,
            anchors: Anchors::TOP | Anchors::LEFT,
            size: WINDOW_SIZE,
            margins: Insets {
                left: WINDOW_MARGIN,
                top: WINDOW_MARGIN,
                right: 0.0,
                bottom: 0.0,
            },
            keyboard: KeyboardInteractivity::None,
            namespace: "hypertk-gallery-services".into(),
            output,
            ..LayerWindowOptions::default()
        },
    )?;
    window.color().set(color(palette.background));
    let root = window.content_item();
    let mut keep: Vec<Box<dyn std::any::Any>> = Vec::new();

    label(
        &root,
        Rect::new(24.0, 14.0, 600.0, 30.0),
        "HyperTK services",
        palette.on_surface,
        22.0,
    );

    toplevels_section(app, &root, palette, &mut keep);
    notifications_section(app, &root, palette, &mut keep);
    tray_section(app, &root, palette, &mut keep);
    player_section(app, &root, palette, &mut keep);
    battery_section(app, &root, palette, &mut keep);
    idle_section(app, &window, &root, palette, inhibit_idle, &mut keep);
    clipboard_section(app, &root, palette, &mut keep);
    hardware_section(&root, palette);

    Ok(Services {
        window,
        _keep: keep,
    })
}

/// The toplevel list and the live thumbnail of the newest toplevel.
fn toplevels_section(
    app: &App,
    root: &Item,
    palette: Palette,
    keep: &mut Vec<Box<dyn std::any::Any>>,
) {
    let panel = rect(
        root,
        Rect::new(24.0, 56.0, 440.0, 168.0),
        palette.surface_container,
        12.0,
    );
    let rows: Vec<Text> = (0..TOPLEVEL_ROWS)
        .map(|i| {
            label(
                &panel,
                Rect::new(12.0, 4.0 + i as f32 * ROW_HEIGHT, 416.0, ROW_HEIGHT),
                "",
                palette.on_surface,
                14.0,
            )
        })
        .collect();
    let thumb_panel = rect(
        root,
        Rect::new(24.0, 240.0, 440.0, 336.0),
        palette.surface_container_low,
        12.0,
    );
    let view = CaptureView::new();
    view.item.x.set(THUMBNAIL.x - 24.0);
    view.item.y.set(THUMBNAIL.y - 240.0);
    view.item.width.set(THUMBNAIL.width);
    view.item.height.set(THUMBNAIL.height);
    view.fill_mode.set(FillMode::PreserveAspectFit);
    thumb_panel.add_child(&view.item);
    keep.push(Box::new(
        view.has_content
            .on_change(|has| log::info!("thumbnail: view has content {has}")),
    ));

    let toplevels = match Toplevels::new(&app.connection(), &app.globals()) {
        Ok(toplevels) => toplevels,
        Err(error) => {
            log::warn!("toplevels: {error}");
            rows[0].text.set(format!("no foreign toplevels: {error}"));
            keep.push(Box::new(view));
            return;
        }
    };
    let capture = match Capture::new(
        &app.connection(),
        &app.globals(),
        app.renderer(),
        &app.vulkan(),
    ) {
        Ok(capture) => Some(capture),
        Err(error) => {
            log::warn!("capture: {error}");
            None
        }
    };
    type Live = Option<(Toplevel, LiveCapture, hypertk_svc_wayland::Subscription)>;
    let live: Rc<RefCell<Live>> = Rc::new(RefCell::new(None));
    let refresh = {
        let (toplevels, rows, view, live) =
            (toplevels.clone(), rows.clone(), view.clone(), live.clone());
        let (on, off) = (color(palette.primary), color(palette.on_surface));
        move || {
            let list = toplevels.list();
            for (i, row) in rows.iter().enumerate() {
                match list.get(i) {
                    Some(toplevel) => {
                        row.text
                            .set(toplevel_row(&toplevel.app_id(), &toplevel.title()));
                        row.color
                            .set(if toplevel.state().activated { on } else { off });
                    }
                    None => row.text.set(String::new()),
                }
            }
            // The thumbnail follows the newest toplevel.
            let target = list.last().cloned();
            let current = live.borrow().as_ref().map(|(t, _, _)| t.clone());
            if target == current {
                return;
            }
            *live.borrow_mut() = None;
            view.source.set(None);
            let (Some(target), Some(capture)) = (target, capture.as_ref()) else {
                return;
            };
            match capture.live(
                CaptureSource::Toplevel(target.clone()),
                LiveOptions {
                    live: true,
                    paint_cursor: false,
                },
            ) {
                Ok(capture) => {
                    let frames = Cell::new(0u64);
                    let reader = Rc::downgrade(&live);
                    let app_id = target.app_id();
                    let subscription = capture.subscribe(move |event| match event {
                        CaptureEvent::Frame { width, height } => {
                            frames.set(frames.get() + 1);
                            let n = frames.get();
                            if n == 1 || n.is_multiple_of(120) {
                                let backend = reader.upgrade().and_then(|live| {
                                    live.try_borrow()
                                        .ok()
                                        .and_then(|live| live.as_ref().and_then(|l| l.1.backend()))
                                });
                                log::info!(
                                    "thumbnail: frame {n} {width}x{height} via {backend:?} of {app_id}"
                                );
                            }
                        }
                        CaptureEvent::State(state) => log::info!("thumbnail: {state:?}"),
                    });
                    view.source.set(Some(capture.texture()));
                    *live.borrow_mut() = Some((target, capture, subscription));
                }
                Err(error) => log::warn!("thumbnail of {}: {error}", target.app_id()),
            }
        }
    };
    refresh();
    let subscription = toplevels.subscribe(move |change| {
        match change {
            ToplevelsChange::Added(toplevel) => {
                log::info!("toplevel added: {} {}", toplevel.app_id(), toplevel.title())
            }
            ToplevelsChange::Removed(toplevel) => {
                log::info!("toplevel removed: {}", toplevel.app_id())
            }
            ToplevelsChange::ActiveChanged(Some(toplevel)) => {
                log::info!("toplevel active: {}", toplevel.app_id())
            }
            _ => {}
        }
        refresh();
    });
    keep.push(Box::new(subscription));
    keep.push(Box::new(toplevels));
    keep.push(Box::new(live));
    keep.push(Box::new(view));
}

/// Runs `future` on the loop's executor.
fn spawn(app: &App, future: impl std::future::Future<Output = ()> + 'static) {
    app.event_loop().spawn_local(future).detach();
}

/// The notification server and its newest rows.
fn notifications_section(
    app: &App,
    root: &Item,
    palette: Palette,
    keep: &mut Vec<Box<dyn std::any::Any>>,
) {
    let panel = rect(
        root,
        Rect::new(488.0, 56.0, 448.0, 136.0),
        palette.surface_container,
        12.0,
    );
    let rows: Vec<Text> = (0..NOTIFICATION_ROWS)
        .map(|i| {
            label(
                &panel,
                Rect::new(12.0, 4.0 + i as f32 * ROW_HEIGHT, 424.0, ROW_HEIGHT),
                "",
                palette.on_surface,
                14.0,
            )
        })
        .collect();
    rows[0].text.set("notifications: starting".into());
    let held: Rc<RefCell<Option<(NotificationServer, hypertk_svc_system::Subscription)>>> =
        Rc::new(RefCell::new(None));
    keep.push(Box::new(held.clone()));
    spawn(app, async move {
        let started = async {
            let bus = Bus::session().await?;
            NotificationServer::start(
                &bus,
                ServerOptions {
                    info: ServerInfo {
                        name: "hypertk-gallery".into(),
                        vendor: "HyperTK".into(),
                        version: hypertk::VERSION.into(),
                        spec_version: "1.2".into(),
                    },
                    capabilities: Default::default(),
                    allow_replacement: true,
                    replace_existing: false,
                },
            )
            .await
        };
        let server = match started.await {
            Ok(server) => server,
            Err(error) => {
                log::warn!("notifications: {error}");
                rows[0].text.set(format!("notifications: {error}"));
                return;
            }
        };
        log::info!("notifications: server {:?}", server.state());
        rows[0].text.set("notifications: none yet".into());
        let reader = server.clone();
        let subscription = server.subscribe(move |event| {
            match event {
                NotificationEvent::Added(n) | NotificationEvent::Replaced(n) => log::info!(
                    "notification {}: {}",
                    n.id(),
                    notification_row(&n.summary(), &n.body())
                ),
                NotificationEvent::Closed(n, reason) => {
                    log::info!("notification {} closed: {reason:?}", n.id())
                }
                NotificationEvent::State(state) => log::info!("notifications: {state:?}"),
            }
            let mut list = reader.notifications();
            list.reverse();
            for (i, row) in rows.iter().enumerate() {
                row.text.set(
                    list.get(i)
                        .map(|n| notification_row(&n.summary(), &n.body()))
                        .unwrap_or_default(),
                );
            }
        });
        *held.borrow_mut() = Some((server, subscription));
    });
}

/// The tray's items.
fn tray_section(app: &App, root: &Item, palette: Palette, keep: &mut Vec<Box<dyn std::any::Any>>) {
    let panel = rect(
        root,
        Rect::new(488.0, 208.0, 448.0, 56.0),
        palette.surface_container,
        12.0,
    );
    let status = label(
        &panel,
        Rect::new(12.0, 12.0, 424.0, 32.0),
        "tray: starting",
        palette.on_surface_variant,
        14.0,
    );
    let slots: Vec<(Icon, Text)> = (0..3)
        .map(|i| {
            let x = 12.0 + i as f32 * 144.0;
            let icon = Icon::new();
            icon.x.set(x);
            icon.y.set(16.0);
            icon.size.set(24.0);
            panel.add_child(&icon);
            let title = label(
                &panel,
                Rect::new(x + 30.0, 12.0, 110.0, 32.0),
                "",
                palette.on_surface,
                14.0,
            );
            (icon, title)
        })
        .collect();
    let held: Rc<RefCell<Option<(SystemTray, hypertk_svc_system::Subscription)>>> =
        Rc::new(RefCell::new(None));
    keep.push(Box::new(held.clone()));
    spawn(app, async move {
        let started = async {
            let bus = Bus::session().await?;
            SystemTray::start(&bus, TrayOptions::default()).await
        };
        let tray = match started.await {
            Ok(tray) => tray,
            Err(error) => {
                log::warn!("tray: {error}");
                status.text.set(format!("tray: {error}"));
                return;
            }
        };
        log::info!("tray: started (watcher {})", tray.is_watcher());
        status.text.set("tray: no items".into());
        let reader = tray.clone();
        let subscription = tray.subscribe(move |change| {
            match change {
                TrayChange::Added(item) => log::info!("tray: {} {}", item.id(), item.title()),
                TrayChange::Removed(item) => log::info!("tray removed: {}", item.id()),
                _ => {}
            }
            let items = reader.items();
            status.visible.set(items.is_empty());
            for (i, (icon, title)) in slots.iter().enumerate() {
                match items.get(i) {
                    Some(item) => {
                        let name = item.icon().name;
                        icon.source.set(if name.is_empty() {
                            IconSource::None
                        } else {
                            IconSource::Theme(name)
                        });
                        let text = item.title();
                        title
                            .text
                            .set(if text.is_empty() { item.id() } else { text });
                    }
                    None => {
                        icon.source.set(IconSource::None);
                        title.text.set(String::new());
                    }
                }
            }
        });
        *held.borrow_mut() = Some((tray, subscription));
    });
}

/// The first media player.
fn player_section(
    app: &App,
    root: &Item,
    palette: Palette,
    keep: &mut Vec<Box<dyn std::any::Any>>,
) {
    let panel = rect(
        root,
        Rect::new(488.0, 280.0, 448.0, 56.0),
        palette.surface_container,
        12.0,
    );
    let line = label(
        &panel,
        Rect::new(12.0, 12.0, 424.0, 32.0),
        "media: no player",
        palette.on_surface,
        14.0,
    );
    let held: Rc<RefCell<Vec<Box<dyn std::any::Any>>>> = Rc::new(RefCell::new(Vec::new()));
    keep.push(Box::new(held.clone()));
    spawn(app, async move {
        let mpris = match Bus::session().await.and_then(|bus| Mpris::new(&bus)) {
            Ok(mpris) => mpris,
            Err(error) => {
                log::warn!("mpris: {error}");
                line.text.set(format!("media: {error}"));
                return;
            }
        };
        let player_subscription: Rc<RefCell<Option<hypertk_svc_system::Subscription>>> =
            Rc::new(RefCell::new(None));
        let show = {
            let (mpris, line, player_subscription) =
                (mpris.clone(), line.clone(), player_subscription.clone());
            Rc::new(move || {
                let Some(player) = mpris.players().into_iter().next() else {
                    line.text.set("media: no player".into());
                    *player_subscription.borrow_mut() = None;
                    return;
                };
                let describe = {
                    let (player, line) = (player.clone(), line.clone());
                    move || {
                        let metadata = player.metadata();
                        let text = player_line(
                            &player.identity(),
                            player.playback_state(),
                            &metadata.title,
                            &metadata.artists,
                        );
                        if line.text.get_untracked() != text {
                            log::info!("mpris: {text}");
                        }
                        line.text.set(text);
                    }
                };
                describe();
                *player_subscription.borrow_mut() =
                    Some(player.subscribe(move |_change| describe()));
            })
        };
        show();
        let subscription = {
            let show = show.clone();
            mpris.subscribe(move |change| {
                match change {
                    MprisChange::Added(player) => log::info!("mpris: player {}", player.bus_name()),
                    MprisChange::Removed(player) => {
                        log::info!("mpris: player gone {}", player.bus_name())
                    }
                }
                show();
            })
        };
        let mut held = held.borrow_mut();
        held.push(Box::new(mpris));
        held.push(Box::new(subscription));
        held.push(Box::new(player_subscription));
    });
}

/// UPower's display device on the system bus.
fn battery_section(
    app: &App,
    root: &Item,
    palette: Palette,
    keep: &mut Vec<Box<dyn std::any::Any>>,
) {
    let panel = rect(
        root,
        Rect::new(488.0, 352.0, 448.0, 56.0),
        palette.surface_container,
        12.0,
    );
    let line = label(
        &panel,
        Rect::new(12.0, 4.0, 424.0, 30.0),
        "battery: no UPower",
        palette.on_surface,
        14.0,
    );
    let fraction: Prop<f64> = Prop::new(0.0);
    let bar = rect(&panel, Rect::new(8.0, 40.0, 0.0, 8.0), palette.primary, 4.0);
    {
        let fraction = fraction.clone();
        bar.width
            .bind(move || 432.0 * fraction.get().clamp(0.0, 1.0) as f32);
    }
    let held: Rc<RefCell<Option<(UPower, hypertk_svc_system::Subscription)>>> =
        Rc::new(RefCell::new(None));
    keep.push(Box::new(held.clone()));
    spawn(app, async move {
        let upower = match Bus::system().await.and_then(|bus| UPower::new(&bus)) {
            Ok(upower) => upower,
            Err(error) => {
                log::warn!("battery: {error}");
                line.text.set(format!("battery: {error}"));
                return;
            }
        };
        let show = {
            let upower = upower.clone();
            move || {
                let device = upower.display_device().filter(|_| upower.is_available());
                let text = match &device {
                    Some(device) => format!(
                        "battery: {} laptop={}",
                        battery_line(device.is_present(), device.percentage(), device.state()),
                        device.is_laptop_battery()
                    ),
                    None => "battery: no UPower".to_owned(),
                };
                if line.text.get_untracked() != text {
                    log::info!("{text}");
                }
                line.text.set(text);
                fraction.set(device.map_or(0.0, |d| d.fraction()));
            }
        };
        show();
        let subscription = upower.subscribe(move |_change| show());
        *held.borrow_mut() = Some((upower, subscription));
    });
}

/// Idle inhibition on this window and an idle watch honouring inhibitors.
///
/// Hyprland decides at `create_inhibitor` whether the surface is visible and
/// does not look again when the layer's fade-in ends, so with
/// `inhibit_idle` the inhibitor is made [`INHIBIT_DELAY_MS`] after the
/// window's first drawn frame, and the watch starts after it (the
/// compositor counts the inhibitor before the watch's timer runs).
fn idle_section(
    app: &App,
    window: &LayerWindow,
    root: &Item,
    palette: Palette,
    inhibit_idle: bool,
    keep: &mut Vec<Box<dyn std::any::Any>>,
) {
    let line = label(
        root,
        Rect::new(488.0, 424.0, 448.0, 28.0),
        "idle: no notifier",
        palette.on_surface,
        14.0,
    );
    let Some(seat) = app.seat().wl_seat() else {
        log::warn!("idle: no seat");
        return;
    };
    let late: Rc<RefCell<Vec<Box<dyn std::any::Any>>>> = Rc::new(RefCell::new(Vec::new()));
    keep.push(Box::new(late.clone()));
    let start_watch = {
        let (app, late, line) = (app.clone(), late.clone(), line.clone());
        move |inhibited: bool| {
            let watch =
                IdleNotifier::new(&app.connection(), &app.globals(), &seat).and_then(|notifier| {
                    notifier.watch(std::time::Duration::from_millis(IDLE_TIMEOUT_MS), true)
                });
            match watch {
                Ok(watch) => {
                    let describe = move |idle: bool| {
                        format!(
                            "idle: {}{}",
                            if idle { "idle" } else { "active" },
                            if inhibited { " (inhibitor on)" } else { "" }
                        )
                    };
                    line.text.set(describe(watch.is_idle()));
                    log::info!("idle: {}", if watch.is_idle() { "idle" } else { "active" });
                    let line = line.clone();
                    let subscription = watch.subscribe(move |idle| {
                        log::info!("idle: {}", if *idle { "idle" } else { "active" });
                        line.text.set(describe(*idle));
                    });
                    late.borrow_mut().push(Box::new(subscription));
                    late.borrow_mut().push(Box::new(watch));
                }
                Err(error) => {
                    log::warn!("idle: {error}");
                    line.text.set(format!("idle: {error}"));
                }
            }
        }
    };
    if !inhibit_idle {
        start_watch(false);
        return;
    }
    let inhibitors = match IdleInhibitors::new(&app.connection(), &app.globals()) {
        Ok(inhibitors) => inhibitors,
        Err(error) => {
            log::warn!("idle inhibitor: {error}");
            start_watch(false);
            return;
        }
    };
    line.text.set("idle: waiting for the window".into());
    let weak = window.window().downgrade();
    let timer = {
        let (late, weak) = (late.clone(), weak.clone());
        let start_watch = RefCell::new(Some(start_watch));
        Timer::new(&app.event_loop(), move || {
            let Some(surface) = weak.upgrade().and_then(|window| window.surface()) else {
                log::warn!("idle inhibitor: the window has no surface");
                return;
            };
            late.borrow_mut()
                .push(Box::new(inhibitors.inhibit(&surface)));
            log::info!("idle inhibitor on");
            if let Some(start_watch) = start_watch.borrow_mut().take() {
                start_watch(true);
            }
        })
    };
    let timer = match timer {
        Ok(timer) => Rc::new(timer),
        Err(error) => {
            log::warn!("idle inhibitor: {error}");
            return;
        }
    };
    let armed = Cell::new(false);
    let subscription = {
        let timer = timer.clone();
        window.window().on_frame(move |window, _| {
            if !armed.get() && window.mapped() {
                armed.set(true);
                timer.start(std::time::Duration::from_millis(INHIBIT_DELAY_MS));
            }
        })
    };
    keep.push(Box::new(subscription));
    keep.push(Box::new(timer));
}

/// The clipboard's text.
fn clipboard_section(
    app: &App,
    root: &Item,
    palette: Palette,
    keep: &mut Vec<Box<dyn std::any::Any>>,
) {
    let line = label(
        root,
        Rect::new(488.0, 456.0, 448.0, 28.0),
        "clipboard: empty",
        palette.on_surface,
        14.0,
    );
    let Some(seat) = app.seat().wl_seat() else {
        return;
    };
    let control = match DataControl::new(&app.connection(), &app.globals(), &seat) {
        Ok(control) => control,
        Err(error) => {
            log::warn!("clipboard: {error}");
            line.text.set(format!("clipboard: {error}"));
            return;
        }
    };
    let event_loop = app.event_loop();
    let subscription = control.subscribe(move |change| {
        if change.kind != SelectionKind::Clipboard {
            return;
        }
        let Some(offer) = change.offer.clone() else {
            line.text.set("clipboard: empty".into());
            return;
        };
        let mimes = offer.mime_types();
        let Some(mime) = [
            "text/plain;charset=utf-8",
            "text/plain",
            "UTF8_STRING",
            "TEXT",
        ]
        .into_iter()
        .find(|m| mimes.iter().any(|offered| offered == m)) else {
            line.text.set(format!("clipboard: {}", mimes.join(" ")));
            return;
        };
        let line = line.clone();
        event_loop
            .spawn_local(async move {
                match offer.receive(mime, 4096).await {
                    Ok(bytes) => {
                        let text = String::from_utf8_lossy(&bytes).trim().to_owned();
                        log::info!("clipboard: {text}");
                        line.text.set(format!("clipboard: {text}"));
                    }
                    Err(error) => log::warn!("clipboard: {error}"),
                }
            })
            .detach();
    });
    keep.push(Box::new(subscription));
    keep.push(Box::new(control));
}

/// The backlights, read once from `/sys` (read only).
fn hardware_section(root: &Item, palette: Palette) {
    let text = match hypertk_svc_hardware::list_backlights(&hypertk_svc_hardware::Roots::default())
    {
        Ok(list) => format!(
            "backlights: {}{}",
            list.len(),
            list.iter()
                .map(|b| format!(" {}", b.name))
                .collect::<String>()
        ),
        Err(error) => format!("backlights: {error}"),
    };
    log::info!("{text}");
    label(
        root,
        Rect::new(488.0, 488.0, 448.0, 28.0),
        &text,
        palette.on_surface_variant,
        14.0,
    );
}

#[cfg(test)]
mod tests {
    use super::*;
    use hypertk_svc_system::DeviceState;

    #[test]
    fn rows_and_lines_read_as_documented() {
        assert_eq!(
            toplevel_row("org.example.A", "Hello"),
            "org.example.A — Hello"
        );
        assert_eq!(toplevel_row("org.example.A", ""), "org.example.A");
        assert_eq!(notification_row("Hi", ""), "Hi");
        assert_eq!(notification_row("Hi", "<b>bold</b> text"), "Hi — bold text");
        assert_eq!(
            player_line(
                "Rig Player",
                PlaybackState::Playing,
                "Track",
                &["Artist".to_owned()]
            ),
            "Rig Player: playing — Track — Artist"
        );
        assert_eq!(
            player_line("P", PlaybackState::Stopped, "", &[]),
            "P: stopped"
        );
        assert_eq!(
            battery_line(false, 50.0, DeviceState::Charging),
            "no battery"
        );
        assert_eq!(
            battery_line(true, 57.4, DeviceState::Discharging),
            "57% discharging"
        );
    }
}
