// Ported from libinput 1.31.3 (MIT):
//   src/util-udev.h
// See LICENSES/libinput-MIT.txt.

use crate::util_strings::strstartswith;

pub fn udev_device_is_virtual(udev_device: &hypertk_uevent::Device) -> bool {
    strstartswith(udev_device.syspath(), "/sys/devices/virtual/input/")
}
