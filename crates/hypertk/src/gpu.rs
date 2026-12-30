//! HyperTK, no upstream counterpart: the one place where the `hypertk` crate
//! names its Vulkan core (`docs/EMBEDDED.md`, section 3.3).
//!
//! The core is hyperwm-vulkan, the crate HyperWM draws with too: this module
//! re-exports it as `vulkan` (`hypertk::vk`) with the names the rest of the
//! crate uses (`Context`, `ContextOptions`, `Error`, `vk`), and finds the
//! embedded shell's context on the compositor's device.

use std::io;

use hyperwm_embed::render::VulkanDevice;
use hyperwm_vulkan::ExternalDevice;

pub use hyperwm_vulkan as vulkan;
pub use hyperwm_vulkan::vk;
pub use hyperwm_vulkan::{Context, ContextOptions, Error};

/// The compositor's device as a context of this crate's Vulkan core: a clone
/// of the compositor's own context (`Context::find`), which shares its
/// queue lock, memory allocator and pipeline cache and never creates a
/// second device; section 3.4.
///
/// The shell and HyperWM link one copy of hyperwm-vulkan, so the context
/// that created the compositor's device is found. A device created
/// elsewhere (another copy of the crate, other code) would have to be
/// adopted from its raw handles ([`Context::adopt`]): the handles are
/// checked as adoption needs them ([`adoptable`]: no null handle, timeline
/// semaphores enabled), and the adopted context never destroys the device.
pub fn context_for_host(device: &VulkanDevice) -> Result<Context, crate::Error> {
    if let Some(context) = Context::find(device.device) {
        return Ok(context);
    }
    adopt(device)
}

/// `device` adopted from its raw handles, without looking for the context
/// that created it.
fn adopt(device: &VulkanDevice) -> Result<Context, crate::Error> {
    let external = adoptable(device)?;
    // SAFETY: hyperwm-embed's contract (`render::VulkanDevice`) keeps the
    // handles valid and belonging together for as long as the shell runs,
    // names the loader entry point, API version, features and extensions the
    // compositor created them with, and keeps every use of the shared queue
    // on the compositor's thread, which is the thread the shell runs on.
    #[allow(unsafe_code)]
    let context = unsafe { Context::adopt(&external) }?;
    Ok(context)
}

/// The raw handles of `device` as [`Context::adopt`] takes them, or why it
/// cannot be adopted: a null handle, or timeline semaphores not enabled
/// (every context of hyperwm-vulkan waits on timeline semaphores).
fn adoptable(device: &VulkanDevice) -> Result<ExternalDevice, crate::Error> {
    if device.instance == vk::Instance::null()
        || device.physical_device == vk::PhysicalDevice::null()
        || device.device == vk::Device::null()
        || device.queue == vk::Queue::null()
    {
        return Err(unsupported(
            "the compositor's Vulkan device has a null handle",
        ));
    }
    if !device.timeline_semaphores {
        return Err(unsupported(
            "the compositor's Vulkan device does not enable timeline semaphores",
        ));
    }
    Ok(ExternalDevice {
        get_instance_proc_addr: device.get_instance_proc_addr,
        instance: device.instance,
        physical_device: device.physical_device,
        device: device.device,
        api_version: device.api_version,
        instance_extensions: device.instance_extensions.clone(),
        device_extensions: device.device_extensions.clone(),
        queue_family_index: device.queue_family_index,
        queue_index: device.queue_index,
        queue: device.queue,
    })
}

fn unsupported(message: &str) -> crate::Error {
    crate::Error::Io(io::Error::new(io::ErrorKind::Unsupported, message))
}

#[cfg(test)]
mod tests {
    use std::ffi::{CString, c_char};

    use vk::Handle;

    use super::*;

    /// A loader entry point that resolves nothing: the handles of these
    /// cases are never called through.
    extern "system" fn resolve_nothing(
        _instance: vk::Instance,
        _name: *const c_char,
    ) -> vk::PFN_vkVoidFunction {
        None
    }

    /// A device with made-up, non-null handles that no context created.
    fn foreign_device() -> VulkanDevice {
        let mut device = VulkanDevice::new(
            resolve_nothing,
            vk::Instance::from_raw(0x1000),
            vk::PhysicalDevice::from_raw(0x2000),
            vk::Device::from_raw(0x3000),
            2,
            1,
            vk::Queue::from_raw(0x4000),
        );
        device.api_version = vk::API_VERSION_1_3;
        device.instance_extensions = vec![CString::from(c"VK_KHR_surface")];
        device.device_extensions = vec![CString::from(c"VK_KHR_swapchain")];
        device.timeline_semaphores = true;
        device
    }

    fn assert_unsupported(result: Result<Context, crate::Error>, needle: &str) {
        match result {
            Err(crate::Error::Io(error)) => {
                assert_eq!(error.kind(), io::ErrorKind::Unsupported, "{error}");
                assert!(error.to_string().contains(needle), "{error}");
            }
            Err(other) => panic!("expected an Unsupported I/O error, got {other}"),
            Ok(_) => panic!("expected an Unsupported I/O error, got a context"),
        }
    }

