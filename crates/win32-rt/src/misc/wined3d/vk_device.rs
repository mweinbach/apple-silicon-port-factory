//! Device, resource and command queue contracts from Wine 12
//! libs/vkd3d/include/vkd3d.h and libs/vkd3d/libs/vkd3d/{vkd3d_main,device,
//! resource,command}.c (LGPL-2.1-or-later).
//!
//! A D3D12 object supplied by this runtime owns a native backend. A Vulkan
//! instance, even if provided by the same guest, is independent. Never expose
//! a native pointer as a Vulkan handle or import an image by copying its bytes.
use super::*;
use crate::com::ComPtr;
use crate::d3d12::{
    self,
    com::{self, Class, ComClass, Guid, Obj, DXGI_ERROR_UNSUPPORTED},
    device::Device as D3dDevice,
    fence::Fence,
    queue::CommandQueue,
    resource::Resource as D3dResource,
};
use d3d12_metal::types::ResourceDesc;
use std::ptr::null_mut;
use std::sync::OnceLock;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct DeviceInfo {
    pub kind: u32,
    pub next: usize,
    pub level: u32,
    pub instance: usize,
    pub create: usize,
    pub physical: usize,
    pub names: usize,
    pub count: u32,
    pub parent: usize,
    pub luid: u64,
}
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub(super) struct ImageInfo {
    pub kind: u32,
    pub next: usize,
    pub image: u64,
    pub desc: ResourceDesc,
    pub flags: u32,
    pub state: u32,
}
const _: () = assert!(std::mem::size_of::<DeviceInfo>() == 80);
const _: () = assert!(std::mem::size_of::<ImageInfo>() == 88);

// Only dispatch to the native object model after checking an accessible,
// naturally aligned COM object and matching the class's own vtable.
unsafe fn native<T: ComClass>(ptr: usize) -> Option<*mut Obj<T>> {
    if ptr % std::mem::align_of::<Obj<T>>() != 0
        || !valid(ptr, std::mem::size_of::<Obj<T>>(), false)
    {
        return None;
    }
    Obj::<T>::from_iface(ptr as _)
}

// Attach ownership to the device's lifetime. The D3D12 provider returns a
// singleton, so a second creation must not replace a live parent/instance.
const LINK_KEY: Guid = com::guid("a8349c17-5594-4c4b-a825-cfba63efdc85");
struct Link {
    instance: Owned,
    parent: Option<ComPtr>,
}
impl Link {
    fn identity(&self) -> (usize, usize) {
        (
            self.instance.key(),
            self.parent.as_ref().map_or(0, ComPtr::as_usize),
        )
    }
}
impl ComClass for Link {
    const TRACE_RELEASE: bool = false;
    fn class() -> &'static Class {
        static CLASS: OnceLock<Class> = OnceLock::new();
        com::class_once(&CLASS, || Class {
            name: "Vkd3dDeviceOwner",
            vtbl: com::build_vtable("Vkd3dDeviceOwner", &com::iunknown_slots::<Self>()),
            iids: &[],
        })
    }
}

