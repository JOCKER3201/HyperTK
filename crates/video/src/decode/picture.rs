// HyperTK, no upstream counterpart: decoded pictures handed to consumers,
// and their synchronisation. Owner: video-decode-core.
//! Output pictures: the decoded frames the player converts.
//!
//! An [`OutputPicture`] is a 2-plane 4:2:0 image (`G8_B8R8_2PLANE_420_UNORM`
//! or `G10X6_B10X6R10X6_2PLANE_420_UNORM_3PACK16`) of the video device that
//! no future decode reads: with `DPB_AND_OUTPUT_DISTINCT` the decoder writes
//! it directly (`VIDEO_DECODE_DST` usage, a video profile list in its
//! `pNext`); with `DPB_AND_OUTPUT_COINCIDE` only, the session copies the
//! decoded DPB picture into it on the graphics queue right after the
//! decode (`vkCmdCopyImage` per plane), so the DPB is never touched by a
//! consumer. Usage always includes `SAMPLED` and `TRANSFER_SRC`; sharing
//! is `CONCURRENT` over the decode and graphics families (exclusive when
//! they are one family), so consumers need no ownership transfers.
//!
//! **Consumer rules.** Wait for [`OutputPicture::ready`] (a timeline point
//! of the video device) before reading; transition from
//! [`OutputPicture::layout`] to the layout you read in (keep the contents:
//! never from `UNDEFINED`) and record it with [`OutputPicture::set_layout`];
//! register every submission that reads it with
//! [`OutputPicture::add_release`]. Dropping the picture returns it to its
//! session's pool; the next decode into it waits on the GPU for every
//! release point and starts from `UNDEFINED`. Pictures may be dropped on
//! any thread.
//!
//! A release point's semaphore must stay alive until the point has passed
//! (the player keeps one timeline per queue for its lifetime). An owner
//! that destroys such a semaphore while pictures may still name it (a
//! player's converter, whose pictures can outlive it) first waits until
//! every value it signals has passed and calls
//! `VideoDevice::forget_semaphore`, which removes its points from every
//! picture and from the deferred destruction. Pictures
//! whose pool is gone (the session was dropped or recreated), and
//! [`upload_picture`]'s pictures, are destroyed once their release points
//! have passed, without blocking the thread that drops them.

use std::sync::{Arc, Condvar, Mutex};
use std::time::{Duration, Instant};

use hyperwm_vulkan::{ash, vk};

use crate::decode::VideoDevice;
use crate::decode::device::caps::{self, ProfileDesc};
use crate::error::DecodeError;

/// A timeline semaphore of the video device and a value on it.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct SemaphorePoint {
    /// The semaphore (timeline).
    pub semaphore: vk::Semaphore,
    /// The value.
    pub value: u64,
}

impl SemaphorePoint {
    /// No point (a picture nobody wrote yet): always passed.
    pub(crate) const NONE: SemaphorePoint = SemaphorePoint {
        semaphore: vk::Semaphore::null(),
        value: 0,
    };

    /// Whether this names a semaphore.
    pub(crate) fn is_some(&self) -> bool {
        self.semaphore != vk::Semaphore::null()
    }
}

/// How long the blocking helpers (`read_back`, the session's own waits)
/// wait for the GPU before failing with `VK_TIMEOUT`.
pub(crate) const GPU_WAIT: Duration = Duration::from_secs(10);

/// Timeline semaphores shared by a session and its pictures (the `ready`
/// points name them); destroyed with the last holder.
pub(crate) struct Timelines {
    device: ash::Device,
    semaphores: Vec<vk::Semaphore>,
}

impl Timelines {
    /// Takes ownership of `semaphores`.
    pub(crate) fn new(device: &ash::Device, semaphores: Vec<vk::Semaphore>) -> Timelines {
        Timelines {
            device: device.clone(),
            semaphores,
        }
    }
}

impl Drop for Timelines {
    fn drop(&mut self) {
        for &semaphore in &self.semaphores {
            // SAFETY: the session waited for its submissions before it went
            // away, and every picture naming these semaphores is gone (or
            // waited for its release points in the device's deferred list),
            // so no queue operation refers to them.
            unsafe { self.device.destroy_semaphore(semaphore, None) };
        }
    }
}

/// The upload of an [`upload_picture`] picture: kept until the picture is
/// destroyed (which happens after its `ready` point).
struct Upload {
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    command_pool: vk::CommandPool,
    semaphore: vk::Semaphore,
}

/// The Vulkan objects of a picture.
pub(crate) struct PictureImage {
    /// The device's function table (shared: a picture holds no
    /// [`VideoDevice`], so deferred pictures keep nothing alive).
    device: Arc<ash::Device>,
    pub image: vk::Image,
    memory: vk::DeviceMemory,
    /// The view a distinct decode writes through (`VIDEO_DECODE_DST` usage
    /// only), null otherwise.
    pub decode_view: vk::ImageView,
    upload: Option<Upload>,
}

impl Drop for PictureImage {
    fn drop(&mut self) {
        // SAFETY: pictures are destroyed only after their `ready` and
        // release points (the device's deferred list) or after the session
        // waited for its submissions; nothing uses the objects any more.
        unsafe {
            if self.decode_view != vk::ImageView::null() {
                self.device.destroy_image_view(self.decode_view, None);
            }
            self.device.destroy_image(self.image, None);
            self.device.free_memory(self.memory, None);
            if let Some(upload) = self.upload.take() {
                self.device.destroy_command_pool(upload.command_pool, None);
                self.device.destroy_buffer(upload.buffer, None);
                self.device.free_memory(upload.memory, None);
                self.device.destroy_semaphore(upload.semaphore, None);
            }
        }
    }
}

