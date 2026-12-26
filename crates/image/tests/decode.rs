//! HyperTK, no upstream counterpart: decoding tests. PNG fixtures are
//! encoded here (with the `png` crate, or chunk by chunk); JPEG and WebP
//! fixtures are committed (`tests/fixtures/README.md`), with expected pixels
//! as Pillow decodes them; SVG and XPM images are written by hand.

mod common;

use std::sync::Arc;

use common::{fixture, gzip_stored, png, png_chunk, solid_png, temp_dir, write, zlib_stored};
use hypertk_image::{
    DecodeOptions, ImageError, ImageFormat, Pixmap, decode, decode_path, decode_with,
    detect_format, fit_size, image_size, resize,
};
use png::{BitDepth, ColorType};

/// `c' = (c * a + 127) / 255`.
fn premultiply(rgba: [u8; 4]) -> [u8; 4] {
    let a = u32::from(rgba[3]);
    let p = |c: u8| ((u32::from(c) * a + 127) / 255) as u8;
    [p(rgba[0]), p(rgba[1]), p(rgba[2]), rgba[3]]
}

fn assert_near(actual: [u8; 4], expected: [u8; 4], tolerance: u8, what: &str) {
    for c in 0..4 {
        assert!(
            actual[c].abs_diff(expected[c]) <= tolerance,
            "{what}: {actual:?} vs {expected:?} (tolerance {tolerance})"
        );
    }
}

fn all_pixels(pixmap: &Pixmap) -> Vec<[u8; 4]> {
    pixmap.data.as_chunks::<4>().0.to_vec()
}

// ---------------------------------------------------------------- Pixmap ---

#[test]
fn premultiplication_and_back() {
    let pixmap =
        Pixmap::from_straight_rgba(3, 1, vec![200, 100, 50, 128, 10, 20, 30, 0, 1, 2, 3, 255]);
    // (200*128+127)/255 = 100, (100*128+127)/255 = 50, (50*128+127)/255 = 25.
    assert_eq!(pixmap.pixel(0, 0), [100, 50, 25, 128]);
    assert_eq!(pixmap.pixel(1, 0), [0, 0, 0, 0]);
    assert_eq!(pixmap.pixel(2, 0), [1, 2, 3, 255]);
    // (100*255+64)/128 = 199, (50*255+64)/128 = 100, (25*255+64)/128 = 50.
    assert_eq!(
        pixmap.to_straight_rgba(),
        [199, 100, 50, 128, 0, 0, 0, 0, 1, 2, 3, 255]
    );
    let odd = Pixmap {
        width: 1,
        height: 1,
        data: vec![9, 0, 0, 3],
    };
    // A colour above alpha clamps to 255: (9*255+1)/3 = 765.
    assert_eq!(odd.to_straight_rgba(), [255, 0, 0, 3]);
    assert_eq!(pixmap.byte_len(), 12);
}

#[test]
#[should_panic(expected = "wrong data length")]
fn wrong_length_is_a_bug_of_the_caller() {
    let _ = Pixmap::from_straight_rgba(2, 2, vec![0; 3]);
}

// ------------------------------------------------------------------- PNG ---

#[test]
fn png_rgba_and_rgb() {
    let rgba = [
        10, 20, 30, 255, 200, 100, 50, 128, 1, 2, 3, 0, 255, 255, 255, 64,
    ];
    let bytes = png(2, 2, ColorType::Rgba, BitDepth::Eight, None, None, &rgba);
    assert_eq!(detect_format(&bytes), Some(ImageFormat::Png));
    let pixmap = decode(&bytes, None, 1).unwrap();
    assert_eq!((pixmap.width, pixmap.height), (2, 2));
    for (i, chunk) in rgba.chunks(4).enumerate() {
        let expected = premultiply([chunk[0], chunk[1], chunk[2], chunk[3]]);
        assert_eq!(all_pixels(&pixmap)[i], expected);
    }
    let rgb = png(
        2,
        1,
        ColorType::Rgb,
        BitDepth::Eight,
        None,
        None,
        &[1, 2, 3, 4, 5, 6],
    );
    assert_eq!(
        all_pixels(&decode(&rgb, None, 1).unwrap()),
        [[1, 2, 3, 255], [4, 5, 6, 255]]
    );
    assert_eq!(image_size(&rgb).unwrap(), (2, 1));
}

