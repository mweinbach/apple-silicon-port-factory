// Ported from Wine 11.23 dlls/combase/ (LGPL-2.1-or-later)
//! combase.dll: WinRT `HSTRING` runtime, activation & error reporting (`Ro*`,
//! `GetRestrictedErrorInfo`/`SetRestrictedErrorInfo`, `RoGetAgileReference`),
//! COM apartment/context APIs (`CoIncrementMTAUsage`, `CoDecrementMTAUsage`,
//! `CoGetApartmentType`, `CoGetContextToken`), and COM core forwards to `ole32`.

use crate::com::{
    com_add_ref, com_call_add_ref, com_call_qi, com_call_release, com_release, guid, qi_from_table,
    read_guid, register_vtable_once, write_null_out, ComObj, Guid, IID_IActivationFactory,
    IID_IAgileObject, IID_IUnknown,
};
use crate::misc::{ole32, oleaut32};
use crate::strings;
use crate::types::*;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::ffi::c_void;
use std::sync::atomic::{AtomicI32, AtomicU32, AtomicU64, AtomicUsize, Ordering};
use std::sync::{LazyLock, Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & IIDs
// ---------------------------------------------------------------------------

const E_BOUNDS: HRESULT = 0x8000_000Bu32 as i32;
const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as i32;
const CO_E_NOTINITIALIZED: HRESULT = 0x8004_01F0u32 as i32;
const CO_E_NOT_SUPPORTED: HRESULT = 0x8000_4021u32 as i32;
const REGDB_E_CLASSNOTREG: HRESULT = 0x8004_0154u32 as i32;
const RPC_E_CHANGED_MODE: HRESULT = 0x8001_0106u32 as i32;
const COINIT_APARTMENTTHREADED: u32 = 0x2;

// RO_ERROR_REPORTING_FLAGS
const RO_ERROR_REPORTING_SUPPRESSEXCEPTIONS: u32 = 0x1;
const RO_ERROR_REPORTING_FORCEEXCEPTIONS: u32 = 0x2;
const RO_ERROR_REPORTING_USESETERRORINFO: u32 = 0x4;
const RO_ERROR_REPORTING_SUPPRESSSETERRORINFO: u32 = 0x8;
const RO_ERROR_REPORTING_VALID_MASK: u32 = 0xF;

// AgileReferenceOptions
const AGILEREFERENCE_DEFAULT: u32 = 0;
const AGILEREFERENCE_DELAYEDMARSHAL: u32 = 1;

// APTTYPE
const APTTYPE_CURRENT: i32 = -1;
const APTTYPE_STA: i32 = 0;
const APTTYPE_MTA: i32 = 1;
const APTTYPE_MAINSTA: i32 = 3;

// APTTYPEQUALIFIER
const APTTYPEQUALIFIER_NONE: i32 = 0;
const APTTYPEQUALIFIER_IMPLICIT_MTA: i32 = 1;

// Machine types for WindowsInspectString / WindowsInspectString2
const IMAGE_FILE_MACHINE_I386: u16 = 0x014C;
const IMAGE_FILE_MACHINE_ARMNT: u16 = 0x01C4;
const IMAGE_FILE_MACHINE_AMD64: u16 = 0x8664;
const IMAGE_FILE_MACHINE_ARM64: u16 = 0xAA64;

const IID_IRestrictedErrorInfo: Guid = guid("82ba7092-4c88-427d-a7bc-16dd93feb67e");
const IID_ILanguageExceptionErrorInfo: Guid = guid("04a2dbf3-df83-116c-0946-0812abf6e07d");
const IID_IAgileReference: Guid = guid("c03f6a43-65a4-9818-987e-e0b810d2a6f2");
const IID_INoMarshal: Guid = guid("ecc8691b-c1db-4dc0-855e-65f6c551af49");
const IID_IErrorInfo: Guid = guid("1cf2b120-547d-101b-8e65-08002b2bd119");
const IID_ICreateErrorInfo: Guid = guid("22f03340-547d-101b-8e65-08002b2bd119");
const IID_ISupportErrorInfo: Guid = guid("df0b3d60-548f-101b-8e65-08002b2bd119");
const IID_IContext: Guid = guid("000001c0-0000-0000-c000-000000000046");
const IID_IObjContext: Guid = guid("000001c6-0000-0000-c000-000000000046");
const IID_IContextCallback: Guid = guid("000001da-0000-0000-c000-000000000046");

// ---------------------------------------------------------------------------
// WinRT HSTRING implementation (Wine 11.23 dlls/combase/string.c)
// ---------------------------------------------------------------------------

const HSTRING_REFERENCE_FLAG: u32 = 1;
const HSTRING_PREALLOC_FLAG: u32 = 2;
const HSTRING_MAGIC: u32 = 0x4853_5452; // "HSTR"

static EMPTY_WIDE: u16 = 0;

/// Exact 24-byte `HSTRING_HEADER` layout on x64 (matches Wine `struct hstring_header`).
#[repr(C)]
#[derive(Clone, Copy)]
struct HstringHeader {
    flags: u32,
    length: u32,
    padding1: u32,
    padding2: u32,
    str_ptr: *const u16,
}

const _: () = assert!(std::mem::size_of::<HstringHeader>() == 24);

/// Heap-allocated refcounted HSTRING header + trailing UTF-16 buffer at `HSTRING_BUF_OFFSET`.
#[repr(C)]
struct HstringPrivate {
    header: HstringHeader,
    refcount: AtomicI32,
}

const HSTRING_BUF_OFFSET: usize = std::mem::size_of::<HstringPrivate>();

unsafe fn alloc_hstring(len: u32, flags: u32) -> Option<(*mut HstringPrivate, *mut u16)> {
    let wchar_bytes = (len as usize).checked_add(1)?.checked_mul(2)?;
    let total = HSTRING_BUF_OFFSET.checked_add(wchar_bytes)?;
    let raw = crate::heap::alloc(total, true) as *mut u8;
    if raw.is_null() {
        return None;
    }
    let buf = raw.add(HSTRING_BUF_OFFSET) as *mut u16;
    let priv_ptr = raw as *mut HstringPrivate;
    std::ptr::write(
        priv_ptr,
        HstringPrivate {
            header: HstringHeader {
                flags,
                length: len,
                padding1: HSTRING_MAGIC,
                padding2: 0,
                str_ptr: buf,
            },
            refcount: AtomicI32::new(1),
        },
    );
    std::ptr::write_unaligned(buf.add(len as usize), 0u16);
    Some((priv_ptr, buf))
}

#[inline]
unsafe fn read_hstring_header(h: usize) -> HstringHeader {
    std::ptr::read_unaligned(h as *const HstringHeader)
}

#[inline]
unsafe fn read_hstring_units(h: usize) -> Vec<u16> {
    if h == 0 {
        return Vec::new();
    }
    let hdr = read_hstring_header(h);
    if hdr.length == 0 || hdr.str_ptr.is_null() {
        return Vec::new();
    }
    let len = hdr.length as usize;
    let mut out = Vec::with_capacity(len);
    for i in 0..len {
        out.push(std::ptr::read_unaligned(hdr.str_ptr.add(i)));
    }
    out
}

/// Convert a `combase` `HSTRING` into a Rust `String`.
pub(crate) unsafe fn hstring_to_rust(h: usize) -> String {
    let units = read_hstring_units(h);
    if units.is_empty() {
        String::new()
    } else {
        String::from_utf16_lossy(&units)
    }
}

/// Allocate a `combase` `HSTRING` from a Rust `&str` (`0` for empty string).
pub(crate) unsafe fn rust_to_hstring(s: &str) -> Result<usize, HRESULT> {
    if s.is_empty() {
        return Ok(0);
    }
    let units: Vec<u16> = s.encode_utf16().collect();
    let mut out: usize = 0;
    let hr = WindowsCreateString(units.as_ptr(), units.len() as u32, &mut out);
    if hr < 0 { Err(hr) } else { Ok(out) }
}

pub unsafe extern "win64" fn WindowsCreateString(
    source_string: LPCWSTR,
    length: u32,
    string: *mut usize,
) -> HRESULT {
    if string.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(string, 0);
    if length == 0 {
        return S_OK;
    }
    if source_string.is_null() {
        return E_POINTER;
    }
    let Some((priv_ptr, buf)) = alloc_hstring(length, 0) else {
        return E_OUTOFMEMORY;
    };
    std::ptr::copy_nonoverlapping(source_string as *const u8, buf as *mut u8, length as usize * 2);
    std::ptr::write_unaligned(buf.add(length as usize), 0u16);
    std::ptr::write_unaligned(string, priv_ptr as usize);
    S_OK
}

pub unsafe extern "win64" fn WindowsCreateStringReference(
    source_string: LPCWSTR,
    length: u32,
    hstring_header: *mut u8,
    string: *mut usize,
) -> HRESULT {
    if string.is_null() || hstring_header.is_null() {
        return E_INVALIDARG;
    }
    if !source_string.is_null() && std::ptr::read_unaligned(source_string.add(length as usize)) != 0 {
        return E_INVALIDARG;
    }
    if length == 0 {
        std::ptr::write_unaligned(string, 0);
        return S_OK;
    }
    if source_string.is_null() {
        std::ptr::write_unaligned(string, 0);
        return E_POINTER;
    }
    let hdr = HstringHeader {
        flags: HSTRING_REFERENCE_FLAG,
        length,
        padding1: HSTRING_MAGIC,
        padding2: 0,
        str_ptr: source_string,
    };
    std::ptr::write_unaligned(hstring_header as *mut HstringHeader, hdr);
    std::ptr::write_unaligned(string, hstring_header as usize);
    S_OK
}

pub unsafe extern "win64" fn WindowsDeleteString(string: usize) -> HRESULT {
    if string == 0 {
        return S_OK;
    }
    let hdr = read_hstring_header(string);
    if (hdr.flags & HSTRING_REFERENCE_FLAG) != 0 {
        return S_OK;
    }
    let priv_ptr = string as *mut HstringPrivate;
    if (*priv_ptr).refcount.fetch_sub(1, Ordering::AcqRel) <= 1 {
        crate::heap::free(priv_ptr as *mut c_void);
    }
    S_OK
}

pub unsafe extern "win64" fn WindowsDuplicateString(
    string: usize,
    new_string: *mut usize,
) -> HRESULT {
    if new_string.is_null() {
        return E_INVALIDARG;
    }
    if string == 0 {
        std::ptr::write_unaligned(new_string, 0);
        return S_OK;
    }
    let hdr = read_hstring_header(string);
    if (hdr.flags & HSTRING_REFERENCE_FLAG) != 0 {
        return WindowsCreateString(hdr.str_ptr, hdr.length, new_string);
    }
    let priv_ptr = string as *mut HstringPrivate;
    (*priv_ptr).refcount.fetch_add(1, Ordering::AcqRel);
    std::ptr::write_unaligned(new_string, string);
    S_OK
}

pub unsafe extern "win64" fn WindowsGetStringRawBuffer(
    string: usize,
    length: *mut u32,
) -> LPCWSTR {
    if string == 0 {
        if !length.is_null() {
            std::ptr::write_unaligned(length, 0);
        }
        return &EMPTY_WIDE;
    }
    let hdr = read_hstring_header(string);
    if !length.is_null() {
        std::ptr::write_unaligned(length, hdr.length);
    }
    if hdr.str_ptr.is_null() {
        &EMPTY_WIDE
    } else {
        hdr.str_ptr
    }
}

pub unsafe extern "win64" fn WindowsGetStringLen(string: usize) -> u32 {
    if string == 0 {
        return 0;
    }
    read_hstring_header(string).length
}

pub unsafe extern "win64" fn WindowsIsStringEmpty(string: usize) -> BOOL {
    if string == 0 {
        return TRUE;
    }
    (read_hstring_header(string).length == 0) as BOOL
}

pub unsafe extern "win64" fn WindowsStringHasEmbeddedNull(
    string: usize,
    has_embed_null: *mut BOOL,
) -> HRESULT {
    if has_embed_null.is_null() {
        return E_INVALIDARG;
    }
    if string == 0 {
        std::ptr::write_unaligned(has_embed_null, FALSE);
        return S_OK;
    }
    let hdr = read_hstring_header(string);
    if !hdr.str_ptr.is_null() {
        for i in 0..hdr.length as usize {
            if std::ptr::read_unaligned(hdr.str_ptr.add(i)) == 0 {
                std::ptr::write_unaligned(has_embed_null, TRUE);
                return S_OK;
            }
        }
    }
    std::ptr::write_unaligned(has_embed_null, FALSE);
    S_OK
}

pub unsafe extern "win64" fn WindowsCompareStringOrdinal(
    string1: usize,
    string2: usize,
    result: *mut i32,
) -> HRESULT {
    if result.is_null() {
        return E_INVALIDARG;
    }
    if string1 == string2 {
        std::ptr::write_unaligned(result, 0);
        return S_OK;
    }
    let s1 = read_hstring_units(string1);
    let s2 = read_hstring_units(string2);
    let cmp = match s1.cmp(&s2) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    };
    std::ptr::write_unaligned(result, cmp);
    S_OK
}

