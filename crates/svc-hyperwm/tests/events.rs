//! HyperTK, no upstream counterpart: `Event::parse` for every event of
//! HyperWM. The lines are what the `post_event` calls of its sources write
//! (`crates/compositor/src/desktop/view/window/window.rs`,
//! `output/monitor.rs`, `workspace/workspace.rs`, ...): `EVENT>>DATA\n` with
//! the data cut to 1024 bytes and its newlines replaced by spaces
//! (`ipc/s2/s2.rs`).

use hypertk_svc_hyperwm::{Address, Event};

const WINDOW: u64 = 0x55d0c0ffee00;

fn parse(line: &str) -> Event {
    Event::parse(line).unwrap_or_else(|| panic!("no event in {line:?}"))
}

fn address(value: u64) -> Address {
    Address(value)
}

fn s(text: &str) -> String {
    text.to_owned()
}

/// What `s2.rs`'s `format_event` writes for an event.
fn wire(event: &str, data: &str) -> String {
    let data = cut(data).replace('\n', " ");
    format!("{event}>>{data}\n")
}

/// The data cut to 1024 bytes (`data.substr(0, 1024)`).
fn cut(data: &str) -> String {
    let bytes = &data.as_bytes()[..data.len().min(1024)];
    String::from_utf8_lossy(bytes).into_owned()
}

