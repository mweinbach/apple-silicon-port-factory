//! Runtime invocation of Win64 virtual methods described by FUNCDESC.
//! Adapted from Wine 12.0-rc2 dlls/oleaut32/typelib.c (ITypeInfo_fnInvoke,
//! typedescvt_to_variantvt) and include/oaidl.idl. Copyright 1997 Marcus
//! Meissner, 1999 Rein Klazes, 2000 Francois Jacques, 2001 Huw D M Davies,
//! 2004 Alastair Bridgewater, 2005 Robert Shearman for CodeWeavers, 2013
//! Andrew Eikum for CodeWeavers. LGPL-2.1-or-later.

use super::*;
use crate::com::{com_call_qi, com_call_release, com_call_slot, Guid, IID_IDispatch, IID_IUnknown};
use crate::kernel32::memory::inaccessible;
use crate::misc::combase::interface::method;
use crate::types::{E_INVALIDARG, E_NOINTERFACE, E_NOTIMPL, E_POINTER, S_OK};
use std::ptr::null_mut;

// DispCallFunc accepts up to twelve integer slots, including this.
const MAX_PARAMS: usize = 11;
const VT_HRESULT: u16 = 25;
const VT_PTR: u16 = 26;
const DISP_E_MEMBERNOTFOUND: i32 = 0x8002_0003_u32 as i32;
const DISP_E_NONAMEDARGS: i32 = 0x8002_0007_u32 as i32;
const DISP_E_EXCEPTION: i32 = 0x8002_0009_u32 as i32;
const DISP_E_BADPARAMCOUNT: i32 = 0x8002_000e_u32 as i32;
const DISPID_PROPERTYPUT: i32 = -3;
const FIN: u16 = 1;
const FOUT: u16 = 2;
const FLCID: u16 = 4;
const FRETVAL: u16 = 8;
const FOPT: u16 = 16;
const FHASDEFAULT: u16 = 32;

#[repr(align(8))]
#[derive(Default)]
struct OwnedVariant([u8; 24]);

impl Drop for OwnedVariant {
    fn drop(&mut self) {
        unsafe {
            VariantClear(self.0.as_mut_ptr());
        }
    }
}

impl OwnedVariant {
    fn vt(&self) -> u16 {
        u16::from_le_bytes([self.0[0], self.0[1]])
    }

    fn tag(&mut self, vt: u16) {
        self.0[..2].copy_from_slice(&vt.to_le_bytes());
    }

    // A BYREF slot stores the address of the native payload. DECIMAL and
    // VARIANT are themselves the entire payload, beginning at byte zero.
    unsafe fn reference(&mut self, value: &mut Self, base: u16) {
        self.tag(base | VT_BYREF);
        let start = if matches!(base, VT_VARIANT | VT_DECIMAL) {
            0
        } else {
            8
        };
        self.0
            .as_mut_ptr()
            .add(8)
            .cast::<*mut u8>()
            .write_unaligned(value.0.as_mut_ptr().add(start));
    }

    unsafe fn take_into(&mut self, result: *mut u8) -> i32 {
        if result.is_null() {
            return S_OK;
        }
        let hr = VariantClear(result);
        if hr < 0 {
            return hr;
        }
        std::ptr::copy_nonoverlapping(self.0.as_ptr(), result, 24);
        self.tag(VT_EMPTY);
        S_OK
    }

    unsafe fn convert(&mut self, src: *const u8, target: u16, lcid: u32) -> i32 {
        if target == VT_VARIANT {
            VariantCopy(self.0.as_mut_ptr(), src)
        } else {
            VariantChangeTypeEx(self.0.as_mut_ptr(), src, lcid, 0, target)
        }
    }

