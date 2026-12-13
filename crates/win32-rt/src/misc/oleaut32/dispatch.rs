//! IDispatch default properties and dynamic Win64 calls.
//!
//! Adapted from Wine 12.0-rc2, dlls/oleaut32/{vartype.c,variant.c,typelib.c,thunks.c}
//! and dlls/oleaut32/oleaut32.spec. LGPL-2.1-or-later.
//! Copyright 1997 Marcus Meissner, 1998 Jean-Claude Cote, 1999 Rein Klazes,
//! 2000 Francois Jacques, 2001 Huw D M Davies for CodeWeavers, 2003 Jon Griffiths,
//! 2004 Alastair Bridgewater, 2005 Daniel Remenak and Robert Shearman for CodeWeavers,
//! 2006 Google (Benjamin Arai), 2013 Andrew Eikum for CodeWeavers,
//! 2019 and 2024 Alexandre Julliard.

use super::*;
use crate::kernel32::memory::inaccessible;
use crate::types::{E_INVALIDARG, E_NOTIMPL, S_OK};

const VARIANT_NOVALUEPROP: u16 = 1;
const DISPATCH_PROPERTYGET: u16 = 2;
const DISPID_VALUE: i32 = 0;

/// Resolve byte offsets in a Win64 vtable, including unaligned object and
/// table storage. The caller is responsible for supplying a valid signature.
unsafe fn vtable_method(obj: *mut c_void, offset: usize) -> Option<usize> {
    crate::misc::combase::interface::method(obj, offset / 8).ok()
}

/// Fetch a default value into a fresh VARIANT. Operators need the original
/// Invoke HRESULT. Var*FromDisp separately maps failed calls to TYPEMISMATCH.
pub(super) unsafe fn default_value(obj: *mut c_void, lcid: u32, out: *mut u8) -> i32 {
    if out.is_null() {
        return E_INVALIDARG;
    }
    VariantInit(out);
    let Some(invoke) = vtable_method(obj, 6 * 8) else {
        return DISP_E_TYPEMISMATCH;
    };
    let iid = crate::com::Guid::default();
    let mut params = [0u64; 3]; // DISPPARAMS: two pointers and two UINT counts
    let args = [
        obj as u64,
        DISPID_VALUE as u64,
        &iid as *const _ as u64,
        lcid as u64,
        DISPATCH_PROPERTYGET as u64,
        params.as_mut_ptr() as u64,
        out as u64,
        0, // EXCEPINFO*
        0, // puArgErr is a real ninth argument, including on reentrant calls.
    ];
    let Some(hr) = crate::call_guest9(invoke, args) else {
        log::warn!("oleaut32!IDispatch::Invoke needs a nine-slot callback dispatcher");
        return E_NOTIMPL;
    };
    hr as i32
}

thread_local! {
    // A default property can return another IDispatch, including itself.
    // Bound cyclic conversions, keeping reentrant callbacks free of locks.
    static PROPERTY_DEPTH: std::cell::Cell<u8> = const { std::cell::Cell::new(0) };
}

unsafe fn convert_default(
    obj: *mut c_void,
    lcid: u32,
    flags: u16,
    vt: u16,
    out: *mut u8,
) -> Result<(), i32> {
    if obj.is_null() {
        return Err(DISP_E_BADVARTYPE);
    }
    PROPERTY_DEPTH.with(|depth| {
        let level = depth.get();
        if level >= 8 {
            return Err(DISP_E_TYPEMISMATCH);
        }
        depth.set(level + 1);
        let mut value = [0u8; 24];
        let hr = if default_value(obj, lcid, value.as_mut_ptr()) < 0 {
            DISP_E_TYPEMISMATCH
        } else {
            VariantChangeTypeEx(out, value.as_ptr(), lcid, flags, vt)
        };
        VariantClear(value.as_mut_ptr());
        depth.set(level);
        if hr < 0 {
            Err(hr)
        } else {
            Ok(())
        }
    })
}

/// Entry from VariantChangeTypeEx, after resolving BYREF and handling QI.
pub(super) unsafe fn coerce_dispatch(
    obj: *mut c_void,
    lcid: u32,
    flags: u16,
    vt: u16,
    out: *mut u8,
) -> Result<(), i32> {
    if flags & VARIANT_NOVALUEPROP != 0 {
        return Err(DISP_E_TYPEMISMATCH);
    }
    // VARIANT_Coerce routes only the string-related flags to VarBstrFromDisp.
    let property_flags = match vt {
        VT_BSTR => variant_text_flags(flags) as u16,
        VT_I1 | VT_UI1 | VT_I2 | VT_UI2 | VT_I4 | VT_UI4 | VT_INT | VT_UINT | VT_I8 | VT_UI8
        | VT_R4 | VT_R8 | VT_DATE | VT_CY | VT_DECIMAL | VT_BOOL => 0,
        _ => return Err(DISP_E_TYPEMISMATCH),
    };
    convert_default(obj, lcid, property_flags, vt, out)
}

