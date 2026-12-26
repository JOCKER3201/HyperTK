// HyperTK, no upstream counterpart: an integration test.
//
// Dmabuf export with DRM format modifiers on the real GPU: the device of
// the first render node (VK_EXT_physical_device_drm), its modifiers for
// B8G8R8A8 colour attachments, an exportable modifier image cleared and
// exported, imported again (explicit modifier and plane layouts) and read
// back. Runs only when HYPERTK_TEST_REAL_GPU=1 (never several GPU tests at
// once); skips with a message when the device lacks an extension.
// `harness = false`.

mod common;

use hypertk_vk::format::fourcc;
use hypertk_vk::{Context, ContextOptions, DrmNode, Image, ImageDesc, vk};

/// The variable that enables this test.
const ENABLE: &str = "HYPERTK_TEST_REAL_GPU";

fn main() {
    if std::env::var_os(ENABLE).is_none_or(|v| v != "1") {
        println!("real_gpu: skipped (set {ENABLE}=1 to run it on the real GPU)");
        return;
    }
    let node = std::fs::read_dir("/dev/dri").ok().and_then(|dir| {
        let mut nodes: Vec<_> = dir
            .filter_map(|e| e.ok().map(|e| e.path()))
            .filter(|p| p.to_string_lossy().contains("renderD"))
            .collect();
        nodes.sort();
        nodes.first().and_then(|p| DrmNode::from_path(p).ok())
    });
    let ctx = Context::new(&ContextOptions {
        application_name: "hypertk-vk real GPU test".into(),
        drm_node: node,
        ..Default::default()
    })
    .expect("Vulkan context on the real GPU");
    let info = ctx.info();
    eprintln!(
        "  device {} ({:?}), render node {:?}, {:?}",
        info.name,
        info.device_type,
        info.render_node,
        ctx.extensions()
    );
    if let (Some(node), true) = (node, ctx.extensions().physical_device_drm) {
        assert!(
            info.render_node == Some(node) || info.primary_node == Some(node),
            "the device of the requested DRM node was chosen"
        );
    }
    let exts = ctx.extensions();
    if !(exts.dmabuf && exts.drm_format_modifier) {
        println!("real_gpu: skipped (the device lacks dmabuf or modifier support: {exts:?})");
        return;
    }

    let format = vk::Format::B8G8R8A8_UNORM;
    let usage = vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC;
    let extent = vk::Extent2D {
        width: 256,
        height: 128,
    };
    let modifiers: Vec<u64> = ctx
        .format_modifiers(format, vk::FormatFeatureFlags2::COLOR_ATTACHMENT)
        .into_iter()
        .filter(|m| ctx.supports_dmabuf_image(format, m.modifier, usage, extent))
        .map(|m| m.modifier)
        .collect();
    eprintln!("  exportable modifiers: {modifiers:#x?}");
    assert!(!modifiers.is_empty(), "at least one exportable modifier");

    let image = Image::new(
        &ctx,
        &ImageDesc {
            width: extent.width,
            height: extent.height,
            format,
            usage,
            modifiers: modifiers.clone(),
            exportable: true,
            host_visible: false,
            mip_levels: 1,
        },
    )
    .expect("modifier image");
    let chosen = image.modifier.expect("the driver chose a modifier");
    assert!(modifiers.contains(&chosen));
    let pixels = common::clear_and_read(&ctx, &image, [0.25, 0.5, 0.75, 1.0]);
    common::assert_pixels(&pixels, [191, 128, 64, 255]);

    let dmabuf = image.export_dmabuf().expect("export");
    assert_eq!(dmabuf.fourcc, fourcc::ARGB8888);
    assert_eq!(dmabuf.modifier, chosen);
    assert!(!dmabuf.planes.is_empty());
    eprintln!(
        "  exported modifier {chosen:#x}, planes {:?}",
        dmabuf
            .planes
            .iter()
            .map(|p| (p.offset, p.stride))
            .collect::<Vec<_>>()
    );
    let imported = Image::import_dmabuf(&ctx, &dmabuf, usage).expect("import");
    assert_eq!(imported.modifier, Some(chosen));
    let pixels = common::clear_and_read(&ctx, &imported, [1.0, 0.0, 0.5, 1.0]);
    common::assert_pixels(&pixels, [128, 0, 255, 255]);
    ctx.wait_idle().expect("idle");
    println!("real_gpu: dmabuf export and import with modifier {chosen:#x} passed");
}
