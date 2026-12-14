//! Retail x64 `mfplat.dll` `PROPVARIANT`, random, platform-version, and
//! configuration-store helpers.
//!
//! All 9 exports and the 7-slot configuration-store COM object were statically
//! corroborated across two Microsoft x64 `mfplat.dll` reference images
//! (`ImageBase 0x180000000`):
//! - `MFGetPlatformVersion` (`0x0fd40` / `0xb9ee0`)
//! - `MFGetRandomNumber` (`0x0f870` / `0xc2600`)
//! - `CreatePropVariant` (`0x1e680` / `0x8f800`)
//! - `CopyPropVariant` (`0x68b40` / `0x3b6b0`)
//! - `DestroyPropVariant` (`0x1e790` / `0x32870`)
//! - `MFGetConfigurationDWORD` (`0x24f80` / `0xa52d0`)
//! - `MFGetConfigurationString` (`0x0fc20` / `0xc20d0`)
//! - `MFGetConfigurationStore` (`0x2ad70` / `0x98d70`)
//! - `MFGetConfigurationPolicy` (`0x2ad40` / `0xc20a0`)

use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

use crate::advapi32::{
    RegCloseKey, RegCreateKeyExW, RegDeleteKeyW, RegDeleteValueW, RegEnumKeyExW, RegEnumValueW,
    RegGetValueW, RegOpenKeyExW, RegQueryInfoKeyW, RegQueryValueExW, RegSetValueExW,
};
use crate::com::register_vtable_once;
use crate::kernel32::memory::{inaccessible, read_terminated_bytes, read_terminated_text};
use crate::kernel32::process::GetLastError;
use crate::kernel32::string::MultiByteToWideChar;
use crate::misc::combase::interface::method as validated_com_method;
use crate::misc::ole32::{CoTaskMemAlloc, CoTaskMemFree, PropVariantClear, PropVariantCopy};
use crate::misc::oleaut32::{SysAllocStringLen, SysFreeString, VariantChangeType};
use crate::types::{
    E_FAIL, E_INVALIDARG, E_NOINTERFACE, E_OUTOFMEMORY, E_POINTER, HANDLE, HRESULT, S_OK,
};

use super::{E_UNEXPECTED, MF_E_INVALIDINDEX, MF_E_INVALIDTYPE, STRSAFE_E_INSUFFICIENT_BUFFER};

const PROPVARIANT_SIZE: usize = 24;
const MAX_PROPVARIANT_BYTES: usize = 16 * 1024 * 1024;
const MAX_RANDOM_BYTES: usize = 64 * 1024 * 1024;
const MAX_VECTOR_ELEMS: usize = 65_536;
const MAX_REG_PATH_CHARS: usize = 4096;
const MAX_REG_VALUE_BYTES: usize = 16 * 1024 * 1024;

const MF_E_PROPERTY_NOT_FOUND: HRESULT = 0xC00D_36BCu32 as HRESULT;
const MF_E_PROPERTY_TYPE_NOT_ALLOWED: HRESULT = 0xC00D_36E8u32 as HRESULT;
const MF_E_PROPERTY_VECTOR_NOT_ALLOWED: HRESULT = 0xC00D_36EBu32 as HRESULT;

const VT_EMPTY: u16 = 0;
const VT_I2: u16 = 2;
const VT_I4: u16 = 3;
const VT_R4: u16 = 4;
const VT_R8: u16 = 5;
const VT_BSTR: u16 = 8;
const VT_DISPATCH: u16 = 9;
const VT_BOOL: u16 = 11;
const VT_UNKNOWN: u16 = 13;
const VT_DECIMAL: u16 = 14;
const VT_I1: u16 = 16;
const VT_UI1: u16 = 17;
const VT_UI2: u16 = 18;
const VT_UI4: u16 = 19;
const VT_I8: u16 = 20;
const VT_UI8: u16 = 21;
const VT_INT: u16 = 22;
const VT_UINT: u16 = 23;
const VT_LPSTR: u16 = 30;
const VT_LPWSTR: u16 = 31;
const VT_FILETIME: u16 = 64;
const VT_BLOB: u16 = 65;
const VT_CLSID: u16 = 72;
const VT_VECTOR: u16 = 0x1000;
const VT_TYPEMASK: u16 = 0x0FFF;
const VT_VECTOR_BLOB: u16 = VT_VECTOR | VT_BLOB;

const VARIANT_NOVALUEPROP: u16 = 0x0002;
const VARIANT_TRUE: u16 = 0xFFFF;
const VARIANT_FALSE: u16 = 0x0000;

const HKEY_CURRENT_USER: HANDLE = 0xFFFF_FFFF_8000_0001usize as HANDLE;
const HKEY_LOCAL_MACHINE: HANDLE = 0xFFFF_FFFF_8000_0002usize as HANDLE;
const HKEY_USERS: HANDLE = 0xFFFF_FFFF_8000_0003usize as HANDLE;

const KEY_READ: u32 = 0x0002_0019;
const KEY_ALL_ACCESS: u32 = 0x0002_001F;
const REG_SZ: u32 = 1;
const REG_EXPAND_SZ: u32 = 2;
const REG_DWORD: u32 = 4;
const REG_QWORD: u32 = 11;
const RRF_RT_REG_SZ: u32 = 0x0000_0002;
const RRF_RT_REG_DWORD: u32 = 0x0000_0010;

const CONFIG_FLAG_CREATE: u32 = 0x0000_0001;
const CONFIG_FLAG_SUBKEYS: u32 = 0x0000_1000;

const MF_CONFIG_ROOT: &str = "SOFTWARE\\Microsoft\\Windows Media Foundation";
const MF_POLICY_ROOT: &str = "SOFTWARE\\Policies\\Microsoft\\Windows Media Foundation";

static PLATFORM_VERSION: AtomicU32 = AtomicU32::new(0);

#[inline]
fn readable(ptr: *const u8, len: usize) -> bool {
    !ptr.is_null() && inaccessible(ptr as usize, len, false).is_none()
}

#[inline]
fn writable<T>(ptr: *mut T) -> bool {
    !ptr.is_null() && inaccessible(ptr as usize, std::mem::size_of::<T>(), true).is_none()
}

#[inline]
fn writable_bytes(ptr: *mut u8, len: usize) -> bool {
    !ptr.is_null() && inaccessible(ptr as usize, len, true).is_none()
}

#[inline]
fn hresult_from_win32(err: u32) -> HRESULT {
    let signed = err as i32;
    if signed <= 0 {
        signed
    } else {
        (0x8007_0000u32 | (err & 0xFFFF)) as HRESULT
    }
}

#[inline]
fn scope_hkey(scope: u32) -> HANDLE {
    match scope {
        0 => HKEY_LOCAL_MACHINE,
        1 => HKEY_CURRENT_USER,
        _ => HKEY_USERS,
    }
}

fn to_wide_z(s: &str) -> Vec<u16> {
    let mut out: Vec<u16> = s.encode_utf16().collect();
    out.push(0);
    out
}

unsafe fn read_wide_arg(ptr: *const u16) -> Result<String, HRESULT> {
    if ptr.is_null() {
        return Err(E_INVALIDARG);
    }
    read_terminated_text(ptr as usize, true, MAX_REG_PATH_CHARS).map_err(|_| E_POINTER)
}

unsafe fn read_optional_wide_arg(ptr: *const u16) -> Result<String, HRESULT> {
    if ptr.is_null() {
        return Ok(String::new());
    }
    read_terminated_text(ptr as usize, true, MAX_REG_PATH_CHARS).map_err(|_| E_POINTER)
}

unsafe fn invoke_validated_com_slot0(obj: *mut c_void, slot: usize) -> Result<u64, HRESULT> {
    if obj.is_null() {
        return Ok(0);
    }
    let target = validated_com_method(obj, slot)?;
    Ok(crate::call_guest8(target, obj as u64, 0, 0, 0, 0, 0, 0, 0))
}

// ============================================================================
// Platform Version & Random Number
// ============================================================================

/// Records the `version` supplied to a successful `MFStartup(version, flags)`.
#[allow(dead_code)]
pub(super) fn record_platform_version(version: u32) {
    PLATFORM_VERSION.store(version, Ordering::Release);
}

/// Retail `mfplat.dll`: `DWORD MFGetPlatformVersion(void)`.
///
/// Returns the version recorded by the most recent successful `MFStartup`
/// (or `0` before `MFStartup` has succeeded). `MFShutdown` does not clear it.
pub unsafe extern "win64" fn MFGetPlatformVersion() -> u32 {
    PLATFORM_VERSION.load(Ordering::Acquire)
}

/// Retail `mfplat.dll`: `HRESULT MFGetRandomNumber(BYTE *pbRandomKey, UINT32 cbRandomKeyLength)`.
pub unsafe extern "win64" fn MFGetRandomNumber(
    pb_random_key: *mut u8,
    cb_random_key_length: u32,
) -> HRESULT {
    if pb_random_key.is_null() || cb_random_key_length == 0 {
        return E_INVALIDARG;
    }
    let len = cb_random_key_length as usize;
    if len > MAX_RANDOM_BYTES {
        return E_INVALIDARG;
    }
    if !writable_bytes(pb_random_key, len) {
        return E_POINTER;
    }
    libc::arc4random_buf(pb_random_key.cast::<c_void>(), len);
    S_OK
}

