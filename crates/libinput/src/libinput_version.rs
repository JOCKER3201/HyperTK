// Ported from libinput 1.31.3 (MIT):
//   src/libinput-version.h.in
// See LICENSES/libinput-MIT.txt.
//
// PORT: the meson substitutions are constants of the ported upstream version.

pub const LIBINPUT_VERSION_MAJOR: u32 = 1;
pub const LIBINPUT_VERSION_MINOR: u32 = 31;
pub const LIBINPUT_VERSION_MICRO: u32 = 3;
pub const LIBINPUT_VERSION: &str = "1.31.3";

/// `LIBINPUT_LT_VERSION`: the libtool `current:revision:age` version of upstream's shared library
/// (`libinput_lt_c:libinput_lt_r:libinput_lt_a` of meson.build), which test/test-library-version.c checks.
///
/// PORT: a Cargo crate has no soname; the constant keeps the version of the ported upstream for that check.
pub const LIBINPUT_LT_VERSION: &str = "23:0:13";
