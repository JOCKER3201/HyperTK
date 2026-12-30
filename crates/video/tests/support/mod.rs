// HyperTK, no upstream counterpart: the shared helpers of hypertk-video's
// integration tests. Architect-owned and final for batch 7
// (docs/api/hypertk-video.md, section 7): the five build agents use them
// as they are (`mod support;`) and put anything else in their own
// `tests/<prefix>_support/`.
//! Test streams made at test time with the system's ffmpeg, and the
//! independent references: ffprobe's packet lists and stream properties,
//! ffmpeg's software decoding as raw frames, ffmpeg's `trace_headers`
//! bitstream filter.
//!
//! ffmpeg and ffprobe are external tools here (GPL/LGPL code is never
//! read or linked): they run with an empty environment (only `PATH`), no
//! standard input, a bound on their run time (killed by PID after it),
//! and write only into `CARGO_TARGET_TMPDIR/hypertk-video-media`. When
//! they are missing, [`require_tools`] prints `skipped: ...` and the test
//! returns.
//!
//! Streams are cached by [`Spec::file_name`] (a deterministic name);
//! concurrent tests encode into a temporary file and rename it into place.

#![allow(dead_code)]

use std::collections::BTreeMap;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::thread;
use std::time::{Duration, Instant};

/// How long one ffmpeg or ffprobe run may take.
pub const TOOL_TIMEOUT: Duration = Duration::from_secs(180);

/// Prints the skip line tests use (`skipped: <reason>`).
pub fn skip(reason: &str) {
    println!("skipped: {reason}");
}

/// Whether the real GPU may be used (`HYPERTK_TEST_REAL_GPU=1` or
/// `HYPERWM_TEST_REAL_GPU=1`).
pub fn real_gpu() -> bool {
    hypertk_render::testing::real_gpu_requested()
}

/// `name` found in the test's `PATH`.
pub fn find_tool(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path)
        .map(|dir| dir.join(name))
        .find(|candidate| candidate.is_file())
}

/// ffmpeg and ffprobe, or `None` after printing why the test is skipped.
pub fn require_tools() -> Option<(PathBuf, PathBuf)> {
    match (find_tool("ffmpeg"), find_tool("ffprobe")) {
        (Some(ffmpeg), Some(ffprobe)) => Some((ffmpeg, ffprobe)),
        _ => {
            skip("ffmpeg and ffprobe are not in PATH");
            None
        }
    }
}

/// Where the test streams go.
pub fn media_dir() -> PathBuf {
    PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("hypertk-video-media")
}

/// The encoder of a test stream.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Encoder {
    /// H.264 (`libx264`; 10 bits: High 10).
    X264,
    /// H.265 (`libx265`; 10 bits: Main 10).
    X265,
    /// AV1 (`libaom-av1`; alt-ref frames, so hidden frames and
    /// `show_existing_frame`, unless [`Spec::no_b_frames`]).
    Aom,
    /// AV1 (`librav1e`).
    Rav1e,
    /// AV1 (`libsvtav1`; the only AV1 encoder that writes HDR metadata
    /// OBUs).
    SvtAv1,
}

impl Encoder {
    /// The ffmpeg encoder name.
    pub fn ffmpeg_name(self) -> &'static str {
        match self {
            Encoder::X264 => "libx264",
            Encoder::X265 => "libx265",
            Encoder::Aom => "libaom-av1",
            Encoder::Rav1e => "librav1e",
            Encoder::SvtAv1 => "libsvtav1",
        }
    }

    /// Whether it encodes AV1.
    pub fn is_av1(self) -> bool {
        matches!(self, Encoder::Aom | Encoder::Rav1e | Encoder::SvtAv1)
    }

    fn short(self) -> &'static str {
        match self {
            Encoder::X264 => "x264",
            Encoder::X265 => "x265",
            Encoder::Aom => "aom",
            Encoder::Rav1e => "rav1e",
            Encoder::SvtAv1 => "svtav1",
        }
    }
}

