// HyperTK integration test, no upstream counterpart.
//
// The capture paths that need a Vulkan renderer, on lavapipe (Mesa's
// software Vulkan, chosen in `main` before any thread exists; "skipped"
// without it), one case after another:
//
// - external textures (`hypertk-render`'s `external.rs`): an exportable
//   image filled by a clear, imported with `import_external_texture`, its
//   content changed with a sync file from a signalled binary semaphore and
//   drawn by `render_to_pixels`: the clear colour (alpha 1 through the
//   opaque swizzle); `external_release_fence` after a frame that sampled
//   it signals, and is `None` for a texture nothing sampled;
// - live captures over `wl_shm` against fakes on HyperWM's server core:
//   ext-image-copy-capture (`buffer_size 4×2`, `shm_format XRGB8888`,
//   `transform(6)`, the fake writing known pixels through the pool's fd),
//   demand, `failed(stopped)` and session `stopped`; hyperwm-toplevel-
//   export (`buffer`, `buffer_done`, `copy`, `flags(y_invert)`, `ready`) and
//   its refusal before the first frame (HyperWM's answer for an unknown
//   handle); a frame object the fake never makes (a safety net: HyperWM
//   always makes it) stops the capture as `SourceGone` and gets no
//   request. The texture's pixels are read back
//   with `render_to_pixels` and equal the fake's with alpha 255;
// - screenshots: the eight transforms of a 4×2 picture turned upright
//   (expected from wlroots 0.20.2 `util/box.c` `wlr_box_transform`),
//   XRGB2101010 rounded to 8 bits (`round(v · 255 / 1023)`, by hand), the
//   PNG encoding decoded back, a region through wlr-screencopy's
//   `capture_output_region`, and a region cropped with the xdg-output
//   logical size, which is also the colour picker's path.

mod capture_support;

use std::cell::RefCell;
use std::rc::Rc;
use std::sync::atomic::Ordering;
use std::time::Duration;

use capture_support::{Fake, World, global, watchdog};
use hypertk::text::FontDb;
use hypertk_core::geom::{Color, IRect, Rect, Region};
use hypertk_protocols::{
    ext_image_capture_source_v1 as ext_source, ext_image_copy_capture_v1 as ext_copy,
    hyperwm_toplevel_export_v1 as export, wayland, wlr_screencopy_unstable_v1 as wlr,
    xdg_output_unstable_v1 as xdg_output,
};
use hypertk_render::testing;
use hypertk_render::{
    ExternalTextureOptions, RenderTarget, Renderer, RendererOptions, SemaphoreSignal,
};
use hypertk_scene::{BufferTransform, FillMode, ImageNode, LiveFrame, NodeKind, Scene};
use hypertk_svc_wayland::{
    Capture, CaptureBackend, CaptureEvent, CaptureSource, CaptureState, LiveOptions,
    ScreenshotOptions, StopReason,
};
use hyperwm_vulkan::format::fourcc_for_vk_format;
use hyperwm_vulkan::sync::wait_sync_file;
use hyperwm_vulkan::{BinarySemaphore, Context, Image, ImageDesc, vk};

/// `DRM_FORMAT_MOD_LINEAR`.
const DRM_FORMAT_MOD_LINEAR: u64 = 0;
use hypertk_wayland_client::{RawArgument, Sp};
use hyperwm_wayland_server::{Display, Global, Resource};

/// `wl_shm.format` codes.
const XRGB8888: u32 = 1;
const XRGB2101010: u32 = 0x3033_5258;

fn main() {
    // `HYPERTK_TEST_REAL_GPU=1` runs the cases on the machine's GPU
    // (dmabuf export of the external texture); else on lavapipe.
    // SAFETY: no other thread exists yet.
    unsafe { testing::select_driver() };
    hypertk_core::log::init_for_tests();
    let Some(ctx) = testing::context("hypertk svc-wayland capture tests") else {
        return;
    };
    let done = watchdog("capture_gpu", 240);
    let renderer = Rc::new(RefCell::new(
        Renderer::new(&ctx, RendererOptions::default()).expect("renderer"),
    ));
    let fonts = FontDb::new();
    testing::run_cases(&[
        ("external_textures", &|| {
            external_textures(&ctx, &renderer, &fonts)
        }),
        ("ext_capture_over_shm", &|| {
            ext_capture_over_shm(&ctx, &renderer, &fonts)
        }),
        ("hyperwm_export_over_shm", &|| {
            hyperwm_export_over_shm(&ctx, &renderer, &fonts)
        }),
        ("hyperwm_export_of_a_gone_window", &|| {
            hyperwm_export_of_a_gone_window(&ctx, &renderer, &fonts)
        }),
        ("screenshots_turn_upright", &|| {
            screenshots_turn_upright(&ctx, &renderer)
        }),
        ("screenshot_regions", &|| {
            screenshot_regions(&ctx, &renderer)
        }),
    ]);
    done.store(true, Ordering::SeqCst);
}

