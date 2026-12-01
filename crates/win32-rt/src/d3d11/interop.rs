//! WinRT ↔ Direct3D 11 DXGI interop (`d3d11.dll!CreateDirect3D11DeviceFromDXGIDevice`).
//!
//! Implements the documented `Windows.Graphics.DirectX.Direct3D11.IDirect3DDevice`
//! COM/WinRT wrapper returned by `CreateDirect3D11DeviceFromDXGIDevice`:
//! - Primary vtable (offset 0): `IUnknown` (0..2), `IInspectable` (3..5), `IDirect3DDevice::Trim` (6).
//! - Tear-off `IClosable`: `IUnknown` (0..2), `IInspectable` (3..5), `IClosable::Close` (6).
//! - Tear-off `IDirect3DDxgiInterfaceAccess`: `IUnknown` (0..2), `GetInterface` (3).
//! - Marker interface `IAgileObject`.

use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

use crate::com::{
    com_call_qi, com_call_release, com_call_slot, guid, read_guid, register_vtable,
    warn_qi_failed_once, write_null_out, Guid, IID_IInspectable, IID_IUnknown,
};
use crate::misc::ole32::{CoTaskMemAlloc, WindowsCreateString};
use crate::types::{E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};

use super::types::{IID_IDXGIDevice, IID_IDXGIDevice3};

/// `Windows.Graphics.DirectX.Direct3D11.IDirect3DDevice` IID.
pub const IID_IDirect3DDevice: Guid = guid("a37624ab-8d5f-4650-9d3e-9eae3d9bc670");
/// `Windows.Foundation.IClosable` IID.
pub const IID_IClosable: Guid = guid("30d5a829-7fa4-4026-83bb-d75bae4ea99e");
/// `Windows::Graphics::DirectX::Direct3D11::IDirect3DDxgiInterfaceAccess` IID.
pub const IID_IDirect3DDxgiInterfaceAccess: Guid = guid("a9b3d012-3df2-4ee3-b8d1-8695f457d3c1");
/// `IAgileObject` marker interface IID.
pub const IID_IAgileObject: Guid = guid("94ea2b94-e9cc-49e0-c0ff-ee64ca8f5b90");

/// WinRT `RO_E_CLOSED` ("The object has been closed.").
pub const RO_E_CLOSED: HRESULT = 0x8000_0013u32 as HRESULT;

const RUNTIME_CLASS_NAME: &str = "Windows.Graphics.DirectX.Direct3D11.IDirect3DDevice";

/// Owns one COM reference to the wrapped `IDXGIDevice*`, releasing it on drop outside any mutex.
struct DxgiDeviceHandle(usize);

impl Drop for DxgiDeviceHandle {
    fn drop(&mut self) {
        if self.0 != 0 {
            let p = std::mem::replace(&mut self.0, 0);
            unsafe { com_call_release(p as *mut c_void) };
        }
    }
}

#[repr(C)]
struct Direct3D11InteropDevice {
    vtbl_device: *const usize,
    vtbl_closable: *const usize,
    vtbl_dxgi_access: *const usize,
    refs: AtomicU32,
    dxgi_device: Mutex<Option<Arc<DxgiDeviceHandle>>>,
}

const OFFSET_CLOSABLE: usize = std::mem::offset_of!(Direct3D11InteropDevice, vtbl_closable);
const OFFSET_DXGI_ACCESS: usize = std::mem::offset_of!(Direct3D11InteropDevice, vtbl_dxgi_access);

#[inline]
unsafe fn obj_from_offset<'a>(this: usize, offset: usize) -> Option<&'a Direct3D11InteropDevice> {
    if this < offset || this == 0 {
        None
    } else {
        Some(&*((this - offset) as *const Direct3D11InteropDevice))
    }
}

/// Atomically increment `obj.refs` only while `refs > 0` so reentrant callbacks during final
/// wrapper teardown (e.g. from wrapped `IDXGIDevice::Release`) can never resurrect `0 -> 1`.
#[inline]
fn try_add_ref_obj(obj: &Direct3D11InteropDevice) -> Option<u32> {
    let mut cur = obj.refs.load(Ordering::Acquire);
    loop {
        if cur == 0 {
            return None;
        }
        let next = cur.checked_add(1)?;
        match obj
            .refs
            .compare_exchange_weak(cur, next, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => return Some(next),
            Err(actual) => cur = actual,
        }
    }
}

/// Method-lifetime COM self-reference pin that rejects entry once teardown has started
/// (`refs == 0` -> `RO_E_CLOSED`) and keeps the wrapper alive across outbound guest COM calls.
struct InteropPin(*mut Direct3D11InteropDevice);