#[test]
fn every_event_of_the_sources_parses_and_names_itself() {
    // (line as written by HyperWM, the typed event)
    let cases: Vec<(&str, Event)> = vec![
        ("workspace>>2\n", Event::Workspace { address: s("2") }),
        (
            "workspace>>special:magic\n",
            Event::Workspace {
                address: s("special:magic"),
            },
        ),
        (
            "workspacev2>>2,2\n",
            Event::WorkspaceV2 {
                address: s("2"),
                name: s("2"),
            },
        ),
        (
            "workspacev2>>name:work,work, home\n",
            Event::WorkspaceV2 {
                address: s("name:work"),
                name: s("work, home"),
            },
        ),
        (
            "focusedmon>>DP-1,2\n",
            Event::FocusedMon {
                monitor: s("DP-1"),
                workspace: s("2"),
            },
        ),
        (
            "focusedmon>>DP-1,?\n",
            Event::FocusedMon {
                monitor: s("DP-1"),
                workspace: s("?"),
            },
        ),
        (
            "focusedmonv2>>HDMI-A-1,name:work\n",
            Event::FocusedMonV2 {
                monitor: s("HDMI-A-1"),
                workspace: s("name:work"),
            },
        ),
        (
            "activewindow>>kitty,~/src: a, b and \"c\"\n",
            Event::ActiveWindow {
                class: s("kitty"),
                title: s("~/src: a, b and \"c\""),
            },
        ),
        (
            "activewindow>>,\n",
            Event::ActiveWindow {
                class: s(""),
                title: s(""),
            },
        ),
        (
            "activewindowv2>>55d0c0ffee00\n",
            Event::ActiveWindowV2 {
                address: Some(address(WINDOW)),
            },
        ),
        (
            "activewindowv2>>\n",
            Event::ActiveWindowV2 { address: None },
        ),
        ("fullscreen>>1\n", Event::Fullscreen { fullscreen: true }),
        ("fullscreen>>0\n", Event::Fullscreen { fullscreen: false }),
        (
            "monitorremoved>>HDMI-A-1\n",
            Event::MonitorRemoved {
                name: s("HDMI-A-1"),
            },
        ),
        (
            "monitorremovedv2>>1,HDMI-A-1,Acme Corp. Wide, 27\" (HDMI-A-1)\n",
            Event::MonitorRemovedV2 {
                id: 1,
                name: s("HDMI-A-1"),
                description: s("Acme Corp. Wide, 27\" (HDMI-A-1)"),
            },
        ),
        (
            "monitoradded>>HEADLESS-2\n",
            Event::MonitorAdded {
                name: s("HEADLESS-2"),
            },
        ),
        (
            "monitoraddedv2>>2,HEADLESS-2,Headless output 2\n",
            Event::MonitorAddedV2 {
                id: 2,
                name: s("HEADLESS-2"),
                description: s("Headless output 2"),
            },
        ),
        (
            "createworkspace>>special:magic\n",
            Event::CreateWorkspace {
                address: s("special:magic"),
            },
        ),
        (
            "createworkspacev2>>3,3\n",
            Event::CreateWorkspaceV2 {
                address: s("3"),
                name: s("3"),
            },
        ),
        (
            "destroyworkspace>>3\n",
            Event::DestroyWorkspace { address: s("3") },
        ),
        (
            "destroyworkspacev2>>3,3\n",
            Event::DestroyWorkspaceV2 {
                address: s("3"),
                name: s("3"),
            },
        ),
        (
            "moveworkspace>>2,DP-1\n",
            Event::MoveWorkspace {
                address: s("2"),
                monitor: s("DP-1"),
            },
        ),
        (
            "moveworkspacev2>>2,2,DP-1\n",
            Event::MoveWorkspaceV2 {
                address: s("2"),
                name: s("2"),
                monitor: s("DP-1"),
            },
        ),
        (
            // The name may hold commas: the monitor is taken from the end.
            "moveworkspacev2>>name:a,a, b, c,DP-1\n",
            Event::MoveWorkspaceV2 {
                address: s("name:a"),
                name: s("a, b, c"),
                monitor: s("DP-1"),
            },
        ),
        (
            "renameworkspace>>3,work\n",
            Event::RenameWorkspace {
                address: s("3"),
                name: s("work"),
            },
        ),
        (
            "changeworkspaceid>>3,4\n",
            Event::ChangeWorkspaceId { old: 3, new: 4 },
        ),
        (
            "activespecial>>special:magic,DP-1\n",
            Event::ActiveSpecial {
                address: s("special:magic"),
                monitor: s("DP-1"),
            },
        ),
        (
            "activespecial>>,DP-1\n",
            Event::ActiveSpecial {
                address: s(""),
                monitor: s("DP-1"),
            },
        ),
        (
            "activespecialv2>>special:magic,special:magic,DP-1\n",
            Event::ActiveSpecialV2 {
                address: s("special:magic"),
                name: s("special:magic"),
                monitor: s("DP-1"),
            },
        ),
        (
            "activespecialv2>>,,DP-1\n",
            Event::ActiveSpecialV2 {
                address: s(""),
                name: s(""),
                monitor: s("DP-1"),
            },
        ),
        (
            "activelayout>>acme-keyboard,English (US)\n",
            Event::ActiveLayout {
                keyboard: s("acme-keyboard"),
                layout: s("English (US)"),
            },
        ),
        (
            "activelayout>>acme-keyboard,Polish (programmer Dvorak, with dead keys)\n",
            Event::ActiveLayout {
                keyboard: s("acme-keyboard"),
                layout: s("Polish (programmer Dvorak, with dead keys)"),
            },
        ),
        (
            "openwindow>>55d0c0ffee00,2,kitty,Terminal, with a comma\n",
            Event::OpenWindow {
                address: address(WINDOW),
                workspace: s("2"),
                class: s("kitty"),
                title: s("Terminal, with a comma"),
            },
        ),
        (
            "openwindow>>55d0c0ffee00,name:work,,\n",
            Event::OpenWindow {
                address: address(WINDOW),
                workspace: s("name:work"),
                class: s(""),
                title: s(""),
            },
        ),
        (
            "closewindow>>55d0c0ffee00\n",
            Event::CloseWindow {
                address: address(WINDOW),
            },
        ),
        (
            "movewindow>>55d0c0ffee00,3\n",
            Event::MoveWindow {
                address: address(WINDOW),
                workspace: s("3"),
            },
        ),
        (
            "movewindowv2>>55d0c0ffee00,3,three, ok\n",
            Event::MoveWindowV2 {
                address: address(WINDOW),
                workspace: s("3"),
                name: s("three, ok"),
            },
        ),
        (
            "openlayer>>waybar\n",
            Event::OpenLayer {
                namespace: s("waybar"),
            },
        ),
        (
            "closelayer>>waybar\n",
            Event::CloseLayer {
                namespace: s("waybar"),
            },
        ),
        ("submap>>resize\n", Event::Submap { name: s("resize") }),
        ("submap>>\n", Event::Submap { name: s("") }),
        (
            "changefloatingmode>>55d0c0ffee00,1\n",
            Event::ChangeFloatingMode {
                address: address(WINDOW),
                floating: true,
            },
        ),
        (
            "urgent>>55d0c0ffee00\n",
            Event::Urgent {
                address: address(WINDOW),
            },
        ),
        (
            "screencast>>1,2\n",
            Event::Screencast {
                active: true,
                kind: s("2"),
            },
        ),
        (
            "screencastv2>>0,1,Screen, left\n",
            Event::ScreencastV2 {
                active: false,
                kind: s("1"),
                name: s("Screen, left"),
            },
        ),
        (
            "windowtitle>>55d0c0ffee00\n",
            Event::WindowTitle {
                address: address(WINDOW),
            },
        ),
        (
            "windowtitlev2>>55d0c0ffee00,a, b,c\n",
            Event::WindowTitleV2 {
                address: address(WINDOW),
                title: s("a, b,c"),
            },
        ),
        (
            "togglegroup>>1,55d0c0ffee00\n",
            Event::ToggleGroup {
                open: true,
                address: address(WINDOW),
            },
        ),
        (
            "moveintogroup>>55d0c0ffee00\n",
            Event::MoveIntoGroup {
                address: address(WINDOW),
            },
        ),
        (
            "moveoutofgroup>>55d0c0ffee00\n",
            Event::MoveOutOfGroup {
                address: address(WINDOW),
            },
        ),
        ("lockgroups>>1\n", Event::LockGroups { locked: true }),
        ("configreloaded>>\n", Event::ConfigReloaded),
        (
            "pin>>55d0c0ffee00,1\n",
            Event::Pin {
                address: address(WINDOW),
                pinned: true,
            },
        ),
        (
            "minimized>>55d0c0ffee00,0\n",
            Event::Minimized {
                address: address(WINDOW),
                minimized: false,
            },
        ),
        ("bell>>\n", Event::Bell { address: None }),
        (
            "bell>>55d0c0ffee00\n",
            Event::Bell {
                address: Some(address(WINDOW)),
            },
        ),
        (
            "kill>>55d0c0ffee00\n",
            Event::Kill {
                address: address(WINDOW),
            },
        ),
        (
            "custom>>my-event, with data\n",
            Event::Custom {
                data: s("my-event, with data"),
            },
        ),
    ];
    for (line, expected) in cases {
        let event = parse(line);
        assert_eq!(event, expected, "{line:?}");
        let name = line.split_once(">>").unwrap().0;
        assert_eq!(event.name(), name, "{line:?}");
        // With or without the newline.
        assert_eq!(parse(line.trim_end_matches('\n')), expected, "{line:?}");
    }
}

