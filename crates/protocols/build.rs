// HyperTK build script, no upstream counterpart (upstream runs
// wayland-scanner from meson).
//
// Generates the client bindings of every vendored XML in `protocols/` with
// hyperwm-scanner, in one run so that cross-file `types` resolve to sibling
// modules: <OUT_DIR>/<module>.rs, included by src/lib.rs.

use std::path::PathBuf;

use hyperwm_scanner::{Generator, Side};

/// The vendored protocols, in dependency order. Keep in sync with the
/// modules in src/lib.rs and with docs/API.md section 11.
const PROTOCOLS: &[&str] = &[
    "wayland.xml",
    "xdg-shell.xml",
    "viewporter.xml",
    "fractional-scale-v1.xml",
    "linux-dmabuf-v1.xml",
    "linux-drm-syncobj-v1.xml",
    "presentation-time.xml",
    "fifo-v1.xml",
    "commit-timing-v1.xml",
    "tablet-v2.xml",
    "cursor-shape-v1.xml",
    "pointer-gestures-unstable-v1.xml",
    "color-management-v1.xml",
    "single-pixel-buffer-v1.xml",
    "xdg-output-unstable-v1.xml",
    "wlr-layer-shell-unstable-v1.xml",
    "wlr-virtual-pointer-unstable-v1.xml",
    "ext-session-lock-v1.xml",
    "xdg-activation-v1.xml",
    "primary-selection-unstable-v1.xml",
    "text-input-unstable-v3.xml",
    "virtual-keyboard-unstable-v1.xml",
    // Batch 3 (the services): foreign toplevels, capture, idle, gamma and CTM,
    // clipboard management.
    "wlr-foreign-toplevel-management-unstable-v1.xml",
    "ext-foreign-toplevel-list-v1.xml",
    "ext-image-capture-source-v1.xml",
    "ext-image-copy-capture-v1.xml",
    "hyprland-toplevel-export-v1.xml",
    "wlr-screencopy-unstable-v1.xml",
    "ext-idle-notify-v1.xml",
    "idle-inhibit-unstable-v1.xml",
    "wlr-gamma-control-unstable-v1.xml",
    "hyprland-ctm-control-v1.xml",
    "ext-data-control-v1.xml",
    "wlr-data-control-unstable-v1.xml",
    // Batch 6: the input method (it refers to wayland.xml's wl_surface and
    // wl_seat only).
    "input-method-unstable-v2.xml",
];

fn main() {
    let manifest_dir =
        PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("OUT_DIR"));
    println!("cargo::rerun-if-changed=protocols");

    let mut generator = Generator::new()
        .side(Side::Client)
        .runtime_path("::hypertk_wayland_client")
        .inner_allow(false);
    for protocol in PROTOCOLS {
        let path = manifest_dir.join("protocols").join(protocol);
        println!("cargo::rerun-if-changed={}", path.display());
        generator = generator.protocol(path);
    }
    if let Err(e) = generator.write(&out_dir) {
        panic!("hyperwm-scanner failed: {e}");
    }
}
