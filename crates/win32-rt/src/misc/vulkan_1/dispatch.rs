//! Dispatch static imports through the owning Vulkan instance / device. An exported
//! dylib symbol alone cannot establish that an extension is enabled on that object.
//! Guest-side handles retain their native values. No registry lock is held while
//! calling the ICD.

use super::{
    live_devices, live_instances, live_queues, promoted_proc_aliases, vulkan_backend,
    PfnVkGetPhysicalDeviceQueueFamilyProperties, QueueRecord, VkQueueFamilyProperties,
    VK_ERROR_EXTENSION_NOT_PRESENT, VK_ERROR_INCOMPATIBLE_DRIVER, VK_ERROR_INITIALIZATION_FAILED,
    VK_INCOMPLETE, VK_SUCCESS,
};
use std::cell::RefCell;
use std::collections::HashMap;
use std::ffi::{c_void, CStr};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

// Some ICDs publish an instance symbol even when the application did not
// enable its extension. Check the original guest request before translating
// the Win32 surface onto Metal or forwarding display and surface queries.
#[derive(Clone, Copy)]
pub(super) struct InstanceExtensions {
    surface: bool,
    win32_surface: bool,
    display: bool,
    surface_caps2: bool,
}

impl InstanceExtensions {
    pub(super) fn new(requested: &[&str]) -> Self {
        Self {
            surface: requested.contains(&super::EXT_KHR_SURFACE),
            win32_surface: requested.contains(&super::EXT_KHR_WIN32_SURFACE),
            display: requested.contains(&"VK_KHR_display"),
            surface_caps2: requested.contains(&"VK_KHR_get_surface_capabilities2"),
        }
    }

    fn permits(self, name: &str) -> bool {
        match name {
            "vkCreateWin32SurfaceKHR" | "vkGetPhysicalDeviceWin32PresentationSupportKHR" => {
                self.win32_surface
            }
            "vkDestroySurfaceKHR"
            | "vkGetPhysicalDeviceSurfaceCapabilitiesKHR"
            | "vkGetPhysicalDeviceSurfaceFormatsKHR"
            | "vkGetPhysicalDeviceSurfacePresentModesKHR"
            | "vkGetPhysicalDeviceSurfaceSupportKHR" => self.surface,
            "vkGetPhysicalDeviceSurfaceCapabilities2KHR"
            | "vkGetPhysicalDeviceSurfaceFormats2KHR" => self.surface_caps2,
            "vkCreateDisplayModeKHR"
            | "vkCreateDisplayPlaneSurfaceKHR"
            | "vkGetDisplayModePropertiesKHR"
            | "vkGetDisplayPlaneCapabilitiesKHR"
            | "vkGetDisplayPlaneSupportedDisplaysKHR"
            | "vkGetPhysicalDeviceDisplayPlanePropertiesKHR"
            | "vkGetPhysicalDeviceDisplayPropertiesKHR" => self.display,
            _ => true,
        }
    }
}

pub(super) fn require_instance(instance: usize, name: &str) -> Result<(), i32> {
    let instances = live_instances().lock().unwrap();
    match instances.get(&instance) {
        Some(procs) if procs.extensions.permits(name) => Ok(()),
        Some(_) => Err(VK_ERROR_EXTENSION_NOT_PRESENT),
        None => Err(VK_ERROR_INITIALIZATION_FAILED),
    }
}

pub(super) fn require_physical(physical: usize, name: &str) -> Result<usize, i32> {
    let instance = physical_owners()
        .lock()
        .unwrap()
        .get(&physical)
        .copied()
        .ok_or(VK_ERROR_INITIALIZATION_FAILED)?;
    require_instance(instance, name)?;
    Ok(instance)
}

fn physical_owners() -> &'static Mutex<HashMap<usize, usize>> {
    static OWNERS: OnceLock<Mutex<HashMap<usize, usize>>> = OnceLock::new();
    OWNERS.get_or_init(|| Mutex::new(HashMap::new()))
}

pub(super) unsafe fn remember_physical(instance: usize, devices: *const usize, count: u32) {
    let mut owners = physical_owners().lock().unwrap();
    for i in 0..count as usize {
        let device = devices.add(i).read_unaligned();
        if device != 0 {
            owners.insert(device, instance);
        }
    }
}

pub(super) fn forget_instance(instance: usize) {
    physical_owners()
        .lock()
        .unwrap()
        .retain(|_, owner| *owner != instance);
}