/// What changes with every use of a picture.
#[derive(Clone, Debug)]
pub(crate) struct PictureState {
    pub layout: vk::ImageLayout,
    pub visible: vk::Rect2D,
    pub ready: SemaphorePoint,
    pub releases: Vec<SemaphorePoint>,
}

/// One picture of a pool (or an unpooled upload).
pub(crate) struct PictureEntry {
    pub id: u64,
    pub image: PictureImage,
    pub format: vk::Format,
    pub bit_depth: u8,
    pub extent: vk::Extent2D,
    /// Shared with the device's list of pictures (`VideoDevice::forget_semaphore`).
    pub state: Arc<Mutex<PictureState>>,
    /// Keeps the semaphores of `ready` alive (the session's timelines;
    /// only dropped).
    pub _sync: Option<Arc<Timelines>>,
}

impl PictureEntry {
    fn lock(&self) -> std::sync::MutexGuard<'_, PictureState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Takes the release points (the next writer waits for them) and
    /// forgets the contents.
    pub(crate) fn take_releases(&self) -> Vec<SemaphorePoint> {
        let mut state = self.lock();
        state.layout = vk::ImageLayout::UNDEFINED;
        std::mem::take(&mut state.releases)
    }

    /// Records a new use: the writer's point, the layout it leaves, the
    /// visible rectangle.
    pub(crate) fn set_written(
        &self,
        ready: SemaphorePoint,
        layout: vk::ImageLayout,
        visible: vk::Rect2D,
    ) {
        let mut state = self.lock();
        state.ready = ready;
        state.layout = layout;
        state.visible = visible;
    }
}

/// Where pictures of a session wait to be reused.
pub(crate) struct Pool {
    state: Mutex<PoolState>,
    available: Condvar,
}

struct PoolState {
    free: Vec<PictureEntry>,
    created: u32,
    capacity: u32,
    closed: bool,
}

/// What [`Pool::acquire`] hands out.
pub(crate) enum Acquired {
    /// A pooled picture to reuse.
    Entry(PictureEntry),
    /// Room for one more: the caller creates it (and calls
    /// [`Pool::creation_failed`] if that fails).
    Create,
}

