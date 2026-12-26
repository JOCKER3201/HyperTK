//! HyperTK, no upstream counterpart: `Text`. Group A (tk-items).
//!
//! Layout through `hypertk_text::layout` with the thread's font database
//! (`elements::font_db`). Sizes follow QML:
//! - `implicit_width` is the natural width of the text on one line per
//!   paragraph (no wrapping, no eliding), plus the padding; a line's
//!   natural width is Qt's: the advances plus the last glyph's overhang
//!   (`hypertk_text::layout`, docs/API.md section 8);
//! - the layout that is drawn uses `max_width = width − padding` when
//!   `wrap_mode` is not `NoWrap` or `elide` is not `None` and the width was
//!   assigned or bound (not the default binding to the implicit width);
//! - `implicit_height` is that layout's height plus the padding (so it
//!   depends on `width`, never the other way round: no binding loop).
//!
//! `StyledText` parses the notification subset with
//! `hypertk_text::parse_markup` (`b`, `i`, `u`, `a href`, `img`, entities);
//! links get `link_color` and underline; a tap (mouse, touch or stylus) on
//! a link emits `link_activated` with its href (the element attaches a
//! `TapHandler` to itself while it has links). `AutoText` is `StyledText`
//! when the text contains `<` followed by an ASCII letter, `/` or `!`,
//! else `PlainText`.
//!
//! The vertical alignment places the layout in the item's height. A
//! text's content is one `TextNode` per layout (glyph runs, colour,
//! decorations); colour changes update it without a new layout. Styled
//! text with links has a second `TextNode` for the link runs (in
//! `link_color`), and while it has links the item contains only the
//! points over a link (Qt's `Text` accepts presses only on links), so
//! taps elsewhere reach the items below.
//!
//! The horizontal alignment needs a box: with the width assigned or bound,
//! the layout's box is `width − padding` (also without wrapping); with the
//! default width it is the widest line.

use std::any::Any;
use std::cell::{Cell, RefCell};
use std::rc::Rc;

use hypertk_core::geom::{Color, Insets, Point, Rect};
use hypertk_scene::{NodeId, NodeKind, TextNode};
use hypertk_text::{
    Align, Elide, Family, Feature, GlyphRun, LineHeight, ParagraphStyle, RichText, Style,
    TextLayout, TextStyle, Variation, Weight, Width, Wrap, parse_markup,
};

use crate::handlers::TapHandler;
use crate::item::{Item, ItemContent, SyncContext};
use crate::reactive::{Memo, Prop, Signal};

/// How `Text::text` is read (QML `textFormat`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum TextFormat {
    /// As is.
    #[default]
    PlainText,
    /// The markup subset of notifications.
    StyledText,
    /// `StyledText` when it looks like markup (see the module
    /// documentation).
    AutoText,
}

/// Horizontal alignment (QML `horizontalAlignment`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum HAlign {
    /// The paragraph direction's start (QML's implicit alignment).
    #[default]
    Start,
    /// Left.
    Left,
    /// Right.
    Right,
    /// Centre (`AlignHCenter`).
    Center,
    /// Justified.
    Justify,
}

/// Vertical alignment (QML `verticalAlignment`).
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug, Default)]
pub enum VAlign {
    /// Top.
    #[default]
    Top,
    /// Centre (`AlignVCenter`).
    Center,
    /// Bottom.
    Bottom,
}

