# `hypertk-luaedit`: the frozen contract

**Frozen at the end of fleet 3 (2026-12-29).** This file, not the original
contract B, is the binding API of `hypertk-luaedit` for every later fleet:
it describes the delivered crate exactly. A change to anything here is a
contract change and needs the owner's approval. HyperTK, no upstream
counterpart. Version 0.0.1; `docs/API.md` section 2 applies. Section 9
lists every difference from the original contract B.

The settings app changes `hyperwm.lua`, `hyper-shell.lua`, `hyperde.lua`
and their modules without rewriting them. `hypertk-luaedit` parses such a
file into tokens that cover every byte (whitespace and comments included),
delimits its top-level statements, finds the literal that a settings call
sets (with Lua's constructor semantics and the program's key
normalisation), and builds byte-span edits that leave everything around
them untouched. `verify` checks an edited text against the original before
it is written.

## 1. Scope and conventions

- Pure text: no I/O, no dependencies, `#![forbid(unsafe_code)]`.
- Every type is `Send + Sync` (`LeafOracle` has `Sync` as a supertrait so
  that `SettingQuery` is too).
- Lines are 1-based and counted as Lua counts them: `\n`, `\r`, `\r\n`
  and `\n\r` are one line break each, so a line here is the line Lua
  reports in provenance. Spans are byte offsets, half open.
- Lua 5.5 syntax, including `global` declarations (`global x <const> = 1`,
  `global<const> *`, `global function f() end`) with Lua 5.5's contextual
  rule: `global` is a keyword only at the start of a statement and only
  when followed by `<`, a name, `*` or `function`; everywhere else it is a
  name. Named varargs (`function f(...t)`) and attributes (`<const>`,
  `<close>`) are accepted.
- The parser checks syntax, not semantics: undeclared names, `goto`
  targets and constant assignments are Lua's business. A leading `#!`
  line and a byte-order mark are not accepted (chunks are loaded from
  their bytes, which Lua does not strip either).

## 2. API

