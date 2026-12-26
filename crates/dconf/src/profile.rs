//! HyperTK, no upstream counterpart: dconf profiles.

use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

use crate::paths::DconfPaths;

/// One database of a profile.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum DbSource {
    /// `user-db:NAME`: writable through the writer service.
    User(String),
    /// `service-db:NAME`: written by a service other than the user's writer.
    Service(String),
    /// `system-db:NAME`: read-only, with locks.
    System(String),
    /// `file-db:PATH`: read-only.
    File(PathBuf),
}

/// A profile: the database stack, first = top (the writable one).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    /// The databases.
    pub sources: Vec<DbSource>,
}

/// A database name: non-empty, no `/` and not `.` or `..`.
fn valid_name(name: &str) -> bool {
    !name.is_empty() && !name.contains('/') && name != "." && name != ".."
}

impl Profile {
    /// Parses a profile file (one source per line, `#` comments).
    pub fn parse(text: &str) -> Profile {
        let mut sources = Vec::new();
        for line in text.lines() {
            let line = line.split('#').next().unwrap_or("").trim();
            if line.is_empty() {
                continue;
            }
            let Some((kind, value)) = line.split_once(':') else {
                log::warn!("dconf profile: ignoring line without a type: {line:?}");
                continue;
            };
            let value = value.trim();
            let source = match kind.trim() {
                "user-db" if valid_name(value) => DbSource::User(value.to_owned()),
                "service-db" if valid_name(value) => DbSource::Service(value.to_owned()),
                "system-db" if valid_name(value) => DbSource::System(value.to_owned()),
                "file-db" if Path::new(value).is_absolute() => DbSource::File(value.into()),
                _ => {
                    log::warn!("dconf profile: ignoring unknown or invalid line: {line:?}");
                    continue;
                }
            };
            sources.push(source);
        }
        Profile { sources }
    }

    /// `user-db:user` alone (what dconf uses without a profile file).
    pub fn default_profile() -> Profile {
        Profile {
            sources: vec![DbSource::User("user".to_owned())],
        }
    }

    /// The profile dconf would use: `dconf_profile` (the value of
    /// `$DCONF_PROFILE`: a name or an absolute path) else `user`, looked up
    /// in `<sysconf_dir>/dconf/profile/`, then `<data_dir>/dconf/profile/`;
    /// [`Profile::default_profile`] when no file exists.
    pub fn load(paths: &DconfPaths, dconf_profile: Option<&OsStr>) -> io::Result<Profile> {
        let candidates: Vec<PathBuf> = match dconf_profile.filter(|p| !p.is_empty()) {
            Some(profile) if Path::new(profile).is_absolute() => vec![PathBuf::from(profile)],
            other => {
                let name = other.unwrap_or(OsStr::new("user"));
                if name.as_encoded_bytes().contains(&b'/') {
                    return Err(io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "DCONF_PROFILE is neither a name nor an absolute path",
                    ));
                }
                std::iter::once(&paths.sysconf_dir)
                    .chain(paths.data_dirs.iter())
                    .map(|dir| dir.join("dconf").join("profile").join(name))
                    .collect()
            }
        };
        for candidate in &candidates {
            match std::fs::read_to_string(candidate) {
                Ok(text) => return Ok(Profile::parse(&text)),
                Err(e) if e.kind() == io::ErrorKind::NotFound => continue,
                Err(e) => return Err(e),
            }
        }
        if dconf_profile.is_some_and(|p| !p.is_empty()) {
            log::warn!(
                "dconf profile {:?} not found; using the default profile",
                dconf_profile.unwrap_or_default()
            );
        }
        Ok(Profile::default_profile())
    }

    /// The name of the writable database (the first `user-db`).
    pub fn user_db(&self) -> Option<&str> {
        self.sources.iter().find_map(|source| match source {
            DbSource::User(name) => Some(name.as_str()),
            _ => None,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_every_kind_and_skips_junk() {
        let profile = Profile::parse(
            "# comment\n\
             user-db:user\n\
             \n\
             system-db: local # trailing comment\n\
             service-db:ibus\n\
             file-db:/usr/share/x/db\n\
             file-db:relative\n\
             bogus-db:x\n\
             no colon\n\
             system-db:a/b\n",
        );
        assert_eq!(
            profile.sources,
            vec![
                DbSource::User("user".into()),
                DbSource::System("local".into()),
                DbSource::Service("ibus".into()),
                DbSource::File("/usr/share/x/db".into()),
            ]
        );
        assert_eq!(profile.user_db(), Some("user"));
        assert_eq!(Profile::parse("system-db:site\n").user_db(), None);
    }
}
