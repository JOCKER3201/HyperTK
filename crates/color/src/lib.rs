//! HyperTK, no upstream counterpart: crate root of `hypertk-color`.
//!
//! A port of Material Color Utilities (Apache-2.0; primary reference: the
//! TypeScript tree, `typescript/` of the local checkout, package version
//! 0.4.0): HCT, CAM16, blending, contrast, quantizers, score, temperature,
//! tonal palettes and the dynamic colour schemes with the 2021, 2025 and 2026
//! colour specs. On top of it, [`theme`] has what the shell needs to replace
//! matugen: source colours from an image's pixels and a scheme's roles as a
//! table. The public interface is fixed in `docs/api/hypertk-color.md`.
//!
//! Colours are ARGB `u32` (`0xaaRRGGBB`), as upstream's `number`/`int`.
//! Everything is plain data and pure functions: `Send + Sync`, no I/O.

#![forbid(unsafe_code)]

pub mod blend;
pub mod contrast;
pub mod dislike;
pub mod dynamiccolor;
pub mod hct;
pub mod palettes;
pub mod quantize;
pub mod scheme;
pub mod score;
pub mod temperature;
pub mod theme;
pub mod utils;

pub use dynamiccolor::{
    ColorSpec, ContrastCurve, DeltaConstraint, DynamicColor, DynamicScheme, DynamicSchemeOptions,
    MaterialDynamicColors, OnContainerTones, Platform, Role, SpecVersion, ToneDeltaPair,
    TonePolarity, Variant,
};
pub use hct::{Cam16, Hct, HctSolver, ViewingConditions};
pub use palettes::{CorePalette, CorePalettes, TonalPalette};
pub use score::ScoreOptions;
pub use theme::{
    RoleColors, extraction_size, role_table, role_table_with, scheme_for, scheme_for_with,
    source_colors_from_rgba,
};
