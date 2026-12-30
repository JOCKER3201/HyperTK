// Ported from Mesa 26.2.0-devel (MIT):
//   src/vulkan/wsi/wsi_common_wayland.c (registry_handle_global,
//   wsi_wl_display_init: binding the globals, reading the default dmabuf
//   feedback and the wl_shm formats with round trips; presentation clock id;
//   colour manager capabilities)
// See LICENSES/MIT-mesa.txt.
//
// PORT: globals come from hypertk-protocols' GlobalList with version
//       negotiation instead of a registry listener; the connection's default
//       queue is used (Mesa uses a private queue per display).
// PORT: the default feedback object stays alive, so a changed main device
//       updates `main_device()` while the default queue is dispatched.

use std::cell::{Cell, RefCell};
use std::ops::RangeInclusive;
use std::rc::Rc;

use hypertk_core::EventLoop;
use hypertk_protocols::{
    BindError, GlobalList, color_management_v1, commit_timing_v1, fifo_v1, fractional_scale_v1,
    linux_dmabuf_v1, linux_drm_syncobj_v1, presentation_time, single_pixel_buffer_v1, viewporter,
    wayland,
};
use hypertk_wayland_client::{Connection, Interface, Proxy};
use hyperwm_utils::memory::Sp;
use hyperwm_vulkan::{ContextOptions, DrmNode};

use crate::feedback::{Feedback, FeedbackBuilder, FormatTable};
use crate::{Capabilities, DmabufFormat, Error};

/// What `wp_color_manager_v1` announced.
#[derive(Clone, Debug, Default)]
pub(crate) struct ColorSupport {
    pub(crate) features: Vec<u32>,
    pub(crate) transfer_functions: Vec<u32>,
    pub(crate) primaries: Vec<u32>,
    pub(crate) intents: Vec<u32>,
}

/// The connection-wide state shared by every surface.
pub(crate) struct ContextInner {
    pub(crate) conn: Connection,
    pub(crate) event_loop: EventLoop,
    pub(crate) compositor: Sp<wayland::CcWlCompositor>,
    pub(crate) shm: Option<Sp<wayland::CcWlShm>>,
    pub(crate) shm_formats: Rc<RefCell<Vec<u32>>>,
    pub(crate) dmabuf: Option<Sp<linux_dmabuf_v1::CcZwpLinuxDmabufV1>>,
    pub(crate) default_feedback: Rc<RefCell<FeedbackBuilder>>,
    _default_feedback_object: Option<Sp<linux_dmabuf_v1::CcZwpLinuxDmabufFeedbackV1>>,
    pub(crate) syncobj_manager: Option<Sp<linux_drm_syncobj_v1::CcWpLinuxDrmSyncobjManagerV1>>,
    pub(crate) presentation: Option<Sp<presentation_time::CcWpPresentation>>,
    pub(crate) clock_id: Rc<Cell<u32>>,
    pub(crate) viewporter: Option<Sp<viewporter::CcWpViewporter>>,
    pub(crate) fractional_scale: Option<Sp<fractional_scale_v1::CcWpFractionalScaleManagerV1>>,
    pub(crate) fifo: Option<Sp<fifo_v1::CcWpFifoManagerV1>>,
    pub(crate) commit_timing: Option<Sp<commit_timing_v1::CcWpCommitTimingManagerV1>>,
    pub(crate) color_manager: Option<Sp<color_management_v1::CcWpColorManagerV1>>,
    pub(crate) color_support: Rc<RefCell<ColorSupport>>,
    pub(crate) single_pixel_buffer:
        Option<Sp<single_pixel_buffer_v1::CcWpSinglePixelBufferManagerV1>>,
}

impl ContextInner {
    pub(crate) fn capabilities(&self) -> Capabilities {
        Capabilities {
            dmabuf: self.dmabuf.is_some() && self.default_feedback.borrow().generation() > 0,
            explicit_sync: self.syncobj_manager.is_some(),
            presentation_time: self.presentation.is_some(),
            viewporter: self.viewporter.is_some(),
            fractional_scale: self.fractional_scale.is_some(),
            fifo: self.fifo.is_some(),
            commit_timing: self.commit_timing.is_some(),
            color_management: self.color_manager.is_some(),
            single_pixel_buffer: self.single_pixel_buffer.is_some(),
            shm: self.shm.is_some(),
        }
    }

    pub(crate) fn main_device(&self) -> Option<DrmNode> {
        self.default_feedback.borrow().current().main_device
    }
}

/// Binds an optional global; a missing one or one too old is `None`.
fn optional(
    globals: &GlobalList,
    interface: &'static Interface,
    versions: RangeInclusive<u32>,
) -> Option<Proxy> {
    match globals.bind(interface, versions) {
        Ok(proxy) => Some(proxy),
        Err(BindError::Missing(_)) => None,
        Err(e) => {
            log::info!("not using {}: {e}", interface.name);
            None
        }
    }
}

