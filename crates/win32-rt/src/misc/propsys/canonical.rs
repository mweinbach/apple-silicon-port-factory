// Microsoft Learn PSCoerceToCanonicalValue and IPropertyDescription::
// CoerceToCanonicalValue. Types and COM slots from Wine 12.0-rc2
// include/propsys.idl, Copyright 2009 Maarten Lankhorst.
// SPDX-License-Identifier: LGPL-2.1-or-later

use super::schema::enumeration::Enumeration;
use super::*;
use std::collections::BTreeSet;
use std::ptr::copy_nonoverlapping;

const PDTF_ISTREEPROPERTY: u32 = 0x20;
const TICKS_IN_DAY: u64 = 864_000_000_000;
const STRINGS: u16 = VT_VECTOR | VT_LPWSTR;

// A shared, read-only plan lets IsValueCanonical check the same rules
// without ever replacing or releasing the caller's PROPVARIANT.
enum Change {
    Keep,
    Clear,
    Replace(OwnedPropVariant),
}

fn trim(mut text: &[u16]) -> &[u16] {
    while let [32, rest @ ..] = text {
        text = rest;
    }
    while let [rest @ .., 32] = text {
        text = rest;
    }
    text
}

fn normalize(units: &[u16], tree: bool) -> Vec<u16> {
    if !tree {
        return trim(units).to_vec();
    }
    let mut result = Vec::new();
    for part in units
        .split(|&c| c == 47)
        .map(trim)
        .filter(|s| !s.is_empty())
    {
        if !result.is_empty() {
            result.push(47);
        }
        result.extend_from_slice(part);
    }
    result
}

unsafe fn absent(value: *const u8) -> Result<bool, HRESULT> {
    let p = value.add(8);
    Ok(match pv_vt(value) {
        VT_EMPTY | VT_NULL => true,
        VT_FILETIME => p.cast::<u64>().read_unaligned() < TICKS_IN_DAY,
        VT_LPSTR => {
            let text = p.cast::<*const u8>().read_unaligned();
            if text.is_null() {
                true
            } else {
                let units = coercion::decode_ansi(text)?;
                trim(&units[..units.len() - 1]).is_empty()
            }
        }
        VT_LPWSTR | VT_BSTR => {
            let text = p.cast::<LPCWSTR>().read_unaligned();
            text.is_null() || trim(&strings::wide_vec_unaligned(text)).is_empty()
        }
        _ => false,
    })
}

unsafe fn string_vector(
    value: *const u8,
    tree: bool,
    rules: Option<&Enumeration>,
) -> Result<Change, HRESULT> {
    let count = PropVariantGetElementCount(value);
    let data = value.add(16).cast::<*const LPCWSTR>().read_unaligned();
    if count > u32::MAX / 8 {
        return Err(HRESULT_ARITHMETIC_OVERFLOW);
    }
    if count != 0 && data.is_null() {
        return Err(E_INVALIDARG);
    }
    let mut seen = BTreeSet::new();
    let mut fields = Vec::new();
    let mut changed = false;
    for i in 0..count as usize {
        let text = data.add(i).read_unaligned();
        if text.is_null() {
            continue;
        }
        let original = strings::wide_vec_unaligned(text);
        let normalized = normalize(&original, tree);
        changed |= original != normalized;
        if !normalized.is_empty() && seen.insert(normalized.clone()) {
            fields.push(normalized);
        }
    }
    // Check all descendants, including those occurring before their
    // ancestors. The separator is part of the prefix, so "A" cannot
    // suppress "AB" or be suppressed by "AB/C".
    if tree {
        fields.retain(|field| {
            let mut prefix = field.clone();
            prefix.push(47);
            !seen
                .range(prefix.clone()..)
                .next()
                .is_some_and(|s| s.starts_with(&prefix))
        });
    }
    if let Some(rules) = rules {
        fields.retain(|s| rules.find_text(s).is_some());
    }
    if fields.is_empty() {
        return Ok(Change::Clear);
    }
    if !changed && fields.len() == count as usize {
        return Ok(Change::Keep);
    }
    let pointers: Vec<_> = fields
        .iter_mut()
        .map(|field| {
            field.push(0);
            field.as_ptr()
        })
        .collect();
    let mut result = OwnedPropVariant { raw: [0; 24] };
    let hr = InitPropVariantFromStringVector(
        pointers.as_ptr(),
        pointers.len() as u32,
        result.raw.as_mut_ptr(),
    );
    if hr < 0 {
        Err(hr)
    } else {
        Ok(Change::Replace(result))
    }
}

