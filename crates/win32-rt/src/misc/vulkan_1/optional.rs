//! Additional public names marked stub in Wine 12. The Khronos reference pages
//! for VK_KHR_display, VK_KHR_display_swapchain and VKSC_VERSION_1_0 supply
//! the ABI. These are optional driver forwards. There is no emulated display,
//! fault log or command-pool byte accounting on a standard Vulkan device.

use super::{
    dispatch::Scope, remember_swapchain, sanitize_allocator, sync_surface_layer,
    vkEnumerateInstanceVersion, VkSwapchainCreateInfoKHR, VK_ERROR_INCOMPATIBLE_DRIVER,
    VK_ERROR_INITIALIZATION_FAILED, VK_INCOMPLETE, VK_SUCCESS,
};
use std::ffi::c_void;

pub(crate) unsafe extern "win64" fn vkCreateDisplayModeKHR(
    physical: usize,
    display: u64,
    info: *const c_void,
    allocator: *const c_void,
    mode: *mut u64,
) -> i32 {
    if display == 0 || info.is_null() || mode.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let ptr = match Scope::Physical.resolve(physical, c"vkCreateDisplayModeKHR") {
        Ok(ptr) => ptr,
        Err(error) => return error,
    };
    if info.cast::<u32>().read_unaligned() != 1_000_002_000 {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let create: unsafe extern "C" fn(usize, u64, *const c_void, *const c_void, *mut u64) -> i32 =
        std::mem::transmute(ptr);
    let mut out = 0;
    let status = create(
        physical,
        display,
        info,
        sanitize_allocator(allocator),
        &mut out,
    );
    if status == VK_SUCCESS {
        mode.write_unaligned(out);
    }
    status
}

pub(crate) unsafe extern "win64" fn vkCreateDisplayPlaneSurfaceKHR(
    instance: usize,
    info: *const c_void,
    allocator: *const c_void,
    surface: *mut u64,
) -> i32 {
    if info.is_null() || surface.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let ptr = match Scope::Instance.resolve(instance, c"vkCreateDisplayPlaneSurfaceKHR") {
        Ok(ptr) => ptr,
        Err(error) => return error,
    };
    if info.cast::<u32>().read_unaligned() != 1_000_002_001 {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let create: unsafe extern "C" fn(usize, *const c_void, *const c_void, *mut u64) -> i32 =
        std::mem::transmute(ptr);
    let mut out = 0;
    let status = create(instance, info, sanitize_allocator(allocator), &mut out);
    if status == VK_SUCCESS {
        // A display plane has no HWND or CAMetalLayer. vkDestroySurfaceKHR
        // already accepts a real native surface without an associated window.
        surface.write_unaligned(out);
    }
    status
}

pub(crate) unsafe extern "win64" fn vkCreateSharedSwapchainsKHR(
    device: usize,
    count: u32,
    create_infos: *const c_void,
    allocator: *const c_void,
    swapchains: *mut u64,
) -> i32 {
    if count == 0 || create_infos.is_null() || swapchains.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    let ptr = match Scope::Device.resolve(device, c"vkCreateSharedSwapchainsKHR") {
        Ok(ptr) => ptr,
        Err(error) => return error,
    };
    let infos = create_infos.cast::<VkSwapchainCreateInfoKHR>();
    for i in 0..count as usize {
        let info = infos.add(i).read_unaligned();
        if info.s_type != 1_000_001_000 || info.surface == 0 {
            return VK_ERROR_INITIALIZATION_FAILED;
        }
        sync_surface_layer(info.surface);
    }
    // One native operation owns image sharing, compatibility checks and
    // rollback. Never build a collection of independent swapchains here.
    let create: unsafe extern "C" fn(
        usize,
        u32,
        *const VkSwapchainCreateInfoKHR,
        *const c_void,
        *mut u64,
    ) -> i32 = std::mem::transmute(ptr);
    let status = create(
        device,
        count,
        infos,
        sanitize_allocator(allocator),
        swapchains,
    );
    if status == VK_SUCCESS {
        for i in 0..count as usize {
            let handle = swapchains.add(i).read_unaligned();
            if handle != 0 {
                remember_swapchain(device, handle, &infos.add(i).read_unaligned());
            }
        }
    }
    status
}

// VK_MAKE_API_VERSION puts the variant in bits 31..29. VKSC_API_VARIANT is 1.
// Ordinary Vulkan's VK_EXT_device_fault has a different data contract.
fn is_sc_version(version: u32) -> bool {
    version >> 29 == 1 && (version >> 22) & 0x7f >= 1
}

unsafe fn sc_driver() -> bool {
    let mut version = 0;
    vkEnumerateInstanceVersion(&mut version) == VK_SUCCESS && is_sc_version(version)
}

pub(super) unsafe fn unavailable_variant(name: &str) -> bool {
    matches!(name, "vkGetFaultData" | "vkGetCommandPoolMemoryConsumption") && !sc_driver()
}

pub(crate) unsafe extern "win64" fn vkGetCommandPoolMemoryConsumption(
    device: usize,
    pool: u64,
    command_buffer: usize,
    consumption: *mut c_void,
) {
    if device == 0 || pool == 0 || consumption.is_null() {
        return;
    }
    if !sc_driver() {
        log::warn!(target: "vulkan", "vkGetCommandPoolMemoryConsumption requires Vulkan SC");
        return;
    }
    let Ok(ptr) = Scope::Device.resolve(device, c"vkGetCommandPoolMemoryConsumption") else {
        return;
    };
    let query: unsafe extern "C" fn(usize, u64, usize, *mut c_void) = std::mem::transmute(ptr);
    // A null command_buffer requests pool-only accounting.
    query(device, pool, command_buffer, consumption);
}

pub(crate) unsafe extern "win64" fn vkGetFaultData(
    device: usize,
    behavior: u32,
    unrecorded: *mut u32,
    count: *mut u32,
    faults: *mut c_void,
) -> i32 {
    // VK_FAULT_QUERY_BEHAVIOR_GET_AND_CLEAR_ALL_FAULTS is the sole SC 1.0 behavior.
    if device == 0 || behavior != 0 || unrecorded.is_null() || count.is_null() {
        return VK_ERROR_INITIALIZATION_FAILED;
    }
    if !sc_driver() {
        return VK_ERROR_INCOMPATIBLE_DRIVER;
    }
    let ptr = match Scope::Device.resolve(device, c"vkGetFaultData") {
        Ok(ptr) => ptr,
        Err(error) => return error,
    };
    let query: unsafe extern "C" fn(usize, u32, *mut u32, *mut u32, *mut c_void) -> i32 =
        std::mem::transmute(ptr);
    let mut written = if faults.is_null() {
        0
    } else {
        count.read_unaligned()
    };
    let mut missed = 0;
    let status = query(device, behavior, &mut missed, &mut written, faults);
    if matches!(status, VK_SUCCESS | VK_INCOMPLETE) {
        unrecorded.write_unaligned(missed);
        count.write_unaligned(written);
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn sc_commands_reject_standard_vulkan_and_unknown_variants() {
        assert!(is_sc_version((1 << 29) | (1 << 22)));
        assert!(!is_sc_version(1 << 29));
        assert!(!is_sc_version((1 << 22) | (4 << 12)));
        assert!(!is_sc_version((2 << 29) | (1 << 22)));
    }

    #[test]
    fn optional_rejections_do_not_invent_handles_or_fault_counts() {
        let mut handle = 0xfa57_0000_0000_1234u64;
        let mut missed = u32::MAX;
        let mut count = 0x00dd_1234;
        unsafe {
            assert_eq!(
                vkCreateDisplayModeKHR(0, 0, null(), null(), &mut handle),
                VK_ERROR_INITIALIZATION_FAILED
            );
            assert_eq!(
                vkCreateDisplayPlaneSurfaceKHR(0, null(), null(), &mut handle),
                VK_ERROR_INITIALIZATION_FAILED
            );
            assert_eq!(
                vkCreateSharedSwapchainsKHR(1, 0, null(), null(), &mut handle),
                VK_ERROR_INITIALIZATION_FAILED
            );
            assert_eq!(
                vkGetFaultData(1, 1, &mut missed, &mut count, null_mut()),
                VK_ERROR_INITIALIZATION_FAILED
            );
            vkGetCommandPoolMemoryConsumption(0, 0, 0, std::ptr::addr_of_mut!(handle).cast());
        }
        assert_eq!(handle, 0xfa57_0000_0000_1234);
        assert_eq!(missed, u32::MAX);
        assert_eq!(count, 0x00dd_1234);
    }
}
