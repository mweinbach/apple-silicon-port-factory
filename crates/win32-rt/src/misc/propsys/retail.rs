//! Verified retail x64 `propsys.dll` ordinal-only exports:
//! - `#402` `InitPropVariantFromDateVector` (RVA `0x8fbf0` -> `0x8d268`)
//! - `#403` `PropsysOrdinal403` (`'/'`-delimited keyword path canonicalizer, RVA `0x99b30`)
//! - `#404` `PropVariantToSystemTime` (RVA `0x906b0`)
//! - `#405` `PSApplyPropertyChangeArray` (RVA `0x81f10`)
//! - `#406` `PSApplyPropertyChange` (RVA `0x62bd0`)
//! - `#407` `PSCreateMemoryPropertyStoreFromSerializedStorage` (RVA `0x28c70`)
//! - `#408` `PSCreatePropertyKeyStore` (RVA `0x2fdb0`)
//! - `#411` `InitPropVariantFromStream` (RVA `0x8fc80`)
//! - `#412` `PropVariantToStreamObjectAsBlob` (RVA `0x90420`)
//! - `#413` `PSCreateAdapterFromObject` (RVA `0x7b6f0`)
//! - `#414` `PSCreateAdapterFromObjectArray` (RVA `0x81780`)
//! - `#418` `PSGetKindForExtension` (RVA `0x31650`)
//! - `#420` `SHFormatDateTimeW` (RVA `0x10a60`)
//! - `#421` `StrFormatByteSizeW` (RVA `0x10630`)
//! - `#422` `StrFormatKBSizeW` (RVA `0x11fd0`)
//!
//! ABI and behavioral contracts verified statically via `xcrun llvm-objdump`
//! against Microsoft x64 `propsys.dll` (SHA-256
//! `082a5485522a4cfa9189edd7683b27b7325810242c04673c74c1dcbc90609c29`).
//!
//! Strictly guest-local: operates only on existing guest property stores,
//! `IPropertyChange`/`IPropertyChangeArray`, `IStream`, guest `HKLM` registry
//! (`KindMap`), and bounded unaligned guest memory buffers. Remaining
//! undocumented internal class factories (`#400`, `#415`, `#416`, `#417`) stay
//! unclaimed Wine exception thunks.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::advapi32::{RegCloseKey, RegOpenKeyExW, RegQueryValueExW};
use crate::com::{com_call_release, com_call_slot, ComPtr, IID_IMarshal};
use crate::kernel32::memory::inaccessible;
use crate::kernel32::time::{FileTimeToSystemTime, SystemTimeToTzSpecificLocalTime};
use crate::misc::ole32::CoCreateFreeThreadedMarshaler;
use crate::misc::oleaut32::variant_time_to_system_time_impl;
use crate::misc::shlwapi::{SHCreateMemStream, SHFormatDateTimeW};
use std::ptr::{copy_nonoverlapping, null, null_mut};

const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as i32;
const HRESULT_ERROR_NO_DATA: HRESULT = 0x8007_00E8u32 as i32;

const PSTF_LOCAL: i32 = 1;
const PVCF_USESTRCMP: i32 = 0x0000_0004;
const STATFLAG_NONAME: u64 = 1;
const STGM_READWRITE_BIT: u32 = 0x0000_0002;
const FAT_EPOCH_SENTINEL: u64 = 0x01A8_E79F_E1D5_8000;

const HKLM: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const REG_SZ: u32 = 1;
const ERROR_SUCCESS: u32 = 0;

const MAX_BLOB_BYTES: usize = 64 << 20;
const MAX_WCHARS: usize = 65_536;
const MAX_KEY_STORE_KEYS: usize = 65_536;
const KIND_EXT_MAX_CCH: usize = 260;

const IID_IPROPERTY_CHANGE: Guid = guid("f917bc8a-1bba-4478-a245-1bde03eb9431");
const IID_IPROPERTY_KEY_STORE: Guid = guid("75bd59aa-f23b-4963-aba4-0b355752a91b");
const IID_IPROPERTY_KEY_STORE_INIT: Guid = guid("3bd82d8d-fb97-462a-b942-4bdfe8811a0c");

const KINDMAP_SUBKEY: &str = "Software\\Microsoft\\Windows\\CurrentVersion\\Explorer\\KindMap";
const SIZE_UNITS: [&str; 7] = ["bytes", "KB", "MB", "GB", "TB", "PB", "EB"];

#[inline]
fn readable(ptr: *const u8, len: usize) -> bool {
    !ptr.is_null() && inaccessible(ptr as usize, len, false).is_none()
}

#[inline]
fn writable(ptr: *mut u8, len: usize) -> bool {
    !ptr.is_null() && inaccessible(ptr as usize, len, true).is_none()
}

unsafe fn has_slot(obj: *mut c_void, slot: usize) -> bool {
    if !readable(obj.cast(), 8) {
        return false;
    }
    let table = obj.cast::<*const usize>().read_unaligned();
    if !readable(table.cast(), (slot + 1) * 8) {
        return false;
    }
    let method = table.add(slot).read_unaligned();
    method != 0
        && !crate::is_unregistered_host_text(method)
        && crate::kernel32::memory::query(method).is_some_and(|m| {
            m.state == crate::kernel32::memory::MEM_COMMIT
                && m.protect & 0xf0 != 0
                && m.protect & 0x100 == 0
        })
}

#[inline]
fn hresult_from_last_error() -> HRESULT {
    let err = crate::teb::last_error();
    if err == 0 {
        E_FAIL
    } else if (err as i32) < 0 {
        err as HRESULT
    } else {
        (0x8007_0000u32 | (err & 0xFFFF)) as HRESULT
    }
}

/// Read a NUL-terminated UTF-16 string from unaligned guest memory up to
/// `max_units` code units (excluding NUL). Returns `Err(E_POINTER)` on
/// inaccessible memory and `Err(STRSAFE_E_INSUFFICIENT_BUFFER)` if no NUL
/// appears within `max_units` units.
unsafe fn read_bounded_wide(ptr: LPCWSTR, max_units: usize) -> Result<Vec<u16>, HRESULT> {
    if ptr.is_null() {
        return Err(E_POINTER);
    }
    let mut out = Vec::new();
    for i in 0..=max_units {
        let addr = ptr.cast::<u8>().wrapping_add(i * 2);
        if inaccessible(addr as usize, 2, false).is_some() {
            return Err(E_POINTER);
        }
        let ch = addr.cast::<u16>().read_unaligned();
        if ch == 0 {
            return Ok(out);
        }
        if i == max_units {
            return Err(STRSAFE_E_INSUFFICIENT_BUFFER);
        }
        out.push(ch);
    }
    Err(STRSAFE_E_INSUFFICIENT_BUFFER)
}

#[inline]
fn is_wspace(ch: u16) -> bool {
    matches!(
        ch,
        0x0009..=0x000D
            | 0x0020
            | 0x0085
            | 0x00A0
            | 0x1680
            | 0x2000..=0x200A
            | 0x2028
            | 0x2029
            | 0x202F
            | 0x205F
            | 0x3000
    )
}

unsafe fn write_truncated_wide(text: &str, dst: LPWSTR, cap: u32) {
    let cap = cap as usize;
    if cap == 0 || dst.is_null() {
        return;
    }
    let mut i = 0usize;
    for unit in text.encode_utf16() {
        if i + 1 >= cap {
            break;
        }
        dst.add(i).write_unaligned(unit);
        i += 1;
    }
    dst.add(i).write_unaligned(0);
}

fn format_grouped_i128(n: i128) -> String {
    let digits = n.unsigned_abs().to_string();
    let mut out = String::with_capacity(digits.len() + digits.len() / 3 + 1);
    if n < 0 {
        out.push('-');
    }
    for (idx, ch) in digits.chars().enumerate() {
        if idx != 0 && (digits.len() - idx) % 3 == 0 {
            out.push(',');
        }
        out.push(ch);
    }
    out
}

// ---------------------------------------------------------------------------
// #402: InitPropVariantFromDateVector (RVA 0x8fbf0 -> 0x8d268)
// ---------------------------------------------------------------------------

/// `HRESULT InitPropVariantFromDateVector(const DATE *prgn, ULONG cElems, PROPVARIANT *ppropvar)`
pub(super) unsafe extern "win64" fn InitPropVariantFromDateVector(
    prgn: *const f64,
    c_elems: u32,
    ppropvar: *mut u8,
) -> HRESULT {
    if !writable(ppropvar, 24) {
        return E_POINTER;
    }
    pv_init(ppropvar);
    let Some(bytes) = (c_elems as usize).checked_mul(8) else {
        return HRESULT_ARITHMETIC_OVERFLOW;
    };
    if bytes > MAX_BLOB_BYTES {
        return E_OUTOFMEMORY;
    }
    if !prgn.is_null() && bytes != 0 && !readable(prgn.cast(), bytes) {
        return E_POINTER;
    }
    let mem = CoTaskMemAlloc(bytes.max(1)).cast::<u8>();
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    if prgn.is_null() {
        std::ptr::write_bytes(mem, 0, bytes);
    } else if bytes != 0 {
        copy_nonoverlapping(prgn.cast::<u8>(), mem, bytes);
    }
    pv_set_vt(ppropvar, VT_VECTOR | VT_DATE);
    ppropvar.add(8).cast::<u32>().write_unaligned(c_elems);
    ppropvar.add(16).cast::<*mut u8>().write_unaligned(mem);
    S_OK
}

