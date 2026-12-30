// Ported from libinput 1.31.3 (MIT):
//   src/evdev-tablet-pad.h
//   src/evdev-tablet-pad.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: libwacom is read by the `libwacom` module (its data files, no C library): the button order, the
// PORT: left-handed setting and the mode groups (see evdev_tablet_pad_leds.rs). Without an entry the buttons come
// PORT: from the kernel numbering and the LED groups from the fallback group.
// PORT: `struct pad_dispatch` is `PadDispatch` (`Sp`); its plain data is in `state: Mut<PadState>` and the
// PORT: dispatch interface (`pad_interface`) is the public methods `process`, `suspend` and `destroy`,
// PORT: which the evdev-fallback unit's `EvdevDispatch` trait delegates to at integration.
// PORT: the `evdev_device_tablet_pad_*` queries are free functions here; evdev.rs forwards to them.
// PORT: `struct button_state` is `ButtonState` of evdev_tablet.rs (same layout upstream).

use crate::evdev::{EvdevDevice, EvdevDispatch, EvdevDispatchSendevents, EvdevDispatchType};
use crate::evdev_frame::{
    EVDEV_ABS_MISC, EVDEV_ABS_RX, EVDEV_ABS_RY, EVDEV_ABS_THROTTLE, EVDEV_ABS_WHEEL, EVDEV_KEY_ESC,
    EVDEV_KEY_MAX, EVDEV_REL_DIAL, EVDEV_REL_HWHEEL, EVDEV_REL_HWHEEL_HI_RES, EVDEV_REL_WHEEL,
    EVDEV_REL_WHEEL_HI_RES, EvdevEvent, EvdevFrame, EvdevUsage, evdev_event_get_code_name,
    evdev_event_type, evdev_frame_get_events, evdev_usage_as_uint32_t, evdev_usage_code,
    evdev_usage_enum, evdev_usage_from, evdev_usage_le, evdev_usage_next,
};
use crate::evdev_tablet::{
    ABS_MISC, ABS_RX, ABS_RY, ABS_THROTTLE, ABS_WHEEL, ButtonState, EV_ABS, EV_KEY, EV_MSC, EV_REL,
    EV_SYN, EvdevHost, REL_WHEEL, VENDOR_ID_WACOM,
};
use crate::evdev_tablet_pad_leds::{pad_button_update_mode, pad_destroy_leds, pad_init_leds};
use crate::libinput::{
    LibinputButtonState, LibinputKeyState, LibinputTabletPadRingAxisSource,
    LibinputTabletPadStripAxisSource, libinput_tablet_pad_mode_group_has_button,
    libinput_tablet_pad_mode_group_has_dial, libinput_tablet_pad_mode_group_has_ring,
    libinput_tablet_pad_mode_group_has_strip, tablet_pad_notify_button, tablet_pad_notify_dial,
    tablet_pad_notify_key, tablet_pad_notify_ring, tablet_pad_notify_strip,
};
use crate::libinput_private::{KEY_CNT, Libinput, LibinputTabletPadModeGroup, PadButton};
use crate::libwacom::WacomDevice;
use crate::timer::libinput_now;
use crate::util_bits::{bit, bit_is_set, clear_bit, set_bit};
use crate::util_input_event::{InputAbsinfo, absinfo_normalize_value, absinfo_range};
use crate::util_ratelimit::{Ratelimit, ratelimit_init};
use crate::util_time::{Usec, usec_from_hours, usec_from_seconds};
use hyperwm_utils::memory::{Mut, Object, Sp, make_shared};
use hyperwm_utils::{impl_castable, upcast};

pub const LIBINPUT_BUTTONSET_AXIS_NONE: u32 = 0;

// enum pad_status
pub const PAD_NONE: u8 = 0;
pub const PAD_AXES_UPDATED: u8 = bit(0) as u8;
pub const PAD_BUTTONS_PRESSED: u8 = bit(1) as u8;
pub const PAD_BUTTONS_RELEASED: u8 = bit(2) as u8;

// enum pad_axes
pub const PAD_AXIS_NONE: u32 = 0;
pub const PAD_AXIS_RING1: u32 = bit(0);
pub const PAD_AXIS_RING2: u32 = bit(1);
pub const PAD_AXIS_STRIP1: u32 = bit(2);
pub const PAD_AXIS_STRIP2: u32 = bit(3);
pub const PAD_AXIS_DIAL1: u32 = bit(4);
pub const PAD_AXIS_DIAL2: u32 = bit(5);

