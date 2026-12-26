// Clean-room libudev replacement: a device (`struct udev_device`), read from
// sysfs (Documentation/ABI and the sysfs-rules document of the kernel), from
// a hotplug message, and from the udev daemon database when a daemon runs.
// No upstream file is translated.

//! Devices.

use std::cell::OnceCell;
use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};

use crate::database::{self, DbEntry};
use crate::enumerate::ListEntry;
use crate::input_class;
use crate::libinput_rules;
use crate::monitor::MonitorSource;
use crate::udev::Udev;

/// A device number (`dev_t`).
pub type Dev = rustix::fs::Dev;

/// Builds a device number from its major and minor parts.
pub fn makedev(major: u32, minor: u32) -> Dev {
    rustix::fs::makedev(major, minor)
}

/// The major part of a device number.
pub fn major(dev: Dev) -> u32 {
    rustix::fs::major(dev)
}

/// The minor part of a device number.
pub fn minor(dev: Dev) -> u32 {
    rustix::fs::minor(dev)
}

/// Where a device came from.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Origin {
    Sysfs,
    Monitor(MonitorSource),
}

/// A device, the counterpart of libudev's `struct udev_device`.
///
/// Everything beyond the path is read lazily and cached, so a `Device` is a
/// snapshot: create a new one to see later changes.
#[derive(Clone, Debug)]
pub struct Device {
    udev: Udev,
    origin: Origin,
    syspath: String,
    devpath: String,
    sysname: String,
    action: Option<String>,
    seqnum: u64,
    /// The kernel environment: the `uevent` file or the hotplug message.
    uevent: OnceCell<BTreeMap<String, String>>,
    subsystem: OnceCell<Option<String>>,
    driver: OnceCell<Option<String>>,
    devnode: OnceCell<Option<String>>,
    db: OnceCell<Option<DbEntry>>,
    properties: OnceCell<BTreeMap<String, String>>,
}

fn link_basename(path: &Path) -> Option<String> {
    let target = std::fs::read_link(path).ok()?;
    Some(target.file_name()?.to_string_lossy().into_owned())
}

fn parse_env(text: &str) -> BTreeMap<String, String> {
    text.lines()
        .filter_map(|l| l.split_once('='))
        .map(|(k, v)| (k.to_owned(), v.to_owned()))
        .collect()
}

fn split_tags(value: &str) -> impl Iterator<Item = &str> {
    value.split(':').filter(|t| !t.is_empty())
}

impl Device {
    fn with_paths(udev: &Udev, origin: Origin, syspath: String, devpath: String) -> Self {
        let last = devpath.rsplit('/').next().unwrap_or("");
        // sysfs stores a '/' in a kernel device name as '!'.
        let sysname = last.replace('!', "/");
        Self {
            udev: udev.clone(),
            origin,
            syspath,
            devpath,
            sysname,
            action: None,
            seqnum: 0,
            uevent: OnceCell::new(),
            subsystem: OnceCell::new(),
            driver: OnceCell::new(),
            devnode: OnceCell::new(),
            db: OnceCell::new(),
            properties: OnceCell::new(),
        }
    }

    /// Builds a device from a resolved sysfs path, which must lie inside the
    /// sysfs root.
    pub(crate) fn from_real_syspath(udev: &Udev, real: &Path) -> Option<Self> {
        let rel = real.strip_prefix(udev.sys_root()).ok()?;
        let devpath = format!("/{}", rel.to_string_lossy());
        if devpath == "/" {
            return None;
        }
        Some(Self::with_paths(
            udev,
            Origin::Sysfs,
            real.to_string_lossy().into_owned(),
            devpath,
        ))
    }

