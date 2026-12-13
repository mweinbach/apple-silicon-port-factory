//! Runtime type information from INTERFACEDATA. Adapted from Wine 12.0-rc2
//! dlls/oleaut32/typelib.c (CreateDispTypeInfo), tests/typelib.c and
//! include/oleauto.h. Copyright 1997 Marcus Meissner, 1999 Rein Klazes,
//! 2000 Francois Jacques, 2001 Huw D M Davies for CodeWeavers, 2004 Alastair
//! Bridgewater, 2005 Robert Shearman and 2013 Andrew Eikum for CodeWeavers.
//! LGPL-2.1-or-later.

use super::*;
use crate::kernel32::memory::inaccessible;

#[repr(C)]
#[derive(Clone, Copy)]
struct MethodData {
    name: *const u16,
    params: *const ParamData,
    id: i32,
    slot: u32,
    convention: u32,
    count: u32,
    flags: u16,
    result: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct ParamData {
    name: *const u16,
    vt: u16,
}

const _: () = {
    assert!(size_of::<MethodData>() == 40);
    assert!(size_of::<ParamData>() == 16);
};

unsafe fn copy_name(name: *const u16, remaining: &mut usize) -> Result<Text, HRESULT> {
    if name.is_null() {
        return Ok(None);
    }
    let mut units = Vec::new();
    // Accept UTF-16 strings even when a code unit straddles a page boundary.
    let mut checked = 0usize;
    while units.len() < u16::MAX as usize {
        let pos = name.wrapping_add(units.len());
        if checked < 2 {
            let bytes = (4096 - (pos as usize & 4095)).max(2);
            if inaccessible(pos as usize, bytes, false).is_some() {
                return Err(E_INVALIDARG);
            }
            checked = bytes;
        }
        let unit = pos.read_unaligned();
        if unit == 0 {
            return Ok(Some(Arc::from(String::from_utf16_lossy(&units))));
        }
        checked -= 2;
        *remaining = remaining.checked_sub(1).ok_or(E_OUTOFMEMORY)?;
        units.push(unit);
    }
    Err(E_INVALIDARG)
}

fn doc(name: Text, context: u32) -> Documentation {
    Documentation {
        name,
        description: None,
        context,
    }
}

unsafe fn build(data: *const u8, lcid: u32) -> Result<Library, HRESULT> {
    if data.is_null() || inaccessible(data as usize, 12, false).is_some() {
        return Err(E_INVALIDARG);
    }
    let methods = data.cast::<*const MethodData>().read_unaligned();
    let count = data.add(8).cast::<u32>().read_unaligned() as usize;
    if count > u16::MAX as usize
        || (count != 0
            && (methods.is_null()
                || inaccessible(methods as usize, count * size_of::<MethodData>(), false)
                    .is_some()))
    {
        return Err(E_INVALIDARG);
    }
    let mut members = Vec::new();
    members
        .try_reserve_exact(count)
        .map_err(|_| E_OUTOFMEMORY)?;
    // Bound expansion when one PARAMDATA array or name appears many times.
    let mut params_left = 1usize << 20;
    let mut units_left = 1usize << 24;
    for i in 0..count {
        let method = methods.add(i).read_unaligned();
        let argc = method.count as usize;
        if argc > i16::MAX as usize
            || (argc > 0
                && (method.params.is_null()
                    || inaccessible(method.params as usize, argc * size_of::<ParamData>(), false)
                        .is_some()))
        {
            return Err(E_INVALIDARG);
        }
        let offset = method
            .slot
            .checked_mul(8)
            .and_then(|v| u16::try_from(v).ok())
            .ok_or(E_INVALIDARG)?;
        params_left = params_left.checked_sub(argc).ok_or(E_OUTOFMEMORY)?;
        let mut params = Vec::new();
        params.try_reserve_exact(argc).map_err(|_| E_OUTOFMEMORY)?;
        for j in 0..argc {
            let arg = method.params.add(j).read_unaligned();
            params.push(Parameter {
                name: copy_name(arg.name, &mut units_left)?,
                ty: 0x8000_0000 | u32::from(arg.vt),
                flags: 0,
                default: None,
            });
        }
        members.push(Member {
            id: method.id,
            doc: doc(copy_name(method.name, &mut units_left)?, 0),
            ty: 0x8000_0000 | u32::from(method.result),
            flags: 0,
            detail: Detail::Function {
                kind: 0, // FUNC_VIRTUAL
                invoke: u32::from(method.flags),
                convention: method.convention,
                vtable_offset: offset,
                optional: 0,
                params,
                entry: None,
                ordinal: 0,
            },
        });
    }
    // The returned ITypeInfo describes the coclass at index 1. Its sole
    // implemented interface at index 0 owns all methods, names and parameters.
    let attr = TypeAttr {
        lcid,
        constructor: -1,
        destructor: -1,
        alignment: 2,
        instance_size: u32::MAX,
        vtable_size: u16::MAX,
        ..TypeAttr::default()
    };
    let iface = TypeInfo {
        attr: TypeAttr {
            kind: TKIND_INTERFACE,
            funcs: count as u16,
            ..attr
        },
        doc: doc(None, u32::MAX),
        href: 0,
        data: 0,
        dll: None,
        implemented: Vec::new(),
        members,
    };
    let class = TypeInfo {
        attr: TypeAttr {
            kind: TKIND_COCLASS,
            impl_types: 1,
            ..attr
        },
        doc: doc(None, u32::MAX),
        href: INFO_SIZE as u32,
        data: 0,
        dll: None,
        implemented: vec![(0, 0)],
        members: Vec::new(),
    };
    let lib = LibAttr {
        guid: Guid::ZERO,
        lcid,
        syskind: SYS_WIN64,
        major: 0,
        minor: 0,
        flags: 0,
    };
    Ok(Library::new(lib, doc(None, 0), vec![iface, class]))
}

pub unsafe extern "win64" fn CreateDispTypeInfo(
    data: *const u8,
    lcid: u32,
    out: *mut *mut c_void,
) -> HRESULT {
    if out.is_null() || inaccessible(out as usize, 8, true).is_some() {
        return E_INVALIDARG;
    }
    out.write_unaligned(null_mut());
    let library = match build(data, lcid) {
        Ok(lib) => lib,
        Err(hr) => return hr,
    };
    let lib = ComObj::new(library_vtable(), library);
    let info = info_at(lib, 1, false);
    ComObj::release(lib);
    out.write_unaligned(info.cast());
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::com::com_call_slot;
    use crate::misc::oleaut32::{DispGetIDsOfNames, DispInvoke, VT_I4};

    unsafe extern "win64" fn subtract(_this: *mut c_void, x: i32, y: i32) -> i32 {
        x - y
    }

    unsafe extern "win64" fn fail(_this: *mut c_void) -> HRESULT {
        E_FAIL
    }

    #[test]
    fn copied_method_metadata_coclass_and_reversed_positional_arguments() {
        unsafe {
            let mut method_name = to_wide_z("Difference");
            let a = to_wide_z("Left");
            let b = to_wide_z("Right");
            let fail_name = to_wide_z("Fail");
            let params = [
                ParamData {
                    name: a.as_ptr(),
                    vt: VT_I4,
                },
                ParamData {
                    name: b.as_ptr(),
                    vt: VT_I4,
                },
            ];
            let mut methods = [
                MethodData {
                    name: method_name.as_ptr(),
                    params: params.as_ptr(),
                    id: 0x100,
                    slot: 0,
                    convention: 4,
                    count: 2,
                    flags: 1,
                    result: VT_I4,
                },
                MethodData {
                    name: fail_name.as_ptr(),
                    params: null(),
                    id: 0x101,
                    slot: 1,
                    convention: 4,
                    count: 0,
                    flags: 1,
                    result: 25,
                },
            ];
            let mut bytes = [0x5au8; 80];
            let data = bytes.as_mut_ptr().add(1);
            data.cast::<*const MethodData>()
                .write_unaligned(methods.as_ptr());
            data.add(8).cast::<u32>().write_unaligned(2);
            let out = data.add(16).cast::<*mut c_void>();
            let create: unsafe extern "win64" fn(*const u8, u32, *mut *mut c_void) -> HRESULT =
                CreateDispTypeInfo;
            assert_eq!(
                crate::lookup_ordinal("oleaut32.dll", 31),
                Some(create as *const ())
            );
            assert_eq!(create(data, 0x409, out), S_OK);
            let class = ComPtr::from_raw(out.read_unaligned()).unwrap();
            method_name[0] = b'X' as u16;
            methods[0].slot = 12;
            let search = to_wide_z("DIFFERENCE");
            let names = [search.as_ptr(), b.as_ptr(), a.as_ptr()];
            let mut ids = [-1; 3];
            assert_eq!(
                DispGetIDsOfNames(class.as_ptr(), names.as_ptr(), 3, ids.as_mut_ptr()),
                S_OK
            );
            assert_eq!(ids, [0x100, 1, 0]);
            let mut href = u32::MAX;
            assert_eq!(
                com_call_slot(class.as_ptr(), 8, 0, &mut href as *mut _ as u64, 0),
                S_OK
            );
            assert_eq!(href, 0);
            assert_eq!(
                com_call_slot(class.as_ptr(), 14, href as u64, out as u64, 0),
                S_OK
            );
            let iface = ComPtr::from_raw(out.read_unaligned()).unwrap();
            let mut desc: *mut FuncDesc = null_mut();
            assert_eq!(
                com_call_slot(iface.as_ptr(), 5, 0, &mut desc as *mut _ as u64, 0),
                S_OK
            );
            assert_eq!((*desc).id, 0x100);
            assert_eq!((*desc).count, 2);
            assert_eq!((*desc).offset, 0);
            assert_eq!((*desc).result.ty.vt, VT_I4);
            com_call_slot(iface.as_ptr(), 20, desc as u64, 0, 0);
            let vtable = [subtract as *const () as usize, fail as *const () as usize];
            crate::com::register_vtable_ptrs(&vtable);
            let mut table = vtable.as_ptr();
            let this = (&mut table as *mut *const usize).cast();
            let args = data.add(24);
            for (i, n) in [3i32, 11].into_iter().enumerate() {
                let value = args.add(24 * i);
                value.cast::<u16>().write_unaligned(VT_I4);
                value.add(8).cast::<i32>().write_unaligned(n);
            }
            let mut dp = [args as u64, 0, 2];
            let mut value = [0u8; 25];
            let result = value.as_mut_ptr().add(1);
            assert_eq!(
                DispInvoke(
                    this,
                    class.as_ptr(),
                    0x100,
                    1,
                    dp.as_mut_ptr().cast(),
                    result,
                    null_mut(),
                    null_mut()
                ),
                S_OK
            );
            assert_eq!(result.cast::<u16>().read_unaligned(), VT_I4);
            assert_eq!(result.add(8).cast::<i32>().read_unaligned(), 8);
            let left = 0i32;
            dp[1] = &left as *const i32 as u64;
            dp[2] = (1u64 << 32) | 2;
            assert_eq!(
                DispInvoke(
                    this,
                    iface.as_ptr(),
                    0x100,
                    1,
                    dp.as_mut_ptr().cast(),
                    result,
                    null_mut(),
                    null_mut()
                ),
                S_OK
            );
            assert_eq!(result.add(8).cast::<i32>().read_unaligned(), -8);
            dp[2] = 1;
            assert_eq!(
                DispInvoke(
                    this,
                    class.as_ptr(),
                    0x100,
                    1,
                    dp.as_mut_ptr().cast(),
                    result,
                    null_mut(),
                    null_mut()
                ),
                0x8002_000eu32 as i32
            );
            dp[2] = 0;
            let mut ex = [0u8; 65];
            let ex = ex.as_mut_ptr().add(1);
            assert_eq!(
                DispInvoke(
                    this,
                    class.as_ptr(),
                    0x101,
                    1,
                    dp.as_mut_ptr().cast(),
                    result,
                    ex,
                    null_mut()
                ),
                0x8002_0009u32 as i32
            );
            assert_eq!(ex.add(56).cast::<i32>().read_unaligned(), E_FAIL);
            assert_eq!(create(data, 0, out), S_OK);
            drop(ComPtr::from_raw(out.read_unaligned()));
            methods[0].count = u32::MAX;
            data.cast::<*const MethodData>()
                .write_unaligned(methods.as_ptr());
            assert_eq!(create(data, 0, out), E_INVALIDARG);
            assert!(out.read_unaligned().is_null());
            assert_eq!(create(null(), 0, out), E_INVALIDARG);
            assert_eq!(bytes[73], 0x5a);
        }
    }
}