/// The container of a test stream.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Container {
    /// MP4 with a `moov` and sample tables (`+faststart`: `moov` first).
    Mp4,
    /// Fragmented MP4 (`+frag_keyframe+empty_moov+default_base_moof`):
    /// one fragment per keyframe.
    FragmentedMp4,
    /// Matroska.
    Matroska,
    /// WebM (AV1 only).
    WebM,
}

impl Container {
    fn short(self) -> &'static str {
        match self {
            Container::Mp4 => "mp4",
            Container::FragmentedMp4 => "fmp4",
            Container::Matroska => "mkv",
            Container::WebM => "webm",
        }
    }

    fn extension(self) -> &'static str {
        match self {
            Container::Mp4 | Container::FragmentedMp4 => "mp4",
            Container::Matroska => "mkv",
            Container::WebM => "webm",
        }
    }
}

/// HDR signalling of a test stream (10 bits; BT.2020 primaries and
/// matrix).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum Hdr {
    /// SDR (no colour tags unless [`Spec::arg`] adds them).
    None,
    /// HDR10: PQ, mastering display `G(13250,34500) B(7500,3000)
    /// R(34000,16000) WP(15635,16450) L(10000000,1)` (in H.265 SEI units)
    /// and content light level 1000/400, in the bitstream (SEI or metadata
    /// OBUs; not with libaom or rav1e) and in the container (`mdcv`/`clli`,
    /// Matroska `MasteringMetadata`, `MaxCLL`, `MaxFALL`).
    Pq,
    /// HLG, no static metadata.
    Hlg,
}

/// The mastering display of [`Hdr::Pq`] as the H.265 SEI codes it:
/// `display_primaries_x/y` for green, blue, red, then the white point,
/// then max and min luminance in 0.0001 cd/m².
pub const PQ_MASTERING_SEI: ([u16; 3], [u16; 3], (u16, u16), u32, u32) = (
    [13250, 7500, 34000],
    [34500, 3000, 16000],
    (15635, 16450),
    10_000_000,
    1,
);
/// The content light level of [`Hdr::Pq`]: MaxCLL, MaxFALL.
pub const PQ_CONTENT_LIGHT: (u16, u16) = (1000, 400);

/// What to encode. Built with [`Spec::new`] and the builder methods.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Spec {
    /// The encoder.
    pub encoder: Encoder,
    /// The container.
    pub container: Container,
    /// 8 or 10.
    pub bit_depth: u8,
    /// Width (even).
    pub width: u32,
    /// Height (even).
    pub height: u32,
    /// Frames.
    pub frames: u32,
    /// Frames per second.
    pub rate: u32,
    /// Keyframe interval (`-g`); 0: the encoder's default.
    pub gop: u32,
    /// Reordering (B-frames, AV1 alt-ref frames).
    pub b_frames: bool,
    /// HDR signalling.
    pub hdr: Hdr,
    /// Extra ffmpeg output arguments (before the output file).
    pub extra: Vec<String>,
}

impl Spec {
    /// 256×144 (H.265 decoders often need 144 lines at least), 12 frames
    /// at 25 fps, 8 bits, encoder-default keyframes, reordering on, SDR.
    pub fn new(encoder: Encoder, container: Container) -> Spec {
        Spec {
            encoder,
            container,
            bit_depth: 8,
            width: 256,
            height: 144,
            frames: 12,
            rate: 25,
            gop: 0,
            b_frames: true,
            hdr: Hdr::None,
            extra: Vec::new(),
        }
    }

    /// Bit depth (8 or 10).
    pub fn bits(mut self, bit_depth: u8) -> Spec {
        self.bit_depth = bit_depth;
        self
    }

    /// Size.
    pub fn size(mut self, width: u32, height: u32) -> Spec {
        self.width = width;
        self.height = height;
        self
    }

    /// Frame count.
    pub fn frames(mut self, frames: u32) -> Spec {
        self.frames = frames;
        self
    }

