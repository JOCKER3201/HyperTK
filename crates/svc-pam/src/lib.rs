//! HyperTK, no upstream counterpart: PAM conversations for the lock screen.
//!
//! The public interface is fixed in `docs/api/hypertk-svc-pam.md`; the doc
//! comments of these stubs are part of that contract.
//!
//! - [`Library`]: libpam opened at run time with `dlopen` (the soname
//!   `libpam.so.0`, or a path the caller gives; the tests give the fake's).
//!   Never closed (`dlclose` is never relied on). `Send + Sync`.
//! - [`Conversation`]: one authentication (`pam_start[_confdir]`,
//!   `pam_authenticate`, optionally `pam_acct_mgmt` and `pam_setcred`,
//!   `pam_end`) on a worker thread of its own. PAM's messages arrive on the
//!   event loop's thread as [`Event`]s; a prompt waits until the caller
//!   answers it ([`Conversation::respond`], with a [`Secret`]) or cancels.
//!   The conversation ends with one [`Outcome`].
//! - [`abi`]: Linux-PAM's application ABI (return codes, flags, items,
//!   message styles, structures), restated from Linux-PAM's documentation
//!   under its BSD-3-Clause option.
//!
//! Secrets: answers travel as [`Secret`] (wiped on drop) and are copied
//! only into the `malloc`ed reply libpam takes over; the worker wipes every
//! other copy. Nothing of an answer is ever logged, printed or kept.
//!
//! The code is written from Linux-PAM's documentation (The Linux-PAM
//! Application Developers' Guide and the manual pages of `pam_start(3)`,
//! `pam_start_confdir(3)`, `pam_authenticate(3)`, `pam_acct_mgmt(3)`,
//! `pam_setcred(3)`, `pam_end(3)`, `pam_get_item(3)`, `pam_set_item(3)`,
//! `pam_strerror(3)` and `pam_conv(3)`), whose source is not part of this
//! repository.

#![deny(unsafe_op_in_unsafe_fn)]

// The contract phase: shared, final.
pub mod abi;
pub mod error;

// svc-pam: the library and the conversation.
pub mod conversation;
pub mod library;

pub use hypertk_core::Subscription;
pub use hypertk_dbus::Secret;

pub use conversation::{
    Conversation, Credentials, Event, Failure, Message, MessageStyle, Outcome, Request, Stage,
    State,
};
pub use error::Error;
pub use library::Library;
