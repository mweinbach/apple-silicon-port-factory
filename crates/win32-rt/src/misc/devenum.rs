// Ported from Wine 11.23 dlls/devenum/ (LGPL-2.1-or-later)
//! `devenum.dll`: DirectShow System Device Enumerator (`CLSID_SystemDeviceEnum`,
//! `CLSID_CDeviceMoniker`) exposing `ICreateDevEnum`, `IParseDisplayName`,
//! `IEnumMoniker`, `IMoniker`, and `IPropertyBag`.

#![allow(non_upper_case_globals)]

use crate::com::{
    com_add_ref, com_release, guid, qi_helper, read_guid,
    register_vtable_once, write_guid, write_null_out, ComObj, Guid, IID_IClassFactory,
    IID_IPersist,
};
use crate::misc::oleaut32::SysAllocString;
use crate::misc::quartz::abi::{
    alloc_cotask_wide, CLASS_E_CLASSNOTAVAILABLE, CLASS_E_NOAGGREGATION, CLSID_ACMWrapper,
    CLSID_AVIDec, CLSID_AsyncReader, CLSID_AudioRender, CLSID_AviSplitter, CLSID_Colour,
    CLSID_DSoundRender, CLSID_VideoRenderer, CLSID_WAVEParser,
};
use crate::strings::from_wide;
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// CLSIDs & IIDs (devenum.idl / devenum_classes.idl / objidl.idl / oaidl.idl)
// ---------------------------------------------------------------------------

pub const CLSID_SystemDeviceEnum: Guid = guid("62be5d10-60eb-11d0-bd3b-00a0c911ce86");
pub const CLSID_CDeviceMoniker: Guid = guid("4315d437-5b8c-11d0-bd3b-00a0c911ce86");

pub const CLSID_AudioCompressorCategory: Guid = guid("33d9a761-90c8-11d0-bd43-00a0c911ce86");
pub const CLSID_VideoCompressorCategory: Guid = guid("33d9a760-90c8-11d0-bd43-00a0c911ce86");
pub const CLSID_LegacyAmFilterCategory: Guid = guid("083863f1-70de-11d0-bd40-00a0c911ce86");
pub const CLSID_VideoInputDeviceCategory: Guid = guid("860bb310-5d01-11d0-bd3b-00a0c911ce86");
pub const CLSID_AudioInputDeviceCategory: Guid = guid("33d9a762-90c8-11d0-bd43-00a0c911ce86");
pub const CLSID_AudioRendererCategory: Guid = guid("e0f158e1-cb04-11d0-bd4e-00a0c911ce86");
pub const CLSID_MidiRendererCategory: Guid = guid("4efe2452-168a-11d1-bc76-00c04fb9453b");
pub const CLSID_ActiveMovieCategories: Guid = guid("da4e3da0-d07d-11d0-bd50-00a0c911ce86");

pub const IID_ICreateDevEnum: Guid = guid("29840822-5b84-11d0-bd3b-00a0c911ce86");
pub const IID_IEnumMoniker: Guid = guid("00000102-0000-0000-c000-000000000046");
pub const IID_IMoniker: Guid = guid("0000000f-0000-0000-c000-000000000046");
pub const IID_IPersistStream: Guid = guid("00000109-0000-0000-c000-000000000046");
pub const IID_IPropertyBag: Guid = guid("55272a00-42cb-11ce-8135-00aa004bb851");
pub const IID_IParseDisplayName: Guid = guid("0000011a-0000-0000-c000-000000000046");

const MK_E_SYNTAX: HRESULT = 0x8004_01E4u32 as HRESULT;
const MK_E_NOINVERSE: HRESULT = 0x8004_01ECu32 as HRESULT;
const MK_E_NOPREFIX: HRESULT = 0x8004_01EEu32 as HRESULT;
const MK_E_NOTBINDABLE: HRESULT = 0x8004_01E8u32 as HRESULT;
const HRESULT_FROM_FILE_NOT_FOUND: HRESULT = 0x8007_0002u32 as HRESULT;
const VT_EMPTY: u16 = 0;
const VT_I4: u16 = 3;
const VT_BSTR: u16 = 8;

fn format_guid_braced(g: &Guid) -> String {
    format!(
        "{{{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        g.d1,
        g.d2,
        g.d3,
        g.d4[0],
        g.d4[1],
        g.d4[2],
        g.d4[3],
        g.d4[4],
        g.d4[5],
        g.d4[6],
        g.d4[7],
    )
}