    /// Frame rate.
    pub fn rate(mut self, rate: u32) -> Spec {
        self.rate = rate;
        self
    }

    /// Keyframe interval.
    pub fn gop(mut self, gop: u32) -> Spec {
        self.gop = gop;
        self
    }

    /// No reordering: `-bf 0` (x264), `bframes=0` (x265),
    /// `-lag-in-frames 0` (libaom), `low_latency=true` (rav1e),
    /// `pred-struct=1` (SVT-AV1 low delay).
    pub fn no_b_frames(mut self) -> Spec {
        self.b_frames = false;
        self
    }

    /// HDR signalling (forces 10 bits).
    pub fn hdr(mut self, hdr: Hdr) -> Spec {
        self.hdr = hdr;
        if hdr != Hdr::None {
            self.bit_depth = 10;
        }
        self
    }

    /// One extra ffmpeg output argument.
    pub fn arg(mut self, arg: &str) -> Spec {
        self.extra.push(arg.to_owned());
        self
    }

    /// The cache file name: every field in it, the extra arguments hashed.
    pub fn file_name(&self) -> String {
        let extra = if self.extra.is_empty() {
            String::new()
        } else {
            // FNV-1a over the arguments: stable across runs and toolchains.
            let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
            for byte in self.extra.join("\u{1}").bytes() {
                hash ^= u64::from(byte);
                hash = hash.wrapping_mul(0x0100_0000_01b3);
            }
            format!("-x{hash:016x}")
        };
        format!(
            "{}-{}-{}bit-{}x{}-{}f-{}fps-g{}-{}-{}{}.{}",
            self.encoder.short(),
            self.container.short(),
            self.bit_depth,
            self.width,
            self.height,
            self.frames,
            self.rate,
            self.gop,
            if self.b_frames {
                "reorder"
            } else {
                "noreorder"
            },
            match self.hdr {
                Hdr::None => "sdr",
                Hdr::Pq => "pq",
                Hdr::Hlg => "hlg",
            },
            extra,
            self.container.extension(),
        )
    }
}

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

/// A unique temporary path next to `target`.
fn temp_path(target: &Path) -> PathBuf {
    let n = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let name = target
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    target.with_file_name(format!(".{name}.{}.{n}.tmp", std::process::id()))
}

/// Runs `command` with an empty environment except `PATH`, no standard
/// input, both outputs collected, killed after [`TOOL_TIMEOUT`]. Returns
/// stdout and stderr; a non-zero exit is an error carrying stderr.
pub fn run(mut command: Command) -> Result<(Vec<u8>, Vec<u8>), String> {
    command.env_clear();
    if let Some(path) = std::env::var_os("PATH") {
        command.env("PATH", path);
    }
    command
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    let description = format!("{command:?}");
    let mut child: Child = command.spawn().map_err(|e| format!("{description}: {e}"))?;
    let mut stdout = child.stdout.take().expect("piped stdout");
    let mut stderr = child.stderr.take().expect("piped stderr");
    let out_reader = thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = stdout.read_to_end(&mut buffer);
        buffer
    });
    let err_reader = thread::spawn(move || {
        let mut buffer = Vec::new();
        let _ = stderr.read_to_end(&mut buffer);
        buffer
    });
    let deadline = Instant::now() + TOOL_TIMEOUT;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break Ok(status),
            Ok(None) if Instant::now() >= deadline => {
                // Our own child, by its PID.
                let _ = child.kill();
                let _ = child.wait();
                break Err(format!("{description}: killed after {TOOL_TIMEOUT:?}"));
            }
            Ok(None) => thread::sleep(Duration::from_millis(10)),
            Err(e) => break Err(format!("{description}: {e}")),
        }
    };
    let out = out_reader.join().unwrap_or_default();
    let err = err_reader.join().unwrap_or_default();
    let status = status?;
    if !status.success() {
        return Err(format!(
            "{description}: {status}\n{}",
            String::from_utf8_lossy(&err)
        ));
    }
    Ok((out, err))
}

