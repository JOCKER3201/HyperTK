//! Lossless editing of Lua 5.5 settings files: exact tokens and trivia,
//! top-level statements, lookups with constructor semantics and span edits.
//!
//! HyperTK, no upstream counterpart. The public interface is fixed in
//! docs/api/hypertk-luaedit.md.
//!
//! [`Document::parse`] lexes a UTF-8 source into tokens that cover every
//! byte (whitespace and comments included) and delimits its top-level
//! statements with a grammar-driven skimmer. The lookups
//! ([`Document::find_setting`], [`Document::find_entry`], ...) locate the
//! literal that a settings call sets, and the edit builders
//! ([`Document::replace_value`], [`Document::insert_setting`], ...) return
//! [`Edit`]s, byte-span replacements that leave everything around them
//! untouched. [`verify`] checks an edited text against the original: the
//! token stream outside the edit spans is unchanged and the result parses.
//!
//! Pure text: no I/O, no dependencies. Every type is `Send + Sync`. Lines
//! are 1-based and counted as Lua counts them; spans are byte offsets.

#![forbid(unsafe_code)]

mod edit;
mod lex;
mod literal;
mod lookup;
mod syntax;
mod verify;

use std::fmt;

pub use edit::{Edit, Placement};
pub use literal::{Literal, Quote, Style};
pub use lookup::{
    Computed, EntryLookup, EntrySite, KeyRules, LeafOracle, LiteralKind, Lookup, SettingQuery,
    ValueSite,
};
pub use verify::verify;

use lex::{TokKind, Token};
use syntax::{Ctor, NO_MATCH, Syntax};

/// A half-open byte range `start..end` of a document's text.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    /// First byte.
    pub start: usize,
    /// One past the last byte.
    pub end: usize,
}

impl Span {
    /// The span `start..end`.
    pub(crate) fn new(start: usize, end: usize) -> Span {
        Span { start, end }
    }
}

/// A top-level statement's id: its index in [`Document::statements`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct StmtId(pub u32);

/// A Lua 5.5 source with exact tokens and trivia, and its top-level statements.
#[derive(Clone, Debug)]
pub struct Document {
    text: String,
    line_starts: Vec<usize>,
    /// Every token, trivia included, in order.
    tokens: Vec<Token>,
    /// The significant tokens (no whitespace or comments), in order.
    sig: Vec<Token>,
    syntax: Syntax,
    statements: Vec<Statement>,
}

/// One top-level statement.
#[derive(Clone, Debug)]
pub struct Statement {
    /// Its index in [`Document::statements`].
    pub id: StmtId,
    /// From its first to its last token; `;`s right after it are included.
    pub span: Span,
    /// The line of its first token.
    pub first_line: u32,
    /// A settings call or anything else.
    pub kind: StatementKind,
}

/// What a top-level statement is.
#[derive(Clone, Debug)]
pub enum StatementKind {
    /// `a.b{...}`, `a.b({...})`, `a.b(x)`; callee dotted, e.g. "hyperwm.config".
    Call {
        /// The called names joined by `.`.
        callee: String,
        /// The argument.
        arg: Arg,
    },
    /// Every other statement.
    Other,
}

/// The argument of a [`StatementKind::Call`].
#[derive(Clone, Debug)]
pub enum Arg {
    /// One table constructor, `{` to `}` (`a.b{...}` or `a.b({...})`).
    Table(Span),
    /// Anything else: the argument list inside the parentheses, or the
    /// string of `a.b"..."`.
    Other(Span),
    /// `a.b()`.
    None,
}

