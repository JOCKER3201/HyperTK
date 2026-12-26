//! HyperTK, no upstream counterpart: desktop entry files, written from the
//! Desktop Entry Specification 1.5.

use std::collections::BTreeMap;
use std::fmt;
use std::path::{Path, PathBuf};

use crate::exec::{ExecError, ExecLine};
use crate::locale::Locale;

/// Why a desktop file could not be parsed.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ParseError {
    /// A line that is not a group header, a `key=value`, a comment or empty
    /// (1-based line number).
    Syntax { line: usize },
    /// A key before the first group header.
    KeyOutsideGroup { line: usize },
    /// No `[Desktop Entry]` group (or it is not the first group).
    MissingMainGroup,
    /// A required key is missing (`Type`, `Name`; `Exec` for an application
    /// without `DBusActivatable=true`; `URL` for a link).
    MissingKey(&'static str),
    /// Not UTF-8.
    Encoding,
}

impl fmt::Display for ParseError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            ParseError::Syntax { line } => write!(f, "line {line}: not a desktop entry line"),
            ParseError::KeyOutsideGroup { line } => write!(f, "line {line}: key before any group"),
            ParseError::MissingMainGroup => write!(f, "no [Desktop Entry] group"),
            ParseError::MissingKey(key) => write!(f, "missing key {key}"),
            ParseError::Encoding => write!(f, "not UTF-8"),
        }
    }
}

impl std::error::Error for ParseError {}

/// The raw groups and keys of a desktop file (key file syntax): values as
/// written, escapes not yet resolved. A repeated key keeps its first value
/// (the specification forbids repeats); a repeated group merges.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct KeyFile {
    /// Groups in file order, each with its keys (`Name[de]` as written).
    pub groups: Vec<(String, BTreeMap<String, String>)>,
}

impl KeyFile {
    /// Parses the text.
    pub fn parse(text: &str) -> Result<KeyFile, ParseError> {
        let text = text.strip_prefix('\u{feff}').unwrap_or(text);
        let mut file = KeyFile::default();
        // The index in `groups` of the group the next key belongs to.
        let mut current: Option<usize> = None;
        for (index, line) in text.split('\n').enumerate() {
            let number = index + 1;
            // Leading and trailing white space (and a carriage return) around
            // a line says nothing; a trailing space of a value is `\s`.
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if let Some(header) = line.strip_prefix('[') {
                let name = header
                    .strip_suffix(']')
                    .filter(|name| !name.is_empty() && !name.contains(['[', ']']))
                    .ok_or(ParseError::Syntax { line: number })?;
                let position = match file.groups.iter().position(|(group, _)| group == name) {
                    Some(position) => position,
                    None => {
                        file.groups.push((name.to_owned(), BTreeMap::new()));
                        file.groups.len() - 1
                    }
                };
                current = Some(position);
                continue;
            }
            let (key, value) = line
                .split_once('=')
                .ok_or(ParseError::Syntax { line: number })?;
            let key = key.trim();
            if !valid_key(key) {
                return Err(ParseError::Syntax { line: number });
            }
            let position = current.ok_or(ParseError::KeyOutsideGroup { line: number })?;
            file.groups[position]
                .1
                .entry(key.to_owned())
                .or_insert_with(|| value.trim_start().to_owned());
        }
        match file.groups.first() {
            Some((name, _)) if name == MAIN_GROUP => Ok(file),
            _ => Err(ParseError::MissingMainGroup),
        }
    }
    /// A raw value.
    pub fn raw(&self, group: &str, key: &str) -> Option<&str> {
        self.groups
            .iter()
            .find(|(name, _)| name == group)
            .and_then(|(_, keys)| keys.get(key))
            .map(String::as_str)
    }
    /// A `string`/`localestring` value with escapes resolved (`\s` `\n`
    /// `\t` `\r` `\\`; an unknown escape keeps both characters).
    pub fn string(&self, group: &str, key: &str) -> Option<String> {
        self.raw(group, key).map(unescape)
    }
    /// The best localised value: `key[candidate]` for each of the locale's
    /// candidates, then `key`.
    pub fn locale_string(&self, group: &str, key: &str, locale: Option<&Locale>) -> Option<String> {
        self.localised_raw(group, key, locale).map(unescape)
    }
    /// A list of strings (`;` separated, `\;` an escaped separator, a
    /// trailing `;` optional, empty items dropped), escapes resolved.
    pub fn string_list(&self, group: &str, key: &str) -> Option<Vec<String>> {
        self.raw(group, key).map(split_list)
    }
    /// A localised list (`Keywords[de]`).
    pub fn locale_string_list(
        &self,
        group: &str,
        key: &str,
        locale: Option<&Locale>,
    ) -> Option<Vec<String>> {
        self.localised_raw(group, key, locale).map(split_list)
    }
    /// `true`/`false` (anything else is `None`).
    pub fn boolean(&self, group: &str, key: &str) -> Option<bool> {
        match self.raw(group, key)? {
            "true" => Some(true),
            "false" => Some(false),
            _ => None,
        }
    }

