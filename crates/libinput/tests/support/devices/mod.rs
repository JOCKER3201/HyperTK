// Ported from libinput 1.31.3 (MIT):
//   test/litest-device-*.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: one Rust file per upstream device file; `ALL` replaces the `test_device_section` linker section.

//! The litest device definitions.

use super::device_def::DeviceDef;

pub mod absinfo_override;
pub mod acer_hawaii_keyboard;
pub mod acer_hawaii_touchpad;
pub mod aiptek_tablet;
pub mod alps_3fg;
pub mod alps_dualpoint;
pub mod alps_semi_mt;
pub mod anker_mouse_kbd;
pub mod apple_appletouch;
pub mod apple_internal_keyboard;
pub mod apple_magicmouse;
pub mod asus_rog_gladius;
pub mod atmel_hover;
pub mod bcm5974;
pub mod calibrated_touchscreen;
pub mod cyborg_rat_5;
pub mod dell_canvas_totem;
pub mod dell_canvas_totem_touch;
pub mod elan_tablet;
pub mod elantech_touchpad;
pub mod format_string;
pub mod generic_pressurepad;
pub mod generic_singletouch;
pub mod generic_usb_keyboard;
pub mod generic_usb_touchpad;
pub mod gpio_keys;
pub mod hp_wmi_hotkeys;
pub mod huion_pentablet;
pub mod huion_q620m_dial;
pub mod ignored_mouse;
pub mod keyboard;
pub mod keyboard_all_codes;
pub mod keyboard_quirked;
pub mod keyboard_razer_blackwidow;
pub mod keyboard_razer_blade_stealth;
pub mod keyboard_razer_blade_stealth_videoswitch;
pub mod keypad_slide_switch;
pub mod lenovo_scrollpoint;
pub mod lid_switch;
pub mod lid_switch_surface3;
pub mod logitech_media_keyboard_elite;
pub mod logitech_trackball;
pub mod magic_trackpad;
pub mod mouse;
pub mod mouse_low_dpi;
pub mod mouse_ps2;
pub mod mouse_roccat;
pub mod mouse_virtual;
pub mod mouse_wheel_click_angle;
pub mod mouse_wheel_click_count;
pub mod mouse_wheel_hires_disabled;
pub mod mouse_wheel_tilt;
pub mod ms_nano_transceiver_mouse;
pub mod ms_surface_cover;
pub mod nexus4_touch_screen;
pub mod ploopy_pavonis_stylus;
pub mod protocol_a_touch_screen;
pub mod qemu_usb_tablet;
pub mod sony_vaio_keys;
pub mod synaptics_hover;
pub mod synaptics_i2c;
pub mod synaptics_phantomclicks;
pub mod synaptics_pressurepad;
pub mod synaptics_rmi4;
pub mod synaptics_st;
pub mod synaptics_t440;
pub mod synaptics_x1_carbon_3rd;
pub mod synaptics_x220;
pub mod tablet_doubledial;
pub mod tablet_mode_switch;
pub mod tablet_rel_dial;
pub mod thinkpad_extrabuttons;
pub mod touch_screen;
pub mod touchpad_palm_threshold_zero;
pub mod touchscreen_fuzz;
pub mod touchscreen_invalid_range;
pub mod touchscreen_mt_tool;
pub mod trackpoint;
pub mod uclogic_tablet;
pub mod vmware_virtual_usb_mouse;
pub mod wacom_bamboo_16fg_pen;
pub mod wacom_bamboo_2fg_finger;
pub mod wacom_bamboo_2fg_pad;
pub mod wacom_bamboo_2fg_pen;
pub mod wacom_calibrated_tablet;
pub mod wacom_cintiq_12wx_pen;
pub mod wacom_cintiq_13hdt_finger;
pub mod wacom_cintiq_13hdt_pad;
pub mod wacom_cintiq_13hdt_pen;
pub mod wacom_cintiq_24hd_pen;
pub mod wacom_cintiq_24hdt_pad;
pub mod wacom_cintiq_pro_16_finger;
pub mod wacom_cintiq_pro_16_pad;
pub mod wacom_cintiq_pro_16_pen;
pub mod wacom_ekr;
pub mod wacom_hid4800_pen;
pub mod wacom_intuos3_pad;
pub mod wacom_intuos5_finger;
pub mod wacom_intuos5_pad;
pub mod wacom_intuos5_pen;
pub mod wacom_isdv4_4200_pen;
pub mod wacom_isdv4_524c_pen;
pub mod wacom_isdv4_e6_finger;
pub mod wacom_isdv4_e6_pen;
pub mod wacom_mobilestudio_pro_pad;
pub mod waltop_tablet;
pub mod wheel_only;
pub mod xen_virtual_pointer;
pub mod yubikey;

