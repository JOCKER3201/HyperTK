// HyperTK, no upstream counterpart: an integration test.
//
// Render targets created and dropped every frame give their device memory
// back (docs/EMBEDDED.md section 3.2): a renderer's offscreen layers come and
// go with animations, and one that shared a block with a long-lived texture
// would keep that whole block alive. Moved here from the lavapipe test of
// the former Vulkan core crate.
// `harness = false`: lavapipe is selected in `main` while the process has
// one thread, then the cases run one after another.

use hypertk_render::testing;
use hyperwm_vulkan::{Context, Image, ImageDesc, vk};

fn optimal_image(
    ctx: &Context,
    width: u32,
    height: u32,
    format: vk::Format,
    usage: vk::ImageUsageFlags,
) -> Image {
    Image::new(ctx, &ImageDesc::new(width, height, format, usage)).expect("optimal image")
}

/// Render targets created between long-lived textures (a renderer's
/// offscreen layers during an animation, icons uploaded meanwhile) give
/// their memory back when dropped: they live in blocks of their own, so the
/// textures do not pin the blocks the targets used.
fn transient_render_targets(ctx: &Context) {
    ctx.wait_idle().expect("idle");
    ctx.trim_memory();
    let before = ctx.memory_stats();
    let mut textures = Vec::new();
    let mut targets = Vec::new();
    for _ in 0..40 {
        // 1 MiB each.
        targets.push(optimal_image(
            ctx,
            512,
            512,
            vk::Format::R8G8B8A8_UNORM,
            vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
        ));
        // 256 KiB each: larger than any alignment gap a target leaves.
        textures.push(optimal_image(
            ctx,
            256,
            256,
            vk::Format::R8G8B8A8_UNORM,
            vk::ImageUsageFlags::SAMPLED | vk::ImageUsageFlags::TRANSFER_DST,
        ));
    }
    let during = ctx.memory_stats();
    drop(targets);
    let after = ctx.memory_stats();
    println!("  memory before {before:?}");
    println!("  memory with the targets {during:?}");
    println!("  memory after dropping them {after:?}");
    assert!(
        during.total_bytes() >= before.total_bytes() + (40 << 20),
        "the targets were allocated"
    );
    assert_eq!(
        after.suballocations + after.dedicated,
        before.suballocations + before.dedicated + 40
    );
    assert!(
        after.blocks <= before.blocks + 1,
        "the textures pin {} blocks after their neighbours were freed",
        after.blocks - before.blocks
    );
    drop(textures);
    assert_eq!(ctx.memory_stats(), before);
}

/// Large render targets (above half a render-target block) get memory of
/// their own, which goes back to the driver as soon as they are dropped.
fn large_render_targets_are_dedicated(ctx: &Context) {
    ctx.wait_idle().expect("idle");
    ctx.trim_memory();
    let before = ctx.memory_stats();
    // 8 MiB, above the 4 MiB limit of shared render-target blocks.
    let target = optimal_image(
        ctx,
        2048,
        1024,
        vk::Format::R8G8B8A8_UNORM,
        vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED,
    );
    let during = ctx.memory_stats();
    println!("  memory with the target {during:?}");
    assert_eq!(
        during.dedicated,
        before.dedicated + 1,
        "a dedicated allocation"
    );
    assert_eq!(during.blocks, before.blocks, "no shared block for it");
    drop(target);
    assert_eq!(ctx.memory_stats(), before);
}

fn main() {
    // SAFETY: first statement of main, no other thread exists yet.
    unsafe { testing::select_driver() };
    let Some(ctx) = testing::context("hypertk-render transient render targets test") else {
        return;
    };
    println!("device: {}", ctx.info().name);
    testing::run_cases(&[
        ("transient_render_targets", &|| {
            transient_render_targets(&ctx)
        }),
        ("large_render_targets_are_dedicated", &|| {
            large_render_targets_are_dedicated(&ctx)
        }),
    ]);
    ctx.wait_idle().expect("idle");
}
