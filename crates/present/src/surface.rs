// Ported from Mesa 26.2.0-devel (MIT):
//   src/vulkan/wsi/wsi_common_wayland.c (wsi_wl_surface_init and the
//   surface dmabuf feedback, wsi_wl_image_init, buffer_handle_release,
//   wsi_wl_swapchain_acquire_next_image_{explicit,implicit},
//   wsi_wl_swapchain_queue_present, presentation feedback and frame
//   callbacks, wsi_wl_swapchain_update_colorspace)
//   src/vulkan/wsi/wsi_common_drm.c (wsi_signal_dma_buf_from_semaphore,
//   wsi_create_sync_for_dma_buf_wait, wsi_drm_wait_for_explicit_sync_release,
//   the dma-buf sync file import/export check)
// See LICENSES/MIT-mesa.txt.
//
// PORT: no VkSwapchainKHR: a ring of `Image`s handed out as `Frame`s; the
//       renderer signals the frame's binary semaphore, which is exported as
//       a sync file (Mesa: the WSI's own semaphores).
// PORT: explicit sync uses one timeline per image (Mesa: two per image,
//       acquire and release) with points 2k+1 (acquire) and 2k+2 (release)
//       for the image's k-th presentation; a buffer is free when its
//       release point has signalled (Mesa also accepts a materialised point
//       and waits on the GPU). A timeline shared by several images would be
//       wrong: a signalled point implies every earlier point, so the next
//       image's acquire point would mark the previous image released.
// PORT: acquire never blocks: without a free buffer it returns None and the
//       release handler fires later (wl_buffer.release, or a syncobj
//       eventfd registered with the event loop for explicit sync).
// PORT: frame pacing follows the toolkit: frame callbacks are requested by
//       the caller (`request_frame`), FIFO barriers and commit timestamps
//       are set when the compositor has the protocols; no present modes.
// PORT: colour: a parametric image description set when it is ready
//       (Mesa maps VkColorSpaceKHR and HDR metadata instead).
// PORT: dmabufs without VK_EXT_image_drm_format_modifier are linear images
//       (Mesa's prime blit path is not ported).

use std::cell::{Cell, RefCell};
use std::os::fd::{AsFd, OwnedFd};
use std::rc::{Rc, Weak};
use std::time::Duration;

use hypertk_core::Registration;
use hypertk_core::geom::IRect;
use hypertk_protocols::{
    BindError, color_management_v1, commit_timing_v1, fifo_v1, fractional_scale_v1,
    linux_dmabuf_v1, linux_drm_syncobj_v1, presentation_time, viewporter, wayland,
};
use hypertk_vk::drm::{dmabuf_sync, sync_file};
use hypertk_vk::format::{self, DRM_FORMAT_MOD_LINEAR, fourcc};
use hypertk_vk::{
    BinarySemaphore, CommandPool, Context, DrmDevice, Fence, Image, ImageDesc, Syncobj, vk,
};
use hyperwm_utils::memory::Sp;

use crate::context::{ContextInner, PresentContext, listen_feedback};
use crate::feedback::{FeedbackBuilder, choose_format, sets_of_modifiers_are_the_same};
use crate::shm::ShmMemory;
use crate::{
    Error, Frame, FrameTiming, ImageDescription, Presented, Scale, SurfaceOptions, SyncMode,
    TransferFunction,
};

/// The frame interval assumed without presentation feedback (60 Hz).
const DEFAULT_REFRESH: Duration = Duration::from_nanos(16_666_667);
/// The longest CPU wait for a render (fence-wait and shm modes).
const RENDER_TIMEOUT: Duration = Duration::from_secs(10);
/// `wl_surface.damage_buffer` exists from version 4.
const WL_SURFACE_DAMAGE_BUFFER_SINCE_VERSION: u32 = 4;
/// Usage of presented images.
const IMAGE_USAGE: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(
    vk::ImageUsageFlags::COLOR_ATTACHMENT.as_raw()
        | vk::ImageUsageFlags::TRANSFER_DST.as_raw()
        | vk::ImageUsageFlags::TRANSFER_SRC.as_raw(),
);

/// Explicit sync objects of a surface.
struct Explicit {
    /// The render node the images' timelines live on.
    device: DrmDevice,
    surface_object: Sp<linux_drm_syncobj_v1::CcWpLinuxDrmSyncobjSurfaceV1>,
    eventfd: OwnedFd,
}

/// The explicit sync timeline of one image (Mesa's `wsi_wl_image`
/// `explicit_sync` syncobjs, merged into one timeline per image).
struct ImageTimeline {
    syncobj: Syncobj,
    object: Sp<linux_drm_syncobj_v1::CcWpLinuxDrmSyncobjTimelineV1>,
    /// The last point used (acquire points are odd, release points even).
    last_point: u64,
}

impl ImageTimeline {
    /// Creates a timeline on the render node and imports it once
    /// (`import_timeline`).
    fn new(ctx: &ContextInner, explicit: &Explicit) -> Result<ImageTimeline, Error> {
        let manager = ctx
            .syncobj_manager
            .as_ref()
            .expect("explicit sync without wp_linux_drm_syncobj_manager_v1");
        let syncobj = Syncobj::create(&explicit.device)?;
        let fd = syncobj.export()?;
        let object = linux_drm_syncobj_v1::CcWpLinuxDrmSyncobjTimelineV1::new(
            manager
                .send_import_timeline(fd.as_fd())
                .ok_or_else(|| std::io::Error::from_raw_os_error(libc::EPIPE))?,
        );
        Ok(ImageTimeline {
            syncobj,
            object,
            last_point: 0,
        })
    }
}

/// What the images are allocated with.
#[derive(Clone, Debug, PartialEq)]
struct Allocation {
    fourcc: u32,
    vk_format: vk::Format,
    modifiers: Vec<u64>,
    /// The compositor's modifiers for the format when it was chosen (the
    /// set a new feedback is compared with).
    compositor_modifiers: Vec<u64>,
    size: (u32, u32),
}

/// The memory of a ring buffer.
enum Backing {
    /// A dmabuf: the first plane's fd (implicit sync ioctls).
    Dmabuf { fd: OwnedFd },
    /// A memfd shared with `wl_shm`.
    Shm { memory: ShmMemory, stride: usize },
}

/// One buffer of the ring (`struct wsi_wl_image`).
struct RingBuffer {
    image: Rc<Image>,
    wl_buffer: Sp<wayland::CcWlBuffer>,
    backing: Backing,
    render_done: BinarySemaphore,
    /// Implicit sync: the dmabuf's pending fences before reuse.
    acquire_wait: Option<BinarySemaphore>,
    /// Held by the compositor (until `wl_buffer.release`; not used with
    /// explicit sync).
    busy: Rc<Cell<bool>>,
    /// `present_count` when it was last presented.
    presented_at: Option<u64>,
    /// Explicit sync: the release point of its last presentation.
    release_point: u64,
    /// Explicit sync: the image's timeline.
    timeline: Option<ImageTimeline>,
    /// Shared with the [`Frame`] handed out for it: true while that frame
    /// was neither presented nor dropped.
    acquired: Rc<Cell<bool>>,
}

