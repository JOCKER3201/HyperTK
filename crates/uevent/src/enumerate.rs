// Clean-room libudev replacement: device enumeration (`struct
// udev_enumerate`) by walking the sysfs bus and class directories described
// in the kernel's sysfs documentation. No upstream file is translated.

//! Device enumeration.

use std::collections::BTreeSet;
use std::io;
use std::path::{Path, PathBuf};

use crate::device::Device;
use crate::glob::fnmatch;
use crate::udev::Udev;

/// One entry of a libudev-style list: a name and an optional value.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ListEntry {
    name: String,
    value: Option<String>,
}

impl ListEntry {
    /// A new entry.
    pub fn new(name: String, value: Option<String>) -> Self {
        Self { name, value }
    }

    /// The name; for enumerated devices, the syspath.
    pub fn name(&self) -> &str {
        &self.name
    }

    /// The value, if any.
    pub fn value(&self) -> Option<&str> {
        self.value.as_deref()
    }
}

/// A device enumerator, the counterpart of libudev's `struct udev_enumerate`.
///
/// Matches of one kind are combined with OR (subsystem, sysname, property)
/// or AND (sysattr, tag); different kinds are combined with AND. Patterns
/// are shell-style globs.
#[derive(Clone, Debug)]
pub struct Enumerate {
    udev: Udev,
    match_subsystem: Vec<String>,
    nomatch_subsystem: Vec<String>,
    match_sysname: Vec<String>,
    match_sysattr: Vec<(String, Option<String>)>,
    nomatch_sysattr: Vec<(String, Option<String>)>,
    match_property: Vec<(String, String)>,
    match_tag: Vec<String>,
    match_parent: Option<PathBuf>,
    match_is_initialized: bool,
    entries: Vec<ListEntry>,
}

impl Enumerate {
    /// A new enumerator without matches.
    pub fn new(udev: &Udev) -> Self {
        Self {
            udev: udev.clone(),
            match_subsystem: Vec::new(),
            nomatch_subsystem: Vec::new(),
            match_sysname: Vec::new(),
            match_sysattr: Vec::new(),
            nomatch_sysattr: Vec::new(),
            match_property: Vec::new(),
            match_tag: Vec::new(),
            match_parent: None,
            match_is_initialized: false,
            entries: Vec::new(),
        }
    }

    /// Only devices whose subsystem matches `subsystem`.
    pub fn add_match_subsystem(&mut self, subsystem: &str) {
        self.match_subsystem.push(subsystem.to_owned());
    }

    /// No devices whose subsystem matches `subsystem`.
    pub fn add_nomatch_subsystem(&mut self, subsystem: &str) {
        self.nomatch_subsystem.push(subsystem.to_owned());
    }

    /// Only devices whose kernel name matches `sysname`.
    pub fn add_match_sysname(&mut self, sysname: &str) {
        self.match_sysname.push(sysname.to_owned());
    }

    /// Only devices that have the attribute (with a matching value, when given).
    pub fn add_match_sysattr(&mut self, sysattr: &str, value: Option<&str>) {
        self.match_sysattr
            .push((sysattr.to_owned(), value.map(str::to_owned)));
    }

    /// No devices that have the attribute (with a matching value, when given).
    pub fn add_nomatch_sysattr(&mut self, sysattr: &str, value: Option<&str>) {
        self.nomatch_sysattr
            .push((sysattr.to_owned(), value.map(str::to_owned)));
    }

    /// Only devices with a property matching `value`.
    pub fn add_match_property(&mut self, property: &str, value: &str) {
        self.match_property
            .push((property.to_owned(), value.to_owned()));
    }

    /// Only devices with the tag.
    pub fn add_match_tag(&mut self, tag: &str) {
        self.match_tag.push(tag.to_owned());
    }

    /// Only `parent` and the devices below it.
    pub fn add_match_parent(&mut self, parent: &Device) {
        self.match_parent = Some(PathBuf::from(parent.syspath()));
    }

    /// Only initialized devices (see [`Device::is_initialized`]).
    pub fn add_match_is_initialized(&mut self) {
        self.match_is_initialized = true;
    }

    fn subsystem_allowed(&self, subsystem: &str) -> bool {
        if self.nomatch_subsystem.iter().any(|p| fnmatch(p, subsystem)) {
            return false;
        }
        self.match_subsystem.is_empty()
            || self.match_subsystem.iter().any(|p| fnmatch(p, subsystem))
    }