/// Renders an image node of `texture` (`width × height` texels) 1:1 and
/// returns the RGBA8 pixels.
fn read_texture(
    renderer: &Rc<RefCell<Renderer>>,
    fonts: &FontDb,
    texture: hypertk_scene::TextureId,
    width: u32,
    height: u32,
) -> Vec<u8> {
    let mut scene = Scene::new();
    let root = scene.root();
    scene.append(
        root,
        NodeKind::Image(ImageNode {
            rect: Rect::new(0.0, 0.0, width as f32, height as f32),
            texture,
            texture_size: (width, height),
            source_rect: None,
            fill_mode: FillMode::Stretch,
            smooth: false,
            mipmap: false,
            tint: Color::WHITE,
        }),
    );
    renderer
        .borrow_mut()
        .render_to_pixels(&scene, width, height, 1.0, Color::TRANSPARENT, fonts)
        .expect("render_to_pixels")
}

// ---------------------------------------------------------------------------
// External textures
// ---------------------------------------------------------------------------

/// An exportable image cleared to `color` by the renderer (left in
/// `GENERAL`, released to the foreign queue family) and the sync file of
/// the clear.
fn cleared_image(
    ctx: &Context,
    renderer: &Rc<RefCell<Renderer>>,
    fonts: &FontDb,
    color: Color,
) -> Option<(Image, Option<std::os::fd::OwnedFd>, bool)> {
    let usage = vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::SAMPLED;
    let format = vk::Format::R8G8B8A8_UNORM;
    let fourcc = fourcc_for_vk_format(format).expect("a DRM format");
    // Software drivers may offer no exportable image: the external path is
    // then exercised with a plain image (same barriers and fences).
    let exportable = ctx.extensions().dmabuf
        && ctx.supports_dmabuf_image(fourcc, DRM_FORMAT_MOD_LINEAR, usage, 8, 8);
    let image = if exportable {
        Image::new_exportable(ctx, 8, 8, fourcc, &[DRM_FORMAT_MOD_LINEAR], usage)
    } else {
        Image::new(ctx, &ImageDesc::new(8, 8, format, usage))
    }
    .expect("image");
    if exportable {
        // Exported once, as the capture path does.
        image.export_dmabuf().expect("export");
    }
    let semaphore = ctx
        .extensions()
        .semaphore_sync_fd
        .then(|| BinarySemaphore::new(ctx, true).expect("exportable semaphore"));
    let signal: Vec<SemaphoreSignal> = semaphore
        .iter()
        .map(|s| SemaphoreSignal {
            semaphore: s.raw,
            value: 0,
            stages: vk::PipelineStageFlags2::ALL_COMMANDS,
        })
        .collect();
    let damage = Region::from_rect(Rect::new(0.0, 0.0, 8.0, 8.0));
    renderer
        .borrow_mut()
        .render(
            &Scene::new(),
            &RenderTarget {
                image: &image,
                old_layout: vk::ImageLayout::UNDEFINED,
                final_layout: vk::ImageLayout::GENERAL,
                foreign: true,
                scale: 1.0,
                damage: &damage,
                clear: Some(color),
                wait: &[],
                signal: &signal,
            },
            fonts,
        )
        .expect("clear");
    let fence = semaphore
        .as_ref()
        .and_then(|s| s.try_export_sync_file().expect("export the clear's fence"));
    if fence.is_none() {
        // Nothing to wait for (or no sync-file export): finish the clear.
        ctx.wait_idle().expect("idle");
    }
    // The semaphore's payload went into the sync file.
    drop(semaphore);
    Some((image, fence, exportable))
}

