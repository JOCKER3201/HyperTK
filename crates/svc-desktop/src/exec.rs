//! HyperTK, no upstream counterpart: the `Exec` key (Desktop Entry
//! Specification 1.5, "The Exec key").

use std::ffi::OsString;
use std::fmt;
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::path::{Path, PathBuf};

/// Why an `Exec` value is not usable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExecError {
    /// No program.
    Empty,
    /// A quote that does not close.
    UnterminatedQuote,
    /// A field code inside a quoted argument, or a field code that is not
    /// alone in its argument where the specification requires it (`%F`, `%U`).
    MisplacedFieldCode(char),
    /// `%` followed by a character that is no field code.
    UnknownFieldCode(char),
    /// The entry or action has no `Exec`.
    Missing,
}

impl fmt::Display for ExecError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ExecError::Empty => write!(f, "empty Exec"),
            ExecError::UnterminatedQuote => write!(f, "unterminated quote in Exec"),
            ExecError::MisplacedFieldCode(c) => write!(f, "misplaced field code %{c}"),
            ExecError::UnknownFieldCode(c) => write!(f, "unknown field code %{c}"),
            ExecError::Missing => write!(f, "no Exec"),
        }
    }
}

impl std::error::Error for ExecError {}

/// A field code.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum FieldCode {
    /// `%f`
    File,
    /// `%F`
    Files,
    /// `%u`
    Url,
    /// `%U`
    Urls,
    /// `%i`: `--icon ICON` when the entry has an icon.
    Icon,
    /// `%c`: the localised name.
    Name,
    /// `%k`: the desktop file's path.
    Location,
}

/// One argument of a parsed `Exec`: literal text, or text with field codes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExecArg {
    /// Text without field codes (`%%` already reduced to `%`).
    Literal(String),
    /// An argument that is exactly one field code.
    Field(FieldCode),
    /// Text with embedded `%f`/`%u`/`%c`/`%k` (`--file=%f`).
    Template(Vec<ExecPiece>),
}

/// A piece of [`ExecArg::Template`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExecPiece {
    Text(String),
    Field(FieldCode),
}

/// What a launch substitutes for the field codes.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ExecContext {
    pub files: Vec<PathBuf>,
    pub urls: Vec<String>,
    pub icon: Option<String>,
    pub name: Option<String>,
    pub location: Option<PathBuf>,
}

/// A parsed `Exec` value: arguments split by the specification's quoting
/// rules (double quotes; inside them `\"` `` \` `` `\$` `\\` escape),
/// deprecated codes (`%d %D %n %N %v %m`) removed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ExecLine {
    pub args: Vec<ExecArg>,
}

impl ExecLine {
    /// Parses an `Exec` value that has already had the string escapes of the
    /// key file resolved (as [`crate::DesktopEntry::exec`] holds it).
    pub fn parse(exec: &str) -> Result<ExecLine, ExecError> {
        let mut args = Vec::new();
        let mut chars = exec.chars().peekable();
        loop {
            while chars.next_if(|c| matches!(c, ' ' | '\t')).is_some() {}
            if chars.peek().is_none() {
                break;
            }
            if let Some(arg) = parse_argument(&mut chars)? {
                args.push(arg);
            }
        }
        if args.is_empty() {
            return Err(ExecError::Empty);
        }
        Ok(ExecLine { args })
    }

    /// The command lines to run: one, or one per file/URL when the line has
    /// `%f`/`%u` and several are given (the specification's "multiple
    /// instances"). Files given to a URL code become `file://` URLs
    /// (percent-encoded); URLs given to a file code: `file://` URLs become
    /// paths, other URLs are dropped.
    pub fn expand(&self, context: &ExecContext) -> Vec<Vec<String>> {
        let uses = |wanted: &[FieldCode]| self.codes().any(|code| wanted.contains(&code));
        let wants_file = uses(&[FieldCode::File]);
        let wants_url = uses(&[FieldCode::Url]);
        // One command line per target for `%f` and `%u`; the targets a code
        // cannot take (a web URL for `%f`) are left out.
        let targets: Vec<Target> = if wants_file || wants_url {
            let all = context
                .files
                .iter()
                .cloned()
                .map(Target::File)
                .chain(context.urls.iter().cloned().map(Target::Url));
            all.filter(|target| wants_url || target.as_path().is_some())
                .collect()
        } else {
            Vec::new()
        };
        if targets.is_empty() {
            vec![self.expand_one(context, None)]
        } else {
            targets
                .iter()
                .map(|target| self.expand_one(context, Some(target)))
                .collect()
        }
    }

    /// Whether the line takes files or URLs at all (has `%f %F %u %U`).
    pub fn accepts_targets(&self) -> bool {
        self.codes().any(|code| {
            matches!(
                code,
                FieldCode::File | FieldCode::Files | FieldCode::Url | FieldCode::Urls
            )
        })
    }

