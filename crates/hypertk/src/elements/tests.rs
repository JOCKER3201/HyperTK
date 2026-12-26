// HyperTK, no upstream counterpart: tests of the visual elements. Expected
// values come from QML's documented rules (radius clamping, Text's sizes,
// MultiEffect's prop meanings as the module documentation maps them) and
// hyper-shell's `Widgets/Icon.qml` (`opsz` = clamp(size, 20, 48)).

use std::path::Path;
use std::rc::Rc;
use std::time::Duration;

use hypertk_core::geom::{Color, CornerRadii, Point, Rect, Size};
use hypertk_scene::{Effect, NodeKind, Scene};
use hypertk_shaders::{ShaderModule, Stage, UniformBlock, UniformMember, UniformType};
use hypertk_text::{Elide, FontDb, Tag, Wrap};

use super::*;
use crate::animation::FrameClock;
use crate::frame::{FrameInput, ItemTreeHost};
use crate::item::Item;

/// The system's fonts (only system directories: tests never read the home
/// directory); `None` (after printing "skipped") without any.
fn system_fonts() -> Option<Rc<RefCell<FontDb>>> {
    let mut db = FontDb::new();
    for dir in ["/usr/share/fonts", "/usr/local/share/fonts"] {
        if Path::new(dir).is_dir() {
            let _ = db.add_dir(Path::new(dir));
        }
    }
    if db.faces().is_empty() {
        eprintln!("skipped: no system fonts");
        return None;
    }
    let db = Rc::new(RefCell::new(db));
    set_font_db(db.clone());
    Some(db)
}

/// Runs one frame of `root` into `scene`.
fn frame(host: &mut ItemTreeHost, scene: &mut Scene, time: u64) {
    let fonts = FontDb::new();
    host.frame(FrameInput {
        scene,
        renderer: None,
        fonts: &fonts,
        images: None,
        scale: 1.0,
        time: Duration::from_millis(time),
    });
}

fn content_nodes(scene: &Scene, item: &Item) -> Vec<NodeKind> {
    let nodes = item.core.nodes.get().expect("synced");
    scene
        .children(nodes.content)
        .iter()
        .map(|id| scene.kind(*id).clone())
        .collect()
}

#[test]
fn rectangle_radius_clamping_and_corner_bindings() {
    let rect = Rectangle::new();
    rect.width.set(40.0);
    rect.height.set(20.0);
    rect.radius.set(100.0);
    // Qt Quick: at most half the smaller side.
    assert_eq!(rect.effective_radii(), CornerRadii::uniform(10.0));
    rect.top_left_radius.set(4.0);
    rect.radius.set(6.0);
    assert_eq!(
        rect.effective_radii(),
        CornerRadii {
            top_left: 4.0,
            top_right: 6.0,
            bottom_right: 6.0,
            bottom_left: 6.0,
        }
    );
    assert_eq!(rect.color.get(), Color::WHITE, "QML's default colour");

    let root = Item::new();
    root.add_child(&rect);
    let mut host = ItemTreeHost::new(root.clone(), FrameClock::new_window(|| {}));
    let mut scene = Scene::new();
    frame(&mut host, &mut scene, 1);
    match &content_nodes(&scene, &rect)[..] {
        [NodeKind::Rect(node)] => {
            assert_eq!(node.radii.top_left, 4.0);
            assert_eq!(node.radii.bottom_right, 6.0);
            assert!(node.border.is_none());
        }
        other => panic!("{other:?}"),
    }
    // Transparent without border: no node.
    rect.color.set(Color::TRANSPARENT);
    frame(&mut host, &mut scene, 2);
    assert!(content_nodes(&scene, &rect).is_empty());
    rect.border_width.set(2.0);
    frame(&mut host, &mut scene, 3);
    match &content_nodes(&scene, &rect)[..] {
        [NodeKind::Rect(node)] => assert_eq!(node.border.unwrap().width, 2.0),
        other => panic!("{other:?}"),
    }
}

