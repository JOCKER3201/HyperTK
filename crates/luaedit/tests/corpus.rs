// HyperTK, no upstream counterpart.
//
// Round trip over the fixture corpus: parsing keeps every byte, and the
// top-level statements are in order and cover all code.

use hypertk_luaedit::{Arg, Document, StatementKind};

const FIXTURES: [(&str, usize); 11] = [
    ("hyperwm.lua", 16),
    ("hyper-shell.lua", 1),
    ("hyperde.lua", 3),
    ("90-migrated-from-dconf.lua", 8),
    ("long-brackets.lua", 6),
    ("escapes.lua", 2),
    ("numbers.lua", 2),
    ("global.lua", 9),
    ("calls.lua", 16),
    ("functions.lua", 7),
    ("edge-mix.lua", 9),
];

fn fixture(name: &str) -> Vec<u8> {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

#[test]
fn corpus_round_trips_byte_identical() {
    for (name, _) in FIXTURES {
        let bytes = fixture(name);
        let doc = Document::parse_bytes(bytes.clone()).unwrap_or_else(|e| panic!("{name}: {e}"));
        assert_eq!(doc.text().as_bytes(), bytes.as_slice(), "{name}");
        let again = Document::parse(doc.text().to_owned()).unwrap();
        assert_eq!(again.text(), doc.text(), "{name}");
    }
}

#[test]
fn statements_are_in_order_and_cover_all_code() {
    for (name, count) in FIXTURES {
        let doc = Document::parse_bytes(fixture(name)).unwrap();
        let text = doc.text();
        let stmts = doc.statements();
        assert_eq!(stmts.len(), count, "{name}: statement count");
        let mut pos = 0;
        for (n, s) in stmts.iter().enumerate() {
            assert_eq!(s.id.0 as usize, n, "{name}");
            assert!(
                s.span.start >= pos && s.span.start < s.span.end,
                "{name}: statement {n}"
            );
            assert_eq!(
                s.first_line,
                doc.line_of(s.span.start),
                "{name}: statement {n}"
            );
            // Between statements there is only whitespace and comments.
            let gap = Document::parse(text[pos..s.span.start].to_owned()).unwrap();
            assert!(
                gap.statements().is_empty(),
                "{name}: code before statement {n}"
            );
            // Each statement parses on its own as exactly one statement.
            let alone = Document::parse(text[s.span.start..s.span.end].to_owned())
                .unwrap_or_else(|e| panic!("{name}: statement {n}: {e}"));
            assert_eq!(alone.statements().len(), 1, "{name}: statement {n}");
            if let StatementKind::Call {
                arg: Arg::Table(t), ..
            } = &s.kind
            {
                assert!(
                    text[t.start..t.end].starts_with('{') && text[t.start..t.end].ends_with('}')
                );
            }
            pos = s.span.end;
        }
        let tail = Document::parse(text[pos..].to_owned()).unwrap();
        assert!(
            tail.statements().is_empty(),
            "{name}: code after the last statement"
        );
    }
}

#[test]
fn settings_calls_are_recognised() {
    let doc = Document::parse_bytes(fixture("hyperwm.lua")).unwrap();
    let callees: Vec<(u32, &str)> = doc
        .statements()
        .iter()
        .filter_map(|s| match &s.kind {
            StatementKind::Call { callee, .. } => Some((s.first_line, callee.as_str())),
            StatementKind::Other => None,
        })
        .collect();
    assert_eq!(callees[0], (4, "hyperwm.config"));
    assert!(callees.contains(&(35, "hyperwm.monitor")));
    assert!(callees.contains(&(38, "hyperwm.bind")));
    assert!(callees.contains(&(57, "hyperwm.on")));
    let calls = doc
        .statements()
        .iter()
        .filter(|s| matches!(s.kind, StatementKind::Call { .. }))
        .count();
    assert_eq!(calls, 12);
}
