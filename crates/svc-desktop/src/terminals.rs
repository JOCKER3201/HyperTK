//! HyperTK, no upstream counterpart: the terminal for `Terminal=true`
//! entries, from `xdg-terminals.list` as xdg-terminal-exec (MIT) documents
//! it, with the same reading as hyper-shell-logic's `dock::default_apps`.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use hypertk_core::XdgDirs;

use crate::applications::AppCatalog;
use crate::desktop_entry::DesktopEntry;
use crate::mimeapps::{desktop_id, list_files};

/// One `xdg-terminals.list`: chosen entries in order (`id.desktop`, maybe
/// `:action`), and the `+id`/`-id` marks (kept in / left out of the fallback
/// choice). Empty lines, `#` comments and `/` directives say nothing.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct TerminalList {
    /// `(id with .desktop, action)`.
    pub chosen: Vec<(String, Option<String>)>,
    /// `(id with .desktop, '+' or '-')`.
    pub marks: Vec<(String, char)>,
}

impl TerminalList {
    /// Parses a file's text.
    pub fn parse(text: &str) -> TerminalList {
        let mut list = TerminalList::default();
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') || line.starts_with('/') {
                continue;
            }
            let mark = line
                .chars()
                .next()
                .filter(|first| matches!(first, '+' | '-'));
            let rest = if mark.is_some() { &line[1..] } else { line };
            let (id, action) = match rest.split_once(':') {
                Some((id, action)) => (id.trim(), Some(action.trim())),
                None => (rest.trim(), None),
            };
            if id.is_empty() || id == ".desktop" {
                continue;
            }
            let id = desktop_id(id);
            match mark {
                Some(mark) => list.marks.push((id, mark)),
                None => list.chosen.push((
                    id,
                    action
                        .filter(|action| !action.is_empty())
                        .map(str::to_owned),
                )),
            }
        }
        list
    }
}

/// The `xdg-terminals.list` files in the order they count: for each of
/// `$XDG_CONFIG_HOME`, each `$XDG_CONFIG_DIRS`, then each
/// `$XDG_DATA_DIRS/xdg-terminal-exec`: `<desktop>-xdg-terminals.list` for each
/// desktop (lowercased), then `xdg-terminals.list`.
pub fn terminal_list_files(xdg: &XdgDirs, desktops: &[String]) -> Vec<PathBuf> {
    let configuration = xdg.config_search_path();
    let defaults: Vec<PathBuf> = xdg
        .data_dirs
        .iter()
        .map(|dir| dir.join("xdg-terminal-exec"))
        .collect();
    configuration
        .iter()
        .chain(&defaults)
        .flat_map(|dir| list_files(dir, "xdg-terminals.list", desktops))
        .collect()
}

/// The terminal to run a `Terminal=true` entry in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TerminalChoice {
    /// Desktop file id.
    pub id: String,
    pub action: Option<String>,
    /// The terminal's `X-TerminalArgExec` (default `-e`); empty means the
    /// command follows directly.
    pub exec_arg: String,
}

/// The preferred terminal: the first chosen id, file by file, that is
/// installed with the category `TerminalEmulator`; else the installed
/// `TerminalEmulator` entries that show in `desktops`, minus those whose
/// first mark is `-`, those with a first mark `+` first, then by id.
pub fn preferred_terminal(
    catalog: &AppCatalog,
    xdg: &XdgDirs,
    desktops: &[String],
) -> Option<TerminalChoice> {
    const CATEGORY: &str = "TerminalEmulator";
    let lists: Vec<TerminalList> = terminal_list_files(xdg, desktops)
        .into_iter()
        .filter_map(|path| std::fs::read(path).ok())
        .map(|text| TerminalList::parse(&String::from_utf8_lossy(&text)))
        .collect();
    let choice = |entry: &DesktopEntry, action: Option<String>| TerminalChoice {
        id: entry.id.clone(),
        action,
        exec_arg: entry
            .raw
            .get("X-TerminalArgExec")
            .map_or("-e", |arg| arg.trim())
            .to_owned(),
    };
    let is_terminal = |entry: &DesktopEntry| entry.categories.iter().any(|own| own == CATEGORY);
    for list in &lists {
        for (id, action) in &list.chosen {
            if let Some(entry) = catalog.installed(id).filter(|entry| is_terminal(entry)) {
                return Some(choice(entry, action.clone()));
            }
        }
    }
    // The fallback: the first mark of a terminal, in the files' order,
    // decides whether it is kept (`+`, first) or left out (`-`).
    let mut first_marks: BTreeMap<String, char> = BTreeMap::new();
    for (id, mark) in lists.iter().flat_map(|list| &list.marks) {
        let id = catalog
            .installed(id)
            .map_or_else(|| id.clone(), |entry| entry.id.clone());
        first_marks.entry(id).or_insert(*mark);
    }
    let mut candidates: Vec<&Arc<DesktopEntry>> = catalog
        .entries
        .values()
        .filter(|entry| {
            !entry.hidden
                && is_terminal(entry)
                && entry.should_show(desktops)
                && first_marks.get(&entry.id) != Some(&'-')
        })
        .collect();
    // Stable: the entries are already sorted by id.
    candidates.sort_by_key(|entry| first_marks.get(&entry.id) != Some(&'+'));
    candidates.first().map(|entry| choice(entry, None))
}
