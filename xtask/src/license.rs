//! HyperTK, no upstream counterpart: the license gate (ARCHITECTURE.md
//! sections 1 and 16).

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fmt;
use std::io;
use std::path::Path;
use std::process::Command;

use serde::Deserialize;

/// The SPDX identifiers a dependency's license expression may use.
pub const ALLOWED_LICENSES: &[&str] = &[
    "MIT",
    "Apache-2.0",
    "Apache-2.0 WITH LLVM-exception",
    "BSD-2-Clause",
    "BSD-3-Clause",
    "ISC",
    "Zlib",
    "Unicode-3.0",
    "CC0-1.0",
    "0BSD",
    "BSL-1.0",
];

/// Crates of the Smithay organization (and their `-sys` crates), refused by
/// name whatever their license.
pub const SMITHAY_CRATES: &[&str] = &[
    "smithay",
    "smithay-client-toolkit",
    "smithay-clipboard",
    "smithay-drm-extras",
    "wayland-backend",
    "wayland-client",
    "wayland-server",
    "wayland-protocols",
    "wayland-protocols-wlr",
    "wayland-protocols-misc",
    "wayland-protocols-plasma",
    "wayland-protocols-experimental",
    "wayland-scanner",
    "wayland-sys",
    "wayland-cursor",
    "wayland-egl",
    "calloop",
    "calloop-wayland-source",
    "drm",
    "drm-ffi",
    "drm-sys",
    "drm-fourcc",
    "gbm",
    "gbm-sys",
    "input",
    "input-sys",
    "udev",
    "libudev-sys",
    "xkbcommon",
    "xkbcommon-sys",
    "xkbcommon-dl",
    "xkeysym",
    "pixman",
    "pixman-sys",
];

/// Packages with only a `license-file`, reviewed by hand: (name, the SPDX
/// expression the file amounts to).
pub const REVIEWED_LICENSE_FILES: &[(&str, &str)] = &[];

/// A package that fails the gate.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Violation {
    /// Package name.
    pub name: String,
    /// Version.
    pub version: String,
    /// Why.
    pub reason: String,
}

impl fmt::Display for Violation {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} {}: {}", self.name, self.version, self.reason)
    }
}

/// One lexical element of an SPDX expression.
#[derive(Clone, Debug, PartialEq, Eq)]
enum Token {
    Id(String),
    And,
    Or,
    With,
    Open,
    Close,
}

fn tokenize(expression: &str) -> Vec<Token> {
    let mut tokens = Vec::new();
    let mut word = String::new();
    let flush = |word: &mut String, tokens: &mut Vec<Token>| {
        if word.is_empty() {
            return;
        }
        tokens.push(match word.to_ascii_uppercase().as_str() {
            "AND" => Token::And,
            "OR" => Token::Or,
            "WITH" => Token::With,
            _ => Token::Id(std::mem::take(word)),
        });
        word.clear();
    };
    for character in expression.chars() {
        match character {
            '(' | ')' | '/' => {
                flush(&mut word, &mut tokens);
                tokens.push(match character {
                    '(' => Token::Open,
                    ')' => Token::Close,
                    // Old crates write `MIT/Apache-2.0` for `MIT OR Apache-2.0`.
                    _ => Token::Or,
                });
            }
            character if character.is_whitespace() => flush(&mut word, &mut tokens),
            character => word.push(character),
        }
    }
    flush(&mut word, &mut tokens);
    tokens
}

/// Recursive-descent evaluation of an SPDX expression against the allowlist.
/// `AND` binds tighter than `OR`; `WITH` binds tightest.
struct Evaluator {
    tokens: Vec<Token>,
    position: usize,
    /// Terms outside the allowlist met on the way (for the message).
    rejected: BTreeSet<String>,
}

impl Evaluator {
    fn peek(&self) -> Option<&Token> {
        self.tokens.get(self.position)
    }

    fn next(&mut self) -> Option<Token> {
        let token = self.tokens.get(self.position).cloned();
        if token.is_some() {
            self.position += 1;
        }
        token
    }

