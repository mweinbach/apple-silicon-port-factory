// Ported from Wine 11.23 dlls/activeds/ (LGPL-2.1-or-later)
//! `activeds.dll`: Active Directory Service Interfaces (ADSI) router, memory
//! and string allocators, RFC 2254 binary data escaping, thread-local ADSI
//! error reporting, `SAFEARRAY`/`VARIANT` builders, container enumerator
//! helpers, and `Pathname` / `DNWithBinary` / `DNWithString` COM classes.

use std::cell::RefCell;
use std::ffi::c_void;
use std::sync::{Mutex, OnceLock};

use crate::com::{
    com_add_ref, com_call_qi, com_call_release, com_call_slot, com_release, guid, qi_helper,
    read_guid, register_vtable_once, write_null_out, ComObj, Guid, IID_IClassFactory,
    IID_IDispatch,
};
use crate::misc::oleaut32::{
    SafeArrayAccessData, SafeArrayCreateVector, SafeArrayDestroy, SafeArrayGetDim,
    SafeArrayGetLBound, SafeArrayGetUBound, SafeArrayPutElement, SafeArrayUnaccessData,
    SysAllocString, SysAllocStringLen, SysFreeString, VariantInit,
};
use crate::strings::{read_wide_z, read_wide_z_opt, write_wide_z, DEFAULT_MAX_STR_LEN};
use crate::types::{
    BOOL, DWORD, E_FAIL, E_INVALIDARG, E_NOTIMPL, E_OUTOFMEMORY, FALSE, HRESULT, LCID, LONG,
    LPCWSTR, LPVOID, LPWSTR, S_FALSE, S_OK, TRUE, UINT,
};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];

pub static ORDINALS: &[(u16, &str)] = &[
    (3, "ADsGetObject"),
    (4, "ADsBuildEnumerator"),
    (5, "ADsFreeEnumerator"),
    (6, "ADsEnumerateNext"),
    (7, "ADsBuildVarArrayStr"),
    (8, "ADsBuildVarArrayInt"),
    (9, "ADsOpenObject"),
    (12, "ADsSetLastError"),
    (13, "ADsGetLastError"),
    (14, "AllocADsMem"),
    (15, "FreeADsMem"),
    (16, "ReallocADsMem"),
    (17, "AllocADsStr"),
    (18, "FreeADsStr"),
    (19, "ReallocADsStr"),
    (20, "ADsEncodeBinaryData"),
    (21, "PropVariantToAdsType"),
    (22, "AdsTypeToPropVariant"),
    (23, "AdsFreeAdsValues"),
    (24, "ADsDecodeBinaryData"),
    (25, "AdsTypeToPropVariant2"),
    (26, "PropVariantToAdsType2"),
    (27, "ConvertSecDescriptorToVariant"),
    (28, "ConvertSecurityDescriptorToSecDes"),
];

// ---------------------------------------------------------------------------
// GUIDs, ADSI error codes, and constants (iads.idl / adserr.h)
// ---------------------------------------------------------------------------

pub const CLSID_PATHNAME: Guid = guid("080d0d78-f421-11d0-a36e-00c04fb950dc");
pub const CLSID_DN_WITH_STRING: Guid = guid("334857cc-f934-11d2-ba96-00c04fb6d0d1");
pub const CLSID_DN_WITH_BINARY: Guid = guid("7e99c0a3-f935-11d2-ba96-00c04fb6d0d1");

pub const IID_IADS_PATHNAME: Guid = guid("d592aed4-f420-11d0-a36e-00c04fb950dc");
pub const IID_IADS_DN_WITH_BINARY: Guid = guid("7e99c0a2-f935-11d2-ba96-00c04fb6d0d1");
pub const IID_IADS_DN_WITH_STRING: Guid = guid("370df02e-f934-11d2-ba96-00c04fb6d0d1");
pub const IID_IADS_OPEN_DS_OBJECT: Guid = guid("ddf2891e-0f9c-11d0-8ad4-00c04fd8d503");
pub const IID_IENUM_VARIANT: Guid = guid("00020404-0000-0000-c000-000000000046");

const CLASS_E_NOAGGREGATION: HRESULT = 0x8004_0110u32 as HRESULT;
const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as HRESULT;
const DISP_E_TYPEMISMATCH: HRESULT = 0x8002_0005u32 as HRESULT;
const ERROR_INVALID_INDEX: u32 = 1413;

pub const E_ADS_BAD_PATHNAME: HRESULT = 0x8000_5000u32 as HRESULT;
pub const E_ADS_PROPERTY_NOT_SUPPORTED: HRESULT = 0x8000_5006u32 as HRESULT;
pub const E_ADS_BAD_PARAMETER: HRESULT = 0x8000_5008u32 as HRESULT;
pub const E_ADS_CANT_CONVERT_DATATYPE: HRESULT = 0x8000_500Cu32 as HRESULT;
pub const E_ADS_PROPERTY_NOT_FOUND: HRESULT = 0x8000_500Du32 as HRESULT;
pub const E_ADS_COLUMN_NOT_SET: HRESULT = 0x8000_5010u32 as HRESULT;
pub const S_ADS_ERRORSOCCURRED: HRESULT = 0x0000_5011;
pub const S_ADS_NOMORE_ROWS: HRESULT = 0x0000_5012;
pub const S_ADS_NOMORE_COLUMNS: HRESULT = 0x0000_5013;

pub const ADS_SECURE_AUTHENTICATION: DWORD = 0x1;

// ADS_SETTYPE_ENUM
pub const ADS_SETTYPE_FULL: LONG = 1;
pub const ADS_SETTYPE_PROVIDER: LONG = 2;
pub const ADS_SETTYPE_SERVER: LONG = 3;
pub const ADS_SETTYPE_DN: LONG = 4;

// ADS_FORMAT_ENUM
pub const ADS_FORMAT_WINDOWS: LONG = 1;
pub const ADS_FORMAT_WINDOWS_NO_SERVER: LONG = 2;
pub const ADS_FORMAT_WINDOWS_DN: LONG = 3;
pub const ADS_FORMAT_WINDOWS_PARENT: LONG = 4;
pub const ADS_FORMAT_X500: LONG = 5;
pub const ADS_FORMAT_X500_NO_SERVER: LONG = 6;
pub const ADS_FORMAT_X500_DN: LONG = 7;
pub const ADS_FORMAT_X500_PARENT: LONG = 8;
pub const ADS_FORMAT_SERVER: LONG = 9;
pub const ADS_FORMAT_PROVIDER: LONG = 10;
pub const ADS_FORMAT_LEAF: LONG = 11;

// ADS_ESCAPEDMODE_ENUM
pub const ADS_ESCAPEDMODE_DEFAULT: LONG = 1;
pub const ADS_ESCAPEDMODE_ON: LONG = 2;
pub const ADS_ESCAPEDMODE_OFF: LONG = 3;
pub const ADS_ESCAPEDMODE_OFF_EX: LONG = 4;

// ADSTYPEENUM
pub const ADSTYPE_INVALID: u32 = 0;
pub const ADSTYPE_DN_STRING: u32 = 1;
pub const ADSTYPE_CASE_EXACT_STRING: u32 = 2;
pub const ADSTYPE_CASE_IGNORE_STRING: u32 = 3;
pub const ADSTYPE_PRINTABLE_STRING: u32 = 4;
pub const ADSTYPE_NUMERIC_STRING: u32 = 5;
pub const ADSTYPE_BOOLEAN: u32 = 6;
pub const ADSTYPE_INTEGER: u32 = 7;
pub const ADSTYPE_OCTET_STRING: u32 = 8;
pub const ADSTYPE_UTC_TIME: u32 = 9;
pub const ADSTYPE_LARGE_INTEGER: u32 = 10;
pub const ADSTYPE_NT_SECURITY_DESCRIPTOR: u32 = 25;
pub const ADSTYPE_DN_WITH_BINARY: u32 = 27;
pub const ADSTYPE_DN_WITH_STRING: u32 = 28;

// VARIANT / PROPVARIANT VARTYPE constants
const VT_EMPTY: u16 = 0;
const VT_NULL: u16 = 1;
const VT_I2: u16 = 2;
const VT_I4: u16 = 3;
const VT_R4: u16 = 4;
const VT_R8: u16 = 5;
const VT_CY: u16 = 6;
const VT_DATE: u16 = 7;
const VT_BSTR: u16 = 8;
const VT_ERROR: u16 = 10;
const VT_BOOL: u16 = 11;
const VT_VARIANT: u16 = 12;
const VT_DECIMAL: u16 = 14;
const VT_I1: u16 = 16;
const VT_UI1: u16 = 17;
const VT_UI2: u16 = 18;
const VT_UI4: u16 = 19;
const VT_I8: u16 = 20;
const VT_UI8: u16 = 21;
const VT_INT: u16 = 22;
const VT_UINT: u16 = 23;
const VT_LPWSTR: u16 = 31;
const VT_BLOB: u16 = 65;
const VT_ARRAY: u16 = 0x2000;

#[inline]
const fn hresult_from_win32(code: u32) -> HRESULT {
    if code == 0 {
        S_OK
    } else {
        (0x8007_0000u32 | (code & 0xFFFF)) as HRESULT
    }
}

/// Exact Win64 (LLP64) 24-byte `VARIANT` / `PROPVARIANT` layout.
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct Variant {
    pub vt: u16,
    pub r1: u16,
    pub r2: u16,
    pub r3: u16,
    pub val1: u64,
    pub val2: u64,
}
const _: () = assert!(std::mem::size_of::<Variant>() == 24);

/// Exact Win64 `ADSVALUE` layout (`dwType: u32` + 4B pad + 16B payload union = 24 bytes).
#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct AdsValue {
    pub dw_type: u32,
    pub _pad: u32,
    pub data1: u64,
    pub data2: u64,
}
const _: () = assert!(std::mem::size_of::<AdsValue>() == 24);

