// Ported from Wine 11.23 dlls/wmp/ (LGPL-2.1-or-later)
//! `wmp.dll`: Windows Media Player ActiveX / COM runtime (`CLSID_WindowsMediaPlayer`,
//! `IWMPPlayer4`, `IWMPPlayer`, `IWMPCore`/`2`/`3`, `IWMPControls`, `IWMPSettings`,
//! `IWMPMedia`, `IWMPPlaylist`, `IOleObject`, `IPersistStreamInit`).

#![allow(non_camel_case_types, non_snake_case, non_upper_case_globals)]

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_release, com_release, guid, qi_helper, read_guid,
    register_vtable_once, write_guid, write_null_out, ComObj, ComPtr, Guid, IID_IClassFactory,
    IID_IDispatch, IID_IPersist, IID_IUnknown,
};
use crate::misc::oleaut32::{SysAllocString, SysFreeString};
use crate::strings::{from_wide, to_wide_z};
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};

unsafe extern "win64" fn wmp_ordinal_unimpl() -> HRESULT {
    E_NOTIMPL
}

pub static EXTRA_EXPORTS: &[crate::Export] = &[
    crate::Export { name: "wmp_ord_3000", ptr: crate::Ptr(wmp_ordinal_unimpl as *const ()) },
    crate::Export { name: "wmp_ord_3002", ptr: crate::Ptr(wmp_ordinal_unimpl as *const ()) },
    crate::Export { name: "wmp_ord_3003", ptr: crate::Ptr(wmp_ordinal_unimpl as *const ()) },
    crate::Export { name: "wmp_ord_3004", ptr: crate::Ptr(wmp_ordinal_unimpl as *const ()) },
];
pub static ORDINALS: &[(u16, &str)] = &[
    (3000, "wmp_ord_3000"),
    (3002, "wmp_ord_3002"),
    (3003, "wmp_ord_3003"),
    (3004, "wmp_ord_3004"),
];

// ---------------------------------------------------------------------------
// CLSIDs & IIDs (Wine 11.23 include/wmp.idl)
// ---------------------------------------------------------------------------

pub const CLSID_WindowsMediaPlayer: Guid = guid("6bf52a52-394a-11d3-b153-00c04f79faa6");

pub const IID_IWMPCore: Guid = guid("d84cca99-cce2-11d2-9ecc-0000f8085981");
pub const IID_IWMPCore2: Guid = guid("bc17e5b7-7561-4c18-bb90-17d485775659");
pub const IID_IWMPCore3: Guid = guid("7587c667-628f-499f-88e7-6a6f4e888464");
pub const IID_IWMPPlayer: Guid = guid("6bf52a4f-394a-11d3-b153-00c04f79faa6");
pub const IID_IWMPPlayer4: Guid = guid("6c497d62-8919-413c-82db-e935fb3ec584");
pub const IID_IWMPControls: Guid = guid("74c09e02-f828-11d2-a74b-00a0c905f36e");
pub const IID_IWMPSettings: Guid = guid("9104d1ab-80c9-4fed-abf0-2e6417a6df14");
pub const IID_IWMPMedia: Guid = guid("94d55e95-3fac-11d3-b155-00c04f79faa6");
pub const IID_IWMPPlaylist: Guid = guid("d5f0f4f1-130c-11d3-b14e-00c04f79faa6");
pub const IID_IPersistStreamInit: Guid = guid("7fd52380-4e07-101b-ae2d-08002b2ec713");

pub const WMPOS_UNDEFINED: i32 = 0;
pub const WMPOS_MEDIA_OPEN: i32 = 13;

pub const WMPPS_UNDEFINED: i32 = 0;
pub const WMPPS_STOPPED: i32 = 1;
pub const WMPPS_PAUSED: i32 = 2;
pub const WMPPS_PLAYING: i32 = 3;
pub const WMPPS_SCAN_FORWARD: i32 = 4;
pub const WMPPS_SCAN_REVERSE: i32 = 5;
pub const WMPPS_READY: i32 = 10;

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as i32;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;
const DISP_E_UNKNOWNNAME: HRESULT = 0x8002_0006u32 as i32;
const DISP_E_MEMBERNOTFOUND: HRESULT = 0x8002_0003u32 as i32;
const VARIANT_TRUE: i16 = -1;
const VARIANT_FALSE: i16 = 0;

static ACTIVE_OBJECTS: AtomicU32 = AtomicU32::new(0);
static SERVER_LOCKS: AtomicU32 = AtomicU32::new(0);

unsafe fn write_bstr_out(out: *mut *mut u16, s: &str) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let w = to_wide_z(s);
    let b = SysAllocString(w.as_ptr());
    if b.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(out, b);
    S_OK
}

unsafe fn read_bstr_opt(p: *const u16) -> String {
    if p.is_null() { String::new() } else { from_wide(p) }
}

fn format_mmss(secs: f64) -> String {
    let total = secs.max(0.0) as u64;
    let m = total / 60;
    let s = total % 60;
    format!("{m:02}:{s:02}")
}

// Generic IDispatch defaults for standalone ComObj types.
unsafe extern "win64" fn disp_get_type_info_count<T>(
    _this: *mut ComObj<T>,
    pctinfo: *mut u32,
) -> HRESULT {
    if pctinfo.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(pctinfo, 0);
    S_OK
}
unsafe extern "win64" fn disp_get_type_info<T>(
    _this: *mut ComObj<T>,
    _i: u32,
    _lcid: u32,
    ppt: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppt);
    E_NOTIMPL
}
unsafe extern "win64" fn disp_get_ids_of_names_none<T>(
    _this: *mut ComObj<T>,
    _riid: *const Guid,
    _names: *mut *mut u16,
    cnames: u32,
    _lcid: u32,
    rgdispid: *mut i32,
) -> HRESULT {
    if !rgdispid.is_null() {
        for i in 0..cnames as usize {
            std::ptr::write_unaligned(rgdispid.add(i), -1);
        }
    }
    DISP_E_UNKNOWNNAME
}
unsafe extern "win64" fn disp_invoke_none<T>(
    _this: *mut ComObj<T>,
    _dispid: i32,
    _riid: *const Guid,
    _lcid: u32,
    _flags: u16,
    _params: *mut c_void,
    _res: *mut u8,
    _excep: *mut c_void,
    _arg_err: *mut u32,
) -> HRESULT {
    DISP_E_MEMBERNOTFOUND
}

// ---------------------------------------------------------------------------
// IWMPMedia (25 slots)
// ---------------------------------------------------------------------------

struct WmpMediaState {
    source_url: String,
    name: String,
    duration: f64,
    attrs: HashMap<String, String>,
}

struct WmpMediaInner {
    state: Mutex<WmpMediaState>,
}
impl Drop for WmpMediaInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}
type PMedia = *mut ComObj<WmpMediaInner>;

unsafe extern "win64" fn med_qi(this: PMedia, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IWMPMedia])
}
unsafe extern "win64" fn med_is_identical(this: PMedia, other: *mut c_void, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, if (this as *mut c_void) == other { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn med_get_source_url(this: PMedia, out: *mut *mut u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let s = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).source_url.clone();
    write_bstr_out(out, &s)
}
unsafe extern "win64" fn med_get_name(this: PMedia, out: *mut *mut u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let s = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).name.clone();
    write_bstr_out(out, &s)
}
unsafe extern "win64" fn med_put_name(this: PMedia, name: *const u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).name = read_bstr_opt(name);
    S_OK
}
unsafe extern "win64" fn med_get_zero_i32(_this: PMedia, out: *mut i32) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, 0);
    S_OK
}
unsafe extern "win64" fn med_get_marker_time(_this: PMedia, _num: i32, out: *mut f64) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, 0.0);
    S_OK
}
unsafe extern "win64" fn med_get_marker_name(_this: PMedia, _num: i32, out: *mut *mut u16) -> HRESULT {
    write_bstr_out(out, "")
}
unsafe extern "win64" fn med_get_duration(this: PMedia, out: *mut f64) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let d = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).duration;
    std::ptr::write_unaligned(out, d);
    S_OK
}
unsafe extern "win64" fn med_get_duration_string(this: PMedia, out: *mut *mut u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let d = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).duration;
    write_bstr_out(out, &format_mmss(d))
}
unsafe extern "win64" fn med_get_attr_count(this: PMedia, out: *mut i32) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let n = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).attrs.len() as i32;
    std::ptr::write_unaligned(out, n);
    S_OK
}
unsafe extern "win64" fn med_get_attr_name(this: PMedia, idx: i32, out: *mut *mut u16) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    if idx < 0 { return E_INVALIDARG; }
    let name = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .attrs
        .keys()
        .nth(idx as usize)
        .cloned();
    match name {
        Some(n) => write_bstr_out(out, &n),
        None => E_INVALIDARG,
    }
}
unsafe extern "win64" fn med_get_item_info(this: PMedia, key: *const u16, out: *mut *mut u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let k = read_bstr_opt(key);
    let val = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .attrs
        .get(&k)
        .cloned()
        .unwrap_or_default();
    write_bstr_out(out, &val)
}
unsafe extern "win64" fn med_set_item_info(this: PMedia, key: *const u16, val: *const u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .attrs
        .insert(read_bstr_opt(key), read_bstr_opt(val));
    S_OK
}
unsafe extern "win64" fn med_get_item_info_by_atom(_this: PMedia, _atom: i32, out: *mut *mut u16) -> HRESULT {
    write_bstr_out(out, "")
}
unsafe extern "win64" fn med_is_member_of(_this: PMedia, _pl: *mut c_void, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, VARIANT_FALSE);
    S_OK
}
unsafe extern "win64" fn med_is_readonly_item(_this: PMedia, _key: *const u16, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, VARIANT_FALSE);
    S_OK
}

