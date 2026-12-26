// HyperTK porting idiom, no upstream counterpart: the libevdev name lookups
// (`libevdev_event_type_from_name`, `libevdev_event_code_from_name`,
// `libevdev_property_from_name`, `libevdev_event_type_get_max`,
// `libevdev_event_type_get_name`, `libevdev_event_code_get_name`) that libinput calls,
// forwarded to hypertk-evdev with libevdev's C return conventions (-1 for unknown names).

use hypertk_evdev as ev;

pub fn libevdev_event_type_from_name(name: &str) -> i32 {
    ev::event_type_from_name(name).map_or(-1, i32::from)
}

pub fn libevdev_event_type_get_name(type_: u32) -> Option<&'static str> {
    u16::try_from(type_).ok().and_then(ev::event_type_get_name)
}

pub fn libevdev_event_type_get_max(type_: i32) -> i32 {
    u16::try_from(type_).map_or(-1, ev::event_type_get_max)
}

pub fn libevdev_event_code_from_name(type_: i32, name: &str) -> i32 {
    u16::try_from(type_)
        .ok()
        .and_then(|t| ev::event_code_from_name(t, name))
        .map_or(-1, i32::from)
}

pub fn libevdev_event_code_get_name(type_: u32, code: u32) -> Option<&'static str> {
    match (u16::try_from(type_), u16::try_from(code)) {
        (Ok(t), Ok(c)) => ev::event_code_get_name(t, c),
        _ => None,
    }
}

pub fn libevdev_property_from_name(name: &str) -> i32 {
    ev::property_from_name(name).map_or(-1, i32::from)
}
