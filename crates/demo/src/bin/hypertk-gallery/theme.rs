//! HyperTK, no upstream counterpart: the gallery's colours, a Material 3
//! scheme generated from an image's pixels with `hypertk-color`.
//!
//! The image is decoded by `hypertk-image` at AOSP's extraction size
//! (`WallpaperColors.calculateOptimalSize`), its opaque pixels are
//! quantised and scored (`source_colors_from_rgba`), and the best source
//! colour gives a dark tonal-spot scheme (Material Color Utilities' 2021
//! spec, contrast 0), as the QML shell's `matugen image` run did.

use hypertk::core::geom::Color;
use hypertk::image;
use hypertk_color::{Role, ScoreOptions, SpecVersion, Variant, scheme_for};

/// The built-in seed image: a 64×64 PNG of `#6750A4` (Material 3's
/// baseline seed) inside an 8-pixel grey (`#7F7F7F`) frame, which the
/// scoring drops for its missing chroma.
pub const DEFAULT_SEED: &[u8] = include_bytes!("../../../assets/seed.png");

/// The roles the gallery draws with (ARGB, opaque).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Palette {
    /// The source colour picked from the image.
    pub source: u32,
    pub background: u32,
    pub on_surface: u32,
    pub on_surface_variant: u32,
    pub surface_container_low: u32,
    pub surface_container: u32,
    pub surface_container_high: u32,
    pub surface_container_highest: u32,
    pub primary: u32,
    pub on_primary: u32,
    pub primary_container: u32,
    pub on_primary_container: u32,
    pub secondary: u32,
    pub secondary_container: u32,
    pub on_secondary_container: u32,
    pub tertiary: u32,
    pub outline: u32,
}

impl Palette {
    /// The scheme of `bytes` (an encoded image).
    pub fn from_image(bytes: &[u8]) -> Result<Palette, String> {
        let (width, height) = image::image_size(bytes).map_err(|e| e.to_string())?;
        let size = hypertk_color::extraction_size(width, height);
        let pixmap = image::decode(bytes, Some(size), 1).map_err(|e| e.to_string())?;
        let rgba = pixmap.to_straight_rgba();
        let source = hypertk_color::source_colors_from_rgba(&rgba, ScoreOptions::default())
            .first()
            .copied()
            .ok_or("no source colour")?;
        Ok(Palette::from_source(source))
    }

    /// The dark tonal-spot scheme of `source`.
    pub fn from_source(source: u32) -> Palette {
        let scheme = scheme_for(source, Variant::TonalSpot, true, 0.0, SpecVersion::Spec2021);
        let role = |role: Role| scheme.role(role).unwrap_or(0xff00_0000);
        Palette {
            source,
            background: role(Role::Background),
            on_surface: role(Role::OnSurface),
            on_surface_variant: role(Role::OnSurfaceVariant),
            surface_container_low: role(Role::SurfaceContainerLow),
            surface_container: role(Role::SurfaceContainer),
            surface_container_high: role(Role::SurfaceContainerHigh),
            surface_container_highest: role(Role::SurfaceContainerHighest),
            primary: role(Role::Primary),
            on_primary: role(Role::OnPrimary),
            primary_container: role(Role::PrimaryContainer),
            on_primary_container: role(Role::OnPrimaryContainer),
            secondary: role(Role::Secondary),
            secondary_container: role(Role::SecondaryContainer),
            on_secondary_container: role(Role::OnSecondaryContainer),
            tertiary: role(Role::Tertiary),
            outline: role(Role::Outline),
        }
    }

    /// The roles as `name #rrggbb` pairs, for the log.
    pub fn describe(&self) -> String {
        [
            ("source", self.source),
            ("background", self.background),
            ("surfaceContainer", self.surface_container),
            ("primary", self.primary),
            ("primaryContainer", self.primary_container),
            ("secondary", self.secondary),
            ("tertiary", self.tertiary),
            ("onSurface", self.on_surface),
        ]
        .iter()
        .map(|(name, argb)| format!("{name} {}", hex(*argb)))
        .collect::<Vec<_>>()
        .join(", ")
    }
}

/// `#rrggbb` of an ARGB colour.
pub fn hex(argb: u32) -> String {
    format!("#{:06x}", argb & 0x00ff_ffff)
}

/// An opaque toolkit colour of an ARGB colour.
pub fn color(argb: u32) -> Color {
    Color::from_rgba8((argb >> 16) as u8, (argb >> 8) as u8, argb as u8, 255)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Material 3's baseline scheme (tonal spot of `#6750A4`), dark: the
    /// values the QML shell's `Core/js/baseline.js` lists.
    #[test]
    fn the_default_seed_gives_the_material_baseline() {
        let palette = Palette::from_image(DEFAULT_SEED).expect("the seed decodes");
        assert_eq!(hex(palette.source), "#6750a4");
        let expected = [
            (palette.background, "#141218"),
            (palette.on_surface, "#e6e0e9"),
            (palette.on_surface_variant, "#cac4cf"),
            (palette.surface_container_low, "#1d1b20"),
            (palette.surface_container, "#211f24"),
            (palette.surface_container_high, "#2b292f"),
            (palette.surface_container_highest, "#36343a"),
            (palette.primary, "#cfbdfe"),
            (palette.on_primary, "#36275d"),
            (palette.primary_container, "#4d3d75"),
            (palette.on_primary_container, "#e9ddff"),
            (palette.secondary, "#cbc2db"),
            (palette.secondary_container, "#4a4458"),
            (palette.on_secondary_container, "#e8def8"),
            (palette.tertiary, "#efb8c8"),
            (palette.outline, "#948f99"),
        ];
        for (got, want) in expected {
            assert_eq!(hex(got), want);
        }
    }

    #[test]
    fn colours_convert() {
        assert_eq!(color(0xff6750a4), Color::from_rgba8(0x67, 0x50, 0xa4, 255));
        assert_eq!(hex(0xff0000ff), "#0000ff");
    }
}
