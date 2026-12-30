//! Conversions of [`crate::value::Value`] to and from other crates' value
//! types, one file per optional feature. HyperTK, no upstream counterpart.

#[cfg(feature = "edit")]
mod edit;
#[cfg(feature = "gvariant")]
mod gvariant;
