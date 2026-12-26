//! HyperTK, no upstream counterpart: pointer handlers on items (QML's
//! pointer handlers on Android's dispatch). Group B (tk-interaction).
//!
//! # Dispatch
//!
//! Each window runs one `hypertk_input::dispatch::Dispatcher<ItemId>` over
//! its item tree (`crate::dispatch`). The tree answers:
//! - `children`: the item's children in paint order;
//! - `accepts(item, point)`: the item is effectively visible and enabled,
//!   and the point is inside every clipping ancestor (and the item itself
//!   when it clips). The item's own rectangle does not gate its children
//!   (QML: children may lie outside a zero-size parent);
//! - `handle(item, event)`: the item's enabled handlers whose
//!   `accepted_devices` contain the event's device, in attachment order,
//!   get the event through [`Handler::handle`]; for `Down` (and
//!   `ButtonPress` with no target, `HoverEnter`) the item takes the
//!   gesture when the point is inside the item (`Item::contains`) and at
//!   least one handler answered [`Response::Take`]; later events of the
//!   gesture go to the handlers that took it;
//! - `intercept(item, event)`: an ancestor's handlers' [`Handler::intercept`]
//!   (a `DragHandler` past its threshold, a `Flickable` past the touch
//!   slop) steal the gesture: the old target's handlers get `cancel`;
//! - `observe(event)`: passive handlers ([`Handler::is_passive`]: hover,
//!   non-exclusive point handlers) of every item under the point see every
//!   event without taking it.
//!
//! Within one item, when a handler starts an exclusive gesture
//! ([`Response::Exclusive`], e.g. a drag past its threshold), the item's
//! other handlers that took the gesture get `cancel` (QML: an exclusive
//! grab cancels the passive ones).
//!
//! Scroll events go to the topmost, deepest item under the pointer whose
//! handlers accept the device and answer `Take` (wheel handlers,
//! flickables); hover events update every hover handler (see
//! [`HoverHandler`]); gestures (`InputEvent::Gesture`) are not dispatched
//! to items in batch 2 (they reach `Window::on_input`).
//!
//! A `Cancel` is never passed to [`Handler::handle`]: the handlers of the
//! gesture get [`Handler::cancel`] instead.
//!
//! Positions handed to handlers are in the handler's item coordinates
//! ([`PointerEvent::position`]); the raw event stays in window coordinates.
//! Timeouts (long press, tap confirmation) use one `hypertk_core::Timer`
//! per window armed at the earliest [`Handler::deadline`].
//!
//! Every handler is attached to one item by its constructor and lives with
//! it (destroying the item drops its handlers; [`Handlers::remove`] removes
//! one). All signals are emitted inside the window's input batch.
//!
//! The values of `hypertk_input::ViewConfiguration` come from the window's
//! dp (`Window::dp`): `ViewConfiguration::new(window.dp)`.

use std::cell::RefCell;
use std::rc::Rc;
use std::time::Duration;

use hypertk_core::geom::Point;
use hypertk_input::detectors::{Detector, DragAxis, DragDetector, Gesture, TapDetector};
use hypertk_input::{
    Button, Buttons, CursorShape, DeviceClass, DeviceSet, Modifiers, MotionAction, MotionEvent,
    PointerCoords,
};

use crate::dispatch::{config_for, request_exclusive};
use crate::item::Item;
use crate::reactive::{Memo, Prop, Signal};

#[cfg(test)]
mod tests;

/// A pointer event as a handler sees it.
pub struct PointerEvent<'a> {
    /// The event (window coordinates).
    pub motion: &'a MotionEvent,
    /// The handler's item.
    pub item: &'a Item,
    /// The action pointer's position in item coordinates.
    pub position: Point,
    /// Every pointer of the event in item coordinates (same order as
    /// `motion.pointers`).
    pub pointers: Vec<PointerCoords>,
}

/// A handler's answer to an event.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Response {
    /// Not interested.
    Ignore,
    /// Wants the gesture (on `Down`), or consumes the event.
    Take,
    /// Takes the gesture exclusively from now on: the item's other
    /// handlers are cancelled, and the dispatcher's
    /// `request_disallow_intercept` is set for the item (no ancestor may
    /// steal it, QML's `grabPermissions: CanTakeOverFromAnything` and
    /// MouseArea's `preventStealing`).
    Exclusive,
}

/// A pointer handler. Implemented by the handlers of this module and by
/// custom elements (`TextInput`); attach with [`Handlers::add`].
pub trait Handler: 'static {
    /// The devices it reacts to (untracked read).
    fn devices(&self) -> DeviceSet;
    /// Whether it is enabled (untracked read).
    fn is_enabled(&self) -> bool;
    /// An event of a gesture targeting its item, or a `Down` that may start
    /// one.
    fn handle(&self, event: &PointerEvent<'_>) -> Response;
    /// Whether to steal the gesture from a descendant (see the module
    /// documentation).
    fn intercept(&self, event: &PointerEvent<'_>) -> bool {
        let _ = event;
        false
    }
    /// The gesture was taken away or the window lost the pointer.
    fn cancel(&self);
    /// A passive handler only observes (see the module documentation).
    fn is_passive(&self) -> bool {
        false
    }
    /// The next time it needs `on_time` (monotonic, on the compositor's
    /// clock of `MotionEvent::time`).
    fn deadline(&self) -> Option<Duration> {
        None
    }
    /// Called at or after `deadline`.
    fn on_time(&self, now: Duration) {
        let _ = now;
    }
    /// The cursor it asks for while it hovers its item (hover handlers).
    fn cursor_shape(&self) -> Option<CursorShape> {
        None
    }
}

/// The handlers of an item (`item.handlers()`).
pub struct Handlers<'a> {
    item: &'a Item,
}

