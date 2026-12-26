//! HyperTK, no upstream counterpart: the raster and vector decoders behind
//! [`crate::decode_with`] (PNG through `png`, JPEG through `zune-jpeg` with
//! the EXIF orientation, WebP through `image-webp`, SVG through `resvg`).

use std::io::Cursor;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::path::Path;

use resvg::{tiny_skia, usvg};

use crate::format::{ImageFormat, detect_format};
use crate::scale::{fit_size, fit_size_f64, resize};
use crate::{DecodeOptions, ImageError, Pixmap};

/// The widest or tallest image decoded.
pub(crate) const MAX_SIDE: u32 = 16384;
/// The most bytes of decoded RGBA output.
pub(crate) const MAX_BYTES: u64 = 256 << 20;

/// `Format("too large")` for sizes beyond the limits, `Format("empty
/// image")` for a zero side.
pub(crate) fn check_size(width: u32, height: u32) -> Result<(), ImageError> {
    if width == 0 || height == 0 {
        return Err(ImageError::Format("empty image".into()));
    }
    if width > MAX_SIDE || height > MAX_SIDE || u64::from(width) * u64::from(height) * 4 > MAX_BYTES
    {
        return Err(ImageError::Format("too large".into()));
    }
    Ok(())
}

fn format_error(what: &str, error: impl std::fmt::Display) -> ImageError {
    ImageError::Format(format!("{what}: {error}"))
}

/// Runs a third-party decoder, turning a panic on bad input into a format
/// error (no input may panic this crate).
fn guarded<T>(what: &str, decode: impl FnOnce() -> Result<T, ImageError>) -> Result<T, ImageError> {
    match catch_unwind(AssertUnwindSafe(decode)) {
        Ok(result) => result,
        Err(_) => Err(ImageError::Format(format!("{what}: corrupt data"))),
    }
}

/// The whole of `decode_with`.
pub(crate) fn decode_with(bytes: &[u8], options: &DecodeOptions<'_>) -> Result<Pixmap, ImageError> {
    let format =
        detect_format(bytes).ok_or_else(|| ImageError::Format("unknown image format".into()))?;
    let scale = options.scale.max(1);
    let pixmap = match format {
        ImageFormat::Png => guarded("PNG", || decode_png(bytes))?,
        ImageFormat::Jpeg => guarded("JPEG", || decode_jpeg(bytes))?,
        ImageFormat::WebP => guarded("WebP", || decode_webp(bytes))?,
        ImageFormat::Xpm => guarded("XPM", || crate::xpm::decode(bytes))?,
        ImageFormat::Svg | ImageFormat::Svgz => {
            return guarded("SVG", || {
                decode_svg(bytes, options.size, scale, options.resources_dir)
            });
        }
    };
    fit_raster(pixmap, options.size)
}

/// Resamples a raster image to fit `size` when that changes its size.
fn fit_raster(pixmap: Pixmap, size: Option<(u32, u32)>) -> Result<Pixmap, ImageError> {
    let Some(bounds) = size else {
        return Ok(pixmap);
    };
    let (width, height) = fit_size((pixmap.width, pixmap.height), bounds);
    if (width, height) == (pixmap.width, pixmap.height) {
        return Ok(pixmap);
    }
    check_size(width, height)?;
    Ok(resize(&pixmap, width, height))
}

/// The header size of `image_size`.
pub(crate) fn image_size(bytes: &[u8]) -> Result<(u32, u32), ImageError> {
    let format =
        detect_format(bytes).ok_or_else(|| ImageError::Format("unknown image format".into()))?;
    match format {
        ImageFormat::Png => guarded("PNG", || {
            let mut decoder = png::Decoder::new(Cursor::new(bytes));
            decoder.set_ignore_text_chunk(true);
            decoder.set_ignore_iccp_chunk(true);
            let info = decoder
                .read_header_info()
                .map_err(|e| format_error("PNG", e))?;
            Ok((info.width, info.height))
        }),
        ImageFormat::Jpeg => guarded("JPEG", || {
            let mut decoder = jpeg_decoder(bytes);
            decoder
                .decode_headers()
                .map_err(|e| format_error("JPEG", e))?;
            let (width, height) = jpeg_dimensions(&decoder)?;
            let orientation = decoder.exif().map_or(1, |exif| exif_orientation(exif));
            Ok(if orientation >= 5 {
                (height, width)
            } else {
                (width, height)
            })
        }),
        ImageFormat::WebP => guarded("WebP", || {
            let decoder = image_webp::WebPDecoder::new(Cursor::new(bytes))
                .map_err(|e| format_error("WebP", e))?;
            Ok(decoder.dimensions())
        }),
        ImageFormat::Xpm => guarded("XPM", || crate::xpm::size(bytes)),
        ImageFormat::Svg | ImageFormat::Svgz => guarded("SVG", || {
            let tree = parse_svg(bytes, None)?;
            let size = tree.size();
            Ok((
                (size.width().ceil() as u32).max(1),
                (size.height().ceil() as u32).max(1),
            ))
        }),
    }
}

