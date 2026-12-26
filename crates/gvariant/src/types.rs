// HyperTK, no upstream counterpart.
//
// The GVariant type grammar on type strings: scanning, fixed sizes,
// alignment, children and matching of indefinite types. Every function here
// takes a type string that `scan` has already validated, except `scan`
// itself.

/// The deepest container nesting accepted in a type string or a value; it
/// bounds the recursion of every algorithm in this crate (GLib uses the same
/// bound for values).
pub(crate) const MAX_DEPTH: usize = 128;

/// The characters of the basic types (definite ones).
pub(crate) fn is_basic_char(c: u8) -> bool {
    matches!(
        c,
        b'b' | b'y' | b'n' | b'q' | b'i' | b'u' | b'x' | b't' | b'h' | b'd' | b's' | b'o' | b'g'
    )
}

/// Scans the single complete type starting at `i`; returns its end, or the
/// position of the first invalid character.
pub(crate) fn scan(s: &[u8], i: usize, depth: usize) -> Result<usize, usize> {
    if depth > MAX_DEPTH {
        return Err(i);
    }
    let c = *s.get(i).ok_or(i)?;
    match c {
        b'v' | b'*' | b'?' | b'r' => Ok(i + 1),
        c if is_basic_char(c) => Ok(i + 1),
        b'm' | b'a' => scan(s, i + 1, depth + 1),
        b'(' => {
            let mut j = i + 1;
            loop {
                if *s.get(j).ok_or(j)? == b')' {
                    return Ok(j + 1);
                }
                j = scan(s, j, depth + 1)?;
            }
        }
        b'{' => {
            let k = i + 1;
            let key = *s.get(k).ok_or(k)?;
            if !(is_basic_char(key) || key == b'?') {
                return Err(k);
            }
            let j = scan(s, k + 1, depth + 1)?;
            if *s.get(j).ok_or(j)? != b'}' {
                return Err(j);
            }
            Ok(j + 1)
        }
        _ => Err(i),
    }
}

/// Whether `s` is exactly one complete type.
pub(crate) fn is_valid(s: &str) -> bool {
    scan(s.as_bytes(), 0, 0) == Ok(s.len())
}

/// Whether `s` is a valid definite type.
pub(crate) fn is_valid_definite(s: &str) -> bool {
    is_valid(s) && is_definite(s)
}

/// Without `*`, `?` or `r`.
pub(crate) fn is_definite(s: &str) -> bool {
    !s.bytes().any(|c| matches!(c, b'*' | b'?' | b'r'))
}

/// End of the complete type starting at `i` of a valid type string.
fn end_of(s: &str, i: usize) -> usize {
    scan(s.as_bytes(), i, 0).unwrap_or(s.len())
}

/// The item types of a tuple or dict entry type string.
pub(crate) fn items(s: &str) -> Vec<&str> {
    let mut out = Vec::new();
    let b = s.as_bytes();
    if !matches!(b.first(), Some(b'(' | b'{')) {
        return out;
    }
    let mut i = 1;
    while i < b.len() - 1 {
        let e = end_of(s, i);
        out.push(&s[i..e]);
        i = e;
    }
    out
}

/// The alignment of a definite or indefinite type (indefinite parts count
/// as 1, which only matters for `fixed_size`, never used on them).
pub(crate) fn alignment(s: &str) -> usize {
    match s.as_bytes().first() {
        Some(b'n' | b'q') => 2,
        Some(b'i' | b'u' | b'h') => 4,
        Some(b'x' | b't' | b'd' | b'v') => 8,
        Some(b'm' | b'a') => alignment(&s[1..]),
        Some(b'(' | b'{') => items(s).iter().map(|t| alignment(t)).max().unwrap_or(1),
        _ => 1,
    }
}

/// The fixed serialised size, `None` for variable-size (or indefinite) types.
pub(crate) fn fixed_size(s: &str) -> Option<usize> {
    match s.as_bytes().first()? {
        b'b' | b'y' => Some(1),
        b'n' | b'q' => Some(2),
        b'i' | b'u' | b'h' => Some(4),
        b'x' | b't' | b'd' => Some(8),
        b'(' | b'{' => {
            let its = items(s);
            if its.is_empty() {
                return Some(1);
            }
            let mut offset = 0usize;
            let mut align = 1usize;
            for t in its {
                let a = alignment(t);
                align = align.max(a);
                offset = align_up(offset, a) + fixed_size(t)?;
            }
            Some(align_up(offset, align))
        }
        _ => None,
    }
}

