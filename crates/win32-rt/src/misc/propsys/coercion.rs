// PROPVARIANT conversions per Microsoft's PropVariantChangeType tables
// and Wine 12.0-rc2 dlls/propsys/{propvar.c,tests/propsys.c}, Copyright
// 2008 James Hawkins for CodeWeavers.
// Wine tests copyright 2006 Paul Vriens, 2010 Andrew Nguyen, 2012 Vincent Povirk.
// SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::kernel32::string::{MultiByteToWideChar, WideCharToMultiByte};
use crate::kernel32::time::{FileTimeToSystemTime, SystemTimeToFileTime};
use crate::misc::oleaut32::{self, VariantChangeTypeEx, VariantClear};
use std::ptr::{null, null_mut};

pub(super) const TYPE_E_TYPEMISMATCH: HRESULT = 0x8002_8ca0u32 as HRESULT;
const PVCHF_NOHEXSTRING: i32 = 0x10;
const LOCALE_USER_DEFAULT: u32 = 0x0400;

pub(super) unsafe fn decode_ansi(src: *const u8) -> Result<Vec<u16>, HRESULT> {
    if src.is_null() {
        return Err(DISP_E_TYPEMISMATCH);
    }
    let n = MultiByteToWideChar(0, 0, src, -1, null_mut(), 0);
    if n <= 0 {
        return Err(DISP_E_TYPEMISMATCH);
    }
    let mut v = vec![0u16; n as usize];
    if MultiByteToWideChar(0, 0, src, -1, v.as_mut_ptr(), n) != n {
        return Err(DISP_E_TYPEMISMATCH);
    }
    Ok(v)
}

unsafe fn encode_ansi(src: LPCWSTR) -> Result<*mut u8, HRESULT> {
    let empty = 0u16;
    let src = if src.is_null() { &empty } else { src };
    let n = WideCharToMultiByte(0, 0, src, -1, null_mut(), 0, null(), null_mut());
    if n <= 0 {
        return Err(DISP_E_TYPEMISMATCH);
    }
    let p = CoTaskMemAlloc(n as usize).cast::<u8>();
    if p.is_null() {
        return Err(E_OUTOFMEMORY);
    }
    if WideCharToMultiByte(0, 0, src, -1, p, n, null(), null_mut()) != n {
        CoTaskMemFree(p.cast());
        return Err(DISP_E_TYPEMISMATCH);
    }
    Ok(p)
}

unsafe fn set_text(out: *mut u8, target: u16, src: LPCWSTR) -> HRESULT {
    let text = match target {
        VT_BSTR => SysAllocStringLen(src, strings::wcslen(src) as u32),
        VT_LPWSTR => alloc_cotask_wide_units(&strings::wide_vec_unaligned(src)),
        VT_LPSTR => match encode_ansi(src) {
            Ok(p) => p.cast(),
            Err(hr) => return hr,
        },
        _ => return TYPE_E_TYPEMISMATCH,
    };
    if text.is_null() {
        return E_OUTOFMEMORY;
    }
    out.add(8).cast::<LPWSTR>().write_unaligned(text);
    pv_set_vt(out, target);
    S_OK
}

pub(super) unsafe fn narrow(out: *mut u8, value: *const u8) -> HRESULT {
    let mut wide = null_mut();
    let hr = PropVariantToStringAlloc(value, &mut wide);
    if hr < 0 {
        return hr;
    }
    let hr = set_text(out, VT_LPSTR, wide);
    CoTaskMemFree(wide.cast());
    hr
}

unsafe fn text_units(value: *const u8) -> Result<Vec<u16>, HRESULT> {
    let p = value.add(8).cast::<*const u8>().read_unaligned();
    if p.is_null() {
        return Err(DISP_E_TYPEMISMATCH);
    }
    match pv_vt(value) {
        VT_LPSTR => {
            let mut units = decode_ansi(p)?;
            units.pop();
            Ok(units)
        }
        VT_LPWSTR | VT_BSTR => Ok(strings::wide_vec_unaligned(p.cast())),
        _ => Err(DISP_E_TYPEMISMATCH),
    }
}

