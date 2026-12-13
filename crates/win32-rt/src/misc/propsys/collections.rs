// Win64 PROPVARIANT and VARIANT collection helpers. ABI and string element
// behavior from Wine 12.0-rc2 dlls/propsys/{propsys.spec,propvar.c,tests/propsys.c}
// (Copyright 2008 James Hawkins for CodeWeavers) and include/propidl.idl.
// The typed vector/array helpers implement the Windows propvarutil.h contracts.
// Wine tests copyright 2006 Paul Vriens, 2010 Andrew Nguyen, 2012 Vincent Povirk.
// SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::misc::oleaut32::{SafeArrayGetElemsize, SafeArrayGetVartype};
use std::ptr::{copy, copy_nonoverlapping, null_mut};

const TYPE_E_BUFFERTOOSMALL: HRESULT = 0x8002_8016u32 as i32;
const DISP_E_BADINDEX: HRESULT = 0x8002_000bu32 as i32;

#[derive(PartialEq, Eq, Clone, Copy)]
enum Form {
    Property,
    Automation,
}
use Form::{Automation, Property};

// A Win64 PROPVARIANT vector stores a count at +8 and a pointer at +16.
// An Automation array instead has a SAFEARRAY* at +8. Retain the array
// lock until the last value is copied, including on allocation failures.
struct Values {
    vt: u16,
    stride: usize,
    count: u32,
    data: *const u8,
    array: *mut u8,
}

impl Drop for Values {
    fn drop(&mut self) {
        if !self.array.is_null() {
            unsafe {
                let _ = SafeArrayUnaccessData(self.array);
            }
        }
    }
}

pub(super) fn width(vt: u16) -> Result<usize, HRESULT> {
    match vt {
        VT_I1 | VT_UI1 => Ok(1),
        VT_I2 | VT_UI2 | VT_BOOL => Ok(2),
        VT_I4 | VT_UI4 | VT_R4 => Ok(4),
        VT_I8 | VT_UI8 | VT_R8 | VT_DATE | VT_FILETIME | VT_LPSTR | VT_LPWSTR | VT_BSTR => Ok(8),
        VT_CLSID => Ok(16),
        VT_VARIANT => Ok(24),
        _ => Err(E_INVALIDARG),
    }
}

unsafe fn array_count(psa: *const u8) -> u32 {
    if psa.is_null() || SafeArrayGetDim(psa.cast()) != 1 {
        return 0;
    }
    // rgsabound[0].cElements, independent of the lower bound.
    psa.add(24).cast::<u32>().read_unaligned()
}

unsafe fn element_count(value: *const u8, form: Form) -> u32 {
    if value.is_null() {
        return 0;
    }
    let vt = pv_vt(value);
    if vt == VT_EMPTY || vt == VT_NULL {
        return 0;
    }
    match vt & !VT_TYPEMASK {
        VT_VECTOR if form == Property => value.add(8).cast::<u32>().read_unaligned(),
        VT_ARRAY => array_count(value.add(8).cast::<*const u8>().read_unaligned()),
        0 => 1,
        _ => 0,
    }
}

impl Values {
    unsafe fn read(
        value: *const u8,
        form: Form,
        expected: u16,
        scalar_allowed: bool,
    ) -> Result<Self, HRESULT> {
        if value.is_null() {
            return Err(E_INVALIDARG);
        }
        let vt = pv_vt(value);
        let base = vt & VT_TYPEMASK;
        if base != expected && !(expected == VT_LPWSTR && base == VT_BSTR) {
            return Err(E_INVALIDARG);
        }
        if form == Automation && matches!(base, VT_LPSTR | VT_LPWSTR | VT_CLSID | VT_FILETIME) {
            return Err(E_INVALIDARG);
        }
        let size = width(base)?;
        let mut values = Self {
            vt: base,
            stride: size,
            count: 1,
            data: value.add(8),
            array: null_mut(),
        };
        match vt & !VT_TYPEMASK {
            0 if scalar_allowed && base == VT_CLSID => {
                values.data = value.add(8).cast::<*const u8>().read_unaligned();
            }
            0 if scalar_allowed => {}
            VT_VECTOR if form == Property => {
                values.count = value.add(8).cast::<u32>().read_unaligned();
                values.data = value.add(16).cast::<*const u8>().read_unaligned();
            }
            VT_ARRAY if !matches!(base, VT_LPWSTR | VT_LPSTR | VT_FILETIME | VT_CLSID) => {
                let array = value.add(8).cast::<*mut u8>().read_unaligned();
                if array.is_null()
                    || SafeArrayGetDim(array.cast()) != 1
                    || SafeArrayGetElemsize(array) as usize != size
                {
                    return Err(E_INVALIDARG);
                }
                // Some externally created SAFEARRAYs lack FADF_HAVEVARTYPE.
                // Reject a conflicting descriptor when the type is available.
                let mut declared = 0u16;
                if SafeArrayGetVartype(array, &mut declared) == S_OK && declared != base {
                    return Err(E_INVALIDARG);
                }
                let mut ptr = null_mut();
                let hr = SafeArrayAccessData(array, &mut ptr);
                if hr < 0 {
                    return Err(hr);
                }
                values.array = array;
                values.data = ptr.cast();
                values.count = array_count(array);
            }
            _ => return Err(E_INVALIDARG),
        }
        if values.count != 0 && values.data.is_null() {
            return Err(E_INVALIDARG);
        }
        if values.count.checked_mul(size as u32).is_none() {
            return Err(HRESULT_ARITHMETIC_OVERFLOW);
        }
        Ok(values)
    }

    unsafe fn at(&self, index: u32) -> Result<*const u8, HRESULT> {
        if index >= self.count {
            return Err(E_INVALIDARG);
        }
        // Wine propvar.c and its native test check BSTR SAFEARRAY indices
        // against cElements first, then address them as absolute LONG indices.
        let index = if self.vt == VT_BSTR && !self.array.is_null() {
            let lower = self.array.add(28).cast::<i32>().read_unaligned();
            let offset = i64::from(index as i32) - i64::from(lower);
            if offset < 0 || offset >= i64::from(self.count) {
                return Err(DISP_E_BADINDEX);
            }
            offset as usize
        } else {
            index as usize
        };
        Ok(self.data.add(index * self.stride))
    }
}

