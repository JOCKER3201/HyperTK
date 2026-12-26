//! HyperTK, no upstream counterpart: instance, physical device chosen by DRM
//! node, logical device, queues, memory types, modifiers, pipeline cache.

use std::ffi::{CStr, CString, c_char};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use ash::vk;

use crate::drm::DrmNode;
use crate::error::{Error, Result};
use crate::memory::{Allocation, Allocator, ResourceKind};

/// How to create a [`Context`].
#[derive(Clone, Debug, Default)]
pub struct ContextOptions {
    /// The application name given to the instance.
    pub application_name: String,
    /// The compositor's main device (`zwp_linux_dmabuf_feedback_v1`
    /// `main_device`); the physical device whose primary or render node
    /// (`VK_EXT_physical_device_drm`) equals it is chosen. `None`: the first
    /// discrete, then integrated, then any device.
    pub drm_node: Option<DrmNode>,
    /// Enables `VK_LAYER_KHRONOS_validation` when it is installed.
    pub validation: bool,
    /// Where the pipeline cache is loaded from and saved to; `None`: no
    /// persistent cache. Callers use `$XDG_CACHE_HOME/hypertk/`.
    pub pipeline_cache_path: Option<PathBuf>,
    /// Accepts CPU devices (lavapipe) when no other device matches.
    pub allow_software: bool,
    /// Fails instead of falling back when the dmabuf extensions are missing
    /// (`VK_EXT_external_memory_dma_buf`, `VK_KHR_external_memory_fd`,
    /// `VK_EXT_image_drm_format_modifier`, `VK_EXT_queue_family_foreign`).
    pub require_dmabuf: bool,
}

/// The default pipeline cache file: `$XDG_CACHE_HOME/hypertk/pipeline-cache.bin`
/// (`$HOME/.cache/...` when `XDG_CACHE_HOME` is unset or relative); `None`
/// without either variable.
pub fn default_pipeline_cache_path() -> Option<PathBuf> {
    let cache = std::env::var_os("XDG_CACHE_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .or_else(|| {
            std::env::var_os("HOME")
                .map(PathBuf::from)
                .filter(|p| p.is_absolute())
                .map(|home| home.join(".cache"))
        })?;
    Some(cache.join("hypertk").join("pipeline-cache.bin"))
}

/// Properties of the chosen physical device.
#[derive(Clone, Debug)]
pub struct DeviceInfo {
    /// `deviceName`.
    pub name: String,
    /// PCI vendor id.
    pub vendor_id: u32,
    /// PCI device id.
    pub device_id: u32,
    /// The driver (`VkDriverId`).
    pub driver_id: vk::DriverId,
    /// `apiVersion`.
    pub api_version: u32,
    /// `deviceUUID`, also the pipeline cache's key.
    pub device_uuid: [u8; 16],
    /// Discrete, integrated, CPU, ...
    pub device_type: vk::PhysicalDeviceType,
    /// The DRM primary node, when the device reports it.
    pub primary_node: Option<DrmNode>,
    /// The DRM render node, when the device reports it.
    pub render_node: Option<DrmNode>,
}

/// Which optional extensions were enabled.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Extensions {
    /// `VK_KHR_external_memory_fd` + `VK_EXT_external_memory_dma_buf`.
    pub dmabuf: bool,
    /// `VK_EXT_image_drm_format_modifier`.
    pub drm_format_modifier: bool,
    /// `VK_EXT_queue_family_foreign`.
    pub queue_family_foreign: bool,
    /// `VK_KHR_external_semaphore_fd` with `SYNC_FD` export and import.
    pub semaphore_sync_fd: bool,
    /// `VK_EXT_physical_device_drm`.
    pub physical_device_drm: bool,
    /// `VK_EXT_external_memory_host`.
    pub external_memory_host: bool,
}

/// One DRM format modifier a format supports
/// (`VkDrmFormatModifierProperties2EXT`).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ModifierProperties {
    /// The modifier.
    pub modifier: u64,
    /// Memory planes of an image with it.
    pub plane_count: u32,
    /// What images with it support.
    pub features: vk::FormatFeatureFlags2,
}

/// A queue; submissions are serialised with a mutex, so it can be shared.
pub struct Queue {
    raw: vk::Queue,
    family: u32,
    lock: Mutex<()>,
    device: ash::Device,
}

impl Queue {
    /// The queue family index.
    pub fn family(&self) -> u32 {
        self.family
    }

    /// The raw handle (externally synchronised: use [`Queue::submit`]).
    pub fn raw(&self) -> vk::Queue {
        self.raw
    }

