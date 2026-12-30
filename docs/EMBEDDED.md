# HyperTK's embedded backend, its fake host and the Vulkan move (fleet 4)

The contract of fleet 4 for the HyperTK repository. Units cite sections as `EMBEDDED §n.m`. The shell's side is
hyper-shell-rust `docs/SHELL-P7.md` (`P7 §n`). Built against the live `hyperwm-embed` (HyperWM `crates/embed`, 1.5 at
the time of writing, §2.1); HyperWM's
`docs/ARCHITECTURE.md` §2–4, `docs/FOUNDATION.md` §4.8, `docs/OVERVIEW.md` §7, §8, §13.4 and `docs/HOME.md` describe
the other side. Nothing in HyperWM's repository is edited by this fleet; what HyperTK needs there is a contract request
(§2.3).

## 1. Scope map

| scope | sections |
|---|---|
| S1 Vulkan move | §3 |
| S2 embedded backend (toolkit side) | §5, §6 |
| S3 fake host and parity | §4 |
| S9 isolation (toolkit side) | §7 |
| S10 small items | §8 |

## 2. The contract

### 2.1 Version and rules

- `hyperwm_embed::CONTRACT_VERSION` is 1.5 (HyperWM's "Picture and tools" fleet added, on top of 1.4,
  `WindowInfo::background` and the event-loop calls `Host::watch_fd`, `update_fd_watch`, `unwatch_fd`, `add_timer`,
  `remove_timer`). Builders compile against the live crate: it changes only additively, in HyperWM's session, and a
  newer minor version is normal. The backend registers with `Registration::new`, which states the crate's version,
  `restart_policy: None` (the compositor's policy) unless `EmbeddedOptions::restart_policy` says otherwise, features
  `scene` and `lock_screen` (`notifications` stays false: the shell's notification server keeps serving clients;
  `window_effects` false: HyperWM's own animations, plan 4.4).
- The crate's rules apply as written in its docs: match enums with a wildcard arm; host-filled structs are read only;
  shell-filled structs are built with `new` and assigned field by field; everything runs on the compositor's thread;
  the host never re-enters the shell; shell code outside `Shell` methods (dispatchers, selection sources, `Drop`) counts
  as a shell call.
- `hyperwm-embed` is a dependency of `hypertk`, `hypertk-svc-embed` and `hypertk-fake-host` (unconditional: it is
  types only and depends on `ash` alone). The shell reaches it as `hypertk::embedded::contract`.

### 2.2 What HyperWM's host implements

HyperWM implements contract 1.5 (its host is `crates/compositor/src/embed/host.rs`): registration, snapshot,
events, dispatchers both ways, `exec`, outputs, display power, reserved areas, gamma and CTM (NotSupported when the
output cannot), windows, workspaces, layers, keyboard focus, cursor shape, grabs, text input, selections, idle, lock,
tablet mode, rotation lock, output style and shell overlay, the window-texture and effect calls, and the 1.5
event-loop calls (`watch_fd`, `update_fd_watch`, `unwatch_fd`, `add_timer`, `remove_timer`). The host draws the
shell: `vulkan_device` returns its renderer's device and queue once the renderer runs, `schedule_frame` asks for a
frame for which `Shell::render` is called before the next render pass, `commit_scene` takes the element lists, and the
images come back through `Presented` and `ImageReleased` (`crates/compositor/src/embed/render.rs`).

The backend still works in both worlds: drawing is also proven on the fake host (§4), and a host that answers
`vulkan_device` with `None` or `NotSupported` for the frame and loop calls (the degraded fake host, older HyperWM
builds) is handled as §5.8 describes.

### 2.3 Contract requests (to HyperWM's session; additive, with default bodies)

1. Not a contract change: the compositor implements the 1.5 event-loop calls (`watch_fd`, `update_fd_watch`,
   `unwatch_fd`, `add_timer`, `remove_timer`) in `crates/compositor/src/embed/host.rs`; until then the embedding binary
   bridges with a `LoopDriver` (§5.3). Also not a change: HyperWM fills `WindowInfo::background` when its background
   apps land (`hypertk_svc_embed::Window::background()` reads it, §6.2).
2. `Event::ShellFocusLost(ElementId)` when the compositor hands the keyboard to a client while a shell element holds
   it (plan 4.17); meanwhile the backend re-reads focus on `WindowFocused` (§5.6).
3. `Host::activation_token(app_id: Option<&str>) -> Result<String, HostError>` for launches (report gap 2); meanwhile
   launches run without a token.

HyperWM's session also learns (no request, for its own switch): `hypertk_anim::Tween`, the svc-desktop directory
watcher and `hypertk_color`'s scheme function exist (§8).

## 3. The Vulkan move (S1; unit `vulkan`)

### 3.1 Mapping

HyperTK's crates move from `hypertk_vk` to `hyperwm_vulkan` (`../hyperwm/crates/vulkan`, BSD-3-Clause). The mapping
is plan 4.18's: `drm::sync_file::merge` → `sync::merge_sync_files`; `drm::sync_file::wait` → `sync::wait_sync_file`;
`drm::dmabuf_sync::{export,import}_sync_file(fd, write)` → `implicit_sync::{export,import}_sync_file(fd,
DmabufAccess)` (plus `is_unsupported`, `supported`, and the all-planes methods on `Dmabuf`/`DmabufImport`);
`BinarySemaphore::try_export_sync_file` unchanged; `DrmDevice::supports_syncobj_timeline` → `SyncobjSupport::query` or
`DrmSyncobjTimeline::supported` (open the render node yourself); `Syncobj` → `DrmSyncobjTimeline`;
`Context::format_modifiers`, `Context::supports_dmabuf_image` unchanged; `Image`/`ImageDesc`, the dmabuf types, the
error enum and the 34-entry format table as hyperwm-vulkan has them. `DrmNode::from_dev_t_bytes(&[u8])` (8 host-order
bytes) and `DrmNode::from_path(&Path)` serve `present/src/feedback.rs` and `present/tests/dmabuf.rs`.
`hyperwm_vulkan::static_tls::reserve` is the one TLS workaround (hypertk-video calls it).

What hyperwm-vulkan does not have, HyperTK keeps on its side:

- DRM format and modifier constants, `wl_shm` codes, opening the render node of a primary node and arming an
  existing eventfd on a syncobj point: `hypertk_present::drm` (`fourcc`, `DRM_FORMAT_MOD_LINEAR`,
  `DRM_FORMAT_MOD_INVALID`, `shm_format`, `RenderNode`, `signal_eventfd`); hypertk-video uses it, hypertk-svc-wayland
  (no dependency on present) names its few constants itself.
- Mip levels: hyperwm-vulkan's images have one level, so hypertk-render creates mipmapped textures itself
  (`textures::TextureImage`, memory from `Context::allocate`); single-level textures, imports and offscreen images are
  hyperwm-vulkan `Image`s.
- `Error::Missing` holds static text: hypertk-video reports a missing device feature with its device name as
  `Error::Unsupported("missing vulkan feature: ...")`.
- Dmabuf images are created with `Image::new_exportable` (fourcc, modifiers, usage); `format_modifiers` and
  `supports_dmabuf_image` take the fourcc and the usage. Without `VK_EXT_image_drm_format_modifier` they report only
  `DRM_FORMAT_MOD_LINEAR` (from the linear tiling features), so only LINEAR dmabuf images are offered, as with
  hypertk-vk; present, hypertk-video and hypertk-svc-wayland keep their LINEAR fallbacks.

### 3.2 Memory

hyperwm-vulkan carries the VRAM-fix policy (`ResourceKind::RenderTarget`, 8 MiB render-target blocks, dedicated above
4 MiB, device memory returned at once) and keeps one empty block of mapped memory per type and kind in reserve.
`hypertk_render::Renderer::trim` calls `Context::trim_memory()`; `offscreen_pool` calls it before its baseline and its
final measurement. `Context::memory_stats()` serves both leak tests. `transient_render_targets` (today
`crates/vk/tests/lavapipe.rs`) moves to `crates/render/tests/transient_render_targets.rs` unchanged in meaning.

### 3.3 The facade in `hypertk`

`crates/hypertk/src/gpu.rs` is the only file of the `hypertk` crate that names the Vulkan core: `gpu::vulkan` (the
crate, re-exported as `hypertk::vk`), `gpu::{Context, ContextOptions, Error, vk}` and `gpu::context_for_host`. The rest
of `hypertk` uses these names only. It re-exports hyperwm-vulkan (before the move it re-exported hypertk-vk and
`context_for_host` always failed).

### 3.4 The shared device

`gpu::context_for_host(&VulkanDevice) -> Result<Context, hypertk::Error>`: `Context::find(device.device)` first (one
copy of hyperwm-vulkan in the process: a clone sharing queue lock, allocator and pipeline cache); otherwise
`unsafe Context::adopt(&ExternalDevice)` built from the `VulkanDevice` fields (no ownership; never destroys the
device; its `wait_idle` waits for the queue only). An adopted or found context is never used to create a second
device. `hypertk_render::Renderer::new` takes that context unchanged.

As built (integration): `context_for_host` returns `Context::find`'s clone, and otherwise adopts the device:
`gpu::adoptable` builds the `ExternalDevice` and refuses a null handle or a device without timeline semaphores (each
with its own `Unsupported` message), then `unsafe { Context::adopt(&external) }` (SAFETY: hyperwm-embed's contract
keeps the handles valid while the shell runs and the shared queue on the compositor's thread), mapped into
`hypertk::Error`. The `hypertk` crate is `#![deny(unsafe_code)]` (it was `forbid`, which an `allow` cannot override)
and that call is its one `#[allow(unsafe_code)]`. A safe wrapper in another crate would not be sound: `VulkanDevice`
has public fields and a safe constructor. The shell, HyperWM and the fake host link one copy of hyperwm-vulkan, so
`find` succeeds for every host there is; adoption serves a device created elsewhere. The unit tests in `gpu.rs` cover
each refusal and, in a lavapipe child process, the found path (a clone of the host's context sharing its allocator),
the adopted path (the host's own device adopted without `find`: not the owner, a buffer on it, `wait_idle` on the
shared queue) and that the device is no longer found once the host's context is gone.

### 3.5 Test helpers

`HYPERTK_TEST_REAL_GPU=1` selects the real GPU; otherwise tests select lavapipe before any instance exists and skip
(with the helper's message) when lavapipe is missing, as today. Implemented over `hyperwm_vulkan::testing`
(`set_driver_policy`, `lavapipe_or_skip`, `skip`); `HYPERWM_TEST_REAL_GPU` is honoured as well. The helpers live in
`hypertk_render::testing` (public module, no feature), which the tests of render, present, video, svc-wayland and
hypertk use; `hypertk-fake-host` does not depend on hypertk-render and implements the same semantics directly over
`hyperwm_vulkan::testing` (`FakeHost` selects the driver itself); neither does hypertk-present. Its `shm` test runs
on lavapipe by design (it checks the fallback to `wl_shm` on a device without dmabuf export) through
`tests/common`'s `use_lavapipe`, which honours `HYPERTK_TEST_VK_ICD` and `HYPERWM_TEST_VK_ICD`; its `dmabuf` test
runs only on the real GPU (`HYPERTK_TEST_REAL_GPU=1` or `HYPERWM_TEST_REAL_GPU=1`), as it did with hypertk-vk.

`hypertk_render::testing`: `select_driver()` (unsafe; first in `main`; returns `Driver::{RealGpu, Lavapipe,
Missing}`), `device_or_skip()`, `context(name)` (a context on the selected driver or `None` after the skip line),
`context_options(name)`, `real_gpu_requested()` (`HYPERTK_TEST_REAL_GPU=1`, `HYPERWM_TEST_REAL_GPU=1` or the older
`HYPERTK_TEST_DEVICE=native`), `lavapipe_icd()` (`HYPERTK_TEST_VK_ICD`, then hyperwm-vulkan's lookup),
`lavapipe_child_environment()` (for tests that run lavapipe in a child process), and `run_cases`/`skip` re-exported
from `hyperwm_vulkan::testing`.

Selecting lavapipe sets an environment variable (an unsafe `set_var`), so it must happen while the process has one
thread. Each GPU test file uses one of two patterns, and the unit owning it keeps to it:

| test file | pattern |
|---|---|
| `crates/render/tests/{render, offscreen_pool, transient_render_targets}.rs` | `harness = false` (entries in `crates/render/Cargo.toml`), cases in `main` |
| `crates/fake-host/tests/host.rs` | `harness = false` (entry in `crates/fake-host/Cargo.toml`), cases in `main` |
| `crates/hypertk/tests/embedded_parity.rs` | `harness = false` (entry in `crates/hypertk/Cargo.toml`), cases in `main` |
| `crates/hypertk/tests/{embedded_backend, embedded_isolation}.rs` | default harness; cases without a device use a degraded `FakeHost`; any case that needs a device re-executes the test binary in a child process with the driver chosen in its environment, as `crates/hypertk/src/frame/tests.rs` `render_on_lavapipe` does |
| `crates/hypertk/src/frame/tests.rs` | child process (`render_on_lavapipe`), as today |

A `harness = false` `main` runs its cases in order, prints one line per case and ends with `test result: ok. N
passed; 0 failed` (or exits non-zero on the first failure); the units report N. A test binary that runs 0 cases (only
the skip line) counts as a failure in a unit's done criteria unless the unit shows that lavapipe is missing.

### 3.6 Done

No `hypertk_vk` left in any source or test of either repository; `crates/vk` deleted and `hypertk-vk` removed from
every manifest by the integrator (the unit reports the exact manifest lines); `offscreen_pool` and
`transient_render_targets` pass on lavapipe; the present, video, svc-wayland and render test suites pass as before.

## 4. The fake host (S3; units `fakehost`, `embed-draw`)

### 4.1 Crate

`hypertk-fake-host` (`crates/fake-host`, publish = false). `FakeHost::new(FakeHostOptions)`: outputs (`OutputSpec`:
name, size in pixels, scale; ids from 1), `hidden_outputs` (ids after the listed ones), `degraded`, `background` (the
premultiplied RGBA8 under the shell's elements, transparent black by default), `restart_policy` (the compositor's;
five per minute when `None`) and `without_shell_theme` (answer `set_shell_theme` `NotSupported`, like a compositor older
than contract 1.10; the call is still recorded and nothing is kept). It implements every `Host` method the way HyperWM's compositor does
(`crates/compositor/src/embed/host.rs` in HyperWM is the reference for semantics and errors), keeping its state in
plain models the test edits: `model()`/`edit_model(|m| ..)` change them silently (`Model`: outputs, hidden outputs,
workspaces, windows, layers, focus, keyboard, text input, client selections and inhibitors, tablet mode, submap,
cursor), and `add_window`, `change_window`, `remove_window`, `focus_window`, `add_output`, `remove_output`,
`set_keyboard`, `set_text_input`, `set_client_selection`, `set_lock_state`, `set_tablet_mode`, `end_grab` and
`push_event` report a change with its event. `window_info(id, app_id, title, workspace)` builds a mapped
`WindowInfo`. Built-in dispatchers (`BUILTIN_DISPATCHERS`, `add_builtin_dispatcher`) succeed and are recorded
(`dispatched()`); `exec` records the command (`executed()`) and starts nothing; `window_texture` is always `None`.
`FakeHost` is a cheap `Rc` handle; the shell gets a weak handle of its own, so a shell holding its host keeps no
cycle (once the fake host is gone, that handle answers like the trait's defaults). `focus_window` and `remove_window`
keep `Model::focus_history` and every window's `WindowInfo::focus_history_index` (0: most recent) in step and send only
`WindowFocused`/`WindowClosed`, as HyperWM does (the index shows in the next `WindowInfo` read, with no
`WindowChanged`); `remove_output` clears like a commit (keyboard focus on a removed element, `GrabEnded` for its
grabs), drops the shell's gamma, CTM, style and overlay there, moves its workspaces to the first remaining output
(`WorkspaceChanged`, hidden) and moves the output focus there (`OutputFocused`). `set_selection` with a source whose
`mime_types` panics answers `Failed` and registers nothing; `watch_fd` answers `InvalidArgument` for a negative or
closed descriptor, and the record names the descriptor's kind (`<socket>`, `<pipe>`, ...) rather than its number, so
records compare equal across runs. Not modelled (differences from HyperWM): the gamma-control `Owned`/`InUse` errors
(only `NoSuchOutput`, `NotSupported` for a zero gamma size and `InvalidArgument` for a size mismatch);
`read_selection` from the shell's own source answers `Failed` when that source panics (HyperWM answers `Ok`); a
session started locked has no option of its own (call `set_lock_state` before `start_shell`, and the snapshot
carries it); `exec` starts nothing. `set_shell_theme` (contract 1.10) answers `Failed` without a registered shell,
keeps the theme for the overview like HyperWM, and records a repeated theme as a call (`calls_of("set_shell_theme")`)
but not as a change: `shell_theme()` is the theme kept (`None` before the first call, after the shell object is gone,
or with `without_shell_theme`), and `shell_themes()` every theme that differed from the one before it, in order, across
shell objects.

### 4.2 Device and frames

Not degraded: a `hyperwm_vulkan::Context` created on first use (lavapipe unless `HYPERTK_TEST_REAL_GPU=1` or
`HYPERWM_TEST_REAL_GPU=1`, §3.5); `vulkan_device()` returns its handles (`Context::external_device`, timeline
semaphores on); `schedule_frame` queues a frame (`frame_pending(output)`, `run_pending_frames()`); `frame(output)`
calls `Shell::render` (when the registration has `features.scene`) with a `FrameContext` (sequence from 1 per output,
predicted presentation = fake clock + refresh, refresh 16.666 ms from the 60 Hz mode), applies the returned images and
commit, waits for `ImageSync` (queue order, or the timeline semaphore as a wait of the read-back submission),
composites the elements by `SceneLayer`, `z`, commit order, `opacity`, `clip`, `source`, `visible`, `lock_screen`
(only those while locked) and `role` (an `OverviewBackground` element is never drawn) into RGBA8 (`pixels(output)`, a
`Picture`), and sends `Presented` and then `ImageReleased`. It returns `FrameInfo { sequence, rendered, needs_frame,
drawn }` or `FrameError` (`Degraded`, `NoSuchOutput`, `InShellCall`, `Device`). Release rule (the host is
synchronous: every read has completed when `frame` returns): at the end of a frame an image id is released when a
`ShellImage` with that id replaced an earlier one during the frame (the earlier content), or when no element of any
output refers to it any more (the host forgets it). Images of a shell object that goes are dropped without events.

The 1.5 event-loop calls (`watch_fd`, `update_fd_watch`, `unwatch_fd`, `add_timer`, `remove_timer`) work in full mode
(they need no device) with the semantics of `hyperwm-embed`'s `event_loop.rs`: watches are level-triggered, hang-ups
and errors always reported, `FdInterest::NONE` keeps a watch silent, timers fire once at a `CLOCK_MONOTONIC` deadline
(`hypertk_fake_host::monotonic_now()`), unknown ids answer `InvalidArgument`. `run_loop(timeout)` is one iteration:
it waits up to `timeout` (poll(2) over the watched descriptors plus the timer and deadline lists), then runs every
ready callback (due timers by deadline, deadline wakes, watches, readable wakes), each as an isolated shell call
(§4.4), and returns how many ran. Degraded: answers like HyperWM before it drew the shell (no device, those five calls and
`schedule_frame`, `watch_window_texture`, `set_window_transform`, `finish_effect` `NotSupported`, no render calls,
`frame` answers `Degraded`). There is no `FakeHost::loop_driver()`: since `hypertk-fake-host` must not depend on
`hypertk` (cycle: hypertk's tests depend on the fake host), it offers `when_readable(fd, wake) -> Box<dyn Any>` (it
waits on a duplicate of the descriptor) and `at(deadline: Instant, wake) -> Box<dyn Any>` as inherent methods (both
modes; dropping the box cancels; `armed()` counts watches, timers and wakes) and the hypertk tests wrap them in a
two-line `LoopDriver` impl.

Compositing uses no shaders (`crates/fake-host/Cargo.toml` has no hypertk-shaders dependency): the fake host copies
each element's image to a host-visible buffer (`vkCmdCopyImageToBuffer`, after waiting for `ImageSync`; the image
needs `TRANSFER_SRC` usage, and it goes from its `layout` to `TRANSFER_SRC_OPTIMAL` and back in the same submission)
and blends premultiplied RGBA8 on the CPU, exactly (`hypertk_fake_host::blend`: `mul8(a, b) = (a·b + 127) / 255`,
opacity `round(opacity·255)`, "over" as `min(255, s + mul8(d, 255 − s.a))`, logical to pixels as `floor(v·scale +
0.5)`), honouring `source`, `clip`, `opacity` and the destination `rect` (nearest-neighbour scaling, sampling the
source pixel under each destination pixel's centre). Formats: 8-bit RGBA/BGRA UNORM and SRGB keep their encoded bytes;
`R16G16B16A16_SFLOAT` (and external images in it) are clamped to 0..1 and rounded to 8 bits without colour management;
non-premultiplied images are premultiplied (`mul8(c, a)` per colour channel, after the conversion to 8 bits); other
formats are not drawn (logged). An `ElementRole::Wallpaper` element is drawn like any other. The composition ignores
`blur_behind`, the output's `transform` (the picture is in the output's untransformed pixel space), the colour
description of `ShellImage::color` and the output's gamma and CTM, and an output whose power is off
(`set_output_power(false)`) still gets frames. Pixel exactness matters more than speed. `create_test_image(format, width, height, bytes) -> TestImage` makes a filled image on the host's device for
tests (`TestImage::shell_image(id)`), and `vulkan_context()` returns the device.

Driver selection (`hypertk_fake_host::testing`): `unsafe select_driver(cache_dir)` first in a `harness = false`
`main` (lavapipe, or the real GPU with its caches below `cache_dir`), `device_or_skip()` in each case that needs a
device; a child process started with lavapipe chosen in its environment needs no call (the host recognises it and
changes no variable); without either, device creation fails with a message instead of loading a hardware driver.

### 4.3 Recording and driving

Every host call (through the shell's handle or the `FakeHost` itself) is recorded as `HostCall { method, args }`
(`calls()`, `calls_of(method)`, `clear_calls()`; callbacks, dispatchers and selection sources print as `<callback>`,
`<dispatcher>`, `<source>`). The test drives `push_event(Event)` (delivered in order after the current shell call, as
the host queues them), `offer_input(InputEvent) -> InputDisposition` (user activity; `offered()`),
`run_dispatcher(name, argument)` (as a key binding), `frame(output)`, `advance_clock(Duration)` (frames and idle
timeouts, which report `IdleTimeout` on the fake clock), and reads `scene(output)`, `pixels(output)`,
`keyboard_focus()`, `cursor_shape()`, `grabs()`, `dispatchers()`, `images()`, `gamma`, `ctm`, `output_style`,
`shell_overlay`, `shell_theme()`, `shell_themes()`, `idle_timeouts()`, `watched_textures()`, `window_transforms()`.

### 4.4 Isolation

`start_shell(factory)` registers with a snapshot built from the models; every shell call (Shell methods, dispatcher
handlers, selection sources, loop callbacks) runs under `catch_unwind`, never while another one runs, with events
pushed meanwhile queued until it returns, as `crates/compositor/src/embed/isolation.rs` does. A call the host would
start while one runs (a `Shell` method, a loop callback, `run_dispatcher`, `frame`) is refused and counted
(`refused_calls()`); shell code that a host method the shell called runs on its behalf (its own dispatcher through
`Host::dispatch`, a selection source) runs inside that call, as in HyperWM, and a panic there restarts the shell when
the call returns, whatever started the outer call (a `Shell` method, `run_dispatcher`, a loop callback or wake, a
selection source); a `stop_shell()` asked for inside a call is carried out the same way. When the shell object goes
during its own `render` call, `frame` drops that call's outcome (its images went with the object) and draws only what
the new shell registered. A panic drops the shell's elements, images (after the GPU is idle), dispatchers, timeouts,
inhibitors, watches, timers, wakes, grabs, focus, cursor shape, gamma and CTM, selections (cancelled), reserved
areas, output style, overlay flags, watched textures and window transforms, drops the object (GPU idle first), and
registers a new one from the factory with `Snapshot::restarts` incremented and the lock state kept (a shell lock
becomes `owner_gone` until the new shell calls `lock`), within the registration's restart policy (default five per
minute). `restarts()`, `shell_active()` and `registration()` report it; `stop_shell()` unregisters as at shutdown.

### 4.5 Kiosk outputs

An output in `hidden_outputs` is never listed by `outputs`/`output`, never in the snapshot, never in `OutputAdded`,
and gets no frames (`frame` and `schedule_frame` answer `NoSuchOutput`, as `commit_scene` does); a test asserts that
the shell places nothing there (no commit names it).

### 4.6 Parity (unit `embed-draw`)

`crates/hypertk/tests/embedded_parity.rs`: the same scenes (a layer window with rectangles, text, an image, a blur, a
popup; scale 1 and 1.5) rendered by the client backend (headless, as the existing frame tests render) and by the
embedded backend into `ShellImage`s composited by the fake host, compared pixel for pixel (exact on lavapipe; the
comparison helper reports the first differing pixel). Plus the kiosk case of §4.5 and a degraded-host case (no images,
no panic, one log line).

As built (13 cases in `main`, `harness = false`, driver chosen by
`hypertk_fake_host::testing::select_driver`):

- The client side is the client backend's draw of the same windows: `hypertk::testing::HeadlessWindow` has no renderer
  (images would not show) and only scale 1, and an integration test cannot reach the crate's own frame host, so each
  window's scene (`Window::scene`, synced by the embedded frame pass, the item-tree code both backends share) is
  rendered with `Renderer::render_to_pixels` at the window's scale into the client backend's buffer size (the logical
  size rounded to whole pixels, then `present::Scale::apply` with the scale in 120ths, as `Surface::buffer_size`
  computes it) with the window's colour as the clear colour — what `Window::draw` records into a presented buffer — and placed with
  `hypertk_fake_host::blend` where the host shows the element (popups over their parent, by layer, `z` and order).
  Every element's embedded image must have exactly that buffer size; `draw.rs` also checks `pixel_size` against
  `Scale::apply` for every fractional-scale step from 1 to 3 and every side up to 4000 logical pixels. This is weaker
  than a real headless client window (`Window::draw` itself, its scale handling and buffer allocation are not run);
  the client side switches to one once `hypertk::testing::HeadlessWindow` gains a renderer and a scale.
  The embedded side is `FakeHost::pixels`. Both must be identical at scale 1 and 1.5 for `rectangles`, `text`, `image`
  (the 2×3 fixture, nearest and linear), `blur` and `popup` (a bar and its popup with text); each picture must also
  hold a minimum of distinct pixel values, so an empty scene (no fonts, an image not loaded) fails. `rectangles` then
  makes two partial redraws, each compared again and naming its damage: the first recolours one rectangle and goes
  into a new pool image (the first image is still shown), the second recolours a rectangle apart from it and goes into
  the first image again, released meanwhile, which must repaint the first change it missed (the fake host composes
  whole images, so a missed repaint shows).
- `hdr_external_image_passes_through`: an R16G16B16A16_SFLOAT image made with `FakeHost::create_test_image`, colour
  `ColorDescription::bt2020_pq()`, `ImageSync::Timeline` on a timeline semaphore signalled from the CPU, is set with
  `set_external_image`; the `ShellImage` the host receives (recorded by a wrapper shell around the backend's) equals
  it except for the id the backend assigns, the host composes it (clamped to 8 bits), and going back to the scene
  releases it and calls `on_released` exactly once.
- `memory_is_stable_and_images_are_reused_after_release`: a blurred rectangle that moves every frame; after 40 warm-up
  frames, `Renderer::trim` and `Context::trim_memory`, `memory_stats()` is the same after 100 more frames; no image is
  handed over again before the `ImageReleased` of its previous id, the pool holds at most three images (two in steady
  state), and after `stop_shell` the device's memory is back where it was before the shell started.
- `hidden_window_frees_its_images`: a large panel shown and hidden three times next to a small one; after hiding, the
  output's next frame releases the large panel's image (the only image still held is the small panel's, and its
  element is unchanged), and the device memory (after `Renderer::trim` and `Context::trim_memory`) drops by at least
  one image (252 000 bytes at scale 1.5) and returns to what it was before the panel was first shown, within 4 KiB
  for the renderer's per-frame buffers. The suballocation count may grow by a few of those small buffers.
- `external_image_survives_redraw`: a layer window that shows an external image and is redrawn for another reason
  (its colour changes twice) hands nothing over again and `on_released` does not run while the image is shown
  (`WindowRecord::external_sent`, integration; it was an ignored case until then).
- Not covered: `hdr_external_image_passes_through` signals the timeline semaphore before the host's frame, so it
  checks that `ImageSync::Timeline` arrives unchanged, not that the host waits on it (the fake host submits its
  read-back with the semaphore as a wait, so a later signal would block the test's only thread).
- `pool_exhaustion_repaints_later`: the wrapper shell withholds every `ImageReleased` while one window's rectangles
  are recoloured four times, with a bounded number of frames each: the window uses exactly three images, hands over
  two (the other changes find no free image), logs no error, and once the releases arrive it repaints into a released
  image, nothing was handed over before its release, and the picture equals the client draw.
- `external_image_needs_the_embedded_backend`: `set_external_image` on a layer window whose embedded app has stopped
  fails with `ErrorKind::Unsupported` (the degraded case below covers the missing device).
- `kiosk_output_gets_nothing`: no host call names the hidden output, its scene stays empty and `frame` answers
  `NoSuchOutput`.
- `degraded_host_draws_nothing`: the backend's loop on a `LoopDriver` over the degraded fake host; one info line "the
  host cannot take images yet", fewer than 30 wakes in 300 ms, the element committed without an image, no image
  handed over, `frame` answers `Degraded`, `set_external_image` fails with `Unsupported`, no restart.

## 5. The embedded backend (S2; units `embed-core`, `embed-draw`)

### 5.1 Registration

`hypertk::embedded::shell_factory(EmbeddedOptions, StartFn) -> ShellFactory` creates one `EmbeddedShell` per shell
object. `registration()` returns name, the crate's contract version (`Registration::new`), features, `restart_policy`. `registered(host, snapshot)` creates
the app in embedded mode (`App::new_embedded`, crate-private constructor added to `app.rs`; no Wayland connection;
`App::current()` works; the Wayland-only accessors `connection()`, `globals()`, `seat()` are not reachable from the
embedded path: the shell must not call them when embedded), the services (`Compositor::new(host, snapshot)`), then
`StartFn(&app, &context)`. A re-registration is a new object and starts from its own snapshot: the same code path,
nothing carried over. As built: the embedded app's connection, globals, seat and clipboard are inert rather than
missing (a connection without a server that offers no globals, a seat without devices, a process-local clipboard), so a
stray Wayland-only call degrades instead of panicking; what only the client has (presentation, its own device and
renderer, the shell globals) panics if reached, and `App::is_embedded`, `App::try_vulkan` and `App::try_renderer`
(additive) let the shell ask first.

### 5.2 Context

`hypertk::embedded::current() -> Option<EmbeddedContext>` while an embedded app runs on the thread;
`EmbeddedContext::compositor()` (the services), `restarts()`, `set_gesture_handler(Option<GestureHandler>)`
(§5.6; `GestureHandler = Box<dyn FnMut(&GestureEvent) -> InputDisposition>`) and `elements()` (§5.4, the shell's
elements as committed).

### 5.3 The event loop

HyperTK's `EventLoop` runs inside the compositor's loop. `hypertk-core` gains, additively, `EventLoop::poll_fd()` (the
epoll fd, readable when anything is ready) and `EventLoop::next_deadline() -> Option<Instant>` (the earliest timer or
idle callback). At registration the backend first uses the host's 1.5 calls:
`Host::watch_fd(poll_fd, READABLE, callback)` once, and `Host::add_timer(next_deadline)` re-armed (`remove_timer` plus
`add_timer`) whenever the next deadline changes; their callbacks are already isolated shell calls of the host. When
`watch_fd` answers `NotSupported` (the degraded fake host; HyperWM implements them, §2.2) it falls back to its
`LoopDriver` (`when_readable(fd, wake) -> LoopGuard`, `at(deadline, wake) -> LoopGuard`). In every wake and at the end
of every shell call it runs `EventLoop::dispatch(Some(Duration::ZERO))` and re-arms. Without either (no driver given)
the loop runs only on shell calls (tests). No busy loop: a wake with nothing ready re-arms on the fd and the next
deadline only. The embedded loop is created with `EventLoop::new_without_signals` (additive): it blocks no signal and
has no signalfd, so SIGTERM, SIGINT and SIGCHLD stay the compositor's.

The `LoopDriver` rules (documented on the trait in `embedded/mod.rs`): every wake runs as an isolated shell call of
the host (HyperWM: `hyperwm_compositor::embed::isolation::call_shell(|_| wake())`, which sets the in-call flag,
queues events until the wake returns, restarts the shell on a panic and keeps HyperWM's crash reporter quiet); a wake
is never dropped, and one that would run while a shell call runs is deferred to the next loop iteration (a zero
`EventLoopTimer`), because `call_shell` refuses nested calls; a wake may run synchronously inside `when_readable` or
`at`, so the backend holds no `RefCell` borrow while it re-arms, gives every arming a generation (a guard returned for
a wait that already fired, and was armed again inside that wake, is dropped instead of replacing the live one) and
reads the next deadline only after the descriptor's wait is armed; the driver does not take ownership of the descriptor
(the HyperWM driver duplicates it with `rustix::io::dup` before `do_on_readable`, which owns and closes what it gets);
dropping the returned guard cancels the wait (`remove_readable_waiter`, the timer's removal), and the backend drops all
its guards, watches (`unwatch_fd`) and timers (`remove_timer`) in `EmbeddedShell::drop`, so nothing armed by one shell
object outlives it.

### 5.4 Windows as scene elements

Each `LayerWindow`, `LockWindow` and `PopupWindow` of the embedded app becomes one `Element` on its output (ids
allocated per app, stable for a window's life). Layer mapping: layer-shell `Background` and `Bottom` → `Desktop`;
`Top` → `Panel`; `Overlay` → `Overlay`; a window the shell raises over everything (`LayerWindowOptions` raised flag,
added additively) → `Raised`; lock windows → `Overlay` with `lock_screen = true`; popups → their parent's layer, `z`
above it. `z` within a layer follows creation order unless the window sets it (additive option, used by the shell for
keyboard −1, screensaver −2, idle fade −3, P7 §7). The additive `LayerWindowOptions` fields are stubbed and frozen:
`raised: bool`, `z: Option<i32>`, `role: hyperwm_embed::scene::ElementRole` (defaults `false`, `None`, `Plain`; the
client backend ignores them; embed-core makes them props of the layer window). Anchors, margins and size resolve to an output-local `rect`;
exclusive zones sum per edge into `Host::set_reserved_area`; the input region maps to `InputRegion`; the wallpaper
window's role is `Wallpaper` (additive `LayerWindowOptions` field). Each window renders its scene with
`hypertk_render` into a pool of images on the shared device (format B8G8R8A8_UNORM or R16G16B16A16_SFLOAT for HDR
content, premultiplied, `SHADER_READ_ONLY_OPTIMAL`, `ImageSync::QueueOrder`), returns it as a `ShellImage` with
damage and colour description, and reuses an image only after `ImageReleased` (unit `embed-draw` owns this file
set, §9).

Observation: `EmbeddedContext::elements() -> Vec<ElementSnapshot>` reports the shell's elements from the
backend's own bookkeeping (no host call; `hyperctl layers` lists layer-shell clients and never sees them). Each
`ElementSnapshot { output: String, layer: SceneLayer, name: String, rect: Rect, visible: bool, z: u32,
lock_screen: bool, keyboard: KeyboardInteractivity }` is one live window: `output` is the connector name, `name` the
window's title (a layer window's namespace), `rect` output-local logical, `z` its rank within its layer on its output
back to front (by the element's `z`, then creation order, as the compositor stacks them), `keyboard` the layer
window's interactivity (lock windows `Exclusive`, popups `None`). Windows in the last committed scene of their output
carry the committed values; a window that is hidden (`Window::visible` false) or not committed yet is listed at its
last placement with `visible: false`. The list is ordered by output id, layer and `z`, and empty once the shell object
is gone. Shells build debug and test views on it (hyper-shell's `debug layers`).

Toplevel windows: the contract has no in-process toplevel, so in embedded mode creating a `hypertk::Window` (an xdg
toplevel) returns `crate::Error::Io` with `io::ErrorKind::Unsupported` and never panics (unit embed-core, `window.rs`).

External content (frozen names, stubbed in `embedded/draw.rs` and re-exported from `hypertk::embedded`):
`ExternalImage { image: ShellImage, on_released: Option<Box<dyn FnOnce()>> }` and
`set_external_image(&LayerWindow, Option<ExternalImage>) -> Result<(), hypertk::Error>`. A layer window with an
external image hands that image to the compositor as its element's `ShellImage` (the backend assigns the `ImageId`;
`color`, `format`, `layout` and `sync`, typically `ImageSync::Timeline`, are passed through unchanged) instead of
drawing its scene, and calls `on_released` on the matching `ImageReleased`. Without the embedded backend or without a
device it fails with `Unsupported` and the caller keeps drawing through the scene (unit embed-draw implements it).
The images come from hypertk-video's shared-image output (frozen names, stubbed in
`crates/video/src/player/shared.rs`; unit video-shared implements it): `Player::add_shared_output(hdr_target: bool)
-> Result<SharedOutput, Error>`, `SharedOutput::take_frame() -> Option<SharedFrame>`, `SharedOutput::release(slot)`,
`SharedOutput::set_display_peak(Option<f64>)`, `SharedFrame { image, format, width, height, color: SharedColor (Srgb
| Pq2020 | Gamma22), peak: f64, hdr: HdrMetadata, semaphore, value, slot }`: frames converted on the player's context
(the compositor's device when embedded) into a ring of sampled images, `R16G16B16A16_SFLOAT` PQ/BT.2020 when
`hdr_target` and the content is HDR (`OutputPath::Passthrough`), `B8G8R8A8_UNORM` otherwise (HDR content tone mapped to
gamma 2.2, `Gamma22`; SDR content in sRGB, `Srgb`), signalled on a timeline semaphore, no CPU copies. `peak` is the
frame's brightest luminance after the player's own compression (SDR white, 203 cd/m², for the SDR colours) and `hdr`
the stream's static metadata, from which the shell builds each frame's colour description. The shell's wallpaper
(P7 §7.4) wires the two together.

As built (unit embed-draw; `embedded/draw.rs`, `images.rs`, `frames.rs`):

- The device is `gpu::context_for_host(host.vulkan_device())` with one `hypertk_render::Renderer` on it for all
  windows (`Backend::look_for_device`, embed-core). `draw_window` draws as the client's `Window::draw` does: the scene at
  the window's scale into the client's buffer size (`pixel_size`: the logical size rounded to whole pixels, then
  `present::Scale::apply` with the scale in 120ths, exactly `Surface::buffer_size`), the repainted area
  cleared to the window's colour first, final layout `SHADER_READ_ONLY_OPTIMAL`, submitted on the shared queue inside
  `Shell::render`, handed over with `ImageSync::QueueOrder`, premultiplied, `ColorDescription::srgb()`. Scene images
  are always B8G8R8A8_UNORM: the renderer's shaders write sRGB-encoded values and a scene has no HDR nodes, so HDR
  content (PQ/BT.2020 in R16G16B16A16_SFLOAT) reaches the compositor only as an external image, unchanged. The pool
  matches images by size and format, so an SFLOAT scene format is one constant away when the renderer gains HDR output.
- The pool (`WindowImages`): images with `COLOR_ATTACHMENT | SAMPLED | TRANSFER_SRC` usage (transfer reads for screen
  capture and the fake host's read-back), at most three per window. An image handed over is held until the
  `ImageReleased` of its id; a draw takes a released image of the right size (released images of another size are
  freed) or creates one while there is room. When every image is held, nothing is drawn and the window is damaged as a
  whole for a later frame (on the real compositor one retry per output frame, not a busy loop); a failed draw does the
  same, logged as an error once per window until a draw succeeds again (`WindowImages::begin_failing`). Reuse repaints by age, as the client does by buffer age: each
  image keeps the damage drawn into the others since its own last draw and repaints it with the frame's damage; a new
  image is drawn whole. `ShellImage::damage` is the frame's damage in image pixels (rounded out, clipped), `None` for
  a whole draw. A frame without damage returns no image while the pool holds the current content, so the element keeps
  showing it. Once the window is unmapped (hidden), closed or gone, released images are freed at once, as the client
  backend frees its buffers when a window hides (a remap draws the window whole into new images); `clear` (the shell
  object goes, the GPU idle) frees everything. Ordering: reusing a released image is safe on the shared queue because the
  renderer's first barrier waits for `ALL_COMMANDS` of earlier submissions, which covers the compositor's reads.
- Frames: animation time is `FrameContext::predicted_presentation` (embed-core's `elements::render`). `Presented` is
  kept per output and feeds the next frame's `FrameTiming::last_presented` (§5.5, as built at integration).
- External images go through embed-core's hook (`elements::set_external`, `elements::render`): the `ShellImage` is
  passed through once under a fresh id (`WindowRecord::external_sent`), the element keeps showing it on later frames
  of the window, and `on_released` runs on that id's `ImageReleased` (tests/embedded_parity.rs
  `external_image_survives_redraw`, a default case since integration).

As built (unit video-shared; `crates/video/src/player/shared.rs`, whose module docs give the details): a ring of
exportable `SAMPLED | COLOR_ATTACHMENT | TRANSFER_SRC` images on the player's context, written by the video device's
converter in `GENERAL` and handed between the queues through `VK_QUEUE_FAMILY_FOREIGN_EXT` (or
`VK_QUEUE_FAMILY_EXTERNAL` without `VK_EXT_queue_family_foreign`) with sync files, then signalled on the output's
timeline semaphore; a slot is free, ready or held, and a held slot is written again only after the compositor's reads
(an ordering submission); pacing follows the player's clock with a timer of its own and the shell polls `take_frame`;
the output may outlive its player; a failing conversion is logged once until one succeeds, `Unsupported` ends the
output. It requires dmabuf import and export and sync-file semaphores on both devices (`add_shared_output` answers
`Unsupported` otherwise). The hidden `SharedOutput::convert_now` converts outside the player's clock so the ring is
tested on lavapipe; pacing and played clips need a decoding GPU (`HYPERTK_TEST_REAL_GPU=1`).

### 5.5 Frames

With `schedule_frame` working: a window that needs a frame calls it; `Shell::render` draws every dirty window of that
output and returns images, the commit when the element list changed, and `needs_frame` while animations run; the
animation clocks tick from `FrameContext::predicted_presentation`; `Presented` feeds frame-time callbacks. A frame pass
that animates (a frame requested inside it) is a new frame request: the window stays dirty for the next `render`,
which `needs_frame` asks for (no extra `schedule_frame`), or for the next tick of the timer below. When
`schedule_frame` answers `NotSupported` the backend logs once and falls back to a timer at the output's refresh
interval (60 Hz when unknown) that runs the animations and calls `commit_scene` for element changes; with no device
the timer stops as soon as nothing animates (no busy loop). A host that answers `NotSupported` to both
`schedule_frame` and `commit_scene` (the trait's defaults) takes no scene: the backend logs that once at info level and
stops offering the unchanged element lists, and a later `render` commits them.

As built (integration): `Event::Presented` is kept per output (`embedded/frames.rs`, discarded frames ignored, an older
sequence never replaces a newer one); the next frame pass of a window on that output gets it as
`FrameTiming::last_presented` (time, refresh, sequence and the `wp_presentation_feedback.kind` bits), and its refresh
sets the window clock's frame interval, as the client backend's frame callbacks do. `OutputRemoved` forgets the
output's feedback and the dropping shell object forgets all of it. An external image (§5.4) is handed over once,
under one `ImageId`, and stays the element's image across later frames of the window until it is replaced or cleared;
its `on_released` runs once the host releases that id.

### 5.6 Input

`Shell::input` hit-tests pointer and touch events against the visible elements' input regions in scene order (Overlay,
Raised, Panel, Desktop; `z` descending) on the event's output, translates to window coordinates and delivers to the
window as the client backend does; consumed when a window takes it, `Pass` otherwise. Only layers at or above
`Host::input_layer_at(position)` take part (contract 1.7): a client's window or layer-shell surface covers the layers
below it there, so a press over a window reaches the window although the desktop lies under it; `None` (the
compositor's own interface takes input there) means no element. A press and a scroll hit-test again where the pointer
is, because a window can open, close or move under a still pointer without a motion event. Presses decide their release.
Keyboard events go to the window holding keyboard focus; a window that wants the keyboard (keyboard interactivity
exclusive or on demand, a focused text field) calls `set_keyboard_focus(Some(element))`, and `None` when it lets go;
`WindowFocused(Some(_))` from the host clears the shell's focus. The focus goes, in this order, to a popup with a
grab, to a lock window while locked, to an exclusive layer window (one on the focused output, `OutputFocused`, before
one on another output, so that a window going exclusive elsewhere does not take the keys from the output the user
works on), or to the on-demand window last pressed while it is still on demand and visible. A window that took the
keyboard exclusively keeps it when it turns on demand (the shell's desktop a moment after going home), as a layer
surface keeps the keyboard until another surface takes it. One that turns its interactivity off (the desktop leaving
home) or hides lets the keyboard go at the next commit, and takes it again only on a new press. A press or a
touch that starts on a client (nothing of the shell hit) lets the on-demand window go within that `Shell::input` call,
before the compositor handles the press, as a layer surface with on-demand interactivity loses the keyboard when
another surface is clicked; the compositor's click can then focus the window. The host hears how the element holds
the keyboard with `set_keyboard_focus_mode(element, mode)` (contract 1.8; before it, the trait's default body calls
`set_keyboard_focus`, which holds it exclusively): `Exclusive` for a popup with a grab, a lock window and an exclusive
layer window, `OnDemand` for the window last pressed and for a window that kept the keyboard on demand, and again when
the mode of the focused element changes. A client's click or a focus change of the compositor takes an on-demand
focus: the host drops the element's focus, returns nothing and sends `KeyboardFocusLost(element)`, and the backend
lets go without a call and does not take the keyboard back until another window should have it (a late event for an
element the host is no longer told about is ignored). From 1.8 the compositor offers keys and scrolls to the shell
after its hotkeys and key bindings, so a bound shortcut never reaches a shell window. When the host refuses the focus with
anything but `NotSupported` (the element is not committed yet, the session is locked), the shell does not take the
keys either and asks again at the next call; `NotSupported` is recorded once, and the shell's windows get the keys
the host offers. `CursorShape` from items → `set_cursor_shape`.
Popups take `grab_input(element, Popup)`; `GrabEnded` dismisses them. A client that takes the keyboard
(`WindowFocused(Some(_))`) keeps it: the shell tells the host with `set_keyboard_focus(None)` when it had the focus
(the host may have given the client the keyboard while still counting it as the shell's, after a window mapped, a
focus binding or an activation), and it does not re-focus the same element until another window should have the
focus. Tests: `tests/embedded_backend.rs` `keyboard_focus_follows_interactivity_and_the_compositor`,
`a_press_on_a_client_lets_the_on_demand_window_go`,
`an_on_demand_window_lets_the_keyboard_go_when_it_stops_taking_it_or_hides`,
`a_window_that_took_the_keyboard_exclusively_keeps_it_on_demand`, `a_lost_keyboard_focus_is_let_go_without_a_call`,
`an_exclusive_window_on_the_focused_output_takes_the_keyboard_first`,
`a_refused_keyboard_focus_takes_no_keys_and_is_asked_again`. Gestures (`InputEvent::Gesture`) go to the
gesture handler set with `EmbeddedContext::set_gesture_handler` (P7 §7.8) before windows: the handler answers
Consume or Pass at Begin; without a handler every gesture passes. The handler runs with no borrow held, so it may
replace or remove itself; a handler set during its call wins. Modifiers and keymap
come from `KeyboardState` (hyperwm-xkb, as the client backend's seat). As built, `hypertk-input`'s xkb state
(`keys::KeyboardText`) is crate-private, so the backend resolves keysyms and text from the keymap's text through the
public `Keymap::key_for`: per layout, on first use, a table of the key and smallest modifier mask that produce each
known keysym (ASCII, Latin-1, Latin Extended-A, Greek, Cyrillic, a few symbols, and the editing, function, modifier,
keypad and dead keys). A key gets the keysym whose mask is the largest subset of the held modifiers, Caps Lock applied
as a case change; text is its character on press unless Control is held, never a control character. Not covered until
`KeyboardText` is public: compose sequences, a keysym two keys produce (it resolves on the lower keycode only), keypad
levels chosen by Num Lock. Key repeat (integration): the compositor sends no repeats (the client seat repeats itself
on a loop timer), so `embedded/input.rs` repeats a held key with a `hypertk-core` timer on the app's loop, started on
a press that a window with keyboard focus takes, for keys the compositor's keymap says repeat
(`Keymap::key_repeats`): after `KeyboardState::repeat_delay`, then `repeat_rate` times a second, delivering
`KeyState::Repeated` with the press's keysym and text, stopped by the release, another press, a focus change
(including `WindowFocused(Some(_))`) or the window going; none when `repeat_rate` is 0. Until the first
`KeyboardChanged` the defaults are 25 a second after 600 ms. Test: `tests/embedded_backend.rs`
`held_keys_repeat_at_the_compositors_rate`.
A focused text field in a layer window whose keyboard interactivity is `None` does not ask for the keyboard, as a
layer surface with `None` never gets it from the compositor in the client backend. A hidden window (`visible` false)
loses its element and its images, as the client backend unmaps its surface; `Element::visible` stays true for every
committed element. Every `NotSupported` answer of `set_cursor_shape`, `set_keyboard_focus`, `grab_input`,
`release_grab`, `set_reserved_area`, `remove_timer`, `lock` and `unlock` is logged once per method at info for the
shell object's life; other errors are logged on every call (`debug`, `warn` for the lock). `add_timer` answering
`NotSupported` while `watch_fd` works hands the loop to the `LoopDriver` (the watch is removed) or, without one, keeps
the watch and meets deadlines at the next wake or shell call; logged once.

### 5.7 Lock windows

`SessionLock::lock(app)` in embedded mode calls `Host::lock`; `locked` fires on `LockChanged(Locked)` (or at once when
the host answers it is locked); `lock_window(screen)` creates `lock_screen` elements; `unlock` calls `Host::unlock`.
A restarted shell that finds the lock in its snapshot creates the lock windows again without waiting: its
`SessionLock::lock` is `locked` on the next loop iteration. It still calls `Host::lock` once, because HyperWM keeps
`owner_gone` (and draws its own locked screen) until the shell takes its lock again (HyperWM `host.rs` `lock`); the
call is idempotent for the shell's lock.

### 5.8 Degradation (hosts without a device)

HyperWM draws the shell (§2.2); this section covers a host that does not (the degraded fake host, a HyperWM whose
renderer has not started yet). `vulkan_device()` `None`: the app runs without a renderer; windows keep their item trees,
scenes and input regions, commit their elements (without images) so input regions work, log once at info "the host
cannot take images yet", and never retry in a loop: the device is looked for again only on
`OutputAdded`/`OutputChanged`, cheaply (one `Host::vulkan_device()` call, no loop), at the end of the shell call that
handled the event (`after_call`, before the loop's dispatch and the scene's commits), until it returns `Some`. HyperWM
sends no custom event for this. `Shell::render` not called (`schedule_frame` `NotSupported`): nothing waits for it, and
the timer of §5.5 runs the frame passes. Every other `NotSupported` follows §6.4 (logged once per method at info, §5.6).
`Shell::unregistering` (the compositor shuts down) runs the loop once more so queued work is done; the drop that follows
cancels the rest (§7.3).

The device is first looked for at registration, before the application's `StartFn` runs, so the start already finds a
device the host has (`App::try_vulkan` and `App::try_renderer` answer). `EmbeddedContext::has_device()` says whether the
device is there (false once the shell object is gone). `EmbeddedContext::on_device_ready(callback)` runs `callback`
once: at once when the device is there, otherwise at the end of the shell call that finds it, after every window was
damaged for its first image and with no state of the backend borrowed (the callback may create windows, players or
external images). Callbacks still waiting are dropped uncalled with the shell object, and a callback given after the
shell object is gone is dropped at once.

### 5.9 Screens

`Screens` in embedded mode come from `OutputInfo` (name, description, make, model, logical geometry, scale, mode,
refresh, transform, physical size) and the `Output*` events; HDR fields (colour description, HDR metadata, capable
flags) are exposed additively on `Screen` (frozen names, stubbed: `color_description() ->
Option<hyperwm_embed::color::ColorDescription>`, `hdr() -> Option<hyperwm_embed::color::HdrMetadata>`, both `None`
with the client backend), used by the wallpaper (P7 §7.4).

## 6. In-process services (S2; unit `svc-embed`)

### 6.1 Model

`hypertk_svc_embed::Compositor`: a model built from the snapshot and kept current by `handle_event` (every `Event`
variant; unknown ones ignored), subscribers notified with `Change::Reset` or `Change::Event`. Queries: outputs,
focused output, workspaces (active per output, special), windows, focused window, layers, lock state, idle state,
tablet mode, keyboard, text input, selections, submap, output home state (`OutputInfo::home`, kept current from
`Event::Home`). Each `Host` call has a typed wrapper (§6.4). The signatures of every query, wrapper and `Window` accessor in
`crates/svc-embed/src/lib.rs` were frozen before the builders started and are implemented now; the shell units
(callers) and `svc-embed` keep them: additions are allowed, changes are not. The shell calls the Host
only through these wrappers, so the log-once fallbacks of §6.4 apply everywhere. `not_supported_count(method)` exposes
the log-once counter for tests: every `NotSupported` answer of a method is counted, the first one is logged.

Behaviour, as built:

- `Compositor::new` builds the model from the snapshot; `Compositor::reset(snapshot)` (an addition) replaces it after a
  re-registration and notifies `Change::Reset`.
- `handle_event` forwards every event it knows as `Change::Event` (those that change the model and those that only pass
  through: overview, navigation, bell, custom, idle timeouts, config reloads, `Exit`); a variant of a newer contract
  that this version does not know is ignored without a notification. `SelectionChanged` names only the kind, so the
  model re-reads `Host::selection`.
- Home: `Event::Home` sets `OutputInfo::home` for `Entering` and `Entered` and clears it for `Leaving` and `Left`;
  `OutputAdded`/`OutputChanged` carry the host's own value.
- Focus history: `WindowFocused` and `WindowClosed` renumber `WindowInfo::focus_history_index` of the windows from the
  history the snapshot carried (`FocusInfo::history`, or the windows' indices when that is empty).
- Subscribers run in subscription order with no borrow of the service held: a callback may query, subscribe and
  unsubscribe (itself or a later subscriber, which is then skipped). An event fed back from a callback is queued and
  delivered after the current change, so every subscriber sees changes in the same order. A panic in a callback
  propagates to the caller of `handle_event` and leaves the service usable.
- Windows: the model trusts the host's list and does not filter on `WindowInfo::mapped`: the host reports a window when it
  maps it and `WindowClosed` when it goes, so `windows()` holds every window the host listed and not yet closed, even
  one whose `WindowChanged` carries `mapped == false`.
- Stacking order: events carry no order, so `windows()` follows the snapshot and, on `WindowOpened` and `WindowFocused`,
  is re-ordered from one `Host::windows()` call (matching by id; the model keeps its own infos, windows the host does not
  list stay after the listed ones, and an empty answer changes nothing).
- Dropping a subscription never runs a callback's destructor while the list is borrowed, so a callback may own further
  subscriptions of the same service.
- Additions to the frozen wrappers, with the same fallbacks: `info`, `vulkan_device` and `window_texture` (an empty
  answer is counted and logged like `NotSupported`), `schedule_frame`, `commit_scene`, `watch_window_texture`,
  `set_window_transform`, `finish_effect`, `set_cursor_shape`, `grab_input`, `release_grab`, `cursor_position`,
  `warp_cursor`, `watch_fd`, `update_fd_watch`, `unwatch_fd`, `add_timer`, `remove_timer`.
- A detached service fails every call with `HostError::Failed` (`Err` for `dispatch`) and counts and logs nothing.

### 6.2 Windows

`Window { info: WindowInfo }` plus accessors `id`, `app_id`, `title`, `pid`, `workspace`, `output`, `geometry`,
`fullscreen`, `maximized`, `minimized`, `urgent`, `background`, `focus_history_index`. `background()` reads
`WindowInfo::background` (contract 1.5), which HyperWM keeps false until its background apps land.

### 6.3 Dispatchers

`dispatch(name, argument) -> DispatchResult` (classic syntax), `register_dispatcher(name, handler)` (the handler is
passed unchanged; a panic in it propagates to the host, which runs dispatchers as isolated shell calls,
`isolation::call_shell_dispatcher`, and restarts the shell), `unregister_dispatcher`, `exec`.

### 6.4 What each call does on `NotSupported` (logged once per method, at info)

| Host call | on NotSupported (or empty) |
|---|---|
| `dispatch` (Err) | the error is returned to the caller; the shell logs it at debug |
| `register_dispatcher` | the shell's dispatchers are unavailable; IPC still works |
| `exec` | `svc-embed` only logs, counts and returns `NotSupported`; the caller falls back to `hypertk_svc_desktop::launch` in process |
| `set_reserved_area` | windows overlap the panel; nothing else changes |
| `set_gamma`, `set_ctm` | night light and screen effects report unavailable on that output |
| `set_output_power` | the idle policy skips display power; dimming still happens |
| `vulkan_device` (None) | §5.8 |
| `schedule_frame` | timer fallback, §5.5 |
| `commit_scene` | elements commit only through `render` |
| `set_output_style`, `set_shell_overlay` | ignored (HyperWM keeps its own values) |
| `set_shell_theme` (contract 1.10) | the overview keeps its own reading of the theme keys; `svc-embed` has no typed wrapper, so the shell calls it through `Compositor::host()`, logs `NotSupported` once at debug itself, and the call does not count in `Compositor::not_supported_count` |
| `virtual_keyboard_type`, `virtual_keyboard_key` (contract 1.9) | the shell's on-screen keyboard falls back: named keys and shortcuts through the classic `sendshortcut` dispatcher, text with no focused text field of a client dropped |
| `window_texture` (None), `watch_window_texture` | no thumbnails; the embedded variant uses none (recents inactive) |
| `set_window_transform`, `finish_effect` | not used (no window effects) |
| `set_keyboard_focus` | shell text fields get no key events; the on-screen keyboard still types |
| `set_cursor_shape` | the compositor's cursor stays |
| `grab_input` | popups close on the next press outside handled by the shell itself |
| `warp_cursor` | ignored |
| `text_input_*` | the on-screen keyboard falls back to its virtual-key path (P7 §7.3) |
| `read_selection`, `set_selection` | clipboard history and copy report unavailable |
| `add_idle_timeout`, `inhibit_idle`, `notify_activity` | idle policy inactive (logged), lock still works |
| `lock`, `unlock` | lock screen shown as an overlay without a session lock is NOT allowed: the lock reports failure and logind's lock stays authoritative |
| `set_rotation_lock` | the rotation tile reports unavailable |
| `watch_fd`, `add_timer` (and their update and remove calls) | the backend's `LoopDriver` fallback, §5.3 |

## 7. Isolation (S9; units `embed-core`, `embed-draw`)

### 7.1 Unwinding

Panics unwind in every profile of both workspaces (`panic = "unwind"` stated in hyper-shell-rust's profiles; HyperTK
builds no embedding binary). `restart_policy` stays `None`.

### 7.2 Panics in loop wakes

Shell code run from the event loop (fd and timer wakes, D-Bus and PipeWire callbacks, HyperTK timers) runs inside a
shell call of the host: the 1.5 `watch_fd`/`add_timer` callbacks are shell calls by the contract, and every
`LoopDriver` wake is one by the trait's rules (§5.3). A panic there therefore unwinds into the host's isolation, which
restarts the shell, exactly like a panic in `Shell::event`; the backend does not catch it and does not store or
re-raise anything. No `Host::dispatch("event", …)` mechanism is used (HyperWM would deliver it as `Event::Custom {
name: "custom", args: [CustomArg::String(…)] }` anyway).

### 7.3 Drop order

The host makes the GPU idle before dropping the shell object; `EmbeddedShell::drop` first cancels its loop
registrations (driver guards, `unwatch_fd`, `remove_timer`), then drops the started application value, then windows,
renderer and images, then the app, then the services, in that order; nothing outlives the object
(no `Rc` cycles to the host; dispatchers and selection sources hold weak references).

### 7.4 Global state

Every thread-local of `hypertk` and `hypertk-core` (`App::current`, `EventLoop::current`, item and focus registries,
the icon and image caches keyed by the app) is cleared when the embedded app drops, so a new shell object starts clean
on the same thread. A test (`crates/hypertk/tests/embedded_isolation.rs`) panics inside a shell call and inside a loop
wake on the fake host, and checks the restart, the snapshot's `restarts`, that the lock windows come back while locked,
and that no thread-local survives.

As built (fleet 4): when the embedded app drops, `App::current`, `hypertk::embedded::current()` and
`EventLoop::current` are cleared, the duration scale returns to 1, the thread's font database is replaced by an empty
one, `crate::elements`' image loader is removed (`clear_image_loader`; it holds the app's event loop, which would
otherwise outlive the app and, at thread exit, drop tasks after the thread-locals they reach), `crate::frame`'s
per-host removal queue is emptied (`clear_removals`) and the embedded frame feedback is forgotten
(`embedded::frames::forget(None)`). What stays, and why:

- The animation app clock (`FrameClock::app()`) keeps its tickers' registrations until they finish or drop.
- Counters that hand out ids (`frame`'s host ids, `focus`' key handler ids) and caches without app state (the text
  shapers, the reactive runtime's free lists) are kept on purpose: ids must stay unique on the thread.
- `text_input`'s thread-local selections are used only while no app exists, so the embedded app never writes them.

The isolation test checks `App::current`, `EventLoop::current`, `hypertk::embedded::current()`, the duration scale,
the font database and the image loader.

## 8. Small items (S10; unit `small`)

Built (fleet 4). All additive; no dependency or manifest changes.

- `hypertk_anim::Tween<T: Animatable>` (`crates/anim/src/tween.rs`): toolkit-free, stepped by explicit time.
  `Tween::new(from, to, duration, easing: impl Into<Interpolator>)`, `step(&mut self, now: Duration) -> T`,
  `retarget(&mut self, to: T, now: Duration)`, `finished(&self, now: Duration) -> bool`, `value(&self) -> &T` (the latest
  step's), `target(&self) -> &T`. Semantics are PropertyAnimation's: the first `step` starts the clock at its `now` and
  returns `from` (a zero-duration tween returns `to`); `retarget` on a running tween starts a new motion from the value of
  the latest step, over the full duration, beginning at `now` (so a step at that same `now` returns the shown value and
  the motion moves from the next one); to the end it already runs towards it changes nothing (a caller may retarget every
  frame); on a finished tween the new motion's clock starts at the next step (a first tick); before the first step it
  only moves the end; a `now` before the start
  counts as the start; the motion ends exactly on `to`.
- `hypertk_svc_desktop::ApplicationsWatcher` (`crates/svc-desktop/src/watcher.rs`): the `Applications` catalog for a
  foreign event loop. `ApplicationsWatcher::new()` / `with_options(ApplicationsOptions)` scan before they return and
  own an inotify descriptor (`AsFd`, `AsRawFd`; non-blocking, close-on-exec) watching every `applications` directory and
  its subdirectories (a missing directory: its nearest existing parent). `poll(&mut self) -> bool` reads the pending
  events, and when any concerned a watched directory re-arms the watches, rescans on the calling thread and returns
  whether the catalog differs from before; `rescan(&mut self) -> bool` does the same without events. `catalog()`,
  `visible()`, `options()`, `watched()`. The caller puts the descriptor into its own `poll(2)` set and calls `poll` when it
  is readable; the rescan is synchronous and not debounced (the compositor may debounce by calling `poll` later).
- `hypertk_color::scheme::{shell_scheme, shell_role_table}` (`crates/color/src/scheme.rs`): `shell_scheme(source, variant,
  is_dark, contrast_level) -> DynamicScheme` and `shell_role_table(source, variant, contrast_level) -> Vec<RoleColors>`,
  the 2021 spec with `OnContainerTones::Original2021` (`SHELL_SPEC`, `SHELL_ON_CONTAINER_TONES`) that the shell's
  `core/theme.rs` (`role_table_for` calls `shell_role_table`) and HyperWM's overview must both use. Tests: the table equals
  `role_table_with(.., Spec2021, Original2021)` and the light and dark schemes agree with it for the default seed.
- The seven unused workspace dependency warnings are gone (the architect removed the entries).
- After any change in these crates: HyperWM's `cargo check --workspace --all-targets --offline --locked` (§9 of the
  unit brief).

## 9. Files per unit (HyperTK)

| unit | owns |
|---|---|
| vulkan | `crates/vk/**`, `crates/render/src/**`, `crates/render/tests/**`, `crates/render/shaders/**`, `crates/present/src/**`, `crates/present/tests/**`, `crates/video/**` except `crates/video/src/player/shared.rs` and `crates/video/tests/shared_output.rs`, `crates/svc-wayland/src/capture.rs`, `crates/svc-wayland/src/capture/**`, `crates/svc-wayland/src/error.rs`, `crates/svc-wayland/tests/capture_gpu.rs`, `crates/hypertk/src/gpu.rs`, `crates/hypertk/src/frame/tests.rs`, this doc §3 |
| fakehost | `crates/fake-host/**`, this doc §4.1–4.5 |
| embed-core | `crates/hypertk/src/{app.rs, lib.rs, window.rs, layer_window.rs, layer_surface.rs, lock.rs, popup.rs, screens.rs, tests.rs}`, `crates/hypertk/src/embedded/{mod.rs, loop_driver.rs, input.rs, elements.rs, lock.rs}`, `crates/core/src/event_loop.rs`, `crates/hypertk/tests/embedded_isolation.rs`, `crates/hypertk/tests/embedded_backend.rs`, this doc §5.1–5.3, §5.5–5.9, §7 |
| embed-draw | `crates/hypertk/src/embedded/{draw.rs, images.rs, frames.rs}`, `crates/hypertk/tests/embedded_parity.rs`, this doc §4.6, §5.4 |
| video-shared | `crates/video/src/player/shared.rs`, `crates/video/tests/shared_output.rs` (after unit vulkan finished, also the `shared` lines of `crates/video/src/player/mod.rs`, including `Player::add_shared_output`) |
| svc-embed | `crates/svc-embed/**`, this doc §6 |
| small | `crates/anim/src/tween.rs` (+ one `pub mod` line in `crates/anim/src/lib.rs`), `crates/svc-desktop/src/watcher.rs` (+ one line in its `lib.rs`), `crates/color/src/scheme.rs` or the matching file (+ its `lib.rs` line), this doc §8 |