// ---------------------------------------------------------------------------
// Thread-local ADSI Last Error
// ---------------------------------------------------------------------------

#[derive(Default)]
struct AdsLastErrorState {
    code: DWORD,
    error_text: String,
    provider_text: String,
}

thread_local! {
    static ADS_LAST_ERROR: RefCell<AdsLastErrorState> = RefCell::new(AdsLastErrorState::default());
}

// ---------------------------------------------------------------------------
// Helpers for BSTR allocation from Rust strings
// ---------------------------------------------------------------------------

unsafe fn bstr_from_str(s: &str) -> *mut u16 {
    let units: Vec<u16> = s.encode_utf16().collect();
    if units.is_empty() {
        SysAllocStringLen(std::ptr::null(), 0)
    } else {
        SysAllocStringLen(units.as_ptr(), units.len() as u32)
    }
}

// ---------------------------------------------------------------------------
// Exported ADSI memory, string, error, binary, and VARIANT array helpers
// ---------------------------------------------------------------------------

/// `AllocADsMem` (ordinal 14): allocates zero-initialized ADSI heap memory.
pub unsafe extern "win64" fn AllocADsMem(cb: DWORD) -> LPVOID {
    if cb == 0 {
        return std::ptr::null_mut();
    }
    crate::heap::alloc(cb as usize, true)
}

/// `FreeADsMem` (ordinal 15): frees memory allocated by `AllocADsMem` / `AllocADsStr`.
pub unsafe extern "win64" fn FreeADsMem(p_mem: LPVOID) -> BOOL {
    if !p_mem.is_null() {
        crate::heap::free(p_mem);
    }
    TRUE
}

/// `ReallocADsMem` (ordinal 16): resizes an ADSI memory block, preserving
/// `min(cb_old, cb_new)` bytes and zero-filling any growth.
pub unsafe extern "win64" fn ReallocADsMem(
    p_old_mem: LPVOID,
    cb_old: DWORD,
    cb_new: DWORD,
) -> LPVOID {
    if cb_new == 0 {
        if !p_old_mem.is_null() {
            crate::heap::free(p_old_mem);
        }
        return std::ptr::null_mut();
    }
    let new_mem = crate::heap::alloc(cb_new as usize, true);
    if new_mem.is_null() {
        return std::ptr::null_mut();
    }
    if !p_old_mem.is_null() {
        let copy_len = (cb_old as usize).min(cb_new as usize);
        if copy_len > 0 {
            std::ptr::copy_nonoverlapping(p_old_mem as *const u8, new_mem as *mut u8, copy_len);
        }
        crate::heap::free(p_old_mem);
    }
    new_mem
}

/// `AllocADsStr` (ordinal 17): duplicates a NUL-terminated UTF-16 string on the ADSI heap.
pub unsafe extern "win64" fn AllocADsStr(p_str: LPWSTR) -> LPWSTR {
    if p_str.is_null() {
        return std::ptr::null_mut();
    }
    let units = crate::strings::read_wide_units_z(p_str, DEFAULT_MAX_STR_LEN);
    let bytes = (units.len() + 1) * 2;
    let dst = crate::heap::alloc(bytes, false) as LPWSTR;
    if dst.is_null() {
        return std::ptr::null_mut();
    }
    for (i, &u) in units.iter().enumerate() {
        std::ptr::write_unaligned(dst.add(i), u);
    }
    std::ptr::write_unaligned(dst.add(units.len()), 0u16);
    dst
}

/// `FreeADsStr` (ordinal 18): frees a string allocated by `AllocADsStr`.
pub unsafe extern "win64" fn FreeADsStr(p_str: LPWSTR) -> BOOL {
    FreeADsMem(p_str as LPVOID)
}

/// `ReallocADsStr` (ordinal 19): replaces `*pp_str` with a fresh copy of `p_str`.
pub unsafe extern "win64" fn ReallocADsStr(pp_str: *mut LPWSTR, p_str: LPWSTR) -> BOOL {
    if pp_str.is_null() {
        return FALSE;
    }
    let replacement = if p_str.is_null() {
        std::ptr::null_mut()
    } else {
        let copy = AllocADsStr(p_str);
        if copy.is_null() {
            return FALSE;
        }
        copy
    };
    let old = std::ptr::read_unaligned(pp_str);
    if !old.is_null() {
        FreeADsStr(old);
    }
    std::ptr::write_unaligned(pp_str, replacement);
    TRUE
}

/// `ADsSetLastError` (ordinal 12): sets the thread-local ADSI extended error.
pub unsafe extern "win64" fn ADsSetLastError(
    dw_err: DWORD,
    psz_error: LPCWSTR,
    psz_provider: LPCWSTR,
) {
    let err_s = read_wide_z_opt(psz_error, DEFAULT_MAX_STR_LEN).unwrap_or_default();
    let prov_s = read_wide_z_opt(psz_provider, DEFAULT_MAX_STR_LEN).unwrap_or_default();
    let _ = ADS_LAST_ERROR.try_with(|cell| {
        let mut st = cell.borrow_mut();
        st.code = dw_err;
        st.error_text = err_s;
        st.provider_text = prov_s;
    });
}

/// `ADsGetLastError` (ordinal 13): retrieves the thread-local ADSI extended error.
pub unsafe extern "win64" fn ADsGetLastError(
    lp_error: *mut DWORD,
    lp_error_buf: LPWSTR,
    dw_error_buf_len: DWORD,
    lp_name_buf: LPWSTR,
    dw_name_buf_len: DWORD,
) -> HRESULT {
    if lp_error.is_null() {
        return E_ADS_BAD_PARAMETER;
    }
    let (code, err_text, prov_text) = ADS_LAST_ERROR
        .try_with(|cell| {
            let st = cell.borrow();
            (st.code, st.error_text.clone(), st.provider_text.clone())
        })
        .unwrap_or_default();

    std::ptr::write_unaligned(lp_error, code);
    if !lp_error_buf.is_null() && dw_error_buf_len > 0 {
        write_wide_z(lp_error_buf, dw_error_buf_len as usize, &err_text);
    }
    if !lp_name_buf.is_null() && dw_name_buf_len > 0 {
        write_wide_z(lp_name_buf, dw_name_buf_len as usize, &prov_text);
    }
    S_OK
}

/// `ADsEncodeBinaryData` (ordinal 20): encodes raw bytes into RFC 2254 `\XX`
/// hex escape format allocated via `AllocADsMem`.
pub unsafe extern "win64" fn ADsEncodeBinaryData(
    pb_src_data: *const u8,
    dw_src_len: DWORD,
    ppsz_dest_data: *mut LPWSTR,
) -> HRESULT {
    if ppsz_dest_data.is_null() || (dw_src_len > 0 && pb_src_data.is_null()) {
        return E_ADS_BAD_PARAMETER;
    }
    std::ptr::write_unaligned(ppsz_dest_data, std::ptr::null_mut());
    const HEX: &[u8; 16] = b"0123456789ABCDEF";
    let len = dw_src_len as usize;
    let out_units = match len.checked_mul(3).and_then(|n| n.checked_add(1)) {
        Some(n) => n,
        None => return E_OUTOFMEMORY,
    };
    let dst = crate::heap::alloc(out_units * 2, false) as LPWSTR;
    if dst.is_null() {
        return E_OUTOFMEMORY;
    }
    for i in 0..len {
        let b = std::ptr::read_unaligned(pb_src_data.add(i));
        let base = i * 3;
        std::ptr::write_unaligned(dst.add(base), b'\\' as u16);
        std::ptr::write_unaligned(dst.add(base + 1), HEX[(b >> 4) as usize] as u16);
        std::ptr::write_unaligned(dst.add(base + 2), HEX[(b & 0x0F) as usize] as u16);
    }
    std::ptr::write_unaligned(dst.add(len * 3), 0u16);
    std::ptr::write_unaligned(ppsz_dest_data, dst);
    S_OK
}

fn hex_nibble(u: u16) -> Option<u8> {
    match u {
        0x30..=0x39 => Some((u - 0x30) as u8),
        0x41..=0x46 => Some((u - 0x41 + 10) as u8),
        0x61..=0x66 => Some((u - 0x61 + 10) as u8),
        _ => None,
    }
}

/// `ADsDecodeBinaryData` (ordinal 24): decodes an RFC 2254 `\XX` escaped
/// UTF-16 string back into raw bytes allocated via `AllocADsMem`.
pub unsafe extern "win64" fn ADsDecodeBinaryData(
    psz_src_data: LPCWSTR,
    ppb_dest_data: *mut *mut u8,
    pdw_dest_len: *mut DWORD,
) -> HRESULT {
    if psz_src_data.is_null() || ppb_dest_data.is_null() || pdw_dest_len.is_null() {
        return E_ADS_BAD_PARAMETER;
    }
    std::ptr::write_unaligned(ppb_dest_data, std::ptr::null_mut());
    std::ptr::write_unaligned(pdw_dest_len, 0);

    let units = crate::strings::read_wide_units_z(psz_src_data, DEFAULT_MAX_STR_LEN);
    let mut bytes = Vec::with_capacity(units.len() / 3 + 1);
    let mut i = 0;
    while i < units.len() {
        if units[i] == b'\\' as u16 {
            if i + 2 >= units.len() {
                return E_ADS_BAD_PARAMETER;
            }
            let (Some(hi), Some(lo)) = (hex_nibble(units[i + 1]), hex_nibble(units[i + 2])) else {
                return E_ADS_BAD_PARAMETER;
            };
            bytes.push((hi << 4) | lo);
            i += 3;
        } else {
            bytes.push((units[i] & 0xFF) as u8);
            i += 1;
        }
    }
    if bytes.is_empty() {
        return S_OK;
    }
    let dst = crate::heap::alloc(bytes.len(), false) as *mut u8;
    if dst.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
    std::ptr::write_unaligned(ppb_dest_data, dst);
    std::ptr::write_unaligned(pdw_dest_len, bytes.len() as DWORD);
    S_OK
}

