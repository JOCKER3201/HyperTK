//! The report types' serde round trip (feature `serde`). HyperTK, no
//! upstream counterpart.

#![cfg(feature = "serde")]

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use hypertk_luaconf::paths::Program;
use hypertk_luaconf::plan::{LayerKind, Rank};
use hypertk_luaconf::report::{
    ChainItem, ConfigError, EntrySource, FileReport, FileStatusReport, FilesReport, OptionSource,
    OriginReport, RuntimeKind, RuntimeSource, SourcesReport,
};
use hypertk_luaconf::stage::{FileStatus, Origin};
use hypertk_luaconf::value::Value;

fn origin(layer: LayerKind, rank: u32, line: u32) -> OriginReport {
    OriginReport {
        layer,
        rank,
        file: Some(PathBuf::from("/c/hyperwm.lua")),
        line: Some(line),
        seq: u64::from(line) * 10,
    }
}

#[test]
fn values_serialise_untagged() {
    let value = Value::List(vec![
        Value::Int(3),
        Value::Float(3.0),
        Value::Float(-0.5),
        Value::Nil,
        Value::Function(7),
        Value::Bool(false),
        Value::Str("x".into()),
        Value::Map(BTreeMap::from([("k".to_owned(), Value::Int(-1))])),
    ]);
    let json = serde_json::to_string(&value).unwrap();
    assert_eq!(json, r#"[3,3.0,-0.5,null,null,false,"x",{"k":-1}]"#);
    let back: Value = serde_json::from_str(&json).unwrap();
    let Value::List(items) = &back else {
        panic!("{back:?}")
    };
    assert_eq!(items[0], Value::Int(3));
    assert_eq!(items[1], Value::Float(3.0));
    assert_eq!(items[4], Value::Nil, "a function comes back as nil");
    let big: Value = serde_json::from_str("18446744073709551615").unwrap();
    assert!(matches!(big, Value::Float(_)));
}

#[test]
fn sources_report_round_trip() {
    let report = SourcesReport {
        generation: 4,
        program: Program::HyperWm,
        options: vec![OptionSource {
            key: "general.gaps_in".to_owned(),
            value: Value::Int(5),
            effective: Some("5 5 5 5".to_owned()),
            origin: origin(LayerKind::Main, 7, 12),
            chain: vec![
                ChainItem {
                    value: Value::Float(2.0),
                    origin: origin(LayerKind::Module, 5, 3),
                },
                ChainItem {
                    value: Value::Int(1),
                    origin: origin(LayerKind::Defaults, 1, 1),
                },
            ],
        }],
        lists: vec![EntrySource {
            list: "binds".to_owned(),
            index: 0,
            identity: Some(BTreeMap::from([("key".to_owned(), "Q".to_owned())])),
            fields: BTreeMap::from([("run".to_owned(), Value::Function(2))]),
            origin: origin(LayerKind::Main, 7, 20),
            merged_from: vec![origin(LayerKind::Main, 7, 20)],
            has_callback: true,
        }],
        runtime: vec![RuntimeSource {
            key: Some("general.gaps_out".to_owned()),
            list: None,
            value: Value::Float(10.0),
            kind: RuntimeKind::Keyword,
        }],
    };
    let json = serde_json::to_string(&report).unwrap();
    assert!(json.contains(r#""program":"hyperwm""#), "{json}");
    assert!(json.contains(r#""layer":"main""#), "{json}");
    assert!(json.contains(r#""kind":"keyword""#), "{json}");
    let back: SourcesReport = serde_json::from_str(&json).unwrap();
    assert_eq!(back.options, report.options);
    assert_eq!(back.runtime, report.runtime);
    assert_eq!(back.lists[0].fields["run"], Value::Nil);
    assert_eq!(back.options[0].chain[0].value, Value::Float(2.0));
    assert_eq!(back.options[0].chain[1].value, Value::Int(1));
}

#[test]
fn files_report_round_trip() {
    let error = ConfigError {
        file: Some(PathBuf::from("/c/hyperwm.lua.d/20-binds.lua")),
        line: Some(14),
        message: "boom".to_owned(),
    };
    let report = FilesReport {
        generation: 2,
        program: Program::HyperShell,
        config_dir: PathBuf::from("/c"),
        main_file: PathBuf::from("/c/hyper-shell.lua"),
        safe_mode: false,
        autoreload: true,
        unmigrated: None,
        files: vec![FileReport {
            path: PathBuf::from("/c/hyper-shell.lua.d/20-binds.lua"),
            layer: LayerKind::Module,
            rank: 3,
            status: FileStatusReport::ReusedLastGood,
            error: Some(error.clone()),
            warning: Some("writable by group".to_owned()),
            dropped_callbacks: 2,
        }],
        errors: vec![error],
    };
    let json = serde_json::to_string(&report).unwrap();
    assert!(json.contains(r#""status":"reused_last_good""#), "{json}");
    assert!(json.contains(r#""program":"hyper-shell""#), "{json}");
    let back: FilesReport = serde_json::from_str(&json).unwrap();
    assert_eq!(back, report);
}

#[test]
fn conversions_from_the_stage() {
    let origin = Origin {
        file: Arc::from(Path::new("/c/hyperde.lua")),
        line: Some(3),
        kind: LayerKind::Main,
        rank: Rank(9),
        seq: 42,
    };
    let report = OriginReport::from(&origin);
    assert_eq!(report.layer, LayerKind::Main);
    assert_eq!(report.rank, 9);
    assert_eq!(report.file.as_deref(), Some(Path::new("/c/hyperde.lua")));
    assert_eq!((report.line, report.seq), (Some(3), 42));

    let error = ConfigError {
        file: None,
        line: None,
        message: "x".into(),
    };
    assert_eq!(
        FileStatusReport::from(&FileStatus::Ok),
        FileStatusReport::Ok
    );
    assert_eq!(
        FileStatusReport::from(&FileStatus::Refused {
            error: error.clone()
        }),
        FileStatusReport::Refused
    );
    assert_eq!(
        FileStatusReport::from(&FileStatus::ReusedLastGood {
            error: error.clone(),
            dropped_callbacks: 1
        }),
        FileStatusReport::ReusedLastGood
    );
    assert_eq!(
        FileStatusReport::from(&FileStatus::Skipped { error }),
        FileStatusReport::Skipped
    );
}