fn ffmpeg_command(ffmpeg: &Path) -> Command {
    let mut command = Command::new(ffmpeg);
    command.args(["-nostdin", "-hide_banner", "-loglevel", "error", "-y"]);
    command
}

fn pixel_format(bit_depth: u8) -> &'static str {
    if bit_depth > 8 {
        "yuv420p10le"
    } else {
        "yuv420p"
    }
}

/// The HDR10 intermediate every [`Hdr`] stream is transcoded from (x265
/// with the SEI messages; ffmpeg then carries the metadata into the
/// target's encoder and container as side data).
fn hdr_intermediate(ffmpeg: &Path, spec: &Spec) -> Result<PathBuf, String> {
    let dir = media_dir();
    let tag = match spec.hdr {
        Hdr::Pq => "pq",
        Hdr::Hlg => "hlg",
        Hdr::None => unreachable!("an SDR stream has no intermediate"),
    };
    let target = dir.join(format!(
        "intermediate-{tag}-{}x{}-{}f-{}fps.mkv",
        spec.width, spec.height, spec.frames, spec.rate
    ));
    if target.is_file() {
        return Ok(target);
    }
    let params = match spec.hdr {
        Hdr::Pq => {
            "log-level=error:hdr10=1:colorprim=bt2020:transfer=smpte2084:colormatrix=bt2020nc:\
             master-display=G(13250,34500)B(7500,3000)R(34000,16000)WP(15635,16450)L(10000000,1):\
             max-cll=1000,400"
        }
        _ => "log-level=error:colorprim=bt2020:transfer=arib-std-b67:colormatrix=bt2020nc",
    };
    let temp = temp_path(&target);
    let mut command = ffmpeg_command(ffmpeg);
    command
        .args(["-f", "lavfi", "-i"])
        .arg(format!(
            "testsrc2=size={}x{}:rate={}",
            spec.width, spec.height, spec.rate
        ))
        .args(["-frames:v", &spec.frames.to_string()])
        .args([
            "-pix_fmt",
            "yuv420p10le",
            "-c:v",
            "libx265",
            "-x265-params",
            params,
        ])
        .args(["-f", "matroska"])
        .arg(&temp);
    run(command)?;
    std::fs::rename(&temp, &target).map_err(|e| format!("{}: {e}", target.display()))?;
    Ok(target)
}