/// `ADsBuildVarArrayStr` (ordinal 7): creates a `VT_ARRAY | VT_VARIANT`
/// `SAFEARRAY` containing `VT_BSTR` copies of `str_array[0..count]`.
pub unsafe extern "win64" fn ADsBuildVarArrayStr(
    str_array: *const LPWSTR,
    count: DWORD,
    var: *mut Variant,
) -> HRESULT {
    if var.is_null() || (count > 0 && str_array.is_null()) {
        return E_ADS_BAD_PARAMETER;
    }
    let sa = SafeArrayCreateVector(VT_VARIANT, 0, count);
    if sa.is_null() {
        return E_OUTOFMEMORY;
    }
    VariantInit(var as *mut u8);
    for idx in 0..(count as i32) {
        let src_ptr = std::ptr::read_unaligned(str_array.add(idx as usize));
        let bstr = if src_ptr.is_null() {
            SysAllocStringLen(std::ptr::null(), 0)
        } else {
            SysAllocString(src_ptr)
        };
        if bstr.is_null() {
            SafeArrayDestroy(sa);
            return E_OUTOFMEMORY;
        }
        let item = Variant {
            vt: VT_BSTR,
            r1: 0,
            r2: 0,
            r3: 0,
            val1: bstr as usize as u64,
            val2: 0,
        };
        let hr = SafeArrayPutElement(sa, &idx, &item as *const Variant as *const c_void);
        SysFreeString(bstr);
        if hr != S_OK {
            SafeArrayDestroy(sa);
            return hr;
        }
    }
    std::ptr::write_unaligned(
        var,
        Variant {
            vt: VT_ARRAY | VT_VARIANT,
            r1: 0,
            r2: 0,
            r3: 0,
            val1: sa as usize as u64,
            val2: 0,
        },
    );
    S_OK
}

/// `ADsBuildVarArrayInt` (ordinal 8): creates a `VT_ARRAY | VT_VARIANT`
/// `SAFEARRAY` containing `VT_I4` elements from `values[0..count]`.
pub unsafe extern "win64" fn ADsBuildVarArrayInt(
    values: *const DWORD,
    count: DWORD,
    var: *mut Variant,
) -> HRESULT {
    if var.is_null() || (count > 0 && values.is_null()) {
        return E_ADS_BAD_PARAMETER;
    }
    let sa = SafeArrayCreateVector(VT_VARIANT, 0, count);
    if sa.is_null() {
        return E_OUTOFMEMORY;
    }
    VariantInit(var as *mut u8);
    for idx in 0..(count as i32) {
        let v = std::ptr::read_unaligned(values.add(idx as usize));
        let item = Variant {
            vt: VT_I4,
            r1: 0,
            r2: 0,
            r3: 0,
            val1: v as u64,
            val2: 0,
        };
        let hr = SafeArrayPutElement(sa, &idx, &item as *const Variant as *const c_void);
        if hr != S_OK {
            SafeArrayDestroy(sa);
            return hr;
        }
    }
    std::ptr::write_unaligned(
        var,
        Variant {
            vt: VT_ARRAY | VT_VARIANT,
            r1: 0,
            r2: 0,
            r3: 0,
            val1: sa as usize as u64,
            val2: 0,
        },
    );
    S_OK
}

/// `ADsBuildEnumerator` (ordinal 4): obtains `IEnumVARIANT` from an `IADsContainer`.
pub unsafe extern "win64" fn ADsBuildEnumerator(
    container: *mut c_void,
    out_enum: *mut *mut c_void,
) -> HRESULT {
    if container.is_null() || out_enum.is_null() {
        return E_ADS_BAD_PARAMETER;
    }
    write_null_out(out_enum);
    // IADsContainer::get__NewEnum is vtable slot 8 (IUnknown 0..2, IDispatch 3..6, Count 7, _NewEnum 8).
    let mut punk: *mut c_void = std::ptr::null_mut();
    let hr = com_call_slot(container, 8, (&mut punk as *mut *mut c_void) as u64, 0, 0);
    if hr < 0 || punk.is_null() {
        return if hr < 0 { hr } else { E_FAIL };
    }
    let hr_qi = com_call_qi(punk, &IID_IENUM_VARIANT, out_enum);
    com_call_release(punk);
    hr_qi
}

/// `ADsFreeEnumerator` (ordinal 5): releases an `IEnumVARIANT` pointer.
pub unsafe extern "win64" fn ADsFreeEnumerator(enum_variant: *mut c_void) -> HRESULT {
    if enum_variant.is_null() {
        return E_ADS_BAD_PARAMETER;
    }
    com_call_release(enum_variant);
    S_OK
}

/// `ADsEnumerateNext` (ordinal 6): invokes `IEnumVARIANT::Next` (vtable slot 3).
pub unsafe extern "win64" fn ADsEnumerateNext(
    enum_variant: *mut c_void,
    c_elements: u32,
    pvar: *mut Variant,
    pc_fetched: *mut u32,
) -> HRESULT {
    if enum_variant.is_null() || pvar.is_null() || pc_fetched.is_null() {
        return E_ADS_BAD_PARAMETER;
    }
    std::ptr::write_unaligned(pc_fetched, 0);
    com_call_slot(
        enum_variant,
        3,
        c_elements as u64,
        pvar as u64,
        pc_fetched as u64,
    )
}

/// `ADsGetObject` (ordinal 3): binds to an ADSI object using secure auth with
/// unauthenticated fallback.
pub unsafe extern "win64" fn ADsGetObject(
    path: LPCWSTR,
    riid: *const Guid,
    obj: *mut *mut c_void,
) -> HRESULT {
    let mut hr = ADsOpenObject(
        path,
        std::ptr::null(),
        std::ptr::null(),
        ADS_SECURE_AUTHENTICATION,
        riid,
        obj,
    );
    if hr != S_OK && hr != E_ADS_BAD_PATHNAME {
        hr = ADsOpenObject(path, std::ptr::null(), std::ptr::null(), 0, riid, obj);
    }
    hr
}

/// `ADsOpenObject` (ordinal 9): binds to an ADSI provider (built-in `LDAP:`
/// via `adsldp` or registered `HKLM\Software\Microsoft\ADs\Providers`).
pub unsafe extern "win64" fn ADsOpenObject(
    path: LPCWSTR,
    user: LPCWSTR,
    password: LPCWSTR,
    reserved: DWORD,
    riid: *const Guid,
    obj: *mut *mut c_void,
) -> HRESULT {
    if path.is_null() || riid.is_null() || obj.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(obj);

    let path_str = read_wide_z(path, DEFAULT_MAX_STR_LEN);
    // Built-in LDAP provider route (works even without registry seeding).
    if path_str.len() >= 5 && path_str.get(..5).is_some_and(|p| p.eq_ignore_ascii_case("LDAP:")) {
        return crate::misc::adsldp::open_ldap_object(path, user, password, reserved as LONG, riid, obj);
    }

    // Registry provider lookup: HKLM\Software\Microsoft\ADs\Providers\<Provider>.
    let Some((provider, _)) = path_str.split_once(':') else {
        return E_ADS_BAD_PATHNAME;
    };
    if provider.is_empty() {
        return E_ADS_BAD_PATHNAME;
    }
    let key_path = crate::strings::to_wide_z(&format!("Software\\Microsoft\\ADs\\Providers\\{provider}"));
    let mut hprov: crate::types::HANDLE = std::ptr::null_mut();
    let hklm = 0x8000_0002usize as crate::types::HANDLE;
    if crate::advapi32::RegOpenKeyExW(hklm, key_path.as_ptr(), 0, 0x20019, &mut hprov) != 0 {
        return E_FAIL;
    }
    let mut ty = 0u32;
    let mut progid_bytes = [0u8; 520];
    let mut len = progid_bytes.len() as u32;
    let qrc = crate::advapi32::RegQueryValueExW(
        hprov,
        std::ptr::null(),
        std::ptr::null_mut(),
        &mut ty,
        progid_bytes.as_mut_ptr(),
        &mut len,
    );
    crate::advapi32::RegCloseKey(hprov);
    if qrc != 0 {
        return E_FAIL;
    }
    let mut clsid_bytes = [0u8; 16];
    if crate::misc::ole32::CLSIDFromProgID(
        progid_bytes.as_ptr() as LPCWSTR,
        clsid_bytes.as_mut_ptr(),
    ) != S_OK
    {
        return E_FAIL;
    }
    let mut ads_open: *mut c_void = std::ptr::null_mut();
    let hr_co = crate::misc::ole32::CoCreateInstance(
        clsid_bytes.as_ptr(),
        std::ptr::null_mut(),
        1, // CLSCTX_INPROC_SERVER
        IID_IADS_OPEN_DS_OBJECT.to_bytes().as_ptr(),
        &mut ads_open,
    );
    if hr_co != S_OK || ads_open.is_null() {
        return E_FAIL;
    }
    let bpath = SysAllocString(path);
    let buser = SysAllocString(user);
    let bpass = SysAllocString(password);
    let mut disp: *mut c_void = std::ptr::null_mut();
    // IADsOpenDSObject::OpenDSObject is slot 7 (IUnknown 0..2, IDispatch 3..6, OpenDSObject 7).
    let vtbl = std::ptr::read_unaligned(ads_open as *const *const usize);
    let method = if vtbl.is_null() {
        0
    } else {
        std::ptr::read_unaligned(vtbl.add(7))
    };
    let mut hr = if method != 0 {
        crate::call_guest8(
            method,
            ads_open as u64,
            bpath as u64,
            buser as u64,
            bpass as u64,
            reserved as u64,
            (&mut disp as *mut *mut c_void) as u64,
            0,
            0,
        ) as HRESULT
    } else {
        E_NOTIMPL
    };
    if hr == S_OK && !disp.is_null() {
        hr = com_call_qi(disp, riid, obj);
        com_call_release(disp);
    }
    SysFreeString(bpath);
    SysFreeString(buser);
    SysFreeString(bpass);
    com_call_release(ads_open);
    hr
}

