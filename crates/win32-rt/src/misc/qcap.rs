// Ported from Wine 11.23 dlls/qcap/ (LGPL-2.1-or-later)
//! `qcap.dll`: DirectShow Capture Graph Builder (`CLSID_CaptureGraphBuilder`,
//! `CLSID_CaptureGraphBuilder2`), AVI Mux (`CLSID_AviDest`), File Writer
//! (`CLSID_FileWriter`), Smart Tee (`CLSID_SmartTee`), AVI Compressor
//! (`CLSID_AVICo`), Audio Record (`CLSID_AudioRecord`), and VFW Capture (`CLSID_VfwCapture`).

#![allow(non_upper_case_globals)]

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_call_slot, com_release, guid,
    qi_helper, read_guid, register_vtable_once, warn_qi_failed_once, write_guid, write_null_out,
    ComObj, Guid, IID_IClassFactory, IID_IPersist, IID_IUnknown,
};
use crate::misc::quartz::abi::{
    alloc_cotask_wide, encode_fixed_wide, AmMediaType, FilterInfo, OwnedMediaType,
    CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, CLSID_FilterGraph, IID_IBaseFilter,
    IID_IFileSinkFilter, IID_IFileSinkFilter2, IID_IGraphBuilder, IID_IMediaFilter,
    MAX_FILTER_NAME, PINDIR_INPUT, PINDIR_OUTPUT, STATE_PAUSED, STATE_RUNNING, STATE_STOPPED,
    VFW_E_NOT_FOUND,
};
use crate::misc::quartz::filters::{create_enum_pins, create_pin, create_standard_filter};
use crate::strings::from_wide;
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs & IIDs (qcap_classes.idl / axextend.idl)
// ---------------------------------------------------------------------------

pub const CLSID_AudioRecord: Guid = guid("e30629d2-27e5-11ce-875d-00608cb78066");
pub const CLSID_AVICo: Guid = guid("d76e2820-1563-11cf-ac98-00aa004c0fa9");
pub const CLSID_AviDest: Guid = guid("e2510970-f137-11ce-8b67-00aa00a3f1a6");
pub const CLSID_CaptureGraphBuilder: Guid = guid("bf87b6e0-8c27-11d0-b3f0-00aa003761c5");
pub const CLSID_CaptureGraphBuilder2: Guid = guid("bf87b6e1-8c27-11d0-b3f0-00aa003761c5");
pub const CLSID_FileWriter: Guid = guid("8596e5f0-0da5-11d0-bd21-00a0c911ce86");
pub const CLSID_SmartTee: Guid = guid("cc58e280-8aa1-11d1-b3f1-00aa003761c5");
pub const CLSID_VfwCapture: Guid = guid("1b544c22-fd0b-11ce-8c63-00aa0044b51e");

pub const IID_ICaptureGraphBuilder: Guid = guid("bf87b6e0-8c27-11d0-b3f0-00aa003761c5");
pub const IID_ICaptureGraphBuilder2: Guid = guid("93e5a4e0-2d50-11d2-abfa-00a0c9c6e38d");
pub const IID_IConfigAviMux: Guid = guid("5acd6aa0-f482-11ce-8b67-00aa00a3f1a6");
pub const IID_IConfigInterleaving: Guid = guid("bee3d220-157b-11d0-bd23-00a0c911ce86");

// ---------------------------------------------------------------------------
// CLSID_CaptureGraphBuilder / CLSID_CaptureGraphBuilder2
// ---------------------------------------------------------------------------

struct CaptureGraphState {
    graph: usize, // AddRef'd IGraphBuilder*
}

#[repr(C)]
struct CaptureGraphObj {
    vtbl_cgb2: *const usize,
    vtbl_cgb1: *const usize,
    refs: AtomicU32,
    state: Mutex<CaptureGraphState>,
}

const CGB_OFF_1: usize = std::mem::offset_of!(CaptureGraphObj, vtbl_cgb1);

#[inline]
unsafe fn cgb_from_off<'a>(this: usize, off: usize) -> Option<&'a CaptureGraphObj> {
    if this < off || this - off == 0 {
        None
    } else {
        Some(&*((this - off) as *const CaptureGraphObj))
    }
}

unsafe fn cgb_qi_inner(obj: &CaptureGraphObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let base = obj as *const CaptureGraphObj as usize;
    if iid == IID_IUnknown || iid == IID_ICaptureGraphBuilder2 {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, base as *mut c_void);
        S_OK
    } else if iid == IID_ICaptureGraphBuilder {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, (base + CGB_OFF_1) as *mut c_void);
        S_OK
    } else {
        warn_qi_failed_once("CaptureGraphBuilder", &iid);
        E_NOINTERFACE
    }
}

unsafe fn cgb_release_inner(base_ptr: *mut CaptureGraphObj) -> u32 {
    if base_ptr.is_null() {
        return 0;
    }
    let prev = (*base_ptr).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let g = std::mem::replace(
            &mut (*base_ptr).state.lock().unwrap_or_else(|e| e.into_inner()).graph,
            0,
        );
        if g != 0 {
            com_call_release(g as *mut c_void);
        }
        drop(Box::from_raw(base_ptr));
        0
    } else {
        prev - 1
    }
}

unsafe fn cgb_ensure_graph(obj: &CaptureGraphObj) -> Result<*mut c_void, HRESULT> {
    let existing = obj.state.lock().unwrap_or_else(|e| e.into_inner()).graph;
    if existing != 0 {
        com_call_add_ref(existing as *mut c_void);
        return Ok(existing as *mut c_void);
    }
    let mut fg: *mut c_void = std::ptr::null_mut();
    let hr = crate::misc::quartz::create_instance(
        &CLSID_FilterGraph,
        &IID_IGraphBuilder,
        std::ptr::null_mut(),
        &mut fg,
    )
    .unwrap_or(E_FAIL);
    if hr < 0 || fg.is_null() {
        return Err(if hr < 0 { hr } else { E_FAIL });
    }
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.graph == 0 {
        st.graph = fg as usize;
        drop(st);
        com_call_add_ref(fg);
        Ok(fg)
    } else {
        let cur = st.graph;
        drop(st);
        com_call_release(fg);
        com_call_add_ref(cur as *mut c_void);
        Ok(cur as *mut c_void)
    }
}