const BTN_0: u32 = 0x100;
const BTN_BASE: u32 = 0x126;
const BTN_A: u32 = 0x130;
const BTN_LEFT: u32 = 0x110;
const KEY_BUTTONCONFIG: u32 = 0x240;
const KEY_ONSCREEN_KEYBOARD: u32 = 0x278;
const KEY_CONTROLPANEL: u32 = 0x243;
const REL_HWHEEL_CODE: u32 = 0x06;
const REL_DIAL: u32 = 0x07;
const REL_WHEEL_HI_RES: u32 = 0x0b;
const REL_HWHEEL_HI_RES: u32 = 0x0c;

/// `key_or_button_map_t`
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct KeyOrButtonMap {
    pub value: u32,
}

impl KeyOrButtonMap {
    /// `map_init`
    pub const fn unmapped() -> Self {
        KeyOrButtonMap { value: u32::MAX }
    }

    /// `map_is_unmapped`
    pub fn is_unmapped(self) -> bool {
        self.value == u32::MAX
    }

    /// `map_is_button`
    pub fn is_button(self) -> bool {
        self.value & 0xFF00_0000 == 0
    }

    /// `map_is_key`
    pub fn is_key(self) -> bool {
        self.value & 0xFF00_0000 != 0
    }

    /// `map_set_button_map`
    pub fn set_button_map(&mut self, value: u32) {
        self.value = value;
    }

    /// `map_set_key_map`
    pub fn set_key_map(&mut self, value: u32) {
        self.value = value | 0xFF00_0000;
    }

    /// `map_value`
    pub fn value(self) -> u32 {
        self.value & 0x00FF_FFFF
    }
}

#[derive(Clone, Copy, Debug, Default)]
pub struct PadDials {
    pub has_hires_dial: bool,
    pub dial1: f64,
    pub dial2: f64,
}

/// The plain data of `struct pad_dispatch`.
pub struct PadState {
    pub status: u8,
    pub changed_axes: u32,

    pub button_state: ButtonState,
    pub prev_button_state: ButtonState,

    pub button_map: Vec<KeyOrButtonMap>,
    pub nbuttons: u32,

    pub have_abs_misc_terminator: bool,

    pub dials: PadDials,
}

/// `struct pad_dispatch`
pub struct PadDispatch {
    pub device: hyperwm_utils::memory::Wp<EvdevDevice>,
    pub state: Mut<PadState>,
    /// `modes.mode_group_list`
    pub mode_groups: Mut<Vec<Sp<LibinputTabletPadModeGroup>>>,
    /// `modes.group_not_found`
    pub group_not_found: Mut<Ratelimit>,
    pub duplicate_abs_limit: Mut<Ratelimit>,
    /// `base.sendevents`
    pub sendevents: EvdevDispatchSendevents,
}

impl Object for PadDispatch {}
impl_castable!(PadDispatch: dyn EvdevDispatch);

impl EvdevDispatch for PadDispatch {
    fn dispatch_type(&self) -> EvdevDispatchType {
        EvdevDispatchType::TabletPad
    }
    fn sendevents(&self) -> &EvdevDispatchSendevents {
        &self.sendevents
    }
    fn process(&self, device: &EvdevDevice, frame: &mut EvdevFrame, time: Usec) {
        PadDispatch::process(self, device, frame, time);
    }
    fn suspend(&self, device: &EvdevDevice) {
        PadDispatch::suspend(self, device);
    }
    fn destroy(&self) {
        PadDispatch::destroy(self);
    }
}

fn pad_libinput_context(device: &EvdevDevice) -> hyperwm_utils::memory::Pinned<Libinput> {
    // PORT: pin() instead of lock(): the context is still reachable while it is being destroyed (devices are suspended and removed then)
    crate::evdev::evdev_libinput_context(device)
}

fn pad_get_buttons_pressed(st: &PadState) -> ButtonState {
    let mut buttons = ButtonState::default();
    for i in 0..buttons.bits.len() {
        buttons.bits[i] = st.button_state.bits[i] & !st.prev_button_state.bits[i];
    }
    buttons
}

fn pad_get_buttons_released(st: &PadState) -> ButtonState {
    let mut buttons = ButtonState::default();
    for i in 0..buttons.bits.len() {
        buttons.bits[i] = st.prev_button_state.bits[i] & !st.button_state.bits[i];
    }
    buttons
}

fn pad_any_button_down(st: &PadState) -> bool {
    st.button_state.bits.iter().any(|b| *b != 0)
}

/// `normalize_wacom_ring`
fn normalize_wacom_ring(absinfo: &InputAbsinfo) -> f64 {
    // libinput has 0 as the ring's northernmost point in the device's
    // current logical rotation, increasing clockwise to 1. Wacom has
    // 0 on the left-most wheel position.
    let range = absinfo_range(absinfo);
    let mut value = (absinfo.value - absinfo.minimum) as f64 / range - 0.25;

    if value < 0.0 {
        value += 1.0;
    }

    value
}

