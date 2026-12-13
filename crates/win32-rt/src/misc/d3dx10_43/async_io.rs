// SPDX-License-Identifier: LGPL-2.1-or-later
// Adapted from Wine 12.0-rc2 dlls/d3dx10_43/async.c (copyright 2016
// Andrey Gusev) and dlls/d3dx11_43/async.c (copyright 2016 Matteo Bruni
// for CodeWeavers). See LICENSE-LGPL-2.1.
//! Shared async data loaders (`ID3DX10DataLoader` / `ID3DX11DataLoader`),
//! data processors (`ID3DX10DataProcessor` / `ID3DX11DataProcessor`),
//! and `ID3DX10ThreadPump` / `ID3DX11ThreadPump` COM implementation.

#![allow(non_camel_case_types, non_snake_case, dead_code)]

use super::texture::{self, overlap, writable, Api, Input};
use crate::com::{guid, register_vtable_once, write_null_out, Guid, IID_IUnknown};
use crate::kernel32::memory::inaccessible;
use crate::misc::d3dx9_43::{checked_method, image::D3DX10_IMAGE_INFO};
use crate::types::{E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};
use std::collections::{HashMap, VecDeque};
use std::ffi::c_void;
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};

pub const IID_ID3DX10ThreadPump: Guid = guid("c93fecfa-6967-478a-abbc-402d90621fcb");
pub const IID_ID3DX11ThreadPump: Guid = IID_ID3DX10ThreadPump;

// ============================================================================
// ID3DX10DataLoader / ID3DX11DataLoader (non-IUnknown 3-slot vtable)
// ============================================================================

// The texture path and standalone loaders use the same pinned, private
// storage and the same three-slot ABI. A file remains lazy until Load.
// Memory loaders borrow caller bytes, including zero-length buffers.
pub unsafe fn create_async_memory_loader(
    data: *const c_void,
    data_size: usize,
    out_loader: *mut *mut c_void,
) -> HRESULT {
    texture::make_loader(Api::D3D10, Input::Memory(data, data_size), out_loader)
}

pub unsafe fn create_async_file_loader_a(filename: *const u8, out: *mut *mut c_void) -> HRESULT {
    create_async_file_loader_a_for(Api::D3D10, filename, out)
}

pub unsafe fn create_async_file_loader_w(filename: *const u16, out: *mut *mut c_void) -> HRESULT {
    create_async_file_loader_w_for(Api::D3D10, filename, out)
}

pub(in crate::misc) unsafe fn create_async_file_loader_a_for(
    api: Api,
    filename: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    texture::make_loader(api, Input::FileA(filename), out)
}

pub(in crate::misc) unsafe fn create_async_file_loader_w_for(
    api: Api,
    filename: *const u16,
    out: *mut *mut c_void,
) -> HRESULT {
    texture::make_loader(api, Input::FileW(filename), out)
}

pub unsafe fn create_async_resource_loader_a(
    module: *mut c_void,
    resource: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    create_async_resource_loader_a_for(Api::D3D10, module, resource, out)
}

pub unsafe fn create_async_resource_loader_w(
    module: *mut c_void,
    resource: *const u16,
    out: *mut *mut c_void,
) -> HRESULT {
    create_async_resource_loader_w_for(Api::D3D10, module, resource, out)
}

pub(in crate::misc) unsafe fn create_async_resource_loader_a_for(
    api: Api,
    module: *mut c_void,
    resource: *const u8,
    out: *mut *mut c_void,
) -> HRESULT {
    texture::make_loader(api, Input::Resource(module, resource as usize, false), out)
}

pub(in crate::misc) unsafe fn create_async_resource_loader_w_for(
    api: Api,
    module: *mut c_void,
    resource: *const u16,
    out: *mut *mut c_void,
) -> HRESULT {
    texture::make_loader(api, Input::Resource(module, resource as usize, true), out)
}

// ============================================================================
// ID3DX10DataProcessor for Texture Info (non-IUnknown 3-slot vtable)
// ============================================================================