// ---------------------------------------------------------------- PNG ---

fn decode_png(bytes: &[u8]) -> Result<Pixmap, ImageError> {
    let mut decoder = png::Decoder::new(Cursor::new(bytes));
    decoder.set_transformations(png::Transformations::EXPAND | png::Transformations::STRIP_16);
    decoder.set_ignore_text_chunk(true);
    decoder.set_ignore_iccp_chunk(true);
    let header = decoder
        .read_header_info()
        .map_err(|e| format_error("PNG", e))?;
    check_size(header.width, header.height)?;
    let mut reader = decoder.read_info().map_err(|e| format_error("PNG", e))?;
    let len = reader
        .output_buffer_size()
        .ok_or_else(|| ImageError::Format("too large".into()))?;
    let mut buffer = vec![0u8; len];
    let info = reader
        .next_frame(&mut buffer)
        .map_err(|e| format_error("PNG", e))?;
    if info.bit_depth != png::BitDepth::Eight {
        return Err(ImageError::Format(format!(
            "PNG: unexpected output depth {:?}",
            info.bit_depth
        )));
    }
    let channels = match info.color_type {
        png::ColorType::Grayscale => 1,
        png::ColorType::GrayscaleAlpha => 2,
        png::ColorType::Rgb => 3,
        png::ColorType::Rgba => 4,
        png::ColorType::Indexed => {
            return Err(ImageError::Format("PNG: palette not expanded".into()));
        }
    };
    let (width, height) = (info.width as usize, info.height as usize);
    if info.line_size < width * channels || buffer.len() < info.line_size * height {
        return Err(ImageError::Format("PNG: short frame".into()));
    }
    let mut data = Vec::with_capacity(width * height * 4);
    for row in buffer.chunks(info.line_size).take(height) {
        for pixel in row[..width * channels].chunks_exact(channels) {
            let rgba = match channels {
                1 => [pixel[0], pixel[0], pixel[0], 255],
                2 => [pixel[0], pixel[0], pixel[0], pixel[1]],
                3 => [pixel[0], pixel[1], pixel[2], 255],
                _ => [pixel[0], pixel[1], pixel[2], pixel[3]],
            };
            data.extend_from_slice(&rgba);
        }
    }
    Ok(Pixmap::from_straight_rgba(info.width, info.height, data))
}

// --------------------------------------------------------------- JPEG ---

fn jpeg_decoder(
    bytes: &[u8],
) -> zune_jpeg::JpegDecoder<zune_jpeg::zune_core::bytestream::ZCursor<&[u8]>> {
    use zune_jpeg::zune_core::colorspace::ColorSpace;
    use zune_jpeg::zune_core::options::DecoderOptions;
    let options = DecoderOptions::default()
        .jpeg_set_out_colorspace(ColorSpace::RGB)
        .set_max_width(MAX_SIDE as usize)
        .set_max_height(MAX_SIDE as usize);
    zune_jpeg::JpegDecoder::new_with_options(
        zune_jpeg::zune_core::bytestream::ZCursor::new(bytes),
        options,
    )
}

fn jpeg_dimensions<T>(decoder: &zune_jpeg::JpegDecoder<T>) -> Result<(u32, u32), ImageError>
where
    T: zune_jpeg::zune_core::bytestream::ZByteReaderTrait,
{
    let (width, height) = decoder
        .dimensions()
        .ok_or_else(|| ImageError::Format("JPEG: no frame header".into()))?;
    let width = u32::try_from(width).map_err(|_| ImageError::Format("too large".into()))?;
    let height = u32::try_from(height).map_err(|_| ImageError::Format("too large".into()))?;
    Ok((width, height))
}