fn wmp_media_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 25]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            med_qi as *const () as usize,                                     // 0
            com_add_ref::<WmpMediaInner> as *const () as usize,               // 1
            com_release::<WmpMediaInner> as *const () as usize,               // 2
            disp_get_type_info_count::<WmpMediaInner> as *const () as usize,  // 3
            disp_get_type_info::<WmpMediaInner> as *const () as usize,        // 4
            disp_get_ids_of_names_none::<WmpMediaInner> as *const () as usize,// 5
            disp_invoke_none::<WmpMediaInner> as *const () as usize,          // 6
            med_is_identical as *const () as usize,                           // 7
            med_get_source_url as *const () as usize,                         // 8
            med_get_name as *const () as usize,                               // 9
            med_put_name as *const () as usize,                               // 10
            med_get_zero_i32 as *const () as usize,                           // 11: imageSourceWidth
            med_get_zero_i32 as *const () as usize,                           // 12: imageSourceHeight
            med_get_zero_i32 as *const () as usize,                           // 13: markerCount
            med_get_marker_time as *const () as usize,                        // 14
            med_get_marker_name as *const () as usize,                        // 15
            med_get_duration as *const () as usize,                           // 16
            med_get_duration_string as *const () as usize,                    // 17
            med_get_attr_count as *const () as usize,                         // 18
            med_get_attr_name as *const () as usize,                          // 19
            med_get_item_info as *const () as usize,                          // 20
            med_set_item_info as *const () as usize,                          // 21
            med_get_item_info_by_atom as *const () as usize,                  // 22
            med_is_member_of as *const () as usize,                           // 23
            med_is_readonly_item as *const () as usize,                       // 24
        ]
    })
}

fn new_wmp_media(url: &str) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let name = url.rsplit(['\\', '/']).next().unwrap_or(url).to_string();
    ComObj::new(
        wmp_media_vtbl(),
        WmpMediaInner {
            state: Mutex::new(WmpMediaState {
                source_url: url.to_string(),
                name,
                duration: 0.0,
                attrs: HashMap::new(),
            }),
        },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// IWMPPlaylist (21 slots)
// ---------------------------------------------------------------------------

struct WmpPlaylistState {
    name: String,
    items: Vec<Arc<ComPtr>>,
    attrs: HashMap<String, String>,
}

struct WmpPlaylistInner {
    state: Mutex<WmpPlaylistState>,
}
impl Drop for WmpPlaylistInner {
    fn drop(&mut self) {
        let old = {
            let mut g = self.state.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut g.items)
        };
        drop(old);
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}
type PPlaylist = *mut ComObj<WmpPlaylistInner>;

unsafe extern "win64" fn pl_qi(this: PPlaylist, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IWMPPlaylist])
}
unsafe extern "win64" fn pl_get_count(this: PPlaylist, out: *mut i32) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let n = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).items.len() as i32;
    std::ptr::write_unaligned(out, n);
    S_OK
}
unsafe extern "win64" fn pl_get_name(this: PPlaylist, out: *mut *mut u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let s = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).name.clone();
    write_bstr_out(out, &s)
}
unsafe extern "win64" fn pl_put_name(this: PPlaylist, name: *const u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).name = read_bstr_opt(name);
    S_OK
}
unsafe extern "win64" fn pl_get_attr_count(this: PPlaylist, out: *mut i32) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let n = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).attrs.len() as i32;
    std::ptr::write_unaligned(out, n);
    S_OK
}
unsafe extern "win64" fn pl_get_attr_name(this: PPlaylist, idx: i32, out: *mut *mut u16) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    if idx < 0 { return E_INVALIDARG; }
    let name = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .attrs
        .keys()
        .nth(idx as usize)
        .cloned();
    match name {
        Some(n) => write_bstr_out(out, &n),
        None => E_INVALIDARG,
    }
}
unsafe extern "win64" fn pl_item(this: PPlaylist, idx: i32, out: *mut *mut c_void) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    write_null_out(out);
    if idx < 0 { return E_INVALIDARG; }
    let item = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .items
        .get(idx as usize)
        .cloned();
    let Some(m) = item else { return E_INVALIDARG; };
    let raw = m.as_ptr();
    com_call_add_ref(raw);
    std::ptr::write_unaligned(out, raw);
    S_OK
}
unsafe extern "win64" fn pl_get_item_info(this: PPlaylist, key: *const u16, out: *mut *mut u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let k = read_bstr_opt(key);
    let val = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .attrs
        .get(&k)
        .cloned()
        .unwrap_or_default();
    write_bstr_out(out, &val)
}
unsafe extern "win64" fn pl_set_item_info(this: PPlaylist, key: *const u16, val: *const u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .attrs
        .insert(read_bstr_opt(key), read_bstr_opt(val));
    S_OK
}
unsafe extern "win64" fn pl_is_identical(this: PPlaylist, other: *mut c_void, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, if (this as *mut c_void) == other { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn pl_clear(this: PPlaylist) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let old = {
        let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::take(&mut g.items)
    };
    drop(old);
    S_OK
}
unsafe extern "win64" fn pl_insert_item(this: PPlaylist, idx: i32, media: *mut c_void) -> HRESULT {
    if this.is_null() || media.is_null() || idx < 0 { return E_INVALIDARG; }
    com_call_add_ref(media);
    let Some(cp) = ComPtr::from_raw(media).map(Arc::new) else { return E_INVALIDARG; };
    let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    let pos = (idx as usize).min(g.items.len());
    g.items.insert(pos, cp);
    S_OK
}
unsafe extern "win64" fn pl_append_item(this: PPlaylist, media: *mut c_void) -> HRESULT {
    if this.is_null() || media.is_null() { return E_INVALIDARG; }
    com_call_add_ref(media);
    let Some(cp) = ComPtr::from_raw(media).map(Arc::new) else { return E_INVALIDARG; };
    ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner()).items.push(cp);
    S_OK
}
unsafe extern "win64" fn pl_remove_item(this: PPlaylist, media: *mut c_void) -> HRESULT {
    if this.is_null() || media.is_null() { return E_INVALIDARG; }
    let removed = {
        let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
        g.items
            .iter()
            .position(|m| m.as_ptr() == media)
            .map(|i| g.items.remove(i))
    };
    drop(removed);
    S_OK
}
unsafe extern "win64" fn pl_move_item(this: PPlaylist, old_idx: i32, new_idx: i32) -> HRESULT {
    if this.is_null() || old_idx < 0 || new_idx < 0 { return E_INVALIDARG; }
    let mut g = ComObj::inner(this).state.lock().unwrap_or_else(|e| e.into_inner());
    if (old_idx as usize) >= g.items.len() { return E_INVALIDARG; }
    let item = g.items.remove(old_idx as usize);
    let pos = (new_idx as usize).min(g.items.len());
    g.items.insert(pos, item);
    S_OK
}

fn wmp_playlist_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 21]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            pl_qi as *const () as usize,                                        // 0
            com_add_ref::<WmpPlaylistInner> as *const () as usize,              // 1
            com_release::<WmpPlaylistInner> as *const () as usize,              // 2
            disp_get_type_info_count::<WmpPlaylistInner> as *const () as usize, // 3
            disp_get_type_info::<WmpPlaylistInner> as *const () as usize,       // 4
            disp_get_ids_of_names_none::<WmpPlaylistInner> as *const () as usize,// 5
            disp_invoke_none::<WmpPlaylistInner> as *const () as usize,         // 6
            pl_get_count as *const () as usize,                                 // 7
            pl_get_name as *const () as usize,                                  // 8
            pl_put_name as *const () as usize,                                  // 9
            pl_get_attr_count as *const () as usize,                            // 10
            pl_get_attr_name as *const () as usize,                             // 11
            pl_item as *const () as usize,                                      // 12
            pl_get_item_info as *const () as usize,                             // 13
            pl_set_item_info as *const () as usize,                             // 14
            pl_is_identical as *const () as usize,                              // 15
            pl_clear as *const () as usize,                                     // 16
            pl_insert_item as *const () as usize,                               // 17
            pl_append_item as *const () as usize,                               // 18
            pl_remove_item as *const () as usize,                               // 19
            pl_move_item as *const () as usize,                                 // 20
        ]
    })
}

