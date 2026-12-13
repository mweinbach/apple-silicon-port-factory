// Windows VARIANT helpers for the Wine 12.0-rc2 dlls/propsys/propsys.spec
// surface. ABI checked against Windows metadata (propvarutil.h).
// Wine dlls/propsys/propvar.c, copyright 2008 James Hawkins for CodeWeavers.
// SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::misc::oleaut32::{VariantChangeType, VariantClear};

pub unsafe extern "win64" fn ClearPropVariantArray(values: *mut u8, count: u32) {
    // FreePropVariantArray takes the arguments in the opposite order.
    let _ = crate::misc::ole32::FreePropVariantArray(count, values);
}

pub unsafe extern "win64" fn ClearVariantArray(values: *mut u8, count: u32) {
    if !values.is_null() {
        for index in 0..count as usize {
            let _ = VariantClear(values.add(index * 24));
        }
    }
}

// InitPropVariantFromResource limits the string to 1024 UTF-16 units,
// and initializes an empty string for a missing resource. LoadStringW
// in pointer mode supplies the length of the non-NUL-terminated RT_STRING.
unsafe fn init_resource_string(instance: HINSTANCE, id: u32, out: *mut u8, vt: u16) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    pv_init(out);
    let mut resource: LPCWSTR = std::ptr::null();
    let len = crate::user32::misc::LoadStringW(instance, id, (&raw mut resource).cast(), 0)
        .clamp(0, 1024) as usize;
    let text = if vt == VT_BSTR {
        SysAllocStringLen(resource, len as u32)
    } else {
        let text = CoTaskMemAlloc((len + 1) * 2).cast::<u16>();
        if !text.is_null() {
            if len != 0 {
                std::ptr::copy_nonoverlapping(resource.cast::<u8>(), text.cast(), len * 2);
            }
            text.add(len).write_unaligned(0);
        }
        text
    };
    if text.is_null() {
        return E_OUTOFMEMORY;
    }
    out.add(8).cast::<*mut u16>().write_unaligned(text);
    pv_set_vt(out, vt);
    S_OK
}

pub unsafe extern "win64" fn InitPropVariantFromResource(
    instance: HINSTANCE,
    id: u32,
    out: *mut u8,
) -> HRESULT {
    init_resource_string(instance, id, out, VT_LPWSTR)
}

pub unsafe extern "win64" fn InitVariantFromResource(
    instance: HINSTANCE,
    id: u32,
    out: *mut u8,
) -> HRESULT {
    init_resource_string(instance, id, out, VT_BSTR)
}

// Automation coercion handles VT_BYREF, overflow, numeric BSTRs and rounding.
// The temporary VARIANT always has a non-owning numeric payload on success.
macro_rules! variant_number {
    ($convert:ident, $ty:ty, $vt:ident) => {
        pub unsafe extern "win64" fn $convert(var: *const u8, out: *mut $ty) -> HRESULT {
            if out.is_null() {
                return E_POINTER;
            }
            let mut scalar = [0u8; 24];
            let hr = VariantChangeType(scalar.as_mut_ptr(), var, 0, $vt);
            out.write_unaligned(scalar.as_ptr().add(8).cast::<$ty>().read_unaligned());
            hr
        }
    };
    ($convert:ident, $default:ident, $ty:ty, $vt:ident) => {
        variant_number!($convert, $ty, $vt);
        pub unsafe extern "win64" fn $default(var: *const u8, default: $ty) -> $ty {
            let mut value = 0;
            if var.is_null() || pv_vt(var) == VT_EMPTY || $convert(var, &mut value) < 0 {
                default
            } else {
                value
            }
        }
    };
}

variant_number!(VariantToInt16, i16, VT_I2);
variant_number!(VariantToUInt16, u16, VT_UI2);

// Keep both narrow arguments visible to the win64-abi source pass so it
// can discard the unspecified high bits of the incoming register.
pub unsafe extern "win64" fn VariantToInt16WithDefault(var: *const u8, default: i16) -> i16 {
    let mut value = 0;
    if var.is_null() || pv_vt(var) == VT_EMPTY || VariantToInt16(var, &mut value) < 0 {
        default
    } else {
        value
    }
}

pub unsafe extern "win64" fn VariantToUInt16WithDefault(var: *const u8, default: u16) -> u16 {
    let mut value = 0;
    if var.is_null() || pv_vt(var) == VT_EMPTY || VariantToUInt16(var, &mut value) < 0 {
        default
    } else {
        value
    }
}