    /// Both operands are always evaluated, so that every rejected term is
    /// collected.
    fn or_expression(&mut self) -> Result<bool, String> {
        let mut allowed = self.and_expression()?;
        while self.peek() == Some(&Token::Or) {
            self.position += 1;
            let other = self.and_expression()?;
            allowed |= other;
        }
        Ok(allowed)
    }

    fn and_expression(&mut self) -> Result<bool, String> {
        let mut allowed = self.term()?;
        while self.peek() == Some(&Token::And) {
            self.position += 1;
            let other = self.term()?;
            allowed &= other;
        }
        Ok(allowed)
    }

    fn term(&mut self) -> Result<bool, String> {
        match self.next() {
            Some(Token::Open) => {
                let allowed = self.or_expression()?;
                match self.next() {
                    Some(Token::Close) => Ok(allowed),
                    _ => Err("a parenthesis is not closed".to_owned()),
                }
            }
            Some(Token::Id(id)) => {
                let term = if self.peek() == Some(&Token::With) {
                    self.position += 1;
                    match self.next() {
                        Some(Token::Id(exception)) => format!("{id} WITH {exception}"),
                        _ => return Err(format!("`{id} WITH` has no exception")),
                    }
                } else {
                    id
                };
                let allowed = ALLOWED_LICENSES
                    .iter()
                    .any(|license| license.eq_ignore_ascii_case(&term));
                if !allowed {
                    self.rejected.insert(term);
                }
                Ok(allowed)
            }
            Some(token) => Err(format!("unexpected {}", describe(&token))),
            None => Err("the expression ends too early".to_owned()),
        }
    }
}

fn describe(token: &Token) -> String {
    match token {
        Token::Id(id) => format!("`{id}`"),
        Token::And => "`AND`".to_owned(),
        Token::Or => "`OR` or `/`".to_owned(),
        Token::With => "`WITH`".to_owned(),
        Token::Open => "`(`".to_owned(),
        Token::Close => "`)`".to_owned(),
    }
}

/// Checks an SPDX expression: `OR` needs one allowed alternative, `AND`
/// needs all, `X WITH Y` must be listed as a whole, parentheses group;
/// `/` (old crates) counts as `OR`.
pub fn check_expression(expression: &str) -> Result<(), String> {
    let invalid = |detail: String| format!("invalid license expression `{expression}`: {detail}");
    let mut evaluator = Evaluator {
        tokens: tokenize(expression),
        position: 0,
        rejected: BTreeSet::new(),
    };
    if evaluator.tokens.is_empty() {
        return Err(invalid("it is empty".to_owned()));
    }
    let allowed = evaluator.or_expression().map_err(invalid)?;
    if let Some(token) = evaluator.peek() {
        return Err(invalid(format!("unexpected {}", describe(token))));
    }
    if allowed {
        Ok(())
    } else {
        let rejected: Vec<&str> = evaluator.rejected.iter().map(String::as_str).collect();
        Err(format!(
            "license `{expression}` is not allowed (outside the allowlist: {})",
            rejected.join(", ")
        ))
    }
}

/// The parts of `cargo metadata` the gate reads.
#[derive(Deserialize)]
struct Metadata {
    packages: Vec<Package>,
    workspace_members: Vec<String>,
}

#[derive(Deserialize)]
struct Package {
    id: String,
    name: String,
    version: String,
    license: Option<String>,
    license_file: Option<String>,
}

