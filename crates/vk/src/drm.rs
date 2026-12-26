//! HyperTK, no upstream counterpart: DRM nodes, render-node fds and DRM
//! syncobj timelines (kernel ioctls through `rustix::ioctl`; the uapi
//! structures are written from `include/uapi/drm/drm.h`, MIT).

use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use rustix::ioctl::{Opcode, Updater, ioctl, opcode};

/// A DRM device node by its device number.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct DrmNode {
    /// Major number (226 for DRM).
    pub major: u32,
    /// Minor number (primary 0..63, render 128..).
    pub minor: u32,
}

/// `DRM_MINOR_RENDER`'s first minor (`drivers/gpu/drm/drm_drv.c`).
const RENDER_MINOR_BASE: u32 = 128;

impl DrmNode {
    /// From a `dev_t` (as `zwp_linux_dmabuf_feedback_v1.main_device` sends
    /// it, native-endian in an array).
    pub fn from_dev_t(dev: u64) -> DrmNode {
        DrmNode {
            major: rustix::fs::major(dev as rustix::fs::Dev),
            minor: rustix::fs::minor(dev as rustix::fs::Dev),
        }
    }

    /// From the bytes of a feedback `main_device`/`tranche_target_device`
    /// array (a native-endian `dev_t`); `None` for a wrong length.
    pub fn from_dev_t_bytes(bytes: &[u8]) -> Option<DrmNode> {
        let bytes: [u8; 8] = bytes.try_into().ok()?;
        Some(DrmNode::from_dev_t(u64::from_ne_bytes(bytes)))
    }

    /// The `dev_t`.
    pub fn dev_t(self) -> u64 {
        rustix::fs::makedev(self.major, self.minor) as u64
    }

    /// The node of a device file (`st_rdev`).
    pub fn from_path(path: &Path) -> io::Result<DrmNode> {
        let stat = rustix::fs::stat(path)?;
        if rustix::fs::FileType::from_raw_mode(stat.st_mode)
            != rustix::fs::FileType::CharacterDevice
        {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("{} is not a character device", path.display()),
            ));
        }
        Ok(DrmNode::from_dev_t(stat.st_rdev as u64))
    }

    /// The sysfs directory of the node.
    fn sysfs_path(self) -> PathBuf {
        PathBuf::from(format!("/sys/dev/char/{}:{}", self.major, self.minor))
    }

    /// Whether this is a render node.
    pub fn is_render(self) -> bool {
        // The kernel names the node; fall back to the minor range when sysfs
        // is not available.
        match std::fs::read_link(self.sysfs_path()) {
            Ok(target) => target
                .file_name()
                .and_then(|n| n.to_str())
                .is_some_and(|n| n.starts_with("renderD")),
            Err(_) => (RENDER_MINOR_BASE..RENDER_MINOR_BASE + 64).contains(&self.minor),
        }
    }

    /// The render node path of the same device
    /// (`/sys/dev/char/<major>:<minor>/device/drm/renderD*` → `/dev/dri/renderD*`).
    pub fn render_node_path(self) -> io::Result<PathBuf> {
        let dir = self.sysfs_path().join("device").join("drm");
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
            format!(
                "DRM device {}:{} has no render node",
                self.major, self.minor
            ),
        ))
    }
}

// ---------------------------------------------------------------------------
// uapi (include/uapi/drm/drm.h)
// ---------------------------------------------------------------------------

/// `DRM_IOCTL_BASE`.
const DRM_IOCTL_BASE: u8 = b'd';
/// `DRM_CAP_SYNCOBJ_TIMELINE`.
const DRM_CAP_SYNCOBJ_TIMELINE: u64 = 0x14;

/// `DRM_SYNCOBJ_FD_TO_HANDLE_FLAGS_IMPORT_SYNC_FILE`.
const DRM_SYNCOBJ_FD_TO_HANDLE_FLAGS_IMPORT_SYNC_FILE: u32 = 1 << 0;
/// `DRM_SYNCOBJ_HANDLE_TO_FD_FLAGS_EXPORT_SYNC_FILE`.
const DRM_SYNCOBJ_HANDLE_TO_FD_FLAGS_EXPORT_SYNC_FILE: u32 = 1 << 0;
/// `DRM_SYNCOBJ_WAIT_FLAGS_WAIT_FOR_SUBMIT`.
const DRM_SYNCOBJ_WAIT_FLAGS_WAIT_FOR_SUBMIT: u32 = 1 << 1;
/// `DRM_SYNCOBJ_WAIT_FLAGS_WAIT_AVAILABLE`.
const DRM_SYNCOBJ_WAIT_FLAGS_WAIT_AVAILABLE: u32 = 1 << 2;

