// HyperTK, no upstream counterpart.
//
// Edit builders: each returns one byte-span replacement that leaves the
// text around it (whitespace, comments, quote and number style) untouched.

use crate::lex::{TokKind, newline_len};
use crate::literal::{indent_lines, render_key};
use crate::lookup::{LeafOracle, Lookup, SettingQuery, ValueClass};
use crate::syntax::{Ctor, FieldKey};
use crate::{Document, EditError, KeyRules, Literal, Span, StatementKind, StmtId, ValueSite};

/// Replace `span` of the text with `text` (an insertion when the span is empty).
#[derive(Clone, Debug, PartialEq)]
pub struct Edit {
    /// The replaced bytes.
    pub span: Span,
    /// The new text.
    pub text: String,
}

/// Where a new statement goes.
#[derive(Clone, Debug)]
pub enum Placement {
    /// At the end of the file (before a final top-level `return`).
    End,
    /// On the line after the last top-level call of this callee; at the end
    /// when there is none.
    AfterLastCallOf(String),
}

/// `path` as nested tables around `value`.
fn nest(path: &[String], value: &Literal) -> Literal {
    match path.split_first() {
        None => value.clone(),
        Some((first, rest)) => Literal::Table(vec![(first.clone(), nest(rest, value))]),
    }
}

impl Document {
    /// Replaces exactly the value span. Strings keep the old value's quote;
    /// a non-negative integer replacing a hexadecimal numeral stays
    /// hexadecimal; multi-line tables are indented like the value's line.
    pub fn replace_value(&self, site: &ValueSite, value: &Literal) -> Result<Edit, EditError> {
        let (a, b) = self.value_tokens(site.value)?;
        match self.classify(a, b) {
            ValueClass::Literal(_) | ValueClass::Table(_) => {}
            ValueClass::Computed(reason, _) => return Err(EditError::NotEditable(reason)),
        }
        let mut style = self.style_at(site.value.start);
        let old = &self.sig()[a];
        if let (Literal::Str(_), TokKind::ShortStr) = (value, old.kind) {
            style.quote = if self.text().as_bytes()[old.start] == b'\'' {
                crate::Quote::Single
            } else {
                crate::Quote::Double
            };
        }
        let text = match value {
            Literal::Int(i) if a == b && old.kind == TokKind::Int && *i >= 0 => {
                hex_like(self.sig_text(a), *i).unwrap_or_else(|| value.render(&style))
            }
            _ => value.render(&style),
        };
        Ok(Edit {
            span: site.value,
            text: indent_lines(&text, self.line_indent(site.value.start)),
        })
    }

    /// Removes the field and a same-line comment.
    pub fn remove_field(&self, site: &ValueSite) -> Result<Edit, EditError> {
        let first = self
            .sig_starting_at(site.field.start)
            .ok_or(EditError::OutOfRange)?;
        let (ctor, n) = self
            .ctors()
            .iter()
            .find_map(|c| {
                c.fields
                    .iter()
                    .position(|f| f.first == first)
                    .map(|n| (c, n))
            })
            .ok_or(EditError::OutOfRange)?;
        let field = &ctor.fields[n];
        if self.sig_span(field.value.0, field.value.1) != site.value {
            return Err(EditError::OutOfRange);
        }
        let text = self.text();
        let fs = self.sig()[field.first].start;
        let fe = self.sig()[field.value.1].end;
        let after = field.sep.map_or(fe, |s| self.sig()[s].end);
        let prev_sep = n
            .checked_sub(1)
            .and_then(|p| ctor.fields[p].sep)
            .map(|s| self.sig()[s].start);
        let eol = self.rest_of_line_end(after);
        let span = match (self.starts_line(fs), eol) {
            (true, Some(nl)) => {
                Span::new(self.line_start(fs), nl + newline_len(text.as_bytes(), nl))
            }
            (false, Some(nl)) => match (field.sep, prev_sep) {
                (None, Some(p)) => Span::new(p, nl),
                _ => Span::new(self.skip_hspace_back(fs), nl),
            },
            (_, None) => match (field.sep, prev_sep) {
                (Some(_), _) => Span::new(fs, self.skip_hspace(after)),
                (None, Some(p)) => Span::new(p, fe),
                (None, None) => Span::new(fs, self.skip_hspace(fe)),
            },
        };
        Ok(Edit {
            span,
            text: String::new(),
        })
    }

