// HyperTK, no upstream counterpart: the crate that holds the client bindings
// hyperwm-scanner generates from the vendored protocol XML (upstream:
// the `*-client-protocol.h` files wayland-scanner writes).
//
// The XML files in `protocols/` keep their copyright blocks, and every
// generated module starts with its protocol's block. The license texts are in
// LICENSES/MIT-wayland.txt, LICENSES/MIT-wayland-protocols.txt,
// LICENSES/HPND-sell-variant.txt, LICENSES/MIT-wlr-virtual-pointer.txt,
// LICENSES/MIT-virtual-keyboard.txt, LICENSES/MIT-wlr-screencopy.txt and
// LICENSES/BSD-3-Clause-hyprland-protocols.txt; NOTICE lists them.

//! Client-side Wayland protocol bindings for HyperTK.
//!
//! `build.rs` runs `hyperwm-scanner` (client side, runtime
//! `::hypertk_wayland_client`) over every vendored XML in one run; each XML
//! becomes one module named after its file stem in snake case. Generated
//! types are always written with their module (`wayland::CcWlSurface`,
//! `xdg_shell::CcXdgToplevel`), never glob-imported.
//!
//! [`globals::GlobalList`] keeps the registry's globals and binds them with
//! version negotiation. The public interface is fixed in docs/API.md,
//! section 11.

pub mod globals;

pub use globals::{BindError, GlobalInfo, GlobalList};

/// The lint list every generated module carries (`hyperwm_scanner::ALLOWED_LINTS`).
pub const GENERATED_LINTS: &str =
    "clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code";

/// The vendored XML files, by module name and file name.
pub const PROTOCOL_FILES: &[(&str, &str)] = &[
    ("wayland", "wayland.xml"),
    ("xdg_shell", "xdg-shell.xml"),
    ("viewporter", "viewporter.xml"),
    ("fractional_scale_v1", "fractional-scale-v1.xml"),
    ("linux_dmabuf_v1", "linux-dmabuf-v1.xml"),
    ("linux_drm_syncobj_v1", "linux-drm-syncobj-v1.xml"),
    ("presentation_time", "presentation-time.xml"),
    ("fifo_v1", "fifo-v1.xml"),
    ("commit_timing_v1", "commit-timing-v1.xml"),
    ("tablet_v2", "tablet-v2.xml"),
    ("cursor_shape_v1", "cursor-shape-v1.xml"),
    (
        "pointer_gestures_unstable_v1",
        "pointer-gestures-unstable-v1.xml",
    ),
    ("color_management_v1", "color-management-v1.xml"),
    ("single_pixel_buffer_v1", "single-pixel-buffer-v1.xml"),
    ("xdg_output_unstable_v1", "xdg-output-unstable-v1.xml"),
    (
        "wlr_layer_shell_unstable_v1",
        "wlr-layer-shell-unstable-v1.xml",
    ),
    (
        "wlr_virtual_pointer_unstable_v1",
        "wlr-virtual-pointer-unstable-v1.xml",
    ),
    ("ext_session_lock_v1", "ext-session-lock-v1.xml"),
    ("xdg_activation_v1", "xdg-activation-v1.xml"),
    (
        "primary_selection_unstable_v1",
        "primary-selection-unstable-v1.xml",
    ),
    ("text_input_unstable_v3", "text-input-unstable-v3.xml"),
    (
        "virtual_keyboard_unstable_v1",
        "virtual-keyboard-unstable-v1.xml",
    ),
    (
        "wlr_foreign_toplevel_management_unstable_v1",
        "wlr-foreign-toplevel-management-unstable-v1.xml",
    ),
    (
        "ext_foreign_toplevel_list_v1",
        "ext-foreign-toplevel-list-v1.xml",
    ),
    (
        "ext_image_capture_source_v1",
        "ext-image-capture-source-v1.xml",
    ),
    ("ext_image_copy_capture_v1", "ext-image-copy-capture-v1.xml"),
    (
        "hyperwm_toplevel_export_v1",
        "hyperwm-toplevel-export-v1.xml",
    ),
    (
        "wlr_screencopy_unstable_v1",
        "wlr-screencopy-unstable-v1.xml",
    ),
    ("ext_idle_notify_v1", "ext-idle-notify-v1.xml"),
    ("idle_inhibit_unstable_v1", "idle-inhibit-unstable-v1.xml"),
    (
        "wlr_gamma_control_unstable_v1",
        "wlr-gamma-control-unstable-v1.xml",
    ),
    ("hyperwm_ctm_control_v1", "hyperwm-ctm-control-v1.xml"),
    ("ext_data_control_v1", "ext-data-control-v1.xml"),
    (
        "wlr_data_control_unstable_v1",
        "wlr-data-control-unstable-v1.xml",
    ),
    ("input_method_unstable_v2", "input-method-unstable-v2.xml"),
];

