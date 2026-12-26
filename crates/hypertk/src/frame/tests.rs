// HyperTK, no upstream counterpart: tests of the frame pass's scene output
// (the node layout documented in `crate::item`) and of its damage.

use std::rc::Rc;
use std::time::Duration;

use hypertk_core::geom::{Color, Point, Transform};
use hypertk_scene::{Fill, NodeKind, OpacityNode, Region, TransformNode};

use super::*;
use crate::animation::Anim;
use crate::elements::Rectangle;
use crate::reactive::Prop;

struct Fixture {
    host: ItemTreeHost,
    scene: Scene,
    fonts: FontDb,
    time: Duration,
}

impl Fixture {
    fn new(root: &Item) -> Fixture {
        Fixture {
            host: ItemTreeHost::new(root.clone(), FrameClock::new_window(|| {})),
            scene: Scene::new(),
            fonts: FontDb::new(),
            time: Duration::from_secs(100),
        }
    }

    fn frame(&mut self) -> FrameOutput {
        self.time += Duration::from_millis(16);
        self.host.frame(FrameInput {
            scene: &mut self.scene,
            renderer: None,
            fonts: &self.fonts,
            images: None,
            scale: 1.0,
            time: self.time,
        })
    }
}

fn nodes(item: &Item) -> ItemNodes {
    item.core.nodes.get().expect("the item has nodes")
}

fn translate(scene: &Scene, id: NodeId) -> Transform {
    match scene.kind(id) {
        NodeKind::Transform(TransformNode { transform }) => *transform,
        other => panic!("not a transform node: {other:?}"),
    }
}

#[test]
fn a_small_tree_has_the_documented_layout() {
    let root = Item::new();
    let rect = Rectangle::new();
    rect.x.set(10.0);
    rect.y.set(20.0);
    rect.width.set(50.0);
    rect.height.set(30.0);
    rect.color.set(Color::from_rgba8(255, 0, 0, 255));
    rect.opacity.set(0.5);
    let clipper = Item::new();
    clipper.clip.set(true);
    clipper.width.set(40.0);
    clipper.height.set(40.0);
    let inner = Rectangle::new();
    inner.width.set(80.0);
    inner.height.set(10.0);
    root.add_child(&rect);
    root.add_child(&clipper);
    clipper.add_child(&inner);
    let mut f = Fixture::new(&root);
    let out = f.frame();
    assert_eq!(out.synced, 4);
    let scene = &f.scene;

    // The tree hangs under one group, the first child of the scene root.
    let top = scene.children(scene.root())[0];
    assert_eq!(*scene.kind(top), NodeKind::Group);
    let root_nodes = nodes(&root);
    assert_eq!(scene.children(top), &[root_nodes.transform]);
    assert_eq!(translate(scene, root_nodes.transform), Transform::IDENTITY);
    assert_eq!(
        *scene.kind(root_nodes.group),
        NodeKind::Opacity(OpacityNode { opacity: 1.0 })
    );
    let rect_nodes = nodes(&rect);
    let clip_nodes = nodes(&clipper);
    // Content group first, then the children in paint order.
    assert_eq!(
        scene.children(root_nodes.group),
        &[
            root_nodes.content,
            rect_nodes.transform,
            clip_nodes.transform
        ]
    );
    assert_eq!(
        translate(scene, rect_nodes.transform),
        Transform::translate(10.0, 20.0)
    );
    assert_eq!(
        *scene.kind(rect_nodes.group),
        NodeKind::Opacity(OpacityNode { opacity: 0.5 })
    );
    let rect_content = scene.children(rect_nodes.content);
    assert_eq!(rect_content.len(), 1);
    match scene.kind(rect_content[0]) {
        NodeKind::Rect(node) => {
            assert_eq!(node.rect, Rect::new(0.0, 0.0, 50.0, 30.0));
            assert_eq!(node.fill, Fill::Solid(Color::from_rgba8(255, 0, 0, 255)));
        }
        other => panic!("not a rect: {other:?}"),
    }
    // The clip holds the children, not the item's own content.
    let clip = clip_nodes.clip.expect("a clip node");
    assert_eq!(
        scene.children(clip_nodes.group),
        &[clip_nodes.content, clip]
    );
    match scene.kind(clip) {
        NodeKind::Clip(node) => assert_eq!(node.rect, Rect::new(0.0, 0.0, 40.0, 40.0)),
        other => panic!("not a clip: {other:?}"),
    }
    assert_eq!(scene.children(clip), &[nodes(&inner).transform]);
    // The clip bounds what the subtree covers.
    let world = scene.world_bounds(clip_nodes.transform);
    assert!(world.width <= 41.0, "{world:?}");
}