// OLE DATE stores the time as the absolute fractional part, even on dates
// before 30 Dec 1899. The Automation SYSTEMTIME helpers intentionally drop
// milliseconds, so preserve them explicitly for the .fff canonical form.
pub(super) unsafe fn date_to_civil(value: f64) -> Result<SYSTEMTIME, HRESULT> {
    let mut civil = SYSTEMTIME::default();
    if oleaut32::variant_time_to_system_time_impl(value, (&raw mut civil).cast()) == FALSE {
        return Err(E_INVALIDARG);
    }
    civil.wMilliseconds = ((value.fract().abs() * 86_400_000.0).round() as u32 % 1000) as u16;
    Ok(civil)
}

pub(super) unsafe fn civil_to_date(civil: &SYSTEMTIME) -> Result<f64, HRESULT> {
    let mut date = 0.0f64;
    if civil.wYear < 100
        || civil.wDay == 0
        || civil.wMilliseconds >= 1000
        || oleaut32::SystemTimeToVariantTime((civil as *const SYSTEMTIME).cast(), &mut date)
            == FALSE
    {
        return Err(E_INVALIDARG);
    }
    let fraction = f64::from(civil.wMilliseconds) / 86_400_000.0;
    Ok(if date < 0.0 {
        date - fraction
    } else {
        date + fraction
    })
}

fn parse_canonical(s: &[u16]) -> Option<SYSTEMTIME> {
    if s.len() != 23 || [s[4], s[7], s[10], s[13], s[16], s[19]] != [47, 47, 58, 58, 58, 46] {
        return None;
    }
    let part = |start: usize, n: usize| {
        s[start..start + n].iter().try_fold(0u16, |v, &ch| {
            if (48..=57).contains(&ch) {
                Some(v * 10 + (ch - 48))
            } else {
                None
            }
        })
    };
    Some(SYSTEMTIME {
        wYear: part(0, 4)?,
        wMonth: part(5, 2)?,
        wDayOfWeek: 0,
        wDay: part(8, 2)?,
        wHour: part(11, 2)?,
        wMinute: part(14, 2)?,
        wSecond: part(17, 2)?,
        wMilliseconds: part(20, 3)?,
    })
}

unsafe fn civil(value: *const u8) -> Result<SYSTEMTIME, HRESULT> {
    match pv_vt(value) {
        VT_DATE => date_to_civil(value.add(8).cast::<f64>().read_unaligned()),
        VT_FILETIME => {
            let mut st = SYSTEMTIME::default();
            if FileTimeToSystemTime(value.add(8).cast(), &mut st) == FALSE {
                return Err(E_INVALIDARG);
            }
            Ok(st)
        }
        VT_BSTR | VT_LPWSTR | VT_LPSTR => {
            parse_canonical(&text_units(value)?).ok_or(TYPE_E_TYPEMISMATCH)
        }
        _ => Err(TYPE_E_TYPEMISMATCH),
    }
}

unsafe fn date_change(out: *mut u8, src: *const u8, vt: u16) -> HRESULT {
    let st = match civil(src) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    match vt {
        VT_DATE => {
            let Ok(date) = civil_to_date(&st) else {
                return TYPE_E_TYPEMISMATCH;
            };
            out.add(8).cast::<f64>().write_unaligned(date);
        }
        VT_FILETIME => {
            if SystemTimeToFileTime(&st, out.add(8).cast()) == FALSE {
                return TYPE_E_TYPEMISMATCH;
            }
        }
        VT_LPWSTR | VT_BSTR | VT_LPSTR => {
            if st.wYear > 9999 {
                return TYPE_E_TYPEMISMATCH;
            }
            let s = format!(
                "{:04}/{:02}/{:02}:{:02}:{:02}:{:02}.{:03}",
                st.wYear, st.wMonth, st.wDay, st.wHour, st.wMinute, st.wSecond, st.wMilliseconds
            );
            return set_text(out, vt, strings::to_wide_z(&s).as_ptr());
        }
        _ => return TYPE_E_TYPEMISMATCH,
    }
    pv_set_vt(out, vt);
    S_OK
}

