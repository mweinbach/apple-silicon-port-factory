//! Device and physical-device imports. Signatures follow the PFN declarations in
//! Wine 12 include/wine/vulkan.h (Khronos registry, Copyright 2015-2026 The
//! Khronos Group Inc., Apache-2.0 OR MIT). In particular VkDeviceSize and size_t
//! are both 64 bits on Win64, even where a spec entry encodes size_t as "long".
//!
//! Keep driver-owned pNext chains and array elements intact. Stage count, size
//! and single plain outputs so an unaligned guest address is never dereferenced
//! by Rust or passed as a native scalar reference.

use super::{
    dispatch::{resolve_device_cached, DeviceProcs, Scope},
    VkMemoryRequirements, VK_ERROR_EXTENSION_NOT_PRESENT, VK_ERROR_INITIALIZATION_FAILED,
    VK_INCOMPLETE, VK_SUBOPTIMAL_KHR, VK_SUCCESS,
};
use std::ffi::{c_void, CStr};

trait Return: Copy {
    fn reject(error: i32) -> Self;
    fn has_output(self) -> bool;
}

impl Return for i32 {
    fn reject(error: i32) -> Self {
        error
    }
    fn has_output(self) -> bool {
        matches!(self, VK_SUCCESS | VK_INCOMPLETE | VK_SUBOPTIMAL_KHR)
    }
}

impl Return for () {
    fn reject(_: i32) {}
    fn has_output(self) -> bool {
        true
    }
}

// The incoming size is an output-only field when the item pointer is null.
#[inline]
pub(super) unsafe fn capacity<T: Default + Copy, I>(count: *const T, items: *const I) -> T {
    if items.is_null() {
        T::default()
    } else {
        count.read_unaligned()
    }
}

#[inline]
unsafe fn counted<T: Default + Copy, R: Return>(
    count: *mut T,
    items: *mut c_void,
    call: impl FnOnce(*mut T) -> R,
) -> R {
    let mut n = capacity(count, items);
    let status = call(&mut n);
    if status.has_output() {
        count.write_unaligned(n);
    }
    status
}

macro_rules! resolve {
    ($scope:ident, $object:ident, $name:ident, $result:tt) => {{
        const SYMBOL: &CStr =
            match CStr::from_bytes_with_nul(concat!(stringify!($name), "\0").as_bytes()) {
                Ok(s) => s,
                Err(_) => unreachable!(),
            };
        match Scope::$scope.resolve($object, SYMBOL) {
            Ok(ptr) => ptr,
            Err(error) => return <$result as Return>::reject(error),
        }
    }};
}

// Pass opaque arrays and extensible structures directly to the driver. Their
// definitions use fixed-width scalars, pointers and 64-bit non-dispatchable
// handles on both supported ABIs.
macro_rules! imports {
    ($($scope:ident $name:ident($($arg:ident : $ty:ty),*) -> $result:tt if $valid:expr;)*) => {
        $(
            pub(crate) unsafe extern "win64" fn $name(object: usize, $($arg: $ty),*) -> $result {
                if object == 0 || !($valid) {
                    return <$result as Return>::reject(VK_ERROR_INITIALIZATION_FAILED);
                }
                let ptr = resolve!($scope, object, $name, $result);
                let call: unsafe extern "C" fn(usize, $($ty),*) -> $result = std::mem::transmute(ptr);
                call(object, $($arg),*)
            }
        )*
    };
}

macro_rules! resolve_cached {
    ($device:ident, $name:ident, $slot:ident, $result:tt) => {{
        const SYMBOL: &CStr =
            match CStr::from_bytes_with_nul(concat!(stringify!($name), "\0").as_bytes()) {
                Ok(s) => s,
                Err(_) => unreachable!(),
            };
        match resolve_device_cached($device, SYMBOL, |table: &DeviceProcs| &table.$slot) {
            Ok(ptr) => ptr,
            Err(error) => return <$result as Return>::reject(error),
        }
    }};
}

