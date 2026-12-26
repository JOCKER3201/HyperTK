// HyperTK, no upstream counterpart.
//! Presentation of Vulkan images on Wayland surfaces: dmabuf with explicit
//! sync, implicit sync, `wl_shm` fallback.
//!
//! HyperTK, no upstream counterpart (this file). The surface logic is a
//! port of Mesa's `src/vulkan/wsi/wsi_common_wayland.c` and
//! `wsi_common_drm.c` (MIT) onto `hypertk-wayland-client`; those files
//! (`context.rs`, `surface.rs`, `feedback.rs`, `shm.rs`) carry their origin
//! headers. The public interface is fixed in docs/API.md,
//! section 9.
//!
//! Flow: [`PresentContext::new`] binds the globals and reads the default
//! dmabuf feedback (the compositor's main device, formats and modifiers);
//! the caller creates the Vulkan context for
//! [`PresentContext::vulkan_options`]; a [`PresentSurface`] keeps a ring of
//! dmabuf images wrapped in `wl_buffer`s; [`PresentSurface::acquire`] gives a
//! free [`Frame`], the renderer draws into `frame.image` and signals
//! `frame.render_done`, [`PresentSurface::present`] attaches, damages, syncs
//! and commits. `!Send`.

#![deny(unsafe_op_in_unsafe_fn)]

mod context;
mod feedback;
mod shm;
mod surface;

pub use context::PresentContext;
pub use surface::PresentSurface;

use std::cell::Cell;
use std::fmt;
use std::io;
use std::rc::Rc;
use std::time::Duration;

use hypertk_protocols::BindError;
use hypertk_vk::{Image, vk};

/// An error of presentation.
#[derive(Debug)]
pub enum Error {
    /// A system call or the Wayland connection failed.
    Io(io::Error),
    /// A Vulkan error.
    Vulkan(hypertk_vk::Error),
    /// A required global is missing (`wl_compositor`; `wl_shm` when there is
    /// no dmabuf).
    Bind(BindError),
    /// The compositor and the device share no usable format and modifier.
    NoFormat,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Error::Io(e) => write!(f, "{e}"),
            Error::Vulkan(e) => write!(f, "{e}"),
            Error::Bind(e) => write!(f, "{e}"),
            Error::NoFormat => write!(
                f,
                "the compositor and the Vulkan device share no buffer format"
            ),
        }
    }
}

impl std::error::Error for Error {}

impl From<io::Error> for Error {
    fn from(e: io::Error) -> Error {
        Error::Io(e)
    }
}

impl From<hypertk_vk::Error> for Error {
    fn from(e: hypertk_vk::Error) -> Error {
        Error::Vulkan(e)
    }
}

impl From<BindError> for Error {
    fn from(e: BindError) -> Error {
        Error::Bind(e)
    }
}

/// What the compositor offers.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct Capabilities {
    /// `zwp_linux_dmabuf_v1` v4+ with feedback.
    pub dmabuf: bool,
    /// `wp_linux_drm_syncobj_manager_v1`.
    pub explicit_sync: bool,
    /// `wp_presentation`.
    pub presentation_time: bool,
    /// `wp_viewporter`.
    pub viewporter: bool,
    /// `wp_fractional_scale_manager_v1`.
    pub fractional_scale: bool,
    /// `wp_fifo_manager_v1`.
    pub fifo: bool,
    /// `wp_commit_timing_manager_v1`.
    pub commit_timing: bool,
    /// `wp_color_manager_v1`.
    pub color_management: bool,
    /// `wp_single_pixel_buffer_manager_v1`.
    pub single_pixel_buffer: bool,
    /// `wl_shm`.
    pub shm: bool,
}

/// One format and modifier the compositor accepts (from a feedback tranche).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct DmabufFormat {
    /// DRM fourcc.
    pub fourcc: u32,
    /// Modifier.
    pub modifier: u64,
    /// From a scanout tranche.
    pub scanout: bool,
}

/// How a surface's buffers are synchronised.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum SyncMode {
    /// DRM syncobj timelines (`wp_linux_drm_syncobj_surface_v1`).
    Explicit,
    /// A sync file imported into the dmabuf (`DMA_BUF_IOCTL_IMPORT_SYNC_FILE`).
    Implicit,
    /// The CPU waits for the render before committing.
    FenceWait,
    /// `wl_shm` buffers filled from a host-visible image.
    Shm,
}

/// The transfer function of an image description.
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum TransferFunction {
    /// sRGB (the interface default).
    Srgb,
    /// SMPTE ST 2084 (PQ).
    Pq,
    /// ARIB STD-B67 (HLG).
    Hlg,
    /// Linear (half-float buffers).
    Linear,
}

/// The colour description of a surface's content (`wp_color_manager_v1`
/// parametric image description).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ImageDescription {
    /// Transfer function.
    pub transfer: TransferFunction,
    /// BT.2020 primaries (else sRGB/BT.709).
    pub bt2020: bool,
    /// Minimum luminance in cd/m² (`set_luminances` min).
    pub min_luminance: f32,
    /// Maximum luminance in cd/m² (`set_luminances` max).
    pub max_luminance: f32,
    /// Reference white in cd/m² (`set_luminances` reference, 203 for HDR video).
    pub reference_luminance: f32,
}

