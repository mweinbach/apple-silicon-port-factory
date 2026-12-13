//! Private D3D11/DXGI entry points, based on Wine 12.0-rc2
//! dlls/dxgi/{dxgi_main.c,dxgi_private.h} and dlls/d3d11/d3d11_main.c
//! Copyright 2008 Henri Verbeet for CodeWeavers, 2013 Austin English
//! (LGPL-2.1-or-later). The Metal runtime creates the D3D and DXGI views
//! together. No Wine-specific COM child or external layer DLL is loaded.

use crate::com::{com_call_qi, com_call_release, write_null_out};
use crate::d3d11::{self, context::ComRef, types};
use crate::d3d12::com::Obj;
use crate::kernel32::memory::inaccessible;
use crate::types::*;
use std::ffi::c_void;
use std::ptr::null_mut;
use std::sync::Mutex;

type Object = *mut c_void;
type Create = unsafe fn(Object, u32, *const u32, u32, *mut Object) -> HRESULT;

#[derive(Clone, Copy)]
#[repr(C)]
struct Layer {
    id: u32,
    init: usize,
    get_size: usize,
    create: usize,
}
const _: () = assert!(std::mem::size_of::<Layer>() == 32);
const DEVICE: u32 = u32::MAX;

struct Layers {
    device: Option<Create>,
    other: Vec<Layer>,
}

static LAYERS: Mutex<Layers> = Mutex::new(Layers {
    device: None,
    other: Vec::new(),
});

fn writable(out: *mut Object) -> bool {
    !out.is_null() && inaccessible(out as usize, std::mem::size_of::<Object>(), true).is_none()
}

pub unsafe extern "win64" fn DXGID3D10RegisterLayers(layers: *const c_void, count: u32) -> HRESULT {
    if count == 0 {
        return S_OK;
    }
    let count = count as usize;
    let ptr = layers.cast::<Layer>();
    if ptr.is_null()
        || inaccessible(ptr as usize, count * std::mem::size_of::<Layer>(), false).is_some()
    {
        return E_INVALIDARG;
    }
    let mut batch = Vec::new();
    if batch.try_reserve_exact(count).is_err() {
        return E_OUTOFMEMORY;
    }
    for i in 0..count {
        let entry = ptr.add(i).read_unaligned();
        if [entry.init, entry.get_size, entry.create]
            .into_iter()
            .any(|p| p == 0 || inaccessible(p, 1, false).is_some())
        {
            return E_INVALIDARG;
        }
        if entry.id == DEVICE {
            log::warn!(target: "d3d", "DXGI cannot aggregate a third-party primary D3D device layer");
            return E_NOTIMPL;
        }
        batch.push(entry);
    }
    // The Wine create path queries only the D3D10_DEVICE layer. Keep other
    // registrations by value, in order, without calling them as device hooks.
    let mut layers = LAYERS.lock().unwrap_or_else(|err| err.into_inner());
    if layers.other.try_reserve(batch.len()).is_err() {
        return E_OUTOFMEMORY;
    }
    layers.other.extend(batch);
    S_OK
}

pub unsafe extern "win64" fn D3D11CoreRegisterLayers() -> HRESULT {
    types::register_names();
    super::register_names();
    LAYERS.lock().unwrap_or_else(|err| err.into_inner()).device = Some(create_device);
    S_OK
}

unsafe fn create_device(
    adapter: Object,
    flags: u32,
    levels: *const u32,
    count: u32,
    out: *mut Object,
) -> HRESULT {
    let hr = d3d11::D3D11CreateDevice(
        adapter,
        types::driver_type::UNKNOWN,
        null_mut(),
        flags,
        levels,
        count,
        types::D3D11_SDK_VERSION,
        out,
        null_mut(),
        null_mut(),
    );
    if hr >= 0 {
        let device = out
            .read_unaligned()
            .cast::<Obj<d3d11::device::D3d11Device>>();
        let core = &Obj::get(device).core;
        core.core_adapter
            .get_or_init(|| ComRef::from_borrowed(adapter));
    }
    hr
}

unsafe fn create(
    factory: Object,
    adapter: Object,
    flags: u32,
    levels: *const u32,
    count: u32,
    out: *mut Object,
    dxgi: bool,
) -> HRESULT {
    if !writable(out) {
        return E_INVALIDARG;
    }
    write_null_out(out);
    if factory.is_null()
        || adapter.is_null()
        || levels.is_null()
        || count == 0
        || inaccessible(factory as usize, 8, false).is_some()
        || inaccessible(adapter as usize, 8, false).is_some()
        || inaccessible(levels as usize, count as usize * 4, false).is_some()
    {
        return E_INVALIDARG;
    }
    if !d3d11::device::is_core_factory_adapter(factory, adapter) {
        log::warn!(target: "d3d", "Foreign factory or adapter cannot create a Metal device layer");
        return E_NOINTERFACE;
    }
    // Select in caller order without asking the common creation path to
    // allocate space proportional to an untrusted number of feature levels.
    let Some(level) = (0..count as usize)
        .map(|i| levels.add(i).read_unaligned())
        .find(|&fl| d3d11::is_supported_feature_level(fl))
    else {
        return E_INVALIDARG;
    };
    let mut selected = LAYERS.lock().unwrap_or_else(|err| err.into_inner()).device;
    if selected.is_none() {
        let hr = D3D11CoreRegisterLayers();
        if hr < 0 {
            return hr;
        }
        selected = LAYERS.lock().unwrap_or_else(|err| err.into_inner()).device;
    }
    let Some(create) = selected else {
        return E_FAIL;
    };
    let mut device = null_mut();
    let hr = create(adapter, flags, &level, 1, &mut device);
    if hr < 0 {
        return hr;
    }
    if !writable(out) {
        com_call_release(device);
        return E_INVALIDARG;
    }
    if dxgi {
        let hr = com_call_qi(device, &types::IID_IDXGIDevice, out);
        com_call_release(device);
        hr
    } else {
        out.write_unaligned(device);
        hr
    }
}