fn parse_guid_braced(s: &str) -> Option<Guid> {
    let trimmed = s.trim().trim_start_matches('{').trim_end_matches('}');
    let bytes = trimmed.as_bytes();
    if bytes.len() != 36 || bytes[8] != b'-' || bytes[13] != b'-' || bytes[18] != b'-' || bytes[23] != b'-'
    {
        return None;
    }
    let d1 = u32::from_str_radix(trimmed.get(0..8)?, 16).ok()?;
    let d2 = u16::from_str_radix(trimmed.get(9..13)?, 16).ok()?;
    let d3 = u16::from_str_radix(trimmed.get(14..18)?, 16).ok()?;
    let mut d4 = [0u8; 8];
    d4[0] = u8::from_str_radix(trimmed.get(19..21)?, 16).ok()?;
    d4[1] = u8::from_str_radix(trimmed.get(21..23)?, 16).ok()?;
    for i in 0..6 {
        let off = 24 + i * 2;
        d4[2 + i] = u8::from_str_radix(trimmed.get(off..off + 2)?, 16).ok()?;
    }
    Some(Guid::new(d1, d2, d3, d4))
}

#[derive(Clone, Debug)]
enum PropVal {
    Str(String),
    I32(i32),
}

#[derive(Clone, Debug)]
struct DeviceEntry {
    clsid: Option<Guid>,
    display_name: String,
    props: HashMap<String, PropVal>,
}

impl DeviceEntry {
    fn filter_entry(category: Guid, clsid: Guid, friendly_name: &str) -> Self {
        let clsid_str = format_guid_braced(&clsid);
        let cat_str = format_guid_braced(&category);
        let display_name = format!("@device:sw:{cat_str}\\{clsid_str}");
        let mut props = HashMap::new();
        props.insert("FriendlyName".to_string(), PropVal::Str(friendly_name.to_string()));
        props.insert("CLSID".to_string(), PropVal::Str(clsid_str));
        Self {
            clsid: Some(clsid),
            display_name,
            props,
        }
    }

    fn codec_entry(category: Guid, fcc: &str, friendly_name: &str, clsid: Guid) -> Self {
        let cat_str = format_guid_braced(&category);
        let clsid_str = format_guid_braced(&clsid);
        let display_name = format!("@device:cm:{cat_str}\\{fcc}");
        let mut props = HashMap::new();
        props.insert("FriendlyName".to_string(), PropVal::Str(friendly_name.to_string()));
        props.insert("Description".to_string(), PropVal::Str(friendly_name.to_string()));
        props.insert("FccHandler".to_string(), PropVal::Str(fcc.to_string()));
        props.insert("CLSID".to_string(), PropVal::Str(clsid_str));
        Self {
            clsid: Some(clsid),
            display_name,
            props,
        }
    }
}

fn entries_for_category(cat: &Guid) -> Vec<DeviceEntry> {
    if *cat == CLSID_AudioRendererCategory {
        let mut dsound =
            DeviceEntry::filter_entry(*cat, CLSID_DSoundRender, "Default DirectSound Device");
        dsound.props.insert("DSGuid".to_string(), PropVal::Str(format_guid_braced(&Guid::ZERO)));
        let mut wave =
            DeviceEntry::filter_entry(*cat, CLSID_AudioRender, "Default WaveOut Device");
        wave.props.insert("WaveOutId".to_string(), PropVal::I32(-1));
        vec![dsound, wave]
    } else if *cat == CLSID_LegacyAmFilterCategory {
        vec![
            DeviceEntry::filter_entry(*cat, CLSID_VideoRenderer, "Video Renderer"),
            DeviceEntry::filter_entry(*cat, CLSID_AsyncReader, "File Source (Async.)"),
            DeviceEntry::filter_entry(*cat, CLSID_AviSplitter, "AVI Splitter"),
            DeviceEntry::filter_entry(*cat, CLSID_AVIDec, "AVI Decompressor"),
            DeviceEntry::filter_entry(*cat, CLSID_WAVEParser, "Wave Parser"),
            DeviceEntry::filter_entry(*cat, CLSID_ACMWrapper, "ACM Wrapper"),
            DeviceEntry::filter_entry(*cat, CLSID_Colour, "Color Space Converter"),
            DeviceEntry::filter_entry(
                *cat,
                crate::misc::qedit::CLSID_SampleGrabber,
                "SampleGrabber",
            ),
            DeviceEntry::filter_entry(
                *cat,
                crate::misc::qedit::CLSID_NullRenderer,
                "Null Renderer",
            ),
        ]
    } else if *cat == CLSID_VideoCompressorCategory {
        vec![
            DeviceEntry::codec_entry(
                *cat,
                "mrle",
                "Microsoft RLE",
                crate::misc::qcap::CLSID_AVICo,
            ),
            DeviceEntry::codec_entry(
                *cat,
                "DIB ",
                "Full Frames (Uncompressed)",
                crate::misc::qcap::CLSID_AVICo,
            ),
        ]
    } else if *cat == CLSID_AudioCompressorCategory {
        vec![DeviceEntry::codec_entry(*cat, "PCM ", "PCM", CLSID_ACMWrapper)]
    } else if *cat == CLSID_AudioInputDeviceCategory {
        let mut mic = DeviceEntry::filter_entry(
            *cat,
            crate::misc::qcap::CLSID_AudioRecord,
            "Default Audio Capture Device",
        );
        mic.props.insert("WaveInId".to_string(), PropVal::I32(-1));
        vec![mic]
    } else {
        Vec::new()
    }
}

