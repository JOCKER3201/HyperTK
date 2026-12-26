# `hypertk-a11y` (batches 2 and 6): the accessibility contract

Version 0.0.1. One agent (`a11y`) owns `crates/a11y` entirely (its
manifest included; it may add workspace dependencies it needs, such as
`unicode-segmentation` for grapheme lengths and `async-io`/`futures-lite`
for tests). The stubs in `crates/a11y/src/` are binding with their doc
comments; this document adds the lifecycle details, the mapping to
accesskit, threading, the reserved client side and the tests.
`docs/API.md` section 2 applies. Sources: `accesskit` 0.25.2,
`accesskit_unix` 0.24.2, `accesskit_atspi_common` 0.21.2 in the cargo
registry (MIT OR Apache-2.0; read them, do not copy them).

## 1. Shape

- [`NodeDesc`] (in `node.rs`) is the toolkit's description of one node,
  independent of `hypertk`'s item types and of accesskit's API; the
  toolkit (group B of `docs/api/hypertk.md`) builds [`TreeUpdate`]s from
  its items. Node ids are item ids; ids with `NodeId::RESERVED_BIT` are
  this crate's own (text runs).
- [`Adapter`] (in `adapter.rs`) is one window: an `accesskit_unix::Adapter`
  plus the conversion. It is `!Send`; `accesskit_unix` runs its own
  executor thread with `zbus` (async-io, the workspace's zbus 5) and calls
  the handlers there.
- Handlers → main thread: `Adapter::new` creates a
  `hypertk_core::EventLoop::channel` (or waker) and gives accesskit
  handlers that only send `AdapterEvent`s through it; `on_event` runs on
  the loop's thread. No accesskit callback ever touches main-thread state.

## 2. Lifecycle

As the module documentation of `adapter.rs` states. Details:

- `ActivationHandler::request_initial_tree` returns `None` and sends
  `AdapterEvent::Activated`; `needs_full_tree` becomes true. accesskit
  requires that the first `update_if_active` after activation carries a
  full tree (root in `TreeInfo`, every node): `Adapter::update` passes
  `full = true` until a full update was handed over.
- `DeactivationHandler::deactivate_accessibility` sends `Deactivated`;
  `is_active` becomes false; the next activation asks for a full tree
  again.
- `ActionHandler::do_action` sends the raw `accesskit::ActionRequest`
  through the channel; the conversion to an [`ActionRequest`] (section 3;
  requests on a reserved text-run id are redirected to its field; unknown
  actions are logged at `debug` and dropped) happens on the loop's thread,
  where the adapter's copy of the text layout lives, and the result is
  delivered as `Action`.
- `update(build)`: when active, `build(full)`, conversion, then
  `accesskit_unix::Adapter::update_if_active(|| update)`; the
  `TreeUpdate::tree` is `Some(TreeInfo { root, toolkit_name:
  Some("HyperTK"), toolkit_version: Some("0.0.1") })` when `root` is set;
  `tree_id` is `TreeId::ROOT`.
- Validation. `accesskit` panics on an update that does not fit its tree
  (a child that does not exist, two parents, an orphan, a missing root or
  focus). The adapter keeps the shape of the tree it handed over and checks
  every update against it first: a bad update is logged at `error` and
  dropped, nothing changes. A refused partial update makes the adapter ask
  for a full tree (`needs_full_tree()` is true and an
  `AdapterEvent::Activated` is delivered once); a refused full update only
  leaves `needs_full_tree()` true (no event, so that a toolkit that keeps
  building bad trees does not loop). A focus that is not in the tree falls
  back to the root (logged at `debug`).
- `set_window_focused` → `update_window_focus_state`.
- `AdapterOptions::app_name`: `accesskit_unix` 0.24 names the application
  after the executable's file name and has no API to change it, so the
  option is only logged. The root node's name is `window_title` when the
  toolkit gives the root no name.
- **Limits of `accesskit_unix` 0.24** (no HyperTK code can change them
  without patching that crate; recorded in batch 3):
  - `org.a11y.atspi.Accessible.GetRoleName` is not implemented: its
    `Accessible` interface (`src/atspi/interfaces/accessible.rs`) has
    `GetRole` and `GetLocalizedRoleName` only, so a direct D-Bus call of
    `GetRoleName` fails with `UnknownMethod`. Clients that go through
    libatspi are not affected in practice: `atspi_accessible_get_role_name`
    names the role from `GetRole` on the client side. `GetLocalizedRoleName`
    returns the node's `role_description`, which HyperTK does not set (it
    would need translated role names), so it is empty; `GetRole` returns
    the mapped role of section 3.
  - The application's name (`org.a11y.atspi.Application`, the root's
    `Name`) is the executable's file name; `AdapterOptions::app_name` is
    only logged (above). `ToolkitName` and `Version` come from
    `TreeInfo` (`HyperTK`, `0.0.1`).