#[test]
fn gradients_fill_the_item() {
    let stops = vec![
        hypertk_scene::GradientStop {
            offset: 0.0,
            color: Color::BLACK,
        },
        hypertk_scene::GradientStop {
            offset: 1.0,
            color: Color::WHITE,
        },
    ];
    match Gradient::Vertical(stops.clone()).fill(Size::new(10.0, 30.0)) {
        hypertk_scene::Fill::Linear(linear) => {
            assert_eq!(linear.start, Point::new(0.0, 0.0));
            assert_eq!(linear.end, Point::new(0.0, 30.0));
        }
        other => panic!("{other:?}"),
    }
    match Gradient::Horizontal(stops).fill(Size::new(10.0, 30.0)) {
        hypertk_scene::Fill::Linear(linear) => assert_eq!(linear.end, Point::new(10.0, 0.0)),
        other => panic!("{other:?}"),
    }
}

#[test]
fn auto_text_detection() {
    assert!(text::looks_like_markup("a <b>bold</b> word"));
    assert!(text::looks_like_markup("</i>"));
    assert!(text::looks_like_markup("<!-- x -->"));
    assert!(!text::looks_like_markup("1 < 2"));
    assert!(!text::looks_like_markup("a<3"));
    assert!(!text::looks_like_markup("plain"));
}

#[test]
fn text_implicit_size_and_wrapping_without_a_loop() {
    let Some(_fonts) = system_fonts() else {
        return;
    };
    let text = Text::with_text("hello world hello world hello world");
    let natural_width = text.implicit_width.get();
    let one_line = text.implicit_height.get();
    assert!(natural_width > 0.0 && one_line > 0.0);
    assert_eq!(
        text.width.get(),
        natural_width,
        "width follows the implicit width"
    );
    assert_eq!(text.line_count.get(), 1);
    text.wrap_mode.set(Wrap::Word);
    text.width.set((natural_width / 2.0).ceil());
    assert!(text.line_count.get() >= 2, "{}", text.line_count.get());
    assert!(text.implicit_height.get() >= 2.0 * one_line - 1.0);
    assert_eq!(
        text.implicit_width.get(),
        natural_width,
        "the implicit width stays the one-line width"
    );
    assert!(text.content_width.get() <= text.width.get() + 0.5);
    // Padding adds to the implicit size.
    text.padding.set(hypertk_core::geom::Insets::uniform(3.0));
    assert_eq!(text.implicit_width.get(), natural_width + 6.0);
}

#[test]
fn eliding_sets_truncated() {
    let Some(_fonts) = system_fonts() else {
        return;
    };
    let text = Text::with_text("a rather long line of text to elide");
    let natural_width = text.implicit_width.get();
    assert!(!text.truncated.get());
    text.elide.set(Elide::End);
    assert!(!text.truncated.get(), "the default width shows everything");
    text.width.set((natural_width / 3.0).floor());
    assert!(text.truncated.get());
    assert!(text.content_width.get() <= text.width.get() + 0.5);
}

#[test]
fn styled_text_links() {
    let Some(_fonts) = system_fonts() else {
        return;
    };
    let text = Text::with_text("see <a href=\"https://example.org\">this</a> page");
    text.text_format.set(TextFormat::AutoText);
    let layout = text.layout();
    let (area, _) = *layout.links.first().expect("a link area");
    let inside = Point::new(area.x + area.width / 2.0, area.y + area.height / 2.0);
    assert_eq!(text.link_at(inside).as_deref(), Some("https://example.org"));
    assert_eq!(text.link_at(Point::new(0.5, inside.y)), None);
    // While it has links, the text contains only the links' points.
    assert!(text.contains(inside));
    assert!(!text.contains(Point::new(0.5, inside.y)));
    text.text_format.set(TextFormat::PlainText);
    assert!(text.layout().links.is_empty());
    assert!(text.contains(Point::new(0.5, inside.y)));
}