/// `AdsFreeAdsValues` (ordinal 23): frees strings/buffers inside an `ADSVALUE` array.
pub unsafe extern "win64" fn AdsFreeAdsValues(p_values: *mut AdsValue, dw_num_values: DWORD) {
    if p_values.is_null() {
        return;
    }
    for i in 0..(dw_num_values as usize) {
        let v = std::ptr::read_unaligned(p_values.add(i));
        match v.dw_type {
            ADSTYPE_DN_STRING
            | ADSTYPE_CASE_EXACT_STRING
            | ADSTYPE_CASE_IGNORE_STRING
            | ADSTYPE_PRINTABLE_STRING
            | ADSTYPE_NUMERIC_STRING => {
                if v.data1 != 0 {
                    FreeADsMem(v.data1 as usize as LPVOID);
                }
            }
            ADSTYPE_OCTET_STRING | ADSTYPE_NT_SECURITY_DESCRIPTOR => {
                if v.data2 != 0 {
                    FreeADsMem(v.data2 as usize as LPVOID);
                }
            }
            _ => {}
        }
    }
}

pub unsafe extern "win64" fn PropVariantToAdsType(
    p_variant: *const Variant,
    dw_num_variant: DWORD,
    pp_ads_values: *mut *mut AdsValue,
    pdw_num_values: *mut DWORD,
) -> HRESULT {
    if p_variant.is_null() || pp_ads_values.is_null() || pdw_num_values.is_null() {
        return E_ADS_BAD_PARAMETER;
    }
    write_null_out(pp_ads_values);
    std::ptr::write_unaligned(pdw_num_values, 0);
    if dw_num_variant == 0 {
        return S_OK;
    }
    let Some(alloc_bytes) = dw_num_variant.checked_mul(std::mem::size_of::<AdsValue>() as DWORD) else {
        return E_OUTOFMEMORY;
    };
    let arr = AllocADsMem(alloc_bytes) as *mut AdsValue;
    if arr.is_null() {
        return E_OUTOFMEMORY;
    }
    for i in 0..(dw_num_variant as usize) {
        let pv = std::ptr::read_unaligned(p_variant.add(i));
        let av = match pv.vt {
            VT_BSTR | VT_LPWSTR => {
                let src_ptr = pv.val1 as usize as LPWSTR;
                let s = if src_ptr.is_null() {
                    std::ptr::null_mut()
                } else {
                    let p = AllocADsStr(src_ptr);
                    if p.is_null() {
                        AdsFreeAdsValues(arr, i as DWORD);
                        FreeADsMem(arr as LPVOID);
                        return E_OUTOFMEMORY;
                    }
                    p
                };
                AdsValue {
                    dw_type: ADSTYPE_CASE_IGNORE_STRING,
                    _pad: 0,
                    data1: s as usize as u64,
                    data2: 0,
                }
            }
            VT_I4 => AdsValue {
                dw_type: ADSTYPE_INTEGER,
                _pad: 0,
                data1: pv.val1 & 0xFFFF_FFFF,
                data2: 0,
            },
            VT_BOOL => AdsValue {
                dw_type: ADSTYPE_BOOLEAN,
                _pad: 0,
                data1: if (pv.val1 & 0xFFFF) != 0 { 1 } else { 0 },
                data2: 0,
            },
            VT_I8 => AdsValue {
                dw_type: ADSTYPE_LARGE_INTEGER,
                _pad: 0,
                data1: pv.val1,
                data2: 0,
            },
            VT_BLOB => {
                let len = (pv.val1 & 0xFFFF_FFFF) as DWORD;
                let src = pv.val2 as usize as *const u8;
                let (out_len, dst) = if len > 0 && !src.is_null() {
                    let p = AllocADsMem(len) as *mut u8;
                    if p.is_null() {
                        AdsFreeAdsValues(arr, i as DWORD);
                        FreeADsMem(arr as LPVOID);
                        return E_OUTOFMEMORY;
                    }
                    std::ptr::copy_nonoverlapping(src, p, len as usize);
                    (len as u64, p)
                } else {
                    (0, std::ptr::null_mut())
                };
                AdsValue {
                    dw_type: ADSTYPE_OCTET_STRING,
                    _pad: 0,
                    data1: out_len,
                    data2: dst as usize as u64,
                }
            }
            _ => {
                AdsFreeAdsValues(arr, i as DWORD);
                FreeADsMem(arr as LPVOID);
                return E_ADS_CANT_CONVERT_DATATYPE;
            }
        };
        std::ptr::write_unaligned(arr.add(i), av);
    }
    std::ptr::write_unaligned(pp_ads_values, arr);
    std::ptr::write_unaligned(pdw_num_values, dw_num_variant);
    S_OK
}

pub unsafe extern "win64" fn PropVariantToAdsType2(
    p_variant: *const Variant,
    dw_num_variant: DWORD,
    pp_ads_values: *mut *mut AdsValue,
    pdw_num_values: *mut DWORD,
) -> HRESULT {
    PropVariantToAdsType(p_variant, dw_num_variant, pp_ads_values, pdw_num_values)
}

pub unsafe extern "win64" fn AdsTypeToPropVariant(
    p_ads_values: *const AdsValue,
    dw_num_values: DWORD,
    p_variant: *mut Variant,
) -> HRESULT {
    if p_ads_values.is_null() || p_variant.is_null() || dw_num_values == 0 {
        return E_ADS_BAD_PARAMETER;
    }
    VariantInit(p_variant as *mut u8);
    let av = std::ptr::read_unaligned(p_ads_values);
    let out = match av.dw_type {
        ADSTYPE_DN_STRING
        | ADSTYPE_CASE_EXACT_STRING
        | ADSTYPE_CASE_IGNORE_STRING
        | ADSTYPE_PRINTABLE_STRING
        | ADSTYPE_NUMERIC_STRING => {
            let b = SysAllocString(av.data1 as usize as LPCWSTR);
            Variant {
                vt: VT_BSTR,
                r1: 0,
                r2: 0,
                r3: 0,
                val1: b as usize as u64,
                val2: 0,
            }
        }
        ADSTYPE_INTEGER => Variant {
            vt: VT_I4,
            r1: 0,
            r2: 0,
            r3: 0,
            val1: av.data1 & 0xFFFF_FFFF,
            val2: 0,
        },
        ADSTYPE_BOOLEAN => Variant {
            vt: VT_BOOL,
            r1: 0,
            r2: 0,
            r3: 0,
            val1: if (av.data1 & 0xFFFF_FFFF) != 0 {
                0xFFFF
            } else {
                0
            },
            val2: 0,
        },
        ADSTYPE_LARGE_INTEGER => Variant {
            vt: VT_I8,
            r1: 0,
            r2: 0,
            r3: 0,
            val1: av.data1,
            val2: 0,
        },
        _ => return E_ADS_CANT_CONVERT_DATATYPE,
    };
    std::ptr::write_unaligned(p_variant, out);
    S_OK
}

pub unsafe extern "win64" fn AdsTypeToPropVariant2(
    p_ads_values: *const AdsValue,
    dw_num_values: DWORD,
    p_variant: *mut Variant,
    _server: LPCWSTR,
    _user: LPCWSTR,
    _password: LPCWSTR,
    _flags: DWORD,
) -> HRESULT {
    AdsTypeToPropVariant(p_ads_values, dw_num_values, p_variant)
}

pub unsafe extern "win64" fn ConvertSecDescriptorToVariant(
    _server: LPCWSTR,
    _cred: *const c_void,
    _flags: DWORD,
    _sd: *const u8,
    _sd_len: DWORD,
    out_var: *mut Variant,
) -> HRESULT {
    if !out_var.is_null() {
        VariantInit(out_var as *mut u8);
    }
    E_NOTIMPL
}

pub unsafe extern "win64" fn ConvertSecurityDescriptorToSecDes(
    _server: LPCWSTR,
    _cred: *const c_void,
    _flags: DWORD,
    _var: *const Variant,
    out_sd: *mut *mut u8,
    out_len: *mut DWORD,
) -> HRESULT {
    write_null_out(out_sd);
    if !out_len.is_null() {
        std::ptr::write_unaligned(out_len, 0);
    }
    E_NOTIMPL
}

// ---------------------------------------------------------------------------
// IADsPathname COM class (CLSID_Pathname)
// ---------------------------------------------------------------------------

struct PathnameState {
    provider: String,
    server: Option<String>,
    dn: Option<String>,
    escaped_mode: LONG,
    display_type: LONG,
}

struct PathnameInner {
    state: Mutex<PathnameState>,
}

fn parse_ldap_pathname(adspath: &str) -> Result<(String, Option<String>, Option<String>), HRESULT> {
    let Some(prefix) = adspath.get(..5) else {
        return Err(E_ADS_BAD_PATHNAME);
    };
    if !prefix.eq_ignore_ascii_case("LDAP:") {
        return Err(E_ADS_BAD_PATHNAME);
    }
    let provider = adspath.get(..4).unwrap_or("LDAP").to_string();
    let rest = adspath.get(5..).unwrap_or("");
    if rest.is_empty() {
        return Ok((provider, None, None));
    }
    let Some(after_slashes) = rest.strip_prefix("//") else {
        return Err(E_ADS_BAD_PATHNAME);
    };
    if after_slashes.is_empty() {
        return Err(E_ADS_BAD_PATHNAME);
    }
    match after_slashes.split_once('/') {
        None => Ok((provider, Some(after_slashes.to_string()), None)),
        Some((srv, dn)) => {
            if srv.is_empty() || dn.is_empty() {
                return Err(E_ADS_BAD_PATHNAME);
            }
            Ok((provider, Some(srv.to_string()), Some(dn.to_string())))
        }
    }
}

