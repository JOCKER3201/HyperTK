# `hypertk-svc-hardware`: the binding contract (batch 3)

Version 0.0.1. Owner: the `svc-hardware` build agent (one agent, the whole
crate). Binding as `docs/API.md` section 2 says: implement exactly the
public items of `crates/svc-hardware/src`; their doc comments (each
module's documentation states its behaviour) are part of this contract.
Where something cannot work as written, implement the closest working form,
keep every dependant compiling (also hyper-shell-rust), and report it under
`contract_issues`.

## 1. What it is

Backlight, LEDs (the torch), rfkill, IIO sensors (accelerometer to screen
orientation, ambient light), switches (tablet mode, lid) and gamepad
activity, for the shell's Osd (brightness), quick settings (Torch,
Airplane mode, Auto-rotate) and the screensaver (gamepads). The native
replacements of the QML shell's `brightnessctl`, `rfkill -J` and LED
listing command lines (hyper-shell-rust's PORT-MAP section 3).

Dependencies: `hypertk-core`, `hypertk-dbus`, `zbus`, `rustix`,
`futures-lite`, `log`; dev: `hypertk-dbus` (feature `testing`). This agent
owns `crates/svc-hardware/Cargo.toml` (one write of the complete file per
change; only dependencies already in `[workspace.dependencies]`, a missing
one is reported). `lib.rs` and `error.rs` are final (written here; a
needed change is a contract issue), except that this agent may add private
module declarations to `lib.rs` (`mod evdev;`, `mod sysfs;`). No `libc` unless rustix lacks
something (say why in the crate docs); ioctls through `rustix::ioctl`
(`EVIOCGBIT`, `EVIOCGABS`, `EVIOCGNAME`, `EVIOCGSW` with the numbers of
`include/uapi/linux/input.h`, checked by a unit test as mpvbackground's
`ioctl_numbers_match_the_kernel_headers_on_x86_64` does);
`#![deny(unsafe_op_in_unsafe_fn)]`, every `unsafe` with `// SAFETY:`.

**Threading and pattern.** Every object is `!Send`, lives on the thread's
`EventLoop`, has getters and `subscribe(callback) -> Subscription`; fds are
read with `EventLoop::add_fd`, directories watched with
`EventLoop::watch_path`, polling with `Timer`s that run only while
subscribed. Callbacks follow `docs/API.md` section 2.

**Roots.** Every path starts at `Roots { sys, dev }` (default `/sys` and
`/dev`); objects that read a character device also have `from_fd` so tests
can stand in for the kernel. Tests never open the real `/sys` or `/dev`
except read-only smoke tests that pass whatever the machine has (no
assertions about the hardware).

## 2. Files

| file | contents | source |
|---|---|---|
| `roots.rs` | `Roots` (implemented) | |
| `uevent.rs` | `Uevent`, `Uevents` (`NETLINK_KOBJECT_UEVENT` group 1, or any datagram fd) | the kernel's uevent format |
| `brightness.rs` | `SessionBrightness` (logind `Session.SetBrightness`), `BrightnessWriter` | `org.freedesktop.login1(5)` |
| `backlight.rs` | `list_backlights`, `Backlight` | `Documentation/ABI/stable/sysfs-class-backlight` |
| `leds.rs` | `list_leds`, `is_torch`, `pick_torch`, `Led` | `Documentation/leds/leds-class.rst`, `leds-class-flash.rst`; the QML shell's `Core/js/torch.js` |
| `rfkill.rs` | `RfkillType`, `RfkillOp`, `RfkillEvent`, `RfkillDevice`, `Rfkill` | `include/uapi/linux/rfkill.h`, `Documentation/driver-api/rfkill.rst`; the QML shell's `Core/js/rfkillOutput.js` |
| `iio.rs` | `list_iio_devices`, `Acceleration`, `Accelerometer`, `LightSensor` | `Documentation/ABI/testing/sysfs-bus-iio` |
| `orientation.rs` | `device_angle`, `OrientationFilter`, `Orientation` | AOSP `OrientationEventListener.java` (ported, Apache-2.0); the hysteresis is HyperTK's (module docs) |
| `switches.rs` | `SwitchKind`, `Switch` | `include/uapi/linux/input.h`, `input-event-codes.h` |
| `gamepads.rs` | `GamepadInfo`, `GamepadsChange`, `Gamepads` | mpvbackground `crates/daemon/src/gamepad.rs` (ported, MIT) |

Private helpers (an `evdev.rs` with the ioctls and the `input_event`
reader shared by `switches.rs` and `gamepads.rs`, a `sysfs.rs` with
attribute reading) are this agent's to add as private modules (`mod evdev;`
in `lib.rs`, the only change it makes there).

