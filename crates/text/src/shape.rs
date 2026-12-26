//! HyperTK, no upstream counterpart: shaping with harfrust.

use std::collections::HashMap;
use std::ops::Range;

use hypertk_core::geom::Point;
use skrifa::MetadataProvider;
use skrifa::instance::{Location, Size};

use crate::font_db::{FaceId, FontData, FontDb, Tag};

/// A variation axis value (`FILL` 1, `wght` 500).
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Variation {
    /// Axis tag.
    pub tag: Tag,
    /// Value.
    pub value: f32,
}

/// An OpenType feature for the whole text (`liga` 1, `tnum` 1).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct Feature {
    /// Feature tag.
    pub tag: Tag,
    /// Value (0 off, 1 on, n alternates).
    pub value: u32,
}

/// Text direction.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Direction {
    /// Left to right.
    #[default]
    Ltr,
    /// Right to left.
    Rtl,
}

/// A face at a size with variations and features.
#[derive(Clone, PartialEq, Debug)]
pub struct Font {
    /// The face.
    pub face: FaceId,
    /// Size in pixels (the em square).
    pub size: f32,
    /// Variation axis values (unset axes take their defaults).
    pub variations: Vec<Variation>,
    /// Features.
    pub features: Vec<Feature>,
}

/// Vertical metrics of a font at its size, in pixels (y down: ascent
/// positive above the baseline, descent positive below).
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct FontMetrics {
    /// Ascent.
    pub ascent: f32,
    /// Descent.
    pub descent: f32,
    /// Line gap.
    pub line_gap: f32,
    /// x-height.
    pub x_height: f32,
    /// Cap height.
    pub cap_height: f32,
    /// Underline offset below the baseline.
    pub underline_offset: f32,
    /// Underline thickness.
    pub underline_thickness: f32,
    /// Strikeout offset above the baseline.
    pub strikeout_offset: f32,
    /// Strikeout thickness.
    pub strikeout_thickness: f32,
}

/// One positioned glyph.
#[derive(Clone, Copy, PartialEq, Debug)]
pub struct Glyph {
    /// Glyph id in the face.
    pub id: u32,
    /// Byte offset of its cluster in the shaped text.
    pub cluster: u32,
    /// x of the glyph origin relative to the run origin.
    pub x: f32,
    /// y of the glyph origin relative to the run origin (y down).
    pub y: f32,
    /// Advance.
    pub advance: f32,
}

/// Decorations and link of a run (from rich text).
#[derive(Clone, PartialEq, Eq, Debug, Default)]
pub struct RunStyle {
    /// Underlined.
    pub underline: bool,
    /// Struck out.
    pub strikeout: bool,
    /// Index into [`crate::RichText::links`].
    pub link: Option<usize>,
}

/// Glyphs of one font and direction, positioned on a baseline.
#[derive(Clone, PartialEq, Debug)]
pub struct GlyphRun {
    /// The font.
    pub font: Font,
    /// The glyphs in visual order.
    pub glyphs: Vec<Glyph>,
    /// The baseline start, relative to the layout (or text node) origin.
    pub origin: Point,
    /// Total advance.
    pub advance: f32,
    /// Metrics of the font.
    pub metrics: FontMetrics,
    /// The byte range of the text this run shows.
    pub text_range: Range<usize>,
    /// Direction.
    pub direction: Direction,
    /// Decorations.
    pub style: RunStyle,
}

/// Shapes text; keeps per-face shaping data between calls.
pub struct Shaper {
    faces: HashMap<FaceId, (FontData, harfrust::ShaperData)>,
}

impl Default for Shaper {
    fn default() -> Self {
        Shaper::new()
    }
}

/// Faces whose shaping data a [`Shaper`] keeps at most.
const SHAPER_CACHE_LIMIT: usize = 64;

impl Shaper {
    /// A shaper.
    pub fn new() -> Shaper {
        Shaper {
            faces: HashMap::new(),
        }
    }

    fn face(&mut self, db: &FontDb, face: FaceId) -> Option<&(FontData, harfrust::ShaperData)> {
        if !self.faces.contains_key(&face) {
            let data = db.data(face)?;
            let shaper_data = harfrust::ShaperData::new(&data.font_ref()?);
            if self.faces.len() >= SHAPER_CACHE_LIMIT {
                self.faces.clear();
            }
            self.faces.insert(face, (data, shaper_data));
        }
        self.faces.get(&face)
    }