/// Mutable state of a surface.
struct State {
    sync_mode: SyncMode,
    logical: (u32, u32),
    scale: Scale,
    /// The buffer scale last sent (no viewporter).
    sent_buffer_scale: i32,
    /// The viewport destination last sent.
    sent_destination: Option<(i32, i32)>,
    allocation: Option<Allocation>,
    /// Reallocate on the next acquire (the feedback changed).
    reallocate: bool,
    buffers: Vec<RingBuffer>,
    /// Counts ring allocations; a [`Frame`] of an earlier ring is stale.
    generation: u64,
    present_count: u64,
    explicit: Option<Explicit>,
    /// Whether the dma-buf sync file ioctls work (checked once).
    implicit_checked: bool,
    cpu_wait: Option<CpuWait>,
    frame_requested: bool,
    frame_callbacks: Vec<(Sp<wayland::CcWlCallback>, Rc<Cell<bool>>)>,
    presentation_feedbacks: Vec<(
        Sp<presentation_time::CcWpPresentationFeedback>,
        Rc<Cell<bool>>,
    )>,
    /// The target time of the frame being drawn (commit timing).
    target_time: Option<Duration>,
    viewport: Option<Sp<viewporter::CcWpViewport>>,
    fractional: Option<Sp<fractional_scale_v1::CcWpFractionalScaleV1>>,
    fifo: Option<Sp<fifo_v1::CcWpFifoV1>>,
    timer: Option<Sp<commit_timing_v1::CcWpCommitTimerV1>>,
    surface_feedback: Option<Sp<linux_dmabuf_v1::CcZwpLinuxDmabufFeedbackV1>>,
    color_surface: Option<Sp<color_management_v1::CcWpColorManagementSurfaceV1>>,
    image_description: Option<Sp<color_management_v1::CcWpImageDescriptionV1>>,
}

type Handler<T> = RefCell<Option<Rc<dyn Fn(T)>>>;

/// Shared between the surface and its protocol callbacks.
struct Shared {
    ctx: Rc<ContextInner>,
    vulkan: Context,
    surface: Sp<wayland::CcWlSurface>,
    options: SurfaceOptions,
    state: RefCell<State>,
    surface_feedback: Rc<RefCell<FeedbackBuilder>>,
    last_presented: Cell<Option<Presented>>,
    waiting_for_release: Cell<bool>,
    release_registration: RefCell<Option<Registration>>,
    scale_handler: Handler<Scale>,
    frame_handler: Handler<FrameTiming>,
    release_handler: RefCell<Option<Rc<dyn Fn()>>>,
}

impl Drop for RingBuffer {
    fn drop(&mut self) {
        // Batch 2 (tk-windows): the compositor drops its import of the
        // buffer (and the image's timeline) when the ring goes; before,
        // every reallocation left the old buffers alive in the compositor.
        self.wl_buffer.send_destroy();
        if let Some(timeline) = &self.timeline {
            timeline.object.send_destroy();
        }
    }
}

impl Drop for Shared {
    fn drop(&mut self) {
        // The GPU may still render into or read the images.
        if !self.state.get_mut().buffers.is_empty() {
            let _ = self.vulkan.graphics_queue().wait_idle();
        }
    }
}

impl Shared {
    /// Calls the release handler when `acquire` had returned `None`.
    fn buffer_released(&self) {
        if self.waiting_for_release.replace(false) {
            let handler = self.release_handler.borrow().clone();
            if let Some(h) = handler {
                h();
            }
        }
    }

    fn set_scale(&self, scale: Scale) {
        if scale.0 == 0 {
            return;
        }
        let changed = {
            let mut state = self.state.borrow_mut();
            let changed = state.scale != scale;
            state.scale = scale;
            changed
        };
        if changed {
            let handler = self.scale_handler.borrow().clone();
            if let Some(h) = handler {
                h(scale);
            }
        }
    }
}

/// A `wl_surface` that shows Vulkan images.
pub struct PresentSurface {
    shared: Rc<Shared>,
}

/// Sets up explicit sync (`wp_linux_drm_syncobj_manager_v1`) for a surface:
/// a timeline on the render node, imported once, and the surface object.
fn setup_explicit(
    ctx: &ContextInner,
    vulkan: &Context,
    surface: &wayland::CcWlSurface,
) -> Option<Explicit> {
    let manager = ctx.syncobj_manager.as_ref()?;
    if !vulkan.extensions().semaphore_sync_fd {
        return None;
    }
    let node = vulkan.info().render_node.or_else(|| ctx.main_device())?;
    let device = match DrmDevice::open(node) {
        Ok(d) => d,
        Err(e) => {
            log::info!("explicit sync unavailable: cannot open the render node: {e}");
            return None;
        }
    };
    if !device.supports_syncobj_timeline() {
        log::info!("explicit sync unavailable: no syncobj timelines on {node:?}");
        return None;
    }
    let surface_object =
        linux_drm_syncobj_v1::CcWpLinuxDrmSyncobjSurfaceV1::new(manager.send_get_surface(surface)?);
    let eventfd = rustix::event::eventfd(
        0,
        rustix::event::EventfdFlags::CLOEXEC | rustix::event::EventfdFlags::NONBLOCK,
    )
    .ok()?;
    Some(Explicit {
        device,
        surface_object,
        eventfd,
    })
}

/// What a CPU wait for the render needs (fence-wait and shm modes): a
/// fence and a command buffer with a barrier that makes the render's writes
/// visible to the host (the shm copy reads the mapped image).
struct CpuWait {
    fence: Fence,
    _pool: CommandPool,
    cmd: vk::CommandBuffer,
}

impl CpuWait {
    fn new(vulkan: &Context) -> Result<CpuWait, Error> {
        let fence = Fence::new(vulkan, false)?;
        let pool = CommandPool::new(vulkan, vulkan.graphics_queue().family())?;
        let cmd = pool.allocate()?;
        let device = vulkan.device();
        let begin = vk::CommandBufferBeginInfo::default();
        let barrier = [vk::MemoryBarrier2::default()
            .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            .src_access_mask(vk::AccessFlags2::MEMORY_WRITE)
            .dst_stage_mask(vk::PipelineStageFlags2::HOST)
            .dst_access_mask(vk::AccessFlags2::HOST_READ)];
        let dependency = vk::DependencyInfo::default().memory_barriers(&barrier);
        // SAFETY: a fresh command buffer of `pool`, recorded once and only
        // resubmitted after the fence showed the previous use complete.
        unsafe {
            device
                .begin_command_buffer(cmd, &begin)
                .map_err(hypertk_vk::Error::from)?;
            device.cmd_pipeline_barrier2(cmd, &dependency);
            device
                .end_command_buffer(cmd)
                .map_err(hypertk_vk::Error::from)?;
        }
        Ok(CpuWait {
            fence,
            _pool: pool,
            cmd,
        })
    }