Kernel interface constants are restated with their names and the header
they come from (the uapi headers carry the Linux-syscall-note: these are the
user-space interface, as `hypertk_present::drm` restates `drm.h`).

## 3. Semantics beyond the doc comments

- **Uevents**: the netlink socket is opened with `SOCK_DGRAM | SOCK_NONBLOCK
  | SOCK_CLOEXEC`, protocol `NETLINK_KOBJECT_UEVENT` (15), bound to pid 0
  and groups 1; receive buffer at least 128 KiB (`SO_RCVBUF`; `ENOBUFS`
  means events were lost: log and let every subscriber of every subsystem
  re-read, by delivering a synthetic `Uevent { action: "change", devpath:
  "", subsystem }` per subscribed subsystem). A datagram is
  `ACTION@DEVPATH\0` followed by `KEY=VALUE\0` pairs; `libudev\0`-prefixed
  datagrams are skipped.
- **Backlight**: values are the files' decimal integers (trailing newline);
  `fraction` is `brightness / max`. `set` clamps, writes, then
  `refresh()`es. A write through logind needs an active session; its
  D-Bus error is returned as `Error::Dbus`.
- **LEDs**: `writable` = `access(brightness, W_OK)` succeeds.
- **rfkill**: the event's `idx` is native-endian `u32` (the header's
  `__u32`); `soft`/`hard` nonzero = blocked. Writes are 8-byte events
  (`RFKILL_OP_CHANGE` with `idx`, `RFKILL_OP_CHANGE_ALL` with `type`);
  short writes are errors. A `DEL` removes the device; a `CHANGE` for an
  unknown index adds it.
