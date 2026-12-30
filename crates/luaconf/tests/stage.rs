//! Records, settling, provenance and the list table of spec 2.5-2.7 and
//! 3.1. HyperTK, no upstream counterpart.

mod common;

use std::collections::BTreeMap;
use std::path::PathBuf;

use common::{locations, set_mode, tmp_dir, write_file};
use hypertk_luaconf::paths::Program;
use hypertk_luaconf::plan::{LayerKind, Plan, PlannedFile, Rank};
use hypertk_luaconf::report::ConfigError;
use hypertk_luaconf::stage::{
    Assembled, Combine, FileStatus, Generation, Identity, InFile, ListOp, ListOrder, ListSpec,
    Recorder,
};
use hypertk_luaconf::value::{KeyPath, Value};

// ---------------------------------------------------------------------------
// Test list specs mirroring the rows of spec 2.5.

fn field<'a>(fields: &'a [(String, Value)], name: &str) -> Option<&'a Value> {
    fields.iter().rev().find(|(n, _)| n == name).map(|(_, v)| v)
}

fn text(value: &Value) -> String {
    match value {
        Value::Str(s) => s.clone(),
        Value::Int(i) => i.to_string(),
        other => format!("{other:?}"),
    }
}

/// Identity from `names`: missing fields become `default`; with
/// `optional`, no identity when the first field is missing or empty.
fn identity(
    fields: &[(String, Value)],
    names: &[&str],
    default: &str,
    optional: bool,
) -> Result<Option<Identity>, String> {
    if optional && field(fields, names[0]).is_none_or(|v| text(v).is_empty()) {
        return Ok(None);
    }
    let mut map = BTreeMap::new();
    for name in names {
        let value = field(fields, name)
            .map(text)
            .unwrap_or_else(|| default.to_owned());
        map.insert((*name).to_owned(), value);
    }
    Ok(Some(Identity(map)))
}

/// A remove() table: every field is taken as an identity field.
fn parse_table(value: &Value) -> Result<Identity, String> {
    match value {
        Value::Map(map) => Ok(Identity(
            map.iter().map(|(k, v)| (k.clone(), text(v))).collect(),
        )),
        _ => Err("the identity must be a table".to_owned()),
    }
}

/// The identity function of a list spec.
type IdentityFn = fn(&[(String, Value)]) -> Result<Option<Identity>, String>;

fn binds_identity(f: &[(String, Value)]) -> Result<Option<Identity>, String> {
    if field(f, "key").is_none() {
        return Err("bind: missing field 'key'".to_owned());
    }
    identity(f, &["submap", "mods", "key", "flags"], "", false)
}
fn gestures_identity(f: &[(String, Value)]) -> Result<Option<Identity>, String> {
    identity(f, &["fingers", "direction", "mods"], "", false)
}
fn name_identity(f: &[(String, Value)]) -> Result<Option<Identity>, String> {
    identity(f, &["name"], "", false)
}
fn optional_name_identity(f: &[(String, Value)]) -> Result<Option<Identity>, String> {
    identity(f, &["name"], "", true)
}
fn workspace_identity(f: &[(String, Value)]) -> Result<Option<Identity>, String> {
    identity(f, &["workspace"], "", false)
}
fn output_identity(f: &[(String, Value)]) -> Result<Option<Identity>, String> {
    identity(f, &["output"], "", false)
}
fn permission_identity(f: &[(String, Value)]) -> Result<Option<Identity>, String> {
    identity(f, &["binary", "type"], "", false)
}

const fn spec(
    name: &'static str,
    aliases: &'static [&'static str],
    order: ListOrder,
    across: Combine,
    in_file: InFile,
    identity_fields: &'static [&'static str],
    identity: IdentityFn,
) -> ListSpec {
    ListSpec {
        name,
        aliases,
        order,
        across,
        in_file,
        identity_fields,
        identity,
        parse_identity: parse_table,
    }
}

fn specs() -> Vec<ListSpec> {
    use Combine as C;
    use InFile as F;
    use ListOrder::*;
    vec![
        spec(
            "binds",
            &[],
            LastWins,
            C::Replace,
            F::Keep,
            &["submap", "mods", "key", "flags"],
            binds_identity,
        ),
        spec(
            "gestures",
            &[],
            LastWins,
            C::Replace,
            F::Keep,
            &["fingers", "direction", "mods"],
            gestures_identity,
        ),
        spec(
            "curves",
            &[],
            LastWins,
            C::Replace,
            F::Replace,
            &["name"],
            name_identity,
        ),
        spec(
            "animations",
            &[],
            LastWins,
            C::Replace,
            F::Replace,
            &["name"],
            name_identity,
        ),
        spec(
            "window_rules",
            &["window-rules"],
            LastWins,
            C::MergeFields,
            F::MergeFields,
            &["name"],
            optional_name_identity,
        ),
        spec(
            "layer_rules",
            &["layer-rules"],
            LastWins,
            C::MergeFields,
            F::MergeFields,
            &["name"],
            optional_name_identity,
        ),
        spec(
            "workspace_rules",
            &["workspace-rules"],
            LastWins,
            C::MergeFields,
            F::MergeFields,
            &["workspace"],
            workspace_identity,
        ),
        spec(
            "monitors",
            &[],
            LastWins,
            C::MergeFields,
            F::MergeFields,
            &["output"],
            output_identity,
        ),
        spec(
            "devices",
            &[],
            LastWins,
            C::MergeFields,
            F::MergeFields,
            &["name"],
            name_identity,
        ),
        spec(
            "env",
            &[],
            LastWins,
            C::Replace,
            F::Keep,
            &["name"],
            name_identity,
        ),
        spec(
            "exec",
            &[],
            LastWins,
            C::Replace,
            F::Keep,
            &["name"],
            optional_name_identity,
        ),
        spec(
            "permissions",
            &[],
            FirstMatch,
            C::Replace,
            F::Keep,
            &["binary", "type"],
            permission_identity,
        ),
        spec(
            "services",
            &[],
            LastWins,
            C::Replace,
            F::Error,
            &["name"],
            name_identity,
        ),
    ]
}

fn spec_named(name: &str) -> ListSpec {
    specs().into_iter().find(|s| s.name == name).unwrap()
}

// ---------------------------------------------------------------------------
// A plan with four files: defaults main (rank 1), modules 20-b (2) and
// 10-a (3), and the main file (4).

const DEFAULTS: usize = 0;
const MAIN: usize = 1;
const M20: usize = 2;
const M10: usize = 3;

fn fixture(name: &str) -> (PathBuf, Plan) {
    let root = tmp_dir(name);
    write_file(&root.join("defaults/hyperde.lua"), "");
    write_file(&root.join("cfg/hyperde.lua.d/20-b.lua"), "");
    write_file(&root.join("cfg/hyperde.lua.d/10-a.lua"), "");
    write_file(&root.join("cfg/hyperde.lua"), "");
    let plan = Plan::build(Program::HyperDe, &locations(&root, None, false), None);
    assert_eq!(plan.files.len(), 4, "{:?}", plan.files);
    (root, plan)
}

fn s(v: &str) -> Value {
    Value::Str(v.to_owned())
}

