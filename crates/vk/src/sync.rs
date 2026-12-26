//! HyperTK, no upstream counterpart: semaphores and fences.

use std::os::fd::{FromRawFd, IntoRawFd, OwnedFd};
use std::time::Duration;

use ash::vk;

use crate::context::Context;
use crate::error::{Error, Result};

/// A Vulkan timeout in nanoseconds (`u64::MAX`: forever).
fn timeout_ns(timeout: Option<Duration>) -> u64 {
    timeout.map_or(u64::MAX, |t| {
        u64::try_from(t.as_nanos()).unwrap_or(u64::MAX)
    })
}

/// A timeline semaphore (CPU-side tracking of submissions).
pub struct TimelineSemaphore {
    /// The semaphore.
    pub raw: vk::Semaphore,
    _ctx: Context,
}

impl Drop for TimelineSemaphore {
    fn drop(&mut self) {
        // SAFETY: the owner keeps the semaphore alive while the GPU uses it.
        unsafe { self._ctx.device().destroy_semaphore(self.raw, None) };
    }
}

impl TimelineSemaphore {
    /// Creates one with `initial` as its value.
    pub fn new(ctx: &Context, initial: u64) -> Result<TimelineSemaphore> {
        let mut type_info = vk::SemaphoreTypeCreateInfo::default()
            .semaphore_type(vk::SemaphoreType::TIMELINE)
            .initial_value(initial);
        let info = vk::SemaphoreCreateInfo::default().push_next(&mut type_info);
        // SAFETY: valid creation info; timeline semaphores are enabled.
        let raw = unsafe { ctx.device().create_semaphore(&info, None)? };
        Ok(TimelineSemaphore {
            raw,
            _ctx: ctx.clone(),
        })
    }

    /// The current value.
    pub fn value(&self) -> Result<u64> {
        // SAFETY: a timeline semaphore of this device.
        Ok(unsafe { self._ctx.device().get_semaphore_counter_value(self.raw)? })
    }