    #[test]
    fn a_foreign_device_without_timeline_semaphores_is_refused() {
        let mut device = foreign_device();
        device.timeline_semaphores = false;
        assert_unsupported(context_for_host(&device), "timeline semaphores");
    }

    #[test]
    fn a_device_with_a_null_handle_is_refused() {
        let mut device = foreign_device();
        device.queue = vk::Queue::null();
        assert_unsupported(context_for_host(&device), "null handle");
        let mut device = foreign_device();
        device.device = vk::Device::null();
        assert_unsupported(context_for_host(&device), "null handle");
    }

    #[test]
    fn adoption_takes_every_field_of_the_device() {
        let device = foreign_device();
        let external = adoptable(&device).expect("adoptable");
        assert_eq!(external.instance, device.instance);
        assert_eq!(external.physical_device, device.physical_device);
        assert_eq!(external.device, device.device);
        assert_eq!(external.api_version, vk::API_VERSION_1_3);
        assert_eq!(external.instance_extensions, device.instance_extensions);
        assert_eq!(external.device_extensions, device.device_extensions);
        assert_eq!((external.queue_family_index, external.queue_index), (2, 1));
        assert_eq!(external.queue, device.queue);
    }

    /// The found path needs a device: lavapipe runs in a child process, as in
    /// `frame::tests::render_on_lavapipe`, since the Vulkan loader reads its
    /// environment, which a multi-threaded test harness must not change.
    #[test]
    fn the_hosts_context_is_found_on_lavapipe() {
        let Some(environment) = hypertk_render::testing::lavapipe_child_environment() else {
            hypertk_render::testing::skip("lavapipe not installed");
            return;
        };
        let exe = std::env::current_exe().expect("the test binary");
        let output = std::process::Command::new(exe)
            .args([
                "gpu::tests::the_hosts_context_is_found_child",
                "--exact",
                "--ignored",
                "--nocapture",
                "--test-threads=1",
            ])
            .env_clear()
            .envs(environment.set)
            .env("HYPERTK_GPU_FIND_CHILD", "1")
            .output()
            .expect("run the child");
        let stdout = String::from_utf8_lossy(&output.stdout);
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert!(
            output.status.success(),
            "the child failed:\n{stdout}\n{stderr}"
        );
        assert!(stdout.contains("1 passed"), "{stdout}");
        if stdout.contains("skipped") {
            println!("skipped: no lavapipe device");
        } else {
            assert!(stdout.contains("context for host: ok"), "{stdout}");
        }
    }

    #[test]
    #[ignore = "run by the_hosts_context_is_found_on_lavapipe in a child process with lavapipe's environment"]
    fn the_hosts_context_is_found_child() {
        if std::env::var_os("HYPERTK_GPU_FIND_CHILD").is_none_or(|v| v != "1") {
            return;
        }
        let host = match Context::new(&hypertk_render::testing::context_options(
            "hypertk gpu tests",
        )) {
            Ok(context) => context,
            Err(e) => {
                println!("skipped: no Vulkan device ({e})");
                return;
            }
        };
        let external = host.external_device();
        let mut device = VulkanDevice::new(
            external.get_instance_proc_addr,
            external.instance,
            external.physical_device,
            external.device,
            external.queue_family_index,
            external.queue_index,
            external.queue,
        );
        device.api_version = external.api_version;
        device.instance_extensions = external.instance_extensions.clone();
        device.device_extensions = external.device_extensions.clone();
        device.timeline_semaphores = true;

        let found = context_for_host(&device).expect("the host's context is found");
        assert!(found.same_device(&host), "a clone of the host's context");
        assert!(found.owns_device(), "the found clone is the owner itself");

        // The clone shares the allocator: memory taken through it shows in
        // the host's statistics.
        let before = host.memory_stats();
        let buffer =
            vulkan::Buffer::new(&found, 64 * 1024, vk::BufferUsageFlags::TRANSFER_SRC, true)
                .expect("buffer");
        assert_ne!(host.memory_stats(), before, "one allocator");
        drop(buffer);

        drop(found);

        // A device no context of this process created is adopted: the same
        // device here, since adoption needs valid handles. The adopted
        // context does not own the device and draws through the same queue.
        let adopted = adopt(&device).expect("the host's device is adopted");
        assert!(!adopted.owns_device(), "an adopted context owns nothing");
        let buffer = vulkan::Buffer::new(
            &adopted,
            64 * 1024,
            vk::BufferUsageFlags::TRANSFER_SRC,
            true,
        )
        .expect("buffer on the adopted context");
        drop(buffer);
        adopted.wait_idle().expect("wait for the shared queue");
        drop(adopted);

        // Once the host's context is gone, its device is no longer found.
        drop(host);
        assert!(Context::find(device.device).is_none(), "the device is gone");
        println!("context for host: ok");
    }
}