fn new_wmp_playlist(name: &str) -> *mut c_void {
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    ComObj::new(
        wmp_playlist_vtbl(),
        WmpPlaylistInner {
            state: Mutex::new(WmpPlaylistState {
                name: name.to_string(),
                items: Vec::new(),
                attrs: HashMap::new(),
            }),
        },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// Shared WindowsMediaPlayer Multi-Interface COM Object
// ---------------------------------------------------------------------------

struct WmpPlayerState {
    url: String,
    open_state: i32,
    play_state: i32,
    enabled: bool,
    full_screen: bool,
    enable_context_menu: bool,
    ui_mode: String,
    stretch_to_fit: bool,
    windowless_video: bool,
    // Controls
    current_position: f64,
    current_marker: i32,
    current_media: Option<Arc<ComPtr>>,
    current_playlist: Option<Arc<ComPtr>>,
    // Settings
    auto_start: bool,
    base_url: String,
    default_frame: String,
    invoke_urls: bool,
    mute: bool,
    play_count: i32,
    rate: f64,
    balance: i32,
    volume: i32,
    enable_error_dialogs: bool,
    modes: HashMap<String, bool>,
}

impl Default for WmpPlayerState {
    fn default() -> Self {
        let mut modes = HashMap::new();
        modes.insert("autoRewind".to_string(), false);
        modes.insert("loop".to_string(), false);
        modes.insert("showFrame".to_string(), false);
        modes.insert("shuffle".to_string(), false);
        Self {
            url: String::new(),
            open_state: WMPOS_UNDEFINED,
            play_state: WMPPS_UNDEFINED,
            enabled: true,
            full_screen: false,
            enable_context_menu: true,
            ui_mode: "full".to_string(),
            stretch_to_fit: false,
            windowless_video: false,
            current_position: 0.0,
            current_marker: 0,
            current_media: None,
            current_playlist: None,
            auto_start: true,
            base_url: String::new(),
            default_frame: String::new(),
            invoke_urls: true,
            mute: false,
            play_count: 1,
            rate: 1.0,
            balance: 0,
            volume: 50,
            enable_error_dialogs: false,
            modes,
        }
    }
}

#[repr(C)]
struct WmpComObj {
    player4_vtbl: *const usize,
    player_vtbl: *const usize,
    controls_vtbl: *const usize,
    settings_vtbl: *const usize,
    persist_vtbl: *const usize,
    refs: AtomicU32,
    state: Mutex<WmpPlayerState>,
}

impl WmpComObj {
    unsafe fn from_player(p: *mut c_void) -> *mut Self {
        if p.is_null() {
            return std::ptr::null_mut();
        }
        (p as *mut u8).sub(std::mem::size_of::<usize>()) as *mut Self
    }
    unsafe fn from_controls(p: *mut c_void) -> *mut Self {
        if p.is_null() {
            return std::ptr::null_mut();
        }
        (p as *mut u8).sub(2 * std::mem::size_of::<usize>()) as *mut Self
    }
    unsafe fn from_settings(p: *mut c_void) -> *mut Self {
        if p.is_null() {
            return std::ptr::null_mut();
        }
        (p as *mut u8).sub(3 * std::mem::size_of::<usize>()) as *mut Self
    }
    unsafe fn from_persist(p: *mut c_void) -> *mut Self {
        if p.is_null() {
            return std::ptr::null_mut();
        }
        (p as *mut u8).sub(4 * std::mem::size_of::<usize>()) as *mut Self
    }
    unsafe fn add_ref(this: *mut Self) -> u32 {
        if this.is_null() { return 0; }
        (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
    }
    unsafe fn release(this: *mut Self) -> u32 {
        if this.is_null() { return 0; }
        let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
        if prev <= 1 {
            let boxed = Box::from_raw(this);
            let (m, pl) = {
                let mut g = boxed.state.lock().unwrap_or_else(|e| e.into_inner());
                (g.current_media.take(), g.current_playlist.take())
            };
            drop(m);
            drop(pl);
            drop(boxed);
            ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
            0
        } else {
            prev - 1
        }
    }
    unsafe fn query_interface(this: *mut Self, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
        if ppv.is_null() { return E_POINTER; }
        write_null_out(ppv);
        if this.is_null() { return E_INVALIDARG; }
        let Some(iid) = read_guid(riid) else { return E_POINTER; };
        if iid == IID_IUnknown
            || iid == IID_IDispatch
            || iid == IID_IWMPCore
            || iid == IID_IWMPCore2
            || iid == IID_IWMPCore3
            || iid == IID_IWMPPlayer4
        {
            Self::add_ref(this);
            std::ptr::write_unaligned(ppv, this as *mut c_void);
            S_OK
        } else if iid == IID_IWMPPlayer {
            Self::add_ref(this);
            std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).player_vtbl) as *mut c_void);
            S_OK
        } else if iid == IID_IWMPControls {
            Self::add_ref(this);
            std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).controls_vtbl) as *mut c_void);
            S_OK
        } else if iid == IID_IWMPSettings {
            Self::add_ref(this);
            std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).settings_vtbl) as *mut c_void);
            S_OK
        } else if iid == IID_IPersist || iid == IID_IPersistStreamInit {
            Self::add_ref(this);
            std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).persist_vtbl) as *mut c_void);
            S_OK
        } else {
            E_NOINTERFACE
        }
    }
}

type PWmp = *mut WmpComObj;

// --- IWMPPlayer4 methods (slots 0..=45) ---
unsafe extern "win64" fn p4_qi(this: PWmp, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    WmpComObj::query_interface(this, riid, ppv)
}
unsafe extern "win64" fn p4_add_ref(this: PWmp) -> u32 { WmpComObj::add_ref(this) }
unsafe extern "win64" fn p4_release(this: PWmp) -> u32 { WmpComObj::release(this) }
unsafe extern "win64" fn p4_get_ti_count(_this: PWmp, pct: *mut u32) -> HRESULT {
    if pct.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(pct, 0);
    S_OK
}
unsafe extern "win64" fn p4_get_ti(_this: PWmp, _i: u32, _lcid: u32, ppt: *mut *mut c_void) -> HRESULT {
    write_null_out(ppt);
    E_NOTIMPL
}
unsafe extern "win64" fn p4_get_ids(_this: PWmp, _riid: *const Guid, _names: *mut *mut u16, c: u32, _lcid: u32, rg: *mut i32) -> HRESULT {
    if !rg.is_null() {
        for i in 0..c as usize { std::ptr::write_unaligned(rg.add(i), -1); }
    }
    DISP_E_UNKNOWNNAME
}
unsafe extern "win64" fn p4_invoke(_this: PWmp, _id: i32, _riid: *const Guid, _lcid: u32, _fl: u16, _dp: *mut c_void, _r: *mut u8, _e: *mut c_void, _ae: *mut u32) -> HRESULT {
    DISP_E_MEMBERNOTFOUND
}

