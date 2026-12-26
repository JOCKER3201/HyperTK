//! HyperTK, no upstream counterpart: DRM fourcc codes, modifiers and their
//! Vulkan formats (values from `include/uapi/drm/drm_fourcc.h`, MIT; the
//! table follows Mesa's `wsi_common_wayland.c` / `vk_drm_syncobj` users).

use ash::vk;

/// `DRM_FORMAT_MOD_LINEAR`.
pub const DRM_FORMAT_MOD_LINEAR: u64 = 0;
/// `DRM_FORMAT_MOD_INVALID` (implicit modifier).
pub const DRM_FORMAT_MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;

/// `fourcc_code(a, b, c, d)`.
pub const fn fourcc_code(a: u8, b: u8, c: u8, d: u8) -> u32 {
    (a as u32) | ((b as u32) << 8) | ((c as u32) << 16) | ((d as u32) << 24)
}

/// DRM fourcc codes used by HyperTK.
pub mod fourcc {
    use super::fourcc_code;
    /// `DRM_FORMAT_ARGB8888` (`wl_shm` format 0).
    pub const ARGB8888: u32 = fourcc_code(b'A', b'R', b'2', b'4');
    /// `DRM_FORMAT_XRGB8888` (`wl_shm` format 1).
    pub const XRGB8888: u32 = fourcc_code(b'X', b'R', b'2', b'4');
    /// `DRM_FORMAT_ABGR8888`.
    pub const ABGR8888: u32 = fourcc_code(b'A', b'B', b'2', b'4');
    /// `DRM_FORMAT_XBGR8888`.
    pub const XBGR8888: u32 = fourcc_code(b'X', b'B', b'2', b'4');
    /// `DRM_FORMAT_ARGB2101010`.
    pub const ARGB2101010: u32 = fourcc_code(b'A', b'R', b'3', b'0');
    /// `DRM_FORMAT_XRGB2101010`.
    pub const XRGB2101010: u32 = fourcc_code(b'X', b'R', b'3', b'0');
    /// `DRM_FORMAT_ABGR2101010`.
    pub const ABGR2101010: u32 = fourcc_code(b'A', b'B', b'3', b'0');
    /// `DRM_FORMAT_XBGR2101010`.
    pub const XBGR2101010: u32 = fourcc_code(b'X', b'B', b'3', b'0');
    /// `DRM_FORMAT_ABGR16161616F`.
    pub const ABGR16161616F: u32 = fourcc_code(b'A', b'B', b'4', b'H');
    /// `DRM_FORMAT_XBGR16161616F`.
    pub const XBGR16161616F: u32 = fourcc_code(b'X', b'B', b'4', b'H');
}

/// How a DRM format maps to Vulkan.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FormatInfo {
    /// The DRM fourcc.
    pub fourcc: u32,
    /// The Vulkan format with the same memory layout (`UNORM`, never `SRGB`:
    /// interface rendering blends in encoded space).
    pub vk_format: vk::Format,
    /// Whether the alpha channel is used (A versus X formats).
    pub has_alpha: bool,
    /// The opaque twin (`ARGB8888` → `XRGB8888`), or the format itself.
    pub opaque: u32,
    /// Bytes per pixel.
    pub bytes_per_pixel: u32,
}

/// Shorthand for a table row.
const fn row(
    fourcc: u32,
    vk_format: vk::Format,
    has_alpha: bool,
    opaque: u32,
    bytes_per_pixel: u32,
) -> FormatInfo {
    FormatInfo {
        fourcc,
        vk_format,
        has_alpha,
        opaque,
        bytes_per_pixel,
    }
}