fn external_textures(ctx: &Context, renderer: &Rc<RefCell<Renderer>>, fonts: &FontDb) {
    let color = Color::from_rgba8(200, 100, 50, 255);
    let Some((image, fence, exportable)) = cleared_image(ctx, renderer, fonts, color) else {
        unreachable!("an image is always made");
    };
    let had_fence = fence.is_some();
    let texture = renderer
        .borrow_mut()
        .import_external_texture(
            image,
            ExternalTextureOptions {
                foreign: true,
                opaque: false,
            },
        )
        .expect("import");
    assert_eq!(texture.size(), (8, 8));
    renderer
        .borrow_mut()
        .external_content_changed(&texture, fence)
        .expect("content changed");
    assert!(
        renderer
            .borrow_mut()
            .external_release_fence(&texture)
            .expect("release fence")
            .is_none(),
        "nothing sampled it yet"
    );
    let pixels = read_texture(renderer, fonts, texture.id(), 8, 8);
    for px in pixels.as_chunks::<4>().0 {
        assert_eq!(*px, [200, 100, 50, 255]);
    }
    let release = renderer
        .borrow_mut()
        .external_release_fence(&texture)
        .expect("release fence");
    match release {
        Some(fence) => assert!(
            wait_sync_file(
                std::os::fd::AsFd::as_fd(&fence),
                Some(Duration::from_secs(5))
            )
            .expect("wait"),
            "the release fence signals"
        ),
        None => {
            // The driver exported the finished frame's signal as fd -1
            // (software drivers may): nothing is pending.
            assert!(ctx.extensions().semaphore_sync_fd);
            println!("external_textures: the driver reported the release as complete");
        }
    }

    // Alpha through the opaque swizzle: a half-transparent clear reads 1.
    let half = Color::from_rgba8(100, 50, 25, 128);
    let Some((image, fence, _)) = cleared_image(ctx, renderer, fonts, half) else {
        unreachable!("an image is always made");
    };
    let opaque = renderer
        .borrow_mut()
        .import_external_texture(
            image,
            ExternalTextureOptions {
                foreign: true,
                opaque: true,
            },
        )
        .expect("import");
    renderer
        .borrow_mut()
        .external_content_changed(&opaque, fence)
        .expect("content changed");
    let pixels = read_texture(renderer, fonts, opaque.id(), 8, 8);
    // The clear stores premultiplied (50, 25, 13, 128); alpha reads as 1.
    let expected = half.premultiplied().map(|c| (c * 255.0).round() as u8);
    for px in pixels.as_chunks::<4>().0 {
        assert_eq!(&px[..3], &expected[..3], "{px:?}");
        assert_eq!(px[3], 255);
    }
    let plain = renderer_texture(renderer);
    assert!(
        renderer
            .borrow_mut()
            .external_content_changed(&plain, None)
            .is_err(),
        "a texture that is not external"
    );
    println!("external_textures: ok (exportable: {exportable}, acquire fence: {had_fence})");
}

fn renderer_texture(renderer: &Rc<RefCell<Renderer>>) -> hypertk_render::Texture {
    renderer
        .borrow_mut()
        .create_texture(
            1,
            1,
            hypertk_render::TextureFormat::Rgba8Premultiplied,
            &[0; 4],
            false,
        )
        .expect("texture")
}

// ---------------------------------------------------------------------------
// The fake capture globals
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, Default)]
struct Globals {
    ext: bool,
    toplevel_export: bool,
    wlr: bool,
    xdg: bool,
}

/// Writes the blob `key` into `buffer` (rows of its width).
fn write_blob(world: &Rc<World>, buffer: u32, key: &str) {
    let width = world
        .buffers
        .borrow()
        .get(&buffer)
        .map(|b| b.width as usize)
        .expect("a wl_shm buffer");
    let blob = world.blobs.borrow().get(key).cloned().unwrap_or_default();
    world.write_buffer(buffer, &blob, width * 4);
}

/// The ext frame: logs, writes the pixels, answers by the `mode` setting.
fn ext_frame(world: &Rc<World>, frame: &Resource) {
    let attached = Rc::new(std::cell::Cell::new(0u32));
    let w = world.clone();
    frame.set_dispatcher(move |frame, opcode, mut args| match opcode {
        0 => frame.destroy(),
        1 => attached.set(args.object().map_or(0, |o| o.id())),
        2 => {
            let (x, y, width, height) = (args.int(), args.int(), args.int(), args.int());
            w.log(format!("ext.damage {x} {y} {width} {height}"));
        }
        3 => {
            let answered = w.config("answered", 0);
            w.config
                .borrow_mut()
                .insert("answered".into(), answered + 1);
            w.log("ext.capture");
            match w.config("mode", 0) {
                0 if answered < w.config("limit", i64::MAX) => {
                    write_blob(&w, attached.get(), "pixels");
                    frame.post_event(0, vec![RawArgument::Uint(w.config("transform", 0) as u32)]);
                    frame.post_event(3, vec![]);
                }
                1 => frame.post_event(4, vec![RawArgument::Uint(2)]),
                _ => {}
            }
        }
        _ => {}
    });
}

