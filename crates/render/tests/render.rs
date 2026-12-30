//! HyperTK, no upstream counterpart: render tests on Mesa's lavapipe.
//!
//! Each case renders a scene offscreen and compares it with a reference PNG
//! in `tests/reference/` (premultiplied RGBA, as rendered) within a
//! per-channel tolerance. A missing reference, or
//! `HYPERTK_UPDATE_REFERENCES=1`, writes the reference instead; references
//! are reviewed by eye before they are committed. Failing outputs are
//! written next to the test's temporary directory for inspection.

use std::fs;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use hypertk_core::geom::{Color, CornerRadii, IRect, Point, Rect, Region, Transform};
use hypertk_render::testing;
use hypertk_render::{RenderTarget, Renderer, RendererOptions, TextureFormat};
use hypertk_scene::{
    Border, ClipNode, Effect, Fill, FillMode, GradientStop, ImageNode, LayerNode, LinearGradient,
    NodeKind, OpacityNode, RadialGradient, RectNode, Scene, ShaderNode, TextNode, TransformNode,
};
use hypertk_shaders::{ShaderModule, UniformWriter};
use hypertk_text::{FontDb, FontQuery, ParagraphStyle, RichText, Shaper, TextStyle};
use hyperwm_vulkan::{Buffer, Context, Image, ImageDesc, vk};

/// hyper-shell's shaders, compiled by build.rs.
mod test_shaders {
    include!(concat!(env!("OUT_DIR"), "/test_shaders.rs"));
}

struct Harness {
    ctx: Context,
    renderer: Renderer,
    fonts: FontDb,
    update: bool,
    failures: Vec<String>,
    passed: usize,
}

fn reference_dir() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/reference")
}

fn output_dir() -> PathBuf {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("hypertk-render");
    let _ = fs::create_dir_all(&dir);
    dir
}

fn write_png(path: &Path, width: u32, height: u32, pixels: &[u8]) {
    let file = fs::File::create(path).unwrap_or_else(|e| panic!("{}: {e}", path.display()));
    let mut encoder = png::Encoder::new(std::io::BufWriter::new(file), width, height);
    encoder.set_color(png::ColorType::Rgba);
    encoder.set_depth(png::BitDepth::Eight);
    let mut writer = encoder.write_header().expect("png header");
    writer.write_image_data(pixels).expect("png data");
}

fn read_png(path: &Path) -> Option<(u32, u32, Vec<u8>)> {
    let file = fs::File::open(path).ok()?;
    let decoder = png::Decoder::new(std::io::BufReader::new(file));
    let mut reader = decoder.read_info().ok()?;
    let mut buf = vec![0; reader.output_buffer_size()?];
    let info = reader.next_frame(&mut buf).ok()?;
    if info.color_type != png::ColorType::Rgba || info.bit_depth != png::BitDepth::Eight {
        return None;
    }
    buf.truncate(info.buffer_size());
    Some((info.width, info.height, buf))
}

/// The largest per-channel difference and how many channels differ by
/// more than `tolerance`.
fn compare(a: &[u8], b: &[u8], tolerance: u8) -> (u8, usize) {
    let mut max = 0;
    let mut bad = 0;
    for (x, y) in a.iter().zip(b) {
        let d = x.abs_diff(*y);
        max = max.max(d);
        if d > tolerance {
            bad += 1;
        }
    }
    (max, bad)
}

fn pixel(pixels: &[u8], width: u32, x: u32, y: u32) -> [u8; 4] {
    let i = ((y * width + x) * 4) as usize;
    [pixels[i], pixels[i + 1], pixels[i + 2], pixels[i + 3]]
}

impl Harness {
    fn check(&mut self, name: &str, width: u32, height: u32, pixels: &[u8], tolerance: u8) {
        let reference = reference_dir().join(format!("{name}.png"));
        if self.update || !reference.exists() {
            let _ = fs::create_dir_all(reference_dir());
            write_png(&reference, width, height, pixels);
            println!("{name}: reference written to tests/reference/{name}.png (review it)");
            self.passed += 1;
            return;
        }
        match read_png(&reference) {
            Some((w, h, expected)) if w == width && h == height => {
                let (max, bad) = compare(pixels, &expected, tolerance);
                if bad == 0 {
                    println!("{name}: ok (max difference {max})");
                    self.passed += 1;
                } else {
                    let out = output_dir().join(format!("{name}.actual.png"));
                    write_png(&out, width, height, pixels);
                    self.fail(format!(
                        "{name}: {bad} channels differ by more than {tolerance} (max {max}); \
                         output in {}",
                        out.display()
                    ));
                }
            }
            _ => self.fail(format!("{name}: unreadable or mis-sized reference")),
        }
    }

    fn fail(&mut self, message: String) {
        println!("FAILED {message}");
        self.failures.push(message);
    }

    fn render(&mut self, scene: &Scene, width: u32, height: u32, clear: Color) -> Vec<u8> {
        self.renderer
            .render_to_pixels(scene, width, height, 1.0, clear, &self.fonts)
            .expect("render_to_pixels")
    }
}

fn solid(rect: Rect, color: Color) -> NodeKind {
    NodeKind::Rect(RectNode {
        rect,
        fill: Fill::Solid(color),
        radii: CornerRadii::ZERO,
        border: None,
        antialiasing: true,
    })
}

const BACKGROUND: Color = Color::new(0.95, 0.95, 0.95, 1.0);

