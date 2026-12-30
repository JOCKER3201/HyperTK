// HyperTK, no upstream counterpart: the player's subsurface output
// (hypertk-present on the main context, conversions on the video device).
// Owner: video-player.
//! The surface output of a player (module docs of `player`): the
//! subsurface, its present surface, the conversion targets imported from
//! the present surface's buffers, and the main-device semaphores around
//! each conversion.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use hypertk_core::Timer;
use hypertk_present::{ImageDescription, PresentSurface};
use hypertk_protocols::wayland;
use hypertk_wayland_client::Sp;
use hyperwm_vulkan::{BinarySemaphore, Image, TimelineSemaphore, vk};

use crate::decode::VideoDevice;
use crate::error::Error;
use crate::player::colorcheck::{DescriptionChecks, Verdict};
use crate::player::convert::{ConvertParams, Converter, TargetRef, is_ten_bit};
use crate::player::gpu::TargetImage;
use crate::player::hdr::{self, ColorSupport, DisplayColor, OutputPath};
use crate::player::{FillMode, HdrSettings, PlayerInner, Queued};
use crate::types::ColorInfo;

/// The path of `color` on a surface output given the compositor's verdict
/// on the passthrough description: `choose_path`'s, except that a failed
/// description sends HDR content down the tone-mapped path (mpvbackground:
/// "on failed, log and fall back to the SDR path") and an unanswered one
/// gives `None` (wait, as mpvbackground starts a screen only once its
/// description settled).
pub(crate) fn path_with_verdict(
    color: &ColorInfo,
    settings: &HdrSettings,
    display: &DisplayColor,
    support: &ColorSupport,
    ten_bit: bool,
    verdict: Verdict,
) -> Option<OutputPath> {
    let path = hdr::choose_path(color, settings, Some(display), support, ten_bit);
    if path != OutputPath::Passthrough {
        return Some(path);
    }
    match verdict {
        Verdict::Ready => Some(path),
        Verdict::Pending => None,
        Verdict::Failed => {
            let refused = ColorSupport {
                pq: false,
                ..*support
            };
            Some(hdr::choose_path(
                color,
                settings,
                Some(display),
                &refused,
                ten_bit,
            ))
        }
    }
}

/// The refresh period assumed before the compositor reports one.
pub(crate) const DEFAULT_REFRESH: Duration = Duration::from_micros(16_667);

/// Main-device semaphores of one surface: an exportable one per implicit
/// acquire wait, an importing one per conversion, recycled once the main
/// device's submissions that use them finished.
struct MainSync {
    timeline: TimelineSemaphore,
    value: u64,
    pending: Vec<(u64, BinarySemaphore)>,
    free: Vec<BinarySemaphore>,
}

impl MainSync {
    fn new(vulkan: &hyperwm_vulkan::Context) -> Result<MainSync, Error> {
        Ok(MainSync {
            timeline: TimelineSemaphore::new(vulkan, 0)?,
            value: 0,
            pending: Vec::new(),
            free: Vec::new(),
        })
    }

    fn collect(&mut self) {
        let done = self.timeline.value().unwrap_or(0);
        let mut index = 0;
        while index < self.pending.len() {
            if self.pending[index].0 <= done {
                let (_, semaphore) = self.pending.swap_remove(index);
                self.free.push(semaphore);
            } else {
                index += 1;
            }
        }
    }

    fn semaphore(&mut self, vulkan: &hyperwm_vulkan::Context) -> Result<BinarySemaphore, Error> {
        self.collect();
        match self.free.pop() {
            Some(semaphore) => Ok(semaphore),
            None => Ok(BinarySemaphore::new(vulkan, true)?),
        }
    }