// ============================================================================
// CreatePropVariant / DestroyPropVariant / CopyPropVariant
// ============================================================================

fn supported_variant(vt: u16) -> bool {
    matches!(vt, VT_EMPTY | VT_I2 | VT_I4 | VT_R4 | VT_R8 | VT_BSTR | VT_DISPATCH
        | VT_BOOL | VT_UNKNOWN | VT_DECIMAL | VT_I1 | VT_UI1 | VT_UI2 | VT_UI4
        | VT_I8 | VT_UI8 | VT_INT | VT_UINT | VT_LPSTR | VT_LPWSTR | VT_FILETIME
        | VT_BLOB | VT_CLSID | VT_VECTOR_BLOB)
}

unsafe fn destroy_propvariant_inner(pvar: *mut u8) -> HRESULT {
    if !writable_bytes(pvar, PROPVARIANT_SIZE) {
        return E_POINTER;
    }
    let vt = pvar.cast::<u16>().read_unaligned();
    if !supported_variant(vt) {
        return MF_E_PROPERTY_TYPE_NOT_ALLOWED;
    }

    match vt {
        VT_VECTOR_BLOB => {
            let count = pvar.add(8).cast::<u32>().read_unaligned() as usize;
            let elems = pvar.add(16).cast::<*mut u8>().read_unaligned();
            if count == 0 && elems.is_null() {
                std::ptr::write_bytes(pvar, 0, PROPVARIANT_SIZE);
                return S_OK;
            }
            if elems.is_null() {
                return E_POINTER;
            }
            let Some(byte_len) = count.checked_mul(16) else {
                return E_INVALIDARG;
            };
            if count > MAX_VECTOR_ELEMS || (byte_len > 0 && !writable_bytes(elems, byte_len)) {
                return E_POINTER;
            }
            // Validate the whole graph before any IMallocSpy callback can run.
            use crate::misc::combase::malloc::extent;
            let owns_block = |p: *mut c_void, n: usize| {
                extent(p).is_some_and(|size| size >= n
                    && ((p as usize).saturating_add(size) <= pvar as usize
                        || p as usize >= (pvar as usize).saturating_add(PROPVARIANT_SIZE)))
            };
            if !owns_block(elems.cast(), byte_len) {
                return E_INVALIDARG;
            }
            let mut blocks = std::collections::HashSet::with_capacity(count);
            for i in 0..count {
                let slot = elems.add(i * 16);
                let n = slot.cast::<u32>().read_unaligned() as usize;
                let data = slot.add(8).cast::<*mut c_void>().read_unaligned();
                if data.is_null() && n == 0 { continue; }
                if data == elems.cast() || !owns_block(data, n) || !blocks.insert(data) {
                    return E_INVALIDARG;
                }
            }
            std::ptr::write_bytes(pvar, 0, PROPVARIANT_SIZE);
            for data in blocks {
                CoTaskMemFree(data);
            }
            CoTaskMemFree(elems.cast::<c_void>());
            S_OK
        }
        VT_UNKNOWN | VT_DISPATCH => {
            let obj = pvar.add(8).cast::<*mut c_void>().read_unaligned();
            std::ptr::write_bytes(pvar, 0, PROPVARIANT_SIZE);
            if obj.is_null() {
                S_OK
            } else {
                invoke_validated_com_slot0(obj, 2).map(|_| S_OK).unwrap_or_else(|e| e)
            }
        }
        _ => {
            let mut saved = pvar.cast::<[u8; PROPVARIANT_SIZE]>().read_unaligned();
            std::ptr::write_bytes(pvar, 0, PROPVARIANT_SIZE);
            PropVariantClear(saved.as_mut_ptr())
        }
    }
}

/// Retail `mfplat.dll`: `HRESULT DestroyPropVariant(PROPVARIANT *pvar)`.
pub unsafe extern "win64" fn DestroyPropVariant(pvar: *mut u8) -> HRESULT {
    destroy_propvariant_inner(pvar)
}

/// Retail `mfplat.dll`:
/// `HRESULT CreatePropVariant(PROPVARIANT *pvar, VARTYPE vt, const void *pData, ULONG cbData)`.
pub unsafe extern "win64" fn CreatePropVariant(
    pvar: *mut u8,
    vt: u16,
    p_data: *const u8,
    cb_data: u32,
) -> HRESULT {
    if !writable_bytes(pvar, PROPVARIANT_SIZE) {
        return E_POINTER;
    }
    if cb_data != 0 && (p_data as usize) < (pvar as usize).saturating_add(PROPVARIANT_SIZE)
        && (pvar as usize) < (p_data as usize).saturating_add(cb_data as usize)
    {
        return E_INVALIDARG;
    }
    std::ptr::write_bytes(pvar, 0, PROPVARIANT_SIZE);

    if (vt & VT_VECTOR) != 0 {
        return MF_E_PROPERTY_VECTOR_NOT_ALLOWED;
    }
    if vt & !VT_TYPEMASK != 0 {
        return MF_E_PROPERTY_TYPE_NOT_ALLOWED;
    }

    let len = cb_data as usize;
    if len == 0 {
        if vt == VT_EMPTY {
            return S_OK;
        }
        if vt != VT_BLOB {
            return E_INVALIDARG;
        }
    } else {
        if len > MAX_PROPVARIANT_BYTES {
            return E_INVALIDARG;
        }
        if p_data.is_null() {
            return E_INVALIDARG;
        }
        if !readable(p_data, len) {
            return E_POINTER;
        }
    }

    // Neither a COM AddRef nor a task allocator callback may see or mutate
    // partially initialized output, or change the input we are consuming.
    let mut data = vec![0; len];
    if crate::kernel32::memory::read_guest_io_bytes(p_data, &mut data).is_err() {
        return E_POINTER;
    }
    let p_data = data.as_ptr();
    let output = pvar;
    let mut tmp = [0u8; PROPVARIANT_SIZE];
    let pvar = tmp.as_mut_ptr();
    // Retail preprocessing: VT_BSTR is normalized to VT_LPWSTR before dispatch.
    let effective_vt = if vt == VT_BSTR { VT_LPWSTR } else { vt };
    pvar.cast::<u16>().write_unaligned(effective_vt);
    let base_vt = effective_vt & VT_TYPEMASK;

    let hr = match base_vt {
        VT_I2 | VT_I4 | VT_DISPATCH | VT_UNKNOWN | VT_I1 | VT_UI1 | VT_UI2 | VT_UI4 | VT_I8
        | VT_UI8 | VT_INT | VT_UINT | VT_FILETIME => {
            if len > 8 || (matches!(base_vt, VT_DISPATCH | VT_UNKNOWN) && len != 8) {
                E_INVALIDARG
            } else {
                std::ptr::copy_nonoverlapping(p_data, pvar.add(8), len);
                if base_vt == VT_UNKNOWN || base_vt == VT_DISPATCH {
                    let obj = pvar.add(8).cast::<*mut c_void>().read_unaligned();
                    if !obj.is_null() {
                        match invoke_validated_com_slot0(obj, 1) {
                            Ok(_) => S_OK,
                            Err(err) => {
                                // Clear without calling Release on an invalid interface.
                                std::ptr::write_bytes(pvar, 0, PROPVARIANT_SIZE);
                                return err;
                            }
                        }
                    } else {
                        S_OK
                    }
                } else {
                    S_OK
                }
            }
        }
        VT_BOOL => {
            let mut any_nonzero = false;
            for i in 0..len {
                if p_data.add(i).read_unaligned() != 0 {
                    any_nonzero = true;
                    break;
                }
            }
            let val = if any_nonzero { VARIANT_TRUE } else { VARIANT_FALSE };
            pvar.add(8).cast::<u16>().write_unaligned(val);
            S_OK
        }
        VT_DECIMAL => {
            if len != 16 {
                E_INVALIDARG
            } else {
                std::ptr::copy_nonoverlapping(p_data, pvar, 16);
                pvar.cast::<u16>().write_unaligned(VT_DECIMAL);
                S_OK
            }
        }
        VT_LPSTR => {
            let Some(wide_bytes) = len.checked_mul(2) else {
                std::ptr::write_bytes(pvar, 0, PROPVARIANT_SIZE);
                return E_INVALIDARG;
            };
            let dst = CoTaskMemAlloc(wide_bytes).cast::<u16>();
            if dst.is_null() {
                E_OUTOFMEMORY
            } else {
                pvar.cast::<u16>().write_unaligned(VT_LPWSTR);
                pvar.add(8).cast::<*mut u16>().write_unaligned(dst);
                let converted = MultiByteToWideChar(0, 0, p_data, cb_data as i32, dst, cb_data as i32);
                if converted == 0 {
                    let err = GetLastError();
                    let h = hresult_from_win32(err);
                    if h < 0 { h } else { E_UNEXPECTED }
                } else {
                    dst.add(converted as usize - 1).write_unaligned(0);
                    S_OK
                }
            }
        }
        VT_LPWSTR => {
            if (len & 1) != 0 || len < 2 {
                E_INVALIDARG
            } else {
                let cap_chars = len / 2;
                let dst = CoTaskMemAlloc(len).cast::<u16>();
                if dst.is_null() {
                    E_OUTOFMEMORY
                } else {
                    pvar.add(8).cast::<*mut u16>().write_unaligned(dst);
                    // Matches retail StringCchCopyW(dst, cbData/2, pData): requires
                    // a NUL terminator within the provided byte span.
                    let mut terminated = false;
                    for i in 0..cap_chars {
                        let ch = p_data.add(i * 2).cast::<u16>().read_unaligned();
                        dst.add(i).write_unaligned(ch);
                        if ch == 0 {
                            terminated = true;
                            break;
                        }
                    }
                    if terminated {
                        S_OK
                    } else {
                        dst.add(cap_chars - 1).write_unaligned(0);
                        STRSAFE_E_INSUFFICIENT_BUFFER
                    }
                }
            }
        }
        VT_BLOB => {
            let dst = CoTaskMemAlloc(len).cast::<u8>();
            if dst.is_null() {
                E_OUTOFMEMORY
            } else {
                pvar.add(8).cast::<u32>().write_unaligned(cb_data);
                pvar.add(16).cast::<*mut u8>().write_unaligned(dst);
                if len > 0 {
                    std::ptr::copy_nonoverlapping(p_data, dst, len);
                }
                S_OK
            }
        }
        VT_CLSID => {
            if len != 16 {
                E_INVALIDARG
            } else {
                let dst = CoTaskMemAlloc(16).cast::<u8>();
                if dst.is_null() {
                    E_OUTOFMEMORY
                } else {
                    std::ptr::copy_nonoverlapping(p_data, dst, 16);
                    pvar.add(8).cast::<*mut u8>().write_unaligned(dst);
                    S_OK
                }
            }
        }
        _ => E_INVALIDARG,
    };

    if hr < 0 {
        let _ = destroy_propvariant_inner(pvar);
    } else if crate::kernel32::memory::write_guest_io_bytes(output, &tmp).is_err() {
        let _ = destroy_propvariant_inner(pvar);
        return E_POINTER;
    }
    hr
}

