//! HyperTK, no upstream counterpart: backlights, written from the kernel's
//! sysfs ABI (`Documentation/ABI/stable/sysfs-class-backlight`:
//! `brightness`, `actual_brightness`, `max_brightness`, `type` = `firmware`,
//! `platform` or `raw`). Owner: svc-hardware.
//!
//! - [`list_backlights`] reads `<sys>/class/backlight/*` (entries are links
//!   into the device tree; followed). The preferred one
//!   ([`Backlight::open_preferred`]): `firmware` before `platform` before
//!   `raw` (the order of the ABI document's description: a firmware
//!   interface knows the panel best), ties by name.
//! - A [`Backlight`] reads `max_brightness` once, and `brightness` and
//!   `actual_brightness` at open and whenever a `change` uevent of the
//!   `backlight` subsystem with its `DEVPATH` arrives (and after its own
//!   writes); subscribers get the new `brightness` when it differs.
//! - [`Backlight::set`] clamps to `0..=max` and writes through the
//!   [`BrightnessWriter`]; the value is re-read afterwards (the hardware may
//!   round).
//! - The replacement of the QML shell's `brightnessctl` (the Osd's
//!   `Backlight.qml`; hyper-shell-rust's PORT-MAP section 3).

use std::cell::Cell;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};
use std::rc::Rc;

use hypertk_core::Subscription;

use crate::brightness::BrightnessWriter;
use crate::callbacks::Callbacks;
use crate::error::Error;
use crate::roots::Roots;
use crate::sysfs;
use crate::uevent::Uevents;

/// `type`.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub enum BacklightKind {
    /// `firmware`.
    Firmware,
    /// `platform`.
    Platform,
    /// `raw`.
    Raw,
    /// Missing or anything else.
    Unknown,
}

impl BacklightKind {
    fn parse(text: &str) -> BacklightKind {
        match text {
            "firmware" => BacklightKind::Firmware,
            "platform" => BacklightKind::Platform,
            "raw" => BacklightKind::Raw,
            _ => BacklightKind::Unknown,
        }
    }

    /// The position in the preferred order.
    fn rank(self) -> u8 {
        match self {
            BacklightKind::Firmware => 0,
            BacklightKind::Platform => 1,
            BacklightKind::Raw => 2,
            BacklightKind::Unknown => 3,
        }
    }
}

/// A backlight as listed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct BacklightInfo {
    /// The directory name (logind's `name`).
    pub name: String,
    /// `type`.
    pub kind: BacklightKind,
    /// `max_brightness`.
    pub max_brightness: u32,
}

/// The backlights under `<sys>/class/backlight`, preferred first (module
/// docs); an empty list when the directory is missing. A directory without a
/// readable `max_brightness` is not a usable backlight and is skipped.
pub fn list_backlights(roots: &Roots) -> io::Result<Vec<BacklightInfo>> {
    let class = roots.class("backlight");
    let mut list = Vec::new();
    for name in sysfs::entry_names(&class)? {
        let dir = class.join(&name);
        let max_brightness = match sysfs::read_u32(&dir.join("max_brightness")) {
            Ok(max) => max,
            Err(error) => {
                log::debug!("backlight {name}: no usable max_brightness: {error}");
                continue;
            }
        };
        list.push(BacklightInfo {
            name,
            kind: read_kind(&dir),
            max_brightness,
        });
    }
    // The names are in order already and the sort is stable.
    list.sort_by_key(|info| info.kind.rank());
    Ok(list)
}

fn read_kind(dir: &Path) -> BacklightKind {
    sysfs::read_trimmed(&dir.join("type"))
        .map(|text| BacklightKind::parse(&text))
        .unwrap_or(BacklightKind::Unknown)
}

struct Inner {
    name: String,
    dir: PathBuf,
    kind: BacklightKind,
    max_brightness: u32,
    brightness: Cell<u32>,
    actual_brightness: Cell<u32>,
    callbacks: Rc<Callbacks<u32>>,
    // Unsubscribes from the uevents when the backlight is dropped.
    uevent_subscription: Cell<Option<Subscription>>,
}

impl Inner {
    fn refresh(&self) -> io::Result<()> {
        let brightness = sysfs::read_u32(&self.dir.join("brightness"))?;
        // `actual_brightness` is optional in the ABI; the requested value
        // stands in for it.
        let actual = sysfs::read_u32(&self.dir.join("actual_brightness")).unwrap_or(brightness);
        self.actual_brightness.set(actual);
        if self.brightness.replace(brightness) != brightness {
            self.callbacks.emit(&brightness);
        }
        Ok(())
    }
}

/// One backlight, kept current. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct Backlight {
    inner: Rc<Inner>,
}

impl fmt::Debug for Backlight {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Backlight")
            .field("name", &self.inner.name)
            .field("brightness", &self.inner.brightness.get())
            .field("max_brightness", &self.inner.max_brightness)
            .finish()
    }
}

