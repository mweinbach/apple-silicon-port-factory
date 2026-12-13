// PROPVARIANT and VARIANT conversion. Wine 12.0-rc2 dlls/propsys/propvar.c,
// Copyright 2008 James Hawkins for CodeWeavers, and Microsoft's propvarutil.h
// conversion tables for stream, FILETIME, vector and Automation types.
// SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::misc::oleaut32::{VariantClear, VariantCopy, VariantCopyInd};
use std::ptr::{copy_nonoverlapping, null_mut};

const VT_UNKNOWN: u16 = 13;
const VT_STREAM: u16 = 66;
const TYPE_E_TYPEMISMATCH: HRESULT = 0x8002_8ca0u32 as i32;

// Transfer the array to the output only after the last item is initialized
// and the access lock is released. A partially-filled SAFEARRAY of BSTRs or
// VARIANTs owns the elements already written, including on failure.
pub(super) unsafe fn initialize_array(
    array: *mut u8,
    vt: u16,
    out: *mut u8,
    fill: impl FnOnce(*mut u8) -> HRESULT,
) -> HRESULT {
    if array.is_null() {
        return E_OUTOFMEMORY;
    }
    let mut data = null_mut();
    let mut hr = SafeArrayAccessData(array, &mut data);
    if hr >= 0 {
        hr = fill(data.cast());
        let unlock = SafeArrayUnaccessData(array);
        if hr >= 0 {
            hr = unlock;
        }
    }
    if hr < 0 {
        let _ = SafeArrayDestroy(array);
    } else {
        out.add(8).cast::<*mut u8>().write_unaligned(array);
        pv_set_vt(out, VT_ARRAY | vt);
    }
    hr
}

unsafe fn vector(value: *const u8, out: *mut u8, depth: u32) -> HRESULT {
    let source = pv_vt(value) & VT_TYPEMASK;
    let count = value.add(8).cast::<u32>().read_unaligned();
    let data = value.add(16).cast::<*const u8>().read_unaligned();
    if count != 0 && data.is_null() {
        return E_INVALIDARG;
    }
    let (dest, stride) = match source {
        VT_LPSTR | VT_LPWSTR | VT_BSTR => (VT_BSTR, 8),
        VT_CLSID => (VT_BSTR, 16),
        VT_FILETIME => (VT_DATE, 8),
        VT_VARIANT => (VT_VARIANT, 24),
        VT_UI1 | VT_I1 => (source, 1),
        VT_I2 | VT_UI2 | VT_BOOL => (source, 2),
        VT_I4 | VT_UI4 | VT_R4 | 10 /* VT_ERROR */ => (source, 4),
        VT_I8 | VT_UI8 | VT_R8 | VT_DATE | 6 /* VT_CY */ => (source, 8),
        _ => return E_INVALIDARG,
    };
    let Some(bytes) = count.checked_mul(stride) else {
        return HRESULT_ARITHMETIC_OVERFLOW;
    };
    initialize_array(SafeArrayCreateVector(dest, 0, count), dest, out, |target| {
        if count == 0 {
            return S_OK;
        }
        if target.is_null() {
            return E_OUTOFMEMORY;
        }
        if dest != VT_VARIANT && dest != VT_BSTR && source != VT_FILETIME {
            // VT_BOOL here is already packed as a VARIANT_BOOL.
            copy_nonoverlapping(data, target, bytes as usize);
            return S_OK;
        }
        for i in 0..count as usize {
            let src = data.add(i * stride as usize);
            let hr = match source {
                VT_VARIANT => to_variant(src, target.add(i * 24), depth + 1),
                VT_FILETIME => {
                    let mut date = [0u8; 24];
                    let hr = InitVariantFromFileTime(src.cast(), date.as_mut_ptr());
                    if hr >= 0 {
                        copy_nonoverlapping(date.as_ptr().add(8), target.add(i * 8), 8);
                    }
                    hr
                }
                VT_BSTR => {
                    let s = src.cast::<LPCWSTR>().read_unaligned();
                    if s.is_null() {
                        continue;
                    }
                    let copy = SysAllocStringLen(s, SysStringLen(s));
                    if copy.is_null() {
                        return E_OUTOFMEMORY;
                    }
                    target.add(i * 8).cast::<LPWSTR>().write_unaligned(copy);
                    S_OK
                }
                _ => {
                    let mut borrowed = [0u8; 24];
                    let pv = borrowed.as_mut_ptr();
                    pv_set_vt(pv, source);
                    let p = if source == VT_CLSID {
                        src
                    } else {
                        src.cast::<*const u8>().read_unaligned()
                    };
                    pv.add(8).cast::<*const u8>().write_unaligned(p);
                    PropVariantToBSTR(pv, target.add(8 * i).cast())
                }
            };
            if hr < 0 {
                return hr;
            }
        }
        S_OK
    })
}

