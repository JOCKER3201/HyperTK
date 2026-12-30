// HyperTK, no upstream counterpart.
//
// Lookups: which literal a settings call sets, with Lua's constructor
// semantics (the last duplicate key wins) and the program's key
// normalisation (separators inside keys, dotted string keys, nested tables).

use std::collections::HashMap;

use crate::lex::{TokKind, string_value};
use crate::syntax::FieldKey;
use crate::{Arg, Document, Span, StatementKind, StmtId};

/// How keys inside a config table normalise (HyperWM: separators [':'], dotted string keys).
#[derive(Clone, Debug, Default)]
pub struct KeyRules {
    /// Characters that split a string key into path segments (`"general:gaps_in"`).
    pub separators: Vec<char>,
    /// `["a.b"]` is the path `a`, `b`.
    pub dotted_string_keys: bool,
}

/// Whether a path names a value (stop recursing): the catalogue's is_leaf.
///
/// `Sync`, so that queries holding one are `Send + Sync`.
pub trait LeafOracle: Sync {
    /// True when `path` names a value, so a table there is the value.
    fn is_leaf(&self, path: &[String]) -> bool;
}

/// A setting to look up in a document.
pub struct SettingQuery<'a> {
    /// Provenance line (first line of the call). Lua 5.5 reports the line
    /// where the call's argument starts; when that differs from the
    /// statement's first line, either selects the call.
    pub line: u32,
    /// "hyperwm.config" | "hypershell.config" | "hyperde.config"
    pub callee: &'a str,
    /// The setting's path, one segment per element.
    pub path: &'a [String],
    /// Key normalisation.
    pub rules: &'a KeyRules,
    /// Where values stop.
    pub leaves: &'a dyn LeafOracle,
}

/// The result of [`Document::find_setting`] and [`Document::find_entry_field`].
#[derive(Clone, Debug)]
pub enum Lookup {
    /// Editable.
    Literal(ValueSite),
    /// Refuse: set by code.
    Computed {
        /// The code that sets the value.
        span: Span,
        /// Why it counts as code.
        reason: Computed,
    },
    /// The statement does not set the path.
    NotInStatement {
        /// The statement.
        stmt: StmtId,
    },
    /// No top-level call of `callee` starts at `line`.
    NoStatement,
    /// Several calls start at that line.
    Ambiguous {
        /// The top-level statements that hold them (one statement when a
        /// second reference to the callee sits inside the call itself).
        candidates: Vec<StmtId>,
    },
}

/// Where a literal value sits.
#[derive(Clone, Debug)]
pub struct ValueSite {
    /// The top-level statement.
    pub stmt: StmtId,
    /// `key = value` incl. separator.
    pub field: Span,
    /// The value: one literal (a negative number includes its `-`), or a
    /// literal table constructor.
    pub value: Span,
    /// The literal's kind.
    pub kind: LiteralKind,
    /// The line where the field starts.
    pub line: u32,
}

/// The kind of a literal value.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiteralKind {
    /// `nil`.
    Nil,
    /// `true` or `false`.
    Bool,
    /// An integer numeral.
    Int,
    /// A float numeral.
    Float,
    /// A quoted or long string.
    Str,
    /// A table constructor of literals only.
    Table,
}

/// Why a value counts as set by code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Computed {
    /// The call is not a top-level statement (inside a function, loop,
    /// `if`, `pcall`, an expression ...).
    NotTopLevel,
    /// The call's argument is not a table constructor.
    NotATableArgument,
    /// A variable or a field of one.
    Variable,
    /// A function or method call.
    Call,
    /// An arithmetic, comparison, logical or bitwise operator, or parentheses.
    Operator,
    /// String concatenation (`..`).
    Concatenation,
    /// A function definition.
    Function,
    /// A key computed by an expression (`[k] = v`).
    ComputedKey,
    /// `...`.
    VarArgs,
}

/// The result of [`Document::find_entry`].
#[derive(Clone, Debug)]
pub enum EntryLookup {
    /// A list call whose argument is a table constructor.
    Literal(EntrySite),
    /// Set by code.
    Computed {
        /// The code.
        span: Span,
        /// Why it counts as code.
        reason: Computed,
    },
    /// No top-level call of the callee starts at the line.
    NoStatement,
    /// Several calls start at that line.
    Ambiguous {
        /// The top-level statements that hold them.
        candidates: Vec<StmtId>,
    },
}