/// The props of a [`Text`].
pub struct TextData {
    /// The item.
    pub item: Item,
    /// The text.
    pub text: Prop<String>,
    /// How the text is read.
    pub text_format: Prop<TextFormat>,
    /// Colour (default black).
    pub color: Prop<Color>,
    /// Colour of links in styled text (default `#0000ff`).
    pub link_color: Prop<Color>,
    /// Font families in order of preference (default `[SansSerif]`).
    pub font_families: Prop<Vec<Family>>,
    /// Pixel size (default 14).
    pub font_size: Prop<f32>,
    /// Weight (default normal).
    pub font_weight: Prop<Weight>,
    /// Italic.
    pub font_italic: Prop<bool>,
    /// Variable font axes (QML `font.variableAxes`).
    pub font_variations: Prop<Vec<Variation>>,
    /// OpenType features.
    pub font_features: Prop<Vec<Feature>>,
    /// Extra space between letters (px).
    pub letter_spacing: Prop<f32>,
    /// Extra space between words (px).
    pub word_spacing: Prop<f32>,
    /// Underline everything.
    pub underline: Prop<bool>,
    /// Strike everything out.
    pub strikeout: Prop<bool>,
    /// Horizontal alignment.
    pub horizontal_alignment: Prop<HAlign>,
    /// Vertical alignment.
    pub vertical_alignment: Prop<VAlign>,
    /// Wrapping (default `NoWrap`).
    pub wrap_mode: Prop<Wrap>,
    /// Eliding (default `None`).
    pub elide: Prop<Elide>,
    /// At most this many lines.
    pub maximum_line_count: Prop<Option<u32>>,
    /// Line height (QML `lineHeight` with `lineHeightMode`).
    pub line_height: Prop<LineHeight>,
    /// Padding (QML `leftPadding`, ...).
    pub padding: Prop<Insets>,
    /// A link was tapped (its href).
    pub link_activated: Signal<String>,
    /// The laid-out width (read-only; QML `contentWidth`).
    pub content_width: Memo<f32>,
    /// The laid-out height (read-only).
    pub content_height: Memo<f32>,
    /// The number of lines (read-only).
    pub line_count: Memo<usize>,
    /// Whether eliding or the line limit cut text (read-only).
    pub truncated: Memo<bool>,
    content: Rc<TextContent>,
}

element_handle! {
    /// Text (QML `Text`).
    Text => TextData
}

/// A shared layout compared by content (equal layouts propagate nothing).
#[derive(Clone)]
struct LayoutRef(Rc<TextLayout>);

impl PartialEq for LayoutRef {
    fn eq(&self, other: &Self) -> bool {
        Rc::ptr_eq(&self.0, &other.0) || *self.0 == *other.0
    }
}

/// Parsed text compared by content.
#[derive(Clone, PartialEq)]
struct RichRef(Rc<RichText>);

/// Whether `text` looks like markup (`AutoText`'s rule).
pub(crate) fn looks_like_markup(text: &str) -> bool {
    let bytes = text.as_bytes();
    bytes.windows(2).any(|pair| {
        pair[0] == b'<' && (pair[1].is_ascii_alphabetic() || pair[1] == b'/' || pair[1] == b'!')
    })
}

/// The text of `source` read as `format` (links underlined, as Qt's
/// styled text shows them).
fn rich_text(source: &str, format: TextFormat) -> RichText {
    let styled = match format {
        TextFormat::PlainText => false,
        TextFormat::StyledText => true,
        TextFormat::AutoText => looks_like_markup(source),
    };
    if !styled {
        return RichText::plain(source);
    }
    let mut rich = parse_markup(source);
    for span in &mut rich.spans {
        if span.link.is_some() {
            span.underline = true;
        }
    }
    rich
}

fn align(alignment: HAlign) -> Align {
    match alignment {
        HAlign::Start => Align::Start,
        HAlign::Left => Align::Left,
        HAlign::Right => Align::Right,
        HAlign::Center => Align::Center,
        HAlign::Justify => Align::Justify,
    }
}

/// The underline and strikeout rectangles of `runs` (as `hypertk_text`'s
/// layout computes them per run).
fn decorations(runs: &[GlyphRun]) -> Vec<Rect> {
    let mut out = Vec::new();
    for run in runs {
        let m = &run.metrics;
        if run.style.underline {
            out.push(Rect::new(
                run.origin.x,
                run.origin.y + m.underline_offset,
                run.advance,
                m.underline_thickness,
            ));
        }
        if run.style.strikeout {
            out.push(Rect::new(
                run.origin.x,
                run.origin.y - m.strikeout_offset,
                run.advance,
                m.strikeout_thickness,
            ));
        }
    }
    out
}

/// A text node kept in a content group.
#[derive(Default)]
pub(crate) struct TextSlot {
    node: Cell<Option<NodeId>>,
}

impl TextSlot {
    pub(crate) fn show(&self, cx: &mut SyncContext<'_>, parent: NodeId, node: Option<TextNode>) {
        let existing = self.node.get().filter(|id| cx.scene.contains(*id));
        match (node, existing) {
            (Some(node), Some(id)) => {
                let kind = NodeKind::Text(node);
                if *cx.scene.kind(id) != kind {
                    cx.scene.set_kind(id, kind);
                }
            }
            (Some(node), None) => {
                self.node
                    .set(Some(cx.scene.append(parent, NodeKind::Text(node))));
            }
            (None, Some(id)) => {
                cx.scene.remove(id);
                self.node.set(None);
            }
            (None, None) => self.node.set(None),
        }
    }

    pub(crate) fn forget(&self) {
        self.node.set(None);
    }
}

