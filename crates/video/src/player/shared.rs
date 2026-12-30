// HyperTK, no upstream counterpart.
//! The player's shared-image output (docs/EMBEDDED.md section 5.4; unit video-shared): decoded frames converted on
//! the compositor's shared device into a small ring of sampled images, HDR content kept as PQ/BT.2020 in
//! `R16G16B16A16_SFLOAT` (`OutputPath::Passthrough`) or tone mapped to SDR (gamma 2.2) when the target is SDR, with
//! no CPU copies. The embedded shell hands each frame to the compositor as a layer window's external image
//! (`hypertk::embedded::set_external_image`).
//!
//! **Ring.** [`RING`] images of the player's context (the compositor's device when embedded), `SAMPLED |
//! COLOR_ATTACHMENT | TRANSFER_SRC`, exportable with the modifiers `Context::format_modifiers` gives for that usage,
//! exported and imported into the video device as conversion targets, as the scene texture's ring is (texture.rs).
//! Format and colour follow the path of the current stream: [`OutputPath::Passthrough`] (HDR content, `hdr_target`, the
//! settings' passthrough mode) gives `R16G16B16A16_SFLOAT` holding the PQ signal with BT.2020 primaries and no
//! dithering ([`SharedColor::Pq2020`]); every other path gives `B8G8R8A8_UNORM`, dithered as the scene texture is:
//! SDR content with its own signal ([`SharedColor::Srgb`]), HDR content tone mapped and encoded with the pure power
//! 1/2.2 ([`SharedColor::Gamma22`]). The size is the scene texture's (the visible picture widened by the sample
//! aspect ratio). A change of format or size makes a new ring; images of the old ring that the compositor still
//! holds go when they are released.
//!
//! **Description.** Each frame carries what its consumer needs to describe it to the compositor: its transfer
//! ([`SharedFrame::color`]), its peak luminance after the player's own compression ([`SharedFrame::peak`],
//! `hdr::output_peak`) and the stream's static HDR metadata ([`SharedFrame::hdr`]: mastering display, MaxCLL,
//! MaxFALL). The passthrough target peak is the settings' `peak_nits`, or, when they follow the display
//! (`peak_nits` = 0), the peak of the output the frames are shown on ([`SharedOutput::set_display_peak`]).
//!
//! **Per frame.** The converter (video device) writes a free slot in `GENERAL`, acquired from and released to the
//! foreign queue family, and exports its completion as a sync file. On the player's context one submission waits
//! for that sync file, acquires the image from the foreign family, moves it to `SHADER_READ_ONLY_OPTIMAL` and
//! signals the output's timeline semaphore with the frame's value ([`SharedFrame::semaphore`],
//! [`SharedFrame::value`]). Alpha is 1, so the pixels are premultiplied as they are. Nothing of the frame passes
//! through the CPU.
//!
//! **Slots.** A slot is free, ready (converted, not taken) or held (taken by [`SharedOutput::take_frame`], until
//! [`SharedOutput::release`]). A newer conversion makes the ready slot free again (that frame was never handed
//! out). A slot that was written before is written again only after a submission on the player's context that
//! follows every read of it in queue order (an empty submission signalling an exportable semaphore, whose sync file
//! the converter waits for): the compositor submits its reads before it releases an image. When every slot is held
//! the frame waits; a release arms the output's timer, which converts it from the event loop.
//!
//! **Pacing.** The output follows the player's clock as the scene texture does: a timer of its own converts, at the
//! instant a frame's stream time is reached, the frame `clock::frame_at` picks; the shell polls
//! [`SharedOutput::take_frame`]. While a shared output exists (and has not failed) the player has demand.
//!
//! **Drop.** Dropping the output waits until the player's queue is idle and frees the ring; images the compositor
//! still holds must have been released before (the embedded wallpaper keeps the output until the last
//! `ImageReleased`). The output may outlive its player: the player hands the video device's imports to its
//! converter when it goes (which waits for their work), releases still work, and dropping the output frees the rest.
//!
//! **Errors.** A conversion that fails is logged once until one succeeds again, so a persistent failure does not log
//! every frame; [`Error::Unsupported`] (no sync files, no import, an empty frame) ends the output for good, which
//! then no longer gives the player demand.
//!
//! **Requirements.** dmabuf import and export and sync-file semaphores on both the player's context and the video
//! device ([`crate::player::Player::add_shared_output`] answers [`Error::Unsupported`] otherwise); the ownership
//! transfers name `VK_QUEUE_FAMILY_FOREIGN_EXT` when the player's context has `VK_EXT_queue_family_foreign`, and
//! `VK_QUEUE_FAMILY_EXTERNAL` otherwise.
//!
//! **Testing.** `SharedOutput::convert_now` (hidden) converts a frame outside the player's clock, so that the ring,
//! the formats, the pixels, the slots and the drop are tested on devices without Vulkan video decoding (lavapipe).
//! The pacing on the player's clock, the starved ring that a release wakes, and the release of played frames need
//! frames from the decoding thread: tests/shared_output.rs runs them only where the device decodes the codec (with
//! `HYPERTK_TEST_REAL_GPU=1` on a GPU with video decoding) and reports them skipped otherwise.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::time::{Duration, Instant};

