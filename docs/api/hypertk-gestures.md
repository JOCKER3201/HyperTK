# `hypertk-gestures` (crates/gestures)

Gesture recognition for touchpads and touchscreens without a UI dependency
(ARCHITECTURE.md section 2, "The input stack and gestures"). Fleet 3 builds
and tests it on its own: nothing in the shell or in HyperWM uses it yet.
docs/API.md section 2 applies. This file is binding after the contract
phase; the stubs in `crates/gestures/src` carry the exact signatures.

## 1. Crate, layer, features, owners

- Layer A. Normal dependencies: none. Feature `toolkit` adds
  `hypertk-core` (for `hypertk_core::geom::Point`) and turns on the
  toolkit's motion-event model, the detectors and
  `VelocityTracker::add_movement` (section 2). Without the feature the
  crate depends on no HyperTK UI crate and on no HyperWM crate, so HyperWM
  can take it as a path dependency. It does not depend on
  `hypertk-libinput` (ARCHITECTURE.md section 3 planned that): each
  consumer adapts its own events to section 3's types, since HyperWM's
  input stack moves into HyperTK later and its types may change.
- `#![forbid(unsafe_code)]`, no I/O, no threads, no logging, no timers:
  pure state machines over events and explicit time. Every public type is
  `Send + Sync` (plain data).
- Files and owners in the build phase (whole files; nobody edits another
  owner's file; only the architect changes `Cargo.toml`):

| file | owner |
|---|---|
| `Cargo.toml`, `src/lib.rs`, `src/types.rs`, `src/input.rs` | architect-gestures (shared types, fixed) |
| `src/config.rs`, `src/velocity.rs`, `src/detectors.rs`, `src/motion.rs` | architect-gestures (moved, finished) |
| `src/touchpad.rs` (+ `src/touchpad/`), `src/router.rs`, `src/bindings.rs`, `tests/touchpad.rs`, `tests/router.rs`, `tests/fixtures/touchpad/` | gestures-touchpad |
| `src/touchscreen.rs` (+ `src/touchscreen/`), `src/navigation.rs`, `tests/touchscreen.rs`, `tests/navigation.rs`, `tests/fixtures/touchscreen/` | gestures-touchscreen |

  A build agent that needs a helper in another agent's file writes its own
  private copy. `src/lib.rs` already declares every module and re-export
  below; a private submodule goes in the owner's directory (`mod x;` inside
  its own file). Each removes its files' `#![allow(...)] // contract stub`
  line once implemented.

## 2. The move from `hypertk-input` (done in the contract phase)

`velocity.rs` (with its 4 unit tests), `detectors.rs` and `config.rs`
moved from `crates/input/src` to `crates/gestures/src`; the motion types
moved from `crates/input/src/events.rs` to `crates/gestures/src/motion.rs`.
`hypertk-input` depends on `hypertk-gestures` with `features =
["toolkit"]` and re-exports them, so its public API keeps every path and
name:

```rust
// crates/input/src/lib.rs
pub use hypertk_gestures::{config, detectors, velocity};
// crates/input/src/events.rs (re-exported from the crate root as before)
pub use hypertk_gestures::motion::{
    Button, Buttons, DeviceClass, DeviceSet, MotionAction, MotionInput, PointerCoords, Scroll,
    ScrollSource,
};
impl MotionInput for MotionEvent { /* field getters */ }
```