    /// `vkQueueSubmit2`.
    pub fn submit(&self, submits: &[vk::SubmitInfo2<'_>], fence: vk::Fence) -> Result<()> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: the queue is externally synchronised by `lock`; the caller
        // passes valid submit structures for this device.
        unsafe { self.device.queue_submit2(self.raw, submits, fence)? };
        Ok(())
    }

    /// `vkQueueWaitIdle`.
    pub fn wait_idle(&self) -> Result<()> {
        let _guard = self.lock.lock().unwrap_or_else(|e| e.into_inner());
        // SAFETY: the queue is externally synchronised by `lock`.
        unsafe { self.device.queue_wait_idle(self.raw)? };
        Ok(())
    }
}

/// The debug messenger of the validation layer.
struct Debug {
    loader: ash::ext::debug_utils::Instance,
    messenger: vk::DebugUtilsMessengerEXT,
}

struct Inner {
    entry: ash::Entry,
    instance: ash::Instance,
    debug: Option<Debug>,
    physical_device: vk::PhysicalDevice,
    device: ash::Device,
    info: DeviceInfo,
    extensions: Extensions,
    queue: Queue,
    external_memory_fd: Option<ash::khr::external_memory_fd::Device>,
    external_semaphore_fd: Option<ash::khr::external_semaphore_fd::Device>,
    drm_format_modifier: Option<ash::ext::image_drm_format_modifier::Device>,
    buffer_device_address: bool,
    pipeline_cache: vk::PipelineCache,
    pipeline_cache_path: Option<PathBuf>,
    allocator: Mutex<Allocator>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        // SAFETY: this is the last reference to the device and instance;
        // every resource created from them holds a `Context` clone, so all
        // of them are gone. The device is idle before it is destroyed.
        unsafe {
            let _ = self.device.device_wait_idle();
            self.device
                .destroy_pipeline_cache(self.pipeline_cache, None);
            self.allocator
                .get_mut()
                .unwrap_or_else(|e| e.into_inner())
                .destroy(&self.device);
            self.device.destroy_device(None);
            if let Some(debug) = self.debug.take() {
                debug
                    .loader
                    .destroy_debug_utils_messenger(debug.messenger, None);
            }
            self.instance.destroy_instance(None);
        }
    }
}

/// The Vulkan instance and device. Cheap to clone; `Send + Sync`. The
/// device is destroyed with the last clone (after `vkDeviceWaitIdle`).
#[derive(Clone)]
pub struct Context {
    inner: Arc<Inner>,
}

impl std::fmt::Debug for Context {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Context")
            .field("device", &self.inner.info.name)
            .field("extensions", &self.inner.extensions)
            .finish()
    }
}

const VALIDATION_LAYER: &CStr = c"VK_LAYER_KHRONOS_validation";

/// What a physical device offers, gathered once while choosing.
struct Candidate {
    physical_device: vk::PhysicalDevice,
    info: DeviceInfo,
    extensions: Vec<CString>,
    queue_family: u32,
    buffer_device_address: bool,
}

impl Candidate {
    fn has(&self, name: &CStr) -> bool {
        self.extensions.iter().any(|e| e.as_c_str() == name)
    }

    fn matches_node(&self, node: DrmNode) -> bool {
        self.info.primary_node == Some(node) || self.info.render_node == Some(node)
    }
}

fn type_rank(t: vk::PhysicalDeviceType) -> u32 {
    match t {
        vk::PhysicalDeviceType::DISCRETE_GPU => 0,
        vk::PhysicalDeviceType::INTEGRATED_GPU => 1,
        vk::PhysicalDeviceType::VIRTUAL_GPU => 2,
        vk::PhysicalDeviceType::CPU => 4,
        _ => 3,
    }
}

unsafe extern "system" fn debug_callback(
    severity: vk::DebugUtilsMessageSeverityFlagsEXT,
    _types: vk::DebugUtilsMessageTypeFlagsEXT,
    data: *const vk::DebugUtilsMessengerCallbackDataEXT<'_>,
    _user: *mut std::ffi::c_void,
) -> vk::Bool32 {
    // SAFETY: the loader passes a valid callback structure whose message is
    // a NUL-terminated string (or null).
    let message = unsafe {
        data.as_ref()
            .and_then(|d| d.message_as_c_str())
            .map(|m| m.to_string_lossy().into_owned())
            .unwrap_or_default()
    };
    if severity.contains(vk::DebugUtilsMessageSeverityFlagsEXT::ERROR) {
        log::error!("{message}");
    } else if severity.contains(vk::DebugUtilsMessageSeverityFlagsEXT::WARNING) {
        log::warn!("{message}");
    } else {
        log::debug!("{message}");
    }
    vk::FALSE
}

