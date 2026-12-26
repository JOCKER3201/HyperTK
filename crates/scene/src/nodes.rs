//! HyperTK, no upstream counterpart: the node types.

use std::rc::Rc;

use hypertk_core::geom::{Color, CornerRadii, Point, Rect, Transform};
use hypertk_shaders::ShaderModule;
use hypertk_text::GlyphRun;

/// A texture the renderer owns (`hypertk_render::Texture::id`). Opaque here.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct TextureId(pub u64);

/// A gradient stop.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct GradientStop {
    /// Position, 0..=1.
    pub offset: f32,
    /// Colour at the position (interpolated premultiplied, as Qt Quick).
    pub color: Color,
}

/// A linear gradient in node-local coordinates.
#[derive(Clone, PartialEq, Debug)]
pub struct LinearGradient {
    /// Where offset 0 is.
    pub start: Point,
    /// Where offset 1 is.
    pub end: Point,
    /// Stops in increasing offset order.
    pub stops: Vec<GradientStop>,
}

/// A radial gradient in node-local coordinates.
#[derive(Clone, PartialEq, Debug)]
pub struct RadialGradient {
    /// Centre (offset 0).
    pub center: Point,
    /// Radius (offset 1).
    pub radius: f32,
    /// Stops in increasing offset order.
    pub stops: Vec<GradientStop>,
}

/// A fill.
#[derive(Clone, PartialEq, Debug)]
pub enum Fill {
    /// A colour.
    Solid(Color),
    /// A linear gradient.
    Linear(LinearGradient),
    /// A radial gradient.
    Radial(RadialGradient),
}

/// A border drawn inside the rectangle's edge (as Qt Quick's).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Border {
    /// Width in logical pixels.
    pub width: f32,
    /// Colour.
    pub color: Color,
}

/// A (rounded) rectangle, drawn as a signed distance field.
#[derive(Clone, PartialEq, Debug)]
pub struct RectNode {
    /// The rectangle in local coordinates.
    pub rect: Rect,
    /// The fill.
    pub fill: Fill,
    /// Corner radii (clamped to the size when drawn).
    pub radii: CornerRadii,
    /// The border.
    pub border: Option<Border>,
    /// Antialiased edges (off: hard edges at pixel centres).
    pub antialiasing: bool,
}

/// How an image fills its rectangle (Qt's `Image.fillMode`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum FillMode {
    /// Scaled to the rectangle.
    #[default]
    Stretch,
    /// Scaled uniformly to fit inside, centred.
    PreserveAspectFit,
    /// Scaled uniformly to cover, centred and cropped.
    PreserveAspectCrop,
    /// Repeated.
    Tile,
    /// Repeated vertically, stretched horizontally.
    TileVertically,
    /// Repeated horizontally, stretched vertically.
    TileHorizontally,
    /// Not scaled, centred.
    Pad,
}

/// A textured rectangle.
#[derive(Clone, PartialEq, Debug)]
pub struct ImageNode {
    /// The rectangle in local coordinates.
    pub rect: Rect,
    /// The texture.
    pub texture: TextureId,
    /// The texture's size in texels (needed for fill modes).
    pub texture_size: (u32, u32),
    /// The part of the texture shown, in texels; `None`: all of it.
    pub source_rect: Option<Rect>,
    /// Fill mode.
    pub fill_mode: FillMode,
    /// Linear filtering (off: nearest).
    pub smooth: bool,
    /// Sample mipmaps when minified (the texture must have them).
    pub mipmap: bool,
    /// A colour multiplied with the texels (white: unchanged).
    pub tint: Color,
}

/// Positioned glyph runs.
#[derive(Clone, PartialEq, Debug)]
pub struct TextNode {
    /// Where the runs' coordinates start (the layout's top-left).
    pub origin: Point,
    /// The runs (from `hypertk_text::TextLayout::runs`).
    pub runs: Rc<[GlyphRun]>,
    /// The text colour (colour glyphs keep their own colours, faded by its
    /// alpha).
    pub color: Color,
    /// Underline and strikeout rectangles, relative to `origin`.
    pub decorations: Vec<Rect>,
}