impl Pool {
    /// A pool of at most `capacity` pictures, created on demand.
    pub(crate) fn new(capacity: u32) -> Arc<Pool> {
        Arc::new(Pool {
            state: Mutex::new(PoolState {
                free: Vec::new(),
                created: 0,
                capacity,
                closed: false,
            }),
            available: Condvar::new(),
        })
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, PoolState> {
        self.state.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// A free picture or room for a new one, waiting up to `timeout`.
    pub(crate) fn acquire(&self, timeout: Duration) -> Option<Acquired> {
        let deadline = Instant::now() + timeout;
        let mut state = self.lock();
        loop {
            if let Some(entry) = state.free.pop() {
                return Some(Acquired::Entry(entry));
            }
            if state.created < state.capacity {
                state.created += 1;
                return Some(Acquired::Create);
            }
            let now = Instant::now();
            if now >= deadline {
                return None;
            }
            state = self
                .available
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// A picture announced with [`Acquired::Create`] could not be created.
    pub(crate) fn creation_failed(&self) {
        let mut state = self.lock();
        state.created = state.created.saturating_sub(1);
        drop(state);
        self.available.notify_one();
    }

    /// Pictures that can be handed out without waiting.
    pub(crate) fn free(&self) -> u32 {
        let state = self.lock();
        state.free.len() as u32 + state.capacity.saturating_sub(state.created)
    }

    /// Waits up to `timeout` until [`Pool::free`] is not 0; whether it is.
    pub(crate) fn wait_free(&self, timeout: Duration) -> bool {
        let deadline = Instant::now() + timeout;
        let mut state = self.lock();
        loop {
            if !state.free.is_empty() || state.created < state.capacity {
                return true;
            }
            let now = Instant::now();
            if now >= deadline {
                return false;
            }
            state = self
                .available
                .wait_timeout(state, deadline - now)
                .unwrap_or_else(|e| e.into_inner())
                .0;
        }
    }

    /// Takes a picture back; hands it back when the pool is closed.
    fn give_back(&self, entry: PictureEntry) -> Option<PictureEntry> {
        let mut state = self.lock();
        if state.closed {
            return Some(entry);
        }
        state.free.push(entry);
        drop(state);
        self.available.notify_one();
        None
    }

    /// Closes the pool (its session is going away): returns the free
    /// pictures; pictures still out are destroyed when dropped.
    pub(crate) fn close(&self) -> Vec<PictureEntry> {
        let mut state = self.lock();
        state.closed = true;
        std::mem::take(&mut state.free)
    }
}

/// Destroys `entry` once its `ready` and release points have passed.
pub(crate) fn retire(device: &VideoDevice, entry: PictureEntry) {
    let state = entry.lock().clone();
    let mut waits: Vec<SemaphorePoint> = state.releases;
    if state.ready.is_some() {
        waits.push(state.ready);
    }
    waits.retain(SemaphorePoint::is_some);
    device.defer_destroy(waits, Box::new(entry));
}

/// A decoded picture (module docs). `Send + Sync`; returns to its pool on
/// drop.
pub struct OutputPicture {
    id: u64,
    /// `Some` until dropped.
    entry: Option<PictureEntry>,
    device: VideoDevice,
    /// `None` for unpooled pictures ([`upload_picture`]).
    pool: Option<Arc<Pool>>,
}

impl std::fmt::Debug for OutputPicture {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("OutputPicture")
            .field("id", &self.id)
            .finish()
    }
}

impl Drop for OutputPicture {
    fn drop(&mut self) {
        let Some(entry) = self.entry.take() else {
            return;
        };
        let entry = match &self.pool {
            Some(pool) => match pool.give_back(entry) {
                None => return,
                Some(entry) => entry,
            },
            None => entry,
        };
        retire(&self.device, entry);
    }
}

impl OutputPicture {
    /// Wraps an entry of `pool` (or an unpooled one).
    pub(crate) fn from_entry(
        device: &VideoDevice,
        entry: PictureEntry,
        pool: Option<Arc<Pool>>,
    ) -> OutputPicture {
        OutputPicture {
            id: entry.id,
            entry: Some(entry),
            device: device.clone(),
            pool,
        }
    }

    fn entry(&self) -> &PictureEntry {
        self.entry
            .as_ref()
            .expect("an output picture holds its entry until it is dropped")
    }

    /// An id unique to the underlying image for the device's lifetime (a
    /// consumer's cache key for image views; pooled pictures keep theirs).
    pub fn id(&self) -> u64 {
        self.id
    }

    /// The device it belongs to.
    pub fn device(&self) -> &VideoDevice {
        &self.device
    }

    /// The image.
    pub fn image(&self) -> vk::Image {
        self.entry().image.image
    }

    /// Its format (2-plane 4:2:0, 8 or 10 bits).
    pub fn format(&self) -> vk::Format {
        self.entry().format
    }

    /// The bit depth (8 or 10).
    pub fn bit_depth(&self) -> u8 {
        self.entry().bit_depth
    }

    /// The image's size (the session's coded extent, aligned as the
    /// capabilities require).
    pub fn extent(&self) -> vk::Extent2D {
        self.entry().extent
    }

    /// The picture's visible rectangle in the image (H.264 frame cropping,
    /// H.265 conformance window, AV1 `UpscaledWidth` × `FrameHeight` at the
    /// origin).
    pub fn visible(&self) -> vk::Rect2D {
        self.entry().lock().visible
    }

    /// The layout the image is in now.
    pub fn layout(&self) -> vk::ImageLayout {
        self.entry().lock().layout
    }

    /// Records the layout a consumer's submission left the image in.
    pub fn set_layout(&self, layout: vk::ImageLayout) {
        self.entry().lock().layout = layout;
    }

    /// The point after which the picture's contents are complete.
    pub fn ready(&self) -> SemaphorePoint {
        self.entry().lock().ready
    }

    /// Registers a consumer's submission that reads the picture: the pool
    /// reuses it only after `point`.
    pub fn add_release(&self, point: SemaphorePoint) {
        if !point.is_some() {
            return;
        }
        let mut state = self.entry().lock();
        // One point per semaphore: a timeline's later value covers the
        // earlier ones.
        match state
            .releases
            .iter_mut()
            .find(|p| p.semaphore == point.semaphore)
        {
            Some(existing) => existing.value = existing.value.max(point.value),
            None => state.releases.push(point),
        }
    }

    /// Copies the visible pixels into memory (waits for `ready`, copies on
    /// the graphics queue into a host-visible buffer, waits for the copy).
    /// For tests and diagnostics.
    pub fn read_back(&self) -> Result<PlanarFrame, DecodeError> {
        let entry = self.entry();
        let (layout, visible, ready) = {
            let state = entry.lock();
            (state.layout, state.visible, state.ready)
        };
        let frame = read_planes(&self.device, entry, layout, visible, ready)?;
        entry.lock().layout = vk::ImageLayout::TRANSFER_SRC_OPTIMAL;
        Ok(frame)
    }
}

/// A 4:2:0 picture in memory, packed as ffmpeg's raw `nv12` (8 bits) or
/// `p010le` (10 bits) frames: the luma plane (`width × height` samples,
/// row after row), then the interleaved Cb/Cr plane (`ceil(width / 2) ×
/// ceil(height / 2)` pairs). 10-bit samples are little-endian `u16` with
/// the value in the upper 10 bits.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct PlanarFrame {
    /// Width in luma samples.
    pub width: u32,
    /// Height in luma samples.
    pub height: u32,
    /// 8 or 10.
    pub bit_depth: u8,
    /// The luma plane.
    pub luma: Vec<u8>,
    /// The interleaved chroma plane.
    pub chroma: Vec<u8>,
}

impl PlanarFrame {
    /// Bytes per sample (1 or 2).
    pub fn sample_size(&self) -> usize {
        if self.bit_depth > 8 { 2 } else { 1 }
    }

    /// The expected plane sizes `(luma, chroma)` in bytes.
    pub fn plane_sizes(width: u32, height: u32, bit_depth: u8) -> (usize, usize) {
        let sample = if bit_depth > 8 { 2 } else { 1 };
        let (w, h) = (width as usize, height as usize);
        let (cw, ch) = (w.div_ceil(2), h.div_ceil(2));
        (w * h * sample, cw * ch * 2 * sample)
    }

    /// Luma followed by chroma: one frame of ffmpeg's raw output.
    pub fn to_bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.luma.len() + self.chroma.len());
        bytes.extend_from_slice(&self.luma);
        bytes.extend_from_slice(&self.chroma);
        bytes
    }
}

