//! HyperTK, no upstream counterpart: the notification body markup.
//!
//! Expected values come from the Desktop Notifications Specification 1.2,
//! section "Markup" (`<b>`, `<i>`, `<u>`, `<a href="...">`, `<img src="..."
//! alt="..."/>`, the XML entities `&amp; &lt; &gt; &quot; &apos;`), and from
//! the rules of the module's documentation for what the specification
//! leaves to servers (unknown tags, unbalanced tags, `<br>`).

use hypertk_svc_system::markup::{Body, BodyImage, Span, escape, parse, to_plain};

fn span(text: &str) -> Span {
    Span {
        text: text.to_owned(),
        ..Span::default()
    }
}

#[test]
fn the_specifications_tags_and_entities() {
    let body = parse(
        "<b>bold</b> <i>it</i> <u>u</u> <a href=\"https://e.x\">link</a> \
         &amp;&lt;&gt;&quot;&apos; &#38; &#x26;",
    );
    assert_eq!(
        body.spans,
        [
            Span {
                bold: true,
                ..span("bold")
            },
            span(" "),
            Span {
                italic: true,
                ..span("it")
            },
            span(" "),
            Span {
                underline: true,
                ..span("u")
            },
            span(" "),
            Span {
                link: Some("https://e.x".to_owned()),
                ..span("link")
            },
            span(" &<>\"' & &"),
        ]
    );
    assert!(body.images.is_empty());
    assert_eq!(body.plain(), "bold it u link &<>\"' & &");
}

#[test]
fn an_image_stands_at_an_offset_of_the_plain_text() {
    let body = parse("ab<img src=\"a.png\" alt=\"A\"/>cd");
    assert_eq!(
        body.images,
        [BodyImage {
            src: "a.png".to_owned(),
            alt: "A".to_owned(),
            offset: 2,
        }]
    );
    // The alt text is not part of the plain text.
    assert_eq!(body.plain(), "abcd");
    // The runs on both sides have one style and merge.
    assert_eq!(body.spans, [span("abcd")]);
    // Single quotes, an unquoted value, no closing slash, upper case.
    let body = parse("x<IMG SRC='b&amp;c.png' alt=B>y<img src=c.png/>");
    assert_eq!(body.images.len(), 2);
    assert_eq!(body.images[0].src, "b&c.png");
    assert_eq!(body.images[0].alt, "B");
    assert_eq!(body.images[0].offset, 1);
    assert_eq!(body.images[1].src, "c.png");
    assert_eq!(body.images[1].alt, "");
    assert_eq!(body.images[1].offset, 2);
}

#[test]
fn unknown_tags_are_dropped_with_their_text_kept() {
    let body = parse("a<span class=\"x\">b</span><blink>c</blink>d");
    assert_eq!(body.spans, [span("abcd")]);
}

#[test]
fn unbalanced_tags_are_lenient() {
    // An unclosed <b> runs to the end.
    let body = parse("a<b>b c");
    assert_eq!(
        body.spans,
        [
            span("a"),
            Span {
                bold: true,
                ..span("b c")
            }
        ]
    );
    // A stray </i> closes nothing.
    assert_eq!(parse("x</i>y").spans, [span("xy")]);
    // A closing tag of another kind leaves the open one alone.
    let body = parse("<b>x</i>y</b>z");
    assert_eq!(
        body.spans,
        [
            Span {
                bold: true,
                ..span("xy")
            },
            span("z")
        ]
    );
    // An unclosed <a> keeps its link to the end; no href: no link.
    let body = parse("<a href=\"u\">x");
    assert_eq!(body.spans[0].link.as_deref(), Some("u"));
    assert_eq!(parse("<a>x</a>").spans, [span("x")]);
}

#[test]
fn a_lt_that_starts_no_tag_is_text() {
    assert_eq!(parse("a < b").plain(), "a < b");
    assert_eq!(parse("1<2").plain(), "1<2");
    assert_eq!(parse("x <").plain(), "x <");
    // Started but never ended: text, and what follows still parses.
    let body = parse("<b unfinished <i>x</i>");
    assert_eq!(body.plain(), "<b unfinished x");
    assert_eq!(body.spans.last().map(|span| span.italic), Some(true));
    assert_eq!(parse("<>").plain(), "<>");
    assert_eq!(parse("<3 and </ >").plain(), "<3 and </ >");
}

#[test]
fn broken_entities_stay_as_written() {
    assert_eq!(
        parse("&bogus; &amp &#; &#xZZ; &#0; &#1114112; a&").plain(),
        "&bogus; &amp &#; &#xZZ; &#0; &#1114112; a&"
    );
    assert_eq!(
        parse("&#8364; &#x20AC; &#X20ac;").plain(),
        "\u{20ac} \u{20ac} \u{20ac}"
    );
}

#[test]
fn line_breaks_and_newlines() {
    assert_eq!(parse("a<br/>b<br>c<BR />d").plain(), "a\nb\nc\nd");
    assert_eq!(parse("a\nb").plain(), "a\nb");
}

#[test]
fn nested_tags_combine_their_styles() {
    let body = parse("<b><i>x</i></b>");
    assert_eq!(
        body.spans,
        [Span {
            bold: true,
            italic: true,
            ..span("x")
        }]
    );
    let body = parse("<b>a<i>b</i>c</b>");
    assert_eq!(
        body.spans,
        [
            Span {
                bold: true,
                ..span("a")
            },
            Span {
                bold: true,
                italic: true,
                ..span("b")
            },
            Span {
                bold: true,
                ..span("c")
            }
        ]
    );
    // Adjacent runs of the same style merge across dropped tags.
    assert_eq!(parse("<b>a</b><b>b</b>").spans.len(), 1);
}

#[test]
fn escaping_round_trips_through_parsing() {
    assert_eq!(escape("a&b<c>d\"e'f"), "a&amp;b&lt;c&gt;d&quot;e&apos;f");
    for text in [
        "",
        "plain",
        "<b>not bold</b>",
        "&amp; already & escaped &lt;",
        "quote \" and 'apostrophe'",
        "<img src=\"x\"/> & <a href=\"y\">",
        "line\nbreak <br/> stays",
        "\u{20ac} &#38;",
    ] {
        let parsed = parse(&escape(text));
        assert_eq!(parsed.plain(), text, "{text:?}");
        assert!(parsed.images.is_empty());
        assert_eq!(to_plain(&escape(text)), text);
    }
}

#[test]
fn the_empty_body_has_no_spans() {
    assert_eq!(parse(""), Body::default());
    assert_eq!(parse("<b></b>"), Body::default());
}