fn normalize_wacom_strip(absinfo: &InputAbsinfo) -> f64 {
    if absinfo.maximum <= 1 || absinfo.value <= 0 {
        return 0.0;
    }

    // strip axes don't use a proper value, they just shift the bit left
    // for each position. 0 isn't a real value either, it's only sent on
    // finger release
    let min = 0.0;
    let max = (absinfo.maximum as f64).log2();
    let range = max - min;

    ((absinfo.value as f64).log2() - min) / range
}

fn normalize_strip(absinfo: &InputAbsinfo) -> f64 {
    absinfo_normalize_value(absinfo, absinfo.value)
}

impl PadDispatch {
    fn has_status(&self, s: u8) -> bool {
        self.state.borrow().status & s != 0
    }

    fn unset_status(&self, s: u8) {
        self.state.borrow_mut().status &= !s;
    }

    fn button_is_down(&self, button: u32) -> bool {
        bit_is_set(&self.state.borrow().button_state.bits, button as usize)
    }

    fn button_set_down(&self, button: EvdevUsage, is_down: bool) {
        let code = evdev_usage_code(button) as usize;
        let mut st = self.state.borrow_mut();

        if is_down {
            set_bit(&mut st.button_state.bits, code);
            st.status |= PAD_BUTTONS_PRESSED;
        } else {
            clear_bit(&mut st.button_state.bits, code);
            st.status |= PAD_BUTTONS_RELEASED;
        }
    }

    fn process_relative(&self, device: &EvdevDevice, e: &EvdevEvent, _time: Usec) {
        let mut st = self.state.borrow_mut();
        match evdev_usage_enum(e.usage) {
            EVDEV_REL_DIAL => {
                st.dials.dial1 = (e.value * 120) as f64;
                st.changed_axes |= PAD_AXIS_DIAL1;
                st.status |= PAD_AXES_UPDATED;
            }
            EVDEV_REL_WHEEL => {
                if !st.dials.has_hires_dial {
                    st.dials.dial1 = (-e.value * 120) as f64;
                    st.changed_axes |= PAD_AXIS_DIAL1;
                    st.status |= PAD_AXES_UPDATED;
                }
            }
            EVDEV_REL_HWHEEL => {
                if !st.dials.has_hires_dial {
                    st.dials.dial2 = (e.value * 120) as f64;
                    st.changed_axes |= PAD_AXIS_DIAL2;
                    st.status |= PAD_AXES_UPDATED;
                }
            }
            EVDEV_REL_WHEEL_HI_RES => {
                st.dials.dial1 = -e.value as f64;
                st.changed_axes |= PAD_AXIS_DIAL1;
                st.status |= PAD_AXES_UPDATED;
            }
            EVDEV_REL_HWHEEL_HI_RES => {
                st.dials.dial2 = e.value as f64;
                st.changed_axes |= PAD_AXIS_DIAL2;
                st.status |= PAD_AXES_UPDATED;
            }
            _ => {
                drop(st);
                crate::evdev_log_info!(
                    device,
                    "Unhandled EV_REL event code {:#x}\n",
                    evdev_usage_as_uint32_t(e.usage)
                );
            }
        }
    }

    fn update_changed_axis(&self, device: &EvdevDevice, axis: u32, e: &EvdevEvent) {
        let already = self.state.borrow().changed_axes & axis != 0;
        if already {
            crate::evdev_log_bug_kernel_ratelimit!(
                device,
                &self.duplicate_abs_limit,
                "Multiple EV_ABS {} events in the same SYN_REPORT\n",
                evdev_event_get_code_name(e).unwrap_or("?")
            );

            // Special heuristics probably good enough:
            // if we get multiple EV_ABS in the same SYN_REPORT
            // and one of them is zero, assume they're all
            // zero and unchanged. That's not perfectly
            // correct but probably covers all cases
            if e.value == 0 {
                let mut st = self.state.borrow_mut();
                st.changed_axes &= !axis;
                if st.changed_axes == 0 {
                    st.status &= !PAD_AXES_UPDATED;
                }
                return;
            }
        }

        let mut st = self.state.borrow_mut();
        st.changed_axes |= axis;
        st.status |= PAD_AXES_UPDATED;
    }