/// `struct drm_get_cap`.
#[repr(C)]
#[derive(Default)]
struct DrmGetCap {
    capability: u64,
    value: u64,
}

/// `struct drm_syncobj_create`.
#[repr(C)]
#[derive(Default)]
struct DrmSyncobjCreate {
    handle: u32,
    flags: u32,
}

/// `struct drm_syncobj_destroy`.
#[repr(C)]
#[derive(Default)]
struct DrmSyncobjDestroy {
    handle: u32,
    pad: u32,
}

/// `struct drm_syncobj_handle`.
#[repr(C)]
#[derive(Default)]
struct DrmSyncobjHandle {
    handle: u32,
    flags: u32,
    fd: i32,
    pad: u32,
}

/// `struct drm_syncobj_transfer`.
#[repr(C)]
#[derive(Default)]
struct DrmSyncobjTransfer {
    src_handle: u32,
    dst_handle: u32,
    src_point: u64,
    dst_point: u64,
    flags: u32,
    pad: u32,
}

/// `struct drm_syncobj_timeline_wait`.
#[repr(C)]
#[derive(Default)]
struct DrmSyncobjTimelineWait {
    handles: u64,
    points: u64,
    timeout_nsec: i64,
    count_handles: u32,
    flags: u32,
    first_signaled: u32,
    pad: u32,
    deadline_nsec: u64,
}

/// `struct drm_syncobj_eventfd`.
#[repr(C)]
#[derive(Default)]
struct DrmSyncobjEventfd {
    handle: u32,
    flags: u32,
    point: u64,
    fd: i32,
    pad: u32,
}

/// `struct drm_syncobj_timeline_array`.
#[repr(C)]
#[derive(Default)]
struct DrmSyncobjTimelineArray {
    handles: u64,
    points: u64,
    count_handles: u32,
    flags: u32,
}

const DRM_IOCTL_GET_CAP: Opcode = opcode::read_write::<DrmGetCap>(DRM_IOCTL_BASE, 0x0c);
const DRM_IOCTL_SYNCOBJ_CREATE: Opcode =
    opcode::read_write::<DrmSyncobjCreate>(DRM_IOCTL_BASE, 0xBF);
const DRM_IOCTL_SYNCOBJ_DESTROY: Opcode =
    opcode::read_write::<DrmSyncobjDestroy>(DRM_IOCTL_BASE, 0xC0);
const DRM_IOCTL_SYNCOBJ_HANDLE_TO_FD: Opcode =
    opcode::read_write::<DrmSyncobjHandle>(DRM_IOCTL_BASE, 0xC1);
const DRM_IOCTL_SYNCOBJ_FD_TO_HANDLE: Opcode =
    opcode::read_write::<DrmSyncobjHandle>(DRM_IOCTL_BASE, 0xC2);
const DRM_IOCTL_SYNCOBJ_TIMELINE_WAIT: Opcode =
    opcode::read_write::<DrmSyncobjTimelineWait>(DRM_IOCTL_BASE, 0xCA);
const DRM_IOCTL_SYNCOBJ_QUERY: Opcode =
    opcode::read_write::<DrmSyncobjTimelineArray>(DRM_IOCTL_BASE, 0xCB);
const DRM_IOCTL_SYNCOBJ_TRANSFER: Opcode =
    opcode::read_write::<DrmSyncobjTransfer>(DRM_IOCTL_BASE, 0xCC);
const DRM_IOCTL_SYNCOBJ_TIMELINE_SIGNAL: Opcode =
    opcode::read_write::<DrmSyncobjTimelineArray>(DRM_IOCTL_BASE, 0xCD);
const DRM_IOCTL_SYNCOBJ_EVENTFD: Opcode =
    opcode::read_write::<DrmSyncobjEventfd>(DRM_IOCTL_BASE, 0xCF);