unsafe fn copy_propvariant_raw(p_dst: *mut u8, p_src: *const u8) -> HRESULT {
    if p_dst as usize == p_src as usize {
        return E_POINTER;
    }
    let src_vt = p_src.cast::<u16>().read_unaligned();
    if src_vt == VT_VECTOR_BLOB {
        let count = p_src.add(8).cast::<u32>().read_unaligned() as usize;
        let src_elems = p_src.add(16).cast::<*const u8>().read_unaligned();
        if count > MAX_VECTOR_ELEMS {
            return E_INVALIDARG;
        }
        let Some(arr_bytes) = count.checked_mul(16) else {
            return E_INVALIDARG;
        };
        if count > 0 && !readable(src_elems, arr_bytes) {
            return E_POINTER;
        }
        let mut remaining = MAX_PROPVARIANT_BYTES - arr_bytes;
        let mut payloads = Vec::with_capacity(count);
        for i in 0..count {
            let slot = src_elems.add(i * 16);
            let cb = slot.cast::<u32>().read_unaligned() as usize;
            if cb > remaining { return E_INVALIDARG; }
            remaining -= cb;
            let data = slot.add(8).cast::<*const u8>().read_unaligned();
            let mut bytes = vec![0; cb];
            if crate::kernel32::memory::read_guest_io_bytes(data, &mut bytes).is_err() {
                return E_POINTER;
            }
            payloads.push(bytes);
        }
        let dst_elems = CoTaskMemAlloc(arr_bytes).cast::<u8>();
        if dst_elems.is_null() {
            return E_OUTOFMEMORY;
        }
        if arr_bytes > 0 {
            std::ptr::write_bytes(dst_elems, 0, arr_bytes);
        }
        let mut allocated = Vec::with_capacity(count);
        for (i, bytes) in payloads.iter().enumerate() {
            let d_slot = dst_elems.add(i * 16);
            let cb = bytes.len();
            if cb == 0 { continue; }
            let d_data = CoTaskMemAlloc(cb).cast::<u8>();
            if d_data.is_null() {
                for prev in allocated {
                    CoTaskMemFree(prev);
                }
                CoTaskMemFree(dst_elems.cast::<c_void>());
                return E_OUTOFMEMORY;
            }
            allocated.push(d_data.cast());
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), d_data, cb);
            d_slot.cast::<u32>().write_unaligned(cb as u32);
            d_slot.add(8).cast::<*mut u8>().write_unaligned(d_data);
        }
        std::ptr::write_bytes(p_dst, 0, PROPVARIANT_SIZE);
        p_dst.cast::<u16>().write_unaligned(VT_VECTOR_BLOB);
        p_dst.add(8).cast::<u32>().write_unaligned(count as u32);
        p_dst.add(16).cast::<*mut u8>().write_unaligned(dst_elems);
        return S_OK;
    }

    if src_vt == VT_UNKNOWN || src_vt == VT_DISPATCH {
        let obj = p_src.add(8).cast::<*mut c_void>().read_unaligned();
        if !obj.is_null() {
            if let Err(err) = invoke_validated_com_slot0(obj, 1) {
                std::ptr::write_bytes(p_dst, 0, PROPVARIANT_SIZE);
                return err;
            }
        }
        std::ptr::copy_nonoverlapping(p_src, p_dst, PROPVARIANT_SIZE);
        return S_OK;
    }

    let hr = PropVariantCopy(p_dst, p_src);
    if hr < 0 {
        MF_E_PROPERTY_TYPE_NOT_ALLOWED
    } else {
        S_OK
    }
}

unsafe fn alloc_cotask_wide(text: &str) -> Result<*mut u16, HRESULT> {
    let wide = to_wide_z(text);
    let bytes = wide.len().checked_mul(2).ok_or(E_OUTOFMEMORY)?;
    let dst = CoTaskMemAlloc(bytes).cast::<u16>();
    if dst.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    std::ptr::copy_nonoverlapping(wide.as_ptr().cast::<u8>(), dst.cast::<u8>(), bytes);
    Ok(dst)
}

unsafe fn extract_numeric_i128(pvar: *const u8, vt: u16) -> Option<i128> {
    let p = pvar.add(8);
    match vt {
        VT_I1 => Some(p.cast::<i8>().read_unaligned() as i128),
        VT_UI1 => Some(p.read_unaligned() as i128),
        VT_I2 => Some(p.cast::<i16>().read_unaligned() as i128),
        VT_UI2 => Some(p.cast::<u16>().read_unaligned() as i128),
        VT_I4 | VT_INT => Some(p.cast::<i32>().read_unaligned() as i128),
        VT_UI4 | VT_UINT => Some(p.cast::<u32>().read_unaligned() as i128),
        VT_I8 => Some(p.cast::<i64>().read_unaligned() as i128),
        VT_UI8 => Some(p.cast::<u64>().read_unaligned() as i128),
        VT_BOOL => Some(if p.cast::<u16>().read_unaligned() != 0 { -1 } else { 0 }),
        _ => None,
    }
}

unsafe fn write_numeric_i128(pvar: *mut u8, vt: u16, val: i128) -> Result<(), HRESULT> {
    std::ptr::write_bytes(pvar, 0, PROPVARIANT_SIZE);
    pvar.cast::<u16>().write_unaligned(vt);
    let p = pvar.add(8);
    match vt {
        VT_I1 => p.cast::<i8>().write_unaligned(i8::try_from(val).map_err(|_| MF_E_PROPERTY_TYPE_NOT_ALLOWED)?),
        VT_UI1 => p.write_unaligned(u8::try_from(val).map_err(|_| MF_E_PROPERTY_TYPE_NOT_ALLOWED)?),
        VT_I2 => p.cast::<i16>().write_unaligned(i16::try_from(val).map_err(|_| MF_E_PROPERTY_TYPE_NOT_ALLOWED)?),
        VT_UI2 => p.cast::<u16>().write_unaligned(u16::try_from(val).map_err(|_| MF_E_PROPERTY_TYPE_NOT_ALLOWED)?),
        VT_I4 | VT_INT => p.cast::<i32>().write_unaligned(i32::try_from(val).map_err(|_| MF_E_PROPERTY_TYPE_NOT_ALLOWED)?),
        VT_UI4 | VT_UINT => p.cast::<u32>().write_unaligned(u32::try_from(val).map_err(|_| MF_E_PROPERTY_TYPE_NOT_ALLOWED)?),
        VT_I8 => p.cast::<i64>().write_unaligned(i64::try_from(val).map_err(|_| MF_E_PROPERTY_TYPE_NOT_ALLOWED)?),
        VT_UI8 => p.cast::<u64>().write_unaligned(u64::try_from(val).map_err(|_| MF_E_PROPERTY_TYPE_NOT_ALLOWED)?),
        VT_R4 => p.cast::<f32>().write_unaligned(val as f32),
        VT_R8 => p.cast::<f64>().write_unaligned(val as f64),
        VT_BOOL => p.cast::<u16>().write_unaligned(if val != 0 { VARIANT_TRUE } else { VARIANT_FALSE }),
        _ => return Err(MF_E_PROPERTY_TYPE_NOT_ALLOWED),
    }
    Ok(())
}