/// A list entry made by a top-level call with a table constructor.
#[derive(Clone, Debug)]
pub struct EntrySite {
    /// The statement.
    pub stmt: StmtId,
    /// The constructor, `{` to `}`.
    pub table: Span,
    /// The statement's first line.
    pub line: u32,
}

/// How a value expression classifies.
#[derive(Clone, Copy, Debug)]
pub(crate) enum ValueClass {
    Literal(LiteralKind),
    /// A table constructor: its `{`.
    Table(usize),
    Computed(Computed, Span),
}

/// The result of walking one constructor.
#[derive(Clone, Copy, Debug)]
enum Walk {
    NotFound,
    Found(Found),
    Computed(Span, Computed),
}

#[derive(Clone, Copy, Debug)]
struct Found {
    field: Span,
    value: Span,
    kind: LiteralKind,
    line: u32,
}

/// Every path is a leaf (entry fields).
struct AllLeaves;

impl LeafOracle for AllLeaves {
    fn is_leaf(&self, _: &[String]) -> bool {
        true
    }
}

/// The top-level calls of `callee` that start at `line`.
enum Located {
    One(StmtId, Arg),
    Many(Vec<StmtId>),
    Nested(Span),
    None,
}

impl Document {
    /// Constructor semantics: the last duplicate key wins; `a:b`, ["a.b"] and nesting equivalent.
    ///
    /// When several different spellings of one path are set in the same
    /// constructor (`a = { b = 1 }, ["a.b"] = 2`), the one whose raw key
    /// sorts last bytewise is taken: the program applies the keys of a
    /// table in bytewise order.
    pub fn find_setting(&self, q: &SettingQuery) -> Lookup {
        match self.locate_call(q.line, q.callee) {
            Located::Many(candidates) => Lookup::Ambiguous { candidates },
            Located::Nested(span) => Lookup::Computed {
                span,
                reason: Computed::NotTopLevel,
            },
            Located::None => Lookup::NoStatement,
            Located::One(_, Arg::Other(span)) => Lookup::Computed {
                span,
                reason: Computed::NotATableArgument,
            },
            Located::One(stmt, Arg::None) => Lookup::NotInStatement { stmt },
            Located::One(stmt, Arg::Table(span)) => {
                let Some(open) = self.sig_starting_at(span.start) else {
                    return Lookup::NotInStatement { stmt };
                };
                let mut prefix = Vec::new();
                self.walk_result(
                    stmt,
                    self.walk(open, &mut prefix, q.path, q.rules, q.leaves),
                )
            }
        }
    }

    /// List call at a provenance line.
    pub fn find_entry(&self, line: u32, callee: &str) -> EntryLookup {
        match self.locate_call(line, callee) {
            Located::Many(candidates) => EntryLookup::Ambiguous { candidates },
            Located::Nested(span) => EntryLookup::Computed {
                span,
                reason: Computed::NotTopLevel,
            },
            Located::None => EntryLookup::NoStatement,
            Located::One(stmt, Arg::Table(table)) => EntryLookup::Literal(EntrySite {
                stmt,
                table,
                line: self.statements()[stmt.0 as usize].first_line,
            }),
            Located::One(stmt, arg) => EntryLookup::Computed {
                span: match arg {
                    Arg::Other(span) => span,
                    _ => self.statements()[stmt.0 as usize].span,
                },
                reason: Computed::NotATableArgument,
            },
        }
    }

    /// A field of a list entry (`name`, `command`, ...), with constructor semantics.
    pub fn find_entry_field(&self, entry: &EntrySite, field: &str) -> Lookup {
        let Some(open) = self
            .sig_starting_at(entry.table.start)
            .filter(|&i| self.sig_is(i, "{"))
        else {
            return Lookup::NoStatement;
        };
        let rules = KeyRules::default();
        let path = [field.to_owned()];
        let mut prefix = Vec::new();
        let walk = self.walk(open, &mut prefix, &path, &rules, &AllLeaves);
        self.walk_result(entry.stmt, walk)
    }

    /// The last top-level `callee{...}` or `callee({...})` statement.
    pub fn last_literal_call(&self, callee: &str) -> Option<StmtId> {
        self.statements().iter().rev().find_map(|s| match &s.kind {
            StatementKind::Call {
                callee: c,
                arg: Arg::Table(_),
            } if c == callee => Some(s.id),
            _ => None,
        })
    }

    /// The last top-level call statement of `callee`, whatever its argument.
    pub fn last_call(&self, callee: &str) -> Option<StmtId> {
        self.statements().iter().rev().find_map(|s| match &s.kind {
            StatementKind::Call { callee: c, .. } if c == callee => Some(s.id),
            _ => None,
        })
    }