/// Encodes `spec` (or returns the cached file). Errors: the encoder is
/// missing from ffmpeg, the combination is impossible (H.264/H.265 in
/// WebM), or ffmpeg failed (its stderr in the message).
pub fn encode(spec: &Spec) -> Result<PathBuf, String> {
    let ffmpeg = find_tool("ffmpeg").ok_or("ffmpeg is not in PATH")?;
    if spec.container == Container::WebM && !spec.encoder.is_av1() {
        return Err(format!("{:?} cannot go into WebM", spec.encoder));
    }
    let dir = media_dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let target = dir.join(spec.file_name());
    if target.is_file() {
        return Ok(target);
    }

    let mut command = ffmpeg_command(&ffmpeg);
    match spec.hdr {
        Hdr::None => {
            command.args(["-f", "lavfi", "-i"]).arg(format!(
                "testsrc2=size={}x{}:rate={}",
                spec.width, spec.height, spec.rate
            ));
        }
        _ => {
            let intermediate = hdr_intermediate(&ffmpeg, spec)?;
            command.arg("-i").arg(intermediate);
        }
    }
    command
        .args(["-map", "0:v:0", "-frames:v", &spec.frames.to_string()])
        .args(["-pix_fmt", pixel_format(spec.bit_depth)])
        .args(["-c:v", spec.encoder.ffmpeg_name()]);
    match spec.encoder {
        Encoder::X264 => {
            command.args([
                "-preset",
                "fast",
                "-bf",
                if spec.b_frames { "2" } else { "0" },
            ]);
        }
        Encoder::X265 => {
            let bframes = if spec.b_frames {
                "bframes=3"
            } else {
                "bframes=0"
            };
            command.args(["-preset", "fast", "-x265-params"]);
            command.arg(format!("log-level=error:{bframes}"));
        }
        Encoder::Aom => {
            command.args(["-cpu-used", "8", "-row-mt", "1"]);
            if !spec.b_frames {
                command.args(["-lag-in-frames", "0"]);
            }
        }
        Encoder::Rav1e => {
            command.args(["-speed", "10"]);
            if !spec.b_frames {
                command.args(["-rav1e-params", "low_latency=true"]);
            }
        }
        Encoder::SvtAv1 => {
            command.args(["-preset", "12"]);
            if !spec.b_frames {
                command.args(["-svtav1-params", "pred-struct=1"]);
            }
        }
    }
    if spec.gop > 0 {
        command.args(["-g", &spec.gop.to_string()]);
    }
    match spec.hdr {
        Hdr::None => {}
        Hdr::Pq => {
            command.args([
                "-color_primaries",
                "bt2020",
                "-color_trc",
                "smpte2084",
                "-colorspace",
                "bt2020nc",
            ]);
        }
        Hdr::Hlg => {
            command.args([
                "-color_primaries",
                "bt2020",
                "-color_trc",
                "arib-std-b67",
                "-colorspace",
                "bt2020nc",
            ]);
        }
    }
    command.args(&spec.extra);
    match spec.container {
        Container::Mp4 => {
            command.args(["-movflags", "+faststart", "-f", "mp4"]);
        }
        Container::FragmentedMp4 => {
            command.args([
                "-movflags",
                "+frag_keyframe+empty_moov+default_base_moof",
                "-f",
                "mp4",
            ]);
        }
        Container::Matroska => {
            command.args(["-f", "matroska"]);
        }
        Container::WebM => {
            command.args(["-f", "webm"]);
        }
    }
    let temp = temp_path(&target);
    command.arg(&temp);
    if let Err(e) = run(command) {
        let _ = std::fs::remove_file(&temp);
        return Err(e);
    }
    std::fs::rename(&temp, &target).map_err(|e| format!("{}: {e}", target.display()))?;
    Ok(target)
}

/// One packet as ffprobe lists it (`-show_packets` of the first video
/// stream).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct ProbePacket {
    /// `pts` (`None` for N/A).
    pub pts: Option<i64>,
    /// `dts`.
    pub dts: Option<i64>,
    /// `duration`.
    pub duration: Option<i64>,
    /// `size`.
    pub size: u64,
    /// `pos`.
    pub pos: Option<u64>,
    /// `flags` contains `K`.
    pub keyframe: bool,
}

fn optional<T: std::str::FromStr>(value: &str) -> Option<T> {
    if value == "N/A" {
        None
    } else {
        value.parse().ok()
    }
}

/// ffprobe's packet list of the first video stream, in file (decode)
/// order.
pub fn probe_packets(path: &Path) -> Result<Vec<ProbePacket>, String> {
    let ffprobe = find_tool("ffprobe").ok_or("ffprobe is not in PATH")?;
    let mut command = Command::new(ffprobe);
    command
        .args(["-v", "error", "-select_streams", "v:0", "-show_packets"])
        .args(["-show_entries", "packet=pts,dts,duration,size,pos,flags"])
        .args(["-of", "compact"])
        .arg(path);
    let (out, _) = run(command)?;
    let text = String::from_utf8_lossy(&out);
    let mut packets = Vec::new();
    for line in text.lines() {
        let Some(fields) = line.strip_prefix("packet|") else {
            continue;
        };
        let mut packet = ProbePacket {
            pts: None,
            dts: None,
            duration: None,
            size: 0,
            pos: None,
            keyframe: false,
        };
        for field in fields.split('|') {
            let Some((key, value)) = field.split_once('=') else {
                continue;
            };
            match key {
                "pts" => packet.pts = optional(value),
                "dts" => packet.dts = optional(value),
                "duration" => packet.duration = optional(value),
                "size" => packet.size = value.parse().unwrap_or(0),
                "pos" => packet.pos = optional(value),
                "flags" => packet.keyframe = value.contains('K'),
                _ => {}
            }
        }
        packets.push(packet);
    }
    Ok(packets)
}

