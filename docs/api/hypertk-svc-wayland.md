# `hypertk-svc-wayland`: the binding contract (batch 3)

Version 0.0.1. Binding as `docs/API.md` section 2 says: implement exactly
the public items of `crates/svc-wayland/src` (and the additive pieces of
section 4 in `hypertk-render`, `hypertk-scene` and `hypertk`); their doc
comments are part of this contract. Where something cannot work as written,
implement the closest working form, keep every dependant compiling (also
hyper-shell-rust), and report it under `contract_issues`.

## 1. What it is

The shell's Wayland services that are not windows: foreign toplevels
(QML's `ToplevelManager`), live thumbnails (QML's `ScreencopyView`),
screenshots and the colour picker (the shell's `dms screenshot` and `dms
color pick`), the outputs' colour descriptions, idle notification and
inhibition (QML's `IdleInhibitor`, mpvbackground's idle timer), gamma and
CTM (Night Light, screen effects), clipboard management. The session lock
stays `hypertk::LockWindow`; the input method and the virtual keyboard are
batch 6.

Dependencies (final for batch 3; `crates/svc-wayland/Cargo.toml` belongs to
the contract phase, a missing dependency is reported, not added):
`hypertk-core`, `hypertk-wayland-client`, `hypertk-protocols`,
`hyperwm-utils`, `hyperwm-vulkan`, `hypertk-render`, `hypertk-scene`,
`hypertk-image`, `png`, `rustix`, `futures-lite`, `log`; dev:
`hypertk` (feature `testing`), `hyperwm-wayland-server`. No dependency on
the `hypertk` crate outside tests. `unsafe` only for `mmap` of `wl_shm`
buffers (and what `rustix` marks unsafe), each with `// SAFETY:`;
`#![deny(unsafe_op_in_unsafe_fn)]` is set.

**Threading.** Everything is `!Send` (main thread). Getters plus
`subscribe(callback) -> Subscription` (hypertk-core's); callbacks run on the
loop's thread after the state changed, in subscription order, never while a
`RefCell` borrow is held; a callback may drop its subscription or the
service.

**One connection: the App's.** Every service binds its globals on the
`Connection` and `GlobalList` the caller passes, which are the `App`'s
(`App::connection()`, `App::globals()`), with every proxy on the default
queue, so the `App`'s `WaylandSource` dispatches them and nothing else is
needed (no thread, no queue, no second `WaylandSource`). It must be the
App's connection because the requests take objects of that connection:
`zwp_idle_inhibit_manager_v1.create_inhibitor` takes the caller's
`wl_surface`; `zwlr_foreign_toplevel_handle_v1.activate` the App's
`wl_seat` and `set_rectangle` a surface; color-management, gamma, CTM and
output capture take the `wl_output`s that `hypertk::Screens` bound;
data-control and idle notification take the App's seat; captured frames are
imported into the App's Vulkan device and renderer (`App::vulkan()`,
`App::renderer()`). Binding a global the App also bound (linux-dmabuf,
color-management) creates a second, independent protocol object; that is
fine.

## 2. Ownership for the build phase

Two build agents; every file has one owner; `lib.rs` and `error.rs` are
final (written here; a needed change is a contract issue).

| agent | files | may also change |
|---|---|---|
| `svc-wayland-capture` | `src/toplevels.rs`, `src/capture.rs`, `src/screenshot.rs`, `src/color.rs`, tests `tests/capture_*.rs` (+ `tests/capture_support/`) | `crates/render/src/external.rs` (own) and, additively, `crates/render/src/{record.rs,textures.rs,gpu.rs}`; `crates/scene/src/live.rs` (own; implemented already, fixes only); `crates/hypertk/src/capture_view.rs` (own) and the new test file `crates/hypertk/tests/svc_capture_view.rs` |
| `svc-wayland-control` | `src/idle.rs`, `src/gamma.rs`, `src/ctm.rs`, `src/clipboard.rs`, tests `tests/control_*.rs` (+ `tests/control_support/`) | none |

- A module may get private submodules only inside its own directory
  (`src/capture/frames.rs` for `capture.rs`, ...). Cross-module use inside
  the crate is through the public items only (the capture agent's
  `capture.rs` uses `Toplevel::wlr_handle`/`ext_handle`; the control
  agent's `ctm.rs` uses `gamma::whitepoint`, both in its own files).
- "Additively" in render: new private code and new items; no existing item
  removed or changed in signature; batch 1 and 2 tests stay green. Another
  agent (NVIDIA driver investigation) may change render files later: keep
  hunks small, re-read a file right before editing it, format with
  `cargo fmt -p hypertk-render` only.
- Each stub starts with `#![allow(unused_variables, dead_code)]`; its owner
  removes it when the file is done.

## 3. Protocols

Vendored in `crates/protocols/protocols/` with their copyright blocks,
generated in the same `build.rs` run after the batch-1 and 2 files, in
dependency order (`client_roundtrip` green; licences in `LICENSES/` and
`NOTICE`):

| module | file | from | bound here |
|---|---|---|---|
| `wlr_foreign_toplevel_management_unstable_v1` | `wlr-foreign-toplevel-management-unstable-v1.xml` | Hyprland 0.57.2 `protocols/` (HPND-sell-variant) | manager `1..=3` |
| `ext_foreign_toplevel_list_v1` | `ext-foreign-toplevel-list-v1.xml` | wayland-protocols `staging/` | `1` |
| `ext_image_capture_source_v1` | `ext-image-capture-source-v1.xml` | wayland-protocols `staging/` | output and toplevel source managers `1` |
| `ext_image_copy_capture_v1` | `ext-image-copy-capture-v1.xml` | wayland-protocols `staging/` | `1` |
| `hyperwm_toplevel_export_v1` | `hyperwm-toplevel-export-v1.xml` | HyperWM's copy of hyprland-protocols' file (BSD-3-Clause) | `1..=2` |
| `wlr_screencopy_unstable_v1` | `wlr-screencopy-unstable-v1.xml` | Hyprland 0.57.2 `protocols/` (MIT) | `1..=3` |
| `ext_idle_notify_v1` | `ext-idle-notify-v1.xml` | wayland-protocols `staging/` | `1..=2` |
| `idle_inhibit_unstable_v1` | `idle-inhibit-unstable-v1.xml` | wayland-protocols `unstable/` | `1` |
| `wlr_gamma_control_unstable_v1` | `wlr-gamma-control-unstable-v1.xml` | Hyprland 0.57.2 `protocols/` (HPND-sell-variant) | `1` |
| `hyperwm_ctm_control_v1` | `hyperwm-ctm-control-v1.xml` | HyperWM's copy of hyprland-protocols' file (BSD-3-Clause; the XML is version 2, which adds `blocked`) | `1..=2` |
| `ext_data_control_v1` | `ext-data-control-v1.xml` | wayland-protocols `staging/` | `1` |
| `wlr_data_control_unstable_v1` | `wlr-data-control-unstable-v1.xml` | Hyprland 0.57.2 `protocols/` (HPND-sell-variant) | `1..=2` |

Already vendored and used: `wayland` (`wl_shm`, `wl_output`, `wl_seat`),
`linux_dmabuf_v1`, `color_management_v1` (version 2), `xdg_output_unstable_v1`.
HyperWM offers (`crates/compositor/src/managers/protocol_manager.rs`): wlr foreign
toplevel 3, ext list 1, toplevel export 2, screencopy 3, image copy capture
1, idle notify 2, idle inhibit 1, gamma 1, CTM 2, ext data control 1, wlr
data control 2, color management 1 or 3 (config), linux-dmabuf 5.

Not vendored, so not used: `hyperwm-toplevel-mapping-v1` (the window
address of a foreign toplevel; HyperWM offers it at version 1) and
`hyperwm-input-capture-v1` (version 2). The HyperWM address of a toplevel
is reached through its ext identifier instead (section 5).

## 4. Live thumbnails across crates

The path of a captured frame, without a CPU copy:

```text
svc-wayland Capture ── dmabuf (hyperwm-vulkan Image, exportable) ── Renderer::import_external_texture
      │ ready: acquire fence = dmabuf_sync::export_sync_file ──▶ Renderer::external_content_changed
      │ publish ──▶ hypertk_scene::LiveTexture::set_frame(LiveFrame { texture, size, transform, serial })
      │                                     │
      │                                     ▼
      │                 hypertk::CaptureView (demand while visible; TransformNode + ImageNode)
      │ retire old frame: Renderer::external_release_fence ──▶ wait (add_fd READABLE) ──▶ reuse buffer
```

- **`hyperwm-vulkan` (formerly `hypertk-vk`): nothing new.** Existing items suffice:
  `Image::new(ImageDesc { exportable: true, modifiers, usage: SAMPLED, .. })`,
  `Image::export_dmabuf`, `Context::supports_dmabuf_image`,
  `Context::format_modifiers`, `format::format_info`,
  `drm::dmabuf_sync::{export_sync_file, import_sync_file}`,
  `drm::sync_file::{merge, wait}`, `BinarySemaphore::{new(exportable),
  import_sync_file, export_sync_file}`, `DeviceInfo::{render_node,
  primary_node}`, `Extensions::{dmabuf, drm_format_modifier,
  queue_family_foreign, semaphore_sync_fd}`.
- **`hypertk-scene`: `live.rs`, implemented and tested in this phase**:
  `BufferTransform` (the `wl_output.transform` applied to the buffer;
  `buffer_point` follows wlroots 0.20.2's `wlr_box_transform`;
  `display_transform(width, height, target)` maps an image node at `(0, 0,
  width, height)` onto the upright target), `LiveFrame`, `LiveTexture`
  (frame, subscribers, demand count), `LiveDemand`. No other scene change
  is needed: `ImageNode` under a `TransformNode`, and `Scene::damage_node`
  for a new frame in the same texture.
- **`hypertk-render`: `external.rs`, stubs** (contract in the file's
  docs): `ExternalTextureOptions { foreign, opaque }`,
  `Renderer::import_external_texture`, `Renderer::external_content_changed`
  (acquire sync file waited at `FRAGMENT_SHADER` by the next frame that
  samples it), `Renderer::external_release_fence` (a sync file that signals
  when the submitted frames that sampled it finished; `None` when none is
  pending). The foreign queue-family acquire and release barriers around
  frames that sample a foreign texture, the opaque swizzle and the
  per-frame exportable release semaphore are implemented in
  `record.rs`/`textures.rs`/`gpu.rs`, additively.
- **`hypertk`: `capture_view.rs`, stub** (contract in the file's docs):
  `CaptureView` with `source: Prop<Option<LiveTexture>>`, `fill_mode`,
  `smooth`, `constraint_size`, read-only `has_content` and `source_size`;
  demand while effectively visible in a window; implicit size from the
  upright source size. The toolkit does not depend on the services.
  `hypertk::testing` (the fixes agent's `HeadlessWindow`) is declared in
  `lib.rs` behind `#[cfg(any(test, feature = "testing"))]`.

## 5. Semantics beyond the stubs' doc comments

**Toplevels.**
- `Toplevels::new` binds; the first `done` of each handle announces it.
  States: the `state` array of `u32` (`maximized` 0, `minimized` 1,
  `activated` 2, `fullscreen` 3, the XML's enum). HyperWM sends
  `maximized` for a fullscreen window in maximised mode (its
  `protocols/foreign_toplevel_wlr.rs`).
- Pairing with the ext list: HyperWM sends the ext handle's identifier
  as the window's `stableId` in hex (`protocols/foreign_toplevel.rs`), the same
  string `j/clients` reports as `stableId` (svc-hyperwm's `Client`), so the
  shell joins a `Toplevel` to a HyperWM client by
  `identifier == client.stable_id` and captures by HyperWM address with
  `CaptureSource::HyperwmWindow` when it starts from a client.
- `Toplevel::outputs` are `Proxy`s of the App's connection; the shell maps
  them to `hypertk::Screen`s by comparing with `screen.wl_output()`'s
  proxy.

**Capture** (`capture.rs` module docs are the specification): backend
order; dmabuf when the device and format fit, `wl_shm` otherwise; at most
three buffers; acquire and release fences; publishing; demand and `live`;
stop reasons. Additional rules:
- Frame pacing: the next frame is requested when the previous one is
  published (the compositor sends frames as the source changes), never by a
  timer.
- A capture whose source is a closed `Toplevel` fails at once with
  `StopReason::SourceGone`.
- Dropping a `LiveCapture` clears the texture's frame (`set_frame(None)`)
  and frees each buffer after its release fence signalled.

**Screenshots and the colour picker**: `screenshot.rs` module docs.
Region capture prefers wlr-screencopy `capture_output_region`; otherwise
the full output through ext-image-copy-capture, cropped with the output's
logical size from `zxdg_output_v1` (bound by `Capture::new`). The pixels
keep the compositor's capture encoding: HyperWM and Hyprland capture in sRGB
(an HDR output is tonemapped to sRGB SDR, 203 cd/m² at sRGB white; SDR content
is captured exactly), so a screenshot of an HDR output is not PQ and must not
be tagged or converted by the output's colour description.

**Output colours**: `color.rs` module docs; one `OutputColor` per watched
output; descriptions replace each other at `done`.

**Idle**: `idle.rs` module docs. A watch's first state is active; HyperWM
sends `idled` once the timeout passed without input, `resumed` on input.

**Gamma**: `gamma.rs` module docs (the DankMaterialShell port). The ramp
file is a memfd (`MFD_CLOEXEC | MFD_ALLOW_SEALING`), written fully, sealed
(`F_SEAL_SHRINK | F_SEAL_GROW | F_SEAL_WRITE`), offset 0, sent with
`set_gamma`. `pub const gamma::MAX_GAMMA_SIZE: u32 = 1 << 20`: a
`gamma_size` above it is refused (the control is destroyed and `Failed`,
a warning is logged, `set` answers `Error::Invalid` naming the size).

**CTM**: `ctm.rs` module docs (HyperWM's rules,
`crates/compositor/src/protocols/ctm_control.rs`). The manager is bound at
`1..=2`. Only the first manager bound by any client works; HyperWM sends
`blocked` (version 2) to a later one, and `CtmControl` logs it at info,
destroys the manager and answers `Error::Gone` to every later `set` (and
logs the reason at debug for `commit`). A manager bound at version 1 is
silently ignored by HyperWM with no event, so it cannot know.

**Clipboard**: `clipboard.rs` module docs. ext-data-control is preferred;
the wlr protocol has the same requests and events (primary selection from
version 2).

## 6. Tests and where their expectations come from

- **Without a compositor** (integration tests): HyperWM's server core
  (`hyperwm_wayland_server::{Display, Global, Resource}`) on a thread over a
  socketpair, as `crates/protocols/tests/client_roundtrip.rs` runs it; the
  fake globals are written in the test with the generated interface tables
  of `hypertk-protocols` (`Resource::create(client, &module::X_INTERFACE,
  ...)`, `post_event` with `RawArgument`s) and a `wl_output` global; the
  client side is `Connection::connect_to_fd` with the default queue
  dispatched by the test (a `hypertk_core::EventLoop` with a small source,
  or `Connection::dispatch` with timeouts). Each agent writes its own fakes
  (no shared test files). Watchdog on every test.
- **Expected values**: the protocol XMLs' descriptions (event order,
  enum values, units); HyperWM's sources for its behaviour
  (identifier = `stableId` hex; one gamma client per output; CTM rules;
  `ready` sent after the copy's GPU work completed,
  `managers/screenshare/screenshare_frame.rs`);
  wlroots 0.20.2 `util/box.c` for buffer transforms; `drm_fourcc.h` and
  `wl_shm` format definitions for pixel layouts; the gamma values below.
- **svc-wayland-capture**:
  - toplevels: a fake manager announces two handles (app id, title, state
    arrays, `output_enter` with the fake `wl_output`, `parent` v3, `done`),
    changes a title, activates the second, closes the first, `finished`;
    expected `Added`/`Changed`/`ActiveChanged`/`Removed`/`Finished` in that
    order; requests reach the fake with the right opcodes and arguments
    (`activate` carries the seat, `set_rectangle` the surface and the
    rectangle); ext pairing by app id and title, the older of two equal
    candidates.
  - capture over `wl_shm`: a fake ext-image-copy-capture session (`buffer_size
    4×2`, `shm_format XRGB8888`, `done`); on `capture` the fake writes known
    pixels into the client's buffer (it maps the pool's fd), sends
    `transform(6)` (flipped 180) and `ready`; the `LiveTexture` gets a frame
    of size (4, 2) with `BufferTransform::Flipped180`; `failed(stopped)` and
    session `stopped` give `StopReason::SourceGone`; demand 0 sends no
    `capture`. The same through a fake hyperwm-toplevel-export (`buffer`,
    `buffer_done`, `copy`, `flags(y_invert)`, `ready`). Without a renderer
    at hand the shm path is checked through a headless `Renderer` on
    lavapipe (`hypertk_render::testing::select_driver`, "skipped" without it):
    the texture's pixels read back with `render_to_pixels` of a scene with
    the frame's image node equal the fake's pixels with alpha 255.
  - screenshots: the fake's pixels converted upright (each of the eight
    transforms on a 4×2 picture with distinct pixels, expected by hand from
    `wlr_box_transform`), `XRGB2101010` to 8 bits (`round(v · 255 / 1023)`),
    `encode_png` decodes back (`hypertk_image::decode`) to the same pixels.
  - colours: a fake color manager sends `ready2` and the info events
    (`primaries_named 9`, `tf_named 11`, `luminances(2, 1000, 203)`,
    `target_primaries`, `target_luminance(50, 1000)`, `done`); the
    description has `NamedPrimaries::DisplayP3`, PQ, luminances 0.0002, 1000,
    203 (min ÷ 10 000), `is_hdr`; `image_description_changed` brings a new
    one.
  - render external textures (lavapipe, `harness = false` in the render
    crate is not available to this agent: put the GPU test in
    `crates/svc-wayland/tests/capture_gpu.rs` with its own `main`, "skipped"
    when lavapipe or dmabuf export is missing): an exportable image filled
    by a clear, imported with `import_external_texture`, content changed
    with a sync file from a signalled binary semaphore, drawn by
    `render_to_pixels` → the clear colour; `external_release_fence` is
    `Some` right after a frame that sampled it and signals (`sync_file::wait`
    within 5 s), `None` when nothing sampled it.
  - `CaptureView` (`crates/hypertk/tests/svc_capture_view.rs` with
    `hypertk::testing::HeadlessWindow`): demand 1 while visible, 0 when
    hidden or the source is cleared; a frame gives `has_content`,
    `source_size` upright (a Rotate90 frame of 8×6 → 6×8), implicit size ÷
    scale and fitted into `constraint_size`; without a renderer no nodes.
  - rig (`#[ignore = "needs the rig: cargo xtask rig run -- cargo test
    -p hypertk-svc-wayland -- --ignored"]`, own instance
    `--instance svc-wayland-capture`): an `App` with a `ToplevelWindow`
    titled `capture-test`; it appears in `Toplevels` with the App's app
    id, `activated`; its identifier equals the `stableId` of the matching
    `hyperctl -j clients` entry; a live capture of it (dmabuf on the real
    GPU) publishes frames whose size equals the window's buffer size; a
    screenshot of the output and `pick_color` of a pixel of the window's
    known colour equal it within 1/255; output colour description present
    for the rig's outputs (sRGB on the headless labwc parent).
- **svc-wayland-control**:
  - gamma values (DankMaterialShell's `gamma.go` formulas evaluated
    independently in Python at contract time; tolerance 1e-6 for white
    points, exact for ramps):

    | kelvin | white point (r, g, b) |
    |---|---|
    | 6500 | 1.000000, 1.000000, 1.000000 |
    | 6000 | 1.000000, 0.975219, 0.935145 |
    | 4000 | 1.000000, 0.823415, 0.597612 |
    | 3000 | 1.000000, 0.697699, 0.388712 |
    | 2500 | 1.000000, 0.617219, 0.251946 |
    | 1900 | 1.000000, 0.507777, 0.000000 |
    | 1000 (clamped to 1667) | 1.000000, 0.462962, 0.000000 |

    `GammaRamp::from_temperature(4, 4000, 1.0)` = red `[0, 21845, 43690,
    65535]`, green `[0, 17987, 35974, 53962]`, blue `[0, 13054, 26109,
    39164]`; `from_temperature(5, 3000, 1.2)` = red `[0, 20642, 36780,
    51565, 65535]`, green `[0, 15292, 27248, 38201, 48550]`, blue `[0,
    9392, 16735, 23462, 29819]`; `identity(4)` = `[0, 21845, 43690, 65535]`
    per channel; DMS's own test properties too (first entry 0, monotonic,
    blue rises with temperature).
  - gamma protocol with a fake: `gamma_size(4)` → `Ready { size: 4 }`;
    `set` sends an fd whose content is exactly `to_bytes()` (24 bytes) and
    is sealed; a wrong size is `Invalid` and sends nothing; `failed` →
    `Failed` and `set` fails; drop sends `destroy`; `gamma_size(1 << 20)`
    → `Ready`, `gamma_size((1 << 20) + 1)` → `Failed`, `destroy` sent,
    `set` → `Invalid`.
  - CTM with a fake: `set` then `commit` reach it as `set_ctm_for_output`
    with the nine fixed-point values and `commit`; a negative or NaN
    component is `Invalid` and nothing is sent; `Ctm::then` multiplies
    (`diagonal(0.5, 1, 1).then(diagonal(1, 0.5, 1))` = `diagonal(0.5, 0.5,
    1)`, and a non-diagonal case by hand).
  - idle with a fake: `get_idle_notification(5000, seat)` for
    `honor_inhibitors`, `get_input_idle_notification` (v2) otherwise, v1
    refuses the latter with `Unsupported`; `idled`/`resumed` toggle
    `is_idle` and call subscribers; drop sends `destroy`; inhibitors send
    `create_inhibitor(surface)` and `destroy`.
  - clipboard with a fake (ext and wlr): offers with their MIME types,
    `selection`/`primary_selection` replacing the previous offer (invalid
    afterwards), `receive` through the pipe (the fake writes and closes),
    `max_bytes` and the timeout; `set_selection` creates a source with the
    offered types, the fake's `send(mime, fd)` gets exactly the bytes and
    EOF; `cancelled` clears ownership; `finished` → `Gone`.
  - rig (instance `svc-wayland-control`): idle with a 1 s timeout and no
    input → idle within 3 s, a virtual pointer motion (`hypertk-pointer`)
    → active; an inhibitor on a visible `LayerWindow` keeps a
    `honor_inhibitors` watch active for 3 s while an input-only watch turns
    idle; the selection set by one `DataControl` is read back by a second
    connection's `DataControl` (and by `wl-paste` when installed, run in
    the rig's environment); gamma: `Ready` and `set` works, or `Failed`
    (the nested backend may not do gamma: printed "skipped"); CTM: `set` +
    `commit` accepted without a protocol error (a roundtrip after it
    succeeds).
- **Done** (each agent, for its files): the crate builds, its tests pass
  (rig tests in the rig too), clippy `-D warnings`, the glibc check, and
  `cargo check --offline --workspace --all-targets` passes in HyperTK and in
  hyper-shell-rust.

## 7. Build-phase notes: `svc-wayland-control`

What the build of `idle.rs`, `gamma.rs`, `ctm.rs` and `clipboard.rs` added to
or found beside the text above (the public interface of the four files is
the one of the stubs; the additions are additive).

- **`Ctm::MAX_COMPONENT`** (new, `8_388_607.0`): `wl_fixed_t` is 24.8 fixed
  point, so a larger component cannot be sent. `CtmControl::set` refuses it
  with `Error::Invalid` like a negative or non-finite one (`Ctm::is_valid`
  itself is unchanged). Components go out rounded to the nearest 1/256.
- **`IdleInhibitors::inhibit`** panics when the surface's proxy was destroyed
  already (it needs the proxy to report `IdleInhibitor::surface`); a caller
  bug, documented on the method.
- **An inhibitor made right after the window's first frame did not count** in
  the rig: a `honor_inhibitors` watch turned idle although an inhibitor on
  the mapped layer surface existed (reproduced several times). Made 500 ms
  after the first frame, the inhibitor works for layer surfaces of every
  layer and for a toplevel. HyperWM's recheck of the idle inhibitors
  looks at the surface's view when the inhibitor is created (and on focus and
  window changes) and requires a non-zero alpha; the likely cause is the
  fade-in still being at 0, which was not verified. The shell's Keep awake
  window is up long before it is used; code that creates window and
  inhibitor together should create the inhibitor after the window has been
  visible for a moment.
- **Gamma in the nested rig**: HyperWM answers `failed` to
  `get_gamma_control` on the rig's outputs (the nested and headless backends
  have no gamma ramp), so `GammaState::Failed` is what the rig test sees and
  prints "skipped". A second control on the same output is `Failed` as well.
  The ramp-writing path is covered by the fake-compositor tests.