pub unsafe fn create_async_texture_info_processor(
    info: *mut D3DX10_IMAGE_INFO,
    out_proc: *mut *mut c_void,
) -> HRESULT {
    super::texture::make_info_processor(super::texture::Api::D3D10, info, out_proc)
}

// ============================================================================
// Host-safe Loader/Processor Dispatch (never feeds host fns to call_guest*)
// ============================================================================

// These interfaces use only integer and pointer arguments. Validate the
// particular slot on every call, as guest callbacks can change the table.
unsafe fn guest(object: *mut c_void, slot: usize, args: &[u64]) -> HRESULT {
    let Ok(method) = checked_method(object, slot) else {
        return E_INVALIDARG;
    };
    let arg = |n: usize| args.get(n).copied().unwrap_or(0);
    crate::call_guest8(
        method,
        object as u64,
        arg(0),
        arg(1),
        arg(2),
        arg(3),
        0,
        0,
        0,
    ) as HRESULT
}

unsafe fn invoke_loader_load(loader: *mut c_void) -> HRESULT {
    texture::invoke_loader_load(loader).unwrap_or_else(|| guest(loader, 0, &[]))
}

unsafe fn invoke_loader_decompress(
    loader: *mut c_void,
    data: *mut *mut c_void,
    size: *mut usize,
) -> HRESULT {
    texture::invoke_loader_decompress(loader, data, size)
        .unwrap_or_else(|| guest(loader, 1, &[data as u64, size as u64]))
}

unsafe fn invoke_loader_destroy(loader: *mut c_void) -> HRESULT {
    texture::invoke_loader_destroy(loader).unwrap_or_else(|| guest(loader, 2, &[]))
}

unsafe fn invoke_proc_process(processor: *mut c_void, data: *mut c_void, size: usize) -> HRESULT {
    texture::invoke_proc_process(processor, data, size)
        .unwrap_or_else(|| guest(processor, 0, &[data as u64, size as u64]))
}

unsafe fn invoke_proc_create_device_object(
    processor: *mut c_void,
    out: *mut *mut c_void,
) -> HRESULT {
    texture::invoke_proc_create_device_object(processor, out)
        .unwrap_or_else(|| guest(processor, 1, &[out as u64]))
}

unsafe fn invoke_proc_destroy(processor: *mut c_void) -> HRESULT {
    texture::invoke_proc_destroy(processor).unwrap_or_else(|| guest(processor, 2, &[]))
}

// ============================================================================
// ID3DX10ThreadPump / ID3DX11ThreadPump (9-slot IUnknown COM object)
// ============================================================================

struct WorkItem {
    loader: *mut c_void,
    processor: *mut c_void,
    hr_out: *mut HRESULT,
    obj_out: *mut *mut c_void,
}

unsafe impl Send for WorkItem {}

// Keep the queue and refcount outside guest-visible storage. A reentrant
// Release during an item callback can remove the public interface, but
// cannot destroy an in-flight call's queue or reuse its address.
struct ThreadPumpInner {
    token: Box<usize>,
    device_queue: Mutex<VecDeque<WorkItem>>,
}

impl ThreadPumpInner {
    fn queue(&self) -> MutexGuard<'_, VecDeque<WorkItem>> {
        self.device_queue.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn purge(&self) {
        let items = std::mem::take(&mut *self.queue());
        for item in items {
            unsafe {
                invoke_loader_destroy(item.loader);
                invoke_proc_destroy(item.processor);
            }
        }
    }
}

impl Drop for ThreadPumpInner {
    fn drop(&mut self) {
        self.purge();
    }
}

struct Handle {
    refs: u32,
    pump: Arc<ThreadPumpInner>,
}

type PThreadPump = *mut c_void;

fn pumps() -> MutexGuard<'static, HashMap<usize, Handle>> {
    static PUMPS: OnceLock<Mutex<HashMap<usize, Handle>>> = OnceLock::new();
    PUMPS
        .get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

fn get_pump(this: PThreadPump) -> Option<Arc<ThreadPumpInner>> {
    pumps()
        .get(&(this as usize))
        .map(|entry| entry.pump.clone())
}

