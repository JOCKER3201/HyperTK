# `hypertk` (batch 2): the toolkit API contract

Version 0.0.1. Binding for the build agents of batch 2, together with the
stubs in `crates/hypertk/src/`: their doc comments state each item's
semantics and are as binding as this text; this document adds ownership,
the interfaces between the four groups, the frame and input sequences,
invariants and the tests each group owes. `docs/API.md` section 2
(threading, errors, logging, unsafe, portability, headers, building, tests)
applies unchanged; batch 1's `App` and `LayerWindow` stay as `docs/API.md`
section 15 fixes them (moved into `app.rs` and `layer_window.rs`, same
public API). Where something cannot work as written, implement the closest
working form, keep every dependant compiling, and report it under
`contract_issues`.

Contents:

1. Ownership
2. How the pieces connect
3. Group A (tk-items): reactive core, items, elements, models, animation
4. Group B (tk-interaction): handlers, focus, flickable, views, accessibility
5. Group C (tk-windows): app, windows, screens, IPC, activation
6. Group D (tk-text): keyboard text, clipboard, text layout additions, TextInput
7. Interfaces between the groups
8. The frame sequence and the input path
9. Test harness and test rules
10. Differences from hyper-shell-rust's PORT-MAP

## 1. Ownership

Four agents build this crate in parallel. Every file belongs to one group;
nobody edits another group's file. `lib.rs` (module declarations,
re-exports, `Error`, `VERSION`, `prelude`) and `macros.rs`
(`element_handle!`, `generic_element_handle!`, `handler_handle!`) are final:
builders never edit them (a needed change is a contract issue). A group may
add private submodules only inside its own files (`mod foo;` in its file,
the file `foo.rs` in the directory its module owns, e.g.
`src/elements/foo.rs` for `elements.rs`, `src/handlers/foo.rs` for
`handlers.rs`). Every stub file starts with `#![allow(unused_variables,
dead_code)]`: its group removes it when the file is done.

| group (slug) | files in `crates/hypertk/src/` | may also change (additively) |
|---|---|---|
| A (`tk-items`) | `reactive.rs`, `animation.rs`, `item.rs`, `elements.rs`, `elements/{rectangle,text,image,effects}.rs`, `positioners.rs`, `model.rs`, `repeater.rs`, `timer.rs`, `settings.rs`, `frame.rs` | `crates/scene`, `crates/render` |
| B (`tk-interaction`) | `handlers.rs`, `focus.rs`, `dispatch.rs`, `flickable.rs`, `views.rs`, `semantics.rs`, `accessibility.rs` | none |
| C (`tk-windows`) | `app.rs`, `window.rs`, `layer_window.rs`, `layer_surface.rs`, `popup.rs`, `lock.rs`, `toplevel.rs`, `screens.rs`, `ipc.rs`, `activation.rs`, `tests.rs`, `crates/hypertk/tests/` | `crates/present` |
| D (`tk-text`) | `text_input.rs` | `crates/input` (contract: `docs/API.md` section 10.2), `crates/text` (section 6 below) |

"Additively" means: new items and new private code; no batch-1 public item
is removed or changes its signature, and batch 1's tests stay green.
Integration tests under `crates/hypertk/tests/` are C's; another group
that wants an integration test names its file `tests/<slug>_*.rs` and owns
that file.

The crate's manifest is final for batch 2 (dependencies: every layer-B
crate, `hypertk-a11y`, `hypertk-anim`, `hypertk-image`, `hypertk-dconf`,
`hypertk-gvariant`, `hypertk-wayland-client`, `hypertk-protocols`,
`hyperwm-utils`, `log`, `rustix`, `serde_json`, `unicode-segmentation`;
dev: `hyperwm-wayland-server`; since fleet 5 also `hypertk-luaconf` and
`hypertk-luaedit`, with `hypertk-dconf` optional behind the default
feature `dconf`, section 11). A missing dependency is reported, not
added. `#![deny(unsafe_code)]` holds for the whole crate, with one exception allowed in `gpu.rs`: adopting the
compositor's Vulkan device (`unsafe Context::adopt`, docs/EMBEDDED.md section 3.4; it was `forbid` before fleet 4).

Other batch-2 crates with their own contracts: `hypertk-anim`
(`docs/api/hypertk-anim.md`, agent `anim`), `hypertk-a11y`
(`docs/api/hypertk-a11y.md`, agent `a11y`), and the services half's
`hypertk-image`, `hypertk-color`, `hypertk-svc-hyperwm`,
`hypertk-svc-desktop` (their own documents). This crate uses exactly the
items fixed in `crates/image/src/lib.rs` (`Pixmap`, `ImageSource`,
`LoadRequest`, `ImageError`, `decode`, `IconTheme`, `ImageLoader`,
`LoadHandle`) and nothing else of `hypertk-image`.

## 2. How the pieces connect

```text
            App (C) ── seat events ──▶ Window (C) ──▶ WindowInput (B) ──▶ handlers (B), TextInput's handler (D)
             │                           │                 └─ keys ──▶ focus chain (B) ──▶ Item::on_key (TextInput: D)
             │                           │
             │                           └─ draw: on_frame ─▶ ItemTreeHost::frame (A) ─▶ a11y sync (B) ─▶ render, present (C)
             │                                                   │
             ├─ clipboard (hypertk-input, D)                     ├─ FrameClock::tick (A): Behaviors, animations
             ├─ screens (C), settings (C) ◀── Setting (A)        ├─ settle (A)
             └─ fonts, image loader ──▶ elements::set_font_db,   └─ sync: Item scene nodes, ItemContent::sync (A, D)
                                          set_image_loader (A)
```

- Items hold props (`Prop`); a change that affects drawing marks the item
  dirty and calls `Window::tree_changed` (A → C), which schedules a frame.
- Each window owns one `ItemTreeHost` (A) for its content item, one
  `FrameClock` (A, created by C with `FrameClock::new_window`), one
  `WindowInput` (B) and, unless accessibility is disabled, one
  `WindowAccessibility` (B).
- Group B stores its per-item state in `ItemData::interaction`
  (`dispatch::ItemInteraction`) and `ItemData::accessible`
  (`semantics::ItemAccessible`), types it defines with `Default`; group A
  constructs them with `Default::default()` in `Item::new` and never looks
  inside.
- Elements of every group implement `item::ItemContent`; custom handlers
  implement `handlers::Handler`.

## 3. Group A (tk-items)

Files and their public items are the stubs'. Semantics in addition to the
stubs:

**Reactive core** (`reactive.rs`, module documentation is the
specification). Invariants: (1) no read ever returns a value computed from
stale inputs; (2) an `on_change` handler runs at most once per settle round
per prop, after every binding it could observe was brought up to date;
(3) outside a batch, `set` returns after its handlers ran; inside, they run
when the outermost batch ends; (4) unobserved bindings are never evaluated
until read; (5) everything is re-entrant: handlers may set props, create
and destroy items, connect and disconnect handlers (the change applies from
the next round). `Signal` handlers run synchronously, in connection order;
connections made during an emission are not called by it; a handler
disconnected during an emission is not called after its disconnection.

**Items** (`item.rs`): the module documentation fixes geometry, transform
composition, paint order, anchors, destruction and the scene layout.
Further: `Item::id` comes from a process-wide counter starting at 1
(`ItemId(0)` is never used). `Item::window` and `Item::screen` are tracked
(a re-parent into another window re-evaluates bindings that read them).
Destroying an item while it is the target of a gesture cancels the
gesture (B observes `is_destroyed` before delivering). `map_to_item(p,
None)` maps into the coordinates of the window's content item (= surface
coordinates).