#[test]
fn data_after_the_first_separator_may_hold_the_separator() {
    assert_eq!(
        parse("custom>>a>>b>>c\n"),
        Event::Custom { data: s("a>>b>>c") }
    );
    assert_eq!(
        parse("activewindow>>kitty,bash >> vim\n"),
        Event::ActiveWindow {
            class: s("kitty"),
            title: s("bash >> vim"),
        }
    );
}

#[test]
fn unknown_names_and_unparsable_data_become_unknown_events() {
    // HyperWM's own events have no typed variant (managers/input/touch.rs,
    // home/background.rs).
    for (line, name, data) in [
        (
            "bottomswipe>>begin,DP-1,1200,640,1430\n",
            "bottomswipe",
            "begin,DP-1,1200,640,1430",
        ),
        (
            "bottomswipe>>move,1216,0.0,-42.5\n",
            "bottomswipe",
            "move,1216,0.0,-42.5",
        ),
        ("bottomswipe>>cancel\n", "bottomswipe", "cancel"),
        (
            "backgroundwindow>>55d0c0ffee00,1,4242,1,org.example.App\n",
            "backgroundwindow",
            "55d0c0ffee00,1,4242,1,org.example.App",
        ),
        ("backgroundthaw>>4242\n", "backgroundthaw", "4242"),
    ] {
        assert_eq!(
            parse(line),
            Event::Unknown {
                name: s(name),
                data: s(data),
            }
        );
        assert_eq!(parse(line).name(), name);
    }
    // Known names whose data does not fit.
    for line in [
        "openwindow>>zzz,2,kitty,t\n",
        "openwindow>>55d0c0ffee00\n",
        "closewindow>>\n",
        "fullscreen>>2\n",
        "changeworkspaceid>>a,b\n",
        "monitoraddedv2>>x,HDMI-A-1,desc\n",
        "moveworkspacev2>>2,DP-1\n",
        "togglegroup>>1\n",
        "pin>>55d0c0ffee00,yes\n",
    ] {
        let name = line.split_once(">>").unwrap().0;
        match parse(line) {
            Event::Unknown { name: n, data } => {
                assert_eq!(n, name, "{line:?}");
                assert_eq!(
                    data,
                    line.split_once(">>").unwrap().1.trim_end(),
                    "{line:?}"
                );
            }
            other => panic!("{line:?} parsed as {other:?}"),
        }
    }
}

