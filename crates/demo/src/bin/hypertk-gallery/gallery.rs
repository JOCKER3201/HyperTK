//! HyperTK, no upstream counterpart: the gallery's window and its item
//! tree, wired to the services.
//!
//! Layout (logical pixels of the 960×600 layer window; the end-to-end test
//! reads pixels at these places, so they are part of the gallery's
//! design):
//!
//! - title at (24, 14); the workspace indicator, five 28×28 cells from
//!   (24, 52) with a step of 36, the active one in `primary`, the others in
//!   `surfaceContainerHighest`;
//! - the application list: a `surfaceContainer` panel at (24, 96, 360,
//!   480) holding a `ListView` at (8, 8, 344, 464) of 48-pixel rows, each
//!   with its theme icon (32×32 at (8, 8) in the row) and its name;
//! - the text field: a `surfaceContainerHigh` box at (408, 96, 528, 48)
//!   with a `TextInput` at (12, 8, 504, 32) in it;
//! - the colours: the seed image at (408, 164, 64, 64) and five 48×48
//!   swatches from (488, 172) with a step of 56 (`primary`, `secondary`,
//!   `tertiary`, `primaryContainer`, `secondaryContainer`);
//! - two buttons, "Open popup" (`primary`) at (408, 248, 160, 44) and
//!   "Animate" (`secondaryContainer`) at (584, 248, 160, 44);
//! - the spring track (`surfaceContainerLow`) at (408, 316, 528, 56) with a
//!   40×40 `tertiary` ball at y 8 whose `x` has a spring Behavior (from 8
//!   to 400 and back);
//! - the tween bar: a `surfaceContainerHighest` track at (408, 392, 528,
//!   16) with a `primary` bar whose width has a 2 s linear Behavior (from
//!   16 to 528 and back);
//! - a status line at (408, 428).
//!
//! The popup (240×120, `primaryContainer`) opens 8 pixels below the
//! "Open popup" button, at (408, 300) of the window.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use hypertk::a11y::Role;
use hypertk::core::geom::{Insets, Point, Rect, Size};
use hypertk::image::ImageSource;
use hypertk::text::{Elide, Wrap};
use hypertk::{
    Anchors, Anim, App, Delegate, HAlign, Icon, Image, Item, KeyboardInteractivity, Layer,
    LayerWindow, LayerWindowOptions, ListView, PopupEdge, PopupOptions, PopupWindow, Prop,
    Rectangle, TapHandler, Text, TextInput, VAlign, VecModel, effect, untracked,
};
use hypertk_svc_desktop::{Applications, ApplicationsOptions};
use hypertk_svc_hyprland::{Change, ConnectionState, Hyprland};

use crate::theme::{Palette, color, hex};

/// The window's logical size.
pub const WINDOW_SIZE: Size = Size::new(960.0, 600.0);
/// The window's distance from the output's top-left corner.
pub const WINDOW_MARGIN: f32 = 40.0;
/// The workspace cells.
pub const WORKSPACES: u32 = 5;
/// A list row's height.
pub const ROW_HEIGHT: f32 = 48.0;
/// The ball's resting positions.
pub const BALL_FROM: f32 = 8.0;
pub const BALL_TO: f32 = 400.0;
/// The spring of the ball: stiffness (mass 1) and damping ratio.
pub const BALL_STIFFNESS: f64 = 50.0;
pub const BALL_DAMPING: f64 = 0.5;
/// The bar's widths and its tween.
pub const BAR_FROM: f32 = 16.0;
pub const BAR_TO: f32 = 528.0;
pub const BAR_DURATION_MS: u64 = 2000;
/// The popup's size and its offset below its button.
pub const POPUP_SIZE: Size = Size::new(240.0, 120.0);
pub const POPUP_GAP: f32 = 8.0;

/// One application row.
#[derive(Clone, Debug, PartialEq)]
pub struct AppRow {
    pub id: String,
    pub name: String,
    pub icon: String,
}