// BOOL takes four bytes at the API boundary. VT_BOOL uses a two-byte
// VARIANT_BOOL, with VARIANT_TRUE represented as -1. Strings returned by
// GetStringElem and the ToString* vector APIs are task-allocator strings.
unsafe fn unpack(vt: u16, data: *const u8, count: u32, out: *mut u8) -> HRESULT {
    if count == 0 {
        return S_OK;
    }
    if out.is_null() {
        return E_INVALIDARG;
    }
    match vt {
        VT_BOOL => {
            for i in 0..count as usize {
                let flag = data.cast::<i16>().add(i).read_unaligned();
                out.cast::<BOOL>()
                    .add(i)
                    .write_unaligned(BOOL::from(flag != 0));
            }
        }
        VT_BSTR | VT_LPWSTR => {
            let slots = out.cast::<LPWSTR>();
            for i in 0..count as usize {
                let src = data.cast::<LPCWSTR>().add(i).read_unaligned();
                let text = alloc_cotask_wide_units(&strings::wide_vec_unaligned(src));
                if text.is_null() {
                    for j in 0..i {
                        let slot = slots.add(j);
                        CoTaskMemFree(slot.read_unaligned().cast());
                        slot.write_unaligned(null_mut());
                    }
                    return E_OUTOFMEMORY;
                }
                slots.add(i).write_unaligned(text);
            }
        }
        _ => {
            let Ok(size) = width(vt) else {
                return E_INVALIDARG;
            };
            copy(data, out, count as usize * size);
        }
    }
    S_OK
}

unsafe fn get<T>(value: *const u8, form: Form, vt: u16, index: u32, out: *mut T) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    if matches!(vt, VT_LPWSTR | VT_BSTR) {
        write_null_out(out.cast::<LPWSTR>());
    }
    let values = match Values::read(value, form, vt, true) {
        Ok(values) => values,
        Err(hr) => return hr,
    };
    let src = match values.at(index) {
        Ok(src) => src,
        Err(hr) => return hr,
    };
    unpack(values.vt, src, 1, out.cast())
}

unsafe fn extract<T>(
    value: *const u8,
    form: Form,
    vt: u16,
    out: *mut T,
    capacity: u32,
    count: *mut u32,
) -> HRESULT {
    if count.is_null() {
        return E_INVALIDARG;
    }
    count.write_unaligned(0);
    let values = match Values::read(value, form, vt, false) {
        Ok(values) => values,
        Err(hr) => return hr,
    };
    if values.count > capacity {
        return TYPE_E_BUFFERTOOSMALL;
    }
    let hr = unpack(values.vt, values.data, values.count, out.cast());
    if hr >= 0 {
        count.write_unaligned(values.count);
    }
    hr
}

unsafe fn extract_alloc<T>(
    value: *const u8,
    form: Form,
    vt: u16,
    out: *mut *mut T,
    count: *mut u32,
) -> HRESULT {
    write_null_out(out);
    if count.is_null() {
        return E_INVALIDARG;
    }
    count.write_unaligned(0);
    if out.is_null() {
        return E_INVALIDARG;
    }
    let values = match Values::read(value, form, vt, false) {
        Ok(values) => values,
        Err(hr) => return hr,
    };
    // Allocate the caller's representation, e.g. BOOL rather than VARIANT_BOOL.
    let Some(bytes) = values.count.checked_mul(std::mem::size_of::<T>() as u32) else {
        return HRESULT_ARITHMETIC_OVERFLOW;
    };
    let buffer = CoTaskMemAlloc(bytes.max(1) as usize);
    if buffer.is_null() {
        return E_OUTOFMEMORY;
    }
    let hr = unpack(values.vt, values.data, values.count, buffer.cast());
    if hr < 0 {
        CoTaskMemFree(buffer);
        return hr;
    }
    out.write_unaligned(buffer.cast());
    count.write_unaligned(values.count);
    S_OK
}

pub unsafe extern "win64" fn VariantToBuffer(
    value: *const u8,
    out: *mut c_void,
    bytes: u32,
) -> HRESULT {
    if bytes != 0 && out.is_null() {
        return E_INVALIDARG;
    }
    let values = match Values::read(value, Automation, VT_UI1, false) {
        Ok(values) => values,
        Err(hr) => return hr,
    };
    if bytes > values.count {
        return E_FAIL;
    }
    if bytes > 0 {
        copy(values.data, out.cast(), bytes as usize);
    }
    S_OK
}

pub unsafe extern "win64" fn VariantGetElementCount(value: *const u8) -> u32 {
    element_count(value, Automation)
}

pub unsafe extern "win64" fn PropVariantGetElementCount(value: *const u8) -> u32 {
    element_count(value, Property)
}

unsafe fn init_element(value: *const u8, form: Form, index: u32, out: *mut u8) -> HRESULT {
    if out.is_null() || std::ptr::eq(value, out) {
        return E_INVALIDARG;
    }
    pv_init(out);
    if value.is_null() {
        return E_INVALIDARG;
    }
    let vt = pv_vt(value) & VT_TYPEMASK;
    if pv_vt(value) == VT_VARIANT {
        return E_INVALIDARG;
    }
    let values = match Values::read(value, form, vt, true) {
        Ok(values) => values,
        Err(hr) => return hr,
    };
    let src = match values.at(index) {
        Ok(src) => src,
        Err(hr) => return hr,
    };
    match vt {
        VT_VARIANT if form == Automation => return crate::misc::oleaut32::VariantCopy(out, src),
        VT_VARIANT | VT_CLSID | VT_LPSTR => return scalar_copy(vt, src, out),
        VT_BSTR => {
            let text = src.cast::<LPCWSTR>().read_unaligned();
            let bstr = SysAllocStringLen(text, SysStringLen(text));
            if bstr.is_null() {
                return E_OUTOFMEMORY;
            }
            out.add(8).cast::<LPWSTR>().write_unaligned(bstr);
        }
        VT_LPWSTR => {
            let hr = unpack(vt, src, 1, out.add(8));
            if hr < 0 {
                return hr;
            }
        }
        _ => {
            let Ok(size) = width(vt) else {
                return E_INVALIDARG;
            };
            copy(src, out.add(8), size);
        }
    }
    pv_set_vt(out, vt);
    S_OK
}

pub unsafe extern "win64" fn InitPropVariantFromPropVariantVectorElem(
    value: *const u8,
    index: u32,
    out: *mut u8,
) -> HRESULT {
    init_element(value, Property, index, out)
}

pub unsafe extern "win64" fn InitVariantFromVariantArrayElem(
    value: *const u8,
    index: u32,
    out: *mut u8,
) -> HRESULT {
    init_element(value, Automation, index, out)
}

unsafe fn pack(vt: u16, src: *const u8, count: u32, data: *mut u8, bytes: usize) -> HRESULT {
    if count == 0 {
        return S_OK;
    }
    if data.is_null() {
        return E_OUTOFMEMORY;
    }
    if src.is_null() {
        // Numeric InitPropVariantFrom*Vector permits a NULL source.
        std::ptr::write_bytes(data, 0, bytes);
        return S_OK;
    }
    match vt {
        VT_BOOL => {
            for i in 0..count as usize {
                let flag = src.cast::<BOOL>().add(i).read_unaligned();
                data.cast::<i16>().add(i).write_unaligned(if flag == FALSE {
                    VARIANT_FALSE
                } else {
                    VARIANT_TRUE
                });
            }
        }
        VT_BSTR => {
            // The SAFEARRAY is zero-initialized. On failure SafeArrayDestroy
            // releases just the BSTRs that have already been constructed.
            for i in 0..count as usize {
                let text = src.cast::<LPCWSTR>().add(i).read_unaligned();
                let bstr = if text.is_null() {
                    SysAllocStringLen(text, 0)
                } else {
                    SysAllocString(text)
                };
                if bstr.is_null() {
                    return E_OUTOFMEMORY;
                }
                data.cast::<LPWSTR>().add(i).write_unaligned(bstr);
            }
        }
        VT_DATE => {
            for i in 0..count as usize {
                let mut date = [0u8; 24];
                let hr = InitVariantFromFileTime(src.cast::<FILETIME>().add(i), date.as_mut_ptr());
                if hr < 0 {
                    return hr;
                }
                copy_nonoverlapping(date.as_ptr().add(8), data.add(i * 8), 8);
            }
        }
        _ => copy_nonoverlapping(src, data, bytes),
    }
    S_OK
}