#[test]
fn png_sixteen_bit_keeps_the_high_byte() {
    // RGB16: samples 0x1234, 0xABCD, 0xFF00 → 0x12, 0xAB, 0xFF.
    let rgb16 = png(
        1,
        1,
        ColorType::Rgb,
        BitDepth::Sixteen,
        None,
        None,
        &[0x12, 0x34, 0xAB, 0xCD, 0xFF, 0x00],
    );
    assert_eq!(
        decode(&rgb16, None, 1).unwrap().pixel(0, 0),
        [0x12, 0xAB, 0xFF, 255]
    );
    // Grey16 0x80FF → 0x80.
    let grey16 = png(
        1,
        1,
        ColorType::Grayscale,
        BitDepth::Sixteen,
        None,
        None,
        &[0x80, 0xFF],
    );
    assert_eq!(
        decode(&grey16, None, 1).unwrap().pixel(0, 0),
        [0x80, 0x80, 0x80, 255]
    );
    // RGBA16 with alpha 0x8000 → 0x80 = 128, straight 200 → premultiplied 100.
    let rgba16 = png(
        1,
        1,
        ColorType::Rgba,
        BitDepth::Sixteen,
        None,
        None,
        &[200, 0, 0, 0, 0, 0, 0x80, 0],
    );
    assert_eq!(
        decode(&rgba16, None, 1).unwrap().pixel(0, 0),
        [100, 0, 0, 128]
    );
}

#[test]
fn png_low_bit_grey_scales_to_eight_bits() {
    // PNG spec 13.12: a sample of depth d scales by 255 / (2^d - 1).
    // 1 bit: 8 pixels in one byte 0b1010_0000 → 255, 0, 255, 0, ...
    let one = png(
        8,
        1,
        ColorType::Grayscale,
        BitDepth::One,
        None,
        None,
        &[0b1010_0000],
    );
    let values: Vec<u8> = all_pixels(&decode(&one, None, 1).unwrap())
        .iter()
        .map(|p| p[0])
        .collect();
    assert_eq!(values, [255, 0, 255, 0, 0, 0, 0, 0]);
    // 2 bit: 0b00_01_10_11 → 0, 85, 170, 255.
    let two = png(
        4,
        1,
        ColorType::Grayscale,
        BitDepth::Two,
        None,
        None,
        &[0b0001_1011],
    );
    let values: Vec<u8> = all_pixels(&decode(&two, None, 1).unwrap())
        .iter()
        .map(|p| p[0])
        .collect();
    assert_eq!(values, [0, 85, 170, 255]);
    // 4 bit: 0x3C → 3 * 17 = 51, 12 * 17 = 204.
    let four = png(
        2,
        1,
        ColorType::Grayscale,
        BitDepth::Four,
        None,
        None,
        &[0x3C],
    );
    assert_eq!(
        all_pixels(&decode(&four, None, 1).unwrap()),
        [[51, 51, 51, 255], [204, 204, 204, 255]]
    );
    // 8-bit grey + alpha.
    let ga = png(
        1,
        1,
        ColorType::GrayscaleAlpha,
        BitDepth::Eight,
        None,
        None,
        &[200, 128],
    );
    assert_eq!(
        decode(&ga, None, 1).unwrap().pixel(0, 0),
        [100, 100, 100, 128]
    );
    // Grey with tRNS: grey value 7 (as a 16-bit sample) is transparent.
    let trns = png(
        2,
        1,
        ColorType::Grayscale,
        BitDepth::Eight,
        None,
        Some(&[0, 7]),
        &[7, 9],
    );
    assert_eq!(
        all_pixels(&decode(&trns, None, 1).unwrap()),
        [[0, 0, 0, 0], [9, 9, 9, 255]]
    );
}

#[test]
fn png_palette_with_transparency() {
    let palette = [255, 0, 0, 0, 255, 0, 0, 0, 255];
    // tRNS shorter than the palette: entries past it are opaque.
    let trns = [0, 128];
    // 2-bit indices 0, 1, 2, 1 → one byte 0b00_01_10_01.
    let bytes = png(
        4,
        1,
        ColorType::Indexed,
        BitDepth::Two,
        Some(&palette),
        Some(&trns),
        &[0b0001_1001],
    );
    assert_eq!(
        all_pixels(&decode(&bytes, None, 1).unwrap()),
        [
            [0, 0, 0, 0],
            [0, 128, 0, 128],
            [0, 0, 255, 255],
            [0, 128, 0, 128]
        ]
    );
}

