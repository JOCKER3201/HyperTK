// Ported from libinput 1.31.3 (MIT):
//   src/builddir.h
// See LICENSES/libinput-MIT.txt.
//
// PORT: `IS_DEBUG_BUILD` and `MESON_BUILD_ROOT` come from the crate's build script (`build.rs`), which derives the build
// PORT: root from Cargo's output directory instead of meson's build directory.
// PORT: `readlink("/proc/self/exe")` is `std::env::current_exe()`, which does the same on Linux without a `PATH_MAX`
// PORT: buffer and so without the truncation check.
// PORT: meson puts an executable into the build root itself; Cargo puts executables into subdirectories of it (`deps`,
// PORT: `examples`, or `build/<package>/<hash>/out` with the newer layout), so any directory below the build root
// PORT: counts as executing from the build root.
// PORT: The C function writes through a `char **` that may be NULL; here the out parameter is `Option<&mut Option<String>>`.

//! Whether the running executable lives in the build directory it was built in.
//!
//! upstream uses this in the test harness (to pick the quirks of the source tree over the installed ones) and in the
//! debug tools (to find their sub-tools and plugins in the build tree). The library itself does not use it.

use std::path::Path;

/// `IS_DEBUG_BUILD`: whether this is a build with debug information (meson's `debug` and `debugoptimized` build types).
pub const IS_DEBUG_BUILD: bool = matches!(env!("HYPERTK_LIBINPUT_IS_DEBUG_BUILD").as_bytes(), b"1");

/// `MESON_BUILD_ROOT`: the build directory of this build; the empty string in a build without debug information
/// (`IS_DEBUG_BUILD` false).
pub const BUILD_ROOT: &str = env!("HYPERTK_LIBINPUT_BUILD_ROOT");

/// `builddir_lookup`
///
/// Try to figure out the directory we're executing from and if it matches the builddir true and set builddir (if not
/// `None`) to the given builddir.
pub fn builddir_lookup(builddir: Option<&mut Option<String>>) -> bool {
    if !IS_DEBUG_BUILD {
        return false;
    }

    // In the case of release builds, the builddir is the empty string
    if BUILD_ROOT.is_empty() {
        return false;
    }

    let Ok(exe) = std::env::current_exe() else {
        return false;
    };

    let Some(execdir) = exe.parent() else {
        return false;
    };

    // PORT: a prefix test instead of `streq`, see the header.
    if !execdir.starts_with(Path::new(BUILD_ROOT)) {
        return false;
    }

    if let Some(builddir) = builddir {
        *builddir = Some(BUILD_ROOT.to_owned());
    }

    true
}