fn capture_globals(display: &Display, world: &Rc<World>, which: Globals) -> Vec<Global> {
    let mut globals = Vec::new();
    if which.ext {
        globals.push(global(
            display,
            world,
            &ext_source::EXT_OUTPUT_IMAGE_CAPTURE_SOURCE_MANAGER_V1_INTERFACE,
            1,
            "output_sources",
            |world, r, opcode, mut args| {
                if opcode == 0 {
                    let id = args.new_id();
                    let output = args.object().map_or(0, |o| o.id());
                    world.log(format!("ext.source {output}"));
                    let source = Resource::create(
                        &r.client().expect("client"),
                        &ext_source::EXT_IMAGE_CAPTURE_SOURCE_V1_INTERFACE,
                        1,
                        id,
                    )
                    .expect("source");
                    source.set_dispatcher(|r, opcode, _| {
                        if opcode == 0 {
                            r.destroy();
                        }
                    });
                }
            },
        ));
        globals.push(global(
            display,
            world,
            &ext_copy::EXT_IMAGE_COPY_CAPTURE_MANAGER_V1_INTERFACE,
            1,
            "copy_manager",
            |world, r, opcode, mut args| {
                if opcode != 0 {
                    return;
                }
                let id = args.new_id();
                let _source = args.object();
                let options = args.uint();
                world.log(format!("ext.session {options}"));
                let session = Resource::create(
                    &r.client().expect("client"),
                    &ext_copy::EXT_IMAGE_COPY_CAPTURE_SESSION_V1_INTERFACE,
                    1,
                    id,
                )
                .expect("session");
                world.set("session", &session);
                let w = world.clone();
                session.set_dispatcher(move |session, opcode, mut args| match opcode {
                    0 => {
                        let id = args.new_id();
                        let frame = Resource::create(
                            &session.client().expect("client"),
                            &ext_copy::EXT_IMAGE_COPY_CAPTURE_FRAME_V1_INTERFACE,
                            1,
                            id,
                        )
                        .expect("frame");
                        ext_frame(&w, &frame);
                    }
                    1 => {
                        w.log("ext.session.destroy");
                        session.destroy();
                    }
                    _ => {}
                });
                session.post_event(
                    0,
                    vec![
                        RawArgument::Uint(world.config("width", 4) as u32),
                        RawArgument::Uint(world.config("height", 2) as u32),
                    ],
                );
                session.post_event(
                    1,
                    vec![RawArgument::Uint(
                        world.config("shm_format", XRGB8888 as i64) as u32,
                    )],
                );
                session.post_event(4, vec![]);
            },
        ));
    }
    if which.toplevel_export {
        globals.push(global(
            display,
            world,
            &export::HYPERWM_TOPLEVEL_EXPORT_MANAGER_V1_INTERFACE,
            2,
            "export",
            |world, r, opcode, mut args| {
                if opcode != 0 {
                    return;
                }
                let id = args.new_id();
                let (overlay, handle) = (args.int(), args.uint());
                world.log(format!("export.capture {handle:#x} {overlay}"));
                if world.config("export_gone", 0) == 1 {
                    // A compositor that creates no frame for a window it no
                    // longer has (HyperWM creates it and answers `failed`,
                    // `toplevel_export.rs`; this is the safety net's case):
                    // it sends nothing, so the id stays unknown and any
                    // request on it is the fatal `invalid object` error.
                    return;
                }
                let frame = Resource::create(
                    &r.client().expect("client"),
                    &export::HYPERWM_TOPLEVEL_EXPORT_FRAME_V1_INTERFACE,
                    2,
                    id,
                )
                .expect("frame");
                let w = world.clone();
                frame.set_dispatcher(move |frame, opcode, mut args| match opcode {
                    0 => {
                        let buffer = args.object().map_or(0, |o| o.id());
                        let ignore_damage = args.int();
                        w.log(format!("export.copy {ignore_damage}"));
                        write_blob(&w, buffer, "pixels");
                        frame.post_event(2, vec![RawArgument::Uint(1)]);
                        frame.post_event(
                            3,
                            vec![
                                RawArgument::Uint(0),
                                RawArgument::Uint(0),
                                RawArgument::Uint(0),
                            ],
                        );
                    }
                    1 => frame.destroy(),
                    _ => {}
                });
                if world.config("export_fail", 0) == 1 {
                    frame.post_event(4, vec![]);
                    return;
                }
                let (width, height) = (
                    world.config("width", 4) as u32,
                    world.config("height", 2) as u32,
                );
                frame.post_event(
                    0,
                    vec![
                        RawArgument::Uint(XRGB8888),
                        RawArgument::Uint(width),
                        RawArgument::Uint(height),
                        RawArgument::Uint(width * 4),
                    ],
                );
                frame.post_event(6, vec![]);
            },
        ));
    }
    if which.wlr {
        globals.push(global(
            display,
            world,
            &wlr::ZWLR_SCREENCOPY_MANAGER_V1_INTERFACE,
            3,
            "screencopy",
            |world, r, opcode, mut args| {
                let id = match opcode {
                    0 | 1 => args.new_id(),
                    _ => return,
                };
                let overlay = args.int();
                let _output = args.object();
                if opcode == 1 {
                    let (x, y, width, height) = (args.int(), args.int(), args.int(), args.int());
                    world.log(format!("wlr.region {x} {y} {width} {height} {overlay}"));
                } else {
                    world.log(format!("wlr.output {overlay}"));
                }
                let frame = Resource::create(
                    &r.client().expect("client"),
                    &wlr::ZWLR_SCREENCOPY_FRAME_V1_INTERFACE,
                    3,
                    id,
                )
                .expect("frame");
                let w = world.clone();
                frame.set_dispatcher(move |frame, opcode, mut args| match opcode {
                    0 => {
                        let buffer = args.object().map_or(0, |o| o.id());
                        w.log("wlr.copy");
                        write_blob(&w, buffer, "region_pixels");
                        frame.post_event(1, vec![RawArgument::Uint(0)]);
                        frame.post_event(
                            2,
                            vec![
                                RawArgument::Uint(0),
                                RawArgument::Uint(0),
                                RawArgument::Uint(0),
                            ],
                        );
                    }
                    1 => frame.destroy(),
                    _ => {}
                });
                let (width, height) = (
                    world.config("region_width", 4) as u32,
                    world.config("region_height", 2) as u32,
                );
                frame.post_event(
                    0,
                    vec![
                        RawArgument::Uint(XRGB8888),
                        RawArgument::Uint(width),
                        RawArgument::Uint(height),
                        RawArgument::Uint(width * 4),
                    ],
                );
                frame.post_event(6, vec![]);
            },
        ));
    }
    if which.xdg {
        globals.push(global(
            display,
            world,
            &xdg_output::ZXDG_OUTPUT_MANAGER_V1_INTERFACE,
            3,
            "xdg_output_manager",
            |world, r, opcode, mut args| {
                if opcode != 1 {
                    return;
                }
                let id = args.new_id();
                let xdg = Resource::create(
                    &r.client().expect("client"),
                    &xdg_output::ZXDG_OUTPUT_V1_INTERFACE,
                    r.version(),
                    id,
                )
                .expect("xdg output");
                xdg.set_dispatcher(|r, opcode, _| {
                    if opcode == 0 {
                        r.destroy();
                    }
                });
                xdg.post_event(
                    1,
                    vec![
                        RawArgument::Int(world.config("logical_width", 2) as i32),
                        RawArgument::Int(world.config("logical_height", 1) as i32),
                    ],
                );
            },
        ));
    }
    globals
}