// Automation treats only VT_EMPTY and VT_NULL as empty. A SAFEARRAY
// containing zero elements still compares greater than either of those.
pub(super) unsafe fn compare_variants(left: *const u8, right: *const u8) -> i32 {
    if left.is_null() || right.is_null() {
        return 0;
    }
    let a = pv_vt(left);
    let b = pv_vt(right);
    let empty = |vt| matches!(vt, VT_EMPTY | VT_NULL);
    if empty(a) || empty(b) {
        return ord_to_i32(empty(b).cmp(&empty(a)));
    }

    // Wine's VariantCompare handles the integer tags that VarCmp rejects.
    // Widen into one signed domain so -1 sorts below every unsigned value
    // without losing the top bit or precision at the u64 maximum.
    if a == VT_I1 || b == VT_I1 {
        return if a == b {
            ord_to_i32((left.add(8).read() as i8).cmp(&(right.add(8).read() as i8)))
        } else {
            0
        };
    }
    let unsigned = |vt| matches!(vt, VT_UI2 | VT_UI4 | VT_UI8);
    if unsigned(a) || unsigned(b) {
        let (x, y, dir) = if unsigned(a) {
            (left, right, 1)
        } else {
            (right, left, -1)
        };
        let Ok(x) = propvar_convert_number(x, 64, false) else {
            return 0;
        };
        let comparison = match pv_vt(y) {
            VT_UI1 | VT_UI2 | VT_UI4 | VT_UI8 | VT_I2 | VT_I4 | VT_I8 => {
                propvar_convert_number(y, 65, true).ok().map(|n| x.cmp(&n))
            }
            VT_R8 => (x as f64).partial_cmp(&y.add(8).cast::<f64>().read_unaligned()),
            _ => None,
        };
        return dir * comparison.map_or(0, ord_to_i32);
    }
    match oleaut32::VarCmp(
        left,
        right,
        crate::kernel32::string::GetUserDefaultLCID(),
        0,
    ) {
        0 => -1, // VARCMP_LT
        2 => 1,  // VARCMP_GT
        _ => 0,
    }
}

pub(super) unsafe fn compare_strings(left: *const u8, right: *const u8, flags: i32) -> i32 {
    use crate::misc::shlwapi::{StrCmpCW, StrCmpICW, StrCmpIW, StrCmpLogicalW, StrCmpW};
    let read = |pv: *const u8| {
        let mut v = text_units(pv).unwrap_or_default();
        v.push(0);
        v
    };
    let a = read(left);
    let b = read(right);
    let result = match flags & !PVCF_TREATEMPTYASGREATERTHAN {
        2 => StrCmpW(a.as_ptr(), b.as_ptr()),
        4 => StrCmpCW(a.as_ptr(), b.as_ptr()),
        PVCF_USESTRCMPI => StrCmpIW(a.as_ptr(), b.as_ptr()),
        PVCF_USESTRCMPIC => StrCmpICW(a.as_ptr(), b.as_ptr()),
        _ => StrCmpLogicalW(a.as_ptr(), b.as_ptr()),
    };
    result.signum()
}