impl Context {
    /// Loads Vulkan, creates the instance (1.3) and the device: graphics
    /// queue, synchronization2, dynamic rendering, timeline semaphores,
    /// descriptor indexing (bindless), and the optional extensions of
    /// [`Extensions`] that the device has.
    ///
    /// With [`ContextOptions::drm_node`], the device with that primary or
    /// render node is chosen; when no device reports it (a driver without
    /// `VK_EXT_physical_device_drm`), the preference order applies and a
    /// warning is logged.
    pub fn new(options: &ContextOptions) -> Result<Context> {
        // Drivers with initial-exec TLS land in the padding of the static
        // TLS area that this guarantees (see `static_tls`).
        crate::static_tls::reserve();
        // SAFETY: loading the system's Vulkan loader runs its initialisers;
        // that is the documented way to use Vulkan without linking it.
        let entry = unsafe { ash::Entry::load() }.map_err(|e| Error::Loader(e.to_string()))?;
        // SAFETY: plain query of the loader.
        let instance_version =
            unsafe { entry.try_enumerate_instance_version()? }.unwrap_or(vk::API_VERSION_1_0);
        if instance_version < vk::API_VERSION_1_3 {
            return Err(Error::Missing(format!(
                "the Vulkan loader supports {}.{}, 1.3 is required",
                vk::api_version_major(instance_version),
                vk::api_version_minor(instance_version)
            )));
        }

        let (instance, debug) = create_instance(&entry, options)?;
        // From here on, the instance must be destroyed on failure.
        match Self::create_device(entry.clone(), instance.clone(), debug, options) {
            Ok(ctx) => Ok(ctx),
            Err((e, debug)) => {
                // SAFETY: nothing else was created from the instance (or it
                // was destroyed again before returning the error).
                unsafe {
                    if let Some(debug) = debug {
                        debug
                            .loader
                            .destroy_debug_utils_messenger(debug.messenger, None);
                    }
                    instance.destroy_instance(None);
                }
                Err(e)
            }
        }
    }

    fn create_device(
        entry: ash::Entry,
        instance: ash::Instance,
        debug: Option<Debug>,
        options: &ContextOptions,
    ) -> std::result::Result<Context, (Error, Option<Debug>)> {
        let candidate = match choose_device(&instance, options) {
            Ok(c) => c,
            Err(e) => return Err((e, debug)),
        };

        let wants = |name: &CStr| candidate.has(name);
        let mut enabled: Vec<&CStr> = Vec::new();
        let mut extensions = Extensions::default();
        if wants(ash::khr::external_memory_fd::NAME)
            && wants(ash::ext::external_memory_dma_buf::NAME)
        {
            enabled.push(ash::khr::external_memory_fd::NAME);
            enabled.push(ash::ext::external_memory_dma_buf::NAME);
            extensions.dmabuf = true;
        }
        if extensions.dmabuf && wants(ash::ext::image_drm_format_modifier::NAME) {
            enabled.push(ash::ext::image_drm_format_modifier::NAME);
            extensions.drm_format_modifier = true;
        }
        if wants(ash::ext::queue_family_foreign::NAME) {
            enabled.push(ash::ext::queue_family_foreign::NAME);
            extensions.queue_family_foreign = true;
        }
        if wants(ash::khr::external_semaphore_fd::NAME)
            && semaphore_supports_sync_fd(&instance, candidate.physical_device)
        {
            enabled.push(ash::khr::external_semaphore_fd::NAME);
            extensions.semaphore_sync_fd = true;
        }
        if wants(ash::ext::physical_device_drm::NAME) {
            enabled.push(ash::ext::physical_device_drm::NAME);
            extensions.physical_device_drm = true;
        }
        if wants(ash::ext::external_memory_host::NAME) {
            enabled.push(ash::ext::external_memory_host::NAME);
            extensions.external_memory_host = true;
        }
        if options.require_dmabuf
            && !(extensions.dmabuf
                && extensions.drm_format_modifier
                && extensions.queue_family_foreign)
        {
            return Err((
                Error::Missing(format!(
                    "{} lacks the dmabuf extensions (VK_EXT_external_memory_dma_buf, \
                     VK_KHR_external_memory_fd, VK_EXT_image_drm_format_modifier, \
                     VK_EXT_queue_family_foreign)",
                    candidate.info.name
                )),
                debug,
            ));
        }

        let mut features12 = vk::PhysicalDeviceVulkan12Features::default()
            .timeline_semaphore(true)
            .descriptor_indexing(true)
            .descriptor_binding_partially_bound(true)
            .descriptor_binding_sampled_image_update_after_bind(true)
            .runtime_descriptor_array(true)
            .shader_sampled_image_array_non_uniform_indexing(true)
            .buffer_device_address(candidate.buffer_device_address);
        let mut features13 = vk::PhysicalDeviceVulkan13Features::default()
            .dynamic_rendering(true)
            .synchronization2(true);
        let priorities = [1.0f32];
        let queue_info = [vk::DeviceQueueCreateInfo::default()
            .queue_family_index(candidate.queue_family)
            .queue_priorities(&priorities)];
        let extension_ptrs: Vec<*const c_char> = enabled.iter().map(|e| e.as_ptr()).collect();
        let device_info = vk::DeviceCreateInfo::default()
            .queue_create_infos(&queue_info)
            .enabled_extension_names(&extension_ptrs)
            .push_next(&mut features12)
            .push_next(&mut features13);
        // SAFETY: the physical device belongs to the instance; the enabled
        // extensions and features were checked to be supported.
        let device = match unsafe {
            instance.create_device(candidate.physical_device, &device_info, None)
        } {
            Ok(d) => d,
            Err(e) => return Err((e.into(), debug)),
        };
        // SAFETY: queue 0 of the family was requested at device creation.
        let raw_queue = unsafe { device.get_device_queue(candidate.queue_family, 0) };
        let queue = Queue {
            raw: raw_queue,
            family: candidate.queue_family,
            lock: Mutex::new(()),
            device: device.clone(),
        };

        // SAFETY: plain query of a valid physical device.
        let memory_properties =
            unsafe { instance.get_physical_device_memory_properties(candidate.physical_device) };
        let allocator = Allocator::new(memory_properties, candidate.buffer_device_address);

        let pipeline_cache_path = options.pipeline_cache_path.clone();
        let initial = pipeline_cache_path
            .as_deref()
            .and_then(|p| load_pipeline_cache(p, &candidate.info));
        let cache_info =
            vk::PipelineCacheCreateInfo::default().initial_data(initial.as_deref().unwrap_or(&[]));
        // SAFETY: the initial data was validated against this device's UUID;
        // drivers validate their own header as well.
        let pipeline_cache = match unsafe { device.create_pipeline_cache(&cache_info, None) } {
            Ok(c) => c,
            Err(_) => {
                // A rejected cache file: start empty.
                let empty = vk::PipelineCacheCreateInfo::default();
                // SAFETY: as above, without initial data.
                match unsafe { device.create_pipeline_cache(&empty, None) } {
                    Ok(c) => c,
                    Err(e) => {
                        // SAFETY: nothing was created from the device yet.
                        unsafe { device.destroy_device(None) };
                        return Err((e.into(), debug));
                    }
                }
            }
        };

        let external_memory_fd = extensions
            .dmabuf
            .then(|| ash::khr::external_memory_fd::Device::new(&instance, &device));
        let external_semaphore_fd = extensions
            .semaphore_sync_fd
            .then(|| ash::khr::external_semaphore_fd::Device::new(&instance, &device));
        let drm_format_modifier = extensions
            .drm_format_modifier
            .then(|| ash::ext::image_drm_format_modifier::Device::new(&instance, &device));

        log::info!(
            "Vulkan device: {} ({:?}), {:?}",
            candidate.info.name,
            candidate.info.device_type,
            extensions
        );
        Ok(Context {
            inner: Arc::new(Inner {
                entry,
                instance,
                debug,
                physical_device: candidate.physical_device,
                device,
                info: candidate.info,
                extensions,
                queue,
                external_memory_fd,
                external_semaphore_fd,
                drm_format_modifier,
                buffer_device_address: candidate.buffer_device_address,
                pipeline_cache,
                pipeline_cache_path,
                allocator: Mutex::new(allocator),
            }),
        })
    }