/// A 4×2 XRGB8888 buffer with distinct pixels and a padding byte that is
/// not 255; returns the buffer bytes and the expected RGBA8 (alpha 255).
fn known_pixels() -> (Vec<u8>, Vec<u8>) {
    let mut buffer = Vec::new();
    let mut rgba = Vec::new();
    for y in 0..2u8 {
        for x in 0..4u8 {
            let (r, g, b) = (10 + 30 * x, 200 - 50 * y, 7 + x * 11 + y * 60);
            buffer.extend_from_slice(&[b, g, r, 0x12]);
            rgba.extend_from_slice(&[r, g, b, 255]);
        }
    }
    (buffer, rgba)
}

fn bind_output(fake: &Fake) -> Sp<wayland::CcWlOutput> {
    wayland::CcWlOutput::new(
        fake.globals
            .bind(&wayland::WL_OUTPUT_INTERFACE, 1..=4)
            .expect("wl_output"),
    )
}

// ---------------------------------------------------------------------------
// Live captures over wl_shm
// ---------------------------------------------------------------------------

fn ext_capture_over_shm(ctx: &Context, renderer: &Rc<RefCell<Renderer>>, fonts: &FontDb) {
    let fake = Fake::start(|display, world| {
        capture_globals(
            display,
            world,
            Globals {
                ext: true,
                ..Globals::default()
            },
        )
    });
    let (buffer, rgba) = known_pixels();
    fake.blob("pixels", buffer);
    fake.config("transform", 6);
    let output = bind_output(&fake);
    let capture = Capture::new(&fake.conn, &fake.globals, renderer.clone(), ctx).expect("capture");
    let backends = capture.backends();
    assert_eq!(backends.ext_image_copy_capture, 1);
    assert_eq!(backends.ext_output_source, 1);
    assert_eq!(backends.hyperwm_toplevel_export, 0);

    // Not live: one frame once something shows it.
    let live = capture
        .live(
            CaptureSource::Output(output.proxy().expect("output")),
            LiveOptions {
                paint_cursor: true,
                live: false,
            },
        )
        .expect("live capture");
    let events = Rc::new(RefCell::new(Vec::new()));
    let sink = events.clone();
    let _subscription = live.subscribe(move |e| sink.borrow_mut().push(*e));
    fake.settle();
    fake.settle();
    assert_eq!(
        fake.wait_log("ext.session"),
        "ext.session 1",
        "paint_cursors"
    );
    assert_eq!(fake.count_log("ext.capture"), 0, "no demand, no capture");
    assert_eq!(live.state(), CaptureState::Starting);
    assert_eq!(live.source_size(), Some((4, 2)));
    assert_eq!(live.backend(), Some(CaptureBackend::ExtImageCopyCapture));
    let texture = live.texture();
    let demand = texture.demand();
    assert!(fake.pump_until(Duration::from_secs(10), || texture.frame().is_some()));
    let frame: LiveFrame = texture.frame().expect("a frame");
    assert_eq!(frame.size, (4, 2));
    assert_eq!(frame.transform, BufferTransform::Flipped180);
    assert_eq!(fake.wait_log("ext.damage"), "ext.damage 0 0 4 2");
    assert_eq!(live.state(), CaptureState::Running);
    assert_eq!(read_texture(renderer, fonts, frame.texture, 4, 2), rgba);
    assert_eq!(
        *events.borrow(),
        vec![
            CaptureEvent::Frame {
                width: 4,
                height: 2
            },
            CaptureEvent::State(CaptureState::Running),
        ]
    );
    fake.settle();
    assert_eq!(fake.count_log("ext.capture"), 1, "not live: one frame");

    // The next frame fails with `stopped`: the source is gone.
    fake.config("mode", 1);
    live.capture_frame();
    assert!(fake.pump_until(Duration::from_secs(10), || live.state()
        == CaptureState::Stopped(StopReason::SourceGone)));
    assert_eq!(texture.frame(), Some(frame), "the last frame stays");
    drop(demand);
    drop(live);
    assert_eq!(
        texture.frame(),
        None,
        "dropping the capture clears the frame"
    );

    // Live: frames follow each other until the session stops.
    fake.config("mode", 0);
    fake.config("answered", 0);
    fake.config("limit", 3);
    let live = capture
        .live(
            CaptureSource::Output(output.proxy().expect("output")),
            LiveOptions {
                paint_cursor: false,
                live: true,
            },
        )
        .expect("live capture");
    let frames = Rc::new(std::cell::Cell::new(0));
    let sink = frames.clone();
    let _subscription = live.subscribe(move |e| {
        if matches!(e, CaptureEvent::Frame { .. }) {
            sink.set(sink.get() + 1);
        }
    });
    let texture = live.texture();
    let demand = texture.demand();
    assert!(fake.pump_until(Duration::from_secs(10), || frames.get() == 3));
    assert_eq!(texture.frame().map(|f| f.serial), Some(3));
    // Nothing shows it: paused.
    drop(demand);
    assert_eq!(live.state(), CaptureState::Paused);
    let demand = texture.demand();
    assert_eq!(live.state(), CaptureState::Running);
    fake.run(|world| world.object("session").post_event(5, vec![]));
    assert!(fake.pump_until(Duration::from_secs(10), || live.state()
        == CaptureState::Stopped(StopReason::SourceGone)));
    drop(demand);
    drop(live);
    fake.wait_log("ext.session.destroy");
    println!("ext_capture_over_shm: ok");
}