unsafe extern "win64" fn p4_close(this: PWmp) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let old_media = {
        let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        g.url.clear();
        g.open_state = WMPOS_UNDEFINED;
        g.play_state = WMPPS_UNDEFINED;
        g.current_position = 0.0;
        g.current_media.take()
    };
    drop(old_media);
    S_OK
}
unsafe extern "win64" fn p4_get_url(this: PWmp, out: *mut *mut u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let s = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).url.clone();
    write_bstr_out(out, &s)
}
unsafe extern "win64" fn p4_put_url(this: PWmp, url: *const u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let u = read_bstr_opt(url);
    let new_med = if u.is_empty() {
        None
    } else {
        ComPtr::from_raw(new_wmp_media(&u)).map(Arc::new)
    };
    let old_med = {
        let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        g.url = u.clone();
        g.current_position = 0.0;
        if u.is_empty() {
            g.open_state = WMPOS_UNDEFINED;
            g.play_state = WMPPS_STOPPED;
        } else {
            g.open_state = WMPOS_MEDIA_OPEN;
            g.play_state = if g.auto_start { WMPPS_PLAYING } else { WMPPS_READY };
        }
        std::mem::replace(&mut g.current_media, new_med)
    };
    drop(old_med);
    S_OK
}
unsafe extern "win64" fn p4_get_open_state(this: PWmp, out: *mut i32) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let v = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).open_state;
    std::ptr::write_unaligned(out, v);
    S_OK
}
unsafe extern "win64" fn p4_get_play_state(this: PWmp, out: *mut i32) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let v = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).play_state;
    std::ptr::write_unaligned(out, v);
    S_OK
}
unsafe extern "win64" fn p4_get_controls(this: PWmp, out: *mut *mut c_void) -> HRESULT {
    WmpComObj::query_interface(this, &IID_IWMPControls, out)
}
unsafe extern "win64" fn p4_get_settings(this: PWmp, out: *mut *mut c_void) -> HRESULT {
    WmpComObj::query_interface(this, &IID_IWMPSettings, out)
}
unsafe extern "win64" fn p4_get_current_media(this: PWmp, out: *mut *mut c_void) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    write_null_out(out);
    let m = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).current_media.clone();
    if let Some(cp) = m {
        let raw = cp.as_ptr();
        com_call_add_ref(raw);
        std::ptr::write_unaligned(out, raw);
    }
    S_OK
}
unsafe extern "win64" fn p4_put_current_media(this: PWmp, media: *mut c_void) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let new_m = if media.is_null() {
        None
    } else {
        com_call_add_ref(media);
        ComPtr::from_raw(media).map(Arc::new)
    };
    let old = {
        let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        g.open_state = if new_m.is_some() { WMPOS_MEDIA_OPEN } else { WMPOS_UNDEFINED };
        std::mem::replace(&mut g.current_media, new_m)
    };
    drop(old);
    S_OK
}
unsafe extern "win64" fn p4_get_null_obj(_this: PWmp, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    write_null_out(out);
    E_NOTIMPL
}
unsafe extern "win64" fn p4_get_version_info(_this: PWmp, out: *mut *mut u16) -> HRESULT {
    write_bstr_out(out, "12.0.19041.1")
}
unsafe extern "win64" fn p4_launch_url(_this: PWmp, _url: *const u16) -> HRESULT { S_OK }
unsafe extern "win64" fn p4_get_current_playlist(this: PWmp, out: *mut *mut c_void) -> HRESULT {
    if this.is_null() || out.is_null() { return E_POINTER; }
    let existing = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).current_playlist.clone();
    if let Some(pl) = existing {
        let raw = pl.as_ptr();
        com_call_add_ref(raw);
        std::ptr::write_unaligned(out, raw);
        return S_OK;
    }
    let fresh = new_wmp_playlist("");
    com_call_add_ref(fresh);
    let unused = if let Some(cp) = ComPtr::from_raw(fresh).map(Arc::new) {
        let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        if g.current_playlist.is_none() {
            g.current_playlist = Some(cp);
            None
        } else {
            Some(cp)
        }
    } else {
        None
    };
    drop(unused); // Release unused COM ref outside Mutex!
    std::ptr::write_unaligned(out, fresh);
    S_OK
}
unsafe extern "win64" fn p4_put_current_playlist(this: PWmp, pl: *mut c_void) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let new_pl = if pl.is_null() {
        None
    } else {
        com_call_add_ref(pl);
        ComPtr::from_raw(pl).map(Arc::new)
    };
    let old = {
        let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
        std::mem::replace(&mut g.current_playlist, new_pl)
    };
    drop(old);
    S_OK
}
unsafe extern "win64" fn p4_get_is_online(_this: PWmp, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, VARIANT_TRUE);
    S_OK
}
unsafe extern "win64" fn p4_get_status(this: PWmp, out: *mut *mut u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let st = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).play_state;
    let label = match st {
        WMPPS_PLAYING => "Playing",
        WMPPS_PAUSED => "Paused",
        WMPPS_STOPPED => "Stopped",
        WMPPS_READY => "Ready",
        _ => "",
    };
    write_bstr_out(out, label)
}
unsafe extern "win64" fn p4_new_playlist(_this: PWmp, name: *const u16, _url: *const u16, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, new_wmp_playlist(&read_bstr_opt(name)));
    S_OK
}
unsafe extern "win64" fn p4_new_media(_this: PWmp, url: *const u16, out: *mut *mut c_void) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, new_wmp_media(&read_bstr_opt(url)));
    S_OK
}

macro_rules! p4_bool_prop {
    ($get_fn:ident, $put_fn:ident, $field:ident) => {
        unsafe extern "win64" fn $get_fn(this: PWmp, out: *mut i16) -> HRESULT {
            if this.is_null() || out.is_null() { return E_POINTER; }
            let v = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).$field;
            std::ptr::write_unaligned(out, if v { VARIANT_TRUE } else { VARIANT_FALSE });
            S_OK
        }
        unsafe extern "win64" fn $put_fn(this: PWmp, v: i16) -> HRESULT {
            if this.is_null() { return E_INVALIDARG; }
            (*this).state.lock().unwrap_or_else(|e| e.into_inner()).$field = v != 0;
            S_OK
        }
    };
}

p4_bool_prop!(p4_get_enabled, p4_put_enabled, enabled);
p4_bool_prop!(p4_get_full_screen, p4_put_full_screen, full_screen);
p4_bool_prop!(p4_get_enable_ctx_menu, p4_put_enable_ctx_menu, enable_context_menu);
p4_bool_prop!(p4_get_stretch_to_fit, p4_put_stretch_to_fit, stretch_to_fit);
p4_bool_prop!(p4_get_windowless_video, p4_put_windowless_video, windowless_video);

unsafe extern "win64" fn p4_put_ui_mode(this: PWmp, mode: *const u16) -> HRESULT {
    if this.is_null() || mode.is_null() { return E_INVALIDARG; }
    let s = from_wide(mode);
    if !matches!(s.as_str(), "invisible" | "none" | "mini" | "full" | "custom") {
        return E_INVALIDARG;
    }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).ui_mode = s;
    S_OK
}
unsafe extern "win64" fn p4_get_ui_mode(this: PWmp, out: *mut *mut u16) -> HRESULT {
    if this.is_null() { return E_INVALIDARG; }
    let s = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).ui_mode.clone();
    write_bstr_out(out, &s)
}
unsafe extern "win64" fn p4_get_is_remote(_this: PWmp, out: *mut i16) -> HRESULT {
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, VARIANT_FALSE);
    S_OK
}
unsafe extern "win64" fn p4_open_player(this: PWmp, url: *const u16) -> HRESULT {
    p4_put_url(this, url)
}

fn wmp_player4_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 46]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            p4_qi as *const () as usize,                    // 0
            p4_add_ref as *const () as usize,               // 1
            p4_release as *const () as usize,               // 2
            p4_get_ti_count as *const () as usize,          // 3
            p4_get_ti as *const () as usize,                // 4
            p4_get_ids as *const () as usize,               // 5
            p4_invoke as *const () as usize,                // 6
            p4_close as *const () as usize,                 // 7: close
            p4_get_url as *const () as usize,               // 8: get_URL
            p4_put_url as *const () as usize,               // 9: put_URL
            p4_get_open_state as *const () as usize,        // 10: get_openState
            p4_get_play_state as *const () as usize,        // 11: get_playState
            p4_get_controls as *const () as usize,          // 12: get_controls
            p4_get_settings as *const () as usize,          // 13: get_settings
            p4_get_current_media as *const () as usize,     // 14: get_currentMedia
            p4_put_current_media as *const () as usize,     // 15: put_currentMedia
            p4_get_null_obj as *const () as usize,          // 16: mediaCollection
            p4_get_null_obj as *const () as usize,          // 17: playlistCollection
            p4_get_version_info as *const () as usize,      // 18: versionInfo
            p4_launch_url as *const () as usize,            // 19: launchURL
            p4_get_null_obj as *const () as usize,          // 20: network
            p4_get_current_playlist as *const () as usize,  // 21: get_currentPlaylist
            p4_put_current_playlist as *const () as usize,  // 22: put_currentPlaylist
            p4_get_null_obj as *const () as usize,          // 23: cdromCollection
            p4_get_null_obj as *const () as usize,          // 24: closedCaption
            p4_get_is_online as *const () as usize,         // 25: isOnline
            p4_get_null_obj as *const () as usize,          // 26: Error
            p4_get_status as *const () as usize,            // 27: status
            p4_get_null_obj as *const () as usize,          // 28: dvd (IWMPCore2)
            p4_new_playlist as *const () as usize,          // 29: newPlaylist (IWMPCore3)
            p4_new_media as *const () as usize,             // 30: newMedia (IWMPCore3)
            p4_get_enabled as *const () as usize,           // 31: get_enabled
            p4_put_enabled as *const () as usize,           // 32: put_enabled
            p4_get_full_screen as *const () as usize,       // 33: get_fullScreen
            p4_put_full_screen as *const () as usize,       // 34: put_fullScreen
            p4_get_enable_ctx_menu as *const () as usize,   // 35: get_enableContextMenu
            p4_put_enable_ctx_menu as *const () as usize,   // 36: put_enableContextMenu
            p4_put_ui_mode as *const () as usize,           // 37: put_uiMode
            p4_get_ui_mode as *const () as usize,           // 38: get_uiMode
            p4_get_stretch_to_fit as *const () as usize,    // 39: get_stretchToFit
            p4_put_stretch_to_fit as *const () as usize,    // 40: put_stretchToFit
            p4_get_windowless_video as *const () as usize,  // 41: get_windowlessVideo
            p4_put_windowless_video as *const () as usize,  // 42: put_windowlessVideo
            p4_get_is_remote as *const () as usize,         // 43: get_isRemote
            p4_get_null_obj as *const () as usize,          // 44: get_playerApplication
            p4_open_player as *const () as usize,           // 45: openPlayer
        ]
    })
}

