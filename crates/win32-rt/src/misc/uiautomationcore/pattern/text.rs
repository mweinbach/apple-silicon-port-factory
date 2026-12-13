//! ITextProvider and ITextRangeProvider slot order from Wine 12.0-rc2
//! include/uiautomationcore.idl, Copyright 2012 Jacek Caban for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//! Array element types follow Microsoft's WPF UiaCoreApi.cs imports. Text
//! selections are VARIANT vectors, children are IUnknown vectors and
//! bounding rectangles are sequences of four doubles.

use super::*;
use crate::misc::oleaut32::{SafeArrayCreateVector, SafeArrayDestroy, SafeArrayGetVartype};

const TEXT: i32 = 10014;
const VT_R8: u16 = 5;
const VT_VARIANT: u16 = 12;

unsafe fn range_result(object: &Object, slot: usize, args: &[u64]) -> Hr<HANDLE> {
    let raw = with_output(object, slot, args, null_mut::<c_void>())?;
    let Some(value) = take_interface(raw)? else {
        return Ok(null_mut());
    };
    object.available()?;
    publish(Object::new(TEXT_RANGE, value, Some(&object.root)))
}

unsafe fn range_method(
    handle: HANDLE,
    kind: i32,
    slot: usize,
    args: &[u64],
    out: *mut HANDLE,
) -> HRESULT {
    if output(out).is_err() {
        return E_INVALIDARG;
    }
    store(
        out,
        get(handle, kind).and_then(|object| range_result(&object, slot, args)),
    )
}

// Inspect only a transferred, unlocked OLEAUT32 vector whose descriptor
// and element storage are both owned by the runtime. Arrays from other
// allocators require a marshaler. Never walk their cells as COM pointers.
unsafe fn adapt_vector(array: *mut u8, requested: u16) -> Hr<*mut u8> {
    if array.is_null() {
        return Ok(null_mut());
    }
    let descriptor = array.wrapping_sub(16);
    if crate::heap::size(descriptor.cast()) != Some(48)
        || check(descriptor, 48, true).is_err()
        || array.cast::<u16>().read_unaligned() != 1
        || array.add(8).cast::<u32>().read_unaligned() != 0
    {
        return Err(E_INVALIDARG);
    }
    let mut vt = 0;
    success(SafeArrayGetVartype(array, &mut vt))?;
    let size = array.add(4).cast::<u32>().read_unaligned() as usize;
    let data = array.add(16).cast::<*mut u8>().read_unaligned();
    let count = array.add(24).cast::<u32>().read_unaligned();
    let lower = array.add(28).cast::<i32>().read_unaligned();
    let flags = array.add(2).cast::<u16>().read_unaligned();
    let bytes = size.checked_mul(count as usize).ok_or(E_INVALIDARG)?;
    if bytes == 0 && !data.is_null()
        || bytes != 0
            && (crate::heap::size(data.cast()) != Some(bytes) || check(data, bytes, true).is_err())
    {
        return Err(E_INVALIDARG);
    }
    // Check the cleanup flags before allowing SafeArrayDestroy to inspect
    // the contents. Ignore only FADF_CREATEVECTOR and FADF_FIXEDSIZE.
    match (vt, size, flags & !0x2010) {
        (VT_R8, 8, 0x80) => {
            if requested == VT_R8 && count % 4 == 0 {
                return Ok(array);
            }
            SafeArrayDestroy(array);
            return Err(E_INVALIDARG);
        }
        (VT_VARIANT, 24, 0x880) | (VT_UNKNOWN, 8, 0x240) => (),
        (_, _, 0x80) => {
            SafeArrayDestroy(array);
            return Err(E_INVALIDARG);
        }
        _ => return Err(E_INVALIDARG),
    }
    for i in 0..count as usize {
        let cell = data.add(i * size);
        if vt == VT_VARIANT && cell.cast::<u16>().read_unaligned() != VT_UNKNOWN {
            return Err(E_INVALIDARG);
        }
        let entry = cell.add(usize::from(vt == VT_VARIANT) * 8);
        let pointer = entry.cast::<*mut c_void>().read_unaligned();
        if !pointer.is_null() {
            validate_unknown(pointer)?;
        }
    }
    if vt == requested {
        return Ok(array);
    }
    if requested == VT_R8 {
        SafeArrayDestroy(array);
        return Err(E_INVALIDARG);
    }
    let result = SafeArrayCreateVector(requested, lower, count);
    if result.is_null() {
        SafeArrayDestroy(array);
        return Err(E_OUTOFMEMORY);
    }
    // Both vectors are private to this operation. Move ownership instead
    // of invoking AddRef on each element while partially converted.
    let destination = result.add(16).cast::<*mut u8>().read_unaligned();
    for i in 0..count as usize {
        let value = if vt == VT_VARIANT {
            data.add(i * 24 + 8).cast::<u64>().read_unaligned()
        } else {
            data.add(i * 8).cast::<u64>().read_unaligned()
        };
        if requested == VT_VARIANT {
            destination
                .add(i * 24)
                .cast::<Variant>()
                .write_unaligned(Variant {
                    vt: VT_UNKNOWN,
                    r1: 0,
                    r2: 0,
                    r3: 0,
                    val1: value,
                    val2: 0,
                });
        } else {
            destination.add(i * 8).cast::<u64>().write_unaligned(value);
        }
        data.add(i * size).write_bytes(0, size);
    }
    SafeArrayDestroy(array);
    Ok(result)
}