    // A VT_UNKNOWN or VT_DISPATCH names only a base interface. A method
    // declared to take IFoo* needs the possibly different address returned
    // by QI(IID_IFoo). Keep that reference in a private VARIANT until
    // invocation finishes, including failures in later arguments.
    unsafe fn narrow(&mut self, mut src: *const u8, target: u16, iid: &Guid) -> Result<(), i32> {
        if !matches!(target, VT_UNKNOWN | VT_DISPATCH) {
            return Err(E_INVALIDARG);
        }
        for _ in 0..16 {
            if src.is_null() || inaccessible(src as usize, 24, false).is_some() {
                return Err(E_INVALIDARG);
            }
            let vt = src.cast::<u16>().read_unaligned();
            let payload = src.add(8);
            if vt == (VT_VARIANT | VT_BYREF) {
                src = payload.cast::<*const u8>().read_unaligned();
                continue;
            }
            let base = vt & !VT_BYREF;
            if !matches!(base, VT_UNKNOWN | VT_DISPATCH) {
                return Err(DISP_E_TYPEMISMATCH);
            }
            let slot = if vt & VT_BYREF != 0 {
                let p = payload.cast::<*const *mut c_void>().read_unaligned();
                if p.is_null() || inaccessible(p as usize, 8, false).is_some() {
                    return Err(E_INVALIDARG);
                }
                p
            } else {
                payload.cast::<*mut c_void>()
            };
            let mut object = slot.read_unaligned();
            self.tag(target);
            if object.is_null() {
                return Ok(());
            }
            let mut converted = OwnedVariant::default();
            if base != target {
                let base_iid = if target == VT_UNKNOWN {
                    IID_IUnknown
                } else {
                    IID_IDispatch
                };
                object = converted
                    .query(object, target, &base_iid)
                    .map_err(|_| DISP_E_TYPEMISMATCH)?;
            }
            self.query(object, target, iid)?;
            return Ok(());
        }
        Err(E_INVALIDARG)
    }

    unsafe fn query(
        &mut self,
        object: *mut c_void,
        target: u16,
        iid: &Guid,
    ) -> Result<*mut c_void, i32> {
        method(object, 0)?;
        let mut narrowed = null_mut();
        let hr = com_call_qi(object, iid, &mut narrowed);
        if hr < 0 {
            return Err(hr);
        }
        if narrowed.is_null() {
            return Err(E_NOINTERFACE);
        }
        method(narrowed, 2).map_err(|_| E_POINTER)?;
        self.tag(target);
        self.0
            .as_mut_ptr()
            .add(8)
            .cast::<*mut c_void>()
            .write_unaligned(narrowed);
        Ok(narrowed)
    }
}

unsafe fn variant_type(mut desc: *const u8, returning: bool) -> Result<u16, i32> {
    let mut modifiers = 0;
    // TYPEDESC has a pointer-sized union and a VARTYPE at byte 8. Only
    // one pointer indirection and one SAFEARRAY level are representable.
    loop {
        if desc.is_null() || inaccessible(desc as usize, 16, false).is_some() {
            return Err(E_INVALIDARG);
        }
        let mut vt = desc.add(8).cast::<u16>().read_unaligned();
        match vt {
            VT_VOID if returning && modifiers == 0 => return Ok(VT_EMPTY),
            VT_PTR if modifiers == 0 => modifiers |= VT_BYREF,
            VT_SAFEARRAY if modifiers & VT_ARRAY == 0 => modifiers |= VT_ARRAY,
            _ => {
                vt = match vt {
                    VT_HRESULT => VT_ERROR,
                    VT_INT => VT_I4,
                    VT_UINT => VT_UI4,
                    // User-defined aliases and interfaces need a type-library
                    // reference resolver before a safe ABI can be chosen.
                    29 => return Err(E_NOTIMPL),
                    _ => vt,
                };
                if vt & modifiers != 0
                    || vt & VT_TYPEMASK >= VT_VOID
                    || variant_validate_type(vt | modifiers) != S_OK
                {
                    return Err(DISP_E_BADVARTYPE);
                }
                return Ok(vt | modifiers);
            }
        }
        desc = desc.cast::<*const u8>().read_unaligned();
    }
}

unsafe fn report_exception(exception: *mut u8, scode: i32) {
    if exception.is_null() {
        return;
    }
    // EXCEPINFO is an out parameter. Only populated BSTRs transfer to the caller.
    std::ptr::write_bytes(exception, 0, 64);
    exception.add(56).cast::<i32>().write_unaligned(scode);
    let mut info = null_mut();
    if GetErrorInfo(0, &mut info) == S_OK && !info.is_null() {
        for (slot, offset) in [(4, 8), (5, 16), (6, 24), (7, 32)] {
            com_call_slot(info, slot, exception.add(offset) as u64, 0, 0);
        }
        com_call_release(info);
    }
}

struct Param {
    ty: u16,
    flags: u16,
    default: *const u8,
}

