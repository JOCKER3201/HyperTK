# `hypertk-svc-system`: the binding contract (batch 3)

Version 0.0.1. Binding as `docs/API.md` section 2 says: implement exactly
the public items of `crates/svc-system/src`; their doc comments are part of
this contract (each module's documentation states its behaviour). Where
something cannot work as written, implement the closest working form, keep
every dependant compiling (also hyper-shell-rust), and report it under
`contract_issues`.

## 1. What it is

The shell's system services over D-Bus: logind or elogind, UPower, power
profiles, MPRIS, the notification server, the system tray and DBusMenu.
NetworkManager, BlueZ and polkit are batch 4 (they will be modules of this
crate with their own contract). The services must give at least what the
QML shell reads from Quickshell's types (Panel and Lock:
`UPower.displayDevice` `percentage`, `state`, `isLaptopBattery`;
Notifications: `NotificationServer` and `Notification`'s `id`, `appName`,
`appIcon`, `desktopEntry`, `summary`, `body`, `urgency`, `resident`,
`transient`, `image`, `actions`, `invoke`, `dismiss`, `expire`, `closed`;
PanelTray and TrayButtons: `SystemTray.items` with `id`, `title`, `status`,
`icon`, `tooltipTitle`, `onlyMenu`, `hasMenu`, `activate`,
`secondaryActivate`, `scroll`, the menu through `QsMenuOpener`; the media
cards: `Mpris.players` with `identity`, `desktopEntry`, `isPlaying`,
`playbackState`, `trackTitle`, `trackArtist`, `trackArtUrl`, `length`,
`lengthSupported`, `position`, the `can*` flags, `togglePlaying`, `next`,
`previous`, `raise`; BatterySaverTile: the active profile; PowerMenu:
`loginctl poweroff|reboot|suspend` and the lock before suspend). Quickshell
is LGPL: its documentation and observed behaviour only.

Dependencies (final for batch 3; `crates/svc-system/Cargo.toml` belongs to
the contract phase): `hypertk-core`, `hypertk-dbus`, `hypertk-image`,
`zbus`, `serde`, `rustix`, `futures-lite`, `log`; dev: `hypertk-dbus`
(feature `testing`), `async-io`. `#![deny(unsafe_code)]`. No dependency on
the `hypertk` crate.

**Threading and pattern.** Every service is `!Send`, constructed with a
`&Bus` (`hypertk_dbus::Bus`; the shell passes `Bus::system().await?` or
`Bus::session().await?`, tests private buses), loads on the loop's local
executor, keeps plain getters current, and reports through
`subscribe(callback) -> Subscription`. Use `hypertk-dbus` for everything it
offers (property caches, name and namespace watches, owned names,
`SignalWatch` with its add-the-rule-first ordering, `Served` and
`Forwarder` for the two servers); hand-written zbus code only where it
offers nothing. Async methods return `hypertk_dbus::Error`. Callbacks
follow `docs/API.md` section 2.

## 2. Ownership for the build phase

`lib.rs` is final (written here).

| agent | files | tests |
|---|---|---|
| `svc-system-power` | `src/logind.rs`, `src/upower.rs`, `src/power_profiles.rs`, `src/mpris.rs` | `tests/power_*.rs` (+ `tests/power_support/`) |
| `svc-system-notify` | `src/notifications.rs`, `src/markup.rs`, `src/tray.rs`, `src/dbusmenu.rs` | `tests/notify_*.rs` (+ `tests/notify_support/`) |

Private submodules only inside a module's own directory
(`src/notifications/image.rs`, ...). `tray.rs` uses `dbusmenu::DbusMenu`
(same owner). Stubs start with `#![allow(unused_variables, dead_code)]`;
the owner removes it.

Build-phase note (svc-system-power): the helpers of the four power
modules (subscriber lists, waiting for a property cache) live in
`src/logind/shared.rs`, a `pub(crate)` submodule of `logind` (`lib.rs` is
fixed, so there is no crate-level `util` module); `upower`,
`power_profiles` and `mpris` use `crate::logind::shared`. The event details
the modules add to section 4 (what `Available`, `Connection` and `Seeked`
mean exactly, the order of signals) are in their module docs.

## 3. Interfaces and their sources