    /// Submits on the main device: wait for `wait` (if any), signal
    /// `signal` (if any) and the timeline; `used` is kept until the
    /// submission finished.
    fn submit(
        &mut self,
        vulkan: &hyperwm_vulkan::Context,
        wait: Option<vk::Semaphore>,
        signal: Option<vk::Semaphore>,
        used: Vec<BinarySemaphore>,
    ) -> Result<(), Error> {
        let value = self.value + 1;
        let waits: Vec<vk::SemaphoreSubmitInfo> = wait
            .into_iter()
            .map(|semaphore| {
                vk::SemaphoreSubmitInfo::default()
                    .semaphore(semaphore)
                    .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
            })
            .collect();
        let mut signals = vec![
            vk::SemaphoreSubmitInfo::default()
                .semaphore(self.timeline.raw)
                .value(value)
                .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS),
        ];
        if let Some(semaphore) = signal {
            signals.push(
                vk::SemaphoreSubmitInfo::default()
                    .semaphore(semaphore)
                    .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS),
            );
        }
        let submit = vk::SubmitInfo2::default()
            .wait_semaphore_infos(&waits)
            .signal_semaphore_infos(&signals);
        vulkan
            .graphics_queue()
            .submit(&[submit], vk::Fence::null())?;
        self.value = value;
        for semaphore in used {
            self.pending.push((value, semaphore));
        }
        Ok(())
    }
}

/// The mutable part of a surface output.
pub(crate) struct SurfaceState {
    pub present: Option<PresentSurface>,
    pub display: DisplayColor,
    pub fill: FillMode,
    pub visible: bool,
    pub size: (u32, u32),
    /// The path of the frame shown last.
    pub path: Option<OutputPath>,
    /// The image description set on the surface.
    described: Option<ImageDescription>,
    /// The sequence number of the frame shown.
    pub shown: Option<u64>,
    /// Whether a buffer is attached.
    mapped: bool,
    /// The last refresh period the compositor reported.
    pub refresh: Duration,
    targets: Vec<(Rc<Image>, TargetImage)>,
    sync: Option<MainSync>,
}

/// A surface output, shared by the [`crate::player::SurfaceOutput`] handle,
/// the player and the present surface's handlers.
pub(crate) struct SurfaceShared {
    pub player: Weak<PlayerInner>,
    pub surface: Sp<wayland::CcWlSurface>,
    pub subsurface: Sp<wayland::CcWlSubsurface>,
    pub support: ColorSupport,
    /// The outputs' image description checks.
    pub checks: Rc<DescriptionChecks>,
    /// This output's subscription to them.
    pub check_subscription: Cell<u64>,
    pub vulkan: hyperwm_vulkan::Context,
    pub device: VideoDevice,
    pub state: RefCell<SurfaceState>,
    pub timer: RefCell<Option<Timer>>,
}

impl SurfaceShared {
    pub(crate) fn new_state(
        present: PresentSurface,
        display: DisplayColor,
        fill: FillMode,
        visible: bool,
    ) -> SurfaceState {
        SurfaceState {
            present: Some(present),
            display,
            fill,
            visible,
            size: (0, 0),
            path: None,
            described: None,
            shown: None,
            mapped: false,
            refresh: DEFAULT_REFRESH,
            targets: Vec::new(),
            sync: None,
        }
    }

    /// Whether the output shows the video (and so demands frames).
    pub(crate) fn is_active(&self) -> bool {
        let state = self.state.borrow();
        state.visible && state.size.0 > 0 && state.size.1 > 0
    }

    /// Removes the buffer (nothing shown until the next frame).
    pub(crate) fn unmap(&self) {
        let mut state = self.state.borrow_mut();
        state.shown = None;
        if state.mapped {
            state.mapped = false;
            self.surface.send_attach(None, 0, 0);
            self.surface.send_commit();
        }
    }

    /// Arms the surface's timer for `at` (now when it passed).
    pub(crate) fn arm(&self, at: Option<Instant>) {
        let timer = self.timer.borrow();
        let Some(timer) = timer.as_ref() else { return };
        match at {
            Some(at) => timer.start_at(at.max(Instant::now())),
            None => timer.stop(),
        }
    }