// --- IWMPPlayer secondary vtable (36 slots, delegates to IWMPPlayer4) ---
macro_rules! p1_del {
    ($name:ident => $target:ident ($($a:ident : $t:ty),*)) => {
        unsafe extern "win64" fn $name(p: *mut c_void, $($a : $t),*) -> HRESULT {
            let this = WmpComObj::from_player(p);
            if this.is_null() {
                return E_INVALIDARG;
            }
            $target(this, $($a),*)
        }
    };
}
unsafe extern "win64" fn p1_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    WmpComObj::query_interface(WmpComObj::from_player(p), riid, ppv)
}
unsafe extern "win64" fn p1_add_ref(p: *mut c_void) -> u32 { WmpComObj::add_ref(WmpComObj::from_player(p)) }
unsafe extern "win64" fn p1_release(p: *mut c_void) -> u32 { WmpComObj::release(WmpComObj::from_player(p)) }
p1_del!(p1_ti_cnt => p4_get_ti_count(pct: *mut u32));
p1_del!(p1_ti => p4_get_ti(i: u32, l: u32, pp: *mut *mut c_void));
p1_del!(p1_ids => p4_get_ids(r: *const Guid, n: *mut *mut u16, c: u32, l: u32, g: *mut i32));
p1_del!(p1_inv => p4_invoke(id: i32, r: *const Guid, l: u32, f: u16, dp: *mut c_void, res: *mut u8, ex: *mut c_void, ae: *mut u32));
p1_del!(p1_close => p4_close());
p1_del!(p1_get_url => p4_get_url(o: *mut *mut u16));
p1_del!(p1_put_url => p4_put_url(u: *const u16));
p1_del!(p1_open_st => p4_get_open_state(o: *mut i32));
p1_del!(p1_play_st => p4_get_play_state(o: *mut i32));
p1_del!(p1_controls => p4_get_controls(o: *mut *mut c_void));
p1_del!(p1_settings => p4_get_settings(o: *mut *mut c_void));
p1_del!(p1_get_med => p4_get_current_media(o: *mut *mut c_void));
p1_del!(p1_put_med => p4_put_current_media(m: *mut c_void));
p1_del!(p1_null => p4_get_null_obj(o: *mut *mut c_void));
p1_del!(p1_ver => p4_get_version_info(o: *mut *mut u16));
p1_del!(p1_launch => p4_launch_url(u: *const u16));
p1_del!(p1_get_pl => p4_get_current_playlist(o: *mut *mut c_void));
p1_del!(p1_put_pl => p4_put_current_playlist(pl: *mut c_void));
p1_del!(p1_online => p4_get_is_online(o: *mut i16));
p1_del!(p1_status => p4_get_status(o: *mut *mut u16));
p1_del!(p1_get_en => p4_get_enabled(o: *mut i16));
p1_del!(p1_put_en => p4_put_enabled(v: i16));
p1_del!(p1_get_fs => p4_get_full_screen(o: *mut i16));
p1_del!(p1_put_fs => p4_put_full_screen(v: i16));
p1_del!(p1_get_cm => p4_get_enable_ctx_menu(o: *mut i16));
p1_del!(p1_put_cm => p4_put_enable_ctx_menu(v: i16));
p1_del!(p1_put_ui => p4_put_ui_mode(u: *const u16));
p1_del!(p1_get_ui => p4_get_ui_mode(o: *mut *mut u16));

fn wmp_player1_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 36]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            p1_qi as *const () as usize,
            p1_add_ref as *const () as usize,
            p1_release as *const () as usize,
            p1_ti_cnt as *const () as usize,
            p1_ti as *const () as usize,
            p1_ids as *const () as usize,
            p1_inv as *const () as usize,
            p1_close as *const () as usize,
            p1_get_url as *const () as usize,
            p1_put_url as *const () as usize,
            p1_open_st as *const () as usize,
            p1_play_st as *const () as usize,
            p1_controls as *const () as usize,
            p1_settings as *const () as usize,
            p1_get_med as *const () as usize,
            p1_put_med as *const () as usize,
            p1_null as *const () as usize,
            p1_null as *const () as usize,
            p1_ver as *const () as usize,
            p1_launch as *const () as usize,
            p1_null as *const () as usize,
            p1_get_pl as *const () as usize,
            p1_put_pl as *const () as usize,
            p1_null as *const () as usize,
            p1_null as *const () as usize,
            p1_online as *const () as usize,
            p1_null as *const () as usize,
            p1_status as *const () as usize,
            p1_get_en as *const () as usize,
            p1_put_en as *const () as usize,
            p1_get_fs as *const () as usize,
            p1_put_fs as *const () as usize,
            p1_get_cm as *const () as usize,
            p1_put_cm as *const () as usize,
            p1_put_ui as *const () as usize,
            p1_get_ui as *const () as usize,
        ]
    })
}

// --- IWMPControls secondary vtable (23 slots, put_currentPosition bridged!) ---
unsafe extern "win64" fn ctrl_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    WmpComObj::query_interface(WmpComObj::from_controls(p), riid, ppv)
}
unsafe extern "win64" fn ctrl_add_ref(p: *mut c_void) -> u32 { WmpComObj::add_ref(WmpComObj::from_controls(p)) }
unsafe extern "win64" fn ctrl_release(p: *mut c_void) -> u32 { WmpComObj::release(WmpComObj::from_controls(p)) }
unsafe extern "win64" fn ctrl_ti_cnt(p: *mut c_void, pct: *mut u32) -> HRESULT {
    if p.is_null() { return E_INVALIDARG; }
    if pct.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(pct, 0);
    S_OK
}
unsafe extern "win64" fn ctrl_ti(p: *mut c_void, _i: u32, _l: u32, pp: *mut *mut c_void) -> HRESULT {
    write_null_out(pp);
    if p.is_null() { return E_INVALIDARG; }
    E_NOTIMPL
}
unsafe extern "win64" fn ctrl_ids(p: *mut c_void, _r: *const Guid, _n: *mut *mut u16, c: u32, _l: u32, rg: *mut i32) -> HRESULT {
    if p.is_null() { return E_INVALIDARG; }
    if !rg.is_null() {
        for i in 0..c as usize { std::ptr::write_unaligned(rg.add(i), -1); }
    }
    DISP_E_UNKNOWNNAME
}
unsafe extern "win64" fn ctrl_inv(p: *mut c_void, _id: i32, _r: *const Guid, _l: u32, _f: u16, _dp: *mut c_void, _res: *mut u8, _ex: *mut c_void, _ae: *mut u32) -> HRESULT {
    if p.is_null() { return E_INVALIDARG; }
    DISP_E_MEMBERNOTFOUND
}
unsafe extern "win64" fn ctrl_is_available(p: *mut c_void, item: *const u16, out: *mut i16) -> HRESULT {
    let this = WmpComObj::from_controls(p);
    if this.is_null() { return E_INVALIDARG; }
    if out.is_null() { return E_POINTER; }
    let g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    let s = read_bstr_opt(item);
    let avail = match s.to_ascii_lowercase().as_str() {
        "play" => g.open_state == WMPOS_MEDIA_OPEN,
        "stop" => g.play_state == WMPPS_PLAYING || g.play_state == WMPPS_PAUSED,
        "pause" => g.play_state == WMPPS_PLAYING,
        "currentposition" => g.open_state == WMPOS_MEDIA_OPEN,
        _ => false,
    };
    std::ptr::write_unaligned(out, if avail { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn ctrl_play(p: *mut c_void) -> HRESULT {
    let this = WmpComObj::from_controls(p);
    if this.is_null() { return E_INVALIDARG; }
    let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if g.open_state == WMPOS_MEDIA_OPEN {
        g.play_state = WMPPS_PLAYING;
    }
    S_OK
}
unsafe extern "win64" fn ctrl_stop(p: *mut c_void) -> HRESULT {
    let this = WmpComObj::from_controls(p);
    if this.is_null() { return E_INVALIDARG; }
    let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    g.play_state = WMPPS_STOPPED;
    g.current_position = 0.0;
    S_OK
}
unsafe extern "win64" fn ctrl_pause(p: *mut c_void) -> HRESULT {
    let this = WmpComObj::from_controls(p);
    if this.is_null() { return E_INVALIDARG; }
    let mut g = (*this).state.lock().unwrap_or_else(|e| e.into_inner());
    if g.play_state == WMPPS_PLAYING {
        g.play_state = WMPPS_PAUSED;
    }
    S_OK
}
unsafe extern "win64" fn ctrl_ff(p: *mut c_void) -> HRESULT {
    let this = WmpComObj::from_controls(p);
    if this.is_null() { return E_INVALIDARG; }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).play_state = WMPPS_SCAN_FORWARD;
    S_OK
}
unsafe extern "win64" fn ctrl_fr(p: *mut c_void) -> HRESULT {
    let this = WmpComObj::from_controls(p);
    if this.is_null() { return E_INVALIDARG; }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).play_state = WMPPS_SCAN_REVERSE;
    S_OK
}
unsafe extern "win64" fn ctrl_get_pos(p: *mut c_void, out: *mut f64) -> HRESULT {
    let this = WmpComObj::from_controls(p);
    if this.is_null() { return E_INVALIDARG; }
    if out.is_null() { return E_POINTER; }
    let pos = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).current_position;
    std::ptr::write_unaligned(out, pos);
    S_OK
}
unsafe extern "win64" fn ctrl_put_pos_impl(p: *mut c_void, pos: f64) -> HRESULT {
    let this = WmpComObj::from_controls(p);
    if this.is_null() || pos < 0.0 || !pos.is_finite() {
        return E_INVALIDARG;
    }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).current_position = pos;
    S_OK
}
crate::win64_bridge!(fn ctrl_put_pos_impl(*mut c_void, f64) -> HRESULT);