/// Every device definition (upstream: the `test_device_section` of the test binary).
pub static ALL: &[&DeviceDef] = &[
    &absinfo_override::DEFINITION,
    &acer_hawaii_keyboard::DEFINITION,
    &acer_hawaii_touchpad::DEFINITION,
    &aiptek_tablet::DEFINITION,
    &alps_3fg::DEFINITION,
    &alps_dualpoint::DEFINITION,
    &alps_semi_mt::DEFINITION,
    &anker_mouse_kbd::DEFINITION,
    &apple_appletouch::DEFINITION,
    &apple_internal_keyboard::DEFINITION,
    &apple_magicmouse::DEFINITION,
    &asus_rog_gladius::DEFINITION,
    &atmel_hover::DEFINITION,
    &bcm5974::DEFINITION,
    &calibrated_touchscreen::DEFINITION,
    &cyborg_rat_5::DEFINITION,
    &dell_canvas_totem_touch::DEFINITION,
    &dell_canvas_totem::DEFINITION,
    &elan_tablet::DEFINITION,
    &elantech_touchpad::DEFINITION,
    &format_string::DEFINITION,
    &generic_pressurepad::DEFINITION,
    &generic_singletouch::DEFINITION,
    &generic_usb_keyboard::DEFINITION,
    &generic_usb_touchpad::DEFINITION,
    &gpio_keys::DEFINITION,
    &hp_wmi_hotkeys::DEFINITION,
    &huion_pentablet::DEFINITION,
    &huion_q620m_dial::DEFINITION,
    &ignored_mouse::DEFINITION,
    &keyboard_all_codes::DEFINITION,
    &keyboard_quirked::DEFINITION,
    &keyboard_razer_blackwidow::DEFINITION,
    &keyboard_razer_blade_stealth_videoswitch::DEFINITION,
    &keyboard_razer_blade_stealth::DEFINITION,
    &keyboard::DEFINITION,
    &keypad_slide_switch::DEFINITION,
    &lenovo_scrollpoint::DEFINITION,
    &lid_switch_surface3::DEFINITION,
    &lid_switch::DEFINITION,
    &logitech_media_keyboard_elite::DEFINITION,
    &logitech_trackball::DEFINITION,
    &magic_trackpad::DEFINITION,
    &mouse_low_dpi::DEFINITION,
    &mouse_ps2::DEFINITION,
    &mouse_roccat::DEFINITION,
    &mouse_virtual::DEFINITION,
    &mouse_wheel_click_angle::DEFINITION,
    &mouse_wheel_click_count::DEFINITION,
    &mouse_wheel_hires_disabled::DEFINITION,
    &mouse_wheel_tilt::DEFINITION,
    &mouse::DEFINITION,
    &ms_nano_transceiver_mouse::DEFINITION,
    &ms_surface_cover::DEFINITION,
    &nexus4_touch_screen::DEFINITION,
    &ploopy_pavonis_stylus::DEFINITION,
    &protocol_a_touch_screen::DEFINITION,
    &qemu_usb_tablet::DEFINITION,
    &sony_vaio_keys::DEFINITION,
    &synaptics_hover::DEFINITION,
    &synaptics_i2c::DEFINITION,
    &synaptics_phantomclicks::DEFINITION,
    &synaptics_pressurepad::DEFINITION,
    &synaptics_rmi4::DEFINITION,
    &synaptics_st::DEFINITION,
    &synaptics_t440::DEFINITION,
    &synaptics_x1_carbon_3rd::DEFINITION,
    &synaptics_x220::DEFINITION,
    &tablet_doubledial::DEFINITION,
    &tablet_mode_switch::DEFINITION,
    &tablet_rel_dial::DEFINITION,
    &thinkpad_extrabuttons::DEFINITION,
    &touch_screen::DEFINITION,
    &touchpad_palm_threshold_zero::DEFINITION,
    &touchscreen_fuzz::DEFINITION,
    &touchscreen_invalid_range::DEFINITION,
    &touchscreen_mt_tool::DEFINITION,
    &trackpoint::DEFINITION,
    &uclogic_tablet::DEFINITION,
    &vmware_virtual_usb_mouse::DEFINITION,
    &wacom_bamboo_16fg_pen::DEFINITION,
    &wacom_bamboo_2fg_finger::DEFINITION,
    &wacom_bamboo_2fg_pad::DEFINITION,
    &wacom_bamboo_2fg_pen::DEFINITION,
    &wacom_calibrated_tablet::DEFINITION,
    &wacom_cintiq_12wx_pen::DEFINITION,
    &wacom_cintiq_13hdt_finger::DEFINITION,
    &wacom_cintiq_13hdt_pad::DEFINITION,
    &wacom_cintiq_13hdt_pen::DEFINITION,
    &wacom_cintiq_24hd_pen::DEFINITION,
    &wacom_cintiq_24hdt_pad::DEFINITION,
    &wacom_cintiq_pro_16_finger::DEFINITION,
    &wacom_cintiq_pro_16_pad::DEFINITION,
    &wacom_cintiq_pro_16_pen::DEFINITION,
    &wacom_ekr::DEFINITION,
    &wacom_hid4800_pen::DEFINITION,
    &wacom_intuos3_pad::DEFINITION,
    &wacom_intuos5_finger::DEFINITION,
    &wacom_intuos5_pad::DEFINITION,
    &wacom_intuos5_pen::DEFINITION,
    &wacom_isdv4_4200_pen::DEFINITION,
    &wacom_isdv4_524c_pen::DEFINITION,
    &wacom_isdv4_e6_finger::DEFINITION,
    &wacom_isdv4_e6_pen::DEFINITION,
    &wacom_mobilestudio_pro_pad::DEFINITION,
    &waltop_tablet::DEFINITION,
    &wheel_only::DEFINITION,
    &xen_virtual_pointer::DEFINITION,
    &yubikey::DEFINITION,
];
