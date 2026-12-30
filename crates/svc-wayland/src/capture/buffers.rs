//! HyperTK, no upstream counterpart: the buffers captures are copied into
//! (`wl_shm` memfd pools and exportable Vulkan images wrapped as dmabuf
//! `wl_buffer`s) and the conversion of `wl_shm` pixels to RGBA8, written
//! from the `wl_shm.format` and `drm_fourcc.h` definitions of the pixel
//! layouts (little-endian words).

use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::ptr::NonNull;

use hypertk_protocols::{linux_dmabuf_v1, wayland};
use hypertk_render::{ExternalTextureOptions, Renderer, Texture};
use hypertk_wayland_client::Sp;
use hyperwm_vulkan::format::format_info;
use hyperwm_vulkan::{Image, vk};

use crate::error::Error;

/// `DRM_FORMAT_MOD_LINEAR` (`drm_fourcc.h`, MIT).
pub(crate) const DRM_FORMAT_MOD_LINEAR: u64 = 0;
/// `DRM_FORMAT_MOD_INVALID`.
pub(crate) const DRM_FORMAT_MOD_INVALID: u64 = 0x00ff_ffff_ffff_ffff;

/// The DRM formats this crate reads (`drm_fourcc.h`, MIT).
pub(crate) mod fourcc {
    /// `fourcc_code(a, b, c, d)`.
    const fn code(a: u8, b: u8, c: u8, d: u8) -> u32 {
        (a as u32) | ((b as u32) << 8) | ((c as u32) << 16) | ((d as u32) << 24)
    }

    /// `DRM_FORMAT_ABGR8888`.
    pub const ABGR8888: u32 = code(b'A', b'B', b'2', b'4');
    /// `DRM_FORMAT_XBGR8888`.
    pub const XBGR8888: u32 = code(b'X', b'B', b'2', b'4');
    /// `DRM_FORMAT_ARGB2101010`.
    pub const ARGB2101010: u32 = code(b'A', b'R', b'3', b'0');
    /// `DRM_FORMAT_XRGB2101010`.
    pub const XRGB2101010: u32 = code(b'X', b'R', b'3', b'0');
    /// `DRM_FORMAT_ABGR2101010`.
    pub const ABGR2101010: u32 = code(b'A', b'B', b'3', b'0');
    /// `DRM_FORMAT_XBGR2101010`.
    pub const XBGR2101010: u32 = code(b'X', b'B', b'3', b'0');
}

/// `wl_shm.format` codes of the formats this crate reads.
pub(crate) mod shm_format {
    use super::fourcc;

    /// `argb8888`.
    pub const ARGB8888: u32 = 0;
    /// `xrgb8888`.
    pub const XRGB8888: u32 = 1;
    /// The other formats are their fourcc.
    pub const ABGR8888: u32 = fourcc::ABGR8888;
    /// `xbgr8888`.
    pub const XBGR8888: u32 = fourcc::XBGR8888;
    /// `argb2101010`.
    pub const ARGB2101010: u32 = fourcc::ARGB2101010;
    /// `xrgb2101010`.
    pub const XRGB2101010: u32 = fourcc::XRGB2101010;
    /// `abgr2101010`.
    pub const ABGR2101010: u32 = fourcc::ABGR2101010;
    /// `xbgr2101010`.
    pub const XBGR2101010: u32 = fourcc::XBGR2101010;
}

/// The `wl_shm` formats [`to_rgba`] converts, preferred first.
pub(crate) const READABLE_SHM_FORMATS: [u32; 8] = [
    shm_format::XRGB8888,
    shm_format::ARGB8888,
    shm_format::XBGR8888,
    shm_format::ABGR8888,
    shm_format::XRGB2101010,
    shm_format::ARGB2101010,
    shm_format::XBGR2101010,
    shm_format::ABGR2101010,
];

/// Bytes per pixel of a readable `wl_shm` format.
pub(crate) fn shm_bytes_per_pixel(format: u32) -> Option<u32> {
    READABLE_SHM_FORMATS.contains(&format).then_some(4)
}

/// Whether a readable format's fourth channel is padding (X formats).
pub(crate) fn shm_is_opaque(format: u32) -> bool {
    matches!(
        format,
        shm_format::XRGB8888
            | shm_format::XBGR8888
            | shm_format::XRGB2101010
            | shm_format::XBGR2101010
    )
}