    /// Every field code of the line, in order.
    fn codes(&self) -> impl Iterator<Item = FieldCode> + '_ {
        self.args.iter().flat_map(|arg| -> Vec<FieldCode> {
            match arg {
                ExecArg::Literal(_) => Vec::new(),
                ExecArg::Field(code) => vec![*code],
                ExecArg::Template(pieces) => pieces
                    .iter()
                    .filter_map(|piece| match piece {
                        ExecPiece::Field(code) => Some(*code),
                        ExecPiece::Text(_) => None,
                    })
                    .collect(),
            }
        })
    }

    /// One command line for `target` (`None`: no target for `%f`/`%u`).
    fn expand_one(&self, context: &ExecContext, target: Option<&Target>) -> Vec<String> {
        let mut line = Vec::new();
        for arg in &self.args {
            match arg {
                ExecArg::Literal(text) => line.push(text.clone()),
                ExecArg::Field(code) => match code {
                    FieldCode::Files => line.extend(
                        all_targets(context).filter_map(|target| target.as_path().map(path_text)),
                    ),
                    FieldCode::Urls => {
                        line.extend(all_targets(context).map(|target| target.as_url()))
                    }
                    FieldCode::Icon => {
                        if let Some(icon) = context.icon.as_deref().filter(|icon| !icon.is_empty())
                        {
                            line.push("--icon".to_owned());
                            line.push(icon.to_owned());
                        }
                    }
                    other => line.extend(single_value(*other, context, target)),
                },
                ExecArg::Template(pieces) => {
                    let mut text = String::new();
                    for piece in pieces {
                        match piece {
                            ExecPiece::Text(literal) => text.push_str(literal),
                            ExecPiece::Field(code) => {
                                text.push_str(
                                    &single_value(*code, context, target).unwrap_or_default(),
                                );
                            }
                        }
                    }
                    line.push(text);
                }
            }
        }
        line
    }
}

/// A file or URL a launch opens.
enum Target {
    File(PathBuf),
    Url(String),
}

impl Target {
    /// The target as a path: files as they are, `file://` URLs decoded,
    /// other URLs `None`.
    fn as_path(&self) -> Option<PathBuf> {
        match self {
            Target::File(path) => Some(path.clone()),
            Target::Url(url) => url_to_path(url),
        }
    }

    /// The target as a URL: files as `file://` URLs.
    fn as_url(&self) -> String {
        match self {
            Target::File(path) => path_to_url(path),
            Target::Url(url) => url.clone(),
        }
    }
}

fn all_targets(context: &ExecContext) -> impl Iterator<Item = Target> + '_ {
    context
        .files
        .iter()
        .cloned()
        .map(Target::File)
        .chain(context.urls.iter().cloned().map(Target::Url))
}

fn path_text(path: PathBuf) -> String {
    path.to_string_lossy().into_owned()
}

/// What a single-valued code stands for (`None`: nothing, the argument that
/// is exactly this code disappears).
fn single_value(code: FieldCode, context: &ExecContext, target: Option<&Target>) -> Option<String> {
    match code {
        FieldCode::File => target.and_then(Target::as_path).map(path_text),
        FieldCode::Url => target.map(Target::as_url),
        FieldCode::Name => context.name.clone(),
        FieldCode::Location => context.location.clone().map(path_text),
        // The plural codes and `%i` are arguments of their own.
        FieldCode::Files | FieldCode::Urls | FieldCode::Icon => None,
    }
}

/// `file://` and the absolute path with everything but RFC 3986's unreserved
/// characters and `/` percent-encoded.
pub(crate) fn path_to_url(path: &Path) -> String {
    let mut url = String::from("file://");
    for &byte in path.as_os_str().as_bytes() {
        if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'.' | b'_' | b'~' | b'/') {
            url.push(char::from(byte));
        } else {
            url.push_str(&format!("%{byte:02X}"));
        }
    }
    url
}

/// The path of a `file://` URL (empty or `localhost` authority), decoded;
/// `None` for every other URL.
pub(crate) fn url_to_path(url: &str) -> Option<PathBuf> {
    let scheme = url.get(..7)?;
    if !scheme.eq_ignore_ascii_case("file://") {
        return None;
    }
    let rest = &url[7..];
    let path = match rest.find('/') {
        Some(0) => rest,
        Some(at) if rest[..at].eq_ignore_ascii_case("localhost") => &rest[at..],
        _ => return None,
    };
    // A query or fragment is not part of the path.
    let path = path.split(['?', '#']).next().unwrap_or(path);
    let bytes = path.as_bytes();
    let mut decoded = Vec::with_capacity(bytes.len());
    let mut at = 0;
    while at < bytes.len() {
        let hex = |byte: u8| char::from(byte).to_digit(16);
        match (
            bytes[at],
            bytes.get(at + 1).copied().and_then(hex),
            bytes.get(at + 2).copied().and_then(hex),
        ) {
            (b'%', Some(high), Some(low)) => {
                // Both digits are below 16, so this fits a byte.
                decoded.push((high * 16 + low) as u8);
                at += 3;
            }
            (byte, _, _) => {
                decoded.push(byte);
                at += 1;
            }
        }
    }
    Some(PathBuf::from(OsString::from_vec(decoded)))
}

