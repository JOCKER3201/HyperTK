//! HyperTK, no upstream counterpart: shaping, rasterisation and layout
//! with the system's fonts (`/usr/share/fonts`, through a fixture
//! configuration) and, when `HYPERTK_TEST_MATERIAL_SYMBOLS` names the
//! file, Material Symbols. Cases print "skipped" and pass when the fonts
//! they need are missing.

use std::path::Path;
use std::sync::{Mutex, OnceLock};

use hypertk_core::geom::Point;
use hypertk_text::{
    Align, Direction, Elide, Family, Feature, Font, FontDb, FontQuery, GlyphFormat, GlyphKey,
    LineHeight, ParagraphStyle, Rasterizer, RichText, Shaper, Tag, TextLayout, TextStyle,
    Variation, Wrap, layout, parse_markup,
};

/// The environment variable naming Material Symbols Rounded's font file.
const MATERIAL_SYMBOLS_ENV: &str = "HYPERTK_TEST_MATERIAL_SYMBOLS";

fn db() -> Option<&'static FontDb> {
    static DB: OnceLock<FontDb> = OnceLock::new();
    let db = DB.get_or_init(|| {
        let mut db = FontDb::new();
        let conf =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fontconfig/system.conf");
        db.load_fontconfig(&conf).expect("fixture configuration");
        db
    });
    if db.faces().is_empty() {
        eprintln!("skipped: no fonts in /usr/share/fonts");
        None
    } else {
        Some(db)
    }
}

/// One shaper for the binary (tests run on several threads).
fn shaper() -> std::sync::MutexGuard<'static, Shaper> {
    static SHAPER: OnceLock<Mutex<Shaper>> = OnceLock::new();
    SHAPER
        .get_or_init(|| Mutex::new(Shaper::new()))
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn sans(db: &FontDb, size: f32) -> Font {
    Font {
        face: db.query(&FontQuery::default()).expect("a sans-serif face"),
        size,
        variations: Vec::new(),
        features: Vec::new(),
    }
}

fn face_for(db: &FontDb, text: &str) -> Option<Font> {
    let q = FontQuery::default();
    let mut face = None;
    for c in text.chars().filter(|c| !c.is_whitespace()) {
        let f = db.fallback(c, &q)?;
        match face {
            None => face = Some(f),
            Some(prev) if prev != f => return None,
            _ => {}
        }
    }
    Some(Font {
        face: face?,
        size: 20.0,
        variations: Vec::new(),
        features: Vec::new(),
    })
}

fn width_of(db: &FontDb, font: &Font, text: &str) -> f32 {
    shaper()
        .shape(db, font, text, Direction::Ltr, None, None)
        .advance
}

#[test]
fn fontconfig_fixture_loads_system_fonts() {
    let Some(db) = db() else { return };
    let face = db.query(&FontQuery::default()).unwrap();
    let info = db.face(face).unwrap();
    assert!(info.path.as_ref().unwrap().starts_with("/usr/share/fonts"));
    assert!(db.data(face).unwrap().bytes().len() > 1000);
    // A monospace query resolves to a fixed-pitch face when one exists.
    let mono = db
        .query(&FontQuery {
            families: vec![Family::Monospace],
            ..FontQuery::default()
        })
        .unwrap();
    if db.faces().iter().any(|f| f.monospace)
        && db
            .face(mono)
            .unwrap()
            .families
            .iter()
            .any(|f| f.contains("Mono"))
    {
        assert!(db.face(mono).unwrap().monospace);
    }
}

#[test]
fn latin_kerning() {
    let Some(db) = db() else { return };
    let font = sans(db, 40.0);
    let pair = width_of(db, &font, "AV");
    let separate = width_of(db, &font, "A") + width_of(db, &font, "V");
    // GPOS pair kerning tightens "AV" in every common sans-serif face.
    assert!(pair < separate - 0.5, "AV {pair} vs A + V {separate}");
    let mut unkerned = font.clone();
    unkerned.features.push(Feature {
        tag: Tag::new(b"kern"),
        value: 0,
    });
    let plain = width_of(db, &unkerned, "AV");
    assert!(
        (plain - separate).abs() < 0.01,
        "kern off: {plain} vs {separate}"
    );
}