// ---------------------------------------------------------------------------
// IPropertyBag
// ---------------------------------------------------------------------------

struct PropertyBagInner {
    props: Mutex<HashMap<String, PropVal>>,
}

unsafe extern "win64" fn pbag_qi(
    this: *mut ComObj<PropertyBagInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IPropertyBag])
}

unsafe extern "win64" fn pbag_read(
    this: *mut ComObj<PropertyBagInner>,
    psz_prop_name: LPCWSTR,
    p_var: *mut u8,
    _p_err_log: *mut c_void,
) -> HRESULT {
    if psz_prop_name.is_null() || p_var.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let key = from_wide(psz_prop_name);
    let val = {
        let props = ComObj::inner(this).props.lock().unwrap_or_else(|e| e.into_inner());
        props
            .iter()
            .find(|(k, _)| k.eq_ignore_ascii_case(&key))
            .map(|(_, v)| v.clone())
    };
    let Some(val) = val else {
        return HRESULT_FROM_FILE_NOT_FOUND;
    };
    let req_vt = std::ptr::read_unaligned(p_var as *const u16);
    match val {
        PropVal::Str(s) => {
            if req_vt != VT_EMPTY && req_vt != VT_BSTR {
                return E_INVALIDARG;
            }
            let wide: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
            let bstr = SysAllocString(wide.as_ptr());
            if bstr.is_null() {
                return E_OUTOFMEMORY;
            }
            std::ptr::write_bytes(p_var, 0, 24);
            std::ptr::write_unaligned(p_var as *mut u16, VT_BSTR);
            std::ptr::write_unaligned(p_var.add(8) as *mut *mut u16, bstr);
            S_OK
        }
        PropVal::I32(n) => {
            if req_vt != VT_EMPTY && req_vt != VT_I4 {
                return E_INVALIDARG;
            }
            std::ptr::write_bytes(p_var, 0, 24);
            std::ptr::write_unaligned(p_var as *mut u16, VT_I4);
            std::ptr::write_unaligned(p_var.add(8) as *mut i32, n);
            S_OK
        }
    }
}

unsafe extern "win64" fn pbag_write(
    this: *mut ComObj<PropertyBagInner>,
    psz_prop_name: LPCWSTR,
    p_var: *const u8,
) -> HRESULT {
    if psz_prop_name.is_null() || p_var.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let key = from_wide(psz_prop_name);
    let vt = std::ptr::read_unaligned(p_var as *const u16);
    let val = match vt {
        VT_BSTR => {
            let bstr = std::ptr::read_unaligned(p_var.add(8) as *const *const u16);
            let s = if bstr.is_null() {
                String::new()
            } else {
                from_wide(bstr)
            };
            PropVal::Str(s)
        }
        VT_I4 => PropVal::I32(std::ptr::read_unaligned(p_var.add(8) as *const i32)),
        _ => return E_INVALIDARG,
    };
    ComObj::inner(this)
        .props
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, val);
    S_OK
}

fn property_bag_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            pbag_qi as *const () as usize,
            com_add_ref::<PropertyBagInner> as *const () as usize,
            com_release::<PropertyBagInner> as *const () as usize,
            pbag_read as *const () as usize,
            pbag_write as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IMoniker (MediaCatMoniker)
// ---------------------------------------------------------------------------

struct DeviceMonikerInner {
    entry: DeviceEntry,
}

unsafe extern "win64" fn mon_qi(
    this: *mut ComObj<DeviceMonikerInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IPersist, IID_IPersistStream, IID_IMoniker])
}

unsafe extern "win64" fn mon_get_class_id(
    this: *mut ComObj<DeviceMonikerInner>,
    p_clsid: *mut Guid,
) -> HRESULT {
    if p_clsid.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    write_guid(p_clsid, CLSID_CDeviceMoniker);
    S_OK
}

unsafe extern "win64" fn mon_is_dirty(_this: *mut ComObj<DeviceMonikerInner>) -> HRESULT {
    S_FALSE
}