pub unsafe extern "win64" fn WindowsConcatString(
    string1: usize,
    string2: usize,
    new_string: *mut usize,
) -> HRESULT {
    if new_string.is_null() {
        return E_INVALIDARG;
    }
    if string1 == 0 {
        return WindowsDuplicateString(string2, new_string);
    }
    if string2 == 0 {
        return WindowsDuplicateString(string1, new_string);
    }
    let hdr1 = read_hstring_header(string1);
    let hdr2 = read_hstring_header(string2);
    if hdr1.length == 0 && hdr2.length == 0 {
        std::ptr::write_unaligned(new_string, 0);
        return S_OK;
    }
    let Some(total_len) = hdr1.length.checked_add(hdr2.length) else {
        return E_OUTOFMEMORY;
    };
    let Some((priv_ptr, buf)) = alloc_hstring(total_len, 0) else {
        return E_OUTOFMEMORY;
    };
    if hdr1.length > 0 && !hdr1.str_ptr.is_null() {
        std::ptr::copy_nonoverlapping(
            hdr1.str_ptr as *const u8,
            buf as *mut u8,
            hdr1.length as usize * 2,
        );
    }
    if hdr2.length > 0 && !hdr2.str_ptr.is_null() {
        std::ptr::copy_nonoverlapping(
            hdr2.str_ptr as *const u8,
            buf.add(hdr1.length as usize) as *mut u8,
            hdr2.length as usize * 2,
        );
    }
    std::ptr::write_unaligned(buf.add(total_len as usize), 0u16);
    std::ptr::write_unaligned(new_string, priv_ptr as usize);
    S_OK
}

pub unsafe extern "win64" fn WindowsSubstring(
    string: usize,
    start_index: u32,
    new_string: *mut usize,
) -> HRESULT {
    if new_string.is_null() {
        return E_INVALIDARG;
    }
    let len = WindowsGetStringLen(string);
    if start_index > len {
        return E_BOUNDS;
    }
    if start_index == len {
        std::ptr::write_unaligned(new_string, 0);
        return S_OK;
    }
    let hdr = read_hstring_header(string);
    WindowsCreateString(hdr.str_ptr.add(start_index as usize), len - start_index, new_string)
}

pub unsafe extern "win64" fn WindowsSubstringWithSpecifiedLength(
    string: usize,
    start_index: u32,
    length: u32,
    new_string: *mut usize,
) -> HRESULT {
    if new_string.is_null() {
        return E_INVALIDARG;
    }
    let total = WindowsGetStringLen(string);
    let Some(end) = start_index.checked_add(length) else {
        return E_BOUNDS;
    };
    if end > total {
        return E_BOUNDS;
    }
    if length == 0 {
        std::ptr::write_unaligned(new_string, 0);
        return S_OK;
    }
    let hdr = read_hstring_header(string);
    WindowsCreateString(hdr.str_ptr.add(start_index as usize), length, new_string)
}

pub unsafe extern "win64" fn WindowsTrimStringStart(
    string: usize,
    trim_string: usize,
    new_string: *mut usize,
) -> HRESULT {
    if new_string.is_null() || trim_string == 0 {
        return E_INVALIDARG;
    }
    let trim_units = read_hstring_units(trim_string);
    if trim_units.is_empty() {
        return E_INVALIDARG;
    }
    if string == 0 {
        std::ptr::write_unaligned(new_string, 0);
        return S_OK;
    }
    let hdr = read_hstring_header(string);
    let mut start = 0usize;
    let total = hdr.length as usize;
    while start < total {
        let ch = std::ptr::read_unaligned(hdr.str_ptr.add(start));
        if !trim_units.contains(&ch) {
            break;
        }
        start += 1;
    }
    if start > 0 {
        WindowsCreateString(hdr.str_ptr.add(start), (total - start) as u32, new_string)
    } else {
        WindowsDuplicateString(string, new_string)
    }
}

pub unsafe extern "win64" fn WindowsTrimStringEnd(
    string: usize,
    trim_string: usize,
    new_string: *mut usize,
) -> HRESULT {
    if new_string.is_null() || trim_string == 0 {
        return E_INVALIDARG;
    }
    let trim_units = read_hstring_units(trim_string);
    if trim_units.is_empty() {
        return E_INVALIDARG;
    }
    if string == 0 {
        std::ptr::write_unaligned(new_string, 0);
        return S_OK;
    }
    let hdr = read_hstring_header(string);
    let total = hdr.length as usize;
    let mut end = total;
    while end > 0 {
        let ch = std::ptr::read_unaligned(hdr.str_ptr.add(end - 1));
        if !trim_units.contains(&ch) {
            break;
        }
        end -= 1;
    }
    if end < total {
        WindowsCreateString(hdr.str_ptr, end as u32, new_string)
    } else {
        WindowsDuplicateString(string, new_string)
    }
}

pub unsafe extern "win64" fn WindowsReplaceString(
    string: usize,
    string_replaced: usize,
    string_replace_with: usize,
    new_string: *mut usize,
) -> HRESULT {
    if new_string.is_null() {
        return E_INVALIDARG;
    }
    let needle = read_hstring_units(string_replaced);
    if needle.is_empty() {
        return E_INVALIDARG;
    }
    let haystack = read_hstring_units(string);
    if haystack.is_empty() {
        std::ptr::write_unaligned(new_string, 0);
        return S_OK;
    }
    let replacement = read_hstring_units(string_replace_with);
    let mut result = Vec::with_capacity(haystack.len());
    let mut i = 0usize;
    while i < haystack.len() {
        if i + needle.len() <= haystack.len() && haystack[i..i + needle.len()] == needle[..] {
            result.extend_from_slice(&replacement);
            i += needle.len();
        } else {
            result.push(haystack[i]);
            i += 1;
        }
    }
    WindowsCreateString(result.as_ptr(), result.len() as u32, new_string)
}

pub unsafe extern "win64" fn WindowsPreallocateStringBuffer(
    length: u32,
    mutable_buffer: *mut *mut u16,
    buffer_handle: *mut usize,
) -> HRESULT {
    if mutable_buffer.is_null() || buffer_handle.is_null() {
        return E_POINTER;
    }
    if length == 0 {
        std::ptr::write_unaligned(mutable_buffer, &EMPTY_WIDE as *const u16 as *mut u16);
        std::ptr::write_unaligned(buffer_handle, 0);
        return S_OK;
    }
    let Some((_priv_ptr, buf)) = alloc_hstring(length, HSTRING_PREALLOC_FLAG) else {
        std::ptr::write_unaligned(mutable_buffer, std::ptr::null_mut());
        std::ptr::write_unaligned(buffer_handle, 0);
        return E_OUTOFMEMORY;
    };
    std::ptr::write_unaligned(mutable_buffer, buf);
    std::ptr::write_unaligned(buffer_handle, buf as usize);
    S_OK
}

pub unsafe extern "win64" fn WindowsPromoteStringBuffer(
    buffer_handle: usize,
    string: *mut usize,
) -> HRESULT {
    if string.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(string, 0);
    if buffer_handle == 0 {
        return S_OK;
    }
    if buffer_handle < HSTRING_BUF_OFFSET {
        return E_INVALIDARG;
    }
    let raw = (buffer_handle as *mut u8).sub(HSTRING_BUF_OFFSET);
    if (raw as usize) % std::mem::align_of::<HstringPrivate>() != 0 {
        return E_INVALIDARG;
    }
    let priv_ptr = raw as *mut HstringPrivate;
    let hdr = std::ptr::read_unaligned(std::ptr::addr_of!((*priv_ptr).header));
    if hdr.padding1 != HSTRING_MAGIC
        || (hdr.flags & HSTRING_REFERENCE_FLAG) != 0
        || (hdr.flags & HSTRING_PREALLOC_FLAG) == 0
        || hdr.str_ptr != buffer_handle as *const u16
        || (*priv_ptr).refcount.load(Ordering::Acquire) != 1
    {
        return E_INVALIDARG;
    }
    let buf = buffer_handle as *const u16;
    if std::ptr::read_unaligned(buf.add(hdr.length as usize)) != 0 {
        return E_INVALIDARG;
    }
    (*priv_ptr).header.flags = 0;
    std::ptr::write_unaligned(string, priv_ptr as usize);
    S_OK
}

pub unsafe extern "win64" fn WindowsDeleteStringBuffer(buffer_handle: usize) -> HRESULT {
    if buffer_handle == 0 {
        return S_OK;
    }
    if buffer_handle < HSTRING_BUF_OFFSET {
        return E_INVALIDARG;
    }
    let raw = (buffer_handle as *mut u8).sub(HSTRING_BUF_OFFSET);
    if (raw as usize) % std::mem::align_of::<HstringPrivate>() != 0 {
        return E_INVALIDARG;
    }
    let priv_ptr = raw as *mut HstringPrivate;
    let hdr = std::ptr::read_unaligned(std::ptr::addr_of!((*priv_ptr).header));
    if hdr.padding1 != HSTRING_MAGIC
        || (hdr.flags & HSTRING_REFERENCE_FLAG) != 0
        || (hdr.flags & HSTRING_PREALLOC_FLAG) == 0
        || hdr.str_ptr != buffer_handle as *const u16
    {
        return E_INVALIDARG;
    }
    WindowsDeleteString(raw as usize)
}

unsafe fn inspect_hstring_common(
    target_hstring: u64,
    machine: u16,
    callback: usize,
    context: *mut c_void,
    length: *mut u32,
    target_string_address: *mut u64,
    is_64bit_out: bool,
) -> HRESULT {
    if length.is_null() || target_string_address.is_null() {
        return E_POINTER;
    }
    if callback == 0 {
        return E_INVALIDARG;
    }
    let hdr_size: u32 = match machine {
        IMAGE_FILE_MACHINE_AMD64 | IMAGE_FILE_MACHINE_ARM64 => 24,
        IMAGE_FILE_MACHINE_I386 | IMAGE_FILE_MACHINE_ARMNT => 20,
        _ => return E_INVALIDARG,
    };
    if target_hstring == 0 {
        std::ptr::write_unaligned(length, 0);
        if is_64bit_out {
            std::ptr::write_unaligned(target_string_address, 0u64);
        } else {
            std::ptr::write_unaligned(target_string_address as *mut usize, 0usize);
        }
        return S_OK;
    }
    let mut buf = [0u8; 24];
    let hr = crate::call_guest8(
        callback,
        context as u64,
        target_hstring,
        hdr_size as u64,
        buf.as_mut_ptr() as u64,
        0,
        0,
        0,
        0,
    ) as HRESULT;
    if hr < 0 {
        return hr;
    }
    let str_len = u32::from_le_bytes([buf[4], buf[5], buf[6], buf[7]]);
    let str_addr: u64 = if hdr_size == 24 {
        u64::from_le_bytes([
            buf[16], buf[17], buf[18], buf[19], buf[20], buf[21], buf[22], buf[23],
        ])
    } else {
        u32::from_le_bytes([buf[16], buf[17], buf[18], buf[19]]) as u64
    };
    std::ptr::write_unaligned(length, str_len);
    if is_64bit_out {
        std::ptr::write_unaligned(target_string_address, str_addr);
    } else {
        std::ptr::write_unaligned(target_string_address as *mut usize, str_addr as usize);
    }
    S_OK
}

pub unsafe extern "win64" fn WindowsInspectString(
    target_hstring: usize,
    machine: u16,
    callback: *const c_void,
    context: *mut c_void,
    length: *mut u32,
    target_string_address: *mut usize,
) -> HRESULT {
    inspect_hstring_common(
        target_hstring as u64,
        machine,
        callback as usize,
        context,
        length,
        target_string_address as *mut u64,
        false,
    )
}