unsafe fn change_propvariant_type(pvar: *mut u8, vt_target: u16) -> HRESULT {
    if (vt_target & !VT_TYPEMASK) != 0 {
        return MF_E_PROPERTY_VECTOR_NOT_ALLOWED;
    }
    let cur_vt = pvar.cast::<u16>().read_unaligned();
    if (cur_vt & VT_VECTOR) != 0 {
        return MF_E_PROPERTY_VECTOR_NOT_ALLOWED;
    }
    let cur_base = cur_vt & VT_TYPEMASK;
    if cur_base == vt_target {
        return S_OK;
    }
    if vt_target == VT_EMPTY {
        return destroy_propvariant_inner(pvar);
    }

    // Fast path: OLE Automation coercion handles standard VARIANT types.
    if cur_base != VT_LPWSTR && cur_base != VT_LPSTR && vt_target != VT_LPWSTR && vt_target != VT_LPSTR {
        let hr = VariantChangeType(pvar, pvar, VARIANT_NOVALUEPROP, vt_target);
        if hr >= 0 {
            return S_OK;
        }
    }

    // PROPVARIANT-specific string and integer coercions.
    match (cur_base, vt_target) {
        (VT_LPWSTR, VT_BSTR) => {
            let src = pvar.add(8).cast::<*mut u16>().read_unaligned();
            let text = match read_optional_wide_arg(src) {
                Ok(s) => s,
                Err(err) => return err,
            };
            let wide: Vec<u16> = text.encode_utf16().collect();
            let bstr = SysAllocStringLen(wide.as_ptr(), wide.len() as u32);
            if bstr.is_null() {
                return E_OUTOFMEMORY;
            }
            CoTaskMemFree(src.cast::<c_void>());
            std::ptr::write_bytes(pvar, 0, PROPVARIANT_SIZE);
            pvar.cast::<u16>().write_unaligned(VT_BSTR);
            pvar.add(8).cast::<*mut u16>().write_unaligned(bstr);
            S_OK
        }
        (VT_BSTR, VT_LPWSTR) => {
            let src = pvar.add(8).cast::<*mut u16>().read_unaligned();
            let text = match read_optional_wide_arg(src) {
                Ok(s) => s,
                Err(err) => return err,
            };
            let dup = match alloc_cotask_wide(&text) {
                Ok(p) => p,
                Err(err) => return err,
            };
            if !src.is_null() {
                SysFreeString(src);
            }
            std::ptr::write_bytes(pvar, 0, PROPVARIANT_SIZE);
            pvar.cast::<u16>().write_unaligned(VT_LPWSTR);
            pvar.add(8).cast::<*mut u16>().write_unaligned(dup);
            S_OK
        }
        (VT_LPSTR, VT_LPWSTR | VT_BSTR) => {
            let src = pvar.add(8).cast::<*mut u8>().read_unaligned();
            let text = if src.is_null() {
                String::new()
            } else {
                match read_terminated_text(src as usize, false, MAX_REG_VALUE_BYTES) {
                    Ok(s) => s,
                    Err(_) => return E_POINTER,
                }
            };
            if vt_target == VT_LPWSTR {
                let dup = match alloc_cotask_wide(&text) {
                    Ok(p) => p,
                    Err(err) => return err,
                };
                CoTaskMemFree(src.cast::<c_void>());
                std::ptr::write_bytes(pvar, 0, PROPVARIANT_SIZE);
                pvar.cast::<u16>().write_unaligned(VT_LPWSTR);
                pvar.add(8).cast::<*mut u16>().write_unaligned(dup);
            } else {
                let wide: Vec<u16> = text.encode_utf16().collect();
                let bstr = SysAllocStringLen(wide.as_ptr(), wide.len() as u32);
                if bstr.is_null() {
                    return E_OUTOFMEMORY;
                }
                CoTaskMemFree(src.cast::<c_void>());
                std::ptr::write_bytes(pvar, 0, PROPVARIANT_SIZE);
                pvar.cast::<u16>().write_unaligned(VT_BSTR);
                pvar.add(8).cast::<*mut u16>().write_unaligned(bstr);
            }
            S_OK
        }
        (VT_LPWSTR, _) => {
            let src = pvar.add(8).cast::<*mut u16>().read_unaligned();
            let text = match read_optional_wide_arg(src) {
                Ok(s) => s,
                Err(err) => return err,
            };
            let trimmed = text.trim();
            if vt_target == VT_R4 || vt_target == VT_R8 {
                let Ok(f) = trimmed.parse::<f64>() else {
                    return MF_E_PROPERTY_TYPE_NOT_ALLOWED;
                };
                CoTaskMemFree(src.cast::<c_void>());
                std::ptr::write_bytes(pvar, 0, PROPVARIANT_SIZE);
                pvar.cast::<u16>().write_unaligned(vt_target);
                if vt_target == VT_R4 {
                    pvar.add(8).cast::<f32>().write_unaligned(f as f32);
                } else {
                    pvar.add(8).cast::<f64>().write_unaligned(f);
                }
                S_OK
            } else if let Ok(v) = trimmed.parse::<i128>() {
                let mut tmp = [0u8; PROPVARIANT_SIZE];
                if let Err(err) = write_numeric_i128(tmp.as_mut_ptr(), vt_target, v) {
                    return err;
                }
                CoTaskMemFree(src.cast::<c_void>());
                std::ptr::copy_nonoverlapping(tmp.as_ptr(), pvar, PROPVARIANT_SIZE);
                S_OK
            } else {
                MF_E_PROPERTY_TYPE_NOT_ALLOWED
            }
        }
        (_, VT_LPWSTR) => {
            let formatted = if let Some(v) = extract_numeric_i128(pvar, cur_base) {
                v.to_string()
            } else if cur_base == VT_R4 {
                format!("{}", pvar.add(8).cast::<f32>().read_unaligned())
            } else if cur_base == VT_R8 {
                format!("{}", pvar.add(8).cast::<f64>().read_unaligned())
            } else {
                return MF_E_PROPERTY_TYPE_NOT_ALLOWED;
            };
            let dup = match alloc_cotask_wide(&formatted) {
                Ok(p) => p,
                Err(err) => return err,
            };
            std::ptr::write_bytes(pvar, 0, PROPVARIANT_SIZE);
            pvar.cast::<u16>().write_unaligned(VT_LPWSTR);
            pvar.add(8).cast::<*mut u16>().write_unaligned(dup);
            S_OK
        }
        _ => {
            if let Some(v) = extract_numeric_i128(pvar, cur_base) {
                let mut tmp = [0u8; PROPVARIANT_SIZE];
                match write_numeric_i128(tmp.as_mut_ptr(), vt_target, v) {
                    Ok(()) => {
                        std::ptr::copy_nonoverlapping(tmp.as_ptr(), pvar, PROPVARIANT_SIZE);
                        S_OK
                    }
                    Err(err) => err,
                }
            } else {
                MF_E_PROPERTY_TYPE_NOT_ALLOWED
            }
        }
    }
}

/// Retail `mfplat.dll`:
/// `HRESULT CopyPropVariant(PROPVARIANT *pDst, const PROPVARIANT *pSrc, VARTYPE vtTarget)`.
pub unsafe extern "win64" fn CopyPropVariant(
    p_dst: *mut u8,
    p_src: *const u8,
    vt_target: u16,
) -> HRESULT {
    if p_dst.is_null() || p_src.is_null() {
        return E_INVALIDARG;
    }
    if !writable_bytes(p_dst, PROPVARIANT_SIZE) || !readable(p_src, PROPVARIANT_SIZE) {
        return E_POINTER;
    }
    if (p_dst as usize).abs_diff(p_src as usize) < PROPVARIANT_SIZE {
        return E_POINTER;
    }
    let src = p_src.cast::<[u8; PROPVARIANT_SIZE]>().read_unaligned();
    let src_vt = u16::from_le_bytes([src[0], src[1]]);
    if !supported_variant(src_vt) || !supported_variant(vt_target) {
        return MF_E_PROPERTY_TYPE_NOT_ALLOWED;
    }
    let mut tmp = [0u8; PROPVARIANT_SIZE];
    let hr = copy_propvariant_raw(tmp.as_mut_ptr(), src.as_ptr());
    if hr < 0 {
        return hr;
    }
    if vt_target != src_vt {
        let hr = change_propvariant_type(tmp.as_mut_ptr(), vt_target);
        if hr < 0 {
            let _ = destroy_propvariant_inner(tmp.as_mut_ptr());
            return hr;
        }
    }
    if crate::kernel32::memory::write_guest_io_bytes(p_dst, &tmp).is_err() {
        let _ = destroy_propvariant_inner(tmp.as_mut_ptr());
        return E_POINTER;
    }
    S_OK
}

// ============================================================================
// MFGetConfigurationDWORD / String / Store / Policy
// ============================================================================

