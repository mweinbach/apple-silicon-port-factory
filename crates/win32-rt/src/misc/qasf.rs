// Ported from Wine 11.23 dlls/qasf/ (LGPL-2.1-or-later)
//! `qasf.dll`: DirectShow ASF / DMO Wrapper runtime (`CLSID_DMOWrapperFilter`
//! exposing `IBaseFilter` + `IDMOWrapperFilter`, and `CLSID_WMAsfReader`
//! exposing `IBaseFilter` + `IFileSourceFilter`).

#![allow(non_upper_case_globals)]

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_release, com_release, guid, qi_helper, read_guid,
    register_vtable_once, warn_qi_failed_once, write_guid, write_null_out, ComObj, Guid,
    IID_IClassFactory, IID_IPersist, IID_IUnknown,
};
use crate::misc::quartz::abi::{
    alloc_cotask_wide, encode_fixed_wide, AmMediaType, FilterInfo, OwnedMediaType,
    CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, IID_IBaseFilter, IID_IFileSourceFilter,
    IID_IMediaFilter, MEDIATYPE_Stream, MAX_FILTER_NAME, PINDIR_INPUT, PINDIR_OUTPUT, STATE_PAUSED,
    STATE_RUNNING, STATE_STOPPED, VFW_E_NOT_FOUND,
};
use crate::misc::quartz::filters::{create_enum_pins, create_pin};
use crate::strings::from_wide;
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs & IIDs (qasf_classes.idl / dmodshow.idl)
// ---------------------------------------------------------------------------

pub const CLSID_DMOWrapperFilter: Guid = guid("94297043-bd82-4dfd-b0de-8177739c6d20");
pub const CLSID_WMAsfReader: Guid = guid("187463a0-5bb7-11d3-acbe-0080c75e246e");

pub const IID_IDMOWrapperFilter: Guid = guid("52d6f586-9f0f-4824-8fc8-e32ca04930c2");
const ASF_HEADER_OBJECT_GUID: [u8; 16] = [
    0x30, 0x26, 0xB2, 0x75, 0x8E, 0x66, 0xCF, 0x11, 0xA6, 0xD9, 0x00, 0xAA, 0x00, 0x62, 0xCE, 0x6C,
];

// ---------------------------------------------------------------------------
// Shared QasfFilterObj (supports DMOWrapperFilter & WMAsfReader)
// ---------------------------------------------------------------------------

struct QasfFilterState {
    clsid: Guid,
    name: String,
    state: i32,
    graph: usize,
    clock: usize,
    pins: Vec<(String, usize)>,
    // IDMOWrapperFilter
    dmo_clsid: Option<Guid>,
    dmo_category: Option<Guid>,
    // IFileSourceFilter (WMAsfReader)
    file_name: Option<String>,
    media_type: OwnedMediaType,
    is_asf_valid: bool,
}

#[repr(C)]
struct QasfFilterObj {
    vtbl_filter: *const usize,
    vtbl_dmo_wrapper: *const usize,
    vtbl_file_source: *const usize,
    refs: AtomicU32,
    is_dmo: bool,
    is_asf: bool,
    state: Mutex<QasfFilterState>,
}

const QA_OFF_DMO: usize = std::mem::offset_of!(QasfFilterObj, vtbl_dmo_wrapper);
const QA_OFF_SRC: usize = std::mem::offset_of!(QasfFilterObj, vtbl_file_source);

#[inline]
unsafe fn qa_from_off<'a>(this: usize, off: usize) -> Option<&'a QasfFilterObj> {
    if this < off || this - off == 0 {
        None
    } else {
        Some(&*((this - off) as *const QasfFilterObj))
    }
}

unsafe fn qa_qi_inner(obj: &QasfFilterObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let base = obj as *const QasfFilterObj as usize;
    if iid == IID_IUnknown || iid == IID_IPersist || iid == IID_IMediaFilter || iid == IID_IBaseFilter
    {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, base as *mut c_void);
        S_OK
    } else if obj.is_dmo && iid == IID_IDMOWrapperFilter {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, (base + QA_OFF_DMO) as *mut c_void);
        S_OK
    } else if obj.is_asf && iid == IID_IFileSourceFilter {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, (base + QA_OFF_SRC) as *mut c_void);
        S_OK
    } else {
        warn_qi_failed_once("QasfFilter", &iid);
        E_NOINTERFACE
    }
}