    /// Waits on the CPU for a binary semaphore: a submission waits for it
    /// and signals the fence.
    fn wait(&self, vulkan: &Context, semaphore: vk::Semaphore) -> Result<(), Error> {
        self.fence.reset()?;
        let wait = [vk::SemaphoreSubmitInfo::default()
            .semaphore(semaphore)
            .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)];
        let cmds = [vk::CommandBufferSubmitInfo::default().command_buffer(self.cmd)];
        let submit = [vk::SubmitInfo2::default()
            .wait_semaphore_infos(&wait)
            .command_buffer_infos(&cmds)];
        vulkan.graphics_queue().submit(&submit, self.fence.raw)?;
        if !self.fence.wait(Some(RENDER_TIMEOUT))? {
            return Err(Error::Io(std::io::Error::new(
                std::io::ErrorKind::TimedOut,
                "the render did not finish within 10 s",
            )));
        }
        Ok(())
    }
}

impl PresentSurface {
    /// Takes over the presentation of `surface`: per-surface dmabuf feedback,
    /// syncobj surface, viewport, fractional scale and presentation objects.
    /// Buffers are allocated on the first [`PresentSurface::acquire`] after a
    /// size is known. Sets the surface's `preferred_buffer_scale` handler.
    pub fn new(
        ctx: &PresentContext,
        vulkan: &Context,
        surface: Sp<wayland::CcWlSurface>,
        options: SurfaceOptions,
    ) -> Result<PresentSurface, Error> {
        let inner = ctx.inner.clone();
        let caps = inner.capabilities();
        let exts = vulkan.extensions();
        let dmabuf_possible = !options.force_shm && caps.dmabuf && exts.dmabuf;
        let mut explicit = None;
        let sync_mode = if dmabuf_possible {
            explicit = setup_explicit(&inner, vulkan, &surface);
            if explicit.is_some() {
                SyncMode::Explicit
            } else if exts.semaphore_sync_fd {
                SyncMode::Implicit
            } else {
                SyncMode::FenceWait
            }
        } else {
            if inner.shm.is_none() {
                return Err(Error::Bind(BindError::Missing("wl_shm")));
            }
            SyncMode::Shm
        };
        log::info!("surface presents with {sync_mode:?}");

        let viewport = inner.viewporter.as_ref().and_then(|v| {
            v.send_get_viewport(&surface)
                .map(viewporter::CcWpViewport::new)
        });
        // Fractional scales need the viewport to map buffers back.
        let fractional = if viewport.is_some() {
            inner.fractional_scale.as_ref().and_then(|m| {
                m.send_get_fractional_scale(&surface)
                    .map(fractional_scale_v1::CcWpFractionalScaleV1::new)
            })
        } else {
            None
        };
        let fifo = inner
            .fifo
            .as_ref()
            .and_then(|m| m.send_get_fifo(&surface).map(fifo_v1::CcWpFifoV1::new));
        let timer = inner.commit_timing.as_ref().and_then(|m| {
            m.send_get_timer(&surface)
                .map(commit_timing_v1::CcWpCommitTimerV1::new)
        });
        let surface_feedback_object = if dmabuf_possible {
            inner.dmabuf.as_ref().and_then(|d| {
                d.send_get_surface_feedback(&surface)
                    .map(linux_dmabuf_v1::CcZwpLinuxDmabufFeedbackV1::new)
            })
        } else {
            None
        };

        let state = State {
            sync_mode,
            logical: (0, 0),
            scale: Scale::ONE,
            sent_buffer_scale: 1,
            sent_destination: None,
            allocation: None,
            reallocate: false,
            buffers: Vec::new(),
            generation: 0,
            present_count: 0,
            explicit,
            implicit_checked: false,
            cpu_wait: None,
            frame_requested: false,
            frame_callbacks: Vec::new(),
            presentation_feedbacks: Vec::new(),
            target_time: None,
            viewport,
            fractional,
            fifo,
            timer,
            surface_feedback: None,
            color_surface: None,
            image_description: None,
        };
        let shared = Rc::new(Shared {
            ctx: inner.clone(),
            vulkan: vulkan.clone(),
            surface,
            options: options.clone(),
            state: RefCell::new(state),
            surface_feedback: Rc::new(RefCell::new(FeedbackBuilder::default())),
            last_presented: Cell::new(None),
            waiting_for_release: Cell::new(false),
            release_registration: RefCell::new(None),
            scale_handler: RefCell::new(None),
            frame_handler: RefCell::new(None),
            release_handler: RefCell::new(None),
        });
        let weak = Rc::downgrade(&shared);

        // Scale: fractional when bound, else the integer preferred scale.
        let has_fractional = shared.state.borrow().fractional.is_some();
        if let Some(fractional) = shared.state.borrow().fractional.as_ref() {
            let w = weak.clone();
            fractional.set_preferred_scale(move |_, scale| {
                if let Some(s) = w.upgrade() {
                    s.set_scale(Scale(scale));
                }
            });
        }
        {
            let w = weak.clone();
            shared.surface.set_preferred_buffer_scale(move |_, factor| {
                if has_fractional || factor <= 0 {
                    return;
                }
                if let Some(s) = w.upgrade() {
                    s.set_scale(Scale(factor as u32 * 120));
                }
            });
        }

        // Surface feedback (surface_dmabuf_feedback_done): reallocate when
        // the chosen format's modifier set changed.
        if let Some(object) = surface_feedback_object {
            let w = weak.clone();
            listen_feedback(&object, shared.surface_feedback.clone(), move |feedback| {
                let Some(s) = w.upgrade() else { return };
                let mut state = s.state.borrow_mut();
                let Some(allocation) = state.allocation.as_ref() else {
                    return;
                };
                if let Some(modifiers) = feedback.modifiers_for(allocation.fourcc)
                    && !sets_of_modifiers_are_the_same(&modifiers, &allocation.compositor_modifiers)
                {
                    log::debug!("surface feedback changed the modifiers: reallocating");
                    state.reallocate = true;
                }
            });
            shared.state.borrow_mut().surface_feedback = Some(object);
        }

        // Explicit sync: the release eventfd in the event loop.
        let eventfd_registration = {
            let state = shared.state.borrow();
            match state.explicit.as_ref() {
                Some(explicit) => {
                    let w = weak.clone();
                    let fd = explicit.eventfd.try_clone()?;
                    Some(inner.event_loop.add_fd(
                        explicit.eventfd.as_fd(),
                        hypertk_core::Interest::READABLE,
                        move |_| {
                            let mut counter = [0u8; 8];
                            while rustix::io::read(&fd, &mut counter).is_ok() {}
                            if let Some(s) = w.upgrade() {
                                s.buffer_released();
                            }
                        },
                    )?)
                }
                None => None,
            }
        };
        *shared.release_registration.borrow_mut() = eventfd_registration;

        let surface = PresentSurface { shared };
        if let Some(description) = options.image_description {
            surface.apply_image_description(Some(description));
        }
        Ok(surface)
    }

