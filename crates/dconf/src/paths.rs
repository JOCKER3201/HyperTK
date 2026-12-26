//! HyperTK, no upstream counterpart: where dconf's files are.

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;

/// The directories dconf uses.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DconfPaths {
    /// `$XDG_CONFIG_HOME` (user databases in `<config_home>/dconf/<name>`).
    pub config_home: PathBuf,
    /// `$XDG_RUNTIME_DIR` (invalidation flags in `<runtime_dir>/dconf/<name>`).
    pub runtime_dir: PathBuf,
    /// The system configuration directory, `/etc` (system databases in
    /// `<sysconf_dir>/dconf/db/<name>`, profiles in
    /// `<sysconf_dir>/dconf/profile/`).
    pub sysconf_dir: PathBuf,
    /// `$XDG_DATA_DIRS` (profiles also in `<dir>/dconf/profile/`).
    pub data_dirs: Vec<PathBuf>,
}

/// An absolute path from an environment value; empty or relative values
/// count as unset (the XDG base directory specification says so).
fn absolute(value: Option<OsString>) -> Option<PathBuf> {
    let path = PathBuf::from(value?);
    path.is_absolute().then_some(path)
}

impl DconfPaths {
    /// From the process environment (`$XDG_CONFIG_HOME` falls back to
    /// `$HOME/.config`; `$XDG_RUNTIME_DIR` is required).
    pub fn from_env() -> io::Result<DconfPaths> {
        DconfPaths::from_lookup(|name| std::env::var_os(name))
    }

    /// From any environment (tests).
    pub fn from_lookup(lookup: impl Fn(&str) -> Option<OsString>) -> io::Result<DconfPaths> {
        let config_home = match absolute(lookup("XDG_CONFIG_HOME")) {
            Some(path) => path,
            None => match absolute(lookup("HOME")) {
                Some(home) => home.join(".config"),
                None => {
                    return Err(io::Error::new(
                        io::ErrorKind::NotFound,
                        "neither XDG_CONFIG_HOME nor HOME is set",
                    ));
                }
            },
        };
        let runtime_dir = absolute(lookup("XDG_RUNTIME_DIR"))
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "XDG_RUNTIME_DIR is not set"))?;
        let data_dirs: Vec<PathBuf> = lookup("XDG_DATA_DIRS")
            .map(|dirs| {
                std::env::split_paths(&dirs)
                    .filter(|dir| dir.is_absolute())
                    .collect()
            })
            .unwrap_or_default();
        let data_dirs = if data_dirs.is_empty() {
            vec![
                PathBuf::from("/usr/local/share"),
                PathBuf::from("/usr/share"),
            ]
        } else {
            data_dirs
        };
        Ok(DconfPaths {
            config_home,
            runtime_dir,
            sysconf_dir: PathBuf::from("/etc"),
            data_dirs,
        })
    }

    /// `<config_home>/dconf/<name>`.
    pub fn user_db(&self, name: &str) -> PathBuf {
        self.config_home.join("dconf").join(name)
    }

    /// `<sysconf_dir>/dconf/db/<name>` (its locks: `<name>` table `.locks`).
    pub fn system_db(&self, name: &str) -> PathBuf {
        self.sysconf_dir.join("dconf").join("db").join(name)
    }

    /// `<runtime_dir>/dconf/<name>`: the invalidation flag file (one byte,
    /// non-zero when the database changed since it was mapped).
    pub fn shm_flag(&self, name: &str) -> PathBuf {
        self.runtime_dir.join("dconf").join(name)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn env(pairs: &[(&str, &str)]) -> impl Fn(&str) -> Option<OsString> {
        let pairs: Vec<(String, String)> = pairs
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        move |name| {
            pairs
                .iter()
                .find(|(k, _)| k == name)
                .map(|(_, v)| OsString::from(v))
        }
    }

    #[test]
    fn config_home_falls_back_to_home() {
        let paths =
            DconfPaths::from_lookup(env(&[("HOME", "/h"), ("XDG_RUNTIME_DIR", "/r")])).unwrap();
        assert_eq!(paths.config_home, PathBuf::from("/h/.config"));
        assert_eq!(
            paths.user_db("user"),
            PathBuf::from("/h/.config/dconf/user")
        );
        assert_eq!(paths.shm_flag("user"), PathBuf::from("/r/dconf/user"));
        assert_eq!(
            paths.system_db("local"),
            PathBuf::from("/etc/dconf/db/local")
        );
        assert_eq!(
            paths.data_dirs,
            vec![
                PathBuf::from("/usr/local/share"),
                PathBuf::from("/usr/share")
            ]
        );
    }

    #[test]
    fn explicit_dirs_win_and_relative_ones_are_ignored() {
        let paths = DconfPaths::from_lookup(env(&[
            ("HOME", "/h"),
            ("XDG_CONFIG_HOME", "/c"),
            ("XDG_RUNTIME_DIR", "/r"),
            ("XDG_DATA_DIRS", "/a:rel:/b"),
        ]))
        .unwrap();
        assert_eq!(paths.config_home, PathBuf::from("/c"));
        assert_eq!(
            paths.data_dirs,
            vec![PathBuf::from("/a"), PathBuf::from("/b")]
        );
        let relative = DconfPaths::from_lookup(env(&[
            ("HOME", "/h"),
            ("XDG_CONFIG_HOME", "c"),
            ("XDG_RUNTIME_DIR", "/r"),
        ]))
        .unwrap();
        assert_eq!(relative.config_home, PathBuf::from("/h/.config"));
    }

    #[test]
    fn runtime_dir_is_required() {
        assert!(DconfPaths::from_lookup(env(&[("HOME", "/h")])).is_err());
        assert!(DconfPaths::from_lookup(env(&[("XDG_RUNTIME_DIR", "/r")])).is_err());
    }
}