unsafe extern "win64" fn path_qi(
    this: *mut ComObj<PathnameInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if riid.is_null() || ppv.is_null() {
        return E_INVALIDARG;
    }
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IADS_PATHNAME])
}

unsafe extern "win64" fn disp_get_type_info_count(_this: *mut c_void, count: *mut UINT) -> HRESULT {
    if !count.is_null() {
        std::ptr::write_unaligned(count, 0);
    }
    E_NOTIMPL
}

unsafe extern "win64" fn disp_get_type_info(
    _this: *mut c_void,
    _idx: UINT,
    _lcid: LCID,
    info: *mut *mut c_void,
) -> HRESULT {
    write_null_out(info);
    E_NOTIMPL
}

unsafe extern "win64" fn disp_get_ids_of_names(
    _this: *mut c_void,
    _riid: *const Guid,
    _names: *const LPWSTR,
    _count: UINT,
    _lcid: LCID,
    _dispids: *mut i32,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn disp_invoke(
    _this: *mut c_void,
    _dispid: i32,
    _riid: *const Guid,
    _lcid: LCID,
    _flags: u16,
    _params: *mut c_void,
    _result: *mut Variant,
    _excep: *mut c_void,
    _argerr: *mut UINT,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn path_set(
    this: *mut ComObj<PathnameInner>,
    adspath: LPWSTR,
    set_type: LONG,
) -> HRESULT {
    if this.is_null() || adspath.is_null() {
        return E_INVALIDARG;
    }
    let s = read_wide_z(adspath, DEFAULT_MAX_STR_LEN);
    let inner = ComObj::inner(this);
    let mut st = inner.state.lock().unwrap_or_else(|e| e.into_inner());
    match set_type {
        ADS_SETTYPE_PROVIDER => {
            st.provider = s;
            S_OK
        }
        ADS_SETTYPE_SERVER => {
            st.server = if s.is_empty() { None } else { Some(s) };
            S_OK
        }
        ADS_SETTYPE_DN => {
            st.dn = if s.is_empty() { None } else { Some(s) };
            S_OK
        }
        ADS_SETTYPE_FULL => match parse_ldap_pathname(&s) {
            Ok((prov, srv, dn)) => {
                st.provider = prov;
                st.server = srv;
                st.dn = dn;
                S_OK
            }
            Err(hr) => hr,
        },
        _ => E_INVALIDARG,
    }
}

unsafe extern "win64" fn path_set_display_type(
    this: *mut ComObj<PathnameInner>,
    display_type: LONG,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.display_type = display_type;
    S_OK
}

unsafe extern "win64" fn path_retrieve(
    this: *mut ComObj<PathnameInner>,
    format_type: LONG,
    adspath: *mut LPWSTR,
) -> HRESULT {
    if this.is_null() || adspath.is_null() {
        return E_INVALIDARG;
    }
    let (provider, server, dn) = {
        let st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        (st.provider.clone(), st.server.clone(), st.dn.clone())
    };
    let result = match format_type {
        ADS_FORMAT_PROVIDER => provider,
        ADS_FORMAT_SERVER => server.unwrap_or_default(),
        ADS_FORMAT_X500_DN => dn.unwrap_or_default(),
        ADS_FORMAT_X500_NO_SERVER => match dn {
            Some(d) => format!("{provider}://{d}"),
            None => format!("{provider}://"),
        },
        ADS_FORMAT_X500_PARENT => match dn {
            Some(d) => d.split_once(',').map_or_else(String::new, |(_, p)| p.to_string()),
            None => String::new(),
        },
        ADS_FORMAT_LEAF => match dn {
            Some(d) => d.split(',').next().unwrap_or("").to_string(),
            None => String::new(),
        },
        ADS_FORMAT_WINDOWS_DN => match dn {
            Some(d) => {
                let mut elems: Vec<&str> = d.split(',').collect();
                elems.reverse();
                elems.join("/")
            }
            None => String::new(),
        },
        ADS_FORMAT_WINDOWS | ADS_FORMAT_WINDOWS_NO_SERVER | ADS_FORMAT_WINDOWS_PARENT => {
            let mut s = format!("{provider}://");
            if format_type == ADS_FORMAT_WINDOWS {
                if let Some(srv) = server {
                    s.push_str(&srv);
                    if dn.is_some() {
                        s.push('/');
                    }
                }
            }
            if let Some(d) = dn {
                let mut elems: Vec<&str> = d.split(',').collect();
                if format_type == ADS_FORMAT_WINDOWS_PARENT && !elems.is_empty() {
                    elems.remove(0);
                }
                elems.reverse();
                s.push_str(&elems.join("/"));
            }
            s
        }
        _ => {
            // ADS_FORMAT_X500 (default, matching Wine pathname.c)
            let mut s = format!("{provider}://");
            if let Some(srv) = server {
                s.push_str(&srv);
                s.push('/');
            }
            if let Some(d) = dn {
                s.push_str(&d);
            }
            s
        }
    };
    let bstr = bstr_from_str(&result);
    std::ptr::write_unaligned(adspath, bstr);
    if bstr.is_null() {
        E_OUTOFMEMORY
    } else {
        S_OK
    }
}

unsafe extern "win64" fn path_get_num_elements(
    this: *mut ComObj<PathnameInner>,
    count: *mut LONG,
) -> HRESULT {
    if this.is_null() || count.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    let n = match &st.dn {
        Some(d) if !d.is_empty() => d.split(',').count() as LONG,
        _ => 0,
    };
    std::ptr::write_unaligned(count, n);
    S_OK
}

unsafe extern "win64" fn path_get_element(
    this: *mut ComObj<PathnameInner>,
    index: LONG,
    element: *mut LPWSTR,
) -> HRESULT {
    if this.is_null() || element.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(element, std::ptr::null_mut());
    if index < 0 {
        return hresult_from_win32(ERROR_INVALID_INDEX);
    }
    let found = {
        let st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.dn
            .as_deref()
            .filter(|d| !d.is_empty())
            .and_then(|d| d.split(',').nth(index as usize).map(str::to_string))
    };
    let Some(elem) = found else {
        return hresult_from_win32(ERROR_INVALID_INDEX);
    };
    let bstr = bstr_from_str(&elem);
    std::ptr::write_unaligned(element, bstr);
    if bstr.is_null() {
        E_OUTOFMEMORY
    } else {
        S_OK
    }
}

unsafe extern "win64" fn path_add_leaf_element(
    this: *mut ComObj<PathnameInner>,
    element: LPWSTR,
) -> HRESULT {
    if this.is_null() || element.is_null() {
        return E_INVALIDARG;
    }
    let elem = read_wide_z(element, DEFAULT_MAX_STR_LEN);
    if elem.is_empty() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.dn = Some(match &st.dn {
        Some(existing) if !existing.is_empty() => format!("{elem},{existing}"),
        _ => elem,
    });
    S_OK
}

unsafe extern "win64" fn path_remove_leaf_element(this: *mut ComObj<PathnameInner>) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.dn = st.dn.as_deref().and_then(|d| {
        d.split_once(',')
            .map(|(_, rest)| rest.to_string())
            .filter(|r| !r.is_empty())
    });
    S_OK
}

unsafe extern "win64" fn path_copy_path(
    this: *mut ComObj<PathnameInner>,
    out_path: *mut *mut c_void,
) -> HRESULT {
    if this.is_null() || out_path.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(out_path);
    let cloned = {
        let st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        PathnameState {
            provider: st.provider.clone(),
            server: st.server.clone(),
            dn: st.dn.clone(),
            escaped_mode: st.escaped_mode,
            display_type: st.display_type,
        }
    };
    let obj = ComObj::new(pathname_vtbl(), PathnameInner { state: Mutex::new(cloned) });
    std::ptr::write_unaligned(out_path, obj as *mut c_void);
    S_OK
}

unsafe extern "win64" fn path_get_escaped_element(
    this: *mut ComObj<PathnameInner>,
    _reserved: LONG,
    element: LPWSTR,
    out_str: *mut LPWSTR,
) -> HRESULT {
    if this.is_null() || element.is_null() || out_str.is_null() {
        return E_INVALIDARG;
    }
    let s = read_wide_z(element, DEFAULT_MAX_STR_LEN);
    let escaped: String = s
        .chars()
        .flat_map(|c| {
            if matches!(c, ',' | '+' | '"' | '\\' | '<' | '>' | ';' | '/') {
                vec!['\\', c]
            } else {
                vec![c]
            }
        })
        .collect();
    let bstr = bstr_from_str(&escaped);
    std::ptr::write_unaligned(out_str, bstr);
    if bstr.is_null() {
        E_OUTOFMEMORY
    } else {
        S_OK
    }
}

unsafe extern "win64" fn path_get_escaped_mode(
    this: *mut ComObj<PathnameInner>,
    mode: *mut LONG,
) -> HRESULT {
    if this.is_null() || mode.is_null() {
        return E_INVALIDARG;
    }
    let st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    std::ptr::write_unaligned(mode, st.escaped_mode);
    S_OK
}

unsafe extern "win64" fn path_put_escaped_mode(
    this: *mut ComObj<PathnameInner>,
    mode: LONG,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    if !matches!(
        mode,
        ADS_ESCAPEDMODE_DEFAULT | ADS_ESCAPEDMODE_ON | ADS_ESCAPEDMODE_OFF | ADS_ESCAPEDMODE_OFF_EX
    ) {
        return E_INVALIDARG;
    }
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.escaped_mode = mode;
    S_OK
}

fn pathname_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 18]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            path_qi as *const () as usize,
            com_add_ref::<PathnameInner> as *const () as usize,
            com_release::<PathnameInner> as *const () as usize,
            disp_get_type_info_count as *const () as usize,
            disp_get_type_info as *const () as usize,
            disp_get_ids_of_names as *const () as usize,
            disp_invoke as *const () as usize,
            path_set as *const () as usize,
            path_set_display_type as *const () as usize,
            path_retrieve as *const () as usize,
            path_get_num_elements as *const () as usize,
            path_get_element as *const () as usize,
            path_add_leaf_element as *const () as usize,
            path_remove_leaf_element as *const () as usize,
            path_copy_path as *const () as usize,
            path_get_escaped_element as *const () as usize,
            path_get_escaped_mode as *const () as usize,
            path_put_escaped_mode as *const () as usize,
        ]
    })
}

