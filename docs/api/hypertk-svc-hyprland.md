# `hypertk-svc-hyprland`: the binding contract (batch 2)

Version 0.0.1. Owner: the svc-hyprland build agent. Binding as `docs/API.md`
section 2 says: implement exactly the public items of
`crates/svc-hyprland/src`; where something cannot work as written,
implement the closest working form and report it under `contract_issues`.

## 1. What it is

Hyprland's IPC **as of 0.57.2**, written from its sources (BSD-3-Clause,
read for the formats only, no code translated): `src/ipc/s1/S1.cpp`
(request parsing, flags, batches), `src/ipc/s1/Unix.cpp` (framing),
`src/ipc/s1/Commands.cpp` (every reply format), `src/ipc/s2/S2.cpp` and
`Unix.cpp` (event lines), and every `Socket2::sock()->postEvent` call in
`src/` (the event list). HyperWM answers the same protocol. QML's
`Quickshell.Hyprland` (`dispatch`, `monitors`, `workspaces`, `toplevels`,
`focusedMonitor`, `rawEvent`, `refresh*`) and the shell's `hyprctl -j`
command lines (`devices`, `workspacerules`, `getoption`, `locked`,
`monitors`) map onto `Hyprland` and `Ipc`.

Dependencies (manifest): `hypertk-core`, `async-io` (request sockets as
`Async<UnixStream>`; the futures are polled on hypertk-core's local
executor, the I/O driven by async-io's reactor thread, as zbus does),
`futures-lite`, `serde` (+ derive), `serde_json`, `rustix`, `log`. No
dependency on the `hypertk` crate. `#![deny(unsafe_code)]`.

Threading: `Ipc`, `SocketPaths`, `Address`, `Event`, the models are
`Send + Sync`; `Hyprland` (cheap `Clone`, an `Rc`) and `Subscription` are
`!Send`. Callbacks follow API.md section 2: never call them while holding a
`RefCell` borrow; a callback may drop its own subscription or the service.

## 2. Sockets and framing

- Paths: `$XDG_RUNTIME_DIR/hypr/$HYPRLAND_INSTANCE_SIGNATURE/.socket.sock`
  (requests) and `.socket2.sock` (events). `SocketPaths::from_lookup`
  returns `None` when either variable is unset or empty.
- **Request**: connect (non-blocking), write the request in one piece,
  then read until EOF (the compositor closes after the reply; it reads
  until `EAGAIN`, so a request must not be split across writes with
  pauses; do not `shutdown` before writing completes). The whole exchange
  is bounded by `REQUEST_TIMEOUT` (5 s; `ErrorKind::TimedOut`). Replies are
  UTF-8 (invalid bytes replaced). Hyprland drops a connection that sends
  nothing for 5 s and refuses requests over 1 MiB.
- **Flags**: a request `F/command` with flag characters before the first
  `/` (only when no space precedes it): `j` JSON, `r` refresh, `a` all,
  `c` config. `request_json` prefixes `j/`.
- **Batch**: `[[BATCH]]` + commands joined by `;`; inside a command `;`
  and `\` are escaped as `\;` and `\\`; each command carries its own flags
  (`j/clients`); the reply is the replies joined by `"\n\n\n"`.
- **Commands used** (exact text): `j/monitors`, `j/monitors all`,
  `j/workspaces`, `j/activeworkspace`, `j/clients`, `j/activewindow`,
  `j/layers`, `j/devices`, `j/workspacerules`, `j/getoption <name>`,
  `j/locked`, `j/submap`, `j/version`, `dispatch <args>`, `eval <lua>`.
  0.57 has no `keyword`: with the Lua configuration, `eval` runs Lua in the
  configuration state (`hl.config({...})`), and `dispatch X` is
  `return hl.dispatch(X)` (the shell's dispatch strings are already Lua:
  `hl.dsp.focus({ workspace = 2 })`); `ok...` replies are success, anything
  else `IpcError::Command(reply)`. A JSON request whose reply is not JSON
  (`unknown request`, `no such option`, `unsafe state`, `internal error`)
  is `IpcError::Command(reply)`, not `Json`.
- **Reply quirks** to accept: `j/devices` writes `"active_layout_index":
  none` (bare) when a keyboard has no layout index (`Devices::parse_reply`
  reads it as `null`); `j/getoption` writes some `str` values unescaped
  (`OptionValue::parse_reply` falls back to taking the text between the
  quotes); `j/activewindow` is `{}` without a window; `monitorID` of a
  workspace is a number or `null`; the `*BlockedBy` fields are `null` or
  arrays; `j/layers` nests `{MONITOR: {"levels": {"0": [...], "1": [...],
  ...}}}` and lists only mapped layers. Window addresses are `"0x..."` in
  JSON, bare hex in events and in `solitary`/`directScanoutTo`/`stableId`.

## 3. Events

- Lines `EVENT>>DATA\n`; DATA is at most 1024 bytes (cut), newlines in it
  are spaces. Read with a line buffer (lines may span reads; a partial line
  waits); parse with `Event::parse`.
- Every event of 0.57.2 is an `Event` variant (the stub lists them with
  their formats; `v1` and `v2` forms are separate variants). Unknown names
  and known names whose data does not parse become `Event::Unknown { name,
  data }` (e.g. `bottomswipe` from a patched compositor; the shell listens
  for it), never an error.
- Splitting DATA into fields (titles, classes and names may contain
  commas): fields that cannot contain commas are taken from their side
  first, the remaining field takes the rest. Hex addresses, numeric ids,
  `0|1` flags are comma-free; monitor names are taken as comma-free;
  layouts, keyboard names, classes, titles, workspace names may contain
  commas. So: `openwindow` = address, then workspace address up to the next
  comma, then class up to the next comma, then title = rest;
  `activewindow` = class up to the first comma, title = rest;
  `moveworkspacev2`/`activespecialv2` = monitor after the last comma,
  address up to the first comma, name = the middle; `workspacev2`,
  `createworkspacev2`, `destroyworkspacev2`, `renameworkspace`,
  `movewindowv2` (after the address), `focusedmon*` (after the monitor up
  to the first comma = monitor) split at the first comma; `activelayout` =
  keyboard up to the first comma, layout = rest; `monitor*v2` = id, name
  up to the next comma, description = rest; `screencastv2` = flag, type up
  to the next comma, name = rest; `windowtitlev2` = address, title = rest.
- `Event::name()` is the name on the wire.

## 4. The service

- `Hyprland::connect_to(event_loop, paths)`: connect the event socket
  (register its fd with `EventLoop::add_fd`, non-blocking reads), then
  fetch every model in **one batch request** (`j/monitors`, `j/workspaces`,
  `j/clients`, `j/activewindow`, `j/layers`, `j/devices`,
  `j/workspacerules`, `j/locked`, `j/submap`, plus `j/getoption` for each
  watched option) on a task of the loop's executor; state `Connecting`
  until it lands, then `Connected` (`Change::Connection`). Events that
  arrive before the first fetch are applied after it.
- **Keeping models current**: first the event callbacks
  (`subscribe_events`) run with the parsed event; then the service applies
  what the event carries directly (active window from `activewindowv2`;
  focused monitor and its active workspace from `focusedmonv2`; a monitor's
  active workspace from `workspacev2`; `activespecialv2` into that
  monitor's `special_workspace`; client `title` from `windowtitlev2`,
  `floating` from `changefloatingmode`, `pinned` from `pin`, workspace from
  `movewindowv2`; submap; removal of a closed window, destroyed workspace
  or removed monitor) and emits the matching `Change`; and it marks models
  dirty for re-fetch:
  | events | re-fetch |
  |---|---|
  | `openwindow`, `closewindow`, `movewindow*`, `windowtitle*`, `changefloatingmode`, `fullscreen`, `pin`, `minimized`, `togglegroup`, `moveintogroup`, `moveoutofgroup`, `urgent` | clients, workspaces |
  | `workspace*`, `createworkspace*`, `destroyworkspace*`, `moveworkspace*`, `renameworkspace`, `changeworkspaceid`, `activespecial*`, `focusedmon*` | workspaces, monitors |
  | `monitoradded*`, `monitorremoved*` | monitors, workspaces, layers, workspace rules |
  | `openlayer`, `closelayer` | layers |
  | `activelayout` | devices |
  | `configreloaded` | monitors, workspaces, clients, layers, devices, workspace rules, watched options |
  Dirty models are re-fetched together in one batch from an idle callback
  (bursts coalesce: at most one fetch in flight; dirt during a fetch causes
  one more after it). Each replaced model emits its `Change` only when it
  differs from the old value. `configreloaded` emits
  `Change::ConfigReloaded` after its fetch.
- `active_window()` is `None` for an empty `activewindowv2`; the focused
  monitor comes from `focusedmon*` and from the monitors' `focused` field
  after a fetch.
- `locked` is fetched on connect and on `refresh_locked()` only (no event
  exists). `refresh()` marks everything dirty.
- **Reconnection**: EOF, `EPIPE`, `ECONNRESET` or `HUP` on the event socket
  (also Hyprland dropping a peer whose queue overflowed 64 events), or a
  connect failure: state `Disconnected` (`Change::Connection`), models kept
  as they were (stale) until the next fetch; then reconnect attempts: an
  inotify watch (hypertk-core `watch_path`) on the instance directory for
  `CREATE`/`MOVED_TO` of `.socket2.sock` triggers one immediately, and a
  timer retries at 250 ms, doubling to at most 5 s (no timer runs while
  connected). On reconnect: full fetch, `Connected`.
- Requests that the service does not wrap: `ipc()` returns the `Ipc`;
  `dispatch`/`eval` are async methods; `dispatch_detached` spawns a
  detached task and logs failures with `log::warn!`.
- **Subscriptions**: `subscribe(callback)` and `subscribe_events(callback)`
  return a `Subscription` that removes the callback on drop (`detach()`
  keeps it). Callbacks are called in subscription order.

## 5. Tests and where their expectations come from

- Unit tests: `Event::parse` for every variant, with lines built from the
  `std::format` strings of the `postEvent` calls in Hyprland 0.57.2's
  sources (commas in titles, empty `activewindowv2`, `>>` inside data,
  1024-byte cut lines, unknown names); `SocketPaths::from_lookup`;
  `Address` parsing and display; model parsing of replies transcribed from
  the format strings in `src/ipc/s1/Commands.cpp` (with a numbered and a
  special workspace, `null` and array `*BlockedBy`, the bare `none`, an
  unescaped `str` option, `{}` active window, nested layers); batch
  escaping and reply splitting per `S1.cpp`.
- Service tests without a compositor (integration tests): a fake Hyprland
  in the test (two `UnixListener`s in a `hypertk_core::testing::ShortTempDir`
  on a thread) answering the request socket from canned replies and writing
  event lines; the service on an `EventLoop` in the test: first fetch,
  event-driven updates and coalesced re-fetches (count requests), raw event
  delivery order, `Unknown` events, disconnect (close the event socket) and
  reconnect (recreate it: the inotify path), `Change` sequences, watched
  options re-fetched on `configreloaded`. Every wait has a timeout.
- Rig test (`#[ignore = "needs the rig: cargo xtask rig run -- cargo test -p
  hypertk-svc-hyprland -- --ignored"]`): against the nested Hyprland:
  connect from the rig's environment, monitors and workspaces non-empty,
  `j/version` parses, `dispatch` of a workspace switch
  (`hl.dsp.focus({ workspace = 2 })`) produces `workspacev2` and updates
  `active_workspace()`, a `getoption` of `general:gaps_out` parses. The
  expected values are the compositor's own replies (and `hyprctl -j` run
  inside the rig, when present, must give the same JSON).