unsafe fn numeric_vector(value: *const u8, rules: &Enumeration) -> Result<Change, HRESULT> {
    // The schema parser admits only fixed-width numeric/boolean choices
    // here. Copy already packed VARIANT_BOOL elements as 16-bit values.
    if !matches!(
        rules.vt,
        VT_UI1 | VT_I2 | VT_UI2 | VT_BOOL | VT_I4 | VT_UI4 | VT_I8 | VT_UI8 | VT_R8
    ) || pv_vt(value) != (VT_VECTOR | rules.vt)
    {
        return Err(E_INVALIDARG);
    }
    let width = collections::width(rules.vt)?;
    let count = PropVariantGetElementCount(value);
    let mut bytes = Vec::new();
    for i in 0..count {
        let mut element = [0u8; 24];
        let hr = InitPropVariantFromPropVariantVectorElem(value, i, element.as_mut_ptr());
        if hr < 0 {
            return Err(hr);
        }
        if rules.find(element.as_ptr())?.is_some() {
            bytes.try_reserve(width).map_err(|_| E_OUTOFMEMORY)?;
            bytes.extend_from_slice(&element[8..8 + width]);
        }
    }
    if bytes.is_empty() {
        return Ok(Change::Clear);
    }
    let kept = bytes.len() / width;
    if kept == count as usize {
        return Ok(Change::Keep);
    }
    let data = CoTaskMemAlloc(bytes.len()).cast::<u8>();
    if data.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    copy_nonoverlapping(bytes.as_ptr(), data, bytes.len());
    let mut result = OwnedPropVariant { raw: [0; 24] };
    let out = result.raw.as_mut_ptr();
    pv_set_vt(out, VT_VECTOR | rules.vt);
    out.add(8).cast::<u32>().write_unaligned(kept as u32);
    out.add(16).cast::<*mut u8>().write_unaligned(data);
    Ok(Change::Replace(result))
}

unsafe fn normalized(desc: &SystemPropDesc, value: *const u8) -> Result<Change, HRESULT> {
    let tree = properties::type_flags(desc) & PDTF_ISTREEPROPERTY != 0;
    let rules = desc.enumeration().map(Arc::as_ref);
    match pv_vt(value) {
        VT_EMPTY => Ok(Change::Keep),
        VT_LPWSTR => {
            let text = value.add(8).cast::<LPCWSTR>().read_unaligned();
            let raw = strings::wide_vec_unaligned(text);
            let result = normalize(&raw, tree);
            if result.is_empty() || rules.is_some_and(|r| r.find_text(&result).is_none()) {
                return Ok(Change::Clear);
            }
            if raw == result {
                return Ok(Change::Keep);
            }
            let string = alloc_cotask_wide_units(&result);
            if string.is_null() {
                return Err(E_OUTOFMEMORY);
            }
            let mut replacement = OwnedPropVariant { raw: [0; 24] };
            let out = replacement.raw.as_mut_ptr();
            pv_set_vt(out, VT_LPWSTR);
            out.add(8).cast::<LPWSTR>().write_unaligned(string);
            Ok(Change::Replace(replacement))
        }
        STRINGS => string_vector(value, tree, rules),
        vt => match rules {
            Some(rules) if vt & VT_VECTOR != 0 => numeric_vector(value, rules),
            Some(rules) if rules.find(value)?.is_none() => Ok(Change::Clear),
            _ => Ok(Change::Keep),
        },
    }
}