- **CTM in the nested rig**: `set_ctm_for_output`, `commit`, a reset and
  destroying the manager are accepted by the nested HyperWM without a
  protocol error (a roundtrip after each succeeds). Whether the matrices
  change the picture on the headless backend is not checked.
- **Clipboard**: the services need the thread's `hypertk_core::EventLoop` for
  `Offer::receive` (the pipe wait and the 5 s limit; without a loop it is
  `Error::Failed`, `Offer::receive_fd` needs none) and for writing `send`
  data (without a loop only what the pipe takes at once is written).
  `DataControl::new` does no roundtrip: the current selections are known
  after the loop's first dispatch. A request queued by a handler (the destroy
  of a cancelled source, of a failed gamma control or of a finished device)
  goes out with the loop's next flush, because the proxy is only released
  after its own handler returns. ext-data-control's primary selection works in
  the rig (HyperWM, ext version 1).
- **Output arguments** (`GammaManager::control`, `CtmControl::set`): the
  generated requests take a `CcWlOutput`, the services take the caller's
  `Proxy`; they wrap it in a proxy wrapper for the call so that the caller's
  dispatcher is untouched and nothing is released. The wrapper is marked
  destroyed after each request (as in `capture.rs` and `color.rs`), so
  dropping it never asks for a destructor request on a wrapper (which the
  client library logs as "destructor request on the wrapper"); the tests
  install a log handler and check that no such message appears.