unsafe fn qa_release_inner(base_ptr: *mut QasfFilterObj) -> u32 {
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

macro_rules! impl_qa_iunknown {
    ($qi:ident, $ar:ident, $rel:ident, $off:expr) => {
        unsafe extern "win64" fn $qi(
            this: usize,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            let Some(obj) = qa_from_off(this, $off) else {
                write_null_out(ppv);
                return E_INVALIDARG;
            };
            qa_qi_inner(obj, riid, ppv)
        }
        unsafe extern "win64" fn $ar(this: usize) -> u32 {
            let Some(obj) = qa_from_off(this, $off) else {
                return 0;
            };
            obj.refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn $rel(this: usize) -> u32 {
            let Some(base) = this.checked_sub($off) else {
                return 0;
            };
            qa_release_inner(base as *mut QasfFilterObj)
        }
    };
}

impl_qa_iunknown!(qaf_qi, qaf_add_ref, qaf_release, 0);
impl_qa_iunknown!(qad_qi, qad_add_ref, qad_release, QA_OFF_DMO);
impl_qa_iunknown!(qas_qi, qas_add_ref, qas_release, QA_OFF_SRC);

// IBaseFilter slots
unsafe extern "win64" fn qaf_get_class_id(this: usize, out: *mut Guid) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let Some(obj) = qa_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    write_guid(out, obj.state.lock().unwrap_or_else(|e| e.into_inner()).clsid);
    S_OK
}

unsafe extern "win64" fn qaf_stop(this: usize) -> HRESULT {
    let Some(obj) = qa_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).state = STATE_STOPPED;
    S_OK
}

unsafe extern "win64" fn qaf_pause(this: usize) -> HRESULT {
    let Some(obj) = qa_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).state = STATE_PAUSED;
    S_OK
}

unsafe extern "win64" fn qaf_run(this: usize, _t: i64) -> HRESULT {
    let Some(obj) = qa_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).state = STATE_RUNNING;
    S_OK
}

unsafe extern "win64" fn qaf_get_state(this: usize, _to: u32, p: *mut i32) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    let Some(obj) = qa_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(p, obj.state.lock().unwrap_or_else(|e| e.into_inner()).state);
    S_OK
}