    /// The loader.
    pub fn entry(&self) -> &ash::Entry {
        &self.inner.entry
    }

    /// The instance.
    pub fn instance(&self) -> &ash::Instance {
        &self.inner.instance
    }

    /// The physical device.
    pub fn physical_device(&self) -> vk::PhysicalDevice {
        self.inner.physical_device
    }

    /// The logical device.
    pub fn device(&self) -> &ash::Device {
        &self.inner.device
    }

    /// Properties of the physical device.
    pub fn info(&self) -> &DeviceInfo {
        &self.inner.info
    }

    /// The optional extensions that are enabled.
    pub fn extensions(&self) -> Extensions {
        self.inner.extensions
    }

    /// The graphics (and compute and transfer) queue.
    pub fn graphics_queue(&self) -> &Queue {
        &self.inner.queue
    }

    /// `VK_KHR_external_memory_fd` functions (when [`Extensions::dmabuf`]).
    pub fn external_memory_fd(&self) -> Option<&ash::khr::external_memory_fd::Device> {
        self.inner.external_memory_fd.as_ref()
    }

    /// `VK_KHR_external_semaphore_fd` functions.
    pub fn external_semaphore_fd(&self) -> Option<&ash::khr::external_semaphore_fd::Device> {
        self.inner.external_semaphore_fd.as_ref()
    }

    /// `VK_EXT_image_drm_format_modifier` functions.
    pub fn drm_format_modifier(&self) -> Option<&ash::ext::image_drm_format_modifier::Device> {
        self.inner.drm_format_modifier.as_ref()
    }

