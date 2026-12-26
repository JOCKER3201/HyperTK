//! HyperTK, no upstream counterpart: fontconfig's `<match target="pattern">`
//! rules, read and applied by our own code.
//!
//! Written from fontconfig's documentation (`fonts-conf(5)` and the
//! comments of `fonts.dtd`), not from fontconfig's code. `fontconfig-parser`
//! rejects whole files that use constructs it does not know, among them
//! three standard files of `conf.d`: `48-guessfamily.conf` (`<const
//! xsi:nil="true"/>`, an empty element, with the `xsi` prefix undeclared),
//! `48-spacing.conf` (the `monospace` constant of the `genericfamily`
//! property) and `49-sansserif.conf` (`qual="first"`). So every `<match>`
//! element is cut out of a file before `fontconfig-parser` sees it (a
//! `<description>` marker keeps its place among the other elements) and is
//! read here with a small XML reader.
//!
//! What is supported, as the documentation describes it:
//!
//! - `<match target="pattern">` (the default target); `font` and `scan`
//!   matches do not change which family is chosen and are skipped;
//! - `<test>` with `qual` `any` (default), `all`, `first`, `not_first`;
//!   `compare` `eq` (default), `not_eq`, `less`, `less_eq`, `more`,
//!   `more_eq`, `contains`, `not_contains`; `ignore-blanks`; one value;
//!   a property the pattern does not have matches `qual="all"` only (all
//!   of its none values match);
//! - `<edit>` with every `mode` (`assign`, `assign_replace`, `prepend`,
//!   `prepend_first`, `append`, `append_last`, `delete`, `delete_all`),
//!   relative to the value matched by a test of the same property when
//!   there is one, as the documentation's table says; `binding` is ignored
//!   (the database ranks families by their order only);
//! - values `<string>`, `<int>`, `<double>`, `<bool>` and `<const>` (the
//!   documented constants; `xsi:nil="true"` on any of them is an empty
//!   value, which equals nothing).
//!
//! Strings compare case-insensitively (`contains`: a case-insensitive
//! substring); numbers numerically (`contains` as `eq`); values of
//! different types are only `not_eq` / `not_contains`. A rule with any
//! other construct (expressions, `<name>`, matrices, charsets, a test on
//! the font) is skipped as a whole.

