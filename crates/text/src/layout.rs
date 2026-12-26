//! HyperTK, no upstream counterpart: paragraph layout.

use std::collections::HashMap;
use std::ops::Range;

use hypertk_core::geom::{Point, Rect, Size};
use unicode_bidi::{BidiInfo, Level};
use unicode_linebreak::BreakOpportunity;
use unicode_segmentation::UnicodeSegmentation;

use crate::font_db::{FaceId, Family, FontDb, FontQuery, Style, Tag, Weight, Width};
use crate::markup::RichText;
use crate::shape::{
    Direction, Feature, Font, FontMetrics, Glyph, GlyphRun, RunStyle, Shaper, Variation,
    right_overhang,
};

/// How lines wrap (Qt's `Text.wrapMode`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Wrap {
    /// One line per paragraph.
    #[default]
    NoWrap,
    /// At word boundaries only (a long word overflows).
    Word,
    /// Anywhere.
    Anywhere,
    /// At word boundaries, anywhere inside a word longer than the line.
    WordOrAnywhere,
}

/// Where text that does not fit is elided with "…" (Qt's `Text.elide`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Elide {
    /// Not elided (clipped by the caller).
    #[default]
    None,
    /// At the start.
    Start,
    /// In the middle (single line only).
    Middle,
    /// At the end (of the last allowed line).
    End,
}

/// Horizontal alignment.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum Align {
    /// The paragraph direction's start (left for LTR).
    #[default]
    Start,
    /// The paragraph direction's end.
    End,
    /// Left.
    Left,
    /// Right.
    Right,
    /// Centred.
    Center,
    /// Justified (last line at start).
    Justify,
}

/// Line height (Qt's `lineHeightMode`).
#[derive(Clone, Copy, PartialEq, Debug)]
pub enum LineHeight {
    /// A multiple of the font's line height (Qt's `ProportionalHeight`): as
    /// Qt's, `ceil(ascent + descent)` with both truncated to 1/64 px, the
    /// baseline `ascent` below the line's top; the extra space of a factor
    /// other than 1 is split above and below the line.
    Proportional(f32),
    /// A fixed height in pixels, the glyphs centred in it.
    Fixed(f32),
}

impl Default for LineHeight {
    fn default() -> Self {
        LineHeight::Proportional(1.0)
    }
}

/// The character style of a paragraph (spans of rich text change weight,
/// style and underline on top of it).
#[derive(Clone, PartialEq, Debug)]
pub struct TextStyle {
    /// Families in order of preference.
    pub families: Vec<Family>,
    /// Size in pixels.
    pub size: f32,
    /// Weight.
    pub weight: Weight,
    /// Width.
    pub width: Width,
    /// Style.
    pub style: Style,
    /// Extra space after every grapheme, in pixels.
    pub letter_spacing: f32,
    /// Extra space after every word separator, in pixels.
    pub word_spacing: f32,
    /// Variation axis values.
    pub variations: Vec<Variation>,
    /// Features.
    pub features: Vec<Feature>,
    /// Underline everything.
    pub underline: bool,
    /// Strike out everything.
    pub strikeout: bool,
}

impl Default for TextStyle {
    fn default() -> Self {
        TextStyle {
            families: vec![Family::SansSerif],
            size: 14.0,
            weight: Weight::NORMAL,
            width: Width::NORMAL,
            style: Style::Normal,
            letter_spacing: 0.0,
            word_spacing: 0.0,
            variations: Vec::new(),
            features: Vec::new(),
            underline: false,
            strikeout: false,
        }
    }
}

/// How a paragraph is laid out.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct ParagraphStyle {
    /// Available width; `None`: unbounded (no wrapping or eliding).
    pub max_width: Option<f32>,
    /// Wrap mode.
    pub wrap: Wrap,
    /// Elide mode.
    pub elide: Elide,
    /// Most lines; `None`: unlimited.
    pub max_lines: Option<u32>,
    /// Alignment.
    pub align: Align,
    /// Line height.
    pub line_height: LineHeight,
    /// Base direction; `None`: from the first strong character (bidi P2/P3).
    pub direction: Option<Direction>,
}

/// One laid-out line.
#[derive(Clone, PartialEq, Debug)]
pub struct TextLine {
    /// Byte range of the text on this line.
    pub text_range: Range<usize>,
    /// Runs of this line: indexes into [`TextLayout::runs`].
    pub runs: Range<usize>,
    /// The line box (alignment applied).
    pub rect: Rect,
    /// y of the baseline.
    pub baseline: f32,
}

/// A laid-out paragraph: runs positioned relative to the layout's top-left.
#[derive(Clone, PartialEq, Debug, Default)]
pub struct TextLayout {
    /// The runs, line by line, visual order within a line.
    pub runs: Vec<GlyphRun>,
    /// The lines.
    pub lines: Vec<TextLine>,
    /// Width of the widest line and total height (the implicit size).
    pub size: Size,
    /// Whether text was elided or cut by `max_lines`.
    pub truncated: bool,
    /// Underline and strikeout rectangles.
    pub decorations: Vec<Rect>,
    /// Link areas: (rectangle, index into [`RichText::links`]).
    pub links: Vec<(Rect, usize)>,
}

impl TextLayout {
    /// The line nearest to `y`.
    fn line_at(&self, y: f32) -> Option<&TextLine> {
        self.lines
            .iter()
            .find(|l| y < l.rect.y + l.rect.height)
            .or(self.lines.last())
    }

    /// The cursor position (byte offset, at a grapheme boundary) nearest to
    /// `point`.
    pub fn hit_test(&self, point: Point) -> usize {
        match self.line_at(point.y) {
            Some(line) => self.hit_test_line(line, point.x),
            None => 0,
        }
    }