unsafe fn vector(handle: HANDLE, kind: i32, slot: usize, vt: u16, out: *mut *mut u8) -> HRESULT {
    if output(out).is_err() {
        return E_INVALIDARG;
    }
    let result = get(handle, kind).and_then(|object| {
        let array = with_output(&object, slot, &[], null_mut())?;
        adapt_vector(array, vt)
    });
    store(out, result)
}

pub unsafe extern "win64" fn TextPattern_GetSelection(
    handle: HANDLE,
    out: *mut *mut u8,
) -> HRESULT {
    vector(handle, TEXT, 3, VT_VARIANT, out)
}

pub unsafe extern "win64" fn TextPattern_GetVisibleRanges(
    handle: HANDLE,
    out: *mut *mut u8,
) -> HRESULT {
    vector(handle, TEXT, 4, VT_VARIANT, out)
}

pub unsafe extern "win64" fn TextPattern_RangeFromChild(
    handle: HANDLE,
    child: HANDLE,
    out: *mut HANDLE,
) -> HRESULT {
    if output(out).is_err() {
        return E_INVALIDARG;
    }
    let result = (|| {
        let object = get(handle, TEXT)?;
        let provider = snapshot(child)?.provider.ok_or(E_INVALIDARG)?;
        range_result(&object, 5, &[provider.0 as u64])
    })();
    store(out, result)
}

// UIA's two-double UiaPoint is passed indirectly on Win64.
#[repr(align(16))]
struct Point([f64; 2]);

pub unsafe extern "win64" fn TextPattern_RangeFromPoint(
    handle: HANDLE,
    point: *const [f64; 2],
    out: *mut HANDLE,
) -> HRESULT {
    if output(out).is_err() {
        return E_INVALIDARG;
    }
    let Ok(value) = read(point) else {
        return E_INVALIDARG;
    };
    let copy = Point(value);
    range_method(handle, TEXT, 6, &[copy.0.as_ptr() as u64], out)
}

pub unsafe extern "win64" fn TextPattern_get_DocumentRange(
    handle: HANDLE,
    out: *mut HANDLE,
) -> HRESULT {
    range_method(handle, TEXT, 7, &[], out)
}

pub unsafe extern "win64" fn TextPattern_get_SupportedTextSelection(
    handle: HANDLE,
    out: *mut i32,
) -> HRESULT {
    scalar(handle, TEXT, 8, &[], out)
}

pub unsafe extern "win64" fn TextRange_Clone(handle: HANDLE, out: *mut HANDLE) -> HRESULT {
    range_method(handle, TEXT_RANGE, 3, &[], out)
}

pub unsafe extern "win64" fn TextRange_Compare(
    handle: HANDLE,
    range: HANDLE,
    out: *mut BOOL,
) -> HRESULT {
    if output(out).is_err() {
        return E_INVALIDARG;
    }
    let result = (|| {
        let object = get(handle, TEXT_RANGE)?;
        let other = get(range, TEXT_RANGE)?;
        with_output(&object, 4, &[other.target.0 as u64], FALSE)
    })();
    store(out, result)
}

fn valid_endpoint(endpoint: i32) -> bool {
    matches!(endpoint, 0 | 1)
}

fn valid_unit(unit: i32) -> bool {
    (0..=6).contains(&unit)
}

pub unsafe extern "win64" fn TextRange_CompareEndpoints(
    handle: HANDLE,
    endpoint: i32,
    range: HANDLE,
    other_endpoint: i32,
    out: *mut i32,
) -> HRESULT {
    if output(out).is_err() || !valid_endpoint(endpoint) || !valid_endpoint(other_endpoint) {
        return E_INVALIDARG;
    }
    let result = (|| {
        let object = get(handle, TEXT_RANGE)?;
        let other = get(range, TEXT_RANGE)?;
        with_output(
            &object,
            5,
            &[
                endpoint as u64,
                other.target.0 as u64,
                other_endpoint as u64,
            ],
            0,
        )
    })();
    store(out, result)
}

pub unsafe extern "win64" fn TextRange_ExpandToEnclosingUnit(handle: HANDLE, unit: i32) -> HRESULT {
    if !valid_unit(unit) {
        return E_INVALIDARG;
    }
    direct(handle, TEXT_RANGE, 6, &[unit as u64])
}

