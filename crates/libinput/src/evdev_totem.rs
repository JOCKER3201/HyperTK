// Ported from libinput 1.31.3 (MIT):
//   src/evdev-totem.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: `struct totem_dispatch` is `TotemDispatch` (`Sp`); its plain data is in `state: Mut<TotemState>`
// PORT: and the dispatch interface (`totem_interface`) is the public methods `process`, `suspend`,
// PORT: `destroy`, `device_added`, `device_removed`, `device_suspended`, `device_resumed` and
// PORT: `post_added`, which the evdev-fallback unit's `EvdevDispatch` trait delegates to at integration.
// PORT: `evdev_totem_create` takes the device as an `Sp` because the dispatch keeps a weak pointer to it.
// PORT: `struct libinput_tablet_tool` is created with `make_shared`; the totem tool has no pressure,
// PORT: eraser or config tables (all zero upstream).

use crate::evdev::{
    EvdevArbitrationState, EvdevDevice, EvdevDispatch, EvdevDispatchSendevents, EvdevDispatchType,
};
use crate::evdev_frame::{
    EVDEV_ABS_MT_ORIENTATION, EVDEV_ABS_MT_POSITION_X, EVDEV_ABS_MT_POSITION_Y, EVDEV_ABS_MT_SLOT,
    EVDEV_ABS_MT_TOOL_TYPE, EVDEV_ABS_MT_TOUCH_MAJOR, EVDEV_ABS_MT_TOUCH_MINOR,
    EVDEV_ABS_MT_TRACKING_ID, EVDEV_BTN_0, EvdevEvent, EvdevFrame, evdev_event_get_code_name,
    evdev_event_type, evdev_frame_get_events, evdev_usage_as_uint32_t, evdev_usage_enum,
};
use crate::evdev_tablet::{
    ABS_MT_TOUCH_MAJOR, ABS_MT_TOUCH_MINOR, EV_ABS, EV_KEY, EV_MSC, EV_SYN, EvdevHost, WpTryLock,
};
use crate::libinput::{
    LibinputButtonState, LibinputConfigAccelProfile, LibinputConfigStatus,
    LibinputTabletToolProximityState, LibinputTabletToolTipState, LibinputTabletToolType,
    libinput_device_get_device_group, tablet_notify_axis, tablet_notify_button,
    tablet_notify_proximity, tablet_notify_tip,
};
use crate::libinput_private::{
    ButtonCode, DeviceCoords, DeviceFloatCoords, LibinputTabletTool,
    LibinputTabletToolAxis as Axis, LibinputTabletToolConfig, LibinputTabletToolEraserButton,
    LibinputTabletToolPressure, PhysRect, TABLET_TOOL_AXIS_BYTES, TABLET_TOOL_BUTTON_BYTES,
    TabletAxes, pressure_offset_from_double,
};
use crate::timer::libinput_now;
use crate::util_bits::{bit_is_set, bitmask_new, set_bit};
use crate::util_time::Usec;
use hyperwm_utils::memory::{Mut, Object, Sp, Wp, make_shared};
use hyperwm_utils::{impl_castable, upcast};

const ABS_MT_POSITION_X: u32 = 0x35;
const ABS_MT_POSITION_Y: u32 = 0x36;
const ABS_MT_ORIENTATION: u32 = 0x34;
const ABS_MT_TRACKING_ID: u32 = 0x39;
const ABS_MT_TOOL_TYPE: u32 = 0x37;
const ABS_MT_SLOT: u32 = 0x2f;
const BTN_0: u32 = 0x100;
/// `MT_TOOL_DIAL`
const MT_TOOL_DIAL: i32 = 0x0a;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TotemSlotState {
    None,
    Begin,
    Update,
    End,
}

/// `struct totem_slot`
pub struct TotemSlot {
    pub dirty: bool,
    pub index: u32,
    pub state: TotemSlotState,
    pub tool: Sp<LibinputTabletTool>,
    pub axes: TabletAxes,
    pub changed_axes: [u8; TABLET_TOOL_AXIS_BYTES],

    pub last_point: DeviceCoords,
}