    /// The cursor position nearest to `x` on `line`.
    fn hit_test_line(&self, line: &TextLine, x: f32) -> usize {
        let runs = &self.runs[line.runs.clone()];
        let (Some(first), Some(last)) = (runs.first(), runs.last()) else {
            return line.text_range.start;
        };
        let visual_start = |r: &GlyphRun| match r.direction {
            Direction::Ltr => r.text_range.start,
            Direction::Rtl => r.text_range.end,
        };
        let visual_end = |r: &GlyphRun| match r.direction {
            Direction::Ltr => r.text_range.end,
            Direction::Rtl => r.text_range.start,
        };
        if x < first.origin.x {
            return visual_start(first);
        }
        for run in runs {
            if x >= run.origin.x + run.advance {
                continue;
            }
            for g in &run.glyphs {
                let x0 = run.origin.x + g.x;
                if x >= x0 + g.advance {
                    continue;
                }
                let start = g.cluster as usize;
                let next = next_cluster(run, start);
                let left_half = x < x0 + g.advance / 2.0;
                return match (run.direction, left_half) {
                    (Direction::Ltr, true) | (Direction::Rtl, false) => start,
                    _ => next,
                };
            }
            return visual_end(run);
        }
        visual_end(last)
    }

    /// The index of the line containing byte `offset`: the last line that
    /// starts at or before it (an offset where a wrapped line ends belongs
    /// to the next line, as [`TextLayout::cursor_rect`] places it); 0 for an
    /// empty layout.
    pub fn line_index(&self, offset: usize) -> usize {
        self.lines
            .iter()
            .rposition(|l| l.text_range.start <= offset)
            .unwrap_or(0)
    }

    /// The cursor position nearest to `x` on line `line` (a cluster
    /// boundary, which shaping keeps at grapheme boundaries; the last line
    /// for an index past the end, 0 for an empty layout).
    pub fn offset_at_x(&self, line: usize, x: f32) -> usize {
        match self.lines.get(line).or(self.lines.last()) {
            Some(l) => self.hit_test_line(l, x),
            None => 0,
        }
    }

    /// The rectangles covering the text of `range` (layout coordinates):
    /// one per line part, the height of the line box, with visual
    /// segments of mixed-direction lines merged where they touch. A line
    /// whose line break lies inside the range gets at least a sliver of
    /// a quarter of its height at its end, so empty lines show as
    /// selected.
    pub fn selection_rects(&self, range: Range<usize>) -> Vec<Rect> {
        let mut rects = Vec::new();
        if range.start >= range.end {
            return rects;
        }
        for (index, line) in self.lines.iter().enumerate() {
            let lr = &line.text_range;
            let start = range.start.max(lr.start);
            let end = range.end.min(lr.end);
            let next_start = self.lines.get(index + 1).map(|l| l.text_range.start);
            // The break after the line (the '\n' or the wrap) is selected.
            let break_selected =
                next_start.is_some_and(|n| range.start <= lr.end && range.end >= n && n > lr.end);
            let mut spans: Vec<(f32, f32)> = Vec::new();
            if start < end {
                for run in &self.runs[line.runs.clone()] {
                    let s = start.max(run.text_range.start);
                    let e = end.min(run.text_range.end);
                    if s >= e {
                        continue;
                    }
                    let a = run.origin.x + run_x(run, s);
                    let b = run.origin.x + run_x(run, e);
                    spans.push((a.min(b), a.max(b)));
                }
            }
            if break_selected {
                let x = spans
                    .iter()
                    .map(|s| s.1)
                    .fold(line_end_x(self, line), f32::max);
                spans.push((x, x + line.rect.height / 4.0));
            }
            if spans.is_empty() {
                continue;
            }
            spans.sort_by(|a, b| a.0.total_cmp(&b.0));
            let mut merged: Vec<(f32, f32)> = Vec::new();
            for (a, b) in spans {
                match merged.last_mut() {
                    Some(last) if a <= last.1 + 0.01 => last.1 = last.1.max(b),
                    _ => merged.push((a, b)),
                }
            }
            for (a, b) in merged {
                rects.push(Rect::new(a, line.rect.y, b - a, line.rect.height));
            }
        }
        rects
    }

    /// The caret rectangle before byte `offset`.
    pub fn cursor_rect(&self, offset: usize) -> Rect {
        let Some(line) = self
            .lines
            .iter()
            .rev()
            .find(|l| l.text_range.start <= offset)
            .or(self.lines.first())
        else {
            return Rect::ZERO;
        };
        let caret = |x: f32| Rect::new(x, line.rect.y, 1.0, line.rect.height);
        let runs = &self.runs[line.runs.clone()];
        for run in runs {
            if !(run.text_range.start..=run.text_range.end).contains(&offset) {
                continue;
            }
            if let Some(g) = run.glyphs.iter().find(|g| g.cluster as usize == offset) {
                let x = run.origin.x + g.x;
                return match run.direction {
                    Direction::Ltr => caret(x),
                    Direction::Rtl => caret(x + g.advance),
                };
            }
            if offset == run.text_range.end {
                return match run.direction {
                    Direction::Ltr => caret(run.origin.x + run.advance),
                    Direction::Rtl => caret(run.origin.x),
                };
            }
            if offset == run.text_range.start {
                return match run.direction {
                    Direction::Ltr => caret(run.origin.x),
                    Direction::Rtl => caret(run.origin.x + run.advance),
                };
            }
        }
        match runs.last() {
            Some(run) if run.direction == Direction::Rtl => caret(run.origin.x),
            Some(run) => caret(run.origin.x + run.advance),
            None => caret(line.rect.x),
        }
    }