/// Runs split by link-ness, cached per layout.
struct SplitRuns {
    layout: Rc<TextLayout>,
    plain: Rc<[GlyphRun]>,
    plain_decorations: Vec<Rect>,
    links: Rc<[GlyphRun]>,
    link_decorations: Vec<Rect>,
}

/// The content of a [`Text`].
struct TextContent {
    drawn: Memo<LayoutRef>,
    rich: Memo<RichRef>,
    color: Prop<Color>,
    link_color: Prop<Color>,
    padding: Prop<Insets>,
    vertical_alignment: Prop<VAlign>,
    plain: TextSlot,
    links: TextSlot,
    split: RefCell<Option<SplitRuns>>,
}

impl TextContent {
    /// The layout's top-left in item coordinates (tracked).
    fn origin(&self, item: &Item, layout: &TextLayout) -> Point {
        let padding = self.padding.get();
        let inner = item.height.get() - padding.top - padding.bottom;
        let offset = match self.vertical_alignment.get() {
            VAlign::Top => 0.0,
            VAlign::Center => (inner - layout.size.height) / 2.0,
            VAlign::Bottom => inner - layout.size.height,
        };
        Point::new(padding.left, padding.top + offset)
    }

    fn split(&self, layout: &Rc<TextLayout>) {
        let fresh = self
            .split
            .borrow()
            .as_ref()
            .is_some_and(|split| Rc::ptr_eq(&split.layout, layout));
        if fresh {
            return;
        }
        let (links, plain): (Vec<GlyphRun>, Vec<GlyphRun>) = layout
            .runs
            .iter()
            .cloned()
            .partition(|run| run.style.link.is_some());
        *self.split.borrow_mut() = Some(SplitRuns {
            layout: layout.clone(),
            plain_decorations: decorations(&plain),
            link_decorations: decorations(&links),
            plain: plain.into(),
            links: links.into(),
        });
    }

    fn link_at(&self, item: &Item, point: Point) -> Option<String> {
        let layout = self.drawn.get_untracked().0;
        let origin = crate::reactive::untracked(|| self.origin(item, &layout));
        let index = layout.link_at(Point::new(point.x - origin.x, point.y - origin.y))?;
        self.rich.get_untracked().0.links.get(index).cloned()
    }
}

impl ItemContent for TextContent {
    fn sync(&self, item: &Item, cx: &mut SyncContext<'_>) {
        let layout = self.drawn.get().0;
        let origin = self.origin(item, &layout);
        self.split(&layout);
        let split = self.split.borrow();
        let Some(split) = split.as_ref() else {
            return;
        };
        let parent = cx.content;
        let plain = (!split.plain.is_empty()).then(|| TextNode {
            origin,
            runs: split.plain.clone(),
            color: self.color.get(),
            decorations: split.plain_decorations.clone(),
        });
        self.plain.show(cx, parent, plain);
        let links = (!split.links.is_empty()).then(|| TextNode {
            origin,
            runs: split.links.clone(),
            color: self.link_color.get(),
            decorations: split.link_decorations.clone(),
        });
        self.links.show(cx, parent, links);
    }

    fn detach_nodes(&self) {
        self.plain.forget();
        self.links.forget();
    }

    fn contains(&self, item: &Item, point: Point) -> Option<bool> {
        let has_links = !self.rich.get_untracked().0.links.is_empty();
        has_links.then(|| self.link_at(item, point).is_some())
    }

    fn semantics(&self, _item: &Item, out: &mut crate::semantics::Semantics) {
        out.role = hypertk_a11y::Role::Label;
        out.name = self.rich.get().0.text.clone();
    }