unsafe fn from_dispatch<T: Copy>(
    obj: *mut c_void,
    lcid: u32,
    flags: u16,
    vt: u16,
    out: *mut T,
) -> i32 {
    if obj.is_null() {
        return DISP_E_BADVARTYPE;
    }
    if out.is_null() || inaccessible(out as usize, std::mem::size_of::<T>(), true).is_some() {
        return E_INVALIDARG;
    }
    let mut converted = [0u8; 24];
    if let Err(hr) = convert_default(obj, lcid, flags, vt, converted.as_mut_ptr()) {
        return hr;
    }
    // DECIMAL occupies the first 16 bytes, including wReserved over the
    // VARTYPE. For BSTR this transfers ownership of the converted string.
    let offset = if vt == VT_DECIMAL { 0 } else { 8 };
    out.write_unaligned(converted.as_ptr().add(offset).cast::<T>().read_unaligned());
    S_OK
}

pub unsafe extern "win64" fn VarI1FromDisp(obj: *mut c_void, lcid: u32, out: *mut i8) -> i32 {
    from_dispatch(obj, lcid, 0, VT_I1, out)
}

pub unsafe extern "win64" fn VarUI1FromDisp(obj: *mut c_void, lcid: u32, out: *mut u8) -> i32 {
    from_dispatch(obj, lcid, 0, VT_UI1, out)
}

pub unsafe extern "win64" fn VarI2FromDisp(obj: *mut c_void, lcid: u32, out: *mut i16) -> i32 {
    from_dispatch(obj, lcid, 0, VT_I2, out)
}

pub unsafe extern "win64" fn VarUI2FromDisp(obj: *mut c_void, lcid: u32, out: *mut u16) -> i32 {
    from_dispatch(obj, lcid, 0, VT_UI2, out)
}

pub unsafe extern "win64" fn VarI4FromDisp(obj: *mut c_void, lcid: u32, out: *mut i32) -> i32 {
    from_dispatch(obj, lcid, 0, VT_I4, out)
}

pub unsafe extern "win64" fn VarUI4FromDisp(obj: *mut c_void, lcid: u32, out: *mut u32) -> i32 {
    from_dispatch(obj, lcid, 0, VT_UI4, out)
}

pub unsafe extern "win64" fn VarI8FromDisp(obj: *mut c_void, lcid: u32, out: *mut i64) -> i32 {
    from_dispatch(obj, lcid, 0, VT_I8, out)
}

pub unsafe extern "win64" fn VarUI8FromDisp(obj: *mut c_void, lcid: u32, out: *mut u64) -> i32 {
    from_dispatch(obj, lcid, 0, VT_UI8, out)
}

pub unsafe extern "win64" fn VarR4FromDisp(obj: *mut c_void, lcid: u32, out: *mut f32) -> i32 {
    from_dispatch(obj, lcid, 0, VT_R4, out)
}

pub unsafe extern "win64" fn VarR8FromDisp(obj: *mut c_void, lcid: u32, out: *mut f64) -> i32 {
    from_dispatch(obj, lcid, 0, VT_R8, out)
}

pub unsafe extern "win64" fn VarDateFromDisp(obj: *mut c_void, lcid: u32, out: *mut f64) -> i32 {
    from_dispatch(obj, lcid, 0, VT_DATE, out)
}

pub unsafe extern "win64" fn VarCyFromDisp(obj: *mut c_void, lcid: u32, out: *mut i64) -> i32 {
    from_dispatch(obj, lcid, 0, VT_CY, out)
}

pub unsafe extern "win64" fn VarBoolFromDisp(obj: *mut c_void, lcid: u32, out: *mut i16) -> i32 {
    from_dispatch(obj, lcid, 0, VT_BOOL, out)
}

pub unsafe extern "win64" fn VarDecFromDisp(obj: *mut c_void, lcid: u32, out: *mut u8) -> i32 {
    from_dispatch(obj, lcid, 0, VT_DECIMAL, out.cast::<[u8; 16]>())
}

pub unsafe extern "win64" fn VarBstrFromDisp(
    obj: *mut c_void,
    lcid: u32,
    flags: u32,
    out: *mut *mut u16,
) -> i32 {
    from_dispatch(obj, lcid, flags as u16, VT_BSTR, out)
}

const CC_CDECL: i32 = 1;
const CC_STDCALL: i32 = 4;
const VT_HRESULT: u16 = 25;

