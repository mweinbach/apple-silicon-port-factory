// Ported from Wine 11.23 dlls/d3dx10_43/async.c & dlls/d3dx11_43/async.c (LGPL-2.1-or-later)
//! Shared async data loaders (`ID3DX10DataLoader` / `ID3DX11DataLoader`),
//! data processors (`ID3DX10DataProcessor` / `ID3DX11DataProcessor`),
//! and `ID3DX10ThreadPump` / `ID3DX11ThreadPump` COM implementation.

#![allow(non_camel_case_types, non_snake_case, dead_code)]

use crate::com::{
    com_add_ref, com_call_slot_raw, guid, qi_helper, register_vtable_once, write_null_out, ComObj,
    Guid,
};
use crate::misc::d3dx9_43::image::{
    parse_image_info, read_resource_a, read_resource_w, read_win_file_str, D3DX10_IMAGE_INFO,
};
use crate::strings::{from_ansi, from_wide};
use crate::types::{E_FAIL, E_INVALIDARG, HRESULT, S_OK};
use std::collections::VecDeque;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

pub const IID_ID3DX10ThreadPump: Guid = guid("c93fecfa-6967-478a-abbc-402d90621fcb");
pub const IID_ID3DX11ThreadPump: Guid = IID_ID3DX10ThreadPump;

// ============================================================================
// ID3DX10DataLoader / ID3DX11DataLoader (non-IUnknown 3-slot vtable)
// ============================================================================

enum LoaderSource {
    Memory { ptr: *const u8, len: usize },
    File { path: String },
    ResourceA { module: *mut c_void, name_is_int: bool, name_int: usize, name_str: String },
    ResourceW { module: *mut c_void, name_is_int: bool, name_int: usize, name_w: Vec<u16> },
}

#[repr(C)]
struct NativeDataLoader {
    vtbl: *const usize,
    source: LoaderSource,
    loaded: Option<Vec<u8>>,
    mem_ptr: *mut c_void,
    mem_size: usize,
}

unsafe extern "win64" fn loader_load(this: *mut c_void) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let obj = &mut *(this as *mut NativeDataLoader);
    match &obj.source {
        LoaderSource::Memory { ptr, len } => {
            obj.mem_ptr = *ptr as *mut c_void;
            obj.mem_size = *len;
            S_OK
        }
        LoaderSource::File { path } => match read_win_file_str(path) {
            Ok(bytes) => {
                obj.mem_size = bytes.len();
                obj.loaded = Some(bytes);
                obj.mem_ptr = obj.loaded.as_mut().unwrap().as_mut_ptr() as *mut c_void;
                S_OK
            }
            Err(_) => 0x8879_0002u32 as i32, // D3D10_ERROR_FILE_NOT_FOUND
        },
        LoaderSource::ResourceA { module, name_is_int, name_int, name_str } => {
            let name_ptr = if *name_is_int {
                *name_int as *const u8
            } else {
                name_str.as_ptr()
            };
            match read_resource_a(*module, name_ptr) {
                Ok(bytes) => {
                    obj.mem_size = bytes.len();
                    obj.loaded = Some(bytes);
                    obj.mem_ptr = obj.loaded.as_mut().unwrap().as_mut_ptr() as *mut c_void;
                    S_OK
                }
                Err(_) => E_FAIL,
            }
        }
        LoaderSource::ResourceW { module, name_is_int, name_int, name_w } => {
            let name_ptr = if *name_is_int {
                *name_int as *const u16
            } else {
                name_w.as_ptr()
            };
            match read_resource_w(*module, name_ptr) {
                Ok(bytes) => {
                    obj.mem_size = bytes.len();
                    obj.loaded = Some(bytes);
                    obj.mem_ptr = obj.loaded.as_mut().unwrap().as_mut_ptr() as *mut c_void;
                    S_OK
                }
                Err(_) => E_FAIL,
            }
        }
    }
}

unsafe extern "win64" fn loader_decompress(
    this: *mut c_void,
    out_data: *mut *mut c_void,
    out_size: *mut usize,
) -> HRESULT {
    if this.is_null() || out_data.is_null() || out_size.is_null() {
        return E_INVALIDARG;
    }
    let obj = &*(this as *mut NativeDataLoader);
    if matches!(obj.source, LoaderSource::Memory { .. }) {
        if let LoaderSource::Memory { ptr, len } = obj.source {
            out_data.write_unaligned(ptr as *mut c_void);
            out_size.write_unaligned(len);
            return S_OK;
        }
    }
    if obj.loaded.is_none() {
        return E_FAIL;
    }
    out_data.write_unaligned(obj.mem_ptr);
    out_size.write_unaligned(obj.mem_size);
    S_OK
}