/// The PNG of a `width` x `height` RGBA8 image, Adam7-interlaced, built
/// chunk by chunk (PNG spec 8.2), unfiltered rows, stored deflate blocks.
fn interlaced_png(width: u32, height: u32, rgba: &[u8]) -> Vec<u8> {
    const PASSES: [(u32, u32, u32, u32); 7] = [
        (0, 0, 8, 8),
        (4, 0, 8, 8),
        (0, 4, 4, 8),
        (2, 0, 4, 4),
        (0, 2, 2, 4),
        (1, 0, 2, 2),
        (0, 1, 1, 2),
    ];
    let mut raw = Vec::new();
    for (x0, y0, dx, dy) in PASSES {
        if x0 >= width || y0 >= height {
            continue;
        }
        for y in (y0..height).step_by(dy as usize) {
            raw.push(0);
            for x in (x0..width).step_by(dx as usize) {
                let i = ((y * width + x) * 4) as usize;
                raw.extend_from_slice(&rgba[i..i + 4]);
            }
        }
    }
    let mut ihdr = Vec::new();
    ihdr.extend_from_slice(&width.to_be_bytes());
    ihdr.extend_from_slice(&height.to_be_bytes());
    ihdr.extend_from_slice(&[8, 6, 0, 0, 1]);
    let mut out = b"\x89PNG\r\n\x1a\n".to_vec();
    out.extend(png_chunk(b"IHDR", &ihdr));
    out.extend(png_chunk(b"IDAT", &zlib_stored(&raw)));
    out.extend(png_chunk(b"IEND", &[]));
    out
}

#[test]
fn png_interlaced() {
    let (w, h) = (5u32, 5u32);
    let rgba: Vec<u8> = (0..w * h)
        .flat_map(|i| [i as u8 * 10, 255 - i as u8, (i % 3) as u8 * 100, 255])
        .collect();
    let pixmap = decode(&interlaced_png(w, h, &rgba), None, 1).unwrap();
    assert_eq!(pixmap.data, rgba);
}

#[test]
fn apng_gives_its_default_image() {
    let mut out = Vec::new();
    {
        let mut encoder = png::Encoder::new(&mut out, 1, 1);
        encoder.set_color(ColorType::Rgba);
        encoder.set_depth(BitDepth::Eight);
        encoder.set_animated(2, 0).unwrap();
        let mut writer = encoder.write_header().unwrap();
        writer.write_image_data(&[10, 20, 30, 255]).unwrap();
        writer.write_image_data(&[90, 80, 70, 255]).unwrap();
    }
    assert_eq!(
        decode(&out, None, 1).unwrap().pixel(0, 0),
        [10, 20, 30, 255]
    );
}

#[test]
fn png_fits_the_requested_size() {
    let bytes = solid_png(8, 4, [30, 60, 90, 255]);
    let pixmap = decode(&bytes, Some((4, 4)), 1).unwrap();
    // fit_size((8, 4), (4, 4)) = (4, 2); a constant image stays constant.
    assert_eq!((pixmap.width, pixmap.height), (4, 2));
    assert!(all_pixels(&pixmap).iter().all(|p| *p == [30, 60, 90, 255]));
    // Scale does not change a raster image.
    let same = decode(&bytes, None, 3).unwrap();
    assert_eq!((same.width, same.height), (8, 4));
}

// ------------------------------------------------------------------ JPEG ---

#[test]
fn jpeg_baseline_progressive_and_grey() {
    // Pillow decodes these block centres as (220, 30, 40) and (31, 60, 200).
    for name in ["baseline.jpg", "progressive.jpg"] {
        let bytes = fixture(name);
        assert_eq!(detect_format(&bytes), Some(ImageFormat::Jpeg));
        let pixmap = decode(&bytes, None, 1).unwrap();
        assert_eq!((pixmap.width, pixmap.height), (32, 16), "{name}");
        assert_near(pixmap.pixel(8, 8), [220, 30, 40, 255], 2, name);
        assert_near(pixmap.pixel(24, 8), [31, 60, 200, 255], 2, name);
        assert_eq!(image_size(&bytes).unwrap(), (32, 16));
    }
    // Pillow: 100 and 160 (mode L).
    let grey = decode(&fixture("grey.jpg"), None, 1).unwrap();
    assert_near(grey.pixel(8, 8), [100, 100, 100, 255], 2, "grey");
    assert_near(grey.pixel(24, 8), [160, 160, 160, 255], 2, "grey");
}

