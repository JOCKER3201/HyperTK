// HyperTK, no upstream counterpart.
//! HyperTK's retained render tree with damage tracking.
//!
//! HyperTK, no upstream counterpart. The public interface is fixed in
//! docs/API.md, section 6.
//!
//! A [`Scene`] is an arena of nodes (ARCHITECTURE.md section 7) addressed by
//! [`NodeId`]. Every change marks the old and the new world bounds of what
//! changed as damage; the renderer takes the damage and walks the tree with
//! a [`Visitor`]. No GPU code: textures are [`TextureId`]s that the renderer
//! hands out. `!Send` (text nodes share glyph runs through `Rc`).

#![forbid(unsafe_code)]

mod live;
mod nodes;
mod scene;

pub use hypertk_core::geom::{Color, CornerRadii, IRect, Point, Rect, Region, Size, Transform};
pub use live::{BufferTransform, LiveDemand, LiveFrame, LiveTexture};
pub use nodes::{
    Border, ClipNode, Effect, Fill, FillMode, GradientStop, ImageNode, LayerNode, LinearGradient,
    NodeKind, OpacityNode, RadialGradient, RectNode, ShaderNode, TextNode, TextureId,
    TransformNode,
};
pub use scene::{NodeId, Scene, Visitor, WalkControl, WalkState, WorldClip};