fn decode_jpeg(bytes: &[u8]) -> Result<Pixmap, ImageError> {
    let mut decoder = jpeg_decoder(bytes);
    decoder
        .decode_headers()
        .map_err(|e| format_error("JPEG", e))?;
    let (width, height) = jpeg_dimensions(&decoder)?;
    check_size(width, height)?;
    let orientation = decoder.exif().map_or(1, |exif| exif_orientation(exif));
    let pixels = decoder.decode().map_err(|e| format_error("JPEG", e))?;
    let count = width as usize * height as usize;
    let mut data = Vec::with_capacity(count * 4);
    if pixels.len() == count * 3 {
        for p in pixels.as_chunks::<3>().0 {
            data.extend_from_slice(&[p[0], p[1], p[2], 255]);
        }
    } else if pixels.len() == count {
        for &v in &pixels {
            data.extend_from_slice(&[v, v, v, 255]);
        }
    } else if pixels.len() == count * 4 {
        for p in pixels.as_chunks::<4>().0 {
            data.extend_from_slice(&[p[0], p[1], p[2], 255]);
        }
    } else {
        return Err(ImageError::Format("JPEG: unexpected output size".into()));
    }
    let pixmap = Pixmap {
        width,
        height,
        data,
    };
    Ok(orient(&pixmap, orientation))
}

/// The EXIF orientation (TIFF tag 0x0112 in IFD0) of an APP1 block, with
/// or without its `Exif\0\0` prefix; 1 when missing or out of range.
pub(crate) fn exif_orientation(exif: &[u8]) -> u16 {
    let tiff = exif.strip_prefix(b"Exif\0\0").unwrap_or(exif);
    read_orientation(tiff)
        .filter(|v| (1..=8).contains(v))
        .unwrap_or(1)
}

fn read_orientation(tiff: &[u8]) -> Option<u16> {
    let big_endian = match tiff.get(0..4)? {
        [b'I', b'I', 42, 0] => false,
        [b'M', b'M', 0, 42] => true,
        _ => return None,
    };
    let u16_at = |offset: usize| -> Option<u16> {
        let bytes: [u8; 2] = tiff.get(offset..offset + 2)?.try_into().ok()?;
        Some(if big_endian {
            u16::from_be_bytes(bytes)
        } else {
            u16::from_le_bytes(bytes)
        })
    };
    let u32_at = |offset: usize| -> Option<u32> {
        let bytes: [u8; 4] = tiff.get(offset..offset + 4)?.try_into().ok()?;
        Some(if big_endian {
            u32::from_be_bytes(bytes)
        } else {
            u32::from_le_bytes(bytes)
        })
    };
    let ifd = u32_at(4)? as usize;
    let entries = u16_at(ifd)? as usize;
    for index in 0..entries {
        let entry = ifd.checked_add(2 + index * 12)?;
        if u16_at(entry)? == 0x0112 {
            // Type SHORT (3), count 1: the value sits in the first two bytes
            // of the value field.
            if u16_at(entry + 2)? != 3 {
                return None;
            }
            return u16_at(entry + 8);
        }
    }
    None
}

/// The pixmap transformed for display by an EXIF orientation (TIFF 6.0 /
/// EXIF 2.32): 2 mirror horizontally, 3 rotate 180, 4 mirror vertically,
/// 5 transpose, 6 rotate 90 clockwise, 7 transverse, 8 rotate 90
/// counter-clockwise; anything else as is.
pub(crate) fn orient(pixmap: &Pixmap, orientation: u16) -> Pixmap {
    if !(2..=8).contains(&orientation) {
        return pixmap.clone();
    }
    let (w, h) = (pixmap.width as usize, pixmap.height as usize);
    let (dw, dh) = if orientation >= 5 { (h, w) } else { (w, h) };
    let mut data = vec![0u8; w * h * 4];
    for y in 0..dh {
        for x in 0..dw {
            let (sx, sy) = match orientation {
                2 => (w - 1 - x, y),
                3 => (w - 1 - x, h - 1 - y),
                4 => (x, h - 1 - y),
                5 => (y, x),
                6 => (y, h - 1 - x),
                7 => (w - 1 - y, h - 1 - x),
                _ => (w - 1 - y, x),
            };
            let s = (sy * w + sx) * 4;
            let d = (y * dw + x) * 4;
            data[d..d + 4].copy_from_slice(&pixmap.data[s..s + 4]);
        }
    }
    Pixmap {
        width: dw as u32,
        height: dh as u32,
        data,
    }
}

// --------------------------------------------------------------- WebP ---

fn decode_webp(bytes: &[u8]) -> Result<Pixmap, ImageError> {
    let mut decoder =
        image_webp::WebPDecoder::new(Cursor::new(bytes)).map_err(|e| format_error("WebP", e))?;
    let (width, height) = decoder.dimensions();
    check_size(width, height)?;
    decoder.set_memory_limit(MAX_BYTES as usize);
    let len = decoder
        .output_buffer_size()
        .ok_or_else(|| ImageError::Format("too large".into()))?;
    let mut buffer = vec![0u8; len];
    decoder
        .read_image(&mut buffer)
        .map_err(|e| format_error("WebP", e))?;
    let data = if decoder.has_alpha() {
        buffer
    } else {
        let mut data = Vec::with_capacity(width as usize * height as usize * 4);
        for p in buffer.as_chunks::<3>().0 {
            data.extend_from_slice(&[p[0], p[1], p[2], 255]);
        }
        data
    };
    Ok(Pixmap::from_straight_rgba(width, height, data))
}