impl Handlers<'_> {
    /// Attaches a handler (after the existing ones).
    pub fn add(&self, handler: Rc<dyn Handler>) {
        self.item.interaction.handlers.borrow_mut().push(handler);
    }

    /// Detaches a handler (compared by address).
    pub fn remove(&self, handler: &Rc<dyn Handler>) {
        let removed: Vec<Rc<dyn Handler>> = {
            let mut handlers = self.item.interaction.handlers.borrow_mut();
            let (gone, kept) = std::mem::take(&mut *handlers)
                .into_iter()
                .partition(|h| same_handler(h, handler));
            *handlers = kept;
            gone
        };
        if removed.is_empty() {
            return;
        }
        // A removed handler that took the current gesture is cancelled.
        let in_gesture = {
            let mut gesture = self.item.interaction.gesture.borrow_mut();
            let before = gesture.len();
            gesture.retain(|h| !same_handler(h, handler));
            before != gesture.len()
        };
        if in_gesture {
            handler.cancel();
        }
    }

    /// The number of handlers.
    pub fn len(&self) -> usize {
        self.item.interaction.handlers.borrow().len()
    }

    /// Whether there are none.
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
}

/// Whether two handler handles are the same handler.
pub(crate) fn same_handler(a: &Rc<dyn Handler>, b: &Rc<dyn Handler>) -> bool {
    std::ptr::addr_eq(Rc::as_ptr(a), Rc::as_ptr(b))
}

impl Item {
    /// The item's pointer handlers.
    pub fn handlers(&self) -> Handlers<'_> {
        Handlers { item: self }
    }
}

/// The event with its pointers in the handler's item coordinates.
fn local_event(event: &PointerEvent<'_>) -> MotionEvent {
    let mut local = event.motion.clone();
    local.pointers = event.pointers.clone();
    local
}

/// The button a press is made with: the action button for mice and
/// touchpads, `Primary` for touch and styluses (as the detectors do).
fn press_button(event: &MotionEvent) -> Button {
    if DeviceSet::POINTER.contains(event.device) {
        event.action_button.unwrap_or(Button::Primary)
    } else {
        Button::Primary
    }
}

/// `Buttons` holding only `Primary`.
fn primary_buttons() -> Buttons {
    Buttons::default().with(Button::Primary)
}

/// Whether `button` is accepted by `buttons` (`Other` buttons have no bit
/// and are never accepted).
fn accepts_button(buttons: Buttons, button: Button) -> bool {
    buttons.contains(button)
}

fn distance(a: Point, b: Point) -> f32 {
    (a - b).length()
}

/// When a tap counts (QML `TapHandler.gesturePolicy`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum GesturePolicy {
    /// A tap is a press and release that moved less than the drag
    /// threshold; moving more cancels it (QML's default).
    #[default]
    DragThreshold,
    /// The press is kept while inside the item; leaving it cancels.
    WithinBounds,
    /// A tap if released inside the item, however far it moved (and it
    /// keeps the gesture exclusively).
    ReleaseWithinBounds,
}

/// A tap (QML `TapHandler.tapped(eventPoint, button)`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct TapEvent {
    /// Where, in item coordinates.
    pub position: Point,
    /// The button (`Primary` for touch and the stylus tip).
    pub button: Button,
    /// The device.
    pub device: DeviceClass,
    /// 1 for a single tap, 2 for a double tap, ... (QML `tapCount`).
    pub count: u32,
    /// The modifiers.
    pub modifiers: Modifiers,
}

/// The press a [`TapHandler`] follows.
#[derive(Clone, Copy, Debug)]
struct TapPress {
    position: Point,
    last: Point,
    button: Button,
    device: DeviceClass,
    modifiers: Modifiers,
    count: u32,
    long_pressed: bool,
}

/// The last tap (for counting double taps).
#[derive(Clone, Copy, Debug)]
struct LastTap {
    up_time: Duration,
    down: Point,
    count: u32,
}

#[derive(Default)]
struct TapState {
    detector: Option<TapDetector>,
    press: Option<TapPress>,
    last_tap: Option<LastTap>,
}

/// What a tap handler emits after its state was updated.
enum TapAction {
    LongPressed(TapEvent),
    Tapped(TapEvent),
    Canceled,
    Released,
}

/// The props of a [`TapHandler`].
pub struct TapHandlerData {
    /// The item it is attached to.
    pub item: crate::item::WeakItem,
    /// Enabled (default true).
    pub enabled: Prop<bool>,
    /// Devices (default all).
    pub accepted_devices: Prop<DeviceSet>,
    /// Buttons (default `Primary`).
    pub accepted_buttons: Prop<Buttons>,
    /// Gesture policy.
    pub gesture_policy: Prop<GesturePolicy>,
    /// Long-press time (default `ViewConfiguration::long_press_timeout`,
    /// 400 ms).
    pub long_press_threshold: Prop<Option<Duration>>,
    /// Pressed (read-only; QML `pressed`: from the accepted press until
    /// release or cancel, immediately also for touch; hyper-shell's
    /// `PressTracker` adds Android's tap-timeout delay itself).
    pub pressed: Memo<bool>,
    /// The press position in item coordinates (read-only).
    pub point: Memo<Point>,
    /// A tap.
    pub tapped: Signal<TapEvent>,
    /// The second tap of a double tap (also emitted as `tapped` with
    /// count 2).
    pub double_tapped: Signal<TapEvent>,
    /// A long press (the following release is no tap).
    pub long_pressed: Signal<TapEvent>,
    /// The press was cancelled.
    pub canceled: Signal<()>,
    pressed_prop: Prop<bool>,
    point_prop: Prop<Point>,
    state: RefCell<TapState>,
}

handler_handle! {
    /// Taps, double taps and long presses (QML `TapHandler`), on
    /// `hypertk_input::detectors::TapDetector`.
    ///
    /// A double tap follows Android's `GestureDetector.isConsideredDoubleTap`:
    /// the second press comes between `DOUBLE_TAP_MIN_TIME` (40 ms) and
    /// `DOUBLE_TAP_TIMEOUT` (300 ms) after the first release and within
    /// `DOUBLE_TAP_SLOP` of the first press; every tap is reported at once
    /// (QML), the second one with count 2.
    TapHandler => TapHandlerData
}

impl TapHandler {
    /// Attaches a tap handler to `item`.
    pub fn new(item: &Item) -> TapHandler {
        let pressed_prop = Prop::new(false);
        let point_prop = Prop::new(Point::ZERO);
        let data = Rc::new(TapHandlerData {
            item: item.downgrade(),
            enabled: Prop::new(true),
            accepted_devices: Prop::new(DeviceSet::ALL),
            accepted_buttons: Prop::new(primary_buttons()),
            gesture_policy: Prop::new(GesturePolicy::default()),
            long_press_threshold: Prop::new(None),
            pressed: pressed_prop.read_only(),
            point: point_prop.read_only(),
            tapped: Signal::new(),
            double_tapped: Signal::new(),
            long_pressed: Signal::new(),
            canceled: Signal::new(),
            pressed_prop,
            point_prop,
            state: RefCell::new(TapState::default()),
        });
        item.handlers().add(data.clone());
        item.interaction
            .taps
            .borrow_mut()
            .push(Rc::downgrade(&data));
        TapHandler(data)
    }
}

