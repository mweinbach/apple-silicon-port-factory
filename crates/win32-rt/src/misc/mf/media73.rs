//! Retail-verified Media Foundation sequencer-offset, property-store, and
//! `PROPVARIANT` helpers in `mf.dll` (forwarded to `mfcore.dll` on Windows 8+):
//! - `MFReadSequencerSegmentOffset`
//! - `CopyPropertyStore`
//! - `ExtractPropVariant`
//! - `AppendPropVariant`
//! - `ConvertPropVariant`
//!
//! # Static factual ABI evidence
//! Verified via read-only `xcrun llvm-objdump -d --no-show-raw-insn --print-imm-hex`
//! and public CodeView PDB inspection against SHA-256 verified Microsoft Windows 11
//! x64 `mfcore.dll` `10.0.26100.9818` (`ImageBase 0x180000000`, MSDL key
//! `91E7583D41a000`, SHA-256
//! `d292a3ea7aafb9ca0c2364c3441d05dfd2c70f972df43f94532c1e2fb937a1d6`,
//! `mfcore.pdb` `699EDAC728348F99A9A00B7E7FC64F5E1`):
//!
//! - `MFReadSequencerSegmentOffset` (ord `#50`, RVA `0x232be0`):
//!   `HRESULT WINAPI MFReadSequencerSegmentOffset(const PROPVARIANT *pvarSegmentOffset, MFSequencerElementId *pdwId, MFTIME *phnsOffset)`.
//!   Null `pvarSegmentOffset` returns `E_POINTER` (`0x80004003`). Requires
//!   `vt == VT_UNKNOWN` (`0x000D`) and non-null `punkVal` (else `E_INVALIDARG`
//!   `0x80070057`). Queries `CLSID_SegmentOffset`
//!   (`{19c3bd54-00ec-4362-bdd3-04b57ab96d47}`) or reads the native
//!   `MFCreateSequencerSegmentOffset` object, writing `id` (`+0x10`, `u32`) to
//!   optional `pdwId` and `offset` (`+0x18`, `i64`) to optional `phnsOffset`.
//!
//! - `CopyPropertyStore` (ord `#3`, RVA `0x11f970`):
//!   `HRESULT WINAPI CopyPropertyStore(REFGUID guidFormatId, IPropertyStore *pDest, IPropertyStore *pSrc)`.
//!   Null `pDest` or `pSrc` returns `E_INVALIDARG`. Enumerates `pSrc` via
//!   `GetCount`/`GetAt`/`GetValue` (slots 3/4/5), copies every key when
//!   `*guidFormatId == GUID_NULL` or only keys with `key.fmtid == *guidFormatId`,
//!   calls `pDest->SetValue` (slot 6), ignores `MF_E_PROPERTY_READ_ONLY`
//!   (`0xC00D3E8E`), clears each temporary `PROPVARIANT`, and does not call
//!   `Commit`.
//!
//! - `ExtractPropVariant` (ord `#10`, RVA `0x1882a0` -> `0x180192ff4`,
//!   `CMFPropVariantConvert::ExtractData`):
//!   `HRESULT WINAPI ExtractPropVariant(const PROPVARIANT *pvar, void *pData, ULONG *pcbData)`.
//!   Rejects `VT_VECTOR` with `MF_E_PROPERTY_VECTOR_NOT_ALLOWED` (`0xC00D36EB`)
//!   and `VT_EMPTY` with `MF_E_PROPERTY_EMPTY` (`0xC00D36E9`). Computes byte size
//!   via `GetDataSize`/`GetVarTypeSize` (rejecting disallowed types such as
//!   `VT_DECIMAL` with `MF_E_PROPERTY_TYPE_NOT_ALLOWED` `0xC00D36E8`). If
//!   `needed > *pcbData`, writes `needed` to `*pcbData` and returns
//!   `MF_E_BUFFERTOOSMALL` (`0xC00D36B1`). Rejects zero-length payloads for
//!   `vt >= 2` with `E_INVALIDARG`. For `VT_BOOL`, `*pcbData == 2` writes
//!   `VARIANT_BOOL` (`u16`), `*pcbData == 4` writes Win32 `BOOL` (`u32`, `1` iff
//!   `0xFFFF`), and other sizes fail with `E_UNEXPECTED` (`0x8000FFFF`). Calls
//!   `AddRef` when extracting non-null `VT_UNKNOWN`/`VT_DISPATCH` pointers, and
//!   writes `needed` to `*pcbData` on success.
//!
//! - `AppendPropVariant` (ord `#1`, RVA `0x1881a0` -> `0x18018f154`,
//!   `CMFPropVariantConvert::Concatenate`):
//!   `HRESULT WINAPI AppendPropVariant(PROPVARIANT *pvarDest, const PROPVARIANT *pvarSrc)`.
//!   Rejects aliased `pvarDest == pvarSrc` with `E_POINTER`, mismatched non-empty
//!   base types with `MF_E_PROPERTY_TYPE_NOT_SUPPORTED` (`0xC00D36E7`), and
//!   `VT_DECIMAL` with `MF_E_PROPERTY_TYPE_NOT_ALLOWED` (`0xC00D36E8`). Empty
//!   `pvarSrc` is an `S_OK` no-op. Empty `pvarDest` with a 1-element source
//!   produces a scalar copy (unwrapping a 1-element vector). Otherwise allocates
//!   a `VT_VECTOR | base` array with overflow checks (`0x80070216`), moves
//!   existing `pvarDest` elements, deep-clones `pvarSrc` elements (including
//!   `SysAllocStringLen` for `VT_BSTR`, `CoTaskMemAlloc` for strings/blobs,
//!   inline `CLSID`s for `CACLSID`, `AddRef` for COM pointers), and updates
//!   `pvarDest` atomically.
//!
//! - `ConvertPropVariant` (ord `#2`, RVA `0x1881b0` -> `0x18018fb84`,
//!   `CMFPropVariantConvert::Convert`):
//!   `HRESULT WINAPI ConvertPropVariant(PROPVARIANT *pvar, VARTYPE vt)`.
//!   Rejects non-scalar target `vt` (`vt & !0xFFF != 0`) or `VT_VECTOR` source
//!   with `MF_E_PROPERTY_VECTOR_NOT_ALLOWED`. Same base type is an `S_OK` no-op.
//!   Attempts `VariantChangeType(pvar, pvar, VARIANT_NOVALUEPROP, vt)` first,
//!   then falls back to Media Foundation's in-place conversions: integer
//!   reinterpretation and `VT_FILETIME <-> VT_I8/VT_UI8`, wide-string integer/
//!   parenthesized-integer/empty-to-`VT_EMPTY`/float/boolean (`0/off/no/n/false/f`
//!   vs `1/on/yes/y/true/t`)/`CLSIDFromString` parsing, `VT_BSTR`/`VT_BLOB`/
//!   integer formatting to `VT_LPWSTR`, and `VT_LPWSTR` to NUL-terminated
//!   UTF-16 `VT_BLOB`.
//!
//! Note on `MergePropertyStore`: intentionally omitted because across four
//! retail Microsoft x64 `mfcore.dll` images (`12.0.10240.17741`,
//! `10.0.14393.3541`, `10.0.19041.331`, `10.0.26100.9818`), it is strictly
//! failure-only (`E_INVALIDARG` on NULL arg1/arg2, `E_NOTIMPL` otherwise).

use std::ffi::c_void;
use std::ptr::{null, null_mut};

use crate::com::{guid, Guid};
use crate::kernel32::memory::{
    inaccessible, read_guest_io_bytes, read_terminated_bytes, write_guest_io_bytes,
};
use crate::misc::combase::interface::method as validated_com_method;
use crate::misc::mferror::MF_E_BUFFERTOOSMALL;
use crate::misc::ole32::{
    CLSIDFromString, CoTaskMemAlloc, CoTaskMemFree, PropVariantClear,
};
use crate::misc::oleaut32::{SysAllocStringLen, SysFreeString, VariantChangeType};
use crate::types::{E_INVALIDARG, E_OUTOFMEMORY, E_POINTER, HRESULT, S_OK};

const PROPVARIANT_SIZE: usize = 24;
const PROPERTYKEY_SIZE: usize = 20;
const GUID_SIZE: usize = 16;
const MAX_PROPVARIANT_BYTES: usize = 16 * 1024 * 1024;
const MAX_VECTOR_ELEMS: usize = 65_536;

const E_UNEXPECTED: HRESULT = 0x8000_FFFFu32 as HRESULT;
const INTSAFE_E_ARITHMETIC_OVERFLOW: HRESULT = 0x8007_0216u32 as HRESULT;

const MF_E_PROPERTY_TYPE_NOT_SUPPORTED: HRESULT = 0xC00D_36E7u32 as HRESULT;
const MF_E_PROPERTY_TYPE_NOT_ALLOWED: HRESULT = 0xC00D_36E8u32 as HRESULT;
const MF_E_PROPERTY_EMPTY: HRESULT = 0xC00D_36E9u32 as HRESULT;
const MF_E_PROPERTY_VECTOR_NOT_ALLOWED: HRESULT = 0xC00D_36EBu32 as HRESULT;
const MF_E_PROPERTY_READ_ONLY: HRESULT = 0xC00D_3E8Eu32 as HRESULT;

const VT_EMPTY: u16 = 0;
const VT_NULL: u16 = 1;
const VT_I2: u16 = 2;
const VT_I4: u16 = 3;
const VT_R4: u16 = 4;
const VT_R8: u16 = 5;
const VT_CY: u16 = 6;
const VT_DATE: u16 = 7;
const VT_BSTR: u16 = 8;
const VT_DISPATCH: u16 = 9;
const VT_ERROR: u16 = 10;
const VT_BOOL: u16 = 11;
const VT_VARIANT: u16 = 12;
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

const VARIANT_NOVALUEPROP: u16 = 0x0002;
const VARIANT_TRUE: u16 = 0xFFFF;
const VARIANT_FALSE: u16 = 0x0000;

/// Retail `mfcore.dll!CLSID_SegmentOffset` (`0x18038bce0`).
const CLSID_SEGMENT_OFFSET: Guid = guid("19c3bd54-00ec-4362-bdd3-04b57ab96d47");
const GUID_NULL_BYTES: [u8; 16] = [0u8; 16];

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
fn ranges_overlap(a: usize, a_len: usize, b: usize, b_len: usize) -> bool {
    a_len > 0 && b_len > 0 && a < b.saturating_add(b_len) && b < a.saturating_add(a_len)
}

#[inline]
unsafe fn invoke_com_slot0(obj: *mut c_void, slot: usize) -> Result<u64, HRESULT> {
    let target = validated_com_method(obj, slot)?;
    Ok(crate::call_guest8(target, obj as u64, 0, 0, 0, 0, 0, 0, 0))
}

#[inline]
unsafe fn invoke_com_slot1(obj: *mut c_void, slot: usize, a1: u64) -> Result<HRESULT, HRESULT> {
    let target = validated_com_method(obj, slot)?;
    Ok(crate::call_guest8(target, obj as u64, a1, 0, 0, 0, 0, 0, 0) as HRESULT)
}

#[inline]
unsafe fn invoke_com_slot2(
    obj: *mut c_void,
    slot: usize,
    a1: u64,
    a2: u64,
) -> Result<HRESULT, HRESULT> {
    let target = validated_com_method(obj, slot)?;
    Ok(crate::call_guest8(target, obj as u64, a1, a2, 0, 0, 0, 0, 0) as HRESULT)
}

/// Retail `CMFPropVariantConvert::GetVarTypeSize` (`0x1801940dc`).
fn var_type_size(vt: u16) -> Result<u32, HRESULT> {
    let is_vec = (vt & VT_VECTOR) != 0;
    match vt & VT_TYPEMASK {
        VT_EMPTY | VT_NULL => Ok(0),
        VT_I1 | VT_UI1 => Ok(1),
        VT_I2 | VT_BOOL | VT_UI2 => Ok(2),
        VT_I4 | VT_R4 | VT_ERROR | VT_UI4 | VT_INT | VT_UINT => Ok(4),
        VT_R8 | VT_CY | VT_DATE | VT_BSTR | VT_DISPATCH | VT_UNKNOWN | VT_I8 | VT_UI8
        | VT_LPSTR | VT_LPWSTR | VT_FILETIME => Ok(8),
        VT_BLOB => Ok(16),
        VT_CLSID => Ok(if is_vec { 16 } else { 8 }),
        _ => Err(MF_E_PROPERTY_TYPE_NOT_ALLOWED),
    }
}