    fn baseline(&self, item: &Item) -> Option<f32> {
        let layout = self.drawn.get().0;
        let origin = self.origin(item, &layout);
        let first = layout.lines.first().map_or(0.0, |line| line.baseline);
        Some(origin.y + first)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

impl Text {
    /// An empty text.
    pub fn new() -> Text {
        crate::reactive::batch(|| {
            let data = {
                let item = Item::new();
                let text = Prop::new(String::new());
                let text_format = Prop::new(TextFormat::PlainText);
                let font_families = Prop::new(vec![Family::SansSerif]);
                let font_size = Prop::new(14.0f32);
                let font_weight = Prop::new(Weight::NORMAL);
                let font_italic = Prop::new(false);
                let font_variations: Prop<Vec<Variation>> = Prop::new(Vec::new());
                let font_features: Prop<Vec<Feature>> = Prop::new(Vec::new());
                let letter_spacing = Prop::new(0.0f32);
                let word_spacing = Prop::new(0.0f32);
                let underline = Prop::new(false);
                let strikeout = Prop::new(false);
                let horizontal_alignment = Prop::new(HAlign::Start);
                let vertical_alignment = Prop::new(VAlign::Top);
                let wrap_mode = Prop::new(Wrap::NoWrap);
                let elide = Prop::new(Elide::None);
                let maximum_line_count: Prop<Option<u32>> = Prop::new(None);
                let line_height = Prop::new(LineHeight::default());
                let padding = Prop::new(Insets::default());

                let rich = {
                    let (text, text_format) = (text.clone(), text_format.clone());
                    Memo::new(move || {
                        RichRef(Rc::new(
                            text.with(|source| rich_text(source, text_format.get())),
                        ))
                    })
                };
                let style = {
                    let font_families = font_families.clone();
                    let font_size = font_size.clone();
                    let font_weight = font_weight.clone();
                    let font_italic = font_italic.clone();
                    let font_variations = font_variations.clone();
                    let font_features = font_features.clone();
                    let letter_spacing = letter_spacing.clone();
                    let word_spacing = word_spacing.clone();
                    let underline = underline.clone();
                    let strikeout = strikeout.clone();
                    Memo::new(move || TextStyle {
                        families: font_families.get(),
                        size: font_size.get(),
                        weight: font_weight.get(),
                        width: Width::NORMAL,
                        style: if font_italic.get() {
                            Style::Italic
                        } else {
                            Style::Normal
                        },
                        letter_spacing: letter_spacing.get(),
                        word_spacing: word_spacing.get(),
                        variations: font_variations.get(),
                        features: font_features.get(),
                        underline: underline.get(),
                        strikeout: strikeout.get(),
                    })
                };
                let natural = {
                    let (rich, style, line_height) =
                        (rich.clone(), style.clone(), line_height.clone());
                    Memo::new(move || {
                        let paragraph = ParagraphStyle {
                            line_height: line_height.get(),
                            ..ParagraphStyle::default()
                        };
                        let layout = rich.with(|rich| {
                            style.with(|style| {
                                crate::elements::layout_text(&rich.0, style, &paragraph)
                            })
                        });
                        LayoutRef(Rc::new(layout))
                    })
                };
                let drawn = {
                    let natural = natural.clone();
                    let (rich, style) = (rich.clone(), style.clone());
                    let width = item.width.clone();
                    let padding = padding.clone();
                    let wrap_mode = wrap_mode.clone();
                    let elide = elide.clone();
                    let maximum_line_count = maximum_line_count.clone();
                    let horizontal_alignment = horizontal_alignment.clone();
                    let line_height = line_height.clone();
                    Memo::new(move || {
                        // Read the width in both cases: an assignment both
                        // changes it and clears the default binding.
                        let assigned = !width.has_default_binding();
                        let width = width.get();
                        let max_width = assigned.then(|| {
                            let padding = padding.get();
                            (width - padding.left - padding.right).max(0.0)
                        });
                        let paragraph = ParagraphStyle {
                            max_width,
                            wrap: wrap_mode.get(),
                            elide: elide.get(),
                            max_lines: maximum_line_count.get(),
                            align: align(horizontal_alignment.get()),
                            line_height: line_height.get(),
                            direction: None,
                        };
                        let simple = ParagraphStyle {
                            line_height: paragraph.line_height,
                            ..ParagraphStyle::default()
                        };
                        if paragraph == simple {
                            return natural.get();
                        }
                        let layout = rich.with(|rich| {
                            style.with(|style| {
                                crate::elements::layout_text(&rich.0, style, &paragraph)
                            })
                        });
                        LayoutRef(Rc::new(layout))
                    })
                };

                {
                    let (natural, insets) = (natural.clone(), padding.clone());
                    item.implicit_width.bind(move || {
                        let padding = insets.get();
                        natural.with(|layout| layout.0.size.width) + padding.left + padding.right
                    });
                    let (drawn, insets) = (drawn.clone(), padding.clone());
                    item.implicit_height.bind(move || {
                        let padding = insets.get();
                        drawn.with(|layout| layout.0.size.height) + padding.top + padding.bottom
                    });
                }
                let content_width = {
                    let drawn = drawn.clone();
                    Memo::new(move || drawn.with(|layout| layout.0.size.width))
                };
                let content_height = {
                    let drawn = drawn.clone();
                    Memo::new(move || drawn.with(|layout| layout.0.size.height))
                };
                let line_count = {
                    let drawn = drawn.clone();
                    Memo::new(move || drawn.with(|layout| layout.0.lines.len()))
                };
                let truncated = {
                    let drawn = drawn.clone();
                    Memo::new(move || drawn.with(|layout| layout.0.truncated))
                };
                let color = Prop::new(Color::BLACK);
                let link_color = Prop::new(Color::from_rgba8(0, 0, 0xff, 0xff));
                let content = Rc::new(TextContent {
                    drawn: drawn.clone(),
                    rich: rich.clone(),
                    color: color.clone(),
                    link_color: link_color.clone(),
                    padding: padding.clone(),
                    vertical_alignment: vertical_alignment.clone(),
                    plain: TextSlot::default(),
                    links: TextSlot::default(),
                    split: RefCell::new(None),
                });
                item.set_content(content.clone());

                // Links: a tap handler while the text has any.
                let link_activated: Signal<String> = Signal::new();
                let tap: RefCell<Option<TapHandler>> = RefCell::new(None);
                let item_weak = item.downgrade();
                let content_weak = Rc::downgrade(&content);
                let signal = link_activated.clone();
                let has_links = {
                    let rich = rich.clone();
                    move || rich.with(|rich| !rich.0.links.is_empty())
                };
                item.scope().add(
                    crate::reactive::watch(has_links, move |has_links| {
                        let Some(item) = item_weak.upgrade() else {
                            return;
                        };
                        let mut tap = tap.borrow_mut();
                        if let Some(handler) = tap.as_ref() {
                            handler.enabled.set(has_links);
                            return;
                        }
                        if !has_links {
                            return;
                        }
                        let handler = TapHandler::new(&item);
                        let (item_weak, content_weak, signal) =
                            (item.downgrade(), content_weak.clone(), signal.clone());
                        handler
                            .tapped
                            .connect(move |event| {
                                let (Some(item), Some(content)) =
                                    (item_weak.upgrade(), content_weak.upgrade())
                                else {
                                    return;
                                };
                                if let Some(href) = content.link_at(&item, event.position) {
                                    signal.emit(href);
                                }
                            })
                            .detach();
                        *tap = Some(handler);
                    })
                    .into_subscription(),
                );

                let data = TextData {
                    text,
                    text_format,
                    color,
                    link_color,
                    font_families,
                    font_size,
                    font_weight,
                    font_italic,
                    font_variations,
                    font_features,
                    letter_spacing,
                    word_spacing,
                    underline,
                    strikeout,
                    horizontal_alignment,
                    vertical_alignment,
                    wrap_mode,
                    elide,
                    maximum_line_count,
                    line_height,
                    padding,
                    link_activated,
                    content_width,
                    content_height,
                    line_count,
                    truncated,
                    content,
                    item,
                };
                data.own_props();
                data
            };
            Text(Rc::new(data))
        })
    }

    /// A text showing `text`.
    pub fn with_text(text: &str) -> Text {
        let element = Text::new();
        element.text.set(text.to_owned());
        element
    }

    /// The current layout (item coordinates minus the padding; tracked).
    pub fn layout(&self) -> Rc<TextLayout> {
        self.0.content.drawn.get().0
    }

    /// The href of the link at `point` (item coordinates).
    pub fn link_at(&self, point: hypertk_core::geom::Point) -> Option<String> {
        self.0.content.link_at(&self.item, point)
    }
}

impl TextData {
    fn own_props(&self) {
        let item = &self.item;
        item.own(&self.text);
        item.own(&self.text_format);
        item.own(&self.color);
        item.own(&self.link_color);
        item.own(&self.font_families);
        item.own(&self.font_size);
        item.own(&self.font_weight);
        item.own(&self.font_italic);
        item.own(&self.font_variations);
        item.own(&self.font_features);
        item.own(&self.letter_spacing);
        item.own(&self.word_spacing);
        item.own(&self.underline);
        item.own(&self.strikeout);
        item.own(&self.horizontal_alignment);
        item.own(&self.vertical_alignment);
        item.own(&self.wrap_mode);
        item.own(&self.elide);
        item.own(&self.maximum_line_count);
        item.own(&self.line_height);
        item.own(&self.padding);
        item.own(self.content_width.prop());
        item.own(self.content_height.prop());
        item.own(self.line_count.prop());
        item.own(self.truncated.prop());
    }
}

impl Default for Text {
    fn default() -> Self {
        Text::new()
    }
}
