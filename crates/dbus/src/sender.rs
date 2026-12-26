//! HyperTK, no upstream counterpart: sender checks for served interfaces.
//!
//! An agent interface (NetworkManager's `SecretAgent`, BlueZ's `Agent1`,
//! polkit's `AuthenticationAgent`) must answer only the daemon it registered
//! with: any client on the bus can call any object, and a call from another
//! client could otherwise fish for secrets or fake a prompt. The daemon is
//! the owner of a well-known name (`org.freedesktop.NetworkManager`,
//! `org.bluez`, `org.freedesktop.PolicyKit1`); calls carry the caller's
//! unique name as their sender.
//!
//! A [`SenderGate`] holds the current owner of that name, kept up to date
//! from a [`NameWatch`] on the loop's thread (in receive order, so a call
//! from a restarted daemon is checked against the new owner once its
//! `NameOwnerChanged` was received). It is `Clone + Send + Sync`, so a
//! `zbus` interface object (which must be `Send + Sync`) keeps a copy and
//! checks every call with [`SenderGate::check`] before doing anything else.
//! While the name has no owner (or its first `GetNameOwner` is not answered
//! yet) every call is refused.

use std::sync::{Arc, Mutex};

use hypertk_core::Subscription;

use crate::names::NameWatch;

/// The error name of a refused call (D-Bus Specification:
/// `org.freedesktop.DBus.Error.AccessDenied`).
pub const ACCESS_DENIED: &str = "org.freedesktop.DBus.Error.AccessDenied";

/// Accepts calls only from the current owner of a well-known name.
/// `Clone + Send + Sync`.
#[derive(Clone, Debug, Default)]
pub struct SenderGate {
    owner: Arc<Mutex<Option<String>>>,
}

impl SenderGate {
    /// A gate that follows the owner of `watch`'s name; the gate is updated
    /// while the returned subscription lives (keep it next to the served
    /// interface, on the loop's thread).
    pub fn follow(watch: &NameWatch) -> (SenderGate, Subscription) {
        let gate = SenderGate::fixed(watch.owner());
        let target = gate.clone();
        let subscription = watch.subscribe(move |change| {
            target.set_owner(change.new_owner.clone());
        });
        (gate, subscription)
    }

    /// A gate for one fixed unique name (`None`: refuses every call).
    pub fn fixed(owner: Option<String>) -> SenderGate {
        SenderGate {
            owner: Arc::new(Mutex::new(owner)),
        }
    }

    /// Replaces the allowed owner.
    pub fn set_owner(&self, owner: Option<String>) {
        *self.lock() = owner;
    }

    /// The unique name calls are accepted from.
    pub fn owner(&self) -> Option<String> {
        self.lock().clone()
    }

    /// Whether a call from `sender` (a unique name) is accepted.
    pub fn allows(&self, sender: Option<&str>) -> bool {
        match (sender, self.lock().as_deref()) {
            (Some(sender), Some(owner)) => sender == owner,
            _ => false,
        }
    }

    /// `Ok` for a call from the owner, else `AccessDenied` (logged at
    /// warning level with the caller's name and the message's member).
    pub fn check(&self, header: &zbus::message::Header<'_>) -> Result<(), zbus::fdo::Error> {
        let sender = header.sender().map(|name| name.as_str());
        if self.allows(sender) {
            return Ok(());
        }
        let member = header.member().map(|m| m.as_str()).unwrap_or("");
        log::warn!(
            "refused {member} from {}: not the owner {}",
            sender.unwrap_or("(no sender)"),
            self.owner().as_deref().unwrap_or("(none)")
        );
        Err(zbus::fdo::Error::AccessDenied(format!(
            "{member} is accepted only from the service this agent registered with"
        )))
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Option<String>> {
        // A poisoned lock still holds a valid Option<String>.
        self.owner.lock().unwrap_or_else(|e| e.into_inner())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_the_owner() {
        let gate = SenderGate::fixed(Some(String::from(":1.7")));
        assert!(gate.allows(Some(":1.7")));
        assert!(!gate.allows(Some(":1.8")));
        assert!(!gate.allows(None));
        gate.set_owner(None);
        assert!(!gate.allows(Some(":1.7")));
        gate.set_owner(Some(String::from(":1.9")));
        assert!(gate.allows(Some(":1.9")));
    }

    #[test]
    fn is_send_and_sync() {
        fn check<T: Send + Sync + Clone>() {}
        check::<SenderGate>();
    }
}