fn split_config_key_and_value(base: &str, name: &str) -> (String, String) {
    match name.rsplit_once('\\') {
        Some((sub, val)) => {
            let trimmed = sub.trim_start_matches('\\');
            let key = if trimmed.is_empty() {
                base.to_string()
            } else {
                format!("{base}\\{trimmed}")
            };
            (key, val.to_string())
        }
        None => (base.to_string(), name.to_string()),
    }
}

fn join_config_key(base: &str, sub: &str) -> String {
    let trimmed = sub.trim_matches('\\');
    if trimmed.is_empty() {
        base.to_string()
    } else {
        format!("{base}\\{trimmed}")
    }
}

/// Retail `mfplat.dll`:
/// `HRESULT MFGetConfigurationDWORD(DWORD dwScope, LPCWSTR pszName, DWORD *pdwValue)`.
pub unsafe extern "win64" fn MFGetConfigurationDWORD(
    dw_scope: u32,
    psz_name: *const u16,
    pdw_value: *mut u32,
) -> HRESULT {
    if !writable(pdw_value) {
        return E_POINTER;
    }
    pdw_value.write_unaligned(0);
    let name = match read_wide_arg(psz_name) {
        Ok(s) => s,
        Err(err) => return err,
    };

    let (key_path, val_name) = split_config_key_and_value(MF_CONFIG_ROOT, &name);
    let wide_key = to_wide_z(&key_path);
    let mut hkey: HANDLE = null_mut();
    let open_err = RegOpenKeyExW(scope_hkey(dw_scope), wide_key.as_ptr(), 0, KEY_READ, &mut hkey);
    if open_err != 0 {
        return hresult_from_win32(open_err);
    }

    let hr = if val_name.is_empty() {
        S_OK
    } else {
        let wide_val = to_wide_z(&val_name);
        let mut tmp: u32 = 0;
        let mut cb: u32 = 4;
        let err = RegGetValueW(
            hkey,
            null(),
            wide_val.as_ptr(),
            RRF_RT_REG_DWORD,
            null_mut(),
            (&mut tmp as *mut u32).cast::<c_void>(),
            &mut cb,
        );
        if err == 0 {
            pdw_value.write_unaligned(tmp);
            S_OK
        } else {
            E_FAIL
        }
    };

    let _ = RegCloseKey(hkey);
    hr
}

/// Retail `mfplat.dll`:
/// `HRESULT MFGetConfigurationString(DWORD dwScope, LPCWSTR pszName, LPWSTR pwszValue, DWORD *pcchValue)`.
pub unsafe extern "win64" fn MFGetConfigurationString(
    dw_scope: u32,
    psz_name: *const u16,
    pwsz_value: *mut u16,
    pcch_value: *mut u32,
) -> HRESULT {
    if !writable(pcch_value) {
        return E_POINTER;
    }
    let name = match read_wide_arg(psz_name) {
        Ok(s) => s,
        Err(err) => return err,
    };

    let (key_path, val_name) = split_config_key_and_value(MF_CONFIG_ROOT, &name);
    let wide_key = to_wide_z(&key_path);
    let mut hkey: HANDLE = null_mut();
    let open_err = RegOpenKeyExW(scope_hkey(dw_scope), wide_key.as_ptr(), 0, KEY_READ, &mut hkey);
    if open_err != 0 {
        return hresult_from_win32(open_err);
    }

    let wide_val = to_wide_z(&val_name);
    let hr = if pwsz_value.is_null() {
        let mut cb: u32 = 0;
        let err = RegGetValueW(
            hkey,
            null(),
            wide_val.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            null_mut(),
            &mut cb,
        );
        if err == 0 {
            pcch_value.write_unaligned(cb / 2);
            S_OK
        } else {
            E_FAIL
        }
    } else {
        let cap_chars = pcch_value.read_unaligned() as usize;
        let Some(cap_bytes) = cap_chars.checked_mul(2) else {
            let _ = RegCloseKey(hkey);
            return E_INVALIDARG;
        };
        if cap_bytes > MAX_REG_VALUE_BYTES {
            let _ = RegCloseKey(hkey);
            return E_INVALIDARG;
        }
        if cap_bytes > 0 && !writable_bytes(pwsz_value.cast::<u8>(), cap_bytes) {
            let _ = RegCloseKey(hkey);
            return E_POINTER;
        }
        let mut local = vec![0u8; cap_bytes];
        let mut cb = cap_bytes as u32;
        let err = RegGetValueW(
            hkey,
            null(),
            wide_val.as_ptr(),
            RRF_RT_REG_SZ,
            null_mut(),
            local.as_mut_ptr().cast::<c_void>(),
            &mut cb,
        );
        if err == 0 {
            let copy_len = (cb as usize).min(local.len());
            if copy_len > 0 {
                std::ptr::copy_nonoverlapping(local.as_ptr(), pwsz_value.cast::<u8>(), copy_len);
            }
            pcch_value.write_unaligned(cb / 2);
            S_OK
        } else {
            E_FAIL
        }
    };

    let _ = RegCloseKey(hkey);
    hr
}

// ----------------------------------------------------------------------------
// 7-slot Registry-Backed Configuration Store COM Object
// Verified vtable layout (`0x1800ba3d8` / `0x1801afe28`):
//   [0] QueryInterface -> E_NOINTERFACE
//   [1] AddRef
//   [2] Release
//   [3] GetValue(LPCWSTR name, PROPVARIANT *out)
//   [4] SetValue(LPCWSTR name, const PROPVARIANT *val)
//   [5] GetCount(DWORD *outCount)
//   [6] GetNameAt(DWORD index, BSTR *outName)
// ----------------------------------------------------------------------------

#[repr(C)]
struct ConfigStoreObj {
    vtbl: *const usize,
    refs: AtomicU32,
    hkey: HANDLE,
    flags: u32,
}

static CONFIG_STORE_VTBL: OnceLock<[usize; 7]> = OnceLock::new();

fn config_store_vtable() -> *const usize {
    register_vtable_once(&CONFIG_STORE_VTBL, || {
        [
            cs_query_interface as *const () as usize,
            cs_add_ref as *const () as usize,
            cs_release as *const () as usize,
            cs_get_value as *const () as usize,
            cs_set_value as *const () as usize,
            cs_get_count as *const () as usize,
            cs_get_name_at as *const () as usize,
        ]
    })
}

unsafe extern "win64" fn cs_query_interface(
    _this: *mut c_void,
    _riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if writable(ppv) {
        ppv.write_unaligned(null_mut());
    }
    E_NOINTERFACE
}

unsafe extern "win64" fn cs_add_ref(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let obj = &*(this as *const ConfigStoreObj);
    obj.refs.fetch_add(1, Ordering::Relaxed).wrapping_add(1)
}

unsafe extern "win64" fn cs_release(this: *mut c_void) -> u32 {
    if this.is_null() {
        return 0;
    }
    let obj = &*(this as *const ConfigStoreObj);
    let prev = obj.refs.fetch_sub(1, Ordering::AcqRel);
    let next = prev.wrapping_sub(1);
    if next == 0 {
        let boxed = Box::from_raw(this as *mut ConfigStoreObj);
        if !boxed.hkey.is_null() {
            let _ = RegCloseKey(boxed.hkey);
        }
    }
    next
}

unsafe extern "win64" fn cs_get_value(
    this: *mut c_void,
    psz_name: *const u16,
    pvar: *mut u8,
) -> HRESULT {
    if this.is_null() || !writable_bytes(pvar, PROPVARIANT_SIZE) {
        return E_POINTER;
    }
    let obj = &*(this as *const ConfigStoreObj);
    if obj.hkey.is_null() {
        return E_FAIL;
    }
    let name = match read_optional_wide_arg(psz_name) {
        Ok(s) => s,
        Err(err) => return err,
    };
    let wide_name = to_wide_z(&name);

    let mut reg_type: u32 = 0;
    let mut cb: u32 = 0;
    let err = RegQueryValueExW(
        obj.hkey,
        wide_name.as_ptr(),
        null_mut(),
        &mut reg_type,
        null_mut(),
        &mut cb,
    );
    if err != 0 {
        return MF_E_PROPERTY_NOT_FOUND;
    }

    match reg_type {
        REG_DWORD => {
            let mut val: u32 = 0;
            let mut len: u32 = 4;
            let e2 = RegQueryValueExW(
                obj.hkey,
                wide_name.as_ptr(),
                null_mut(),
                &mut reg_type,
                (&mut val as *mut u32).cast::<u8>(),
                &mut len,
            );
            if e2 != 0 {
                return MF_E_PROPERTY_NOT_FOUND;
            }
            std::ptr::write_bytes(pvar, 0, PROPVARIANT_SIZE);
            pvar.cast::<u16>().write_unaligned(VT_I4);
            pvar.add(8).cast::<u32>().write_unaligned(val);
            S_OK
        }
        REG_QWORD => {
            let mut val: u64 = 0;
            let mut len: u32 = 8;
            let e2 = RegQueryValueExW(
                obj.hkey,
                wide_name.as_ptr(),
                null_mut(),
                &mut reg_type,
                (&mut val as *mut u64).cast::<u8>(),
                &mut len,
            );
            if e2 != 0 {
                return MF_E_PROPERTY_NOT_FOUND;
            }
            std::ptr::write_bytes(pvar, 0, PROPVARIANT_SIZE);
            pvar.cast::<u16>().write_unaligned(VT_I8);
            pvar.add(8).cast::<u64>().write_unaligned(val);
            S_OK
        }
        REG_SZ | REG_EXPAND_SZ => {
            let byte_len = cb as usize;
            if byte_len > MAX_REG_VALUE_BYTES {
                return E_OUTOFMEMORY;
            }
            let alloc_len = byte_len.saturating_add(2);
            let dst = CoTaskMemAlloc(alloc_len).cast::<u8>();
            if dst.is_null() {
                return E_OUTOFMEMORY;
            }
            std::ptr::write_bytes(dst, 0, alloc_len);
            let mut len = cb;
            let e2 = RegQueryValueExW(
                obj.hkey,
                wide_name.as_ptr(),
                null_mut(),
                &mut reg_type,
                dst,
                &mut len,
            );
            if e2 != 0 {
                CoTaskMemFree(dst.cast::<c_void>());
                return MF_E_PROPERTY_NOT_FOUND;
            }
            std::ptr::write_bytes(pvar, 0, PROPVARIANT_SIZE);
            pvar.cast::<u16>().write_unaligned(VT_LPWSTR);
            pvar.add(8).cast::<*mut u8>().write_unaligned(dst);
            S_OK
        }
        _ => MF_E_INVALIDTYPE,
    }
}