    /// A memory type in `type_bits` with all of `properties`.
    pub fn memory_type_index(
        &self,
        type_bits: u32,
        properties: vk::MemoryPropertyFlags,
    ) -> Option<u32> {
        self.allocator()
            .find_type(type_bits, properties, vk::MemoryPropertyFlags::empty())
    }

    /// The DRM format modifiers `format` supports with `features` (empty
    /// without [`Extensions::drm_format_modifier`]).
    pub fn format_modifiers(
        &self,
        format: vk::Format,
        features: vk::FormatFeatureFlags2,
    ) -> Vec<ModifierProperties> {
        if !self.inner.extensions.drm_format_modifier {
            return Vec::new();
        }
        let instance = &self.inner.instance;
        let pd = self.inner.physical_device;
        let mut list = vk::DrmFormatModifierPropertiesList2EXT::default();
        {
            let mut props = vk::FormatProperties2::default().push_next(&mut list);
            // SAFETY: valid query; the list has no array yet, so only the
            // count is written.
            unsafe { instance.get_physical_device_format_properties2(pd, format, &mut props) };
        }
        let count = list.drm_format_modifier_count as usize;
        if count == 0 {
            return Vec::new();
        }
        let mut entries = vec![vk::DrmFormatModifierProperties2EXT::default(); count];
        let mut list = vk::DrmFormatModifierPropertiesList2EXT::default()
            .drm_format_modifier_properties(&mut entries);
        {
            let mut props = vk::FormatProperties2::default().push_next(&mut list);
            // SAFETY: the array holds `count` entries.
            unsafe { instance.get_physical_device_format_properties2(pd, format, &mut props) };
        }
        let written = (list.drm_format_modifier_count as usize).min(count);
        entries[..written]
            .iter()
            .filter(|e| e.drm_format_modifier_tiling_features.contains(features))
            .map(|e| ModifierProperties {
                modifier: e.drm_format_modifier,
                plane_count: e.drm_format_modifier_plane_count,
                features: e.drm_format_modifier_tiling_features,
            })
            .collect()
    }

    /// Whether an image of `format` with `modifier`, `usage` and `extent`
    /// can be created and exported as a dmabuf
    /// (`vkGetPhysicalDeviceImageFormatProperties2` with the modifier and
    /// external memory info). Without [`Extensions::drm_format_modifier`],
    /// only `DRM_FORMAT_MOD_LINEAR` can be supported (linear tiling).
    pub fn supports_dmabuf_image(
        &self,
        format: vk::Format,
        modifier: u64,
        usage: vk::ImageUsageFlags,
        extent: vk::Extent2D,
    ) -> bool {
        if !self.inner.extensions.dmabuf {
            return false;
        }
        let modifier_ext = self.inner.extensions.drm_format_modifier;
        if !modifier_ext && modifier != crate::format::DRM_FORMAT_MOD_LINEAR {
            return false;
        }
        let mut modifier_info = vk::PhysicalDeviceImageDrmFormatModifierInfoEXT::default()
            .drm_format_modifier(modifier)
            .sharing_mode(vk::SharingMode::EXCLUSIVE);
        let mut external_info = vk::PhysicalDeviceExternalImageFormatInfo::default()
            .handle_type(vk::ExternalMemoryHandleTypeFlags::DMA_BUF_EXT);
        let mut info = vk::PhysicalDeviceImageFormatInfo2::default()
            .format(format)
            .ty(vk::ImageType::TYPE_2D)
            .usage(usage)
            .push_next(&mut external_info);
        info = if modifier_ext {
            info.tiling(vk::ImageTiling::DRM_FORMAT_MODIFIER_EXT)
                .push_next(&mut modifier_info)
        } else {
            info.tiling(vk::ImageTiling::LINEAR)
        };
        let mut external_props = vk::ExternalImageFormatProperties::default();
        let mut props = vk::ImageFormatProperties2::default().push_next(&mut external_props);
        // SAFETY: valid query structures chained as the spec allows.
        let result = unsafe {
            self.inner
                .instance
                .get_physical_device_image_format_properties2(
                    self.inner.physical_device,
                    &info,
                    &mut props,
                )
        };
        if result.is_err() {
            return false;
        }
        let max = props.image_format_properties.max_extent;
        let exportable = external_props
            .external_memory_properties
            .external_memory_features
            .contains(vk::ExternalMemoryFeatureFlags::EXPORTABLE);
        exportable && extent.width <= max.width && extent.height <= max.height
    }

    /// The pipeline cache all pipelines are created with.
    pub fn pipeline_cache(&self) -> vk::PipelineCache {
        self.inner.pipeline_cache
    }

    /// Writes the pipeline cache to [`ContextOptions::pipeline_cache_path`]
    /// (atomically: temporary file and rename); nothing without a path.
    pub fn save_pipeline_cache(&self) -> Result<()> {
        let Some(path) = self.inner.pipeline_cache_path.as_deref() else {
            return Ok(());
        };
        // SAFETY: the cache belongs to this device.
        let data = unsafe {
            self.inner
                .device
                .get_pipeline_cache_data(self.inner.pipeline_cache)?
        };
        save_pipeline_cache(path, &self.inner.info, &data)?;
        Ok(())
    }