#[test]
fn jpeg_exif_orientation() {
    // The stored image is 3 x 2 blocks of 8 x 8 pixels; Pillow decodes the
    // block centres (index = row * 3 + column) as these colours.
    const BLOCKS: [[u8; 4]; 6] = [
        [254, 0, 0, 255],
        [0, 255, 1, 255],
        [0, 0, 254, 255],
        [255, 255, 0, 255],
        [0, 255, 255, 255],
        [255, 0, 254, 255],
    ];
    // The displayed block grid for each orientation (TIFF 6.0 / EXIF 2.32),
    // stored rows [0 1 2] [3 4 5]: (columns, block indices row by row).
    let expected: [(u32, &[usize]); 8] = [
        (3, &[0, 1, 2, 3, 4, 5]), // 1: as is
        (3, &[2, 1, 0, 5, 4, 3]), // 2: mirrored horizontally
        (3, &[5, 4, 3, 2, 1, 0]), // 3: rotated 180
        (3, &[3, 4, 5, 0, 1, 2]), // 4: mirrored vertically
        (2, &[0, 3, 1, 4, 2, 5]), // 5: transposed
        (2, &[3, 0, 4, 1, 5, 2]), // 6: rotated 90 clockwise
        (2, &[5, 2, 4, 1, 3, 0]), // 7: transversed
        (2, &[2, 5, 1, 4, 0, 3]), // 8: rotated 90 counter-clockwise
    ];
    for (orientation, (columns, grid)) in (1..=8).zip(expected) {
        let bytes = fixture(&format!("orientation-{orientation}.jpg"));
        let pixmap = decode(&bytes, None, 1).unwrap();
        let rows = grid.len() as u32 / columns;
        assert_eq!(
            (pixmap.width, pixmap.height),
            (columns * 8, rows * 8),
            "orientation {orientation}"
        );
        assert_eq!(image_size(&bytes).unwrap(), (columns * 8, rows * 8));
        for (i, block) in grid.iter().enumerate() {
            let (bx, by) = (i as u32 % columns, i as u32 / columns);
            assert_near(
                pixmap.pixel(bx * 8 + 4, by * 8 + 4),
                BLOCKS[*block],
                2,
                &format!("orientation {orientation}, block {i}"),
            );
        }
    }
}

// ------------------------------------------------------------------ WebP ---

#[test]
fn webp_lossy_and_lossy_with_alpha() {
    let bytes = fixture("lossy.webp");
    assert_eq!(detect_format(&bytes), Some(ImageFormat::WebP));
    let pixmap = decode(&bytes, None, 1).unwrap();
    assert_eq!((pixmap.width, pixmap.height), (32, 16));
    // Pillow: (221, 30, 40) and (31, 60, 201).
    assert_near(pixmap.pixel(8, 8), [221, 30, 40, 255], 2, "lossy left");
    assert_near(pixmap.pixel(24, 8), [31, 60, 201, 255], 2, "lossy right");

    let alpha = decode(&fixture("lossy-alpha.webp"), None, 1).unwrap();
    // Pillow: (221, 30, 40, 255) and straight (31, 60, 201, 128).
    assert_near(alpha.pixel(8, 8), [221, 30, 40, 255], 2, "alpha left");
    assert_near(
        alpha.pixel(24, 8),
        premultiply([31, 60, 201, 128]),
        2,
        "alpha right",
    );
    assert_eq!(alpha.pixel(24, 8)[3], 128);
}

#[test]
fn webp_lossless_is_exact() {
    // Pillow decodes the 4 x 4 fixture as these straight values.
    let straight: [[u8; 4]; 16] = [
        [0, 0, 0, 255],
        [0, 60, 30, 200],
        [0, 120, 60, 64],
        [0, 180, 90, 0],
        [60, 0, 30, 255],
        [60, 60, 60, 200],
        [60, 120, 90, 64],
        [60, 180, 120, 0],
        [120, 0, 60, 255],
        [120, 60, 90, 200],
        [120, 120, 120, 64],
        [120, 180, 150, 0],
        [180, 0, 90, 255],
        [180, 60, 120, 200],
        [180, 120, 150, 64],
        [180, 180, 180, 0],
    ];
    let pixmap = decode(&fixture("lossless.webp"), None, 1).unwrap();
    let expected: Vec<[u8; 4]> = straight.iter().map(|p| premultiply(*p)).collect();
    assert_eq!(all_pixels(&pixmap), expected);
}

#[test]
fn webp_animation_gives_its_first_frame_on_a_transparent_canvas() {
    // The first frame covers x 8..16 of the 16 x 16 canvas; Pillow: (4, 4)
    // transparent, (12, 4) = (0, 200, 0, 255), (8, 0) = straight
    // (200, 0, 0, 128).
    let pixmap = decode(&fixture("animated.webp"), None, 1).unwrap();
    assert_eq!((pixmap.width, pixmap.height), (16, 16));
    assert_eq!(pixmap.pixel(4, 4), [0, 0, 0, 0]);
    assert_eq!(pixmap.pixel(12, 4), [0, 200, 0, 255]);
    assert_eq!(pixmap.pixel(8, 0), premultiply([200, 0, 0, 128]));
}

// ------------------------------------------------------------------- SVG ---

const SVG_NS: &str = "xmlns=\"http://www.w3.org/2000/svg\"";

#[test]
fn svg_opaque_rect_gives_its_colour() {
    let svg = format!(
        "<svg {SVG_NS} width=\"16\" height=\"12\"><rect width=\"16\" height=\"12\" fill=\"#336699\"/></svg>"
    );
    assert_eq!(detect_format(svg.as_bytes()), Some(ImageFormat::Svg));
    let pixmap = decode(svg.as_bytes(), None, 1).unwrap();
    assert_eq!((pixmap.width, pixmap.height), (16, 12));
    assert!(
        all_pixels(&pixmap)
            .iter()
            .all(|p| *p == [0x33, 0x66, 0x99, 255])
    );
    assert_eq!(image_size(svg.as_bytes()).unwrap(), (16, 12));
    // Scale multiplies the intrinsic size.
    let scaled = decode(svg.as_bytes(), None, 2).unwrap();
    assert_eq!((scaled.width, scaled.height), (32, 24));
    assert!(
        all_pixels(&scaled)
            .iter()
            .all(|p| *p == [0x33, 0x66, 0x99, 255])
    );
}