/// The plain data of `struct totem_dispatch`.
pub struct TotemState {
    /// current slot
    pub slot: i32,
    pub slots: Vec<TotemSlot>,

    pub touch_device: Wp<EvdevDevice>,

    /// We only have one button
    pub button_state_now: bool,
    pub button_state_previous: bool,

    pub arbitration_state: EvdevArbitrationState,
}

/// `struct totem_dispatch`
pub struct TotemDispatch {
    pub device: Wp<EvdevDevice>,
    pub state: Mut<TotemState>,
    /// `base.sendevents`
    pub sendevents: EvdevDispatchSendevents,
}

impl Object for TotemDispatch {}
impl_castable!(TotemDispatch: dyn EvdevDispatch);

impl EvdevDispatch for TotemDispatch {
    fn dispatch_type(&self) -> EvdevDispatchType {
        EvdevDispatchType::Totem
    }
    fn sendevents(&self) -> &EvdevDispatchSendevents {
        &self.sendevents
    }
    fn process(&self, device: &EvdevDevice, frame: &mut EvdevFrame, time: Usec) {
        TotemDispatch::process(self, device, frame, time);
    }
    fn suspend(&self, device: &EvdevDevice) {
        TotemDispatch::suspend(self, device);
    }
    fn destroy(&self) {
        TotemDispatch::destroy(self);
    }
    fn device_added(&self, device: &EvdevDevice, added_device: &EvdevDevice) {
        TotemDispatch::device_added(self, device, added_device);
    }
    fn device_removed(&self, device: &EvdevDevice, removed_device: &EvdevDevice) {
        TotemDispatch::device_removed(self, device, removed_device);
    }
    fn device_suspended(&self, device: &EvdevDevice, suspended_device: &EvdevDevice) {
        TotemDispatch::device_suspended(self, device, suspended_device);
    }
    fn device_resumed(&self, device: &EvdevDevice, resumed_device: &EvdevDevice) {
        TotemDispatch::device_resumed(self, device, resumed_device);
    }
    fn post_added(&self, device: &EvdevDevice) {
        TotemDispatch::post_added(self, device);
    }
}

fn totem_new_tool(device: &EvdevDevice) -> Sp<LibinputTabletTool> {
    let libinput = crate::evdev::evdev_libinput_context(device);

    let tool = make_shared(LibinputTabletTool {
        type_: LibinputTabletToolType::Totem,
        serial: 0,
        tool_id: 0,
        axis_caps: Mut::new([0; TABLET_TOOL_AXIS_BYTES]),
        buttons: Mut::new([0; TABLET_TOOL_BUTTON_BYTES]),
        user_data: Mut::new(None),
        last_device: Mut::new(Wp::default()),
        pressure: Mut::new(LibinputTabletToolPressure::default()),
        eraser_button: Mut::new(LibinputTabletToolEraserButton {
            available_modes: bitmask_new(),
            mode: crate::libinput::LibinputConfigEraserButtonMode::Default,
            want_mode: crate::libinput::LibinputConfigEraserButtonMode::Default,
            button: 0,
            want_button: 0,
        }),
        config: LibinputTabletToolConfig::default(),
        last_tablet_id: Mut::new(0),
    });

    {
        let mut p = tool.pressure.borrow_mut();
        p.threshold.tablet_id = 0;
        p.threshold.offset = pressure_offset_from_double(0.0);
        p.threshold.has_offset = false;
        p.threshold.threshold.lower = 0;
        p.threshold.threshold.upper = 1;
    }

    {
        let mut caps = tool.axis_caps.borrow_mut();
        set_bit(&mut caps[..], Axis::X as usize);
        set_bit(&mut caps[..], Axis::Y as usize);
        set_bit(&mut caps[..], Axis::RotationZ as usize);
        set_bit(&mut caps[..], Axis::SizeMajor as usize);
        set_bit(&mut caps[..], Axis::SizeMinor as usize);
        set_bit(&mut tool.buttons.borrow_mut()[..], BTN_0 as usize);
    }

    // `list_insert` puts the tool at the head of the list
    libinput.tool_list.borrow_mut().insert(0, tool.clone());

    tool
}

