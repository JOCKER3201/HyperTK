// Ported from libinput 1.31.3 (MIT):
//   src/evdev-fallback.h
//   src/evdev-fallback.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `struct fallback_dispatch` is an `Sp<FallbackDispatch>` implementing `EvdevDispatch`; `fallback_dispatch()`
// PORT: (container_of + type check) is a checked downcast. Members written after creation are `Mut`s.
// PORT: the `debounce` member of `struct fallback_dispatch` is unused upstream since the debounce code moved
// PORT: to libinput-plugin-button-debounce.c (its timers are never initialized), so it is not carried over.

use crate::evdev::*;
use crate::evdev_frame::*;
use crate::libinput::*;
use crate::libinput_private::*;
use crate::quirks::Quirk;
use crate::timer::{
    LibinputTimer, libinput_now, libinput_timer_cancel, libinput_timer_destroy,
    libinput_timer_init, libinput_timer_set,
};
use crate::util_bits::{bit, long_bit_is_set, long_set_bit_state};
use crate::util_input_event::input_event_init;
use crate::util_matrix::{
    Matrix, matrix_init_identity, matrix_init_rotate, matrix_mult_vec_double,
};
use crate::util_prop_parsers::SwitchReliability;
use crate::util_time::*;
use crate::{
    evdev_log_bug_kernel, evdev_log_bug_libinput, evdev_log_bug_libinput_ratelimit,
    evdev_log_debug, evdev_log_error, evdev_log_info,
};
use hypertk_evdev as ev;
use hyperwm_utils::impl_castable;
use hyperwm_utils::memory::{Mut, Object, Sp, Wp, dynamic_pointer_cast, make_shared_cyclic};
use std::rc::Rc;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum MtSlotState {
    #[default]
    None,
    Begin,
    Update,
    End,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PalmState {
    #[default]
    None,
    New,
    IsPalm,
    /// this touch sequence was a palm but isn't now
    WasPalm,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct MtSlot {
    pub dirty: bool,
    pub state: MtSlotState,
    pub seat_slot: i32,
    pub point: DeviceCoords,
    pub hysteresis_center: DeviceCoords,
    pub palm_state: PalmState,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FallbackRotation {
    pub angle: i32,
    pub matrix: Matrix,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FallbackAbs {
    pub point: DeviceCoords,
    pub seat_slot: i32,
}

#[derive(Clone, Debug, Default)]
pub struct FallbackMt {
    pub slot: i32,
    pub slots: Vec<MtSlot>,
    pub want_hysteresis: bool,
    pub hysteresis_margin: DeviceCoords,
    pub has_palm: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FallbackWheel {
    pub lo_res: DeviceCoords,
    pub hi_res: DeviceCoords,
}

pub struct FallbackTabletModeOther {
    pub sw_device: Wp<EvdevDevice>,
    pub listener: Rc<LibinputEventListener>,
}

pub struct FallbackLid {
    pub reliability: SwitchReliability,
    pub is_closed: bool,
    pub is_closed_client_state: bool,
}

#[derive(Clone, Copy, Debug, Default)]
pub struct FallbackArbitration {
    pub state: EvdevArbitrationState,
    pub in_arbitration: bool,
    pub rect: DeviceCoordRect,
}

const NLONGS_KEY_CNT: usize = KEY_CNT.div_ceil(64);

/// `struct fallback_dispatch`
pub struct FallbackDispatch {
    pub self_: Wp<FallbackDispatch>,
    pub sendevents: EvdevDispatchSendevents,
    pub device: Wp<EvdevDevice>,
    pub rotation: Mut<FallbackRotation>,
    pub abs: Mut<FallbackAbs>,
    pub mt: Mut<FallbackMt>,
    pub rel: Mut<DeviceCoords>,
    pub wheel: Mut<FallbackWheel>,
    /// The tablet mode switch device itself
    pub tablet_mode_sw_state: Mut<i32>,
    /// For other devices listening to the tablet mode switch
    pub tablet_mode_other: Mut<FallbackTabletModeOther>,
    pub keypad_slide_sw_state: Mut<i32>,
    /// Bitmask of pressed keys used to ignore initial release events from the kernel.
    pub hw_key_mask: Mut<[u64; NLONGS_KEY_CNT]>,
    pub last_hw_key_mask: Mut<[u64; NLONGS_KEY_CNT]>,
    pub pending_event: Mut<u32>,
    pub lid: Mut<FallbackLid>,
    /// We allow multiple paired keyboards for the lid switch listener. Only one keyboard should
    /// exist, but that can have more than one event node.
    pub lid_paired_keyboard_list: Mut<Vec<Rc<EvdevPairedDevice>>>,
    /// pen/touch arbitration has a delayed state, in_arbitration is what decides when to filter.
    pub arbitration: Mut<FallbackArbitration>,
    pub arbitration_timer: Mut<Sp<LibinputTimer>>,
}

impl Object for FallbackDispatch {}
impl_castable!(FallbackDispatch: dyn EvdevDispatch);

/// `fallback_dispatch()`: aborts if the dispatch is not a fallback dispatch.
pub fn fallback_dispatch(dispatch: &Sp<dyn EvdevDispatch>) -> Sp<FallbackDispatch> {
    evdev_verify_dispatch_type(&**dispatch, EvdevDispatchType::Fallback);
    dynamic_pointer_cast::<FallbackDispatch, _>(dispatch)
}

fn hw_set_key_down(dispatch: &FallbackDispatch, usage: EvdevUsage, pressed: i32) {
    assert_eq!(evdev_usage_type(usage), ev::EV_KEY);
    let code = evdev_usage_code(usage) as usize;
    long_set_bit_state(
        &mut dispatch.hw_key_mask.borrow_mut()[..],
        code,
        pressed != 0,
    );
}

fn hw_key_has_changed(dispatch: &FallbackDispatch, usage: EvdevUsage) -> bool {
    assert_eq!(evdev_usage_type(usage), ev::EV_KEY);
    let code = evdev_usage_code(usage) as usize;
    long_bit_is_set(&dispatch.hw_key_mask.borrow()[..], code)
        != long_bit_is_set(&dispatch.last_hw_key_mask.borrow()[..], code)
}

fn hw_key_update_last_state(dispatch: &FallbackDispatch) {
    dispatch.last_hw_key_mask.set(dispatch.hw_key_mask.get());
}

fn hw_is_key_down(dispatch: &FallbackDispatch, usage: EvdevUsage) -> bool {
    assert_eq!(evdev_usage_type(usage), ev::EV_KEY);
    let code = evdev_usage_code(usage) as usize;
    long_bit_is_set(&dispatch.hw_key_mask.borrow()[..], code)
}

fn get_key_down_count(device: &EvdevDevice, usage: EvdevUsage) -> i32 {
    assert_eq!(evdev_usage_type(usage), ev::EV_KEY);
    let code = evdev_usage_code(usage) as usize;
    device.key_count.borrow()[code] as i32
}

fn fallback_keyboard_notify_key(
    _dispatch: &FallbackDispatch,
    device: &EvdevDevice,
    time: Usec,
    usage: EvdevUsage,
    state: LibinputKeyState,
) {
    let down_count = evdev_update_key_down_count(device, usage, state as i32);

    if (state == LibinputKeyState::Pressed && down_count == 1)
        || (state == LibinputKeyState::Released && down_count == 0)
    {
        keyboard_notify_key(device, time, keycode_from_usage(usage), state);
    }
}

fn fallback_lid_notify_toggle(dispatch: &FallbackDispatch, device: &EvdevDevice, time: Usec) {
    let (is_closed, client_state) = {
        let lid = dispatch.lid.borrow(); // leaf
        (lid.is_closed, lid.is_closed_client_state)
    };
    if is_closed ^ client_state {
        switch_notify_toggle(
            device,
            time,
            LibinputSwitch::Lid,
            if is_closed {
                LibinputSwitchState::On
            } else {
                LibinputSwitchState::Off
            },
        );
        dispatch.lid.borrow_mut().is_closed_client_state = is_closed;
    }
}

pub fn fallback_notify_physical_button(
    _dispatch: &FallbackDispatch,
    device: &EvdevDevice,
    time: Usec,
    button: EvdevUsage,
    state: LibinputButtonState,
) {
    evdev_pointer_notify_physical_button(device, time, button, state);
}

fn post_button_scroll(device: &EvdevDevice, raw: DeviceFloatCoords, time: Usec) -> bool {
    if device.scroll.borrow().method != LibinputConfigScrollMethod::OnButtonDown {
        return false;
    }

    let state = device.scroll.borrow().button_scroll_state;
    match state {
        EvdevButtonScrollState::Idle => false,
        EvdevButtonScrollState::ButtonDown => {
            // if the button is down but scroll is not active, we're within the timeout where we
            // swallow motion events but don't post scroll buttons
            evdev_log_debug!(device, "btnscroll: discarding\n");
            true
        }
        EvdevButtonScrollState::Ready | EvdevButtonScrollState::Scrolling => {
            if state == EvdevButtonScrollState::Ready {
                device.scroll.borrow_mut().button_scroll_state = EvdevButtonScrollState::Scrolling;
            }
            // fallthrough
            let normalized = match device.pointer.filter.borrow_mut().as_mut() {
                Some(f) => filter_dispatch_scroll(
                    &mut **f,
                    &raw,
                    device,
                    time,
                    FilterScrollType::Continuous,
                ),
                None => NormalizedCoords::default(), // PORT: upstream dereferences the NULL filter
            };
            evdev_post_scroll(
                device,
                time,
                LibinputPointerAxisSource::Continuous,
                &normalized,
            );
            true
        }
    }
}

fn fallback_filter_defuzz_touch(
    dispatch: &FallbackDispatch,
    _device: &EvdevDevice,
    slot_idx: usize,
) -> bool {
    let mut mt = dispatch.mt.borrow_mut(); // leaf
    if !mt.want_hysteresis {
        return false;
    }

    let margin = mt.hysteresis_margin;
    let slot = &mut mt.slots[slot_idx];
    let point = evdev_hysteresis(&slot.point, &slot.hysteresis_center, &margin);
    slot.point = point;

    if point.x == slot.hysteresis_center.x && point.y == slot.hysteresis_center.y {
        return true;
    }

    slot.hysteresis_center = point;

    false
}

fn fallback_rotate_relative(
    dispatch: &FallbackDispatch,
    device: &EvdevDevice,
) -> DeviceFloatCoords {
    let r = dispatch.rel.get();
    let mut rel = DeviceFloatCoords {
        x: r.x as f64,
        y: r.y as f64,
    };

    if device.base.config.rotation.borrow().is_none() {
        return rel;
    }

    matrix_mult_vec_double(&dispatch.rotation.borrow().matrix, &mut rel.x, &mut rel.y);

    rel
}

fn fallback_flush_relative_motion(dispatch: &FallbackDispatch, device: &EvdevDevice, time: Usec) {
    if device.seat_caps.get() & EVDEV_DEVICE_POINTER == 0 {
        return;
    }

    let raw = fallback_rotate_relative(dispatch, device);

    dispatch.rel.set(DeviceCoords { x: 0, y: 0 });

    // Use unaccelerated deltas for pointing stick scroll
    if post_button_scroll(device, raw, time) {
        return;
    }

    let accel = if let Some(filter) = device.pointer.filter.borrow_mut().as_mut() {
        // Apply pointer acceleration.
        filter_dispatch(&mut **filter, &raw, device, time)
    } else {
        evdev_log_bug_libinput!(device, "accel filter missing\n");
        NormalizedCoords { x: 0.0, y: 0.0 }
    };

    if normalized_is_zero(accel) {
        return;
    }

    pointer_notify_motion(device, time, &accel, &raw);
}

fn fallback_flush_wheels(dispatch: &FallbackDispatch, device: &EvdevDevice, time: Usec) {
    if libinput_device_has_capability(device, LibinputDeviceCapability::Pointer) == 0 {
        return;
    }

    let wheel = dispatch.wheel.get();
    let angle = device.scroll.borrow().wheel_click_angle;

    // This mouse has a trackstick instead of a mouse wheel and sends trackstick data via
    // REL_WHEEL. Normalize it like normal x/y coordinates.
    if device.model_flags.get() & EVDEV_MODEL_LENOVO_SCROLLPOINT != 0 {
        let raw = DeviceFloatCoords {
            x: wheel.lo_res.x as f64,
            y: -(wheel.lo_res.y as f64),
        };
        let normalized = match device.pointer.filter.borrow_mut().as_mut() {
            Some(f) => {
                filter_dispatch_scroll(&mut **f, &raw, device, time, FilterScrollType::Wheel)
            }
            None => NormalizedCoords::default(), // PORT: upstream dereferences the NULL filter
        };
        evdev_post_scroll(
            device,
            time,
            LibinputPointerAxisSource::Continuous,
            &normalized,
        );
        dispatch.wheel.set(FallbackWheel::default());

        return;
    }

    // High-resolution wheel events
    if wheel.hi_res.x != 0 || wheel.hi_res.y != 0 {
        let v120_unaccelerated = DeviceFloatCoords {
            x: wheel.hi_res.x as f64,
            y: -(wheel.hi_res.y as f64),
        };
        let v120_accelerated = match device.pointer.filter.borrow_mut().as_mut() {
            Some(f) => filter_dispatch_scroll(
                &mut **f,
                &v120_unaccelerated,
                device,
                time,
                FilterScrollType::Wheel,
            ),
            None => NormalizedCoords {
                x: v120_unaccelerated.x,
                y: v120_unaccelerated.y,
            },
        };
        // Truncate the fractional part when converting floating-point to integer. This is
        // acceptable because the v120 unit maps one logical click to 120 units; values are
        // effectively measured in 1/120 of a click, so truncation does not lose meaningful
        // resolution.
        let v120 = WheelV120 {
            x: v120_accelerated.x as i32,
            y: v120_accelerated.y as i32,
        };
        let wheel_degrees = NormalizedCoords {
            x: v120.x as f64 / 120.0 * angle.x,
            y: v120.y as f64 / 120.0 * angle.y,
        };
        if v120.x != 0 {
            evdev_notify_axis_wheel(
                device,
                time,
                bit(LibinputPointerAxis::ScrollHorizontal as u32),
                &wheel_degrees,
                &v120,
            );
        }
        if v120.y != 0 {
            evdev_notify_axis_wheel(
                device,
                time,
                bit(LibinputPointerAxis::ScrollVertical as u32),
                &wheel_degrees,
                &v120,
            );
        }
        dispatch.wheel.borrow_mut().hi_res = DeviceCoords { x: 0, y: 0 };
    }

    // Low-resolution wheel events
    if wheel.lo_res.x != 0 || wheel.lo_res.y != 0 {
        // Do not accelerate low-resolution wheel events: they use different units than
        // high-resolution events and should not be accelerated with the same function.
        let discrete = DiscreteCoords {
            x: wheel.lo_res.x,
            y: -wheel.lo_res.y,
        };
        let wheel_degrees = NormalizedCoords {
            x: discrete.x as f64 * angle.x,
            y: discrete.y as f64 * angle.y,
        };
        if discrete.x != 0 {
            evdev_notify_axis_legacy_wheel(
                device,
                time,
                bit(LibinputPointerAxis::ScrollHorizontal as u32),
                &wheel_degrees,
                &discrete,
            );
        }
        if discrete.y != 0 {
            evdev_notify_axis_legacy_wheel(
                device,
                time,
                bit(LibinputPointerAxis::ScrollVertical as u32),
                &wheel_degrees,
                &discrete,
            );
        }
        dispatch.wheel.borrow_mut().lo_res = DeviceCoords { x: 0, y: 0 };
    }
}

fn fallback_flush_absolute_motion(dispatch: &FallbackDispatch, device: &EvdevDevice, time: Usec) {
    if device.seat_caps.get() & EVDEV_DEVICE_POINTER == 0 {
        return;
    }

    let mut point = dispatch.abs.borrow().point;
    evdev_transform_absolute(device, &mut point);

    pointer_notify_motion_absolute(device, time, &point);
}

/// `ffs(~seat->slot_map) - 1`
fn first_free_seat_slot(slot_map: u32) -> i32 {
    let inv = !slot_map;
    if inv == 0 {
        -1
    } else {
        inv.trailing_zeros() as i32
    }
}

fn fallback_flush_mt_down(
    dispatch: &FallbackDispatch,
    device: &EvdevDevice,
    slot_idx: usize,
    time: Usec,
) -> bool {
    let seat = device.base.seat.get();

    if device.seat_caps.get() & EVDEV_DEVICE_TOUCH == 0 {
        return false;
    }

    if dispatch.mt.borrow().slots[slot_idx].seat_slot != -1 {
        evdev_log_bug_kernel!(device, "driver sent multiple touch down for the same slot");
        return false;
    }

    let seat_slot = first_free_seat_slot(seat.slot_map.get());
    dispatch.mt.borrow_mut().slots[slot_idx].seat_slot = seat_slot;

    if seat_slot == -1 {
        return false;
    }

    seat.slot_map
        .set(seat.slot_map.get() | bit(seat_slot as u32));
    let mut point = {
        let mut mt = dispatch.mt.borrow_mut(); // leaf
        let slot = &mut mt.slots[slot_idx];
        slot.hysteresis_center = slot.point;
        slot.point
    };
    evdev_transform_absolute(device, &mut point);

    touch_notify_touch_down(device, time, slot_idx as i32, seat_slot, &point);

    true
}

fn fallback_flush_mt_motion(
    dispatch: &FallbackDispatch,
    device: &EvdevDevice,
    slot_idx: usize,
    time: Usec,
) -> bool {
    if device.seat_caps.get() & EVDEV_DEVICE_TOUCH == 0 {
        return false;
    }

    let (seat_slot, mut point) = {
        let mt = dispatch.mt.borrow(); // leaf
        (mt.slots[slot_idx].seat_slot, mt.slots[slot_idx].point)
    };

    if seat_slot == -1 {
        return false;
    }

    if fallback_filter_defuzz_touch(dispatch, device, slot_idx) {
        return false;
    }

    evdev_transform_absolute(device, &mut point);
    touch_notify_touch_motion(device, time, slot_idx as i32, seat_slot, &point);

    true
}

fn fallback_flush_mt_up(
    dispatch: &FallbackDispatch,
    device: &EvdevDevice,
    slot_idx: usize,
    time: Usec,
) -> bool {
    let seat = device.base.seat.get();

    if device.seat_caps.get() & EVDEV_DEVICE_TOUCH == 0 {
        return false;
    }

    let seat_slot = std::mem::replace(&mut dispatch.mt.borrow_mut().slots[slot_idx].seat_slot, -1);

    if seat_slot == -1 {
        return false;
    }

    seat.slot_map
        .set(seat.slot_map.get() & !bit(seat_slot as u32));

    touch_notify_touch_up(device, time, slot_idx as i32, seat_slot);

    true
}

fn fallback_flush_mt_cancel(
    dispatch: &FallbackDispatch,
    device: &EvdevDevice,
    slot_idx: usize,
    time: Usec,
) -> bool {
    let seat = device.base.seat.get();

    if device.seat_caps.get() & EVDEV_DEVICE_TOUCH == 0 {
        return false;
    }

    let seat_slot = std::mem::replace(&mut dispatch.mt.borrow_mut().slots[slot_idx].seat_slot, -1);

    if seat_slot == -1 {
        return false;
    }

    seat.slot_map
        .set(seat.slot_map.get() & !bit(seat_slot as u32));

    touch_notify_touch_cancel(device, time, slot_idx as i32, seat_slot);

    true
}

fn fallback_flush_st_down(dispatch: &FallbackDispatch, device: &EvdevDevice, time: Usec) -> bool {
    let seat = device.base.seat.get();

    if device.seat_caps.get() & EVDEV_DEVICE_TOUCH == 0 {
        return false;
    }

    if dispatch.abs.borrow().seat_slot != -1 {
        evdev_log_bug_kernel!(device, "driver sent multiple touch down for the same slot");
        return false;
    }

    let seat_slot = first_free_seat_slot(seat.slot_map.get());
    dispatch.abs.borrow_mut().seat_slot = seat_slot;

    if seat_slot == -1 {
        return false;
    }

    seat.slot_map
        .set(seat.slot_map.get() | bit(seat_slot as u32));

    let mut point = dispatch.abs.borrow().point;
    evdev_transform_absolute(device, &mut point);

    touch_notify_touch_down(device, time, -1, seat_slot, &point);

    true
}

fn fallback_flush_st_motion(dispatch: &FallbackDispatch, device: &EvdevDevice, time: Usec) -> bool {
    let (mut point, seat_slot) = {
        let abs = dispatch.abs.borrow(); // leaf
        (abs.point, abs.seat_slot)
    };
    evdev_transform_absolute(device, &mut point);

    if seat_slot == -1 {
        return false;
    }

    touch_notify_touch_motion(device, time, -1, seat_slot, &point);

    true
}

fn fallback_flush_st_up(dispatch: &FallbackDispatch, device: &EvdevDevice, time: Usec) -> bool {
    let seat = device.base.seat.get();

    if device.seat_caps.get() & EVDEV_DEVICE_TOUCH == 0 {
        return false;
    }

    let seat_slot = std::mem::replace(&mut dispatch.abs.borrow_mut().seat_slot, -1);

    if seat_slot == -1 {
        return false;
    }

    seat.slot_map
        .set(seat.slot_map.get() & !bit(seat_slot as u32));

    touch_notify_touch_up(device, time, -1, seat_slot);

    true
}

fn fallback_flush_st_cancel(dispatch: &FallbackDispatch, device: &EvdevDevice, time: Usec) -> bool {
    let seat = device.base.seat.get();

    if device.seat_caps.get() & EVDEV_DEVICE_TOUCH == 0 {
        return false;
    }

    let seat_slot = std::mem::replace(&mut dispatch.abs.borrow_mut().seat_slot, -1);

    if seat_slot == -1 {
        return false;
    }

    seat.slot_map
        .set(seat.slot_map.get() & !bit(seat_slot as u32));

    touch_notify_touch_cancel(device, time, -1, seat_slot);

    true
}

fn fallback_process_touch_button(
    dispatch: &FallbackDispatch,
    _device: &EvdevDevice,
    _time: Usec,
    value: i32,
) {
    let flag = if value != 0 {
        EVDEV_ABSOLUTE_TOUCH_DOWN
    } else {
        EVDEV_ABSOLUTE_TOUCH_UP
    };
    dispatch
        .pending_event
        .set(dispatch.pending_event.get() | flag);
}

fn fallback_process_key(
    dispatch: &FallbackDispatch,
    device: &EvdevDevice,
    e: &mut EvdevEvent,
    time: Usec,
) {
    // ignore kernel key repeat
    if e.value == 2 {
        return;
    }

    if evdev_usage_eq(e.usage, EVDEV_BTN_TOUCH) {
        if !device.is_mt.get() {
            fallback_process_touch_button(dispatch, device, time, e.value);
        }
        return;
    }

    let is_button = evdev_usage_is_button(e.usage);
    let is_key = evdev_usage_is_key(e.usage);

    // Ignore key release events from the kernel for keys that libinput never got a pressed event
    // for or key presses for keys that we think are still down
    if is_button || is_key {
        if (e.value != 0 && hw_is_key_down(dispatch, e.usage))
            || (e.value == 0 && !hw_is_key_down(dispatch, e.usage))
        {
            return;
        }

        dispatch
            .pending_event
            .set(dispatch.pending_event.get() | EVDEV_KEY);
    }

    hw_set_key_down(dispatch, e.usage, e.value);

    if is_key {
        fallback_keyboard_notify_key(
            dispatch,
            device,
            time,
            e.usage,
            if e.value != 0 {
                LibinputKeyState::Pressed
            } else {
                LibinputKeyState::Released
            },
        );
    }
}

fn fallback_process_touch(
    dispatch: &FallbackDispatch,
    device: &EvdevDevice,
    e: &mut EvdevEvent,
    _time: Usec,
) {
    let cur = dispatch.mt.borrow().slot as usize;

    match evdev_usage_enum(e.usage) {
        EVDEV_ABS_MT_SLOT => {
            let slots_len = dispatch.mt.borrow().slots.len();
            if e.value as usize >= slots_len {
                evdev_log_bug_libinput!(
                    device,
                    "exceeded slot count ({} of max {})\n",
                    e.value,
                    slots_len
                );
                e.value = slots_len as i32 - 1;
            }
            dispatch.mt.borrow_mut().slot = e.value;
        }
        EVDEV_ABS_MT_TRACKING_ID => {
            if e.value >= 0 {
                dispatch
                    .pending_event
                    .set(dispatch.pending_event.get() | EVDEV_ABSOLUTE_MT);
                dispatch.mt.borrow_mut().slots[cur].state = MtSlotState::Begin;
                if dispatch.mt.borrow().has_palm {
                    let v = device
                        .evdev
                        .borrow()
                        .get_slot_value(cur as u32, ev::ABS_MT_TOOL_TYPE);
                    let palm = match v {
                        // new touch, no cancel needed
                        ev::MT_TOOL_PALM => PalmState::WasPalm,
                        _ => PalmState::None,
                    };
                    dispatch.mt.borrow_mut().slots[cur].palm_state = palm;
                } else {
                    dispatch.mt.borrow_mut().slots[cur].palm_state = PalmState::None;
                }
            } else {
                dispatch
                    .pending_event
                    .set(dispatch.pending_event.get() | EVDEV_ABSOLUTE_MT);
                dispatch.mt.borrow_mut().slots[cur].state = MtSlotState::End;
            }
            dispatch.mt.borrow_mut().slots[cur].dirty = true;
        }
        EVDEV_ABS_MT_POSITION_X => {
            evdev_device_check_abs_axis_range(device, e.usage, e.value);
            let mut mt = dispatch.mt.borrow_mut(); // leaf
            let slot = mt.slot as usize;
            mt.slots[slot].point.x = e.value;
            mt.slots[cur].dirty = true;
            drop(mt);
            dispatch
                .pending_event
                .set(dispatch.pending_event.get() | EVDEV_ABSOLUTE_MT);
        }
        EVDEV_ABS_MT_POSITION_Y => {
            evdev_device_check_abs_axis_range(device, e.usage, e.value);
            let mut mt = dispatch.mt.borrow_mut(); // leaf
            let slot = mt.slot as usize;
            mt.slots[slot].point.y = e.value;
            mt.slots[cur].dirty = true;
            drop(mt);
            dispatch
                .pending_event
                .set(dispatch.pending_event.get() | EVDEV_ABSOLUTE_MT);
        }
        EVDEV_ABS_MT_TOOL_TYPE => {
            // The transitions matter - we (may) need to send a touch cancel event if we just
            // switched to a palm touch. And the kernel may switch back to finger but we keep the
            // touch as palm - but then we need to reset correctly on a new touch sequence.
            let mut mt = dispatch.mt.borrow_mut(); // leaf
            let slot = &mut mt.slots[cur];
            match e.value {
                ev::MT_TOOL_PALM => {
                    if slot.palm_state == PalmState::None {
                        slot.palm_state = PalmState::New;
                    }
                }
                _ => {
                    if slot.palm_state == PalmState::IsPalm {
                        slot.palm_state = PalmState::WasPalm;
                    }
                }
            }
            slot.dirty = true;
            drop(mt);
            dispatch
                .pending_event
                .set(dispatch.pending_event.get() | EVDEV_ABSOLUTE_MT);
        }
        _ => {}
    }
}

fn fallback_process_absolute_motion(
    dispatch: &FallbackDispatch,
    device: &EvdevDevice,
    e: &EvdevEvent,
) {
    match evdev_usage_enum(e.usage) {
        EVDEV_ABS_X => {
            evdev_device_check_abs_axis_range(device, e.usage, e.value);
            dispatch.abs.borrow_mut().point.x = e.value;
            dispatch
                .pending_event
                .set(dispatch.pending_event.get() | EVDEV_ABSOLUTE_MOTION);
        }
        EVDEV_ABS_Y => {
            evdev_device_check_abs_axis_range(device, e.usage, e.value);
            dispatch.abs.borrow_mut().point.y = e.value;
            dispatch
                .pending_event
                .set(dispatch.pending_event.get() | EVDEV_ABSOLUTE_MOTION);
        }
        _ => {}
    }
}

fn fallback_lid_keyboard_event(dispatch: &FallbackDispatch, time: Usec, event: &LibinputEvent) {
    if !dispatch.lid.borrow().is_closed {
        return;
    }

    if event.type_ != LibinputEventType::KeyboardKey {
        return;
    }

    let device = dispatch.device.pin();

    if dispatch.lid.borrow().reliability == SwitchReliability::WriteOpen {
        let evs = [
            input_event_init(
                usec_from_uint64_t(0),
                ev::EV_SW as u32,
                ev::SW_LID as u32,
                0,
            ),
            input_event_init(
                usec_from_uint64_t(0),
                ev::EV_SYN as u32,
                ev::SYN_REPORT as u32,
                0,
            ),
        ];

        // PORT: write(2) on libevdev_get_fd() goes through hypertk-evdev so simulated devices receive it too.
        let rc = device.evdev.borrow().write_events(&evs);

        if let Err(err) = rc {
            evdev_log_error!(device, "failed to write SW_LID state ({})", err);
        }

        // In case write() fails, we sync the lid state manually regardless.
    }

    // Posting the event here means we preempt the keyboard events that caused us to wake up, so
    // the lid event is always passed on before the key event.
    dispatch.lid.borrow_mut().is_closed = false;
    fallback_lid_notify_toggle(dispatch, &device, time);
}

fn fallback_lid_toggle_keyboard_listener(
    dispatch: &FallbackDispatch,
    kbd: &EvdevPairedDevice,
    is_closed: bool,
) {
    let kbd_device = kbd.device.get();
    assert!(kbd_device.valid());

    libinput_device_remove_event_listener(&kbd.listener);

    if is_closed {
        let weak = dispatch.self_.clone();
        libinput_device_add_event_listener(
            &kbd_device.pin(),
            &kbd.listener,
            Rc::new(move |time, event| {
                if let Some(d) = weak.try_pin() {
                    fallback_lid_keyboard_event(&d, time, event);
                }
            }),
        );
    } else {
        // libinput_device_init_event_listener: remove already reset the listener.
    }
}

fn fallback_lid_toggle_keyboard_listeners(dispatch: &FallbackDispatch, is_closed: bool) {
    for kbd in dispatch.lid_paired_keyboard_list.snapshot() {
        if !kbd.device.get().valid() {
            continue;
        }

        fallback_lid_toggle_keyboard_listener(dispatch, &kbd, is_closed);
    }
}

fn fallback_process_switch(
    dispatch: &FallbackDispatch,
    device: &EvdevDevice,
    e: &EvdevEvent,
    time: Usec,
) {
    // TODO: this should to move to handle_state

    match evdev_usage_enum(e.usage) {
        EVDEV_SW_LID => {
            let is_closed = e.value != 0;

            fallback_lid_toggle_keyboard_listeners(dispatch, is_closed);

            if dispatch.lid.borrow().is_closed == is_closed {
                return;
            }

            dispatch.lid.borrow_mut().is_closed = is_closed;
            fallback_lid_notify_toggle(dispatch, device, time);
        }
        EVDEV_SW_TABLET_MODE => {
            if dispatch.tablet_mode_sw_state.get() == e.value {
                return;
            }

            dispatch.tablet_mode_sw_state.set(e.value);
            let state = if e.value != 0 {
                LibinputSwitchState::On
            } else {
                LibinputSwitchState::Off
            };
            switch_notify_toggle(device, time, LibinputSwitch::TabletMode, state);
        }
        EVDEV_SW_KEYPAD_SLIDE => {
            if dispatch.keypad_slide_sw_state.get() == e.value {
                return;
            }

            dispatch.keypad_slide_sw_state.set(e.value);
            let state = if e.value != 0 {
                LibinputSwitchState::On
            } else {
                LibinputSwitchState::Off
            };
            switch_notify_toggle(device, time, LibinputSwitch::KeypadSlide, state);
        }
        _ => {}
    }
}

fn fallback_reject_relative(device: &EvdevDevice, e: &EvdevEvent, _time: Usec) -> bool {
    match evdev_usage_enum(e.usage) {
        EVDEV_REL_X | EVDEV_REL_Y => {
            if device.seat_caps.get() & EVDEV_DEVICE_POINTER == 0 {
                evdev_log_bug_libinput_ratelimit!(
                    device,
                    &device.nonpointer_rel_limit,
                    "REL_X/Y from a non-pointer device\n"
                );
                return true;
            }
        }
        _ => {}
    }
    false
}

fn fallback_rotate_wheel(dispatch: &FallbackDispatch, e: &mut EvdevEvent) {
    // Special case: if we're upside down (-ish), swap the direction of the wheels so that
    // user-down means scroll down. This isn't done for any other angle since it's not clear what
    // the heuristics should be.
    let angle = dispatch.rotation.borrow().angle as f64;
    if (160.0..=220.0).contains(&angle) {
        e.value *= -1;
    }
}

fn fallback_process_relative(
    dispatch: &FallbackDispatch,
    device: &EvdevDevice,
    e: &mut EvdevEvent,
    time: Usec,
) {
    if fallback_reject_relative(device, e, time) {
        return;
    }

    match evdev_usage_enum(e.usage) {
        EVDEV_REL_X => {
            dispatch.rel.borrow_mut().x += e.value;
            dispatch
                .pending_event
                .set(dispatch.pending_event.get() | EVDEV_RELATIVE_MOTION);
        }
        EVDEV_REL_Y => {
            dispatch.rel.borrow_mut().y += e.value;
            dispatch
                .pending_event
                .set(dispatch.pending_event.get() | EVDEV_RELATIVE_MOTION);
        }
        EVDEV_REL_WHEEL => {
            fallback_rotate_wheel(dispatch, e);
            dispatch.wheel.borrow_mut().lo_res.y += e.value;
        }
        EVDEV_REL_HWHEEL => {
            fallback_rotate_wheel(dispatch, e);
            dispatch.wheel.borrow_mut().lo_res.x += e.value;
        }
        EVDEV_REL_WHEEL_HI_RES => {
            fallback_rotate_wheel(dispatch, e);
            dispatch.wheel.borrow_mut().hi_res.y += e.value;
        }
        EVDEV_REL_HWHEEL_HI_RES => {
            fallback_rotate_wheel(dispatch, e);
            dispatch.wheel.borrow_mut().hi_res.x += e.value;
        }
        _ => {}
    }
}

fn fallback_process_absolute(
    dispatch: &FallbackDispatch,
    device: &EvdevDevice,
    e: &mut EvdevEvent,
    time: Usec,
) {
    if device.is_mt.get() {
        fallback_process_touch(dispatch, device, e, time);
    } else {
        fallback_process_absolute_motion(dispatch, device, e);
    }
}

fn fallback_any_button_down(dispatch: &FallbackDispatch, device: &EvdevDevice) -> bool {
    let mut usage = evdev_usage_from(EVDEV_BTN_LEFT);
    while evdev_usage_lt(usage, EVDEV_BTN_JOYSTICK) {
        if device
            .evdev
            .borrow()
            .has_event_code(ev::EV_KEY, evdev_usage_code(usage))
            && hw_is_key_down(dispatch, usage)
        {
            return true;
        }
        usage = evdev_usage_next(usage);
    }
    false
}

fn fallback_arbitrate_touch(dispatch: &FallbackDispatch, slot_idx: usize) -> bool {
    let mut discard = false;
    let mut point = dispatch.mt.borrow().slots[slot_idx].point;
    evdev_transform_absolute(&dispatch.device.pin(), &mut point);

    let arbitration = dispatch.arbitration.get();
    if arbitration.state == EvdevArbitrationState::IgnoreRect
        && point_in_rect(&point, &arbitration.rect)
    {
        dispatch.mt.borrow_mut().slots[slot_idx].palm_state = PalmState::IsPalm;
        discard = true;
    }

    discard
}

fn fallback_flush_mt_events(dispatch: &FallbackDispatch, device: &EvdevDevice, time: Usec) -> bool {
    let mut sent = false;

    let slots_len = dispatch.mt.borrow().slots.len();
    for i in 0..slots_len {
        if !dispatch.mt.borrow().slots[i].dirty {
            continue;
        }

        dispatch.mt.borrow_mut().slots[i].dirty = false;

        let slot = dispatch.mt.borrow().slots[i];

        // Any palm state other than PALM_NEW means we've either already cancelled the touch or
        // the touch was never a finger anyway and we didn't send the begin.
        if slot.palm_state == PalmState::New {
            if slot.state != MtSlotState::Begin {
                sent = fallback_flush_mt_cancel(dispatch, device, i, time);
            }
            dispatch.mt.borrow_mut().slots[i].palm_state = PalmState::IsPalm;
        } else if slot.palm_state == PalmState::None {
            match slot.state {
                MtSlotState::Begin => {
                    if !fallback_arbitrate_touch(dispatch, i) {
                        sent = fallback_flush_mt_down(dispatch, device, i, time);
                    }
                }
                MtSlotState::Update => sent = fallback_flush_mt_motion(dispatch, device, i, time),
                MtSlotState::End => sent = fallback_flush_mt_up(dispatch, device, i, time),
                MtSlotState::None => {}
            }
        }

        // State machine continues independent of the palm state
        let mut mt = dispatch.mt.borrow_mut(); // leaf
        let slot = &mut mt.slots[i];
        match slot.state {
            MtSlotState::Begin => slot.state = MtSlotState::Update,
            MtSlotState::Update => {}
            MtSlotState::End => slot.state = MtSlotState::None,
            // touch arbitration may swallow the begin, so we may get updates for a touch still
            // in NONE state
            MtSlotState::None => {}
        }
    }

    sent
}

fn fallback_handle_state(dispatch: &FallbackDispatch, device: &EvdevDevice, time: Usec) {
    let mut need_touch_frame = false;
    let pending = dispatch.pending_event.get();

    // Relative motion
    if pending & EVDEV_RELATIVE_MOTION != 0 {
        fallback_flush_relative_motion(dispatch, device, time);
    }

    // Single touch or absolute pointer devices
    if pending & EVDEV_ABSOLUTE_TOUCH_DOWN != 0 {
        if fallback_flush_st_down(dispatch, device, time) {
            need_touch_frame = true;
        }
    } else if pending & EVDEV_ABSOLUTE_MOTION != 0 {
        if device.seat_caps.get() & EVDEV_DEVICE_TOUCH != 0 {
            if fallback_flush_st_motion(dispatch, device, time) {
                need_touch_frame = true;
            }
        } else if device.seat_caps.get() & EVDEV_DEVICE_POINTER != 0 {
            fallback_flush_absolute_motion(dispatch, device, time);
        }
    }

    if pending & EVDEV_ABSOLUTE_TOUCH_UP != 0 {
        if fallback_flush_st_up(dispatch, device, time) {
            need_touch_frame = true;
        }
    }

    // Multitouch devices
    if pending & EVDEV_ABSOLUTE_MT != 0 {
        need_touch_frame = fallback_flush_mt_events(dispatch, device, time);
    }

    if need_touch_frame {
        touch_notify_frame(device, time);
    }

    fallback_flush_wheels(dispatch, device, time);

    // Buttons and keys
    if pending & EVDEV_KEY != 0 {
        let mut usage = evdev_usage_from(EVDEV_KEY_RESERVED);
        while evdev_usage_le(usage, EVDEV_KEY_MAX) {
            if hw_key_has_changed(dispatch, usage) && evdev_usage_is_button(usage) {
                let state = if hw_is_key_down(dispatch, usage) {
                    LibinputButtonState::Pressed
                } else {
                    LibinputButtonState::Released
                };
                let button = evdev_to_left_handed(device, usage);
                fallback_notify_physical_button(dispatch, device, time, button, state);
            }
            usage = evdev_usage_next(usage);
        }

        hw_key_update_last_state(dispatch);
    }

    dispatch.pending_event.set(EVDEV_NONE);
}

fn fallback_interface_process_event(
    dispatch: &FallbackDispatch,
    device: &EvdevDevice,
    event: &mut EvdevEvent,
    time: Usec,
) {
    thread_local! {
        /// `static bool warned`: one flag for every fallback device, as upstream.
        static WARNED: std::cell::Cell<bool> = const { std::cell::Cell::new(false) };
    }

    if dispatch.arbitration.borrow().in_arbitration {
        if !WARNED.get() {
            evdev_log_debug!(device, "dropping events due to touch arbitration\n");
            WARNED.set(true);
        }
        return;
    }

    WARNED.set(false);

    let type_ = evdev_event_type(event);
    match type_ {
        ev::EV_REL => fallback_process_relative(dispatch, device, event, time),
        ev::EV_ABS => fallback_process_absolute(dispatch, device, event, time),
        ev::EV_KEY => fallback_process_key(dispatch, device, event, time),
        ev::EV_SW => fallback_process_switch(dispatch, device, event, time),
        ev::EV_SYN => fallback_handle_state(dispatch, device, time),
        _ => {}
    }
}

fn cancel_touches(
    dispatch: &FallbackDispatch,
    device: &EvdevDevice,
    rect: Option<&DeviceCoordRect>,
    time: Usec,
) {
    let mut need_frame = false;

    let mut point = dispatch.abs.borrow().point;
    evdev_transform_absolute(device, &mut point);
    if rect.is_none_or(|r| point_in_rect(&point, r)) {
        need_frame = fallback_flush_st_cancel(dispatch, device, time);
    }

    let slots_len = dispatch.mt.borrow().slots.len();
    for idx in 0..slots_len {
        let slot = dispatch.mt.borrow().slots[idx];
        let mut point = slot.point;
        evdev_transform_absolute(device, &mut point);

        if slot.seat_slot == -1 {
            continue;
        }

        if rect.is_none_or(|r| point_in_rect(&point, r))
            && fallback_flush_mt_cancel(dispatch, device, idx, time)
        {
            need_frame = true;
        }
    }

    if need_frame {
        touch_notify_frame(device, time);
    }
}

fn release_pressed_keys(dispatch: &FallbackDispatch, device: &EvdevDevice, time: Usec) {
    let mut usage = evdev_usage_from(EVDEV_KEY_RESERVED);
    while evdev_usage_le(usage, EVDEV_KEY_MAX) {
        let mut count = get_key_down_count(device, usage);

        if count != 0 {
            if count > 1 {
                evdev_log_bug_libinput!(
                    device,
                    "key {} is down {} times.\n",
                    evdev_usage_code(usage),
                    count
                );
            }

            if evdev_usage_is_key(usage) {
                fallback_keyboard_notify_key(
                    dispatch,
                    device,
                    time,
                    usage,
                    LibinputKeyState::Released,
                );
            } else if evdev_usage_is_button(usage) {
                // Note: the left-handed configuration is nonzero for the mapped button (not the
                // physical button), in get_key_down_count(). We must not map this to left-handed
                // again, see #881.
                evdev_pointer_notify_button(device, time, usage, LibinputButtonState::Released);
            }

            count = get_key_down_count(device, usage);
            if count != 0 {
                evdev_log_bug_libinput!(
                    device,
                    "releasing key {} failed.\n",
                    evdev_usage_enum(usage)
                );
                break;
            }
        }
        usage = evdev_usage_next(usage);
    }
}

fn fallback_return_to_neutral_state(dispatch: &FallbackDispatch, device: &EvdevDevice) {
    let libinput = evdev_libinput_context(device);
    let time = libinput_now(&libinput);

    if usec_is_zero(time) {
        return;
    }

    cancel_touches(dispatch, device, None, time);
    release_pressed_keys(dispatch, device, time);
    dispatch.hw_key_mask.set([0; NLONGS_KEY_CNT]);
    // PORT: upstream clears hw_key_mask twice (sizeof last_hw_key_mask); last_hw_key_mask stays as is.
    dispatch.hw_key_mask.set([0; NLONGS_KEY_CNT]);
}

impl EvdevDispatch for FallbackDispatch {
    fn dispatch_type(&self) -> EvdevDispatchType {
        EvdevDispatchType::Fallback
    }

    fn sendevents(&self) -> &EvdevDispatchSendevents {
        &self.sendevents
    }

    fn process(&self, device: &EvdevDevice, frame: &mut EvdevFrame, time: Usec) {
        for event in evdev_frame_get_events_mut(frame) {
            fallback_interface_process_event(self, device, event, time);
        }
    }

    fn suspend(&self, device: &EvdevDevice) {
        fallback_return_to_neutral_state(self, device);
    }

    fn remove(&self) {
        libinput_timer_cancel(&self.arbitration_timer.get());

        let listener = self.tablet_mode_other.borrow().listener.clone();
        libinput_device_remove_event_listener(&listener);

        for kbd in self.lid_paired_keyboard_list.take() {
            evdev_paired_device_destroy(&kbd);
        }
    }

    fn destroy(&self) {
        let timer = self.arbitration_timer.get();
        if timer.valid() {
            libinput_timer_destroy(&timer);
        }
    }

    fn device_added(&self, device: &EvdevDevice, added_device: &EvdevDevice) {
        fallback_interface_device_added(device, added_device);
    }

    fn device_removed(&self, device: &EvdevDevice, removed_device: &EvdevDevice) {
        fallback_interface_device_removed(device, removed_device);
    }

    /// treat as remove
    fn device_suspended(&self, device: &EvdevDevice, suspended_device: &EvdevDevice) {
        fallback_interface_device_removed(device, suspended_device);
    }

    /// treat as add
    fn device_resumed(&self, device: &EvdevDevice, resumed_device: &EvdevDevice) {
        fallback_interface_device_added(device, resumed_device);
    }

    fn post_added(&self, device: &EvdevDevice) {
        fallback_interface_sync_initial_state(self, device);
    }

    fn has_touch_arbitration_toggle(&self) -> bool {
        true
    }

    fn touch_arbitration_toggle(
        &self,
        device: &EvdevDevice,
        which: EvdevArbitrationState,
        phys_rect: Option<&PhysRect>,
        time: Usec,
    ) {
        fallback_interface_toggle_touch(self, device, which, phys_rect, time);
    }

    fn has_touch_arbitration_update_rect(&self) -> bool {
        true
    }

    fn touch_arbitration_update_rect(
        &self,
        device: &EvdevDevice,
        phys_rect: &PhysRect,
        _time: Usec,
    ) {
        // Existing touches do not change, we just update the rect and only new touches in these
        // areas will be ignored. If you want to paint over your finger, be my guest.
        let rect = evdev_phys_rect_to_units(device, phys_rect);
        self.arbitration.borrow_mut().rect = rect;
    }

    fn get_switch_state(&self, sw: LibinputSwitch) -> LibinputSwitchState {
        match sw {
            LibinputSwitch::TabletMode => {
                if self.tablet_mode_sw_state.get() != 0 {
                    LibinputSwitchState::On
                } else {
                    LibinputSwitchState::Off
                }
            }
            LibinputSwitch::KeypadSlide => {
                if self.keypad_slide_sw_state.get() != 0 {
                    LibinputSwitchState::On
                } else {
                    LibinputSwitchState::Off
                }
            }
            // Internal function only, so we can abort here
            _ => std::process::abort(),
        }
    }
}

fn fallback_interface_sync_initial_state(dispatch: &FallbackDispatch, device: &EvdevDevice) {
    let time = libinput_now(&evdev_libinput_context(device));

    if device.tags.get() & EVDEV_TAG_LID_SWITCH != 0 {
        let is_closed = device.evdev.borrow().get_event_value(ev::EV_SW, ev::SW_LID) != 0;
        {
            let mut lid = dispatch.lid.borrow_mut(); // leaf
            lid.is_closed = is_closed;
            lid.is_closed_client_state = false;
        }

        // For the initial state sync, we depend on whether the lid switch is reliable. If we know
        // it's reliable, we sync as expected. If we're not sure, we ignore the initial state and
        // only sync on the first future lid close event. Laptops with a broken switch that always
        // have the switch in 'on' state thus don't mess up our touchpad.
        if is_closed && dispatch.lid.borrow().reliability == SwitchReliability::Reliable {
            fallback_lid_notify_toggle(dispatch, device, time);
        }
    }

    if dispatch.tablet_mode_sw_state.get() != 0 {
        switch_notify_toggle(
            device,
            time,
            LibinputSwitch::TabletMode,
            LibinputSwitchState::On,
        );
    }

    if dispatch.keypad_slide_sw_state.get() != 0 {
        switch_notify_toggle(
            device,
            time,
            LibinputSwitch::KeypadSlide,
            LibinputSwitchState::On,
        );
    }
}

fn fallback_interface_toggle_touch(
    dispatch: &FallbackDispatch,
    device: &EvdevDevice,
    which: EvdevArbitrationState,
    phys_rect: Option<&PhysRect>,
    time: Usec,
) {
    if which == dispatch.arbitration.borrow().state {
        return;
    }

    let state = match which {
        EvdevArbitrationState::NotActive => {
            // if in-kernel arbitration is in use and there is a touch and a pen in proximity,
            // lifting the pen out of proximity causes a touch begin for the touch. On a hand-lift
            // the proximity out precedes the touch up by a few ms, so we get what looks like a
            // tap. Fix this by delaying arbitration by just a little bit so that any touch in
            // event is caught as palm touch.
            libinput_timer_set(&dispatch.arbitration_timer.get(), usec_add_millis(time, 90));
            "not-active"
        }
        EvdevArbitrationState::IgnoreRect => {
            let phys_rect = phys_rect.expect("ignore-rect needs a rect");
            let rect = evdev_phys_rect_to_units(device, phys_rect);
            cancel_touches(dispatch, device, Some(&rect), time);
            dispatch.arbitration.borrow_mut().rect = rect;
            "ignore-rect"
        }
        EvdevArbitrationState::IgnoreAll => {
            libinput_timer_cancel(&dispatch.arbitration_timer.get());
            fallback_return_to_neutral_state(dispatch, device);
            dispatch.arbitration.borrow_mut().in_arbitration = true;
            "ignore-all"
        }
    };

    evdev_log_debug!(device, "Touch arbitration state now {}\n", state);

    dispatch.arbitration.borrow_mut().state = which;
}

fn fallback_lid_pair_keyboard(lid_switch: &EvdevDevice, keyboard: &EvdevDevice) {
    let dispatch = fallback_dispatch(&lid_switch.dispatch.get());

    if (keyboard.tags.get() & EVDEV_TAG_KEYBOARD) == 0
        || (lid_switch.tags.get() & EVDEV_TAG_LID_SWITCH) == 0
    {
        return;
    }

    if (keyboard.tags.get() & EVDEV_TAG_INTERNAL_KEYBOARD) == 0 {
        return;
    }

    let mut count = 0;
    for _ in dispatch.lid_paired_keyboard_list.snapshot() {
        count += 1;
        if count > 3 {
            evdev_log_info!(lid_switch, "lid: too many internal keyboards\n");
            break;
        }
    }

    let kbd = Rc::new(EvdevPairedDevice {
        device: Mut::new(keyboard.base.self_.get()),
        listener: libinput_device_init_event_listener(),
        flags: Mut::new(0),
    });
    dispatch
        .lid_paired_keyboard_list
        .borrow_mut()
        .insert(0, kbd.clone());
    evdev_log_debug!(
        lid_switch,
        "lid: keyboard paired with {}<->{}\n",
        lid_switch.devname.get(),
        keyboard.devname.get()
    );

    // We need to init the event listener now only if the reported state is closed.
    let is_closed = dispatch.lid.borrow().is_closed;
    if is_closed {
        fallback_lid_toggle_keyboard_listener(&dispatch, &kbd, is_closed);
    }
}

fn fallback_resume(dispatch: &FallbackDispatch, device: &EvdevDevice) {
    if dispatch.sendevents.current_mode.get() == LIBINPUT_CONFIG_SEND_EVENTS_DISABLED {
        return;
    }

    evdev_device_resume(device);
}

fn fallback_suspend(_dispatch: &FallbackDispatch, device: &EvdevDevice) {
    evdev_device_suspend(device);
}

fn fallback_tablet_mode_switch_event(
    dispatch: &FallbackDispatch,
    _time: Usec,
    event: &LibinputEvent,
) {
    let device = dispatch.device.pin();

    if libinput_event_get_type(event) != LibinputEventType::SwitchToggle {
        return;
    }

    let Some(swev) = libinput_event_get_switch_event(event) else {
        return;
    };
    if libinput_event_switch_get_switch(swev) != LibinputSwitch::TabletMode {
        return;
    }

    match libinput_event_switch_get_switch_state(swev) {
        LibinputSwitchState::Off => {
            fallback_resume(dispatch, &device);
            evdev_log_debug!(device, "tablet-mode: resuming device\n");
        }
        LibinputSwitchState::On => {
            fallback_suspend(dispatch, &device);
            evdev_log_debug!(device, "tablet-mode: suspending device\n");
        }
    }
}

fn fallback_pair_tablet_mode(keyboard: &EvdevDevice, tablet_mode_switch: &EvdevDevice) {
    let dispatch = fallback_dispatch(&keyboard.dispatch.get());
    let tags = keyboard.tags.get();

    if tags & EVDEV_TAG_EXTERNAL_KEYBOARD != 0 {
        return;
    }

    if tags & EVDEV_TAG_TRACKPOINT != 0 {
        if tags & EVDEV_TAG_EXTERNAL_MOUSE != 0 {
            return;
        }
        // This filters out all internal keyboard-like devices (Video Switch)
    } else if (tags & EVDEV_TAG_INTERNAL_KEYBOARD) == 0 {
        return;
    }

    if evdev_device_has_model_quirk(keyboard, Quirk::ModelTabletModeNoSuspend) {
        return;
    }

    if (tablet_mode_switch.tags.get() & EVDEV_TAG_TABLET_MODE_SWITCH) == 0 {
        return;
    }

    if dispatch.tablet_mode_other.borrow().sw_device.valid() {
        return;
    }

    evdev_log_debug!(
        keyboard,
        "tablet-mode: paired {}<->{}\n",
        keyboard.devname.get(),
        tablet_mode_switch.devname.get()
    );

    let listener = dispatch.tablet_mode_other.borrow().listener.clone();
    let weak = dispatch.self_.clone();
    libinput_device_add_event_listener(
        tablet_mode_switch,
        &listener,
        Rc::new(move |time, event| {
            if let Some(d) = weak.try_pin() {
                fallback_tablet_mode_switch_event(&d, time, event);
            }
        }),
    );
    dispatch.tablet_mode_other.borrow_mut().sw_device = tablet_mode_switch.base.self_.get();

    if evdev_device_switch_get_state(tablet_mode_switch, LibinputSwitch::TabletMode)
        == LibinputSwitchState::On
    {
        evdev_log_debug!(keyboard, "tablet-mode: suspending device\n");
        fallback_suspend(&dispatch, keyboard);
    }
}

fn fallback_interface_device_added(device: &EvdevDevice, added_device: &EvdevDevice) {
    fallback_lid_pair_keyboard(device, added_device);
    fallback_pair_tablet_mode(device, added_device);
}

fn fallback_interface_device_removed(device: &EvdevDevice, removed_device: &EvdevDevice) {
    let dispatch = fallback_dispatch(&device.dispatch.get());

    for kbd in dispatch.lid_paired_keyboard_list.snapshot() {
        let Some(kbd_device) = kbd.device.get().try_pin() else {
            continue;
        };

        if !std::ptr::eq(&*kbd_device, removed_device) {
            continue;
        }

        evdev_paired_device_destroy(&kbd);
        dispatch
            .lid_paired_keyboard_list
            .erase_if(|k| Rc::ptr_eq(k, &kbd));
    }

    let sw_device = dispatch.tablet_mode_other.borrow().sw_device.clone();
    if sw_device
        .try_pin()
        .is_some_and(|d| std::ptr::eq(&*d, removed_device))
    {
        let listener = dispatch.tablet_mode_other.borrow().listener.clone();
        libinput_device_remove_event_listener(&listener);
        let mut other = dispatch.tablet_mode_other.borrow_mut(); // leaf
        other.listener = libinput_device_init_event_listener();
        other.sw_device = Wp::null();
    }
}

fn fallback_change_to_left_handed(device: &EvdevDevice) {
    let dispatch = fallback_dispatch(&device.dispatch.get());

    let lh = device.left_handed.get();
    if lh.want_enabled == lh.enabled {
        return;
    }

    if fallback_any_button_down(&dispatch, device) {
        return;
    }

    device.left_handed.borrow_mut().enabled = lh.want_enabled;
}

fn fallback_change_scroll_method(device: &EvdevDevice) {
    let dispatch = fallback_dispatch(&device.dispatch.get());

    let s = device.scroll.borrow().clone();
    if s.want_method == s.method
        && evdev_usage_cmp(s.want_button, s.button) == 0
        && s.want_lock_enabled == s.lock_enabled
    {
        return;
    }

    if fallback_any_button_down(&dispatch, device) {
        return;
    }

    {
        let mut s = device.scroll.borrow_mut(); // leaf
        s.method = s.want_method;
        s.button = s.want_button;
        s.lock_enabled = s.want_lock_enabled;
    }
    let lock_enabled = device.scroll.borrow().lock_enabled;
    evdev_set_button_scroll_lock_enabled(device, lock_enabled);
}

/// The rotation config of `fallback_init_rotation`.
pub struct FallbackRotationConfig;

impl ConfigRotation for FallbackRotationConfig {
    fn is_available(&self, _device: &EvdevDevice) -> i32 {
        // This function only gets called when we support rotation
        1
    }

    fn set_angle(&self, device: &EvdevDevice, degrees_cw: u32) -> LibinputConfigStatus {
        let dispatch = fallback_dispatch(&device.dispatch.get());
        let mut rotation = dispatch.rotation.borrow_mut(); // leaf

        rotation.angle = degrees_cw as i32;
        matrix_init_rotate(&mut rotation.matrix, degrees_cw as i32);

        LibinputConfigStatus::Success
    }

    fn get_angle(&self, device: &EvdevDevice) -> u32 {
        let dispatch = fallback_dispatch(&device.dispatch.get());
        dispatch.rotation.borrow().angle as u32
    }

    fn get_default_angle(&self, _device: &EvdevDevice) -> u32 {
        0
    }
}

fn fallback_init_rotation(dispatch: &FallbackDispatch, device: &EvdevDevice) {
    if device.tags.get() & EVDEV_TAG_TRACKPOINT != 0 {
        return;
    }

    matrix_init_identity(&mut dispatch.rotation.borrow_mut().matrix);
    device
        .base
        .config
        .rotation
        .set(Some(Rc::new(FallbackRotationConfig)));
}

fn fallback_dispatch_init_slots(dispatch: &FallbackDispatch, device: &EvdevDevice) -> i32 {
    if evdev_is_fake_mt_device(device)
        || !device
            .evdev
            .borrow()
            .has_event_code(ev::EV_ABS, ev::ABS_MT_POSITION_X)
        || !device
            .evdev
            .borrow()
            .has_event_code(ev::EV_ABS, ev::ABS_MT_POSITION_Y)
    {
        return 0;
    }

    // We only handle the slotted Protocol B in libinput. Devices with ABS_MT_POSITION_* but not
    // ABS_MT_SLOT require mtdev for conversion.
    // PORT: mtdev is not ported (optional C dependency), protocol-A devices get no slots.
    if !device
        .evdev
        .borrow()
        .has_event_code(ev::EV_ABS, ev::ABS_MT_SLOT)
    {
        return 0;
    }

    let evdev = device.evdev.borrow(); // leaf
    let num_slots = evdev.get_num_slots().max(0);
    let active_slot = evdev.get_current_slot();
    let mut slots = vec![MtSlot::default(); num_slots as usize];

    for (slot, s) in slots.iter_mut().enumerate() {
        s.seat_slot = -1;
        s.point.x = evdev.get_slot_value(slot as u32, ev::ABS_MT_POSITION_X);
        s.point.y = evdev.get_slot_value(slot as u32, ev::ABS_MT_POSITION_Y);
    }
    let has_palm = evdev.has_event_code(ev::EV_ABS, ev::ABS_MT_TOOL_TYPE);
    drop(evdev);

    let abs = device.abs.get();
    let mut mt = dispatch.mt.borrow_mut(); // leaf
    mt.slots = slots;
    mt.slot = active_slot;
    mt.has_palm = has_palm;

    if abs.absinfo_x.fuzz != 0 || abs.absinfo_y.fuzz != 0 {
        mt.want_hysteresis = true;
        mt.hysteresis_margin.x = abs.absinfo_x.fuzz / 2;
        mt.hysteresis_margin.y = abs.absinfo_y.fuzz / 2;
    }

    0
}

fn fallback_dispatch_init_rel(dispatch: &FallbackDispatch, _device: &EvdevDevice) {
    dispatch.rel.set(DeviceCoords { x: 0, y: 0 });
}

fn fallback_dispatch_init_abs(dispatch: &FallbackDispatch, device: &EvdevDevice) {
    if !device.evdev.borrow().has_event_code(ev::EV_ABS, ev::ABS_X) {
        return;
    }

    let abs = device.abs.get();
    {
        let mut a = dispatch.abs.borrow_mut(); // leaf
        a.point.x = abs.absinfo_x.value;
        a.point.y = abs.absinfo_y.value;
        a.seat_slot = -1;
    }

    evdev_device_init_abs_range_warnings(device);
}

fn fallback_dispatch_init_switch(dispatch: &FallbackDispatch, device: &EvdevDevice) {
    dispatch.lid_paired_keyboard_list.clear();

    if device.tags.get() & EVDEV_TAG_LID_SWITCH != 0 {
        let reliability = evdev_read_switch_reliability_prop(device);
        let mut lid = dispatch.lid.borrow_mut(); // leaf
        lid.reliability = reliability;
        lid.is_closed = false;
    }

    if device.tags.get() & EVDEV_TAG_TABLET_MODE_SWITCH != 0 {
        let val = device
            .evdev
            .borrow()
            .get_event_value(ev::EV_SW, ev::SW_TABLET_MODE);
        dispatch.tablet_mode_sw_state.set(val);
    }

    if device.tags.get() & EVDEV_TAG_KEYPAD_SLIDE_SWITCH != 0 {
        let val = device
            .evdev
            .borrow()
            .get_event_value(ev::EV_SW, ev::SW_KEYPAD_SLIDE);
        dispatch.keypad_slide_sw_state.set(val);
    }

    dispatch.tablet_mode_other.borrow_mut().listener = libinput_device_init_event_listener();
}

fn fallback_arbitration_timeout(dispatch: &FallbackDispatch, _now: Usec) {
    if dispatch.arbitration.borrow().in_arbitration {
        dispatch.arbitration.borrow_mut().in_arbitration = false;
    }

    evdev_log_debug!(dispatch.device.pin(), "touch arbitration timeout\n");
}

fn fallback_init_arbitration(dispatch: &FallbackDispatch, device: &EvdevDevice) {
    let timer_name = format!("{} arbitration", evdev_device_get_sysname(device));
    let weak = dispatch.self_.clone();
    let timer = libinput_timer_init(
        &evdev_libinput_context(device),
        &timer_name,
        Rc::new(move |now| {
            if let Some(d) = weak.try_pin() {
                fallback_arbitration_timeout(&d, now);
            }
        }),
    );
    dispatch.arbitration_timer.set(timer);
    dispatch.arbitration.borrow_mut().in_arbitration = false;
}

pub fn fallback_dispatch_create(device: &EvdevDevice) -> Sp<dyn EvdevDispatch> {
    let dispatch = make_shared_cyclic(|this: &Wp<FallbackDispatch>| FallbackDispatch {
        self_: this.clone(),
        sendevents: EvdevDispatchSendevents::default(),
        device: device.base.self_.get(),
        rotation: Mut::new(FallbackRotation::default()),
        abs: Mut::new(FallbackAbs::default()),
        mt: Mut::new(FallbackMt::default()),
        rel: Mut::new(DeviceCoords::default()),
        wheel: Mut::new(FallbackWheel::default()),
        tablet_mode_sw_state: Mut::new(0),
        tablet_mode_other: Mut::new(FallbackTabletModeOther {
            sw_device: Wp::null(),
            listener: libinput_device_init_event_listener(),
        }),
        keypad_slide_sw_state: Mut::new(0),
        hw_key_mask: Mut::new([0; NLONGS_KEY_CNT]),
        last_hw_key_mask: Mut::new([0; NLONGS_KEY_CNT]),
        pending_event: Mut::new(EVDEV_NONE),
        lid: Mut::new(FallbackLid {
            reliability: SwitchReliability::Reliable,
            is_closed: false,
            is_closed_client_state: false,
        }),
        lid_paired_keyboard_list: Mut::new(Vec::new()),
        arbitration: Mut::new(FallbackArbitration::default()),
        arbitration_timer: Mut::new(Sp::null()),
    });

    fallback_dispatch_init_rel(&dispatch, device);
    fallback_dispatch_init_abs(&dispatch, device);
    if fallback_dispatch_init_slots(&dispatch, device) == -1 {
        return Sp::null();
    }

    fallback_dispatch_init_switch(&dispatch, device);

    if device.left_handed.borrow().want_enabled {
        evdev_init_left_handed(device, fallback_change_to_left_handed);
    }

    if evdev_usage_enum(device.scroll.borrow().want_button) != 0 {
        evdev_init_button_scroll(device, fallback_change_scroll_method);
    }

    if device.scroll.borrow().natural_scrolling_enabled {
        evdev_init_natural_scroll(device);
    }

    evdev_init_calibration(device);
    evdev_init_sendevents(device, &*dispatch);
    fallback_init_rotation(&dispatch, device);

    // BTN_MIDDLE is set on mice even when it's not present. So we can only use the absence of
    // BTN_MIDDLE to mean something, i.e. we enable it by default on anything that only has L&R.
    // If we have L&R and no middle, we don't expose it as config option
    let (has_left, has_right, has_middle) = {
        let evdev = device.evdev.borrow(); // leaf
        (
            evdev.has_event_code(ev::EV_KEY, ev::BTN_LEFT),
            evdev.has_event_code(ev::EV_KEY, ev::BTN_RIGHT),
            evdev.has_event_code(ev::EV_KEY, ev::BTN_MIDDLE),
        )
    };
    if has_left && has_right {
        let want_config = has_middle;
        let enable_by_default = !has_middle;

        crate::evdev_middle_button::evdev_init_middlebutton(device, enable_by_default, want_config);
    }

    fallback_init_arbitration(&dispatch, device);

    hyperwm_utils::upcast!(dispatch, dyn EvdevDispatch)
}