/// A custom fragment shader over a rectangle (Qt's `ShaderEffect`
/// contract: binding 0 is the std140 block starting with `mat4 qt_Matrix;
/// float qt_Opacity;`, `qt_TexCoord0` runs 0..1 over the rectangle).
#[derive(Clone, PartialEq, Debug)]
pub struct ShaderNode {
    /// The rectangle in local coordinates.
    pub rect: Rect,
    /// The fragment shader.
    pub shader: &'static ShaderModule,
    /// The whole block at binding 0 (`shader.block(0).size` bytes); the
    /// renderer overwrites `qt_Matrix` and `qt_Opacity`.
    pub uniforms: Vec<u8>,
    /// Textures by binding (`TextureBinding::texture_binding`).
    pub textures: Vec<(u32, TextureId)>,
    /// Whether the shader's output is premultiplied and may be blended as
    /// is (Qt's default: yes).
    pub blending: bool,
}

/// Clips its children to a (rounded) rectangle; nested clips intersect.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct ClipNode {
    /// The clip rectangle in local coordinates.
    pub rect: Rect,
    /// Corner radii (an SDF clip in the shaders when not zero).
    pub radii: CornerRadii,
}

/// An effect of a [`LayerNode`], applied in order.
#[derive(Clone, PartialEq, Debug)]
pub enum Effect {
    /// Dual Kawase blur, radius in logical pixels.
    Blur {
        /// Radius.
        radius: f32,
    },
    /// A shadow of the layer's alpha, drawn under it.
    DropShadow {
        /// Offset.
        offset: Point,
        /// Blur radius.
        blur: f32,
        /// Spread (grows the shape before blurring).
        spread: f32,
        /// Colour.
        color: Color,
    },
    /// An analytic shadow of a rounded rectangle (Qt's `RectangularShadow`),
    /// drawn under the layer.
    RectangularShadow {
        /// The rectangle casting it, local coordinates.
        rect: Rect,
        /// Its corner radii.
        radii: CornerRadii,
        /// Offset.
        offset: Point,
        /// Blur radius.
        blur: f32,
        /// Spread.
        spread: f32,
        /// Colour.
        color: Color,
    },
    /// Replaces the colour, keeps the alpha (`MultiEffect.colorization`
    /// at 1).
    Colorize {
        /// Colour.
        color: Color,
    },
    /// Multiplies by a texture's alpha, stretched over the layer's bounds.
    Mask {
        /// The mask texture.
        texture: TextureId,
    },
}

/// Renders its children offscreen, then composites them with opacity and
/// effects.
#[derive(Clone, PartialEq, Debug)]
pub struct LayerNode {
    /// Opacity of the composited result.
    pub opacity: f32,
    /// Effects in order.
    pub effects: Vec<Effect>,
    /// The offscreen area in local coordinates; `None`: the children's
    /// bounds (grown by the effects' reach).
    pub bounds: Option<Rect>,
}

/// Transforms its children.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct TransformNode {
    /// Local-to-parent transform.
    pub transform: Transform,
}

/// Multiplies the alpha of its children (no offscreen pass: overlapping
/// children show through each other, as Qt Quick's opacity without a layer).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct OpacityNode {
    /// Opacity, 0..=1.
    pub opacity: f32,
}

/// What a node is.
#[derive(Clone, PartialEq, Debug)]
pub enum NodeKind {
    /// A container without own content.
    Group,
    /// A rectangle.
    Rect(RectNode),
    /// An image.
    Image(ImageNode),
    /// Text.
    Text(TextNode),
    /// A shader.
    Shader(ShaderNode),
    /// A clip.
    Clip(ClipNode),
    /// An offscreen layer.
    Layer(LayerNode),
    /// A transform.
    Transform(TransformNode),
    /// An opacity.
    Opacity(OpacityNode),
}
