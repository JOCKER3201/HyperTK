//! HyperTK, no upstream counterpart: GSettings schemas (`.gschema.xml`
//! parsing with quick-xml, compilation to the `gschemas.compiled` GVDB
//! layout of `glib-compile-schemas`, reading compiled schemas).

use std::collections::{BTreeMap, BTreeSet};
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

use hypertk_gvariant::{ByteOrder, Variant, VariantType};
use hypertk_gvdb::{GvdbFile, Item, Table, TableBuilder};
use quick_xml::events::Event;

use crate::value;

/// A schema error.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SchemaError {
    /// The file (or schema id) it is about.
    pub file: String,
    /// What is wrong.
    pub message: String,
}

impl fmt::Display for SchemaError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.file, self.message)
    }
}

impl std::error::Error for SchemaError {}

/// One key of a schema.
#[derive(Clone, Debug, PartialEq)]
pub struct SchemaKey {
    /// Name.
    pub name: String,
    /// Type (for enum and flags keys: `s` and `as`).
    pub value_type: VariantType,
    /// Default value (parsed from the text form, overrides applied).
    pub default: Variant,
    /// Summary.
    pub summary: Option<String>,
    /// Description.
    pub description: Option<String>,
    /// `<range min max>`.
    pub range: Option<(Variant, Variant)>,
    /// `<choices>` (or the nicks of the enum).
    pub choices: Vec<String>,
    /// `<aliases>`: (alias, target).
    pub aliases: Vec<(String, String)>,
    /// `enum="id"` (empty when read from a compiled file, which does not
    /// keep the id).
    pub enum_id: Option<String>,
    /// `flags="id"` (empty when read from a compiled file).
    pub flags_id: Option<String>,
    /// The (nick, value) pairs of an enum or flags key, in definition order.
    pub enum_values: Vec<(String, i32)>,
    /// `l10n`: the category (`'m'` messages, `'t'` time) and the
    /// untranslated text (`context` + U+0004 + text when a context is
    /// given), as `glib-compile-schemas` stores it.
    pub l10n: Option<(char, String)>,
}

/// An `<enum>` or `<flags>`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EnumDef {
    /// Id.
    pub id: String,
    /// (nick, value).
    pub values: Vec<(String, i32)>,
    /// `<flags>` rather than `<enum>`.
    pub flags: bool,
}

/// A `<schema>`.
#[derive(Clone, Debug, PartialEq)]
pub struct SchemaDef {
    /// `id`.
    pub id: String,
    /// `path` (`None`: relocatable).
    pub path: Option<String>,
    /// `gettext-domain`.
    pub gettext_domain: Option<String>,
    /// `extends`.
    pub extends: Option<String>,
    /// `list-of`.
    pub list_of: Option<String>,
    /// Keys.
    pub keys: Vec<SchemaKey>,
    /// `<child name schema>`: (name, schema id).
    pub children: Vec<(String, String)>,
}

/// The content of one `.gschema.xml`.
#[derive(Clone, Debug, PartialEq, Default)]
pub struct SchemaFile {
    /// Schemas.
    pub schemas: Vec<SchemaDef>,
    /// Enums and flags.
    pub enums: Vec<EnumDef>,
}

fn error(file: &str, message: impl Into<String>) -> SchemaError {
    SchemaError {
        file: file.to_owned(),
        message: message.into(),
    }
}

fn ty(text: &str) -> VariantType {
    VariantType::new(text).expect("valid built-in type string")
}

// ---------------------------------------------------------------------------
// A small element tree read with quick-xml.

#[derive(Debug, Default)]
struct Element {
    name: String,
    attributes: Vec<(String, String)>,
    children: Vec<Element>,
    text: String,
    /// Line of the start tag, for messages.
    line: usize,
}

impl Element {
    fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(n, _)| n == name)
            .map(|(_, v)| v.as_str())
    }
}

fn line_of(text: &str, offset: usize) -> usize {
    text.as_bytes()[..offset.min(text.len())]
        .iter()
        .filter(|&&b| b == b'\n')
        .count()
        + 1
}

fn parse_tree(text: &str, file: &str) -> Result<Element, SchemaError> {
    let mut reader = quick_xml::Reader::from_str(text);
    let mut stack: Vec<Element> = vec![Element::default()];
    let xml_error = |reader: &quick_xml::Reader<&[u8]>, e: &dyn fmt::Display| {
        error(
            file,
            format!(
                "line {}: {e}",
                line_of(text, reader.buffer_position() as usize)
            ),
        )
    };
    loop {
        let position = reader.buffer_position() as usize;
        let event = reader.read_event().map_err(|e| xml_error(&reader, &e))?;
        match event {
            Event::Start(ref start) | Event::Empty(ref start) => {
                let mut element = Element {
                    name: String::from_utf8_lossy(start.name().as_ref()).into_owned(),
                    line: line_of(text, position),
                    ..Element::default()
                };
                for attribute in start.attributes() {
                    let attribute = attribute.map_err(|e| xml_error(&reader, &e))?;
                    let value = attribute
                        .normalized_value(quick_xml::XmlVersion::Implicit1_0)
                        .map_err(|e| xml_error(&reader, &e))?;
                    element.attributes.push((
                        String::from_utf8_lossy(attribute.key.as_ref()).into_owned(),
                        value.into_owned(),
                    ));
                }
                if matches!(event, Event::Start(_)) {
                    stack.push(element);
                } else {
                    stack.last_mut().expect("root").children.push(element);
                }
            }
            Event::End(_) => {
                if stack.len() < 2 {
                    return Err(xml_error(&reader, &"unbalanced end tag"));
                }
                let element = stack.pop().expect("checked above");
                stack.last_mut().expect("root").children.push(element);
            }
            Event::Text(t) => {
                let t = t.xml10_content().map_err(|e| xml_error(&reader, &e))?;
                stack.last_mut().expect("root").text.push_str(&t);
            }
            Event::CData(t) => {
                let t = t.decode().map_err(|e| xml_error(&reader, &e))?;
                stack.last_mut().expect("root").text.push_str(&t);
            }
            Event::GeneralRef(r) => {
                let resolved = match r.resolve_char_ref().map_err(|e| xml_error(&reader, &e))? {
                    Some(c) => c,
                    None => match r.decode().map_err(|e| xml_error(&reader, &e))?.as_ref() {
                        "lt" => '<',
                        "gt" => '>',
                        "amp" => '&',
                        "apos" => '\'',
                        "quot" => '"',
                        other => {
                            return Err(xml_error(&reader, &format!("unknown entity &{other};")));
                        }
                    },
                };
                stack.last_mut().expect("root").text.push(resolved);
            }
            Event::Eof => break,
            _ => {}
        }
    }
    if stack.len() != 1 {
        return Err(error(file, "unexpected end of the document"));
    }
    let mut root = stack.pop().expect("checked above");
    let mut elements = root.children.drain(..);
    match (elements.next(), elements.next()) {
        (Some(element), None) => Ok(element),
        _ => Err(error(file, "expected exactly one root element")),
    }
}