/// What the gallery keeps alive.
pub struct Gallery {
    pub window: LayerWindow,
    pub input: TextInput,
    _keep: Vec<Box<dyn std::any::Any>>,
}

/// A rectangle at a place.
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

/// A single-line text.
fn label(parent: &Item, area: Rect, text: &str, fill: u32, size: f32) -> Text {
    let t = Text::new();
    t.x.set(area.x);
    t.y.set(area.y);
    t.width.set(area.width);
    t.height.set(area.height);
    t.text.set(text.into());
    t.color.set(color(fill));
    t.font_size.set(size);
    t.vertical_alignment.set(VAlign::Center);
    t.elide.set(Elide::End);
    parent.add_child(&t);
    t
}

/// A pill button with a centred label, a role and a tap handler.
fn button(parent: &Item, area: Rect, text: &str, fill: u32, ink: u32) -> (Rectangle, TapHandler) {
    let b = rect(parent, area, fill, area.height / 2.0);
    let l = label(
        &b,
        Rect::new(0.0, 0.0, area.width, area.height),
        text,
        ink,
        15.0,
    );
    l.horizontal_alignment.set(HAlign::Center);
    let accessible = b.accessible();
    accessible.role.set(Role::Button);
    accessible.name.set(text.into());
    let tap = TapHandler::new(&b);
    (b, tap)
}

/// The application list's delegate.
fn app_delegate(palette: Palette) -> impl Fn(&Delegate<AppRow>) -> Item + 'static {
    move |delegate: &Delegate<AppRow>| {
        let row = Item::new();
        row.height.set(ROW_HEIGHT);
        row.width.set(344.0);
        let icon = Icon::new();
        icon.x.set(8.0);
        icon.y.set(8.0);
        icon.size.set(32.0);
        let data = delegate.data.clone();
        icon.source.bind(move || {
            let icon = data.with(|row| row.icon.clone());
            hypertk::IconSource::Theme(if icon.is_empty() {
                "application-x-executable".into()
            } else {
                icon
            })
        });
        row.add_child(&icon);
        let name = label(
            &row,
            Rect::new(52.0, 0.0, 284.0, ROW_HEIGHT),
            "",
            palette.on_surface,
            15.0,
        );
        let data = delegate.data.clone();
        name.text.bind(move || data.with(|row| row.name.clone()));
        let accessible = row.accessible();
        let data = delegate.data.clone();
        accessible
            .name
            .bind(move || data.with(|row| row.name.clone()));
        row
    }
}

/// The sorted rows of the visible applications.
fn app_rows(applications: &Applications) -> Vec<AppRow> {
    let mut rows: Vec<AppRow> = applications
        .visible()
        .iter()
        .map(|entry| AppRow {
            id: entry.id.clone(),
            name: entry.name.clone(),
            icon: entry.icon.clone().unwrap_or_default(),
        })
        .collect();
    rows.sort_by(|a, b| {
        a.name
            .to_lowercase()
            .cmp(&b.name.to_lowercase())
            .then_with(|| a.id.cmp(&b.id))
    });
    rows
}

