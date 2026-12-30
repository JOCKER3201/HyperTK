// HyperTK, no upstream counterpart.
//
// A grammar-driven skimmer over the significant tokens of a Lua 5.5 chunk
// (the grammar of the reference manual, section 9). It builds no syntax
// tree: it only delimits the top-level statements, records the matching
// closer of every bracket and `function`, and records the fields of every
// table constructor, which is all the editor needs.

use crate::ParseError;
use crate::lex::{TokKind, Token};

/// Marks a token without a matching closer.
pub(crate) const NO_MATCH: usize = usize::MAX;

/// Lua's limit on nested syntactic levels (`LUAI_MAXCCALLS`). Levels are
/// counted as Lua's parser counts them: one per statement and one per
/// expression, so every recursion of the skimmer passes through a counted
/// level and the depth of the Rust stack stays bounded.
const MAX_DEPTH: u32 = 200;

/// What a suffixed expression ends in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Suffixed {
    /// A name, a field or an index: assignable.
    Var,
    /// A call.
    Call,
    /// A parenthesised expression.
    Paren,
}

/// The key of a constructor field.
#[derive(Clone, Copy, Debug)]
pub(crate) enum FieldKey {
    /// `name = value`: the name's token.
    Name(usize),
    /// `[expr] = value`: the key expression's tokens (inclusive).
    Bracket(usize, usize),
    /// A positional value.
    Positional,
}

/// One field of a table constructor (significant-token indices).
#[derive(Clone, Debug)]
pub(crate) struct Field {
    pub key: FieldKey,
    /// First token of the field (the key, `[`, or the value).
    pub first: usize,
    /// The value expression's tokens (inclusive).
    pub value: (usize, usize),
    /// The `,` or `;` after the field.
    pub sep: Option<usize>,
}

/// One table constructor.
#[derive(Clone, Debug)]
pub(crate) struct Ctor {
    pub open: usize,
    pub close: usize,
    pub fields: Vec<Field>,
}

/// The skimmer's result.
#[derive(Clone, Debug, Default)]
pub(crate) struct Syntax {
    /// Top-level statements as inclusive significant-token ranges; a `;`
    /// right after a statement belongs to it.
    pub statements: Vec<(usize, usize)>,
    /// For `(`, `[`, `{` and `function`: the index of the closer.
    pub matching: Vec<usize>,
    /// Every constructor, sorted by its `{`.
    pub ctors: Vec<Ctor>,
}

/// Skims `toks` (significant tokens only).
pub(crate) fn skim(text: &str, toks: &[Token]) -> Result<Syntax, ParseError> {
    let mut p = Parser {
        text,
        toks,
        pos: 0,
        depth: 0,
        out: Syntax {
            statements: Vec::new(),
            matching: vec![NO_MATCH; toks.len()],
            ctors: Vec::new(),
        },
    };
    p.top_block()?;
    p.out.ctors.sort_by_key(|c| c.open);
    Ok(p.out)
}

struct Parser<'a> {
    text: &'a str,
    toks: &'a [Token],
    pos: usize,
    depth: u32,
    out: Syntax,
}