fn rounded_rect_with_border(h: &mut Harness) {
    let mut scene = Scene::new();
    let root = scene.root();
    scene.append(
        root,
        NodeKind::Rect(RectNode {
            rect: Rect::new(8.0, 8.0, 80.0, 48.0),
            fill: Fill::Solid(Color::from_rgba8(0x40, 0x80, 0xe0, 0xff)),
            radii: CornerRadii {
                top_left: 16.0,
                top_right: 4.0,
                bottom_right: 24.0,
                bottom_left: 0.0,
            },
            border: Some(Border {
                width: 3.0,
                color: Color::from_rgba8(0x10, 0x20, 0x40, 0xff),
            }),
            antialiasing: true,
        }),
    );
    let pixels = h.render(&scene, 96, 64, BACKGROUND);
    // Hand-checked points: the fill, the border, outside the rounded
    // corner, and the square bottom-left corner.
    let fill = pixel(&pixels, 96, 48, 32);
    let border = pixel(&pixels, 96, 48, 9);
    let outside = pixel(&pixels, 96, 9, 9);
    let corner = pixel(&pixels, 96, 8, 55);
    if fill != [0x40, 0x80, 0xe0, 0xff] || border != [0x10, 0x20, 0x40, 0xff] {
        h.fail(format!("rounded_rect: fill {fill:?} border {border:?}"));
    }
    if outside != [242, 242, 242, 255] || corner != [0x10, 0x20, 0x40, 0xff] {
        h.fail(format!(
            "rounded_rect: corner {outside:?} square corner {corner:?}"
        ));
    }
    h.check("rounded_rect_border", 96, 64, &pixels, 2);
}

fn gradients(h: &mut Harness) {
    let mut scene = Scene::new();
    let root = scene.root();
    let stops = vec![
        GradientStop {
            offset: 0.0,
            color: Color::from_rgba8(0xff, 0x00, 0x00, 0xff),
        },
        GradientStop {
            offset: 0.5,
            color: Color::from_rgba8(0xff, 0xff, 0x00, 0xff),
        },
        GradientStop {
            offset: 1.0,
            color: Color::from_rgba8(0x00, 0x00, 0xff, 0x80),
        },
    ];
    scene.append(
        root,
        NodeKind::Rect(RectNode {
            rect: Rect::new(4.0, 4.0, 120.0, 24.0),
            fill: Fill::Linear(LinearGradient {
                start: Point::new(4.0, 0.0),
                end: Point::new(124.0, 0.0),
                stops: stops.clone(),
            }),
            radii: CornerRadii::uniform(6.0),
            border: None,
            antialiasing: true,
        }),
    );
    scene.append(
        root,
        NodeKind::Rect(RectNode {
            rect: Rect::new(36.0, 32.0, 56.0, 56.0),
            fill: Fill::Radial(RadialGradient {
                center: Point::new(64.0, 60.0),
                radius: 28.0,
                stops,
            }),
            radii: CornerRadii::uniform(28.0),
            border: None,
            antialiasing: true,
        }),
    );
    let pixels = h.render(&scene, 128, 92, BACKGROUND);
    // The linear gradient's middle stop is pure yellow at x = 64.
    let middle = pixel(&pixels, 128, 64, 16);
    if middle[0] < 250 || middle[1] < 248 || middle[2] > 6 {
        h.fail(format!(
            "gradients: middle of the linear gradient is {middle:?}"
        ));
    }
    h.check("gradients", 128, 92, &pixels, 2);
}

fn checkerboard(size: u32, cell: u32) -> Vec<u8> {
    let mut pixels = Vec::with_capacity((size * size * 4) as usize);
    for y in 0..size {
        for x in 0..size {
            let dark = ((x / cell) + (y / cell)).is_multiple_of(2);
            let c: [u8; 4] = if dark {
                [0x20, 0x60, 0x30, 0xff]
            } else {
                [0xf0, 0xc0, 0x40, 0xff]
            };
            pixels.extend_from_slice(&c);
        }
    }
    pixels
}

fn clipped_image(h: &mut Harness) {
    let texture = h
        .renderer
        .create_texture(
            16,
            16,
            TextureFormat::Rgba8Premultiplied,
            &checkerboard(16, 4),
            false,
        )
        .expect("texture");
    let mut scene = Scene::new();
    let root = scene.root();
    let clip = scene.append(
        root,
        NodeKind::Clip(ClipNode {
            rect: Rect::new(8.0, 8.0, 64.0, 64.0),
            radii: CornerRadii::uniform(20.0),
        }),
    );
    scene.append(
        clip,
        NodeKind::Image(ImageNode {
            rect: Rect::new(0.0, 0.0, 80.0, 80.0),
            texture: texture.id(),
            texture_size: texture.size(),
            source_rect: None,
            fill_mode: FillMode::Stretch,
            smooth: false,
            mipmap: false,
            tint: Color::WHITE,
        }),
    );
    let pixels = h.render(&scene, 80, 80, BACKGROUND);
    // Outside the clip: background; inside: a checker cell (nearest).
    if pixel(&pixels, 80, 4, 40) != [242, 242, 242, 255]
        || pixel(&pixels, 80, 10, 10) != [242, 242, 242, 255]
        || pixel(&pixels, 80, 40, 40) != [0x20, 0x60, 0x30, 0xff]
    {
        h.fail("clipped_image: clip or texels wrong".into());
    }
    h.check("clipped_image", 80, 80, &pixels, 2);
    drop(texture);
}

