// HyperTK, no upstream counterpart: tests of the scene tree, bounds, damage
// and walk. Expected values are worked out by hand from the rules in
// docs/API.md, section 6.

use std::f32::consts::FRAC_PI_2;
use std::rc::Rc;

use hypertk_scene::Rect;
use hypertk_scene::{
    ClipNode, Color, CornerRadii, Effect, Fill, FillMode, ImageNode, LayerNode, NodeId, NodeKind,
    OpacityNode, Point, RectNode, Scene, ShaderNode, TextNode, TextureId, Transform, TransformNode,
    Visitor, WalkControl, WalkState,
};
use hypertk_shaders::{ShaderModule, Stage};
use hypertk_text::{Direction, FaceId, Font, FontMetrics, GlyphRun, RunStyle};

fn r(x: f32, y: f32, w: f32, h: f32) -> Rect {
    Rect::new(x, y, w, h)
}

/// A hard-edged rectangle (no antialiasing growth), so bounds are exact.
fn rect(x: f32, y: f32, w: f32, h: f32) -> NodeKind {
    NodeKind::Rect(RectNode {
        rect: r(x, y, w, h),
        fill: Fill::Solid(Color::WHITE),
        radii: CornerRadii::ZERO,
        border: None,
        antialiasing: false,
    })
}

fn translate(x: f32, y: f32) -> NodeKind {
    NodeKind::Transform(TransformNode {
        transform: Transform::translate(x, y),
    })
}

fn clip(x: f32, y: f32, w: f32, h: f32) -> NodeKind {
    NodeKind::Clip(ClipNode {
        rect: r(x, y, w, h),
        radii: CornerRadii::ZERO,
    })
}

fn layer(effects: Vec<Effect>, bounds: Option<Rect>) -> NodeKind {
    NodeKind::Layer(LayerNode {
        opacity: 1.0,
        effects,
        bounds,
    })
}

fn opacity(o: f32) -> NodeKind {
    NodeKind::Opacity(OpacityNode { opacity: o })
}

fn damage(scene: &mut Scene) -> Vec<Rect> {
    scene.take_damage().rects().to_vec()
}

fn assert_rect_eq(actual: Rect, expected: Rect) {
    let close = |a: f32, b: f32| (a - b).abs() < 1e-4;
    assert!(
        close(actual.x, expected.x)
            && close(actual.y, expected.y)
            && close(actual.width, expected.width)
            && close(actual.height, expected.height),
        "{actual:?} != {expected:?}"
    );
}

// ---------------------------------------------------------------------------
// Tree structure

#[test]
fn new_scene_has_an_empty_root_group() {
    let mut scene = Scene::new();
    let root = scene.root();
    assert_eq!(scene.kind(root), &NodeKind::Group);
    assert_eq!(scene.parent(root), None);
    assert!(scene.children(root).is_empty());
    assert_eq!(scene.len(), 1);
    assert!(!scene.is_empty());
    assert!(!scene.has_damage());
    assert!(scene.take_damage().is_empty());
    assert!(Scene::default().contains(Scene::default().root()));
}

#[test]
fn insertion_order_and_reparenting() {
    let mut scene = Scene::new();
    let root = scene.root();
    let a = scene.append(root, NodeKind::Group);
    let b = scene.append(root, NodeKind::Group);
    let c = scene.append(root, NodeKind::Group);
    assert_eq!(scene.children(root), &[a, b, c]);
    let d = scene.insert_before(b, NodeKind::Group);
    assert_eq!(scene.children(root), &[a, d, b, c]);
    assert_eq!(scene.parent(d), Some(root));

    // Into another parent, last and then before a sibling.
    scene.reparent(c, a, None);
    assert_eq!(scene.children(root), &[a, d, b]);
    assert_eq!(scene.children(a), &[c]);
    assert_eq!(scene.parent(c), Some(a));
    scene.reparent(b, a, Some(c));
    assert_eq!(scene.children(a), &[b, c]);
    // Within the same parent: to the front.
    scene.reparent(c, a, Some(b));
    assert_eq!(scene.children(a), &[c, b]);
    // Before itself: nothing changes.
    scene.reparent(c, a, Some(c));
    assert_eq!(scene.children(a), &[c, b]);
    assert_eq!(scene.len(), 5);
}

#[test]
#[should_panic(expected = "own ancestor")]
fn reparent_into_own_subtree_panics() {
    let mut scene = Scene::new();
    let a = scene.append(scene.root(), NodeKind::Group);
    let b = scene.append(a, NodeKind::Group);
    scene.reparent(a, b, None);
}

