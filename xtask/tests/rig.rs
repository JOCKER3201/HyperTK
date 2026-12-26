//! HyperTK, no upstream counterpart: the rig's state handling without
//! starting a compositor.

use std::fs;
use std::path::Path;

use hypertk_xtask::rig::{Rig, RigOptions};

fn options(instance: &str) -> RigOptions {
    let workspace = Path::new(env!("CARGO_TARGET_TMPDIR")).join("rig-workspace");
    let mut options = RigOptions::new(&workspace);
    options.instance = instance.to_owned();
    options
}

#[test]
fn an_attached_handle_stops_the_rig_only_when_asked() {
    let options = options("attach-test");
    let state = options.state_dir();
    let runtime = options.runtime_dir();
    let _ = fs::remove_dir_all(&state);
    fs::create_dir_all(&state).unwrap();
    // A started rig's state, without processes behind it.
    fs::write(
        state.join("client.env"),
        "WAYLAND_DISPLAY=wayland-9\nXDG_RUNTIME_DIR=/nonexistent\n",
    )
    .unwrap();
    fs::write(state.join("outputs"), "HTK-1\nHTK-2").unwrap();
    fs::create_dir_all(&runtime).unwrap();

    let rig = Rig::attach(&options).expect("attach");
    assert_eq!(rig.wayland_display(), "wayland-9");
    assert_eq!(rig.outputs(), ["HTK-1", "HTK-2"]);
    assert_eq!(rig.runtime_dir(), runtime);
    assert!(!rig.is_alive());
    drop(rig);
    assert!(
        runtime.is_dir(),
        "dropping an attached handle leaves the rig"
    );

    Rig::attach(&options).expect("attach").stop().expect("stop");
    assert!(!runtime.exists(), "stop removes the runtime directory");
    assert!(!state.join("client.env").exists());
    assert!(
        Rig::attach(&options).is_err(),
        "nothing to attach to after stop"
    );
    let _ = fs::remove_dir_all(&state);
}

#[test]
fn hyprland_on_pixman_is_refused_before_anything_starts() {
    let mut options = options("pixman-test");
    options.renderer = "pixman".into();
    match Rig::start(&options) {
        Err(error) => assert!(
            error.kind() == std::io::ErrorKind::InvalidInput
                || error.kind() == std::io::ErrorKind::NotFound,
            "{error}"
        ),
        Ok(_) => panic!("a rig started with Hyprland on pixman"),
    }
    assert!(!options.runtime_dir().exists());
}
