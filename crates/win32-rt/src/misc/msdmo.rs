// Ported from Wine 11.23 dlls/msdmo/ with media type and registry behavior
// updated against Wine 12.0-rc2 dlls/msdmo/{dmort,dmoreg}.c.
// Copyright (C) 2003 Michael Günnewig and CodeWeavers Inc. (Ulrich Czekalla)
// SPDX-License-Identifier: LGPL-2.1-or-later

//! `msdmo.dll`: DirectX Media Object (DMO) runtime and registration catalog.
//!
//! Implements:
//! - `DMO_MEDIA_TYPE` lifecycle: `MoInitMediaType`, `MoFreeMediaType`, `MoCopyMediaType`,
//!   `MoCreateMediaType`, `MoDeleteMediaType`, `MoDuplicateMediaType`.
//! - DMO registry & enumeration: `DMORegister`, `DMOUnregister`, `DMOEnum` (`IEnumDMO`),
//!   `DMOGetTypes`, `DMOGetName` (pre-populated with the builtin audio DMOs from
//!   `resampledmo.dll` and `dsdmo.dll`).
//! - GUID string conversions: `DMOGuidToStrA`, `DMOGuidToStrW`, `DMOStrToGuidA`, `DMOStrToGuidW`.

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_release, com_release, guid, qi_helper, read_guid,
    register_vtable_once, write_null_out, ComObj, Guid,
};
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree};
use crate::strings::{from_ansi, from_wide};
use crate::types::{
    BOOL, E_FAIL, E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, HRESULT, LPCSTR, LPCWSTR, LPSTR, LPWSTR,
    S_FALSE, S_OK,
};
use std::collections::BTreeMap;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ============================================================================
// Standard DMO Constants, Error Codes & GUIDs (mediaobj.idl / dmoreg.h / mediaerr.h)
// ============================================================================

pub const DMO_E_INVALIDSTREAMINDEX: HRESULT = 0x8004_0201u32 as i32;
pub const DMO_E_INVALIDTYPE: HRESULT = 0x8004_0202u32 as i32;
pub const DMO_E_TYPE_NOT_SET: HRESULT = 0x8004_0203u32 as i32;
pub const DMO_E_NOTACCEPTING: HRESULT = 0x8004_0204u32 as i32;
pub const DMO_E_TYPE_NOT_ACCEPTED: HRESULT = 0x8004_0205u32 as i32;
pub const DMO_E_NO_MORE_ITEMS: HRESULT = 0x8004_0206u32 as i32;

pub const DMO_REGISTERF_IS_KEYED: u32 = 0x0000_0001;
pub const DMO_ENUMF_INCLUDE_KEYED: u32 = 0x0000_0001;

pub const DMO_SET_TYPEF_TEST_ONLY: u32 = 0x0000_0001;
pub const DMO_SET_TYPEF_CLEAR: u32 = 0x0000_0002;

pub const DMO_INPUT_STATUSF_ACCEPT_DATA: u32 = 0x0000_0001;

pub const DMO_INPUT_DATA_BUFFERF_SYNCPOINT: u32 = 0x0000_0001;
pub const DMO_INPUT_DATA_BUFFERF_TIME: u32 = 0x0000_0002;
pub const DMO_INPUT_DATA_BUFFERF_TIMELENGTH: u32 = 0x0000_0004;

pub const DMO_OUTPUT_DATA_BUFFERF_SYNCPOINT: u32 = 0x0000_0001;
pub const DMO_OUTPUT_DATA_BUFFERF_TIME: u32 = 0x0000_0002;
pub const DMO_OUTPUT_DATA_BUFFERF_TIMELENGTH: u32 = 0x0000_0004;
pub const DMO_OUTPUT_DATA_BUFFERF_INCOMPLETE: u32 = 0x0100_0000;

pub const DMO_OUTPUT_STREAMF_WHOLE_SAMPLES: u32 = 0x0000_0001;
pub const DMO_OUTPUT_STREAMF_SINGLE_SAMPLE_PER_BUFFER: u32 = 0x0000_0002;
pub const DMO_OUTPUT_STREAMF_FIXED_SAMPLE_SIZE: u32 = 0x0000_0004;

pub const DMO_INPLACE_NORMAL: u32 = 0x0000_0000;
pub const DMO_INPLACE_ZERO: u32 = 0x0000_0001;

pub const IID_IEnumDMO: Guid = guid("2c3cd98a-2bfa-4a53-9c27-5249ba64ba0f");
pub const IID_IMediaBuffer: Guid = guid("59eff8b9-938c-4a26-82f2-95cb84cdc837");
pub const IID_IMediaObject: Guid = guid("d8ad0f58-5494-4102-97c5-ec798e59bcf4");
pub const IID_IMediaObjectInPlace: Guid = guid("651b9ad0-0fc7-4aa9-9538-d89931010741");