#[test]
fn lines_without_a_separator_are_not_events() {
    assert_eq!(Event::parse("workspace\n"), None);
    assert_eq!(Event::parse(""), None);
    assert_eq!(Event::parse("\n"), None);
    assert_eq!(
        Event::parse(">>"),
        Some(Event::Unknown {
            name: s(""),
            data: s(""),
        })
    );
}

#[test]
fn a_line_cut_at_1024_bytes_parses_what_is_left() {
    // `windowtitlev2` with a long title: HyperWM keeps 1024 bytes of data.
    let title = "x".repeat(2000);
    let data = format!("55d0c0ffee00,{title}");
    let line = wire("windowtitlev2", &data);
    assert_eq!(line.len(), "windowtitlev2>>".len() + 1024 + 1);
    match parse(&line) {
        Event::WindowTitleV2 { address: a, title } => {
            assert_eq!(a, address(WINDOW));
            assert_eq!(title.len(), 1024 - "55d0c0ffee00,".len());
        }
        other => panic!("{other:?}"),
    }
    // The cut inside the address makes the event unparsable: Unknown.
    let long_class = "c".repeat(1100);
    let line = wire("openwindow", &format!("55d0c0ffee00,2,{long_class},t"));
    match parse(&line) {
        Event::Unknown { name, .. } => assert_eq!(name, "openwindow"),
        other => panic!("{other:?}"),
    }
}

#[test]
fn newlines_in_data_are_spaces_on_the_wire() {
    let line = wire("windowtitlev2", "55d0c0ffee00,first\nsecond");
    assert_eq!(line, "windowtitlev2>>55d0c0ffee00,first second\n");
    assert_eq!(
        parse(&line),
        Event::WindowTitleV2 {
            address: address(WINDOW),
            title: s("first second"),
        }
    );
}

#[test]
fn addresses_parse_and_print() {
    assert_eq!(Address::parse("0x55d0c0ffee00"), Some(Address(WINDOW)));
    assert_eq!(Address::parse("55d0c0ffee00"), Some(Address(WINDOW)));
    assert_eq!(Address::parse("0X55"), None);
    assert_eq!(Address::parse("0x"), None);
    assert_eq!(Address::parse(""), None);
    assert_eq!(Address::parse("+ff"), None);
    assert_eq!(Address::parse("xyz"), None);
    assert_eq!(Address::parse("0x1ffffffffffffffff"), None);
    assert_eq!(Address(WINDOW).to_string(), "0x55d0c0ffee00");
    assert_eq!(Address(0).to_string(), "0x0");
    assert_eq!(
        Address::parse(&Address(0xabc).to_string()),
        Some(Address(0xabc))
    );
}