#[test]
fn svg_viewbox_and_fitting() {
    // A 4 x 2 user space shown at 32 x 16: the left half red, the right
    // half blue.
    let svg = format!(
        "<svg {SVG_NS} width=\"32\" height=\"16\" viewBox=\"0 0 4 2\">\
         <rect width=\"2\" height=\"2\" fill=\"#ff0000\"/>\
         <rect x=\"2\" width=\"2\" height=\"2\" fill=\"#0000ff\"/></svg>"
    );
    let pixmap = decode(svg.as_bytes(), None, 1).unwrap();
    assert_eq!((pixmap.width, pixmap.height), (32, 16));
    assert_eq!(pixmap.pixel(0, 0), [255, 0, 0, 255]);
    assert_eq!(pixmap.pixel(15, 15), [255, 0, 0, 255]);
    assert_eq!(pixmap.pixel(16, 0), [0, 0, 255, 255]);
    assert_eq!(pixmap.pixel(31, 15), [0, 0, 255, 255]);
    // Fitted into 64 x 64: 64 x 32, rendered (not resampled).
    let fitted = decode(svg.as_bytes(), Some((64, 64)), 1).unwrap();
    assert_eq!((fitted.width, fitted.height), (64, 32));
    assert_eq!(fitted.pixel(31, 16), [255, 0, 0, 255]);
    assert_eq!(fitted.pixel(32, 16), [0, 0, 255, 255]);
}

#[test]
fn svg_half_cover_and_opacity() {
    // A rect over the left half of a 10 x 10 image, from x 0 to 5.
    let svg = format!(
        "<svg {SVG_NS} width=\"10\" height=\"10\"><rect width=\"5\" height=\"10\" fill=\"#00ff00\"/></svg>"
    );
    let pixmap = decode(svg.as_bytes(), None, 1).unwrap();
    for y in 0..10 {
        for x in 0..4 {
            assert_eq!(pixmap.pixel(x, y), [0, 255, 0, 255]);
        }
        for x in 6..10 {
            assert_eq!(pixmap.pixel(x, y), [0, 0, 0, 0]);
        }
    }
    // White at opacity 0.5: premultiplied 128 +- 1 everywhere.
    let half = format!(
        "<svg {SVG_NS} width=\"4\" height=\"4\"><rect width=\"4\" height=\"4\" fill=\"#ffffff\" opacity=\"0.5\"/></svg>"
    );
    let pixmap = decode(half.as_bytes(), None, 1).unwrap();
    for pixel in all_pixels(&pixmap) {
        assert_near(pixel, [128, 128, 128, 128], 1, "opacity 0.5");
    }
}

#[test]
fn svg_text_is_not_rendered() {
    let svg = format!(
        "<svg {SVG_NS} width=\"20\" height=\"10\"><text x=\"0\" y=\"9\" font-size=\"10\">Hi</text></svg>"
    );
    let pixmap = decode(svg.as_bytes(), None, 1).unwrap();
    assert!(all_pixels(&pixmap).iter().all(|p| *p == [0, 0, 0, 0]));
}

#[test]
fn svgz_is_decompressed() {
    let svg = format!(
        "<svg {SVG_NS} width=\"4\" height=\"4\"><rect width=\"4\" height=\"4\" fill=\"#102030\"/></svg>"
    );
    let svgz = gzip_stored(svg.as_bytes());
    assert_eq!(detect_format(&svgz), Some(ImageFormat::Svgz));
    let pixmap = decode(&svgz, None, 1).unwrap();
    assert!(
        all_pixels(&pixmap)
            .iter()
            .all(|p| *p == [0x10, 0x20, 0x30, 255])
    );
}

#[test]
fn svgz_with_dynamic_huffman_codes() {
    let pixmap = decode(&fixture("grid.svgz"), None, 1).unwrap();
    assert_eq!((pixmap.width, pixmap.height), (8, 8));
    for y in 0..8u32 {
        for x in 0..8u32 {
            assert_eq!(
                pixmap.pixel(x, y),
                [(x * 32) as u8, (y * 32) as u8, 0x40, 255]
            );
        }
    }
    assert_eq!(image_size(&fixture("grid.svgz")).unwrap(), (8, 8));
}

/// Packs bits least significant first (RFC 1951, section 3.1.1).
#[derive(Default)]
struct BitWriter {
    bytes: Vec<u8>,
    used: u32,
}