    fn walk_result(&self, stmt: StmtId, walk: Walk) -> Lookup {
        match walk {
            Walk::NotFound => Lookup::NotInStatement { stmt },
            Walk::Computed(span, reason) => Lookup::Computed { span, reason },
            Walk::Found(f) => Lookup::Literal(ValueSite {
                stmt,
                field: f.field,
                value: f.value,
                kind: f.kind,
                line: f.line,
            }),
        }
    }

    /// The top-level calls of `callee` at the provenance `line`.
    ///
    /// Lua 5.5 records a call at the line of its argument's first token
    /// (`{`, `(` or the string), which is the statement's first line unless
    /// the argument starts on a later line; either line selects the call.
    /// When anything else refers to `callee` at that line (a second call,
    /// a call inside a block or function, `pcall(a.b, ...)`), the line does
    /// not name one statement and the result is `Many`.
    fn locate_call(&self, line: u32, callee: &str) -> Located {
        let calls: Vec<(StmtId, Arg, usize)> = self
            .statements()
            .iter()
            .filter_map(|s| match &s.kind {
                StatementKind::Call { callee: c, arg } if c == callee => {
                    let head = self.sig_starting_at(s.span.start)?;
                    let args = self.call_args(head)?;
                    (s.first_line == line || self.sig()[args].line == line)
                        .then(|| (s.id, arg.clone(), head))
                }
                _ => None,
            })
            .collect();
        let references = self.callee_references(line, callee);
        match calls.as_slice() {
            [] => references.first().map_or(Located::None, |&(a, b)| {
                Located::Nested(self.sig_span(a, b))
            }),
            [(id, arg, head)] => {
                let mut candidates = vec![*id];
                let mut others = false;
                for &(a, _) in &references {
                    if a == *head {
                        continue;
                    }
                    others = true;
                    if let Some(s) = self.statement_containing(self.sig()[a].start)
                        && !candidates.contains(&s)
                    {
                        candidates.push(s);
                    }
                }
                if others {
                    Located::Many(candidates)
                } else {
                    Located::One(*id, arg.clone())
                }
            }
            _ => Located::Many(calls.iter().map(|(id, _, _)| *id).collect()),
        }
    }

    /// The significant token after the names `NAME {'.' NAME}` that start
    /// at `head`: the argument of a call statement.
    fn call_args(&self, head: usize) -> Option<usize> {
        let sig = self.sig();
        let mut i = head;
        while self.sig_is(i + 1, ".") && sig.get(i + 2).is_some_and(|t| t.kind == TokKind::Name) {
            i += 2;
        }
        (i + 1 < sig.len()).then_some(i + 1)
    }

    /// Every reference to `callee` (the names `a . b`, not preceded by `.`
    /// or `:`) at `line`: the names start there, or they are followed by a
    /// call argument that starts there. Inclusive significant-token ranges.
    fn callee_references(&self, line: u32, callee: &str) -> Vec<(usize, usize)> {
        let names: Vec<&str> = callee.split('.').collect();
        let sig = self.sig();
        (0..sig.len())
            .filter_map(|i| {
                if sig[i].kind != TokKind::Name || self.sig_text(i) != names[0] {
                    return None;
                }
                if i > 0 && (self.sig_is(i - 1, ".") || self.sig_is(i - 1, ":")) {
                    return None;
                }
                let mut j = i;
                for name in &names[1..] {
                    if !(self.sig_is(j + 1, ".")
                        && sig.get(j + 2).is_some_and(|t| t.kind == TokKind::Name)
                        && self.sig_text(j + 2) == *name)
                    {
                        return None;
                    }
                    j += 2;
                }
                let args_line = sig.get(j + 1).and_then(|t| {
                    let opener = matches!(t.kind, TokKind::ShortStr | TokKind::LongStr)
                        || self.sig_is(j + 1, "(")
                        || self.sig_is(j + 1, "{");
                    opener.then_some(t.line)
                });
                (sig[i].line == line || args_line == Some(line)).then_some((i, j))
            })
            .collect()
    }

    /// The top-level statement whose span holds `offset`.
    fn statement_containing(&self, offset: usize) -> Option<StmtId> {
        let stmts = self.statements();
        let n = stmts.partition_point(|s| s.span.end <= offset);
        stmts
            .get(n)
            .filter(|s| s.span.start <= offset)
            .map(|s| s.id)
    }