impl TotemDispatch {
    fn set_touch_device_enabled(
        &self,
        device: &EvdevDevice,
        enable_touch_device: bool,
        time: Usec,
    ) {
        let Some(touch_device) = self.state.borrow().touch_device.try_lock_sp() else {
            return;
        };
        let mut r = PhysRect::default();
        let mut rect: Option<PhysRect> = None;
        let mut state = EvdevArbitrationState::NotActive;

        // We just pick the coordinates of the first touch we find. The
        // totem only does one tool right now despite being nominally an MT
        // device, so let's not go too hard on ourselves
        if !enable_touch_device {
            let points: Vec<(TotemSlotState, DeviceCoords)> = self
                .state
                .borrow()
                .slots
                .iter()
                .map(|s| (s.state, s.axes.point))
                .collect();
            for (slot_state, point) in points {
                if slot_state == TotemSlotState::None {
                    continue;
                }

                // Totem size is ~70mm. We could calculate the real size but
                // until we need that, hardcoding it is enough
                let mm = device.dev_units_to_mm(&point);
                r.x = mm.x - 30.0;
                r.y = mm.y - 30.0;
                r.w = 100.0;
                r.h = 100.0;

                rect = Some(r);

                state = EvdevArbitrationState::IgnoreRect;
                break;
            }
        }

        if enable_touch_device {
            touch_device.dispatch_touch_arbitration_toggle(state, rect.as_ref(), time);
        } else {
            let arbitration_state = self.state.borrow().arbitration_state;
            match arbitration_state {
                EvdevArbitrationState::IgnoreAll => std::process::abort(),
                EvdevArbitrationState::NotActive => {
                    touch_device.dispatch_touch_arbitration_toggle(state, rect.as_ref(), time);
                }
                EvdevArbitrationState::IgnoreRect => {
                    // PORT: upstream passes a possibly-NULL rect; a NULL rect would crash the callee, so `rect` is unwrapped there.
                    touch_device.dispatch_touch_arbitration_update_rect(
                        &rect.expect("rect set when not enabling"),
                        time,
                    );
                }
            }
        }
        self.state.borrow_mut().arbitration_state = state;
    }

    fn process_key(&self, device: &EvdevDevice, e: &EvdevEvent, _time: Usec) {
        // ignore kernel key repeat
        if e.value == 2 {
            return;
        }

        match evdev_usage_enum(e.usage) {
            EVDEV_BTN_0 => {
                self.state.borrow_mut().button_state_now = e.value != 0;
            }
            _ => {
                crate::evdev_log_info!(
                    device,
                    "Unhandled KEY event code {:#x}\n",
                    evdev_usage_as_uint32_t(e.usage)
                );
            }
        }
    }

    fn process_abs(&self, device: &EvdevDevice, e: &EvdevEvent, _time: Usec) {
        let mut st = self.state.borrow_mut();
        let slot_idx = st.slot as usize;
        let mut value = e.value;

        match evdev_usage_enum(e.usage) {
            EVDEV_ABS_MT_SLOT => {
                let nslots = st.slots.len();
                if value as usize >= nslots {
                    drop(st);
                    crate::evdev_log_bug_libinput!(
                        device,
                        "exceeded slot count ({} of max {})\n",
                        value,
                        nslots
                    );
                    value = nslots as i32 - 1;
                    self.state.borrow_mut().slot = value;
                    return;
                }
                st.slot = value;
            }
            EVDEV_ABS_MT_TRACKING_ID => {
                // If the totem is already down on init, we currently
                // ignore it
                let slot = &mut st.slots[slot_idx];
                if value >= 0 {
                    slot.state = TotemSlotState::Begin;
                } else if slot.state != TotemSlotState::None {
                    slot.state = TotemSlotState::End;
                }
            }
            EVDEV_ABS_MT_POSITION_X => {
                set_bit(&mut st.slots[slot_idx].changed_axes, Axis::X as usize)
            }
            EVDEV_ABS_MT_POSITION_Y => {
                set_bit(&mut st.slots[slot_idx].changed_axes, Axis::Y as usize)
            }
            EVDEV_ABS_MT_TOUCH_MAJOR => set_bit(
                &mut st.slots[slot_idx].changed_axes,
                Axis::SizeMajor as usize,
            ),
            EVDEV_ABS_MT_TOUCH_MINOR => set_bit(
                &mut st.slots[slot_idx].changed_axes,
                Axis::SizeMinor as usize,
            ),
            EVDEV_ABS_MT_ORIENTATION => set_bit(
                &mut st.slots[slot_idx].changed_axes,
                Axis::RotationZ as usize,
            ),
            EVDEV_ABS_MT_TOOL_TYPE => {
                if value != MT_TOOL_DIAL {
                    drop(st);
                    crate::evdev_log_info!(
                        device,
                        "Unexpected tool type {:#x}, changing to dial\n",
                        evdev_usage_as_uint32_t(e.usage)
                    );
                }
            }
            _ => {
                drop(st);
                crate::evdev_log_info!(
                    device,
                    "Unhandled ABS event code {:#x}\n",
                    evdev_usage_as_uint32_t(e.usage)
                );
            }
        }
    }