unsafe fn create_pathname(riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    let obj = ComObj::new(
        pathname_vtbl(),
        PathnameInner {
            state: Mutex::new(PathnameState {
                provider: "LDAP".to_string(),
                server: None,
                dn: None,
                escaped_mode: ADS_ESCAPEDMODE_DEFAULT,
                display_type: 0,
            }),
        },
    );
    let hr = path_qi(obj, riid, out);
    ComObj::release(obj);
    hr
}

// ---------------------------------------------------------------------------
// IADsDNWithBinary COM class (CLSID_DNWithBinary)
// ---------------------------------------------------------------------------

/// Owned Rust representation of `IADsDNWithBinary::BinaryValue` so state inside
/// the `Mutex` holds no raw COM/SAFEARRAY/BSTR pointers (preventing UAF races
/// across concurrent `get_BinaryValue` / `put_BinaryValue` calls and ensuring no
/// COM calls ever occur under lock or in `Drop`).
#[derive(Clone)]
enum OwnedBinaryValue {
    Empty,
    ByteArray(Vec<u8>),
    Bstr(String),
    Scalar(Variant),
}

struct DnWithBinaryState {
    dn: Option<String>,
    bin: OwnedBinaryValue,
}

struct DnWithBinaryInner {
    state: Mutex<DnWithBinaryState>,
}

unsafe extern "win64" fn dnb_qi(
    this: *mut ComObj<DnWithBinaryInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if riid.is_null() || ppv.is_null() {
        return E_INVALIDARG;
    }
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IADS_DN_WITH_BINARY])
}

unsafe extern "win64" fn dnb_get_binary_value(
    this: *mut ComObj<DnWithBinaryInner>,
    value: *mut Variant,
) -> HRESULT {
    if this.is_null() || value.is_null() {
        return E_INVALIDARG;
    }
    VariantInit(value as *mut u8);
    let owned = {
        let st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.bin.clone()
    };
    match owned {
        OwnedBinaryValue::Empty => S_OK,
        OwnedBinaryValue::ByteArray(bytes) => {
            let Ok(count) = u32::try_from(bytes.len()) else {
                return E_OUTOFMEMORY;
            };
            let sa = SafeArrayCreateVector(VT_UI1, 0, count);
            if sa.is_null() {
                return E_OUTOFMEMORY;
            }
            if !bytes.is_empty() {
                let mut data: *mut c_void = std::ptr::null_mut();
                let hr = SafeArrayAccessData(sa, &mut data);
                if hr != S_OK {
                    SafeArrayDestroy(sa);
                    return hr;
                }
                if !data.is_null() {
                    std::ptr::copy_nonoverlapping(bytes.as_ptr(), data as *mut u8, bytes.len());
                }
                SafeArrayUnaccessData(sa);
            }
            std::ptr::write_unaligned(
                value,
                Variant {
                    vt: VT_ARRAY | VT_UI1,
                    val1: sa as usize as u64,
                    ..Variant::default()
                },
            );
            S_OK
        }
        OwnedBinaryValue::Bstr(s) => {
            let b = bstr_from_str(&s);
            if b.is_null() {
                return E_OUTOFMEMORY;
            }
            std::ptr::write_unaligned(
                value,
                Variant {
                    vt: VT_BSTR,
                    val1: b as usize as u64,
                    ..Variant::default()
                },
            );
            S_OK
        }
        OwnedBinaryValue::Scalar(v) => {
            std::ptr::write_unaligned(value, v);
            S_OK
        }
    }
}

/// Win64 passes 24-byte `VARIANT` by hidden pointer (`*const Variant`).
unsafe extern "win64" fn dnb_put_binary_value(
    this: *mut ComObj<DnWithBinaryInner>,
    value: *const Variant,
) -> HRESULT {
    if this.is_null() || value.is_null() {
        return E_INVALIDARG;
    }
    let v = std::ptr::read_unaligned(value);
    let owned = match v.vt {
        VT_EMPTY => OwnedBinaryValue::Empty,
        vt if vt == (VT_ARRAY | VT_UI1) => {
            let sa = v.val1 as usize as *mut u8;
            if sa.is_null() {
                return E_INVALIDARG;
            }
            if SafeArrayGetDim(sa as *const u16) != 1 {
                return DISP_E_TYPEMISMATCH;
            }
            let (mut lb, mut ub) = (0i32, -1i32);
            if SafeArrayGetLBound(sa, 1, &mut lb) != S_OK
                || SafeArrayGetUBound(sa, 1, &mut ub) != S_OK
            {
                return E_INVALIDARG;
            }
            let len = if ub < lb {
                0usize
            } else {
                (ub as i64 - lb as i64 + 1) as usize
            };
            let mut bytes = Vec::new();
            if len > 0 {
                if bytes.try_reserve_exact(len).is_err() {
                    return E_OUTOFMEMORY;
                }
                let mut data: *mut c_void = std::ptr::null_mut();
                let hr = SafeArrayAccessData(sa, &mut data);
                if hr != S_OK {
                    return hr;
                }
                if !data.is_null() {
                    bytes.resize(len, 0);
                    std::ptr::copy_nonoverlapping(data as *const u8, bytes.as_mut_ptr(), len);
                }
                SafeArrayUnaccessData(sa);
            }
            OwnedBinaryValue::ByteArray(bytes)
        }
        VT_BSTR => {
            let s = read_wide_z_opt(v.val1 as usize as LPCWSTR, DEFAULT_MAX_STR_LEN)
                .unwrap_or_default();
            OwnedBinaryValue::Bstr(s)
        }
        VT_NULL | VT_I2 | VT_I4 | VT_R4 | VT_R8 | VT_CY | VT_DATE | VT_ERROR | VT_BOOL
        | VT_DECIMAL | VT_I1 | VT_UI1 | VT_UI2 | VT_UI4 | VT_I8 | VT_UI8 | VT_INT | VT_UINT => {
            OwnedBinaryValue::Scalar(v)
        }
        _ => return DISP_E_TYPEMISMATCH,
    };
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.bin = owned;
    S_OK
}

unsafe extern "win64" fn dnb_get_dn_string(
    this: *mut ComObj<DnWithBinaryInner>,
    value: *mut LPWSTR,
) -> HRESULT {
    if this.is_null() || value.is_null() {
        return E_INVALIDARG;
    }
    let dn = {
        let st = ComObj::inner(this)
            .state
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        st.dn.clone()
    };
    let bstr = match dn.as_deref() {
        Some(s) => bstr_from_str(s),
        None => std::ptr::null_mut(),
    };
    std::ptr::write_unaligned(value, bstr);
    if dn.is_some() && bstr.is_null() {
        E_OUTOFMEMORY
    } else {
        S_OK
    }
}

unsafe extern "win64" fn dnb_put_dn_string(
    this: *mut ComObj<DnWithBinaryInner>,
    value: LPWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let dn = read_wide_z_opt(value, DEFAULT_MAX_STR_LEN);
    let mut st = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    st.dn = dn;
    S_OK
}

fn dnb_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dnb_qi as *const () as usize,
            com_add_ref::<DnWithBinaryInner> as *const () as usize,
            com_release::<DnWithBinaryInner> as *const () as usize,
            disp_get_type_info_count as *const () as usize,
            disp_get_type_info as *const () as usize,
            disp_get_ids_of_names as *const () as usize,
            disp_invoke as *const () as usize,
            dnb_get_binary_value as *const () as usize,
            dnb_put_binary_value as *const () as usize,
            dnb_get_dn_string as *const () as usize,
            dnb_put_dn_string as *const () as usize,
        ]
    })
}

pub(crate) unsafe fn create_dn_with_binary(
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    let obj = ComObj::new(
        dnb_vtbl(),
        DnWithBinaryInner {
            state: Mutex::new(DnWithBinaryState {
                dn: None,
                bin: OwnedBinaryValue::Empty,
            }),
        },
    );
    let hr = dnb_qi(obj, riid, out);
    ComObj::release(obj);
    hr
}

// ---------------------------------------------------------------------------
// IADsDNWithString COM class (CLSID_DNWithString)
// ---------------------------------------------------------------------------

struct DnWithStringState {
    dn: Option<String>,
    str_val: Option<String>,
}

struct DnWithStringInner {
    state: Mutex<DnWithStringState>,
}

unsafe extern "win64" fn dns_qi(
    this: *mut ComObj<DnWithStringInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if riid.is_null() || ppv.is_null() {
        return E_INVALIDARG;
    }
    qi_helper(this, riid, ppv, &[IID_IDispatch, IID_IADS_DN_WITH_STRING])
}