impl BitWriter {
    fn bits(&mut self, value: u32, count: u32) {
        for bit in 0..count {
            if self.used == 0 {
                self.bytes.push(0);
            }
            let last = self.bytes.len() - 1;
            self.bytes[last] |= (((value >> bit) & 1) as u8) << self.used;
            self.used = (self.used + 1) % 8;
        }
    }

    /// A Huffman code: its bits go most significant first.
    fn code(&mut self, code: u32, length: u32) {
        for bit in (0..length).rev() {
            self.bits((code >> bit) & 1, 1);
        }
    }
}

/// A gzip member whose one fixed-code block (RFC 1951, 3.2.6) is a literal
/// `a` and then `copies` back references of 258 bytes at distance 1: about
/// 13 bits for every 258 bytes of output.
fn gzip_bomb(copies: usize) -> Vec<u8> {
    let mut writer = BitWriter::default();
    writer.bits(1, 1); // BFINAL
    writer.bits(1, 2); // BTYPE 01: fixed codes
    writer.code(0x30 + u32::from(b'a'), 8); // literals 0-143: 8 bits from 0x30
    for _ in 0..copies {
        writer.code(0xC0 + (285 - 280), 8); // length 258: symbol 285
        writer.code(0, 5); // distance 1: code 0, no extra bits
    }
    writer.code(0, 7); // end of block: symbol 256
    let mut member = vec![0x1F, 0x8B, 8, 0, 0, 0, 0, 0, 0, 255];
    member.extend(writer.bytes);
    // A trailer that does not match: decompression must stop before it.
    member.extend_from_slice(&[0; 8]);
    member
}

// Review regression: SVGZ was decompressed by `usvg`, which reads to the
// end; a few hundred kilobytes made it allocate any amount of memory.
#[test]
fn an_svgz_decompression_bomb_is_refused_before_it_is_inflated() {
    // 1 + 300 000 x 258 bytes, about 74 MiB, from about 490 KiB.
    let bomb = gzip_bomb(300_000);
    assert!(bomb.len() < 512 * 1024);
    for result in [
        decode(&bomb, None, 1).map(drop),
        image_size(&bomb).map(drop),
    ] {
        assert!(matches!(result, Err(ImageError::Format(m)) if m == "too large"));
    }
    // The same bomb embedded as a data URL is refused too: the document
    // still renders (the image is left out).
    use std::fmt::Write as _;
    let mut base64 = String::new();
    let table = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";
    for chunk in bomb.chunks(3) {
        let n = chunk
            .iter()
            .enumerate()
            .fold(0u32, |n, (i, &b)| n | u32::from(b) << (16 - 8 * i));
        for i in 0..4 {
            if i <= chunk.len() {
                base64.push(char::from(table[(n >> (18 - 6 * i) & 63) as usize]));
            } else {
                base64.push('=');
            }
        }
    }
    let mut svg = format!("<svg {SVG_NS} width=\"2\" height=\"2\">");
    write!(
        svg,
        "<image width=\"2\" height=\"2\" href=\"data:image/svg+xml;base64,{base64}\"/></svg>"
    )
    .unwrap();
    let pixmap = decode(svg.as_bytes(), None, 1).unwrap();
    assert!(all_pixels(&pixmap).iter().all(|p| *p == [0, 0, 0, 0]));
}

#[test]
fn svg_relative_image_resolves_against_the_file() {
    let dir = temp_dir("svg-href");
    write(&dir.join("dot.png"), &solid_png(2, 2, [255, 0, 0, 255]));
    let svg = format!(
        "<svg {SVG_NS} width=\"8\" height=\"8\"><image href=\"dot.png\" width=\"8\" height=\"8\"/></svg>"
    );
    let path = dir.join("icon.svg");
    write(&path, svg.as_bytes());
    let pixmap = decode_path(&path, None, 1).unwrap();
    assert_eq!(pixmap.pixel(4, 4), [255, 0, 0, 255]);
    // Without a resources directory the reference is not loaded.
    let bytes_only = decode(svg.as_bytes(), None, 1).unwrap();
    assert_eq!(bytes_only.pixel(4, 4), [0, 0, 0, 0]);
    // decode_with with an explicit resources directory.
    let explicit = decode_with(
        svg.as_bytes(),
        &DecodeOptions {
            size: Some((16, 16)),
            scale: 1,
            resources_dir: Some(&dir),
        },
    )
    .unwrap();
    assert_eq!((explicit.width, explicit.height), (16, 16));
    assert_eq!(explicit.pixel(8, 8), [255, 0, 0, 255]);
    std::fs::remove_dir_all(&dir).unwrap();
}

// ------------------------------------------------------------------- XPM ---