#[test]
#[should_panic(expected = "own ancestor")]
fn reparent_under_itself_panics() {
    let mut scene = Scene::new();
    let a = scene.append(scene.root(), NodeKind::Group);
    scene.reparent(a, a, None);
}

#[test]
fn removal_frees_the_subtree_and_ids_go_stale() {
    let mut scene = Scene::new();
    let root = scene.root();
    let a = scene.append(root, NodeKind::Group);
    let b = scene.append(a, NodeKind::Group);
    let c = scene.append(b, NodeKind::Group);
    let keep = scene.append(root, NodeKind::Group);
    assert_eq!(scene.len(), 5);
    scene.remove(a);
    assert_eq!(scene.len(), 2);
    for id in [a, b, c] {
        assert!(!scene.contains(id));
    }
    assert_eq!(scene.children(root), &[keep]);
    // Slots are reused, but the old ids stay stale.
    let n1 = scene.append(root, NodeKind::Group);
    let n2 = scene.append(root, NodeKind::Group);
    let n3 = scene.append(root, NodeKind::Group);
    for old in [a, b, c] {
        assert!(!scene.contains(old));
        assert!(![n1, n2, n3].contains(&old));
    }
    // Removing a stale id does nothing.
    scene.remove(a);
    assert_eq!(scene.len(), 5);
}

#[test]
fn removing_the_root_clears_it() {
    let mut scene = Scene::new();
    let root = scene.root();
    let a = scene.append(root, rect(0.0, 0.0, 10.0, 10.0));
    let b = scene.append(a, rect(20.0, 0.0, 10.0, 10.0));
    scene.take_damage();
    scene.remove(root);
    assert!(scene.contains(root));
    assert!(!scene.contains(a) && !scene.contains(b));
    assert!(scene.children(root).is_empty());
    assert_eq!(scene.len(), 1);
    assert_eq!(damage(&mut scene), vec![r(0.0, 0.0, 30.0, 10.0)]);
    assert_eq!(scene.local_bounds(root), Rect::ZERO);
}

#[test]
#[should_panic(expected = "stale")]
fn kind_of_a_stale_id_panics() {
    let mut scene = Scene::new();
    let a = scene.append(scene.root(), NodeKind::Group);
    scene.remove(a);
    let _ = scene.kind(a);
}

#[test]
#[should_panic(expected = "stale")]
fn append_to_a_stale_parent_panics() {
    let mut scene = Scene::new();
    let a = scene.append(scene.root(), NodeKind::Group);
    scene.remove(a);
    scene.append(a, NodeKind::Group);
}

#[test]
fn ids_of_another_scene_are_not_contained() {
    let mut one = Scene::new();
    let two = Scene::new();
    let a = one.append(one.root(), NodeKind::Group);
    assert!(!two.contains(a));
}

#[test]
fn set_kind_update_and_visibility() {
    let mut scene = Scene::new();
    let a = scene.append(scene.root(), NodeKind::Group);
    let child = scene.append(a, NodeKind::Group);
    scene.set_kind(a, opacity(0.5));
    assert_eq!(scene.kind(a), &opacity(0.5));
    assert_eq!(scene.children(a), &[child]);
    scene.update(a, |k| {
        if let NodeKind::Opacity(o) = k {
            o.opacity = 0.25;
        }
    });
    assert_eq!(scene.kind(a), &opacity(0.25));
    assert!(scene.is_visible(child));
    scene.set_visible(a, false);
    assert!(!scene.is_visible(a));
    // Only the node itself: the child keeps its flag.
    assert!(scene.is_visible(child));
}

// ---------------------------------------------------------------------------
// Bounds

static SHADER: ShaderModule = ShaderModule {
    name: "test.frag",
    stage: Stage::Fragment,
    entry_point: "main",
    spirv: &[],
    uniform_blocks: &[],
    textures: &[],
};

fn glyph_run(x: f32, baseline: f32, advance: f32, ascent: f32, descent: f32) -> GlyphRun {
    GlyphRun {
        font: Font {
            face: FaceId(0),
            size: 16.0,
            variations: Vec::new(),
            features: Vec::new(),
        },
        glyphs: Vec::new(),
        origin: Point::new(x, baseline),
        advance,
        metrics: FontMetrics {
            ascent,
            descent,
            ..FontMetrics::default()
        },
        text_range: 0..0,
        direction: Direction::Ltr,
        style: RunStyle::default(),
    }
}