unsafe extern "win64" fn dns_get_string_value(
    this: *mut ComObj<DnWithStringInner>,
    value: *mut LPWSTR,
) -> HRESULT {
    if this.is_null() || value.is_null() {
        return E_INVALIDARG;
    }
    let val = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .str_val
        .clone();
    let bstr = val.as_deref().map_or(std::ptr::null_mut(), |s| bstr_from_str(s));
    std::ptr::write_unaligned(value, bstr);
    if val.is_some() && bstr.is_null() {
        E_OUTOFMEMORY
    } else {
        S_OK
    }
}

unsafe extern "win64" fn dns_put_string_value(
    this: *mut ComObj<DnWithStringInner>,
    value: LPWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let s = read_wide_z_opt(value, DEFAULT_MAX_STR_LEN);
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .str_val = s;
    S_OK
}

unsafe extern "win64" fn dns_get_dn_string(
    this: *mut ComObj<DnWithStringInner>,
    value: *mut LPWSTR,
) -> HRESULT {
    if this.is_null() || value.is_null() {
        return E_INVALIDARG;
    }
    let val = ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .dn
        .clone();
    let bstr = val.as_deref().map_or(std::ptr::null_mut(), |s| bstr_from_str(s));
    std::ptr::write_unaligned(value, bstr);
    if val.is_some() && bstr.is_null() {
        E_OUTOFMEMORY
    } else {
        S_OK
    }
}

unsafe extern "win64" fn dns_put_dn_string(
    this: *mut ComObj<DnWithStringInner>,
    value: LPWSTR,
) -> HRESULT {
    if this.is_null() {
        return E_INVALIDARG;
    }
    let s = read_wide_z_opt(value, DEFAULT_MAX_STR_LEN);
    ComObj::inner(this)
        .state
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .dn = s;
    S_OK
}

fn dns_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 11]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            dns_qi as *const () as usize,
            com_add_ref::<DnWithStringInner> as *const () as usize,
            com_release::<DnWithStringInner> as *const () as usize,
            disp_get_type_info_count as *const () as usize,
            disp_get_type_info as *const () as usize,
            disp_get_ids_of_names as *const () as usize,
            disp_invoke as *const () as usize,
            dns_get_string_value as *const () as usize,
            dns_put_string_value as *const () as usize,
            dns_get_dn_string as *const () as usize,
            dns_put_dn_string as *const () as usize,
        ]
    })
}

unsafe fn create_dn_with_string(riid: *const Guid, out: *mut *mut c_void) -> HRESULT {
    let obj = ComObj::new(
        dns_vtbl(),
        DnWithStringInner {
            state: Mutex::new(DnWithStringState {
                dn: None,
                str_val: None,
            }),
        },
    );
    let hr = dns_qi(obj, riid, out);
    ComObj::release(obj);
    hr
}

// ---------------------------------------------------------------------------
// IClassFactory + standard COM DLL exports
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum ActiveDsClass {
    Pathname,
    DnWithBinary,
    DnWithString,
}

struct ActiveDsFactory {
    kind: ActiveDsClass,
}

unsafe extern "win64" fn cf_qi(
    this: *mut ComObj<ActiveDsFactory>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if riid.is_null() || ppv.is_null() {
        return E_INVALIDARG;
    }
    qi_helper(this, riid, ppv, &[IID_IClassFactory])
}

unsafe extern "win64" fn cf_create_instance(
    this: *mut ComObj<ActiveDsFactory>,
    outer: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if riid.is_null() || ppv.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(ppv);
    if !outer.is_null() {
        return CLASS_E_NOAGGREGATION;
    }
    match ComObj::inner(this).kind {
        ActiveDsClass::Pathname => create_pathname(riid, ppv),
        ActiveDsClass::DnWithBinary => create_dn_with_binary(riid, ppv),
        ActiveDsClass::DnWithString => create_dn_with_string(riid, ppv),
    }
}

unsafe extern "win64" fn cf_lock_server(_this: *mut ComObj<ActiveDsFactory>, _lock: BOOL) -> HRESULT {
    S_OK
}

