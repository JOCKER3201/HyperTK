//! HyperTK, no upstream counterpart: the typed replies of `j/` requests.
//! The fixtures in `tests/fixtures` are written by hand from the format
//! strings of HyperWM's `crates/compositor/src/ipc/s1/commands.rs` (layout, key
//! order, the `\n\t\t"id"` quirk of special workspaces, bare `none`,
//! unescaped `str` options).

use std::path::Path;

use hypertk_svc_hyperwm::{
    Address, Client, Devices, Layer, LayerLevel, Monitor, OptionData, OptionValue, Workspace,
    WorkspaceKind, WorkspaceRule,
};

fn fixture(name: &str) -> String {
    let path = Path::new(env!("CARGO_MANIFEST_DIR"))
        .join("tests/fixtures")
        .join(name);
    std::fs::read_to_string(&path).unwrap_or_else(|error| panic!("{}: {error}", path.display()))
}

#[test]
fn monitors_parse_field_for_field() {
    let monitors: Vec<Monitor> = serde_json::from_str(&fixture("monitors.json")).unwrap();
    assert_eq!(monitors.len(), 2);
    let dp = &monitors[0];
    assert_eq!(dp.id, 0);
    assert_eq!(dp.name, "DP-1");
    assert_eq!(dp.description, "Dell Inc. DELL U2720Q ABC123 (DP-1)");
    assert_eq!(
        (dp.make.as_str(), dp.model.as_str()),
        ("Dell Inc.", "DELL U2720Q")
    );
    assert_eq!((dp.width, dp.height), (3840, 2160));
    assert_eq!((dp.physical_width, dp.physical_height), (600, 340));
    assert!((dp.refresh_rate - 59.997).abs() < 1e-9);
    assert_eq!((dp.x, dp.y), (0, 0));
    assert_eq!(dp.active_workspace.address, "1");
    assert_eq!(dp.active_workspace.id, Some(1));
    assert_eq!(dp.active_workspace.kind, WorkspaceKind::Normal);
    // A monitor without a special workspace: empty address, type and name.
    assert_eq!(dp.special_workspace.address, "");
    assert_eq!(dp.special_workspace.id, None);
    assert_eq!(dp.special_workspace.kind, WorkspaceKind::Unknown);
    assert_eq!(dp.reserved, [0, 40, 0, 0]);
    assert_eq!(dp.scale, 1.5);
    assert!(dp.focused && dp.dpms_status && !dp.vrr);
    assert_eq!(dp.solitary, "0");
    assert_eq!(dp.solitary_blocked_by, None);
    assert_eq!(dp.tearing_blocked_by, None);
    assert_eq!(
        dp.direct_scanout_blocked_by,
        Some(vec!["WORKSPACE".to_owned(), "OPAQUE".to_owned()])
    );
    assert_eq!(dp.current_format, "XRGB8888");
    assert_eq!(dp.mirror_of, "none");
    assert_eq!(dp.available_modes.len(), 3);
    assert_eq!(dp.available_modes[1], "3840x2160@30.00Hz");
    assert_eq!(dp.color_management_preset, "srgb");
    assert_eq!(dp.sdr_max_luminance, 80.0);
    assert!(dp.hardware_cursors_in_use);
    assert_eq!(dp.hardware_details.backend, "drm");
    assert!(dp.hardware_details.hdr && dp.hardware_details.vrr_capable);

    let hdmi = &monitors[1];
    assert_eq!(hdmi.name, "HDMI-A-1");
    assert_eq!(hdmi.model, "Wide, 27\"");
    assert_eq!(hdmi.transform, 3);
    assert!(!hdmi.focused && hdmi.vrr);
    assert_eq!(hdmi.solitary, "55d0c0ffee00");
    assert_eq!(hdmi.solitary_blocked_by, Some(vec!["UNKNOWN".to_owned()]));
    assert_eq!(hdmi.special_workspace.address, "special:magic");
    assert_eq!(hdmi.special_workspace.id, None);
    assert_eq!(hdmi.special_workspace.kind, WorkspaceKind::Special);
    assert_eq!(hdmi.mirror_of, "0");
    assert_eq!(hdmi.sdr_max_luminance, 203.0);
    assert!(!hdmi.hardware_details.hdr);
}