    /// The link under `point`.
    pub fn link_at(&self, point: Point) -> Option<usize> {
        self.links
            .iter()
            .find(|(rect, _)| rect.contains(point))
            .map(|(_, link)| *link)
    }
}

/// The x of the caret before byte `offset` within `run`, relative to its
/// origin (an offset inside a cluster counts as the cluster's start).
fn run_x(run: &GlyphRun, offset: usize) -> f32 {
    // The glyph of the first cluster at or after the offset.
    let glyph = run
        .glyphs
        .iter()
        .filter(|g| g.cluster as usize >= offset)
        .min_by_key(|g| g.cluster);
    match (run.direction, glyph) {
        (Direction::Ltr, Some(g)) => run
            .glyphs
            .iter()
            .filter(|o| o.cluster == g.cluster)
            .map(|o| o.x)
            .fold(f32::INFINITY, f32::min),
        (Direction::Ltr, None) => run.advance,
        (Direction::Rtl, Some(g)) => run
            .glyphs
            .iter()
            .filter(|o| o.cluster == g.cluster)
            .map(|o| o.x + o.advance)
            .fold(f32::NEG_INFINITY, f32::max),
        (Direction::Rtl, None) => 0.0,
    }
}

/// The right edge of a line's ink advance (its line box start when empty).
fn line_end_x(layout: &TextLayout, line: &TextLine) -> f32 {
    layout.runs[line.runs.clone()]
        .iter()
        .map(|r| r.origin.x + r.advance)
        .fold(line.rect.x, f32::max)
}

/// The smallest cluster after `cluster` in a run, else the run's end.
fn next_cluster(run: &GlyphRun, cluster: usize) -> usize {
    run.glyphs
        .iter()
        .map(|g| g.cluster as usize)
        .filter(|&c| c > cluster)
        .min()
        .unwrap_or(run.text_range.end)
}

/// The character style of a byte (from rich text spans).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
struct SpanKey {
    bold: bool,
    italic: bool,
    underline: bool,
    link: Option<usize>,
}

/// A glyph of a shaped item: offsets relative to its pen position.
#[derive(Clone, Copy, Debug)]
struct ItemGlyph {
    id: u32,
    cluster: usize,
    dx: f32,
    dy: f32,
    advance: f32,
}

/// Text of one bidi level, face and character style, shaped.
struct Item {
    range: Range<usize>,
    font: Font,
    rtl: bool,
    span: SpanKey,
    glyphs: Vec<ItemGlyph>,
    metrics: FontMetrics,
}

/// A paragraph (text between `\n`s), itemised and shaped.
struct Para {
    range: Range<usize>,
    rtl: bool,
    /// Bidi level per byte (relative to `range.start`).
    levels: Vec<Level>,
    items: Vec<Item>,
    /// Prefix sums of advances per byte (`len + 1` entries).
    prefix: Vec<f32>,
    /// Grapheme boundaries (absolute, with both ends).
    graphemes: Vec<usize>,
    metrics: FontMetrics,
}

impl Para {
    fn width(&self, range: Range<usize>) -> f32 {
        let s = range.start - self.range.start;
        let e = range.end - self.range.start;
        self.prefix[e] - self.prefix[s]
    }
}

/// Where an ellipsis goes in a line.
#[derive(Clone, Debug)]
struct Ellipsis {
    /// Index into `LineSpec::shown` before which it stands.
    index: usize,
    /// The hidden text.
    hidden: Range<usize>,
    /// The byte whose style and font it takes.
    style_at: usize,
}

/// A line before placement.
#[derive(Clone, Debug)]
struct LineSpec {
    para: usize,
    range: Range<usize>,
    /// Shown text, logical order, trailing white space removed.
    shown: Vec<Range<usize>>,
    ellipsis: Option<Ellipsis>,
    last_in_para: bool,
}

const ELLIPSIS: &str = "\u{2026}";

struct Layouter<'a> {
    db: &'a FontDb,
    shaper: &'a mut Shaper,
    text: &'a RichText,
    style: &'a TextStyle,
    paragraph: &'a ParagraphStyle,
    primary: HashMap<SpanKey, Option<FaceId>>,
    fallback: HashMap<(char, SpanKey), Option<FaceId>>,
    coverage: HashMap<(FaceId, char), bool>,
}

fn is_ignorable(c: char) -> bool {
    // Controls, joiners, variation selectors and marks shaped with the base.
    c.is_control()
        || matches!(c, '\u{200b}'..='\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2060}'..='\u{2064}' | '\u{fe00}'..='\u{fe0f}' | '\u{feff}')
        || ('\u{e0100}'..='\u{e01ef}').contains(&c)
}