/// Lazily resolved hot device- and queue-scoped `vkGetDeviceProcAddr` entries,
/// cached once per live `VkDevice` (including negative extension results, since
/// enabled extensions are fixed for the lifetime of a device).
#[derive(Default)]
pub(super) struct DeviceProcs {
    pub(super) queue_submit: OnceLock<Result<usize, i32>>,
    pub(super) queue_submit2: OnceLock<Result<usize, i32>>,
    pub(super) queue_submit2_khr: OnceLock<Result<usize, i32>>,
    pub(super) queue_present_khr: OnceLock<Result<usize, i32>>,
    pub(super) update_descriptor_sets: OnceLock<Result<usize, i32>>,
    pub(super) map_memory: OnceLock<Result<usize, i32>>,
    pub(super) unmap_memory: OnceLock<Result<usize, i32>>,
    pub(super) bind_buffer_memory: OnceLock<Result<usize, i32>>,
    pub(super) flush_mapped_memory_ranges: OnceLock<Result<usize, i32>>,
    pub(super) invalidate_mapped_memory_ranges: OnceLock<Result<usize, i32>>,
}

static DEVICE_EPOCH: AtomicU64 = AtomicU64::new(1);

struct TlsHandleProcs {
    epoch: u64,
    handle: usize,
    procs: Option<Arc<DeviceProcs>>,
}

thread_local! {
    static TLS_DEVICE: RefCell<TlsHandleProcs> = const {
        RefCell::new(TlsHandleProcs { epoch: 0, handle: 0, procs: None })
    };
    static TLS_QUEUE: RefCell<TlsHandleProcs> = const {
        RefCell::new(TlsHandleProcs { epoch: 0, handle: 0, procs: None })
    };
}

/// Must be called while holding `live_devices()` when a device is removed.
#[inline]
pub(super) fn bump_device_epoch() {
    DEVICE_EPOCH.fetch_add(1, Ordering::Release);
}

#[inline]
pub(super) fn clear_device_tls() {
    TLS_DEVICE.with(|cell| {
        let mut c = cell.borrow_mut();
        c.epoch = 0;
        c.handle = 0;
        c.procs = None;
    });
    TLS_QUEUE.with(|cell| {
        let mut c = cell.borrow_mut();
        c.epoch = 0;
        c.handle = 0;
        c.procs = None;
    });
}

#[inline]
unsafe fn resolve_slot_for_device(
    device: usize,
    procs: &DeviceProcs,
    name: &CStr,
    slot: impl Fn(&DeviceProcs) -> &OnceLock<Result<usize, i32>>,
) -> Result<*const c_void, i32> {
    if let Some(cached) = slot(procs).get().copied() {
        return cached.map(|p| p as *const c_void);
    }
    let resolved = Scope::Device.resolve(device, name).map(|p| p as usize);
    let _ = slot(procs).set(resolved);
    resolved.map(|p| p as *const c_void)
}

#[inline]
pub(super) unsafe fn resolve_device_cached(
    device: usize,
    name: &CStr,
    slot: impl Fn(&DeviceProcs) -> &OnceLock<Result<usize, i32>>,
) -> Result<*const c_void, i32> {
    if device == 0 {
        return Err(VK_ERROR_INITIALIZATION_FAILED);
    }
    let epoch = DEVICE_EPOCH.load(Ordering::Acquire);
    if let Some(cached) = TLS_DEVICE.with(|cell| {
        let c = cell.borrow();
        if c.epoch == epoch && c.handle == device {
            c.procs.as_ref().and_then(|p| slot(p).get().copied())
        } else {
            None
        }
    }) {
        return cached.map(|p| p as *const c_void);
    }
    let found = {
        let devices = live_devices().lock().unwrap();
        devices
            .get(&device)
            .map(|r| (r.procs.clone(), DEVICE_EPOCH.load(Ordering::Acquire)))
    };
    let Some((procs, snap_epoch)) = found else {
        let _ = vulkan_backend().ok_or(VK_ERROR_INCOMPATIBLE_DRIVER)?;
        return Err(VK_ERROR_INITIALIZATION_FAILED);
    };
    let result = resolve_slot_for_device(device, &procs, name, slot);
    TLS_DEVICE.with(|cell| {
        let mut c = cell.borrow_mut();
        c.epoch = snap_epoch;
        c.handle = device;
        c.procs = Some(procs);
    });
    result
}