// ---------------------------------------------------------------------------
// Parsing.

/// A GSettings key name: lowercase letters, digits and single dashes,
/// starting with a letter, at most 1024 bytes.
fn valid_key_name(name: &str) -> bool {
    let bytes = name.as_bytes();
    !bytes.is_empty()
        && bytes.len() <= 1024
        && bytes[0].is_ascii_lowercase()
        && bytes
            .iter()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || *b == b'-')
        && !name.contains("--")
        && !name.ends_with('-')
}

fn valid_schema_path(path: &str) -> bool {
    path.starts_with('/') && path.ends_with('/') && !path.contains("//")
}

/// Whether a type takes `<range>`.
fn is_numeric(ty: &VariantType) -> bool {
    matches!(ty.as_str(), "y" | "n" | "q" | "i" | "u" | "x" | "t" | "d")
}

/// Whether a type takes `<choices>`: strings and arrays or maybes of them.
fn takes_choices(ty: &VariantType) -> bool {
    matches!(ty.as_str(), "s" | "as" | "ms" | "mas")
}

/// Compares two values of the same numeric type.
fn compare(a: &Variant, b: &Variant) -> Option<std::cmp::Ordering> {
    match (a, b) {
        (Variant::Double(a), Variant::Double(b)) => a.partial_cmp(b),
        (Variant::Uint64(a), Variant::Uint64(b)) => Some(a.cmp(b)),
        _ => Some(a.as_i64()?.cmp(&b.as_i64()?)),
    }
}

/// Whether `value` lies in `range` (inclusive).
pub(crate) fn in_range(value: &Variant, range: &(Variant, Variant)) -> bool {
    use std::cmp::Ordering::*;
    matches!(compare(&range.0, value), Some(Less | Equal))
        && matches!(compare(value, &range.1), Some(Less | Equal))
}

/// The strings a value holds for a choices check (`s`, `as`, `ms`, `mas`).
pub(crate) fn choice_strings(value: &Variant) -> Vec<&str> {
    match value {
        Variant::String(s) => vec![s.as_str()],
        Variant::Array(_, items) => items.iter().filter_map(Variant::as_str).collect(),
        Variant::Maybe(_, Some(inner)) => choice_strings(inner),
        _ => Vec::new(),
    }
}

/// Whether `value` passes the key's type, range and choices.
pub(crate) fn key_accepts(key: &SchemaKey, value: &Variant) -> bool {
    if value.variant_type() != key.value_type {
        return false;
    }
    if let Some(range) = &key.range
        && !in_range(value, range)
    {
        return false;
    }
    if !key.choices.is_empty() {
        return choice_strings(value)
            .iter()
            .all(|s| key.choices.iter().any(|c| c == s));
    }
    true
}

/// The marker type of an `<override>` whose base key is not known yet.
const PENDING_OVERRIDE: &str = "*";

fn parse_value(
    text: &str,
    value_type: &VariantType,
    file: &str,
    what: &str,
) -> Result<Variant, SchemaError> {
    let value = Variant::parse(text.trim(), Some(value_type))
        .map_err(|e| error(file, format!("{what}: cannot parse {text:?}: {e}")))?;
    if &value.variant_type() != value_type {
        return Err(error(
            file,
            format!(
                "{what}: {text:?} has type {} instead of {value_type}",
                value.variant_type()
            ),
        ));
    }
    Ok(value)
}

fn parse_enum(element: &Element, file: &str) -> Result<EnumDef, SchemaError> {
    let flags = element.name == "flags";
    let id = element
        .attribute("id")
        .filter(|id| !id.is_empty())
        .ok_or_else(|| {
            error(
                file,
                format!("line {}: <{}> without id", element.line, element.name),
            )
        })?;
    let mut values: Vec<(String, i32)> = Vec::new();
    for child in &element.children {
        if child.name != "value" {
            return Err(error(
                file,
                format!(
                    "line {}: unexpected <{}> in <{}>",
                    child.line, child.name, element.name
                ),
            ));
        }
        let nick = child.attribute("nick").unwrap_or("");
        if nick.chars().count() < 2 {
            return Err(error(
                file,
                format!(
                    "line {}: nick {nick:?} must be at least 2 characters",
                    child.line
                ),
            ));
        }
        let value_text = child.attribute("value").unwrap_or("");
        let value: i64 = parse_int(value_text).ok_or_else(|| {
            error(
                file,
                format!("line {}: invalid value {value_text:?}", child.line),
            )
        })?;
        let value = if flags {
            let bits = u32::try_from(value)
                .ok()
                .filter(|v| v.count_ones() == 1)
                .ok_or_else(|| {
                    error(
                        file,
                        format!("line {}: flags values must be single bits", child.line),
                    )
                })?;
            bits as i32
        } else {
            i32::try_from(value).map_err(|_| {
                error(
                    file,
                    format!("line {}: value {value} out of range", child.line),
                )
            })?
        };
        if values.iter().any(|(n, _)| n == nick) {
            return Err(error(
                file,
                format!("line {}: duplicate nick {nick:?}", child.line),
            ));
        }
        values.push((nick.to_owned(), value));
    }
    if values.is_empty() {
        return Err(error(
            file,
            format!("<{}> {id} has no values", element.name),
        ));
    }
    Ok(EnumDef {
        id: id.to_owned(),
        values,
        flags,
    })
}

fn parse_int(text: &str) -> Option<i64> {
    let text = text.trim();
    let (negative, digits) = match text.strip_prefix('-') {
        Some(rest) => (true, rest),
        None => (false, text),
    };
    let magnitude = match digits
        .strip_prefix("0x")
        .or_else(|| digits.strip_prefix("0X"))
    {
        Some(hex) => i64::from_str_radix(hex, 16).ok()?,
        None => digits.parse::<i64>().ok()?,
    };
    Some(if negative { -magnitude } else { magnitude })
}