#[test]
fn unchanged_frames_sync_nothing_and_a_colour_change_damages_its_rect() {
    let root = Item::new();
    root.width.set(200.0);
    root.height.set(200.0);
    let rect = Rectangle::new();
    rect.x.set(10.0);
    rect.y.set(10.0);
    rect.width.set(20.0);
    rect.height.set(20.0);
    root.add_child(&rect);
    let other = Rectangle::new();
    other.x.set(100.0);
    other.width.set(50.0);
    other.height.set(50.0);
    root.add_child(&other);
    let mut f = Fixture::new(&root);
    f.frame();
    f.scene.take_damage();
    assert!(!f.host.needs_sync());

    let out = f.frame();
    assert_eq!(out.synced, 0);
    assert!(!f.scene.has_damage());

    rect.color.set(Color::BLACK);
    assert!(f.host.needs_sync());
    let out = f.frame();
    assert_eq!(out.synced, 1);
    let damage: Region = f.scene.take_damage();
    let rect_node = f.scene.children(nodes(&rect).content)[0];
    assert_eq!(damage.bounds(), f.scene.world_bounds(rect_node));
    // Only the rectangle's area (it is grown for antialiasing).
    assert!(damage.bounds().x >= 9.0 && damage.bounds().right() <= 31.0);
}

#[test]
fn removing_an_item_removes_its_nodes() {
    let root = Item::new();
    let rect = Rectangle::new();
    rect.width.set(10.0);
    rect.height.set(10.0);
    root.add_child(&rect);
    let mut f = Fixture::new(&root);
    f.frame();
    let removed = nodes(&rect).transform;
    assert!(f.scene.contains(removed));
    root.remove_child(&rect);
    assert!(f.host.needs_sync());
    f.frame();
    assert!(!f.scene.contains(removed));
    assert!(rect.core.nodes.get().is_none());
    // Shown again: built again.
    root.add_child(&rect);
    f.frame();
    assert!(f.scene.contains(nodes(&rect).transform));
    // Destroyed: removed.
    let again = nodes(&rect).transform;
    rect.destroy();
    f.frame();
    assert!(!f.scene.contains(again));
}

#[test]
fn z_changes_reorder_and_visibility_hides_the_subtree() {
    let root = Item::new();
    let a = Item::new();
    let b = Item::new();
    root.add_child(&a);
    root.add_child(&b);
    let mut f = Fixture::new(&root);
    f.frame();
    let group = nodes(&root).group;
    let (ta, tb) = (nodes(&a).transform, nodes(&b).transform);
    assert_eq!(&f.scene.children(group)[1..], &[ta, tb]);
    a.z.set(2.0);
    f.frame();
    assert_eq!(&f.scene.children(group)[1..], &[tb, ta]);
    b.visible.set(false);
    f.frame();
    assert!(!f.scene.is_visible(tb));
    b.visible.set(true);
    b.opacity.set(0.0);
    f.frame();
    assert!(
        !f.scene.is_visible(tb),
        "fully transparent items are not drawn"
    );
}

#[test]
fn moving_within_a_window_keeps_the_nodes() {
    let root = Item::new();
    let left = Item::new();
    let right = Item::new();
    let leaf = Rectangle::new();
    leaf.width.set(5.0);
    leaf.height.set(5.0);
    root.add_child(&left);
    root.add_child(&right);
    left.add_child(&leaf);
    let mut f = Fixture::new(&root);
    f.frame();
    let transform = nodes(&leaf).transform;
    right.add_child(&leaf);
    f.frame();
    assert_eq!(nodes(&leaf).transform, transform, "the same nodes");
    assert_eq!(f.scene.parent(transform), Some(nodes(&right).group));
}

#[test]
fn layer_enabled_and_detach() {
    let root = Item::new();
    let item = Item::new();
    root.add_child(&item);
    item.layer_enabled.set(true);
    let mut f = Fixture::new(&root);
    f.frame();
    assert!(matches!(
        f.scene.kind(nodes(&item).group),
        NodeKind::Layer(_)
    ));
    let mut scene = std::mem::take(&mut f.scene);
    f.host.detach(&mut scene);
    assert_eq!(scene.children(scene.root()).len(), 0);
    assert!(root.core.nodes.get().is_none());
    assert!(f.host.needs_sync());
}

#[test]
fn set_size_assigns_the_root_size() {
    let root = Item::new();
    let w = Prop::new(5.0f32);
    let w2 = w.clone();
    root.width.bind(move || w2.get());
    let f = Fixture::new(&root);
    f.host.set_size(hypertk_core::geom::Size::new(320.0, 240.0));
    assert_eq!((root.width.get(), root.height.get()), (320.0, 240.0));
    assert!(!root.width.is_bound(), "the size replaces a binding");
}

