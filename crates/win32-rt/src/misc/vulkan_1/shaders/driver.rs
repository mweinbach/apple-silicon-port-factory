//! MoltenVK documents the direct envelopes in mvk_private_api.h but does
//! not support them as public Vulkan inputs. Check actual symbol ownership
//! and configuration before use. No C++ object layout crosses this boundary.

use super::{live_instances, unsupported, Failure, VulkanBackend, VK_INCOMPLETE, VK_SUCCESS};
use dxil_metal::vulkan_shader::{driver_bindings, DirectInfo, DriverAbi, ProgramRequest};
use std::ffi::{c_char, c_void, CStr};

pub(super) type SetWorkgroup = unsafe extern "C" fn(u64, u32, u32, u32);

unsafe fn image(ptr: *const c_void) -> Result<usize, Failure> {
    let mut info = std::mem::MaybeUninit::<libc::Dl_info>::uninit();
    if libc::dladdr(ptr, info.as_mut_ptr()) == 0 {
        return Err(unsupported("unknown Vulkan symbol owner"));
    }
    Ok(info.assume_init().dli_fbase as usize)
}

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

unsafe fn version(vk: &VulkanBackend) -> Result<[u32; 3], Failure> {
    let get: unsafe extern "C" fn(*mut c_char, u32, *mut c_char, u32) =
        std::mem::transmute(symbol(vk, c"vkGetVersionStringsMVK")?);
    let mut name = [0u8; 64];
    let mut api = [0u8; 64];
    get(name.as_mut_ptr().cast(), 64, api.as_mut_ptr().cast(), 64);
    let version = CStr::from_bytes_until_nul(&name).map_err(|_| unsupported("MoltenVK version"))?;
    match version.to_bytes() {
        b"1.4.0" => Ok([1, 4, 0]),
        b"1.4.1" => Ok([1, 4, 1]),
        b"1.4.2" => Ok([1, 4, 2]),
        _ => Err(unsupported(format!(
            "unverified MoltenVK version {version:?}"
        ))),
    }
}

const METADATA: &CStr = c"portSetShaderMetadataMVK1";

pub(in crate::misc::vulkan_1) unsafe fn driver_abi(
    vk: &VulkanBackend,
) -> Result<DriverAbi, Failure> {
    let version = version(vk)?;
    let config: unsafe extern "C" fn(usize, *mut c_void, *mut usize) -> i32 =
        std::mem::transmute(symbol(vk, c"vkGetMoltenVKConfigurationMVK")?);
    // Append-only LP64 MVKConfiguration. shaderConversionFlipVertexY is at
    // byte 4 and useMetalArgumentBuffers at byte 144 in the reviewed builds.
    let mut prefix = [0u64; 19];
    let mut size = std::mem::size_of_val(&prefix);
    let status = config(0, prefix.as_mut_ptr().cast(), &mut size);
    if !matches!(status, VK_SUCCESS | VK_INCOMPLETE) || size < 148 {
        return Err(unsupported("unknown MoltenVK shader configuration"));
    }
    let metadata_version = if vk.dlsym_ptr(METADATA).is_some() {
        symbol(vk, METADATA)?;
        if version != [1, 4, 0] {
            return Err(unsupported("unverified MoltenVK metadata build"));
        }
        1
    } else {
        0
    };
    Ok(DriverAbi {
        version,
        metadata_version,
        flip_y: prefix[0] >> 32 != 0,
        argument_buffers: prefix[18] as u32 != 0,
    })
}

// Physical devices pick a binding mode during instance creation. Require
// agreement then and now. Do not infer local settings from a global getter.
pub(in crate::misc::vulkan_1) unsafe fn instance_abi(
    vk: &VulkanBackend,
    local_settings: bool,
) -> Option<DriverAbi> {
    if !super::mode().tracks(super::Object::PipelineLayout) || local_settings {
        return None;
    }
    super::driver_abi(vk).ok()
}

pub(super) unsafe fn direct(
    vk: &VulkanBackend,
    create_module: *const c_void,
    create_pipelines: *const c_void,
    has_sets: bool,
    whole: bool,
) -> Result<(DriverAbi, SetWorkgroup), Failure> {
    let owner = image(vk.get_instance_proc_addr as *const c_void)?;
    if image(create_module)? != owner || image(create_pipelines)? != owner {
        return Err(unsupported("direct MSL through loader/layers"));
    }
    let abi = driver_abi(vk)?;
    if has_sets && abi.argument_buffers && (!whole || abi.metadata_version != 1) {
        return Err(unsupported("Metal argument buffers (direct descriptors require MVK_CONFIG_USE_METAL_ARGUMENT_BUFFERS=0)"));
    }
    if has_sets || (whole && abi.metadata_version != 0) {
        let instances = live_instances().lock().unwrap();
        if instances.is_empty()
            || instances.values().any(|p| match &p.shader_abi {
                None => true,
                Some(saved) if whole => saved != &abi,
                // The legacy path converts its vertex with MoltenVK itself.
                // It only needs confirmation of discrete descriptors.
                Some(saved) => saved.argument_buffers,
            })
        {
            return Err(unsupported(
                "unconfirmed instance binding mode (layer settings or configuration change)",
            ));
        }
    }
    Ok((
        abi,
        std::mem::transmute::<*const c_void, SetWorkgroup>(symbol(vk, c"vkSetWorkgroupSizeMVK")?),
    ))
}

// PFShaderV1 in dxil-metal/tools/moltenvk/metadata-v1.patch. All input is
// copied synchronously by the driver. This is a host-only optional symbol.
#[repr(C)]
struct Metadata {
    words: *const u32,
    count: usize,
    entry: *const c_char,
    bindings: *const [u32; 5],
    binding_count: usize,
    stage: u32,
    attribute_mask: u32,
    sizes_buffer: u32,
    flip_y: u32,
    argument_buffers: u32,
}
const _: () = assert!(std::mem::size_of::<Metadata>() == 64);

pub(super) unsafe fn attach(
    vk: &VulkanBackend,
    module: u64,
    request: &ProgramRequest,
    index: usize,
    info: &DirectInfo,
    entry: &CStr,
) -> Result<i32, Failure> {
    let rows = driver_bindings(request, index, info)?;
    if request.driver.metadata_version == 0 {
        return Ok(VK_SUCCESS);
    }
    let set: unsafe extern "C" fn(u64, *const Metadata) -> i32 =
        std::mem::transmute(symbol(vk, METADATA)?);
    let stage = &request.stages[index];
    let metadata = Metadata {
        words: stage.words.as_ptr(),
        count: stage.words.len(),
        entry: entry.as_ptr(),
        bindings: rows.as_ptr(),
        binding_count: rows.len(),
        stage: stage.stage,
        attribute_mask: info
            .used_attributes
            .iter()
            .fold(0, |mask, &loc| mask | (1u32 << loc)),
        sizes_buffer: info.sizes_buffer.unwrap_or(u32::MAX),
        flip_y: request.driver.flip_y.into(),
        // A layout without sets uses no argument buffers even when globally enabled.
        argument_buffers: (request.driver.argument_buffers && !request.sets.is_empty()).into(),
    };
    Ok(set(module, &metadata))
}
