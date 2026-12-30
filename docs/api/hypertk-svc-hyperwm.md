# `hypertk-svc-hyperwm`: the binding contract (batch 2)

Version 0.0.1. Owner: the svc-hyperwm build agent. Binding as `docs/API.md`
section 2 says: implement exactly the public items of
`crates/svc-hyperwm/src`; where something cannot work as written,
implement the closest working form and report it under `contract_issues`.

## 1. What it is

HyperWM's IPC, written from its sources (read for the formats only, no
code translated), all below `crates/compositor/src/`: `ipc/s1/s1.rs`
(request parsing, flags, batches), `ipc/s1/unix.rs` (framing, limits,
timeouts), `ipc/s1/commands.rs` (every reply format), `ipc/s2/s2.rs` and
`ipc/s2/unix.rs` (event lines, peer queues), and every `post_event` call
(the event list). The QML shell's compositor module, Quickshell's
`Quickshell.Hyprland` (`dispatch`, `monitors`, `workspaces`, `toplevels`,
`focusedMonitor`, `rawEvent`, `refresh*`), and the shell's `hyperctl -j`
command lines (`devices`, `workspacerules`, `getoption`, `locked`,
`monitors`) map onto `Hyperwm` and `Ipc`.

Settings are not part of this crate: HyperWM keeps its configuration in Lua
files (`hyperwm.lua`, its `.d` modules and the packaged defaults, described in
HyperWM's docs/CONFIG.md) and reloads by itself after one of its files changes
(followed here through `configreloaded`). The crate has no method that changes
a setting. HyperWM's IPC has `keyword` and `eval` (and `repl`), which set
run-time values over the files that are never saved, and the reports
`j/configsources`, `j/configfiles` and `j/configerrors` (where each value comes
from, which files loaded, which entries HyperWM refused); all of them go through
`Ipc::request` (or `request_json`), and the crate has no typed method for them.

Dependencies (manifest): `hypertk-core`, `async-io` (request sockets as
`Async<UnixStream>`; the futures are polled on hypertk-core's local
executor, the I/O driven by async-io's reactor thread, as zbus does),
`futures-lite`, `serde` (+ derive), `serde_json`, `rustix`, `log`. No
dependency on the `hypertk` crate. `#![deny(unsafe_code)]`.

Threading: `Ipc`, `SocketPaths`, `Address`, `Event`, the models are
`Send + Sync`; `Hyperwm` (cheap `Clone`, an `Rc`) and `Subscription` are
`!Send`. Callbacks follow API.md section 2: never call them while holding a
`RefCell` borrow; a callback may drop its own subscription or the service.

## 2. Sockets and framing

- Paths: `$XDG_RUNTIME_DIR/hyperwm/$HYPERWM_INSTANCE_SIGNATURE/.socket.sock`
  (requests) and `.socket2.sock` (events); when `XDG_RUNTIME_DIR` is unset,
  `/run/user/<uid>/hyperwm/...` with the process's real user id (hyperctl's
  fallback, `crates/ctl/src/environment.rs`).
  `SocketPaths::from_lookup` returns `None` when
  `HYPERWM_INSTANCE_SIGNATURE` is unset or empty, and when
  `XDG_RUNTIME_DIR` is set but empty: HyperWM refuses to start with an
  empty value (`crates/compositor/src/main.rs`), so no instance can be
  there (hyperctl would look under `/hyperwm`);
  `SocketPaths::from_lookup_with_uid` takes the fallback's user id instead
  of asking the kernel.
- **Request**: connect (non-blocking), write the request in one piece,
  then read until EOF (the compositor closes after the reply; it reads
  until `EAGAIN`, so a request must not be split across writes with
  pauses; do not `shutdown` before writing completes). The whole exchange
  is bounded by `REQUEST_TIMEOUT` (5 s; `ErrorKind::TimedOut`). Replies are
  UTF-8 (invalid bytes replaced). HyperWM drops a connection that sends
  nothing for 5 s and refuses requests over 1 MiB.
- **Flags**: a request `F/command` with flag characters before the first
  `/` (only when no space precedes it): `j` JSON, `r` refresh, `a` all,
  `c` config, `f` follow (not used here, and refused inside a batch).
  `request_json` prefixes `j/`.
- **Batch**: `[[BATCH]]` + commands joined by `;`; inside a command `;`
  and `\` are escaped as `\;` and `\\`; each command carries its own flags
  (`j/clients`); the reply is the replies joined by `"\n\n\n"`.
- **Commands used** (exact text): `j/monitors`, `j/monitors all`,
  `j/workspaces`, `j/activeworkspace`, `j/clients`, `j/activewindow`,
  `j/layers`, `j/devices`, `j/workspacerules`, `j/getoption <name>`,
  `j/locked`, `j/submap`, `j/version`, `dispatch <name> <argument>`.
  `dispatch` uses HyperWM's classic syntax: the dispatcher's name, then
  after the first space its whole argument (`dispatch workspace 2`,
  `dispatch focusmonitor DP-1`, `dispatch exec kitty`). The reply is `ok`
  on success, otherwise the dispatcher's error text (for an unknown name
  `Invalid dispatcher, requested "NAME" does not exist`, from
  `config/dispatchers/registry.rs`), which becomes
  `IpcError::Command(reply)`. A JSON request whose reply is not JSON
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
- Every event HyperWM shares with the classic event list is an `Event`
  variant (the stub lists them with their formats; `v1` and `v2` forms are
  separate variants). Unknown names and known names whose data does not
  parse become `Event::Unknown { name, data }`, never an error. HyperWM's
  own events have no typed variant and arrive that way:
  `bottomswipe>>begin,MONITOR,TIME,X,Y`, `>>move,TIME,DX,DY`,
  `>>end,TIME,DX,DY` and `>>cancel` (`managers/input/touch.rs`; the shell
  listens for them), `backgroundwindow>>ADDRESS,ENTERED,PID,FREEZABLE,APP_ID`
  and `backgroundthaw>>PID` (`home/background.rs`).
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

- `Hyperwm::connect_to(event_loop, paths)`: connect the event socket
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
  (also HyperWM dropping a peer whose queue overflowed 64 events), or a
  connect failure: state `Disconnected` (`Change::Connection`), models kept
  as they were (stale) until the next fetch; then reconnect attempts: an
  inotify watch (hypertk-core `watch_path`) on the instance directory for
  `CREATE`/`MOVED_TO` of `.socket2.sock` triggers one immediately, and a
  timer retries at 250 ms, doubling to at most 5 s (no timer runs while
  connected). On reconnect: full fetch, `Connected`.
- Requests that the service does not wrap: `ipc()` returns the `Ipc`;
  `dispatch` is an async method (classic `NAME ARGUMENT`);
  `dispatch_detached` spawns a detached task and logs failures, with the
  dispatcher's error text, through `log::warn!`.
- **Subscriptions**: `subscribe(callback)` and `subscribe_events(callback)`
  return a `Subscription` that removes the callback on drop (`detach()`
  keeps it). Callbacks are called in subscription order.

- **The window corner radius**: `ROUNDING_OPTION` (`decoration:rounding`,
  logical pixels). `follow_rounding(callback)` watches the option and calls
  `callback(Option<f64>)` at once with the value known now (`None` before the
  first answer or when the option is unknown), then after every change of it
  (also through a `configreloaded` that changed it) and when the connection
  comes or goes; an unchanged value is not repeated. `rounding()` is the
  watched option as a non-negative number. Applications without the service's
  event loop read the option once with `Ipc::get_option`.

## 5. Tests and where their expectations come from

- Unit tests: `Event::parse` for every variant, with lines built from the
  `format!` strings of the `post_event` calls in HyperWM's sources (commas
  in titles, empty `activewindowv2`, `>>` inside data, 1024-byte cut lines,
  unknown names and HyperWM's own events as `Unknown`);
  `SocketPaths::from_lookup_with_uid` (with, without and with an empty
  `XDG_RUNTIME_DIR`); `Address` parsing and display; model parsing of
  replies transcribed from the format strings in `ipc/s1/commands.rs`
  (with a numbered and a special workspace, `null` and array `*BlockedBy`,
  the bare `none`, an unescaped `str` option, `{}` active window, nested
  layers, a kiosk output, `j/version`'s `0.0.1`); batch escaping and reply
  splitting per `s1.rs` (classic `dispatch exec a; b`, `\;` and `\\`).
- Service tests without a compositor (integration tests): a fake HyperWM
  in the test (two `UnixListener`s in a `hypertk_core::testing::ShortTempDir`
  on a thread) answering the request socket from canned replies and writing
  event lines; the service on an `EventLoop` in the test: first fetch,
  event-driven updates and coalesced re-fetches (count requests), raw event
  delivery order, `Unknown` events, disconnect (close the event socket) and
  reconnect (recreate it: the inotify path), `Change` sequences, watched
  options re-fetched on `configreloaded`. The fake answers `dispatch ...`
  with `ok` and `eval` with HyperWM's refusal. Every wait has a timeout.
- Rig test (`#[ignore = "needs the rig: cargo xtask rig run -- cargo test -p
  hypertk-svc-hyperwm -- --ignored"]`): against the nested HyperWM:
  connect from the rig's environment, monitors and workspaces non-empty,
  `j/version` parses (`version` starts with `0.`), `dispatch workspace N`
  produces `workspacev2` and updates `active_workspace()`, an unknown
  dispatcher's error text comes back, a `getoption` of `general:gaps_out`
  parses and is fetched again after `reload` (`configreloaded`), and
  `eval` is refused. The expected values are the compositor's own replies
  (and `hyperctl -j` run inside the rig, when present, must give the same
  JSON).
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
  text that HyperWM writes around `locked` and `devices`); `Ipc::request`
  refuses a request over 1 MiB with `InvalidInput` before connecting.
- **Kiosk outputs.** `j/monitors` lists a kiosk output with and without
  `all`, after the desktop's monitors, with `"kiosk": true` after
  `hardwareDetails` (`get_monitor_data` in `ipc/s1/commands.rs`); every
  other monitor has no such key. `Monitor::kiosk` is `false` when the key
  is absent. A kiosk output is not part of the desktop: consumers that list
  desktop outputs skip it. `j/clients` leaves kiosk windows out.
- **`OptionValue::parse_reply`** takes the unescaped fallback for the string
  kinds (`str`, `custom`, `css`, `gradient`, `font_weight`); `set` may be a
  boolean or a number.
- **Reconnection.** The inotify watch on the instance directory is installed
  at connect time (again at every timer tick while it is missing, for a
  compositor whose directory does not exist yet) and stays for the service's
  lifetime; the reconnect timer runs only while `Disconnected`. A watch event
  for `.socket2.sock` resets the backoff to 250 ms, because the socket may
  exist before it listens.
- **Dropping**: the last clone of `Hyperwm` removes the event socket, the
  timers, the watch and the in-flight request; a callback may drop clones or
  its own subscription. A callback that is re-entered while it runs is
  skipped (and logged), never called recursively.