unsafe fn init_array(src: *const u8, count: u32, vt: u16, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    pv_init(out);
    if count != 0 && src.is_null() {
        return E_INVALIDARG;
    }
    let Ok(size) = width(vt) else {
        return E_INVALIDARG;
    };
    let Some(bytes) = count.checked_mul(size as u32) else {
        return HRESULT_ARITHMETIC_OVERFLOW;
    };
    conversion::initialize_array(SafeArrayCreateVector(vt, 0, count), vt, out, |data| {
        pack(vt, src, count, data, bytes as usize)
    })
}

unsafe fn init_vector(src: *const u8, count: u32, vt: u16, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    pv_init(out);
    let Ok(size) = width(vt) else {
        return E_INVALIDARG;
    };
    let Some(bytes) = count.checked_mul(size as u32) else {
        return HRESULT_ARITHMETIC_OVERFLOW;
    };
    let data = CoTaskMemAlloc(bytes.max(1) as usize).cast::<u8>();
    if data.is_null() {
        return E_OUTOFMEMORY;
    }
    // A DATE passed by InitPropVariantVectorFromPropVariant is already a
    // packed OLE Automation date. Only InitVariantFromFileTimeArray converts.
    let hr = if vt == VT_DATE {
        copy_nonoverlapping(src, data, bytes as usize);
        S_OK
    } else {
        pack(vt, src, count, data, bytes as usize)
    };
    if hr < 0 {
        CoTaskMemFree(data.cast());
        return hr;
    }
    out.add(8).cast::<u32>().write_unaligned(count);
    out.add(16).cast::<*mut u8>().write_unaligned(data);
    pv_set_vt(out, VT_VECTOR | vt);
    S_OK
}

pub unsafe extern "win64" fn InitPropVariantFromStringAsVector(
    src: LPCWSTR,
    out: *mut u8,
) -> HRESULT {
    if out.is_null() {
        return E_INVALIDARG;
    }
    pv_init(out);
    let mut units = strings::wide_vec_unaligned(src);
    if units.is_empty() {
        return S_OK;
    }
    // Keep UTF-16 code units intact, including any unpaired surrogates.
    // Split in the local copy so the caller's string can be read-only.
    units.push(0);
    let whitespace = |w: u16| char::from_u32(u32::from(w)).is_some_and(char::is_whitespace);
    let mut start = 0;
    let mut fields = Vec::new();
    for sep in 0..units.len() {
        if units[sep] != b';' as u16 && units[sep] != 0 {
            continue;
        }
        let mut end = sep;
        while start < end && whitespace(units[start]) {
            start += 1;
        }
        while start < end && whitespace(units[end - 1]) {
            end -= 1;
        }
        if start < end {
            units[end] = 0;
            fields.push(units.as_ptr().add(start));
        }
        start = sep + 1;
    }
    if fields.is_empty() {
        return S_OK;
    }
    let Ok(count) = u32::try_from(fields.len()) else {
        return HRESULT_ARITHMETIC_OVERFLOW;
    };
    InitPropVariantFromStringVector(fields.as_ptr(), count, out)
}

pub unsafe extern "win64" fn InitPropVariantVectorFromPropVariant(
    value: *const u8,
    out: *mut u8,
) -> HRESULT {
    if out.is_null() || std::ptr::eq(value, out) {
        return E_INVALIDARG;
    }
    pv_init(out);
    if value.is_null() {
        return E_INVALIDARG;
    }
    match pv_vt(value) {
        VT_LPWSTR | VT_BSTR => {
            InitPropVariantFromStringAsVector(value.add(8).cast::<LPCWSTR>().read_unaligned(), out)
        }
        VT_BOOL => {
            let flag = BOOL::from(value.add(8).cast::<i16>().read_unaligned() != 0);
            InitPropVariantFromBooleanVector(&flag, 1, out)
        }
        vt @ (VT_I2 | VT_UI2 | VT_I4 | VT_UI4 | VT_I8 | VT_UI8 | VT_R8 | VT_DATE | VT_FILETIME) => {
            init_vector(value.add(8), 1, vt, out)
        }
        _ => E_INVALIDARG,
    }
}

// PropVariantChangeType supports one-dimensional collections. Unlike an
// indexed user request, a bulk conversion walks the physical elements,
// regardless of the SAFEARRAY lower bound.
unsafe fn scalar_copy(vt: u16, item: *const u8, out: *mut u8) -> HRESULT {
    if vt == VT_VARIANT {
        let inner = pv_vt(item);
        if inner == VT_VARIANT || inner & (VT_BYREF | VT_ARRAY | VT_VECTOR | VT_RESERVED) != 0 {
            return DISP_E_TYPEMISMATCH;
        }
        return PropVariantCopy(out, item);
    }
    let mut borrowed = [0u8; 24];
    let scalar = borrowed.as_mut_ptr();
    pv_set_vt(scalar, vt);
    if vt == VT_CLSID {
        scalar.add(8).cast::<*const u8>().write_unaligned(item);
    } else {
        let Ok(n) = width(vt) else {
            return DISP_E_BADVARTYPE;
        };
        copy_nonoverlapping(item, scalar.add(8), n);
    }
    PropVariantCopy(out, scalar)
}

// The numeric PropVariantTo* helpers follow the PropVariantChangeType
// conversion table, including extraction from a one-element collection.
// Copy the physical element while the SAFEARRAY is locked. A VARIANT
// element cannot contain another collection here (see scalar_copy).
pub(super) unsafe fn single(value: *const u8) -> Result<OwnedPropVariant, HRESULT> {
    let base = pv_vt(value) & VT_TYPEMASK;
    let elements = Values::read(value, Property, base, false)?;
    if elements.count != 1 {
        return Err(coercion::TYPE_E_TYPEMISMATCH);
    }
    let mut scalar = OwnedPropVariant { raw: [0; 24] };
    let hr = scalar_copy(base, elements.data, scalar.raw.as_mut_ptr());
    if hr < 0 {
        return Err(hr);
    }
    Ok(scalar)
}