    /// The raw value of the best localised key.
    fn localised_raw(&self, group: &str, key: &str, locale: Option<&Locale>) -> Option<&str> {
        locale
            .into_iter()
            .flat_map(Locale::candidates)
            .find_map(|candidate| self.raw(group, &format!("{key}[{candidate}]")))
            .or_else(|| self.raw(group, key))
    }
}

/// The group every desktop file starts with.
const MAIN_GROUP: &str = "Desktop Entry";

/// `[A-Za-z0-9-]+` with an optional `[locale]` suffix.
fn valid_key(key: &str) -> bool {
    let (name, locale) = match key.split_once('[') {
        Some((name, rest)) => match rest.strip_suffix(']') {
            Some(locale) => (name, Some(locale)),
            None => return false,
        },
        None => (key, None),
    };
    !name.is_empty()
        && name
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
        && locale.is_none_or(|locale| {
            !locale.is_empty()
                && !locale.contains(['[', ']'])
                && !locale.contains(char::is_whitespace)
        })
}

/// The escape `\c` stands for, when the specification defines one.
fn escape(c: char) -> Option<char> {
    match c {
        's' => Some(' '),
        'n' => Some('\n'),
        't' => Some('\t'),
        'r' => Some('\r'),
        '\\' => Some('\\'),
        _ => None,
    }
}

/// Resolves `\s \n \t \r \\`; an unknown escape keeps both characters.
fn unescape(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some(next) => match escape(next) {
                Some(resolved) => out.push(resolved),
                None => {
                    out.push('\\');
                    out.push(next);
                }
            },
            None => out.push('\\'),
        }
    }
    out
}

/// Splits a list on unescaped `;`; `\;` is a literal `;`, the other escapes
/// are resolved as in [`unescape`], empty items are dropped.
fn split_list(raw: &str) -> Vec<String> {
    let mut items = Vec::new();
    let mut item = String::new();
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        match c {
            ';' => {
                if !item.is_empty() {
                    items.push(std::mem::take(&mut item));
                }
            }
            '\\' => match chars.next() {
                Some(';') => item.push(';'),
                Some(next) => match escape(next) {
                    Some(resolved) => item.push(resolved),
                    None => {
                        item.push('\\');
                        item.push(next);
                    }
                },
                None => item.push('\\'),
            },
            _ => item.push(c),
        }
    }
    if !item.is_empty() {
        items.push(item);
    }
    items
}

/// `Type`.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub enum EntryKind {
    Application,
    Link,
    Directory,
    /// Another type (kept, never shown).
    Other(String),
}

/// One `[Desktop Action NAME]` listed in `Actions`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopAction {
    /// The action's identifier (`new-window`).
    pub id: String,
    /// Localised `Name`.
    pub name: String,
    /// Localised `Icon`.
    pub icon: Option<String>,
    /// `Exec`, unescaped string; `None` for a D-Bus activatable app's action.
    pub exec: Option<String>,
}

