//! HyperTK, no upstream counterpart: the offscreen pool stays bounded while
//! layers animate and gives its memory back once they stop.
//!
//! A popup with a drop shadow and a blurred shade behind it open and close
//! several times, their sizes changing every frame as an animation does;
//! frames are rendered with `Renderer::render` into one target, as a window
//! does (several frames in flight, no CPU wait, no manual `trim`). The pool
//! must stay within a bound during the animation, and after the popup closed
//! and the renderer was idle for a short while the next frame must free the
//! pooled images, and the suballocator must give its blocks back.
//!
//! Pool images may be larger than a pass (sizes are bucketed and larger
//! free images reused); a blurred, shadowed layer drawn into images left by
//! a larger one must look exactly like one drawn by a fresh renderer.
//!
//! Runs on lavapipe; `HYPERTK_TEST_REAL_GPU=1` (or
//! `HYPERTK_TEST_DEVICE=native`) keeps the loader's own device choice.

use std::time::Duration;

use hypertk_core::geom::{Color, CornerRadii, Point, Rect, Region};
use hypertk_render::testing;
use hypertk_render::{OffscreenStats, RenderTarget, Renderer, RendererOptions};
use hypertk_scene::{Effect, Fill, LayerNode, NodeId, NodeKind, RectNode, Scene};
use hypertk_text::FontDb;
use hyperwm_vulkan::{Context, Image, ImageDesc, MemoryStats, vk};

const WIDTH: u32 = 480;
const HEIGHT: u32 = 360;

/// Open-and-close cycles of the popup, and frames per direction.
const CYCLES: u32 = 4;
const FRAMES_PER_STROKE: u32 = 24;

/// Pooled images and bytes the animation may hold at once. The scene needs
/// about a dozen images per frame (two layers, a shadow, two blur
/// pyramids); exact-size pooling without trimming keeps every size it ever
/// rendered, which grows by about that much per frame.
const MAX_IMAGES: usize = 64;
const MAX_BYTES: u64 = 16 << 20;

/// Longer than the renderer's idle eviction time.
const IDLE: Duration = Duration::from_millis(1500);

struct Popup {
    shade: NodeId,
    shade_rect: NodeId,
    popup: NodeId,
    popup_rect: NodeId,
}

fn rect(rect: Rect, color: Color, radius: f32) -> NodeKind {
    NodeKind::Rect(RectNode {
        rect,
        fill: Fill::Solid(color),
        radii: CornerRadii::uniform(radius),
        border: None,
        antialiasing: true,
    })
}

fn open_popup(scene: &mut Scene) -> Popup {
    let root = scene.root();
    let shade = scene.append(
        root,
        NodeKind::Layer(LayerNode {
            opacity: 1.0,
            effects: vec![Effect::Blur { radius: 12.0 }],
            bounds: None,
        }),
    );
    let shade_rect = scene.append(
        shade,
        rect(
            Rect::new(0.0, 0.0, 10.0, 10.0),
            Color::new(0.1, 0.1, 0.2, 0.6),
            0.0,
        ),
    );
    let popup = scene.append(
        root,
        NodeKind::Layer(LayerNode {
            opacity: 0.9,
            effects: vec![Effect::DropShadow {
                offset: Point::new(0.0, 6.0),
                blur: 16.0,
                spread: 0.0,
                color: Color::new(0.0, 0.0, 0.0, 0.5),
            }],
            bounds: None,
        }),
    );
    let popup_rect = scene.append(
        popup,
        rect(Rect::new(0.0, 0.0, 10.0, 10.0), Color::WHITE, 12.0),
    );
    Popup {
        shade,
        shade_rect,
        popup,
        popup_rect,
    }
}

/// Sets the popup's and the shade's geometry for animation progress `t`
/// (0 closed, 1 open) of a popup that opens to `max_w × max_h`.
fn animate(scene: &mut Scene, popup: &Popup, t: f32, max_w: f32, max_h: f32) {
    let w = (24.0 + (max_w - 24.0) * t).round();
    let h = (16.0 + (max_h - 16.0) * t).round();
    let x = (WIDTH as f32 - w) / 2.0;
    let y = 40.0;
    scene.set_kind(
        popup.popup_rect,
        rect(Rect::new(x, y, w, h), Color::WHITE, 12.0),
    );
    scene.set_kind(
        popup.shade_rect,
        rect(
            Rect::new(x - 32.0, y - 24.0, w + 64.0, h + 48.0),
            Color::new(0.1, 0.1, 0.2, 0.6 * t),
            0.0,
        ),
    );
}

struct Frames {
    renderer: Renderer,
    target: Image,
    fonts: FontDb,
    rendered: u32,
}