#[test]
fn polish_diacritics() {
    let Some(db) = db() else { return };
    let text = "Zażółć gęślą jaźń";
    let Some(font) = face_for(db, text) else {
        eprintln!("skipped: no single face covers Polish");
        return;
    };
    let run = shaper().shape(db, &font, text, Direction::Ltr, None, None);
    assert_eq!(run.glyphs.len(), text.chars().count());
    assert!(run.glyphs.iter().all(|g| g.id != 0), "no .notdef");
    // Clusters are the byte offsets of the characters, in order.
    let offsets: Vec<u32> = text.char_indices().map(|(i, _)| i as u32).collect();
    let clusters: Vec<u32> = run.glyphs.iter().map(|g| g.cluster).collect();
    assert_eq!(clusters, offsets);
    // A decomposed ż (z + combining dot above) composes to the same glyph.
    let decomposed = shaper().shape(db, &font, "z\u{307}", Direction::Ltr, None, None);
    let composed = shaper().shape(db, &font, "ż", Direction::Ltr, None, None);
    assert_eq!(decomposed.glyphs.len(), 1);
    assert_eq!(decomposed.glyphs[0].id, composed.glyphs[0].id);
}

#[test]
fn arabic_is_shaped_right_to_left() {
    let Some(db) = db() else { return };
    // Kaf, teh, beh: three joining letters without a ligature.
    let word = "كتب";
    let Some(font) = face_for(db, word) else {
        eprintln!("skipped: no Arabic face");
        return;
    };
    let run = shaper().shape(db, &font, word, Direction::Rtl, None, None);
    assert_eq!(run.glyphs.len(), 3);
    // Visual order: the last letter (highest byte offset) comes first.
    let clusters: Vec<u32> = run.glyphs.iter().map(|g| g.cluster).collect();
    assert_eq!(clusters, vec![4, 2, 0]);
    // Joining: an initial kaf differs from an isolated one.
    let isolated = shaper().shape(db, &font, "ك", Direction::Rtl, None, None);
    assert_ne!(run.glyphs[2].id, isolated.glyphs[0].id);
    // Lam and alef form the mandatory lam-alef ligature.
    let lam_alef = shaper().shape(db, &font, "لا", Direction::Rtl, None, None);
    assert_eq!(lam_alef.glyphs.len(), 1);
    // Pen positions increase left to right.
    assert!(run.glyphs.windows(2).all(|w| w[0].x < w[1].x));
}

fn plain_layout(db: &FontDb, text: &str, paragraph: &ParagraphStyle) -> TextLayout {
    let style = TextStyle {
        size: 20.0,
        ..TextStyle::default()
    };
    layout(db, &mut shaper(), &RichText::plain(text), &style, paragraph)
}

fn plain_layout_sized(db: &FontDb, text: &str, size: f32) -> TextLayout {
    let style = TextStyle {
        size,
        ..TextStyle::default()
    };
    layout(
        db,
        &mut shaper(),
        &RichText::plain(text),
        &style,
        &ParagraphStyle::default(),
    )
}

#[test]
fn hebrew_bidi_run_order() {
    let Some(db) = db() else { return };
    if db.fallback('ש', &FontQuery::default()).is_none() {
        eprintln!("skipped: no Hebrew face");
        return;
    }
    let text = "abc שלום def";
    let l = plain_layout(db, text, &ParagraphStyle::default());
    assert_eq!(l.lines.len(), 1);
    let dirs: Vec<Direction> = l.runs.iter().map(|r| r.direction).collect();
    let hebrew = text.find('ש').unwrap();
    let rtl_runs: Vec<_> = l
        .runs
        .iter()
        .filter(|r| r.direction == Direction::Rtl)
        .collect();
    assert_eq!(rtl_runs.len(), 1, "{dirs:?}");
    let rtl = rtl_runs[0];
    assert_eq!(rtl.text_range, hebrew..hebrew + "שלום".len());
    // Visual order inside the RTL run: clusters descend.
    let clusters: Vec<u32> = rtl.glyphs.iter().map(|g| g.cluster).collect();
    assert!(clusters.windows(2).all(|w| w[0] > w[1]), "{clusters:?}");
    // Runs are placed left to right: "abc " < Hebrew < " def".
    assert!(l.runs.windows(2).all(|w| w[0].origin.x < w[1].origin.x));
    assert_eq!(l.runs.first().unwrap().text_range.start, 0);
    assert_eq!(l.runs.last().unwrap().text_range.end, text.len());

    // An RTL paragraph puts the Latin word at the visual left.
    let text = "שלום abc";
    let l = plain_layout(db, text, &ParagraphStyle::default());
    let first = l.runs.first().unwrap();
    assert_eq!(first.direction, Direction::Ltr);
    assert_eq!(&text[first.text_range.clone()], "abc");
    // Start alignment follows the paragraph direction: right aligned in a
    // wide box.
    let l = plain_layout(
        db,
        text,
        &ParagraphStyle {
            max_width: Some(1000.0),
            ..ParagraphStyle::default()
        },
    );
    let line = &l.lines[0];
    assert!((line.rect.x + line.rect.width - 1000.0).abs() < 0.01);
}