#[test]
fn only_a_kiosk_output_is_marked_kiosk() {
    // HyperWM writes `"kiosk": true` after `hardwareDetails` for a kiosk
    // output only (commands.rs, `get_monitor_data`); every other monitor has
    // no such key.
    let monitors: Vec<Monitor> = serde_json::from_str(&fixture("monitors.json")).unwrap();
    assert!(monitors.iter().all(|monitor| !monitor.kiosk));
    let kiosk: Vec<Monitor> = serde_json::from_str(&fixture("monitors_kiosk.json")).unwrap();
    assert_eq!(kiosk.len(), 1);
    assert_eq!(kiosk[0].name, "HEADLESS-2");
    assert!(kiosk[0].kiosk);
    assert_eq!(kiosk[0].hardware_details.backend, "headless");
}

#[test]
fn an_empty_monitor_list_parses() {
    let monitors: Vec<Monitor> = serde_json::from_str(&fixture("monitors_empty.json")).unwrap();
    assert!(monitors.is_empty());
}

#[test]
fn workspaces_parse_with_numbered_special_and_monitorless_entries() {
    let workspaces: Vec<Workspace> = serde_json::from_str(&fixture("workspaces.json")).unwrap();
    assert_eq!(workspaces.len(), 4);
    let one = &workspaces[0];
    assert_eq!(one.address, "1");
    assert_eq!(one.id, Some(1));
    assert_eq!(one.kind, WorkspaceKind::Normal);
    assert_eq!(one.monitor, "DP-1");
    assert_eq!(one.monitor_id, Some(0));
    assert_eq!(one.windows, 2);
    assert!(!one.has_fullscreen);
    assert_eq!(one.last_window, Address(0x55d0c0ffee00));
    assert_eq!(one.last_window_title, "Terminal, \"main\"");
    assert!(one.is_persistent);
    assert_eq!(one.tiled_layout, "dwindle");
    assert_eq!(workspaces[1].last_window, Address(0));

    let special = &workspaces[2];
    assert_eq!(special.address, "special:magic");
    assert_eq!(special.id, None);
    assert_eq!(special.kind, WorkspaceKind::Special);
    assert_eq!(special.monitor_id, Some(1));
    assert_eq!(special.tiled_layout, "master");

    let named = &workspaces[3];
    assert_eq!(named.address, "name:work");
    assert_eq!(named.id, None);
    assert_eq!(named.name, "work");
    assert_eq!(named.monitor, "?");
    assert_eq!(named.monitor_id, None);
}

#[test]
fn the_active_workspace_is_one_object() {
    let workspace: Workspace = serde_json::from_str(&fixture("activeworkspace.json")).unwrap();
    assert_eq!(workspace.address, "1");
    assert_eq!(workspace.windows, 2);
}

#[test]
fn clients_parse_field_for_field() {
    let clients: Vec<Client> = serde_json::from_str(&fixture("clients.json")).unwrap();
    assert_eq!(clients.len(), 2);
    let kitty = &clients[0];
    assert_eq!(kitty.address, Address(0x55d0c0ffee00));
    assert!(kitty.mapped && !kitty.hidden && kitty.visible && kitty.accepts_input);
    assert_eq!(kitty.at, [10, 40]);
    assert_eq!(kitty.size, [1900, 1000]);
    assert_eq!(kitty.workspace.address, "1");
    assert_eq!(kitty.workspace.id, Some(1));
    assert!(!kitty.floating);
    assert_eq!(kitty.monitor, 0);
    assert_eq!(kitty.class, "kitty");
    assert_eq!(kitty.title, "Terminal, \"main\"");
    assert_eq!(kitty.pid, 4242);
    assert!(!kitty.xwayland && !kitty.pinned);
    assert_eq!(kitty.fullscreen, 0);
    assert_eq!(kitty.fullscreen_handler, "none");
    assert_eq!(
        kitty.grouped,
        vec![Address(0x55d0c0ffee00), Address(0x55d0c0ffee40)]
    );
    assert!(kitty.tags.is_empty());
    assert_eq!(kitty.swallowing, Address(0));
    assert_eq!(kitty.focus_history_id, 0);
    assert_eq!(kitty.content_type, "none");
    assert_eq!(kitty.stable_id, "1a2b");

    let scratch = &clients[1];
    assert_eq!(scratch.workspace.address, "special:magic");
    assert_eq!(scratch.workspace.id, None);
    assert_eq!(scratch.workspace.kind, WorkspaceKind::Special);
    assert!(scratch.floating);
    assert_eq!(scratch.monitor, 1);
    assert_eq!(scratch.title, "scratch\\pad");
    assert_eq!(scratch.tags, vec!["float".to_owned(), "term".to_owned()]);
    assert!(scratch.grouped.is_empty());
}

