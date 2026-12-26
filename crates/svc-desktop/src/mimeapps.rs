//! HyperTK, no upstream counterpart: default applications, written from
//! the "Association between MIME types and applications" specification
//! 1.0.1.

use std::collections::BTreeMap;
use std::path::PathBuf;
use std::sync::Arc;

use hypertk_core::XdgDirs;

use crate::applications::{AppCatalog, application_dirs};
use crate::desktop_entry::DesktopEntry;

/// One `mimeapps.list`: its three groups, ids in file order (with `.desktop`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MimeAppsList {
    pub default_applications: BTreeMap<String, Vec<String>>,
    pub added_associations: BTreeMap<String, Vec<String>>,
    pub removed_associations: BTreeMap<String, Vec<String>>,
}

impl MimeAppsList {
    /// Parses a file's text (MIME types lowercased; unknown groups ignored).
    pub fn parse(text: &str) -> MimeAppsList {
        let mut list = MimeAppsList::default();
        // The group the lines belong to; unknown groups are skipped.
        let mut group: Option<&mut BTreeMap<String, Vec<String>>> = None;
        for line in text.lines() {
            let line = line.trim();
            if line.is_empty() || line.starts_with('#') {
                continue;
            }
            if line.starts_with('[') {
                group = match line {
                    "[Default Applications]" => Some(&mut list.default_applications),
                    "[Added Associations]" => Some(&mut list.added_associations),
                    "[Removed Associations]" => Some(&mut list.removed_associations),
                    _ => None,
                };
                continue;
            }
            let (Some(group), Some((mime, ids))) = (group.as_deref_mut(), line.split_once('='))
            else {
                continue;
            };
            let ids = ids
                .split(';')
                .map(str::trim)
                .filter(|id| !id.is_empty())
                .map(desktop_id)
                .collect();
            // The first line of a key counts.
            group.entry(mime.trim().to_lowercase()).or_insert(ids);
        }
        list
    }
}

/// The `mimeapps.list` files in the order they count: for each of
/// `$XDG_CONFIG_HOME`, each `$XDG_CONFIG_DIRS`, `$XDG_DATA_HOME/applications`
/// (deprecated) and each `$XDG_DATA_DIRS/applications`: first
/// `<desktop>-mimeapps.list` for each desktop of `desktops` (lowercased, in
/// order), then `mimeapps.list`. Whether they exist is not checked.
pub fn mimeapps_files(xdg: &XdgDirs, desktops: &[String]) -> Vec<PathBuf> {
    let configuration = xdg.config_search_path();
    let applications = application_dirs(xdg);
    configuration
        .iter()
        .chain(&applications)
        .flat_map(|dir| list_files(dir, "mimeapps.list", desktops))
        .collect()
}

/// In `dir`, `<desktop>-<name>` for each desktop (lowercased), then `name`.
pub(crate) fn list_files(dir: &std::path::Path, name: &str, desktops: &[String]) -> Vec<PathBuf> {
    desktops
        .iter()
        .map(|desktop| desktop.to_lowercase())
        .filter(|desktop| !desktop.is_empty())
        .map(|desktop| dir.join(format!("{desktop}-{name}")))
        .chain(std::iter::once(dir.join(name)))
        .collect()
}

/// A desktop file id with its `.desktop` suffix.
pub(crate) fn desktop_id(id: &str) -> String {
    if id.ends_with(".desktop") {
        id.to_owned()
    } else {
        format!("{id}.desktop")
    }
}

/// The stack of `mimeapps.list` files that exist, in precedence order.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MimeApps {
    pub lists: Vec<(PathBuf, MimeAppsList)>,
}

impl MimeApps {
    /// Reads the files of [`mimeapps_files`] that exist and parse.
    pub fn load(xdg: &XdgDirs, desktops: &[String]) -> MimeApps {
        let lists = mimeapps_files(xdg, desktops)
            .into_iter()
            .filter_map(|path| {
                let text = std::fs::read(&path).ok()?;
                let list = MimeAppsList::parse(&String::from_utf8_lossy(&text));
                Some((path, list))
            })
            .collect();
        MimeApps { lists }
    }

    /// The default application for a MIME type: the first id of a
    /// `[Default Applications]` entry, file by file in order, that is
    /// installed in `catalog` (and not removed by a more important file's
    /// `[Removed Associations]`); else the first of
    /// [`MimeApps::associations`]. MIME subclasses and aliases are not
    /// followed.
    pub fn default_for(&self, mime: &str, catalog: &AppCatalog) -> Option<String> {
        let mime = mime.to_lowercase();
        for (index, (_, list)) in self.lists.iter().enumerate() {
            let Some(ids) = list.default_applications.get(&mime) else {
                continue;
            };
            for id in ids {
                let Some(entry) = catalog.installed(id) else {
                    continue;
                };
                // Only a more important file's removal counts.
                if index == 0 || !self.removed(index - 1, &mime, entry, catalog) {
                    return Some(entry.id.clone());
                }
            }
        }
        self.associations(&mime, catalog).into_iter().next()
    }

    /// Every installed application for a MIME type, most preferred first:
    /// the `[Added Associations]` of each file in order, then the entries
    /// whose `MimeType` lists it by directory rank (then id), each id once,
    /// without those a file's `[Removed Associations]` removes for itself
    /// and the files after it.
    pub fn associations(&self, mime: &str, catalog: &AppCatalog) -> Vec<String> {
        let mime = mime.to_lowercase();
        let mut result: Vec<String> = Vec::new();
        for (index, (_, list)) in self.lists.iter().enumerate() {
            for id in list.added_associations.get(&mime).into_iter().flatten() {
                if let Some(entry) = catalog.installed(id)
                    && !self.removed(index, &mime, entry, catalog)
                    && !result.contains(&entry.id)
                {
                    result.push(entry.id.clone());
                }
            }
        }
        let mut declared: Vec<(usize, &Arc<DesktopEntry>)> = catalog
            .entries
            .iter()
            .filter(|(_, entry)| {
                !entry.hidden
                    && entry
                        .mime_types
                        .iter()
                        .any(|own| own.trim().to_lowercase() == mime)
            })
            .map(|(id, entry)| (catalog.ranks.get(id).copied().unwrap_or(usize::MAX), entry))
            .collect();
        declared.sort_by(|(a_rank, a), (b_rank, b)| (a_rank, &a.id).cmp(&(b_rank, &b.id)));
        for (_, entry) in declared {
            // The desktop files count as the least important source: every
            // file's removals apply.
            let everywhere = self.lists.len().checked_sub(1);
            let removed = everywhere.is_some_and(|last| self.removed(last, &mime, entry, catalog));
            if !removed && !result.contains(&entry.id) {
                result.push(entry.id.clone());
            }
        }
        result
    }

    /// Whether one of the files `0..=last` removes `entry` for `mime`.
    fn removed(&self, last: usize, mime: &str, entry: &DesktopEntry, catalog: &AppCatalog) -> bool {
        self.lists.iter().take(last + 1).any(|(_, list)| {
            list.removed_associations
                .get(mime)
                .into_iter()
                .flatten()
                .any(|id| catalog.installed(id).is_some_and(|own| own.id == entry.id))
        })
    }
}