unsafe extern "win64" fn mon_load(
    _this: *mut ComObj<DeviceMonikerInner>,
    _p_stm: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn mon_save(
    _this: *mut ComObj<DeviceMonikerInner>,
    _p_stm: *mut c_void,
    _clear_dirty: BOOL,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn mon_get_size_max(
    _this: *mut ComObj<DeviceMonikerInner>,
    p_size: *mut u64,
) -> HRESULT {
    if p_size.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(p_size, 0);
    E_NOTIMPL
}

unsafe extern "win64" fn mon_bind_to_object(
    this: *mut ComObj<DeviceMonikerInner>,
    _pbc: *mut c_void,
    _pmk_left: *mut c_void,
    riid_result: *const Guid,
    ppv_result: *mut *mut c_void,
) -> HRESULT {
    if ppv_result.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv_result);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid_result) else {
        return E_POINTER;
    };
    let Some(clsid) = ComObj::inner(this).entry.clsid else {
        return MK_E_NOTBINDABLE;
    };
    if let Some(hr) = crate::misc::quartz::create_instance(&clsid, &iid, std::ptr::null_mut(), ppv_result) {
        return hr;
    }
    if let Some(hr) = crate::misc::qedit::create_instance(&clsid, &iid, std::ptr::null_mut(), ppv_result) {
        return hr;
    }
    if let Some(hr) = crate::misc::qcap::create_instance(&clsid, &iid, std::ptr::null_mut(), ppv_result) {
        return hr;
    }
    if let Some(hr) = crate::misc::qasf::create_instance(&clsid, &iid, std::ptr::null_mut(), ppv_result) {
        return hr;
    }
    if let Some(hr) = crate::misc::qdvd::create_instance(&clsid, &iid, std::ptr::null_mut(), ppv_result) {
        return hr;
    }
    CLASS_E_CLASSNOTAVAILABLE
}

unsafe extern "win64" fn mon_bind_to_storage(
    this: *mut ComObj<DeviceMonikerInner>,
    _pbc: *mut c_void,
    _pmk_left: *mut c_void,
    riid: *const Guid,
    ppv_obj: *mut *mut c_void,
) -> HRESULT {
    if ppv_obj.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv_obj);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    let props = ComObj::inner(this).entry.props.clone();
    let bag = ComObj::new(property_bag_vtable(), PropertyBagInner { props: Mutex::new(props) });
    let hr = pbag_qi(bag, &iid, ppv_obj);
    ComObj::release(bag);
    hr
}

unsafe extern "win64" fn mon_reduce(
    this: *mut ComObj<DeviceMonikerInner>,
    _pbc: *mut c_void,
    _how_far: u32,
    _ppmk_left: *mut *mut c_void,
    ppmk_reduced: *mut *mut c_void,
) -> HRESULT {
    if ppmk_reduced.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        write_null_out(ppmk_reduced);
        return E_INVALIDARG;
    }
    ComObj::add_ref(this);
    std::ptr::write_unaligned(ppmk_reduced, this as *mut c_void);
    0x0004_01E2 // MK_S_REDUCED_TO_SELF
}

unsafe extern "win64" fn mon_compose_with(
    _this: *mut ComObj<DeviceMonikerInner>,
    _pmk_right: *mut c_void,
    _only_if_not_generic: BOOL,
    ppmk_comp: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppmk_comp);
    E_NOTIMPL
}

unsafe extern "win64" fn mon_enum(
    _this: *mut ComObj<DeviceMonikerInner>,
    _forward: BOOL,
    ppenum: *mut *mut c_void,
) -> HRESULT {
    if ppenum.is_null() {
        return E_POINTER;
    }
    write_null_out(ppenum);
    S_OK
}

unsafe extern "win64" fn mon_is_equal(
    this: *mut ComObj<DeviceMonikerInner>,
    other: *mut c_void,
) -> HRESULT {
    if this.is_null() || other.is_null() {
        return S_FALSE;
    }
    if this as *mut c_void == other {
        return S_OK;
    }
    let vtbl = std::ptr::read_unaligned(other as *const *const usize);
    if vtbl == moniker_vtable() {
        let rhs = other as *const ComObj<DeviceMonikerInner>;
        if (*this).inner.entry.display_name == (*rhs).inner.entry.display_name {
            return S_OK;
        }
    }
    S_FALSE
}

unsafe extern "win64" fn mon_hash(
    this: *mut ComObj<DeviceMonikerInner>,
    pdw_hash: *mut u32,
) -> HRESULT {
    if pdw_hash.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut h = 2166136261u32;
    for &b in ComObj::inner(this).entry.display_name.as_bytes() {
        h ^= b as u32;
        h = h.wrapping_mul(16777619);
    }
    std::ptr::write_unaligned(pdw_hash, h);
    S_OK
}

