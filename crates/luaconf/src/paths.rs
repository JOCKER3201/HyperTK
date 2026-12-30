//! Where the settings files live (spec 1.1, 1.6). HyperTK, no upstream
//! counterpart.
//!
//! - `$CFG`: `$HYPERDE_CONFIG_DIR` (must be absolute), else
//!   `$XDG_CONFIG_HOME/HyperDE` (when set, non-empty and absolute), else
//!   `$HOME/.config/HyperDE`.
//! - `$STATE`: `$HYPERDE_STATE_DIR` (must be absolute), else
//!   `$XDG_STATE_HOME/HyperDE` (same rule), else `$HOME/.local/state/HyperDE`.
//! - `$DEFAULTS`: `$HYPERDE_DEFAULTS_DIR` (must be absolute), else
//!   `<datadir>/HyperDE/defaults`, where the datadir is the build-time
//!   variable `HYPERDE_DATADIR` (default `/usr/share`).
//! - The runtime directory: `$XDG_RUNTIME_DIR/HyperDE` (when set, non-empty
//!   and absolute).
//!
//! A `HYPERDE_*_DIR` override that is set but not absolute (the empty string
//! included) is an error rather than ignored, so that a test or rig never
//! falls back to the real configuration by accident.

use std::ffi::{OsStr, OsString};
use std::fmt;
use std::path::{Path, PathBuf};

#[cfg(feature = "serde")]
use serde::{Deserialize, Serialize};

/// The build-time data directory (`HYPERDE_DATADIR`, default `/usr/share`).
const DATADIR: &str = match option_env!("HYPERDE_DATADIR") {
    Some(dir) => dir,
    None => "/usr/share",
};

/// The program a settings file belongs to. Serialised as "hyperwm",
/// "hyper-shell" and "hyperde" (the file stems, as the migration markers).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[cfg_attr(feature = "serde", derive(Serialize, Deserialize))]
pub enum Program {
    /// The compositor: `hyperwm.lua`.
    #[cfg_attr(feature = "serde", serde(rename = "hyperwm"))]
    HyperWm,
    /// The shell: `hyper-shell.lua`.
    #[cfg_attr(feature = "serde", serde(rename = "hyper-shell"))]
    HyperShell,
    /// The session manager: `hyperde.lua`.
    #[cfg_attr(feature = "serde", serde(rename = "hyperde"))]
    HyperDe,
}

impl Program {
    /// Every program, in a fixed order.
    pub(crate) const ALL: [Program; 3] = [Program::HyperWm, Program::HyperShell, Program::HyperDe];

    /// "hyperwm.lua" | "hyper-shell.lua" | "hyperde.lua"
    pub const fn file_name(self) -> &'static str {
        match self {
            Program::HyperWm => "hyperwm.lua",
            Program::HyperShell => "hyper-shell.lua",
            Program::HyperDe => "hyperde.lua",
        }
    }

    /// "hyperwm.lua.d" | "hyper-shell.lua.d" | "hyperde.lua.d"
    pub const fn module_dir_name(self) -> &'static str {
        match self {
            Program::HyperWm => "hyperwm.lua.d",
            Program::HyperShell => "hyper-shell.lua.d",
            Program::HyperDe => "hyperde.lua.d",
        }
    }

    /// The API global: "hyperwm" | "hypershell" | "hyperde"
    pub const fn api_global(self) -> &'static str {
        match self {
            Program::HyperWm => "hyperwm",
            Program::HyperShell => "hypershell",
            Program::HyperDe => "hyperde",
        }
    }
}

/// The session mode (`HYPERDE_MODE`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionMode {
    /// `HYPERDE_MODE=hyperde`: the mode overlay of the packaged defaults applies.
    HyperDe,
    /// `HYPERDE_MODE=standalone`, unset or any other value.
    Standalone,
}

/// Resolved directories and switches (spec 1.1, 1.6). Send + Sync.
#[derive(Clone, Debug)]
pub struct Locations {
    /// `$CFG`.
    pub config_dir: PathBuf,
    /// `HYPERDE_CONFIG_DIR` was set.
    pub config_dir_overridden: bool,
    /// `$STATE`.
    pub state_dir: PathBuf,
    /// `$DEFAULTS`.
    pub defaults_dir: PathBuf,
    /// `$XDG_RUNTIME_DIR/HyperDE`.
    pub runtime_dir: Option<PathBuf>,
    /// `HYPERDE_MODE` (unset: Standalone).
    pub mode: SessionMode,
    /// `HYPERDE_SAFE_MODE=1`.
    pub safe_mode: bool,
}

impl Locations {
    /// Reads HYPERDE_CONFIG_DIR, XDG_CONFIG_HOME, HOME, HYPERDE_STATE_DIR, XDG_STATE_HOME,
    /// HYPERDE_DEFAULTS_DIR, XDG_RUNTIME_DIR, HYPERDE_MODE, HYPERDE_SAFE_MODE.
    pub fn from_env() -> Result<Locations, PathError> {
        Locations::from_vars(&|name| std::env::var_os(name))
    }

