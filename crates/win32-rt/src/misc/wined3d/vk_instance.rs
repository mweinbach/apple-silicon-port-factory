//! Vulkan instance negotiation adapted from Wine 12 libs/vkd3d/libs/vkd3d/
//! device.c (LGPL-2.1-or-later). The guest's loader owns every handle it
//! creates. The default loader is the runtime's Vulkan forwarding layer.
use super::*;
use crate::misc::{d3dcompiler_47::shader_arg, vulkan_1 as vk};
use std::ffi::{CStr, CString};
use std::ptr::{null, null_mut};

#[repr(C)]
#[derive(Default, Clone, Copy)]
pub(super) struct InstanceInfo {
    pub kind: u32,
    pub next: usize,
    pub signal: usize,
    pub create_thread: usize,
    pub join_thread: usize,
    pub wchar: usize,
    pub proc: usize,
    pub names: usize,
    pub count: u32,
}
const _: () = assert!(std::mem::size_of::<InstanceInfo>() == 72);

pub(super) unsafe fn vk_chain(mut next: usize) -> Option<Vec<(u32, usize)>> {
    let mut chain = Vec::new();
    while next != 0 {
        if chain.len() == 64 || chain.iter().any(|&(_, p)| p == next) {
            return None;
        }
        chain.push((read(next)?, next));
        next = read(next.checked_add(8)?)?;
    }
    Some(chain)
}
pub(super) unsafe fn vk_extensions(names: usize, count: u32) -> Option<Vec<CString>> {
    let mut result = Vec::new();
    for name in array::<usize>(names, count, 4096)? {
        let s = shader_arg(name as _, "")?;
        if s.is_empty() || s.len() >= 256 || !s.is_ascii() {
            return None;
        }
        let s = CString::new(s).ok()?;
        if !result.contains(&s) {
            result.push(s);
        }
    }
    Some(result)
}

pub(super) struct Instance {
    handle: usize,
    destroy: Option<usize>,
}
impl Drop for Instance {
    fn drop(&mut self) {
        unsafe {
            if let Some(proc) = self.destroy {
                crate::call_guest8(proc, self.handle as u64, 0, 0, 0, 0, 0, 0, 0);
            } else {
                vk::vkDestroyInstance(self.handle, null());
            }
        }
    }
}

fn vk_status(value: i32) -> Result<(), i32> {
    match value {
        0 => Ok(()),
        -1 | -2 => Err(E_OUTOFMEMORY),
        _ => Err(E_FAIL),
    }
}

unsafe fn loader(proc: usize, instance: usize, name: &CStr) -> Option<usize> {
    let f = crate::call_guest8(
        proc,
        instance as u64,
        name.as_ptr() as u64,
        0,
        0,
        0,
        0,
        0,
        0,
    ) as usize;
    (f > 0xffff).then_some(f)
}

unsafe fn extensions(proc: usize) -> Result<Vec<CString>, i32> {
    let enumerate = if proc != 0 {
        Some(loader(proc, 0, c"vkEnumerateInstanceExtensionProperties").ok_or(E_FAIL)?)
    } else {
        None
    };
    let call = |n: &mut u32, out: *mut vk::VkExtensionProperties| {
        if let Some(f) = enumerate {
            crate::call_guest8(f, 0, n as *mut _ as u64, out as u64, 0, 0, 0, 0, 0) as i32
        } else {
            vk::vkEnumerateInstanceExtensionProperties(null(), n, out)
        }
    };
    for _ in 0..3 {
        let mut count = 0;
        vk_status(call(&mut count, null_mut()))?;
        if count == 0 {
            return Ok(Vec::new());
        }
        if count > 8192 {
            return Err(E_FAIL);
        }
        let mut properties = vec![vk::VkExtensionProperties::zeroed(); count as usize];
        let status = call(&mut count, properties.as_mut_ptr());
        if status == 5 {
            continue;
        } // VK_INCOMPLETE, loader inventory changed.
        vk_status(status)?;
        if count as usize > properties.len() {
            return Err(E_FAIL);
        }
        return properties[..count as usize]
            .iter()
            .map(|p| {
                let bytes = p.extension_name.map(|c| c as u8);
                CStr::from_bytes_until_nul(&bytes)
                    .map(CStr::to_owned)
                    .map_err(|_| E_FAIL)
            })
            .collect();
    }
    Err(E_FAIL)
}