- **Tests**: `tests/control_{idle,gamma,ctm,clipboard}.rs` run a fake
  compositor (HyperWM's server core on a thread, `tests/control_support/`);
  `tests/control_rig.rs` is the rig test file (`#[ignore]`). The rig needs
  `hypertk-pointer` and `hypertk-keyboard` built into the same target
  directory (or `HYPERTK_POINTER`, `HYPERTK_KEYBOARD`); the `wl-copy` /
  `wl-paste` test is skipped without them.

## 8. Build-phase notes: `svc-wayland-capture`

What the build of `toplevels.rs`, `capture.rs` (with `capture/backend.rs`
and `capture/buffers.rs`), `screenshot.rs`, `color.rs`, `hypertk-render`'s
`external.rs` (and its additive hunks in `record.rs` and `textures.rs`) and
`hypertk`'s `capture_view.rs` settled beside the text above. The public items
are the stubs'; `hypertk-scene`'s `live.rs` is unchanged.

- **Release fences** (`Renderer::external_release_fence`): `Some` once a
  submitted frame sampled the texture (the sync file may have signalled
  already: the renderer exports one sync file per sampling submission right
  after it and keeps the newest, merged with an older one that has not
  signalled); `None` when no frame sampled the texture yet, or when the
  driver exported the frame's signal as fd -1 (complete; lavapipe does).
  Without `Extensions::semaphore_sync_fd` there is no release fence:
  `Error::Unsupported` once a frame sampled the texture. Acquire fences are
  imported into semaphores only after the frame recorded; where the import
  fails, the frame waits for the sync file on the CPU (at most 5 s). An
  external texture without `foreign` rests in `GENERAL` between frames and
  gets the same layout transitions without a queue family transfer.
- **dmabuf captures** need, besides the module docs' conditions,
  `Extensions::semaphore_sync_fd` (release fences) and a device with a DRM
  node (a software rasteriser cannot be the compositor's device; lavapipe in
  the rig captures over `wl_shm`). `zwp_linux_dmabuf_v1` is bound at exactly
  version 3: its `modifier` events give the modifiers for
  hyperwm-toplevel-export and wlr-screencopy, which name none (none known:
  `DRM_FORMAT_MOD_LINEAR`); ext-image-copy-capture's own modifier lists are
  used as offered. A capture falls back to `wl_shm` for good when a dmabuf
  buffer cannot be made, when hyperwm-toplevel-export or wlr-screencopy fail
  the first frame copied into a dmabuf, or when ext-image-copy-capture
  answers `buffer_constraints` to one.
- **`wl_shm` live captures** use one buffer (copied into the renderer
  texture at `ready`, so it is free at once) and read `XRGB8888`/`ARGB8888`
  directly (`Bgra8Premultiplied`) and the `XBGR8888`, `ABGR8888` and 10-bit
  formats through the screenshot conversion (`Rgba8Premultiplied`).
- **Failures**: ext `unknown` again right after its one retry stops the
  capture with `StopReason::Error`; `buffer_constraints` more than three times
  in a row with `StopReason::Unsupported`. `LiveCapture::backend` is known
  from the first constraints on.
- **Frames the compositor never made**: a compositor that creates no
  hyperwm-toplevel-export frame object when `capture_toplevel` names a
  window it no longer has (one that closed after the client last heard of
  it) sends nothing; any request on that id (`destroy` when the capture
  stops) would be the fatal `invalid object <id>` error. HyperWM is not
  such a compositor: it creates the frame for an unknown handle (or a
  kiosk window's) and answers `failed`
  (`crates/compositor/src/protocols/toplevel_export.rs`), which stops the
  capture with `StopReason::Refused` before the first frame. The probe
  below is a safety net against the fatal case that HyperWM does not
  need; it is kept (one round trip per frame) because the fake in
  `tests/capture_gpu.rs` exercises it. Each `capture_toplevel`
  is followed by a `wl_display.sync` on the frame's queue: a frame
  with no event before its `done` is forgotten on the client side only (its
  id is never reused, as no `delete_id` comes for it) and the capture stops
  with `StopReason::SourceGone`; a frame the session drops before the answer
  is destroyed (or forgotten) when the answer comes, and its events are
  ignored. `tests/capture_gpu.rs` checks it with a fake that makes no frame.
- **Wrappers**: requests that name a caller's object (`wl_output`, the ext
  and wlr toplevel handles) take a proxy wrapper that is marked destroyed
  right after the request, so dropping it sends no destructor (a generated
  wrapper sends its destructor request on drop, which the runtime refuses on
  wrappers with a warning).
- **Screenshots**: without `zxdg_output_manager_v1` a cropped region takes
  the upright buffer size as the output's logical size. The colour picker
  returns the unpremultiplied pixel with alpha 1.
- **`CaptureView`**: the implicit size is fitted into `constraint_size` both
  ways (scaled up or down, aspect kept); a zero dimension does not constrain.
- **Tests**: the fake compositor is `tests/capture_support/`.
  `tests/capture_toplevels.rs` and `tests/capture_color.rs` need no GPU; the
  external-texture case, the `wl_shm` live captures (ext and
  hyperwm-toplevel-export, refusal) and the screenshot cases need a
  renderer and run one after another in `tests/capture_gpu.rs` (`harness =
  false`, lavapipe; `HYPERTK_TEST_REAL_GPU=1` runs them on the machine's
  GPU, where the external image is an exported dmabuf). lavapipe offers no
  exportable image, so there the external path runs on a plain image with
  the same barriers and fences. `tests/capture_rig.rs` is the rig test
  (instance `svc-wayland-capture`); run with the GPU as the App's device it
  captures into dmabufs (`HYPERTK_LOG=hypertk_svc_wayland=debug` logs each
  buffer), with `VK_DRIVER_FILES` pointing at lavapipe over `wl_shm`. The
  nested HyperWM describes its outputs with sRGB primaries, no named
  primaries and the compound power 2.4 transfer function.

## 9. Batch 6: the input method and the virtual keyboard

Binding like sections 1 to 5: the public items of
`src/input_method.rs` and `src/virtual_keyboard.rs` with their doc
comments (the module docs fix the double-buffered state, the order of the
events within a `done`, the keymap's layout and the typing sequence).
Same rules as section 1: everything `!Send`, getters plus `subscribe`,
the `App`'s connection, globals and seat, proxies on the default queue,
flush after every request. The crate's manifest does not change (no new
dependency is needed: `rustix` has `memfd_create` and the seals,
`hypertk-core` the timers).

### 9.1 Ownership

One build agent, slug **`input-method`**: `src/input_method.rs` (private
submodules under `src/input_method/`), `src/virtual_keyboard.rs`
(the keymap in `src/virtual_keyboard/keymap.rs`, other private submodules
there), tests `tests/im_*.rs` with `tests/im_support/`. The lines in
`src/lib.rs` are final. No other file of the crate.

### 9.2 Protocols

| module | file | from | bound here |
|---|---|---|---|
| `input_method_unstable_v2` | `input-method-unstable-v2.xml` | Hyprland 0.57.2 `protocols/` (MIT, `LICENSES/MIT-input-method.txt`), vendored in batch 6 | manager `1` |
| `virtual_keyboard_unstable_v1` | `virtual-keyboard-unstable-v1.xml` | vendored in batch 1 (MIT) | manager `1` |
| `text_input_unstable_v3` | `text-input-unstable-v3.xml` | vendored in batch 1 (HPND-sell-variant) | not bound; its `content_hint`, `content_purpose` and `change_cause` values are what the input method receives |

HyperWM offers input method manager 1 and virtual keyboard manager
1 (`crates/compositor/src/managers/protocol_manager.rs`). Not implemented: the keyboard grab
(`zwp_input_method_keyboard_grab_v2`; the on-screen keyboard does not
need it).

### 9.3 Semantics beyond the doc comments

- **Strings.** Text from the compositor that is not UTF-8 is converted
  lossily (byte offsets are kept as sent, so they may then point into a
  replacement character; the shell clamps them). `commit_string` and
  `set_preedit_string` send the caller's `&str` as is; the protocol bounds
  a message to 4096 bytes: longer text is refused with `Error::Invalid`.
- **`set_enabled(true)` after `Taken`** creates a new object and resets
  the serial; the availability is `Available` until the compositor answers
  `unavailable` again.
- **Log** (`warn` once per cause): requests refused while inactive or
  unavailable. Never the committed text (it may be a password typed on the
  on-screen keyboard): `debug` records lengths only.
- **Virtual keyboard: queue.** Calls append to one queue drained at once;
  only a text that overflows the free keycodes waits (the timer), and calls
  made meanwhile wait behind it. `key_press` holds the keycode until
  `key_release`; the keymap is not reset while a key is held.
- **Virtual keyboard: keymap text.** `xkb_keycodes` with `minimum = 8;
  maximum = 255;`, an alias-free key name per used keycode (`<I36>` style or
  similar), `indicator` for Num Lock; `xkb_types` with `ONE_LEVEL` only;
  `xkb_compat` declaring `virtual_modifiers NumLock,Alt,Super;` with
  interpretations for `Num_Lock`, `Alt_L` and `Super_L` (`Any+AnyOfOrNone`)
  and the modifier map; `xkb_symbols` with one keysym per used keycode and
  `modifier_map` lines for `Shift_L` (Shift), `Control_L` (Control),
  `Alt_L` (Mod1), `Super_L` (Mod4) and `Num_Lock` (Mod2). The text is
  written by this crate (no libxkbcommon call); it must compile with
  HyperWM's libxkbcommon port and with the system's `xkbcomp` without
  errors.
- **Random keycodes.** The free keycodes are drawn with a small PRNG of
  the crate's own (xorshift or similar) seeded from the operating system's
  randomness through std (`std::collections::hash_map::RandomState`'s
  keys, hashed); no new crate, no new rustix feature.

### 9.4 Tests and where their expectations come from

Fake compositor (`tests/im_support/`, HyperWM's server core on a thread as
`tests/control_support/` runs it; the fake serves `wl_seat`,
`wl_compositor`, `zwp_input_method_manager_v2` and
`zwp_virtual_keyboard_manager_v1` with the client crate's interface
descriptors, and records every request with its arguments, received fds
included):

1. `new` without the manager global → `Error::Bind`; with it the fake sees
   `get_input_method(seat)`; availability `Available`.
2. Double buffering (protocol text of `activate`, `surrounding_text`,
   `content_type`, `done`): `activate`, `surrounding_text("héllo", 6, 6)`,
   `text_change_cause(1)`, `content_type(0x2 | 0x200, 6)` change nothing
   until `done`; after it the state is active with those values, serial 1,
   events `[Activated, Done { active, surrounding_text, cursor_moved,
   content_type, text_change_cause }]` in that order.
3. Re-activation while active → `Activated` again before `Done`;
   `deactivate` + `done` → `[Deactivated, Done]`, state reset (no
   surrounding text, `NONE`/`NORMAL`); `activate` resets pending values sent
   before it in the same batch.
4. Requests: `commit_string("zażółć")`, `set_preedit_string("ab", 1, 2)`,
   `delete_surrounding_text(2, 0)`, `commit()` arrive with those arguments
   and `commit(serial)` equal to the number of `done`s sent; while inactive
   they are refused (`Error::Invalid`) and nothing reaches the fake.
5. `unavailable` → availability `Unavailable(Taken)`, an
   `Availability` event, the fake sees `destroy`; `set_enabled(true)` →
   a new `get_input_method`, serial counting from 0 again.
   `set_enabled(false)` while active → `destroy`, `[Availability(Disabled),
   Deactivated, Done]`. Removing the manager global → `Unavailable(Gone)`.
6. Popups: `popup_surface(surface)` → `get_input_popup_surface(id,
   surface)`; `text_input_rectangle(10, 20, 1, 18)` → `Some(IRect {10, 20,
   1, 18})` and the subscriber called; after `set_enabled(false)`
   `is_alive()` is false; dropping sends the popup's `destroy`.
7. Virtual keyboard creation: `create_virtual_keyboard(seat)`, then
   `keymap(1, fd, size)`; the test maps the fd: `size` = text length + 1,
   the last byte NUL; the text compiles with `hypertk::input::Keymap::from_text`
   (HyperWM's libxkbcommon port, an independent reader), and with
   `xkbcomp -w 0 - $CARGO_TARGET_TMPDIR/...xkm` when `xkbcomp` is in `PATH`
   (skipped otherwise). Through `hypertk::input::KeyboardText` on that
   keymap: every `NamedKey` has its keysym on the keycode
   `linux/input-event-codes.h` gives (+8) (the table in `NamedKey::keycode`'s
   doc), keycode 8 has no keysym, `Shift_L`/`Control_L`/`Alt_L`/`Super_L`
   on 50/37/64/133, `Num_Lock` on 77, `modifier_mask("Shift")` 1,
   `("Control")` 4, `("Mod1")` 8, `("Mod4")` 64, and the virtual modifiers
   `Alt` and `Super` resolve to Mod1 and Mod4 (source: NEXT-CHANGES entry
   17 and xkeyboard-config's conventions).
8. Typing `"zażółć gęślą\n"`: the keymap sent before the keys holds each
   distinct code point once on keycodes outside the fixed set; the keys
   arrive as press/release pairs (`state` 1 then 0) whose keysyms in the
   latest keymap decode (`keysym_to_char`) to the text, newline as
   `Return` on 36, space as `space` on 65; `time` never decreases.
9. `type_with_modifiers("c", CONTROL)` → `modifiers(4, 0, 0, 0)`, `key(46,
   1)`, `key(46, 0)`, `modifiers(0, 0, 0, 0)` (46 = `KEY_C`, a US key);
   `key_with_modifiers(Left, SHIFT)` → `modifiers(1, ..)`, key 105;
   `key(IsoLeftTab)` → key 194; `key(F(12))` → key 88; `F(13)` →
   `Error::Invalid`; `Modifiers::from_names(&["Control", "Hyper"])` →
   `Err("Hyper")`.
10. Keymap hygiene: 200 ms after the last key (test waits 300 ms on the
    loop) a keymap with no code point is sent; `reset_keymap` at 250 ms
    sends nothing new, at once after 50 ms neither (left to the timer); a
    text of 214 distinct code points arrives as 213 keys, a fresh keymap at
    least 200 ms later and the last key (loop clock).
11. Availability: removing the virtual keyboard manager global → `false`
    and the subscriber called; calls → `Error::Gone`.

Rig (`tests/im_rig.rs`, `#[ignore]`, instance `input-method`; expected
values from the protocols and from what the client receives): a fixture
text client in the test process (an `App` with a `ToplevelWindow`,
`hypertk` feature `testing`; the test binds `zwp_text_input_manager_v3` on
the App's connection itself, because `hypertk::TextInput` does not speak
text-input-v3 yet, enables it on `enter` with content type `(0x200, 6)`
and surrounding text, and records `commit_string`, `delete_surrounding_text`
and `done`; key events through a key handler on the window); the input
method and the virtual keyboard on a second `Connection` in the rig's
environment. Steps: the window takes the keyboard focus → the input method
is activated with purpose 6 and hint 0x200; `commit_text("zażółć")`
reaches the client; `delete_surrounding_text(2, 0)` + `commit` reaches it;
`type_text("ab")` arrives as keys whose keysyms are `a`, `b`; `key(Return)`
arrives on keycode 36 with keysym `Return`; `key_with_modifiers(Left,
SHIFT)` arrives with Shift in the modifiers; a second input method (a
third connection) is refused (`Unavailable(Taken)`) while the first runs.

### 9.5 Build-phase notes: `input-method`

Implemented as sections 9.1 to 9.4 say; where the build had to choose or
deviate:

- **Removal of a manager global.** `GlobalList` has one removal handler,
  which `hypertk::Screens` takes. `InputMethod` and `VirtualKeyboard`
  therefore watch `global_remove` of the manager they bound (by its
  registry name) on a `wl_registry` of their own, created on the same
  connection and default queue; the compositor announces its globals to
  that registry once more, which they ignore.
- **Message bound.** `commit_string` and `set_preedit_string` refuse
  (`Error::Invalid`) a text whose request would not fit in one message of
  4096 bytes (8-byte header, string length word, the text with its NUL
  padded to 32 bits, two more words for the preedit cursor), that is 4083
  bytes for `commit_string` and 4075 for `set_preedit_string`; a text that
  contains a NUL character is refused as well (the wire string would end
  there).
- **`set_enabled` while `Gone`.** Nothing changes: `true` cannot ask a
  removed manager, `false` keeps `Unavailable(Gone)`. After `Taken`,
  `set_enabled(true)` asks again and emits `Availability(Available)`.
- **Double-buffered flags.** The last of `activate` and `deactivate` in one
  batch wins: `activate` then `deactivate` gives `Deactivated`,
  `deactivate` then `activate` gives `Activated`. While inactive the applied
  state is the default state (only the serial counts on).
- **Initial values at every `done`.** After a `done` the pending
  surrounding text is none again and the pending change cause
  `input_method` (the protocol: the values are applied and set back to
  their initial values on the next `done`), so a `done` without them
  applies those initial values; the activation and the content type stay
  until changed. HyperWM re-sends both at every update, so there nothing
  changes; a compositor that sends them once is followed exactly.
- **Virtual keyboard: modifiers.** The `modifiers` requests around keys are
  sent only when the set is not empty.
- **Virtual keyboard: shortcuts.** A shortcut's character takes its US key
  (letters, digits and symbols; a capital or a shifted symbol its key's
  keycode) when that keycode is free; a code point held on another keycode
  moves there. The rest of a text after a full table is typed while a key is
  held (the named keys are in every keymap); only the keymap hygiene after
  the last key waits for the release, which restarts its timer.
- **Virtual keyboard: dropping.** Keys whose press was sent and whose
  release was not are released before the keyboard's `destroy`. The same
  happens when the manager global is removed: the keys still held by
  `key_press` are released while the connection still works, then the
  keyboard is destroyed and the availability turns `false`.
- **Virtual keyboard: a keymap that could not be sent.** The code point
  table changes before its keymap is written to a memfd. When that write
  fails (for example `EMFILE`), the call reports the error and the table is
  marked stale: the next key that needs the table, and the keymap reset,
  send the table's keymap first, so no key is ever typed against a keymap
  the compositor does not have.
- **Keymap text.** Key names `<I36>` (at most four characters, as `xkbcomp`
  wants), every key `type = "ONE_LEVEL"`, interpretations written
  `Num_Lock+AnyOfOrNone(all)`, `Alt_L+AnyOfOrNone(all)` and
  `Super_L+AnyOfOrNone(all)`, `modifier_map` lines by keysym; code points
  as `U` names (`U017C`), which libxkbcommon and `xkbcomp` read as the
  Latin-1 keysym or `0x01000000 + code point`. `xkbcomp -w 10` reports
  nothing for it.
- **Test 7's reader.** `hypertk::input::KeyboardText` is crate-private, so
  the tests read the keymaps through the public `hypertk::input::Keymap`:
  `from_text` (HyperWM's libxkbcommon port), `key_for`, `modifier_mask`,
  and the keycode-to-keysym table from the compiler's own serialisation
  (`to_text`, `xkb_keymap_get_as_string`), decoding with
  `Keysym::to_char`. `xkbcomp` runs on the named keys' keymap and on a
  keymap with typed code points.
- **Rig.** Beyond section 9.4, `tests/im_rig.rs` checks the surrounding text
  reaching the input method, code points outside Latin-1 arriving as
  Unicode keysyms, Ctrl+C on `KEY_C` with Control held, and the popup:
  `text_input_rectangle` is `(0, -height, width, height)` of the cursor
  rectangle (HyperWM places the popup right below it,
  `managers/input/input_method_popup.rs`) and a
  screenshot (`grim -g`) finds the popup's pixels there.