fn fields(pairs: &[(&str, Value)]) -> Vec<(String, Value)> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_owned(), v.clone()))
        .collect()
}

fn table(pairs: &[(&str, &str)]) -> Value {
    Value::Map(pairs.iter().map(|(k, v)| ((*k).to_owned(), s(v))).collect())
}

/// Drives a Recorder over the fixture's files.
struct Rig {
    rec: Recorder,
    files: Vec<PlannedFile>,
    current: usize,
}

impl Rig {
    fn new(plan: &Plan) -> Rig {
        Rig::after(plan, None)
    }

    /// A rig whose recorder replaces `previous`.
    fn after(plan: &Plan, previous: Option<&Generation>) -> Rig {
        Rig {
            rec: Recorder::new(plan, &specs(), previous),
            files: plan.files.clone(),
            current: 0,
        }
    }

    fn begin(&mut self, index: usize) {
        self.current = index;
        self.rec.begin_file(&self.files[index]);
    }

    fn origin(&mut self, line: u32) -> hypertk_luaconf::stage::Origin {
        let path = self.files[self.current].real_path.clone();
        self.rec.origin(&path, Some(line))
    }

    fn set(&mut self, key: &str, value: Value, line: u32) {
        let origin = self.origin(line);
        self.rec.write(KeyPath::parse_dotted(key), value, origin);
    }

    fn add(&mut self, list: &str, line: u32, pairs: &[(&str, Value)]) -> Result<(), String> {
        let origin = self.origin(line);
        self.rec.entry(list, fields(pairs), origin)
    }

    fn remove(&mut self, list: &str, line: u32, identity: Value) -> Result<(), String> {
        let origin = self.origin(line);
        self.rec.remove(list, &identity, origin)
    }

    fn reset(&mut self, list: &str, line: u32) -> Result<(), String> {
        let origin = self.origin(line);
        self.rec.reset_list(list, origin)
    }

    fn ok(&mut self) {
        self.rec.end_file_ok();
    }

    fn fail(&mut self, line: u32, message: &str) {
        let error = ConfigError {
            file: Some(self.files[self.current].real_path.clone()),
            line: Some(line),
            message: message.to_owned(),
        };
        self.rec.end_file_failed(error);
    }

    fn finish(self) -> Generation {
        self.rec.finish()
    }
}

/// `field` of every assembled entry, as text.
fn column(list: &[Assembled], name: &str) -> Vec<String> {
    list.iter()
        .map(|a| field(&a.entry.fields, name).map(text).unwrap_or_default())
        .collect()
}

fn ranks(list: &[Assembled]) -> Vec<u32> {
    list.iter().map(|a| a.entry.origin.rank.0).collect()
}

// ---------------------------------------------------------------------------
// The list table.

#[test]
fn binds_replace_across_files_and_keep_duplicates_in_a_file() {
    let (_root, plan) = fixture("stage-binds");
    let mut rig = Rig::new(&plan);
    rig.begin(DEFAULTS);
    rig.add(
        "binds",
        1,
        &[("mods", s("SUPER")), ("key", s("Q")), ("run", s("a"))],
    )
    .unwrap();
    rig.add(
        "binds",
        2,
        &[("mods", s("SUPER")), ("key", s("Q")), ("run", s("b"))],
    )
    .unwrap();
    rig.add(
        "binds",
        3,
        &[("mods", s("SUPER")), ("key", s("W")), ("run", s("w"))],
    )
    .unwrap();
    rig.ok();
    rig.begin(M20);
    rig.add(
        "binds",
        1,
        &[("mods", s("SUPER")), ("key", s("Q")), ("run", s("c"))],
    )
    .unwrap();
    rig.add(
        "binds",
        2,
        &[("mods", s("SUPER")), ("key", s("Q")), ("run", s("d"))],
    )
    .unwrap();
    rig.add(
        "binds",
        3,
        &[
            ("mods", s("SUPER")),
            ("key", s("Q")),
            ("flags", s("release")),
            ("run", s("r")),
        ],
    )
    .unwrap();
    rig.ok();
    let generation = rig.finish();
    let binds = generation.assemble(&spec_named("binds"));
    // Defaults' two SUPER+Q are replaced by 20-b's two; both of 20-b fire.
    assert_eq!(column(&binds, "run"), ["w", "c", "d", "r"]);
    assert_eq!(ranks(&binds), [1, 3, 3, 3]);
}

#[test]
fn gestures_replace_across_files() {
    let (_root, plan) = fixture("stage-gestures");
    let mut rig = Rig::new(&plan);
    rig.begin(DEFAULTS);
    rig.add(
        "gestures",
        1,
        &[
            ("fingers", Value::Int(3)),
            ("direction", s("left")),
            ("run", s("a")),
        ],
    )
    .unwrap();
    rig.add(
        "gestures",
        2,
        &[
            ("fingers", Value::Int(4)),
            ("direction", s("up")),
            ("run", s("b")),
        ],
    )
    .unwrap();
    rig.ok();
    rig.begin(M10);
    rig.add(
        "gestures",
        1,
        &[
            ("fingers", Value::Int(3)),
            ("direction", s("left")),
            ("run", s("c")),
        ],
    )
    .unwrap();
    rig.ok();
    let list = rig.finish().assemble(&spec_named("gestures"));
    assert_eq!(column(&list, "run"), ["b", "c"]);
}

#[test]
fn curves_replace_within_and_across_files() {
    let (_root, plan) = fixture("stage-curves");
    let defaults = |rig: &mut Rig| {
        rig.begin(DEFAULTS);
        rig.add("curves", 1, &[("name", s("ease")), ("v", s("1"))])
            .unwrap();
        rig.add("curves", 2, &[("name", s("linear")), ("v", s("l"))])
            .unwrap();
        rig.add("curves", 3, &[("name", s("ease")), ("v", s("2"))])
            .unwrap();
        rig.ok();
    };
    let list = Rig::finish_clone(&plan, defaults).assemble(&spec_named("curves"));
    assert_eq!(
        column(&list, "v"),
        ["l", "2"],
        "the later curve of a file replaces the earlier one"
    );

    let generation = Rig::finish_clone(&plan, |rig| {
        defaults(rig);
        rig.begin(MAIN);
        rig.add("curves", 1, &[("name", s("ease")), ("v", s("3"))])
            .unwrap();
        rig.ok();
    });
    let list = generation.assemble(&spec_named("curves"));
    assert_eq!(column(&list, "v"), ["l", "3"]);
    assert_eq!(ranks(&list), [1, 2]);
}

impl Rig {
    /// A generation made by `script` on a fresh recorder.
    fn finish_clone(plan: &Plan, script: impl FnOnce(&mut Rig)) -> Generation {
        let mut rig = Rig::new(plan);
        script(&mut rig);
        rig.finish()
    }
}