/// Builds the gallery on `output` (the compositor's choice when `None`).
pub fn build(
    app: &App,
    palette: Palette,
    seed: Arc<[u8]>,
    output: Option<String>,
) -> Result<Gallery, hypertk::Error> {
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
            keyboard: KeyboardInteractivity::OnDemand,
            namespace: "hypertk-gallery".into(),
            output,
            ..LayerWindowOptions::default()
        },
    )?;
    window.color().set(color(palette.background));
    let root = window.content_item();
    let mut keep: Vec<Box<dyn std::any::Any>> = Vec::new();

    label(
        &root,
        Rect::new(24.0, 14.0, 360.0, 30.0),
        "HyperTK gallery",
        palette.on_surface,
        22.0,
    );

    // The workspace indicator.
    let active_workspace: Prop<u32> = Prop::new(0);
    for n in 1..=WORKSPACES {
        let x = 24.0 + (n - 1) as f32 * 36.0;
        let cell = rect(
            &root,
            Rect::new(x, 52.0, 28.0, 28.0),
            palette.surface_container_highest,
            6.0,
        );
        let active = active_workspace.clone();
        let (on, off) = (
            color(palette.primary),
            color(palette.surface_container_highest),
        );
        cell.color
            .bind(move || if active.get() == n { on } else { off });
        let number = label(
            &cell,
            Rect::new(0.0, 0.0, 28.0, 28.0),
            &n.to_string(),
            palette.on_surface,
            13.0,
        );
        number.horizontal_alignment.set(HAlign::Center);
        let active = active_workspace.clone();
        let (on, off) = (color(palette.on_primary), color(palette.on_surface));
        number
            .color
            .bind(move || if active.get() == n { on } else { off });
    }
    keep.push(Box::new(
        active_workspace.on_change(|n| log::info!("workspace: active {n}")),
    ));
    match Hyprland::connect(&app.event_loop()) {
        Ok(hyprland) => {
            let update = {
                let (hyprland, active) = (hyprland.clone(), active_workspace.clone());
                move || {
                    let id = hyprland.active_workspace().and_then(|w| w.id).unwrap_or(0);
                    active.set(id);
                }
            };
            let subscription = hyprland.subscribe(move |change| match change {
                Change::Connection(ConnectionState::Connected)
                | Change::Monitors
                | Change::Workspaces
                | Change::FocusedMonitor => update(),
                Change::Connection(state) => log::info!("hyprland: {state:?}"),
                _ => {}
            });
            keep.push(Box::new(subscription));
            keep.push(Box::new(hyprland));
        }
        Err(error) => log::warn!("no workspace indicator: {error}"),
    }

    // The application list.
    let panel = rect(
        &root,
        Rect::new(24.0, 96.0, 360.0, 480.0),
        palette.surface_container,
        12.0,
    );
    let model: VecModel<AppRow> = VecModel::new();
    let list = ListView::new(app_delegate(palette));
    list.x.set(8.0);
    list.y.set(8.0);
    list.width.set(344.0);
    list.height.set(464.0);
    list.clip.set(true);
    list.model.set(Some(model.model()));
    list.accessible().name.set("Applications".into());
    // The mouse drags the list too (every device does by default, as in
    // QtQuick; the rig's only pointer is a mouse).
    panel.add_child(&list.item);
    {
        let flickable = list.flickable.clone();
        let content_y = flickable.content_y.clone();
        keep.push(Box::new(flickable.moving.on_change(move |moving| {
            log::info!(
                "list: moving {moving} at content_y={:.1}",
                content_y.get_untracked()
            );
        })));
        let content_y = flickable.content_y.clone();
        keep.push(Box::new(flickable.flick_started.connect(move |_| {
            log::info!(
                "list: flick started at content_y={:.1}",
                content_y.get_untracked()
            );
        })));
        keep.push(Box::new(
            flickable
                .content_y
                .on_change(|y| log::debug!("list: content_y={y:.1}")),
        ));
        let content_y = flickable.content_y.clone();
        keep.push(Box::new(flickable.movement_ended.connect(move |_| {
            log::info!(
                "list: settled at content_y={:.1}",
                content_y.get_untracked()
            );
        })));
    }
    let app_count = Prop::new(0usize);
    match Applications::with_options(&app.event_loop(), ApplicationsOptions::from_env()) {
        Ok(applications) => {
            let subscription = {
                let (applications, model, count) =
                    (applications.clone(), model.clone(), app_count.clone());
                applications.clone().subscribe(move |change| {
                    let rows = app_rows(&applications);
                    log::info!(
                        "apps: {} rows (initial {}), first {:?}",
                        rows.len(),
                        change.initial,
                        rows.first().map(|r| r.name.as_str())
                    );
                    count.set(rows.len());
                    model.replace_by_key(rows, |row| row.id.clone());
                })
            };
            keep.push(Box::new(subscription));
            keep.push(Box::new(applications));
        }
        Err(error) => log::warn!("no application list: {error}"),
    }
    keep.push(Box::new(list.clone()));

    // The text field.
    let field = rect(
        &root,
        Rect::new(408.0, 96.0, 528.0, 48.0),
        palette.surface_container_high,
        8.0,
    );
    let input = TextInput::new();
    input.item.x.set(12.0);
    input.item.y.set(8.0);
    input.item.width.set(504.0);
    input.item.height.set(32.0);
    input.font_size.set(18.0);
    input.color.set(color(palette.on_surface));
    input.selection_color.set(color(palette.primary));
    input.selected_text_color.set(color(palette.on_primary));
    input.placeholder_text.set("Type here".into());
    input
        .placeholder_color
        .set(color(palette.on_surface_variant));
    input.vertical_alignment.set(VAlign::Center);
    input.item.accessible().name.set("Text field".into());
    field.add_child(&input.item);
    keep.push(Box::new(
        input.text.on_change(|t| log::info!("text: {t:?}")),
    ));
    keep.push(Box::new(
        input
            .selected_text
            .on_change(|s| log::info!("selection: {s:?}")),
    ));
    {
        let window = window.window().clone();
        keep.push(Box::new(input.item.active_focus().on_change(move |f| {
            log::info!("text field focus {f} (window active {})", window.active());
        })));
    }

    // The colours.
    let seed_image = Image::with_source(ImageSource::Bytes(seed));
    seed_image.x.set(408.0);
    seed_image.y.set(164.0);
    seed_image.width.set(64.0);
    seed_image.height.set(64.0);
    seed_image.source_size.set(Some(Size::new(64.0, 64.0)));
    seed_image.accessible().name.set("Seed image".into());
    root.add_child(&seed_image);
    for (i, fill) in [
        palette.primary,
        palette.secondary,
        palette.tertiary,
        palette.primary_container,
        palette.secondary_container,
    ]
    .into_iter()
    .enumerate()
    {
        rect(
            &root,
            Rect::new(488.0 + i as f32 * 56.0, 172.0, 48.0, 48.0),
            fill,
            8.0,
        );
    }

    // The popup button.
    let (popup_button, popup_tap) = button(
        &root,
        Rect::new(408.0, 248.0, 160.0, 44.0),
        "Open popup",
        palette.primary,
        palette.on_primary,
    );
    let popup: Rc<RefCell<Option<PopupWindow>>> = Rc::default();
    {
        let (popup, parent) = (popup.clone(), window.window().clone());
        let anchor = popup_button.geometry();
        keep.push(Box::new(popup_tap.tapped.connect(move |_| {
            if popup.borrow().as_ref().is_some_and(|p| !p.is_closed()) {
                return;
            }
            log::info!("popup: opening");
            let opened = match PopupWindow::new(
                &parent,
                PopupOptions {
                    anchor_rect: anchor,
                    anchor: PopupEdge::BottomLeft,
                    gravity: PopupEdge::BottomRight,
                    offset: Point::new(0.0, POPUP_GAP),
                    size: POPUP_SIZE,
                    grab: true,
                    ..PopupOptions::default()
                },
            ) {
                Ok(opened) => opened,
                Err(error) => {
                    log::warn!("popup: {error}");
                    return;
                }
            };
            opened.color().set(color(palette.primary_container));
            let text = label(
                &opened.content_item(),
                Rect::new(16.0, 16.0, 208.0, 28.0),
                "Popup",
                palette.on_primary_container,
                18.0,
            );
            text.accessible().name.set("Popup".into());
            opened
                .dismissed()
                .connect(|_| log::info!("popup: dismissed"))
                .detach();
            let mapped = Rc::new(Cell::new(false));
            opened
                .on_frame(move |window, _| {
                    if !mapped.replace(true) {
                        log::info!("popup: mapped at {:?}", window.size());
                    }
                })
                .detach();
            *popup.borrow_mut() = Some(opened);
        })));
    }
    keep.push(Box::new(popup_tap));
    keep.push(Box::new(popup));

    // Motion: a spring Behavior and a tween Behavior.
    let (_, animate_tap) = button(
        &root,
        Rect::new(584.0, 248.0, 160.0, 44.0),
        "Animate",
        palette.secondary_container,
        palette.on_secondary_container,
    );
    let track = rect(
        &root,
        Rect::new(408.0, 316.0, 528.0, 56.0),
        palette.surface_container_low,
        28.0,
    );
    let ball = rect(
        &track,
        Rect::new(BALL_FROM, 8.0, 40.0, 40.0),
        palette.tertiary,
        20.0,
    );
    let ball_behavior = ball.x.behavior(Anim::spring(BALL_STIFFNESS, BALL_DAMPING));
    let bar_track = rect(
        &root,
        Rect::new(408.0, 392.0, 528.0, 16.0),
        palette.surface_container_highest,
        8.0,
    );
    let bar = rect(
        &bar_track,
        Rect::new(0.0, 0.0, BAR_FROM, 16.0),
        palette.primary,
        8.0,
    );
    let bar_behavior = bar.width.behavior(Anim::duration_ms(BAR_DURATION_MS));
    {
        let (ball, bar) = (ball.clone(), bar.clone());
        let on = Cell::new(false);
        keep.push(Box::new(animate_tap.tapped.connect(move |_| {
            let now = !on.get();
            on.set(now);
            log::info!("motion: animate {}", if now { "out" } else { "back" });
            ball.x.set(if now { BALL_TO } else { BALL_FROM });
            bar.width.set(if now { BAR_TO } else { BAR_FROM });
        })));
    }
    {
        // One line per change of either value (animation ticks run in one
        // batch, so once per frame), stamped with the window's clock.
        let (ball_x, bar_width, clock) = (ball.x.clone(), bar.width.clone(), window.clock());
        keep.push(Box::new(effect(move || {
            let (x, width) = (ball_x.get(), bar_width.get());
            log::info!(
                "motion: t={:.1}ms ball_x={x:.2} bar_width={width:.2}",
                clock.now().as_secs_f64() * 1000.0
            );
        })));
    }
    {
        let animating = ball_behavior.animating.clone();
        keep.push(Box::new(animating.on_change(|a| {
            log::info!("motion: spring animating {a}");
        })));
        keep.push(Box::new(bar_behavior.animating.on_change(|a| {
            log::info!("motion: tween animating {a}");
        })));
    }
    keep.push(Box::new(animate_tap));
    keep.push(Box::new(ball_behavior));
    keep.push(Box::new(bar_behavior));

    // The status line.
    let status = label(
        &root,
        Rect::new(408.0, 428.0, 528.0, 140.0),
        "",
        palette.on_surface_variant,
        14.0,
    );
    status.vertical_alignment.set(VAlign::Top);
    status.wrap_mode.set(Wrap::Word);
    status.elide.set(Elide::None);
    {
        let (count, active, window) = (app_count, active_workspace, window.window().clone());
        let source = hex(palette.source);
        status.text.bind(move || {
            format!(
                "{} applications · workspace {} · scale {} · seed {source}",
                count.get(),
                active.get(),
                untracked(|| window.scale()),
            )
        });
    }

    // Frames and configuration in the log.
    {
        let frames = Cell::new(0u64);
        keep.push(Box::new(window.on_frame(move |window, time| {
            frames.set(frames.get() + 1);
            if frames.get() == 1 {
                log::info!(
                    "configured: {}x{} at scale {} on {}",
                    window.size().width,
                    window.size().height,
                    window.scale(),
                    window
                        .screen()
                        .map(|s| s.name())
                        .unwrap_or_else(|| "?".into())
                );
            }
            log::debug!("frame {} (target {:?})", frames.get(), time.target);
        })));
    }
    keep.push(Box::new(window.on_input(|_, event| {
        log::debug!("input: {event:?}");
    })));
    log::info!("scheme: {}", palette.describe());
    Ok(Gallery {
        window,
        input,
        _keep: keep,
    })
}