pub unsafe extern "win64" fn WindowsInspectString2(
    target_hstring: u64,
    machine: u16,
    callback: *const c_void,
    context: *mut c_void,
    length: *mut u32,
    target_string_address: *mut u64,
) -> HRESULT {
    inspect_hstring_common(
        target_hstring,
        machine,
        callback as usize,
        context,
        length,
        target_string_address,
        true,
    )
}

// ---------------------------------------------------------------------------
// Apartment, MTA Usage, and Context Token tracking
// ---------------------------------------------------------------------------

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AptModel {
    Sta { is_main: bool },
    Mta,
}

#[derive(Clone, Copy, Default)]
struct ThreadAptState {
    refs: u32,
    model: Option<AptModel>,
    apt_id: u64,
    context_token: usize,
}

thread_local! {
    static THREAD_APT: Cell<ThreadAptState> = const {
        Cell::new(ThreadAptState {
            refs: 0,
            model: None,
            apt_id: 0,
            context_token: 0,
        })
    };
}

static MAIN_STA_CLAIMED: AtomicU32 = AtomicU32::new(0);
static ACTIVE_MTA_THREADS: AtomicU32 = AtomicU32::new(0);
static MTA_USAGE_COOKIES: LazyLock<Mutex<HashSet<usize>>> =
    LazyLock::new(|| Mutex::new(HashSet::new()));
static NEXT_COOKIE_ID: AtomicUsize = AtomicUsize::new(0x1000);
static NEXT_APT_ID: AtomicU64 = AtomicU64::new(1);
static MTA_APT_ID: LazyLock<u64> = LazyLock::new(|| NEXT_APT_ID.fetch_add(1, Ordering::Relaxed));

// COM apartment context object returned by CoGetContextToken.
// Dual-vtable layout matching Wine `dlls/combase/combase.c` (`struct thread_context`):
//   - Primary subobject (`vtbl_obj_context`): IObjContext / IContext (14 slots: 0..=2 IUnknown,
//     3 SetProperty, 4 RemoveProperty, 5 GetProperty, 6 EnumContextProps, 7..=13 Reserved1..7)
//   - Secondary subobject (`vtbl_callback`): IContextCallback (4 slots: 0..=2 IUnknown,
//     3 ContextCallback)
#[repr(C)]
struct ContextObj {
    vtbl_obj_context: *const usize,
    vtbl_callback: *const usize,
}

static OBJ_CONTEXT_VTBL: OnceLock<[usize; 14]> = OnceLock::new();
static CONTEXT_CALLBACK_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

unsafe fn context_from_callback(p: *mut c_void) -> *mut ContextObj {
    let off = std::mem::offset_of!(ContextObj, vtbl_callback);
    (p as *mut u8).sub(off) as *mut ContextObj
}

unsafe extern "win64" fn obj_context_qi(
    this: *mut ContextObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown
        || iid == IID_IObjContext
        || iid == IID_IContext
        || iid == IID_IAgileObject
    {
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_IContextCallback {
        std::ptr::write_unaligned(
            ppv,
            std::ptr::addr_of_mut!((*this).vtbl_callback) as *mut c_void,
        );
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn context_add_ref(_this: *mut c_void) -> u32 {
    2
}

unsafe extern "win64" fn context_release(_this: *mut c_void) -> u32 {
    1
}

unsafe extern "win64" fn obj_context_set_property(
    _this: *mut ContextObj,
    _rpolicy_id: *const Guid,
    _flags: u32,
    _p_unk: *mut c_void,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn obj_context_remove_property(
    _this: *mut ContextObj,
    _rpolicy_id: *const Guid,
) -> HRESULT {
    E_NOTIMPL
}

unsafe extern "win64" fn obj_context_get_property(
    _this: *mut ContextObj,
    _rguid: *const Guid,
    p_flags: *mut u32,
    pp_unk: *mut *mut c_void,
) -> HRESULT {
    if !p_flags.is_null() {
        std::ptr::write_unaligned(p_flags, 0);
    }
    write_null_out(pp_unk);
    E_NOTIMPL
}

unsafe extern "win64" fn obj_context_enum_props(
    _this: *mut ContextObj,
    pp_enum: *mut *mut c_void,
) -> HRESULT {
    write_null_out(pp_enum);
    E_NOTIMPL
}

unsafe extern "win64" fn obj_context_reserved(_this: *mut ContextObj) {}

unsafe extern "win64" fn cb_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    obj_context_qi(context_from_callback(this), riid, ppv)
}

unsafe extern "win64" fn context_callback(
    _this: *mut c_void,
    pfn_callback: *const c_void,
    p_param: *mut c_void,
    _riid: *const Guid,
    _i_method: i32,
    _p_unk: *mut c_void,
) -> HRESULT {
    if pfn_callback.is_null() {
        return E_INVALIDARG;
    }
    crate::call_guest8(pfn_callback as usize, p_param as u64, 0, 0, 0, 0, 0, 0, 0) as HRESULT
}

fn obj_context_vtbl() -> *const usize {
    register_vtable_once(&OBJ_CONTEXT_VTBL, || {
        let rsv = obj_context_reserved as *const () as usize;
        [
            obj_context_qi as *const () as usize,
            context_add_ref as *const () as usize,
            context_release as *const () as usize,
            obj_context_set_property as *const () as usize,
            obj_context_remove_property as *const () as usize,
            obj_context_get_property as *const () as usize,
            obj_context_enum_props as *const () as usize,
            rsv,
            rsv,
            rsv,
            rsv,
            rsv,
            rsv,
            rsv,
        ]
    })
}

fn context_callback_vtbl() -> *const usize {
    register_vtable_once(&CONTEXT_CALLBACK_VTBL, || {
        [
            cb_qi as *const () as usize,
            context_add_ref as *const () as usize,
            context_release as *const () as usize,
            context_callback as *const () as usize,
        ]
    })
}

fn new_context_obj() -> usize {
    Box::into_raw(Box::new(ContextObj {
        vtbl_obj_context: obj_context_vtbl(),
        vtbl_callback: context_callback_vtbl(),
    })) as usize
}

static MTA_CONTEXT_TOKEN: LazyLock<usize> = LazyLock::new(new_context_obj);

fn has_implicit_mta() -> bool {
    if ACTIVE_MTA_THREADS.load(Ordering::Acquire) > 0 {
        return true;
    }
    !MTA_USAGE_COOKIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .is_empty()
}

fn track_apt_init(want_sta: bool) -> HRESULT {
    THREAD_APT.with(|cell| {
        let mut st = cell.get();
        if st.refs == 0 {
            let model = if want_sta {
                let is_main = MAIN_STA_CLAIMED
                    .compare_exchange(0, 1, Ordering::AcqRel, Ordering::Acquire)
                    .is_ok();
                AptModel::Sta { is_main }
            } else {
                ACTIVE_MTA_THREADS.fetch_add(1, Ordering::AcqRel);
                AptModel::Mta
            };
            st.refs = 1;
            st.model = Some(model);
            st.apt_id = match model {
                AptModel::Mta => *MTA_APT_ID,
                AptModel::Sta { .. } => NEXT_APT_ID.fetch_add(1, Ordering::Relaxed),
            };
            if matches!(model, AptModel::Sta { .. }) && st.context_token == 0 {
                st.context_token = new_context_obj();
            }
            cell.set(st);
            S_OK
        } else {
            let cur_is_sta = matches!(st.model, Some(AptModel::Sta { .. }));
            if cur_is_sta == want_sta {
                st.refs = st.refs.saturating_add(1);
                cell.set(st);
                S_FALSE
            } else {
                RPC_E_CHANGED_MODE
            }
        }
    })
}

fn track_apt_uninit() {
    THREAD_APT.with(|cell| {
        let mut st = cell.get();
        if st.refs == 0 {
            return;
        }
        st.refs -= 1;
        if st.refs == 0 {
            match st.model.take() {
                Some(AptModel::Sta { is_main }) => {
                    if is_main {
                        MAIN_STA_CLAIMED.store(0, Ordering::Release);
                    }
                }
                Some(AptModel::Mta) => {
                    ACTIVE_MTA_THREADS.fetch_sub(1, Ordering::AcqRel);
                }
                None => {}
            }
            st.apt_id = 0;
        }
        cell.set(st);
    });
}

pub unsafe extern "win64" fn CoIncrementMTAUsage(cookie: *mut *mut c_void) -> HRESULT {
    if cookie.is_null() {
        return E_INVALIDARG;
    }
    let id = NEXT_COOKIE_ID.fetch_add(8, Ordering::Relaxed);
    MTA_USAGE_COOKIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id);
    std::ptr::write_unaligned(cookie, id as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn CoDecrementMTAUsage(cookie: *mut c_void) -> HRESULT {
    if cookie.is_null() {
        return E_INVALIDARG;
    }
    let removed = MTA_USAGE_COOKIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(cookie as usize));
    if removed { S_OK } else { E_INVALIDARG }
}

pub unsafe extern "win64" fn CoGetApartmentType(
    apt_type: *mut i32,
    qualifier: *mut i32,
) -> HRESULT {
    if apt_type.is_null() || qualifier.is_null() {
        return E_INVALIDARG;
    }
    let model = THREAD_APT.with(|c| c.get().model);
    match model {
        Some(AptModel::Mta) => {
            std::ptr::write_unaligned(apt_type, APTTYPE_MTA);
            std::ptr::write_unaligned(qualifier, APTTYPEQUALIFIER_NONE);
            S_OK
        }
        Some(AptModel::Sta { is_main: true }) => {
            std::ptr::write_unaligned(apt_type, APTTYPE_MAINSTA);
            std::ptr::write_unaligned(qualifier, APTTYPEQUALIFIER_NONE);
            S_OK
        }
        Some(AptModel::Sta { is_main: false }) => {
            std::ptr::write_unaligned(apt_type, APTTYPE_STA);
            std::ptr::write_unaligned(qualifier, APTTYPEQUALIFIER_NONE);
            S_OK
        }
        None => {
            if has_implicit_mta() {
                std::ptr::write_unaligned(apt_type, APTTYPE_MTA);
                std::ptr::write_unaligned(qualifier, APTTYPEQUALIFIER_IMPLICIT_MTA);
                S_OK
            } else {
                std::ptr::write_unaligned(apt_type, APTTYPE_CURRENT);
                std::ptr::write_unaligned(qualifier, APTTYPEQUALIFIER_NONE);
                CO_E_NOTINITIALIZED
            }
        }
    }
}

pub unsafe extern "win64" fn CoGetContextToken(token: *mut usize) -> HRESULT {
    if token.is_null() {
        return E_POINTER;
    }
    let st = THREAD_APT.with(|c| c.get());
    if let Some(model) = st.model {
        let tok = match model {
            AptModel::Mta => *MTA_CONTEXT_TOKEN,
            AptModel::Sta { .. } => st.context_token,
        };
        std::ptr::write_unaligned(token, tok);
        S_OK
    } else if has_implicit_mta() {
        std::ptr::write_unaligned(token, *MTA_CONTEXT_TOKEN);
        S_OK
    } else {
        CO_E_NOTINITIALIZED
    }
}

pub unsafe extern "win64" fn RoGetApartmentIdentifier(identifier: *mut u64) -> HRESULT {
    if identifier.is_null() {
        return E_INVALIDARG;
    }
    let st = THREAD_APT.with(|c| c.get());
    let id = if st.apt_id != 0 {
        st.apt_id
    } else if has_implicit_mta() {
        *MTA_APT_ID
    } else {
        return CO_E_NOTINITIALIZED;
    };
    std::ptr::write_unaligned(identifier, id);
    S_OK
}

// ---------------------------------------------------------------------------
// WinRT Activation (`RoInitialize`, `RoUninitialize`, `RoGetActivationFactory`, ...)
// ---------------------------------------------------------------------------

struct RegisteredWinRtFactory {
    callback: usize,
}

static RO_REGISTERED_FACTORIES: LazyLock<Mutex<HashMap<usize, Vec<(String, RegisteredWinRtFactory)>>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));
static NEXT_RO_COOKIE: AtomicUsize = AtomicUsize::new(0x2000);

pub unsafe extern "win64" fn RoInitialize(init_type: u32) -> HRESULT {
    match init_type {
        0 => CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED),
        1 => CoInitializeEx(std::ptr::null_mut(), 0),
        _ => E_INVALIDARG,
    }
}