/// Win64 DispCallFunc. The caller supplies a raw ABI description. No coercion
/// or reversal of arguments takes place, and prgvt overrides each VARIANT's vt.
pub unsafe extern "win64" fn DispCallFunc(
    instance: *mut c_void,
    offset: usize,
    convention: i32,
    ret: u16,
    count: u32,
    types: *const u16,
    values: *const *const u8,
    result: *mut u8,
) -> i32 {
    if !matches!(convention, CC_CDECL | CC_STDCALL) || ret == VT_HRESULT || result.is_null() {
        return E_INVALIDARG;
    }
    let count = count as usize;
    let indirect = matches!(ret, VT_VARIANT | VT_DECIMAL);
    let implicit = usize::from(!instance.is_null()) + usize::from(indirect);
    let mut args = [0u64; 12];
    if count > args.len() - implicit {
        // Never truncate the guest's call frame.
        log::warn!(
            "oleaut32!DispCallFunc: {} Win64 argument slots exceed the bridge limit of {}",
            count + implicit,
            args.len()
        );
        return E_NOTIMPL;
    }
    if inaccessible(result as usize, 24, true).is_some()
        || (count != 0
            && (types.is_null()
                || values.is_null()
                || inaccessible(types as usize, count * 2, false).is_some()
                || inaccessible(values as usize, count * 8, false).is_some()))
    {
        return E_INVALIDARG;
    }

    let target = if instance.is_null() {
        let Ok(function) = crate::misc::combase::interface::validate_function(offset) else {
            return E_INVALIDARG;
        };
        function
    } else {
        let Some(method) = vtable_method(instance, offset) else {
            return E_INVALIDARG;
        };
        args[0] = instance as u64;
        method
    };
    if indirect {
        // Hidden return buffer in RCX for a function, RDX after 'this' for
        // a method. The callee can observe the caller's previous result.
        args[implicit - 1] = result as u64;
    }

    let mut uses_xmm = matches!(ret, VT_R4 | VT_R8 | VT_DATE);
    for i in 0..count {
        let vt = types.add(i).read_unaligned();
        let arg = values.add(i).read_unaligned();
        let pos = implicit + i;
        if arg.is_null() || inaccessible(arg as usize, 24, false).is_some() {
            return E_INVALIDARG;
        }
        uses_xmm |= pos < 4 && matches!(vt, VT_R4 | VT_R8 | VT_DATE);
        args[pos] = match vt {
            VT_VARIANT | VT_DECIMAL => arg as u64,
            // Sign-extend VARIANT_BOOL for callees expecting a 32-bit BOOL.
            VT_BOOL => arg.add(8).cast::<i16>().read_unaligned() as u64,
            // This includes VT_EMPTY and raw pointer values such as VT_BYREF.
            _ => arg.add(8).cast::<u64>().read_unaligned(),
        };
    }

    let [a, b, c, d, e, f, g, h, i, j, k, _] = args;
    let slots = implicit + count;
    let (rax, xmm0) = if slots > 8 {
        if uses_xmm {
            log::warn!("oleaut32!DispCallFunc: no XMM dispatcher for a {slots}-slot call");
            return E_NOTIMPL;
        }
        // In native embeddings preserve exact arity, including trailing nulls.
        let raw = match slots {
            9 => crate::call_guest9(target, [a, b, c, d, e, f, g, h, i]),
            10 => crate::call_guest10(target, [a, b, c, d, e, f, g, h, i, j]),
            11 => crate::call_guest11(target, [a, b, c, d, e, f, g, h, i, j, k]),
            12 => crate::call_guest12(target, args),
            _ => return E_NOTIMPL,
        };
        let Some(rax) = raw else {
            log::warn!("oleaut32!DispCallFunc: no dispatcher for a {slots}-slot call");
            return E_NOTIMPL;
        };
        (rax, 0)
    } else if uses_xmm {
        // On ARM64 a translated Win64 XMM call requires the XMM dispatcher.
        // The native integer fallback cannot return a floating-point result.
        if !crate::has_guest_xmm_dispatcher()
            && (cfg!(target_arch = "aarch64") || crate::has_guest_dispatcher())
        {
            log::warn!("oleaut32!DispCallFunc: missing Win64 XMM dispatcher");
            return E_NOTIMPL;
        }
        let xmm = [a as u128, b as u128, c as u128, d as u128];
        crate::call_guest8_xmm(target, a, b, c, d, e, f, g, h, xmm)
    } else {
        (crate::call_guest8(target, a, b, c, d, e, f, g, h), 0)
    };

    match ret {
        VT_VARIANT => return S_OK, // The returned VARIANT already has its own tag.
        VT_DECIMAL => {}
        VT_R4 => result.add(8).cast::<u32>().write_unaligned(xmm0 as u32),
        VT_R8 | VT_DATE => result.add(8).cast::<u64>().write_unaligned(xmm0 as u64),
        _ => result.add(8).cast::<u64>().write_unaligned(rax),
    }
    result.cast::<u16>().write_unaligned(ret);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct Property {
        table: *const usize,
        lcid: u32,
        calls: u32,
        refs: u32,
        status: i32,
        value: [u8; 24],
    }

    fn variant(vt: u16, bits: u64) -> [u8; 24] {
        let mut v = [0; 24];
        v[..2].copy_from_slice(&vt.to_le_bytes());
        v[8..16].copy_from_slice(&bits.to_le_bytes());
        v
    }

    unsafe extern "win64" fn add_ref(this: *mut Property) -> u32 {
        let mut p = this.read_unaligned();
        p.refs += 1;
        this.write_unaligned(p);
        p.refs
    }

    unsafe extern "win64" fn release(this: *mut Property) -> u32 {
        let mut p = this.read_unaligned();
        p.refs = p.refs.wrapping_sub(1);
        this.write_unaligned(p);
        p.refs
    }

    unsafe extern "win64" fn invoke(
        this: *mut Property,
        id: i32,
        iid: *const crate::com::Guid,
        lcid: u32,
        flags: u16,
        params: *const [u64; 3],
        result: *mut u8,
        exception: *mut u8,
        arg_error: *mut u32,
    ) -> i32 {
        let mut p = this.read_unaligned();
        if id != 0
            || crate::com::read_guid(iid) != Some(crate::com::Guid::default())
            || lcid != p.lcid
            || flags != 2
            || params.is_null()
            || params.read_unaligned() != [0; 3]
            || result.is_null()
            || result.cast::<u16>().read_unaligned() != VT_EMPTY
            || !exception.is_null()
            || !arg_error.is_null()
        {
            return E_INVALIDARG;
        }
        p.calls += 1;
        this.write_unaligned(p);
        if p.status < 0 {
            return p.status;
        }
        let hr = VariantCopy(result, p.value.as_ptr());
        if hr < 0 {
            hr
        } else {
            p.status
        }
    }

    fn property(vt: u16, bits: u64) -> Property {
        static VTBL: std::sync::OnceLock<[usize; 7]> = std::sync::OnceLock::new();
        Property {
            table: crate::com::register_vtable_once(&VTBL, || {
                [
                    0,
                    add_ref as *const () as usize,
                    release as *const () as usize,
                    0,
                    0,
                    0,
                    invoke as *const () as usize,
                ]
            }),
            lcid: 0x0409,
            calls: 0,
            refs: 1,
            status: S_OK,
            value: variant(vt, bits),
        }
    }

    fn check_export(name: &str, ordinal: u16, expected: *const ()) {
        assert_eq!(
            crate::lookup("oleaut32.dll", name),
            Some(expected),
            "{name}"
        );
        assert_eq!(
            crate::lookup_ordinal("oleaut32.dll", ordinal),
            Some(expected),
            "#{ordinal}"
        );
    }

    #[test]
    fn typed_conversions_invoke_default_property_and_write_exact_widths() {
        unsafe {
            let mut object = [0u8; std::mem::size_of::<Property>() + 1];
            let p = object.as_mut_ptr().add(1).cast::<Property>();
            p.write_unaligned(property(VT_I4, 42));
            let obj = p.cast::<c_void>();
            macro_rules! scalar {
                ($name:ident, $ord:expr, $ty:ty, $expected:expr) => {{
                    let entry: unsafe extern "win64" fn(*mut c_void, u32, *mut $ty) -> i32 = $name;
                    check_export(stringify!($name), $ord, entry as *const ());
                    let mut buffer = [0x55u8; std::mem::size_of::<$ty>() + 2];
                    let value = buffer.as_mut_ptr().add(1).cast::<$ty>();
                    assert_eq!(entry(obj, 0x409, value), S_OK, stringify!($name));
                    assert_eq!(value.read_unaligned(), $expected);
                    assert_eq!((buffer[0], buffer[buffer.len() - 1]), (0x55, 0x55));
                }};
            }
            scalar!(VarI1FromDisp, 252, i8, 42);
            scalar!(VarUI1FromDisp, 137, u8, 42);
            scalar!(VarI2FromDisp, 55, i16, 42);
            scalar!(VarUI2FromDisp, 265, u16, 42);
            scalar!(VarI4FromDisp, 65, i32, 42);
            scalar!(VarUI4FromDisp, 278, u32, 42);
            scalar!(VarI8FromDisp, 340, i64, 42);
            scalar!(VarUI8FromDisp, 436, u64, 42);
            scalar!(VarR4FromDisp, 75, f32, 42.0);
            scalar!(VarR8FromDisp, 85, f64, 42.0);
            scalar!(VarDateFromDisp, 95, f64, 42.0);
            scalar!(VarCyFromDisp, 105, i64, 420_000);
            scalar!(VarBoolFromDisp, 126, i16, -1);

            let dec: unsafe extern "win64" fn(*mut c_void, u32, *mut u8) -> i32 = VarDecFromDisp;
            check_export("VarDecFromDisp", 198, dec as *const ());
            let mut bytes = [0xa5; 18];
            let out = bytes.as_mut_ptr().add(1);
            assert_eq!(dec(obj, 0x409, out), S_OK);
            assert_eq!(out.cast::<u64>().read_unaligned(), VT_DECIMAL as u64);
            assert_eq!(out.add(8).cast::<u64>().read_unaligned(), 42);
            assert_eq!((bytes[0], bytes[17]), (0xa5, 0xa5));

            let bstr: unsafe extern "win64" fn(*mut c_void, u32, u32, *mut *mut u16) -> i32 =
                VarBstrFromDisp;
            check_export("VarBstrFromDisp", 115, bstr as *const ());
            assert_eq!(bstr(obj, 0x409, 0, out.cast()), S_OK);
            let text = out.cast::<*mut u16>().read_unaligned();
            assert_eq!(crate::strings::from_wide(text), "42");
            SysFreeString(text);
            assert_eq!(p.read_unaligned().calls, 15);
        }
    }

    #[test]
    fn dispatch_errors_byref_locale_and_recursion_preserve_ownership() {
        unsafe {
            let mut p = property(VT_I4, 300);
            let obj = std::ptr::addr_of_mut!(p).cast::<c_void>();
            let mut byte = 23;
            assert_eq!(
                VarUI1FromDisp(null_mut(), 0x409, &mut byte),
                DISP_E_BADVARTYPE
            );
            assert_eq!(VarUI1FromDisp(obj, 0x409, null_mut()), E_INVALIDARG);
            assert_eq!(p.calls, 0);
            assert_eq!(VarUI1FromDisp(obj, 0x409, &mut byte), DISP_E_OVERFLOW);
            p.status = E_OUTOFMEMORY;
            let mut temp = [0u8; 24];
            assert_eq!(default_value(obj, 0x409, temp.as_mut_ptr()), E_OUTOFMEMORY);
            assert_eq!(VarUI1FromDisp(obj, 0x409, &mut byte), DISP_E_TYPEMISMATCH);
            assert_eq!((byte, p.calls), (23, 3));

            let byref = variant(VT_BYREF | VT_DISPATCH, std::ptr::addr_of!(obj) as u64);
            let dst = temp.as_mut_ptr();
            assert_eq!(
                VariantChangeTypeEx(dst, byref.as_ptr(), 0x409, 1, VT_R8),
                DISP_E_TYPEMISMATCH
            );
            assert_eq!((p.calls, p.refs), (3, 1));
            p.status = 1; // S_FALSE is still a successful Invoke.
            p.lcid = 0x407;
            let source = SysAllocString(crate::strings::to_wide_z("12,5").as_ptr());
            p.value = variant(VT_BSTR, source as u64);
            assert_eq!(
                VariantChangeTypeEx(dst, byref.as_ptr(), 0x407, 0, VT_R8),
                S_OK
            );
            assert_eq!(dst.add(8).cast::<f64>().read_unaligned(), 12.5);
            let mut text = null_mut();
            assert_eq!(VarBstrFromDisp(obj, 0x407, 0, &mut text), S_OK);
            assert_ne!(text, source);
            assert_eq!(crate::strings::from_wide(text), "12,5");
            SysFreeString(text);
            SysFreeString(source);
            assert_eq!((p.calls, p.refs), (5, 1));

            p.value = variant(VT_DISPATCH, obj as u64);
            assert_eq!(VarUI1FromDisp(obj, 0x407, &mut byte), DISP_E_TYPEMISMATCH);
            assert_eq!((byte, p.refs), (23, 1));
            p.value = variant(VT_I4, 17);
            assert_eq!(VarUI1FromDisp(obj, 0x407, &mut byte), S_OK);
            assert_eq!((byte, p.refs), (17, 1));
        }
    }

    #[test]
    fn unary_operators_fetch_one_property_and_release_in_place_only_on_success() {
        type Unary = unsafe extern "win64" fn(*const u8, *mut u8) -> i32;
        unsafe {
            let mut p = property(VT_I4, (-42i32) as u32 as u64);
            p.lcid = 0x0400;
            let mut input = variant(VT_DISPATCH, std::ptr::addr_of_mut!(p) as u64);
            let mut output = [0u8; 24];
            let src = input.as_mut_ptr();
            let dst = output.as_mut_ptr();
            for (name, ordinal, op, expect) in [
                ("VarAbs", 168, VarAbs as Unary, 42),
                ("VarNeg", 173, VarNeg as Unary, 42),
                ("VarNot", 174, VarNot as Unary, 41),
            ] {
                check_export(name, ordinal, op as *const ());
                assert_eq!(op(src, dst), S_OK);
                assert_eq!(output, variant(VT_I4, expect));
            }
            p.value = variant(VT_R8, (-3.75f64).to_bits());
            for (name, ordinal, op, expect) in [
                ("VarFix", 169, VarFix as Unary, -3.0f64),
                ("VarInt", 172, VarInt as Unary, -4.0f64),
            ] {
                check_export(name, ordinal, op as *const ());
                assert_eq!(op(src, dst), S_OK);
                assert_eq!(output, variant(VT_R8, expect.to_bits()));
            }
            let round: unsafe extern "win64" fn(*const u8, i32, *mut u8) -> i32 = VarRound;
            check_export("VarRound", 175, round as *const ());
            assert_eq!(round(src, 1, dst), S_OK);
            assert_eq!(output, variant(VT_R8, (-3.8f64).to_bits()));
            assert_eq!((p.calls, p.refs), (6, 1));

            p.value = input;
            assert_eq!(VarAbs(src, dst), DISP_E_TYPEMISMATCH);
            assert_eq!((p.calls, p.refs), (7, 1));
            p.status = E_OUTOFMEMORY;
            let saved = input;
            assert_eq!(VarNeg(src, src), E_OUTOFMEMORY);
            assert_eq!(input, saved);
            assert_eq!((p.calls, p.refs), (8, 1));
            p.status = S_OK;
            p.value = variant(VT_I4, 5);
            assert_eq!(VarNeg(src, src), S_OK);
            assert_eq!(input, variant(VT_I4, (-5i32) as u32 as u64));
            assert_eq!((p.calls, p.refs), (9, 0));
        }
    }

    #[test]
    fn binary_operators_resolve_both_properties_and_preserve_invoke_errors() {
        type Binary = unsafe extern "win64" fn(*const u8, *const u8, *mut u8) -> i32;
        unsafe {
            let cat: Binary = VarCat;
            let idiv: Binary = VarIdiv;
            check_export("VarCat", 318, cat as *const ());
            check_export("VarIdiv", 153, idiv as *const ());
            let mut a = property(VT_I4, 37);
            let mut b = property(VT_I4, 5);
            a.lcid = 0x0400;
            b.lcid = 0x0400;
            let mut left = variant(VT_DISPATCH, std::ptr::addr_of_mut!(a) as u64);
            let mut right = variant(VT_DISPATCH, std::ptr::addr_of_mut!(b) as u64);
            let mut result = [0u8; 24];
            let l = left.as_mut_ptr();
            let r = right.as_mut_ptr();
            let dst = result.as_mut_ptr();
            assert_eq!(cat(l, r, dst), S_OK);
            assert_eq!(dst.cast::<u16>().read_unaligned(), VT_BSTR);
            assert_eq!(
                crate::strings::from_wide(dst.add(8).cast::<*mut u16>().read_unaligned()),
                "375"
            );
            VariantClear(dst);
            assert_eq!(idiv(l, r, dst), S_OK);
            assert_eq!(result, variant(VT_I4, 7));
            assert_eq!((a.calls, b.calls, a.refs, b.refs), (2, 2, 1, 1));

            b.status = E_OUTOFMEMORY;
            assert_eq!(cat(l, r, dst), E_OUTOFMEMORY);
            assert_eq!(dst.cast::<u16>().read_unaligned(), VT_EMPTY);
            assert_eq!(idiv(l, r, l), E_OUTOFMEMORY);
            assert_eq!(l.cast::<u16>().read_unaligned(), VT_DISPATCH);
            assert_eq!((a.refs, b.refs), (1, 1));
            b.status = S_OK;
            assert_eq!(idiv(l, r, l), S_OK);
            assert_eq!(left, variant(VT_I4, 7));
            assert_eq!(cat(l, r, r), S_OK);
            assert_eq!(r.cast::<u16>().read_unaligned(), VT_BSTR);
            assert_eq!(
                crate::strings::from_wide(r.add(8).cast::<*mut u16>().read_unaligned()),
                "75"
            );
            VariantClear(r);
            assert_eq!((a.refs, b.refs), (0, 0));
        }
    }

    type Call = unsafe extern "win64" fn(
        *mut c_void,
        usize,
        i32,
        u16,
        u32,
        *const u16,
        *const *const u8,
        *mut u8,
    ) -> i32;

    unsafe extern "win64" fn method(
        this: *const usize,
        out: *mut u8,
        boolean: u64,
        small: u64,
        number: *const u8,
        other: *const u8,
        empty: u64,
        byref: u64,
    ) -> u64 {
        let valid = this.add(1).read_unaligned() == 77
            && out.cast::<u16>().read_unaligned() == VT_I2
            && boolean == u64::MAX
            && small == 0x5555_5555_5555_1234
            && number.add(8).cast::<u64>().read_unaligned() == 9900
            && other.cast::<u16>().read_unaligned() == VT_DATE
            && empty == 98
            && byref == 0x1234_5678;
        let result = variant(VT_UI4, if valid { 4321 } else { 0 });
        out.cast::<[u8; 24]>().write_unaligned(result);
        out as u64
    }

    #[test]
    fn call_func_uses_unaligned_vtable_sret_and_raw_argument_slots() {
        unsafe {
            let call: Call = DispCallFunc;
            check_export("DispCallFunc", 146, call as *const ());
            let mut table = [0u8; 33];
            let vt = table.as_mut_ptr().add(1).cast::<usize>();
            vt.add(3).write_unaligned(method as *const () as usize);
            let mut obj = [0u8; 17];
            let this = obj.as_mut_ptr().add(1).cast::<usize>();
            this.write_unaligned(vt as usize);
            this.add(1).write_unaligned(77);

            let mut inputs = [0u8; 145];
            let mut type_buf = [0u8; 13];
            let mut ptr_buf = [0u8; 49];
            let types = type_buf.as_mut_ptr().add(1).cast::<u16>();
            let ptrs = ptr_buf.as_mut_ptr().add(1).cast::<*const u8>();
            for (i, (ty, val)) in [
                (VT_BOOL, variant(VT_I4, 0x1234_ffff)),
                (VT_I2, variant(VT_I2, 0x5555_5555_5555_1234)),
                (VT_DECIMAL, variant(VT_DECIMAL, 9900)),
                (VT_VARIANT, variant(VT_DATE, 0)),
                (VT_EMPTY, variant(VT_EMPTY, 98)),
                (VT_BYREF | VT_BOOL, variant(VT_BYREF | VT_BOOL, 0x1234_5678)),
            ]
            .into_iter()
            .enumerate()
            {
                let ptr = inputs.as_mut_ptr().add(1 + i * 24);
                ptr.cast::<[u8; 24]>().write_unaligned(val);
                types.add(i).write_unaligned(ty);
                ptrs.add(i).write_unaligned(ptr);
            }
            let mut out = [0xfdu8; 26];
            let dst = out.as_mut_ptr().add(1);
            dst.cast::<u16>().write_unaligned(VT_I2);
            assert_eq!(
                call(this.cast(), 24, CC_STDCALL, VT_VARIANT, 6, types, ptrs, dst),
                S_OK
            );
            assert_eq!(
                dst.cast::<[u8; 24]>().read_unaligned(),
                variant(VT_UI4, 4321)
            );
            assert_eq!((out[0], out[25]), (0xfd, 0xfd));
        }
    }

    unsafe extern "win64" fn optional_variant(value: *const u8) -> u64 {
        if value.is_null() {
            29
        } else {
            value.add(8).cast::<u64>().read_unaligned()
        }
    }

    #[test]
    fn call_func_preserves_explicit_null_for_optional_variant_pointer() {
        unsafe {
            let ty = VT_BYREF | VT_VARIANT;
            let value = variant(VT_I4, 73);
            for (pointer, expected) in [(0, 29), (value.as_ptr() as u64, 73)] {
                let arg = variant(ty, pointer);
                let mut out = [0xa5; 24];
                let call: Call = DispCallFunc;
                assert_eq!(
                    call(
                        null_mut(),
                        optional_variant as *const () as usize,
                        CC_STDCALL,
                        VT_UI8,
                        1,
                        &ty,
                        &arg.as_ptr(),
                        out.as_mut_ptr()
                    ),
                    S_OK
                );
                assert_eq!(out.as_ptr().cast::<u16>().read_unaligned(), VT_UI8);
                assert_eq!(out.as_ptr().add(8).cast::<u64>().read_unaligned(), expected);
            }
        }
    }

    unsafe extern "win64" fn ninth(
        a: u64,
        b: u64,
        c: u64,
        d: u64,
        e: u64,
        f: u64,
        g: u64,
        h: u64,
        i: u64,
    ) -> u64 {
        (a + b + c + d + e + f + g + h) ^ i
    }

    unsafe extern "win64" fn twelfth(
        a: u64,
        b: u64,
        c: u64,
        d: u64,
        e: u64,
        f: u64,
        g: u64,
        h: u64,
        i: u64,
        j: u64,
        k: u64,
        l: u64,
    ) -> u64 {
        a + b + c + d + e + f + g + h + i + j + k + l
    }

    #[test]
    fn call_func_wide_slots_and_unsupported_calls_leave_result_intact() {
        unsafe {
            let target = ninth as *const () as usize;
            let values: [[u8; 24]; 12] = std::array::from_fn(|i| variant(VT_I8, 1 << i));
            let ptrs = values.each_ref().map(|arg| arg.as_ptr());
            let mut types = [VT_I8; 12];
            let mut result = [0xa7u8; 24];
            let dst = result.as_mut_ptr();
            let call = |cc, ret, count| {
                DispCallFunc(
                    null_mut(),
                    target,
                    cc,
                    ret,
                    count,
                    types.as_ptr(),
                    ptrs.as_ptr(),
                    dst,
                )
            };
            assert_eq!(call(CC_CDECL, VT_UI8, 9), S_OK);
            assert_eq!(dst.cast::<u16>().read_unaligned(), VT_UI8);
            assert_eq!(dst.add(8).cast::<u64>().read_unaligned(), 511);
            assert_eq!(
                DispCallFunc(
                    null_mut(),
                    twelfth as *const () as usize,
                    CC_STDCALL,
                    VT_I8,
                    12,
                    types.as_ptr(),
                    ptrs.as_ptr(),
                    dst
                ),
                S_OK
            );
            assert_eq!(dst.cast::<u16>().read_unaligned(), VT_I8);
            assert_eq!(dst.add(8).cast::<u64>().read_unaligned(), 4095);
            let saved = result;
            assert_eq!(call(CC_CDECL, VT_HRESULT, 9), E_INVALIDARG);
            assert_eq!(call(2, VT_UI8, 9), E_INVALIDARG);
            assert_eq!(call(CC_CDECL, VT_UI8, u32::MAX), E_NOTIMPL);
            assert_eq!(call(CC_CDECL, VT_VARIANT, 12), E_NOTIMPL);
            assert_eq!(call(CC_CDECL, VT_R4, 9), E_NOTIMPL);
            types[0] = VT_R4;
            assert_eq!(
                DispCallFunc(
                    null_mut(),
                    target,
                    CC_STDCALL,
                    VT_I8,
                    9,
                    types.as_ptr(),
                    ptrs.as_ptr(),
                    dst
                ),
                E_NOTIMPL
            );
            assert_eq!(
                DispCallFunc(
                    null_mut(),
                    target,
                    CC_STDCALL,
                    VT_I8,
                    1,
                    null(),
                    null(),
                    dst
                ),
                E_INVALIDARG
            );
            assert_eq!(
                DispCallFunc(null_mut(), 0, CC_STDCALL, VT_EMPTY, 0, null(), null(), dst),
                E_INVALIDARG
            );
            assert_eq!(result, saved);
        }
    }

    #[test]
    fn call_func_uses_positional_xmm_and_reads_floating_return_bits() {
        unsafe fn bridge(
            target: u64,
            a: u64,
            b: u64,
            c: u64,
            d: u64,
            e: u64,
            f: u64,
            g: u64,
            h: u64,
            xmm: [u128; 4],
        ) -> (u64, u128) {
            assert_eq!(target, ninth as *const () as u64);
            assert_eq!(
                [a, b, c, d, e, f, g, h],
                [
                    3,
                    1.5f32.to_bits() as u64,
                    2.25f64.to_bits(),
                    4,
                    7.25f64.to_bits(),
                    0,
                    0,
                    0
                ]
            );
            assert_eq!(xmm, [a as u128, b as u128, c as u128, d as u128]);
            (123, 18.25f64.to_bits() as u128)
        }
        let _guard = crate::tests::install_test_guest_xmm_dispatcher(Some(bridge));
        let args = [
            variant(VT_I4, 3),
            variant(VT_R4, 1.5f32.to_bits() as u64),
            variant(VT_DATE, 2.25f64.to_bits()),
            variant(VT_I4, 4),
            variant(VT_R8, 7.25f64.to_bits()),
        ];
        let ptrs = args.each_ref().map(|a| a.as_ptr());
        let types = [VT_I4, VT_R4, VT_DATE, VT_I4, VT_R8];
        let mut result = [0; 24];
        unsafe {
            let hr = DispCallFunc(
                null_mut(),
                ninth as *const () as usize,
                CC_STDCALL,
                VT_R8,
                5,
                types.as_ptr(),
                ptrs.as_ptr(),
                result.as_mut_ptr(),
            );
            assert_eq!(hr, S_OK);
        }
        assert_eq!(result, variant(VT_R8, 18.25f64.to_bits()));
    }
}