unsafe extern "win64" fn ctrl_get_pos_str(p: *mut c_void, out: *mut *mut u16) -> HRESULT {
    let this = WmpComObj::from_controls(p);
    if this.is_null() { return E_INVALIDARG; }
    let pos = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).current_position;
    write_bstr_out(out, &format_mmss(pos))
}
unsafe extern "win64" fn ctrl_noop(p: *mut c_void) -> HRESULT {
    if p.is_null() { return E_INVALIDARG; }
    S_OK
}
unsafe extern "win64" fn ctrl_get_item(p: *mut c_void, out: *mut *mut c_void) -> HRESULT {
    let this = WmpComObj::from_controls(p);
    if this.is_null() { return E_INVALIDARG; }
    p4_get_current_media(this, out)
}
unsafe extern "win64" fn ctrl_put_item(p: *mut c_void, med: *mut c_void) -> HRESULT {
    let this = WmpComObj::from_controls(p);
    if this.is_null() { return E_INVALIDARG; }
    p4_put_current_media(this, med)
}
unsafe extern "win64" fn ctrl_get_marker(p: *mut c_void, out: *mut i32) -> HRESULT {
    let this = WmpComObj::from_controls(p);
    if this.is_null() { return E_INVALIDARG; }
    if out.is_null() { return E_POINTER; }
    let m = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).current_marker;
    std::ptr::write_unaligned(out, m);
    S_OK
}
unsafe extern "win64" fn ctrl_put_marker(p: *mut c_void, marker: i32) -> HRESULT {
    let this = WmpComObj::from_controls(p);
    if this.is_null() { return E_INVALIDARG; }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).current_marker = marker;
    S_OK
}
unsafe extern "win64" fn ctrl_play_item(p: *mut c_void, med: *mut c_void) -> HRESULT {
    let this = WmpComObj::from_controls(p);
    if this.is_null() { return E_INVALIDARG; }
    let hr = p4_put_current_media(this, med);
    if hr == S_OK && !med.is_null() {
        (*this).state.lock().unwrap_or_else(|e| e.into_inner()).play_state = WMPPS_PLAYING;
    }
    hr
}

fn wmp_controls_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 23]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ctrl_qi as *const () as usize,                          // 0
            ctrl_add_ref as *const () as usize,                     // 1
            ctrl_release as *const () as usize,                     // 2
            ctrl_ti_cnt as *const () as usize,                      // 3
            ctrl_ti as *const () as usize,                          // 4
            ctrl_ids as *const () as usize,                         // 5
            ctrl_inv as *const () as usize,                         // 6
            ctrl_is_available as *const () as usize,                // 7
            ctrl_play as *const () as usize,                        // 8
            ctrl_stop as *const () as usize,                        // 9
            ctrl_pause as *const () as usize,                       // 10
            ctrl_ff as *const () as usize,                          // 11
            ctrl_fr as *const () as usize,                          // 12
            ctrl_get_pos as *const () as usize,                     // 13: get_currentPosition
            crate::bridge_entry!(ctrl_put_pos_impl) as usize,       // 14: put_currentPosition (f64 bridged!)
            ctrl_get_pos_str as *const () as usize,                 // 15: get_currentPositionString
            ctrl_noop as *const () as usize,                        // 16: next
            ctrl_noop as *const () as usize,                        // 17: previous
            ctrl_get_item as *const () as usize,                    // 18: get_currentItem
            ctrl_put_item as *const () as usize,                    // 19: put_currentItem
            ctrl_get_marker as *const () as usize,                  // 20: get_currentMarker
            ctrl_put_marker as *const () as usize,                  // 21: put_currentMarker
            ctrl_play_item as *const () as usize,                   // 22: playItem
        ]
    })
}

// --- IWMPSettings secondary vtable (30 slots, put_rate bridged!) ---
unsafe extern "win64" fn set_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    WmpComObj::query_interface(WmpComObj::from_settings(p), riid, ppv)
}
unsafe extern "win64" fn set_add_ref(p: *mut c_void) -> u32 { WmpComObj::add_ref(WmpComObj::from_settings(p)) }
unsafe extern "win64" fn set_release(p: *mut c_void) -> u32 { WmpComObj::release(WmpComObj::from_settings(p)) }

unsafe extern "win64" fn set_is_available(p: *mut c_void, _item: *const u16, out: *mut i16) -> HRESULT {
    if p.is_null() { return E_INVALIDARG; }
    if out.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(out, VARIANT_TRUE);
    S_OK
}
unsafe extern "win64" fn set_get_auto_start(p: *mut c_void, out: *mut i16) -> HRESULT {
    let this = WmpComObj::from_settings(p);
    if this.is_null() { return E_INVALIDARG; }
    if out.is_null() { return E_POINTER; }
    let v = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).auto_start;
    std::ptr::write_unaligned(out, if v { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn set_put_auto_start(p: *mut c_void, v: i16) -> HRESULT {
    let this = WmpComObj::from_settings(p);
    if this.is_null() { return E_INVALIDARG; }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).auto_start = v != 0;
    S_OK
}
unsafe extern "win64" fn set_get_base_url(p: *mut c_void, out: *mut *mut u16) -> HRESULT {
    let this = WmpComObj::from_settings(p);
    if this.is_null() { return E_INVALIDARG; }
    let s = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).base_url.clone();
    write_bstr_out(out, &s)
}
unsafe extern "win64" fn set_put_base_url(p: *mut c_void, v: *const u16) -> HRESULT {
    let this = WmpComObj::from_settings(p);
    if this.is_null() { return E_INVALIDARG; }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).base_url = read_bstr_opt(v);
    S_OK
}
unsafe extern "win64" fn set_get_default_frame(p: *mut c_void, out: *mut *mut u16) -> HRESULT {
    let this = WmpComObj::from_settings(p);
    if this.is_null() { return E_INVALIDARG; }
    let s = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).default_frame.clone();
    write_bstr_out(out, &s)
}
unsafe extern "win64" fn set_put_default_frame(p: *mut c_void, v: *const u16) -> HRESULT {
    let this = WmpComObj::from_settings(p);
    if this.is_null() { return E_INVALIDARG; }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).default_frame = read_bstr_opt(v);
    S_OK
}
unsafe extern "win64" fn set_get_invoke_urls(p: *mut c_void, out: *mut i16) -> HRESULT {
    let this = WmpComObj::from_settings(p);
    if this.is_null() { return E_INVALIDARG; }
    if out.is_null() { return E_POINTER; }
    let v = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).invoke_urls;
    std::ptr::write_unaligned(out, if v { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn set_put_invoke_urls(p: *mut c_void, v: i16) -> HRESULT {
    let this = WmpComObj::from_settings(p);
    if this.is_null() { return E_INVALIDARG; }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).invoke_urls = v != 0;
    S_OK
}
unsafe extern "win64" fn set_get_mute(p: *mut c_void, out: *mut i16) -> HRESULT {
    let this = WmpComObj::from_settings(p);
    if this.is_null() { return E_INVALIDARG; }
    if out.is_null() { return E_POINTER; }
    let v = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).mute;
    std::ptr::write_unaligned(out, if v { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn set_put_mute(p: *mut c_void, v: i16) -> HRESULT {
    let this = WmpComObj::from_settings(p);
    if this.is_null() { return E_INVALIDARG; }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).mute = v != 0;
    S_OK
}
unsafe extern "win64" fn set_get_play_count(p: *mut c_void, out: *mut i32) -> HRESULT {
    let this = WmpComObj::from_settings(p);
    if this.is_null() { return E_INVALIDARG; }
    if out.is_null() { return E_POINTER; }
    let v = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).play_count;
    std::ptr::write_unaligned(out, v);
    S_OK
}
unsafe extern "win64" fn set_put_play_count(p: *mut c_void, v: i32) -> HRESULT {
    let this = WmpComObj::from_settings(p);
    if this.is_null() || v <= 0 { return E_INVALIDARG; }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).play_count = v;
    S_OK
}
unsafe extern "win64" fn set_get_rate(p: *mut c_void, out: *mut f64) -> HRESULT {
    let this = WmpComObj::from_settings(p);
    if this.is_null() { return E_INVALIDARG; }
    if out.is_null() { return E_POINTER; }
    let v = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).rate;
    std::ptr::write_unaligned(out, v);
    S_OK
}
unsafe extern "win64" fn set_put_rate_impl(p: *mut c_void, rate: f64) -> HRESULT {
    let this = WmpComObj::from_settings(p);
    if this.is_null() || rate <= 0.0 || !rate.is_finite() {
        return E_INVALIDARG;
    }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).rate = rate;
    S_OK
}
crate::win64_bridge!(fn set_put_rate_impl(*mut c_void, f64) -> HRESULT);