/// Converts `height` rows of `width` pixels (`stride` bytes apart) of a
/// readable `wl_shm` format to tightly packed RGBA8, premultiplied as the
/// buffer is (Wayland buffers are premultiplied): 8-bit channels as they
/// are, 10-bit channels rounded (`round(v · 255 / 1023)`), 2-bit alpha
/// `round(a · 255 / 3)`, X formats opaque. `None` for another format or a
/// short buffer.
pub(crate) fn to_rgba(
    format: u32,
    data: &[u8],
    width: u32,
    height: u32,
    stride: u32,
) -> Option<Vec<u8>> {
    let (w, h, stride) = (width as usize, height as usize, stride as usize);
    if stride < w * 4 || data.len() < stride * h.saturating_sub(1) + w * 4 {
        return None;
    }
    let ten = |v: u32| ((v & 0x3ff) * 255 + 511) / 1023;
    let two = |v: u32| ((v & 0x3) * 255 + 1) / 3;
    let opaque = shm_is_opaque(format);
    let mut out = vec![0u8; w * h * 4];
    for y in 0..h {
        let row = &data[y * stride..y * stride + w * 4];
        let dst = &mut out[y * w * 4..(y + 1) * w * 4];
        for (px, d) in row
            .as_chunks::<4>()
            .0
            .iter()
            .zip(dst.as_chunks_mut::<4>().0.iter_mut())
        {
            let word = u32::from_le_bytes([px[0], px[1], px[2], px[3]]);
            let rgba = match format {
                // [31:0] A:R:G:B little endian: bytes B, G, R, A.
                shm_format::ARGB8888 | shm_format::XRGB8888 => [px[2], px[1], px[0], px[3]],
                // [31:0] A:B:G:R: bytes R, G, B, A.
                shm_format::ABGR8888 | shm_format::XBGR8888 => [px[0], px[1], px[2], px[3]],
                // [31:0] A:R:G:B 2:10:10:10.
                shm_format::ARGB2101010 | shm_format::XRGB2101010 => [
                    ten(word >> 20) as u8,
                    ten(word >> 10) as u8,
                    ten(word) as u8,
                    two(word >> 30) as u8,
                ],
                // [31:0] A:B:G:R 2:10:10:10.
                shm_format::ABGR2101010 | shm_format::XBGR2101010 => [
                    ten(word) as u8,
                    ten(word >> 10) as u8,
                    ten(word >> 20) as u8,
                    two(word >> 30) as u8,
                ],
                _ => return None,
            };
            d.copy_from_slice(&rgba);
            if opaque {
                d[3] = 255;
            }
        }
    }
    Some(out)
}

/// The stride and size of a `wl_shm` buffer of `width × height` pixels of
/// `bpp` bytes (`stride`: the compositor's, at least a row); `None` when
/// empty or larger than a pool can be (`wl_shm.create_pool` takes an
/// `int` size). The sizes come from the compositor: nothing here may
/// overflow.
pub(crate) fn shm_layout(
    width: u32,
    height: u32,
    bpp: u32,
    stride: Option<u32>,
) -> Option<(u32, usize)> {
    let row = width.checked_mul(bpp)?;
    let stride = stride.unwrap_or(row).max(row);
    let size = usize::try_from(stride)
        .ok()?
        .checked_mul(usize::try_from(height).ok()?)?;
    (size != 0 && size <= i32::MAX as usize).then_some((stride, size))
}

/// A memfd mapped read-write for `wl_shm`.
pub(crate) struct ShmMemory {
    fd: OwnedFd,
    ptr: NonNull<u8>,
    size: usize,
}

impl ShmMemory {
    /// Creates and maps a memfd of `size` bytes.
    pub(crate) fn new(size: usize) -> io::Result<ShmMemory> {
        let fd = rustix::fs::memfd_create(
            "hypertk-capture",
            rustix::fs::MemfdFlags::CLOEXEC | rustix::fs::MemfdFlags::ALLOW_SEALING,
        )?;
        rustix::fs::ftruncate(&fd, size as u64)?;
        // SAFETY: a fresh shared mapping of a file of `size` bytes; only this
        // object and the compositor (writing captured pixels) access it.
        let ptr = unsafe {
            rustix::mm::mmap(
                std::ptr::null_mut(),
                size,
                rustix::mm::ProtFlags::READ | rustix::mm::ProtFlags::WRITE,
                rustix::mm::MapFlags::SHARED,
                fd.as_fd(),
                0,
            )
        }?;
        // Nobody may shrink the file under the mappings.
        let _ = rustix::fs::fcntl_add_seals(
            &fd,
            rustix::fs::SealFlags::SHRINK | rustix::fs::SealFlags::SEAL,
        );
        Ok(ShmMemory {
            fd,
            ptr: NonNull::new(ptr.cast::<u8>()).expect("mmap never returns null"),
            size,
        })
    }