/// Qt's natural line width as Qt Quick's `Text` reports it
/// (`implicitWidth` and `advance.width`, observed with Qt 6.12 and
/// Quickshell 0.3.2 in the rig) for Adwaita Sans, a TrueType face: the
/// advances plus the last glyph's overhang, `ceil(ink right) −
/// round(advance)` when positive. The same rule matched all 544 probed
/// texts of Adwaita Sans and 542 of 544 of Google Sans Flex.
#[test]
fn natural_width_is_qts() {
    let Some(db) = db() else { return };
    let query = FontQuery {
        families: vec![Family::Name("Adwaita Sans".into())],
        ..FontQuery::default()
    };
    let face = db.query(&query).filter(|&id| {
        db.face(id)
            .is_some_and(|f| f.families.iter().any(|n| n == "Adwaita Sans"))
    });
    if face.is_none() {
        eprintln!("skipped: Adwaita Sans is not installed");
        return;
    }
    // (text, pixel size, Qt's implicitWidth, Qt's advance.width)
    let cases: &[(&str, f32, f32, f32)] = &[
        ("Back", 10.0, 24.328125, 23.328125),
        ("Back", 14.0, 32.671875, 32.671875),
        ("Back", 15.0, 36.015625, 35.015625),
        ("k", 10.0, 6.484375, 5.484375),
        ("k", 14.0, 7.671875, 7.671875),
        ("f", 12.0, 5.4375, 4.4375),
        ("f", 14.0, 5.171875, 5.171875),
        ("r", 17.0, 7.390625, 6.390625),
        ("o", 21.0, 12.578125, 12.578125),
        ("Cancel", 12.0, 40.703125, 39.703125),
        ("Password", 14.0, 64.734375, 64.734375),
    ];
    for &(text, size, qt_implicit, qt_advance) in cases {
        let style = TextStyle {
            families: vec![Family::Name("Adwaita Sans".into())],
            size,
            ..TextStyle::default()
        };
        let l = layout(
            db,
            &mut shaper(),
            &RichText::plain(text),
            &style,
            &ParagraphStyle::default(),
        );
        let advance: f32 = l.runs.iter().map(|r| r.advance).sum();
        let overhang = l.size.width - advance;
        assert!(
            (overhang - (qt_implicit - qt_advance)).abs() < 1e-3,
            "{text:?} at {size} px: overhang {overhang}, Qt's {}",
            qt_implicit - qt_advance
        );
        // Qt sums advances truncated to 1/64 px; HyperTK keeps them whole.
        assert!(
            (l.size.width - qt_implicit).abs() < 0.1,
            "{text:?} at {size} px: {} against Qt's {qt_implicit}",
            l.size.width
        );
        assert!((l.lines[0].rect.width - l.size.width).abs() < 1e-3);
    }
    // A line that must fit a width fits with its overhang: "Back" at 10 px
    // (natural 24.33) does not fit in its advances alone (23.33) and wraps
    // before the "k" there.
    let style = TextStyle {
        families: vec![Family::Name("Adwaita Sans".into())],
        size: 10.0,
        ..TextStyle::default()
    };
    let wrapped = layout(
        db,
        &mut shaper(),
        &RichText::plain("Back"),
        &style,
        &ParagraphStyle {
            max_width: Some(23.5),
            wrap: Wrap::WordOrAnywhere,
            ..ParagraphStyle::default()
        },
    );
    assert_eq!(wrapped.lines.len(), 2);
    assert!(wrapped.lines.iter().all(|line| line.rect.width <= 23.5));
}