unsafe extern "win64" fn set_get_balance(p: *mut c_void, out: *mut i32) -> HRESULT {
    let this = WmpComObj::from_settings(p);
    if this.is_null() { return E_INVALIDARG; }
    if out.is_null() { return E_POINTER; }
    let v = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).balance;
    std::ptr::write_unaligned(out, v);
    S_OK
}
unsafe extern "win64" fn set_put_balance(p: *mut c_void, v: i32) -> HRESULT {
    let this = WmpComObj::from_settings(p);
    if this.is_null() { return E_INVALIDARG; }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).balance = v.clamp(-100, 100);
    S_OK
}
unsafe extern "win64" fn set_get_volume(p: *mut c_void, out: *mut i32) -> HRESULT {
    let this = WmpComObj::from_settings(p);
    if this.is_null() { return E_INVALIDARG; }
    if out.is_null() { return E_POINTER; }
    let v = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).volume;
    std::ptr::write_unaligned(out, v);
    S_OK
}
unsafe extern "win64" fn set_put_volume(p: *mut c_void, v: i32) -> HRESULT {
    let this = WmpComObj::from_settings(p);
    if this.is_null() { return E_INVALIDARG; }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).volume = v.clamp(0, 100);
    S_OK
}
unsafe extern "win64" fn set_get_mode(p: *mut c_void, mode: *const u16, out: *mut i16) -> HRESULT {
    let this = WmpComObj::from_settings(p);
    if this.is_null() { return E_INVALIDARG; }
    if out.is_null() { return E_POINTER; }
    let k = read_bstr_opt(mode);
    let v = (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .modes
        .get(&k)
        .copied()
        .unwrap_or(false);
    std::ptr::write_unaligned(out, if v { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn set_set_mode(p: *mut c_void, mode: *const u16, v: i16) -> HRESULT {
    let this = WmpComObj::from_settings(p);
    if this.is_null() { return E_INVALIDARG; }
    let k = read_bstr_opt(mode);
    (*this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .modes
        .insert(k, v != 0);
    S_OK
}
unsafe extern "win64" fn set_get_err_dialogs(p: *mut c_void, out: *mut i16) -> HRESULT {
    let this = WmpComObj::from_settings(p);
    if this.is_null() { return E_INVALIDARG; }
    if out.is_null() { return E_POINTER; }
    let v = (*this).state.lock().unwrap_or_else(|e| e.into_inner()).enable_error_dialogs;
    std::ptr::write_unaligned(out, if v { VARIANT_TRUE } else { VARIANT_FALSE });
    S_OK
}
unsafe extern "win64" fn set_put_err_dialogs(p: *mut c_void, v: i16) -> HRESULT {
    let this = WmpComObj::from_settings(p);
    if this.is_null() { return E_INVALIDARG; }
    (*this).state.lock().unwrap_or_else(|e| e.into_inner()).enable_error_dialogs = v != 0;
    S_OK
}

fn wmp_settings_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 30]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            set_qi as *const () as usize,                      // 0
            set_add_ref as *const () as usize,                 // 1
            set_release as *const () as usize,                 // 2
            ctrl_ti_cnt as *const () as usize,                 // 3
            ctrl_ti as *const () as usize,                     // 4
            ctrl_ids as *const () as usize,                    // 5
            ctrl_inv as *const () as usize,                    // 6
            set_is_available as *const () as usize,            // 7
            set_get_auto_start as *const () as usize,          // 8
            set_put_auto_start as *const () as usize,          // 9
            set_get_base_url as *const () as usize,            // 10
            set_put_base_url as *const () as usize,            // 11
            set_get_default_frame as *const () as usize,       // 12
            set_put_default_frame as *const () as usize,       // 13
            set_get_invoke_urls as *const () as usize,         // 14
            set_put_invoke_urls as *const () as usize,         // 15
            set_get_mute as *const () as usize,                // 16
            set_put_mute as *const () as usize,                // 17
            set_get_play_count as *const () as usize,          // 18
            set_put_play_count as *const () as usize,          // 19
            set_get_rate as *const () as usize,                // 20: get_rate
            crate::bridge_entry!(set_put_rate_impl) as usize,  // 21: put_rate (f64 bridged!)
            set_get_balance as *const () as usize,             // 22
            set_put_balance as *const () as usize,             // 23
            set_get_volume as *const () as usize,              // 24
            set_put_volume as *const () as usize,              // 25
            set_get_mode as *const () as usize,                // 26
            set_set_mode as *const () as usize,                // 27
            set_get_err_dialogs as *const () as usize,         // 28
            set_put_err_dialogs as *const () as usize,         // 29
        ]
    })
}

// --- IPersistStreamInit secondary vtable (9 slots) ---
unsafe extern "win64" fn ps_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    WmpComObj::query_interface(WmpComObj::from_persist(p), riid, ppv)
}
unsafe extern "win64" fn ps_add_ref(p: *mut c_void) -> u32 { WmpComObj::add_ref(WmpComObj::from_persist(p)) }
unsafe extern "win64" fn ps_release(p: *mut c_void) -> u32 { WmpComObj::release(WmpComObj::from_persist(p)) }
unsafe extern "win64" fn ps_get_clsid(p: *mut c_void, out: *mut Guid) -> HRESULT {
    if p.is_null() { return E_INVALIDARG; }
    if out.is_null() { return E_POINTER; }
    write_guid(out, CLSID_WindowsMediaPlayer);
    S_OK
}
unsafe extern "win64" fn ps_is_dirty(p: *mut c_void) -> HRESULT {
    if p.is_null() { return E_INVALIDARG; }
    S_FALSE
}
unsafe extern "win64" fn ps_load(p: *mut c_void, _s: *mut c_void) -> HRESULT {
    if p.is_null() { return E_INVALIDARG; }
    S_OK
}
unsafe extern "win64" fn ps_save(p: *mut c_void, _s: *mut c_void, _c: BOOL) -> HRESULT {
    if p.is_null() { return E_INVALIDARG; }
    S_OK
}
unsafe extern "win64" fn ps_get_size_max(p: *mut c_void, pcb: *mut u64) -> HRESULT {
    if p.is_null() { return E_INVALIDARG; }
    if pcb.is_null() { return E_POINTER; }
    std::ptr::write_unaligned(pcb, 0);
    S_OK
}
unsafe extern "win64" fn ps_init_new(p: *mut c_void) -> HRESULT {
    if p.is_null() { return E_INVALIDARG; }
    S_OK
}

fn wmp_persist_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 9]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            ps_qi as *const () as usize,
            ps_add_ref as *const () as usize,
            ps_release as *const () as usize,
            ps_get_clsid as *const () as usize,
            ps_is_dirty as *const () as usize,
            ps_load as *const () as usize,
            ps_save as *const () as usize,
            ps_get_size_max as *const () as usize,
            ps_init_new as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory
// ---------------------------------------------------------------------------

struct WmpFactoryInner;
impl Drop for WmpFactoryInner {
    fn drop(&mut self) {
        ACTIVE_OBJECTS.fetch_sub(1, Ordering::AcqRel);
    }
}
type PFactory = *mut ComObj<WmpFactoryInner>;

