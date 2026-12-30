//! Catalogue validation, lookups and value checks. HyperTK, no upstream
//! counterpart.

use std::collections::BTreeMap;

use hypertk_luaconf::catalogue::{Apply, Catalogue, KeyDesc, Storage, Strictness, ValueType};
use hypertk_luaconf::value::{KeyPath, Value};

fn key(path: &str, ty: ValueType, default: Value) -> KeyDesc {
    KeyDesc {
        path: KeyPath(path.split('.').map(str::to_owned).collect()),
        ty,
        default,
        summary: String::new(),
        description: String::new(),
        apply: Apply::Live,
        storage: Storage::Setting,
        legacy_id: None,
        secret: false,
        bridge: None,
    }
}

fn s(v: &str) -> Value {
    Value::Str(v.to_owned())
}

fn map(pairs: &[(&str, Value)]) -> Value {
    Value::Map(
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), v.clone()))
            .collect(),
    )
}

fn sample() -> Catalogue {
    let mut dark = key("dark_mode", ValueType::Bool, Value::Bool(false));
    dark.legacy_id = Some("/org/hyperde/shell/dark-mode".to_owned());
    let keys = vec![
        dark,
        key(
            "idle.dim_ac",
            ValueType::Int { min: 0, max: 3600 },
            Value::Int(120),
        ),
        key(
            "scale",
            ValueType::Double { min: 0.5, max: 3.0 },
            Value::Int(1),
        ),
        key(
            "clock.format",
            ValueType::Enum(vec!["12h".into(), "24h".into()]),
            s("24h"),
        ),
        key(
            "background.never_stop",
            ValueType::Array(Box::new(ValueType::Str)),
            Value::Map(BTreeMap::new()),
        ),
        key(
            "gaps",
            ValueType::Tuple(vec![ValueType::Int { min: 0, max: 100 }; 4]),
            Value::List(vec![Value::Int(5); 4]),
        ),
        key(
            "portal.screencopy",
            ValueType::Struct(vec![
                ("max_fps".into(), ValueType::Int { min: 1, max: 1000 }),
                ("force_shm".into(), ValueType::Bool),
            ]),
            map(&[("max_fps", Value::Int(120))]),
        ),
        key("labels", ValueType::Map(Box::new(ValueType::Str)), map(&[])),
        key(
            "notifications.apps.*.enable",
            ValueType::Bool,
            Value::Bool(true),
        ),
        key(
            "notifications.apps.*.show_banners",
            ValueType::Bool,
            Value::Bool(true),
        ),
        key(
            "notifications.apps.special.enable",
            ValueType::Bool,
            Value::Bool(false),
        ),
        key("col.active", ValueType::Any, Value::Nil),
    ];
    Catalogue::new(keys, Strictness::Strict).expect("a valid catalogue")
}

fn path(s: &str) -> KeyPath {
    KeyPath(s.split('.').map(str::to_owned).collect())
}

#[test]
fn new_normalises_defaults_and_keeps_order() {
    let catalogue = sample();
    assert_eq!(catalogue.strictness(), Strictness::Strict);
    assert_eq!(catalogue.keys().count(), 12);
    assert_eq!(catalogue.keys().next().unwrap().path, path("dark_mode"));
    assert_eq!(
        catalogue.get(&path("scale")).unwrap().default,
        Value::Float(1.0)
    );
    assert_eq!(
        catalogue
            .get(&path("background.never_stop"))
            .unwrap()
            .default,
        Value::List(Vec::new())
    );
}