/// A value of a pattern property or of a rule.
#[derive(Clone, Debug, PartialEq)]
pub(crate) enum FcValue {
    Str(String),
    Int(i64),
    Double(f64),
    Bool(bool),
    /// An element with `xsi:nil="true"`.
    Nil,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Qual {
    Any,
    All,
    First,
    NotFirst,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Compare {
    Eq,
    NotEq,
    Less,
    LessEq,
    More,
    MoreEq,
    Contains,
    NotContains,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Assign,
    AssignReplace,
    Prepend,
    PrependFirst,
    Append,
    AppendLast,
    Delete,
    DeleteAll,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FcTest {
    pub(crate) property: String,
    pub(crate) qual: Qual,
    pub(crate) compare: Compare,
    pub(crate) ignore_blanks: bool,
    pub(crate) value: FcValue,
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FcEdit {
    pub(crate) property: String,
    pub(crate) mode: Mode,
    pub(crate) values: Vec<FcValue>,
}

/// A `<match target="pattern">` rule.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct FcRule {
    pub(crate) tests: Vec<FcTest>,
    pub(crate) edits: Vec<FcEdit>,
}

/// A query pattern: properties (lower-case names) and their value lists.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct FcPattern {
    properties: Vec<(String, Vec<FcValue>)>,
}

impl FcPattern {
    /// A pattern with a `family` list.
    pub(crate) fn with_families<I: IntoIterator<Item = String>>(families: I) -> FcPattern {
        let mut pattern = FcPattern::default();
        pattern.set("family", families.into_iter().map(FcValue::Str).collect());
        pattern
    }

    /// The values of a property (empty when absent).
    pub(crate) fn get(&self, property: &str) -> &[FcValue] {
        self.properties
            .iter()
            .find(|(name, _)| name == property)
            .map_or(&[], |(_, values)| values.as_slice())
    }

    /// Replaces a property's values.
    pub(crate) fn set(&mut self, property: &str, values: Vec<FcValue>) {
        match self
            .properties
            .iter_mut()
            .find(|(name, _)| name == property)
        {
            Some((_, list)) => *list = values,
            None => self.properties.push((property.to_owned(), values)),
        }
    }

    fn values_mut(&mut self, property: &str) -> &mut Vec<FcValue> {
        if let Some(index) = self
            .properties
            .iter()
            .position(|(name, _)| name == property)
        {
            return &mut self.properties[index].1;
        }
        self.properties.push((property.to_owned(), Vec::new()));
        let last = self.properties.len() - 1;
        &mut self.properties[last].1
    }

    /// The string values of `family`, in order.
    pub(crate) fn families(&self) -> Vec<String> {
        self.get("family")
            .iter()
            .filter_map(|value| match value {
                FcValue::Str(name) => Some(name.clone()),
                _ => None,
            })
            .collect()
    }
}

/// The documented constants (`fonts-conf(5)`, "<const>"): name → value.
/// Where a name appears twice (`normal`: weight 80 and width 100) the first
/// entry is taken.
const CONSTANTS: &[(&str, i64)] = &[
    ("thin", 0),
    ("extralight", 40),
    ("ultralight", 40),
    ("light", 50),
    ("demilight", 55),
    ("semilight", 55),
    ("book", 75),
    ("regular", 80),
    ("normal", 80),
    ("medium", 100),
    ("demibold", 180),
    ("semibold", 180),
    ("bold", 200),
    ("extrabold", 205),
    ("ultrabold", 205),
    ("black", 210),
    ("heavy", 210),
    ("extrablack", 215),
    ("ultrablack", 215),
    ("roman", 0),
    ("italic", 100),
    ("oblique", 110),
    ("ultracondensed", 50),
    ("extracondensed", 63),
    ("condensed", 75),
    ("semicondensed", 87),
    ("semiexpanded", 113),
    ("expanded", 125),
    ("extraexpanded", 150),
    ("ultraexpanded", 200),
    ("proportional", 0),
    ("dual", 90),
    ("mono", 100),
    ("charcell", 110),
    ("unknown", 0),
    ("rgb", 1),
    ("bgr", 2),
    ("vrgb", 3),
    ("vbgr", 4),
    ("none", 5),
    ("lcdnone", 0),
    ("lcddefault", 1),
    ("lcdlight", 2),
    ("lcdlegacy", 3),
    ("hintnone", 0),
    ("hintslight", 1),
    ("hintmedium", 2),
    ("hintfull", 3),
    ("serif", 1),
    ("sans-serif", 2),
    ("monospace", 3),
    ("cursive", 4),
    ("fantasy", 5),
    ("system-ui", 6),
    ("ui-serif", 7),
    ("ui-sans-serif", 8),
    ("ui-monospace", 9),
    ("ui-rounded", 10),
    ("emoji", 11),
    ("math", 12),
    ("fangsong", 13),
];

/// The value of a documented constant.
pub(crate) fn constant(name: &str) -> Option<i64> {
    CONSTANTS
        .iter()
        .find(|(constant, _)| *constant == name)
        .map(|(_, value)| *value)
}

fn fold(text: &str, ignore_blanks: bool) -> String {
    text.chars()
        .filter(|c| !(ignore_blanks && *c == ' '))
        .flat_map(char::to_lowercase)
        .collect()
}

/// Compares a pattern value with a test value.
fn compare(left: &FcValue, op: Compare, right: &FcValue, ignore_blanks: bool) -> bool {
    use std::cmp::Ordering;
    let ordering = match (left, right) {
        (FcValue::Str(a), FcValue::Str(b)) => {
            let blanks = ignore_blanks && matches!(op, Compare::Eq | Compare::NotEq);
            let (a, b) = (fold(a, blanks), fold(b, blanks));
            return match op {
                Compare::Eq => a == b,
                Compare::NotEq => a != b,
                Compare::Contains => a.contains(&b),
                Compare::NotContains => !a.contains(&b),
                // Strings have no order in fontconfig's tests.
                _ => false,
            };
        }
        (FcValue::Bool(a), FcValue::Bool(b)) => a.cmp(b),
        (FcValue::Int(a), FcValue::Int(b)) => a.cmp(b),
        (FcValue::Int(_) | FcValue::Double(_), FcValue::Int(_) | FcValue::Double(_)) => {
            let number = |value: &FcValue| match value {
                FcValue::Int(n) => *n as f64,
                FcValue::Double(d) => *d,
                _ => f64::NAN,
            };
            match number(left).partial_cmp(&number(right)) {
                Some(ordering) => ordering,
                None => return matches!(op, Compare::NotEq | Compare::NotContains),
            }
        }
        // Different types, or an empty value: nothing is equal.
        _ => return matches!(op, Compare::NotEq | Compare::NotContains),
    };
    match op {
        Compare::Eq | Compare::Contains => ordering == Ordering::Equal,
        Compare::NotEq | Compare::NotContains => ordering != Ordering::Equal,
        Compare::Less => ordering == Ordering::Less,
        Compare::LessEq => ordering != Ordering::Greater,
        Compare::More => ordering == Ordering::Greater,
        Compare::MoreEq => ordering != Ordering::Less,
    }
}

impl FcTest {
    /// `Some(matched)` when the test holds: the index of the matched value
    /// (`None` when the property is absent and `qual="all"` holds).
    fn check(&self, pattern: &FcPattern) -> Option<Option<usize>> {
        let values = pattern.get(&self.property);
        let holds = |value: &FcValue| compare(value, self.compare, &self.value, self.ignore_blanks);
        if values.is_empty() {
            return (self.qual == Qual::All).then_some(None);
        }
        let index = match self.qual {
            Qual::Any => values.iter().position(holds),
            Qual::First => holds(&values[0]).then_some(0),
            Qual::NotFirst => values[1..].iter().position(holds).map(|i| i + 1),
            Qual::All => values.iter().all(holds).then_some(0),
        };
        index.map(Some)
    }
}

impl FcRule {
    /// Applies the rule to `pattern` when all its tests hold.
    pub(crate) fn apply(&self, pattern: &mut FcPattern) {
        let mut matched: Vec<(&str, Option<usize>)> = Vec::new();
        for test in &self.tests {
            let Some(index) = test.check(pattern) else {
                return;
            };
            if !matched.iter().any(|(name, _)| *name == test.property) {
                matched.push((&test.property, index));
            }
        }
        for edit in &self.edits {
            let slot = matched
                .iter_mut()
                .find(|(name, _)| *name == edit.property)
                .map(|(_, index)| index);
            let at = slot.as_ref().and_then(|index| **index);
            let values = pattern.values_mut(&edit.property);
            let new = edit.values.clone();
            let count = new.len();
            // The matched value's index after the edit (`None`: gone).
            let moved: Option<usize> = match (edit.mode, at) {
                (Mode::Assign, Some(i)) => {
                    values.splice(i..=i, new);
                    (count > 0).then_some(i)
                }
                (Mode::Assign | Mode::AssignReplace, _) => {
                    *values = new;
                    None
                }
                (Mode::Prepend, Some(i)) => {
                    values.splice(i..i, new);
                    Some(i + count)
                }
                (Mode::Prepend | Mode::PrependFirst, _) => {
                    values.splice(0..0, new);
                    at.map(|i| i + count)
                }
                (Mode::Append, Some(i)) => {
                    values.splice(i + 1..i + 1, new);
                    Some(i)
                }
                (Mode::Append | Mode::AppendLast, _) => {
                    values.extend(new);
                    at
                }
                (Mode::Delete, Some(i)) => {
                    values.remove(i);
                    None
                }
                (Mode::Delete | Mode::DeleteAll, _) => {
                    values.clear();
                    None
                }
            };
            if let Some(index) = slot {
                *index = moved;
            }
        }
    }
}

/// Applies `rules` in order.
pub(crate) fn apply_rules(rules: &[FcRule], pattern: &mut FcPattern) {
    for rule in rules {
        rule.apply(pattern);
    }
}

// The small XML reader.

/// An element of a `<match>`.
#[derive(Debug, Default)]
struct Element {
    name: String,
    attributes: Vec<(String, String)>,
    children: Vec<Element>,
    text: String,
}

impl Element {
    fn attribute(&self, name: &str) -> Option<&str> {
        self.attributes
            .iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.as_str())
    }
}

fn decode_entities(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(start) = rest.find('&') {
        out.push_str(&rest[..start]);
        rest = &rest[start..];
        let Some(end) = rest.find(';') else {
            break;
        };
        let entity = &rest[1..end];
        let decoded = match entity {
            "lt" => Some('<'),
            "gt" => Some('>'),
            "amp" => Some('&'),
            "quot" => Some('"'),
            "apos" => Some('\''),
            _ => entity
                .strip_prefix("#x")
                .and_then(|hex| u32::from_str_radix(hex, 16).ok())
                .or_else(|| entity.strip_prefix('#').and_then(|dec| dec.parse().ok()))
                .and_then(char::from_u32),
        };
        match decoded {
            Some(c) => {
                out.push(c);
                rest = &rest[end + 1..];
            }
            None => {
                out.push('&');
                rest = &rest[1..];
            }
        }
    }
    out.push_str(rest);
    out
}

fn is_name_char(c: char) -> bool {
    !c.is_whitespace() && !matches!(c, '>' | '/' | '=' | '<' | '"' | '\'')
}

/// Reads the element starting at `text[pos]` (a `<`); returns it and the
/// position after it.
fn parse_element(text: &str, pos: usize) -> Option<(Element, usize)> {
    let bytes = text.as_bytes();
    let mut i = pos + 1;
    let name_end = text[i..].find(|c: char| !is_name_char(c))? + i;
    let mut element = Element {
        name: text[i..name_end].to_owned(),
        ..Element::default()
    };
    if element.name.is_empty() {
        return None;
    }
    i = name_end;
    // Attributes.
    loop {
        while i < bytes.len() && (bytes[i] as char).is_whitespace() {
            i += 1;
        }
        if text[i..].starts_with("/>") {
            return Some((element, i + 2));
        }
        if text[i..].starts_with('>') {
            i += 1;
            break;
        }
        let key_end = text[i..].find(|c: char| !is_name_char(c))? + i;
        if key_end == i {
            return None;
        }
        let key = text[i..key_end].to_owned();
        i = key_end;
        while i < bytes.len() && (bytes[i] as char).is_whitespace() {
            i += 1;
        }
        if bytes.get(i) != Some(&b'=') {
            return None;
        }
        i += 1;
        while i < bytes.len() && (bytes[i] as char).is_whitespace() {
            i += 1;
        }
        let quote = *bytes.get(i)?;
        if quote != b'"' && quote != b'\'' {
            return None;
        }
        let value_end = text[i + 1..].find(quote as char)? + i + 1;
        element
            .attributes
            .push((key, decode_entities(&text[i + 1..value_end])));
        i = value_end + 1;
    }
    // Content.
    loop {
        let rest = &text[i..];
        if rest.is_empty() {
            return None;
        }
        if let Some(close) = rest.strip_prefix("</") {
            let end = close.find('>')?;
            if close[..end].trim() != element.name {
                return None;
            }
            return Some((element, i + 2 + end + 1));
        }
        if rest.starts_with("<!--") {
            i += rest.find("-->")? + 3;
        } else if let Some(cdata) = rest.strip_prefix("<![CDATA[") {
            let end = cdata.find("]]>")?;
            element.text.push_str(&cdata[..end]);
            i += 9 + end + 3;
        } else if rest.starts_with("<?") {
            i += rest.find("?>")? + 2;
        } else if rest.starts_with('<') {
            let (child, next) = parse_element(text, i)?;
            element.children.push(child);
            i = next;
        } else {
            let end = rest.find('<').unwrap_or(rest.len());
            element.text.push_str(&decode_entities(&rest[..end]));
            i += end;
        }
    }
}

/// Why a `<match>` is not used.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Skipped {
    /// `target="font"` or `"scan"`: not a family substitution.
    NotPattern,
    /// A construct this reader does not apply.
    Unsupported(String),
}