/// The first video stream's properties as ffprobe prints them
/// (`-show_streams -of flat`), keys without the `streams.stream.0.`
/// prefix (`width`, `time_base`, `color_transfer`,
/// `side_data_list.side_data.0.max_luminance`, ...), values unquoted.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct ProbeStream {
    /// Key → value.
    pub values: BTreeMap<String, String>,
}

impl ProbeStream {
    /// A value.
    pub fn get(&self, key: &str) -> Option<&str> {
        self.values.get(key).map(String::as_str)
    }

    /// A value parsed as an integer.
    pub fn int(&self, key: &str) -> Option<i64> {
        self.get(key).and_then(|v| v.parse().ok())
    }

    /// `time_base` as `(num, den)`.
    pub fn time_base(&self) -> Option<(u32, u32)> {
        let (num, den) = self.get("time_base")?.split_once('/')?;
        Some((num.parse().ok()?, den.parse().ok()?))
    }

    /// A side data value by its key (`max_content`, `max_luminance`,
    /// `red_x`, ...) in any side data entry.
    pub fn side_data(&self, key: &str) -> Option<&str> {
        self.values
            .iter()
            .find(|(k, _)| k.starts_with("side_data_list.") && k.rsplit('.').next() == Some(key))
            .map(|(_, v)| v.as_str())
    }
}

/// The first video stream's properties.
pub fn probe_stream(path: &Path) -> Result<ProbeStream, String> {
    let ffprobe = find_tool("ffprobe").ok_or("ffprobe is not in PATH")?;
    let mut command = Command::new(ffprobe);
    command
        .args(["-v", "error", "-select_streams", "v:0", "-show_streams"])
        .args(["-of", "flat"])
        .arg(path);
    let (out, _) = run(command)?;
    let text = String::from_utf8_lossy(&out);
    let mut stream = ProbeStream::default();
    for line in text.lines() {
        let Some(rest) = line.strip_prefix("streams.stream.0.") else {
            continue;
        };
        let Some((key, value)) = rest.split_once('=') else {
            continue;
        };
        let value = value
            .strip_prefix('"')
            .and_then(|v| v.strip_suffix('"'))
            .unwrap_or(value);
        stream.values.insert(key.to_owned(), value.to_owned());
    }
    Ok(stream)
}

/// ffmpeg's software decoding of the first video stream: every frame in
/// output order (`-fps_mode passthrough`), as raw `nv12` (8 bits) or
/// `p010le` (10 bits) — the packing of `decode::PlanarFrame::to_bytes`.
/// AV1 is decoded with libdav1d. The frame size follows from ffprobe's
/// (cropped) width and height.
pub fn decode_raw(path: &Path, bit_depth: u8) -> Result<Vec<Vec<u8>>, String> {
    let ffmpeg = find_tool("ffmpeg").ok_or("ffmpeg is not in PATH")?;
    let stream = probe_stream(path)?;
    let width = stream.int("width").ok_or("no width")? as usize;
    let height = stream.int("height").ok_or("no height")? as usize;
    let sample = if bit_depth > 8 { 2 } else { 1 };
    let frame_size = (width * height + 2 * width.div_ceil(2) * height.div_ceil(2)) * sample;
    let mut command = Command::new(ffmpeg);
    command.args(["-nostdin", "-hide_banner", "-loglevel", "error"]);
    if stream.get("codec_name") == Some("av1") {
        command.args(["-c:v", "libdav1d"]);
    }
    command
        .arg("-i")
        .arg(path)
        .args([
            "-map",
            "0:v:0",
            "-fps_mode",
            "passthrough",
            "-f",
            "rawvideo",
        ])
        .args(["-pix_fmt", if bit_depth > 8 { "p010le" } else { "nv12" }])
        .arg("-");
    let (out, _) = run(command)?;
    if frame_size == 0 || out.len() % frame_size != 0 {
        return Err(format!(
            "{} bytes of raw video are not whole {width}×{height} frames",
            out.len()
        ));
    }
    Ok(out.chunks(frame_size).map(<[u8]>::to_vec).collect())
}