unsafe extern "win64" fn mon_is_running(
    _this: *mut ComObj<DeviceMonikerInner>,
    _pbc: *mut c_void,
    _pmk_left: *mut c_void,
    _pmk_new: *mut c_void,
) -> HRESULT {
    S_FALSE
}

unsafe extern "win64" fn mon_get_time_of_last_change(
    _this: *mut ComObj<DeviceMonikerInner>,
    _pbc: *mut c_void,
    _pmk_left: *mut c_void,
    _p_ft: *mut FILETIME,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn mon_inverse(
    _this: *mut ComObj<DeviceMonikerInner>,
    ppmk: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppmk);
    MK_E_NOINVERSE
}

unsafe extern "win64" fn mon_common_prefix_with(
    _this: *mut ComObj<DeviceMonikerInner>,
    _other: *mut c_void,
    ppmk: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppmk);
    MK_E_NOPREFIX
}

unsafe extern "win64" fn mon_relative_path_to(
    _this: *mut ComObj<DeviceMonikerInner>,
    _other: *mut c_void,
    ppmk: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppmk);
    E_NOTIMPL
}

unsafe extern "win64" fn mon_get_display_name(
    this: *mut ComObj<DeviceMonikerInner>,
    _pbc: *mut c_void,
    _pmk_left: *mut c_void,
    ppsz_display_name: *mut *mut u16,
) -> HRESULT {
    if ppsz_display_name.is_null() {
        return E_POINTER;
    }
    write_null_out(ppsz_display_name);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let ptr = alloc_cotask_wide(&ComObj::inner(this).entry.display_name);
    if ptr.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(ppsz_display_name, ptr);
    S_OK
}

unsafe extern "win64" fn mon_parse_display_name(
    _this: *mut ComObj<DeviceMonikerInner>,
    _pbc: *mut c_void,
    _pmk_left: *mut c_void,
    _display_name: LPCWSTR,
    _pch_eaten: *mut u32,
    ppmk_out: *mut *mut c_void,
) -> HRESULT {
    write_null_out(ppmk_out);
    E_NOTIMPL
}

unsafe extern "win64" fn mon_is_system_moniker(
    this: *mut ComObj<DeviceMonikerInner>,
    pdw_mksys: *mut u32,
) -> HRESULT {
    if pdw_mksys.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(pdw_mksys, 0); // MKSYS_NONE
    S_FALSE
}

fn moniker_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 23]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            mon_qi as *const () as usize,
            com_add_ref::<DeviceMonikerInner> as *const () as usize,
            com_release::<DeviceMonikerInner> as *const () as usize,
            mon_get_class_id as *const () as usize,
            mon_is_dirty as *const () as usize,
            mon_load as *const () as usize,
            mon_save as *const () as usize,
            mon_get_size_max as *const () as usize,
            mon_bind_to_object as *const () as usize,
            mon_bind_to_storage as *const () as usize,
            mon_reduce as *const () as usize,
            mon_compose_with as *const () as usize,
            mon_enum as *const () as usize,
            mon_is_equal as *const () as usize,
            mon_hash as *const () as usize,
            mon_is_running as *const () as usize,
            mon_get_time_of_last_change as *const () as usize,
            mon_inverse as *const () as usize,
            mon_common_prefix_with as *const () as usize,
            mon_relative_path_to as *const () as usize,
            mon_get_display_name as *const () as usize,
            mon_parse_display_name as *const () as usize,
            mon_is_system_moniker as *const () as usize,
        ]
    })
}

fn create_device_moniker(entry: DeviceEntry) -> *mut c_void {
    ComObj::new(moniker_vtable(), DeviceMonikerInner { entry }) as *mut c_void
}

// ---------------------------------------------------------------------------
// IEnumMoniker
// ---------------------------------------------------------------------------

struct EnumMonikerInner {
    entries: Vec<DeviceEntry>,
    index: Mutex<usize>,
}

unsafe extern "win64" fn em_qi(
    this: *mut ComObj<EnumMonikerInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IEnumMoniker])
}