unsafe fn cgb_set_filtergraph_inner(obj: &CaptureGraphObj, pfg: *mut c_void) -> HRESULT {
    if pfg.is_null() {
        return E_POINTER;
    }
    let mut gb: *mut c_void = std::ptr::null_mut();
    let hr = com_call_qi(pfg, &IID_IGraphBuilder, &mut gb);
    if hr < 0 || gb.is_null() {
        return E_INVALIDARG;
    }
    let old = {
        let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut st.graph, gb as usize)
    };
    if old != 0 {
        com_call_release(old as *mut c_void);
    }
    S_OK
}

unsafe fn cgb_get_filtergraph_inner(obj: &CaptureGraphObj, ppfg: *mut *mut c_void) -> HRESULT {
    if ppfg.is_null() {
        return E_POINTER;
    }
    write_null_out(ppfg);
    let g = obj.state.lock().unwrap_or_else(|e| e.into_inner()).graph;
    if g == 0 {
        return E_FAIL;
    }
    com_call_add_ref(g as *mut c_void);
    std::ptr::write_unaligned(ppfg, g as *mut c_void);
    S_OK
}

unsafe fn cgb_set_output_file_name_inner(
    obj: &CaptureGraphObj,
    _p_type: *const Guid,
    lpstr_file: LPCWSTR,
    ppf: *mut *mut c_void,
    pp_sink: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppf);
    write_null_out(pp_sink);
    if lpstr_file.is_null() {
        return E_POINTER;
    }
    let fg = match cgb_ensure_graph(obj) {
        Ok(g) => g,
        Err(hr) => return hr,
    };
    let mut mux: *mut c_void = std::ptr::null_mut();
    let hr = create_avi_mux(&IID_IBaseFilter, &mut mux);
    if hr < 0 {
        com_call_release(fg);
        return hr;
    }
    let mut writer: *mut c_void = std::ptr::null_mut();
    let whr = create_file_writer(&IID_IBaseFilter, &mut writer);
    if whr < 0 {
        com_call_release(mux);
        com_call_release(fg);
        return whr;
    }
    let mut sink: *mut c_void = std::ptr::null_mut();
    let shr = com_call_qi(writer, &IID_IFileSinkFilter, &mut sink);
    if shr >= 0 && !sink.is_null() {
        // IFileSinkFilter::SetFileName = slot 3
        let _ = com_call_slot(sink, 3, lpstr_file as u64, 0, 0);
    }
    let mux_name: Vec<u16> = "AVI Mux\0".encode_utf16().collect();
    let wr_name: Vec<u16> = "File Writer\0".encode_utf16().collect();
    let _ = com_call_slot(fg, 3, mux as u64, mux_name.as_ptr() as u64, 0);
    let _ = com_call_slot(fg, 3, writer as u64, wr_name.as_ptr() as u64, 0);
    com_call_release(writer);
    com_call_release(fg);

    if !ppf.is_null() {
        std::ptr::write_unaligned(ppf, mux);
    } else {
        com_call_release(mux);
    }
    if !pp_sink.is_null() {
        std::ptr::write_unaligned(pp_sink, sink);
    } else if !sink.is_null() {
        com_call_release(sink);
    }
    S_OK
}

unsafe fn cgb_alloc_cap_file_inner(lpstr: LPCWSTR, size: u64) -> HRESULT {
    if lpstr.is_null() {
        return E_POINTER;
    }
    let win_path = from_wide(lpstr);
    let Some(host_path) = crate::path::to_host(&win_path) else {
        return E_FAIL;
    };
    if crate::path::is_protected_host_write(&host_path) {
        return E_FAIL;
    }
    if let Some(parent) = host_path.parent() {
        if !parent.as_os_str().is_empty() {
            let _ = std::fs::create_dir_all(parent);
        }
    }
    let Ok(f) = std::fs::File::create(&host_path) else {
        return E_FAIL;
    };
    if f.set_len(size).is_err() {
        return E_FAIL;
    }
    S_OK
}

