// Ported from Wine 11.23 dlls/qdvd/ (LGPL-2.1-or-later)
//! `qdvd.dll`: DirectShow DVD Graph Builder (`CLSID_DvdGraphBuilder` exposing
//! `IDvdGraphBuilder`) and DVD Navigator (`CLSID_DVDNavigator` exposing
//! `IBaseFilter` + `IDvdControl2` + `IDvdInfo2`).

#![allow(non_upper_case_globals)]

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_release, guid, qi_helper,
    read_guid, register_vtable_once, warn_qi_failed_once, write_guid, write_null_out, ComObj,
    Guid, IID_IClassFactory, IID_IPersist, IID_IUnknown,
};
use crate::misc::quartz::abi::{
    alloc_cotask_wide, encode_fixed_wide, write_wide_z, FilterInfo, CLASS_E_CLASSNOTAVAILABLE,
    CLASS_E_NOAGGREGATION, CLSID_FilterGraph, IID_IBaseFilter, IID_IGraphBuilder, IID_IMediaFilter,
    MAX_FILTER_NAME, PINDIR_OUTPUT, STATE_PAUSED, STATE_RUNNING, STATE_STOPPED, VFW_E_NOT_FOUND,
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
// CLSIDs & IIDs (qdvd_classes.idl / dvdif.idl)
// ---------------------------------------------------------------------------

pub const CLSID_DvdGraphBuilder: Guid = guid("fcc152b7-f372-11d0-8e00-00c04fd7c08b");
pub const CLSID_DVDNavigator: Guid = guid("9b8c4620-2c1a-11d0-8493-00a02438ad48");

pub const IID_IDvdGraphBuilder: Guid = guid("fcc152b6-f372-11d0-8e00-00c04fd7c08b");
pub const IID_IDvdControl2: Guid = guid("33bc7430-eec0-11d2-8201-00a0c9d74842");
pub const IID_IDvdInfo2: Guid = guid("34151510-eec0-11d2-8201-00a0c9d74842");

const VFW_E_DVD_INVALIDDOMAIN: HRESULT = 0x8004_0276u32 as HRESULT;
const VFW_E_DVD_NO_DISC: HRESULT = 0x8004_028Cu32 as HRESULT;

const DVD_DOMAIN_FIRST_PLAY: u32 = 1;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct AmDvdRenderStatus {
    pub hr_vpe_status: HRESULT,
    pub b_dvd_vol_invalid: BOOL,
    pub b_dvd_vol_unknown: BOOL,
    pub b_no_line21_in: BOOL,
    pub b_no_line21_out: BOOL,
    pub i_num_streams: i32,
    pub i_num_streams_failed: i32,
    pub dw_failed_streams_flag: u32,
}
const _: () = assert!(std::mem::size_of::<AmDvdRenderStatus>() == 32);

// ---------------------------------------------------------------------------
// CLSID_DVDNavigator (IBaseFilter + IDvdControl2 + IDvdInfo2)
// ---------------------------------------------------------------------------

struct DvdNavState {
    name: String,
    state: i32,
    graph: usize,
    clock: usize,
    pins: Vec<(String, usize)>,
    dvd_dir: String,
    domain: u32,
    parental_level: u32,
    parental_country: [u8; 2],
    menu_lcid: u32,
    audio_lcid: u32,
    subpic_lcid: u32,
    subpic_enabled: BOOL,
    speed: f64,
    gprm: [u16; 16],
}

#[repr(C)]
struct DvdNavObj {
    vtbl_filter: *const usize,
    vtbl_ctrl2: *const usize,
    vtbl_info2: *const usize,
    refs: AtomicU32,
    state: Mutex<DvdNavState>,
}

const DN_OFF_CTRL2: usize = std::mem::offset_of!(DvdNavObj, vtbl_ctrl2);
const DN_OFF_INFO2: usize = std::mem::offset_of!(DvdNavObj, vtbl_info2);

#[inline]
unsafe fn dn_from_off<'a>(this: usize, off: usize) -> Option<&'a DvdNavObj> {
    if this < off || this - off == 0 {
        None
    } else {
        Some(&*((this - off) as *const DvdNavObj))
    }
}

unsafe fn dn_qi_inner(obj: &DvdNavObj, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let base = obj as *const DvdNavObj as usize;
    if iid == IID_IUnknown || iid == IID_IPersist || iid == IID_IMediaFilter || iid == IID_IBaseFilter
    {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, base as *mut c_void);
        S_OK
    } else if iid == IID_IDvdControl2 {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, (base + DN_OFF_CTRL2) as *mut c_void);
        S_OK
    } else if iid == IID_IDvdInfo2 {
        obj.refs.fetch_add(1, Ordering::AcqRel);
        std::ptr::write_unaligned(ppv, (base + DN_OFF_INFO2) as *mut c_void);
        S_OK
    } else {
        warn_qi_failed_once("DVDNavigator", &iid);
        E_NOINTERFACE
    }
}