    fn attr_matches(dev: &Device, name: &str, value: Option<&str>) -> bool {
        match (dev.sysattr_value(name), value) {
            (None, _) => false,
            (Some(_), None) => true,
            (Some(v), Some(p)) => fnmatch(p, &v),
        }
    }

    fn device_matches(&self, dev: &Device) -> bool {
        match dev.subsystem() {
            Some(s) if self.subsystem_allowed(s) => {}
            Some(_) => return false,
            None if !self.match_subsystem.is_empty() => return false,
            None => {}
        }
        if !self.match_sysname.is_empty()
            && !self.match_sysname.iter().any(|p| fnmatch(p, dev.sysname()))
        {
            return false;
        }
        if !self
            .match_sysattr
            .iter()
            .all(|(n, v)| Self::attr_matches(dev, n, v.as_deref()))
        {
            return false;
        }
        if self
            .nomatch_sysattr
            .iter()
            .any(|(n, v)| Self::attr_matches(dev, n, v.as_deref()))
        {
            return false;
        }
        if !self.match_property.is_empty()
            && !self.match_property.iter().any(|(k, p)| {
                dev.properties()
                    .iter()
                    .any(|(pk, pv)| fnmatch(k, pk) && fnmatch(p, pv))
            })
        {
            return false;
        }
        if !self.match_tag.iter().all(|t| dev.has_tag(t)) {
            return false;
        }
        if self.match_is_initialized && !dev.is_initialized() {
            return false;
        }
        true
    }

    fn list_dir(dir: &Path) -> Vec<PathBuf> {
        let Ok(rd) = std::fs::read_dir(dir) else {
            return Vec::new();
        };
        let mut out: Vec<PathBuf> = rd.filter_map(|e| e.ok()).map(|e| e.path()).collect();
        out.sort();
        out
    }

    fn collect_subtree(dir: &Path, out: &mut BTreeSet<PathBuf>) {
        if dir.join("uevent").is_file() {
            out.insert(dir.to_path_buf());
        }
        for child in Self::list_dir(dir) {
            // Symlinks (subsystem, driver, device, ...) point elsewhere in sysfs.
            if std::fs::symlink_metadata(&child).is_ok_and(|m| m.is_dir()) {
                Self::collect_subtree(&child, out);
            }
        }
    }

    fn candidates(&self) -> BTreeSet<PathBuf> {
        let sys = self.udev.sys_root();
        let mut out = BTreeSet::new();
        if let Some(parent) = &self.match_parent {
            Self::collect_subtree(parent, &mut out);
            return out;
        }
        // Newer kernels may provide a unified /sys/subsystem; otherwise
        // devices are linked from /sys/bus/*/devices and /sys/class/*.
        let unified = sys.join("subsystem");
        let mut roots: Vec<PathBuf> = Vec::new();
        if unified.is_dir() {
            for s in Self::list_dir(&unified) {
                roots.push(s.join("devices"));
            }
        } else {
            for s in Self::list_dir(&sys.join("bus")) {
                roots.push(s.join("devices"));
            }
            roots.extend(Self::list_dir(&sys.join("class")));
        }
        for root in roots {
            let subsystem = if root.ends_with("devices") {
                root.parent().and_then(Path::file_name)
            } else {
                root.file_name()
            };
            if let Some(s) = subsystem.and_then(|s| s.to_str())
                && !self.subsystem_allowed(s)
            {
                continue;
            }
            for entry in Self::list_dir(&root) {
                if let Ok(real) = std::fs::canonicalize(&entry)
                    && real.starts_with(sys)
                    && real.join("uevent").is_file()
                {
                    out.insert(real);
                }
            }
        }
        out
    }

    /// Scans sysfs and fills the list with the syspaths of the matching
    /// devices, sorted. Fails when the sysfs root cannot be read.
    pub fn scan_devices(&mut self) -> io::Result<()> {
        std::fs::read_dir(self.udev.sys_root())?;
        let mut entries = Vec::new();
        for path in self.candidates() {
            let Some(dev) = Device::from_real_syspath(&self.udev, &path) else {
                continue;
            };
            if self.device_matches(&dev) {
                entries.push(ListEntry::new(dev.syspath().to_owned(), None));
            }
        }
        self.entries = entries;
        Ok(())
    }

    /// The result of the last scan.
    pub fn list_entries(&self) -> &[ListEntry] {
        &self.entries
    }

    /// The result of the last scan, opened as devices (devices that vanished
    /// since the scan are skipped).
    pub fn devices(&self) -> Vec<Device> {
        self.entries
            .iter()
            .filter_map(|e| Device::new_from_syspath(&self.udev, e.name()).ok())
            .collect()
    }
}