#[test]
fn animations_replace_by_name() {
    let (_root, plan) = fixture("stage-animations");
    let generation = Rig::finish_clone(&plan, |rig| {
        rig.begin(DEFAULTS);
        rig.add(
            "animations",
            1,
            &[("name", s("windows")), ("speed", Value::Int(5))],
        )
        .unwrap();
        rig.add(
            "animations",
            2,
            &[("name", s("fade")), ("speed", Value::Int(2))],
        )
        .unwrap();
        rig.ok();
        rig.begin(M20);
        rig.add(
            "animations",
            1,
            &[("name", s("windows")), ("speed", Value::Int(7))],
        )
        .unwrap();
        rig.ok();
    });
    let list = generation.assemble(&spec_named("animations"));
    assert_eq!(column(&list, "speed"), ["2", "7"]);
}

#[test]
fn named_rules_merge_per_field_and_unnamed_rules_accumulate() {
    let (_root, plan) = fixture("stage-rules");
    let generation = Rig::finish_clone(&plan, |rig| {
        rig.begin(DEFAULTS);
        rig.add(
            "window_rules",
            1,
            &[
                ("name", s("float")),
                ("match", s("a")),
                ("float", Value::Bool(true)),
            ],
        )
        .unwrap();
        rig.add(
            "window_rules",
            2,
            &[("match", s("u1")), ("opacity", Value::Float(0.9))],
        )
        .unwrap();
        rig.ok();
        rig.begin(MAIN);
        rig.add(
            "window_rules",
            1,
            &[("name", s("float")), ("opacity", Value::Float(0.5))],
        )
        .unwrap();
        rig.ok();
        rig.begin(M10);
        rig.add(
            "window_rules",
            4,
            &[("name", s("float")), ("float", Value::Bool(false))],
        )
        .unwrap();
        rig.add("window_rules", 5, &[("name", s(""))]).unwrap();
        rig.add(
            "window-rules",
            6,
            &[("name", s("tile")), ("a", Value::Int(1))],
        )
        .unwrap();
        rig.add(
            "window_rules",
            7,
            &[("name", s("tile")), ("b", Value::Int(2))],
        )
        .unwrap();
        rig.ok();
    });
    let list = generation.assemble(&spec_named("window_rules"));
    assert_eq!(list.len(), 4, "{list:#?}");

    // The named rule merged three files and kept its first position.
    let merged = &list[0];
    assert_eq!(field(&merged.entry.fields, "match"), Some(&s("a")));
    assert_eq!(
        field(&merged.entry.fields, "float"),
        Some(&Value::Bool(false))
    );
    assert_eq!(
        field(&merged.entry.fields, "opacity"),
        Some(&Value::Float(0.5))
    );
    let from: Vec<(u32, Option<u32>)> = merged
        .merged_from
        .iter()
        .map(|o| (o.rank.0, o.line))
        .collect();
    assert_eq!(from, [(1, Some(1)), (2, Some(1)), (4, Some(4))]);
    assert_eq!(
        (merged.entry.origin.rank, merged.entry.origin.line),
        (Rank(4), Some(4))
    );

    // Unnamed rules accumulate, lower ranks first.
    assert_eq!(field(&list[1].entry.fields, "match"), Some(&s("u1")));
    assert_eq!(list[2].entry.identity, None);
    assert_eq!(list[2].entry.origin.rank, Rank(4));

    // Within one file, same-name rules merge (the alias names the same list).
    let tile = &list[3];
    assert_eq!(tile.entry.list, "window_rules");
    assert_eq!(field(&tile.entry.fields, "a"), Some(&Value::Int(1)));
    assert_eq!(field(&tile.entry.fields, "b"), Some(&Value::Int(2)));
    assert_eq!(tile.merged_from.len(), 2);
}

#[test]
fn monitors_devices_and_workspace_rules_merge_per_field() {
    let (_root, plan) = fixture("stage-monitors");
    let generation = Rig::finish_clone(&plan, |rig| {
        rig.begin(DEFAULTS);
        rig.add(
            "monitors",
            1,
            &[
                ("output", s("DP-1")),
                ("mode", s("auto")),
                ("scale", Value::Int(1)),
            ],
        )
        .unwrap();
        rig.add(
            "devices",
            2,
            &[("name", s("mouse")), ("sensitivity", Value::Float(0.0))],
        )
        .unwrap();
        rig.add(
            "workspace_rules",
            3,
            &[("workspace", s("1")), ("gaps", Value::Int(5))],
        )
        .unwrap();
        rig.ok();
        rig.begin(M20);
        rig.add(
            "monitors",
            1,
            &[("output", s("DP-1")), ("scale", Value::Float(1.5))],
        )
        .unwrap();
        rig.add(
            "monitors",
            2,
            &[("output", s("DP-1")), ("hdr", Value::Bool(true))],
        )
        .unwrap();
        rig.add("devices", 3, &[("name", s("mouse")), ("accel", s("flat"))])
            .unwrap();
        rig.add(
            "workspace-rules",
            4,
            &[("workspace", s("1")), ("gaps", Value::Int(0))],
        )
        .unwrap();
        rig.ok();
    });
    let monitors = generation.assemble(&spec_named("monitors"));
    assert_eq!(monitors.len(), 1);
    let m = &monitors[0].entry.fields;
    assert_eq!(field(m, "mode"), Some(&s("auto")));
    assert_eq!(field(m, "scale"), Some(&Value::Float(1.5)));
    assert_eq!(field(m, "hdr"), Some(&Value::Bool(true)));
    assert_eq!(monitors[0].merged_from.len(), 3);

    let devices = generation.assemble(&spec_named("devices"));
    assert_eq!(devices.len(), 1);
    assert_eq!(
        field(&devices[0].entry.fields, "sensitivity"),
        Some(&Value::Float(0.0))
    );
    assert_eq!(field(&devices[0].entry.fields, "accel"), Some(&s("flat")));

    let rules = generation.assemble(&spec_named("workspace_rules"));
    assert_eq!(column(&rules, "gaps"), ["0"]);
}

#[test]
fn env_replaces_across_files_and_keeps_order_in_a_file() {
    let (_root, plan) = fixture("stage-env");
    let generation = Rig::finish_clone(&plan, |rig| {
        rig.begin(DEFAULTS);
        rig.add("env", 1, &[("name", s("A")), ("value", s("1"))])
            .unwrap();
        rig.add("env", 2, &[("name", s("B")), ("value", s("b"))])
            .unwrap();
        rig.add("env", 3, &[("name", s("A")), ("value", s("2"))])
            .unwrap();
        rig.ok();
        rig.begin(M10);
        rig.add("env", 1, &[("name", s("A")), ("value", s("3"))])
            .unwrap();
        rig.ok();
    });
    let list = generation.assemble(&spec_named("env"));
    assert_eq!(column(&list, "value"), ["b", "3"]);

    let generation = Rig::finish_clone(&plan, |rig| {
        rig.begin(DEFAULTS);
        rig.add("env", 1, &[("name", s("A")), ("value", s("1"))])
            .unwrap();
        rig.add("env", 2, &[("name", s("A")), ("value", s("2"))])
            .unwrap();
        rig.ok();
    });
    let list = generation.assemble(&spec_named("env"));
    assert_eq!(
        column(&list, "value"),
        ["1", "2"],
        "in-file duplicates stay in order"
    );
}

