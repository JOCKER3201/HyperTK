//! HyperTK, no upstream counterpart: the rig's state handling and option
//! checks without starting a compositor, and (ignored by default) a
//! private rig with HyperWM and its Lua configuration.

use std::fs;
use std::path::Path;
use std::time::{Duration, Instant};

use hypertk_xtask::rig::{Rig, RigOptions, RigOutput};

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
fn hyperwm_on_pixman_is_refused_before_anything_starts() {
    let mut options = options("pixman-test");
    options.renderer = "pixman".into();
    match Rig::start(&options) {
        Err(error) => {
            // Refused before any program is looked up, so this holds on a
            // machine without labwc or HyperWM as well.
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{error}");
            assert!(error.to_string().contains("pixman"), "{error}");
        }
        Ok(_) => panic!("a rig started with HyperWM on pixman"),
    }
    assert!(!options.runtime_dir().exists());
}

/// Needs labwc, dbus-daemon, `hyperwm` (`HYPERTK_RIG_HYPERWM`) and a GPU
/// render node for labwc on gles2; no dconf program and no dconf writer.
#[test]
#[ignore = "starts labwc and HyperWM in a private rig"]
fn hyperwm_follows_the_configuration_the_rig_writes() {
    let mut options = options("lua-config-test");
    options.outputs = vec![RigOutput {
        width: 800,
        height: 600,
        scale: 1.0,
    }];
    options.hyperwm_lua = "hyperwm.config{ general = { gaps_in = 3 } }\n".into();
    // Any program serves to check the symlink; HyperWM is not asked to
    // run it here.
    options.dialog = Some("/bin/sh".into());
    let rig = Rig::start(&options).expect("start");
    let link = rig.state_dir().join("bin/hyperwm-dialog");
    assert!(fs::symlink_metadata(&link).unwrap().is_symlink());
    let env = rig.client_env();
    let var = |name: &str| {
        env.iter()
            .find(|(key, _)| key == name)
            .map(|(_, value)| value.to_string_lossy().into_owned())
    };
    let path = var("PATH").unwrap();
    assert!(
        path.starts_with(&rig.state_dir().join("bin").to_string_lossy().into_owned()),
        "{path}"
    );
    // The settings directories are the rig's own, and no dconf writer runs.
    for name in [
        "HYPERDE_CONFIG_DIR",
        "HYPERDE_STATE_DIR",
        "HYPERDE_DEFAULTS_DIR",
    ] {
        let dir = var(name).unwrap_or_else(|| panic!("{name}"));
        assert!(Path::new(&dir).starts_with(rig.state_dir()), "{name}={dir}");
    }
    assert!(!rig.state_dir().join("dconf-service.log").exists());
    assert!(rig.read_dconf("/org/x/y").is_err());

    let monitors = rig.hyperctl(&["monitors", "-j"]).expect("hyperctl");
    let text = String::from_utf8_lossy(&monitors.stdout);
    assert!(
        text.contains("\"HTK-1\"") && text.contains("\"width\": 800"),
        "{text}"
    );
    let option = |name: &str| {
        let output = rig.hyperctl(&["getoption", name]).expect("hyperctl");
        String::from_utf8_lossy(&output.stdout).into_owned()
    };
    assert!(option("animations:enabled").contains("bool: false"));
    assert!(option("general:gaps_in").contains('3'), "the caller's Lua");
    let errors = rig.hyperctl(&["configerrors"]).expect("hyperctl");
    let errors = String::from_utf8_lossy(&errors.stdout).into_owned();
    assert!(
        !errors.contains(&rig.hyperwm_config_path().display().to_string())
            && !errors.contains("packaged defaults"),
        "{errors}"
    );

    rig.append_hyperwm_config("hyperwm.config{ animations = { enabled = true } }")
        .unwrap();
    assert!(
        rig.read_hyperwm_config()
            .unwrap()
            .ends_with("hyperwm.config{ animations = { enabled = true } }\n")
    );
    // HyperWM's watcher reloads by itself after the write.
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let text = option("animations:enabled");
        if text.contains("bool: true") {
            break;
        }
        assert!(Instant::now() < deadline, "HyperWM kept {text}");
        std::thread::sleep(Duration::from_millis(100));
    }

    let runtime = rig.runtime_dir().to_owned();
    let state = rig.state_dir().to_owned();
    rig.stop().expect("stop");
    assert!(!runtime.exists());
    assert!(state.join("hyperwm.log").is_file(), "HyperWM's log is kept");
    let _ = fs::remove_dir_all(&state);
}

#[test]
fn dconf_without_a_bus_is_refused_with_the_reason() {
    let mut options = options("no-dbus-test");
    options.dbus = false;
    options.dconf = true;
    match Rig::start(&options) {
        Err(error) => {
            assert_eq!(error.kind(), std::io::ErrorKind::InvalidInput, "{error}");
            assert!(error.to_string().contains("session bus"), "{error}");
        }
        Ok(_) => panic!("a rig started a dconf writer without a session bus"),
    }
    assert!(!options.runtime_dir().exists());
}
