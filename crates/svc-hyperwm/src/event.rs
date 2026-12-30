//! HyperTK, no upstream counterpart: the event socket's lines, written from
//! HyperWM's `crates/compositor/src/ipc/s2/s2.rs` (`EVENT>>DATA\n`, data cut
//! to 1024 bytes, newlines in it replaced by spaces) and every `post_event`
//! call of its sources.
//!
//! HyperWM's own events (`bottomswipe>>begin|move|end|cancel,...` from
//! `managers/input/touch.rs`, `backgroundwindow>>...` and
//! `backgroundthaw>>PID` from `home/background.rs`) have no typed variant:
//! they arrive as [`Event::Unknown`] with their name and data as written.

use std::fmt;

/// A window, layer or device address (the compositor's object pointer): JSON
/// writes it `"0x55d0c0ffee00"`, events `55d0c0ffee00`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct Address(pub u64);

impl Address {
    /// Parses hex with or without `0x`; `None` for anything else.
    pub fn parse(text: &str) -> Option<Address> {
        let hex = text.strip_prefix("0x").unwrap_or(text);
        if hex.is_empty() || !hex.bytes().all(|byte| byte.is_ascii_hexdigit()) {
            return None;
        }
        u64::from_str_radix(hex, 16).ok().map(Address)
    }
}

impl fmt::Display for Address {
    /// `0x` and lowercase hex, as the JSON and the dispatchers'
    /// `address:0x...` selectors write it.
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "0x{:x}", self.0)
    }
}

/// One event, named as HyperWM names it. Workspace `address` fields are the
/// workspace's addressable name (`"1"`, `"special:magic"`, a named
/// workspace's name), `name` its display name; see the contract for how
/// fields with commas are split.
#[derive(Clone, Debug, PartialEq)]
pub enum Event {
    /// `workspace>>ADDRESS`
    Workspace { address: String },
    /// `workspacev2>>ADDRESS,NAME`
    WorkspaceV2 { address: String, name: String },
    /// `focusedmon>>MONITOR,WORKSPACE_ADDRESS` (`?` without a workspace)
    FocusedMon { monitor: String, workspace: String },
    /// `focusedmonv2>>MONITOR,WORKSPACE_ADDRESS`
    FocusedMonV2 { monitor: String, workspace: String },
    /// `activewindow>>CLASS,TITLE` (`,` when none)
    ActiveWindow { class: String, title: String },
    /// `activewindowv2>>ADDRESS` (empty when none)
    ActiveWindowV2 { address: Option<Address> },
    /// `fullscreen>>0|1`
    Fullscreen { fullscreen: bool },
    /// `monitorremoved>>NAME`
    MonitorRemoved { name: String },
    /// `monitorremovedv2>>ID,NAME,DESCRIPTION`
    MonitorRemovedV2 {
        id: i64,
        name: String,
        description: String,
    },
    /// `monitoradded>>NAME`
    MonitorAdded { name: String },
    /// `monitoraddedv2>>ID,NAME,DESCRIPTION`
    MonitorAddedV2 {
        id: i64,
        name: String,
        description: String,
    },
    /// `createworkspace>>ADDRESS`
    CreateWorkspace { address: String },
    /// `createworkspacev2>>ADDRESS,NAME`
    CreateWorkspaceV2 { address: String, name: String },
    /// `destroyworkspace>>ADDRESS`
    DestroyWorkspace { address: String },
    /// `destroyworkspacev2>>ADDRESS,NAME`
    DestroyWorkspaceV2 { address: String, name: String },
    /// `moveworkspace>>ADDRESS,MONITOR`
    MoveWorkspace { address: String, monitor: String },
    /// `moveworkspacev2>>ADDRESS,NAME,MONITOR`
    MoveWorkspaceV2 {
        address: String,
        name: String,
        monitor: String,
    },
    /// `renameworkspace>>ADDRESS,NAME`
    RenameWorkspace { address: String, name: String },
    /// `changeworkspaceid>>OLD_ID,NEW_ID`
    ChangeWorkspaceId { old: u32, new: u32 },
    /// `activespecial>>ADDRESS,MONITOR` (empty address when closed)
    ActiveSpecial { address: String, monitor: String },
    /// `activespecialv2>>ADDRESS,NAME,MONITOR`
    ActiveSpecialV2 {
        address: String,
        name: String,
        monitor: String,
    },
    /// `activelayout>>KEYBOARD,LAYOUT`
    ActiveLayout { keyboard: String, layout: String },
    /// `openwindow>>ADDRESS,WORKSPACE_ADDRESS,CLASS,TITLE`
    OpenWindow {
        address: Address,
        workspace: String,
        class: String,
        title: String,
    },
    /// `closewindow>>ADDRESS`
    CloseWindow { address: Address },
    /// `movewindow>>ADDRESS,WORKSPACE_ADDRESS`
    MoveWindow { address: Address, workspace: String },
    /// `movewindowv2>>ADDRESS,WORKSPACE_ADDRESS,WORKSPACE_NAME`
    MoveWindowV2 {
        address: Address,
        workspace: String,
        name: String,
    },
    /// `openlayer>>NAMESPACE`
    OpenLayer { namespace: String },
    /// `closelayer>>NAMESPACE`
    CloseLayer { namespace: String },
    /// `submap>>NAME` (empty: the default submap)
    Submap { name: String },
    /// `changefloatingmode>>ADDRESS,0|1`
    ChangeFloatingMode { address: Address, floating: bool },
    /// `urgent>>ADDRESS`
    Urgent { address: Address },
    /// `screencast>>0|1,TYPE`
    Screencast { active: bool, kind: String },
    /// `screencastv2>>0|1,TYPE,NAME`
    ScreencastV2 {
        active: bool,
        kind: String,
        name: String,
    },
    /// `windowtitle>>ADDRESS`
    WindowTitle { address: Address },
    /// `windowtitlev2>>ADDRESS,TITLE`
    WindowTitleV2 { address: Address, title: String },
    /// `togglegroup>>0|1,ADDRESS`
    ToggleGroup { open: bool, address: Address },
    /// `moveintogroup>>ADDRESS`
    MoveIntoGroup { address: Address },
    /// `moveoutofgroup>>ADDRESS`
    MoveOutOfGroup { address: Address },
    /// `lockgroups>>0|1`
    LockGroups { locked: bool },
    /// `configreloaded>>`
    ConfigReloaded,
    /// `pin>>ADDRESS,0|1`
    Pin { address: Address, pinned: bool },
    /// `minimized>>ADDRESS,0|1`
    Minimized { address: Address, minimized: bool },
    /// `bell>>ADDRESS` (empty without a window)
    Bell { address: Option<Address> },
    /// `kill>>ADDRESS`
    Kill { address: Address },
    /// `custom>>DATA` (the `event` dispatcher)
    Custom { data: String },
    /// Any other line, or a known name whose data does not parse: HyperWM's
    /// own `bottomswipe`, `backgroundwindow` and `backgroundthaw`, and events
    /// of later versions.
    Unknown { name: String, data: String },
}