impl InteropPin {
    #[inline]
    unsafe fn acquire(this: usize, offset: usize) -> Result<Self, HRESULT> {
        let Some(obj) = obj_from_offset(this, offset) else {
            return Err(E_INVALIDARG);
        };
        if try_add_ref_obj(obj).is_some() {
            Ok(Self(obj as *const Direct3D11InteropDevice as *mut Direct3D11InteropDevice))
        } else {
            Err(RO_E_CLOSED)
        }
    }

    #[inline]
    fn obj(&self) -> &Direct3D11InteropDevice {
        unsafe { &*self.0 }
    }
}

impl Drop for InteropPin {
    fn drop(&mut self) {
        unsafe {
            let _ = release_inner(self.0);
        }
    }
}

unsafe fn qi_inner(
    obj: &Direct3D11InteropDevice,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    let base = obj as *const Direct3D11InteropDevice as usize;
    let target_ptr = if iid == IID_IUnknown
        || iid == IID_IInspectable
        || iid == IID_IDirect3DDevice
        || iid == IID_IAgileObject
    {
        Some(base as *mut c_void)
    } else if iid == IID_IClosable {
        Some((base + OFFSET_CLOSABLE) as *mut c_void)
    } else if iid == IID_IDirect3DDxgiInterfaceAccess {
        Some((base + OFFSET_DXGI_ACCESS) as *mut c_void)
    } else {
        None
    };
    let Some(ptr) = target_ptr else {
        warn_qi_failed_once("Direct3D11InteropDevice", &iid);
        return E_NOINTERFACE;
    };
    if try_add_ref_obj(obj).is_none() {
        return RO_E_CLOSED;
    }
    std::ptr::write_unaligned(ppv, ptr);
    S_OK
}

unsafe fn release_inner(base: *mut Direct3D11InteropDevice) -> u32 {
    if base.is_null() {
        return 0;
    }
    let obj = &*base;
    let mut cur = obj.refs.load(Ordering::Acquire);
    loop {
        if cur == 0 {
            return 0;
        }
        match obj
            .refs
            .compare_exchange_weak(cur, cur - 1, Ordering::AcqRel, Ordering::Acquire)
        {
            Ok(_) => {
                if cur == 1 {
                    std::sync::atomic::fence(Ordering::Acquire);
                    // Detach the wrapped `IDXGIDevice` and release it BEFORE freeing `boxed`,
                    // while `refs == 0` stays readable in live memory so any reentrant guest
                    // call from `IDXGIDevice::Release` is cleanly rejected without touching
                    // `dxgi_device` or resurrecting the allocation.
                    let mut boxed = Box::from_raw(base);
                    let prev = boxed
                        .dxgi_device
                        .get_mut()
                        .unwrap_or_else(|e| e.into_inner())
                        .take();
                    drop(prev);
                    drop(boxed);
                    return 0;
                }
                return cur - 1;
            }
            Err(actual) => cur = actual,
        }
    }
}

unsafe fn inspectable_get_iids(iid_count: *mut u32, iids: *mut *mut Guid) -> HRESULT {
    if iid_count.is_null() || iids.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(iid_count, 0);
    std::ptr::write_unaligned(iids, std::ptr::null_mut());
    let list = [IID_IDirect3DDevice, IID_IClosable];
    let byte_len = list.len() * std::mem::size_of::<Guid>();
    let mem = CoTaskMemAlloc(byte_len) as *mut Guid;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    for (i, g) in list.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(i), *g);
    }
    std::ptr::write_unaligned(iid_count, list.len() as u32);
    std::ptr::write_unaligned(iids, mem);
    S_OK
}

unsafe fn inspectable_get_runtime_class_name(class_name: *mut usize) -> HRESULT {
    if class_name.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(class_name, 0);
    let units: Vec<u16> = RUNTIME_CLASS_NAME.encode_utf16().collect();
    let mut hstr: usize = 0;
    let hr = WindowsCreateString(units.as_ptr(), units.len() as u32, &mut hstr);
    if hr < 0 {
        return hr;
    }
    std::ptr::write_unaligned(class_name, hstr);
    S_OK
}

unsafe fn inspectable_get_trust_level(trust_level: *mut i32) -> HRESULT {
    if trust_level.is_null() {
        return E_POINTER;
    }
    // BaseTrust = 0
    std::ptr::write_unaligned(trust_level, 0);
    S_OK
}

// Primary vtable: IUnknown (0..2) + IInspectable (3..5) + IDirect3DDevice::Trim (6)