/// Runs a read-write ioctl whose argument is `value`.
///
/// # Safety
///
/// `OPCODE` must be an ioctl of the file behind `fd` that takes a pointer
/// to a `T` (the uapi structure it is written from).
unsafe fn ioctl_rw<const OPCODE: Opcode, T>(fd: BorrowedFd<'_>, value: &mut T) -> io::Result<()> {
    // SAFETY: guaranteed by the caller; `value` is a live, exclusively
    // borrowed `T` for the duration of the call.
    unsafe { ioctl(fd, Updater::<OPCODE, T>::new(value)) }.map_err(io::Error::from)
}

/// An absolute `CLOCK_MONOTONIC` deadline in nanoseconds (`i64::MAX`:
/// forever), as syncobj waits take it.
fn deadline_nsec(timeout: Option<Duration>) -> i64 {
    let Some(timeout) = timeout else {
        return i64::MAX;
    };
    let now = rustix::time::clock_gettime(rustix::time::ClockId::Monotonic);
    let now_ns = now.tv_sec as i128 * 1_000_000_000 + now.tv_nsec as i128;
    (now_ns + timeout.as_nanos() as i128).min(i64::MAX as i128) as i64
}

/// An open DRM render node (for syncobj ioctls).
pub struct DrmDevice {
    fd: Arc<OwnedFd>,
    node: DrmNode,
}

impl std::fmt::Debug for DrmDevice {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DrmDevice")
            .field("node", &self.node)
            .finish()
    }
}

impl DrmDevice {
    /// Opens the render node of `node` (`O_RDWR | O_CLOEXEC`).
    pub fn open(node: DrmNode) -> io::Result<DrmDevice> {
        let path = if node.is_render() {
            PathBuf::from(format!("/dev/dri/renderD{}", node.minor))
        } else {
            node.render_node_path()?
        };
        DrmDevice::open_path(&path)
    }

    /// Opens a node by path.
    pub fn open_path(path: &Path) -> io::Result<DrmDevice> {
        let fd = rustix::fs::open(
            path,
            rustix::fs::OFlags::RDWR | rustix::fs::OFlags::CLOEXEC,
            rustix::fs::Mode::empty(),
        )?;
        let stat = rustix::fs::fstat(&fd)?;
        Ok(DrmDevice {
            fd: Arc::new(fd),
            node: DrmNode::from_dev_t(stat.st_rdev as u64),
        })
    }

    /// The fd.
    pub fn fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }

    /// The node.
    pub fn node(&self) -> DrmNode {
        self.node
    }

    /// `DRM_CAP_SYNCOBJ_TIMELINE`.
    pub fn supports_syncobj_timeline(&self) -> bool {
        let mut cap = DrmGetCap {
            capability: DRM_CAP_SYNCOBJ_TIMELINE,
            value: 0,
        };
        // SAFETY: `DRM_IOCTL_GET_CAP` takes a `struct drm_get_cap`.
        let ok = unsafe { ioctl_rw::<DRM_IOCTL_GET_CAP, _>(self.fd(), &mut cap) }.is_ok();
        ok && cap.value != 0
    }
}

/// A DRM syncobj used as a timeline (`DRM_IOCTL_SYNCOBJ_*`); destroyed on
/// drop. Explicit sync with `wp_linux_drm_syncobj_manager_v1` exports it
/// once ([`Syncobj::export`]) and moves sync files in and out of points.
pub struct Syncobj {
    fd: Arc<OwnedFd>,
    handle: u32,
}

impl std::fmt::Debug for Syncobj {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Syncobj")
            .field("handle", &self.handle)
            .finish()
    }
}

impl Drop for Syncobj {
    fn drop(&mut self) {
        let mut destroy = DrmSyncobjDestroy {
            handle: self.handle,
            pad: 0,
        };
        // SAFETY: `DRM_IOCTL_SYNCOBJ_DESTROY` takes a `struct
        // drm_syncobj_destroy`; the handle is ours.
        if let Err(e) =
            unsafe { ioctl_rw::<DRM_IOCTL_SYNCOBJ_DESTROY, _>(self.fd.as_fd(), &mut destroy) }
        {
            log::warn!("cannot destroy syncobj {}: {e}", self.handle);
        }
    }
}

impl Syncobj {
    fn create_on(fd: &Arc<OwnedFd>) -> io::Result<Syncobj> {
        let mut create = DrmSyncobjCreate::default();
        // SAFETY: `DRM_IOCTL_SYNCOBJ_CREATE` takes a `struct drm_syncobj_create`.
        unsafe { ioctl_rw::<DRM_IOCTL_SYNCOBJ_CREATE, _>(fd.as_fd(), &mut create)? };
        Ok(Syncobj {
            fd: fd.clone(),
            handle: create.handle,
        })
    }

