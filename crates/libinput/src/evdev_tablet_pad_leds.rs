// Ported from libinput 1.31.3 (MIT):
//   src/evdev-tablet-pad-leds.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: libwacom is not ported (rule 13). Everything upstream puts under `#ifdef HAVE_LIBWACOM` that
// PORT: needs the libwacom database (`pad_init_leds_from_libwacom`, `pad_fetch_group_index`,
// PORT: `pad_find_button_group`, `pad_button_target_mode`) is not ported, so `pad_init_leds` always
// PORT: takes the fallback group path. The LED and toggle-button building blocks that do not call
// PORT: libwacom (`pad_led_new`, `pad_add_mode_group`, ...) are ported and ready for that path.
// PORT: `struct pad_led_group` (the mode group plus its lists) is the `PadLedGroup` stored in the
// PORT: group's `backend` slot; `group->base.link` is the dispatch's `mode_groups` vector.
// PORT: the LED brightness fds come from `open_restricted` as raw fds; they are borrowed through
// PORT: `BorrowedFd::borrow_raw` for the read, the same way libinput.rs polls its sources.

use crate::evdev::EvdevDevice;
use crate::evdev_tablet::EvdevHost;
use crate::evdev_tablet_pad::PadDispatch;
use crate::libinput::{
    LibinputButtonState, close_restricted, libinput_device_get_context,
    libinput_tablet_pad_mode_group_button_is_toggle, open_restricted,
};
use crate::libinput_private::{Libinput, LibinputTabletPadModeGroup};
use crate::util_bits::bit;
use hyperwm_utils::memory::{Mut, Sp, Wp, make_shared};
use std::any::Any;
use std::os::fd::{BorrowedFd, RawFd};
use std::rc::Rc;

/// `enum pad_toggle_button_target_mode`: `MODE_NEXT` is -1, the others are the mode index.
pub const MODE_NEXT: i32 = -1;
pub const MODE_0: i32 = 0;
pub const MODE_1: i32 = 1;
pub const MODE_2: i32 = 2;
pub const MODE_3: i32 = 3;

/// `struct pad_mode_toggle_button`
#[derive(Clone, Copy, Debug)]
pub struct PadModeToggleButton {
    pub button_index: u32,
    pub target_mode: i32,
}

/// `struct pad_mode_led`
#[derive(Clone, Copy, Debug)]
pub struct PadModeLed {
    /// /sys/devices/..../input1235/input1235::wacom-led_0.1/brightness
    pub brightness_fd: RawFd,
    pub mode_idx: i32,
}

/// The part of `struct pad_led_group` after the embedded `base`.
#[derive(Default)]
pub struct PadLedGroup {
    pub led_list: Mut<Vec<PadModeLed>>,
    pub toggle_button_list: Mut<Vec<PadModeToggleButton>>,
}

fn led_group_of(g: &LibinputTabletPadModeGroup) -> Option<Rc<PadLedGroup>> {
    let backend: Rc<dyn Any> = g.backend.get()?;
    backend.downcast::<PadLedGroup>().ok()
}

/// Returns the lit mode or a negative errno.
fn pad_led_group_get_mode(group: &PadLedGroup) -> i32 {
    for led in group.led_list.snapshot() {
        // PORT: borrowed for the duration of this read; the fd stays owned by the interface.
        let fd = unsafe { BorrowedFd::borrow_raw(led.brightness_fd) };
        if let Err(e) = rustix::fs::seek(fd, rustix::fs::SeekFrom::Start(0)) {
            return -e.raw_os_error();
        }

        let mut buf = [0u8; 3];
        let n = match rustix::io::read(fd, &mut buf) {
            Ok(n) => n,
            Err(e) => return -e.raw_os_error(),
        };

        let text = String::from_utf8_lossy(&buf[..n]).into_owned();
        // sscanf(buf, "%u\n", &brightness)
        let digits: String = text
            .trim_start()
            .chars()
            .take_while(|c| c.is_ascii_digit())
            .collect();
        let Ok(brightness) = digits.parse::<u32>() else {
            return -(rustix::io::Errno::INVAL.raw_os_error());
        };

        // Assumption: only one LED lit up at any time
        if brightness != 0 {
            return led.mode_idx;
        }
    }

    // Wacom PTH-660 doesn't light up any LEDs
    // until the button is pressed, so let's assume mode 0
    0
}

fn pad_led_destroy(libinput: &Libinput, led: &PadModeLed) {
    if led.brightness_fd != -1 {
        close_restricted(libinput, led.brightness_fd);
    }
}