/// How an image is created ([`create_image`]).
pub(crate) struct ImageSpec<'a> {
    pub format: vk::Format,
    pub extent: vk::Extent2D,
    pub layers: u32,
    pub usage: vk::ImageUsageFlags,
    pub tiling: vk::ImageTiling,
    /// The queue families sharing it (`CONCURRENT` with more than one).
    pub families: &'a [u32],
    /// The video profile for video images.
    pub profile: Option<ProfileDesc>,
}

/// Creates an image with dedicated device-local memory.
pub(crate) fn create_image(
    device: &VideoDevice,
    spec: &ImageSpec<'_>,
) -> Result<(vk::Image, vk::DeviceMemory), DecodeError> {
    let mut families: Vec<u32> = spec.families.to_vec();
    families.sort_unstable();
    families.dedup();
    let create = |list: Option<&mut vk::VideoProfileListInfoKHR<'_>>| {
        let mut info = vk::ImageCreateInfo::default()
            .image_type(vk::ImageType::TYPE_2D)
            .format(spec.format)
            .extent(vk::Extent3D {
                width: spec.extent.width,
                height: spec.extent.height,
                depth: 1,
            })
            .mip_levels(1)
            .array_layers(spec.layers.max(1))
            .samples(vk::SampleCountFlags::TYPE_1)
            .tiling(spec.tiling)
            .usage(spec.usage)
            .initial_layout(vk::ImageLayout::UNDEFINED);
        info = if families.len() > 1 {
            info.sharing_mode(vk::SharingMode::CONCURRENT)
                .queue_family_indices(&families)
        } else {
            info.sharing_mode(vk::SharingMode::EXCLUSIVE)
        };
        if let Some(list) = list {
            info = info.push_next(list);
        }
        // SAFETY: valid creation parameters; video images carry their
        // profile list as the specification requires.
        unsafe { device.device().create_image(&info, None) }
    };
    let image = match spec.profile {
        Some(desc) => caps::with_profile_list(desc, |list| create(Some(list)))?,
        None => create(None)?,
    };
    // SAFETY: the image was just created on this device.
    let requirements = unsafe { device.device().get_image_memory_requirements(image) };
    let allocated = device.allocate(
        requirements,
        vk::MemoryPropertyFlags::DEVICE_LOCAL,
        vk::MemoryPropertyFlags::empty(),
        Some(image),
    );
    let memory = match allocated {
        Ok(m) => m,
        Err(e) => {
            // SAFETY: the image is unused.
            unsafe { device.device().destroy_image(image, None) };
            return Err(e);
        }
    };
    // SAFETY: the memory was allocated for this image's requirements.
    if let Err(e) = unsafe { device.device().bind_image_memory(image, memory, 0) } {
        // SAFETY: both are unused.
        unsafe {
            device.device().destroy_image(image, None);
            device.device().free_memory(memory, None);
        }
        return Err(e.into());
    }
    Ok((image, memory))
}

/// A view of `image` restricted to `usage` (video pictures have no
/// `SAMPLED` view: sampling a 2-plane image needs a Y′CbCr conversion,
/// which is the consumer's business).
pub(crate) fn create_view(
    device: &VideoDevice,
    image: vk::Image,
    format: vk::Format,
    layers: u32,
    usage: vk::ImageUsageFlags,
) -> Result<vk::ImageView, DecodeError> {
    let mut usage_info = vk::ImageViewUsageCreateInfo::default().usage(usage);
    let info = vk::ImageViewCreateInfo::default()
        .image(image)
        .view_type(if layers > 1 {
            vk::ImageViewType::TYPE_2D_ARRAY
        } else {
            vk::ImageViewType::TYPE_2D
        })
        .format(format)
        .subresource_range(vk::ImageSubresourceRange {
            aspect_mask: vk::ImageAspectFlags::COLOR,
            base_mip_level: 0,
            level_count: 1,
            base_array_layer: 0,
            layer_count: layers.max(1),
        })
        .push_next(&mut usage_info);
    // SAFETY: the image belongs to this device and has `usage`.
    let view = unsafe { device.device().create_image_view(&info, None)? };
    Ok(view)
}

/// Creates a pooled output picture (session.rs): `usage` and `profile` as
/// the session's mode needs.
pub(crate) fn create_entry(
    device: &VideoDevice,
    spec: &ImageSpec<'_>,
    bit_depth: u8,
    decode_view_usage: Option<vk::ImageUsageFlags>,
    sync: Option<Arc<Timelines>>,
) -> Result<PictureEntry, DecodeError> {
    let (image, memory) = create_image(device, spec)?;
    let decode_view = match decode_view_usage {
        Some(usage) => match create_view(device, image, spec.format, 1, usage) {
            Ok(view) => view,
            Err(e) => {
                // SAFETY: both are unused.
                unsafe {
                    device.device().destroy_image(image, None);
                    device.device().free_memory(memory, None);
                }
                return Err(e);
            }
        },
        None => vk::ImageView::null(),
    };
    let state = Arc::new(Mutex::new(PictureState {
        layout: vk::ImageLayout::UNDEFINED,
        visible: vk::Rect2D {
            offset: vk::Offset2D::default(),
            extent: spec.extent,
        },
        ready: SemaphorePoint::NONE,
        releases: Vec::new(),
    }));
    device.register_picture(&state);
    Ok(PictureEntry {
        id: device.next_picture_id(),
        image: PictureImage {
            device: device.shared_fns(),
            image,
            memory,
            decode_view,
            upload: None,
        },
        format: spec.format,
        bit_depth,
        extent: spec.extent,
        state,
        _sync: sync,
    })
}