#[test]
fn exec_named_replace_and_unnamed_accumulate() {
    let (_root, plan) = fixture("stage-exec");
    let generation = Rig::finish_clone(&plan, |rig| {
        rig.begin(DEFAULTS);
        rig.add("exec", 1, &[("cmd", s("x"))]).unwrap();
        rig.add("exec", 2, &[("name", s("bar")), ("cmd", s("bar-default"))])
            .unwrap();
        rig.ok();
        rig.begin(M20);
        rig.add("exec", 1, &[("cmd", s("y"))]).unwrap();
        rig.ok();
        rig.begin(M10);
        rig.add("exec", 1, &[("cmd", s("z"))]).unwrap();
        rig.add("exec", 2, &[("name", s("bar")), ("cmd", s("bar-user"))])
            .unwrap();
        rig.ok();
    });
    let list = generation.assemble(&spec_named("exec"));
    assert_eq!(column(&list, "cmd"), ["x", "y", "z", "bar-user"]);
}

#[test]
fn permissions_put_higher_ranks_first() {
    let (_root, plan) = fixture("stage-permissions");
    let generation = Rig::finish_clone(&plan, |rig| {
        rig.begin(DEFAULTS);
        rig.add(
            "permissions",
            1,
            &[
                ("binary", s("a")),
                ("type", s("screencopy")),
                ("mode", s("deny")),
            ],
        )
        .unwrap();
        rig.add(
            "permissions",
            2,
            &[
                ("binary", s("b")),
                ("type", s("screencopy")),
                ("mode", s("allow")),
            ],
        )
        .unwrap();
        rig.ok();
        rig.begin(M20);
        rig.add(
            "permissions",
            1,
            &[
                ("binary", s("m")),
                ("type", s("keyboard")),
                ("mode", s("ask")),
            ],
        )
        .unwrap();
        rig.ok();
        rig.begin(M10);
        rig.add(
            "permissions",
            1,
            &[
                ("binary", s("c")),
                ("type", s("screencopy")),
                ("mode", s("deny")),
            ],
        )
        .unwrap();
        rig.add(
            "permissions",
            2,
            &[
                ("binary", s("a")),
                ("type", s("screencopy")),
                ("mode", s("allow")),
            ],
        )
        .unwrap();
        rig.ok();
    });
    let list = generation.assemble(&spec_named("permissions"));
    assert_eq!(column(&list, "binary"), ["c", "a", "m", "b"]);
    assert_eq!(column(&list, "mode"), ["deny", "allow", "ask", "allow"]);
}

#[test]
fn services_duplicate_in_a_file_is_an_error() {
    let (_root, plan) = fixture("stage-services");
    let mut rig = Rig::new(&plan);
    rig.begin(DEFAULTS);
    rig.add("services", 1, &[("name", s("x")), ("command", s("x1"))])
        .unwrap();
    rig.ok();
    rig.begin(M10);
    rig.add("services", 1, &[("name", s("x")), ("command", s("x2"))])
        .unwrap();
    let error = rig
        .add("services", 2, &[("name", s("x")), ("command", s("x3"))])
        .unwrap_err();
    assert!(error.contains("duplicate"), "{error}");
    // After its own remove, the name may be used again.
    rig.remove("services", 3, table(&[("name", "x")])).unwrap();
    rig.add("services", 4, &[("name", s("x")), ("command", s("x4"))])
        .unwrap();
    rig.add("services", 5, &[("name", s("y")), ("command", s("y"))])
        .unwrap();
    rig.ok();
    let generation = rig.finish();
    let list = generation.assemble(&spec_named("services"));
    assert_eq!(column(&list, "command"), ["x4", "y"]);
    assert_eq!(
        generation
            .record(&plan.files[M10].path)
            .unwrap()
            .entries
            .len(),
        3
    );
}

// ---------------------------------------------------------------------------
// remove and reset_list.

fn bind(rig: &mut Rig, line: u32, key: &str, run: &str) {
    rig.add(
        "binds",
        line,
        &[("mods", s("SUPER")), ("key", s(key)), ("run", s(run))],
    )
    .unwrap();
}

#[test]
fn remove_acts_on_lower_ranks() {
    let (_root, plan) = fixture("stage-remove-lower");
    let generation = Rig::finish_clone(&plan, |rig| {
        rig.begin(DEFAULTS);
        bind(rig, 1, "Q", "q");
        bind(rig, 2, "W", "w");
        rig.add(
            "binds",
            3,
            &[
                ("mods", s("SUPER SHIFT")),
                ("key", s("Q")),
                ("run", s("sq")),
            ],
        )
        .unwrap();
        rig.ok();
        rig.begin(M20);
        // A subset of the identity fields matches every SUPER+Q flavour of key Q.
        rig.remove("binds", 1, table(&[("key", "Q")])).unwrap();
        rig.ok();
    });
    let list = generation.assemble(&spec_named("binds"));
    assert_eq!(column(&list, "run"), ["w"]);
    let record = generation.record(&plan.files[M20].path).unwrap();
    assert_eq!(record.ops.len(), 1);
}

#[test]
fn remove_acts_on_earlier_entries_of_the_same_file_only() {
    let (_root, plan) = fixture("stage-remove-same");
    let generation = Rig::finish_clone(&plan, |rig| {
        rig.begin(DEFAULTS);
        bind(rig, 1, "Q", "default-q");
        rig.ok();
        rig.begin(M10);
        bind(rig, 1, "Q", "early-q");
        rig.remove("binds", 2, table(&[("mods", "SUPER"), ("key", "Q")]))
            .unwrap();
        bind(rig, 3, "Q", "late-q");
        rig.ok();
    });
    let list = generation.assemble(&spec_named("binds"));
    assert_eq!(column(&list, "run"), ["late-q"]);
}

#[test]
fn remove_does_not_reach_higher_ranks() {
    let (_root, plan) = fixture("stage-remove-higher");
    let generation = Rig::finish_clone(&plan, |rig| {
        rig.begin(MAIN);
        rig.remove("binds", 1, table(&[("key", "Q")])).unwrap();
        rig.ok();
        rig.begin(M10);
        bind(rig, 1, "Q", "main-q");
        rig.ok();
    });
    assert_eq!(
        column(&generation.assemble(&spec_named("binds")), "run"),
        ["main-q"]
    );
}

#[test]
fn reset_list_drops_lower_ranks_and_earlier_entries() {
    let (_root, plan) = fixture("stage-reset");
    let generation = Rig::finish_clone(&plan, |rig| {
        rig.begin(DEFAULTS);
        bind(rig, 1, "Q", "q");
        bind(rig, 2, "W", "w");
        rig.add("exec", 3, &[("cmd", s("kept"))]).unwrap();
        rig.ok();
        rig.begin(M20);
        bind(rig, 1, "E", "e");
        rig.reset("binds", 2).unwrap();
        bind(rig, 3, "R", "r");
        rig.ok();
        rig.begin(M10);
        bind(rig, 1, "T", "t");
        rig.ok();
    });
    assert_eq!(
        column(&generation.assemble(&spec_named("binds")), "run"),
        ["r", "t"]
    );
    assert_eq!(
        column(&generation.assemble(&spec_named("exec")), "cmd"),
        ["kept"],
        "other lists stay"
    );
}