- Done: build, tests (the rig test passing in the rig too), clippy
  `-D warnings`, the glibc check.

## 6. Where the implementation settled

What the code does where the text above leaves room or had to change
(all of it is covered by the tests of section 5).

- **Connection states and changes.** `Connecting` is visible through
  `state()` only: `Change::Connection` is emitted for `Connected` and
  `Disconnected`, and `Disconnected` only when the service had been
  `Connected` (a connect that fails before its first fetch lands is silent).
  On the first fetch and on every reconnect the order is
  `Connection(Connected)`, then the models that differ, in the order of the
  batch (`Monitors`, `FocusedMonitor`, `Workspaces`, `Clients`,
  `ActiveWindow`, `Layers`, `Devices`, `WorkspaceRules`, `Option(..)`,
  `Locked`, `Submap`), then the changes of the events that arrived meanwhile.
- **The first fetch** runs on the loop's next iteration (an idle callback), so
  that `watch_option` and `subscribe` called right after `connect_to` are in
  the first batch. Batch order: monitors, workspaces, clients, activewindow,
  layers, devices, workspacerules, getoption (watched names, sorted), locked,
  submap; a partial fetch keeps that order and leaves out what is not stale
  (the active window, `locked` and the submap are only fetched by `refresh()`,
  on connect, and, for the first two, `refresh_locked()`).