#[test]
fn new_rejects_invalid_catalogues() {
    let duplicate = Catalogue::new(
        vec![
            key("a", ValueType::Bool, Value::Bool(true)),
            key("a", ValueType::Str, s("")),
        ],
        Strictness::Strict,
    );
    assert!(duplicate.unwrap_err().message.contains("duplicate key 'a'"));

    let bad_default = Catalogue::new(
        vec![key("a", ValueType::Int { min: 0, max: 10 }, Value::Int(11))],
        Strictness::Lenient,
    );
    let message = bad_default.unwrap_err().message;
    assert!(
        message.contains("default of 'a'") && message.contains("out of range"),
        "{message}"
    );

    let nil_default = Catalogue::new(
        vec![key("a", ValueType::Str, Value::Nil)],
        Strictness::Strict,
    );
    assert!(nil_default.is_err());

    let section = Catalogue::new(
        vec![
            key("idle", ValueType::Bool, Value::Bool(true)),
            key("idle.dim", ValueType::Bool, Value::Bool(true)),
        ],
        Strictness::Strict,
    );
    assert!(
        section
            .unwrap_err()
            .message
            .contains("both a key and a section")
    );

    let wildcard_section = Catalogue::new(
        vec![
            key("apps", ValueType::Map(Box::new(ValueType::Bool)), map(&[])),
            key("apps.*.enable", ValueType::Bool, Value::Bool(true)),
        ],
        Strictness::Strict,
    );
    assert!(wildcard_section.is_err());

    let mut a = key("a", ValueType::Bool, Value::Bool(true));
    let mut b = key("b", ValueType::Bool, Value::Bool(true));
    a.legacy_id = Some("/x".into());
    b.legacy_id = Some("/x".into());
    assert!(Catalogue::new(vec![a, b], Strictness::Strict).is_err());
}

#[test]
fn get_resolves_map_positions() {
    let catalogue = sample();
    let app = KeyPath(vec![
        "notifications".into(),
        "apps".into(),
        "org.example.App".into(),
        "enable".into(),
    ]);
    assert_eq!(
        catalogue.get(&app).unwrap().path,
        path("notifications.apps.*.enable")
    );
    let special = path("notifications.apps.special.enable");
    assert_eq!(
        catalogue.get(&special).unwrap().default,
        Value::Bool(false),
        "the literal key wins"
    );
    let banners = KeyPath(vec![
        "notifications".into(),
        "apps".into(),
        "x".into(),
        "show_banners".into(),
    ]);
    assert!(catalogue.get(&banners).is_some());
    assert!(
        catalogue
            .get(&path("notifications.apps.x.unknown"))
            .is_none()
    );
    assert!(catalogue.get(&path("notifications.apps")).is_none());
    assert!(catalogue.get(&path("missing")).is_none());
}

#[test]
fn legacy_ids_and_leaves() {
    let catalogue = sample();
    assert_eq!(
        catalogue
            .by_legacy_id("/org/hyperde/shell/dark-mode")
            .unwrap()
            .path,
        path("dark_mode")
    );
    assert!(catalogue.by_legacy_id("/nope").is_none());

    assert!(!catalogue.is_leaf(&KeyPath(Vec::new())));
    assert!(!catalogue.is_leaf(&path("idle")));
    assert!(catalogue.is_leaf(&path("idle.dim_ac")));
    assert!(!catalogue.is_leaf(&path("notifications")));
    assert!(!catalogue.is_leaf(&path("notifications.apps")));
    assert!(!catalogue.is_leaf(&path("notifications.apps.org_example")));
    assert!(catalogue.is_leaf(&path("notifications.apps.org_example.enable")));
    assert!(
        catalogue.is_leaf(&path("labels")),
        "a Map-typed key is one value"
    );
    assert!(catalogue.is_leaf(&path("gaps")));
    assert!(
        catalogue.is_leaf(&path("unknown")),
        "unknown keys are reported where they start"
    );
    assert!(catalogue.is_leaf(&path("idle.unknown")));
}

