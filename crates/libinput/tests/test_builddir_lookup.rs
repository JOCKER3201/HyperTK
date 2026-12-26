// Ported from libinput 1.31.3 (MIT):
//   test/test-builddir-lookup.c, test/helper-copy-and-exec-from-tmp.sh, and the two meson tests that run them
//   (`tools-builddir-lookup`, `tools-builddir-lookup-installed`)
// See LICENSES/libinput-MIT.txt.
//
// PORT: the C program takes `--builddir-is-null` or `--builddir-is-set` as its argument and meson runs it twice, once
// PORT: from the build directory and once as a copy in /tmp. Here the test executable is the program: the two tests
// PORT: below are the two meson tests, and the second copies the test executable into the target's tmp directory
// PORT: (instead of /tmp) and runs `builddir_lookup_program` in the copy with the mode in an environment variable.
// PORT: Cargo puts the installed-copy case outside the build root, exactly like the copy to /tmp.

use hypertk_libinput::builddir::{BUILD_ROOT, IS_DEBUG_BUILD, builddir_lookup};
use std::process::Command;

const MODE_VARIABLE: &str = "HYPERTK_TEST_BUILDDIR_LOOKUP_MODE";

/// `main` of test-builddir-lookup.c
fn run_mode(mode: &str) {
    let mut builddir = None;
    let is_builddir = builddir_lookup(Some(&mut builddir));
    match mode {
        "--builddir-is-null" => {
            assert!(!is_builddir);
            assert!(builddir.is_none());
        }
        "--builddir-is-set" => {
            if IS_DEBUG_BUILD {
                assert!(is_builddir);
                assert_eq!(Some(BUILD_ROOT), builddir.as_deref());
            } else {
                assert!(!is_builddir);
                assert!(builddir.is_none());
            }
        }
        _ => panic!("unknown mode {mode}"),
    }
}

/// The program of the installed copy: does nothing unless the parent test asks for a mode.
#[test]
fn builddir_lookup_program() {
    if let Ok(mode) = std::env::var(MODE_VARIABLE) {
        run_mode(&mode);
    }
}

#[test]
fn tools_builddir_lookup() {
    run_mode("--builddir-is-set");
}

#[test]
fn tools_builddir_lookup_installed() {
    let exe = std::env::current_exe().expect("test executable");
    let dir = std::path::Path::new(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("builddir-lookup-{}", std::process::id()));
    std::fs::create_dir_all(&dir).expect("copy directory");
    let copy = dir.join("test_builddir_lookup");
    std::fs::copy(&exe, &copy).expect("copy of the test executable");

    let status = Command::new(&copy)
        .args([
            "--exact",
            "builddir_lookup_program",
            "--nocapture",
            "--test-threads=1",
        ])
        .env(MODE_VARIABLE, "--builddir-is-null")
        .status();
    let _ = std::fs::remove_dir_all(&dir);
    assert!(status.expect("run the copy").success());
}

#[test]
fn builddir_lookup_without_out_parameter() {
    // The NULL argument of upstream's callers (`builddir_lookup(NULL)`).
    assert_eq!(builddir_lookup(None), IS_DEBUG_BUILD);
}
