// HyperTK test helper, no upstream counterpart: builds sysfs, devtmpfs and
// udev database fixture trees under CARGO_TARGET_TMPDIR.

#![allow(dead_code)]

use std::fs;
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};

use hypertk_uevent::input_class::Bitmap;
use hypertk_uevent::{Udev, UdevRoots};

pub struct Fixture {
    pub root: PathBuf,
    pub sys: PathBuf,
    pub dev: PathBuf,
    pub run: PathBuf,
}

impl Fixture {
    pub fn new(name: &str) -> Self {
        let root = Path::new(env!("CARGO_TARGET_TMPDIR"))
            .join("uevent-fixtures")
            .join(name);
        let _ = fs::remove_dir_all(&root);
        let f = Self {
            sys: root.join("sys"),
            dev: root.join("dev"),
            run: root.join("run-udev"),
            root,
        };
        for d in [&f.sys, &f.dev, &f.run] {
            fs::create_dir_all(d).unwrap();
        }
        fs::create_dir_all(f.sys.join("devices")).unwrap();
        f
    }

    pub fn udev(&self) -> Udev {
        Udev::with_roots(UdevRoots {
            sys: self.sys.clone(),
            dev: self.dev.clone(),
            run: self.run.clone(),
        })
    }

    pub fn path(&self, devpath: &str) -> PathBuf {
        self.sys.join(devpath.trim_start_matches('/'))
    }

    /// A device directory with a uevent file and no subsystem.
    pub fn plain(&self, devpath: &str, uevent: &str) -> PathBuf {
        let p = self.path(devpath);
        fs::create_dir_all(&p).unwrap();
        fs::write(p.join("uevent"), uevent).unwrap();
        p
    }

    /// A device in a bus (`/sys/bus/<s>/devices`) or class (`/sys/class/<s>`) subsystem.
    pub fn device(&self, devpath: &str, subsystem: &str, bus: bool, uevent: &str) -> PathBuf {
        let p = self.plain(devpath, uevent);
        let (sub_dir, entries) = if bus {
            let d = self.sys.join("bus").join(subsystem);
            (d.clone(), d.join("devices"))
        } else {
            let d = self.sys.join("class").join(subsystem);
            (d.clone(), d)
        };
        fs::create_dir_all(&entries).unwrap();
        symlink(&sub_dir, p.join("subsystem")).unwrap();
        symlink(&p, entries.join(p.file_name().unwrap())).unwrap();
        p
    }

    pub fn attr(&self, devpath: &str, name: &str, value: &str) {
        fs::write(self.path(devpath).join(name), value).unwrap();
    }

    pub fn driver(&self, devpath: &str, bus: &str, driver: &str) {
        let d = self.sys.join("bus").join(bus).join("drivers").join(driver);
        fs::create_dir_all(&d).unwrap();
        symlink(&d, self.path(devpath).join("driver")).unwrap();
    }

    pub fn devnum_link(&self, kind: &str, major: u32, minor: u32, devpath: &str) {
        let d = self.sys.join("dev").join(kind);
        fs::create_dir_all(&d).unwrap();
        symlink(self.path(devpath), d.join(format!("{major}:{minor}"))).unwrap();
    }

    /// Capability bitmaps in the order ev, key, rel, abs, sw, properties.
    pub fn capabilities(&self, devpath: &str, bits: [&[usize]; 6]) {
        let [ev, key, rel, abs, sw, prop] = bits;
        let p = self.path(devpath);
        let caps = p.join("capabilities");
        fs::create_dir_all(&caps).unwrap();
        for (name, bits) in [
            ("ev", ev),
            ("key", key),
            ("rel", rel),
            ("abs", abs),
            ("sw", sw),
        ] {
            fs::write(
                caps.join(name),
                format!("{}\n", Bitmap::from_bits(bits).to_sysfs()),
            )
            .unwrap();
        }
        fs::write(
            p.join("properties"),
            format!("{}\n", Bitmap::from_bits(prop).to_sysfs()),
        )
        .unwrap();
    }

    pub fn start_daemon(&self) {
        fs::create_dir_all(self.run.join("data")).unwrap();
        fs::write(self.run.join("control"), "").unwrap();
    }

    pub fn db(&self, id: &str, content: &str) {
        fs::write(self.run.join("data").join(id), content).unwrap();
    }
}

pub const GPU0: &str = "/devices/pci0000:00/0000:00:02.0";
pub const CARD0: &str = "/devices/pci0000:00/0000:00:02.0/drm/card0";
pub const RENDER128: &str = "/devices/pci0000:00/0000:00:02.0/drm/renderD128";
pub const CONNECTOR: &str = "/devices/pci0000:00/0000:00:02.0/drm/card0/card0-DP-1";
pub const GPU1: &str = "/devices/pci0000:00/0000:01:00.0";
pub const CARD1: &str = "/devices/pci0000:00/0000:01:00.0/drm/card1";
pub const RENDER129: &str = "/devices/pci0000:00/0000:01:00.0/drm/renderD129";
pub const KBD_INPUT: &str = "/devices/platform/i8042/serio0/input/input3";
pub const KBD_EVENT: &str = "/devices/platform/i8042/serio0/input/input3/event3";
pub const TP_INPUT: &str = "/devices/platform/i8042/serio1/input/input5";
pub const TP_EVENT: &str = "/devices/platform/i8042/serio1/input/input5/event5";
pub const MOUSE_INPUT: &str =
    "/devices/pci0000:00/0000:00:14.0/usb1/1-1/1-1:1.0/0003:046D:C077.0001/input/input6";