pub(super) unsafe fn change_type(src: *const u8, flags: i32, target: u16, out: *mut u8) -> HRESULT {
    let source = pv_vt(src);
    let source_base = source & VT_TYPEMASK;
    let result_base = target & VT_TYPEMASK;
    let target_form = target & !VT_TYPEMASK;
    if !matches!(target_form, 0 | VT_VECTOR | VT_ARRAY)
        || target_form == VT_ARRAY
            && matches!(result_base, VT_LPSTR | VT_LPWSTR | VT_CLSID | VT_FILETIME)
        || source & !VT_TYPEMASK == VT_ARRAY
            && matches!(source_base, VT_LPSTR | VT_LPWSTR | VT_CLSID | VT_FILETIME)
    {
        return DISP_E_BADVARTYPE;
    }
    if target_form == 0 {
        return match single(src) {
            Ok(current) => PropVariantChangeType(out, current.raw.as_ptr(), flags, target),
            Err(hr) => hr,
        };
    }
    let source_values = match source & !VT_TYPEMASK {
        0 => None,
        VT_ARRAY | VT_VECTOR => match Values::read(src, Property, source_base, false) {
            Ok(v) => Some(v),
            Err(hr) => return hr,
        },
        _ => return DISP_E_BADVARTYPE,
    };
    let count = source_values.as_ref().map_or(1, |v| v.count);
    let n = match width(result_base) {
        Ok(n) => n,
        Err(_) => return DISP_E_BADVARTYPE,
    };
    let Some(bytes) = count.checked_mul(n as u32) else {
        return HRESULT_ARITHMETIC_OVERFLOW;
    };
    let data = if bytes == 0 {
        null_mut()
    } else {
        CoTaskMemAlloc(bytes as usize).cast::<u8>()
    };
    if bytes != 0 && data.is_null() {
        return E_OUTOFMEMORY;
    }

    // During conversion the partial vector owns only completed elements.
    // Failure at element N releases 0..N, never uninitialized pointers.
    let mut pending = OwnedPropVariant { raw: [0; 24] };
    let descriptor = pending.raw.as_mut_ptr();
    pv_set_vt(descriptor, VT_VECTOR | result_base);
    descriptor.add(16).cast::<*mut u8>().write_unaligned(data);
    for index in 0..count as usize {
        let mut current = OwnedPropVariant { raw: [0; 24] };
        let scalar = if let Some(values) = &source_values {
            let item = values.data.add(index * values.stride);
            let hr = scalar_copy(source_base, item, current.raw.as_mut_ptr());
            if hr < 0 {
                return hr;
            }
            current.raw.as_ptr()
        } else {
            src
        };
        let slot = data.add(index * n);
        if result_base == VT_VARIANT {
            let hr = PropVariantCopy(slot, scalar);
            if hr < 0 {
                return hr;
            }
        } else {
            let mut tmp = OwnedPropVariant { raw: [0; 24] };
            let value = tmp.raw.as_mut_ptr();
            let hr = PropVariantChangeType(value, scalar, flags, result_base);
            if hr < 0 {
                return hr;
            }
            if result_base == VT_CLSID {
                let ptr = value.add(8).cast::<*const u8>().read_unaligned();
                if ptr.is_null() {
                    return E_INVALIDARG;
                }
                copy_nonoverlapping(ptr, slot, 16);
            } else {
                copy_nonoverlapping(value.add(8), slot, n);
                // String pointers now belong to the partial vector.
                pv_init(value);
            }
        }
        descriptor
            .add(8)
            .cast::<u32>()
            .write_unaligned(index as u32 + 1);
    }
    if target_form == VT_ARRAY {
        return conversion::to_variant(descriptor, out, 0);
    }
    copy_nonoverlapping(descriptor, out, 24);
    pv_init(descriptor);
    S_OK
}

// Compare typed elements rather than serialized little-endian bytes. In
// particular the string pointers and the underlying array addresses have
// no ordering significance. Keep array access locks alive until the end.
pub(super) unsafe fn compare(left: *const u8, right: *const u8, unit: i32, flags: i32) -> i32 {
    let base = pv_vt(left) & VT_TYPEMASK;
    let (Ok(a), Ok(b)) = (
        Values::read(left, Property, base, false),
        Values::read(right, Property, base, false),
    ) else {
        return -1;
    };
    for i in 0..a.count.min(b.count) as usize {
        let mut first = OwnedPropVariant { raw: [0; 24] };
        let mut second = OwnedPropVariant { raw: [0; 24] };
        if scalar_copy(a.vt, a.data.add(i * a.stride), first.raw.as_mut_ptr()) < 0
            || scalar_copy(b.vt, b.data.add(i * b.stride), second.raw.as_mut_ptr()) < 0
        {
            return -1;
        }
        let order = PropVariantCompareEx(first.raw.as_ptr(), second.raw.as_ptr(), unit, flags);
        if order != 0 {
            return order;
        }
    }
    ord_to_i32(a.count.cmp(&b.count))
}

// The signature matrix comes from the Win64 propvarutil.h declarations.
// Keep each element type paired with its VARTYPE for all three accessors.
macro_rules! accessors {
    ($form:ident, $ty:ty, $vt:ident, $get:ident, $to:ident, $alloc:ident) => {
        pub unsafe extern "win64" fn $get(value: *const u8, index: u32, out: *mut $ty) -> HRESULT {
            get(value, $form, $vt, index, out)
        }

        pub unsafe extern "win64" fn $to(
            value: *const u8,
            out: *mut $ty,
            capacity: u32,
            count: *mut u32,
        ) -> HRESULT {
            extract(value, $form, $vt, out, capacity, count)
        }

        pub unsafe extern "win64" fn $alloc(
            value: *const u8,
            out: *mut *mut $ty,
            count: *mut u32,
        ) -> HRESULT {
            extract_alloc(value, $form, $vt, out, count)
        }
    };
}

macro_rules! vector {
    ($ty:ty, $vt:ident, $init:ident, $get:ident, $to:ident, $alloc:ident) => {
        pub unsafe extern "win64" fn $init(src: *const $ty, count: u32, out: *mut u8) -> HRESULT {
            init_vector(src.cast(), count, $vt, out)
        }

        accessors!(Property, $ty, $vt, $get, $to, $alloc);
    };
}

macro_rules! array {
    ($ty:ty, $vt:ident, $init:ident, $get:ident, $to:ident, $alloc:ident) => {
        pub unsafe extern "win64" fn $init(src: *const $ty, count: u32, out: *mut u8) -> HRESULT {
            init_array(src.cast(), count, $vt, out)
        }

        accessors!(Automation, $ty, $vt, $get, $to, $alloc);
    };
}