    fn process_absolute(&self, device: &EvdevDevice, e: &EvdevEvent, _time: Usec) {
        let mut axis = PAD_AXIS_NONE;

        match evdev_usage_enum(e.usage) {
            EVDEV_ABS_WHEEL => axis = PAD_AXIS_RING1,
            EVDEV_ABS_THROTTLE => axis = PAD_AXIS_RING2,
            EVDEV_ABS_RX => axis = PAD_AXIS_STRIP1,
            EVDEV_ABS_RY => axis = PAD_AXIS_STRIP2,
            EVDEV_ABS_MISC => {
                // The wacom driver always sends a 0 axis event on finger
                // up, but we also get an ABS_MISC 15 on touch down and
                // ABS_MISC 0 on touch up, on top of the actual event. This
                // is kernel behavior for xf86-input-wacom backwards
                // compatibility after the 3.17 wacom HID move.
                //
                // We use that event to tell when we truly went a full
                // rotation around the wheel vs. a finger release.
                //
                // FIXME: On the Intuos5 and later the kernel merges all
                // states into that event, so if any finger is down on any
                // button, the wheel release won't trigger the ABS_MISC 0
                // but still send a 0 event. We can't currently detect this.
                self.state.borrow_mut().have_abs_misc_terminator = true;
            }
            _ => {
                crate::evdev_log_info!(
                    device,
                    "Unhandled EV_ABS event code {:#x}\n",
                    evdev_usage_as_uint32_t(e.usage)
                );
            }
        }

        if axis != PAD_AXIS_NONE {
            self.update_changed_axis(device, axis, e);
        }
    }

    fn handle_ring(&self, device: &EvdevDevice, code: u32) -> f64 {
        let absinfo = device.ev_get_abs_info(code).expect("ring axis present");

        let mut degrees = normalize_wacom_ring(&absinfo) * 360.0;

        if device.dev_left_handed_enabled() {
            degrees = (degrees + 180.0) % 360.0;
        }

        degrees
    }

    fn handle_strip(&self, device: &EvdevDevice, code: u32) -> f64 {
        let absinfo = device.ev_get_abs_info(code).expect("strip axis present");

        if absinfo.value == 0 {
            return 0.0;
        }

        let mut pos = if device.dev_id_vendor() == VENDOR_ID_WACOM {
            normalize_wacom_strip(&absinfo)
        } else {
            normalize_strip(&absinfo)
        };

        if device.dev_left_handed_enabled() {
            pos = 1.0 - pos;
        }

        pos
    }

    fn group_not_found(&self, device: &EvdevDevice, what: &str, index: u32) {
        crate::evdev_log_bug_libinput_ratelimit!(
            device,
            &self.group_not_found,
            "Unable to find mode group for {} {}\n",
            what,
            index
        );
    }

    fn dial_get_mode_group(
        &self,
        device: &EvdevDevice,
        dial: u32,
    ) -> Sp<LibinputTabletPadModeGroup> {
        for group in self.mode_groups.snapshot() {
            if libinput_tablet_pad_mode_group_has_dial(&group, dial) != 0 {
                return group;
            }
        }

        self.group_not_found(device, "dial", dial);

        Sp::null()
    }

    fn ring_get_mode_group(
        &self,
        device: &EvdevDevice,
        ring: u32,
    ) -> Sp<LibinputTabletPadModeGroup> {
        for group in self.mode_groups.snapshot() {
            if libinput_tablet_pad_mode_group_has_ring(&group, ring) != 0 {
                return group;
            }
        }

        self.group_not_found(device, "ring", ring);

        Sp::null()
    }

    fn strip_get_mode_group(
        &self,
        device: &EvdevDevice,
        strip: u32,
    ) -> Sp<LibinputTabletPadModeGroup> {
        for group in self.mode_groups.snapshot() {
            if libinput_tablet_pad_mode_group_has_strip(&group, strip) != 0 {
                return group;
            }
        }

        self.group_not_found(device, "strip", strip);

        Sp::null()
    }