pub(super) unsafe fn to_variant(value: *const u8, out: *mut u8, depth: u32) -> HRESULT {
    if value.is_null() || out.is_null() || std::ptr::eq(value, out) {
        return E_INVALIDARG;
    }
    VariantInit(out);
    if depth > 16 {
        return E_INVALIDARG;
    }
    let vt = pv_vt(value);
    match vt {
        VT_LPSTR | VT_LPWSTR | VT_CLSID => {
            let hr = PropVariantToBSTR(value, out.add(8).cast());
            if hr >= 0 {
                pv_set_vt(out, VT_BSTR);
            }
            hr
        }
        VT_FILETIME => InitVariantFromFileTime(value.add(8).cast(), out),
        VT_STREAM | VT_BLOB => {
            let stream = if vt == VT_BLOB {
                let n = value.add(8).cast::<u32>().read_unaligned();
                let data = value.add(16).cast::<*const u8>().read_unaligned();
                if n != 0 && data.is_null() {
                    return E_INVALIDARG;
                }
                let ptr = crate::misc::shlwapi::SHCreateMemStream(data, n);
                if ptr.is_null() {
                    return E_OUTOFMEMORY;
                }
                ptr
            } else {
                let ptr = value.add(8).cast::<*mut c_void>().read_unaligned();
                if ptr.is_null() {
                    return E_INVALIDARG;
                }
                crate::com::com_call_add_ref(ptr);
                ptr
            };
            out.add(8).cast::<*mut c_void>().write_unaligned(stream);
            pv_set_vt(out, VT_UNKNOWN);
            S_OK
        }
        vt if vt & !VT_TYPEMASK == VT_VECTOR => vector(value, out, depth),
        vt if validate_variant_type(vt) == S_OK && vt != VT_VARIANT => VariantCopy(out, value),
        _ => E_INVALIDARG,
    }
}