struct KeyContext<'a> {
    file: &'a str,
    schema_id: &'a str,
    gettext_domain: Option<&'a str>,
    enums: &'a [EnumDef],
}

fn parse_key(element: &Element, cx: &KeyContext<'_>) -> Result<SchemaKey, SchemaError> {
    let file = cx.file;
    let name = element.attribute("name").unwrap_or("");
    let at = format!("line {}: key {name:?} of {}", element.line, cx.schema_id);
    if !valid_key_name(name) {
        return Err(error(file, format!("{at}: invalid key name")));
    }
    let enum_id = element.attribute("enum").map(str::to_owned);
    let flags_id = element.attribute("flags").map(str::to_owned);
    let declared = [
        element.attribute("type").is_some(),
        enum_id.is_some(),
        flags_id.is_some(),
    ]
    .iter()
    .filter(|b| **b)
    .count();
    if declared != 1 {
        return Err(error(
            file,
            format!("{at}: exactly one of type, enum and flags is required"),
        ));
    }
    let value_type = if let Some(text) = element.attribute("type") {
        let value_type = VariantType::new(text)
            .map_err(|e| error(file, format!("{at}: invalid type {text:?}: {e}")))?;
        if !value_type.is_definite() {
            return Err(error(file, format!("{at}: type {text:?} is not definite")));
        }
        value_type
    } else if enum_id.is_some() {
        ty("s")
    } else {
        ty("as")
    };
    let enum_def = enum_id
        .as_deref()
        .or(flags_id.as_deref())
        .and_then(|id| cx.enums.iter().find(|e| e.id == id));
    if let Some(def) = enum_def
        && def.flags != flags_id.is_some()
    {
        let kind = if def.flags { "enum" } else { "flags" };
        return Err(error(file, format!("{at}: {} is not a {kind}", def.id)));
    }

    let mut key = SchemaKey {
        name: name.to_owned(),
        value_type: value_type.clone(),
        default: Variant::default_for(&value_type),
        summary: None,
        description: None,
        range: None,
        choices: enum_def
            .map(|d| d.values.iter().map(|(n, _)| n.clone()).collect())
            .unwrap_or_default(),
        aliases: Vec::new(),
        enum_id,
        flags_id,
        enum_values: enum_def.map(|d| d.values.clone()).unwrap_or_default(),
        l10n: None,
    };
    let mut default_text = None;
    for child in &element.children {
        match child.name.as_str() {
            "default" => {
                if default_text.is_some() {
                    return Err(error(file, format!("{at}: more than one <default>")));
                }
                default_text = Some(child.text.clone());
                if let Some(category) = child.attribute("l10n") {
                    let category = match category {
                        "messages" => 'm',
                        "time" => 't',
                        other => {
                            return Err(error(
                                file,
                                format!("{at}: unknown l10n category {other:?}"),
                            ));
                        }
                    };
                    if cx.gettext_domain.is_none() {
                        return Err(error(
                            file,
                            format!("{at}: l10n requested, but no gettext domain given"),
                        ));
                    }
                    let text = child.text.trim();
                    let stored = match child.attribute("context") {
                        Some(context) => format!("{context}\u{4}{text}"),
                        None => text.to_owned(),
                    };
                    key.l10n = Some((category, stored));
                }
            }
            "summary" => key.summary = Some(child.text.trim().to_owned()),
            "description" => key.description = Some(child.text.trim().to_owned()),
            "range" => {
                if !is_numeric(&value_type) {
                    return Err(error(file, format!("{at}: <range> on a non-numeric type")));
                }
                let min = match child.attribute("min") {
                    Some(text) => parse_value(text, &value_type, file, &at)?,
                    None => numeric_limit(&value_type, false),
                };
                let max = match child.attribute("max") {
                    Some(text) => parse_value(text, &value_type, file, &at)?,
                    None => numeric_limit(&value_type, true),
                };
                if compare(&min, &max) == Some(std::cmp::Ordering::Greater) {
                    return Err(error(file, format!("{at}: <range> min is above max")));
                }
                key.range = Some((min, max));
            }
            "choices" => {
                if !takes_choices(&value_type) || key.enum_id.is_some() || key.flags_id.is_some() {
                    return Err(error(
                        file,
                        format!("{at}: <choices> not allowed for this key"),
                    ));
                }
                for choice in &child.children {
                    let value = choice.attribute("value").unwrap_or("");
                    if choice.name != "choice" || key.choices.iter().any(|c| c == value) {
                        return Err(error(file, format!("{at}: invalid or duplicate <choice>")));
                    }
                    key.choices.push(value.to_owned());
                }
                if key.choices.is_empty() {
                    return Err(error(file, format!("{at}: empty <choices>")));
                }
            }
            "aliases" => {
                for alias in &child.children {
                    let (Some(value), Some(target)) =
                        (alias.attribute("value"), alias.attribute("target"))
                    else {
                        return Err(error(file, format!("{at}: <alias> needs value and target")));
                    };
                    key.aliases.push((value.to_owned(), target.to_owned()));
                }
            }
            other => return Err(error(file, format!("{at}: unexpected <{other}>"))),
        }
    }
    let default_text = default_text.ok_or_else(|| error(file, format!("{at}: no <default>")))?;
    key.default = parse_value(&default_text, &value_type, file, &at)?;
    validate_key(
        &key,
        file,
        &at,
        enum_def.is_some() || (key.enum_id.is_none() && key.flags_id.is_none()),
    )?;
    Ok(key)
}

/// The smallest (`max = false`) or largest value of a numeric type.
fn numeric_limit(value_type: &VariantType, max: bool) -> Variant {
    match (value_type.as_str(), max) {
        ("y", false) => Variant::Byte(u8::MIN),
        ("y", true) => Variant::Byte(u8::MAX),
        ("n", false) => Variant::Int16(i16::MIN),
        ("n", true) => Variant::Int16(i16::MAX),
        ("q", false) => Variant::Uint16(u16::MIN),
        ("q", true) => Variant::Uint16(u16::MAX),
        ("i", false) => Variant::Int32(i32::MIN),
        ("i", true) => Variant::Int32(i32::MAX),
        ("u", false) => Variant::Uint32(u32::MIN),
        ("u", true) => Variant::Uint32(u32::MAX),
        ("x", false) => Variant::Int64(i64::MIN),
        ("x", true) => Variant::Int64(i64::MAX),
        ("t", false) => Variant::Uint64(u64::MIN),
        ("t", true) => Variant::Uint64(u64::MAX),
        ("d", false) => Variant::Double(f64::MIN),
        _ => Variant::Double(f64::MAX),
    }
}