    /// Shapes `text` with one font (no fallback): harfrust with the font's
    /// variations and features; `script` as an ISO 15924 tag (`Latn`),
    /// `None` to guess; `language` as BCP 47.
    pub fn shape(
        &mut self,
        db: &FontDb,
        font: &Font,
        text: &str,
        direction: Direction,
        script: Option<Tag>,
        language: Option<&str>,
    ) -> GlyphRun {
        let metrics = self.metrics(db, font);
        let mut run = GlyphRun {
            font: font.clone(),
            glyphs: Vec::new(),
            origin: Point::ZERO,
            advance: 0.0,
            metrics,
            text_range: 0..text.len(),
            direction,
            style: RunStyle::default(),
        };
        if text.is_empty() {
            return run;
        }
        let Some((data, shaper_data)) = self.face(db, font.face) else {
            return run;
        };
        let Some(font_ref) = data.font_ref() else {
            return run;
        };
        let variations: Vec<harfrust::Variation> = font
            .variations
            .iter()
            .map(|v| harfrust::Variation {
                tag: harfrust::Tag::new(&v.tag.0),
                value: v.value,
            })
            .collect();
        let instance = harfrust::ShaperInstance::from_variations(&font_ref, variations);
        let shaper = shaper_data
            .shaper(&font_ref)
            .instance(Some(&instance))
            .build();
        let mut buffer = harfrust::UnicodeBuffer::new();
        buffer.push_str(text);
        buffer.set_direction(match direction {
            Direction::Ltr => harfrust::Direction::LeftToRight,
            Direction::Rtl => harfrust::Direction::RightToLeft,
        });
        if let Some(script) =
            script.and_then(|s| harfrust::Script::from_iso15924_tag(harfrust::Tag::new(&s.0)))
        {
            buffer.set_script(script);
        }
        if let Some(lang) = language.and_then(harfrust::Language::new) {
            buffer.set_language(lang);
        }
        buffer.guess_segment_properties();
        let features: Vec<harfrust::Feature> = font
            .features
            .iter()
            .map(|f| harfrust::Feature::new(harfrust::Tag::new(&f.tag.0), f.value, ..))
            .collect();
        let output = shaper.shape(buffer, harfrust::ShapeOptions::new().features(&features));
        let upem = shaper.units_per_em().max(1) as f32;
        let scale = font.size / upem;
        let mut pen = 0.0f32;
        for (info, pos) in output.glyph_infos().iter().zip(output.glyph_positions()) {
            let advance = pos.x_advance as f32 * scale;
            run.glyphs.push(Glyph {
                id: info.glyph_id,
                cluster: info.cluster,
                x: pen + pos.x_offset as f32 * scale,
                y: -(pos.y_offset as f32) * scale,
                advance,
            });
            pen += advance;
        }
        run.advance = pen;
        run
    }

    /// The metrics of a font.
    pub fn metrics(&mut self, db: &FontDb, font: &Font) -> FontMetrics {
        let Some(data) = db.data(font.face) else {
            return fallback_metrics(font.size);
        };
        let Some(font_ref) = data.font_ref() else {
            return fallback_metrics(font.size);
        };
        let location = location(&font_ref, &font.variations);
        let m = font_ref.metrics(Size::new(font.size), &location);
        let mut out = FontMetrics {
            ascent: m.ascent,
            descent: -m.descent,
            line_gap: m.leading,
            x_height: m.x_height.unwrap_or(font.size * 0.5),
            cap_height: m.cap_height.unwrap_or(font.size * 0.7),
            ..fallback_metrics(font.size)
        };
        if let Some(u) = m.underline.filter(|u| u.thickness > 0.0) {
            out.underline_offset = -u.offset;
            out.underline_thickness = u.thickness;
        }
        if let Some(s) = m.strikeout.filter(|s| s.thickness > 0.0) {
            out.strikeout_offset = s.offset;
            out.strikeout_thickness = s.thickness;
        } else {
            out.strikeout_offset = out.x_height / 2.0 + out.strikeout_thickness / 2.0;
        }
        if out.ascent + out.descent <= 0.0 {
            out.ascent = font.size * 0.8;
            out.descent = font.size * 0.2;
        }
        out
    }
}

/// Metrics for a missing face, proportional to the size.
fn fallback_metrics(size: f32) -> FontMetrics {
    let thickness = (size / 14.0).max(1.0);
    FontMetrics {
        ascent: size * 0.8,
        descent: size * 0.2,
        line_gap: 0.0,
        x_height: size * 0.5,
        cap_height: size * 0.7,
        underline_offset: size * 0.1,
        underline_thickness: thickness,
        strikeout_offset: size * 0.25 + thickness / 2.0,
        strikeout_thickness: thickness,
    }
}

/// How far a glyph's ink reaches past its advance as Qt counts it in a
/// line's natural width (`QTextLine::naturalTextWidth`, observed with Qt 6
/// and FreeType): the ink's right edge rounded up to a whole pixel minus
/// the advance rounded to the nearest pixel, when positive; 0 for a glyph
/// without ink. Qt Quick's `Text` and `TextInput` add this for a line's
/// last glyph, so `"Back"` at 14 px (Google Sans Flex) is 31.61 px wide
/// there while its advances add up to 30.61 px.
pub(crate) fn right_overhang(db: &FontDb, font: &Font, glyph: u32) -> f32 {
    let Some(data) = db.data(font.face) else {
        return 0.0;
    };
    let Some(font_ref) = data.font_ref() else {
        return 0.0;
    };
    let location = location(&font_ref, &font.variations);
    let metrics = font_ref.glyph_metrics(Size::new(font.size), &location);
    let id = skrifa::GlyphId::new(glyph);
    let (Some(bounds), Some(advance)) = (metrics.bounds(id), metrics.advance_width(id)) else {
        return 0.0;
    };
    if bounds.x_max <= bounds.x_min {
        return 0.0;
    }
    (bounds.x_max.ceil() - (advance + 0.5).floor()).max(0.0)
}

/// The normalised location of variation values in a face (`fvar`, `avar`).
pub(crate) fn location(font: &skrifa::FontRef<'_>, variations: &[Variation]) -> Location {
    font.axes()
        .location(variations.iter().map(|v| (v.tag.to_skrifa(), v.value)))
}