// ---------------------------------------------------------------------------
// #403: '/'-delimited keyword path canonicalizer (RVA 0x99b30)
// ---------------------------------------------------------------------------

/// `HRESULT PropsysOrdinal403(LPCWSTR pszIn, PWSTR *ppszOut, UINT *pcParts)`
///
/// Splits `pszIn` on `'/'`, trims leading/trailing whitespace and empty
/// segments, joins the surviving segments with `'/'` into a `CoTaskMemAlloc`
/// string, and optionally writes the segment count to `*pcParts`.
pub(super) unsafe extern "win64" fn PropsysOrdinal403(
    psz_in: LPCWSTR,
    ppsz_out: *mut *mut u16,
    pc_parts: *mut u32,
) -> HRESULT {
    if !writable(ppsz_out.cast(), 8) {
        return E_POINTER;
    }
    write_null_out(ppsz_out);
    if !pc_parts.is_null() && !writable(pc_parts.cast(), 4) {
        return E_POINTER;
    }

    let mut out = Vec::<u16>::new();
    let mut count = 0u32;

    if !psz_in.is_null() {
        let units = match read_bounded_wide(psz_in, MAX_WCHARS) {
            Ok(u) => u,
            Err(hr) => return hr,
        };
        let mut pos = 0usize;
        while pos < units.len() {
            while pos < units.len() && (units[pos] == b'/' as u16 || is_wspace(units[pos])) {
                pos += 1;
            }
            if pos >= units.len() {
                break;
            }
            let start = pos;
            while pos < units.len() && units[pos] != b'/' as u16 {
                pos += 1;
            }
            let mut end = pos;
            while end > start && is_wspace(units[end - 1]) {
                end -= 1;
            }
            if end > start {
                if count != 0 {
                    out.push(b'/' as u16);
                }
                out.extend_from_slice(&units[start..end]);
                count += 1;
            }
        }
    }

    let mem = alloc_cotask_wide_units(&out);
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    ppsz_out.write_unaligned(mem);
    if !pc_parts.is_null() {
        pc_parts.write_unaligned(count);
    }
    S_OK
}

// ---------------------------------------------------------------------------
// #404: PropVariantToSystemTime (RVA 0x906b0)
// ---------------------------------------------------------------------------

/// `HRESULT PropVariantToSystemTime(REFPROPVARIANT propvar, PSTIME_FLAGS pstfOut, SYSTEMTIME *pst)`
pub(super) unsafe extern "win64" fn PropVariantToSystemTime(
    propvar: *const u8,
    pstf_out: i32,
    pst: *mut SYSTEMTIME,
) -> HRESULT {
    if !writable(pst.cast(), std::mem::size_of::<SYSTEMTIME>()) {
        return E_POINTER;
    }
    if !readable(propvar, 24) {
        return E_INVALIDARG;
    }

    let mut utc = SYSTEMTIME::default();
    match pv_vt(propvar) {
        VT_FILETIME => {
            let ft = propvar.add(8).cast::<FILETIME>().read_unaligned();
            if FileTimeToSystemTime(&ft, &mut utc) == FALSE {
                pst.write_unaligned(SYSTEMTIME::default());
                return hresult_from_last_error();
            }
        }
        VT_DATE => {
            let date = propvar.add(8).cast::<f64>().read_unaligned();
            if variant_time_to_system_time_impl(date, (&raw mut utc).cast()) == FALSE {
                pst.write_unaligned(SYSTEMTIME::default());
                return E_FAIL;
            }
        }
        VT_BSTR | VT_LPSTR | VT_LPWSTR => {
            // Do not rescan a caller's potentially unterminated string
            // during coercion. Keep a terminated snapshot for the conversion.
            let narrow = pv_vt(propvar) == VT_LPSTR;
            let addr = propvar.add(8).cast::<usize>().read_unaligned();
            let mut bytes = match if narrow {
                crate::kernel32::memory::read_terminated_bytes::<1>(addr, MAX_WCHARS)
            } else {
                crate::kernel32::memory::read_terminated_bytes::<2>(addr, MAX_WCHARS)
            } {
                Ok(data) => data,
                Err(_) => return E_INVALIDARG,
            };
            bytes.extend_from_slice(&[0, 0]);
            let mut source = [0u8; 24];
            pv_set_vt(
                source.as_mut_ptr(),
                if narrow { VT_LPSTR } else { VT_LPWSTR },
            );
            source[8..16].copy_from_slice(&(bytes.as_ptr() as usize).to_le_bytes());
            let mut tmp = [0u8; 24];
            let hr = PropVariantChangeType(tmp.as_mut_ptr(), source.as_ptr(), 0, VT_FILETIME);
            if hr < 0 {
                return hr;
            }
            let ft = tmp.as_ptr().add(8).cast::<FILETIME>().read_unaligned();
            let _ = PropVariantClear(tmp.as_mut_ptr());
            if FileTimeToSystemTime(&ft, &mut utc) == FALSE {
                pst.write_unaligned(SYSTEMTIME::default());
                return hresult_from_last_error();
            }
        }
        _ => return E_INVALIDARG,
    }

    if pstf_out == PSTF_LOCAL {
        let mut local = SYSTEMTIME::default();
        if SystemTimeToTzSpecificLocalTime(null(), &utc, &mut local) == FALSE {
            pst.write_unaligned(SYSTEMTIME::default());
            return hresult_from_last_error();
        }
        pst.write_unaligned(local);
    } else {
        pst.write_unaligned(utc);
    }
    S_OK
}

// ---------------------------------------------------------------------------
// #406 & #405: PSApplyPropertyChange / PSApplyPropertyChangeArray
// (RVAs 0x62bd0 and 0x81f10)
// ---------------------------------------------------------------------------

/// `HRESULT PSApplyPropertyChange(IPropertyStore *pstore, IPropertyChange *pchange, PROPVARIANT *ppvOld, PROPVARIANT *ppvNew)`
pub(super) unsafe extern "win64" fn PropsysOrdinal406(
    pstore: *mut c_void,
    pchange: *mut c_void,
    ppv_old: *mut u8,
    ppv_new: *mut u8,
) -> HRESULT {
    if !writable(ppv_old, 24) || !writable(ppv_new, 24) {
        return E_POINTER;
    }
    if (ppv_old as usize).abs_diff(ppv_new as usize) < 24 {
        return E_INVALIDARG;
    }
    pv_init(ppv_old);
    pv_init(ppv_new);
    if !has_slot(pstore, 5) || !has_slot(pchange, 4) {
        return E_POINTER;
    }

    // Guest methods may reenter the caller or retire its output buffers.
    // Transfer ownership only after every callback has returned.
    let mut old = [0u8; 24];
    let mut new = [0u8; 24];
    let mut key = PropertyKey::default();
    let mut hr = com_call_slot(pchange, 4, (&raw mut key) as u64, 0, 0);
    if hr >= 0 {
        hr = if has_slot(pstore, 5) {
            com_call_slot(
                pstore,
                5,
                (&raw const key) as u64,
                old.as_mut_ptr() as u64,
                0,
            )
        } else {
            E_POINTER
        };
    }
    if hr >= 0 {
        hr = if has_slot(pchange, 5) {
            com_call_slot(pchange, 5, old.as_ptr() as u64, new.as_mut_ptr() as u64, 0)
        } else {
            E_POINTER
        };
    }
    if hr >= 0 {
        hr = if PropVariantCompareEx(old.as_ptr(), new.as_ptr(), 0, PVCF_USESTRCMP) == 0 {
            S_FALSE
        } else if has_slot(pstore, 6) {
            com_call_slot(pstore, 6, (&raw const key) as u64, new.as_ptr() as u64, 0)
        } else {
            E_POINTER
        };
    }
    if hr >= 0 && writable(ppv_old, 24) && writable(ppv_new, 24) {
        copy_nonoverlapping(old.as_ptr(), ppv_old, 24);
        copy_nonoverlapping(new.as_ptr(), ppv_new, 24);
    } else {
        let _ = PropVariantClear(old.as_mut_ptr());
        let _ = PropVariantClear(new.as_mut_ptr());
        if hr >= 0 {
            return E_POINTER;
        }
    }
    hr
}

