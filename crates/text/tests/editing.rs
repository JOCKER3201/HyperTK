//! HyperTK, no upstream counterpart: the text-field additions of the
//! layout (`line_index`, `offset_at_x`, `selection_rects`) on a wrapped
//! paragraph with the system's fonts (through the fixture configuration);
//! "skipped" without fonts. Expected positions come from shaping the
//! prefixes on their own.

use std::path::Path;

use hypertk_text::{
    Direction, Font, FontDb, FontQuery, ParagraphStyle, RichText, Shaper, TextStyle, Wrap, layout,
};

fn db() -> Option<FontDb> {
    let mut db = FontDb::new();
    let conf = Path::new(env!("CARGO_MANIFEST_DIR")).join("tests/fixtures/fontconfig/system.conf");
    db.load_fontconfig(&conf).expect("fixture configuration");
    if db.faces().is_empty() {
        eprintln!("skipped: no fonts in /usr/share/fonts");
        None
    } else {
        Some(db)
    }
}

fn close(a: f32, b: f32) -> bool {
    (a - b).abs() < 0.01
}

#[test]
fn selection_rects_of_a_wrapped_paragraph() {
    let Some(db) = db() else { return };
    let mut shaper = Shaper::new();
    let style = TextStyle {
        size: 20.0,
        ..TextStyle::default()
    };
    let font = Font {
        face: db.query(&FontQuery::default()).expect("a sans-serif face"),
        size: 20.0,
        variations: Vec::new(),
        features: Vec::new(),
    };
    let mut width = |s: &str| {
        shaper
            .shape(&db, &font, s, Direction::Ltr, None, None)
            .advance
    };
    let two = width("aaa bbb");
    let w_aaa_sp = width("aaa ");
    let w_cc = width("cc");
    let w_c = width("c");
    let text = "aaa bbb ccc";
    let paragraph = ParagraphStyle {
        max_width: Some(two + 0.5),
        wrap: Wrap::Word,
        ..ParagraphStyle::default()
    };
    let l = layout(&db, &mut shaper, &RichText::plain(text), &style, &paragraph);
    assert_eq!(l.lines.len(), 2, "wraps after \"aaa bbb \"");
    let (l0, l1) = (&l.lines[0], &l.lines[1]);

    // line_index: the wrap offset 8 belongs to the second line.
    assert_eq!(l.line_index(0), 0);
    assert_eq!(l.line_index(5), 0);
    assert_eq!(l.line_index(8), 1);
    assert_eq!(l.line_index(11), 1);

    // offset_at_x: nearest boundary on the given line.
    assert_eq!(l.offset_at_x(0, w_aaa_sp + 0.1), 4);
    assert_eq!(l.offset_at_x(1, -3.0), 8);
    assert_eq!(l.offset_at_x(1, w_c + 0.1), 9);
    assert_eq!(l.offset_at_x(1, 10_000.0), 11);
    assert_eq!(
        l.offset_at_x(7, 10_000.0),
        11,
        "past the last line: the last"
    );

    // "bbb cc": from after "aaa " to the line's end, then "cc".
    let rects = l.selection_rects(4..10);
    assert_eq!(rects.len(), 2, "{rects:?}");
    assert!(close(rects[0].x, w_aaa_sp), "{rects:?}");
    assert!(rects[0].x + rects[0].width >= two - 0.01, "{rects:?}");
    assert!(close(rects[0].y, l0.rect.y) && close(rects[0].height, l0.rect.height));
    assert!(close(rects[1].x, l1.rect.x), "{rects:?}");
    assert!(close(rects[1].width, w_cc), "{rects:?}");
    assert!(close(rects[1].y, l1.rect.y) && close(rects[1].height, l1.rect.height));

    // Within one line.
    let rects = l.selection_rects(9..10);
    assert_eq!(rects.len(), 1);
    assert!(close(rects[0].x, l1.rect.x + w_c));
    assert!(close(rects[0].width, w_cc - w_c));

    // Empty and reversed ranges select nothing.
    assert!(l.selection_rects(3..3).is_empty());
}

#[test]
fn selection_across_an_empty_line_marks_it() {
    let Some(db) = db() else { return };
    let mut shaper = Shaper::new();
    let text = "ab\n\ncd";
    let l = layout(
        &db,
        &mut shaper,
        &RichText::plain(text),
        &TextStyle::default(),
        &ParagraphStyle::default(),
    );
    assert_eq!(l.lines.len(), 3);
    let rects = l.selection_rects(1..6);
    // "b" + break sliver on line 0 (merged), a sliver on the empty line,
    // "cd" on line 2.
    assert_eq!(rects.len(), 3, "{rects:?}");
    assert!(close(rects[1].y, l.lines[1].rect.y));
    assert!(rects[1].width > 0.0);
    assert_eq!(l.line_index(3), 1);
    assert_eq!(l.offset_at_x(1, 50.0), 3);
}