    fn slot_fetch_axes(
        &self,
        device: &EvdevDevice,
        slot_idx: usize,
        tool: &Sp<LibinputTabletTool>,
        axes_out: &mut TabletAxes,
        time: Usec,
    ) -> bool {
        let mut axes = TabletAxes::default();

        let (changed, index) = {
            let st = self.state.borrow();
            (st.slots[slot_idx].changed_axes, st.slots[slot_idx].index)
        };

        if changed == [0; TABLET_TOOL_AXIS_BYTES] {
            axes = self.state.borrow().slots[slot_idx].axes;
            *axes_out = axes;
            return false;
        }

        if bit_is_set(&changed, Axis::X as usize) || bit_is_set(&changed, Axis::Y as usize) {
            let x = device.ev_get_slot_value(index, ABS_MT_POSITION_X);
            let y = device.ev_get_slot_value(index, ABS_MT_POSITION_Y);
            let mut st = self.state.borrow_mut();
            st.slots[slot_idx].axes.point.x = x;
            st.slots[slot_idx].axes.point.y = y;
        }

        if bit_is_set(&changed, Axis::RotationZ as usize) {
            let angle = device.ev_get_slot_value(index, ABS_MT_ORIENTATION);
            // The kernel gives us ±90 degrees off neutral
            self.state.borrow_mut().slots[slot_idx].axes.rotation = ((360 - angle) % 360) as f64;
        }

        if bit_is_set(&changed, Axis::SizeMajor as usize)
            || bit_is_set(&changed, Axis::SizeMinor as usize)
        {
            let major = device.ev_get_slot_value(index, ABS_MT_TOUCH_MAJOR);
            let minor = device.ev_get_slot_value(index, ABS_MT_TOUCH_MINOR);
            let rmajor = device
                .ev_get_abs_info(ABS_MT_TOUCH_MAJOR)
                .map(|a| a.resolution)
                .unwrap_or(0) as u32;
            let rminor = device
                .ev_get_abs_info(ABS_MT_TOUCH_MINOR)
                .map(|a| a.resolution)
                .unwrap_or(0) as u32;
            let mut st = self.state.borrow_mut();
            st.slots[slot_idx].axes.size.major = major as f64 / rmajor as f64;
            st.slots[slot_idx].axes.size.minor = minor as f64 / rminor as f64;
        }

        let (slot_axes, last_point) = {
            let st = self.state.borrow();
            (st.slots[slot_idx].axes, st.slots[slot_idx].last_point)
        };
        axes.point = slot_axes.point;
        axes.rotation = slot_axes.rotation;
        axes.size = slot_axes.size;

        let delta = DeviceFloatCoords {
            x: (slot_axes.point.x - last_point.x) as f64,
            y: (slot_axes.point.y - last_point.y) as f64,
        };
        axes.delta = device.dev_filter_dispatch(&delta, tool, time);

        *axes_out = axes;
        true
    }

    fn slot_mark_all_axes_changed(&self, slot_idx: usize, tool: &LibinputTabletTool) {
        self.state.borrow_mut().slots[slot_idx].changed_axes = *tool.axis_caps.borrow();
    }

    fn slot_reset_changed_axes(&self, slot_idx: usize) {
        self.state.borrow_mut().slots[slot_idx].changed_axes = [0; TABLET_TOOL_AXIS_BYTES];
    }

