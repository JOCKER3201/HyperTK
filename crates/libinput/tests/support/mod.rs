// HyperTK porting idiom, no upstream counterpart: root of the litest test harness (libinput 1.31.3 `test/litest*.c`,
// MIT, see LICENSES/libinput-MIT.txt).
//
// PORT: litest is a C test framework with its own runner; here a test file declares `mod support;` and writes
// PORT: ordinary `#[test]` functions. Tests run on in-process simulated devices (hypertk-evdev's `SimDevice`
// PORT: plus a fixture sysfs tree), never on real input devices.

//! The litest harness: simulated devices, event injection and assertion helpers for libinput tests.
//!
//! - [`litest`]: contexts (path and udev), device creation, the device matrix and the event helpers (touch, tablet,
//!   button, key, switch).
//! - [`asserts`]: `litest_is_*_event`, `litest_assert_*`, waiting and draining.
//! - [`checks`]: the `litest_assert_*` comparison macros, `litest_not_applicable!` and friends.
//! - [`config`]: the `litest_enable_*` and `litest_has_*` configuration helpers.
//! - [`logcapture`]: `litest_with_logcapture` and the string vector assertions.
//! - [`params`]: ranges and parameters (`litest_with_parameters`, `litest_named_i32`).
//! - [`device_def`]: the data model of a device definition.
//! - [`devices`]: the 109 device definitions of `test/litest-device-*.c`.

#![allow(dead_code, unused_macros, unused_imports)]

// The macros of `checks` and `params` are paths of this module, so a test that has `use support::*;` has them.
#[macro_use]
pub mod checks;
pub mod asserts;
pub mod config;
pub mod device_def;
pub mod devices;
pub mod libwacom_data;
pub mod litest;
pub mod logcapture;
#[macro_use]
pub mod params;

#[allow(unused_imports)]
pub use asserts::*;
#[allow(unused_imports)]
pub use checks::*;
#[allow(unused_imports)]
pub use config::*;
#[allow(unused_imports)]
pub use device_def::*;
#[allow(unused_imports)]
pub use libwacom_data::*;
#[allow(unused_imports)]
pub use litest::*;
#[allow(unused_imports)]
pub use logcapture::*;
#[allow(unused_imports)]
pub use params::*;
