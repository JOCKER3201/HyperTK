// HyperTK, no upstream counterpart.
//! Fonts, shaping, rasterisation and paragraph layout for HyperTK.
//!
//! HyperTK, no upstream counterpart. The public interface is fixed in
//! docs/API.md, section 8.
//!
//! * [`FontDb`]: faces found through fontconfig's configuration files and
//!   directory scans, matching and fallback;
//! * [`Shaper`]: `harfrust` shaping into [`GlyphRun`]s;
//! * [`Rasterizer`]: `skrifa` outlines filled by our own coverage
//!   rasteriser into [`GlyphImage`]s (four subpixel x positions), colour
//!   glyphs as RGBA;
//! * [`layout()`]: paragraphs (bidi, line breaking, wrap, elide, maximum lines,
//!   alignment, line height, letter spacing) and [`parse_markup`] for the
//!   notification subset (`b`, `i`, `u`, `a href`, `img`);
//! * [`editing`]: grapheme, word and line units for cursor movement and
//!   selection, with [`TextLayout::line_index`], [`TextLayout::offset_at_x`]
//!   and [`TextLayout::selection_rects`] for text fields.
//!
//! `unsafe` is used only to map font files read-only (`rustix::mm::mmap`).
//!
//! No GPU code and no UI dependency (only `hypertk-core`'s geometry), so
//! that HyperWM can use it. [`FontDb`] is `Send`; shaping and layout
//! results are plain data.

#![deny(unsafe_op_in_unsafe_fn)]

mod color;
pub mod editing;
mod fc_match;
pub mod font_db;
pub mod layout;
pub mod markup;
pub mod raster;
pub mod shape;

pub use font_db::{
    Axis, FaceId, FaceInfo, Family, FontData, FontDb, FontQuery, Style, Tag, Weight, Width,
};
pub use layout::{
    Align, Elide, LineHeight, ParagraphStyle, TextLayout, TextLine, TextStyle, Wrap, layout,
};
pub use markup::{InlineImage, RichText, Span, parse_markup};
pub use raster::{GlyphFormat, GlyphImage, GlyphKey, PathCommand, Rasterizer, fill_path};
pub use shape::{
    Direction, Feature, Font, FontMetrics, Glyph, GlyphRun, RunStyle, Shaper, Variation,
};

#[cfg(test)]
mod tests {
    #[test]
    fn auto_traits() {
        fn send_sync<T: Send + Sync>() {}
        send_sync::<crate::FontDb>();
        send_sync::<crate::FontData>();
        send_sync::<crate::TextLayout>();
    }
}