unsafe extern "win64" fn cs_set_value(
    this: *mut c_void,
    psz_name: *const u16,
    pvar: *const u8,
) -> HRESULT {
    if this.is_null() || !readable(pvar, PROPVARIANT_SIZE) {
        return E_POINTER;
    }
    let obj = &*(this as *const ConfigStoreObj);
    if obj.hkey.is_null() {
        return E_FAIL;
    }
    let name = match read_optional_wide_arg(psz_name) {
        Ok(s) => s,
        Err(err) => return err,
    };
    let wide_name = to_wide_z(&name);
    let vt = pvar.cast::<u16>().read_unaligned();

    let win_err = match vt {
        VT_EMPTY => {
            if (obj.flags & CONFIG_FLAG_SUBKEYS) != 0 {
                RegDeleteKeyW(obj.hkey, wide_name.as_ptr())
            } else {
                RegDeleteValueW(obj.hkey, wide_name.as_ptr())
            }
        }
        VT_I4 => {
            let mut raw = [0u8; 4];
            std::ptr::copy_nonoverlapping(pvar.add(8), raw.as_mut_ptr(), 4);
            RegSetValueExW(obj.hkey, wide_name.as_ptr(), 0, REG_DWORD, raw.as_ptr(), 4)
        }
        VT_LPWSTR => {
            let s_ptr = pvar.add(8).cast::<*const u16>().read_unaligned();
            if s_ptr.is_null() {
                RegSetValueExW(obj.hkey, wide_name.as_ptr(), 0, REG_SZ, null(), 0)
            } else {
                let mut bytes = match read_terminated_bytes::<2>(
                    s_ptr as usize,
                    MAX_REG_VALUE_BYTES / 2,
                ) {
                    Ok(b) => b,
                    Err(_) => return E_POINTER,
                };
                bytes.extend_from_slice(&[0, 0]);
                RegSetValueExW(
                    obj.hkey,
                    wide_name.as_ptr(),
                    0,
                    REG_SZ,
                    bytes.as_ptr(),
                    bytes.len() as u32,
                )
            }
        }
        _ => return MF_E_INVALIDTYPE,
    };

    if win_err == 0 {
        S_OK
    } else {
        hresult_from_win32(win_err)
    }
}

unsafe extern "win64" fn cs_get_count(this: *mut c_void, pc_values: *mut u32) -> HRESULT {
    if this.is_null() || !writable(pc_values) {
        return E_POINTER;
    }
    let obj = &*(this as *const ConfigStoreObj);
    if obj.hkey.is_null() {
        pc_values.write_unaligned(0);
        return S_OK;
    }
    let mut subkeys: u32 = 0;
    let mut values: u32 = 0;
    let err = RegQueryInfoKeyW(
        obj.hkey,
        null_mut(),
        null_mut(),
        null_mut(),
        &mut subkeys,
        null_mut(),
        null_mut(),
        &mut values,
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
    );
    let count = if err != 0 {
        0
    } else if (obj.flags & CONFIG_FLAG_SUBKEYS) != 0 {
        subkeys
    } else {
        values
    };
    pc_values.write_unaligned(count);
    S_OK
}

unsafe extern "win64" fn cs_get_name_at(
    this: *mut c_void,
    dw_index: u32,
    pbstr_name: *mut *mut u16,
) -> HRESULT {
    if this.is_null() || !writable(pbstr_name) {
        return E_POINTER;
    }
    pbstr_name.write_unaligned(null_mut());
    let obj = &*(this as *const ConfigStoreObj);
    if obj.hkey.is_null() {
        return MF_E_INVALIDINDEX;
    }

    let mut max_subkey: u32 = 0;
    let mut max_value: u32 = 0;
    let q_err = RegQueryInfoKeyW(
        obj.hkey,
        null_mut(),
        null_mut(),
        null_mut(),
        null_mut(),
        &mut max_subkey,
        null_mut(),
        null_mut(),
        &mut max_value,
        null_mut(),
        null_mut(),
        null_mut(),
    );
    if q_err != 0 {
        return if (obj.flags & CONFIG_FLAG_SUBKEYS) != 0 {
            hresult_from_win32(q_err)
        } else {
            MF_E_INVALIDINDEX
        };
    }

    let max_len = if (obj.flags & CONFIG_FLAG_SUBKEYS) != 0 {
        max_subkey
    } else {
        max_value
    } as usize;
    let cap = max_len.min(MAX_REG_PATH_CHARS).saturating_add(2);
    let mut buf = vec![0u16; cap];
    let mut cch = buf.len() as u32;

    let enum_err = if (obj.flags & CONFIG_FLAG_SUBKEYS) != 0 {
        RegEnumKeyExW(
            obj.hkey,
            dw_index,
            buf.as_mut_ptr(),
            &mut cch,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        )
    } else {
        RegEnumValueW(
            obj.hkey,
            dw_index,
            buf.as_mut_ptr(),
            &mut cch,
            null_mut(),
            null_mut(),
            null_mut(),
            null_mut(),
        )
    };
    if enum_err != 0 {
        return if (obj.flags & CONFIG_FLAG_SUBKEYS) != 0 {
            hresult_from_win32(enum_err)
        } else {
            MF_E_INVALIDINDEX
        };
    }

    let bstr = SysAllocStringLen(buf.as_ptr(), cch);
    if bstr.is_null() {
        return E_OUTOFMEMORY;
    }
    pbstr_name.write_unaligned(bstr);
    S_OK
}

fn box_config_store(hkey: HANDLE, flags: u32) -> *mut c_void {
    Box::into_raw(Box::new(ConfigStoreObj {
        vtbl: config_store_vtable(),
        refs: AtomicU32::new(1),
        hkey,
        flags,
    })) as *mut c_void
}

/// Retail `mfplat.dll`:
/// `HRESULT MFGetConfigurationStore(DWORD dwScope, LPCWSTR pszPath, DWORD dwFlags, void **ppStore)`.
pub unsafe extern "win64" fn MFGetConfigurationStore(
    dw_scope: u32,
    psz_path: *const u16,
    dw_flags: u32,
    pp_store: *mut *mut c_void,
) -> HRESULT {
    if !writable(pp_store) {
        return E_POINTER;
    }
    pp_store.write_unaligned(null_mut());
    let sub = match read_optional_wide_arg(psz_path) {
        Ok(s) => s,
        Err(err) => return err,
    };

    let full_key = join_config_key(MF_CONFIG_ROOT, &sub);
    let wide_key = to_wide_z(&full_key);
    let mut hkey: HANDLE = null_mut();
    let err = if (dw_flags & CONFIG_FLAG_CREATE) != 0 {
        let mut disp: u32 = 0;
        RegCreateKeyExW(
            scope_hkey(dw_scope),
            wide_key.as_ptr(),
            0,
            null_mut(),
            0,
            KEY_ALL_ACCESS,
            null_mut(),
            &mut hkey,
            &mut disp,
        )
    } else {
        RegOpenKeyExW(scope_hkey(dw_scope), wide_key.as_ptr(), 0, KEY_READ, &mut hkey)
    };
    if err != 0 {
        hkey = null_mut();
    }

    pp_store.write_unaligned(box_config_store(hkey, dw_flags));
    S_OK
}