/// A host-visible buffer with its memory, destroyed on drop.
pub(crate) struct HostBuffer {
    device: ash::Device,
    pub buffer: vk::Buffer,
    pub memory: vk::DeviceMemory,
    pub size: u64,
    pub mapped: *mut u8,
}

// SAFETY: the mapping is plain memory owned by this value; it is only
// accessed through `&mut self` or before the buffer is handed to the GPU.
unsafe impl Send for HostBuffer {}

impl HostBuffer {
    /// A coherent, mapped buffer of `size` bytes with `usage`; `pnext` adds
    /// a video profile list for bitstream buffers.
    pub(crate) fn new(
        device: &VideoDevice,
        size: u64,
        usage: vk::BufferUsageFlags,
        profile: Option<ProfileDesc>,
        cached: bool,
    ) -> Result<HostBuffer, DecodeError> {
        let create = |list: Option<&mut vk::VideoProfileListInfoKHR<'_>>| {
            let mut info = vk::BufferCreateInfo::default()
                .size(size.max(1))
                .usage(usage)
                .sharing_mode(vk::SharingMode::EXCLUSIVE);
            if let Some(list) = list {
                info = info.push_next(list);
            }
            // SAFETY: valid creation parameters.
            unsafe { device.device().create_buffer(&info, None) }
        };
        let buffer = match profile {
            Some(desc) => caps::with_profile_list(desc, |list| create(Some(list)))?,
            None => create(None)?,
        };
        // SAFETY: the buffer was just created on this device.
        let requirements = unsafe { device.device().get_buffer_memory_requirements(buffer) };
        let preferred = if cached {
            vk::MemoryPropertyFlags::HOST_CACHED
        } else {
            vk::MemoryPropertyFlags::empty()
        };
        let memory = match device.allocate(
            requirements,
            preferred,
            vk::MemoryPropertyFlags::HOST_VISIBLE | vk::MemoryPropertyFlags::HOST_COHERENT,
            None,
        ) {
            Ok(m) => m,
            Err(e) => {
                // SAFETY: unused.
                unsafe { device.device().destroy_buffer(buffer, None) };
                return Err(e);
            }
        };
        // SAFETY: memory allocated for the buffer; mapped once for its
        // lifetime.
        let mapped = unsafe {
            device
                .device()
                .bind_buffer_memory(buffer, memory, 0)
                .and_then(|()| {
                    device.device().map_memory(
                        memory,
                        0,
                        vk::WHOLE_SIZE,
                        vk::MemoryMapFlags::empty(),
                    )
                })
        };
        let mapped = match mapped {
            Ok(p) => p.cast::<u8>(),
            Err(e) => {
                // SAFETY: unused.
                unsafe {
                    device.device().destroy_buffer(buffer, None);
                    device.device().free_memory(memory, None);
                }
                return Err(e.into());
            }
        };
        Ok(HostBuffer {
            device: device.device().clone(),
            buffer,
            memory,
            size,
            mapped,
        })
    }

    /// The mapped bytes.
    pub(crate) fn bytes_mut(&mut self) -> &mut [u8] {
        // SAFETY: the mapping covers `size` bytes and lives as long as
        // `self`; `&mut self` makes the access exclusive on the CPU side.
        unsafe { std::slice::from_raw_parts_mut(self.mapped, self.size as usize) }
    }

    /// Takes the objects out (they are then owned by the caller).
    fn into_raw(self) -> (vk::Buffer, vk::DeviceMemory) {
        let this = std::mem::ManuallyDrop::new(self);
        (this.buffer, this.memory)
    }
}

impl Drop for HostBuffer {
    fn drop(&mut self) {
        // SAFETY: the owner dropped it after the GPU finished with it.
        unsafe {
            self.device.destroy_buffer(self.buffer, None);
            self.device.free_memory(self.memory, None);
        }
    }
}

/// A one-shot command buffer of the graphics queue with its pool.
struct OneShot {
    device: ash::Device,
    pool: vk::CommandPool,
    cmd: vk::CommandBuffer,
}

impl OneShot {
    fn new(device: &VideoDevice) -> Result<OneShot, DecodeError> {
        let vk_device = device.device();
        let info = vk::CommandPoolCreateInfo::default()
            .flags(vk::CommandPoolCreateFlags::TRANSIENT)
            .queue_family_index(device.graphics_queue().family());
        // SAFETY: valid creation parameters.
        let pool = unsafe { vk_device.create_command_pool(&info, None)? };
        let alloc = vk::CommandBufferAllocateInfo::default()
            .command_pool(pool)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(1);
        // SAFETY: the pool was just created.
        let cmd = match unsafe { vk_device.allocate_command_buffers(&alloc) } {
            Ok(c) => c[0],
            Err(e) => {
                // SAFETY: unused.
                unsafe { vk_device.destroy_command_pool(pool, None) };
                return Err(e.into());
            }
        };
        let begin = vk::CommandBufferBeginInfo::default()
            .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
        // SAFETY: a fresh command buffer.
        if let Err(e) = unsafe { vk_device.begin_command_buffer(cmd, &begin) } {
            // SAFETY: unused.
            unsafe { vk_device.destroy_command_pool(pool, None) };
            return Err(e.into());
        }
        Ok(OneShot {
            device: vk_device.clone(),
            pool,
            cmd,
        })
    }

    fn into_pool(self) -> vk::CommandPool {
        std::mem::ManuallyDrop::new(self).pool
    }
}

impl Drop for OneShot {
    fn drop(&mut self) {
        // SAFETY: dropped only when not submitted, or after its submission
        // finished.
        unsafe { self.device.destroy_command_pool(self.pool, None) };
    }
}