unsafe extern "win64" fn cgb2_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = cgb_from_off(this, 0) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    cgb_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn cgb2_add_ref(this: usize) -> u32 {
    let Some(obj) = cgb_from_off(this, 0) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn cgb2_release(this: usize) -> u32 {
    cgb_release_inner(this as *mut CaptureGraphObj)
}

unsafe extern "win64" fn cgb2_set_filtergraph(this: usize, pfg: *mut c_void) -> HRESULT {
    let Some(obj) = cgb_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    cgb_set_filtergraph_inner(obj, pfg)
}

unsafe extern "win64" fn cgb2_get_filtergraph(this: usize, ppfg: *mut *mut c_void) -> HRESULT {
    let Some(obj) = cgb_from_off(this, 0) else {
        write_null_out(ppfg);
        return E_INVALIDARG;
    };
    cgb_get_filtergraph_inner(obj, ppfg)
}

unsafe extern "win64" fn cgb2_set_output_file_name(
    this: usize,
    p_type: *const Guid,
    lpstr_file: LPCWSTR,
    ppf: *mut *mut c_void,
    pp_sink: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = cgb_from_off(this, 0) else {
        write_null_out(ppf);
        write_null_out(pp_sink);
        return E_INVALIDARG;
    };
    cgb_set_output_file_name_inner(obj, p_type, lpstr_file, ppf, pp_sink)
}

unsafe extern "win64" fn cgb2_find_interface(
    this: usize,
    _p_category: *const Guid,
    _p_type: *const Guid,
    pf: *mut c_void,
    riid: *const Guid,
    ppint: *mut *mut c_void,
) -> HRESULT {
    if ppint.is_null() {
        return E_POINTER;
    }
    write_null_out(ppint);
    if cgb_from_off(this, 0).is_none() || pf.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    com_call_qi(pf, &iid, ppint)
}

unsafe extern "win64" fn cgb2_render_stream(
    this: usize,
    _p_category: *const Guid,
    _p_type: *const Guid,
    _p_source: *mut c_void,
    _pf_compressor: *mut c_void,
    _pf_renderer: *mut c_void,
) -> HRESULT {
    if cgb_from_off(this, 0).is_none() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn cgb2_control_stream(
    this: usize,
    _p_category: *const Guid,
    _p_type: *const Guid,
    _p_filter: *mut c_void,
    _pstart: *const i64,
    _pstop: *const i64,
    _start_cookie: u16,
    _stop_cookie: u16,
) -> HRESULT {
    if cgb_from_off(this, 0).is_none() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn cgb2_alloc_cap_file(this: usize, lpstr: LPCWSTR, size: u64) -> HRESULT {
    if cgb_from_off(this, 0).is_none() {
        return E_INVALIDARG;
    }
    cgb_alloc_cap_file_inner(lpstr, size)
}

unsafe extern "win64" fn cgb2_copy_capture_file(
    this: usize,
    old_path: LPCWSTR,
    new_path: LPCWSTR,
    _allow_esc: i32,
    _callback: *mut c_void,
) -> HRESULT {
    if cgb_from_off(this, 0).is_none() || old_path.is_null() || new_path.is_null() {
        return E_INVALIDARG;
    }
    let Some(src) = crate::path::to_host(&from_wide(old_path)) else {
        return E_FAIL;
    };
    let Some(dst) = crate::path::to_host(&from_wide(new_path)) else {
        return E_FAIL;
    };
    if crate::path::is_protected_host_write(&dst) {
        return E_FAIL;
    }
    if std::fs::copy(&src, &dst).is_ok() { S_OK } else { E_FAIL }
}

unsafe extern "win64" fn cgb2_find_pin(
    this: usize,
    _p_source: *mut c_void,
    _pindir: u32,
    _p_category: *const Guid,
    _p_type: *const Guid,
    _unconnected: BOOL,
    _num: i32,
    pp_pin: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_pin);
    if cgb_from_off(this, 0).is_none() {
        return E_INVALIDARG;
    }
    E_FAIL
}

// ICaptureGraphBuilder (v1) forwarding slots
unsafe extern "win64" fn cgb1_qi(this: usize, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    let Some(obj) = cgb_from_off(this, CGB_OFF_1) else {
        write_null_out(ppv);
        return E_INVALIDARG;
    };
    cgb_qi_inner(obj, riid, ppv)
}

unsafe extern "win64" fn cgb1_add_ref(this: usize) -> u32 {
    let Some(obj) = cgb_from_off(this, CGB_OFF_1) else {
        return 0;
    };
    obj.refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn cgb1_release(this: usize) -> u32 {
    if this < CGB_OFF_1 {
        return 0;
    }
    cgb_release_inner((this - CGB_OFF_1) as *mut CaptureGraphObj)
}

unsafe extern "win64" fn cgb1_set_filtergraph(this: usize, pfg: *mut c_void) -> HRESULT {
    let Some(obj) = cgb_from_off(this, CGB_OFF_1) else {
        return E_INVALIDARG;
    };
    cgb_set_filtergraph_inner(obj, pfg)
}

unsafe extern "win64" fn cgb1_get_filtergraph(this: usize, ppfg: *mut *mut c_void) -> HRESULT {
    let Some(obj) = cgb_from_off(this, CGB_OFF_1) else {
        write_null_out(ppfg);
        return E_INVALIDARG;
    };
    cgb_get_filtergraph_inner(obj, ppfg)
}

unsafe extern "win64" fn cgb1_set_output_file_name(
    this: usize,
    p_type: *const Guid,
    lpstr_file: LPCWSTR,
    ppf: *mut *mut c_void,
    pp_sink: *mut *mut c_void,
) -> HRESULT {
    let Some(obj) = cgb_from_off(this, CGB_OFF_1) else {
        write_null_out(ppf);
        write_null_out(pp_sink);
        return E_INVALIDARG;
    };
    cgb_set_output_file_name_inner(obj, p_type, lpstr_file, ppf, pp_sink)
}

unsafe extern "win64" fn cgb1_find_interface(
    this: usize,
    _p_category: *const Guid,
    pf: *mut c_void,
    riid: *const Guid,
    ppint: *mut *mut c_void,
) -> HRESULT {
    if ppint.is_null() {
        return E_POINTER;
    }
    write_null_out(ppint);
    if cgb_from_off(this, CGB_OFF_1).is_none() || pf.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    com_call_qi(pf, &iid, ppint)
}

unsafe extern "win64" fn cgb1_render_stream(
    this: usize,
    _p_category: *const Guid,
    _p_source: *mut c_void,
    _pf_comp: *mut c_void,
    _pf_rend: *mut c_void,
) -> HRESULT {
    if cgb_from_off(this, CGB_OFF_1).is_none() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn cgb1_control_stream(
    this: usize,
    _p_category: *const Guid,
    _p_filter: *mut c_void,
    _pstart: *const i64,
    _pstop: *const i64,
    _sc: u16,
    _ec: u16,
) -> HRESULT {
    if cgb_from_off(this, CGB_OFF_1).is_none() {
        return E_INVALIDARG;
    }
    S_OK
}

unsafe extern "win64" fn cgb1_alloc_cap_file(this: usize, lpstr: LPCWSTR, size: u64) -> HRESULT {
    if cgb_from_off(this, CGB_OFF_1).is_none() {
        return E_INVALIDARG;
    }
    cgb_alloc_cap_file_inner(lpstr, size)
}

unsafe extern "win64" fn cgb1_copy_capture_file(
    this: usize,
    old_p: LPCWSTR,
    new_p: LPCWSTR,
    allow_esc: i32,
    cb: *mut c_void,
) -> HRESULT {
    if cgb_from_off(this, CGB_OFF_1).is_none() {
        return E_INVALIDARG;
    }
    cgb2_copy_capture_file(this - CGB_OFF_1, old_p, new_p, allow_esc, cb)
}

fn cgb2_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 12]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cgb2_qi as *const () as usize,
            cgb2_add_ref as *const () as usize,
            cgb2_release as *const () as usize,
            cgb2_set_filtergraph as *const () as usize,
            cgb2_get_filtergraph as *const () as usize,
            cgb2_set_output_file_name as *const () as usize,
            cgb2_find_interface as *const () as usize,
            cgb2_render_stream as *const () as usize,
            cgb2_control_stream as *const () as usize,
            cgb2_alloc_cap_file as *const () as usize,
            cgb2_copy_capture_file as *const () as usize,
            cgb2_find_pin as *const () as usize,
        ]
    })
}

