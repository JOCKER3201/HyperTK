//! HyperTK, no upstream counterpart: command pools and one-shot submissions.

use std::sync::Mutex;

use ash::vk;

use crate::context::Context;
use crate::error::Result;
use crate::sync::Fence;

/// A command pool of one queue family. One thread records; allocation and
/// freeing are serialised with a mutex (the pool is externally
/// synchronised in Vulkan).
pub struct CommandPool {
    /// The pool.
    pub raw: vk::CommandPool,
    lock: Mutex<()>,
    _ctx: Context,
}

impl Drop for CommandPool {
    fn drop(&mut self) {
        // SAFETY: the owner keeps the pool alive while its buffers execute.
        unsafe { self._ctx.device().destroy_command_pool(self.raw, None) };
    }
}

impl CommandPool {
    /// Creates a pool whose buffers can be reset individually.
    pub fn new(ctx: &Context, queue_family: u32) -> Result<CommandPool> {
        let info = vk::CommandPoolCreateInfo::default()
            .flags(vk::CommandPoolCreateFlags::RESET_COMMAND_BUFFER)
            .queue_family_index(queue_family);
        // SAFETY: valid creation info.
        let raw = unsafe { ctx.device().create_command_pool(&info, None)? };
        Ok(CommandPool {
            raw,
            lock: Mutex::new(()),
            _ctx: ctx.clone(),
        })
    }

    /// Allocates a primary command buffer.
    pub fn allocate(&self) -> Result<vk::CommandBuffer> {
        let info = vk::CommandBufferAllocateInfo::default()
            .command_pool(self.raw)
            .level(vk::CommandBufferLevel::PRIMARY)
            .command_buffer_count(1);
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: the pool is externally synchronised by `lock`.
        Ok(unsafe { self._ctx.device().allocate_command_buffers(&info)? }[0])
    }

    /// Frees command buffers.
    pub fn free(&self, buffers: &[vk::CommandBuffer]) {
        if buffers.is_empty() {
            return;
        }
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: the buffers belong to this pool and no longer execute; the
        // pool is externally synchronised by `lock`.
        unsafe { self._ctx.device().free_command_buffers(self.raw, buffers) };
    }
}

/// Records with `record`, submits to the graphics queue and waits (uploads,
/// readbacks, tests).
pub fn one_shot<R>(ctx: &Context, record: impl FnOnce(vk::CommandBuffer) -> R) -> Result<R> {
    let queue = ctx.graphics_queue();
    let pool = CommandPool::new(ctx, queue.family())?;
    let cmd = pool.allocate()?;
    let device = ctx.device();
    let begin =
        vk::CommandBufferBeginInfo::default().flags(vk::CommandBufferUsageFlags::ONE_TIME_SUBMIT);
    // SAFETY: a fresh command buffer of `pool`.
    unsafe { device.begin_command_buffer(cmd, &begin)? };
    let result = record(cmd);
    // SAFETY: recording was begun above.
    unsafe { device.end_command_buffer(cmd)? };
    let fence = Fence::new(ctx, false)?;
    let cmd_info = [vk::CommandBufferSubmitInfo::default().command_buffer(cmd)];
    let submit = [vk::SubmitInfo2::default().command_buffer_infos(&cmd_info)];
    queue.submit(&submit, fence.raw)?;
    fence.wait(None)?;
    Ok(result)
}