#[test]
fn leaf_bounds() {
    let mut scene = Scene::new();
    let root = scene.root();

    let hard = scene.append(root, rect(1.0, 2.0, 3.0, 4.0));
    assert_eq!(scene.local_bounds(hard), r(1.0, 2.0, 3.0, 4.0));

    let aa = scene.append(
        root,
        NodeKind::Rect(RectNode {
            rect: r(10.0, 10.0, 20.0, 10.0),
            fill: Fill::Solid(Color::BLACK),
            radii: CornerRadii::uniform(4.0),
            border: None,
            antialiasing: true,
        }),
    );
    assert_eq!(scene.local_bounds(aa), r(9.5, 9.5, 21.0, 11.0));

    // An empty rectangle covers nothing, antialiased or not.
    let empty = scene.append(
        root,
        NodeKind::Rect(RectNode {
            rect: r(5.0, 5.0, 0.0, 10.0),
            fill: Fill::Solid(Color::BLACK),
            radii: CornerRadii::ZERO,
            border: None,
            antialiasing: true,
        }),
    );
    assert!(scene.local_bounds(empty).is_empty());

    let image = scene.append(
        root,
        NodeKind::Image(ImageNode {
            rect: r(0.0, 50.0, 64.0, 32.0),
            texture: TextureId(7),
            texture_size: (128, 64),
            source_rect: None,
            fill_mode: FillMode::PreserveAspectCrop,
            smooth: true,
            mipmap: false,
            tint: Color::WHITE,
        }),
    );
    assert_eq!(scene.local_bounds(image), r(0.0, 50.0, 64.0, 32.0));

    let shader = scene.append(
        root,
        NodeKind::Shader(ShaderNode {
            rect: r(-5.0, -5.0, 10.0, 10.0),
            shader: &SHADER,
            uniforms: Vec::new(),
            textures: Vec::new(),
            blending: true,
        }),
    );
    assert_eq!(scene.local_bounds(shader), r(-5.0, -5.0, 10.0, 10.0));

    // Two runs on two lines: run 1 at baseline 12 (ascent 10, descent 3),
    // 40 wide from x 2; run 2 at baseline 30, 25 wide from x 0. Origin
    // (100, 200). A decoration below run 2 reaches y 34.
    let text = scene.append(
        root,
        NodeKind::Text(TextNode {
            origin: Point::new(100.0, 200.0),
            runs: Rc::from(vec![
                glyph_run(2.0, 12.0, 40.0, 10.0, 3.0),
                glyph_run(0.0, 30.0, 25.0, 10.0, 3.0),
            ]),
            color: Color::BLACK,
            decorations: vec![r(0.0, 32.0, 25.0, 2.0)],
        }),
    );
    // x: 100..142, y: 200 + 2 = 202 .. 200 + 34 = 234.
    assert_eq!(scene.local_bounds(text), r(100.0, 202.0, 42.0, 32.0));

    // Containers without children cover nothing.
    let group = scene.append(root, NodeKind::Group);
    assert!(scene.local_bounds(group).is_empty());
}

#[test]
fn container_bounds_union_their_visible_children() {
    let mut scene = Scene::new();
    let root = scene.root();
    let group = scene.append(root, NodeKind::Group);
    let a = scene.append(group, rect(0.0, 0.0, 10.0, 10.0));
    scene.append(group, rect(20.0, 5.0, 10.0, 10.0));
    assert_eq!(scene.local_bounds(group), r(0.0, 0.0, 30.0, 15.0));
    assert_eq!(scene.local_bounds(root), r(0.0, 0.0, 30.0, 15.0));
    // Hidden children do not count; the cache follows changes.
    scene.set_visible(a, false);
    assert_eq!(scene.local_bounds(group), r(20.0, 5.0, 10.0, 10.0));
    assert_eq!(scene.local_bounds(root), r(20.0, 5.0, 10.0, 10.0));
    // The node's own visibility does not change its own bounds.
    scene.set_visible(group, false);
    assert_eq!(scene.local_bounds(group), r(20.0, 5.0, 10.0, 10.0));
    assert!(scene.local_bounds(root).is_empty());
    // A leaf with children covers both.
    let leaf = scene.append(root, rect(0.0, 0.0, 5.0, 5.0));
    scene.append(leaf, rect(10.0, 10.0, 5.0, 5.0));
    assert_eq!(scene.local_bounds(leaf), r(0.0, 0.0, 15.0, 15.0));
}