#[inline]
pub(super) unsafe fn resolve_queue_cached(
    queue: usize,
    name: &CStr,
    slot: impl Fn(&DeviceProcs) -> &OnceLock<Result<usize, i32>>,
) -> Result<*const c_void, i32> {
    if queue == 0 {
        return Err(VK_ERROR_INITIALIZATION_FAILED);
    }
    let epoch = DEVICE_EPOCH.load(Ordering::Acquire);
    if let Some(cached) = TLS_QUEUE.with(|cell| {
        let c = cell.borrow();
        if c.epoch == epoch && c.handle == queue {
            c.procs.as_ref().and_then(|p| slot(p).get().copied())
        } else {
            None
        }
    }) {
        return cached.map(|p| p as *const c_void);
    }
    let Some(device) = live_queues().lock().unwrap().get(&queue).map(|q| q.device) else {
        let _ = vulkan_backend().ok_or(VK_ERROR_INCOMPATIBLE_DRIVER)?;
        return Err(VK_ERROR_INITIALIZATION_FAILED);
    };
    let found = {
        let devices = live_devices().lock().unwrap();
        devices
            .get(&device)
            .map(|r| (r.procs.clone(), DEVICE_EPOCH.load(Ordering::Acquire)))
    };
    let Some((procs, snap_epoch)) = found else {
        let _ = vulkan_backend().ok_or(VK_ERROR_INCOMPATIBLE_DRIVER)?;
        return Err(VK_ERROR_INITIALIZATION_FAILED);
    };
    let result = resolve_slot_for_device(device, &procs, name, slot);
    TLS_QUEUE.with(|cell| {
        let mut c = cell.borrow_mut();
        c.epoch = snap_epoch;
        c.handle = queue;
        c.procs = Some(procs);
    });
    result
}

pub(super) struct DeviceRecord {
    pub physical: usize,
    queues: HashMap<(u32, u32), u32>,
    swapchain: bool,
    display_swapchain: bool,
    pub(super) procs: Arc<DeviceProcs>,
}

impl DeviceRecord {
    pub(super) fn new(physical: usize, extensions: &[&str]) -> Self {
        Self {
            physical,
            queues: HashMap::new(),
            swapchain: extensions.contains(&"VK_KHR_swapchain"),
            display_swapchain: extensions.contains(&"VK_KHR_display_swapchain"),
            procs: Arc::default(),
        }
    }

    // VkDeviceQueueInfo2 identifies a separate index space for each
    // (queueFamilyIndex, flags) pair. Keep the counts without retaining any
    // guest pointers, and give the driver an aligned copy of the headers.
    pub(super) unsafe fn capture_queues(
        &mut self,
        count: u32,
        infos: *const super::VkDeviceQueueCreateInfo,
    ) -> Result<Vec<super::VkDeviceQueueCreateInfo>, i32> {
        if count != 0 && infos.is_null() {
            return Err(VK_ERROR_INITIALIZATION_FAILED);
        }
        let mut headers = Vec::new();
        for i in 0..count as usize {
            let q = infos.add(i).read_unaligned();
            let key = (q.queue_family_index, q.flags);
            if q.s_type != super::VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO
                || q.queue_count == 0
                || self.queues.insert(key, q.queue_count).is_some()
            {
                return Err(VK_ERROR_INITIALIZATION_FAILED);
            }
            headers.push(q);
        }
        Ok(headers)
    }

    fn requested(&self, family: u32, flags: u32, index: u32) -> bool {
        self.queues
            .get(&(family, flags))
            .is_some_and(|count| index < *count)
    }

    fn permits(&self, name: &str) -> bool {
        match name {
            "vkCreateSharedSwapchainsKHR" => self.display_swapchain && self.swapchain,
            "vkCreateSwapchainKHR"
            | "vkGetSwapchainImagesKHR"
            | "vkDestroySwapchainKHR"
            | "vkQueuePresentKHR"
            | "vkAcquireNextImageKHR"
            | "vkAcquireNextImage2KHR" => self.swapchain,
            // Present capability queries may also be enabled via VK_KHR_device_group
            // with VK_KHR_surface. Leave that decision to the device resolver.
            _ => true,
        }
    }
}

pub(super) fn queue_requested(device: usize, family: u32, flags: u32, index: u32) -> bool {
    live_devices()
        .lock()
        .unwrap()
        .get(&device)
        .is_some_and(|record| record.requested(family, flags, index))
}