/// Retail `mfplat.dll`:
/// `HRESULT MFGetConfigurationPolicy(DWORD dwScope, LPCWSTR pszPath, LPCWSTR pszEnableValue, void **ppStore)`.
pub unsafe extern "win64" fn MFGetConfigurationPolicy(
    dw_scope: u32,
    psz_path: *const u16,
    psz_enable_value: *const u16,
    pp_store: *mut *mut c_void,
) -> HRESULT {
    if !writable(pp_store) {
        return E_POINTER;
    }
    pp_store.write_unaligned(null_mut());
    let sub = match read_optional_wide_arg(psz_path) {
        Ok(s) => s,
        Err(err) => return err,
    };
    let enable_name = match read_optional_wide_arg(psz_enable_value) {
        Ok(s) => s,
        Err(err) => return err,
    };

    let full_key = join_config_key(MF_POLICY_ROOT, &sub);
    let wide_key = to_wide_z(&full_key);
    let mut hkey: HANDLE = null_mut();
    let open_err = RegOpenKeyExW(scope_hkey(dw_scope), wide_key.as_ptr(), 0, KEY_READ, &mut hkey);
    if open_err != 0 {
        return hresult_from_win32(open_err);
    }

    let wide_enable = to_wide_z(&enable_name);
    let mut reg_type: u32 = 0;
    let mut enabled: u32 = 0;
    let mut cb: u32 = 4;
    let q_err = RegQueryValueExW(
        hkey,
        wide_enable.as_ptr(),
        null_mut(),
        &mut reg_type,
        (&mut enabled as *mut u32).cast::<u8>(),
        &mut cb,
    );
    if q_err != 0 {
        let _ = RegCloseKey(hkey);
        return hresult_from_win32(q_err);
    }

    if reg_type != REG_DWORD || enabled != 1 {
        let _ = RegCloseKey(hkey);
        hkey = null_mut();
    }

    pp_store.write_unaligned(box_config_store(hkey, 0));
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_slot;

    fn read_wide_z(ptr: *const u16) -> String {
        if ptr.is_null() {
            return String::new();
        }
        unsafe {
            let mut n = 0usize;
            while ptr.add(n).read_unaligned() != 0 {
                n += 1;
            }
            let slice: Vec<u16> = (0..n).map(|i| ptr.add(i).read_unaligned()).collect();
            String::from_utf16_lossy(&slice)
        }
    }

    #[test]
    fn platform_version_and_random_number() {
        unsafe {
            let prev = MFGetPlatformVersion();
            record_platform_version(0x0002_0070);
            assert_eq!(MFGetPlatformVersion(), 0x0002_0070);
            record_platform_version(0x0001_0070);
            assert_eq!(MFGetPlatformVersion(), 0x0001_0070);
            record_platform_version(prev);

            let mut buf = [0u8; 32];
            assert_eq!(MFGetRandomNumber(null_mut(), 16), E_INVALIDARG);
            assert_eq!(MFGetRandomNumber(buf.as_mut_ptr(), 0), E_INVALIDARG);
            assert_eq!(MFGetRandomNumber(buf.as_mut_ptr(), 32), S_OK);
            assert!(buf.iter().any(|&b| b != 0));
        }
    }

    #[test]
    fn variant_rejects_aliases_before_free_and_preserves_decimal_tag() {
        unsafe {
            let mut bytes = [0u8; 32];
            let pv = bytes.as_mut_ptr();
            assert_eq!(CreatePropVariant(pv, VT_DECIMAL, [0u8;16].as_ptr(), 16), S_OK);
            assert_eq!(pv.cast::<u16>().read_unaligned(), VT_DECIMAL);
            assert_eq!(CreatePropVariant(pv, VT_I4, pv.add(8), 4), E_INVALIDARG);
            assert_eq!(CopyPropVariant(pv.add(1), pv, VT_DECIMAL), E_POINTER);
            assert_eq!(DestroyPropVariant(pv), S_OK);
            let slots = CoTaskMemAlloc(32).cast::<u8>();
            let data = CoTaskMemAlloc(4);
            for i in [0, 16] {
                slots.add(i).cast::<u32>().write_unaligned(4);
                slots.add(i + 8).cast::<*mut c_void>().write_unaligned(data);
            }
            pv.cast::<u16>().write_unaligned(VT_VECTOR_BLOB);
            pv.add(8).cast::<u32>().write_unaligned(2);
            pv.add(16).cast::<*mut u8>().write_unaligned(slots);
            assert_eq!(DestroyPropVariant(pv), E_INVALIDARG);
            assert!(crate::misc::combase::malloc::owns(data));
            pv.add(8).cast::<u32>().write_unaligned(1);
            assert_eq!(DestroyPropVariant(pv), S_OK);
        }
    }

    #[test]
    fn propvariant_create_copy_coerce_destroy_roundtrip() {
        unsafe {
            // Unaligned 24-byte PROPVARIANT buffers.
            let mut raw_a = [0u8; PROPVARIANT_SIZE + 3];
            let mut raw_b = [0u8; PROPVARIANT_SIZE + 3];
            let pv_a = raw_a.as_mut_ptr().add(1);
            let pv_b = raw_b.as_mut_ptr().add(1);

            // VT_UI4
            let n: u32 = 0x1234_5678;
            assert_eq!(CreatePropVariant(pv_a, VT_UI4, (&n as *const u32).cast(), 4), S_OK);
            assert_eq!(pv_a.cast::<u16>().read_unaligned(), VT_UI4);
            assert_eq!(pv_a.add(8).cast::<u32>().read_unaligned(), n);

            // Same-type copy + self-copy rejection
            assert_eq!(CopyPropVariant(pv_a, pv_a, VT_UI4), E_POINTER);
            assert_eq!(CopyPropVariant(pv_b, pv_a, VT_UI4), S_OK);
            assert_eq!(pv_b.add(8).cast::<u32>().read_unaligned(), n);
            assert_eq!(DestroyPropVariant(pv_b), S_OK);

            // Coercing copy VT_UI4 -> VT_I8 and VT_LPWSTR
            assert_eq!(CopyPropVariant(pv_b, pv_a, VT_I8), S_OK);
            assert_eq!(pv_b.cast::<u16>().read_unaligned(), VT_I8);
            assert_eq!(pv_b.add(8).cast::<i64>().read_unaligned(), n as i64);
            assert_eq!(DestroyPropVariant(pv_b), S_OK);

            assert_eq!(CopyPropVariant(pv_b, pv_a, VT_LPWSTR), S_OK);
            assert_eq!(pv_b.cast::<u16>().read_unaligned(), VT_LPWSTR);
            assert_eq!(read_wide_z(pv_b.add(8).cast::<*const u16>().read_unaligned()), "305419896");
            assert_eq!(DestroyPropVariant(pv_b), S_OK);
            assert_eq!(DestroyPropVariant(pv_a), S_OK);

            // VT_BOOL any-nonzero byte normalization
            let nz = [0u8, 1u8];
            assert_eq!(CreatePropVariant(pv_a, VT_BOOL, nz.as_ptr(), 2), S_OK);
            assert_eq!(pv_a.add(8).cast::<u16>().read_unaligned(), VARIANT_TRUE);
            assert_eq!(DestroyPropVariant(pv_a), S_OK);

            // VT_LPSTR -> VT_LPWSTR, VT_BSTR -> VT_LPWSTR
            let ansi = b"hello\0";
            assert_eq!(CreatePropVariant(pv_a, VT_LPSTR, ansi.as_ptr(), ansi.len() as u32), S_OK);
            assert_eq!(pv_a.cast::<u16>().read_unaligned(), VT_LPWSTR);
            assert_eq!(read_wide_z(pv_a.add(8).cast::<*const u16>().read_unaligned()), "hello");
            assert_eq!(CopyPropVariant(pv_b, pv_a, VT_BSTR), S_OK);
            assert_eq!(pv_b.cast::<u16>().read_unaligned(), VT_BSTR);
            assert_eq!(read_wide_z(pv_b.add(8).cast::<*const u16>().read_unaligned()), "hello");
            assert_eq!(DestroyPropVariant(pv_b), S_OK);
            assert_eq!(DestroyPropVariant(pv_a), S_OK);

            // VT_BLOB & VT_CLSID & error paths
            let blob = [1u8, 2, 3, 4, 5];
            assert_eq!(CreatePropVariant(pv_a, VT_BLOB, blob.as_ptr(), 5), S_OK);
            assert_eq!(pv_a.add(8).cast::<u32>().read_unaligned(), 5);
            assert_eq!(DestroyPropVariant(pv_a), S_OK);

            let guid = [0xAAu8; 16];
            assert_eq!(CreatePropVariant(pv_a, VT_CLSID, guid.as_ptr(), 16), S_OK);
            assert_eq!(DestroyPropVariant(pv_a), S_OK);

            assert_eq!(CreatePropVariant(pv_a, VT_VECTOR | VT_UI1, blob.as_ptr(), 5), MF_E_PROPERTY_VECTOR_NOT_ALLOWED);
            assert_eq!(CreatePropVariant(pv_a, VT_R8, guid.as_ptr(), 8), E_INVALIDARG);

            // VT_VECTOR | VT_BLOB deep copy and destroy
            let elems = CoTaskMemAlloc(16).cast::<u8>();
            let inner = CoTaskMemAlloc(3).cast::<u8>();
            std::ptr::copy_nonoverlapping([7u8, 8, 9].as_ptr(), inner, 3);
            elems.cast::<u32>().write_unaligned(3);
            elems.add(8).cast::<*mut u8>().write_unaligned(inner);
            std::ptr::write_bytes(pv_a, 0, PROPVARIANT_SIZE);
            pv_a.cast::<u16>().write_unaligned(VT_VECTOR_BLOB);
            pv_a.add(8).cast::<u32>().write_unaligned(1);
            pv_a.add(16).cast::<*mut u8>().write_unaligned(elems);
            assert_eq!(CopyPropVariant(pv_b, pv_a, VT_VECTOR_BLOB), S_OK);
            assert_eq!(DestroyPropVariant(pv_b), S_OK);
            assert_eq!(DestroyPropVariant(pv_a), S_OK);

            // Valid COM object refcounting through CreatePropVariant / CopyPropVariant / DestroyPropVariant
            let unk = box_config_store(null_mut(), 0);
            assert_eq!(
                CreatePropVariant(pv_a, VT_UNKNOWN, (&unk as *const *mut c_void).cast(), 8),
                S_OK
            );
            assert_eq!(CopyPropVariant(pv_b, pv_a, VT_UNKNOWN), S_OK);
            assert_eq!(DestroyPropVariant(pv_b), S_OK);
            assert_eq!(DestroyPropVariant(pv_a), S_OK);
            assert_eq!(cs_release(unk), 0);

            // Corrupted COM pointer in VT_UNKNOWN rejected safely
            let bogus: usize = 0x1234;
            assert_eq!(
                CreatePropVariant(pv_a, VT_UNKNOWN, (&bogus as *const usize).cast(), 8),
                E_POINTER
            );
            assert_eq!(pv_a.cast::<u16>().read_unaligned(), VT_EMPTY);
        }
    }

    #[test]
    fn configuration_dword_string_store_and_policy() {
        unsafe {
            let sub = "_var54_unit_cfg";
            let wide_sub = to_wide_z(sub);
            let mut store: *mut c_void = null_mut();
            assert_eq!(MFGetConfigurationStore(1, wide_sub.as_ptr(), CONFIG_FLAG_CREATE, &mut store), S_OK);
            assert!(!store.is_null());

            // QI returns E_NOINTERFACE per retail contract.
            let mut qi_out: *mut c_void = store;
            assert_eq!(com_call_slot(store, 0, 0, (&mut qi_out as *mut *mut c_void) as u64, 0), E_NOINTERFACE);
            assert!(qi_out.is_null());

            // SetValue DWORD + LPWSTR via store
            let mut pv = [0u8; PROPVARIANT_SIZE];
            let d: u32 = 42;
            assert_eq!(CreatePropVariant(pv.as_mut_ptr(), VT_I4, (&d as *const u32).cast(), 4), S_OK);
            let w_dw = to_wide_z("Answer");
            assert_eq!(com_call_slot(store, 4, w_dw.as_ptr() as u64, pv.as_ptr() as u64, 0), S_OK);
            assert_eq!(DestroyPropVariant(pv.as_mut_ptr()), S_OK);

            let w_val = to_wide_z("alpha");
            assert_eq!(
                CreatePropVariant(pv.as_mut_ptr(), VT_LPWSTR, w_val.as_ptr().cast(), (w_val.len() * 2) as u32),
                S_OK
            );
            let w_str = to_wide_z("Label");
            assert_eq!(com_call_slot(store, 4, w_str.as_ptr() as u64, pv.as_ptr() as u64, 0), S_OK);
            assert_eq!(DestroyPropVariant(pv.as_mut_ptr()), S_OK);

            // Read back via MFGetConfigurationDWORD and MFGetConfigurationString
            let w_dw_path = to_wide_z("_var54_unit_cfg\\Answer");
            let mut got_dw = 0u32;
            assert_eq!(MFGetConfigurationDWORD(1, w_dw_path.as_ptr(), &mut got_dw), S_OK);
            assert_eq!(got_dw, 42);

            let w_str_path = to_wide_z("_var54_unit_cfg\\Label");
            let mut cch = 0u32;
            assert_eq!(MFGetConfigurationString(1, w_str_path.as_ptr(), null_mut(), &mut cch), S_OK);
            assert_eq!(cch, 6);
            let mut sbuf = vec![0u16; cch as usize];
            assert_eq!(MFGetConfigurationString(1, w_str_path.as_ptr(), sbuf.as_mut_ptr(), &mut cch), S_OK);
            assert_eq!(read_wide_z(sbuf.as_ptr()), "alpha");

            // GetCount + GetNameAt + GetValue via store
            let mut cnt = 0u32;
            assert_eq!(com_call_slot(store, 5, (&mut cnt as *mut u32) as u64, 0, 0), S_OK);
            assert_eq!(cnt, 2);

            let mut bstr: *mut u16 = null_mut();
            assert_eq!(com_call_slot(store, 6, 0, (&mut bstr as *mut *mut u16) as u64, 0), S_OK);
            assert!(!bstr.is_null());
            SysFreeString(bstr);

            assert_eq!(com_call_slot(store, 3, w_str.as_ptr() as u64, pv.as_mut_ptr() as u64, 0), S_OK);
            assert_eq!(pv.as_ptr().cast::<u16>().read_unaligned(), VT_LPWSTR);
            assert_eq!(read_wide_z(pv.as_ptr().add(8).cast::<*const u16>().read_unaligned()), "alpha");
            assert_eq!(DestroyPropVariant(pv.as_mut_ptr()), S_OK);

            // Release store & clean up HKCU test key
            assert_eq!(cs_release(store), 0);
            let parent_key = to_wide_z(MF_CONFIG_ROOT);
            let mut hparent: HANDLE = null_mut();
            if RegOpenKeyExW(HKEY_CURRENT_USER, parent_key.as_ptr(), 0, KEY_ALL_ACCESS, &mut hparent) == 0 {
                let _ = RegDeleteKeyW(hparent, wide_sub.as_ptr());
                let _ = RegCloseKey(hparent);
            }

            // MFGetConfigurationPolicy positive + disabled cases
            let pol_sub = "_var54_unit_pol";
            let pol_full = to_wide_z(&format!("{MF_POLICY_ROOT}\\{pol_sub}"));
            let mut hpol: HANDLE = null_mut();
            let mut disp: u32 = 0;
            assert_eq!(
                RegCreateKeyExW(HKEY_CURRENT_USER, pol_full.as_ptr(), 0, null_mut(), 0, KEY_ALL_ACCESS, null_mut(), &mut hpol, &mut disp),
                0
            );
            let w_en = to_wide_z("Enabled");
            let one: u32 = 1;
            let zero: u32 = 0;
            let w_dis = to_wide_z("Disabled");
            let w_setting = to_wide_z("Setting");
            let setting_val: u32 = 99;
            assert_eq!(RegSetValueExW(hpol, w_en.as_ptr(), 0, REG_DWORD, (&one as *const u32).cast(), 4), 0);
            assert_eq!(RegSetValueExW(hpol, w_dis.as_ptr(), 0, REG_DWORD, (&zero as *const u32).cast(), 4), 0);
            assert_eq!(RegSetValueExW(hpol, w_setting.as_ptr(), 0, REG_DWORD, (&setting_val as *const u32).cast(), 4), 0);
            let _ = RegCloseKey(hpol);

            let w_pol_sub = to_wide_z(pol_sub);
            let mut pstore: *mut c_void = null_mut();
            assert_eq!(MFGetConfigurationPolicy(1, w_pol_sub.as_ptr(), w_en.as_ptr(), &mut pstore), S_OK);
            assert!(!pstore.is_null());
            assert_eq!(com_call_slot(pstore, 3, w_setting.as_ptr() as u64, pv.as_mut_ptr() as u64, 0), S_OK);
            assert_eq!(pv.as_ptr().cast::<u16>().read_unaligned(), VT_I4);
            assert_eq!(pv.as_ptr().add(8).cast::<u32>().read_unaligned(), 99);
            assert_eq!(DestroyPropVariant(pv.as_mut_ptr()), S_OK);
            assert_eq!(cs_release(pstore), 0);

            // Policy with Enabled==0 returns S_OK with empty/closed store (GetValue -> E_FAIL).
            let mut dstore: *mut c_void = null_mut();
            assert_eq!(MFGetConfigurationPolicy(1, w_pol_sub.as_ptr(), w_dis.as_ptr(), &mut dstore), S_OK);
            assert!(!dstore.is_null());
            assert_eq!(com_call_slot(dstore, 3, w_setting.as_ptr() as u64, pv.as_mut_ptr() as u64, 0), E_FAIL);
            assert_eq!(cs_release(dstore), 0);

            // Clean up policy test key
            let pol_root = to_wide_z(MF_POLICY_ROOT);
            let mut hpol_root: HANDLE = null_mut();
            if RegOpenKeyExW(HKEY_CURRENT_USER, pol_root.as_ptr(), 0, KEY_ALL_ACCESS, &mut hpol_root) == 0 {
                let _ = RegDeleteKeyW(hpol_root, w_pol_sub.as_ptr());
                let _ = RegCloseKey(hpol_root);
            }
        }
    }
}