    fn slot_axes_initialize(&self, device: &EvdevDevice, slot_idx: usize) {
        let index = self.state.borrow().slots[slot_idx].index;
        let x = device.ev_get_slot_value(index, ABS_MT_POSITION_X);
        let y = device.ev_get_slot_value(index, ABS_MT_POSITION_Y);
        let mut st = self.state.borrow_mut();
        let slot = &mut st.slots[slot_idx];
        slot.axes.point.x = x;
        slot.axes.point.y = y;
        slot.last_point.x = x;
        slot.last_point.y = y;
    }

    fn handle_slot_state(
        &self,
        device: &EvdevDevice,
        slot_idx: usize,
        time: Usec,
    ) -> TotemSlotState {
        let (abs_x, abs_y) = {
            let abs = device.abs.get();
            (abs.absinfo_x, abs.absinfo_y)
        };

        let state = self.state.borrow().slots[slot_idx].state;
        match state {
            TotemSlotState::Begin => {
                if !self.state.borrow().slots[slot_idx].tool.valid() {
                    let tool = totem_new_tool(device);
                    self.state.borrow_mut().slots[slot_idx].tool = tool;
                }
                self.slot_axes_initialize(device, slot_idx);
                let tool = self.state.borrow().slots[slot_idx].tool.clone();
                self.slot_mark_all_axes_changed(slot_idx, &tool);
            }
            TotemSlotState::Update | TotemSlotState::End => {
                assert!(self.state.borrow().slots[slot_idx].tool.valid());
            }
            TotemSlotState::None => return TotemSlotState::None,
        }

        let tool = self.state.borrow().slots[slot_idx].tool.clone();
        let mut tip_state = LibinputTabletToolTipState::Up;
        let mut axes = TabletAxes::default();
        let updated = self.slot_fetch_axes(device, slot_idx, &tool, &mut axes, time);
        let changed = |this: &Self| this.state.borrow().slots[slot_idx].changed_axes;

        let state = self.state.borrow().slots[slot_idx].state;
        match state {
            TotemSlotState::Begin => {
                tip_state = LibinputTabletToolTipState::Down;
                tablet_notify_proximity(
                    device,
                    time,
                    &tool,
                    LibinputTabletToolProximityState::In,
                    &changed(self),
                    &axes,
                    &abs_x,
                    &abs_y,
                );
                self.slot_reset_changed_axes(slot_idx);
                tablet_notify_tip(
                    device,
                    time,
                    &tool,
                    tip_state,
                    &changed(self),
                    &axes,
                    &abs_x,
                    &abs_y,
                );
                self.state.borrow_mut().slots[slot_idx].state = TotemSlotState::Update;
            }
            TotemSlotState::Update => {
                tip_state = LibinputTabletToolTipState::Down;
                if updated {
                    tablet_notify_axis(
                        device,
                        time,
                        &tool,
                        tip_state,
                        &changed(self),
                        &axes,
                        &abs_x,
                        &abs_y,
                    );
                }
            }
            TotemSlotState::End => {
                // prox out is handled after button events
            }
            TotemSlotState::None => std::process::abort(),
        }

        // We only have one button but possibly multiple totems. It's not
        // clear how the firmware will work, so for now we just handle the
        // button state in the first slot.
        //
        // Due to the design of the totem we're also less fancy about
        // button handling than the tablet code. Worst case, you might get
        // tip up before button up but meh.
        let (now, previous) = {
            let st = self.state.borrow();
            (st.button_state_now, st.button_state_previous)
        };
        if now != previous {
            let btn_state = if now {
                LibinputButtonState::Pressed
            } else {
                LibinputButtonState::Released
            };

            tablet_notify_button(
                device,
                time,
                &tool,
                tip_state,
                &axes,
                ButtonCode(BTN_0),
                btn_state,
                &abs_x,
                &abs_y,
            );

            self.state.borrow_mut().button_state_previous = now;
        }

        let state = self.state.borrow().slots[slot_idx].state;
        match state {
            TotemSlotState::Begin | TotemSlotState::Update => {}
            TotemSlotState::End => {
                tip_state = LibinputTabletToolTipState::Up;
                tablet_notify_tip(
                    device,
                    time,
                    &tool,
                    tip_state,
                    &changed(self),
                    &axes,
                    &abs_x,
                    &abs_y,
                );
                self.slot_reset_changed_axes(slot_idx);
                tablet_notify_proximity(
                    device,
                    time,
                    &tool,
                    LibinputTabletToolProximityState::Out,
                    &changed(self),
                    &axes,
                    &abs_x,
                    &abs_y,
                );

                self.state.borrow_mut().slots[slot_idx].state = TotemSlotState::None;
            }
            TotemSlotState::None => std::process::abort(),
        }

        {
            let mut st = self.state.borrow_mut();
            st.slots[slot_idx].last_point = st.slots[slot_idx].axes.point;
        }
        self.slot_reset_changed_axes(slot_idx);

        self.state.borrow().slots[slot_idx].state
    }