use hypertk_core::Timer;
use hypertk_present::drm::{DRM_FORMAT_MOD_LINEAR, fourcc};
use hyperwm_vulkan::{BinarySemaphore, CommandPool, Context, Image, TimelineSemaphore, vk};

use crate::decode::{DecodedFrame, VideoDevice};
use crate::error::Error;
use crate::player::convert::{ConvertParams, Converter, TargetRef};
use crate::player::gpu::{self, TargetImage};
use crate::player::hdr::output_peak;
use crate::player::{
    ColorSupport, DisplayColor, FillMode, HdrSettings, OutputPath, PlayerInner, choose_path,
    texture_size,
};
use crate::types::HdrMetadata;

/// Images in the ring.
const RING: usize = 3;
/// The format of HDR passthrough frames.
const HDR_FORMAT: vk::Format = vk::Format::R16G16B16A16_SFLOAT;
/// The DRM format of [`HDR_FORMAT`].
const HDR_FOURCC: u32 = fourcc::ABGR16161616F;
/// The format of sRGB frames.
const SDR_FORMAT: vk::Format = vk::Format::B8G8R8A8_UNORM;
/// The DRM format of [`SDR_FORMAT`] (dmabufs name the byte order as words).
const SDR_FOURCC: u32 = fourcc::ARGB8888;
/// The usage of the ring's images: written by the converter, sampled by the
/// compositor, read by transfers (screen capture, the fake host's read-back).
const USAGE: vk::ImageUsageFlags = vk::ImageUsageFlags::from_raw(
    vk::ImageUsageFlags::SAMPLED.as_raw()
        | vk::ImageUsageFlags::COLOR_ATTACHMENT.as_raw()
        | vk::ImageUsageFlags::TRANSFER_SRC.as_raw(),
);
/// Longest wait for the output's own earlier submissions.
const WAIT_LIMIT: Duration = Duration::from_secs(5);

/// What a [`SharedFrame`]'s pixel values mean.
#[non_exhaustive]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SharedColor {
    /// SDR content with its own signal: the sRGB/BT.709 transfer and
    /// primaries (BT.2020 SDR content converted to BT.709).
    Srgb,
    /// PQ transfer with BT.2020 primaries (HDR passthrough).
    Pq2020,
    /// HDR content tone mapped to SDR: the pure power 2.2 with BT.709
    /// primaries, signal 1.0 = SDR white (`OutputPath::ToneMapped`; the
    /// conversion encodes `lin^(1/2.2)`, not the sRGB piecewise curve).
    Gamma22,
}

/// One converted frame in the ring (`SHADER_READ_ONLY_OPTIMAL`, premultiplied).
#[non_exhaustive]
#[derive(Clone, Copy, Debug)]
pub struct SharedFrame {
    /// The image (one of the ring's).
    pub image: vk::Image,
    /// Its format (`R16G16B16A16_SFLOAT` for HDR, `B8G8R8A8_UNORM` otherwise).
    pub format: vk::Format,
    /// Width in pixels.
    pub width: u32,
    /// Height in pixels.
    pub height: u32,
    /// What its pixel values mean.
    pub color: SharedColor,
    /// The brightest luminance the frame holds, in cd/m² (`hdr::output_peak`): for [`SharedColor::Pq2020`] the
    /// content's peak, at most the target peak the player compressed brighter content to; for the SDR colours SDR
    /// white (203 cd/m²: their signal 1.0).
    pub peak: f64,
    /// The stream's static HDR metadata as decoded (mastering display, content light level; empty when the stream
    /// has none). It describes the stream, not the frame: after the player compressed the content to
    /// [`Self::peak`], light levels above it no longer occur.
    pub hdr: HdrMetadata,
    /// A timeline semaphore of the shared device the conversion signals.
    pub semaphore: vk::Semaphore,
    /// The value that marks this frame's conversion done.
    pub value: u64,
    /// The ring slot, handed back with [`SharedOutput::release`].
    pub slot: u32,
}