#[test]
fn remove_and_reset_errors_remove_nothing() {
    let (_root, plan) = fixture("stage-remove-errors");
    let mut rig = Rig::new(&plan);
    rig.begin(DEFAULTS);
    bind(&mut rig, 1, "Q", "q");
    rig.ok();
    rig.begin(M10);
    let unknown_list = rig.remove("bindz", 1, table(&[("key", "Q")])).unwrap_err();
    assert!(
        unknown_list.contains("unknown list 'bindz'"),
        "{unknown_list}"
    );
    let unknown_field = rig.remove("binds", 2, table(&[("keys", "Q")])).unwrap_err();
    assert!(
        unknown_field.contains("unknown identity field 'keys'"),
        "{unknown_field}"
    );
    let empty = rig.remove("binds", 3, table(&[])).unwrap_err();
    assert!(empty.contains("at least one identity field"), "{empty}");
    let parse = rig.remove("binds", 4, s("SUPER, Q")).unwrap_err();
    assert!(parse.contains("must be a table"), "{parse}");
    let reset = rig.reset("bindz", 5).unwrap_err();
    assert!(reset.contains("unknown list"), "{reset}");
    let entry = rig.add("bindz", 6, &[("key", s("Q"))]).unwrap_err();
    assert!(entry.contains("unknown list"), "{entry}");
    let identity = rig.add("binds", 7, &[("mods", s("SUPER"))]).unwrap_err();
    assert!(identity.contains("missing field 'key'"), "{identity}");
    rig.ok();
    let generation = rig.finish();
    let record = generation.record(&plan.files[M10].path).unwrap();
    assert!(record.ops.is_empty() && record.entries.is_empty());
    assert_eq!(
        column(&generation.assemble(&spec_named("binds")), "run"),
        ["q"]
    );
}

// ---------------------------------------------------------------------------
// Scalars, provenance, staging and settling.

#[test]
fn provenance_and_chains() {
    let (root, plan) = fixture("stage-provenance");
    let generation = Rig::finish_clone(&plan, |rig| {
        rig.begin(DEFAULTS);
        rig.set("general.gaps", Value::Int(1), 10);
        rig.set("general.border", Value::Int(2), 11);
        rig.ok();
        rig.begin(MAIN);
        rig.set("general.gaps", Value::Int(2), 20);
        rig.ok();
        rig.begin(M20);
        rig.set("general.gaps", Value::Int(3), 30);
        rig.ok();
        rig.begin(M10);
        rig.set("general.gaps", Value::Int(4), 40);
        rig.set("general.gaps", Value::Int(5), 41);
        rig.ok();
    });
    let gaps = generation
        .resolve(&KeyPath::parse_dotted("general.gaps"))
        .unwrap();
    assert_eq!(gaps.value, Value::Int(5));
    assert_eq!(
        &*gaps.origin.file,
        root.join("cfg/hyperde.lua.d/10-a.lua").as_path()
    );
    assert_eq!(
        (gaps.origin.line, gaps.origin.kind, gaps.origin.rank),
        (Some(41), LayerKind::Module, Rank(4))
    );
    let chain: Vec<(Value, Option<u32>, LayerKind)> = gaps
        .chain
        .iter()
        .map(|(v, o)| (v.clone(), o.line, o.kind))
        .collect();
    assert_eq!(
        chain,
        [
            (Value::Int(4), Some(40), LayerKind::Module),
            (Value::Int(3), Some(30), LayerKind::Module),
            (Value::Int(2), Some(20), LayerKind::Main),
            (Value::Int(1), Some(10), LayerKind::Defaults),
        ]
    );
    // Seqs are global and increasing in evaluation order.
    let seqs: Vec<u64> = gaps.chain.iter().rev().map(|(_, o)| o.seq).collect();
    assert!(seqs.windows(2).all(|w| w[0] < w[1]) && *seqs.last().unwrap() < gaps.origin.seq);

    let scalars = generation.scalars();
    assert_eq!(scalars.len(), 2);
    assert_eq!(
        scalars[&KeyPath::parse_dotted("general.border")].value,
        Value::Int(2)
    );
    assert!(
        generation
            .resolve(&KeyPath::parse_dotted("general.unset"))
            .is_none()
    );
    assert!(
        generation
            .files
            .iter()
            .all(|(_, status)| matches!(status, FileStatus::Ok))
    );
    assert!(generation.errors.is_empty());
    assert_eq!(generation.id, 1);
    assert_eq!(generation.program, Program::HyperDe);
}

#[test]
fn staged_sees_lower_ranks_and_the_current_file() {
    let (_root, plan) = fixture("stage-staged");
    let key = KeyPath::parse_dotted("general.gaps");
    let mut rig = Rig::new(&plan);
    assert_eq!(rig.rec.staged(&key), None);
    rig.begin(DEFAULTS);
    rig.set("general.gaps", Value::Int(1), 1);
    assert_eq!(rig.rec.staged(&key), Some(&Value::Int(1)));
    rig.ok();
    rig.begin(MAIN);
    rig.set("general.gaps", Value::Int(99), 1);
    rig.fail(2, "boom");
    rig.begin(M20);
    assert_eq!(
        rig.rec.staged(&key),
        Some(&Value::Int(1)),
        "a failed file's writes are invisible"
    );
    rig.ok();
    rig.begin(M10);
    let lower = rig.rec.staged(&key).cloned();
    let Some(Value::Int(gaps)) = lower else {
        panic!("{lower:?}")
    };
    rig.set("general.gaps", Value::Int(gaps + 2), 1);
    assert_eq!(rig.rec.staged(&key), Some(&Value::Int(3)));
    rig.ok();
    let generation = rig.finish();
    assert_eq!(generation.resolve(&key).unwrap().value, Value::Int(3));
}

fn callback_bind(rig: &mut Rig, line: u32, key: &str) {
    rig.add(
        "binds",
        line,
        &[
            ("mods", s("SUPER")),
            ("key", s(key)),
            ("run", Value::Function(7)),
        ],
    )
    .unwrap();
}

#[test]
fn a_failed_file_leaves_no_writes_and_is_skipped_at_startup() {
    let (_root, plan) = fixture("stage-skip");
    let generation = Rig::finish_clone(&plan, |rig| {
        rig.begin(DEFAULTS);
        rig.set("general.gaps", Value::Int(1), 1);
        rig.ok();
        rig.begin(M20);
        for line in 1..40 {
            rig.set("general.gaps", Value::Int(100 + i64::from(line)), line);
        }
        bind(rig, 39, "Q", "q");
        rig.fail(40, "attempt to call a nil value");
        rig.begin(M10);
        rig.ok();
    });
    let gaps = generation
        .resolve(&KeyPath::parse_dotted("general.gaps"))
        .unwrap();
    assert_eq!(gaps.value, Value::Int(1));
    assert!(gaps.chain.is_empty());
    assert!(generation.assemble(&spec_named("binds")).is_empty());
    let (_, status) = &generation.files[M20];
    let FileStatus::Skipped { error } = status else {
        panic!("{status:?}")
    };
    assert_eq!(error.line, Some(40));
    assert!(generation.record(&plan.files[M20].path).is_none());
    // The never-begun 20-b (rank 2) comes first, then 10-a.
    assert_eq!(generation.errors.len(), 2);
    assert!(
        generation.errors[1]
            .to_string()
            .ends_with(":40: attempt to call a nil value")
    );
    // A planned file that was never begun counts as failed too.
    let (_, status) = &generation.files[MAIN];
    let FileStatus::Skipped { error } = status else {
        panic!("{status:?}")
    };
    assert!(error.message.contains("not evaluated"), "{error}");
}