#[test]
fn bounds_under_transforms() {
    let mut scene = Scene::new();
    let root = scene.root();
    let t1 = scene.append(root, translate(100.0, 50.0));
    let t2 = scene.append(
        t1,
        NodeKind::Transform(TransformNode {
            transform: Transform::scale(2.0, 3.0),
        }),
    );
    let leaf = scene.append(t2, rect(1.0, 1.0, 10.0, 10.0));
    // The leaf in its parent's coordinates.
    assert_eq!(scene.local_bounds(leaf), r(1.0, 1.0, 10.0, 10.0));
    // The scale maps the child: (2, 3, 20, 30); the translation then.
    assert_eq!(scene.local_bounds(t2), r(2.0, 3.0, 20.0, 30.0));
    assert_eq!(scene.local_bounds(t1), r(102.0, 53.0, 20.0, 30.0));
    assert_eq!(scene.world_bounds(leaf), r(102.0, 53.0, 20.0, 30.0));
    // A transform node's own transform applies to its children only.
    assert_eq!(scene.world_transform(t1), Transform::IDENTITY);
    assert_eq!(scene.world_transform(t2), Transform::translate(100.0, 50.0));
    let leaf_transform = scene.world_transform(leaf);
    assert_eq!(
        leaf_transform.map_point(Point::new(1.0, 1.0)),
        Point::new(102.0, 53.0)
    );

    // A quarter turn clockwise (y down): (x, y) -> (-y, x).
    let rot = scene.append(
        root,
        NodeKind::Transform(TransformNode {
            transform: Transform::rotate(FRAC_PI_2),
        }),
    );
    let turned = scene.append(rot, rect(0.0, 0.0, 20.0, 10.0));
    assert_rect_eq(scene.world_bounds(turned), r(-10.0, 0.0, 10.0, 20.0));
    // 45°: the bounding box of the turned square.
    scene.set_kind(
        rot,
        NodeKind::Transform(TransformNode {
            transform: Transform::rotate(FRAC_PI_2 / 2.0),
        }),
    );
    let half = 10.0 * std::f32::consts::SQRT_2 / 2.0;
    scene.set_kind(turned, rect(-5.0, -5.0, 10.0, 10.0));
    assert_rect_eq(
        scene.world_bounds(turned),
        r(-half, -half, 2.0 * half, 2.0 * half),
    );
}

#[test]
fn bounds_under_clips() {
    let mut scene = Scene::new();
    let root = scene.root();
    let c = scene.append(root, clip(0.0, 0.0, 50.0, 50.0));
    let t = scene.append(c, translate(40.0, 40.0));
    let leaf = scene.append(t, rect(0.0, 0.0, 30.0, 30.0));
    assert_eq!(scene.local_bounds(t), r(40.0, 40.0, 30.0, 30.0));
    assert_eq!(scene.local_bounds(c), r(40.0, 40.0, 10.0, 10.0));
    assert_eq!(scene.world_bounds(leaf), r(40.0, 40.0, 10.0, 10.0));
    // Nested clips intersect; the inner one is in the translated space.
    let inner = scene.append(t, clip(5.0, 5.0, 100.0, 100.0));
    let deep = scene.append(inner, rect(0.0, 0.0, 30.0, 30.0));
    assert_eq!(scene.world_bounds(deep), r(45.0, 45.0, 5.0, 5.0));
    // Completely clipped away.
    let gone = scene.append(c, rect(60.0, 0.0, 10.0, 10.0));
    assert!(scene.world_bounds(gone).is_empty());
    // A rounded clip clips by its rectangle.
    scene.set_kind(
        c,
        NodeKind::Clip(ClipNode {
            rect: r(0.0, 0.0, 45.0, 45.0),
            radii: CornerRadii::uniform(8.0),
        }),
    );
    assert_eq!(scene.world_bounds(leaf), r(40.0, 40.0, 5.0, 5.0));
}