unsafe fn dn_release_inner(base_ptr: *mut DvdNavObj) -> u32 {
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

macro_rules! impl_dn_iunknown {
    ($qi:ident, $ar:ident, $rel:ident, $off:expr) => {
        unsafe extern "win64" fn $qi(
            this: usize,
            riid: *const Guid,
            ppv: *mut *mut c_void,
        ) -> HRESULT {
            let Some(obj) = dn_from_off(this, $off) else {
                write_null_out(ppv);
                return E_INVALIDARG;
            };
            dn_qi_inner(obj, riid, ppv)
        }
        unsafe extern "win64" fn $ar(this: usize) -> u32 {
            let Some(obj) = dn_from_off(this, $off) else {
                return 0;
            };
            obj.refs.fetch_add(1, Ordering::AcqRel) + 1
        }
        unsafe extern "win64" fn $rel(this: usize) -> u32 {
            let Some(base) = this.checked_sub($off) else {
                return 0;
            };
            dn_release_inner(base as *mut DvdNavObj)
        }
    };
}

impl_dn_iunknown!(dnf_qi, dnf_add_ref, dnf_release, 0);
impl_dn_iunknown!(dnc_qi, dnc_add_ref, dnc_release, DN_OFF_CTRL2);
impl_dn_iunknown!(dni_qi, dni_add_ref, dni_release, DN_OFF_INFO2);

// IBaseFilter methods
unsafe extern "win64" fn dnf_get_class_id(this: usize, out: *mut Guid) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if dn_from_off(this, 0).is_none() {
        return E_INVALIDARG;
    }
    write_guid(out, CLSID_DVDNavigator);
    S_OK
}

unsafe extern "win64" fn dnf_stop(this: usize) -> HRESULT {
    let Some(obj) = dn_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).state = STATE_STOPPED;
    S_OK
}

unsafe extern "win64" fn dnf_pause(this: usize) -> HRESULT {
    let Some(obj) = dn_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).state = STATE_PAUSED;
    S_OK
}

unsafe extern "win64" fn dnf_run(this: usize, _t: i64) -> HRESULT {
    let Some(obj) = dn_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).state = STATE_RUNNING;
    S_OK
}

unsafe extern "win64" fn dnf_get_state(this: usize, _to: u32, p: *mut i32) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    let Some(obj) = dn_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(p, obj.state.lock().unwrap_or_else(|e| e.into_inner()).state);
    S_OK
}