#[test]
fn reload_reuses_the_last_good_plain_record() {
    let (_root, plan) = fixture("stage-reuse");
    let first = Rig::finish_clone(&plan, |rig| {
        rig.begin(DEFAULTS);
        rig.set("general.gaps", Value::Int(1), 1);
        rig.ok();
        rig.begin(M20);
        rig.set("general.gaps", Value::Int(5), 1);
        rig.set("general.on_event", Value::Function(3), 2);
        bind(rig, 3, "Q", "plain");
        callback_bind(rig, 4, "W");
        rig.rec.callback_registered();
        rig.rec.required(PathBuf::from("/lib/helper.lua"));
        rig.ok();
        rig.begin(M10);
        rig.set("general.border", Value::Int(2), 1);
        rig.ok();
    });
    assert_eq!(first.record(&plan.files[M20].path).unwrap().callbacks, 1);

    let second = {
        let mut rig = Rig::after(&plan, Some(&first));
        rig.begin(DEFAULTS);
        rig.set("general.gaps", Value::Int(1), 1);
        rig.ok();
        rig.begin(MAIN);
        rig.ok();
        rig.begin(M20);
        rig.set("general.gaps", Value::Int(77), 1);
        rig.fail(9, "syntax error near 'end'");
        rig.begin(M10);
        rig.set("general.border", Value::Int(3), 1);
        rig.ok();
        rig.finish()
    };
    assert_eq!(second.id, 2);
    let (_, status) = &second.files[M20];
    let FileStatus::ReusedLastGood {
        error,
        dropped_callbacks,
    } = status
    else {
        panic!("{status:?}")
    };
    assert_eq!(error.line, Some(9));
    // One handler, one bind with a function, one write of a function.
    assert_eq!(*dropped_callbacks, 3);
    let gaps = second
        .resolve(&KeyPath::parse_dotted("general.gaps"))
        .unwrap();
    assert_eq!(gaps.value, Value::Int(5), "the last good value applies");
    assert_eq!(gaps.origin.rank, plan.files[M20].rank);
    assert!(
        second
            .resolve(&KeyPath::parse_dotted("general.on_event"))
            .is_none()
    );
    assert_eq!(
        second
            .resolve(&KeyPath::parse_dotted("general.border"))
            .unwrap()
            .value,
        Value::Int(3)
    );
    assert_eq!(
        column(&second.assemble(&spec_named("binds")), "run"),
        ["plain"]
    );
    let record = second.record(&plan.files[M20].path).unwrap();
    assert_eq!(record.callbacks, 0);
    assert_eq!(second.required_paths(), [PathBuf::from("/lib/helper.lua")]);
    assert_eq!(second.errors.len(), 1);
    let message = second.errors[0].to_string();
    assert!(message.contains("last good settings kept"), "{message}");
    assert!(
        message.contains("3 Lua callbacks inactive until fixed"),
        "{message}"
    );

    // A third generation that fails again still reuses the same record and count.
    let third = {
        let mut rig = Rig::after(&plan, Some(&second));
        rig.begin(M20);
        rig.fail(9, "still broken");
        rig.finish()
    };
    let (_, status) = &third.files[M20];
    assert!(
        matches!(
            status,
            FileStatus::ReusedLastGood {
                dropped_callbacks: 3,
                ..
            }
        ),
        "{status:?}"
    );
    assert_eq!(
        third
            .resolve(&KeyPath::parse_dotted("general.gaps"))
            .unwrap()
            .value,
        Value::Int(5)
    );
}

#[test]
fn plain_part_drops_functions() {
    let (_root, plan) = fixture("stage-plain");
    let generation = Rig::finish_clone(&plan, |rig| {
        rig.begin(M10);
        rig.set("a", Value::Int(1), 1);
        rig.set("b", Value::List(vec![Value::Function(1)]), 2);
        bind(rig, 3, "Q", "q");
        callback_bind(rig, 4, "W");
        rig.remove("binds", 5, table(&[("key", "E")])).unwrap();
        rig.rec.callback_registered();
        rig.ok();
    });
    let record = generation.record(&plan.files[M10].path).unwrap();
    assert!(record.entries[1].has_callback());
    assert!(!record.entries[0].has_callback());
    let plain = record.plain_part();
    assert_eq!(plain.writes.len(), 1);
    assert_eq!(plain.entries.len(), 1);
    assert_eq!(plain.ops.len(), 1);
    assert_eq!(plain.callbacks, 0);
}

#[test]
fn refused_files_are_refused() {
    let (root, _) = fixture("stage-refused");
    set_mode(&root.join("cfg/hyperde.lua.d/20-b.lua"), 0o646);
    let plan = Plan::build(Program::HyperDe, &locations(&root, None, false), None);
    let first = Rig::finish_clone(&plan, |rig| {
        rig.begin(M20);
        rig.set("x", Value::Int(1), 1);
        rig.ok();
    });
    let (_, status) = &first.files[M20];
    let FileStatus::Refused { error } = status else {
        panic!("{status:?}")
    };
    assert!(error.message.starts_with("refused: "), "{error}");
    assert!(first.resolve(&KeyPath::parse_dotted("x")).is_none());
    assert!(
        first
            .errors
            .iter()
            .any(|e| e.message.starts_with("refused"))
    );
}

#[test]
fn a_refused_file_keeps_its_last_good_values_on_reload() {
    // Spec 3.1: a refused file fails like any other file; on reload it
    // keeps the plain part of its last good record, and the files above it
    // read those values.
    let (root, plan) = fixture("stage-refused-reload");
    let first = Rig::finish_clone(&plan, |rig| {
        rig.begin(M20);
        rig.set("x", Value::Int(1), 1);
        bind(rig, 2, "Q", "q");
        rig.ok();
    });
    set_mode(&root.join("cfg/hyperde.lua.d/20-b.lua"), 0o646);
    let plan = Plan::build(Program::HyperDe, &locations(&root, None, false), None);
    let key = KeyPath::parse_dotted("x");
    let second = {
        let mut rig = Rig::after(&plan, Some(&first));
        rig.begin(DEFAULTS);
        rig.ok();
        rig.begin(MAIN);
        assert_eq!(rig.rec.staged(&key), None, "20-b ranks above the main file");
        rig.ok();
        // 20-b is refused, so the evaluator never begins it.
        rig.begin(M10);
        assert_eq!(rig.rec.staged(&key), Some(&Value::Int(1)));
        rig.ok();
        rig.finish()
    };
    let (_, status) = &second.files[M20];
    let FileStatus::ReusedLastGood {
        error,
        dropped_callbacks,
    } = status
    else {
        panic!("{status:?}")
    };
    assert!(error.message.starts_with("refused: "), "{error}");
    assert_eq!(*dropped_callbacks, 0);
    let x = second.resolve(&key).unwrap();
    assert_eq!(x.value, Value::Int(1));
    assert_eq!(x.origin.rank, plan.files[M20].rank);
    assert_eq!(column(&second.assemble(&spec_named("binds")), "run"), ["q"]);
    assert!(
        second
            .errors
            .iter()
            .any(|e| e.message.starts_with("refused: ")
                && e.message.contains("last good settings kept")),
        "{:?}",
        second.errors
    );
}

