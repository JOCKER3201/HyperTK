// Ported from mpvbackground 0.0.1 (MIT):
//   crates/daemon/src/notice.rs
// See LICENSES/MIT-mpvbackground.txt.
//
// PORT: the notice is data for the shell to draw with its own text items
// PORT: (no ASS events, no libass); sizes are fractions of the screen height
// PORT: (mpvbackground's ASS sizes on its 720-line canvas); the "no video"
// PORT: detail names the shell's settings instead of mpvbackground.
// Owner: video-player.
//! What a wallpaper or screensaver shows instead of a video, and why: a
//! short dim notice on black, moving to another place every
//! [`SHIFT_INTERVAL`] so that no part of an OLED panel keeps the same
//! picture. The player reports it ([`crate::player::Player::notice`]); the
//! shell draws it in the window under the video (the subsurface output is
//! unmapped while a notice is shown, the scene texture has no frame).

use std::path::{Path, PathBuf};
use std::time::Duration;

/// How often a shown notice moves.
pub const SHIFT_INTERVAL: Duration = Duration::from_secs(60);

/// Where the notice's centre goes, as fractions of the screen's width and
/// height (mpvbackground's walk); [`position`] takes them in turn.
pub const POSITIONS: [(f64, f64); 9] = [
    (0.50, 0.50),
    (0.42, 0.38),
    (0.58, 0.62),
    (0.40, 0.60),
    (0.60, 0.40),
    (0.45, 0.66),
    (0.55, 0.34),
    (0.38, 0.50),
    (0.62, 0.50),
];

/// The title's colour: a dim grey (mpvbackground's ASS `&HB0B0B0&`).
pub const TITLE_COLOR: (u8, u8, u8) = (0xB0, 0xB0, 0xB0);
/// The colour of the lines under the title (`&H787878&`).
pub const DETAIL_COLOR: (u8, u8, u8) = (0x78, 0x78, 0x78);
/// The title's text size as a fraction of the screen height (34 of 720).
pub const TITLE_SIZE: f64 = 34.0 / 720.0;
/// The detail lines' text size as a fraction of the screen height (22 of
/// 720).
pub const DETAIL_SIZE: f64 = 22.0 / 720.0;
/// Longest path shown in full, in characters.
pub const MAX_PATH_CHARS: usize = 64;

/// Which function plays the video.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Role {
    /// The wallpaper.
    #[default]
    Wallpaper,
    /// The screensaver.
    Screensaver,
}

impl Role {
    /// "wallpaper" or "screensaver".
    pub fn label(self) -> &'static str {
        match self {
            Role::Wallpaper => "wallpaper",
            Role::Screensaver => "screensaver",
        }
    }
}

/// Why there is no video to show.
#[derive(Clone, PartialEq, Eq, Debug)]
pub enum Notice {
    /// No video is set for this function.
    NoVideo(Role),
    /// The file does not exist (or is not a file).
    NotFound(PathBuf),
    /// The file is not a video that plays with hardware decoding: an unknown
    /// format, no video track, or a codec, profile or size the graphics
    /// hardware cannot decode. `reason` says which (`ContainerError`'s
    /// text, `DecodeCapabilities::check`'s reason, ...).
    Unsupported {
        /// The file.
        path: PathBuf,
        /// Why.
        reason: String,
    },
}

impl Notice {
    /// "No video selected", "Video file not found", "Video format not
    /// supported".
    pub fn title(&self) -> &'static str {
        match self {
            Notice::NoVideo(_) => "No video selected",
            Notice::NotFound(_) => "Video file not found",
            Notice::Unsupported { .. } => "Video format not supported",
        }
    }

    /// The lines under the title: "Choose a video in the <role> settings."
    /// for no video; the shortened path ([`short_path`]) for a missing
    /// file; the shortened path and the reason for an unsupported one.
    pub fn details(&self) -> Vec<String> {
        match self {
            Notice::NoVideo(role) => {
                vec![format!("Choose a video in the {} settings.", role.label())]
            }
            Notice::NotFound(path) => vec![short_path(path)],
            Notice::Unsupported { path, reason } => vec![short_path(path), reason.clone()],
        }
    }

    /// One line for the log: the title, then the path (and the reason) in
    /// parentheses, e.g. `Video file not found (/videos/a.mp4)`, `Video
    /// format not supported (/videos/a.mkv: the graphics hardware cannot
    /// decode AV1 Main at 10 bits)`.
    pub fn describe(&self) -> String {
        match self {
            Notice::NoVideo(_) => self.title().to_owned(),
            Notice::NotFound(path) => format!("{} ({})", self.title(), path.display()),
            Notice::Unsupported { path, reason } => {
                format!("{} ({}: {reason})", self.title(), path.display())
            }
        }
    }
}

/// The centre of the notice at `step` (wrapping through [`POSITIONS`]).
pub fn position(step: u32) -> (f64, f64) {
    POSITIONS[step as usize % POSITIONS.len()]
}

/// A path that fits one line: longer than [`MAX_PATH_CHARS`] characters
/// it keeps its start and its last two thirds (the file name) with "…" in
/// between, [`MAX_PATH_CHARS`] characters in all.
pub fn short_path(path: &Path) -> String {
    let text = path.display().to_string();
    let chars: Vec<char> = text.chars().collect();
    if chars.len() <= MAX_PATH_CHARS {
        return text;
    }
    let tail = MAX_PATH_CHARS * 2 / 3;
    let head = MAX_PATH_CHARS - tail - 1;
    let start: String = chars[..head].iter().collect();
    let end: String = chars[chars.len() - tail..].iter().collect();
    format!("{start}…{end}")
}
