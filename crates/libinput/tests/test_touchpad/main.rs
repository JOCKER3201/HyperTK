// Ported from libinput 1.31.3 (MIT):
//   test/test-touchpad.c
// See LICENSES/libinput-MIT.txt.
//
// PORT: the upstream file is split into two modules, in upstream order, so that two porters can work on it
// PORT: at the same time: `part_a` holds the tests from the start of test-touchpad.c up to and including
// PORT: `touchpad_trackpoint_mb_scroll`, `part_b` the tests from `touchpad_trackpoint_mb_click` to the end.
// PORT: Every test keeps its upstream START_TEST name.

#[path = "../support/mod.rs"]
mod support;

mod part_a;
mod part_b;
