// HyperTK, no upstream counterpart.
//! DRM formats and modifiers of presented buffers, their `wl_shm` codes, and
//! the render node explicit sync runs on.
//!
//! The format and modifier values and the syncobj ioctl are the kernel's
//! user-space interface (`include/uapi/drm/drm_fourcc.h` and `drm.h`, MIT),
//! restated here. The Vulkan core (`hyperwm_vulkan`) has the format table,
//! the syncobj timelines and the device numbers; this module adds what
//! presentation needs on top: the constants by name, a render node opened
//! from a primary node, and arming an eventfd the event loop already
//! watches.

use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd, OwnedFd};
use std::path::{Path, PathBuf};

use hyperwm_vulkan::{DrmNode, DrmSyncobjTimeline, SyncobjSupport};
use rustix::ioctl::{Opcode, Updater, ioctl, opcode};

/// `DRM_FORMAT_MOD_LINEAR`.
pub const DRM_FORMAT_MOD_LINEAR: u64 = 0;
/// `DRM_FORMAT_MOD_INVALID`.
pub const DRM_FORMAT_MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;

/// `fourcc_code(a, b, c, d)`.
pub const fn fourcc_code(a: u8, b: u8, c: u8, d: u8) -> u32 {
    (a as u32) | ((b as u32) << 8) | ((c as u32) << 16) | ((d as u32) << 24)
}

/// The DRM formats of presented buffers (`DRM_FORMAT_*`).
pub mod fourcc {
    use super::fourcc_code;

    /// `DRM_FORMAT_ARGB8888`.
    pub const ARGB8888: u32 = fourcc_code(b'A', b'R', b'2', b'4');
    /// `DRM_FORMAT_XRGB8888`.
    pub const XRGB8888: u32 = fourcc_code(b'X', b'R', b'2', b'4');
    /// `DRM_FORMAT_ABGR8888`.
    pub const ABGR8888: u32 = fourcc_code(b'A', b'B', b'2', b'4');
    /// `DRM_FORMAT_XBGR8888`.
    pub const XBGR8888: u32 = fourcc_code(b'X', b'B', b'2', b'4');
    /// `DRM_FORMAT_ARGB2101010`.
    pub const ARGB2101010: u32 = fourcc_code(b'A', b'R', b'3', b'0');
    /// `DRM_FORMAT_XRGB2101010`.
    pub const XRGB2101010: u32 = fourcc_code(b'X', b'R', b'3', b'0');
    /// `DRM_FORMAT_ABGR2101010`.
    pub const ABGR2101010: u32 = fourcc_code(b'A', b'B', b'3', b'0');
    /// `DRM_FORMAT_XBGR2101010`.
    pub const XBGR2101010: u32 = fourcc_code(b'X', b'B', b'3', b'0');
    /// `DRM_FORMAT_ABGR16161616F`.
    pub const ABGR16161616F: u32 = fourcc_code(b'A', b'B', b'4', b'H');
    /// `DRM_FORMAT_XBGR16161616F`.
    pub const XBGR16161616F: u32 = fourcc_code(b'X', b'B', b'4', b'H');
}

/// The `wl_shm` format code of a fourcc (0 and 1 for ARGB8888 and
/// XRGB8888, the fourcc otherwise).
pub fn shm_format(fourcc: u32) -> u32 {
    match fourcc {
        fourcc::ARGB8888 => 0,
        fourcc::XRGB8888 => 1,
        other => other,
    }
}

/// The render node path of the device `node` belongs to: the node itself
/// when it is a render node, else the `renderD*` entry next to it in sysfs
/// (`/sys/dev/char/<major>:<minor>/device/drm`).
pub fn render_node_path(node: DrmNode) -> io::Result<PathBuf> {
    if node.is_render() {
        return Ok(PathBuf::from(format!("/dev/dri/renderD{}", node.minor())));
    }
    let dir = PathBuf::from(format!(
        "/sys/dev/char/{}:{}/device/drm",
        node.major(),
        node.minor()
    ));
    for entry in std::fs::read_dir(&dir)? {
        let name = entry?.file_name();
        if let Some(name) = name.to_str()
            && name.starts_with("renderD")
        {
            return Ok(Path::new("/dev/dri").join(name));
        }
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!("DRM device {node} has no render node"),
    ))
}