#[test]
fn xpm3_with_none_and_hex_colours() {
    let xpm = b"/* XPM */\nstatic char *test[] = {\n/* columns rows colors chars-per-pixel */\n\
        \"3 2 3 2\",\n\"  c None\",\n\"rr c #FF0000\",\n\"gg s green c #00ff00 m white\",\n\
        /* pixels */\n\"  rrgg\",\n\"ggrr  \"\n};\n";
    assert_eq!(detect_format(xpm), Some(ImageFormat::Xpm));
    let pixmap = decode(xpm, None, 1).unwrap();
    assert_eq!((pixmap.width, pixmap.height), (3, 2));
    assert_eq!(
        all_pixels(&pixmap),
        [
            [0, 0, 0, 0],
            [255, 0, 0, 255],
            [0, 255, 0, 255],
            [0, 255, 0, 255],
            [255, 0, 0, 255],
            [0, 0, 0, 0]
        ]
    );
    assert_eq!(image_size(xpm).unwrap(), (3, 2));
}

#[test]
fn xpm2_and_named_colours() {
    let xpm = b"! XPM2\n2 2 3 1\n. c none\nw c White\nb c #000000000000\n.w\nb.\n";
    let pixmap = decode(xpm, None, 1).unwrap();
    assert_eq!(
        all_pixels(&pixmap),
        [
            [0, 0, 0, 0],
            [255, 255, 255, 255],
            [0, 0, 0, 255],
            [0, 0, 0, 0]
        ]
    );
    // An unknown colour name decodes as black.
    let unknown = b"! XPM2\n1 1 1 1\nx c papayawhip\nx\n";
    assert_eq!(
        decode(unknown, None, 1).unwrap().pixel(0, 0),
        [0, 0, 0, 255]
    );
}

#[test]
fn malformed_xpm_is_a_format_error() {
    for bad in [
        &b"! XPM2\n2 2 1 1\n. c none\n..\n"[..],
        b"! XPM2\n2 1 1 1\n. c none\n.x\n",
        b"! XPM2\nnot numbers\n",
        b"/* XPM */ static char *x[] = { \"1 1 1 1\", \". c #fff\", \".",
    ] {
        assert!(matches!(decode(bad, None, 1), Err(ImageError::Format(_))));
    }
}

// --------------------------------------------------------- fit and resize ---

#[test]
fn fit_size_from_its_formula() {
    assert_eq!(fit_size((100, 50), (20, 20)), (20, 10));
    // s = 5/3: (5, 3.33 → 3).
    assert_eq!(fit_size((3, 2), (5, 5)), (5, 3));
    // s = 1.25: 2.5 rounds half away from zero to 3.
    assert_eq!(fit_size((4, 2), (5, 5)), (5, 3));
    // Upscaling, and a side that would round to 0 becomes 1.
    assert_eq!(fit_size((2, 1), (40, 40)), (40, 20));
    assert_eq!(fit_size((1, 1000), (10, 10)), (1, 10));
    assert_eq!(fit_size((0, 10), (10, 10)), (1, 1));
    assert_eq!(fit_size((10, 10), (0, 10)), (1, 1));
}

#[test]
fn resize_keeps_constant_images_constant() {
    let source = Pixmap {
        width: 7,
        height: 5,
        data: (0..35).flat_map(|_| [40, 80, 120, 200]).collect(),
    };
    for (w, h) in [(3, 2), (11, 13), (1, 1), (7, 5), (20, 1)] {
        let out = resize(&source, w, h);
        assert_eq!((out.width, out.height), (w, h));
        assert!(
            all_pixels(&out).iter().all(|p| *p == [40, 80, 120, 200]),
            "{w}x{h}"
        );
    }
}

#[test]
fn resize_four_to_two_by_hand() {
    // Row [0, 0, 255, 255] (opaque grey) to 2 samples: r = 2, f = 2.
    // Sample 0: centre 0.5, taps 0..=3 at x = (j - 0.5) / 2 =
    // -0.25, 0.25, 0.75, 1.25 with K = 0.8671875, 0.8671875, 0.2265625,
    // -0.0703125 (sum 1.890625): 255 * 0.15625 / 1.890625 = 21.07 → 21.
    // Sample 1 mirrors it: 255 * 1.734375 / 1.890625 = 233.93 → 234.
    let source = Pixmap {
        width: 4,
        height: 1,
        data: [0u8, 0, 255, 255]
            .iter()
            .flat_map(|v| [*v, *v, *v, 255])
            .collect(),
    };
    let out = resize(&source, 2, 1);
    assert_eq!(all_pixels(&out), [[21, 21, 21, 255], [234, 234, 234, 255]]);
    // The same along the vertical axis.
    let column = Pixmap {
        width: 1,
        height: 4,
        data: source.data.clone(),
    };
    let out = resize(&column, 1, 2);
    assert_eq!(all_pixels(&out), [[21, 21, 21, 255], [234, 234, 234, 255]]);
}