    fn check_notify_axes(&self, device: &EvdevDevice, time: Usec) {
        let mut send_finger_up = false;

        // Suppress the reset to 0 on finger up. See the
        // comment in pad_process_absolute
        if self.state.borrow().have_abs_misc_terminator
            && device.ev_get_event_value(EV_ABS, ABS_MISC) == 0
        {
            send_finger_up = true;
        }

        let (changed, dial1, dial2) = {
            let st = self.state.borrow();
            (st.changed_axes, st.dials.dial1, st.dials.dial2)
        };

        // Unlike the ring axis we don't get an event when we release
        // so we can't set a source
        if changed & PAD_AXIS_DIAL1 != 0 {
            let group = self.dial_get_mode_group(device, 0);
            if group.valid() {
                tablet_pad_notify_dial(device, time, 0, dial1, &group);
            }
        }

        if changed & PAD_AXIS_DIAL2 != 0 {
            let group = self.dial_get_mode_group(device, 1);
            if group.valid() {
                tablet_pad_notify_dial(device, time, 1, dial2, &group);
            }
        }

        if changed & PAD_AXIS_RING1 != 0 {
            let mut value = self.handle_ring(device, ABS_WHEEL);
            if send_finger_up {
                value = -1.0;
            }

            let group = self.ring_get_mode_group(device, 0);
            if group.valid() {
                tablet_pad_notify_ring(
                    device,
                    time,
                    0,
                    value,
                    LibinputTabletPadRingAxisSource::Finger,
                    &group,
                );
            }
        }

        if changed & PAD_AXIS_RING2 != 0 {
            let mut value = self.handle_ring(device, ABS_THROTTLE);
            if send_finger_up {
                value = -1.0;
            }

            let group = self.ring_get_mode_group(device, 1);
            if group.valid() {
                tablet_pad_notify_ring(
                    device,
                    time,
                    1,
                    value,
                    LibinputTabletPadRingAxisSource::Finger,
                    &group,
                );
            }
        }

        if changed & PAD_AXIS_STRIP1 != 0 {
            let mut value = self.handle_strip(device, ABS_RX);
            if send_finger_up {
                value = -1.0;
            }

            let group = self.strip_get_mode_group(device, 0);
            if group.valid() {
                tablet_pad_notify_strip(
                    device,
                    time,
                    0,
                    value,
                    LibinputTabletPadStripAxisSource::Finger,
                    &group,
                );
            }
        }

        if changed & PAD_AXIS_STRIP2 != 0 {
            let mut value = self.handle_strip(device, ABS_RY);
            if send_finger_up {
                value = -1.0;
            }

            let group = self.strip_get_mode_group(device, 1);
            if group.valid() {
                tablet_pad_notify_strip(
                    device,
                    time,
                    1,
                    value,
                    LibinputTabletPadStripAxisSource::Finger,
                    &group,
                );
            }
        }

        let mut st = self.state.borrow_mut();
        st.changed_axes = PAD_AXIS_NONE;
        st.have_abs_misc_terminator = false;
    }

    fn process_key(&self, _device: &EvdevDevice, e: &EvdevEvent, _time: Usec) {
        let is_press = e.value != 0;

        // ignore kernel key repeat
        if e.value == 2 {
            return;
        }

        self.button_set_down(e.usage, is_press);
    }

    fn button_get_mode_group(&self, button: u32) -> Sp<LibinputTabletPadModeGroup> {
        for group in self.mode_groups.snapshot() {
            if libinput_tablet_pad_mode_group_has_button(&group, button) != 0 {
                return group;
            }
        }

        panic!("Unable to find button mode group");
    }

    fn notify_button_mask(
        &self,
        device: &EvdevDevice,
        time: Usec,
        buttons: &ButtonState,
        state: LibinputButtonState,
    ) {
        for i in 0..buttons.bits.len() {
            let mut buttons_slice = buttons.bits[i];

            let mut code = (i * 8) as i32;
            while buttons_slice != 0 {
                code += 1;
                let enabled = buttons_slice & 1;
                buttons_slice >>= 1;

                if enabled == 0 {
                    continue;
                }

                let map = self.state.borrow().button_map[(code - 1) as usize];
                if map.is_unmapped() {
                    continue;
                }

                if map.is_button() {
                    let button = map.value();

                    let group = self.button_get_mode_group(button);
                    pad_button_update_mode(&group, button, state);
                    tablet_pad_notify_button(device, time, PadButton(button), state, &group);
                } else if map.is_key() {
                    let key = map.value();

                    let key_state = match state {
                        LibinputButtonState::Pressed => LibinputKeyState::Pressed,
                        LibinputButtonState::Released => LibinputKeyState::Released,
                    };
                    tablet_pad_notify_key(device, time, key as i32, key_state);
                } else {
                    std::process::abort();
                }
            }
        }
    }

    fn notify_buttons(&self, device: &EvdevDevice, time: Usec, state: LibinputButtonState) {
        let buttons = {
            let st = self.state.borrow();
            if state == LibinputButtonState::Pressed {
                pad_get_buttons_pressed(&st)
            } else {
                pad_get_buttons_released(&st)
            }
        };

        self.notify_button_mask(device, time, &buttons, state);
    }

    fn flush(&self, device: &EvdevDevice, time: Usec) {
        if self.has_status(PAD_AXES_UPDATED) {
            self.check_notify_axes(device, time);
            self.unset_status(PAD_AXES_UPDATED);
        }

        if self.has_status(PAD_BUTTONS_RELEASED) {
            self.notify_buttons(device, time, LibinputButtonState::Released);
            self.unset_status(PAD_BUTTONS_RELEASED);

            pad_change_to_left_handed(device);
        }

        if self.has_status(PAD_BUTTONS_PRESSED) {
            self.notify_buttons(device, time, LibinputButtonState::Pressed);
            self.unset_status(PAD_BUTTONS_PRESSED);
        }

        // Update state
        let mut st = self.state.borrow_mut();
        st.prev_button_state = st.button_state;
        st.dials.dial1 = 0.0;
        st.dials.dial2 = 0.0;
    }