    /// Waits for `value`; `Ok(false)` on timeout, `None` waits forever.
    pub fn wait(&self, value: u64, timeout: Option<Duration>) -> Result<bool> {
        let semaphores = [self.raw];
        let values = [value];
        let info = vk::SemaphoreWaitInfo::default()
            .semaphores(&semaphores)
            .values(&values);
        // SAFETY: a timeline semaphore of this device.
        match unsafe {
            self._ctx
                .device()
                .wait_semaphores(&info, timeout_ns(timeout))
        } {
            Ok(()) => Ok(true),
            Err(vk::Result::TIMEOUT) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    /// Signals `value` from the CPU.
    pub fn signal(&self, value: u64) -> Result<()> {
        let info = vk::SemaphoreSignalInfo::default()
            .semaphore(self.raw)
            .value(value);
        // SAFETY: a timeline semaphore of this device; the value must grow,
        // which the driver validates.
        unsafe { self._ctx.device().signal_semaphore(&info)? };
        Ok(())
    }
}

/// A binary semaphore, optionally exportable as a sync file
/// (`VK_EXTERNAL_SEMAPHORE_HANDLE_TYPE_SYNC_FD_BIT`).
pub struct BinarySemaphore {
    /// The semaphore.
    pub raw: vk::Semaphore,
    _ctx: Context,
}

impl Drop for BinarySemaphore {
    fn drop(&mut self) {
        // SAFETY: the owner keeps the semaphore alive while the GPU uses it.
        unsafe { self._ctx.device().destroy_semaphore(self.raw, None) };
    }
}

impl BinarySemaphore {
    /// Creates one; `exportable` requires [`crate::Extensions::semaphore_sync_fd`].
    pub fn new(ctx: &Context, exportable: bool) -> Result<BinarySemaphore> {
        if exportable && !ctx.extensions().semaphore_sync_fd {
            return Err(Error::Missing(
                "VK_KHR_external_semaphore_fd with SYNC_FD".into(),
            ));
        }
        let mut export = vk::ExportSemaphoreCreateInfo::default()
            .handle_types(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
        let mut info = vk::SemaphoreCreateInfo::default();
        if exportable {
            info = info.push_next(&mut export);
        }
        // SAFETY: valid creation info.
        let raw = unsafe { ctx.device().create_semaphore(&info, None)? };
        Ok(BinarySemaphore {
            raw,
            _ctx: ctx.clone(),
        })
    }

    fn loader(&self) -> Result<&ash::khr::external_semaphore_fd::Device> {
        self._ctx
            .external_semaphore_fd()
            .ok_or_else(|| Error::Missing("VK_KHR_external_semaphore_fd with SYNC_FD".into()))
    }

    /// `vkGetSemaphoreFdKHR` (`SYNC_FD`): call after the submission that
    /// signals it; the semaphore is unsignalled afterwards (copy
    /// transference). Fails with [`Error::Unsupported`] when the driver
    /// reports the payload as already signalled (fd -1, which software
    /// drivers do); [`BinarySemaphore::try_export_sync_file`] reports that
    /// case as `None`.
    pub fn export_sync_file(&self) -> Result<OwnedFd> {
        self.try_export_sync_file()?.ok_or_else(|| {
            Error::Unsupported("the driver exported an already signalled semaphore as -1".into())
        })
    }

    /// As [`BinarySemaphore::export_sync_file`], with `None` when the payload
    /// was already signalled (the spec allows fd -1 for `SYNC_FD`): nothing
    /// is left to wait for.
    pub fn try_export_sync_file(&self) -> Result<Option<OwnedFd>> {
        let info = vk::SemaphoreGetFdInfoKHR::default()
            .semaphore(self.raw)
            .handle_type(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
        // SAFETY: the semaphore was created exportable as SYNC_FD (else the
        // driver reports an error).
        let fd = unsafe { self.loader()?.get_semaphore_fd(&info)? };
        if fd < 0 {
            return Ok(None);
        }
        // SAFETY: the driver returned a new fd that we own.
        Ok(Some(unsafe { OwnedFd::from_raw_fd(fd) }))
    }

    /// `vkImportSemaphoreFdKHR` (`SYNC_FD`, temporary): the next wait on the
    /// semaphore waits for the sync file.
    pub fn import_sync_file(&self, fd: OwnedFd) -> Result<()> {
        let raw_fd = std::os::fd::AsRawFd::as_raw_fd(&fd);
        let info = vk::ImportSemaphoreFdInfoKHR::default()
            .semaphore(self.raw)
            .flags(vk::SemaphoreImportFlags::TEMPORARY)
            .handle_type(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD)
            .fd(raw_fd);
        // SAFETY: a sync file fd; on success the driver owns it.
        unsafe { self.loader()?.import_semaphore_fd(&info)? };
        let _ = fd.into_raw_fd();
        Ok(())
    }
}

/// A fence.
pub struct Fence {
    /// The fence.
    pub raw: vk::Fence,
    _ctx: Context,
}

impl Drop for Fence {
    fn drop(&mut self) {
        // SAFETY: the owner keeps the fence alive while a submission uses it.
        unsafe { self._ctx.device().destroy_fence(self.raw, None) };
    }
}

impl Fence {
    /// Creates one, signalled or not.
    pub fn new(ctx: &Context, signaled: bool) -> Result<Fence> {
        let flags = if signaled {
            vk::FenceCreateFlags::SIGNALED
        } else {
            vk::FenceCreateFlags::empty()
        };
        let info = vk::FenceCreateInfo::default().flags(flags);
        // SAFETY: valid creation info.
        let raw = unsafe { ctx.device().create_fence(&info, None)? };
        Ok(Fence {
            raw,
            _ctx: ctx.clone(),
        })
    }

    /// Waits; `Ok(false)` on timeout, `None` waits forever.
    pub fn wait(&self, timeout: Option<Duration>) -> Result<bool> {
        // SAFETY: a fence of this device.
        match unsafe {
            self._ctx
                .device()
                .wait_for_fences(&[self.raw], true, timeout_ns(timeout))
        } {
            Ok(()) => Ok(true),
            Err(vk::Result::TIMEOUT) => Ok(false),
            Err(e) => Err(e.into()),
        }
    }

    /// Whether it is signalled.
    pub fn is_signaled(&self) -> Result<bool> {
        // SAFETY: a fence of this device.
        Ok(unsafe { self._ctx.device().get_fence_status(self.raw)? })
    }

    /// Unsignals it.
    pub fn reset(&self) -> Result<()> {
        // SAFETY: a fence of this device that no pending submission uses
        // (the caller's contract).
        unsafe { self._ctx.device().reset_fences(&[self.raw])? };
        Ok(())
    }
}