#[test]
fn word_wrap_widths() {
    let Some(db) = db() else { return };
    let style_font = {
        let mut f = sans(db, 20.0);
        f.size = 20.0;
        f
    };
    let two = width_of(db, &style_font, "aaa bbb");
    let three = width_of(db, &style_font, "aaa bbb ccc");
    let paragraph = ParagraphStyle {
        max_width: Some(two + 0.5),
        wrap: Wrap::Word,
        ..ParagraphStyle::default()
    };
    let text = "aaa bbb ccc";
    let l = plain_layout(db, text, &paragraph);
    let lines: Vec<&str> = l
        .lines
        .iter()
        .map(|li| &text[li.text_range.clone()])
        .collect();
    assert_eq!(lines, vec!["aaa bbb ", "ccc"]);
    assert!((l.lines[0].rect.width - two).abs() < 0.01);
    assert!(l.size.width <= two + 0.5);
    assert!(!l.truncated);
    // Line boxes stack.
    assert!((l.lines[1].rect.y - l.lines[0].rect.height).abs() < 0.01);
    assert!((l.size.height - 2.0 * l.lines[0].rect.height).abs() < 0.01);
    // Unbounded: one line as wide as the shaped text.
    let l = plain_layout(db, text, &ParagraphStyle::default());
    assert_eq!(l.lines.len(), 1);
    assert!((l.size.width - three).abs() < 0.01);

    // A word longer than the line: Word overflows, WordOrAnywhere splits.
    let long = "abcdefghijklmnop";
    // The natural width of "abcdef" on a line of its own: its advances plus
    // Qt's overhang of its last glyph (see `natural_width_is_qts`).
    let narrow = plain_layout(db, "abcdef", &ParagraphStyle::default())
        .size
        .width;
    let word = plain_layout(
        db,
        long,
        &ParagraphStyle {
            max_width: Some(narrow),
            wrap: Wrap::Word,
            ..ParagraphStyle::default()
        },
    );
    assert_eq!(word.lines.len(), 1);
    let any = plain_layout(
        db,
        long,
        &ParagraphStyle {
            max_width: Some(narrow + 0.01),
            wrap: Wrap::WordOrAnywhere,
            ..ParagraphStyle::default()
        },
    );
    let lines: Vec<&str> = any
        .lines
        .iter()
        .map(|li| &long[li.text_range.clone()])
        .collect();
    assert_eq!(lines, vec!["abcdef", "ghijkl", "mnop"]);
    for line in &any.lines {
        assert!(line.rect.width <= narrow + 0.01);
    }
    // Hard line breaks make paragraphs.
    let l = plain_layout(db, "one\ntwo\n\nfour", &ParagraphStyle::default());
    assert_eq!(l.lines.len(), 4);
}

#[test]
fn max_lines_and_elide_end() {
    let Some(db) = db() else { return };
    let font = sans(db, 20.0);
    let text = "aaa bbb ccc ddd eee";
    let max = width_of(db, &font, "aaa bbb") + 0.5;
    let l = plain_layout(
        db,
        text,
        &ParagraphStyle {
            max_width: Some(max),
            wrap: Wrap::Word,
            max_lines: Some(2),
            elide: Elide::End,
            ..ParagraphStyle::default()
        },
    );
    assert_eq!(l.lines.len(), 2);
    assert!(l.truncated);
    for line in &l.lines {
        assert!(line.rect.width <= max + 0.01, "{} > {max}", line.rect.width);
    }
    // The last run of the last line is the ellipsis, standing for the rest.
    let last = &l.runs[l.lines[1].runs.clone()].last().unwrap().clone();
    assert_eq!(last.text_range.end, text.len());
    let ellipsis = width_of(db, &font, "\u{2026}");
    assert!((last.advance - ellipsis).abs() < 0.01);
}

#[test]
fn elide_modes() {
    let Some(db) = db() else { return };
    let font = sans(db, 20.0);
    let text = "abcdefghijklmnopqrstuvwxyz";
    let max = width_of(db, &font, "abcdefghij");
    let ellipsis = width_of(db, &font, "\u{2026}");
    for (mode, ellipsis_index) in [
        (Elide::End, None),
        (Elide::Start, Some(0)),
        (Elide::Middle, Some(1)),
    ] {
        let l = plain_layout(
            db,
            text,
            &ParagraphStyle {
                max_width: Some(max),
                elide: mode,
                ..ParagraphStyle::default()
            },
        );
        assert_eq!(l.lines.len(), 1, "{mode:?}");
        assert!(l.truncated);
        assert!(
            l.size.width <= max + 0.01,
            "{mode:?}: {} > {max}",
            l.size.width
        );
        assert!(
            l.size.width > max - ellipsis - width_of(db, &font, "m") * 2.0,
            "{mode:?}"
        );
        let runs = &l.runs;
        let index = ellipsis_index.unwrap_or(runs.len() - 1);
        let e = &runs[index];
        assert!((e.advance - ellipsis).abs() < 0.01, "{mode:?}: run {index}");
        match mode {
            Elide::Start => assert_eq!(e.text_range.start, 0),
            Elide::End => assert_eq!(e.text_range.end, text.len()),
            _ => {
                assert!(e.text_range.start > 0 && e.text_range.end < text.len());
                // Both ends of the text are kept.
                assert_eq!(runs[0].text_range.start, 0);
                assert_eq!(runs[2].text_range.end, text.len());
            }
        }
    }
    // Text that fits is not elided.
    let l = plain_layout(
        db,
        "abc",
        &ParagraphStyle {
            max_width: Some(max),
            elide: Elide::End,
            ..ParagraphStyle::default()
        },
    );
    assert!(!l.truncated);
}