impl Frames {
    fn render(&mut self, scene: &Scene) {
        let damage = Region::from_rect(Rect::new(0.0, 0.0, WIDTH as f32, HEIGHT as f32));
        let target = RenderTarget {
            image: &self.target,
            old_layout: if self.rendered == 0 {
                vk::ImageLayout::UNDEFINED
            } else {
                vk::ImageLayout::GENERAL
            },
            final_layout: vk::ImageLayout::GENERAL,
            foreign: false,
            scale: 1.0,
            damage: &damage,
            clear: Some(Color::new(0.9, 0.9, 0.9, 1.0)),
            wait: &[],
            signal: &[],
        };
        self.renderer
            .render(scene, &target, &self.fonts)
            .expect("render");
        self.rendered += 1;
    }
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / (1u64 << 20) as f64
}

fn describe(label: &str, pool: OffscreenStats, memory: MemoryStats) {
    println!(
        "{label}: pool {} images, {:.1} MiB; suballocator {} blocks ({:.1} MiB, \
         {:.1} MiB used), {} dedicated ({:.1} MiB), total {:.1} MiB",
        pool.images,
        mib(pool.bytes),
        memory.blocks,
        mib(memory.block_bytes),
        mib(memory.suballocated_bytes),
        memory.dedicated,
        mib(memory.dedicated_bytes),
        mib(memory.total_bytes()),
    );
}

/// A blurred layer and a shadowed one around a `w × h` rectangle.
fn effects_scene(w: f32, h: f32) -> Scene {
    let mut scene = Scene::new();
    let root = scene.root();
    let blurred = scene.append(
        root,
        NodeKind::Layer(LayerNode {
            opacity: 1.0,
            effects: vec![Effect::Blur { radius: 6.0 }],
            bounds: None,
        }),
    );
    scene.append(
        blurred,
        rect(
            Rect::new(13.0, 11.0, w, h),
            Color::new(0.8, 0.1, 0.4, 1.0),
            0.0,
        ),
    );
    scene.append(
        blurred,
        rect(Rect::new(17.0, 15.0, 9.0, 5.0), Color::WHITE, 0.0),
    );
    let shadowed = scene.append(
        root,
        NodeKind::Layer(LayerNode {
            opacity: 1.0,
            effects: vec![Effect::DropShadow {
                offset: Point::new(2.5, 3.5),
                blur: 5.0,
                spread: 0.0,
                color: Color::new(0.0, 0.0, 0.0, 0.7),
            }],
            bounds: None,
        }),
    );
    scene.append(
        shadowed,
        rect(
            Rect::new(70.0, 30.0, w * 0.5, h),
            Color::new(0.9, 0.8, 0.2, 1.0),
            6.0,
        ),
    );
    scene
}

/// A small effects scene rendered by a fresh renderer and by one whose pool
/// holds the (larger) images of a bigger version; returns a failure.
fn reuse_matches_fresh(ctx: &Context, fonts: &FontDb) -> Option<String> {
    let (w, h) = (112, 84);
    let clear = Color::new(0.95, 0.95, 0.95, 1.0);
    let small = effects_scene(37.0, 23.0);
    let mut fresh = Renderer::new(ctx, RendererOptions::default()).expect("renderer");
    let expected = fresh
        .render_to_pixels(&small, w, h, 1.0, clear, fonts)
        .expect("fresh render");
    drop(fresh);
    let mut reused = Renderer::new(ctx, RendererOptions::default()).expect("renderer");
    reused
        .render_to_pixels(&effects_scene(49.0, 31.0), w, h, 1.0, clear, fonts)
        .expect("larger render");
    let pooled = reused.offscreen_stats();
    let actual = reused
        .render_to_pixels(&small, w, h, 1.0, clear, fonts)
        .expect("reusing render");
    let after = reused.offscreen_stats();
    let max = expected
        .iter()
        .zip(&actual)
        .map(|(a, b)| a.abs_diff(*b))
        .max()
        .unwrap_or(0);
    println!(
        "reuse: {} pooled images after the larger scene, {} after the smaller one; max \
         difference from a fresh renderer {max}",
        pooled.images, after.images
    );
    if after.images != pooled.images {
        return Some(format!(
            "the smaller scene allocated {} images instead of reusing the larger ones",
            after.images - pooled.images
        ));
    }
    (max > 1).then(|| format!("reused pool images change the output (max difference {max})"))
}

/// Fails the case with every message in `failures`.
fn assert_no_failures(failures: &[String]) {
    for failure in failures {
        println!("FAILED {failure}");
    }
    assert!(failures.is_empty(), "{} checks failed", failures.len());
}