impl TapHandlerData {
    fn on_down(&self, event: &PointerEvent<'_>) -> Response {
        let motion = event.motion;
        if !self.enabled.get_untracked()
            || !self
                .accepted_devices
                .get_untracked()
                .contains(motion.device)
        {
            return Response::Ignore;
        }
        let button = press_button(motion);
        if !accepts_button(self.accepted_buttons.get_untracked(), button) {
            return Response::Ignore;
        }
        let mut config = config_for(event.item);
        if let Some(threshold) = self.long_press_threshold.get_untracked() {
            config.long_press_timeout = threshold;
        }
        let mut detector = TapDetector::new(config);
        detector.devices = DeviceSet::ALL;
        detector.buttons = vec![button];
        detector.double_tap = false;
        detector.long_press = true;
        let mut out = Vec::new();
        detector.on_motion(&local_event(event), &mut out);
        let position = event.position;
        {
            let mut state = self.state.borrow_mut();
            let count = match state.last_tap {
                Some(last) => {
                    let since = motion.time.saturating_sub(last.up_time);
                    if since >= config.double_tap_min_time
                        && since <= config.double_tap_timeout
                        && distance(last.down, position) < config.double_tap_slop
                    {
                        last.count + 1
                    } else {
                        1
                    }
                }
                None => 1,
            };
            state.detector = Some(detector);
            state.press = Some(TapPress {
                position,
                last: position,
                button,
                device: motion.device,
                modifiers: motion.modifiers,
                count,
                long_pressed: false,
            });
        }
        self.point_prop.set(position);
        self.pressed_prop.set(true);
        match self.gesture_policy.get_untracked() {
            GesturePolicy::ReleaseWithinBounds => Response::Exclusive,
            _ => Response::Take,
        }
    }

    /// Feeds an event other than `Down`; returns the actions and whether
    /// the press is still followed.
    fn on_event(&self, event: &PointerEvent<'_>) -> (Vec<TapAction>, bool) {
        let motion = event.motion;
        let policy = self.gesture_policy.get_untracked();
        let mut actions = Vec::new();
        let mut out = Vec::new();
        let mut state = self.state.borrow_mut();
        let Some(mut press) = state.press else {
            return (actions, false);
        };
        if let Some(detector) = state.detector.as_mut() {
            detector.on_motion(&local_event(event), &mut out);
        }
        press.last = event.position;
        let mut tap_gesture = false;
        let mut moved_away = false;
        for gesture in out {
            match gesture {
                Gesture::LongPress { position, device } if !press.long_pressed => {
                    press.long_pressed = true;
                    actions.push(TapAction::LongPressed(TapEvent {
                        position,
                        button: press.button,
                        device,
                        count: 1,
                        modifiers: press.modifiers,
                    }));
                }
                Gesture::Released {
                    cancelled: false, ..
                } => moved_away = true,
                Gesture::Tap { .. } => tap_gesture = true,
                _ => {}
            }
        }
        match motion.action {
            MotionAction::Up => {
                let inside = event.item.contains(event.position);
                let tapped = !press.long_pressed
                    && match policy {
                        GesturePolicy::DragThreshold => tap_gesture,
                        GesturePolicy::WithinBounds | GesturePolicy::ReleaseWithinBounds => inside,
                    };
                state.press = None;
                state.detector = None;
                if tapped {
                    state.last_tap = Some(LastTap {
                        up_time: motion.time,
                        down: press.position,
                        count: press.count,
                    });
                    actions.push(TapAction::Tapped(TapEvent {
                        position: event.position,
                        button: press.button,
                        device: press.device,
                        count: press.count,
                        modifiers: press.modifiers,
                    }));
                } else {
                    state.last_tap = None;
                }
                actions.push(TapAction::Released);
                (actions, true)
            }
            _ => {
                let cancel = !press.long_pressed
                    && match policy {
                        GesturePolicy::DragThreshold => moved_away,
                        GesturePolicy::WithinBounds => !event.item.contains(event.position),
                        GesturePolicy::ReleaseWithinBounds => false,
                    };
                if cancel {
                    state.press = None;
                    state.detector = None;
                    state.last_tap = None;
                    actions.push(TapAction::Canceled);
                    (actions, false)
                } else {
                    state.press = Some(press);
                    (actions, true)
                }
            }
        }
    }

    /// Performs actions (no borrow held).
    fn perform(&self, actions: Vec<TapAction>) {
        for action in actions {
            match action {
                TapAction::LongPressed(tap) => self.long_pressed.emit(tap),
                TapAction::Tapped(tap) => {
                    self.tapped.emit(tap);
                    if tap.count == 2 {
                        self.double_tapped.emit(tap);
                    }
                }
                TapAction::Canceled => {
                    self.pressed_prop.set(false);
                    self.canceled.emit(());
                }
                TapAction::Released => self.pressed_prop.set(false),
            }
        }
    }
}

impl Handler for TapHandlerData {
    fn devices(&self) -> DeviceSet {
        self.accepted_devices.get_untracked()
    }

    fn is_enabled(&self) -> bool {
        self.enabled.get_untracked()
    }

    fn handle(&self, event: &PointerEvent<'_>) -> Response {
        if event.motion.action == MotionAction::Down {
            return self.on_down(event);
        }
        if !matches!(
            event.motion.action,
            MotionAction::Move
                | MotionAction::PointerDown
                | MotionAction::PointerUp
                | MotionAction::Up
                | MotionAction::ButtonPress
                | MotionAction::ButtonRelease
        ) {
            return Response::Ignore;
        }
        let (actions, following) = self.on_event(event);
        if following && event.motion.action != MotionAction::Up {
            self.point_prop.set(event.position);
        }
        self.perform(actions);
        match (following, self.gesture_policy.get_untracked()) {
            (false, _) => Response::Ignore,
            (true, GesturePolicy::ReleaseWithinBounds) => Response::Exclusive,
            (true, _) => Response::Take,
        }
    }