#[test]
fn the_active_window_is_a_client_or_an_empty_object() {
    let client: Client = serde_json::from_str(&fixture("activewindow.json")).unwrap();
    assert_eq!(client.address, Address(0x55d0c0ffee00));
    // `{}` is no window: it does not parse as a client.
    assert!(serde_json::from_str::<Client>(&fixture("activewindow_none.json")).is_err());
}

#[test]
fn layers_are_flattened_by_monitor_then_level() {
    let layers = Layer::parse_reply(&fixture("layers.json")).unwrap();
    let summary: Vec<_> = layers
        .iter()
        .map(|l| (l.monitor.as_str(), l.level, l.namespace.as_str()))
        .collect();
    assert_eq!(
        summary,
        vec![
            ("DP-1", LayerLevel::Background, "wallpaper"),
            ("DP-1", LayerLevel::Top, "panel"),
            ("DP-1", LayerLevel::Top, "launcher"),
            ("DP-1", LayerLevel::Overlay, "notify, \"overlay\""),
        ]
    );
    let wallpaper = &layers[0];
    assert_eq!(wallpaper.address, Address(0x5600a1000000));
    assert_eq!(
        (wallpaper.x, wallpaper.y, wallpaper.w, wallpaper.h),
        (0, 0, 3840, 2160)
    );
    assert_eq!(wallpaper.alpha, 1.0);
    assert_eq!(wallpaper.pid, 900);
    // The geometry is a double on the wire: 1200.5 rounds away from zero.
    let launcher = &layers[2];
    assert_eq!(
        (launcher.x, launcher.y, launcher.w, launcher.h),
        (1201, 300, 600, 400)
    );
    assert_eq!(launcher.alpha, 0.5);
}

#[test]
fn layers_of_no_monitor_or_no_layer_are_empty() {
    assert!(Layer::parse_reply("{\n\n}\n").unwrap().is_empty());
    let reply = "{\n\"DP-1\": {\n    \"levels\": {\n\n        \"0\": [\n],\n        \"1\": [\n],\n        \"2\": [\n],\n        \"3\": [\n]\n    }\n}\n}\n";
    assert!(Layer::parse_reply(reply).unwrap().is_empty());
    assert!(Layer::parse_reply("no such thing").is_err());
}

#[test]
fn devices_parse_including_the_bare_none() {
    let devices = Devices::parse_reply(&fixture("devices.json")).unwrap();
    assert_eq!(devices.mice.len(), 1);
    assert_eq!(devices.mice[0].name, "acme-optical-mouse");
    assert_eq!(devices.mice[0].default_speed, 0.0);
    assert_eq!(devices.mice[0].scroll_factor, -1.0);
    assert_eq!(devices.keyboards.len(), 2);
    let main = &devices.keyboards[0];
    assert_eq!(main.address, Address(0x5600b0000100));
    assert_eq!(main.layout, "us,pl");
    assert_eq!(main.options, "grp:alt_shift_toggle");
    assert_eq!(main.active_layout_index, Some(0));
    assert_eq!(main.active_keymap, "English (US)");
    assert!(!main.caps_lock && main.num_lock && main.main);
    let virtual_keyboard = &devices.keyboards[1];
    assert_eq!(virtual_keyboard.active_layout_index, None);
    assert!(!virtual_keyboard.main);
    assert_eq!(devices.tablets.len(), 3);
    assert_eq!(devices.tablets[0].kind.as_deref(), Some("tabletPad"));
    let owner = devices.tablets[0].belongs_to.as_ref().unwrap();
    assert_eq!(owner.name, "acme-tablet");
    assert_eq!(devices.tablets[1].name.as_deref(), Some("acme-tablet"));
    assert_eq!(devices.tablets[2].kind.as_deref(), Some("tabletTool"));
    assert!(devices.touch.is_empty());
    assert_eq!(devices.switches[0].name, "Lid Switch");
}