unsafe extern "win64" fn em_next(
    this: *mut ComObj<EnumMonikerInner>,
    celt: u32,
    rgelt: *mut *mut c_void,
    pcelt_fetched: *mut u32,
) -> HRESULT {
    if rgelt.is_null() {
        return E_POINTER;
    }
    if celt > 1 && pcelt_fetched.is_null() {
        return E_POINTER;
    }
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let batch: Vec<DeviceEntry> = {
        let mut idx = inner.index.lock().unwrap_or_else(|e| e.into_inner());
        let avail = inner.entries.len().saturating_sub(*idx);
        let n = (celt as usize).min(avail);
        let slice = inner.entries[*idx..*idx + n].to_vec();
        *idx += n;
        slice
    };
    for (i, entry) in batch.iter().enumerate() {
        std::ptr::write_unaligned(rgelt.add(i), create_device_moniker(entry.clone()));
    }
    let fetched = batch.len() as u32;
    if !pcelt_fetched.is_null() {
        std::ptr::write_unaligned(pcelt_fetched, fetched);
    }
    if fetched == celt { S_OK } else { S_FALSE }
}

unsafe extern "win64" fn em_skip(this: *mut ComObj<EnumMonikerInner>, celt: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let mut idx = inner.index.lock().unwrap_or_else(|e| e.into_inner());
    let next = idx.saturating_add(celt as usize);
    if next <= inner.entries.len() {
        *idx = next;
        S_OK
    } else {
        *idx = inner.entries.len();
        S_FALSE
    }
}

unsafe extern "win64" fn em_reset(this: *mut ComObj<EnumMonikerInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    *ComObj::inner(this).index.lock().unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn em_clone(
    this: *mut ComObj<EnumMonikerInner>,
    ppenum: *mut *mut c_void,
) -> HRESULT {
    if ppenum.is_null() {
        return E_POINTER;
    }
    write_null_out(ppenum);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let pos = *inner.index.lock().unwrap_or_else(|e| e.into_inner());
    let cloned = ComObj::new(
        enum_moniker_vtable(),
        EnumMonikerInner {
            entries: inner.entries.clone(),
            index: Mutex::new(pos),
        },
    );
    std::ptr::write_unaligned(ppenum, cloned as *mut c_void);
    S_OK
}

fn enum_moniker_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            em_qi as *const () as usize,
            com_add_ref::<EnumMonikerInner> as *const () as usize,
            com_release::<EnumMonikerInner> as *const () as usize,
            em_next as *const () as usize,
            em_skip as *const () as usize,
            em_reset as *const () as usize,
            em_clone as *const () as usize,
        ]
    })
}

pub(crate) fn create_empty_enum_moniker() -> *mut c_void {
    ComObj::new(
        enum_moniker_vtable(),
        EnumMonikerInner {
            entries: Vec::new(),
            index: Mutex::new(0),
        },
    ) as *mut c_void
}

pub(crate) fn create_filter_enum_moniker(items: &[(Guid, Guid, String)]) -> *mut c_void {
    let entries = items
        .iter()
        .map(|(cat, clsid, name)| DeviceEntry::filter_entry(*cat, *clsid, name))
        .collect();
    ComObj::new(
        enum_moniker_vtable(),
        EnumMonikerInner {
            entries,
            index: Mutex::new(0),
        },
    ) as *mut c_void
}

// ---------------------------------------------------------------------------
// CLSID_SystemDeviceEnum (ICreateDevEnum)
// ---------------------------------------------------------------------------

struct CreateDevEnumInner;

unsafe extern "win64" fn cde_qi(
    this: *mut ComObj<CreateDevEnumInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_ICreateDevEnum])
}

unsafe extern "win64" fn cde_create_class_enumerator(
    this: *mut ComObj<CreateDevEnumInner>,
    clsid_device_class: *const Guid,
    pp_enum_moniker: *mut *mut c_void,
    _dw_flags: u32,
) -> HRESULT {
    if pp_enum_moniker.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_enum_moniker);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let Some(cat) = read_guid(clsid_device_class) else {
        return E_POINTER;
    };
    let entries = entries_for_category(&cat);
    if entries.is_empty() {
        return S_FALSE;
    }
    let em = ComObj::new(
        enum_moniker_vtable(),
        EnumMonikerInner {
            entries,
            index: Mutex::new(0),
        },
    );
    std::ptr::write_unaligned(pp_enum_moniker, em as *mut c_void);
    S_OK
}

fn create_dev_enum_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cde_qi as *const () as usize,
            com_add_ref::<CreateDevEnumInner> as *const () as usize,
            com_release::<CreateDevEnumInner> as *const () as usize,
            cde_create_class_enumerator as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// CLSID_CDeviceMoniker (IParseDisplayName)
// ---------------------------------------------------------------------------

struct ParseDisplayNameInner;

unsafe extern "win64" fn pdn_qi(
    this: *mut ComObj<ParseDisplayNameInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IParseDisplayName])
}