#[test]
fn headless_window_frames() {
    let window = crate::window::Window::new_headless(hypertk_core::geom::Size::new(100.0, 50.0));
    let rect = Rectangle::new();
    rect.width.set(10.0);
    rect.height.set(10.0);
    window.content_item().add_child(&rect);
    assert!(window.headless_frame_requested());
    let out = window.headless_frame(Duration::from_secs(1));
    assert!(out.synced >= 2);
    let out = window.headless_frame(Duration::from_secs(2));
    assert_eq!(out.synced, 0);
    rect.color.set(Color::BLACK);
    assert!(
        window.headless_frame_requested(),
        "tree_changed asks for a frame"
    );
    let out = window.headless_frame(Duration::from_secs(3));
    assert_eq!(out.synced, 1);
    // A Behavior on an item in a mapped window animates on its clock.
    let _behavior = rect.x.behavior(Anim::duration_ms(100));
    rect.x.set(50.0);
    assert_eq!(rect.x.get(), 0.0);
    let t0 = Duration::from_secs(4);
    let out = window.headless_frame(t0);
    assert!(out.animating);
    window.headless_frame(t0 + Duration::from_millis(50));
    assert_eq!(rect.x.get(), 25.0);
    window.headless_frame(t0 + Duration::from_millis(100));
    assert_eq!(rect.x.get(), 50.0);
    let p = rect.map_to_item(Point::ZERO, None);
    assert_eq!(p, Point::new(50.0, 0.0));
}

/// The pixel at (x, y) of a `width`-wide RGBA buffer.
fn pixel(pixels: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * width + x) * 4) as usize;
    [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
}

fn near(a: [u8; 4], b: [u8; 4]) -> bool {
    a.iter().zip(&b).all(|(x, y)| x.abs_diff(*y) <= 2)
}

/// Lavapipe runs in a child process: the Vulkan loader reads its
/// environment, which a multi-threaded test harness must not change, so the
/// child gets it from `Command::env` (and nothing else of ours).
#[test]
fn render_on_lavapipe() {
    let Some(icd) = hypertk_vk::testing::lavapipe_icd() else {
        println!("skipped: lavapipe (Mesa's software Vulkan) is not installed");
        return;
    };
    let exe = std::env::current_exe().expect("the test binary");
    let output = std::process::Command::new(exe)
        .args([
            "frame::tests::render_on_lavapipe_child",
            "--exact",
            "--ignored",
            "--nocapture",
            "--test-threads=1",
        ])
        .env_clear()
        .env("VK_DRIVER_FILES", &icd)
        .env("VK_LOADER_LAYERS_DISABLE", "~implicit~")
        .env("HYPERTK_TK_ITEMS_RENDER", "1")
        .output()
        .expect("run the child");
    let stdout = String::from_utf8_lossy(&output.stdout);
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        output.status.success(),
        "the render child failed:\n{stdout}\n{stderr}"
    );
    assert!(stdout.contains("1 passed"), "{stdout}");
    if stdout.contains("skipped") {
        println!("skipped: no lavapipe device");
    } else {
        assert!(stdout.contains("render on lavapipe: ok"), "{stdout}");
    }
}

