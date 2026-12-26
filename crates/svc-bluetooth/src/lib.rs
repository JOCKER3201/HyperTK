//! HyperTK, no upstream counterpart: the BlueZ client and pairing agent.
//!
//! The public interface is fixed in `docs/api/hypertk-svc-bluetooth.md`; the
//! doc comments of the stubs are part of that contract. Written from BlueZ 5.88's D-Bus API descriptions
//! (`doc/org.bluez.Adapter.rst`, `Device.rst`, `Battery.rst`, `Agent.rst`,
//! `AgentManager.rst`); no BlueZ code is read.
//!
//! - [`Bluetooth`] ([`bluez`]): adapters and devices of `org.bluez` on the
//!   system bus through its `ObjectManager`, with every property the QML
//!   shell reads from Quickshell's `Bluetooth`, and the methods to power,
//!   discover, connect, pair, trust and forget.
//! - [`PairingAgent`] ([`agent`]): `org.bluez.Agent1`, registered with
//!   `AgentManager1` as `KeyboardDisplay` and made the default agent; every
//!   question goes to a prompt callback.
//!
//! Main-thread objects (`!Send`) on a [`Bus`](hypertk_dbus::Bus) of
//! `hypertk-dbus`, with plain getters and `subscribe` (the [`Subscription`]
//! of `hypertk-core`); D-Bus traffic on the loop's local executor. Owner of
//! every file but this one: the `svc-bluetooth-polkit` build agent.

#![deny(unsafe_code)]
#![warn(missing_docs)]

pub mod agent;
pub mod bluez;
pub mod error;

pub use hypertk_core::Subscription;
pub use hypertk_dbus::{Bus, Secret};

pub use agent::{
    AgentCapability, AgentEvent, AgentOptions, PairingAgent, PairingKind, PairingRequest,
};
pub use bluez::{
    Adapter, AdapterPowerState, Bluetooth, BluetoothChange, BluetoothDevice, DeviceState,
};
pub use error::Error;