    fn process_event(&self, device: &EvdevDevice, e: &EvdevEvent, time: Usec) {
        let type_ = evdev_event_type(e) as u32;
        match type_ {
            EV_REL => self.process_relative(device, e, time),
            EV_ABS => self.process_absolute(device, e, time),
            EV_KEY => self.process_key(device, e, time),
            EV_SYN => self.flush(device, time),
            EV_MSC => {
                // The EKR sends the serial as MSC_SERIAL, ignore this for
                // now
            }
            _ => {
                crate::evdev_log_error!(
                    device,
                    "Unexpected event type {} ({:#x})\n",
                    crate::evdev_names::libevdev_event_type_get_name(type_).unwrap_or("?"),
                    evdev_usage_as_uint32_t(e.usage)
                );
            }
        }
    }

    // --- the dispatch interface (`pad_interface`) ---

    /// `process`
    pub fn process(&self, device: &EvdevDevice, frame: &EvdevFrame, time: Usec) {
        for e in evdev_frame_get_events(frame) {
            self.process_event(device, e, time);
        }
    }

    /// `suspend`
    pub fn suspend(&self, device: &EvdevDevice) {
        let libinput = pad_libinput_context(device);

        let mut usage = evdev_usage_from(EVDEV_KEY_ESC);
        while evdev_usage_le(usage, EVDEV_KEY_MAX) {
            if self.button_is_down(evdev_usage_code(usage) as u32) {
                self.button_set_down(usage, false);
            }
            usage = evdev_usage_next(usage);
        }

        self.flush(device, libinput_now(&libinput));
    }

    /// `destroy`
    pub fn destroy(&self) {
        pad_destroy_leds(self);
    }
}

/// `pad_change_to_left_handed`: the `change_to_left_handed` callback of `evdev_init_left_handed`.
pub fn pad_change_to_left_handed(device: &EvdevDevice) {
    let pad = device.pad_dispatch();

    if device.dev_left_handed_enabled() == device.dev_left_handed_want_enabled() {
        return;
    }

    if pad_any_button_down(&pad.state.borrow()) {
        return;
    }

    device.dev_set_left_handed_enabled(device.dev_left_handed_want_enabled());
}

fn pad_init_buttons_from_kernel(pad: &PadDispatch, device: &EvdevDevice) {
    let mut map = 0;
    let mut st = pad.state.borrow_mut();

    // we match wacom_report_numbered_buttons() from the kernel
    for code in BTN_0..BTN_0 + 10 {
        if device.ev_has_event_code(EV_KEY, code) {
            st.button_map[code as usize].set_button_map(map);
            map += 1;
        }
    }

    for code in BTN_BASE..BTN_BASE + 2 {
        if device.ev_has_event_code(EV_KEY, code) {
            st.button_map[code as usize].set_button_map(map);
            map += 1;
        }
    }

    for code in BTN_A..BTN_A + 6 {
        if device.ev_has_event_code(EV_KEY, code) {
            st.button_map[code as usize].set_button_map(map);
            map += 1;
        }
    }

    for code in BTN_LEFT..BTN_LEFT + 7 {
        if device.ev_has_event_code(EV_KEY, code) {
            st.button_map[code as usize].set_button_map(map);
            map += 1;
        }
    }

    st.nbuttons = map;
}

fn pad_init_keys(pad: &PadDispatch, device: &EvdevDevice) {
    let codes = [KEY_BUTTONCONFIG, KEY_ONSCREEN_KEYBOARD, KEY_CONTROLPANEL];

    // Wacom's keys are the only ones we know anything about
    if device.dev_id_vendor() != VENDOR_ID_WACOM {
        return;
    }

    for code in codes {
        if device.ev_has_event_code(EV_KEY, code) {
            pad.state.borrow_mut().button_map[code as usize].set_key_map(code);
        }
    }
}

/// `pad_init_buttons_from_libwacom`: the buttons in the order of the libwacom entry. Returns false without one.
fn pad_init_buttons_from_libwacom(pad: &PadDispatch, wacom: Option<&WacomDevice>) -> bool {
    let Some(tablet) = wacom else {
        return false;
    };

    let mut map = 0;
    let mut st = pad.state.borrow_mut();
    for i in 0..tablet.num_buttons() {
        let code = tablet.button_evdev_code(i);
        if code == 0 {
            continue;
        }

        // PORT: upstream indexes `button_map` with the code unchecked; a code beyond KEY_MAX is not a button here.
        if let Some(entry) = st.button_map.get_mut(code as usize) {
            entry.set_button_map(map);
        }
        map += 1;
    }

    st.nbuttons = map;
    true
}