fn cgb1_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cgb1_qi as *const () as usize,
            cgb1_add_ref as *const () as usize,
            cgb1_release as *const () as usize,
            cgb1_set_filtergraph as *const () as usize,
            cgb1_get_filtergraph as *const () as usize,
            cgb1_set_output_file_name as *const () as usize,
            cgb1_find_interface as *const () as usize,
            cgb1_render_stream as *const () as usize,
            cgb1_control_stream as *const () as usize,
            cgb1_alloc_cap_file as *const () as usize,
            cgb1_copy_capture_file as *const () as usize,
        ]
    })
}

unsafe fn create_capture_graph_builder(iid: &Guid, out: *mut *mut c_void) -> HRESULT {
    let obj = Box::into_raw(Box::new(CaptureGraphObj {
        vtbl_cgb2: cgb2_vtable(),
        vtbl_cgb1: cgb1_vtable(),
        refs: AtomicU32::new(1),
        state: Mutex::new(CaptureGraphState { graph: 0 }),
    }));
    let hr = cgb_qi_inner(&*obj, iid, out);
    cgb_release_inner(obj);
    hr
}

// ---------------------------------------------------------------------------
// CLSID_FileWriter (IBaseFilter + IFileSinkFilter2) & CLSID_AviDest (+ IConfigAviMux/Interleaving)
// ---------------------------------------------------------------------------

struct SinkFilterState {
    clsid: Guid,
    name: String,
    state: i32,
    graph: usize,
    clock: usize,
    pins: Vec<(String, usize)>,
    // IFileSinkFilter2
    file_name: Option<String>,
    media_type: OwnedMediaType,
    sink_mode: u32,
    // IConfigAviMux & IConfigInterleaving
    master_stream: i32,
    compat_index: BOOL,
    interleave_mode: i32,
    interleave_time: i64,
    preroll_time: i64,
}

#[repr(C)]
struct QcapFilterObj {
    vtbl_filter: *const usize,
    vtbl_sink: *const usize,
    vtbl_mux: *const usize,
    vtbl_interleave: *const usize,
    refs: AtomicU32,
    is_file_writer: bool,
    is_avi_mux: bool,
    state: Mutex<SinkFilterState>,
}

const QF_OFF_SINK: usize = std::mem::offset_of!(QcapFilterObj, vtbl_sink);
const QF_OFF_MUX: usize = std::mem::offset_of!(QcapFilterObj, vtbl_mux);
const QF_OFF_INTER: usize = std::mem::offset_of!(QcapFilterObj, vtbl_interleave);

#[inline]
unsafe fn qf_from_off<'a>(this: usize, off: usize) -> Option<&'a QcapFilterObj> {
    if this < off || this - off == 0 {
        None
    } else {
        Some(&*((this - off) as *const QcapFilterObj))
    }
}

unsafe fn qf_qi_inner(obj: &QcapFilterObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let base = obj as *const QcapFilterObj as usize;
    if iid == IID_IUnknown || iid == IID_IPersist || iid == IID_IMediaFilter || iid == IID_IBaseFilter
    {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, base as *mut c_void);
        S_OK
    } else if obj.is_file_writer && (iid == IID_IFileSinkFilter || iid == IID_IFileSinkFilter2) {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, (base + QF_OFF_SINK) as *mut c_void);
        S_OK
    } else if obj.is_avi_mux && iid == IID_IConfigAviMux {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, (base + QF_OFF_MUX) as *mut c_void);
        S_OK
    } else if obj.is_avi_mux && iid == IID_IConfigInterleaving {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, (base + QF_OFF_INTER) as *mut c_void);
        S_OK
    } else {
        warn_qi_failed_once("QcapFilter", &iid);
        E_NOINTERFACE
    }
}

unsafe fn qf_release_inner(base_ptr: *mut QcapFilterObj) -> u32 {
    if base_ptr.is_null() {
        return 0;
    }
    let prev = (*base_ptr).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        let (clk, pins) = {
            let mut st = (*base_ptr).state.lock().unwrap_or_else(|e| e.into_inner());
            let c = std::mem::replace(&mut st.clock, 0);
            let p: Vec<usize> = st.pins.drain(..).map(|(_, x)| x).collect();
            (c, p)
        };
        if clk != 0 {
            com_call_release(clk as *mut c_void);
        }
        for p in pins {
            if p != 0 {
                crate::misc::quartz::filters::detach_pin_owner(p);
                com_call_release(p as *mut c_void);
            }
        }
        drop(Box::from_raw(base_ptr));
        0
    } else {
        prev - 1
    }
}