#[test]
fn the_helpers_of_a_failed_file_stay_watched() {
    // Spec 2.3 and 3.5: every helper a file required is watched, also when
    // the file then failed, so that fixing a broken helper reloads.
    let (_root, plan) = fixture("stage-failed-helpers");
    let good = PathBuf::from("/lib/good.lua");
    let broken = PathBuf::from("/lib/broken.lua");
    let first = Rig::finish_clone(&plan, |rig| {
        rig.begin(MAIN);
        rig.rec.required(broken.clone());
        rig.fail(1, "error loading module 'broken'");
        rig.begin(M20);
        rig.rec.required(good.clone());
        rig.ok();
    });
    assert!(first.record(&plan.files[MAIN].path).is_none());
    assert_eq!(first.failed_required, std::slice::from_ref(&broken));
    assert_eq!(first.required_paths(), [good.clone(), broken]);

    // On reload a failing file keeps the helpers of its last good record
    // and adds those of the failed attempt.
    let fresh = PathBuf::from("/lib/fresh.lua");
    let second = {
        let mut rig = Rig::after(&plan, Some(&first));
        rig.begin(M20);
        rig.rec.required(fresh.clone());
        rig.fail(2, "boom");
        rig.finish()
    };
    assert!(
        matches!(second.files[M20].1, FileStatus::ReusedLastGood { .. }),
        "{:?}",
        second.files[M20].1
    );
    assert_eq!(
        second.record(&plan.files[M20].path).unwrap().required,
        std::slice::from_ref(&good)
    );
    assert_eq!(second.required_paths(), [good, fresh]);
}

#[test]
fn staged_sees_the_values_a_failed_file_keeps() {
    // Spec 2.2 and 3.1: on reload a failing module keeps its last good
    // values, so a higher file that reads a value (read-modify-write) sees
    // the kept one, not the failed write or a weaker file's value.
    let (_root, plan) = fixture("stage-staged-reuse");
    let key = KeyPath::parse_dotted("gaps");
    let defaults = |rig: &mut Rig| {
        rig.begin(DEFAULTS);
        rig.set("gaps", Value::Int(1), 1);
        rig.ok();
    };
    let first = Rig::finish_clone(&plan, |rig| {
        defaults(rig);
        rig.begin(M20);
        rig.set("gaps", Value::Int(10), 1);
        rig.ok();
        rig.begin(M10);
        assert_eq!(rig.rec.staged(&key), Some(&Value::Int(10)));
        rig.ok();
    });
    let second = {
        let mut rig = Rig::after(&plan, Some(&first));
        defaults(&mut rig);
        rig.begin(M20);
        rig.set("gaps", Value::Int(99), 1);
        assert_eq!(
            rig.rec.staged(&key),
            Some(&Value::Int(99)),
            "the running file sees its own write"
        );
        rig.fail(2, "attempt to index a nil value");
        rig.begin(M10);
        assert_eq!(
            rig.rec.staged(&key),
            Some(&Value::Int(10)),
            "the kept value, not the failed write or the defaults' value"
        );
        rig.ok();
        rig.finish()
    };
    let gaps = second.resolve(&key).unwrap();
    assert_eq!(gaps.value, Value::Int(10));
    assert_eq!(gaps.origin.rank, plan.files[M20].rank);

    // At startup the same failure has nothing to keep: the defaults' value shows.
    let mut rig = Rig::new(&plan);
    defaults(&mut rig);
    rig.begin(M20);
    rig.set("gaps", Value::Int(99), 1);
    rig.fail(2, "attempt to index a nil value");
    rig.begin(M10);
    assert_eq!(rig.rec.staged(&key), Some(&Value::Int(1)));
}

#[test]
fn changed_keys_compare_values_and_places() {
    let (_root, plan) = fixture("stage-changed");
    let make = |gaps: i64, gaps_line: u32, with_old: bool, with_new: bool| {
        Rig::finish_clone(&plan, |rig| {
            rig.begin(DEFAULTS);
            rig.set("same", Value::Int(1), 1);
            rig.set("moved", Value::Int(1), 2);
            rig.ok();
            rig.begin(M10);
            rig.set("gaps", Value::Int(gaps), gaps_line);
            if with_old {
                rig.set("old", Value::Bool(true), 9);
            }
            if with_new {
                rig.set("new", Value::Bool(true), 10);
            }
            rig.ok();
        })
    };
    let before = make(1, 5, true, false);
    let unchanged = make(1, 5, true, false);
    assert!(
        unchanged.changed_keys(&before).is_empty(),
        "seqs differ, places do not"
    );

    let after = make(2, 5, false, true);
    let changed: Vec<String> = after
        .changed_keys(&before)
        .iter()
        .map(|k| k.to_string())
        .collect();
    assert_eq!(changed, ["gaps", "new", "old"]);

    let moved_line = make(1, 6, true, false);
    let changed: Vec<String> = moved_line
        .changed_keys(&before)
        .iter()
        .map(|k| k.to_string())
        .collect();
    assert_eq!(
        changed,
        ["gaps"],
        "the same value from another line is a change of origin"
    );
}

#[test]
fn changed_keys_ignore_rank_shifts() {
    let (root, plan) = fixture("stage-rank-shift");
    let script = |rig: &mut Rig, main: usize| {
        rig.begin(main);
        rig.set("gaps", Value::Int(1), 1);
        bind(rig, 2, "Q", "q");
        rig.ok();
    };
    let before = Rig::finish_clone(&plan, |rig| script(rig, M10));
    // A new module shifts the rank of 10-a from 4 to 5.
    write_file(&root.join("cfg/hyperde.lua.d/30-new.lua"), "");
    let plan = Plan::build(Program::HyperDe, &locations(&root, None, false), None);
    assert_eq!(plan.files.len(), 5);
    let after = Rig::finish_clone(&plan, |rig| script(rig, 4));
    assert_eq!(
        after
            .resolve(&KeyPath::parse_dotted("gaps"))
            .unwrap()
            .origin
            .rank,
        Rank(5)
    );
    assert!(after.changed_keys(&before).is_empty());
    assert!(after.changed_lists(&before, &specs()).is_empty());
}