vector!(
    BOOL,
    VT_BOOL,
    InitPropVariantFromBooleanVector,
    PropVariantGetBooleanElem,
    PropVariantToBooleanVector,
    PropVariantToBooleanVectorAlloc
);
vector!(
    f64,
    VT_R8,
    InitPropVariantFromDoubleVector,
    PropVariantGetDoubleElem,
    PropVariantToDoubleVector,
    PropVariantToDoubleVectorAlloc
);
vector!(
    FILETIME,
    VT_FILETIME,
    InitPropVariantFromFileTimeVector,
    PropVariantGetFileTimeElem,
    PropVariantToFileTimeVector,
    PropVariantToFileTimeVectorAlloc
);
vector!(
    i16,
    VT_I2,
    InitPropVariantFromInt16Vector,
    PropVariantGetInt16Elem,
    PropVariantToInt16Vector,
    PropVariantToInt16VectorAlloc
);
vector!(
    i32,
    VT_I4,
    InitPropVariantFromInt32Vector,
    PropVariantGetInt32Elem,
    PropVariantToInt32Vector,
    PropVariantToInt32VectorAlloc
);
vector!(
    i64,
    VT_I8,
    InitPropVariantFromInt64Vector,
    PropVariantGetInt64Elem,
    PropVariantToInt64Vector,
    PropVariantToInt64VectorAlloc
);
vector!(
    u16,
    VT_UI2,
    InitPropVariantFromUInt16Vector,
    PropVariantGetUInt16Elem,
    PropVariantToUInt16Vector,
    PropVariantToUInt16VectorAlloc
);
vector!(
    u32,
    VT_UI4,
    InitPropVariantFromUInt32Vector,
    PropVariantGetUInt32Elem,
    PropVariantToUInt32Vector,
    PropVariantToUInt32VectorAlloc
);
vector!(
    u64,
    VT_UI8,
    InitPropVariantFromUInt64Vector,
    PropVariantGetUInt64Elem,
    PropVariantToUInt64Vector,
    PropVariantToUInt64VectorAlloc
);
accessors!(
    Property,
    LPWSTR,
    VT_LPWSTR,
    PropVariantGetStringElem,
    PropVariantToStringVector,
    PropVariantToStringVectorAlloc
);

array!(
    BOOL,
    VT_BOOL,
    InitVariantFromBooleanArray,
    VariantGetBooleanElem,
    VariantToBooleanArray,
    VariantToBooleanArrayAlloc
);
array!(
    f64,
    VT_R8,
    InitVariantFromDoubleArray,
    VariantGetDoubleElem,
    VariantToDoubleArray,
    VariantToDoubleArrayAlloc
);
array!(
    i16,
    VT_I2,
    InitVariantFromInt16Array,
    VariantGetInt16Elem,
    VariantToInt16Array,
    VariantToInt16ArrayAlloc
);
array!(
    i32,
    VT_I4,
    InitVariantFromInt32Array,
    VariantGetInt32Elem,
    VariantToInt32Array,
    VariantToInt32ArrayAlloc
);
array!(
    i64,
    VT_I8,
    InitVariantFromInt64Array,
    VariantGetInt64Elem,
    VariantToInt64Array,
    VariantToInt64ArrayAlloc
);
array!(
    u16,
    VT_UI2,
    InitVariantFromUInt16Array,
    VariantGetUInt16Elem,
    VariantToUInt16Array,
    VariantToUInt16ArrayAlloc
);
array!(
    u32,
    VT_UI4,
    InitVariantFromUInt32Array,
    VariantGetUInt32Elem,
    VariantToUInt32Array,
    VariantToUInt32ArrayAlloc
);
array!(
    u64,
    VT_UI8,
    InitVariantFromUInt64Array,
    VariantGetUInt64Elem,
    VariantToUInt64Array,
    VariantToUInt64ArrayAlloc
);
accessors!(
    Automation,
    LPWSTR,
    VT_BSTR,
    VariantGetStringElem,
    VariantToStringArray,
    VariantToStringArrayAlloc
);

pub unsafe extern "win64" fn InitVariantFromStringArray(
    strings: *const LPCWSTR,
    count: u32,
    out: *mut u8,
) -> HRESULT {
    init_array(strings.cast(), count, VT_BSTR, out)
}

pub unsafe extern "win64" fn InitVariantFromFileTimeArray(
    times: *const FILETIME,
    count: u32,
    out: *mut u8,
) -> HRESULT {
    init_array(times.cast(), count, VT_DATE, out)
}