    /// The surface.
    pub fn surface(&self) -> &Sp<wayland::CcWlSurface> {
        &self.shared.surface
    }

    /// How buffers are synchronised.
    pub fn sync_mode(&self) -> SyncMode {
        self.shared.state.borrow().sync_mode
    }

    /// Sets the logical size (from the role's configure). Buffers are
    /// reallocated when the buffer size changes.
    pub fn set_logical_size(&mut self, width: u32, height: u32) {
        self.shared.state.borrow_mut().logical = (width, height);
    }

    /// The logical size.
    pub fn logical_size(&self) -> (u32, u32) {
        self.shared.state.borrow().logical
    }

    /// The preferred scale.
    pub fn scale(&self) -> Scale {
        self.shared.state.borrow().scale
    }

    /// The buffer size: the logical size through [`Scale::apply`].
    pub fn buffer_size(&self) -> (u32, u32) {
        let state = self.shared.state.borrow();
        buffer_size(&state)
    }

    /// Called when the preferred scale changes (redraw at the new scale).
    pub fn set_scale_handler(&self, handler: impl Fn(Scale) + 'static) {
        *self.shared.scale_handler.borrow_mut() = Some(Rc::new(handler));
    }

    /// Called when the next frame should be drawn (a frame callback
    /// requested with [`PresentSurface::request_frame`] arrived).
    pub fn set_frame_handler(&self, handler: impl Fn(FrameTiming) + 'static) {
        *self.shared.frame_handler.borrow_mut() = Some(Rc::new(handler));
    }

    /// Called when a buffer becomes free while [`PresentSurface::acquire`]
    /// had returned `None`.
    pub fn set_release_handler(&self, handler: impl Fn() + 'static) {
        *self.shared.release_handler.borrow_mut() = Some(Rc::new(handler));
    }

    /// Requests a frame callback with the next commit (while animating).
    pub fn request_frame(&mut self) {
        self.shared.state.borrow_mut().frame_requested = true;
    }

    /// A free buffer of the current size; `None` when the compositor holds
    /// all of them (wait for the release handler). Fails with `InvalidInput`
    /// while no logical size is set.
    pub fn acquire(&mut self) -> Result<Option<Frame>, Error> {
        let shared = &self.shared;
        let mut state = shared.state.borrow_mut();
        let size = buffer_size(&state);
        if size.0 == 0 || size.1 == 0 {
            return Err(Error::Io(std::io::Error::new(
                std::io::ErrorKind::InvalidInput,
                "acquire before a logical size was set",
            )));
        }
        let needs_allocation = state.reallocate
            || state.buffers.is_empty()
            || state.allocation.as_ref().is_none_or(|a| a.size != size);
        if needs_allocation {
            if state.buffers.iter().any(|b| b.acquired.get()) {
                // Frames of the old size are still out; drop them with the ring.
                log::debug!("reallocating while frames are acquired; they are discarded");
            }
            self.allocate(&mut state, size)?;
        }

        // Which buffers are free.
        let explicit_mode = state.sync_mode == SyncMode::Explicit;
        let mut free = Vec::with_capacity(state.buffers.len());
        for b in &state.buffers {
            let is_free = !b.acquired.get()
                && match b.timeline.as_ref() {
                    Some(timeline) if explicit_mode => {
                        b.release_point <= timeline.syncobj.query()?
                    }
                    _ => !b.busy.get(),
                };
            free.push(is_free);
        }
        // The one presented longest ago (never presented first).
        let index = state
            .buffers
            .iter()
            .enumerate()
            .filter(|&(i, _)| free[i])
            .min_by_key(|(_, b)| b.presented_at.map_or(0, |p| p + 1))
            .map(|(i, _)| i);
        let Some(index) = index else {
            shared.waiting_for_release.set(true);
            if let Some(explicit) = state.explicit.as_ref().filter(|_| explicit_mode) {
                for b in state.buffers.iter().filter(|b| !b.acquired.get()) {
                    if let Some(timeline) = b.timeline.as_ref() {
                        timeline.syncobj.signal_eventfd(
                            b.release_point,
                            explicit.eventfd.as_fd(),
                            false,
                        )?;
                    }
                }
            }
            return Ok(None);
        };
        shared.waiting_for_release.set(false);

        let sync_mode = state.sync_mode;
        let present_count = state.present_count;
        let scale = state.scale.factor();
        let generation = state.generation;
        let buffer = &mut state.buffers[index];
        buffer.acquired.set(true);
        let age = buffer
            .presented_at
            .map_or(0, |p| (present_count - p).min(u64::from(u32::MAX)) as u32);

        // Implicit sync: wait for the compositor's reads before writing
        // (wsi_create_sync_for_dma_buf_wait).
        let mut acquire_wait = None;
        if sync_mode == SyncMode::Implicit
            && age > 0
            && let (Backing::Dmabuf { fd }, Some(semaphore)) =
                (&buffer.backing, &buffer.acquire_wait)
        {
            match dmabuf_sync::export_sync_file(fd.as_fd(), true) {
                Ok(sync) => match semaphore.import_sync_file(sync) {
                    Ok(()) => acquire_wait = Some(semaphore.raw),
                    Err(e) => log::warn!("cannot import the dmabuf's fences: {e}"),
                },
                Err(e) => log::warn!("cannot export the dmabuf's fences: {e}"),
            }
        }

        let foreign = matches!(buffer.backing, Backing::Dmabuf { .. });
        Ok(Some(Frame {
            image: buffer.image.clone(),
            age,
            old_layout: if age == 0 {
                vk::ImageLayout::UNDEFINED
            } else {
                vk::ImageLayout::GENERAL
            },
            final_layout: vk::ImageLayout::GENERAL,
            foreign,
            render_done: buffer.render_done.raw,
            acquire_wait,
            scale,
            size,
            index,
            generation,
            acquired: Some(buffer.acquired.clone()),
        }))
    }