pub unsafe extern "win64" fn RoUninitialize() {
    CoUninitialize();
}

pub unsafe extern "win64" fn RoRegisterActivationFactories(
    activatable_class_ids: *const usize,
    activation_factory_callbacks: *const usize,
    count: u32,
    cookie: *mut usize,
) -> HRESULT {
    if cookie.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(cookie, 0);
    if count == 0 || activatable_class_ids.is_null() || activation_factory_callbacks.is_null() {
        return E_INVALIDARG;
    }
    let mut entries = Vec::with_capacity(count as usize);
    for i in 0..count as usize {
        let hstr = std::ptr::read_unaligned(activatable_class_ids.add(i));
        let cb = std::ptr::read_unaligned(activation_factory_callbacks.add(i));
        let name = hstring_to_rust(hstr);
        if name.is_empty() || cb == 0 {
            return E_INVALIDARG;
        }
        entries.push((name, RegisteredWinRtFactory { callback: cb }));
    }
    let id = NEXT_RO_COOKIE.fetch_add(8, Ordering::Relaxed);
    RO_REGISTERED_FACTORIES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(id, entries);
    std::ptr::write_unaligned(cookie, id);
    S_OK
}

pub unsafe extern "win64" fn RoRevokeActivationFactories(cookie: usize) {
    if cookie != 0 {
        RO_REGISTERED_FACTORIES
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(&cookie);
    }
}

pub unsafe extern "win64" fn RoGetActivationFactory(
    activatable_class_id: usize,
    iid: *const u8,
    factory: *mut *mut c_void,
) -> HRESULT {
    if factory.is_null() {
        return E_POINTER;
    }
    write_null_out(factory);
    if iid.is_null() {
        return E_INVALIDARG;
    }
    let class_name = hstring_to_rust(activatable_class_id);
    if class_name.is_empty() {
        return REGDB_E_CLASSNOTREG;
    }

    // 1. Check callbacks registered via RoRegisterActivationFactories (invoke outside lock).
    let cb_opt = {
        let map = RO_REGISTERED_FACTORIES
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        map.values().flatten().find_map(|(name, reg)| {
            if name == &class_name {
                Some(reg.callback)
            } else {
                None
            }
        })
    };
    if let Some(cb) = cb_opt {
        let mut act_factory: *mut c_void = std::ptr::null_mut();
        let hr = crate::call_guest8(
            cb,
            activatable_class_id as u64,
            (&mut act_factory as *mut *mut c_void) as u64,
            0,
            0,
            0,
            0,
            0,
            0,
        ) as HRESULT;
        if hr < 0 || act_factory.is_null() {
            return if hr < 0 { hr } else { E_FAIL };
        }
        let qhr = com_call_qi(act_factory, iid as *const Guid, factory);
        com_call_release(act_factory);
        return qhr;
    }

    // 2. Check built-in WinRT classes exposed by `wintypes`.
    if let Some(hr) = crate::misc::wintypes::try_get_activation_factory(
        &class_name,
        iid as *const Guid,
        factory,
    ) {
        return hr;
    }

    // 3. Delegate to `ole32::RoGetActivationFactory` (which owns `WINRT_FACTORIES`,
    //    `Windows.Foundation.PropertyValue`, `Windows.Foundation.Uri`), converting the
    //    `combase` HSTRING to a temporary `ole32` HSTRING.
    let units: Vec<u16> = class_name.encode_utf16().collect();
    let mut ole_hstr: usize = 0;
    let chr = ole32::WindowsCreateString(units.as_ptr(), units.len() as u32, &mut ole_hstr);
    if chr < 0 {
        return chr;
    }
    let hr = ole32::RoGetActivationFactory(ole_hstr, iid, factory);
    let _ = ole32::WindowsDeleteString(ole_hstr);
    hr
}

pub unsafe extern "win64" fn RoActivateInstance(
    activatable_class_id: usize,
    instance: *mut *mut c_void,
) -> HRESULT {
    if instance.is_null() {
        return E_POINTER;
    }
    write_null_out(instance);
    let mut factory: *mut c_void = std::ptr::null_mut();
    let act_iid = IID_IActivationFactory.to_bytes();
    let hr = RoGetActivationFactory(activatable_class_id, act_iid.as_ptr(), &mut factory);
    if hr < 0 || factory.is_null() {
        return if hr < 0 { hr } else { REGDB_E_CLASSNOTREG };
    }
    let vtbl = std::ptr::read_unaligned(factory as *const *const usize);
    let activate_fn = if vtbl.is_null() {
        0
    } else {
        std::ptr::read_unaligned(vtbl.add(6))
    };
    let ahr = if activate_fn == 0 {
        E_NOTIMPL
    } else {
        crate::call_guest8(activate_fn, factory as u64, instance as u64, 0, 0, 0, 0, 0, 0)
            as HRESULT
    };
    com_call_release(factory);
    ahr
}

// ---------------------------------------------------------------------------
// WinRT Error Reporting & IRestrictedErrorInfo
// ---------------------------------------------------------------------------

static RO_ERROR_FLAGS: AtomicU32 = AtomicU32::new(RO_ERROR_REPORTING_USESETERRORINFO);

struct ThreadRestrictedErrorInfo(Cell<*mut c_void>);

impl Drop for ThreadRestrictedErrorInfo {
    fn drop(&mut self) {
        let p = self.0.replace(std::ptr::null_mut());
        if !p.is_null() {
            unsafe {
                com_call_release(p);
            }
        }
    }
}

thread_local! {
    static THREAD_RESTRICTED_ERROR_INFO: ThreadRestrictedErrorInfo =
        const { ThreadRestrictedErrorInfo(Cell::new(std::ptr::null_mut())) };
}

struct RestrictedErrorData {
    error: HRESULT,
    description: Vec<u16>,
    restricted_description: Vec<u16>,
    capability_sid: Vec<u16>,
    reference: Vec<u16>,
    lang_exception: *mut c_void,
}

impl Drop for RestrictedErrorData {
    fn drop(&mut self) {
        if !self.lang_exception.is_null() {
            unsafe {
                com_call_release(self.lang_exception);
            }
            self.lang_exception = std::ptr::null_mut();
        }
    }
}

#[repr(C)]
struct RestrictedErrorObj {
    vtbl_rei: *const usize,
    vtbl_lei: *const usize,
    refs: AtomicU32,
    data: RestrictedErrorData,
}

static REI_VTBL: OnceLock<[usize; 5]> = OnceLock::new();
static LEI_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

unsafe fn alloc_bstr_from_u16(units: &[u16]) -> *mut u16 {
    if units.is_empty() {
        return std::ptr::null_mut();
    }
    oleaut32::SysAllocStringLen(units.as_ptr(), units.len() as u32)
}