/// Why a source was refused.
#[derive(Clone, Debug, PartialEq)]
pub enum ParseError {
    /// The source is not UTF-8; the offset of the first bad byte.
    NotUtf8 {
        /// Byte offset.
        offset: usize,
    },
    /// A quoted string without its closing quote.
    UnterminatedString {
        /// Line where the string starts.
        line: u32,
    },
    /// A long string or long comment without its closing bracket, or an
    /// invalid long bracket such as `[=`.
    UnterminatedLongBracket {
        /// Line where the bracket starts.
        line: u32,
    },
    /// An escape sequence Lua does not accept.
    InvalidEscape {
        /// Line of the backslash.
        line: u32,
    },
    /// A malformed numeral.
    InvalidNumber {
        /// Line of the numeral.
        line: u32,
    },
    /// A bracket or block without its closer, or a closer without opener.
    UnbalancedBrackets {
        /// Line of the opener (or of the stray closer).
        line: u32,
    },
    /// A byte that starts no Lua token.
    UnexpectedByte {
        /// Line of the byte.
        line: u32,
    },
    /// A token the Lua 5.5 grammar does not allow there.
    UnexpectedToken {
        /// Line of the token.
        line: u32,
    },
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::NotUtf8 { offset } => write!(f, "not UTF-8 at byte {offset}"),
            ParseError::UnterminatedString { line } => write!(f, "{line}: unfinished string"),
            ParseError::UnterminatedLongBracket { line } => {
                write!(f, "{line}: unfinished long string or comment")
            }
            ParseError::InvalidEscape { line } => write!(f, "{line}: invalid escape sequence"),
            ParseError::InvalidNumber { line } => write!(f, "{line}: malformed number"),
            ParseError::UnbalancedBrackets { line } => write!(f, "{line}: unbalanced brackets"),
            ParseError::UnexpectedByte { line } => write!(f, "{line}: unexpected symbol"),
            ParseError::UnexpectedToken { line } => write!(f, "{line}: syntax error"),
        }
    }
}

impl std::error::Error for ParseError {}

/// Why an edit could not be built or applied.
#[derive(Clone, Debug, PartialEq)]
pub enum EditError {
    /// Two edits overlap (or insert at the same offset).
    Overlap,
    /// The target is set by code.
    NotEditable(Computed),
    /// No place for the new text (an empty path, a key that cannot be spelled).
    NoInsertionPoint,
    /// A span lies outside the text or splits a character, or a site does
    /// not belong to this document.
    OutOfRange,
}

impl fmt::Display for EditError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            EditError::Overlap => f.write_str("edits overlap"),
            EditError::NotEditable(why) => write!(f, "set by code ({why:?})"),
            EditError::NoInsertionPoint => f.write_str("no insertion point"),
            EditError::OutOfRange => f.write_str("span out of range"),
        }
    }
}

impl std::error::Error for EditError {}

/// Why [`verify`] rejected an edited text.
#[derive(Clone, Debug, PartialEq)]
pub enum VerifyError {
    /// Text or tokens changed outside the edit spans (line in the new text).
    ChangedOutsideSpans {
        /// Line of the first difference.
        line: u32,
    },
    /// The new text does not parse.
    Reparse(ParseError),
}

impl fmt::Display for VerifyError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            VerifyError::ChangedOutsideSpans { line } => {
                write!(f, "{line}: changed outside the edited spans")
            }
            VerifyError::Reparse(e) => write!(f, "edited text does not parse: {e}"),
        }
    }
}

impl std::error::Error for VerifyError {}

impl Document {
    /// UTF-8 only; lexes long strings/comments, escapes, hex floats, contextual `global`.
    pub fn parse(text: String) -> Result<Document, ParseError> {
        Document::from_str_checked(text)
    }

    /// [`Document::parse`] over raw file bytes: the UTF-8 check comes first
    /// ([`ParseError::NotUtf8`] with the offset of the first bad byte).
    pub fn parse_bytes(bytes: Vec<u8>) -> Result<Document, ParseError> {
        match String::from_utf8(bytes) {
            Ok(text) => Document::from_str_checked(text),
            Err(e) => Err(ParseError::NotUtf8 {
                offset: e.utf8_error().valid_up_to(),
            }),
        }
    }

    fn from_str_checked(text: String) -> Result<Document, ParseError> {
        let line_starts = lex::line_starts(&text);
        let tokens = lex::lex(&text, &line_starts)?;
        let sig: Vec<Token> = tokens
            .iter()
            .copied()
            .filter(|t| !t.kind.is_trivia())
            .collect();
        let syntax = syntax::skim(&text, &sig)?;
        let mut doc = Document {
            text,
            line_starts,
            tokens,
            sig,
            syntax,
            statements: Vec::new(),
        };
        doc.statements = doc.build_statements();
        Ok(doc)
    }