    /// (Re)allocates the ring for `size` (wsi_wl_image_init).
    fn allocate(&self, state: &mut State, size: (u32, u32)) -> Result<(), Error> {
        let shared = &self.shared;
        if !state.buffers.is_empty() {
            let _ = shared.vulkan.graphics_queue().wait_idle();
            state.buffers.clear();
        }
        state.reallocate = false;
        state.allocation = None;
        state.generation += 1;
        let count = shared.options.buffer_count.max(2) as usize;

        if state.sync_mode != SyncMode::Shm {
            match self.choose_dmabuf_format(size) {
                Some(allocation) => {
                    for _ in 0..count {
                        let buffer = self.create_dmabuf_buffer(state, &allocation)?;
                        state.buffers.push(buffer);
                    }
                    state.allocation = Some(allocation);
                    self.check_implicit_sync(state);
                    return Ok(());
                }
                None if shared.ctx.shm.is_some() => {
                    log::info!(
                        "the compositor and {} share no dmabuf format: using wl_shm",
                        shared.vulkan.info().name
                    );
                    // A syncobj surface does not accept wl_shm buffers.
                    state.explicit = None;
                    *shared.release_registration.borrow_mut() = None;
                    state.sync_mode = SyncMode::Shm;
                }
                None => return Err(Error::NoFormat),
            }
        }

        // wl_shm (WSI_WL_BUFFER_SHM_MEMCPY).
        let shm_formats = shared.ctx.shm_formats.borrow();
        let fourcc = shared
            .options
            .formats
            .iter()
            .copied()
            .find(|&f| {
                matches!(f, fourcc::ARGB8888 | fourcc::XRGB8888)
                    && (shm_formats.is_empty() || shm_formats.contains(&format::shm_format(f)))
            })
            .unwrap_or(fourcc::ARGB8888);
        drop(shm_formats);
        let allocation = Allocation {
            fourcc,
            vk_format: vk::Format::B8G8R8A8_UNORM,
            modifiers: Vec::new(),
            compositor_modifiers: Vec::new(),
            size,
        };
        for _ in 0..count {
            let buffer = self.create_shm_buffer(&allocation)?;
            state.buffers.push(buffer);
        }
        state.allocation = Some(allocation);
        Ok(())
    }

    /// The modifiers the device can render and export `fourcc` with.
    fn device_modifiers(vulkan: &Context, fourcc: u32, size: (u32, u32)) -> Vec<u64> {
        let Some(info) = format::format_info(fourcc) else {
            return Vec::new();
        };
        let extent = vk::Extent2D {
            width: size.0,
            height: size.1,
        };
        let candidates: Vec<u64> = if vulkan.extensions().drm_format_modifier {
            vulkan
                .format_modifiers(info.vk_format, vk::FormatFeatureFlags2::COLOR_ATTACHMENT)
                .iter()
                .map(|m| m.modifier)
                .collect()
        } else {
            vec![DRM_FORMAT_MOD_LINEAR]
        };
        candidates
            .into_iter()
            .filter(|&m| vulkan.supports_dmabuf_image(info.vk_format, m, IMAGE_USAGE, extent))
            .collect()
    }

    /// The format and modifiers for dmabuf buffers: the surface feedback
    /// when it arrived, else the default one.
    fn choose_dmabuf_format(&self, size: (u32, u32)) -> Option<Allocation> {
        let shared = &self.shared;
        let surface_feedback = shared.surface_feedback.borrow();
        let default_feedback = shared.ctx.default_feedback.borrow();
        let feedback = if surface_feedback.current().is_valid() {
            surface_feedback.current()
        } else {
            default_feedback.current()
        };
        let (fourcc, modifiers) = choose_format(feedback, &shared.options.formats, |f| {
            Self::device_modifiers(&shared.vulkan, f, size)
        })?;
        let vk_format = format::format_info(fourcc)?.vk_format;
        let compositor_modifiers = feedback.modifiers_for(fourcc).unwrap_or_default();
        Some(Allocation {
            fourcc,
            vk_format,
            modifiers,
            compositor_modifiers,
            size,
        })
    }

    fn create_dmabuf_buffer(
        &self,
        state: &State,
        allocation: &Allocation,
    ) -> Result<RingBuffer, Error> {
        let shared = &self.shared;
        let dmabuf_global = shared
            .ctx
            .dmabuf
            .as_ref()
            .expect("dmabuf mode without zwp_linux_dmabuf_v1");
        let image = Image::new(
            &shared.vulkan,
            &ImageDesc {
                width: allocation.size.0,
                height: allocation.size.1,
                format: allocation.vk_format,
                usage: IMAGE_USAGE,
                modifiers: allocation.modifiers.clone(),
                exportable: true,
                host_visible: false,
                mip_levels: 1,
            },
        )?;
        let dmabuf = image.export_dmabuf()?;
        let modifier = dmabuf.modifier;
        let params = linux_dmabuf_v1::CcZwpLinuxBufferParamsV1::new(
            dmabuf_global
                .send_create_params()
                .ok_or_else(|| std::io::Error::from_raw_os_error(libc::EPIPE))?,
        );
        params.set_failed(|_| log::warn!("the compositor could not import a dmabuf buffer"));
        for (i, plane) in dmabuf.planes.iter().enumerate() {
            params.send_add(
                plane.fd.as_fd(),
                i as u32,
                plane.offset,
                plane.stride,
                (modifier >> 32) as u32,
                (modifier & 0xffff_ffff) as u32,
            );
        }
        let wl_buffer = wayland::CcWlBuffer::new(
            params
                .send_create_immed(
                    allocation.size.0 as i32,
                    allocation.size.1 as i32,
                    allocation.fourcc,
                    linux_dmabuf_v1::ZwpLinuxBufferParamsV1Flags(0),
                )
                .ok_or_else(|| std::io::Error::from_raw_os_error(libc::EPIPE))?,
        );
        params.send_destroy();
        let busy = Rc::new(Cell::new(false));
        self.listen_release(&wl_buffer, &busy);
        let exportable = matches!(state.sync_mode, SyncMode::Explicit | SyncMode::Implicit);
        let render_done = BinarySemaphore::new(&shared.vulkan, exportable)?;
        let acquire_wait = if state.sync_mode == SyncMode::Implicit {
            Some(BinarySemaphore::new(&shared.vulkan, true)?)
        } else {
            None
        };
        let timeline = match state.explicit.as_ref() {
            Some(explicit) if state.sync_mode == SyncMode::Explicit => {
                Some(ImageTimeline::new(&shared.ctx, explicit)?)
            }
            _ => None,
        };
        let fd = dmabuf
            .planes
            .into_iter()
            .next()
            .map(|p| p.fd)
            .expect("a dmabuf has a plane");
        Ok(RingBuffer {
            image: Rc::new(image),
            wl_buffer,
            backing: Backing::Dmabuf { fd },
            render_done,
            acquire_wait,
            busy,
            acquired: Rc::new(Cell::new(false)),
            presented_at: None,
            release_point: 0,
            timeline,
        })
    }