fn cf_vtbl() -> *const usize {
    static VTBL: OnceLock<[usize; 5]> = OnceLock::new();
    register_vtable_once(&VTBL, || {
        [
            cf_qi as *const () as usize,
            com_add_ref::<ActiveDsFactory> as *const () as usize,
            com_release::<ActiveDsFactory> as *const () as usize,
            cf_create_instance as *const () as usize,
            cf_lock_server as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn DllGetClassObject(
    clsid: *const Guid,
    riid: *const Guid,
    out: *mut *mut c_void,
) -> HRESULT {
    if clsid.is_null() || riid.is_null() || out.is_null() {
        return E_INVALIDARG;
    }
    write_null_out(out);
    let Some(c) = read_guid(clsid) else {
        return E_INVALIDARG;
    };
    let kind = if c == CLSID_PATHNAME {
        ActiveDsClass::Pathname
    } else if c == CLSID_DN_WITH_BINARY {
        ActiveDsClass::DnWithBinary
    } else if c == CLSID_DN_WITH_STRING {
        ActiveDsClass::DnWithString
    } else {
        return CLASS_E_CLASSNOTAVAILABLE;
    };
    let factory = ComObj::new(cf_vtbl(), ActiveDsFactory { kind });
    let hr = cf_qi(factory, riid, out);
    ComObj::release(factory);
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
    use crate::misc::oleaut32::{SafeArrayGetElement, VariantClear};
    use crate::strings::to_wide_z;

    #[test]
    fn memory_strings_binary_and_last_error() {
        unsafe {
            // Alloc / Realloc / Free ADsMem.
            assert!(AllocADsMem(0).is_null());
            let p = AllocADsMem(8) as *mut u8;
            assert!(!p.is_null());
            std::ptr::copy_nonoverlapping(b"ABCD".as_ptr(), p, 4);
            let p2 = ReallocADsMem(p as LPVOID, 8, 16) as *mut u8;
            assert!(!p2.is_null());
            assert_eq!(std::slice::from_raw_parts(p2, 4), b"ABCD");
            assert_eq!(std::slice::from_raw_parts(p2.add(8), 8), &[0u8; 8]);
            assert_eq!(FreeADsMem(p2 as LPVOID), TRUE);

            // AllocADsStr / ReallocADsStr / FreeADsStr.
            let s1 = to_wide_z("hello");
            let s2 = to_wide_z("world!");
            let mut ps = AllocADsStr(s1.as_ptr() as LPWSTR);
            assert_eq!(read_wide_z(ps, 32), "hello");
            assert_eq!(ReallocADsStr(&mut ps, s2.as_ptr() as LPWSTR), TRUE);
            assert_eq!(read_wide_z(ps, 32), "world!");
            assert_eq!(FreeADsStr(ps), TRUE);

            // ADsEncodeBinaryData / ADsDecodeBinaryData round-trip.
            let raw = [0x00u8, 0x0A, 0xAB, 0xFF];
            let mut enc: LPWSTR = std::ptr::null_mut();
            assert_eq!(ADsEncodeBinaryData(raw.as_ptr(), raw.len() as u32, &mut enc), S_OK);
            assert_eq!(read_wide_z(enc, 32), "\\00\\0A\\AB\\FF");

            let mut dec: *mut u8 = std::ptr::null_mut();
            let mut dec_len = 0u32;
            assert_eq!(ADsDecodeBinaryData(enc, &mut dec, &mut dec_len), S_OK);
            assert_eq!(dec_len, 4);
            assert_eq!(std::slice::from_raw_parts(dec, 4), &raw);
            FreeADsMem(enc as LPVOID);
            FreeADsMem(dec as LPVOID);

            // ADsSetLastError / ADsGetLastError.
            let emsg = to_wide_z("Invalid DN");
            let eprov = to_wide_z("LDAP");
            ADsSetLastError(0x8007_0057, emsg.as_ptr(), eprov.as_ptr());
            let mut code = 0u32;
            let mut ebuf = [0u16; 64];
            let mut pbuf = [0u16; 32];
            assert_eq!(
                ADsGetLastError(&mut code, ebuf.as_mut_ptr(), 64, pbuf.as_mut_ptr(), 32),
                S_OK
            );
            assert_eq!(code, 0x8007_0057);
            assert_eq!(read_wide_z(ebuf.as_ptr(), 64), "Invalid DN");
            assert_eq!(read_wide_z(pbuf.as_ptr(), 32), "LDAP");
        }
    }

    #[test]
    fn var_arrays_match_wine_tests() {
        unsafe {
            assert_eq!(
                ADsBuildVarArrayStr(std::ptr::null(), 0, std::ptr::null_mut()),
                E_ADS_BAD_PARAMETER
            );
            let mut var = Variant::default();
            assert_eq!(ADsBuildVarArrayStr(std::ptr::null(), 0, &mut var), S_OK);
            assert_eq!(var.vt, VT_ARRAY | VT_VARIANT);
            let sa = var.val1 as usize as *mut u8;
            let mut lb = -99i32;
            let mut ub = -99i32;
            assert_eq!(SafeArrayGetLBound(sa, 1, &mut lb), S_OK);
            assert_eq!(SafeArrayGetUBound(sa, 1, &mut ub), S_OK);
            assert_eq!((lb, ub), (0, -1));
            VariantClear(&mut var as *mut Variant as *mut u8);

            let p1 = to_wide_z("prop1");
            let p2 = to_wide_z("prop2");
            let arr = [p1.as_ptr() as LPWSTR, p2.as_ptr() as LPWSTR];
            assert_eq!(ADsBuildVarArrayStr(arr.as_ptr(), 2, &mut var), S_OK);
            let sa2 = var.val1 as usize as *mut u8;
            let mut data: *mut c_void = std::ptr::null_mut();
            assert_eq!(SafeArrayAccessData(sa2, &mut data), S_OK);
            let elems = data as *const Variant;
            assert_eq!(std::ptr::read_unaligned(elems.add(0)).vt, VT_BSTR);
            assert_eq!(
                read_wide_z(std::ptr::read_unaligned(elems.add(0)).val1 as usize as LPCWSTR, 32),
                "prop1"
            );
            assert_eq!(
                read_wide_z(std::ptr::read_unaligned(elems.add(1)).val1 as usize as LPCWSTR, 32),
                "prop2"
            );
            assert_eq!(SafeArrayUnaccessData(sa2), S_OK);
            VariantClear(&mut var as *mut Variant as *mut u8);

            // ADsBuildVarArrayInt.
            let ints = [1u32, 2, 3, 4];
            assert_eq!(ADsBuildVarArrayInt(ints.as_ptr(), 4, &mut var), S_OK);
            let sai = var.val1 as usize as *mut u8;
            for idx in 0..4i32 {
                let mut item = Variant::default();
                assert_eq!(
                    SafeArrayGetElement(sai, &idx, &mut item as *mut Variant as *mut c_void),
                    S_OK
                );
                assert_eq!(item.vt, VT_I4);
                assert_eq!(item.val1 as u32, ints[idx as usize]);
                VariantClear(&mut item as *mut Variant as *mut u8);
            }
            VariantClear(&mut var as *mut Variant as *mut u8);
        }
    }

    #[test]
    fn pathname_and_dn_with_binary_com_classes() {
        unsafe {
            // Instantiate CLSID_Pathname via DllGetClassObject.
            let mut cf: *mut c_void = std::ptr::null_mut();
            assert_eq!(DllGetClassObject(&CLSID_PATHNAME, &IID_IClassFactory, &mut cf), S_OK);
            assert!(!cf.is_null());

            let cf_obj = cf as *mut ComObj<ActiveDsFactory>;
            let mut path_raw: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                cf_create_instance(cf_obj, std::ptr::null_mut(), &IID_IADS_PATHNAME, &mut path_raw),
                S_OK
            );
            ComObj::release(cf_obj);
            let path = path_raw as *mut ComObj<PathnameInner>;

            let mut count = -1i32;
            assert_eq!(path_get_num_elements(path, &mut count), S_OK);
            assert_eq!(count, 0);

            let mut bstr: LPWSTR = std::ptr::null_mut();
            assert_eq!(path_retrieve(path, ADS_FORMAT_X500, &mut bstr), S_OK);
            assert_eq!(read_wide_z(bstr, 64), "LDAP://");
            SysFreeString(bstr);

            let full = to_wide_z("LDAP://sample:123/a=b,c=d,e=f");
            assert_eq!(path_set(path, full.as_ptr() as LPWSTR, ADS_SETTYPE_FULL), S_OK);
            assert_eq!(path_get_num_elements(path, &mut count), S_OK);
            assert_eq!(count, 3);

            for (i, expected) in ["a=b", "c=d", "e=f"].iter().enumerate() {
                assert_eq!(path_get_element(path, i as LONG, &mut bstr), S_OK);
                assert_eq!(read_wide_z(bstr, 64), *expected);
                SysFreeString(bstr);
            }
            assert_eq!(
                path_get_element(path, 3, &mut bstr),
                hresult_from_win32(ERROR_INVALID_INDEX)
            );

            assert_eq!(path_retrieve(path, ADS_FORMAT_PROVIDER, &mut bstr), S_OK);
            assert_eq!(read_wide_z(bstr, 64), "LDAP");
            SysFreeString(bstr);

            assert_eq!(path_retrieve(path, ADS_FORMAT_SERVER, &mut bstr), S_OK);
            assert_eq!(read_wide_z(bstr, 64), "sample:123");
            SysFreeString(bstr);

            assert_eq!(path_retrieve(path, ADS_FORMAT_LEAF, &mut bstr), S_OK);
            assert_eq!(read_wide_z(bstr, 64), "a=b");
            SysFreeString(bstr);

            assert_eq!(path_retrieve(path, ADS_FORMAT_X500, &mut bstr), S_OK);
            assert_eq!(read_wide_z(bstr, 128), "LDAP://sample:123/a=b,c=d,e=f");
            SysFreeString(bstr);

            ComObj::release(path);

            // Instantiate CLSID_DNWithBinary via DllGetClassObject and test owned binary round-trip.
            let mut dnb_raw: *mut c_void = std::ptr::null_mut();
            assert_eq!(create_dn_with_binary(&IID_IADS_DN_WITH_BINARY, &mut dnb_raw), S_OK);
            let dnb = dnb_raw as *mut ComObj<DnWithBinaryInner>;
            let dn_s = to_wide_z("CN=Test,DC=corp");
            assert_eq!(dnb_put_dn_string(dnb, dn_s.as_ptr() as LPWSTR), S_OK);
            let mut got_dn: LPWSTR = std::ptr::null_mut();
            assert_eq!(dnb_get_dn_string(dnb, &mut got_dn), S_OK);
            assert_eq!(read_wide_z(got_dn, 64), "CN=Test,DC=corp");
            SysFreeString(got_dn);

            let sa_in = SafeArrayCreateVector(VT_UI1, 0, 4);
            assert!(!sa_in.is_null());
            let mut sa_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(SafeArrayAccessData(sa_in, &mut sa_ptr), S_OK);
            std::ptr::copy_nonoverlapping(b"\xDE\xAD\xBE\xEF".as_ptr(), sa_ptr as *mut u8, 4);
            assert_eq!(SafeArrayUnaccessData(sa_in), S_OK);
            let mut bin_in = Variant {
                vt: VT_ARRAY | VT_UI1,
                val1: sa_in as usize as u64,
                ..Variant::default()
            };
            assert_eq!(dnb_put_binary_value(dnb, &bin_in), S_OK);
            // Clearing caller's variant must not affect stored owned copy.
            assert_eq!(VariantClear(&mut bin_in as *mut Variant as *mut u8), S_OK);

            let mut bin_out = Variant::default();
            assert_eq!(dnb_get_binary_value(dnb, &mut bin_out), S_OK);
            assert_eq!(bin_out.vt, VT_ARRAY | VT_UI1);
            // Replacing stored value must not invalidate bin_out.
            let empty_v = Variant::default();
            assert_eq!(dnb_put_binary_value(dnb, &empty_v), S_OK);
            let sa_out = bin_out.val1 as usize as *mut u8;
            let mut out_ptr: *mut c_void = std::ptr::null_mut();
            assert_eq!(SafeArrayAccessData(sa_out, &mut out_ptr), S_OK);
            assert_eq!(std::slice::from_raw_parts(out_ptr as *const u8, 4), b"\xDE\xAD\xBE\xEF");
            assert_eq!(SafeArrayUnaccessData(sa_out), S_OK);
            assert_eq!(VariantClear(&mut bin_out as *mut Variant as *mut u8), S_OK);

            // Unsupported COM pointer variant returns DISP_E_TYPEMISMATCH.
            let bad_var = Variant {
                vt: 13, // VT_UNKNOWN
                ..Variant::default()
            };
            assert_eq!(dnb_put_binary_value(dnb, &bad_var), DISP_E_TYPEMISMATCH);
            ComObj::release(dnb);

            // ADsOpenObject / ADsGetObject routing into built-in LDAP provider.
            let ldap_root = to_wide_z("LDAP:");
            let mut bound: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                ADsGetObject(ldap_root.as_ptr(), &crate::misc::adsldp::IID_IADS, &mut bound),
                S_OK
            );
            assert!(!bound.is_null());
            com_call_release(bound);

            // Bad path returns E_ADS_BAD_PATHNAME.
            let bad = to_wide_z("LDAP://");
            assert_eq!(
                ADsOpenObject(
                    bad.as_ptr(),
                    std::ptr::null(),
                    std::ptr::null(),
                    0,
                    &crate::misc::adsldp::IID_IADS,
                    &mut bound,
                ),
                E_ADS_BAD_PATHNAME
            );
            assert!(bound.is_null());

            // PropVariantToAdsType -> AdsTypeToPropVariant round-trip.
            let b_val = bstr_from_str("ActiveDirectory");
            let mut pv_in = Variant {
                vt: VT_BSTR,
                val1: b_val as usize as u64,
                ..Variant::default()
            };
            let mut ads_vals: *mut AdsValue = std::ptr::null_mut();
            let mut ads_cnt = 0u32;
            assert_eq!(PropVariantToAdsType(&pv_in, 1, &mut ads_vals, &mut ads_cnt), S_OK);
            assert_eq!(ads_cnt, 1);
            let mut pv_out = Variant::default();
            assert_eq!(AdsTypeToPropVariant(ads_vals, ads_cnt, &mut pv_out), S_OK);
            assert_eq!(pv_out.vt, VT_BSTR);
            assert_eq!(
                read_wide_z(pv_out.val1 as usize as LPCWSTR, 64),
                "ActiveDirectory"
            );
            AdsFreeAdsValues(ads_vals, ads_cnt);
            FreeADsMem(ads_vals as LPVOID);
            VariantClear(&mut pv_out as *mut Variant as *mut u8);
            VariantClear(&mut pv_in as *mut Variant as *mut u8);

            // Overflowing dw_num_variant must cleanly return E_OUTOFMEMORY without wrapping.
            let dummy = Variant::default();
            let mut ovf_vals: *mut AdsValue = 0xDEADusize as *mut AdsValue;
            let mut ovf_cnt = 99u32;
            assert_eq!(
                PropVariantToAdsType(&dummy, u32::MAX, &mut ovf_vals, &mut ovf_cnt),
                E_OUTOFMEMORY
            );
            assert!(ovf_vals.is_null());
            assert_eq!(ovf_cnt, 0);
        }
    }
}