#[test]
fn icon_symbol_axes() {
    assert_eq!(image::optical_size(10.0, None), 20.0);
    assert_eq!(image::optical_size(24.0, None), 24.0);
    assert_eq!(image::optical_size(60.0, None), 48.0);
    assert_eq!(image::optical_size(60.0, Some(30.0)), 30.0);
    let axes = image::symbol_variations(true, 500.0, -25.0, 40.0);
    let get = |tag: &[u8; 4]| {
        axes.iter()
            .find(|v| v.tag == Tag::new(tag))
            .map(|v| v.value)
    };
    assert_eq!(get(b"FILL"), Some(1.0));
    assert_eq!(get(b"wght"), Some(500.0));
    assert_eq!(get(b"GRAD"), Some(-25.0));
    assert_eq!(get(b"opsz"), Some(40.0));
    let icon = Icon::symbol("battery_full");
    assert_eq!(icon.implicit_width.get(), 24.0);
    icon.size.set(32.0);
    assert_eq!((icon.width.get(), icon.height.get()), (32.0, 32.0));
    let empty = Icon::new();
    assert_eq!(empty.status.get(), ImageStatus::Null);
}

#[test]
fn multi_effect_maps_its_props_to_layer_effects() {
    let effect = MultiEffect::new();
    let content = effect.content().unwrap();
    let (effects, bounds) = content.group_effects(&effect).unwrap();
    assert!(effects.is_empty());
    assert_eq!(bounds, None, "auto padding: the layer grows by the reach");
    effect.blur_enabled.set(true);
    effect.blur.set(0.5);
    effect.colorization.set(0.5);
    effect.shadow_enabled.set(true);
    effect.shadow_vertical_offset.set(4.0);
    effect.shadow_opacity.set(0.25);
    effect.auto_padding_enabled.set(false);
    effect.width.set(10.0);
    effect.height.set(20.0);
    let (effects, bounds) = content.group_effects(&effect).unwrap();
    assert_eq!(
        effects,
        vec![
            Effect::Blur { radius: 16.0 },
            Effect::Colorize {
                color: Color::from_rgba8(255, 0, 0, 255).with_alpha(0.5)
            },
            Effect::DropShadow {
                offset: Point::new(0.0, 4.0),
                blur: 32.0,
                spread: 0.0,
                color: Color::BLACK.with_alpha(0.25),
            },
        ]
    );
    assert_eq!(bounds, Some(Rect::new(0.0, 0.0, 10.0, 20.0)));
    let blur = Blur::new();
    assert_eq!(
        blur.content().unwrap().group_effects(&blur).unwrap().0,
        vec![Effect::Blur { radius: 16.0 }]
    );
}

#[test]
fn clipping_rectangle_clips_children_to_its_shape() {
    let clipping = ClippingRectangle::new();
    clipping.width.set(40.0);
    clipping.height.set(30.0);
    clipping.radius.set(8.0);
    clipping.border_width.set(2.0);
    let child = Rectangle::new();
    clipping.add_child(&child);
    let content = clipping.content().unwrap();
    let clip = content.children_clip(&clipping).unwrap();
    assert_eq!(clip.rect, Rect::new(0.0, 0.0, 40.0, 30.0));
    assert_eq!(clip.radii, CornerRadii::uniform(8.0));
    clipping.content_inside_border.set(true);
    let clip = content.children_clip(&clipping).unwrap();
    assert_eq!(clip.rect, Rect::new(2.0, 2.0, 36.0, 26.0));
    assert_eq!(clip.radii, CornerRadii::uniform(6.0));

    let root = Item::new();
    root.add_child(&clipping);
    let mut host = ItemTreeHost::new(root.clone(), FrameClock::new_window(|| {}));
    let mut scene = Scene::new();
    frame(&mut host, &mut scene, 1);
    let nodes = clipping.core.nodes.get().unwrap();
    let clip = nodes.clip.expect("always clips");
    let overlay = nodes
        .overlay
        .expect("the border is drawn over the children");
    assert_eq!(
        scene.children(nodes.group),
        &[nodes.content, clip, overlay],
        "fill, clipped children, border"
    );
    assert_eq!(
        scene.children(clip),
        &[child.core.nodes.get().unwrap().transform]
    );
    match scene.kind(scene.children(overlay)[0]) {
        NodeKind::Rect(border) => {
            assert_eq!(border.border.unwrap().width, 2.0);
            assert_eq!(border.fill, hypertk_scene::Fill::Solid(Color::TRANSPARENT));
        }
        other => panic!("{other:?}"),
    }
}