/// A parsed desktop entry, localised for one locale. `Send + Sync`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DesktopEntry {
    /// The desktop file id (`org.gnome.Nautilus.desktop`, `kde-konsole.desktop`).
    pub id: String,
    /// The file it came from.
    pub path: PathBuf,
    pub kind: EntryKind,
    /// Localised `Name`.
    pub name: String,
    /// Localised `GenericName`.
    pub generic_name: Option<String>,
    /// Localised `Comment`.
    pub comment: Option<String>,
    /// Localised `Icon`: a theme icon name or an absolute path.
    pub icon: Option<String>,
    pub no_display: bool,
    pub hidden: bool,
    pub only_show_in: Vec<String>,
    pub not_show_in: Vec<String>,
    pub dbus_activatable: bool,
    pub try_exec: Option<String>,
    /// `Exec`, unescaped as a string (field codes and quoting still in it);
    /// `None` for an entry that has none (a D-Bus activatable application,
    /// or one that only gives windows their icon): launching it fails with
    /// [`ExecError::Missing`].
    pub exec: Option<String>,
    /// `Path`: the working directory.
    pub working_dir: Option<PathBuf>,
    pub terminal: bool,
    /// Listed actions that have a group, in `Actions` order.
    pub actions: Vec<DesktopAction>,
    pub mime_types: Vec<String>,
    pub categories: Vec<String>,
    pub implements: Vec<String>,
    /// Localised `Keywords`.
    pub keywords: Vec<String>,
    pub startup_notify: Option<bool>,
    pub startup_wm_class: Option<String>,
    /// `URL` of a link.
    pub url: Option<String>,
    pub prefers_non_default_gpu: bool,
    pub single_main_window: bool,
    /// Every key of the main group, raw (for `X-` keys).
    pub raw: BTreeMap<String, String>,
}

impl DesktopEntry {
    /// Parses a desktop file's text with its id and path, localised for `locale`.
    pub fn parse(
        text: &str,
        id: &str,
        path: &Path,
        locale: Option<&Locale>,
    ) -> Result<DesktopEntry, ParseError> {
        let file = KeyFile::parse(text)?;
        let group = MAIN_GROUP;
        let kind = match file
            .string(group, "Type")
            .ok_or(ParseError::MissingKey("Type"))?
            .as_str()
        {
            "Application" => EntryKind::Application,
            "Link" => EntryKind::Link,
            "Directory" => EntryKind::Directory,
            other => EntryKind::Other(other.to_owned()),
        };
        if file.raw(group, "Name").is_none() {
            return Err(ParseError::MissingKey("Name"));
        }
        let name = file
            .locale_string(group, "Name", locale)
            .ok_or(ParseError::MissingKey("Name"))?;
        let flag = |key: &str| file.boolean(group, key).unwrap_or(false);
        let list = |key: &str| file.string_list(group, key).unwrap_or_default();
        let dbus_activatable = flag("DBusActivatable");
        let exec = file.string(group, "Exec");
        let url = file.string(group, "URL");
        // An `Application` without `Exec` is kept: the specification
        // requires `Exec` unless `DBusActivatable=true`, but
        // desktop-file-validate accepts such entries and they are common
        // in the wild, usually with `NoDisplay=true`, to give windows of
        // that class their icon and name. `exec` stays `None`, and
        // launching the entry fails with `ExecError::Missing`.
        if kind == EntryKind::Link && url.is_none() {
            return Err(ParseError::MissingKey("URL"));
        }
        let mut actions = Vec::new();
        for id in list("Actions") {
            let action_group = format!("Desktop Action {id}");
            match file.locale_string(&action_group, "Name", locale) {
                Some(name) => actions.push(DesktopAction {
                    icon: file.locale_string(&action_group, "Icon", locale),
                    exec: file.string(&action_group, "Exec"),
                    id,
                    name,
                }),
                None => log::debug!(
                    "{}: action {id} has no [{action_group}] group with a Name",
                    path.display()
                ),
            }
        }
        Ok(DesktopEntry {
            id: id.to_owned(),
            path: path.to_owned(),
            kind,
            name,
            generic_name: file.locale_string(group, "GenericName", locale),
            comment: file.locale_string(group, "Comment", locale),
            icon: file.locale_string(group, "Icon", locale),
            no_display: flag("NoDisplay"),
            hidden: flag("Hidden"),
            only_show_in: list("OnlyShowIn"),
            not_show_in: list("NotShowIn"),
            dbus_activatable,
            try_exec: file.string(group, "TryExec"),
            exec,
            working_dir: file.string(group, "Path").map(PathBuf::from),
            terminal: flag("Terminal"),
            actions,
            mime_types: list("MimeType"),
            categories: list("Categories"),
            implements: list("Implements"),
            keywords: file
                .locale_string_list(group, "Keywords", locale)
                .unwrap_or_default(),
            startup_notify: file.boolean(group, "StartupNotify"),
            startup_wm_class: file.string(group, "StartupWMClass"),
            url,
            prefers_non_default_gpu: flag("PrefersNonDefaultGPU"),
            single_main_window: flag("SingleMainWindow"),
            raw: file
                .groups
                .first()
                .map(|(_, keys)| keys.clone())
                .unwrap_or_default(),
        })
    }