// ---------------------------------------------------------------- SVG ---

/// The most bytes an SVGZ document (or an SVGZ image it references)
/// decompresses to.
pub(crate) const MAX_SVG_BYTES: usize = 64 << 20;

/// Whether bytes start with the gzip magic.
fn is_gzip(bytes: &[u8]) -> bool {
    bytes.starts_with(&[0x1F, 0x8B])
}

/// SVGZ decompressed with [`MAX_SVG_BYTES`] as the limit (`usvg` would read
/// a decompression bomb to its end).
fn gunzip_svg(bytes: &[u8]) -> Result<Vec<u8>, ImageError> {
    crate::inflate::gunzip(bytes, MAX_SVG_BYTES).map_err(|error| match error {
        crate::inflate::InflateError::TooLarge => ImageError::Format("too large".into()),
        corrupt => format_error("SVG", corrupt),
    })
}

/// Parses an SVG or SVGZ document with an empty font database (text is not
/// rendered) and relative references resolved against `resources_dir`
/// only. Compressed data, of the document and of the SVG images it embeds
/// or references, is decompressed here with a limit before `usvg` sees it.
fn parse_svg(bytes: &[u8], resources_dir: Option<&Path>) -> Result<usvg::Tree, ImageError> {
    let options = usvg::Options {
        resources_dir: resources_dir.map(Path::to_path_buf),
        ..usvg::Options::default()
    };
    let default_data = std::sync::Arc::new(usvg::ImageHrefResolver::default_data_resolver());
    let data_for_strings = default_data.clone();
    let resolve_data: usvg::ImageHrefDataResolverFn<'_> =
        Box::new(move |mime, data, options, resolvers| {
            if !is_gzip(&data) {
                return default_data(mime, data, options, resolvers);
            }
            match gunzip_svg(&data) {
                Ok(plain) => default_data(mime, std::sync::Arc::new(plain), options, resolvers),
                Err(error) => {
                    log::debug!("embedded SVGZ image: {error}");
                    None
                }
            }
        });
    let default_string = usvg::ImageHrefResolver::default_string_resolver();
    let resolve_string: usvg::ImageHrefStringResolverFn<'_> =
        Box::new(move |href, options, resolvers| {
            if options.resources_dir.is_none() && !Path::new(href).is_absolute() {
                log::debug!("relative SVG reference {href:?} without a resources directory");
                return None;
            }
            let path = options.get_abs_path(Path::new(href));
            let compressed = std::fs::File::open(&path).ok().and_then(|mut file| {
                let mut magic = [0u8; 2];
                std::io::Read::read_exact(&mut file, &mut magic).ok()?;
                is_gzip(&magic).then_some(())
            });
            if compressed.is_none() {
                return default_string(href, options, resolvers);
            }
            let plain = std::fs::read(&path)
                .map_err(ImageError::from)
                .and_then(|bytes| gunzip_svg(&bytes));
            match plain {
                Ok(plain) => data_for_strings(
                    "image/svg+xml",
                    std::sync::Arc::new(plain),
                    options,
                    resolvers,
                ),
                Err(error) => {
                    log::debug!("referenced SVGZ image {href:?}: {error}");
                    None
                }
            }
        });
    let resolvers = usvg::Resolvers {
        image_href: usvg::ImageHrefResolver {
            resolve_data,
            resolve_string,
        },
    };
    let plain;
    let bytes = if is_gzip(bytes) {
        plain = gunzip_svg(bytes)?;
        &plain[..]
    } else {
        bytes
    };
    usvg::Tree::from_data(bytes, &options, &resolvers).map_err(|e| format_error("SVG", e))
}