    /// Into the last top-level literal `callee{...}` (right nested section, neighbour's
    /// indentation), else appends `callee{ ... }` at the end.
    pub fn insert_setting(
        &self,
        callee: &str,
        path: &[String],
        value: &Literal,
        rules: &KeyRules,
        leaves: &dyn LeafOracle,
    ) -> Result<Edit, EditError> {
        if path.is_empty() || callee.is_empty() {
            return Err(EditError::NoInsertionPoint);
        }
        for segment in path {
            let splits = segment
                .chars()
                .any(|c| rules.separators.contains(&c) || (rules.dotted_string_keys && c == '.'));
            if splits {
                return Err(EditError::NoInsertionPoint);
            }
        }
        if let Some(edit) = self.insert_into_last_call(callee, path, value, rules, leaves) {
            return Ok(edit);
        }
        let style = self.style_at(self.text().len());
        let code = format!("{callee}{}", nest(path, value).render(&style));
        self.append_statement(&code, crate::Placement::End)
    }

    fn insert_into_last_call(
        &self,
        callee: &str,
        path: &[String],
        value: &Literal,
        rules: &KeyRules,
        leaves: &dyn LeafOracle,
    ) -> Option<Edit> {
        let stmt = self.last_literal_call(callee)?;
        let statement = &self.statements()[stmt.0 as usize];
        let StatementKind::Call {
            arg: crate::Arg::Table(table),
            ..
        } = &statement.kind
        else {
            return None;
        };
        let mut open = self.sig_starting_at(table.start)?;
        let mut depth = 0;
        // Descend into the effective nested sections that exist.
        while depth + 1 < path.len() {
            let ctor = self.ctor(open)?;
            let Some(field) = self.effective_field(ctor, &path[depth]) else {
                break;
            };
            match self.classify(field.value.0, field.value.1) {
                ValueClass::Table(inner) if !leaves.is_leaf(&path[..=depth]) => {
                    open = inner;
                    depth += 1;
                }
                _ => return None,
            }
        }
        let ctor = self.ctor(open)?;
        if self.effective_field(ctor, &path[depth]).is_some() {
            return None;
        }
        let style = self.style_at(self.sig()[open].start);
        let key = render_key(&path[depth], style.quote);
        let rendered = nest(&path[depth + 1..], value).render(&style);
        let edit = self.insert_field(ctor, &key, &rendered, &style.indent);
        // Keep the insertion only when it is what the statement now sets.
        let new_text = self.apply(std::slice::from_ref(&edit)).ok()?;
        let new_doc = Document::parse(new_text).ok()?;
        let query = SettingQuery {
            line: statement.first_line,
            callee,
            path,
            rules,
            leaves,
        };
        match new_doc.find_setting(&query) {
            Lookup::Literal(site)
                if site.value.start >= edit.span.start
                    && site.value.end <= edit.span.start + edit.text.len() =>
            {
                Some(edit)
            }
            _ => None,
        }
    }