/// One unit of ffmpeg's `trace_headers` output: a title line ("Sequence
/// Parameter Set", "Slice Header", "Frame Header", "Packet: 1457 bytes,
/// key frame, pts 0, dts -512.", "Extradata", ...) and the syntax
/// elements under it.
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct TraceUnit {
    /// The title line.
    pub title: String,
    /// `(name, value)` in bitstream order (names as ffmpeg prints them:
    /// `offset_for_ref_frame[0]`).
    pub fields: Vec<(String, i64)>,
}

impl TraceUnit {
    /// The first value of `name`.
    pub fn get(&self, name: &str) -> Option<i64> {
        self.fields.iter().find(|(n, _)| n == name).map(|&(_, v)| v)
    }

    /// Every value of `name`, in order.
    pub fn all(&self, name: &str) -> Vec<i64> {
        self.fields
            .iter()
            .filter(|(n, _)| n == name)
            .map(|&(_, v)| v)
            .collect()
    }
}

/// Parses `trace_headers` lines (`[trace_headers @ 0x…] <bit position>
/// <name> <bits> = <value>` for elements; anything else after the prefix
/// starts a new unit, except notes that start with a number but carry no
/// value).
pub fn parse_trace(text: &str) -> Vec<TraceUnit> {
    let mut units: Vec<TraceUnit> = Vec::new();
    for line in text.lines() {
        let Some(start) = line.find("[trace_headers @ ") else {
            continue;
        };
        let rest = &line[start..];
        let Some(close) = rest.find("] ") else {
            continue;
        };
        let body = rest[close + 2..].trim_end();
        let first = body.split_whitespace().next().unwrap_or("");
        let numbered = !first.is_empty() && first.bytes().all(|b| b.is_ascii_digit());
        if numbered {
            let Some((left, value)) = body.rsplit_once(" = ") else {
                continue; // A note such as "4 bytes left at end of AVCC header."
            };
            let Ok(value) = value.trim().parse::<i64>() else {
                continue;
            };
            let mut tokens = left.split_whitespace();
            let _position = tokens.next();
            let Some(name) = tokens.next() else {
                continue;
            };
            if units.is_empty() {
                units.push(TraceUnit::default());
            }
            let unit = units.last_mut().expect("a unit exists");
            unit.fields.push((name.to_owned(), value));
        } else {
            units.push(TraceUnit {
                title: body.to_owned(),
                fields: Vec::new(),
            });
        }
    }
    units
}

/// ffmpeg's `trace_headers` of the first video stream (the codec
/// configuration as "Extradata", then every packet).
pub fn trace_headers(path: &Path) -> Result<Vec<TraceUnit>, String> {
    let ffmpeg = find_tool("ffmpeg").ok_or("ffmpeg is not in PATH")?;
    let mut command = Command::new(ffmpeg);
    command
        .args(["-nostdin", "-hide_banner", "-loglevel", "info", "-i"])
        .arg(path)
        .args(["-map", "0:v:0", "-c:v", "copy", "-bsf:v", "trace_headers"])
        .args(["-f", "null", "-"]);
    let (_, err) = run(command)?;
    Ok(parse_trace(&String::from_utf8_lossy(&err)))
}

/// The first differing byte of two buffers (a length difference counts at
/// the shorter length).
pub fn first_difference(a: &[u8], b: &[u8]) -> Option<usize> {
    a.iter()
        .zip(b)
        .position(|(x, y)| x != y)
        .or_else(|| (a.len() != b.len()).then(|| a.len().min(b.len())))
}