    fn create_shm_buffer(&self, allocation: &Allocation) -> Result<RingBuffer, Error> {
        let shared = &self.shared;
        let shm = shared.ctx.shm.as_ref().expect("shm mode without wl_shm");
        let (width, height) = allocation.size;
        let image = Image::new(
            &shared.vulkan,
            &ImageDesc {
                width,
                height,
                format: allocation.vk_format,
                usage: IMAGE_USAGE,
                modifiers: Vec::new(),
                exportable: false,
                host_visible: true,
                mip_levels: 1,
            },
        )?;
        let stride = width as usize * 4;
        let size = stride * height as usize;
        let memory = ShmMemory::new(size)?;
        let pool = wayland::CcWlShmPool::new(
            shm.send_create_pool(memory.fd(), size as i32)
                .ok_or_else(|| std::io::Error::from_raw_os_error(libc::EPIPE))?,
        );
        let wl_buffer = wayland::CcWlBuffer::new(
            pool.send_create_buffer(
                0,
                width as i32,
                height as i32,
                stride as i32,
                wayland::WlShmFormat(format::shm_format(allocation.fourcc)),
            )
            .ok_or_else(|| std::io::Error::from_raw_os_error(libc::EPIPE))?,
        );
        pool.send_destroy();
        let busy = Rc::new(Cell::new(false));
        self.listen_release(&wl_buffer, &busy);
        Ok(RingBuffer {
            image: Rc::new(image),
            wl_buffer,
            backing: Backing::Shm { memory, stride },
            render_done: BinarySemaphore::new(&shared.vulkan, false)?,
            acquire_wait: None,
            busy,
            acquired: Rc::new(Cell::new(false)),
            presented_at: None,
            release_point: 0,
            timeline: None,
        })
    }

    /// `buffer_handle_release`.
    fn listen_release(&self, wl_buffer: &wayland::CcWlBuffer, busy: &Rc<Cell<bool>>) {
        let w: Weak<Shared> = Rc::downgrade(&self.shared);
        let busy = busy.clone();
        wl_buffer.set_release(move |_| {
            busy.set(false);
            if let Some(s) = w.upgrade() {
                s.buffer_released();
            }
        });
    }

    /// `wsi_drm_check_dma_buf_sync_file_import_export`: implicit sync needs
    /// the dma-buf sync file ioctls (Linux 6.0); without them, fence waits.
    fn check_implicit_sync(&self, state: &mut State) {
        if state.sync_mode != SyncMode::Implicit || state.implicit_checked {
            return;
        }
        state.implicit_checked = true;
        let Some(Backing::Dmabuf { fd }) = state.buffers.first().map(|b| &b.backing) else {
            return;
        };
        let works = dmabuf_sync::export_sync_file(fd.as_fd(), true)
            .and_then(|sync| dmabuf_sync::import_sync_file(fd.as_fd(), sync.as_fd(), true))
            .is_ok();
        if !works {
            log::info!("dma-buf sync file import/export unavailable: waiting on fences");
            state.sync_mode = SyncMode::FenceWait;
        }
    }