#[test]
fn alignment_and_line_height() {
    let Some(db) = db() else { return };
    let font = sans(db, 20.0);
    let w = width_of(db, &font, "abc");
    let mk = |align, line_height| ParagraphStyle {
        max_width: Some(200.0),
        align,
        line_height,
        ..ParagraphStyle::default()
    };
    let center = plain_layout(db, "abc", &mk(Align::Center, LineHeight::default()));
    assert!((center.lines[0].rect.x - (200.0 - w) / 2.0).abs() < 0.01);
    let right = plain_layout(db, "abc", &mk(Align::Right, LineHeight::default()));
    assert!((right.lines[0].rect.x - (200.0 - w)).abs() < 0.01);
    let end = plain_layout(db, "abc", &mk(Align::End, LineHeight::default()));
    assert!((end.lines[0].rect.x - (200.0 - w)).abs() < 0.01);
    let fixed = plain_layout(db, "abc\ndef", &mk(Align::Left, LineHeight::Fixed(30.0)));
    assert!((fixed.size.height - 60.0).abs() < 0.01);
    assert!((fixed.lines[1].rect.y - 30.0).abs() < 0.01);
    let m = &center.runs[0].metrics;
    let double = plain_layout(db, "abc", &mk(Align::Left, LineHeight::Proportional(2.0)));
    // Qt's line: ceil(ascent + descent), each truncated to 1/64 px.
    let fixed64 = |v: f32| (v * 64.0).floor() / 64.0;
    let line = (fixed64(m.ascent) + fixed64(m.descent)).ceil();
    assert!((double.size.height - 2.0 * line).abs() < 0.01);
    // The baseline: the extra room split above and below the line, ascent below the line's top.
    assert!((double.lines[0].baseline - (line / 2.0 + fixed64(m.ascent))).abs() < 0.01);
    // Justify stretches every line but the last to the box.
    let text = "aa bb cc dd ee ff gg hh";
    let j = plain_layout(
        db,
        text,
        &ParagraphStyle {
            max_width: Some(width_of(db, &font, "aa bb cc") + 1.0),
            wrap: Wrap::Word,
            align: Align::Justify,
            ..ParagraphStyle::default()
        },
    );
    assert!(j.lines.len() >= 2);
    let max = width_of(db, &font, "aa bb cc") + 1.0;
    assert!((j.lines[0].rect.width - max).abs() < 0.01);
    let last = j.lines.last().unwrap();
    assert!(last.rect.width < max);
}

#[test]
fn line_heights_are_qts() {
    // Observed with Qt 6 (QML `Text.implicitHeight`, `FontMetrics.ascent`/`descent`) for one font: Google Sans Flex
    // (ascender 1932, descender -572, 2000 units per em, USE_TYPO_METRICS): at 8 px ascent 7.71875, descent 2.28125,
    // a line of 10; at 12 px 11.578125 + 3.421875 = 15 exactly, a line of 15; at 14 px 13.515625 + 4, a line of 18;
    // at 24 px 23.171875 + 6.859375, a line of 31. Here the same rule on whatever sans the system has: the line is
    // ceil(ascent + descent) with both truncated to 1/64 px, the baseline ascent below its top.
    let Some(db) = db() else { return };
    for size in [8.0, 12.0, 14.0, 15.0, 22.0, 24.0] {
        let font = sans(db, size);
        let _ = font;
        let l = plain_layout_sized(db, "Rig\nRig", size);
        let m = &l.runs[0].metrics;
        let fixed64 = |v: f32| (v * 64.0).floor() / 64.0;
        let line = (fixed64(m.ascent) + fixed64(m.descent)).ceil();
        assert_eq!(l.lines.len(), 2, "{size}");
        assert_eq!(l.lines[0].rect.height, line, "{size}");
        assert_eq!(l.lines[1].rect.y, line, "{size}");
        assert_eq!(l.size.height, 2.0 * line, "{size}");
        assert_eq!(l.lines[0].baseline, fixed64(m.ascent), "{size}");
        assert_eq!(line.fract(), 0.0);
    }
}

#[test]
fn letter_spacing_and_markup() {
    let Some(db) = db() else { return };
    let base = plain_layout(db, "abcd", &ParagraphStyle::default())
        .size
        .width;
    let style = TextStyle {
        size: 20.0,
        letter_spacing: 2.0,
        ..TextStyle::default()
    };
    let spaced = layout(
        db,
        &mut shaper(),
        &RichText::plain("abcd"),
        &style,
        &ParagraphStyle::default(),
    );
    assert!((spaced.size.width - base - 8.0).abs() < 0.01);

    let rich =
        parse_markup("plain <b>bold</b> <u>under</u> <a href=\"https://example.org\">link</a>");
    let style = TextStyle {
        size: 20.0,
        ..TextStyle::default()
    };
    let l = layout(db, &mut shaper(), &rich, &style, &ParagraphStyle::default());
    assert_eq!(l.decorations.len(), 1);
    assert_eq!(l.links.len(), 1);
    let (rect, link) = l.links[0];
    assert_eq!(link, 0);
    assert_eq!(l.link_at(rect.center()), Some(0));
    assert_eq!(l.link_at(Point::new(1.0, 1.0)), None);
    let bold = l
        .runs
        .iter()
        .find(|r| &rich.text[r.text_range.clone()] == "bold")
        .unwrap();
    let regular = l.runs.iter().find(|r| r.text_range.start == 0).unwrap();
    let bold_weight = db.face(bold.font.face).unwrap();
    let regular_weight = db.face(regular.font.face).unwrap();
    assert!(
        bold_weight.weight > regular_weight.weight
            || bold
                .font
                .variations
                .iter()
                .any(|v| v.tag == Tag::new(b"wght") && v.value >= 700.0)
    );
}