unsafe extern "win64" fn loader_destroy(this: *mut c_void) -> HRESULT {
    if !this.is_null() {
        drop(Box::from_raw(this as *mut NativeDataLoader));
    }
    S_OK
}

fn native_loader_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 3]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            loader_load as *const () as usize,
            loader_decompress as *const () as usize,
            loader_destroy as *const () as usize,
        ]
    })
}

pub unsafe fn create_async_memory_loader(
    data: *const c_void,
    data_size: usize,
    out_loader: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_loader);
    if data.is_null() || out_loader.is_null() {
        return E_FAIL;
    }
    let obj = Box::into_raw(Box::new(NativeDataLoader {
        vtbl: native_loader_vtable(),
        source: LoaderSource::Memory {
            ptr: data as *const u8,
            len: data_size,
        },
        loaded: None,
        mem_ptr: data as *mut c_void,
        mem_size: data_size,
    }));
    out_loader.write_unaligned(obj as *mut c_void);
    S_OK
}

pub unsafe fn create_async_file_loader_a(
    filename: *const u8,
    out_loader: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_loader);
    if filename.is_null() || out_loader.is_null() {
        return E_FAIL;
    }
    let path = from_ansi(filename);
    let obj = Box::into_raw(Box::new(NativeDataLoader {
        vtbl: native_loader_vtable(),
        source: LoaderSource::File { path },
        loaded: None,
        mem_ptr: std::ptr::null_mut(),
        mem_size: 0,
    }));
    out_loader.write_unaligned(obj as *mut c_void);
    S_OK
}

pub unsafe fn create_async_file_loader_w(
    filename: *const u16,
    out_loader: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_loader);
    if filename.is_null() || out_loader.is_null() {
        return E_FAIL;
    }
    let path = from_wide(filename);
    let obj = Box::into_raw(Box::new(NativeDataLoader {
        vtbl: native_loader_vtable(),
        source: LoaderSource::File { path },
        loaded: None,
        mem_ptr: std::ptr::null_mut(),
        mem_size: 0,
    }));
    out_loader.write_unaligned(obj as *mut c_void);
    S_OK
}

pub unsafe fn create_async_resource_loader_a(
    module: *mut c_void,
    resource: *const u8,
    out_loader: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_loader);
    if resource.is_null() || out_loader.is_null() {
        return E_FAIL;
    }
    let addr = resource as usize;
    let is_int = (addr >> 16) == 0;
    let name_str = if is_int {
        String::new()
    } else {
        let mut s = from_ansi(resource);
        s.push('\0');
        s
    };
    let obj = Box::into_raw(Box::new(NativeDataLoader {
        vtbl: native_loader_vtable(),
        source: LoaderSource::ResourceA {
            module,
            name_is_int: is_int,
            name_int: addr,
            name_str,
        },
        loaded: None,
        mem_ptr: std::ptr::null_mut(),
        mem_size: 0,
    }));
    out_loader.write_unaligned(obj as *mut c_void);
    S_OK
}

pub unsafe fn create_async_resource_loader_w(
    module: *mut c_void,
    resource: *const u16,
    out_loader: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_loader);
    if resource.is_null() || out_loader.is_null() {
        return E_FAIL;
    }
    let addr = resource as usize;
    let is_int = (addr >> 16) == 0;
    let name_w = if is_int {
        Vec::new()
    } else {
        let mut v = Vec::new();
        let mut i = 0usize;
        loop {
            let c = resource.add(i).read_unaligned();
            v.push(c);
            if c == 0 {
                break;
            }
            i += 1;
        }
        v
    };
    let obj = Box::into_raw(Box::new(NativeDataLoader {
        vtbl: native_loader_vtable(),
        source: LoaderSource::ResourceW {
            module,
            name_is_int: is_int,
            name_int: addr,
            name_w,
        },
        loaded: None,
        mem_ptr: std::ptr::null_mut(),
        mem_size: 0,
    }));
    out_loader.write_unaligned(obj as *mut c_void);
    S_OK
}

// ============================================================================
// ID3DX10DataProcessor for Texture Info (non-IUnknown 3-slot vtable)
// ============================================================================