#[test]
fn layer_bounds_grow_by_effects() {
    let mut scene = Scene::new();
    let root = scene.root();
    let l = scene.append(root, layer(vec![Effect::Blur { radius: 8.0 }], None));
    let child = scene.append(l, rect(10.0, 10.0, 20.0, 20.0));
    assert_eq!(scene.local_bounds(l), r(2.0, 2.0, 36.0, 36.0));
    assert_eq!(scene.world_bounds(child), r(10.0, 10.0, 20.0, 20.0));

    // Drop shadow: offset (4, 6), blur 3, spread 1: the shadow is the shape
    // moved by the offset and grown by 4.
    scene.set_kind(
        l,
        layer(
            vec![Effect::DropShadow {
                offset: Point::new(4.0, 6.0),
                blur: 3.0,
                spread: 1.0,
                color: Color::BLACK,
            }],
            None,
        ),
    );
    // Shadow: (14 - 4, 16 - 4, 28, 28) = (10, 12, 28, 28); with the shape
    // (10, 10, 20, 20): (10, 10, 28, 30).
    assert_eq!(scene.local_bounds(l), r(10.0, 10.0, 28.0, 30.0));

    // A rectangular shadow covers its own rectangle, whatever the content.
    scene.set_kind(
        l,
        layer(
            vec![Effect::RectangularShadow {
                rect: r(0.0, 0.0, 100.0, 10.0),
                radii: CornerRadii::uniform(5.0),
                offset: Point::new(0.0, 2.0),
                blur: 5.0,
                spread: 0.0,
                color: Color::BLACK,
            }],
            None,
        ),
    );
    // (-5, -3, 110, 20) with the child (10, 10, 20, 20).
    assert_eq!(scene.local_bounds(l), r(-5.0, -3.0, 110.0, 33.0));

    // Explicit bounds clip the children; effects grow them.
    scene.set_kind(
        l,
        layer(
            vec![Effect::Blur { radius: 2.0 }],
            Some(r(0.0, 0.0, 15.0, 15.0)),
        ),
    );
    assert_eq!(scene.local_bounds(l), r(-2.0, -2.0, 19.0, 19.0));
    assert_eq!(scene.world_bounds(child), r(10.0, 10.0, 5.0, 5.0));
}

// ---------------------------------------------------------------------------
// Damage

#[test]
fn damage_of_append_update_visibility_and_remove() {
    let mut scene = Scene::new();
    let root = scene.root();
    let a = scene.append(root, rect(10.0, 10.0, 20.0, 20.0));
    assert!(scene.has_damage());
    assert_eq!(damage(&mut scene), vec![r(10.0, 10.0, 20.0, 20.0)]);
    assert!(!scene.has_damage());

    // A move damages the old and the new place.
    scene.set_kind(a, rect(100.0, 100.0, 20.0, 20.0));
    assert_eq!(
        damage(&mut scene),
        vec![r(10.0, 10.0, 20.0, 20.0), r(100.0, 100.0, 20.0, 20.0)]
    );
    // A small move: the two overlapping rectangles merge.
    scene.update(a, |k| {
        if let NodeKind::Rect(rn) = k {
            rn.rect = r(105.0, 100.0, 20.0, 20.0);
        }
    });
    assert_eq!(damage(&mut scene), vec![r(100.0, 100.0, 25.0, 20.0)]);
    // A colour change: the same place once.
    scene.update(a, |k| {
        if let NodeKind::Rect(rn) = k {
            rn.fill = Fill::Solid(Color::BLACK);
        }
    });
    assert_eq!(damage(&mut scene), vec![r(105.0, 100.0, 20.0, 20.0)]);

    scene.set_visible(a, false);
    assert_eq!(damage(&mut scene), vec![r(105.0, 100.0, 20.0, 20.0)]);
    // No change, no damage.
    scene.set_visible(a, false);
    assert!(!scene.has_damage());
    scene.set_visible(a, true);
    assert_eq!(damage(&mut scene), vec![r(105.0, 100.0, 20.0, 20.0)]);

    scene.remove(a);
    assert_eq!(damage(&mut scene), vec![r(105.0, 100.0, 20.0, 20.0)]);
}

#[test]
fn damage_of_insert_before_and_reparent() {
    let mut scene = Scene::new();
    let root = scene.root();
    let t = scene.append(root, translate(100.0, 0.0));
    let a = scene.append(t, rect(0.0, 0.0, 10.0, 10.0));
    scene.take_damage();
    let b = scene.insert_before(a, rect(0.0, 20.0, 10.0, 10.0));
    assert_eq!(damage(&mut scene), vec![r(100.0, 20.0, 10.0, 10.0)]);
    // Out of the translation: old place and new place.
    scene.reparent(b, root, None);
    assert_eq!(
        damage(&mut scene),
        vec![r(100.0, 20.0, 10.0, 10.0), r(0.0, 20.0, 10.0, 10.0)]
    );
    // A z-order change among siblings repaints the node where it is.
    let c = scene.append(root, rect(0.0, 25.0, 10.0, 10.0));
    scene.take_damage();
    scene.reparent(c, root, Some(b));
    assert_eq!(scene.children(root), &[t, c, b]);
    assert_eq!(damage(&mut scene), vec![r(0.0, 25.0, 10.0, 10.0)]);
}

