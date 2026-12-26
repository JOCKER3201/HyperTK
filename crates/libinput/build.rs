// HyperTK porting idiom, no upstream counterpart: provides the two values that upstream's meson build puts into
// config.h for `builddir.h` (`IS_DEBUG_BUILD` and `MESON_BUILD_ROOT`).
//
// PORT: meson sets `IS_DEBUG_BUILD` for the `debug` and `debugoptimized` build types, that is, for builds with debug
// PORT: information. The Cargo equivalent is a profile with debug information (`DEBUG` is not `false`, `0` or `none`).
// PORT: The build root is the Cargo profile directory of the build (`<target>/<profile>`), derived from `OUT_DIR`.

use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");

    let debug =
        std::env::var("DEBUG").is_ok_and(|v| !matches!(v.as_str(), "false" | "0" | "none" | ""));

    // Like upstream, a build without debug information has an empty build root (`MESON_BUILD_ROOT` is not even defined).
    let mut root = String::new();
    if debug {
        let out_dir = PathBuf::from(std::env::var_os("OUT_DIR").expect("cargo sets OUT_DIR"));
        // OUT_DIR is <profile dir>/build/<package>-<hash>/out, or <profile dir>/build/<package>/<hash>/out with the
        // newer build directory layout: the profile directory is the parent of the `build` ancestor in both.
        let build = out_dir
            .ancestors()
            .find(|dir| dir.file_name().is_some_and(|name| name == "build"));
        if let Some(profile_dir) = build.and_then(|dir| dir.parent()) {
            let profile_dir =
                std::fs::canonicalize(profile_dir).unwrap_or_else(|_| profile_dir.to_path_buf());
            root = profile_dir
                .to_str()
                .expect("the build directory is valid UTF-8")
                .to_owned();
        }
    }

    println!(
        "cargo:rustc-env=HYPERTK_LIBINPUT_IS_DEBUG_BUILD={}",
        if debug { "1" } else { "0" }
    );
    println!("cargo:rustc-env=HYPERTK_LIBINPUT_BUILD_ROOT={root}");
}