    fn handle_state(&self, device: &EvdevDevice, time: Usec) -> TotemSlotState {
        let mut global_state = TotemSlotState::None;

        let nslots = self.state.borrow().slots.len();
        for i in 0..nslots {
            let s = self.handle_slot_state(device, i, time);

            // If one slot is active, the totem is active
            if s != TotemSlotState::None {
                global_state = TotemSlotState::Update;
            }
        }

        global_state
    }

    fn process_event(&self, device: &EvdevDevice, e: &EvdevEvent, time: Usec) {
        let type_ = evdev_event_type(e) as u32;
        match type_ {
            EV_ABS => self.process_abs(device, e, time),
            EV_KEY => self.process_key(device, e, time),
            EV_MSC => {
                // timestamp, ignore
            }
            EV_SYN => {
                let global_state = self.handle_state(device, time);
                let enable_touch = global_state == TotemSlotState::None;
                self.set_touch_device_enabled(device, enable_touch, time);
            }
            _ => {
                crate::evdev_log_error!(
                    device,
                    "Unexpected event {} ({:#x})\n",
                    evdev_event_get_code_name(e).unwrap_or("?"),
                    evdev_usage_as_uint32_t(e.usage)
                );
            }
        }
    }

    // --- the dispatch interface (`totem_interface`) ---

    /// `process` (`totem_interface_process`)
    pub fn process(&self, device: &EvdevDevice, frame: &EvdevFrame, time: Usec) {
        for e in evdev_frame_get_events(frame) {
            self.process_event(device, e, time);
        }
    }

    /// `suspend` (`totem_interface_suspend`)
    pub fn suspend(&self, device: &EvdevDevice) {
        let now = libinput_now(&crate::evdev::evdev_libinput_context(device));
        let (abs_x, abs_y) = {
            let abs = device.abs.get();
            (abs.absinfo_x, abs.absinfo_y)
        };

        let nslots = self.state.borrow().slots.len();
        for i in 0..nslots {
            let tool = self.state.borrow().slots[i].tool.clone();

            // If we never initialized a tool, we can skip everything
            if !tool.valid() {
                continue;
            }

            let mut axes = TabletAxes::default();
            self.slot_fetch_axes(device, i, &tool, &mut axes, now);
            self.slot_reset_changed_axes(i);

            let slot_state = self.state.borrow().slots[i].state;
            let tip_state = if slot_state == TotemSlotState::None {
                LibinputTabletToolTipState::Up
            } else {
                LibinputTabletToolTipState::Down
            };

            if self.state.borrow().button_state_now {
                tablet_notify_button(
                    device,
                    now,
                    &tool,
                    tip_state,
                    &axes,
                    ButtonCode(BTN_0),
                    LibinputButtonState::Released,
                    &abs_x,
                    &abs_y,
                );

                let mut st = self.state.borrow_mut();
                st.button_state_now = false;
                st.button_state_previous = false;
            }

            let changed = self.state.borrow().slots[i].changed_axes;
            if slot_state != TotemSlotState::None {
                tablet_notify_tip(
                    device,
                    now,
                    &tool,
                    LibinputTabletToolTipState::Up,
                    &changed,
                    &axes,
                    &abs_x,
                    &abs_y,
                );
            }
            tablet_notify_proximity(
                device,
                now,
                &tool,
                LibinputTabletToolProximityState::Out,
                &changed,
                &axes,
                &abs_x,
                &abs_y,
            );
        }
        self.set_touch_device_enabled(device, true, now);
    }