- `set_root_window_bounds` is not called (Wayland gives no window
  position; accesskit documents it as X11-only).

## 3. Mapping

| HyperTK | accesskit |
|---|---|
| `NodeId(n)` | `accesskit::NodeId(n)` |
| `Role::X` | `accesskit::Role::X` of the same name, except: `Group` unnamed → `GenericContainer` (AT-SPI hides it and shows its children in its place), named → `Group`; `ToggleButton` → `Button` with toggled state (AT-SPI: toggle button); `GridCell` → `Cell`; `Separator` → `Splitter` (accesskit 0.25 has no separator role; AT-SPI reports a separator); `Unknown` → `Unknown` |
| `name`, `description`, `value`, `placeholder` | `set_label`, `set_description`, `set_value`, `set_placeholder` (empty strings are not set; `value` never for `PasswordInput`). accesskit takes the text of a `Label` from its value, so a `Label` without a `value` gets its `name` as value too |
| `numeric` | `set_numeric_value`, `set_min_numeric_value`, `set_max_numeric_value`, `set_numeric_value_step` |
| `states`: `CHECKABLE` (+`CHECKED`/`MIXED`), `PRESSED` (toggle buttons) | `set_toggled(Toggled::True/Mixed/False)` |
| `SELECTABLE` (+`SELECTED`) | `set_selected(bool)` |
| `EXPANDABLE` (+`EXPANDED`) | `set_expanded(bool)` |
| `DISABLED`, `READ_ONLY`, `HIDDEN`, `BUSY`, `MODAL`, `REQUIRED`, `MULTISELECTABLE` | `set_disabled`, `set_read_only`, `set_hidden`, `set_busy`, `set_modal`, `set_required`, `set_multiselectable` |
| `INVALID` | `set_invalid(Invalid::True)` |
| `FOCUSABLE` | `add_action(Action::Focus)` |
| `actions` | `add_action` of `Click`, `Focus`, `Increment`, `Decrement`, `Expand`, `Collapse`, `ScrollUp/Down/Left/Right`, `ScrollIntoView`, `SetValue`, `SetTextSelection`, `ReplaceSelectedText`, `ShowContextMenu` |
| `bounds` (window logical px) | `set_bounds(Rect { x0, y0, x1, y1 })` in the same units |
| `children` | `set_children` (text fields get their text run appended) |
| `orientation`, `level`, `position_in_set` | `set_orientation`, `set_level`, `set_position_in_set` + `set_size_of_set`; accesskit counts levels and positions from zero, so the one-based values are lowered by one (AT-SPI adds one back) |
| `text` (not for `PasswordInput`) | child nodes `Role::TextRun` (the first has the id `NodeId(n | RESERVED_BIT)`), each with `set_value(text)`, `set_character_lengths` (UTF-8 lengths of each grapheme), `set_word_starts` (the character indices where the segments of `unicode_segmentation`'s `split_word_bound_indices` that contain an alphanumeric character start) and the field's bounds, and on the field `set_text_selection(TextSelection { anchor: TextPosition { node: run, character_index }, focus: ... })` converted from byte offsets. One run holds one line (its line break at the end, `"\r\n"` counting as one character) and at most 255 characters (accesskit's consumer indexes characters of a run with a `u8`): longer lines and texts of several lines become several runs, runs of one line linked with `set_next_on_line`/`set_previous_on_line`, and a text that is empty or ends with a line break ends with an empty run (where the caret can be). The further runs have the run number in bits 48 to 62 of their id (`NodeId(n | RESERVED_BIT | (k << 48))`), so a text field needs an id below 2^48 (the toolkit's item counters are); a field with a larger id exports no text runs. A byte offset on the boundary of two runs is the start of the later run; one in the middle of a grapheme is rounded down |
| `TreeUpdate::focus` | `TreeUpdate::focus` (`FOCUSED` is derived by AT-SPI from it) |

Action requests back (the adapter's copy of the layout of each text field's
runs turns run positions back into byte offsets; a position in an unknown run
drops the request): `Click`, `Focus`, `Blur`, `Increment`,
`Decrement`, `Expand`, `Collapse`, the four scrolls, `ScrollIntoView`,
`ShowContextMenu` map one to one; `SetValue` with
`ActionData::Value(s)` → `Action::SetValue(s)`, with
`ActionData::NumericValue(v)` → `SetNumericValue(v)`;
`SetTextSelection(TextSelection)` → byte offsets of the run's graphemes;
`ReplaceSelectedText` with `ActionData::Value(s)`.

## 4. Batch 6: the AT-SPI client

Binding: the public items of `src/client.rs` with their doc comments (the
module docs fix the connection steps, the match rules and event
registrations, what happens without an accessibility bus, how a focus is
resolved, the caret stand-in for a missed focus event and the
editable/password/multi-line rules; `src/client/roles.rs` implements those
rules on `atspi`'s `Role`, `State` and `Interface` and is written). It
replaces the plan batch 2 reserved here. Behaviour learnt from the QML
runtime's `AccessibleFocus` (`Modules/Keyboard/AtSpiBridge.qml`, HyperDE's
runtime patch; nothing translated); D-Bus names and signatures from the
AT-SPI2 interface descriptions as `atspi` 0.29 restates them.

**Ownership.** One build agent, slug **`atspi-focus`**: `src/client.rs`,
`src/client/` (it may change `roles.rs` and add private submodules), the
test `tests/focus_client.rs` (created empty by the contract phase so that
the manifest's target exists) with `tests/focus_support/`. Final:
`Cargo.toml` (new: `atspi` 0.29 with only `proxies`, `hypertk-dbus`,
`zbus`, `futures-lite`; dev: `hypertk-dbus` with `testing`) and the lines in
`src/lib.rs`. Request to the integration (HyperTK's root manifest, which no
build agent changes): `atspi` is the only dependency of a crate that is not
in `[workspace.dependencies]` (docs/API.md section 1 wants every third-party
crate there); add `atspi = { version = "0.29", default-features = false,
features = ["proxies"] }` to the root and make the crate's line
`atspi.workspace = true` (0.29.0 is in the lock file already; nothing
changes in the build). No other file of the crate. The crate stays
`#![forbid(unsafe_code)]` (`std::process::id()` for the own pid).

**Threading.** `FocusTracker` is `!Send`; its D-Bus work runs as tasks on
`hypertk-core`'s local executor through `hypertk_dbus::Bus` (the session
bus the caller gives, and a private connection to the accessibility bus
opened with `Bus::connect_address`), signals through
`hypertk_dbus::SignalWatch`, the owner of `org.a11y.Bus` through
`hypertk_dbus::NameWatch`, the retry through a `hypertk_core::Timer` that
runs only while enabled and unavailable with `org.a11y.Bus` owned. The
atspi proxies (`AccessibleProxy`, `TextProxy`, `ComponentProxy`,
`ApplicationProxy`, `RegistryProxy`, `StatusProxy`, `BusProxy`) are built
on those zbus connections with `cache_properties(No)`; nothing blocks.

**The shell's use (P4).** The keyboard enables the tracker only while the
keyboard could show (tablet mode), as `AtSpiBridge.qml`'s
`trackingEnabled`; `FocusEvent::FocusChanged` / `CaretMoved` /
`FocusLost` map to `focusMoved` / `caretMoved` / `focusLost`;
`FocusedObject::{editable, role.as_str(), password, multiline}` to
`editableFocused`, `role`, `password`, `multiline`; `sender + path` is the
object key. `FocusOptions::default()` (accessibility turned on, own process
ignored).

**Without accessibility at all** (`org.a11y.Bus` absent, for example
at-spi2-core not installed): the status is `Unavailable(NoBus)`, no timer
runs, and the tracker connects when the name appears. With `IsEnabled`
false and `turn_on_accessibility` false, GTK applications still report
(they always do) and Qt/Chromium ones do not.

**As built (atspi-focus).** Where the implementation settles what the module
docs leave open, or differs:

- `GetRole`, `GetState`, `GetInterfaces` and `GetApplication` are called
  through `AccessibleProxy::inner()` and converted in `client/resolve.rs`:
  `atspi` 0.29's deserialisers fail the whole call on a state bit, interface
  name or role it does not know. Unknown state bits and interfaces are
  dropped, an unknown role is `Role::Invalid` (`FocusRole::Other`, the raw
  number stays in `atspi_role`). The other calls go through `atspi`'s
  proxies (`Name`, `ToolkitName`, `Component`, `Text`, `Registry`, `Bus`,
  `Status`).
- `Cargo.toml` names `atspi` with its version and features directly; the
  request to move it into the root `[workspace.dependencies]` stands.
- `accessibility_enabled` and `set_accessibility_enabled` are public in
  `hypertk_a11y::client`; the crate root re-exports the types only.
- A connection attempt that finds no accessibility bus is made once more at
  once when `org.a11y.Bus` changed owner while it ran; other failures wait
  for the retry timer. A failed attempt keeps the status `Unavailable`
  between retries (no `Connecting` flapping every 10 s).
- Connecting to the accessibility bus (`Bus::connect_address`, whose
  handshake zbus does not bound) is bounded to 5 s: a peer that accepts the
  socket and never answers is given up as `Unavailable(NoBus)`, followed by
  the usual retries.
- A registry that leaves, or a connection that closes, while the
  `RegisterEvent` calls are in flight is noticed before `Available` is
  reported (the connection's monitor has ended, or the registry's owner
  watch knows it has no owner): the attempt ends as `Unavailable(Lost)`
  instead of reporting `Available` on a dead registry, and the retries
  follow.
- The closing of the accessibility bus connection is noticed by a task that
  reads the connection's message stream (any error or the end of the stream
  is `Unavailable(Lost)`); the registry's owner is watched with a
  `NameWatch` on that connection. `NameOwnerChanged` of the bus driver is
  also watched: the focused object's application leaving the bus is a
  `FocusLost`, and its cached process ID is forgotten.