/// Rounds `n` up to a multiple of `a` (a power of two).
pub(crate) fn align_up(n: usize, a: usize) -> usize {
    (n + a - 1) & !(a - 1)
}

/// Whether the (possibly indefinite) `pattern` matches the type `ty`.
pub(crate) fn matches(pattern: &str, ty: &str) -> bool {
    fn walk(p: &[u8], mut i: usize, t: &[u8], mut j: usize) -> Option<(usize, usize)> {
        let pc = *p.get(i)?;
        let tc = *t.get(j)?;
        match pc {
            b'*' => Some((i + 1, scan(t, j, 0).ok()?)),
            b'?' => is_basic_char(tc).then_some((i + 1, j + 1)),
            b'r' => {
                if tc != b'(' {
                    return None;
                }
                Some((i + 1, scan(t, j, 0).ok()?))
            }
            b'm' | b'a' => {
                if tc != pc {
                    return None;
                }
                walk(p, i + 1, t, j + 1)
            }
            b'(' | b'{' => {
                if tc != pc {
                    return None;
                }
                let close = if pc == b'(' { b')' } else { b'}' };
                i += 1;
                j += 1;
                loop {
                    match (p.get(i), t.get(j)) {
                        (Some(&a), Some(&b)) if a == close && b == close => {
                            return Some((i + 1, j + 1));
                        }
                        (Some(&a), Some(&b)) if a == close || b == close => return None,
                        _ => {}
                    }
                    let (ni, nj) = walk(p, i, t, j)?;
                    i = ni;
                    j = nj;
                }
            }
            _ => (pc == tc).then_some((i + 1, j + 1)),
        }
    }
    let (p, t) = (pattern.as_bytes(), ty.as_bytes());
    walk(p, 0, t, 0) == Some((p.len(), t.len()))
}

/// Whether `s` is a D-Bus object path.
pub(crate) fn is_object_path(s: &str) -> bool {
    let b = s.as_bytes();
    if b.first() != Some(&b'/') {
        return false;
    }
    if b.len() == 1 {
        return true;
    }
    if b[b.len() - 1] == b'/' {
        return false;
    }
    s[1..]
        .split('/')
        .all(|e| !e.is_empty() && e.bytes().all(|c| c.is_ascii_alphanumeric() || c == b'_'))
}

/// Whether `s` is a D-Bus type signature: zero or more definite types
/// without maybes.
pub(crate) fn is_signature(s: &str) -> bool {
    let b = s.as_bytes();
    if !b.iter().all(|c| b"ybnqiuxthdvasog(){}".contains(c)) {
        return false;
    }
    let mut i = 0;
    while i < b.len() {
        match scan(b, i, 0) {
            Ok(e) => i = e,
            Err(_) => return false,
        }
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn sizes_and_alignment() {
        assert_eq!(fixed_size("()"), Some(1));
        assert_eq!(fixed_size("(yi)"), Some(8));
        assert_eq!(fixed_size("(iy)"), Some(8));
        assert_eq!(fixed_size("(yy)"), Some(2));
        assert_eq!(fixed_size("(ty)"), Some(16));
        assert_eq!(fixed_size("{yd}"), Some(16));
        assert_eq!(fixed_size("(si)"), None);
        assert_eq!(alignment("a(nyy)"), 2);
        assert_eq!(alignment("mv"), 8);
    }

    #[test]
    fn matching() {
        assert!(matches("*", "a{sv}"));
        assert!(matches("a{?*}", "a{sv}"));
        assert!(matches("r", "(ii)"));
        assert!(!matches("r", "i"));
        assert!(!matches("?", "v"));
        assert!(matches("(i*)", "(ias)"));
        assert!(!matches("(i*)", "(iasy)"));
    }

    #[test]
    fn paths_and_signatures() {
        assert!(is_object_path("/"));
        assert!(is_object_path("/a/b_1"));
        assert!(!is_object_path("/a/"));
        assert!(!is_object_path("a"));
        assert!(!is_object_path("/a//b"));
        assert!(is_signature(""));
        assert!(is_signature("a{sv}(ii)"));
        assert!(!is_signature("mi"));
        assert!(!is_signature("a"));
    }
}