```rust
#[derive(Clone, Copy, Debug, PartialEq, Eq)] pub struct Span { pub start: usize, pub end: usize }
/// StmtId(n) is the n-th entry of Document::statements().
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)] pub struct StmtId(pub u32);

/// A Lua 5.5 source with exact tokens and trivia, and its top-level statements.
#[derive(Clone, Debug)]
pub struct Document { /* private */ }
impl Document {
    /// UTF-8 only; lexes long strings/comments, escapes, hex floats, contextual `global`.
    pub fn parse(text: String) -> Result<Document, ParseError>;
    /// The same over raw file bytes: the UTF-8 check comes first (NotUtf8 with the offset).
    pub fn parse_bytes(bytes: Vec<u8>) -> Result<Document, ParseError>;
    pub fn text(&self) -> &str;
    pub fn line_of(&self, offset: usize) -> u32;
    pub fn statements(&self) -> &[Statement];
}

#[derive(Clone, Debug)]
pub struct Statement { pub id: StmtId, pub span: Span, pub first_line: u32, pub kind: StatementKind }

#[derive(Clone, Debug)]
pub enum StatementKind {
    /// `a.b{...}`, `a.b({...})`, `a.b(x)`; callee dotted, e.g. "hyperwm.config".
    Call { callee: String, arg: Arg },
    Other,
}
#[derive(Clone, Debug)] pub enum Arg { Table(Span), Other(Span), None }

/// How keys inside a config table normalise (HyperWM: separators [':'], dotted string keys).
#[derive(Clone, Debug, Default)]
pub struct KeyRules { pub separators: Vec<char>, pub dotted_string_keys: bool }

/// Whether a path names a value (stop recursing): the catalogue's is_leaf.
pub trait LeafOracle: Sync { fn is_leaf(&self, path: &[String]) -> bool; }

pub struct SettingQuery<'a> {
    pub line: u32,                    // provenance line (section 4: first line or argument line)
    pub callee: &'a str,              // "hyperwm.config" | "hypershell.config" | "hyperde.config"
    pub path: &'a [String],
    pub rules: &'a KeyRules,
    pub leaves: &'a dyn LeafOracle,
}

#[derive(Clone, Debug)]
pub enum Lookup {
    Literal(ValueSite),                         // editable
    Computed { span: Span, reason: Computed },  // refuse: set by code
    NotInStatement { stmt: StmtId },            // the statement does not set the path
    NoStatement,                                // no call of `callee` starts at `line`
    Ambiguous { candidates: Vec<StmtId> },      // the line names no single call (section 4)
}

#[derive(Clone, Debug)]
pub struct ValueSite {
    pub stmt: StmtId,
    pub field: Span,   // `key = value` incl. the separator after it
    pub value: Span,
    pub kind: LiteralKind,
    pub line: u32,     // where the field starts
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum LiteralKind { Nil, Bool, Int, Float, Str, Table }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Computed {
    NotTopLevel, NotATableArgument, Variable, Call, Operator,
    Concatenation, Function, ComputedKey, VarArgs,
}

#[derive(Clone, Debug)]
pub enum EntryLookup {
    Literal(EntrySite),
    Computed { span: Span, reason: Computed },
    NoStatement,
    Ambiguous { candidates: Vec<StmtId> },
}
#[derive(Clone, Debug)] pub struct EntrySite { pub stmt: StmtId, pub table: Span, pub line: u32 }

impl Document {
    /// Constructor semantics (section 4): the last field of one raw key wins; spellings of one
    /// path (`a:b`, ["a.b"], nesting) are equivalent, and among them the raw key that sorts
    /// last bytewise wins.
    pub fn find_setting(&self, q: &SettingQuery) -> Lookup;
    /// List call at a provenance line.
    pub fn find_entry(&self, line: u32, callee: &str) -> EntryLookup;
    pub fn find_entry_field(&self, entry: &EntrySite, field: &str) -> Lookup;
    pub fn last_literal_call(&self, callee: &str) -> Option<StmtId>;
    pub fn last_call(&self, callee: &str) -> Option<StmtId>;
    /// Quote and indentation near an offset.
    pub fn style_at(&self, offset: usize) -> Style;
}

#[derive(Clone, Debug, PartialEq)] pub struct Edit { pub span: Span, pub text: String }
#[derive(Clone, Debug)] pub enum Placement { End, AfterLastCallOf(String) }

impl Document {
    pub fn replace_value(&self, site: &ValueSite, value: &Literal) -> Result<Edit, EditError>;
    /// Removes the field and a same-line comment.
    pub fn remove_field(&self, site: &ValueSite) -> Result<Edit, EditError>;
    /// Into the last top-level literal `callee{...}` (right nested section, neighbour's
    /// indentation), else appends `callee{ ... }` at the end.
    pub fn insert_setting(&self, callee: &str, path: &[String], value: &Literal,
                          rules: &KeyRules, leaves: &dyn LeafOracle) -> Result<Edit, EditError>;
    pub fn append_call(&self, callee: &str, arg: &Literal, placement: Placement) -> Result<Edit, EditError>;
    pub fn append_statement(&self, code: &str, placement: Placement) -> Result<Edit, EditError>;
    pub fn remove_statement(&self, stmt: StmtId) -> Result<Edit, EditError>;
    /// Non-overlapping edits.
    pub fn apply(&self, edits: &[Edit]) -> Result<String, EditError>;
}

/// Token-stream diff: only the edit spans changed and the result re-parses.
pub fn verify(old: &str, new: &str, edits: &[Edit]) -> Result<(), VerifyError>;

#[derive(Clone, Debug, PartialEq)]
pub enum Literal {
    Nil, Bool(bool), Int(i64), Float(f64), Str(String),
    Array(Vec<Literal>), Table(Vec<(String, Literal)>),
}
#[derive(Clone, Copy, Debug)] pub enum Quote { Double, Single }
#[derive(Clone, Debug)] pub struct Style { pub quote: Quote, pub indent: String, pub inline_tables: bool }
impl Default for Style { /* Double, two spaces, multi-line tables */ }
impl Literal {
    /// Floats keep a fraction (1.0); keys as identifiers or ["..."].
    pub fn render(&self, style: &Style) -> String;
}

#[derive(Clone, Debug, PartialEq)]
pub enum ParseError {
    NotUtf8 { offset: usize },
    UnterminatedString { line: u32 },
    UnterminatedLongBracket { line: u32 },
    InvalidEscape { line: u32 },
    InvalidNumber { line: u32 },
    UnbalancedBrackets { line: u32 },
    UnexpectedByte { line: u32 },
    UnexpectedToken { line: u32 },
}
#[derive(Clone, Debug, PartialEq)]
pub enum EditError { Overlap, NotEditable(Computed), NoInsertionPoint, OutOfRange }
#[derive(Clone, Debug, PartialEq)]
pub enum VerifyError { ChangedOutsideSpans { line: u32 }, Reparse(ParseError) }
```