    /// The memfd.
    pub(crate) fn fd(&self) -> BorrowedFd<'_> {
        self.fd.as_fd()
    }

    /// The mapped bytes (read after the compositor's `ready`).
    pub(crate) fn bytes(&self) -> &[u8] {
        // SAFETY: the mapping holds `size` bytes for the object's lifetime;
        // the compositor wrote them before `ready` and writes nothing until
        // the buffer is attached to another frame.
        unsafe { std::slice::from_raw_parts(self.ptr.as_ptr(), self.size) }
    }
}

impl Drop for ShmMemory {
    fn drop(&mut self) {
        // SAFETY: unmapping the range mapped in `new`; no slice of it
        // outlives the object (`bytes` borrows it).
        let _ = unsafe { rustix::mm::munmap(self.ptr.as_ptr().cast(), self.size) };
    }
}

/// What backs a capture buffer.
pub(crate) enum Backing {
    /// `wl_shm`: the pixels are read on the CPU.
    Shm {
        memory: ShmMemory,
        /// `wl_shm` format code.
        format: u32,
        stride: u32,
    },
    /// An exportable Vulkan image the renderer samples.
    Dmabuf {
        texture: Texture,
        /// The first plane's fd (implicit sync fences).
        fd: OwnedFd,
        fourcc: u32,
    },
}

/// A `wl_buffer` the compositor copies frames into.
pub(crate) struct CaptureBuffer {
    pub wl_buffer: Sp<wayland::CcWlBuffer>,
    pub width: u32,
    pub height: u32,
    pub backing: Backing,
}

impl Drop for CaptureBuffer {
    fn drop(&mut self) {
        self.wl_buffer.send_destroy();
    }
}

impl CaptureBuffer {
    /// A `wl_shm` buffer (`stride`: the compositor's, else `width · 4`).
    pub(crate) fn shm(
        shm: &wayland::CcWlShm,
        width: u32,
        height: u32,
        format: u32,
        stride: Option<u32>,
    ) -> Result<CaptureBuffer, Error> {
        let bpp = shm_bytes_per_pixel(format)
            .ok_or_else(|| Error::Unsupported(format!("wl_shm format {format:#x}")))?;
        let (stride, size) = shm_layout(width, height, bpp, stride)
            .ok_or_else(|| Error::Invalid(format!("a {width}×{height} capture buffer")))?;
        let memory = ShmMemory::new(size)?;
        let pool = wayland::CcWlShmPool::new(
            shm.send_create_pool(memory.fd(), size as i32)
                .ok_or(Error::Gone)?,
        );
        let wl_buffer = pool.send_create_buffer(
            0,
            width as i32,
            height as i32,
            stride as i32,
            wayland::WlShmFormat(format),
        );
        pool.send_destroy();
        Ok(CaptureBuffer {
            wl_buffer: wayland::CcWlBuffer::new(wl_buffer.ok_or(Error::Gone)?),
            width,
            height,
            backing: Backing::Shm {
                memory,
                format,
                stride,
            },
        })
    }

    /// A dmabuf buffer: an exportable image of `fourcc` with one of
    /// `modifiers`, wrapped as a `wl_buffer` and imported into the renderer
    /// as an external texture (foreign; opaque for X formats).
    pub(crate) fn dmabuf(
        dmabuf: &linux_dmabuf_v1::CcZwpLinuxDmabufV1,
        vulkan: &hyperwm_vulkan::Context,
        renderer: &mut Renderer,
        width: u32,
        height: u32,
        fourcc: u32,
        modifiers: Vec<u64>,
    ) -> Result<CaptureBuffer, Error> {
        let info = format_info(fourcc)
            .ok_or_else(|| Error::Unsupported(format!("dmabuf format {fourcc:#x}")))?;
        let image = Image::new_exportable(
            vulkan,
            width,
            height,
            fourcc,
            &modifiers,
            vk::ImageUsageFlags::SAMPLED,
        )?;
        let exported = image.export_dmabuf()?;
        let modifier = exported.modifier;
        let params = linux_dmabuf_v1::CcZwpLinuxBufferParamsV1::new(
            dmabuf.send_create_params().ok_or(Error::Gone)?,
        );
        for (i, plane) in exported.planes.iter().enumerate() {
            params.send_add(
                plane.fd.as_fd(),
                i as u32,
                plane.offset,
                plane.stride,
                (modifier >> 32) as u32,
                (modifier & 0xffff_ffff) as u32,
            );
        }
        let wl_buffer = params.send_create_immed(
            width as i32,
            height as i32,
            fourcc,
            linux_dmabuf_v1::ZwpLinuxBufferParamsV1Flags(0),
        );
        params.send_destroy();
        let wl_buffer = wayland::CcWlBuffer::new(wl_buffer.ok_or(Error::Gone)?);
        let fd = exported
            .planes
            .into_iter()
            .next()
            .map(|p| p.fd)
            .ok_or_else(|| Error::Unsupported("a dmabuf without planes".into()))?;
        let texture = match renderer.import_external_texture(
            image,
            ExternalTextureOptions {
                foreign: true,
                opaque: !info.has_alpha,
            },
        ) {
            Ok(texture) => texture,
            Err(e) => {
                wl_buffer.send_destroy();
                return Err(e.into());
            }
        };
        Ok(CaptureBuffer {
            wl_buffer,
            width,
            height,
            backing: Backing::Dmabuf {
                texture,
                fd,
                fourcc,
            },
        })
    }