pub const MOUSE_EVENT: &str =
    "/devices/pci0000:00/0000:00:14.0/usb1/1-1/1-1:1.0/0003:046D:C077.0001/input/input6/event6";

/// Two GPUs with primary and render nodes, a connector, a keyboard, a
/// touchpad and a mouse.
pub fn machine(name: &str) -> Fixture {
    let f = Fixture::new(name);
    f.plain("/devices/pci0000:00", "");
    f.device(
        GPU0,
        "pci",
        true,
        "DRIVER=i915\nPCI_CLASS=30000\nPCI_ID=8086:46A6\nPCI_SLOT_NAME=0000:00:02.0\n",
    );
    f.attr(GPU0, "boot_vga", "1\n");
    f.driver(GPU0, "pci", "i915");
    f.device(
        CARD0,
        "drm",
        false,
        "MAJOR=226\nMINOR=0\nDEVNAME=dri/card0\nDEVTYPE=drm_minor\n",
    );
    f.attr(CARD0, "dev", "226:0\n");
    f.device(
        RENDER128,
        "drm",
        false,
        "MAJOR=226\nMINOR=128\nDEVNAME=dri/renderD128\nDEVTYPE=drm_minor\n",
    );
    f.device(CONNECTOR, "drm", false, "DEVTYPE=drm_connector\n");
    f.attr(CONNECTOR, "status", "connected\n");
    f.devnum_link("char", 226, 0, CARD0);
    f.devnum_link("char", 226, 128, RENDER128);

    f.device(GPU1, "pci", true, "DRIVER=amdgpu\nPCI_CLASS=30000\n");
    f.attr(GPU1, "boot_vga", "0\n");
    f.device(
        CARD1,
        "drm",
        false,
        "MAJOR=226\nMINOR=1\nDEVNAME=dri/card1\nDEVTYPE=drm_minor\n",
    );
    f.device(
        RENDER129,
        "drm",
        false,
        "MAJOR=226\nMINOR=129\nDEVNAME=dri/renderD129\nDEVTYPE=drm_minor\n",
    );

    f.plain("/devices/platform", "");
    f.device(
        "/devices/platform/i8042",
        "platform",
        true,
        "DRIVER=i8042\n",
    );
    f.device(
        "/devices/platform/i8042/serio0",
        "serio",
        true,
        "DRIVER=atkbd\n",
    );
    f.device(KBD_INPUT, "input", false, "PRODUCT=11/1/1/ab41\nNAME=\"AT Translated Set 2 keyboard\"\nPHYS=\"isa0060/serio0/input0\"\n");
    let keys: Vec<usize> = (1..=88).collect();
    f.capabilities(KBD_INPUT, [&[0, 1, 4, 17, 20], &keys, &[], &[], &[], &[]]);
    f.device(
        KBD_EVENT,
        "input",
        false,
        "MAJOR=13\nMINOR=67\nDEVNAME=input/event3\n",
    );
    f.devnum_link("char", 13, 67, KBD_EVENT);

    f.device(
        "/devices/platform/i8042/serio1",
        "serio",
        true,
        "DRIVER=psmouse\n",
    );
    f.device(
        TP_INPUT,
        "input",
        false,
        "NAME=\"SynPS/2 Synaptics TouchPad\"\n",
    );
    f.capabilities(
        TP_INPUT,
        [
            &[0, 1, 3],
            &[0x110, 0x145, 0x14a, 0x14d, 0x14e],
            &[],
            &[0, 1, 0x18, 0x2f, 0x35, 0x36, 0x39],
            &[],
            &[0, 2],
        ],
    );
    f.device(
        TP_EVENT,
        "input",
        false,
        "MAJOR=13\nMINOR=69\nDEVNAME=input/event5\n",
    );

    f.plain(
        "/devices/pci0000:00/0000:00:14.0/usb1/1-1/1-1:1.0/0003:046D:C077.0001",
        "",
    );
    f.device(
        MOUSE_INPUT,
        "input",
        false,
        "NAME=\"Logitech USB Optical Mouse\"\n",
    );
    f.capabilities(
        MOUSE_INPUT,
        [
            &[0, 1, 2, 4],
            &[0x110, 0x111, 0x112],
            &[0, 1, 8],
            &[],
            &[],
            &[],
        ],
    );
    f.device(
        MOUSE_EVENT,
        "input",
        false,
        "MAJOR=13\nMINOR=70\nDEVNAME=input/event6\n",
    );
    f
}