impl Backlight {
    /// Opens `<sys>/class/backlight/<name>`; changes come from `uevents`.
    pub fn open(roots: &Roots, name: &str, uevents: &Uevents) -> io::Result<Backlight> {
        if name.is_empty() || name.contains('/') || name == "." || name == ".." {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("not a backlight name: {name:?}"),
            ));
        }
        let dir = roots.class("backlight").join(name);
        let max_brightness = sysfs::read_u32(&dir.join("max_brightness"))?;
        let inner = Rc::new(Inner {
            name: name.to_owned(),
            kind: read_kind(&dir),
            dir,
            max_brightness,
            brightness: Cell::new(0),
            actual_brightness: Cell::new(0),
            callbacks: Callbacks::new(),
            uevent_subscription: Cell::new(None),
        });
        inner.refresh()?;
        let weak = Rc::downgrade(&inner);
        let wanted = name.to_owned();
        let subscription = uevents.subscribe(Some("backlight"), move |event| {
            let Some(inner) = weak.upgrade() else { return };
            // A synthetic event (no DEVPATH) means events were lost.
            let ours = event.devpath.is_empty() || devpath_is(&event.devpath, &wanted);
            if event.action == "change"
                && ours
                && let Err(error) = inner.refresh()
            {
                log::warn!("backlight {}: {error}", inner.name);
            }
        });
        inner.uevent_subscription.set(Some(subscription));
        Ok(Backlight { inner })
    }

    /// The preferred backlight, if any.
    pub fn open_preferred(roots: &Roots, uevents: &Uevents) -> io::Result<Option<Backlight>> {
        match list_backlights(roots)?.first() {
            Some(info) => Backlight::open(roots, &info.name, uevents).map(Some),
            None => Ok(None),
        }
    }

    /// The name.
    pub fn name(&self) -> String {
        self.inner.name.clone()
    }

    /// `type`.
    pub fn kind(&self) -> BacklightKind {
        self.inner.kind
    }

    /// `max_brightness`.
    pub fn max_brightness(&self) -> u32 {
        self.inner.max_brightness
    }

    /// `brightness` (the requested value).
    pub fn brightness(&self) -> u32 {
        self.inner.brightness.get()
    }

    /// `actual_brightness` (what the hardware has).
    pub fn actual_brightness(&self) -> u32 {
        self.inner.actual_brightness.get()
    }

    /// `brightness / max_brightness` (0 when the maximum is 0).
    pub fn fraction(&self) -> f64 {
        match self.inner.max_brightness {
            0 => 0.0,
            max => f64::from(self.inner.brightness.get()) / f64::from(max),
        }
    }

    /// Reads the files again (subscribers run when `brightness` changed).
    pub fn refresh(&self) -> io::Result<()> {
        self.inner.refresh()
    }

    /// Sets the brightness (clamped) through `writer`.
    pub async fn set(&self, value: u32, writer: &BrightnessWriter) -> Result<(), Error> {
        let value = value.min(self.inner.max_brightness);
        writer.write("backlight", &self.inner.name, value).await?;
        self.inner.refresh()?;
        Ok(())
    }

    /// Calls `callback` with each new `brightness`.
    pub fn subscribe(&self, callback: impl FnMut(&u32) + 'static) -> Subscription {
        self.inner.callbacks.subscribe(callback)
    }
}

/// Whether `devpath` ends in `backlight/<name>`.
fn devpath_is(devpath: &str, name: &str) -> bool {
    let path = Path::new(devpath);
    path.file_name().is_some_and(|last| last == name)
        && path
            .parent()
            .and_then(Path::file_name)
            .is_some_and(|parent| parent == "backlight")
}

#[cfg(test)]
mod tests {
    use hypertk_core::EventLoop;
    use hypertk_core::testing::ShortTempDir;
    use rustix::net::{AddressFamily, SocketFlags, SocketType};

    use super::*;

    /// Lost uevents (`ENOBUFS`) make the backlight read its files again.
    #[test]
    fn lost_uevents_make_a_backlight_read_again() {
        let _event_loop = EventLoop::new().unwrap();
        let dir = ShortTempDir::new("blsync").unwrap();
        let device = dir.path().join("class/backlight/panel");
        std::fs::create_dir_all(&device).unwrap();
        std::fs::write(device.join("max_brightness"), "10\n").unwrap();
        std::fs::write(device.join("brightness"), "4\n").unwrap();
        let roots = Roots::new(dir.path(), dir.path());
        let (ours, _kernel) = rustix::net::socketpair(
            AddressFamily::UNIX,
            SocketType::DGRAM,
            SocketFlags::CLOEXEC,
            None,
        )
        .unwrap();
        let uevents = Uevents::from_fd(ours).unwrap();
        let backlight = Backlight::open(&roots, "panel", &uevents).unwrap();
        assert_eq!(backlight.brightness(), 4);
        // The file's contents without a kernel event: nothing happens.
        std::fs::write(device.join("brightness"), "6\n").unwrap();
        assert_eq!(backlight.brightness(), 4);
        uevents.resynchronise();
        assert_eq!(backlight.brightness(), 6);
        // Without a `brightness` file the read fails and the value stays.
        std::fs::remove_file(device.join("brightness")).unwrap();
        uevents.resynchronise();
        assert_eq!(backlight.brightness(), 6);
    }

    #[test]
    fn a_devpath_is_ours_when_it_ends_in_backlight_and_the_name() {
        assert!(devpath_is(
            "/devices/pci0000:00/0000:00:02.0/backlight/acpi_video0",
            "acpi_video0"
        ));
        assert!(!devpath_is(
            "/devices/pci0000:00/0000:00:02.0/backlight/intel_backlight",
            "acpi_video0"
        ));
        assert!(!devpath_is("/devices/leds/acpi_video0", "acpi_video0"));
        assert!(!devpath_is("", "acpi_video0"));
    }
}