pub const DMOCATEGORY_AUDIO_DECODER: Guid = guid("57f2db8b-e6bb-4513-9d43-dcd2a6593125");
pub const DMOCATEGORY_AUDIO_ENCODER: Guid = guid("33d9a761-90c8-11d0-bd43-00a0c911ce86");
pub const DMOCATEGORY_VIDEO_DECODER: Guid = guid("4a69b442-28be-4991-969c-b500adf5d8a8");
pub const DMOCATEGORY_VIDEO_ENCODER: Guid = guid("33d9a760-90c8-11d0-bd43-00a0c911ce86");
pub const DMOCATEGORY_AUDIO_EFFECT: Guid = guid("f3602b3f-0592-48df-a4cd-674721e7ebeb");
pub const DMOCATEGORY_VIDEO_EFFECT: Guid = guid("d990ee14-776c-4723-be46-3da2f56f10b9");
pub const DMOCATEGORY_AUDIO_CAPTURE_EFFECT: Guid = guid("f665aaba-3e09-4920-aa5f-219811148f09");

pub const MEDIATYPE_AUDIO: Guid = guid("73647561-0000-0010-8000-00aa00389b71");
pub const MEDIASUBTYPE_PCM: Guid = guid("00000001-0000-0010-8000-00aa00389b71");
pub const MEDIASUBTYPE_IEEE_FLOAT: Guid = guid("00000003-0000-0010-8000-00aa00389b71");
pub const FORMAT_WAVEFORMATEX: Guid = guid("05589f81-c356-11ce-bf01-00aa0055595a");

// ============================================================================
// Win64 ABI Structures (mediaobj.idl / dmoreg.h)
// ============================================================================

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DmoMediaType {
    pub majortype: Guid,
    pub subtype: Guid,
    pub fixed_size_samples: BOOL,
    pub temporal_compression: BOOL,
    pub sample_size: u32,
    pub formattype: Guid,
    pub p_unk: *mut c_void,
    pub cb_format: u32,
    pub pb_format: *mut u8,
}

const _: () = assert!(std::mem::size_of::<DmoMediaType>() == 88);
const _: () = assert!(std::mem::offset_of!(DmoMediaType, formattype) == 44);
const _: () = assert!(std::mem::offset_of!(DmoMediaType, p_unk) == 64);
const _: () = assert!(std::mem::offset_of!(DmoMediaType, cb_format) == 72);
const _: () = assert!(std::mem::offset_of!(DmoMediaType, pb_format) == 80);