impl Layouter<'_> {
    fn query(&self, span: SpanKey) -> FontQuery {
        FontQuery {
            families: self.style.families.clone(),
            weight: if span.bold {
                self.style.weight.max(Weight::BOLD)
            } else {
                self.style.weight
            },
            width: self.style.width,
            style: if span.italic {
                Style::Italic
            } else {
                self.style.style
            },
        }
    }

    fn primary(&mut self, span: SpanKey) -> Option<FaceId> {
        if let Some(face) = self.primary.get(&span) {
            return *face;
        }
        let face = self.db.query(&self.query(span));
        self.primary.insert(span, face);
        face
    }

    fn fallback(&mut self, c: char, span: SpanKey) -> Option<FaceId> {
        if let Some(face) = self.fallback.get(&(c, span)) {
            return *face;
        }
        let face = self.db.fallback(c, &self.query(span));
        self.fallback.insert((c, span), face);
        face
    }

    /// The face for a grapheme: the primary face if it has every visible
    /// character, else the fallback for the first missing one.
    fn face_for(
        &mut self,
        grapheme: &str,
        span: SpanKey,
        previous: Option<FaceId>,
    ) -> Option<FaceId> {
        let primary = self.primary(span)?;
        let visible: Vec<char> = grapheme.chars().filter(|c| !is_ignorable(*c)).collect();
        if visible.is_empty() || visible.iter().all(|c| c.is_whitespace()) {
            // Spaces and controls stay with the text around them.
            if let Some(prev) = previous
                && visible.iter().all(|c| self.has_char(prev, *c))
            {
                return Some(prev);
            }
            return Some(primary);
        }
        if visible.iter().all(|c| self.has_char(primary, *c)) {
            return Some(primary);
        }
        if let Some(prev) = previous.filter(|p| *p != primary)
            && visible.iter().all(|c| self.has_char(prev, *c))
        {
            return Some(prev);
        }
        let missing = visible
            .iter()
            .copied()
            .find(|c| !self.has_char(primary, *c))
            .unwrap_or(visible[0]);
        Some(self.fallback(missing, span).unwrap_or(primary))
    }

    /// Whether a face has a character, cached for the layout.
    fn has_char(&mut self, face: FaceId, c: char) -> bool {
        if let Some(has) = self.coverage.get(&(face, c)) {
            return *has;
        }
        let has = self.db.has_char(face, c);
        self.coverage.insert((face, c), has);
        has
    }

    fn span_at(&self, byte: usize) -> SpanKey {
        self.text
            .spans
            .iter()
            .find(|s| s.range.contains(&byte))
            .map(|s| SpanKey {
                bold: s.bold,
                italic: s.italic,
                underline: s.underline,
                link: s.link,
            })
            .unwrap_or_default()
    }

    /// The font of a face with the style's variations and features; the
    /// query's weight, width and slant set the `wght`, `wdth` and `ital`
    /// axes of variable faces unless the style sets them.
    fn font(&self, face: FaceId, span: SpanKey) -> Font {
        let mut variations = self.style.variations.clone();
        let q = self.query(span);
        if let Some(info) = self.db.face(face) {
            let mut auto = |tag: &[u8; 4], value: f32| {
                if let Some(axis) = info.axes.iter().find(|a| &a.tag.0 == tag)
                    && !variations.iter().any(|v| &v.tag.0 == tag)
                {
                    variations.push(Variation {
                        tag: Tag::new(tag),
                        value: value.clamp(axis.min, axis.max),
                    });
                }
            };
            auto(b"wght", f32::from(q.weight.0));
            auto(b"wdth", f32::from(q.width.0));
            if q.style != Style::Normal {
                auto(b"ital", 1.0);
            }
        }
        Font {
            face,
            size: self.style.size,
            variations,
            features: self.style.features.clone(),
        }
    }

    fn shape_item(&mut self, range: Range<usize>, face: FaceId, rtl: bool, span: SpanKey) -> Item {
        let font = self.font(face, span);
        let text = &self.text.text[range.clone()];
        let direction = if rtl { Direction::Rtl } else { Direction::Ltr };
        let run = self
            .shaper
            .shape(self.db, &font, text, direction, None, None);
        let mut glyphs = Vec::with_capacity(run.glyphs.len());
        let mut pen = 0.0f32;
        let mut seen_clusters: Vec<u32> = Vec::new();
        for g in &run.glyphs {
            let cluster = range.start + g.cluster as usize;
            let mut advance = g.advance;
            if !seen_clusters.contains(&g.cluster) {
                seen_clusters.push(g.cluster);
                advance += self.style.letter_spacing;
                if self.style.word_spacing != 0.0
                    && self.text.text[cluster..]
                        .chars()
                        .next()
                        .is_some_and(|c| c == ' ' || c == '\u{a0}' || c == '\u{3000}')
                {
                    advance += self.style.word_spacing;
                }
            }
            glyphs.push(ItemGlyph {
                id: g.id,
                cluster,
                dx: g.x - pen,
                dy: g.y,
                advance,
            });
            pen += g.advance;
        }
        Item {
            range,
            font,
            rtl,
            span,
            glyphs,
            metrics: run.metrics,
        }
    }

    fn paragraph(&mut self, range: Range<usize>) -> Para {
        let text = &self.text.text[range.clone()];
        let default_level = self.paragraph.direction.map(|d| match d {
            Direction::Ltr => Level::ltr(),
            Direction::Rtl => Level::rtl(),
        });
        let (levels, rtl) = if text.is_empty() {
            (Vec::new(), default_level.is_some_and(|l| l.is_rtl()))
        } else {
            let info = BidiInfo::new(text, default_level);
            let rtl = info
                .paragraphs
                .first()
                .map(|p| p.level.is_rtl())
                .unwrap_or(false);
            (info.levels.clone(), rtl)
        };
        let mut graphemes: Vec<usize> = text
            .grapheme_indices(true)
            .map(|(i, _)| range.start + i)
            .collect();
        graphemes.push(range.end);

        // Itemise by level, character style and face.
        let mut items = Vec::new();
        let mut current: Option<(usize, FaceId, bool, SpanKey)> = None;
        let mut previous_face = None;
        for w in graphemes.windows(2) {
            let (s, e) = (w[0], w[1]);
            let span = self.span_at(s);
            let rtl_g = levels[s - range.start].is_rtl();
            let Some(face) = self.face_for(&self.text.text[s..e], span, previous_face) else {
                continue;
            };
            previous_face = Some(face);
            match current {
                Some((_, f, r, sp)) if f == face && r == rtl_g && sp == span => {}
                Some((start, f, r, sp)) => {
                    items.push(self.shape_item(start..s, f, r, sp));
                    current = Some((s, face, rtl_g, span));
                }
                None => current = Some((s, face, rtl_g, span)),
            }
        }
        if let Some((start, f, r, sp)) = current {
            items.push(self.shape_item(start..range.end, f, r, sp));
        }

        let mut advance = vec![0.0f32; range.len()];
        for item in &items {
            for g in &item.glyphs {
                advance[g.cluster - range.start] += g.advance;
            }
        }
        let mut prefix = Vec::with_capacity(range.len() + 1);
        let mut sum = 0.0;
        prefix.push(0.0);
        for a in advance {
            sum += a;
            prefix.push(sum);
        }
        let metrics = match self.primary(SpanKey::default()) {
            Some(face) => {
                let font = self.font(face, SpanKey::default());
                self.shaper.metrics(self.db, &font)
            }
            None => FontMetrics {
                ascent: self.style.size * 0.8,
                descent: self.style.size * 0.2,
                ..FontMetrics::default()
            },
        };
        Para {
            range,
            rtl,
            levels,
            items,
            prefix,
            graphemes,
            metrics,
        }
    }

    /// The end of `range` without trailing white space.
    fn trim_end(&self, range: Range<usize>) -> usize {
        let t = &self.text.text[range.clone()];
        range.start + t.trim_end().len()
    }

    fn fits(&self, para: &Para, start: usize, end: usize, max: f32) -> bool {
        let end = self.trim_end(start..end);
        para.width(start..end) + self.overhang_before(para, start, end) <= max + 0.001
    }

    /// The overhang (`shape::right_overhang`) of the glyph of the last
    /// character before `end` (not before `start`): Qt breaks a line so that
    /// its natural width, the overhang included, fits.
    fn overhang_before(&self, para: &Para, start: usize, end: usize) -> f32 {
        if end <= start {
            return 0.0;
        }
        let last = end - 1;
        para.items
            .iter()
            .find(|it| it.range.contains(&last))
            .and_then(|it| {
                it.glyphs
                    .iter()
                    .filter(|g| g.cluster >= start && g.cluster <= last)
                    .max_by_key(|g| g.cluster)
                    .map(|g| right_overhang(self.db, &it.font, g.id))
            })
            .unwrap_or(0.0)
    }

    /// Breaks a paragraph into line ranges.
    fn break_lines(&self, para: &Para) -> Vec<Range<usize>> {
        let len = para.range.len();
        if len == 0 {
            return vec![para.range.clone()];
        }
        let text = &self.text.text[para.range.clone()];
        let mut allowed = Vec::new();
        let mut hard = Vec::new();
        for (i, op) in unicode_linebreak::linebreaks(text) {
            let abs = para.range.start + i;
            match op {
                BreakOpportunity::Mandatory if i < len => hard.push(abs),
                _ => allowed.push(abs),
            }
        }
        let wrap_width = match self.paragraph.wrap {
            Wrap::NoWrap => None,
            _ => self.paragraph.max_width,
        };
        let mut lines = Vec::new();
        let mut start = para.range.start;
        while start < para.range.end {
            let limit = hard
                .iter()
                .copied()
                .find(|&h| h > start)
                .unwrap_or(para.range.end);
            let Some(max) = wrap_width else {
                lines.push(start..limit);
                start = limit;
                continue;
            };
            if self.fits(para, start, limit, max) {
                lines.push(start..limit);
                start = limit;
                continue;
            }
            let graphemes = || {
                para.graphemes
                    .iter()
                    .copied()
                    .filter(|&g| g > start && g <= limit)
            };
            let words = || {
                allowed
                    .iter()
                    .copied()
                    .chain(hard.iter().copied())
                    .filter(|&b| b > start && b <= limit)
            };
            let farthest = |candidates: &mut dyn Iterator<Item = usize>| -> Option<usize> {
                let mut best = None;
                for b in candidates {
                    if self.fits(para, start, b, max) {
                        best = Some(b);
                    } else {
                        break;
                    }
                }
                best
            };
            let end = match self.paragraph.wrap {
                Wrap::Anywhere => farthest(&mut graphemes()).or_else(|| graphemes().next()),
                Wrap::Word => {
                    let mut w: Vec<usize> = words().collect();
                    w.sort_unstable();
                    farthest(&mut w.iter().copied()).or_else(|| w.first().copied())
                }
                _ => {
                    let mut w: Vec<usize> = words().collect();
                    w.sort_unstable();
                    farthest(&mut w.iter().copied())
                        .or_else(|| farthest(&mut graphemes()))
                        .or_else(|| graphemes().next())
                }
            }
            .unwrap_or(limit);
            lines.push(start..end);
            start = end;
        }
        lines
    }

    fn line_spec(&self, para_index: usize, range: Range<usize>, last: bool) -> LineSpec {
        let end = self.trim_end(range.clone());
        LineSpec {
            para: para_index,
            range: range.clone(),
            shown: std::iter::once(range.start..end).collect(),
            ellipsis: None,
            last_in_para: last,
        }
    }

    /// The largest grapheme boundary `b` in `start..=end` with
    /// `width(start..b) <= budget`.
    fn cut_end(&self, para: &Para, start: usize, end: usize, budget: f32) -> usize {
        let mut best = start;
        for &b in para.graphemes.iter().filter(|&&b| b > start && b <= end) {
            if para.width(start..self.trim_end(start..b)) <= budget + 0.001 {
                best = b;
            } else {
                break;
            }
        }
        self.trim_end(start..best)
    }

    /// The smallest grapheme boundary `b` in `start..=end` with
    /// `width(b..end) <= budget`.
    fn cut_start(&self, para: &Para, start: usize, end: usize, budget: f32) -> usize {
        let mut best = end;
        for &b in para
            .graphemes
            .iter()
            .rev()
            .filter(|&&b| b >= start && b < end)
        {
            if para.width(b..end) <= budget + 0.001 {
                best = b;
            } else {
                break;
            }
        }
        // Leading white space of the kept part is not shown.
        let kept = &self.text.text[best..end];
        best + (kept.len() - kept.trim_start().len())
    }

    fn ellipsis_width(&mut self, at: usize) -> f32 {
        self.ellipsis_item(at, false)
            .glyphs
            .iter()
            .map(|g| g.advance)
            .sum()
    }

    /// The shaped ellipsis in the font and style of the byte `at`.
    fn ellipsis_item(&mut self, at: usize, rtl: bool) -> Item {
        let span = self.span_at(at);
        let face = self
            .primary(span)
            .filter(|f| self.db.has_char(*f, '\u{2026}'))
            .or_else(|| self.fallback('\u{2026}', span))
            .or_else(|| self.primary(span));
        let Some(face) = face else {
            return Item {
                range: at..at,
                font: Font {
                    face: FaceId(0),
                    size: self.style.size,
                    variations: Vec::new(),
                    features: Vec::new(),
                },
                rtl,
                span,
                glyphs: Vec::new(),
                metrics: FontMetrics::default(),
            };
        };
        let font = self.font(face, span);
        let direction = if rtl { Direction::Rtl } else { Direction::Ltr };
        let run = self
            .shaper
            .shape(self.db, &font, ELLIPSIS, direction, None, None);
        let mut pen = 0.0;
        let glyphs = run
            .glyphs
            .iter()
            .map(|g| {
                let ig = ItemGlyph {
                    id: g.id,
                    cluster: at,
                    dx: g.x - pen,
                    dy: g.y,
                    advance: g.advance,
                };
                pen += g.advance;
                ig
            })
            .collect();
        Item {
            range: at..at,
            font,
            rtl,
            span,
            glyphs,
            metrics: run.metrics,
        }
    }

    /// Elides a line to `budget` in `mode`, the hidden text running to
    /// `text_end` (the paragraph end for the last line kept by
    /// `max_lines`).
    fn elide(
        &mut self,
        spec: &mut LineSpec,
        para: &Para,
        mode: Elide,
        text_end: usize,
        budget: f32,
    ) {
        let start = spec.range.start;
        let end = self.trim_end(start..text_end);
        match mode {
            Elide::None => {}
            Elide::End => {
                let style_at = end.saturating_sub(1).max(start);
                let ell = self.ellipsis_width(char_start(&self.text.text, style_at));
                let cut = self.cut_end(para, start, end, budget - ell);
                spec.shown = std::iter::once(start..cut).collect();
                spec.ellipsis = Some(Ellipsis {
                    index: 1,
                    hidden: cut..text_end,
                    style_at: char_start(&self.text.text, cut.saturating_sub(1).max(start)),
                });
            }
            Elide::Start => {
                let ell = self.ellipsis_width(start);
                let cut = self.cut_start(para, start, end, budget - ell);
                spec.shown = std::iter::once(cut..end).collect();
                spec.ellipsis = Some(Ellipsis {
                    index: 0,
                    hidden: start..cut,
                    style_at: cut.min(end),
                });
            }
            Elide::Middle => {
                let ell = self.ellipsis_width(start);
                let available = budget - ell;
                let a = self.cut_end(para, start, end, available / 2.0);
                let left = para.width(start..a);
                let b = self.cut_start(para, a, end, available - left);
                spec.shown = vec![start..a, b..end];
                spec.ellipsis = Some(Ellipsis {
                    index: 1,
                    hidden: a..b,
                    style_at: char_start(&self.text.text, a.saturating_sub(1).max(start)),
                });
            }
        }
        spec.shown.retain(|r| !r.is_empty());
        if let Some(e) = &mut spec.ellipsis {
            e.index = e.index.min(spec.shown.len());
        }
    }
}