macro_rules! impl_qf_iunknown {
    ($qi:ident, $ar:ident, $rel:ident, $off:expr) => {
        unsafe extern "win64" fn $qi(
            this: usize,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            let Some(obj) = qf_from_off(this, $off) else {
                write_null_out(ppv);
                return E_INVALIDARG;
            };
            qf_qi_inner(obj, riid, ppv)
        }
        unsafe extern "win64" fn $ar(this: usize) -> u32 {
            let Some(obj) = qf_from_off(this, $off) else {
                return 0;
            };
            obj.refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn $rel(this: usize) -> u32 {
            let Some(base) = this.checked_sub($off) else {
                return 0;
            };
            qf_release_inner(base as *mut QcapFilterObj)
        }
    };
}

impl_qf_iunknown!(qf_qi, qf_add_ref, qf_release, 0);
impl_qf_iunknown!(qfs_qi, qfs_add_ref, qfs_release, QF_OFF_SINK);
impl_qf_iunknown!(qfm_qi, qfm_add_ref, qfm_release, QF_OFF_MUX);
impl_qf_iunknown!(qfi_qi, qfi_add_ref, qfi_release, QF_OFF_INTER);

// IBaseFilter methods
unsafe extern "win64" fn qf_get_class_id(this: usize, out: *mut Guid) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(obj) = qf_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    write_guid(out, obj.state.lock().unwrap_or_else(|e| e.into_inner()).clsid);
    S_OK
}

unsafe extern "win64" fn qf_stop(this: usize) -> HRESULT {
    let Some(obj) = qf_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).state = STATE_STOPPED;
    S_OK
}

unsafe extern "win64" fn qf_pause(this: usize) -> HRESULT {
    let Some(obj) = qf_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).state = STATE_PAUSED;
    S_OK
}

unsafe extern "win64" fn qf_run(this: usize, _t: i64) -> HRESULT {
    let Some(obj) = qf_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).state = STATE_RUNNING;
    S_OK
}

unsafe extern "win64" fn qf_get_state(this: usize, _to: u32, p: *mut i32) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    let Some(obj) = qf_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(p, obj.state.lock().unwrap_or_else(|e| e.into_inner()).state);
    S_OK
}

unsafe extern "win64" fn qf_set_sync_source(this: usize, clk: *mut c_void) -> HRESULT {
    let Some(obj) = qf_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    if !clk.is_null() {
        com_call_add_ref(clk);
    }
    let old = std::mem::replace(
        &mut obj.state.lock().unwrap_or_else(|e| e.into_inner()).clock,
        clk as usize,
    );
    if old != 0 {
        com_call_release(old as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn qf_get_sync_source(this: usize, pp: *mut *mut c_void) -> HRESULT {
    if pp.is_null() {
        return E_POINTER;
    }
    write_null_out(pp);
    let Some(obj) = qf_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let clk = obj.state.lock().unwrap_or_else(|e| e.into_inner()).clock;
    if clk != 0 {
        com_call_add_ref(clk as *mut c_void);
        std::ptr::write_unaligned(pp, clk as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn qf_enum_pins(this: usize, pp: *mut *mut c_void) -> HRESULT {
    if pp.is_null() {
        return E_POINTER;
    }
    write_null_out(pp);
    let Some(obj) = qf_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let pins: Vec<usize> = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pins
        .iter()
        .map(|(_, p)| *p)
        .collect();
    for &p in &pins {
        if p != 0 {
            com_call_add_ref(p as *mut c_void);
        }
    }
    std::ptr::write_unaligned(pp, create_enum_pins(pins));
    S_OK
}

unsafe extern "win64" fn qf_find_pin(this: usize, id: LPCWSTR, pp: *mut *mut c_void) -> HRESULT {
    if pp.is_null() || id.is_null() {
        write_null_out(pp);
        return E_POINTER;
    }
    write_null_out(pp);
    let Some(obj) = qf_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let want = from_wide(id);
    let found = obj
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pins
        .iter()
        .find(|(n, _)| n.eq_ignore_ascii_case(&want))
        .map(|(_, p)| *p);
    if let Some(p) = found {
        com_call_add_ref(p as *mut c_void);
        std::ptr::write_unaligned(pp, p as *mut c_void);
        S_OK
    } else {
        VFW_E_NOT_FOUND
    }
}

unsafe extern "win64" fn qf_query_filter_info(this: usize, p_info: *mut FilterInfo) -> HRESULT {
    if p_info.is_null() {
        return E_POINTER;
    }
    let Some(obj) = qf_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let (name, graph) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        (st.name.clone(), st.graph)
    };
    if graph != 0 {
        com_call_add_ref(graph as *mut c_void);
    }
    std::ptr::write_unaligned(
        p_info,
        FilterInfo {
            ach_name: encode_fixed_wide::<MAX_FILTER_NAME>(&name),
            p_graph: graph as *mut c_void,
        },
    );
    S_OK
}

unsafe extern "win64" fn qf_join_filter_graph(
    this: usize,
    p_graph: *mut c_void,
    p_name: LPCWSTR,
) -> HRESULT {
    let Some(obj) = qf_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.graph = p_graph as usize;
    if !p_name.is_null() {
        st.name = from_wide(p_name);
    }
    S_OK
}

unsafe extern "win64" fn qf_query_vendor_info(this: usize, p: *mut *mut u16) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    write_null_out(p);
    if qf_from_off(this, 0).is_none() {
        return E_INVALIDARG;
    }
    let s = alloc_cotask_wide("Microsoft Corporation");
    if s.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(p, s);
    S_OK
}

// IFileSinkFilter2 methods
unsafe extern "win64" fn qfs_set_file_name(
    this: usize,
    psz_file_name: LPCWSTR,
    pmt: *const AmMediaType,
) -> HRESULT {
    if psz_file_name.is_null() {
        return E_POINTER;
    }
    let Some(obj) = qf_from_off(this, QF_OFF_SINK) else {
        return E_INVALIDARG;
    };
    let name = from_wide(psz_file_name);
    let mt = OwnedMediaType::read_from(pmt);
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.file_name = Some(name);
    if let Some(m) = mt {
        st.media_type = m;
    }
    S_OK
}

unsafe extern "win64" fn qfs_get_cur_file(
    this: usize,
    ppsz_file_name: *mut *mut u16,
    pmt: *mut AmMediaType,
) -> HRESULT {
    if ppsz_file_name.is_null() {
        return E_POINTER;
    }
    write_null_out(ppsz_file_name);
    let Some(obj) = qf_from_off(this, QF_OFF_SINK) else {
        return E_INVALIDARG;
    };
    let (name_opt, mt) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        (st.file_name.clone(), st.media_type.clone())
    };
    if let Some(name) = name_opt {
        let ptr = alloc_cotask_wide(&name);
        if ptr.is_null() {
            return E_OUTOFMEMORY;
        }
        std::ptr::write_unaligned(ppsz_file_name, ptr);
    }
    if !pmt.is_null() {
        let hr = mt.write_to(pmt);
        if hr < 0 {
            return hr;
        }
    }
    S_OK
}

unsafe extern "win64" fn qfs_set_mode(this: usize, flags: u32) -> HRESULT {
    let Some(obj) = qf_from_off(this, QF_OFF_SINK) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).sink_mode = flags;
    S_OK
}

unsafe extern "win64" fn qfs_get_mode(this: usize, p_flags: *mut u32) -> HRESULT {
    if p_flags.is_null() {
        return E_POINTER;
    }
    let Some(obj) = qf_from_off(this, QF_OFF_SINK) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(
        p_flags,
        obj.state.lock().unwrap_or_else(|e| e.into_inner()).sink_mode,
    );
    S_OK
}

// IConfigAviMux methods
unsafe extern "win64" fn qfm_set_master_stream(this: usize, stream: i32) -> HRESULT {
    let Some(obj) = qf_from_off(this, QF_OFF_MUX) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).master_stream = stream;
    S_OK
}

unsafe extern "win64" fn qfm_get_master_stream(this: usize, p_stream: *mut i32) -> HRESULT {
    if p_stream.is_null() {
        return E_POINTER;
    }
    let Some(obj) = qf_from_off(this, QF_OFF_MUX) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(
        p_stream,
        obj.state.lock().unwrap_or_else(|e| e.into_inner()).master_stream,
    );
    S_OK
}

unsafe extern "win64" fn qfm_set_compat_index(this: usize, old_idx: BOOL) -> HRESULT {
    let Some(obj) = qf_from_off(this, QF_OFF_MUX) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).compat_index = old_idx;
    S_OK
}