#[test]
fn changed_lists_name_the_lists_that_differ() {
    let (_root, plan) = fixture("stage-changed-lists");
    let make = |run: &str, env: bool| {
        Rig::finish_clone(&plan, |rig| {
            rig.begin(M10);
            bind(rig, 1, "Q", run);
            rig.add("curves", 2, &[("name", s("ease"))]).unwrap();
            if env {
                rig.add("env", 3, &[("name", s("A")), ("value", s("1"))])
                    .unwrap();
            }
            rig.ok();
        })
    };
    let before = make("a", false);
    assert!(make("a", false).changed_lists(&before, &specs()).is_empty());
    let changed = make("b", true).changed_lists(&before, &specs());
    assert_eq!(changed.into_iter().collect::<Vec<_>>(), ["binds", "env"]);
}

#[test]
fn config_error_display() {
    let error = ConfigError {
        file: Some(PathBuf::from("/c/hyperwm.lua.d/20-binds.lua")),
        line: Some(14),
        message: "unknown config key 'a.b'".to_owned(),
    };
    assert_eq!(
        error.to_string(),
        "/c/hyperwm.lua.d/20-binds.lua:14: unknown config key 'a.b'"
    );
    let no_line = ConfigError {
        line: None,
        ..error.clone()
    };
    assert_eq!(
        no_line.to_string(),
        "/c/hyperwm.lua.d/20-binds.lua: unknown config key 'a.b'"
    );
    let no_file = ConfigError {
        file: None,
        ..error
    };
    assert_eq!(no_file.to_string(), "unknown config key 'a.b'");
}

#[test]
fn reused_records_get_fresh_unique_seqs() {
    let (_root, plan) = fixture("stage-reuse-seqs");
    let first = Rig::finish_clone(&plan, |rig| {
        rig.begin(DEFAULTS);
        rig.set("a", Value::Int(1), 1);
        rig.ok();
        rig.begin(M20);
        rig.set("b", Value::Int(1), 1);
        bind(rig, 2, "Q", "q");
        rig.remove("binds", 3, table(&[("key", "W")])).unwrap();
        rig.set("c", Value::Int(1), 4);
        rig.ok();
    });
    // The second generation hands out more seqs before and after 20-b.
    let second = {
        let mut rig = Rig::after(&plan, Some(&first));
        rig.begin(DEFAULTS);
        for line in 1..=6 {
            rig.set("a", Value::Int(i64::from(line)), line);
        }
        rig.ok();
        rig.begin(M20);
        rig.fail(1, "boom");
        rig.begin(M10);
        rig.set("d", Value::Int(1), 1);
        rig.ok();
        rig.finish()
    };
    let mut evaluated: Vec<u64> = Vec::new();
    let mut reused: Vec<u64> = Vec::new();
    for record in &second.records {
        let seqs = record
            .writes
            .iter()
            .map(|w| w.origin.seq)
            .chain(record.entries.iter().map(|e| e.origin.seq))
            .chain(record.ops.iter().map(|op| match op {
                ListOp::Remove { origin, .. } | ListOp::Reset { origin, .. } => origin.seq,
            }));
        if record.file.path == plan.files[M20].path {
            reused.extend(seqs);
        } else {
            evaluated.extend(seqs);
        }
    }
    assert_eq!(evaluated.len(), 7);
    assert_eq!(reused.len(), 4);
    let mut all: Vec<u64> = evaluated.iter().chain(&reused).copied().collect();
    all.sort_unstable();
    all.dedup();
    assert_eq!(all.len(), 11, "seqs are unique within the generation");
    let max_evaluated = *evaluated.iter().max().unwrap();
    assert!(reused.iter().all(|&seq| seq > max_evaluated));
    // The reused record keeps its own order: b, bind, remove, c.
    let record = second.record(&plan.files[M20].path).unwrap();
    let b = record.writes[0].origin.seq;
    let c = record.writes[1].origin.seq;
    let bind_seq = record.entries[0].origin.seq;
    assert!(b < bind_seq && bind_seq < c);
    assert_eq!(
        second
            .resolve(&KeyPath::parse_dotted("c"))
            .unwrap()
            .origin
            .rank,
        plan.files[M20].rank
    );
}

#[test]
fn staged_prefers_the_strongest_finished_file() {
    let (_root, plan) = fixture("stage-staged-rank");
    let key = KeyPath::parse_dotted("gaps");
    let mut rig = Rig::new(&plan);
    // An evaluator that runs the strongest file before a weaker one.
    rig.begin(M10);
    rig.set("gaps", Value::Int(4), 1);
    rig.ok();
    rig.begin(DEFAULTS);
    rig.set("gaps", Value::Int(1), 1);
    rig.ok();
    rig.begin(MAIN);
    assert_eq!(rig.rec.staged(&key), Some(&Value::Int(4)));
    rig.ok();
}

#[test]
fn merge_lists_fold_every_lower_duplicate() {
    // A merge list whose in-file rule keeps duplicates: the higher rank's
    // entry merges every lower entry of its identity, losing no field.
    let (_root, plan) = fixture("stage-merge-fold");
    let keep_merge = ListSpec {
        name: "outputs",
        aliases: &[],
        order: ListOrder::LastWins,
        across: Combine::MergeFields,
        in_file: InFile::Keep,
        identity_fields: &["output"],
        identity: output_identity,
        parse_identity: parse_table,
    };
    let mut rig = Rig {
        rec: Recorder::new(&plan, std::slice::from_ref(&keep_merge), None),
        files: plan.files.clone(),
        current: 0,
    };
    rig.begin(DEFAULTS);
    rig.add("outputs", 1, &[("output", s("DP-1")), ("mode", s("auto"))])
        .unwrap();
    rig.add(
        "outputs",
        2,
        &[("output", s("HDMI-A-1")), ("x", Value::Int(0))],
    )
    .unwrap();
    rig.add(
        "outputs",
        3,
        &[("output", s("DP-1")), ("scale", Value::Int(2))],
    )
    .unwrap();
    rig.ok();
    rig.begin(M10);
    rig.add(
        "outputs",
        1,
        &[("output", s("DP-1")), ("hdr", Value::Bool(true))],
    )
    .unwrap();
    rig.ok();
    let list = rig.finish().assemble(&keep_merge);
    assert_eq!(column(&list, "output"), ["DP-1", "HDMI-A-1"]);
    let dp = &list[0];
    assert_eq!(field(&dp.entry.fields, "mode"), Some(&s("auto")));
    assert_eq!(field(&dp.entry.fields, "scale"), Some(&Value::Int(2)));
    assert_eq!(field(&dp.entry.fields, "hdr"), Some(&Value::Bool(true)));
    let lines: Vec<(u32, Option<u32>)> =
        dp.merged_from.iter().map(|o| (o.rank.0, o.line)).collect();
    assert_eq!(lines, [(1, Some(1)), (1, Some(3)), (4, Some(1))]);
    assert_eq!(dp.entry.origin.rank, Rank(4));
}

#[test]
fn auto_traits_match_the_threading_summary() {
    fn send_sync<T: Send + Sync>() {}
    fn send<T: Send>() {}
    send_sync::<hypertk_luaconf::paths::Locations>();
    send_sync::<Plan>();
    send_sync::<hypertk_luaconf::catalogue::Catalogue>();
    send_sync::<Generation>();
    send_sync::<ConfigError>();
    send::<Recorder>();
}