#[test]
#[ignore = "run by render_on_lavapipe in a child process with lavapipe's environment"]
fn render_on_lavapipe_child() {
    if std::env::var_os("HYPERTK_TK_ITEMS_RENDER").is_none_or(|v| v != "1") {
        return;
    }
    let ctx = match hypertk_vk::Context::new(&hypertk_vk::ContextOptions {
        application_name: "hypertk tk-items tests".into(),
        allow_software: true,
        ..hypertk_vk::ContextOptions::default()
    }) {
        Ok(ctx) => ctx,
        Err(e) => {
            println!("skipped: no Vulkan device ({e})");
            return;
        }
    };
    let mut renderer =
        Renderer::new(&ctx, hypertk_render::RendererOptions::default()).expect("renderer");

    // 40 × 40: an opaque red square, a half-transparent blue one, and a
    // green child clipped by its 8 × 8 parent.
    let root = Item::new();
    root.width.set(40.0);
    root.height.set(40.0);
    let red = Rectangle::new();
    red.x.set(4.0);
    red.y.set(4.0);
    red.width.set(12.0);
    red.height.set(12.0);
    red.color.set(Color::from_rgba8(255, 0, 0, 255));
    let blue = Rectangle::new();
    blue.x.set(20.0);
    blue.y.set(4.0);
    blue.width.set(12.0);
    blue.height.set(12.0);
    blue.color.set(Color::from_rgba8(0, 0, 255, 255));
    blue.opacity.set(0.5);
    let clipper = Item::new();
    clipper.x.set(4.0);
    clipper.y.set(20.0);
    clipper.width.set(8.0);
    clipper.height.set(8.0);
    clipper.clip.set(true);
    let green = Rectangle::new();
    green.width.set(16.0);
    green.height.set(16.0);
    green.color.set(Color::from_rgba8(0, 255, 0, 255));
    root.add_child(&red);
    root.add_child(&blue);
    root.add_child(&clipper);
    clipper.add_child(&green);

    // The 2 × 3 fixture (red, green / blue, white at alpha 128 / black,
    // transparent) stretched to 4 × 6 without filtering: 2 × 2 pixels per
    // texel.
    let event_loop = hypertk_core::EventLoop::new().expect("event loop");
    let theme = hypertk_image::IconTheme::with_search_path(
        "hicolor",
        hypertk_image::IconSearchPath {
            base_dirs: Vec::new(),
            fallback_dirs: Vec::new(),
        },
    );
    let loader = Rc::new(hypertk_image::ImageLoader::new(&event_loop, theme).expect("loader"));
    crate::elements::set_image_loader(loader.clone());
    let png: &[u8] = include_bytes!("../../tests/fixtures/tk_items_2x3.png");
    let image = crate::elements::Image::with_source(hypertk_image::ImageSource::Bytes(png.into()));
    image.x.set(20.0);
    image.y.set(20.0);
    image.width.set(4.0);
    image.height.set(6.0);
    image.smooth.set(false);
    root.add_child(&image);
    {
        let quit = event_loop.clone();
        let _sub = image.status.on_change(move |_| quit.quit(0));
        let watchdog_loop = event_loop.clone();
        let watchdog =
            hypertk_core::Timer::new(&event_loop, move || watchdog_loop.quit(1)).unwrap();
        watchdog.start(Duration::from_secs(5));
        if image.status.get() == crate::elements::ImageStatus::Loading {
            event_loop.run().unwrap();
        }
    }
    assert_eq!(image.status.get(), crate::elements::ImageStatus::Ready);

    let fonts = FontDb::new();
    let mut scene = Scene::new();
    let mut host = ItemTreeHost::new(root.clone(), FrameClock::new_window(|| {}));
    host.frame(FrameInput {
        scene: &mut scene,
        renderer: Some(&mut renderer),
        fonts: &fonts,
        images: None,
        scale: 1.0,
        time: Duration::from_secs(1),
    });
    let pixels = renderer
        .render_to_pixels(&scene, 40, 40, 1.0, Color::TRANSPARENT, &fonts)
        .expect("render");
    let at = |x, y| pixel(&pixels, 40, x, y);
    // Premultiplied RGBA (the renderer's output).
    assert_eq!(at(10, 10), [255, 0, 0, 255], "inside the red square");
    assert_eq!(at(1, 1), [0, 0, 0, 0], "outside everything");
    assert!(near(at(26, 10), [0, 0, 128, 128]), "{:?}", at(26, 10));
    assert_eq!(at(6, 22), [0, 255, 0, 255], "the child inside the clip");
    assert_eq!(at(14, 22), [0, 0, 0, 0], "the child outside the clip");
    assert_eq!(at(20, 20), [255, 0, 0, 255], "texel (0, 0)");
    assert_eq!(at(22, 20), [0, 255, 0, 255], "texel (1, 0)");
    assert_eq!(at(20, 22), [0, 0, 255, 255], "texel (0, 1)");
    assert!(
        near(at(23, 23), [128, 128, 128, 128]),
        "texel (1, 1): {:?}",
        at(23, 23)
    );
    assert_eq!(at(20, 24), [0, 0, 0, 255], "texel (0, 2)");
    assert_eq!(at(22, 25), [0, 0, 0, 0], "texel (1, 2) is transparent");

    // A colour change redraws only that square.
    red.color.set(Color::from_rgba8(0, 0, 0, 255));
    scene.take_damage();
    host.frame(FrameInput {
        scene: &mut scene,
        renderer: Some(&mut renderer),
        fonts: &fonts,
        images: None,
        scale: 1.0,
        time: Duration::from_secs(2),
    });
    let damage = scene.take_damage().bounds();
    assert!(damage.x >= 3.0 && damage.right() <= 17.0, "{damage:?}");
    let pixels = renderer
        .render_to_pixels(&scene, 40, 40, 1.0, Color::TRANSPARENT, &fonts)
        .expect("render");
    assert_eq!(pixel(&pixels, 40, 10, 10), [0, 0, 0, 255]);
    println!("render on lavapipe: ok");
}