fn decode_svg(
    bytes: &[u8],
    size: Option<(u32, u32)>,
    scale: u32,
    resources_dir: Option<&Path>,
) -> Result<Pixmap, ImageError> {
    let tree = parse_svg(bytes, resources_dir)?;
    let intrinsic = tree.size();
    let (iw, ih) = (f64::from(intrinsic.width()), f64::from(intrinsic.height()));
    let (width, height) = match size {
        Some(bounds) => fit_size_f64((iw, ih), bounds),
        None => {
            let side = |v: f64| {
                let v = (v * f64::from(scale)).ceil();
                if v > f64::from(u32::MAX) {
                    u32::MAX
                } else {
                    (v as u32).max(1)
                }
            };
            (side(iw), side(ih))
        }
    };
    check_size(width, height)?;
    let mut target = tiny_skia::Pixmap::new(width, height)
        .ok_or_else(|| ImageError::Format("too large".into()))?;
    let transform = tiny_skia::Transform::from_scale(
        (f64::from(width) / iw) as f32,
        (f64::from(height) / ih) as f32,
    );
    resvg::render(&tree, transform, &mut target.as_mut());
    Ok(Pixmap {
        width,
        height,
        data: target.take(),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A TIFF block with IFD0 holding one entry, by hand.
    fn tiff(big_endian: bool, tag: u16, kind: u16, value: u16) -> Vec<u8> {
        let mut out = Vec::new();
        let u16b = |v: u16| {
            if big_endian {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            }
        };
        let u32b = |v: u32| {
            if big_endian {
                v.to_be_bytes()
            } else {
                v.to_le_bytes()
            }
        };
        out.extend_from_slice(if big_endian { b"MM" } else { b"II" });
        out.extend_from_slice(&u16b(42));
        out.extend_from_slice(&u32b(8));
        out.extend_from_slice(&u16b(2));
        // An unrelated entry first (ImageWidth, LONG).
        out.extend_from_slice(&u16b(0x0100));
        out.extend_from_slice(&u16b(4));
        out.extend_from_slice(&u32b(1));
        out.extend_from_slice(&u32b(640));
        out.extend_from_slice(&u16b(tag));
        out.extend_from_slice(&u16b(kind));
        out.extend_from_slice(&u32b(1));
        out.extend_from_slice(&u16b(value));
        out.extend_from_slice(&[0, 0]);
        out.extend_from_slice(&u32b(0));
        out
    }

    #[test]
    fn orientation_in_both_byte_orders() {
        for big in [false, true] {
            for value in 1..=8 {
                assert_eq!(exif_orientation(&tiff(big, 0x0112, 3, value)), value);
            }
            assert_eq!(exif_orientation(&tiff(big, 0x0112, 3, 9)), 1);
            assert_eq!(exif_orientation(&tiff(big, 0x0112, 4, 6)), 1);
            assert_eq!(exif_orientation(&tiff(big, 0x0131, 3, 6)), 1);
        }
        let mut prefixed = b"Exif\0\0".to_vec();
        prefixed.extend(tiff(true, 0x0112, 3, 6));
        assert_eq!(exif_orientation(&prefixed), 6);
        assert_eq!(exif_orientation(b"II*\0\xff\xff\xff\xff"), 1);
        assert_eq!(exif_orientation(b""), 1);
    }

    #[test]
    fn orientations_move_pixels_as_defined() {
        // 3 x 2 source, pixel value = index.
        let source = Pixmap {
            width: 3,
            height: 2,
            data: (0..6u8).flat_map(|i| [i, i, i, 255]).collect(),
        };
        let values = |p: &Pixmap| -> Vec<u8> { p.data.chunks(4).map(|c| c[0]).collect() };
        // Source rows: [0 1 2] [3 4 5].
        assert_eq!(values(&orient(&source, 1)), [0, 1, 2, 3, 4, 5]);
        assert_eq!(values(&orient(&source, 2)), [2, 1, 0, 5, 4, 3]);
        assert_eq!(values(&orient(&source, 3)), [5, 4, 3, 2, 1, 0]);
        assert_eq!(values(&orient(&source, 4)), [3, 4, 5, 0, 1, 2]);
        // 2 x 3 results.
        let transposed = orient(&source, 5);
        assert_eq!((transposed.width, transposed.height), (2, 3));
        assert_eq!(values(&transposed), [0, 3, 1, 4, 2, 5]);
        assert_eq!(values(&orient(&source, 6)), [3, 0, 4, 1, 5, 2]);
        assert_eq!(values(&orient(&source, 7)), [5, 2, 4, 1, 3, 0]);
        assert_eq!(values(&orient(&source, 8)), [2, 5, 1, 4, 0, 3]);
    }

    #[test]
    fn limits() {
        assert!(check_size(16384, 4096).is_ok());
        assert!(matches!(check_size(16385, 1), Err(ImageError::Format(m)) if m == "too large"));
        assert!(matches!(check_size(16384, 16384), Err(ImageError::Format(m)) if m == "too large"));
        assert!(check_size(0, 3).is_err());
    }
}