fn text(h: &mut Harness) {
    let Some(face) = h.fonts.query(&FontQuery::default()) else {
        println!("text: skipped (no sans-serif font found through fontconfig)");
        return;
    };
    let postscript = h
        .fonts
        .face(face)
        .map(|f| f.postscript_name.clone())
        .unwrap_or_default();
    let mut shaper = Shaper::new();
    let layout = hypertk_text::layout(
        &h.fonts,
        &mut shaper,
        &RichText::plain("HyperTK 0.0.1"),
        &TextStyle {
            size: 20.0,
            underline: true,
            ..TextStyle::default()
        },
        &ParagraphStyle::default(),
    );
    let mut scene = Scene::new();
    let root = scene.root();
    scene.append(
        root,
        NodeKind::Text(TextNode {
            origin: Point::new(6.0, 4.0),
            runs: Rc::from(layout.runs.clone()),
            color: Color::from_rgba8(0x20, 0x20, 0x60, 0xff),
            decorations: layout.decorations.clone(),
        }),
    );
    let (w, h_px) = (160, 36);
    let pixels = h.render(&scene, w, h_px, BACKGROUND);
    // Structural check (any font): ink inside the layout box, none far
    // outside it.
    let ink = |x0: u32, y0: u32, x1: u32, y1: u32| {
        let mut n = 0;
        for y in y0..y1.min(h_px) {
            for x in x0..x1.min(w) {
                if pixel(&pixels, w, x, y)[0] < 200 {
                    n += 1;
                }
            }
        }
        n
    };
    let width = layout.size.width.ceil() as u32;
    let inside = ink(6, 4, 6 + width, 4 + layout.size.height.ceil() as u32 + 2);
    let outside = ink(8 + width, 0, w, h_px);
    if inside < 50 || outside > 0 || layout.runs.is_empty() {
        h.fail(format!(
            "text: {inside} ink pixels in the layout box, {outside} outside ({} runs)",
            layout.runs.len()
        ));
    }
    // References are per font: another machine's font only gets the
    // structural check.
    let name: String = postscript
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    let reference = format!("text_{name}");
    if h.update || reference_dir().join(format!("{reference}.png")).exists() {
        h.check(&reference, w, h_px, &pixels, 2);
    } else {
        println!("text: font {postscript} has no reference; structural check only");
        h.passed += 1;
    }
}

fn blurred_layer(h: &mut Harness) {
    let mut scene = Scene::new();
    let root = scene.root();
    let layer = scene.append(
        root,
        NodeKind::Layer(LayerNode {
            opacity: 1.0,
            effects: vec![Effect::Blur { radius: 8.0 }],
            bounds: None,
        }),
    );
    scene.append(
        layer,
        solid(
            Rect::new(24.0, 24.0, 48.0, 32.0),
            Color::from_rgba8(0xc0, 0x20, 0x60, 0xff),
        ),
    );
    scene.append(layer, solid(Rect::new(40.0, 36.0, 16.0, 8.0), Color::WHITE));
    let pixels = h.render(&scene, 96, 80, BACKGROUND);
    // The blur spreads colour outside the rectangle and keeps its centre
    // dominated by it.
    let edge = pixel(&pixels, 96, 20, 40);
    let far = pixel(&pixels, 96, 2, 2);
    if edge == [242, 242, 242, 255] || far != [242, 242, 242, 255] {
        h.fail(format!("blurred_layer: edge {edge:?}, far {far:?}"));
    }
    h.check("blurred_layer", 96, 80, &pixels, 4);
}

fn shadow_and_opacity(h: &mut Harness) {
    let mut scene = Scene::new();
    let root = scene.root();
    let layer = scene.append(
        root,
        NodeKind::Layer(LayerNode {
            opacity: 1.0,
            effects: vec![Effect::RectangularShadow {
                rect: Rect::new(16.0, 16.0, 48.0, 32.0),
                radii: CornerRadii::uniform(8.0),
                offset: Point::new(4.0, 6.0),
                blur: 10.0,
                spread: 0.0,
                color: Color::new(0.0, 0.0, 0.0, 0.6),
            }],
            bounds: None,
        }),
    );
    scene.append(
        layer,
        NodeKind::Rect(RectNode {
            rect: Rect::new(16.0, 16.0, 48.0, 32.0),
            fill: Fill::Solid(Color::WHITE),
            radii: CornerRadii::uniform(8.0),
            border: None,
            antialiasing: true,
        }),
    );
    let opacity = scene.append(root, NodeKind::Opacity(OpacityNode { opacity: 0.5 }));
    let rotate = scene.append(
        opacity,
        NodeKind::Transform(TransformNode {
            transform: Transform::translate(-84.0, -32.0)
                .then(Transform::rotate(std::f32::consts::FRAC_PI_6))
                .then(Transform::translate(84.0, 32.0)),
        }),
    );
    scene.append(
        rotate,
        solid(
            Rect::new(72.0, 20.0, 24.0, 24.0),
            Color::from_rgba8(0x00, 0x60, 0xc0, 0xff),
        ),
    );
    let pixels = h.render(&scene, 112, 72, BACKGROUND);
    // Half-transparent blue over the background at the square's centre.
    let centre = pixel(&pixels, 112, 84, 32);
    if centre[2].abs_diff(((0xc0 as f32 + 242.0) / 2.0).round() as u8) > 2 {
        h.fail(format!(
            "shadow_and_opacity: rotated square centre {centre:?}"
        ));
    }
    h.check("shadow_and_opacity", 112, 72, &pixels, 2);
}