// Only transfer ownership of allocations that the corresponding clear path
// can free. Never ask an IMallocSpy to determine a guest buffer's extent.
unsafe fn validate_owned_scalar(
    pv: &[u8; PROPVARIANT_SIZE],
    owner: *const u8,
) -> Result<(), HRESULT> {
    let vt = u16::from_le_bytes([pv[0], pv[1]]);
    if vt & !VT_TYPEMASK != 0 {
        return Err(MF_E_PROPERTY_TYPE_NOT_ALLOWED);
    }
    var_type_size(vt)?;
    let offset = if vt == VT_BLOB { 16 } else { 8 };
    let addr = usize::from_le_bytes(pv[offset..offset + 8].try_into().unwrap());
    if addr == 0 {
        return if vt == VT_BLOB && pv[8..12] != [0; 4] { Err(E_POINTER) } else { Ok(()) };
    }
    let (start, size) = match vt {
        VT_UNKNOWN | VT_DISPATCH => {
            validated_com_method(addr as *mut c_void, 2)?;
            return Ok(());
        }
        VT_BSTR => {
            let start = addr.checked_sub(4).ok_or(E_POINTER)?;
            let size = crate::heap::size(start as *mut c_void).ok_or(E_INVALIDARG)?;
            if size < 6 || size > MAX_PROPVARIANT_BYTES + 6 || !readable(start as *const u8, size) {
                return Err(E_INVALIDARG);
            }
            let n = (start as *const u32).read_unaligned() as usize;
            if n % 2 != 0 || n > size - 6 || ((addr + n) as *const u16).read_unaligned() != 0 {
                return Err(E_INVALIDARG);
            }
            (start, size)
        }
        VT_LPSTR | VT_LPWSTR | VT_BLOB | VT_CLSID => {
            let size = crate::misc::combase::malloc::extent(addr as *mut c_void).ok_or(E_INVALIDARG)?;
            if size > MAX_PROPVARIANT_BYTES {
                return Err(E_INVALIDARG);
            }
            match vt {
                VT_LPSTR => { read_terminated_bytes::<1>(addr, size).map_err(|_| E_POINTER)?; }
                VT_LPWSTR => { read_terminated_bytes::<2>(addr, size / 2).map_err(|_| E_POINTER)?; }
                VT_CLSID if size < GUID_SIZE => return Err(E_INVALIDARG),
                VT_BLOB if u32::from_le_bytes(pv[8..12].try_into().unwrap()) as usize > size =>
                    return Err(E_INVALIDARG),
                _ => {}
            }
            (addr, size)
        }
        _ => return Ok(()),
    };
    if ranges_overlap(start, size, owner as usize, PROPVARIANT_SIZE) {
        return Err(E_INVALIDARG);
    }
    Ok(())
}

/// Reads a NUL-terminated UTF-16LE string from guest memory, returning UTF-16
/// code units excluding the NUL terminator.
unsafe fn read_guest_wide_units(ptr: *const u16) -> Result<Vec<u16>, HRESULT> {
    if ptr.is_null() {
        return Err(E_INVALIDARG);
    }
    let raw = read_terminated_bytes::<2>(ptr as usize, MAX_PROPVARIANT_BYTES / 2)
        .map_err(|_| E_POINTER)?;
    let mut units = Vec::with_capacity(raw.len() / 2);
    for chunk in raw.chunks_exact(2) {
        units.push(u16::from_le_bytes([chunk[0], chunk[1]]));
    }
    Ok(units)
}

/// Reads a NUL-terminated ANSI string from guest memory, returning bytes
/// excluding the NUL terminator.
unsafe fn read_guest_ansi_bytes(ptr: *const u8) -> Result<Vec<u8>, HRESULT> {
    if ptr.is_null() {
        return Err(E_INVALIDARG);
    }
    read_terminated_bytes::<1>(ptr as usize, MAX_PROPVARIANT_BYTES).map_err(|_| E_POINTER)
}

/// Allocates a `CoTaskMemAlloc`-owned NUL-terminated UTF-16LE string copy.
unsafe fn alloc_cotask_wide(units: &[u16]) -> Result<*mut u16, HRESULT> {
    let byte_len = units
        .len()
        .checked_add(1)
        .and_then(|n| n.checked_mul(2))
        .ok_or(E_OUTOFMEMORY)?;
    let dst = CoTaskMemAlloc(byte_len).cast::<u16>();
    if dst.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    for (idx, &ch) in units.iter().enumerate() {
        dst.add(idx).write_unaligned(ch);
    }
    dst.add(units.len()).write_unaligned(0);
    Ok(dst)
}

/// Allocates a `CoTaskMemAlloc`-owned NUL-terminated ANSI string copy.
unsafe fn alloc_cotask_ansi(bytes: &[u8]) -> Result<*mut u8, HRESULT> {
    let byte_len = bytes.len().checked_add(1).ok_or(E_OUTOFMEMORY)?;
    let dst = CoTaskMemAlloc(byte_len).cast::<u8>();
    if dst.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    if !bytes.is_empty() {
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
    }
    dst.add(bytes.len()).write_unaligned(0);
    Ok(dst)
}

/// Allocates a `SysAllocStringLen`-owned BSTR copy.
unsafe fn alloc_bstr_units(units: &[u16]) -> Result<*mut u16, HRESULT> {
    let len = u32::try_from(units.len()).map_err(|_| E_OUTOFMEMORY)?;
    let src = if units.is_empty() {
        null()
    } else {
        units.as_ptr()
    };
    let bstr = SysAllocStringLen(src, len);
    if bstr.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    Ok(bstr)
}

// ============================================================================
// 1. MFReadSequencerSegmentOffset
// ============================================================================

/// Retail `mfcore.dll` (forwarded from `mf.dll`):
/// `HRESULT WINAPI MFReadSequencerSegmentOffset(const PROPVARIANT *pvarSegmentOffset, MFSequencerElementId *pdwId, MFTIME *phnsOffset)`.
pub unsafe extern "win64" fn MFReadSequencerSegmentOffset(
    pvar_segment_offset: *const u8,
    pdw_id: *mut u32,
    phns_offset: *mut i64,
) -> HRESULT {
    if !readable(pvar_segment_offset, PROPVARIANT_SIZE) {
        return E_POINTER;
    }

    let mut pv = [0u8; PROPVARIANT_SIZE];
    if read_guest_io_bytes(pvar_segment_offset, &mut pv).is_err() {
        return E_POINTER;
    }
    let vt = u16::from_le_bytes([pv[0], pv[1]]);
    let punk = usize::from_le_bytes(pv[8..16].try_into().unwrap()) as *mut c_void;
    if vt != VT_UNKNOWN || punk.is_null() {
        return E_INVALIDARG;
    }

    let (id, offset) = if let Some(pair) = super::media_helpers::segment_offset(pv.as_ptr()) {
        pair
    } else {
        let mut seg_obj: *mut c_void = null_mut();
        let hr = match invoke_com_slot2(
            punk,
            0,
            (&CLSID_SEGMENT_OFFSET as *const Guid) as u64,
            (&mut seg_obj as *mut *mut c_void) as u64,
        ) {
            Ok(hr) => hr,
            Err(hr) => return hr,
        };
        if hr < 0 {
            return hr;
        }
        if !readable(seg_obj.cast::<u8>(), 0x20) {
            if !seg_obj.is_null() {
                let _ = invoke_com_slot0(seg_obj, 2);
            }
            return E_POINTER;
        }
        let mut obj_bytes = [0u8; 0x20];
        let read_ok = read_guest_io_bytes(seg_obj.cast::<u8>(), &mut obj_bytes).is_ok();
        let _ = invoke_com_slot0(seg_obj, 2);
        if !read_ok {
            return E_POINTER;
        }
        let id = u32::from_le_bytes(obj_bytes[0x10..0x14].try_into().unwrap());
        let offset = i64::from_le_bytes(obj_bytes[0x18..0x20].try_into().unwrap());
        (id, offset)
    };

    if (!pdw_id.is_null() && !phns_offset.is_null()
        && ranges_overlap(pdw_id as usize, 4, phns_offset as usize, 8))
        || (!pdw_id.is_null() && !writable(pdw_id))
        || (!phns_offset.is_null() && !writable(phns_offset))
    {
        return E_POINTER;
    }
    if !pdw_id.is_null() {
        pdw_id.write_unaligned(id);
    }
    if !phns_offset.is_null() {
        phns_offset.write_unaligned(offset);
    }
    S_OK
}

// ============================================================================
// 2. CopyPropertyStore
// ============================================================================

/// Retail `mfcore.dll` (forwarded from `mf.dll`):
/// `HRESULT WINAPI CopyPropertyStore(REFGUID guidFormatId, IPropertyStore *pDest, IPropertyStore *pSrc)`.
pub unsafe extern "win64" fn CopyPropertyStore(
    guid_format_id: *const Guid,
    p_dest: *mut c_void,
    p_src: *mut c_void,
) -> HRESULT {
    if p_src.is_null() || p_dest.is_null() {
        return E_INVALIDARG;
    }
    if !readable(guid_format_id.cast::<u8>(), GUID_SIZE) {
        return E_POINTER;
    }
    let mut filter_guid = [0u8; GUID_SIZE];
    if read_guest_io_bytes(guid_format_id.cast::<u8>(), &mut filter_guid).is_err() {
        return E_POINTER;
    }

    let mut count = 0u32;
    let hr = match invoke_com_slot1(p_src, 3, (&mut count as *mut u32) as u64) {
        Ok(hr) => hr,
        Err(hr) => return hr,
    };
    if hr < 0 {
        return hr;
    }

    if count as usize > MAX_VECTOR_ELEMS {
        return E_INVALIDARG;
    }
    let copy_all = filter_guid == GUID_NULL_BYTES;
    for index in 0..count {
        let mut key = [0u8; PROPERTYKEY_SIZE];
        let hr = match invoke_com_slot2(p_src, 4, index as u64, key.as_mut_ptr() as u64) {
            Ok(hr) => hr,
            Err(hr) => return hr,
        };
        if hr < 0 {
            return hr;
        }
        if !copy_all && key[..GUID_SIZE] != filter_guid {
            continue;
        }

        let mut pv = [0u8; PROPVARIANT_SIZE];
        let hr = match invoke_com_slot2(p_src, 5, key.as_ptr() as u64, pv.as_mut_ptr() as u64) {
            Ok(hr) => hr,
            Err(hr) => return hr,
        };
        if hr < 0 {
            return hr;
        }
        if let Err(err) = validate_owned_scalar(&pv, pv.as_ptr()) {
            return err;
        }
        // SetValue can re-enter or overwrite the borrowed descriptor.
        let mut owned = pv;
        let set_hr = invoke_com_slot2(p_dest, 6, key.as_ptr() as u64, pv.as_ptr() as u64)
            .unwrap_or_else(|err| err);
        let _ = PropVariantClear(owned.as_mut_ptr());
        if set_hr < 0 && set_hr != MF_E_PROPERTY_READ_ONLY {
            return set_hr;
        }
    }

    S_OK
}

// ============================================================================
// 3. ExtractPropVariant
// ============================================================================