    fn cancel(&self) {
        let was_pressed = {
            let mut state = self.state.borrow_mut();
            state.detector = None;
            state.press.take().is_some()
        };
        if was_pressed {
            self.perform(vec![TapAction::Canceled]);
        }
    }

    fn deadline(&self) -> Option<Duration> {
        let state = self.state.borrow();
        state.press?;
        state.detector.as_ref().and_then(|d| d.next_deadline())
    }

    fn on_time(&self, now: Duration) {
        let mut actions = Vec::new();
        {
            let mut state = self.state.borrow_mut();
            let Some(mut press) = state.press else {
                return;
            };
            let mut out = Vec::new();
            if let Some(detector) = state.detector.as_mut() {
                detector.on_time(now, &mut out);
            }
            for gesture in out {
                if let Gesture::LongPress { position, device } = gesture
                    && !press.long_pressed
                {
                    press.long_pressed = true;
                    actions.push(TapAction::LongPressed(TapEvent {
                        position,
                        button: press.button,
                        device,
                        count: 1,
                        modifiers: press.modifiers,
                    }));
                }
            }
            state.press = Some(press);
        }
        self.perform(actions);
    }
}

/// One axis of a drag (QML `DragHandler.xAxis`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct DragAxisConfig {
    /// Whether the drag moves along it.
    pub enabled: bool,
    /// The smallest target position.
    pub minimum: f32,
    /// The largest target position.
    pub maximum: f32,
}

impl Default for DragAxisConfig {
    fn default() -> Self {
        DragAxisConfig {
            enabled: true,
            minimum: f32::MIN,
            maximum: f32::MAX,
        }
    }
}

#[derive(Default)]
struct DragState {
    detector: Option<DragDetector>,
    /// The item whose coordinates the drag is measured in (the target's
    /// parent); `None`: window coordinates.
    space: Option<crate::item::WeakItem>,
    target: Option<crate::item::WeakItem>,
    press_target: Point,
    active: bool,
    activation_total: Option<Point>,
}

/// What a drag handler applies after its state was updated.
#[derive(Default)]
struct DragUpdate {
    started: bool,
    ended: bool,
    translation: Option<Point>,
    active_translation: Option<Point>,
    target_position: Option<(crate::item::WeakItem, Point)>,
    velocity: Option<Point>,
}

/// The props of a [`DragHandler`].
pub struct DragHandlerData {
    /// The item it is attached to.
    pub item: crate::item::WeakItem,
    /// Enabled (default true).
    pub enabled: Prop<bool>,
    /// Devices (default all).
    pub accepted_devices: Prop<DeviceSet>,
    /// Buttons (default `Primary`).
    pub accepted_buttons: Prop<Buttons>,
    /// The item it moves (`x`/`y` follow the drag within the axes' limits);
    /// default: the attached item; `None` moves nothing (only the
    /// translation props change).
    pub target: Prop<Option<crate::item::WeakItem>>,
    /// The horizontal axis.
    pub x_axis: Prop<DragAxisConfig>,
    /// The vertical axis.
    pub y_axis: Prop<DragAxisConfig>,
    /// The threshold (default: the device's slop from
    /// `ViewConfiguration`: touch slop for touch and stylus, pointer slop
    /// for mouse and touchpad).
    pub drag_threshold: Prop<Option<f32>>,
    /// Whether a drag is in progress (read-only).
    pub active: Memo<bool>,
    /// The translation since the press (read-only).
    pub translation: Memo<Point>,
    /// The translation since the drag became active (read-only).
    pub active_translation: Memo<Point>,
    /// The pointer position in item coordinates (read-only).
    pub centroid: Memo<Point>,
    /// The velocity at release in px/s (read-only; from
    /// `hypertk_input::velocity::VelocityTracker`).
    pub velocity: Memo<Point>,
    active_prop: Prop<bool>,
    translation_prop: Prop<Point>,
    active_translation_prop: Prop<Point>,
    centroid_prop: Prop<Point>,
    velocity_prop: Prop<Point>,
    state: RefCell<DragState>,
}

handler_handle! {
    /// Dragging (QML `DragHandler`), on
    /// `hypertk_input::detectors::DragDetector`. Past the threshold it
    /// answers `Exclusive`; as an ancestor it intercepts a descendant's
    /// gesture past the threshold along an enabled axis.
    ///
    /// The drag is measured in the target's parent's coordinates (window
    /// coordinates without a target), so moving the target does not feed
    /// back into the drag; the target is placed at its position at the
    /// press plus `active_translation` (it does not jump by the threshold
    /// when the drag starts), clamped to the axes' limits.
    DragHandler => DragHandlerData
}

impl DragHandler {
    /// Attaches a drag handler to `item` (target: `item`).
    pub fn new(item: &Item) -> DragHandler {
        let active_prop = Prop::new(false);
        let translation_prop = Prop::new(Point::ZERO);
        let active_translation_prop = Prop::new(Point::ZERO);
        let centroid_prop = Prop::new(Point::ZERO);
        let velocity_prop = Prop::new(Point::ZERO);
        let data = Rc::new(DragHandlerData {
            item: item.downgrade(),
            enabled: Prop::new(true),
            accepted_devices: Prop::new(DeviceSet::ALL),
            accepted_buttons: Prop::new(primary_buttons()),
            target: Prop::new(Some(item.downgrade())),
            x_axis: Prop::new(DragAxisConfig::default()),
            y_axis: Prop::new(DragAxisConfig::default()),
            drag_threshold: Prop::new(None),
            active: active_prop.read_only(),
            translation: translation_prop.read_only(),
            active_translation: active_translation_prop.read_only(),
            centroid: centroid_prop.read_only(),
            velocity: velocity_prop.read_only(),
            active_prop,
            translation_prop,
            active_translation_prop,
            centroid_prop,
            velocity_prop,
            state: RefCell::new(DragState::default()),
        });
        item.handlers().add(data.clone());
        DragHandler(data)
    }
}