fn hyperwm_export_over_shm(ctx: &Context, renderer: &Rc<RefCell<Renderer>>, fonts: &FontDb) {
    let fake = Fake::start(|display, world| {
        capture_globals(
            display,
            world,
            Globals {
                toplevel_export: true,
                ..Globals::default()
            },
        )
    });
    let (buffer, rgba) = known_pixels();
    fake.blob("pixels", buffer);
    let capture = Capture::new(&fake.conn, &fake.globals, renderer.clone(), ctx).expect("capture");
    assert_eq!(capture.backends().hyperwm_toplevel_export, 2);
    let live = capture
        .live(
            CaptureSource::HyperwmWindow(0x5612_3456_7890),
            LiveOptions::default(),
        )
        .expect("live capture");
    let texture = live.texture();
    let _demand = texture.demand();
    assert!(fake.pump_until(Duration::from_secs(10), || texture.frame().is_some()));
    assert_eq!(
        fake.wait_log("export.capture"),
        "export.capture 0x34567890 0"
    );
    assert_eq!(
        fake.wait_log("export.copy"),
        "export.copy 1",
        "ignore_damage"
    );
    let frame = texture.frame().expect("frame");
    assert_eq!(frame.size, (4, 2));
    assert_eq!(frame.transform, BufferTransform::Flipped180, "y_invert");
    assert_eq!(live.backend(), Some(CaptureBackend::HyperwmToplevelExport));
    assert_eq!(read_texture(renderer, fonts, frame.texture, 4, 2), rgba);
    drop(live);

    // Refused before the first frame.
    fake.config("export_fail", 1);
    let live = capture
        .live(CaptureSource::HyperwmWindow(7), LiveOptions::default())
        .expect("live capture");
    let _demand = live.texture().demand();
    assert!(fake.pump_until(Duration::from_secs(10), || live.state()
        == CaptureState::Stopped(StopReason::Refused)));
    // An output needs ext-image-copy-capture or wlr-screencopy.
    assert!(
        capture
            .live(
                CaptureSource::Output(bind_output(&fake).proxy().expect("output")),
                LiveOptions::default()
            )
            .is_err()
    );
    println!("hyperwm_export_over_shm: ok");
}