/// The shared-image output of a player (module documentation).
pub struct SharedOutput {
    core: Rc<SharedCore>,
}

impl SharedOutput {
    /// The peak luminance in cd/m² of the output the frames are shown on (its colour description's maximum), or
    /// `None` while unknown: the passthrough target peak when the player's settings follow the display
    /// (`HdrSettings::peak_nits` = 0; `hdr::DEFAULT_TARGET_PEAK` while unknown). A change converts the frame of
    /// now again.
    pub fn set_display_peak(&mut self, peak: Option<f64>) {
        if self.core.display_peak.replace(peak) == peak {
            return;
        }
        self.core.shown.set(None);
        if let Some(timer) = self.core.timer.borrow().as_ref() {
            timer.start_at(Instant::now());
        }
    }

    /// The display peak [`Self::set_display_peak`] set.
    pub fn display_peak(&self) -> Option<f64> {
        self.core.display_peak.get()
    }

    /// The newest converted frame, if one is ready and not shown yet.
    pub fn take_frame(&mut self) -> Option<SharedFrame> {
        let mut ring = self.core.ring.borrow_mut();
        ring.collect();
        let id = ring.ready.take()?;
        let slot = ring.slots.iter_mut().find(|s| s.id == id)?;
        slot.state = SlotState::Held;
        slot.frame
    }

    /// The compositor no longer reads the frame in `slot`; the ring may
    /// reuse it.
    pub fn release(&mut self, slot: u32) {
        let (starved, retired) = {
            let mut ring = self.core.ring.borrow_mut();
            let retired = match ring.slots.iter_mut().find(|s| s.id == slot) {
                Some(s) => {
                    if s.state == SlotState::Held {
                        s.state = SlotState::Free;
                    }
                    None
                }
                None => ring
                    .held_old
                    .iter()
                    .position(|s| s.id == slot)
                    .map(|i| ring.held_old.swap_remove(i)),
            };
            (std::mem::take(&mut ring.starved), retired)
        };
        if let Some(retired) = retired {
            match self.core.player.upgrade() {
                Some(player) => {
                    let mut st = player.state.borrow_mut();
                    self.core.retire(retired, st.converter.as_mut());
                }
                None => self.core.retire(retired, None),
            }
        }
        // The waiting frame is converted from the event loop, not here: the
        // conversion delivers player events, whose subscribers may call into
        // this output while the caller still holds it.
        if starved && let Some(timer) = self.core.timer.borrow().as_ref() {
            timer.start_at(Instant::now());
        }
    }

    /// Converts `frame` into the ring now, outside the player's clock, with
    /// the player's converter and HDR settings (the converter is created
    /// when the player has none yet). `Ok(false)` when every slot is held.
    /// For tests on devices without video decoding.
    #[doc(hidden)]
    pub fn convert_now(&mut self, frame: &DecodedFrame) -> Result<bool, Error> {
        let player = self
            .core
            .player
            .upgrade()
            .ok_or_else(|| Error::Unsupported("a shared output without its player".into()))?;
        let mut guard = player.state.borrow_mut();
        let st = &mut *guard;
        if st.converter.is_none() {
            st.converter = Some(Converter::new(&player.ctx.device()?)?);
        }
        let settings = st.hdr;
        let converter = st.converter.as_mut().expect("created above");
        self.core.convert(converter, frame, &settings)
    }
}

impl Drop for SharedOutput {
    fn drop(&mut self) {
        match self.core.player.upgrade() {
            Some(player) => {
                {
                    let mut st = player.state.borrow_mut();
                    st.shared_outputs
                        .retain(|w| w.upgrade().is_some_and(|c| !Rc::ptr_eq(&c, &self.core)));
                    self.core.destroy(st.converter.as_mut());
                }
                player.update_active();
                player.flush();
            }
            None => self.core.destroy(None),
        }
    }
}

/// Where a slot is.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SlotState {
    /// The ring may write it.
    Free,
    /// Converted, not taken yet.
    Ready,
    /// Taken; the compositor reads it until it is released.
    Held,
}

/// The player context's side of a slot.
struct MainSlot {
    image: Image,
    /// Records the acquisition after each conversion.
    cmd: vk::CommandBuffer,
    /// Waits for the conversion's sync file.
    wait: BinarySemaphore,
    /// Signalled after every earlier read of the image (exportable).
    reads_done: BinarySemaphore,
}