unsafe extern "win64" fn pdn_parse_display_name(
    this: *mut ComObj<ParseDisplayNameInner>,
    _pbc: *mut c_void,
    psz_display_name: LPCWSTR,
    pch_eaten: *mut u32,
    ppmk_out: *mut *mut c_void,
) -> HRESULT {
    if ppmk_out.is_null() {
        return E_POINTER;
    }
    write_null_out(ppmk_out);
    if !pch_eaten.is_null() {
        std::ptr::write_unaligned(pch_eaten, 0);
    }
    if this.is_null() || psz_display_name.is_null() {
        return E_INVALIDARG;
    }
    let s = from_wide(psz_display_name);
    let rest = if let Some(r) = s.strip_prefix("@device:sw:") {
        r
    } else if let Some(r) = s.strip_prefix("@device:cm:") {
        r
    } else if let Some(r) = s.strip_prefix("@device:pnp:") {
        r
    } else {
        return MK_E_SYNTAX;
    };
    let Some((cat_part, inst_part)) = rest.split_once('\\') else {
        return MK_E_SYNTAX;
    };
    let Some(cat) = parse_guid_braced(cat_part) else {
        return MK_E_SYNTAX;
    };
    let inst_guid = parse_guid_braced(inst_part);
    let entry = if let Some(found) = entries_for_category(&cat).into_iter().find(|e| {
        e.display_name.eq_ignore_ascii_case(&s)
            || (inst_guid.is_some() && e.clsid == inst_guid)
    }) {
        found
    } else {
        let mut props = HashMap::new();
        props.insert("FriendlyName".to_string(), PropVal::Str(inst_part.to_string()));
        if let Some(g) = inst_guid {
            props.insert("CLSID".to_string(), PropVal::Str(format_guid_braced(&g)));
        }
        DeviceEntry {
            clsid: inst_guid,
            display_name: s.clone(),
            props,
        }
    };
    if !pch_eaten.is_null() {
        std::ptr::write_unaligned(pch_eaten, s.encode_utf16().count() as u32);
    }
    std::ptr::write_unaligned(ppmk_out, create_device_moniker(entry));
    S_OK
}

fn parse_display_name_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 4]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            pdn_qi as *const () as usize,
            com_add_ref::<ParseDisplayNameInner> as *const () as usize,
            com_release::<ParseDisplayNameInner> as *const () as usize,
            pdn_parse_display_name as *const () as usize,
        ]
    })
}

// ---------------------------------------------------------------------------
// IClassFactory & DLL Exports
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum DevenumClass {
    SystemDeviceEnum,
    DeviceMoniker,
}

fn classify_clsid(clsid: &Guid) -> Option<DevenumClass> {
    if *clsid == CLSID_SystemDeviceEnum {
        Some(DevenumClass::SystemDeviceEnum)
    } else if *clsid == CLSID_CDeviceMoniker {
        Some(DevenumClass::DeviceMoniker)
    } else {
        None
    }
}

unsafe fn instantiate(kind: DevenumClass, iid: &Guid, out: *mut *mut c_void) -> HRESULT {
    match kind {
        DevenumClass::SystemDeviceEnum => {
            let obj = ComObj::new(create_dev_enum_vtable(), CreateDevEnumInner);
            let hr = cde_qi(obj, iid, out);
            ComObj::release(obj);
            hr
        }
        DevenumClass::DeviceMoniker => {
            let obj = ComObj::new(parse_display_name_vtable(), ParseDisplayNameInner);
            let hr = pdn_qi(obj, iid, out);
            ComObj::release(obj);
            hr
        }
    }
}

/// COM factory entry point for `ole32!CoCreateInstance` integration.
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

struct DevenumCfInner {
    kind: DevenumClass,
}