/// A capture of a window the compositor no longer has (it closed after the
/// client last heard of it): a compositor that makes no frame object (not
/// HyperWM, which answers `failed`; this guards the probe) must not get a
/// request on it from the client. The capture stops as `SourceGone`, and
/// dropping it leaves the connection without a protocol error.
fn hyperwm_export_of_a_gone_window(
    ctx: &Context,
    renderer: &Rc<RefCell<Renderer>>,
    fonts: &FontDb,
) {
    let fake = Fake::start(|display, world| {
        capture_globals(
            display,
            world,
            Globals {
                toplevel_export: true,
                ..Globals::default()
            },
        )
    });
    let (buffer, rgba) = known_pixels();
    fake.blob("pixels", buffer);
    let capture = Capture::new(&fake.conn, &fake.globals, renderer.clone(), ctx).expect("capture");

    // The window is gone before the first frame.
    fake.config("export_gone", 1);
    let live = capture
        .live(CaptureSource::HyperwmWindow(0x77), LiveOptions::default())
        .expect("live capture");
    let _demand = live.texture().demand();
    assert_eq!(fake.wait_log("export.capture"), "export.capture 0x77 0");
    assert!(
        fake.pump_until(Duration::from_secs(10), || live.state()
            == CaptureState::Stopped(StopReason::SourceGone)),
        "a frame the compositor never made stops the capture (state {:?})",
        live.state()
    );
    drop(live);
    fake.settle();
    assert!(
        fake.conn.protocol_error().is_none(),
        "no request on the missing frame: {:?}",
        fake.conn.protocol_error()
    );

    // The window closes after the first frame: the next frame object is one
    // the compositor never made; dropping the capture (the overview closes)
    // sends nothing on it.
    fake.config("export_gone", 0);
    let live = capture
        .live(
            CaptureSource::HyperwmWindow(0x78),
            LiveOptions {
                live: false,
                ..LiveOptions::default()
            },
        )
        .expect("capture");
    let texture = live.texture();
    let _demand = texture.demand();
    assert!(fake.pump_until(Duration::from_secs(10), || texture.frame().is_some()));
    let frame = texture.frame().expect("frame");
    assert_eq!(read_texture(renderer, fonts, frame.texture, 4, 2), rgba);
    fake.config("export_gone", 1);
    let before = fake.count_log("export.capture");
    live.capture_frame();
    assert!(
        fake.pump_until(Duration::from_secs(10), || fake.count_log("export.capture")
            > before)
    );
    fake.settle();
    assert_eq!(
        live.state(),
        CaptureState::Stopped(StopReason::SourceGone),
        "the window is gone"
    );
    assert!(texture.frame().is_some(), "the last frame stays");
    drop(live);
    fake.settle();
    assert!(
        fake.conn.protocol_error().is_none(),
        "no request on the missing frame: {:?}",
        fake.conn.protocol_error()
    );
    println!("hyperwm_export_of_a_gone_window: ok");
}

// ---------------------------------------------------------------------------
// Screenshots
// ---------------------------------------------------------------------------

/// The upright 4×2 test picture as RGBA8 (distinct pixels).
fn upright_picture() -> Vec<[u8; 4]> {
    (0..8u8)
        .map(|i| {
            [
                20 + i * 25,
                240 - i * 13,
                5 + (i % 4) * 60 + (i / 4) * 7,
                255,
            ]
        })
        .collect()
}

/// The buffer pixel of upright pixel `(x, y)` of a `w × h` picture
/// (wlroots 0.20.2 `wlr_box_transform` on a 1×1 box).
fn buffer_pixel(transform: u32, x: u32, y: u32, w: u32, h: u32) -> (u32, u32) {
    match transform {
        0 => (x, y),
        1 => (h - y - 1, x),
        2 => (w - x - 1, h - y - 1),
        3 => (y, w - x - 1),
        4 => (w - x - 1, y),
        5 => (y, x),
        6 => (x, h - y - 1),
        7 => (h - y - 1, w - x - 1),
        _ => unreachable!(),
    }
}