fn parse_value(element: &Element) -> Result<FcValue, Skipped> {
    let unsupported = || Skipped::Unsupported(format!("value <{}>", element.name));
    if element.attribute("xsi:nil") == Some("true") {
        return Ok(FcValue::Nil);
    }
    let text = element.text.trim();
    match element.name.as_str() {
        "string" => Ok(FcValue::Str(element.text.clone())),
        "int" => text.parse().map(FcValue::Int).map_err(|_| unsupported()),
        "double" => text.parse().map(FcValue::Double).map_err(|_| unsupported()),
        "bool" => match text {
            "true" => Ok(FcValue::Bool(true)),
            "false" => Ok(FcValue::Bool(false)),
            _ => Err(unsupported()),
        },
        "const" => constant(text)
            .map(FcValue::Int)
            .ok_or_else(|| Skipped::Unsupported(format!("constant {text:?}"))),
        _ => Err(unsupported()),
    }
}

fn parse_rule(element: &Element) -> Result<FcRule, Skipped> {
    match element.attribute("target").unwrap_or("pattern") {
        "pattern" => {}
        "font" | "scan" => return Err(Skipped::NotPattern),
        other => return Err(Skipped::Unsupported(format!("target {other:?}"))),
    }
    let mut rule = FcRule {
        tests: Vec::new(),
        edits: Vec::new(),
    };
    for child in &element.children {
        let property = || {
            child
                .attribute("name")
                .map(str::to_ascii_lowercase)
                .ok_or_else(|| Skipped::Unsupported(format!("<{}> without a name", child.name)))
        };
        match child.name.as_str() {
            "test" => {
                let qual = match child.attribute("qual").unwrap_or("any") {
                    "any" => Qual::Any,
                    "all" => Qual::All,
                    "first" => Qual::First,
                    "not_first" => Qual::NotFirst,
                    other => return Err(Skipped::Unsupported(format!("qual {other:?}"))),
                };
                let compare = match child.attribute("compare").unwrap_or("eq") {
                    "eq" => Compare::Eq,
                    "not_eq" => Compare::NotEq,
                    "less" => Compare::Less,
                    "less_eq" => Compare::LessEq,
                    "more" => Compare::More,
                    "more_eq" => Compare::MoreEq,
                    "contains" => Compare::Contains,
                    "not_contains" => Compare::NotContains,
                    other => return Err(Skipped::Unsupported(format!("compare {other:?}"))),
                };
                match child.attribute("target").unwrap_or("default") {
                    "default" | "pattern" => {}
                    other => {
                        return Err(Skipped::Unsupported(format!("test target {other:?}")));
                    }
                }
                let [value] = child.children.as_slice() else {
                    return Err(Skipped::Unsupported("a test without one value".into()));
                };
                rule.tests.push(FcTest {
                    property: property()?,
                    qual,
                    compare,
                    ignore_blanks: child.attribute("ignore-blanks") == Some("true"),
                    value: parse_value(value)?,
                });
            }
            "edit" => {
                let mode = match child.attribute("mode").unwrap_or("assign") {
                    "assign" => Mode::Assign,
                    "assign_replace" => Mode::AssignReplace,
                    "prepend" => Mode::Prepend,
                    "prepend_first" => Mode::PrependFirst,
                    "append" => Mode::Append,
                    "append_last" => Mode::AppendLast,
                    "delete" => Mode::Delete,
                    "delete_all" => Mode::DeleteAll,
                    other => return Err(Skipped::Unsupported(format!("mode {other:?}"))),
                };
                let values = child
                    .children
                    .iter()
                    .map(parse_value)
                    .collect::<Result<Vec<_>, _>>()?;
                rule.edits.push(FcEdit {
                    property: property()?,
                    mode,
                    values,
                });
            }
            other => return Err(Skipped::Unsupported(format!("<{other}> in <match>"))),
        }
    }
    Ok(rule)
}