unsafe extern "win64" fn dnf_set_sync_source(this: usize, clk: *mut c_void) -> HRESULT {
    let Some(obj) = dn_from_off(this, 0) else {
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

unsafe extern "win64" fn dnf_get_sync_source(this: usize, pp: *mut *mut c_void) -> HRESULT {
    if pp.is_null() {
        return E_POINTER;
    }
    write_null_out(pp);
    let Some(obj) = dn_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let clk = obj.state.lock().unwrap_or_else(|e| e.into_inner()).clock;
    if clk != 0 {
        com_call_add_ref(clk as *mut c_void);
        std::ptr::write_unaligned(pp, clk as *mut c_void);
    }
    S_OK
}

unsafe extern "win64" fn dnf_enum_pins(this: usize, pp: *mut *mut c_void) -> HRESULT {
    if pp.is_null() {
        return E_POINTER;
    }
    write_null_out(pp);
    let Some(obj) = dn_from_off(this, 0) else {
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

unsafe extern "win64" fn dnf_find_pin(this: usize, id: LPCWSTR, pp: *mut *mut c_void) -> HRESULT {
    if pp.is_null() || id.is_null() {
        write_null_out(pp);
        return E_POINTER;
    }
    write_null_out(pp);
    let Some(obj) = dn_from_off(this, 0) else {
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

unsafe extern "win64" fn dnf_query_filter_info(this: usize, p_info: *mut FilterInfo) -> HRESULT {
    if p_info.is_null() {
        return E_POINTER;
    }
    let Some(obj) = dn_from_off(this, 0) else {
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

unsafe extern "win64" fn dnf_join_filter_graph(
    this: usize,
    p_graph: *mut c_void,
    p_name: LPCWSTR,
) -> HRESULT {
    let Some(obj) = dn_from_off(this, 0) else {
        return E_INVALIDARG;
    };
    let mut st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    st.graph = p_graph as usize;
    if !p_name.is_null() {
        st.name = from_wide(p_name);
    }
    S_OK
}

unsafe extern "win64" fn dnf_query_vendor_info(this: usize, p: *mut *mut u16) -> HRESULT {
    if p.is_null() {
        return E_POINTER;
    }
    write_null_out(p);
    if dn_from_off(this, 0).is_none() {
        return E_INVALIDARG;
    }
    let s = alloc_cotask_wide("Microsoft Corporation");
    if s.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(p, s);
    S_OK
}

// IDvdControl2 methods (43 slots total, slots 13 & 14 take `double speed` -> BRIDGED!)
unsafe extern "win64" fn dnc_stop(this: usize) -> HRESULT {
    let Some(obj) = dn_from_off(this, DN_OFF_CTRL2) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).state = STATE_STOPPED;
    S_OK
}

unsafe extern "win64" fn dnc_play_forwards_impl(
    this: usize,
    speed: f64,
    _flags: u32,
    cmd: *mut *mut c_void,
) -> HRESULT {
    write_null_out(cmd);
    let Some(obj) = dn_from_off(this, DN_OFF_CTRL2) else {
        return E_INVALIDARG;
    };
    if !speed.is_finite() || speed <= 0.0 {
        return E_INVALIDARG;
    }
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).speed = speed;
    S_OK
}
crate::win64_bridge!(fn dnc_play_forwards_impl(usize, f64, u32, *mut *mut c_void) -> HRESULT);

unsafe extern "win64" fn dnc_play_backwards_impl(
    this: usize,
    speed: f64,
    _flags: u32,
    cmd: *mut *mut c_void,
) -> HRESULT {
    write_null_out(cmd);
    let Some(obj) = dn_from_off(this, DN_OFF_CTRL2) else {
        return E_INVALIDARG;
    };
    if !speed.is_finite() || speed <= 0.0 {
        return E_INVALIDARG;
    }
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).speed = -speed;
    S_OK
}
crate::win64_bridge!(fn dnc_play_backwards_impl(usize, f64, u32, *mut *mut c_void) -> HRESULT);

unsafe extern "win64" fn dnc_pause(this: usize, enable: BOOL) -> HRESULT {
    let Some(obj) = dn_from_off(this, DN_OFF_CTRL2) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).state =
        if enable != 0 { STATE_PAUSED } else { STATE_RUNNING };
    S_OK
}

unsafe extern "win64" fn dnc_set_subpic_state(
    this: usize,
    enable: BOOL,
    _flags: u32,
    cmd: *mut *mut c_void,
) -> HRESULT {
    write_null_out(cmd);
    let Some(obj) = dn_from_off(this, DN_OFF_CTRL2) else {
        return E_INVALIDARG;
    };
    obj.state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .subpic_enabled = enable;
    S_OK
}

unsafe extern "win64" fn dnc_select_parental_level(this: usize, level: u32) -> HRESULT {
    let Some(obj) = dn_from_off(this, DN_OFF_CTRL2) else {
        return E_INVALIDARG;
    };
    obj.state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .parental_level = level;
    S_OK
}

unsafe extern "win64" fn dnc_select_parental_country(this: usize, country: *const u8) -> HRESULT {
    if country.is_null() {
        return E_POINTER;
    }
    let Some(obj) = dn_from_off(this, DN_OFF_CTRL2) else {
        return E_INVALIDARG;
    };
    let c0 = std::ptr::read_unaligned(country);
    let c1 = std::ptr::read_unaligned(country.add(1));
    obj.state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .parental_country = [c0, c1];
    S_OK
}

unsafe extern "win64" fn dnc_set_dvd_directory(this: usize, path: LPCWSTR) -> HRESULT {
    let Some(obj) = dn_from_off(this, DN_OFF_CTRL2) else {
        return E_INVALIDARG;
    };
    let dir = if path.is_null() { String::new() } else { from_wide(path) };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).dvd_dir = dir;
    S_OK
}

unsafe extern "win64" fn dnc_set_gprm(
    this: usize,
    index: u32,
    value: u16,
    _flags: u32,
    cmd: *mut *mut c_void,
) -> HRESULT {
    write_null_out(cmd);
    let Some(obj) = dn_from_off(this, DN_OFF_CTRL2) else {
        return E_INVALIDARG;
    };
    if (index as usize) >= 16 {
        return E_INVALIDARG;
    }
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).gprm[index as usize] = value;
    S_OK
}

unsafe extern "win64" fn dnc_select_default_menu_lang(this: usize, lcid: u32) -> HRESULT {
    let Some(obj) = dn_from_off(this, DN_OFF_CTRL2) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).menu_lcid = lcid;
    S_OK
}

unsafe extern "win64" fn dnc_select_default_audio_lang(
    this: usize,
    lcid: u32,
    _ext: u32,
) -> HRESULT {
    let Some(obj) = dn_from_off(this, DN_OFF_CTRL2) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).audio_lcid = lcid;
    S_OK
}