/// The table (Mesa's `wl_drm_format_for_vk_format`, little-endian rows,
/// `UNORM` only): 8-bit formats first, alpha before opaque.
static FORMATS: [FormatInfo; 10] = [
    row(
        fourcc::ARGB8888,
        vk::Format::B8G8R8A8_UNORM,
        true,
        fourcc::XRGB8888,
        4,
    ),
    row(
        fourcc::XRGB8888,
        vk::Format::B8G8R8A8_UNORM,
        false,
        fourcc::XRGB8888,
        4,
    ),
    row(
        fourcc::ABGR8888,
        vk::Format::R8G8B8A8_UNORM,
        true,
        fourcc::XBGR8888,
        4,
    ),
    row(
        fourcc::XBGR8888,
        vk::Format::R8G8B8A8_UNORM,
        false,
        fourcc::XBGR8888,
        4,
    ),
    row(
        fourcc::ARGB2101010,
        vk::Format::A2R10G10B10_UNORM_PACK32,
        true,
        fourcc::XRGB2101010,
        4,
    ),
    row(
        fourcc::XRGB2101010,
        vk::Format::A2R10G10B10_UNORM_PACK32,
        false,
        fourcc::XRGB2101010,
        4,
    ),
    row(
        fourcc::ABGR2101010,
        vk::Format::A2B10G10R10_UNORM_PACK32,
        true,
        fourcc::XBGR2101010,
        4,
    ),
    row(
        fourcc::XBGR2101010,
        vk::Format::A2B10G10R10_UNORM_PACK32,
        false,
        fourcc::XBGR2101010,
        4,
    ),
    row(
        fourcc::ABGR16161616F,
        vk::Format::R16G16B16A16_SFLOAT,
        true,
        fourcc::XBGR16161616F,
        8,
    ),
    row(
        fourcc::XBGR16161616F,
        vk::Format::R16G16B16A16_SFLOAT,
        false,
        fourcc::XBGR16161616F,
        8,
    ),
];

/// The table entry of a fourcc; `None` for formats HyperTK does not render.
pub fn format_info(fourcc: u32) -> Option<FormatInfo> {
    FORMATS.iter().find(|f| f.fourcc == fourcc).copied()
}

/// Every format of the table, preferred first for 8-bit surfaces.
pub fn formats() -> &'static [FormatInfo] {
    &FORMATS
}

/// The alpha fourcc of a Vulkan format (the first row with it), for images
/// that do not name their fourcc.
pub fn fourcc_for_vk_format(format: vk::Format) -> Option<u32> {
    FORMATS
        .iter()
        .find(|f| f.vk_format == format && f.has_alpha)
        .map(|f| f.fourcc)
}

/// The `wl_shm` format code of a fourcc (0 and 1 for ARGB8888 and
/// XRGB8888, the fourcc otherwise).
pub fn shm_format(fourcc: u32) -> u32 {
    match fourcc {
        fourcc::ARGB8888 => 0,
        fourcc::XRGB8888 => 1,
        other => other,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn fourcc_values_match_drm_fourcc_h() {
        // drm_fourcc.h: DRM_FORMAT_ARGB8888 = fourcc_code('A', 'R', '2', '4').
        assert_eq!(fourcc::ARGB8888, 0x3432_5241);
        assert_eq!(fourcc::XRGB8888, 0x3432_5258);
        assert_eq!(fourcc::ABGR16161616F, 0x4834_4241);
    }

    #[test]
    fn table_round_trips() {
        for info in formats() {
            assert_eq!(format_info(info.fourcc), Some(*info));
            let opaque = format_info(info.opaque).expect("opaque twin in the table");
            assert!(!opaque.has_alpha);
            assert_eq!(opaque.vk_format, info.vk_format);
            assert_eq!(opaque.bytes_per_pixel, info.bytes_per_pixel);
            let alpha = fourcc_for_vk_format(info.vk_format).expect("alpha row");
            assert_eq!(format_info(alpha).unwrap().opaque, info.opaque);
        }
        assert_eq!(format_info(fourcc_code(b'N', b'V', b'1', b'2')), None);
        assert_eq!(shm_format(fourcc::ARGB8888), 0);
        assert_eq!(shm_format(fourcc::XRGB8888), 1);
        assert_eq!(shm_format(fourcc::ABGR8888), fourcc::ABGR8888);
    }
}