- **Accelerometer**: values per axis `(raw + offset) · scale` with the
  per-axis `scale`/`offset` when present, else the shared ones (offset 0
  and scale 1 when missing); the mount matrix's rows are applied to the
  column `(x, y, z)`. Default polling interval for the shell: 200 ms
  (`Accelerometer::subscribe`'s caller decides; the docs suggest it).
- **Orientation**: `device_angle` and `OrientationFilter` as the module
  docs say; the filter is pure (unit-testable without sysfs).
- **Light sensor**: `in_illuminance_input` (lux) when present, else
  `(in_illuminance_raw + offset) · scale`.
- **Switches**: the `sw` capability bitmap in sysfs is a list of
  space-separated hex words, the last word holding bits 0 to 63 (on 64-bit
  `long`s); the switch's bit is tested there before the node is opened.
- **Gamepads**: mpvbackground's constants and decisions unchanged
  (`DEBOUNCE` 1 s, `RETRY_DELAYS`, `BTN_JOYSTICK..=BTN_THUMBR`,
  `axis_threshold`, `axis_moved`, `is_gamepad`, `sysfs_info`), its unit
  tests ported with it (classification, axis thresholds and movement,
  sysfs bitmaps, event node names, ioctl numbers, struct layouts).

## 4. Tests and where their expectations come from

- **Fixture trees** under `env!("CARGO_TARGET_TMPDIR")` built by the tests
  (sysfs-like directories with attribute files, links where sysfs has
  links): backlights `intel_backlight` (`raw`), `acpi_video0`
  (`firmware`), `nvidia_0` (`platform`) → preferred order `acpi_video0`,
  `nvidia_0`, `intel_backlight` (the ABI document's types); LEDs
  `input3::capslock`, `white:flash` (writable), `led1:torch` (read-only)
  and one with `flash_strobe` → `is_torch`/`pick_torch` as `torch.js`
  answers (its tests in the QML shell's `tests/qml/tst_torch.qml` restated:
  names ending `:torch`/`:flash` or a `flash_strobe` file; the first
  writable one); IIO `iio:device0` with `in_accel_*` (raw values, scale
  0.009806650, a mount matrix that swaps x and y) and `iio:device1` with
  `in_illuminance_raw`, scale and offset; input `event3` with an `sw`
  bitmap `"2"` (bit 1, `SW_TABLET_MODE`; `SW_MAX` is 0x10, one word).
- **Uevents**: a `socketpair(AF_UNIX, SOCK_DGRAM)` carries `Uevent::encode`
  datagrams (and a `libudev` one, skipped); `Uevent::parse` of a datagram
  written by hand from the kernel's format (`change@/devices/.../backlight/acpi_video0\0ACTION=change\0DEVPATH=...\0SUBSYSTEM=backlight\0SEQNUM=4711\0`).
  A backlight in the fixture changes its `brightness` file, then a
  `change` uevent arrives → subscribers get the new value.
- **Brightness writes**: a fake logind session on a private bus
  (`PrivateBus` standing in for the system bus) records
  `SetBrightness("backlight", "acpi_video0", 40)`; `GetSessionByPID` gets
  this process's pid; `BrightnessWriter::Sysfs` writes the fixture file;
  `set` above `max` clamps.
- **rfkill**: a `socketpair(AF_UNIX, SOCK_SEQPACKET)`; the test plays the
  kernel: `ADD` events for `wlan` idx 0 (`phy0`), `bluetooth` idx 1
  (`hci0`), `gps` idx 2; names from fixture `class/rfkill/rfkill<idx>/name`;
  `set_blocked(1, true)` sends the 8 bytes `01 00 00 00 | 02 | 02 | 01 |
  00` (`idx` native-endian 1, `type` 2, `op` `CHANGE` 2, `soft` 1, `hard`
  0); airplane mode false, then after `CHANGE` events blocking wlan
  (soft) and bluetooth (hard) true (gps does not count); `set_airplane_mode
  (true)` sends `CHANGE_ALL` with type 0 and soft 1; a 9-byte record (the
  extended event) parses; `DEL` removes. These follow `rfkill.h` and
  `rfkillOutput.js` (`airplaneMode`: wireless radios present and every one
  blocked).
- **Orientation** (values computed by hand from `OrientationEventListener`
  and the rule in the module docs): `device_angle({0, 9.8, 0})` = 0 (device
  upright: `X = 0, Y = −9.8`, `atan2(9.8, 0)` = 90°, `90 − 90 = 0`);
  `({9.8, 0, 0})` = 270 (`X = −9.8, Y = 0`, `atan2(0, −9.8)` = 180°,
  `90 − 180 = −90` → 270); `({−9.8, 0, 0})` = 90; `({0, −9.8, 0})` = 180;
  `({0, 0, 9.8})` = `None` (flat); `({0, 4.0, 9.0})`: `4 · 16 = 64 < 81` →
  `None`; `({0, 5.0, 9.0})`: `100 ≥ 81` → 0. Filter: first angle 10 →
  `Normal`; 50 → no change (the nearest is 90, but 50 is 40° from it,
  more than 30); 61 → `LeftUp` (29 from 90); 120 → no change
  (nearest 90); 160 → `BottomUp`; `None` → no change; 300 → `RightUp`
  (30 from 270: inside the 30° window, inclusive).
- **Switches**: `Switch::from_fd` over a socket that carries 24-byte
  `input_event`s (64-bit `timeval`, `type` u16, `code` u16, `value` i32):
  `EV_SW SW_TABLET_MODE 1` then `EV_SYN` → state true and one callback; a
  `SW_LID` event is ignored by a tablet-mode switch; `find` on the fixture
  tree picks `event3` (the bitmap) and opening its fixture node fails
  cleanly (a regular file is not an event device: `Ok(None)` or an error,
  documented).
- **Gamepads**: mpvbackground's unit tests ported (expected values are its
  tests' values: they came from the kernel headers and its own decisions);
  a fixture `<dev>/input` directory with a regular file named `event7`
  that cannot be an event device and a `js0` that is ignored; inotify: a
  created `event8` is probed (fails: logged once, `Denied` only for
  `EACCES`).
- **Smoke test** (no assertions about hardware): `list_backlights`,
  `list_leds`, `list_iio_devices` on `Roots::default()` return `Ok`;
  `Uevents::open()` succeeds or fails with `PermissionDenied` /
  `EPROTONOSUPPORT` (printed).
- **Done**: build, tests, clippy `-D warnings`, the glibc check, and
  `cargo check --offline --workspace --all-targets` passes in HyperTK and in
  hyper-shell-rust.

## 5. Implementation notes (clarifications and deviations)

Written by the build agent; the public interface is exactly the stubs'. Where
the text above left a choice, this is what the implementation does (each
point is also in the doc comment of its module).

- **Dependencies.** `futures-lite` is a dev-dependency (only the tests use
  it); `libc` is not used (`rustix` has everything: ioctls through
  `rustix::ioctl`, netlink sockets, `inotify` through `hypertk-core`). The
  only `unsafe` is the `Ioctl` implementation and its call in `evdev.rs`,
  with `// SAFETY:` comments. `lib.rs` declares three private modules:
  `callbacks` (subscriber lists), `evdev`, `sysfs`.
- **Event loop.** Every constructor that registers with the loop
  (`Uevents`, `Backlight`, `Rfkill`, `Accelerometer`, `LightSensor`,
  `Switch`, `Gamepads`) uses `EventLoop::current()` and fails with an
  `io::Error` when the thread has none. Descriptors given to `from_fd` are
  made non-blocking.
- **Uevents.** `ENOBUFS` cannot be provoked on a socket pair: the
  synthetic-event path is unit-tested through the crate-private
  `Uevents::resynchronise`. The synthetic event has an empty `devpath`;
  `Backlight` re-reads on it. A subscriber of everything (`None`) hears the
  synthetic events of every subscribed subsystem (one with an empty
  subsystem when only such subscribers exist).
- **Backlight.** A directory without a readable `max_brightness` is skipped
  by `list_backlights`; `actual_brightness` falls back to `brightness` when
  the file is missing; only a change of `brightness` calls subscribers.
- **Brightness writers.** `BrightnessWriter::write` refuses a subsystem other
  than `backlight`/`leds` and a device name that is empty, `.`, `..` or
  contains `/` with `Error::Invalid`, for both writers.
  `SessionBrightness::connect` tries the given id, then `GetSessionByPID`,
  then the `auto` alias (verified with a `Properties.Get`); the error of the
  last attempt is returned.
- **LEDs.** As the QML shell's listing does, a missing, unreadable or zero
  `max_brightness` counts as 1 and a missing `brightness` as 0 (`Led::open`
  also maps 0 to 1 but fails when the file is missing).
- **rfkill.** The events that wait at open are read before the constructor
  returns (`devices()` is complete at once, subscribers hear later events);
  a `CHANGE` is reported only when the soft or hard block differs;
  `set_blocked` sends the device's own type (`ALL` for an index nobody
  announced); end of file or a read error stops the events and keeps the
  devices.
- **IIO.** Light-sensor reporting: a value is reported when it differs from
  the last reported one by at least 1 % of that value **and** at least 1 lx
  (the contract's "1 % (or 1 lx)" read as a floor of 1 lx on the
  percentage); the first value goes to the first subscriber, a reading made
  while nobody is subscribed reports nothing. Every `read()` also feeds the
  orientation filter (so `orientation()` works without a subscription) and
  calls subscribers when the orientation changed. Polling intervals below
  10 ms are raised to 10 ms. Scale, offset and raw files are read at every
  reading; the mount matrix (`in_accel_mount_matrix`, else
  `in_mount_matrix`, else `mount_matrix`) once at open, identity when
  missing or unparsable (logged). Device directories are ordered by their
  number (`iio:device2` before `iio:device10`).
- **Switches.** A state change takes effect at the `SYN_REPORT` that closes
  it; after `SYN_DROPPED` every event up to and including the next
  `SYN_REPORT` is ignored and the state is read with `EVIOCGSW` at that
  `SYN_REPORT` (the kernel's `Documentation/input/event-codes.rst`; a
  `from_fd` stand-in keeps its last state).
  `Switch::find` skips candidates that cannot be used (no event device,
  `ENODEV`, ...) and returns `Ok(None)` when none works; when none works and
  the first failure was `PermissionDenied`, that error is returned. A
  `find` over a fixture tree whose node is a regular file therefore gives
  `Ok(None)`.
- **Gamepads.** Debounce is per device (1 s). `GamepadsChange::Denied` is
  emitted only for nodes that sysfs identifies as gamepads, once per path:
  after the retries for a node that appeared (`CREATE`), at once for a scan
  or an `ATTRIB` event (udev changing the permissions); a keyboard or mouse
  that cannot be read is not reported. A probe that fails for any other
  reason is logged once at debug level and skipped. When `<dev>/input`
  disappears, every gamepad is removed (`Removed` is reported) and the
  watch moves back to `<dev>` until the directory returns.
- **Tests.** 34 unit tests (the ported gamepad tests, the ioctl numbers
  against `input.h`, angles and filter against Android's code, torch rules
  against `tst_torch.qml`, parsing) and 29 integration tests on fixture
  trees, socket pairs and a fake logind on a private bus; none touches the
  user's session. The smoke tests read the machine's `/sys` (listings) and
  open the kernel's uevent socket, with no assertions about the hardware.
