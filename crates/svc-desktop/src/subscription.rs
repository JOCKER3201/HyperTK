//! HyperTK, no upstream counterpart: the subscription pattern of the
//! service crates, which lives in `hypertk-core` (the same type as
//! `hypertk-svc-hyprland`'s and `hypertk-image`'s); re-exported so that this crate's
//! path `subscription::Subscription` keeps working.

pub use hypertk_core::Subscription;