    /// `DRM_IOCTL_SYNCOBJ_CREATE`.
    pub fn create(device: &DrmDevice) -> io::Result<Syncobj> {
        Syncobj::create_on(&device.fd)
    }

    /// `DRM_IOCTL_SYNCOBJ_FD_TO_HANDLE` of a syncobj fd.
    pub fn import(device: &DrmDevice, fd: BorrowedFd<'_>) -> io::Result<Syncobj> {
        let mut args = DrmSyncobjHandle {
            handle: 0,
            flags: 0,
            fd: rustix::fd::AsRawFd::as_raw_fd(&fd),
            pad: 0,
        };
        // SAFETY: `DRM_IOCTL_SYNCOBJ_FD_TO_HANDLE` takes a `struct
        // drm_syncobj_handle`; the fd stays open during the call.
        unsafe { ioctl_rw::<DRM_IOCTL_SYNCOBJ_FD_TO_HANDLE, _>(device.fd(), &mut args)? };
        Ok(Syncobj {
            fd: device.fd.clone(),
            handle: args.handle,
        })
    }

    /// `DRM_IOCTL_SYNCOBJ_HANDLE_TO_FD`: the fd for
    /// `wp_linux_drm_syncobj_manager_v1.import_timeline`.
    pub fn export(&self) -> io::Result<OwnedFd> {
        self.handle_to_fd(0)
    }

    fn handle_to_fd(&self, flags: u32) -> io::Result<OwnedFd> {
        let mut args = DrmSyncobjHandle {
            handle: self.handle,
            flags,
            fd: -1,
            pad: 0,
        };
        // SAFETY: `DRM_IOCTL_SYNCOBJ_HANDLE_TO_FD` takes a `struct
        // drm_syncobj_handle`.
        unsafe { ioctl_rw::<DRM_IOCTL_SYNCOBJ_HANDLE_TO_FD, _>(self.fd.as_fd(), &mut args)? };
        // SAFETY: the kernel returned a new fd that nobody else owns.
        Ok(unsafe { <OwnedFd as rustix::fd::FromRawFd>::from_raw_fd(args.fd) })
    }

    /// The handle on the device.
    pub fn handle(&self) -> u32 {
        self.handle
    }

    fn transfer(&self, src: u32, src_point: u64, dst: u32, dst_point: u64) -> io::Result<()> {
        let mut args = DrmSyncobjTransfer {
            src_handle: src,
            dst_handle: dst,
            src_point,
            dst_point,
            flags: 0,
            pad: 0,
        };
        // SAFETY: `DRM_IOCTL_SYNCOBJ_TRANSFER` takes a `struct
        // drm_syncobj_transfer`.
        unsafe { ioctl_rw::<DRM_IOCTL_SYNCOBJ_TRANSFER, _>(self.fd.as_fd(), &mut args) }
    }

    /// Puts a sync file's fence at timeline `point` (a temporary binary
    /// syncobj, `IMPORT_SYNC_FILE`, then `TRANSFER` to the point).
    pub fn import_sync_file(&self, point: u64, sync_file: BorrowedFd<'_>) -> io::Result<()> {
        let tmp = Syncobj::create_on(&self.fd)?;
        let mut args = DrmSyncobjHandle {
            handle: tmp.handle,
            flags: DRM_SYNCOBJ_FD_TO_HANDLE_FLAGS_IMPORT_SYNC_FILE,
            fd: rustix::fd::AsRawFd::as_raw_fd(&sync_file),
            pad: 0,
        };
        // SAFETY: `DRM_IOCTL_SYNCOBJ_FD_TO_HANDLE` takes a `struct
        // drm_syncobj_handle`; the sync file stays open during the call.
        unsafe { ioctl_rw::<DRM_IOCTL_SYNCOBJ_FD_TO_HANDLE, _>(self.fd.as_fd(), &mut args)? };
        self.transfer(tmp.handle, 0, self.handle, point)
    }