unsafe extern "win64" fn qaf_set_sync_source(this: usize, clk: *mut c_void) -> HRESULT {
    let Some(obj) = qa_from_off(this, 0) else {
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

unsafe extern "win64" fn qaf_get_sync_source(this: usize, pp: *mut *mut c_void) -> HRESULT {
    if pp.is_null() {
        return E_POINTER;
    }
    write_null_out(pp);
    let Some(obj) = qa_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let clk = obj.state.lock().unwrap_or_else(|e| e.into_inner()).clock;
    if clk != 0 {
        com_call_add_ref(clk as *mut c_void);
        std::ptr::write_unaligned(pp, clk as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn qaf_enum_pins(this: usize, pp: *mut *mut c_void) -> HRESULT {
    if pp.is_null() {
        return E_POINTER;
    }
    write_null_out(pp);
    let Some(obj) = qa_from_off(this, 0) else {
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

unsafe extern "win64" fn qaf_find_pin(this: usize, id: LPCWSTR, pp: *mut *mut c_void) -> HRESULT {
    if pp.is_null() || id.is_null() {
        write_null_out(pp);
        return E_POINTER;
    }
    write_null_out(pp);
    let Some(obj) = qa_from_off(this, 0) else {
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

unsafe extern "win64" fn qaf_query_filter_info(this: usize, p_info: *mut FilterInfo) -> HRESULT {
    if p_info.is_null() {
        return E_POINTER;
    }
    let Some(obj) = qa_from_off(this, 0) else {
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

unsafe extern "win64" fn qaf_join_filter_graph(
    this: usize,
    p_graph: *mut c_void,
    p_name: LPCWSTR,
) -> HRESULT {
    let Some(obj) = qa_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.graph = p_graph as usize;
    if !p_name.is_null() {
        st.name = from_wide(p_name);
    }
    S_OK
}

unsafe extern "win64" fn qaf_query_vendor_info(this: usize, p: *mut *mut u16) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    write_null_out(p);
    if qa_from_off(this, 0).is_none() {
        return E_INVALIDARG;
    }
    let s = alloc_cotask_wide("Microsoft Corporation");
    if s.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(p, s);
    S_OK
}

// IDMOWrapperFilter::Init
unsafe extern "win64" fn qad_init(
    this: usize,
    clsid_dmo: *const Guid,
    cat_dmo: *const Guid,
) -> HRESULT {
    let Some(obj) = qa_from_off(this, QA_OFF_DMO) else {
        return E_INVALIDARG;
    };
    let Some(dmo) = read_guid(clsid_dmo) else {
        return E_POINTER;
    };
    let cat = read_guid(cat_dmo).unwrap_or(Guid::ZERO);
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.dmo_clsid.is_some() {
        return E_FAIL;
    }
    st.dmo_clsid = Some(dmo);
    st.dmo_category = Some(cat);
    S_OK
}

// IFileSourceFilter (WMAsfReader)
unsafe extern "win64" fn qas_load(
    this: usize,
    psz_file_name: LPCWSTR,
    pmt: *const AmMediaType,
) -> HRESULT {
    if psz_file_name.is_null() {
        return E_POINTER;
    }
    let Some(obj) = qa_from_off(this, QA_OFF_SRC) else {
        return E_INVALIDARG;
    };
    let win_path = from_wide(psz_file_name);
    let Some(host_path) = crate::path::to_host(&win_path) else {
        return VFW_E_NOT_FOUND;
    };
    if !host_path.is_file() {
        return VFW_E_NOT_FOUND;
    }
    let mut hdr = [0u8; 16];
    let is_asf = std::fs::File::open(&host_path)
        .and_then(|mut f| {
            use std::io::Read;
            f.read_exact(&mut hdr)
        })
        .is_ok()
        && hdr == ASF_HEADER_OBJECT_GUID;
    let mt = OwnedMediaType::read_from(pmt).unwrap_or_else(|| OwnedMediaType {
        majortype: MEDIATYPE_Stream,
        ..Default::default()
    });
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.file_name = Some(win_path);
    st.media_type = mt;
    st.is_asf_valid = is_asf;
    S_OK
}

unsafe extern "win64" fn qas_get_cur_file(
    this: usize,
    ppsz_file_name: *mut *mut u16,
    pmt: *mut AmMediaType,
) -> HRESULT {
    if ppsz_file_name.is_null() {
        return E_POINTER;
    }
    write_null_out(ppsz_file_name);
    let Some(obj) = qa_from_off(this, QA_OFF_SRC) else {
        return E_INVALIDARG;
    };
    let (fname, mt) = {
        let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
        (st.file_name.clone(), st.media_type.clone())
    };
    if let Some(name) = fname {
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

fn qa_filter_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 15]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            qaf_qi as *const () as usize,
            qaf_add_ref as *const () as usize,
            qaf_release as *const () as usize,
            qaf_get_class_id as *const () as usize,
            qaf_stop as *const () as usize,
            qaf_pause as *const () as usize,
            qaf_run as *const () as usize,
            qaf_get_state as *const () as usize,
            qaf_set_sync_source as *const () as usize,
            qaf_get_sync_source as *const () as usize,
            qaf_enum_pins as *const () as usize,
            qaf_find_pin as *const () as usize,
            qaf_query_filter_info as *const () as usize,
            qaf_join_filter_graph as *const () as usize,
            qaf_query_vendor_info as *const () as usize,
        ]
    })
}

fn qa_dmo_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            qad_qi as *const () as usize,
            qad_add_ref as *const () as usize,
            qad_release as *const () as usize,
            qad_init as *const () as usize,
        ]
    })
}

fn qa_src_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            qas_qi as *const () as usize,
            qas_add_ref as *const () as usize,
            qas_release as *const () as usize,
            qas_load as *const () as usize,
            qas_get_cur_file as *const () as usize,
        ]
    })
}

#[derive(Clone, Copy)]
enum QasfClass {
    DmoWrapper,
    WmAsfReader,
}

fn classify_clsid(clsid: &Guid) -> Option<QasfClass> {
    if *clsid == CLSID_DMOWrapperFilter {
        Some(QasfClass::DmoWrapper)
    } else if *clsid == CLSID_WMAsfReader {
        Some(QasfClass::WmAsfReader)
    } else {
        None
    }
}