/// Checks the default against range and choices, and alias targets.
/// `complete`: the key's enum (if any) is known.
fn validate_key(key: &SchemaKey, file: &str, at: &str, complete: bool) -> Result<(), SchemaError> {
    if !complete {
        return Ok(());
    }
    if !key_accepts(key, &key.default) {
        return Err(error(
            file,
            format!(
                "{at}: the default {} is not allowed by the key's range or choices",
                key.default.print(true)
            ),
        ));
    }
    for (alias, target) in &key.aliases {
        if key.flags_id.is_some() {
            return Err(error(file, format!("{at}: flags keys take no aliases")));
        }
        if key.choices.is_empty() {
            return Err(error(
                file,
                format!("{at}: <aliases> need choices or an enum"),
            ));
        }
        if !key.choices.iter().any(|c| c == target) {
            return Err(error(
                file,
                format!("{at}: alias target {target:?} is not a choice"),
            ));
        }
        if key.choices.iter().any(|c| c == alias)
            || key.aliases.iter().filter(|(a, _)| a == alias).count() > 1
        {
            return Err(error(file, format!("{at}: alias {alias:?} conflicts")));
        }
    }
    Ok(())
}

/// Parses a `.gschema.xml` (the rules of `glib-compile-schemas --strict`
/// where they decide validity).
///
/// An `<override>` of a key the extended schema defines in another file is
/// kept as a key of type `*` whose default is the override's text; [`compile`]
/// resolves it against the base schema.
pub fn parse_schema_xml(text: &str, file_name: &str) -> Result<SchemaFile, SchemaError> {
    let file = file_name;
    let root = parse_tree(text, file)?;
    if root.name != "schemalist" {
        return Err(error(
            file,
            format!("the root element is <{}>, not <schemalist>", root.name),
        ));
    }
    let list_domain = root.attribute("gettext-domain");
    let mut result = SchemaFile::default();
    for element in &root.children {
        if element.name == "enum" || element.name == "flags" {
            let def = parse_enum(element, file)?;
            if result.enums.iter().any(|e| e.id == def.id) {
                return Err(error(file, format!("duplicate enum {}", def.id)));
            }
            result.enums.push(def);
        }
    }
    for element in &root.children {
        match element.name.as_str() {
            "enum" | "flags" => {}
            "schema" => {
                let schema = parse_schema(element, file, list_domain, &result.enums)?;
                if result.schemas.iter().any(|s| s.id == schema.id) {
                    return Err(error(file, format!("duplicate schema {}", schema.id)));
                }
                result.schemas.push(schema);
            }
            other => {
                return Err(error(
                    file,
                    format!("line {}: unexpected <{other}>", element.line),
                ));
            }
        }
    }
    // Extends within the file: merge the base keys now.
    let snapshot = result.schemas.clone();
    for schema in &mut result.schemas {
        resolve_extends(schema, &snapshot, file, &mut Vec::new())?;
    }
    Ok(result)
}

fn parse_schema(
    element: &Element,
    file: &str,
    list_domain: Option<&str>,
    enums: &[EnumDef],
) -> Result<SchemaDef, SchemaError> {
    let id = element
        .attribute("id")
        .filter(|id| !id.is_empty())
        .ok_or_else(|| error(file, format!("line {}: <schema> without id", element.line)))?;
    let path = element.attribute("path").map(str::to_owned);
    let list_of = element.attribute("list-of").map(str::to_owned);
    if let Some(path) = &path {
        if !valid_schema_path(path) {
            return Err(error(file, format!("schema {id}: invalid path {path:?}")));
        }
        if list_of.is_some() && !path.ends_with(":/") {
            return Err(error(
                file,
                format!("schema {id}: the path of a list must end with \":/\""),
            ));
        }
    }
    let gettext_domain = element.attribute("gettext-domain").or(list_domain);
    let cx = KeyContext {
        file,
        schema_id: id,
        gettext_domain,
        enums,
    };
    let mut schema = SchemaDef {
        id: id.to_owned(),
        path,
        gettext_domain: gettext_domain.map(str::to_owned),
        extends: element.attribute("extends").map(str::to_owned),
        list_of,
        keys: Vec::new(),
        children: Vec::new(),
    };
    let mut names = BTreeSet::new();
    for child in &element.children {
        match child.name.as_str() {
            "key" => {
                let key = parse_key(child, &cx)?;
                if !names.insert(key.name.clone()) {
                    return Err(error(
                        file,
                        format!("schema {id}: duplicate key {}", key.name),
                    ));
                }
                schema.keys.push(key);
            }
            "child" => {
                let (Some(name), Some(child_schema)) =
                    (child.attribute("name"), child.attribute("schema"))
                else {
                    return Err(error(
                        file,
                        format!("schema {id}: <child> needs name and schema"),
                    ));
                };
                if name.is_empty() || name.contains('/') || !names.insert(format!("{name}/")) {
                    return Err(error(
                        file,
                        format!("schema {id}: invalid child name {name:?}"),
                    ));
                }
                schema
                    .children
                    .push((name.to_owned(), child_schema.to_owned()));
            }
            "override" => {
                if schema.extends.is_none() {
                    return Err(error(
                        file,
                        format!("schema {id}: <override> without extends"),
                    ));
                }
                let name = child.attribute("name").unwrap_or("");
                if !names.insert(name.to_owned()) {
                    return Err(error(file, format!("schema {id}: duplicate key {name}")));
                }
                let mut key = pending_override(name, &child.text);
                if let Some(category) = child.attribute("l10n") {
                    let category = if category == "time" { 't' } else { 'm' };
                    let text = child.text.trim();
                    key.l10n = Some((
                        category,
                        match child.attribute("context") {
                            Some(context) => format!("{context}\u{4}{text}"),
                            None => text.to_owned(),
                        },
                    ));
                }
                schema.keys.push(key);
            }
            other => {
                return Err(error(
                    file,
                    format!("line {}: unexpected <{other}> in schema {id}", child.line),
                ));
            }
        }
    }
    Ok(schema)
}

