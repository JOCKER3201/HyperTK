// HyperTK, no upstream counterpart.
//! Vulkan context for HyperTK: device by DRM node, memory, dmabuf images, synchronisation.
//!
//! HyperTK, no upstream counterpart (Mesa's WSI parts are ported in
//! `hypertk-present`). The public interface is fixed in docs/API.md,
//! section 4.
//!
//! Vulkan 1.3 is required (dynamic rendering, synchronization2, timeline
//! semaphores). [`Context`] is `Send + Sync` (an `Arc`): a video decoder may
//! use it from a worker thread with its own queue. Raw Vulkan is written
//! with the re-exported [`ash`].

#![deny(unsafe_op_in_unsafe_fn)]

pub mod command;
pub mod context;
pub mod drm;
pub mod error;
pub mod format;
pub mod image;
mod memory;
pub mod static_tls;
pub mod sync;
pub mod testing;

pub use ash;
pub use ash::vk;
pub use command::CommandPool;
pub use context::{
    Context, ContextOptions, DeviceInfo, Extensions, ModifierProperties, Queue,
    default_pipeline_cache_path,
};
pub use drm::{DrmDevice, DrmNode, Syncobj};
pub use error::{Error, Result};
pub use image::{Buffer, Dmabuf, DmabufPlane, Image, ImageDesc};
pub use sync::{BinarySemaphore, Fence, TimelineSemaphore};