/// Retail `mfcore.dll` (forwarded from `mf.dll`):
/// `HRESULT WINAPI ExtractPropVariant(const PROPVARIANT *pvar, void *pData, ULONG *pcbData)`.
pub unsafe extern "win64" fn ExtractPropVariant(
    pvar: *const u8,
    p_data: *mut u8,
    pcb_data: *mut u32,
) -> HRESULT {
    if !readable(pvar, PROPVARIANT_SIZE) || !writable(pcb_data) {
        return E_POINTER;
    }

    let mut pv = [0u8; PROPVARIANT_SIZE];
    if read_guest_io_bytes(pvar, &mut pv).is_err() {
        return E_POINTER;
    }

    let vt = u16::from_le_bytes([pv[0], pv[1]]);
    if (vt & VT_VECTOR) != 0 {
        return MF_E_PROPERTY_VECTOR_NOT_ALLOWED;
    }
    if vt == VT_EMPTY {
        return MF_E_PROPERTY_EMPTY;
    }
    if vt & !VT_TYPEMASK != 0 || vt == VT_VARIANT {
        return MF_E_PROPERTY_TYPE_NOT_ALLOWED;
    }

    let base = vt & VT_TYPEMASK;
    let mut wide_cache: Option<Vec<u16>> = None;
    let mut ansi_cache: Option<Vec<u8>> = None;

    let needed: u32 = match base {
        VT_BSTR | VT_LPWSTR => {
            let s_ptr = usize::from_le_bytes(pv[8..16].try_into().unwrap()) as *const u16;
            let units = match read_guest_wide_units(s_ptr) {
                Ok(u) => u,
                Err(hr) => return hr,
            };
            let bytes = match units.len().checked_add(1).and_then(|n| n.checked_mul(2)) {
                Some(b) if b <= u32::MAX as usize => b as u32,
                _ => return E_INVALIDARG,
            };
            wide_cache = Some(units);
            bytes
        }
        VT_LPSTR => {
            let s_ptr = usize::from_le_bytes(pv[8..16].try_into().unwrap()) as *const u8;
            let bytes = match read_guest_ansi_bytes(s_ptr) {
                Ok(b) => b,
                Err(hr) => return hr,
            };
            let len = match bytes.len().checked_add(1) {
                Some(b) if b <= u32::MAX as usize => b as u32,
                _ => return E_INVALIDARG,
            };
            ansi_cache = Some(bytes);
            len
        }
        VT_BLOB => u32::from_le_bytes(pv[8..12].try_into().unwrap()),
        VT_CLSID => GUID_SIZE as u32,
        _ => match var_type_size(vt) {
            Ok(sz) => sz,
            Err(hr) => return hr,
        },
    };

    let supplied = pcb_data.read_unaligned();
    if needed > supplied {
        pcb_data.write_unaligned(needed);
        return MF_E_BUFFERTOOSMALL;
    }
    if needed == 0 && vt >= 2 {
        return E_INVALIDARG;
    }
    let output_size = if base == VT_BOOL && supplied == 4 { 4 } else { needed as usize };
    if ranges_overlap(p_data as usize, output_size, pcb_data as usize, 4) {
        return E_POINTER;
    }

    match base {
        VT_EMPTY | VT_NULL => {}
        VT_BOOL => {
            let raw_bool = u16::from_le_bytes([pv[8], pv[9]]);
            if supplied == 2 {
                if !writable_bytes(p_data, 2) {
                    return E_POINTER;
                }
                if write_guest_io_bytes(p_data, &raw_bool.to_le_bytes()).is_err() {
                    return E_POINTER;
                }
            } else if supplied == 4 {
                if !writable_bytes(p_data, 4) {
                    return E_POINTER;
                }
                let win32_bool: u32 = if raw_bool == VARIANT_TRUE { 1 } else { 0 };
                if write_guest_io_bytes(p_data, &win32_bool.to_le_bytes()).is_err() {
                    return E_POINTER;
                }
            } else {
                return E_UNEXPECTED;
            }
        }
        VT_BSTR | VT_LPWSTR => {
            let units = wide_cache.as_deref().unwrap_or(&[]);
            let mut out = Vec::with_capacity(needed as usize);
            for &ch in units {
                out.extend_from_slice(&ch.to_le_bytes());
            }
            out.extend_from_slice(&0u16.to_le_bytes());
            if !writable_bytes(p_data, out.len()) {
                return E_POINTER;
            }
            if write_guest_io_bytes(p_data, &out).is_err() {
                return E_POINTER;
            }
        }
        VT_LPSTR => {
            let bytes = ansi_cache.as_deref().unwrap_or(&[]);
            let mut out = Vec::with_capacity(needed as usize);
            out.extend_from_slice(bytes);
            out.push(0);
            if !writable_bytes(p_data, out.len()) {
                return E_POINTER;
            }
            if write_guest_io_bytes(p_data, &out).is_err() {
                return E_POINTER;
            }
        }
        VT_BLOB => {
            let len = needed as usize;
            if len > MAX_PROPVARIANT_BYTES {
                return E_INVALIDARG;
            }
            let blob_ptr = usize::from_le_bytes(pv[16..24].try_into().unwrap()) as *const u8;
            if !readable(blob_ptr, len) || !writable_bytes(p_data, len) {
                return E_POINTER;
            }
            let mut buf = vec![0u8; len];
            if read_guest_io_bytes(blob_ptr, &mut buf).is_err()
                || write_guest_io_bytes(p_data, &buf).is_err()
            {
                return E_POINTER;
            }
        }
        VT_CLSID => {
            let guid_ptr = usize::from_le_bytes(pv[8..16].try_into().unwrap()) as *const u8;
            if !readable(guid_ptr, GUID_SIZE) || !writable_bytes(p_data, GUID_SIZE) {
                return E_POINTER;
            }
            let mut buf = [0u8; GUID_SIZE];
            if read_guest_io_bytes(guid_ptr, &mut buf).is_err()
                || write_guest_io_bytes(p_data, &buf).is_err()
            {
                return E_POINTER;
            }
        }
        VT_UNKNOWN | VT_DISPATCH => {
            if !writable_bytes(p_data, 8) {
                return E_POINTER;
            }
            let obj = usize::from_le_bytes(pv[8..16].try_into().unwrap()) as *mut c_void;
            if !obj.is_null() {
                if let Err(hr) = invoke_com_slot0(obj, 1) {
                    return hr;
                }
            }
            if !writable(pcb_data) || write_guest_io_bytes(p_data, &pv[8..16]).is_err() {
                if !obj.is_null() {
                    let _ = invoke_com_slot0(obj, 2);
                }
                return E_POINTER;
            }
        }
        _ => {
            let len = needed as usize;
            if !writable_bytes(p_data, len) {
                return E_POINTER;
            }
            if write_guest_io_bytes(p_data, &pv[8..8 + len]).is_err() {
                return E_POINTER;
            }
        }
    }

    pcb_data.write_unaligned(needed);
    S_OK
}

// ============================================================================
// 4. AppendPropVariant
// ============================================================================

/// Releases a single cloned element stored inside a vector buffer during rollback.
unsafe fn free_cloned_vector_elem(base: u16, slot: *mut u8) {
    match base {
        VT_BSTR => {
            let bstr = slot.cast::<*mut u16>().read_unaligned();
            if !bstr.is_null() {
                SysFreeString(bstr);
            }
        }
        VT_LPSTR | VT_LPWSTR => {
            let p = slot.cast::<*mut c_void>().read_unaligned();
            if !p.is_null() {
                CoTaskMemFree(p);
            }
        }
        VT_BLOB => {
            let p = slot.add(8).cast::<*mut c_void>().read_unaligned();
            if !p.is_null() {
                CoTaskMemFree(p);
            }
        }
        VT_UNKNOWN | VT_DISPATCH => {
            let obj = slot.cast::<*mut c_void>().read_unaligned();
            if !obj.is_null() {
                let _ = invoke_com_slot0(obj, 2);
            }
        }
        VT_VARIANT => {
            let _ = PropVariantClear(slot);
        }
        _ => {}
    }
}

/// Deep-clones one element from a scalar or vector source into `dst_slot` inside
/// a `VT_VECTOR | base` array buffer.
unsafe fn clone_elem_into_vector(
    base: u16,
    elem_size: usize,
    src_is_vec: bool,
    src_slot: *const u8,
    dst_slot: *mut u8,
) -> HRESULT {
    match base {
        VT_BSTR => {
            let s_ptr = src_slot.cast::<*const u16>().read_unaligned();
            if s_ptr.is_null() {
                dst_slot.cast::<*mut u16>().write_unaligned(null_mut());
                return S_OK;
            }
            let units = match read_guest_wide_units(s_ptr) {
                Ok(u) => u,
                Err(hr) => return hr,
            };
            let bstr = match alloc_bstr_units(&units) {
                Ok(p) => p,
                Err(hr) => return hr,
            };
            dst_slot.cast::<*mut u16>().write_unaligned(bstr);
            S_OK
        }
        VT_LPWSTR => {
            let s_ptr = src_slot.cast::<*const u16>().read_unaligned();
            if s_ptr.is_null() {
                dst_slot.cast::<*mut u16>().write_unaligned(null_mut());
                return S_OK;
            }
            let units = match read_guest_wide_units(s_ptr) {
                Ok(u) => u,
                Err(hr) => return hr,
            };
            let copy = match alloc_cotask_wide(&units) {
                Ok(p) => p,
                Err(hr) => return hr,
            };
            dst_slot.cast::<*mut u16>().write_unaligned(copy);
            S_OK
        }
        VT_LPSTR => {
            let s_ptr = src_slot.cast::<*const u8>().read_unaligned();
            if s_ptr.is_null() {
                dst_slot.cast::<*mut u8>().write_unaligned(null_mut());
                return S_OK;
            }
            let bytes = match read_guest_ansi_bytes(s_ptr) {
                Ok(b) => b,
                Err(hr) => return hr,
            };
            let copy = match alloc_cotask_ansi(&bytes) {
                Ok(p) => p,
                Err(hr) => return hr,
            };
            dst_slot.cast::<*mut u8>().write_unaligned(copy);
            S_OK
        }
        VT_BLOB => {
            let cb = src_slot.cast::<u32>().read_unaligned();
            let data_ptr = src_slot.add(8).cast::<*const u8>().read_unaligned();
            let len = cb as usize;
            if len > MAX_PROPVARIANT_BYTES {
                return E_INVALIDARG;
            }
            if len > 0 && !readable(data_ptr, len) {
                return E_POINTER;
            }
            let mut raw = vec![0u8; len];
            if len > 0 && read_guest_io_bytes(data_ptr, &mut raw).is_err() {
                return E_POINTER;
            }
            let copy = if len == 0 {
                let p = CoTaskMemAlloc(0).cast::<u8>();
                if p.is_null() {
                    return E_OUTOFMEMORY;
                }
                p
            } else {
                let p = CoTaskMemAlloc(len).cast::<u8>();
                if p.is_null() {
                    return E_OUTOFMEMORY;
                }
                std::ptr::copy_nonoverlapping(raw.as_ptr(), p, len);
                p
            };
            dst_slot.cast::<u32>().write_unaligned(cb);
            dst_slot.add(4).cast::<u32>().write_unaligned(0);
            dst_slot.add(8).cast::<*mut u8>().write_unaligned(copy);
            S_OK
        }
        VT_CLSID => {
            // Scalar VT_CLSID holds a CLSID* at +8; vector CACLSID stores inline 16-byte CLSIDs.
            let mut buf = [0u8; GUID_SIZE];
            if src_is_vec {
                if read_guest_io_bytes(src_slot, &mut buf).is_err() {
                    return E_POINTER;
                }
            } else {
                let guid_ptr = src_slot.cast::<*const u8>().read_unaligned();
                if !readable(guid_ptr, GUID_SIZE)
                    || read_guest_io_bytes(guid_ptr, &mut buf).is_err()
                {
                    return E_POINTER;
                }
            }
            std::ptr::copy_nonoverlapping(buf.as_ptr(), dst_slot, GUID_SIZE);
            S_OK
        }
        VT_UNKNOWN | VT_DISPATCH => {
            let obj = src_slot.cast::<*mut c_void>().read_unaligned();
            if !obj.is_null() {
                if let Err(hr) = invoke_com_slot0(obj, 1) {
                    return hr;
                }
            }
            dst_slot.cast::<*mut c_void>().write_unaligned(obj);
            S_OK
        }
        _ => {
            std::ptr::copy_nonoverlapping(src_slot, dst_slot, elem_size);
            S_OK
        }
    }
}