impl DragHandlerData {
    /// The event in the drag's coordinate space.
    fn space_event(space: Option<&Item>, motion: &MotionEvent) -> MotionEvent {
        let mut mapped = motion.clone();
        if let Some(space) = space {
            for pointer in &mut mapped.pointers {
                pointer.position = space.map_from_item(pointer.position, None);
            }
        }
        mapped
    }

    fn on_down(&self, event: &PointerEvent<'_>) -> Response {
        let motion = event.motion;
        if !self.enabled.get_untracked()
            || !self
                .accepted_devices
                .get_untracked()
                .contains(motion.device)
            || !accepts_button(self.accepted_buttons.get_untracked(), press_button(motion))
        {
            return Response::Ignore;
        }
        let x_axis = self.x_axis.get_untracked();
        let y_axis = self.y_axis.get_untracked();
        let axis = match (x_axis.enabled, y_axis.enabled) {
            (true, true) => DragAxis::Both,
            (true, false) => DragAxis::X,
            (false, true) => DragAxis::Y,
            (false, false) => return Response::Ignore,
        };
        let mut detector = DragDetector::new(config_for(event.item));
        detector.devices = DeviceSet::ALL;
        detector.axis = axis;
        detector.threshold = self.drag_threshold.get_untracked();
        let target = self.target.get_untracked().and_then(|t| t.upgrade());
        let space = target.as_ref().and_then(|t| t.parent());
        let mut out = Vec::new();
        // A Down with a button other than Primary is not a drag for the
        // detector: give it a Primary press.
        let mut mapped = Self::space_event(space.as_ref(), motion);
        mapped.action_button = Some(Button::Primary);
        if !detector.on_motion(&mapped, &mut out) {
            return Response::Ignore;
        }
        let press_target = target.as_ref().map_or(Point::ZERO, |t| {
            Point::new(t.x.get_untracked(), t.y.get_untracked())
        });
        let was_active = {
            let mut state = self.state.borrow_mut();
            let was_active = state.active;
            *state = DragState {
                detector: Some(detector),
                space: space.as_ref().map(Item::downgrade),
                target: target.as_ref().map(Item::downgrade),
                press_target,
                active: false,
                activation_total: None,
            };
            was_active
        };
        if was_active {
            self.active_prop.set(false);
        }
        self.translation_prop.set(Point::ZERO);
        self.active_translation_prop.set(Point::ZERO);
        self.centroid_prop.set(event.position);
        Response::Take
    }

    /// Feeds an event other than `Down`; returns what to apply.
    fn on_event(&self, event: &PointerEvent<'_>) -> Option<DragUpdate> {
        let mut state = self.state.borrow_mut();
        let space = state.space.as_ref().and_then(|s| s.upgrade());
        let mapped = Self::space_event(space.as_ref(), event.motion);
        let mut out = Vec::new();
        state.detector.as_mut()?.on_motion(&mapped, &mut out);
        let x_axis = self.x_axis.get_untracked();
        let y_axis = self.y_axis.get_untracked();
        let mut update = DragUpdate::default();
        for gesture in out {
            match gesture {
                Gesture::DragStarted { .. } => {
                    state.active = true;
                    update.started = true;
                }
                Gesture::DragMoved { total, .. } => {
                    let activation = *state.activation_total.get_or_insert(total);
                    let active_translation = total - activation;
                    update.translation = Some(total);
                    update.active_translation = Some(active_translation);
                    if let Some(target) = &state.target {
                        let mut position = state.press_target + active_translation;
                        position.x = position.x.clamp(x_axis.minimum, x_axis.maximum);
                        position.y = position.y.clamp(y_axis.minimum, y_axis.maximum);
                        update.target_position = Some((target.clone(), position));
                    }
                }
                Gesture::DragEnded { velocity, .. } => {
                    update.velocity = Some(velocity);
                    update.ended = state.active;
                    state.active = false;
                }
                _ => {}
            }
        }
        if matches!(event.motion.action, MotionAction::Up) {
            state.detector = None;
            if state.active {
                state.active = false;
                update.ended = true;
            }
        }
        Some(update)
    }

    fn apply(&self, update: DragUpdate, centroid: Point) {
        self.centroid_prop.set(centroid);
        if update.started {
            self.active_prop.set(true);
        }
        if let Some(translation) = update.translation {
            self.translation_prop.set(translation);
        }
        if let Some(active_translation) = update.active_translation {
            self.active_translation_prop.set(active_translation);
        }
        if let Some((target, position)) = update.target_position
            && let Some(target) = target.upgrade()
        {
            let x_axis = self.x_axis.get_untracked();
            let y_axis = self.y_axis.get_untracked();
            if x_axis.enabled {
                target.x.set(position.x);
            }
            if y_axis.enabled {
                target.y.set(position.y);
            }
        }
        if let Some(velocity) = update.velocity {
            self.velocity_prop.set(velocity);
        }
        if update.ended {
            self.active_prop.set(false);
        }
    }

    fn is_active(&self) -> bool {
        self.state.borrow().active
    }
}

impl Handler for DragHandlerData {
    fn devices(&self) -> DeviceSet {
        self.accepted_devices.get_untracked()
    }

    fn is_enabled(&self) -> bool {
        self.enabled.get_untracked()
    }

    fn handle(&self, event: &PointerEvent<'_>) -> Response {
        match event.motion.action {
            MotionAction::Down => self.on_down(event),
            MotionAction::Move
            | MotionAction::PointerDown
            | MotionAction::PointerUp
            | MotionAction::Up => {
                let Some(update) = self.on_event(event) else {
                    return Response::Ignore;
                };
                let started = update.started;
                self.apply(update, event.position);
                if started {
                    Response::Exclusive
                } else {
                    Response::Take
                }
            }
            MotionAction::ButtonPress | MotionAction::ButtonRelease => {
                if self.state.borrow().detector.is_some() {
                    Response::Take
                } else {
                    Response::Ignore
                }
            }
            _ => Response::Ignore,
        }
    }

    fn intercept(&self, event: &PointerEvent<'_>) -> bool {
        match event.motion.action {
            MotionAction::Down => {
                self.on_down(event);
                false
            }
            MotionAction::Move | MotionAction::PointerDown | MotionAction::PointerUp => {
                let was_active = self.is_active();
                let Some(update) = self.on_event(event) else {
                    return false;
                };
                self.apply(update, event.position);
                was_active || self.is_active()
            }
            MotionAction::Up => {
                if let Some(update) = self.on_event(event) {
                    self.apply(update, event.position);
                }
                false
            }
            _ => false,
        }
    }