unsafe fn plan(desc: &SystemPropDesc, source: *const u8) -> Result<Change, HRESULT> {
    let vt = pv_vt(source);
    if vt == VT_EMPTY {
        return Ok(Change::Keep);
    }
    if absent(source)? {
        return Ok(Change::Clear);
    }
    if vt == desc.vt || desc.accepts_any() {
        return normalized(desc, source);
    }
    let mut converted = OwnedPropVariant { raw: [0; 24] };
    let out = converted.raw.as_mut_ptr();
    let hr = if desc.vt == STRINGS && matches!(vt, VT_LPSTR | VT_LPWSTR | VT_BSTR) {
        let text = source.add(8).cast::<*const u8>().read_unaligned();
        if vt == VT_LPSTR {
            let wide = coercion::decode_ansi(text)?;
            InitPropVariantFromStringAsVector(wide.as_ptr(), out)
        } else {
            InitPropVariantFromStringAsVector(text.cast(), out)
        }
    } else {
        PropVariantChangeType(out, source, 0, desc.vt)
    };
    if hr < 0 {
        return Err(if hr == DISP_E_TYPEMISMATCH {
            coercion::TYPE_E_TYPEMISMATCH
        } else {
            hr
        });
    }
    // A conversion can itself produce a sentinel, such as a date
    // string for the first day of the FILETIME epoch.
    if absent(out)? {
        return Ok(Change::Clear);
    }
    match normalized(desc, out)? {
        Change::Keep => Ok(Change::Replace(converted)),
        other => Ok(other),
    }
}

pub(super) unsafe fn check(desc: &SystemPropDesc, value: *const u8) -> HRESULT {
    if value.is_null() {
        return E_INVALIDARG;
    }
    let vt = pv_vt(value);
    if vt != VT_EMPTY && vt != desc.vt && !desc.accepts_any() {
        return S_FALSE;
    }
    match plan(desc, value) {
        Ok(Change::Keep) => S_OK,
        Ok(_) => S_FALSE,
        Err(hr) => hr,
    }
}