unsafe extern "win64" fn dev_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = obj_from_offset(this, 0) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn dev_add_ref(this: usize) -> u32 {
    let Some(obj) = obj_from_offset(this, 0) else {
        return 0;
    };
    try_add_ref_obj(obj).unwrap_or(0)
}

unsafe extern "win64" fn dev_release(this: usize) -> u32 {
    release_inner(this as *mut Direct3D11InteropDevice)
}

unsafe extern "win64" fn dev_get_iids(
    this: usize,
    iid_count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    let _pin = match InteropPin::acquire(this, 0) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    inspectable_get_iids(iid_count, iids)
}

unsafe extern "win64" fn dev_get_runtime_class_name(this: usize, class_name: *mut usize) -> HRESULT {
    let _pin = match InteropPin::acquire(this, 0) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    inspectable_get_runtime_class_name(class_name)
}

unsafe extern "win64" fn dev_get_trust_level(this: usize, trust_level: *mut i32) -> HRESULT {
    let _pin = match InteropPin::acquire(this, 0) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    inspectable_get_trust_level(trust_level)
}

unsafe extern "win64" fn dev_trim(this: usize) -> HRESULT {
    let pin = match InteropPin::acquire(this, 0) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let obj = pin.obj();
    let handle = {
        let guard = obj.dxgi_device.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some(h) => Arc::clone(h),
            None => return RO_E_CLOSED,
        }
    };
    // Forward to IDXGIDevice3::Trim (vtable slot 17) outside the mutex when supported.
    let mut dev3: *mut c_void = std::ptr::null_mut();
    if com_call_qi(handle.0 as *mut c_void, &IID_IDXGIDevice3, &mut dev3) >= 0 && !dev3.is_null() {
        let _ = com_call_slot(dev3, 17, 0, 0, 0);
        com_call_release(dev3);
    }
    drop(handle);
    S_OK
}

// Tear-off IClosable vtable: IUnknown (0..2) + IInspectable (3..5) + IClosable::Close (6)

unsafe extern "win64" fn closable_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = obj_from_offset(this, OFFSET_CLOSABLE) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn closable_add_ref(this: usize) -> u32 {
    let Some(obj) = obj_from_offset(this, OFFSET_CLOSABLE) else {
        return 0;
    };
    try_add_ref_obj(obj).unwrap_or(0)
}

unsafe extern "win64" fn closable_release(this: usize) -> u32 {
    if this < OFFSET_CLOSABLE {
        return 0;
    }
    release_inner((this - OFFSET_CLOSABLE) as *mut Direct3D11InteropDevice)
}

unsafe extern "win64" fn closable_get_iids(
    this: usize,
    iid_count: *mut u32,
    iids: *mut *mut Guid,
) -> HRESULT {
    let _pin = match InteropPin::acquire(this, OFFSET_CLOSABLE) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    inspectable_get_iids(iid_count, iids)
}

unsafe extern "win64" fn closable_get_runtime_class_name(
    this: usize,
    class_name: *mut usize,
) -> HRESULT {
    let _pin = match InteropPin::acquire(this, OFFSET_CLOSABLE) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    inspectable_get_runtime_class_name(class_name)
}

unsafe extern "win64" fn closable_get_trust_level(this: usize, trust_level: *mut i32) -> HRESULT {
    let _pin = match InteropPin::acquire(this, OFFSET_CLOSABLE) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    inspectable_get_trust_level(trust_level)
}

unsafe extern "win64" fn closable_close(this: usize) -> HRESULT {
    let pin = match InteropPin::acquire(this, OFFSET_CLOSABLE) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let obj = pin.obj();
    let prev = {
        let mut guard = obj.dxgi_device.lock().unwrap_or_else(|e| e.into_inner());
        guard.take()
    };
    // Drops outside the mutex so guest `IDXGIDevice::Release` never runs while locked.
    drop(prev);
    S_OK
}

// Tear-off IDirect3DDxgiInterfaceAccess vtable: IUnknown (0..2) + GetInterface (3)