pub(super) unsafe fn new_instance(addr: usize) -> Result<Owned, i32> {
    let info = read::<InstanceInfo>(addr).ok_or(E_INVALIDARG)?;
    if info.kind != 0
        || info.signal == 0
        || !matches!(info.wchar, 2 | 4)
        || (info.create_thread == 0) != (info.join_thread == 0)
        || (info.proc != 0 && !valid(info.proc, 1, false))
    {
        return Err(E_INVALIDARG);
    }
    let mut required = vk_extensions(info.names, info.count).ok_or(E_INVALIDARG)?;
    let mut optional = vec![c"VK_KHR_get_physical_device_properties2".to_owned()];
    let mut app_name = None;
    let mut engine = c"port-factory".to_owned();
    let mut app_version = 0;
    let mut engine_version = 0;
    for (kind, p) in vk_chain(info.next).ok_or(E_INVALIDARG)? {
        match kind {
            3 => {
                if !valid(p, 28, false) {
                    return Err(E_INVALIDARG);
                }
                optional.extend(
                    vk_extensions(
                        read(p + 16).ok_or(E_INVALIDARG)?,
                        read(p + 24).ok_or(E_INVALIDARG)?,
                    )
                    .ok_or(E_INVALIDARG)?,
                );
            }
            5 => {
                if !valid(p, 48, false) {
                    return Err(E_INVALIDARG);
                }
                let name = read::<usize>(p + 16).ok_or(E_INVALIDARG)?;
                let engine_name = read::<usize>(p + 32).ok_or(E_INVALIDARG)?;
                let string = |addr: usize| {
                    CString::new(shader_arg(addr as _, "").ok_or(E_INVALIDARG)?)
                        .map_err(|_| E_INVALIDARG)
                };
                if name != 0 {
                    app_name = Some(string(name)?);
                }
                app_version = read(p + 24).ok_or(E_INVALIDARG)?;
                if engine_name != 0 {
                    engine = string(engine_name)?;
                    engine_version = read(p + 40).ok_or(E_INVALIDARG)?;
                }
            }
            6 if !valid(p, 24, false) => return Err(E_INVALIDARG),
            _ => (),
        }
    }
    let available = extensions(info.proc)?;
    if required.iter().any(|s| !available.contains(s)) {
        return Err(E_FAIL);
    }
    for name in optional {
        if available.contains(&name) && !required.contains(&name) {
            required.push(name);
        }
    }
    let names: Vec<_> = required.iter().map(|s| s.as_ptr()).collect();
    let mut version = 0u32;
    let status = if info.proc == 0 {
        vk::vkEnumerateInstanceVersion(&mut version)
    } else if let Some(f) = loader(info.proc, 0, c"vkEnumerateInstanceVersion") {
        crate::call_guest8(f, &mut version as *mut _ as u64, 0, 0, 0, 0, 0, 0, 0) as i32
    } else {
        -1
    };
    let app = vk::VkApplicationInfo {
        s_type: 0,
        p_next: null(),
        p_application_name: app_name.as_ref().map_or(null(), |s| s.as_ptr()),
        application_version: app_version,
        p_engine_name: engine.as_ptr(),
        engine_version,
        api_version: if status >= 0 && version >= 0x401000 {
            0x401000
        } else {
            0x400000
        },
    };
    let desc = vk::VkInstanceCreateInfo {
        s_type: 1,
        p_next: null(),
        flags: 0,
        p_application_info: &app,
        enabled_layer_count: 0,
        pp_enabled_layer_names: null(),
        enabled_extension_count: names.len() as u32,
        pp_enabled_extension_names: if names.is_empty() {
            null()
        } else {
            names.as_ptr()
        },
    };
    let mut handle = 0usize;
    let destroy = if info.proc == 0 {
        vk_status(vk::vkCreateInstance(&desc, null(), &mut handle))?;
        None
    } else {
        let create = loader(info.proc, 0, c"vkCreateInstance").ok_or(E_FAIL)?;
        vk_status(crate::call_guest8(
            create,
            &desc as *const _ as u64,
            0,
            &mut handle as *mut _ as u64,
            0,
            0,
            0,
            0,
            0,
        ) as i32)?;
        Some(loader(info.proc, handle, c"vkDestroyInstance").ok_or(E_FAIL)?)
    };
    if handle == 0 {
        return Err(E_FAIL);
    }
    Ok(Owned::new(Instance { handle, destroy }))
}

pub unsafe extern "win64" fn vkd3d_create_instance(info: usize, out: usize) -> i32 {
    if !output::<usize>(out) {
        return E_INVALIDARG;
    }
    match new_instance(info) {
        Ok(instance) => {
            write(out, instance.into_key());
            S_OK
        }
        Err(e) => e,
    }
}
// names: vkd3d_instance_incref vkd3d_instance_decref
ref_pair!(Instance, vkd3d_instance_incref, vkd3d_instance_decref);
pub unsafe extern "win64" fn vkd3d_instance_get_vk_instance(instance: usize) -> usize {
    access::<Instance, _>(instance, |i| i.handle).unwrap_or(0)
}