    /// The fence at `point` as a sync file (`TRANSFER` to a temporary binary
    /// syncobj, then `EXPORT_SYNC_FILE`). Fails with `EINVAL` while no
    /// fence was submitted for the point.
    pub fn export_sync_file(&self, point: u64) -> io::Result<OwnedFd> {
        let tmp = Syncobj::create_on(&self.fd)?;
        self.transfer(self.handle, point, tmp.handle, 0)?;
        tmp.handle_to_fd(DRM_SYNCOBJ_HANDLE_TO_FD_FLAGS_EXPORT_SYNC_FILE)
    }

    /// Signals `point` from the CPU (`TIMELINE_SIGNAL`).
    pub fn signal(&self, point: u64) -> io::Result<()> {
        let handles = [self.handle];
        let points = [point];
        let mut args = DrmSyncobjTimelineArray {
            handles: handles.as_ptr() as u64,
            points: points.as_ptr() as u64,
            count_handles: 1,
            flags: 0,
        };
        // SAFETY: `DRM_IOCTL_SYNCOBJ_TIMELINE_SIGNAL` takes a `struct
        // drm_syncobj_timeline_array` whose arrays hold `count_handles`
        // entries; both arrays outlive the call.
        unsafe { ioctl_rw::<DRM_IOCTL_SYNCOBJ_TIMELINE_SIGNAL, _>(self.fd.as_fd(), &mut args) }
    }

    /// The last signalled point (`QUERY`).
    pub fn query(&self) -> io::Result<u64> {
        let handles = [self.handle];
        let mut points = [0u64];
        let mut args = DrmSyncobjTimelineArray {
            handles: handles.as_ptr() as u64,
            points: points.as_mut_ptr() as u64,
            count_handles: 1,
            flags: 0,
        };
        // SAFETY: `DRM_IOCTL_SYNCOBJ_QUERY` takes a `struct
        // drm_syncobj_timeline_array` and writes `count_handles` points.
        unsafe { ioctl_rw::<DRM_IOCTL_SYNCOBJ_QUERY, _>(self.fd.as_fd(), &mut args)? };
        Ok(points[0])
    }

