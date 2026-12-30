# HyperTK architecture

HyperTK is the UI toolkit of HyperDE's Rust desktop: a toolkit in Rust that
renders with Vulkan, together with the desktop shell's services
(notifications, tray, MPRIS, PipeWire, NetworkManager, BlueZ, UPower, the
compositor's IPC, session lock, the on-screen keyboard, ...), the input stack
and gesture recognition. It plays the part that Qt Quick and Quickshell played
for the QML shell, and that St and Clutter play for gnome-shell: hyper-shell
(Rust) is the shell itself, built on HyperTK's items and services. HyperTK
runs as a Wayland client and, planned for the shell, inside HyperWM's process
(section 2).

HyperTK is written from scratch. Qt Quick and Quickshell are LGPL, so they are
a source of ideas only. Android's framework code is Apache-2.0 and is
translated directly where HyperTK follows Android (touch dispatch, velocity
tracking, interpolators, springs, scrolling physics, layout rules).

Version 0.0.1. License Apache-2.0 (`LICENSE`); ported code keeps its notices
(`NOTICE`, `LICENSES/`).

Contents:

1. Ground rules
2. Roles, backends and the shared crates
3. Workspace layout
4. Process, threads and the event loop
5. The Wayland client
6. Vulkan, presentation and colour
7. The scene and the renderer
8. Text
9. Input
10. Animation
11. The toolkit API (properties, items, windows)
12. Accessibility
13. Settings: Lua files, the state file and dconf
14. Shell services
15. Video
16. Testing
17. Porting rules for upstream code
18. Decisions and open points

## 1. Ground rules

- **Rust only.** Stable Rust, nothing newer than 1.99 (`rust-version = "1.99"`,
  edition 2024). Build with the system toolchain (`PATH=/usr/bin:$PATH cargo`).
  No shell scripts and no make: generation runs from `build.rs`, tasks are
  `cargo xtask`. The only foreign code in a HyperTK process is what the system
  provides at its boundary: the Vulkan loader and driver (opened at run time),
  libpam (opened at run time, under the BSD-3-Clause option of Linux-PAM) and
  the C library.
- **Permissive licenses only.** MIT, Apache-2.0, BSD-2/3-Clause, ISC, Zlib,
  Unicode-3.0, CC0-1.0, 0BSD, BSL-1.0, and `Apache-2.0 WITH LLVM-exception`.
  GPL, LGPL, AGPL, MPL, EUPL, CDDL and SSPL code is never translated or linked:
  ideas only. The license gate (section 16) fails the build on the first
  dependency outside the allowlist.
- **No Smithay.** No crate of the Smithay organization: no `wayland-client`,
  `wayland-backend`, `wayland-protocols`, `smithay-client-toolkit`, `calloop`,
  `drm`, `gbm`, `input`, `udev`, `xkbcommon` (binding). The gate checks names.
- **musl and glibc, no -isms.** Only std and the POSIX/Linux parts of `rustix`
  (preferred) and `libc` that both libcs have. Kernel interfaces (DRM ioctls,
  epoll, timerfd, eventfd, signalfd, inotify, memfd, sync_file, syncobj) are
  fine. No `target_env` branches, no glibc-only functions, no systemd-only
  paths (logind and elogind are both spoken to over D-Bus). Never rely on
  `dlclose` unloading, thread-local destructors or `setlocale`. Proof:
  `cargo +stable-x86_64-unknown-linux-musl check --target x86_64-unknown-linux-gnu`
  on the musl host for every crate, all targets.
- **D-Bus through `zbus`.** System daemons are reached only over D-Bus, with
  `zbus` (MIT); never through their LGPL client libraries (libnm, upower-glib,
  libsecret, ...). Always `zbus = { version = "5", default-features = false,
  features = ["async-io", "blocking-api"] }`, the same as HyperWM's seat, so
  that a process linking both has one D-Bus stack.
- **Version 0.0.1** in every manifest and in what the programs print.
- **Tests run in isolation** (section 16): a private `XDG_RUNTIME_DIR`, a
  private D-Bus, a nested compositor; never the user's session or files.

## 2. Roles, backends and the shared crates

### Roles

HyperDE is split the way GNOME is:

| component | role | GNOME counterpart |
|---|---|---|
| HyperDE | the session manager: starts the session and its services, and asks the shell over D-Bus to show the end-session dialog | gnome-session |
| hyper-shell | the shell, one process with the compositor | gnome-shell |
| HyperWM | the compositor: the `hyperwm-compositor` library, which the shell links, and the standalone `hyperwm` binary | libmutter, mutter |
| HyperTK | the toolkit, the shell's services, the input stack and gesture recognition | St, Clutter |

The shell owns the idle policy (dimming, the screensaver, locking, display
power, suspend) and the lock screen; a login screen would be the shell in a
greeter mode, decided before it is built. HyperWM owns tablet mode, automatic
rotation (from `hypertk-svc-hardware`'s accelerometer) and workspaces per
monitor; the shell shows them.

### Two backends

- **The client backend** (sections 5 and 6): HyperTK is a Wayland client.
  Applications (settings, dialogs, screenshots), the test rig, and the shell
  on a standalone HyperWM use it.
- **The embedded backend** (built in fleet 4, `crates/hypertk/src/embedded/`,
  docs/EMBEDDED.md): the shell runs in HyperWM's process.
  Its windows are elements of the compositor's scene on each output (under
  the windows, over them, the whole shell raised, overlay), drawn on the
  compositor's Vulkan device into images that the compositor composites
  without a copy, paced by the compositor's frame clock. Input reaches the
  shell before clients; the shell can consume it and take keyboard focus.
  What the client backend gets from protocols and HyperWM's IPC (windows,
  workspaces, monitors, dispatchers, window textures, outputs, gamma and CTM,
  idle and display power, session lock, text input, clipboard, tablet mode and
  orientation) comes through calls in process.

The contract between the two sides is HyperWM's `hyperwm-embed` crate (types
and traits only), modelled on a compositor plugin API without `dlopen`: the
shell registers with the compositor, gets a snapshot of the state on every
(re)registration, and runs isolated (`panic = unwind`, `catch_unwind` at the
boundary, no global state that a re-registration cannot reset). Design rule
for both repositories: everything that touches the compositor sits behind
interfaces without Wayland types, so that each backend implements it once.