/// `pad_led_new`: the `path` is `<prefix><group>.<mode>/brightness`.
#[allow(dead_code)]
fn pad_led_new(
    libinput: &Libinput,
    prefix: &str,
    group: u32,
    mode: i32,
) -> Result<PadModeLed, i32> {
    let path = format!("{prefix}{group}.{mode}/brightness");

    let fd = open_restricted(
        libinput,
        &path,
        (rustix::fs::OFlags::RDONLY | rustix::fs::OFlags::NONBLOCK | rustix::fs::OFlags::CLOEXEC)
            .bits() as i32,
    );
    if fd < 0 {
        return Err(fd);
    }

    Ok(PadModeLed {
        brightness_fd: fd,
        mode_idx: mode,
    })
}

/// `pad_led_group_destroy`: the group's destructor callback.
fn pad_led_group_destroy(libinput: &Wp<Libinput>, g: &LibinputTabletPadModeGroup) {
    let Some(group) = led_group_of(g) else { return };

    group.toggle_button_list.clear();

    let leds = group.led_list.snapshot();
    group.led_list.clear();
    if let Some(libinput) = libinput.try_pin() {
        for led in leds {
            pad_led_destroy(&libinput, &led);
        }
    }
}

fn pad_group_new(
    pad: &PadDispatch,
    device: &EvdevDevice,
    group_index: u32,
    num_modes: u32,
) -> Sp<LibinputTabletPadModeGroup> {
    let libinput = libinput_device_get_context(device);
    let backend: Rc<dyn Any> = Rc::new(PadLedGroup::default());
    let _ = pad;

    make_shared(LibinputTabletPadModeGroup {
        device: device.base.self_.get(),
        user_data: Mut::new(None),
        index: group_index,
        num_modes,
        current_mode: Mut::new(0),
        button_mask: Mut::new(0),
        ring_mask: Mut::new(0),
        strip_mask: Mut::new(0),
        dial_mask: Mut::new(0),
        toggle_button_mask: Mut::new(0),
        destroy: Mut::new(Some(Rc::new(move |g: &LibinputTabletPadModeGroup| {
            pad_led_group_destroy(&libinput, g)
        }))),
        backend: Mut::new(Some(backend)),
    })
}

fn pad_get_mode_group(pad: &PadDispatch, index: u32) -> Sp<LibinputTabletPadModeGroup> {
    for group in pad.mode_groups.snapshot() {
        if group.index == index {
            return group;
        }
    }

    Sp::null()
}

/// `pad_led_group_add_toggle_button`
#[allow(dead_code)]
fn pad_led_group_add_toggle_button(
    group: &LibinputTabletPadModeGroup,
    button_index: u32,
    mode: i32,
) -> i32 {
    let Some(led_group) = led_group_of(group) else {
        return -1;
    };

    led_group.toggle_button_list.push(PadModeToggleButton {
        button_index,
        target_mode: mode,
    });
    group
        .toggle_button_mask
        .set(group.toggle_button_mask.get() | bit(button_index));
    group
        .button_mask
        .set(group.button_mask.get() | bit(button_index));

    0
}

/// `pad_led_get_sysfs_base_path`
#[allow(dead_code)]
fn pad_led_get_sysfs_base_path(device: &EvdevDevice) -> Option<String> {
    let udev_device = &device.udev_device;

    // For testing purposes only allow for a base path set through a
    // udev rule. We still expect the normal directory hierarchy inside
    if let Some(test_path) = udev_device.property_value("LIBINPUT_TEST_TABLET_PAD_SYSFS_PATH") {
        return Some(test_path.to_owned());
    }

    let parent = udev_device.parent_with_subsystem_devtype("input", None)?;

    Some(format!("{}/{}::wacom-", parent.syspath(), parent.sysname()))
}