unsafe extern "win64" fn cf_qi(this: PFactory, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}
unsafe extern "win64" fn cf_create_instance(
    _this: PFactory,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    if !outer.is_null() { return CLASS_E_NOAGGREGATION; }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let obj = Box::into_raw(Box::new(WmpComObj {
        player4_vtbl: wmp_player4_vtbl(),
        player_vtbl: wmp_player1_vtbl(),
        controls_vtbl: wmp_controls_vtbl(),
        settings_vtbl: wmp_settings_vtbl(),
        persist_vtbl: wmp_persist_vtbl(),
        refs: AtomicU32::new(1),
        state: Mutex::new(WmpPlayerState::default()),
    }));
    let hr = WmpComObj::query_interface(obj, riid, ppv);
    WmpComObj::release(obj);
    hr
}
unsafe extern "win64" fn cf_lock_server(_this: PFactory, lock: BOOL) -> HRESULT {
    if lock != 0 {
        SERVER_LOCKS.fetch_add(1, Ordering::AcqRel);
    } else {
        let _ = SERVER_LOCKS.fetch_update(Ordering::AcqRel, Ordering::Acquire, |v| {
            Some(v.saturating_sub(1))
        });
    }
    S_OK
}

fn factory_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<WmpFactoryInner> as *const () as usize,
            com_release::<WmpFactoryInner> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// DLL Exports (Wine 11.23 wmp.spec)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    if ACTIVE_OBJECTS.load(Ordering::Acquire) == 0 && SERVER_LOCKS.load(Ordering::Acquire) == 0 {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DllGetClassObject(
    rclsid: *const Guid,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() { return E_POINTER; }
    write_null_out(ppv);
    let Some(clsid) = read_guid(rclsid) else { return E_INVALIDARG; };
    if clsid != CLSID_WindowsMediaPlayer {
        return CLASS_E_CLASSNOTAVAILABLE;
    }
    ACTIVE_OBJECTS.fetch_add(1, Ordering::AcqRel);
    let fac = ComObj::new(factory_vtbl(), WmpFactoryInner);
    let hr = cf_qi(fac, riid, ppv);
    ComObj::release(fac);
    hr
}

pub unsafe extern "win64" fn DllRegisterServer() -> HRESULT { S_OK }
pub unsafe extern "win64" fn DllUnregisterServer() -> HRESULT { S_OK }

#[allow(dead_code)]
fn _keep_imports() {
    let _ = SysFreeString;
    let _ = com_call_release;
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_qi, com_call_release, com_call_slot};

    #[test]
    fn exports_and_ordinals_present_in_wmp_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls.iter().find(|d| d.name == "wmp.dll").expect("wmp.dll registered");
        for sym in [
            "DllCanUnloadNow",
            "DllGetClassObject",
            "DllRegisterServer",
            "DllUnregisterServer",
        ] {
            assert!(dll.exports.iter().any(|e| e.name == sym), "missing export {sym}");
        }
        for ord in [3000u16, 3002, 3003, 3004] {
            assert!(dll.ordinals.iter().any(|(o, _)| *o == ord), "missing ordinal {ord}");
        }
    }

    #[test]
    fn wmp_player4_controls_settings_media_roundtrip() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_WindowsMediaPlayer, &IID_IClassFactory, &mut cf), S_OK);
            let mut p4: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(cf, 3, 0, &IID_IWMPPlayer4 as *const Guid as u64, &mut p4 as *mut _ as u64),
                S_OK
            );
            assert!(!p4.is_null());

            // Verify IWMPPlayer (legacy interface) via QI
            let mut p1: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(p4, &IID_IWMPPlayer, &mut p1), S_OK);

            // put_URL -> transitions to WMPOS_MEDIA_OPEN & WMPPS_PLAYING (autoStart = true)
            let url_w = to_wide_z("C:\\media\\intro.wmv");
            let url_b = SysAllocString(url_w.as_ptr());
            assert_eq!(com_call_slot(p4, 9, url_b as u64, 0, 0), S_OK);
            SysFreeString(url_b);

            let mut open_st = 0i32;
            let mut play_st = 0i32;
            assert_eq!(com_call_slot(p4, 10, &mut open_st as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(p4, 11, &mut play_st as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(open_st, WMPOS_MEDIA_OPEN);
            assert_eq!(play_st, WMPPS_PLAYING);

            // get_controls (slot 12) -> pause, seek, get_currentPositionString
            let mut ctrl: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(p4, 12, &mut ctrl as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(ctrl, 10, 0, 0, 0), S_OK); // pause
            assert_eq!(com_call_slot(p4, 11, &mut play_st as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(play_st, WMPPS_PAUSED);

            // Test put_currentPosition impl directly (vtable slot 14 uses win64_bridge!)
            assert_eq!(ctrl_put_pos_impl(ctrl, 125.0), S_OK);
            let mut pos = 0.0f64;
            assert_eq!(com_call_slot(ctrl, 13, &mut pos as *mut _ as u64, 0, 0), S_OK);
            assert!((pos - 125.0).abs() < 1e-9);
            let mut pos_str: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(ctrl, 15, &mut pos_str as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(from_wide(pos_str), "02:05");
            SysFreeString(pos_str);

            // get_settings (slot 13) -> volume clamping, mute, rate
            let mut settings: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(p4, 13, &mut settings as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(settings, 25, 150, 0, 0), S_OK); // clamped to 100
            let mut vol = 0i32;
            assert_eq!(com_call_slot(settings, 24, &mut vol as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(vol, 100);
            assert_eq!(set_put_rate_impl(settings, 1.5), S_OK);
            let mut rate = 0.0f64;
            assert_eq!(com_call_slot(settings, 20, &mut rate as *mut _ as u64, 0, 0), S_OK);
            assert!((rate - 1.5).abs() < 1e-9);

            // uiMode validation (put_uiMode slot 37, get_uiMode slot 38)
            let mini_w = to_wide_z("mini");
            let mini_b = SysAllocString(mini_w.as_ptr());
            assert_eq!(com_call_slot(p4, 37, mini_b as u64, 0, 0), S_OK);
            SysFreeString(mini_b);
            let mut got_ui: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(p4, 38, &mut got_ui as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(from_wide(got_ui), "mini");
            SysFreeString(got_ui);

            // get_currentMedia (slot 14) -> IWMPMedia
            let mut med: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(p4, 14, &mut med as *mut _ as u64, 0, 0), S_OK);
            assert!(!med.is_null());
            let mut mname: *mut u16 = std::ptr::null_mut();
            assert_eq!(com_call_slot(med, 9, &mut mname as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(from_wide(mname), "intro.wmv");
            SysFreeString(mname);

            com_call_release(med);
            com_call_release(settings);
            com_call_release(ctrl);
            com_call_release(p1);
            com_call_release(p4);
            com_call_release(cf);
        }
    }

    #[test]
    fn secondary_vtables_reject_null_this_and_playlist_creation() {
        unsafe {
            let mut out: *mut c_void = 0x1 as *mut c_void;
            assert_eq!(p1_qi(std::ptr::null_mut(), &IID_IUnknown, &mut out), E_INVALIDARG);
            assert!(out.is_null());
            assert_eq!(p1_add_ref(std::ptr::null_mut()), 0);
            assert_eq!(p1_release(std::ptr::null_mut()), 0);
            assert_eq!(p1_close(std::ptr::null_mut()), E_INVALIDARG);

            assert_eq!(ctrl_play(std::ptr::null_mut()), E_INVALIDARG);
            let mut pos = 0.0f64;
            assert_eq!(ctrl_get_pos(std::ptr::null_mut(), &mut pos), E_INVALIDARG);
            assert_eq!(ctrl_put_pos_impl(std::ptr::null_mut(), 1.0), E_INVALIDARG);

            let mut vol = 0i32;
            assert_eq!(set_get_volume(std::ptr::null_mut(), &mut vol), E_INVALIDARG);
            assert_eq!(set_put_volume(std::ptr::null_mut(), 50), E_INVALIDARG);
            assert_eq!(set_put_rate_impl(std::ptr::null_mut(), 1.0), E_INVALIDARG);

            let mut clsid = Guid::ZERO;
            assert_eq!(ps_get_clsid(std::ptr::null_mut(), &mut clsid), E_INVALIDARG);
            assert_eq!(ps_init_new(std::ptr::null_mut()), E_INVALIDARG);

            // Verify get_currentPlaylist allocates and caches cleanly
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_WindowsMediaPlayer, &IID_IClassFactory, &mut cf), S_OK);
            let mut p4: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(cf, 3, 0, &IID_IWMPPlayer4 as *const Guid as u64, &mut p4 as *mut _ as u64),
                S_OK
            );
            let mut pl1: *mut c_void = std::ptr::null_mut();
            let mut pl2: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_slot(p4, 21, &mut pl1 as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(p4, 21, &mut pl2 as *mut _ as u64, 0, 0), S_OK);
            assert_eq!(pl1, pl2);
            com_call_release(pl2);
            com_call_release(pl1);
            com_call_release(p4);
            com_call_release(cf);
        }
    }
}