unsafe extern "win64" fn qfm_get_compat_index(this: usize, p_old_idx: *mut BOOL) -> HRESULT {
    if p_old_idx.is_null() {
        return E_POINTER;
    }
    let Some(obj) = qf_from_off(this, QF_OFF_MUX) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(
        p_old_idx,
        obj.state.lock().unwrap_or_else(|e| e.into_inner()).compat_index,
    );
    S_OK
}

// IConfigInterleaving methods
unsafe extern "win64" fn qfi_put_mode(this: usize, mode: i32) -> HRESULT {
    let Some(obj) = qf_from_off(this, QF_OFF_INTER) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).interleave_mode = mode;
    S_OK
}

unsafe extern "win64" fn qfi_get_mode(this: usize, p_mode: *mut i32) -> HRESULT {
    if p_mode.is_null() {
        return E_POINTER;
    }
    let Some(obj) = qf_from_off(this, QF_OFF_INTER) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(
        p_mode,
        obj.state
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .interleave_mode,
    );
    S_OK
}

unsafe extern "win64" fn qfi_put_interleaving(
    this: usize,
    prt_inter: *const i64,
    prt_preroll: *const i64,
) -> HRESULT {
    let Some(obj) = qf_from_off(this, QF_OFF_INTER) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if !prt_inter.is_null() {
        st.interleave_time = std::ptr::read_unaligned(prt_inter);
    }
    if !prt_preroll.is_null() {
        st.preroll_time = std::ptr::read_unaligned(prt_preroll);
    }
    S_OK
}

unsafe extern "win64" fn qfi_get_interleaving(
    this: usize,
    prt_inter: *mut i64,
    prt_preroll: *mut i64,
) -> HRESULT {
    let Some(obj) = qf_from_off(this, QF_OFF_INTER) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if !prt_inter.is_null() {
        std::ptr::write_unaligned(prt_inter, st.interleave_time);
    }
    if !prt_preroll.is_null() {
        std::ptr::write_unaligned(prt_preroll, st.preroll_time);
    }
    S_OK
}

fn qf_filter_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 15]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            qf_qi as *const () as usize,
            qf_add_ref as *const () as usize,
            qf_release as *const () as usize,
            qf_get_class_id as *const () as usize,
            qf_stop as *const () as usize,
            qf_pause as *const () as usize,
            qf_run as *const () as usize,
            qf_get_state as *const () as usize,
            qf_set_sync_source as *const () as usize,
            qf_get_sync_source as *const () as usize,
            qf_enum_pins as *const () as usize,
            qf_find_pin as *const () as usize,
            qf_query_filter_info as *const () as usize,
            qf_join_filter_graph as *const () as usize,
            qf_query_vendor_info as *const () as usize,
        ]
    })
}