**Elements** (`elements*.rs`): module documentations. Defaults are QML's
where QML has one (white rectangle, black text, 14 px font when the shell
gives none, 250 ms animations). `Text`'s `link_activated` uses group B's
public `TapHandler` (A codes against B's stub). `Image` and theme `Icon`s
use `elements::image_loader()`; `Text`, `Icon` (symbols) and `TextInput`
use `elements::font_db()`.

**Positioners, models, repeaters, timer, settings**: module documentations.
`Instantiator` and `LazyLoader` dispose objects with `repeater::Dispose`
(items: `destroy`; every window type: `close`, implemented in C's files).

**Animation** (`animation.rs`): module documentation; the tween and spring
mathematics are `hypertk-anim`'s (`Animator`, `SpringAnimation`), never
re-implemented here.

**Frame pass** (`frame.rs`): section 8.

**Additive changes to `hypertk-scene`/`hypertk-render`** are allowed when
an element needs them (for example a text node colour per glyph range, if
`TextInput`'s selected text cannot be drawn with two clipped text nodes);
each is listed in A's result.

**Tests** (unit tests in A's files; headless, no Wayland, no GPU; fonts
from the system database through `/etc/fonts/fonts.conf`, font-dependent
cases print "skipped" without fonts):

- reactive: a binding re-evaluates only when read after a change (count
  evaluations); a diamond `a → b, a → c, (b, c) → d` runs `d`'s handler
  once per change of `a` with `b` and `c` consistent; equal results cut
  off propagation; `set` replaces a binding (QML's assignment rule, Qt
  documentation "Property Binding"); a binding switching dependencies
  (`if flag.get() { x.get() } else { y.get() }`) stops tracking the other;
  `batch` defers handlers and `settle` order follows height; a
  self-dependent binding logs and keeps its old value; 101 rounds of
  mutual handler writes stop with the `binding loop` error; `WeakProp`
  upgrade after drop is `None`; `Scope` drop cancels in reverse order;
  `Signal` nested emission; `effect` re-runs once per batch.
- items: `width` follows `implicit_width` until assigned; anchors `fill`,
  `center_in`, `left`+`right` (width), margins bound to `margins` until
  assigned, a sibling anchor, an invalid anchor target (warning, ignored);
  z order is a stable sort; `effective_visible` and `effective_enabled`
  through three levels; `map_to_item` through `scale` 2 and `rotation` 90
  about `Center` (expected points computed by hand from the composition in
  the module documentation); `child_at` topmost; `destroy` clears
  bindings, scope and children.
- sync (with `Window::new_headless`): the scene subtree of a small tree
  (node kinds, transforms, opacity, clip) as `crate::item` lays it out; a
  second frame without changes syncs 0 items; a colour change syncs 1 item
  and damages only its bounds; removing an item removes its nodes.
- elements: `Rectangle` radius clamping and per-corner binding; `Text`
  implicit size vs. wrapped height (no binding loop), elide sets
  `truncated`, `AutoText` detection; `Image` status `Null → Loading →
  Ready/Error` with a PNG fixture under `crates/hypertk/tests/fixtures/`
  (`tests/tk_items_image.rs`, the loader needs an event loop; while
  `hypertk-image` still panics, the test catches the panic with
  `std::panic::catch_unwind` and prints "skipped: hypertk-image not
  implemented"); `Icon` symbol axes (`opsz` = clamp(size, 20, 48)).
- positioners: positions of `Row`/`Column`/`Grid`/`Flow` with spacing,
  padding, an invisible child and a zero-width child (QML's documented
  rules, values computed by hand); `RightToLeft`.
- models and repeaters: `VecModel` notifications; `replace_by_key` on
  `[a,b,c,d] → [d,a,x,c]` emits changes that, applied in order, give the
  new list (assert by replaying them); `Repeater` keeps the same delegate
  `Item` for rows whose key survives a `Reset`; `Loader` size rules;
  `LazyLoader` and `Instantiator` dispose.
- animation: a 200 ms `OutCubic` tween at 100 ms is at `1 − 0.5³ = 0.875`
  of the way (Penner's formula); a Behavior retargeted mid-way starts from
  the current value; a spring Behavior steps exactly as
  `hypertk_anim::spring::step`; `set_duration_scale(0.0)` jumps on the
  first tick; `SequentialAnimation` timing with a `PauseAnimation`;
  `FrameClock` app fallback ticks (with an `EventLoop`, bounded run);
  `FrameAnimation` deltas.
- timer: triggered once, repeating, `triggered_on_start`, interval change
  while running (bounded runs of the loop).
- settings: a `Setting<bool>` against a private D-Bus with
  `hypertk-dconf-service` (as `crates/dconf/tests` start it; "skipped"
  without `dbus-daemon`): read, external change, write
  (`tests/tk_items_settings.rs`); the luaconf backend in
  `tests/tk_settings_lua.rs` (section 11).

**As built (tk-items).** Where the implementation adds to or settles
what the stubs left open (all additive; no stub signature changed):

- Public additions: `Setting::with_watcher(settings, key, watch)` (the
  change source from the caller: programs and tests without an `App`;
  `Setting::new` uses `App::watch_dconf` and, without an `App`, logs that
  external changes are not followed; both are the dconf backend's
  constructors since fleet 5, section 11); `elements::fonts_changed()` (text
  lays out again after fonts were added to the database);
  `RectangleData::effective_radii()`; `VecModel::key(index)`;
  `Instantiator: Clone` (the last handle disposes the objects).
- `ItemContent` has four `#[doc(hidden)]` methods with defaults, used by
  the frame pass: `children_clip` (`ClippingRectangle`), `group_effects`
  (`Blur`, `MultiEffect`: the item's group node becomes a `Layer` with
  those effects), `has_overlay` and `sync_overlay` (nodes drawn over the
  children: `ClippingRectangle`'s border).
- Scene layout per item: `Transform` (hidden while `visible` is false or
  `opacity` is 0) → `Opacity` (or `Layer`) → [content `Group`, the
  children's subtrees in paint order (inside a `Clip` node when clipped),
  overlay `Group` when the content has one]. Nodes are written only when
  their value changes; an item moved within one window keeps its nodes;
  an item that is not visible keeps its dirty flags (its content and new
  children are built when it shows).
- Reactive core: a binding that reads itself during its very first
  evaluation has no old value and panics (a caller bug); a prop with a
  Behavior counts as observed (its binding is evaluated in settle so the
  animation starts without a reader); a node is not marked stale while it
  evaluates (what changes under it then is a source its own read brought
  up to date).
- Animation timing: an animation started while its clock is idle takes
  the clock's next tick as its start (the first frame shows the start
  value); a Behavior retargeted while running restarts at the clock's
  current time. Springs honour `Anim::delay`. `PropertyAnimation` writes
  its target's visible value without removing a binding and without the
  target's Behavior. `FrameOutput::animating` is true while the window's
  clock or the app clock has tickers.
- `Text`: the alignment box is `width − padding` whenever the width was
  assigned or bound (also with `NoWrap`); styled text with links has a
  second `TextNode` (link runs in `link_color`, underlined), and while it
  has links the item contains only the points over a link (Qt's `Text`
  accepts presses only on links). Its `TapHandler` is created with the
  first link and disabled while there are none.
- `Image`: role `Image` in its semantics when the item's accessible name
  is set. The texture is uploaded at the first sync (or by a
  `ShaderEffect` that samples it) and dropped when the item leaves its
  window or the source changes.
- Anchors: centring anchors round to whole pixels (QML's
  `anchors.alignWhenCentered`, default true) as Qt does it (observed with
  Qt 6, batch-4 integration): a size whose whole part is odd has its centre
  at `(size + 1) / 2` (item and target alike), then the position is
  rounded, so 31 px centred in 48 px lands at 8; a target that is neither
  the parent nor a sibling, or a line of the wrong orientation, is ignored
  with a warning when the anchor is set.
- Positioners place children with `Prop::set` (a Behavior on a child's `x`
  animates, as in QML); a grid with only `rows` has `ceil(n / rows)`
  columns. A `Repeater`'s item is invisible; its delegates stay together
  right after it among its parent's children.
- No change to `hypertk-scene` or `hypertk-render` was needed.

## 4. Group B (tk-interaction)

**Dispatch** (`handlers.rs` module documentation, `dispatch.rs`): one
`hypertk_input::dispatch::Dispatcher<ItemId>` per window over an
`InputTree` implemented on the content item; `ViewConfiguration::new(dp)`
from `Window::dp`. Hover is computed by B itself (all hover handlers under
the pointer, see `HoverHandler::hovered`), not by the dispatcher's single
hovered node. The cursor: after every motion, B calls
`Window::set_cursor` with the topmost hovered handler's `cursor_shape`
(else `CursorShape::Default`) when it differs from the last one set.

**Handlers**: the stubs. QML mapping: `TapHandler`, `DragHandler`,
`HoverHandler`, `WheelHandler`, `PointHandler` keep QML's names and
defaults; `MouseArea` maps to `PointHandler` with `exclusive` plus a
`HoverHandler` for `hoverEnabled`/`cursorShape` and a `TapHandler` for
`clicked`; `MultiPointTouchArea` maps to `PointHandler`s (one per pointer:
batch 2 reports the action pointer) — differences are listed in section 10.

**Focus and keys** (`focus.rs` module documentation). `KeyChord::parse`
accepts what hyper-shell's `Shortcut`s and `Keys` use.

**Flickable and views** (`flickable.rs`, `views.rs` module documentation):
physics from `hypertk-anim` (`OverScroller`), velocity from
`hypertk_input::velocity::VelocityTracker` (`Strategy::Lsq2`), constants
from `ViewConfiguration`. `ViewConfiguration.getScaledOverflingDistance`
(6 dp) and `getScaledVerticalScrollFactor` (64 dp) are not in
`hypertk_input::ViewConfiguration`: B defines them as constants in its
files with their AOSP sources (`OVERFLING_DISTANCE = 6` in
`ViewConfiguration.java`; `config_verticalScrollFactor` 64dp in
`core/res/res/values/config.xml`) after checking them in the local AOSP
tree.

**Accessibility** (`semantics.rs`, `accessibility.rs` module
documentation). The tree is built by a pure function (B's private
`build_tree(&Window, full: bool, since: &State) -> hypertk_a11y::TreeUpdate`)
so it is testable without an adapter.

**Tests** (unit tests in B's files with `Window::new_headless` and
synthetic `MotionEvent`/`KeyEvent`s whose `surface` is a proxy of a
socketpair connection, as `crates/demo/src/ui.rs`'s tests make them):

- dispatch: the topmost of two overlapping items takes the down; a
  clipping ancestor hides children outside it; a zero-size parent's
  child outside it receives events; a `DragHandler` ancestor intercepts
  past the touch slop (8 dp × dp, `ViewConfiguration.java` TOUCH_SLOP) and
  the child's `TapHandler` gets `canceled`; `Response::Exclusive` (a
  `PointHandler` with `exclusive`) is not intercepted; scroll to the
  topmost wheel handler; destroyed target gets no more events.
- handlers: tap, double tap within 300 ms and not under 40 ms
  (DOUBLE_TAP_TIMEOUT, DOUBLE_TAP_MIN_TIME), long press at 400 ms
  (DEFAULT_LONG_PRESS_TIMEOUT) emits `long_pressed` and no `tapped`; the
  three gesture policies; `pressed` from press to release or cancel;
  drag thresholds per device, axis limits, target moves,
  `active_translation`; hover with `blocking`, cursor resolution; wheel
  `angle_delta` 120 per notch and touchpad pixels; point handler
  press/move/release.
- focus: QML's focus-scope examples (two text fields in two scopes; the
  Qt documentation "Keyboard Focus in Qt Quick" cases: setting focus in an
  inactive scope does not take active focus); Tab order; `KeyNavigation`;
  key propagation to ancestors and acceptance; shortcut matching
  (`Ctrl+Shift+A`, `Escape`, `Ctrl+?` with Shift consumed), shortcuts
  after an unaccepting focus chain only.
- flickable: 1:1 drag after the slop; fling end position equals
  `OverScroller::spline_fling_distance` for the release velocity
  (`StopAtBounds` clamped); `DragOverBounds` half movement past the edge
  and spring back; a wheel notch scrolls 64 dp; touchpad pixels 1:1.
- views: realised rows for a viewport (heights 50, viewport 120,
  `cache_buffer` 0 → rows 0..=2); scrolling pools and reuses with
  `pooled`/`reused`; an insertion above the first visible row keeps it in
  place; `position_view_at_index` in each mode; keyed `Reset` keeps
  delegates.
- accessibility: the exported tree of a small window (folding of unnamed
  `Unknown` items, `Text` labels, focus node), the action routing (`Click`
  → `TapHandler::tapped` at the centre; `Focus`; `ScrollDown` on a
  flickable).

**As implemented** (group B's precisions and deviations; the module
documentations of B's files carry the details):

- `KeyChord::matches`: the stub's Shift rule ("the event's keysym differs
  from its lower-cased form") cannot hold for `Ctrl+?` (`question` has no
  case). Implemented: a Shift the chord does not name is ignored when the
  event's keysym is a printable character that is not a letter (Shift was
  consumed to produce it); `ISO_Left_Tab` matches `Shift+Tab`. Latin-1,
  Unicode keysyms and the function-key range are lower-cased and named in
  B's code; other keysyms go through `Keysym::to_lower`/`from_name`.
- `WheelEvent`: `angle_delta` is `(value120.x, −value120.y)` and
  `pixel_delta` `(delta.x, −delta.y)` (QML's signs: positive up/right),
  both negated when `inverted`; the touchpad's `axis_stop` frame is
  delivered with `stop` and zero deltas.
- `Handler::handle` never receives `Cancel` (the gesture's handlers get
  `cancel()`); a long press takes its gesture exclusively from `on_time`
  through a crate-private request.
- `ButtonPress` with no target is delivered as a `Down` of that button
  (and its `ButtonRelease` as the `Up`).
- `Flickable`: the content item has the viewport's size (children anchored
  to it fill the viewport, no binding loop with the default
  `content_width`/`content_height`, which follow the children's extent);
  the scroller starts at the first frame after the release; a release
  outside the bounds springs back; a resting position is clamped when the
  content shrinks; public constants `OVERFLING_DISTANCE` (6 dp),
  `SCROLL_FACTOR` (64 dp), `SMOOTH_SCROLL_DURATION` (250 ms).
  `Flickable::flick` takes the content's velocity (QML's sign).
  `Flickable::drag_devices` defaults to `DeviceSet::ALL` (batch-3 fix):
  QtQuick's `Flickable`, which the QML shell uses, drags with the mouse
  too, so a `Flickable`, `ListView` or `GridView` drags with every device
  class unless `drag_devices` narrows it (`DeviceSet::TOUCH` gives
  Android's touch-only dragging). Wheel and touchpad scrolling do not
  depend on it. `Flickable::bottom_margin` and `right_margin` (batch-4
  integration; QML's `bottomMargin`/`rightMargin`, default 0) add room
  after the content: the largest `content_y` is `content_height +
  bottom_margin - height` (likewise `content_x`), for drags, flings,
  wheel scrolling, `scroll_to`, `at_y_end`/`at_x_end` and the views
  (`ListView`, `GridView`), whose content size stays the cells' extent.
- Views: the first visible row (by key) is the anchor kept in place by
  model changes and changing size estimates (`RecyclerView`); a new model
  releases every delegate and scrolls to the beginning; a delegate whose
  cross size still equals its implicit size gets it bound to the view's.
- Accessibility: one effect per active adapter follows everything the
  export reads and asks for a frame; `sync` sends the nodes that differ
  from the last update (no per-item effects).
- `WindowInput` gains `view_configuration()` (crate-private; handlers read
  the window's constants through it).

## 5. Group C (tk-windows)

**App** (`app.rs` module documentation). Batch 1's construction stays;
additions in the order given there. `App::current` is a thread-local weak
handle. Seat events go to the window whose surface they name (layer,
popup, lock, toplevel); a window not found drops the event.

**Window** (`window.rs` module documentation) and the roles
(`layer_window.rs`, `popup.rs`, `lock.rs`, `toplevel.rs`): each role
type holds its `Window` and derefs to it; the state shared by all roles
(present surface, scene, frame bookkeeping, `ItemTreeHost`, clock,
`WindowInput`, accessibility, handlers, props) lives in `WindowCore`.
Batch 1's `LayerWindow` frame logic (`docs/API.md` section 15.1) is the
draw of every role, with the frame pass of section 8 inserted. The
placeholder `Window::new_core` and the batch-1 `WindowInner` are C's to
merge.

**Screens** (`screens.rs` module documentation). The model is
`Model<Screen>` backed by a C-private `ListModel` that emits `Inserted` and
`Removed` (keys: global names).

**IPC** (`ipc.rs` module documentation): the wire format is fixed (version
1); `serde_json` for (de)serialisation.

**Activation** (`activation.rs` module documentation).

**Tests**:

- protocol flows against HyperWM's server core over a socketpair (as
  `tests.rs` does for the layer surface; a watchdog aborts hangs): popup
  of a layer surface (`get_xdg_surface`, `get_popup` with the positioner's
  requests and values, `zwlr_layer_surface_v1.get_popup`, `grab` with the
  last serial, configure/ack, `popup_done` → `dismissed`); the session
  lock (`lock`, `locked`, one `get_lock_surface` per output, configure
  and ack, `unlock_and_destroy`; `finished` closes the lock windows;
  `destroy` instead of `unlock_and_destroy` when not locked); toplevel
  configure/ack/close; screens: `wl_output` + `zxdg_output_v1` events give
  `name`, `make`, `model`, `physical_size_mm`, `logical_geometry`, and
  `scale` 1.5 for a 2560-pixel mode with logical width 1707 (2560/1707
  rounded to 1/120 = 180/120), hot-plug add and remove; activation token
  request/`done`.
- IPC with `ShortTempDir`: `IpcServer::bind_at`, `call_at` of string,
  int, real, bool and void functions, wrong argument count and type
  errors, `show`, the stale-socket replacement and `AddrInUse` for a live
  one, `run_cli` exit codes (2 for usage).
- `Window::new_headless` and `headless_frame` themselves (frame requests,
  clock ticks).
- rig tests (`#[ignore]`, `HYPERTK_RIG_HYPERWM=... cargo xtask rig run --
  cargo test -p hypertk -- --ignored`): a layer window with a rectangle
  and a text drawn (screenshot pixels), a popup of it, a session lock with
  a lock window on each of the rig's outputs then unlock, the screens list
  equals `hyperctl monitors -j` (names, logical sizes, scales).

Batch 1's `tests.rs` and `tests/rig_layer_window.rs` stay green.

**As built (tk-windows)**. The public interfaces are the stubs'; where
the implementation had to decide something the contract left open, or
differs from its letter:

- `Window::tree_changed` also does nothing while the window's `on_frame`
  handlers run (step 2): the tree pass of the same frame follows and syncs
  the change, so no extra frame is drawn. During the accessibility sync
  (step 4) it requests a frame.
- The scene is lent to the item tree during step 3: animation tickers and
  bindings evaluated there must not call `Window::scene` (it would panic
  on the `RefCell`); `on_frame` handlers and input handlers may.
- `App` keeps every open window (strong handles) until it is closed, so
  windows live without a user handle, as QML windows do;
  `App::windows` lists them.
- `Window::close` destroys the window's item tree (`Item::destroy` of
  the content item) after the `closed` handlers ran (after the tree pass
  when it is called during one): bindings, effects, timers' handlers and
  pointer handlers of a closed window's items stop, and items that hold
  themselves (a `Flickable` is its own pointer handler) are freed.
- `LayerWindow::on_frame` and `LayerWindow::on_input` (batch-3 fix)
  return a `Subscription`, as `Window::on_frame` and `Window::on_input`
  do: dropping it removes the handler, `detach()` keeps it for the
  window's lifetime (batch 1's `docs/API.md` section 15 signatures
  returned nothing). No role method hides a `Window` method through
  `Deref` with a different signature: the role methods of the same name
  (`scene`, `request_frame`, `size`, `scale`, `set_cursor`, `close`,
  `on_frame`, `on_input`) have `Window`'s signatures, with the role handle
  passed to the handlers.
- Batch 1's `LayerWindow::on_closed` handlers run only when the
  compositor closes the layer surface (batch 1's meaning); `Window::closed`
  is emitted for both. `LayerProps::exclusive_edge` set to `None` sends
  edge 0 (no edge; HyperWM accepts it).
- `Window::remap` (a popup's reposition on `xdg_wm_base` below v3:
  destroy and re-create) sets the window inactive, as hiding it does (no
  `wl_keyboard.leave` comes for a destroyed surface; batch-3 fix), through
  the step both share (`Window::lose_surface`).
- `App::request_activation_token` always calls `done` once (batch-3
  fix): with the token, or with `None` on the next loop iteration when
  there is no `xdg_activation_v1`, when the request cannot be sent (the
  activation object is gone) or when the connection fails while sending
  it (`activation::request_token_or_none`).
- `PopupWindow`: its `Window::dp` is bound to the parent's `dp` and its
  screen to the parent's screen (both re-bindable / tracked). A popup
  needs its parent's role objects (the parent is mapped), else `new`
  fails with `Error::Io(NotConnected)`.
- `ToplevelWindow`: when `ToplevelOptions::size` is zero the initial size
  is 640×480 (a configure with 0 keeps the current size, and a surface
  needs one).
- `LockWindow`s ignore `Window::visible` and close when their screen is
  removed (also without `per_screen`); `lock_window` fails with
  `AlreadyExists` for a screen that has one and `NotConnected` after the
  lock ended.
- Screens with xdg-output join the model once its logical size arrived
  (v3 sends it before a `wl_output.done`, v1/v2 end with their own
  `done`), so `added` never reports a screen without logical geometry.
- IPC: `bind_at` refuses an existing path that is not a socket
  (`AlreadyExists`, the file is left alone); arguments sent as JSON
  numbers or booleans are taken as their text; a `real` function may
  return an `Int` (sent as a real); a return of another type than declared
  is an error answer; `run_cli` prints the usage on stdout with exit code
  0 for `help`, `--help`, `-h`; `show` prints `target T` lines followed by
  `  function f(p: type, ...): type`.
- Crate-private helpers used by the tests: `layer_surface::send_input_region`,
  the protocol layers `popup::PopupProtocol`, `toplevel::ToplevelProtocol`,
  `lock::{LockProtocol, LockSurfaceProtocol}`, `activation::request_token`,
  `screens::Screens::new(conn, globals)`, `ipc::{show_at, run_cli_with}`.
- `hypertk-present` (additive): `PresentSurface::destroy(self)` destroys a
  surface's presentation objects before the window destroys the
  `wl_surface`; dropping a ring buffer now sends `wl_buffer.destroy` (and
  destroys its explicit-sync timeline), so reallocations no longer leave
  the old buffers imported in the compositor.

## 6. Group D (tk-text)

**hypertk-input** (`docs/API.md` section 10.2): keymap (`wl_keyboard.keymap`
fd mapped read-only and compiled with `hyperwm_xkb::xkb_keymap_new_from_buffer`,
`XKB_KEYMAP_FORMAT_TEXT_V1`), state updates from `wl_keyboard.modifiers`
(`xkb_state_update_mask`), `KeyEvent::keysym`, `text`, `composing`; key
repeat from `xkb_keymap_key_repeats`; compose from the locale; the
`Clipboard`.

**hypertk-text additions** (D's, additive; nobody else uses them in batch
2, so D may refine them; list the final form in its result):

```rust
// crates/text/src/editing.rs (new module, `pub mod editing;` in lib.rs)
pub fn next_grapheme(text: &str, offset: usize) -> usize;   // end of the grapheme at offset (text.len() at the end)
pub fn prev_grapheme(text: &str, offset: usize) -> usize;   // start of the grapheme before offset (0 at the start)
pub fn next_word_end(text: &str, offset: usize) -> usize;   // Ctrl+Right: skip whitespace, then to the end of the word
pub fn prev_word_start(text: &str, offset: usize) -> usize; // Ctrl+Left: skip whitespace backwards, then to the word's start
pub fn word_at(text: &str, offset: usize) -> Range<usize>;  // double click: the word (or the run of whitespace/punctuation) at offset
pub fn line_at(text: &str, offset: usize) -> Range<usize>;  // triple click: the paragraph between '\n's
pub fn snap_to_grapheme(text: &str, offset: usize) -> usize;
impl TextLayout {
    pub fn line_index(&self, offset: usize) -> usize;              // the line containing offset
    pub fn offset_at_x(&self, line: usize, x: f32) -> usize;       // the nearest grapheme boundary of that line at x
    pub fn selection_rects(&self, range: Range<usize>) -> Vec<Rect>; // one rect per line part, layout coordinates
}
```

**TextInput** (`text_input.rs` module documentation). The editing logic
lives in a D-private buffer type (text, cursor, anchor, undo stack)
testable without items; the element wires it to props, B's `Item::on_key`,
a `Handler`, a `Timer` for the caret, the clipboard
(`App::current().clipboard()`), and semantics.

**Tests**:

- keyboard (`crates/input`): against HyperWM's server core, a keymap fd
  for the `us` layout compiled by `hyperwm-xkb` from the system's XKB data
  (`/usr/share/X11/xkb`; "skipped" without it): `a` → text `"a"` and keysym
  `0x61`, Shift+`a` → `"A"`, Return → keysym `0xff0d` and no text,
  Control+`a` → no text; repeat stops for keys that do not repeat per the
  keymap; compose: a harness-less test (`harness = false`) whose `main`
  sets `XCOMPOSEFILE` to a fixture Compose file (`<dead_acute> <e> : "é"`)
  before any thread starts: dead acute then `e` → `composing` then `"é"`.
- clipboard (`crates/input`): a test server implementing
  `wl_data_device_manager` and `zwp_primary_selection_device_manager_v1`
  on HyperWM's server core: offers and `selection`, `receive_text` reads
  what the server writes to the pipe, `set_text` answers the server's
  `send` with the text, `cancelled` clears ownership, `MAX_TRANSFER`.
- text additions (`crates/text`): grapheme and word boundaries on
  `"héllo wörld"`, an emoji ZWJ sequence and Thai (expected offsets from
  UAX #29's rules as `unicode-segmentation` documents them), selection
  rects of a wrapped paragraph.
- TextInput (unit tests in `text_input.rs`, headless): typing, every key
  binding of the module documentation, selection by mouse (press, drag,
  double, triple, Shift), middle-click paste from a local primary
  selection, password echo and mask delay, `max_length`, single-line
  newline replacement, undo merging and limits, `accepted` and
  `editing_finished`, semantics.

**Implemented form** (group D's result):

- `hypertk-text`: `editing` and the three `TextLayout` methods exactly as
  above. `offset_at_x` returns a cluster boundary (shaping keeps clusters
  at grapheme boundaries; `TextInput` snaps anyway); `selection_rects`
  adds, for a line whose break lies inside the range, a sliver a quarter
  of the line high at its end, so selected empty lines show.
- `TextInput`: without an `App` (headless use and tests) copy, cut and
  paste use thread-local selections, answered synchronously. Undo merging
  measures the 1 s pause on `KeyEvent::time` (the compositor's clock), so
  it is deterministic; programmatic `insert`/`remove` are one step each.
  `editing_finished` on focus loss is emitted only when the text changed
  since focus came or since the last `editing_finished` (Return always
  emits it). Read-only fields do not accept text, Backspace, Delete,
  Return (multi-line) or paste keys, so shortcuts get them; moves and
  copy work; undo and redo (keys and `TextInput::undo`/`redo`) change
  nothing while `read_only`. Selected glyphs are drawn as the text node
  again inside one clip node per selection rectangle (no scene change was
  needed). The item owns the field's data until it is destroyed, so a
  field keeps working after its handle is dropped.
- Secrets (fixes after batch 5): `TextInput::take_text(&self) ->
  SecretText` moves the edit buffer's text out without a copy, overwrites
  and drops the undo and redo snapshots and empties the field (`text` "",
  cursor 0; not an edit). `text_input::SecretText` (`expose`, `len`,
  `is_empty`, `into_string`; overwritten when dropped; `Debug`/`Display`
  print `SecretText(..)`; neither `Clone` nor comparable). While text is
  typed the field overwrites every copy it owns before freeing it (the
  buffer's text: each edit builds the new text in a new allocation, and
  dropping the field overwrites the last one; the snapshots; admitted
  insertions; the displayed text) and reads the `text`
  prop in place instead of cloning it. Out of its reach: the values the
  `text` prop held before (`reactive::Prop` frees a replaced value as it
  is), clones readers make with `text.get()`, glyph runs of a shown
  password.
- Rig helper `crates/demo/src/bin/hypertk-keyboard.rs` (`type TEXT`, `key
  CHORD`, `wait MS`, `--layout`, `--variant`) and the rig test
  `crates/hypertk/tests/tk_text_rig.rs` (`$HYPERTK_KEYBOARD` or the target
  directory).

## 7. Interfaces between the groups

Crate-private items (`pub(crate)`) are written in the stubs by the
contract; their owner implements them, the others only call them.

| item | owner | caller | contract |
|---|---|---|---|
| `frame::ItemTreeHost::{new, root, clock, set_size, frame, in_frame, needs_sync, detach}`, `FrameInput`, `FrameOutput` | A | C | section 8 |
| `animation::FrameClock::{new_window, tick, set_frame_interval}` | A | C | `animation.rs` |
| `item::Item::set_window` | A | C | the root item of a window points at it (`Item::window` of descendants) |
| `elements::{set_font_db, set_image_loader}` | A | C (`App::new`, `set_icon_theme`) | `elements.rs` |
| `window::Window::{tree_changed, request_frame, clock, scale, mapped, screen, dp, active, set_cursor, content_item, size}` | C | A, B, D | `window.rs` |
| `window::Window::input` | C | B (`Shortcut::new`, focus) | the window's `dispatch::WindowInput` |
| `window::Window::{new_headless, headless_frame, headless_input, headless_frame_requested}` (`cfg(test)`) | C | A, B, D tests | section 9 |
| `dispatch::WindowInput::{new, set_view_configuration, handle_event, cancel_all, focus}` | B | C | `dispatch.rs` |
| `dispatch::ItemInteraction`, `semantics::ItemAccessible` (`Default`) | B | A (`Item::new` constructs them) | section 2 |
| `accessibility::WindowAccessibility::{new, sync, set_window_focused}` | B | C | `accessibility.rs` |
| `item::ItemContent`, `item::SyncContext`, `reactive::*`, `timer::Timer` (public) | A | B, D | stubs |
| `handlers::Handler`, `Item::handlers`, `Item::on_key`, `Item::focus`, `Item::force_active_focus`, `Item::accessible` (public) | B | A (`Text` links), D (`TextInput`) | stubs |
| `App::current`, `App::clipboard` (public) | C | D | stubs |

No group calls a private item of another group that is not in this table.

## 8. The frame sequence and the input path

**A window's draw** (C; batch 1's `WindowInner::draw` extended):

1. Skip unless configured and not closed (batch 1).
2. `crate::reactive::batch(|| on_frame handlers)` (batch 1's handlers and
   `Window::on_frame`).
3. `ItemTreeHost::frame(FrameInput { scene, renderer: Some(..), fonts,
   images: Some(..), scale, time: target })` (A): app clock tick, window
   clock tick, settle, sync; returns `animating`.
4. `WindowAccessibility::sync(window)` (B) when present.
5. Damage, acquire, render, present as batch 1; `more = animating ||
   scene.has_damage() || request_frame was called during 2–4`.
6. After a successful render, the app's renderer trim timer is restarted
   (`AppInner::schedule_renderer_trim`): `Renderer::IDLE_TRIM_AFTER` plus
   100 ms after the last frame of any window it calls `Renderer::trim`,
   which frees the pooled offscreen images (layers, shadows, blur levels)
   the last frames kept. Frames trim the pool themselves; the timer covers
   an idle shell, whose frame serial stops. When a window's surface is
   destroyed (unmap, hide, close, remap), `Renderer::release_offscreen`
   frees every pooled image the GPU is done with and the timer is restarted
   for the rest (docs/API.md section 7, Offscreen pool).

`Window::tree_changed` (called by A when an item becomes dirty): if the
host is `in_frame()` (between step 3's start and the end of its sync), do
nothing (this frame draws it); else behave as `request_frame`. On
configure, C calls `ItemTreeHost::set_size` before the draw; on close,
`ItemTreeHost::detach`.

**The input path**: seat handler (`App`, C) → the window of the event's
surface → C updates `active` (keyboard enter/leave), the pointer-focus
bookkeeping and the cursor shape on `HoverEnter` (batch 1) →
`crate::reactive::batch(|| window.input().handle_event(&window, &event))`
(B: dispatch to handlers, hover, cursor, focus chain, navigation,
shortcuts; `TextInput` receives pointer events through its `Handler` and
keys through `Item::on_key`, both D's) → C's `on_input` handlers (raw
events).

## 9. Test harness and test rules

- **For dependent crates** (batch-3 fix): the feature `testing` exposes
  `hypertk::testing` (`src/testing.rs`). `HeadlessWindow::new(size)` wraps
  the headless window below (its functions are compiled with
  `cfg(any(test, feature = "testing"))`): `window()`, `content_item()`,
  `frame(time) -> HeadlessFrame { animating, synced }` (`Window::
  headless_frame`), `frames(from, to, step)`, `frame_requested()`
  (`headless_frame_requested`), `input(&InputEvent)` (`headless_input`),
  `surface()` (the dummy `wl_surface` proxy of a server-less socket-pair
  connection), and event helpers that keep a seat's button and down-time
  state: `motion_event`, `motion`, `mouse`, `scroll` (a
  `hypertk_input::Scroll`), `key_event`, `press_key`, `keyboard_focus`.
  Dropping it closes the window. A dependent crate enables it for its
  tests only: `[dev-dependencies] hypertk = { workspace = true, features
  = ["testing"] }`. No Wayland, no GPU, no session: item trees, frames
  (bindings, animations, the scene sync) and input dispatch run as in a
  real window.
- `Window::new_headless(size)` (C, `cfg(any(test, feature = "testing"))`,
  crate-private) gives A, B and D a window without Wayland: build an item tree under `content_item()`, deliver
  synthetic events with `headless_input`, run frames with
  `headless_frame(time)`, inspect the headless scene through
  `Window::scene()`. Until C has implemented it, the other groups' unit
  tests that need it fail; they are written against the contract anyway
  (the groups finish when their dependencies have).
- Synthetic `MotionEvent`s need a `Proxy` for `surface`: create a
  `Connection` over one end of a `UnixStream::pair()` and use
  `conn.display()` (nothing is sent).
- Everything else follows `docs/API.md` section 2 ("Tests"): no session,
  `CARGO_TARGET_TMPDIR`, `ShortTempDir`, `env_clear` children, watchdogs,
  lavapipe for GPU tests, rig tests `#[ignore]`. Expected values come from
  the sources named in sections 3 to 6 (AOSP constants, Qt's documented
  rules, protocol specifications, formulas), never from running the code
  under test.

## 10. Differences from hyper-shell-rust's PORT-MAP

hyper-shell-rust's `docs/PORT-MAP.md` (section 3) predates this contract;
the port follows this document where they differ:

| PORT-MAP says | HyperTK batch 2 |
|---|---|
| `property real x` → `Prop<f64>` | user props may be any `Prop<T>`; item geometry, opacity, scale, rotation and z are `Prop<f32>` (the scene and `hypertk_core::geom` are `f32`) |
| `x.behavior(Anim::duration_ms(200).easing(Easing::OutCubic))` | the same, returning a `Behavior` handle (`enabled`, `animating`); `Easing` is `hypertk_anim::Easing` (`OutBack` and `OutBounce` carry their parameter: `Easing::OutBack { overshoot: 2.2 }`, `Easing::OUT_BACK`) and `Easing.BezierSpline` is `PathInterpolator::from_qml_bezier_curve` |
| `signal done(int n)` → `Signal<i32>` | the same; handlers get `&T` |
| `onXChanged` → `x.on_change(...)` | returns a `Subscription` (drop cancels; `detach()` keeps it for the prop's life, or hold it in a `Scope`) |
| `Connections { target: t }` | `t.x.on_change(...)` held in the owner's `Scope` (`item.scope().on_change(...)`) |
| `NumberAnimation`, `SequentialAnimation`, `ParallelAnimation` are `hypertk-anim` animators | they are `hypertk::PropertyAnimation`, `SequentialAnimation`, `ParallelAnimation` (on `hypertk-anim`'s math); `PauseAnimation`, `ScriptAction`, `FrameAnimation` too |
| `MultiEffect` (as an element over `source`) | `MultiEffect` applies to its children; `layer.effect: MultiEffect {}` becomes a `MultiEffect` wrapping the item's content; `maskEnabled`/`maskSource` with a rounded rectangle becomes a `ClippingRectangle` (RoundedImage, OsdPill) |
| `RectangularShadow` | `Shadow` |
| `MouseArea`, `MultiPointTouchArea` | `PointHandler` with `exclusive` (+ `HoverHandler`, `TapHandler`); no element of those names |
| `PanelWindow` `mask: Region { item }` | `Window::input_region` bound to the item's mapped rectangle |
| `PanelWindow.visible` | `Window::visible` (false destroys the layer surface, as Quickshell) |
| `WlrLayershell.layer` etc. changing at run time | `LayerWindow::props()` (`LayerProps`), bindable |
| `Variants { model: Quickshell.screens }` | `hypertk::per_screen(&app, ...)` (an `Instantiator<T, Screen>`); `Variants` over other models: `Instantiator` |
| `LazyLoader` | `LazyLoader<T: Dispose>` for windows and objects; `Loader` for items |
| `ShellScreen` | `Screen` (`name()`, `width()`, `height()`, `scale()` for `devicePixelRatio`, ...) |
| `IpcHandler { target; function f() }`, `qs ipc call T F` | `IpcHandler::new(&server, "T").function("f", &[...], IpcType::Void, ...)`; `hyper-shell ipc call T F` (or `hyper-shell ipc T F`) through `hypertk::ipc::run_cli` |
| `Timer` | `hypertk::Timer` (props `interval`, `running`, `repeat`, `triggered_on_start`; signal `triggered`) |
| `Image { asynchronous: false }` | always asynchronous; `status` tells when it is ready |
| `Text.font.*` | separate props (`font_families`, `font_size`, `font_weight`, `font_italic`, `font_variations`) |
| `Accessible.*` | `item.accessible()` props and signals |
| `SystemClock`, `TextMetrics`, `RowLayout`, `Shape`/`ShapePath`/`PathAngleArc`, `FontLoader`, `ScriptModel`, `ColorAnimation` easing in HSV | not in batch 2 (`FontLoader`: `app.fonts().borrow_mut().add_dir(..)`; `ScriptModel`: `model_from_prop`; `RowLayout`: `Row`; the others are later batches) |

## 11. Settings backends (fleet 5)

The settings of HyperDE moved from dconf to Lua files (the files, the layers and
their priority, where `00-` beats `99-`, are HyperWM's `docs/CONFIG.md`; HyperTK's crates are `hypertk-luaconf` and
`hypertk-luaedit`, whose frozen contracts are `docs/api/hypertk-luaconf.md`
and `docs/api/hypertk-luaedit.md`). `Setting<T>` is generic over a backend;
the luaconf backend reads a program's Lua settings, the dconf backend stays
for what lives in dconf. Module `crate::settings` (files
`src/settings.rs`, `src/settings/{lua,writer,dconf}.rs`); its module
documentation is the specification.

### 11.1 Features

`default = ["dconf"]`. Feature `dconf` adds `hypertk::dconf` (the
re-export of `hypertk-dconf`), `App::dconf`, `App::watch_dconf`,
`App::settings`, `settings::DconfKey`, `Setting::new`,
`Setting::with_watcher` and `SettingError::Dconf`. Without it the crate
builds without `hypertk-dconf` (`cargo check -p hypertk
--no-default-features`). `hypertk::luaconf` and `hypertk::luaedit`
re-export the two Lua crates.

### 11.2 `Setting<T>` and its backend

```rust
pub trait SettingBackend {                 // main thread, object-safe, one key
    fn key_name(&self) -> String;
    fn get(&self) -> Result<Variant, SettingError>;   // typed by the key
    fn set(&self, value: &Variant) -> Result<(), SettingError>;
    fn reset(&self) -> Result<(), SettingError>;
    fn writability(&self) -> Writability;
    fn provenance(&self) -> Provenance;
    fn watch(&self, on_change: Rc<dyn Fn()>) -> Subscription;
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Writability { Writable, Locked(String) }
impl Writability {
    pub fn is_writable(&self) -> bool;
    pub fn reason(&self) -> Option<&str>;
}

#[derive(Clone, Debug, PartialEq)]
pub enum Provenance {
    Builtin,
    File { path: PathBuf, line: Option<u32>, layer: hypertk_luaconf::plan::LayerKind },
    StateFile { path: PathBuf },
    Dconf,
}

#[derive(Debug)]
pub enum SettingError {
    UnknownKey(String),
    Type(String),
    Locked { key: String, reason: String },
    Conflict { file: String },     // "<file> changed on disk; your change was not saved"
    Write(String),
    Unavailable(String),
    #[cfg(feature = "dconf")] Dconf(hypertk_dconf::SettingsError),
}
// Display, std::error::Error; From<hypertk_dconf::SettingsError> (dconf).

pub fn coerce_variant(variant: &Variant, ty: &VariantType) -> Option<Variant>;

impl<T: ToVariant + FromVariant + Clone + PartialEq + 'static> Setting<T> {
    pub fn with_backend(backend: Rc<dyn SettingBackend>) -> Result<Setting<T>, SettingError>;
    pub fn lua(source: &LuaSettings, key: &KeyPath) -> Result<Setting<T>, SettingError>;
    pub fn lua_dotted(source: &LuaSettings, key: &str) -> Result<Setting<T>, SettingError>;
    #[cfg(feature = "dconf")]
    pub fn new(settings: Rc<hypertk_dconf::Settings>, key: &str) -> Result<Setting<T>, SettingsError>;
    #[cfg(feature = "dconf")]
    pub fn with_watcher(settings: Rc<hypertk_dconf::Settings>, key: &str,
        watch: impl FnOnce(&str, Rc<dyn Fn(&Change)>) -> Subscription) -> Result<Setting<T>, SettingsError>;
    pub fn prop(&self) -> &Prop<T>;
    pub fn get(&self) -> T;
    pub fn set(&self, value: T);
    pub fn reset(&self) -> Result<(), SettingError>;   // was SettingsError before fleet 5
    pub fn is_writable(&self) -> bool;
    pub fn writability(&self) -> Writability;
    pub fn provenance(&self) -> Provenance;
    pub fn backend(&self) -> &Rc<dyn SettingBackend>;
}
```

- Behaviour as before fleet 5, for every backend: creation reads the key
  (an unknown key or a value that does not convert to `T` is an error);
  a notification from `watch` re-reads it and sets the prop without
  writing back; every other change of the prop writes it, and a refused
  write (type, range, a locked key) logs a warning and puts the prop back.
- Conversion: `T::from_variant` first, then `coerce_variant` to
  `T::static_type()`: integers convert to every integer type and to
  doubles when the value fits, through arrays, dictionaries, tuples,
  maybes and boxes (a catalogue `Int` key, GVariant `i`, backs a
  `Setting<u32>`). Writes go through the backend's own conversion (luaconf:
  `Value::from_variant` with the key's type, which accepts any integer type
  that fits).
- The dconf constructors keep their signatures (`hyper-shell` compiles
  unchanged); `DconfKey::new(settings: Rc<Settings>, key: &str) ->
  Result<DconfKey, SettingsError>` is the dconf backend for
  `with_backend`.

### 11.3 `LuaSettings`

```rust
#[derive(Clone)]
pub struct LuaSettingsOptions {
    pub api: hypertk_luaconf::data::DataApi,
    pub locations: hypertk_luaconf::paths::Locations,
    pub main_override: Option<PathBuf>,
    pub limits: hypertk_luaconf::lua::Limits,     // Limits::DATA
    pub debounce: hypertk_luaconf::watch::Debounce, // 150 ms, 1 s
}
impl LuaSettingsOptions { pub fn new(api: DataApi, locations: Locations) -> LuaSettingsOptions; }

pub fn main_override_from_env(program: Program) -> Option<PathBuf>;     // $HYPER_SHELL_CONFIG
pub fn main_override_from_vars(program: Program, get: &dyn Fn(&str) -> Option<OsString>) -> Option<PathBuf>;

#[derive(Clone)]  // !Send
pub struct LuaSettings { /* Rc */ }
impl LuaSettings {
    pub fn new(options: LuaSettingsOptions) -> LuaSettings;
    pub fn attach(&self, event_loop: &hypertk_core::EventLoop) -> io::Result<()>;
    pub fn is_attached(&self) -> bool;
    pub fn program(&self) -> Program;
    pub fn locations(&self) -> &Locations;
    pub fn catalogue(&self) -> &Arc<Catalogue>;
    pub fn writer(&self) -> &DataFileWriter;
    pub fn snapshot(&self) -> Arc<Snapshot>;
    pub fn state_path(&self) -> Option<PathBuf>;
    pub fn state_error(&self) -> Option<ConfigError>;
    pub fn get(&self, key: &KeyPath) -> Result<Value, SettingError>;
    pub fn get_variant(&self, key: &KeyPath) -> Result<Variant, SettingError>;
    pub fn set(&self, key: &KeyPath, value: Value) -> Result<(), SettingError>;
    pub fn set_variant(&self, key: &KeyPath, value: &Variant) -> Result<(), SettingError>;
    pub fn reset(&self, key: &KeyPath) -> Result<(), SettingError>;
    pub fn writability(&self, key: &KeyPath) -> Writability;
    pub fn provenance(&self, key: &KeyPath) -> Provenance;
    pub fn watch(&self, key: &KeyPath, handler: impl Fn() + 'static) -> Subscription;
    pub fn watch_generation(&self, handler: impl Fn(&Snapshot) + 'static) -> Subscription;
    pub fn watch_external_changes(&self, handler: impl Fn(&[PathBuf]) + 'static) -> Subscription;
    pub fn reload(&self);
    pub fn reload_state(&self);
}

pub struct LuaKey { /* LuaSettings + KeyPath */ }   // SettingBackend
impl LuaKey {
    pub fn new(source: &LuaSettings, key: &KeyPath) -> Result<LuaKey, SettingError>;
    pub fn key(&self) -> &KeyPath;
    pub fn source(&self) -> &LuaSettings;
}

impl App {
    pub fn lua_settings(&self, api: DataApi) -> Result<LuaSettings, Error>;
    pub fn lua_settings_with(&self, options: LuaSettingsOptions) -> Result<LuaSettings, Error>;
}
```

- One source per program: `new` evaluates the program's files with
  `data::evaluate` (the plan built from the locations and the override)
  and loads `$STATE/<file stem>-state.lua` (`StateFile`) when the
  catalogue has `Storage::State` keys; a corrupt state file is renamed by
  `StateFile::load` and reported by `state_error`.
- `get` gives a setting's effective value (falling back to the built-in,
  map positions included) or a state key's value; `get_variant` converts
  with the key's `ValueType`.
- `attach` creates the luaconf `Watcher` over `Plan::watch_set` of the
  generation's required paths plus the state file, and registers it with
  `watch::attach`. A trigger reloads the state file when it names it,
  re-evaluates (with the previous snapshot) when it names anything else,
  updates the watch set, and notifies the watchers of the changed keys
  (`Snapshot::changed`, a diff of the state values) in one `batch`, then
  `watch_generation`'s handlers (also for a generation that changed no
  value: the GTK bridge pushes after each generation). A trigger that is
  not only the source's own writes goes to `watch_external_changes` first.
- `set` and `reset`: a state key through `StateFile::update` under the
  `SettingsLock` (writable in safe mode too: state is not a setting); a
  setting through `writer()` (section 11.4); both mark their writes in the
  watcher and apply before returning (the writer's checking generation, or
  the state diff), so the
  watcher's echo is no external change. `writability` and `provenance`
  answer per key (a state key is `Writable`; its provenance is
  `StateFile` when the file holds it).
- `App::lua_settings` returns the program's existing source, or makes one
  with `Locations::from_env` and `main_override_from_env` and attaches it to
  the app's event loop (an attach failure is logged; values still load).
  `lua_settings_with` takes explicit options (safe mode from a command-line
  flag through `Locations::with_safe_mode`, tests). Both work with the
  client and the embedded backend.

### 11.4 `settings::writer::DataFileWriter`

```rust
pub const SAFE_MODE_REASON: &str = "safe mode: the settings files are not loaded or changed";
pub fn key_rules_for(key: &KeyPath) -> hypertk_luaedit::KeyRules;

#[derive(Clone, Debug, PartialEq)]
pub enum WriteOutcome {
    Unchanged,
    Replaced { file: PathBuf, line: u32 },
    Inserted { file: PathBuf },
    Removed { file: PathBuf, line: u32 },
}

#[derive(Clone)]
pub struct DataFileWriter { /* DataApi, Locations, override, Limits */ }
impl DataFileWriter {
    pub fn new(api: DataApi, locations: Locations, main_override: Option<PathBuf>) -> DataFileWriter;
    pub fn with_limits(self, limits: Limits) -> DataFileWriter;
    pub fn api(&self) -> &DataApi;
    pub fn locations(&self) -> &Locations;
    pub fn main_override(&self) -> Option<&Path>;
    pub fn limits(&self) -> &Limits;
    pub fn plan(&self) -> Plan;
    pub fn main_file(&self) -> PathBuf;
    pub fn callee(&self) -> String;                       // "<global>.config"
    pub fn evaluate(&self, previous: Option<&Snapshot>) -> Snapshot;
    pub fn display_path(&self, path: &Path) -> String;     // relative to $CFG when inside
    pub fn writability(&self, snapshot: &Snapshot, key: &KeyPath) -> Writability;
    pub fn reset_value(&self, snapshot: &Snapshot, key: &KeyPath) -> Option<Value>;
    pub fn set(&self, snapshot: &Snapshot, key: &KeyPath, value: &Value,
               mark: &mut dyn FnMut(&Path, ContentHash)) -> Result<WriteOutcome, SettingError>;
    pub fn reset(&self, snapshot: &Snapshot, key: &KeyPath,
                 mark: &mut dyn FnMut(&Path, ContentHash)) -> Result<WriteOutcome, SettingError>;
}
```

The write model for data files (`hyper-shell.lua`,
`hyperde.lua`); the settings app reuses it with its own snapshots and its
own watcher's `mark_own_write` as `mark`, and adds HyperWM's rows (IPC
reports) and lists itself.

- Resolution: the winner is `Snapshot::resolved(key)`. The app writes only
  the user's main file; the user's modules rank above it. A winner in the
  main file itself (not a module, not a helper it requires) is edited where
  it is: hypertk-luaedit's `find_setting` at the origin's line with callee
  `<global>.config`, `key_rules_for(key)` and a `LeafOracle` over
  `Catalogue::is_leaf`. A literal is replaced (`replace_value` with
  `Value::to_literal`); anything else (`Computed`, `Ambiguous`,
  `NoStatement`, `NotInStatement`) is `Locked("Set by code in
  <file>:<line>")`, the file relative to `$CFG`. A winner of kind `Module`,
  or in a helper file, with a literal value is
  `Locked("Set in <file>")` (relative to `$CFG`), because writing the main
  file would not change the effective value; when it is computed by code,
  the "Set by code in" reason applies.
- Locks (`SettingError::Locked` from `set`/`reset`, `Writability::Locked`
  from `writability`): safe mode (`SAFE_MODE_REASON`); a state key; a
  secret key ("secret values are never written to settings files"); a
  winner outside the user's layer, in a file that cannot be read, parsed
  (`ParseError`, non-UTF-8) or written (`access(W_OK)`, for a new main file
  its directory), or whose file is `ReusedLastGood` ("<file> failed to load
  (<error>); its last good settings are kept until it is fixed"); a runtime
  winner; an insertion while the main file failed to load.
- Inserts: a winner of kind `Builtin`, `Defaults` or `ModeDefaults` (or
  none) gets the value inserted into the main file (`insert_setting`; a
  missing main file is created); a value equal to the current one is
  `Unchanged`, so built-ins are never pinned.
- No pinning: when the winner is in the main file and the new value equals
  the next item of the chain below it (or the built-in when the chain is
  empty), the field is removed instead (`Removed`). Reset removes the main
  file's literal field (`remove_field`, with a comment on its line); a
  reset of a value whose winner is elsewhere in the user's files is locked,
  and of a value that no user file sets is `Unchanged`. `reset_value` tells what a
  reset gives.
- Refusals (locks, invalid values) and writes that change nothing are
  answered from the snapshot, without the lock. Every other write:
  `SettingsLock::acquire` (2 s) first, then the file read with
  `read_for_edit`, one edit, `Document::apply` and
  `hypertk_luaedit::verify`, `write_atomic`, `mark(path, hash)`; the lock
  is held until the result is checked. A `WriteError::Conflict` (an editor
  saved the file in between; editors ignore the lock) re-evaluates and
  resolves once more: when the key still has the value of the
  caller's snapshot the change is applied to the new content, when it
  already has the new value the result is `Unchanged`, otherwise, and on a
  second conflict, the result is `SettingError::Conflict` and the editor's
  content stays. After the write the files are evaluated again: when the
  key does not have the expected value (the edit made the file fail, or
  another spelling wins), the old content is written back (a created file
  is removed) and the result is `SettingError::Write`. `LuaSettings`
  installs that checking evaluation as its next generation (one
  evaluation per write; the watcher's echo still reloads).
- A winner's file counts as the user's when its path, or its real path,
  lies under `$CFG` (a helper's origin is its real path, and `$CFG` may be
  a symlink); `display_path` shortens both forms.
- `with_before_write(hook)` (hidden from the docs) is test support: the
  hook runs with the path right before `write_atomic`, so that a test can
  change the file there like an editor and provoke a conflict.
- Key rules: data files take a map key (a segment at a catalogue `*`
  position) whole, but `KeyRules` with dotted keys split every string key.
  `key_rules_for` therefore gives `separators: [':'], dotted_string_keys:
  true` for ordinary keys and no splitting for a key with `.` or `:` inside
  a segment (`notifications.apps["org.example.App"].enable`): such keys are
  found and written in their nested spelling, and other spellings lock as
  "set by code".

### 11.5 Tests

`tests/tk_settings_lua.rs` (temporary directories under
`CARGO_TARGET_TMPDIR`, `Locations::from_vars`, a small catalogue of the
shell's program): the effective value through defaults, two modules and
main with provenance (the modules above the main file); an edit, a new
module and its removal reaching the prop through the watcher (bounded loop);
a value a module sets locked as "Set in <file>" (also for a reset), writes to
the main file's own literal, insertion into main (comments kept), removal
instead of pinning against the defaults' value and the built-in, re-insertion,
the computed lock with file and line (also for a reset), no external change
for the source's own writes, reset; a value set in a helper locked, a later
main statement written, under a symlinked `$CFG`; the writer's outcomes and
marks; a conflicting editor change (in the main file) resolved once (another
key changed), refused (the key changed: the conflict message, the editor's
content kept), `Unchanged` (the editor saved the new value) and a second
conflict refused; locks for a secret, a read-only main file, a read-only
module ("Set in") and a file kept at its last good settings; a map
key with dots; a state key in the state file, a second writer's change
arriving, reset; safe mode read-only, without even taking the lock. Unit
tests: `coerce_variant`, the
state file name, the shell's override variable. `tests/tk_items_settings.rs`
(the dconf backend) runs with feature `dconf`.

## 12. `shape`: the one corner radius

`hypertk::shape` (`crates/hypertk/src/shape.rs`, also `hypertk::Shape`) is
HyperTK's theme value for corners. HyperWM's `decoration:rounding` (logical
pixels) is the one radius every rounded element of an application takes, so
that the windows and the application look alike. The whole shape scale (extra
small to full) collapses to one rule:

> radius = min(rounding, half the element's shorter side)

- `radius(rounding, own, shorter_side)`, `pill(rounding, height)` (the same
  rule at the height: a fully round end when the rounding is large) and
  `group_inner(rounding, dp, shorter_side)`: the corners where two rows of a
  group meet are a quarter of the rounding (16 gives 4, 24 gives 6, 0 is
  square), capped like every radius; the one function that decides them, so
  changing the inner rule is a change in one place. While the rounding is
  unknown (`UNKNOWN`, -1: no compositor or no answer; also NaN or negative)
  `radius` returns `own` (the designed radius), `pill` half the height and
  `group_inner` 4 dp.
- `Shape` holds the value reactively (`Prop<f64>`, cloning shares it):
  `set_rounding`, `set(Option<f64>)`, `follow(source)` (bind to another
  value, as an application follows its compositor service), and the tracked
  `radius`, `pill`, `group_inner`, `is_known`. The binding helpers
  `bind_radius`, `bind_pill`, `bind_group_inner`, `bind_rectangle` and
  `bind_pill_rectangle` bind a `Prop<f32>` radius (or a `Rectangle`'s, with its
  own size as the sides), so a mounted element changes when the value does.
- Circles are not rounded rectangles and do not use it: an element that is
  intentionally a circle (round icon and close buttons, radio buttons, avatars)
  sets its radius to half its side.
- Where the value comes from: an application connects `hypertk-svc-hyperwm`
  and calls `Hyperwm::follow_rounding(|rounding| shape.set(rounding))` (read
  at start, followed through `configreloaded`; without HyperWM the shape stays
  unknown and elements keep their designed radii). The toolkit itself has no
  controls: the applications' control sets (hyper-settings' `Parts`,
  hyper-dialog, the shell's `ScreenProfile`) bind their shapes to a `Shape`.
- Tests: `shape::tests` (unknown keeps the designed radius, 0 is square, a large
  value caps at half the shorter side, the quarter rule at 0, 16 and 24, a
  change of the value updates bound rectangles).