unsafe extern "win64" fn dnc_select_default_subpic_lang(
    this: usize,
    lcid: u32,
    _ext: u32,
) -> HRESULT {
    let Some(obj) = dn_from_off(this, DN_OFF_CTRL2) else {
        return E_INVALIDARG;
    };
    obj.state.lock().unwrap_or_else(|e| e.into_inner()).subpic_lcid = lcid;
    S_OK
}

unsafe extern "win64" fn dnc_invalid_domain(_this: usize) -> HRESULT {
    VFW_E_DVD_INVALIDDOMAIN
}

// IDvdInfo2 methods (42 slots total)
unsafe extern "win64" fn dni_get_current_domain(this: usize, p_dom: *mut u32) -> HRESULT {
    if p_dom.is_null() {
        return E_POINTER;
    }
    let Some(obj) = dn_from_off(this, DN_OFF_INFO2) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(p_dom, obj.state.lock().unwrap_or_else(|e| e.into_inner()).domain);
    S_OK
}

unsafe extern "win64" fn dni_get_all_gprms(this: usize, regs: *mut u16) -> HRESULT {
    if regs.is_null() {
        return E_POINTER;
    }
    let Some(obj) = dn_from_off(this, DN_OFF_INFO2) else {
        return E_INVALIDARG;
    };
    let g = obj.state.lock().unwrap_or_else(|e| e.into_inner()).gprm;
    std::ptr::copy_nonoverlapping(g.as_ptr() as *const u8, regs as *mut u8, 32);
    S_OK
}

unsafe extern "win64" fn dni_get_parental_level(
    this: usize,
    level: *mut u32,
    country: *mut u8,
) -> HRESULT {
    let Some(obj) = dn_from_off(this, DN_OFF_INFO2) else {
        return E_INVALIDARG;
    };
    let st = obj.state.lock().unwrap_or_else(|e| e.into_inner());
    if !level.is_null() {
        std::ptr::write_unaligned(level, st.parental_level);
    }
    if !country.is_null() {
        std::ptr::write_unaligned(country, st.parental_country[0]);
        std::ptr::write_unaligned(country.add(1), st.parental_country[1]);
    }
    S_OK
}

unsafe extern "win64" fn dni_get_dvd_directory(
    this: usize,
    path: LPWSTR,
    size: u32,
    ret_size: *mut u32,
) -> HRESULT {
    let Some(obj) = dn_from_off(this, DN_OFF_INFO2) else {
        return E_INVALIDARG;
    };
    let dir = obj.state.lock().unwrap_or_else(|e| e.into_inner()).dvd_dir.clone();
    let needed = (dir.encode_utf16().count() + 1) as u32;
    if !ret_size.is_null() {
        std::ptr::write_unaligned(ret_size, needed);
    }
    if !path.is_null() && size > 0 {
        write_wide_z(path, size as usize, &dir);
    }
    S_OK
}

unsafe extern "win64" fn dni_get_default_menu_lang(this: usize, lcid: *mut u32) -> HRESULT {
    if lcid.is_null() {
        return E_POINTER;
    }
    let Some(obj) = dn_from_off(this, DN_OFF_INFO2) else {
        return E_INVALIDARG;
    };
    std::ptr::write_unaligned(
        lcid,
        obj.state.lock().unwrap_or_else(|e| e.into_inner()).menu_lcid,
    );
    S_OK
}