/// An open DRM render node (for syncobj ioctls).
#[derive(Debug)]
pub struct RenderNode {
    fd: OwnedFd,
    node: DrmNode,
}

impl RenderNode {
    /// Opens the render node of the device `node` belongs to (a primary or
    /// a render node).
    pub fn open(node: DrmNode) -> io::Result<RenderNode> {
        RenderNode::open_path(&render_node_path(node)?)
    }

    /// Opens a DRM node by path (`O_RDWR | O_CLOEXEC`).
    pub fn open_path(path: &Path) -> io::Result<RenderNode> {
        let fd = rustix::fs::open(
            path,
            rustix::fs::OFlags::RDWR | rustix::fs::OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
        )?;
        let node = DrmNode::from_fd(fd.as_fd())?;
        Ok(RenderNode { fd, node })
    }

    /// The fd.
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }

    /// The node.
    pub fn node(&self) -> DrmNode {
        self.node
    }

    /// Whether the node has syncobj timelines (`DRM_CAP_SYNCOBJ_TIMELINE`).
    pub fn supports_syncobj_timeline(&self) -> bool {
        SyncobjSupport::query(self.fd()).timeline
    }
}

/// `DRM_SYNCOBJ_WAIT_FLAGS_WAIT_AVAILABLE`.
const DRM_SYNCOBJ_WAIT_FLAGS_WAIT_AVAILABLE: u32 = 1 << 2;

/// `struct drm_syncobj_eventfd`.
#[repr(C)]
struct DrmSyncobjEventfd {
    handle: u32,
    flags: u32,
    point: u64,
    fd: i32,
    pad: u32,
}

/// `DRM_IOCTL_SYNCOBJ_EVENTFD`.
const DRM_IOCTL_SYNCOBJ_EVENTFD: Opcode = opcode::read_write::<DrmSyncobjEventfd>(b'd', 0xCF);

/// Makes `eventfd` readable when `point` of `timeline` is signalled (with
/// `available`, when a fence is attached to it): the buffer-release wait of
/// explicit sync on an eventfd the event loop watches already
/// (`DRM_IOCTL_SYNCOBJ_EVENTFD`).
pub fn signal_eventfd(
    timeline: &DrmSyncobjTimeline,
    point: u64,
    eventfd: BorrowedFd<'_>,
    available: bool,
) -> io::Result<()> {
    let mut args = DrmSyncobjEventfd {
        handle: timeline.handle(),
        flags: if available {
            DRM_SYNCOBJ_WAIT_FLAGS_WAIT_AVAILABLE
        } else {
            0
        },
        point,
        fd: eventfd.as_raw_fd(),
        pad: 0,
    };
    // SAFETY: `DRM_IOCTL_SYNCOBJ_EVENTFD` of a DRM fd takes a `struct
    // drm_syncobj_eventfd`, which `args` is, live and exclusively borrowed
    // during the call; the eventfd stays open during the call (the kernel
    // takes its own reference).
    unsafe {
        ioctl(
            timeline.drm_fd(),
            Updater::<DRM_IOCTL_SYNCOBJ_EVENTFD, _>::new(&mut args),
        )
    }
    .map_err(io::Error::from)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fourcc_codes_match_drm_fourcc_h() {
        // drm_fourcc.h: DRM_FORMAT_ARGB8888 = fourcc_code('A', 'R', '2', '4').
        assert_eq!(fourcc::ARGB8888, 0x3432_5241);
        assert_eq!(fourcc::XBGR2101010, 0x3033_4258);
        assert_eq!(shm_format(fourcc::ARGB8888), 0);
        assert_eq!(shm_format(fourcc::XRGB8888), 1);
        assert_eq!(shm_format(fourcc::ABGR8888), fourcc::ABGR8888);
    }

    #[test]
    fn render_nodes_are_their_own_render_node() {
        let node = DrmNode::from_major_minor(226, 129);
        assert_eq!(
            render_node_path(node).expect("render node"),
            PathBuf::from("/dev/dri/renderD129")
        );
    }
}