    fn cancel(&self) {
        let was_active = {
            let mut state = self.state.borrow_mut();
            state.detector = None;
            std::mem::replace(&mut state.active, false)
        };
        if was_active {
            self.velocity_prop.set(Point::ZERO);
            self.active_prop.set(false);
        }
    }
}

/// The props of a [`HoverHandler`].
pub struct HoverHandlerData {
    /// The item it is attached to.
    pub item: crate::item::WeakItem,
    /// Enabled (default true).
    pub enabled: Prop<bool>,
    /// Devices (default mouse, touchpad and stylus: hovering devices).
    pub accepted_devices: Prop<DeviceSet>,
    /// The cursor while hovered (QML `cursorShape`; `None`: no opinion).
    pub cursor_shape: Prop<Option<CursorShape>>,
    /// Hover blocks the hover of items under this one (QML `blocking`,
    /// default false).
    pub blocking: Prop<bool>,
    /// Hovered (read-only): a hovering pointer of an accepted device is
    /// inside the item, the item is effectively visible and enabled, and no
    /// item above it in paint order (not an ancestor) with a blocking hover
    /// handler contains the pointer.
    pub hovered: Memo<bool>,
    /// The pointer position in item coordinates (read-only).
    pub point: Memo<Point>,
    hovered_prop: Prop<bool>,
    point_prop: Prop<Point>,
}

handler_handle! {
    /// Hovering (QML `HoverHandler`); passive. The window's cursor is the
    /// `cursor_shape` of the topmost hovered handler that has one (else
    /// `CursorShape::Default`).
    HoverHandler => HoverHandlerData
}

impl HoverHandler {
    /// Attaches a hover handler to `item`.
    pub fn new(item: &Item) -> HoverHandler {
        let hovered_prop = Prop::new(false);
        let point_prop = Prop::new(Point::ZERO);
        let enabled = Prop::new(true);
        let hovered = {
            let raw = hovered_prop.clone();
            let enabled = enabled.clone();
            let weak = item.downgrade();
            Memo::new(move || {
                raw.get()
                    && enabled.get()
                    && weak
                        .upgrade()
                        .is_some_and(|item| item.effective_visible() && item.effective_enabled())
            })
        };
        let data = Rc::new(HoverHandlerData {
            item: item.downgrade(),
            enabled,
            accepted_devices: Prop::new(DeviceSet::POINTER | DeviceSet::of(DeviceClass::Stylus)),
            cursor_shape: Prop::new(None),
            blocking: Prop::new(false),
            hovered,
            point: point_prop.read_only(),
            hovered_prop,
            point_prop,
        });
        item.handlers().add(data.clone());
        item.interaction
            .hovers
            .borrow_mut()
            .push(Rc::downgrade(&data));
        HoverHandler(data)
    }
}

impl HoverHandlerData {
    /// Whether this handler blocks the hover of items under it (crate
    /// dispatch).
    pub(crate) fn blocks(&self) -> bool {
        self.blocking.get_untracked()
    }
}

impl Handler for HoverHandlerData {
    fn devices(&self) -> DeviceSet {
        self.accepted_devices.get_untracked()
    }

    fn is_enabled(&self) -> bool {
        self.enabled.get_untracked()
    }

    fn handle(&self, event: &PointerEvent<'_>) -> Response {
        match event.motion.action {
            MotionAction::HoverEnter | MotionAction::HoverMove => {
                self.point_prop.set(event.position);
                self.hovered_prop.set(true);
                Response::Take
            }
            MotionAction::HoverExit => {
                self.hovered_prop.set(false);
                Response::Take
            }
            _ => Response::Ignore,
        }
    }

    fn cancel(&self) {
        self.hovered_prop.set(false);
    }

    fn is_passive(&self) -> bool {
        true
    }

    fn cursor_shape(&self) -> Option<CursorShape> {
        self.cursor_shape.get_untracked()
    }
}

/// A wheel or touchpad scroll (QML `WheelEvent`).
///
/// Signs follow QML's `angleDelta`: positive y is a scroll away from the
/// user (up), positive x a scroll to the right, both after the natural
/// scrolling inversion is undone (`inverted` says it was on). Wayland's
/// axis values are positive down and right, so `angle_delta` is
/// `(value120.x, −value120.y)` and `pixel_delta` `(delta.x, −delta.y)`,
/// each negated again when `inverted`.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct WheelEvent {
    /// Pixel deltas (touchpads; wheels report the compositor's pixels too).
    pub pixel_delta: Point,
    /// Notches in 120ths (QML `angleDelta`: 120 per notch, positive away
    /// from the user / to the right after `inverted` is undone); zero for
    /// touchpads.
    pub angle_delta: (i32, i32),
    /// `Mouse` (wheel) or `TouchPad` (finger, continuous).
    pub device: DeviceClass,
    /// Natural scrolling (`axis_relative_direction` inverted).
    pub inverted: bool,
    /// The end of a touchpad scroll sequence (`axis_stop`).
    pub stop: bool,
    /// Pointer position in item coordinates.
    pub position: Point,
    /// Modifiers.
    pub modifiers: Modifiers,
}

/// The props of a [`WheelHandler`].
pub struct WheelHandlerData {
    /// The item it is attached to.
    pub item: crate::item::WeakItem,
    /// Enabled (default true).
    pub enabled: Prop<bool>,
    /// Devices (default mouse and touchpad).
    pub accepted_devices: Prop<DeviceSet>,
    /// Emitted per scroll frame.
    pub wheel: Signal<WheelEvent>,
}

handler_handle! {
    /// Wheel and touchpad scrolling (QML `WheelHandler`), on
    /// `hypertk_input::detectors::WheelDetector`; it takes scroll events of
    /// accepted devices.
    WheelHandler => WheelHandlerData
}

impl WheelHandler {
    /// Attaches a wheel handler to `item`.
    pub fn new(item: &Item) -> WheelHandler {
        let data = Rc::new(WheelHandlerData {
            item: item.downgrade(),
            enabled: Prop::new(true),
            accepted_devices: Prop::new(DeviceSet::POINTER),
            wheel: Signal::new(),
        });
        item.handlers().add(data.clone());
        WheelHandler(data)
    }
}