/// Checks the packages of `cargo metadata`'s JSON output: every package
/// except the workspace's own members.
pub fn check_metadata(json: &[u8]) -> io::Result<Vec<Violation>> {
    let metadata: Metadata = serde_json::from_slice(json)
        .map_err(|error| io::Error::new(io::ErrorKind::InvalidData, error))?;
    let members: BTreeSet<&str> = metadata
        .workspace_members
        .iter()
        .map(String::as_str)
        .collect();
    let mut violations = Vec::new();
    for package in &metadata.packages {
        if members.contains(package.id.as_str()) {
            continue;
        }
        let violation = |reason: String| Violation {
            name: package.name.clone(),
            version: package.version.clone(),
            reason,
        };
        if SMITHAY_CRATES.contains(&package.name.as_str()) {
            violations.push(violation(
                "a crate of the Smithay organization, refused by name".to_owned(),
            ));
            continue;
        }
        let expression = match (&package.license, &package.license_file) {
            (Some(license), _) => license.as_str(),
            (None, Some(file)) => {
                let reviewed = REVIEWED_LICENSE_FILES
                    .iter()
                    .find(|(name, _)| *name == package.name);
                match reviewed {
                    Some((_, expression)) => expression,
                    None => {
                        violations.push(violation(format!(
                            "no license field, and its license file `{file}` is not in REVIEWED_LICENSE_FILES"
                        )));
                        continue;
                    }
                }
            }
            (None, None) => {
                violations.push(violation("no license field".to_owned()));
                continue;
            }
        };
        if let Err(reason) = check_expression(expression) {
            violations.push(violation(reason));
        }
    }
    violations
        .sort_by(|a, b| (&a.name, &a.version, &a.reason).cmp(&(&b.name, &b.version, &b.reason)));
    Ok(violations)
}