#[test]
fn hit_test_and_cursor() {
    let Some(db) = db() else { return };
    let text = "hello world";
    let l = plain_layout(db, text, &ParagraphStyle::default());
    assert_eq!(l.hit_test(Point::new(-5.0, 5.0)), 0);
    assert_eq!(l.hit_test(Point::new(10_000.0, 5.0)), text.len());
    let c = l.cursor_rect(6);
    assert!(c.x > 0.0 && c.x < l.size.width);
    assert_eq!(l.hit_test(Point::new(c.x + 0.1, 5.0)), 6);
    assert!((l.cursor_rect(text.len()).x - l.size.width).abs() < 0.01);
}

#[test]
fn glyph_coverage_matches_outline_area() {
    let Some(db) = db() else { return };
    let font = sans(db, 48.0);
    let run = shaper().shape(db, &font, "O", Direction::Ltr, None, None);
    let mut raster = Rasterizer::new();
    let (key, _) = GlyphKey::new(&font, run.glyphs[0].id, 0.5);
    assert_eq!(key.subpixel, 2);
    let image = raster.rasterize(db, &key, &[]).expect("an outline glyph");
    assert_eq!(image.format, GlyphFormat::Alpha8);
    assert_eq!(image.data.len(), (image.width * image.height) as usize);
    // Area of the outline by the shoelace formula on a finely flattened
    // copy of the same path, an independent computation.
    let path = raster.outline(db, &key, &[]).unwrap();
    let area = shoelace(&path).abs();
    let coverage: f32 = image.data.iter().map(|&c| f32::from(c) / 255.0).sum();
    assert!(area > 100.0);
    assert!(
        (coverage - area).abs() / area < 0.01,
        "{coverage} vs {area}"
    );
    // The image sits above the baseline and next to the pen.
    assert!(image.top < 0);
    assert!(image.left >= -2 && image.left < 10);
}

fn shoelace(path: &[hypertk_text::PathCommand]) -> f32 {
    use hypertk_text::PathCommand;
    let mut pts: Vec<Vec<(f32, f32)>> = Vec::new();
    let mut cur = (0.0, 0.0);
    for c in path {
        match *c {
            PathCommand::MoveTo(p) => {
                pts.push(vec![(p.x, p.y)]);
                cur = (p.x, p.y);
            }
            PathCommand::LineTo(p) => {
                pts.last_mut().unwrap().push((p.x, p.y));
                cur = (p.x, p.y);
            }
            PathCommand::QuadTo(c, p) => {
                for i in 1..=200 {
                    let t = i as f32 / 200.0;
                    let mt = 1.0 - t;
                    let x = mt * mt * cur.0 + 2.0 * mt * t * c.x + t * t * p.x;
                    let y = mt * mt * cur.1 + 2.0 * mt * t * c.y + t * t * p.y;
                    pts.last_mut().unwrap().push((x, y));
                }
                cur = (p.x, p.y);
            }
            PathCommand::CubicTo(c0, c1, p) => {
                for i in 1..=200 {
                    let t = i as f32 / 200.0;
                    let mt = 1.0 - t;
                    let x = mt * mt * mt * cur.0
                        + 3.0 * mt * mt * t * c0.x
                        + 3.0 * mt * t * t * c1.x
                        + t * t * t * p.x;
                    let y = mt * mt * mt * cur.1
                        + 3.0 * mt * mt * t * c0.y
                        + 3.0 * mt * t * t * c1.y
                        + t * t * t * p.y;
                    pts.last_mut().unwrap().push((x, y));
                }
                cur = (p.x, p.y);
            }
            PathCommand::Close => {}
        }
    }
    pts.iter()
        .map(|c| {
            let n = c.len();
            (0..n)
                .map(|i| {
                    let (a, b) = (c[i], c[(i + 1) % n]);
                    a.0 * b.1 - b.0 * a.1
                })
                .sum::<f32>()
                / 2.0
        })
        .sum()
}