All three error types implement `Display` and `std::error::Error`.

## 3. Parsing

`Document::parse` runs, in this order:

1. The UTF-8 check (`parse_bytes` only; a `String` is UTF-8 already):
   `NotUtf8 { offset }` names the first bad byte.
2. The lexer. Every byte belongs to one token: whitespace, short and long
   comments (`--[==[ ... ]==]` of any level), names, the 22 reserved
   words, numerals, quoted strings, long strings of any level and
   operators. Refusals:
   - `UnterminatedString`: a quoted string that meets a raw line break or
     the end of the text;
   - `UnterminatedLongBracket`: a long string or comment without its
     closing bracket, or an invalid opening such as `[=` (outside a
     comment);
   - `InvalidEscape`: anything but `\a \b \f \n \r \t \v \\ \" \'`, an
     escaped line break, `\z`, `\xXX` (exactly two hex digits), `\ddd`
     (up to three digits, at most 255) or `\u{XXX}` (at most 7FFFFFFF);
   - `InvalidNumber`: numerals are delimited as Lua's lexer does and then
     checked: decimal and hexadecimal integers, decimal floats with `.`
     and `e` exponents, hexadecimal floats with `.` and `p` exponents. A
     decimal integer that does not fit 64 bits is a float, a hexadecimal
     one wraps (Lua's rules); `3x`, `0x`, `1e+` are refused;
   - `UnexpectedByte`: a byte that starts no token (`@`, `$`, `!`, a
     non-ASCII byte outside strings and comments).
3. The statement scanner, a grammar-driven skimmer over the significant
   tokens (no syntax tree). It follows the Lua 5.5 grammar for blocks,
   statements and expressions, so it finds statement boundaries in any
   valid file, also without semicolons (`a = 1 b = 2`), and handles method
   calls, chained calls, calls whose result is indexed, function bodies
   and nested blocks. Refusals: `UnbalancedBrackets` (a bracket, block or
   function without its closer, or a stray `end`/`until`/`else`; the line
   of the opener) and `UnexpectedToken` (anything else the grammar does
   not allow, such as an assignment to a call or to a parenthesised
   expression, and nesting deeper than 200 levels, Lua's own limit,
   counted as Lua's parser counts it: one level per statement and one per
   expression).

`statements()` lists the top-level statements in order. A statement's span
runs from its first to its last token; `;` tokens directly after it belong
to it (a `;` at the very start of the file is a statement of its own). Only
whitespace and comments lie between statements. `StatementKind::Call` is
recognised for `NAME {'.' NAME}` followed by exactly one argument list that
ends the statement:

| Source | `callee` | `arg` |
|---|---|---|
| `a.b{ ... }` | `a.b` | `Table` (`{` to `}`) |
| `a.b({ ... })` | `a.b` | `Table` (`{` to `}`) |
| `a.b(x, y)` | `a.b` | `Other` (`x, y`) |
| `a.b"s"`, `a.b[[s]]` | `a.b` | `Other` (the string) |
| `a.b()` | `a.b` | `None` |

Method calls (`a:b{}`), chained calls (`f{}{}`), indexed results
(`f{}.x()`), assignments and blocks are `Other`.

## 4. Lookups

### Which statement

`find_setting` and `find_entry` take the provenance line. Lua 5.5 records
a call at the line where its argument starts (the `{`, `(` or string
token; lparser.c `funcargs`), which is the statement's first line unless
the argument starts on a later line:

```lua
hyperwm.config   -- line 1
{                -- line 2: Lua reports this line
  general = { gaps_in = 3 },
}
```

A top-level `Call` of the callee is selected when either its first line
or its argument's line is the provenance line. Exactly one such call is
the statement, unless something else refers to the callee at that line
(the names `a.b`, not preceded by `.` or `:`, that start there or whose
call argument starts there): a second call, a call inside `if`, a loop, a
function or the call's own argument, or `pcall(a.b, {...})`. Then the line
does not name one statement and the result is `Ambiguous` with the
statements that hold the references. When there is no top-level call but
such a reference exists, the result is `Computed { reason: NotTopLevel }`
with the span of the reference; otherwise `NoStatement`. An argument that
is not a table constructor is `Computed { reason: NotATableArgument }`
(`a.b()` sets nothing: `NotInStatement`).

### Keys and constructor semantics

Inside the constructor, keys normalise to path segments:

- a name key (`gaps_in = 1`) is one segment;
- a string key (`["..."]`, escapes decoded) is split on every character
  of `KeyRules::separators`, and on `.` when `dotted_string_keys` is set;
  so with HyperWM's rules (`[':']`, dotted keys on) `["general:gaps_in"]`,
  `["general.gaps_in"]` and `general = { gaps_in = ... }` name the same
  path;
- a nested table extends the path, unless `LeafOracle::is_leaf` says the
  path so far names a value (a gradient, a tuple, an array setting): then
  the table is the value;
- number and boolean keys and positional values set no path;
- any other key expression (`[k] = v`) is a computed key.

Constructor semantics: fields with the same raw key (`gaps_in` and
`["gaps_in"]` are the same key) keep only the last one, so a later
`general = {...}` discards an earlier `general = {...}` entirely.

Different raw keys of one constructor that reach the same path
(`["general:gaps_in"] = 1, general = { gaps_in = 2 }`) are all in the
table Lua builds, and a Lua table keeps no insertion order. The program
applies them in bytewise order of the raw keys (HyperWM's config walk
sorts its keys), so the field whose raw key sorts last wins: here
`"general" < "general:gaps_in"`, and the value is 1. A loader that walks a
config table must apply its keys in that order for the editor and the
loader to agree.

A computed key (`[k] = v`) makes the result `Computed { reason: ComputedKey }`
when it may decide the value: always under rules with separators or
dotted keys (it may be any spelling of the path), otherwise when it comes
after the effective field in the constructor or there is no literal field.

### Literal or computed

The effective value is `Literal` when it is `nil`, `true`, `false`, a
numeral, `-` followed by a numeral (the span includes the `-`), a string
(quoted or long), or a table constructor of literal keys and literal values
only (`LiteralKind::Table`). Otherwise the reason is, in this order of
precedence: `Function` (a function definition), `Concatenation` (`..`),
`Operator` (arithmetic, comparison, logical and bitwise operators,
including unary `-`, `not`, `#`, and parenthesised expressions), `Call`
(calls and method calls), `VarArgs` (`...`), `Variable` (names, fields,
indexing). For a section on the path set by code (`general = defaults`)
the reason is that of the section's expression.

`find_entry_field` resolves one field of a list entry's constructor with
the same semantics (no separators, every field a value).
`last_literal_call` is the last top-level `callee{...}`/`callee({...})`;
`last_call` the last top-level call of the callee with any argument.

### Style

`style_at(offset)`:
- `quote`: the quote of the nearest quoted string in the same top-level
  statement, else the most common quote of the document, else double;
- `indent`: the document's indentation unit: a tab when most indented
  lines use tabs, else the smallest indentation in spaces, else two
  spaces;
- `inline_tables`: whether the innermost table constructor around the
  offset sits on one line (with none around it: the document's last
  constructor).

## 5. Edits

Each builder returns one `Edit`; `apply` applies several (sorted; spans
must lie in the text on character boundaries, else `OutOfRange`; they
must not overlap and two insertions may not share an offset, else
`Overlap`). The settings app then runs `verify` before writing.

- `replace_value`: exactly the value span. Whitespace, comments and
  every other token stay. A string keeps the old string's quote (a long
  string becomes a quoted string in `style_at`'s quote); a
  non-negative integer that replaces a hexadecimal numeral stays
  hexadecimal with the same prefix, digit case and at least the same
  width (`0xff336699`); multi-line tables are indented to the value's
  line. A value that is not a literal gives `NotEditable(reason)`, a site
  that does not match the document `OutOfRange`.
- `remove_field`: the field and its separator. A field alone on its
  line(s) goes with the whole line, including a same-line comment. A
  field followed by a comment only goes with that comment and the spaces
  before it. Inline, a field with a separator goes with the spaces after
  it; the last field without a separator goes with the previous field's
  separator (`{ a = 1, b = 2 }` becomes `{ a = 1 }`). The result is
  always valid syntax.
- `insert_setting`: descends from the last top-level literal
  `callee{...}` into the existing nested sections of the path (the
  effective field of each segment, a table constructor, not a leaf), and
  adds `key = value` as the last field of the deepest one, creating the
  missing nested tables. Multi-line sections get the last field's
  indentation (empty ones the opener's line plus one unit), keep their
  trailing-separator style, and keep a comment after the last field on
  its line; inline sections stay inline. The insertion is kept only when
  a re-parse finds it as the statement's effective value. When there is
  no literal call, when a key of the path is already set at its level by
  a value that cannot be descended into (code, a scalar, a leaf table:
  inserting would replace it), or when the inserted field would be
  shadowed, a new
  `callee{ ... }` statement is appended at the end instead (it runs last,
  so it wins). An empty path, an empty callee, or a segment that the key
  rules would split (it contains a separator, or `.` with dotted keys)
  give `NoInsertionPoint`.
- `append_call`: `callee{...}` for table and array arguments,
  `callee(value)` otherwise, placed like `append_statement`.
- `append_statement`: `code` on a line of its own. `End` appends at the
  end of the file (adding a line break first when the file does not end
  in one), or before a final top-level `return`.
  `AfterLastCallOf(callee)` goes on the line after the last top-level
  call of that callee (after a same-line comment, with that line's
  indentation), or at the end when there is none. Lua joins a statement
  that starts with `(` to the one before it (`x = y` then `(f)()` is the
  call `x = y(f)()`), so a `;` is added before code that starts with `(`
  when the statement before does not end in `;`, and after code that a
  statement starting with `(` follows.
- `remove_statement`: a statement alone on its line goes with the line
  (and a same-line comment); one followed by a comment only goes with the
  comment and the spaces before it; otherwise the statement and the spaces
  after it. When the next statement starts with `(` and the one before
  does not end in `;`, the statement is replaced by `;` instead, so the
  two do not run together.

## 6. verify

`verify(old, new, edits)` succeeds when:
1. `new` parses (`Reparse(error)` otherwise);
2. `new` is `old` with every edit applied: the bytes outside the spans
   are identical and each span holds its edit's text;
3. the tokens outside the spans (comments included, whitespace aside) are
   the same tokens at the shifted offsets. A token that overlaps an edit
   (or that an insertion splits) is excluded on both sides, so an edit
   that opens a comment or a string, or glues itself to a neighbour, is
   caught here;
4. every top-level statement of `old` that no edit touches is still a
   top-level statement of `new`, from the same first token to the same
   last token (trailing `;`s aside). Unchanged tokens can still parse
   differently: removing `f{};` between `x = y` and `(g)()` makes them one
   call, which is caught here.

Failures of 2 to 4, overlapping edits and spans outside `old` give
`ChangedOutsideSpans { line }`, the line of the first difference in `new`
(in `old` for bad spans).

## 7. Literals

`Literal::render`:
- `Int` in decimal; `i64::MIN` as `0x8000000000000000`, because
  `-9223372036854775808` reads as a float in Lua;
- `Float` as the shortest text that reads back as the same value, always
  with a fraction or an exponent (`1.0`, `0.25`, `1e21`); NaN and
  infinities are not numerals and render as the expressions `(0/0)`,
  `math.huge` and `-math.huge` (a later lookup sees them as computed);
- `Str` in the style's quote, escaping `\`, the quote, `\n`, `\r`, `\t`
  and other control characters (`\ddd`, always three digits); other
  characters, UTF-8 included, are written as they are;
- keys as identifiers when they are Lua names and not reserved words,
  else `["..."]`;
- `Array` and `Table`: `{}` when empty; inline (`{ a = 1, b = 2 }`) when
  `inline_tables` is set (arrays of scalars always), otherwise one field
  per line with a trailing separator, indented by `indent` per level from
  column 0 (the builders indent every following line to where the value
  goes).

## 8. Tests

- Unit tests (private items): numerals, escapes, long brackets, line
  counting, unexpected bytes, statement boundaries, contextual `global`,
  syntax refusals (assignment targets included), nesting levels counted
  as Lua counts them, rendering, `apply`, and over the whole fixture
  corpus: every literal field replaced and removed passes `verify`, every
  statement removed keeps a valid file.
- `tests/corpus.rs`: byte-identical round trip of `tests/fixtures/*.lua`
  (our own files: a `hyperwm.lua`, `hyper-shell.lua` and `hyperde.lua`
  like the specification's examples, a migration output with its header,
  and edge files for long brackets, escapes, numerals, `global`, calls,
  nested functions, CRLF and tabs); statement spans in order, covering
  all code.
- `tests/editing.rs`: literal edits change only their span and a re-parse
  finds the new value; insertion into nested sections and appending
  calls; removal; each `Computed` reason; duplicate keys; two config calls
  in one file; the `:` spelling and `["a.b"]` keys and their bytewise
  order; computed keys; the provenance line of a call whose argument
  starts on a later line; another call at the same line (`Ambiguous`);
  list entries; style; edits that would run two statements together;
  refusals (unterminated long strings, non-UTF-8, invalid assignments,
  ...); `verify` rejecting changes outside the spans and merged
  statements.

## 9. Amendments to contract B

| Item | Contract | Delivered | Reason |
|---|---|---|---|
| `Document::parse_bytes` | (none) | `pub fn parse_bytes(bytes: Vec<u8>) -> Result<Document, ParseError>` | `parse` takes a `String`, which is UTF-8 by construction; `NotUtf8` can only come from raw bytes. |
| `ParseError::UnexpectedToken` | (none) | `UnexpectedToken { line: u32 }` | Syntax errors that are not bracket mismatches (`a = = 1`, `return 1 x()`, too deep nesting) need a variant. |
| `LeafOracle` | `pub trait LeafOracle` | `pub trait LeafOracle: Sync` | Makes `SettingQuery` (which holds `&dyn LeafOracle`) `Send + Sync`, as every type of the crate must be. |
| derives | `Document`, `KeyRules` without derives | `Document: Clone, Debug`; `KeyRules: Clone, Debug, Default` | Ordinary conveniences for callers and tests. |
| `Style` | no `Default` | `impl Default for Style` (double quotes, two spaces, multi-line tables) | A neutral style for callers without a document. |
| constructor semantics (`find_setting`) | "the last duplicate key wins; `a:b`, ["a.b"] and nesting equivalent" | the last field of one raw key wins; among different raw keys that reach the same path (`["general:gaps_in"]`, `general = {...}`), the one whose raw key sorts last bytewise wins; under rules with separators or dotted keys any computed key in the constructor makes the value `Computed(ComputedKey)` | A Lua table keeps no insertion order, so no loader can see source order between different raw keys; HyperWM's config walk applies keys in bytewise order, and the editor must pick the literal the loader applies. Loaders must keep bytewise order. |
| `Lookup::Ambiguous` / `EntryLookup::Ambiguous` | "Several calls start at that line" | also when anything else refers to the callee at the provenance line (a nested call in `if`, a loop, a function, or `pcall(callee, ...)`) | The line then does not name one statement; editing the top-level call could change a literal that is not effective. |
| `insert_setting` fallback | "else appends `callee{ ... }` at the end" | also appends a new call when the key is set at its level by a value that cannot be descended into, or when the inserted field would be shadowed; `NoInsertionPoint` for an empty path or callee, or a segment the key rules would split | The inserted field must be the effective value after a re-parse. |
| `remove_statement` / `append_statement` | (no statement-merge rule) | insert or keep a `;` where Lua would otherwise join a following `(`-statement to the one before | Unchanged tokens can parse as one call (`x = y` then `(g)()`); `verify` also refuses such merges. |
| `verify` | "only the edit spans changed and the result re-parses" | also requires every untouched top-level statement to keep its first and last token | Catches statement merges that a token diff cannot see. |
| provenance line (`SettingQuery::line`, `find_entry`'s `line`) | "first line of the call" | the statement's first line or the line where the call's argument starts | Lua 5.5 records a call at the line of its argument's first token (lparser.c `funcargs`); with `{` on the line after `hyperwm.config` the provenance line is not the statement's first line, and the contract's reading found no statement. |