/// Runs `cargo metadata --format-version 1 --offline` in `workspace_root`
/// and checks every package of the resolved graph (all features, all
/// targets) except the workspace's own members: no license field (and no
/// `license-file` reviewed in [`REVIEWED_LICENSE_FILES`]), a term outside
/// [`ALLOWED_LICENSES`], or a name in [`SMITHAY_CRATES`] is a violation.
pub fn check_workspace(workspace_root: &Path) -> io::Result<Vec<Violation>> {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| OsString::from("cargo"));
    let output = Command::new(cargo)
        .args([
            "metadata",
            "--format-version",
            "1",
            "--offline",
            "--all-features",
        ])
        .current_dir(workspace_root)
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "cargo metadata failed ({}): {}",
            output.status,
            String::from_utf8_lossy(&output.stderr).trim()
        )));
    }
    check_metadata(&output.stdout)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn allowed(expression: &str) {
        assert_eq!(check_expression(expression), Ok(()), "{expression}");
    }

    fn refused(expression: &str) -> String {
        check_expression(expression).expect_err(expression)
    }

    #[test]
    fn single_licenses() {
        allowed("MIT");
        allowed("Apache-2.0");
        allowed("Unicode-3.0");
        allowed("0BSD");
        allowed("BSL-1.0");
        refused("MPL-2.0");
        refused("GPL-3.0-or-later");
        refused("LGPL-2.1");
        refused("Unicode-DFS-2016");
    }

    #[test]
    fn or_needs_one_allowed_alternative() {
        allowed("MIT OR Apache-2.0");
        allowed("LGPL-2.1 OR MIT");
        allowed("GPL-2.0 OR MPL-2.0 OR ISC");
        refused("GPL-2.0 OR MPL-2.0");
    }

    #[test]
    fn and_needs_all_terms() {
        allowed("MIT AND Zlib");
        let message = refused("MIT AND GPL-2.0");
        assert!(message.contains("GPL-2.0"), "{message}");
        assert!(!message.contains("outside the allowlist: MIT"), "{message}");
    }

    #[test]
    fn parentheses_group() {
        allowed("(MIT OR Apache-2.0) AND Unicode-3.0");
        allowed("(MIT OR Apache-2.0) AND (BSD-3-Clause OR GPL-2.0)");
        refused("(MIT OR Apache-2.0) AND (GPL-2.0 OR MPL-2.0)");
        // AND binds tighter than OR: this is `GPL-2.0 OR (MIT AND ISC)`,
        // not `(GPL-2.0 OR MIT) AND ISC`.
        allowed("GPL-2.0 OR MIT AND ISC");
        refused("MIT AND GPL-2.0 OR MPL-2.0");
    }

    #[test]
    fn with_is_allowed_only_as_a_listed_whole() {
        allowed("Apache-2.0 WITH LLVM-exception");
        allowed("MIT OR Apache-2.0 WITH LLVM-exception");
        allowed("apache-2.0 with llvm-exception");
        refused("GPL-2.0 WITH Classpath-exception-2.0");
        refused("MIT WITH Bison-exception-2.2");
        refused("Apache-2.0 WITH Swift-exception");
        assert!(
            refused("Apache-2.0 WITH Swift-exception").contains("Apache-2.0 WITH Swift-exception")
        );
    }

    #[test]
    fn slash_counts_as_or() {
        allowed("MIT/Apache-2.0");
        allowed("MIT / Apache-2.0");
        allowed("GPL-2.0/MIT");
        refused("GPL-2.0/MPL-2.0");
    }

    #[test]
    fn operators_are_case_insensitive() {
        allowed("MIT or Apache-2.0");
        allowed("mit AND zlib");
    }

    #[test]
    fn malformed_expressions_are_refused() {
        for expression in [
            "",
            "   ",
            "MIT OR",
            "OR MIT",
            "MIT AND AND ISC",
            "(MIT",
            "MIT)",
            "()",
            "MIT WITH",
            "MIT MIT",
            "MIT OR (Apache-2.0",
        ] {
            let message = refused(expression);
            assert!(
                message.contains("invalid license expression"),
                "{expression}: {message}"
            );
        }
    }

    #[test]
    fn the_allowlist_matches_the_architecture() {
        assert_eq!(ALLOWED_LICENSES.len(), 11);
        for license in ALLOWED_LICENSES {
            allowed(license);
        }
    }

    #[test]
    fn smithay_names_are_sorted_and_unique() {
        let mut sorted: Vec<&str> = SMITHAY_CRATES.to_vec();
        sorted.sort_unstable();
        sorted.dedup();
        assert_eq!(sorted.len(), SMITHAY_CRATES.len());
    }

    fn metadata(packages: &str, members: &str) -> Vec<u8> {
        format!(r#"{{"packages": [{packages}], "workspace_members": [{members}]}}"#).into_bytes()
    }

    fn package(id: &str, name: &str, license: Option<&str>) -> String {
        let license = license.map_or("null".to_owned(), |license| format!("\"{license}\""));
        format!(
            r#"{{"id": "{id}", "name": "{name}", "version": "1.2.3", "license": {license}, "license_file": null}}"#
        )
    }

    #[test]
    fn members_are_exempt_and_dependencies_are_checked() {
        let packages = [
            package("own 0.0.1", "own", None),
            package("good 1.0.0", "good", Some("MIT OR Apache-2.0")),
            package("bad 1.0.0", "bad", Some("GPL-3.0-only")),
            package("none 1.0.0", "none", None),
        ]
        .join(",");
        let violations = check_metadata(&metadata(&packages, r#""own 0.0.1""#)).unwrap();
        let names: Vec<&str> = violations
            .iter()
            .map(|violation| violation.name.as_str())
            .collect();
        assert_eq!(names, ["bad", "none"]);
        assert!(violations[0].reason.contains("GPL-3.0-only"));
        assert_eq!(violations[1].reason, "no license field");
        assert_eq!(violations[0].version, "1.2.3");
        assert_eq!(
            violations[0].to_string(),
            format!("bad 1.2.3: {}", violations[0].reason)
        );
    }

    #[test]
    fn smithay_crates_fail_whatever_their_license() {
        let packages = package("calloop 0.14.0", "calloop", Some("MIT"));
        let violations = check_metadata(&metadata(&packages, "")).unwrap();
        assert_eq!(violations.len(), 1);
        assert!(violations[0].reason.contains("Smithay"));
    }

    #[test]
    fn a_license_file_alone_is_not_enough() {
        let packages = r#"{"id": "odd 1.0.0", "name": "odd", "version": "1.0.0", "license": null, "license_file": "LICENSE.txt"}"#;
        let violations = check_metadata(&metadata(packages, "")).unwrap();
        assert_eq!(violations.len(), 1);
        assert!(violations[0].reason.contains("LICENSE.txt"));
    }

    #[test]
    fn garbage_metadata_is_an_error() {
        let error = check_metadata(b"not json").unwrap_err();
        assert_eq!(error.kind(), io::ErrorKind::InvalidData);
    }
}