    /// Presents a drawn frame: acquire point (explicit), sync file import
    /// (implicit) or fence wait, attach, `damage_buffer` (buffer pixels; an
    /// empty list damages everything), viewport destination, release point,
    /// presentation feedback, commit, flush.
    pub fn present(&mut self, frame: Frame, damage: &[IRect]) -> Result<(), Error> {
        let shared = &self.shared;
        let mut guard = shared.state.borrow_mut();
        let state = &mut *guard;
        // `frame` lives to the end of this function: dropping it marks the
        // buffer as no longer acquired, on success and on every error path.
        let index = frame.index;
        let valid = frame.generation == state.generation
            && frame.acquired.as_ref().is_some_and(|a| a.get())
            && state.buffers.get(index).is_some();
        if !valid {
            // The ring was reallocated since the frame was acquired.
            log::debug!("present of a frame from a released ring: dropped");
            return Ok(());
        }
        let surface = &shared.surface;

        // Synchronisation.
        match state.sync_mode {
            SyncMode::Explicit => {
                let explicit = state.explicit.as_ref().expect("explicit sync objects");
                let buffer = &mut state.buffers[index];
                let timeline = buffer
                    .timeline
                    .as_mut()
                    .expect("explicit sync buffers have a timeline");
                let acquire = timeline.last_point + 1;
                let release = timeline.last_point + 2;
                match buffer.render_done.try_export_sync_file()? {
                    Some(sync) => timeline.syncobj.import_sync_file(acquire, sync.as_fd())?,
                    // Already signalled: nothing to wait for.
                    None => timeline.syncobj.signal(acquire)?,
                }
                timeline.last_point = release;
                explicit.surface_object.send_set_acquire_point(
                    &timeline.object,
                    (acquire >> 32) as u32,
                    acquire as u32,
                );
                explicit.surface_object.send_set_release_point(
                    &timeline.object,
                    (release >> 32) as u32,
                    release as u32,
                );
                buffer.release_point = release;
            }
            SyncMode::Implicit => {
                let buffer = &state.buffers[index];
                let Backing::Dmabuf { fd } = &buffer.backing else {
                    unreachable!("implicit sync on a dmabuf");
                };
                // wsi_signal_dma_buf_from_semaphore
                if let Some(sync) = buffer.render_done.try_export_sync_file()?
                    && let Err(e) = dmabuf_sync::import_sync_file(fd.as_fd(), sync.as_fd(), true)
                {
                    log::warn!("cannot attach the render fence to the dmabuf ({e}): waiting");
                    sync_file::wait(sync.as_fd(), Some(RENDER_TIMEOUT))?;
                    state.sync_mode = SyncMode::FenceWait;
                }
            }
            SyncMode::FenceWait | SyncMode::Shm => {
                if state.cpu_wait.is_none() {
                    state.cpu_wait = Some(CpuWait::new(&shared.vulkan)?);
                }
                let cpu_wait = state.cpu_wait.as_ref().expect("created above");
                cpu_wait.wait(&shared.vulkan, state.buffers[index].render_done.raw)?;
                let width = state.allocation.as_ref().map_or(0, |a| a.size.0) as usize;
                let height = state.allocation.as_ref().map_or(0, |a| a.size.1) as usize;
                let buffer = &mut state.buffers[index];
                if let Backing::Shm { memory, stride } = &mut buffer.backing {
                    let (pixels, pitch) = buffer.image.mapped().expect("host-visible image");
                    memory.copy_rows(pixels, pitch, *stride, width * 4, height);
                }
            }
        }

        // Attach and damage (wsi_wl_swapchain_queue_present).
        let (width, height) = state.allocation.as_ref().map_or((0, 0), |a| a.size);
        surface.send_attach(Some(&state.buffers[index].wl_buffer), 0, 0);
        if surface.version() >= WL_SURFACE_DAMAGE_BUFFER_SINCE_VERSION {
            if damage.is_empty() {
                surface.send_damage_buffer(0, 0, width as i32, height as i32);
            } else {
                for rect in damage {
                    surface.send_damage_buffer(rect.x, rect.y, rect.width, rect.height);
                }
            }
        } else {
            // Without damage_buffer the region cannot be mapped to surface
            // coordinates: damage everything.
            surface.send_damage(0, 0, i32::MAX, i32::MAX);
        }

        // Scale: the viewport maps the buffer to the logical size; without
        // it, integer scales go through the buffer scale.
        let logical = (state.logical.0 as i32, state.logical.1 as i32);
        if let Some(viewport) = state.viewport.as_ref() {
            if state.sent_destination != Some(logical) {
                viewport.send_set_destination(logical.0, logical.1);
                state.sent_destination = Some(logical);
            }
        } else {
            let factor = if state.scale.0.is_multiple_of(120) {
                (state.scale.0 / 120) as i32
            } else {
                1
            };
            if factor != state.sent_buffer_scale {
                surface.send_set_buffer_scale(factor);
                state.sent_buffer_scale = factor;
            }
        }

        // Presentation feedback.
        state.presentation_feedbacks.retain(|(_, done)| !done.get());
        if let Some(presentation) = shared.ctx.presentation.as_ref()
            && let Some(proxy) = presentation.send_feedback(surface)
        {
            let feedback = presentation_time::CcWpPresentationFeedback::new(proxy);
            let done = Rc::new(Cell::new(false));
            let w = Rc::downgrade(shared);
            let d = done.clone();
            feedback.set_presented(
                move |_, sec_hi, sec_lo, nsec, refresh, seq_hi, seq_lo, kind| {
                    d.set(true);
                    let seconds = (u64::from(sec_hi) << 32) | u64::from(sec_lo);
                    let presented = Presented {
                        time: Duration::new(seconds, nsec.min(999_999_999)),
                        refresh: (refresh != 0).then(|| Duration::from_nanos(u64::from(refresh))),
                        sequence: (u64::from(seq_hi) << 32) | u64::from(seq_lo),
                        flags: kind.0,
                    };
                    if let Some(s) = w.upgrade() {
                        s.last_presented.set(Some(presented));
                    }
                },
            );
            let d = done.clone();
            feedback.set_discarded(move |_| d.set(true));
            state.presentation_feedbacks.push((feedback, done));
        }

        // Frame callback.
        state.frame_callbacks.retain(|(_, done)| !done.get());
        if std::mem::take(&mut state.frame_requested)
            && let Some(proxy) = surface.send_frame()
        {
            let callback = wayland::CcWlCallback::new(proxy);
            let done = Rc::new(Cell::new(false));
            let w = Rc::downgrade(shared);
            let d = done.clone();
            callback.set_done(move |_, time_ms| {
                d.set(true);
                let Some(s) = w.upgrade() else { return };
                // Presentation times are comparable with the callback's
                // (CLOCK_MONOTONIC milliseconds) only on the same clock.
                let same_clock = s.ctx.clock_id.get() == libc::CLOCK_MONOTONIC as u32;
                let timing = frame_timing(
                    Duration::from_millis(u64::from(time_ms)),
                    s.last_presented.get(),
                    same_clock,
                );
                s.state.borrow_mut().target_time = commit_target(&timing, same_clock);
                let handler = s.frame_handler.borrow().clone();
                if let Some(h) = handler {
                    h(timing);
                }
            });
            state.frame_callbacks.push((callback, done));
        }

        // FIFO barrier and commit time.
        if let Some(fifo) = state.fifo.as_ref() {
            fifo.send_set_barrier();
            fifo.send_wait_barrier();
        }
        if let (Some(timer), Some(target)) = (state.timer.as_ref(), state.target_time.take()) {
            let seconds = target.as_secs();
            timer.send_set_timestamp(
                (seconds >> 32) as u32,
                seconds as u32,
                target.subsec_nanos(),
            );
        }

        surface.send_commit();
        let present_count = state.present_count;
        let explicit_mode = state.sync_mode == SyncMode::Explicit;
        let buffer = &mut state.buffers[index];
        buffer.acquired.set(false);
        buffer.presented_at = Some(present_count);
        if !explicit_mode {
            buffer.busy.set(true);
        }
        state.present_count += 1;
        drop(guard);
        match shared.ctx.conn.flush() {
            Ok(_) => Ok(()),
            // The socket is full: the loop flushes when it is writable.
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Ok(()),
            Err(e) => Err(e.into()),
        }
    }

    /// Sets or clears the colour description (takes effect with the next
    /// commit; ignored without `wp_color_manager_v1`).
    pub fn set_image_description(
        &mut self,
        description: Option<ImageDescription>,
    ) -> Result<(), Error> {
        self.apply_image_description(description);
        Ok(())
    }

    fn apply_image_description(&self, description: Option<ImageDescription>) {
        let shared = &self.shared;
        let Some(manager) = shared.ctx.color_manager.as_ref() else {
            return;
        };
        let mut state = shared.state.borrow_mut();
        let Some(description) = description else {
            state.image_description = None;
            if let Some(color_surface) = state.color_surface.as_ref() {
                color_surface.send_unset_image_description();
            }
            return;
        };
        let support = shared.ctx.color_support.borrow();
        use color_management_v1::{
            WpColorManagerV1Feature as Feature, WpColorManagerV1Primaries as Primaries,
            WpColorManagerV1RenderIntent as Intent, WpColorManagerV1TransferFunction as Tf,
        };
        let tf = match description.transfer {
            // sRGB content on a gamma 2.2 display, as the protocol advises;
            // the deprecated sRGB name when the compositor lacks gamma22.
            TransferFunction::Srgb if !support.transfer_functions.contains(&Tf::GAMMA22.0) => {
                Tf::SRGB
            }
            TransferFunction::Srgb => Tf::GAMMA22,
            TransferFunction::Pq => Tf::ST2084_PQ,
            TransferFunction::Hlg => Tf::HLG,
            TransferFunction::Linear => Tf::EXT_LINEAR,
        };
        let primaries = if description.bt2020 {
            Primaries::BT2020
        } else {
            Primaries::SRGB
        };
        if !support.features.contains(&Feature::PARAMETRIC.0)
            || !support.transfer_functions.contains(&tf.0)
            || !support.primaries.contains(&primaries.0)
            || !support.intents.contains(&Intent::PERCEPTUAL.0)
        {
            log::info!("the compositor cannot describe {description:?}; no image description");
            return;
        }
        let Some(creator) = manager
            .send_create_parametric_creator()
            .map(color_management_v1::CcWpImageDescriptionCreatorParamsV1::new)
        else {
            return;
        };
        creator.send_set_tf_named(tf);
        creator.send_set_primaries_named(primaries);
        if support.features.contains(&Feature::SET_LUMINANCES.0) {
            creator.send_set_luminances(
                (description.min_luminance.max(0.0) * 10_000.0) as u32,
                description.max_luminance.max(0.0) as u32,
                description.reference_luminance.max(0.0) as u32,
            );
        }
        drop(support);
        let Some(image_description) = creator
            .send_create()
            .map(color_management_v1::CcWpImageDescriptionV1::new)
        else {
            return;
        };
        if state.color_surface.is_none() {
            state.color_surface = manager
                .send_get_surface(&shared.surface)
                .map(color_management_v1::CcWpColorManagementSurfaceV1::new);
        }
        let w = Rc::downgrade(shared);
        image_description.set_ready(move |description, _identity| {
            let Some(s) = w.upgrade() else { return };
            let state = s.state.borrow();
            if let Some(color_surface) = state.color_surface.as_ref() {
                color_surface.send_set_image_description(description, Intent::PERCEPTUAL);
            }
        });
        image_description.set_failed(|_, cause, message| {
            log::warn!("image description failed ({}): {message}", cause.0);
        });
        state.image_description = Some(image_description);
    }