impl Default for ImageDescription {
    fn default() -> Self {
        ImageDescription {
            transfer: TransferFunction::Srgb,
            bt2020: false,
            min_luminance: 0.2,
            max_luminance: 80.0,
            reference_luminance: 80.0,
        }
    }
}

/// How a surface presents.
#[derive(Clone, PartialEq, Debug)]
pub struct SurfaceOptions {
    /// DRM fourccs in order of preference (the first one the compositor and
    /// device share wins).
    pub formats: Vec<u32>,
    /// Buffers in the ring (Mesa's default: 3; at least 2).
    pub buffer_count: u32,
    /// Use `wl_shm` even when dmabuf works (tests, pixman compositors).
    pub force_shm: bool,
    /// The content's colour description; `None`: no description is set
    /// (sRGB).
    pub image_description: Option<ImageDescription>,
}

impl Default for SurfaceOptions {
    fn default() -> Self {
        SurfaceOptions {
            formats: vec![
                hypertk_vk::format::fourcc::ARGB8888,
                hypertk_vk::format::fourcc::ABGR8888,
            ],
            buffer_count: 3,
            force_shm: false,
            image_description: None,
        }
    }
}

/// A preferred scale in 120ths (`wp_fractional_scale_v1`; integer scales
/// from `wl_surface.preferred_buffer_scale` × 120).
#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Debug)]
pub struct Scale(pub u32);

impl Scale {
    /// Scale 1.
    pub const ONE: Scale = Scale(120);

    /// As a factor.
    pub fn factor(self) -> f64 {
        f64::from(self.0) / 120.0
    }

    /// `round(logical × scale)`, the buffer size for a logical size.
    pub fn apply(self, logical: u32) -> u32 {
        ((u64::from(logical) * u64::from(self.0) + 60) / 120) as u32
    }
}

/// Feedback for a presented frame (`wp_presentation_feedback`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct Presented {
    /// When it was shown (the presentation clock, normally `CLOCK_MONOTONIC`).
    pub time: Duration,
    /// The output's refresh period, if known.
    pub refresh: Option<Duration>,
    /// The output's vblank counter.
    pub sequence: u64,
    /// `wp_presentation_feedback.kind` bits (vsync, hw clock, zero copy, ...).
    pub flags: u32,
}

/// When to draw the next frame (a frame callback arrived).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub struct FrameTiming {
    /// The callback's timestamp (`CLOCK_MONOTONIC`, millisecond resolution).
    pub callback_time: Duration,
    /// Feedback of the last presented frame, when `wp_presentation` exists.
    pub last_presented: Option<Presented>,
    /// The expected presentation time of the frame drawn now (last
    /// presentation + refresh; animations step to it).
    pub target_time: Duration,
}

/// A buffer ready to be drawn into. Give it back with
/// [`PresentSurface::present`]; dropping it unpresented frees the buffer.
pub struct Frame {
    /// The image (colour attachment; dmabuf or host-visible for `wl_shm`).
    pub image: Rc<Image>,
    /// Frames since this buffer was last presented: 0 = undefined content
    /// (repaint everything), n = the content of n frames ago.
    pub age: u32,
    /// The layout the image is in (`UNDEFINED` when `age` is 0).
    pub old_layout: vk::ImageLayout,
    /// The layout `present` expects (`GENERAL`).
    pub final_layout: vk::ImageLayout,
    /// Whether the renderer must transfer ownership to the foreign queue
    /// family (dmabufs).
    pub foreign: bool,
    /// The binary semaphore the renderer must signal when done (exported as
    /// a sync file for explicit and implicit sync).
    pub render_done: vk::Semaphore,
    /// A binary semaphore the renderer must wait for before writing (at
    /// `COLOR_ATTACHMENT_OUTPUT`): with implicit sync, the dmabuf's pending
    /// read fences imported as a sync file (Mesa's
    /// `DMA_BUF_IOCTL_EXPORT_SYNC_FILE` path); `None` otherwise.
    pub acquire_wait: Option<vk::Semaphore>,
    /// Buffer pixels per logical pixel.
    pub scale: f64,
    /// Buffer size in pixels.
    pub size: (u32, u32),
    pub(crate) index: usize,
    /// The ring allocation the frame belongs to.
    pub(crate) generation: u64,
    /// The buffer's "acquired" flag, cleared when the frame is dropped.
    pub(crate) acquired: Option<Rc<Cell<bool>>>,
}

impl Drop for Frame {
    /// A frame dropped without [`PresentSurface::present`] (a failed render)
    /// gives its buffer back to the ring; the render that signals
    /// `render_done` must then not have been submitted.
    fn drop(&mut self) {
        if let Some(acquired) = self.acquired.take() {
            acquired.set(false);
        }
    }
}
