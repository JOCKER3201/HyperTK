// HyperTK, no upstream counterpart.
//
// Lookups and edits: literal edits change only their span, insertion,
// appending and removal keep valid syntax, computed values are refused,
// and verify rejects changes outside the spans.

use hypertk_luaedit::{
    Computed, Document, Edit, EditError, EntryLookup, KeyRules, LeafOracle, Literal, LiteralKind,
    Lookup, ParseError, Placement, Quote, SettingQuery, Span, StatementKind, ValueSite,
    VerifyError, verify,
};

/// Leaves named by dotted paths; map keys that contain dots use `|`.
struct Leaves(&'static [&'static str]);

impl LeafOracle for Leaves {
    fn is_leaf(&self, path: &[String]) -> bool {
        self.0.contains(&path.join("|").as_str())
    }
}

const WM_LEAVES: Leaves = Leaves(&["general|col|active_border", "misc|layers"]);
const DE_LEAVES: Leaves = Leaves(&["standalone_compositor", "background|never_stop"]);
const NO_LEAVES: Leaves = Leaves(&[]);

fn wm_rules() -> KeyRules {
    KeyRules {
        separators: vec![':'],
        dotted_string_keys: true,
    }
}

fn path(s: &str) -> Vec<String> {
    s.split('|').map(str::to_owned).collect()
}

fn fixture(name: &str) -> String {
    let path = format!("{}/tests/fixtures/{name}", env!("CARGO_MANIFEST_DIR"));
    std::fs::read_to_string(&path).unwrap_or_else(|e| panic!("{path}: {e}"))
}

fn parse(text: &str) -> Document {
    Document::parse(text.to_owned()).unwrap_or_else(|e| panic!("{e}: {text}"))
}

fn find(
    doc: &Document,
    line: u32,
    callee: &str,
    p: &str,
    rules: &KeyRules,
    leaves: &dyn LeafOracle,
) -> Lookup {
    let path = path(p);
    doc.find_setting(&SettingQuery {
        line,
        callee,
        path: &path,
        rules,
        leaves,
    })
}

fn site(
    doc: &Document,
    line: u32,
    callee: &str,
    p: &str,
    rules: &KeyRules,
    leaves: &dyn LeafOracle,
) -> ValueSite {
    match find(doc, line, callee, p, rules, leaves) {
        Lookup::Literal(site) => site,
        other => panic!("{p}: expected a literal, got {other:?}"),
    }
}

fn value_text<'a>(doc: &'a Document, site: &ValueSite) -> &'a str {
    &doc.text()[site.value.start..site.value.end]
}

/// Applies one edit, verifies it and returns the new document.
fn apply_verified(doc: &Document, edit: &Edit) -> Document {
    let new = doc.apply(std::slice::from_ref(edit)).unwrap();
    verify(doc.text(), &new, std::slice::from_ref(edit)).unwrap_or_else(|e| panic!("{e}:\n{new}"));
    parse(&new)
}

/// Replaces a literal; checks that only its span changed and that a new
/// lookup finds the new spelling.
#[allow(clippy::too_many_arguments)]
fn replace_case(
    doc: &Document,
    line: u32,
    callee: &str,
    p: &str,
    rules: &KeyRules,
    leaves: &dyn LeafOracle,
    value: Literal,
    expected: &str,
) -> Document {
    let old = site(doc, line, callee, p, rules, leaves);
    let edit = doc.replace_value(&old, &value).unwrap();
    assert_eq!(edit.span, old.value, "{p}");
    let new = apply_verified(doc, &edit);
    let text = new.text();
    assert_eq!(
        &text[..old.value.start],
        &doc.text()[..old.value.start],
        "{p}: prefix"
    );
    assert_eq!(
        &text[old.value.start + expected.len()..],
        &doc.text()[old.value.end..],
        "{p}: suffix"
    );
    let again = site(&new, line, callee, p, rules, leaves);
    assert_eq!(value_text(&new, &again), expected, "{p}");
    new
}

#[test]
fn literal_edits_change_only_their_span() {
    let rules = wm_rules();
    let doc = parse(&fixture("hyperwm.lua"));
    let cases: Vec<(&str, Literal, &str)> = vec![
        ("general|gaps_in", Literal::Int(7), "7"),
        ("general|gaps_out", Literal::Int(-3), "-3"),
        (
            "general|layout",
            Literal::Str("master".into()),
            "\"master\"",
        ),
        (
            "general|col|inactive_border",
            Literal::Int(0x11223344),
            "0x11223344",
        ),
        (
            "general|col|active_border",
            Literal::Array(vec![
                Literal::Str("0xffffffff".into()),
                Literal::Str("0xff000000".into()),
            ]),
            "{ \"0xffffffff\", \"0xff000000\" }",
        ),
        ("decoration|active_opacity", Literal::Float(0.5), "0.5"),
        ("decoration|inactive_opacity", Literal::Float(1.0), "1.0"),
        ("decoration|blur|enabled", Literal::Bool(false), "false"),
        ("decoration|blur|passes", Literal::Int(3), "3"),
        ("input|kb_layout", Literal::Str("de".into()), "\"de\""),
        ("input|follow_mouse", Literal::Int(2), "2"),
        ("input|sensitivity", Literal::Float(0.25), "0.25"),
        (
            "input|touchpad|natural_scroll",
            Literal::Bool(false),
            "false",
        ),
        ("misc|disable_autoreload", Literal::Bool(true), "true"),
        ("misc|force_default_wallpaper", Literal::Nil, "nil"),
    ];
    for (p, value, expected) in cases {
        replace_case(
            &doc,
            4,
            "hyperwm.config",
            p,
            &rules,
            &WM_LEAVES,
            value,
            expected,
        );
    }

    // Kinds as found.
    let s = site(
        &doc,
        4,
        "hyperwm.config",
        "input|sensitivity",
        &rules,
        &WM_LEAVES,
    );
    assert_eq!(
        (s.kind, value_text(&doc, &s)),
        (LiteralKind::Float, "-0.25")
    );
    let s = site(
        &doc,
        4,
        "hyperwm.config",
        "general|col|active_border",
        &rules,
        &WM_LEAVES,
    );
    assert_eq!(s.kind, LiteralKind::Table);
    let s = site(
        &doc,
        4,
        "hyperwm.config",
        "general|gaps_out",
        &rules,
        &WM_LEAVES,
    );
    assert_eq!(&doc.text()[s.field.start..s.field.end], "gaps_out = 10,");
    assert_eq!(s.line, 7);

    // The data files.
    let shell = parse(&fixture("hyper-shell.lua"));
    let plain = KeyRules::default();
    replace_case(
        &shell,
        2,
        "hypershell.config",
        "dark_mode",
        &plain,
        &NO_LEAVES,
        Literal::Bool(false),
        "false",
    );
    replace_case(
        &shell,
        2,
        "hypershell.config",
        "notifications|apps|org.example.App|enable",
        &plain,
        &NO_LEAVES,
        Literal::Bool(true),
        "true",
    );
    replace_case(
        &shell,
        2,
        "hypershell.config",
        "idle|dim_ac",
        &plain,
        &NO_LEAVES,
        Literal::Int(300),
        "300",
    );
    let de = parse(&fixture("hyperde.lua"));
    replace_case(
        &de,
        2,
        "hyperde.config",
        "background|never_stop",
        &plain,
        &DE_LEAVES,
        Literal::Array(vec![Literal::Str("a".into()), Literal::Str("b".into())]),
        "{ \"a\", \"b\" }",
    );
    replace_case(
        &de,
        2,
        "hyperde.config",
        "portal|screencopy|max_fps",
        &plain,
        &DE_LEAVES,
        Literal::Int(60),
        "60",
    );
}