pub(super) fn require_device(device: usize, name: &str) -> Result<(), i32> {
    let devices = live_devices().lock().unwrap();
    match devices.get(&device) {
        Some(record) if record.permits(name) => Ok(()),
        Some(_) => Err(VK_ERROR_EXTENSION_NOT_PRESENT),
        None => Err(VK_ERROR_INITIALIZATION_FAILED),
    }
}

#[derive(Clone, Copy)]
pub(super) enum Scope {
    Instance,
    Physical,
    Device,
    Queue,
    Command,
}

impl Scope {
    pub(super) unsafe fn resolve(self, object: usize, name: &CStr) -> Result<*const c_void, i32> {
        let result = self.probe(object, name);
        if matches!(result, Err(VK_ERROR_EXTENSION_NOT_PRESENT)) {
            log::warn!(target: "vulkan", "Vulkan driver did not expose {name:?} for this object");
        }
        result
    }

    // An optional lookup can have an exact earlier operation as a fallback.
    pub(super) unsafe fn probe(self, object: usize, name: &CStr) -> Result<*const c_void, i32> {
        if object == 0 {
            return Err(VK_ERROR_INITIALIZATION_FAILED);
        }
        let vk = vulkan_backend().ok_or(VK_ERROR_INCOMPATIBLE_DRIVER)?;
        let symbol = name.to_str().unwrap_or("");
        let owner = match self {
            Self::Device | Self::Queue | Self::Command => {
                let device = match self {
                    Self::Queue => live_queues().lock().unwrap().get(&object).map(|q| q.device),
                    Self::Command => super::commands::owner(object),
                    _ => Some(object),
                }
                .ok_or(VK_ERROR_INITIALIZATION_FAILED)?;
                require_device(device, symbol)?;
                device
            }
            Self::Instance => {
                require_instance(object, symbol)?;
                object
            }
            Self::Physical => require_physical(object, symbol)?,
        };
        lookup(name, |symbol| match self {
            Self::Instance | Self::Physical => (vk.get_instance_proc_addr)(owner, symbol.as_ptr()),
            Self::Device | Self::Queue | Self::Command => {
                vk.device_proc_raw(owner, symbol.as_ptr())
            }
        })
        .ok_or(VK_ERROR_EXTENSION_NOT_PRESENT)
    }
}

fn lookup(name: &CStr, mut get: impl FnMut(&CStr) -> *const c_void) -> Option<*const c_void> {
    let ptr = get(name);
    if !ptr.is_null() {
        return Some(ptr);
    }
    for alias in aliases(name.to_str().ok()?) {
        let ptr = get(alias);
        if !ptr.is_null() {
            return Some(ptr);
        }
    }
    None
}