/// The core protocol (`wayland.xml`, libwayland 1.26.0).
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod wayland {
    include!(concat!(env!("OUT_DIR"), "/wayland.rs"));
}

/// `stable/xdg-shell/xdg-shell.xml` from wayland-protocols.
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod xdg_shell {
    include!(concat!(env!("OUT_DIR"), "/xdg_shell.rs"));
}

/// `stable/viewporter/viewporter.xml` from wayland-protocols.
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod viewporter {
    include!(concat!(env!("OUT_DIR"), "/viewporter.rs"));
}

/// `staging/fractional-scale/fractional-scale-v1.xml` from wayland-protocols.
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod fractional_scale_v1 {
    include!(concat!(env!("OUT_DIR"), "/fractional_scale_v1.rs"));
}

/// `stable/linux-dmabuf/linux-dmabuf-v1.xml` from wayland-protocols.
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod linux_dmabuf_v1 {
    include!(concat!(env!("OUT_DIR"), "/linux_dmabuf_v1.rs"));
}

/// `staging/linux-drm-syncobj/linux-drm-syncobj-v1.xml` from wayland-protocols.
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod linux_drm_syncobj_v1 {
    include!(concat!(env!("OUT_DIR"), "/linux_drm_syncobj_v1.rs"));
}

/// `stable/presentation-time/presentation-time.xml` from wayland-protocols.
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod presentation_time {
    include!(concat!(env!("OUT_DIR"), "/presentation_time.rs"));
}

/// `staging/fifo/fifo-v1.xml` from wayland-protocols.
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod fifo_v1 {
    include!(concat!(env!("OUT_DIR"), "/fifo_v1.rs"));
}

/// `staging/commit-timing/commit-timing-v1.xml` from wayland-protocols.
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod commit_timing_v1 {
    include!(concat!(env!("OUT_DIR"), "/commit_timing_v1.rs"));
}

/// `stable/tablet/tablet-v2.xml` from wayland-protocols.
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod tablet_v2 {
    include!(concat!(env!("OUT_DIR"), "/tablet_v2.rs"));
}

/// `staging/cursor-shape/cursor-shape-v1.xml` from wayland-protocols.
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod cursor_shape_v1 {
    include!(concat!(env!("OUT_DIR"), "/cursor_shape_v1.rs"));
}

/// `unstable/pointer-gestures/pointer-gestures-unstable-v1.xml` from wayland-protocols.
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod pointer_gestures_unstable_v1 {
    include!(concat!(env!("OUT_DIR"), "/pointer_gestures_unstable_v1.rs"));
}

/// `staging/color-management/color-management-v1.xml` from wayland-protocols.
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod color_management_v1 {
    include!(concat!(env!("OUT_DIR"), "/color_management_v1.rs"));
}

/// `staging/single-pixel-buffer/single-pixel-buffer-v1.xml` from wayland-protocols.
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod single_pixel_buffer_v1 {
    include!(concat!(env!("OUT_DIR"), "/single_pixel_buffer_v1.rs"));
}

/// `unstable/xdg-output/xdg-output-unstable-v1.xml` from wayland-protocols.
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod xdg_output_unstable_v1 {
    include!(concat!(env!("OUT_DIR"), "/xdg_output_unstable_v1.rs"));
}

/// `wlr-layer-shell-unstable-v1.xml` from wlr-protocols (as vendored by Hyprland 0.57.2).
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod wlr_layer_shell_unstable_v1 {
    include!(concat!(env!("OUT_DIR"), "/wlr_layer_shell_unstable_v1.rs"));
}

/// `wlr-virtual-pointer-unstable-v1.xml` from wlr-protocols (as vendored by
/// Hyprland 0.57.2); the test rig drives the pointer with it.
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod wlr_virtual_pointer_unstable_v1 {
    include!(concat!(env!("OUT_DIR"), "/wlr_virtual_pointer_unstable_v1.rs"));
}

/// `staging/ext-session-lock/ext-session-lock-v1.xml` from wayland-protocols
/// (`hypertk::LockWindow`).
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod ext_session_lock_v1 {
    include!(concat!(env!("OUT_DIR"), "/ext_session_lock_v1.rs"));
}

/// `staging/xdg-activation/xdg-activation-v1.xml` from wayland-protocols
/// (activation tokens for launching applications).
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod xdg_activation_v1 {
    include!(concat!(env!("OUT_DIR"), "/xdg_activation_v1.rs"));
}

/// `unstable/primary-selection/primary-selection-unstable-v1.xml` from
/// wayland-protocols (the middle-click selection).
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod primary_selection_unstable_v1 {
    include!(concat!(env!("OUT_DIR"), "/primary_selection_unstable_v1.rs"));
}

/// `unstable/text-input/text-input-unstable-v3.xml` from wayland-protocols
/// (HPND-sell-variant; input methods in text fields, batch 6).
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod text_input_unstable_v3 {
    include!(concat!(env!("OUT_DIR"), "/text_input_unstable_v3.rs"));
}