| module | bus | names and paths | written from |
|---|---|---|---|
| `logind` | system | `org.freedesktop.login1`, `/org/freedesktop/login1`, sessions `/org/freedesktop/login1/session/*` | `org.freedesktop.login1(5)` (installed man page; elogind has the same interface) |
| `upower` | system | `org.freedesktop.UPower`, `/org/freedesktop/UPower`, devices below `/org/freedesktop/UPower/devices/` | `org.freedesktop.UPower.xml`, `org.freedesktop.UPower.Device.xml` (installed interface documentation: property names, types, enum values) |
| `power_profiles` | system | `org.freedesktop.UPower.PowerProfiles` `/org/freedesktop/UPower/PowerProfiles`; fallback `net.hadess.PowerProfiles` `/net/hadess/PowerProfiles` | power-profiles-daemon's documented D-Bus interface (properties and methods as listed in the module docs) |
| `mpris` | session | `org.mpris.MediaPlayer2.*`, `/org/mpris/MediaPlayer2` | MPRIS D-Bus Interface Specification 2.2 |
| `notifications` | session | `org.freedesktop.Notifications`, `/org/freedesktop/Notifications` | Desktop Notifications Specification 1.2 |
| `markup` | | | Desktop Notifications Specification 1.2, "Markup" |
| `tray` | session | `org.kde.StatusNotifierWatcher` `/StatusNotifierWatcher`, items `/StatusNotifierItem` or the registered path, hosts `org.kde.StatusNotifierHost-<pid>-<n>` | the StatusNotifierItem specification; `kf6_org.kde.StatusNotifierWatcher.xml` and `kf6_org.kde.StatusNotifierItem.xml` (installed by KDE Frameworks 6) |
| `dbusmenu` | session | the item's `Menu` path, `com.canonical.dbusmenu` | the dbusmenu interface description (method, signal and property table and defaults) |

## 4. Semantics beyond the stubs' doc comments

**logind** (`logind.rs` module docs).
- The session object path from `GetSession`/`GetSessionByPID` is used
  for the cache and the signals (`Lock`/`Unlock` are signals of the
  session object, `PrepareForSleep`/`PrepareForShutdown` of the manager).