fn wallpaper_shader(h: &mut Harness) {
    let shader: &'static ShaderModule = &test_shaders::WALLPAPER_FRAG;
    let block = shader
        .block(0)
        .expect("wallpaper.frag has a block at binding 0");
    let mut uniforms = vec![0u8; block.size as usize];
    {
        let mut w = UniformWriter::new(block, &mut uniforms);
        assert!(w.set_f32("widthPx", 128.0));
        assert!(w.set_f32("heightPx", 80.0));
        assert!(w.set_vec4("baseColor", [0.07, 0.08, 0.10, 1.0]));
        assert!(w.set_vec4("glowColor1", [0.25, 0.35, 0.80, 1.0]));
        assert!(w.set_vec4("glowColor2", [0.70, 0.30, 0.55, 1.0]));
        assert!(w.set_vec4("glowColor3", [0.30, 0.60, 0.50, 1.0]));
    }
    let mut scene = Scene::new();
    let root = scene.root();
    scene.append(
        root,
        NodeKind::Shader(ShaderNode {
            rect: Rect::new(0.0, 0.0, 128.0, 80.0),
            shader,
            uniforms,
            textures: Vec::new(),
            blending: true,
        }),
    );
    let pixels = h.render(&scene, 128, 80, Color::BLACK);
    // The bottom-left corner glows with the first colour (blue dominant),
    // the top-right one with the second (red dominant).
    let bottom_left = pixel(&pixels, 128, 2, 77);
    let top_right = pixel(&pixels, 128, 125, 2);
    if bottom_left[2] <= bottom_left[0] || top_right[0] <= top_right[2] || bottom_left[3] != 255 {
        h.fail(format!(
            "wallpaper: bottom left {bottom_left:?}, top right {top_right:?}"
        ));
    }
    h.check("wallpaper_shader", 128, 80, &pixels, 2);
}

fn clipped_shader(h: &mut Harness) {
    // A shader node under a rounded clip (the QML shell's desk tile: a ClippingRectangle over the wallpaper's
    // ShaderEffect): the corners outside the clip keep the background, the inside shows the shader.
    let shader: &'static ShaderModule = &test_shaders::WALLPAPER_FRAG;
    let block = shader.block(0).expect("wallpaper.frag's block");
    let mut uniforms = vec![0u8; block.size as usize];
    {
        let mut w = UniformWriter::new(block, &mut uniforms);
        assert!(w.set_f32("widthPx", 80.0));
        assert!(w.set_f32("heightPx", 80.0));
        assert!(w.set_vec4("baseColor", [0.07, 0.08, 0.10, 1.0]));
        assert!(w.set_vec4("glowColor1", [0.25, 0.35, 0.80, 1.0]));
        assert!(w.set_vec4("glowColor2", [0.70, 0.30, 0.55, 1.0]));
        assert!(w.set_vec4("glowColor3", [0.30, 0.60, 0.50, 1.0]));
    }
    let mut scene = Scene::new();
    let root = scene.root();
    let clip = scene.append(
        root,
        NodeKind::Clip(ClipNode {
            rect: Rect::new(8.0, 8.0, 64.0, 64.0),
            radii: CornerRadii::uniform(20.0),
        }),
    );
    scene.append(
        clip,
        NodeKind::Shader(ShaderNode {
            rect: Rect::new(0.0, 0.0, 80.0, 80.0),
            shader,
            uniforms,
            textures: Vec::new(),
            blending: true,
        }),
    );
    let pixels = h.render(&scene, 80, 80, BACKGROUND);
    let background = [242, 242, 242, 255];
    let corner = pixel(&pixels, 80, 10, 10);
    let outside = pixel(&pixels, 80, 4, 40);
    let inside = pixel(&pixels, 80, 40, 40);
    if corner != background || outside != background || inside == background || inside[3] != 255 {
        h.fail(format!(
            "clipped_shader: corner {corner:?}, outside {outside:?}, inside {inside:?}"
        ));
    } else {
        println!("clipped_shader: ok");
        h.passed += 1;
    }
}

fn silhouette_shader(h: &mut Harness) {
    let texture = h
        .renderer
        .create_texture(
            16,
            16,
            TextureFormat::Rgba8Premultiplied,
            &checkerboard(16, 8),
            false,
        )
        .expect("texture");
    let shader: &'static ShaderModule = &test_shaders::SILHOUETTE_FRAG;
    let block = shader
        .block(0)
        .expect("silhouette.frag has a block at binding 0");
    let binding = shader
        .texture("source")
        .expect("source texture")
        .texture_binding;
    let mut uniforms = vec![0u8; block.size as usize];
    assert!(UniformWriter::new(block, &mut uniforms).set_vec4("tint", [1.0, 0.2, 0.2, 1.0]));
    let mut scene = Scene::new();
    let root = scene.root();
    scene.append(
        root,
        NodeKind::Shader(ShaderNode {
            rect: Rect::new(8.0, 8.0, 48.0, 48.0),
            shader,
            uniforms,
            textures: vec![(binding, texture.id())],
            blending: true,
        }),
    );
    let pixels = h.render(&scene, 64, 64, BACKGROUND);
    h.check("silhouette_shader", 64, 64, &pixels, 2);
}