/// `pad_add_mode_group`: returns a negative errno on failure.
#[allow(dead_code, clippy::too_many_arguments)]
fn pad_add_mode_group(
    pad: &PadDispatch,
    device: &EvdevDevice,
    group_index: u32,
    nmodes: u32,
    button_index: u32,
    mode: i32,
    ring_mask: u32,
    strip_mask: u32,
    dial_mask: u32,
    create_leds: bool,
) -> i32 {
    let li = crate::evdev::evdev_libinput_context(device);

    // syspath is /sys/class/leds/input1234/input12345::wacom-" and
    // only needs the group + mode appended
    let Some(syspath) = pad_led_get_sysfs_base_path(device) else {
        return -(rustix::io::Errno::NOMEM.raw_os_error());
    };

    let group = pad_group_new(pad, device, group_index, nmodes);
    group.ring_mask.set(ring_mask);
    group.strip_mask.set(strip_mask);
    group.dial_mask.set(dial_mask);
    group
        .button_mask
        .set(group.button_mask.get() | bit(button_index));

    let mut rc = pad_led_group_add_toggle_button(&group, button_index, mode);

    let led_group = led_group_of(&group).expect("group backend");
    if rc >= 0 {
        let mut mode_idx = 0;
        while create_leds && (mode_idx as u32) < nmodes {
            match pad_led_new(&li, &syspath, group_index, mode_idx) {
                Ok(led) => led_group.led_list.push(led),
                Err(e) => {
                    rc = e;
                    break;
                }
            }
            mode_idx += 1;
        }
    }

    if rc >= 0 && create_leds {
        rc = pad_led_group_get_mode(&led_group);
    }

    if rc >= 0 {
        pad.mode_groups.push(group);
        return 0;
    }

    pad_led_group_destroy(&libinput_device_get_context(device), &group);
    rc
}

/// `pad_init_fallback_group`
fn pad_init_fallback_group(pad: &PadDispatch, device: &EvdevDevice) -> i32 {
    let group = pad_group_new(pad, device, 0, 1);

    // If we only have one group, all buttons/strips/rings are part of
    // that group. We rely on the other layers to filter out invalid
    // indices
    group.button_mask.set(u32::MAX);
    group.strip_mask.set(u32::MAX);
    group.ring_mask.set(u32::MAX);
    group.dial_mask.set(u32::MAX);
    group.toggle_button_mask.set(0);

    pad.mode_groups.borrow_mut().insert(0, group); // leaf: `list_insert` puts the group at the head

    0
}

/// `pad_init_leds`
pub fn pad_init_leds(pad: &PadDispatch, device: &EvdevDevice) -> i32 {
    pad.mode_groups.clear();

    let nbuttons = pad.state.borrow().nbuttons;
    if nbuttons > 32 {
        crate::evdev_log_bug_libinput!(device, "Too many pad buttons for modes {}\n", nbuttons);
        return 1;
    }

    // If libwacom fails, we init one fallback group anyway
    // PORT: `rc = pad_init_leds_from_libwacom(...)` is not ported (no libwacom), upstream's `rc` stays 1 here.
    pad_init_fallback_group(pad, device)
}

/// `pad_destroy_leds`
pub fn pad_destroy_leds(pad: &PadDispatch) {
    // each group is unref'ed; the group destructor closes the LED fds
    pad.mode_groups.clear();
}

/// `pad_button_update_mode`
pub fn pad_button_update_mode(
    g: &Sp<LibinputTabletPadModeGroup>,
    button_index: u32,
    state: LibinputButtonState,
) {
    let mut rc: i32 = -19; // -ENODEV

    if state != LibinputButtonState::Pressed {
        return;
    }

    if libinput_tablet_pad_mode_group_button_is_toggle(g, button_index) == 0 {
        return;
    }

    // PORT: `group` is the `pad_led_group` container of `g`; a group without a backend has no lists.
    let Some(group) = led_group_of(g) else { return };

    if group.led_list.is_empty() {
        for button in group.toggle_button_list.snapshot() {
            if button.button_index == button_index {
                if button.target_mode == MODE_NEXT {
                    let nmodes = g.num_modes;
                    rc = ((g.current_mode.get() + 1) % nmodes) as i32;
                } else {
                    rc = button.target_mode;
                }
                break;
            }
        }
    } else {
        rc = pad_led_group_get_mode(&group);
    }
    if rc >= 0 {
        g.current_mode.set(rc as u32);
    }
}

/// `evdev_device_tablet_pad_get_num_mode_groups`
pub fn evdev_device_tablet_pad_get_num_mode_groups(device: &EvdevDevice) -> i32 {
    if !device.dev_seat_cap_tablet_pad() {
        return -1;
    }

    let pad = device.pad_dispatch();
    pad.mode_groups.len() as i32
}

/// `evdev_device_tablet_pad_get_mode_group`: a null pointer where upstream returns NULL.
pub fn evdev_device_tablet_pad_get_mode_group(
    device: &EvdevDevice,
    index: u32,
) -> Sp<LibinputTabletPadModeGroup> {
    if !device.dev_seat_cap_tablet_pad() {
        return Sp::null();
    }

    if index >= evdev_device_tablet_pad_get_num_mode_groups(device) as u32 {
        return Sp::null();
    }

    let pad = device.pad_dispatch();
    pad_get_mode_group(&pad, index)
}
