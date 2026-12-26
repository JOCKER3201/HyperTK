//! HyperTK, no upstream counterpart: where sysfs and the device nodes are.
//! Owner: svc-hardware.

use std::path::{Path, PathBuf};

/// The roots every path of this crate starts at.
#[derive(Clone, PartialEq, Eq, Hash, Debug)]
pub struct Roots {
    /// sysfs (`/sys`).
    pub sys: PathBuf,
    /// The device nodes (`/dev`).
    pub dev: PathBuf,
}

impl Default for Roots {
    /// The system's: `/sys` and `/dev`.
    fn default() -> Roots {
        Roots {
            sys: PathBuf::from("/sys"),
            dev: PathBuf::from("/dev"),
        }
    }
}

impl Roots {
    /// Roots of a fixture tree.
    pub fn new(sys: impl Into<PathBuf>, dev: impl Into<PathBuf>) -> Roots {
        Roots {
            sys: sys.into(),
            dev: dev.into(),
        }
    }

    /// `<sys>/class/<class>`.
    pub fn class(&self, class: &str) -> PathBuf {
        self.sys.join("class").join(class)
    }

    /// `<sys>/bus/iio/devices`.
    pub fn iio_devices(&self) -> PathBuf {
        self.sys.join("bus").join("iio").join("devices")
    }

    /// `<dev>/input`.
    pub fn input_dir(&self) -> PathBuf {
        self.dev.join("input")
    }

    /// `<dev>/rfkill`.
    pub fn rfkill(&self) -> PathBuf {
        self.dev.join("rfkill")
    }

    /// A path below `<sys>` (`path` relative, as a uevent's `DEVPATH` without
    /// its leading `/`).
    pub fn sys_path(&self, path: &Path) -> PathBuf {
        self.sys.join(path.strip_prefix("/").unwrap_or(path))
    }
}