unsafe extern "win64" fn access_qi(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = obj_from_offset(this, OFFSET_DXGI_ACCESS) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn access_add_ref(this: usize) -> u32 {
    let Some(obj) = obj_from_offset(this, OFFSET_DXGI_ACCESS) else {
        return 0;
    };
    try_add_ref_obj(obj).unwrap_or(0)
}

unsafe extern "win64" fn access_release(this: usize) -> u32 {
    if this < OFFSET_DXGI_ACCESS {
        return 0;
    }
    release_inner((this - OFFSET_DXGI_ACCESS) as *mut Direct3D11InteropDevice)
}

unsafe extern "win64" fn access_get_interface(
    this: usize,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    let pin = match InteropPin::acquire(this, OFFSET_DXGI_ACCESS) {
        Ok(p) => p,
        Err(hr) => return hr,
    };
    let obj = pin.obj();
    let handle = {
        let guard = obj.dxgi_device.lock().unwrap_or_else(|e| e.into_inner());
        match guard.as_ref() {
            Some(h) => Arc::clone(h),
            None => return RO_E_CLOSED,
        }
    };
    let hr = com_call_qi(handle.0 as *mut c_void, &iid, ppv);
    drop(handle);
    hr
}

fn device_vtable() -> &'static [usize; 7] {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            dev_qi as *const () as usize,
            dev_add_ref as *const () as usize,
            dev_release as *const () as usize,
            dev_get_iids as *const () as usize,
            dev_get_runtime_class_name as *const () as usize,
            dev_get_trust_level as *const () as usize,
            dev_trim as *const () as usize,
        ])
    })
}

fn closable_vtable() -> &'static [usize; 7] {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            closable_qi as *const () as usize,
            closable_add_ref as *const () as usize,
            closable_release as *const () as usize,
            closable_get_iids as *const () as usize,
            closable_get_runtime_class_name as *const () as usize,
            closable_get_trust_level as *const () as usize,
            closable_close as *const () as usize,
        ])
    })
}

fn dxgi_access_vtable() -> &'static [usize; 4] {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    VTBL.get_or_init(|| {
        register_vtable([
            access_qi as *const () as usize,
            access_add_ref as *const () as usize,
            access_release as *const () as usize,
            access_get_interface as *const () as usize,
        ])
    })
}