- **A reply that is empty** (the compositor closed the connection without
  answering) or a batch whose reply does not split into one part per command
  is a failed fetch: the models keep their values, the dirt is kept, and the
  fetch is retried after 500 ms doubling to 5 s while the service is
  connected; a failed *first* fetch counts as a lost connection (reconnect
  with the same backoff, not reset by the failure). A reply that does not
  parse is logged (`log::warn!`) and that model keeps its value.
- **Events nothing is re-fetched for** (`activewindowv2`, `submap`): when a
  request that asks for that model is in flight, the model is marked stale
  again, because the compositor may have answered before the event.
- **Direct updates beyond the list above**: `closewindow`, `destroyworkspace*`
  and `monitorremoved*` (v1 and v2, idempotent) remove from the models; the
  focused monitor becomes `None` when its monitor is removed, and the active
  window when its window closes. `workspacev2` is applied to the focused
  monitor (the event is only sent for a focus change), `focusedmonv2` also
  moves the `focused` flags of the monitors. `active_workspace()` answers from
  the monitor's reference when the workspace is not in the list yet (a
  workspace created by the same burst of events), with what the event told
  (address, id, type, name) and zeros elsewhere, until the re-fetch lands.
- **`j/layers` geometry** is a double on the wire; `Layer::{x, y, w, h}` are
  the nearest integers (half away from zero). Levels other than `0` to `3` are
  skipped. `j/submap`'s `default` is the empty string in the service and in
  `Event::Submap`.
- **`Ipc::batch`** returns the reply split at the first `"\n\n\n"` each time,
  parts not trimmed (a part may start or end with the newlines of the JSON
  text that Hyprland writes around `locked` and `devices`); `Ipc::request`
  refuses a request over 1 MiB with `InvalidInput` before connecting.
- **`OptionValue::parse_reply`** takes the unescaped fallback for the string
  kinds (`str`, `custom`, `css`, `gradient`, `font_weight`); `set` may be a
  boolean or a number.
- **Reconnection.** The inotify watch on the instance directory is installed
  at connect time (again at every timer tick while it is missing, for a
  compositor whose directory does not exist yet) and stays for the service's
  lifetime; the reconnect timer runs only while `Disconnected`. A watch event
  for `.socket2.sock` resets the backoff to 250 ms, because the socket may
  exist before it listens.
- **Dropping**: the last clone of `Hyprland` removes the event socket, the
  timers, the watch and the in-flight request; a callback may drop clones or
  its own subscription. A callback that is re-entered while it runs is
  skipped (and logged), never called recursively.