unsafe extern "win64" fn dni_get_default_audio_lang(
    this: usize,
    lcid: *mut u32,
    ext: *mut u32,
) -> HRESULT {
    let Some(obj) = dn_from_off(this, DN_OFF_INFO2) else {
        return E_INVALIDARG;
    };
    if !lcid.is_null() {
        std::ptr::write_unaligned(
            lcid,
            obj.state.lock().unwrap_or_else(|e| e.into_inner()).audio_lcid,
        );
    }
    if !ext.is_null() {
        std::ptr::write_unaligned(ext, 0);
    }
    S_OK
}

unsafe extern "win64" fn dni_get_default_subpic_lang(
    this: usize,
    lcid: *mut u32,
    ext: *mut u32,
) -> HRESULT {
    let Some(obj) = dn_from_off(this, DN_OFF_INFO2) else {
        return E_INVALIDARG;
    };
    if !lcid.is_null() {
        std::ptr::write_unaligned(
            lcid,
            obj.state.lock().unwrap_or_else(|e| e.into_inner()).subpic_lcid,
        );
    }
    if !ext.is_null() {
        std::ptr::write_unaligned(ext, 0);
    }
    S_OK
}

unsafe extern "win64" fn dni_notimpl(_this: usize) -> HRESULT {
    E_NOTIMPL
}

fn dn_filter_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 15]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dnf_qi as *const () as usize,
            dnf_add_ref as *const () as usize,
            dnf_release as *const () as usize,
            dnf_get_class_id as *const () as usize,
            dnf_stop as *const () as usize,
            dnf_pause as *const () as usize,
            dnf_run as *const () as usize,
            dnf_get_state as *const () as usize,
            dnf_set_sync_source as *const () as usize,
            dnf_get_sync_source as *const () as usize,
            dnf_enum_pins as *const () as usize,
            dnf_find_pin as *const () as usize,
            dnf_query_filter_info as *const () as usize,
            dnf_join_filter_graph as *const () as usize,
            dnf_query_vendor_info as *const () as usize,
        ]
    })
}

fn dn_ctrl2_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 43]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        let inv = dnc_invalid_domain as *const () as usize;
        [
            dnc_qi as *const () as usize,
            dnc_add_ref as *const () as usize,
            dnc_release as *const () as usize,
            inv, // PlayTitle
            inv, // PlayChapterInTitle
            inv, // PlayTimeInTitle
            dnc_stop as *const () as usize,
            inv, // ReturnFromSubmenu
            inv, // PlayAtTime
            inv, // PlayChapter
            inv, // PlayPrevChapter
            inv, // ReplayChapter
            inv, // PlayNextChapter
            crate::bridge_entry!(dnc_play_forwards_impl) as usize,
            crate::bridge_entry!(dnc_play_backwards_impl) as usize,
            inv, // ShowMenu
            inv, // Resume
            inv, // SelectRelativeButton
            inv, // ActivateButton
            inv, // SelectButton
            inv, // SelectAndActivateButton
            inv, // StillOff
            dnc_pause as *const () as usize,
            inv, // SelectAudioStream
            inv, // SelectSubpictureStream
            dnc_set_subpic_state as *const () as usize,
            inv, // SelectAngle
            dnc_select_parental_level as *const () as usize,
            dnc_select_parental_country as *const () as usize,
            inv, // SelectKaraokeAudioPresentationMode
            inv, // SelectVideoModePreference
            dnc_set_dvd_directory as *const () as usize,
            inv, // ActivateAtPosition
            inv, // SelectAtPosition
            inv, // PlayChaptersAutoStop
            inv, // AcceptParentalLevelChange
            inv, // SetOption
            inv, // SetState
            inv, // PlayPeriodInTitleAutoStop
            dnc_set_gprm as *const () as usize,
            dnc_select_default_menu_lang as *const () as usize,
            dnc_select_default_audio_lang as *const () as usize,
            dnc_select_default_subpic_lang as *const () as usize,
        ]
    })
}