/// A quote state of [`parse_argument`].
struct ArgumentBuilder {
    pieces: Vec<ExecPiece>,
    text: String,
    /// A quoted part was seen: an empty argument still counts.
    quoted: bool,
}

impl ArgumentBuilder {
    fn field(&mut self, code: FieldCode) {
        if !self.text.is_empty() {
            self.pieces
                .push(ExecPiece::Text(std::mem::take(&mut self.text)));
        }
        self.pieces.push(ExecPiece::Field(code));
    }

    fn finish(mut self) -> Result<Option<ExecArg>, ExecError> {
        if !self.text.is_empty() {
            self.pieces
                .push(ExecPiece::Text(std::mem::take(&mut self.text)));
        }
        let arg = match self.pieces.as_mut_slice() {
            [] => return Ok(self.quoted.then(|| ExecArg::Literal(String::new()))),
            [ExecPiece::Text(text)] => ExecArg::Literal(std::mem::take(text)),
            [ExecPiece::Field(code)] => ExecArg::Field(*code),
            pieces => {
                if let Some(code) = pieces.iter().find_map(|piece| match piece {
                    ExecPiece::Field(
                        code @ (FieldCode::Files | FieldCode::Urls | FieldCode::Icon),
                    ) => Some(*code),
                    _ => None,
                }) {
                    return Err(ExecError::MisplacedFieldCode(code_char(code)));
                }
                ExecArg::Template(std::mem::take(&mut self.pieces))
            }
        };
        Ok(Some(arg))
    }
}

/// The character after `%` of a field code.
fn code_char(code: FieldCode) -> char {
    match code {
        FieldCode::File => 'f',
        FieldCode::Files => 'F',
        FieldCode::Url => 'u',
        FieldCode::Urls => 'U',
        FieldCode::Icon => 'i',
        FieldCode::Name => 'c',
        FieldCode::Location => 'k',
    }
}

/// The field code `%c` names.
fn field_code(c: char) -> Option<FieldCode> {
    Some(match c {
        'f' => FieldCode::File,
        'F' => FieldCode::Files,
        'u' => FieldCode::Url,
        'U' => FieldCode::Urls,
        'i' => FieldCode::Icon,
        'c' => FieldCode::Name,
        'k' => FieldCode::Location,
        _ => return None,
    })
}

/// Reads one argument (up to an unquoted space); `None` when it was only
/// deprecated field codes.
fn parse_argument(
    chars: &mut std::iter::Peekable<std::str::Chars<'_>>,
) -> Result<Option<ExecArg>, ExecError> {
    let mut arg = ArgumentBuilder {
        pieces: Vec::new(),
        text: String::new(),
        quoted: false,
    };
    while let Some(c) = chars.next_if(|c| !matches!(c, ' ' | '\t')) {
        match c {
            '"' => {
                arg.quoted = true;
                loop {
                    match chars.next() {
                        None => return Err(ExecError::UnterminatedQuote),
                        Some('"') => break,
                        Some('\\') => match chars.peek().copied() {
                            Some(escaped @ ('"' | '`' | '$' | '\\')) => {
                                chars.next();
                                arg.text.push(escaped);
                            }
                            _ => arg.text.push('\\'),
                        },
                        Some('%') => match chars.next() {
                            Some('%') => arg.text.push('%'),
                            Some(code) if field_code(code).is_some() => {
                                return Err(ExecError::MisplacedFieldCode(code));
                            }
                            Some(code) if DEPRECATED_CODES.contains(&code) => {}
                            Some(code) => return Err(ExecError::UnknownFieldCode(code)),
                            // `%` before the closing quote's end of input.
                            None => return Err(ExecError::UnterminatedQuote),
                        },
                        Some(other) => arg.text.push(other),
                    }
                }
            }
            '%' => match chars.next() {
                Some('%') => arg.text.push('%'),
                Some(code) => match field_code(code) {
                    Some(field) => arg.field(field),
                    None if DEPRECATED_CODES.contains(&code) => {}
                    None => return Err(ExecError::UnknownFieldCode(code)),
                },
                // A `%` at the very end names no code at all; it is reported
                // as `%` itself (`%%` is the literal percent sign).
                None => return Err(ExecError::UnknownFieldCode('%')),
            },
            other => arg.text.push(other),
        }
    }
    arg.finish()
}

/// The codes the specification deprecated: removed from the command line.
const DEPRECATED_CODES: [char; 6] = ['d', 'D', 'n', 'N', 'v', 'm'];