    /// The path segments a key stands for.
    fn key_segments(raw: &str, string_key: bool, rules: &KeyRules) -> Vec<String> {
        if !string_key {
            return vec![raw.to_owned()];
        }
        raw.split(|c: char| rules.separators.contains(&c) || (rules.dotted_string_keys && c == '.'))
            .map(str::to_owned)
            .collect()
    }

    /// The literal string value of a key expression, if it is one string.
    fn string_key(&self, a: usize, b: usize) -> Option<String> {
        (a == b && matches!(self.sig()[a].kind, TokKind::ShortStr | TokKind::LongStr))
            .then(|| string_value(self.sig_text(a)))
    }

    /// Walks the constructor at `open`, whose path is `prefix`, for `target`.
    fn walk(
        &self,
        open: usize,
        prefix: &mut Vec<String>,
        target: &[String],
        rules: &KeyRules,
        leaves: &dyn LeafOracle,
    ) -> Walk {
        let Some(ctor) = self.ctor(open) else {
            return Walk::NotFound;
        };
        // Raw key of every field; the last field of each raw key is effective.
        let raw: Vec<Option<(String, bool)>> = ctor
            .fields
            .iter()
            .map(|f| match f.key {
                FieldKey::Name(i) => Some((self.sig_text(i).to_owned(), false)),
                FieldKey::Bracket(a, b) => self.string_key(a, b).map(|k| (k, true)),
                FieldKey::Positional => None,
            })
            .collect();
        let mut last_of: HashMap<&str, usize> = HashMap::new();
        for (n, key) in raw.iter().enumerate() {
            if let Some((k, _)) = key {
                last_of.insert(k.as_str(), n);
            }
        }
        // The effective field of each raw key that reaches `target`. Several
        // raw keys can reach it (`general = {...}` and `["general.x"]`); a
        // Lua table keeps no insertion order, so the program applies them in
        // bytewise key order (HyperWM's config walk sorts its keys) and the
        // greatest key wins.
        let mut best: Option<(usize, &str, Walk)> = None;
        let mut computed_key: Option<(usize, Span)> = None;
        for (n, field) in ctor.fields.iter().enumerate() {
            match (&raw[n], field.key) {
                (Some((key, string_key)), _) if last_of.get(key.as_str()) == Some(&n) => {
                    let depth = prefix.len();
                    prefix.extend(Self::key_segments(key, *string_key, rules));
                    let found = self.field_candidate(field, prefix, target, rules, leaves);
                    prefix.truncate(depth);
                    if let Some(walk) = found
                        && best.as_ref().is_none_or(|(_, k, _)| key.as_str() > *k)
                    {
                        best = Some((n, key.as_str(), walk));
                    }
                }
                // A non-string literal key (number, boolean) sets no path.
                (None, FieldKey::Bracket(a, b))
                    if !(a == b && matches!(self.classify(a, b), ValueClass::Literal(_))) =>
                {
                    computed_key = Some((n, self.sig_span(a, b)));
                }
                _ => {}
            }
        }
        // A computed key may be the target's own key: it wins when it comes
        // later in the constructor. With separators or dotted keys it may
        // also be another spelling of the path, applied in an unknown order.
        let aliasing = !rules.separators.is_empty() || rules.dotted_string_keys;
        if let Some((n, span)) = computed_key
            && (aliasing || best.as_ref().is_none_or(|(b, _, _)| n > *b))
        {
            return Walk::Computed(span, Computed::ComputedKey);
        }
        best.map_or(Walk::NotFound, |(_, _, w)| w)
    }

    /// What a field whose key path is `full` contributes to `target`.
    fn field_candidate(
        &self,
        field: &crate::syntax::Field,
        full: &mut Vec<String>,
        target: &[String],
        rules: &KeyRules,
        leaves: &dyn LeafOracle,
    ) -> Option<Walk> {
        let (v0, v1) = field.value;
        let class = self.classify(v0, v1);
        if full.as_slice() == target {
            let found = |kind| {
                let end = field.sep.unwrap_or(v1);
                Walk::Found(Found {
                    field: self.sig_span(field.first, end),
                    value: self.sig_span(v0, v1),
                    kind,
                    line: self.sig()[field.first].line,
                })
            };
            return Some(match class {
                ValueClass::Literal(kind) => found(kind),
                ValueClass::Table(open) => match self.literal_table(open) {
                    Ok(()) => found(LiteralKind::Table),
                    Err((reason, span)) => Walk::Computed(span, reason),
                },
                ValueClass::Computed(reason, span) => Walk::Computed(span, reason),
            });
        }
        if full.len() < target.len() && target.starts_with(full) {
            return match class {
                ValueClass::Table(open) if !leaves.is_leaf(full) => {
                    match self.walk(open, full, target, rules, leaves) {
                        Walk::NotFound => None,
                        w => Some(w),
                    }
                }
                ValueClass::Table(_) | ValueClass::Literal(_) => None,
                ValueClass::Computed(reason, span) => Some(Walk::Computed(span, reason)),
            };
        }
        None
    }