    /// Reads and parses a file; `Err` carries the I/O or parse error as text.
    pub fn load(path: &Path, id: &str, locale: Option<&Locale>) -> std::io::Result<DesktopEntry> {
        let bytes = std::fs::read(path)?;
        let text = String::from_utf8(bytes).map_err(|_| {
            std::io::Error::new(std::io::ErrorKind::InvalidData, ParseError::Encoding)
        })?;
        DesktopEntry::parse(&text, id, path, locale)
            .map_err(|error| std::io::Error::new(std::io::ErrorKind::InvalidData, error))
    }

    /// Whether a menu shows it in that desktop (`XDG_CURRENT_DESKTOP`'s names,
    /// compared case-sensitively): an application or link, not `Hidden`, not
    /// `NoDisplay`, `OnlyShowIn` (when present) naming one of `desktops`,
    /// `NotShowIn` naming none of them. `TryExec` is not checked here.
    pub fn should_show(&self, desktops: &[String]) -> bool {
        if !matches!(self.kind, EntryKind::Application | EntryKind::Link)
            || self.hidden
            || self.no_display
        {
            return false;
        }
        let names_one = |names: &[String]| names.iter().any(|name| desktops.contains(name));
        (self.only_show_in.is_empty() || names_one(&self.only_show_in))
            && !names_one(&self.not_show_in)
    }

    /// Whether `TryExec` (when present) names an executable file: an
    /// absolute path, or a name found in `path_env` (a `PATH` value).
    pub fn try_exec_ok(&self, path_env: Option<&std::ffi::OsStr>) -> bool {
        match self.try_exec.as_deref() {
            None => true,
            Some(program) => crate::files::find_program_in(program, path_env).is_some(),
        }
    }

    /// The parsed `Exec` of the entry or of one of its actions.
    pub fn exec_line(&self, action: Option<&str>) -> Result<ExecLine, ExecError> {
        let exec = match action {
            None => self.exec.as_deref(),
            Some(id) => self.action(id).and_then(|action| action.exec.as_deref()),
        };
        ExecLine::parse(exec.ok_or(ExecError::Missing)?)
    }

    /// An action by id.
    pub fn action(&self, id: &str) -> Option<&DesktopAction> {
        self.actions.iter().find(|action| action.id == id)
    }
}

/// The desktop file id of `path` under an `applications` directory: the
/// path relative to it with `/` replaced by `-`
/// (`<dir>/kde/konsole.desktop` is `kde-konsole.desktop`); `None` when
/// `path` is not under `dir` or does not end in `.desktop`.
pub fn desktop_file_id(dir: &Path, path: &Path) -> Option<String> {
    let relative = path.strip_prefix(dir).ok()?;
    let name = relative.file_name()?.to_str()?;
    if !name.ends_with(".desktop") {
        return None;
    }
    let mut parts = Vec::new();
    for component in relative.components() {
        match component {
            std::path::Component::Normal(part) => parts.push(part.to_str()?),
            _ => return None,
        }
    }
    Some(parts.join("-"))
}