As built (fleet 4): `hypertk::embedded::shell_factory` gives HyperWM a
`ShellFactory`; the shell object registers (restart policy `None`, features
`scene` and `lock_screen`), runs the same `App`, windows, items and frame
pass as the client backend, and its layer windows, popups and lock windows
become elements of the compositor's scene (`embedded/elements.rs`), drawn by
`embedded/draw.rs` into a pool of `ShellImage`s on the compositor's device
(`gpu::context_for_host`) or handed over unchanged as external images (the
HDR video wallpaper). Input arrives through `Shell::input`
(`embedded/input.rs`), the loop through `Host::watch_fd` and `add_timer` or,
while the compositor answers `NotSupported`, a `LoopDriver` the embedding
binary provides. The in-process services (windows, workspaces, outputs,
focus, dispatchers, lock, idle, selections, text input, tablet mode) are
`hypertk-svc-embed`'s `Compositor`. When the host has no device or frame
clock yet, the backend logs once and keeps running without drawing.
`hypertk-fake-host` (`crates/fake-host`) implements `hyperwm_embed::Host` on
a real hyperwm-vulkan device (lavapipe by default, the GPU with
`HYPERTK_TEST_REAL_GPU=1`): it composes the shell's elements, records host
calls and drives events, input, the loop and frames, so the embedded path is
tested pixel for pixel against the client path (`tests/embedded_parity.rs`).

### The input stack and gestures

HyperTK is responsible for input (keyboard, pointer, touch, touchpad, tablet,
the on-screen keyboard's input method) and output (the screens, their scale,
rotation, power and gamma), and for recognising every kind of gesture. The
shell reads no devices and recognises no gestures itself; it only reacts to
HyperTK's events and gestures. That is what lets the shell run as a client of
another window manager as well as embedded in HyperWM.