#[test]
fn damage_of_a_container_change_covers_its_subtree() {
    let mut scene = Scene::new();
    let root = scene.root();
    let t = scene.append(root, translate(0.0, 0.0));
    scene.append(t, rect(0.0, 0.0, 10.0, 10.0));
    scene.append(t, rect(30.0, 0.0, 10.0, 10.0));
    scene.take_damage();
    scene.set_kind(t, translate(0.0, 100.0));
    assert_eq!(
        damage(&mut scene),
        vec![r(0.0, 0.0, 40.0, 10.0), r(0.0, 100.0, 40.0, 10.0)]
    );
    // Hiding the container damages everything it showed.
    scene.set_visible(t, false);
    assert_eq!(damage(&mut scene), vec![r(0.0, 100.0, 40.0, 10.0)]);
    // Changes inside a hidden subtree damage nothing.
    let hidden_child = scene.append(t, rect(0.0, 0.0, 5.0, 5.0));
    scene.set_kind(hidden_child, rect(50.0, 50.0, 5.0, 5.0));
    scene.remove(hidden_child);
    assert!(!scene.has_damage());
}

#[test]
fn damage_is_clipped_and_grown_by_layers() {
    let mut scene = Scene::new();
    let root = scene.root();
    let c = scene.append(root, clip(0.0, 0.0, 50.0, 50.0));
    let a = scene.append(c, rect(40.0, 40.0, 20.0, 20.0));
    assert_eq!(damage(&mut scene), vec![r(40.0, 40.0, 10.0, 10.0)]);
    // Entirely clipped: no damage.
    scene.set_kind(a, rect(60.0, 60.0, 20.0, 20.0));
    assert_eq!(damage(&mut scene), vec![r(40.0, 40.0, 10.0, 10.0)]);
    scene.set_kind(a, rect(70.0, 70.0, 5.0, 5.0));
    assert!(!scene.has_damage());

    // A change inside a blurred layer reaches as far as the blur.
    let l = scene.append(root, layer(vec![Effect::Blur { radius: 4.0 }], None));
    scene.take_damage();
    let b = scene.append(l, rect(200.0, 0.0, 10.0, 10.0));
    assert_eq!(damage(&mut scene), vec![r(196.0, -4.0, 18.0, 18.0)]);
    // Under a transform the effect reach is in the layer's space.
    let t = scene.append(
        root,
        NodeKind::Transform(TransformNode {
            transform: Transform::scale(2.0, 2.0),
        }),
    );
    scene.reparent(l, t, None);
    scene.take_damage();
    scene.damage_node(b);
    assert_eq!(damage(&mut scene), vec![r(392.0, -8.0, 36.0, 36.0)]);

    // A mask stretched over children-sized layer bounds: a change anywhere
    // repaints the whole layer, before and after.
    let masked = scene.append(
        root,
        layer(
            vec![Effect::Mask {
                texture: TextureId(1),
            }],
            None,
        ),
    );
    scene.append(masked, rect(0.0, 300.0, 10.0, 10.0));
    scene.take_damage();
    scene.append(masked, rect(30.0, 300.0, 10.0, 10.0));
    assert_eq!(damage(&mut scene), vec![r(0.0, 300.0, 40.0, 10.0)]);
}

#[test]
fn external_damage_and_merging() {
    let mut scene = Scene::new();
    scene.damage(r(0.0, 0.0, 10.0, 10.0));
    scene.damage(r(2.0, 2.0, 2.0, 2.0));
    scene.damage(Rect::ZERO);
    scene.damage(r(50.0, 50.0, 10.0, 10.0));
    let region = scene.take_damage();
    assert_eq!(
        region.rects(),
        &[r(0.0, 0.0, 10.0, 10.0), r(50.0, 50.0, 10.0, 10.0)]
    );
    assert_eq!(region.bounds(), r(0.0, 0.0, 60.0, 60.0));
    assert!(scene.take_damage().is_empty());

    let a = scene.append(scene.root(), rect(1.0, 1.0, 2.0, 2.0));
    scene.take_damage();
    scene.damage_node(a);
    assert_eq!(damage(&mut scene), vec![r(1.0, 1.0, 2.0, 2.0)]);
    scene.set_visible(a, false);
    scene.take_damage();
    scene.damage_node(a);
    assert!(!scene.has_damage());
}

// ---------------------------------------------------------------------------
// Walk

#[derive(Default)]
struct Recorder {
    events: Vec<(&'static str, NodeId, WalkState)>,
    skip: Option<NodeId>,
    stop: Option<NodeId>,
}

impl Visitor for Recorder {
    fn enter(&mut self, id: NodeId, _kind: &NodeKind, state: &WalkState) -> WalkControl {
        self.events.push(("enter", id, state.clone()));
        if self.stop == Some(id) {
            WalkControl::Stop
        } else if self.skip == Some(id) {
            WalkControl::SkipChildren
        } else {
            WalkControl::Continue
        }
    }

