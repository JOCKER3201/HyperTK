//! HyperTK's system services over D-Bus.
//!
//! HyperTK, no upstream counterpart. The public interface is fixed in
//! `docs/api/hypertk-svc-system.md`; the doc comments of the stubs are part
//! of that contract.
//!
//! - logind or elogind ([`logind`], `org.freedesktop.login1`): the
//!   session, lock and unlock, hints, sleep and shutdown signals,
//!   inhibitors, power actions, `SetBrightness`.
//! - UPower ([`upower`]): the devices, the display device, `OnBattery`.
//! - Power profiles ([`power_profiles`]): power-profiles-daemon's
//!   `org.freedesktop.UPower.PowerProfiles`, else `net.hadess.PowerProfiles`.
//! - Media players ([`mpris`], `org.mpris.MediaPlayer2`).
//! - The notification server ([`notifications`],
//!   `org.freedesktop.Notifications` 1.2) and its body markup ([`markup`]).
//! - The system tray ([`tray`]: StatusNotifierWatcher when none runs, the
//!   host, StatusNotifierItems) and DBusMenu menus ([`dbusmenu`]).
//!
//! Every service is a main-thread object (`!Send`) on a
//! [`Bus`](hypertk_dbus::Bus) of `hypertk-dbus`, with plain getters and
//! `subscribe` (the [`Subscription`] of `hypertk-core`); its D-Bus traffic
//! runs on the loop's local executor. Constructors take the bus, so tests
//! pass a private one. NetworkManager, BlueZ and polkit are batch 4.

#![deny(unsafe_code)]

// svc-system-power: logind, UPower, power profiles, MPRIS.
pub mod logind;
pub mod mpris;
pub mod power_profiles;
pub mod upower;

// svc-system-notify: notifications, tray, DBusMenu.
pub mod dbusmenu;
pub mod markup;
pub mod notifications;
pub mod tray;

pub use hypertk_core::Subscription;
pub use hypertk_dbus::{Bus, Error};

pub use dbusmenu::{
    ChildrenDisplay, DbusMenu, MenuChange, MenuEvent, MenuItem, MenuItemKind, MenuStatus,
    ToggleState, ToggleType,
};
pub use logind::{
    CanAnswer, InhibitMode, InhibitWhat, Inhibitor, Logind, LogindEvent, PowerAction, SessionInfo,
};
pub use mpris::{
    LoopStatus, Mpris, MprisChange, PlaybackState, Player, PlayerChange, TrackMetadata,
};
pub use notifications::{
    Action, Capabilities, CloseReason, Expiry, Hints, Notification, NotificationEvent,
    NotificationImage, NotificationServer, ServerInfo, ServerOptions, ServerState, Urgency,
};
pub use power_profiles::{PowerProfiles, PowerProfilesChange, Profile, ProfileHold, ProfileInfo};
pub use tray::{
    SystemTray, ToolTip, TrayCategory, TrayChange, TrayIcon, TrayItem, TrayOptions, TrayStatus,
};
pub use upower::{DeviceKind, DeviceState, PowerDevice, UPower, UPowerChange, WarningLevel};