/// One image of the ring.
struct Slot {
    /// Unique within the output (slots of replaced rings keep theirs).
    id: u32,
    main: MainSlot,
    /// The video device's import (taken when the slot is retired).
    target: Option<TargetImage>,
    state: SlotState,
    /// Written before: the next conversion waits for the reads.
    written: bool,
    /// The timeline value of the last submission that used `main`'s
    /// command buffer and semaphores.
    last_value: u64,
    /// The frame it holds (ready or held).
    frame: Option<SharedFrame>,
}

/// The ring and its synchronisation (on the player's context).
struct Ring {
    pool: CommandPool,
    timeline: TimelineSemaphore,
    /// The last value submitted on `timeline`.
    submitted: u64,
    slots: Vec<Slot>,
    /// Slots of replaced rings the compositor still holds.
    held_old: Vec<Slot>,
    /// Retired slots, freed once `timeline` reaches their value.
    graveyard: Vec<(u64, MainSlot)>,
    format: vk::Format,
    size: (u32, u32),
    next_id: u32,
    /// The slot of the newest ready frame.
    ready: Option<u32>,
    /// A frame waits for a free slot.
    starved: bool,
}

/// What a shared output and its player share.
pub(crate) struct SharedCore {
    player: Weak<PlayerInner>,
    hdr_target: bool,
    /// The output's peak luminance (`SharedOutput::set_display_peak`).
    display_peak: Cell<Option<f64>>,
    vulkan: Context,
    device: VideoDevice,
    ring: RefCell<Ring>,
    timer: RefCell<Option<Timer>>,
    /// The sequence number of the frame converted last.
    shown: Cell<Option<u64>>,
    /// The output cannot work (logged once).
    failed: Cell<bool>,
    /// The last conversion failed (logged once until one succeeds).
    failing: Cell<bool>,
}

impl PlayerInner {
    /// [`crate::player::Player::add_shared_output`].
    pub(super) fn add_shared_output(
        self: &Rc<Self>,
        hdr_target: bool,
    ) -> Result<SharedOutput, Error> {
        let vulkan = self.ctx.vulkan().clone();
        let device = self.ctx.device()?;
        let main = vulkan.extensions();
        let video = device.features();
        if !(main.dmabuf && main.semaphore_sync_fd && video.dmabuf && video.semaphore_sync_fd) {
            return Err(Error::Unsupported(
                "the shared-image output without dmabuf and sync-file support on both Vulkan devices"
                    .into(),
            ));
        }
        let ring = Ring {
            pool: CommandPool::new(&vulkan, vulkan.graphics_queue().family())?,
            timeline: TimelineSemaphore::new(&vulkan, 0)?,
            submitted: 0,
            slots: Vec::new(),
            held_old: Vec::new(),
            graveyard: Vec::new(),
            format: SDR_FORMAT,
            size: (0, 0),
            next_id: 0,
            ready: None,
            starved: false,
        };
        let core = Rc::new(SharedCore {
            player: Rc::downgrade(self),
            hdr_target,
            display_peak: Cell::new(None),
            vulkan,
            device,
            ring: RefCell::new(ring),
            timer: RefCell::new(None),
            shown: Cell::new(None),
            failed: Cell::new(false),
            failing: Cell::new(false),
        });
        let w = Rc::downgrade(&core);
        let timer = Timer::new(&self.ctx.inner.event_loop, move || {
            if let Some(core) = w.upgrade()
                && let Some(player) = core.player.upgrade()
            {
                player.tick_shared(&core);
            }
        })?;
        *core.timer.borrow_mut() = Some(timer);
        self.state
            .borrow_mut()
            .shared_outputs
            .push(Rc::downgrade(&core));
        self.update_active();
        self.flush();
        Ok(SharedOutput { core })
    }

    /// Lets every shared output show the frame of now.
    pub(super) fn tick_shared_outputs(self: &Rc<Self>) {
        let cores: Vec<Rc<SharedCore>> = self
            .state
            .borrow()
            .shared_outputs
            .iter()
            .filter_map(Weak::upgrade)
            .collect();
        for core in cores {
            self.tick_shared(&core);
        }
    }