fn image_fill_modes(h: &mut Harness) {
    // A 12×8 texture: a dark frame around a light inside, so that the
    // scaling and tiling of each mode show.
    let (tw, th) = (12u32, 8u32);
    let mut texels = Vec::new();
    for y in 0..th {
        for x in 0..tw {
            let edge = x == 0 || y == 0 || x == tw - 1 || y == th - 1;
            texels.extend_from_slice(if edge {
                &[0x30, 0x30, 0x90, 0xff]
            } else if x < tw / 2 {
                &[0xf0, 0xa0, 0x40, 0xff]
            } else {
                &[0x50, 0xc0, 0x80, 0xff]
            });
        }
    }
    let texture = h
        .renderer
        .create_texture(tw, th, TextureFormat::Rgba8Premultiplied, &texels, false)
        .expect("texture");
    let modes = [
        FillMode::Stretch,
        FillMode::PreserveAspectFit,
        FillMode::PreserveAspectCrop,
        FillMode::Tile,
        FillMode::TileVertically,
        FillMode::TileHorizontally,
        FillMode::Pad,
    ];
    let mut scene = Scene::new();
    let root = scene.root();
    for (i, mode) in modes.iter().enumerate() {
        let x = 4.0 + (i % 4) as f32 * 36.0;
        let y = 4.0 + (i / 4) as f32 * 36.0;
        scene.append(root, solid(Rect::new(x, y, 32.0, 32.0), Color::WHITE));
        scene.append(
            root,
            NodeKind::Image(ImageNode {
                rect: Rect::new(x + 2.0, y + 2.0, 28.0, 28.0),
                texture: texture.id(),
                texture_size: texture.size(),
                source_rect: None,
                fill_mode: *mode,
                smooth: false,
                mipmap: false,
                tint: Color::WHITE,
            }),
        );
    }
    let pixels = h.render(&scene, 148, 76, BACKGROUND);
    // Pad (the seventh cell, image at (78, 42)): the texture at its size,
    // centred in the 28×28 rectangle, so its frame starts 8 and 10 px in.
    let pad_frame = pixel(&pixels, 148, 78 + 8, 42 + 10);
    let pad_outside = pixel(&pixels, 148, 78 + 7, 42 + 10);
    if pad_frame != [0x30, 0x30, 0x90, 0xff] || pad_outside != [255, 255, 255, 255] {
        h.fail(format!(
            "image_fill_modes: pad frame {pad_frame:?}, outside {pad_outside:?}"
        ));
    }
    h.check("image_fill_modes", 148, 76, &pixels, 2);
}

fn drop_shadow_and_mask(h: &mut Harness) {
    // A mask fading from opaque (left) to transparent (right).
    let mask: Vec<u8> = (0..8u32)
        .flat_map(|x| [((7 - x) * 255 / 7) as u8; 1])
        .collect();
    let mask_texels: Vec<u8> = (0..8).flat_map(|_| mask.clone()).collect();
    let mask = h
        .renderer
        .create_texture(8, 8, TextureFormat::Alpha8, &mask_texels, false)
        .expect("mask");
    let mut scene = Scene::new();
    let root = scene.root();
    let shadowed = scene.append(
        root,
        NodeKind::Layer(LayerNode {
            opacity: 1.0,
            effects: vec![Effect::DropShadow {
                offset: Point::new(3.0, 4.0),
                blur: 6.0,
                spread: 0.0,
                color: Color::new(0.0, 0.0, 0.0, 0.7),
            }],
            bounds: None,
        }),
    );
    scene.append(
        shadowed,
        NodeKind::Rect(RectNode {
            rect: Rect::new(12.0, 12.0, 40.0, 28.0),
            fill: Fill::Solid(Color::from_rgba8(0xf0, 0xd0, 0x30, 0xff)),
            radii: CornerRadii::uniform(14.0),
            border: None,
            antialiasing: true,
        }),
    );
    let clip = scene.append(
        root,
        NodeKind::Clip(ClipNode {
            rect: Rect::new(64.0, 8.0, 40.0, 40.0),
            radii: CornerRadii::ZERO,
        }),
    );
    let masked = scene.append(
        clip,
        NodeKind::Layer(LayerNode {
            opacity: 1.0,
            effects: vec![
                Effect::Colorize {
                    color: Color::from_rgba8(0x20, 0x90, 0x50, 0xff),
                },
                Effect::Mask { texture: mask.id() },
            ],
            bounds: Some(Rect::new(60.0, 4.0, 48.0, 48.0)),
        }),
    );
    scene.append(
        masked,
        solid(
            Rect::new(60.0, 4.0, 48.0, 48.0),
            Color::from_rgba8(0xff, 0x00, 0x00, 0xff),
        ),
    );
    let pixels = h.render(&scene, 112, 56, BACKGROUND);
    // Colorised green, opaque at the left of the mask, clipped to the
    // clip rectangle (x 64..104).
    let left = pixel(&pixels, 112, 65, 28);
    let clipped = pixel(&pixels, 112, 62, 6);
    if left[1] <= left[0] || clipped != [242, 242, 242, 255] {
        h.fail(format!(
            "drop_shadow_and_mask: masked {left:?}, clipped {clipped:?}"
        ));
    }
    h.check("drop_shadow_and_mask", 112, 56, &pixels, 4);
}

