//! HyperTK, no upstream counterpart: the polkit authentication agent.
//!
//! The public interface is fixed in `docs/api/hypertk-svc-polkit.md`; the
//! doc comments of the stubs are part of that contract. Written from polkit 128's interface descriptions
//! (`data/org.freedesktop.PolicyKit1.AuthenticationAgent.xml`,
//! `data/org.freedesktop.PolicyKit1.Authority.xml`) and the facts of the
//! agent helper's stdin/stdout protocol that polkit's sources state
//! (`src/polkitagent/polkitagenthelper-pam.c`, `polkitagenthelperprivate.c`,
//! `polkitagentsession.c`: arguments, cookie line, message lines, final
//! line), read for those facts only; no polkit code is translated.
//!
//! - [`PolkitAgent`] ([`agent`]): serves
//!   `org.freedesktop.PolicyKit1.AuthenticationAgent` on the system bus and
//!   registers it with `org.freedesktop.PolicyKit1.Authority` for the
//!   session (`unix-session`); `BeginAuthentication` becomes an
//!   [`AuthRequest`] for the prompt callback.
//! - [`AuthRequest`] ([`request`]): one authentication: the action, message,
//!   icon, details and identities; the conversation with the helper for the
//!   chosen identity (prompts, errors, information, retries after a wrong
//!   password, cancellation).
//! - [`helper`]: the helper protocol's pure parts (message lines, GLib's
//!   escaping), testable without a helper.
//! - [`identity`]: polkit identities and subjects (`(sa{sv})`).
//!
//! Main-thread objects (`!Send`) on a [`Bus`](hypertk_dbus::Bus) of
//! `hypertk-dbus` and the thread's `EventLoop` (the helper's pipes and its
//! exit are watched there). Owner of every file but this one: the
//! `svc-bluetooth-polkit` build agent.

#![deny(unsafe_code)]
#![warn(missing_docs)]
#![deny(unsafe_op_in_unsafe_fn)]

pub mod agent;
pub mod error;
pub mod helper;
pub mod identity;
pub mod request;

pub use hypertk_core::Subscription;
pub use hypertk_dbus::{Bus, Secret};

pub use agent::{
    DEFAULT_AGENT_PATH, DEFAULT_HELPER, DEFAULT_HELPER_SOCKET, PolkitAgent, PolkitAgentEvent,
    PolkitAgentOptions,
};
pub use error::Error;
pub use helper::HelperMessage;
pub use identity::{Identity, Subject};
pub use request::{AuthEvent, AuthRequest, AuthState};