/// `HRESULT PSApplyPropertyChangeArray(IPropertyChangeArray *pchangeArray, IPropertyStore *pstore)`
pub(super) unsafe extern "win64" fn PropsysOrdinal405(
    pchange_array: *mut c_void,
    pstore: *mut c_void,
) -> HRESULT {
    if !has_slot(pchange_array, 3) || !readable(pstore.cast(), 8) {
        return E_POINTER;
    }
    let mut count: u32 = 0;
    let mut hr = com_call_slot(pchange_array, 3, (&raw mut count) as u64, 0, 0);
    if hr != S_OK {
        return hr;
    }
    let iid_change = IID_IPROPERTY_CHANGE.to_bytes();
    if count as usize > MAX_KEY_STORE_KEYS {
        return E_OUTOFMEMORY;
    }
    for i in 0..count {
        if !has_slot(pchange_array, 4) {
            return E_POINTER;
        }
        let mut pchange: *mut c_void = null_mut();
        hr = com_call_slot(
            pchange_array,
            4,
            u64::from(i),
            iid_change.as_ptr() as u64,
            (&raw mut pchange) as u64,
        );
        if hr < 0 {
            break;
        }
        if !has_slot(pchange, 2) {
            hr = E_NOINTERFACE;
            break;
        }
        let mut pv_old = [0u8; 24];
        let mut pv_new = [0u8; 24];
        hr = PropsysOrdinal406(pstore, pchange, pv_old.as_mut_ptr(), pv_new.as_mut_ptr());
        if hr >= 0 {
            let _ = PropVariantClear(pv_old.as_mut_ptr());
            let _ = PropVariantClear(pv_new.as_mut_ptr());
            if hr == S_FALSE {
                hr = S_OK;
            }
        }
        com_call_release(pchange);
        if hr != S_OK {
            break;
        }
    }
    hr
}

// ---------------------------------------------------------------------------
// #407: PSCreateMemoryPropertyStoreFromSerializedStorage (RVA 0x28c70)
// ---------------------------------------------------------------------------

/// `HRESULT PSCreateMemoryPropertyStoreFromSerializedStorage(PCUSERIALIZEDPROPSTORAGE psps, DWORD cb, PERSIST_SPROPSTORE_FLAGS flags, REFIID riid, void **ppv)`
pub(super) unsafe extern "win64" fn PropsysOrdinal407(
    psps: *const u8,
    cb: u32,
    flags: u32,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable(ppv.cast(), 8) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !readable(riid, 16) {
        return E_INVALIDARG;
    }
    if cb != 0 {
        if psps.is_null() {
            return E_INVALIDARG;
        }
        if !readable(psps, cb as usize) {
            return E_POINTER;
        }
    }

    let mut persist: *mut c_void = null_mut();
    let iid_persist = storage::IID_PERSIST.to_bytes();
    let mut hr = PSCreateMemoryPropertyStore(iid_persist.as_ptr(), &mut persist);
    if hr < 0 {
        return hr;
    }
    hr = com_call_slot(persist, 4, psps as u64, u64::from(cb), 0);
    if hr >= 0 {
        hr = com_call_slot(persist, 3, u64::from(flags), 0, 0);
    }
    if hr >= 0 {
        hr = com_call_qi(persist, riid.cast(), ppv);
    }
    com_call_release(persist);
    hr
}

// ---------------------------------------------------------------------------
// #408: PSCreatePropertyKeyStore + IPropertyKeyStore (RVA 0x2fdb0, vtable 0xa6f60)
// ---------------------------------------------------------------------------

#[repr(C)]
struct PropertyKeyStoreObj {
    vtbl: *const usize,
    refs: AtomicU32,
    keys: Mutex<Vec<PropertyKey>>,
    marshaler: OnceLock<ComPtr>,
}

static PROP_KEY_STORE_VTBL: OnceLock<[usize; 10]> = OnceLock::new();

unsafe extern "win64" fn pks_qi(
    this: *mut PropertyKeyStoreObj,
    riid: *const Guid,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable(ppv.cast(), 8) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !readable(riid.cast(), 16) {
        return E_INVALIDARG;
    }
    let Some(iid) = read_guid(riid) else {
        return E_INVALIDARG;
    };
    if iid == IID_IUnknown || iid == IID_IPROPERTY_KEY_STORE || iid == IID_IPROPERTY_KEY_STORE_INIT
    {
        pks_add_ref(this);
        ppv.write_unaligned(this.cast());
        S_OK
    } else if iid == IID_IMarshal {
        let inner = &(*this).marshaler;
        if inner.get().is_none() {
            let mut raw = null_mut();
            let hr = CoCreateFreeThreadedMarshaler(this.cast(), &mut raw);
            if hr < 0 {
                return hr;
            }
            let Some(owned) = ComPtr::from_raw(raw) else {
                return E_NOINTERFACE;
            };
            let _ = inner.set(owned);
        }
        let Some(marshaler) = inner.get() else {
            return E_NOINTERFACE;
        };
        com_call_qi(marshaler.as_ptr(), riid, ppv)
    } else {
        E_NOINTERFACE
    }
}

unsafe extern "win64" fn pks_add_ref(this: *mut PropertyKeyStoreObj) -> u32 {
    (*this).refs.fetch_add(1, Ordering::AcqRel) + 1
}

unsafe extern "win64" fn pks_release(this: *mut PropertyKeyStoreObj) -> u32 {
    let prev = (*this).refs.fetch_sub(1, Ordering::AcqRel);
    if prev <= 1 {
        drop(Box::from_raw(this));
        0
    } else {
        prev - 1
    }
}

unsafe extern "win64" fn pks_get_key_count(
    this: *mut PropertyKeyStoreObj,
    key_count: *mut i32,
) -> HRESULT {
    if !writable(key_count.cast(), 4) {
        return E_POINTER;
    }
    let guard = (*this).keys.lock().unwrap_or_else(|e| e.into_inner());
    key_count.write_unaligned(guard.len() as i32);
    S_OK
}

unsafe extern "win64" fn pks_get_key_at(
    this: *mut PropertyKeyStoreObj,
    index: i32,
    pkey: *mut u8,
) -> HRESULT {
    if !writable(pkey, 20) {
        return E_POINTER;
    }
    if index < 0 {
        return E_FAIL;
    }
    let guard = (*this).keys.lock().unwrap_or_else(|e| e.into_inner());
    let Some(&key) = guard.get(index as usize) else {
        return E_FAIL;
    };
    write_pkey(pkey, key);
    S_OK
}

unsafe extern "win64" fn pks_append_key(
    this: *mut PropertyKeyStoreObj,
    pkey: *const u8,
) -> HRESULT {
    if !readable(pkey, 20) {
        return E_INVALIDARG;
    }
    let Some(key) = read_pkey(pkey) else {
        return E_INVALIDARG;
    };
    let mut guard = (*this).keys.lock().unwrap_or_else(|e| e.into_inner());
    if guard.len() >= MAX_KEY_STORE_KEYS {
        return E_OUTOFMEMORY;
    }
    guard.push(key);
    S_OK
}

unsafe extern "win64" fn pks_delete_key(this: *mut PropertyKeyStoreObj, index: i32) -> HRESULT {
    if index < 0 {
        return E_INVALIDARG;
    }
    let mut guard = (*this).keys.lock().unwrap_or_else(|e| e.into_inner());
    let idx = index as usize;
    if idx >= guard.len() {
        return E_INVALIDARG;
    }
    guard.remove(idx);
    S_OK
}