/// Unwraps a 1-element vector `pvar_src` into a scalar `PROPVARIANT` in `out_pv`.
unsafe fn unwrap_single_vector_elem(
    base: u16,
    elem_size: usize,
    src_elem: *const u8,
    out_pv: &mut [u8; PROPVARIANT_SIZE],
) -> HRESULT {
    out_pv.fill(0);
    out_pv[0..2].copy_from_slice(&base.to_le_bytes());
    match base {
        VT_CLSID => {
            let mut guid_bytes = [0u8; GUID_SIZE];
            if read_guest_io_bytes(src_elem, &mut guid_bytes).is_err() {
                return E_POINTER;
            }
            let copy = CoTaskMemAlloc(GUID_SIZE).cast::<u8>();
            if copy.is_null() {
                return E_OUTOFMEMORY;
            }
            std::ptr::copy_nonoverlapping(guid_bytes.as_ptr(), copy, GUID_SIZE);
            out_pv[8..16].copy_from_slice(&(copy as usize).to_le_bytes());
            S_OK
        }
        _ => clone_elem_into_vector(base, elem_size, true, src_elem, out_pv.as_mut_ptr().add(8)),
    }
}

/// Retail `mfcore.dll` (forwarded from `mf.dll`):
/// `HRESULT WINAPI AppendPropVariant(PROPVARIANT *pvarDest, const PROPVARIANT *pvarSrc)`.
pub unsafe extern "win64" fn AppendPropVariant(
    pvar_dest: *mut u8,
    pvar_src: *const u8,
) -> HRESULT {
    if pvar_dest.is_null()
        || pvar_src.is_null()
        || ranges_overlap(
            pvar_dest as usize,
            PROPVARIANT_SIZE,
            pvar_src as usize,
            PROPVARIANT_SIZE,
        )
    {
        return E_POINTER;
    }
    if !writable_bytes(pvar_dest, PROPVARIANT_SIZE) || !readable(pvar_src, PROPVARIANT_SIZE) {
        return E_POINTER;
    }

    let mut dst_pv = [0u8; PROPVARIANT_SIZE];
    let mut src_pv = [0u8; PROPVARIANT_SIZE];
    if read_guest_io_bytes(pvar_dest, &mut dst_pv).is_err()
        || read_guest_io_bytes(pvar_src, &mut src_pv).is_err()
    {
        return E_POINTER;
    }

    let vt_dst = u16::from_le_bytes([dst_pv[0], dst_pv[1]]);
    let vt_src = u16::from_le_bytes([src_pv[0], src_pv[1]]);
    let base_dst = vt_dst & VT_TYPEMASK;
    let base_src = vt_src & VT_TYPEMASK;

    if vt_src != VT_EMPTY && vt_dst != VT_EMPTY && base_src != base_dst {
        return MF_E_PROPERTY_TYPE_NOT_SUPPORTED;
    }
    if base_dst == VT_DECIMAL || base_src == VT_DECIMAL {
        return MF_E_PROPERTY_TYPE_NOT_ALLOWED;
    }
    if (vt_dst & !(VT_VECTOR | VT_TYPEMASK)) != 0 || (vt_src & !(VT_VECTOR | VT_TYPEMASK)) != 0 {
        return MF_E_PROPERTY_TYPE_NOT_ALLOWED;
    }
    if vt_src == VT_EMPTY {
        return S_OK;
    }

    let dst_is_vec = (vt_dst & VT_VECTOR) != 0;
    let src_is_vec = (vt_src & VT_VECTOR) != 0;
    let c_dst = if vt_dst == VT_EMPTY {
        0u32
    } else if dst_is_vec {
        u32::from_le_bytes(dst_pv[8..12].try_into().unwrap())
    } else {
        1u32
    };
    let c_src = if src_is_vec {
        u32::from_le_bytes(src_pv[8..12].try_into().unwrap())
    } else {
        1u32
    };

    let elem_size = match var_type_size(base_src | VT_VECTOR) {
        Ok(sz) if sz > 0 => sz as usize,
        Ok(_) => return MF_E_PROPERTY_TYPE_NOT_ALLOWED,
        Err(hr) => return hr,
    };

    let dst_elems_ptr = usize::from_le_bytes(dst_pv[16..24].try_into().unwrap()) as *mut u8;
    let src_elems_ptr = usize::from_le_bytes(src_pv[16..24].try_into().unwrap()) as *const u8;
    // Keep nested vectors off the copy path. A guest callback during AddRef
    // or allocation could otherwise change the remaining ownership graph.
    if (dst_is_vec || src_is_vec)
        && matches!(base_src, VT_BSTR | VT_LPSTR | VT_LPWSTR | VT_UNKNOWN | VT_DISPATCH | VT_BLOB)
        || base_src == VT_BLOB && c_dst != 0
    {
        return MF_E_PROPERTY_TYPE_NOT_ALLOWED;
    }
    if !dst_is_vec {
        if let Err(hr) = validate_owned_scalar(&dst_pv, pvar_dest) {
            return hr;
        }
    } else if c_dst == 0 && !dst_elems_ptr.is_null() {
        return E_INVALIDARG;
    }

    // Empty destination + single source element => scalar result (matching retail 0x18018f46a).
    if c_dst == 0 && c_src == 1 {
        let mut out_pv = [0u8; PROPVARIANT_SIZE];
        let hr = if src_is_vec {
            if !readable(src_elems_ptr, elem_size) {
                return E_POINTER;
            }
            unwrap_single_vector_elem(base_src, elem_size, src_elems_ptr, &mut out_pv)
        } else {
            out_pv[0..2].copy_from_slice(&base_src.to_le_bytes());
            match base_src {
                VT_CLSID => {
                    let guid_ptr =
                        usize::from_le_bytes(src_pv[8..16].try_into().unwrap()) as *const u8;
                    let mut guid_bytes = [0u8; GUID_SIZE];
                    if !readable(guid_ptr, GUID_SIZE)
                        || read_guest_io_bytes(guid_ptr, &mut guid_bytes).is_err()
                    {
                        return E_POINTER;
                    }
                    let copy = CoTaskMemAlloc(GUID_SIZE).cast::<u8>();
                    if copy.is_null() {
                        return E_OUTOFMEMORY;
                    }
                    std::ptr::copy_nonoverlapping(guid_bytes.as_ptr(), copy, GUID_SIZE);
                    out_pv[8..16].copy_from_slice(&(copy as usize).to_le_bytes());
                    S_OK
                }
                _ => clone_elem_into_vector(
                    base_src,
                    elem_size,
                    false,
                    src_pv.as_ptr().add(8),
                    out_pv.as_mut_ptr().add(8),
                ),
            }
        };
        if hr < 0 {
            return hr;
        }
        if write_guest_io_bytes(pvar_dest, &out_pv).is_err() {
            let _ = PropVariantClear(out_pv.as_mut_ptr());
            return E_POINTER;
        }
        return S_OK;
    }

    if c_dst == 0 && c_src == 0 {
        return S_OK;
    }

    let Some(total) = c_dst.checked_add(c_src) else {
        return INTSAFE_E_ARITHMETIC_OVERFLOW;
    };
    let total_bytes_u64 = (total as u64).saturating_mul(elem_size as u64);
    if total_bytes_u64 > u32::MAX as u64
        || (total as usize) > MAX_VECTOR_ELEMS
        || (total_bytes_u64 as usize) > MAX_PROPVARIANT_BYTES
    {
        return INTSAFE_E_ARITHMETIC_OVERFLOW;
    }
    let total_bytes = total_bytes_u64 as usize;

    let dst_bytes = (c_dst as usize).saturating_mul(elem_size);
    let src_bytes = (c_src as usize).saturating_mul(elem_size);
    if dst_is_vec && c_dst > 0 {
        let Some(size) = crate::misc::combase::malloc::extent(dst_elems_ptr.cast()) else {
            return E_INVALIDARG;
        };
        if size < dst_bytes
            || ranges_overlap(dst_elems_ptr as usize, size, pvar_dest as usize, PROPVARIANT_SIZE)
            || ranges_overlap(dst_elems_ptr as usize, size, pvar_src as usize, PROPVARIANT_SIZE)
            || (src_is_vec && ranges_overlap(dst_elems_ptr as usize, size, src_elems_ptr as usize, src_bytes))
        {
            return E_INVALIDARG;
        }
    }
    if src_is_vec && c_src > 0 && !readable(src_elems_ptr, src_bytes) {
        return E_POINTER;
    }
    if !dst_is_vec && c_dst == 1 && base_dst == VT_CLSID {
        let old_guid_ptr = usize::from_le_bytes(dst_pv[8..16].try_into().unwrap()) as *const u8;
        if !readable(old_guid_ptr, GUID_SIZE) {
            return E_POINTER;
        }
    }

    let mut src_snapshot = Vec::new();
    if src_is_vec && src_bytes != 0 {
        src_snapshot.resize(src_bytes, 0);
        if read_guest_io_bytes(src_elems_ptr, &mut src_snapshot).is_err() {
            return E_POINTER;
        }
    }
    let new_buf = CoTaskMemAlloc(total_bytes).cast::<u8>();
    if new_buf.is_null() {
        return E_OUTOFMEMORY;
    }
    std::ptr::write_bytes(new_buf, 0, total_bytes);

    // Clone all source elements first so any error leaves pvar_dest untouched.
    let mut cloned_src = 0usize;
    for i in 0..(c_src as usize) {
        let src_slot = if src_is_vec {
            src_snapshot.as_ptr().add(i * elem_size)
        } else {
            src_pv.as_ptr().add(8)
        };
        let dst_slot = new_buf.add((c_dst as usize + i) * elem_size);
        let hr = clone_elem_into_vector(base_src, elem_size, src_is_vec, src_slot, dst_slot);
        if hr < 0 {
            for j in 0..cloned_src {
                free_cloned_vector_elem(base_src, new_buf.add((c_dst as usize + j) * elem_size));
            }
            CoTaskMemFree(new_buf.cast::<c_void>());
            return hr;
        }
        cloned_src += 1;
    }

    // Move existing destination elements into new_buf[0..c_dst].
    let mut old_heap_to_free: *mut c_void = null_mut();
    if c_dst > 0 {
        if dst_is_vec {
            let mut dst_raw = vec![0u8; dst_bytes];
            if read_guest_io_bytes(dst_elems_ptr, &mut dst_raw).is_err() {
                for j in 0..cloned_src {
                    free_cloned_vector_elem(
                        base_src,
                        new_buf.add((c_dst as usize + j) * elem_size),
                    );
                }
                CoTaskMemFree(new_buf.cast::<c_void>());
                return E_POINTER;
            }
            std::ptr::copy_nonoverlapping(dst_raw.as_ptr(), new_buf, dst_bytes);
            old_heap_to_free = dst_elems_ptr.cast::<c_void>();
        } else if base_dst == VT_CLSID {
            let old_guid_ptr = usize::from_le_bytes(dst_pv[8..16].try_into().unwrap()) as *mut u8;
            let mut guid_bytes = [0u8; GUID_SIZE];
            if read_guest_io_bytes(old_guid_ptr, &mut guid_bytes).is_err() {
                for j in 0..cloned_src {
                    free_cloned_vector_elem(
                        base_src,
                        new_buf.add((c_dst as usize + j) * elem_size),
                    );
                }
                CoTaskMemFree(new_buf.cast::<c_void>());
                return E_POINTER;
            }
            std::ptr::copy_nonoverlapping(guid_bytes.as_ptr(), new_buf, GUID_SIZE);
            old_heap_to_free = old_guid_ptr.cast::<c_void>();
        } else {
            std::ptr::copy_nonoverlapping(dst_pv.as_ptr().add(8), new_buf, elem_size);
        }
    }

    let mut out_pv = [0u8; PROPVARIANT_SIZE];
    let new_vt = VT_VECTOR | base_src;
    out_pv[0..2].copy_from_slice(&new_vt.to_le_bytes());
    out_pv[8..12].copy_from_slice(&total.to_le_bytes());
    out_pv[16..24].copy_from_slice(&(new_buf as usize).to_le_bytes());

    if write_guest_io_bytes(pvar_dest, &out_pv).is_err() {
        for j in 0..cloned_src {
            free_cloned_vector_elem(base_src, new_buf.add((c_dst as usize + j) * elem_size));
        }
        CoTaskMemFree(new_buf.cast::<c_void>());
        return E_POINTER;
    }

    if !old_heap_to_free.is_null() {
        CoTaskMemFree(old_heap_to_free);
    }
    S_OK
}