    /// The source, byte for byte.
    pub fn text(&self) -> &str {
        &self.text
    }

    /// The 1-based line of a byte offset (offsets past the end give the last line).
    pub fn line_of(&self, offset: usize) -> u32 {
        lex::line_at(&self.line_starts, offset)
    }

    /// The top-level statements in source order; `StmtId(n)` is the n-th.
    pub fn statements(&self) -> &[Statement] {
        &self.statements
    }

    fn build_statements(&self) -> Vec<Statement> {
        self.syntax
            .statements
            .iter()
            .enumerate()
            .map(|(n, &(a, b))| Statement {
                id: StmtId(u32::try_from(n).unwrap_or(u32::MAX)),
                span: self.sig_span(a, b),
                first_line: self.sig[a].line,
                kind: self.classify_statement(a, b),
            })
            .collect()
    }

    /// `NAME {'.' NAME} args` spanning the whole statement (bar trailing `;`).
    fn classify_statement(&self, a: usize, b: usize) -> StatementKind {
        let mut last = b;
        while last > a && self.sig_is(last, ";") {
            last -= 1;
        }
        if self.sig[a].kind != TokKind::Name {
            return StatementKind::Other;
        }
        let mut names = vec![self.sig_text(a)];
        let mut i = a;
        while i + 2 <= last && self.sig_is(i + 1, ".") && self.sig[i + 2].kind == TokKind::Name {
            names.push(self.sig_text(i + 2));
            i += 2;
        }
        let args = i + 1;
        if args > last {
            return StatementKind::Other;
        }
        let arg = if self.sig_is(args, "{") && self.matching(args) == last {
            Arg::Table(self.sig_span(args, last))
        } else if self.sig_is(args, "(") && self.matching(args) == last {
            if args + 1 == last {
                Arg::None
            } else if self.sig_is(args + 1, "{") && self.matching(args + 1) == last - 1 {
                Arg::Table(self.sig_span(args + 1, last - 1))
            } else {
                Arg::Other(self.sig_span(args + 1, last - 1))
            }
        } else if args == last
            && matches!(self.sig[args].kind, TokKind::ShortStr | TokKind::LongStr)
        {
            Arg::Other(self.sig_span(args, last))
        } else {
            return StatementKind::Other;
        };
        StatementKind::Call {
            callee: names.join("."),
            arg,
        }
    }

    // Helpers over significant tokens.

    pub(crate) fn sig_text(&self, i: usize) -> &str {
        let t = &self.sig[i];
        &self.text[t.start..t.end]
    }

    /// The significant token `i` is the punctuation mark or keyword `s`.
    pub(crate) fn sig_is(&self, i: usize, s: &str) -> bool {
        self.sig.get(i).is_some_and(|t| {
            matches!(t.kind, TokKind::Punct | TokKind::Keyword) && &self.text[t.start..t.end] == s
        })
    }

    /// Span from the start of significant token `a` to the end of `b`.
    pub(crate) fn sig_span(&self, a: usize, b: usize) -> Span {
        Span::new(self.sig[a].start, self.sig[b].end)
    }

    /// The closer of an opener, or `NO_MATCH`.
    pub(crate) fn matching(&self, i: usize) -> usize {
        self.syntax.matching.get(i).copied().unwrap_or(NO_MATCH)
    }

    /// The significant token starting exactly at `offset`.
    pub(crate) fn sig_starting_at(&self, offset: usize) -> Option<usize> {
        self.sig.binary_search_by_key(&offset, |t| t.start).ok()
    }

    /// The constructor whose `{` is significant token `open`.
    pub(crate) fn ctor(&self, open: usize) -> Option<&Ctor> {
        self.syntax
            .ctors
            .binary_search_by_key(&open, |c| c.open)
            .ok()
            .map(|i| &self.syntax.ctors[i])
    }

    /// Every constructor.
    pub(crate) fn ctors(&self) -> &[Ctor] {
        &self.syntax.ctors
    }