fn qf_sink_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            qfs_qi as *const () as usize,
            qfs_add_ref as *const () as usize,
            qfs_release as *const () as usize,
            qfs_set_file_name as *const () as usize,
            qfs_get_cur_file as *const () as usize,
            qfs_set_mode as *const () as usize,
            qfs_get_mode as *const () as usize,
        ]
    })
}

fn qf_mux_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            qfm_qi as *const () as usize,
            qfm_add_ref as *const () as usize,
            qfm_release as *const () as usize,
            qfm_set_master_stream as *const () as usize,
            qfm_get_master_stream as *const () as usize,
            qfm_set_compat_index as *const () as usize,
            qfm_get_compat_index as *const () as usize,
        ]
    })
}

fn qf_interleave_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            qfi_qi as *const () as usize,
            qfi_add_ref as *const () as usize,
            qfi_release as *const () as usize,
            qfi_put_mode as *const () as usize,
            qfi_get_mode as *const () as usize,
            qfi_put_interleaving as *const () as usize,
            qfi_get_interleaving as *const () as usize,
        ]
    })
}

unsafe fn create_file_writer(iid: &Guid, out: *mut *mut c_void) -> HRESULT {
    let obj = Box::into_raw(Box::new(QcapFilterObj {
        vtbl_filter: qf_filter_vtable(),
        vtbl_sink: qf_sink_vtable(),
        vtbl_mux: qf_mux_vtable(),
        vtbl_interleave: qf_interleave_vtable(),
        refs: AtomicU32::new(1),
        is_file_writer: true,
        is_avi_mux: false,
        state: Mutex::new(SinkFilterState {
            clsid: CLSID_FileWriter,
            name: String::from("File writer"),
            state: STATE_STOPPED,
            graph: 0,
            clock: 0,
            pins: Vec::new(),
            file_name: None,
            media_type: OwnedMediaType::default(),
            sink_mode: 0,
            master_stream: -1,
            compat_index: TRUE,
            interleave_mode: 0,
            interleave_time: 10_000_000,
            preroll_time: 0,
        }),
    }));
    let pin = create_pin(obj as usize, "in", PINDIR_INPUT, Vec::new()) as usize;
    (*obj)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .pins
        .push((String::from("in"), pin));
    let hr = qf_qi_inner(&*obj, iid, out);
    qf_release_inner(obj);
    hr
}

unsafe fn create_avi_mux(iid: &Guid, out: *mut *mut c_void) -> HRESULT {
    let obj = Box::into_raw(Box::new(QcapFilterObj {
        vtbl_filter: qf_filter_vtable(),
        vtbl_sink: qf_sink_vtable(),
        vtbl_mux: qf_mux_vtable(),
        vtbl_interleave: qf_interleave_vtable(),
        refs: AtomicU32::new(1),
        is_file_writer: false,
        is_avi_mux: true,
        state: Mutex::new(SinkFilterState {
            clsid: CLSID_AviDest,
            name: String::from("AVI Mux"),
            state: STATE_STOPPED,
            graph: 0,
            clock: 0,
            pins: Vec::new(),
            file_name: None,
            media_type: OwnedMediaType::default(),
            sink_mode: 0,
            master_stream: -1,
            compat_index: TRUE,
            interleave_mode: 0,
            interleave_time: 10_000_000,
            preroll_time: 0,
        }),
    }));
    {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        let p_in = create_pin(obj as usize, "Input 01", PINDIR_INPUT, Vec::new()) as usize;
        let p_out = create_pin(obj as usize, "AVI Out", PINDIR_OUTPUT, Vec::new()) as usize;
        st.pins.push((String::from("Input 01"), p_in));
        st.pins.push((String::from("AVI Out"), p_out));
    }
    let hr = qf_qi_inner(&*obj, iid, out);
    qf_release_inner(obj);
    hr
}

// ---------------------------------------------------------------------------
// Class Registry, IClassFactory & DLL Exports
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum QcapClass {
    AudioRecord,
    AviCo,
    AviDest,
    CaptureGraphBuilder,
    FileWriter,
    SmartTee,
    VfwCapture,
}

fn classify_clsid(clsid: &Guid) -> Option<QcapClass> {
    if *clsid == CLSID_AudioRecord {
        Some(QcapClass::AudioRecord)
    } else if *clsid == CLSID_AVICo {
        Some(QcapClass::AviCo)
    } else if *clsid == CLSID_AviDest {
        Some(QcapClass::AviDest)
    } else if *clsid == CLSID_CaptureGraphBuilder || *clsid == CLSID_CaptureGraphBuilder2 {
        Some(QcapClass::CaptureGraphBuilder)
    } else if *clsid == CLSID_FileWriter {
        Some(QcapClass::FileWriter)
    } else if *clsid == CLSID_SmartTee {
        Some(QcapClass::SmartTee)
    } else if *clsid == CLSID_VfwCapture {
        Some(QcapClass::VfwCapture)
    } else {
        None
    }
}