impl Handler for WheelHandlerData {
    fn devices(&self) -> DeviceSet {
        self.accepted_devices.get_untracked()
    }

    fn is_enabled(&self) -> bool {
        self.enabled.get_untracked()
    }

    fn handle(&self, event: &PointerEvent<'_>) -> Response {
        let motion = event.motion;
        if !self.enabled.get_untracked() {
            return Response::Ignore;
        }
        let mut detector = hypertk_input::detectors::WheelDetector {
            devices: self.accepted_devices.get_untracked(),
        };
        let mut out = Vec::new();
        if !detector.on_motion(motion, &mut out) {
            return Response::Ignore;
        }
        let Some(scroll) = motion.scroll else {
            return Response::Ignore;
        };
        if out.is_empty() && !scroll.stop {
            // A frame without movement.
            return Response::Take;
        }
        let sign = if scroll.inverted { -1 } else { 1 };
        let wheel = WheelEvent {
            pixel_delta: Point::new(scroll.delta.x, -scroll.delta.y) * sign as f32,
            angle_delta: (scroll.value120.0 * sign, -scroll.value120.1 * sign),
            device: motion.device,
            inverted: scroll.inverted,
            stop: scroll.stop,
            position: event.position,
            modifiers: motion.modifiers,
        };
        self.wheel.emit(wheel);
        Response::Take
    }

    fn cancel(&self) {}
}

/// A point of a [`PointHandler`].
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct PointEvent {
    /// Position in item coordinates.
    pub position: Point,
    /// Position in window coordinates.
    pub window_position: Point,
    /// Pressure 0..=1.
    pub pressure: f32,
    /// The device.
    pub device: DeviceClass,
    /// Buttons held.
    pub buttons: Buttons,
    /// The compositor's time.
    pub time: Duration,
}

/// The props of a [`PointHandler`].
pub struct PointHandlerData {
    /// The item it is attached to.
    pub item: crate::item::WeakItem,
    /// Enabled (default true).
    pub enabled: Prop<bool>,
    /// Devices (default all).
    pub accepted_devices: Prop<DeviceSet>,
    /// Buttons (default `Primary`).
    pub accepted_buttons: Prop<Buttons>,
    /// Take the pointer like a `MouseArea` (target of the gesture, never
    /// stolen: `Response::Exclusive` on press) instead of only observing
    /// (QML's PointHandler is passive; default false).
    pub exclusive: Prop<bool>,
    /// A pointer is pressed inside the item (read-only; QML `active`).
    pub active: Memo<bool>,
    /// The current point (read-only).
    pub point: Memo<Option<PointEvent>>,
    /// Pressed.
    pub pressed: Signal<PointEvent>,
    /// Moved while pressed.
    pub moved: Signal<PointEvent>,
    /// Released.
    pub released: Signal<PointEvent>,
    /// Cancelled.
    pub canceled: Signal<()>,
    active_prop: Prop<bool>,
    point_prop: Prop<Option<PointEvent>>,
}

handler_handle! {
    /// A pressed point (QML `PointHandler`; with `exclusive`, QML
    /// `MouseArea`'s press/move/release).
    PointHandler => PointHandlerData
}

impl PointHandler {
    /// Attaches a point handler to `item`.
    pub fn new(item: &Item) -> PointHandler {
        let active_prop = Prop::new(false);
        let point_prop = Prop::new(None);
        let data = Rc::new(PointHandlerData {
            item: item.downgrade(),
            enabled: Prop::new(true),
            accepted_devices: Prop::new(DeviceSet::ALL),
            accepted_buttons: Prop::new(primary_buttons()),
            exclusive: Prop::new(false),
            active: active_prop.read_only(),
            point: point_prop.read_only(),
            pressed: Signal::new(),
            moved: Signal::new(),
            released: Signal::new(),
            canceled: Signal::new(),
            active_prop,
            point_prop,
        });
        item.handlers().add(data.clone());
        PointHandler(data)
    }
}

impl PointHandlerData {
    fn point_event(event: &PointerEvent<'_>) -> PointEvent {
        let motion = event.motion;
        let index = match motion.action {
            MotionAction::PointerDown | MotionAction::PointerUp => motion.action_index,
            _ => 0,
        };
        let raw = motion.pointers.get(index).copied().unwrap_or_default();
        PointEvent {
            position: event.position,
            window_position: raw.position,
            pressure: raw.pressure,
            device: motion.device,
            buttons: motion.buttons,
            time: motion.time,
        }
    }
}

impl Handler for PointHandlerData {
    fn devices(&self) -> DeviceSet {
        self.accepted_devices.get_untracked()
    }

    fn is_enabled(&self) -> bool {
        self.enabled.get_untracked()
    }

    fn handle(&self, event: &PointerEvent<'_>) -> Response {
        let motion = event.motion;
        let exclusive = self.exclusive.get_untracked();
        let taken = if exclusive {
            Response::Exclusive
        } else {
            Response::Take
        };
        match motion.action {
            MotionAction::Down => {
                if !self.enabled.get_untracked()
                    || !self
                        .accepted_devices
                        .get_untracked()
                        .contains(motion.device)
                    || !accepts_button(self.accepted_buttons.get_untracked(), press_button(motion))
                {
                    return Response::Ignore;
                }
                let point = Self::point_event(event);
                self.point_prop.set(Some(point));
                self.active_prop.set(true);
                self.pressed.emit(point);
                taken
            }
            MotionAction::Move
            | MotionAction::PointerDown
            | MotionAction::PointerUp
            | MotionAction::ButtonPress
            | MotionAction::ButtonRelease => {
                if !self.active_prop.get_untracked() {
                    return Response::Ignore;
                }
                let point = Self::point_event(event);
                self.point_prop.set(Some(point));
                if motion.action == MotionAction::Move {
                    self.moved.emit(point);
                }
                Response::Take
            }
            MotionAction::Up => {
                if !self.active_prop.get_untracked() {
                    return Response::Ignore;
                }
                let point = Self::point_event(event);
                self.point_prop.set(Some(point));
                self.active_prop.set(false);
                self.released.emit(point);
                Response::Take
            }
            _ => Response::Ignore,
        }
    }