/// A scene whose second state moves one rectangle.
fn partial_scene() -> (Scene, hypertk_scene::NodeId) {
    let mut scene = Scene::new();
    let root = scene.root();
    scene.append(
        root,
        NodeKind::Rect(RectNode {
            rect: Rect::new(0.0, 0.0, 128.0, 96.0),
            fill: Fill::Linear(LinearGradient {
                start: Point::new(0.0, 0.0),
                end: Point::new(0.0, 96.0),
                stops: vec![
                    GradientStop {
                        offset: 0.0,
                        color: Color::from_rgba8(0x30, 0x30, 0x50, 0xff),
                    },
                    GradientStop {
                        offset: 1.0,
                        color: Color::from_rgba8(0x80, 0x90, 0xa0, 0xff),
                    },
                ],
            }),
            radii: CornerRadii::ZERO,
            border: None,
            antialiasing: true,
        }),
    );
    scene.append(
        root,
        solid(
            Rect::new(90.0, 60.0, 30.0, 30.0),
            Color::from_rgba8(0x10, 0xa0, 0x40, 0xff),
        ),
    );
    let moving = scene.append(
        root,
        NodeKind::Rect(RectNode {
            rect: Rect::new(10.0, 10.0, 30.0, 20.0),
            fill: Fill::Solid(Color::from_rgba8(0xe0, 0x50, 0x20, 0xe0)),
            radii: CornerRadii::uniform(6.0),
            border: None,
            antialiasing: true,
        }),
    );
    let layer = scene.append(
        root,
        NodeKind::Layer(LayerNode {
            opacity: 0.8,
            effects: vec![Effect::Blur { radius: 4.0 }],
            bounds: None,
        }),
    );
    scene.append(
        layer,
        solid(Rect::new(70.0, 14.0, 20.0, 20.0), Color::WHITE),
    );
    (scene, moving)
}

fn read_image(ctx: &Context, image: &Image) -> Vec<u8> {
    let (w, h) = (image.extent.width, image.extent.height);
    let buffer = Buffer::new(
        ctx,
        w as u64 * h as u64 * 4,
        vk::BufferUsageFlags::TRANSFER_DST,
        true,
    )
    .expect("readback buffer");
    hyperwm_vulkan::command::one_shot(ctx, |cb| {
        let region = vk::BufferImageCopy {
            image_subresource: vk::ImageSubresourceLayers {
                aspect_mask: vk::ImageAspectFlags::COLOR,
                mip_level: 0,
                base_array_layer: 0,
                layer_count: 1,
            },
            image_extent: vk::Extent3D {
                width: w,
                height: h,
                depth: 1,
            },
            ..Default::default()
        };
        // SAFETY: recording a one-shot buffer; the renderer left the image
        // in TRANSFER_SRC_OPTIMAL and the buffer holds it.
        unsafe {
            ctx.device().cmd_copy_image_to_buffer(
                cb,
                image.raw,
                vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
                buffer.raw,
                &[region],
            );
        }
    })
    .expect("readback");
    let mut pixels = vec![0; (w * h * 4) as usize];
    buffer.read(0, &mut pixels);
    pixels
}

fn partial_repaint(h: &mut Harness) {
    let (w, ht) = (128u32, 96u32);
    let image = Image::new(
        &h.ctx,
        &ImageDesc::new(
            w,
            ht,
            vk::Format::R8G8B8A8_UNORM,
            vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC,
        ),
    )
    .expect("target image");
    let (mut scene, moving) = partial_scene();
    let full = Region::from_rect(Rect::new(0.0, 0.0, w as f32, ht as f32));
    scene.take_damage();
    let target = |damage, old_layout| RenderTarget {
        image: &image,
        old_layout,
        final_layout: vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
        foreign: false,
        scale: 1.0,
        damage,
        clear: Some(Color::BLACK),
        wait: &[],
        signal: &[],
    };
    h.renderer
        .render(&scene, &target(&full, vk::ImageLayout::UNDEFINED), &h.fonts)
        .expect("first frame");
    let before = read_image(&h.ctx, &image);

    scene.update(moving, |kind| {
        if let NodeKind::Rect(r) = kind {
            r.rect = Rect::new(36.0, 50.0, 30.0, 20.0);
        }
    });
    let damage = scene.take_damage();
    let pixel_damage = damage.to_pixels(1.0);
    h.renderer
        .render(
            &scene,
            &target(&damage, vk::ImageLayout::TRANSFER_SRC_OPTIMAL),
            &h.fonts,
        )
        .expect("partial frame");
    let partial = read_image(&h.ctx, &image);
    let expected = h.render(&scene, w, ht, Color::BLACK);

    let inside = |x: i32, y: i32| {
        pixel_damage
            .iter()
            .any(|r: &IRect| x >= r.x && y >= r.y && x < r.x + r.width && y < r.y + r.height)
    };
    let (mut damaged, mut bad_inside, mut bad_outside) = (0, 0, 0);
    for y in 0..ht as i32 {
        for x in 0..w as i32 {
            let i = ((y as u32 * w + x as u32) * 4) as usize;
            let got = &partial[i..i + 4];
            if inside(x, y) {
                damaged += 1;
                if compare(got, &expected[i..i + 4], 1).1 > 0 {
                    bad_inside += 1;
                }
            } else if got != &before[i..i + 4] {
                bad_outside += 1;
            }
        }
    }
    if damaged == 0 || damaged == (w * ht) as usize || bad_inside > 0 || bad_outside > 0 {
        let out = output_dir().join("partial_repaint.actual.png");
        write_png(&out, w, ht, &partial);
        h.fail(format!(
            "partial_repaint: {damaged} damaged pixels, {bad_inside} differ from the full \
             repaint, {bad_outside} changed outside the damage; output in {}",
            out.display()
        ));
    } else {
        println!(
            "partial_repaint: ok ({damaged} damaged pixels of {})",
            w * ht
        );
        h.passed += 1;
    }
    h.check("partial_repaint", w, ht, &partial, 2);
}