    /// The last field of `ctor` whose raw key is exactly `key` (the one
    /// that a new field with that key would replace).
    fn effective_field<'c>(&self, ctor: &'c Ctor, key: &str) -> Option<&'c crate::syntax::Field> {
        ctor.fields.iter().rev().find(|f| match f.key {
            FieldKey::Name(i) => self.sig_text(i) == key,
            FieldKey::Bracket(a, b) if a == b => {
                matches!(self.sig()[a].kind, TokKind::ShortStr | TokKind::LongStr)
                    && crate::lex::string_value(self.sig_text(a)) == key
            }
            _ => false,
        })
    }

    /// The edit that adds `key = value` as the last field of `ctor`.
    fn insert_field(&self, ctor: &Ctor, key: &str, rendered: &str, unit: &str) -> Edit {
        let text = self.text();
        let sig = self.sig();
        let open = &sig[ctor.open];
        let close = &sig[ctor.close];
        let Some(last) = ctor.fields.last() else {
            if open.line == close.line {
                let interior = &text[open.end..close.start];
                let entry = format!("{key} = {rendered}");
                return if interior.trim().is_empty() {
                    Edit {
                        span: Span::new(open.end, close.start),
                        text: format!(" {entry} "),
                    }
                } else {
                    Edit {
                        span: Span::new(close.start, close.start),
                        text: format!("{entry} "),
                    }
                };
            }
            let indent = format!("{}{unit}", self.line_indent(open.start));
            let entry = format!("{key} = {}", indent_lines(rendered, &indent));
            return if self.starts_line(close.start) {
                let at = self.line_start(close.start);
                Edit {
                    span: Span::new(at, at),
                    text: format!("{indent}{entry},\n"),
                }
            } else {
                Edit {
                    span: Span::new(close.start, close.start),
                    text: format!("\n{indent}{entry},\n{}", self.line_indent(open.start)),
                }
            };
        };
        let fs = sig[last.first].start;
        let fe = sig[last.value.1].end;
        let after = last.sep.map_or(fe, |s| sig[s].end);
        let multiline = sig[last.value.1].line != close.line || open.line != close.line;
        if !multiline {
            let entry = format!("{key} = {rendered}");
            return match last.sep {
                Some(_) => Edit {
                    span: Span::new(after, after),
                    text: format!(" {entry},"),
                },
                None => Edit {
                    span: Span::new(fe, fe),
                    text: format!(", {entry}"),
                },
            };
        }
        let indent = if self.starts_line(fs) {
            self.line_indent(fs).to_owned()
        } else {
            format!("{}{unit}", self.line_indent(close.start))
        };
        let entry = format!("{key} = {}", indent_lines(rendered, &indent));
        let eol = self.rest_of_line_end(after).unwrap_or(after);
        match last.sep {
            Some(_) => Edit {
                span: Span::new(eol, eol),
                text: format!("\n{indent}{entry},"),
            },
            None => Edit {
                span: Span::new(fe, eol),
                text: format!(",{}\n{indent}{entry}", &text[fe..eol]),
            },
        }
    }

    /// Appends `callee{...}` (table and array arguments) or `callee(value)`.
    pub fn append_call(
        &self,
        callee: &str,
        arg: &Literal,
        placement: Placement,
    ) -> Result<Edit, EditError> {
        if callee.is_empty() {
            return Err(EditError::NoInsertionPoint);
        }
        let style = self.style_at(self.text().len());
        let code = match arg {
            Literal::Table(_) | Literal::Array(_) => format!("{callee}{}", arg.render(&style)),
            _ => format!("{callee}({})", arg.render(&style)),
        };
        self.append_statement(&code, placement)
    }

    /// Appends `code` as a statement of its own line.
    ///
    /// A `;` is added where the code would otherwise run into a neighbour:
    /// before code that starts with `(` (it would call the statement before
    /// it) and after code followed by a statement that starts with `(`.
    pub fn append_statement(&self, code: &str, placement: Placement) -> Result<Edit, EditError> {
        let code = code.trim_end_matches(['\n', '\r']);
        let text = self.text();
        if let Placement::AfterLastCallOf(callee) = &placement
            && let Some(stmt) = self.last_call(callee)
        {
            let s = &self.statements()[stmt.0 as usize];
            let indent = self.line_indent(s.span.start);
            let eol = self.rest_of_line_end(s.span.end);
            let at = eol.unwrap_or(s.span.end);
            let code = indent_lines(&self.separated(code, s.span.end, at), indent);
            return Ok(match eol {
                Some(nl) => Edit {
                    span: Span::new(nl, nl),
                    text: format!("\n{indent}{code}"),
                },
                None => Edit {
                    span: Span::new(s.span.end, s.span.end),
                    text: format!("\n{indent}{code}\n{indent}"),
                },
            });
        }
        if let Some(last) = self.statements().last() {
            let first = self.sig_starting_at(last.span.start);
            if first.is_some_and(|i| self.sig_is(i, "return")) {
                let at = if self.starts_line(last.span.start) {
                    self.line_start(last.span.start)
                } else {
                    last.span.start
                };
                return Ok(Edit {
                    span: Span::new(at, at),
                    text: format!("{}\n", self.separated(code, at, at)),
                });
            }
        }
        let lead = if text.is_empty() || text.ends_with(['\n', '\r']) {
            ""
        } else {
            "\n"
        };
        let code = self.separated(code, text.len(), text.len());
        Ok(Edit {
            span: Span::new(text.len(), text.len()),
            text: format!("{lead}{code}\n"),
        })
    }

    /// `code` with the `;`s it needs when inserted between the significant
    /// tokens that end by `before` and those that start from `after`.
    fn separated(&self, code: &str, before: usize, after: usize) -> String {
        let Ok(tokens) = crate::lex::lex(code, &crate::lex::line_starts(code)) else {
            return code.to_owned();
        };
        let mut sig = tokens.iter().filter(|t| !t.kind.is_trivia());
        let is = |t: Option<&crate::lex::Token>, s: &str| {
            t.is_some_and(|t| t.kind == TokKind::Punct && &code[t.start..t.end] == s)
        };
        let first = sig.next();
        let Some(last) = sig.next_back().or(first) else {
            return code.to_owned();
        };
        let prefix = is(first, "(") && self.sig_until(before).is_some_and(|i| !self.sig_is(i, ";"));
        let suffix =
            !is(Some(last), ";") && self.sig_from(after).is_some_and(|i| self.sig_is(i, "("));
        // The `;` goes right after the last token, before a trailing comment.
        format!(
            "{}{}{}{}",
            if prefix { ";" } else { "" },
            &code[..last.end],
            if suffix { ";" } else { "" },
            &code[last.end..]
        )
    }

    /// Removes the statement, its line when it is alone there (with a
    /// same-line comment), else the statement and the spaces after it.
    ///
    /// When the next statement starts with `(` and the one before does not
    /// end with `;`, the statement is replaced by `;` instead, so that the
    /// two do not run together into one call.
    pub fn remove_statement(&self, stmt: StmtId) -> Result<Edit, EditError> {
        let s = self
            .statements()
            .get(stmt.0 as usize)
            .ok_or(EditError::OutOfRange)?;
        let (start, end) = (s.span.start, s.span.end);
        let next_paren = self.sig_from(end).is_some_and(|i| self.sig_is(i, "("));
        let prev_open = self.sig_until(start).is_some_and(|i| !self.sig_is(i, ";"));
        if next_paren && prev_open {
            return Ok(Edit {
                span: s.span,
                text: ";".to_owned(),
            });
        }
        let eol = self.rest_of_line_end(end);
        let span = match (self.starts_line(start), eol) {
            (true, Some(nl)) => Span::new(
                self.line_start(start),
                nl + newline_len(self.text().as_bytes(), nl),
            ),
            (false, Some(nl)) => Span::new(self.skip_hspace_back(start), nl),
            (_, None) => Span::new(start, self.skip_hspace(end)),
        };
        Ok(Edit {
            span,
            text: String::new(),
        })
    }

    /// Non-overlapping edits.
    pub fn apply(&self, edits: &[Edit]) -> Result<String, EditError> {
        let text = self.text();
        let mut sorted: Vec<&Edit> = edits.iter().collect();
        sorted.sort_by_key(|e| (e.span.start, e.span.end));
        for e in &sorted {
            let Span { start, end } = e.span;
            if start > end
                || end > text.len()
                || !text.is_char_boundary(start)
                || !text.is_char_boundary(end)
            {
                return Err(EditError::OutOfRange);
            }
        }
        for pair in sorted.windows(2) {
            let (p, q) = (pair[0].span, pair[1].span);
            if q.start < p.end || (p.start == p.end && q.start == q.end && p.start == q.start) {
                return Err(EditError::Overlap);
            }
        }
        let mut out = String::with_capacity(text.len());
        let mut pos = 0;
        for e in sorted {
            out.push_str(&text[pos..e.span.start]);
            out.push_str(&e.text);
            pos = e.span.end;
        }
        out.push_str(&text[pos..]);
        Ok(out)
    }

    // Helpers.

    /// The significant tokens `a..=b` that make up exactly `span`.
    fn value_tokens(&self, span: Span) -> Result<(usize, usize), EditError> {
        let a = self
            .sig_starting_at(span.start)
            .ok_or(EditError::OutOfRange)?;
        let b = self
            .sig()
            .binary_search_by_key(&span.end, |t| t.end)
            .map_err(|_| EditError::OutOfRange)?;
        if b < a {
            return Err(EditError::OutOfRange);
        }
        Ok((a, b))
    }

    /// From `pos`: spaces, then optionally a comment that ends on this
    /// line, then spaces. The offset of the line break (or of the end of
    /// the text) when nothing else follows on the line.
    pub(crate) fn rest_of_line_end(&self, pos: usize) -> Option<usize> {
        let b = self.text().as_bytes();
        let mut i = self.skip_hspace(pos);
        if let Some(t) = self.token_starting_at(i)
            && t.kind == TokKind::Comment
            && !self.text()[t.start..t.end].contains(['\n', '\r'])
        {
            i = self.skip_hspace(t.end);
        }
        (i == b.len() || matches!(b[i], b'\n' | b'\r')).then_some(i)
    }

    fn skip_hspace(&self, mut i: usize) -> usize {
        let b = self.text().as_bytes();
        while i < b.len() && matches!(b[i], b' ' | b'\t' | 0x0b | 0x0c) {
            i += 1;
        }
        i
    }

    fn skip_hspace_back(&self, mut i: usize) -> usize {
        let b = self.text().as_bytes();
        while i > 0 && matches!(b[i - 1], b' ' | b'\t' | 0x0b | 0x0c) {
            i -= 1;
        }
        i
    }
}