/// Owned objects of a finished or abandoned one-shot submission.
struct Leftovers {
    device: ash::Device,
    pool: vk::CommandPool,
    buffer: vk::Buffer,
    memory: vk::DeviceMemory,
    semaphore: vk::Semaphore,
}

impl Drop for Leftovers {
    fn drop(&mut self) {
        // SAFETY: destroyed after the submission's point passed (or the
        // device was lost).
        unsafe {
            self.device.destroy_command_pool(self.pool, None);
            self.device.destroy_buffer(self.buffer, None);
            self.device.free_memory(self.memory, None);
            self.device.destroy_semaphore(self.semaphore, None);
        }
    }
}

fn full_range() -> vk::ImageSubresourceRange {
    vk::ImageSubresourceRange {
        aspect_mask: vk::ImageAspectFlags::COLOR,
        base_mip_level: 0,
        level_count: 1,
        base_array_layer: 0,
        layer_count: 1,
    }
}

/// A layout transition of a whole picture (synchronization2), ordered
/// after every earlier command of the queue.
pub(crate) fn picture_barrier<'a>(
    image: vk::Image,
    old: vk::ImageLayout,
    new: vk::ImageLayout,
    dst_stage: vk::PipelineStageFlags2,
    dst_access: vk::AccessFlags2,
) -> vk::ImageMemoryBarrier2<'a> {
    vk::ImageMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
        .dst_stage_mask(dst_stage)
        .dst_access_mask(dst_access)
        .old_layout(old)
        .new_layout(new)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .image(image)
        .subresource_range(full_range())
}

/// The plane regions of a visible rectangle: `(luma, chroma)` as offset
/// and extent in each plane's texels.
fn plane_regions(visible: vk::Rect2D, extent: vk::Extent2D) -> [(vk::Offset2D, vk::Extent2D); 2] {
    let x = visible.offset.x.max(0) as u32;
    let y = visible.offset.y.max(0) as u32;
    let w = visible.extent.width.min(extent.width.saturating_sub(x));
    let h = visible.extent.height.min(extent.height.saturating_sub(y));
    let (cx, cy) = (x / 2, y / 2);
    let cw = w.div_ceil(2).min((extent.width / 2).saturating_sub(cx));
    let ch = h.div_ceil(2).min((extent.height / 2).saturating_sub(cy));
    [
        (
            vk::Offset2D {
                x: x as i32,
                y: y as i32,
            },
            vk::Extent2D {
                width: w,
                height: h,
            },
        ),
        (
            vk::Offset2D {
                x: cx as i32,
                y: cy as i32,
            },
            vk::Extent2D {
                width: cw,
                height: ch,
            },
        ),
    ]
}

fn copy_region(
    buffer_offset: u64,
    aspect: vk::ImageAspectFlags,
    (offset, extent): (vk::Offset2D, vk::Extent2D),
) -> vk::BufferImageCopy {
    vk::BufferImageCopy {
        buffer_offset,
        buffer_row_length: 0,
        buffer_image_height: 0,
        image_subresource: vk::ImageSubresourceLayers {
            aspect_mask: aspect,
            mip_level: 0,
            base_array_layer: 0,
            layer_count: 1,
        },
        image_offset: vk::Offset3D {
            x: offset.x,
            y: offset.y,
            z: 0,
        },
        image_extent: vk::Extent3D {
            width: extent.width,
            height: extent.height,
            depth: 1,
        },
    }
}

/// Submits `shot` on the graphics queue waiting for `wait` and signalling
/// a fresh timeline to 1; returns that semaphore.
fn submit_one_shot(
    device: &VideoDevice,
    shot: &OneShot,
    wait: SemaphorePoint,
) -> Result<vk::Semaphore, DecodeError> {
    // SAFETY: recording finished.
    unsafe { device.device().end_command_buffer(shot.cmd)? };
    let semaphore = device.create_timeline(0)?;
    let waits: Vec<vk::SemaphoreSubmitInfo<'_>> = [wait]
        .iter()
        .filter(|p| p.is_some())
        .map(|p| {
            vk::SemaphoreSubmitInfo::default()
                .semaphore(p.semaphore)
                .value(p.value)
                .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        })
        .collect();
    let signals = [vk::SemaphoreSubmitInfo::default()
        .semaphore(semaphore)
        .value(1)
        .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)];
    let cmds = [vk::CommandBufferSubmitInfo::default().command_buffer(shot.cmd)];
    let submit = vk::SubmitInfo2::default()
        .wait_semaphore_infos(&waits)
        .command_buffer_infos(&cmds)
        .signal_semaphore_infos(&signals);
    if let Err(e) = device.graphics_queue().submit(&[submit], vk::Fence::null()) {
        // SAFETY: not submitted.
        unsafe { device.device().destroy_semaphore(semaphore, None) };
        return Err(e);
    }
    Ok(semaphore)
}

