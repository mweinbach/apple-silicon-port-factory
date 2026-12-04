//! The MoltenVK direct-source envelope is documented in mvk_private_api.h
//! but explicitly unsupported upstream. Never send it through a loader/layer,
//! or infer ABI support just because a library has "MoltenVK" in its name.

use super::{live_instances, unsupported, Failure, VulkanBackend, VK_INCOMPLETE, VK_SUCCESS};
use std::ffi::{c_char, c_void, CStr};

pub(super) type SetWorkgroup = unsafe extern "C" fn(u64, u32, u32, u32);

unsafe fn image(ptr: *const c_void) -> Result<usize, Failure> {
    let mut info = std::mem::MaybeUninit::<libc::Dl_info>::uninit();
    if libc::dladdr(ptr, info.as_mut_ptr()) == 0 {
        return Err(unsupported("unknown Vulkan symbol owner"));
    }
    Ok(info.assume_init().dli_fbase as usize)
}

// Check the library before calling even a configuration helper. A Vulkan
// loader can expose similarly named symbols without accepting direct MSL.
unsafe fn symbol(vk: &VulkanBackend, name: &CStr) -> Result<*const c_void, Failure> {
    let ptr = vk
        .dlsym_ptr(name)
        .ok_or_else(|| unsupported(format!("direct MoltenVK requires {name:?}")))?;
    if image(ptr)? != image(vk.get_instance_proc_addr as *const c_void)? {
        return Err(unsupported(
            "MoltenVK helpers must belong to the active driver",
        ));
    }
    Ok(ptr)
}

unsafe fn check_version(vk: &VulkanBackend) -> Result<(), Failure> {
    let version: unsafe extern "C" fn(*mut c_char, u32, *mut c_char, u32) =
        std::mem::transmute(symbol(vk, c"vkGetVersionStringsMVK")?);
    let mut name = [0u8; 64];
    let mut api = [0u8; 64];
    version(name.as_mut_ptr().cast(), 64, api.as_mut_ptr().cast(), 64);
    let version = CStr::from_bytes_until_nul(&name).map_err(|_| unsupported("MoltenVK version"))?;
    if !matches!(version.to_bytes(), b"1.4.0" | b"1.4.1" | b"1.4.2") {
        return Err(unsupported(format!(
            "unverified MoltenVK version {version:?}"
        )));
    }
    Ok(())
}

unsafe fn discrete(vk: &VulkanBackend) -> Result<(), Failure> {
    let config: unsafe extern "C" fn(usize, *mut c_void, *mut usize) -> i32 =
        std::mem::transmute(symbol(vk, c"vkGetMoltenVKConfigurationMVK")?);
    // Append-only LP64 MVKConfiguration prefix through VkBool32
    // useMetalArgumentBuffers, offset 144 in the reviewed versions.
    let mut prefix = [0u64; 19];
    let mut size = std::mem::size_of_val(&prefix);
    let status = config(0, prefix.as_mut_ptr().cast(), &mut size);
    if !matches!(status, VK_SUCCESS | VK_INCOMPLETE) || size < 148 {
        return Err(unsupported("unknown MoltenVK descriptor binding mode"));
    }
    if prefix[18] as u32 != 0 {
        return Err(unsupported("Metal argument buffers (direct descriptors require MVK_CONFIG_USE_METAL_ARGUMENT_BUFFERS=0)"));
    }
    Ok(())
}

// Physical devices pick a binding mode during instance creation. The getter
// exposes only mutable global settings. Require agreement then and now, and
// decline if any live instance could have overridden them with layer settings.
pub(crate) unsafe fn discrete_instance(vk: &VulkanBackend, local_settings: bool) -> bool {
    super::mode().tracks(super::Object::PipelineLayout)
        && !local_settings
        && check_version(vk).is_ok()
        && discrete(vk).is_ok()
}

pub(super) unsafe fn direct(
    vk: &VulkanBackend,
    create_module: *const c_void,
    create_pipelines: *const c_void,
    has_sets: bool,
) -> Result<SetWorkgroup, Failure> {
    let owner = image(vk.get_instance_proc_addr as *const c_void)?;
    if image(create_module)? != owner || image(create_pipelines)? != owner {
        return Err(unsupported("direct MSL through loader/layers"));
    }
    check_version(vk)?;
    if has_sets {
        discrete(vk)?;
        let instances = live_instances().lock().unwrap();
        if instances.is_empty() || instances.values().any(|p| !p.discrete_descriptors) {
            return Err(unsupported(
                "unconfirmed instance binding mode (layer settings or configuration change)",
            ));
        }
    }
    Ok(std::mem::transmute::<*const c_void, SetWorkgroup>(symbol(
        vk,
        c"vkSetWorkgroupSizeMVK",
    )?))
}