/// `value` spelled like the hexadecimal numeral `old` (same prefix and
/// digit case, at least as many digits); None when `old` is decimal.
fn hex_like(old: &str, value: i64) -> Option<String> {
    let prefix = old.get(..2).filter(|p| p.eq_ignore_ascii_case("0x"))?;
    let digits = &old[2..];
    let upper = digits.bytes().any(|c| c.is_ascii_uppercase());
    let width = digits.len();
    let body = if upper {
        format!("{value:0width$X}")
    } else {
        format!("{value:0width$x}")
    };
    Some(format!("{prefix}{body}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hex_style_is_kept() {
        assert_eq!(
            hex_like("0xff336699", 0xaabbccdd).as_deref(),
            Some("0xaabbccdd")
        );
        assert_eq!(hex_like("0XFF", 0x1).as_deref(), Some("0X01"));
        assert_eq!(hex_like("255", 1), None);
    }

    fn fixtures() -> Vec<(String, String)> {
        let dir = format!("{}/tests/fixtures", env!("CARGO_MANIFEST_DIR"));
        let mut out: Vec<(String, String)> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| {
                let path = e.unwrap().path();
                let name = path.file_name().unwrap().to_string_lossy().into_owned();
                (name, std::fs::read_to_string(&path).unwrap())
            })
            .collect();
        out.sort();
        assert!(out.len() >= 10);
        out
    }

    /// Every keyed literal field of every constructor in the corpus.
    fn literal_sites(doc: &Document) -> Vec<ValueSite> {
        let mut sites = Vec::new();
        for ctor in doc.ctors() {
            for f in &ctor.fields {
                if matches!(f.key, FieldKey::Positional) {
                    continue;
                }
                let kind = match doc.classify(f.value.0, f.value.1) {
                    ValueClass::Literal(kind) => kind,
                    ValueClass::Table(_) => crate::LiteralKind::Table,
                    ValueClass::Computed(..) => continue,
                };
                let end = f.sep.unwrap_or(f.value.1);
                sites.push(ValueSite {
                    stmt: StmtId(0),
                    field: doc.sig_span(f.first, end),
                    value: doc.sig_span(f.value.0, f.value.1),
                    kind,
                    line: doc.sig()[f.first].line,
                });
            }
        }
        sites
    }

    #[test]
    fn every_literal_edit_in_the_corpus_changes_only_its_span() {
        let mut edits = 0;
        for (name, text) in fixtures() {
            let doc = Document::parse(text).unwrap();
            for site in literal_sites(&doc) {
                let value = match site.kind {
                    crate::LiteralKind::Nil => Literal::Bool(true),
                    crate::LiteralKind::Bool => Literal::Nil,
                    crate::LiteralKind::Int => Literal::Int(42),
                    crate::LiteralKind::Float => Literal::Float(4.5),
                    crate::LiteralKind::Str => Literal::Str("new \"value\"\n".to_owned()),
                    crate::LiteralKind::Table => Literal::Table(vec![
                        ("a".to_owned(), Literal::Int(1)),
                        (
                            "b c".to_owned(),
                            Literal::Array(vec![Literal::Str("x".to_owned())]),
                        ),
                    ]),
                };
                let edit = doc.replace_value(&site, &value).unwrap();
                let new = doc.apply(std::slice::from_ref(&edit)).unwrap();
                crate::verify(doc.text(), &new, std::slice::from_ref(&edit))
                    .unwrap_or_else(|e| panic!("{name}:{}: {e}", site.line));
                let new_doc = Document::parse(new).unwrap();
                assert_eq!(new_doc.statements().len(), doc.statements().len(), "{name}");
                let removal = doc.remove_field(&site).unwrap();
                let removed = doc.apply(std::slice::from_ref(&removal)).unwrap();
                crate::verify(doc.text(), &removed, std::slice::from_ref(&removal))
                    .unwrap_or_else(|e| panic!("{name}:{}: removal: {e}\n{removed}", site.line));
                edits += 1;
            }
        }
        assert!(edits > 100, "{edits}");
    }

    #[test]
    fn removing_every_statement_in_the_corpus_keeps_valid_syntax() {
        for (name, text) in fixtures() {
            let doc = Document::parse(text).unwrap();
            for s in doc.statements() {
                let edit = doc.remove_statement(s.id).unwrap();
                let new = doc.apply(std::slice::from_ref(&edit)).unwrap();
                crate::verify(doc.text(), &new, std::slice::from_ref(&edit))
                    .unwrap_or_else(|e| panic!("{name}: statement {}: {e}\n{new}", s.first_line));
                let new_doc = Document::parse(new).unwrap();
                assert_eq!(
                    new_doc.statements().len(),
                    doc.statements().len() - 1,
                    "{name}"
                );
            }
        }
    }

    #[test]
    fn apply_checks_overlaps_and_ranges() {
        let doc = Document::parse("x = 1".to_owned()).unwrap();
        let e = |s, t, text: &str| Edit {
            span: Span::new(s, t),
            text: text.to_owned(),
        };
        assert_eq!(doc.apply(&[e(4, 5, "2"), e(0, 1, "y")]).unwrap(), "y = 2");
        assert_eq!(
            doc.apply(&[e(0, 3, ""), e(2, 4, "")]),
            Err(EditError::Overlap)
        );
        assert_eq!(
            doc.apply(&[e(5, 5, "a"), e(5, 5, "b")]),
            Err(EditError::Overlap)
        );
        assert_eq!(doc.apply(&[e(4, 6, "")]), Err(EditError::OutOfRange));
        assert_eq!(doc.apply(&[e(5, 5, ";"), e(4, 5, "2")]).unwrap(), "x = 2;");
    }
}
