# `hypertk-video`: the binding contract (batch 7)

Version 0.0.1. Binding as `docs/API.md` section 2 says: implement exactly
the public items of `crates/video/src` (section 5 maps them); their doc
comments, each module's documentation included, are part of this
contract. Where something cannot work as written, implement the closest
working form, keep every dependant compiling (hyper-shell-rust too), and
report it under `contract_issues`.

## 1. What it is

The video player of hyper-shell's wallpaper and screensaver
(ARCHITECTURE.md section 15), on Vulkan Video, with nothing of libmpv or
FFmpeg (GPL/LGPL): demuxers for MP4 and Matroska/WebM, parsers for H.264,
H.265 and AV1, decoding on the GPU's video decode queue (8 and 10 bits,
4:2:0, progressive), and a player that loops muted on its own clock and
shows frames as a scene texture or on a subsurface, with HDR passthrough
or tone mapping and mpvbackground's notices when the hardware cannot play
a file. Hardware decoding only.

| part | module | upstream / reference |
|---|---|---|
| shared data, errors | `types`, `error` | (architect, final) |
| demuxers | `container` | ISO/IEC 14496-12 and -15, the AV1 ISOBMFF binding, RFC 8794 (EBML), RFC 9559 (Matroska), the WebM/Matroska codec mappings |
| parsers, std structures | `bitstream` | ITU-T H.264, H.265, AV1 specification; Vulkan Video std headers (through `ash`); Mesa `vk_video.c` (MIT) |
| decoding | `decode` | Vulkan specification (video queue, decode queue, H.264/H.265/AV1 decode); Mesa `vk_video.c`, `radv_video.c`, `anv_video.c`, `genX_cmd_video.c` (MIT) |
| player | `player` | mpvbackground (MIT: behaviour, notices, HDR rules); SMPTE ST 2084, ITU-R BT.2100, BT.2390, BT.2408, BT.2087, ITU-T H.273 |