macro_rules! cached_device_imports {
    ($($slot:ident $name:ident($($arg:ident : $ty:ty),*) -> $result:tt if $valid:expr;)*) => {
        $(
            pub(crate) unsafe extern "win64" fn $name(device: usize, $($arg: $ty),*) -> $result {
                if device == 0 || !($valid) {
                    return <$result as Return>::reject(VK_ERROR_INITIALIZATION_FAILED);
                }
                let ptr = resolve_cached!(device, $name, $slot, $result);
                let call: unsafe extern "C" fn(usize, $($ty),*) -> $result = std::mem::transmute(ptr);
                call(device, $($arg),*)
            }
        )*
    };
}

cached_device_imports! {
    bind_buffer_memory vkBindBufferMemory(buffer: u64, memory: u64, offset: u64) -> i32
        if buffer != 0 && memory != 0;
    flush_mapped_memory_ranges vkFlushMappedMemoryRanges(count: u32, ranges: *const c_void) -> i32
        if count != 0 && !ranges.is_null();
    invalidate_mapped_memory_ranges vkInvalidateMappedMemoryRanges(count: u32, ranges: *const c_void) -> i32
        if count != 0 && !ranges.is_null();
    unmap_memory vkUnmapMemory(memory: u64) -> () if memory != 0;
    update_descriptor_sets vkUpdateDescriptorSets(write_count: u32, writes: *const c_void, copy_count: u32,
        copies: *const c_void) -> ()
        if (write_count == 0 || !writes.is_null()) && (copy_count == 0 || !copies.is_null());
}

imports! {
    Device vkBindImageMemory(image: u64, memory: u64, offset: u64) -> i32
        if image != 0 && memory != 0;
    Device vkBindBufferMemory2(count: u32, infos: *const c_void) -> i32
        if count != 0 && !infos.is_null();
    Device vkBindImageMemory2(count: u32, infos: *const c_void) -> i32
        if count != 0 && !infos.is_null();

    Device vkCopyImageToImage(info: *const c_void) -> i32 if !info.is_null();
    Device vkCopyImageToMemory(info: *const c_void) -> i32 if !info.is_null();
    Device vkCopyMemoryToImage(info: *const c_void) -> i32 if !info.is_null();
    Device vkTransitionImageLayout(count: u32, transitions: *const c_void) -> i32
        if count != 0 && !transitions.is_null();
    Device vkGetDeviceImageSubresourceLayout(info: *const c_void, layout: *mut c_void) -> ()
        if !info.is_null() && !layout.is_null();
    Device vkGetImageSubresourceLayout2(image: u64, info: *const c_void, layout: *mut c_void) -> ()
        if image != 0 && !info.is_null() && !layout.is_null();
    Device vkGetBufferMemoryRequirements2(info: *const c_void, requirements: *mut c_void) -> ()
        if !info.is_null() && !requirements.is_null();
    Device vkGetImageMemoryRequirements2(info: *const c_void, requirements: *mut c_void) -> ()
        if !info.is_null() && !requirements.is_null();
    Device vkGetDeviceGroupPresentCapabilitiesKHR(caps: *mut c_void) -> i32 if !caps.is_null();

    Device vkGetDescriptorSetLayoutSupport(info: *const c_void, support: *mut c_void) -> ()
        if !info.is_null() && !support.is_null();
    Device vkFreeDescriptorSets(pool: u64, count: u32, sets: *const u64) -> i32
        if pool != 0 && count != 0 && !sets.is_null();
    Device vkResetDescriptorPool(pool: u64, flags: u32) -> i32 if pool != 0;
    Device vkUpdateDescriptorSetWithTemplate(set: u64, template: u64, data: *const c_void) -> ()
        if set != 0 && template != 0 && !data.is_null();

    Device vkMergePipelineCaches(dst: u64, count: u32, sources: *const u64) -> i32
        if dst != 0 && count != 0 && !sources.is_null();
    Device vkTrimCommandPool(pool: u64, flags: u32) -> () if pool != 0;
    Device vkResetQueryPool(pool: u64, first: u32, count: u32) -> () if pool != 0;
    Device vkGetQueryPoolResults(pool: u64, first: u32, count: u32, size: usize,
        data: *mut c_void, stride: u64, flags: u32) -> i32
        if pool != 0 && size != 0 && !data.is_null();
    Device vkGetEventStatus(event: u64) -> i32 if event != 0;
    Device vkResetEvent(event: u64) -> i32 if event != 0;
    Device vkSetEvent(event: u64) -> i32 if event != 0;
    Device vkSetPrivateData(kind: u32, handle: u64, slot: u64, data: u64) -> i32 if slot != 0;

    Physical vkGetPhysicalDeviceExternalBufferProperties(info: *const c_void, props: *mut c_void)
        -> () if !info.is_null() && !props.is_null();
    Physical vkGetPhysicalDeviceExternalFenceProperties(info: *const c_void, props: *mut c_void)
        -> () if !info.is_null() && !props.is_null();
    Physical vkGetPhysicalDeviceExternalSemaphoreProperties(info: *const c_void, props: *mut c_void)
        -> () if !info.is_null() && !props.is_null();
    Physical vkGetPhysicalDeviceFormatProperties2(format: u32, props: *mut c_void) -> ()
        if !props.is_null();
    Physical vkGetPhysicalDeviceImageFormatProperties2(info: *const c_void, props: *mut c_void)
        -> i32 if !info.is_null() && !props.is_null();
    Physical vkGetPhysicalDeviceMemoryProperties2(props: *mut c_void) -> () if !props.is_null();
}