#[repr(C)]
struct NativeInfoProcessor {
    vtbl: *const usize,
    info_out: *mut D3DX10_IMAGE_INFO,
}

unsafe extern "win64" fn info_proc_process(
    this: *mut c_void,
    data: *mut c_void,
    size: usize,
) -> HRESULT {
    if this.is_null() || data.is_null() || size == 0 {
        return E_FAIL;
    }
    let obj = &*(this as *mut NativeInfoProcessor);
    let slice = std::slice::from_raw_parts(data as *const u8, size);
    match parse_image_info(slice).and_then(|p| p.to_d3dx10()) {
        Ok(info) => {
            if !obj.info_out.is_null() {
                obj.info_out.write_unaligned(info);
            }
            S_OK
        }
        Err(_) => E_FAIL,
    }
}

unsafe extern "win64" fn info_proc_create_device_object(
    _this: *mut c_void,
    _out_obj: *mut *mut c_void,
) -> HRESULT {
    S_OK
}

unsafe extern "win64" fn info_proc_destroy(this: *mut c_void) -> HRESULT {
    if !this.is_null() {
        drop(Box::from_raw(this as *mut NativeInfoProcessor));
    }
    S_OK
}

fn native_info_processor_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 3]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            info_proc_process as *const () as usize,
            info_proc_create_device_object as *const () as usize,
            info_proc_destroy as *const () as usize,
        ]
    })
}

pub unsafe fn create_async_texture_info_processor(
    info: *mut D3DX10_IMAGE_INFO,
    out_proc: *mut *mut c_void,
) -> HRESULT {
    write_null_out(out_proc);
    if out_proc.is_null() {
        return E_INVALIDARG;
    }
    let obj = Box::into_raw(Box::new(NativeInfoProcessor {
        vtbl: native_info_processor_vtable(),
        info_out: info,
    }));
    out_proc.write_unaligned(obj as *mut c_void);
    S_OK
}

// ============================================================================
// Host-safe Loader/Processor Dispatch (never feeds host fns to call_guest*)
// ============================================================================

unsafe fn is_native_loader(loader: *mut c_void) -> bool {
    !loader.is_null() && std::ptr::read_unaligned(loader as *const *const usize) == native_loader_vtable()
}

unsafe fn is_native_info_proc(proc_ptr: *mut c_void) -> bool {
    !proc_ptr.is_null()
        && std::ptr::read_unaligned(proc_ptr as *const *const usize) == native_info_processor_vtable()
}

unsafe fn invoke_loader_load(loader: *mut c_void) -> HRESULT {
    if is_native_loader(loader) {
        loader_load(loader)
    } else {
        com_call_slot_raw(loader, 0, &[]).unwrap_or(E_FAIL as u64) as HRESULT
    }
}

unsafe fn invoke_loader_decompress(
    loader: *mut c_void,
    out_data: *mut *mut c_void,
    out_size: *mut usize,
) -> HRESULT {
    if is_native_loader(loader) {
        loader_decompress(loader, out_data, out_size)
    } else {
        com_call_slot_raw(loader, 1, &[out_data as u64, out_size as u64])
            .unwrap_or(E_FAIL as u64) as HRESULT
    }
}

unsafe fn invoke_loader_destroy(loader: *mut c_void) -> HRESULT {
    if loader.is_null() {
        return S_OK;
    }
    if is_native_loader(loader) {
        loader_destroy(loader)
    } else {
        com_call_slot_raw(loader, 2, &[]).unwrap_or(S_OK as u64) as HRESULT
    }
}

unsafe fn invoke_proc_process(
    proc_ptr: *mut c_void,
    data: *mut c_void,
    size: usize,
) -> HRESULT {
    if is_native_info_proc(proc_ptr) {
        info_proc_process(proc_ptr, data, size)
    } else {
        com_call_slot_raw(proc_ptr, 0, &[data as u64, size as u64])
            .unwrap_or(E_FAIL as u64) as HRESULT
    }
}

unsafe fn invoke_proc_create_device_object(
    proc_ptr: *mut c_void,
    out_obj: *mut *mut c_void,
) -> HRESULT {
    if is_native_info_proc(proc_ptr) {
        info_proc_create_device_object(proc_ptr, out_obj)
    } else {
        com_call_slot_raw(proc_ptr, 1, &[out_obj as u64]).unwrap_or(E_FAIL as u64) as HRESULT
    }
}