    /// Opens the device at `syspath` (symlinks such as `/sys/class/drm/card0`
    /// are resolved). Fails when the path lies outside the sysfs root or has
    /// no `uevent` file.
    pub fn new_from_syspath(udev: &Udev, syspath: impl AsRef<Path>) -> io::Result<Self> {
        let real = std::fs::canonicalize(syspath.as_ref())?;
        if !real.starts_with(udev.sys_root()) {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "path is outside the sysfs root",
            ));
        }
        if !real.join("uevent").is_file() {
            return Err(io::Error::new(
                io::ErrorKind::NotFound,
                "not a device: no uevent file",
            ));
        }
        Self::from_real_syspath(udev, &real).ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "the sysfs root is not a device",
            )
        })
    }

    /// Opens a device by number; `kind` is `'c'` for character and `'b'` for
    /// block devices.
    pub fn new_from_devnum(udev: &Udev, kind: char, devnum: Dev) -> io::Result<Self> {
        let class = match kind {
            'c' => "char",
            'b' => "block",
            _ => {
                return Err(io::Error::new(
                    io::ErrorKind::InvalidInput,
                    "device kind must be 'c' or 'b'",
                ));
            }
        };
        let link = udev.sys_root().join("dev").join(class).join(format!(
            "{}:{}",
            major(devnum),
            minor(devnum)
        ));
        Self::new_from_syspath(udev, link)
    }

    /// Opens a device by subsystem and kernel name.
    pub fn new_from_subsystem_sysname(
        udev: &Udev,
        subsystem: &str,
        sysname: &str,
    ) -> io::Result<Self> {
        let name = sysname.replace('/', "!");
        let sys = udev.sys_root();
        let candidates = [
            sys.join("subsystem")
                .join(subsystem)
                .join("devices")
                .join(&name),
            sys.join("bus").join(subsystem).join("devices").join(&name),
            sys.join("class").join(subsystem).join(&name),
        ];
        for candidate in candidates {
            if let Ok(dev) = Self::new_from_syspath(udev, &candidate) {
                return Ok(dev);
            }
        }
        if subsystem == "module" || subsystem == "drivers" {
            // Not devices in the device model; not supported.
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "subsystem has no devices",
            ));
        }
        Err(io::Error::new(io::ErrorKind::NotFound, "no such device"))
    }

    /// Builds a device from a decoded hotplug message. Requires `ACTION`,
    /// `DEVPATH` and `SUBSYSTEM`.
    pub fn from_properties(
        udev: &Udev,
        source: MonitorSource,
        mut props: BTreeMap<String, String>,
    ) -> Option<Self> {
        let devpath = props.get("DEVPATH")?.clone();
        // The path is joined onto the sysfs root: it must stay inside it and name a device.
        if !devpath.starts_with('/')
            || devpath.ends_with('/')
            || devpath.contains("//")
            || devpath.contains("/../")
            || devpath.ends_with("/..")
        {
            return None;
        }
        let action = props.get("ACTION")?.clone();
        let subsystem = props.get("SUBSYSTEM")?.clone();
        let syspath = format!("{}{}", udev.sys_root().to_string_lossy(), devpath);
        let mut dev = Self::with_paths(udev, Origin::Monitor(source), syspath, devpath);
        dev.action = Some(action.clone());
        dev.seqnum = props
            .get("SEQNUM")
            .and_then(|s| s.parse().ok())
            .unwrap_or(0);
        let _ = dev.subsystem.set(Some(subsystem.clone()));
        let _ = dev.driver.set(props.get("DRIVER").cloned());
        let devnode = props.get("DEVNAME").map(|n| dev.absolute_devnode(n));
        if let Some(node) = &devnode {
            props.insert("DEVNAME".to_owned(), node.clone());
        }
        let _ = dev.devnode.set(devnode);
        let _ = dev.uevent.set(props.clone());
        if matches!(action.as_str(), "add" | "remove") {
            // A device that is added or removed starts over: its kernel fuzz is not the zero we left behind.
            udev.fuzz_forget(&dev.syspath);
        }
        if source == MonitorSource::Kernel
            && !udev.daemon_running()
            && subsystem == "input"
            && action != "remove"
        {
            for (k, v) in input_class::properties_for(Path::new(&dev.syspath)) {
                props.entry(k.to_owned()).or_insert_with(|| v.to_owned());
            }
            for (k, v) in libinput_rules::rule_properties(&dev, &props) {
                props.insert(k, v);
            }
        }
        let _ = dev.properties.set(props);
        Some(dev)
    }

    fn absolute_devnode(&self, name: &str) -> String {
        if name.starts_with('/') {
            name.to_owned()
        } else {
            self.udev
                .dev_root()
                .join(name)
                .to_string_lossy()
                .into_owned()
        }
    }

    fn uevent(&self) -> &BTreeMap<String, String> {
        self.uevent.get_or_init(|| {
            let path = Path::new(&self.syspath).join("uevent");
            std::fs::read(path)
                .map(|b| parse_env(&String::from_utf8_lossy(&b)))
                .unwrap_or_default()
        })
    }

    /// A variable of the kernel environment (the `uevent` file or the hotplug message): the part of the
    /// properties that needs no computation.
    pub(crate) fn kernel_env_value(&self, key: &str) -> Option<&str> {
        self.uevent().get(key).map(String::as_str)
    }

    /// The library context.
    pub fn udev(&self) -> &Udev {
        &self.udev
    }

    /// The absolute sysfs path, e.g. `/sys/devices/pci0000:00/0000:00:02.0/drm/card0`.
    pub fn syspath(&self) -> &str {
        &self.syspath
    }

    /// The sysfs path relative to the sysfs root, starting with `/devices`.
    pub fn devpath(&self) -> &str {
        &self.devpath
    }

    /// The kernel name, e.g. `card0`.
    pub fn sysname(&self) -> &str {
        &self.sysname
    }

    /// The trailing number of the kernel name, e.g. `0` for `card0`.
    pub fn sysnum(&self) -> Option<&str> {
        let digits = self
            .sysname
            .bytes()
            .rev()
            .take_while(u8::is_ascii_digit)
            .count();
        (digits > 0).then(|| &self.sysname[self.sysname.len() - digits..])
    }

    /// The subsystem, e.g. `drm`.
    pub fn subsystem(&self) -> Option<&str> {
        self.subsystem
            .get_or_init(|| link_basename(&Path::new(&self.syspath).join("subsystem")))
            .as_deref()
    }

    /// The device type within the subsystem, e.g. `drm_minor`.
    pub fn devtype(&self) -> Option<&str> {
        self.uevent().get("DEVTYPE").map(String::as_str)
    }

    /// The bound driver, e.g. `i915`.
    pub fn driver(&self) -> Option<&str> {
        self.driver
            .get_or_init(|| {
                link_basename(&Path::new(&self.syspath).join("driver"))
                    .or_else(|| self.uevent().get("DRIVER").cloned())
            })
            .as_deref()
    }

    /// The device node, e.g. `/dev/dri/card0`.
    pub fn devnode(&self) -> Option<&str> {
        self.devnode
            .get_or_init(|| {
                self.uevent()
                    .get("DEVNAME")
                    .map(|n| self.absolute_devnode(n))
            })
            .as_deref()
    }

    /// The device number, `makedev(0, 0)` when the device has no node.
    pub fn devnum(&self) -> Dev {
        let env = self.uevent();
        if let (Some(maj), Some(min)) = (env.get("MAJOR"), env.get("MINOR"))
            && let (Ok(maj), Ok(min)) = (maj.parse(), min.parse())
        {
            return makedev(maj, min);
        }
        if self.origin == Origin::Sysfs
            && let Some(dev) = self.sysattr_value("dev")
            && let Some((maj, min)) = dev.split_once(':')
            && let (Ok(maj), Ok(min)) = (maj.parse(), min.parse())
        {
            return makedev(maj, min);
        }
        makedev(0, 0)
    }

    /// The hotplug action (`add`, `remove`, `change`, `bind`, ...) of a
    /// device received from a monitor; `None` for enumerated devices.
    pub fn action(&self) -> Option<&str> {
        self.action.as_deref()
    }

    /// The kernel sequence number of a device received from a monitor.
    pub fn seqnum(&self) -> u64 {
        self.seqnum
    }

    fn db(&self) -> Option<&DbEntry> {
        self.db
            .get_or_init(|| {
                if self.origin != Origin::Sysfs || !self.udev.daemon_running() {
                    return None;
                }
                let devnum = self.devnum();
                let ifindex = self.uevent().get("IFINDEX").and_then(|i| i.parse().ok());
                let id = database::device_id(
                    self.subsystem(),
                    &self.sysname,
                    major(devnum),
                    minor(devnum),
                    ifindex,
                )?;
                database::read(&self.udev.database_dir().join(id))
            })
            .as_ref()
    }

    /// All properties: the kernel environment, `DEVPATH`, `SUBSYSTEM`,
    /// `DEVNAME` (absolute) and, when a udev daemon runs, the properties it
    /// stored (with `TAGS`, `CURRENT_TAGS` and `DEVLINKS`); without a daemon,
    /// the computed `ID_INPUT*` classification of input devices.
    pub fn properties(&self) -> &BTreeMap<String, String> {
        self.properties.get_or_init(|| {
            let mut props = self.uevent().clone();
            props.insert("DEVPATH".to_owned(), self.devpath.clone());
            if let Some(s) = self.subsystem() {
                props.insert("SUBSYSTEM".to_owned(), s.to_owned());
            }
            if let Some(n) = self.devnode() {
                props.insert("DEVNAME".to_owned(), n.to_owned());
            }
            if self.udev.daemon_running() {
                if let Some(db) = self.db() {
                    for (k, v) in &db.properties {
                        props.insert(k.clone(), v.clone());
                    }
                    if !db.tags.is_empty() {
                        props.insert("TAGS".to_owned(), format!(":{}:", db.tags.join(":")));
                    }
                    if !db.current_tags.is_empty() {
                        props.insert(
                            "CURRENT_TAGS".to_owned(),
                            format!(":{}:", db.current_tags.join(":")),
                        );
                    }
                    if !db.devlinks.is_empty() {
                        let links: Vec<String> = db
                            .devlinks
                            .iter()
                            .map(|l| self.absolute_devnode(l))
                            .collect();
                        props.insert("DEVLINKS".to_owned(), links.join(" "));
                    }
                }
            } else if self.subsystem() == Some("input") {
                for (k, v) in input_class::properties_for(Path::new(&self.syspath)) {
                    props.entry(k.to_owned()).or_insert_with(|| v.to_owned());
                }
                // libinput's rules run last, on the classified device. Values a fixture or the kernel
                // environment already carry win.
                for (k, v) in libinput_rules::rule_properties(self, &props) {
                    props.entry(k).or_insert(v);
                }
            }
            props
        })
    }

    /// The properties as libudev list entries, sorted by name.
    pub fn properties_list_entry(&self) -> Vec<ListEntry> {
        self.properties()
            .iter()
            .map(|(k, v)| ListEntry::new(k.clone(), Some(v.clone())))
            .collect()
    }

    /// One property.
    pub fn property_value(&self, key: &str) -> Option<&str> {
        self.properties().get(key).map(String::as_str)
    }

    /// The seat: `ID_SEAT`, or [`crate::DEFAULT_SEAT`] when unset or empty.
    pub fn seat(&self) -> &str {
        self.property_value("ID_SEAT")
            .filter(|s| !s.is_empty())
            .unwrap_or(crate::DEFAULT_SEAT)
    }

    /// The tags the udev daemon attached.
    pub fn tags(&self) -> Vec<&str> {
        self.property_value("TAGS")
            .map(|t| split_tags(t).collect())
            .unwrap_or_default()
    }

    /// Whether the device has `tag`.
    pub fn has_tag(&self, tag: &str) -> bool {
        self.property_value("TAGS")
            .is_some_and(|t| split_tags(t).any(|x| x == tag))
    }

    /// Symlinks to the device node created by the udev daemon.
    pub fn devlinks(&self) -> Vec<&str> {
        self.property_value("DEVLINKS")
            .map(|l| l.split(' ').filter(|s| !s.is_empty()).collect())
            .unwrap_or_default()
    }

    /// Whether the device is ready for use. Without a udev daemon every
    /// device is; with one, a device is once the daemon has stored it in its
    /// database (devices from the daemon's monitor group always are).
    pub fn is_initialized(&self) -> bool {
        if !self.udev.daemon_running() {
            return true;
        }
        match self.origin {
            Origin::Sysfs => self.db().is_some(),
            Origin::Monitor(source) => source == MonitorSource::Udev,
        }
    }

    /// A sysfs attribute of the device: the file's contents without trailing
    /// whitespace, or the target name for a symlink such as `driver`.
    pub fn sysattr_value(&self, name: &str) -> Option<String> {
        // An absolute name would replace the device path in `join`, and `..` would leave it.
        if name.is_empty() || name.starts_with('/') || name.split('/').any(|c| c == "..") {
            return None;
        }
        let path = Path::new(&self.syspath).join(name);
        let meta = std::fs::symlink_metadata(&path).ok()?;
        if meta.file_type().is_symlink() {
            return link_basename(&path);
        }
        if meta.is_dir() {
            return None;
        }
        let bytes = std::fs::read(&path).ok()?;
        Some(String::from_utf8_lossy(&bytes).trim_end().to_owned())
    }

    /// The parent device: the nearest ancestor directory below `/devices`
    /// that has a `uevent` file.
    pub fn parent(&self) -> Option<Device> {
        let sys = self.udev.sys_root();
        let devices = sys.join("devices");
        let mut path: PathBuf = Path::new(&self.syspath).parent()?.to_path_buf();
        while path.starts_with(&devices) && path != devices {
            if path.join("uevent").is_file() {
                return Device::from_real_syspath(&self.udev, &path);
            }
            path = path.parent()?.to_path_buf();
        }
        None
    }

    /// The nearest ancestor in `subsystem` (and of `devtype`, when given).
    pub fn parent_with_subsystem_devtype(
        &self,
        subsystem: &str,
        devtype: Option<&str>,
    ) -> Option<Device> {
        let mut cur = self.parent();
        while let Some(dev) = cur {
            if dev.subsystem() == Some(subsystem) && (devtype.is_none() || dev.devtype() == devtype)
            {
                return Some(dev);
            }
            cur = dev.parent();
        }
        None
    }
}

impl PartialEq for Device {
    fn eq(&self, other: &Self) -> bool {
        self.syspath == other.syspath && self.action == other.action && self.seqnum == other.seqnum
    }
}