impl Event {
    /// Parses one line (with or without its `\n`); `None` when it has no `>>`.
    ///
    /// Events whose data does not parse become [`Event::Unknown`].
    pub fn parse(line: &str) -> Option<Event> {
        let line = line.strip_suffix('\n').unwrap_or(line);
        let (name, data) = line.split_once(">>")?;
        Some(parse_known(name, data).unwrap_or_else(|| Event::Unknown {
            name: name.to_owned(),
            data: data.to_owned(),
        }))
    }

    /// The event's name as on the socket (`workspacev2`, `custom`, the
    /// unknown name).
    pub fn name(&self) -> &str {
        match self {
            Event::Workspace { .. } => "workspace",
            Event::WorkspaceV2 { .. } => "workspacev2",
            Event::FocusedMon { .. } => "focusedmon",
            Event::FocusedMonV2 { .. } => "focusedmonv2",
            Event::ActiveWindow { .. } => "activewindow",
            Event::ActiveWindowV2 { .. } => "activewindowv2",
            Event::Fullscreen { .. } => "fullscreen",
            Event::MonitorRemoved { .. } => "monitorremoved",
            Event::MonitorRemovedV2 { .. } => "monitorremovedv2",
            Event::MonitorAdded { .. } => "monitoradded",
            Event::MonitorAddedV2 { .. } => "monitoraddedv2",
            Event::CreateWorkspace { .. } => "createworkspace",
            Event::CreateWorkspaceV2 { .. } => "createworkspacev2",
            Event::DestroyWorkspace { .. } => "destroyworkspace",
            Event::DestroyWorkspaceV2 { .. } => "destroyworkspacev2",
            Event::MoveWorkspace { .. } => "moveworkspace",
            Event::MoveWorkspaceV2 { .. } => "moveworkspacev2",
            Event::RenameWorkspace { .. } => "renameworkspace",
            Event::ChangeWorkspaceId { .. } => "changeworkspaceid",
            Event::ActiveSpecial { .. } => "activespecial",
            Event::ActiveSpecialV2 { .. } => "activespecialv2",
            Event::ActiveLayout { .. } => "activelayout",
            Event::OpenWindow { .. } => "openwindow",
            Event::CloseWindow { .. } => "closewindow",
            Event::MoveWindow { .. } => "movewindow",
            Event::MoveWindowV2 { .. } => "movewindowv2",
            Event::OpenLayer { .. } => "openlayer",
            Event::CloseLayer { .. } => "closelayer",
            Event::Submap { .. } => "submap",
            Event::ChangeFloatingMode { .. } => "changefloatingmode",
            Event::Urgent { .. } => "urgent",
            Event::Screencast { .. } => "screencast",
            Event::ScreencastV2 { .. } => "screencastv2",
            Event::WindowTitle { .. } => "windowtitle",
            Event::WindowTitleV2 { .. } => "windowtitlev2",
            Event::ToggleGroup { .. } => "togglegroup",
            Event::MoveIntoGroup { .. } => "moveintogroup",
            Event::MoveOutOfGroup { .. } => "moveoutofgroup",
            Event::LockGroups { .. } => "lockgroups",
            Event::ConfigReloaded => "configreloaded",
            Event::Pin { .. } => "pin",
            Event::Minimized { .. } => "minimized",
            Event::Bell { .. } => "bell",
            Event::Kill { .. } => "kill",
            Event::Custom { .. } => "custom",
            Event::Unknown { name, .. } => name.as_str(),
        }
    }
}