#[inline]
unsafe fn staged<T: Default, R: Return>(output: *mut T, call: impl FnOnce(*mut T) -> R) -> R {
    let mut value = T::default();
    let status = call(&mut value);
    if status.has_output() {
        output.write_unaligned(value);
    }
    status
}

macro_rules! plain_outputs {
    ($($scope:ident $name:ident($($arg:ident : $ty:ty),*) -> $result:tt, $out:ty
        $(where $valid:expr)?;)*) => {
        $(
            pub(crate) unsafe extern "win64" fn $name(
                object: usize, $($arg: $ty,)* output: *mut $out,
            ) -> $result {
                if object == 0 || output.is_null() $(|| !($valid))? {
                    return <$result as Return>::reject(VK_ERROR_INITIALIZATION_FAILED);
                }
                let ptr = resolve!($scope, object, $name, $result);
                let call: unsafe extern "C" fn(usize, $($ty,)* *mut $out) -> $result =
                    std::mem::transmute(ptr);
                staged(output, |value| call(object, $($arg,)* value))
            }
        )*
    };
}

pub(crate) unsafe extern "win64" fn vkMapMemory(
    device: usize,
    memory: u64,
    offset: u64,
    size: u64,
    flags: u32,
    output: *mut *mut c_void,
) -> i32 {
    if device == 0 || output.is_null() || memory == 0 || size == 0 {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let ptr = resolve_cached!(device, vkMapMemory, map_memory, i32);
    let call: unsafe extern "C" fn(usize, u64, u64, u64, u32, *mut *mut c_void) -> i32 =
        std::mem::transmute(ptr);
    staged(output, |value| call(device, memory, offset, size, flags, value))
}

plain_outputs! {
    Device vkAcquireNextImage2KHR(info: *const c_void) -> i32, u32 where !info.is_null();
    Device vkGetBufferMemoryRequirements(buffer: u64) -> (), VkMemoryRequirements where buffer != 0;
    Device vkGetDeviceMemoryCommitment(memory: u64) -> (), u64 where memory != 0;
    Device vkGetDeviceGroupPeerMemoryFeatures(heap: u32, local: u32, remote: u32) -> (), u32
        where local != remote;
    Device vkGetDeviceGroupSurfacePresentModesKHR(surface: u64) -> i32, u32 where surface != 0;
    Device vkGetPrivateData(kind: u32, handle: u64, slot: u64) -> (), u64 where slot != 0;
    // VkSubresourceLayout is five VkDeviceSize values. VkExtent2D is two uint32_t.
    Device vkGetImageSubresourceLayout(image: u64, info: *const c_void) -> (), [u64; 5]
        where image != 0 && !info.is_null();
    Device vkGetRenderAreaGranularity(pass: u64) -> (), [u32; 2] where pass != 0;
    Device vkGetRenderingAreaGranularity(info: *const c_void) -> (), [u32; 2] where !info.is_null();
    // VkFormatProperties contains three VkFormatFeatureFlags.
    Physical vkGetPhysicalDeviceFormatProperties(format: u32) -> (), [u32; 3];
    // VkImageFormatProperties contains six 32-bit fields and a VkDeviceSize.
    Physical vkGetPhysicalDeviceImageFormatProperties(format: u32, image_type: u32, tiling: u32,
        usage: u32, flags: u32) -> i32, [u64; 4];
    // VkDisplayPlaneCapabilitiesKHR contains alpha flags and eight 2D pairs.
    Physical vkGetDisplayPlaneCapabilitiesKHR(mode: u64, plane: u32) -> i32, [u32; 17]
        where mode != 0;
}

// VkMemoryUnmapInfo is also the common prefix of VkMemoryMapInfo.
#[repr(C)]
#[derive(Clone, Copy)]
struct Mapping {
    s_type: u32,
    next: *const c_void,
    flags: u32,
    memory: u64,
}

#[repr(C)]
struct MapInfo {
    header: Mapping,
    offset: u64,
    size: u64,
}

const _: () = {
    assert!(std::mem::size_of::<Mapping>() == 32);
    assert!(std::mem::offset_of!(Mapping, memory) == 24);
    assert!(std::mem::size_of::<MapInfo>() == 48);
};

const MEMORY_MAP_INFO: u32 = 1_000_271_000;
const MEMORY_UNMAP_INFO: u32 = 1_000_271_001;

// The vkMapMemory2 and vkUnmapMemory2 specifications define the same operation
// as their predecessors for unchained, zero-flag calls. Never degrade a placed
// mapping or a request to reserve a virtual address on unmap.
unsafe fn plain_mapping(info: *const c_void, kind: u32) -> Result<Mapping, i32> {
    let header = info.cast::<Mapping>().read_unaligned();
    if header.s_type != kind || header.memory == 0 {
        return Err(VK_ERROR_INITIALIZATION_FAILED);
    }
    if header.flags != 0 || !header.next.is_null() {
        return Err(VK_ERROR_EXTENSION_NOT_PRESENT);
    }
    Ok(header)
}

pub(crate) unsafe extern "win64" fn vkMapMemory2(
    device: usize,
    info: *const c_void,
    output: *mut *mut c_void,
) -> i32 {
    if device == 0 || info.is_null() || output.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    match Scope::Device.probe(device, c"vkMapMemory2") {
        Ok(ptr) => {
            let map: unsafe extern "C" fn(usize, *const c_void, *mut *mut c_void) -> i32 =
                std::mem::transmute(ptr);
            staged(output, |value| map(device, info, value))
        }
        Err(VK_ERROR_EXTENSION_NOT_PRESENT) => {
            if let Err(error) = plain_mapping(info, MEMORY_MAP_INFO) {
                return error;
            }
            let m = info.cast::<MapInfo>().read_unaligned();
            vkMapMemory(device, m.header.memory, m.offset, m.size, 0, output)
        }
        Err(error) => error,
    }
}

pub(crate) unsafe extern "win64" fn vkUnmapMemory2(device: usize, info: *const c_void) -> i32 {
    if device == 0 || info.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    match Scope::Device.probe(device, c"vkUnmapMemory2") {
        Ok(ptr) => {
            let unmap: unsafe extern "C" fn(usize, *const c_void) -> i32 = std::mem::transmute(ptr);
            unmap(device, info)
        }
        Err(VK_ERROR_EXTENSION_NOT_PRESENT) => {
            let header = match plain_mapping(info, MEMORY_UNMAP_INFO) {
                Ok(header) => header,
                Err(error) => return error,
            };
            // Resolve explicitly. Calling the public void wrapper would hide
            // a failed lookup and incorrectly report success.
            let ptr = resolve_cached!(device, vkUnmapMemory, unmap_memory, i32);
            let unmap: unsafe extern "C" fn(usize, u64) = std::mem::transmute(ptr);
            unmap(device, header.memory);
            VK_SUCCESS
        }
        Err(error) => error,
    }
}

macro_rules! enumerations {
    ($($scope:ident $name:ident($($arg:ident : $ty:ty),*) -> $result:tt, $size:ty
        $(where $valid:expr)?;)*) => {
        $(
            pub(crate) unsafe extern "win64" fn $name(
                object: usize, $($arg: $ty,)* count: *mut $size, items: *mut c_void,
            ) -> $result {
                if object == 0 || count.is_null() $(|| !($valid))? {
                    return <$result as Return>::reject(VK_ERROR_INITIALIZATION_FAILED);
                }
                let ptr = resolve!($scope, object, $name, $result);
                let call: unsafe extern "C" fn(usize, $($ty,)* *mut $size, *mut c_void) -> $result =
                    std::mem::transmute(ptr);
                counted(count, items, |n| call(object, $($arg,)* n, items))
            }
        )*
    };
}

enumerations! {
    Device vkGetPipelineCacheData(cache: u64) -> i32, usize where cache != 0;
    Device vkGetImageSparseMemoryRequirements(image: u64) -> (), u32 where image != 0;
    Device vkGetImageSparseMemoryRequirements2(info: *const c_void) -> (), u32 where !info.is_null();
    // VK_KHR_display enumerations use the standard count / capacity protocol.
    Physical vkGetDisplayModePropertiesKHR(display: u64) -> i32, u32 where display != 0;
    Physical vkGetDisplayPlaneSupportedDisplaysKHR(plane: u32) -> i32, u32;
    Physical vkGetPhysicalDeviceDisplayPropertiesKHR() -> i32, u32;
    Physical vkGetPhysicalDeviceDisplayPlanePropertiesKHR() -> i32, u32;
    Physical vkEnumerateDeviceLayerProperties() -> i32, u32;
    Physical vkGetPhysicalDevicePresentRectanglesKHR(surface: u64) -> i32, u32 where surface != 0;
    Physical vkGetPhysicalDeviceQueueFamilyProperties2() -> (), u32;
    Physical vkGetPhysicalDeviceSparseImageFormatProperties(format: u32, image_type: u32,
        samples: u32, usage: u32, tiling: u32) -> (), u32;
    Physical vkGetPhysicalDeviceSparseImageFormatProperties2(info: *const c_void) -> (), u32
        where !info.is_null();
    Physical vkGetPhysicalDeviceSurfaceFormats2KHR(surface_info: *const c_void) -> i32, u32
        where !surface_info.is_null();
    Physical vkGetPhysicalDeviceToolProperties() -> i32, u32;
}

// VkDescriptorSetAllocateInfo. The driver owns the entire output array and
// must clear all its slots on a pool-allocation failure.
#[repr(C)]
#[derive(Clone, Copy)]
struct DescriptorAllocation {
    s_type: u32,
    next: *const c_void,
    pool: u64,
    set_count: u32,
    layouts: *const u64,
}
const _: () = assert!(std::mem::size_of::<DescriptorAllocation>() == 40);
const _: () = assert!(std::mem::offset_of!(DescriptorAllocation, layouts) == 32);

pub(crate) unsafe extern "win64" fn vkAllocateDescriptorSets(
    device: usize,
    info: *const c_void,
    sets: *mut u64,
) -> i32 {
    if device == 0 || info.is_null() || sets.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let ptr = resolve!(Device, device, vkAllocateDescriptorSets, i32);
    let info = info.cast::<DescriptorAllocation>().read_unaligned();
    if info.s_type != 34 || info.pool == 0 || info.set_count == 0 || info.layouts.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let allocate: unsafe extern "C" fn(usize, *const DescriptorAllocation, *mut u64) -> i32 =
        std::mem::transmute(ptr);
    allocate(device, &info, sets)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn count_only_never_reads_capacity_and_incomplete_returns_the_written_count() {
        let mut guard = [0x55u8; 10];
        let count = unsafe { guard.as_mut_ptr().add(1).cast::<usize>() };
        unsafe {
            assert_eq!(
                counted(count, null_mut(), |n| {
                    assert_eq!(n.read(), 0);
                    n.write(0x1_0000_0100);
                    VK_SUCCESS
                }),
                VK_SUCCESS
            );
            assert_eq!(count.read_unaligned(), 0x1_0000_0100);
            let items = std::ptr::dangling_mut::<c_void>();
            assert_eq!(
                counted(count, items, |n| {
                    assert_eq!(n.read(), 0x1_0000_0100);
                    n.write(0x100);
                    VK_INCOMPLETE
                }),
                VK_INCOMPLETE
            );
            assert_eq!(
                counted(count, items, |n| {
                    n.write(0);
                    VK_ERROR_INITIALIZATION_FAILED
                }),
                VK_ERROR_INITIALIZATION_FAILED
            );
            assert_eq!(count.read_unaligned(), 0x100);
        }
        assert_eq!((guard[0], guard[9]), (0x55, 0x55));
    }

    #[test]
    fn plain_map_requires_the_correct_type_and_no_placement_or_reservation() {
        let mut guard = [0u8; 33];
        let header = unsafe { guard.as_mut_ptr().add(1).cast::<Mapping>() };
        let mut info = Mapping {
            s_type: MEMORY_MAP_INFO,
            next: null(),
            flags: 0,
            memory: 0x8877_6655_4433_2211,
        };
        unsafe {
            header.write_unaligned(info);
            assert_eq!(
                plain_mapping(header.cast(), MEMORY_MAP_INFO)
                    .unwrap()
                    .memory,
                info.memory
            );
            assert_eq!(
                plain_mapping(header.cast(), MEMORY_UNMAP_INFO).err(),
                Some(VK_ERROR_INITIALIZATION_FAILED)
            );
            info.next = std::ptr::dangling();
            header.write_unaligned(info);
            assert_eq!(
                plain_mapping(header.cast(), MEMORY_MAP_INFO).err(),
                Some(VK_ERROR_EXTENSION_NOT_PRESENT)
            );
            info.s_type = MEMORY_UNMAP_INFO;
            info.next = null();
            info.flags = 1;
            header.write_unaligned(info);
            assert_eq!(
                plain_mapping(header.cast(), MEMORY_UNMAP_INFO).err(),
                Some(VK_ERROR_EXTENSION_NOT_PRESENT)
            );
        }
    }

    #[test]
    fn staged_outputs_include_suboptimal_images_but_preserve_sentinels_on_timeout() {
        let mut guard = [0xb5u8; 6];
        unsafe {
            let output = guard.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                staged(output, |out| {
                    out.write(7);
                    VK_SUBOPTIMAL_KHR
                }),
                VK_SUBOPTIMAL_KHR
            );
            assert_eq!(output.read_unaligned(), 7);
            const VK_TIMEOUT: i32 = 2;
            assert_eq!(
                staged(output, |out| {
                    out.write(3);
                    VK_TIMEOUT
                }),
                VK_TIMEOUT
            );
            assert_eq!(output.read_unaligned(), 7);
        }
        assert_eq!((guard[0], guard[5]), (0xb5, 0xb5));
    }

    #[test]
    fn malformed_imports_leave_non_handle_outputs_and_guard_bytes_alone() {
        let mut guard = [0x67u8; 34];
        let output = unsafe { guard.as_mut_ptr().add(1) };
        unsafe {
            assert_eq!(
                vkMapMemory(0, 1, 0, u64::MAX, 0, output.cast()),
                VK_ERROR_INITIALIZATION_FAILED
            );
            assert_eq!(
                vkMapMemory2(1, null(), output.cast()),
                VK_ERROR_INITIALIZATION_FAILED
            );
            assert_eq!(
                vkAcquireNextImage2KHR(1, null(), output.cast()),
                VK_ERROR_INITIALIZATION_FAILED
            );
            assert_eq!(
                vkGetPipelineCacheData(0, 1, output.cast(), null_mut()),
                VK_ERROR_INITIALIZATION_FAILED
            );
            assert_eq!(
                vkAllocateDescriptorSets(1, null(), output.cast()),
                VK_ERROR_INITIALIZATION_FAILED
            );
            assert_eq!(
                vkBindBufferMemory2(1, 4, null()),
                VK_ERROR_INITIALIZATION_FAILED
            );
            assert_eq!(
                vkGetQueryPoolResults(1, 2, 3, 4, 0, output.cast(), 1, 0),
                VK_ERROR_INITIALIZATION_FAILED
            );
            vkGetBufferMemoryRequirements(0, 1, output.cast());
            vkGetPhysicalDeviceFormatProperties(0, 37, output.cast());
            vkGetPhysicalDeviceQueueFamilyProperties2(0, output.cast(), null_mut());
        }
        assert_eq!(guard, [0x67; 34]);
    }
}