// ============================================================================
// 5. ConvertPropVariant
// ============================================================================

fn is_integer_vt(vt: u16) -> bool {
    matches!(
        vt,
        VT_I1 | VT_UI1 | VT_I2 | VT_UI2 | VT_I4 | VT_UI4 | VT_I8 | VT_UI8 | VT_INT | VT_UINT
    )
}

fn is_signed_int_vt(vt: u16) -> bool {
    matches!(vt, VT_I1 | VT_I2 | VT_I4 | VT_I8 | VT_INT)
}

fn is_unsigned_int_vt(vt: u16) -> bool {
    matches!(vt, VT_UI1 | VT_UI2 | VT_UI4 | VT_UI8 | VT_UINT)
}

/// Parses a decimal signed 64-bit integer matching `swscanf("%I64d")` with
/// fallback `swscanf("(%I64d)")` (returning `0` on mismatch).
fn parse_mf_i64(s: &str) -> i64 {
    fn scan_i64(t: &str) -> Option<i64> {
        let bytes = t.trim_start().as_bytes();
        if bytes.is_empty() {
            return None;
        }
        let mut idx = 0usize;
        let neg = if bytes[idx] == b'-' {
            idx += 1;
            true
        } else if bytes[idx] == b'+' {
            idx += 1;
            false
        } else {
            false
        };
        let start = idx;
        let mut acc: u64 = 0;
        while idx < bytes.len() && bytes[idx].is_ascii_digit() {
            acc = acc
                .wrapping_mul(10)
                .wrapping_add((bytes[idx] - b'0') as u64);
            idx += 1;
        }
        if idx == start {
            return None;
        }
        Some(if neg {
            acc.wrapping_neg() as i64
        } else {
            acc as i64
        })
    }

    if let Some(v) = scan_i64(s) {
        return v;
    }
    let trimmed = s.trim_start();
    if let Some(rest) = trimmed.strip_prefix('(') {
        if let Some(v) = scan_i64(rest) {
            return v;
        }
    }
    0
}

/// Parses a decimal unsigned 64-bit integer matching `swscanf("%I64u")` with
/// fallback `swscanf("(%I64u)")` (returning `0` on mismatch).
fn parse_mf_u64(s: &str) -> u64 {
    fn scan_u64(t: &str) -> Option<u64> {
        let bytes = t.trim_start().as_bytes();
        if bytes.is_empty() {
            return None;
        }
        let mut idx = 0usize;
        let neg = if bytes[idx] == b'-' {
            idx += 1;
            true
        } else if bytes[idx] == b'+' {
            idx += 1;
            false
        } else {
            false
        };
        let start = idx;
        let mut acc: u64 = 0;
        while idx < bytes.len() && bytes[idx].is_ascii_digit() {
            acc = acc
                .wrapping_mul(10)
                .wrapping_add((bytes[idx] - b'0') as u64);
            idx += 1;
        }
        if idx == start {
            return None;
        }
        Some(if neg { acc.wrapping_neg() } else { acc })
    }

    if let Some(v) = scan_u64(s) {
        return v;
    }
    let trimmed = s.trim_start();
    if let Some(rest) = trimmed.strip_prefix('(') {
        if let Some(v) = scan_u64(rest) {
            return v;
        }
    }
    0
}

/// Parses a leading floating-point token matching `swscanf("%lf")` / `"%f"`,
/// returning `0.0` on non-numeric input.
fn parse_mf_f64(s: &str) -> f64 {
    let bytes = s.trim_start().as_bytes();
    if bytes.is_empty() {
        return 0.0;
    }
    let mut i = 0usize;
    if bytes[i] == b'+' || bytes[i] == b'-' {
        i += 1;
    }
    let mut saw_digit = false;
    while i < bytes.len() && bytes[i].is_ascii_digit() {
        saw_digit = true;
        i += 1;
    }
    if i < bytes.len() && bytes[i] == b'.' {
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_digit() {
            saw_digit = true;
            i += 1;
        }
    }
    if !saw_digit {
        return 0.0;
    }
    let end_base = i;
    if i < bytes.len() && (bytes[i] == b'e' || bytes[i] == b'E') {
        let mut j = i + 1;
        if j < bytes.len() && (bytes[j] == b'+' || bytes[j] == b'-') {
            j += 1;
        }
        let exp_start = j;
        while j < bytes.len() && bytes[j].is_ascii_digit() {
            j += 1;
        }
        if j > exp_start {
            i = j;
        } else {
            i = end_base;
        }
    }
    std::str::from_utf8(&bytes[..i])
        .ok()
        .and_then(|tok| tok.parse::<f64>().ok())
        .unwrap_or(0.0)
}

/// Retail `mfcore.dll` (forwarded from `mf.dll`):
/// `HRESULT WINAPI ConvertPropVariant(PROPVARIANT *pvar, VARTYPE vt)`.
pub unsafe extern "win64" fn ConvertPropVariant(pvar: *mut u8, vt: u16) -> HRESULT {
    if !writable_bytes(pvar, PROPVARIANT_SIZE) {
        return E_POINTER;
    }
    if (vt & VT_TYPEMASK) != vt {
        return MF_E_PROPERTY_VECTOR_NOT_ALLOWED;
    }

    let mut pv = [0u8; PROPVARIANT_SIZE];
    if read_guest_io_bytes(pvar, &mut pv).is_err() {
        return E_POINTER;
    }
    let cur_vt = u16::from_le_bytes([pv[0], pv[1]]);
    if (cur_vt & VT_VECTOR) != 0 {
        return MF_E_PROPERTY_VECTOR_NOT_ALLOWED;
    }
    if let Err(hr) = validate_owned_scalar(&pv, pvar) {
        return hr;
    }
    if (cur_vt & VT_TYPEMASK) == vt {
        return S_OK;
    }
    if matches!(cur_vt, VT_UNKNOWN | VT_DISPATCH) || matches!(vt, VT_UNKNOWN | VT_DISPATCH | VT_VARIANT) {
        return MF_E_PROPERTY_TYPE_NOT_ALLOWED;
    }

    // Retail calls VariantChangeType(pvar, pvar, VARIANT_NOVALUEPROP, vt) first.
    if VariantChangeType(pvar, pvar, VARIANT_NOVALUEPROP, vt) >= 0 {
        return S_OK;
    }

    // Re-read in case VariantChangeType touched nothing and dispatch MF fallbacks.
    if read_guest_io_bytes(pvar, &mut pv).is_err() {
        return E_POINTER;
    }
    let cur_vt = u16::from_le_bytes([pv[0], pv[1]]);
    let raw_u64 = u64::from_le_bytes(pv[8..16].try_into().unwrap());

    if is_signed_int_vt(vt) || is_unsigned_int_vt(vt) {
        let want_signed = is_signed_int_vt(vt);
        if is_integer_vt(cur_vt) {
            let mut out = [0u8; PROPVARIANT_SIZE];
            out[0..2].copy_from_slice(&vt.to_le_bytes());
            out[8..16].copy_from_slice(&raw_u64.to_le_bytes());
            return if write_guest_io_bytes(pvar, &out).is_ok() {
                S_OK
            } else {
                E_POINTER
            };
        }
        if cur_vt == VT_FILETIME {
            if (want_signed && vt == VT_I8) || (!want_signed && vt == VT_UI8) {
                let mut out = [0u8; PROPVARIANT_SIZE];
                out[0..2].copy_from_slice(&vt.to_le_bytes());
                out[8..16].copy_from_slice(&raw_u64.to_le_bytes());
                return if write_guest_io_bytes(pvar, &out).is_ok() {
                    S_OK
                } else {
                    E_POINTER
                };
            }
            return MF_E_PROPERTY_TYPE_NOT_ALLOWED;
        }
        if cur_vt == VT_BSTR || cur_vt == VT_LPWSTR {
            let s_ptr = raw_u64 as usize as *const u16;
            let units = match read_guest_wide_units(s_ptr) {
                Ok(u) => u,
                Err(hr) => return hr,
            };
            if units.is_empty() {
                let hr = PropVariantClear(pvar);
                return if hr < 0 { hr } else { S_OK };
            }
            let text = String::from_utf16_lossy(&units);
            let parsed_u64 = if want_signed {
                parse_mf_i64(&text) as u64
            } else {
                parse_mf_u64(&text)
            };
            let hr = PropVariantClear(pvar);
            if hr < 0 {
                return hr;
            }
            let mut out = [0u8; PROPVARIANT_SIZE];
            out[0..2].copy_from_slice(&vt.to_le_bytes());
            out[8..16].copy_from_slice(&parsed_u64.to_le_bytes());
            return if write_guest_io_bytes(pvar, &out).is_ok() {
                S_OK
            } else {
                E_POINTER
            };
        }
        return MF_E_PROPERTY_TYPE_NOT_ALLOWED;
    }

    match vt {
        VT_R4 => {
            if cur_vt != VT_BSTR && cur_vt != VT_LPWSTR {
                return MF_E_PROPERTY_TYPE_NOT_ALLOWED;
            }
            let s_ptr = raw_u64 as usize as *const u16;
            let units = match read_guest_wide_units(s_ptr) {
                Ok(u) => u,
                Err(hr) => return hr,
            };
            let val = parse_mf_f64(&String::from_utf16_lossy(&units)) as f32;
            let hr = PropVariantClear(pvar);
            if hr < 0 {
                return hr;
            }
            let mut out = [0u8; PROPVARIANT_SIZE];
            out[0..2].copy_from_slice(&VT_R4.to_le_bytes());
            out[8..12].copy_from_slice(&val.to_bits().to_le_bytes());
            if write_guest_io_bytes(pvar, &out).is_ok() {
                S_OK
            } else {
                E_POINTER
            }
        }
        VT_R8 => {
            if cur_vt != VT_BSTR && cur_vt != VT_LPWSTR {
                return MF_E_PROPERTY_TYPE_NOT_ALLOWED;
            }
            let s_ptr = raw_u64 as usize as *const u16;
            let units = match read_guest_wide_units(s_ptr) {
                Ok(u) => u,
                Err(hr) => return hr,
            };
            let val = parse_mf_f64(&String::from_utf16_lossy(&units));
            let hr = PropVariantClear(pvar);
            if hr < 0 {
                return hr;
            }
            let mut out = [0u8; PROPVARIANT_SIZE];
            out[0..2].copy_from_slice(&VT_R8.to_le_bytes());
            out[8..16].copy_from_slice(&val.to_bits().to_le_bytes());
            if write_guest_io_bytes(pvar, &out).is_ok() {
                S_OK
            } else {
                E_POINTER
            }
        }
        VT_BOOL => {
            if cur_vt != VT_BSTR && cur_vt != VT_LPWSTR {
                return MF_E_PROPERTY_TYPE_NOT_ALLOWED;
            }
            let s_ptr = raw_u64 as usize as *const u16;
            let units = match read_guest_wide_units(s_ptr) {
                Ok(u) => u,
                Err(hr) => return hr,
            };
            let lower = String::from_utf16_lossy(&units).to_ascii_lowercase();
            let bval = match lower.as_str() {
                "0" | "off" | "no" | "n" | "false" | "f" => VARIANT_FALSE,
                "1" | "on" | "yes" | "y" | "true" | "t" => VARIANT_TRUE,
                _ => return E_INVALIDARG,
            };
            let hr = PropVariantClear(pvar);
            if hr < 0 {
                return hr;
            }
            let mut out = [0u8; PROPVARIANT_SIZE];
            out[0..2].copy_from_slice(&VT_BOOL.to_le_bytes());
            out[8..10].copy_from_slice(&bval.to_le_bytes());
            if write_guest_io_bytes(pvar, &out).is_ok() {
                S_OK
            } else {
                E_POINTER
            }
        }
        VT_LPWSTR => {
            let units: Vec<u16> = match cur_vt {
                VT_BSTR => {
                    let s_ptr = raw_u64 as usize as *const u16;
                    match read_guest_wide_units(s_ptr) {
                        Ok(u) => u,
                        Err(hr) => return hr,
                    }
                }
                VT_BLOB => {
                    let cb = u32::from_le_bytes(pv[8..12].try_into().unwrap()) as usize;
                    let blob_ptr = usize::from_le_bytes(pv[16..24].try_into().unwrap()) as *const u8;
                    if cb < 2 || cb > MAX_PROPVARIANT_BYTES || blob_ptr.is_null() {
                        return E_INVALIDARG;
                    }
                    if !readable(blob_ptr, cb) {
                        return E_POINTER;
                    }
                    let mut raw = vec![0u8; cb];
                    if read_guest_io_bytes(blob_ptr, &mut raw).is_err() {
                        return E_POINTER;
                    }
                    let max_chars = cb / 2;
                    let mut parsed = Vec::new();
                    let mut found_nul = false;
                    for i in 0..max_chars {
                        let ch = u16::from_le_bytes([raw[i * 2], raw[i * 2 + 1]]);
                        if ch == 0 {
                            found_nul = true;
                            break;
                        }
                        parsed.push(ch);
                    }
                    if !found_nul {
                        return E_INVALIDARG;
                    }
                    parsed
                }
                VT_I1 => {
                    let ch = (raw_u64 as i8 as i32 as u32) & 0xFF;
                    if ch == 0 { Vec::new() } else { vec![ch as u16] }
                }
                VT_UI1 => {
                    let ch = (raw_u64 as u8) as u16;
                    if ch == 0 { Vec::new() } else { vec![ch] }
                }
                VT_I2 => format!("{}", raw_u64 as i16).encode_utf16().collect(),
                VT_UI2 => format!("{}", raw_u64 as u16).encode_utf16().collect(),
                VT_I4 | VT_INT => format!("{}", raw_u64 as i32).encode_utf16().collect(),
                VT_UI4 | VT_UINT => format!("{}", raw_u64 as u32).encode_utf16().collect(),
                VT_I8 => format!("{}", raw_u64 as i64).encode_utf16().collect(),
                VT_UI8 => format!("{}", raw_u64).encode_utf16().collect(),
                _ => return MF_E_PROPERTY_TYPE_NOT_ALLOWED,
            };
            let copy = match alloc_cotask_wide(&units) {
                Ok(p) => p,
                Err(hr) => return hr,
            };
            let hr = PropVariantClear(pvar);
            if hr < 0 {
                CoTaskMemFree(copy.cast::<c_void>());
                return hr;
            }
            let mut out = [0u8; PROPVARIANT_SIZE];
            out[0..2].copy_from_slice(&VT_LPWSTR.to_le_bytes());
            out[8..16].copy_from_slice(&(copy as usize).to_le_bytes());
            if write_guest_io_bytes(pvar, &out).is_err() {
                CoTaskMemFree(copy.cast::<c_void>());
                return E_POINTER;
            }
            S_OK
        }
        VT_FILETIME => {
            if cur_vt != VT_I8 && cur_vt != VT_UI8 {
                return MF_E_PROPERTY_TYPE_NOT_ALLOWED;
            }
            let mut out = [0u8; PROPVARIANT_SIZE];
            out[0..2].copy_from_slice(&VT_FILETIME.to_le_bytes());
            out[8..16].copy_from_slice(&raw_u64.to_le_bytes());
            if write_guest_io_bytes(pvar, &out).is_ok() {
                S_OK
            } else {
                E_POINTER
            }
        }
        VT_BLOB => {
            if cur_vt != VT_LPWSTR {
                return MF_E_PROPERTY_TYPE_NOT_ALLOWED;
            }
            let s_ptr = raw_u64 as usize as *const u16;
            let units = match read_guest_wide_units(s_ptr) {
                Ok(u) => u,
                Err(hr) => return hr,
            };
            let byte_len = match units.len().checked_add(1).and_then(|n| n.checked_mul(2)) {
                Some(b) if b <= u32::MAX as usize => b,
                _ => return E_OUTOFMEMORY,
            };
            let blob = CoTaskMemAlloc(byte_len).cast::<u8>();
            if blob.is_null() {
                return E_OUTOFMEMORY;
            }
            for (idx, &ch) in units.iter().enumerate() {
                blob.add(idx * 2).cast::<u16>().write_unaligned(ch);
            }
            blob.add(units.len() * 2).cast::<u16>().write_unaligned(0);
            let hr = PropVariantClear(pvar);
            if hr < 0 {
                CoTaskMemFree(blob.cast::<c_void>());
                return hr;
            }
            let mut out = [0u8; PROPVARIANT_SIZE];
            out[0..2].copy_from_slice(&VT_BLOB.to_le_bytes());
            out[8..12].copy_from_slice(&(byte_len as u32).to_le_bytes());
            out[16..24].copy_from_slice(&(blob as usize).to_le_bytes());
            if write_guest_io_bytes(pvar, &out).is_err() {
                CoTaskMemFree(blob.cast::<c_void>());
                return E_POINTER;
            }
            S_OK
        }
        VT_CLSID => {
            if cur_vt != VT_BSTR && cur_vt != VT_LPWSTR {
                return MF_E_PROPERTY_TYPE_NOT_ALLOWED;
            }
            let s_ptr = raw_u64 as usize as *const u16;
            let units = match read_guest_wide_units(s_ptr) {
                Ok(u) => u,
                Err(hr) => return hr,
            };
            let mut nul_wide = units;
            nul_wide.push(0);
            let mut parsed_guid = [0u8; GUID_SIZE];
            let hr = CLSIDFromString(nul_wide.as_ptr(), parsed_guid.as_mut_ptr());
            if hr < 0 {
                return hr;
            }
            let copy = CoTaskMemAlloc(GUID_SIZE).cast::<u8>();
            if copy.is_null() {
                return E_OUTOFMEMORY;
            }
            std::ptr::copy_nonoverlapping(parsed_guid.as_ptr(), copy, GUID_SIZE);
            let hr = PropVariantClear(pvar);
            if hr < 0 {
                CoTaskMemFree(copy.cast::<c_void>());
                return hr;
            }
            let mut out = [0u8; PROPVARIANT_SIZE];
            out[0..2].copy_from_slice(&VT_CLSID.to_le_bytes());
            out[8..16].copy_from_slice(&(copy as usize).to_le_bytes());
            if write_guest_io_bytes(pvar, &out).is_err() {
                CoTaskMemFree(copy.cast::<c_void>());
                return E_POINTER;
            }
            S_OK
        }
        _ => MF_E_PROPERTY_TYPE_NOT_ALLOWED,
    }
}