Dependencies (final: five agents share the crate, so
`crates/video/Cargo.toml` stays the architect's; a change is a contract
issue): `hypertk-core`, `hyperwm-vulkan` (and `ash` through it; it replaced `hypertk-vk` in fleet 4), `hypertk-scene`
(`LiveTexture`), `hypertk-render` (external textures), `hypertk-present`
(`PresentSurface`, image descriptions), `hypertk-protocols`,
`hypertk-wayland-client`, `hyperwm-utils`, `hypertk-shaders` (runtime
tables; `compiler` as build dependency for the player's shaders), `log`,
`rustix`; dev: `hypertk` (`testing`), `hyperwm-wayland-server`.
`#![deny(unsafe_op_in_unsafe_fn)]`; `unsafe` only for Vulkan calls and
building std structures, each block with `// SAFETY:`. No `libc`: rustix
covers the fds.

## 2. Devices, threads and the path of a frame

**Two Vulkan devices on one GPU.** `hyperwm_vulkan::Context` (`hypertk_vk::Context` before fleet 4) has one graphics queue and neither the video
extensions nor `samplerYcbcrConversion`. `decode::VideoDevice` is a second
logical device on the context's physical device, created from the
context's instance, with a graphics + compute queue and a video decode
queue (device.rs has the list of extensions and features). Decoded
pictures never leave the video device. What crosses is RGB: images of
the main context (the scene texture's ring, the `PresentSurface` frames)
exported as dmabufs, imported into the video device as conversion
targets, written in `GENERAL` with acquire from / release to
`VK_QUEUE_FAMILY_FOREIGN_EXT`, synchronised with sync files in both
directions — the model the renderer's external textures and the
presenter's dmabuf buffers already follow. One device later (open point
5 of ARCHITECTURE.md section 18): if `hyperwm-vulkan` gains video queues,
`VideoDevice::new` takes them from the context and no public item
changes.

**Why RGB, not NV12, crosses.** The renderer has no immutable Y′CbCr
samplers (and the main device lacks the feature); HDR passthrough and
tone mapping need our own shader anyway; and compositors handle 10-bit
RGB with an image description the way mpvbackground's path proved, while
P010 with PQ varies. The conversion copies each decoded frame's planes
into plain `R8`/`R8G8` (`R16`/`R16G16` for 10 bits) images of the video
device and samples them with its own chroma placement (convert.rs; built
as a sampler Y′CbCr conversion first, which NVIDIA's driver does not apply
through naga's separate image and sampler bindings, and whose 10-bit
normalisation differs between drivers).

**Threads.** One decoding thread per `Player` (demuxer, parsers,
decoder, the decode queue); the main thread owns the player, its clock,
its outputs, and records the conversions on the video device's graphics
queue (queues are locked: `VideoQueue::submit`). `VideoDevice`,
`OutputPicture` and `DecodedFrame` are `Send`; frames reach the main
thread through `EventLoop::channel`.

```text
decoding thread                          main thread
Demuxer ─Packet→ Decoder ─DecodedFrame──channel──→ Player queue ─┬→ Converter → texture ring ─sync file→ Renderer (LiveTexture)
 (container)     (bitstream + decode)                (clock.rs)   └→ Converter → PresentSurface frame ─sync file→ subsurface
```

## 3. Ownership for the build phase and the interfaces between the owners

`Cargo.toml`, `src/lib.rs`, `src/types.rs`, `src/error.rs` and
`tests/support/` (with `tests/support_selftest.rs`) are final (the
architect's). Five agents, whole files each:

| agent | files | tests |
|---|---|---|
| `video-container` | `src/container/mod.rs` and private submodules in `src/container/` | `tests/container_*.rs`, `tests/container_support/` |
| `video-bitstream` | `src/bitstream/mod.rs`, `h264.rs`, `h265.rs`, `av1.rs`, private submodules in `src/bitstream/h264/`, `h265/`, `av1/` (and `src/bitstream/*.rs` files it adds and declares) | `tests/bitstream_*.rs`, `tests/bitstream_support/` |
| `video-decode-core` | `src/decode/mod.rs`, `device.rs`, `session.rs`, `picture.rs`, `h264.rs`, private submodules in `src/decode/device/`, `session/`, `picture/`, `h264/` | `tests/decode_device.rs`, `tests/decode_h264.rs`, `tests/decode_support/` |
| `video-decode-hevc-av1` | `src/decode/h265.rs`, `src/decode/av1.rs`, private submodules in `src/decode/h265/`, `av1/` | `tests/decode_h265.rs`, `tests/decode_av1.rs`, `tests/decode_hevc_av1_support/` |
| `video-player` | `build.rs`, `shaders/`, `src/player/mod.rs`, `clock.rs`, `hdr.rs`, `notice.rs`, `peak.rs`, `probe.rs`, `convert.rs`, private submodules in `src/player/` (worker, outputs, targets, pacing: its choice) | `tests/player_*.rs`, `tests/rig_player.rs`, `tests/player_support/` |

Stubs start with `#![allow(unused_variables, dead_code)]`; each owner
removes it from its files. The `tests/*.rs` placeholders of the
`harness = false` targets (`decode_device`, `decode_h264`, `decode_h265`,
`decode_av1`, `player_convert`, `player_playback`) belong to the agents in
the table, who replace them; other test files are added freely under the
prefixes above.

**The interfaces are the public items, nothing crate-private crosses a
line:**

- container → everyone: `Demuxer` (`open`, `from_reader`, `tracks`,
  `video_track`, `select`, `selected_track`, `next_packet`, `rewind`,
  `seek_keyframe`, `duration`), `sniff`, `limits`; `types::{TrackInfo,
  Packet, TimeBase, ContainerFormat}`.
- bitstream → decoders, player: `h264::{ParameterSets, Unit, NalHeader,
  Sps, Pps, SliceHeader, DecRefPicMarking, Mmco, SeiMessage, AvcConfig,
  sei_hdr_metadata, SpsStd, PpsStd}`, `h265::{ParameterSets, Unit,
  NalHeader, Vps, Sps, Pps, SliceSegmentHeader, ShortTermRps,
  LongTermPicture, SeiMessage, HevcConfig, sei_hdr_metadata, VpsStd,
  SpsStd, PpsStd}`, `av1::{Parser, TemporalUnit, Frame, FrameHeader,
  FrameType, TileGroup, Tile, Metadata, metadata_hdr, SequenceHeader,
  Av1Config, obus, SequenceStd, PictureStd}`, `length_prefixed`,
  `annex_b`, `unescape_rbsp`, `Trace`. The std owners are plain `Send`
  data; `raw()` builds the `ash::vk::native` structure as a
  `types::Std<'_, T>` borrowing the owner.
- decode-core → hevc-av1: `DecodeSession` (`new`, `set_parameters`,
  `decode`, `reset`, `free_outputs`, `wait_for_output`, `wait_idle`),
  `SessionConfig`, `SessionParameters`, `DecodePicture`, `CodecPicture`,
  `ReferenceInfo`, `OutputPicture`, `VideoDevice`, `DecodeCapabilities`
  (`check`, `find`), `DecodedFrame`, `DecoderConfig`, the `Decoder` trait.
  hevc-av1 implements `H265Decoder::new`, `Av1Decoder::new` and their
  `Decoder` impls with the stubs' signatures; decode-core's
  `create_decoder` calls them.
- decode → player: `VideoDevice` (`new`, `device`, `graphics_queue`,
  `features`, `capabilities`, `memory_type_index`, the extension
  function tables, `wait_semaphore`), `DecodeCapabilities::query`,
  `create_decoder`, `Decoder`, `DecodedFrame`, `OutputPicture` (`image`,
  `format`, `bit_depth`, `extent`, `visible`, `layout`/`set_layout`,
  `ready`, `add_release`, `id`), `upload_picture`, `PlanarFrame`.

While a dependency is a stub, an agent codes against its contract, writes
the tests that do not need it, and retries later; never edit another
agent's files, never ask anyone to wait. Expected order of usefulness:
container and bitstream first, decode-core next, hevc-av1 and player on
top — but nobody waits: the player's clock, HDR curves, notices, probe
(container + bitstream only) and converter (on `upload_picture`, lavapipe)
need no decoder.

## 4. Sources and what may be read

| what | where | use |
|---|---|---|
| Vulkan Video structures | the `ash` 0.38.0+1.3.281 crate source (`vk::native::StdVideo*`, `khr::video_queue`, `video_decode_queue`, `video_decode_h264/h265/av1`, `video_maintenance1`), `/usr/include/vk_video/*.h` (Apache-2.0 OR MIT) | layouts, constants |
| how drivers read them | Mesa 26.2.0-devel (MIT): `src/vulkan/runtime/vk_video.c` (session parameters, H.265 slice header parsing, scaling lists, reference info), `src/amd/vulkan/radv_video.c`, `src/intel/vulkan/anv_video.c`, `genX_cmd_video.c` | may be followed or ported (origin header, `LICENSES/MIT-mesa.txt`, NOTICE lists them) |
| syntax and decoding process | the ITU-T H.264 / H.265 and AV1 specifications, ISO/IEC 14496-12/15, RFC 8794/9559, H.273 | written from the published texts (say so in the file header; the texts are not in the tree) |
| behaviour of the player | mpvbackground 0.0.1 (MIT): README, DESIGN.md (HDR path, colour management), `crates/daemon/src/notice.rs`, `crates/common/src/config.rs` (HDR settings), `probe.rs` (summary text) | ported with origin headers (`LICENSES/MIT-mpvbackground.txt`) |
| expected values | the system's `ffmpeg` and `ffprobe`, run as external tools only (`tests/support`) | never read or translated: FFmpeg, x264, x265, libaom, libdav1d, libmpv, libplacebo are GPL/LGPL |

Every source tree stays where it is; nothing is copied into `/tmp`, a
cache or `target/`.

## 5. Public items

The stubs are authoritative (signatures and doc comments). Map:

- `types` (final): `Codec`, `ContainerFormat`, `TimeBase`
  (`to_nanos`, `from_nanos`, `to_duration`), `ChromaFormat`,
  `StreamFormat`, `TrackInfo`, `Packet`, `ColorPrimaries`,
  `TransferCharacteristics`, `MatrixCoefficients` (H.273 code points,
  `from_h273`/`to_h273`), `ChromaLocation`, `ColorInfo` (`or`, `is_hdr`,
  `UNSPECIFIED`), `MasteringDisplay`, `ContentLightLevel`, `HdrMetadata`
  (`or`, `peak_luminance`), `Std<'a, T>` (`unsafe fn new`, `get`, `Deref`).
- `error` (final): `ContainerError`, `BitstreamError`, `DecodeError`,
  `Error` (wraps the others, Vulkan, present, render, io), all `Display`
  + `std::error::Error` + the `From` conversions.
- `container`: `Demuxer`, `ReadSeek`, `sniff`, `limits::{MAX_DEPTH,
  MAX_METADATA_SIZE, MAX_CODEC_CONFIG_SIZE, MAX_PACKET_SIZE, MAX_SAMPLES,
  MAX_TRACKS}`.
- `bitstream`: `Trace`, `unescape_rbsp`, `length_prefixed`
  (`LengthPrefixed`), `annex_b` (`AnnexB`); `h264`, `h265`, `av1` as listed
  in section 3, with their NAL type constants.
- `decode`: `VideoDevice`, `VideoQueue`, `DeviceFeatures`,
  `DecodeCapabilities`, `ProfileSupport`, `SUPPORTED_CHROMA` (device.rs);
  `DecodeSession`, `SessionConfig`, `SessionParameters`, `DecodePicture`,
  `CodecPicture`, `ReferenceInfo` (session.rs); `OutputPicture`,
  `SemaphorePoint`, `PlanarFrame`, `upload_picture` (picture.rs);
  `Decoder`, `DecoderConfig`, `DecodedFrame`, `create_decoder` (mod.rs);
  `h264::H264Decoder`, `h265::H265Decoder`, `av1::Av1Decoder`.
- `player`: `VideoContext`, `Player`, `PlayerOptions`, `PlayerState`,
  `PlayerEvent`, `FillMode`, `WaylandOutputs`, `SurfaceOutput`,
  `SurfaceOutputOptions` (mod.rs); `PlaybackClock`, `StreamTime`,
  `frame_at` (clock.rs); `HdrMode`, `ToneMapping`, `HdrSettings`
  (`for_display`), `ColorSupport`, `DisplayColor`, `OutputPath`,
  `choose_path`, `target_peak`, `output_peak`, `passthrough_description`,
  `sdr_description`, `tone_map`, `curves::*`, the luminance constants
  (`DEFAULT_TARGET_PEAK` among them; hdr.rs); `SharedOutput`
  (`take_frame`, `release`, `set_display_peak`, `display_peak`),
  `SharedFrame` (`color`, `peak`, `hdr`), `SharedColor` (`Srgb`, `Pq2020`,
  `Gamma22`) (shared.rs); `Role`, `Notice`, `position`,
  `short_path`, `SHIFT_INTERVAL`, `POSITIONS`, the colours and sizes
  (notice.rs); `PeakState` and the detector constants (peak.rs);
  `StreamInfo`, `probe`, `probe_with` (probe.rs); `Converter`,
  `ConvertParams`, `TARGET_FORMATS` (convert.rs).
- Crate root re-exports: see `lib.rs`.

## 6. Semantics beyond the doc comments

**Sizes of the decoded picture buffer and the output pool.** DPB slots:
H.264 `Sps::max_dpb_frames() + 1`, H.265 `Sps::max_dec_pic_buffering() +
1`, AV1 9; capped by the profile's `max_dpb_slots` (more needed:
`Unsupported`). Output pictures (`SessionConfig::output_pictures`): the
DPB slot count (pictures held for reordering or as AV1 showable frames)
plus `DecoderConfig::extra_pictures`. The player passes `extra_pictures =
decode_ahead + 2` and keeps at most that many frames.

**Session lifetime.** A decoder creates its session at the first
picture from the active SPS / sequence header (coded size rounded up to
the capabilities' granularity, at most `max_coded_extent`) and recreates
it when a parameter set needs a larger size, another bit depth or
profile (pictures of the old session stay valid until dropped).

**Random access and loops.** After `Decoder::reset` (and at the start),
pictures before the first random access point are dropped: H.264 until
an IDR (or a recovery point SEI's frame), H.265 until an IRAP (its RASL
pictures skipped), AV1 until a key frame with `show_frame`. The demuxer's
first packet is a keyframe in every stream the player loops; when it is
not, the frames before the first random access point are simply never
shown.

**Bit exactness.** Decoded frames (`OutputPicture::read_back`) equal
ffmpeg's software decoding of the same file byte for byte: same count,
same order (`-fps_mode passthrough`), same visible size, NV12/P010LE
packing. Any difference is a bug in parsing, reference management or the
std structures, never a tolerance. One exception is the driver's, not
the crate's: on NVIDIA's driver 620, 8-bit H.265 with 16 × 16 coding
tree blocks and both SAO and deblocking gets a few chroma samples wrong
(luma exact; in intra pictures the bottom-right sample of 8 × 8 chroma
blocks), exactly as ffmpeg's own Vulkan Video decoder gets them from the
same driver; without SAO or deblocking, at 10 bits or with larger CTBs
the same streams are exact (`decode/h265.rs`, **Known deviation**; test
`decode_h265`'s `ctb16_chroma_as_the_driver_decodes_it`). A driver
defect the crate can work around is worked around: the decoders keep the
std structures their session parameters were created from alive as long
as the parameters object, because the same driver reads what the AV1
sequence header points to (its colour configuration and timing info) at
decode time, after `vkCreateVideoSessionParametersKHR`, although Vulkan
says the structures are copied at creation; H.264 and H.265 keep theirs
the same way as a precaution. Zeroing the DPB pictures' memory, tried
before, did not prevent the wrong chroma and was removed
(`decode/session.rs`, **Details**; test `decode_av1`'s
`screen_content_after_other_sessions`).

**AV1 frame sizes.** A sequence header's `max_frame_width/height` is
only an upper bound (AV1 5.5.1, 5.9.5): the probe reports the first
frame's `UpscaledWidth` × `FrameHeight`, the decoder checks each frame's
size against the capabilities and creates its session at the first frame
(at the sequence maximum when the device decodes that size, else at the
frame's size, recreated larger when a frame does not fit; the frames up
to the next shown key frame are dropped when an inter frame needs the new
session) (`decode/av1.rs`, **Sizes**).

**Errors and limits.** Nothing panics on input. Container: section
`container`'s module docs. Bitstream: values outside the ranges the
specification allows (ids, counts, sizes, exp-Golomb codes longer than
32 bits) are `Invalid`; lists are bounded by the specification's maxima
before allocation. Decode: Vulkan errors other than `ERROR_DEVICE_LOST`
fail the current picture only; device loss fails the decoder (the
player shows the notice with its text).

**Main-thread rules.** Callbacks follow `docs/API.md` section 2 (a
subscriber may drop the player or call into it). No blocking on the main
thread: GPU waits there are sync files on the loop (`EventLoop::add_fd`)
or timeline waits with a zero timeout; the only blocking calls are the
documented test helpers (`Converter::convert_to_pixels`,
`Converter::peak`, `OutputPicture::read_back`) and `WaylandOutputs::new`'s
round trip.

**Secrets**: none in this crate. Logs carry paths and stream parameters,
never pixel data.

## 7. Tests and where their expectations come from

**Shared helpers** (`tests/support/mod.rs`, final; `mod support;` in a
test file): `require_tools`, `skip`, `real_gpu`; `Spec` + `encode` (test
streams with libx264, libx265, libaom-av1, librav1e, libsvtav1 into MP4,
fragmented MP4, Matroska and WebM, 8 or 10 bits, with or without
reordering, HDR10 with known metadata or HLG; cached under
`CARGO_TARGET_TMPDIR/hypertk-video-media`); `probe_packets` and
`probe_stream` (ffprobe), `decode_raw` (ffmpeg's software decoding as
NV12/P010LE frames), `trace_headers` / `parse_trace` (ffmpeg's
`trace_headers`), `first_difference`, `run` (bounded external tools with
an empty environment). `tests/support_selftest.rs` checks them (7 tests).
Test streams are never committed; small hand-made byte fixtures for
malformed input may be (under `tests/fixtures/<prefix>/`).

| agent | plan |
|---|---|
| container | For each container (MP4, fragmented MP4 with `gop(4)`, Matroska, WebM) and each codec: the packet list equals `probe_packets` (count; `pts`, `duration`, `size`, `pos`, keyframe flag; `dts` for MP4 only — ffprobe invents Matroska dts) and `TrackInfo` equals `probe_stream` (time base, size, codec, duration, colour tags, the HDR10 stream's `mdcv`/`clli` and Matroska mastering values); `rewind` and `seek_keyframe` against the keyframe list. Malformed input: every prefix of a valid file, single-byte corruptions at every header byte of a small file, sizes past the parent, 2⁶⁴−1 sizes, nesting beyond `MAX_DEPTH`, huge entry counts with a short box, unknown-size Matroska elements — no panic, no allocation beyond the limits, `Malformed`/`Limit` or a clean end. |
| bitstream | For H.264 (8, 10 bits, with and without B-frames, HDR10), H.265 (8, 10, HDR10), AV1 (libaom with hidden frames, rav1e, SVT-AV1 HDR10): parse the configuration record and every packet with a `Trace` and compare element by element with `trace_headers`' units of the same NAL/OBU (names and values); the derived values (visible size, `max_dpb_frames`, `num_reorder_frames`, RPS lists, `OrderHints`, tile offsets) against values recomputed in the test from the trace and the specification's equations; the std structures' fields against the trace for each owner. Truncated and corrupted units: no panic. |
| decode-core | `decode_device` (harness = false): device creation on lavapipe (no decode queue, empty capabilities, `upload_picture` + `read_back` round trip) and, with `HYPERTK_TEST_REAL_GPU=1`, on the real GPU (capabilities list H.264, H.265, AV1 at 8 and 10 bits as the driver reports; `check` reasons). `decode_h264`: H.264 8-bit (and 10-bit when the device lists High 10; otherwise the `check` reason is asserted), MP4 and Matroska, with and without B-frames, `gop(4)` with a `reset` after packet 4: every frame bit-exact with `decode_raw`, timestamps in output order equal ffprobe's sorted `pts`. Prints `skipped: <reason>` without the real GPU. |
| hevc-av1 | `decode_h265`, `decode_av1` as `decode_h264` for their codecs: H.265 Main and Main 10 (CRA/RASL at a loop: `reset` then the same packets again give the same frames), AV1 8 and 10 bits from libaom (hidden frames, `show_existing_frame`), rav1e and SVT-AV1, MP4, Matroska and WebM; bit-exact with `decode_raw` (libdav1d). As built: H.265 Main in MP4 (reordered, four slices per picture), Matroska (no reordering) and fragmented MP4 (`gop(4)`), Main 10 in MP4 (320×180: a conformance window) and Matroska HDR10 (SEI or container metadata on every frame); the keyframe flags against the container's sync samples; a loop (`reset`, the same packets, the same frames and decode indices); a restart at the last CRA picture after a `reset` gives ffmpeg's frames without that CRA picture's RASL pictures (found from the NAL unit types). AV1: libaom MP4 with hidden frames and `show_existing_frame` (checked in `trace_headers`, and a frame shown after a later-decoded one), libaom Matroska 10-bit and WebM without reordering, rav1e MP4 and Matroska 10-bit, SVT-AV1 fragmented MP4 and WebM HDR10, a loop, and a restart at a key frame (packets before any key frame give no frames). Unit tests (private modules `decode/h265/dpb.rs`, `decode/av1/refs.rs`): POC wrap-around (8-1), the RPS lists (8-5) and their marking, C.5.2 bumping (reorder, latency, DPB fullness), AV1 slot refresh, `show_existing_frame` (once; key frames refresh every slot), DPB slot reuse. On lavapipe: `NoVideoDecode` from both decoders and `create_decoder`. Later additions: AV1 with a sequence maximum beyond the device's sizes (SVT-AV1 switch frames, 16384×8704 for 320×176), frame sizes changing in one session and a session recreated for a larger frame (against libdav1d's frames at their own sizes, `-noautoscale`), libaom screen content decoded 60 times between rounds of H.264 and H.265 sessions; H.265 CTB 32, CTB 16 Main 10, CTB 16 without SAO or without deblocking (all exact) and CTB 16 8-bit with both (luma exact, chroma exact or ffmpeg's `-hwaccel vulkan` frames on the same driver, section 6). |
| player | `player_clock` (start, pause, resume, loop wrap, `instant_of`, frame selection at 24/25/30/60 fps against 60/144 Hz presentation times: each frame shown for the right number of refreshes, none dropped or repeated at the loop seam), `player_hdr` (PQ and HLG curves against BT.2100/BT.2408 anchors: PQ 0.5081 ↔ 100, 0.5807 ↔ 203, 0.7518 ↔ 1000 cd/m² (4 decimals); HLG 0.75 ↔ 203 cd/m² (±0.5) at a 1000 cd/m² display; BT.2390 and the other curves against the equations implemented independently in the test; `choose_path` for every combination; the passthrough description), `player_notice` (mpvbackground's texts and walk), `player_probe` (streams from `tests/support` and broken files: info and notices). `player_convert` (harness = false, lavapipe; real GPU with the variable): `upload_picture` frames with known Y′CbCr values through `convert_to_pixels` against H.273/BT.709/BT.2020 conversions computed in the test (±1 LSB, 10-bit targets without dither), fill modes, dither pattern, tone mapping and passthrough of PQ ramps, peak detection on synthetic frames (block maxima, averages, smoothing, scene reset). `player_playback` (harness = false, real GPU only): a headless `VideoContext` on the real GPU plays test streams into the texture output; frames read back through `Converter` match the decoded frames' conversion; loop and pause timing within one refresh. `rig_player` (`#[ignore]`, the rig): a surface output under a layer window on HyperWM, screenshots with grim show the converted test pattern; HDR passthrough sets the PQ description (checked with the compositor's `hyperctl`-visible state or the protocol objects) when the rig output reports PQ, else tone mapping. |

GPU tests follow `docs/API.md` section 2 (`harness = false`, lavapipe
selected in `main` before any thread, `HYPERTK_TEST_REAL_GPU=1` for the
real GPU, never several GPU test processes at once). Lavapipe has no
video decoding: decode tests print `skipped: no Vulkan video decode
queue` there. Counts come from the `test result:` lines of every binary.

## 8. For hyper-shell (P5, docs/SHELL-P5.md)

- One `VideoContext::new(&app.vulkan(), app.renderer(), &app.event_loop())`
  per process; one `Player` per function (wallpaper, screensaver) and screen
  (P5 pauses screens one by one, as mpvbackground runs one mpv per output)
  with `PlayerOptions { role, hdr, .. }`; `set_source(path)` from `hyper-shell.lua`;
  `set_hdr` on settings changes; `set_paused` for a covering screensaver
  or a fullscreen window; `restart` when the screensaver shows.
- Showing it: either `player.texture()` in a `hypertk::CaptureView` (any
  window, SDR, composited with the shell's content) or, for the
  wallpaper and screensaver windows themselves,
  `player.add_surface_output(&WaylandOutputs::new(..)?, &window.surface()`
  (an `Option`: none before the window is mapped)`,
  SurfaceOutputOptions { display, fill, .. })` per screen with
  `set_geometry` to the window's size and `set_display` from
  `hypertk_svc_wayland::color::OutputColor` (`is_hdr()`): this path does
  HDR passthrough and needs no composition by the shell.
- Embedded (the shell inside HyperWM, docs/EMBEDDED.md section 5.4):
  `player.add_shared_output(hdr_target)` per screen, with
  `set_display_peak` from the screen's PQ colour description
  (`luminances.max`): `HdrSettings::peak_nits` 0 follows it (the shell's
  `hdr-peak-nits` default), any other value is the user's target. Each
  `SharedFrame` names its transfer (`SharedColor`: PQ/BT.2020, gamma 2.2
  for tone-mapped HDR, sRGB for SDR content), its peak after the player's
  own compression (`peak`, `hdr::output_peak`) and the stream's static
  metadata (`hdr`), from which the shell builds the frame's
  `ColorDescription` (luminances max = `peak`; mastering display, MaxCLL
  and MaxFALL limited to `peak`), so that the compositor does not tone map
  the frames again.
- Notices: `player.notice()` / `PlayerEvent::Notice`; the shell draws
  `Notice::title()` and `details()` on black with `notice::TITLE_COLOR`,
  `DETAIL_COLOR`, `TITLE_SIZE`, `DETAIL_SIZE` (fractions of the screen
  height) centred at `notice::position(step)`, `step` advancing every
  `SHIFT_INTERVAL`.
- The shell's probe (SHELL-P5.md section 7): `probe(path)` on a worker
  thread, then `VideoContext::capabilities().check(&info.format)` on the
  main thread, so that "the hardware cannot decode it" stays apart from "not
  a playable video". `ToneMapping::from_mpv_name` maps the settings' ten
  tone-mapping nicks (five fall back to `Auto`). hyper-settings does not probe in fleet 3
  (docs/SETTINGS.md has no video dependency); `probe_with` and
  `StreamInfo::describe()` are there for a later settings page.

## 9. Open points

1. **One device.** The second logical device costs a device's memory
   overhead and cross-device sync files per frame; folding video queues
   into `hyperwm-vulkan`'s context (ARCHITECTURE.md section 18, point 5) is
   a later change that keeps this API.
2. **Colour features.** `hypertk-present` keeps the colour manager's
   supported features private, so `WaylandOutputs` binds
   `wp_color_manager_v1` once more to read them; a public accessor on
   `PresentContext` would remove that binding.
3. **mpv's other tone curves** (`spline`, `bt.2446a`, `st2094-40`,
   `st2094-10`, `mobius`) map to the automatic curve
   (`ToneMapping::from_mpv_name`).
4. **Interlaced and 4:2:2/4:4:4 streams** are reported as unsupported
   (notice), as are H.264 FMO/ASO and AV1 large-scale tiles.