/// `virtual-keyboard-unstable-v1.xml` as vendored by Hyprland 0.57.2 (MIT);
/// the test rig types with it.
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod virtual_keyboard_unstable_v1 {
    include!(concat!(env!("OUT_DIR"), "/virtual_keyboard_unstable_v1.rs"));
}

/// `wlr-foreign-toplevel-management-unstable-v1.xml` from wlr-protocols, as vendored by Hyprland
/// 0.57.2 (HPND-sell-variant; `hypertk-svc-wayland`'s foreign toplevels).
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod wlr_foreign_toplevel_management_unstable_v1 {
    include!(concat!(env!("OUT_DIR"), "/wlr_foreign_toplevel_management_unstable_v1.rs"));
}

/// `staging/ext-foreign-toplevel-list/ext-foreign-toplevel-list-v1.xml` from
/// wayland-protocols (toplevel identifiers, capture sources).
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod ext_foreign_toplevel_list_v1 {
    include!(concat!(env!("OUT_DIR"), "/ext_foreign_toplevel_list_v1.rs"));
}

/// `staging/ext-image-capture-source/ext-image-capture-source-v1.xml` from
/// wayland-protocols (capture sources of outputs and toplevels).
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod ext_image_capture_source_v1 {
    include!(concat!(env!("OUT_DIR"), "/ext_image_capture_source_v1.rs"));
}

/// `staging/ext-image-copy-capture/ext-image-copy-capture-v1.xml` from
/// wayland-protocols (screen and window capture).
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod ext_image_copy_capture_v1 {
    include!(concat!(env!("OUT_DIR"), "/ext_image_copy_capture_v1.rs"));
}

/// `hyperwm-toplevel-export-v1.xml` from HyperWM (hyprland-protocols' file
/// with HyperWM's names, BSD-3-Clause; window capture by window address or
/// wlr handle).
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod hyperwm_toplevel_export_v1 {
    include!(concat!(env!("OUT_DIR"), "/hyperwm_toplevel_export_v1.rs"));
}

/// `wlr-screencopy-unstable-v1.xml` from wlr-protocols, as vendored by Hyprland
/// 0.57.2 (MIT; output regions for screenshots and the colour picker).
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod wlr_screencopy_unstable_v1 {
    include!(concat!(env!("OUT_DIR"), "/wlr_screencopy_unstable_v1.rs"));
}

/// `staging/ext-idle-notify/ext-idle-notify-v1.xml` from wayland-protocols
/// (idle notification, version 2 with and without inhibitors honoured).
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod ext_idle_notify_v1 {
    include!(concat!(env!("OUT_DIR"), "/ext_idle_notify_v1.rs"));
}

/// `unstable/idle-inhibit/idle-inhibit-unstable-v1.xml` from wayland-protocols
/// (idle inhibition on a surface).
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod idle_inhibit_unstable_v1 {
    include!(concat!(env!("OUT_DIR"), "/idle_inhibit_unstable_v1.rs"));
}

/// `wlr-gamma-control-unstable-v1.xml` from wlr-protocols, as vendored by Hyprland
/// 0.57.2 (HPND-sell-variant; gamma ramps per output).
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod wlr_gamma_control_unstable_v1 {
    include!(concat!(env!("OUT_DIR"), "/wlr_gamma_control_unstable_v1.rs"));
}

/// `hyperwm-ctm-control-v1.xml` from HyperWM (hyprland-protocols' file with
/// HyperWM's names, version 2 with `blocked`, BSD-3-Clause; colour
/// transformation matrices per output).
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod hyperwm_ctm_control_v1 {
    include!(concat!(env!("OUT_DIR"), "/hyperwm_ctm_control_v1.rs"));
}

/// `staging/ext-data-control/ext-data-control-v1.xml` from wayland-protocols
/// (clipboard management).
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod ext_data_control_v1 {
    include!(concat!(env!("OUT_DIR"), "/ext_data_control_v1.rs"));
}

/// `wlr-data-control-unstable-v1.xml` from wlr-protocols, as vendored by Hyprland
/// 0.57.2 (HPND-sell-variant; clipboard management where ext-data-control is
/// missing).
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod wlr_data_control_unstable_v1 {
    include!(concat!(env!("OUT_DIR"), "/wlr_data_control_unstable_v1.rs"));
}

/// `input-method-unstable-v2.xml` as vendored by Hyprland 0.57.2 (MIT;
/// `hypertk-svc-wayland`'s input method, batch 6).
#[rustfmt::skip]
#[allow(clippy::too_many_arguments, clippy::type_complexity, clippy::module_inception, dead_code, missing_docs)]
pub mod input_method_unstable_v2 {
    include!(concat!(env!("OUT_DIR"), "/input_method_unstable_v2.rs"));
}