// ============================================================================
// Unit Tests (must remain at the bottom of the file for build.rs scanning)
// ============================================================================

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_add_ref, com_release, qi_helper, register_vtable_once, ComObj};
    use crate::misc::mf::MFCreateSequencerSegmentOffset;
    use crate::misc::mfplat::CreatePropertyStore;
    use crate::types::{E_FAIL, E_NOINTERFACE};
    use std::sync::atomic::{AtomicI32, AtomicU32, Ordering};
    use std::sync::OnceLock;

    struct DummyUnk {
        addrefs: AtomicU32,
        releases: AtomicU32,
    }

    unsafe extern "win64" fn dummy_qi(
        this: *mut ComObj<DummyUnk>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[])
    }

    unsafe extern "win64" fn dummy_add_ref(this: *mut ComObj<DummyUnk>) -> u32 {
        ComObj::inner(this).addrefs.fetch_add(1, Ordering::SeqCst);
        com_add_ref(this)
    }

    unsafe extern "win64" fn dummy_release(this: *mut ComObj<DummyUnk>) -> u32 {
        ComObj::inner(this).releases.fetch_add(1, Ordering::SeqCst);
        com_release(this)
    }

    fn make_dummy_unk() -> *mut ComObj<DummyUnk> {
        static VTABLE: OnceLock<[usize; 3]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTABLE, || {
            [
                dummy_qi as *const () as usize,
                dummy_add_ref as *const () as usize,
                dummy_release as *const () as usize,
            ]
        });
        ComObj::new(
            vtbl,
            DummyUnk {
                addrefs: AtomicU32::new(0),
                releases: AtomicU32::new(0),
            },
        )
    }

    #[repr(C)]
    struct RetailSegObj {
        vtbl: *const usize,
        refs: AtomicU32,
        pad: u32,
        id: u32,
        pad2: u32,
        offset: i64,
    }

    unsafe extern "win64" fn seg_qi(
        this: *mut RetailSegObj,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if out.is_null() {
            return E_POINTER;
        }
        if !iid.is_null() && iid.read_unaligned() == CLSID_SEGMENT_OFFSET {
            (*this).refs.fetch_add(1, Ordering::SeqCst);
            out.write_unaligned(this.cast());
            S_OK
        } else {
            out.write_unaligned(null_mut());
            E_NOINTERFACE
        }
    }

    unsafe extern "win64" fn seg_add_ref(this: *mut RetailSegObj) -> u32 {
        (*this).refs.fetch_add(1, Ordering::SeqCst) + 1
    }

    unsafe extern "win64" fn seg_release(this: *mut RetailSegObj) -> u32 {
        let prev = (*this).refs.fetch_sub(1, Ordering::SeqCst);
        let next = prev.saturating_sub(1);
        if next == 0 {
            drop(Box::from_raw(this));
        }
        next
    }

    fn make_retail_seg(id: u32, offset: i64) -> *mut RetailSegObj {
        static VTABLE: OnceLock<[usize; 3]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTABLE, || {
            [
                seg_qi as *const () as usize,
                seg_add_ref as *const () as usize,
                seg_release as *const () as usize,
            ]
        });
        Box::into_raw(Box::new(RetailSegObj {
            vtbl,
            refs: AtomicU32::new(1),
            pad: 0,
            id,
            pad2: 0,
            offset,
        }))
    }

    struct FailingDestStore {
        fail_pid: u32,
        fail_hr: AtomicI32,
        accepted: AtomicU32,
    }

    unsafe extern "win64" fn fds_qi(
        this: *mut ComObj<FailingDestStore>,
        iid: *const Guid,
        out: *mut *mut c_void,
    ) -> HRESULT {
        qi_helper(this, iid, out, &[])
    }

    unsafe extern "win64" fn fds_get_count(
        _this: *mut ComObj<FailingDestStore>,
        out: *mut u32,
    ) -> HRESULT {
        if !out.is_null() {
            out.write_unaligned(0);
        }
        S_OK
    }

    unsafe extern "win64" fn fds_get_at(
        _this: *mut ComObj<FailingDestStore>,
        _idx: u32,
        _out: *mut u8,
    ) -> HRESULT {
        E_INVALIDARG
    }

    unsafe extern "win64" fn fds_get_value(
        _this: *mut ComObj<FailingDestStore>,
        _key: *const u8,
        _out: *mut u8,
    ) -> HRESULT {
        S_OK
    }

    unsafe extern "win64" fn fds_set_value(
        this: *mut ComObj<FailingDestStore>,
        key: *const u8,
        _pv: *const u8,
    ) -> HRESULT {
        let pid = key.add(16).cast::<u32>().read_unaligned();
        let inner = ComObj::inner(this);
        if pid == inner.fail_pid {
            return inner.fail_hr.load(Ordering::SeqCst);
        }
        inner.accepted.fetch_add(1, Ordering::SeqCst);
        S_OK
    }

    unsafe extern "win64" fn fds_commit(_this: *mut ComObj<FailingDestStore>) -> HRESULT {
        S_OK
    }

    fn make_failing_dest_store(fail_pid: u32, fail_hr: HRESULT) -> *mut ComObj<FailingDestStore> {
        static VTABLE: OnceLock<[usize; 8]> = OnceLock::new();
        let vtbl = register_vtable_once(&VTABLE, || {
            [
                fds_qi as *const () as usize,
                com_add_ref::<FailingDestStore> as *const () as usize,
                com_release::<FailingDestStore> as *const () as usize,
                fds_get_count as *const () as usize,
                fds_get_at as *const () as usize,
                fds_get_value as *const () as usize,
                fds_set_value as *const () as usize,
                fds_commit as *const () as usize,
            ]
        });
        ComObj::new(
            vtbl,
            FailingDestStore {
                fail_pid,
                fail_hr: AtomicI32::new(fail_hr),
                accepted: AtomicU32::new(0),
            },
        )
    }

    fn make_pkey(g: Guid, pid: u32) -> [u8; PROPERTYKEY_SIZE] {
        let mut out = [0u8; PROPERTYKEY_SIZE];
        unsafe {
            std::ptr::copy_nonoverlapping((&g as *const Guid).cast::<u8>(), out.as_mut_ptr(), 16);
        }
        out[16..20].copy_from_slice(&pid.to_le_bytes());
        out
    }

    unsafe fn make_lpwstr_pv(s: &str) -> [u8; PROPVARIANT_SIZE] {
        let units: Vec<u16> = s.encode_utf16().collect();
        let ptr = alloc_cotask_wide(&units).unwrap();
        let mut pv = [0u8; PROPVARIANT_SIZE];
        pv[0..2].copy_from_slice(&VT_LPWSTR.to_le_bytes());
        pv[8..16].copy_from_slice(&(ptr as usize).to_le_bytes());
        pv
    }

    unsafe fn make_bstr_pv(s: &str) -> [u8; PROPVARIANT_SIZE] {
        let units: Vec<u16> = s.encode_utf16().collect();
        let ptr = alloc_bstr_units(&units).unwrap();
        let mut pv = [0u8; PROPVARIANT_SIZE];
        pv[0..2].copy_from_slice(&VT_BSTR.to_le_bytes());
        pv[8..16].copy_from_slice(&(ptr as usize).to_le_bytes());
        pv
    }

    #[test]
    fn sequencer_segment_offset_roundtrip_and_errors() {
        unsafe {
            let mut id = 0xDEADu32;
            let mut off = 0x1234i64;
            assert_eq!(MFReadSequencerSegmentOffset(null(), &mut id, &mut off), E_POINTER);

            let mut bad_pv = [0u8; PROPVARIANT_SIZE];
            bad_pv[0..2].copy_from_slice(&VT_UI4.to_le_bytes());
            assert_eq!(
                MFReadSequencerSegmentOffset(bad_pv.as_ptr(), &mut id, &mut off),
                E_INVALIDARG
            );

            bad_pv.fill(0);
            bad_pv[0..2].copy_from_slice(&VT_UNKNOWN.to_le_bytes());
            assert_eq!(
                MFReadSequencerSegmentOffset(bad_pv.as_ptr(), &mut id, &mut off),
                E_INVALIDARG
            );

            // Unrelated IUnknown must fail with E_NOINTERFACE.
            let dummy = make_dummy_unk();
            bad_pv[8..16].copy_from_slice(&(dummy as usize).to_le_bytes());
            assert_eq!(
                MFReadSequencerSegmentOffset(bad_pv.as_ptr(), &mut id, &mut off),
                E_NOINTERFACE
            );
            assert_eq!(PropVariantClear(bad_pv.as_mut_ptr()), S_OK);

            // Native MFCreateSequencerSegmentOffset round-trip + optional outputs.
            let mut pv = [0u8; PROPVARIANT_SIZE];
            assert_eq!(MFCreateSequencerSegmentOffset(77, -123_456_789, pv.as_mut_ptr()), S_OK);
            assert_eq!(MFReadSequencerSegmentOffset(pv.as_ptr(), &mut id, &mut off), S_OK);
            assert_eq!(id, 77);
            assert_eq!(off, -123_456_789);

            let mut id_only = 0u32;
            assert_eq!(MFReadSequencerSegmentOffset(pv.as_ptr(), &mut id_only, null_mut()), S_OK);
            assert_eq!(id_only, 77);
            let mut off_only = 0i64;
            assert_eq!(MFReadSequencerSegmentOffset(pv.as_ptr(), null_mut(), &mut off_only), S_OK);
            assert_eq!(off_only, -123_456_789);
            assert_eq!(MFReadSequencerSegmentOffset(pv.as_ptr(), null_mut(), null_mut()), S_OK);
            assert_eq!(PropVariantClear(pv.as_mut_ptr()), S_OK);

            // Retail CLSID_SegmentOffset QI fallback path.
            let seg = make_retail_seg(512, 9_876_543);
            let mut qpv = [0u8; PROPVARIANT_SIZE];
            qpv[0..2].copy_from_slice(&VT_UNKNOWN.to_le_bytes());
            qpv[8..16].copy_from_slice(&(seg as usize).to_le_bytes());
            assert_eq!(MFReadSequencerSegmentOffset(qpv.as_ptr(), &mut id, &mut off), S_OK);
            assert_eq!(id, 512);
            assert_eq!(off, 9_876_543);
            assert_eq!(PropVariantClear(qpv.as_mut_ptr()), S_OK);
        }
    }

    #[test]
    fn copy_property_store_filtering_and_readonly_skip() {
        unsafe {
            let mut src: *mut c_void = null_mut();
            let mut dst_all: *mut c_void = null_mut();
            let mut dst_filt: *mut c_void = null_mut();
            assert_eq!(CreatePropertyStore(&mut src), S_OK);
            assert_eq!(CreatePropertyStore(&mut dst_all), S_OK);
            assert_eq!(CreatePropertyStore(&mut dst_filt), S_OK);

            let g_a = guid("11111111-2222-3333-4444-555555555555");
            let g_b = guid("aaaaaaaa-bbbb-cccc-dddd-eeeeeeeeeeee");
            let g_null = Guid::default();

            assert_eq!(CopyPropertyStore(&g_null, null_mut(), src), E_INVALIDARG);
            assert_eq!(CopyPropertyStore(&g_null, dst_all, null_mut()), E_INVALIDARG);
            assert_eq!(CopyPropertyStore(null(), dst_all, src), E_POINTER);

            let k1 = make_pkey(g_a, 1);
            let k2 = make_pkey(g_a, 2);
            let k3 = make_pkey(g_b, 3);

            let mut v1 = [0u8; PROPVARIANT_SIZE];
            v1[0..2].copy_from_slice(&VT_UI4.to_le_bytes());
            v1[8..12].copy_from_slice(&101u32.to_le_bytes());
            let mut v2 = make_lpwstr_pv("hello");
            let mut v3 = [0u8; PROPVARIANT_SIZE];
            v3[0..2].copy_from_slice(&VT_UI4.to_le_bytes());
            v3[8..12].copy_from_slice(&303u32.to_le_bytes());

            assert_eq!(invoke_com_slot2(src, 6, k1.as_ptr() as u64, v1.as_ptr() as u64).unwrap(), S_OK);
            assert_eq!(invoke_com_slot2(src, 6, k2.as_ptr() as u64, v2.as_ptr() as u64).unwrap(), S_OK);
            assert_eq!(invoke_com_slot2(src, 6, k3.as_ptr() as u64, v3.as_ptr() as u64).unwrap(), S_OK);
            assert_eq!(PropVariantClear(v2.as_mut_ptr()), S_OK);

            // GUID_NULL copies all three keys.
            assert_eq!(CopyPropertyStore(&g_null, dst_all, src), S_OK);
            let mut cnt = 0u32;
            assert_eq!(invoke_com_slot1(dst_all, 3, (&mut cnt as *mut u32) as u64).unwrap(), S_OK);
            assert_eq!(cnt, 3);

            // Specific FMTID copies only g_a keys (2 keys).
            assert_eq!(CopyPropertyStore(&g_a, dst_filt, src), S_OK);
            assert_eq!(invoke_com_slot1(dst_filt, 3, (&mut cnt as *mut u32) as u64).unwrap(), S_OK);
            assert_eq!(cnt, 2);

            let mut got = [0u8; PROPVARIANT_SIZE];
            assert_eq!(
                invoke_com_slot2(dst_filt, 5, k2.as_ptr() as u64, got.as_mut_ptr() as u64).unwrap(),
                S_OK
            );
            assert_eq!(u16::from_le_bytes([got[0], got[1]]), VT_LPWSTR);
            let got_ptr = usize::from_le_bytes(got[8..16].try_into().unwrap()) as *const u16;
            assert_eq!(String::from_utf16_lossy(&read_guest_wide_units(got_ptr).unwrap()), "hello");
            assert_eq!(PropVariantClear(got.as_mut_ptr()), S_OK);

            // MF_E_PROPERTY_READ_ONLY is ignored; other failures propagate.
            let ro_dest = make_failing_dest_store(2, MF_E_PROPERTY_READ_ONLY);
            assert_eq!(CopyPropertyStore(&g_null, ro_dest.cast(), src), S_OK);
            assert_eq!(ComObj::inner(ro_dest).accepted.load(Ordering::SeqCst), 2);
            com_release(ro_dest);

            let err_dest = make_failing_dest_store(2, E_FAIL);
            assert_eq!(CopyPropertyStore(&g_null, err_dest.cast(), src), E_FAIL);
            com_release(err_dest);

            let _ = invoke_com_slot0(src, 2);
            let _ = invoke_com_slot0(dst_all, 2);
            let _ = invoke_com_slot0(dst_filt, 2);
        }
    }

    #[test]
    fn extract_propvariant_scalars_bool_strings_com_and_errors() {
        unsafe {
            let mut cb = 0u32;
            let mut buf = [0u8; 64];
            assert_eq!(ExtractPropVariant(null(), buf.as_mut_ptr(), &mut cb), E_POINTER);

            let mut pv = [0u8; PROPVARIANT_SIZE];
            assert_eq!(ExtractPropVariant(pv.as_ptr(), buf.as_mut_ptr(), &mut cb), MF_E_PROPERTY_EMPTY);

            // VT_VECTOR rejected.
            pv[0..2].copy_from_slice(&(VT_VECTOR | VT_UI4).to_le_bytes());
            assert_eq!(
                ExtractPropVariant(pv.as_ptr(), buf.as_mut_ptr(), &mut cb),
                MF_E_PROPERTY_VECTOR_NOT_ALLOWED
            );

            // VT_DECIMAL rejected.
            pv.fill(0);
            pv[0..2].copy_from_slice(&VT_DECIMAL.to_le_bytes());
            assert_eq!(
                ExtractPropVariant(pv.as_ptr(), buf.as_mut_ptr(), &mut cb),
                MF_E_PROPERTY_TYPE_NOT_ALLOWED
            );

            // VT_UI4 size query + extract.
            pv.fill(0);
            pv[0..2].copy_from_slice(&VT_UI4.to_le_bytes());
            pv[8..12].copy_from_slice(&0x1234_5678u32.to_le_bytes());
            cb = 0;
            assert_eq!(ExtractPropVariant(pv.as_ptr(), null_mut(), &mut cb), MF_E_BUFFERTOOSMALL);
            assert_eq!(cb, 4);
            let mut out_u32 = 0u32;
            assert_eq!(ExtractPropVariant(pv.as_ptr(), (&mut out_u32 as *mut u32).cast(), &mut cb), S_OK);
            assert_eq!(out_u32, 0x1234_5678);
            assert_eq!(cb, 4);

            // VT_BOOL: 2-byte VARIANT_BOOL, 4-byte Win32 BOOL, and 8-byte E_UNEXPECTED.
            pv.fill(0);
            pv[0..2].copy_from_slice(&VT_BOOL.to_le_bytes());
            pv[8..10].copy_from_slice(&VARIANT_TRUE.to_le_bytes());
            cb = 2;
            let mut out_vb = 0u16;
            assert_eq!(ExtractPropVariant(pv.as_ptr(), (&mut out_vb as *mut u16).cast(), &mut cb), S_OK);
            assert_eq!(out_vb, VARIANT_TRUE);
            assert_eq!(cb, 2);

            cb = 4;
            let mut out_b = 0u32;
            assert_eq!(ExtractPropVariant(pv.as_ptr(), (&mut out_b as *mut u32).cast(), &mut cb), S_OK);
            assert_eq!(out_b, 1);
            assert_eq!(cb, 2);

            cb = 8;
            assert_eq!(ExtractPropVariant(pv.as_ptr(), buf.as_mut_ptr(), &mut cb), E_UNEXPECTED);

            // VT_LPWSTR extract.
            let mut spv = make_lpwstr_pv("wave73");
            cb = 0;
            assert_eq!(ExtractPropVariant(spv.as_ptr(), null_mut(), &mut cb), MF_E_BUFFERTOOSMALL);
            assert_eq!(cb, 14);
            assert_eq!(ExtractPropVariant(spv.as_ptr(), buf.as_mut_ptr(), &mut cb), S_OK);
            assert_eq!(cb, 14);
            assert_eq!(
                String::from_utf16_lossy(&read_guest_wide_units(buf.as_ptr().cast::<u16>()).unwrap()),
                "wave73"
            );
            assert_eq!(PropVariantClear(spv.as_mut_ptr()), S_OK);

            // VT_UNKNOWN calls AddRef on extracted interface pointer.
            let dummy = make_dummy_unk();
            let mut upv = [0u8; PROPVARIANT_SIZE];
            upv[0..2].copy_from_slice(&VT_UNKNOWN.to_le_bytes());
            upv[8..16].copy_from_slice(&(dummy as usize).to_le_bytes());
            let mut out_ptr: *mut c_void = null_mut();
            cb = 8;
            assert_eq!(
                ExtractPropVariant(upv.as_ptr(), (&mut out_ptr as *mut *mut c_void).cast(), &mut cb),
                S_OK
            );
            assert_eq!(out_ptr, dummy.cast());
            assert_eq!(ComObj::inner(dummy).addrefs.load(Ordering::SeqCst), 1);
            com_release(dummy);
            assert_eq!(PropVariantClear(upv.as_mut_ptr()), S_OK);
        }
    }

    #[test]
    fn append_propvariant_vectors_and_errors() {
        unsafe {
            let mut dst = [0u8; PROPVARIANT_SIZE];
            let mut s1 = [0u8; PROPVARIANT_SIZE];
            s1[0..2].copy_from_slice(&VT_UI4.to_le_bytes());
            s1[8..12].copy_from_slice(&10u32.to_le_bytes());
            let mut s2 = [0u8; PROPVARIANT_SIZE];
            s2[0..2].copy_from_slice(&VT_UI4.to_le_bytes());
            s2[8..12].copy_from_slice(&20u32.to_le_bytes());
            let mut s3 = [0u8; PROPVARIANT_SIZE];
            s3[0..2].copy_from_slice(&VT_I4.to_le_bytes());

            // Aliased pointers fail with E_POINTER.
            assert_eq!(AppendPropVariant(s1.as_mut_ptr(), s1.as_ptr()), E_POINTER);

            // Empty + scalar => scalar.
            assert_eq!(AppendPropVariant(dst.as_mut_ptr(), s1.as_ptr()), S_OK);
            assert_eq!(u16::from_le_bytes([dst[0], dst[1]]), VT_UI4);
            assert_eq!(u32::from_le_bytes(dst[8..12].try_into().unwrap()), 10);

            // Mismatched base type fails without modifying dst.
            assert_eq!(
                AppendPropVariant(dst.as_mut_ptr(), s3.as_ptr()),
                MF_E_PROPERTY_TYPE_NOT_SUPPORTED
            );

            // Scalar + scalar => 2-element VT_VECTOR | VT_UI4.
            assert_eq!(AppendPropVariant(dst.as_mut_ptr(), s2.as_ptr()), S_OK);
            assert_eq!(u16::from_le_bytes([dst[0], dst[1]]), VT_VECTOR | VT_UI4);
            assert_eq!(u32::from_le_bytes(dst[8..12].try_into().unwrap()), 2);
            let elems = usize::from_le_bytes(dst[16..24].try_into().unwrap()) as *const u32;
            assert_eq!(elems.add(0).read_unaligned(), 10);
            assert_eq!(elems.add(1).read_unaligned(), 20);

            // Vector + empty => S_OK no-op.
            let empty = [0u8; PROPVARIANT_SIZE];
            assert_eq!(AppendPropVariant(dst.as_mut_ptr(), empty.as_ptr()), S_OK);
            assert_eq!(u32::from_le_bytes(dst[8..12].try_into().unwrap()), 2);
            assert_eq!(PropVariantClear(dst.as_mut_ptr()), S_OK);

            // Strings (VT_LPWSTR) scalar + scalar => 2-element vector, cleaned cleanly.
            let mut wdst = make_lpwstr_pv("alpha");
            let mut wsrc = make_lpwstr_pv("beta");
            assert_eq!(AppendPropVariant(wdst.as_mut_ptr(), wsrc.as_ptr()), S_OK);
            assert_eq!(u16::from_le_bytes([wdst[0], wdst[1]]), VT_VECTOR | VT_LPWSTR);
            assert_eq!(u32::from_le_bytes(wdst[8..12].try_into().unwrap()), 2);
            let welems = usize::from_le_bytes(wdst[16..24].try_into().unwrap()) as *const *const u16;
            assert_eq!(
                String::from_utf16_lossy(&read_guest_wide_units(welems.add(0).read_unaligned()).unwrap()),
                "alpha"
            );
            assert_eq!(
                String::from_utf16_lossy(&read_guest_wide_units(welems.add(1).read_unaligned()).unwrap()),
                "beta"
            );
            assert_eq!(PropVariantClear(wdst.as_mut_ptr()), S_OK);
            assert_eq!(PropVariantClear(wsrc.as_mut_ptr()), S_OK);

            // VT_DECIMAL rejected.
            let mut dec = [0u8; PROPVARIANT_SIZE];
            dec[0..2].copy_from_slice(&VT_DECIMAL.to_le_bytes());
            assert_eq!(
                AppendPropVariant(dst.as_mut_ptr(), dec.as_ptr()),
                MF_E_PROPERTY_TYPE_NOT_ALLOWED
            );
        }
    }

    #[test]
    fn convert_propvariant_paths_and_errors() {
        unsafe {
            assert_eq!(ConvertPropVariant(null_mut(), VT_UI4), E_POINTER);

            // Non-scalar target rejected.
            let mut pv = [0u8; PROPVARIANT_SIZE];
            assert_eq!(
                ConvertPropVariant(pv.as_mut_ptr(), VT_VECTOR | VT_UI4),
                MF_E_PROPERTY_VECTOR_NOT_ALLOWED
            );

            // VT_LPWSTR bool parsing ("yes", "off", invalid).
            let mut b1 = make_lpwstr_pv("YeS");
            assert_eq!(ConvertPropVariant(b1.as_mut_ptr(), VT_BOOL), S_OK);
            assert_eq!(u16::from_le_bytes([b1[0], b1[1]]), VT_BOOL);
            assert_eq!(u16::from_le_bytes([b1[8], b1[9]]), VARIANT_TRUE);

            let mut b2 = make_lpwstr_pv("off");
            assert_eq!(ConvertPropVariant(b2.as_mut_ptr(), VT_BOOL), S_OK);
            assert_eq!(u16::from_le_bytes([b2[8], b2[9]]), VARIANT_FALSE);

            let mut b3 = make_lpwstr_pv("maybe");
            assert_eq!(ConvertPropVariant(b3.as_mut_ptr(), VT_BOOL), E_INVALIDARG);
            assert_eq!(u16::from_le_bytes([b3[0], b3[1]]), VT_LPWSTR);
            assert_eq!(PropVariantClear(b3.as_mut_ptr()), S_OK);

            // VT_LPWSTR -> parenthesized signed int, empty -> VT_EMPTY, float, CLSID, BLOB -> LPWSTR.
            let mut n1 = make_lpwstr_pv("(-42)");
            assert_eq!(ConvertPropVariant(n1.as_mut_ptr(), VT_I4), S_OK);
            assert_eq!(u16::from_le_bytes([n1[0], n1[1]]), VT_I4);
            assert_eq!(i32::from_le_bytes(n1[8..12].try_into().unwrap()), -42);

            let mut n_empty = make_lpwstr_pv("");
            assert_eq!(ConvertPropVariant(n_empty.as_mut_ptr(), VT_UI4), S_OK);
            assert_eq!(u16::from_le_bytes([n_empty[0], n_empty[1]]), VT_EMPTY);

            let mut f1 = make_lpwstr_pv("3.5");
            assert_eq!(ConvertPropVariant(f1.as_mut_ptr(), VT_R8), S_OK);
            assert_eq!(u16::from_le_bytes([f1[0], f1[1]]), VT_R8);
            assert!((f64::from_bits(u64::from_le_bytes(f1[8..16].try_into().unwrap())) - 3.5).abs() < 1e-12);

            let mut gpv = make_lpwstr_pv("{19c3bd54-00ec-4362-bdd3-04b57ab96d47}");
            assert_eq!(ConvertPropVariant(gpv.as_mut_ptr(), VT_CLSID), S_OK);
            assert_eq!(u16::from_le_bytes([gpv[0], gpv[1]]), VT_CLSID);
            let gptr = usize::from_le_bytes(gpv[8..16].try_into().unwrap()) as *const Guid;
            assert_eq!(gptr.read_unaligned(), CLSID_SEGMENT_OFFSET);
            assert_eq!(PropVariantClear(gpv.as_mut_ptr()), S_OK);

            // VT_I8 <-> VT_FILETIME.
            let mut ft = [0u8; PROPVARIANT_SIZE];
            ft[0..2].copy_from_slice(&VT_I8.to_le_bytes());
            ft[8..16].copy_from_slice(&0x01DB_0000_1234_5678u64.to_le_bytes());
            assert_eq!(ConvertPropVariant(ft.as_mut_ptr(), VT_FILETIME), S_OK);
            assert_eq!(u16::from_le_bytes([ft[0], ft[1]]), VT_FILETIME);
            assert_eq!(ConvertPropVariant(ft.as_mut_ptr(), VT_UI8), S_OK);
            assert_eq!(u16::from_le_bytes([ft[0], ft[1]]), VT_UI8);
            assert_eq!(u64::from_le_bytes(ft[8..16].try_into().unwrap()), 0x01DB_0000_1234_5678);

            // VT_UI4 -> VT_LPWSTR -> VT_BLOB -> VT_LPWSTR, and VT_BSTR -> VT_LPWSTR.
            let mut iv = [0u8; PROPVARIANT_SIZE];
            iv[0..2].copy_from_slice(&VT_UI4.to_le_bytes());
            iv[8..12].copy_from_slice(&4096u32.to_le_bytes());
            assert_eq!(ConvertPropVariant(iv.as_mut_ptr(), VT_LPWSTR), S_OK);
            assert_eq!(u16::from_le_bytes([iv[0], iv[1]]), VT_LPWSTR);
            assert_eq!(ConvertPropVariant(iv.as_mut_ptr(), VT_BLOB), S_OK);
            assert_eq!(u16::from_le_bytes([iv[0], iv[1]]), VT_BLOB);
            assert_eq!(u32::from_le_bytes(iv[8..12].try_into().unwrap()), 10);
            assert_eq!(ConvertPropVariant(iv.as_mut_ptr(), VT_LPWSTR), S_OK);
            let sptr = usize::from_le_bytes(iv[8..16].try_into().unwrap()) as *const u16;
            assert_eq!(String::from_utf16_lossy(&read_guest_wide_units(sptr).unwrap()), "4096");
            assert_eq!(PropVariantClear(iv.as_mut_ptr()), S_OK);

            let mut bv = make_bstr_pv("bstr-text");
            assert_eq!(ConvertPropVariant(bv.as_mut_ptr(), VT_LPWSTR), S_OK);
            assert_eq!(u16::from_le_bytes([bv[0], bv[1]]), VT_LPWSTR);
            let bptr = usize::from_le_bytes(bv[8..16].try_into().unwrap()) as *const u16;
            assert_eq!(String::from_utf16_lossy(&read_guest_wide_units(bptr).unwrap()), "bstr-text");
            assert_eq!(PropVariantClear(bv.as_mut_ptr()), S_OK);
        }
    }
}