#[test]
fn color_emoji() {
    let Some(db) = db() else { return };
    let q = FontQuery {
        families: vec![Family::Emoji],
        ..FontQuery::default()
    };
    let Some(face) = db
        .fallback('\u{1f600}', &q)
        .filter(|f| db.face(*f).unwrap().color)
    else {
        eprintln!("skipped: no colour emoji face");
        return;
    };
    let font = Font {
        face,
        size: 32.0,
        variations: Vec::new(),
        features: Vec::new(),
    };
    let run = shaper().shape(db, &font, "\u{1f600}", Direction::Ltr, None, None);
    assert_eq!(run.glyphs.len(), 1);
    let (key, _) = GlyphKey::new(&font, run.glyphs[0].id, 0.0);
    let image = Rasterizer::new()
        .rasterize(db, &key, &[])
        .expect("a colour glyph");
    assert_eq!(image.format, GlyphFormat::Rgba8Premultiplied);
    // Scaled to about the requested size.
    assert!((24..=48).contains(&image.width), "{}", image.width);
    // Premultiplied: no channel exceeds alpha; something is opaque.
    assert!(
        image
            .data
            .chunks(4)
            .all(|p| p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3])
    );
    assert!(image.data.chunks(4).any(|p| p[3] == 255));
}

#[test]
fn material_symbols_ligature() {
    let Some(path) = std::env::var_os(MATERIAL_SYMBOLS_ENV) else {
        eprintln!("skipped: {MATERIAL_SYMBOLS_ENV} is not set");
        return;
    };
    let mut db = FontDb::new();
    let faces = db.add_file(Path::new(&path)).expect("Material Symbols");
    let face = faces[0];
    let info = db.face(face).unwrap().clone();
    assert!(info.families.iter().any(|f| f.contains("Material Symbols")));
    assert!(info.axes.iter().any(|a| a.tag == Tag::new(b"FILL")));
    let mut shaper = Shaper::new();
    let mut font = Font {
        face,
        size: 24.0,
        variations: Vec::new(),
        features: Vec::new(),
    };
    let outline = shaper.shape(&db, &font, "home", Direction::Ltr, None, None);
    // The icon name becomes one glyph through the font's ligatures (`rlig`
    // in current builds of Material Symbols, `liga` in older ones), which
    // shaping applies by default.
    assert_eq!(outline.glyphs.len(), 1, "{:?}", outline.glyphs);
    assert_eq!(outline.glyphs[0].cluster, 0);
    assert!((outline.advance - 24.0).abs() < 0.01, "icons are 1 em wide");
    // Filled variant: still one glyph (the font may swap it through
    // feature variations), drawn with more ink.
    font.variations = vec![Variation {
        tag: Tag::new(b"FILL"),
        value: 1.0,
    }];
    let filled = shaper.shape(&db, &font, "home", Direction::Ltr, None, None);
    assert_eq!(filled.glyphs.len(), 1);
    let mut raster = Rasterizer::new();
    let (k0, _) = GlyphKey::new(
        &Font {
            variations: Vec::new(),
            ..font.clone()
        },
        outline.glyphs[0].id,
        0.0,
    );
    let (k1, _) = GlyphKey::new(&font, filled.glyphs[0].id, 0.0);
    assert_ne!(k0, k1);
    let a = raster.rasterize(&db, &k0, &[]).unwrap();
    let b = raster.rasterize(&db, &k1, &font.variations).unwrap();
    let sum = |i: &hypertk_text::GlyphImage| i.data.iter().map(|&c| u32::from(c)).sum::<u32>();
    assert!(sum(&b) > sum(&a), "filled covers more");
    // With the ligature features off the name stays four glyphs.
    font.features = [b"liga", b"rlig", b"rclt"]
        .iter()
        .map(|t| Feature {
            tag: Tag::new(t),
            value: 0,
        })
        .collect();
    font.variations.clear();
    let unligated = shaper.shape(&db, &font, "home", Direction::Ltr, None, None);
    assert_eq!(unligated.glyphs.len(), 4);
}

// Edge cases (review): empty text, combining marks, mixed bidi with
// elision, eliding to a width narrower than the ellipsis, empty lines.

#[test]
fn edge_empty_text() {
    let Some(db) = db() else { return };
    for paragraph in [
        ParagraphStyle::default(),
        ParagraphStyle {
            max_width: Some(50.0),
            wrap: Wrap::WordOrAnywhere,
            elide: Elide::End,
            max_lines: Some(1),
            ..Default::default()
        },
    ] {
        let l = plain_layout(db, "", &paragraph);
        assert!(!l.truncated);
        assert!(l.size.width == 0.0, "{:?}", l.size);
        assert!(l.size.height >= 0.0);
        assert!(l.lines.len() <= 1, "{:?}", l.lines);
        assert_eq!(l.hit_test(Point::new(10.0, 10.0)), 0);
        let c = l.cursor_rect(0);
        assert!(c.x.is_finite() && c.y.is_finite() && c.height >= 0.0);
        assert!(l.cursor_rect(99).x.is_finite());
    }
}