- `Inhibit` returns a `UNIX_FD`; the `Inhibitor` owns it (`OwnedFd`, moved
  out of zbus's `OwnedFd`); nothing else keeps a duplicate.
- `PrepareForSleep(true)` is delivered to subscribers before anything else
  happens; the shell takes a delay inhibitor at start, locks the screen on
  `PrepareForSleep(true)` and releases the inhibitor once locked (the
  QML shell's PowerMenu locks before suspending; logind's documentation
  describes the delay-lock pattern).

**UPower** (`upower.rs` module docs). The display device is created from
`GetDisplayDevice`'s path and kept for the service's life; devices are
`PowerDevice` handles that stay equal across property changes.

**Power profiles** (`power_profiles.rs` module docs). When both names have
owners, `org.freedesktop.UPower.PowerProfiles` wins; when the one in use
loses its owner and the other has one, the service switches
(`Available(true)` again after the reload).

**MPRIS** (`mpris.rs` module docs). A player whose name changes owner (the
same player restarted) is removed and added again (a new `Player`).

**Notifications** (`notifications.rs` module docs).
- The interface methods forward to the main thread with a
  `hypertk_dbus::Forwarder` (zbus interfaces are `Send`); the reply of
  `Notify` is the id the main thread assigned.
- `Notification` handles are kept by the server while tracked and dropped
  from its list when closed; the shell's store keeps its own references
  (the QML shell's `NotificationStore` marks every notification tracked).
- `image-data` conversion: rows of `rowstride` bytes, `channels` 3 or 4,
  `bits_per_sample` 8 only (others ignored), `has_alpha` with 4 channels;
  output premultiplied RGBA8 (`hypertk_image::Pixmap::from_straight_rgba` or
  the same arithmetic: `c · a / 255` rounded).

**Tray** (`tray.rs` module docs). The watcher's
`RegisteredStatusNotifierItems` lists the stored ids in registration order;
`StatusNotifierItemRegistered(id)` is emitted for new ids,
`StatusNotifierItemUnregistered(id)` when the owner leaves;
`IsStatusNotifierHostRegistered` is true while any registered host's owner
is on the bus. Methods of an item that answer `UnknownMethod` are not
errors for `context_menu`, `scroll` and `provide_activation_token` (logged
at debug, `Ok`).

**DBusMenu** (`dbusmenu.rs` module docs). `about_to_show` resolves after
the refresh; a menu the shell keeps open follows `LayoutUpdated` and
`ItemsPropertiesUpdated` live.

## 5. Tests and where their expectations come from

Fakes on private buses (`hypertk_dbus::testing::PrivateBus`; a second one
stands in for the system bus): zbus blocking connections serving the fake
interfaces (`serve_at`, `name`), on the test thread or a worker thread; the
code under test on an `EventLoop` in the test with bounded waits; the
expectations are the specifications and documentation of section 3 and the
QML shell's behaviour named in the module docs, never the code under test.

- **svc-system-power**:
  - logind: a fake manager and session (method signatures of the man
    page): `connect(None)` calls `GetSessionByPID` with this process's pid;
    `connect(Some("c7"))` calls `GetSession("c7")`; the session's
    properties (`Active`, `LockedHint`, `IdleHint` with `PropertiesChanged`)
    reach `session()` and `SessionChanged`; `Lock`/`Unlock` and
    `PrepareForSleep(true|false)` reach subscribers in order; `Can*`
    answers `yes`, `no`, `challenge`, `na` map to `CanAnswer`, and an
    unknown method gives `Na`; `power(Suspend, true)` calls
    `Suspend(true)`; `inhibit(SLEEP | IDLE, "who", "why", Delay)` calls
    `Inhibit("sleep:idle", "who", "why", "delay")` and the fake sees its
    end of the returned pipe hang up when the `Inhibitor` drops;
    `set_brightness("backlight", "intel_backlight", 120)` reaches
    `SetBrightness` with those arguments; the fake leaving and coming back
    gives `Connection(false)` then `Connection(true)` and reloads.
  - UPower: a fake daemon with two devices (a battery with `PowerSupply`
    true, a mouse) and the display device: `State` 1 → `Charging`, 4 →
    `FullyCharged`, `Type` 2 → `Battery`, 5 → `Mouse` (the interface
    documentation's values), `Percentage` 57.0 → `fraction` 0.57,
    `is_laptop_battery` true only for the battery; `DeviceAdded`/`Removed`;
    `OnBattery` changes; daemon absent → not available, appears → loads.
  - power profiles: a fake at `net.hadess.PowerProfiles` only → used;
    `org.freedesktop.UPower.PowerProfiles` appearing → switched to it;
    `set_active(PowerSaver)` sets `ActiveProfile` to `"power-saver"`;
    `hold` returns the fake's cookie and the drop calls `ReleaseProfile`
    with it; `Profiles` parsed with and without `CpuDriver`.
  - MPRIS: two fake players (`org.mpris.MediaPlayer2.first` and
    `.second.instance42`) and a name outside the namespace; `players()` in
    order of appearance; metadata (`xesam:artist` `["A", "B"]` →
    `track_artist` `"A, B"`, `mpris:length` 180 000 000 µs → 180 s);
    `can_toggle_playing` per state; `toggle_playing` calls `Pause` while
    playing and `Play` otherwise; position: `Get Position` 10 s while
    `Playing` at rate 1 → after 300 ms of the test's own sleep `position()`
    is 10.3 s ± 0.15 s; `Seeked(42 000 000)` → 42 s and `Seeked`; paused →
    the position stays; a player whose name loses its owner is removed.
- **svc-system-notify**:
  - notifications: a client connection calls `Notify` with every hint of
    the module docs; expected: ids 1, 2, ...; `replaces_id` of a tracked id
    → same id and handle, `Replaced`, generation 1; an unknown
    `replaces_id` → a new id; `urgency` byte 2 → `Critical`; `image-data`
    of a 2×1 RGB image with rowstride 8 (padding bytes ignored) → RGBA with
    alpha 255; a 1×1 RGBA pixel (200, 100, 50, 128) → premultiplied (100,
    50, 25, 128) (`c · a / 255` rounded); `image-path` `file:///x/y.png` →
    `Path("/x/y.png")`, `dialog-information` → `IconName`; the precedence
    image-data > image-path > icon_data; `CloseNotification(id)` →
    `NotificationClosed(id, 3)`; `CloseNotification` of an id that is not
    open → an error reply without arguments
    (`org.freedesktop.Notifications.Error.NotFound`, the specification 1.2's
    "empty D-BUS Error message") and no signal; `invoke("default", Some("tok"))` →
    `ActivationToken(id, "tok")`, `ActionInvoked(id, "default")`,
    `NotificationClosed(id, 2)` in this order, and no close for a resident
    one; `GetCapabilities` = `Capabilities::default().to_list()` =
    `["body", "body-markup", "body-hyperlinks", "actions",
    "persistence"]`; `GetServerInformation` returns the options and
    `"1.2"`; another connection owning the name first → `Waiting`, then
    `Active` when it releases. With `notify-send` (libnotify's tool, run with
    `env_clear` and `DBUS_SESSION_BUS_ADDRESS` of the private bus; skipped
    when missing): `notify-send -a app -u critical -h
    string:desktop-entry:org.example.App -t 1500 Summary Body` arrives with
    those values (`Expiry::After(1500 ms)`).
  - markup: the specification's tags and entities (`<b>bold</b> <i>it</i>
    <u>u</u> <a href="https://e.x">link</a> &amp;&lt;&gt;&quot;&apos; &#38;
    &#x26;`), an `<img src="a.png" alt="A"/>` (offset in the plain text),
    unknown tags dropped with their text, an unclosed `<b>` running to the
    end, a stray `</i>`, a `<` that starts no tag, `<br/>` → `\n`, nested
    `<b><i>x</i></b>` (bold and italic); `escape` round-trips through
    `parse`.
  - tray: this process's watcher (no other owner): a fake item registers by
    bus name and another by object path (libappindicator's way) → ids
    `":1.n/StatusNotifierItem"` and `":1.m/org/ayatana/NotificationItem/x"`,
    `StatusNotifierItemRegistered` for each, items `Added` with their
    properties; `NewStatus("NeedsAttention")` → status and `icon()` is the
    attention icon; `IconPixmap` of a 1×1 ARGB32 pixel in network order
    (bytes 0x80, 0xFF, 0x00, 0x00: half-transparent red) → premultiplied
    RGBA (128, 0, 0, 128); a 2×2 entry with 15 data bytes skipped;
    `best_pixmap` picks the smallest at least as large, else the largest;
    the item's owner leaving → `Removed` and `StatusNotifierItemUnregistered`.
    With a fake watcher owning the name first: the tray uses its items and
    registers its host there; when the fake watcher leaves, `Watcher(true)`
    and the items re-registered with this process appear.
  - DBusMenu: a fake menu whose `GetLayout` returns root 0 with a label
    `_Open` (mnemonic kept as given), a separator, a checkmark item with
    `toggle-state 1`, a submenu with `children-display "submenu"` and
    children, an item with only `label` (every other property at the
    defaults of the module docs); `LayoutUpdated(rev, 0)` refreshes;
    `ItemsPropertiesUpdated` with a changed label and a removed `enabled`
    (back to true); `AboutToShow` answering true refreshes before
    `about_to_show` resolves; `event(id, Clicked, 0)` reaches `Event(id,
    "clicked", <int32 0>, 0)`; `icon-data` with a PNG fixture decodes.
- **Done** (each agent, for its files): the crate builds, its tests pass,
  clippy `-D warnings`, the glibc check, and `cargo check --offline
  --workspace --all-targets` passes in HyperTK and in hyper-shell-rust.

## 6. As built: svc-system-notify

Where the build of `notifications`, `markup`, `tray` and `dbusmenu` settled
what the text above leaves open or differs from it (the public items are as
specified).

- **Shared private code** lives in `src/notifications/support.rs`
  (`pub(crate)`: subscriber lists, an ordered queue of futures, `Value`
  conversions); `tray` and `dbusmenu` use it. Signals and `Event` calls go
  through that queue, so they reach the bus in the order the calls
  happened, and a queued `Event` still goes out after the `DbusMenu` handle
  is dropped.
- **Notifications.** `GetServerInformation` answers `1.2` when
  `ServerInfo::spec_version` is empty. The deprecated hint names
  `image_data` and `image_path` count as `image-data` and `image-path`
  (the dashed name wins when both come); a recognised hint of the wrong
  type is dropped with a `log::debug!` (not kept in `Hints::other`).
  `image-data` with 4 channels but `has_alpha` false is opaque. A
  notification replaced by id keeps its handle; `stop` emits the closes
  (reason 4) and flushes them before the name is released.
- **Tray, items.** An item's properties are read with `GetAll` through the
  cache's `refresh` (the cache has no single-property read): on the first
  load (a failing `GetAll` drops the item, it never appears), and on every
  `New*` signal but `NewStatus`, whose argument is applied directly. Bursts
  of signals share one read in flight and one more. A `Menu` of `/` or
  `/NO_DBUSMENU` (libappindicator's placeholder) means `has_menu()` is
  false.
- **Tray, watcher.** Registrations are handled one after the other, in
  order. The watcher refuses a registered bus name that has no owner
  (`InvalidArgs`) and forgets an item or host whose owner leaves the bus
  (the rule is added before the owner is asked for). `TrayChange::Watcher(true)`
  is emitted when the tray becomes the watcher, before its host is
  registered with itself. When a foreign watcher leaves, its items are
  removed (`Removed`) before the tray requests the name; items that
  register again appear again. With a foreign watcher the list is the
  watcher's property plus its `StatusNotifierItemRegistered` and
  `...Unregistered` signals; the property only adds items, the signal
  removes them.
- **DBusMenu.** `refresh(id)` fails with `Error::Type` when the answer is
  the layout of another item. `LayoutUpdated` for a parent that is not in
  the tree refreshes the root. A `MenuItem`'s `icon` stays `None` for
  `icon-data` that does not decode (logged at debug).