#[test]
fn shadow_is_an_analytic_layer() {
    let shadow = Shadow::new();
    shadow.width.set(20.0);
    shadow.height.set(10.0);
    shadow.radius.set(4.0);
    shadow.offset.set(Point::new(0.0, 2.0));
    let root = Item::new();
    root.add_child(&shadow);
    let mut host = ItemTreeHost::new(root.clone(), FrameClock::new_window(|| {}));
    let mut scene = Scene::new();
    frame(&mut host, &mut scene, 1);
    match &content_nodes(&scene, &shadow)[..] {
        [NodeKind::Layer(layer)] => match &layer.effects[..] {
            [
                Effect::RectangularShadow {
                    rect,
                    radii,
                    offset,
                    blur,
                    ..
                },
            ] => {
                assert_eq!(*rect, Rect::new(0.0, 0.0, 20.0, 10.0));
                assert_eq!(*radii, CornerRadii::uniform(4.0));
                assert_eq!(*offset, Point::new(0.0, 2.0));
                assert_eq!(*blur, 10.0, "RectangularShadow's default blur");
            }
            other => panic!("{other:?}"),
        },
        other => panic!("{other:?}"),
    }
}

static MEMBERS: [UniformMember; 3] = [
    UniformMember {
        name: "qt_Matrix",
        offset: 0,
        size: 64,
        ty: UniformType::Mat4,
        array_len: 0,
        array_stride: 0,
    },
    UniformMember {
        name: "progress",
        offset: 64,
        size: 4,
        ty: UniformType::Float,
        array_len: 0,
        array_stride: 0,
    },
    UniformMember {
        name: "tint",
        offset: 80,
        size: 16,
        ty: UniformType::Vec4,
        array_len: 0,
        array_stride: 0,
    },
];

static BLOCKS: [UniformBlock; 1] = [UniformBlock {
    name: "buf",
    set: 0,
    binding: 0,
    size: 96,
    members: &MEMBERS,
}];

static MODULE: ShaderModule = ShaderModule {
    name: "test.frag",
    stage: Stage::Fragment,
    entry_point: "main",
    spirv: &[],
    uniform_blocks: &BLOCKS,
    textures: &[],
};

#[test]
fn shader_effect_writes_uniforms_by_name() {
    let effect = ShaderEffect::with_shader(&MODULE);
    effect.width.set(8.0);
    effect.height.set(4.0);
    let progress = crate::reactive::Prop::new(0.25f32);
    {
        let progress = progress.clone();
        effect.bind_uniform("progress", move || UniformValue::Float(progress.get()));
    }
    effect.set_uniform("tint", UniformValue::Color(Color::new(1.0, 0.5, 0.0, 0.5)));
    effect.set_uniform("missing", UniformValue::Float(1.0));
    let root = Item::new();
    root.add_child(&effect);
    let mut host = ItemTreeHost::new(root.clone(), FrameClock::new_window(|| {}));
    let mut scene = Scene::new();
    frame(&mut host, &mut scene, 1);
    let read = |scene: &Scene| match &content_nodes(scene, &effect)[..] {
        [NodeKind::Shader(node)] => {
            assert_eq!(node.rect, Rect::new(0.0, 0.0, 8.0, 4.0));
            assert_eq!(node.uniforms.len(), 96);
            let f = |offset: usize| {
                f32::from_ne_bytes(node.uniforms[offset..offset + 4].try_into().unwrap())
            };
            (f(64), [f(80), f(84), f(88), f(92)])
        }
        other => panic!("{other:?}"),
    };
    // Colours are written straight (not premultiplied).
    assert_eq!(read(&scene), (0.25, [1.0, 0.5, 0.0, 0.5]));
    progress.set(0.75);
    frame(&mut host, &mut scene, 2);
    assert_eq!(read(&scene).0, 0.75, "a bound uniform follows its binding");
}
