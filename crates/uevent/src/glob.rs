// Clean-room libudev replacement: shell-style pattern matching used by the
// enumerator's sysname, sysattr and property matches (POSIX fnmatch without
// flags). No upstream file is translated.

//! Shell-style wildcard matching: `*`, `?`, `[...]` (with `!` or `^`
//! negation and `a-z` ranges) and `\` escapes.

/// Whether `text` matches the shell-style `pattern`.
pub fn fnmatch(pattern: &str, text: &str) -> bool {
    let p = pattern.as_bytes();
    let t = text.as_bytes();
    let (mut pi, mut ti) = (0usize, 0usize);
    // Pattern index after the last `*` and the text index it is trying.
    let mut star: Option<(usize, usize)> = None;

    while ti < t.len() {
        let mut advanced = false;
        if pi < p.len() {
            match p[pi] {
                b'*' => {
                    star = Some((pi + 1, ti));
                    pi += 1;
                    continue;
                }
                b'?' => {
                    pi += 1;
                    ti += 1;
                    advanced = true;
                }
                b'[' => match class_match(&p[pi..], t[ti]) {
                    Some((true, len)) => {
                        pi += len;
                        ti += 1;
                        advanced = true;
                    }
                    Some((false, _)) => {}
                    None => {
                        // An unterminated class is a literal `[`.
                        if t[ti] == b'[' {
                            pi += 1;
                            ti += 1;
                            advanced = true;
                        }
                    }
                },
                b'\\' if pi + 1 < p.len() => {
                    if p[pi + 1] == t[ti] {
                        pi += 2;
                        ti += 1;
                        advanced = true;
                    }
                }
                c => {
                    if c == t[ti] {
                        pi += 1;
                        ti += 1;
                        advanced = true;
                    }
                }
            }
        }
        if advanced {
            continue;
        }
        match star {
            Some((sp, st)) => {
                pi = sp;
                ti = st + 1;
                star = Some((sp, st + 1));
            }
            None => return false,
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

/// Matches `c` against the bracket expression at the start of `p`. Returns
/// whether it matched and the length of the expression, or `None` when the
/// expression is not terminated.
fn class_match(p: &[u8], c: u8) -> Option<(bool, usize)> {
    let mut i = 1;
    let negate = matches!(p.get(1), Some(b'!') | Some(b'^'));
    if negate {
        i += 1;
    }
    let mut matched = false;
    let mut first = true;
    loop {
        let mut ch = *p.get(i)?;
        if ch == b']' && !first {
            break;
        }
        first = false;
        if ch == b'\\' {
            i += 1;
            ch = *p.get(i)?;
        }
        if p.get(i + 1) == Some(&b'-') && p.get(i + 2).is_some_and(|&x| x != b']') {
            let hi = p[i + 2];
            if ch <= c && c <= hi {
                matched = true;
            }
            i += 3;
        } else {
            if ch == c {
                matched = true;
            }
            i += 1;
        }
    }
    Some((matched != negate, i + 1))
}

#[cfg(test)]
mod tests {
    use super::fnmatch;

    #[test]
    fn glob_literals_and_wildcards() {
        assert!(fnmatch("card0", "card0"));
        assert!(!fnmatch("card0", "card1"));
        assert!(fnmatch("card[0-9]*", "card0"));
        assert!(fnmatch("card[0-9]*", "card12"));
        assert!(!fnmatch("card[0-9]*", "cardX"));
        assert!(!fnmatch("card[0-9]*", "renderD128"));
        assert!(fnmatch("*", ""));
        assert!(fnmatch("a*b*c", "aXXbYYc"));
        assert!(!fnmatch("a*b*c", "aXXbYY"));
        assert!(fnmatch("event?", "event3"));
        assert!(!fnmatch("event?", "event"));
        assert!(fnmatch("[!a]x", "bx"));
        assert!(!fnmatch("[!a]x", "ax"));
        assert!(fnmatch("[^a]x", "bx"));
        assert!(fnmatch("[]]", "]"));
        assert!(fnmatch("\\*", "*"));
        assert!(!fnmatch("\\*", "a"));
        assert!(fnmatch("[ab", "[ab"));
        assert!(fnmatch("*.txt", "a.b.txt"));
    }
}