unsafe fn instantiate(kind: QcapClass, iid: &Guid, out: *mut *mut c_void) -> HRESULT {
    match kind {
        QcapClass::CaptureGraphBuilder => create_capture_graph_builder(iid, out),
        QcapClass::FileWriter => create_file_writer(iid, out),
        QcapClass::AviDest => create_avi_mux(iid, out),
        QcapClass::SmartTee => create_standard_filter(
            CLSID_SmartTee,
            "Smart Tee",
            &[
                ("Input", PINDIR_INPUT),
                ("Capture", PINDIR_OUTPUT),
                ("Preview", PINDIR_OUTPUT),
            ],
            0,
            iid,
            out,
        ),
        QcapClass::AviCo => create_standard_filter(
            CLSID_AVICo,
            "AVI Compressor",
            &[("Input", PINDIR_INPUT), ("Output", PINDIR_OUTPUT)],
            0,
            iid,
            out,
        ),
        QcapClass::AudioRecord => create_standard_filter(
            CLSID_AudioRecord,
            "Audio Capture Filter",
            &[("Capture", PINDIR_OUTPUT)],
            0x0000_0002,
            iid,
            out,
        ),
        QcapClass::VfwCapture => create_standard_filter(
            CLSID_VfwCapture,
            "VFW Capture Filter",
            &[("Capture", PINDIR_OUTPUT)],
            0x0000_0002,
            iid,
            out,
        ),
    }
}

pub unsafe fn create_instance(
    clsid: &Guid,
    iid: &Guid,
    outer: *mut c_void,
    out: *mut *mut c_void,
) -> Option<HRESULT> {
    let kind = classify_clsid(clsid)?;
    if out.is_null() {
        return Some(E_POINTER);
    }
    write_null_out(out);
    if !outer.is_null() {
        return Some(CLASS_E_NOAGGREGATION);
    }
    Some(instantiate(kind, iid, out))
}

struct QcapCfInner {
    kind: QcapClass,
}

unsafe extern "win64" fn qcap_cf_qi(
    this: *mut ComObj<QcapCfInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn qcap_cf_create(
    this: *mut ComObj<QcapCfInner>,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    instantiate(ComObj::inner(this).kind, &iid, ppv)
}

unsafe extern "win64" fn qcap_cf_lock(this: *mut ComObj<QcapCfInner>, _lock: BOOL) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

fn qcap_cf_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            qcap_cf_qi as *const () as usize,
            com_add_ref::<QcapCfInner> as *const () as usize,
            com_release::<QcapCfInner> as *const () as usize,
            qcap_cf_create as *const () as usize,
            qcap_cf_lock as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const u8,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid as *const Guid) else {
        return E_INVALIDARG;
    };
    let Some(iid) = read_guid(riid as *const Guid) else {
        return E_INVALIDARG;
    };
    let Some(kind) = classify_clsid(&clsid) else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let cf = ComObj::new(qcap_cf_vtable(), QcapCfInner { kind });
    let hr = qcap_cf_qi(cf, &iid, ppv);
    ComObj::release(cf);
    hr
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_FALSE
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT {
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot, com_call_slot_raw};
    use crate::misc::ole32::CoTaskMemFree;

    #[test]
    fn capture_graph_builder_and_avi_mux_and_file_writer() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(
                    &CLSID_CaptureGraphBuilder2 as *const Guid as *const u8,
                    &IID_IClassFactory as *const Guid as *const u8,
                    &mut cf,
                ),
                S_OK
            );
            let mut cgb2: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    (&IID_ICaptureGraphBuilder2 as *const Guid) as u64,
                    (&mut cgb2 as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            com_call_release(cf);

            // SetOutputFileName auto-creates graph, AVI Mux, and FileWriter
            let fname: Vec<u16> = "C:\\capture_out.avi\0".encode_utf16().collect();
            let mut mux: *mut c_void = std::ptr::null_mut();
            let mut sink: *mut c_void = std::ptr::null_mut();
            let hr = com_call_slot_raw(
                cgb2,
                5,
                &[
                    0,
                    fname.as_ptr() as u64,
                    (&mut mux as *mut *mut c_void) as u64,
                    (&mut sink as *mut *mut c_void) as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr, S_OK);
            assert!(!mux.is_null() && !sink.is_null());

            // Verify FileWriter::GetCurFile returns the file name
            let mut cur_name: *mut u16 = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(sink, 4, (&mut cur_name as *mut *mut u16) as u64, 0, 0),
                S_OK
            );
            assert_eq!(from_wide(cur_name), "C:\\capture_out.avi");
            CoTaskMemFree(cur_name as *mut c_void);

            // Verify IConfigAviMux on mux
            let mut cfg: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(mux, &IID_IConfigAviMux, &mut cfg), S_OK);
            assert_eq!(com_call_slot(cfg, 3, 1, 0, 0), S_OK);
            let mut ms = -1i32;
            assert_eq!(com_call_slot(cfg, 4, (&mut ms as *mut i32) as u64, 0, 0), S_OK);
            assert_eq!(ms, 1);

            com_call_release(cfg);
            com_call_release(sink);
            com_call_release(mux);
            com_call_release(cgb2);
        }
    }

    #[test]
    fn exports_present_in_qcap_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls.iter().find(|d| d.name == "qcap.dll").expect("qcap.dll missing");
        for name in ["DllCanUnloadNow", "DllGetClassObject", "DllRegisterServer", "DllUnregisterServer"] {
            assert!(dll.exports.iter().any(|e| e.name == name), "missing qcap export {name}");
        }
    }

    #[test]
    fn pin_outliving_filter_detaches_owner_safely() {
        unsafe {
            let mut flt: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                create_instance(&CLSID_AviDest, &IID_IBaseFilter, std::ptr::null_mut(), &mut flt),
                Some(S_OK)
            );
            let pin_id: Vec<u16> = "AVI Out\0".encode_utf16().collect();
            let mut pin: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(flt, 11, pin_id.as_ptr() as u64, (&mut pin as *mut *mut c_void) as u64, 0), S_OK);
            assert!(!pin.is_null());
            com_call_release(flt);
            let mut info = crate::misc::quartz::abi::PinInfo::default();
            assert_eq!(com_call_slot(pin, 8, (&mut info as *mut crate::misc::quartz::abi::PinInfo) as u64, 0, 0), S_OK);
            assert!(info.p_filter.is_null());
            com_call_release(pin);
        }
    }
}