- Registering succeeds when at least one of the three events was accepted
  (the others are logged at `warn`); only the accepted ones are
  deregistered. Events are deregistered when the connection is dropped for
  any reason (disabling, dropping the tracker, a newer attempt, a stale
  attempt that finished after it was replaced), by a guard that sends
  `DeregisterEvent` as it drops.
- A resolution that fails (the object is gone, a call does not answer in
  5 s) clears the focus with `FocusLost` when there was one; a resolution
  for the caret stand-in that finds no `focused` state changes nothing, and
  caret events are not taken for a stand-in while another resolution runs.
- Caret refreshes and resolutions are numbered; a result that arrives after
  a newer event of either kind is dropped.

## 5. Tests

- Conversion (unit tests, no bus): every row of section 3 on a
  `NodeDesc` → the `accesskit::Node`'s getters (`role`, `label`,
  `toggled`, `is_disabled`, `bounds`, `children`, `supports_action`, ...);
  a text field with `"héllo wörld"` and a selection gives the run with
  character lengths `[1, 2, 1, 1, 1, 1, 1, 2, 1, 1, 1]`, word starts
  `[0, 6]` and the selection's `character_index`es; a password field
  exports neither text nor run; an `accesskit::ActionRequest` of each kind
  converts back (text-run targets redirected).