unsafe extern "win64" fn pump_qi(
    this: PThreadPump,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable(ppv) || overlap(this.cast::<usize>(), ppv) {
        return E_POINTER;
    }
    let iid = if riid.is_null()
        || inaccessible(riid as usize, std::mem::size_of::<Guid>(), false).is_some()
    {
        None
    } else {
        Some(riid.read_unaligned())
    };
    ppv.write_unaligned(std::ptr::null_mut());
    let Some(iid) = iid else { return E_POINTER };
    if iid != IID_IUnknown && iid != IID_ID3DX10ThreadPump {
        return E_NOINTERFACE;
    }
    if pump_add_ref(this) == 0 {
        return E_INVALIDARG;
    }
    ppv.write_unaligned(this);
    S_OK
}

unsafe extern "win64" fn pump_add_ref(this: PThreadPump) -> u32 {
    let mut live = pumps();
    let Some(entry) = live.get_mut(&(this as usize)) else {
        return 0;
    };
    let Some(count) = entry.refs.checked_add(1) else {
        return 0;
    };
    entry.refs = count;
    count
}

unsafe extern "win64" fn pump_release(this: PThreadPump) -> u32 {
    let mut live = pumps();
    let Some(entry) = live.get_mut(&(this as usize)) else {
        return 0;
    };
    entry.refs -= 1;
    if entry.refs != 0 {
        return entry.refs;
    }
    let removed = live.remove(&(this as usize));
    drop(live);
    drop(removed);
    0
}

// Process and CreateDeviceObject may call back into the guest before we
// publish the result. Its storage may have gone away since AddWorkItem.
unsafe fn complete(hr_out: *mut HRESULT, hr: HRESULT) {
    if writable(hr_out) {
        hr_out.write_unaligned(hr);
    }
}

unsafe extern "win64" fn pump_add_work_item(
    this: PThreadPump,
    loader: *mut c_void,
    processor: *mut c_void,
    hr_out: *mut HRESULT,
    obj_out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null()
        || loader.is_null()
        || processor.is_null()
        || (!hr_out.is_null() && !writable(hr_out))
        || (!obj_out.is_null() && !writable(obj_out))
        || overlap(hr_out, obj_out)
    {
        return E_INVALIDARG;
    }
    let Some(obj) = get_pump(this) else {
        return E_INVALIDARG;
    };
    for interface in [this, loader, processor] {
        if overlap(interface.cast::<usize>(), obj_out) || overlap(interface.cast::<usize>(), hr_out)
        {
            return E_INVALIDARG;
        }
    }
    if checked_method(loader, 0).is_err() || checked_method(processor, 0).is_err() {
        return E_INVALIDARG;
    }
    // A successfully submitted item's device object is initially NULL.
    write_null_out(obj_out);
    // Execute IO + Process stages immediately with NO lock held so guest
    // callbacks always run on a valid guest thread without lock re-entrancy.
    let mut hr = invoke_loader_load(loader);
    if hr >= 0 {
        let mut data: *mut c_void = std::ptr::null_mut();
        let mut size: usize = 0;
        hr = invoke_loader_decompress(loader, &mut data, &mut size);
        if hr >= 0 {
            hr = invoke_proc_process(processor, data, size);
        }
    }
    if hr < 0 {
        complete(hr_out, hr);
        let _ = invoke_loader_destroy(loader);
        let _ = invoke_proc_destroy(processor);
        return S_OK;
    }
    let mut queue = obj.queue();
    if queue.try_reserve(1).is_err() {
        return E_OUTOFMEMORY;
    }
    queue.push_back(WorkItem {
        loader,
        processor,
        hr_out,
        obj_out,
    });
    S_OK
}

unsafe extern "win64" fn pump_get_work_item_count(this: PThreadPump) -> u32 {
    if this.is_null() {
        return 0;
    }
    get_pump(this).map_or(0, |obj| obj.queue().len() as u32)
}