unsafe fn instantiate(kind: QasfClass, iid: &Guid, out: *mut *mut c_void) -> HRESULT {
    let (clsid, name, is_dmo, is_asf) = match kind {
        QasfClass::DmoWrapper => (CLSID_DMOWrapperFilter, "DMO Wrapper Filter", true, false),
        QasfClass::WmAsfReader => (CLSID_WMAsfReader, "WM ASF Reader", false, true),
    };
    let obj = Box::into_raw(Box::new(QasfFilterObj {
        vtbl_filter: qa_filter_vtable(),
        vtbl_dmo_wrapper: qa_dmo_vtable(),
        vtbl_file_source: qa_src_vtable(),
        refs: AtomicU32::new(1),
        is_dmo,
        is_asf,
        state: Mutex::new(QasfFilterState {
            clsid,
            name: name.to_string(),
            state: STATE_STOPPED,
            graph: 0,
            clock: 0,
            pins: Vec::new(),
            dmo_clsid: None,
            dmo_category: None,
            file_name: None,
            media_type: OwnedMediaType::default(),
            is_asf_valid: false,
        }),
    }));
    {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        if is_dmo {
            let p_in = create_pin(obj as usize, "in0", PINDIR_INPUT, Vec::new()) as usize;
            let p_out = create_pin(obj as usize, "out0", PINDIR_OUTPUT, Vec::new()) as usize;
            st.pins.push((String::from("in0"), p_in));
            st.pins.push((String::from("out0"), p_out));
        } else {
            let p_out = create_pin(obj as usize, "Raw Video 0", PINDIR_OUTPUT, Vec::new()) as usize;
            st.pins.push((String::from("Raw Video 0"), p_out));
        }
    }
    let hr = qa_qi_inner(&*obj, iid, out);
    qa_release_inner(obj);
    hr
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

struct QasfCfInner {
    kind: QasfClass,
}

unsafe extern "win64" fn qasf_cf_qi(
    this: *mut ComObj<QasfCfInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn qasf_cf_create(
    this: *mut ComObj<QasfCfInner>,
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

unsafe extern "win64" fn qasf_cf_lock(this: *mut ComObj<QasfCfInner>, _lock: BOOL) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

fn qasf_cf_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            qasf_cf_qi as *const () as usize,
            com_add_ref::<QasfCfInner> as *const () as usize,
            com_release::<QasfCfInner> as *const () as usize,
            qasf_cf_create as *const () as usize,
            qasf_cf_lock as *const () as usize,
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
    let cf = ComObj::new(qasf_cf_vtable(), QasfCfInner { kind });
    let hr = qasf_cf_qi(cf, &iid, ppv);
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
    use crate::com::{com_call_qi, com_call_release, com_call_slot};

    #[test]
    fn dmo_wrapper_and_wm_asf_reader_class_factories() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(
                    &CLSID_DMOWrapperFilter as *const Guid as *const u8,
                    &IID_IClassFactory as *const Guid as *const u8,
                    &mut cf,
                ),
                S_OK
            );
            let mut dmo: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    (&IID_IDMOWrapperFilter as *const Guid) as u64,
                    (&mut dmo as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            com_call_release(cf);
            let fake_dmo = guid("11111111-2222-3333-4444-555555555555");
            assert_eq!(
                com_call_slot(
                    dmo,
                    3,
                    (&fake_dmo as *const Guid) as u64,
                    (&Guid::ZERO as *const Guid) as u64,
                    0,
                ),
                S_OK
            );
            // Second Init returns E_FAIL
            assert_eq!(
                com_call_slot(
                    dmo,
                    3,
                    (&fake_dmo as *const Guid) as u64,
                    (&Guid::ZERO as *const Guid) as u64,
                    0,
                ),
                E_FAIL
            );
            com_call_release(dmo);

            let mut asf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                create_instance(
                    &CLSID_WMAsfReader,
                    &IID_IBaseFilter,
                    std::ptr::null_mut(),
                    &mut asf,
                ),
                Some(S_OK)
            );
            let mut fs: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(asf, &IID_IFileSourceFilter, &mut fs), S_OK);
            let missing: Vec<u16> = "C:\\definitely_missing_file_xyz.asf\0".encode_utf16().collect();
            assert_eq!(com_call_slot(fs, 3, missing.as_ptr() as u64, 0, 0), VFW_E_NOT_FOUND);
            com_call_release(fs);
            com_call_release(asf);
        }
    }

    #[test]
    fn exports_present_in_qasf_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls.iter().find(|d| d.name == "qasf.dll").expect("qasf.dll missing");
        for name in ["DllCanUnloadNow", "DllGetClassObject", "DllRegisterServer", "DllUnregisterServer"] {
            assert!(dll.exports.iter().any(|e| e.name == name), "missing qasf export {name}");
        }
    }

    #[test]
    fn pin_outliving_filter_detaches_owner_safely() {
        unsafe {
            let mut dmo: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                create_instance(&CLSID_DMOWrapperFilter, &IID_IBaseFilter, std::ptr::null_mut(), &mut dmo),
                Some(S_OK)
            );
            let pin_id: Vec<u16> = "in0\0".encode_utf16().collect();
            let mut pin: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(dmo, 11, pin_id.as_ptr() as u64, (&mut pin as *mut *mut c_void) as u64, 0), S_OK);
            assert!(!pin.is_null());
            // Release filter while caller still holds IPin*
            com_call_release(dmo);
            let mut info = crate::misc::quartz::abi::PinInfo::default();
            assert_eq!(com_call_slot(pin, 8, (&mut info as *mut crate::misc::quartz::abi::PinInfo) as u64, 0, 0), S_OK);
            assert!(info.p_filter.is_null());
            com_call_release(pin);
        }
    }
}