- Lifecycle (two integration tests, `harness = false`, one scenario in
  `tests/common`, one process each because accesskit's thread binds to the
  first session bus it sees): `main` starts a private
  `dbus-daemon --nofork --print-address` with its own configuration (no
  service activation) in a `ShortTempDir` ("skipped" without `dbus-daemon`
  in `PATH`), clears the environment of the process (only `PATH`, a private
  `XDG_RUNTIME_DIR` and `HOME`, `DBUS_SESSION_BUS_ADDRESS` of the private
  bus) before any thread starts, creates the `EventLoop` and runs the
  scenario in `EventLoop::block_on`, with a watchdog that kills the children
  and aborts after 60 s. `atspi_system` uses the installed
  `at-spi-bus-launcher --launch-immediately` and the registry daemon it
  activates (children in a process group of their own, killed afterwards;
  "skipped" when either is missing; the test switches `org.a11y.Status`
  `IsEnabled` on and off through `Properties.Set`); `atspi_stub` serves
  `org.a11y.Bus`, `org.a11y.Status` (`IsEnabled`, `ScreenReaderEnabled`) and
  a registry (`org.a11y.atspi.Socket.Embed`, the root's `GetChildren`) with
  zbus on the same bus. The scenario acts as an assistive technology
  (`org.a11y.atspi.Accessible`, `Text`, `Action`, `Application`): before
  activation `update` builds nothing; after `Activated` a full tree is
  sent; it checks the toolkit name, the window's name and role, the
  children's names and roles in order (button, label, named group, toggle
  button with its pressed state, text field, an unnamed group's hoisted
  child), the focused state, the text field's text, caret and selection in
  characters, `Action.DoAction(0)` arriving as `AdapterEvent::Action(Click)`,
  `Text.SetCaretOffset` arriving as a selection in bytes, a partial update
  renaming the label, a refused update (a missing child) followed by
  `Activated` and a full tree, `IsEnabled` off (`Deactivated`, `update`
  builds nothing) and on again (a full tree, now a smaller one), and
  dropping the adapter removing the window.