unsafe fn finish_device_item(item: WorkItem) {
    // Wine forwards a null destination directly. A temporary output would
    // lose the only reference returned by a texture processor.
    let hr = if item.obj_out.is_null() || writable(item.obj_out) {
        invoke_proc_create_device_object(item.processor, item.obj_out)
    } else {
        E_INVALIDARG
    };
    complete(item.hr_out, hr);
    let _ = invoke_loader_destroy(item.loader);
    let _ = invoke_proc_destroy(item.processor);
}

unsafe extern "win64" fn pump_wait_for_all_items(this: PThreadPump) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(obj) = get_pump(this) else {
        return E_INVALIDARG;
    };
    loop {
        let next = obj.queue().pop_front();
        match next {
            Some(item) => finish_device_item(item),
            None => break,
        }
    }
    S_OK
}

unsafe extern "win64" fn pump_process_device_work_items(this: PThreadPump, count: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(obj) = get_pump(this) else {
        return E_INVALIDARG;
    };
    for _ in 0..count {
        let next = obj.queue().pop_front();
        match next {
            Some(item) => finish_device_item(item),
            None => break,
        }
    }
    S_OK
}

unsafe extern "win64" fn pump_purge_all_items(this: PThreadPump) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(obj) = get_pump(this) else {
        return E_INVALIDARG;
    };
    obj.purge();
    S_OK
}

unsafe extern "win64" fn pump_get_queue_status(
    this: PThreadPump,
    io_queue: *mut u32,
    process_queue: *mut u32,
    device_queue: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(obj) = get_pump(this) else {
        return E_INVALIDARG;
    };
    for ptr in [io_queue, process_queue, device_queue] {
        if !ptr.is_null() && (!writable(ptr) || overlap(this.cast::<usize>(), ptr)) {
            return E_INVALIDARG;
        }
    }
    let dev_cnt = obj.queue().len() as u32;
    if !io_queue.is_null() {
        io_queue.write_unaligned(0);
    }
    if !process_queue.is_null() {
        process_queue.write_unaligned(0);
    }
    if !device_queue.is_null() {
        device_queue.write_unaligned(dev_cnt);
    }
    S_OK
}

pub fn thread_pump_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            pump_qi as *const () as usize,
            pump_add_ref as *const () as usize,
            pump_release as *const () as usize,
            pump_add_work_item as *const () as usize,
            pump_get_work_item_count as *const () as usize,
            pump_wait_for_all_items as *const () as usize,
            pump_process_device_work_items as *const () as usize,
            pump_purge_all_items as *const () as usize,
            pump_get_queue_status as *const () as usize,
        ]
    })
}

pub unsafe fn create_thread_pump(
    io_threads: u32,
    proc_threads: u32,
    out_pump: *mut *mut c_void,
) -> HRESULT {
    if !writable(out_pump) {
        return E_FAIL;
    }
    write_null_out(out_pump);
    if io_threads >= 1024 || proc_threads >= 1024 {
        return E_FAIL;
    }
    let pump = Arc::new(ThreadPumpInner {
        token: Box::new(thread_pump_vtable() as usize),
        device_queue: Mutex::new(VecDeque::new()),
    });
    let ptr = std::ptr::from_ref(&*pump.token) as usize;
    let mut live = pumps();
    if live.try_reserve(1).is_err() {
        return E_OUTOFMEMORY;
    }
    live.insert(ptr, Handle { refs: 1, pump });
    out_pump.write_unaligned(ptr as PThreadPump);
    S_OK
}