/// Regression: damage made of overlapping rectangles, drawn rectangle by
/// rectangle, must not blend translucent content twice where they overlap
/// (visible over a transparent clear, as on overlay surfaces, where nothing
/// opaque is drawn first).
fn overlapping_damage(h: &mut Harness) {
    let (w, ht) = (128u32, 96u32);
    let image = Image::new(
        &h.ctx,
        &ImageDesc::new(
            w,
            ht,
            vk::Format::R8G8B8A8_UNORM,
            vk::ImageUsageFlags::COLOR_ATTACHMENT | vk::ImageUsageFlags::TRANSFER_SRC,
        ),
    )
    .expect("target image");
    let mut scene = Scene::new();
    let root = scene.root();
    scene.append(
        root,
        solid(
            Rect::new(10.0, 10.0, 30.0, 20.0),
            Color::from_rgba8(0xe0, 0x50, 0x20, 0x80),
        ),
    );
    let target = |damage, old_layout| RenderTarget {
        image: &image,
        old_layout,
        final_layout: vk::ImageLayout::TRANSFER_SRC_OPTIMAL,
        foreign: false,
        scale: 1.0,
        damage,
        clear: Some(Color::TRANSPARENT),
        wait: &[],
        signal: &[],
    };
    let full = Region::from_rect(Rect::new(0.0, 0.0, w as f32, ht as f32));
    h.renderer
        .render(&scene, &target(&full, vk::ImageLayout::UNDEFINED), &h.fonts)
        .expect("first frame");
    let before = read_image(&h.ctx, &image);
    // Two thin crossing rectangles (sparse enough to be drawn one by one)
    // that overlap inside the translucent rectangle at (10, 10, 30, 20).
    let mut damage = Region::new();
    damage.add(Rect::new(0.0, 18.0, 128.0, 4.0));
    damage.add(Rect::new(22.0, 0.0, 4.0, 96.0));
    h.renderer
        .render(
            &scene,
            &target(&damage, vk::ImageLayout::TRANSFER_SRC_OPTIMAL),
            &h.fonts,
        )
        .expect("partial frame");
    let partial = read_image(&h.ctx, &image);
    let (max, bad) = compare(&partial, &before, 1);
    if bad > 0 {
        h.fail(format!(
            "overlapping_damage: {bad} channels differ from the full repaint (max {max}), \
             at (23, 19): {:?} instead of {:?}",
            pixel(&partial, w, 23, 19),
            pixel(&before, w, 23, 19)
        ));
    } else {
        println!("overlapping_damage: ok");
        h.passed += 1;
    }
}

/// A render test case.
type Case = fn(&mut Harness);

/// A 1-texel checkerboard drawn 64 to 7 averages to grey with mipmaps.
///
/// The ratio is not a whole number on purpose: the pixel centres then fall
/// near texel centres of the base level, so sampling level 0 alone (a view
/// that misses the other levels, or `mipmap: false`) stays far from grey,
/// while every generated level above it is a uniform grey.
fn mipmapped_texture(h: &mut Harness) {
    let side = 64u32;
    let target = 7u32;
    let mut texels = Vec::with_capacity((side * side * 4) as usize);
    for y in 0..side {
        for x in 0..side {
            let v = if (x + y) % 2 == 0 { 0xff } else { 0x00 };
            texels.extend_from_slice(&[v, v, v, 0xff]);
        }
    }
    let texture = h
        .renderer
        .create_texture(side, side, TextureFormat::Rgba8Premultiplied, &texels, true)
        .expect("mipmapped texture");
    // The largest distance from grey over the red and green channels.
    let distance_from_grey = |h: &mut Harness, mipmap: bool| {
        let mut scene = Scene::new();
        let root = scene.root();
        scene.append(
            root,
            NodeKind::Image(ImageNode {
                rect: Rect::new(0.0, 0.0, target as f32, target as f32),
                texture: texture.id(),
                texture_size: texture.size(),
                source_rect: None,
                fill_mode: FillMode::Stretch,
                smooth: true,
                mipmap,
                tint: Color::WHITE,
            }),
        );
        let pixels = h.render(&scene, target, target, Color::new(1.0, 0.0, 0.0, 1.0));
        pixels
            .as_chunks::<4>()
            .0
            .iter()
            .map(|p| p[0].abs_diff(0x80).max(p[1].abs_diff(0x80)))
            .max()
            .unwrap_or(u8::MAX)
    };
    let with_mipmaps = distance_from_grey(h, true);
    let base_level_only = distance_from_grey(h, false);
    if with_mipmaps > 24 {
        h.fail(format!(
            "mipmapped_texture: a minified checkerboard is {with_mipmaps} away from grey"
        ));
    } else if base_level_only <= 48 {
        h.fail(format!(
            "mipmapped_texture: without mipmaps the checkerboard is only {base_level_only} \
             away from grey, so the case cannot tell mip levels from the base level"
        ));
    } else {
        println!("mipmapped_texture: ok");
        h.passed += 1;
    }
    drop(texture);
}