#[test]
fn resize_never_lets_colour_exceed_alpha() {
    // Opaque white next to transparent: Catmull-Rom overshoots on
    // upscaling, the clamp keeps premultiplied colour at most alpha.
    let mut data = Vec::new();
    for x in 0..6 {
        data.extend_from_slice(if x % 3 == 0 {
            &[255, 255, 255, 255]
        } else {
            &[0, 0, 0, 0]
        });
    }
    let source = Pixmap {
        width: 6,
        height: 1,
        data,
    };
    for (w, h) in [(17, 3), (2, 1), (5, 2)] {
        let out = resize(&source, w, h);
        for p in all_pixels(&out) {
            assert!(p[0] <= p[3] && p[1] <= p[3] && p[2] <= p[3], "{p:?}");
        }
    }
}

// ---------------------------------------------------------------- errors ---

#[test]
fn bad_input_is_an_error_not_a_panic() {
    assert!(matches!(
        decode(b"definitely not an image", None, 1),
        Err(ImageError::Format(_))
    ));
    assert!(matches!(decode(b"", None, 1), Err(ImageError::Format(_))));
    let png_bytes = solid_png(16, 16, [1, 2, 3, 255]);
    for cut in [8, 20, 33, 40, png_bytes.len() - 13] {
        assert!(
            matches!(
                decode(&png_bytes[..cut], None, 1),
                Err(ImageError::Format(_))
            ),
            "PNG cut at {cut}"
        );
    }
    let jpeg = fixture("baseline.jpg");
    for cut in [3, 20, 100] {
        assert!(decode(&jpeg[..cut], None, 1).is_err(), "JPEG cut at {cut}");
    }
    let webp = fixture("lossy.webp");
    for cut in [12, 20, 40] {
        assert!(decode(&webp[..cut], None, 1).is_err(), "WebP cut at {cut}");
    }
    let mut corrupt = webp.clone();
    for byte in corrupt.iter_mut().skip(30) {
        *byte = byte.wrapping_mul(31).wrapping_add(7);
    }
    assert!(decode(&corrupt, None, 1).is_err());
    assert!(matches!(
        decode(format!("<svg {SVG_NS}><rect").as_bytes(), None, 1),
        Err(ImageError::Format(_))
    ));
    let missing = temp_dir("missing").join("nothing.png");
    assert!(matches!(
        decode_path(&missing, None, 1),
        Err(ImageError::Io(_))
    ));
}

#[test]
fn too_large_images_fail_before_allocating() {
    // Headers only: an IHDR of 20000 x 1 and one of 16384 x 16384 (1 GiB).
    for (w, h) in [(20000u32, 1u32), (16384, 16384)] {
        let mut ihdr = Vec::new();
        ihdr.extend_from_slice(&w.to_be_bytes());
        ihdr.extend_from_slice(&h.to_be_bytes());
        ihdr.extend_from_slice(&[8, 6, 0, 0, 0]);
        let mut bytes = b"\x89PNG\r\n\x1a\n".to_vec();
        bytes.extend(png_chunk(b"IHDR", &ihdr));
        bytes.extend(png_chunk(b"IDAT", &zlib_stored(&[0])));
        bytes.extend(png_chunk(b"IEND", &[]));
        match decode(&bytes, None, 1) {
            Err(ImageError::Format(message)) => assert_eq!(message, "too large"),
            other => panic!("{w}x{h}: {other:?}"),
        }
    }
    // An SVG whose pixmap would be too large.
    let svg = format!("<svg {SVG_NS} width=\"20000\" height=\"10\"/>");
    assert!(matches!(
        decode(svg.as_bytes(), None, 1),
        Err(ImageError::Format(m)) if m == "too large"
    ));
}

#[test]
fn decode_is_usable_from_threads() {
    let bytes: Arc<[u8]> = Arc::from(solid_png(3, 3, [9, 8, 7, 255]));
    let threads: Vec<_> = (0..4)
        .map(|_| {
            let bytes = bytes.clone();
            std::thread::spawn(move || decode(&bytes, None, 1).unwrap().pixel(1, 1))
        })
        .collect();
    for thread in threads {
        assert_eq!(thread.join().unwrap(), [9, 8, 7, 255]);
    }
}

#[test]
fn auto_traits() {
    fn send_sync<T: Send + Sync>() {}
    fn send<T: Send>() {}
    send_sync::<Pixmap>();
    send_sync::<hypertk_image::ImageSource>();
    send_sync::<hypertk_image::LoadRequest>();
    send_sync::<hypertk_image::IconTheme>();
    send_sync::<hypertk_image::IconSearchPath>();
    send_sync::<DecodeOptions<'static>>();
    send::<ImageError>();
}