    fn leave(&mut self, id: NodeId, _kind: &NodeKind, state: &WalkState) {
        self.events.push(("leave", id, state.clone()));
    }
}

impl Recorder {
    fn sequence(&self) -> Vec<(&'static str, NodeId)> {
        self.events.iter().map(|(e, id, _)| (*e, *id)).collect()
    }

    fn entered(&self, id: NodeId) -> &WalkState {
        &self
            .events
            .iter()
            .find(|(e, i, _)| *e == "enter" && *i == id)
            .unwrap_or_else(|| panic!("{id:?} not entered"))
            .2
    }
}

#[test]
fn walk_visits_in_paint_order_with_enter_and_leave() {
    let mut scene = Scene::new();
    let root = scene.root();
    let a = scene.append(root, NodeKind::Group);
    let a1 = scene.append(a, rect(0.0, 0.0, 10.0, 10.0));
    let a2 = scene.append(a, rect(5.0, 5.0, 10.0, 10.0));
    let b = scene.append(root, rect(20.0, 0.0, 10.0, 10.0));
    let mut rec = Recorder::default();
    scene.walk(None, &mut rec);
    assert_eq!(
        rec.sequence(),
        vec![
            ("enter", root),
            ("enter", a),
            ("enter", a1),
            ("leave", a1),
            ("enter", a2),
            ("leave", a2),
            ("leave", a),
            ("enter", b),
            ("leave", b),
            ("leave", root),
        ]
    );
    assert_eq!(rec.entered(root).depth, 0);
    assert_eq!(rec.entered(a).depth, 1);
    assert_eq!(rec.entered(a2).depth, 2);
    assert_eq!(rec.entered(a).bounds, r(0.0, 0.0, 15.0, 15.0));
    // leave sees the same state as enter.
    let leave_a = rec
        .events
        .iter()
        .find(|(e, i, _)| *e == "leave" && *i == a)
        .unwrap();
    assert_eq!(&leave_a.2, rec.entered(a));
}

#[test]
fn walk_skips_hidden_empty_and_outside_nodes() {
    let mut scene = Scene::new();
    let root = scene.root();
    let hidden = scene.append(root, rect(0.0, 0.0, 10.0, 10.0));
    scene.set_visible(hidden, false);
    let empty = scene.append(root, NodeKind::Group);
    let left = scene.append(root, NodeKind::Group);
    let left_leaf = scene.append(left, rect(0.0, 0.0, 10.0, 10.0));
    let right = scene.append(root, rect(100.0, 0.0, 10.0, 10.0));
    let mut rec = Recorder::default();
    scene.walk(None, &mut rec);
    let entered: Vec<NodeId> = rec
        .sequence()
        .into_iter()
        .filter(|(e, _)| *e == "enter")
        .map(|(_, id)| id)
        .collect();
    assert_eq!(entered, vec![root, left, left_leaf, right]);
    assert!(!entered.contains(&hidden) && !entered.contains(&empty));

    let mut rec = Recorder::default();
    scene.walk(Some(r(95.0, 0.0, 10.0, 10.0)), &mut rec);
    let entered: Vec<NodeId> = rec
        .sequence()
        .into_iter()
        .filter(|(e, _)| *e == "enter")
        .map(|(_, id)| id)
        .collect();
    assert_eq!(entered, vec![root, right]);

    // Nothing in the area: not even the root.
    let mut rec = Recorder::default();
    scene.walk(Some(r(500.0, 500.0, 1.0, 1.0)), &mut rec);
    assert!(rec.events.is_empty());
}

#[test]
fn walk_skip_children_and_stop() {
    let mut scene = Scene::new();
    let root = scene.root();
    let a = scene.append(root, NodeKind::Group);
    let a1 = scene.append(a, rect(0.0, 0.0, 10.0, 10.0));
    let b = scene.append(root, rect(20.0, 0.0, 10.0, 10.0));
    let c = scene.append(root, rect(40.0, 0.0, 10.0, 10.0));

    let mut rec = Recorder {
        skip: Some(a),
        ..Recorder::default()
    };
    scene.walk(None, &mut rec);
    assert_eq!(
        rec.sequence(),
        vec![
            ("enter", root),
            ("enter", a),
            ("leave", a),
            ("enter", b),
            ("leave", b),
            ("enter", c),
            ("leave", c),
            ("leave", root),
        ]
    );
    assert!(!rec.sequence().contains(&("enter", a1)));

    let mut rec = Recorder {
        stop: Some(b),
        ..Recorder::default()
    };
    scene.walk(None, &mut rec);
    assert_eq!(
        rec.sequence(),
        vec![
            ("enter", root),
            ("enter", a),
            ("enter", a1),
            ("leave", a1),
            ("leave", a),
            ("enter", b),
        ]
    );
}

#[test]
fn walk_state_transform_opacity_and_clips() {
    let mut scene = Scene::new();
    let root = scene.root();
    let t = scene.append(root, translate(10.0, 20.0));
    let o1 = scene.append(t, opacity(0.5));
    let c1 = scene.append(o1, clip(0.0, 0.0, 100.0, 100.0));
    let o2 = scene.append(c1, opacity(0.5));
    let c2 = scene.append(
        o2,
        NodeKind::Clip(ClipNode {
            rect: r(50.0, 50.0, 100.0, 100.0),
            radii: CornerRadii::uniform(6.0),
        }),
    );
    let leaf = scene.append(c2, rect(40.0, 40.0, 100.0, 100.0));

    let mut rec = Recorder::default();
    scene.walk(None, &mut rec);

    // The transform node itself sits in root space; its children do not.
    assert_eq!(rec.entered(t).transform, Transform::IDENTITY);
    assert_eq!(rec.entered(o1).transform, Transform::translate(10.0, 20.0));
    // Opacity applies to the children.
    assert_eq!(rec.entered(o1).opacity, 1.0);
    assert_eq!(rec.entered(c1).opacity, 0.5);
    assert_eq!(rec.entered(leaf).opacity, 0.25);
    // A clip node's own clip applies to its children.
    assert!(rec.entered(c1).clips.is_empty());
    let leaf_state = rec.entered(leaf);
    assert_eq!(leaf_state.clips.len(), 2);
    let outer = leaf_state.clips[0];
    assert_eq!(outer.rect, r(0.0, 0.0, 100.0, 100.0));
    assert_eq!(outer.transform, Transform::translate(10.0, 20.0));
    assert_eq!(outer.bounds, r(10.0, 20.0, 100.0, 100.0));
    let inner = leaf_state.clips[1];
    assert_eq!(inner.radii, CornerRadii::uniform(6.0));
    // (60, 70, 100, 100) intersected with the outer clip's box.
    assert_eq!(inner.bounds, r(60.0, 70.0, 50.0, 50.0));
    // The leaf at (50, 60, 100, 100) clipped to the inner clip's box.
    assert_eq!(leaf_state.bounds, r(60.0, 70.0, 50.0, 50.0));
    assert_eq!(leaf_state.depth, 6);
}

#[test]
fn walk_layers_restart_opacity_and_clips() {
    let mut scene = Scene::new();
    let root = scene.root();
    let o = scene.append(root, opacity(0.5));
    let c = scene.append(o, clip(0.0, 0.0, 30.0, 30.0));
    let l = scene.append(c, layer(vec![Effect::Blur { radius: 5.0 }], None));
    let inner = scene.append(l, rect(10.0, 10.0, 10.0, 10.0));
    let far = scene.append(l, rect(25.0, 10.0, 10.0, 10.0));

    let mut rec = Recorder::default();
    scene.walk(None, &mut rec);
    // The layer itself sees its surroundings (for compositing).
    let at_layer = rec.entered(l);
    assert_eq!(at_layer.opacity, 0.5);
    assert_eq!(at_layer.clips.len(), 1);
    // Its children: opacity 1, one clip: the offscreen area (the children
    // (10, 10, 25, 10) grown by the blur).
    let inside = rec.entered(inner);
    assert_eq!(inside.opacity, 1.0);
    assert_eq!(inside.clips.len(), 1);
    assert_eq!(inside.clips[0].rect, r(5.0, 5.0, 35.0, 20.0));
    assert_eq!(inside.clips[0].radii, CornerRadii::ZERO);
    assert_eq!(inside.clips[0].bounds, r(5.0, 5.0, 35.0, 20.0));
    // Beyond the outer clip, but inside the layer: still drawn offscreen.
    assert_eq!(rec.entered(far).bounds, r(25.0, 10.0, 10.0, 10.0));

    // Area culling stops at the layer: its whole content is walked.
    let mut rec = Recorder::default();
    scene.walk(Some(r(12.0, 12.0, 1.0, 1.0)), &mut rec);
    rec.entered(inner);
    rec.entered(far);
}