unsafe fn read_param(element: *const u8) -> Result<Param, i32> {
    let ty = variant_type(element, false)?;
    let flags = element.add(24).cast::<u16>().read_unaligned();
    let default = if flags & FHASDEFAULT != 0 {
        let data = element.add(16).cast::<*const u8>().read_unaligned();
        if data.is_null()
            || inaccessible(data as usize, 32, false).is_some()
            || data.cast::<u32>().read_unaligned() < 32
        {
            return Err(E_INVALIDARG);
        }
        data.add(8)
    } else {
        std::ptr::null()
    };
    Ok(Param { ty, flags, default })
}

// The caller owns a validated FUNCDESC and keeps it alive during this call.
// The description is read as Win64 bytes to support unaligned guest records.
pub(super) unsafe fn invoke_typed(
    desc: *const u8,
    instance: *mut c_void,
    flags: u16,
    params: *mut u8,
    result: *mut u8,
    exception: *mut u8,
    arg_error: *mut u32,
    lcid: u32,
    iids: &[Option<Guid>],
) -> i32 {
    if desc.is_null()
        || params.is_null()
        || instance.is_null()
        || inaccessible(desc as usize, 88, false).is_some()
        || inaccessible(params as usize, 24, false).is_some()
        || (!result.is_null() && inaccessible(result as usize, 24, true).is_some())
        || (!exception.is_null() && inaccessible(exception as usize, 64, true).is_some())
        || (!arg_error.is_null() && inaccessible(arg_error as usize, 4, true).is_some())
    {
        return E_INVALIDARG;
    }
    let kind = desc.add(24).cast::<u32>().read_unaligned();
    let invoke = desc.add(28).cast::<u32>().read_unaligned();
    let convention = desc.add(32).cast::<i32>().read_unaligned();
    let formal = desc.add(36).cast::<i16>().read_unaligned();
    let optional = desc.add(38).cast::<i16>().read_unaligned();
    let offset = desc.add(40).cast::<u16>().read_unaligned() & !3;
    let func_flags = desc.add(80).cast::<u16>().read_unaligned();
    if invoke & u32::from(flags) == 0
        || (func_flags & 1 != 0 && desc.cast::<i32>().read_unaligned() >= 0)
    {
        return DISP_E_MEMBERNOTFOUND;
    }
    if kind > 1 || formal > MAX_PARAMS as i16 {
        return E_NOTIMPL;
    }
    if formal < 0 || optional > formal || offset % 8 != 0 {
        return E_INVALIDARG;
    }
    let formal = formal as usize;
    if !iids.is_empty() && iids.len() != formal {
        return E_INVALIDARG;
    }
    let elements = desc.add(16).cast::<*const u8>().read_unaligned();
    let args = params.cast::<*mut u8>().read_unaligned();
    let names = params.add(8).cast::<*const i32>().read_unaligned();
    let supplied = params.add(16).cast::<u32>().read_unaligned() as usize;
    let named = params.add(20).cast::<u32>().read_unaligned() as usize;
    if named > supplied {
        return E_INVALIDARG;
    }
    if optional < 0 {
        return if named > 0 {
            DISP_E_NONAMEDARGS
        } else {
            E_NOTIMPL
        };
    }
    if supplied > formal {
        return DISP_E_BADPARAMCOUNT;
    }
    if (formal != 0
        && (elements.is_null() || inaccessible(elements as usize, 32 * formal, false).is_some()))
        || (supplied != 0
            && (args.is_null() || inaccessible(args as usize, 24 * supplied, false).is_some()))
        || (named != 0
            && (names.is_null() || inaccessible(names as usize, 4 * named, false).is_some()))
    {
        return E_INVALIDARG;
    }
    let put = invoke & (4 | 8) != 0;
    if put && (named == 0 || names.read_unaligned() != DISPID_PROPERTYPUT) {
        return DISP_E_PARAMNOTFOUND;
    }
    let ret = match variant_type(desc.add(48), true) {
        Ok(vt) => vt,
        Err(hr) => return hr,
    };
    let mut positions = [None; MAX_PARAMS];
    for i in 0..named {
        let id = names.add(i).read_unaligned();
        let target = if put && id == DISPID_PROPERTYPUT {
            formal - 1
        } else {
            id as usize
        };
        if target >= formal || positions[target].replace(i).is_some() {
            return DISP_E_PARAMNOTFOUND;
        }
    }
    let mut converted: [OwnedVariant; MAX_PARAMS] =
        std::array::from_fn(|_| OwnedVariant::default());
    let mut indirect: [OwnedVariant; MAX_PARAMS] = std::array::from_fn(|_| OwnedVariant::default());
    let mut copy_back = [None; MAX_PARAMS];
    let mut types = [VT_EMPTY; MAX_PARAMS];
    let mut pointers = [std::ptr::null(); MAX_PARAMS];
    let mut retval = None;
    let mut positional = supplied;
    for index in 0..formal {
        let param = match read_param(elements.add(index * 32)) {
            Ok(p) => p,
            Err(hr) => return hr,
        };
        let ty = param.ty;
        let base = ty & !VT_BYREF;
        let dest = &mut converted[index];
        let temp = &mut indirect[index];
        types[index] = ty;
        pointers[index] = dest.0.as_ptr();
        if param.flags & FLCID != 0 {
            if !matches!(ty, VT_I4 | VT_UI4) || positions[index].is_some() {
                return E_INVALIDARG;
            }
            dest.tag(ty);
            dest.0[8..12].copy_from_slice(&lcid.to_le_bytes());
            continue;
        }
        if param.flags & FRETVAL != 0 {
            if index + 1 != formal || ty & VT_BYREF == 0 || retval.is_some() {
                return 0x8000_ffff_u32 as i32; // E_UNEXPECTED
            }
            if positions[index].is_some() {
                return DISP_E_BADPARAMCOUNT;
            }
            if base != VT_VARIANT {
                temp.tag(base);
            }
            dest.reference(temp, base);
            retval = Some(index);
            continue;
        }
        let pos = positions[index].or_else(|| {
            if positional > named {
                positional -= 1;
                Some(positional)
            } else {
                None
            }
        });
        let mut src = pos.map_or(std::ptr::null(), |i| args.add(24 * i).cast_const());
        let missing = src.is_null()
            || (param.flags & FOPT != 0
                && src.cast::<u16>().read_unaligned() == VT_ERROR
                && src.add(8).cast::<i32>().read_unaligned() == DISP_E_PARAMNOTFOUND);
        if missing {
            if param.flags & FOPT == 0 && index < formal - optional as usize {
                return DISP_E_BADPARAMCOUNT;
            }
            if !param.default.is_null() {
                src = param.default;
                // Wine 12.0-rc2 typelib.c and WIDL mshtml.idl encode an
                // [in, defaultvalue(NULL)] VARIANT* as VT_VARIANT followed
                // by zero payload bytes, without VT_BYREF on the default.
                // Forward a null pointer rather than a pointer to VT_EMPTY.
                if ty == (VT_BYREF | VT_VARIANT)
                    && param.flags == (FIN | FOPT | FHASDEFAULT)
                    && src.cast::<[u64; 3]>().read_unaligned() == [u64::from(VT_VARIANT), 0, 0]
                {
                    dest.tag(ty);
                    continue;
                }
            } else if base == VT_VARIANT {
                let empty = if ty & VT_BYREF != 0 {
                    &mut *temp
                } else {
                    &mut *dest
                };
                empty.tag(VT_ERROR);
                empty.0[8..12].copy_from_slice(&DISP_E_PARAMNOTFOUND.to_le_bytes());
                if ty & VT_BYREF != 0 {
                    dest.reference(temp, base);
                }
                continue;
            } else {
                return DISP_E_PARAMNOTFOUND;
            }
        }
        let source_type = src.cast::<u16>().read_unaligned();
        let hr = if let Some(Some(iid)) = iids.get(index) {
            dest.narrow(src, ty, iid).map_or_else(|hr| hr, |()| S_OK)
        } else if ty == source_type {
            let invalid = if ty & VT_BYREF != 0 {
                let address = src.add(8).cast::<usize>().read_unaligned();
                address == 0
                    || matches!(base, VT_UNKNOWN | VT_DISPATCH)
                        && inaccessible(address, size_of::<usize>(), param.flags & FOUT != 0)
                            .is_some()
            } else {
                false
            };
            if invalid {
                E_INVALIDARG
            } else {
                pointers[index] = src;
                S_OK
            }
        } else if ty & VT_BYREF != 0 {
            if source_type & VT_BYREF != 0 && base != VT_VARIANT {
                return DISP_E_TYPEMISMATCH;
            }
            let hr = if param.flags & FIN != 0 || param.flags & FOUT == 0 {
                temp.convert(src, base, lcid)
            } else {
                if base != VT_VARIANT {
                    temp.tag(base);
                }
                S_OK
            };
            if param.flags & FOUT != 0 && !missing {
                if source_type & VT_BYREF != 0 || inaccessible(src as usize, 24, true).is_some() {
                    return E_INVALIDARG;
                }
                copy_back[index] = Some((src.cast_mut(), source_type));
            }
            dest.reference(temp, base);
            hr
        } else {
            dest.convert(src, ty, lcid)
        };
        if hr < 0 {
            if let Some(pos) = pos.filter(|_| {
                !arg_error.is_null() && inaccessible(arg_error as usize, 4, true).is_none()
            }) {
                arg_error.write_unaligned(pos as u32);
            }
            return hr;
        }
    }
    if positional > named {
        return DISP_E_BADPARAMCOUNT;
    }
    let mut returned = OwnedVariant::default();
    let hr = DispCallFunc(
        instance,
        usize::from(offset),
        convention,
        ret,
        formal as u32,
        types.as_ptr(),
        pointers.as_ptr(),
        returned.0.as_mut_ptr(),
    );
    if hr < 0 {
        return hr;
    }
    // Native DECIMAL has a reserved first word. Restore the overlay tag
    // after a callee writes all 16 bytes through a pointer.
    for i in 0..formal {
        if types[i] == (VT_BYREF | VT_DECIMAL) {
            indirect[i].tag(VT_DECIMAL);
        }
        if let Some((dst, original_type)) = copy_back[i] {
            let hr = VariantChangeTypeEx(dst, indirect[i].0.as_ptr(), lcid, 0, original_type);
            if hr < 0 {
                return hr;
            }
        }
    }
    if returned.vt() == VT_ERROR {
        let scode = returned.0.as_ptr().add(8).cast::<i32>().read_unaligned();
        if scode < 0 {
            report_exception(exception, scode);
            return DISP_E_EXCEPTION;
        }
        if let Some(i) = retval {
            return indirect[i].take_into(result);
        }
        S_OK
    } else {
        returned.take_into(result)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    unsafe extern "win64" fn inspect(_object: *mut c_void, value: *const u8) -> i32 {
        if value.is_null() {
            return 101;
        }
        match value.cast::<u16>().read_unaligned() {
            VT_ERROR if value.add(8).cast::<i32>().read_unaligned() == DISP_E_PARAMNOTFOUND => 102,
            VT_I4 => value.add(8).cast::<i32>().read_unaligned(),
            _ => -1,
        }
    }

    #[test]
    fn explicit_null_variant_pointer_differs_from_missing_and_supplied_arguments() {
        unsafe {
            let method = inspect as *const () as usize;
            crate::register_native_va(method as u64, method);
            let mut table = [method];
            let mut object = table.as_mut_ptr();
            let nested = [0u64, u64::from(VT_VARIANT)];
            let default = [32u64, u64::from(VT_VARIANT), 0, 0];
            let mut element = [
                nested.as_ptr() as u64,
                u64::from(VT_PTR),
                default.as_ptr() as u64,
                0,
            ];
            let mut desc = [0u64; 11];
            desc[3] = 1 << 32; // FUNC_VIRTUAL and INVOKE_FUNC
            desc[4] = 4 | 1 << 32 | 1 << 48; // CC_STDCALL, one optional parameter
            desc[7] = u64::from(VT_I4);
            let mut arg = [u64::from(VT_I4), 103, 0];
            for (flags, supplied, expected) in [
                (FIN | FOPT | FHASDEFAULT, false, 101),
                (FIN | FOPT, false, 102),
                (FIN | FOPT | FHASDEFAULT, true, 103),
            ] {
                element[3] = u64::from(flags);
                desc[2] = element.as_ptr() as u64;
                let mut args = [arg.as_mut_ptr() as u64, 0, u64::from(supplied)];
                let mut result = [0u64; 3];
                assert_eq!(
                    invoke_typed(
                        desc.as_ptr().cast(),
                        std::ptr::addr_of_mut!(object).cast(),
                        1,
                        args.as_mut_ptr().cast(),
                        result.as_mut_ptr().cast(),
                        null_mut(),
                        null_mut(),
                        0x409,
                        &[],
                    ),
                    S_OK
                );
                assert_eq!(result[0], u64::from(VT_I4));
                assert_eq!(result[1], expected);
            }
        }
    }
}