/// The start of the character containing byte `i`.
fn char_start(text: &str, mut i: usize) -> usize {
    i = i.min(text.len());
    while !text.is_char_boundary(i) {
        i -= 1;
    }
    i
}

/// Runs of equal level within `range`, reordered visually (UAX #9 L2).
fn visual_runs(para: &Para, text: &str, range: Range<usize>) -> Vec<(Range<usize>, Level)> {
    let mut runs: Vec<(Range<usize>, Level)> = Vec::new();
    for (i, _) in text[range.clone()].char_indices() {
        let abs = range.start + i;
        let level = para.levels[abs - para.range.start];
        match runs.last_mut() {
            Some((r, l)) if *l == level => {
                r.end = abs + text[abs..].chars().next().map_or(1, char::len_utf8)
            }
            _ => runs.push((
                abs..abs + text[abs..].chars().next().map_or(1, char::len_utf8),
                level,
            )),
        }
    }
    if runs.is_empty() {
        return runs;
    }
    let max = runs.iter().map(|(_, l)| l.number()).max().unwrap_or(0);
    let min_odd = runs
        .iter()
        .map(|(_, l)| l.number())
        .filter(|n| n % 2 == 1)
        .min();
    if let Some(min_odd) = min_odd {
        let mut level = max;
        while level >= min_odd {
            let mut i = 0;
            while i < runs.len() {
                if runs[i].1.number() >= level {
                    let j = runs[i..]
                        .iter()
                        .position(|(_, l)| l.number() < level)
                        .map_or(runs.len(), |p| i + p);
                    runs[i..j].reverse();
                    i = j;
                } else {
                    i += 1;
                }
            }
            if level == 0 {
                break;
            }
            level -= 1;
        }
    }
    runs
}