// Static core names can also be implemented by an enabled, ABI-identical
// predecessor. Do not advertise a new extension via proc lookup on that basis.
// PFN declarations checked against Wine 12 include/wine/vulkan.h.
fn aliases(name: &str) -> &'static [&'static CStr] {
    match name {
        "vkBindBufferMemory2" => &[c"vkBindBufferMemory2KHR"],
        "vkBindImageMemory2" => &[c"vkBindImageMemory2KHR"],
        "vkCmdBeginRenderPass2" => &[c"vkCmdBeginRenderPass2KHR"],
        "vkCmdBindDescriptorSets2" => &[c"vkCmdBindDescriptorSets2KHR"],
        "vkCmdBindIndexBuffer2" => &[c"vkCmdBindIndexBuffer2KHR"],
        "vkCmdBindVertexBuffers2" => &[c"vkCmdBindVertexBuffers2EXT"],
        "vkCmdDispatchBase" => &[c"vkCmdDispatchBaseKHR"],
        "vkCmdDrawIndexedIndirectCount" => &[
            c"vkCmdDrawIndexedIndirectCountKHR",
            c"vkCmdDrawIndexedIndirectCountAMD",
        ],
        "vkCmdDrawIndirectCount" => &[c"vkCmdDrawIndirectCountKHR", c"vkCmdDrawIndirectCountAMD"],
        "vkCmdEndRenderPass2" => &[c"vkCmdEndRenderPass2KHR"],
        "vkCmdNextSubpass2" => &[c"vkCmdNextSubpass2KHR"],
        "vkCmdPushConstants2" => &[c"vkCmdPushConstants2KHR"],
        "vkCmdPushDescriptorSet" => &[c"vkCmdPushDescriptorSetKHR"],
        "vkCmdPushDescriptorSet2" => &[c"vkCmdPushDescriptorSet2KHR"],
        "vkCmdPushDescriptorSetWithTemplate" => &[c"vkCmdPushDescriptorSetWithTemplateKHR"],
        "vkCmdPushDescriptorSetWithTemplate2" => &[c"vkCmdPushDescriptorSetWithTemplate2KHR"],
        "vkCmdSetCullMode" => &[c"vkCmdSetCullModeEXT"],
        "vkCmdSetDepthBiasEnable" => &[c"vkCmdSetDepthBiasEnableEXT"],
        "vkCmdSetDepthBoundsTestEnable" => &[c"vkCmdSetDepthBoundsTestEnableEXT"],
        "vkCmdSetDepthCompareOp" => &[c"vkCmdSetDepthCompareOpEXT"],
        "vkCmdSetDepthTestEnable" => &[c"vkCmdSetDepthTestEnableEXT"],
        "vkCmdSetDepthWriteEnable" => &[c"vkCmdSetDepthWriteEnableEXT"],
        "vkCmdSetDeviceMask" => &[c"vkCmdSetDeviceMaskKHR"],
        "vkCmdSetFrontFace" => &[c"vkCmdSetFrontFaceEXT"],
        "vkCmdSetLineStipple" => &[c"vkCmdSetLineStippleKHR", c"vkCmdSetLineStippleEXT"],
        "vkCmdSetPrimitiveRestartEnable" => &[c"vkCmdSetPrimitiveRestartEnableEXT"],
        "vkCmdSetPrimitiveTopology" => &[c"vkCmdSetPrimitiveTopologyEXT"],
        "vkCmdSetRasterizerDiscardEnable" => &[c"vkCmdSetRasterizerDiscardEnableEXT"],
        "vkCmdSetRenderingAttachmentLocations" => &[c"vkCmdSetRenderingAttachmentLocationsKHR"],
        "vkCmdSetRenderingInputAttachmentIndices" => {
            &[c"vkCmdSetRenderingInputAttachmentIndicesKHR"]
        }
        "vkCmdSetScissorWithCount" => &[c"vkCmdSetScissorWithCountEXT"],
        "vkCmdSetStencilOp" => &[c"vkCmdSetStencilOpEXT"],
        "vkCmdSetStencilTestEnable" => &[c"vkCmdSetStencilTestEnableEXT"],
        "vkCmdSetViewportWithCount" => &[c"vkCmdSetViewportWithCountEXT"],
        "vkCopyImageToImage" => &[c"vkCopyImageToImageEXT"],
        "vkCopyImageToMemory" => &[c"vkCopyImageToMemoryEXT"],
        "vkCopyMemoryToImage" => &[c"vkCopyMemoryToImageEXT"],
        "vkEnumeratePhysicalDeviceGroups" => &[c"vkEnumeratePhysicalDeviceGroupsKHR"],
        "vkGetBufferMemoryRequirements2" => &[c"vkGetBufferMemoryRequirements2KHR"],
        "vkGetDescriptorSetLayoutSupport" => &[c"vkGetDescriptorSetLayoutSupportKHR"],
        "vkGetDeviceGroupPeerMemoryFeatures" => &[c"vkGetDeviceGroupPeerMemoryFeaturesKHR"],
        "vkGetDeviceImageSubresourceLayout" => &[c"vkGetDeviceImageSubresourceLayoutKHR"],
        "vkGetImageMemoryRequirements2" => &[c"vkGetImageMemoryRequirements2KHR"],
        "vkGetImageSparseMemoryRequirements2" => &[c"vkGetImageSparseMemoryRequirements2KHR"],
        "vkGetImageSubresourceLayout2" => &[
            c"vkGetImageSubresourceLayout2KHR",
            c"vkGetImageSubresourceLayout2EXT",
        ],
        "vkGetPhysicalDeviceExternalBufferProperties" => {
            &[c"vkGetPhysicalDeviceExternalBufferPropertiesKHR"]
        }
        "vkGetPhysicalDeviceExternalFenceProperties" => {
            &[c"vkGetPhysicalDeviceExternalFencePropertiesKHR"]
        }
        "vkGetPhysicalDeviceExternalSemaphoreProperties" => {
            &[c"vkGetPhysicalDeviceExternalSemaphorePropertiesKHR"]
        }
        "vkGetPhysicalDeviceSparseImageFormatProperties2" => {
            &[c"vkGetPhysicalDeviceSparseImageFormatProperties2KHR"]
        }
        "vkGetPhysicalDeviceToolProperties" => &[c"vkGetPhysicalDeviceToolPropertiesEXT"],
        "vkGetPrivateData" => &[c"vkGetPrivateDataEXT"],
        "vkGetRenderingAreaGranularity" => &[c"vkGetRenderingAreaGranularityKHR"],
        "vkMapMemory2" => &[c"vkMapMemory2KHR"],
        "vkResetQueryPool" => &[c"vkResetQueryPoolEXT"],
        "vkSetPrivateData" => &[c"vkSetPrivateDataEXT"],
        "vkTransitionImageLayout" => &[c"vkTransitionImageLayoutEXT"],
        "vkTrimCommandPool" => &[c"vkTrimCommandPoolKHR"],
        "vkUnmapMemory2" => &[c"vkUnmapMemory2KHR"],
        "vkUpdateDescriptorSetWithTemplate" => &[c"vkUpdateDescriptorSetWithTemplateKHR"],
        _ => promoted_proc_aliases(name),
    }
}