    /// Drops the buffers (a hidden surface keeps no memory).
    pub fn release_buffers(&mut self) {
        let mut state = self.shared.state.borrow_mut();
        if !state.buffers.is_empty() {
            let _ = self.shared.vulkan.graphics_queue().wait_idle();
            state.buffers.clear();
        }
        state.allocation = None;
    }

    /// Destroys the surface's presentation objects: the buffers, the
    /// viewport, the fractional scale, FIFO, commit timer, dmabuf feedback,
    /// colour management and explicit-sync objects, and forgets pending
    /// frame callbacks and presentation feedback. For owners that destroy
    /// the `wl_surface` next (closing or hiding a window); the handlers
    /// are not called afterwards. (Batch 2, tk-windows.)
    pub fn destroy(mut self) {
        self.release_buffers();
        let mut state = self.shared.state.borrow_mut();
        if let Some(viewport) = state.viewport.take() {
            viewport.send_destroy();
        }
        if let Some(fractional) = state.fractional.take() {
            fractional.send_destroy();
        }
        if let Some(fifo) = state.fifo.take() {
            fifo.send_destroy();
        }
        if let Some(timer) = state.timer.take() {
            timer.send_destroy();
        }
        if let Some(feedback) = state.surface_feedback.take() {
            feedback.send_destroy();
        }
        if let Some(description) = state.image_description.take() {
            description.send_destroy();
        }
        if let Some(color_surface) = state.color_surface.take() {
            color_surface.send_destroy();
        }
        if let Some(explicit) = state.explicit.take() {
            explicit.surface_object.send_destroy();
        }
        state.frame_callbacks.clear();
        state.presentation_feedbacks.clear();
        state.frame_requested = false;
        drop(state);
        self.shared.release_registration.borrow_mut().take();
        *self.shared.scale_handler.borrow_mut() = None;
        *self.shared.frame_handler.borrow_mut() = None;
        *self.shared.release_handler.borrow_mut() = None;
    }
}

fn buffer_size(state: &State) -> (u32, u32) {
    (
        state.scale.apply(state.logical.0),
        state.scale.apply(state.logical.1),
    )
}

/// The timing of a frame callback: the target is the next presentation
/// after the callback (last presentation + refresh, stepped forward), else
/// the callback time + one refresh (16.67 ms when unknown). `same_clock`:
/// the presentation clock is `CLOCK_MONOTONIC`, like the callback's.
pub(crate) fn frame_timing(
    callback_time: Duration,
    last: Option<Presented>,
    same_clock: bool,
) -> FrameTiming {
    let target_time = match last {
        Some(Presented {
            refresh: Some(refresh),
            ..
        }) if !same_clock && !refresh.is_zero() => callback_time + refresh,
        Some(Presented {
            time,
            refresh: Some(refresh),
            ..
        }) if !refresh.is_zero() => {
            let mut target = time + refresh;
            if target <= callback_time {
                let behind = (callback_time - target).as_nanos() / refresh.as_nanos() + 1;
                target += refresh * behind.min(u128::from(u32::MAX)) as u32;
            }
            target
        }
        _ => callback_time + DEFAULT_REFRESH,
    };
    FrameTiming {
        callback_time,
        last_presented: last,
        target_time,
    }
}

/// The timestamp for `wp_commit_timer_v1.set_timestamp`, which takes the
/// presentation clock: only a target derived from presentation feedback on
/// `CLOCK_MONOTONIC` qualifies (the frame callback's time has an undefined
/// base and wraps after 2³² ms).
fn commit_target(timing: &FrameTiming, same_clock: bool) -> Option<Duration> {
    let from_feedback = timing
        .last_presented
        .is_some_and(|p| p.refresh.is_some_and(|r| !r.is_zero()));
    (same_clock && from_feedback).then_some(timing.target_time)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn commit_timestamps_use_the_presentation_clock_only() {
        let last = Presented {
            time: Duration::from_millis(1000),
            refresh: Some(Duration::from_nanos(16_666_667)),
            sequence: 1,
            flags: 0,
        };
        let t = frame_timing(Duration::from_millis(1001), Some(last), true);
        assert_eq!(commit_target(&t, true), Some(t.target_time));
        // Another presentation clock, or no feedback: the target comes from
        // the callback's clock, which set_timestamp must not get.
        let t = frame_timing(Duration::from_millis(1001), Some(last), false);
        assert_eq!(commit_target(&t, false), None);
        let t = frame_timing(Duration::from_millis(1001), None, true);
        assert_eq!(commit_target(&t, true), None);
    }

    #[test]
    fn frame_timing_steps_to_the_next_refresh() {
        let refresh = Duration::from_nanos(16_666_667);
        let last = Presented {
            time: Duration::from_millis(1000),
            refresh: Some(refresh),
            sequence: 1,
            flags: 0,
        };
        // Callback right after the presentation: the next vblank.
        let t = frame_timing(Duration::from_millis(1001), Some(last), true);
        assert_eq!(t.target_time, Duration::from_millis(1000) + refresh);
        // Two refreshes later.
        let t = frame_timing(Duration::from_millis(1040), Some(last), true);
        assert_eq!(t.target_time, Duration::from_millis(1000) + refresh * 3);
        assert!(t.target_time > t.callback_time);
        // No feedback: callback + 16.67 ms.
        let t = frame_timing(Duration::from_millis(500), None, true);
        assert_eq!(t.target_time, Duration::from_millis(500) + DEFAULT_REFRESH);
        assert_eq!(t.last_presented, None);
        // Another presentation clock: callback + the known refresh.
        let t = frame_timing(Duration::from_millis(500), Some(last), false);
        assert_eq!(t.target_time, Duration::from_millis(500) + refresh);
    }
}