    /// `destroy` (`totem_interface_destroy`)
    pub fn destroy(&self) {
        self.state.borrow_mut().slots.clear();
    }

    /// `device_added` (`totem_interface_device_added`), also `device_resumed`
    pub fn device_added(&self, device: &EvdevDevice, added_device: &EvdevDevice) {
        if added_device.dev_id_vendor() != device.dev_id_vendor()
            || crate::evdev::evdev_device_get_id_product(added_device)
                != crate::evdev::evdev_device_get_id_product(device)
        {
            return;
        }

        // virtual devices don't have device groups, so check for that
        // libinput replay
        let g1 = libinput_device_get_device_group(device);
        let g2 = libinput_device_get_device_group(added_device);
        if g1.valid() && g2.valid() && g1.identifier != g2.identifier {
            return;
        }

        if self.state.borrow().touch_device.try_lock_sp().is_some() {
            crate::evdev_log_bug_libinput!(
                device,
                "already has a paired touch device, ignoring ({})\n",
                added_device.dev_name()
            );
            return;
        }

        self.state.borrow_mut().touch_device = added_device.base.self_.get();
        crate::evdev_log_info!(
            device,
            "{}: is the totem touch device\n",
            added_device.dev_name()
        );
    }

    /// `device_removed` (`totem_interface_device_removed`), also `device_suspended`
    pub fn device_removed(&self, device: &EvdevDevice, removed_device: &EvdevDevice) {
        if self.state.borrow().touch_device != removed_device.base.self_.get() {
            return;
        }

        self.set_touch_device_enabled(
            device,
            true,
            libinput_now(&crate::evdev::evdev_libinput_context(device)),
        );
        self.state.borrow_mut().touch_device = Wp::default();
    }

    /// `device_suspended`: treat as remove
    pub fn device_suspended(&self, device: &EvdevDevice, suspended_device: &EvdevDevice) {
        self.device_removed(device, suspended_device);
    }

    /// `device_resumed`: treat as add
    pub fn device_resumed(&self, device: &EvdevDevice, resumed_device: &EvdevDevice) {
        self.device_added(device, resumed_device);
    }

    /// `post_added` (`totem_interface_initial_proximity`)
    pub fn post_added(&self, device: &EvdevDevice) {
        let now = libinput_now(&crate::evdev::evdev_libinput_context(device));
        let mut enable_touch = true;
        let (abs_x, abs_y) = {
            let abs = device.abs.get();
            (abs.absinfo_x, abs.absinfo_y)
        };

        let nslots = self.state.borrow().slots.len();
        for i in 0..nslots {
            let mut axes = TabletAxes::default();

            let tracking_id = device.ev_get_slot_value(i as u32, ABS_MT_TRACKING_ID);
            if tracking_id == -1 {
                continue;
            }

            let tool = totem_new_tool(device);
            self.state.borrow_mut().slots[i].tool = tool.clone();
            self.slot_axes_initialize(device, i);
            self.slot_mark_all_axes_changed(i, &tool);
            self.slot_fetch_axes(device, i, &tool, &mut axes, now);
            let changed = self.state.borrow().slots[i].changed_axes;
            tablet_notify_proximity(
                device,
                now,
                &tool,
                LibinputTabletToolProximityState::In,
                &changed,
                &axes,
                &abs_x,
                &abs_y,
            );
            self.slot_reset_changed_axes(i);
            let changed = self.state.borrow().slots[i].changed_axes;
            tablet_notify_tip(
                device,
                now,
                &tool,
                LibinputTabletToolTipState::Down,
                &changed,
                &axes,
                &abs_x,
                &abs_y,
            );
            self.state.borrow_mut().slots[i].state = TotemSlotState::Update;
            enable_touch = false;
        }

        self.set_touch_device_enabled(device, enable_touch, now);
    }
}