pub(super) unsafe fn compare_dates(left: *const u8, right: *const u8, unit: i32) -> i32 {
    if unit == 0 && pv_vt(left) == VT_DATE && pv_vt(right) == VT_DATE {
        let serial = |p: *const u8| {
            let v = p.add(8).cast::<f64>().read_unaligned();
            v.trunc() + v.fract().abs()
        };
        return serial(left)
            .partial_cmp(&serial(right))
            .map_or(-1, ord_to_i32);
    }
    let (Ok(a), Ok(b)) = (civil(left), civil(right)) else {
        return -1;
    };
    let fields = |s: SYSTEMTIME| {
        [
            s.wYear,
            s.wMonth,
            s.wDay,
            s.wHour,
            s.wMinute,
            s.wSecond,
            s.wMilliseconds,
        ]
    };
    let n = match unit {
        1..=6 => 7 - unit as usize,
        _ => 7,
    };
    ord_to_i32(fields(a)[..n].cmp(&fields(b)[..n]))
}

pub(super) unsafe fn double_from_string(src: *const u8, flags: i32, out: *mut f64) -> HRESULT {
    out.write_unaligned(0.0);
    let mut text = match text_units(src) {
        Ok(t) => t,
        Err(hr) => return hr,
    };
    text.push(0);
    let mut value = 0.0;
    let flags = if flags & 4 != 0 { 0x8000_0000 } else { 0 };
    let hr = oleaut32::VarR8FromStr(text.as_ptr(), LOCALE_USER_DEFAULT, flags, &mut value);
    if hr >= 0 {
        out.write_unaligned(value);
    }
    hr
}

unsafe fn automation_text(out: *mut u8, src: *const u8, flags: i32, vt: u16) -> HRESULT {
    // The first four PVCHF flags have the corresponding VARIANT meanings.
    let mut var = [0u8; 24];
    let hr = VariantChangeTypeEx(
        var.as_mut_ptr(),
        src,
        LOCALE_USER_DEFAULT,
        (flags & 0xf) as u16,
        VT_BSTR,
    );
    if hr < 0 {
        return hr;
    }
    let bstr = var.as_ptr().add(8).cast::<LPCWSTR>().read_unaligned();
    let hr = set_text(out, vt, bstr);
    let _ = VariantClear(var.as_mut_ptr());
    hr
}