variant_number!(VariantToInt32, VariantToInt32WithDefault, i32, VT_I4);
variant_number!(VariantToUInt32, VariantToUInt32WithDefault, u32, VT_UI4);
variant_number!(VariantToInt64, VariantToInt64WithDefault, i64, VT_I8);
variant_number!(VariantToUInt64, VariantToUInt64WithDefault, u64, VT_UI8);

pub unsafe extern "win64" fn VariantToDouble(var: *const u8, out: *mut f64) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let mut scalar = [0u8; 24];
    let hr = VariantChangeType(scalar.as_mut_ptr(), var, 0, VT_R8);
    out.write_unaligned(scalar.as_ptr().add(8).cast::<f64>().read_unaligned());
    hr
}

pub unsafe extern "win64" fn VariantToBoolean(var: *const u8, out: *mut BOOL) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let mut scalar = [0u8; 24];
    let hr = VariantChangeType(scalar.as_mut_ptr(), var, 0, VT_BOOL);
    // VARIANT_BOOL is a signed WORD. The API returns a full Win32 BOOL.
    out.write_unaligned(BOOL::from(
        scalar.as_ptr().add(8).cast::<i16>().read_unaligned() != 0,
    ));
    hr
}

pub unsafe extern "win64" fn VariantToBooleanWithDefault(var: *const u8, default: BOOL) -> BOOL {
    let mut value = FALSE;
    if var.is_null() || pv_vt(var) == VT_EMPTY || VariantToBoolean(var, &mut value) < 0 {
        default
    } else {
        value
    }
}

pub unsafe extern "win64" fn VariantToStringAlloc(var: *const u8, out: *mut *mut u16) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    write_null_out(out);
    let mut converted = [0u8; 24];
    let hr = VariantChangeType(converted.as_mut_ptr(), var, 0, VT_BSTR);
    if hr < 0 {
        return hr;
    }
    let text = converted.as_ptr().add(8).cast::<LPCWSTR>().read_unaligned();
    let copy = alloc_cotask_wide_units(&strings::wide_vec_unaligned(text));
    let _ = VariantClear(converted.as_mut_ptr());
    if copy.is_null() {
        return E_OUTOFMEMORY;
    }
    out.write_unaligned(copy);
    S_OK
}

pub unsafe extern "win64" fn InitPropVariantFromStrRet(
    src: *mut u8,
    pidl: *const u8,
    out: *mut u8,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    pv_init(out);
    if src.is_null() {
        return E_INVALIDARG;
    }
    let hr = crate::misc::shlwapi::StrRetToStrW(src, pidl, out.add(8).cast());
    if hr >= 0 {
        pv_set_vt(out, VT_LPWSTR);
    }
    hr
}

pub unsafe extern "win64" fn InitVariantFromStrRet(
    src: *const u8,
    pidl: *const u8,
    out: *mut u8,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    pv_init(out);
    if src.is_null() {
        return E_INVALIDARG;
    }
    // The VARIANT entry takes a const STRRET. StrRetToBSTR consumes its
    // owned string and clears the pointer, so pass the helper a local union.
    let mut local = [0u8; 8 + 260];
    let len = match src.cast::<u32>().read_unaligned() {
        0 => 16,          // STRRET_WSTR
        1 => 12,          // STRRET_OFFSET
        2 => local.len(), // STRRET_CSTR
        _ => return E_INVALIDARG,
    };
    std::ptr::copy_nonoverlapping(src, local.as_mut_ptr(), len);
    let hr = crate::misc::shlwapi::StrRetToBSTR(local.as_mut_ptr(), pidl, out.add(8).cast());
    if hr >= 0 {
        pv_set_vt(out, VT_BSTR);
    }
    hr
}

pub unsafe extern "win64" fn PropVariantToStrRet(value: *const u8, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    // STRRET_WSTR, then the pointer-aligned union on Win64.
    out.cast::<u32>().write_unaligned(0);
    let field = out.add(8).cast::<LPWSTR>();
    let hr = PropVariantToStringAlloc(value, field);
    if hr >= 0 && field.read_unaligned().is_null() {
        let empty = alloc_cotask_wide("");
        if empty.is_null() {
            return E_OUTOFMEMORY;
        }
        field.write_unaligned(empty);
    }
    hr
}

pub unsafe extern "win64" fn VariantToStrRet(value: *const u8, out: *mut u8) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    if value.is_null() || pv_vt(value) != VT_BSTR {
        write_null_out(out.add(8).cast::<LPWSTR>());
        return E_INVALIDARG;
    }
    PropVariantToStrRet(value, out)
}