unsafe extern "win64" fn pks_is_key_in_store(
    this: *mut PropertyKeyStoreObj,
    pkey: *const u8,
) -> HRESULT {
    if !readable(pkey, 20) {
        return E_INVALIDARG;
    }
    let Some(key) = read_pkey(pkey) else {
        return E_INVALIDARG;
    };
    let guard = (*this).keys.lock().unwrap_or_else(|e| e.into_inner());
    if guard.iter().any(|&k| k == key) {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn pks_remove_key(
    this: *mut PropertyKeyStoreObj,
    pkey: *const u8,
) -> HRESULT {
    if !readable(pkey, 20) {
        return E_INVALIDARG;
    }
    let Some(key) = read_pkey(pkey) else {
        return E_INVALIDARG;
    };
    let mut guard = (*this).keys.lock().unwrap_or_else(|e| e.into_inner());
    if let Some(pos) = guard.iter().position(|&k| k == key) {
        guard.remove(pos);
    }
    S_OK
}

unsafe extern "win64" fn pks_set_keys(
    this: *mut PropertyKeyStoreObj,
    rgkeys: *const u8,
    c_keys: i32,
) -> HRESULT {
    let mut next = Vec::new();
    if c_keys > 0 {
        let count = c_keys as usize;
        if count > MAX_KEY_STORE_KEYS {
            return E_OUTOFMEMORY;
        }
        let Some(bytes) = count.checked_mul(20) else {
            return HRESULT_ARITHMETIC_OVERFLOW;
        };
        if rgkeys.is_null() {
            return E_INVALIDARG;
        }
        if !readable(rgkeys, bytes) {
            return E_POINTER;
        }
        if next.try_reserve(count).is_err() {
            return E_OUTOFMEMORY;
        }
        for i in 0..count {
            let Some(pk) = read_pkey(rgkeys.add(i * 20)) else {
                return E_INVALIDARG;
            };
            next.push(pk);
        }
    }
    let mut guard = (*this).keys.lock().unwrap_or_else(|e| e.into_inner());
    *guard = next;
    S_OK
}

fn prop_key_store_vtbl() -> *const usize {
    register_vtable_once(&PROP_KEY_STORE_VTBL, || {
        [
            pks_qi as *const () as usize,
            pks_add_ref as *const () as usize,
            pks_release as *const () as usize,
            pks_get_key_count as *const () as usize,
            pks_get_key_at as *const () as usize,
            pks_append_key as *const () as usize,
            pks_delete_key as *const () as usize,
            pks_is_key_in_store as *const () as usize,
            pks_remove_key as *const () as usize,
            pks_set_keys as *const () as usize,
        ]
    })
}

/// `HRESULT PSCreatePropertyKeyStore(const PROPERTYKEY *rgkeys, UINT cKeys, REFIID riid, void **ppv)`
pub(super) unsafe extern "win64" fn PropsysOrdinal408(
    rgkeys: *const u8,
    c_keys: u32,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable(ppv.cast(), 8) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !readable(riid, 16) {
        return E_INVALIDARG;
    }

    let obj = Box::into_raw(Box::new(PropertyKeyStoreObj {
        vtbl: prop_key_store_vtbl(),
        refs: AtomicU32::new(1),
        keys: Mutex::new(Vec::new()),
        marshaler: OnceLock::new(),
    }));
    let mut hr = pks_set_keys(obj, rgkeys, c_keys as i32);
    if hr >= 0 {
        hr = pks_qi(obj, riid.cast(), ppv);
    }
    pks_release(obj);
    hr
}

// ---------------------------------------------------------------------------
// #411: InitPropVariantFromStream (RVA 0x8fc80)
// ---------------------------------------------------------------------------

/// `HRESULT InitPropVariantFromStream(IStream *pstm, PROPVARIANT *ppropvar)`
pub(super) unsafe extern "win64" fn PropsysOrdinal411(
    pstm: *mut c_void,
    ppropvar: *mut u8,
) -> HRESULT {
    if !writable(ppropvar, 24) {
        return E_INVALIDARG;
    }
    pv_init(ppropvar);
    if !has_slot(pstm, 12) {
        return E_INVALIDARG;
    }

    let mut statstg = [0u8; 80];
    let hr = com_call_slot(pstm, 12, statstg.as_mut_ptr() as u64, STATFLAG_NONAME, 0);
    if hr < 0 {
        return hr;
    }
    let cb_u64 = statstg.as_ptr().add(16).cast::<u64>().read_unaligned();
    if cb_u64 > MAX_BLOB_BYTES as u64 {
        return E_OUTOFMEMORY;
    }
    let cb = cb_u64 as u32;
    if !has_slot(pstm, 3) {
        return E_INVALIDARG;
    }
    let buf = CoTaskMemAlloc((cb as usize).max(1)).cast::<u8>();
    if buf.is_null() {
        return E_OUTOFMEMORY;
    }
    let mut cb_read: u32 = 0;
    let hr = com_call_slot(
        pstm,
        3,
        buf as u64,
        u64::from(cb),
        (&raw mut cb_read) as u64,
    );
    if !writable(ppropvar, 24) {
        CoTaskMemFree(buf.cast());
        return E_POINTER;
    }
    pv_init(ppropvar);
    if hr >= 0 && cb_read == cb {
        pv_set_vt(ppropvar, VT_BLOB);
        ppropvar.add(8).cast::<u32>().write_unaligned(cb);
        ppropvar.add(16).cast::<*mut u8>().write_unaligned(buf);
        return S_OK;
    }
    let err = if hr < 0 { hr } else { E_UNEXPECTED };
    CoTaskMemFree(buf.cast());
    err
}

// ---------------------------------------------------------------------------
// #412: PropVariantToStreamObjectAsBlob (RVA 0x90420)
// ---------------------------------------------------------------------------

/// `HRESULT PropVariantToStreamObjectAsBlob(REFPROPVARIANT propvar, REFIID riid, void **ppv)`
pub(super) unsafe extern "win64" fn PropsysOrdinal412(
    propvar: *const u8,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable(ppv.cast(), 8) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !readable(propvar, 24) || !readable(riid, 16) {
        return E_INVALIDARG;
    }
    if pv_vt(propvar) != VT_BLOB {
        return E_NOTIMPL;
    }
    let cb = propvar.add(8).cast::<u32>().read_unaligned();
    let data = propvar.add(16).cast::<*const u8>().read_unaligned();
    if data.is_null() || cb == 0 {
        return E_INVALIDARG;
    }
    if cb as usize > MAX_BLOB_BYTES {
        return E_OUTOFMEMORY;
    }
    if !readable(data, cb as usize) {
        return E_POINTER;
    }
    let stream = SHCreateMemStream(data, cb);
    if stream.is_null() {
        return E_OUTOFMEMORY;
    }
    let hr = com_call_qi(stream, riid.cast(), ppv);
    com_call_release(stream);
    hr
}

// ---------------------------------------------------------------------------
// #413 & #414: PSCreateAdapterFromObject / PSCreateAdapterFromObjectArray
// (RVAs 0x7b6f0 and 0x81780)
// ---------------------------------------------------------------------------

/// `HRESULT PSCreateAdapterFromObject(IUnknown *punk, DWORD grfMode, REFIID riid, void **ppv)`
pub(super) unsafe extern "win64" fn PropsysOrdinal413(
    punk: *mut c_void,
    grf_mode: u32,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable(ppv.cast(), 8) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if !has_slot(punk, 0) {
        return E_POINTER;
    }
    if !readable(riid, 16) {
        return E_INVALIDARG;
    }

    let mut store: *mut c_void = null_mut();
    let iid_store = IID_IPropertyStore.to_bytes();
    let hr = PSCreatePropertyStoreFromObject(punk, grf_mode, iid_store.as_ptr(), &mut store);
    if hr < 0 {
        return hr;
    }
    let hr = PSCreateAdapterFromPropertyStore(store, riid, ppv);
    com_call_release(store);
    hr
}

/// `HRESULT PSCreateAdapterFromObjectArray(IUnknown **prgpunk, DWORD cObjects, DWORD grfMode, REFIID riid, void **ppv)`
pub(super) unsafe extern "win64" fn PropsysOrdinal414(
    prgpunk: *const *mut c_void,
    c_objects: u32,
    grf_mode: u32,
    riid: *const u8,
    ppv: *mut *mut c_void,
) -> HRESULT {
    if !writable(ppv.cast(), 8) {
        return E_POINTER;
    }
    write_null_out(ppv);
    if c_objects == 0 {
        return E_FAIL;
    }
    if c_objects as usize > MAX_KEY_STORE_KEYS {
        return E_OUTOFMEMORY;
    }
    if !readable(riid, 16) {
        return E_INVALIDARG;
    }
    let Some(bytes) = (c_objects as usize).checked_mul(8) else {
        return E_INVALIDARG;
    };
    if !readable(prgpunk.cast(), bytes) {
        return E_POINTER;
    }

    let mut store: *mut c_void = null_mut();
    let iid_store = IID_IPropertyStore.to_bytes();
    let hr = if c_objects == 1 {
        let punk0 = prgpunk.read_unaligned();
        PSCreatePropertyStoreFromObject(punk0, grf_mode, iid_store.as_ptr(), &mut store)
    } else {
        if (grf_mode & STGM_READWRITE_BIT) != 0 {
            return STG_E_ACCESSDENIED;
        }
        let objects: Vec<_> = (0..c_objects as usize)
            .map(|i| prgpunk.add(i).read_unaligned())
            .collect();
        if objects.iter().any(|&obj| !has_slot(obj, 0)) {
            return E_POINTER;
        }
        PSCreateMultiplexPropertyStore(objects.as_ptr(), c_objects, iid_store.as_ptr(), &mut store)
    };
    if hr < 0 {
        return hr;
    }
    let hr = PSCreateAdapterFromPropertyStore(store, riid, ppv);
    com_call_release(store);
    hr
}

// ---------------------------------------------------------------------------
// #418: PSGetKindForExtension (RVA 0x31650)
// ---------------------------------------------------------------------------

/// `HRESULT PSGetKindForExtension(LPCWSTR pszExt, PWSTR *ppszKind)`
///
/// Looks up the lowercased extension value under guest
/// `HKLM\Software\Microsoft\Windows\CurrentVersion\Explorer\KindMap`,
/// returning a lowercased `CoTaskMemAlloc` copy or `HRESULT_FROM_WIN32(ERROR_NO_DATA)`.
pub(super) unsafe extern "win64" fn PropsysOrdinal418(
    psz_ext: LPCWSTR,
    ppsz_kind: *mut *mut u16,
) -> HRESULT {
    if !writable(ppsz_kind.cast(), 8) {
        return E_POINTER;
    }
    write_null_out(ppsz_kind);
    let units = match read_bounded_wide(psz_ext, KIND_EXT_MAX_CCH - 1) {
        Ok(u) => u,
        Err(hr) => return hr,
    };
    if units.is_empty() {
        return TYPE_E_ELEMENTNOTFOUND;
    }

    let mut lower_ext: Vec<u16> = units.into_iter().map(strings::wlower).collect();
    lower_ext.push(0);

    let subkey = strings::to_wide_z(KINDMAP_SUBKEY);
    let mut hkey: HANDLE = null_mut();
    if RegOpenKeyExW(HKLM, subkey.as_ptr(), 0, KEY_READ, &mut hkey) != ERROR_SUCCESS {
        return HRESULT_ERROR_NO_DATA;
    }

    let mut val_type: u32 = 0;
    let mut buf = [0u16; KIND_EXT_MAX_CCH];
    let mut cb = (buf.len() * 2) as u32;
    let status = RegQueryValueExW(
        hkey,
        lower_ext.as_ptr(),
        null_mut(),
        &mut val_type,
        buf.as_mut_ptr().cast(),
        &mut cb,
    );
    let _ = RegCloseKey(hkey);

    if status != ERROR_SUCCESS || val_type != REG_SZ || cb < 2 || (cb & 1) != 0 {
        return HRESULT_ERROR_NO_DATA;
    }

    let max_units = ((cb as usize) / 2).min(buf.len());
    let len = buf[..max_units]
        .iter()
        .position(|&c| c == 0)
        .unwrap_or(max_units);
    if len == 0 {
        return HRESULT_ERROR_NO_DATA;
    }
    let lowered: Vec<u16> = buf[..len].iter().copied().map(strings::wlower).collect();
    let mem = alloc_cotask_wide_units(&lowered);
    if mem.is_null() {
        return E_OUTOFMEMORY;
    }
    ppsz_kind.write_unaligned(mem);
    S_OK
}

// ---------------------------------------------------------------------------
// #420: SHFormatDateTimeW (RVA 0x10a60)
// ---------------------------------------------------------------------------

/// `int SHFormatDateTimeW(const FILETIME *pft, DWORD *pdwFlags, LPWSTR pszBuf, UINT cchBuf)`
pub(super) unsafe extern "win64" fn PropsysOrdinal420(
    pft: *const FILETIME,
    pdw_flags: *mut u32,
    psz_buf: LPWSTR,
    cch_buf: u32,
) -> i32 {
    if !readable(pft.cast(), 8) {
        return 0;
    }
    let Some(out_bytes) = (cch_buf as usize).checked_mul(2) else {
        return 0;
    };
    if cch_buf == 0 || !writable(psz_buf.cast(), out_bytes) {
        return 0;
    }
    if !pdw_flags.is_null() && (!readable(pdw_flags.cast(), 4) || !writable(pdw_flags.cast(), 4)) {
        return 0;
    }

    psz_buf.write_unaligned(0);
    let ft = pft.read_unaligned();
    let ticks = (u64::from(ft.dwHighDateTime) << 32) | u64::from(ft.dwLowDateTime);
    if ticks == 0 || ticks == FAT_EPOCH_SENTINEL {
        return 0;
    }
    SHFormatDateTimeW(pft, pdw_flags, psz_buf, cch_buf)
}

// ---------------------------------------------------------------------------
// #421: StrFormatByteSizeW (RVA 0x10630)
// ---------------------------------------------------------------------------

/// `PWSTR StrFormatByteSizeW(LONGLONG qdw, PWSTR pszBuf, UINT cchBuf)`
pub(super) unsafe extern "win64" fn PropsysOrdinal421(
    qdw: i64,
    psz_buf: LPWSTR,
    cch_buf: u32,
) -> LPWSTR {
    if psz_buf.is_null() || cch_buf == 0 {
        return psz_buf;
    }
    let Some(out_bytes) = (cch_buf as usize).checked_mul(2) else {
        return null_mut();
    };
    if !writable(psz_buf.cast(), out_bytes) {
        return null_mut();
    }

    let formatted = if qdw < 1024 {
        format!("{} {}", qdw as i32, SIZE_UNITS[0])
    } else {
        let mut v = qdw;
        let mut unit = 1usize;
        while v >= 0xFA000 && unit < 6 {
            v >>= 10;
            unit += 1;
        }
        let whole = (v >> 10) as u32;
        let rem = (v - (i64::from(whole) << 10)) as u32;
        let whole_str = format_grouped_i128(i128::from(whole));
        match whole_str.len() {
            1 => {
                let frac = ((rem * 1000) >> 10) / 10;
                format!("{whole_str}.{frac:02} {}", SIZE_UNITS[unit])
            }
            2 => {
                let frac = ((rem * 1000) >> 10) / 100;
                format!("{whole_str}.{frac:01} {}", SIZE_UNITS[unit])
            }
            _ => format!("{whole_str} {}", SIZE_UNITS[unit]),
        }
    };

    write_truncated_wide(&formatted, psz_buf, cch_buf);
    psz_buf
}

// ---------------------------------------------------------------------------
// #422: StrFormatKBSizeW (RVA 0x11fd0)
// ---------------------------------------------------------------------------

/// `PWSTR StrFormatKBSizeW(LONGLONG qdw, PWSTR pszBuf, UINT cchBuf)`
pub(super) unsafe extern "win64" fn PropsysOrdinal422(
    qdw: i64,
    psz_buf: LPWSTR,
    cch_buf: u32,
) -> LPWSTR {
    if psz_buf.is_null() || cch_buf == 0 {
        return psz_buf;
    }
    let Some(out_bytes) = (cch_buf as usize).checked_mul(2) else {
        return null_mut();
    };
    if !writable(psz_buf.cast(), out_bytes) {
        return null_mut();
    }

    let kb = (i128::from(qdw) + 1023) / 1024;
    let formatted = format!("{} KB", format_grouped_i128(kb));
    write_truncated_wide(&formatted, psz_buf, cch_buf);
    psz_buf
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{RegCreateKeyExW, RegDeleteValueW, RegSetValueExW};
    use crate::com::IID_IStream;
    use crate::misc::ole32::{CoInitializeEx, CoUninitialize};

    const KEY_WRITE: u32 = 0x0002_0006;

    unsafe fn read_wide_z(ptr: *const u16) -> String {
        String::from_utf16_lossy(&strings::wide_vec_unaligned(ptr))
    }

    #[test]
    fn ordinal_402_date_vector_handles_unaligned_null_and_empty() {
        unsafe {
            let mut raw = [0u8; 25];
            let pv = raw.as_mut_ptr().add(1);

            let mut src_raw = [0u8; 17];
            let src = src_raw.as_mut_ptr().add(1);
            src.cast::<f64>().write_unaligned(45_000.5);
            src.add(8).cast::<f64>().write_unaligned(45_001.25);

            assert_eq!(InitPropVariantFromDateVector(src.cast(), 2, pv), S_OK);
            assert_eq!(pv_vt(pv), VT_VECTOR | VT_DATE);
            assert_eq!(pv.add(8).cast::<u32>().read_unaligned(), 2);
            let elems = pv.add(16).cast::<*const f64>().read_unaligned();
            assert!(!elems.is_null());
            assert_eq!(elems.read_unaligned(), 45_000.5);
            assert_eq!(elems.add(1).read_unaligned(), 45_001.25);
            assert_eq!(PropVariantClear(pv), S_OK);

            // NULL source with non-zero count allocates zeroed DATE elements.
            assert_eq!(InitPropVariantFromDateVector(null(), 3, pv), S_OK);
            assert_eq!(pv_vt(pv), VT_VECTOR | VT_DATE);
            assert_eq!(pv.add(8).cast::<u32>().read_unaligned(), 3);
            let elems = pv.add(16).cast::<*const f64>().read_unaligned();
            for i in 0..3 {
                assert_eq!(elems.add(i).read_unaligned(), 0.0);
            }
            assert_eq!(PropVariantClear(pv), S_OK);

            // Zero elements and negative pointers.
            assert_eq!(InitPropVariantFromDateVector(null(), 0, pv), S_OK);
            assert_eq!(pv_vt(pv), VT_VECTOR | VT_DATE);
            assert_eq!(pv.add(8).cast::<u32>().read_unaligned(), 0);
            assert_eq!(PropVariantClear(pv), S_OK);

            assert_eq!(
                InitPropVariantFromDateVector(null(), 1, null_mut()),
                E_POINTER
            );
            assert_eq!(
                InitPropVariantFromDateVector(1usize as *const f64, 1, pv),
                E_POINTER
            );
        }
    }

    #[test]
    fn ordinal_403_canonicalizes_keyword_paths() {
        unsafe {
            let mut out: *mut u16 = null_mut();
            let mut count: u32 = 99;

            let input = strings::to_wide_z("  /  Alpha  / /  Beta Gamma \t /  ");
            assert_eq!(
                PropsysOrdinal403(input.as_ptr(), &mut out, &mut count),
                S_OK
            );
            assert_eq!(count, 2);
            assert_eq!(read_wide_z(out), "Alpha/Beta Gamma");
            CoTaskMemFree(out.cast());

            // Empty/whitespace-only and NULL inputs yield empty string and count 0.
            let slashes = strings::to_wide_z(" / / \t ");
            assert_eq!(
                PropsysOrdinal403(slashes.as_ptr(), &mut out, &mut count),
                S_OK
            );
            assert_eq!(count, 0);
            assert_eq!(read_wide_z(out), "");
            CoTaskMemFree(out.cast());

            count = 7;
            assert_eq!(PropsysOrdinal403(null(), &mut out, &mut count), S_OK);
            assert_eq!(count, 0);
            assert_eq!(read_wide_z(out), "");
            CoTaskMemFree(out.cast());

            // Optional pcParts = NULL.
            let simple = strings::to_wide_z("One/Two/Three");
            assert_eq!(
                PropsysOrdinal403(simple.as_ptr(), &mut out, null_mut()),
                S_OK
            );
            assert_eq!(read_wide_z(out), "One/Two/Three");
            CoTaskMemFree(out.cast());

            // Negative checks.
            assert_eq!(
                PropsysOrdinal403(simple.as_ptr(), null_mut(), null_mut()),
                E_POINTER
            );
            assert_eq!(
                PropsysOrdinal403(1usize as LPCWSTR, &mut out, &mut count),
                E_POINTER
            );
            assert!(out.is_null());
        }
    }

    #[test]
    fn ordinal_404_propvariant_to_systemtime_positive_and_negative() {
        unsafe {
            // 2024-02-29 12:34:56.000 UTC from canonical VT_LPWSTR.
            let canonical = strings::to_wide_z("2024/02/29:12:34:56.000");
            let mut pv_str = [0u8; 24];
            assert_eq!(
                InitPropVariantFromString(canonical.as_ptr(), pv_str.as_mut_ptr()),
                S_OK
            );
            let mut st_raw = [0u8; std::mem::size_of::<SYSTEMTIME>() + 1];
            let st_ptr = st_raw.as_mut_ptr().add(1).cast::<SYSTEMTIME>();
            assert_eq!(PropVariantToSystemTime(pv_str.as_ptr(), 0, st_ptr), S_OK);
            let st = st_ptr.read_unaligned();
            assert_eq!((st.wYear, st.wMonth, st.wDay), (2024, 2, 29));
            assert_eq!((st.wHour, st.wMinute, st.wSecond), (12, 34, 56));

            // Convert same string to VT_FILETIME and roundtrip via #404.
            let mut pv_ft = [0u8; 24];
            assert_eq!(
                PropVariantChangeType(pv_ft.as_mut_ptr(), pv_str.as_ptr(), 0, VT_FILETIME),
                S_OK
            );
            let mut st_ft = SYSTEMTIME::default();
            assert_eq!(PropVariantToSystemTime(pv_ft.as_ptr(), 0, &mut st_ft), S_OK);
            assert_eq!((st_ft.wYear, st_ft.wMonth, st_ft.wDay), (2024, 2, 29));
            assert_eq!((st_ft.wHour, st_ft.wMinute, st_ft.wSecond), (12, 34, 56));

            // Convert to VT_DATE and roundtrip via #404 (UTC and LOCAL).
            let mut pv_date = [0u8; 24];
            assert_eq!(
                PropVariantChangeType(pv_date.as_mut_ptr(), pv_ft.as_ptr(), 0, VT_DATE),
                S_OK
            );
            let mut st_date = SYSTEMTIME::default();
            assert_eq!(
                PropVariantToSystemTime(pv_date.as_ptr(), 0, &mut st_date),
                S_OK
            );
            assert_eq!((st_date.wYear, st_date.wMonth, st_date.wDay), (2024, 2, 29));
            let mut st_local = SYSTEMTIME::default();
            assert_eq!(
                PropVariantToSystemTime(pv_ft.as_ptr(), PSTF_LOCAL, &mut st_local),
                S_OK
            );
            assert!(st_local.wYear == 2024 && (st_local.wMonth == 2 || st_local.wMonth == 3));

            // Unsupported VT returns E_INVALIDARG and leaves output untouched.
            let mut pv_num = [0u8; 24];
            assert_eq!(InitPropVariantFromUInt32(42, pv_num.as_mut_ptr()), S_OK);
            let sentinel = SYSTEMTIME {
                wYear: 1999,
                ..SYSTEMTIME::default()
            };
            let mut untouched = sentinel;
            assert_eq!(
                PropVariantToSystemTime(pv_num.as_ptr(), 0, &mut untouched),
                E_INVALIDARG
            );
            assert_eq!(untouched.wYear, 1999);
            assert_eq!(
                PropVariantToSystemTime(null(), 0, &mut untouched),
                E_INVALIDARG
            );
            assert_eq!(
                PropVariantToSystemTime(pv_ft.as_ptr(), 0, null_mut()),
                E_POINTER
            );

            let _ = PropVariantClear(pv_str.as_mut_ptr());
            let _ = PropVariantClear(pv_ft.as_mut_ptr());
            let _ = PropVariantClear(pv_date.as_mut_ptr());
        }
    }

    #[test]
    fn ordinals_405_and_406_apply_property_changes_to_guest_store() {
        unsafe {
            let init_hr = CoInitializeEx(null_mut(), 2);
            let iid_store = IID_IPropertyStore.to_bytes();
            let iid_change = IID_IPROPERTY_CHANGE.to_bytes();
            let iid_array = guid("380f5cad-1b5e-42f2-805d-637fd392d31e").to_bytes();

            let mut store_raw = null_mut();
            assert_eq!(
                PSCreateMemoryPropertyStore(iid_store.as_ptr(), &mut store_raw),
                S_OK
            );
            let store = ComPtr::from_raw(store_raw).unwrap();

            let k1 = PropertyKey {
                fmtid: FMTID_STORAGE,
                pid: 101,
            };
            let k2 = PropertyKey {
                fmtid: FMTID_STORAGE,
                pid: 102,
            };

            let mut v1 = [0u8; 24];
            assert_eq!(InitPropVariantFromUInt32(10, v1.as_mut_ptr()), S_OK);
            let mut ch_raw = null_mut();
            assert_eq!(
                PSCreateSimplePropertyChange(
                    0, // PKA_SET
                    (&raw const k1).cast(),
                    v1.as_ptr(),
                    iid_change.as_ptr(),
                    &mut ch_raw,
                ),
                S_OK
            );
            let ch1 = ComPtr::from_raw(ch_raw).unwrap();

            // First application updates empty -> 10 (S_OK).
            let mut old_pv = [0u8; 24];
            let mut new_pv = [0u8; 24];
            assert_eq!(
                PropsysOrdinal406(
                    store.as_ptr(),
                    ch1.as_ptr(),
                    old_pv.as_mut_ptr(),
                    new_pv.as_mut_ptr(),
                ),
                S_OK
            );
            assert_eq!(pv_vt(old_pv.as_ptr()), VT_EMPTY);
            let mut got = 0u32;
            assert_eq!(PropVariantToUInt32(new_pv.as_ptr(), &mut got), S_OK);
            assert_eq!(got, 10);
            let _ = PropVariantClear(old_pv.as_mut_ptr());
            let _ = PropVariantClear(new_pv.as_mut_ptr());

            // Re-applying identical value returns S_FALSE while populating old & new.
            assert_eq!(
                PropsysOrdinal406(
                    store.as_ptr(),
                    ch1.as_ptr(),
                    old_pv.as_mut_ptr(),
                    new_pv.as_mut_ptr(),
                ),
                S_FALSE
            );
            assert_eq!(PropVariantToUInt32(old_pv.as_ptr(), &mut got), S_OK);
            assert_eq!(got, 10);
            let _ = PropVariantClear(old_pv.as_mut_ptr());
            let _ = PropVariantClear(new_pv.as_mut_ptr());

            // #405 applies a 2-change array where element 0 is unchanged (S_FALSE -> S_OK)
            // and element 1 sets k2 = 77.
            let mut keys_buf = [0u8; 40];
            write_pkey(keys_buf.as_mut_ptr(), k1);
            write_pkey(keys_buf.as_mut_ptr().add(20), k2);
            let flags = [0i32, 0i32];
            let mut vals_buf = [0u8; 48];
            assert_eq!(InitPropVariantFromUInt32(10, vals_buf.as_mut_ptr()), S_OK);
            assert_eq!(
                InitPropVariantFromUInt32(77, vals_buf.as_mut_ptr().add(24)),
                S_OK
            );

            let mut arr_raw = null_mut();
            assert_eq!(
                PSCreatePropertyChangeArray(
                    keys_buf.as_ptr(),
                    flags.as_ptr(),
                    vals_buf.as_ptr(),
                    2,
                    iid_array.as_ptr(),
                    &mut arr_raw,
                ),
                S_OK
            );
            let arr = ComPtr::from_raw(arr_raw).unwrap();
            assert_eq!(PropsysOrdinal405(arr.as_ptr(), store.as_ptr()), S_OK);

            let mut check_pv = [0u8; 24];
            assert_eq!(
                com_call_slot(
                    store.as_ptr(),
                    5,
                    (&raw const k2) as u64,
                    check_pv.as_mut_ptr() as u64,
                    0,
                ),
                S_OK
            );
            assert_eq!(PropVariantToUInt32(check_pv.as_ptr(), &mut got), S_OK);
            assert_eq!(got, 77);
            let _ = PropVariantClear(check_pv.as_mut_ptr());

            // Negative checks.
            assert_eq!(PropsysOrdinal405(null_mut(), store.as_ptr()), E_POINTER);
            assert_eq!(
                PropsysOrdinal406(
                    store.as_ptr(),
                    ch1.as_ptr(),
                    old_pv.as_mut_ptr(),
                    old_pv.as_mut_ptr()
                ),
                E_INVALIDARG
            );

            if init_hr >= 0 {
                CoUninitialize();
            }
        }
    }

    #[test]
    fn ordinal_407_deserializes_and_applies_readonly_flags() {
        unsafe {
            let iid_persist = storage::IID_PERSIST.to_bytes();
            let iid_store = IID_IPropertyStore.to_bytes();
            let mut src_raw = null_mut();
            assert_eq!(
                PSCreateMemoryPropertyStore(iid_persist.as_ptr(), &mut src_raw),
                S_OK
            );
            let src_persist = ComPtr::from_raw(src_raw).unwrap();
            let mut src_store_raw = null_mut();
            assert_eq!(
                com_call_qi(
                    src_persist.as_ptr(),
                    &IID_IPropertyStore,
                    &mut src_store_raw
                ),
                S_OK
            );
            let src_store = ComPtr::from_raw(src_store_raw).unwrap();

            let key = PropertyKey {
                fmtid: FMTID_STORAGE,
                pid: 12,
            };
            let mut pv = [0u8; 24];
            assert_eq!(InitPropVariantFromUInt32(9001, pv.as_mut_ptr()), S_OK);
            assert_eq!(
                com_call_slot(
                    src_store.as_ptr(),
                    6,
                    (&raw const key) as u64,
                    pv.as_ptr() as u64,
                    0,
                ),
                S_OK
            );

            let mut blob: *mut u8 = null_mut();
            let mut cb: u32 = 0;
            assert_eq!(
                com_call_slot(
                    src_persist.as_ptr(),
                    5,
                    (&raw mut blob) as u64,
                    (&raw mut cb) as u64,
                    0,
                ),
                S_OK
            );
            assert!(!blob.is_null() && cb > 0);

            // Restore with FPSPS_READONLY (1): reads succeed, writes fail with STG_E_ACCESSDENIED.
            let mut dst_raw = null_mut();
            assert_eq!(
                PropsysOrdinal407(blob, cb, 1, iid_store.as_ptr(), &mut dst_raw),
                S_OK
            );
            let dst = ComPtr::from_raw(dst_raw).unwrap();
            let mut out_pv = [0u8; 24];
            assert_eq!(
                com_call_slot(
                    dst.as_ptr(),
                    5,
                    (&raw const key) as u64,
                    out_pv.as_mut_ptr() as u64,
                    0,
                ),
                S_OK
            );
            let mut got = 0u32;
            assert_eq!(PropVariantToUInt32(out_pv.as_ptr(), &mut got), S_OK);
            assert_eq!(got, 9001);
            let _ = PropVariantClear(out_pv.as_mut_ptr());

            assert_eq!(
                com_call_slot(
                    dst.as_ptr(),
                    6,
                    (&raw const key) as u64,
                    pv.as_ptr() as u64,
                    0
                ),
                STG_E_ACCESSDENIED
            );
            CoTaskMemFree(blob.cast());

            // Negative checks.
            assert_eq!(
                PropsysOrdinal407(null(), 16, 0, iid_store.as_ptr(), &mut dst_raw),
                E_INVALIDARG
            );
            assert_eq!(
                PropsysOrdinal407(null(), 0, 0, iid_store.as_ptr(), null_mut()),
                E_POINTER
            );
        }
    }

    #[test]
    fn ordinal_408_property_key_store_full_lifecycle() {
        unsafe {
            let iid_pks = IID_IPROPERTY_KEY_STORE.to_bytes();
            let k1 = PropertyKey {
                fmtid: FMTID_STORAGE,
                pid: 10,
            };
            let k2 = PropertyKey {
                fmtid: FMTID_STORAGE,
                pid: 12,
            };
            let k3 = PropertyKey {
                fmtid: FMTID_STORAGE,
                pid: 14,
            };

            let mut init_buf = [0u8; 41];
            let init_ptr = init_buf.as_mut_ptr().add(1);
            write_pkey(init_ptr, k1);
            write_pkey(init_ptr.add(20), k2);

            let mut raw = null_mut();
            assert_eq!(
                PropsysOrdinal408(init_ptr, 2, iid_pks.as_ptr(), &mut raw),
                S_OK
            );
            let ks = ComPtr::from_raw(raw).unwrap();

            let mut count = -1i32;
            assert_eq!(
                com_call_slot(ks.as_ptr(), 3, (&raw mut count) as u64, 0, 0),
                S_OK
            );
            assert_eq!(count, 2);

            let mut got_raw = [0u8; 21];
            let got_ptr = got_raw.as_mut_ptr().add(1);
            assert_eq!(com_call_slot(ks.as_ptr(), 4, 1, got_ptr as u64, 0), S_OK);
            assert_eq!(read_pkey(got_ptr), Some(k2));
            assert_eq!(com_call_slot(ks.as_ptr(), 4, 2, got_ptr as u64, 0), E_FAIL);

            assert_eq!(
                com_call_slot(ks.as_ptr(), 7, (&raw const k1) as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(ks.as_ptr(), 7, (&raw const k3) as u64, 0, 0),
                S_FALSE
            );

            assert_eq!(
                com_call_slot(ks.as_ptr(), 5, (&raw const k3) as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(ks.as_ptr(), 7, (&raw const k3) as u64, 0, 0),
                S_OK
            );

            // DeleteKey(0) removes k1; out-of-range returns E_INVALIDARG.
            assert_eq!(com_call_slot(ks.as_ptr(), 6, 9, 0, 0), E_INVALIDARG);
            assert_eq!(com_call_slot(ks.as_ptr(), 6, 0, 0, 0), S_OK);
            assert_eq!(
                com_call_slot(ks.as_ptr(), 7, (&raw const k1) as u64, 0, 0),
                S_FALSE
            );

            // RemoveKey removes k2 and succeeds idempotently when absent.
            assert_eq!(
                com_call_slot(ks.as_ptr(), 8, (&raw const k2) as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(ks.as_ptr(), 8, (&raw const k2) as u64, 0, 0),
                S_OK
            );
            assert_eq!(
                com_call_slot(ks.as_ptr(), 3, (&raw mut count) as u64, 0, 0),
                S_OK
            );
            assert_eq!(count, 1);

            // Unsupported IID returns E_NOINTERFACE.
            let bad_iid = guid("11111111-2222-3333-4444-555555555555").to_bytes();
            assert_eq!(
                PropsysOrdinal408(null(), 0, bad_iid.as_ptr(), &mut raw),
                E_NOINTERFACE
            );
            assert!(raw.is_null());
            assert_eq!(
                PropsysOrdinal408(null(), 2, iid_pks.as_ptr(), &mut raw),
                E_INVALIDARG
            );
        }
    }

    #[test]
    fn ordinals_411_and_412_stream_blob_roundtrip() {
        unsafe {
            let payload = b"propsys-retail-blob-payload";
            let stm_raw = SHCreateMemStream(payload.as_ptr(), payload.len() as u32);
            assert!(!stm_raw.is_null());
            let stm = ComPtr::from_raw(stm_raw).unwrap();

            let mut pv = [0u8; 24];
            assert_eq!(PropsysOrdinal411(stm.as_ptr(), pv.as_mut_ptr()), S_OK);
            assert_eq!(pv_vt(pv.as_ptr()), VT_BLOB);
            assert_eq!(
                pv.as_ptr().add(8).cast::<u32>().read_unaligned(),
                payload.len() as u32
            );

            // Convert VT_BLOB back to an IStream via #412 and verify contents.
            let iid_stm = IID_IStream.to_bytes();
            let mut out_stm_raw = null_mut();
            assert_eq!(
                PropsysOrdinal412(pv.as_ptr(), iid_stm.as_ptr(), &mut out_stm_raw),
                S_OK
            );
            let out_stm = ComPtr::from_raw(out_stm_raw).unwrap();
            let mut read_buf = [0u8; 64];
            let mut got_read = 0u32;
            assert_eq!(
                com_call_slot(
                    out_stm.as_ptr(),
                    3,
                    read_buf.as_mut_ptr() as u64,
                    payload.len() as u64,
                    (&raw mut got_read) as u64,
                ),
                S_OK
            );
            assert_eq!(got_read as usize, payload.len());
            assert_eq!(&read_buf[..payload.len()], payload);

            // Negative checks: #411 at EOF yields E_UNEXPECTED and clears pv; #412 rejects non-blob.
            let mut pv_eof = [0u8; 24];
            assert_eq!(
                PropsysOrdinal411(stm.as_ptr(), pv_eof.as_mut_ptr()),
                E_UNEXPECTED
            );
            assert_eq!(pv_vt(pv_eof.as_ptr()), VT_EMPTY);
            assert_eq!(
                PropsysOrdinal411(null_mut(), pv_eof.as_mut_ptr()),
                E_INVALIDARG
            );

            let mut pv_u32 = [0u8; 24];
            assert_eq!(InitPropVariantFromUInt32(5, pv_u32.as_mut_ptr()), S_OK);
            assert_eq!(
                PropsysOrdinal412(pv_u32.as_ptr(), iid_stm.as_ptr(), &mut out_stm_raw),
                E_NOTIMPL
            );
            let mut pv_empty_blob = [0u8; 24];
            pv_set_vt(pv_empty_blob.as_mut_ptr(), VT_BLOB);
            assert_eq!(
                PropsysOrdinal412(pv_empty_blob.as_ptr(), iid_stm.as_ptr(), &mut out_stm_raw),
                E_INVALIDARG
            );

            let _ = PropVariantClear(pv.as_mut_ptr());
        }
    }

    #[test]
    fn ordinals_413_and_414_create_adapters_from_objects() {
        unsafe {
            let init_hr = CoInitializeEx(null_mut(), 2);
            let iid_store = IID_IPropertyStore.to_bytes();
            let iid_sets = structured::IID_SETS.to_bytes();

            let mut s1_raw = null_mut();
            let mut s2_raw = null_mut();
            assert_eq!(
                PSCreateMemoryPropertyStore(iid_store.as_ptr(), &mut s1_raw),
                S_OK
            );
            assert_eq!(
                PSCreateMemoryPropertyStore(iid_store.as_ptr(), &mut s2_raw),
                S_OK
            );
            let s1 = ComPtr::from_raw(s1_raw).unwrap();
            let s2 = ComPtr::from_raw(s2_raw).unwrap();

            let k1 = PropertyKey {
                fmtid: FMTID_STORAGE,
                pid: 10,
            };
            let k2 = PropertyKey {
                fmtid: FMTID_STORAGE,
                pid: 12,
            };
            let mut v1 = [0u8; 24];
            let mut v2 = [0u8; 24];
            assert_eq!(InitPropVariantFromUInt32(111, v1.as_mut_ptr()), S_OK);
            assert_eq!(InitPropVariantFromUInt32(222, v2.as_mut_ptr()), S_OK);
            assert_eq!(
                com_call_slot(
                    s1.as_ptr(),
                    6,
                    (&raw const k1) as u64,
                    v1.as_ptr() as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(
                com_call_slot(
                    s2.as_ptr(),
                    6,
                    (&raw const k2) as u64,
                    v2.as_ptr() as u64,
                    0
                ),
                S_OK
            );

            // #413 wraps single object as IPropertySetStorage adapter.
            let mut adp1_raw = null_mut();
            assert_eq!(
                PropsysOrdinal413(s1.as_ptr(), 0, iid_sets.as_ptr(), &mut adp1_raw),
                S_OK
            );
            let _adp1 = ComPtr::from_raw(adp1_raw).unwrap();
            assert_eq!(
                PropsysOrdinal413(null_mut(), 0, iid_sets.as_ptr(), &mut adp1_raw),
                E_POINTER
            );

            // #414 multiplexes 2 stores in read mode and rejects STGM_READWRITE (2).
            let objs = [s1.as_ptr(), s2.as_ptr()];
            let mut adp2_raw = null_mut();
            assert_eq!(
                PropsysOrdinal414(objs.as_ptr(), 2, 2, iid_store.as_ptr(), &mut adp2_raw),
                STG_E_ACCESSDENIED
            );
            assert_eq!(
                PropsysOrdinal414(objs.as_ptr(), 0, 0, iid_store.as_ptr(), &mut adp2_raw),
                E_FAIL
            );
            assert_eq!(
                PropsysOrdinal414(objs.as_ptr(), 2, 0, iid_store.as_ptr(), &mut adp2_raw),
                S_OK
            );
            let adp2 = ComPtr::from_raw(adp2_raw).unwrap();
            let mut pv_out = [0u8; 24];
            let mut got = 0u32;
            assert_eq!(
                com_call_slot(
                    adp2.as_ptr(),
                    5,
                    (&raw const k2) as u64,
                    pv_out.as_mut_ptr() as u64,
                    0
                ),
                S_OK
            );
            assert_eq!(PropVariantToUInt32(pv_out.as_ptr(), &mut got), S_OK);
            assert_eq!(got, 222);

            if init_hr >= 0 {
                CoUninitialize();
            }
        }
    }

    #[test]
    fn ordinal_418_reads_guest_kindmap_and_handles_errors() {
        unsafe {
            let subkey = strings::to_wide_z(KINDMAP_SUBKEY);
            let mut hkey: HANDLE = null_mut();
            let status = RegCreateKeyExW(
                HKLM,
                subkey.as_ptr(),
                0,
                null_mut(),
                0,
                KEY_READ | KEY_WRITE,
                null_mut(),
                &mut hkey,
                null_mut(),
            );
            assert_eq!(status, ERROR_SUCCESS);

            let ext_key = strings::to_wide_z(".gpretail");
            let kind_val = strings::to_wide_z("Document;Music");
            assert_eq!(
                RegSetValueExW(
                    hkey,
                    ext_key.as_ptr(),
                    0,
                    REG_SZ,
                    kind_val.as_ptr().cast(),
                    (kind_val.len() * 2) as u32,
                ),
                ERROR_SUCCESS
            );

            let query_upper = strings::to_wide_z(".GPRETAIL");
            let mut out: *mut u16 = null_mut();
            assert_eq!(PropsysOrdinal418(query_upper.as_ptr(), &mut out), S_OK);
            assert_eq!(read_wide_z(out), "document;music");
            CoTaskMemFree(out.cast());

            let _ = RegDeleteValueW(hkey, ext_key.as_ptr());
            let _ = RegCloseKey(hkey);

            // Missing extension -> HRESULT_FROM_WIN32(ERROR_NO_DATA).
            assert_eq!(
                PropsysOrdinal418(query_upper.as_ptr(), &mut out),
                HRESULT_ERROR_NO_DATA
            );
            assert!(out.is_null());

            // Empty string -> TYPE_E_ELEMENTNOTFOUND; too long -> STRSAFE_E_INSUFFICIENT_BUFFER.
            let empty = [0u16];
            assert_eq!(
                PropsysOrdinal418(empty.as_ptr(), &mut out),
                TYPE_E_ELEMENTNOTFOUND
            );
            let mut long_ext = vec![b'a' as u16; KIND_EXT_MAX_CCH];
            long_ext.push(0);
            assert_eq!(
                PropsysOrdinal418(long_ext.as_ptr(), &mut out),
                STRSAFE_E_INSUFFICIENT_BUFFER
            );
            assert_eq!(PropsysOrdinal418(empty.as_ptr(), null_mut()), E_POINTER);
        }
    }

    #[test]
    fn ordinals_420_421_422_format_datetime_and_sizes() {
        unsafe {
            // #420: sentinel values return 0; valid FILETIME formats non-empty string.
            let zero_ft = FILETIME {
                dwLowDateTime: 0,
                dwHighDateTime: 0,
            };
            let fat_ft = FILETIME {
                dwLowDateTime: FAT_EPOCH_SENTINEL as u32,
                dwHighDateTime: (FAT_EPOCH_SENTINEL >> 32) as u32,
            };
            let mut dt_buf = [0x55u16; 64];
            assert_eq!(
                PropsysOrdinal420(&zero_ft, null_mut(), dt_buf.as_mut_ptr(), 64),
                0
            );
            assert_eq!(dt_buf[0], 0);
            assert_eq!(
                PropsysOrdinal420(&fat_ft, null_mut(), dt_buf.as_mut_ptr(), 64),
                0
            );

            let valid_ft = FILETIME {
                dwLowDateTime: 0x2000_0000,
                dwHighDateTime: 0x01DA_6B20,
            };
            let mut flags = 0x0000_0003u32;
            let written = PropsysOrdinal420(&valid_ft, &mut flags, dt_buf.as_mut_ptr(), 64);
            assert!(written > 0);
            assert!(!read_wide_z(dt_buf.as_ptr()).is_empty());

            // #421: StrFormatByteSizeW boundaries including 0xfa000 shift.
            let mut buf = [0u16; 64];
            for (bytes, expected) in [
                (0i64, "0 bytes"),
                (512, "512 bytes"),
                (1023, "1023 bytes"),
                (1024, "1.00 KB"),
                (1536, "1.50 KB"),
                (15_360, "15.0 KB"),
                (102_400, "100 KB"),
                (1_023_999, "999 KB"),
                (1_024_000, "0.97 MB"),
                (1_048_576, "1.00 MB"),
            ] {
                assert_eq!(
                    PropsysOrdinal421(bytes, buf.as_mut_ptr(), 64),
                    buf.as_mut_ptr()
                );
                assert_eq!(read_wide_z(buf.as_ptr()), expected);
            }
            assert_eq!(PropsysOrdinal421(1024, null_mut(), 64), null_mut());
            assert_eq!(
                PropsysOrdinal421(1024, buf.as_mut_ptr(), 0),
                buf.as_mut_ptr()
            );

            // #422: StrFormatKBSizeW ceiling division and thousands grouping.
            for (bytes, expected) in [
                (0i64, "0 KB"),
                (1, "1 KB"),
                (1024, "1 KB"),
                (1025, "2 KB"),
                (1_048_576, "1,024 KB"),
            ] {
                assert_eq!(
                    PropsysOrdinal422(bytes, buf.as_mut_ptr(), 64),
                    buf.as_mut_ptr()
                );
                assert_eq!(read_wide_z(buf.as_ptr()), expected);
            }
            assert_eq!(PropsysOrdinal422(1024, null_mut(), 64), null_mut());
            assert_eq!(
                PropsysOrdinal422(1024, buf.as_mut_ptr(), 0),
                buf.as_mut_ptr()
            );
        }
    }
}