pub(super) unsafe fn to_property(value: *const u8, out: *mut u8) -> HRESULT {
    if value.is_null() || out.is_null() || std::ptr::eq(value, out) {
        return E_INVALIDARG;
    }
    let vt = pv_vt(value);
    if vt == u16::MAX {
        return TYPE_E_TYPEMISMATCH;
    }
    if validate_variant_type(vt) < 0 || vt & VT_TYPEMASK == VT_CLSID {
        return DISP_E_BADVARTYPE;
    }
    pv_init(out);
    // propvarutil.h excludes these specific references. The remaining
    // borrowed values must be detached from their original storage.
    if vt & !VT_TYPEMASK == VT_BYREF && matches!(vt & VT_TYPEMASK, VT_DATE | VT_BSTR | VT_UNKNOWN)
        || vt & VT_TYPEMASK == VT_RECORD
        || vt == VT_VARIANT
    {
        return TYPE_E_TYPEMISMATCH;
    }
    let hr = VariantCopyInd(out, value);
    if hr >= 0 && pv_vt(out) & VT_TYPEMASK == VT_RECORD {
        let _ = VariantClear(out);
        return TYPE_E_TYPEMISMATCH;
    }
    hr
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_slot;

    #[test]
    fn embedded_nul_and_numeric_byref_detach_without_borrowing() {
        unsafe {
            let original = [0x41u16, 0, 0x43];
            let text = SysAllocStringLen(original.as_ptr(), 3);
            assert!(!text.is_null());
            let mut var = [VT_BSTR as u64, text as u64, 0];
            let mut odd = [0u8; 25];
            let pv = odd.as_mut_ptr().add(1);
            assert_eq!(VariantToPropVariant(var.as_ptr().cast(), pv), S_OK);
            let copied = pv.add(8).cast::<LPWSTR>().read_unaligned();
            assert_ne!(copied, text);
            assert_eq!(SysStringLen(copied), 3);
            assert_eq!(VariantClear(var.as_mut_ptr().cast()), S_OK);
            assert_eq!(PropVariantToVariant(pv, var.as_mut_ptr().cast()), S_OK);
            assert_eq!(PropVariantClear(pv), S_OK);
            assert_eq!(strings::read_wide_slice(var[1] as LPCWSTR, 3), original);
            assert_eq!(VariantClear(var.as_mut_ptr().cast()), S_OK);
            let mut n = 1234u32;
            var = [(VT_BYREF | VT_UI4) as u64, (&raw mut n) as u64, 0];
            assert_eq!(VariantToPropVariant(var.as_ptr().cast(), pv), S_OK);
            assert_eq!(pv_vt(pv), VT_UI4);
            assert_eq!(pv.add(8).cast::<u32>().read_unaligned(), n);
            var[0] = (VT_BYREF | VT_BSTR) as u64;
            assert_eq!(
                VariantToPropVariant(var.as_ptr().cast(), pv),
                TYPE_E_TYPEMISMATCH
            );
            assert_eq!(pv_vt(pv), VT_EMPTY);
            var[0] = VT_CLSID as u64;
            assert_eq!(
                VariantToPropVariant(var.as_ptr().cast(), pv),
                DISP_E_BADVARTYPE
            );
        }
    }

    #[test]
    fn converted_stream_and_safearray_survive_releasing_the_source() {
        unsafe {
            let mut bytes = [4, 5, 6u8];
            let blob = [VT_BLOB as u64, 3, bytes.as_ptr() as u64];
            let mut var = [0u64; 3];
            let v = var.as_mut_ptr().cast::<u8>();
            assert_eq!(PropVariantToVariant(blob.as_ptr().cast(), v), S_OK);
            bytes.fill(9);
            assert_eq!(var[0], VT_UNKNOWN as u64);
            let mut buf = [0u8; 3];
            let mut n = 0u32;
            assert_eq!(
                com_call_slot(
                    var[1] as *mut c_void,
                    3,
                    buf.as_mut_ptr() as u64,
                    3,
                    (&raw mut n) as u64
                ),
                S_OK
            );
            assert_eq!(n, 3);
            assert_eq!(buf, [4, 5, 6]);
            assert_eq!(VariantClear(v), S_OK);
            let mut prop = [0u8; 24];
            let p = prop.as_mut_ptr();
            assert_eq!(
                InitPropVariantFromBooleanVector([FALSE, TRUE].as_ptr(), 2, p),
                S_OK
            );
            assert_eq!(PropVariantToVariant(p, v), S_OK);
            assert_eq!(PropVariantClear(p), S_OK);
            assert_eq!(pv_vt(v), VT_ARRAY | VT_BOOL);
            assert_eq!(VariantToPropVariant(v, p), S_OK);
            assert_ne!(var[1], p.add(8).cast::<u64>().read_unaligned());
            assert_eq!(VariantClear(v), S_OK);
            let mut result = 11;
            assert_eq!(PropVariantGetBooleanElem(p, 0, &mut result), S_OK);
            assert_eq!(result, FALSE);
            assert_eq!(PropVariantGetBooleanElem(p, 1, &mut result), S_OK);
            assert_eq!(result, TRUE);
            assert_eq!(PropVariantClear(p), S_OK);
        }
    }
}