fn pad_init_buttons(pad: &PadDispatch, device: &EvdevDevice, wacom: Option<&WacomDevice>) {
    for i in 0..KEY_CNT {
        pad.state.borrow_mut().button_map[i] = KeyOrButtonMap::unmapped();
    }

    if !pad_init_buttons_from_libwacom(pad, wacom) {
        pad_init_buttons_from_kernel(pad, device);
    }

    pad_init_keys(pad, device);
}

fn pad_init_left_handed(device: &EvdevDevice, wacom: Option<&WacomDevice>) {
    // Without a libwacom entry the pad is assumed to be reversible.
    let has_left_handed = wacom.is_none_or(|dev| dev.is_reversible());

    if has_left_handed {
        device.dev_init_left_handed(pad_change_to_left_handed);
    }
}

fn pad_init(pad: &PadDispatch, device: &EvdevDevice) -> i32 {
    let li = pad_libinput_context(device);
    let wacom = crate::libwacom::evdev_device_wacom_logged(device).map(|(_, dev)| dev);

    {
        let mut st = pad.state.borrow_mut();
        st.status = PAD_NONE;
        st.changed_axes = PAD_AXIS_NONE;

        // We expect the kernel to either give us both axes as hires or neither.
        // Getting one is a kernel bug we don't need to care about
        st.dials.has_hires_dial = device.ev_has_event_code(EV_REL, REL_WHEEL_HI_RES)
            || device.ev_has_event_code(EV_REL, REL_HWHEEL_HI_RES);
    }

    if device.ev_has_event_code(EV_REL, REL_WHEEL) && device.ev_has_event_code(EV_REL, REL_DIAL) {
        crate::log_bug_libinput!(li, "Unsupported combination REL_DIAL and REL_WHEEL\n");
    }

    ratelimit_init(&mut pad.group_not_found.borrow_mut(), usec_from_hours(1), 3);

    pad_init_buttons(pad, device, wacom.as_deref());
    pad_init_left_handed(device, wacom.as_deref());

    let rc = pad_init_leds(pad, device, wacom.as_deref());

    // at most 5 "Multiple EV_ABS events" log messages per hour
    ratelimit_init(
        &mut pad.duplicate_abs_limit.borrow_mut(),
        usec_from_seconds(60 * 60),
        5,
    );

    rc
}

/// `evdev_tablet_pad_create`: returns a null pointer where upstream returns NULL.
pub fn evdev_tablet_pad_create(device: &EvdevDevice) -> Sp<dyn EvdevDispatch> {
    let pad = make_shared(PadDispatch {
        device: device.base.self_.get(),
        state: Mut::new(PadState {
            status: PAD_NONE,
            changed_axes: PAD_AXIS_NONE,
            button_state: ButtonState::default(),
            prev_button_state: ButtonState::default(),
            button_map: vec![KeyOrButtonMap::unmapped(); KEY_CNT],
            nbuttons: 0,
            have_abs_misc_terminator: false,
            dials: PadDials::default(),
        }),
        mode_groups: Mut::new(Vec::new()),
        group_not_found: Mut::new(Ratelimit::default()),
        duplicate_abs_limit: Mut::new(Ratelimit::default()),
        sendevents: EvdevDispatchSendevents::default(),
    });

    if pad_init(&pad, device) != 0 {
        pad.destroy();
        return Sp::null();
    }

    device.dev_init_sendevents(&*pad);

    upcast!(pad, dyn EvdevDispatch)
}

/// `evdev_device_tablet_pad_has_key`
pub fn evdev_device_tablet_pad_has_key(device: &EvdevDevice, code: u32) -> i32 {
    if !device.dev_seat_cap_tablet_pad() {
        return -1;
    }

    device.ev_has_event_code(EV_KEY, code) as i32
}

/// `evdev_device_tablet_pad_get_num_buttons`
pub fn evdev_device_tablet_pad_get_num_buttons(device: &EvdevDevice) -> i32 {
    if !device.dev_seat_cap_tablet_pad() {
        return -1;
    }

    let pad = device.pad_dispatch();
    let nbuttons = pad.state.borrow().nbuttons;
    nbuttons as i32
}

