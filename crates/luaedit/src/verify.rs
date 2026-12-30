// HyperTK, no upstream counterpart.
//
// Checks an edited text against the original: the bytes and the tokens
// (comments included) outside the edit spans are unchanged, the top-level
// statements outside them keep their boundaries, and the result parses.

use std::collections::HashSet;

use crate::lex::{TokKind, Token, lex, line_at, line_starts};
use crate::{Document, Edit, VerifyError};

/// Token-stream diff: only the edit spans changed and the result re-parses.
///
/// `new` must be `old` with `edits` applied: outside the spans the bytes
/// must be identical, and every token outside them (comments included,
/// whitespace aside) must be the same token at the shifted offset, so an
/// edit that opens a comment or a string, or glues two tokens together,
/// is rejected. Every top-level statement that no edit touches must also
/// still be a statement of its own, so an edit that makes two statements
/// run together (`x = y` followed by `(f)()` is one call) is rejected.
pub fn verify(old: &str, new: &str, edits: &[Edit]) -> Result<(), VerifyError> {
    let new_doc = Document::parse(new.to_owned()).map_err(VerifyError::Reparse)?;
    let new_starts = line_starts(new);
    let old_starts = line_starts(old);
    let fail_new = |offset: usize| VerifyError::ChangedOutsideSpans {
        line: line_at(&new_starts, offset.min(new.len())),
    };

    let mut sorted: Vec<&Edit> = edits.iter().collect();
    sorted.sort_by_key(|e| (e.span.start, e.span.end));
    for pair in sorted.windows(2) {
        let (p, q) = (pair[0].span, pair[1].span);
        if q.start < p.end || (p.start == p.end && q.start == q.end && p.start == q.start) {
            return Err(VerifyError::ChangedOutsideSpans {
                line: line_at(&old_starts, q.start.min(old.len())),
            });
        }
    }

    // Bytes: new = old with every span replaced by its edit's text.
    // `regions` are the edited ranges in the new text.
    let mut regions = Vec::with_capacity(sorted.len());
    let (mut op, mut np) = (0usize, 0usize);
    let (ob, nb) = (old.as_bytes(), new.as_bytes());
    for e in &sorted {
        if e.span.start > e.span.end || e.span.end > old.len() {
            return Err(VerifyError::ChangedOutsideSpans {
                line: line_at(&old_starts, e.span.start.min(old.len())),
            });
        }
        let keep = &ob[op..e.span.start];
        if nb.get(np..np + keep.len()) != Some(keep) {
            return Err(fail_new(
                np + first_difference(keep, &nb[np.min(nb.len())..]),
            ));
        }
        np += keep.len();
        let text = e.text.as_bytes();
        if nb.get(np..np + text.len()) != Some(text) {
            return Err(fail_new(np));
        }
        regions.push((np, np + text.len()));
        np += text.len();
        op = e.span.end;
    }
    if ob[op..] != nb[np.min(nb.len())..] {
        return Err(fail_new(
            np + first_difference(&ob[op..], &nb[np.min(nb.len())..]),
        ));
    }

    // Tokens outside the spans, old ones shifted to new offsets.
    let old_tokens = lex(old, &old_starts).map_err(VerifyError::Reparse)?;
    let new_tokens = lex(new, &new_starts).map_err(VerifyError::Reparse)?;
    let old_spans: Vec<(usize, usize)> =
        sorted.iter().map(|e| (e.span.start, e.span.end)).collect();
    let mut shifted = Vec::new();
    for t in old_tokens.iter().filter(|t| t.kind != TokKind::Whitespace) {
        if touches(t, &old_spans) {
            continue;
        }
        let delta: isize = sorted
            .iter()
            .filter(|e| e.span.end <= t.start)
            .map(|e| e.text.len() as isize - (e.span.end - e.span.start) as isize)
            .sum();
        shifted.push((
            t.kind,
            t.start.wrapping_add_signed(delta),
            t.end.wrapping_add_signed(delta),
        ));
    }
    let kept: Vec<(TokKind, usize, usize)> = new_tokens
        .iter()
        .filter(|t| t.kind != TokKind::Whitespace && !touches(t, &regions))
        .map(|t| (t.kind, t.start, t.end))
        .collect();
    if let Some(n) = (0..shifted.len().max(kept.len())).find(|&n| shifted.get(n) != kept.get(n)) {
        let offset = match (kept.get(n), shifted.get(n)) {
            (Some(a), Some(b)) => a.1.min(b.1),
            (Some(a), None) | (None, Some(a)) => a.1,
            (None, None) => new.len(),
        };
        return Err(fail_new(offset));
    }

    // Statements outside the spans keep their boundaries (trailing `;`s
    // aside, which an edit may add or remove next to them).
    let old_doc = Document::parse(old.to_owned()).map_err(VerifyError::Reparse)?;
    let new_cores: HashSet<(usize, usize)> = (0..new_doc.statements().len())
        .filter_map(|n| new_doc.statement_core(n))
        .collect();
    for (n, s) in old_doc.statements().iter().enumerate() {
        let touched = old_spans.iter().any(|&(a, b)| {
            if a == b {
                s.span.start < a && a < s.span.end
            } else {
                a < s.span.end && s.span.start < b
            }
        });
        let Some((start, end)) = old_doc.statement_core(n) else {
            continue;
        };
        if touched {
            continue;
        }
        let delta: isize = sorted
            .iter()
            .filter(|e| e.span.end <= s.span.start)
            .map(|e| e.text.len() as isize - (e.span.end - e.span.start) as isize)
            .sum();
        let core = (
            start.wrapping_add_signed(delta),
            end.wrapping_add_signed(delta),
        );
        if !new_cores.contains(&core) {
            return Err(fail_new(core.0));
        }
    }
    Ok(())
}

/// The token overlaps one of the ranges; an empty range (an insertion)
/// overlaps a token that it splits.
fn touches(t: &Token, ranges: &[(usize, usize)]) -> bool {
    ranges.iter().any(|&(s, e)| {
        if s == e {
            t.start < s && s < t.end
        } else {
            t.start < e && s < t.end
        }
    })
}

fn first_difference(a: &[u8], b: &[u8]) -> usize {
    a.iter().zip(b).take_while(|(x, y)| x == y).count()
}