fn read_planes(
    device: &VideoDevice,
    entry: &PictureEntry,
    layout: vk::ImageLayout,
    visible: vk::Rect2D,
    ready: SemaphorePoint,
) -> Result<PlanarFrame, DecodeError> {
    device.collect_garbage();
    let regions = plane_regions(visible, entry.extent);
    let sample: u64 = if entry.bit_depth > 8 { 2 } else { 1 };
    let (luma, chroma) = (regions[0].1, regions[1].1);
    let luma_size = u64::from(luma.width) * u64::from(luma.height) * sample;
    let chroma_offset = luma_size.next_multiple_of(16);
    let chroma_size = u64::from(chroma.width) * u64::from(chroma.height) * 2 * sample;
    let mut buffer = HostBuffer::new(
        device,
        chroma_offset + chroma_size,
        vk::BufferUsageFlags::TRANSFER_DST,
        None,
        true,
    )?;
    let shot = OneShot::new(device)?;
    let vk_device = device.device();
    let barrier = [picture_barrier(
        entry.image.image,
        layout,
        vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
        vk::PipelineStageFlags2::COPY,
        vk::AccessFlags2::TRANSFER_READ,
    )];
    let copies = [
        copy_region(0, vk::ImageAspectFlags::PLANE_0, regions[0]),
        copy_region(chroma_offset, vk::ImageAspectFlags::PLANE_1, regions[1]),
    ];
    let host = [vk::BufferMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::COPY)
        .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::HOST)
        .dst_access_mask(vk::AccessFlags2::HOST_READ)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .buffer(buffer.buffer)
        .offset(0)
        .size(vk::WHOLE_SIZE)];
    // SAFETY: recording into a fresh command buffer; the image and buffer
    // belong to this device, the regions lie inside both.
    unsafe {
        vk_device.cmd_pipeline_barrier2(
            shot.cmd,
            &vk::DependencyInfo::default().image_memory_barriers(&barrier),
        );
        vk_device.cmd_copy_image_to_buffer(
            shot.cmd,
            entry.image.image,
            vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
            buffer.buffer,
            &copies,
        );
        vk_device.cmd_pipeline_barrier2(
            shot.cmd,
            &vk::DependencyInfo::default().buffer_memory_barriers(&host),
        );
    }
    let semaphore = submit_one_shot(device, &shot, ready)?;
    let done = match device.wait_semaphore(semaphore, 1, Some(GPU_WAIT)) {
        Ok(done) => done,
        Err(e) => {
            abandon(device, shot, buffer, semaphore);
            return Err(e);
        }
    };
    if !done {
        abandon(device, shot, buffer, semaphore);
        return Err(DecodeError::Vulkan(hyperwm_vulkan::Error::Vk(
            vk::Result::TIMEOUT,
        )));
    }
    let bytes = buffer.bytes_mut();
    let luma_bytes = bytes[..luma_size as usize].to_vec();
    let chroma_bytes =
        bytes[chroma_offset as usize..(chroma_offset + chroma_size) as usize].to_vec();
    drop(shot);
    drop(buffer);
    // SAFETY: the submission that signals it finished.
    unsafe { vk_device.destroy_semaphore(semaphore, None) };
    Ok(PlanarFrame {
        width: luma.width,
        height: luma.height,
        bit_depth: entry.bit_depth,
        luma: luma_bytes,
        chroma: chroma_bytes,
    })
}

/// Hands a submission's objects to the deferred list (its wait failed or
/// timed out).
fn abandon(device: &VideoDevice, shot: OneShot, buffer: HostBuffer, semaphore: vk::Semaphore) {
    let (buffer, memory) = buffer.into_raw();
    let leftovers = Leftovers {
        device: device.device().clone(),
        pool: shot.into_pool(),
        buffer,
        memory,
        semaphore,
    };
    device.defer_destroy(
        vec![SemaphorePoint {
            semaphore,
            value: 1,
        }],
        Box::new(leftovers),
    );
}

fn invalid(what: String) -> DecodeError {
    DecodeError::Unsupported(what)
}