fn dn_info2_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 42]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        let ni = dni_notimpl as *const () as usize;
        [
            dni_qi as *const () as usize,
            dni_add_ref as *const () as usize,
            dni_release as *const () as usize,
            dni_get_current_domain as *const () as usize,
            ni, // GetCurrentLocation
            ni, // GetTotalTitleTime
            ni, // GetCurrentButton
            ni, // GetCurrentAngle
            ni, // GetCurrentAudio
            ni, // GetCurrentSubpicture
            ni, // GetCurrentUOPS
            ni, // GetAllSPRMs
            dni_get_all_gprms as *const () as usize,
            ni, // GetAudioLanguage
            ni, // GetSubpictureLanguage
            ni, // GetTitleAttributes
            ni, // GetVMGAttributes
            ni, // GetVideoAttributes
            ni, // GetAudioAttributes
            ni, // GetKaraokeAttributes
            ni, // GetSubpictureAttributes
            ni, // GetCurrentVolumeInfo
            ni, // GetDVDTextNumberOfLanguages
            ni, // GetDVDTextLanguageInfo
            ni, // GetDVDTextStringAsNative
            ni, // GetDVDTextStringAsUnicode
            dni_get_parental_level as *const () as usize,
            ni, // GetNumberOfChapters
            ni, // GetTitleParentalLevels
            dni_get_dvd_directory as *const () as usize,
            ni, // IsAudioStreamEnabled
            ni, // GetDiscID
            ni, // GetState
            ni, // GetMenuLanguages
            ni, // GetButtonAtPosition
            ni, // GetCmdFromEvent
            dni_get_default_menu_lang as *const () as usize,
            dni_get_default_audio_lang as *const () as usize,
            dni_get_default_subpic_lang as *const () as usize,
            ni, // GetDecoderCaps
            ni, // GetButtonRect
            ni, // IsSubpictureStreamEnabled
        ]
    })
}

unsafe fn create_dvd_navigator(iid: &Guid, out: *mut *mut c_void) -> HRESULT {
    let obj = Box::into_raw(Box::new(DvdNavObj {
        vtbl_filter: dn_filter_vtable(),
        vtbl_ctrl2: dn_ctrl2_vtable(),
        vtbl_info2: dn_info2_vtable(),
        refs: AtomicU32::new(1),
        state: Mutex::new(DvdNavState {
            name: String::from("DVD Navigator"),
            state: STATE_STOPPED,
            graph: 0,
            clock: 0,
            pins: Vec::new(),
            dvd_dir: String::new(),
            domain: DVD_DOMAIN_FIRST_PLAY,
            parental_level: 8,
            parental_country: *b"US",
            menu_lcid: 0x0409,
            audio_lcid: 0x0409,
            subpic_lcid: 0x0409,
            subpic_enabled: FALSE,
            speed: 1.0,
            gprm: [0; 16],
        }),
    }));
    {
        let mut st = (*obj).state.lock().unwrap_or_else(|e| e.into_inner());
        let p_vid = create_pin(obj as usize, "Video", PINDIR_OUTPUT, Vec::new()) as usize;
        let p_aud = create_pin(obj as usize, "AC3", PINDIR_OUTPUT, Vec::new()) as usize;
        let p_sub = create_pin(obj as usize, "SubPicture", PINDIR_OUTPUT, Vec::new()) as usize;
        st.pins.push((String::from("Video"), p_vid));
        st.pins.push((String::from("AC3"), p_aud));
        st.pins.push((String::from("SubPicture"), p_sub));
    }
    let hr = dn_qi_inner(&*obj, iid, out);
    dn_release_inner(obj);
    hr
}

// ---------------------------------------------------------------------------
// CLSID_DvdGraphBuilder (IDvdGraphBuilder)
// ---------------------------------------------------------------------------

struct DvdGraphState {
    graph: usize,     // AddRef'd IGraphBuilder*
    navigator: usize, // AddRef'd IBaseFilter* (DVDNavigator)
}

struct DvdGraphInner {
    state: Mutex<DvdGraphState>,
}

impl Drop for DvdGraphInner {
    fn drop(&mut self) {
        let (g, nav) = {
            let mut st = self.state.lock().unwrap_or_else(|e| e.into_inner());
            (
                std::mem::replace(&mut st.graph, 0),
                std::mem::replace(&mut st.navigator, 0),
            )
        };
        unsafe {
            if nav != 0 {
                com_call_release(nav as *mut c_void);
            }
            if g != 0 {
                com_call_release(g as *mut c_void);
            }
        }
    }
}