pub(super) unsafe fn create_direct3d11_device_from_dxgi_device(
    dxgi_device: *mut c_void,
    graphics_device: *mut *mut c_void,
) -> HRESULT {
    if graphics_device.is_null() {
        return E_POINTER;
    }
    write_null_out(graphics_device);
    if dxgi_device.is_null() {
        return E_INVALIDARG;
    }
    let mut verified_dxgi: *mut c_void = std::ptr::null_mut();
    let qhr = com_call_qi(dxgi_device, &IID_IDXGIDevice, &mut verified_dxgi);
    if qhr < 0 || verified_dxgi.is_null() {
        return if qhr < 0 { qhr } else { E_NOINTERFACE };
    }
    let obj = Box::into_raw(Box::new(Direct3D11InteropDevice {
        vtbl_device: device_vtable().as_ptr(),
        vtbl_closable: closable_vtable().as_ptr(),
        vtbl_dxgi_access: dxgi_access_vtable().as_ptr(),
        refs: AtomicU32::new(1),
        dxgi_device: Mutex::new(Some(Arc::new(DxgiDeviceHandle(verified_dxgi as usize)))),
    }));
    std::ptr::write_unaligned(graphics_device, obj as *mut c_void);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::ole32::{CoTaskMemFree, WindowsDeleteString, WindowsGetStringRawBuffer};
    use std::sync::atomic::AtomicBool;

    #[repr(C)]
    struct MockDxgiDevice3 {
        vtbl: *const usize,
        refs: AtomicU32,
        trimmed: AtomicU32,
        destroyed: *const AtomicBool,
    }

    unsafe extern "win64" fn mock_qi(
        this: usize,
        riid: *const Guid,
        ppv: *mut *mut c_void,
    ) -> HRESULT {
        write_null_out(ppv);
        let g = read_guid(riid).unwrap();
        if g == IID_IUnknown || g == IID_IDXGIDevice || g == IID_IDXGIDevice3 {
            (&*(this as *const MockDxgiDevice3))
                .refs
                .fetch_add(1, Ordering::AcqRel);
            std::ptr::write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn mock_add_ref(this: usize) -> u32 {
        (&*(this as *const MockDxgiDevice3))
            .refs
            .fetch_add(1, Ordering::AcqRel)
            + 1
    }

    unsafe extern "win64" fn mock_release(this: usize) -> u32 {
        let obj = &*(this as *const MockDxgiDevice3);
        let prev = obj.refs.fetch_sub(1, Ordering::Release);
        if prev == 1 {
            std::sync::atomic::fence(Ordering::Acquire);
            (*obj.destroyed).store(true, Ordering::Release);
            drop(Box::from_raw(this as *mut MockDxgiDevice3));
            0
        } else {
            prev.saturating_sub(1)
        }
    }

    unsafe extern "win64" fn mock_unimpl(_this: usize) -> HRESULT {
        E_NOINTERFACE
    }

    unsafe extern "win64" fn mock_trim(this: usize) {
        (&*(this as *const MockDxgiDevice3))
            .trimmed
            .fetch_add(1, Ordering::AcqRel);
    }

    fn make_mock_dxgi_device3(destroyed: &AtomicBool) -> *mut MockDxgiDevice3 {
        static VTBL: OnceLock<[usize; 18]> = OnceLock::new();
        let vtbl = VTBL.get_or_init(|| {
            register_vtable([
                mock_qi as *const () as usize,
                mock_add_ref as *const () as usize,
                mock_release as *const () as usize,
                mock_unimpl as *const () as usize, // 3 SetPrivateData
                mock_unimpl as *const () as usize, // 4 SetPrivateDataInterface
                mock_unimpl as *const () as usize, // 5 GetPrivateData
                mock_unimpl as *const () as usize, // 6 GetParent
                mock_unimpl as *const () as usize, // 7 GetAdapter
                mock_unimpl as *const () as usize, // 8 CreateSurface
                mock_unimpl as *const () as usize, // 9 QueryResourceResidency
                mock_unimpl as *const () as usize, // 10 SetGPUThreadPriority
                mock_unimpl as *const () as usize, // 11 GetGPUThreadPriority
                mock_unimpl as *const () as usize, // 12 SetMaximumFrameLatency
                mock_unimpl as *const () as usize, // 13 GetMaximumFrameLatency
                mock_unimpl as *const () as usize, // 14 OfferResources
                mock_unimpl as *const () as usize, // 15 ReclaimResources
                mock_unimpl as *const () as usize, // 16 EnqueueSetEvent
                mock_trim as *const () as usize,   // 17 IDXGIDevice3::Trim
            ])
        });
        Box::into_raw(Box::new(MockDxgiDevice3 {
            vtbl: vtbl.as_ptr(),
            refs: AtomicU32::new(1),
            trimmed: AtomicU32::new(0),
            destroyed: destroyed as *const AtomicBool,
        }))
    }

    #[test]
    fn create_direct3d11_device_from_dxgi_device_full_winrt_and_interop_contract() {
        unsafe {
            // Parameter validation
            let mut out: *mut c_void = 0x1234usize as *mut c_void;
            assert_eq!(
                super::super::CreateDirect3D11DeviceFromDXGIDevice(
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                E_POINTER
            );
            assert_eq!(
                super::super::CreateDirect3D11DeviceFromDXGIDevice(std::ptr::null_mut(), &mut out),
                E_INVALIDARG
            );
            assert!(out.is_null(), "out pointer must be cleared on failure");

            // Valid IDXGIDevice3 wrapping (using an unaligned output slot!)
            let destroyed = AtomicBool::new(false);
            let mock = make_mock_dxgi_device3(&destroyed);
            let mut unaligned_buf = [0u8; 16];
            let unaligned_out = unaligned_buf.as_mut_ptr().add(3) as *mut *mut c_void;
            assert_eq!(
                super::super::CreateDirect3D11DeviceFromDXGIDevice(
                    mock as *mut c_void,
                    unaligned_out,
                ),
                S_OK
            );
            let insp = std::ptr::read_unaligned(unaligned_out);
            assert!(!insp.is_null());
            assert_eq!((*mock).refs.load(Ordering::Acquire), 2);

            // IInspectable::GetIids (slot 3), GetRuntimeClassName (slot 4), GetTrustLevel (slot 5)
            let mut iid_cnt = 0u32;
            let mut iid_ptr: *mut Guid = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    insp,
                    3,
                    (&mut iid_cnt as *mut u32) as u64,
                    (&mut iid_ptr as *mut *mut Guid) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(iid_cnt, 2);
            assert_eq!(std::ptr::read_unaligned(iid_ptr), IID_IDirect3DDevice);
            assert_eq!(std::ptr::read_unaligned(iid_ptr.add(1)), IID_IClosable);
            CoTaskMemFree(iid_ptr as *mut c_void);

            let mut hstr: usize = 0;
            assert_eq!(
                com_call_slot(insp, 4, (&mut hstr as *mut usize) as u64, 0, 0),
                S_OK
            );
            assert_ne!(hstr, 0);
            let mut slen = 0u32;
            let sbuf = WindowsGetStringRawBuffer(hstr, &mut slen);
            let got_name = String::from_utf16_lossy(std::slice::from_raw_parts(sbuf, slen as usize));
            assert_eq!(got_name, RUNTIME_CLASS_NAME);
            assert_eq!(WindowsDeleteString(hstr), S_OK);

            let mut trust = -1i32;
            assert_eq!(
                com_call_slot(insp, 5, (&mut trust as *mut i32) as u64, 0, 0),
                S_OK
            );
            assert_eq!(trust, 0);

            // QI across IDirect3DDevice, IClosable, IDirect3DDxgiInterfaceAccess, IAgileObject
            let mut d3d_dev: *mut c_void = std::ptr::null_mut();
            let mut closable: *mut c_void = std::ptr::null_mut();
            let mut access: *mut c_void = std::ptr::null_mut();
            let mut agile: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(insp, &IID_IDirect3DDevice, &mut d3d_dev), S_OK);
            assert_eq!(com_call_qi(insp, &IID_IClosable, &mut closable), S_OK);
            assert_eq!(
                com_call_qi(insp, &IID_IDirect3DDxgiInterfaceAccess, &mut access),
                S_OK
            );
            assert_eq!(com_call_qi(insp, &IID_IAgileObject, &mut agile), S_OK);
            assert_ne!(closable, d3d_dev);
            assert_ne!(access, d3d_dev);
            assert_eq!(agile, d3d_dev);

            // COM identity: QI(IUnknown) from every tear-off returns canonical base pointer.
            let mut unk_a: *mut c_void = std::ptr::null_mut();
            let mut unk_b: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(closable, &IID_IUnknown, &mut unk_a), S_OK);
            assert_eq!(com_call_qi(access, &IID_IUnknown, &mut unk_b), S_OK);
            assert_eq!(unk_a, insp);
            assert_eq!(unk_b, insp);
            com_call_release(unk_a);
            com_call_release(unk_b);
            com_call_release(agile);

            // IDirect3DDxgiInterfaceAccess::GetInterface (slot 3) unwraps underlying IDXGIDevice3
            let mut unwrapped: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    access,
                    3,
                    (&IID_IDXGIDevice3 as *const Guid) as u64,
                    (&mut unwrapped as *mut *mut c_void) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(unwrapped, mock as *mut c_void);
            com_call_release(unwrapped);

            // Unknown IID propagates E_NOINTERFACE cleanly
            let fake_iid = guid("11111111-2222-3333-4444-555555555555");
            assert_eq!(
                com_call_slot(
                    access,
                    3,
                    (&fake_iid as *const Guid) as u64,
                    (&mut unwrapped as *mut *mut c_void) as u64,
                    0,
                ),
                E_NOINTERFACE
            );
            assert!(unwrapped.is_null());

            // IDirect3DDevice::Trim (slot 6) forwards to IDXGIDevice3::Trim (slot 17)
            assert_eq!(com_call_slot(d3d_dev, 6, 0, 0, 0), S_OK);
            assert_eq!((*mock).trimmed.load(Ordering::Acquire), 1);

            // Release caller's own ref on mock so wrapper holds the sole strong ref.
            assert_eq!(com_call_release(mock as *mut c_void), 1);
            assert!(!destroyed.load(Ordering::Acquire));

            // IClosable::Close (slot 6) detaches & releases wrapped IDXGIDevice immediately
            assert_eq!(com_call_slot(closable, 6, 0, 0, 0), S_OK);
            assert!(destroyed.load(Ordering::Acquire));
            // Idempotent second Close()
            assert_eq!(com_call_slot(closable, 6, 0, 0, 0), S_OK);

            // Post-Close calls return RO_E_CLOSED
            assert_eq!(com_call_slot(d3d_dev, 6, 0, 0, 0), RO_E_CLOSED);
            assert_eq!(
                com_call_slot(
                    access,
                    3,
                    (&IID_IDXGIDevice as *const Guid) as u64,
                    (&mut unwrapped as *mut *mut c_void) as u64,
                    0,
                ),
                RO_E_CLOSED
            );

            com_call_release(access);
            com_call_release(closable);
            com_call_release(d3d_dev);
            com_call_release(insp);
        }
    }

    #[test]
    fn create_direct3d11_device_from_real_d3d11_device_roundtrip() {
        unsafe {
            let mut dev: *mut c_void = std::ptr::null_mut();
            let hr = super::super::D3D11CreateDevice(
                std::ptr::null_mut(),
                super::super::types::driver_type::HARDWARE,
                std::ptr::null_mut(),
                0,
                std::ptr::null(),
                0,
                7,
                &mut dev,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            if hr < 0 || dev.is_null() {
                // Headless CI host without Metal device: skip real-device subtest cleanly.
                return;
            }
            let mut dxgi_dev: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(dev, &IID_IDXGIDevice, &mut dxgi_dev), S_OK);

            let mut winrt_dev: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                super::super::CreateDirect3D11DeviceFromDXGIDevice(dxgi_dev, &mut winrt_dev),
                S_OK
            );
            let mut access: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_qi(winrt_dev, &IID_IDirect3DDxgiInterfaceAccess, &mut access),
                S_OK
            );
            let mut unwrapped_d3d11: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    access,
                    3,
                    (&super::super::types::IID_ID3D11Device as *const Guid) as u64,
                    (&mut unwrapped_d3d11 as *mut *mut c_void) as u64,
                    0,
                ),
                S_OK
            );
            assert!(!unwrapped_d3d11.is_null());
            // Trim through WinRT IDirect3DDevice hits our real D3D11 DxgiDevice::Trim.
            assert_eq!(com_call_slot(winrt_dev, 6, 0, 0, 0), S_OK);

            com_call_release(unwrapped_d3d11);
            com_call_release(access);
            com_call_release(winrt_dev);
            com_call_release(dxgi_dev);
            com_call_release(dev);
        }
    }

    #[test]
    fn reentrant_calls_during_wrapped_dxgi_release_are_blocked() {
        use std::sync::atomic::AtomicUsize;

        #[repr(C)]
        struct ReentrantDxgiDevice {
            vtbl: *const usize,
            refs: AtomicU32,
            wrapper_ptr: AtomicUsize,
            closable_ptr: AtomicUsize,
            access_ptr: AtomicUsize,
            reentered: AtomicBool,
            qi_hr: Mutex<Option<HRESULT>>,
            addref_ret: AtomicU32,
            trim_hr: Mutex<Option<HRESULT>>,
            close_hr: Mutex<Option<HRESULT>>,
            get_iface_hr: Mutex<Option<HRESULT>>,
            get_iids_hr: Mutex<Option<HRESULT>>,
            get_class_hr: Mutex<Option<HRESULT>>,
            get_trust_hr: Mutex<Option<HRESULT>>,
            release_ret: AtomicU32,
        }

        unsafe extern "win64" fn rdx_qi(
            this: usize,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            write_null_out(ppv);
            let Some(g) = read_guid(riid) else {
                return E_INVALIDARG;
            };
            if g == IID_IUnknown || g == IID_IDXGIDevice || g == IID_IDXGIDevice3 {
                (&*(this as *const ReentrantDxgiDevice))
                    .refs
                    .fetch_add(1, Ordering::AcqRel);
                std::ptr::write_unaligned(ppv, this as *mut c_void);
                S_OK
            } else {
                E_NOINTERFACE
            }
        }

        unsafe extern "win64" fn rdx_add_ref(this: usize) -> u32 {
            (&*(this as *const ReentrantDxgiDevice))
                .refs
                .fetch_add(1, Ordering::AcqRel)
                + 1
        }

        unsafe extern "win64" fn rdx_release(this: usize) -> u32 {
            let obj = &*(this as *const ReentrantDxgiDevice);
            let prev = obj.refs.fetch_sub(1, Ordering::Release);
            let rem = prev.saturating_sub(1);
            // When the wrapper drops its reference to us during final wrapper teardown,
            // reenter every wrapper interface method and confirm all are safely blocked.
            let wrapper = obj.wrapper_ptr.load(Ordering::Acquire) as *mut c_void;
            if !wrapper.is_null() && !obj.reentered.swap(true, Ordering::AcqRel) {
                let closable = obj.closable_ptr.load(Ordering::Acquire) as *mut c_void;
                let access = obj.access_ptr.load(Ordering::Acquire) as *mut c_void;

                let mut resurrected: *mut c_void = std::ptr::null_mut();
                *obj.qi_hr.lock().unwrap() =
                    Some(com_call_qi(wrapper, &IID_IDirect3DDevice, &mut resurrected));
                assert!(resurrected.is_null());

                let ar = crate::com::com_call_add_ref(wrapper);
                obj.addref_ret.store(ar, Ordering::Release);

                *obj.trim_hr.lock().unwrap() = Some(com_call_slot(wrapper, 6, 0, 0, 0));
                *obj.close_hr.lock().unwrap() = Some(com_call_slot(closable, 6, 0, 0, 0));

                let mut out_dxgi: *mut c_void = std::ptr::null_mut();
                *obj.get_iface_hr.lock().unwrap() = Some(com_call_slot(
                    access,
                    3,
                    (&IID_IDXGIDevice as *const Guid) as u64,
                    (&mut out_dxgi as *mut *mut c_void) as u64,
                    0,
                ));
                assert!(out_dxgi.is_null());

                let mut iid_cnt = 0u32;
                let mut iids: *mut Guid = std::ptr::null_mut();
                *obj.get_iids_hr.lock().unwrap() = Some(com_call_slot(
                    wrapper,
                    3,
                    (&mut iid_cnt as *mut u32) as u64,
                    (&mut iids as *mut *mut Guid) as u64,
                    0,
                ));
                let mut hstr = 0usize;
                *obj.get_class_hr.lock().unwrap() =
                    Some(com_call_slot(wrapper, 4, (&mut hstr as *mut usize) as u64, 0, 0));
                let mut trust = -1i32;
                *obj.get_trust_hr.lock().unwrap() =
                    Some(com_call_slot(wrapper, 5, (&mut trust as *mut i32) as u64, 0, 0));

                let rel = com_call_release(wrapper);
                obj.release_ret.store(rel, Ordering::Release);
            }
            if prev == 1 {
                std::sync::atomic::fence(Ordering::Acquire);
                drop(Box::from_raw(this as *mut ReentrantDxgiDevice));
                0
            } else {
                rem
            }
        }

        unsafe extern "win64" fn rdx_unimpl(_this: usize) -> HRESULT {
            E_NOINTERFACE
        }

        static RDX_VTBL: OnceLock<[usize; 18]> = OnceLock::new();
        let vtbl = RDX_VTBL.get_or_init(|| {
            let mut s = [rdx_unimpl as *const () as usize; 18];
            s[0] = rdx_qi as *const () as usize;
            s[1] = rdx_add_ref as *const () as usize;
            s[2] = rdx_release as *const () as usize;
            register_vtable(s)
        });

        unsafe {
            let mock = Box::into_raw(Box::new(ReentrantDxgiDevice {
                vtbl: vtbl.as_ptr(),
                refs: AtomicU32::new(1),
                wrapper_ptr: AtomicUsize::new(0),
                closable_ptr: AtomicUsize::new(0),
                access_ptr: AtomicUsize::new(0),
                reentered: AtomicBool::new(false),
                qi_hr: Mutex::new(None),
                addref_ret: AtomicU32::new(99),
                trim_hr: Mutex::new(None),
                close_hr: Mutex::new(None),
                get_iface_hr: Mutex::new(None),
                get_iids_hr: Mutex::new(None),
                get_class_hr: Mutex::new(None),
                get_trust_hr: Mutex::new(None),
                release_ret: AtomicU32::new(99),
            }));

            let mut wrapper: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                create_direct3d11_device_from_dxgi_device(mock as *mut c_void, &mut wrapper),
                S_OK
            );
            // Record the exact tear-off interface pointers (releasing the temporary QI refs so
            // wrapper's refcount returns to 1).
            let mut closable: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(wrapper, &IID_IClosable, &mut closable), S_OK);
            let mut access: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_qi(wrapper, &IID_IDirect3DDxgiInterfaceAccess, &mut access),
                S_OK
            );
            (*mock).wrapper_ptr.store(wrapper as usize, Ordering::Release);
            (*mock).closable_ptr.store(closable as usize, Ordering::Release);
            (*mock).access_ptr.store(access as usize, Ordering::Release);
            assert_eq!(com_call_release(closable), 2);
            assert_eq!(com_call_release(access), 1);

            // Final release of wrapper drops its ref to `mock`, firing `rdx_release` reentrantly
            // while wrapper `refs == 0`. All reentrant calls must be rejected without UAF.
            assert_eq!(com_call_release(wrapper), 0);

            assert!((*mock).reentered.load(Ordering::Acquire));
            assert_eq!(*(*mock).qi_hr.lock().unwrap(), Some(RO_E_CLOSED));
            assert_eq!((*mock).addref_ret.load(Ordering::Acquire), 0);
            assert_eq!(*(*mock).trim_hr.lock().unwrap(), Some(RO_E_CLOSED));
            assert_eq!(*(*mock).close_hr.lock().unwrap(), Some(RO_E_CLOSED));
            assert_eq!(*(*mock).get_iface_hr.lock().unwrap(), Some(RO_E_CLOSED));
            assert_eq!(*(*mock).get_iids_hr.lock().unwrap(), Some(RO_E_CLOSED));
            assert_eq!(*(*mock).get_class_hr.lock().unwrap(), Some(RO_E_CLOSED));
            assert_eq!(*(*mock).get_trust_hr.lock().unwrap(), Some(RO_E_CLOSED));
            assert_eq!((*mock).release_ret.load(Ordering::Acquire), 0);

            // Release caller's remaining reference to `mock`.
            assert_eq!(com_call_release(mock as *mut c_void), 0);
        }
    }
}