/// A run being placed: glyphs with offsets, and its item.
struct Piece<'a> {
    item: &'a Item,
    glyphs: Vec<ItemGlyph>,
    range: Range<usize>,
}

/// Lays out rich text: paragraphs at `\n`, bidi runs, font fallback per
/// character, shaping, line breaking by `paragraph.wrap`, eliding,
/// alignment and line height.
pub fn layout(
    db: &FontDb,
    shaper: &mut Shaper,
    text: &RichText,
    style: &TextStyle,
    paragraph: &ParagraphStyle,
) -> TextLayout {
    let mut l = Layouter {
        db,
        shaper,
        text,
        style,
        paragraph,
        primary: HashMap::new(),
        fallback: HashMap::new(),
        coverage: HashMap::new(),
    };
    let src = &text.text;

    // Paragraphs at '\n' (a '\r' before it belongs to the break).
    let mut paras = Vec::new();
    let mut start = 0;
    for (i, c) in src.char_indices() {
        if c == '\n' {
            let end = if src[..i].ends_with('\r') { i - 1 } else { i };
            paras.push(start..end);
            start = i + 1;
        }
    }
    paras.push(start..src.len());
    let paras: Vec<Para> = paras.into_iter().map(|r| l.paragraph(r)).collect();

    // Lines.
    let mut specs: Vec<LineSpec> = Vec::new();
    for (pi, para) in paras.iter().enumerate() {
        let ranges = l.break_lines(para);
        let n = ranges.len();
        for (i, r) in ranges.into_iter().enumerate() {
            specs.push(l.line_spec(pi, r, i + 1 == n));
        }
    }
    let mut truncated = false;
    if let Some(max_lines) = paragraph.max_lines {
        let max_lines = (max_lines as usize).max(1);
        if specs.len() > max_lines {
            truncated = true;
            specs.truncate(max_lines);
            let last = specs.last_mut().expect("at least one line");
            last.last_in_para = true;
            if paragraph.elide != Elide::None {
                let para = &paras[last.para];
                let budget = paragraph.max_width.unwrap_or(f32::INFINITY);
                let mut spec = last.clone();
                // Qt elides only at the end of a multi-line text.
                l.elide(&mut spec, para, Elide::End, para.range.end, budget);
                // The hidden text runs to the end of the whole text.
                if let Some(e) = &mut spec.ellipsis {
                    e.hidden.end = src.len();
                }
                *specs.last_mut().expect("at least one line") = spec;
            }
        }
    }
    if paragraph.elide != Elide::None
        && let Some(max) = paragraph.max_width
    {
        let single = specs.len() == 1;
        for spec in specs.iter_mut() {
            if spec.ellipsis.is_some() {
                continue;
            }
            let para = &paras[spec.para];
            let width: f32 = spec.shown.iter().map(|r| para.width(r.clone())).sum();
            if width > max + 0.001 {
                let mode = if single { paragraph.elide } else { Elide::End };
                let end = spec.range.end;
                l.elide(spec, para, mode, end, max);
                truncated = true;
            }
        }
    }

    // Placement.
    let mut ellipses: Vec<Option<Item>> = Vec::with_capacity(specs.len());
    for spec in &specs {
        ellipses.push(spec.ellipsis.as_ref().map(|e| {
            let rtl = paras[spec.para].rtl;
            l.ellipsis_item(e.style_at, rtl)
        }));
    }
    let mut out = TextLayout {
        truncated,
        ..TextLayout::default()
    };
    struct Placed {
        pieces_start: usize,
        width: f32,
        ascent: f32,
        descent: f32,
    }
    // First pass: collect pieces per line in visual order and measure.
    let mut line_pieces: Vec<Vec<Piece<'_>>> = Vec::with_capacity(specs.len());
    let mut placed: Vec<Placed> = Vec::with_capacity(specs.len());
    for (spec, ellipsis) in specs.iter().zip(&ellipses) {
        let para = &paras[spec.para];
        let mut groups: Vec<Vec<Piece<'_>>> = Vec::new();
        for shown in &spec.shown {
            let mut pieces = Vec::new();
            for (run, level) in visual_runs(para, src, shown.clone()) {
                let mut in_run: Vec<Piece<'_>> = para
                    .items
                    .iter()
                    .filter(|it| it.range.start < run.end && run.start < it.range.end)
                    .map(|it| Piece {
                        item: it,
                        glyphs: it
                            .glyphs
                            .iter()
                            .copied()
                            .filter(|g| run.contains(&g.cluster))
                            .collect(),
                        range: it.range.start.max(run.start)..it.range.end.min(run.end),
                    })
                    .filter(|p| !p.glyphs.is_empty())
                    .collect();
                if level.is_rtl() {
                    in_run.reverse();
                }
                pieces.extend(in_run);
            }
            groups.push(pieces);
        }
        if let (Some(e), Some(item)) = (&spec.ellipsis, ellipsis) {
            let piece = Piece {
                item,
                glyphs: item.glyphs.clone(),
                range: e.hidden.clone(),
            };
            groups.insert(e.index.min(groups.len()), vec![piece]);
        }
        if para.rtl {
            groups.reverse();
        }
        let pieces: Vec<Piece<'_>> = groups.into_iter().flatten().collect();
        // Qt's natural line width: the advances plus the overhang of the line's last (rightmost) glyph
        // (`shape::right_overhang`); it counts for the implicit width and for the alignment alike.
        let overhang = pieces
            .last()
            .and_then(|p| p.glyphs.last().map(|g| (p, g)))
            .map_or(0.0, |(p, g)| right_overhang(l.db, &p.item.font, g.id));
        let width: f32 = pieces
            .iter()
            .map(|p| p.glyphs.iter().map(|g| g.advance).sum::<f32>())
            .sum::<f32>()
            + overhang;
        let (mut ascent, mut descent) = (para.metrics.ascent, para.metrics.descent);
        if !pieces.is_empty() {
            ascent = pieces
                .iter()
                .map(|p| p.item.metrics.ascent)
                .fold(0.0, f32::max);
            descent = pieces
                .iter()
                .map(|p| p.item.metrics.descent)
                .fold(0.0, f32::max);
        }
        placed.push(Placed {
            pieces_start: 0,
            width,
            ascent,
            descent,
        });
        line_pieces.push(pieces);
    }
    let natural = placed.iter().map(|p| p.width).fold(0.0, f32::max);
    let box_width = paragraph.max_width.unwrap_or(natural);
    let mut y = 0.0f32;
    for (i, (spec, pieces)) in specs.iter().zip(line_pieces).enumerate() {
        let para = &paras[spec.para];
        let p = &mut placed[i];
        p.pieces_start = out.runs.len();
        let (height, baseline) = match paragraph.line_height {
            // Qt's line metrics (observed with Qt 6 and FreeType): ascent and descent in 26.6 fixed point, truncated
            // to 1/64 px, and a line `ceil(ascent + descent)` high with its baseline `ascent` below its top
            // (`QTextLine::height()`); a factor other than 1 splits the extra room above and below.
            LineHeight::Proportional(f) => {
                let ascent = qt_fixed(p.ascent);
                let line = (ascent + qt_fixed(p.descent)).ceil();
                let height = line * f.max(0.0);
                (height, y + ascent + (height - line) / 2.0)
            }
            LineHeight::Fixed(h) => {
                let height = h.max(0.0);
                (
                    height,
                    y + p.ascent + (height - (p.ascent + p.descent)) / 2.0,
                )
            }
        };
        let justify =
            paragraph.align == Align::Justify && !spec.last_in_para && spec.ellipsis.is_none();
        let align = match (paragraph.align, para.rtl) {
            (Align::Start | Align::Justify, false) | (Align::End, true) | (Align::Left, _) => 0.0,
            (Align::Start | Align::Justify, true) | (Align::End, false) | (Align::Right, _) => 1.0,
            (Align::Center, _) => 0.5,
        };
        let mut extra_per_space = 0.0;
        let mut line_width = p.width;
        if justify && box_width > p.width {
            let spaces = pieces
                .iter()
                .flat_map(|pc| pc.glyphs.iter())
                .filter(|g| is_space_at(src, g.cluster))
                .count();
            if spaces > 0 {
                extra_per_space = (box_width - p.width) / spaces as f32;
                line_width = box_width;
            }
        }
        let x0 = (box_width - line_width) * align;
        let mut pen = x0;
        for piece in pieces {
            let mut glyphs = Vec::with_capacity(piece.glyphs.len());
            let mut local = 0.0f32;
            for g in &piece.glyphs {
                let mut advance = g.advance;
                if extra_per_space != 0.0 && is_space_at(src, g.cluster) {
                    advance += extra_per_space;
                }
                glyphs.push(Glyph {
                    id: g.id,
                    cluster: g.cluster as u32,
                    x: local + g.dx,
                    y: g.dy,
                    advance,
                });
                local += advance;
            }
            let run_style = RunStyle {
                underline: style.underline || piece.item.span.underline,
                strikeout: style.strikeout,
                link: piece.item.span.link,
            };
            let m = piece.item.metrics;
            if run_style.underline {
                out.decorations.push(Rect::new(
                    pen,
                    baseline + m.underline_offset,
                    local,
                    m.underline_thickness,
                ));
            }
            if run_style.strikeout {
                out.decorations.push(Rect::new(
                    pen,
                    baseline - m.strikeout_offset,
                    local,
                    m.strikeout_thickness,
                ));
            }
            if let Some(link) = run_style.link {
                out.links.push((Rect::new(pen, y, local, height), link));
            }
            out.runs.push(GlyphRun {
                font: piece.item.font.clone(),
                glyphs,
                origin: Point::new(pen, baseline),
                advance: local,
                metrics: m,
                text_range: piece.range.clone(),
                direction: if piece.item.rtl {
                    Direction::Rtl
                } else {
                    Direction::Ltr
                },
                style: run_style,
            });
            pen += local;
        }
        out.lines.push(TextLine {
            text_range: spec.range.clone(),
            runs: p.pieces_start..out.runs.len(),
            rect: Rect::new(x0, y, line_width, height),
            baseline,
        });
        y += height;
    }
    out.size = Size::new(
        natural.max(placed.iter().map(|p| p.width).fold(0.0, f32::max)),
        y,
    );
    out
}

/// A metric as Qt's 26.6 fixed point holds it: truncated to 1/64 px.
fn qt_fixed(value: f32) -> f32 {
    (value * 64.0).floor() / 64.0
}

fn is_space_at(text: &str, byte: usize) -> bool {
    text[byte..]
        .chars()
        .next()
        .is_some_and(|c| c == ' ' || c == '\u{a0}' || c == '\u{3000}')
}