    /// `vkDeviceWaitIdle`.
    pub fn wait_idle(&self) -> Result<()> {
        // Every queue is idle-waited under its lock, as the spec requires
        // external synchronisation of all queues.
        let _guard = self
            .inner
            .queue
            .lock
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        // SAFETY: the only queue is locked.
        unsafe { self.inner.device.device_wait_idle()? };
        Ok(())
    }

    /// Whether `bufferDeviceAddress` is enabled.
    pub(crate) fn buffer_device_address(&self) -> bool {
        self.inner.buffer_device_address
    }

    pub(crate) fn allocator(&self) -> std::sync::MutexGuard<'_, Allocator> {
        self.inner
            .allocator
            .lock()
            .unwrap_or_else(|e| e.into_inner())
    }

    /// Suballocates memory.
    pub(crate) fn allocate(
        &self,
        requirements: vk::MemoryRequirements,
        required: vk::MemoryPropertyFlags,
        preferred: vk::MemoryPropertyFlags,
        kind: ResourceKind,
    ) -> Result<Allocation> {
        self.allocator()
            .allocate(&self.inner.device, requirements, required, preferred, kind)
    }

    /// Frees suballocated memory.
    pub(crate) fn free(&self, allocation: Allocation) {
        self.allocator().free(&self.inner.device, allocation);
    }
}

fn create_instance(
    entry: &ash::Entry,
    options: &ContextOptions,
) -> Result<(ash::Instance, Option<Debug>)> {
    let app_name = CString::new(options.application_name.replace('\0', "")).unwrap_or_default();
    let app_info = vk::ApplicationInfo::default()
        .application_name(&app_name)
        .application_version(vk::make_api_version(0, 0, 0, 1))
        .engine_name(c"HyperTK")
        .engine_version(vk::make_api_version(0, 0, 0, 1))
        .api_version(vk::API_VERSION_1_3);

    let mut layers: Vec<*const c_char> = Vec::new();
    let mut instance_extensions: Vec<*const c_char> = Vec::new();
    let mut validation = false;
    if options.validation {
        // SAFETY: plain queries of the loader.
        let available = unsafe { entry.enumerate_instance_layer_properties()? };
        let has_layer = available
            .iter()
            .any(|l| l.layer_name_as_c_str() == Ok(VALIDATION_LAYER));
        // SAFETY: as above.
        let has_debug_utils = unsafe { entry.enumerate_instance_extension_properties(None)? }
            .iter()
            .any(|e| e.extension_name_as_c_str() == Ok(ash::ext::debug_utils::NAME));
        if has_layer {
            layers.push(VALIDATION_LAYER.as_ptr());
            validation = true;
            if has_debug_utils {
                instance_extensions.push(ash::ext::debug_utils::NAME.as_ptr());
            }
        } else {
            log::warn!("validation requested but VK_LAYER_KHRONOS_validation is not installed");
        }
    }
    let info = vk::InstanceCreateInfo::default()
        .application_info(&app_info)
        .enabled_layer_names(&layers)
        .enabled_extension_names(&instance_extensions);
    // SAFETY: valid creation info; the strings outlive the call.
    let instance = unsafe { entry.create_instance(&info, None)? };

    let debug = if validation && !instance_extensions.is_empty() {
        let loader = ash::ext::debug_utils::Instance::new(entry, &instance);
        let messenger_info = vk::DebugUtilsMessengerCreateInfoEXT::default()
            .message_severity(
                vk::DebugUtilsMessageSeverityFlagsEXT::ERROR
                    | vk::DebugUtilsMessageSeverityFlagsEXT::WARNING,
            )
            .message_type(
                vk::DebugUtilsMessageTypeFlagsEXT::GENERAL
                    | vk::DebugUtilsMessageTypeFlagsEXT::VALIDATION
                    | vk::DebugUtilsMessageTypeFlagsEXT::PERFORMANCE,
            )
            .pfn_user_callback(Some(debug_callback));
        // SAFETY: the extension is enabled on this instance.
        match unsafe { loader.create_debug_utils_messenger(&messenger_info, None) } {
            Ok(messenger) => Some(Debug { loader, messenger }),
            Err(e) => {
                log::warn!("cannot create the debug messenger: {e}");
                None
            }
        }
    } else {
        None
    };
    Ok((instance, debug))
}