unsafe extern "win64" fn dcf_qi(
    this: *mut ComObj<DevenumCfInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn dcf_create_instance(
    this: *mut ComObj<DevenumCfInner>,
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

unsafe extern "win64" fn dcf_lock_server(
    this: *mut ComObj<DevenumCfInner>,
    _lock: BOOL,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    S_OK
}

fn dcf_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dcf_qi as *const () as usize,
            com_add_ref::<DevenumCfInner> as *const () as usize,
            com_release::<DevenumCfInner> as *const () as usize,
            dcf_create_instance as *const () as usize,
            dcf_lock_server as *const () as usize,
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
    let cf = ComObj::new(dcf_vtable(), DevenumCfInner { kind });
    let hr = dcf_qi(cf, &iid, ppv);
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
    use crate::com::{com_call_release, com_call_slot, com_call_slot_raw};
    use crate::misc::ole32::CoTaskMemFree;
    use crate::misc::oleaut32::SysFreeString;
    use crate::misc::quartz::abi::IID_IBaseFilter;

    #[test]
    fn system_device_enum_and_moniker_property_bag() {
        unsafe {
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                DllGetClassObject(
                    &CLSID_SystemDeviceEnum as *const Guid as *const u8,
                    &IID_IClassFactory as *const Guid as *const u8,
                    &mut cf,
                ),
                S_OK
            );
            let mut dev_enum: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    cf,
                    3,
                    0,
                    (&IID_ICreateDevEnum as *const Guid) as u64,
                    (&mut dev_enum as *mut *mut c_void) as u64,
                ),
                S_OK
            );
            com_call_release(cf);

            // Empty category returns S_FALSE
            let mut empty_enum: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    dev_enum,
                    3,
                    (&CLSID_VideoInputDeviceCategory as *const Guid) as u64,
                    (&mut empty_enum as *mut *mut c_void) as u64,
                    0,
                ),
                S_FALSE
            );
            assert!(empty_enum.is_null());

            // AudioRendererCategory returns monikers with IPropertyBag & BindToObject
            let mut em: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(
                    dev_enum,
                    3,
                    (&CLSID_AudioRendererCategory as *const Guid) as u64,
                    (&mut em as *mut *mut c_void) as u64,
                    0,
                ),
                S_OK
            );
            let mut mon: *mut c_void = std::ptr::null_mut();
            let mut fetched = 0u32;
            assert_eq!(
                com_call_slot(
                    em,
                    3,
                    1,
                    (&mut mon as *mut *mut c_void) as u64,
                    (&mut fetched as *mut u32) as u64,
                ),
                S_OK
            );
            assert_eq!(fetched, 1);

            // BindToStorage -> IPropertyBag -> Read("FriendlyName")
            let mut bag: *mut c_void = std::ptr::null_mut();
            let hr = com_call_slot_raw(
                mon,
                9,
                &[
                    0,
                    0,
                    (&IID_IPropertyBag as *const Guid) as u64,
                    (&mut bag as *mut *mut c_void) as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(hr, S_OK);
            let prop_name: Vec<u16> = "FriendlyName\0".encode_utf16().collect();
            let mut var = [0u8; 24];
            assert_eq!(
                com_call_slot(bag, 3, prop_name.as_ptr() as u64, var.as_mut_ptr() as u64, 0),
                S_OK
            );
            assert_eq!(u16::from_le_bytes([var[0], var[1]]), VT_BSTR);
            let bstr = std::ptr::read_unaligned(var.as_ptr().add(8) as *const *mut u16);
            assert_eq!(from_wide(bstr), "Default DirectSound Device");
            SysFreeString(bstr);
            com_call_release(bag);

            // BindToObject -> IBaseFilter
            let mut flt: *mut c_void = std::ptr::null_mut();
            let bhr = com_call_slot_raw(
                mon,
                8,
                &[
                    0,
                    0,
                    (&IID_IBaseFilter as *const Guid) as u64,
                    (&mut flt as *mut *mut c_void) as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(bhr, S_OK);
            assert!(!flt.is_null());
            com_call_release(flt);

            // GetDisplayName & ParseDisplayName roundtrip
            let mut disp: *mut u16 = std::ptr::null_mut();
            assert_eq!(
                com_call_slot(mon, 20, 0, 0, (&mut disp as *mut *mut u16) as u64),
                S_OK
            );
            assert!(!disp.is_null());

            let mut pdn: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                create_instance(&CLSID_CDeviceMoniker, &IID_IParseDisplayName, std::ptr::null_mut(), &mut pdn),
                Some(S_OK)
            );
            let mut eaten = 0u32;
            let mut parsed: *mut c_void = std::ptr::null_mut();
            let phr = com_call_slot_raw(
                pdn,
                3,
                &[
                    0,
                    disp as u64,
                    (&mut eaten as *mut u32) as u64,
                    (&mut parsed as *mut *mut c_void) as u64,
                ],
            )
            .unwrap() as HRESULT;
            assert_eq!(phr, S_OK);
            assert!(eaten > 0);
            assert_eq!(com_call_slot(mon, 13, parsed as u64, 0, 0), S_OK); // IsEqual

            CoTaskMemFree(disp as *mut c_void);
            com_call_release(parsed);
            com_call_release(pdn);
            com_call_release(mon);
            com_call_release(em);
            com_call_release(dev_enum);
        }
    }

    #[test]
    fn exports_present_in_devenum_table() {
        let dlls = crate::misc::dlls();
        let dll = dlls.iter().find(|d| d.name == "devenum.dll").expect("devenum.dll missing");
        for name in ["DllCanUnloadNow", "DllGetClassObject", "DllRegisterServer", "DllUnregisterServer"] {
            assert!(dll.exports.iter().any(|e| e.name == name), "missing devenum export {name}");
        }
    }
}