    /// Whether the buffer fits a frame of `width × height` in `format`
    /// (shm code or fourcc).
    pub(crate) fn fits(&self, width: u32, height: u32, dmabuf: bool, format: u32) -> bool {
        self.width == width
            && self.height == height
            && match &self.backing {
                Backing::Shm { format: f, .. } => !dmabuf && *f == format,
                Backing::Dmabuf { fourcc, .. } => dmabuf && *fourcc == format,
            }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ten_bit_channels_round_to_eight_bits() {
        // XRGB2101010: R = 1023, G = 512, B = 1; X = 0.
        let word: u32 = (1023 << 20) | (512 << 10) | 1;
        let rgba = to_rgba(shm_format::XRGB2101010, &word.to_le_bytes(), 1, 1, 4).unwrap();
        // round(v · 255 / 1023): 255, 128 (127.62), 0 (0.249).
        assert_eq!(rgba, [255, 128, 0, 255]);
        // ABGR2101010 with A = 2: R in the low bits.
        let word: u32 = (2 << 30) | (1 << 20) | (512 << 10) | 1023;
        let rgba = to_rgba(shm_format::ABGR2101010, &word.to_le_bytes(), 1, 1, 4).unwrap();
        assert_eq!(rgba, [255, 128, 0, 170]);
    }

    #[test]
    fn shm_layouts_from_hostile_sizes_are_refused() {
        // The compositor names the size; `width · 4` overflowed a u32 (a
        // panic in debug builds) before it was checked.
        assert_eq!(shm_layout(0x4000_0001, 1, 4, None), None);
        assert_eq!(shm_layout(u32::MAX, u32::MAX, 4, Some(u32::MAX)), None);
        assert_eq!(shm_layout(0, 10, 4, None), None);
        assert_eq!(shm_layout(10, 0, 4, None), None);
        // wl_shm.create_pool takes an int size.
        assert_eq!(shm_layout(32768, 16385, 4, None), None);
        assert_eq!(shm_layout(16, 2, 4, None), Some((64, 128)));
        // A wider stride is kept, a narrower one is the row.
        assert_eq!(shm_layout(16, 2, 4, Some(80)), Some((80, 160)));
        assert_eq!(shm_layout(16, 2, 4, Some(8)), Some((64, 128)));
    }

    #[test]
    fn eight_bit_formats_keep_their_bytes() {
        let px = [10u8, 20, 30, 40];
        assert_eq!(
            to_rgba(shm_format::ARGB8888, &px, 1, 1, 4).unwrap(),
            [30, 20, 10, 40]
        );
        assert_eq!(
            to_rgba(shm_format::XRGB8888, &px, 1, 1, 4).unwrap(),
            [30, 20, 10, 255]
        );
        assert_eq!(
            to_rgba(shm_format::ABGR8888, &px, 1, 1, 4).unwrap(),
            [10, 20, 30, 40]
        );
        // A stride wider than the row.
        let data = [1u8, 2, 3, 4, 0, 0, 0, 0, 5, 6, 7, 8];
        assert_eq!(
            to_rgba(shm_format::XBGR8888, &data, 1, 2, 8).unwrap(),
            [1, 2, 3, 255, 5, 6, 7, 255]
        );
        assert!(to_rgba(0x1234, &px, 1, 1, 4).is_none());
        assert!(to_rgba(shm_format::XRGB8888, &px, 2, 1, 8).is_none());
    }
}