/// Gathers a physical device's properties, or why it does not fit.
fn inspect(
    instance: &ash::Instance,
    pd: vk::PhysicalDevice,
) -> std::result::Result<Candidate, String> {
    // SAFETY: plain queries of a valid physical device.
    let extensions: Vec<CString> = unsafe { instance.enumerate_device_extension_properties(pd) }
        .map_err(|e| format!("cannot list extensions: {e}"))?
        .iter()
        .filter_map(|e| e.extension_name_as_c_str().ok().map(CStr::to_owned))
        .collect();
    let has_drm = extensions
        .iter()
        .any(|e| e.as_c_str() == ash::ext::physical_device_drm::NAME);

    let mut drm = vk::PhysicalDeviceDrmPropertiesEXT::default();
    let mut driver = vk::PhysicalDeviceDriverProperties::default();
    let mut id = vk::PhysicalDeviceIDProperties::default();
    let mut props = vk::PhysicalDeviceProperties2::default()
        .push_next(&mut driver)
        .push_next(&mut id);
    if has_drm {
        props = props.push_next(&mut drm);
    }
    // SAFETY: the chained structures are valid for a 1.3 instance; the DRM
    // one only when the device has the extension.
    unsafe { instance.get_physical_device_properties2(pd, &mut props) };
    let p = props.properties;
    let name = p
        .device_name_as_c_str()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let info = DeviceInfo {
        name: name.clone(),
        vendor_id: p.vendor_id,
        device_id: p.device_id,
        driver_id: driver.driver_id,
        api_version: p.api_version,
        device_uuid: id.device_uuid,
        device_type: p.device_type,
        primary_node: (has_drm && drm.has_primary != 0).then_some(DrmNode {
            major: drm.primary_major as u32,
            minor: drm.primary_minor as u32,
        }),
        render_node: (has_drm && drm.has_render != 0).then_some(DrmNode {
            major: drm.render_major as u32,
            minor: drm.render_minor as u32,
        }),
    };
    if p.api_version < vk::API_VERSION_1_3 {
        return Err(format!(
            "{name}: Vulkan {}.{} (1.3 required)",
            vk::api_version_major(p.api_version),
            vk::api_version_minor(p.api_version)
        ));
    }

    let mut f12 = vk::PhysicalDeviceVulkan12Features::default();
    let mut f13 = vk::PhysicalDeviceVulkan13Features::default();
    let mut features = vk::PhysicalDeviceFeatures2::default()
        .push_next(&mut f12)
        .push_next(&mut f13);
    // SAFETY: valid 1.3 feature query.
    unsafe { instance.get_physical_device_features2(pd, &mut features) };
    let mut missing = Vec::new();
    for (ok, what) in [
        (f13.dynamic_rendering, "dynamicRendering"),
        (f13.synchronization2, "synchronization2"),
        (f12.timeline_semaphore, "timelineSemaphore"),
        (f12.descriptor_indexing, "descriptorIndexing"),
        (
            f12.descriptor_binding_partially_bound,
            "descriptorBindingPartiallyBound",
        ),
        (
            f12.descriptor_binding_sampled_image_update_after_bind,
            "descriptorBindingSampledImageUpdateAfterBind",
        ),
        (f12.runtime_descriptor_array, "runtimeDescriptorArray"),
        (
            f12.shader_sampled_image_array_non_uniform_indexing,
            "shaderSampledImageArrayNonUniformIndexing",
        ),
    ] {
        if ok == vk::FALSE {
            missing.push(what);
        }
    }
    if !missing.is_empty() {
        return Err(format!("{name}: missing features {}", missing.join(", ")));
    }

    // SAFETY: plain query.
    let families = unsafe { instance.get_physical_device_queue_family_properties(pd) };
    let wanted = vk::QueueFlags::GRAPHICS | vk::QueueFlags::COMPUTE;
    let queue_family = families
        .iter()
        .position(|f| f.queue_flags.contains(wanted) && f.queue_count > 0)
        .ok_or_else(|| format!("{name}: no graphics and compute queue"))?
        as u32;

    Ok(Candidate {
        physical_device: pd,
        info,
        extensions,
        queue_family,
        buffer_device_address: f12.buffer_device_address != vk::FALSE,
    })
}

fn choose_device(instance: &ash::Instance, options: &ContextOptions) -> Result<Candidate> {
    // SAFETY: plain query of a valid instance.
    let devices = unsafe { instance.enumerate_physical_devices()? };
    let mut reasons = Vec::new();
    let mut candidates = Vec::new();
    for pd in devices {
        match inspect(instance, pd) {
            Ok(c) => candidates.push(c),
            Err(reason) => reasons.push(reason),
        }
    }
    if let Some(node) = options.drm_node {
        if let Some(i) = candidates.iter().position(|c| c.matches_node(node)) {
            return Ok(candidates.swap_remove(i));
        }
        log::warn!(
            "no Vulkan device reports DRM node {}:{}; choosing by preference",
            node.major,
            node.minor
        );
    }
    let mut eligible: Vec<Candidate> = candidates
        .into_iter()
        .filter(|c| {
            let ok = options.allow_software || c.info.device_type != vk::PhysicalDeviceType::CPU;
            if !ok {
                reasons.push(format!("{}: software rendering not allowed", c.info.name));
            }
            ok
        })
        .collect();
    eligible.sort_by_key(|c| type_rank(c.info.device_type));
    if eligible.is_empty() {
        let detail = if reasons.is_empty() {
            "no Vulkan device found".to_owned()
        } else {
            reasons.join("; ")
        };
        return Err(Error::NoSuitableDevice(detail));
    }
    Ok(eligible.swap_remove(0))
}