pub unsafe extern "win64" fn D3D11CoreCreateDevice(
    factory: Object,
    adapter: Object,
    flags: u32,
    levels: *const u32,
    count: u32,
    out: *mut Object,
) -> HRESULT {
    create(factory, adapter, flags, levels, count, out, false)
}

pub unsafe extern "win64" fn DXGID3D10CreateDevice(
    module: HMODULE,
    factory: Object,
    adapter: Object,
    flags: u32,
    levels: *const u32,
    count: u32,
    out: *mut Object,
) -> HRESULT {
    // Wine obtains D3D11CoreRegisterLayers from this module. Only the loaded
    // runtime D3D11 provider can supply the native device-creation function.
    if module.is_null()
        || crate::kernel32::module::lookup_loaded_module("d3d11.dll", None) != Some(module as usize)
        || !crate::try_loader().is_some_and(|l| l.is_builtin_module(module as usize))
    {
        return E_FAIL;
    }
    create(factory, adapter, flags, levels, count, out, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_slot;
    use crate::dxgi::{adapter::new_adapter, CreateDXGIFactory, IID_IDXGIFactory};
    use std::ptr::null;

    #[test]
    fn registry_copies_the_whole_unaligned_batch_or_nothing() {
        let count = || LAYERS.lock().unwrap().other.len();
        let before = count();
        let addr = D3D11CoreRegisterLayers as *const () as usize;
        let mut bytes = [0xadu8; 66];
        let mut layer = Layer {
            id: 8,
            init: addr,
            get_size: addr,
            create: addr,
        };
        unsafe {
            let ptr = bytes.as_mut_ptr().add(1).cast::<Layer>();
            ptr.write_unaligned(layer);
            layer.id = DEVICE;
            ptr.add(1).write_unaligned(layer);
            assert_eq!(DXGID3D10RegisterLayers(null(), 1), E_INVALIDARG);
            assert_eq!(DXGID3D10RegisterLayers(null(), 0), S_OK);
            assert_eq!(DXGID3D10RegisterLayers(ptr.cast(), 2), E_NOTIMPL);
            assert_eq!(count(), before);
            assert_eq!(DXGID3D10RegisterLayers(ptr.cast(), 1), S_OK);
            assert_eq!(count(), before + 1);
            ptr.write_unaligned(layer);
            assert_eq!(LAYERS.lock().unwrap().other[before].id, 8);
            assert_eq!(D3D11CoreRegisterLayers(), S_OK);
            assert!(LAYERS.lock().unwrap().device.is_some());
        }
    }

    #[test]
    fn d3d_and_dxgi_device_views_preserve_the_adapter_and_context() {
        unsafe {
            let mut f = null_mut();
            assert_eq!(CreateDXGIFactory(&IID_IDXGIFactory, &mut f), S_OK);
            let a = new_adapter(f.cast()).cast::<c_void>();
            let mut output = [0xabu8; 10];
            let out = output.as_mut_ptr().add(1).cast::<Object>();
            let mut levels = [0u8; 9];
            let ptr = levels.as_mut_ptr().add(1).cast::<u32>();
            ptr.write_unaligned(u32::MAX);
            ptr.add(1).write_unaligned(types::D3D_FEATURE_LEVEL_10_1);
            assert_eq!(
                DXGID3D10CreateDevice(null_mut(), f, a, 0, ptr, 2, out),
                E_FAIL
            );
            assert_eq!(output, [0xab; 10]);
            assert_eq!(D3D11CoreCreateDevice(f, a, 0, ptr, 1, out), E_INVALIDARG);
            assert!(out.read_unaligned().is_null());
            assert_eq!(D3D11CoreCreateDevice(f, a, 0, null(), 1, out), E_INVALIDARG);
            assert_eq!(D3D11CoreCreateDevice(f, a, 0, ptr, 0, out), E_INVALIDARG);
            assert_eq!((output[0], output[9]), (0xab, 0xab));
            if d3d12_metal::metal::device().is_some()
                && std::env::var("PORT_D3D11").as_deref() != Ok("0")
            {
                for dxgi in [false, true] {
                    assert_eq!(create(f, a, 0, ptr, 2, out, dxgi), S_OK);
                    let view = out.read_unaligned();
                    let mut d3d = null_mut();
                    let mut dx = null_mut();
                    assert_eq!(com_call_qi(view, &types::IID_ID3D11Device, &mut d3d), S_OK);
                    assert_eq!(com_call_qi(view, &types::IID_IDXGIDevice, &mut dx), S_OK);
                    com_call_release(view);
                    let mut actual: Object = null_mut();
                    assert_eq!(
                        com_call_slot(dx, 7, std::ptr::addr_of_mut!(actual) as u64, 0, 0),
                        S_OK
                    );
                    assert_eq!(actual, a);
                    let core = d3d11::device::device_core_from_ptr(d3d).unwrap();
                    assert_eq!(core.feature_level, types::D3D_FEATURE_LEVEL_10_1);
                    assert_ne!(
                        core.imm_ctx_com.load(std::sync::atomic::Ordering::Acquire),
                        0
                    );
                    com_call_release(actual);
                    com_call_release(dx);
                    com_call_release(d3d);
                }
            }
            assert_eq!(com_call_release(a), 0);
            assert_eq!(com_call_release(f), 0);
        }
    }
}
