//! HyperTK, no upstream counterpart: signals that match a rule, on the
//! loop's thread (D-Bus Specification, "Match Rules").

use std::fmt;

use hypertk_core::{Task, spawn_local};
use zbus::message::Type as MessageType;
use zbus::{MatchRule, MessageStream};

use crate::bus::Bus;
use crate::error::Error;
use crate::inbox::{InOrder, OwnerTrack, SenderRule, is_from_driver, owner_changed_rule};

/// Delivers the signals that match a rule to a callback on the loop's
/// thread, in the order they arrived; dropping the watch removes the rule.
/// `!Send`.
#[must_use = "dropping a SignalWatch removes its match rule"]
pub struct SignalWatch {
    _task: Task<()>,
}

impl fmt::Debug for SignalWatch {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("SignalWatch").finish_non_exhaustive()
    }
}

impl SignalWatch {
    /// Adds the rule to the bus (`AddMatch`) before it returns, so that a
    /// method call made afterwards cannot miss a signal sent after its
    /// reply; then the callback gets every matching message.
    ///
    /// A message whose sender the rule does not allow is dropped: with a
    /// well-known sender, only the unique name that owned it when the
    /// message was received (the owner is followed in receive order); with
    /// `org.freedesktop.DBus`, only the bus driver. The bus itself applies
    /// the sender only to broadcast signals, and zbus only to unique names
    /// (`crate::inbox` explains why).
    pub async fn new(
        bus: &Bus,
        rule: MatchRule<'static>,
        mut callback: impl FnMut(&zbus::Message) + 'static,
    ) -> Result<SignalWatch, Error> {
        let sender = SenderRule::of(rule.sender());
        let mut streams = vec![MessageStream::for_match_rule(rule, bus.connection(), None).await?];
        let mut owner = None;
        if let SenderRule::WellKnown(name) = &sender {
            streams.push(
                MessageStream::for_match_rule(owner_changed_rule(name)?, bus.connection(), None)
                    .await?,
            );
            owner = Some(OwnerTrack::seed(bus, name).await);
        }
        let mut messages = InOrder::new(streams);
        let task = spawn_local(async move {
            while let Some((index, message)) = messages.next().await {
                let message = match message {
                    Ok(message) => message,
                    Err(error) => {
                        log::debug!("a D-Bus signal could not be read: {error}");
                        continue;
                    }
                };
                if index == 1 {
                    if let Some(owner) = owner.as_mut() {
                        owner.apply(&message);
                    }
                    continue;
                }
                let allowed = match &sender {
                    SenderRule::Anyone => true,
                    SenderRule::Driver => is_from_driver(&message),
                    SenderRule::Unique(name) => message
                        .header()
                        .sender()
                        .is_some_and(|sender| sender.as_str() == name),
                    SenderRule::WellKnown(_) => owner.as_ref().is_some_and(|o| o.sent(&message)),
                };
                if allowed {
                    callback(&message);
                } else {
                    log::debug!("a D-Bus signal from a sender the rule does not allow; dropped");
                }
            }
        });
        Ok(SignalWatch { _task: task })
    }
}

/// A rule for the signal `interface.member` (any member when `None`), from
/// `sender` (any when `None`), at `path` (any when `None`).
pub fn signal_rule(
    sender: Option<&str>,
    path: Option<&str>,
    interface: &str,
    member: Option<&str>,
) -> Result<MatchRule<'static>, Error> {
    let mut builder = MatchRule::builder()
        .msg_type(MessageType::Signal)
        .interface(interface.to_owned())?;
    if let Some(sender) = sender {
        builder = builder.sender(sender.to_owned())?;
    }
    if let Some(path) = path {
        builder = builder.path(path.to_owned())?;
    }
    if let Some(member) = member {
        builder = builder.member(member.to_owned())?;
    }
    Ok(builder.build().to_owned())
}