unsafe fn dgb_ensure_graph(inner: &DvdGraphInner) -> Result<(usize, usize), HRESULT> {
    {
        let st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
        if st.graph != 0 && st.navigator != 0 {
            return Ok((st.graph, st.navigator));
        }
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
    let mut nav: *mut c_void = std::ptr::null_mut();
    let nhr = create_dvd_navigator(&IID_IBaseFilter, &mut nav);
    if nhr < 0 || nav.is_null() {
        com_call_release(fg);
        return Err(if nhr < 0 { nhr } else { E_FAIL });
    }
    let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    if st.graph == 0 {
        st.graph = fg as usize;
        st.navigator = nav as usize;
        Ok((st.graph, st.navigator))
    } else {
        let res = (st.graph, st.navigator);
        drop(st);
        com_call_release(nav);
        com_call_release(fg);
        Ok(res)
    }
}

unsafe extern "win64" fn dgb_qi(
    this: *mut ComObj<DvdGraphInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDvdGraphBuilder])
}

unsafe extern "win64" fn dgb_get_filtergraph(
    this: *mut ComObj<DvdGraphInner>,
    pp_gb: *mut *mut c_void,
) -> HRESULT {
    if pp_gb.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_gb);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let (fg, _) = match dgb_ensure_graph(ComObj::inner(this)) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    com_call_add_ref(fg as *mut c_void);
    std::ptr::write_unaligned(pp_gb, fg as *mut c_void);
    S_OK
}

unsafe extern "win64" fn dgb_get_dvd_interface(
    this: *mut ComObj<DvdGraphInner>,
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
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let (fg, nav) = match dgb_ensure_graph(ComObj::inner(this)) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    if com_call_qi(nav as *mut c_void, &iid, ppv) == S_OK {
        return S_OK;
    }
    com_call_qi(fg as *mut c_void, &iid, ppv)
}

unsafe extern "win64" fn dgb_render_dvd_video_volume(
    this: *mut ComObj<DvdGraphInner>,
    lpcwsz_path_name: LPCWSTR,
    _dw_flags: u32,
    p_status: *mut AmDvdRenderStatus,
) -> HRESULT {
    if p_status.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut status = AmDvdRenderStatus::default();
    let (_, nav) = match dgb_ensure_graph(ComObj::inner(this)) {
        Ok(v) => v,
        Err(hr) => {
            std::ptr::write_unaligned(p_status, status);
            return hr;
        }
    };
    let _ = nav;
    if lpcwsz_path_name.is_null() {
        status.b_dvd_vol_unknown = TRUE;
        std::ptr::write_unaligned(p_status, status);
        return VFW_E_DVD_NO_DISC;
    }
    let win_path = from_wide(lpcwsz_path_name);
    let valid_vol = crate::path::to_host(&win_path).is_some_and(|p| p.exists());
    if !valid_vol {
        status.b_dvd_vol_invalid = TRUE;
        std::ptr::write_unaligned(p_status, status);
        return VFW_E_DVD_NO_DISC;
    }
    std::ptr::write_unaligned(p_status, status);
    S_OK
}

fn dvd_graph_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 6]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dgb_qi as *const () as usize,
            com_add_ref::<DvdGraphInner> as *const () as usize,
            com_release::<DvdGraphInner> as *const () as usize,
            dgb_get_filtergraph as *const () as usize,
            dgb_get_dvd_interface as *const () as usize,
            dgb_render_dvd_video_volume as *const () as usize,
        ]
    })
}

unsafe fn create_dvd_graph_builder(iid: &Guid, out: *mut *mut c_void) -> HRESULT {
    let obj = ComObj::new(
        dvd_graph_vtable(),
        DvdGraphInner {
            state: Mutex::new(DvdGraphState {
                graph: 0,
                navigator: 0,
            }),
        },
    );
    let hr = dgb_qi(obj, iid, out);
    ComObj::release(obj);
    hr
}

// ---------------------------------------------------------------------------
// Class Registry, IClassFactory & DLL Exports
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum QdvdClass {
    DvdGraphBuilder,
    DvdNavigator,
}

fn classify_clsid(clsid: &Guid) -> Option<QdvdClass> {
    if *clsid == CLSID_DvdGraphBuilder {
        Some(QdvdClass::DvdGraphBuilder)
    } else if *clsid == CLSID_DVDNavigator {
        Some(QdvdClass::DvdNavigator)
    } else {
        None
    }
}