/// Whether binary semaphores can be exported and imported as sync files.
fn semaphore_supports_sync_fd(instance: &ash::Instance, pd: vk::PhysicalDevice) -> bool {
    let info = vk::PhysicalDeviceExternalSemaphoreInfo::default()
        .handle_type(vk::ExternalSemaphoreHandleTypeFlags::SYNC_FD);
    let mut props = vk::ExternalSemaphoreProperties::default();
    // SAFETY: valid query (core in 1.1).
    unsafe { instance.get_physical_device_external_semaphore_properties(pd, &info, &mut props) };
    props.external_semaphore_features.contains(
        vk::ExternalSemaphoreFeatureFlags::EXPORTABLE
            | vk::ExternalSemaphoreFeatureFlags::IMPORTABLE,
    )
}

/// The header of HyperTK's pipeline cache files: magic, the device UUID and
/// the length of the driver's data that follows.
const CACHE_MAGIC: &[u8; 8] = b"HTKPC001";
const CACHE_HEADER_LEN: usize = 8 + 16 + 8;

fn load_pipeline_cache(path: &Path, info: &DeviceInfo) -> Option<Vec<u8>> {
    let data = match std::fs::read(path) {
        Ok(d) => d,
        Err(e) => {
            if e.kind() != std::io::ErrorKind::NotFound {
                log::warn!("cannot read the pipeline cache {}: {e}", path.display());
            }
            return None;
        }
    };
    let parsed = parse_cache_file(&data, &info.device_uuid);
    if parsed.is_none() {
        log::info!(
            "the pipeline cache {} belongs to another device or is damaged; starting empty",
            path.display()
        );
    }
    parsed.map(<[u8]>::to_vec)
}

/// The driver data of a cache file written for `uuid`.
fn parse_cache_file<'a>(data: &'a [u8], uuid: &[u8; 16]) -> Option<&'a [u8]> {
    if data.len() < CACHE_HEADER_LEN || &data[..8] != CACHE_MAGIC || &data[8..24] != uuid {
        return None;
    }
    let len = u64::from_le_bytes(data[24..32].try_into().ok()?) as usize;
    let payload = &data[CACHE_HEADER_LEN..];
    (payload.len() == len).then_some(payload)
}

fn save_pipeline_cache(path: &Path, info: &DeviceInfo, data: &[u8]) -> std::io::Result<()> {
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir)?;
    }
    let mut tmp_name = path.as_os_str().to_owned();
    tmp_name.push(format!(".tmp-{}", std::process::id()));
    let tmp = PathBuf::from(tmp_name);
    let result = (|| {
        let mut file = std::fs::File::create(&tmp)?;
        file.write_all(CACHE_MAGIC)?;
        file.write_all(&info.device_uuid)?;
        file.write_all(&(data.len() as u64).to_le_bytes())?;
        file.write_all(data)?;
        file.sync_all()?;
        std::fs::rename(&tmp, path)
    })();
    if result.is_err() {
        let _ = std::fs::remove_file(&tmp);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cache_file_is_keyed_by_device_uuid() {
        let uuid = [7u8; 16];
        let mut file = Vec::new();
        file.extend_from_slice(CACHE_MAGIC);
        file.extend_from_slice(&uuid);
        file.extend_from_slice(&3u64.to_le_bytes());
        file.extend_from_slice(&[1, 2, 3]);
        assert_eq!(parse_cache_file(&file, &uuid), Some(&[1u8, 2, 3][..]));
        assert_eq!(parse_cache_file(&file, &[8u8; 16]), None);
        assert_eq!(parse_cache_file(&file[..file.len() - 1], &uuid), None);
        assert_eq!(parse_cache_file(b"short", &uuid), None);
    }

    #[test]
    fn device_types_rank_discrete_first() {
        assert!(
            type_rank(vk::PhysicalDeviceType::DISCRETE_GPU)
                < type_rank(vk::PhysicalDeviceType::INTEGRATED_GPU)
        );
        assert!(
            type_rank(vk::PhysicalDeviceType::INTEGRATED_GPU)
                < type_rank(vk::PhysicalDeviceType::VIRTUAL_GPU)
        );
        assert!(
            type_rank(vk::PhysicalDeviceType::VIRTUAL_GPU) < type_rank(vk::PhysicalDeviceType::CPU)
        );
    }
}