    /// Waits until `point` is signalled (`TIMELINE_WAIT`; with
    /// `wait_for_submit`, also for a fence to be attached). `Ok(false)` on
    /// timeout; `None` waits forever.
    pub fn wait(
        &self,
        point: u64,
        timeout: Option<Duration>,
        wait_for_submit: bool,
    ) -> io::Result<bool> {
        let handles = [self.handle];
        let points = [point];
        let mut args = DrmSyncobjTimelineWait {
            handles: handles.as_ptr() as u64,
            points: points.as_ptr() as u64,
            timeout_nsec: deadline_nsec(timeout),
            count_handles: 1,
            flags: if wait_for_submit {
                DRM_SYNCOBJ_WAIT_FLAGS_WAIT_FOR_SUBMIT
            } else {
                0
            },
            ..Default::default()
        };
        loop {
            // SAFETY: `DRM_IOCTL_SYNCOBJ_TIMELINE_WAIT` takes a `struct
            // drm_syncobj_timeline_wait` with arrays of `count_handles`
            // entries that outlive the call.
            match unsafe {
                ioctl_rw::<DRM_IOCTL_SYNCOBJ_TIMELINE_WAIT, _>(self.fd.as_fd(), &mut args)
            } {
                Ok(()) => return Ok(true),
                Err(e) if e.raw_os_error() == Some(libc::ETIME) => return Ok(false),
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
    }

    /// Makes `eventfd` readable when `point` is signalled
    /// (`DRM_IOCTL_SYNCOBJ_EVENTFD`; with `available`, when a fence is
    /// attached). The buffer-release wait of explicit sync in the event loop.
    pub fn signal_eventfd(
        &self,
        point: u64,
        eventfd: BorrowedFd<'_>,
        available: bool,
    ) -> io::Result<()> {
        let mut args = DrmSyncobjEventfd {
            handle: self.handle,
            flags: if available {
                DRM_SYNCOBJ_WAIT_FLAGS_WAIT_AVAILABLE
            } else {
                0
            },
            point,
            fd: rustix::fd::AsRawFd::as_raw_fd(&eventfd),
            pad: 0,
        };
        // SAFETY: `DRM_IOCTL_SYNCOBJ_EVENTFD` takes a `struct
        // drm_syncobj_eventfd`; the eventfd stays open during the call (the
        // kernel takes its own reference).
        unsafe { ioctl_rw::<DRM_IOCTL_SYNCOBJ_EVENTFD, _>(self.fd.as_fd(), &mut args) }
    }
}

/// Waits for `fd` to become readable (`poll`); `Ok(false)` on timeout.
fn poll_readable(fd: BorrowedFd<'_>, timeout: Option<Duration>) -> io::Result<bool> {
    use rustix::event::{PollFd, PollFlags, poll};
    let deadline = timeout.map(|t| std::time::Instant::now() + t);
    loop {
        let remaining = deadline.map(|d| d.saturating_duration_since(std::time::Instant::now()));
        let ts = remaining.map(|r| rustix::time::Timespec {
            tv_sec: r.as_secs() as _,
            tv_nsec: r.subsec_nanos() as _,
        });
        let mut fds = [PollFd::new(&fd, PollFlags::IN)];
        match poll(&mut fds, ts.as_ref()) {
            Ok(0) => return Ok(false),
            Ok(_) => {
                let revents = fds[0].revents();
                if revents.intersects(PollFlags::ERR | PollFlags::NVAL) {
                    return Err(io::Error::from_raw_os_error(libc::EINVAL));
                }
                return Ok(true);
            }
            Err(rustix::io::Errno::INTR) => continue,
            Err(e) => return Err(e.into()),
        }
    }
}

/// Sync files (`linux/sync_file.h`).
pub mod sync_file {
    use std::io;
    use std::os::fd::{BorrowedFd, OwnedFd};
    use std::time::Duration;

    use rustix::ioctl::{Opcode, opcode};

    /// `SYNC_IOC_MAGIC`.
    const SYNC_IOC_MAGIC: u8 = b'>';

    /// `struct sync_merge_data`.
    #[repr(C)]
    struct SyncMergeData {
        name: [u8; 32],
        fd2: i32,
        fence: i32,
        flags: u32,
        pad: u32,
    }

    /// `SYNC_IOC_MERGE`.
    const SYNC_IOC_MERGE: Opcode = opcode::read_write::<SyncMergeData>(SYNC_IOC_MAGIC, 3);

    /// `SYNC_IOC_MERGE`: a sync file that signals when both have.
    pub fn merge(a: BorrowedFd<'_>, b: BorrowedFd<'_>) -> io::Result<OwnedFd> {
        let mut name = [0u8; 32];
        name[..7].copy_from_slice(b"hypertk");
        let mut data = SyncMergeData {
            name,
            fd2: rustix::fd::AsRawFd::as_raw_fd(&b),
            fence: -1,
            flags: 0,
            pad: 0,
        };
        // SAFETY: `SYNC_IOC_MERGE` takes a `struct sync_merge_data`; `b`
        // stays open during the call.
        unsafe { super::ioctl_rw::<SYNC_IOC_MERGE, _>(a, &mut data)? };
        // SAFETY: the kernel returned a new fd that nobody else owns.
        Ok(unsafe { <OwnedFd as rustix::fd::FromRawFd>::from_raw_fd(data.fence) })
    }

    /// Waits until the fence signals (poll for readability). `Ok(false)` on
    /// timeout; `None` waits forever.
    pub fn wait(fd: BorrowedFd<'_>, timeout: Option<Duration>) -> io::Result<bool> {
        super::poll_readable(fd, timeout)
    }
}

/// Implicit sync on dmabufs (`linux/dma-buf.h`, kernel 6.0+).
pub mod dmabuf_sync {
    use std::io;
    use std::os::fd::{BorrowedFd, OwnedFd};

    use rustix::ioctl::{Opcode, opcode};

    /// `DMA_BUF_BASE`.
    const DMA_BUF_BASE: u8 = b'b';
    /// `DMA_BUF_SYNC_READ`.
    const DMA_BUF_SYNC_READ: u32 = 1 << 0;
    /// `DMA_BUF_SYNC_WRITE` (`2 << 0` in the header).
    const DMA_BUF_SYNC_WRITE: u32 = 2;

    /// `struct dma_buf_export_sync_file` (and `dma_buf_import_sync_file`,
    /// which has the same layout).
    #[repr(C)]
    struct DmaBufSyncFile {
        flags: u32,
        fd: i32,
    }

    /// `DMA_BUF_IOCTL_EXPORT_SYNC_FILE`.
    const DMA_BUF_IOCTL_EXPORT_SYNC_FILE: Opcode =
        opcode::read_write::<DmaBufSyncFile>(DMA_BUF_BASE, 2);
    /// `DMA_BUF_IOCTL_IMPORT_SYNC_FILE`.
    const DMA_BUF_IOCTL_IMPORT_SYNC_FILE: Opcode = opcode::write::<DmaBufSyncFile>(DMA_BUF_BASE, 3);

    fn flags(write: bool) -> u32 {
        if write {
            DMA_BUF_SYNC_WRITE
        } else {
            DMA_BUF_SYNC_READ
        }
    }

    /// `DMA_BUF_IOCTL_EXPORT_SYNC_FILE`: the dmabuf's current fences (write
    /// fences only, or reads too with `write`). `ENOTTY` on older kernels.
    pub fn export_sync_file(dmabuf: BorrowedFd<'_>, write: bool) -> io::Result<OwnedFd> {
        let mut args = DmaBufSyncFile {
            flags: flags(write),
            fd: -1,
        };
        // SAFETY: `DMA_BUF_IOCTL_EXPORT_SYNC_FILE` takes a `struct
        // dma_buf_export_sync_file`.
        unsafe { super::ioctl_rw::<DMA_BUF_IOCTL_EXPORT_SYNC_FILE, _>(dmabuf, &mut args)? };
        // SAFETY: the kernel returned a new fd that nobody else owns.
        Ok(unsafe { <OwnedFd as rustix::fd::FromRawFd>::from_raw_fd(args.fd) })
    }

    /// `DMA_BUF_IOCTL_IMPORT_SYNC_FILE`: adds a fence the compositor's
    /// implicit sync waits for (as a write with `write`). `ENOTTY` on older
    /// kernels.
    pub fn import_sync_file(
        dmabuf: BorrowedFd<'_>,
        sync_file: BorrowedFd<'_>,
        write: bool,
    ) -> io::Result<()> {
        let mut args = DmaBufSyncFile {
            flags: flags(write),
            fd: rustix::fd::AsRawFd::as_raw_fd(&sync_file),
        };
        // SAFETY: `DMA_BUF_IOCTL_IMPORT_SYNC_FILE` takes a `struct
        // dma_buf_import_sync_file` (only read by the kernel); the sync
        // file stays open during the call.
        unsafe { super::ioctl_rw::<DMA_BUF_IOCTL_IMPORT_SYNC_FILE, _>(dmabuf, &mut args) }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dev_t_round_trips() {
        // Linux's encoding (glibc's and musl's makedev): renderD128 is 226:128.
        let node = DrmNode {
            major: 226,
            minor: 128,
        };
        assert_eq!(node.dev_t(), (226 << 8) | 128);
        assert_eq!(DrmNode::from_dev_t(node.dev_t()), node);
        let big = DrmNode {
            major: 0x1234,
            minor: 0x56789,
        };
        assert_eq!(DrmNode::from_dev_t(big.dev_t()), big);
        assert_eq!(
            DrmNode::from_dev_t_bytes(&node.dev_t().to_ne_bytes()),
            Some(node)
        );
        assert_eq!(DrmNode::from_dev_t_bytes(&[0u8; 4]), None);
    }

    #[test]
    fn uapi_layouts() {
        // Sizes from include/uapi/drm/drm.h (and the ioctl numbers encode them).
        assert_eq!(std::mem::size_of::<DrmGetCap>(), 16);
        assert_eq!(std::mem::size_of::<DrmSyncobjCreate>(), 8);
        assert_eq!(std::mem::size_of::<DrmSyncobjHandle>(), 16);
        assert_eq!(std::mem::size_of::<DrmSyncobjTransfer>(), 32);
        assert_eq!(std::mem::size_of::<DrmSyncobjTimelineWait>(), 48);
        assert_eq!(std::mem::size_of::<DrmSyncobjEventfd>(), 24);
        assert_eq!(std::mem::size_of::<DrmSyncobjTimelineArray>(), 24);
        // DRM_IOCTL_SYNCOBJ_CREATE = _IOWR('d', 0xBF, 8 bytes).
        assert_eq!(DRM_IOCTL_SYNCOBJ_CREATE as u64, 0xC008_64BF);
        assert_eq!(DRM_IOCTL_SYNCOBJ_EVENTFD as u64, 0xC018_64CF);
    }
}