    fn cancel(&self) {
        if self.active_prop.get_untracked() {
            self.active_prop.set(false);
            self.canceled.emit(());
        }
    }

    fn is_passive(&self) -> bool {
        !self.exclusive.get_untracked()
    }
}

#[derive(Default)]
struct LongPressState {
    detector: Option<TapDetector>,
    pressed: bool,
    long_pressed: bool,
}

/// The props of a [`LongPressHandler`].
pub struct LongPressHandlerData {
    /// The item it is attached to.
    pub item: crate::item::WeakItem,
    /// Enabled (default true).
    pub enabled: Prop<bool>,
    /// Devices (default all).
    pub accepted_devices: Prop<DeviceSet>,
    /// The time (default `ViewConfiguration::long_press_timeout`, 400 ms).
    pub threshold: Prop<Option<Duration>>,
    /// Pressed and waiting (read-only).
    pub pressed: Memo<bool>,
    /// The long press happened (item coordinates). The gesture stays with
    /// the handler (`Exclusive`) until release.
    pub long_pressed: Signal<Point>,
    /// The press ended or moved past the touch slop before the threshold.
    pub canceled: Signal<()>,
    pressed_prop: Prop<bool>,
    state: RefCell<LongPressState>,
}

handler_handle! {
    /// A long press (Android's `GestureDetector.onLongPress`), on
    /// `hypertk_input::detectors::TapDetector` with `long_press`.
    LongPressHandler => LongPressHandlerData
}

impl LongPressHandler {
    /// Attaches a long-press handler to `item`.
    pub fn new(item: &Item) -> LongPressHandler {
        let pressed_prop = Prop::new(false);
        let data = Rc::new(LongPressHandlerData {
            item: item.downgrade(),
            enabled: Prop::new(true),
            accepted_devices: Prop::new(DeviceSet::ALL),
            threshold: Prop::new(None),
            pressed: pressed_prop.read_only(),
            long_pressed: Signal::new(),
            canceled: Signal::new(),
            pressed_prop,
            state: RefCell::new(LongPressState::default()),
        });
        item.handlers().add(data.clone());
        LongPressHandler(data)
    }
}

impl LongPressHandlerData {
    /// Processes detector output: `(long press position, cancelled)`.
    fn process(state: &mut LongPressState, out: Vec<Gesture>) -> (Option<Point>, bool) {
        let mut long_press = None;
        let mut cancelled = false;
        for gesture in out {
            match gesture {
                Gesture::LongPress { position, .. } if state.pressed && !state.long_pressed => {
                    state.long_pressed = true;
                    state.pressed = false;
                    long_press = Some(position);
                }
                Gesture::Released { .. } if state.pressed && !state.long_pressed => {
                    state.pressed = false;
                    state.detector = None;
                    cancelled = true;
                }
                _ => {}
            }
        }
        (long_press, cancelled)
    }

    fn perform(&self, long_press: Option<Point>, cancelled: bool) {
        if let Some(position) = long_press {
            self.pressed_prop.set(false);
            self.long_pressed.emit(position);
        }
        if cancelled {
            self.pressed_prop.set(false);
            self.canceled.emit(());
        }
    }
}

impl Handler for LongPressHandlerData {
    fn devices(&self) -> DeviceSet {
        self.accepted_devices.get_untracked()
    }

    fn is_enabled(&self) -> bool {
        self.enabled.get_untracked()
    }

    fn handle(&self, event: &PointerEvent<'_>) -> Response {
        let motion = event.motion;
        if motion.action == MotionAction::Down {
            if !self.enabled.get_untracked()
                || !self
                    .accepted_devices
                    .get_untracked()
                    .contains(motion.device)
                || press_button(motion) != Button::Primary
            {
                return Response::Ignore;
            }
            let mut config = config_for(event.item);
            if let Some(threshold) = self.threshold.get_untracked() {
                config.long_press_timeout = threshold;
            }
            let mut detector = TapDetector::new(config);
            detector.devices = DeviceSet::ALL;
            detector.long_press = true;
            let mut out = Vec::new();
            detector.on_motion(&local_event(event), &mut out);
            *self.state.borrow_mut() = LongPressState {
                detector: Some(detector),
                pressed: true,
                long_pressed: false,
            };
            self.pressed_prop.set(true);
            return Response::Take;
        }
        if !matches!(
            motion.action,
            MotionAction::Move
                | MotionAction::PointerDown
                | MotionAction::PointerUp
                | MotionAction::Up
                | MotionAction::ButtonPress
                | MotionAction::ButtonRelease
        ) {
            return Response::Ignore;
        }
        let (long_press, cancelled, response) = {
            let mut state = self.state.borrow_mut();
            let mut out = Vec::new();
            match state.detector.as_mut() {
                Some(detector) => {
                    detector.on_motion(&local_event(event), &mut out);
                }
                None => return Response::Ignore,
            }
            let (long_press, mut cancelled) = Self::process(&mut state, out);
            let response = if state.long_pressed {
                Response::Exclusive
            } else if state.pressed {
                Response::Take
            } else {
                Response::Ignore
            };
            if motion.action == MotionAction::Up {
                if state.pressed {
                    // Released before the threshold.
                    cancelled = true;
                }
                *state = LongPressState::default();
            }
            (long_press, cancelled, response)
        };
        self.perform(long_press, cancelled);
        if motion.action == MotionAction::Up {
            Response::Take
        } else {
            response
        }
    }

    fn cancel(&self) {
        let was_pressed = {
            let mut state = self.state.borrow_mut();
            let was = state.pressed;
            *state = LongPressState::default();
            was
        };
        if was_pressed {
            self.perform(None, true);
        }
    }

    fn deadline(&self) -> Option<Duration> {
        let state = self.state.borrow();
        if !state.pressed {
            return None;
        }
        state.detector.as_ref().and_then(|d| d.next_deadline())
    }

    fn on_time(&self, now: Duration) {
        let (long_press, cancelled) = {
            let mut state = self.state.borrow_mut();
            let mut out = Vec::new();
            match state.detector.as_mut() {
                Some(detector) => detector.on_time(now, &mut out),
                None => return,
            }
            Self::process(&mut state, out)
        };
        if long_press.is_some() {
            request_exclusive();
        }
        self.perform(long_press, cancelled);
    }
}