/// Submit a work item to either our native `ThreadPump` directly or a guest-implemented pump.
pub unsafe fn submit_to_pump(
    pump: *mut c_void,
    loader: *mut c_void,
    processor: *mut c_void,
    hr_out: *mut HRESULT,
    obj_out: *mut *mut c_void,
) -> HRESULT {
    if get_pump(pump).is_some() {
        pump_add_work_item(pump, loader, processor, hr_out, obj_out)
    } else {
        guest(
            pump,
            3,
            &[
                loader as u64,
                processor as u64,
                hr_out as u64,
                obj_out as u64,
            ],
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::d3dx9_43::image::{D3DX10_IFF_PNG, DXGI_FORMAT_R8G8B8A8_UNORM};
    use std::mem::size_of;
    use std::ptr::null_mut;

    // A grayscale PNG header is enough for metadata inspection.
    const PNG: &[u8] = b"\x89PNG\r\n\x1a\n\0\0\0\rIHDR\0\0\0\x02\0\0\0\x07\x10\0\0\0\0";

    #[test]
    fn loader_vtable_borrows_even_zero_length_memory_and_rejects_dead_objects() {
        unsafe {
            let mut guards = [0x76u8; 12];
            let slot = guards.as_mut_ptr().add(1).cast::<*mut c_void>();
            assert_eq!(
                create_async_memory_loader(std::ptr::null(), 0, slot),
                E_FAIL
            );
            assert_eq!(
                create_async_memory_loader(usize::MAX as _, 16, slot),
                E_FAIL
            );
            assert_eq!(
                create_async_memory_loader(PNG.as_ptr().cast(), 0, usize::MAX as _),
                E_FAIL
            );
            assert_eq!(guards, [0x76; 12]);
            for len in [0, PNG.len()] {
                assert_eq!(
                    create_async_memory_loader(PNG.as_ptr().cast(), len, slot),
                    S_OK
                );
                assert_eq!((guards[0], guards[9]), (0x76, 0x76));
                let obj = slot.read_unaligned();
                let table = obj.cast::<*const usize>().read_unaligned();
                let load: unsafe extern "win64" fn(*mut c_void) -> HRESULT =
                    std::mem::transmute(table.read_unaligned());
                let unpack: unsafe extern "win64" fn(
                    *mut c_void,
                    *mut *mut c_void,
                    *mut usize,
                ) -> HRESULT = std::mem::transmute(table.add(1).read_unaligned());
                let destroy: unsafe extern "win64" fn(*mut c_void) -> HRESULT =
                    std::mem::transmute(table.add(2).read_unaligned());
                let mut output = [0xa2u8; 19];
                let data = output.as_mut_ptr().add(1).cast::<*mut c_void>();
                let size = output.as_mut_ptr().add(10).cast::<usize>();
                assert_eq!(unpack(obj, data, data.cast()), E_INVALIDARG);
                assert_eq!(unpack(obj, obj.cast(), size), E_INVALIDARG);
                assert_eq!(unpack(obj, data, usize::MAX as _), E_INVALIDARG);
                assert_eq!(output, [0xa2; 19]);
                assert_eq!(unpack(obj, data, size), S_OK);
                assert_eq!(data.read_unaligned(), PNG.as_ptr().cast_mut().cast());
                assert_eq!(size.read_unaligned(), len);
                assert_eq!((output[0], output[9], output[18]), (0xa2, 0xa2, 0xa2));
                assert_eq!(load(obj), S_OK);
                assert_eq!(destroy(obj), S_OK);
                assert_eq!(load(obj), E_INVALIDARG);
                assert_eq!(unpack(obj, data, size), E_INVALIDARG);
                assert_eq!(destroy(obj), E_INVALIDARG);
            }
        }
    }

    #[test]
    fn lazy_file_loader_retries_and_keeps_the_last_successful_snapshot() {
        let root = std::env::temp_dir().join(format!(
            "d3dx_async_reload_{}_{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        std::fs::create_dir(&root).unwrap();
        let _mount = crate::path::tests::scoped_mount_for_test(r"Q:\AsyncReload", &root);
        let file = root.join("reload.data");
        let name = crate::strings::to_wide_z(r"Q:\AsyncReload\reload.data");
        unsafe {
            let mut obj = null_mut();
            assert_eq!(
                create_async_file_loader_a([b'x'; 261].as_ptr(), &mut obj),
                E_FAIL
            );
            assert_eq!(
                create_async_file_loader_w(usize::MAX as _, &mut obj),
                E_FAIL
            );
            for (api, missing) in [
                (Api::D3D10, super::super::D3D10_ERROR_FILE_NOT_FOUND),
                (Api::D3D11, crate::d3d11::types::D3D11_ERROR_FILE_NOT_FOUND),
            ] {
                assert_eq!(
                    create_async_file_loader_w_for(api, name.as_ptr(), &mut obj),
                    S_OK
                );
                let mut data = null_mut();
                let mut len = 123;
                assert_eq!(invoke_loader_decompress(obj, &mut data, &mut len), E_FAIL);
                assert!(data.is_null());
                assert_eq!(len, 123);
                assert_eq!(invoke_loader_load(obj), missing);
                for payload in [b"first".as_slice(), b"second snapshot"] {
                    std::fs::write(&file, payload).unwrap();
                    assert_eq!(invoke_loader_load(obj), S_OK);
                    std::fs::remove_file(&file).unwrap();
                    assert_eq!(invoke_loader_load(obj), missing);
                    assert_eq!(invoke_loader_decompress(obj, &mut data, &mut len), S_OK);
                    assert_eq!(std::slice::from_raw_parts(data.cast::<u8>(), len), payload);
                }
                assert_eq!(invoke_loader_destroy(obj), S_OK);
            }
        }
        std::fs::remove_dir(root).unwrap();
    }

    #[test]
    fn resource_loaders_defer_access_and_preserve_the_original_payload() {
        let mut pe = super::super::tests::make_synthetic_pe_with_rcdata("RAW", PNG);
        let module = pe.as_mut_ptr().cast();
        let name = crate::strings::to_wide_z("RAW");
        unsafe {
            let mut loader = null_mut();
            let mut data = null_mut();
            let mut length = 0;
            for (ty, api) in [(10u32, Api::D3D11), (2, Api::D3D10)] {
                pe[0x110..0x114].copy_from_slice(&ty.to_le_bytes());
                assert_eq!(
                    create_async_resource_loader_w_for(api, module, name.as_ptr(), &mut loader),
                    S_OK
                );
                assert_eq!(
                    invoke_loader_decompress(loader, &mut data, &mut length),
                    E_FAIL
                );
                assert_eq!(invoke_loader_load(loader), S_OK);
                assert_eq!(
                    invoke_loader_decompress(loader, &mut data, &mut length),
                    S_OK
                );
                assert_eq!(std::slice::from_raw_parts(data.cast::<u8>(), length), PNG);
                assert_eq!(invoke_loader_destroy(loader), S_OK);
            }
            assert_eq!(
                create_async_resource_loader_a_for(
                    Api::D3D11,
                    module,
                    c"RAW".as_ptr().cast(),
                    &mut loader
                ),
                crate::misc::d3dx9_43::image::D3DXERR_INVALIDDATA
            );
        }
    }

    #[test]
    fn pump_identity_outputs_and_dead_object_calls() {
        unsafe {
            let mut pump = null_mut();
            let mut alias = null_mut();
            assert_eq!(create_thread_pump(1, 1, usize::MAX as _), E_FAIL);
            assert_eq!(create_thread_pump(1, 1, &mut pump), S_OK);
            for iid in [IID_IUnknown, IID_ID3DX10ThreadPump] {
                assert_eq!(pump_qi(pump, &iid, &mut alias), S_OK);
                assert_eq!(alias, pump);
                assert_eq!(pump_release(alias), 1);
            }
            assert_eq!(pump_qi(pump, &IID_IUnknown, pump.cast()), E_POINTER);
            assert_eq!(pump_qi(pump, usize::MAX as _, &mut alias), E_POINTER);
            assert!(alias.is_null());
            let mut value = 17;
            assert_eq!(
                pump_get_queue_status(pump, &mut value, usize::MAX as _, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(value, 17);
            assert_eq!(
                pump_add_work_item(
                    pump,
                    usize::MAX as _,
                    usize::MAX as _,
                    null_mut(),
                    null_mut()
                ),
                E_INVALIDARG
            );
            assert_eq!(pump_release(pump), 0);
            assert_eq!(pump_release(pump), 0);
            assert_eq!(pump_add_ref(pump), 0);
            assert_eq!(pump_wait_for_all_items(pump), E_INVALIDARG);
            assert_eq!(pump_purge_all_items(pump), E_INVALIDARG);
            assert_eq!(pump_get_work_item_count(pump), 0);
        }
    }

    #[test]
    fn texture_info_processor_checks_guest_ranges_and_unaligned_info() {
        let data = PNG.as_ptr().cast_mut().cast();
        let mut buf = [0xa5u8; size_of::<D3DX10_IMAGE_INFO>() + 2];
        let mut proc = null_mut();
        unsafe {
            let info = buf.as_mut_ptr().add(1).cast::<D3DX10_IMAGE_INFO>();
            assert_eq!(
                create_async_texture_info_processor(null_mut(), null_mut()),
                E_INVALIDARG
            );
            assert_eq!(create_async_texture_info_processor(info, &mut proc), S_OK);
            let table = proc.cast::<*const usize>().read_unaligned();
            let process: unsafe extern "win64" fn(*mut c_void, *mut c_void, usize) -> HRESULT =
                std::mem::transmute(table.read_unaligned());
            let create: unsafe extern "win64" fn(*mut c_void, *mut *mut c_void) -> HRESULT =
                std::mem::transmute(table.add(1).read_unaligned());
            let destroy: unsafe extern "win64" fn(*mut c_void) -> HRESULT =
                std::mem::transmute(table.add(2).read_unaligned());
            assert_eq!(process(proc, null_mut(), PNG.len()), E_FAIL);
            assert_eq!(process(proc, data, 0), E_FAIL);
            assert_eq!(process(proc, data, usize::MAX), E_FAIL);
            assert_eq!(process(proc, usize::MAX as _, PNG.len()), E_FAIL);
            assert_eq!(process(usize::MAX as _, data, PNG.len()), E_INVALIDARG);
            assert_eq!(process(proc, data, 1), E_FAIL);
            assert!(buf.iter().all(|&v| v == 0xa5));
            assert_eq!(process(proc, data, PNG.len()), S_OK);
            let result = info.read_unaligned();
            assert_eq!((result.Width, result.Height), (2, 7));
            assert_eq!(result.Format, DXGI_FORMAT_R8G8B8A8_UNORM);
            assert_eq!(result.ImageFileFormat, D3DX10_IFF_PNG);
            assert_eq!((buf[0], buf[buf.len() - 1]), (0xa5, 0xa5));
            assert_eq!(create(proc, null_mut()), S_OK);
            assert_eq!(destroy(proc), S_OK);
            assert_eq!(process(proc, data, PNG.len()), E_INVALIDARG);
            assert_eq!(create(proc, null_mut()), E_INVALIDARG);
            assert_eq!(destroy(proc), E_INVALIDARG);
            assert_eq!(
                create_async_texture_info_processor(null_mut(), &mut proc),
                S_OK
            );
            assert_eq!(destroy(proc), S_OK);

            // The output address is deferred until Process, not dereferenced
            // when the processor is created.
            assert_eq!(
                create_async_texture_info_processor(usize::MAX as _, &mut proc),
                S_OK
            );
            assert_eq!(process(proc, data, PNG.len()), E_INVALIDARG);
            assert_eq!(destroy(proc), S_OK);
            assert_eq!(
                create_async_texture_info_processor(info, usize::MAX as _),
                E_INVALIDARG
            );
        }
    }

    #[test]
    fn final_release_inside_process_drains_once_outside_the_callback() {
        #[repr(C)]
        struct Probe {
            table: *const usize,
            pump: PThreadPump,
            events: u32,
        }

        unsafe extern "win64" fn process(this: *mut Probe, _: *mut c_void, size: usize) -> HRESULT {
            if size != PNG.len() {
                return E_FAIL;
            }
            (*this).events = 1;
            if pump_release((*this).pump) != 0 {
                return E_FAIL;
            }
            (*this).events = (*this).events * 10 + 2;
            S_OK
        }

        unsafe extern "win64" fn create(this: *mut Probe, _: *mut *mut c_void) -> HRESULT {
            (*this).events = 9;
            E_FAIL
        }

        unsafe extern "win64" fn destroy(this: *mut Probe) -> HRESULT {
            // The public handle has already been removed. Calling back
            // into the registry here must neither deadlock nor revive it.
            if pump_add_ref((*this).pump) != 0 {
                return E_FAIL;
            }
            (*this).events = (*this).events * 10 + 3;
            S_OK
        }

        static TABLE: OnceLock<[usize; 3]> = OnceLock::new();
        let table = register_vtable_once(&TABLE, || {
            [
                process as *const () as usize,
                create as *const () as usize,
                destroy as *const () as usize,
            ]
        });
        unsafe {
            let mut pump = null_mut();
            let mut loader = null_mut();
            assert_eq!(create_thread_pump(1, 1, &mut pump), S_OK);
            assert_eq!(
                create_async_memory_loader(PNG.as_ptr().cast(), PNG.len(), &mut loader),
                S_OK
            );
            let mut probe = Probe {
                table,
                pump,
                events: 0,
            };
            let processor = std::ptr::from_mut(&mut probe).cast();
            assert_eq!(
                pump_add_work_item(pump, loader, processor, null_mut(), null_mut()),
                S_OK
            );
            assert_eq!(probe.events, 123);
            assert_eq!(pump_wait_for_all_items(pump), E_INVALIDARG);
            assert_eq!(texture::invoke_loader_load(loader), None);
        }
    }

    #[test]
    fn pump_revalidates_delayed_outputs_and_drains_items() {
        unsafe {
            let mut pump = null_mut();
            assert_eq!(create_thread_pump(1, 1, &mut pump), S_OK);
            for revoke_object in [true, false] {
                let mut info = D3DX10_IMAGE_INFO::default();
                let mut proc = null_mut();
                let mut loader = null_mut();
                let mut obj = null_mut();
                let mut bytes = [0x5au8; 6];
                let result = bytes.as_mut_ptr().add(1).cast::<HRESULT>();
                assert_eq!(
                    create_async_memory_loader(PNG.as_ptr().cast(), PNG.len(), &mut loader),
                    S_OK
                );
                assert_eq!(
                    create_async_texture_info_processor(&mut info, &mut proc),
                    S_OK
                );
                // Invalid submission does not take ownership.
                assert_eq!(
                    pump_add_work_item(pump, loader, proc, usize::MAX as _, &mut obj),
                    E_INVALIDARG
                );
                assert_eq!(
                    pump_add_work_item(
                        pump,
                        loader,
                        proc,
                        std::ptr::addr_of_mut!(obj).cast(),
                        &mut obj
                    ),
                    E_INVALIDARG
                );
                assert_eq!(pump_get_work_item_count(pump), 0);
                assert_eq!(
                    pump_add_work_item(pump, loader, proc, result, &mut obj),
                    S_OK
                );
                assert_eq!(info.Height, 7);
                assert_eq!(pump_get_work_item_count(pump), 1);
                // Model storage becoming inaccessible between enqueue and
                // WaitForAllItems without changing the process's page maps.
                {
                    let state = get_pump(pump).unwrap();
                    let mut queue = state.queue();
                    let item = queue.front_mut().unwrap();
                    if revoke_object {
                        item.obj_out = usize::MAX as _;
                    } else {
                        item.hr_out = usize::MAX as _;
                    }
                }
                assert_eq!(pump_wait_for_all_items(pump), S_OK);
                assert_eq!(pump_get_work_item_count(pump), 0);
                assert_eq!((bytes[0], bytes[5]), (0x5a, 0x5a));
                assert_eq!(
                    result.read_unaligned(),
                    if revoke_object {
                        E_INVALIDARG
                    } else {
                        0x5a5a_5a5a
                    }
                );
            }
            assert_eq!(pump_release(pump), 0);
        }
    }
}