#[test]
fn string_quotes_and_escapes_follow_the_old_value() {
    let doc = parse("hypershell.config{ a = 'x', b = \"y\", c = [[z]] }\n");
    let plain = KeyRules::default();
    replace_case(
        &doc,
        1,
        "hypershell.config",
        "a",
        &plain,
        &NO_LEAVES,
        Literal::Str("it's".into()),
        "'it\\'s'",
    );
    replace_case(
        &doc,
        1,
        "hypershell.config",
        "b",
        &plain,
        &NO_LEAVES,
        Literal::Str("say \"hi\"\n".into()),
        "\"say \\\"hi\\\"\\n\"",
    );
    // A long string becomes a quoted string with the nearest string's quote.
    replace_case(
        &doc,
        1,
        "hypershell.config",
        "c",
        &plain,
        &NO_LEAVES,
        Literal::Str("w".into()),
        "\"w\"",
    );
}

#[test]
fn computed_values_are_refused_with_their_reason() {
    let src = "\
local g = 4
hyperwm.config{ general = { gaps_in = g } }
hyperwm.config{ general = { gaps_in = math.floor(2.5) } }
hyperwm.config{ general = { gaps_in = 2 + 2 } }
hyperwm.config{ general = { layout = \"dw\" .. \"indle\" } }
hyperwm.config{ general = { gaps_in = function() return 1 end } }
hyperwm.config{ general = { [g] = 1 } }
hyperwm.config{ general = { gaps_in = ... } }
hyperwm.config(make())
if g then hyperwm.config{ general = { gaps_in = 1 } } end
for i = 1, 2 do hyperwm.config{ general = { gaps_in = i } } end
local function f() hyperwm.config{ general = { gaps_in = 1 } } end
pcall(hyperwm.config, { general = { gaps_in = 1 } })
hyperwm.config{ general = g }
hyperwm.config{ general = { col = { active_border = { \"0xffffffff\", g } } } }
hyperwm.config{ general = { gaps_in = -g } }
hyperwm.config{ general = { gaps_in = (1) } }
hyperwm.config{ general = { gaps_in = t.x } }
hyperwm.config{ general = { gaps_in = obj:get() } }
hyperwm.config{ general = { gaps_in = 1, [g] = 2 } }
hyperwm.config{ general = { layout = \"a\" .. g, gaps_in = not g } }
";
    let doc = parse(src);
    let rules = wm_rules();
    let cases = [
        (2, "general|gaps_in", Computed::Variable, "g"),
        (3, "general|gaps_in", Computed::Call, "math.floor(2.5)"),
        (4, "general|gaps_in", Computed::Operator, "2 + 2"),
        (
            5,
            "general|layout",
            Computed::Concatenation,
            "\"dw\" .. \"indle\"",
        ),
        (
            6,
            "general|gaps_in",
            Computed::Function,
            "function() return 1 end",
        ),
        (7, "general|gaps_in", Computed::ComputedKey, "g"),
        (8, "general|gaps_in", Computed::VarArgs, "..."),
        (9, "general|gaps_in", Computed::NotATableArgument, "make()"),
        (
            10,
            "general|gaps_in",
            Computed::NotTopLevel,
            "hyperwm.config",
        ),
        (
            11,
            "general|gaps_in",
            Computed::NotTopLevel,
            "hyperwm.config",
        ),
        (
            12,
            "general|gaps_in",
            Computed::NotTopLevel,
            "hyperwm.config",
        ),
        (
            13,
            "general|gaps_in",
            Computed::NotTopLevel,
            "hyperwm.config",
        ),
        (14, "general|gaps_in", Computed::Variable, "g"),
        (15, "general|col|active_border", Computed::Variable, "g"),
        (16, "general|gaps_in", Computed::Operator, "-g"),
        (17, "general|gaps_in", Computed::Operator, "(1)"),
        (18, "general|gaps_in", Computed::Variable, "t.x"),
        (19, "general|gaps_in", Computed::Call, "obj:get()"),
        (20, "general|gaps_in", Computed::ComputedKey, "g"),
        (21, "general|layout", Computed::Concatenation, "\"a\" .. g"),
        (21, "general|gaps_in", Computed::Operator, "not g"),
    ];
    for (line, p, reason, code) in cases {
        match find(&doc, line, "hyperwm.config", p, &rules, &WM_LEAVES) {
            Lookup::Computed { span, reason: r } => {
                assert_eq!(r, reason, "line {line}");
                assert_eq!(&src[span.start..span.end], code, "line {line}");
            }
            other => panic!("line {line}: expected computed, got {other:?}"),
        }
    }
    // A computed value cannot be replaced.
    let at = src.find("gaps_in = g }").unwrap();
    let s = ValueSite {
        stmt: doc.statements()[1].id,
        field: Span {
            start: at,
            end: at + 11,
        },
        value: Span {
            start: at + 10,
            end: at + 11,
        },
        kind: LiteralKind::Int,
        line: 2,
    };
    assert_eq!(&src[s.value.start..s.value.end], "g");
    assert_eq!(
        doc.replace_value(&s, &Literal::Int(1)),
        Err(EditError::NotEditable(Computed::Variable))
    );
}

#[test]
fn constructor_semantics_and_key_spellings() {
    let rules = wm_rules();
    let src = "\
hyperwm.config{ general = { gaps_in = 1, gaps_in = 2 } }
hyperwm.config{ general = { gaps_in = 1 }, general = { border_size = 2 } }
hyperwm.config{ general = { gaps_in = 1 }, [\"general.gaps_in\"] = 3 }
hyperwm.config{ [\"general:gaps_in\"] = 4, general = { gaps_in = 5 } }
hyperwm.config{ [\"general:col.active_border\"] = { \"0xff000000\" } }
hyperwm.config{ general = { [\"gaps_in\"] = 6, gaps_in = 7, [\"gaps_in\"] = 8 } }
hyperwm.config{ a = 1 } hyperwm.config{ a = 2 }
";
    let doc = parse(src);
    // The last duplicate key wins.
    let s = site(
        &doc,
        1,
        "hyperwm.config",
        "general|gaps_in",
        &rules,
        &WM_LEAVES,
    );
    assert_eq!(value_text(&doc, &s), "2");
    let new = replace_case(
        &doc,
        1,
        "hyperwm.config",
        "general|gaps_in",
        &rules,
        &WM_LEAVES,
        Literal::Int(9),
        "9",
    );
    assert!(
        new.text()
            .starts_with("hyperwm.config{ general = { gaps_in = 1, gaps_in = 9 } }")
    );
    // A later duplicate section discards the earlier one.
    assert!(matches!(
        find(
            &doc,
            2,
            "hyperwm.config",
            "general|gaps_in",
            &rules,
            &WM_LEAVES
        ),
        Lookup::NotInStatement { .. }
    ));
    assert_eq!(
        value_text(
            &doc,
            &site(
                &doc,
                2,
                "hyperwm.config",
                "general|border_size",
                &rules,
                &WM_LEAVES
            )
        ),
        "2"
    );
    // Different spellings of one path: a Lua table keeps no insertion
    // order, and HyperWM applies its keys sorted bytewise, so the greatest
    // raw key wins ("general" < "general.gaps_in" < "general:gaps_in").
    assert_eq!(
        value_text(
            &doc,
            &site(
                &doc,
                3,
                "hyperwm.config",
                "general|gaps_in",
                &rules,
                &WM_LEAVES
            )
        ),
        "3"
    );
    assert_eq!(
        value_text(
            &doc,
            &site(
                &doc,
                4,
                "hyperwm.config",
                "general|gaps_in",
                &rules,
                &WM_LEAVES
            )
        ),
        "4"
    );
    let s = site(
        &doc,
        5,
        "hyperwm.config",
        "general|col|active_border",
        &rules,
        &WM_LEAVES,
    );
    assert_eq!(
        (s.kind, value_text(&doc, &s)),
        (LiteralKind::Table, "{ \"0xff000000\" }")
    );
    // `x` and `["x"]` are the same key.
    assert_eq!(
        value_text(
            &doc,
            &site(
                &doc,
                6,
                "hyperwm.config",
                "general|gaps_in",
                &rules,
                &WM_LEAVES
            )
        ),
        "8"
    );
    // Two calls on one line.
    match find(&doc, 7, "hyperwm.config", "a", &rules, &WM_LEAVES) {
        Lookup::Ambiguous { candidates } => assert_eq!(candidates.len(), 2),
        other => panic!("{other:?}"),
    }
    // Without dotted string keys, ["general.gaps_in"] is one segment.
    let plain = KeyRules {
        separators: vec![':'],
        dotted_string_keys: false,
    };
    assert_eq!(
        value_text(
            &doc,
            &site(
                &doc,
                3,
                "hyperwm.config",
                "general|gaps_in",
                &plain,
                &WM_LEAVES
            )
        ),
        "1"
    );
    assert_eq!(
        value_text(
            &doc,
            &site(
                &doc,
                3,
                "hyperwm.config",
                "general.gaps_in",
                &plain,
                &WM_LEAVES
            )
        ),
        "3"
    );
    // The fixture's ':' and dotted keys.
    let wm = parse(&fixture("hyperwm.lua"));
    let s = site(
        &wm,
        4,
        "hyperwm.config",
        "input|kb_layout",
        &rules,
        &WM_LEAVES,
    );
    assert_eq!(
        &wm.text()[s.field.start..s.field.end],
        "[\"input:kb_layout\"] = \"us\","
    );
    let s = site(
        &wm,
        4,
        "hyperwm.config",
        "input|follow_mouse",
        &rules,
        &WM_LEAVES,
    );
    assert_eq!(
        &wm.text()[s.field.start..s.field.end],
        "[\"input.follow_mouse\"] = 1,"
    );
}

#[test]
fn two_config_calls_in_one_file() {
    let rules = wm_rules();
    let doc = parse(&fixture("90-migrated-from-dconf.lua"));
    let mut text = doc.text().to_owned();
    text.push_str("hyperwm.config{\n  general = {\n    gaps_in = 12,\n  },\n}\n");
    let doc = parse(&text);
    let first = site(
        &doc,
        4,
        "hyperwm.config",
        "general|gaps_in",
        &rules,
        &WM_LEAVES,
    );
    let second = site(
        &doc,
        27,
        "hyperwm.config",
        "general|gaps_in",
        &rules,
        &WM_LEAVES,
    );
    assert_eq!(
        (value_text(&doc, &first), value_text(&doc, &second)),
        ("3", "12")
    );
    assert!(matches!(
        find(
            &doc,
            27,
            "hyperwm.config",
            "decoration|rounding",
            &rules,
            &WM_LEAVES
        ),
        Lookup::NotInStatement { .. }
    ));
    assert!(matches!(
        find(
            &doc,
            5,
            "hyperwm.config",
            "general|gaps_in",
            &rules,
            &WM_LEAVES
        ),
        Lookup::NoStatement
    ));
    let last = doc.last_literal_call("hyperwm.config").unwrap();
    assert_eq!(doc.statements()[last.0 as usize].first_line, 27);
    let edited = replace_case(
        &doc,
        27,
        "hyperwm.config",
        "general|gaps_in",
        &rules,
        &WM_LEAVES,
        Literal::Int(1),
        "1",
    );
    // The first call is untouched.
    assert_eq!(
        value_text(
            &edited,
            &site(
                &edited,
                4,
                "hyperwm.config",
                "general|gaps_in",
                &rules,
                &WM_LEAVES
            )
        ),
        "3"
    );
}

#[test]
fn insertion_goes_into_the_right_nested_section() {
    let rules = wm_rules();
    let doc = parse(&fixture("hyperwm.lua"));
    let insert = |doc: &Document, p: &str, v: Literal| {
        let edit = doc
            .insert_setting("hyperwm.config", &path(p), &v, &rules, &WM_LEAVES)
            .unwrap();
        apply_verified(doc, &edit)
    };

    // An existing multi-line section: after its last field, same indentation.
    let new = insert(&doc, "general|resize_on_border", Literal::Bool(true));
    assert!(
        new.text().contains(
            "      inactive_border = 0xff595959,\n    },\n    resize_on_border = true,\n  },"
        ),
        "{}",
        new.text()
    );
    let s = site(
        &new,
        4,
        "hyperwm.config",
        "general|resize_on_border",
        &rules,
        &WM_LEAVES,
    );
    assert_eq!(value_text(&new, &s), "true");

    // An inline section stays inline.
    let new = insert(&doc, "decoration|blur|xray", Literal::Bool(false));
    assert!(
        new.text()
            .contains("blur = { enabled = true, size = 6, passes = 2, xray = false },")
    );

    // A missing nested section is created with the neighbours' indentation.
    let new = insert(&doc, "decoration|shadow|range", Literal::Int(4));
    assert!(
        new.text().contains("    blur = { enabled = true, size = 6, passes = 2 },\n    shadow = {\n      range = 4,\n    },\n  },"),
        "{}",
        new.text()
    );
    assert_eq!(
        value_text(
            &new,
            &site(
                &new,
                4,
                "hyperwm.config",
                "decoration|shadow|range",
                &rules,
                &WM_LEAVES
            )
        ),
        "4"
    );

    // A new top-level section.
    let new = insert(&doc, "cursor|inactive_timeout", Literal::Float(2.0));
    assert!(
        new.text()
            .contains("  cursor = {\n    inactive_timeout = 2.0,\n  },\n}\n"),
        "{}",
        new.text()
    );

    // A last field without separator and with a comment keeps the comment.
    let src = "hyperwm.config{\n  general = {\n    gaps_in = 5 -- inner\n  }\n}\n";
    let new = insert(&parse(src), "general|gaps_out", Literal::Int(9));
    assert_eq!(
        new.text(),
        "hyperwm.config{\n  general = {\n    gaps_in = 5, -- inner\n    gaps_out = 9\n  }\n}\n"
    );

    // An empty table.
    let new = insert(
        &parse("hyperwm.config{}\n"),
        "general|gaps_in",
        Literal::Int(1),
    );
    assert_eq!(new.text(), "hyperwm.config{ general = { gaps_in = 1 } }\n");

    // A map key in the shell's file.
    let shell = parse(&fixture("hyper-shell.lua"));
    let plain = KeyRules::default();
    let p = vec![
        "notifications".to_owned(),
        "apps".to_owned(),
        "org.other.App".to_owned(),
        "enable".to_owned(),
    ];
    let edit = shell
        .insert_setting(
            "hypershell.config",
            &p,
            &Literal::Bool(true),
            &plain,
            &NO_LEAVES,
        )
        .unwrap();
    let new = apply_verified(&shell, &edit);
    assert!(new.text().contains(
        "apps = { [\"org.example.App\"] = { enable = false }, [\"org.other.App\"] = { enable = true } } },"
    ));
}

#[test]
fn insertion_without_a_literal_call_appends_one() {
    let rules = wm_rules();
    let doc = parse("-- nothing yet\nlocal x = 1");
    let edit = doc
        .insert_setting(
            "hyperwm.config",
            &path("general|gaps_in"),
            &Literal::Int(3),
            &rules,
            &WM_LEAVES,
        )
        .unwrap();
    let new = apply_verified(&doc, &edit);
    assert_eq!(
        new.text(),
        "-- nothing yet\nlocal x = 1\nhyperwm.config{\n  general = {\n    gaps_in = 3,\n  },\n}\n"
    );
    // A shadowing later key, or a section set by code, also appends.
    for src in [
        "hyperwm.config{ general = { gaps_in = 1 }, [\"general.border_size\"] = 2 }\n",
        "hyperwm.config{ general = g }\n",
    ] {
        let doc = parse(src);
        let edit = doc
            .insert_setting(
                "hyperwm.config",
                &path("general|border_size"),
                &Literal::Int(3),
                &rules,
                &WM_LEAVES,
            )
            .unwrap();
        assert_eq!(edit.span.start, src.len(), "{src}");
        let new = apply_verified(&doc, &edit);
        let last = new.statements().last().unwrap();
        let s = site(
            &new,
            last.first_line,
            "hyperwm.config",
            "general|border_size",
            &rules,
            &WM_LEAVES,
        );
        assert_eq!(value_text(&new, &s), "3");
    }
    // An empty path has no insertion point.
    assert_eq!(
        doc.insert_setting("hyperwm.config", &[], &Literal::Int(3), &rules, &WM_LEAVES),
        Err(EditError::NoInsertionPoint)
    );
}

#[test]
fn appending_calls_and_statements() {
    let doc = parse(&fixture("hyperwm.lua"));
    let bind = Literal::Table(vec![
        ("keys".to_owned(), Literal::Str("SUPER + B".to_owned())),
        ("dispatcher".to_owned(), Literal::Str("exec".to_owned())),
    ]);
    let edit = doc
        .append_call(
            "hyperwm.bind",
            &bind,
            Placement::AfterLastCallOf("hyperwm.bind".to_owned()),
        )
        .unwrap();
    let new = apply_verified(&doc, &edit);
    assert_eq!(new.statements().len(), doc.statements().len() + 1);
    assert!(new.text().contains(
        "hyperwm.bind{ keys = \"SUPER + M\", dispatcher = \"exit\" }\nhyperwm.bind{ keys = \"SUPER + B\", dispatcher = \"exec\" }\n"
    ));
    let added = new
        .statements()
        .iter()
        .find(|s| s.first_line == 42)
        .unwrap();
    assert!(matches!(&added.kind, StatementKind::Call { callee, .. } if callee == "hyperwm.bind"));
    match new.find_entry(42, "hyperwm.bind") {
        EntryLookup::Literal(entry) => {
            let Lookup::Literal(s) = new.find_entry_field(&entry, "keys") else {
                panic!()
            };
            assert_eq!(value_text(&new, &s), "\"SUPER + B\"");
        }
        other => panic!("{other:?}"),
    }

    // At the end; no callee yet falls back to the end.
    let edit = doc
        .append_call(
            "hyperwm.remove",
            &Literal::Str("x".to_owned()),
            Placement::AfterLastCallOf("hyperwm.remove".to_owned()),
        )
        .unwrap();
    let new = apply_verified(&doc, &edit);
    assert!(
        new.text()
            .ends_with("hyperwm.on(\"monitor.added\", on_monitor_added)\nhyperwm.remove(\"x\")\n")
    );
    let edit = doc
        .append_statement(
            "hyperwm.remove(\"binds\", { keys = \"SUPER + Q\" })",
            Placement::End,
        )
        .unwrap();
    let new = apply_verified(&doc, &edit);
    assert!(
        new.text()
            .ends_with("on_monitor_added)\nhyperwm.remove(\"binds\", { keys = \"SUPER + Q\" })\n")
    );

    // A file without a final newline, and one ending in `return`.
    let doc = parse("x = 1");
    let new = apply_verified(
        &doc,
        &doc.append_statement("y = 2", Placement::End).unwrap(),
    );
    assert_eq!(new.text(), "x = 1\ny = 2\n");
    let doc = parse("x = 1\nreturn x\n");
    let new = apply_verified(
        &doc,
        &doc.append_statement("y = 2", Placement::End).unwrap(),
    );
    assert_eq!(new.text(), "x = 1\ny = 2\nreturn x\n");
}

#[test]
fn removing_fields_and_statements_keeps_valid_syntax() {
    let rules = wm_rules();
    let doc = parse(&fixture("hyperwm.lua"));
    let remove = |doc: &Document, p: &str| {
        let s = site(doc, 4, "hyperwm.config", p, &rules, &WM_LEAVES);
        let new = apply_verified(doc, &doc.remove_field(&s).unwrap());
        assert!(matches!(
            find(&new, 4, "hyperwm.config", p, &rules, &WM_LEAVES),
            Lookup::NotInStatement { .. }
        ));
        new
    };
    // A field alone on its line goes with its line and its comment.
    let new = remove(&doc, "general|gaps_out");
    assert!(
        new.text()
            .contains("    gaps_in = 5,\n    border_size = 2,\n")
    );
    assert!(!new.text().contains("outer gaps"));
    // Inline fields.
    let new = remove(&doc, "decoration|blur|size");
    assert!(
        new.text()
            .contains("blur = { enabled = true, passes = 2 },")
    );
    let new = remove(&doc, "decoration|blur|passes");
    assert!(new.text().contains("blur = { enabled = true, size = 6 },"));
    let new = remove(&doc, "misc|force_default_wallpaper");
    assert!(
        new.text()
            .contains("misc = { disable_autoreload = false },")
    );
    let new = remove(&doc, "misc|disable_autoreload");
    assert!(
        new.text()
            .contains("misc = { force_default_wallpaper = 0 },")
    );
    // The last field of a multi-line table without a separator.
    let src = "hyperwm.config{\n  a = 1,\n  b = 2 -- two\n}\n";
    let doc2 = parse(src);
    let s = site(&doc2, 1, "hyperwm.config", "b", &rules, &NO_LEAVES);
    let new = apply_verified(&doc2, &doc2.remove_field(&s).unwrap());
    assert_eq!(new.text(), "hyperwm.config{\n  a = 1,\n}\n");
    let s = site(&doc2, 1, "hyperwm.config", "a", &rules, &NO_LEAVES);
    let new = apply_verified(&doc2, &doc2.remove_field(&s).unwrap());
    assert_eq!(new.text(), "hyperwm.config{\n  b = 2 -- two\n}\n");
    // The only field.
    let doc3 = parse("hyperwm.config{ a = 1 }");
    let s = site(&doc3, 1, "hyperwm.config", "a", &rules, &NO_LEAVES);
    assert_eq!(
        apply_verified(&doc3, &doc3.remove_field(&s).unwrap()).text(),
        "hyperwm.config{ }"
    );

    // Statements.
    let monitor = doc
        .statements()
        .iter()
        .find(|s| s.first_line == 36)
        .unwrap()
        .id;
    let new = apply_verified(&doc, &doc.remove_statement(monitor).unwrap());
    assert_eq!(new.statements().len(), doc.statements().len() - 1);
    assert!(!new.text().contains("Example Display"));
    assert!(new.text().contains("scale = 1 }\n\nhyperwm.bind(mod"));
    let doc4 = parse("a = 1 b() c = 2 -- note\nd = 3\n");
    let b = doc4.statements()[1].id;
    assert_eq!(
        apply_verified(&doc4, &doc4.remove_statement(b).unwrap()).text(),
        "a = 1 c = 2 -- note\nd = 3\n"
    );
    let c = doc4.statements()[2].id;
    assert_eq!(
        apply_verified(&doc4, &doc4.remove_statement(c).unwrap()).text(),
        "a = 1 b()\nd = 3\n"
    );
}

#[test]
fn list_entries_and_their_fields() {
    let de = parse(&fixture("hyperde.lua"));
    let entry = match de.find_entry(11, "hyperde.service") {
        EntryLookup::Literal(e) => e,
        other => panic!("{other:?}"),
    };
    assert_eq!(entry.line, 11);
    let Lookup::Literal(name) = de.find_entry_field(&entry, "name") else {
        panic!()
    };
    assert_eq!(value_text(&de, &name), "\"x\"");
    let Lookup::Literal(command) = de.find_entry_field(&entry, "command") else {
        panic!()
    };
    assert_eq!(
        (command.kind, value_text(&de, &command)),
        (LiteralKind::Table, "{ \"x\", \"--flag\" }")
    );
    assert!(matches!(
        de.find_entry_field(&entry, "missing"),
        Lookup::NotInStatement { .. }
    ));
    let edit = de
        .replace_value(&name, &Literal::Str("renamed".to_owned()))
        .unwrap();
    let new = apply_verified(&de, &edit);
    assert!(
        new.text()
            .contains("hyperde.service{ name = \"renamed\", command")
    );
    assert!(matches!(
        de.find_entry(1, "hyperde.service"),
        EntryLookup::NoStatement
    ));
    assert_eq!(de.last_call("hyperde.service").map(|s| s.0), Some(2));

    let wm = parse(&fixture("hyperwm.lua"));
    assert!(matches!(
        wm.find_entry(38, "hyperwm.bind"),
        EntryLookup::Computed {
            reason: Computed::NotATableArgument,
            ..
        }
    ));
    assert!(matches!(
        wm.find_entry(44, "hyperwm.bind"),
        EntryLookup::Computed {
            reason: Computed::NotTopLevel,
            ..
        }
    ));
    assert!(matches!(
        wm.find_entry(41, "hyperwm.bind"),
        EntryLookup::Literal(_)
    ));
    assert_eq!(
        wm.last_literal_call("hyperwm.bind")
            .map(|s| wm.statements()[s.0 as usize].first_line),
        Some(41)
    );
}

#[test]
fn style_detection() {
    let doc = parse(
        "x = { 'a', 'b' }\nhyperwm.config{\n    general = {\n        gaps_in = 1,\n    },\n}\n",
    );
    let style = doc.style_at(doc.text().find("'a'").unwrap());
    assert!(matches!(style.quote, Quote::Single));
    assert_eq!(style.indent, "    ");
    assert!(style.inline_tables);
    let inner = doc.text().find("gaps_in").unwrap();
    assert!(!doc.style_at(inner).inline_tables);
    let tabs = parse(&fixture("edge-mix.lua"));
    assert_eq!(tabs.style_at(0).indent, "\t");
    assert!(matches!(
        parse("x = \"a\"").style_at(0).quote,
        Quote::Double
    ));
}

#[test]
fn edge_files_keep_lines_and_literals() {
    let rules = wm_rules();
    let doc = parse(&fixture("long-brackets.lua"));
    let s = site(&doc, 15, "hyperwm.config", "note", &rules, &NO_LEAVES);
    assert_eq!(
        (s.kind, value_text(&doc, &s)),
        (LiteralKind::Str, "[==[a]]b]==]")
    );
    replace_case(
        &doc,
        15,
        "hyperwm.config",
        "banner",
        &rules,
        &NO_LEAVES,
        Literal::Str("one".into()),
        "\"one\"",
    );

    let doc = parse(&fixture("numbers.lua"));
    let line = 8;
    for (p, text, kind) in [
        ("a", "-1", LiteralKind::Int),
        ("b", "0x10", LiteralKind::Int),
        ("c", "1e3", LiteralKind::Float),
        ("d", ".25", LiteralKind::Float),
        ("e", "0x1p4", LiteralKind::Float),
        ("f", "- 2", LiteralKind::Int),
    ] {
        let s = site(&doc, line, "hyperwm.config", p, &rules, &NO_LEAVES);
        assert_eq!((value_text(&doc, &s), s.kind), (text, kind), "{p}");
    }
    replace_case(
        &doc,
        line,
        "hyperwm.config",
        "b",
        &rules,
        &NO_LEAVES,
        Literal::Int(255),
        "0xff",
    );
    replace_case(
        &doc,
        line,
        "hyperwm.config",
        "f",
        &rules,
        &NO_LEAVES,
        Literal::Int(2),
        "2",
    );

    let doc = parse(&fixture("escapes.lua"));
    let s = site(
        &doc,
        16,
        "hypershell.config",
        "with \"quote\"",
        &KeyRules::default(),
        &NO_LEAVES,
    );
    assert_eq!(value_text(&doc, &s), "\"a\\tb\"");

    // CRLF line breaks count once, as in Lua.
    let doc = parse(&fixture("edge-mix.lua"));
    let s = site(
        &doc,
        6,
        "hyperwm.config",
        "general|border_size",
        &rules,
        &NO_LEAVES,
    );
    assert_eq!(s.line, 9);
    assert!(matches!(
        find(
            &doc,
            12,
            "hyperwm.config",
            "general|gaps_out",
            &rules,
            &NO_LEAVES
        ),
        Lookup::Computed {
            reason: Computed::NotTopLevel,
            ..
        }
    ));
    let new = replace_case(
        &doc,
        18,
        "hyperwm.config",
        "misc|vfr",
        &rules,
        &NO_LEAVES,
        Literal::Bool(false),
        "false",
    );
    assert!(new.text().ends_with("misc = { vfr = false } }"));
    let edit = doc
        .insert_setting(
            "hyperwm.config",
            &path("general|gaps_out"),
            &Literal::Int(2),
            &rules,
            &NO_LEAVES,
        )
        .unwrap();
    let new = apply_verified(&doc, &edit);
    assert!(
        new.text()
            .ends_with("hyperwm.config{ misc = { vfr = true }, general = { gaps_out = 2 } }")
    );
}

#[test]
fn refusals() {
    assert_eq!(
        Document::parse("x = [==[ never closed ]=]\n".to_owned()).unwrap_err(),
        ParseError::UnterminatedLongBracket { line: 1 }
    );
    assert_eq!(
        Document::parse("x = 1\n--[[ never closed\n".to_owned()).unwrap_err(),
        ParseError::UnterminatedLongBracket { line: 2 }
    );
    assert_eq!(
        Document::parse_bytes(b"x = 1\ny = '\xc3\x28'\n".to_vec()).unwrap_err(),
        ParseError::NotUtf8 { offset: 11 }
    );
    assert_eq!(
        Document::parse("x = \"\\q\"".to_owned()).unwrap_err(),
        ParseError::InvalidEscape { line: 1 }
    );
    assert_eq!(
        Document::parse("x = 0x".to_owned()).unwrap_err(),
        ParseError::InvalidNumber { line: 1 }
    );
    assert_eq!(
        Document::parse("x = { 1, 2\n".to_owned()).unwrap_err(),
        ParseError::UnbalancedBrackets { line: 1 }
    );
    assert_eq!(
        Document::parse("x = 1 !".to_owned()).unwrap_err(),
        ParseError::UnexpectedByte { line: 1 }
    );
    assert_eq!(
        Document::parse("x = 'abc\n".to_owned()).unwrap_err(),
        ParseError::UnterminatedString { line: 1 }
    );
}

#[test]
fn verify_rejects_changes_outside_the_spans() {
    let old = "x = 1 y = 2 -- note\nz = 3\n";
    let one = Edit {
        span: Span { start: 4, end: 5 },
        text: "7".to_owned(),
    };
    assert_eq!(
        verify(
            old,
            "x = 7 y = 2 -- note\nz = 3\n",
            std::slice::from_ref(&one)
        ),
        Ok(())
    );
    // A byte changed elsewhere.
    assert_eq!(
        verify(
            old,
            "x = 7 y = 2 -- nope\nz = 3\n",
            std::slice::from_ref(&one)
        ),
        Err(VerifyError::ChangedOutsideSpans { line: 1 })
    );
    assert_eq!(
        verify(
            old,
            "x = 7 y = 2 -- note\nz = 4\n",
            std::slice::from_ref(&one)
        ),
        Err(VerifyError::ChangedOutsideSpans { line: 2 })
    );
    // The edit opens a comment that swallows the rest of the line.
    let comment = Edit {
        span: Span { start: 4, end: 5 },
        text: "1 --".to_owned(),
    };
    assert_eq!(
        verify(old, "x = 1 -- y = 2 -- note\nz = 3\n", &[comment]),
        Err(VerifyError::ChangedOutsideSpans { line: 1 })
    );
    // The edit glues itself to the next token.
    let glue = Edit {
        span: Span { start: 6, end: 6 },
        text: "w".to_owned(),
    };
    assert_eq!(
        verify(old, "x = 1 wy = 2 -- note\nz = 3\n", &[glue]),
        Err(VerifyError::ChangedOutsideSpans { line: 1 })
    );
    // The result must parse.
    let broken = Edit {
        span: Span { start: 4, end: 5 },
        text: "(".to_owned(),
    };
    assert!(matches!(
        verify(old, "x = ( y = 2 -- note\nz = 3\n", &[broken]),
        Err(VerifyError::Reparse(_))
    ));
    // A new text that is not the old one with the edits applied.
    assert!(verify(old, "x = 7 y = 2 -- note\nz = 3\nw = 1\n", &[one]).is_err());
}

#[test]
fn provenance_line_is_where_lua_records_the_call() {
    // Lua 5.5 records a call at the line where its argument starts (the
    // `{`, `(` or string token), here line 2 for the first call; the
    // statement's first line selects it too.
    let rules = wm_rules();
    let src = "\
hyperwm.config
{
  general = { gaps_in = 3 },
}
hyperwm.bind
{ keys = \"SUPER + Q\", dispatcher = \"killactive\" }
if x then hyperwm.config
  { general = { gaps_in = 1 } } end
";
    let doc = parse(src);
    for line in [1, 2] {
        let s = site(
            &doc,
            line,
            "hyperwm.config",
            "general|gaps_in",
            &rules,
            &WM_LEAVES,
        );
        assert_eq!(value_text(&doc, &s), "3", "line {line}");
    }
    for line in [5, 6] {
        assert!(
            matches!(
                doc.find_entry(line, "hyperwm.bind"),
                EntryLookup::Literal(_)
            ),
            "line {line}"
        );
    }
    // The nested call is recorded at line 8, where its table starts.
    assert!(matches!(
        find(
            &doc,
            8,
            "hyperwm.config",
            "general|gaps_in",
            &rules,
            &WM_LEAVES
        ),
        Lookup::Computed {
            reason: Computed::NotTopLevel,
            ..
        }
    ));
    assert!(matches!(
        find(
            &doc,
            3,
            "hyperwm.config",
            "general|gaps_in",
            &rules,
            &WM_LEAVES
        ),
        Lookup::NoStatement
    ));
}

#[test]
fn another_call_at_the_same_line_is_ambiguous() {
    let rules = wm_rules();
    let src = "\
hyperwm.config{ a = 1 } if x then hyperwm.config{ a = 2 } end
hyperwm.config{ a = 3 } pcall(hyperwm.config, { a = 4 })
hyperwm.config{ a = 5 }
local c = hyperwm.config
hyperwm.config{ a = 6 }
";
    let doc = parse(src);
    for (line, candidates) in [(1, vec![0, 1]), (2, vec![2, 3])] {
        match find(&doc, line, "hyperwm.config", "a", &rules, &NO_LEAVES) {
            Lookup::Ambiguous { candidates: c } => {
                assert_eq!(c.iter().map(|s| s.0).collect::<Vec<_>>(), candidates)
            }
            other => panic!("line {line}: {other:?}"),
        }
    }
    // A reference on another line, even right before the call, is not one.
    for (line, value) in [(3, "5"), (5, "6")] {
        let s = site(&doc, line, "hyperwm.config", "a", &rules, &NO_LEAVES);
        assert_eq!(value_text(&doc, &s), value);
    }
}

#[test]
fn computed_keys_and_key_order() {
    let src = "\
hyperwm.config{ [k] = 1, general = { gaps_in = 2 } }
hypershell.config{ [k] = 1, idle = { dim_ac = 2 } }
hypershell.config{ idle = { dim_ac = 2 }, [k] = 1 }
";
    let doc = parse(src);
    // With separators or dotted keys a computed key may be another
    // spelling of the path, applied in an unknown order: computed.
    assert!(matches!(
        find(
            &doc,
            1,
            "hyperwm.config",
            "general|gaps_in",
            &wm_rules(),
            &WM_LEAVES
        ),
        Lookup::Computed {
            reason: Computed::ComputedKey,
            ..
        }
    ));
    // Without them it can only be the key itself, which a later field
    // replaces in the constructor.
    let plain = KeyRules::default();
    let s = site(
        &doc,
        2,
        "hypershell.config",
        "idle|dim_ac",
        &plain,
        &NO_LEAVES,
    );
    assert_eq!(value_text(&doc, &s), "2");
    assert!(matches!(
        find(
            &doc,
            3,
            "hypershell.config",
            "idle|dim_ac",
            &plain,
            &NO_LEAVES
        ),
        Lookup::Computed {
            reason: Computed::ComputedKey,
            ..
        }
    ));
    // Insertion follows the same order: a new field inside `general` would
    // lose to the later-sorting ["general:border_size"], so a call is
    // appended instead.
    let doc = parse(
        "hyperwm.config{\n  [\"general:border_size\"] = 1,\n  general = { gaps_in = 2 },\n}\n",
    );
    let edit = doc
        .insert_setting(
            "hyperwm.config",
            &path("general|border_size"),
            &Literal::Int(4),
            &wm_rules(),
            &WM_LEAVES,
        )
        .unwrap();
    assert_eq!(edit.span.start, doc.text().len());
}

#[test]
fn edits_never_run_two_statements_together() {
    // `x = y` followed by `(g)()` is one statement: `x = y(g)()`.
    let doc = parse("x = y\nf{};\n(g)()\n");
    let new = apply_verified(&doc, &doc.remove_statement(doc.statements()[1].id).unwrap());
    assert_eq!(new.text(), "x = y\n;\n(g)()\n");
    assert_eq!(new.statements().len(), 2);
    // Removing a statement whose neighbour cannot run into the next one
    // removes the line.
    let doc = parse("x = y;\nf{};\n(g)()\n");
    let new = apply_verified(&doc, &doc.remove_statement(doc.statements()[1].id).unwrap());
    assert_eq!(new.text(), "x = y;\n(g)()\n");

    // Appending after a call that ends in `;` and is followed by `(`.
    let doc = parse("hyperwm.bind{ a = 1 };\n(g)()\n");
    let edit = doc
        .append_statement(
            "hyperwm.bind{ b = 2 }",
            Placement::AfterLastCallOf("hyperwm.bind".to_owned()),
        )
        .unwrap();
    let new = apply_verified(&doc, &edit);
    assert_eq!(
        new.text(),
        "hyperwm.bind{ a = 1 };\nhyperwm.bind{ b = 2 };\n(g)()\n"
    );
    assert_eq!(new.statements().len(), 3);
    // The `;` goes before a trailing comment of the code.
    let edit = doc
        .append_statement(
            "hyperwm.bind{ b = 2 } -- added",
            Placement::AfterLastCallOf("hyperwm.bind".to_owned()),
        )
        .unwrap();
    let new = apply_verified(&doc, &edit);
    assert_eq!(
        new.text(),
        "hyperwm.bind{ a = 1 };\nhyperwm.bind{ b = 2 }; -- added\n(g)()\n"
    );
    // Code that starts with `(` after a statement that does not end in `;`.
    let doc = parse("x = y\n");
    let new = apply_verified(
        &doc,
        &doc.append_statement("(g)()", Placement::End).unwrap(),
    );
    assert_eq!(new.text(), "x = y\n;(g)()\n");
    assert_eq!(new.statements().len(), 2);

    // verify rejects an edit that merges two statements.
    let old = "x = y\nf{};\n(g)()\n";
    let merge = Edit {
        span: Span { start: 6, end: 11 },
        text: String::new(),
    };
    assert_eq!(
        verify(old, "x = y\n(g)()\n", &[merge]),
        Err(VerifyError::ChangedOutsideSpans { line: 1 })
    );
    let append = Edit {
        span: Span { start: 6, end: 6 },
        text: "(h)\n".to_owned(),
    };
    assert_eq!(
        verify(old, "x = y\n(h)\nf{};\n(g)()\n", &[append]),
        Err(VerifyError::ChangedOutsideSpans { line: 1 })
    );
}

#[test]
fn invalid_assignments_are_refused() {
    for src in ["f() = 1\n", "(a) = 1\n", "x, f() = 1, 2\n"] {
        assert_eq!(
            Document::parse(src.to_owned()).unwrap_err(),
            ParseError::UnexpectedToken { line: 1 },
            "{src}"
        );
    }
}