// VkPhysicalDeviceGroupProperties, VkDeviceQueueInfo2. On both 64-bit ABIs the
// dispatchable handles are pointers, with a 32-entry array in the group record.
#[repr(C)]
struct Group {
    s_type: u32,
    next: *mut c_void,
    count: u32,
    devices: [usize; 32],
    subset_allocation: u32,
}
const _: () = assert!(std::mem::size_of::<Group>() == 288);
const _: () = assert!(std::mem::offset_of!(Group, devices) == 24);

#[repr(C)]
#[derive(Clone, Copy)]
struct QueueInfo {
    s_type: u32,
    next: *const c_void,
    flags: u32,
    family_index: u32,
    queue_index: u32,
}
const _: () = assert!(std::mem::size_of::<QueueInfo>() == 32);
const _: () = assert!(std::mem::offset_of!(QueueInfo, family_index) == 20);

pub(crate) unsafe extern "win64" fn vkEnumeratePhysicalDeviceGroups(
    instance: usize,
    count: *mut u32,
    groups: *mut c_void,
) -> i32 {
    if count.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let ptr = match Scope::Instance.resolve(instance, c"vkEnumeratePhysicalDeviceGroups") {
        Ok(ptr) => ptr,
        Err(error) => return error,
    };
    let enumerate: unsafe extern "C" fn(usize, *mut u32, *mut Group) -> i32 =
        std::mem::transmute(ptr);
    let capacity = super::queries::capacity(count, groups);
    let mut written = capacity;
    let status = enumerate(instance, &mut written, groups.cast());
    if matches!(status, VK_SUCCESS | VK_INCOMPLETE) {
        count.write_unaligned(written);
        for i in 0..written.min(capacity) as usize {
            let g = groups.cast::<Group>().add(i);
            let n = std::ptr::addr_of!((*g).count).read_unaligned();
            remember_physical(instance, std::ptr::addr_of!((*g).devices).cast(), n.min(32));
        }
    }
    status
}

pub(crate) unsafe extern "win64" fn vkGetDeviceQueue2(
    device: usize,
    info: *const c_void,
    queue: *mut usize,
) {
    if queue.is_null() {
        return;
    }
    queue.write_unaligned(0);
    if info.is_null() {
        return;
    }
    let command = Scope::Device.probe(device, c"vkGetDeviceQueue2");
    if !matches!(command, Ok(_) | Err(VK_ERROR_EXTENSION_NOT_PRESENT)) {
        return;
    }
    let info = info.cast::<QueueInfo>().read_unaligned();
    if info.s_type != 1_000_145_003
        || !queue_requested(device, info.family_index, info.flags, info.queue_index)
    {
        return;
    }
    let Ok(ptr) = command else {
        if info.flags == 0 && info.next.is_null() {
            super::vkGetDeviceQueue(device, info.family_index, info.queue_index, queue);
        }
        return;
    };
    let get: unsafe extern "C" fn(usize, *const QueueInfo, *mut usize) = std::mem::transmute(ptr);
    let mut out = 0;
    get(device, &info, &mut out);
    if out != 0 {
        live_queues().lock().unwrap().insert(
            out,
            QueueRecord {
                device,
                family_index: info.family_index,
            },
        );
        queue.write_unaligned(out);
    }
}

const VK_QUEUE_SPARSE_BINDING_BIT: u32 = 0x0000_0008;
const VK_ERROR_VALIDATION_FAILED: i32 = -1_000_011_001;

