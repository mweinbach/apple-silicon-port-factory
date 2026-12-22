//! Native C-ABI Vulkan 1.0–1.3 + KHR/EXT entry points and proc-address resolvers.
//!
//! Exposed to `win32-rt/src/misc/vulkan_1.rs` through [`vk_get_instance_proc_addr`],
//! [`vk_get_device_proc_addr`], and [`dlsym_compat`], reusing all existing Win64 ABI
//! translation, `VA_DISPATCH`, `VK_KHR_win32_surface` -> `VK_EXT_metal_surface`, and
//! `VkAllocationCallbacks` sanitization with zero external MoltenVK dylib.

use crate::command::{ClearVal, Cmd, DynAttachment, VkCommandBufferObj, VkCommandPoolObj};
use crate::descriptor::{
    DescriptorValue, LayoutBinding, UpdateTemplateEntry, VkDescriptorPoolObj,
    VkDescriptorSetLayoutObj, VkDescriptorSetObj, VkDescriptorUpdateTemplateObj,
    VkPipelineLayoutObj,
};
use crate::device::{
    device_extensions,
    metal_device, registry, CmdBufEntry, VkDeviceObj, VkInstanceObj, VkPhysicalDeviceObj,
    API_VERSION, INSTANCE_EXTENSIONS, QUEUE_COUNT,
};
use crate::format::{
    vk_format_block_info, vk_format_properties, vk_format_to_mtl, vk_ycbcr_format_info,
};
use crate::memory::{memory_properties, VkDeviceMemoryObj};
use crate::pipeline::{
    create_compute_pipeline, create_graphics_pipeline, create_ray_tracing_pipeline, AttachmentDesc, SubpassDesc,
    VkFramebufferObj, VkPipelineCacheObj, VkRenderPassObj, VkShaderModuleObj,
};
use crate::programs::{encode_ray_group_handle, RAY_GROUP_HANDLE_SIZE};
use crate::pipeline::VkPipelineObj;
use crate::query::VkQueryPoolObj;
use crate::queue::{
    SparseBindBatch, SparseBufferBind, SparseImageBind, SparseImageOpaqueBind,
    SparseImageTileBind, SubmitBatch,
};
use crate::raytracing::{self, RecordedAsBuild, VkAccelerationStructureObj, VkDeferredOperationObj};
use crate::resource::{
    image_memory_requirements, VkBufferObj, VkImageObj, VkImageViewObj, VkSamplerObj,
};
use crate::swapchain::{
    VkSurfaceObj, VkSwapchainObj, SUPPORTED_PRESENT_MODES, SUPPORTED_SURFACE_FORMATS,
};
use crate::sync::{VkEventObj, VkFenceObj, VkSemaphoreObj};
use crate::texel_buffer::VkBufferViewObj;
use crate::vk::*;
use objc2_metal::MTLDevice;
use std::collections::{HashMap, HashSet};
use std::ffi::{c_char, c_void, CStr};
use std::sync::Arc;

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

unsafe fn read_cstr_list(count: u32, ptrs: *const *const c_char) -> HashSet<String> {
    let mut set = HashSet::new();
    if count == 0 || ptrs.is_null() {
        return set;
    }
    for i in 0..count as usize {
        let p = rd(ptrs.add(i));
        if !p.is_null() {
            if let Ok(s) = CStr::from_ptr(p).to_str() {
                set.insert(s.to_owned());
            }
        }
    }
    set
}

unsafe fn write_ext_list(
    list: &[(&str, u32)],
    p_count: *mut u32,
    p_props: *mut VkExtensionProperties,
) -> VkResult {
    if p_count.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    if p_props.is_null() {
        wr(p_count, list.len() as u32);
        return VK_SUCCESS;
    }
    let cap = rd(p_count) as usize;
    let n = cap.min(list.len());
    for (i, &(name, ver)) in list.iter().take(n).enumerate() {
        let mut prop = VkExtensionProperties {
            extension_name: [0; VK_MAX_EXTENSION_NAME_SIZE],
            spec_version: ver,
        };
        copy_cstr(&mut prop.extension_name, name);
        wr(p_props.add(i), prop);
    }
    wr(p_count, n as u32);
    if cap < list.len() {
        VK_INCOMPLETE
    } else {
        VK_SUCCESS
    }
}

unsafe fn write_slice_counted<T: Copy>(
    list: &[T],
    p_count: *mut u32,
    p_out: *mut T,
) -> VkResult {
    if p_count.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    if p_out.is_null() {
        wr(p_count, list.len() as u32);
        return VK_SUCCESS;
    }
    let cap = rd(p_count) as usize;
    let n = cap.min(list.len());
    for (i, &item) in list.iter().take(n).enumerate() {
        wr(p_out.add(i), item);
    }
    wr(p_count, n as u32);
    if cap < list.len() {
        VK_INCOMPLETE
    } else {
        VK_SUCCESS
    }
}

fn get_dev(device: usize) -> Option<Arc<VkDeviceObj>> {
    registry().devices.get_usize(device)
}

fn get_cmd(cmd: usize) -> Option<Arc<CmdBufEntry>> {
    registry().command_buffers.get_usize(cmd)
}

fn fill_queue_family_props() -> VkQueueFamilyProperties {
    VkQueueFamilyProperties {
        queue_flags: VK_QUEUE_GRAPHICS_BIT
            | VK_QUEUE_COMPUTE_BIT
            | VK_QUEUE_TRANSFER_BIT
            | VK_QUEUE_SPARSE_BINDING_BIT,
        queue_count: QUEUE_COUNT,
        timestamp_valid_bits: 64,
        min_image_transfer_granularity: VkExtent3D {
            width: 1,
            height: 1,
            depth: 1,
        },
    }
}

// ---------------------------------------------------------------------------
// Global & Instance commands
// ---------------------------------------------------------------------------