/// Uploads `frame` into a new picture of `device` (not pooled; dropping it
/// destroys it): `SAMPLED | TRANSFER_SRC | TRANSFER_DST` usage, no video
/// profile, the visible rectangle the whole image. Its `ready` point
/// signals when the upload finished. For the player's conversion tests,
/// which run without a decoder (lavapipe).
///
/// The image's extent is the frame's size rounded up to even numbers
/// (4:2:0 images have even sizes); the visible rectangle is the frame's
/// size. It is left in `SHADER_READ_ONLY_OPTIMAL`. A frame whose bit depth
/// is not 8 or 10, whose size is 0 or whose planes do not have
/// [`PlanarFrame::plane_sizes`] is [`DecodeError::Unsupported`].
pub fn upload_picture(
    device: &VideoDevice,
    frame: &PlanarFrame,
) -> Result<OutputPicture, DecodeError> {
    if frame.bit_depth != 8 && frame.bit_depth != 10 {
        return Err(invalid(format!("a {}-bit picture upload", frame.bit_depth)));
    }
    if frame.width == 0 || frame.height == 0 {
        return Err(invalid("an empty picture upload".to_owned()));
    }
    let (luma_size, chroma_size) =
        PlanarFrame::plane_sizes(frame.width, frame.height, frame.bit_depth);
    if frame.luma.len() != luma_size || frame.chroma.len() != chroma_size {
        return Err(invalid(format!(
            "a picture upload with planes of {} and {} bytes for {}×{} at {} bits",
            frame.luma.len(),
            frame.chroma.len(),
            frame.width,
            frame.height,
            frame.bit_depth
        )));
    }
    device.collect_garbage();
    let format = caps::planar_format(frame.bit_depth);
    let extent = vk::Extent2D {
        width: frame.width.next_multiple_of(2),
        height: frame.height.next_multiple_of(2),
    };
    let families = [device.graphics_queue().family()];
    let mut entry = create_entry(
        device,
        &ImageSpec {
            format,
            extent,
            layers: 1,
            usage: vk::ImageUsageFlags::SAMPLED
                | vk::ImageUsageFlags::TRANSFER_SRC
                | vk::ImageUsageFlags::TRANSFER_DST,
            tiling: vk::ImageTiling::OPTIMAL,
            families: &families,
            profile: None,
        },
        frame.bit_depth,
        None,
        None,
    )?;
    let chroma_offset = (luma_size as u64).next_multiple_of(16);
    let mut staging = HostBuffer::new(
        device,
        chroma_offset + chroma_size as u64,
        vk::BufferUsageFlags::TRANSFER_SRC,
        None,
        false,
    )?;
    {
        let bytes = staging.bytes_mut();
        bytes[..luma_size].copy_from_slice(&frame.luma);
        bytes[chroma_offset as usize..chroma_offset as usize + chroma_size]
            .copy_from_slice(&frame.chroma);
    }
    let visible = vk::Rect2D {
        offset: vk::Offset2D::default(),
        extent: vk::Extent2D {
            width: frame.width,
            height: frame.height,
        },
    };
    let regions = plane_regions(visible, extent);
    let shot = OneShot::new(device)?;
    let vk_device = device.device();
    let image = entry.image.image;
    let to_dst = [picture_barrier(
        image,
        vk::ImageLayout::UNDEFINED,
        vk::ImageLayout::TRANSFER_DST_OPTIMAL,
        vk::PipelineStageFlags2::COPY,
        vk::AccessFlags2::TRANSFER_WRITE,
    )];
    let to_read = [vk::ImageMemoryBarrier2::default()
        .src_stage_mask(vk::PipelineStageFlags2::COPY)
        .src_access_mask(vk::AccessFlags2::TRANSFER_WRITE)
        .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
        .dst_access_mask(vk::AccessFlags2::MEMORY_READ)
        .old_layout(vk::ImageLayout::TRANSFER_DST_OPTIMAL)
        .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
        .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
        .image(image)
        .subresource_range(full_range())];
    let copies = [
        copy_region(0, vk::ImageAspectFlags::PLANE_0, regions[0]),
        copy_region(chroma_offset, vk::ImageAspectFlags::PLANE_1, regions[1]),
    ];
    // SAFETY: recording into a fresh command buffer; the regions lie inside
    // the image and the staging buffer.
    unsafe {
        vk_device.cmd_pipeline_barrier2(
            shot.cmd,
            &vk::DependencyInfo::default().image_memory_barriers(&to_dst),
        );
        vk_device.cmd_copy_buffer_to_image(
            shot.cmd,
            staging.buffer,
            image,
            vk::ImageLayout::TRANSFER_DST_OPTIMAL,
            &copies,
        );
        vk_device.cmd_pipeline_barrier2(
            shot.cmd,
            &vk::DependencyInfo::default().image_memory_barriers(&to_read),
        );
    }
    let semaphore = submit_one_shot(device, &shot, SemaphorePoint::NONE)?;
    let (buffer, memory) = staging.into_raw();
    entry.image.upload = Some(Upload {
        buffer,
        memory,
        command_pool: shot.into_pool(),
        semaphore,
    });
    entry.set_written(
        SemaphorePoint {
            semaphore,
            value: 1,
        },
        vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL,
        visible,
    );
    Ok(OutputPicture::from_entry(device, entry, None))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plane_sizes_match_ffmpeg_raw_frames() {
        // nv12 256×144: 36864 luma bytes + 18432 chroma bytes.
        assert_eq!(PlanarFrame::plane_sizes(256, 144, 8), (36864, 18432));
        // Odd sizes round the chroma plane up.
        assert_eq!(PlanarFrame::plane_sizes(33, 17, 8), (561, 17 * 9 * 2));
        // p010le doubles both.
        assert_eq!(PlanarFrame::plane_sizes(4, 2, 10), (16, 8));
    }

    #[test]
    fn chroma_regions_cover_odd_sizes() {
        let extent = vk::Extent2D {
            width: 34,
            height: 18,
        };
        let visible = vk::Rect2D {
            offset: vk::Offset2D::default(),
            extent: vk::Extent2D {
                width: 33,
                height: 17,
            },
        };
        let [(_, luma), (_, chroma)] = plane_regions(visible, extent);
        assert_eq!((luma.width, luma.height), (33, 17));
        assert_eq!((chroma.width, chroma.height), (17, 9));
        // A cropped picture (H.264 frame cropping by 2 lines at the top).
        let visible = vk::Rect2D {
            offset: vk::Offset2D { x: 0, y: 2 },
            extent: vk::Extent2D {
                width: 34,
                height: 16,
            },
        };
        let [(lo, luma), (co, chroma)] = plane_regions(visible, extent);
        assert_eq!((lo.y, luma.height), (2, 16));
        assert_eq!((co.y, chroma.height), (1, 8));
    }

    #[test]
    fn output_pictures_are_send_and_sync() {
        fn assert_send_sync<T: Send + Sync>() {}
        assert_send_sync::<OutputPicture>();
    }

    #[test]
    fn pools_hand_out_and_wait() {
        let pool = Pool::new(1);
        assert_eq!(pool.free(), 1);
        assert!(matches!(
            pool.acquire(Duration::ZERO),
            Some(Acquired::Create)
        ));
        assert_eq!(pool.free(), 0);
        assert!(pool.acquire(Duration::from_millis(10)).is_none());
        assert!(!pool.wait_free(Duration::from_millis(10)));
        pool.creation_failed();
        assert!(pool.wait_free(Duration::ZERO));
        assert!(pool.close().is_empty());
    }
}