pub(super) unsafe fn coerce(desc: Result<&SystemPropDesc, HRESULT>, value: *mut u8) -> HRESULT {
    if value.is_null() {
        return E_INVALIDARG;
    }
    let result = desc.and_then(|d| plan(d, value));
    if matches!(result, Ok(Change::Keep)) {
        return S_OK;
    }
    // Microsoft specifies that a failed coercion clears the input too.
    // Keep any replacement owned until the original has been released.
    let hr = PropVariantClear(value);
    if hr < 0 {
        return hr;
    }
    match result {
        Err(hr) => hr,
        Ok(Change::Replace(mut new)) => {
            copy_nonoverlapping(new.raw.as_ptr(), value, 24);
            new.raw = [0; 24];
            S_OK
        }
        Ok(Change::Keep | Change::Clear) => S_OK,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::{com_call_slot, ComPtr};

    unsafe fn descriptor(name: &str) -> (ComPtr, PropertyKey) {
        let desc = find_system_prop_by_name(name).unwrap();
        let key = PropertyKey {
            fmtid: desc.fmtid,
            pid: desc.pid,
        };
        let mut raw = std::ptr::null_mut();
        assert_eq!(
            create_propdesc(desc, &IID_IPropertyDescription, &mut raw),
            S_OK
        );
        (ComPtr::from_raw(raw).unwrap(), key)
    }

    #[test]
    fn canonical_keywords_split_deduplicate_and_preserve_the_first_spelling() {
        unsafe {
            let (desc, key) = descriptor("System.Keywords");
            let mut memory = [0xabu8; 26];
            let v = memory.as_mut_ptr().add(1);
            let text = strings::to_wide_z("   first ; second; ;first; second ;");
            assert_eq!(InitPropVariantFromString(text.as_ptr(), v), S_OK);
            let snapshot = v.cast::<[u8; 24]>().read_unaligned();
            assert_eq!(com_call_slot(desc.as_ptr(), 23, v as u64, 0, 0), S_FALSE);
            assert_eq!(v.cast::<[u8; 24]>().read_unaligned(), snapshot);
            assert_eq!(PSCoerceToCanonicalValue((&raw const key).cast(), v), S_OK);
            assert_eq!(pv_vt(v), STRINGS);
            assert_eq!(PropVariantGetElementCount(v), 2);
            let fields = v.add(16).cast::<*const LPCWSTR>().read_unaligned();
            assert_eq!(strings::from_wide(fields.read_unaligned()), "first");
            assert_eq!(strings::from_wide(fields.add(1).read_unaligned()), "second");
            assert_eq!(com_call_slot(desc.as_ptr(), 23, v as u64, 0, 0), S_OK);
            assert_eq!(com_call_slot(desc.as_ptr(), 21, v as u64, 0, 0), S_OK);
            assert_eq!(v.add(16).cast::<*const LPCWSTR>().read_unaligned(), fields);
            assert_eq!(PropVariantClear(v), S_OK);
            assert_eq!((memory[0], memory[25]), (0xab, 0xab));
        }
    }

    #[test]
    fn canonical_clear_precedes_type_conversion_and_also_consumes_failures() {
        unsafe {
            let (desc, key) = descriptor("System.Size");
            let key = (&raw const key).cast();
            let mut value = [0u8; 24];
            let v = value.as_mut_ptr();
            for (vt, bits) in [
                (VT_NULL, 0),
                (VT_FILETIME, TICKS_IN_DAY - 1),
                (VT_BSTR, 0),
                (VT_LPWSTR, 0),
                (VT_LPSTR, 0),
            ] {
                pv_set_vt(v, vt);
                v.add(8).cast::<u64>().write_unaligned(bits);
                assert_eq!(PSCoerceToCanonicalValue(key, v), S_OK);
                assert_eq!(pv_vt(v), VT_EMPTY);
            }
            for text in ["", "    ", "invalid"] {
                let wide = strings::to_wide_z(text);
                assert_eq!(InitPropVariantFromString(wide.as_ptr(), v), S_OK);
                let hr = com_call_slot(desc.as_ptr(), 21, v as u64, 0, 0);
                assert_eq!(hr < 0, text == "invalid");
                assert_eq!(pv_vt(v), VT_EMPTY);
                assert!(v.add(8).cast::<LPCWSTR>().read_unaligned().is_null());
                assert_eq!(com_call_slot(desc.as_ptr(), 23, v as u64, 0, 0), S_OK);
            }
            let (_, key) = descriptor("System.DateModified");
            pv_set_vt(v, VT_FILETIME);
            v.add(8).cast::<u64>().write_unaligned(TICKS_IN_DAY);
            assert_eq!(PSCoerceToCanonicalValue((&raw const key).cast(), v), S_OK);
            assert_eq!(pv_vt(v), VT_FILETIME);
            assert_eq!(PropVariantClear(v), S_OK);
            let date = strings::to_wide_z("1601/01/01:12:00:00.000");
            assert_eq!(InitPropVariantFromString(date.as_ptr(), v), S_OK);
            assert_eq!(PSCoerceToCanonicalValue((&raw const key).cast(), v), S_OK);
            assert_eq!(pv_vt(v), VT_EMPTY);
        }
    }

    #[test]
    fn canonical_scalar_trims_strings_rejects_unknown_values_and_keeps_empty() {
        unsafe {
            let (desc, _) = descriptor("System.Title");
            let mut value = OwnedPropVariant { raw: [0; 24] };
            let v = value.raw.as_mut_ptr();
            let text = strings::to_wide_z("  A  B / C   ");
            assert_eq!(InitPropVariantFromString(text.as_ptr(), v), S_OK);
            assert_eq!(com_call_slot(desc.as_ptr(), 23, v as u64, 0, 0), S_FALSE);
            assert_eq!(com_call_slot(desc.as_ptr(), 21, v as u64, 0, 0), S_OK);
            let ptr = v.add(8).cast::<LPCWSTR>().read_unaligned();
            assert_eq!(strings::from_wide(ptr), "A  B / C");
            assert_eq!(com_call_slot(desc.as_ptr(), 23, v as u64, 0, 0), S_OK);
            assert_eq!(PropVariantClear(v), S_OK);
            let (desc, _) = descriptor("System.Priority");
            for (number, expected) in [(0, VT_UI2), (1, VT_UI2), (2, VT_UI2), (3, VT_EMPTY)] {
                pv_set_vt(v, VT_UI2);
                v.add(8).write(number);
                let canonical = if expected == VT_UI2 { S_OK } else { S_FALSE };
                assert_eq!(com_call_slot(desc.as_ptr(), 23, v as u64, 0, 0), canonical);
                assert_eq!(com_call_slot(desc.as_ptr(), 21, v as u64, 0, 0), S_OK);
                assert_eq!(pv_vt(v), expected);
                assert_eq!(com_call_slot(desc.as_ptr(), 23, v as u64, 0, 0), S_OK);
            }
        }
    }
}