/// Feeds a feedback object's events into `builder`; `on_done` sees each
/// complete feedback.
pub(crate) fn listen_feedback(
    object: &linux_dmabuf_v1::CcZwpLinuxDmabufFeedbackV1,
    builder: Rc<RefCell<FeedbackBuilder>>,
    on_done: impl Fn(&Feedback) + 'static,
) {
    let b = builder.clone();
    object.set_format_table(move |_, fd, size| match FormatTable::map(fd, size) {
        Ok(table) => b.borrow_mut().format_table(table),
        Err(e) => log::warn!("cannot map the dmabuf format table: {e}"),
    });
    let b = builder.clone();
    object.set_main_device(move |_, device| b.borrow_mut().main_device(device));
    let b = builder.clone();
    object.set_tranche_target_device(move |_, device| b.borrow_mut().tranche_target_device(device));
    let b = builder.clone();
    object.set_tranche_flags(move |_, flags| b.borrow_mut().tranche_flags(flags.0));
    let b = builder.clone();
    object.set_tranche_formats(move |_, indices| b.borrow_mut().tranche_formats(indices));
    let b = builder.clone();
    object.set_tranche_done(move |_| b.borrow_mut().tranche_done());
    object.set_done(move |_| {
        let feedback = builder.borrow_mut().done().clone();
        on_done(&feedback);
    });
}

/// The connection-wide part of presentation: globals and the default dmabuf
/// feedback.
pub struct PresentContext {
    pub(crate) inner: Rc<ContextInner>,
}

impl PresentContext {
    /// Binds `wl_compositor` (v4 to v6), `zwp_linux_dmabuf_v1` (v4+), the
    /// syncobj manager, `wp_presentation`, `wp_viewporter`,
    /// `wp_fractional_scale_manager_v1`, fifo, commit timing,
    /// `wp_color_manager_v1`, `wp_single_pixel_buffer_manager_v1` and
    /// `wl_shm` when present; waits (round trips) for the default feedback.
    pub fn new(
        conn: &Connection,
        globals: &GlobalList,
        event_loop: &EventLoop,
    ) -> Result<PresentContext, Error> {
        let compositor =
            wayland::CcWlCompositor::new(globals.bind(&wayland::WL_COMPOSITOR_INTERFACE, 4..=6)?);

        let shm = optional(globals, &wayland::WL_SHM_INTERFACE, 1..=2).map(wayland::CcWlShm::new);
        let shm_formats = Rc::new(RefCell::new(Vec::new()));
        if let Some(shm) = &shm {
            let formats = shm_formats.clone();
            shm.set_format(move |_, format| formats.borrow_mut().push(format.0));
        }

        let dmabuf = optional(
            globals,
            &linux_dmabuf_v1::ZWP_LINUX_DMABUF_V1_INTERFACE,
            4..=5,
        )
        .map(linux_dmabuf_v1::CcZwpLinuxDmabufV1::new);
        let syncobj_manager = optional(
            globals,
            &linux_drm_syncobj_v1::WP_LINUX_DRM_SYNCOBJ_MANAGER_V1_INTERFACE,
            1..=1,
        )
        .map(linux_drm_syncobj_v1::CcWpLinuxDrmSyncobjManagerV1::new);

        let presentation = optional(
            globals,
            &presentation_time::WP_PRESENTATION_INTERFACE,
            1..=2,
        )
        .map(presentation_time::CcWpPresentation::new);
        // CLOCK_MONOTONIC until the compositor says otherwise.
        let clock_id = Rc::new(Cell::new(libc::CLOCK_MONOTONIC as u32));
        if let Some(presentation) = &presentation {
            let id = clock_id.clone();
            presentation.set_clock_id(move |_, clk_id| id.set(clk_id));
        }

        let viewporter = optional(globals, &viewporter::WP_VIEWPORTER_INTERFACE, 1..=1)
            .map(viewporter::CcWpViewporter::new);
        let fractional_scale = optional(
            globals,
            &fractional_scale_v1::WP_FRACTIONAL_SCALE_MANAGER_V1_INTERFACE,
            1..=1,
        )
        .map(fractional_scale_v1::CcWpFractionalScaleManagerV1::new);
        let fifo = optional(globals, &fifo_v1::WP_FIFO_MANAGER_V1_INTERFACE, 1..=1)
            .map(fifo_v1::CcWpFifoManagerV1::new);
        let commit_timing = optional(
            globals,
            &commit_timing_v1::WP_COMMIT_TIMING_MANAGER_V1_INTERFACE,
            1..=1,
        )
        .map(commit_timing_v1::CcWpCommitTimingManagerV1::new);
        let single_pixel_buffer = optional(
            globals,
            &single_pixel_buffer_v1::WP_SINGLE_PIXEL_BUFFER_MANAGER_V1_INTERFACE,
            1..=1,
        )
        .map(single_pixel_buffer_v1::CcWpSinglePixelBufferManagerV1::new);

        let color_manager = optional(
            globals,
            &color_management_v1::WP_COLOR_MANAGER_V1_INTERFACE,
            1..=1,
        )
        .map(color_management_v1::CcWpColorManagerV1::new);
        let color_support = Rc::new(RefCell::new(ColorSupport::default()));
        if let Some(manager) = &color_manager {
            let s = color_support.clone();
            manager.set_supported_feature(move |_, f| s.borrow_mut().features.push(f.0));
            let s = color_support.clone();
            manager
                .set_supported_tf_named(move |_, tf| s.borrow_mut().transfer_functions.push(tf.0));
            let s = color_support.clone();
            manager.set_supported_primaries_named(move |_, p| s.borrow_mut().primaries.push(p.0));
            let s = color_support.clone();
            manager.set_supported_intent(move |_, i| s.borrow_mut().intents.push(i.0));
        }

        // The default feedback (wsi_wl_display_init: get_default_feedback,
        // then round trips until it is complete).
        let default_feedback = Rc::new(RefCell::new(FeedbackBuilder::default()));
        let default_feedback_object = dmabuf.as_ref().and_then(|dmabuf| {
            let object = linux_dmabuf_v1::CcZwpLinuxDmabufFeedbackV1::new(
                dmabuf.send_get_default_feedback()?,
            );
            listen_feedback(&object, default_feedback.clone(), |feedback| {
                log::debug!(
                    "default dmabuf feedback: main device {:?}, {} tranches",
                    feedback.main_device,
                    feedback.tranches.len()
                );
            });
            Some(object)
        });
        conn.roundtrip()?;
        if default_feedback_object.is_some() {
            for _ in 0..3 {
                if default_feedback.borrow().generation() > 0 {
                    break;
                }
                conn.roundtrip()?;
            }
            if default_feedback.borrow().generation() == 0 {
                log::warn!("the compositor sent no default dmabuf feedback");
            }
        }

        Ok(PresentContext {
            inner: Rc::new(ContextInner {
                conn: conn.clone(),
                event_loop: event_loop.clone(),
                compositor,
                shm,
                shm_formats,
                dmabuf,
                default_feedback,
                _default_feedback_object: default_feedback_object,
                syncobj_manager,
                presentation,
                clock_id,
                viewporter,
                fractional_scale,
                fifo,
                commit_timing,
                color_manager,
                color_support,
                single_pixel_buffer,
            }),
        })
    }