// PropVariantToStringAlloc joins vector values with a semicolon and space
// independent of the locale. The temporary borrows each element while the
// SAFEARRAY is locked, and must never be cleared as an owning PROPVARIANT.
pub(super) unsafe fn format_collection(value: *const u8, out: *mut LPWSTR) -> HRESULT {
    let base = pv_vt(value) & VT_TYPEMASK;
    let values = match Values::read(value, Property, base, false) {
        Ok(values) => values,
        Err(hr) => return hr,
    };
    let size = values.stride;
    let mut scalar = [0u8; 24];
    pv_set_vt(scalar.as_mut_ptr(), base);
    let mut units = Vec::new();
    for index in 0..values.count as usize {
        let item = values.data.add(index * size);
        let input = match base {
            VT_VARIANT => {
                if pv_vt(item) & !VT_TYPEMASK != 0 || pv_vt(item) == VT_VARIANT {
                    return DISP_E_TYPEMISMATCH;
                }
                item
            }
            VT_CLSID => {
                scalar
                    .as_mut_ptr()
                    .add(8)
                    .cast::<*const u8>()
                    .write_unaligned(item);
                scalar.as_ptr()
            }
            _ => {
                copy_nonoverlapping(item, scalar.as_mut_ptr().add(8), size);
                scalar.as_ptr()
            }
        };
        let mut text = null_mut();
        let hr = PropVariantToStringAlloc(input, &mut text);
        if hr < 0 {
            return hr;
        }
        if index != 0 {
            units.extend([b';' as u16, b' ' as u16]);
        }
        units.extend(strings::wide_vec_unaligned(text));
        CoTaskMemFree(text.cast());
    }
    let text = alloc_cotask_wide_units(&units);
    if text.is_null() {
        return E_OUTOFMEMORY;
    }
    out.write_unaligned(text);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::oleaut32::VariantClear;
    use std::ptr::null;

    #[test]
    fn numeric_extractors_require_a_single_nonrecursive_element() {
        unsafe {
            let mut storage = [0u8; 18];
            let input = storage.as_mut_ptr().add(1);
            input.cast::<f64>().write_unaligned(0.25);
            let mut vector = [(VT_VECTOR | VT_R8) as u64, 1, input as u64];
            let mut real = 0.;
            let mut flag = FALSE;
            assert_eq!(PropVariantToDouble(vector.as_ptr().cast(), &mut real), S_OK);
            assert_eq!(real, 0.25);
            assert_eq!(
                PropVariantToBoolean(vector.as_ptr().cast(), &mut flag),
                S_OK
            );
            assert_eq!(flag, TRUE);
            input.cast::<u64>().write_unaligned(u64::MAX);
            vector[0] = (VT_VECTOR | VT_UI8) as u64;
            let mut value = 0u64;
            assert_eq!(
                PropVariantToUInt64(vector.as_ptr().cast(), &mut value),
                S_OK
            );
            assert_eq!(value, u64::MAX);
            assert_eq!(
                PropVariantToUInt32WithDefault(vector.as_ptr().cast(), 21),
                21
            );
            for n in [0, 2] {
                vector[1] = n;
                assert_eq!(
                    PropVariantToUInt64(vector.as_ptr().cast(), &mut value),
                    coercion::TYPE_E_TYPEMISMATCH
                );
                assert_eq!(value, 0);
                assert!(PropVariantToDouble(vector.as_ptr().cast(), &mut real) < 0);
                assert_eq!(real, 0.);
                assert!(PropVariantToBoolean(vector.as_ptr().cast(), &mut flag) < 0);
                assert_eq!(flag, FALSE);
            }
            let inner = [(VT_VECTOR | VT_VARIANT) as u64, 1, 0];
            let outer = [(VT_VECTOR | VT_VARIANT) as u64, 1, inner.as_ptr() as u64];
            assert_eq!(
                PropVariantToUInt64(outer.as_ptr().cast(), &mut value),
                DISP_E_TYPEMISMATCH
            );
            assert_eq!(value, 0);
        }
    }

    #[test]
    fn automation_element_rejects_property_only_scalar_tags() {
        unsafe {
            for tag in [VT_LPSTR, VT_LPWSTR, VT_CLSID, VT_FILETIME] {
                let value = [tag as u64, 0, 0];
                let mut output = [0xffu8; 25];
                let p = output.as_mut_ptr().add(1);
                assert_eq!(
                    InitVariantFromVariantArrayElem(value.as_ptr().cast(), 0, p),
                    E_INVALIDARG
                );
                assert_eq!(pv_vt(p), VT_EMPTY);
            }
        }
    }

    #[test]
    fn heterogeneous_and_clsid_vectors_format_whole_elements() {
        unsafe {
            let wide = strings::to_wide_z("item");
            let items = [
                [VT_LPWSTR as u64, wide.as_ptr() as u64, 0],
                [VT_UI4 as u64, 7, 0],
            ];
            let mut pv = [(VT_VECTOR | VT_VARIANT) as u64, 2, items.as_ptr() as u64];
            let mut out = null_mut();
            assert_eq!(PropVariantToStringAlloc(pv.as_ptr().cast(), &mut out), S_OK);
            assert_eq!(strings::from_wide(out), "item; 7");
            CoTaskMemFree(out.cast());
            let ids = [Guid::default()];
            pv = [(VT_VECTOR | VT_CLSID) as u64, 1, ids.as_ptr() as u64];
            assert_eq!(PropVariantToStringAlloc(pv.as_ptr().cast(), &mut out), S_OK);
            assert_eq!(
                strings::from_wide(out),
                "{00000000-0000-0000-0000-000000000000}"
            );
            CoTaskMemFree(out.cast());
        }
    }

    #[test]
    fn vector_and_array_scalar_abis_and_ownership() {
        // Exercise each fixed-width family through its actual registered
        // signature, with unaligned inputs, outputs and variant storage.
        macro_rules! check {
            ($form:ident, $ty:ty, $vt:ident, $values:expr, $init:ident, $get:ident, $to:ident, $alloc:ident) => {{
                let init: unsafe extern "win64" fn(*const $ty, u32, *mut u8) -> HRESULT = $init;
                let get: unsafe extern "win64" fn(*const u8, u32, *mut $ty) -> HRESULT = $get;
                let to: unsafe extern "win64" fn(*const u8, *mut $ty, u32, *mut u32) -> HRESULT =
                    $to;
                let alloc: unsafe extern "win64" fn(*const u8, *mut *mut $ty, *mut u32) -> HRESULT =
                    $alloc;
                for (name, handler) in [
                    (stringify!($init), init as *const ()),
                    (stringify!($get), get as *const ()),
                    (stringify!($to), to as *const ()),
                    (stringify!($alloc), alloc as *const ()),
                ] {
                    assert_eq!(crate::lookup("propsys.dll", name), Some(handler), "{name}");
                }
                let expected: [$ty; 2] = $values;
                let mut src_bytes = [0u8; 17];
                let src = src_bytes.as_mut_ptr().add(1).cast::<$ty>();
                src.write_unaligned(expected[0]);
                src.add(1).write_unaligned(expected[1]);
                let mut pv = [0u8; 25];
                let v = pv.as_mut_ptr().add(1);
                let mut output = [0xa5u8; 17];
                let dst = output.as_mut_ptr().add(1).cast::<$ty>();
                let mut count_bytes = [0xffu8; 5];
                let count = count_bytes.as_mut_ptr().add(1).cast::<u32>();
                assert_eq!(init(src, 2, v), S_OK);
                src.write_unaligned(expected[1]);
                assert_eq!(
                    pv_vt(v),
                    $vt | if $form == Property {
                        VT_VECTOR
                    } else {
                        VT_ARRAY
                    }
                );
                assert_eq!(PropVariantGetElementCount(v), 2);
                assert_eq!(get(v, 2, dst), E_INVALIDARG);
                assert_eq!(to(v, dst, 1, count), TYPE_E_BUFFERTOOSMALL);
                assert_eq!(count.read_unaligned(), 0);
                assert!(output.iter().all(|v| *v == 0xa5));
                assert_eq!(get(v, 0, dst), S_OK);
                assert_eq!(dst.read_unaligned(), expected[0]);
                assert_eq!(to(v, dst, 2, count), S_OK);
                assert_eq!(count.read_unaligned(), 2);
                assert_eq!(dst.add(1).read_unaligned(), expected[1]);
                let mut allocated = null_mut();
                assert_eq!(alloc(v, &mut allocated, count), S_OK);
                assert_eq!(count.read_unaligned(), 2);
                assert!(!allocated.is_null());
                if $form == Automation {
                    assert_eq!(VariantGetElementCount(v), 2);
                    assert_eq!(VariantClear(v), S_OK);
                } else {
                    assert_eq!(PropVariantClear(v), S_OK);
                }
                assert_eq!(allocated.read_unaligned(), expected[0]);
                assert_eq!(allocated.add(1).read_unaligned(), expected[1]);
                CoTaskMemFree(allocated.cast());
            }};
        }
        unsafe {
            check!(
                Property,
                BOOL,
                VT_BOOL,
                [TRUE, FALSE],
                InitPropVariantFromBooleanVector,
                PropVariantGetBooleanElem,
                PropVariantToBooleanVector,
                PropVariantToBooleanVectorAlloc
            );
            check!(
                Property,
                i16,
                VT_I2,
                [-17, 22],
                InitPropVariantFromInt16Vector,
                PropVariantGetInt16Elem,
                PropVariantToInt16Vector,
                PropVariantToInt16VectorAlloc
            );
            check!(
                Property,
                i32,
                VT_I4,
                [-300, i32::MAX],
                InitPropVariantFromInt32Vector,
                PropVariantGetInt32Elem,
                PropVariantToInt32Vector,
                PropVariantToInt32VectorAlloc
            );
            check!(
                Property,
                i64,
                VT_I8,
                [i64::MIN, i64::MAX],
                InitPropVariantFromInt64Vector,
                PropVariantGetInt64Elem,
                PropVariantToInt64Vector,
                PropVariantToInt64VectorAlloc
            );
            check!(
                Property,
                u16,
                VT_UI2,
                [1, u16::MAX],
                InitPropVariantFromUInt16Vector,
                PropVariantGetUInt16Elem,
                PropVariantToUInt16Vector,
                PropVariantToUInt16VectorAlloc
            );
            check!(
                Property,
                u32,
                VT_UI4,
                [11, u32::MAX],
                InitPropVariantFromUInt32Vector,
                PropVariantGetUInt32Elem,
                PropVariantToUInt32Vector,
                PropVariantToUInt32VectorAlloc
            );
            check!(
                Property,
                u64,
                VT_UI8,
                [u64::MAX, 33],
                InitPropVariantFromUInt64Vector,
                PropVariantGetUInt64Elem,
                PropVariantToUInt64Vector,
                PropVariantToUInt64VectorAlloc
            );
            check!(
                Property,
                f64,
                VT_R8,
                [-0.25, 1.5],
                InitPropVariantFromDoubleVector,
                PropVariantGetDoubleElem,
                PropVariantToDoubleVector,
                PropVariantToDoubleVectorAlloc
            );
            check!(
                Automation,
                BOOL,
                VT_BOOL,
                [TRUE, FALSE],
                InitVariantFromBooleanArray,
                VariantGetBooleanElem,
                VariantToBooleanArray,
                VariantToBooleanArrayAlloc
            );
            check!(
                Automation,
                i16,
                VT_I2,
                [-17, 22],
                InitVariantFromInt16Array,
                VariantGetInt16Elem,
                VariantToInt16Array,
                VariantToInt16ArrayAlloc
            );
            check!(
                Automation,
                i32,
                VT_I4,
                [-300, i32::MAX],
                InitVariantFromInt32Array,
                VariantGetInt32Elem,
                VariantToInt32Array,
                VariantToInt32ArrayAlloc
            );
            check!(
                Automation,
                i64,
                VT_I8,
                [i64::MIN, i64::MAX],
                InitVariantFromInt64Array,
                VariantGetInt64Elem,
                VariantToInt64Array,
                VariantToInt64ArrayAlloc
            );
            check!(
                Automation,
                u16,
                VT_UI2,
                [1, u16::MAX],
                InitVariantFromUInt16Array,
                VariantGetUInt16Elem,
                VariantToUInt16Array,
                VariantToUInt16ArrayAlloc
            );
            check!(
                Automation,
                u32,
                VT_UI4,
                [11, u32::MAX],
                InitVariantFromUInt32Array,
                VariantGetUInt32Elem,
                VariantToUInt32Array,
                VariantToUInt32ArrayAlloc
            );
            check!(
                Automation,
                u64,
                VT_UI8,
                [u64::MAX, 33],
                InitVariantFromUInt64Array,
                VariantGetUInt64Elem,
                VariantToUInt64Array,
                VariantToUInt64ArrayAlloc
            );
            check!(
                Automation,
                f64,
                VT_R8,
                [-0.25, 1.5],
                InitVariantFromDoubleArray,
                VariantGetDoubleElem,
                VariantToDoubleArray,
                VariantToDoubleArrayAlloc
            );
        }
    }

    #[test]
    fn array_buffer_locks_type_validation_and_nonzero_bounds() {
        unsafe {
            let mut value = [0u8; 24];
            let v = value.as_mut_ptr();
            let bytes = [0x81u8, 0x22, 0x13, 0x04];
            let mut out = [0xa5u8; 5];
            assert_eq!(InitVariantFromBuffer(bytes.as_ptr().cast(), 4, v), S_OK);
            let array = v.add(8).cast::<*mut u8>().read_unaligned();
            assert_eq!(VariantToBuffer(v, out.as_mut_ptr().cast(), 5), E_FAIL);
            assert_eq!(out, [0xa5u8; 5]);
            assert_eq!(VariantToBuffer(v, out.as_mut_ptr().cast(), 3), S_OK);
            assert_eq!(out, [0x81, 0x22, 0x13, 0xa5, 0xa5]);
            assert_eq!(PropVariantToBuffer(v, out.as_mut_ptr().cast(), 4), S_OK);
            assert_eq!(&out[..4], &bytes);
            let mut count = 99;
            let mut words = [0u32; 4];
            // Reject a container whose declared element width differs from its SAFEARRAY.
            pv_set_vt(v, VT_ARRAY | VT_UI4);
            assert_eq!(
                VariantToUInt32Array(v, words.as_mut_ptr(), 4, &mut count),
                E_INVALIDARG
            );
            assert_eq!(count, 0);
            pv_set_vt(v, VT_ARRAY | VT_UI1);
            assert_eq!(array.add(8).cast::<u32>().read_unaligned(), 0);
            assert_eq!(VariantClear(v), S_OK);

            let input = [11u32, 0xffff_ff02];
            assert_eq!(InitVariantFromUInt32Array(input.as_ptr(), 2, v), S_OK);
            assert_eq!(
                PropVariantToUInt32Vector(v, words.as_mut_ptr(), 4, &mut count),
                S_OK
            );
            assert_eq!(&words[..count as usize], &input);
            let mut elem = [0u8; 24];
            assert_eq!(
                InitVariantFromVariantArrayElem(v, 1, elem.as_mut_ptr()),
                S_OK
            );
            assert_eq!(pv_vt(elem.as_ptr()), VT_UI4);
            assert_eq!(VariantToUInt32WithDefault(elem.as_ptr(), 0), input[1]);
            assert_eq!(VariantClear(v), S_OK);

            // Wine tests/propsys.c uses a lower bound of one: the raw bound
            // check is performed before the absolute SAFEARRAY lookup.
            let t1 = strings::to_wide_z("first");
            let t2 = strings::to_wide_z("second");
            let strings = [t1.as_ptr(), t2.as_ptr()];
            assert_eq!(InitVariantFromStringArray(strings.as_ptr(), 2, v), S_OK);
            let array = v.add(8).cast::<*mut u8>().read_unaligned();
            array.add(28).cast::<i32>().write_unaligned(1);
            let mut text = null_mut();
            assert_eq!(PropVariantGetStringElem(v, 0, &mut text), DISP_E_BADINDEX);
            assert!(text.is_null());
            assert_eq!(PropVariantGetStringElem(v, 1, &mut text), S_OK);
            assert_eq!(strings::from_wide(text), "first");
            CoTaskMemFree(text.cast());
            assert_eq!(PropVariantGetStringElem(v, 2, &mut text), E_INVALIDARG);
            assert!(text.is_null());
            assert_eq!(array.add(8).cast::<u32>().read_unaligned(), 0);
            assert_eq!(VariantClear(v), S_OK);
        }
    }

    #[test]
    fn string_collection_copies_survive_source_release() {
        unsafe {
            let source = strings::to_wide_z("  a ; ; b\t;  ;第三 ;");
            let mut a = [0u8; 24];
            let mut b = [0u8; 24];
            let mut c = [0u8; 24];
            let scalar = a.as_mut_ptr();
            let vector = b.as_mut_ptr();
            let array = c.as_mut_ptr();
            assert_eq!(InitPropVariantFromString(source.as_ptr(), scalar), S_OK);
            assert_eq!(InitPropVariantVectorFromPropVariant(scalar, vector), S_OK);
            assert_eq!(PropVariantClear(scalar), S_OK);
            assert_eq!(PropVariantGetElementCount(vector), 3);
            let mut n = 0;
            let mut out = null_mut::<LPWSTR>();
            assert_eq!(
                PropVariantToStringVectorAlloc(vector, &mut out, &mut n),
                S_OK
            );
            assert_eq!(n, 3);
            assert_eq!(
                InitPropVariantFromPropVariantVectorElem(vector, 1, scalar),
                S_OK
            );
            assert_eq!(PropVariantClear(vector), S_OK);
            assert_eq!(
                strings::from_wide(scalar.add(8).cast::<LPCWSTR>().read_unaligned()),
                "b"
            );
            assert_eq!(PropVariantClear(scalar), S_OK);
            for (i, expected) in ["a", "b", "第三"].iter().enumerate() {
                assert_eq!(&strings::from_wide(out.add(i).read_unaligned()), expected);
            }
            assert_eq!(InitVariantFromStringArray(out.cast(), n, array), S_OK);
            for i in 0..3 {
                CoTaskMemFree(out.add(i).read_unaligned().cast());
            }
            CoTaskMemFree(out.cast());
            let mut buffer = [null_mut::<u16>(); 3];
            assert_eq!(
                VariantToStringArray(array, buffer.as_mut_ptr(), 3, &mut n),
                S_OK
            );
            assert_eq!(n, 3);
            assert_eq!(InitVariantFromVariantArrayElem(array, 2, scalar), S_OK);
            assert_eq!(VariantClear(array), S_OK);
            assert_eq!(pv_vt(scalar), VT_BSTR);
            assert_eq!(
                strings::from_wide(VariantToStringWithDefault(scalar, null())),
                "第三"
            );
            assert_eq!(VariantClear(scalar), S_OK);
            assert_eq!(strings::from_wide(buffer[2]), "第三");
            for ptr in buffer {
                CoTaskMemFree(ptr.cast());
            }
            assert_eq!(InitPropVariantFromStringAsVector(null(), vector), S_OK);
            assert_eq!(pv_vt(vector), VT_EMPTY);
            assert_eq!(
                PropVariantToStringVectorAlloc(vector, &mut out, &mut n),
                E_INVALIDARG
            );
            assert!(out.is_null());
            assert_eq!(n, 0);
        }
    }

    #[test]
    fn overflow_checks_cover_pointer_slots_and_unpacked_boolean_width() {
        unsafe {
            let mut storage = [0xffu8; 26];
            let out = storage.as_mut_ptr().add(1);
            let first = [0u16];
            let slots = [first.as_ptr()];
            assert_eq!(
                InitPropVariantFromStringVector(slots.as_ptr(), u32::MAX, out),
                HRESULT_ARITHMETIC_OVERFLOW
            );
            assert_eq!(pv_vt(out), VT_EMPTY);
            assert_eq!((storage[0], storage[25]), (255, 255));
            assert_eq!(InitPropVariantFromStringVector(null(), 0, out), S_OK);
            assert_eq!(pv_vt(out), VT_VECTOR | VT_LPWSTR);
            assert!(!out.add(16).cast::<*mut u8>().read_unaligned().is_null());
            assert_eq!(PropVariantClear(out), S_OK);
            let vector = [
                (VT_VECTOR | VT_BOOL) as u64,
                0x4000_0000,
                first.as_ptr() as u64,
            ];
            let mut ptr = std::ptr::dangling_mut::<BOOL>();
            let mut n = u32::MAX;
            assert_eq!(
                PropVariantToBooleanVectorAlloc(vector.as_ptr().cast(), &mut ptr, &mut n),
                HRESULT_ARITHMETIC_OVERFLOW
            );
            assert!(ptr.is_null());
            assert_eq!(n, 0);
        }
    }

    #[test]
    fn zero_sources_boolean_width_and_filetime_date_conversion() {
        unsafe {
            let mut value = [0u8; 24];
            let v = value.as_mut_ptr();
            assert_eq!(
                InitPropVariantFromUInt64Vector(null(), u32::MAX, v),
                HRESULT_ARITHMETIC_OVERFLOW
            );
            assert_eq!(pv_vt(v), VT_EMPTY);
            assert_eq!(InitPropVariantFromBooleanVector(null(), 3, v), S_OK);
            let mut b = TRUE;
            assert_eq!(PropVariantGetBooleanElem(v, 2, &mut b), S_OK);
            assert_eq!(b, FALSE);
            assert_eq!(PropVariantClear(v), S_OK);
            assert_eq!(
                InitPropVariantFromBooleanVector([5, -7, 0].as_ptr(), 3, v),
                S_OK
            );
            let packed = v.add(16).cast::<*const i16>().read_unaligned();
            assert_eq!(packed.read_unaligned(), -1);
            assert_eq!(packed.add(1).read_unaligned(), -1);
            assert_eq!(packed.add(2).read_unaligned(), 0);
            assert_eq!(PropVariantClear(v), S_OK);

            let ft = FILETIME::from_u64(116_444_736_000_000_000); // Unix epoch.
            let times = [ft, FILETIME::from_u64(ft.to_u64() + 864_000_000_000)];
            let mut n = 0;
            let mut out = FILETIME::default();
            assert_eq!(
                InitPropVariantFromFileTimeVector(times.as_ptr(), 2, v),
                S_OK
            );
            assert_eq!(PropVariantGetFileTimeElem(v, 1, &mut out), S_OK);
            assert_eq!(out.to_u64(), times[1].to_u64());
            let mut allocated = null_mut::<FILETIME>();
            assert_eq!(
                PropVariantToFileTimeVectorAlloc(v, &mut allocated, &mut n),
                S_OK
            );
            assert_eq!(n, 2);
            assert_eq!(allocated.read_unaligned().to_u64(), ft.to_u64());
            CoTaskMemFree(allocated.cast());
            assert_eq!(PropVariantClear(v), S_OK);
            assert_eq!(InitVariantFromFileTimeArray(times.as_ptr(), 2, v), S_OK);
            assert_eq!(pv_vt(v), VT_ARRAY | VT_DATE);
            let mut elem = [0u8; 24];
            assert_eq!(
                InitVariantFromVariantArrayElem(v, 1, elem.as_mut_ptr()),
                S_OK
            );
            assert_eq!(pv_vt(elem.as_ptr()), VT_DATE);
            assert_eq!(elem.as_ptr().add(8).cast::<f64>().read_unaligned(), 25570.0);
            assert_eq!(VariantClear(v), S_OK);
            let invalid = [ft, FILETIME::from_u64(u64::MAX)];
            assert_eq!(
                InitVariantFromFileTimeArray(invalid.as_ptr(), 2, v),
                E_INVALIDARG
            );
            assert_eq!(pv_vt(v), VT_EMPTY);
            assert_eq!(InitVariantFromFileTimeArray(null(), 1, v), E_INVALIDARG);
        }
    }
}