/// `evdev_device_tablet_pad_get_num_dials`
pub fn evdev_device_tablet_pad_get_num_dials(device: &EvdevDevice) -> i32 {
    let mut ndials = 0;

    if !device.dev_seat_cap_tablet_pad() {
        return -1;
    }

    if device.ev_has_event_code(EV_REL, REL_WHEEL) || device.ev_has_event_code(EV_REL, REL_DIAL) {
        ndials += 1;
        if device.ev_has_event_code(EV_REL, REL_HWHEEL_CODE) {
            ndials += 1;
        }
    }

    ndials
}

/// `evdev_device_tablet_pad_get_num_rings`
pub fn evdev_device_tablet_pad_get_num_rings(device: &EvdevDevice) -> i32 {
    let mut nrings = 0;

    if !device.dev_seat_cap_tablet_pad() {
        return -1;
    }

    if device.ev_has_event_code(EV_ABS, ABS_WHEEL) {
        nrings += 1;
        if device.ev_has_event_code(EV_ABS, ABS_THROTTLE) {
            nrings += 1;
        }
    }

    nrings
}

/// `evdev_device_tablet_pad_get_num_strips`
pub fn evdev_device_tablet_pad_get_num_strips(device: &EvdevDevice) -> i32 {
    let mut nstrips = 0;

    if !device.dev_seat_cap_tablet_pad() {
        return -1;
    }

    if device.ev_has_event_code(EV_ABS, ABS_RX) {
        nstrips += 1;
        if device.ev_has_event_code(EV_ABS, ABS_RY) {
            nstrips += 1;
        }
    }

    nstrips
}

#[allow(dead_code)]
fn _unused(_: u32) {
    let _ = (bit as fn(u32) -> u32, EVDEV_REL_HWHEEL);
}

#[cfg(test)]
mod tests {
    //! The pure helpers of evdev-tablet-pad.c. The pad tests of upstream (test/test-tablet.c,
    //! "tablet pad" section) need the litest harness with a simulated pad.
    use super::*;

    fn abs(minimum: i32, maximum: i32, value: i32) -> InputAbsinfo {
        InputAbsinfo {
            value,
            minimum,
            maximum,
            fuzz: 0,
            flat: 0,
            resolution: 0,
        }
    }

    #[test]
    fn key_or_button_map_encoding() {
        let mut m = KeyOrButtonMap::unmapped();
        assert!(m.is_unmapped());
        m.set_button_map(3);
        assert!(!m.is_unmapped());
        assert!(m.is_button());
        assert!(!m.is_key());
        assert_eq!(m.value(), 3);
        m.set_key_map(0x240);
        assert!(m.is_key());
        assert!(!m.is_button());
        assert_eq!(m.value(), 0x240);
    }

    #[test]
    fn wacom_ring_starts_at_the_north_point() {
        // the Wacom ring has 0 on the left-most position, libinput wants 0 at north
        assert!((normalize_wacom_ring(&abs(0, 71, 18)) - 0.0).abs() < 1e-9);
        assert!((normalize_wacom_ring(&abs(0, 71, 0)) - 0.75).abs() < 1e-9);
        assert!((normalize_wacom_ring(&abs(0, 71, 36)) - 0.25).abs() < 1e-9);
    }

    #[test]
    fn wacom_strip_is_logarithmic() {
        assert_eq!(normalize_wacom_strip(&abs(0, 1, 1)), 0.0);
        assert_eq!(normalize_wacom_strip(&abs(0, 4096, 0)), 0.0);
        assert!((normalize_wacom_strip(&abs(0, 4096, 4096)) - 1.0).abs() < 1e-9);
        assert!((normalize_wacom_strip(&abs(0, 4096, 64)) - 0.5).abs() < 1e-9);
    }

    #[test]
    fn plain_strip_is_linear() {
        assert!((normalize_strip(&abs(0, 100, 25)) - 0.25).abs() < 1e-9);
    }

    #[test]
    fn pressed_and_released_masks() {
        let mut st = PadState {
            status: PAD_NONE,
            changed_axes: PAD_AXIS_NONE,
            button_state: ButtonState::default(),
            prev_button_state: ButtonState::default(),
            button_map: vec![KeyOrButtonMap::unmapped(); KEY_CNT],
            nbuttons: 0,
            have_abs_misc_terminator: false,
            dials: PadDials::default(),
        };
        set_bit(&mut st.prev_button_state.bits, 0x100);
        set_bit(&mut st.button_state.bits, 0x101);
        assert!(bit_is_set(&pad_get_buttons_pressed(&st).bits, 0x101));
        assert!(bit_is_set(&pad_get_buttons_released(&st).bits, 0x100));
        assert!(pad_any_button_down(&st));
        st.button_state = ButtonState::default();
        assert!(!pad_any_button_down(&st));
    }
}
