// Ported from Mesa 26.2.0-devel (MIT):
//   src/vulkan/wsi/wsi_common_wayland.c (wsi_wl_alloc_image_shm, the
//   WSI_WL_BUFFER_SHM_MEMCPY copy in wsi_wl_swapchain_queue_present)
// See LICENSES/MIT-mesa.txt.
//
// PORT: the anonymous file is a memfd (Mesa's os_create_anonymous_file
//       uses memfd_create first as well); rows are copied one by one, since
//       the host-visible image's row pitch may exceed the pool's stride.

use std::io;
use std::os::fd::{AsFd, BorrowedFd, OwnedFd};
use std::ptr::NonNull;

/// A shared memory buffer for `wl_shm`: a memfd mapped read-write.
pub(crate) struct ShmMemory {
    fd: OwnedFd,
    ptr: NonNull<u8>,
    size: usize,
}

impl ShmMemory {
    /// Creates a memfd of `size` bytes and maps it (`MAP_SHARED`).
    pub(crate) fn new(size: usize) -> io::Result<ShmMemory> {
        let fd = rustix::fs::memfd_create(
            "hypertk-shm",
            rustix::fs::MemfdFlags::CLOEXEC | rustix::fs::MemfdFlags::ALLOW_SEALING,
        )?;
        rustix::fs::ftruncate(&fd, size as u64)?;
        // SAFETY: a fresh shared mapping of a file of `size` bytes that only
        // this object and the compositor access.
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
        // Nobody may shrink the file under the compositor's mapping.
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

    /// Copies `height` rows of `row_bytes` bytes from `src` (rows `pitch`
    /// apart) into the buffer (rows `stride` apart).
    pub(crate) fn copy_rows(
        &mut self,
        src: &[u8],
        pitch: usize,
        stride: usize,
        row_bytes: usize,
        height: usize,
    ) {
        assert!(stride * height <= self.size, "shm buffer too small");
        // SAFETY: the mapping holds `size` bytes, writable, owned by this
        // object; the compositor only reads it after the commit.
        let dst = unsafe { std::slice::from_raw_parts_mut(self.ptr.as_ptr(), self.size) };
        for y in 0..height {
            let from = &src[y * pitch..y * pitch + row_bytes];
            dst[y * stride..y * stride + row_bytes].copy_from_slice(from);
        }
    }
}

impl Drop for ShmMemory {
    fn drop(&mut self) {
        // SAFETY: unmapping the range mapped in `new`; no reference into it
        // outlives `&mut self` borrows.
        let _ = unsafe { rustix::mm::munmap(self.ptr.as_ptr().cast(), self.size) };
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn rows_are_copied_with_their_pitch() {
        let mut shm = ShmMemory::new(2 * 8).unwrap();
        // Two rows of 8 bytes from a source with a 12-byte pitch.
        let src: Vec<u8> = (0..24).collect();
        shm.copy_rows(&src, 12, 8, 8, 2);
        let mut back = vec![0u8; 16];
        rustix::io::pread(shm.fd(), &mut back, 0).unwrap();
        assert_eq!(&back[..8], &src[..8]);
        assert_eq!(&back[8..], &src[12..20]);
    }
}