pub(super) unsafe fn queue_family_flags(physical: usize, family: u32) -> Result<u32, i32> {
    let ptr = Scope::Physical.resolve(physical, c"vkGetPhysicalDeviceQueueFamilyProperties")?;
    let get: PfnVkGetPhysicalDeviceQueueFamilyProperties = std::mem::transmute(ptr);
    read_family_flags(physical, family, get).ok_or(VK_ERROR_VALIDATION_FAILED)
}

unsafe fn read_family_flags(
    physical: usize,
    family: u32,
    get: PfnVkGetPhysicalDeviceQueueFamilyProperties,
) -> Option<u32> {
    let mut count = 0;
    get(physical, &mut count, std::ptr::null_mut());
    if family >= count {
        return None;
    }
    let mut written = family + 1;
    let mut props = vec![VkQueueFamilyProperties::default(); written as usize];
    get(physical, &mut written, props.as_mut_ptr());
    (family < written).then(|| props[family as usize].queue_flags)
}

pub(crate) unsafe extern "win64" fn vkQueueBindSparse(
    queue: usize,
    count: u32,
    bindings: *const c_void,
    fence: u64,
) -> i32 {
    if count != 0 && bindings.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    // vkQueueBindSparse is a core symbol even on drivers with no sparse
    // queues. Require the actual queue family to advertise sparse binding.
    let Some(record) = live_queues().lock().unwrap().get(&queue).copied() else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    let Some(physical) = live_devices()
        .lock()
        .unwrap()
        .get(&record.device)
        .map(|d| d.physical)
    else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    match queue_family_flags(physical, record.family_index) {
        Ok(flags) if flags & VK_QUEUE_SPARSE_BINDING_BIT != 0 => {}
        Ok(_) => return VK_ERROR_VALIDATION_FAILED,
        Err(error) => return error,
    }
    let ptr = match Scope::Device.resolve(record.device, c"vkQueueBindSparse") {
        Ok(ptr) => ptr,
        Err(error) => return error,
    };
    let bind: unsafe extern "C" fn(usize, u32, *const c_void, u64) -> i32 =
        std::mem::transmute(ptr);
    bind(queue, count, bindings, fence)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn instance_extensions_distinguish_win32_display_and_extended_surface_queries() {
        let surface = InstanceExtensions::new(&["VK_KHR_surface", "VK_KHR_win32_surface"]);
        assert!(surface.permits("vkGetPhysicalDeviceSurfaceSupportKHR"));
        assert!(surface.permits("vkCreateWin32SurfaceKHR"));
        assert!(!surface.permits("vkGetPhysicalDeviceSurfaceFormats2KHR"));
        assert!(!surface.permits("vkCreateDisplayModeKHR"));
        let display = InstanceExtensions::new(&[
            "VK_KHR_surface",
            "VK_KHR_display",
            "VK_KHR_get_surface_capabilities2",
        ]);
        assert!(!display.permits("vkGetPhysicalDeviceWin32PresentationSupportKHR"));
        assert!(display.permits("vkGetPhysicalDeviceDisplayPropertiesKHR"));
        assert!(display.permits("vkGetPhysicalDeviceSurfaceCapabilities2KHR"));
        let none = InstanceExtensions::new(&[]);
        assert!(none.permits("vkEnumeratePhysicalDevices"));
        assert!(!none.permits("vkDestroySurfaceKHR"));
        assert!(!none.permits("vkCreateDisplayPlaneSurfaceKHR"));
    }

    #[test]
    fn queue_indices_are_scoped_to_creation_flags_even_for_the_same_family() {
        let priority = [0.5f32; 2];
        let plain = super::super::VkDeviceQueueCreateInfo {
            s_type: super::super::VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO,
            p_next: std::ptr::null(),
            flags: 0,
            queue_family_index: 3,
            queue_count: 2,
            p_queue_priorities: priority.as_ptr(),
        };
        let protected = super::super::VkDeviceQueueCreateInfo {
            flags: 1,
            queue_count: 1,
            ..plain
        };
        let mut storage = [0u8; 81];
        let mut record = DeviceRecord::new(1, &[]);
        unsafe {
            let input = storage
                .as_mut_ptr()
                .add(1)
                .cast::<super::super::VkDeviceQueueCreateInfo>();
            input.write_unaligned(plain);
            input.add(1).write_unaligned(protected);
            let headers = record.capture_queues(2, input).unwrap();
            assert_eq!(headers[1].p_queue_priorities, priority.as_ptr());
            input.add(1).write_unaligned(plain);
            assert!(DeviceRecord::new(1, &[]).capture_queues(2, input).is_err());
            assert!(DeviceRecord::new(1, &[])
                .capture_queues(1, std::ptr::null())
                .is_err());
        }
        assert!(record.requested(3, 0, 1));
        assert!(record.requested(3, 1, 0));
        assert!(!record.requested(3, 0, 2));
        assert!(!record.requested(3, 1, 1));
        assert!(!record.requested(3, 2, 0));
        assert!(!record.requested(4, 0, 0));
    }

    #[test]
    fn a_swapchain_does_not_grant_shared_display_swapchains() {
        let transfer = DeviceRecord::new(1, &[]);
        assert!(transfer.permits("vkAllocateMemory"));
        assert!(!transfer.permits("vkCreateSwapchainKHR"));
        let swapchain = DeviceRecord::new(2, &["VK_KHR_swapchain"]);
        assert!(swapchain.permits("vkAcquireNextImage2KHR"));
        assert!(!swapchain.permits("vkCreateSharedSwapchainsKHR"));
        let display = DeviceRecord::new(2, &["VK_KHR_swapchain", "VK_KHR_display_swapchain"]);
        assert!(display.permits("vkCreateSharedSwapchainsKHR"));
    }

    #[test]
    fn queue_dispatch_honors_index_sparse_bit_and_actual_returned_length() {
        unsafe extern "C" fn families(
            physical: usize,
            count: *mut u32,
            props: *mut VkQueueFamilyProperties,
        ) {
            if props.is_null() {
                count.write_unaligned(2);
                return;
            }
            let written = count.read_unaligned().min(physical as u32);
            for family in 0..written {
                props
                    .add(family as usize)
                    .write_unaligned(VkQueueFamilyProperties {
                        queue_flags: if family == 0 {
                            1
                        } else {
                            VK_QUEUE_SPARSE_BINDING_BIT
                        },
                        ..Default::default()
                    });
            }
            count.write_unaligned(written);
        }
        unsafe {
            assert_eq!(read_family_flags(2, 0, families), Some(1));
            assert_eq!(
                read_family_flags(2, 1, families),
                Some(VK_QUEUE_SPARSE_BINDING_BIT)
            );
            assert_eq!(read_family_flags(2, 2, families), None);
            assert_eq!(read_family_flags(1, 1, families), None);
            assert_eq!(
                vkQueueBindSparse(0, 0, std::ptr::null(), 0),
                VK_ERROR_INITIALIZATION_FAILED
            );
        }
    }

    #[test]
    fn exact_proc_precedes_enabled_promotions_and_missing_commands_stay_missing() {
        let address = std::ptr::dangling::<c_void>();
        let mut lookups = Vec::new();
        let mut resolve = |sym: &CStr| {
            lookups.push(sym.to_string_lossy().into_owned());
            if sym == c"vkMapMemory2KHR" {
                address
            } else {
                std::ptr::null()
            }
        };
        assert_eq!(lookup(c"vkMapMemory2", &mut resolve), Some(address));
        assert_eq!(lookups, ["vkMapMemory2", "vkMapMemory2KHR"]);
        assert_eq!(lookup(c"vkMapMemory2", |_| address), Some(address));
        assert_eq!(lookup(c"vkGetFaultData", |_| std::ptr::null()), None);
        assert_eq!(lookup(c"vkCmdSetLineStipple", |_| std::ptr::null()), None);
        assert!(aliases("vkCmdSetLineStipple").contains(&c"vkCmdSetLineStippleEXT"));
        assert!(aliases("vkGetPhysicalDeviceFormatProperties2")
            .contains(&c"vkGetPhysicalDeviceFormatProperties2KHR"));
    }

    #[test]
    fn physical_ownership_reads_only_reported_handles_and_retires_per_instance() {
        let mut storage = [0xa5u8; 3 * std::mem::size_of::<usize>() + 1];
        let a = storage.as_ptr() as usize;
        let b = a + 1;
        unsafe {
            let values = storage.as_mut_ptr().add(1).cast::<usize>();
            values.write_unaligned(a);
            values.add(1).write_unaligned(b);
            values.add(2).write_unaligned(0);
            remember_physical(a, values, 1);
            assert!(!physical_owners().lock().unwrap().contains_key(&b));
            remember_physical(b, values.add(1), 2);
        }
        forget_instance(a);
        let owners = physical_owners().lock().unwrap();
        assert!(!owners.contains_key(&a));
        assert!(!owners.contains_key(&0));
        assert_eq!(owners.get(&b), Some(&b));
        drop(owners);
        forget_instance(b);
    }
}