fn totem_reject_device(device: &EvdevDevice) -> bool {
    let has_xy = device.ev_has_event_code(EV_ABS, ABS_MT_POSITION_X)
        && device.ev_has_event_code(EV_ABS, ABS_MT_POSITION_Y);
    let has_slot = device.ev_has_event_code(EV_ABS, ABS_MT_SLOT);
    let has_tool_dial = device.ev_has_event_code(EV_ABS, ABS_MT_TOOL_TYPE)
        && device
            .ev_get_abs_info(ABS_MT_TOOL_TYPE)
            .map(|a| a.maximum)
            .unwrap_or(0)
            >= MT_TOOL_DIAL;
    let has_size = device.dev_get_size().is_some();
    let has_touch_size = device
        .ev_get_abs_info(ABS_MT_TOUCH_MAJOR)
        .map(|a| a.resolution)
        .unwrap_or(0)
        > 0
        && device
            .ev_get_abs_info(ABS_MT_TOUCH_MINOR)
            .map(|a| a.resolution)
            .unwrap_or(0)
            > 0;

    if has_xy && has_slot && has_tool_dial && has_size && has_touch_size {
        return false;
    }

    crate::evdev_log_bug_libinput!(
        device,
        "missing totem capabilities:{}{}{}{}{}. Ignoring this device.\n",
        if has_xy { "" } else { " xy" },
        if has_slot { "" } else { " slot" },
        if has_tool_dial { "" } else { " dial" },
        if has_size { "" } else { " resolutions" },
        if has_touch_size { "" } else { " touch-size" }
    );
    true
}

/// `totem_accel_config_get_profiles`
pub fn totem_accel_config_get_profiles(_device: &EvdevDevice) -> u32 {
    LibinputConfigAccelProfile::None as u32
}

/// `totem_accel_config_set_profile`
pub fn totem_accel_config_set_profile(
    _device: &EvdevDevice,
    _profile: LibinputConfigAccelProfile,
) -> LibinputConfigStatus {
    LibinputConfigStatus::Unsupported
}

/// `totem_accel_config_get_profile`
pub fn totem_accel_config_get_profile(_device: &EvdevDevice) -> LibinputConfigAccelProfile {
    LibinputConfigAccelProfile::None
}

/// `totem_accel_config_get_default_profile`
pub fn totem_accel_config_get_default_profile(_device: &EvdevDevice) -> LibinputConfigAccelProfile {
    LibinputConfigAccelProfile::None
}

fn totem_init_accel(device: &EvdevDevice) -> i32 {
    let (x, y) = {
        let abs = device.abs.get();
        (abs.absinfo_x, abs.absinfo_y)
    };

    // same filter as the tablet; the profile hooks are overridden by the
    // `totem_accel_config_*` functions above so profiles cannot be selected
    device.dev_init_tablet_accel(x.resolution, y.resolution)
}

/// `evdev_totem_create`: returns a null pointer where upstream returns NULL.
pub fn evdev_totem_create(device: &EvdevDevice) -> Sp<dyn EvdevDispatch> {
    if totem_reject_device(device) {
        return Sp::null();
    }

    let num_slots = device.ev_get_num_slots();
    let totem = make_shared(TotemDispatch {
        device: device.base.self_.get(),
        state: Mut::new(TotemState {
            slot: 0,
            slots: Vec::new(),
            touch_device: Wp::default(),
            button_state_now: false,
            button_state_previous: false,
            arbitration_state: EvdevArbitrationState::NotActive,
        }),
        sendevents: EvdevDispatchSendevents::default(),
    });

    if num_slots <= 0 {
        totem.destroy();
        return Sp::null();
    }

    {
        let mut st = totem.state.borrow_mut();
        st.slot = device.ev_get_current_slot();

        for slot in 0..num_slots {
            st.slots.push(TotemSlot {
                dirty: false,
                index: slot as u32,
                state: TotemSlotState::None,
                tool: Sp::null(),
                axes: TabletAxes::default(),
                changed_axes: [0; TABLET_TOOL_AXIS_BYTES],
                last_point: DeviceCoords::default(),
            });
        }
    }

    device.dev_init_sendevents(&*totem);
    totem_init_accel(device);

    upcast!(totem, dyn EvdevDispatch)
}
