//! HyperTK, no upstream counterpart: LEDs and the torch, written from the
//! kernel's LED class (`Documentation/leds/leds-class.rst`: `brightness`,
//! `max_brightness`; `leds-class-flash.rst`: flash LEDs named
//! `<device>:flash` or `<device>:torch` with `flash_*` files). Owner:
//! svc-hardware.
//!
//! The torch rules are the QML shell's `Core/js/torch.js` (Apache-2.0,
//! hyper-shell; its tests `tests/qml/tst_torch.qml` give the expected
//! answers): a LED is a torch when its name ends in `:torch` or `:flash`, or
//! its directory has a `flash_strobe` file ([`is_torch`]); the torch to use
//! is the first such LED in name order ([`pick_torch`], writable or, with
//! logind, any). LED brightness changes raise no uevent: [`Led`] reads the
//! file on every [`Led::brightness`] call.
//!
//! The replacement of the QML shell's LED listing command (`Core/Torch.qml`).

use std::fmt;
use std::io;
use std::path::PathBuf;
use std::rc::Rc;

use rustix::fs::Access;

use crate::brightness::BrightnessWriter;
use crate::error::Error;
use crate::roots::Roots;
use crate::sysfs;

/// A LED as listed.
#[derive(Clone, PartialEq, Eq, Debug)]
pub struct LedInfo {
    /// The directory name (logind's `name`).
    pub name: String,
    /// The names of the files in its directory, sorted.
    pub files: Vec<String>,
    /// Whether `brightness` is writable by this process.
    pub writable: bool,
    /// `max_brightness`.
    pub max_brightness: u32,
    /// `brightness`.
    pub brightness: u32,
}

/// The LEDs under `<sys>/class/leds`, in name order; an empty list when the
/// directory is missing. As the QML shell's listing does, a `max_brightness`
/// that is missing, unreadable or zero counts as 1 and a missing
/// `brightness` as 0.
pub fn list_leds(roots: &Roots) -> io::Result<Vec<LedInfo>> {
    let class = roots.class("leds");
    let mut list = Vec::new();
    for name in sysfs::entry_names(&class)? {
        let dir = class.join(&name);
        let files = match sysfs::entry_names(&dir) {
            Ok(files) => files,
            Err(error) => {
                log::debug!("led {name}: cannot list its files: {error}");
                continue;
            }
        };
        let mut files = files;
        files.sort();
        let brightness_file = dir.join("brightness");
        let writable = rustix::fs::access(&brightness_file, Access::WRITE_OK).is_ok();
        let max_brightness = match sysfs::read_u32(&dir.join("max_brightness")) {
            Ok(0) | Err(_) => 1,
            Ok(max) => max,
        };
        let brightness = sysfs::read_u32(&brightness_file).unwrap_or(0);
        list.push(LedInfo {
            name,
            files,
            writable,
            max_brightness,
            brightness,
        });
    }
    Ok(list)
}

/// `torch.js` `isTorch`.
pub fn is_torch(name: &str, files: &[String]) -> bool {
    name.ends_with(":torch")
        || name.ends_with(":flash")
        || files.iter().any(|file| file == "flash_strobe")
}

/// `torch.js` `pickTorch`: the first torch LED that is writable, or any
/// torch LED when `writable_only` is false (logind writes it).
pub fn pick_torch(leds: &[LedInfo], writable_only: bool) -> Option<&LedInfo> {
    leds.iter()
        .find(|led| (led.writable || !writable_only) && is_torch(&led.name, &led.files))
}

struct Inner {
    name: String,
    dir: PathBuf,
    max_brightness: u32,
}

/// One LED. Cheap to clone; `!Send`.
#[derive(Clone)]
pub struct Led {
    inner: Rc<Inner>,
}

impl fmt::Debug for Led {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Led")
            .field("name", &self.inner.name)
            .field("max_brightness", &self.inner.max_brightness)
            .finish()
    }
}

impl Led {
    /// Opens `<sys>/class/leds/<name>`.
    pub fn open(roots: &Roots, name: &str) -> io::Result<Led> {
        if name.is_empty() || name.contains('/') || name == "." || name == ".." {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                format!("not a LED name: {name:?}"),
            ));
        }
        let dir = roots.class("leds").join(name);
        let max_brightness = match sysfs::read_u32(&dir.join("max_brightness"))? {
            0 => 1,
            max => max,
        };
        Ok(Led {
            inner: Rc::new(Inner {
                name: name.to_owned(),
                dir,
                max_brightness,
            }),
        })
    }

    /// The name.
    pub fn name(&self) -> String {
        self.inner.name.clone()
    }

    /// `max_brightness`.
    pub fn max_brightness(&self) -> u32 {
        self.inner.max_brightness
    }

    /// `brightness`, read now.
    pub fn brightness(&self) -> io::Result<u32> {
        sysfs::read_u32(&self.inner.dir.join("brightness"))
    }

    /// Sets the brightness (clamped) through `writer`.
    pub async fn set(&self, value: u32, writer: &BrightnessWriter) -> Result<(), Error> {
        let value = value.min(self.inner.max_brightness);
        writer.write("leds", &self.inner.name, value).await
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn led(name: &str, files: &[&str], writable: bool) -> LedInfo {
        LedInfo {
            name: name.to_owned(),
            files: files.iter().map(|file| (*file).to_owned()).collect(),
            writable,
            max_brightness: 1,
            brightness: 0,
        }
    }

    fn files(names: &[&str]) -> Vec<String> {
        names.iter().map(|name| (*name).to_owned()).collect()
    }

    // tests/qml/tst_torch.qml `test_isTorch`.
    #[test]
    fn torches_by_name_or_strobe_file() {
        assert!(is_torch("white:torch", &files(&["brightness"])));
        assert!(is_torch("led0:flash", &[]));
        assert!(is_torch(
            "camera-led",
            &files(&["brightness", "flash_strobe"])
        ));
        assert!(!is_torch("input3::capslock", &files(&["brightness"])));
        assert!(!is_torch("torchlight", &files(&["brightness"])));
        assert!(!is_torch("", &[]));
    }

    // tests/qml/tst_torch.qml `test_pickTorch`.
    #[test]
    fn the_first_writable_torch_is_picked() {
        let leds = vec![
            led("a:torch", &["brightness"], false),
            led("b:flash", &["brightness"], true),
            led("c::kbd", &["brightness"], true),
        ];
        assert_eq!(
            pick_torch(&leds, true).map(|led| led.name.as_str()),
            Some("b:flash")
        );
        // With logind any torch will do: the first.
        assert_eq!(
            pick_torch(&leds, false).map(|led| led.name.as_str()),
            Some("a:torch")
        );
        assert_eq!(pick_torch(&leds[2..], true), None);
        assert_eq!(pick_torch(&leds[2..], false), None);
        assert_eq!(pick_torch(&[], true), None);
    }
}