#[test]
fn check_scalars() {
    let c = sample();
    assert_eq!(
        c.check(&path("dark_mode"), &Value::Bool(true)),
        Ok(Value::Bool(true))
    );
    let err = c.check(&path("dark_mode"), &s("yes")).unwrap_err();
    assert_eq!(
        err,
        "error setting 'dark_mode': expected a boolean, got a string"
    );

    assert_eq!(
        c.check(&path("idle.dim_ac"), &Value::Int(60)),
        Ok(Value::Int(60))
    );
    assert_eq!(
        c.check(&path("idle.dim_ac"), &Value::Float(60.0)),
        Ok(Value::Int(60))
    );
    assert!(
        c.check(&path("idle.dim_ac"), &Value::Float(60.5))
            .unwrap_err()
            .contains("not an integer")
    );
    assert!(
        c.check(&path("idle.dim_ac"), &Value::Int(-1))
            .unwrap_err()
            .contains("out of range [0, 3600]")
    );
    assert!(c.check(&path("idle.dim_ac"), &Value::Int(3601)).is_err());

    assert_eq!(
        c.check(&path("scale"), &Value::Int(2)),
        Ok(Value::Float(2.0))
    );
    assert_eq!(
        c.check(&path("scale"), &Value::Float(1.25)),
        Ok(Value::Float(1.25))
    );
    assert!(c.check(&path("scale"), &Value::Float(0.25)).is_err());
    assert!(c.check(&path("scale"), &Value::Float(f64::NAN)).is_err());

    assert_eq!(c.check(&path("clock.format"), &s("12h")), Ok(s("12h")));
    let err = c.check(&path("clock.format"), &s("36h")).unwrap_err();
    assert!(err.contains("'36h' is not one of: 12h, 24h"), "{err}");

    let err = c.check(&path("nope.key"), &Value::Int(1)).unwrap_err();
    assert_eq!(err, "unknown config key 'nope.key'");
    assert!(c.check(&path("dark_mode"), &Value::Function(1)).is_err());
    assert!(
        c.check(&path("dark_mode"), &Value::Nil)
            .unwrap_err()
            .contains("got nil")
    );
}

#[test]
fn check_compound_types() {
    let c = sample();
    let list = Value::List(vec![s("a"), s("b")]);
    assert_eq!(
        c.check(&path("background.never_stop"), &list),
        Ok(list.clone())
    );
    assert_eq!(
        c.check(&path("background.never_stop"), &map(&[])),
        Ok(Value::List(Vec::new())),
        "an empty table is an empty list"
    );
    let err = c
        .check(
            &path("background.never_stop"),
            &Value::List(vec![s("a"), Value::Int(1)]),
        )
        .unwrap_err();
    assert!(err.contains("item 2: expected a string"), "{err}");

    let gaps = Value::List(vec![
        Value::Int(1),
        Value::Int(2),
        Value::Float(3.0),
        Value::Int(4),
    ]);
    assert_eq!(
        c.check(&path("gaps"), &gaps),
        Ok(Value::List((1..=4).map(Value::Int).collect()))
    );
    assert!(
        c.check(&path("gaps"), &Value::List(vec![Value::Int(1)]))
            .unwrap_err()
            .contains("4 items")
    );

    let screencopy = map(&[
        ("max_fps", Value::Int(60)),
        ("force_shm", Value::Bool(true)),
    ]);
    assert_eq!(
        c.check(&path("portal.screencopy"), &screencopy),
        Ok(screencopy.clone())
    );
    assert_eq!(c.check(&path("portal.screencopy"), &map(&[])), Ok(map(&[])));
    let err = c
        .check(&path("portal.screencopy"), &map(&[("fps", Value::Int(1))]))
        .unwrap_err();
    assert!(err.contains("unknown field 'fps'"), "{err}");
    let err = c
        .check(
            &path("portal.screencopy"),
            &map(&[("max_fps", Value::Int(0))]),
        )
        .unwrap_err();
    assert!(err.contains("max_fps: 0 is out of range"), "{err}");

    let labels = map(&[("a", s("x")), ("b", s("y"))]);
    assert_eq!(c.check(&path("labels"), &labels), Ok(labels.clone()));
    assert!(
        c.check(&path("labels"), &map(&[("a", Value::Int(1))]))
            .is_err()
    );
    assert_eq!(
        c.check(&path("labels"), &Value::List(Vec::new())),
        Ok(map(&[]))
    );

    let any = Value::List(vec![s("rgba(ffffffff)"), Value::Int(45)]);
    assert_eq!(c.check(&path("col.active"), &any), Ok(any.clone()));
    assert_eq!(
        c.check(&path("col.active"), &Value::Function(9)),
        Ok(Value::Function(9))
    );

    let app = KeyPath(vec![
        "notifications".into(),
        "apps".into(),
        "org.example.App".into(),
        "enable".into(),
    ]);
    assert_eq!(c.check(&app, &Value::Bool(false)), Ok(Value::Bool(false)));
    let err = c.check(&app, &Value::Int(0)).unwrap_err();
    assert!(
        err.starts_with("error setting 'notifications.apps[\"org.example.App\"].enable'"),
        "{err}"
    );
}
