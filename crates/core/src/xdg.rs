//! HyperTK, no upstream counterpart: the XDG base directories.

use std::ffi::OsString;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};

/// The XDG base directories, computed from an environment (relative paths
/// in the variables are ignored, as the specification says).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct XdgDirs {
    /// `$HOME`.
    pub home: Option<PathBuf>,
    /// `$XDG_CONFIG_HOME`, else `$HOME/.config`.
    pub config_home: Option<PathBuf>,
    /// `$XDG_DATA_HOME`, else `$HOME/.local/share`.
    pub data_home: Option<PathBuf>,
    /// `$XDG_STATE_HOME`, else `$HOME/.local/state`.
    pub state_home: Option<PathBuf>,
    /// `$XDG_CACHE_HOME`, else `$HOME/.cache`.
    pub cache_home: Option<PathBuf>,
    /// `$XDG_RUNTIME_DIR` (no fallback).
    pub runtime_dir: Option<PathBuf>,
    /// `$XDG_CONFIG_DIRS`, else `/etc/xdg`.
    pub config_dirs: Vec<PathBuf>,
    /// `$XDG_DATA_DIRS`, else `/usr/local/share` and `/usr/share`.
    pub data_dirs: Vec<PathBuf>,
}

/// An absolute path from a variable's value; relative ones are ignored.
fn absolute(value: Option<OsString>) -> Option<PathBuf> {
    let path = PathBuf::from(value?);
    path.is_absolute().then_some(path)
}

/// The absolute entries of a colon-separated list, or the defaults when
/// there are none.
fn path_list(value: Option<OsString>, defaults: &[&str]) -> Vec<PathBuf> {
    let list: Vec<PathBuf> = value
        .iter()
        .flat_map(|value| value.as_bytes().split(|byte| *byte == b':'))
        .filter(|entry| !entry.is_empty())
        .map(|entry| PathBuf::from(std::ffi::OsStr::from_bytes(entry)))
        .filter(|entry| entry.is_absolute())
        .collect();
    if list.is_empty() {
        defaults.iter().map(PathBuf::from).collect()
    } else {
        list
    }
}

impl XdgDirs {
    /// From the process environment.
    pub fn from_env() -> XdgDirs {
        XdgDirs::from_lookup(|key| std::env::var_os(key))
    }

    /// From any environment (tests pass a closure over a map).
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<OsString>) -> XdgDirs {
        let home = absolute(lookup("HOME"));
        let under_home = |variable: &str, relative: &str| {
            absolute(lookup(variable)).or_else(|| home.as_deref().map(|home| home.join(relative)))
        };
        XdgDirs {
            config_home: under_home("XDG_CONFIG_HOME", ".config"),
            data_home: under_home("XDG_DATA_HOME", ".local/share"),
            state_home: under_home("XDG_STATE_HOME", ".local/state"),
            cache_home: under_home("XDG_CACHE_HOME", ".cache"),
            runtime_dir: absolute(lookup("XDG_RUNTIME_DIR")),
            config_dirs: path_list(lookup("XDG_CONFIG_DIRS"), &["/etc/xdg"]),
            data_dirs: path_list(lookup("XDG_DATA_DIRS"), &["/usr/local/share", "/usr/share"]),
            home,
        }
    }

    /// `config_home` followed by `config_dirs`, for lookups.
    pub fn config_search_path(&self) -> Vec<PathBuf> {
        search_path(self.config_home.as_deref(), &self.config_dirs)
    }

    /// `data_home` followed by `data_dirs`, for lookups.
    pub fn data_search_path(&self) -> Vec<PathBuf> {
        search_path(self.data_home.as_deref(), &self.data_dirs)
    }
}

fn search_path(home: Option<&Path>, dirs: &[PathBuf]) -> Vec<PathBuf> {
    home.into_iter()
        .map(Path::to_path_buf)
        .chain(dirs.iter().cloned())
        .collect()
}

#[cfg(test)]
mod tests {
    use std::collections::HashMap;