`MotionEvent` (it holds a `wl_surface` `Proxy`), `Modifiers`, `KeyEvent`,
`KeyState`, `GestureEvent` and `InputEvent` stay in `hypertk-input`. The
one change of form: the moved code reads events through the trait
`hypertk_gestures::motion::MotionInput` (getters `action`, `action_index`,
`device`, `time`, `down_time`, `pointers`, `action_button`, `scroll`, and
provided `position`, `find_pointer`, `action_pointer_id` that mirror
`MotionEvent`'s inherent methods):

- `Detector::on_motion(&mut self, event: &dyn MotionInput, out: &mut
  Vec<Gesture>) -> bool` (was `&MotionEvent`);
- `VelocityTracker::add_movement<E: MotionInput + ?Sized>(&mut self, event:
  &E)` (feature `toolkit`).

Every caller compiles unchanged (`&MotionEvent` coerces); no type outside
`hypertk-input` implemented `Detector`. Without `toolkit`, `motion` has
`DeviceClass`, `DeviceSet`, `Button`, `Buttons` and `MotionAction`;
`config` and `velocity` (`new`, `add_point`, `velocity`, `clear`) are
always built. The recognisers below use `VelocityTracker` (`Strategy::Lsq2`)
through `add_point`.

## 3. Input types (`src/input.rs`, `src/types.rs`)

- `Vec2 { x: f64, y: f64 }` (ops `+ - += -= * f64 -`, `length`, `dot`,
  `ZERO`). Touchscreens: the output's logical pixels, origin top left, y
  down. Touchpads: libinput's normalized units.
- `OutputInfo { size: Vec2, px_per_dp: f64 }` (`px(dp)`, `dp(px)`): the
  output a touchscreen is mapped to, after its transform. Every touchscreen
  threshold is in dp and scaled by `px_per_dp` (this settles NEXT-CHANGES
  entry 21's `plumbing-compositor-px-vs-shell-dp`).
- `TouchEvent::{Down { time, slot, position }, Motion { time, slot,
  position }, Up { time, slot }, Cancel { time, slot }, Frame { time }}`:
  per seat slot, times on the events' monotonic clock (libinput's
  microseconds as `Duration`). `Up` has no position (the last motion's
  counts). Multi-finger state is evaluated at `Frame`; a source without
  frames sends one after every event.
- `TouchpadEvent::{SwipeBegin, SwipeUpdate { delta, unaccelerated },
  SwipeEnd { cancelled }, PinchBegin, PinchUpdate { delta, unaccelerated,
  scale, angle_delta }, PinchEnd { cancelled }, HoldBegin, HoldEnd {
  cancelled }}`, each with `time` and `fingers`, exactly libinput's
  `LIBINPUT_EVENT_GESTURE_*` fields (`scale` absolute since begin,
  `angle_delta` in degrees since the previous update, clockwise positive).
- `Edge::{Top, Bottom, Left, Right}` (`ALL` = precedence Bottom, Top, Left,
  Right; `inward()`, `distance(position, size)`), `Direction::{Left, Right,
  Up, Down}` (`of(offset)`: horizontal when |x| > |y|, ties vertical, as
  Hyprland), `PinchDirection::{In (scale < 1), Out}` (Hyprland's names are
  swapped: its `pinchout` is scale < 1), `Source::{Touchpad, Touchscreen}`.

## 4. Output: `GestureEvent` (`src/types.rs`)

```rust
pub struct GestureEvent {
    pub id: GestureId, pub time: Duration, pub phase: Phase, pub kind: GestureKind,
    pub slots: Vec<i32>, pub origin: Vec2, pub position: Vec2, pub delta: Vec2,
    pub offset: Vec2, pub velocity: Vec2, pub scale: f64, pub angle: f64,
    pub navigation: Option<NavigationState>,
}
pub enum Phase { Begin, Update, End { cancelled: bool } }
pub enum GestureKind {
    TouchpadSwipe { fingers, direction }, TouchpadPinch { fingers, direction: PinchDirection },
    TouchpadHold { fingers }, EdgeSwipe { edge }, TouchSwipe { fingers, direction },
    TouchPinch { fingers, direction: PinchDirection }, LongPress,
}
```

- `GestureId::next()` (process-wide counter, never 0) at each `Begin`; the
  same `id` and `kind` in every event of the gesture; exactly one `End`
  after one `Begin`. `GestureEvent::new` fills scale 1, angle 0, zeros, no
  slots, no navigation.
- `End { cancelled: true }`: the fingers were taken away. **A cancelled
  gesture decides nothing**: consumers act only on `cancelled: false`
  (entry 21).
- `delta`: movement since the gesture's previous event; at `Begin`, equal
  to `offset`. `offset`: since `origin` (touchpad: the sum of libinput's
  accelerated deltas since its begin).
- `velocity`: `VelocityTracker` LSQ2 (the last 100 ms, 40 ms stop rule) of
  `position` (touchpad: of `offset`) per second, clamped per axis to the
  config's maximum. At `End` it is zero when the last motion is more than
  40 ms (Android's `ASSUME_POINTER_STOPPED_TIME`, restated as a private
  constant) before the end's time: a finger that rested before lifting has
  no velocity (entry 21: "release speeds come from the last 100 ms").
- `slots`: at `Begin` of a touchscreen gesture, every slot it takes (sorted
  ascending); empty otherwise.

| kind | origin | position | scale, angle | navigation |
|---|---|---|---|---|
| `TouchpadSwipe`, `TouchpadHold` | zero | zero | 1, 0 | `None` |
| `TouchpadPinch` | zero | zero | libinput's scale; sum of `angle_delta` since libinput's begin | `None` |
| `EdgeSwipe` | the finger's down point | the finger | 1, 0 | `Some` for `Bottom`, else `None` |
| `TouchSwipe` | the fingers' centroid at the baseline (5.2) | centroid | 1, 0 | `None` |
| `TouchPinch` | centroid at the baseline | centroid | span / baseline span; rotation (5.2) | `None` |
| `LongPress` | the down point | the finger (at `Begin`: the down point) | 1, 0 | `None` |

## 5. Recognisers

### 5.1 `TouchpadRecognizer` (gestures-touchpad)

`new(TouchpadConfig)`, `config`, `set_config` (from the next libinput
begin), `handle(&TouchpadEvent, &mut Vec<GestureEvent>)`, `active() ->
Option<GestureId>`, `pending() -> bool`, `reset(time, out)` (ends an active
gesture cancelled, forgets the libinput gesture). `TouchpadConfig {
swipe_threshold: 5.0, pinch_threshold: 0.1, max_velocity: 8000.0 }`.
Behaviour (libinput's documented lifetime; Hyprland 0.57.2's thresholds):

- `SwipeBegin`: a pending swipe (offset zero, tracker cleared). Each
  `SwipeUpdate` adds `delta` to the offset and a tracker sample at its time.
  Pending while |offset.x| < threshold and |offset.y| < threshold; then
  `Begin` `TouchpadSwipe { fingers, Direction::of(offset) }` (direction
  fixed); later updates are `Update`s. `SwipeEnd`: `End { cancelled }` if
  recognised, else nothing.
- `PinchBegin`: pending. `PinchUpdate`: offset += delta, angle +=
  angle_delta, scale = scale. Pending while |scale − 1| < threshold; then
  `Begin` `TouchpadPinch { fingers, PinchDirection::of(scale) }`.
  `PinchEnd`: `End { cancelled }` if recognised.
- `HoldBegin`: `Begin` `TouchpadHold` at once; `HoldEnd`: `End {
  cancelled }`.
- libinput never changes a gesture's finger count: it ends it (cancelled)
  and begins another, which is a new gesture here. A begin while one is
  pending or active ends that one cancelled first; updates and ends without
  a begin, or of another type, are ignored.
- The caller forwards libinput's events to the focused client
  (`zwp_pointer_gestures_v1`) unless the router gave the recognised gesture
  an owner; it holds them while `pending()` and replays them for `Nobody`.

**Build notes (gestures-touchpad)**, where the text above left a choice:

- A libinput begin adds no tracker sample: a gesture recognised at its
  first update has one sample and zero velocity at `Begin`; from the second
  update on the LSQ2 fit applies. The 40 ms stop rule is applied at every
  event (it matters at `End` and `reset`, whose times can lie after the
  last update); a hold has no samples and always zero velocity.
- `End` (and `reset`'s cancelled `End`) has zero `delta` and repeats the
  last `offset`, and for pinches the last `scale` and `angle`.
- Updates and ends are matched to the gesture under way by type only, as
  the text says; their finger count is not compared (libinput never
  changes it), and the kind keeps the begin's count.

### 5.2 `TouchscreenRecognizer` (gestures-touchscreen)

`new(TouchConfig, OutputInfo)`, `config`, `set_config` and `set_output`
(both from the next first finger down), `set_locked(bool)`,
`set_dragging(bool)`, `handle(&TouchEvent, out)` (first fires deadlines at
or before the event's time), `on_time(now, out)`, `next_deadline()`,
`cancel_long_press() -> bool`, `reset(time, out)`, `is_idle()`. It only
watches: touches stay with the client until a gesture begins and its owner
cancels them (`slots`). One gesture at a time per touch sequence (from the
first finger down to the last up).

`TouchConfig` defaults: `touch_slop_dp` 8 (`ViewConfiguration`'s
TOUCH_SLOP; HyperDE's BOTTOM_SWIPE_SLOP), `edges` (bottom 32 dp along the
edge too, top 24 dp, left and right 30 dp, inward only, no fast zones),
`fast_time` 30 ms, `long_press: Some(500 ms, 10 dp)`, `swipe_min_fingers`
3, `pinch_min_fingers` 2, `max_velocity_dp` 8000. Below, `slop` is
`touch_slop_dp × px_per_dp`; distances from an edge are `Edge::distance`
in dp, clamped at 0.

**Edge swipes** (HyperDE's patch 0004, for every enabled edge):

1. On `Down` of the first finger of a sequence: the candidate edge is the
   enabled edge whose `zone_dp` contains the point (distance ≤ zone); of
   several, the nearest, ties in `Edge::ALL` order. Else an enabled edge
   whose fast zone contains it (zone < distance ≤ `fast_zone_dp`), marked
   fast. The tracker gets the down point.
2. On `Motion` of that slot before the start: `d = position − down`;
   `late = fast && time − down_time > fast_time`. If |d| ≤ slop: drop the
   candidate when `late`, else wait. Past the slop, with `inward = d ·
   edge.inward()` and `along` the absolute component of `d` along the edge, drop it when
   `inward < 0 && −inward ≥ along` (into the edge), when dragging, when
   fast and (`late` or `inward < along`), or when the zone has no
   `along_edge` and `inward ≤ along`. Otherwise `Begin` `EdgeSwipe { edge
   }` with `slots [slot]`, `origin` the down point, `offset = delta = d`;
   the finger's long press is dropped.
3. A second finger down before the start drops the candidate (and the long
   press); after the start other fingers are ignored (no other gesture
   starts in that sequence).
4. Every later `Motion` of the slot: `Update`. `Up`: `End { cancelled:
   false }`. `Cancel`: `End { cancelled: true }`.
5. Bottom edge: a `NavigationTracker` gets `move_to(time, offset / px_per_dp,
   (size.y − position.y) / px_per_dp)` at `Begin` and every motion, and at
   `Up` once more at the up's time with the last offset (gesture.js
   `release` moves first); each event carries `tracker.state()`. Its pause
   deadline is `last_motion + PAUSE_TIMEOUT`: at it `stalled()` runs, and if
   the state changed an `Update` with zero delta at the deadline's time is
   emitted; only a motion re-arms it. A cancel makes no final move.

**Multi-finger swipes and pinches** (libinput's gesture lifetime,
ScaleGestureDetector's span slop), evaluated at `Frame`, only while no edge
swipe or long press has begun in the sequence:

1. With two or more fingers down and no multi-finger gesture yet, the
   baseline is the fingers' positions at the first `Frame` after the set of
   fingers changed: centroid `c0`, span `s0` (mean distance to the
   centroid), the angle of the vector from the lowest slot to the
   second-lowest.
2. At each `Frame`: `offset = c − c0`. Pinch first: n ≥
   `pinch_min_fingers` and |s − s0| > 2 × slop → `Begin` `TouchPinch {
   n, PinchDirection::of(s / s0) }`. Else swipe: n ≥ `swipe_min_fingers`,
   |offset| > slop and every finger's own movement since the baseline has a
   positive dot product with `offset` → `Begin` `TouchSwipe { n,
   Direction::of(offset) }`. `slots` all fingers down.
3. While active, each `Frame` with motion: `Update` (scale `s / s0`, angle
   the rotation of the slot vector since the baseline, degrees, clockwise
   positive on screen, unwrapped). The first of its fingers to lift: `End {
   cancelled: false }` at that `Up`; a `Cancel` of one: `End { cancelled:
   true }`; a finger added: `End { cancelled: true }` and a new baseline
   with all fingers (as libinput's finger count change). After an end by a
   lift or cancel nothing more starts until every finger is up.

**Long press** (HyperDE's patches 0001, 0003, 0004):

1. Starts on `Down` when it is the only finger down, `long_press` is
   `Some`, the recogniser is not locked, and the point is not in the regular
   zone of an enabled edge (a finger in a fast zone may long-press);
   deadline = down time + `timeout`.
2. Dropped, silently, by: another finger down, a motion farther than
   `slop_dp × px_per_dp` from the down point, `Up`, `Cancel`, an edge swipe
   starting from it, `cancel_long_press()` (HyperWM's `cancellongpress`
   dispatcher: a consumer that keeps a resting finger sends it on the press,
   as the shell's KeepTouch and TouchDragHandler do),
   `set_locked(true)`.
3. At the deadline (dropped instead when dragging): `Begin` `LongPress`
   with `slots [slot]` at the down point (patch 0001 clicks where the finger
   went down); the finger's edge candidate is dropped. Then its motions are
   `Update`s, `Up` is `End { cancelled: false }`, `Cancel` is `End {
   cancelled: true }`; other fingers are ignored.

**Locked and dragging**: `set_locked` affects only long presses (the
router keeps locked gestures from bindings); `set_dragging` blocks edge
swipe starts and long-press firing (patches 0001 and 0004).

**Build notes (gestures-touchscreen)**, where the text above left a choice:

- The 40 ms stop rule of section 4 applies to every event whose time is
  more than 40 ms after the gesture's last sample, not only to `End`: the
  navigation pause's `Update` and a `LongPress` `Begin` of a finger that
  rested carry zero velocity too.
- Single-finger velocities track each finger under an id of its own, so a
  slot reused within 40 ms of a lift starts a fresh history (review: the
  history is dropped when its finger lifts or is cancelled, so a long
  sequence, a finger resting while others tap, holds only the fingers that
  are down); a multi-finger
  gesture tracks the centroid of its fingers, sampled at each `Frame` with
  motion (and once when the baseline is taken).
- `Up`, `Motion` and `Cancel` of a slot that is not down are ignored; a
  `Down` of a slot that is already down cancels that slot first (as a
  `Cancel`).
- A pinch needs a baseline span above 0 (two fingers on one point have no
  scale). The `End` of a multi-finger gesture is measured over its own
  fingers (a finger whose down cancels it is not one of them);
  `scale` and `angle` stay 1 and 0 for `TouchSwipe`, as section 4's table
  says.
- `config()` and `output()` return the values last set, while the sequence
  under way keeps the ones in force at its first finger down.

## 6. The navigation gesture (`src/navigation.rs`, gestures-touchscreen)

A port of the QML shell's `Modules/Navigation/gesture.js` (constants as
there, in dp and dp/ms; `PAUSE_TIMEOUT` and `VELOCITY_WINDOW` as
`Duration`s; `overview_close_fraction()` = 1 − 0.5^(1/6); `fallback_distance`).
`NavigationTracker::{new, move_to, stalled, last_motion, state}` are
gesture.js's `create`, `move`, `stalled`; `NavigationState` is a `Copy`
snapshot:

- `offset_dp`, `velocity_dp_per_ms` (gesture.js `velocity`: first-to-last
  over the samples within `VELOCITY_WINDOW` of the newest, at least the last
  two; samples older than 2 × the window dropped, keeping two),
  `height_above_edge_dp`, `along_edge`, `paused`, `ever_paused`, `samples`;
- `shows_overview` (gesture.js `showsOverview`, entry 7) and
  `overview_shown` (latched: once the overview came in it stays);
- `phase`, decided in this order: `AlongEdge`; `Short` (−dy <
  `MIN_UP_DISTANCE`); `Resting` (`paused`); `Slow` (`shows_overview`);
  `Quick` (rising past the slop at least as fast as `HOME_FLING_SPEED`, or
  fewer than two samples: the overview is held back);
- `follows_overview()`, `switching()`, `predicted(&NavigationContext)`
  (gesture.js `predicted`), `released(&NavigationContext)` (gesture.js
  `release` after its move: the `End` event's outcome). `NavigationContext {
  overview_distance_dp, overview_open, screen_height_dp }`;
  `NavigationOutcome::{None, Home, Recents, Previous, Next}`.

The navigation decisions use gesture.js's own speed, as the QML does; the
event's `velocity` field is the tracker's (section 4). `parse` and
`overviewAction` stay in the shell (hyper-shell-logic's
`navigation::gesture` ports them).

## 7. Router and bindings (`src/router.rs`, `src/bindings.rs`, gestures-touchpad)

```rust
pub trait Consumer { fn offer(&mut self, event: &GestureEvent) -> Offer; } // + impl for FnMut
pub enum Offer { Take, Decline }
pub enum Owner { Consumer, Binding(BindingId), Nobody }
pub struct RouteContext { pub modifiers: u32, pub locked: bool, pub shortcuts_inhibited: bool }
pub struct Routed { pub owner: Owner, pub cancel_client_touch: bool }
impl Router {
    pub fn new(Bindings) -> Router; pub fn bindings(&self) -> &Bindings;
    pub fn bindings_mut(&mut self) -> &mut Bindings;
    pub fn route(&mut self, &GestureEvent, &RouteContext, &mut dyn Consumer) -> Option<Routed>;
    pub fn owner(&self, GestureId) -> Option<Owner>; pub fn clear(&mut self);
}
```

- `Begin`: offered to the consumer (it sees only `Begin`s); `Take` →
  `Consumer`; else, unless `locked`, `bindings.find(&kind, modifiers,
  shortcuts_inhibited)` → `Binding(id)`; else `Nobody`. The owner is kept
  for the gesture (a later change of bindings does not move it).
  `cancel_client_touch` is true only at a touchscreen `Begin` with an owner
  other than `Nobody`.
- `Update`, `End`: `Some(Routed { owner, cancel_client_touch: false })` for
  a gesture whose `Begin` was routed (also for `Nobody`); `End` forgets it.
  Unknown ids: `None`.

`Binding { trigger: Trigger, fingers: u32, direction: DirectionFilter,
modifiers: u32, ignore_inhibit: bool }`, `Trigger::{TouchpadSwipe,
TouchpadPinch, TouchpadHold, EdgeSwipe(Edge), TouchSwipe, TouchPinch,
LongPress}`, `DirectionFilter::{Any, Horizontal, Vertical, Left, Right, Up,
Down, PinchIn, PinchOut}`. `Bindings::{new, add, remove, get, iter, clear,
find}`; ids count up from 0 and are never reused.

- Valid (`BindError::Invalid` otherwise): `fingers ≥ 1`, exactly 1 for
  `EdgeSwipe` and `LongPress`; swipe triggers take `Any`, `Horizontal`,
  `Vertical`, `Left`, `Right`, `Up`, `Down`; pinch triggers `Any`,
  `PinchIn`, `PinchOut`; `EdgeSwipe`, `TouchpadHold`, `LongPress` only
  `Any`.
- `covers(a, b)`: `a == b`, or `a == Any`, or `Horizontal` ⊇ {`Left`,
  `Right`}, `Vertical` ⊇ {`Up`, `Down`}. `add` refuses with
  `Shadowed(earlier)` when an earlier binding has the same trigger, finger
  count and modifiers and covers the new direction (Hyprland's
  "overshadowed" check).
- `find`: the first binding in insertion order whose trigger matches the
  kind (edge equal), `fingers == kind.fingers()`, `modifiers` equal, whose
  direction covers the kind's direction (pinch kinds: `PinchIn`/`PinchOut`
  for `In`/`Out`), and which has `ignore_inhibit` when `inhibited`.

**Build notes (gestures-touchpad)**: a second `Begin` of an id the router
already follows replaces the earlier decision (recognisers never send one).
`Bindings::add` also answers `Invalid` if the `u32` id counter is
exhausted, rather than reuse an id.

## 8. Test plans (expected values from the sources named, never from the code)

Fixture files are text, one event per line, `#` comments; each agent
parses its own in its test file. Touchscreen: `<ms> down <slot> <x> <y>`,
`<ms> motion <slot> <x> <y>`, `<ms> up <slot>`, `<ms> cancel <slot>`,
`<ms> frame`. Touchpad: `<ms> swipe-begin <n>`, `<ms> swipe-update <n> <dx>
<dy>`, `<ms> swipe-end <n> <0|1>`, `<ms> pinch-begin <n>`, `<ms>
pinch-update <n> <dx> <dy> <scale> <angle-delta>`, `<ms> pinch-end <n>
<0|1>`, `<ms> hold-begin <n>`, `<ms> hold-end <n> <0|1>`. The QML shell's
`navigation replay` recordings (`<seconds> bottomswipe>>begin,MON,T,X,Y`,
`move,T,DX,DY`, `end,T,DX,DY`, `cancel`) convert to touch fixtures (down at
X,Y; motions at X+DX, Y+DY; up or cancel). No real recordings are in any
local tree; the "recorded" fixtures are written from the documented runs
(entry 7: a quick swipe of 280 px in about 0.13 s never showed the
overview and went home; entry 19 and 20's played pulls) and the QML tests.

gestures-touchpad (`tests/touchpad.rs`, `tests/router.rs`):
- libinput's documented sequences: a 3-finger swipe of updates (2, 0)
  begins only at the third (offset (6, 0) ≥ 5, `Right`); a swipe that ends
  below the threshold emits nothing; a cancelled end gives `End {
  cancelled: true }`; a 4th finger (libinput: swipe end cancelled, begin
  with 4) gives `End { cancelled: true }` and a new 4-finger gesture; a
  4-finger swipe up.
- Velocity: updates of (10, 0) every 10 ms → 1000 units/s; a 50 ms rest
  before the end → zero at `End`.
- Pinch: scale 0.95 pending, 0.85 → `Begin` `In`; 1.2 → `Out`; angle
  deltas 5 and 5 → angle 10; holds: begin, end, end cancelled; libinput's
  hold tables (1 finger hold then a 2nd finger: cancel then a 2-finger
  hold).
- Router: take, decline to a binding, nobody, locked (no binding), inhibited
  (`ignore_inhibit` only), unknown id `None`, `cancel_client_touch` only at
  a touchscreen `Begin`; bindings: (3, `Any`) then (3, `Left`) →
  `Shadowed`, (3, `Left`) then (3, `Horizontal`) → accepted (Hyprland
  checks only earlier over later), invalid combinations, first match wins.

gestures-touchscreen (`tests/touchscreen.rs`, `tests/navigation.rs`), at
`px_per_dp` 1 and at a phone density (e.g. 1080×2400 at 2.625):
- Patch 0004: down 20 dp above the bottom; 5 dp up → nothing; 10 dp up →
  `Begin` `EdgeSwipe { Bottom }`, `slots [s]`; updates; up → `End {
  false }`; cancel → `End { true }`. Moving down into the edge past the slop
  → nothing for the rest of the sequence. A second finger before the slop →
  nothing; after the start → the same swipe. Fast zone 144 dp, 30 ms: down
  100 dp up, (0, −20) at +20 ms → `Begin`; at +40 ms → nothing; (30, −10)
  → nothing; resting within the slop past 30 ms → nothing.
- Edges: bottom along (20, −2) → `Begin`; top along (20, 2) → nothing, top
  inward (2, 20) → `Begin Top`; left and right inward; corner precedence.
- Long press (patch 0001 with 500 ms, 10 dp): nothing at 499 ms, `Begin` at
  500 ms at the down point; a move of 11 dp, a second finger,
  `cancel_long_press`, locked → nothing; in the bottom zone → never; in a
  fast zone → fires and no swipe follows; dragging → nothing.
- Multi-finger: three fingers moving (0, −30) together → `TouchSwipe { 3,
  Up }`; two fingers moving together → nothing; two fingers spreading by 20
  px each → `TouchPinch { 2, Out }` with the span ratio; a quarter turn →
  angle 90; a 4th finger → `End { true }`; a lift → `End { false }`.
- Velocity: a finger at 1 px/ms for 100 ms → about 1000 px/s; a 50 ms rest
  then up → zero.
- `tests/navigation.rs`: every case of the QML shell's
  `tests/qml/tst_navigation_gesture.qml` (quick swipe home and never shows
  the overview, slow swipe shows it past the slop, a resting finger shows it
  and it stays, short slow slip does nothing, the overview closes only past
  its threshold, along the edge switches, quick flick along the edge,
  released near the edge does nothing, pause after rising, no pause near
  the edge, slowdown counts as a pause), through `NavigationTracker` in dp
  and ms and through the recogniser in pixels at both densities; the pause
  by deadline (no motion for 300 ms → `Update` with `paused`).

## 9. Not covered in fleet 3

The consumers' adapters (HyperWM's libinput events, the shell's seat),
gestures on tablets and styluses, kinetic scrolling (the hold's use) and the
policy that maps outcomes to actions (the shell's). HyperWM's touchscreen
workspace swipe options (inherited from Hyprland) are its own to map onto
`EdgeSwipe` and `TouchSwipe` bindings later.