    /// The same over an explicit variable lookup (tests).
    pub fn from_vars(get: &dyn Fn(&str) -> Option<OsString>) -> Result<Locations, PathError> {
        let home = || -> Result<PathBuf, PathError> {
            match get("HOME") {
                None => Err(PathError::NoHome),
                Some(value) if value.is_empty() => Err(PathError::NoHome),
                Some(value) => {
                    let path = PathBuf::from(&value);
                    if path.is_absolute() {
                        Ok(path)
                    } else {
                        Err(PathError::NotAbsolute { var: "HOME", value })
                    }
                }
            }
        };

        let config_override = override_dir(get, "HYPERDE_CONFIG_DIR")?;
        let config_dir_overridden = config_override.is_some();
        let config_dir = match config_override {
            Some(dir) => dir,
            None => match xdg_dir(get, "XDG_CONFIG_HOME") {
                Some(dir) => dir.join("HyperDE"),
                None => home()?.join(".config").join("HyperDE"),
            },
        };

        let state_dir = match override_dir(get, "HYPERDE_STATE_DIR")? {
            Some(dir) => dir,
            None => match xdg_dir(get, "XDG_STATE_HOME") {
                Some(dir) => dir.join("HyperDE"),
                None => home()?.join(".local").join("state").join("HyperDE"),
            },
        };

        let defaults_dir = match override_dir(get, "HYPERDE_DEFAULTS_DIR")? {
            Some(dir) => dir,
            None => Path::new(DATADIR).join("HyperDE").join("defaults"),
        };

        let runtime_dir = xdg_dir(get, "XDG_RUNTIME_DIR").map(|dir| dir.join("HyperDE"));

        let mode = match get("HYPERDE_MODE") {
            Some(value) if value == "hyperde" => SessionMode::HyperDe,
            _ => SessionMode::Standalone,
        };
        let safe_mode = get("HYPERDE_SAFE_MODE").is_some_and(|value| value == "1");

        Ok(Locations {
            config_dir,
            config_dir_overridden,
            state_dir,
            defaults_dir,
            runtime_dir,
            mode,
            safe_mode,
        })
    }

    /// Safe mode from a command-line flag (hyperwm --safe-mode). `true`
    /// turns it on; `false` keeps the value from the environment.
    pub fn with_safe_mode(mut self, on: bool) -> Locations {
        self.safe_mode |= on;
        self
    }

    /// `$CFG/<file>`.
    pub fn main_file(&self, program: Program) -> PathBuf {
        self.config_dir.join(program.file_name())
    }

    /// `$STATE/<name>.lua`
    pub fn state_file(&self, name: &str) -> PathBuf {
        self.state_dir.join(format!("{name}.lua"))
    }

    /// $XDG_RUNTIME_DIR/HyperDE/settings.lock, else $CFG/.settings.lock.
    pub fn lock_path(&self) -> PathBuf {
        match &self.runtime_dir {
            Some(dir) => dir.join("settings.lock"),
            None => self.config_dir.join(".settings.lock"),
        }
    }

    /// $STATE/migration
    pub fn migration_dir(&self) -> PathBuf {
        self.state_dir.join("migration")
    }

    /// `$STATE/migration/<part>.done`; part = "hyperwm" | "hyperde" | "hyper-shell".
    pub fn migration_marker(&self, part: &str) -> PathBuf {
        self.migration_dir().join(format!("{part}.done"))
    }
}

/// A `HYPERDE_*_DIR` override: unset gives `None`; set must be absolute.
fn override_dir(
    get: &dyn Fn(&str) -> Option<OsString>,
    var: &'static str,
) -> Result<Option<PathBuf>, PathError> {
    match get(var) {
        None => Ok(None),
        Some(value) => {
            if Path::new(&value).is_absolute() {
                Ok(Some(PathBuf::from(value)))
            } else {
                Err(PathError::NotAbsolute { var, value })
            }
        }
    }
}

/// An XDG base directory variable: ignored when empty or relative.
fn xdg_dir(get: &dyn Fn(&str) -> Option<OsString>, var: &str) -> Option<PathBuf> {
    let value = get(var)?;
    let path = Path::new(OsStr::new(&value));
    path.is_absolute().then(|| path.to_path_buf())
}

/// Why the locations cannot be resolved.
#[derive(Debug)]
pub enum PathError {
    /// `HOME` is unset or empty, and a directory falls back to it.
    NoHome,
    /// A variable that must hold an absolute path does not.
    NotAbsolute {
        /// The variable's name.
        var: &'static str,
        /// Its value.
        value: OsString,
    },
}

impl fmt::Display for PathError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            PathError::NoHome => f.write_str("HOME is not set, and no settings directory is given"),
            PathError::NotAbsolute { var, value } => write!(
                f,
                "{var} must be an absolute path, not '{}'",
                value.to_string_lossy()
            ),
        }
    }
}

impl std::error::Error for PathError {}