fn screenshots_turn_upright(ctx: &Context, renderer: &Rc<RefCell<Renderer>>) {
    let fake = Fake::start(|display, world| {
        capture_globals(
            display,
            world,
            Globals {
                ext: true,
                ..Globals::default()
            },
        )
    });
    let output = bind_output(&fake);
    let capture = Capture::new(&fake.conn, &fake.globals, renderer.clone(), ctx).expect("capture");
    let picture = upright_picture();
    let (w, h) = (4u32, 2u32);
    for transform in 0..8u32 {
        let (bw, bh) = if transform % 2 == 1 { (h, w) } else { (w, h) };
        let mut buffer = vec![0u8; (bw * bh * 4) as usize];
        for y in 0..h {
            for x in 0..w {
                let (bx, by) = buffer_pixel(transform, x, y, w, h);
                let [r, g, b, _] = picture[(y * w + x) as usize];
                let at = ((by * bw + bx) * 4) as usize;
                buffer[at..at + 4].copy_from_slice(&[b, g, r, 0]);
            }
        }
        fake.blob("pixels", buffer);
        fake.config("width", i64::from(bw));
        fake.config("height", i64::from(bh));
        fake.config("transform", i64::from(transform));
        let shot = fake
            .event_loop
            .block_on(capture.screenshot(
                CaptureSource::Output(output.proxy().expect("output")),
                None,
                ScreenshotOptions::default(),
            ))
            .expect("loop")
            .unwrap_or_else(|e| panic!("screenshot with transform {transform}: {e}"));
        assert_eq!(shot.buffer_size, (bw, bh));
        assert_eq!((shot.pixmap.width, shot.pixmap.height), (w, h));
        let expected: Vec<u8> = picture.iter().flatten().copied().collect();
        assert_eq!(shot.pixmap.data, expected, "transform {transform}");
    }

    // XRGB2101010 rounded to 8 bits: round(v · 255 / 1023) by hand.
    let words: [u32; 2] = [
        (1023 << 20) | (512 << 10) | 1,
        (100 << 20) | (300 << 10) | 700,
    ];
    fake.blob(
        "pixels",
        words.iter().flat_map(|w| w.to_le_bytes()).collect(),
    );
    fake.config("width", 2);
    fake.config("height", 1);
    fake.config("transform", 0);
    fake.config("shm_format", i64::from(XRGB2101010));
    let shot = fake
        .event_loop
        .block_on(capture.screenshot(
            CaptureSource::Output(output.proxy().expect("output")),
            None,
            ScreenshotOptions { paint_cursor: true },
        ))
        .expect("loop")
        .expect("10-bit screenshot");
    assert_eq!(shot.pixmap.data, [255, 128, 0, 255, 25, 75, 174, 255]);

    // The PNG decodes to the same pixels; saved atomically.
    let png = shot.encode_png().expect("png");
    let decoded = hypertk_image::decode(&png, None, 1).expect("decode");
    assert_eq!((decoded.width, decoded.height), (2, 1));
    assert_eq!(decoded.data, shot.pixmap.data);
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR")).join("svc-wayland-capture");
    std::fs::create_dir_all(&dir).expect("tmp dir");
    let path = dir.join("shot.png");
    shot.save_png(&path).expect("save");
    assert_eq!(std::fs::read(&path).expect("read"), png);
    assert!(
        std::fs::read_dir(&dir).expect("list").all(|e| !e
            .expect("entry")
            .file_name()
            .to_string_lossy()
            .ends_with(".tmp")),
        "no temporary file left"
    );

    // A region needs an output source.
    let error = fake
        .event_loop
        .block_on(capture.screenshot(
            CaptureSource::HyperwmWindow(1),
            Some(IRect::new(0, 0, 1, 1)),
            ScreenshotOptions::default(),
        ))
        .expect("loop");
    assert!(matches!(error, Err(hypertk_svc_wayland::Error::Invalid(_))));
    println!("screenshots_turn_upright: ok");
}

fn screenshot_regions(ctx: &Context, renderer: &Rc<RefCell<Renderer>>) {
    // With wlr-screencopy: the compositor crops (capture_output_region).
    {
        let fake = Fake::start(|display, world| {
            capture_globals(
                display,
                world,
                Globals {
                    ext: true,
                    wlr: true,
                    ..Globals::default()
                },
            )
        });
        let (buffer, rgba) = known_pixels();
        fake.blob("region_pixels", buffer);
        let output = bind_output(&fake);
        let capture =
            Capture::new(&fake.conn, &fake.globals, renderer.clone(), ctx).expect("capture");
        let shot = fake
            .event_loop
            .block_on(capture.screenshot(
                CaptureSource::Output(output.proxy().expect("output")),
                Some(IRect::new(1, 0, 2, 1)),
                ScreenshotOptions::default(),
            ))
            .expect("loop")
            .expect("region screenshot");
        assert_eq!(fake.wait_log("wlr.region"), "wlr.region 1 0 2 1 0");
        assert_eq!(fake.count_log("ext.session"), 0);
        assert_eq!((shot.pixmap.width, shot.pixmap.height), (4, 2));
        assert_eq!(shot.pixmap.data, rgba);
    }
    // Without it: the whole output, cropped with the logical size (2×1 for
    // a 4×2 buffer: scale 2).
    let fake = Fake::start(|display, world| {
        capture_globals(
            display,
            world,
            Globals {
                ext: true,
                xdg: true,
                ..Globals::default()
            },
        )
    });
    let (buffer, rgba) = known_pixels();
    fake.blob("pixels", buffer);
    let output = bind_output(&fake);
    let capture = Capture::new(&fake.conn, &fake.globals, renderer.clone(), ctx).expect("capture");
    let shot = fake
        .event_loop
        .block_on(capture.screenshot(
            CaptureSource::Output(output.proxy().expect("output")),
            Some(IRect::new(1, 0, 1, 1)),
            ScreenshotOptions::default(),
        ))
        .expect("loop")
        .expect("cropped screenshot");
    assert_eq!(shot.buffer_size, (4, 2));
    assert_eq!((shot.pixmap.width, shot.pixmap.height), (2, 2));
    let column = |x: usize, y: usize| rgba[(y * 4 + x) * 4..(y * 4 + x) * 4 + 4].to_vec();
    let expected: Vec<u8> = [column(2, 0), column(3, 0), column(2, 1), column(3, 1)].concat();
    assert_eq!(shot.pixmap.data, expected);
    // The colour picker: the top-left pixel of the scaled block.
    let color = fake
        .event_loop
        .block_on(capture.pick_color(&output.proxy().expect("output"), 1, 0))
        .expect("loop")
        .expect("pick");
    let p = column(2, 0);
    assert_eq!(color, Color::from_rgba8(p[0], p[1], p[2], 255));
    println!("screenshot_regions: ok");
}