/// `0` or `1`, nothing else.
fn flag(text: &str) -> Option<bool> {
    match text {
        "0" => Some(false),
        "1" => Some(true),
        _ => None,
    }
}

fn owned(text: &str) -> String {
    text.to_owned()
}

/// Splits at the first comma.
fn first(data: &str) -> Option<(&str, &str)> {
    data.split_once(',')
}

/// Splits at the last comma.
fn last(data: &str) -> Option<(&str, &str)> {
    data.rsplit_once(',')
}

/// `ADDRESS,rest`: the hex address up to the first comma.
fn address_and_rest(data: &str) -> Option<(Address, &str)> {
    let (address, rest) = first(data)?;
    Some((Address::parse(address)?, rest))
}

/// `ID,NAME,DESCRIPTION` of the `monitor*v2` events.
fn monitor_v2(data: &str) -> Option<(i64, String, String)> {
    let (id, rest) = first(data)?;
    let (name, description) = first(rest)?;
    Some((id.parse().ok()?, owned(name), owned(description)))
}

/// `ADDRESS,NAME,MONITOR`: the monitor after the last comma, the address up
/// to the first, the name in the middle.
fn three_fields(data: &str) -> Option<(String, String, String)> {
    let (rest, monitor) = last(data)?;
    let (address, name) = first(rest)?;
    Some((owned(address), owned(name), owned(monitor)))
}

/// An event with an optional address (`""` is none).
fn optional_address(data: &str) -> Option<Option<Address>> {
    if data.is_empty() {
        Some(None)
    } else {
        Address::parse(data).map(Some)
    }
}