fn pending_override(name: &str, text: &str) -> SchemaKey {
    SchemaKey {
        name: name.to_owned(),
        value_type: ty(PENDING_OVERRIDE),
        default: Variant::String(text.to_owned()),
        summary: None,
        description: None,
        range: None,
        choices: Vec::new(),
        aliases: Vec::new(),
        enum_id: None,
        flags_id: None,
        enum_values: Vec::new(),
        l10n: None,
    }
}

fn is_pending(key: &SchemaKey) -> bool {
    key.value_type.as_str() == PENDING_OVERRIDE
}

/// Merges the keys of the extended schema (from `all`) into `schema`;
/// pending overrides are parsed against the base key. A base that is not
/// in `all` is left for later.
fn resolve_extends(
    schema: &mut SchemaDef,
    all: &[SchemaDef],
    file: &str,
    seen: &mut Vec<String>,
) -> Result<(), SchemaError> {
    let Some(base_id) = schema.extends.clone() else {
        return Ok(());
    };
    if seen.contains(&schema.id) {
        return Err(error(file, format!("schema {}: extends itself", schema.id)));
    }
    let Some(base) = all.iter().find(|s| s.id == base_id) else {
        return Ok(());
    };
    if base.path.is_some() {
        return Err(error(
            file,
            format!(
                "schema {}: cannot extend {base_id}, which has a path",
                schema.id
            ),
        ));
    }
    let mut base = base.clone();
    seen.push(schema.id.clone());
    resolve_extends(&mut base, all, file, seen)?;
    seen.pop();
    if base.keys.iter().any(is_pending) {
        return Ok(());
    }
    let mut keys = Vec::new();
    for base_key in &base.keys {
        match schema.keys.iter().find(|k| k.name == base_key.name) {
            Some(own) if is_pending(own) => {
                let text = own.default.as_str().unwrap_or_default();
                let at = format!("override {:?} of {}", own.name, schema.id);
                let mut key = base_key.clone();
                key.default = parse_value(text, &key.value_type, file, &at)?;
                if own.l10n.is_some() {
                    key.l10n = own.l10n.clone();
                }
                validate_key(&key, file, &at, true)?;
                keys.push(key);
            }
            // Merged before (the base was in the same file): keep it.
            Some(own) if own.value_type == base_key.value_type => keys.push(own.clone()),
            Some(_) => {
                return Err(error(
                    file,
                    format!(
                        "schema {}: redefines key {} of {base_id}",
                        schema.id, base_key.name
                    ),
                ));
            }
            None => keys.push(base_key.clone()),
        }
    }
    for own in &schema.keys {
        if is_pending(own) {
            if !base.keys.iter().any(|k| k.name == own.name) {
                return Err(error(
                    file,
                    format!("schema {}: override of unknown key {}", schema.id, own.name),
                ));
            }
        } else if !base.keys.iter().any(|k| k.name == own.name) {
            keys.push(own.clone());
        }
    }
    for child in &base.children {
        if !schema.children.contains(child) {
            schema.children.push(child.clone());
        }
    }
    schema.keys = keys;
    Ok(())
}