/// The `<description>` text that stands for the `index`th `<match>` of a
/// file in the text given to `fontconfig-parser` (private-use characters,
/// so no real description equals it).
pub(crate) fn marker(index: usize) -> String {
    format!("\u{f8ff}hypertk-match {index}\u{f8ff}")
}

/// The index of a marker made by [`marker`].
pub(crate) fn marker_index(description: &str) -> Option<usize> {
    description
        .strip_prefix("\u{f8ff}hypertk-match ")?
        .strip_suffix('\u{f8ff}')?
        .parse()
        .ok()
}

/// Cuts every `<match>` element out of a configuration file's text: the
/// text with a `<description>` marker in place of each, and each element
/// read as a rule (or why not). `None` when a `<match>` is not well formed
/// (the caller then hands the text to `fontconfig-parser` unchanged, which
/// reports the error).
pub(crate) fn split_matches(text: &str) -> Option<(String, Vec<Result<FcRule, Skipped>>)> {
    let mut out = String::with_capacity(text.len());
    let mut rules = Vec::new();
    let mut i = 0;
    while i < text.len() {
        let rest = &text[i..];
        let Some(next) = rest.find('<') else {
            out.push_str(rest);
            break;
        };
        out.push_str(&rest[..next]);
        i += next;
        let rest = &text[i..];
        let skip = if rest.starts_with("<!--") {
            Some(rest.find("-->")? + 3)
        } else if rest.starts_with("<![CDATA[") {
            Some(rest.find("]]>")? + 3)
        } else {
            None
        };
        if let Some(skip) = skip {
            out.push_str(&rest[..skip]);
            i += skip;
            continue;
        }
        let is_match = rest
            .strip_prefix("<match")
            .and_then(|after| after.chars().next())
            .is_some_and(|c| c.is_whitespace() || c == '>' || c == '/');
        if !is_match {
            out.push('<');
            i += 1;
            continue;
        }
        let (element, end) = parse_element(text, i)?;
        out.push_str("<description>");
        out.push_str(&marker(rules.len()));
        out.push_str("</description>");
        rules.push(parse_rule(&element));
        i = end;
    }
    Some((out, rules))
}