pub unsafe extern "C" fn vk_enumerate_instance_version(p_ver: *mut u32) -> VkResult {
    if p_ver.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    if metal_device().is_none() {
        wr(p_ver, 0);
        return VK_ERROR_INCOMPATIBLE_DRIVER;
    }
    wr(p_ver, API_VERSION);
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_enumerate_instance_extension_properties(
    p_layer_name: *const c_char,
    p_count: *mut u32,
    p_props: *mut VkExtensionProperties,
) -> VkResult {
    if !p_layer_name.is_null() && *p_layer_name != 0 {
        return VK_ERROR_LAYER_NOT_PRESENT;
    }
    if metal_device().is_none() {
        if !p_count.is_null() {
            wr(p_count, 0);
        }
        return VK_ERROR_INCOMPATIBLE_DRIVER;
    }
    write_ext_list(INSTANCE_EXTENSIONS, p_count, p_props)
}

pub unsafe extern "C" fn vk_enumerate_instance_layer_properties(
    p_count: *mut u32,
    _p_props: *mut VkLayerProperties,
) -> VkResult {
    if !p_count.is_null() {
        wr(p_count, 0);
    }
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_create_instance(
    p_create_info: *const VkInstanceCreateInfo,
    _p_allocator: *const c_void,
    p_instance: *mut usize,
) -> VkResult {
    if !p_instance.is_null() {
        wr(p_instance, 0);
    }
    if p_create_info.is_null() || p_instance.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let Some(dev) = metal_device() else {
        return VK_ERROR_INCOMPATIBLE_DRIVER;
    };
    let ci = rd(p_create_info);
    if ci.enabled_layer_count > 0 {
        return VK_ERROR_LAYER_NOT_PRESENT;
    }
    let enabled = read_cstr_list(ci.enabled_extension_count, ci.pp_enabled_extension_names);
    for ext in &enabled {
        if !INSTANCE_EXTENSIONS.iter().any(|&(name, _)| name == ext) {
            return VK_ERROR_EXTENSION_NOT_PRESENT;
        }
    }
    crate::register_pso_hooks();
    let reg = registry();
    let phys_h = reg
        .physical_devices
        .insert_usize(Arc::new(VkPhysicalDeviceObj { dev }));
    let inst_h = reg.instances.insert_usize(Arc::new(VkInstanceObj {
        physical_handle: phys_h,
        enabled_extensions: enabled,
    }));
    wr(p_instance, inst_h);
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_destroy_instance(instance: usize, _p_allocator: *const c_void) {
    if let Some(inst) = registry().instances.remove_usize(instance) {
        registry().physical_devices.remove_usize(inst.physical_handle);
    }
}

pub unsafe extern "C" fn vk_enumerate_physical_devices(
    instance: usize,
    p_count: *mut u32,
    p_devices: *mut usize,
) -> VkResult {
    let Some(inst) = registry().instances.get_usize(instance) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    write_slice_counted(&[inst.physical_handle], p_count, p_devices)
}

pub unsafe extern "C" fn vk_enumerate_physical_device_groups(
    instance: usize,
    p_count: *mut u32,
    p_props: *mut VkPhysicalDeviceGroupProperties,
) -> VkResult {
    let Some(inst) = registry().instances.get_usize(instance) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_count.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    if p_props.is_null() {
        wr(p_count, 1);
        return VK_SUCCESS;
    }
    let cap = rd(p_count);
    if cap == 0 {
        wr(p_count, 0);
        return VK_INCOMPLETE;
    }
    let mut g = rd(p_props);
    g.physical_device_count = 1;
    g.physical_devices = [0; 32];
    g.physical_devices[0] = inst.physical_handle;
    g.subset_allocation = VK_FALSE;
    wr(p_props, g);
    wr(p_count, 1);
    VK_SUCCESS
}

// ---------------------------------------------------------------------------
// Physical device queries
// ---------------------------------------------------------------------------

pub unsafe extern "C" fn vk_get_physical_device_properties(
    phys: usize,
    p_props: *mut VkPhysicalDeviceProperties,
) {
    if p_props.is_null() {
        return;
    }
    if let Some(pd) = registry().physical_devices.get_usize(phys) {
        wr(p_props, pd.properties());
    }
}

pub unsafe extern "C" fn vk_get_physical_device_properties2(
    phys: usize,
    p_props: *mut VkPhysicalDeviceProperties2,
) {
    if p_props.is_null() {
        return;
    }
    if let Some(pd) = registry().physical_devices.get_usize(phys) {
        let mut p = rd(p_props);
        p.properties = pd.properties();
        wr(p_props, p);
        pd.fill_properties_pnext(p.p_next);
    }
}

pub unsafe extern "C" fn vk_get_physical_device_features(
    phys: usize,
    p_features: *mut VkPhysicalDeviceFeatures,
) {
    if p_features.is_null() {
        return;
    }
    if let Some(pd) = registry().physical_devices.get_usize(phys) {
        wr(p_features, pd.features());
    }
}

pub unsafe extern "C" fn vk_get_physical_device_features2(
    phys: usize,
    p_features: *mut VkPhysicalDeviceFeatures2,
) {
    if p_features.is_null() {
        return;
    }
    if let Some(pd) = registry().physical_devices.get_usize(phys) {
        let mut f = rd(p_features);
        f.features = pd.features();
        wr(p_features, f);
        pd.fill_features_pnext(f.p_next);
    }
}

pub unsafe extern "C" fn vk_get_physical_device_memory_properties(
    phys: usize,
    p_props: *mut VkPhysicalDeviceMemoryProperties,
) {
    if p_props.is_null() {
        return;
    }
    if let Some(pd) = registry().physical_devices.get_usize(phys) {
        wr(p_props, memory_properties(pd.dev));
    }
}

pub unsafe extern "C" fn vk_get_physical_device_memory_properties2(
    phys: usize,
    p_props: *mut VkPhysicalDeviceMemoryProperties2,
) {
    if p_props.is_null() {
        return;
    }
    if let Some(pd) = registry().physical_devices.get_usize(phys) {
        let mut p = rd(p_props);
        p.memory_properties = memory_properties(pd.dev);
        wr(p_props, p);
    }
}

pub unsafe extern "C" fn vk_get_physical_device_queue_family_properties(
    phys: usize,
    p_count: *mut u32,
    p_props: *mut VkQueueFamilyProperties,
) {
    if registry().physical_devices.get_usize(phys).is_none() || p_count.is_null() {
        return;
    }
    if p_props.is_null() {
        wr(p_count, 1);
        return;
    }
    if rd(p_count) > 0 {
        wr(p_props, fill_queue_family_props());
        wr(p_count, 1);
    }
}

pub unsafe extern "C" fn vk_get_physical_device_queue_family_properties2(
    phys: usize,
    p_count: *mut u32,
    p_props: *mut VkQueueFamilyProperties2,
) {
    if registry().physical_devices.get_usize(phys).is_none() || p_count.is_null() {
        return;
    }
    if p_props.is_null() {
        wr(p_count, 1);
        return;
    }
    if rd(p_count) > 0 {
        let mut p = rd(p_props);
        p.queue_family_properties = fill_queue_family_props();
        wr(p_props, p);
        wr(p_count, 1);
    }
}

pub unsafe extern "C" fn vk_get_physical_device_format_properties(
    phys: usize,
    format: u32,
    p_props: *mut VkFormatProperties,
) {
    if p_props.is_null() {
        return;
    }
    if let Some(pd) = registry().physical_devices.get_usize(phys) {
        wr(p_props, vk_format_properties(pd.dev, format));
    }
}

pub unsafe extern "C" fn vk_get_physical_device_format_properties2(
    phys: usize,
    format: u32,
    p_props: *mut VkFormatProperties2,
) {
    if p_props.is_null() {
        return;
    }
    if let Some(pd) = registry().physical_devices.get_usize(phys) {
        let mut p = rd(p_props);
        p.format_properties = vk_format_properties(pd.dev, format);
        wr(p_props, p);
    }
}

pub unsafe extern "C" fn vk_get_physical_device_image_format_properties(
    phys: usize,
    format: u32,
    image_type: u32,
    _tiling: u32,
    _usage: VkFlags,
    _flags: VkFlags,
    p_props: *mut VkImageFormatProperties,
) -> VkResult {
    if registry().physical_devices.get_usize(phys).is_none() || p_props.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    if vk_format_to_mtl(format).is_none() && vk_ycbcr_format_info(format).is_none() {
        return VK_ERROR_FORMAT_NOT_SUPPORTED;
    }
    let props = match image_type {
        0 => VkImageFormatProperties {
            max_extent: VkExtent3D { width: 16384, height: 1, depth: 1 },
            max_mip_levels: 15,
            max_array_layers: 2048,
            sample_counts: 1,
            max_resource_size: u32::MAX as u64,
        },
        1 => VkImageFormatProperties {
            max_extent: VkExtent3D { width: 16384, height: 16384, depth: 1 },
            max_mip_levels: 15,
            max_array_layers: 2048,
            sample_counts: 0b101,
            max_resource_size: u32::MAX as u64,
        },
        2 => VkImageFormatProperties {
            max_extent: VkExtent3D { width: 2048, height: 2048, depth: 2048 },
            max_mip_levels: 12,
            max_array_layers: 1,
            sample_counts: 1,
            max_resource_size: u32::MAX as u64,
        },
        _ => return VK_ERROR_FORMAT_NOT_SUPPORTED,
    };
    wr(p_props, props);
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_get_physical_device_image_format_properties2(
    phys: usize,
    p_info: *const VkPhysicalDeviceImageFormatInfo2,
    p_props: *mut VkImageFormatProperties2,
) -> VkResult {
    if p_info.is_null() || p_props.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let info = rd(p_info);
    let mut inner = VkImageFormatProperties::default();
    let res = vk_get_physical_device_image_format_properties(
        phys,
        info.format,
        info.image_type,
        info.tiling,
        info.usage,
        info.flags,
        &mut inner,
    );
    if res == VK_SUCCESS {
        let mut out = rd(p_props);
        out.image_format_properties = inner;
        wr(p_props, out);
        if !out.p_next.is_null() {
            let mut pn = out.p_next;
            for _ in 0..32 {
                if pn.is_null() {
                    break;
                }
                let hdr = rd(pn as *const VkBaseOutStructure);
                if hdr.s_type == VK_STRUCTURE_TYPE_SAMPLER_YCBCR_CONVERSION_IMAGE_FORMAT_PROPERTIES
                {
                    wr((pn as *mut u8).add(16) as *mut u32, 1);
                }
                pn = hdr.p_next as *mut c_void;
            }
        }
    }
    res
}

pub unsafe extern "C" fn vk_enumerate_device_extension_properties(
    phys: usize,
    p_layer_name: *const c_char,
    p_count: *mut u32,
    p_props: *mut VkExtensionProperties,
) -> VkResult {
    let Some(pd) = registry().physical_devices.get_usize(phys) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if !p_layer_name.is_null() && *p_layer_name != 0 {
        return VK_ERROR_LAYER_NOT_PRESENT;
    }
    write_ext_list(&device_extensions(pd.dev), p_count, p_props)
}

pub unsafe extern "C" fn vk_enumerate_device_layer_properties(
    phys: usize,
    p_count: *mut u32,
    _p_props: *mut VkLayerProperties,
) -> VkResult {
    if registry().physical_devices.get_usize(phys).is_none() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    if !p_count.is_null() {
        wr(p_count, 0);
    }
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_get_physical_device_tool_properties(
    _phys: usize,
    p_count: *mut u32,
    _p_props: *mut c_void,
) -> VkResult {
    if !p_count.is_null() {
        wr(p_count, 0);
    }
    VK_SUCCESS
}

// ---------------------------------------------------------------------------
// Surface & Swapchain
// ---------------------------------------------------------------------------

pub unsafe extern "C" fn vk_create_metal_surface_ext(
    instance: usize,
    p_create_info: *const VkMetalSurfaceCreateInfoEXT,
    _p_allocator: *const c_void,
    p_surface: *mut u64,
) -> VkResult {
    if !p_surface.is_null() {
        wr(p_surface, 0);
    }
    if registry().instances.get_usize(instance).is_none()
        || p_create_info.is_null()
        || p_surface.is_null()
    {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let ci = rd(p_create_info);
    if ci.p_layer.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let Some(surface) = VkSurfaceObj::from_raw_layer(ci.p_layer) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    wr(p_surface, registry().surfaces.insert(Arc::new(surface)));
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_destroy_surface_khr(
    _instance: usize,
    surface: u64,
    _p_allocator: *const c_void,
) {
    registry().surfaces.remove(surface);
}

pub unsafe extern "C" fn vk_get_physical_device_surface_support_khr(
    phys: usize,
    queue_family_index: u32,
    surface: u64,
    p_supported: *mut VkBool32,
) -> VkResult {
    if registry().physical_devices.get_usize(phys).is_none()
        || registry().surfaces.get(surface).is_none()
        || p_supported.is_null()
    {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    wr(
        p_supported,
        if queue_family_index == 0 {
            VK_TRUE
        } else {
            VK_FALSE
        },
    );
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_get_physical_device_surface_capabilities_khr(
    phys: usize,
    surface: u64,
    p_caps: *mut VkSurfaceCapabilitiesKHR,
) -> VkResult {
    if registry().physical_devices.get_usize(phys).is_none() || p_caps.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let Some(s) = registry().surfaces.get(surface) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    wr(p_caps, s.capabilities());
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_get_physical_device_surface_capabilities2_khr(
    phys: usize,
    p_info: *const VkPhysicalDeviceSurfaceInfo2KHR,
    p_caps: *mut VkSurfaceCapabilities2KHR,
) -> VkResult {
    if p_info.is_null() || p_caps.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let info = rd(p_info);
    let mut out = rd(p_caps);
    let res = vk_get_physical_device_surface_capabilities_khr(
        phys,
        info.surface,
        &mut out.surface_capabilities,
    );
    if res == VK_SUCCESS {
        wr(p_caps, out);
    }
    res
}

pub unsafe extern "C" fn vk_get_physical_device_surface_formats_khr(
    phys: usize,
    surface: u64,
    p_count: *mut u32,
    p_formats: *mut VkSurfaceFormatKHR,
) -> VkResult {
    if registry().physical_devices.get_usize(phys).is_none()
        || (surface != 0 && registry().surfaces.get(surface).is_none())
    {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    write_slice_counted(SUPPORTED_SURFACE_FORMATS, p_count, p_formats)
}

pub unsafe extern "C" fn vk_get_physical_device_surface_formats2_khr(
    phys: usize,
    p_info: *const VkPhysicalDeviceSurfaceInfo2KHR,
    p_count: *mut u32,
    p_formats: *mut VkSurfaceFormat2KHR,
) -> VkResult {
    if registry().physical_devices.get_usize(phys).is_none()
        || p_info.is_null()
        || p_count.is_null()
    {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    if p_formats.is_null() {
        wr(p_count, SUPPORTED_SURFACE_FORMATS.len() as u32);
        return VK_SUCCESS;
    }
    let cap = rd(p_count) as usize;
    let n = cap.min(SUPPORTED_SURFACE_FORMATS.len());
    for i in 0..n {
        let mut f = rd(p_formats.add(i));
        f.surface_format = SUPPORTED_SURFACE_FORMATS[i];
        wr(p_formats.add(i), f);
    }
    wr(p_count, n as u32);
    if cap < SUPPORTED_SURFACE_FORMATS.len() {
        VK_INCOMPLETE
    } else {
        VK_SUCCESS
    }
}

pub unsafe extern "C" fn vk_get_physical_device_surface_present_modes_khr(
    phys: usize,
    surface: u64,
    p_count: *mut u32,
    p_modes: *mut u32,
) -> VkResult {
    if registry().physical_devices.get_usize(phys).is_none()
        || (surface != 0 && registry().surfaces.get(surface).is_none())
    {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    write_slice_counted(SUPPORTED_PRESENT_MODES, p_count, p_modes)
}

pub unsafe extern "C" fn vk_create_swapchain_khr(
    device: usize,
    p_ci: *const VkSwapchainCreateInfoKHR,
    _p_allocator: *const c_void,
    p_swapchain: *mut u64,
) -> VkResult {
    if !p_swapchain.is_null() {
        wr(p_swapchain, 0);
    }
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_ci.is_null() || p_swapchain.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let ci = rd(p_ci);
    let Some(surface) = registry().surfaces.get(ci.surface) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    match VkSwapchainObj::new(dev.dev, surface, &ci, |img| dev.images.insert(img)) {
        Ok(sc) => {
            wr(p_swapchain, dev.swapchains.insert(Arc::new(sc)));
            VK_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "C" fn vk_destroy_swapchain_khr(
    device: usize,
    swapchain: u64,
    _p_allocator: *const c_void,
) {
    if let Some(dev) = get_dev(device) {
        if let Some(sc) = dev.swapchains.remove(swapchain) {
            for &h in &sc.image_handles {
                dev.images.remove(h);
            }
        }
    }
}

pub unsafe extern "C" fn vk_get_swapchain_images_khr(
    device: usize,
    swapchain: u64,
    p_count: *mut u32,
    p_images: *mut u64,
) -> VkResult {
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    let Some(sc) = dev.swapchains.get(swapchain) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    write_slice_counted(&sc.image_handles, p_count, p_images)
}

pub unsafe extern "C" fn vk_acquire_next_image_khr(
    device: usize,
    swapchain: u64,
    timeout: u64,
    semaphore: u64,
    fence: u64,
    p_image_index: *mut u32,
) -> VkResult {
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    let Some(sc) = dev.swapchains.get(swapchain) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_image_index.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let sem = dev.semaphores.get(semaphore);
    let f = dev.fences.get(fence);
    let (idx, status) = sc.acquire(timeout, sem, f);
    if status == VK_SUCCESS || status == VK_SUBOPTIMAL_KHR {
        wr(p_image_index, idx);
    }
    status
}

pub unsafe extern "C" fn vk_acquire_next_image2_khr(
    device: usize,
    p_info: *const VkAcquireNextImageInfoKHR,
    p_image_index: *mut u32,
) -> VkResult {
    if p_info.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let info = rd(p_info);
    vk_acquire_next_image_khr(
        device,
        info.swapchain,
        info.timeout,
        info.semaphore,
        info.fence,
        p_image_index,
    )
}

pub unsafe extern "C" fn vk_queue_present_khr(
    queue: usize,
    p_present_info: *const VkPresentInfoKHR,
) -> VkResult {
    let Some(q) = registry().queues.get_usize(queue) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_present_info.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let info = rd(p_present_info);
    let mut waits = Vec::with_capacity(info.wait_semaphore_count as usize);
    let mut swapchains = Vec::with_capacity(info.swapchain_count as usize);
    let mut owner_opt = q.owner();
    if info.swapchain_count > 0
        && !info.p_swapchains.is_null()
        && !info.p_image_indices.is_null()
    {
        for i in 0..info.swapchain_count as usize {
            let sc_h = rd(info.p_swapchains.add(i));
            let idx = rd(info.p_image_indices.add(i));
            let found = owner_opt
                .as_ref()
                .and_then(|d| d.swapchains.get(sc_h))
                .or_else(|| {
                    registry()
                        .devices
                        .snapshot()
                        .into_iter()
                        .find_map(|d| d.swapchains.get(sc_h))
                });
            if let Some(sc) = found {
                swapchains.push((sc, idx));
            }
        }
    }
    if info.wait_semaphore_count > 0 && !info.p_wait_semaphores.is_null() {
        for i in 0..info.wait_semaphore_count as usize {
            let sh = rd(info.p_wait_semaphores.add(i));
            let found = owner_opt
                .as_ref()
                .and_then(|d| d.semaphores.get(sh))
                .or_else(|| {
                    registry().devices.snapshot().into_iter().find_map(|d| {
                        let s = d.semaphores.get(sh)?;
                        owner_opt = Some(d);
                        Some(s)
                    })
                });
            if let Some(s) = found {
                waits.push(s);
            }
        }
    }
    let results = q.present(&waits, &swapchains);
    let mut overall = VK_SUCCESS;
    for (i, &r) in results.iter().enumerate() {
        if !info.p_results.is_null() {
            wr(info.p_results.add(i), r);
        }
        if r < 0 && overall >= 0 {
            overall = r;
        } else if r == VK_SUBOPTIMAL_KHR && overall == VK_SUCCESS {
            overall = VK_SUBOPTIMAL_KHR;
        }
    }
    overall
}

// ---------------------------------------------------------------------------
// Logical device & queues
// ---------------------------------------------------------------------------

pub unsafe extern "C" fn vk_create_device(
    phys: usize,
    p_ci: *const VkDeviceCreateInfo,
    _p_allocator: *const c_void,
    p_device: *mut usize,
) -> VkResult {
    if !p_device.is_null() {
        wr(p_device, 0);
    }
    let Some(pd) = registry().physical_devices.get_usize(phys) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_ci.is_null() || p_device.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let ci = rd(p_ci);
    let enabled = read_cstr_list(ci.enabled_extension_count, ci.pp_enabled_extension_names);
    let available = device_extensions(pd.dev);
    for ext in &enabled {
        let supported = available.iter().any(|&(name, _)| name == ext);
        if !supported {
            return VK_ERROR_EXTENSION_NOT_PRESENT;
        }
    }
    let mut max_q = 1u32;
    if ci.queue_create_info_count > 0 && !ci.p_queue_create_infos.is_null() {
        for i in 0..ci.queue_create_info_count as usize {
            let qi = rd(ci.p_queue_create_infos.add(i));
            if qi.queue_family_index != 0 || qi.queue_count == 0 || qi.queue_count > QUEUE_COUNT {
                return VK_ERROR_INITIALIZATION_FAILED;
            }
            max_q = max_q.max(qi.queue_count);
        }
    }
    let reg = registry();
    match VkDeviceObj::new(pd.dev, max_q, enabled, reg) {
        Ok(dev) => {
            let dev = Arc::new(dev);
            for q in &dev.queues {
                q.set_owner(&dev);
            }
            wr(p_device, reg.devices.insert_usize(dev));
            VK_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "C" fn vk_destroy_device(device: usize, _p_allocator: *const c_void) {
    let reg = registry();
    if let Some(dev) = reg.devices.remove_usize(device) {
        dev.wait_idle();
        for &qh in &dev.queue_handles {
            reg.queues.remove_usize(qh);
        }
        let dev_ptr = Arc::as_ptr(&dev);
        reg.command_buffers
            .retain(|_, entry| Arc::as_ptr(&entry.device) != dev_ptr);
    }
}

pub unsafe extern "C" fn vk_device_wait_idle(device: usize) -> VkResult {
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    dev.wait_idle();
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_get_device_queue(
    device: usize,
    queue_family_index: u32,
    queue_index: u32,
    p_queue: *mut usize,
) {
    if p_queue.is_null() {
        return;
    }
    wr(p_queue, 0);
    if queue_family_index != 0 {
        return;
    }
    if let Some(dev) = get_dev(device) {
        if let Some(&h) = dev.queue_handles.get(queue_index as usize) {
            wr(p_queue, h);
        }
    }
}

pub unsafe extern "C" fn vk_get_device_queue2(
    device: usize,
    p_info: *const VkDeviceQueueInfo2,
    p_queue: *mut usize,
) {
    if p_info.is_null() || p_queue.is_null() {
        return;
    }
    let info = rd(p_info);
    vk_get_device_queue(device, info.queue_family_index, info.queue_index, p_queue);
}

pub unsafe extern "C" fn vk_queue_wait_idle(queue: usize) -> VkResult {
    let Some(q) = registry().queues.get_usize(queue) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    q.wait_idle();
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_queue_submit(
    queue: usize,
    submit_count: u32,
    p_submits: *const VkSubmitInfo,
    fence: u64,
) -> VkResult {
    let Some(q) = registry().queues.get_usize(queue) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    let Some(owner) = q.owner() else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    let find_sem = |h: u64| owner.semaphores.get(h);
    let mut batches = Vec::with_capacity(submit_count as usize);
    if submit_count > 0 && !p_submits.is_null() {
        for i in 0..submit_count as usize {
            let s = rd(p_submits.add(i));
            let tl = find_pnext::<VkTimelineSemaphoreSubmitInfo>(
                s.p_next,
                VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO,
            );
            let mut waits = Vec::with_capacity(s.wait_semaphore_count as usize);
            if s.wait_semaphore_count > 0 && !s.p_wait_semaphores.is_null() {
                for j in 0..s.wait_semaphore_count as usize {
                    let sh = rd(s.p_wait_semaphores.add(j));
                    let val = tl
                        .as_ref()
                        .filter(|t| {
                            (j as u32) < t.wait_semaphore_value_count
                                && !t.p_wait_semaphore_values.is_null()
                        })
                        .map(|t| rd(t.p_wait_semaphore_values.add(j)))
                        .unwrap_or(0);
                    if let Some(sem) = find_sem(sh) {
                        waits.push((sem, val));
                    }
                }
            }
            let mut commands = Vec::with_capacity(s.command_buffer_count as usize);
            if s.command_buffer_count > 0 && !s.p_command_buffers.is_null() {
                for j in 0..s.command_buffer_count as usize {
                    let ch = rd(s.p_command_buffers.add(j));
                    if let Some(entry) = get_cmd(ch) {
                        commands.push(entry.cmd.snapshot());
                    }
                }
            }
            let mut signals = Vec::with_capacity(s.signal_semaphore_count as usize);
            if s.signal_semaphore_count > 0 && !s.p_signal_semaphores.is_null() {
                for j in 0..s.signal_semaphore_count as usize {
                    let sh = rd(s.p_signal_semaphores.add(j));
                    let val = tl
                        .as_ref()
                        .filter(|t| {
                            (j as u32) < t.signal_semaphore_value_count
                                && !t.p_signal_semaphore_values.is_null()
                        })
                        .map(|t| rd(t.p_signal_semaphore_values.add(j)))
                        .unwrap_or(0);
                    if let Some(sem) = find_sem(sh) {
                        signals.push((sem, val));
                    }
                }
            }
            batches.push(SubmitBatch {
                waits,
                commands,
                signals,
            });
        }
    }
    let fence_obj = if fence != 0 {
        owner.fences.get(fence)
    } else {
        None
    };
    match q.submit(batches, fence_obj) {
        Ok(()) => VK_SUCCESS,
        Err(e) => e,
    }
}

pub unsafe extern "C" fn vk_queue_submit2(
    queue: usize,
    submit_count: u32,
    p_submits: *const VkSubmitInfo2,
    fence: u64,
) -> VkResult {
    let Some(q) = registry().queues.get_usize(queue) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    let Some(owner) = q.owner() else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    let find_sem = |h: u64| owner.semaphores.get(h);
    let mut batches = Vec::with_capacity(submit_count as usize);
    if submit_count > 0 && !p_submits.is_null() {
        for i in 0..submit_count as usize {
            let s = rd(p_submits.add(i));
            let mut waits = Vec::with_capacity(s.wait_semaphore_info_count as usize);
            if s.wait_semaphore_info_count > 0 && !s.p_wait_semaphore_infos.is_null() {
                for j in 0..s.wait_semaphore_info_count as usize {
                    let wi = rd(s.p_wait_semaphore_infos.add(j));
                    if let Some(sem) = find_sem(wi.semaphore) {
                        waits.push((sem, wi.value));
                    }
                }
            }
            let mut commands = Vec::with_capacity(s.command_buffer_info_count as usize);
            if s.command_buffer_info_count > 0 && !s.p_command_buffer_infos.is_null() {
                for j in 0..s.command_buffer_info_count as usize {
                    let ci = rd(s.p_command_buffer_infos.add(j));
                    if let Some(entry) = get_cmd(ci.command_buffer) {
                        commands.push(entry.cmd.snapshot());
                    }
                }
            }
            let mut signals = Vec::with_capacity(s.signal_semaphore_info_count as usize);
            if s.signal_semaphore_info_count > 0 && !s.p_signal_semaphore_infos.is_null() {
                for j in 0..s.signal_semaphore_info_count as usize {
                    let si = rd(s.p_signal_semaphore_infos.add(j));
                    if let Some(sem) = find_sem(si.semaphore) {
                        signals.push((sem, si.value));
                    }
                }
            }
            batches.push(SubmitBatch {
                waits,
                commands,
                signals,
            });
        }
    }
    let fence_obj = if fence != 0 {
        owner.fences.get(fence)
    } else {
        None
    };
    match q.submit(batches, fence_obj) {
        Ok(()) => VK_SUCCESS,
        Err(e) => e,
    }
}

// ---------------------------------------------------------------------------
// Memory, Buffers, Images, Views, Samplers
// ---------------------------------------------------------------------------

pub unsafe extern "C" fn vk_allocate_memory(
    device: usize,
    p_info: *const VkMemoryAllocateInfo,
    _p_allocator: *const c_void,
    p_memory: *mut u64,
) -> VkResult {
    if !p_memory.is_null() {
        wr(p_memory, 0);
    }
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_info.is_null() || p_memory.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let info = rd(p_info);
    match VkDeviceMemoryObj::new(dev.dev, info.allocation_size, info.memory_type_index) {
        Ok(m) => {
            wr(p_memory, dev.memories.insert(Arc::new(m)));
            VK_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "C" fn vk_free_memory(
    device: usize,
    memory: u64,
    _p_allocator: *const c_void,
) {
    if let Some(dev) = get_dev(device) {
        dev.memories.remove(memory);
    }
}

pub unsafe extern "C" fn vk_map_memory(
    device: usize,
    memory: u64,
    offset: VkDeviceSize,
    size: VkDeviceSize,
    _flags: VkFlags,
    pp_data: *mut *mut c_void,
) -> VkResult {
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    let Some(mem) = dev.memories.get(memory) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if pp_data.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    match mem.map(offset, size) {
        Ok(ptr) => {
            wr(pp_data, ptr);
            VK_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "C" fn vk_map_memory2(
    device: usize,
    p_info: *const VkMemoryMapInfo,
    pp_data: *mut *mut c_void,
) -> VkResult {
    if p_info.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let info = rd(p_info);
    vk_map_memory(device, info.memory, info.offset, info.size, info.flags, pp_data)
}

pub unsafe extern "C" fn vk_unmap_memory(device: usize, memory: u64) {
    if let Some(dev) = get_dev(device) {
        if let Some(mem) = dev.memories.get(memory) {
            mem.unmap();
        }
    }
}

pub unsafe extern "C" fn vk_unmap_memory2(
    device: usize,
    p_info: *const VkMemoryUnmapInfo,
) -> VkResult {
    if p_info.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    vk_unmap_memory(device, rd(p_info).memory);
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_flush_or_invalidate_mapped_memory_ranges(
    _device: usize,
    _count: u32,
    _ranges: *const c_void,
) -> VkResult {
    // Unified Apple Silicon StorageModeShared memory is host-coherent.
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_create_buffer(
    device: usize,
    p_ci: *const VkBufferCreateInfo,
    _p_allocator: *const c_void,
    p_buffer: *mut u64,
) -> VkResult {
    if !p_buffer.is_null() {
        wr(p_buffer, 0);
    }
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_ci.is_null() || p_buffer.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let ci = rd(p_ci);
    match VkBufferObj::new(dev.dev, ci.size, ci.flags) {
        Ok(b) => {
            wr(p_buffer, dev.buffers.insert(Arc::new(b)));
            VK_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "C" fn vk_destroy_buffer(
    device: usize,
    buffer: u64,
    _p_allocator: *const c_void,
) {
    if let Some(dev) = get_dev(device) {
        dev.buffers.remove(buffer);
    }
}

pub unsafe extern "C" fn vk_get_buffer_memory_requirements(
    device: usize,
    buffer: u64,
    p_reqs: *mut VkMemoryRequirements,
) {
    if p_reqs.is_null() {
        return;
    }
    if let Some(dev) = get_dev(device) {
        if let Some(buf) = dev.buffers.get(buffer) {
            wr(p_reqs, buf.memory_requirements());
        }
    }
}

pub unsafe extern "C" fn vk_get_buffer_memory_requirements2(
    device: usize,
    p_info: *const VkBufferMemoryRequirementsInfo2,
    p_reqs: *mut VkMemoryRequirements2,
) {
    if p_info.is_null() || p_reqs.is_null() {
        return;
    }
    let mut out = rd(p_reqs);
    vk_get_buffer_memory_requirements(device, rd(p_info).buffer, &mut out.memory_requirements);
    wr(p_reqs, out);
    fill_dedicated_pnext(out.p_next);
}

pub unsafe extern "C" fn vk_get_device_buffer_memory_requirements(
    device: usize,
    p_info: *const VkDeviceBufferMemoryRequirements,
    p_reqs: *mut VkMemoryRequirements2,
) {
    let Some(dev) = get_dev(device) else {
        return;
    };
    if p_info.is_null() || p_reqs.is_null() {
        return;
    }
    let info = rd(p_info);
    if info.p_create_info.is_null() {
        return;
    }
    let ci = rd(info.p_create_info);
    let mut out = rd(p_reqs);
    out.memory_requirements = if ci.flags & VK_BUFFER_CREATE_SPARSE_BINDING_BIT != 0 {
        VkMemoryRequirements {
            size: ci
                .size
                .checked_next_multiple_of(crate::memory::SPARSE_PAGE_BYTES)
                .unwrap_or(ci.size),
            alignment: crate::memory::SPARSE_PAGE_BYTES,
            memory_type_bits: 1 << crate::memory::MEM_TYPE_PRIVATE,
        }
    } else if let Ok(b) = VkBufferObj::new(dev.dev, ci.size, 0) {
        b.memory_requirements()
    } else {
        return;
    };
    wr(p_reqs, out);
    fill_dedicated_pnext(out.p_next);
}

pub unsafe extern "C" fn vk_bind_buffer_memory(
    device: usize,
    buffer: u64,
    memory: u64,
    offset: VkDeviceSize,
) -> VkResult {
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    let (Some(buf), Some(mem)) = (dev.buffers.get(buffer), dev.memories.get(memory)) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    match buf.bind(mem, offset) {
        Ok(()) => VK_SUCCESS,
        Err(e) => e,
    }
}

pub unsafe extern "C" fn vk_bind_buffer_memory2(
    device: usize,
    count: u32,
    p_infos: *const VkBindBufferMemoryInfo,
) -> VkResult {
    if count > 0 && p_infos.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    for i in 0..count as usize {
        let info = rd(p_infos.add(i));
        let r = vk_bind_buffer_memory(device, info.buffer, info.memory, info.memory_offset);
        if r != VK_SUCCESS {
            return r;
        }
    }
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_get_buffer_device_address(
    device: usize,
    p_info: *const VkBufferDeviceAddressInfo,
) -> u64 {
    let Some(dev) = get_dev(device) else {
        return 0;
    };
    if p_info.is_null() {
        return 0;
    }
    dev.buffers
        .get(rd(p_info).buffer)
        .and_then(|b| b.gpu_address())
        .unwrap_or(0)
}

unsafe fn fill_dedicated_pnext(mut p_next: *mut c_void) {
    let mut hops = 0usize;
    while !p_next.is_null() && hops < 32 {
        let hdr = rd(p_next as *const VkBaseOutStructure);
        if hdr.s_type == VK_STRUCTURE_TYPE_MEMORY_DEDICATED_REQUIREMENTS {
            wr((p_next as *mut u8).add(16) as *mut u32, VK_FALSE);
            wr((p_next as *mut u8).add(20) as *mut u32, VK_FALSE);
        }
        p_next = hdr.p_next as *mut c_void;
        hops += 1;
    }
}

pub unsafe extern "C" fn vk_create_image(
    device: usize,
    p_ci: *const VkImageCreateInfo,
    _p_allocator: *const c_void,
    p_image: *mut u64,
) -> VkResult {
    if !p_image.is_null() {
        wr(p_image, 0);
    }
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_ci.is_null() || p_image.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let ci = rd(p_ci);
    match VkImageObj::new(dev.dev, &ci) {
        Ok(img) => {
            wr(p_image, dev.images.insert(Arc::new(img)));
            VK_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "C" fn vk_destroy_image(
    device: usize,
    image: u64,
    _p_allocator: *const c_void,
) {
    if let Some(dev) = get_dev(device) {
        dev.images.remove(image);
    }
}

pub unsafe extern "C" fn vk_get_image_memory_requirements(
    device: usize,
    image: u64,
    p_reqs: *mut VkMemoryRequirements,
) {
    if p_reqs.is_null() {
        return;
    }
    if let Some(dev) = get_dev(device) {
        if let Some(img) = dev.images.get(image) {
            wr(p_reqs, img.memory_requirements());
        }
    }
}

pub unsafe extern "C" fn vk_get_image_memory_requirements2(
    device: usize,
    p_info: *const VkImageMemoryRequirementsInfo2,
    p_reqs: *mut VkMemoryRequirements2,
) {
    if p_info.is_null() || p_reqs.is_null() {
        return;
    }
    let info = rd(p_info);
    let plane = find_pnext::<VkImagePlaneMemoryRequirementsInfo>(
        info.p_next,
        VK_STRUCTURE_TYPE_IMAGE_PLANE_MEMORY_REQUIREMENTS_INFO,
    )
    .and_then(|pi| crate::resource::ycbcr_plane_index(pi.plane_aspect));
    let mut out = rd(p_reqs);
    if let Some(dev) = get_dev(device) {
        if let Some(img) = dev.images.get(info.image) {
            out.memory_requirements = img.plane_memory_requirements(plane);
        }
    }
    wr(p_reqs, out);
    fill_dedicated_pnext(out.p_next);
}

pub unsafe extern "C" fn vk_get_device_image_memory_requirements(
    device: usize,
    p_info: *const VkDeviceImageMemoryRequirements,
    p_reqs: *mut VkMemoryRequirements2,
) {
    let Some(dev) = get_dev(device) else {
        return;
    };
    if p_info.is_null() || p_reqs.is_null() {
        return;
    }
    let info = rd(p_info);
    if info.p_create_info.is_null() {
        return;
    }
    let ci = rd(info.p_create_info);
    if let Ok(reqs) = image_memory_requirements(dev.dev, &ci) {
        let mut out = rd(p_reqs);
        out.memory_requirements = reqs;
        wr(p_reqs, out);
        fill_dedicated_pnext(out.p_next);
    }
}

pub unsafe extern "C" fn vk_bind_image_memory(
    device: usize,
    image: u64,
    memory: u64,
    offset: VkDeviceSize,
) -> VkResult {
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    let (Some(img), Some(mem)) = (dev.images.get(image), dev.memories.get(memory)) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    match img.bind(mem, offset) {
        Ok(()) => VK_SUCCESS,
        Err(e) => e,
    }
}

pub unsafe extern "C" fn vk_bind_image_memory2(
    device: usize,
    count: u32,
    p_infos: *const VkBindImageMemoryInfo,
) -> VkResult {
    if count > 0 && p_infos.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    for i in 0..count as usize {
        let info = rd(p_infos.add(i));
        let plane = find_pnext::<VkBindImagePlaneMemoryInfo>(
            info.p_next,
            VK_STRUCTURE_TYPE_BIND_IMAGE_PLANE_MEMORY_INFO,
        )
        .and_then(|pi| crate::resource::ycbcr_plane_index(pi.plane_aspect));
        let (Some(img), Some(mem)) = (dev.images.get(info.image), dev.memories.get(info.memory))
        else {
            return VK_ERROR_INITIALIZATION_FAILED;
        };
        if let Err(e) = img.bind_plane(plane, mem, info.memory_offset) {
            return e;
        }
    }
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_get_image_subresource_layout(
    device: usize,
    image: u64,
    p_subresource: *const VkImageSubresource,
    p_layout: *mut VkSubresourceLayout,
) {
    use objc2_metal::MTLDevice;
    if p_layout.is_null() {
        return;
    }
    let Some(dev) = get_dev(device) else {
        return;
    };
    let Some(img) = dev.images.get(image) else {
        return;
    };
    if img.is_ycbcr() {
        let plane = if !p_subresource.is_null() {
            crate::resource::ycbcr_plane_index(rd(p_subresource).aspect_mask).unwrap_or(0)
        } else {
            0
        };
        if let Some(layout) = img.plane_layout(plane) {
            wr(p_layout, layout);
        }
        return;
    }
    let (bpb, bw, bh) = vk_format_block_info(img.format).unwrap_or((4, 1, 1));
    let align = dev
        .dev
        .dev
        .minimumLinearTextureAlignmentForPixelFormat(img.mtl_format)
        .max(16) as u64;
    let raw_row = (img.extent.width.div_ceil(bw) as u64) * bpb as u64;
    let row_pitch = raw_row.next_multiple_of(align);
    let rows = img.extent.height.div_ceil(bh) as u64;
    let slice = row_pitch * rows;
    wr(
        p_layout,
        VkSubresourceLayout {
            offset: 0,
            size: slice * img.extent.depth.max(1) as u64,
            row_pitch,
            array_pitch: slice,
            depth_pitch: slice,
        },
    );
}

pub unsafe extern "C" fn vk_create_buffer_view(
    device: usize,
    p_ci: *const VkBufferViewCreateInfo,
    _p_allocator: *const c_void,
    p_view: *mut u64,
) -> VkResult {
    if !p_view.is_null() {
        wr(p_view, 0);
    }
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_ci.is_null() || p_view.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let ci = rd(p_ci);
    let Some(buffer) = dev.buffers.get(ci.buffer) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    match VkBufferViewObj::new(dev.dev, buffer, &ci) {
        Ok(v) => {
            wr(p_view, dev.buffer_views.insert(Arc::new(v)));
            VK_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "C" fn vk_destroy_buffer_view(
    device: usize,
    view: u64,
    _p_allocator: *const c_void,
) {
    if let Some(dev) = get_dev(device) {
        dev.buffer_views.remove(view);
    }
}

pub unsafe extern "C" fn vk_create_image_view(
    device: usize,
    p_ci: *const VkImageViewCreateInfo,
    _p_allocator: *const c_void,
    p_view: *mut u64,
) -> VkResult {
    if !p_view.is_null() {
        wr(p_view, 0);
    }
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_ci.is_null() || p_view.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let ci = rd(p_ci);
    let Some(img) = dev.images.get(ci.image) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    let ycbcr = find_pnext::<VkSamplerYcbcrConversionInfo>(
        ci.p_next,
        VK_STRUCTURE_TYPE_SAMPLER_YCBCR_CONVERSION_INFO,
    )
    .and_then(|yi| dev.ycbcr_conversions.get(yi.conversion));
    let min_lod = find_pnext::<VkImageViewMinLodCreateInfoEXT>(
        ci.p_next,
        VK_STRUCTURE_TYPE_IMAGE_VIEW_MIN_LOD_CREATE_INFO_EXT,
    )
    .map_or(0.0, |i| i.min_lod);
    match VkImageViewObj::new(img, &ci, ycbcr, min_lod) {
        Ok(v) => {
            wr(p_view, dev.image_views.insert(Arc::new(v)));
            VK_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "C" fn vk_destroy_image_view(
    device: usize,
    view: u64,
    _p_allocator: *const c_void,
) {
    if let Some(dev) = get_dev(device) {
        dev.image_views.remove(view);
    }
}

pub unsafe extern "C" fn vk_create_sampler(
    device: usize,
    p_ci: *const VkSamplerCreateInfo,
    _p_allocator: *const c_void,
    p_sampler: *mut u64,
) -> VkResult {
    if !p_sampler.is_null() {
        wr(p_sampler, 0);
    }
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_ci.is_null() || p_sampler.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let ci = rd(p_ci);
    let ycbcr = find_pnext::<VkSamplerYcbcrConversionInfo>(
        ci.p_next,
        VK_STRUCTURE_TYPE_SAMPLER_YCBCR_CONVERSION_INFO,
    )
    .and_then(|yi| dev.ycbcr_conversions.get(yi.conversion));
    match VkSamplerObj::new(dev.dev, &ci, ycbcr) {
        Ok(s) => {
            wr(p_sampler, dev.samplers.insert(Arc::new(s)));
            VK_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "C" fn vk_destroy_sampler(
    device: usize,
    sampler: u64,
    _p_allocator: *const c_void,
) {
    if let Some(dev) = get_dev(device) {
        dev.samplers.remove(sampler);
    }
}

// ---------------------------------------------------------------------------
// Descriptors & Layouts
// ---------------------------------------------------------------------------

pub unsafe extern "C" fn vk_create_descriptor_set_layout(
    device: usize,
    p_ci: *const VkDescriptorSetLayoutCreateInfo,
    _p_allocator: *const c_void,
    p_layout: *mut u64,
) -> VkResult {
    if !p_layout.is_null() {
        wr(p_layout, 0);
    }
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_ci.is_null() || p_layout.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let ci = rd(p_ci);
    let binding_flags = find_pnext::<VkDescriptorSetLayoutBindingFlagsCreateInfo>(
        ci.p_next,
        VK_STRUCTURE_TYPE_DESCRIPTOR_SET_LAYOUT_BINDING_FLAGS_CREATE_INFO,
    );
    let mut bindings = Vec::with_capacity(ci.binding_count as usize);
    if ci.binding_count > 0 && !ci.p_bindings.is_null() {
        for i in 0..ci.binding_count as usize {
            let b = rd(ci.p_bindings.add(i));
            let bflags = binding_flags
                .as_ref()
                .filter(|bf| (i as u32) < bf.binding_count && !bf.p_binding_flags.is_null())
                .map(|bf| rd(bf.p_binding_flags.add(i)))
                .unwrap_or(0);
            let mut imm = Vec::new();
            if !b.p_immutable_samplers.is_null()
                && matches!(
                    b.descriptor_type,
                    VK_DESCRIPTOR_TYPE_SAMPLER | VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER
                )
            {
                for j in 0..b.descriptor_count as usize {
                    let sh = rd(b.p_immutable_samplers.add(j));
                    if let Some(s) = dev.samplers.get(sh) {
                        imm.push(s);
                    }
                }
            }
            bindings.push(LayoutBinding {
                binding: b.binding,
                descriptor_type: b.descriptor_type,
                descriptor_count: b.descriptor_count,
                partially_bound: bflags & VK_DESCRIPTOR_BINDING_PARTIALLY_BOUND_BIT != 0,
                variable_count: bflags & VK_DESCRIPTOR_BINDING_VARIABLE_DESCRIPTOR_COUNT_BIT != 0,
                immutable_samplers: imm,
            });
        }
    }
    bindings.sort_by_key(|b| b.binding);
    wr(
        p_layout,
        dev.set_layouts
            .insert(Arc::new(VkDescriptorSetLayoutObj { bindings })),
    );
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_destroy_descriptor_set_layout(
    device: usize,
    layout: u64,
    _p_allocator: *const c_void,
) {
    if let Some(dev) = get_dev(device) {
        dev.set_layouts.remove(layout);
    }
}

pub unsafe extern "C" fn vk_get_descriptor_set_layout_support(
    _device: usize,
    _p_ci: *const VkDescriptorSetLayoutCreateInfo,
    p_support: *mut VkDescriptorSetLayoutSupport,
) {
    if !p_support.is_null() {
        let mut s = rd(p_support);
        s.supported = VK_TRUE;
        wr(p_support, s);
    }
}

pub unsafe extern "C" fn vk_create_pipeline_layout(
    device: usize,
    p_ci: *const VkPipelineLayoutCreateInfo,
    _p_allocator: *const c_void,
    p_layout: *mut u64,
) -> VkResult {
    if !p_layout.is_null() {
        wr(p_layout, 0);
    }
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_ci.is_null() || p_layout.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let ci = rd(p_ci);
    let mut set_layouts = Vec::with_capacity(ci.set_layout_count as usize);
    if ci.set_layout_count > 0 && !ci.p_set_layouts.is_null() {
        for i in 0..ci.set_layout_count as usize {
            let lh = rd(ci.p_set_layouts.add(i));
            if let Some(l) = dev.set_layouts.get(lh) {
                set_layouts.push(l);
            } else {
                set_layouts.push(Arc::new(VkDescriptorSetLayoutObj {
                    bindings: Vec::new(),
                }));
            }
        }
    }
    wr(
        p_layout,
        dev.pipeline_layouts.insert(Arc::new(VkPipelineLayoutObj {
            _set_layouts: set_layouts,
        })),
    );
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_destroy_pipeline_layout(
    device: usize,
    layout: u64,
    _p_allocator: *const c_void,
) {
    if let Some(dev) = get_dev(device) {
        dev.pipeline_layouts.remove(layout);
    }
}

pub unsafe extern "C" fn vk_create_descriptor_pool(
    device: usize,
    p_ci: *const VkDescriptorPoolCreateInfo,
    _p_allocator: *const c_void,
    p_pool: *mut u64,
) -> VkResult {
    if !p_pool.is_null() {
        wr(p_pool, 0);
    }
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_ci.is_null() || p_pool.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    wr(p_pool, dev.descriptor_pools.insert(Arc::new(VkDescriptorPoolObj)));
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_destroy_descriptor_pool(
    device: usize,
    pool: u64,
    _p_allocator: *const c_void,
) {
    if let Some(dev) = get_dev(device) {
        dev.descriptor_sets.retain(|_, s| s.pool_id != pool);
        dev.descriptor_pools.remove(pool);
    }
}

pub unsafe extern "C" fn vk_reset_descriptor_pool(
    device: usize,
    pool: u64,
    _flags: VkFlags,
) -> VkResult {
    if let Some(dev) = get_dev(device) {
        dev.descriptor_sets.retain(|_, s| s.pool_id != pool);
        VK_SUCCESS
    } else {
        VK_ERROR_INITIALIZATION_FAILED
    }
}

pub unsafe extern "C" fn vk_allocate_descriptor_sets(
    device: usize,
    p_info: *const VkDescriptorSetAllocateInfo,
    p_sets: *mut u64,
) -> VkResult {
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_info.is_null() || p_sets.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let info = rd(p_info);
    if dev.descriptor_pools.get(info.descriptor_pool).is_none() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let var_info = find_pnext::<VkDescriptorSetVariableDescriptorCountAllocateInfo>(
        info.p_next,
        VK_STRUCTURE_TYPE_DESCRIPTOR_SET_VARIABLE_DESCRIPTOR_COUNT_ALLOCATE_INFO,
    );
    for i in 0..info.descriptor_set_count as usize {
        let lh = rd(info.p_set_layouts.add(i));
        let Some(layout) = dev.set_layouts.get(lh) else {
            return VK_ERROR_INITIALIZATION_FAILED;
        };
        let var_count = var_info
            .as_ref()
            .filter(|vi| (i as u32) < vi.descriptor_set_count && !vi.p_descriptor_counts.is_null())
            .map(|vi| rd(vi.p_descriptor_counts.add(i)));
        let set = Arc::new(VkDescriptorSetObj::new(
            info.descriptor_pool,
            layout,
            var_count,
        ));
        wr(p_sets.add(i), dev.descriptor_sets.insert(set));
    }
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_free_descriptor_sets(
    device: usize,
    _pool: u64,
    count: u32,
    p_sets: *const u64,
) -> VkResult {
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if count > 0 && !p_sets.is_null() {
        for i in 0..count as usize {
            dev.descriptor_sets.remove(rd(p_sets.add(i)));
        }
    }
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_update_descriptor_sets(
    device: usize,
    write_count: u32,
    p_writes: *const VkWriteDescriptorSet,
    copy_count: u32,
    p_copies: *const VkCopyDescriptorSet,
) {
    let Some(dev) = get_dev(device) else {
        return;
    };
    if write_count > 0 && !p_writes.is_null() {
        for i in 0..write_count as usize {
            let w = rd(p_writes.add(i));
            let Some(set) = dev.descriptor_sets.get(w.dst_set) else {
                continue;
            };
            set.mutate(|entries| {
            for j in 0..w.descriptor_count {
                let elem = w.dst_array_element + j;
                match w.descriptor_type {
                    VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER
                    | VK_DESCRIPTOR_TYPE_STORAGE_BUFFER
                    | VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER_DYNAMIC
                    | VK_DESCRIPTOR_TYPE_STORAGE_BUFFER_DYNAMIC => {
                        if !w.p_buffer_info.is_null() {
                            let bi = rd(w.p_buffer_info.add(j as usize));
                            if let Some(buffer) = dev.buffers.get(bi.buffer) {
                                entries.insert(
                                    (w.dst_binding, elem),
                                    DescriptorValue::Buffer {
                                        buffer,
                                        offset: bi.offset,
                                        range: bi.range,
                                    },
                                );
                            }
                        }
                    }
                    VK_DESCRIPTOR_TYPE_SAMPLER
                    | VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER
                    | VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE
                    | VK_DESCRIPTOR_TYPE_STORAGE_IMAGE
                    | VK_DESCRIPTOR_TYPE_INPUT_ATTACHMENT => {
                        if !w.p_image_info.is_null() {
                            let ii = rd(w.p_image_info.add(j as usize));
                            let view = dev.image_views.get(ii.image_view);
                            let sampler = set
                                .immutable_sampler(w.dst_binding, elem)
                                .or_else(|| dev.samplers.get(ii.sampler));
                            entries.insert(
                                (w.dst_binding, elem),
                                DescriptorValue::Image { view, sampler },
                            );
                        }
                    }
                    VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER
                    | VK_DESCRIPTOR_TYPE_STORAGE_TEXEL_BUFFER => {
                        if !w.p_texel_buffer_view.is_null() {
                            let h = rd(w.p_texel_buffer_view.add(j as usize));
                            if let Some(v) = dev.buffer_views.get(h) {
                                entries.insert((w.dst_binding, elem), DescriptorValue::TexelBuffer(v));
                            }
                        }
                    }
                    VK_DESCRIPTOR_TYPE_ACCELERATION_STRUCTURE_KHR => {
                        if let Some(asi) =
                            find_pnext::<VkWriteDescriptorSetAccelerationStructureKHR>(
                                w.p_next,
                                VK_STRUCTURE_TYPE_WRITE_DESCRIPTOR_SET_ACCELERATION_STRUCTURE_KHR,
                            )
                        {
                            if j < asi.acceleration_structure_count
                                && !asi.p_acceleration_structures.is_null()
                            {
                                let ash = rd(asi.p_acceleration_structures.add(j as usize));
                                if let Some(as_obj) = dev.acceleration_structures.get(ash) {
                                    entries.insert(
                                        (w.dst_binding, elem),
                                        DescriptorValue::AccelerationStructure(as_obj),
                                    );
                                }
                            }
                        }
                    }
                    _ => {}
                }
            }
            });
        }
    }
    if copy_count > 0 && !p_copies.is_null() {
        for i in 0..copy_count as usize {
            let c = rd(p_copies.add(i));
            let (Some(src), Some(dst)) = (
                dev.descriptor_sets.get(c.src_set),
                dev.descriptor_sets.get(c.dst_set),
            ) else {
                continue;
            };
            let vals: Vec<_> = {
                let (sg, _) = src.snapshot();
                (0..c.descriptor_count)
                    .map(|j| sg.get(&(c.src_binding, c.src_array_element + j)).cloned())
                    .collect()
            };
            dst.mutate(|dg| {
                for (j, v) in vals.into_iter().enumerate() {
                    if let Some(val) = v {
                        dg.insert((c.dst_binding, c.dst_array_element + j as u32), val);
                    }
                }
            });
        }
    }
}

// ---------------------------------------------------------------------------
// Shaders, RenderPasses, Framebuffers, Pipelines
// ---------------------------------------------------------------------------

pub unsafe extern "C" fn vk_create_shader_module(
    device: usize,
    p_ci: *const VkShaderModuleCreateInfo,
    _p_allocator: *const c_void,
    p_module: *mut u64,
) -> VkResult {
    if !p_module.is_null() {
        wr(p_module, 0);
    }
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_ci.is_null() || p_module.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let ci = rd(p_ci);
    if ci.code_size < 20 || ci.code_size % 4 != 0 || ci.p_code.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let mut spirv = vec![0u8; ci.code_size];
    std::ptr::copy_nonoverlapping(ci.p_code as *const u8, spirv.as_mut_ptr(), ci.code_size);
    match VkShaderModuleObj::new(spirv) {
        Ok(m) => {
            wr(p_module, dev.shader_modules.insert(Arc::new(m)));
            VK_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "C" fn vk_destroy_shader_module(
    device: usize,
    module: u64,
    _p_allocator: *const c_void,
) {
    if let Some(dev) = get_dev(device) {
        dev.shader_modules.remove(module);
    }
}

pub unsafe extern "C" fn vk_create_pipeline_cache(
    device: usize,
    _p_ci: *const c_void,
    _p_allocator: *const c_void,
    p_cache: *mut u64,
) -> VkResult {
    if !p_cache.is_null() {
        wr(p_cache, 0);
    }
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_cache.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    wr(p_cache, dev.pipeline_caches.insert(Arc::new(VkPipelineCacheObj)));
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_destroy_pipeline_cache(
    device: usize,
    cache: u64,
    _p_allocator: *const c_void,
) {
    if let Some(dev) = get_dev(device) {
        dev.pipeline_caches.remove(cache);
    }
}

pub unsafe extern "C" fn vk_get_pipeline_cache_data(
    _device: usize,
    _cache: u64,
    p_size: *mut usize,
    p_data: *mut c_void,
) -> VkResult {
    const HEADER: [u8; 32] = {
        let mut h = [0u8; 32];
        h[0] = 32; // headerSize
        h[4] = 1;  // VK_PIPELINE_CACHE_HEADER_VERSION_ONE
        h[8] = 0x6B;
        h[9] = 0x10; // vendorID 0x106B
        h
    };
    if p_size.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    if p_data.is_null() {
        wr(p_size, HEADER.len());
        return VK_SUCCESS;
    }
    let cap = rd(p_size);
    if cap < HEADER.len() {
        wr(p_size, 0);
        return VK_INCOMPLETE;
    }
    std::ptr::copy_nonoverlapping(HEADER.as_ptr(), p_data as *mut u8, HEADER.len());
    wr(p_size, HEADER.len());
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_merge_pipeline_caches(
    _device: usize,
    _dst: u64,
    _count: u32,
    _srcs: *const u64,
) -> VkResult {
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_create_render_pass(
    device: usize,
    p_ci: *const VkRenderPassCreateInfo,
    _p_allocator: *const c_void,
    p_rp: *mut u64,
) -> VkResult {
    if !p_rp.is_null() {
        wr(p_rp, 0);
    }
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_ci.is_null() || p_rp.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let ci = rd(p_ci);
    let mut attachments = Vec::with_capacity(ci.attachment_count as usize);
    if ci.attachment_count > 0 && !ci.p_attachments.is_null() {
        for i in 0..ci.attachment_count as usize {
            let a = rd(ci.p_attachments.add(i));
            attachments.push(AttachmentDesc {
                format: a.format,
                load_op: a.load_op,
                store_op: a.store_op,
                stencil_load_op: a.stencil_load_op,
                stencil_store_op: a.stencil_store_op,
            });
        }
    }
    let mut subpasses = Vec::with_capacity(ci.subpass_count as usize);
    if ci.subpass_count > 0 && !ci.p_subpasses.is_null() {
        for i in 0..ci.subpass_count as usize {
            let sp = rd(ci.p_subpasses.add(i));
            let mut color = Vec::new();
            let mut resolve = Vec::new();
            if sp.color_attachment_count > 0 && !sp.p_color_attachments.is_null() {
                for j in 0..sp.color_attachment_count as usize {
                    color.push(rd(sp.p_color_attachments.add(j)).attachment);
                }
            }
            if sp.color_attachment_count > 0 && !sp.p_resolve_attachments.is_null() {
                for j in 0..sp.color_attachment_count as usize {
                    resolve.push(rd(sp.p_resolve_attachments.add(j)).attachment);
                }
            }
            let ds = if !sp.p_depth_stencil_attachment.is_null() {
                let a = rd(sp.p_depth_stencil_attachment).attachment;
                (a != VK_ATTACHMENT_UNUSED).then_some(a)
            } else {
                None
            };
            subpasses.push(SubpassDesc {
                color_attachments: color,
                resolve_attachments: resolve,
                depth_stencil_attachment: ds,
            });
        }
    }
    wr(
        p_rp,
        dev.render_passes.insert(Arc::new(VkRenderPassObj::new(
            attachments,
            subpasses,
        ))),
    );
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_create_render_pass2(
    device: usize,
    p_ci: *const VkRenderPassCreateInfo2,
    _p_allocator: *const c_void,
    p_rp: *mut u64,
) -> VkResult {
    if !p_rp.is_null() {
        wr(p_rp, 0);
    }
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_ci.is_null() || p_rp.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let ci = rd(p_ci);
    let mut attachments = Vec::with_capacity(ci.attachment_count as usize);
    if ci.attachment_count > 0 && !ci.p_attachments.is_null() {
        for i in 0..ci.attachment_count as usize {
            let a = rd(ci.p_attachments.add(i));
            attachments.push(AttachmentDesc {
                format: a.format,
                load_op: a.load_op,
                store_op: a.store_op,
                stencil_load_op: a.stencil_load_op,
                stencil_store_op: a.stencil_store_op,
            });
        }
    }
    let mut subpasses = Vec::with_capacity(ci.subpass_count as usize);
    if ci.subpass_count > 0 && !ci.p_subpasses.is_null() {
        for i in 0..ci.subpass_count as usize {
            let sp = rd(ci.p_subpasses.add(i));
            let mut color = Vec::new();
            let mut resolve = Vec::new();
            if sp.color_attachment_count > 0 && !sp.p_color_attachments.is_null() {
                for j in 0..sp.color_attachment_count as usize {
                    color.push(rd(sp.p_color_attachments.add(j)).attachment);
                }
            }
            if sp.color_attachment_count > 0 && !sp.p_resolve_attachments.is_null() {
                for j in 0..sp.color_attachment_count as usize {
                    resolve.push(rd(sp.p_resolve_attachments.add(j)).attachment);
                }
            }
            let ds = if !sp.p_depth_stencil_attachment.is_null() {
                let a = rd(sp.p_depth_stencil_attachment).attachment;
                (a != VK_ATTACHMENT_UNUSED).then_some(a)
            } else {
                None
            };
            subpasses.push(SubpassDesc {
                color_attachments: color,
                resolve_attachments: resolve,
                depth_stencil_attachment: ds,
            });
        }
    }
    wr(
        p_rp,
        dev.render_passes.insert(Arc::new(VkRenderPassObj::new(
            attachments,
            subpasses,
        ))),
    );
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_destroy_render_pass(
    device: usize,
    rp: u64,
    _p_allocator: *const c_void,
) {
    if let Some(dev) = get_dev(device) {
        dev.render_passes.remove(rp);
    }
}

pub unsafe extern "C" fn vk_get_render_area_granularity(
    _device: usize,
    _rp: u64,
    p_granularity: *mut VkExtent2D,
) {
    if !p_granularity.is_null() {
        wr(
            p_granularity,
            VkExtent2D {
                width: 1,
                height: 1,
            },
        );
    }
}

pub unsafe extern "C" fn vk_create_framebuffer(
    device: usize,
    p_ci: *const VkFramebufferCreateInfo,
    _p_allocator: *const c_void,
    p_fb: *mut u64,
) -> VkResult {
    if !p_fb.is_null() {
        wr(p_fb, 0);
    }
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_ci.is_null() || p_fb.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let ci = rd(p_ci);
    let Some(rp) = dev.render_passes.get(ci.render_pass) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    let mut attachments = Vec::with_capacity(ci.attachment_count as usize);
    if ci.attachment_count > 0 && !ci.p_attachments.is_null() {
        for i in 0..ci.attachment_count as usize {
            let vh = rd(ci.p_attachments.add(i));
            let Some(v) = dev.image_views.get(vh) else {
                return VK_ERROR_INITIALIZATION_FAILED;
            };
            attachments.push(v);
        }
    }
    wr(
        p_fb,
        dev.framebuffers.insert(Arc::new(VkFramebufferObj {
            _render_pass: rp,
            attachments,
            width: ci.width,
            height: ci.height,
            layers: ci.layers.max(1),
        })),
    );
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_destroy_framebuffer(
    device: usize,
    fb: u64,
    _p_allocator: *const c_void,
) {
    if let Some(dev) = get_dev(device) {
        dev.framebuffers.remove(fb);
    }
}

pub unsafe extern "C" fn vk_create_compute_pipelines(
    device: usize,
    _cache: u64,
    count: u32,
    p_cis: *const VkComputePipelineCreateInfo,
    _p_allocator: *const c_void,
    p_pipelines: *mut u64,
) -> VkResult {
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if count > 0 && (p_cis.is_null() || p_pipelines.is_null()) {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    for i in 0..count as usize {
        wr(p_pipelines.add(i), 0);
    }
    let mut created = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let ci = rd(p_cis.add(i));
        let Some(module) = dev.shader_modules.get(ci.stage.module) else {
            return VK_ERROR_INITIALIZATION_FAILED;
        };
        match create_compute_pipeline(dev.dev, &ci, &module) {
            Ok(p) => created.push(Arc::new(p)),
            Err(e) => {
                log::error!(target: "vulkan", "vkCreateComputePipelines[{i}]: {e}");
                return VK_ERROR_INITIALIZATION_FAILED;
            }
        }
    }
    for (i, p) in created.into_iter().enumerate() {
        wr(p_pipelines.add(i), dev.pipelines.insert(p));
    }
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_create_graphics_pipelines(
    device: usize,
    _cache: u64,
    count: u32,
    p_cis: *const VkGraphicsPipelineCreateInfo,
    _p_allocator: *const c_void,
    p_pipelines: *mut u64,
) -> VkResult {
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if count > 0 && (p_cis.is_null() || p_pipelines.is_null()) {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    for i in 0..count as usize {
        wr(p_pipelines.add(i), 0);
    }
    let mut created = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let ci = rd(p_cis.add(i));
        let rp = if ci.render_pass != 0 {
            dev.render_passes.get(ci.render_pass)
        } else {
            None
        };
        match create_graphics_pipeline(dev.dev, &ci, |h| dev.shader_modules.get(h), rp.as_deref()) {
            Ok(p) => created.push(Arc::new(p)),
            Err(e) => {
                log::error!(target: "vulkan", "vkCreateGraphicsPipelines[{i}]: {e}");
                return VK_ERROR_INITIALIZATION_FAILED;
            }
        }
    }
    for (i, p) in created.into_iter().enumerate() {
        wr(p_pipelines.add(i), dev.pipelines.insert(p));
    }
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_destroy_pipeline(
    device: usize,
    pipeline: u64,
    _p_allocator: *const c_void,
) {
    if let Some(dev) = get_dev(device) {
        dev.pipelines.remove(pipeline);
    }
}

// ---------------------------------------------------------------------------
// Sync
// ---------------------------------------------------------------------------

pub unsafe extern "C" fn vk_create_fence(
    device: usize,
    p_ci: *const VkFenceCreateInfo,
    _p_allocator: *const c_void,
    p_fence: *mut u64,
) -> VkResult {
    if !p_fence.is_null() {
        wr(p_fence, 0);
    }
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_ci.is_null() || p_fence.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let signaled = rd(p_ci).flags & VK_FENCE_CREATE_SIGNALED_BIT != 0;
    let Some(f) = VkFenceObj::new(signaled) else {
        return VK_ERROR_OUT_OF_HOST_MEMORY;
    };
    wr(p_fence, dev.fences.insert(Arc::new(f)));
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_destroy_fence(
    device: usize,
    fence: u64,
    _p_allocator: *const c_void,
) {
    if let Some(dev) = get_dev(device) {
        dev.fences.remove(fence);
    }
}

pub unsafe extern "C" fn vk_reset_fences(
    device: usize,
    count: u32,
    p_fences: *const u64,
) -> VkResult {
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if count > 0 && !p_fences.is_null() {
        for i in 0..count as usize {
            if let Some(f) = dev.fences.get(rd(p_fences.add(i))) {
                f.reset();
            }
        }
    }
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_get_fence_status(device: usize, fence: u64) -> VkResult {
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    let Some(f) = dev.fences.get(fence) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if f.is_signaled() {
        VK_SUCCESS
    } else {
        VK_NOT_READY
    }
}

pub unsafe extern "C" fn vk_wait_for_fences(
    device: usize,
    count: u32,
    p_fences: *const u64,
    wait_all: VkBool32,
    timeout: u64,
) -> VkResult {
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if count == 0 {
        return VK_SUCCESS;
    }
    if p_fences.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let mut list = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        if let Some(f) = dev.fences.get(rd(p_fences.add(i))) {
            list.push(f);
        } else {
            return VK_ERROR_INITIALIZATION_FAILED;
        }
    }
    if VkFenceObj::wait_many(&list, wait_all != 0, timeout) {
        VK_SUCCESS
    } else {
        VK_TIMEOUT
    }
}

pub unsafe extern "C" fn vk_create_semaphore(
    device: usize,
    p_ci: *const VkSemaphoreCreateInfo,
    _p_allocator: *const c_void,
    p_sem: *mut u64,
) -> VkResult {
    if !p_sem.is_null() {
        wr(p_sem, 0);
    }
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_ci.is_null() || p_sem.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let ci = rd(p_ci);
    let sem = if let Some(ti) = find_pnext::<VkSemaphoreTypeCreateInfo>(
        ci.p_next,
        VK_STRUCTURE_TYPE_SEMAPHORE_TYPE_CREATE_INFO,
    ) {
        if ti.semaphore_type == VK_SEMAPHORE_TYPE_TIMELINE {
            VkSemaphoreObj::new_timeline(ti.initial_value)
        } else {
            VkSemaphoreObj::new_binary()
        }
    } else {
        VkSemaphoreObj::new_binary()
    };
    let Some(s) = sem else {
        return VK_ERROR_OUT_OF_HOST_MEMORY;
    };
    wr(p_sem, dev.semaphores.insert(Arc::new(s)));
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_destroy_semaphore(
    device: usize,
    sem: u64,
    _p_allocator: *const c_void,
) {
    if let Some(dev) = get_dev(device) {
        dev.semaphores.remove(sem);
    }
}

pub unsafe extern "C" fn vk_get_semaphore_counter_value(
    device: usize,
    sem: u64,
    p_value: *mut u64,
) -> VkResult {
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    let Some(s) = dev.semaphores.get(sem) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_value.is_null() || !s.is_timeline() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    wr(p_value, s.counter_value());
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_signal_semaphore(
    device: usize,
    p_info: *const VkSemaphoreSignalInfo,
) -> VkResult {
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_info.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let info = rd(p_info);
    let Some(s) = dev.semaphores.get(info.semaphore) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    s.signal_cpu(info.value);
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_wait_semaphores(
    device: usize,
    p_info: *const VkSemaphoreWaitInfo,
    timeout: u64,
) -> VkResult {
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_info.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let info = rd(p_info);
    if info.semaphore_count == 0 {
        return VK_SUCCESS;
    }
    if info.p_semaphores.is_null() || info.p_values.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let mut items = Vec::with_capacity(info.semaphore_count as usize);
    for i in 0..info.semaphore_count as usize {
        let Some(s) = dev.semaphores.get(rd(info.p_semaphores.add(i))) else {
            return VK_ERROR_INITIALIZATION_FAILED;
        };
        items.push((s, rd(info.p_values.add(i))));
    }
    let wait_all = (info.flags & VK_SEMAPHORE_WAIT_ANY_BIT) == 0;
    if VkSemaphoreObj::wait_many(&items, wait_all, timeout) {
        VK_SUCCESS
    } else {
        VK_TIMEOUT
    }
}

pub unsafe extern "C" fn vk_create_event(
    device: usize,
    _p_ci: *const c_void,
    _p_allocator: *const c_void,
    p_event: *mut u64,
) -> VkResult {
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_event.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    wr(p_event, dev.events.insert(Arc::new(VkEventObj::new())));
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_destroy_event(
    device: usize,
    event: u64,
    _p_allocator: *const c_void,
) {
    if let Some(dev) = get_dev(device) {
        dev.events.remove(event);
    }
}

pub unsafe extern "C" fn vk_get_event_status(device: usize, event: u64) -> VkResult {
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    match dev.events.get(event) {
        Some(e) if e.is_set() => VK_EVENT_SET,
        Some(_) => VK_EVENT_RESET,
        None => VK_ERROR_INITIALIZATION_FAILED,
    }
}

pub unsafe extern "C" fn vk_set_event(device: usize, event: u64) -> VkResult {
    if let Some(e) = get_dev(device).and_then(|d| d.events.get(event)) {
        e.set();
        VK_SUCCESS
    } else {
        VK_ERROR_INITIALIZATION_FAILED
    }
}

pub unsafe extern "C" fn vk_reset_event(device: usize, event: u64) -> VkResult {
    if let Some(e) = get_dev(device).and_then(|d| d.events.get(event)) {
        e.reset();
        VK_SUCCESS
    } else {
        VK_ERROR_INITIALIZATION_FAILED
    }
}

// ---------------------------------------------------------------------------
// Command Pools & Command Buffers
// ---------------------------------------------------------------------------

pub unsafe extern "C" fn vk_create_command_pool(
    device: usize,
    p_ci: *const VkCommandPoolCreateInfo,
    _p_allocator: *const c_void,
    p_pool: *mut u64,
) -> VkResult {
    if !p_pool.is_null() {
        wr(p_pool, 0);
    }
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_ci.is_null() || p_pool.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    wr(p_pool, dev.command_pools.insert(Arc::new(VkCommandPoolObj)));
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_destroy_command_pool(
    device: usize,
    pool: u64,
    _p_allocator: *const c_void,
) {
    let reg = registry();
    if let Some(dev) = get_dev(device) {
        let ptr = Arc::as_ptr(&dev);
        reg.command_buffers
            .retain(|_, e| !(Arc::as_ptr(&e.device) == ptr && e.cmd.pool_id == pool));
        dev.command_pools.remove(pool);
    }
}

pub unsafe extern "C" fn vk_reset_command_pool(
    device: usize,
    pool: u64,
    _flags: VkFlags,
) -> VkResult {
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    let ptr = Arc::as_ptr(&dev);
    for e in registry().command_buffers.snapshot() {
        if Arc::as_ptr(&e.device) == ptr && e.cmd.pool_id == pool {
            e.cmd.reset();
        }
    }
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_trim_command_pool(_device: usize, _pool: u64, _flags: VkFlags) {}

pub unsafe extern "C" fn vk_allocate_command_buffers(
    device: usize,
    p_info: *const VkCommandBufferAllocateInfo,
    p_cbs: *mut usize,
) -> VkResult {
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_info.is_null() || p_cbs.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let info = rd(p_info);
    if dev.command_pools.get(info.command_pool).is_none() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let reg = registry();
    for i in 0..info.command_buffer_count as usize {
        let entry = Arc::new(CmdBufEntry {
            device: Arc::clone(&dev),
            cmd: Arc::new(VkCommandBufferObj::new(info.command_pool)),
        });
        wr(p_cbs.add(i), reg.command_buffers.insert_usize(entry));
    }
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_free_command_buffers(
    _device: usize,
    _pool: u64,
    count: u32,
    p_cbs: *const usize,
) {
    let reg = registry();
    if count > 0 && !p_cbs.is_null() {
        for i in 0..count as usize {
            reg.command_buffers.remove_usize(rd(p_cbs.add(i)));
        }
    }
}

pub unsafe extern "C" fn vk_begin_command_buffer(cmd: usize, _p_info: *const c_void) -> VkResult {
    let Some(e) = get_cmd(cmd) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    e.cmd.reset();
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_end_command_buffer(cmd: usize) -> VkResult {
    if let Some(e) = get_cmd(cmd) {
        e.cmd.finish();
        VK_SUCCESS
    } else {
        VK_ERROR_INITIALIZATION_FAILED
    }
}

pub unsafe extern "C" fn vk_reset_command_buffer(cmd: usize, _flags: VkFlags) -> VkResult {
    if let Some(e) = get_cmd(cmd) {
        e.cmd.reset();
        VK_SUCCESS
    } else {
        VK_ERROR_INITIALIZATION_FAILED
    }
}

// ---------------------------------------------------------------------------
// Command Buffer Recording (`vkCmd*`)
// ---------------------------------------------------------------------------

pub unsafe extern "C" fn vk_cmd_bind_pipeline(cmd: usize, bind_point: u32, pipeline: u64) {
    if let Some(e) = get_cmd(cmd) {
        if let Some(p) = e.device.pipelines.get(pipeline) {
            e.cmd.push(Cmd::BindPipeline {
                bind_point,
                pipeline: p,
            });
        }
    }
}

pub unsafe extern "C" fn vk_cmd_bind_descriptor_sets(
    cmd: usize,
    bind_point: u32,
    _layout: u64,
    first_set: u32,
    set_count: u32,
    p_sets: *const u64,
    dyn_count: u32,
    p_dyn: *const u32,
) {
    let Some(e) = get_cmd(cmd) else { return };
    if set_count == 0 || p_sets.is_null() {
        return;
    }
    let mut sets = Vec::with_capacity(set_count as usize);
    let mut dynamic_offsets = HashMap::new();
    let mut dyn_idx = 0usize;
    for i in 0..set_count as usize {
        let Some(set) = e.device.descriptor_sets.get(rd(p_sets.add(i))) else {
            return;
        };
        let set_num = first_set + i as u32;
        for b in set.layout.dynamic_bindings() {
            for _ in 0..b.descriptor_count {
                if dyn_idx < dyn_count as usize && !p_dyn.is_null() {
                    let off = rd(p_dyn.add(dyn_idx)) as u64;
                    dynamic_offsets.insert((set_num, b.binding), off);
                    dyn_idx += 1;
                }
            }
        }
        sets.push(set);
    }
    e.cmd.push(Cmd::BindDescriptorSets {
        bind_point,
        first_set,
        sets,
        dynamic_offsets,
    });
}

pub unsafe extern "C" fn vk_cmd_push_constants(
    cmd: usize,
    _layout: u64,
    _stage_flags: VkFlags,
    offset: u32,
    size: u32,
    p_values: *const c_void,
) {
    let Some(e) = get_cmd(cmd) else { return };
    if size == 0 || p_values.is_null() {
        return;
    }
    let mut data = vec![0u8; size as usize];
    std::ptr::copy_nonoverlapping(p_values as *const u8, data.as_mut_ptr(), size as usize);
    e.cmd.push(Cmd::PushConstants { offset, data });
}

pub unsafe extern "C" fn vk_cmd_bind_vertex_buffers(
    cmd: usize,
    first: u32,
    count: u32,
    p_buffers: *const u64,
    p_offsets: *const VkDeviceSize,
) {
    let Some(e) = get_cmd(cmd) else { return };
    if count == 0 || p_buffers.is_null() {
        return;
    }
    let mut buffers = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let bh = rd(p_buffers.add(i));
        let off = if p_offsets.is_null() {
            0
        } else {
            rd(p_offsets.add(i))
        };
        buffers.push(e.device.buffers.get(bh).map(|b| (b, off)));
    }
    e.cmd.push(Cmd::BindVertexBuffers { first, buffers });
}

pub unsafe extern "C" fn vk_cmd_bind_vertex_buffers2(
    cmd: usize,
    first: u32,
    count: u32,
    p_buffers: *const u64,
    p_offsets: *const VkDeviceSize,
    _p_sizes: *const VkDeviceSize,
    _p_strides: *const VkDeviceSize,
) {
    vk_cmd_bind_vertex_buffers(cmd, first, count, p_buffers, p_offsets);
}

pub unsafe extern "C" fn vk_cmd_bind_index_buffer(
    cmd: usize,
    buffer: u64,
    offset: VkDeviceSize,
    index_type: u32,
) {
    if let Some(e) = get_cmd(cmd) {
        if let Some(b) = e.device.buffers.get(buffer) {
            e.cmd.push(Cmd::BindIndexBuffer {
                buffer: b,
                offset,
                index_type,
            });
        }
    }
}

pub unsafe extern "C" fn vk_cmd_set_viewport(
    cmd: usize,
    first: u32,
    count: u32,
    p_vps: *const VkViewport,
) {
    let Some(e) = get_cmd(cmd) else { return };
    if count == 0 || p_vps.is_null() {
        return;
    }
    let mut viewports = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        viewports.push(rd(p_vps.add(i)));
    }
    e.cmd.push(Cmd::SetViewport { first, viewports });
}

pub unsafe extern "C" fn vk_cmd_set_viewport_with_count(
    cmd: usize,
    count: u32,
    p_vps: *const VkViewport,
) {
    vk_cmd_set_viewport(cmd, 0, count, p_vps);
}

pub unsafe extern "C" fn vk_cmd_set_scissor(
    cmd: usize,
    first: u32,
    count: u32,
    p_sc: *const VkRect2D,
) {
    let Some(e) = get_cmd(cmd) else { return };
    if count == 0 || p_sc.is_null() {
        return;
    }
    let mut scissors = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        scissors.push(rd(p_sc.add(i)));
    }
    e.cmd.push(Cmd::SetScissor { first, scissors });
}

pub unsafe extern "C" fn vk_cmd_set_scissor_with_count(
    cmd: usize,
    count: u32,
    p_sc: *const VkRect2D,
) {
    vk_cmd_set_scissor(cmd, 0, count, p_sc);
}

pub unsafe extern "C" fn vk_cmd_set_line_width(_cmd: usize, _width: f32) {}

pub unsafe extern "C" fn vk_cmd_set_depth_bias(
    cmd: usize,
    constant: f32,
    clamp: f32,
    slope: f32,
) {
    if let Some(e) = get_cmd(cmd) {
        e.cmd.push(Cmd::SetDepthBias {
            constant,
            clamp,
            slope,
        });
    }
}

pub unsafe extern "C" fn vk_cmd_set_depth_bias_enable(cmd: usize, enable: VkBool32) {
    if let Some(e) = get_cmd(cmd) {
        e.cmd.push(Cmd::SetDepthBiasEnable(enable != 0));
    }
}

pub unsafe extern "C" fn vk_cmd_set_blend_constants(cmd: usize, p_c: *const f32) {
    if let Some(e) = get_cmd(cmd) {
        if !p_c.is_null() {
            e.cmd.push(Cmd::SetBlendConstants([
                rd(p_c),
                rd(p_c.add(1)),
                rd(p_c.add(2)),
                rd(p_c.add(3)),
            ]));
        }
    }
}

pub unsafe extern "C" fn vk_cmd_set_cull_mode(cmd: usize, mode: VkFlags) {
    if let Some(e) = get_cmd(cmd) {
        e.cmd.push(Cmd::SetCullMode(mode));
    }
}

pub unsafe extern "C" fn vk_cmd_set_front_face(cmd: usize, ff: u32) {
    if let Some(e) = get_cmd(cmd) {
        e.cmd.push(Cmd::SetFrontFace(ff));
    }
}

pub unsafe extern "C" fn vk_cmd_set_primitive_topology(cmd: usize, topology: u32) {
    if let Some(e) = get_cmd(cmd) {
        e.cmd.push(Cmd::SetPrimitiveTopology(topology));
    }
}

pub unsafe extern "C" fn vk_cmd_set_depth_test_enable(cmd: usize, enable: VkBool32) {
    if let Some(e) = get_cmd(cmd) {
        e.cmd.push(Cmd::SetDepthTestEnable(enable != 0));
    }
}

pub unsafe extern "C" fn vk_cmd_set_depth_write_enable(cmd: usize, enable: VkBool32) {
    if let Some(e) = get_cmd(cmd) {
        e.cmd.push(Cmd::SetDepthWriteEnable(enable != 0));
    }
}

pub unsafe extern "C" fn vk_cmd_set_depth_compare_op(cmd: usize, op: u32) {
    if let Some(e) = get_cmd(cmd) {
        e.cmd.push(Cmd::SetDepthCompareOp(op));
    }
}

pub unsafe extern "C" fn vk_cmd_set_stencil_test_enable(cmd: usize, enable: VkBool32) {
    if let Some(e) = get_cmd(cmd) {
        e.cmd.push(Cmd::SetStencilTestEnable(enable != 0));
    }
}

pub unsafe extern "C" fn vk_cmd_set_stencil_reference(
    cmd: usize,
    face_mask: VkFlags,
    reference: u32,
) {
    if let Some(e) = get_cmd(cmd) {
        e.cmd.push(Cmd::SetStencilReference {
            face_mask,
            reference,
        });
    }
}

pub unsafe extern "C" fn vk_cmd_set_rasterizer_discard_enable(cmd: usize, enable: VkBool32) {
    if let Some(e) = get_cmd(cmd) {
        e.cmd.push(Cmd::SetRasterizerDiscard(enable != 0));
    }
}

pub unsafe extern "C" fn vk_cmd_set_patch_control_points_ext(
    cmd: usize,
    patch_control_points: u32,
) {
    if let Some(e) = get_cmd(cmd) {
        e.cmd.push(Cmd::SetPatchControlPoints(patch_control_points));
    }
}

pub unsafe extern "C" fn vk_cmd_set_noop_u32(_cmd: usize, _v: u32) {}

pub unsafe extern "C" fn vk_cmd_set_depth_bounds(cmd: usize, min: f32, max: f32) {
    if let Some(e) = get_cmd(cmd) {
        e.cmd.push(Cmd::SetDepthBounds { min, max });
    }
}

pub unsafe extern "C" fn vk_cmd_set_depth_bounds_test_enable(cmd: usize, enable: VkBool32) {
    if let Some(e) = get_cmd(cmd) {
        e.cmd.push(Cmd::SetDepthBoundsTestEnable(enable != 0));
    }
}

pub unsafe extern "C" fn vk_cmd_set_stencil_op(
    cmd: usize,
    face_mask: VkFlags,
    fail_op: u32,
    pass_op: u32,
    depth_fail_op: u32,
    compare_op: u32,
) {
    if let Some(e) = get_cmd(cmd) {
        e.cmd.push(Cmd::SetStencilOp {
            face_mask,
            fail_op,
            pass_op,
            depth_fail_op,
            compare_op,
        });
    }
}

pub unsafe extern "C" fn vk_cmd_set_polygon_mode_ext(cmd: usize, polygon_mode: u32) {
    if let Some(e) = get_cmd(cmd) {
        e.cmd.push(Cmd::SetPolygonMode(polygon_mode));
    }
}

pub unsafe extern "C" fn vk_cmd_set_depth_clamp_enable_ext(cmd: usize, enable: VkBool32) {
    if let Some(e) = get_cmd(cmd) {
        e.cmd.push(Cmd::SetDepthClampEnable(enable != 0));
    }
}

pub unsafe extern "C" fn vk_cmd_set_depth_clip_enable_ext(cmd: usize, enable: VkBool32) {
    if let Some(e) = get_cmd(cmd) {
        e.cmd.push(Cmd::SetDepthClipEnable(enable != 0));
    }
}

pub unsafe extern "C" fn vk_cmd_begin_render_pass(
    cmd: usize,
    p_info: *const VkRenderPassBeginInfo,
    _contents: u32,
) {
    let Some(e) = get_cmd(cmd) else { return };
    if p_info.is_null() {
        return;
    }
    let info = rd(p_info);
    let (Some(rp), Some(fb)) = (
        e.device.render_passes.get(info.render_pass),
        e.device.framebuffers.get(info.framebuffer),
    ) else {
        return;
    };
    let mut clears = Vec::with_capacity(info.clear_value_count as usize);
    if info.clear_value_count > 0 && !info.p_clear_values.is_null() {
        for i in 0..info.clear_value_count as usize {
            clears.push(ClearVal::from(rd(info.p_clear_values.add(i))));
        }
    }
    e.cmd.push(Cmd::BeginRenderPass {
        render_pass: rp,
        framebuffer: fb,
        render_area: info.render_area,
        clears,
    });
}

pub unsafe extern "C" fn vk_cmd_begin_render_pass2(
    cmd: usize,
    p_info: *const VkRenderPassBeginInfo,
    _p_subpass: *const c_void,
) {
    vk_cmd_begin_render_pass(cmd, p_info, 0);
}

pub unsafe extern "C" fn vk_cmd_next_subpass(cmd: usize, _contents: u32) {
    if let Some(e) = get_cmd(cmd) {
        e.cmd.push(Cmd::NextSubpass);
    }
}

pub unsafe extern "C" fn vk_cmd_next_subpass2(
    cmd: usize,
    _a: *const c_void,
    _b: *const c_void,
) {
    vk_cmd_next_subpass(cmd, 0);
}

pub unsafe extern "C" fn vk_cmd_end_render_pass(cmd: usize) {
    if let Some(e) = get_cmd(cmd) {
        e.cmd.push(Cmd::EndRenderPass);
    }
}

pub unsafe extern "C" fn vk_cmd_end_render_pass2(cmd: usize, _p_info: *const c_void) {
    vk_cmd_end_render_pass(cmd);
}

pub unsafe extern "C" fn vk_cmd_begin_rendering(cmd: usize, p_info: *const VkRenderingInfo) {
    let Some(e) = get_cmd(cmd) else { return };
    if p_info.is_null() {
        return;
    }
    let info = rd(p_info);
    let convert = |a: VkRenderingAttachmentInfo| DynAttachment {
        view: e.device.image_views.get(a.image_view),
        resolve_view: e.device.image_views.get(a.resolve_image_view),
        load_op: a.load_op,
        store_op: a.store_op,
        clear: ClearVal::from(a.clear_value),
    };
    let mut colors = Vec::with_capacity(info.color_attachment_count as usize);
    if info.color_attachment_count > 0 && !info.p_color_attachments.is_null() {
        for i in 0..info.color_attachment_count as usize {
            colors.push(convert(rd(info.p_color_attachments.add(i))));
        }
    }
    let depth = (!info.p_depth_attachment.is_null()).then(|| convert(rd(info.p_depth_attachment)));
    let stencil =
        (!info.p_stencil_attachment.is_null()).then(|| convert(rd(info.p_stencil_attachment)));
    e.cmd.push(Cmd::BeginRendering {
        render_area: info.render_area,
        layer_count: info.layer_count.max(1),
        colors,
        depth,
        stencil,
    });
}

pub unsafe extern "C" fn vk_cmd_end_rendering(cmd: usize) {
    if let Some(e) = get_cmd(cmd) {
        e.cmd.push(Cmd::EndRendering);
    }
}

pub unsafe extern "C" fn vk_cmd_draw(
    cmd: usize,
    vertex_count: u32,
    instance_count: u32,
    first_vertex: u32,
    first_instance: u32,
) {
    if let Some(e) = get_cmd(cmd) {
        e.cmd.push(Cmd::Draw {
            vertex_count,
            instance_count,
            first_vertex,
            first_instance,
        });
    }
}

pub unsafe extern "C" fn vk_cmd_draw_indexed(
    cmd: usize,
    index_count: u32,
    instance_count: u32,
    first_index: u32,
    vertex_offset: i32,
    first_instance: u32,
) {
    if let Some(e) = get_cmd(cmd) {
        e.cmd.push(Cmd::DrawIndexed {
            index_count,
            instance_count,
            first_index,
            vertex_offset,
            first_instance,
        });
    }
}

pub unsafe extern "C" fn vk_cmd_draw_indirect(
    cmd: usize,
    buffer: u64,
    offset: VkDeviceSize,
    draw_count: u32,
    stride: u32,
) {
    if let Some(e) = get_cmd(cmd) {
        if let Some(b) = e.device.buffers.get(buffer) {
            e.cmd.push(Cmd::DrawIndirect {
                buffer: b,
                offset,
                draw_count,
                stride,
            });
        }
    }
}

pub unsafe extern "C" fn vk_cmd_draw_indexed_indirect(
    cmd: usize,
    buffer: u64,
    offset: VkDeviceSize,
    draw_count: u32,
    stride: u32,
) {
    if let Some(e) = get_cmd(cmd) {
        if let Some(b) = e.device.buffers.get(buffer) {
            e.cmd.push(Cmd::DrawIndexedIndirect {
                buffer: b,
                offset,
                draw_count,
                stride,
            });
        }
    }
}

pub unsafe extern "C" fn vk_cmd_dispatch(cmd: usize, x: u32, y: u32, z: u32) {
    if let Some(e) = get_cmd(cmd) {
        e.cmd.push(Cmd::Dispatch { x, y, z });
    }
}

pub unsafe extern "C" fn vk_cmd_dispatch_indirect(
    cmd: usize,
    buffer: u64,
    offset: VkDeviceSize,
) {
    if let Some(e) = get_cmd(cmd) {
        if let Some(b) = e.device.buffers.get(buffer) {
            e.cmd.push(Cmd::DispatchIndirect { buffer: b, offset });
        }
    }
}

pub unsafe extern "C" fn vk_cmd_copy_buffer(
    cmd: usize,
    src: u64,
    dst: u64,
    count: u32,
    p_regions: *const VkBufferCopy,
) {
    let Some(e) = get_cmd(cmd) else { return };
    if count == 0 || p_regions.is_null() {
        return;
    }
    let (Some(s), Some(d)) = (e.device.buffers.get(src), e.device.buffers.get(dst)) else {
        return;
    };
    let mut regions = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        regions.push(rd(p_regions.add(i)));
    }
    e.cmd.push(Cmd::CopyBuffer {
        src: s,
        dst: d,
        regions,
    });
}

pub unsafe extern "C" fn vk_cmd_copy_buffer2(cmd: usize, p_info: *const VkCopyBufferInfo2) {
    if p_info.is_null() {
        return;
    }
    let info = rd(p_info);
    let Some(e) = get_cmd(cmd) else { return };
    let (Some(s), Some(d)) = (
        e.device.buffers.get(info.src_buffer),
        e.device.buffers.get(info.dst_buffer),
    ) else {
        return;
    };
    let mut regions = Vec::with_capacity(info.region_count as usize);
    if info.region_count > 0 && !info.p_regions.is_null() {
        for i in 0..info.region_count as usize {
            let r = rd(info.p_regions.add(i));
            regions.push(VkBufferCopy {
                src_offset: r.src_offset,
                dst_offset: r.dst_offset,
                size: r.size,
            });
        }
    }
    e.cmd.push(Cmd::CopyBuffer {
        src: s,
        dst: d,
        regions,
    });
}

pub unsafe extern "C" fn vk_cmd_copy_image(
    cmd: usize,
    src: u64,
    _src_layout: u32,
    dst: u64,
    _dst_layout: u32,
    count: u32,
    p_regions: *const VkImageCopy,
) {
    let Some(e) = get_cmd(cmd) else { return };
    if count == 0 || p_regions.is_null() {
        return;
    }
    let (Some(s), Some(d)) = (e.device.images.get(src), e.device.images.get(dst)) else {
        return;
    };
    let mut regions = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        regions.push(rd(p_regions.add(i)));
    }
    e.cmd.push(Cmd::CopyImage {
        src: s,
        dst: d,
        regions,
    });
}

pub unsafe extern "C" fn vk_cmd_copy_image2(cmd: usize, p_info: *const VkCopyImageInfo2) {
    if p_info.is_null() {
        return;
    }
    let info = rd(p_info);
    let Some(e) = get_cmd(cmd) else { return };
    let (Some(s), Some(d)) = (
        e.device.images.get(info.src_image),
        e.device.images.get(info.dst_image),
    ) else {
        return;
    };
    let mut regions = Vec::with_capacity(info.region_count as usize);
    if info.region_count > 0 && !info.p_regions.is_null() {
        for i in 0..info.region_count as usize {
            let r = rd(info.p_regions.add(i));
            regions.push(VkImageCopy {
                src_subresource: r.src_subresource,
                src_offset: r.src_offset,
                dst_subresource: r.dst_subresource,
                dst_offset: r.dst_offset,
                extent: r.extent,
            });
        }
    }
    e.cmd.push(Cmd::CopyImage {
        src: s,
        dst: d,
        regions,
    });
}

pub unsafe extern "C" fn vk_cmd_copy_buffer_to_image(
    cmd: usize,
    src: u64,
    dst: u64,
    _dst_layout: u32,
    count: u32,
    p_regions: *const VkBufferImageCopy,
) {
    let Some(e) = get_cmd(cmd) else { return };
    if count == 0 || p_regions.is_null() {
        return;
    }
    let (Some(s), Some(d)) = (e.device.buffers.get(src), e.device.images.get(dst)) else {
        return;
    };
    let mut regions = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        regions.push(rd(p_regions.add(i)));
    }
    e.cmd.push(Cmd::CopyBufferToImage {
        src: s,
        dst: d,
        regions,
    });
}

pub unsafe extern "C" fn vk_cmd_copy_buffer_to_image2(
    cmd: usize,
    p_info: *const VkCopyBufferToImageInfo2,
) {
    if p_info.is_null() {
        return;
    }
    let info = rd(p_info);
    let Some(e) = get_cmd(cmd) else { return };
    let (Some(s), Some(d)) = (
        e.device.buffers.get(info.src_buffer),
        e.device.images.get(info.dst_image),
    ) else {
        return;
    };
    let mut regions = Vec::with_capacity(info.region_count as usize);
    if info.region_count > 0 && !info.p_regions.is_null() {
        for i in 0..info.region_count as usize {
            let r = rd(info.p_regions.add(i));
            regions.push(VkBufferImageCopy {
                buffer_offset: r.buffer_offset,
                buffer_row_length: r.buffer_row_length,
                buffer_image_height: r.buffer_image_height,
                image_subresource: r.image_subresource,
                image_offset: r.image_offset,
                image_extent: r.image_extent,
            });
        }
    }
    e.cmd.push(Cmd::CopyBufferToImage {
        src: s,
        dst: d,
        regions,
    });
}

pub unsafe extern "C" fn vk_cmd_copy_image_to_buffer(
    cmd: usize,
    src: u64,
    _src_layout: u32,
    dst: u64,
    count: u32,
    p_regions: *const VkBufferImageCopy,
) {
    let Some(e) = get_cmd(cmd) else { return };
    if count == 0 || p_regions.is_null() {
        return;
    }
    let (Some(s), Some(d)) = (e.device.images.get(src), e.device.buffers.get(dst)) else {
        return;
    };
    let mut regions = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        regions.push(rd(p_regions.add(i)));
    }
    e.cmd.push(Cmd::CopyImageToBuffer {
        src: s,
        dst: d,
        regions,
    });
}

pub unsafe extern "C" fn vk_cmd_copy_image_to_buffer2(
    cmd: usize,
    p_info: *const VkCopyImageToBufferInfo2,
) {
    if p_info.is_null() {
        return;
    }
    let info = rd(p_info);
    let Some(e) = get_cmd(cmd) else { return };
    let (Some(s), Some(d)) = (
        e.device.images.get(info.src_image),
        e.device.buffers.get(info.dst_buffer),
    ) else {
        return;
    };
    let mut regions = Vec::with_capacity(info.region_count as usize);
    if info.region_count > 0 && !info.p_regions.is_null() {
        for i in 0..info.region_count as usize {
            let r = rd(info.p_regions.add(i));
            regions.push(VkBufferImageCopy {
                buffer_offset: r.buffer_offset,
                buffer_row_length: r.buffer_row_length,
                buffer_image_height: r.buffer_image_height,
                image_subresource: r.image_subresource,
                image_offset: r.image_offset,
                image_extent: r.image_extent,
            });
        }
    }
    e.cmd.push(Cmd::CopyImageToBuffer {
        src: s,
        dst: d,
        regions,
    });
}

pub unsafe extern "C" fn vk_cmd_blit_image(
    cmd: usize,
    src: u64,
    _src_layout: u32,
    dst: u64,
    _dst_layout: u32,
    count: u32,
    p_regions: *const VkImageBlit,
    filter: u32,
) {
    let Some(e) = get_cmd(cmd) else { return };
    if count == 0 || p_regions.is_null() {
        return;
    }
    let (Some(s), Some(d)) = (e.device.images.get(src), e.device.images.get(dst)) else {
        return;
    };
    let mut regions = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        regions.push(rd(p_regions.add(i)));
    }
    e.cmd.push(Cmd::BlitImage {
        src: s,
        dst: d,
        regions,
        filter,
    });
}

pub unsafe extern "C" fn vk_cmd_blit_image2(cmd: usize, p_info: *const VkBlitImageInfo2) {
    if p_info.is_null() {
        return;
    }
    let info = rd(p_info);
    let Some(e) = get_cmd(cmd) else { return };
    let (Some(s), Some(d)) = (
        e.device.images.get(info.src_image),
        e.device.images.get(info.dst_image),
    ) else {
        return;
    };
    let mut regions = Vec::with_capacity(info.region_count as usize);
    if info.region_count > 0 && !info.p_regions.is_null() {
        for i in 0..info.region_count as usize {
            let r = rd(info.p_regions.add(i));
            regions.push(VkImageBlit {
                src_subresource: r.src_subresource,
                src_offsets: r.src_offsets,
                dst_subresource: r.dst_subresource,
                dst_offsets: r.dst_offsets,
            });
        }
    }
    e.cmd.push(Cmd::BlitImage {
        src: s,
        dst: d,
        regions,
        filter: info.filter,
    });
}

pub unsafe extern "C" fn vk_cmd_resolve_image(
    cmd: usize,
    src: u64,
    _src_layout: u32,
    dst: u64,
    _dst_layout: u32,
    count: u32,
    p_regions: *const VkImageResolve,
) {
    let Some(e) = get_cmd(cmd) else { return };
    if count == 0 || p_regions.is_null() {
        return;
    }
    let (Some(s), Some(d)) = (e.device.images.get(src), e.device.images.get(dst)) else {
        return;
    };
    let mut regions = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        regions.push(rd(p_regions.add(i)));
    }
    e.cmd.push(Cmd::ResolveImage {
        src: s,
        dst: d,
        regions,
    });
}

pub unsafe extern "C" fn vk_cmd_resolve_image2(cmd: usize, p_info: *const VkResolveImageInfo2) {
    if p_info.is_null() {
        return;
    }
    let info = rd(p_info);
    let Some(e) = get_cmd(cmd) else { return };
    let (Some(s), Some(d)) = (
        e.device.images.get(info.src_image),
        e.device.images.get(info.dst_image),
    ) else {
        return;
    };
    let mut regions = Vec::with_capacity(info.region_count as usize);
    if info.region_count > 0 && !info.p_regions.is_null() {
        for i in 0..info.region_count as usize {
            let r = rd(info.p_regions.add(i));
            regions.push(VkImageResolve {
                src_subresource: r.src_subresource,
                src_offset: r.src_offset,
                dst_subresource: r.dst_subresource,
                dst_offset: r.dst_offset,
                extent: r.extent,
            });
        }
    }
    e.cmd.push(Cmd::ResolveImage {
        src: s,
        dst: d,
        regions,
    });
}

pub unsafe extern "C" fn vk_cmd_fill_buffer(
    cmd: usize,
    dst: u64,
    offset: VkDeviceSize,
    size: VkDeviceSize,
    data: u32,
) {
    if let Some(e) = get_cmd(cmd) {
        if let Some(d) = e.device.buffers.get(dst) {
            e.cmd.push(Cmd::FillBuffer {
                dst: d,
                offset,
                size,
                data,
            });
        }
    }
}

pub unsafe extern "C" fn vk_cmd_update_buffer(
    cmd: usize,
    dst: u64,
    offset: VkDeviceSize,
    size: VkDeviceSize,
    p_data: *const c_void,
) {
    let Some(e) = get_cmd(cmd) else { return };
    if size == 0 || p_data.is_null() {
        return;
    }
    let Some(d) = e.device.buffers.get(dst) else {
        return;
    };
    let mut data = vec![0u8; size as usize];
    std::ptr::copy_nonoverlapping(p_data as *const u8, data.as_mut_ptr(), size as usize);
    e.cmd.push(Cmd::UpdateBuffer {
        dst: d,
        offset,
        data,
    });
}

pub unsafe extern "C" fn vk_cmd_clear_color_image(
    cmd: usize,
    image: u64,
    _layout: u32,
    p_color: *const VkClearColorValue,
    count: u32,
    p_ranges: *const VkImageSubresourceRange,
) {
    let Some(e) = get_cmd(cmd) else { return };
    if p_color.is_null() || count == 0 || p_ranges.is_null() {
        return;
    }
    let Some(img) = e.device.images.get(image) else {
        return;
    };
    let clear = rd(p_color).float32;
    let mut ranges = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        ranges.push(rd(p_ranges.add(i)));
    }
    e.cmd.push(Cmd::ClearColorImage {
        image: img,
        clear,
        ranges,
    });
}

pub unsafe extern "C" fn vk_cmd_clear_depth_stencil_image(
    cmd: usize,
    image: u64,
    _layout: u32,
    p_ds: *const VkClearDepthStencilValue,
    count: u32,
    p_ranges: *const VkImageSubresourceRange,
) {
    let Some(e) = get_cmd(cmd) else { return };
    if p_ds.is_null() || count == 0 || p_ranges.is_null() {
        return;
    }
    let Some(img) = e.device.images.get(image) else {
        return;
    };
    let ds = rd(p_ds);
    let mut ranges = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        ranges.push(rd(p_ranges.add(i)));
    }
    e.cmd.push(Cmd::ClearDepthStencilImage {
        image: img,
        depth: ds.depth,
        stencil: ds.stencil,
        ranges,
    });
}

pub unsafe extern "C" fn vk_cmd_pipeline_barrier(
    cmd: usize,
    src_stage: VkFlags,
    dst_stage: VkFlags,
    _dep: VkFlags,
    _mc: u32,
    _mp: *const c_void,
    _bc: u32,
    _bp: *const c_void,
    _ic: u32,
    _ip: *const c_void,
) {
    if let Some(e) = get_cmd(cmd) {
        let (src, dst) = crate::command::vk_barrier_stages(src_stage as u64, dst_stage as u64);
        e.cmd.push(Cmd::Barrier { src, dst });
    }
}

pub unsafe extern "C" fn vk_cmd_pipeline_barrier2(cmd: usize, p_dep: *const c_void) {
    if let Some(e) = get_cmd(cmd) {
        let (src, dst) = if p_dep.is_null() {
            crate::command::vk_barrier_stages(0, 0)
        } else {
            #[repr(C)]
            #[derive(Clone, Copy)]
            struct DepInfo {
                _s_type: u32,
                _pad0: u32,
                _p_next: *const c_void,
                _flags: u32,
                mc: u32,
                mp: *const MemBar2,
                bc: u32,
                _pad1: u32,
                bp: *const BufBar2,
                ic: u32,
                _pad2: u32,
                ip: *const ImgBar2,
            }
            #[repr(C)]
            #[derive(Clone, Copy)]
            struct MemBar2 {
                _s: u32,
                _p: u32,
                _next: *const c_void,
                src_stage: u64,
                _src_acc: u64,
                dst_stage: u64,
                _dst_acc: u64,
            }
            #[repr(C)]
            #[derive(Clone, Copy)]
            struct BufBar2 {
                _s: u32,
                _p: u32,
                _next: *const c_void,
                src_stage: u64,
                _src_acc: u64,
                dst_stage: u64,
                _dst_acc: u64,
                _sq: u32,
                _dq: u32,
                _buf: u64,
                _off: u64,
                _sz: u64,
            }
            #[repr(C)]
            #[derive(Clone, Copy)]
            struct ImgBar2 {
                _s: u32,
                _p: u32,
                _next: *const c_void,
                src_stage: u64,
                _src_acc: u64,
                dst_stage: u64,
                _dst_acc: u64,
                _ol: u32,
                _nl: u32,
                _sq: u32,
                _dq: u32,
                _img: u64,
                _sub: [u32; 5],
                _p2: u32,
            }
            let d = rd(p_dep as *const DepInfo);
            let mut sm = 0u64;
            let mut dm = 0u64;
            if !d.mp.is_null() {
                for i in 0..d.mc as usize {
                    let b = rd(d.mp.add(i));
                    sm |= b.src_stage;
                    dm |= b.dst_stage;
                }
            }
            if !d.bp.is_null() {
                for i in 0..d.bc as usize {
                    let b = rd(d.bp.add(i));
                    sm |= b.src_stage;
                    dm |= b.dst_stage;
                }
            }
            if !d.ip.is_null() {
                for i in 0..d.ic as usize {
                    let b = rd(d.ip.add(i));
                    sm |= b.src_stage;
                    dm |= b.dst_stage;
                }
            }
            crate::command::vk_barrier_stages(sm, dm)
        };
        e.cmd.push(Cmd::Barrier { src, dst });
    }
}

pub unsafe extern "C" fn vk_cmd_set_event(cmd: usize, event: u64, _stage: VkFlags) {
    if let Some(e) = get_cmd(cmd) {
        if let Some(ev) = e.device.events.get(event) {
            e.cmd.push(Cmd::SetEvent(ev));
        }
    }
}

pub unsafe extern "C" fn vk_cmd_reset_event(cmd: usize, event: u64, _stage: VkFlags) {
    if let Some(e) = get_cmd(cmd) {
        if let Some(ev) = e.device.events.get(event) {
            e.cmd.push(Cmd::ResetEvent(ev));
        }
    }
}

pub unsafe extern "C" fn vk_cmd_wait_events(
    cmd: usize,
    _count: u32,
    _events: *const u64,
    src_stage: VkFlags,
    dst_stage: VkFlags,
    _mc: u32,
    _mp: *const c_void,
    _bc: u32,
    _bp: *const c_void,
    _ic: u32,
    _ip: *const c_void,
) {
    if let Some(e) = get_cmd(cmd) {
        let (src, dst) = crate::command::vk_barrier_stages(src_stage as u64, dst_stage as u64);
        e.cmd.push(Cmd::Barrier { src, dst });
    }
}

pub unsafe extern "C" fn vk_cmd_execute_commands(
    cmd: usize,
    count: u32,
    p_cbs: *const usize,
) {
    let Some(e) = get_cmd(cmd) else { return };
    if count == 0 || p_cbs.is_null() {
        return;
    }
    let mut lists = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        if let Some(sub) = get_cmd(rd(p_cbs.add(i))) {
            lists.push(sub.cmd.snapshot());
        }
    }
    e.cmd.push(Cmd::ExecuteCommands(lists));
}

// ---------------------------------------------------------------------------
// Descriptor Update Templates & YCbCr (honestly unsupported)
// ---------------------------------------------------------------------------

pub unsafe extern "C" fn vk_create_descriptor_update_template(
    device: usize,
    p_ci: *const VkDescriptorUpdateTemplateCreateInfo,
    _p_allocator: *const c_void,
    p_template: *mut u64,
) -> VkResult {
    if !p_template.is_null() {
        wr(p_template, 0);
    }
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_ci.is_null() || p_template.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let ci = rd(p_ci);
    let mut entries = Vec::with_capacity(ci.descriptor_update_entry_count as usize);
    if ci.descriptor_update_entry_count > 0 {
        if ci.p_descriptor_update_entries.is_null() {
            return VK_ERROR_INITIALIZATION_FAILED;
        }
        for i in 0..ci.descriptor_update_entry_count as usize {
            let e = rd(ci.p_descriptor_update_entries.add(i));
            entries.push(UpdateTemplateEntry {
                dst_binding: e.dst_binding,
                dst_array_element: e.dst_array_element,
                descriptor_count: e.descriptor_count,
                descriptor_type: e.descriptor_type,
                offset: e.offset,
                stride: e.stride,
            });
        }
    }
    wr(
        p_template,
        dev.update_templates
            .insert(Arc::new(VkDescriptorUpdateTemplateObj { entries })),
    );
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_destroy_descriptor_update_template(
    device: usize,
    template: u64,
    _p_allocator: *const c_void,
) {
    if let Some(dev) = get_dev(device) {
        dev.update_templates.remove(template);
    }
}

pub unsafe extern "C" fn vk_update_descriptor_set_with_template(
    device: usize,
    descriptor_set: u64,
    template: u64,
    p_data: *const c_void,
) {
    let Some(dev) = get_dev(device) else { return };
    if p_data.is_null() {
        return;
    }
    let (Some(set), Some(tmpl)) = (
        dev.descriptor_sets.get(descriptor_set),
        dev.update_templates.get(template),
    ) else {
        return;
    };
    let base = p_data as *const u8;
    set.mutate(|entries| {
    for e in &tmpl.entries {
        for j in 0..e.descriptor_count {
            let elem = e.dst_array_element + j;
            let ptr = base.add(e.offset + j as usize * e.stride);
            match e.descriptor_type {
                VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER
                | VK_DESCRIPTOR_TYPE_STORAGE_BUFFER
                | VK_DESCRIPTOR_TYPE_UNIFORM_BUFFER_DYNAMIC
                | VK_DESCRIPTOR_TYPE_STORAGE_BUFFER_DYNAMIC => {
                    let bi = rd(ptr as *const VkDescriptorBufferInfo);
                    if let Some(buffer) = dev.buffers.get(bi.buffer) {
                        entries.insert(
                            (e.dst_binding, elem),
                            DescriptorValue::Buffer {
                                buffer,
                                offset: bi.offset,
                                range: bi.range,
                            },
                        );
                    }
                }
                VK_DESCRIPTOR_TYPE_SAMPLER
                | VK_DESCRIPTOR_TYPE_COMBINED_IMAGE_SAMPLER
                | VK_DESCRIPTOR_TYPE_SAMPLED_IMAGE
                | VK_DESCRIPTOR_TYPE_STORAGE_IMAGE
                | VK_DESCRIPTOR_TYPE_INPUT_ATTACHMENT => {
                    let ii = rd(ptr as *const VkDescriptorImageInfo);
                    let view = dev.image_views.get(ii.image_view);
                    let sampler = set
                        .immutable_sampler(e.dst_binding, elem)
                        .or_else(|| dev.samplers.get(ii.sampler));
                    entries.insert(
                        (e.dst_binding, elem),
                        DescriptorValue::Image { view, sampler },
                    );
                }
                VK_DESCRIPTOR_TYPE_UNIFORM_TEXEL_BUFFER
                | VK_DESCRIPTOR_TYPE_STORAGE_TEXEL_BUFFER => {
                    if let Some(v) = dev.buffer_views.get(rd(ptr as *const u64)) {
                        entries.insert((e.dst_binding, elem), DescriptorValue::TexelBuffer(v));
                    }
                }
                VK_DESCRIPTOR_TYPE_ACCELERATION_STRUCTURE_KHR => {
                    let ash = rd(ptr as *const u64);
                    if let Some(as_obj) = dev.acceleration_structures.get(ash) {
                        entries.insert(
                            (e.dst_binding, elem),
                            DescriptorValue::AccelerationStructure(as_obj),
                        );
                    }
                }
                _ => {}
            }
        }
    }
    });
}

pub unsafe extern "C" fn vk_create_sampler_ycbcr_conversion(
    device: usize,
    p_ci: *const c_void,
    _p_allocator: *const c_void,
    p_ycbcr: *mut u64,
) -> VkResult {
    if !p_ycbcr.is_null() {
        wr(p_ycbcr, 0);
    }
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_ci.is_null() || p_ycbcr.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let ci = rd(p_ci as *const VkSamplerYcbcrConversionCreateInfo);
    match crate::resource::VkSamplerYcbcrConversionObj::new(&ci) {
        Ok(obj) => {
            wr(p_ycbcr, dev.ycbcr_conversions.insert(Arc::new(obj)));
            VK_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "C" fn vk_destroy_sampler_ycbcr_conversion(
    device: usize,
    ycbcr: u64,
    _p_allocator: *const c_void,
) {
    if let Some(dev) = get_dev(device) {
        dev.ycbcr_conversions.remove(ycbcr);
    }
}

// ---------------------------------------------------------------------------
// Query Pools
// ---------------------------------------------------------------------------

pub unsafe extern "C" fn vk_create_query_pool(
    device: usize,
    p_ci: *const VkQueryPoolCreateInfo,
    _p_allocator: *const c_void,
    p_pool: *mut u64,
) -> VkResult {
    if !p_pool.is_null() {
        wr(p_pool, 0);
    }
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_ci.is_null() || p_pool.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let ci = rd(p_ci);
    match VkQueryPoolObj::new(dev.dev, ci.query_type, ci.query_count, ci.pipeline_statistics) {
        Ok(qp) => {
            wr(p_pool, dev.query_pools.insert(Arc::new(qp)));
            VK_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "C" fn vk_destroy_query_pool(
    device: usize,
    pool: u64,
    _p_allocator: *const c_void,
) {
    if let Some(dev) = get_dev(device) {
        dev.query_pools.remove(pool);
    }
}

pub unsafe extern "C" fn vk_reset_query_pool(
    device: usize,
    pool: u64,
    first_query: u32,
    query_count: u32,
) {
    if let Some(dev) = get_dev(device) {
        if let Some(qp) = dev.query_pools.get(pool) {
            qp.reset_host(first_query, query_count);
        }
    }
}

pub unsafe extern "C" fn vk_get_query_pool_results(
    device: usize,
    pool: u64,
    first_query: u32,
    query_count: u32,
    data_size: usize,
    p_data: *mut c_void,
    stride: VkDeviceSize,
    flags: VkFlags,
) -> VkResult {
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    let Some(qp) = dev.query_pools.get(pool) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    qp.get_results(first_query, query_count, data_size, p_data, stride, flags)
}

pub unsafe extern "C" fn vk_cmd_reset_query_pool(
    cmd: usize,
    pool: u64,
    first: u32,
    count: u32,
) {
    if let Some(e) = get_cmd(cmd) {
        if let Some(qp) = e.device.query_pools.get(pool) {
            e.cmd.push(Cmd::ResetQueryPool {
                pool: qp,
                first,
                count,
            });
        }
    }
}

pub unsafe extern "C" fn vk_cmd_begin_query(cmd: usize, pool: u64, query: u32, flags: VkFlags) {
    if let Some(e) = get_cmd(cmd) {
        if let Some(qp) = e.device.query_pools.get(pool) {
            e.cmd.push(Cmd::BeginQuery {
                pool: qp,
                query,
                flags,
            });
        }
    }
}

pub unsafe extern "C" fn vk_cmd_end_query(cmd: usize, pool: u64, query: u32) {
    if let Some(e) = get_cmd(cmd) {
        if let Some(qp) = e.device.query_pools.get(pool) {
            e.cmd.push(Cmd::EndQuery { pool: qp, query });
        }
    }
}

pub unsafe extern "C" fn vk_cmd_write_timestamp(
    cmd: usize,
    stage: VkFlags,
    pool: u64,
    query: u32,
) {
    if let Some(e) = get_cmd(cmd) {
        if let Some(qp) = e.device.query_pools.get(pool) {
            e.cmd.push(Cmd::WriteTimestamp {
                pool: qp,
                query,
                stage,
            });
        }
    }
}

pub unsafe extern "C" fn vk_cmd_write_timestamp2(
    cmd: usize,
    stage: VkFlags64,
    pool: u64,
    query: u32,
) {
    vk_cmd_write_timestamp(cmd, stage as u32, pool, query);
}

pub unsafe extern "C" fn vk_cmd_copy_query_pool_results(
    cmd: usize,
    pool: u64,
    first: u32,
    count: u32,
    dst_buffer: u64,
    dst_offset: VkDeviceSize,
    stride: VkDeviceSize,
    flags: VkFlags,
) {
    if let Some(e) = get_cmd(cmd) {
        if let (Some(qp), Some(dst)) = (
            e.device.query_pools.get(pool),
            e.device.buffers.get(dst_buffer),
        ) {
            e.cmd.push(Cmd::CopyQueryPoolResults {
                pool: qp,
                first,
                count,
                dst,
                dst_offset,
                stride,
                flags,
            });
        }
    }
}

// ---------------------------------------------------------------------------
// Sparse Resources
// ---------------------------------------------------------------------------

pub unsafe extern "C" fn vk_get_image_sparse_memory_requirements(
    device: usize,
    image: u64,
    p_count: *mut u32,
    p_reqs: *mut VkSparseImageMemoryRequirements,
) {
    if p_count.is_null() {
        return;
    }
    let Some(dev) = get_dev(device) else {
        wr(p_count, 0);
        return;
    };
    let Some(img) = dev.images.get(image) else {
        wr(p_count, 0);
        return;
    };
    if !img.is_sparse() {
        wr(p_count, 0);
        return;
    }
    if p_reqs.is_null() {
        wr(p_count, 1);
        return;
    }
    if rd(p_count) > 0 {
        wr(p_reqs, img.sparse_memory_requirements());
        wr(p_count, 1);
    }
}

pub unsafe extern "C" fn vk_get_image_sparse_memory_requirements2(
    device: usize,
    p_info: *const VkImageSparseMemoryRequirementsInfo2,
    p_count: *mut u32,
    p_reqs: *mut VkSparseImageMemoryRequirements2,
) {
    if p_info.is_null() || p_count.is_null() {
        return;
    }
    let mut inner = VkSparseImageMemoryRequirements::default();
    let mut n = if p_reqs.is_null() { 0 } else { rd(p_count).min(1) };
    vk_get_image_sparse_memory_requirements(
        device,
        rd(p_info).image,
        &mut n,
        if p_reqs.is_null() {
            std::ptr::null_mut()
        } else {
            &mut inner
        },
    );
    if !p_reqs.is_null() && n > 0 {
        let mut out = rd(p_reqs);
        out.memory_requirements = inner;
        wr(p_reqs, out);
    }
    wr(p_count, n);
}

pub unsafe extern "C" fn vk_queue_bind_sparse(
    queue: usize,
    bind_info_count: u32,
    p_bind_info: *const VkBindSparseInfo,
    fence: u64,
) -> VkResult {
    let Some(q) = registry().queues.get_usize(queue) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    let Some(owner) = q.owner() else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    let find_sem = |h: u64| owner.semaphores.get(h);
    let find_mem = |h: u64| owner.memories.get(h);
    let find_buf = |h: u64| owner.buffers.get(h);
    let find_img = |h: u64| owner.images.get(h);
    let mut batches = Vec::with_capacity(bind_info_count as usize);
    if bind_info_count > 0 {
        if p_bind_info.is_null() {
            return VK_ERROR_INITIALIZATION_FAILED;
        }
        for i in 0..bind_info_count as usize {
            let bi = rd(p_bind_info.add(i));
            let tl = find_pnext::<VkTimelineSemaphoreSubmitInfo>(
                bi.p_next,
                VK_STRUCTURE_TYPE_TIMELINE_SEMAPHORE_SUBMIT_INFO,
            );
            let mut waits = Vec::with_capacity(bi.wait_semaphore_count as usize);
            if bi.wait_semaphore_count > 0 && !bi.p_wait_semaphores.is_null() {
                for j in 0..bi.wait_semaphore_count as usize {
                    let sh = rd(bi.p_wait_semaphores.add(j));
                    let val = tl
                        .as_ref()
                        .filter(|t| {
                            (j as u32) < t.wait_semaphore_value_count
                                && !t.p_wait_semaphore_values.is_null()
                        })
                        .map(|t| rd(t.p_wait_semaphore_values.add(j)))
                        .unwrap_or(0);
                    if let Some(sem) = find_sem(sh) {
                        waits.push((sem, val));
                    }
                }
            }
            let mut buffers = Vec::new();
            if bi.buffer_bind_count > 0 && !bi.p_buffer_binds.is_null() {
                for j in 0..bi.buffer_bind_count as usize {
                    let sb = rd(bi.p_buffer_binds.add(j));
                    let Some(buffer) = find_buf(sb.buffer) else {
                        return VK_ERROR_INITIALIZATION_FAILED;
                    };
                    let mut binds = Vec::with_capacity(sb.bind_count as usize);
                    if sb.bind_count > 0 && !sb.p_binds.is_null() {
                        for k in 0..sb.bind_count as usize {
                            let m = rd(sb.p_binds.add(k));
                            let mem = if m.memory != 0 {
                                Some((
                                    find_mem(m.memory).ok_or(VK_ERROR_INITIALIZATION_FAILED),
                                    m.memory_offset,
                                ))
                            } else {
                                None
                            };
                            let mem = match mem {
                                Some((Ok(o), off)) => Some((o, off)),
                                Some((Err(e), _)) => return e,
                                None => None,
                            };
                            binds.push((m.resource_offset, m.size, mem));
                        }
                    }
                    buffers.push(SparseBufferBind { buffer, binds });
                }
            }
            let mut image_opaque = Vec::new();
            if bi.image_opaque_bind_count > 0 && !bi.p_image_opaque_binds.is_null() {
                for j in 0..bi.image_opaque_bind_count as usize {
                    let si = rd(bi.p_image_opaque_binds.add(j));
                    let Some(image) = find_img(si.image) else {
                        return VK_ERROR_INITIALIZATION_FAILED;
                    };
                    let mut binds = Vec::with_capacity(si.bind_count as usize);
                    if si.bind_count > 0 && !si.p_binds.is_null() {
                        for k in 0..si.bind_count as usize {
                            let m = rd(si.p_binds.add(k));
                            let mem = if m.memory != 0 {
                                let Some(o) = find_mem(m.memory) else {
                                    return VK_ERROR_INITIALIZATION_FAILED;
                                };
                                Some((o, m.memory_offset))
                            } else {
                                None
                            };
                            binds.push((m.resource_offset, m.size, mem, m.flags));
                        }
                    }
                    image_opaque.push(SparseImageOpaqueBind { image, binds });
                }
            }
            let mut images = Vec::new();
            if bi.image_bind_count > 0 && !bi.p_image_binds.is_null() {
                for j in 0..bi.image_bind_count as usize {
                    let si = rd(bi.p_image_binds.add(j));
                    let Some(image) = find_img(si.image) else {
                        return VK_ERROR_INITIALIZATION_FAILED;
                    };
                    let mut binds = Vec::with_capacity(si.bind_count as usize);
                    if si.bind_count > 0 && !si.p_binds.is_null() {
                        for k in 0..si.bind_count as usize {
                            let m = rd(si.p_binds.add(k));
                            let mem = if m.memory != 0 {
                                let Some(o) = find_mem(m.memory) else {
                                    return VK_ERROR_INITIALIZATION_FAILED;
                                };
                                Some((o, m.memory_offset))
                            } else {
                                None
                            };
                            binds.push(SparseImageTileBind {
                                mip_level: m.subresource.mip_level,
                                array_layer: m.subresource.array_layer,
                                offset: m.offset,
                                extent: m.extent,
                                memory: mem,
                            });
                        }
                    }
                    images.push(SparseImageBind { image, binds });
                }
            }
            let mut signals = Vec::with_capacity(bi.signal_semaphore_count as usize);
            if bi.signal_semaphore_count > 0 && !bi.p_signal_semaphores.is_null() {
                for j in 0..bi.signal_semaphore_count as usize {
                    let sh = rd(bi.p_signal_semaphores.add(j));
                    let val = tl
                        .as_ref()
                        .filter(|t| {
                            (j as u32) < t.signal_semaphore_value_count
                                && !t.p_signal_semaphore_values.is_null()
                        })
                        .map(|t| rd(t.p_signal_semaphore_values.add(j)))
                        .unwrap_or(0);
                    if let Some(sem) = find_sem(sh) {
                        signals.push((sem, val));
                    }
                }
            }
            batches.push(SparseBindBatch {
                waits,
                buffers,
                image_opaque,
                images,
                signals,
            });
        }
    }
    let fence_obj = if fence != 0 {
        owner.fences.get(fence)
    } else {
        None
    };
    match q.bind_sparse(batches, fence_obj) {
        Ok(()) => VK_SUCCESS,
        Err(e) => e,
    }
}

// ---------------------------------------------------------------------------
// Acceleration Structures & Deferred Host Operations (VK_KHR_ray_query)
// ---------------------------------------------------------------------------

pub unsafe extern "C" fn vk_get_acceleration_structure_build_sizes_khr(
    device: usize,
    _build_type: u32,
    p_build_info: *const VkAccelerationStructureBuildGeometryInfoKHR,
    p_max_primitive_counts: *const u32,
    p_size_info: *mut VkAccelerationStructureBuildSizesInfoKHR,
) {
    let Some(dev) = get_dev(device) else { return };
    if p_build_info.is_null() || p_size_info.is_null() {
        return;
    }
    let info = rd(p_build_info);
    let Ok(geoms) = raytracing::read_geometries(&info) else {
        return;
    };
    let mut counts = Vec::with_capacity(info.geometry_count as usize);
    for i in 0..info.geometry_count as usize {
        counts.push(if p_max_primitive_counts.is_null() {
            0
        } else {
            rd(p_max_primitive_counts.add(i))
        });
    }
    if let Ok((as_sz, upd_sz, bld_sz)) =
        raytracing::build_sizes(dev.dev, info.ty, info.flags, &geoms, &counts)
    {
        let mut out = rd(p_size_info);
        out.acceleration_structure_size = as_sz;
        out.update_scratch_size = upd_sz;
        out.build_scratch_size = bld_sz;
        wr(p_size_info, out);
    }
}

pub unsafe extern "C" fn vk_create_acceleration_structure_khr(
    device: usize,
    p_ci: *const VkAccelerationStructureCreateInfoKHR,
    _p_allocator: *const c_void,
    p_as: *mut u64,
) -> VkResult {
    if !p_as.is_null() {
        wr(p_as, 0);
    }
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_ci.is_null() || p_as.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let ci = rd(p_ci);
    match VkAccelerationStructureObj::new(dev.dev, ci.ty, ci.size) {
        Ok(obj) => {
            wr(p_as, dev.acceleration_structures.insert(Arc::new(obj)));
            VK_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "C" fn vk_destroy_acceleration_structure_khr(
    device: usize,
    accel: u64,
    _p_allocator: *const c_void,
) {
    if let Some(dev) = get_dev(device) {
        dev.acceleration_structures.remove(accel);
    }
}

pub unsafe extern "C" fn vk_get_acceleration_structure_device_address_khr(
    device: usize,
    p_info: *const VkAccelerationStructureDeviceAddressInfoKHR,
) -> u64 {
    let Some(dev) = get_dev(device) else { return 0 };
    if p_info.is_null() {
        return 0;
    }
    dev.acceleration_structures
        .get(rd(p_info).acceleration_structure)
        .map(|a| a.device_address())
        .unwrap_or(0)
}

pub unsafe extern "C" fn vk_cmd_build_acceleration_structures_khr(
    cmd: usize,
    info_count: u32,
    p_infos: *const VkAccelerationStructureBuildGeometryInfoKHR,
    pp_build_range_infos: *const *const VkAccelerationStructureBuildRangeInfoKHR,
) {
    let Some(e) = get_cmd(cmd) else { return };
    if info_count == 0 || p_infos.is_null() || pp_build_range_infos.is_null() {
        return;
    }
    let mut builds = Vec::with_capacity(info_count as usize);
    let mut needs_blases = false;
    let mut needs_all_buffers = false;
    let mut ref_addrs: Vec<u64> = Vec::new();
    let empty_bufs: Arc<[Arc<VkBufferObj>]> = Arc::from(Vec::new());
    let empty_blases: Arc<[Arc<VkAccelerationStructureObj>]> = Arc::from(Vec::new());
    for i in 0..info_count as usize {
        let info = rd(p_infos.add(i));
        let Some(dst) = e
            .device
            .acceleration_structures
            .get(info.dst_acceleration_structure)
        else {
            continue;
        };
        let src = if info.src_acceleration_structure != 0 {
            e.device
                .acceleration_structures
                .get(info.src_acceleration_structure)
        } else {
            None
        };
        let Ok(geometries) = raytracing::read_geometries(&info) else {
            continue;
        };
        let pr = rd(pp_build_range_infos.add(i));
        let mut ranges = Vec::with_capacity(info.geometry_count as usize);
        if !pr.is_null() {
            for j in 0..info.geometry_count as usize {
                ranges.push(rd(pr.add(j)));
            }
        }
        if info.scratch_data != 0 {
            ref_addrs.push(info.scratch_data);
        }
        for g in &geometries {
            match *g {
                raytracing::RecordedGeometry::Triangles {
                    vertex_addr,
                    index_addr,
                    transform_addr,
                    ..
                } => {
                    if vertex_addr != 0 { ref_addrs.push(vertex_addr); }
                    if index_addr != 0 { ref_addrs.push(index_addr); }
                    if transform_addr != 0 { ref_addrs.push(transform_addr); }
                }
                raytracing::RecordedGeometry::Aabbs { data_addr, .. } => {
                    if data_addr != 0 { ref_addrs.push(data_addr); }
                }
                raytracing::RecordedGeometry::Instances { array_of_pointers, data_addr } => {
                    needs_blases = true;
                    if data_addr != 0 { ref_addrs.push(data_addr); }
                    if array_of_pointers { needs_all_buffers = true; }
                }
            }
        }
        if info.ty != VK_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL_KHR {
            needs_blases = true;
        }
        builds.push(RecordedAsBuild {
            ty: info.ty,
            flags: info.flags,
            mode: info.mode,
            src,
            dst,
            geometries,
            ranges,
            scratch_addr: info.scratch_data,
            buffers: Arc::clone(&empty_bufs),
            blases: Arc::clone(&empty_blases),
        });
    }
    if !builds.is_empty() {
        let buffers: Arc<[Arc<VkBufferObj>]> = if needs_all_buffers {
            Arc::from(e.device.buffers.snapshot())
        } else {
            Arc::from(e.device.buffers.filter_collect(|b| {
                let Some(base) = b.gpu_address() else { return false };
                let end = base.saturating_add(b.size);
                ref_addrs.iter().any(|&a| a >= base && a < end)
            }))
        };
        let blases: Arc<[Arc<VkAccelerationStructureObj>]> = if needs_blases {
            Arc::from(
                e.device
                    .acceleration_structures
                    .filter_collect(|a| a.ty != VK_ACCELERATION_STRUCTURE_TYPE_TOP_LEVEL_KHR),
            )
        } else {
            empty_blases
        };
        for b in &mut builds {
            b.buffers = Arc::clone(&buffers);
            if b.ty != VK_ACCELERATION_STRUCTURE_TYPE_BOTTOM_LEVEL_KHR {
                b.blases = Arc::clone(&blases);
            }
        }
        e.cmd.push(Cmd::BuildAccelerationStructures(builds));
    }
}

pub unsafe extern "C" fn vk_cmd_copy_acceleration_structure_khr(
    cmd: usize,
    p_info: *const VkCopyAccelerationStructureInfoKHR,
) {
    let Some(e) = get_cmd(cmd) else { return };
    if p_info.is_null() {
        return;
    }
    let info = rd(p_info);
    if let (Some(src), Some(dst)) = (
        e.device.acceleration_structures.get(info.src),
        e.device.acceleration_structures.get(info.dst),
    ) {
        e.cmd.push(Cmd::CopyAccelerationStructure {
            src,
            dst,
            compact: info.mode == VK_COPY_ACCELERATION_STRUCTURE_MODE_COMPACT_KHR,
        });
    }
}

pub unsafe extern "C" fn vk_cmd_write_acceleration_structures_properties_khr(
    cmd: usize,
    count: u32,
    p_as: *const u64,
    query_type: u32,
    query_pool: u64,
    first_query: u32,
) {
    let Some(e) = get_cmd(cmd) else { return };
    if count == 0 || p_as.is_null() {
        return;
    }
    let Some(pool) = e.device.query_pools.get(query_pool) else {
        return;
    };
    let mut sources = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        if let Some(a) = e.device.acceleration_structures.get(rd(p_as.add(i))) {
            sources.push(a);
        }
    }
    e.cmd.push(Cmd::WriteAccelerationStructuresProperties {
        sources,
        query_type,
        pool,
        first_query,
    });
}

pub unsafe extern "C" fn vk_create_deferred_operation_khr(
    device: usize,
    _p_allocator: *const c_void,
    p_op: *mut u64,
) -> VkResult {
    if !p_op.is_null() {
        wr(p_op, 0);
    }
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if p_op.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    wr(p_op, dev.deferred_operations.insert(Arc::new(VkDeferredOperationObj)));
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_destroy_deferred_operation_khr(
    device: usize,
    op: u64,
    _p_allocator: *const c_void,
) {
    if let Some(dev) = get_dev(device) {
        dev.deferred_operations.remove(op);
    }
}

pub unsafe extern "C" fn vk_get_deferred_operation_max_concurrency_khr(
    _device: usize,
    _op: u64,
) -> u32 {
    1
}

pub unsafe extern "C" fn vk_get_deferred_operation_result_khr(
    _device: usize,
    _op: u64,
) -> VkResult {
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_deferred_operation_join_khr(_device: usize, _op: u64) -> VkResult {
    VK_SUCCESS
}

// ---------------------------------------------------------------------------
// Mesh Shaders (VK_EXT_mesh_shader)
// ---------------------------------------------------------------------------

pub unsafe extern "C" fn vk_create_ray_tracing_pipelines_khr(
    device: usize,
    _deferred_op: u64,
    _cache: u64,
    count: u32,
    p_cis: *const VkRayTracingPipelineCreateInfoKHR,
    _p_allocator: *const c_void,
    p_pipelines: *mut u64,
) -> VkResult {
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if !dev.dev.dev.supportsRaytracing() {
        return VK_ERROR_FEATURE_NOT_PRESENT;
    }
    if count > 0 && (p_cis.is_null() || p_pipelines.is_null()) {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    for i in 0..count as usize {
        wr(p_pipelines.add(i), 0);
    }
    let mut created = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let ci = rd(p_cis.add(i));
        match create_ray_tracing_pipeline(dev.dev, &ci, |h| dev.shader_modules.get(h)) {
            Ok(p) => created.push(Arc::new(p)),
            Err(e) => {
                log::error!(target: "vulkan", "vkCreateRayTracingPipelinesKHR[{i}]: {e}");
                return VK_ERROR_INITIALIZATION_FAILED;
            }
        }
    }
    for (i, p) in created.into_iter().enumerate() {
        wr(p_pipelines.add(i), dev.pipelines.insert(p));
    }
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_get_ray_tracing_shader_group_handles_khr(
    device: usize,
    pipeline: u64,
    first_group: u32,
    group_count: u32,
    data_size: usize,
    p_data: *mut c_void,
) -> VkResult {
    let Some(dev) = get_dev(device) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    let Some(pipe) = dev.pipelines.get(pipeline) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    let VkPipelineObj::RayTracing(ref rt) = *pipe else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    let Some(end_group) = first_group.checked_add(group_count) else {
        return VK_ERROR_INITIALIZATION_FAILED;
    };
    if end_group > rt.group_count {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let need = (group_count as usize).saturating_mul(RAY_GROUP_HANDLE_SIZE);
    if need > data_size || (need > 0 && p_data.is_null()) {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    for i in 0..group_count {
        let h = encode_ray_group_handle(rt.pipeline_id, first_group + i);
        std::ptr::copy_nonoverlapping(
            h.as_ptr(),
            (p_data as *mut u8).add(i as usize * RAY_GROUP_HANDLE_SIZE),
            RAY_GROUP_HANDLE_SIZE,
        );
    }
    VK_SUCCESS
}

pub unsafe extern "C" fn vk_get_ray_tracing_shader_group_stack_size_khr(
    _device: usize,
    _pipeline: u64,
    _group: u32,
    _group_shader: u32,
) -> VkDeviceSize {
    0
}

pub unsafe extern "C" fn vk_cmd_set_ray_tracing_pipeline_stack_size_khr(
    _cmd: usize,
    _pipeline_stack_size: u32,
) {
}

pub unsafe extern "C" fn vk_cmd_trace_rays_khr(
    cmd: usize,
    p_rgen: *const VkStridedDeviceAddressRegionKHR,
    p_miss: *const VkStridedDeviceAddressRegionKHR,
    p_hit: *const VkStridedDeviceAddressRegionKHR,
    p_call: *const VkStridedDeviceAddressRegionKHR,
    w: u32,
    h: u32,
    d: u32,
) {
    let Some(e) = get_cmd(cmd) else { return };
    let read_reg = |p: *const VkStridedDeviceAddressRegionKHR| {
        if p.is_null() {
            VkStridedDeviceAddressRegionKHR::default()
        } else {
            rd(p)
        }
    };
    let rgen = read_reg(p_rgen);
    let miss = read_reg(p_miss);
    let hit = read_reg(p_hit);
    let call = read_reg(p_call);
    let addrs = [
        rgen.device_address,
        miss.device_address,
        hit.device_address,
        call.device_address,
    ];
    let buffers = e.device.buffers.filter_collect(|b| {
        let Some(base) = b.gpu_address() else { return false };
        let end = base.saturating_add(b.size);
        addrs.iter().any(|&a| a != 0 && a >= base && a < end)
    });
    e.cmd.push(Cmd::TraceRays {
        rgen,
        miss,
        hit,
        call,
        w,
        h,
        d,
        buffers,
    });
}

pub unsafe extern "C" fn vk_cmd_trace_rays_indirect_khr(
    cmd: usize,
    p_rgen: *const VkStridedDeviceAddressRegionKHR,
    p_miss: *const VkStridedDeviceAddressRegionKHR,
    p_hit: *const VkStridedDeviceAddressRegionKHR,
    p_call: *const VkStridedDeviceAddressRegionKHR,
    indirect_addr: u64,
) {
    let Some(e) = get_cmd(cmd) else { return };
    let read_reg = |p: *const VkStridedDeviceAddressRegionKHR| {
        if p.is_null() {
            VkStridedDeviceAddressRegionKHR::default()
        } else {
            rd(p)
        }
    };
    let rgen = read_reg(p_rgen);
    let miss = read_reg(p_miss);
    let hit = read_reg(p_hit);
    let call = read_reg(p_call);
    let addrs = [
        rgen.device_address,
        miss.device_address,
        hit.device_address,
        call.device_address,
        indirect_addr,
    ];
    let buffers = e.device.buffers.filter_collect(|b| {
        let Some(base) = b.gpu_address() else { return false };
        let end = base.saturating_add(b.size);
        addrs.iter().any(|&a| a != 0 && a >= base && a < end)
    });
    e.cmd.push(Cmd::TraceRaysIndirect {
        rgen,
        miss,
        hit,
        call,
        indirect_addr,
        buffers,
    });
}

pub unsafe extern "C" fn vk_cmd_draw_mesh_tasks_ext(cmd: usize, x: u32, y: u32, z: u32) {
    if let Some(e) = get_cmd(cmd) {
        e.cmd.push(Cmd::DrawMeshTasks { x, y, z });
    }
}

pub unsafe extern "C" fn vk_cmd_draw_mesh_tasks_indirect_ext(
    cmd: usize,
    buffer: u64,
    offset: VkDeviceSize,
    draw_count: u32,
    stride: u32,
) {
    if let Some(e) = get_cmd(cmd) {
        if let Some(buf) = e.device.buffers.get(buffer) {
            e.cmd.push(Cmd::DrawMeshTasksIndirect {
                buffer: buf,
                offset,
                draw_count,
                stride,
            });
        }
    }
}

pub unsafe extern "C" fn vk_cmd_draw_mesh_tasks_indirect_count_ext(
    cmd: usize,
    buffer: u64,
    offset: VkDeviceSize,
    count_buffer: u64,
    count_offset: VkDeviceSize,
    max_draw_count: u32,
    stride: u32,
) {
    if let Some(e) = get_cmd(cmd) {
        if let (Some(buf), Some(cbuf)) = (
            e.device.buffers.get(buffer),
            e.device.buffers.get(count_buffer),
        ) {
            e.cmd.push(Cmd::DrawMeshTasksIndirectCount {
                buffer: buf,
                offset,
                count_buffer: cbuf,
                count_offset,
                max_draw_count,
                stride,
            });
        }
    }
}

// ---------------------------------------------------------------------------
// Proc-address tables
// ---------------------------------------------------------------------------

macro_rules! fn_ptr {
    ($f:expr) => {
        $f as *const () as *const c_void
    };
}

fn lookup_global(name: &str) -> Option<*const c_void> {
    Some(match name {
        "vkGetInstanceProcAddr" => fn_ptr!(vk_get_instance_proc_addr),
        "vkEnumerateInstanceVersion" => fn_ptr!(vk_enumerate_instance_version),
        "vkEnumerateInstanceExtensionProperties" => fn_ptr!(vk_enumerate_instance_extension_properties),
        "vkEnumerateInstanceLayerProperties" => fn_ptr!(vk_enumerate_instance_layer_properties),
        "vkCreateInstance" => fn_ptr!(vk_create_instance),
        _ => return None,
    })
}

fn lookup_instance(name: &str, exts: Option<&HashSet<String>>) -> Option<*const c_void> {
    let has = |ext: &str| exts.is_none_or(|s| s.contains(ext));
    Some(match name {
        "vkDestroyInstance" => fn_ptr!(vk_destroy_instance),
        "vkEnumeratePhysicalDevices" => fn_ptr!(vk_enumerate_physical_devices),
        "vkEnumeratePhysicalDeviceGroups" | "vkEnumeratePhysicalDeviceGroupsKHR" => {
            fn_ptr!(vk_enumerate_physical_device_groups)
        }
        "vkGetPhysicalDeviceProperties" => fn_ptr!(vk_get_physical_device_properties),
        "vkGetPhysicalDeviceProperties2" | "vkGetPhysicalDeviceProperties2KHR" => {
            fn_ptr!(vk_get_physical_device_properties2)
        }
        "vkGetPhysicalDeviceFeatures" => fn_ptr!(vk_get_physical_device_features),
        "vkGetPhysicalDeviceFeatures2" | "vkGetPhysicalDeviceFeatures2KHR" => {
            fn_ptr!(vk_get_physical_device_features2)
        }
        "vkGetPhysicalDeviceMemoryProperties" => fn_ptr!(vk_get_physical_device_memory_properties),
        "vkGetPhysicalDeviceMemoryProperties2" | "vkGetPhysicalDeviceMemoryProperties2KHR" => {
            fn_ptr!(vk_get_physical_device_memory_properties2)
        }
        "vkGetPhysicalDeviceQueueFamilyProperties" => {
            fn_ptr!(vk_get_physical_device_queue_family_properties)
        }
        "vkGetPhysicalDeviceQueueFamilyProperties2"
        | "vkGetPhysicalDeviceQueueFamilyProperties2KHR" => {
            fn_ptr!(vk_get_physical_device_queue_family_properties2)
        }
        "vkGetPhysicalDeviceFormatProperties" => fn_ptr!(vk_get_physical_device_format_properties),
        "vkGetPhysicalDeviceFormatProperties2" | "vkGetPhysicalDeviceFormatProperties2KHR" => {
            fn_ptr!(vk_get_physical_device_format_properties2)
        }
        "vkGetPhysicalDeviceImageFormatProperties" => {
            fn_ptr!(vk_get_physical_device_image_format_properties)
        }
        "vkGetPhysicalDeviceImageFormatProperties2"
        | "vkGetPhysicalDeviceImageFormatProperties2KHR" => {
            fn_ptr!(vk_get_physical_device_image_format_properties2)
        }
        "vkEnumerateDeviceExtensionProperties" => fn_ptr!(vk_enumerate_device_extension_properties),
        "vkEnumerateDeviceLayerProperties" => fn_ptr!(vk_enumerate_device_layer_properties),
        "vkGetPhysicalDeviceToolProperties" | "vkGetPhysicalDeviceToolPropertiesEXT" => {
            fn_ptr!(vk_get_physical_device_tool_properties)
        }
        "vkCreateDevice" => fn_ptr!(vk_create_device),
        "vkGetDeviceProcAddr" => fn_ptr!(vk_get_device_proc_addr),
        "vkCreateMetalSurfaceEXT" if has("VK_EXT_metal_surface") => {
            fn_ptr!(vk_create_metal_surface_ext)
        }
        "vkDestroySurfaceKHR" if has("VK_KHR_surface") => fn_ptr!(vk_destroy_surface_khr),
        "vkGetPhysicalDeviceSurfaceSupportKHR" if has("VK_KHR_surface") => {
            fn_ptr!(vk_get_physical_device_surface_support_khr)
        }
        "vkGetPhysicalDeviceSurfaceCapabilitiesKHR" if has("VK_KHR_surface") => {
            fn_ptr!(vk_get_physical_device_surface_capabilities_khr)
        }
        "vkGetPhysicalDeviceSurfaceCapabilities2KHR"
            if has("VK_KHR_get_surface_capabilities2") =>
        {
            fn_ptr!(vk_get_physical_device_surface_capabilities2_khr)
        }
        "vkGetPhysicalDeviceSurfaceFormatsKHR" if has("VK_KHR_surface") => {
            fn_ptr!(vk_get_physical_device_surface_formats_khr)
        }
        "vkGetPhysicalDeviceSurfaceFormats2KHR" if has("VK_KHR_get_surface_capabilities2") => {
            fn_ptr!(vk_get_physical_device_surface_formats2_khr)
        }
        "vkGetPhysicalDeviceSurfacePresentModesKHR" if has("VK_KHR_surface") => {
            fn_ptr!(vk_get_physical_device_surface_present_modes_khr)
        }
        _ => return None,
    })
}

fn lookup_device(name: &str, exts: Option<&HashSet<String>>) -> Option<*const c_void> {
    let has = |ext: &str| exts.is_none_or(|s| s.contains(ext));
    Some(match name {
        "vkDestroyDevice" => fn_ptr!(vk_destroy_device),
        "vkDeviceWaitIdle" => fn_ptr!(vk_device_wait_idle),
        "vkGetDeviceQueue" => fn_ptr!(vk_get_device_queue),
        "vkGetDeviceQueue2" => fn_ptr!(vk_get_device_queue2),
        "vkQueueWaitIdle" => fn_ptr!(vk_queue_wait_idle),
        "vkQueueSubmit" => fn_ptr!(vk_queue_submit),
        "vkQueueSubmit2" | "vkQueueSubmit2KHR" => fn_ptr!(vk_queue_submit2),
        "vkQueueBindSparse" => fn_ptr!(vk_queue_bind_sparse),
        "vkAllocateMemory" => fn_ptr!(vk_allocate_memory),
        "vkFreeMemory" => fn_ptr!(vk_free_memory),
        "vkMapMemory" => fn_ptr!(vk_map_memory),
        "vkMapMemory2" | "vkMapMemory2KHR" => fn_ptr!(vk_map_memory2),
        "vkUnmapMemory" => fn_ptr!(vk_unmap_memory),
        "vkUnmapMemory2" | "vkUnmapMemory2KHR" => fn_ptr!(vk_unmap_memory2),
        "vkFlushMappedMemoryRanges" | "vkInvalidateMappedMemoryRanges" => {
            fn_ptr!(vk_flush_or_invalidate_mapped_memory_ranges)
        }
        "vkCreateBuffer" => fn_ptr!(vk_create_buffer),
        "vkDestroyBuffer" => fn_ptr!(vk_destroy_buffer),
        "vkGetBufferMemoryRequirements" => fn_ptr!(vk_get_buffer_memory_requirements),
        "vkGetBufferMemoryRequirements2" | "vkGetBufferMemoryRequirements2KHR" => {
            fn_ptr!(vk_get_buffer_memory_requirements2)
        }
        "vkGetDeviceBufferMemoryRequirements" | "vkGetDeviceBufferMemoryRequirementsKHR" => {
            fn_ptr!(vk_get_device_buffer_memory_requirements)
        }
        "vkBindBufferMemory" => fn_ptr!(vk_bind_buffer_memory),
        "vkBindBufferMemory2" | "vkBindBufferMemory2KHR" => fn_ptr!(vk_bind_buffer_memory2),
        "vkGetBufferDeviceAddress" | "vkGetBufferDeviceAddressKHR" => {
            fn_ptr!(vk_get_buffer_device_address)
        }
        "vkCreateImage" => fn_ptr!(vk_create_image),
        "vkDestroyImage" => fn_ptr!(vk_destroy_image),
        "vkGetImageMemoryRequirements" => fn_ptr!(vk_get_image_memory_requirements),
        "vkGetImageMemoryRequirements2" | "vkGetImageMemoryRequirements2KHR" => {
            fn_ptr!(vk_get_image_memory_requirements2)
        }
        "vkGetDeviceImageMemoryRequirements" | "vkGetDeviceImageMemoryRequirementsKHR" => {
            fn_ptr!(vk_get_device_image_memory_requirements)
        }
        "vkBindImageMemory" => fn_ptr!(vk_bind_image_memory),
        "vkBindImageMemory2" | "vkBindImageMemory2KHR" => fn_ptr!(vk_bind_image_memory2),
        "vkGetImageSubresourceLayout" => fn_ptr!(vk_get_image_subresource_layout),
        "vkGetImageSparseMemoryRequirements" => fn_ptr!(vk_get_image_sparse_memory_requirements),
        "vkGetImageSparseMemoryRequirements2" | "vkGetImageSparseMemoryRequirements2KHR" => {
            fn_ptr!(vk_get_image_sparse_memory_requirements2)
        }
        "vkCreateBufferView" => fn_ptr!(vk_create_buffer_view),
        "vkDestroyBufferView" => fn_ptr!(vk_destroy_buffer_view),
        "vkCreateImageView" => fn_ptr!(vk_create_image_view),
        "vkDestroyImageView" => fn_ptr!(vk_destroy_image_view),
        "vkCreateSampler" => fn_ptr!(vk_create_sampler),
        "vkDestroySampler" => fn_ptr!(vk_destroy_sampler),
        "vkCreateSamplerYcbcrConversion" | "vkCreateSamplerYcbcrConversionKHR" => {
            fn_ptr!(vk_create_sampler_ycbcr_conversion)
        }
        "vkDestroySamplerYcbcrConversion" | "vkDestroySamplerYcbcrConversionKHR" => {
            fn_ptr!(vk_destroy_sampler_ycbcr_conversion)
        }
        "vkCreateDescriptorSetLayout" => fn_ptr!(vk_create_descriptor_set_layout),
        "vkDestroyDescriptorSetLayout" => fn_ptr!(vk_destroy_descriptor_set_layout),
        "vkGetDescriptorSetLayoutSupport" | "vkGetDescriptorSetLayoutSupportKHR" => {
            fn_ptr!(vk_get_descriptor_set_layout_support)
        }
        "vkCreatePipelineLayout" => fn_ptr!(vk_create_pipeline_layout),
        "vkDestroyPipelineLayout" => fn_ptr!(vk_destroy_pipeline_layout),
        "vkCreateDescriptorPool" => fn_ptr!(vk_create_descriptor_pool),
        "vkDestroyDescriptorPool" => fn_ptr!(vk_destroy_descriptor_pool),
        "vkResetDescriptorPool" => fn_ptr!(vk_reset_descriptor_pool),
        "vkAllocateDescriptorSets" => fn_ptr!(vk_allocate_descriptor_sets),
        "vkFreeDescriptorSets" => fn_ptr!(vk_free_descriptor_sets),
        "vkUpdateDescriptorSets" => fn_ptr!(vk_update_descriptor_sets),
        "vkCreateDescriptorUpdateTemplate" | "vkCreateDescriptorUpdateTemplateKHR" => {
            fn_ptr!(vk_create_descriptor_update_template)
        }
        "vkDestroyDescriptorUpdateTemplate" | "vkDestroyDescriptorUpdateTemplateKHR" => {
            fn_ptr!(vk_destroy_descriptor_update_template)
        }
        "vkUpdateDescriptorSetWithTemplate" | "vkUpdateDescriptorSetWithTemplateKHR" => {
            fn_ptr!(vk_update_descriptor_set_with_template)
        }
        "vkCreateShaderModule" => fn_ptr!(vk_create_shader_module),
        "vkDestroyShaderModule" => fn_ptr!(vk_destroy_shader_module),
        "vkCreatePipelineCache" => fn_ptr!(vk_create_pipeline_cache),
        "vkDestroyPipelineCache" => fn_ptr!(vk_destroy_pipeline_cache),
        "vkGetPipelineCacheData" => fn_ptr!(vk_get_pipeline_cache_data),
        "vkMergePipelineCaches" => fn_ptr!(vk_merge_pipeline_caches),
        "vkCreateRenderPass" => fn_ptr!(vk_create_render_pass),
        "vkCreateRenderPass2" | "vkCreateRenderPass2KHR" => fn_ptr!(vk_create_render_pass2),
        "vkDestroyRenderPass" => fn_ptr!(vk_destroy_render_pass),
        "vkGetRenderAreaGranularity" => fn_ptr!(vk_get_render_area_granularity),
        "vkCreateFramebuffer" => fn_ptr!(vk_create_framebuffer),
        "vkDestroyFramebuffer" => fn_ptr!(vk_destroy_framebuffer),
        "vkCreateComputePipelines" => fn_ptr!(vk_create_compute_pipelines),
        "vkCreateGraphicsPipelines" => fn_ptr!(vk_create_graphics_pipelines),
        "vkDestroyPipeline" => fn_ptr!(vk_destroy_pipeline),
        "vkCreateFence" => fn_ptr!(vk_create_fence),
        "vkDestroyFence" => fn_ptr!(vk_destroy_fence),
        "vkResetFences" => fn_ptr!(vk_reset_fences),
        "vkGetFenceStatus" => fn_ptr!(vk_get_fence_status),
        "vkWaitForFences" => fn_ptr!(vk_wait_for_fences),
        "vkCreateSemaphore" => fn_ptr!(vk_create_semaphore),
        "vkDestroySemaphore" => fn_ptr!(vk_destroy_semaphore),
        "vkGetSemaphoreCounterValue" | "vkGetSemaphoreCounterValueKHR" => {
            fn_ptr!(vk_get_semaphore_counter_value)
        }
        "vkSignalSemaphore" | "vkSignalSemaphoreKHR" => fn_ptr!(vk_signal_semaphore),
        "vkWaitSemaphores" | "vkWaitSemaphoresKHR" => fn_ptr!(vk_wait_semaphores),
        "vkCreateEvent" => fn_ptr!(vk_create_event),
        "vkDestroyEvent" => fn_ptr!(vk_destroy_event),
        "vkGetEventStatus" => fn_ptr!(vk_get_event_status),
        "vkSetEvent" => fn_ptr!(vk_set_event),
        "vkResetEvent" => fn_ptr!(vk_reset_event),
        "vkCreateCommandPool" => fn_ptr!(vk_create_command_pool),
        "vkDestroyCommandPool" => fn_ptr!(vk_destroy_command_pool),
        "vkResetCommandPool" => fn_ptr!(vk_reset_command_pool),
        "vkTrimCommandPool" | "vkTrimCommandPoolKHR" => fn_ptr!(vk_trim_command_pool),
        "vkAllocateCommandBuffers" => fn_ptr!(vk_allocate_command_buffers),
        "vkFreeCommandBuffers" => fn_ptr!(vk_free_command_buffers),
        "vkBeginCommandBuffer" => fn_ptr!(vk_begin_command_buffer),
        "vkEndCommandBuffer" => fn_ptr!(vk_end_command_buffer),
        "vkResetCommandBuffer" => fn_ptr!(vk_reset_command_buffer),
        "vkCmdBindPipeline" => fn_ptr!(vk_cmd_bind_pipeline),
        "vkCmdBindDescriptorSets" => fn_ptr!(vk_cmd_bind_descriptor_sets),
        "vkCmdPushConstants" => fn_ptr!(vk_cmd_push_constants),
        "vkCmdBindVertexBuffers" => fn_ptr!(vk_cmd_bind_vertex_buffers),
        "vkCmdBindVertexBuffers2" | "vkCmdBindVertexBuffers2EXT" => {
            fn_ptr!(vk_cmd_bind_vertex_buffers2)
        }
        "vkCmdBindIndexBuffer" => fn_ptr!(vk_cmd_bind_index_buffer),
        "vkCmdSetViewport" => fn_ptr!(vk_cmd_set_viewport),
        "vkCmdSetViewportWithCount" | "vkCmdSetViewportWithCountEXT" => {
            fn_ptr!(vk_cmd_set_viewport_with_count)
        }
        "vkCmdSetScissor" => fn_ptr!(vk_cmd_set_scissor),
        "vkCmdSetScissorWithCount" | "vkCmdSetScissorWithCountEXT" => {
            fn_ptr!(vk_cmd_set_scissor_with_count)
        }
        "vkCmdSetLineWidth" => fn_ptr!(vk_cmd_set_line_width),
        "vkCmdSetDepthBias" => fn_ptr!(vk_cmd_set_depth_bias),
        "vkCmdSetDepthBiasEnable" | "vkCmdSetDepthBiasEnableEXT" => {
            fn_ptr!(vk_cmd_set_depth_bias_enable)
        }
        "vkCmdSetBlendConstants" => fn_ptr!(vk_cmd_set_blend_constants),
        "vkCmdSetCullMode" | "vkCmdSetCullModeEXT" => fn_ptr!(vk_cmd_set_cull_mode),
        "vkCmdSetFrontFace" | "vkCmdSetFrontFaceEXT" => fn_ptr!(vk_cmd_set_front_face),
        "vkCmdSetPrimitiveTopology" | "vkCmdSetPrimitiveTopologyEXT" => {
            fn_ptr!(vk_cmd_set_primitive_topology)
        }
        "vkCmdSetDepthTestEnable" | "vkCmdSetDepthTestEnableEXT" => {
            fn_ptr!(vk_cmd_set_depth_test_enable)
        }
        "vkCmdSetDepthWriteEnable" | "vkCmdSetDepthWriteEnableEXT" => {
            fn_ptr!(vk_cmd_set_depth_write_enable)
        }
        "vkCmdSetDepthCompareOp" | "vkCmdSetDepthCompareOpEXT" => {
            fn_ptr!(vk_cmd_set_depth_compare_op)
        }
        "vkCmdSetDepthBounds" => fn_ptr!(vk_cmd_set_depth_bounds),
        "vkCmdSetDepthBoundsTestEnable" | "vkCmdSetDepthBoundsTestEnableEXT" => {
            fn_ptr!(vk_cmd_set_depth_bounds_test_enable)
        }
        "vkCmdSetStencilOp" | "vkCmdSetStencilOpEXT" => fn_ptr!(vk_cmd_set_stencil_op),
        "vkCmdSetPolygonModeEXT" => fn_ptr!(vk_cmd_set_polygon_mode_ext),
        "vkCmdSetDepthClampEnableEXT" => fn_ptr!(vk_cmd_set_depth_clamp_enable_ext),
        "vkCmdSetDepthClipEnableEXT" => fn_ptr!(vk_cmd_set_depth_clip_enable_ext),
        "vkCmdSetPrimitiveRestartEnable"
        | "vkCmdSetPrimitiveRestartEnableEXT"
        | "vkCmdSetDeviceMask"
        | "vkCmdSetDeviceMaskKHR" => fn_ptr!(vk_cmd_set_noop_u32),
        "vkCmdSetStencilTestEnable" | "vkCmdSetStencilTestEnableEXT" => {
            fn_ptr!(vk_cmd_set_stencil_test_enable)
        }
        "vkCmdSetStencilReference" => fn_ptr!(vk_cmd_set_stencil_reference),
        "vkCmdSetRasterizerDiscardEnable" | "vkCmdSetRasterizerDiscardEnableEXT" => {
            fn_ptr!(vk_cmd_set_rasterizer_discard_enable)
        }
        "vkCmdSetPatchControlPointsEXT" => fn_ptr!(vk_cmd_set_patch_control_points_ext),
        "vkCmdBeginRenderPass" => fn_ptr!(vk_cmd_begin_render_pass),
        "vkCmdBeginRenderPass2" | "vkCmdBeginRenderPass2KHR" => fn_ptr!(vk_cmd_begin_render_pass2),
        "vkCmdNextSubpass" => fn_ptr!(vk_cmd_next_subpass),
        "vkCmdNextSubpass2" | "vkCmdNextSubpass2KHR" => fn_ptr!(vk_cmd_next_subpass2),
        "vkCmdEndRenderPass" => fn_ptr!(vk_cmd_end_render_pass),
        "vkCmdEndRenderPass2" | "vkCmdEndRenderPass2KHR" => fn_ptr!(vk_cmd_end_render_pass2),
        "vkCmdBeginRendering" | "vkCmdBeginRenderingKHR" => fn_ptr!(vk_cmd_begin_rendering),
        "vkCmdEndRendering" | "vkCmdEndRenderingKHR" => fn_ptr!(vk_cmd_end_rendering),
        "vkCmdDraw" => fn_ptr!(vk_cmd_draw),
        "vkCmdDrawIndexed" => fn_ptr!(vk_cmd_draw_indexed),
        "vkCmdDrawIndirect" => fn_ptr!(vk_cmd_draw_indirect),
        "vkCmdDrawIndexedIndirect" => fn_ptr!(vk_cmd_draw_indexed_indirect),
        "vkCmdDispatch" => fn_ptr!(vk_cmd_dispatch),
        "vkCmdDispatchIndirect" => fn_ptr!(vk_cmd_dispatch_indirect),
        "vkCmdCopyBuffer" => fn_ptr!(vk_cmd_copy_buffer),
        "vkCmdCopyBuffer2" | "vkCmdCopyBuffer2KHR" => fn_ptr!(vk_cmd_copy_buffer2),
        "vkCmdCopyImage" => fn_ptr!(vk_cmd_copy_image),
        "vkCmdCopyImage2" | "vkCmdCopyImage2KHR" => fn_ptr!(vk_cmd_copy_image2),
        "vkCmdCopyBufferToImage" => fn_ptr!(vk_cmd_copy_buffer_to_image),
        "vkCmdCopyBufferToImage2" | "vkCmdCopyBufferToImage2KHR" => {
            fn_ptr!(vk_cmd_copy_buffer_to_image2)
        }
        "vkCmdCopyImageToBuffer" => fn_ptr!(vk_cmd_copy_image_to_buffer),
        "vkCmdCopyImageToBuffer2" | "vkCmdCopyImageToBuffer2KHR" => {
            fn_ptr!(vk_cmd_copy_image_to_buffer2)
        }
        "vkCmdBlitImage" => fn_ptr!(vk_cmd_blit_image),
        "vkCmdBlitImage2" | "vkCmdBlitImage2KHR" => fn_ptr!(vk_cmd_blit_image2),
        "vkCmdResolveImage" => fn_ptr!(vk_cmd_resolve_image),
        "vkCmdResolveImage2" | "vkCmdResolveImage2KHR" => fn_ptr!(vk_cmd_resolve_image2),
        "vkCreateQueryPool" => fn_ptr!(vk_create_query_pool),
        "vkDestroyQueryPool" => fn_ptr!(vk_destroy_query_pool),
        "vkResetQueryPool" | "vkResetQueryPoolEXT" => fn_ptr!(vk_reset_query_pool),
        "vkGetQueryPoolResults" => fn_ptr!(vk_get_query_pool_results),
        "vkCmdResetQueryPool" => fn_ptr!(vk_cmd_reset_query_pool),
        "vkCmdBeginQuery" => fn_ptr!(vk_cmd_begin_query),
        "vkCmdEndQuery" => fn_ptr!(vk_cmd_end_query),
        "vkCmdWriteTimestamp" => fn_ptr!(vk_cmd_write_timestamp),
        "vkCmdWriteTimestamp2" | "vkCmdWriteTimestamp2KHR" => fn_ptr!(vk_cmd_write_timestamp2),
        "vkCmdCopyQueryPoolResults" => fn_ptr!(vk_cmd_copy_query_pool_results),
        "vkGetAccelerationStructureBuildSizesKHR" if has("VK_KHR_acceleration_structure") => {
            fn_ptr!(vk_get_acceleration_structure_build_sizes_khr)
        }
        "vkCreateAccelerationStructureKHR" if has("VK_KHR_acceleration_structure") => {
            fn_ptr!(vk_create_acceleration_structure_khr)
        }
        "vkDestroyAccelerationStructureKHR" if has("VK_KHR_acceleration_structure") => {
            fn_ptr!(vk_destroy_acceleration_structure_khr)
        }
        "vkGetAccelerationStructureDeviceAddressKHR" if has("VK_KHR_acceleration_structure") => {
            fn_ptr!(vk_get_acceleration_structure_device_address_khr)
        }
        "vkCmdBuildAccelerationStructuresKHR" if has("VK_KHR_acceleration_structure") => {
            fn_ptr!(vk_cmd_build_acceleration_structures_khr)
        }
        "vkCmdCopyAccelerationStructureKHR" if has("VK_KHR_acceleration_structure") => {
            fn_ptr!(vk_cmd_copy_acceleration_structure_khr)
        }
        "vkCmdWriteAccelerationStructuresPropertiesKHR"
            if has("VK_KHR_acceleration_structure") =>
        {
            fn_ptr!(vk_cmd_write_acceleration_structures_properties_khr)
        }
        "vkCreateDeferredOperationKHR" if has("VK_KHR_deferred_host_operations") => {
            fn_ptr!(vk_create_deferred_operation_khr)
        }
        "vkDestroyDeferredOperationKHR" if has("VK_KHR_deferred_host_operations") => {
            fn_ptr!(vk_destroy_deferred_operation_khr)
        }
        "vkGetDeferredOperationMaxConcurrencyKHR" if has("VK_KHR_deferred_host_operations") => {
            fn_ptr!(vk_get_deferred_operation_max_concurrency_khr)
        }
        "vkGetDeferredOperationResultKHR" if has("VK_KHR_deferred_host_operations") => {
            fn_ptr!(vk_get_deferred_operation_result_khr)
        }
        "vkDeferredOperationJoinKHR" if has("VK_KHR_deferred_host_operations") => {
            fn_ptr!(vk_deferred_operation_join_khr)
        }
        "vkCmdDrawMeshTasksEXT" if has("VK_EXT_mesh_shader") => fn_ptr!(vk_cmd_draw_mesh_tasks_ext),
        "vkCmdDrawMeshTasksIndirectEXT" if has("VK_EXT_mesh_shader") => {
            fn_ptr!(vk_cmd_draw_mesh_tasks_indirect_ext)
        }
        "vkCmdDrawMeshTasksIndirectCountEXT" if has("VK_EXT_mesh_shader") => {
            fn_ptr!(vk_cmd_draw_mesh_tasks_indirect_count_ext)
        }
        "vkCreateRayTracingPipelinesKHR" if has("VK_KHR_ray_tracing_pipeline") => {
            fn_ptr!(vk_create_ray_tracing_pipelines_khr)
        }
        "vkGetRayTracingShaderGroupHandlesKHR" if has("VK_KHR_ray_tracing_pipeline") => {
            fn_ptr!(vk_get_ray_tracing_shader_group_handles_khr)
        }
        "vkGetRayTracingShaderGroupStackSizeKHR" if has("VK_KHR_ray_tracing_pipeline") => {
            fn_ptr!(vk_get_ray_tracing_shader_group_stack_size_khr)
        }
        "vkCmdSetRayTracingPipelineStackSizeKHR" if has("VK_KHR_ray_tracing_pipeline") => {
            fn_ptr!(vk_cmd_set_ray_tracing_pipeline_stack_size_khr)
        }
        "vkCmdTraceRaysKHR" if has("VK_KHR_ray_tracing_pipeline") => {
            fn_ptr!(vk_cmd_trace_rays_khr)
        }
        "vkCmdTraceRaysIndirectKHR" if has("VK_KHR_ray_tracing_pipeline") => {
            fn_ptr!(vk_cmd_trace_rays_indirect_khr)
        }
        "vkCmdFillBuffer" => fn_ptr!(vk_cmd_fill_buffer),
        "vkCmdUpdateBuffer" => fn_ptr!(vk_cmd_update_buffer),
        "vkCmdClearColorImage" => fn_ptr!(vk_cmd_clear_color_image),
        "vkCmdClearDepthStencilImage" => fn_ptr!(vk_cmd_clear_depth_stencil_image),
        "vkCmdPipelineBarrier" => fn_ptr!(vk_cmd_pipeline_barrier),
        "vkCmdPipelineBarrier2" | "vkCmdPipelineBarrier2KHR" => fn_ptr!(vk_cmd_pipeline_barrier2),
        "vkCmdSetEvent" | "vkCmdSetEvent2" | "vkCmdSetEvent2KHR" => fn_ptr!(vk_cmd_set_event),
        "vkCmdResetEvent" | "vkCmdResetEvent2" | "vkCmdResetEvent2KHR" => {
            fn_ptr!(vk_cmd_reset_event)
        }
        "vkCmdWaitEvents" => fn_ptr!(vk_cmd_wait_events),
        "vkCmdExecuteCommands" => fn_ptr!(vk_cmd_execute_commands),
        "vkCreateSwapchainKHR" if has("VK_KHR_swapchain") => fn_ptr!(vk_create_swapchain_khr),
        "vkDestroySwapchainKHR" if has("VK_KHR_swapchain") => fn_ptr!(vk_destroy_swapchain_khr),
        "vkGetSwapchainImagesKHR" if has("VK_KHR_swapchain") => fn_ptr!(vk_get_swapchain_images_khr),
        "vkAcquireNextImageKHR" if has("VK_KHR_swapchain") => fn_ptr!(vk_acquire_next_image_khr),
        "vkAcquireNextImage2KHR" if has("VK_KHR_swapchain") => fn_ptr!(vk_acquire_next_image2_khr),
        "vkQueuePresentKHR" if has("VK_KHR_swapchain") => fn_ptr!(vk_queue_present_khr),
        _ => return None,
    })
}

pub unsafe extern "C" fn vk_get_instance_proc_addr(
    instance: usize,
    p_name: *const c_char,
) -> *const c_void {
    if p_name.is_null() {
        return std::ptr::null();
    }
    let Ok(name) = CStr::from_ptr(p_name).to_str() else {
        return std::ptr::null();
    };
    if let Some(p) = lookup_global(name) {
        return p;
    }
    if instance == 0 {
        return std::ptr::null();
    }
    let Some(inst) = registry().instances.get_usize(instance) else {
        return std::ptr::null();
    };
    if let Some(p) = lookup_instance(name, Some(&inst.enabled_extensions)) {
        return p;
    }
    lookup_device(name, None).unwrap_or(std::ptr::null())
}

pub unsafe extern "C" fn vk_get_device_proc_addr(
    device: usize,
    p_name: *const c_char,
) -> *const c_void {
    if device == 0 || p_name.is_null() {
        return std::ptr::null();
    }
    let Ok(name) = CStr::from_ptr(p_name).to_str() else {
        return std::ptr::null();
    };
    let Some(dev) = get_dev(device) else {
        return std::ptr::null();
    };
    lookup_device(name, Some(&dev.enabled_extensions)).unwrap_or(std::ptr::null())
}

/// Static symbol lookup mirroring `libc::dlsym` on an external ICD (never returns
/// `VK_EXT_metal_surface` or swapchain procs unless resolved through instance/device).
pub fn dlsym_compat(name: &CStr) -> Option<*const c_void> {
    let s = name.to_str().ok()?;
    lookup_global(s)
        .or_else(|| lookup_instance(s, None))
        .or_else(|| lookup_device(s, None))
}