    /// Converts and presents `queued`; `Ok(false)` when every buffer is
    /// held by the compositor (the release handler retries).
    pub(crate) fn render(
        &self,
        converter: &mut Converter,
        queued: &Queued,
        settings: &HdrSettings,
    ) -> Result<bool, Error> {
        let mut guard = self.state.borrow_mut();
        let state = &mut *guard;
        if state.sync.is_none() {
            state.sync = Some(MainSync::new(&self.vulkan)?);
        }
        let Some(present) = state.present.as_mut() else {
            return Ok(false);
        };
        let Some(frame) = present.acquire()? else {
            return Ok(false);
        };
        let ten_bit = is_ten_bit(frame.image.format);
        let color = queued.frame.color;
        let wanted = hdr::choose_path(
            &color,
            settings,
            Some(&state.display),
            &self.support,
            ten_bit,
        );
        let verdict = if wanted == OutputPath::Passthrough {
            self.checks.verdict(&hdr::passthrough_description(settings))
        } else {
            Verdict::Ready
        };
        let Some(path) = path_with_verdict(
            &color,
            settings,
            &state.display,
            &self.support,
            ten_bit,
            verdict,
        ) else {
            // The compositor has not answered yet: the frame goes back to
            // the ring, the check's resolution presents again.
            drop(frame);
            return Ok(false);
        };
        let description = if path == OutputPath::Passthrough {
            hdr::passthrough_description(settings)
        } else {
            hdr::sdr_description()
        };
        if state.described != Some(description) {
            present.set_image_description(Some(description))?;
            state.described = Some(description);
        }
        state.path = Some(path);

        // The conversion target of this buffer.
        state
            .targets
            .retain(|(image, _)| Rc::strong_count(image) > 1 || Rc::ptr_eq(image, &frame.image));
        let index = match state
            .targets
            .iter()
            .position(|(image, _)| Rc::ptr_eq(image, &frame.image))
        {
            Some(index) => index,
            None => {
                let dmabuf = frame.image.export_dmabuf()?;
                let target = TargetImage::import(&self.device, &dmabuf, frame.image.format)?;
                state.targets.push((frame.image.clone(), target));
                state.targets.len() - 1
            }
        };
        let target = TargetRef::of(&state.targets[index].1);
        let sync = state.sync.as_mut().expect("created above");

        // Implicit sync: the compositor's reads of the buffer.
        let mut waits = Vec::new();
        if let Some(acquire) = frame.acquire_wait {
            let export = sync.semaphore(&self.vulkan)?;
            sync.submit(&self.vulkan, Some(acquire), Some(export.raw), Vec::new())?;
            if let Some(fd) = export.try_export_sync_file()? {
                waits.push(fd);
            }
            sync.pending.push((sync.value, export));
        }
        let params = ConvertParams {
            color,
            hdr: queued.frame.hdr,
            path,
            settings: *settings,
            fill: state.fill,
            sample_aspect: queued.frame.sample_aspect,
            dither: !ten_bit,
        };
        let submitted =
            converter.convert_into(&queued.frame.picture, &params, target, waits, true)?;
        match submitted.sync_file {
            Some(fd) => {
                let wait = sync.semaphore(&self.vulkan)?;
                wait.import_sync_file(fd)?;
                sync.submit(
                    &self.vulkan,
                    Some(wait.raw),
                    Some(frame.render_done),
                    vec![wait],
                )?;
            }
            None => sync.submit(&self.vulkan, None, Some(frame.render_done), Vec::new())?,
        }
        present.request_frame();
        present.present(frame, &[])?;
        state.mapped = true;
        state.shown = Some(queued.seq);
        Ok(true)
    }

    /// Hands the conversion targets to `converter` (destroyed when its
    /// work finished).
    pub(crate) fn retire_targets(&self, converter: &mut Converter) {
        let mut state = self.state.borrow_mut();
        for (_, target) in state.targets.drain(..) {
            converter.retire_target(target);
        }
    }

    /// Destroys the presentation, the subsurface and the surface; the
    /// targets go to `converter` or, without one, are destroyed after the
    /// device is idle.
    pub(crate) fn destroy(&self, converter: Option<&mut Converter>) {
        self.checks.unsubscribe(self.check_subscription.get());
        let mut state = self.state.borrow_mut();
        if let Some(timer) = self.timer.borrow_mut().take() {
            timer.stop();
        }
        if let Some(present) = state.present.take() {
            present.destroy();
        }
        let targets: Vec<TargetImage> = state.targets.drain(..).map(|(_, t)| t).collect();
        match converter {
            Some(converter) => {
                for target in targets {
                    converter.retire_target(target);
                }
            }
            None => {
                if !targets.is_empty() {
                    let _ = self.device.graphics_queue().wait_idle();
                }
                for target in targets {
                    target.destroy(&self.device);
                }
            }
        }
        if let Some(sync) = state.sync.take() {
            let _ = sync.timeline.wait(sync.value, Some(Duration::from_secs(2)));
        }
        self.subsurface.send_destroy();
        self.surface.send_destroy();
    }
}