    /// A shared output: converts the frame of now when it differs from the
    /// converted one, arms its timer for the next frame.
    fn tick_shared(self: &Rc<Self>, core: &Rc<SharedCore>) {
        {
            let mut guard = self.state.borrow_mut();
            let st = &mut *guard;
            let timer = core.timer.borrow();
            if !st.started || st.frames.is_empty() || core.failed.get() {
                if let Some(timer) = timer.as_ref() {
                    timer.stop();
                }
                return;
            }
            let (index, _) = Self::pick(st, Instant::now());
            if let Some(i) = index
                && core.shown.get() != Some(st.frames[i].seq)
            {
                Self::before_convert(st, i);
                let settings = st.hdr;
                let result = match st.converter.as_mut() {
                    Some(converter) => core.convert(converter, &st.frames[i].frame, &settings),
                    None => Err(Error::Unsupported("a player without a converter".into())),
                };
                match result {
                    Ok(true) => {
                        if core.failing.replace(false) {
                            log::info!("the shared video output shows frames again");
                        }
                        core.shown.set(Some(st.frames[i].seq));
                        self.note_shown(st, i);
                    }
                    // Every slot is held: a release arms the timer again.
                    Ok(false) => {}
                    Err(e) => {
                        if matches!(e, Error::Unsupported(_)) {
                            core.failed.set(true);
                        }
                        // Once until a conversion succeeds again: the timer
                        // tries every frame.
                        if !core.failing.replace(true) {
                            log::error!("the shared video output shows nothing: {e}");
                        }
                    }
                }
            }
            // After the conversion: the clock may have started with it.
            let (_, next) = Self::pick(st, Instant::now());
            if let Some(timer) = timer.as_ref() {
                match next {
                    Some(at) if !core.failed.get() => timer.start_at(at.max(Instant::now())),
                    _ => timer.stop(),
                }
            }
            drop(timer);
            self.prune(st);
        }
        self.flush();
    }
}

/// Whether a working shared output exists (the player's demand).
pub(super) fn any_active(outputs: &[Weak<SharedCore>]) -> bool {
    outputs
        .iter()
        .filter_map(Weak::upgrade)
        .any(|core| !core.failed.get())
}

/// Calls `consider` with the shown frame of every working shared output
/// (the player's pruning).
pub(super) fn each_shown(outputs: &[Weak<SharedCore>], mut consider: impl FnMut(Option<u64>)) {
    for core in outputs.iter().filter_map(Weak::upgrade) {
        if !core.failed.get() {
            consider(core.shown.get());
        }
    }
}

/// The frames must be converted again (new HDR settings).
pub(super) fn invalidate(outputs: &[Weak<SharedCore>]) {
    for core in outputs.iter().filter_map(Weak::upgrade) {
        core.shown.set(None);
    }
}

/// The source stopped or a notice replaced it: nothing is ready, nothing is
/// converted, the timers stop.
pub(super) fn clear(outputs: &[Weak<SharedCore>]) {
    for core in outputs.iter().filter_map(Weak::upgrade) {
        core.shown.set(None);
        let mut ring = core.ring.borrow_mut();
        if let Some(id) = ring.ready.take()
            && let Some(slot) = ring.slots.iter_mut().find(|s| s.id == id)
        {
            slot.state = SlotState::Free;
        }
        ring.starved = false;
        drop(ring);
        if let Some(timer) = core.timer.borrow().as_ref() {
            timer.stop();
        }
    }
}

/// The player goes: the video device's imports are retired into its
/// converter (which waits for its work before it goes).
pub(super) fn detach(outputs: &[Weak<SharedCore>], converter: &mut Converter) {
    for core in outputs.iter().filter_map(Weak::upgrade) {
        let mut ring = core.ring.borrow_mut();
        let Ring {
            slots, held_old, ..
        } = &mut *ring;
        for slot in slots.iter_mut().chain(held_old.iter_mut()) {
            if let Some(target) = slot.target.take() {
                converter.retire_target(target);
            }
        }
        drop(ring);
        if let Some(timer) = core.timer.borrow().as_ref() {
            timer.stop();
        }
    }
}