    /// The token (trivia included) starting exactly at `offset`.
    pub(crate) fn token_starting_at(&self, offset: usize) -> Option<&Token> {
        self.tokens
            .binary_search_by_key(&offset, |t| t.start)
            .ok()
            .map(|i| &self.tokens[i])
    }

    /// The significant tokens.
    pub(crate) fn sig(&self) -> &[Token] {
        &self.sig
    }

    /// The first significant token that starts at or after `offset`.
    pub(crate) fn sig_from(&self, offset: usize) -> Option<usize> {
        let i = self.sig.partition_point(|t| t.start < offset);
        (i < self.sig.len()).then_some(i)
    }

    /// The last significant token that ends at or before `offset`.
    pub(crate) fn sig_until(&self, offset: usize) -> Option<usize> {
        self.sig.partition_point(|t| t.end <= offset).checked_sub(1)
    }

    /// The `n`-th top-level statement without the `;`s after it, as a byte
    /// range from its first token to its last other token.
    pub(crate) fn statement_core(&self, n: usize) -> Option<(usize, usize)> {
        let &(a, mut b) = self.syntax.statements.get(n)?;
        while b > a && self.sig_is(b, ";") {
            b -= 1;
        }
        Some((self.sig[a].start, self.sig[b].end))
    }

    /// Start of the line containing `offset`.
    pub(crate) fn line_start(&self, offset: usize) -> usize {
        let line = self.line_of(offset) as usize;
        self.line_starts[line - 1]
    }

    /// The leading spaces and tabs of the line containing `offset`.
    pub(crate) fn line_indent(&self, offset: usize) -> &str {
        let start = self.line_start(offset);
        let rest = &self.text[start..];
        let n = rest
            .bytes()
            .take_while(|&c| c == b' ' || c == b'\t')
            .count();
        &rest[..n]
    }

    /// Only spaces and tabs precede `offset` on its line.
    pub(crate) fn starts_line(&self, offset: usize) -> bool {
        self.text[self.line_start(offset)..offset]
            .bytes()
            .all(|c| c == b' ' || c == b'\t')
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn assert_send_sync<T: Send + Sync>() {}

    #[test]
    fn public_types_are_send_and_sync() {
        assert_send_sync::<Document>();
        assert_send_sync::<Statement>();
        assert_send_sync::<Lookup>();
        assert_send_sync::<EntryLookup>();
        assert_send_sync::<SettingQuery<'static>>();
        assert_send_sync::<KeyRules>();
        assert_send_sync::<Literal>();
        assert_send_sync::<Style>();
        assert_send_sync::<Edit>();
        assert_send_sync::<Placement>();
        assert_send_sync::<ParseError>();
        assert_send_sync::<EditError>();
        assert_send_sync::<VerifyError>();
    }

    #[test]
    fn statement_kinds() {
        let doc = Document::parse(
            "a.b{ x = 1 }\na.b({ x = 1 })\na.b(x)\na.b()\na.b'str'\nf{}.x()\na:b{}\nx = 1\na.b{};\n"
                .to_owned(),
        )
        .unwrap();
        let kinds: Vec<String> = doc
            .statements()
            .iter()
            .map(|s| match &s.kind {
                StatementKind::Call { callee, arg } => {
                    let arg = match arg {
                        Arg::Table(sp) => format!("table {}", &doc.text()[sp.start..sp.end]),
                        Arg::Other(sp) => format!("other {}", &doc.text()[sp.start..sp.end]),
                        Arg::None => "none".to_owned(),
                    };
                    format!("{callee}: {arg}")
                }
                StatementKind::Other => "other".to_owned(),
            })
            .collect();
        assert_eq!(
            kinds,
            [
                "a.b: table { x = 1 }",
                "a.b: table { x = 1 }",
                "a.b: other x",
                "a.b: none",
                "a.b: other 'str'",
                "other",
                "other",
                "other",
                "a.b: table {}",
            ]
        );
    }

    #[test]
    fn not_utf8_reports_the_offset() {
        assert_eq!(
            Document::parse_bytes(b"x = '\xff'".to_vec()).unwrap_err(),
            ParseError::NotUtf8 { offset: 5 }
        );
    }
}