unsafe fn invoke_proc_destroy(proc_ptr: *mut c_void) -> HRESULT {
    if proc_ptr.is_null() {
        return S_OK;
    }
    if is_native_info_proc(proc_ptr) {
        info_proc_destroy(proc_ptr)
    } else {
        com_call_slot_raw(proc_ptr, 2, &[]).unwrap_or(S_OK as u64) as HRESULT
    }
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

struct ThreadPumpInner {
    device_queue: Mutex<VecDeque<WorkItem>>,
}

type PThreadPump = *mut ComObj<ThreadPumpInner>;

unsafe extern "win64" fn pump_qi(
    this: PThreadPump,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    static IIDS: [Guid; 1] = [IID_ID3DX10ThreadPump];
    qi_helper(this, riid, ppv, &IIDS)
}

unsafe extern "win64" fn pump_release(this: PThreadPump) -> u32 {
    if this.is_null() {
        return 0;
    }
    let prev = (*this).refs.fetch_sub(1, std::sync::atomic::Ordering::AcqRel);
    if prev <= 1 {
        let _ = pump_purge_all_items(this);
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn pump_add_work_item(
    this: PThreadPump,
    loader: *mut c_void,
    processor: *mut c_void,
    hr_out: *mut HRESULT,
    obj_out: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || loader.is_null() || processor.is_null() {
        return E_INVALIDARG;
    }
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
        if !hr_out.is_null() {
            hr_out.write_unaligned(hr);
        }
        let _ = invoke_loader_destroy(loader);
        let _ = invoke_proc_destroy(processor);
        return S_OK;
    }
    let obj = ComObj::inner(this);
    if let Ok(mut q) = obj.device_queue.lock() {
        q.push_back(WorkItem {
            loader,
            processor,
            hr_out,
            obj_out,
        });
    }
    S_OK
}

unsafe extern "win64" fn pump_get_work_item_count(this: PThreadPump) -> u32 {
    if this.is_null() {
        return 0;
    }
    let obj = ComObj::inner(this);
    obj.device_queue.lock().map(|q| q.len() as u32).unwrap_or(0)
}

unsafe fn finish_device_item(item: WorkItem) {
    let mut local_obj: *mut c_void = std::ptr::null_mut();
    let target = if item.obj_out.is_null() {
        &mut local_obj as *mut *mut c_void
    } else {
        item.obj_out
    };
    let hr = invoke_proc_create_device_object(item.processor, target);
    if !item.hr_out.is_null() {
        item.hr_out.write_unaligned(hr);
    }
    let _ = invoke_loader_destroy(item.loader);
    let _ = invoke_proc_destroy(item.processor);
}

unsafe extern "win64" fn pump_wait_for_all_items(this: PThreadPump) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let obj = ComObj::inner(this);
    loop {
        let next = obj.device_queue.lock().ok().and_then(|mut q| q.pop_front());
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
    let obj = ComObj::inner(this);
    for _ in 0..count {
        let next = obj.device_queue.lock().ok().and_then(|mut q| q.pop_front());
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
    let obj = ComObj::inner(this);
    let items: Vec<WorkItem> = obj
        .device_queue
        .lock()
        .map(|mut q| q.drain(..).collect())
        .unwrap_or_default();
    for item in items {
        let _ = invoke_loader_destroy(item.loader);
        let _ = invoke_proc_destroy(item.processor);
    }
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
    let obj = ComObj::inner(this);
    let dev_cnt = obj.device_queue.lock().map(|q| q.len() as u32).unwrap_or(0);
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
            com_add_ref::<ThreadPumpInner> as *const () as usize,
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
    write_null_out(out_pump);
    if out_pump.is_null() || io_threads >= 1024 || proc_threads >= 1024 {
        return E_FAIL;
    }
    let ptr = ComObj::new(
        thread_pump_vtable(),
        ThreadPumpInner {
            device_queue: Mutex::new(VecDeque::new()),
        },
    ) as *mut c_void;
    out_pump.write_unaligned(ptr);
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
    if !pump.is_null()
        && std::ptr::read_unaligned(pump as *const *const usize) == thread_pump_vtable()
    {
        pump_add_work_item(pump as PThreadPump, loader, processor, hr_out, obj_out)
    } else {
        com_call_slot_raw(
            pump,
            3,
            &[
                loader as u64,
                processor as u64,
                hr_out as u64,
                obj_out as u64,
            ],
        )
        .unwrap_or(E_FAIL as u64) as HRESULT
    }
}
