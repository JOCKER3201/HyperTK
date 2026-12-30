// HyperTK porting idiom, no upstream counterpart: crate root of the libinput 1.31.3 (MIT) port.
// See LICENSES/libinput-MIT.txt and LICENSES/libevdev-MIT.txt.

//! Port of libinput 1.31.3 to Rust: evdev dispatch, touchpads, tablets, pointer acceleration and seats.
//!
//! One module per upstream `.c`/`.h` pair of `src/`; the public API of `libinput.h` is in
//! [`libinput`] (snake_case, `libinput_` prefixes kept), with the path backend in [`path_seat`]
//! and the udev backend in [`udev_seat`].
//!
//! Upstream files replaced by Rust idioms or not ported (no module):
//!
//! | upstream | replaced by |
//! |---|---|
//! | `util-list.h`, `util-list.c` | `Vec` |
//! | `util-mem.h`, `util-macros.h` | ownership, `Drop`, std macros |
//! | `util-newtype.h` | tuple structs (`Usec`, `EvdevUsage`, `Keycode`, ...) |
//! | `util-backtrace.h` | not ported; `std::backtrace` replaces `backtrace_print` (upstream uses it only in test/litest.c) |
//! | `util-stringbuf.h` | `String` plus `std::io::Read`: upstream includes it only in `litest-runner.c` and `test-utils.c` (`stringbuf_test`), not in the library |
//! | `util-multivalue.h` | `ParamValue` of the test harness (`tests/support/params.rs`): upstream uses it in `litest.c`, `litest-runner.c` and `test-utils.c` (`multivalue_test`) |
//! | `util-files.c` | `util_files`: used only by the Lua plugin runtime and the tools, ported for its upstream tests |
//! | `util-libinput.c` | `util_libinput` |
//! | `libinput-util.h` | an include-only header |
//! | `libinput-git-version.h.in` | not ported (build system) |
//! | `builddir.h` | `builddir` (the build root comes from `build.rs`) |
//! | `libinput-plugin-lua.c` | PORT: the Lua plugin runtime is not ported (C dependency) |
//! | `libinput-plugin-mtdev.c` | PORT: mtdev (protocol-A devices) is not ported (C dependency) |
//! | libwacom support | `libwacom`: a reader of libwacom's data files (devices: reversible, integration, pairing; styli: names, buttons, axes, eraser; pads: buttons, mode groups, LEDs); the SVG layouts and the other fields of the files are not read |
//! | `libinput.sym`, `libinput-restore-selinux-context.sh` | not ported (C linkage, packaging) |

#![allow(clippy::module_inception)]
#![allow(clippy::too_many_arguments)]
// Nested `if`s mirror upstream's statement structure line by line.
#![allow(clippy::collapsible_if, clippy::collapsible_match)]

// The log macros are defined in `libinput_log` and `libinput_plugin` and must come first.
#[macro_use]
pub mod libinput_log;
#[macro_use]
pub mod libinput_plugin;

pub mod builddir;
pub mod evdev;
pub mod evdev_fallback;
pub mod evdev_frame;
pub mod evdev_middle_button;
pub mod evdev_mt_touchpad;
pub mod evdev_mt_touchpad_buttons;
pub mod evdev_mt_touchpad_edge_scroll;
pub mod evdev_mt_touchpad_gestures;
pub mod evdev_mt_touchpad_tap;
pub mod evdev_mt_touchpad_thumb;
pub mod evdev_names;
pub mod evdev_plugin;
pub mod evdev_tablet;
pub mod evdev_tablet_pad;
pub mod evdev_tablet_pad_leds;
pub mod evdev_totem;
pub mod filter;
pub mod filter_custom;
pub mod filter_flat;
pub mod filter_low_dpi;
pub mod filter_mouse;
pub mod filter_private;
pub mod filter_tablet;
pub mod filter_touchpad;
pub mod filter_touchpad_flat;
pub mod filter_touchpad_x230;
pub mod filter_trackpoint;
pub mod filter_trackpoint_flat;
pub mod libinput;
pub mod libinput_feature;
pub mod libinput_plugin_button_debounce;
pub mod libinput_plugin_mouse_wheel;
pub mod libinput_plugin_mouse_wheel_lowres;
pub mod libinput_plugin_system;
pub mod libinput_plugin_tablet_double_tool;
pub mod libinput_plugin_tablet_eraser_button;
pub mod libinput_plugin_tablet_forced_tool;
pub mod libinput_plugin_tablet_proximity_timer;
pub mod libinput_private;
pub mod libinput_private_config;
pub mod libinput_version;
pub mod libinput_versionsort;
pub mod libwacom;
pub mod path_seat;
pub mod quirks;
pub mod timer;
pub mod udev_seat;
pub mod util_bits;
pub mod util_files;
pub mod util_input_event;
pub mod util_libinput;
pub mod util_matrix;
pub mod util_prop_parsers;
pub mod util_range;
pub mod util_ratelimit;
pub mod util_strings;
pub mod util_time;
pub mod util_udev;