#[test]
fn edge_empty_lines_and_trailing_newline() {
    let Some(db) = db() else { return };
    let l = plain_layout(db, "a\n\nb\n", &ParagraphStyle::default());
    assert_eq!(l.lines.len(), 4, "{:?}", l.lines);
    for w in l.lines.windows(2) {
        assert!(w[1].baseline > w[0].baseline, "{:?}", l.lines);
    }
    assert!(l.size.height >= l.lines[3].rect.y + l.lines[3].rect.height - 0.01);
}

#[test]
fn edge_combining_marks_stay_in_one_cluster() {
    let Some(db) = db() else { return };
    // e + combining acute, a + combining ring + combining dot below.
    let text = "e\u{301}a\u{30a}\u{323}x";
    let l = plain_layout(
        db,
        text,
        &ParagraphStyle {
            max_width: Some(1.0),
            wrap: Wrap::Anywhere,
            ..Default::default()
        },
    );
    // Breaking anywhere still never separates a mark from its base.
    for line in &l.lines {
        let s = &text[line.text_range.clone()];
        assert!(
            !s.starts_with(|c: char| ('\u{300}'..='\u{36f}').contains(&c)),
            "line starts with a combining mark: {:?}",
            l.lines
        );
    }
    assert_eq!(l.lines.len(), 3, "{:?}", l.lines);
    // A cursor offset inside a cluster still yields a finite rect, and
    // hit tests land on cluster boundaries.
    let c = l.cursor_rect(1);
    assert!(c.x.is_finite());
    let hit = l.hit_test(Point::new(0.0, 1.0));
    assert!(text.is_char_boundary(hit));
}

#[test]
fn edge_elide_narrower_than_ellipsis() {
    let Some(db) = db() else { return };
    for elide in [Elide::End, Elide::Start, Elide::Middle] {
        for width in [0.0, 0.5, 3.0] {
            let l = plain_layout(
                db,
                "Hello world",
                &ParagraphStyle {
                    max_width: Some(width),
                    elide,
                    ..Default::default()
                },
            );
            assert!(l.truncated, "{elide:?} {width}");
            assert!(l.lines.len() <= 1, "{elide:?} {width}: {:?}", l.lines);
            assert!(
                l.size.width.is_finite() && l.size.width >= 0.0,
                "{elide:?} {width}: {:?}",
                l.size
            );
            for run in &l.runs {
                assert!(run.origin.x.is_finite() && run.origin.y.is_finite());
            }
        }
    }
}

#[test]
fn edge_mixed_bidi_elided() {
    let Some(db) = db() else { return };
    let text = "abc \u{5e9}\u{5dc}\u{5d5}\u{5dd} def \u{5e2}\u{5d5}\u{5dc}\u{5dd} ghi";
    for elide in [Elide::End, Elide::Start, Elide::Middle] {
        for direction in [None, Some(Direction::Rtl)] {
            let full = plain_layout(
                db,
                text,
                &ParagraphStyle {
                    direction,
                    ..Default::default()
                },
            );
            let max = full.size.width * 0.6;
            let l = plain_layout(
                db,
                text,
                &ParagraphStyle {
                    max_width: Some(max),
                    elide,
                    direction,
                    ..Default::default()
                },
            );
            assert!(l.truncated);
            assert!(
                l.size.width <= max + 0.5,
                "{elide:?} {direction:?}: {} > {max}",
                l.size.width
            );
            // Runs on the line do not overlap.
            let mut spans: Vec<(f32, f32)> = l
                .runs
                .iter()
                .map(|r| {
                    let a = r.origin.x;
                    let b = r.origin.x + r.advance;
                    (a.min(b), a.max(b))
                })
                .collect();
            spans.sort_by(|a, b| a.0.total_cmp(&b.0));
            for w in spans.windows(2) {
                assert!(
                    w[1].0 >= w[0].1 - 0.01,
                    "{elide:?} {direction:?}: runs overlap {spans:?}"
                );
            }
        }
    }
}

#[test]
fn edge_whitespace_only_and_max_lines_zero() {
    let Some(db) = db() else { return };
    let l = plain_layout(db, "   ", &ParagraphStyle::default());
    assert!(l.size.width.is_finite());
    let l = plain_layout(
        db,
        "one two three",
        &ParagraphStyle {
            max_width: Some(30.0),
            wrap: Wrap::Word,
            max_lines: Some(0),
            ..Default::default()
        },
    );
    assert!(l.size.height.is_finite());
}