pub unsafe extern "win64" fn TextRange_FindAttribute(
    handle: HANDLE,
    attribute: i32,
    value: *const Variant,
    backward: BOOL,
    out: *mut HANDLE,
) -> HRESULT {
    if output(out).is_err() {
        return E_INVALIDARG;
    }
    let Ok(value) = read(value) else {
        return E_INVALIDARG;
    };
    let copy = ByValue(value);
    range_method(
        handle,
        TEXT_RANGE,
        7,
        &[
            attribute as u32 as u64,
            &copy.0 as *const _ as u64,
            backward as u32 as u64,
        ],
        out,
    )
}

pub unsafe extern "win64" fn TextRange_FindText(
    handle: HANDLE,
    text: *const u16,
    backward: BOOL,
    ignore_case: BOOL,
    out: *mut HANDLE,
) -> HRESULT {
    if output(out).is_err() || read(text).is_err() {
        return E_INVALIDARG;
    }
    range_method(
        handle,
        TEXT_RANGE,
        8,
        &[
            text as u64,
            backward as u32 as u64,
            ignore_case as u32 as u64,
        ],
        out,
    )
}

pub unsafe extern "win64" fn TextRange_GetAttributeValue(
    handle: HANDLE,
    attribute: i32,
    out: *mut Variant,
) -> HRESULT {
    if output(out).is_err() {
        return E_INVALIDARG;
    }
    let empty = Variant {
        vt: 0,
        r1: 0,
        r2: 0,
        r3: 0,
        val1: 0,
        val2: 0,
    };
    let result = get(handle, TEXT_RANGE)
        .and_then(|object| with_output(&object, 9, &[attribute as u32 as u64], empty));
    store(out, result)
}

pub unsafe extern "win64" fn TextRange_GetBoundingRectangles(
    handle: HANDLE,
    out: *mut *mut u8,
) -> HRESULT {
    vector(handle, TEXT_RANGE, 10, VT_R8, out)
}

pub unsafe extern "win64" fn TextRange_GetEnclosingElement(
    handle: HANDLE,
    out: *mut HANDLE,
) -> HRESULT {
    if output(out).is_err() {
        return E_INVALIDARG;
    }
    store(
        out,
        get(handle, TEXT_RANGE).and_then(|obj| node_result(&obj, 11, &[])),
    )
}

pub unsafe extern "win64" fn TextRange_GetText(
    handle: HANDLE,
    max_length: i32,
    out: *mut *mut u16,
) -> HRESULT {
    if max_length < -1 {
        let _ = output(out);
        return E_INVALIDARG;
    }
    scalar(handle, TEXT_RANGE, 12, &[max_length as u32 as u64], out)
}

pub unsafe extern "win64" fn TextRange_Move(
    handle: HANDLE,
    unit: i32,
    count: i32,
    out: *mut i32,
) -> HRESULT {
    if !valid_unit(unit) {
        let _ = output(out);
        return E_INVALIDARG;
    }
    scalar(
        handle,
        TEXT_RANGE,
        13,
        &[unit as u64, count as u32 as u64],
        out,
    )
}

pub unsafe extern "win64" fn TextRange_MoveEndpointByUnit(
    handle: HANDLE,
    endpoint: i32,
    unit: i32,
    count: i32,
    out: *mut i32,
) -> HRESULT {
    if !valid_unit(unit) || !valid_endpoint(endpoint) {
        let _ = output(out);
        return E_INVALIDARG;
    }
    scalar(
        handle,
        TEXT_RANGE,
        14,
        &[endpoint as u64, unit as u64, count as u32 as u64],
        out,
    )
}

pub unsafe extern "win64" fn TextRange_MoveEndpointByRange(
    handle: HANDLE,
    endpoint: i32,
    range: HANDLE,
    other_endpoint: i32,
) -> HRESULT {
    if !valid_endpoint(endpoint) || !valid_endpoint(other_endpoint) {
        return E_INVALIDARG;
    }
    let other = match get(range, TEXT_RANGE) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    direct(
        handle,
        TEXT_RANGE,
        15,
        &[
            endpoint as u64,
            other.target.0 as u64,
            other_endpoint as u64,
        ],
    )
}

pub unsafe extern "win64" fn TextRange_Select(handle: HANDLE) -> HRESULT {
    direct(handle, TEXT_RANGE, 16, &[])
}

pub unsafe extern "win64" fn TextRange_AddToSelection(handle: HANDLE) -> HRESULT {
    direct(handle, TEXT_RANGE, 17, &[])
}

pub unsafe extern "win64" fn TextRange_RemoveFromSelection(handle: HANDLE) -> HRESULT {
    direct(handle, TEXT_RANGE, 18, &[])
}

pub unsafe extern "win64" fn TextRange_ScrollIntoView(handle: HANDLE, align_top: BOOL) -> HRESULT {
    direct(handle, TEXT_RANGE, 19, &[align_top as u32 as u64])
}

pub unsafe extern "win64" fn TextRange_GetChildren(handle: HANDLE, out: *mut *mut u8) -> HRESULT {
    vector(handle, TEXT_RANGE, 20, VT_UNKNOWN, out)
}