impl SharedCore {
    /// Converts `frame` into a free slot and makes it the ready frame;
    /// `Ok(false)` when every slot is held.
    fn convert(
        &self,
        converter: &mut Converter,
        frame: &DecodedFrame,
        settings: &HdrSettings,
    ) -> Result<bool, Error> {
        let settings = &settings.for_display(self.display_peak.get());
        let path = if self.hdr_target {
            // An HDR target takes PQ/BT.2020 (EMBEDDED §5.4): the
            // compositor composes it, so its support is complete.
            let support = ColorSupport {
                available: true,
                parametric: true,
                set_luminances: true,
                pq: true,
                bt2020: true,
            };
            choose_path(
                &frame.color,
                settings,
                Some(&DisplayColor { hdr: true }),
                &support,
                true,
            )
        } else {
            choose_path(
                &frame.color,
                settings,
                None,
                &ColorSupport::default(),
                false,
            )
        };
        let (format, color) = match path {
            OutputPath::Passthrough => (HDR_FORMAT, SharedColor::Pq2020),
            OutputPath::ToneMapped => (SDR_FORMAT, SharedColor::Gamma22),
            OutputPath::Sdr => (SDR_FORMAT, SharedColor::Srgb),
        };
        let described = Described {
            color,
            peak: output_peak(path, &frame.color, &frame.hdr, settings),
            hdr: frame.hdr,
        };
        let visible = frame.picture.visible().extent;
        let size = texture_size((visible.width, visible.height), frame.sample_aspect);
        let params = ConvertParams {
            color: frame.color,
            hdr: frame.hdr,
            path,
            settings: *settings,
            fill: FillMode::Stretch,
            sample_aspect: frame.sample_aspect,
            // 8-bit targets only: the shader would quantise a float target.
            dither: format == SDR_FORMAT,
        };

        let mut ring = self.ring.borrow_mut();
        ring.collect();
        if ring.slots.is_empty() || ring.format != format || ring.size != size {
            let old = std::mem::take(&mut ring.slots);
            ring.ready = None;
            drop(ring);
            for slot in old {
                if slot.state == SlotState::Held {
                    self.ring.borrow_mut().held_old.push(slot);
                } else {
                    self.retire(slot, Some(converter));
                }
            }
            ring = self.ring.borrow_mut();
            self.create_ring(&mut ring, converter.device(), format, size)?;
        }
        let Some(index) = ring.slots.iter().position(|s| s.state == SlotState::Free) else {
            ring.starved = true;
            return Ok(false);
        };
        ring.starved = false;
        self.convert_into_slot(&mut ring, index, converter, frame, &params, described)?;
        // The frame that was ready and not taken is superseded.
        let id = ring.slots[index].id;
        if let Some(previous) = ring.ready.replace(id)
            && let Some(slot) = ring.slots.iter_mut().find(|s| s.id == previous)
            && slot.state == SlotState::Ready
        {
            slot.state = SlotState::Free;
        }
        Ok(true)
    }

    /// One conversion into `ring.slots[index]` and its acquisition on the
    /// player's context.
    fn convert_into_slot(
        &self,
        ring: &mut Ring,
        index: usize,
        converter: &mut Converter,
        frame: &DecodedFrame,
        params: &ConvertParams,
        described: Described,
    ) -> Result<(), Error> {
        let queue = self.vulkan.graphics_queue();
        let dev = self.vulkan.device();
        // The command buffer and the semaphores of the slot's last
        // acquisition are free once it completed.
        let last = ring.slots[index].last_value;
        if last > 0 && !ring.timeline.wait(last, Some(WAIT_LIMIT))? {
            return Err(Error::Unsupported(
                "a shared video frame whose acquisition does not finish within 5 s".into(),
            ));
        }
        let mut waits = Vec::new();
        if ring.slots[index].written {
            // Every read of the image was submitted before its release: a
            // signal after them in queue order is the converter's go.
            let signal = [vk::SemaphoreSubmitInfo::default()
                .semaphore(ring.slots[index].main.reads_done.raw)
                .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)];
            let submit = vk::SubmitInfo2::default().signal_semaphore_infos(&signal);
            queue.submit(&[submit], vk::Fence::null())?;
            if let Some(fd) = ring.slots[index].main.reads_done.try_export_sync_file()? {
                waits.push(fd);
            }
        }
        let slot = &mut ring.slots[index];
        let target = slot
            .target
            .as_ref()
            .ok_or_else(|| Error::Unsupported("a shared slot without its import".into()))?;
        let submitted =
            converter.convert_into(&frame.picture, params, TargetRef::of(target), waits, true)?;
        slot.written = true;
        slot.state = SlotState::Free;
        slot.frame = None;