/// Regression: a frame that fails while it is recorded (here a shader node
/// whose texture sits in an unsupported descriptor set) must leave the
/// queued texture uploads and the tracked layouts as they were, so that the
/// next frame still uploads the texture and transitions it correctly.
fn failed_frame_keeps_uploads(h: &mut Harness) {
    let red = [255u8, 0, 0, 255].repeat(4 * 4);
    let texture = h
        .renderer
        .create_texture(4, 4, TextureFormat::Rgba8Premultiplied, &red, false)
        .expect("texture");
    let silhouette: &'static ShaderModule = &test_shaders::SILHOUETTE_FRAG;
    let textures: &'static [hypertk_shaders::TextureBinding] = Box::leak(
        silhouette
            .textures
            .iter()
            .map(|t| hypertk_shaders::TextureBinding { set: 1, ..*t })
            .collect::<Vec<_>>()
            .into_boxed_slice(),
    );
    let broken: &'static ShaderModule = Box::leak(Box::new(ShaderModule {
        name: "broken",
        textures,
        ..*silhouette
    }));
    let mut scene = Scene::new();
    let root = scene.root();
    let layer = scene.append(
        root,
        NodeKind::Layer(LayerNode {
            opacity: 1.0,
            effects: Vec::new(),
            bounds: None,
        }),
    );
    scene.append(
        layer,
        NodeKind::Image(ImageNode {
            rect: Rect::new(0.0, 0.0, 16.0, 16.0),
            texture: texture.id(),
            texture_size: texture.size(),
            source_rect: None,
            fill_mode: FillMode::Stretch,
            smooth: false,
            mipmap: false,
            tint: Color::WHITE,
        }),
    );
    let node = scene.append(
        root,
        NodeKind::Shader(ShaderNode {
            rect: Rect::new(16.0, 0.0, 16.0, 16.0),
            shader: broken,
            uniforms: vec![0; broken.block(0).map_or(80, |b| b.size as usize)],
            textures: Vec::new(),
            blending: true,
        }),
    );
    let failed = h
        .renderer
        .render_to_pixels(&scene, 32, 16, 1.0, BACKGROUND, &h.fonts);
    if failed.is_ok() {
        h.fail("failed_frame_keeps_uploads: the broken shader node rendered".into());
    }
    scene.remove(node);
    let pixels = h.render(&scene, 32, 16, BACKGROUND);
    if pixel(&pixels, 32, 8, 8) != [255, 0, 0, 255] {
        h.fail(format!(
            "failed_frame_keeps_uploads: texture not uploaded after the failed frame: {:?}",
            pixel(&pixels, 32, 8, 8)
        ));
    } else {
        println!("failed_frame_keeps_uploads: ok");
        h.passed += 1;
    }
    drop(texture);
}

fn main() {
    // HYPERTK_TEST_REAL_GPU=1 (or HYPERTK_TEST_DEVICE=native) keeps the
    // loader's own device choice (the real GPU); the references are
    // lavapipe's, so expect small differences there.
    // SAFETY: called first in main, while the process is single-threaded.
    unsafe { testing::select_driver() };
    hypertk_core::log::init_for_tests();
    let Some(ctx) = testing::context("hypertk-render tests") else {
        return;
    };
    println!("device: {}", ctx.info().name);
    let renderer = Renderer::new(&ctx, RendererOptions::default()).expect("renderer");
    let mut fonts = FontDb::new();
    if let Err(e) = fonts.load_system_fonts() {
        println!("system fonts unavailable: {e}");
    }
    let mut h = Harness {
        ctx,
        renderer,
        fonts,
        update: std::env::var_os("HYPERTK_UPDATE_REFERENCES").is_some_and(|v| v == "1"),
        failures: Vec::new(),
        passed: 0,
    };
    let cases: &[(&str, Case)] = &[
        ("rounded_rect_border", rounded_rect_with_border),
        ("gradients", gradients),
        ("clipped_image", clipped_image),
        ("text", text),
        ("blurred_layer", blurred_layer),
        ("shadow_and_opacity", shadow_and_opacity),
        ("image_fill_modes", image_fill_modes),
        ("drop_shadow_and_mask", drop_shadow_and_mask),
        ("wallpaper_shader", wallpaper_shader),
        ("silhouette_shader", silhouette_shader),
        ("clipped_shader", clipped_shader),
        ("partial_repaint", partial_repaint),
        ("overlapping_damage", overlapping_damage),
        ("failed_frame_keeps_uploads", failed_frame_keeps_uploads),
        ("mipmapped_texture", mipmapped_texture),
    ];
    let filter: Vec<String> = std::env::args()
        .skip(1)
        .filter(|a| !a.starts_with('-'))
        .collect();
    let mut ran = 0;
    let mut failed_cases = 0;
    for (name, case) in cases {
        if !filter.is_empty() && !filter.iter().any(|f| name.contains(f.as_str())) {
            continue;
        }
        let failures = h.failures.len();
        case(&mut h);
        ran += 1;
        if h.failures.len() == failures {
            println!("test {name} ... ok");
        } else {
            println!("test {name} ... FAILED");
            failed_cases += 1;
        }
    }
    h.renderer.trim();
    println!(
        "render tests: {} checks passed, {} failed",
        h.passed,
        h.failures.len()
    );
    if !h.failures.is_empty() {
        println!(
            "\ntest result: FAILED. {} passed; {failed_cases} failed",
            ran - failed_cases
        );
        std::process::exit(1);
    }
    println!("\ntest result: ok. {ran} passed; 0 failed");
}