impl Default for DmoMediaType {
    fn default() -> Self {
        Self {
            majortype: Guid::ZERO,
            subtype: Guid::ZERO,
            fixed_size_samples: 0,
            temporal_compression: 0,
            sample_size: 0,
            formattype: Guid::ZERO,
            p_unk: std::ptr::null_mut(),
            cb_format: 0,
            pb_format: std::ptr::null_mut(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct DmoPartialMediaType {
    pub r#type: Guid,
    pub subtype: Guid,
}

const _: () = assert!(std::mem::size_of::<DmoPartialMediaType>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DmoOutputDataBuffer {
    pub p_buffer: *mut c_void,
    pub dw_status: u32,
    pub rt_timestamp: i64,
    pub rt_timelength: i64,
}

const _: () = assert!(std::mem::size_of::<DmoOutputDataBuffer>() == 32);

// ============================================================================
// Media Type Helpers (`Mo*`)
// ============================================================================

pub unsafe extern "win64" fn MoInitMediaType(pmedia: *mut DmoMediaType, cb_format: u32) -> HRESULT {
    if pmedia.is_null() {
        return E_POINTER;
    }
    // Win64 includes padding before both pointer fields. Write the whole wire
    // representation, as the upstream memset does, and leave it zeroed on OOM.
    pmedia.cast::<u8>().write_bytes(0, std::mem::size_of::<DmoMediaType>());
    if cb_format > 0 {
        // CoTaskMemFree uses the process heap. Request its zeroed allocation
        // directly so a large empty format does not eagerly touch every page.
        let mem = crate::heap::alloc(cb_format as usize, true) as *mut u8;
        if mem.is_null() {
            return E_OUTOFMEMORY;
        }
        std::ptr::addr_of_mut!((*pmedia).pb_format).write_unaligned(mem);
        std::ptr::addr_of_mut!((*pmedia).cb_format).write_unaligned(cb_format);
    }
    S_OK
}

pub unsafe extern "win64" fn MoFreeMediaType(pmedia: *mut DmoMediaType) -> HRESULT {
    if pmedia.is_null() {
        return E_POINTER;
    }
    // Clearing only owned pointers preserves cbFormat and all other metadata.
    // Clear before Release, since a guest IUnknown may re-enter this helper.
    let unk_ptr = std::ptr::addr_of_mut!((*pmedia).p_unk);
    let fmt_ptr = std::ptr::addr_of_mut!((*pmedia).pb_format);
    let unk = unk_ptr.read_unaligned();
    let fmt = fmt_ptr.read_unaligned();
    unk_ptr.write_unaligned(std::ptr::null_mut());
    fmt_ptr.write_unaligned(std::ptr::null_mut());
    if !unk.is_null() {
        com_call_release(unk);
    }
    if !fmt.is_null() {
        CoTaskMemFree(fmt as *mut c_void);
    }
    S_OK
}

pub unsafe extern "win64" fn MoCopyMediaType(
    pdst: *mut DmoMediaType,
    psrc: *const DmoMediaType,
) -> HRESULT {
    if pdst.is_null() || psrc.is_null() {
        return E_POINTER;
    }
    let src = std::ptr::read_unaligned(psrc);
    let mut dst = DmoMediaType {
        majortype: src.majortype,
        subtype: src.subtype,
        fixed_size_samples: src.fixed_size_samples,
        temporal_compression: src.temporal_compression,
        sample_size: src.sample_size,
        formattype: src.formattype,
        p_unk: std::ptr::null_mut(),
        cb_format: src.cb_format,
        pb_format: std::ptr::null_mut(),
    };

    if !src.pb_format.is_null() && src.cb_format > 0 {
        let mem = CoTaskMemAlloc(src.cb_format as usize) as *mut u8;
        if mem.is_null() {
            return E_OUTOFMEMORY;
        }
        std::ptr::copy_nonoverlapping(src.pb_format, mem, src.cb_format as usize);
        dst.pb_format = mem;
    }

    if !src.p_unk.is_null() {
        com_call_add_ref(src.p_unk);
        dst.p_unk = src.p_unk;
    }

    std::ptr::write_unaligned(pdst, dst);
    S_OK
}

pub unsafe extern "win64" fn MoCreateMediaType(
    ppmedia: *mut *mut DmoMediaType,
    cb_format: u32,
) -> HRESULT {
    if ppmedia.is_null() {
        return E_POINTER;
    }
    write_null_out(ppmedia);
    let mem = CoTaskMemAlloc(std::mem::size_of::<DmoMediaType>()) as *mut DmoMediaType;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    let hr = MoInitMediaType(mem, cb_format);
    if hr < 0 {
        CoTaskMemFree(mem as *mut c_void);
        return hr;
    }
    std::ptr::write_unaligned(ppmedia, mem);
    S_OK
}

pub unsafe extern "win64" fn MoDeleteMediaType(pmedia: *mut DmoMediaType) -> HRESULT {
    if pmedia.is_null() {
        return E_POINTER;
    }
    MoFreeMediaType(pmedia);
    CoTaskMemFree(pmedia as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn MoDuplicateMediaType(
    ppdst: *mut *mut DmoMediaType,
    psrc: *const DmoMediaType,
) -> HRESULT {
    if ppdst.is_null() || psrc.is_null() {
        return E_POINTER;
    }
    write_null_out(ppdst);
    let mem = CoTaskMemAlloc(std::mem::size_of::<DmoMediaType>()) as *mut DmoMediaType;
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_unaligned(mem, DmoMediaType::default());
    let hr = MoCopyMediaType(mem, psrc);
    if hr < 0 {
        MoFreeMediaType(mem);
        CoTaskMemFree(mem as *mut c_void);
        return hr;
    }
    std::ptr::write_unaligned(ppdst, mem);
    S_OK
}

// ============================================================================
// GUID <-> String Conversions (`DMOGuidToStrA/W`, `DMOStrToGuidA/W`)
// ============================================================================

fn format_dmo_guid(g: &Guid) -> String {
    format!(
        "{:08X}-{:04X}-{:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}",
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
        g.d4[7]
    )
}

fn parse_hex_n(b: &[u8]) -> Option<u32> {
    let mut v = 0u32;
    for &c in b {
        let d = match c {
            b'0'..=b'9' => (c - b'0') as u32,
            b'a'..=b'f' => (c - b'a' + 10) as u32,
            b'A'..=b'F' => (c - b'A' + 10) as u32,
            _ => return None,
        };
        v = (v << 4) | d;
    }
    Some(v)
}

pub(crate) fn parse_dmo_guid(s: &str) -> Option<Guid> {
    let trimmed = s.trim();
    let inner = if trimmed.starts_with('{') && trimmed.ends_with('}') {
        trimmed.get(1..trimmed.len() - 1)?
    } else {
        trimmed
    };
    let b = inner.as_bytes();
    if b.len() != 36 || b[8] != b'-' || b[13] != b'-' || b[18] != b'-' || b[23] != b'-' {
        return None;
    }
    let d1 = parse_hex_n(&b[0..8])?;
    let d2 = parse_hex_n(&b[9..13])? as u16;
    let d3 = parse_hex_n(&b[14..18])? as u16;
    let mut d4 = [0u8; 8];
    d4[0] = parse_hex_n(&b[19..21])? as u8;
    d4[1] = parse_hex_n(&b[21..23])? as u8;
    for i in 0..6 {
        let off = 24 + i * 2;
        d4[2 + i] = parse_hex_n(&b[off..off + 2])? as u8;
    }
    Some(Guid { d1, d2, d3, d4 })
}

pub unsafe extern "win64" fn DMOGuidToStrA(sz_str: LPSTR, rguid: *const Guid) -> HRESULT {
    if sz_str.is_null() || rguid.is_null() {
        return E_POINTER;
    }
    let g = std::ptr::read_unaligned(rguid);
    let s = format_dmo_guid(&g);
    let bytes = s.as_bytes();
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), sz_str, bytes.len());
    std::ptr::write_unaligned(sz_str.add(bytes.len()), 0u8);
    S_OK
}

pub unsafe extern "win64" fn DMOGuidToStrW(sz_str: LPWSTR, rguid: *const Guid) -> HRESULT {
    if sz_str.is_null() || rguid.is_null() {
        return E_POINTER;
    }
    let g = std::ptr::read_unaligned(rguid);
    let s = format_dmo_guid(&g);
    for (i, ch) in s.encode_utf16().enumerate() {
        std::ptr::write_unaligned(sz_str.add(i), ch);
    }
    std::ptr::write_unaligned(sz_str.add(36), 0u16);
    S_OK
}

pub unsafe extern "win64" fn DMOStrToGuidA(sz_str: LPCSTR, pguid: *mut Guid) -> HRESULT {
    if sz_str.is_null() || pguid.is_null() {
        return E_POINTER;
    }
    let s = from_ansi(sz_str);
    match parse_dmo_guid(&s) {
        Some(g) => {
            std::ptr::write_unaligned(pguid, g);
            S_OK
        }
        None => E_INVALIDARG,
    }
}

pub unsafe extern "win64" fn DMOStrToGuidW(sz_str: LPCWSTR, pguid: *mut Guid) -> HRESULT {
    if sz_str.is_null() || pguid.is_null() {
        return E_POINTER;
    }
    let s = from_wide(sz_str);
    match parse_dmo_guid(&s) {
        Some(g) => {
            std::ptr::write_unaligned(pguid, g);
            S_OK
        }
        None => E_INVALIDARG,
    }
}

// ============================================================================
// DMO Registration Registry & `IEnumDMO`
// ============================================================================

#[derive(Clone)]
struct DmoEntry {
    clsid: Guid,
    name: String,
    categories: Vec<Guid>,
    keyed: bool,
    in_types: Vec<DmoPartialMediaType>,
    out_types: Vec<DmoPartialMediaType>,
}

fn guid_sort_key(g: &Guid) -> [u8; 16] {
    g.to_bytes()
}

fn default_dmo_registry() -> BTreeMap<[u8; 16], DmoEntry> {
    let mut map = BTreeMap::new();
    let pcm_float = vec![
        DmoPartialMediaType { r#type: MEDIATYPE_AUDIO, subtype: MEDIASUBTYPE_PCM },
        DmoPartialMediaType { r#type: MEDIATYPE_AUDIO, subtype: MEDIASUBTYPE_IEEE_FLOAT },
    ];
    let builtins: &[(&str, Guid)] = &[
        ("Resampler DMO", guid("f447b69e-1884-4a7e-8055-346f74d6edb3")),
        ("DirectSound Chorus DMO", guid("efe6629c-81f7-4281-bd91-c9d604a95af6")),
        ("DirectSound Compressor DMO", guid("ef011f79-4000-406d-87af-bffb3fc39d57")),
        ("DirectSound Distortion DMO", guid("ef114c90-cd1d-484e-96e5-09cfaf912a21")),
        ("DirectSound Echo DMO", guid("ef3e932c-d40b-4f51-8ccf-3f98f1b29d5d")),
        ("DirectSound Flanger DMO", guid("efca3d92-dfd8-4672-a603-7420894bad98")),
        ("DirectSound Gargle DMO", guid("dafd8210-5711-4b91-9fe3-f75b7ae279bf")),
        ("DirectSound ParamEq DMO", guid("120ced89-3bf4-4173-a132-3cb406cf3231")),
        ("DirectSound WavesReverb DMO", guid("87fc0268-9a55-4360-95aa-004a1d9de26c")),
        ("DirectSound I3DL2Reverb DMO", guid("ef985e71-d5c7-42d4-ba4d-2d073e2e96f4")),
    ];
    for &(name, clsid) in builtins {
        map.insert(
            guid_sort_key(&clsid),
            DmoEntry {
                clsid,
                name: name.to_string(),
                categories: vec![DMOCATEGORY_AUDIO_EFFECT],
                keyed: false,
                in_types: pcm_float.clone(),
                out_types: pcm_float.clone(),
            },
        );
    }
    map
}

fn dmo_registry() -> &'static Mutex<BTreeMap<[u8; 16], DmoEntry>> {
    static REG: OnceLock<Mutex<BTreeMap<[u8; 16], DmoEntry>>> = OnceLock::new();
    REG.get_or_init(|| Mutex::new(default_dmo_registry()))
}

fn partial_type_matches(a: &DmoPartialMediaType, b: &DmoPartialMediaType) -> bool {
    let type_ok = a.r#type == b.r#type || a.r#type == Guid::ZERO || b.r#type == Guid::ZERO;
    let sub_ok = a.subtype == b.subtype || a.subtype == Guid::ZERO || b.subtype == Guid::ZERO;
    type_ok && sub_ok
}

fn any_types_match(a: &[DmoPartialMediaType], b: &[DmoPartialMediaType]) -> bool {
    for x in a {
        for y in b {
            if partial_type_matches(x, y) {
                return true;
            }
        }
    }
    false
}

unsafe fn read_partial_types(
    ptr: *const DmoPartialMediaType,
    count: u32,
) -> Result<Vec<DmoPartialMediaType>, HRESULT> {
    if count == 0 {
        return Ok(Vec::new());
    }
    if ptr.is_null() {
        return Err(E_POINTER);
    }
    // Registry binary values have DWORD byte lengths. Reject overflow instead
    // of truncating otherwise valid lists at an arbitrary number of entries.
    count.checked_mul(std::mem::size_of::<DmoPartialMediaType>() as u32)
        .ok_or(E_INVALIDARG)?;
    let n = count as usize;
    let mut out = Vec::new();
    out.try_reserve_exact(n).map_err(|_| E_OUTOFMEMORY)?;
    for i in 0..n {
        out.push(std::ptr::read_unaligned(ptr.add(i)));
    }
    Ok(out)
}

pub unsafe extern "win64" fn DMORegister(
    sz_name: LPCWSTR,
    clsid_dmo: *const Guid,
    guid_category: *const Guid,
    dw_flags: u32,
    c_in_types: u32,
    p_in_types: *const DmoPartialMediaType,
    c_out_types: u32,
    p_out_types: *const DmoPartialMediaType,
) -> HRESULT {
    let Some(clsid) = read_guid(clsid_dmo) else {
        return E_POINTER;
    };
    let Some(category) = read_guid(guid_category) else {
        return E_POINTER;
    };
    if category == Guid::ZERO || sz_name.is_null() {
        return E_INVALIDARG;
    }
    let in_types = match read_partial_types(p_in_types, c_in_types) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let out_types = match read_partial_types(p_out_types, c_out_types) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let name = from_wide(sz_name);
    let keyed = (dw_flags & DMO_REGISTERF_IS_KEYED) != 0;

    let mut reg = dmo_registry().lock().unwrap_or_else(|e| e.into_inner());
    let key = guid_sort_key(&clsid);
    let entry = reg.entry(key).or_insert_with(|| DmoEntry {
        clsid,
        name: String::new(),
        categories: Vec::new(),
        keyed: false,
        in_types: Vec::new(),
        out_types: Vec::new(),
    });
    entry.name = name;
    entry.keyed = keyed;
    entry.in_types = in_types;
    entry.out_types = out_types;
    if !entry.categories.contains(&category) {
        entry.categories.push(category);
    }
    S_OK
}

pub unsafe extern "win64" fn DMOUnregister(
    clsid_dmo: *const Guid,
    guid_category: *const Guid,
) -> HRESULT {
    let Some(clsid) = read_guid(clsid_dmo) else {
        return E_POINTER;
    };
    let Some(category) = read_guid(guid_category) else {
        return E_POINTER;
    };
    let mut reg = dmo_registry().lock().unwrap_or_else(|e| e.into_inner());
    let key = guid_sort_key(&clsid);
    if category == Guid::ZERO {
        if reg.remove(&key).is_some() {
            S_OK
        } else {
            S_FALSE
        }
    } else if let Some(entry) = reg.get_mut(&key) {
        let before = entry.categories.len();
        entry.categories.retain(|c| *c != category);
        let removed = entry.categories.len() < before;
        if entry.categories.is_empty() {
            reg.remove(&key);
        }
        if removed { S_OK } else { S_FALSE }
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn DMOGetName(clsid_dmo: *const Guid, sz_name: LPWSTR) -> HRESULT {
    let Some(clsid) = read_guid(clsid_dmo) else {
        return E_FAIL;
    };
    let reg = dmo_registry().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = reg.get(&guid_sort_key(&clsid)) else {
        return E_FAIL;
    };
    if sz_name.is_null() {
        return E_POINTER;
    }
    let units: Vec<u16> = entry.name.encode_utf16().take(80).collect();
    if units.is_empty() || units.len() == 80 {
        // DMOGetName has an implicit 80-WCHAR destination including the NUL.
        sz_name.write_unaligned(0);
        return S_FALSE;
    }
    for (i, &u) in units.iter().enumerate() {
        std::ptr::write_unaligned(sz_name.add(i), u);
    }
    std::ptr::write_unaligned(sz_name.add(units.len()), 0u16);
    S_OK
}

pub unsafe extern "win64" fn DMOGetTypes(
    clsid_dmo: *const Guid,
    ul_input_types_requested: u32,
    pul_input_types_supplied: *mut u32,
    p_in_types: *mut DmoPartialMediaType,
    ul_output_types_requested: u32,
    pul_output_types_supplied: *mut u32,
    p_out_types: *mut DmoPartialMediaType,
) -> HRESULT {
    let Some(clsid) = read_guid(clsid_dmo) else {
        return E_POINTER;
    };
    if pul_input_types_supplied.is_null() || pul_output_types_supplied.is_null() {
        return E_POINTER;
    }
    let reg = dmo_registry().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = reg.get(&guid_sort_key(&clsid)) else {
        return E_FAIL;
    };

    // A NULL data pointer still queries the registered byte count. The
    // supplied count is capped by the request, including zero-size probes.
    let in_n = (ul_input_types_requested as usize).min(entry.in_types.len());
    if !p_in_types.is_null() {
        for (i, &ty) in entry.in_types[..in_n].iter().enumerate() {
            p_in_types.add(i).write_unaligned(ty);
        }
    }
    pul_input_types_supplied.write_unaligned(in_n as u32);
    let out_n = (ul_output_types_requested as usize).min(entry.out_types.len());
    if !p_out_types.is_null() {
        for (i, &ty) in entry.out_types[..out_n].iter().enumerate() {
            p_out_types.add(i).write_unaligned(ty);
        }
    }
    pul_output_types_supplied.write_unaligned(out_n as u32);
    S_OK
}

// ============================================================================
// `IEnumDMO` COM Object
// ============================================================================

struct EnumDmoInner {
    items: Vec<(Guid, String)>,
    index: Mutex<usize>,
}

type PEnumDmo = *mut ComObj<EnumDmoInner>;

fn enum_dmo_vtable() -> *const usize {
    static VTBL: OnceLock<[usize; 7]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            enum_dmo_qi as *const () as usize,
            com_add_ref::<EnumDmoInner> as *const () as usize,
            com_release::<EnumDmoInner> as *const () as usize,
            enum_dmo_next as *const () as usize,
            enum_dmo_skip as *const () as usize,
            enum_dmo_reset as *const () as usize,
            enum_dmo_clone as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn enum_dmo_qi(
    this: PEnumDmo,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_helper(this, riid, ppv, &[IID_IEnumDMO])
}

unsafe extern "win64" fn enum_dmo_next(
    this: PEnumDmo,
    c_items_to_fetch: u32,
    p_clsid: *mut Guid,
    names: *mut LPWSTR,
    pc_items_fetched: *mut u32,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if p_clsid.is_null() {
        return E_POINTER;
    }
    if pc_items_fetched.is_null() && c_items_to_fetch > 1 {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let mut idx = inner.index.lock().unwrap_or_else(|e| e.into_inner());
    let mut count = 0u32;
    while count < c_items_to_fetch && *idx < inner.items.len() {
        let (clsid, ref name) = inner.items[*idx];
        *idx += 1;
        std::ptr::write_unaligned(p_clsid.add(count as usize), clsid);
        if !names.is_null() {
            let units: Vec<u16> = name.encode_utf16().chain(std::iter::once(0)).collect();
            let mem = CoTaskMemAlloc(units.len() * 2) as *mut u16;
            if mem.is_null() {
                std::ptr::write_unaligned(names.add(count as usize), std::ptr::null_mut());
            } else {
                for (i, &u) in units.iter().enumerate() {
                    std::ptr::write_unaligned(mem.add(i), u);
                }
                std::ptr::write_unaligned(names.add(count as usize), mem);
            }
        }
        count += 1;
    }
    if !pc_items_fetched.is_null() {
        std::ptr::write_unaligned(pc_items_fetched, count);
    }
    if count < c_items_to_fetch { S_FALSE } else { S_OK }
}

unsafe extern "win64" fn enum_dmo_skip(this: PEnumDmo, c_items_to_skip: u32) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let mut idx = inner.index.lock().unwrap_or_else(|e| e.into_inner());
    let target = idx.saturating_add(c_items_to_skip as usize);
    if target > inner.items.len() {
        *idx = inner.items.len();
        S_FALSE
    } else {
        *idx = target;
        S_OK
    }
}

unsafe extern "win64" fn enum_dmo_reset(this: PEnumDmo) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut idx = ComObj::inner(this).index.lock().unwrap_or_else(|e| e.into_inner());
    *idx = 0;
    S_OK
}

unsafe extern "win64" fn enum_dmo_clone(this: PEnumDmo, pp_enum: *mut *mut c_void) -> HRESULT {
    if pp_enum.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_enum);
    if this.is_null() {
        return E_INVALIDARG;
    }
    let inner = ComObj::inner(this);
    let pos = *inner.index.lock().unwrap_or_else(|e| e.into_inner());
    let cloned = ComObj::new(
        enum_dmo_vtable(),
        EnumDmoInner {
            items: inner.items.clone(),
            index: Mutex::new(pos),
        },
    );
    std::ptr::write_unaligned(pp_enum, cloned as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn DMOEnum(
    guid_category: *const Guid,
    dw_flags: u32,
    c_in_types: u32,
    p_in_types: *const DmoPartialMediaType,
    c_out_types: u32,
    p_out_types: *const DmoPartialMediaType,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    if pp_enum.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_enum);
    let Some(category) = read_guid(guid_category) else {
        return E_POINTER;
    };
    let in_filter = match read_partial_types(p_in_types, c_in_types) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let out_filter = match read_partial_types(p_out_types, c_out_types) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let include_keyed = (dw_flags & DMO_ENUMF_INCLUDE_KEYED) != 0;

    let items: Vec<(Guid, String)> = {
        let reg = dmo_registry().lock().unwrap_or_else(|e| e.into_inner());
        reg.values()
            .filter(|e| {
                if category != Guid::ZERO && !e.categories.contains(&category) {
                    return false;
                }
                if e.keyed && !include_keyed {
                    return false;
                }
                if !in_filter.is_empty() && !any_types_match(&e.in_types, &in_filter) {
                    return false;
                }
                if !out_filter.is_empty() && !any_types_match(&e.out_types, &out_filter) {
                    return false;
                }
                true
            })
            .map(|e| (e.clsid, e.name.clone()))
            .collect()
    };

    let obj = ComObj::new(
        enum_dmo_vtable(),
        EnumDmoInner {
            items,
            index: Mutex::new(0),
        },
    );
    std::ptr::write_unaligned(pp_enum, obj as *mut c_void);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_release;
    use crate::strings::to_wide_z;

    #[test]
    fn dmo_unaligned_init_and_free_preserve_format_length() {
        unsafe {
            let mut bytes = [0x55u8; 90];
            let mt = bytes.as_mut_ptr().add(1).cast::<DmoMediaType>();
            assert_eq!(MoInitMediaType(mt, 0), S_OK);
            assert!(bytes[1..89].iter().all(|&b| b == 0));
            assert_eq!((bytes[0], bytes[89]), (0x55, 0x55));
            assert_eq!(MoInitMediaType(mt, 37), S_OK);
            assert!(!mt.read_unaligned().pb_format.is_null());
            assert_eq!(MoFreeMediaType(mt), S_OK);
            assert_eq!(MoFreeMediaType(mt), S_OK);
            let mut copy = DmoMediaType::default();
            assert_eq!(MoCopyMediaType(&mut copy, mt), S_OK);
            assert_eq!(copy.cb_format, 37);
            assert!(copy.pb_format.is_null());
        }
    }

    #[test]
    fn dmo_registry_count_queries_and_long_names_do_not_truncate() {
        unsafe {
            let id = guid("90bb5de7-057c-442f-890e-bea4df971b4a");
            let category = guid("5a1f66fd-9641-498a-8dca-f1a322501dea");
            let name = to_wide_z(&"N".repeat(80));
            let types = vec![DmoPartialMediaType::default(); 4097];
            assert_eq!(
                DMORegister(name.as_ptr(), &id, &category, 0, 4097, types.as_ptr(), 1, types.as_ptr()),
                S_OK
            );
            let mut output = [0x5555u16; 81];
            assert_eq!(DMOGetName(&id, output.as_mut_ptr()), S_FALSE);
            assert_eq!((output[0], output[1], output[80]), (0, 0x5555, 0x5555));
            let mut bytes = [0x55u8; 10];
            let supplied = bytes.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                DMOGetTypes(&id, 5000, supplied, std::ptr::null_mut(),
                            2, supplied.add(1), std::ptr::null_mut()),
                S_OK
            );
            assert_eq!(supplied.read_unaligned(), 4097);
            assert_eq!(supplied.add(1).read_unaligned(), 1);
            assert_eq!((bytes[0], bytes[9]), (0x55, 0x55));
            assert_eq!(read_partial_types(types.as_ptr(), u32::MAX).unwrap_err(), E_INVALIDARG);
            assert_eq!(DMOUnregister(&id, &category), S_OK);
        }
    }

    #[test]
    fn media_type_lifecycle_and_duplicate() {
        unsafe {
            let mut pmt: *mut DmoMediaType = std::ptr::null_mut();
            assert_eq!(MoCreateMediaType(&mut pmt, 18), S_OK);
            assert!(!pmt.is_null());
            let mut mt = std::ptr::read_unaligned(pmt);
            mt.majortype = MEDIATYPE_AUDIO;
            mt.subtype = MEDIASUBTYPE_PCM;
            mt.formattype = FORMAT_WAVEFORMATEX;
            mt.fixed_size_samples = 1;
            mt.sample_size = 4;
            assert_eq!(mt.cb_format, 18);
            *mt.pb_format = 0xAA;
            *mt.pb_format.add(17) = 0x55;
            std::ptr::write_unaligned(pmt, mt);

            let mut dup: *mut DmoMediaType = std::ptr::null_mut();
            assert_eq!(MoDuplicateMediaType(&mut dup, pmt), S_OK);
            assert!(!dup.is_null());
            let d = std::ptr::read_unaligned(dup);
            assert_eq!(d.majortype, MEDIATYPE_AUDIO);
            assert_eq!(d.subtype, MEDIASUBTYPE_PCM);
            assert_eq!(d.cb_format, 18);
            assert_ne!(d.pb_format, mt.pb_format);
            assert_eq!(*d.pb_format, 0xAA);
            assert_eq!(*d.pb_format.add(17), 0x55);

            assert_eq!(MoDeleteMediaType(pmt), S_OK);
            assert_eq!(MoDeleteMediaType(dup), S_OK);
            assert_eq!(MoFreeMediaType(std::ptr::null_mut()), E_POINTER);
        }
    }

    #[test]
    fn guid_str_roundtrip_ansi_and_wide() {
        unsafe {
            let g = guid("f447b69e-1884-4a7e-8055-346f74d6edb3");
            let mut ansi = [0u8; 40];
            assert_eq!(DMOGuidToStrA(ansi.as_mut_ptr(), &g), S_OK);
            let mut parsed = Guid::ZERO;
            assert_eq!(DMOStrToGuidA(ansi.as_ptr(), &mut parsed), S_OK);
            assert_eq!(parsed, g);

            let mut wide = [0u16; 40];
            assert_eq!(DMOGuidToStrW(wide.as_mut_ptr(), &g), S_OK);
            let mut parsed_w = Guid::ZERO;
            assert_eq!(DMOStrToGuidW(wide.as_ptr(), &mut parsed_w), S_OK);
            assert_eq!(parsed_w, g);

            // Also parses braced GUID strings
            let braced = to_wide_z("{f447b69e-1884-4a7e-8055-346f74d6edb3}");
            let mut parsed_b = Guid::ZERO;
            assert_eq!(DMOStrToGuidW(braced.as_ptr(), &mut parsed_b), S_OK);
            assert_eq!(parsed_b, g);

            assert_eq!(DMOStrToGuidA(b"invalid\0".as_ptr(), &mut parsed), E_INVALIDARG);
            assert_eq!(DMOGuidToStrA(std::ptr::null_mut(), &g), E_POINTER);
        }
    }

    #[test]
    fn register_enum_get_types_and_unregister() {
        unsafe {
            let test_clsid = guid("14d99047-441f-4cd3-bca8-3e6799af3475");
            let test_cat = guid("14d99048-441f-4cd3-bca8-3e6799af3475");
            let name = to_wide_z("Test Audio DMO");
            let in_t = DmoPartialMediaType { r#type: MEDIATYPE_AUDIO, subtype: MEDIASUBTYPE_PCM };
            let out_t = DmoPartialMediaType {
                r#type: MEDIATYPE_AUDIO,
                subtype: MEDIASUBTYPE_IEEE_FLOAT,
            };

            assert_eq!(
                DMORegister(name.as_ptr(), &test_clsid, &Guid::ZERO, 0, 0, std::ptr::null(), 0, std::ptr::null()),
                E_INVALIDARG
            );
            assert_eq!(
                DMORegister(name.as_ptr(), &test_clsid, &test_cat, 0, 1, &in_t, 1, &out_t),
                S_OK
            );

            let mut got_name = [0u16; 80];
            assert_eq!(DMOGetName(&test_clsid, got_name.as_mut_ptr()), S_OK);
            assert_eq!(from_wide(got_name.as_ptr()), "Test Audio DMO");

            let mut in_got = 0u32;
            let mut out_got = 0u32;
            let mut in_buf = [DmoPartialMediaType::default(); 2];
            let mut out_buf = [DmoPartialMediaType::default(); 2];
            assert_eq!(
                DMOGetTypes(
                    &test_clsid,
                    2,
                    &mut in_got,
                    in_buf.as_mut_ptr(),
                    2,
                    &mut out_got,
                    out_buf.as_mut_ptr(),
                ),
                S_OK
            );
            assert_eq!(in_got, 1);
            assert_eq!(out_got, 1);
            assert_eq!(in_buf[0], in_t);
            assert_eq!(out_buf[0], out_t);

            let mut penum: *mut c_void = std::ptr::null_mut();
            assert_eq!(DMOEnum(&test_cat, 0, 1, &in_t, 1, &out_t, &mut penum), S_OK);
            assert!(!penum.is_null());

            let mut cls = Guid::ZERO;
            let mut nm: LPWSTR = std::ptr::null_mut();
            let mut fetched = 0u32;
            assert_eq!(enum_dmo_next(penum as PEnumDmo, 1, &mut cls, &mut nm, &mut fetched), S_OK);
            assert_eq!(fetched, 1);
            assert_eq!(cls, test_clsid);
            assert!(!nm.is_null());
            assert_eq!(from_wide(nm), "Test Audio DMO");
            CoTaskMemFree(nm as *mut c_void);

            assert_eq!(enum_dmo_next(penum as PEnumDmo, 1, &mut cls, std::ptr::null_mut(), &mut fetched), S_FALSE);
            assert_eq!(fetched, 0);
            assert_eq!(enum_dmo_reset(penum as PEnumDmo), S_OK);
            assert_eq!(enum_dmo_skip(penum as PEnumDmo, 1), S_OK);
            assert_eq!(com_call_release(penum), 0);

            assert_eq!(DMOUnregister(&test_clsid, &Guid::ZERO), S_OK);
            assert_eq!(DMOUnregister(&test_clsid, &Guid::ZERO), S_FALSE);
            assert_eq!(DMOGetName(&test_clsid, got_name.as_mut_ptr()), E_FAIL);
        }
    }
}