impl Parser<'_> {
    fn tok_text(&self, i: usize) -> &str {
        self.toks.get(i).map_or("", |t| &self.text[t.start..t.end])
    }

    fn kind(&self, i: usize) -> Option<TokKind> {
        self.toks.get(i).map(|t| t.kind)
    }

    /// The current token is the punctuation mark or keyword `s`.
    fn is(&self, s: &str) -> bool {
        self.is_at(self.pos, s)
    }

    fn is_at(&self, i: usize, s: &str) -> bool {
        matches!(self.kind(i), Some(TokKind::Punct | TokKind::Keyword)) && self.tok_text(i) == s
    }

    fn is_name(&self, i: usize) -> bool {
        self.kind(i) == Some(TokKind::Name)
    }

    fn at_eof(&self) -> bool {
        self.pos >= self.toks.len()
    }

    fn line(&self, i: usize) -> u32 {
        match self.toks.get(i) {
            Some(t) => t.line,
            None => self.toks.last().map_or(1, |t| t.line),
        }
    }

    fn unexpected(&self) -> ParseError {
        ParseError::UnexpectedToken {
            line: self.line(self.pos),
        }
    }

    fn enter(&mut self) -> Result<(), ParseError> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(self.unexpected());
        }
        Ok(())
    }

    fn leave(&mut self) {
        self.depth -= 1;
    }

    /// Expects `s`; any token but `s` is an unexpected token.
    fn expect(&mut self, s: &str) -> Result<usize, ParseError> {
        if self.is(s) {
            self.pos += 1;
            Ok(self.pos - 1)
        } else {
            Err(self.unexpected())
        }
    }

    /// Expects the closer `s` of the opener at `open`; records the match.
    fn close(&mut self, s: &str, open: usize) -> Result<usize, ParseError> {
        if self.is(s) {
            self.out.matching[open] = self.pos;
            self.pos += 1;
            Ok(self.pos - 1)
        } else {
            Err(ParseError::UnbalancedBrackets {
                line: self.line(open),
            })
        }
    }

    fn name(&mut self) -> Result<(), ParseError> {
        if self.is_name(self.pos) {
            self.pos += 1;
            Ok(())
        } else {
            Err(self.unexpected())
        }
    }

    fn block_follow(&self, with_until: bool) -> bool {
        self.at_eof()
            || self.is("else")
            || self.is("elseif")
            || self.is("end")
            || (with_until && self.is("until"))
    }

    fn top_block(&mut self) -> Result<(), ParseError> {
        while !self.at_eof() {
            if self.block_follow(true) {
                return Err(ParseError::UnbalancedBrackets {
                    line: self.line(self.pos),
                });
            }
            let first = self.pos;
            let is_return = self.is("return");
            if self.is(";") {
                self.pos += 1;
                match self.out.statements.last_mut() {
                    Some(last) if last.1 + 1 == first => last.1 = first,
                    _ => self.out.statements.push((first, first)),
                }
                continue;
            }
            if is_return {
                self.retstat()?;
            } else {
                self.statement()?;
            }
            self.out.statements.push((first, self.pos - 1));
            if is_return && !self.at_eof() {
                return Err(self.unexpected());
            }
        }
        Ok(())
    }

    fn block(&mut self) -> Result<(), ParseError> {
        while !self.block_follow(true) {
            if self.is("return") {
                self.retstat()?;
                break;
            }
            self.statement()?;
        }
        Ok(())
    }

    fn retstat(&mut self) -> Result<(), ParseError> {
        self.pos += 1;
        if !self.block_follow(true) && !self.is(";") {
            self.explist()?;
        }
        if self.is(";") {
            self.pos += 1;
        }
        Ok(())
    }

    fn statement(&mut self) -> Result<(), ParseError> {
        self.enter()?;
        let open = self.pos;
        match self.tok_text(self.pos) {
            ";" if self.is(";") => self.pos += 1,
            "if" if self.is("if") => {
                self.pos += 1;
                self.expr()?;
                self.expect("then")?;
                self.block()?;
                while self.is("elseif") {
                    self.pos += 1;
                    self.expr()?;
                    self.expect("then")?;
                    self.block()?;
                }
                if self.is("else") {
                    self.pos += 1;
                    self.block()?;
                }
                self.close("end", open)?;
            }
            "while" if self.is("while") => {
                self.pos += 1;
                self.expr()?;
                self.expect("do")?;
                self.block()?;
                self.close("end", open)?;
            }
            "do" if self.is("do") => {
                self.pos += 1;
                self.block()?;
                self.close("end", open)?;
            }
            "for" if self.is("for") => {
                self.pos += 1;
                self.name()?;
                if self.is("=") {
                    self.pos += 1;
                    self.expr()?;
                    self.expect(",")?;
                    self.expr()?;
                    if self.is(",") {
                        self.pos += 1;
                        self.expr()?;
                    }
                } else if self.is(",") || self.is("in") {
                    while self.is(",") {
                        self.pos += 1;
                        self.name()?;
                    }
                    self.expect("in")?;
                    self.explist()?;
                } else {
                    return Err(self.unexpected());
                }
                self.expect("do")?;
                self.block()?;
                self.close("end", open)?;
            }
            "repeat" if self.is("repeat") => {
                self.pos += 1;
                self.block()?;
                if !self.is("until") {
                    return Err(ParseError::UnbalancedBrackets {
                        line: self.line(open),
                    });
                }
                self.pos += 1;
                self.expr()?;
            }
            "function" if self.is("function") => {
                self.pos += 1;
                self.name()?;
                while self.is(".") {
                    self.pos += 1;
                    self.name()?;
                }
                if self.is(":") {
                    self.pos += 1;
                    self.name()?;
                }
                self.funcbody(open)?;
            }
            "local" if self.is("local") => {
                self.pos += 1;
                if self.is("function") {
                    let f = self.pos;
                    self.pos += 1;
                    self.name()?;
                    self.funcbody(f)?;
                } else {
                    self.attrib()?;
                    self.attnamelist()?;
                    if self.is("=") {
                        self.pos += 1;
                        self.explist()?;
                    }
                }
            }
            "global" if self.is_global_statement() => {
                self.pos += 1;
                if self.is("function") {
                    let f = self.pos;
                    self.pos += 1;
                    self.name()?;
                    self.funcbody(f)?;
                } else {
                    self.attrib()?;
                    if self.is("*") {
                        self.pos += 1;
                    } else {
                        self.attnamelist()?;
                        if self.is("=") {
                            self.pos += 1;
                            self.explist()?;
                        }
                    }
                }
            }
            "::" if self.is("::") => {
                self.pos += 1;
                self.name()?;
                self.expect("::")?;
            }
            "break" if self.is("break") => self.pos += 1,
            "goto" if self.is("goto") => {
                self.pos += 1;
                self.name()?;
            }
            _ => self.exprstat()?,
        }
        self.leave();
        Ok(())
    }

    /// Lua 5.5's contextual `global`: a declaration starts only when the
    /// name `global` is followed by `<`, a name, `*` or `function`.
    fn is_global_statement(&self) -> bool {
        let next = self.pos + 1;
        self.is_name(self.pos)
            && self.tok_text(self.pos) == "global"
            && (self.is_at(next, "<")
                || self.is_name(next)
                || self.is_at(next, "*")
                || self.is_at(next, "function"))
    }

    /// `['<' NAME '>']`
    fn attrib(&mut self) -> Result<(), ParseError> {
        if self.is("<") {
            self.pos += 1;
            self.name()?;
            self.expect(">")?;
        }
        Ok(())
    }

    /// `NAME attrib {',' NAME attrib}`
    fn attnamelist(&mut self) -> Result<(), ParseError> {
        loop {
            self.name()?;
            self.attrib()?;
            if !self.is(",") {
                return Ok(());
            }
            self.pos += 1;
        }
    }

    /// A call, or an assignment whose targets are all variables.
    fn exprstat(&mut self) -> Result<(), ParseError> {
        let first = self.pos;
        let kind = self.suffixedexp()?;
        if self.is("=") || self.is(",") {
            if kind != Suffixed::Var {
                return Err(ParseError::UnexpectedToken {
                    line: self.line(first),
                });
            }
            while self.is(",") {
                self.pos += 1;
                let target = self.pos;
                if self.suffixedexp()? != Suffixed::Var {
                    return Err(ParseError::UnexpectedToken {
                        line: self.line(target),
                    });
                }
            }
            self.expect("=")?;
            self.explist()?;
        } else if kind != Suffixed::Call {
            return Err(self.unexpected());
        }
        Ok(())
    }

    fn explist(&mut self) -> Result<(), ParseError> {
        self.expr()?;
        while self.is(",") {
            self.pos += 1;
            self.expr()?;
        }
        Ok(())
    }

    fn is_unop(&self) -> bool {
        matches!(self.tok_text(self.pos), "not" | "-" | "#" | "~")
            && matches!(self.kind(self.pos), Some(TokKind::Punct | TokKind::Keyword))
    }

    fn is_binop(&self) -> bool {
        matches!(self.kind(self.pos), Some(TokKind::Punct | TokKind::Keyword))
            && is_binop_text(self.tok_text(self.pos))
    }

    pub(crate) fn expr(&mut self) -> Result<(), ParseError> {
        self.enter()?;
        loop {
            while self.is_unop() {
                self.pos += 1;
            }
            self.simpleexp()?;
            if self.is_binop() {
                self.pos += 1;
                continue;
            }
            break;
        }
        self.leave();
        Ok(())
    }

    fn simpleexp(&mut self) -> Result<(), ParseError> {
        match self.kind(self.pos) {
            Some(TokKind::Int | TokKind::Float | TokKind::ShortStr | TokKind::LongStr) => {
                self.pos += 1;
                Ok(())
            }
            Some(TokKind::Keyword)
                if matches!(self.tok_text(self.pos), "nil" | "true" | "false") =>
            {
                self.pos += 1;
                Ok(())
            }
            Some(TokKind::Punct) if self.is("...") => {
                self.pos += 1;
                Ok(())
            }
            Some(TokKind::Punct) if self.is("{") => self.constructor(),
            Some(TokKind::Keyword) if self.is("function") => {
                let f = self.pos;
                self.pos += 1;
                self.funcbody(f)
            }
            _ => self.suffixedexp().map(|_| ()),
        }
    }

    /// `primaryexp { '.' NAME | '[' exp ']' | ':' NAME funcargs | funcargs }`;
    /// returns what the expression ends in.
    fn suffixedexp(&mut self) -> Result<Suffixed, ParseError> {
        let mut kind = if self.is_name(self.pos) {
            self.pos += 1;
            Suffixed::Var
        } else if self.is("(") {
            let open = self.pos;
            self.pos += 1;
            self.expr()?;
            self.close(")", open)?;
            Suffixed::Paren
        } else {
            return Err(self.unexpected());
        };
        loop {
            if self.is(".") {
                self.pos += 1;
                self.name()?;
                kind = Suffixed::Var;
            } else if self.is("[") {
                let open = self.pos;
                self.pos += 1;
                self.expr()?;
                self.close("]", open)?;
                kind = Suffixed::Var;
            } else if self.is(":") {
                self.pos += 1;
                self.name()?;
                self.funcargs()?;
                kind = Suffixed::Call;
            } else if self.is("(")
                || self.is("{")
                || matches!(
                    self.kind(self.pos),
                    Some(TokKind::ShortStr | TokKind::LongStr)
                )
            {
                self.funcargs()?;
                kind = Suffixed::Call;
            } else {
                break;
            }
        }
        Ok(kind)
    }

    fn funcargs(&mut self) -> Result<(), ParseError> {
        if self.is("(") {
            let open = self.pos;
            self.pos += 1;
            if !self.is(")") {
                self.explist()?;
            }
            self.close(")", open)?;
            Ok(())
        } else if self.is("{") {
            self.constructor()
        } else if matches!(
            self.kind(self.pos),
            Some(TokKind::ShortStr | TokKind::LongStr)
        ) {
            self.pos += 1;
            Ok(())
        } else {
            Err(self.unexpected())
        }
    }

    fn constructor(&mut self) -> Result<(), ParseError> {
        let open = self.pos;
        self.pos += 1;
        let mut fields = Vec::new();
        while !self.is("}") {
            if self.at_eof() {
                return Err(ParseError::UnbalancedBrackets {
                    line: self.line(open),
                });
            }
            let first = self.pos;
            let key = if self.is("[") {
                self.pos += 1;
                let k0 = self.pos;
                self.expr()?;
                let k1 = self.pos - 1;
                self.close("]", first)?;
                self.expect("=")?;
                FieldKey::Bracket(k0, k1)
            } else if self.is_name(self.pos) && self.is_at(self.pos + 1, "=") {
                self.pos += 2;
                FieldKey::Name(first)
            } else {
                FieldKey::Positional
            };
            let v0 = self.pos;
            self.expr()?;
            let v1 = self.pos - 1;
            let sep = if self.is(",") || self.is(";") {
                self.pos += 1;
                Some(self.pos - 1)
            } else {
                None
            };
            fields.push(Field {
                key,
                first,
                value: (v0, v1),
                sep,
            });
            if sep.is_none() {
                break;
            }
        }
        let close = self.close("}", open)?;
        self.out.ctors.push(Ctor {
            open,
            close,
            fields,
        });
        Ok(())
    }

    /// `'(' [parlist] ')' block END`; `f` is the `function` token.
    fn funcbody(&mut self, f: usize) -> Result<(), ParseError> {
        let open = self.pos;
        self.expect("(")?;
        if !self.is(")") {
            loop {
                if self.is_name(self.pos) {
                    self.pos += 1;
                } else if self.is("...") {
                    self.pos += 1;
                    if self.is_name(self.pos) {
                        self.pos += 1;
                    }
                    break;
                } else {
                    return Err(self.unexpected());
                }
                if !self.is(",") {
                    break;
                }
                self.pos += 1;
            }
        }
        self.close(")", open)?;
        self.block()?;
        self.close("end", f)?;
        Ok(())
    }
}