        let graphics = queue.family();
        let foreign = if self.vulkan.extensions().queue_family_foreign {
            vk::QUEUE_FAMILY_FOREIGN_EXT
        } else {
            vk::QUEUE_FAMILY_EXTERNAL
        };
        let cmd = slot.main.cmd;
        let image = slot.main.image.raw;
        // SAFETY (whole block): `cmd` belongs to the ring's pool, and its
        // last submission completed (waited above); the image is the
        // slot's, alive while the slot is.
        unsafe {
            dev.reset_command_buffer(cmd, vk::CommandBufferResetFlags::empty())?;
            let begin = vk::CommandBufferBeginInfo::default()
                .flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
            dev.begin_command_buffer(cmd, &begin)?;
            // The converter released the image in GENERAL without a
            // transition, so the acquisition has none either.
            let acquire = [vk::ImageMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::NONE)
                .src_access_mask(vk::AccessFlags2::NONE)
                .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                .dst_access_mask(vk::AccessFlags2::MEMORY_READ)
                .old_layout(vk::ImageLayout::GENERAL)
                .new_layout(vk::ImageLayout::GENERAL)
                .src_queue_family_index(foreign)
                .dst_queue_family_index(graphics)
                .image(image)
                .subresource_range(gpu::color_range())];
            dev.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().image_memory_barriers(&acquire),
            );
            let to_sampled = [vk::ImageMemoryBarrier2::default()
                .src_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                .src_access_mask(vk::AccessFlags2::MEMORY_READ)
                .dst_stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)
                .dst_access_mask(vk::AccessFlags2::SHADER_SAMPLED_READ)
                .old_layout(vk::ImageLayout::GENERAL)
                .new_layout(vk::ImageLayout::SHADER_READ_ONLY_OPTIMAL)
                .src_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .dst_queue_family_index(vk::QUEUE_FAMILY_IGNORED)
                .image(image)
                .subresource_range(gpu::color_range())];
            dev.cmd_pipeline_barrier2(
                cmd,
                &vk::DependencyInfo::default().image_memory_barriers(&to_sampled),
            );
            dev.end_command_buffer(cmd)?;
        }
        let mut wait_infos = Vec::new();
        if let Some(fd) = submitted.sync_file {
            slot.main.wait.import_sync_file(fd)?;
            wait_infos.push(
                vk::SemaphoreSubmitInfo::default()
                    .semaphore(slot.main.wait.raw)
                    .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS),
            );
        }
        let value = ring.submitted + 1;
        let signal = [vk::SemaphoreSubmitInfo::default()
            .semaphore(ring.timeline.raw)
            .value(value)
            .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)];
        let commands = [vk::CommandBufferSubmitInfo::default().command_buffer(cmd)];
        let submit = vk::SubmitInfo2::default()
            .wait_semaphore_infos(&wait_infos)
            .command_buffer_infos(&commands)
            .signal_semaphore_infos(&signal);
        queue.submit(&[submit], vk::Fence::null())?;
        ring.submitted = value;
        let slot = &mut ring.slots[index];
        slot.last_value = value;
        slot.state = SlotState::Ready;
        slot.frame = Some(SharedFrame {
            image,
            format: slot.main.image.format,
            width: slot.main.image.extent.width,
            height: slot.main.image.extent.height,
            color: described.color,
            peak: described.peak,
            hdr: described.hdr,
            semaphore: ring.timeline.raw,
            value,
            slot: slot.id,
        });
        Ok(())
    }

    /// Creates [`RING`] slots of `format` and `size`.
    fn create_ring(
        &self,
        ring: &mut Ring,
        device: &VideoDevice,
        format: vk::Format,
        size: (u32, u32),
    ) -> Result<(), Error> {
        if size.0 == 0 || size.1 == 0 {
            return Err(Error::Unsupported("an empty video frame".into()));
        }
        let mut modifiers: Vec<u64> = self
            .vulkan
            .format_modifiers(fourcc_of(format), USAGE)
            .iter()
            .map(|m| m.modifier)
            .collect();
        if modifiers.is_empty() {
            modifiers.push(DRM_FORMAT_MOD_LINEAR);
        }
        // The ring takes the new slots, format and size together, so that a
        // failure part way leaves it empty (the next frame builds it again)
        // and never mixes slots of one format with another's description.
        let mut slots = Vec::with_capacity(RING);
        for _ in 0..RING {
            match self.new_slot(ring, device, format, &modifiers, size) {
                Ok(slot) => slots.push(slot),
                Err(e) => {
                    // Nothing was submitted with them yet.
                    for mut slot in slots {
                        if let Some(target) = slot.target.take() {
                            target.destroy(device);
                        }
                        ring.free_main(slot.main);
                    }
                    return Err(e);
                }
            }
        }
        ring.slots = slots;
        ring.format = format;
        ring.size = size;
        Ok(())
    }

    /// One free slot of `format` and `size`, not in the ring yet.
    fn new_slot(
        &self,
        ring: &mut Ring,
        device: &VideoDevice,
        format: vk::Format,
        modifiers: &[u64],
        size: (u32, u32),
    ) -> Result<Slot, Error> {
        let fourcc = fourcc_of(format);
        let image = Image::new_exportable(&self.vulkan, size.0, size.1, fourcc, modifiers, USAGE)?;
        let dmabuf = image.export_dmabuf()?;
        let target = TargetImage::import(device, &dmabuf, format)?;
        let main = match self.main_slot(ring, image) {
            Ok(main) => main,
            Err(e) => {
                target.destroy(device);
                return Err(e);
            }
        };
        let id = ring.next_id;
        ring.next_id = ring.next_id.wrapping_add(1);
        Ok(Slot {
            id,
            main,
            target: Some(target),
            state: SlotState::Free,
            written: false,
            last_value: 0,
            frame: None,
        })
    }

    /// The player context's resources of a slot around `image`.
    fn main_slot(&self, ring: &Ring, image: Image) -> Result<MainSlot, Error> {
        let wait = BinarySemaphore::new(&self.vulkan, false)?;
        let reads_done = BinarySemaphore::new(&self.vulkan, true)?;
        let cmd = ring.pool.allocate()?;
        Ok(MainSlot {
            image,
            cmd,
            wait,
            reads_done,
        })
    }

    /// Frees `slot`: its import through `converter` (or now, when the
    /// player's converter is gone and so is its work), its image once the
    /// player's queue passed every earlier use.
    fn retire(&self, mut slot: Slot, converter: Option<&mut Converter>) {
        if let Some(target) = slot.target.take() {
            match converter {
                Some(converter) => converter.retire_target(target),
                None => target.destroy(&self.device),
            }
        }
        let mut ring = self.ring.borrow_mut();
        let value = ring.submitted + 1;
        let signal = [vk::SemaphoreSubmitInfo::default()
            .semaphore(ring.timeline.raw)
            .value(value)
            .stage_mask(vk::PipelineStageFlags2::ALL_COMMANDS)];
        let submit = vk::SubmitInfo2::default().signal_semaphore_infos(&signal);
        match self
            .vulkan
            .graphics_queue()
            .submit(&[submit], vk::Fence::null())
        {
            Ok(()) => {
                ring.submitted = value;
                ring.graveyard.push((value, slot.main));
            }
            Err(e) => {
                log::warn!("retiring a shared video image: {e}; waiting for the queue");
                let _ = self.vulkan.graphics_queue().wait_idle();
                ring.free_main(slot.main);
            }
        }
    }

    /// Frees everything after the player's queue is idle (the video
    /// device's imports through `converter` when the player still has one).
    fn destroy(&self, mut converter: Option<&mut Converter>) {
        if let Some(timer) = self.timer.borrow_mut().take() {
            timer.stop();
        }
        let mut guard = self.ring.borrow_mut();
        let ring = &mut *guard;
        let slots: Vec<Slot> = ring
            .slots
            .drain(..)
            .chain(ring.held_old.drain(..))
            .collect();
        if let Err(e) = self.vulkan.graphics_queue().wait_idle() {
            log::warn!("waiting for the queue before freeing the shared video images: {e}");
        }
        for mut slot in slots {
            if let Some(target) = slot.target.take() {
                match converter.as_deref_mut() {
                    Some(converter) => converter.retire_target(target),
                    None => target.destroy(&self.device),
                }
            }
            ring.free_main(slot.main);
        }
        for (_, main) in std::mem::take(&mut ring.graveyard) {
            ring.free_main(main);
        }
        ring.ready = None;
    }
}

/// How a converted frame is described ([`SharedFrame::color`], [`SharedFrame::peak`], [`SharedFrame::hdr`]).
#[derive(Clone, Copy, Debug)]
struct Described {
    color: SharedColor,
    peak: f64,
    hdr: HdrMetadata,
}

/// The DRM format of a ring format.
fn fourcc_of(format: vk::Format) -> u32 {
    if format == HDR_FORMAT {
        HDR_FOURCC
    } else {
        SDR_FOURCC
    }
}

impl Ring {
    /// Frees retired slots the queue is done with.
    fn collect(&mut self) {
        if self.graveyard.is_empty() {
            return;
        }
        let reached = self.timeline.value().unwrap_or(0);
        let mut index = 0;
        while index < self.graveyard.len() {
            if self.graveyard[index].0 <= reached {
                let (_, main) = self.graveyard.swap_remove(index);
                self.free_main(main);
            } else {
                index += 1;
            }
        }
    }

    /// Frees a slot's resources on the player's context (the queue is done
    /// with them).
    fn free_main(&self, main: MainSlot) {
        self.pool.free(&[main.cmd]);
        drop(main);
    }
}