pub(super) unsafe fn special(out: *mut u8, src: *const u8, flags: i32, vt: u16) -> Option<HRESULT> {
    let kind = pv_vt(src);
    if vt == VT_EMPTY {
        return Some(S_OK);
    }
    if (kind | vt) & (VT_ARRAY | VT_VECTOR) != 0 {
        return Some(collections::change_type(src, flags, vt, out));
    }
    if matches!(kind, VT_FILETIME | VT_DATE) || matches!(vt, VT_FILETIME | VT_DATE) {
        return Some(date_change(out, src, vt));
    }
    if matches!(vt, VT_LPWSTR | VT_LPSTR | VT_BSTR) && matches!(kind, VT_BOOL | VT_R8 | VT_R4) {
        return Some(automation_text(out, src, flags, vt));
    }
    if matches!(kind, VT_LPWSTR | VT_BSTR | VT_LPSTR) {
        let unsigned = matches!(vt, VT_UI1 | VT_UI2 | VT_UI4 | VT_UI8);
        if (unsigned || flags & PVCHF_NOHEXSTRING != 0)
            && !matches!(vt, VT_LPWSTR | VT_BSTR | VT_LPSTR)
        {
            let units = match text_units(src) {
                Ok(t) => t,
                Err(hr) => return Some(hr),
            };
            let s = String::from_utf16_lossy(&units);
            if unsigned
                && s.trim_start().starts_with('-')
                && parse_int_str(&s).is_ok_and(|(n, _)| n < 0)
            {
                return Some(TYPE_E_TYPEMISMATCH);
            }
            let s = s.trim_start().trim_start_matches(['-', '+']);
            if flags & PVCHF_NOHEXSTRING != 0 && (s.starts_with("0x") || s.starts_with("0X")) {
                return Some(TYPE_E_TYPEMISMATCH);
            }
        }
        if vt == VT_R8 {
            let hr = double_from_string(src, flags, out.add(8).cast());
            if hr >= 0 {
                pv_set_vt(out, vt);
            }
            return Some(hr);
        }
        if vt == VT_BOOL && flags & 8 != 0 {
            let mut units = match text_units(src) {
                Ok(t) => t,
                Err(hr) => return Some(hr),
            };
            units.push(0);
            let mut flag = 0;
            let hr = oleaut32::VarBoolFromStr(units.as_ptr(), LOCALE_USER_DEFAULT, 8, &mut flag);
            if hr >= 0 {
                pv_set_vt(out, vt);
                out.add(8).cast::<i16>().write_unaligned(flag);
            }
            return Some(hr);
        }
    }
    if kind == VT_NULL
        && matches!(
            vt,
            VT_I1
                | VT_UI1
                | VT_I2
                | VT_UI2
                | VT_I4
                | VT_UI4
                | VT_I8
                | VT_UI8
                | VT_R4
                | VT_R8
                | VT_BOOL
        )
    {
        pv_set_vt(out, vt);
        return Some(S_OK);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_propvariant_comparison_treats_all_empty_safearray_dimensions_as_null() {
        unsafe {
            let mut raw = [0u8; 41];
            let array = raw.as_mut_ptr().add(1);
            array.cast::<u16>().write_unaligned(2);
            array.add(4).cast::<u32>().write_unaligned(4);
            let item = [(VT_ARRAY | VT_I4) as u64, array as u64, 0];
            let pv = item.as_ptr().cast::<u8>();
            let empty = [VT_NULL as u64, 0, 0];
            let empty = empty.as_ptr().cast::<u8>();
            assert_eq!(PropVariantCompare(pv, empty), 0);
            assert_eq!(VariantCompare(pv, empty), 1);
            array.add(32).cast::<u32>().write_unaligned(2);
            assert_eq!(PropVariantCompare(pv, empty), 1);
            assert_eq!(
                PropVariantCompareEx(pv, empty, 0, PVCF_TREATEMPTYASGREATERTHAN),
                -1
            );
        }
    }

    #[test]
    fn automation_comparisons_match_wine_mixed_types_in_both_orders() {
        unsafe {
            let bstr_a = SysAllocStringLen(strings::to_wide_z("66").as_ptr(), 2);
            let bstr_b = SysAllocStringLen(strings::to_wide_z("066").as_ptr(), 3);
            let mut empty_array = [0u8; 32];
            empty_array[0] = 1;
            empty_array[4] = 4;
            for (a, av, b, bv, result) in [
                (VT_EMPTY, 0, VT_NULL, 0, 0),
                (VT_ARRAY | VT_I4, empty_array.as_ptr() as u64, VT_NULL, 0, 1),
                (VT_UI4, 0, VT_I4, u64::MAX, 1),
                (VT_UI8, u64::MAX, VT_I8, i64::MAX as u64, 1),
                (VT_UI8, u64::MAX - 1, VT_UI8, u64::MAX, -1),
                (VT_UI2, 66, VT_UI4, 99, -1),
                (VT_UI1, 66, VT_UI2, 99, -1),
                (VT_I1, 255, VT_I1, 0, -1),
                (VT_I1, 66, VT_I2, 99, 0),
                (VT_BSTR, bstr_a as u64, VT_BSTR, bstr_b as u64, 1),
                (VT_UI8, 65, VT_BSTR, bstr_a as u64, 0),
                (22, 1, 22, 0, 0), // VT_INT is not supported by VariantCompare.
                (23, 1, 23, 0, 0), // VT_UINT
                (VT_UI4, 12, VT_R8, 12.5f64.to_bits(), -1),
            ] {
                let mut left = [0u8; 25];
                let left = left.as_mut_ptr().add(1);
                pv_set_vt(left, a);
                left.add(8).cast::<u64>().write_unaligned(av);
                let right = [b as u64, bv, 0];
                let right = right.as_ptr().cast::<u8>();
                assert_eq!(VariantCompare(left, right), result, "vt={a}/{b}");
                assert_eq!(VariantCompare(right, left), -result, "vt={b}/{a}");
            }
            oleaut32::SysFreeString(bstr_a);
            oleaut32::SysFreeString(bstr_b);
        }
    }

    #[test]
    fn guid_byte_array_and_automation_strings_have_distinct_output_contracts() {
        unsafe {
            let bytes = *b"0123456789abcdef";
            let mut storage = [0u8; 25];
            let var = storage.as_mut_ptr().add(1);
            let mut guid = [0xccu8; 18];
            let out = guid.as_mut_ptr().add(1);
            for count in [15, 16] {
                assert_eq!(
                    InitVariantFromBuffer(bytes.as_ptr().cast(), count, var),
                    S_OK
                );
                if count == 16 {
                    assert_eq!(PropVariantToGUID(var, out), S_OK);
                    assert_eq!(guid[1..17], bytes);
                } else {
                    assert_eq!(PropVariantToGUID(var, out), E_INVALIDARG);
                    assert_eq!(guid[1..17], [0; 16]);
                }
                assert_eq!([guid[0], guid[17]], [0xcc; 2]);
                assert_eq!(VariantClear(var), S_OK);
            }
            let mut raw = [0xccu8; 16];
            let out = raw.as_mut_ptr().add(1).cast::<u16>();
            assert_eq!(VariantToString(var, out, 1), S_OK);
            assert_eq!(out.read_unaligned(), 0);
            pv_set_vt(var, VT_I4);
            var.add(8).cast::<i32>().write_unaligned(567);
            out.write_unaligned(1);
            assert_eq!(VariantToString(var, out, 0), E_INVALIDARG);
            assert_eq!(out.read_unaligned(), 0);
            assert_eq!(VariantToString(var, out, 3), STRSAFE_E_INSUFFICIENT_BUFFER);
            assert_eq!(out.read_unaligned(), 0);
            assert_eq!(
                PropVariantToString(var, out, 3),
                STRSAFE_E_INSUFFICIENT_BUFFER
            );
            assert_eq!(strings::from_wide(out), "56");
            assert_eq!(VariantToString(var, out, 4), S_OK);
            assert_eq!(strings::from_wide(out), "567");
            assert_eq!([raw[0], raw[9]], [0xcc; 2]);
        }
    }

    #[test]
    fn default_comparison_sorts_numerical_runs_and_explicit_flags_select_text_order() {
        unsafe {
            let compare = |a: &str, b: &str, flags| {
                let x = strings::to_wide_z(a);
                let y = strings::to_wide_z(b);
                let left = [VT_LPWSTR as u64, x.as_ptr() as u64, 0];
                let right = [VT_LPWSTR as u64, y.as_ptr() as u64, 0];
                PropVariantCompareEx(left.as_ptr().cast(), right.as_ptr().cast(), 0, flags)
            };
            assert_eq!(compare("entry2", "entry10", 0), -1);
            assert_eq!(compare("entry2", "entry10", 2), 1);
            assert_eq!(compare("entry02", "entry2", 0), -1);
            assert_eq!(compare("Abc", "abc", PVCF_USESTRCMPIC), 0);
            let a = [600u16, 256];
            let b = [600u16, 255];
            let left = [(VT_VECTOR | VT_UI2) as u64, 2, a.as_ptr() as u64];
            let right = [(VT_VECTOR | VT_UI2) as u64, 2, b.as_ptr() as u64];
            assert_eq!(
                PropVariantCompare(left.as_ptr().cast(), right.as_ptr().cast()),
                1
            );
            assert_eq!(
                PropVariantCompare(left.as_ptr().cast(), left.as_ptr().cast()),
                0
            );
        }
    }

    #[test]
    fn defaults_distinguish_an_empty_property_from_an_explicit_zero() {
        unsafe {
            let empty = [0u8; 25];
            let pv = empty.as_ptr().add(1);
            assert_eq!(PropVariantToInt16WithDefault(pv, -15), -15);
            assert_eq!(PropVariantToUInt16WithDefault(pv, 65534), 65534);
            assert_eq!(PropVariantToInt32WithDefault(pv, -15), -15);
            assert_eq!(PropVariantToUInt32WithDefault(pv, 77), 77);
            assert_eq!(PropVariantToInt64WithDefault(pv, i64::MIN), i64::MIN);
            assert_eq!(PropVariantToUInt64WithDefault(pv, u64::MAX), u64::MAX);
            assert_eq!(PropVariantToBooleanWithDefault(pv, TRUE), TRUE);
            assert_eq!(prop_variant_to_double_with_default_impl(pv, 1.25), 1.25);
            let zero = [VT_UI4 as u64, 0, 0];
            assert_eq!(PropVariantToUInt32WithDefault(zero.as_ptr().cast(), 77), 0);
            let negative = strings::to_wide_z("-1");
            let src = [VT_LPWSTR as u64, negative.as_ptr() as u64, 0];
            let mut output = [0x7fu8; 24];
            assert_eq!(
                PropVariantChangeType(output.as_mut_ptr(), src.as_ptr().cast(), 0, VT_UI4),
                TYPE_E_TYPEMISMATCH
            );
            assert_eq!(output, [0u8; 24]);
        }
    }

    #[test]
    fn canonical_date_roundtrip_preserves_milliseconds_and_rejects_in_place() {
        unsafe {
            let original = "2024/02/29:23:59:58.123";
            let text = strings::to_wide_z(original);
            let src = [VT_LPWSTR as u64, text.as_ptr() as u64, 0];
            let mut ft = [0u8; 25];
            let ft = ft.as_mut_ptr().add(1);
            assert_eq!(
                PropVariantChangeType(ft, src.as_ptr().cast(), 0, VT_FILETIME),
                S_OK
            );
            assert_eq!(pv_vt(ft), VT_FILETIME);
            let raw = ft.add(8).cast::<u64>().read_unaligned();
            assert_eq!(raw % 10_000_000, 1_230_000);
            assert_eq!(PropVariantChangeType(ft, ft, 0, VT_DATE), E_INVALIDARG);
            assert_eq!(pv_vt(ft), VT_FILETIME);
            let mut date = [0u8; 24];
            let date = date.as_mut_ptr();
            assert_eq!(PropVariantChangeType(date, ft, 0, VT_DATE), S_OK);
            let mut owned = OwnedPropVariant { raw: [0; 24] };
            let out = owned.raw.as_mut_ptr();
            for target in [VT_BSTR, VT_LPWSTR, VT_LPSTR] {
                assert_eq!(PropVariantChangeType(out, date, 0, target), S_OK);
                assert_eq!(pv_vt(out), target);
                assert_eq!(
                    String::from_utf16(&text_units(out).unwrap()).unwrap(),
                    original
                );
                assert_eq!(PropVariantClear(out), S_OK);
            }
            for (ticks, unit) in [(1u64, 1), (10_000_000, 2), (600_000_000, 3)] {
                let earlier = [VT_FILETIME as u64, raw - ticks, 0];
                assert_eq!(
                    PropVariantCompareEx(ft, earlier.as_ptr().cast(), unit, 0),
                    0
                );
                assert_eq!(PropVariantCompareEx(ft, earlier.as_ptr().cast(), 0, 0), 1);
            }
            for malformed in [
                "2023/02/29:00:00:00.000",
                "2024/01/01:24:00:00.000",
                "2024-01-01",
            ] {
                let text = strings::to_wide_z(malformed);
                let bad = [VT_LPWSTR as u64, text.as_ptr() as u64, 0];
                assert!(PropVariantChangeType(out, bad.as_ptr().cast(), 0, VT_FILETIME) < 0);
                assert_eq!(pv_vt(out), VT_EMPTY);
            }
        }
    }

    #[test]
    fn collection_changes_require_one_scalar_or_preserve_the_count() {
        unsafe {
            let mut data = [3u32, 7, 11];
            let src = [(VT_VECTOR | VT_UI4) as u64, 3, data.as_ptr() as u64];
            let mut result = OwnedPropVariant { raw: [0; 24] };
            let out = result.raw.as_mut_ptr();
            assert_eq!(
                PropVariantChangeType(out, src.as_ptr().cast(), 0, VT_I8),
                TYPE_E_TYPEMISMATCH
            );
            assert_eq!(pv_vt(out), VT_EMPTY);
            assert_eq!(
                PropVariantChangeType(out, src.as_ptr().cast(), 0, VT_ARRAY | VT_BSTR),
                S_OK
            );
            assert_eq!(pv_vt(out), VT_ARRAY | VT_BSTR);
            assert_eq!(PropVariantGetElementCount(out), 3);
            data.fill(0);
            let mut second = OwnedPropVariant { raw: [0; 24] };
            let other = second.raw.as_mut_ptr();
            assert_eq!(
                PropVariantChangeType(other, out, 0, VT_VECTOR | VT_I2),
                S_OK
            );
            assert_eq!(PropVariantClear(out), S_OK);
            let mut values = [0i16; 3];
            let mut n = 0;
            assert_eq!(
                PropVariantToInt16Vector(other, values.as_mut_ptr(), 3, &mut n),
                S_OK
            );
            assert_eq!((values, n), ([3, 7, 11], 3));
            data[0] = 42;
            let src = [(VT_VECTOR | VT_UI4) as u64, 1, data.as_ptr() as u64];
            assert_eq!(
                PropVariantChangeType(out, src.as_ptr().cast(), 0, VT_I8),
                S_OK
            );
            assert_eq!(out.add(8).cast::<i64>().read_unaligned(), 42);
            let invalid = [2i32, -1];
            let bad = [(VT_VECTOR | VT_I4) as u64, 2, invalid.as_ptr() as u64];
            assert!(PropVariantChangeType(out, bad.as_ptr().cast(), 0, VT_VECTOR | VT_UI2) < 0);
            assert_eq!(pv_vt(out), VT_EMPTY);
        }
    }

    #[test]
    fn bool_float_and_hex_flags_are_used_and_range_errors_do_not_publish_a_value() {
        unsafe {
            let mut owned = OwnedPropVariant { raw: [0; 24] };
            let out = owned.raw.as_mut_ptr();
            let text = strings::to_wide_z("0x123");
            let src = [VT_LPWSTR as u64, text.as_ptr() as u64, 0];
            assert_eq!(
                PropVariantChangeType(out, src.as_ptr().cast(), 0, VT_UI4),
                S_OK
            );
            assert_eq!(out.add(8).cast::<u32>().read_unaligned(), 0x123);
            assert_eq!(
                PropVariantChangeType(out, src.as_ptr().cast(), PVCHF_NOHEXSTRING, VT_UI4),
                TYPE_E_TYPEMISMATCH
            );
            assert_eq!(pv_vt(out), VT_EMPTY);
            let b = [VT_BOOL as u64, 0xffff, 0];
            assert_eq!(
                PropVariantChangeType(out, b.as_ptr().cast(), 2, VT_LPWSTR),
                S_OK
            );
            assert_eq!(
                strings::from_wide(out.add(8).cast::<LPCWSTR>().read_unaligned()),
                "True"
            );
            assert_eq!(PropVariantClear(out), S_OK);
            let max = [VT_UI8 as u64, u64::MAX, 0];
            let mut real = 0.0;
            assert_eq!(PropVariantToDouble(max.as_ptr().cast(), &mut real), S_OK);
            assert_eq!(real, u64::MAX as f64);
            let huge = [VT_R8 as u64, f64::MAX.to_bits(), 0];
            assert_eq!(
                PropVariantChangeType(out, huge.as_ptr().cast(), 0, VT_R4),
                HRESULT_ARITHMETIC_OVERFLOW
            );
            assert_eq!(pv_vt(out), VT_EMPTY);
        }
    }
}