/// Applies a `.gschema.override` keyfile (`[schema.id]` groups of
/// `key=text-form value`) to parsed schemas.
pub fn apply_override(
    files: &mut [SchemaFile],
    text: &str,
    file_name: &str,
) -> Result<(), SchemaError> {
    let enums: Vec<EnumDef> = files.iter().flat_map(|f| f.enums.clone()).collect();
    let mut group: Option<String> = None;
    for (number, line) in text.lines().enumerate() {
        let line = line.trim();
        let at = format!("line {}", number + 1);
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(name) = line.strip_prefix('[') {
            let name = name
                .strip_suffix(']')
                .ok_or_else(|| error(file_name, format!("{at}: unterminated group")))?;
            group = Some(name.trim().to_owned());
            continue;
        }
        let Some((key_name, value_text)) = line.split_once('=') else {
            return Err(error(file_name, format!("{at}: expected key=value")));
        };
        let key_name = key_name.trim();
        if key_name.contains('[') {
            // Localised values (`key[locale]`) are not applied.
            continue;
        }
        let Some(schema_id) = group.as_deref() else {
            return Err(error(file_name, format!("{at}: key outside a group")));
        };
        let Some(schema) = files
            .iter_mut()
            .flat_map(|f| f.schemas.iter_mut())
            .find(|s| s.id == schema_id)
        else {
            log::warn!("{file_name}: {at}: no schema {schema_id}; ignored");
            continue;
        };
        let Some(key) = schema.keys.iter_mut().find(|k| k.name == key_name) else {
            return Err(error(
                file_name,
                format!("{at}: schema {schema_id} has no key {key_name}"),
            ));
        };
        let at = format!("{at}: {schema_id}.{key_name}");
        if is_pending(key) {
            key.default = Variant::String(value_text.trim().to_owned());
            continue;
        }
        let value = parse_value(value_text, &key.value_type, file_name, &at)?;
        let mut candidate = key.clone();
        candidate.default = value;
        if candidate.choices.is_empty()
            && let Some(def) = candidate
                .enum_id
                .as_deref()
                .or(candidate.flags_id.as_deref())
                .and_then(|id| enums.iter().find(|e| e.id == id))
        {
            candidate.choices = def.values.iter().map(|(n, _)| n.clone()).collect();
        }
        if !key_accepts(&candidate, &candidate.default) {
            return Err(error(
                file_name,
                format!("{at}: value out of range or not a choice"),
            ));
        }
        key.default = candidate.default;
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Compilation to the `gschemas.compiled` layout.

/// Appends a string chunk of a "strinfo" table: the marker (`0xff` for a
/// nick, `0xfe` for an alias), the string, a NUL, zero padding, and `0xff`
/// as the last byte of the last word.
fn push_strinfo_chunk(words: &mut Vec<u32>, marker: u8, text: &str) {
    let mut bytes = vec![marker];
    bytes.extend_from_slice(text.as_bytes());
    bytes.push(0);
    while (bytes.len() + 1) % 4 != 0 {
        bytes.push(0);
    }
    bytes.push(0xff);
    let (chunks, _) = bytes.as_chunks::<4>();
    words.extend(chunks.iter().map(|c| u32::from_ne_bytes(*c)));
}

/// The "strinfo" table of an enum, flags or choices key: per value a word
/// with its number and a nick chunk; per alias a word with the index of the
/// target's number word and an alias chunk.
fn strinfo(values: &[(String, u32)], aliases: &[(String, String)]) -> Vec<u32> {
    let mut words = Vec::new();
    let mut index = BTreeMap::new();
    for (nick, value) in values {
        index.insert(nick.as_str(), words.len() as u32);
        words.push(*value);
        push_strinfo_chunk(&mut words, 0xff, nick);
    }
    for (alias, target) in aliases {
        words.push(index.get(target.as_str()).copied().unwrap_or(0));
        push_strinfo_chunk(&mut words, 0xfe, alias);
    }
    words
}

/// Reads a "strinfo" table: (nick, value) pairs and (alias, target) pairs.
/// (nick, value) pairs and (alias, target) pairs of a "strinfo" table.
type Strinfo = (Vec<(String, i32)>, Vec<(String, String)>);

fn parse_strinfo(words: &[u32], order: ByteOrder) -> Strinfo {
    let bytes: Vec<u8> = words
        .iter()
        .flat_map(|w| match order {
            ByteOrder::Little => w.to_le_bytes(),
            ByteOrder::Big => w.to_be_bytes(),
        })
        .collect();
    let mut values: Vec<(String, i32, usize)> = Vec::new();
    let mut aliases = Vec::new();
    let mut i = 0;
    while i + 1 < words.len() {
        let number = words[i];
        let start = (i + 1) * 4;
        let marker = bytes[start];
        let Some(len) = bytes[start + 1..].iter().position(|&b| b == 0) else {
            break;
        };
        let text = String::from_utf8_lossy(&bytes[start + 1..start + 1 + len]).into_owned();
        match marker {
            0xff => values.push((text, number as i32, i)),
            0xfe => aliases.push((text, number as usize)),
            _ => break,
        }
        let chunk_words = (len + 3).div_ceil(4);
        i += 1 + chunk_words;
    }
    let aliases = aliases
        .into_iter()
        .filter_map(|(alias, word)| {
            values
                .iter()
                .find(|(_, _, at)| *at == word)
                .map(|(nick, _, _)| (alias, nick.clone()))
        })
        .collect();
    (
        values
            .into_iter()
            .map(|(nick, value, _)| (nick, value))
            .collect(),
        aliases,
    )
}

fn option(code: u8, value: Variant) -> Variant {
    Variant::Tuple(vec![Variant::Byte(code), value])
}

/// The value stored for a key: `(default, (code, option)...)`.
fn key_record(key: &SchemaKey) -> Variant {
    let mut items = vec![key.default.clone()];
    if let Some((category, text)) = &key.l10n {
        items.push(option(
            b'l',
            Variant::Tuple(vec![
                Variant::Byte(*category as u8),
                Variant::String(text.clone()),
            ]),
        ));
    }
    if let Some((min, max)) = &key.range {
        items.push(option(b'r', Variant::Tuple(vec![min.clone(), max.clone()])));
    }
    let words = |values: Vec<(String, u32)>| {
        let words = strinfo(&values, &key.aliases);
        Variant::Array(ty("u"), words.into_iter().map(Variant::Uint32).collect())
    };
    let numbered = || {
        key.enum_values
            .iter()
            .map(|(nick, value)| (nick.clone(), *value as u32))
            .collect()
    };
    if key.enum_id.is_some() {
        items.push(option(b'e', words(numbered())));
    } else if key.flags_id.is_some() {
        items.push(option(b'f', words(numbered())));
    } else if !key.choices.is_empty() {
        let choices = key.choices.iter().map(|c| (c.clone(), 0)).collect();
        items.push(option(b'c', words(choices)));
    }
    Variant::Tuple(items)
}

/// Resolves every schema of `files`: enums looked up across files, extended
/// schemas merged, pending overrides parsed.
fn resolve_all(files: &[SchemaFile]) -> Result<Vec<SchemaDef>, SchemaError> {
    let mut enums: BTreeMap<&str, &EnumDef> = BTreeMap::new();
    for def in files.iter().flat_map(|f| &f.enums) {
        if enums.insert(def.id.as_str(), def).is_some() {
            return Err(error(&def.id, "enum defined twice"));
        }
    }
    let mut all: Vec<SchemaDef> = Vec::new();
    for schema in files.iter().flat_map(|f| &f.schemas) {
        if all.iter().any(|s| s.id == schema.id) {
            return Err(error(&schema.id, "schema defined twice"));
        }
        let mut schema = schema.clone();
        for key in &mut schema.keys {
            let id = key.enum_id.as_deref().or(key.flags_id.as_deref());
            if let Some(id) = id.filter(|_| key.enum_values.is_empty()) {
                let def = enums.get(id).ok_or_else(|| {
                    error(&schema.id, format!("key {}: unknown enum {id}", key.name))
                })?;
                if def.flags != key.flags_id.is_some() {
                    return Err(error(
                        &schema.id,
                        format!("key {}: {id} has the wrong kind", key.name),
                    ));
                }
                key.enum_values = def.values.clone();
                key.choices = def.values.iter().map(|(n, _)| n.clone()).collect();
                let at = format!("key {}", key.name);
                validate_key(key, &schema.id, &at, true)?;
            }
        }
        all.push(schema);
    }
    let snapshot = all.clone();
    for schema in &mut all {
        if let Some(base) = &schema.extends
            && !snapshot.iter().any(|s| &s.id == base)
        {
            return Err(error(&schema.id, format!("extends unknown schema {base}")));
        }
        resolve_extends(schema, &snapshot, &schema.id.clone(), &mut Vec::new())?;
        if let Some(key) = schema.keys.iter().find(|k| is_pending(k)) {
            return Err(error(
                &schema.id,
                format!("override of unknown key {}", key.name),
            ));
        }
    }
    Ok(all)
}

/// Compiles schemas into the bytes of `gschemas.compiled` (a GVDB file
/// GLib's `GSettingsSchemaSource` reads).
pub fn compile(files: &[SchemaFile]) -> Result<Vec<u8>, SchemaError> {
    let schemas = resolve_all(files)?;
    let mut root = TableBuilder::new();
    root.insert("", Item::Directory, None);
    for schema in &schemas {
        let mut table = TableBuilder::new();
        table.insert("", Item::Directory, None);
        for key in &schema.keys {
            table.insert(
                &key.name,
                Item::Value(value::encode(&key_record(key))),
                Some(""),
            );
        }
        for (name, id) in &schema.children {
            table.insert(
                &format!("{name}/"),
                Item::Value(value::encode(&Variant::String(id.clone()))),
                Some(""),
            );
        }
        let string = |s: &str| Item::Value(value::encode(&Variant::String(s.to_owned())));
        if let Some(path) = &schema.path {
            table.insert(".path", string(path), None);
        }
        if let Some(domain) = &schema.gettext_domain {
            // glib-compile-schemas keeps the domain only where it is used.
            if schema.keys.iter().any(|k| k.l10n.is_some()) {
                table.insert(".gettext-domain", string(domain), None);
            }
        }
        if let Some(base) = &schema.extends {
            table.insert(".extends", string(base), None);
        }
        if let Some(list_of) = &schema.list_of {
            table.insert(".list-of", string(list_of), None);
        }
        root.insert(&schema.id, Item::Table(table), Some(""));
    }
    Ok(hypertk_gvdb::to_bytes(&root, false))
}

/// Parses every `*.gschema.xml` and `*.gschema.override` of a directory
/// (overrides in file name order) and compiles them.
pub fn compile_dir(dir: &Path) -> Result<Vec<u8>, SchemaError> {
    let dir_name = dir.display().to_string();
    let entries = std::fs::read_dir(dir).map_err(|e| error(&dir_name, e.to_string()))?;
    let mut names: Vec<PathBuf> = entries
        .filter_map(|e| e.ok().map(|e| e.path()))
        .filter(|p| p.is_file())
        .collect();
    names.sort();
    let mut files = Vec::new();
    for path in names.iter().filter(|p| has_suffix(p, ".gschema.xml")) {
        let name = path.display().to_string();
        let text = std::fs::read_to_string(path).map_err(|e| error(&name, e.to_string()))?;
        files.push(parse_schema_xml(&text, &name)?);
    }
    for path in names.iter().filter(|p| has_suffix(p, ".gschema.override")) {
        let name = path.display().to_string();
        let text = std::fs::read_to_string(path).map_err(|e| error(&name, e.to_string()))?;
        apply_override(&mut files, &text, &name)?;
    }
    compile(&files)
}

fn has_suffix(path: &Path, suffix: &str) -> bool {
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.ends_with(suffix))
}

// ---------------------------------------------------------------------------
// Reading compiled schemas.

/// A schema read from a compiled file.
#[derive(Clone, Debug, PartialEq)]
pub struct Schema {
    /// Id.
    pub id: String,
    /// Path (`None`: relocatable).
    pub path: Option<String>,
    /// Gettext domain.
    pub gettext_domain: Option<String>,
    /// Keys.
    pub keys: Vec<SchemaKey>,
    /// Children: (name, schema id).
    pub children: Vec<(String, String)>,
}

impl Schema {
    /// A key by name.
    pub fn key(&self, name: &str) -> Option<&SchemaKey> {
        self.keys.iter().find(|k| k.name == name)
    }
}

/// A `gschemas.compiled` file.
pub struct CompiledSchemas {
    file: GvdbFile,
}

fn string_value(table: &Table<'_>, key: &str) -> Option<String> {
    match value::decode(table.value(key)?)? {
        Variant::String(s) => Some(s),
        _ => None,
    }
}

fn read_key(name: &str, record: Variant, order: ByteOrder) -> Option<SchemaKey> {
    let Variant::Tuple(items) = record else {
        return None;
    };
    let mut items = items.into_iter();
    let default = items.next()?;
    let mut key = SchemaKey {
        name: name.to_owned(),
        value_type: default.variant_type(),
        default,
        summary: None,
        description: None,
        range: None,
        choices: Vec::new(),
        aliases: Vec::new(),
        enum_id: None,
        flags_id: None,
        enum_values: Vec::new(),
        l10n: None,
    };
    for item in items {
        let Variant::Tuple(pair) = item else { continue };
        let [Variant::Byte(code), value] = <[Variant; 2]>::try_from(pair).ok()? else {
            continue;
        };
        match (code, value) {
            (b'l', Variant::Tuple(l10n)) => {
                if let [Variant::Byte(category), Variant::String(text)] = l10n.as_slice() {
                    key.l10n = Some((*category as char, text.clone()));
                }
            }
            (b'r', Variant::Tuple(range)) => {
                if let [min, max] = range.as_slice() {
                    key.range = Some((min.clone(), max.clone()));
                }
            }
            (code @ (b'e' | b'f' | b'c'), Variant::Array(_, words)) => {
                let words: Vec<u32> = words
                    .iter()
                    .filter_map(|w| match w {
                        Variant::Uint32(w) => Some(*w),
                        _ => None,
                    })
                    .collect();
                let (values, aliases) = parse_strinfo(&words, order);
                key.choices = values.iter().map(|(n, _)| n.clone()).collect();
                key.aliases = aliases;
                match code {
                    b'e' => {
                        key.enum_id = Some(String::new());
                        key.enum_values = values;
                    }
                    b'f' => {
                        key.flags_id = Some(String::new());
                        key.enum_values = values;
                    }
                    _ => {}
                }
            }
            _ => {}
        }
    }
    Some(key)
}

impl CompiledSchemas {
    /// Maps a compiled file.
    pub fn open(path: &Path) -> io::Result<CompiledSchemas> {
        Ok(CompiledSchemas {
            file: GvdbFile::open(path)?,
        })
    }

    /// Reads compiled bytes.
    pub fn from_bytes(bytes: Vec<u8>) -> io::Result<CompiledSchemas> {
        Ok(CompiledSchemas {
            file: GvdbFile::from_bytes(bytes)?,
        })
    }

    /// The schema ids.
    pub fn list(&self) -> Vec<String> {
        let root = self.file.root();
        let mut ids: Vec<String> = root
            .names()
            .into_iter()
            .filter(|name| !name.is_empty() && root.table(name).is_some())
            .collect();
        ids.sort();
        ids
    }

    /// A schema.
    pub fn schema(&self, id: &str) -> Option<Schema> {
        let table = self.file.root().table(id)?;
        let order = value::file_order(self.file.byteswapped());
        let mut schema = Schema {
            id: id.to_owned(),
            path: string_value(&table, ".path"),
            gettext_domain: string_value(&table, ".gettext-domain"),
            keys: Vec::new(),
            children: Vec::new(),
        };
        for name in table.names() {
            if name.is_empty() || name.starts_with('.') {
                continue;
            }
            if let Some(child) = name.strip_suffix('/') {
                if let Some(child_id) = string_value(&table, &name) {
                    schema.children.push((child.to_owned(), child_id));
                }
                continue;
            }
            let Some(record) = table.value(&name).and_then(value::decode) else {
                continue;
            };
            if let Some(key) = read_key(&name, record, order) {
                schema.keys.push(key);
            }
        }
        schema.keys.sort_by(|a, b| a.name.cmp(&b.name));
        schema.children.sort();
        Some(schema)
    }
}

/// The schema search path of GLib: `$GSETTINGS_SCHEMA_DIR` (colon-separated)
/// first, then `<data_dir>/glib-2.0/schemas` for `$XDG_DATA_HOME` and each
/// of `$XDG_DATA_DIRS`.
pub struct SchemaSource {
    sources: Vec<CompiledSchemas>,
}

impl SchemaSource {
    /// From the process environment.
    pub fn from_env() -> SchemaSource {
        let mut dirs: Vec<PathBuf> = std::env::var_os("GSETTINGS_SCHEMA_DIR")
            .map(|v| {
                std::env::split_paths(&v)
                    .filter(|p| !p.as_os_str().is_empty())
                    .collect()
            })
            .unwrap_or_default();
        let data_home = std::env::var_os("XDG_DATA_HOME")
            .map(PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| {
                std::env::var_os("HOME")
                    .map(PathBuf::from)
                    .filter(|p| p.is_absolute())
                    .map(|home| home.join(".local/share"))
            });
        let data_dirs: Vec<PathBuf> = std::env::var_os("XDG_DATA_DIRS")
            .map(|v| {
                std::env::split_paths(&v)
                    .filter(|p| p.is_absolute())
                    .collect()
            })
            .filter(|v: &Vec<PathBuf>| !v.is_empty())
            .unwrap_or_else(|| {
                vec![
                    PathBuf::from("/usr/local/share"),
                    PathBuf::from("/usr/share"),
                ]
            });
        dirs.extend(
            data_home
                .into_iter()
                .chain(data_dirs)
                .map(|dir| dir.join("glib-2.0").join("schemas")),
        );
        SchemaSource::from_dirs(dirs)
    }

    /// From explicit directories, first wins.
    pub fn from_dirs(dirs: Vec<PathBuf>) -> SchemaSource {
        let sources = dirs
            .iter()
            .filter_map(|dir| {
                let path = dir.join("gschemas.compiled");
                match CompiledSchemas::open(&path) {
                    Ok(compiled) => Some(compiled),
                    Err(e) => {
                        if e.kind() != io::ErrorKind::NotFound {
                            log::warn!("cannot read {}: {e}", path.display());
                        }
                        None
                    }
                }
            })
            .collect();
        SchemaSource { sources }
    }

    /// Looks a schema up.
    pub fn lookup(&self, id: &str) -> Option<Schema> {
        self.sources.iter().find_map(|s| s.schema(id))
    }

    /// Every schema id.
    pub fn list(&self) -> Vec<String> {
        let ids: BTreeSet<String> = self.sources.iter().flat_map(|s| s.list()).collect();
        ids.into_iter().collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn strinfo_matches_glib_layout() {
        // From glib-compile-schemas' output for an enum top=0, bottom=1,
        // left=2, right=7 with the alias up -> top (little endian words).
        let words = strinfo(
            &[
                ("top".into(), 0),
                ("bottom".into(), 1),
                ("left".into(), 2),
                ("right".into(), 7),
            ],
            &[("up".into(), "top".into())],
        );
        let bytes: Vec<u8> = words.iter().flat_map(|w| w.to_ne_bytes()).collect();
        let expected: &[u8] = &[
            0x00, 0x00, 0x00, 0x00, 0xff, b't', b'o', b'p', 0x00, 0x00, 0x00, 0xff, //
            0x01, 0x00, 0x00, 0x00, 0xff, b'b', b'o', b't', b't', b'o', b'm', 0x00, 0x00, 0x00,
            0x00, 0xff, //
            0x02, 0x00, 0x00, 0x00, 0xff, b'l', b'e', b'f', b't', 0x00, 0x00, 0xff, //
            0x07, 0x00, 0x00, 0x00, 0xff, b'r', b'i', b'g', b'h', b't', 0x00, 0xff, //
            0x00, 0x00, 0x00, 0x00, 0xfe, b'u', b'p', 0x00, 0x00, 0x00, 0x00, 0xff,
        ];
        if cfg!(target_endian = "little") {
            assert_eq!(bytes, expected);
        }
        let (values, aliases) = parse_strinfo(&words, ByteOrder::NATIVE);
        assert_eq!(values[3], ("right".to_owned(), 7));
        assert_eq!(aliases, [("up".to_owned(), "top".to_owned())]);
    }

    #[test]
    fn alias_points_at_the_target_number_word() {
        let words = strinfo(
            &[
                ("aa".into(), 5),
                ("bbbbb".into(), (-3i32) as u32),
                ("cc".into(), 9),
            ],
            &[("xc".into(), "cc".into()), ("xb".into(), "bbbbb".into())],
        );
        assert_eq!(words[9], 6);
        assert_eq!(words[12], 3);
        let (values, aliases) = parse_strinfo(&words, ByteOrder::NATIVE);
        assert_eq!(values[1], ("bbbbb".to_owned(), -3));
        assert_eq!(
            aliases,
            [
                ("xc".to_owned(), "cc".to_owned()),
                ("xb".to_owned(), "bbbbb".to_owned())
            ]
        );
    }

    #[test]
    fn key_names() {
        assert!(valid_key_name("a"));
        assert!(valid_key_name("bar-height2"));
        assert!(!valid_key_name("Bar"));
        assert!(!valid_key_name("a--b"));
        assert!(!valid_key_name("a-"));
        assert!(!valid_key_name("2a"));
        assert!(!valid_key_name(""));
    }
}