- `update` before activation does not call `build`; after `Deactivated`
  neither.

## 6. Batch 6 tests: the AT-SPI client

`tests/focus_client.rs`, default harness, each test with its own two
`hypertk_dbus::testing::PrivateBus`es (a "session" and an "accessibility"
bus; "skipped" when `dbus-daemon` is missing) and a 30 s watchdog, run in
`EventLoop::block_on`. Fakes served with zbus (`tests/focus_support/`):
on the session bus `org.a11y.Bus` at `/org/a11y/bus` with `GetAddress` (the
accessibility bus's address) and `org.a11y.Status` (`IsEnabled`,
`ScreenReaderEnabled`, read-write, recording sets); on the accessibility
bus a registry (`org.a11y.atspi.Registry` at `/org/a11y/atspi/registry`:
`RegisterEvent(s)`, `DeregisterEvent(s)`, recorded, optionally refusing)
and a fixture application on a connection of its own serving
`org.a11y.atspi.Accessible` (`GetRole`, `GetState`, `GetInterfaces`,
`GetApplication`, `Name`), `Application` (`ToolkitName`), `Text`
(`CaretOffset`, `GetCharacterExtents`), `Component` (`GetExtents`) at
several paths and emitting `org.a11y.atspi.Event.Object`
`StateChanged`/`TextCaretMoved` and `org.a11y.atspi.Event.Window`
`Deactivate` with the AT-SPI event body `(siiva{sv})`. The fixture runs in
the test process, so these tests set `ignore_own_process: false`, except
the one that checks the filter. Expected values: roles and states by
`atspi` 0.29's `Role`/`State` numbering, behaviour by the module docs
(sources named there), extents as the fixture serves them.

1. Enable with `IsEnabled` false → it is set true once; with true already
   → no set; disable → never set back to false.
2. `RegisterEvent` exactly for `object:state-changed:focused`,
   `object:text-caret-moved` and `window:deactivate`; status
   `Connecting` then `Available` (one `Status` event each); disable →
   three `DeregisterEvent`s, status `Disabled`.
3. Focus on an `Entry` (role 79) with `Focused|Editable` → `FocusChanged`;
   `focus()` has the sender, path, `atspi_role` 79, `role` `Entry`,
   editable, not password, not multi-line (`SingleLine` state), the
   application's name and toolkit, the fixture's pid, the extents and the
   caret (offset and both rectangles as served).
4. Rules: `PasswordText` (40) → password and editable; `Text` (61) without
   `Editable` and without `EditableText` → not editable; with
   `EditableText` in `GetInterfaces` → editable; `Paragraph` (73) with
   `Editable`, no line state → multi-line; `Terminal` (60) → editable and
   multi-line; `PushButton` → role `Other`, not editable.
5. `TextCaretMoved` of the focused object → caret refreshed (new offset
   and rectangle), `CaretMoved`; of another object → nothing.
6. Stand-in: tracking enabled after the field got the focus (no focus
   event): a caret move of an object with `Focused` → `FocusChanged`; of
   one without `Focused` → nothing; within 1 s after a focus event a caret
   move of another focused object → nothing.
7. `StateChanged("focused", 0)` of the focused object, and
   `Window.Deactivate` from its sender → `FocusLost`, `focus()` `None`.
8. A focus event superseding a slow resolution (the fixture delays
   `GetState` of the first object by 300 ms): only the second object ends
   up focused, one `FocusChanged` for it.
9. Own process: with `FocusOptions::default()` a focus event from the
   fixture (same pid) changes nothing.
10. No accessibility bus: `org.a11y.Bus` not served → `Unavailable(NoBus)`
    and no `RegisterEvent`; serving it afterwards → `Available` without a
    call from the test (the name watch). Registry refusing every event →
    `Unavailable(Refused(..))`. The registry's connection closing →
    `Unavailable(Lost)`, then `Available` again within `RETRY_INTERVAL` once it is back.
11. `accessibility_enabled` / `set_accessibility_enabled` read and write
    the fake's `IsEnabled`; without `org.a11y.Bus` they return an error.

**As built.** `tests/focus_client.rs` has 18 tests: the eleven above (item 6 as
two tests, the stand-in and the quiet time; item 10 as three, no bus, a
refusing registry and a lost registry) and four more: deregistering when
the tracker is dropped, the focus ending when the application leaves the bus, the loss of
the accessibility bus (`Unavailable(Lost)`), and disabling and enabling
again. The fixture's paths use underscores (object paths do not allow
hyphens). The unit tests of `client/resolve.rs` cover the state, interface
and rectangle conversions.