unsafe fn automation_date(value: *const u8) -> Result<f64, HRESULT> {
    let mut date = [0u8; 24];
    let hr = VariantChangeType(date.as_mut_ptr(), value, 0, VT_DATE);
    if hr < 0 {
        return Err(hr);
    }
    Ok(date.as_ptr().add(8).cast::<f64>().read_unaligned())
}

pub unsafe extern "win64" fn VariantToDosDateTime(
    value: *const u8,
    date: *mut u16,
    time: *mut u16,
) -> HRESULT {
    if date.is_null() || time.is_null() {
        return E_POINTER;
    }
    let value = match automation_date(value) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    if crate::misc::oleaut32::VariantTimeToDosDateTime(value, date, time) == FALSE {
        E_INVALIDARG
    } else {
        S_OK
    }
}

pub(super) unsafe fn filetime_out(utc: FILETIME, flags: i32, out: *mut FILETIME) -> HRESULT {
    match flags {
        0 => out.write_unaligned(utc),
        1 => {
            if crate::kernel32::time::FileTimeToLocalFileTime(&utc, out) == FALSE {
                return E_INVALIDARG;
            }
        }
        _ => return E_INVALIDARG,
    }
    S_OK
}

pub unsafe extern "win64" fn VariantToFileTime(
    value: *const u8,
    flags: i32,
    out: *mut FILETIME,
) -> HRESULT {
    if out.is_null() {
        return E_POINTER;
    }
    let date = match automation_date(value) {
        Ok(v) => v,
        Err(hr) => return hr,
    };
    let civil = match coercion::date_to_civil(date) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    let mut utc = FILETIME::default();
    if crate::kernel32::time::SystemTimeToFileTime(&civil, &mut utc) == FALSE {
        return E_INVALIDARG;
    }
    filetime_out(utc, flags, out)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn variant_defaults_overflow_byref_and_registered_bridge() {
        unsafe {
            let scalar: unsafe extern "win64" fn(*const u8, u32) -> u32 =
                VariantToUInt32WithDefault;
            assert_eq!(
                crate::lookup("propsys.dll", "VariantToUInt32WithDefault"),
                Some(scalar as *const ())
            );
            assert_eq!(
                crate::lookup("propsys.dll", "VariantToDoubleWithDefault"),
                Some(crate::bridge_entry!(variant_to_double_with_default_impl))
            );
            let mut bytes = [0u8; 25];
            let var = bytes.as_mut_ptr().add(1);
            assert_eq!(scalar(var, 87), 87);
            assert_eq!(VariantToBooleanWithDefault(var, TRUE), TRUE);
            let mut b = TRUE;
            assert_eq!(VariantToBoolean(var, &mut b), S_OK);
            assert_eq!(b, FALSE);
            assert_eq!(variant_to_double_with_default_impl(var, 2.75), 2.75);
            let mut integer = [0u8; 5];
            let n = integer.as_mut_ptr().add(1).cast::<i32>();
            n.write_unaligned(32768);
            pv_set_vt(var, VT_BYREF | VT_I4);
            var.add(8).cast::<*mut i32>().write_unaligned(n);
            assert_eq!(scalar(var, 87), 32768);
            assert_eq!(VariantToInt16WithDefault(var, 11), 11);
            assert_eq!(VariantToInt16(var, null_mut()), E_POINTER);
            assert_eq!(VariantToBooleanWithDefault(var, FALSE), TRUE);
            assert_eq!(variant_to_double_with_default_impl(var, 2.75), 32768.0);
            let mut short = 42;
            assert!(VariantToInt16(var, &mut short) < 0);
            assert_eq!(short, 0);
            let mut text = null_mut();
            assert_eq!(VariantToStringAlloc(var, &mut text), S_OK);
            assert_eq!(strings::from_wide(text), "32768");
            CoTaskMemFree(text.cast());
            assert_eq!(VariantToStringAlloc(null(), &mut text), E_INVALIDARG);
            assert!(text.is_null());
            assert_eq!(VariantClear(var), S_OK);
            assert_eq!(n.read_unaligned(), 32768);
        }
    }

    #[test]
    fn resource_strings_copy_length_delimited_pe_data_and_clear_both_array_types() {
        // A mapped PE32+ resource tree: RT_STRING -> block 1 -> en-US.
        let mut pe = vec![0u8; 0x4000];
        let size = pe.len() as u32;
        for (offset, word) in [
            (0, 0x5a4du16),
            (0x84, 0x8664), // IMAGE_FILE_MACHINE_AMD64
            (0x86, 1),      // NumberOfSections
            (0x94, 0xf0),   // SizeOfOptionalHeader (PE32+)
            (0x96, 0x2022), // DLL, executable, large address aware
            (0x98, 0x20b),
            (0x100e, 1),
            (0x102e, 1),
            (0x104e, 1),
        ] {
            pe[offset..offset + 2].copy_from_slice(&word.to_le_bytes());
        }
        for (offset, dw) in [
            (0x3c, 0x80u32),
            (0x80, 0x4550),
            (0x98 + 32, 0x1000), // SectionAlignment
            (0x98 + 36, 0x200),  // FileAlignment
            (0x98 + 56, size),
            (0x98 + 60, 0x200), // SizeOfHeaders
            (0x98 + 108, 16),
            (0x98 + 128, 0x1000),
            (0x98 + 132, 0x2000),
            (0x188 + 8, 0x2000), // .rsrc virtual size and RVA
            (0x188 + 12, 0x1000),
            (0x188 + 16, 0x2000),
            (0x188 + 20, 0x200),
            (0x188 + 36, 0x4000_0040), // initialized data, readable
            (0x1010, 6),
            (0x1014, 0x8000_0020),
            (0x1030, 1),
            (0x1034, 0x8000_0040),
            (0x1050, 0x409),
            (0x1054, 0x60),
            (0x1060, 0x1080),
            (0x1064, 40),
        ] {
            pe[offset..offset + 4].copy_from_slice(&dw.to_le_bytes());
        }
        pe[0x188..0x18d].copy_from_slice(b".rsrc");
        pe[0x1080..0x108c].copy_from_slice(&[3, 0, b'o', 0, b'n', 0, b'e', 0, 1, 0, b'!', 0]);
        unsafe {
            let mut props = [0u8; 49];
            let mut vars = [0u8; 49];
            let prop = props.as_mut_ptr().add(1);
            let var = vars.as_mut_ptr().add(1);
            let hinst = pe.as_mut_ptr().cast();
            for i in 0..2 {
                let p = prop.add(i * 24);
                let v = var.add(i * 24);
                assert_eq!(InitPropVariantFromResource(hinst, i as u32, p), S_OK);
                assert_eq!(InitVariantFromResource(hinst, i as u32, v), S_OK);
                assert_eq!(pv_vt(p), VT_LPWSTR);
                assert_eq!(pv_vt(v), VT_BSTR);
            }
            pe[0x1082] = b'z';
            let s = var.add(8).cast::<LPCWSTR>().read_unaligned();
            assert_eq!(SysStringLen(s), 3);
            assert_eq!(strings::from_wide(s), "one");
            assert_eq!(
                strings::from_wide(prop.add(8).cast::<LPCWSTR>().read_unaligned()),
                "one"
            );
            assert_eq!(
                strings::from_wide(prop.add(32).cast::<LPCWSTR>().read_unaligned()),
                "!"
            );
            ClearPropVariantArray(prop, 2);
            ClearVariantArray(var, 2);
            assert_eq!(pv_vt(prop.add(24)), VT_EMPTY);
            assert_eq!(pv_vt(var.add(24)), VT_EMPTY);
            assert_eq!(InitPropVariantFromResource(hinst, 4, prop), S_OK);
            assert_eq!(pv_vt(prop), VT_LPWSTR);
            assert_eq!(
                prop.add(8)
                    .cast::<LPCWSTR>()
                    .read_unaligned()
                    .read_unaligned(),
                0
            );
            ClearPropVariantArray(prop, 1);
            assert_eq!(InitVariantFromResource(hinst, 0, null_mut()), E_POINTER);
        }
    }
    #[test]
    fn strret_consumption_and_vector_rendering() {
        unsafe {
            let mut shell = [0u8; 273];
            let s = shell.as_mut_ptr().add(1);
            let mut pv = [0u8; 24];
            let mut var = [0u8; 24];
            let p = pv.as_mut_ptr();
            let v = var.as_mut_ptr();
            s.cast::<u32>().write_unaligned(2); // STRRET_CSTR
            shell[9..15].copy_from_slice(b"hello\0");
            assert_eq!(InitPropVariantFromStrRet(s, null(), p), S_OK);
            assert_eq!(pv_vt(p), VT_LPWSTR);
            assert_eq!(PropVariantToStrRet(p, s), S_OK);
            assert_eq!(s.cast::<u32>().read_unaligned(), 0);
            assert_eq!(PropVariantClear(p), S_OK);
            assert_eq!(InitVariantFromStrRet(s, null(), v), S_OK);
            assert_eq!(pv_vt(v), VT_BSTR);
            assert_eq!(
                strings::from_wide(VariantToStringWithDefault(v, null())),
                "hello"
            );
            assert_eq!(VariantToStrRet(v, s), S_OK);
            assert_eq!(VariantClear(v), S_OK);
            assert_eq!(InitPropVariantFromStrRet(s, null(), p), S_OK);
            assert!(s.add(8).cast::<LPWSTR>().read_unaligned().is_null());
            assert_eq!(PropVariantClear(p), S_OK);
            assert_eq!(
                InitPropVariantFromInt32Vector([3, 1, 4].as_ptr(), 3, p),
                S_OK
            );
            assert_eq!(PropVariantToStrRet(p, s), S_OK);
            let text = s.add(8).cast::<LPWSTR>().read_unaligned();
            assert_eq!(strings::from_wide(text), "3; 1; 4");
            CoTaskMemFree(text.cast());
            assert_eq!(PropVariantClear(p), S_OK);
            s.cast::<u32>().write_unaligned(1); // STRRET_OFFSET
            assert!(InitPropVariantFromStrRet(s, null(), p) < 0);
            assert_eq!(pv_vt(p), VT_EMPTY);
        }
    }

    #[test]
    fn init_variant_from_filetime_uses_automation_precision_and_clears_on_failure() {
        unsafe {
            let mut raw = [0xa5u8; 35];
            let var = raw.as_mut_ptr().add(1);
            let ft = var.add(24).cast::<FILETIME>();
            let midnight = 132_223_104_000_000_000u64; // 2020-01-01 UTC
            ft.write_unaligned(FILETIME::from_u64(midnight + 19_999_999));
            assert_eq!(InitVariantFromFileTime(ft, var), S_OK);
            assert_eq!(pv_vt(var), VT_DATE);
            assert_eq!(
                var.add(8).cast::<f64>().read_unaligned(),
                43_831.0 + 1.0 / 86_400.0
            );
            ft.write_unaligned(FILETIME::from_u64(u64::MAX));
            assert_eq!(InitVariantFromFileTime(ft, var), E_INVALIDARG);
            assert_eq!(pv_vt(var), VT_EMPTY);
            assert_eq!(var.add(8).cast::<f64>().read_unaligned(), 0.0);
            assert_eq!((raw[0], raw[33], raw[34]), (0xa5, 0xa5, 0xa5));
        }
    }

    #[test]
    fn date_to_unaligned_dos_and_filetime_roundtrip_with_invalid_flags() {
        unsafe {
            let mut date = [0u8; 24];
            let var = date.as_mut_ptr();
            let ft = FILETIME::from_u64(132_223_104_000_000_000); // 2020-01-01.
            assert_eq!(InitVariantFromFileTime(&ft, var), S_OK);
            let mut raw = [0u8; 13];
            let out = raw.as_mut_ptr().add(1).cast::<FILETIME>();
            assert_eq!(VariantToFileTime(var, 0, out), S_OK);
            assert_eq!(out.read_unaligned().to_u64(), ft.to_u64());
            assert_eq!(PropVariantToFileTime(var, 0, out), S_OK);
            assert_eq!(out.read_unaligned().to_u64(), ft.to_u64());
            assert_eq!(VariantToFileTime(var, 2, out), E_INVALIDARG);
            assert_eq!(out.read_unaligned().to_u64(), ft.to_u64());
            let dos_date = raw.as_mut_ptr().add(9).cast::<u16>();
            let dos_time = raw.as_mut_ptr().add(11).cast::<u16>();
            assert_eq!(VariantToDosDateTime(var, dos_date, dos_time), S_OK);
            assert_eq!(dos_date.read_unaligned(), (40 << 9) | (1 << 5) | 1);
            assert_eq!(dos_time.read_unaligned(), 0);
            assert_eq!(VariantToDosDateTime(var, null_mut(), dos_time), E_POINTER);
            assert_eq!(VariantClear(var), S_OK);
            assert_eq!(PropVariantToFileTime(var, 1, out), E_INVALIDARG);
            assert_eq!(out.read_unaligned().to_u64(), ft.to_u64());
        }
    }
}