unsafe extern "win64" fn rei_qi(
    this: *mut RestrictedErrorObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IRestrictedErrorInfo || iid == IID_IAgileObject {
        rei_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_ILanguageExceptionErrorInfo {
        rei_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_lei) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn rei_add_ref(this: *mut RestrictedErrorObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn rei_release(this: *mut RestrictedErrorObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn rei_get_error_details(
    this: *mut RestrictedErrorObj,
    description: *mut *mut u16,
    error: *mut HRESULT,
    restricted_description: *mut *mut u16,
    capability_sid: *mut *mut u16,
) -> HRESULT {
    if description.is_null()
        || error.is_null()
        || restricted_description.is_null()
        || capability_sid.is_null()
    {
        return E_POINTER;
    }
    let data = &(*this).data;
    std::ptr::write_unaligned(description, alloc_bstr_from_u16(&data.description));
    std::ptr::write_unaligned(error, data.error);
    std::ptr::write_unaligned(
        restricted_description,
        alloc_bstr_from_u16(&data.restricted_description),
    );
    std::ptr::write_unaligned(capability_sid, alloc_bstr_from_u16(&data.capability_sid));
    S_OK
}

unsafe extern "win64" fn rei_get_reference(
    this: *mut RestrictedErrorObj,
    reference: *mut *mut u16,
) -> HRESULT {
    if reference.is_null() {
        return E_POINTER;
    }
    let data = &(*this).data;
    std::ptr::write_unaligned(reference, alloc_bstr_from_u16(&data.reference));
    S_OK
}

unsafe fn rei_from_lei(lei: *mut c_void) -> *mut RestrictedErrorObj {
    let offset = std::mem::offset_of!(RestrictedErrorObj, vtbl_lei);
    (lei as *mut u8).sub(offset) as *mut RestrictedErrorObj
}

unsafe extern "win64" fn lei_qi(
    this: *mut c_void,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    rei_qi(rei_from_lei(this), riid, ppv)
}

unsafe extern "win64" fn lei_add_ref(this: *mut c_void) -> u32 {
    rei_add_ref(rei_from_lei(this))
}

unsafe extern "win64" fn lei_release(this: *mut c_void) -> u32 {
    rei_release(rei_from_lei(this))
}

unsafe extern "win64" fn lei_get_language_exception(
    this: *mut c_void,
    language_exception: *mut *mut c_void,
) -> HRESULT {
    if language_exception.is_null() {
        return E_POINTER;
    }
    let obj = rei_from_lei(this);
    let ex = (*obj).data.lang_exception;
    if !ex.is_null() {
        com_call_add_ref(ex);
    }
    std::ptr::write_unaligned(language_exception, ex);
    S_OK
}

fn rei_vtbl() -> *const usize {
    register_vtable_once(&REI_VTBL, || {
        [
            rei_qi as *const () as usize,
            rei_add_ref as *const () as usize,
            rei_release as *const () as usize,
            rei_get_error_details as *const () as usize,
            rei_get_reference as *const () as usize,
        ]
    })
}

fn lei_vtbl() -> *const usize {
    register_vtable_once(&LEI_VTBL, || {
        [
            lei_qi as *const () as usize,
            lei_add_ref as *const () as usize,
            lei_release as *const () as usize,
            lei_get_language_exception as *const () as usize,
        ]
    })
}

unsafe fn create_restricted_error_info(
    error: HRESULT,
    message: Vec<u16>,
    language_exception: *mut c_void,
) -> *mut c_void {
    if !language_exception.is_null() {
        com_call_add_ref(language_exception);
    }
    let desc = if message.is_empty() {
        strings::to_wide(&format!("Error 0x{:08X}", error as u32))
    } else {
        message.clone()
    };
    let obj = Box::into_raw(Box::new(RestrictedErrorObj {
        vtbl_rei: rei_vtbl(),
        vtbl_lei: lei_vtbl(),
        refs: AtomicU32::new(1),
        data: RestrictedErrorData {
            error,
            description: desc,
            restricted_description: message,
            capability_sid: Vec::new(),
            reference: Vec::new(),
            lang_exception: language_exception,
        },
    }));
    obj as *mut c_void
}

unsafe fn originate_error_inner(
    error: HRESULT,
    message: Vec<u16>,
    language_exception: *mut c_void,
) -> BOOL {
    if error >= 0 {
        return FALSE;
    }
    let flags = RO_ERROR_FLAGS.load(Ordering::Acquire);
    if (flags & RO_ERROR_REPORTING_SUPPRESSSETERRORINFO) == 0 {
        let info = create_restricted_error_info(error, message, language_exception);
        let _ = SetRestrictedErrorInfo(info);
        com_call_release(info);
    }
    TRUE
}

pub unsafe extern "win64" fn RoOriginateError(error: HRESULT, message: usize) -> BOOL {
    let units = read_hstring_units(message);
    originate_error_inner(error, units, std::ptr::null_mut())
}

pub unsafe extern "win64" fn RoOriginateErrorW(
    error: HRESULT,
    cch_max: u32,
    message: LPCWSTR,
) -> BOOL {
    if error >= 0 {
        return FALSE;
    }
    let mut units = Vec::new();
    if !message.is_null() {
        let limit = if cch_max == 0 { 512 } else { (cch_max as usize).min(512) };
        for i in 0..limit {
            let ch = std::ptr::read_unaligned(message.add(i));
            if ch == 0 {
                break;
            }
            units.push(ch);
        }
    }
    originate_error_inner(error, units, std::ptr::null_mut())
}

pub unsafe extern "win64" fn RoOriginateLanguageException(
    error: HRESULT,
    message: usize,
    language_exception: *mut c_void,
) -> BOOL {
    let units = read_hstring_units(message);
    originate_error_inner(error, units, language_exception)
}

pub unsafe extern "win64" fn RoTransformError(
    old_error: HRESULT,
    new_error: HRESULT,
    message: usize,
) -> BOOL {
    if old_error == new_error || (old_error >= 0 && new_error >= 0) {
        return FALSE;
    }
    let units = read_hstring_units(message);
    originate_error_inner(new_error, units, std::ptr::null_mut())
}

pub unsafe extern "win64" fn RoTransformErrorW(
    old_error: HRESULT,
    new_error: HRESULT,
    cch_max: u32,
    message: LPCWSTR,
) -> BOOL {
    if old_error == new_error || (old_error >= 0 && new_error >= 0) {
        return FALSE;
    }
    RoOriginateErrorW(new_error, cch_max, message)
}

pub unsafe extern "win64" fn RoClearError() {
    let _ = SetRestrictedErrorInfo(std::ptr::null_mut());
}

pub unsafe extern "win64" fn RoGetErrorReportingFlags(pflags: *mut u32) -> HRESULT {
    if pflags.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(pflags, RO_ERROR_FLAGS.load(Ordering::Acquire));
    S_OK
}

pub unsafe extern "win64" fn RoSetErrorReportingFlags(flags: u32) -> HRESULT {
    if (flags & !RO_ERROR_REPORTING_VALID_MASK) != 0 {
        return E_INVALIDARG;
    }
    if (flags & RO_ERROR_REPORTING_SUPPRESSEXCEPTIONS) != 0
        && (flags & RO_ERROR_REPORTING_FORCEEXCEPTIONS) != 0
    {
        return E_INVALIDARG;
    }
    if (flags & RO_ERROR_REPORTING_USESETERRORINFO) != 0
        && (flags & RO_ERROR_REPORTING_SUPPRESSSETERRORINFO) != 0
    {
        return E_INVALIDARG;
    }
    RO_ERROR_FLAGS.store(flags, Ordering::Release);
    S_OK
}

pub unsafe extern "win64" fn RoReportUnhandledError(info: *mut c_void) -> HRESULT {
    if !info.is_null() {
        log::warn!(target: "com", "RoReportUnhandledError({info:p})");
    }
    S_OK
}

pub unsafe extern "win64" fn SetRestrictedErrorInfo(info: *mut c_void) -> HRESULT {
    let Ok(old) = THREAD_RESTRICTED_ERROR_INFO.try_with(|slot| {
        if !info.is_null() {
            com_call_add_ref(info);
        }
        slot.0.replace(info)
    }) else {
        return S_OK;
    };
    if !old.is_null() {
        com_call_release(old);
    }
    S_OK
}

pub unsafe extern "win64" fn GetRestrictedErrorInfo(info: *mut *mut c_void) -> HRESULT {
    if info.is_null() {
        return E_POINTER;
    }
    let cur = THREAD_RESTRICTED_ERROR_INFO
        .try_with(|slot| slot.0.replace(std::ptr::null_mut()))
        .unwrap_or(std::ptr::null_mut());
    std::ptr::write_unaligned(info, cur);
    if cur.is_null() { S_FALSE } else { S_OK }
}

// ---------------------------------------------------------------------------
// Standard COM IErrorInfo / ICreateErrorInfo / ISupportErrorInfo (errorinfo.c)
// ---------------------------------------------------------------------------

struct ErrorInfoData {
    guid: Guid,
    source: Vec<u16>,
    description: Vec<u16>,
    help_file: Vec<u16>,
    help_context: u32,
}

#[repr(C)]
struct ErrorInfoObj {
    vtbl_err: *const usize,
    vtbl_create: *const usize,
    vtbl_support: *const usize,
    refs: AtomicU32,
    data: Mutex<ErrorInfoData>,
}

static ERR_INFO_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
static CREATE_ERR_INFO_VTBL: OnceLock<[usize; 8]> = OnceLock::new();
static SUPPORT_ERR_INFO_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

unsafe extern "win64" fn errinfo_qi(
    this: *mut ErrorInfoObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    let Some(iid) = read_guid(riid) else {
        return E_POINTER;
    };
    if iid == IID_IUnknown || iid == IID_IErrorInfo {
        errinfo_add_ref(this);
        std::ptr::write_unaligned(ppv, this as *mut c_void);
        S_OK
    } else if iid == IID_ICreateErrorInfo {
        errinfo_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_create) as *mut c_void);
        S_OK
    } else if iid == IID_ISupportErrorInfo {
        errinfo_add_ref(this);
        std::ptr::write_unaligned(ppv, std::ptr::addr_of_mut!((*this).vtbl_support) as *mut c_void);
        S_OK
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn errinfo_add_ref(this: *mut ErrorInfoObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn errinfo_release(this: *mut ErrorInfoObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn errinfo_get_guid(this: *mut ErrorInfoObj, out: *mut Guid) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let g = (*this).data.lock().unwrap_or_else(|e| e.into_inner()).guid;
    std::ptr::write_unaligned(out, g);
    S_OK
}

unsafe extern "win64" fn errinfo_get_source(this: *mut ErrorInfoObj, out: *mut *mut u16) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let units = (*this).data.lock().unwrap_or_else(|e| e.into_inner()).source.clone();
    std::ptr::write_unaligned(out, alloc_bstr_from_u16(&units));
    S_OK
}

unsafe extern "win64" fn errinfo_get_description(
    this: *mut ErrorInfoObj,
    out: *mut *mut u16,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let units = (*this)
        .data
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .description
        .clone();
    std::ptr::write_unaligned(out, alloc_bstr_from_u16(&units));
    S_OK
}

unsafe extern "win64" fn errinfo_get_help_file(
    this: *mut ErrorInfoObj,
    out: *mut *mut u16,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let units = (*this)
        .data
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .help_file
        .clone();
    std::ptr::write_unaligned(out, alloc_bstr_from_u16(&units));
    S_OK
}

unsafe extern "win64" fn errinfo_get_help_context(this: *mut ErrorInfoObj, out: *mut u32) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    let ctx = (*this).data.lock().unwrap_or_else(|e| e.into_inner()).help_context;
    std::ptr::write_unaligned(out, ctx);
    S_OK
}

unsafe fn errinfo_from_create(p: *mut c_void) -> *mut ErrorInfoObj {
    let off = std::mem::offset_of!(ErrorInfoObj, vtbl_create);
    (p as *mut u8).sub(off) as *mut ErrorInfoObj
}

unsafe fn errinfo_from_support(p: *mut c_void) -> *mut ErrorInfoObj {
    let off = std::mem::offset_of!(ErrorInfoObj, vtbl_support);
    (p as *mut u8).sub(off) as *mut ErrorInfoObj
}

unsafe extern "win64" fn cerrinfo_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    errinfo_qi(errinfo_from_create(p), riid, ppv)
}
unsafe extern "win64" fn cerrinfo_add_ref(p: *mut c_void) -> u32 {
    errinfo_add_ref(errinfo_from_create(p))
}
unsafe extern "win64" fn cerrinfo_release(p: *mut c_void) -> u32 {
    errinfo_release(errinfo_from_create(p))
}
unsafe extern "win64" fn cerrinfo_set_guid(p: *mut c_void, g: *const Guid) -> HRESULT {
    let Some(guid_val) = read_guid(g) else {
        return E_INVALIDARG;
    };
    let obj = errinfo_from_create(p);
    (*obj).data.lock().unwrap_or_else(|e| e.into_inner()).guid = guid_val;
    S_OK
}
unsafe extern "win64" fn cerrinfo_set_source(p: *mut c_void, s: LPCWSTR) -> HRESULT {
    let obj = errinfo_from_create(p);
    (*obj).data.lock().unwrap_or_else(|e| e.into_inner()).source = strings::wide_vec_unaligned(s);
    S_OK
}
unsafe extern "win64" fn cerrinfo_set_description(p: *mut c_void, s: LPCWSTR) -> HRESULT {
    let obj = errinfo_from_create(p);
    (*obj).data.lock().unwrap_or_else(|e| e.into_inner()).description = strings::wide_vec_unaligned(s);
    S_OK
}
unsafe extern "win64" fn cerrinfo_set_help_file(p: *mut c_void, s: LPCWSTR) -> HRESULT {
    let obj = errinfo_from_create(p);
    (*obj).data.lock().unwrap_or_else(|e| e.into_inner()).help_file = strings::wide_vec_unaligned(s);
    S_OK
}
unsafe extern "win64" fn cerrinfo_set_help_context(p: *mut c_void, ctx: u32) -> HRESULT {
    let obj = errinfo_from_create(p);
    (*obj).data.lock().unwrap_or_else(|e| e.into_inner()).help_context = ctx;
    S_OK
}

unsafe extern "win64" fn serrinfo_qi(p: *mut c_void, riid: *const Guid, ppv: *mut *mut c_void) -> HRESULT {
    errinfo_qi(errinfo_from_support(p), riid, ppv)
}
unsafe extern "win64" fn serrinfo_add_ref(p: *mut c_void) -> u32 {
    errinfo_add_ref(errinfo_from_support(p))
}
unsafe extern "win64" fn serrinfo_release(p: *mut c_void) -> u32 {
    errinfo_release(errinfo_from_support(p))
}
unsafe extern "win64" fn serrinfo_supports(p: *mut c_void, riid: *const Guid) -> HRESULT {
    let Some(iid) = read_guid(riid) else {
        return S_FALSE;
    };
    let obj = errinfo_from_support(p);
    let g = (*obj).data.lock().unwrap_or_else(|e| e.into_inner()).guid;
    if g == iid { S_OK } else { S_FALSE }
}

fn errinfo_vtbl() -> *const usize {
    register_vtable_once(&ERR_INFO_VTBL, || {
        [
            errinfo_qi as *const () as usize,
            errinfo_add_ref as *const () as usize,
            errinfo_release as *const () as usize,
            errinfo_get_guid as *const () as usize,
            errinfo_get_source as *const () as usize,
            errinfo_get_description as *const () as usize,
            errinfo_get_help_file as *const () as usize,
            errinfo_get_help_context as *const () as usize,
        ]
    })
}

fn create_errinfo_vtbl() -> *const usize {
    register_vtable_once(&CREATE_ERR_INFO_VTBL, || {
        [
            cerrinfo_qi as *const () as usize,
            cerrinfo_add_ref as *const () as usize,
            cerrinfo_release as *const () as usize,
            cerrinfo_set_guid as *const () as usize,
            cerrinfo_set_source as *const () as usize,
            cerrinfo_set_description as *const () as usize,
            cerrinfo_set_help_file as *const () as usize,
            cerrinfo_set_help_context as *const () as usize,
        ]
    })
}

fn support_errinfo_vtbl() -> *const usize {
    register_vtable_once(&SUPPORT_ERR_INFO_VTBL, || {
        [
            serrinfo_qi as *const () as usize,
            serrinfo_add_ref as *const () as usize,
            serrinfo_release as *const () as usize,
            serrinfo_supports as *const () as usize,
        ]
    })
}

pub unsafe extern "win64" fn CreateErrorInfo(pperrinfo: *mut *mut c_void) -> HRESULT {
    if pperrinfo.is_null() {
        return E_INVALIDARG;
    }
    let obj = Box::into_raw(Box::new(ErrorInfoObj {
        vtbl_err: errinfo_vtbl(),
        vtbl_create: create_errinfo_vtbl(),
        vtbl_support: support_errinfo_vtbl(),
        refs: AtomicU32::new(1),
        data: Mutex::new(ErrorInfoData {
            guid: Guid::ZERO,
            source: Vec::new(),
            description: Vec::new(),
            help_file: Vec::new(),
            help_context: 0,
        }),
    }));
    std::ptr::write_unaligned(pperrinfo, std::ptr::addr_of_mut!((*obj).vtbl_create) as *mut c_void);
    S_OK
}

pub unsafe extern "win64" fn CoCreateErrorInfo(pperrinfo: *mut *mut c_void) -> HRESULT {
    CreateErrorInfo(pperrinfo)
}

pub unsafe extern "win64" fn GetErrorInfo(dw_reserved: u32, pperrinfo: *mut *mut c_void) -> HRESULT {
    oleaut32::GetErrorInfo(dw_reserved, pperrinfo)
}

pub unsafe extern "win64" fn SetErrorInfo(dw_reserved: u32, perrinfo: *mut c_void) -> HRESULT {
    oleaut32::SetErrorInfo(dw_reserved, perrinfo)
}

pub unsafe extern "win64" fn CoGetErrorInfo(
    dw_reserved: u32,
    pperrinfo: *mut *mut c_void,
) -> HRESULT {
    oleaut32::GetErrorInfo(dw_reserved, pperrinfo)
}

pub unsafe extern "win64" fn CoSetErrorInfo(dw_reserved: u32, perrinfo: *mut c_void) -> HRESULT {
    oleaut32::SetErrorInfo(dw_reserved, perrinfo)
}

// ---------------------------------------------------------------------------
// IAgileReference (`RoGetAgileReference`)
// ---------------------------------------------------------------------------

struct AgileReferenceInner {
    obj: *mut c_void,
}

impl Drop for AgileReferenceInner {
    fn drop(&mut self) {
        if !self.obj.is_null() {
            unsafe {
                com_call_release(self.obj);
            }
            self.obj = std::ptr::null_mut();
        }
    }
}

static AGILE_REF_VTBL: OnceLock<[usize; 4]> = OnceLock::new();

unsafe extern "win64" fn agile_ref_qi(
    this: *mut ComObj<AgileReferenceInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    qi_from_table(
        this,
        riid,
        ppv,
        &[
            (IID_IAgileReference, this as *mut c_void),
            (IID_IAgileObject, this as *mut c_void),
        ],
    )
}

unsafe extern "win64" fn agile_ref_resolve(
    this: *mut ComObj<AgileReferenceInner>,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if ppv.is_null() {
        return E_POINTER;
    }
    write_null_out(ppv);
    if riid.is_null() || this.is_null() {
        return E_INVALIDARG;
    }
    let obj = ComObj::inner(this).obj;
    if obj.is_null() {
        return E_UNEXPECTED;
    }
    com_call_qi(obj, riid, ppv)
}

fn agile_ref_vtbl() -> *const usize {
    register_vtable_once(&AGILE_REF_VTBL, || {
        [
            agile_ref_qi as *const () as usize,
            com_add_ref::<AgileReferenceInner> as *const () as usize,
            com_release::<AgileReferenceInner> as *const () as usize,
            agile_ref_resolve as *const () as usize,
        ]
    })
}

unsafe fn object_has_interface(obj: *mut c_void, iid: &Guid) -> bool {
    let mut tmp: *mut c_void = std::ptr::null_mut();
    let hr = com_call_qi(obj, iid, &mut tmp);
    if hr >= 0 && !tmp.is_null() {
        com_call_release(tmp);
        true
    } else {
        false
    }
}

pub unsafe extern "win64" fn RoGetAgileReference(
    options: u32,
    riid: *const u8,
    p_unk: *mut c_void,
    pp_agile_reference: *mut *mut c_void,
) -> HRESULT {
    if pp_agile_reference.is_null() {
        return E_POINTER;
    }
    write_null_out(pp_agile_reference);
    if options != AGILEREFERENCE_DEFAULT && options != AGILEREFERENCE_DELAYEDMARSHAL {
        return E_INVALIDARG;
    }
    if riid.is_null() || p_unk.is_null() {
        return E_INVALIDARG;
    }
    let Some(req_iid) = read_guid(riid as *const Guid) else {
        return E_INVALIDARG;
    };
    if !object_has_interface(p_unk, &req_iid) {
        return E_NOINTERFACE;
    }
    if object_has_interface(p_unk, &IID_INoMarshal) {
        return CO_E_NOT_SUPPORTED;
    }
    com_call_add_ref(p_unk);
    let obj = ComObj::new(agile_ref_vtbl(), AgileReferenceInner { obj: p_unk });
    std::ptr::write_unaligned(pp_agile_reference, obj as *mut c_void);
    S_OK
}

// ---------------------------------------------------------------------------
// COM Core Forwards to `crate::misc::ole32`
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CoInitializeEx(pv_reserved: *mut c_void, dw_coinit: u32) -> HRESULT {
    if !pv_reserved.is_null() {
        return E_INVALIDARG;
    }
    let hr = ole32::CoInitializeEx(pv_reserved, dw_coinit);
    if hr >= 0 {
        let want_sta = (dw_coinit & COINIT_APARTMENTTHREADED) != 0;
        let _ = track_apt_init(want_sta);
    }
    hr
}

pub unsafe extern "win64" fn CoUninitialize() {
    track_apt_uninit();
    ole32::CoUninitialize();
}

pub unsafe extern "win64" fn CoCreateInstance(
    rclsid: *const u8,
    p_unk_outer: *mut c_void,
    dw_cls_context: u32,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    ole32::CoCreateInstance(rclsid, p_unk_outer, dw_cls_context, riid, ppv)
}

pub unsafe extern "win64" fn CoCreateInstanceEx(
    rclsid: *const u8,
    p_unk_outer: *mut c_void,
    dw_cls_context: u32,
    p_server_info: *mut c_void,
    dw_count: u32,
    p_results: *mut u8,
) -> HRESULT {
    ole32::CoCreateInstanceEx(rclsid, p_unk_outer, dw_cls_context, p_server_info, dw_count, p_results)
}

pub unsafe extern "win64" fn CoCreateInstanceFromApp(
    rclsid: *const u8,
    p_unk_outer: *mut c_void,
    dw_cls_context: u32,
    reserved: *mut c_void,
    dw_count: u32,
    p_results: *mut u8,
) -> HRESULT {
    ole32::CoCreateInstanceFromApp(rclsid, p_unk_outer, dw_cls_context, reserved, dw_count, p_results)
}

pub unsafe extern "win64" fn CoGetClassObject(
    rclsid: *const u8,
    dw_cls_context: u32,
    pv_reserved: *mut c_void,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    ole32::CoGetClassObject(rclsid, dw_cls_context, pv_reserved, riid, ppv)
}

pub unsafe extern "win64" fn CoTaskMemAlloc(cb: usize) -> *mut c_void {
    ole32::CoTaskMemAlloc(cb)
}

pub unsafe extern "win64" fn CoTaskMemRealloc(pv: *mut c_void, cb: usize) -> *mut c_void {
    ole32::CoTaskMemRealloc(pv, cb)
}

pub unsafe extern "win64" fn CoTaskMemFree(pv: *mut c_void) {
    ole32::CoTaskMemFree(pv)
}

pub unsafe extern "win64" fn CoCreateGuid(pguid: *mut u8) -> HRESULT {
    ole32::CoCreateGuid(pguid)
}

pub unsafe extern "win64" fn StringFromGUID2(rguid: *const u8, lpsz: *mut u16, cch_max: i32) -> i32 {
    ole32::StringFromGUID2(rguid, lpsz, cch_max)
}

pub unsafe extern "win64" fn StringFromCLSID(rclsid: *const u8, lplpsz: *mut LPWSTR) -> HRESULT {
    ole32::StringFromCLSID(rclsid, lplpsz)
}

pub unsafe extern "win64" fn StringFromIID(riid: *const u8, lplpsz: *mut LPWSTR) -> HRESULT {
    ole32::StringFromIID(riid, lplpsz)
}

pub unsafe extern "win64" fn CLSIDFromString(lpsz: LPCWSTR, pclsid: *mut u8) -> HRESULT {
    ole32::CLSIDFromString(lpsz, pclsid)
}

pub unsafe extern "win64" fn IIDFromString(lpsz: LPCWSTR, lpiid: *mut u8) -> HRESULT {
    ole32::IIDFromString(lpsz, lpiid)
}

pub unsafe extern "win64" fn CLSIDFromProgID(lpsz_progid: LPCWSTR, lpclsid: *mut u8) -> HRESULT {
    ole32::CLSIDFromProgID(lpsz_progid, lpclsid)
}

pub unsafe extern "win64" fn CLSIDFromProgIDEx(lpsz_progid: LPCWSTR, lpclsid: *mut u8) -> HRESULT {
    ole32::CLSIDFromProgIDEx(lpsz_progid, lpclsid)
}

pub unsafe extern "win64" fn CreateStreamOnHGlobal(
    h_global: *mut c_void,
    f_delete_on_release: BOOL,
    ppstm: *mut *mut c_void,
) -> HRESULT {
    ole32::CreateStreamOnHGlobal(h_global, f_delete_on_release, ppstm)
}

pub unsafe extern "win64" fn GetHGlobalFromStream(
    pstm: *mut c_void,
    phglobal: *mut *mut c_void,
) -> HRESULT {
    ole32::GetHGlobalFromStream(pstm, phglobal)
}

pub unsafe extern "win64" fn PropVariantClear(pvar: *mut u8) -> HRESULT {
    ole32::PropVariantClear(pvar)
}

pub unsafe extern "win64" fn PropVariantCopy(pvar_dest: *mut u8, pvar_src: *const u8) -> HRESULT {
    ole32::PropVariantCopy(pvar_dest, pvar_src)
}

pub unsafe extern "win64" fn FreePropVariantArray(c_variants: u32, rgvars: *mut u8) -> HRESULT {
    ole32::FreePropVariantArray(c_variants, rgvars)
}

pub unsafe extern "win64" fn CoFreeUnusedLibraries() {
    ole32::CoFreeUnusedLibraries()
}

pub unsafe extern "win64" fn CoFreeUnusedLibrariesEx(_dw_unload_delay: u32, _dw_reserved: u32) {
    ole32::CoFreeUnusedLibraries()
}

pub unsafe extern "win64" fn CoGetMalloc(
    dw_mem_context: u32,
    pp_malloc: *mut *mut c_void,
) -> HRESULT {
    ole32::CoGetMalloc(dw_mem_context, pp_malloc)
}

pub unsafe extern "win64" fn CoCreateFreeThreadedMarshaler(
    punk_outer: *mut c_void,
    ppunk_marshal: *mut *mut c_void,
) -> HRESULT {
    ole32::CoCreateFreeThreadedMarshaler(punk_outer, ppunk_marshal)
}

pub unsafe extern "win64" fn CoInitializeSecurity(
    p_sec_desc: *mut c_void,
    c_auth_svc: i32,
    as_auth_svc: *mut c_void,
    p_reserved1: *mut c_void,
    dw_authn_level: u32,
    dw_imp_level: u32,
    p_auth_list: *mut c_void,
    dw_capabilities: u32,
    p_reserved3: *mut c_void,
) -> HRESULT {
    ole32::CoInitializeSecurity(
        p_sec_desc,
        c_auth_svc,
        as_auth_svc,
        p_reserved1,
        dw_authn_level,
        dw_imp_level,
        p_auth_list,
        dw_capabilities,
        p_reserved3,
    )
}

pub unsafe extern "win64" fn CoRegisterClassObject(
    rclsid: *const u8,
    p_unk: *mut c_void,
    dw_cls_context: u32,
    flags: u32,
    lpdw_register: *mut u32,
) -> HRESULT {
    ole32::CoRegisterClassObject(rclsid, p_unk, dw_cls_context, flags, lpdw_register)
}

pub unsafe extern "win64" fn CoRevokeClassObject(dw_register: u32) -> HRESULT {
    ole32::CoRevokeClassObject(dw_register)
}

pub unsafe extern "win64" fn CoSetProxyBlanket(
    p_proxy: *mut c_void,
    dw_authn_svc: u32,
    dw_authz_svc: u32,
    p_server_princ_name: LPCWSTR,
    dw_authn_level: u32,
    dw_imp_level: u32,
    p_auth_info: *mut c_void,
    dw_capabilities: u32,
) -> HRESULT {
    ole32::CoSetProxyBlanket(
        p_proxy,
        dw_authn_svc,
        dw_authz_svc,
        p_server_princ_name as *mut u16,
        dw_authn_level,
        dw_imp_level,
        p_auth_info,
        dw_capabilities,
    )
}

pub unsafe extern "win64" fn CoLockObjectExternal(
    p_unk: *mut c_void,
    f_lock: BOOL,
    f_last_unlock_releases: BOOL,
) -> HRESULT {
    ole32::CoLockObjectExternal(p_unk, f_lock, f_last_unlock_releases)
}

pub unsafe extern "win64" fn CoFileTimeNow(lp_file_time: *mut FILETIME) -> HRESULT {
    if lp_file_time.is_null() {
        return E_INVALIDARG;
    }
    std::ptr::write_unaligned(lp_file_time, FILETIME::from_u64(now_filetime()));
    S_OK
}

pub unsafe extern "win64" fn CoGetCurrentLogicalThreadId(pguid: *mut u8) -> HRESULT {
    if pguid.is_null() {
        return E_INVALIDARG;
    }
    thread_local! {
        static LOGICAL_TID: [u8; 16] = crate::misc::new_guid();
    }
    LOGICAL_TID.with(|g| {
        std::ptr::copy_nonoverlapping(g.as_ptr(), pguid, 16);
    });
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe fn call_com_args(obj: *mut c_void, slot: usize, args: &[u64]) -> HRESULT {
        let vtbl = std::ptr::read_unaligned(obj as *const *const usize);
        let method = std::ptr::read_unaligned(vtbl.add(slot));
        let a = |i: usize| args.get(i).copied().unwrap_or(0);
        crate::call_guest8(method, obj as u64, a(0), a(1), a(2), a(3), a(4), a(5), a(6)) as HRESULT
    }

    #[test]
    fn hstring_lifecycle_and_operations() {
        unsafe {
            let hello = strings::to_wide_z("Hello");
            let world = strings::to_wide_z(" World");
            let mut h1: usize = 0;
            let mut h2: usize = 0;

            assert_eq!(WindowsCreateString(hello.as_ptr(), 5, &mut h1), S_OK);
            assert_eq!(WindowsCreateString(world.as_ptr(), 6, &mut h2), S_OK);
            assert_eq!(WindowsGetStringLen(h1), 5);
            assert_eq!(WindowsIsStringEmpty(h1), FALSE);
            assert_eq!(WindowsIsStringEmpty(0), TRUE);
            assert_eq!(WindowsGetStringLen(0), 0);

            // Duplicate increases refcount on heap string.
            let mut h1_dup: usize = 0;
            assert_eq!(WindowsDuplicateString(h1, &mut h1_dup), S_OK);
            assert_eq!(h1_dup, h1);

            // Compare
            let mut cmp = 99;
            assert_eq!(WindowsCompareStringOrdinal(h1, h1_dup, &mut cmp), S_OK);
            assert_eq!(cmp, 0);
            assert_eq!(WindowsCompareStringOrdinal(h1, h2, &mut cmp), S_OK);
            assert!(cmp > 0); // 'H' (0x48) > ' ' (0x20)

            // Concat
            let mut cat: usize = 0;
            assert_eq!(WindowsConcatString(h1, h2, &mut cat), S_OK);
            assert_eq!(hstring_to_rust(cat), "Hello World");

            // Substring
            let mut sub1: usize = 0;
            assert_eq!(WindowsSubstring(cat, 6, &mut sub1), S_OK);
            assert_eq!(hstring_to_rust(sub1), "World");
            assert_eq!(WindowsSubstring(cat, 100, &mut sub1), E_BOUNDS);

            let mut sub2: usize = 0;
            assert_eq!(WindowsSubstringWithSpecifiedLength(cat, 0, 5, &mut sub2), S_OK);
            assert_eq!(hstring_to_rust(sub2), "Hello");
            assert_eq!(WindowsSubstringWithSpecifiedLength(cat, 9, 5, &mut sub2), E_BOUNDS);

            // Trim
            let pad = strings::to_wide_z("  abc  ");
            let sp = strings::to_wide_z(" ");
            let mut hpad: usize = 0;
            let mut hsp: usize = 0;
            let mut t1: usize = 0;
            let mut t2: usize = 0;
            assert_eq!(WindowsCreateString(pad.as_ptr(), 7, &mut hpad), S_OK);
            assert_eq!(WindowsCreateString(sp.as_ptr(), 1, &mut hsp), S_OK);
            assert_eq!(WindowsTrimStringStart(hpad, hsp, &mut t1), S_OK);
            assert_eq!(hstring_to_rust(t1), "abc  ");
            assert_eq!(WindowsTrimStringEnd(t1, hsp, &mut t2), S_OK);
            assert_eq!(hstring_to_rust(t2), "abc");

            // Embedded NUL
            let emb: [u16; 4] = [b'a' as u16, 0, b'b' as u16, 0];
            let mut hemb: usize = 0;
            let mut has_nul: BOOL = FALSE;
            assert_eq!(WindowsCreateString(emb.as_ptr(), 3, &mut hemb), S_OK);
            assert_eq!(WindowsStringHasEmbeddedNull(hemb, &mut has_nul), S_OK);
            assert_eq!(has_nul, TRUE);
            assert_eq!(WindowsStringHasEmbeddedNull(h1, &mut has_nul), S_OK);
            assert_eq!(has_nul, FALSE);

            for h in [h1, h1_dup, h2, cat, sub1, sub2, hpad, hsp, t1, t2, hemb] {
                assert_eq!(WindowsDeleteString(h), S_OK);
            }
        }
    }

    #[test]
    fn hstring_reference_and_preallocate_buffer() {
        unsafe {
            let wide = strings::to_wide_z("FastPass");
            let mut hdr = [0u8; 24];
            let mut href: usize = 0;
            assert_eq!(
                WindowsCreateStringReference(wide.as_ptr(), 8, hdr.as_mut_ptr(), &mut href),
                S_OK
            );
            assert_eq!(hstring_to_rust(href), "FastPass");

            // Non-NUL terminated slice must fail with E_INVALIDARG.
            let mut bad_ref: usize = 0;
            assert_eq!(
                WindowsCreateStringReference(wide.as_ptr(), 4, hdr.as_mut_ptr(), &mut bad_ref),
                E_INVALIDARG
            );

            // Duplicating a fast-pass reference creates an independent heap HSTRING.
            let mut hcopy: usize = 0;
            assert_eq!(WindowsDuplicateString(href, &mut hcopy), S_OK);
            assert_ne!(hcopy, href);
            assert_eq!(hstring_to_rust(hcopy), "FastPass");
            assert_eq!(WindowsDeleteString(href), S_OK); // no-op
            assert_eq!(WindowsDeleteString(hcopy), S_OK);

            // Preallocate + promote
            let mut mut_buf: *mut u16 = std::ptr::null_mut();
            let mut buf_handle: usize = 0;
            assert_eq!(WindowsPreallocateStringBuffer(3, &mut mut_buf, &mut buf_handle), S_OK);
            std::ptr::write_unaligned(mut_buf.add(0), b'X' as u16);
            std::ptr::write_unaligned(mut_buf.add(1), b'Y' as u16);
            std::ptr::write_unaligned(mut_buf.add(2), b'Z' as u16);
            let mut promoted: usize = 0;
            assert_eq!(WindowsPromoteStringBuffer(buf_handle, &mut promoted), S_OK);
            assert_eq!(hstring_to_rust(promoted), "XYZ");
            assert_eq!(WindowsDeleteString(promoted), S_OK);

            // Preallocate + delete without promoting
            let mut mut_buf2: *mut u16 = std::ptr::null_mut();
            let mut buf_handle2: usize = 0;
            assert_eq!(WindowsPreallocateStringBuffer(4, &mut mut_buf2, &mut buf_handle2), S_OK);
            assert_eq!(WindowsDeleteStringBuffer(buf_handle2), S_OK);
        }
    }

    #[test]
    fn hstring_inspect_string_and_inspect2() {
        unsafe extern "win64" fn mem_reader(
            _ctx: *mut c_void,
            read_addr: u64,
            length: u32,
            buffer: *mut u8,
        ) -> HRESULT {
            std::ptr::copy_nonoverlapping(read_addr as *const u8, buffer, length as usize);
            S_OK
        }

        unsafe {
            crate::register_native_va(mem_reader as *const () as u64, mem_reader as *const () as usize);
            let s = strings::to_wide_z("InspectMe");
            let mut h: usize = 0;
            assert_eq!(WindowsCreateString(s.as_ptr(), 9, &mut h), S_OK);

            let mut out_len: u32 = 0;
            let mut out_addr: usize = 0;
            assert_eq!(
                WindowsInspectString(
                    h,
                    IMAGE_FILE_MACHINE_AMD64,
                    mem_reader as *const c_void,
                    std::ptr::null_mut(),
                    &mut out_len,
                    &mut out_addr,
                ),
                S_OK
            );
            assert_eq!(out_len, 9);
            assert_eq!(out_addr as *const u16, WindowsGetStringRawBuffer(h, std::ptr::null_mut()));

            let mut out_len2: u32 = 0;
            let mut out_addr2: u64 = 0;
            assert_eq!(
                WindowsInspectString2(
                    h as u64,
                    IMAGE_FILE_MACHINE_ARM64,
                    mem_reader as *const c_void,
                    std::ptr::null_mut(),
                    &mut out_len2,
                    &mut out_addr2,
                ),
                S_OK
            );
            assert_eq!(out_len2, 9);
            assert_eq!(out_addr2 as usize, out_addr);
            assert_eq!(WindowsDeleteString(h), S_OK);
        }
    }

    #[test]
    fn restricted_error_info_and_originate() {
        unsafe {
            let mut flags: u32 = 0;
            assert_eq!(RoGetErrorReportingFlags(&mut flags), S_OK);
            assert_eq!(flags, RO_ERROR_REPORTING_USESETERRORINFO);
            assert_eq!(
                RoSetErrorReportingFlags(
                    RO_ERROR_REPORTING_SUPPRESSEXCEPTIONS | RO_ERROR_REPORTING_FORCEEXCEPTIONS
                ),
                E_INVALIDARG
            );

            // S_OK does not originate an error.
            let msg = rust_to_hstring("boom").unwrap();
            assert_eq!(RoOriginateError(S_OK, msg), FALSE);
            assert_eq!(RoOriginateError(E_FAIL, msg), TRUE);

            let mut rei: *mut c_void = std::ptr::null_mut();
            assert_eq!(GetRestrictedErrorInfo(&mut rei), S_OK);
            assert!(!rei.is_null());

            let mut desc: *mut u16 = std::ptr::null_mut();
            let mut err_hr: HRESULT = 0;
            let mut rdesc: *mut u16 = std::ptr::null_mut();
            let mut sid: *mut u16 = std::ptr::null_mut();
            let hr = call_com_args(
                rei,
                3, // IRestrictedErrorInfo::GetErrorDetails
                &[
                    (&mut desc as *mut *mut u16) as u64,
                    (&mut err_hr as *mut HRESULT) as u64,
                    (&mut rdesc as *mut *mut u16) as u64,
                    (&mut sid as *mut *mut u16) as u64,
                ],
            );
            assert_eq!(hr, S_OK);
            assert_eq!(err_hr, E_FAIL);
            assert_eq!(strings::from_wide(rdesc), "boom");
            oleaut32::SysFreeString(desc);
            oleaut32::SysFreeString(rdesc);
            oleaut32::SysFreeString(sid);
            com_call_release(rei);

            // Subsequent GetRestrictedErrorInfo returns S_FALSE (slot was cleared).
            let mut rei2: *mut c_void = std::ptr::null_mut();
            assert_eq!(GetRestrictedErrorInfo(&mut rei2), S_FALSE);
            assert!(rei2.is_null());
            assert_eq!(WindowsDeleteString(msg), S_OK);
        }
    }

    #[test]
    fn apartment_mta_usage_and_agile_reference() {
        unsafe {
            let mut cookie: *mut c_void = std::ptr::null_mut();
            assert_eq!(CoIncrementMTAUsage(&mut cookie), S_OK);
            assert!(!cookie.is_null());

            let mut apt_type: i32 = -99;
            let mut qual: i32 = -99;
            assert_eq!(CoGetApartmentType(&mut apt_type, &mut qual), S_OK);
            assert_eq!(apt_type, APTTYPE_MTA);

            let mut tok: usize = 0;
            assert_eq!(CoGetContextToken(&mut tok), S_OK);
            assert_ne!(tok, 0);

            // Test RoGetAgileReference with a real CreateErrorInfo COM object.
            let mut cei: *mut c_void = std::ptr::null_mut();
            assert_eq!(CreateErrorInfo(&mut cei), S_OK);
            let mut agile: *mut c_void = std::ptr::null_mut();
            let iid_cei = IID_ICreateErrorInfo.to_bytes();
            assert_eq!(
                RoGetAgileReference(AGILEREFERENCE_DEFAULT, iid_cei.as_ptr(), cei, &mut agile),
                S_OK
            );
            let mut resolved: *mut c_void = std::ptr::null_mut();
            let iid_ei = IID_IErrorInfo;
            let rhr = call_com_args(
                agile,
                3, // IAgileReference::Resolve
                &[(&iid_ei as *const Guid) as u64, (&mut resolved as *mut *mut c_void) as u64],
            );
            assert_eq!(rhr, S_OK);
            assert!(!resolved.is_null());
            com_call_release(resolved);
            com_call_release(agile);
            com_call_release(cei);

            assert_eq!(CoDecrementMTAUsage(cookie), S_OK);
        }
    }

    #[test]
    fn ro_activation_and_ole32_forwards() {
        unsafe {
            let pv_name = rust_to_hstring("Windows.Foundation.PropertyValue").unwrap();
            let mut pvs: *mut c_void = std::ptr::null_mut();
            let iid = crate::com::IID_IPropertyValueStatics.to_bytes();
            assert_eq!(RoGetActivationFactory(pv_name, iid.as_ptr(), &mut pvs), S_OK);
            assert!(!pvs.is_null());
            com_call_release(pvs);
            assert_eq!(WindowsDeleteString(pv_name), S_OK);

            // Test CoCreateGuid + StringFromGUID2 + IIDFromString roundtrip.
            let mut g1 = [0u8; 16];
            assert_eq!(CoCreateGuid(g1.as_mut_ptr()), S_OK);
            let mut wbuf = [0u16; 64];
            let n = StringFromGUID2(g1.as_ptr(), wbuf.as_mut_ptr(), 64);
            assert_eq!(n, 39);
            let mut g2 = [0u8; 16];
            assert_eq!(IIDFromString(wbuf.as_ptr(), g2.as_mut_ptr()), S_OK);
            assert_eq!(g1, g2);
        }
    }

    #[test]
    fn combase_exports_and_trim_replace() {
        let dll = crate::misc::dlls()
            .into_iter()
            .find(|d| d.name == "combase.dll")
            .expect("combase.dll registered");
        for req in [
            "WindowsCreateString",
            "WindowsCreateStringReference",
            "WindowsDeleteString",
            "WindowsInspectString2",
            "RoInitialize",
            "RoGetActivationFactory",
            "RoOriginateError",
            "GetRestrictedErrorInfo",
            "RoGetAgileReference",
            "CoIncrementMTAUsage",
            "CoGetApartmentType",
            "CoGetContextToken",
            "CoCreateInstanceEx",
            "PropVariantCopy",
        ] {
            assert!(
                dll.exports.iter().any(|e| e.name == req),
                "combase.dll missing export {req}"
            );
        }

        unsafe {
            let src = rust_to_hstring("...hello world...").unwrap();
            let trim = rust_to_hstring(".").unwrap();
            let mut ts: usize = 0;
            let mut te: usize = 0;
            assert_eq!(WindowsTrimStringStart(src, trim, &mut ts), S_OK);
            assert_eq!(hstring_to_rust(ts), "hello world...");
            assert_eq!(WindowsTrimStringEnd(ts, trim, &mut te), S_OK);
            assert_eq!(hstring_to_rust(te), "hello world");

            let needle = rust_to_hstring("world").unwrap();
            let repl = rust_to_hstring("WinRT").unwrap();
            let mut out: usize = 0;
            assert_eq!(WindowsReplaceString(te, needle, repl, &mut out), S_OK);
            assert_eq!(hstring_to_rust(out), "hello WinRT");

            for h in [src, trim, ts, te, needle, repl, out] {
                assert_eq!(WindowsDeleteString(h), S_OK);
            }
        }
    }

    #[test]
    fn context_token_obj_context_and_callback_subobjects() {
        unsafe extern "win64" fn test_ctx_cb(param: *mut c_void) -> HRESULT {
            let hit = param as *mut u32;
            std::ptr::write_unaligned(hit, 0xCAFE_BABE);
            S_OK
        }

        unsafe {
            let mut cookie: *mut c_void = std::ptr::null_mut();
            assert_eq!(CoIncrementMTAUsage(&mut cookie), S_OK);

            let mut tok: usize = 0;
            assert_eq!(CoGetContextToken(&mut tok), S_OK);
            assert_ne!(tok, 0);
            let ctx_ptr = tok as *mut c_void;

            // QI for IObjContext and IContextCallback must yield distinct subobject pointers.
            let mut obj_ctx: *mut c_void = std::ptr::null_mut();
            let mut cb_iface: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(ctx_ptr, &IID_IObjContext, &mut obj_ctx), S_OK);
            assert_eq!(com_call_qi(ctx_ptr, &IID_IContextCallback, &mut cb_iface), S_OK);
            assert_eq!(obj_ctx, ctx_ptr);
            assert_ne!(cb_iface, obj_ctx);

            // IObjContext slots 3..=6 return E_NOTIMPL; slots 7..=13 (Reserved1..7) execute safely.
            let dummy_guid = Guid::ZERO;
            let mut flags: u32 = 99;
            let mut unk_out: *mut c_void = 1 as *mut c_void;
            let mut enum_out: *mut c_void = 1 as *mut c_void;
            assert_eq!(
                call_com_args(obj_ctx, 3, &[(&dummy_guid as *const Guid) as u64, 0, 0]),
                E_NOTIMPL
            );
            assert_eq!(
                call_com_args(obj_ctx, 4, &[(&dummy_guid as *const Guid) as u64]),
                E_NOTIMPL
            );
            assert_eq!(
                call_com_args(
                    obj_ctx,
                    5,
                    &[
                        (&dummy_guid as *const Guid) as u64,
                        (&mut flags as *mut u32) as u64,
                        (&mut unk_out as *mut *mut c_void) as u64,
                    ],
                ),
                E_NOTIMPL
            );
            assert_eq!(flags, 0);
            assert!(unk_out.is_null());
            assert_eq!(
                call_com_args(obj_ctx, 6, &[(&mut enum_out as *mut *mut c_void) as u64]),
                E_NOTIMPL
            );
            assert!(enum_out.is_null());
            for slot in 7..=13 {
                let _ = call_com_args(obj_ctx, slot, &[]);
            }

            // QI back from IContextCallback to IObjContext returns the primary subobject.
            let mut back: *mut c_void = std::ptr::null_mut();
            assert_eq!(com_call_qi(cb_iface, &IID_IObjContext, &mut back), S_OK);
            assert_eq!(back, obj_ctx);

            // IContextCallback::ContextCallback (slot 3) invokes the callback with param.
            let mut marker: u32 = 0;
            assert_eq!(
                call_com_args(
                    cb_iface,
                    3,
                    &[
                        test_ctx_cb as *const () as usize as u64,
                        (&mut marker as *mut u32) as u64,
                        (&IID_IContextCallback as *const Guid) as u64,
                        5,
                        0,
                    ],
                ),
                S_OK
            );
            assert_eq!(marker, 0xCAFE_BABE);

            assert_eq!(CoDecrementMTAUsage(cookie), S_OK);
        }
    }

    #[test]
    fn apartment_mta_uninit_then_sta_gets_distinct_context_token() {
        std::thread::spawn(|| unsafe {
            // 1. Initialize MTA on a fresh thread.
            assert_eq!(CoInitializeEx(std::ptr::null_mut(), 0), S_OK);
            let mut apt_type: i32 = -99;
            let mut qual: i32 = -99;
            assert_eq!(CoGetApartmentType(&mut apt_type, &mut qual), S_OK);
            assert_eq!(apt_type, APTTYPE_MTA);

            let mut mta_tok: usize = 0;
            assert_eq!(CoGetContextToken(&mut mta_tok), S_OK);
            assert_ne!(mta_tok, 0);
            assert_eq!(mta_tok, *MTA_CONTEXT_TOKEN);

            // 2. Uninitialize MTA.
            CoUninitialize();
            let mut uninit_tok: usize = 0;
            assert_eq!(CoGetContextToken(&mut uninit_tok), CO_E_NOTINITIALIZED);

            // 3. Re-initialize as STA: must get a dedicated STA context token, NOT *MTA_CONTEXT_TOKEN.
            assert_eq!(
                CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED),
                S_OK
            );
            assert_eq!(CoGetApartmentType(&mut apt_type, &mut qual), S_OK);
            assert!(apt_type == APTTYPE_STA || apt_type == APTTYPE_MAINSTA);

            let mut sta_tok: usize = 0;
            assert_eq!(CoGetContextToken(&mut sta_tok), S_OK);
            assert_ne!(sta_tok, 0);
            assert_ne!(sta_tok, mta_tok);

            let mut obj_ctx: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                com_call_qi(sta_tok as *mut c_void, &IID_IObjContext, &mut obj_ctx),
                S_OK
            );
            assert_eq!(obj_ctx as usize, sta_tok);

            // 4. Transition STA -> uninit -> MTA -> uninit -> STA preserves distinct tokens.
            CoUninitialize();
            assert_eq!(CoInitializeEx(std::ptr::null_mut(), 0), S_OK);
            let mut mta_tok2: usize = 0;
            assert_eq!(CoGetContextToken(&mut mta_tok2), S_OK);
            assert_eq!(mta_tok2, mta_tok);

            CoUninitialize();
            assert_eq!(
                CoInitializeEx(std::ptr::null_mut(), COINIT_APARTMENTTHREADED),
                S_OK
            );
            let mut sta_tok2: usize = 0;
            assert_eq!(CoGetContextToken(&mut sta_tok2), S_OK);
            assert_eq!(sta_tok2, sta_tok);
            assert_ne!(sta_tok2, mta_tok);

            CoUninitialize();
        })
        .join()
        .expect("apartment transition thread panicked");
    }

    #[test]
    fn hstring_buffer_validation_rejects_double_promote_and_regular_hstring() {
        unsafe {
            // 1. Preallocate + promote once succeeds; promoting a second time or deleting
            // the already-promoted buffer handle must return E_INVALIDARG.
            let mut mut_buf: *mut u16 = std::ptr::null_mut();
            let mut buf_handle: usize = 0;
            assert_eq!(
                WindowsPreallocateStringBuffer(3, &mut mut_buf, &mut buf_handle),
                S_OK
            );
            std::ptr::write_unaligned(mut_buf.add(0), b'A' as u16);
            std::ptr::write_unaligned(mut_buf.add(1), b'B' as u16);
            std::ptr::write_unaligned(mut_buf.add(2), b'C' as u16);

            let mut promoted: usize = 0;
            assert_eq!(WindowsPromoteStringBuffer(buf_handle, &mut promoted), S_OK);
            assert_eq!(hstring_to_rust(promoted), "ABC");

            let mut promoted_twice: usize = 0xDEAD;
            assert_eq!(
                WindowsPromoteStringBuffer(buf_handle, &mut promoted_twice),
                E_INVALIDARG
            );
            assert_eq!(promoted_twice, 0);
            assert_eq!(WindowsDeleteStringBuffer(buf_handle), E_INVALIDARG);
            // Promoted HSTRING must remain valid and intact after rejected calls.
            assert_eq!(hstring_to_rust(promoted), "ABC");
            assert_eq!(WindowsDeleteString(promoted), S_OK);

            // 2. Regular HSTRING raw buffer must be rejected by both promote and delete-buffer.
            let regular = rust_to_hstring("Regular").unwrap();
            let raw_buf = WindowsGetStringRawBuffer(regular, std::ptr::null_mut()) as usize;
            let mut bad_promoted: usize = 0xBEEF;
            assert_eq!(
                WindowsPromoteStringBuffer(raw_buf, &mut bad_promoted),
                E_INVALIDARG
            );
            assert_eq!(bad_promoted, 0);
            assert_eq!(WindowsDeleteStringBuffer(raw_buf), E_INVALIDARG);
            assert_eq!(hstring_to_rust(regular), "Regular");
            assert_eq!(WindowsDeleteString(regular), S_OK);

            // 3. Buffer lacking HSTRING_MAGIC must be rejected by both promote and delete-buffer.
            #[repr(C, align(8))]
            struct FakeBuf([u8; HSTRING_BUF_OFFSET + 8]);
            let fake = FakeBuf([0u8; HSTRING_BUF_OFFSET + 8]);
            let fake_handle = fake.0.as_ptr().add(HSTRING_BUF_OFFSET) as usize;
            let mut fake_out: usize = 0x1234;
            assert_eq!(
                WindowsPromoteStringBuffer(fake_handle, &mut fake_out),
                E_INVALIDARG
            );
            assert_eq!(fake_out, 0);
            assert_eq!(WindowsDeleteStringBuffer(fake_handle), E_INVALIDARG);
        }
    }
}