/// The pool stays within its bounds while a popup animates, and the pool
/// and the allocator give their memory back once it closed.
fn pool_stays_bounded(ctx: &Context) {
    let ctx = ctx.clone();
    let target = Image::new(
        &ctx,
        &ImageDesc::new(
            WIDTH,
            HEIGHT,
            vk::Format::R8G8B8A8_UNORM,
            vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC,
        ),
    )
    .expect("target image");
    let mut frames = Frames {
        renderer: Renderer::new(&ctx, RendererOptions::default()).expect("renderer"),
        target,
        fonts: FontDb::new(),
        rendered: 0,
    };
    let mut failures = Vec::new();

    // A static background so that the renderer's own resources exist.
    let mut scene = Scene::new();
    let root = scene.root();
    scene.append(
        root,
        rect(
            Rect::new(16.0, 16.0, 120.0, 80.0),
            Color::new(0.2, 0.4, 0.8, 1.0),
            8.0,
        ),
    );
    for _ in 0..4 {
        frames.render(&scene);
    }
    ctx.wait_idle().expect("wait idle");
    // The allocator keeps one empty block of mapped memory for the next
    // staging buffer; measurements start and end without it.
    ctx.trim_memory();
    let baseline = ctx.memory_stats();
    describe("baseline", frames.renderer.offscreen_stats(), baseline);

    // The animation: every frame a new popup and shade size.
    let popup = open_popup(&mut scene);
    let mut peak = OffscreenStats::default();
    let mut peak_memory = 0;
    for cycle in 0..CYCLES {
        let max_w = 300.0 + 23.0 * cycle as f32;
        let max_h = 200.0 + 17.0 * cycle as f32;
        let strokes = (0..FRAMES_PER_STROKE)
            .map(|i| (i + 1) as f32 / FRAMES_PER_STROKE as f32)
            .chain((0..FRAMES_PER_STROKE).map(|i| 1.0 - (i + 1) as f32 / FRAMES_PER_STROKE as f32));
        for t in strokes {
            animate(&mut scene, &popup, t, max_w, max_h);
            frames.render(&scene);
            let stats = frames.renderer.offscreen_stats();
            peak.images = peak.images.max(stats.images);
            peak.bytes = peak.bytes.max(stats.bytes);
            peak_memory = peak_memory.max(ctx.memory_stats().total_bytes());
        }
        describe(
            &format!("after cycle {}", cycle + 1),
            frames.renderer.offscreen_stats(),
            ctx.memory_stats(),
        );
    }
    println!(
        "peak during the animation: pool {} images, {:.1} MiB; suballocator {:.1} MiB",
        peak.images,
        mib(peak.bytes),
        mib(peak_memory)
    );
    if peak.images > MAX_IMAGES || peak.bytes > MAX_BYTES {
        failures.push(format!(
            "the pool grew to {} images ({:.1} MiB) during the animation; bound {MAX_IMAGES} \
             images, {:.1} MiB",
            peak.images,
            mib(peak.bytes),
            mib(MAX_BYTES)
        ));
    }

    // The popup closes; after an idle period one more frame (a clock
    // tick, say) frees what the pool kept.
    scene.remove(popup.popup);
    scene.remove(popup.shade);
    frames.render(&scene);
    std::thread::sleep(IDLE);
    frames.render(&scene);
    ctx.wait_idle().expect("wait idle");
    ctx.trim_memory();
    let after = frames.renderer.offscreen_stats();
    let memory = ctx.memory_stats();
    describe("after the idle period", after, memory);
    if after.images != 0 || after.bytes != 0 {
        failures.push(format!(
            "{} pooled images ({:.1} MiB) left after the popup closed and an idle period",
            after.images,
            mib(after.bytes)
        ));
    }
    if memory.total_bytes() > baseline.total_bytes() {
        failures.push(format!(
            "the suballocator holds {:.1} MiB after the idle period, {:.1} MiB before the \
             animation",
            mib(memory.total_bytes()),
            mib(baseline.total_bytes())
        ));
    }

    // Idle without any further frame: `Renderer::trim` (which windows call
    // from an idle timer) frees what the last frames used.
    let popup = open_popup(&mut scene);
    animate(&mut scene, &popup, 1.0, 320.0, 220.0);
    frames.render(&scene);
    frames.render(&scene);
    let open = frames.renderer.offscreen_stats();
    describe("popup open", open, ctx.memory_stats());
    if open.images == 0 {
        failures.push("an open popup renders without offscreen images".into());
    }
    scene.remove(popup.popup);
    scene.remove(popup.shade);
    frames.render(&scene);
    std::thread::sleep(IDLE);
    frames.renderer.trim();
    ctx.wait_idle().expect("wait idle");
    let trimmed = frames.renderer.offscreen_stats();
    describe("after an idle trim", trimmed, ctx.memory_stats());
    if trimmed.images != 0 {
        failures.push(format!(
            "{} pooled images left after an idle trim",
            trimmed.images
        ));
    }

    drop(frames);
    assert_no_failures(&failures);
}

fn main() {
    // SAFETY: called first in main, while the process is single-threaded.
    unsafe { testing::select_driver() };
    hypertk_core::log::init_for_tests();
    let Some(ctx) = testing::context("hypertk-render offscreen pool test") else {
        return;
    };
    println!("device: {}", ctx.info().name);
    let fonts = FontDb::new();
    testing::run_cases(&[
        ("reuse_matches_fresh", &|| {
            let failures: Vec<String> = reuse_matches_fresh(&ctx, &fonts).into_iter().collect();
            assert_no_failures(&failures);
        }),
        ("pool_stays_bounded", &|| pool_stays_bounded(&ctx)),
    ]);
}