#[test]
fn a_none_inside_a_string_is_left_alone() {
    // The name as HyperWM writes it: quotes escaped.
    let reply = fixture("devices.json").replace("acme-keyboard", r#"none, \"none\": none"#);
    let devices = Devices::parse_reply(&reply).unwrap();
    assert_eq!(devices.keyboards[0].name, "none, \"none\": none");
    assert_eq!(devices.keyboards[1].active_layout_index, None);
}

#[test]
fn workspace_rules_parse_with_unset_fields() {
    let rules: Vec<WorkspaceRule> = serde_json::from_str(&fixture("workspacerules.json")).unwrap();
    assert_eq!(rules.len(), 2);
    let full = &rules[0];
    assert_eq!(full.workspace_string, "1");
    assert_eq!(full.enabled, Some(true));
    assert_eq!(full.monitor.as_deref(), Some("DP-1"));
    assert_eq!(full.default, Some(true));
    assert_eq!(full.persistent, Some(true));
    assert_eq!(full.gaps_in, Some([5, 5, 5, 5]));
    assert_eq!(full.gaps_out, Some([10, 20, 10, 20]));
    assert_eq!(full.border_size, Some(2));
    assert_eq!(full.border, Some(true));
    assert_eq!(full.rounding, Some(false));
    assert_eq!(full.decorate, Some(true));
    assert_eq!(full.shadow, Some(false));
    assert_eq!(full.default_name.as_deref(), Some("main"));
    assert_eq!(full.on_created_empty.as_deref(), Some("kitty"));
    let sparse = &rules[1];
    assert_eq!(sparse.workspace_string, "name:work");
    assert_eq!(sparse.enabled, Some(true));
    assert_eq!(sparse.monitor, None);
    assert_eq!(sparse.gaps_in, None);
    assert_eq!(sparse.on_created_empty, None);
}

fn option(name: &str) -> OptionValue {
    OptionValue::parse_reply(&fixture(name)).unwrap_or_else(|error| panic!("{name}: {error}"))
}

#[test]
fn options_parse_by_the_key_they_come_in() {
    let int = option("getoption_int.json");
    assert_eq!(int.option, "general:gaps_out");
    assert_eq!(int.value, OptionData::Int(20));
    assert!(int.set);
    assert_eq!(int.as_i64(), Some(20));
    assert_eq!(int.as_f64(), Some(20.0));

    let float = option("getoption_float.json");
    assert_eq!(float.value, OptionData::Float(0.5));
    assert!(!float.set);
    assert_eq!(float.as_f64(), Some(0.5));
    assert_eq!(float.as_i64(), Some(0));

    let vec2 = option("getoption_vec2.json");
    assert_eq!(vec2.value, OptionData::Vec2([0.0, 0.0]));
    assert_eq!(vec2.as_i64(), None);
    assert_eq!(vec2.as_f64(), None);

    let boolean = option("getoption_bool.json");
    assert_eq!(boolean.value, OptionData::Bool(true));
    assert_eq!(boolean.as_i64(), Some(1));
    assert_eq!(boolean.as_f64(), None);

    let text = option("getoption_str.json");
    assert_eq!(text.value, OptionData::Str("Sans \"Bold\"".to_owned()));
    assert_eq!(text.as_i64(), None);
}

#[test]
fn an_unescaped_str_option_is_taken_between_the_quotes() {
    let text = option("getoption_str_unescaped.json");
    assert_eq!(text.option, "misc:font_family");
    assert_eq!(text.value, OptionData::Str("Sans \"Bold\" \\ x".to_owned()));
    assert!(text.set);
    // The other string-like keys.
    let css = OptionValue::parse_reply(
        r#"{"option": "general:gaps_in", "css": "5 5 5 5", "set": false }"#,
    )
    .unwrap();
    assert_eq!(css.value, OptionData::Css("5 5 5 5".to_owned()));
    let gradient = OptionValue::parse_reply(
        r#"{"option": "general:col.active_border", "gradient": "ff00ff00 0deg", "set": true }"#,
    )
    .unwrap();
    assert_eq!(
        gradient.value,
        OptionData::Gradient("ff00ff00 0deg".to_owned())
    );
    let custom =
        OptionValue::parse_reply(r#"{"option": "x:y", "custom": "a b", "set": true }"#).unwrap();
    assert_eq!(custom.value, OptionData::Custom("a b".to_owned()));
    let weight = OptionValue::parse_reply(
        r#"{"option": "misc:font_weight_normal", "font_weight": "400", "set": false }"#,
    )
    .unwrap();
    assert_eq!(weight.value, OptionData::FontWeight("400".to_owned()));
}

#[test]
fn text_that_is_no_option_reply_is_an_error() {
    assert!(OptionValue::parse_reply("no such option").is_err());
    assert!(OptionValue::parse_reply("{}").is_err());
    assert!(OptionValue::parse_reply(r#"{"option": "a", "set": true }"#).is_err());
}