unsafe fn instantiate(kind: QdvdClass, iid: &Guid, out: *mut *mut c_void) -> HRESULT {
    match kind {
        QdvdClass::DvdGraphBuilder => create_dvd_graph_builder(iid, out),
        QdvdClass::DvdNavigator => create_dvd_navigator(iid, out),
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

struct QdvdCfInner {
    kind: QdvdClass,
}

unsafe extern "win64" fn qdvd_cf_qi(
    this: *mut ComObj<QdvdCfInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn qdvd_cf_create(
    this: *mut ComObj<QdvdCfInner>,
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

unsafe extern "win64" fn qdvd_cf_lock(this: *mut ComObj<QdvdCfInner>, _lock: BOOL) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

fn qdvd_cf_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            qdvd_cf_qi as *const () as usize,
            com_add_ref::<QdvdCfInner> as *const () as usize,
            com_release::<QdvdCfInner> as *const () as usize,
            qdvd_cf_create as *const () as usize,
            qdvd_cf_lock as *const () as usize,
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
    let cf = ComObj::new(qdvd_cf_vtable(), QdvdCfInner { kind });
    let hr = qdvd_cf_qi(cf, &iid, ppv);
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
    use crate::com::{com_call_release, com_call_slot};
    use crate::misc::quartz::abi::IID_IMediaControl;

    #[test]
    fn dvd_graph_builder_and_navigator_interfaces() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(
                    &CLSID_DvdGraphBuilder as *const Guid as *const u8,
                    &IID_IClassFactory as *const Guid as *const u8,
                    &mut cf,
                ),
                S_OK
            );
            let mut dgb: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    (&IID_IDvdGraphBuilder as *const Guid) as u64,
                    (&mut dgb as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            com_call_release(cf);

            let mut ctrl2: *mut c_void = std::ptr::null_mut();
            let mut info2: *mut c_void = std::ptr::null_mut();
            let mut mc: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    dgb,
                    4,
                    (&IID_IDvdControl2 as *const Guid) as u64,
                    (&mut ctrl2 as *mut *mut c_void) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    dgb,
                    4,
                    (&IID_IDvdInfo2 as *const Guid) as u64,
                    (&mut info2 as *mut *mut c_void) as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    dgb,
                    4,
                    (&IID_IMediaControl as *const Guid) as u64,
                    (&mut mc as *mut *mut c_void) as u64,
                    0,
                ),
                S_OK
            );

            // SetDVDDirectory + GetDVDDirectory roundtrip
            let dir: Vec<u16> = "D:\\VIDEO_TS\0".encode_utf16().collect();
            assert_eq!(com_call_slot(ctrl2, 31, dir.as_ptr() as u64, 0, 0), S_OK);
            let mut out_dir = [0u16; 64];
            let mut got = 0u32;
            assert_eq!(
                com_call_slot(
                    info2,
                    29,
                    out_dir.as_mut_ptr() as u64,
                    64,
                    (&mut got as *mut u32) as u64,
                ),
                S_OK
            );
            assert_eq!(from_wide(out_dir.as_ptr()), "D:\\VIDEO_TS");

            // RenderDvdVideoVolume with null path reports no disc honestly
            let mut status = AmDvdRenderStatus::default();
            assert_eq!(
                com_call_slot(dgb, 5, 0, 0, (&mut status as *mut AmDvdRenderStatus) as u64),
                VFW_E_DVD_NO_DISC
            );
            assert_eq!(status.b_dvd_vol_unknown, TRUE);

            com_call_release(mc);
            com_call_release(info2);
            com_call_release(ctrl2);
            com_call_release(dgb);
        }
    }

    #[test]
    fn exports_present_in_qdvd_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls.iter().find(|d| d.name == "qdvd.dll").expect("qdvd.dll missing");
        for name in ["DllCanUnloadNow", "DllGetClassObject", "DllRegisterServer", "DllUnregisterServer"] {
            assert!(dll.exports.iter().any(|e| e.name == name), "missing qdvd export {name}");
        }
    }

    #[test]
    fn pin_outliving_dvd_navigator_detaches_owner_safely() {
        unsafe {
            let mut nav: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                create_instance(&CLSID_DVDNavigator, &IID_IBaseFilter, std::ptr::null_mut(), &mut nav),
                Some(S_OK)
            );
            let pin_id: Vec<u16> = "Video\0".encode_utf16().collect();
            let mut pin: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(nav, 11, pin_id.as_ptr() as u64, (&mut pin as *mut *mut c_void) as u64, 0), S_OK);
            assert!(!pin.is_null());
            com_call_release(nav);
            let mut info = crate::misc::quartz::abi::PinInfo::default();
            assert_eq!(com_call_slot(pin, 8, (&mut info as *mut crate::misc::quartz::abi::PinInfo) as u64, 0, 0), S_OK);
            assert!(info.p_filter.is_null());
            com_call_release(pin);
        }
    }
}