/// Binary operators of Lua 5.5.
pub(crate) fn is_binop_text(s: &str) -> bool {
    matches!(
        s,
        "+" | "-"
            | "*"
            | "/"
            | "//"
            | "%"
            | "^"
            | ".."
            | "=="
            | "~="
            | "<"
            | "<="
            | ">"
            | ">="
            | "and"
            | "or"
            | "&"
            | "|"
            | "~"
            | "<<"
            | ">>"
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::lex::{lex, line_starts};

    fn statements(src: &str) -> Result<Vec<String>, ParseError> {
        let starts = line_starts(src);
        let toks: Vec<Token> = lex(src, &starts)?
            .into_iter()
            .filter(|t| !t.kind.is_trivia())
            .collect();
        let syn = skim(src, &toks)?;
        Ok(syn
            .statements
            .iter()
            .map(|&(a, b)| src[toks[a].start..toks[b].end].to_owned())
            .collect())
    }

    #[test]
    fn statements_without_separators() {
        assert_eq!(
            statements("a = 1 b = 2 f() g{}").unwrap(),
            ["a = 1", "b = 2", "f()", "g{}"]
        );
        assert_eq!(statements("x = y\n(f)()").unwrap(), ["x = y\n(f)()"]);
        assert_eq!(
            statements("a.b:c(1)[2].d = 3").unwrap(),
            ["a.b:c(1)[2].d = 3"]
        );
    }

    #[test]
    fn semicolons_join_the_statement_before() {
        assert_eq!(statements(";a = 1;; b()").unwrap(), [";", "a = 1;;", "b()"]);
    }

    #[test]
    fn blocks_are_one_statement() {
        let src = "if a then b() elseif c then d() else e() end\n\
                   for i = 1, 10, 2 do end for k, v in pairs(t) do end\n\
                   while x do break end repeat local y = 1 until y\n\
                   do ::top:: goto top end\n\
                   function a.b:c(x, ...) return x end\n\
                   local function f(...t) return t end\n\
                   return 1;";
        assert_eq!(statements(src).unwrap().len(), 9);
    }

    #[test]
    fn global_is_contextual() {
        let src = "global x, y <const> = 1, 2\n\
                   global<const> *\n\
                   global function g() end\n\
                   global = 3\n\
                   global.x = 4\n\
                   global(1)\n\
                   local t = { global = global }";
        assert_eq!(statements(src).unwrap().len(), 7);
    }

    #[test]
    fn syntax_errors_are_refused() {
        assert_eq!(
            statements("a = = 1"),
            Err(ParseError::UnexpectedToken { line: 1 })
        );
        assert_eq!(
            statements("f(\n1"),
            Err(ParseError::UnbalancedBrackets { line: 1 })
        );
        assert_eq!(
            statements("x = {\n1,\n"),
            Err(ParseError::UnbalancedBrackets { line: 1 })
        );
        assert_eq!(
            statements("end"),
            Err(ParseError::UnbalancedBrackets { line: 1 })
        );
        assert_eq!(
            statements("do\nx()"),
            Err(ParseError::UnbalancedBrackets { line: 1 })
        );
        assert_eq!(
            statements("return 1 x()"),
            Err(ParseError::UnexpectedToken { line: 1 })
        );
        assert_eq!(
            statements("a.b"),
            Err(ParseError::UnexpectedToken { line: 1 })
        );
    }

    #[test]
    fn assignment_targets_must_be_variables() {
        // Lua: "syntax error near '='".
        for src in [
            "f() = 1",
            "(a) = 1",
            "x, f() = 1, 2",
            "a.b:c() = 1",
            "(a).b, (c) = 1",
        ] {
            assert_eq!(
                statements(src),
                Err(ParseError::UnexpectedToken { line: 1 }),
                "{src}"
            );
        }
        assert_eq!(
            statements("(a).b, c[1], d = 1").unwrap(),
            ["(a).b, c[1], d = 1"]
        );
    }

    #[test]
    fn nesting_counts_levels_as_lua_does() {
        // Lua 5.5 loads these at 190 levels (its limit, LUAI_MAXCCALLS = 200,
        // also counts the frames of the loading call).
        let n = 190;
        for src in [
            format!("x = {}1{}", "{".repeat(n), "}".repeat(n)),
            format!("x = {}1{}", "(".repeat(n), ")".repeat(n)),
            format!("{}x = 1 {}", "do ".repeat(n), "end ".repeat(n)),
            format!("x = {}1{}", "f(".repeat(n), ")".repeat(n)),
        ] {
            assert_eq!(statements(&src).map(|s| s.len()), Ok(1));
        }
        for src in [
            format!("x = {}1{}", "{".repeat(201), "}".repeat(201)),
            format!("{}x = 1 {}", "do ".repeat(201), "end ".repeat(201)),
        ] {
            assert!(matches!(
                statements(&src),
                Err(ParseError::UnexpectedToken { .. })
            ));
        }
    }

    #[test]
    fn deep_nesting_is_refused_without_overflow() {
        let src = format!("x = {}1{}", "(".repeat(5000), ")".repeat(5000));
        assert!(statements(&src).is_err());
        let src = format!(
            "x = {}1{}",
            "{ f = function() return ".repeat(5000),
            " end }".repeat(5000)
        );
        assert!(statements(&src).is_err());
    }
}
