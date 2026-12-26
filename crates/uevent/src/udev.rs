// Clean-room libudev replacement: the library context (`struct udev`).
// No upstream file is translated.

//! The context shared by devices, enumerators and monitors.

use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Filesystem roots the context reads from. Tests point them at fixture trees.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UdevRoots {
    /// sysfs mount point, `/sys` by default.
    pub sys: PathBuf,
    /// devtmpfs mount point, `/dev` by default; device node names are relative to it.
    pub dev: PathBuf,
    /// udev daemon runtime directory, `/run/udev` by default.
    pub run: PathBuf,
}

impl Default for UdevRoots {
    fn default() -> Self {
        Self {
            sys: PathBuf::from("/sys"),
            dev: PathBuf::from("/dev"),
            run: PathBuf::from("/run/udev"),
        }
    }
}

#[derive(Debug)]
struct Shared {
    roots: UdevRoots,
    /// The `LIBINPUT_FUZZ_xx` values extracted from each device (by syspath) before its kernel fuzz was
    /// zeroed, which stand in for the udev database a daemon would keep them in.
    fuzz: Mutex<HashMap<String, Vec<(String, String)>>>,
}

/// Library context, the counterpart of libudev's `struct udev`.
///
/// Cloning is cheap and shares the roots.
#[derive(Clone, Debug)]
pub struct Udev {
    shared: Arc<Shared>,
}

impl Default for Udev {
    fn default() -> Self {
        Self::new()
    }
}

impl Udev {
    /// A context on the real system roots (`/sys`, `/dev`, `/run/udev`).
    pub fn new() -> Self {
        Self::with_roots(UdevRoots::default())
    }

    /// A context on custom roots. The sysfs root is canonicalized when it
    /// exists, because device paths are compared against it after symlinks
    /// have been resolved.
    pub fn with_roots(mut roots: UdevRoots) -> Self {
        if let Ok(real) = std::fs::canonicalize(&roots.sys) {
            roots.sys = real;
        }
        Self {
            shared: Arc::new(Shared {
                roots,
                fuzz: Mutex::new(HashMap::new()),
            }),
        }
    }

    /// The roots in use.
    pub fn roots(&self) -> &UdevRoots {
        &self.shared.roots
    }

    /// The `LIBINPUT_FUZZ_xx` properties remembered for the device at `syspath` (see [`crate::libinput_rules`]).
    pub fn fuzz_recall(&self, syspath: &str) -> Option<Vec<(String, String)>> {
        self.shared.fuzz.lock().ok()?.get(syspath).cloned()
    }

    /// Remembers the `LIBINPUT_FUZZ_xx` properties of the device at `syspath`, as udev's database would.
    pub fn fuzz_remember(&self, syspath: &str, props: Vec<(String, String)>) {
        if let Ok(mut map) = self.shared.fuzz.lock() {
            map.insert(syspath.to_owned(), props);
        }
    }

    /// Forgets the fuzz properties of `syspath`: the device is gone or was created anew.
    pub fn fuzz_forget(&self, syspath: &str) {
        if let Ok(mut map) = self.shared.fuzz.lock() {
            map.remove(syspath);
        }
    }

    /// The sysfs root.
    pub fn sys_root(&self) -> &Path {
        &self.shared.roots.sys
    }

    /// The device node root.
    pub fn dev_root(&self) -> &Path {
        &self.shared.roots.dev
    }

    /// The udev daemon runtime directory.
    pub fn run_root(&self) -> &Path {
        &self.shared.roots.run
    }

    /// Whether a udev daemon (udevd, eudev, or a compatible one) manages
    /// devices: such daemons create a `control` socket in their runtime
    /// directory. When this is false, device properties come from sysfs and
    /// the input classification is computed by this crate.
    pub fn daemon_running(&self) -> bool {
        self.shared.roots.run.join("control").exists()
    }

    /// The directory of the daemon's device database.
    pub fn database_dir(&self) -> PathBuf {
        self.shared.roots.run.join("data")
    }
}