unsafe fn identity(private: &crate::com::PrivateData) -> Result<(usize, usize), i32> {
    let mut value = 0usize;
    let mut bytes = 8u32;
    let hr = private.get_private_data(&LINK_KEY, &mut bytes, (&mut value as *mut usize).cast());
    if hr != S_OK {
        return Err(hr);
    }
    if bytes != 8 {
        return Err(E_FAIL);
    }
    let link = native::<Link>(value).ok_or(E_FAIL)?;
    let identity = Obj::get(link).identity();
    Obj::release(link);
    Ok(identity)
}
unsafe fn attach(device: *mut Obj<D3dDevice>, owner: Link) -> i32 {
    let mut private = (*device).private.lock().unwrap();
    match identity(&private) {
        Ok(old) if old == owner.identity() => S_OK,
        Ok(_) => DXGI_ERROR_UNSUPPORTED,
        Err(com::DXGI_ERROR_NOT_FOUND) => {
            let ptr = Obj::new(owner);
            let hr = private.set_private_data_interface(&LINK_KEY, ptr.cast());
            drop(private);
            Obj::release(ptr);
            hr
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn vkd3d_create_device(info: usize, iid: usize, out: usize) -> i32 {
    let Some(d) = read::<DeviceInfo>(info) else {
        return E_INVALIDARG;
    };
    if d.kind != 1
        || (d.instance == 0) == (d.create == 0)
        || !matches!(d.level, 0xb000 | 0xb100 | 0xc000 | 0xc100 | 0xc200)
        || (out != 0 && (!output::<usize>(out) || read::<Guid>(iid).is_none()))
    {
        return E_INVALIDARG;
    }
    if d.parent != 0 {
        let Some(vtbl) = read::<usize>(d.parent).and_then(|v| read::<[usize; 3]>(v)) else {
            return E_INVALIDARG;
        };
        if vtbl[1..].iter().any(|&f| f < 0x10000) {
            return E_INVALIDARG;
        }
    }
    let Some(chain) = vk_chain(d.next) else {
        return E_INVALIDARG;
    };
    for (_, p) in chain.into_iter().filter(|(k, _)| *k == 4) {
        if !valid(p, 28, false) {
            return E_INVALIDARG;
        }
        let Some((names, count)) = read::<usize>(p + 16).zip(read::<u32>(p + 24)) else {
            return E_INVALIDARG;
        };
        if vk_extensions(names, count).is_none() {
            return E_INVALIDARG;
        }
    }
    let Some(required) = vk_extensions(d.names, d.count) else {
        return E_INVALIDARG;
    };
    let instance = if d.instance != 0 {
        let Some(instance) = Owned::acquire::<Instance>(d.instance) else {
            return E_INVALIDARG;
        };
        instance
    } else {
        let Ok(instance) = new_instance(d.create) else {
            return E_FAIL;
        };
        instance
    };
    if !required.is_empty()
        || d.physical != 0
        || (d.luid != 0 && d.luid != crate::dxgi::adapter::adapter_luid())
    {
        return DXGI_ERROR_UNSUPPORTED;
    }
    let iid = read::<Guid>(iid).unwrap_or(d3d12::vtables::IID_ID3D12Device);
    let mut ptr = null_mut();
    let hr = d3d12::D3D12CreateDevice(
        null_mut(),
        d.level,
        &iid,
        if out == 0 { null_mut() } else { &mut ptr },
    );
    if out == 0 || hr != S_OK {
        if hr == crate::types::E_NOINTERFACE {
            write(out, 0usize);
        }
        return hr;
    }
    let Some(device) = native::<D3dDevice>(ptr as usize) else {
        if !ptr.is_null() {
            com::com_release(ptr);
        }
        return E_FAIL;
    };
    let hr = attach(
        device,
        Link {
            instance,
            parent: ComPtr::retain(d.parent as _),
        },
    );
    if hr != S_OK {
        Obj::release(device);
        return hr;
    }
    write(out, ptr as usize);
    S_OK
}
unsafe fn owner(device: usize) -> Option<(usize, usize)> {
    let ptr = native::<D3dDevice>(device)?;
    identity(&(*ptr).private.lock().unwrap()).ok()
}

pub unsafe extern "win64" fn vkd3d_get_device_parent(device: usize) -> usize {
    owner(device).map_or(0, |(_, parent)| parent)
}
pub unsafe extern "win64" fn vkd3d_instance_from_device(device: usize) -> usize {
    owner(device).map_or(0, |(instance, _)| instance)
}

// The native provider has no VkDevice or VkPhysicalDevice. There is no
// legal fallback to the first physical device of an unrelated VkInstance.
pub unsafe extern "win64" fn vkd3d_get_vk_device(device: usize) -> usize {
    if owner(device).is_some() {
        log::debug!("native D3D12 device has no Vulkan logical device");
    }
    0
}
pub unsafe extern "win64" fn vkd3d_get_vk_physical_device(device: usize) -> usize {
    if owner(device).is_some() {
        log::debug!("native D3D12 device has no Vulkan physical device");
    }
    0
}
pub unsafe extern "win64" fn vkd3d_create_image_resource(
    device: usize,
    info: usize,
    out: usize,
) -> i32 {
    let Some(image) = read::<ImageInfo>(info) else {
        return E_INVALIDARG;
    };
    let d = image.desc;
    if image.kind != 2
        || !output::<usize>(out)
        || image.image == 0
        || image.flags & !3 != 0
        || !matches!(d.Dimension, 2..=4)
        || d.Width == 0
        || d.Height == 0
        || d.DepthOrArraySize == 0
        || (d.Dimension == 2 && d.Height != 1)
        || !d.SampleCount.is_power_of_two()
        || (d.SampleCount > 1 && (d.Dimension != 3 || d.MipLevels > 1))
        || d.Format == 0
    {
        return E_INVALIDARG;
    }
    let Some(device) = native::<D3dDevice>(device) else {
        return E_INVALIDARG;
    };
    if Obj::get(device).removal_diagnostic().is_some() {
        return com::DXGI_ERROR_DEVICE_REMOVED;
    }
    // No Vulkan image can be bound to a native ID3D12Resource on this
    // backend. In particular a committed resource would not alias the image.
    DXGI_ERROR_UNSUPPORTED
}

// A native COM pin keeps both its guest wrapper and resource storage live.
// Unlike a raw Arc clone it also prevents final_release / retire_native_access.
pub unsafe extern "win64" fn vkd3d_resource_incref(resource: usize) -> u32 {
    native::<D3dResource>(resource).map_or(0, |p| Obj::add_ref(p))
}
pub unsafe extern "win64" fn vkd3d_resource_decref(resource: usize) -> u32 {
    native::<D3dResource>(resource).map_or(0, |p| Obj::release(p))
}

const VK_QUEUE_FAMILY_IGNORED: u32 = u32::MAX;
pub unsafe extern "win64" fn vkd3d_get_vk_queue_family_index(queue: usize) -> u32 {
    if native::<CommandQueue>(queue).is_some() {
        log::debug!("native D3D12 queue has no Vulkan family");
    }
    VK_QUEUE_FAMILY_IGNORED
}
pub unsafe extern "win64" fn vkd3d_acquire_vk_queue(queue: usize) -> usize {
    if native::<CommandQueue>(queue).is_some() {
        log::warn!("cannot acquire a Vulkan queue from a native D3D12 queue");
    }
    0
}
pub unsafe extern "win64" fn vkd3d_release_vk_queue(queue: usize) {
    if native::<CommandQueue>(queue).is_some() {
        // An unsuccessful acquisition takes no queue lock.
        log::warn!("Vulkan queue release without a matching acquisition");
    }
}

pub unsafe extern "win64" fn vkd3d_queue_signal_on_cpu(
    queue: usize,
    fence: usize,
    value: u64,
) -> i32 {
    let Some(q) = native::<CommandQueue>(queue) else {
        return E_INVALIDARG;
    };
    let Some(f) = native::<Fence>(fence) else {
        return E_INVALIDARG;
    };
    // Publish all preceding submissions, including coalesced work. The CPU
    // signal must not wait for GPU completion. Calling ID3D12Fence::Signal
    // also preserves removal handling and event registration semantics.
    d3d12::cs::flush();
    Obj::get(q).q.flush_timeline();
    let signal = (*f).vtbl.add(10).read_unaligned();
    crate::call_guest8(signal, fence as u64, value, 0, 0, 0, 0, 0, 0) as i32
}