    /// Ok when the constructor holds only literal keys and literal values.
    fn literal_table(&self, open: usize) -> Result<(), (Computed, Span)> {
        let Some(ctor) = self.ctor(open) else {
            return Ok(());
        };
        for field in &ctor.fields {
            if let FieldKey::Bracket(a, b) = field.key {
                let literal_key = matches!(
                    self.classify(a, b),
                    ValueClass::Literal(
                        LiteralKind::Str
                            | LiteralKind::Int
                            | LiteralKind::Float
                            | LiteralKind::Bool
                    )
                );
                if !literal_key {
                    return Err((Computed::ComputedKey, self.sig_span(a, b)));
                }
            }
            match self.classify(field.value.0, field.value.1) {
                ValueClass::Literal(_) => {}
                ValueClass::Table(inner) => self.literal_table(inner)?,
                ValueClass::Computed(reason, span) => return Err((reason, span)),
            }
        }
        Ok(())
    }

    /// Classifies the expression of significant tokens `a..=b`.
    pub(crate) fn classify(&self, a: usize, b: usize) -> ValueClass {
        let sig = self.sig();
        let span = self.sig_span(a, b);
        if a == b {
            let kind = match sig[a].kind {
                TokKind::Int => LiteralKind::Int,
                TokKind::Float => LiteralKind::Float,
                TokKind::ShortStr | TokKind::LongStr => LiteralKind::Str,
                TokKind::Keyword => match self.sig_text(a) {
                    "nil" => LiteralKind::Nil,
                    "true" | "false" => LiteralKind::Bool,
                    _ => return ValueClass::Computed(Computed::Operator, span),
                },
                TokKind::Name => return ValueClass::Computed(Computed::Variable, span),
                _ if self.sig_is(a, "...") => return ValueClass::Computed(Computed::VarArgs, span),
                _ => return ValueClass::Computed(Computed::Operator, span),
            };
            return ValueClass::Literal(kind);
        }
        if b == a + 1 && self.sig_is(a, "-") {
            match sig[b].kind {
                TokKind::Int => return ValueClass::Literal(LiteralKind::Int),
                TokKind::Float => return ValueClass::Literal(LiteralKind::Float),
                _ => {}
            }
        }
        if self.sig_is(a, "{") && self.matching(a) == b {
            return ValueClass::Table(a);
        }
        ValueClass::Computed(self.computed_reason(a, b), span)
    }

    /// Why the expression `a..=b` (not a literal) is code.
    fn computed_reason(&self, a: usize, b: usize) -> Computed {
        let sig = self.sig();
        if self.sig_is(a, "function") && self.matching(a) == b {
            return Computed::Function;
        }
        let (mut concat, mut op, mut call, mut function, mut varargs) =
            (false, false, false, false, false);
        let mut i = a;
        while i <= b {
            let t = &sig[i];
            let text = self.sig_text(i);
            let punct = matches!(t.kind, TokKind::Punct | TokKind::Keyword);
            if punct && matches!(text, "(" | "[" | "{" | "function") {
                match text {
                    "(" | "{" if i > a => call = true,
                    "function" => function = true,
                    _ => {}
                }
                let close = self.matching(i);
                i = if close == crate::syntax::NO_MATCH {
                    i + 1
                } else {
                    close + 1
                };
                continue;
            }
            if matches!(t.kind, TokKind::ShortStr | TokKind::LongStr)
                && i > a
                && (sig[i - 1].kind == TokKind::Name
                    || self.sig_is(i - 1, ")")
                    || self.sig_is(i - 1, "]"))
            {
                call = true;
            } else if punct {
                match text {
                    ".." => concat = true,
                    ":" => call = true,
                    "..." => varargs = true,
                    "not" | "#" => op = true,
                    s if crate::syntax::is_binop_text(s) => op = true,
                    _ => {}
                }
            }
            i += 1;
        }
        if concat {
            Computed::Concatenation
        } else if op {
            Computed::Operator
        } else if call {
            Computed::Call
        } else if function {
            Computed::Function
        } else if varargs {
            Computed::VarArgs
        } else if self.sig_is(a, "(") {
            Computed::Operator
        } else {
            Computed::Variable
        }
    }
}