    use super::*;

    fn lookup(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let map: HashMap<String, OsString> = pairs
            .iter()
            .map(|(key, value)| ((*key).to_owned(), OsString::from(*value)))
            .collect();
        move |key| map.get(key).cloned()
    }

    fn paths(list: &[&str]) -> Vec<PathBuf> {
        list.iter().map(PathBuf::from).collect()
    }

    #[test]
    fn defaults_come_from_home() {
        let dirs = XdgDirs::from_lookup(lookup(&[("HOME", "/h/user")]));
        assert_eq!(dirs.home, Some(PathBuf::from("/h/user")));
        assert_eq!(dirs.config_home, Some(PathBuf::from("/h/user/.config")));
        assert_eq!(dirs.data_home, Some(PathBuf::from("/h/user/.local/share")));
        assert_eq!(dirs.state_home, Some(PathBuf::from("/h/user/.local/state")));
        assert_eq!(dirs.cache_home, Some(PathBuf::from("/h/user/.cache")));
        assert_eq!(dirs.runtime_dir, None);
        assert_eq!(dirs.config_dirs, paths(&["/etc/xdg"]));
        assert_eq!(dirs.data_dirs, paths(&["/usr/local/share", "/usr/share"]));
    }

    #[test]
    fn variables_win_over_defaults() {
        let dirs = XdgDirs::from_lookup(lookup(&[
            ("HOME", "/h/user"),
            ("XDG_CONFIG_HOME", "/c"),
            ("XDG_DATA_HOME", "/d"),
            ("XDG_STATE_HOME", "/s"),
            ("XDG_CACHE_HOME", "/k"),
            ("XDG_RUNTIME_DIR", "/run/user/1"),
            ("XDG_CONFIG_DIRS", "/a:/b"),
            ("XDG_DATA_DIRS", "/x:/y:/z"),
        ]));
        assert_eq!(dirs.config_home, Some(PathBuf::from("/c")));
        assert_eq!(dirs.data_home, Some(PathBuf::from("/d")));
        assert_eq!(dirs.state_home, Some(PathBuf::from("/s")));
        assert_eq!(dirs.cache_home, Some(PathBuf::from("/k")));
        assert_eq!(dirs.runtime_dir, Some(PathBuf::from("/run/user/1")));
        assert_eq!(dirs.config_search_path(), paths(&["/c", "/a", "/b"]));
        assert_eq!(dirs.data_search_path(), paths(&["/d", "/x", "/y", "/z"]));
    }

    #[test]
    fn relative_paths_are_ignored() {
        let dirs = XdgDirs::from_lookup(lookup(&[
            ("HOME", "/h/user"),
            ("XDG_CONFIG_HOME", "relative/config"),
            ("XDG_RUNTIME_DIR", "run"),
            ("XDG_DATA_DIRS", "rel:/abs::/other"),
            ("XDG_CONFIG_DIRS", "only/relative"),
        ]));
        assert_eq!(dirs.config_home, Some(PathBuf::from("/h/user/.config")));
        assert_eq!(dirs.runtime_dir, None);
        assert_eq!(dirs.data_dirs, paths(&["/abs", "/other"]));
        assert_eq!(dirs.config_dirs, paths(&["/etc/xdg"]));
    }

    #[test]
    fn empty_lists_use_the_defaults() {
        let dirs = XdgDirs::from_lookup(lookup(&[("XDG_DATA_DIRS", "")]));
        assert_eq!(dirs.data_dirs, paths(&["/usr/local/share", "/usr/share"]));
    }

    #[test]
    fn without_home_there_are_no_home_directories() {
        let dirs = XdgDirs::from_lookup(lookup(&[]));
        assert_eq!(dirs.home, None);
        assert_eq!(dirs.config_home, None);
        assert_eq!(dirs.config_search_path(), paths(&["/etc/xdg"]));
        assert_eq!(
            dirs.data_search_path(),
            paths(&["/usr/local/share", "/usr/share"])
        );
    }
}