/// The typed event for a known name; `None` for unknown names and for data
/// that does not fit the name's format.
fn parse_known(name: &str, data: &str) -> Option<Event> {
    let event = match name {
        "workspace" => Event::Workspace {
            address: owned(data),
        },
        "workspacev2" => {
            let (address, name) = first(data)?;
            Event::WorkspaceV2 {
                address: owned(address),
                name: owned(name),
            }
        }
        "focusedmon" => {
            let (monitor, workspace) = first(data)?;
            Event::FocusedMon {
                monitor: owned(monitor),
                workspace: owned(workspace),
            }
        }
        "focusedmonv2" => {
            let (monitor, workspace) = first(data)?;
            Event::FocusedMonV2 {
                monitor: owned(monitor),
                workspace: owned(workspace),
            }
        }
        "activewindow" => {
            let (class, title) = first(data)?;
            Event::ActiveWindow {
                class: owned(class),
                title: owned(title),
            }
        }
        "activewindowv2" => Event::ActiveWindowV2 {
            address: optional_address(data)?,
        },
        "fullscreen" => Event::Fullscreen {
            fullscreen: flag(data)?,
        },
        "monitorremoved" => Event::MonitorRemoved { name: owned(data) },
        "monitorremovedv2" => {
            let (id, name, description) = monitor_v2(data)?;
            Event::MonitorRemovedV2 {
                id,
                name,
                description,
            }
        }
        "monitoradded" => Event::MonitorAdded { name: owned(data) },
        "monitoraddedv2" => {
            let (id, name, description) = monitor_v2(data)?;
            Event::MonitorAddedV2 {
                id,
                name,
                description,
            }
        }
        "createworkspace" => Event::CreateWorkspace {
            address: owned(data),
        },
        "createworkspacev2" => {
            let (address, name) = first(data)?;
            Event::CreateWorkspaceV2 {
                address: owned(address),
                name: owned(name),
            }
        }
        "destroyworkspace" => Event::DestroyWorkspace {
            address: owned(data),
        },
        "destroyworkspacev2" => {
            let (address, name) = first(data)?;
            Event::DestroyWorkspaceV2 {
                address: owned(address),
                name: owned(name),
            }
        }
        "moveworkspace" => {
            let (address, monitor) = last(data)?;
            Event::MoveWorkspace {
                address: owned(address),
                monitor: owned(monitor),
            }
        }
        "moveworkspacev2" => {
            let (address, name, monitor) = three_fields(data)?;
            Event::MoveWorkspaceV2 {
                address,
                name,
                monitor,
            }
        }
        "renameworkspace" => {
            let (address, name) = first(data)?;
            Event::RenameWorkspace {
                address: owned(address),
                name: owned(name),
            }
        }
        "changeworkspaceid" => {
            let (old, new) = first(data)?;
            Event::ChangeWorkspaceId {
                old: old.parse().ok()?,
                new: new.parse().ok()?,
            }
        }
        "activespecial" => {
            let (address, monitor) = last(data)?;
            Event::ActiveSpecial {
                address: owned(address),
                monitor: owned(monitor),
            }
        }
        "activespecialv2" => {
            let (address, name, monitor) = three_fields(data)?;
            Event::ActiveSpecialV2 {
                address,
                name,
                monitor,
            }
        }
        "activelayout" => {
            let (keyboard, layout) = first(data)?;
            Event::ActiveLayout {
                keyboard: owned(keyboard),
                layout: owned(layout),
            }
        }
        "openwindow" => {
            let (address, rest) = address_and_rest(data)?;
            let (workspace, rest) = first(rest)?;
            let (class, title) = first(rest)?;
            Event::OpenWindow {
                address,
                workspace: owned(workspace),
                class: owned(class),
                title: owned(title),
            }
        }
        "closewindow" => Event::CloseWindow {
            address: Address::parse(data)?,
        },
        "movewindow" => {
            let (address, workspace) = address_and_rest(data)?;
            Event::MoveWindow {
                address,
                workspace: owned(workspace),
            }
        }
        "movewindowv2" => {
            let (address, rest) = address_and_rest(data)?;
            let (workspace, name) = first(rest)?;
            Event::MoveWindowV2 {
                address,
                workspace: owned(workspace),
                name: owned(name),
            }
        }
        "openlayer" => Event::OpenLayer {
            namespace: owned(data),
        },
        "closelayer" => Event::CloseLayer {
            namespace: owned(data),
        },
        "submap" => Event::Submap { name: owned(data) },
        "changefloatingmode" => {
            let (address, floating) = address_and_rest(data)?;
            Event::ChangeFloatingMode {
                address,
                floating: flag(floating)?,
            }
        }
        "urgent" => Event::Urgent {
            address: Address::parse(data)?,
        },
        "screencast" => {
            let (active, kind) = first(data)?;
            Event::Screencast {
                active: flag(active)?,
                kind: owned(kind),
            }
        }
        "screencastv2" => {
            let (active, rest) = first(data)?;
            let (kind, name) = first(rest)?;
            Event::ScreencastV2 {
                active: flag(active)?,
                kind: owned(kind),
                name: owned(name),
            }
        }
        "windowtitle" => Event::WindowTitle {
            address: Address::parse(data)?,
        },
        "windowtitlev2" => {
            let (address, title) = address_and_rest(data)?;
            Event::WindowTitleV2 {
                address,
                title: owned(title),
            }
        }
        "togglegroup" => {
            let (open, address) = first(data)?;
            Event::ToggleGroup {
                open: flag(open)?,
                address: Address::parse(address)?,
            }
        }
        "moveintogroup" => Event::MoveIntoGroup {
            address: Address::parse(data)?,
        },
        "moveoutofgroup" => Event::MoveOutOfGroup {
            address: Address::parse(data)?,
        },
        "lockgroups" => Event::LockGroups {
            locked: flag(data)?,
        },
        "configreloaded" => Event::ConfigReloaded,
        "pin" => {
            let (address, pinned) = address_and_rest(data)?;
            Event::Pin {
                address,
                pinned: flag(pinned)?,
            }
        }
        "minimized" => {
            let (address, minimized) = address_and_rest(data)?;
            Event::Minimized {
                address,
                minimized: flag(minimized)?,
            }
        }
        "bell" => Event::Bell {
            address: optional_address(data)?,
        },
        "kill" => Event::Kill {
            address: Address::parse(data)?,
        },
        "custom" => Event::Custom { data: owned(data) },
        _ => return None,
    };
    Some(event)
}