    /// What the compositor offers.
    pub fn capabilities(&self) -> Capabilities {
        self.inner.capabilities()
    }

    /// The compositor's main device from the default feedback.
    pub fn main_device(&self) -> Option<DrmNode> {
        self.inner.main_device()
    }

    /// The formats and modifiers of the default feedback.
    pub fn dmabuf_formats(&self) -> Vec<DmabufFormat> {
        self.inner.default_feedback.borrow().current().formats()
    }

    /// Options for [`hyperwm_vulkan::Context::new`] that select the main
    /// device (with the pipeline cache under `$XDG_CACHE_HOME/hypertk/`).
    pub fn vulkan_options(&self) -> ContextOptions {
        ContextOptions {
            application_name: "hypertk".into(),
            drm_node: self.main_device(),
            pipeline_cache_path: default_pipeline_cache_path(),
            ..Default::default()
        }
    }

    /// The compositor global.
    pub fn compositor(&self) -> &Sp<wayland::CcWlCompositor> {
        &self.inner.compositor
    }

    /// A new `wl_surface`.
    pub fn create_surface(&self) -> Sp<wayland::CcWlSurface> {
        wayland::CcWlSurface::new(
            self.inner
                .compositor
                .send_create_surface()
                .expect("wl_compositor is alive for the context's lifetime"),
        )
    }
}

/// HyperTK's pipeline cache file: `$XDG_CACHE_HOME/hypertk/pipeline-cache.bin`
/// (`$HOME/.cache` without `XDG_CACHE_HOME`); `None` when neither names an
/// absolute directory.
pub(crate) fn default_pipeline_cache_path() -> Option<std::path::PathBuf> {
    pipeline_cache_path_from(
        std::env::var_os("XDG_CACHE_HOME").map(std::path::PathBuf::from),
        std::env::var_os("HOME").map(std::path::PathBuf::from),
    )
}

fn pipeline_cache_path_from(
    xdg_cache_home: Option<std::path::PathBuf>,
    home: Option<std::path::PathBuf>,
) -> Option<std::path::PathBuf> {
    let cache = xdg_cache_home
        .filter(|path| path.is_absolute())
        .or_else(|| {
            home.filter(|path| path.is_absolute())
                .map(|home| home.join(".cache"))
        })?;
    Some(cache.join("hypertk").join("pipeline-cache.bin"))
}

#[cfg(test)]
mod pipeline_cache_tests {
    use std::path::PathBuf;

    use super::pipeline_cache_path_from;

    #[test]
    fn the_cache_lives_under_the_xdg_cache_directory() {
        assert_eq!(
            pipeline_cache_path_from(Some("/c".into()), Some("/h".into())),
            Some(PathBuf::from("/c/hypertk/pipeline-cache.bin"))
        );
        assert_eq!(
            pipeline_cache_path_from(Some("relative".into()), Some("/h".into())),
            Some(PathBuf::from("/h/.cache/hypertk/pipeline-cache.bin"))
        );
        assert_eq!(pipeline_cache_path_from(None, None), None);
    }
}