HyperWM's ports of evdev, libinput and the uevent monitor are in HyperTK as
`hypertk-evdev`, `hypertk-libinput` and `hypertk-uevent`, their code as it was
in HyperWM with the crates renamed; HyperWM keeps using them, as mutter uses
libinput. `hypertk-libinput` reads libinput's device quirks from
`/usr/share/hypertk/libinput` (`HYPERTK_LIBINPUT_QUIRKS_DIR` overrides it when
building): a package of a program that uses it installs
`crates/libinput/quirks` there. `hypertk-gestures`, without UI dependencies,
recognises the touchpad's gestures (swipe, pinch and hold, followed to their
end with velocity) and the touchscreen's (edge swipes, swipes with several
fingers, pinch, long press with cancel); it took over `hypertk-input`'s
velocity tracker and gesture detectors (section 9), which `hypertk-input`
re-exports. Some recognition still lives in the shell (its navigation gesture,
the shade's pull, the keyboard handle's drag) and moves into
`hypertk-gestures`. One recogniser runs in the compositor: the embedded shell
is offered its gestures first, HyperWM's bindings get the rest, and HyperWM
recognises no gestures of its own. As a client of another window manager the
shell gets input only over its own surfaces; gestures over other applications'
windows reach only the compositor, which forwards them (HyperWM: a gesture
binding that calls the shell's IPC) or offers a protocol. The crate graph
across both repositories stays acyclic.

### Consumers

| consumer | uses |
|---|---|
| hyper-shell (Rust) | everything |
| HyperWM | the UI-independent crates below, instead of writing its own; the input stack and the gesture crate |
| later HyperDE programs (settings, ...) | the toolkit (client backend) |

The UI-independent crates depend on no HyperTK UI crate, only on HyperWM's
foundation crates and small permissive libraries, so that HyperWM can take
them as path dependencies:

| crate | what | replaces in HyperWM's porting map |
|---|---|---|
| `hypertk-wayland-client` | port of libwayland-client (MIT) on HyperWM's wire layer; the runtime that `hyperwm-scanner`'s client mode generates for (HyperWM `docs/API.md` section 9) | B1 `wayland-client` |
| `hypertk-protocols` | client bindings generated from the vendored protocol XMLs | (new) |
| `hypertk-gvariant` | GVariant: serialised format, text format, typed values | B3 `gvariant+dconf` |
| `hypertk-gvdb` | GVDB: the file format of dconf databases and of compiled GSettings schemas, reader and writer | B3 `gvariant+dconf` |
| `hypertk-dconf` | the dconf engine (profiles, database stack, locks, change notification), the writer service compatible with `ca.desrt.dconf.Writer`, GSettings schemas (parser, compiler, typed access) | B3 `gvariant+dconf` |

In the other direction, HyperTK takes from HyperWM: `hyperwm-utils` (pointers,
signals), the wire layer of `hyperwm-wayland-server`, `hyperwm-scanner` (client
side) and HyperWM's port of libxkbcommon (`hyperwm-xkb`, its batch B1) for keymaps and
keyboard state; HyperTK writes no keymap code of its own. The embedded backend
will build against `hyperwm-embed`, and the shell's binary will link
`hyperwm-compositor`.

Proposed further sharing (open, section 18): `hypertk-text` for HyperWM's B3
(text shaping and fonts instead of cairo and pango), and the D-Bus choice
(HyperWM's map leaves `zbus` versus an own client open for B1;
`hypertk-dconf` brings `zbus` in).

HyperWM's API.md names the client runtime `hyperwm-wayland-client`, and the
scanner's client side generates against `::hyperwm_wayland_client` by default.
Here the crate is `hypertk-wayland-client`: HyperTK's own build script passes
`.runtime_path("::hypertk_wayland_client")`, and HyperWM depends on it under
the default name without changing its generated code
(`hyperwm-wayland-client = { package = "hypertk-wayland-client", path = ... }`).

The client depends on `hyperwm-wayland-server` for its `wire` module only
(`Interface`, `Message`, `Argument`, `RawArgument`, `Fixed`, the connection's
buffers and fd passing), as API.md section 1 foresees, until HyperWM splits it
into `hyperwm-wayland-wire`.

## 3. Workspace layout

One cargo workspace, every crate `version = "0.0.1"`,
`license = "Apache-2.0"`, `rust-version = "1.99"`.

### Layer A: UI-independent (shared with HyperWM)

| crate | contents | upstream (license) | dependencies |
|---|---|---|---|
| `hypertk-wayland-client` | `Connection`, `Proxy`, `EventQueue`, `ProxyBase<W>`, roundtrip, sync, display errors, proxy wrappers, `WAYLAND_DEBUG` | libwayland `src/wayland-client.c`, `wayland-client-core.h` (MIT) | `hyperwm-utils`, `hyperwm-wayland-server` (`wire`), `rustix` |
| `hypertk-protocols` | `build.rs` runs `hyperwm-scanner` (client side) over `protocols/*.xml`; one module per XML | wayland, wayland-protocols, wlr-protocols, hyprland-protocols as copied by HyperWM (MIT, BSD-3) | `hypertk-wayland-client`; build: `hyperwm-scanner` |
| `hypertk-gvariant` | types, serialised form (normal form), text form (parse, print) | written from the format description; GLib is LGPL, ideas only | none |
| `hypertk-gvdb` | GVDB reader (mmap, hash lookup, lists) and writer (stable layout) | written from the format description | none |
| `hypertk-dconf` | profiles (`$DCONF_PROFILE`, `/etc/dconf/profile`), the database stack (user db, system dbs, locks), reads and watches (D-Bus `Notify` plus the invalidation flag in `$XDG_RUNTIME_DIR/dconf/user`), writes (`ca.desrt.dconf.Writer.Change`), the writer service (binary `hypertk-dconf-service`), `.gschema.xml` parser and compiler to GLib's `gschemas.compiled`, typed settings | written from the format and protocol description; dconf and GLib are LGPL, ideas only | `hypertk-gvariant`, `hypertk-gvdb`, `zbus`, `quick-xml` |
| `hypertk-evdev`, `hypertk-libinput`, `hypertk-uevent` | HyperWM's ports of evdev and libevdev, libinput (with its device quirks) and the uevent monitor, moved here (section 2) | as their file headers name them: libinput and libevdev (MIT, `LICENSES/MIT-libinput.txt`, `LICENSES/MIT-libevdev.txt`), the Linux input uapi headers; the crates are BSD-3-Clause (`LICENSES/BSD-3-Clause-HyperWM.txt`) | `hyperwm-utils` (`hypertk-libinput`) |
| `hypertk-gestures` | gesture recognition for touchpads and touchscreens (section 2); the velocity tracker and gesture detectors that `hypertk-input` re-exports | AOSP (Apache-2.0) for the tracker and detectors | `hypertk-core` (optional); it takes `hypertk-libinput`'s events once the shell's recognition moves in |
| `hypertk-luaconf` | the desktop's layered Lua settings files (`hyperwm.lua`, `hyper-shell.lua`, `hyperde.lua` and their `<file>.d/` modules): locations, plans and file checks, catalogues, staging, settling and assembly, evaluation in restricted Lua states (feature `eval`), the inotify watcher (feature `watch`), the settings lock, atomic writes and the machine-written state file; the report types (feature `serde`); conversions to GVariant (`gvariant`) and to editor literals (`edit`); contract in `docs/api/hypertk-luaconf.md` | none (HyperTK); embeds Lua 5.5.1 through `mlua` and `lua-src` (MIT, `LICENSES/MIT-lua.txt`, `LICENSES/MIT-mlua.txt`, `LICENSES/MIT-lua-src.txt`) | `rustix`, `log`; optional `mlua`, `serde`, `hypertk-gvariant`, `hypertk-luaedit`, `hypertk-core` (feature `core-loop`) |
| `hypertk-luaedit` | lossless editing of Lua 5.5 settings files: exact tokens and trivia, top-level statements, lookups with constructor semantics, span edits and their verification; contract in `docs/api/hypertk-luaedit.md` | none (HyperTK) | none |

### Layer B: the toolkit

| crate | contents |
|---|---|
| `hypertk-core` | the event loop (epoll, timerfd, eventfd, signalfd, inotify), the local executor for async services, timers, logging, XDG directories |
| `hyperwm-vulkan` (HyperWM's crate, used since fleet 4 in place of the deleted `hypertk-vk`) | Vulkan context through `ash` (loader opened at run time): instance, device chosen by the compositor's DRM device, queues, memory with render-target pools and `trim_memory`, dmabuf export and import, sync (timeline semaphores, sync_file, DRM syncobj), pipeline cache; the same crate the compositor draws with, so the embedded shell shares its device (docs/EMBEDDED.md section 3) |
| `hypertk-shaders` | build-time GLSL 450 to SPIR-V with `naga` (pure Rust), reflection of uniform blocks into offset tables |
| `hypertk-present` | Vulkan images on Wayland surfaces without `VK_KHR_wayland_surface` (section 6): dmabuf buffers, explicit sync, `wl_shm` fallback, frame pacing, fractional scale, colour management |
| `hypertk-scene` | the retained render tree: nodes, transforms, clips, damage; no GPU code |
| `hypertk-render` | the Vulkan renderer of the scene: batching, atlases, effects (blur, shadows, shader nodes) |
| `hypertk-text` | fonts, shaping, bidi, line breaking, rasterisation, paragraph layout |
| `hypertk-image` | raster decoding (PNG, JPEG, WebP), SVG (`resvg`/`usvg`: current releases are Apache-2.0 OR MIT; older ones, such as 0.42 in the local cache, are MPL-2.0 and excluded), icon themes |
| `hypertk-color` | port of Material Color Utilities (Apache-2.0): HCT, quantizers, score, dynamic schemes (replaces matugen, GPL) |
| `hypertk-anim` | interpolators, animators on the frame clock, springs, fling, scrollers, velocity tracking (Android ports) |
| `hypertk-input` | the seat (pointer, keyboard, touch, tablet tools, gestures), device classes, hit testing and dispatch, gesture detectors, cursor shapes, text editing, clipboard |
| `hypertk-a11y` | the accessibility tree over AT-SPI (`accesskit`, `accesskit_unix`), AT-SPI client for other applications' focus |
| `hypertk` | the toolkit API: reactive properties, items, elements, layouts, handlers, windows, screens, IPC registration; re-exports |

### Layer C: shell services

| crate | contents |
|---|---|
| `hypertk-dbus` | `zbus` connections on the local executor, common helpers (properties, name watching, object manager), `Secret` (wiped on drop, never printed) and `SenderGate` (an agent interface answers only the owner of a well-known name) |
| `hypertk-svc-wayland` | session lock, idle notification and inhibition, input method and virtual keyboard, foreign toplevels and their thumbnails (image capture into Vulkan textures), outputs and their colour descriptions, screen capture, gamma and CTM, clipboard |
| `hypertk-svc-hyperwm` | the compositor IPC: request socket (`.socket.sock`, `j/` JSON, batches, dispatch) and event socket (`.socket2.sock`), typed models (monitors, workspaces, clients, layers, devices, workspace rules, options); HyperWM is compatible 1:1 |
| `hypertk-svc-desktop` | applications (desktop entries, actions, `mimeapps.list`, `xdg-terminals.list`, launching with activation tokens), processes (spawn, pipes, line collection, pidfd), files (atomic writes, inotify watches) |
| `hypertk-svc-system` | logind/elogind, UPower and power profiles, the notification server, the system tray (StatusNotifierWatcher and host, DBusMenu), MPRIS |
| `hypertk-svc-network` | NetworkManager: devices, access points, connections and their settings, Wi-Fi, hotspot, VPN, and the secret agent (`org.freedesktop.NetworkManager.SecretAgent`) |
| `hypertk-svc-bluetooth` | BlueZ: adapters, devices, pairing, and the pairing agent (`org.bluez.Agent1`) |
| `hypertk-svc-polkit` | the polkit authentication agent (`org.freedesktop.PolicyKit1.AuthenticationAgent`) and its conversation with `polkit-agent-helper-1` (over the helper's socket, falling back to the setuid program) |
| `hypertk-pipewire` | a PipeWire client speaking the native protocol on the event loop's thread (port of the protocol parts of libpipewire and SPA's POD, MIT): core, registry, nodes, devices, ports, links, clients, metadata; the audio model (sinks, sources, streams, default devices, volumes, routes) |
| `hypertk-svc-pam` | PAM conversations on a worker thread (libpam opened at run time) |
| `hypertk-svc-hardware` | backlight (sysfs, written through logind's `SetBrightness`), IIO sensors (accelerometer, light) read from sysfs, rfkill (`/dev/rfkill`), LEDs (torch), switches, gamepads (evdev) |
| `hypertk-video` | the video player on Vulkan Video (section 15) |

`xtask`: `license-check`, `check-glibc`, `check-lua-features` (mlua never
with `send` or `async`), `rig` (the nested test compositor), `dist`.

## 4. Process, threads and the event loop

One **main thread** owns the Wayland connection, the scene, the toolkit
objects and the services' state. Toolkit types are `!Send`; there are no locks
on the main path.

The loop (`hypertk-core`) is a single `epoll` set (rustix) with:

- the Wayland fd, read with the `prepare_read`/`read_events` protocol so that
  several event queues on the main thread can be dispatched;
- `timerfd` timers (`Timer`, key repeat, long-press timeouts);
- an `eventfd` that wakes the **local executor**: async tasks (D-Bus, PipeWire,
  process pipes) are polled on the main thread, so their results touch toolkit
  state directly;
- `signalfd` for SIGTERM, SIGINT and SIGCHLD (clean exit, child reaping);
- `inotify` for watched files.

`zbus` runs with its `async-io` backend; the socket I/O is driven by
async-io's reactor thread, while futures are polled on the main thread's local
executor. The main thread uses only zbus's async API; its blocking API (the
one HyperWM's seat uses) is for worker threads and for `hypertk-dconf`'s own
thread (section 13). Blocking work runs on worker threads and reports back through a
channel and the eventfd: PAM conversations, image and font decoding, file
scans, video demuxing and decoding (its own Vulkan queue).

Nothing runs when nothing changes: no polling timers, frames only while
something animates or is damaged (section 6). Pollers that the shell needs
(e.g. a quick settings tile that only has a command line) live in services and
run only while something observes them.

## 5. The Wayland client

`hypertk-wayland-client` ports `wayland-client.c` onto HyperWM's wire layer,
in HyperWM's porting idioms (`docs/PORTING.md` of HyperWM: `Sp`/`Wp`/`Mut`,
`SignalT`, one Rust file per upstream file, `// PORT:` markers), because the
code `hyperwm-scanner` generates for the client side is written against them
(`CcWlSurface { base: ProxyBase<CcWlSurface>, ... }`, API.md section 9).

- `Connection::connect(name: Option<&str>)` (`$WAYLAND_SOCKET`, then
  `$WAYLAND_DISPLAY` relative to `$XDG_RUNTIME_DIR`), `connect_to_fd`,
  `display()`, `get_fd`, `flush`, `dispatch`, `dispatch_pending`,
  `roundtrip`, `prepare_read`/`read_events`/`cancel_read`, `disconnect`;
  `EventQueue` per consumer; `Proxy { id, interface, version }` with `marshal`
  (`wl_proxy_marshal_flags`), `set_dispatcher`, `destroy`, wrappers
  (`wl_proxy_create_wrapper`).
- Object ids, `delete_id` handling and zombie objects as libwayland does, so
  that events for destroyed proxies are consumed with their fds closed.
- One thread per connection (the handles are `!Send`); several queues on it.
- `hypertk-protocols` vendors the XMLs it generates from, each with its
  copyright block: `wayland.xml`; from wayland-protocols: xdg-shell,
  viewporter, fractional-scale-v1, linux-dmabuf-v1, linux-drm-syncobj-v1,
  presentation-time, fifo-v1, commit-timing-v1, color-management-v1,
  cursor-shape-v1, tablet-v2, pointer-gestures-v1, relative-pointer-v1,
  text-input-v3, input-method-v2 (unstable, as vendored by Hyprland 0.57.2),
  ext-session-lock-v1, ext-idle-notify-v1, idle-inhibit-v1,
  ext-foreign-toplevel-list-v1, ext-image-capture-source-v1,
  ext-image-copy-capture-v1, xdg-activation-v1, primary-selection-v1,
  single-pixel-buffer-v1, xdg-output-v1; from wlr-protocols: layer-shell-v1,
  virtual-keyboard-v1, foreign-toplevel-management-v1, screencopy-v1,
  gamma-control-v1, data-control-v1; from HyperWM's protocols (hyprland-protocols'
  files under HyperWM's names, BSD-3-Clause): hyperwm-toplevel-export-v1 and
  hyperwm-ctm-control-v1 (version 2). The other protocols HyperWM offers
  (focus-grab, global-shortcuts, surface, lock-notify, toplevel-mapping,
  input-capture) are not vendored.

## 6. Vulkan, presentation and colour

### Why not `VK_KHR_wayland_surface`

The Wayland WSI of every Vulkan driver takes libwayland-client's
`struct wl_display *` and `struct wl_surface *` and calls libwayland-client on
them. A pure Rust client has no such objects, and handing the driver a second,
libwayland-based connection would mean two clients. HyperTK therefore presents
its images itself, the way Mesa's WSI does inside the driver: the logic of
Mesa's `src/vulkan/wsi/wsi_common_wayland.c` and `wsi_common_drm.c` (MIT) is
ported onto our client. This also gives HyperTK direct control over what the
toolkit needs anyway: HDR image descriptions, fractional scale, damage, 10-bit
and half-float buffers (EGL on NVIDIA has no 10-bit config, which held
mpvbackground's HDR at 8 bits), and video frames presented without a copy.

### Device and buffers

- `zwp_linux_dmabuf_v1` v4+ feedback gives the compositor's main device
  (`dev_t`) and its formats and modifiers per tranche; `hyperwm-vulkan` picks the
  `VkPhysicalDevice` with the same DRM node (`VK_EXT_physical_device_drm`) and
  intersects the formats and modifiers with what the device can render
  (`VK_EXT_image_drm_format_modifier`).
- Each surface has a small ring of images (usually three) allocated as
  exportable dmabufs (`VK_EXT_external_memory_dma_buf`, `VK_KHR_external_memory_fd`),
  each wrapped once into a `wl_buffer` (`zwp_linux_buffer_params_v1`).
- **Explicit sync** with `wp_linux_drm_syncobj_manager_v1` when the compositor
  has it (HyperWM does; NVIDIA needs it): the render's binary semaphore is
  exported as a sync_file and imported into a DRM syncobj timeline point
  (acquire); the buffer is reused after the release point signals (waited on
  with a syncobj eventfd in the loop). Without it: implicit sync through
  `DMA_BUF_IOCTL_IMPORT_SYNC_FILE`; without that, a fence wait before the
  commit.
- **`wl_shm` fallback** for compositors without dmabuf (a pixman test
  compositor): render into a host-visible linear image and copy into a memfd
  pool (or import the memfd with `VK_EXT_external_memory_host`).
- Vulkan 1.3 is required (dynamic rendering, synchronization2, timeline
  semaphores). The loader is opened at run time (`ash`'s `loaded` feature),
  so HyperTK links no Vulkan library.

### Frames

- A surface draws only when it has damage or a running animation. It asks for
  `wl_surface.frame` on every commit while animating; the callback starts the
  next frame (layout, render, commit). Animations are stepped to the expected
  presentation time, from `wp_presentation` feedback when available.
- `wp_fifo_v1` and `wp_commit_timing_v1` are used when the compositor has them.
- Damage: each buffer remembers the frame it last held (buffer age); a frame
  repaints the union of the damage since then under a scissor, and sends
  `damage_buffer` for its own damage only.
- Fractional scale: `wp_fractional_scale_v1` gives the scale in 120ths; the
  buffer is `round(logical × scale)` pixels and `wp_viewport` maps it back to
  the logical size. Integer scales without the protocol use
  `wl_surface.set_buffer_scale`.

### Colour

- Interface surfaces are sRGB and blend in encoded space with premultiplied
  alpha, as Qt Quick and Android do, so that colours with alpha, shadows and
  gradients look as they do in the QML shell (render targets are `UNORM`, not
  `SRGB`). Shaders that do their own light mixing (the default wallpaper)
  linearise themselves, as they already do.
- Video surfaces get an image description from `wp_color_manager_v1`:
  parametric PQ or HLG with BT.2020 primaries and the content's luminances for
  passthrough (mpvbackground's `set_luminances(50, peak, 203)` rule), or sRGB
  with tone mapping; buffers are 10-bit (`A2B10G10R10`) or half float when the
  compositor offers them.
- Embedded, video frames reach the compositor as external images
  (hypertk-video's shared-image output) that carry their own description:
  each `SharedFrame` names its transfer (PQ/BT.2020 in passthrough, gamma
  2.2 when HDR content is tone mapped, sRGB for SDR content), its peak after
  the player's compression and the stream's mastering display, MaxCLL and
  MaxFALL; the shell describes the frame with them (maximum luminance = that
  peak, the light levels limited to it), so that the compositor shows the
  frames 1:1 below the panel's peak instead of tone mapping them a second
  time. The passthrough target peak is the output's (its colour
  description's maximum) unless the settings name one.

## 7. The scene and the renderer

`hypertk-scene` is a retained tree of render nodes, owned by the items of
section 11 and rebuilt only where something changed:

- `Rect`: fill (colour or linear/radial gradient), per-corner radii, border;
  drawn as signed distance fields, so rounding is exact at any scale.
- `Image`: a texture (decoded image, glyph run, captured window, video frame),
  fill modes (stretch, fit, crop, tile), source rect, smoothing, mipmaps.
- `Text`: a positioned glyph run (section 8) with colour and decorations.
- `Shader`: a custom SPIR-V fragment shader with its uniform block and
  textures, Qt Quick's `ShaderEffect` contract (below).
- `Clip`: rectangle or rounded rectangle (SDF clip in the shader; nested clips
  intersect).
- `Layer`: an offscreen subtree with opacity and an effect chain: blur (dual
  Kawase, radius in logical pixels), drop and rectangular shadows (analytic,
  as `RectangularShadow`), colorise, mask.
- `Transform`: 2D affine (translate, scale, rotate about an origin).

Every node knows its bounds; a change marks the old and new bounds damaged.
The renderer (`hypertk-render`) walks the tree front to back for opaque and
back to front for blended nodes, batches by pipeline into instanced draws,
keeps glyphs in an R8 atlas (colour glyphs and small images in an RGBA atlas),
pools offscreen layers, and uses one bindless descriptor set for textures.

**Shader nodes.** hyper-shell's fragment shaders are GLSL 450 written for Qt's
`ShaderEffect` (`qt_TexCoord0` in, `fragColor` out, a std140 block at binding 0
starting with `mat4 qt_Matrix; float qt_Opacity;`, samplers at their
bindings). They compile unchanged to SPIR-V at build time (`hypertk-shaders`,
`naga`); the build also extracts the block's member offsets, so the node writes
`qt_Matrix`, `qt_Opacity` and the named properties into the right place. The
shell's vertex stage is HyperTK's (a quad with `qt_TexCoord0`). Batch 1
verifies naga on the three shaders; if a construct is missing (combined
samplers are the likely one), the build adapts the source text before
compiling, and the shader files stay as they are.

## 8. Text

Pure Rust, from permissive crates and our own code:

- **Fonts**: the font directories and aliases come from fontconfig's own
  configuration files (`fonts.conf`, parsed with `fontconfig-parser`, MIT) and
  a scan of the directories; matching by family, weight, width, slant and
  generic aliases (`sans-serif`, `monospace`) with fallback chains per script;
  the shell's bundled fonts (Material Symbols Rounded, Apache-2.0; Google Sans
  Flex, OFL-1.1, see section 18) load from its own directory.
- **Shaping**: `harfrust` (MIT, the Rust port of HarfBuzz) with OpenType
  features (ligatures for Material Symbols' icon names) and variable axes
  (`FILL`, `wght`, `GRAD`, `opsz`; Google Sans Flex's `wdth`, `ROND`).
- **Outlines**: `skrifa`/`read-fonts` (MIT OR Apache-2.0): outlines at the
  requested variation, hinting off by default, COLR and bitmap (CBDT) glyphs
  for emoji.
- **Rasterisation**: our own coverage rasteriser (8-bit, four subpixel
  x-positions), cached in the atlas per font, size, variation and subpixel
  bin.
- **Layout**: bidi (`unicode-bidi`), line breaking (`unicode-linebreak`),
  graphemes and words (`unicode-segmentation`); paragraphs with wrap modes,
  eliding (end, middle, start), maximum lines, line height, letter spacing,
  alignment, and the rich text subset that notifications allow (`b`, `i`, `u`,
  `a href`, `img`).

## 9. Input

- **The seat**: `wl_pointer` (v9: `axis_value120`, `axis_source`,
  `axis_relative_direction`), `wl_keyboard` (keymap fd, repeat info,
  modifiers), `wl_touch`, `zwp_tablet_v2` tools (pen and eraser, pressure,
  tilt, proximity), `zwp_pointer_gestures_v1` (swipe, pinch, hold).
- **Device classes**: `TouchScreen` (wl_touch), `Stylus` and `Eraser`
  (tablet tools), `Mouse` and `TouchPad` (wl_pointer, told apart by
  `axis_source`: wheel versus finger or continuous). The QML shell could not
  tell a wheel from a touchpad (Qt reports both alike on Wayland); HyperTK can,
  so "gestures are touch's" holds exactly.
- **Dispatch** follows Android's `ViewGroup.dispatchTouchEvent` (Apache-2.0):
  a down picks the target chain by hit testing (visible, enabled, clip, input
  region); ancestors may intercept once their gesture is recognised (past the
  touch slop), and the child then gets a cancel. Passive observers see events
  without taking them (the shell's "touchWatch" pattern). Pointer capture
  during a drag. `ViewConfiguration` values (touch slop 8 dp, long press
  400 ms, tap timeout 100 ms, double tap 300 ms, minimum and maximum fling
  velocities) scaled by the screen's dp.
- **Detectors**: tap, double tap, long press, drag (threshold, axis, accepted
  devices), fling (velocity from section 10), pinch, hover with cursor shape,
  wheel (notches of 120 and pixel deltas, kept apart).
- **Keyboard**: keymap and state from HyperWM's libxkbcommon port (its batch
  B1; until it exists, key events carry keycodes and modifiers but no text),
  key repeat on a timerfd,
  focus chain and keyboard navigation (Tab, arrows), shortcuts per window.
- **Text editing**: a text input element with selection, clipboard
  (`wl_data_device`, primary selection), password echo, and input methods
  through `zwp_text_input_v3`.
- **Cursors**: `wp_cursor_shape_manager_v1` by shape name; without it, Xcursor
  themes read by our own parser.
- **In the compositor** (planned, section 2): with the embedded backend the
  shell's input comes from the compositor, which reads the devices through
  `hypertk-libinput` and recognises gestures with `hypertk-gestures`; the seat
  above stays for the client backend.

## 10. Animation

Android's motion, translated from AOSP (android17-qpr2-release) and androidx
(both Apache-2.0):

- **Interpolators**: `PathInterpolator` (cubic Béziers), Material 3 easing
  tokens (standard, emphasized, emphasized decelerate and accelerate, ...),
  `Interpolators` of SystemUI and Launcher3, and the easing curves the QML
  shell uses (`OutCubic`, `InOutQuad`, `OutBack`, ...), written from their
  formulas.
- **Animators** on the frame clock: duration, interpolator, start delay,
  repeat, reverse; property animations and Behaviors (section 11).
- **Physics**: `SpringForce`/`SpringAnimation` (stiffness, damping ratio,
  velocity, thresholds, solved exactly per step as the shell's `motion.js`
  does), `FlingAnimation`, `OverScroller`/`Scroller` (the spline fling of
  Android's lists), Launcher3's resistance curves where the shell uses them.
- **Velocity**: `VelocityTracker` with Android's LSQ2 and impulse strategies
  (frameworks/native `VelocityTracker.cpp`), fed with the seat's timestamps.

## 11. The toolkit API

QML's model, written in Rust:

- **Properties**: `Prop<T>` holds a value or a binding (a closure); reading a
  property inside a binding records the dependency, so the binding is
  re-evaluated lazily when one of its inputs changes (as QML bindings are).
  Change handlers (`on_change`), derived values (`Memo`), effects, and
  Behaviors: an assignment to a property with a Behavior animates to the new
  value. Changes made while an event is handled are settled before layout and
  rendering, in dependency order, so no handler sees a half-updated state.
- **Items**: a tree of `Item`s with geometry (`x`, `y`, `width`, `height`,
  implicit sizes), anchors and margins (implemented as bindings, as in QML),
  `z`, `visible`, `enabled`, `opacity`, `clip`, scale and rotation about an
  origin, and the scene nodes and handlers they own. Dropping an item drops its
  bindings, handlers and nodes.
- **Elements**: `Rectangle`, `Text`, `Image`, `Icon` (Material Symbols by
  name), `ShaderEffect`, `Blur`/`MultiEffect`, `Shadow`, `ClippingRectangle`,
  `TextInput`, `Flickable`, `ListView` and `GridView` (delegates recycled,
  Android scrolling), `Repeater` (keyed by model identity), `Loader` (lazy),
  `Row`/`Column`/`Grid` positioners, `Timer`.
- **Handlers** as components on items: `TapHandler`, `DragHandler`,
  `HoverHandler`, `WheelHandler`, `PointHandler`, `LongPress`, each with
  accepted devices and buttons, built on section 9.
- **Windows**: `LayerWindow` (layer, anchors, exclusive zone and edge,
  margins, keyboard interactivity none/exclusive/on-demand, namespace, input
  region; layer changes at run time), `LockWindow` (ext-session-lock),
  `InputPopup` (input method popup), `ToplevelWindow` (xdg-shell, for future
  programs). A window owns one item tree and one presented surface.
- **Screens**: the outputs as a model (name, description, make and model,
  physical size in mm, scale, logical geometry, transform, colour
  capabilities), with hot-plug; per-screen instantiation of a component, as
  Quickshell's `Variants` over `Quickshell.screens`.
- **IPC**: programs register commands (`target`, `function`, arguments) served
  on a Unix socket under `$XDG_RUNTIME_DIR`, with a small client (`<program>
  ipc <target> <function> [args]`), the counterpart of Quickshell's
  `IpcHandler`.

The translation table from QML to this API is in hyper-shell-rust's
`docs/PORT-MAP.md`.

## 12. Accessibility

Every item can carry a role, name, description, state and actions; the toolkit
derives them for its elements (buttons, text, inputs, lists). The tree is
exported over AT-SPI with `accesskit` and `accesskit_unix` (MIT OR
Apache-2.0, on `zbus`), so screen readers see the shell. The on-screen
keyboard follows other applications' focused text fields through the AT-SPI
client side (`atspi`, Apache-2.0 OR MIT), as the QML shell does for X11
applications.

## 13. Settings: Lua files, the state file and dconf

HyperDE's settings live in Lua files under one configuration directory
(`$HYPERDE_CONFIG_DIR`, else `$XDG_CONFIG_HOME/HyperDE`): `hyperwm.lua`,
`hyper-shell.lua` and `hyperde.lua`, each with a module directory
`<file>.d/`, above packaged defaults and the built-ins of each program's
catalogue. In every layer the main file is evaluated before the layer's
modules, so the modules win (inside a `.d` directory the earlier name wins:
`00-x.lua` beats `10-y.lua` beats `99-z.lua`, the opposite of `sysctl.d`). The
priority, highest first: the runtime layer, the user's modules, the user's
main file, the packaged mode overlay's modules and main file, the packaged
defaults' modules and main file, then the built-in values; a file sees (and
may read) only what files of a lower rank set before it. The files, the layers and their priority, the `require`
rules, errors and safe mode are described in HyperWM's `docs/CONFIG.md`.
There is no migration: settings kept in dconf or in older configuration
files are not read, and the Lua files are the only source (CONFIG.md
section 12). The shell's runtime state (pins, tile layout, toggles) is a
machine-written state file, `$XDG_STATE_HOME/HyperDE/hyper-shell-state.lua`.
Two crates hold the machinery (their frozen contracts are
`docs/api/hypertk-luaconf.md` and `docs/api/hypertk-luaedit.md`):

- `hypertk-luaconf`: locations, plans (which files, in which rank),
  catalogues, the per-file staging of one generation, data-file evaluation
  (`data::evaluate`, a fresh restricted Lua state per generation), the
  inotify watcher (with a hypertk-core adapter), the settings lock, atomic
  writes and the state file;
- `hypertk-luaedit`: a lossless Lua tokenizer and statement scanner that
  finds the literal a config call sets and edits exactly that span.

The toolkit binds settings to properties (`crate::settings`): a key's value
is a `Prop`, and writing the property writes the key. `Setting<T>` is
generic over a `SettingBackend` (one key: get, set, reset, writability with
a reason, provenance, change notifications):

- the luaconf backend: `LuaSettings`, one shared source per data program
  (`hyper-shell.lua` or `hyperde.lua`) that evaluates the program's files
  once per generation, keeps the `Snapshot` and the state file, follows
  both through the luaconf watcher on the app's event loop
  (`App::lua_settings`) and notifies the props whose keys changed. Values
  cross as GVariants typed by the catalogue, so `Setting<T: ToVariant +
  FromVariant>` is unchanged for its users;
- `settings::writer::DataFileWriter`, the write model for data files
  (docs/api/hypertk.md section 11.4), public so that the settings app reuses it:
  a settings app writes only the user's main file: a value whose winner is a
  literal in the main file is replaced there, one whose winner is the
  overlay, the defaults, the built-ins or nowhere is inserted into it, and
  one that equals what the chain gives below the main file is removed instead
  of pinned. A setting whose winner is a user module or another helper file
  is locked ("Set in hyper-shell.lua.d/20-x.lua", because writing the main
  file would not change the effective value), as is one computed by code
  ("Set by code in hyper-shell.lua:12"), or in safe mode or a file that
  cannot be edited; every write holds the settings lock, verifies the
  edit, writes atomically, marks its own write for the watcher's echo
  suppression and checks the result by evaluating again;
- the dconf backend (feature `dconf`, on by default): a key of a GSettings
  schema, for what still lives in dconf (the GTK bridge's targets and the
  proxy password).

dconf stays available, compatible with GLib, because GTK applications read
it: the shell's bridge writes their keys from `hyper-shell.lua`. dconf and
GLib are LGPL, so HyperTK implements the formats and the protocol itself:

- `hypertk-gvariant`: the GVariant type system, the serialised normal form
  (alignment, framing offsets, maybe and variant encodings, both endiannesses)
  and the text form. It is also the value currency between `Setting<T>` and
  its backends.
- `hypertk-gvdb`: the GVDB container (header, hash table, chained buckets,
  string and list items), read through mmap and written atomically
  (temporary file and rename).
- `hypertk-dconf`:
  - the profile (`$DCONF_PROFILE`, `$XDG_CONFIG_HOME/dconf`, `/etc/dconf/profile/user`)
    and the stack of databases (the user's, system databases, locks);
  - reads with change notification: subscription to the writer's `Notify`
    signal and the invalidation flag file in `$XDG_RUNTIME_DIR/dconf/`;
  - writes as change sets through `ca.desrt.dconf.Writer.Change` on the
    session bus;
  - no event loop of its own in the caller's thread: reads are plain memory
    reads of the mapped databases; the D-Bus side (writes, `Notify`) runs on
    the crate's own thread with zbus's blocking API and hands changes to the
    caller through a queue and an eventfd that any loop polls, HyperWM's as
    well as HyperTK's;
  - the writer service, `hypertk-dconf-service`, bus name `ca.desrt.dconf`,
    object `/ca/desrt/dconf/Writer/user`: `Init`, `Change(ay) → s`,
    `Notify(s, as, s)`;
  - GSettings schemas: `.gschema.xml` parsing, compilation to GLib's
    `gschemas.compiled` layout, and typed access with defaults, ranges and
    choices from the compiled schemas.

`App::dconf`, `App::watch_dconf`, `App::settings` and the `hypertk::dconf`
re-export sit behind the `hypertk` crate's feature `dconf`; without it the
toolkit builds and links no dconf code.

Compatibility tests run GLib's own tools against our files and service when
they are installed (as external programs in the isolated environment, never
linked).

## 14. Shell services

Each service is a main-thread object with reactive properties and methods,
created on first use and fed by async tasks on the local executor:

- **Wayland**: session lock, idle notification (with and without inhibitors
  honoured) and inhibition, the input method (`zwp_input_method_v2`, surrounding
  text, content type, commits, popups) and virtual keyboard, foreign toplevels
  (list, activate, close, minimise state) with live thumbnails captured as
  dmabufs into Vulkan textures (`hyperwm_toplevel_export_v1`, or
  `ext_image_copy_capture_v1`), outputs with their colour descriptions, screen
  capture (screenshots, colour picker), gamma and CTM (night light, screen
  effects), clipboard. With the embedded backend these become calls into the
  compositor (section 2).
- **Compositor IPC**: HyperWM's request and event sockets
  (`$XDG_RUNTIME_DIR/hyperwm/<signature>/.socket.sock` and `.socket2.sock`),
  typed and reactive (monitors, workspaces, clients, devices, layers,
  workspace rules, options, `locked`), dispatch with HyperWM's classic
  `dispatch NAME ARGUMENT` syntax.
- **System (D-Bus)**: logind/elogind (lock and unlock signals, sleep,
  inhibitors, power actions, `SetBrightness`), UPower and power profiles, the
  notification server, the system tray (StatusNotifierWatcher when none runs,
  host, DBusMenu), MPRIS (`hypertk-svc-system`); NetworkManager (devices,
  access points, connections, VPN, hotspot, a secret agent for Wi-Fi and VPN
  secrets; `hypertk-svc-network`), BlueZ (adapters, devices, a pairing agent;
  `hypertk-svc-bluetooth`), the polkit authentication agent (dialog in the
  shell; authentication through the system's `polkit-agent-helper-1`;
  `hypertk-svc-polkit`). The agents answer only the daemon that owns the
  well-known name (`SenderGate`), and secrets travel as `hypertk_dbus::Secret`.
- **PipeWire**: a native-protocol client in Rust (`hypertk-pipewire`) on the
  event loop's thread, with the audio model the shell uses.
- **PAM**: conversations for the lock screen (password and others, messages,
  failures), on a worker thread.
- **Desktop**: applications and their icons, launching, processes, files.
- **Hardware**: backlight, IIO accelerometer (auto-rotate) and light sensor,
  rfkill, torch LEDs, the tablet-mode switch, gamepads (screensaver activity,
  ported from mpvbackground, MIT).

## 15. Video

`hypertk-video` plays the wallpaper and screensaver videos with Vulkan Video
(libmpv and FFmpeg are GPL/LGPL):

- Demuxers for MP4 (ISO BMFF) and Matroska/WebM, written from the
  specifications.
- Bitstream parsers for H.264, H.265 and AV1 (parameter sets, slice and frame
  headers, SEI and metadata OBUs for HDR), translating permissive references:
  Mesa (`vk_video.c`, the radv and anv video code; MIT), NVIDIA's Vulkan video
  samples and their parser (Apache-2.0, MIT), ChromeOS cros-codecs (BSD-3).
- Decode sessions with `VK_KHR_video_decode_queue` and the H.264, H.265 and
  AV1 extensions; decoded picture buffer management per codec; output images
  sampled by the renderer or presented directly as a dmabuf subsurface (the
  wallpaper, with no shell content over it, needs no composition pass).
- Looping, muted playback on its own clock; pause under a covering
  screensaver or a fullscreen window.
- HDR: passthrough with the content's description, or tone mapping
  (BT.2390-style curve written from the standard) with a peak brightness, and
  dynamic peak detection by a compute pass over each frame's luminance.
- Hardware decoding only: when the device cannot decode the stream, the
  surface shows mpvbackground's notices (no video selected, file not found,
  format not supported), dim and moving every minute.

The shell's wallpaper and screensaver (in hyper-shell) carry over all of
mpvbackground's behaviour (its README is the specification): per-function
screens (one, selected or all), idle timer with inhibitors honoured (part of
the shell's idle policy, section 2), dismissal rules, manual mode, preview,
fullscreen hold-back, commands (run/kill/toggle/reload/status), with settings
in `hyper-shell.lua` (section 13). With the embedded backend the video frames reach the compositor's
scene without a copy, each with its own HDR description: PQ/BT.2020 with the
frame's peak (the content's, at most the output's peak the player compressed
it to) and the stream's mastering display, MaxCLL and MaxFALL; gamma 2.2 for
tone-mapped frames (section 6, "Colour").

## 16. Testing

- **Unit tests** in every crate (`cargo test`), including the GVariant and
  GVDB round trips, generated protocol code (the scanner's golden tests live
  in HyperWM), text layout, input dispatch with synthetic events, animation
  curves and physics against values computed from the Android sources.
- **Render tests** offscreen on Mesa's software Vulkan (lavapipe) for
  determinism, compared with reference images within a tolerance; the same
  tests also run on the real GPU.
- **Wayland tests** against a nested compositor in a private environment:
  `env -i`, a temporary `HOME`, a private `XDG_RUNTIME_DIR` with a short path
  (Unix socket paths are limited to 108 bytes), a private D-Bus, a headless
  labwc as the parent and HyperWM nested in it (`LIBSEAT_BACKEND=seatd`),
  outputs created through `hyperctl`, screenshots compared with expectations.
  `cargo xtask rig` starts and stops it; the user's session and files are
  never touched.
- **dconf compatibility**: GLib's `gsettings` and `dconf` (when installed)
  read our databases and compiled schemas and talk to our writer service, in
  the private environment.
- **License gate**: `cargo xtask license-check` reads `cargo metadata` and
  fails on any package whose license expression has a term outside the
  allowlist, or whose name belongs to the Smithay organization; the same check
  runs as a `#[test]`, so `cargo test` fails too.
- **Embedded tests** on `hypertk-fake-host`: the backend's registration,
  loop, input, lock and isolation (`tests/embedded_backend.rs`,
  `embedded_isolation.rs`) and the parity of the two backends, pixel for
  pixel, with the kiosk case and the image pool's memory
  (`tests/embedded_parity.rs`); the shell's embedded binary is started in
  process on HyperWM's headless compositor (hyper-shell-rust's
  `crates/hyper-shell-embedded/tests`).
- **glibc check**: `cargo xtask check-glibc` runs the rustup check of section
  1 for the whole workspace, all targets.

## 17. Porting rules for upstream code

- A ported file starts with its origin, as in HyperWM:

  ```rust
  // Ported from libwayland 1.24.0 (MIT):
  //   src/wayland-client.c
  // See LICENSES/MIT-wayland.txt.
  //
  // PORT: <one line per deviation>
  ```

  AOSP files name the branch (`android17-qpr2-release`) and their path; Mesa
  files the Mesa version; new files say "HyperTK, no upstream counterpart".
- C and C++ code that is ported line by line (libwayland, Mesa's WSI, the
  protocol parts of libpipewire) follows HyperWM's `docs/PORTING.md` tables. Java and Kotlin code
  (AOSP) is translated to idiomatic Rust with the same names in snake case,
  the same constants and the same order of statements where behaviour depends
  on it.
- Constants keep their upstream names and values, with the upstream source in
  a comment.
- `NOTICE` lists every upstream and its license; `LICENSES/` holds the texts.

## 18. Decisions and open points

Decided here:

1. Presentation without the Vulkan Wayland WSI, through dmabuf buffers with
   explicit sync and a `wl_shm` fallback (section 6).
2. The protocol layer uses HyperWM's pointer and signal model, because the
   scanner's client code does; the toolkit above it uses plain Rust ownership
   and reactive properties.
3. Android's touch dispatch and motion (sections 9 and 10).
4. One main thread with a local executor; workers for blocking work.
5. Interface rendering blends in sRGB-encoded space, like Qt Quick and
   Android, for the same look.
6. Keymaps come from HyperWM's libxkbcommon port (its batch B1); HyperTK
   writes none. Typing text into the toolkit's fields waits for it.
7. HyperDE is split as GNOME is (section 2): HyperDE manages the session,
   hyper-shell and HyperWM run in one process through `hyperwm-embed`,
   HyperWM also runs on its own, and HyperTK has a client and an embedded
   backend.
8. The input stack and gesture recognition belong to HyperTK; the compositor
   uses them (section 2).

Open points:

1. **Text for HyperWM.** `hypertk-text` has no UI dependency; HyperWM's B3
   (text shaping and fonts instead of cairo and pango) could use it.
2. **D-Bus for HyperWM.** HyperWM's map leaves the choice between `zbus` and
   an own client to B1; `hypertk-dconf` uses `zbus` as HyperTK's rules say, so
   HyperWM gets `zbus` through it.
3. **Google Sans Flex** is under the SIL Open Font License 1.1, which is not
   in the allowlist of section 1 (it is a font license, permissive for use
   and redistribution, with conditions on renaming modified versions). The
   QML shell bundles it; whether the Rust shell does is open.
4. **The wire split**: `hypertk-wayland-client` depends on
   `hyperwm-wayland-server` for `wire` until HyperWM makes
   `hyperwm-wayland-wire` (its API.md section 1).
5. **One Vulkan device** (decided in fleet 4): `hyperwm-vulkan` stayed and
   `hypertk-vk` is deleted; HyperTK's crates call hyperwm-vulkan (mapping in
   docs/EMBEDDED.md section 3.1), and `hyperwm_vulkan::static_tls::reserve`
   is the one static TLS workaround.
6. **The login screen**: the shell in a greeter mode, with a display manager
   daemon of its own instead of greetd (GPL-3, ideas only), is undecided.
7. **HyperDE's D-Bus interfaces** for the end-session dialog and for the
   inhibitors it answers are defined on HyperWM's side together with
   `hyperwm-embed`.
