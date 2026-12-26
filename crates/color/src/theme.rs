//! HyperTK, no upstream counterpart: what the shell needs instead of matugen.
//!
//! `source_colors_from_rgba` follows upstream's
//! `typescript/utils/image_utils.ts` (`sourceColorFromImageBytes`: opaque
//! pixels only, Celebi to 128 colours, then `score`), returning the whole
//! ranking; `extraction_size` restates `calculateOptimalSize` of AOSP's
//! `frameworks/base/core/java/android/app/WallpaperColors.java`
//! (Apache-2.0): the image is reduced to an area of
//! at most 112 x 112 pixels before extraction.
//!
//! PORT: the area of `calculateOptimalSize` is computed in 64 bits (Java's
//! `int` product wraps for images beyond about 46000 x 46000 pixels); the
//! `cmf` variant only exists in the 2026 spec, so the functions here use that
//! spec for it whatever spec is asked for.

use crate::dynamiccolor::{DynamicScheme, OnContainerTones, Platform, Role, SpecVersion, Variant};
use crate::hct::Hct;
use crate::quantize::QuantizerCelebi;
use crate::score::{ScoreOptions, score};
use crate::utils::color::argb_from_rgb;

/// `MAX_BITMAP_SIZE` of AOSP's `WallpaperColors`.
pub const MAX_BITMAP_SIZE: u32 = 112;
/// `MAX_WALLPAPER_EXTRACTION_AREA` of AOSP's `WallpaperColors`.
pub const MAX_WALLPAPER_EXTRACTION_AREA: u32 = MAX_BITMAP_SIZE * MAX_BITMAP_SIZE;

/// The size an image of `width` x `height` is reduced to before extraction
/// (AOSP `calculateOptimalSize`: scale `sqrt(area_max / area)` when larger,
/// truncated, at least 1).
pub fn extraction_size(width: u32, height: u32) -> (u32, u32) {
    let requested_area = u64::from(width) * u64::from(height);
    let mut scale = 1.0f64;
    if requested_area > u64::from(MAX_WALLPAPER_EXTRACTION_AREA) {
        scale = (f64::from(MAX_WALLPAPER_EXTRACTION_AREA) / requested_area as f64).sqrt();
    }
    let new_width = (f64::from(width) * scale) as u32;
    let new_height = (f64::from(height) * scale) as u32;
    // Dealing with edge cases of the image being too wide or too tall: width
    // or height would end up being 0, in this case it is set to 1.
    (new_width.max(1), new_height.max(1))
}

/// Source colour candidates of an image, best first (never empty): `rgba`
/// is straight (not premultiplied) RGBA8, 4 bytes per pixel; pixels with
/// alpha below 255 are skipped. `options` as [`crate::score::score`]'s.
pub fn source_colors_from_rgba(rgba: &[u8], options: ScoreOptions) -> Vec<u32> {
    let mut pixels: Vec<u32> = Vec::with_capacity(rgba.len() / 4);
    for pixel in rgba.as_chunks::<4>().0 {
        let (r, g, b, a) = (pixel[0], pixel[1], pixel[2], pixel[3]);
        if a < 255 {
            continue;
        }
        pixels.push(argb_from_rgb(r, g, b));
    }

    // Convert pixels to Material colours.
    let result = QuantizerCelebi::quantize(&pixels, 128);
    score(&result, options)
}

/// The spec a variant is built with: `cmf` only exists in the 2026 spec.
fn effective_spec(variant: Variant, spec_version: SpecVersion) -> SpecVersion {
    if variant == Variant::Cmf {
        SpecVersion::Spec2026
    } else {
        spec_version
    }
}

/// A dynamic scheme of a variant from one source colour.
pub fn scheme_for(
    source: u32,
    variant: Variant,
    is_dark: bool,
    contrast_level: f64,
    spec_version: SpecVersion,
) -> DynamicScheme {
    scheme_for_with(
        source,
        variant,
        is_dark,
        contrast_level,
        spec_version,
        OnContainerTones::Mcu,
    )
}

/// [`scheme_for`] with the light `on_*_container` tones of the 2021 spec
/// chosen ([`OnContainerTones::Original2021`] gives Material 3's baseline,
/// as matugen produced it).
pub fn scheme_for_with(
    source: u32,
    variant: Variant,
    is_dark: bool,
    contrast_level: f64,
    spec_version: SpecVersion,
    on_container_tones: OnContainerTones,
) -> DynamicScheme {
    let mut scheme = crate::scheme::from_variant(
        variant,
        vec![Hct::from_int(source)],
        is_dark,
        contrast_level,
        effective_spec(variant, spec_version),
        Platform::Phone,
    );
    // Only role tones read it; the palettes do not depend on it.
    scheme.on_container_tones = on_container_tones;
    scheme
}

/// A role's colour in the dark and in the light scheme.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RoleColors {
    pub role: Role,
    pub dark: u32,
    pub light: u32,
}

/// Every role the spec has (in [`Role::ALL`]'s order) for one source colour,
/// dark and light: the table the shell's theme reads (`[dark, light]` per
/// role, as the QML shell's `Core/js/baseline.js`).
pub fn role_table(
    source: u32,
    variant: Variant,
    contrast_level: f64,
    spec_version: SpecVersion,
) -> Vec<RoleColors> {
    role_table_with(
        source,
        variant,
        contrast_level,
        spec_version,
        OnContainerTones::Mcu,
    )
}

/// [`role_table`] with the light `on_*_container` tones of the 2021 spec
/// chosen: with [`OnContainerTones::Original2021`] the baseline seed
/// (`0xff6750a4`, tonal spot, contrast 0, 2021 spec) gives exactly the QML
/// shell's `Core/js/baseline.js` (Material 3's baseline as matugen
/// produced it).
pub fn role_table_with(
    source: u32,
    variant: Variant,
    contrast_level: f64,
    spec_version: SpecVersion,
    on_container_tones: OnContainerTones,
) -> Vec<RoleColors> {
    let scheme = |is_dark| {
        scheme_for_with(
            source,
            variant,
            is_dark,
            contrast_level,
            spec_version,
            on_container_tones,
        )
    };
    let dark = scheme(true);
    let light = scheme(false);
    Role::ALL
        .into_iter()
        .filter_map(|role| {
            Some(RoleColors {
                role,
                dark: dark.role(role)?,
                light: light.role(role)?,
            })
        })
        .collect()
}
