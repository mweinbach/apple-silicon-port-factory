//! Win64 ITypeInfo to NDR32 Oi2, limited to scalar object methods.
//! Adapted from Wine 12.0-rc2 dlls/rpcrt4/ndr_typelib.c, Copyright
//! 2018 Zebediah Figura, and include/oaidl.idl, Copyright 2002 Ove
//! Kaaven. LGPL-2.1-or-later, see LICENSE-LGPL-2.1.

use super::{access, guest_code, method, read, Result, Uuid, BAD, IID_UNKNOWN, MAX_SLOTS, UNSUPPORTED};
use crate::types::{E_NOINTERFACE, E_OUTOFMEMORY};
use std::ptr;

// ITypeInfo and ITypeLib methods, including their IUnknown prefix.
const GET_ATTR: usize = 3;
const GET_FUNC: usize = 5;
const GET_IMPL_REF: usize = 8;
const GET_REF_INFO: usize = 14;
const GET_LIBRARY: usize = 18;
const RELEASE_ATTR: usize = 19;
const RELEASE_FUNC: usize = 20;
const GET_LIB_ATTR: usize = 7;
const RELEASE_LIB_ATTR: usize = 12;

const TKIND_INTERFACE: u32 = 3;
const TYPEFLAG_FDUAL: u16 = 0x40;
const SYS_WIN64: u32 = 3;
const CC_STDCALL: u32 = 4;
const INVOKE_FUNC: u32 = 1;
const INVOKE_PROPERTYGET: u32 = 2;
const INVOKE_PROPERTYPUT: u32 = 4;
const VT_HRESULT: u16 = 25;
const VT_PTR: u16 = 26;
const PARAM_IN: u16 = 1;
const PARAM_OUT: u16 = 2;
const PARAM_RETVAL: u16 = 8;
const MAX_ARGS: usize = 7;
const HEADER: usize = 22;
const PARAM: usize = 6;

pub(super) struct Formats {
    pub(super) count: usize,
    pub(super) offsets: [u16; MAX_SLOTS],
    pub(super) procedures: Vec<u8>,
}

// Type-library pointers must name genuine x64 callbacks. No registry
// lookup, activation, or dispatch through an untyped native address.
unsafe fn target(object: usize, slot: usize) -> Result<usize> {
    let code = method(object, slot)?;
    if !guest_code(code) {
        return Err(BAD);
    }
    Ok(code)
}

unsafe fn invoke(object: usize, slot: usize, b: usize, c: usize) -> Result<()> {
    let code = target(object, slot)?;
    let hr = crate::call_guest8(code, object as u64, b as u64, c as u64, 0, 0, 0, 0, 0) as i32;
    if hr < 0 {
        return Err(hr);
    }
    Ok(())
}

// Validate release slots before retaining a reference or requesting a
// descriptor. Never hold a borrowed descriptor across another getter.
unsafe fn release(object: usize, slot: usize, expected: usize, value: usize) -> Result<()> {
    // A getter may have rewritten its own vtable. Return the descriptor
    // through the validated original release slot, never a replacement.
    // The retained object itself must still be readable. Losing its
    // replacement vtable does not cancel the original cleanup obligation.
    let table = read::<usize>(object, 0)?;
    let current = read::<usize>(table, slot.checked_mul(8).ok_or(BAD)?);
    if !guest_code(expected) {
        return Err(BAD);
    }
    crate::call_guest8(expected, object as u64, value as u64, 0, 0, 0, 0, 0, 0);
    if current != Ok(expected) {
        return Err(BAD);
    }
    Ok(())
}

unsafe fn with_object<T>(object: usize, retain: bool, inspect: impl FnOnce() -> Result<T>) -> Result<T> {
    let release_code = target(object, 2)?;
    if retain {
        crate::call_guest8(target(object, 1)?, object as u64, 0, 0, 0, 0, 0, 0, 0);
    }
    let result = inspect();
    release(object, 2, release_code, 0)?;
    result
}

unsafe fn descriptor<T>(
    object: usize,
    getter: usize,
    index: Option<usize>,
    cleanup: usize,
    inspect: impl FnOnce(usize) -> Result<T>,
) -> Result<T> {
    let release_code = target(object, cleanup)?;
    let mut desc = 0usize;
    let out = ptr::addr_of_mut!(desc) as usize;
    let (b, c) = index.map_or((out, 0), |n| (n, out));
    invoke(object, getter, b, c)?;
    if desc == 0 {
        return Err(BAD);
    }
    let result = inspect(desc);
    release(object, cleanup, release_code, desc)?;
    result
}

unsafe fn win64_library(info: usize) -> Result<()> {
    let mut library = 0usize;
    let mut index = 0u32;
    invoke(
        info,
        GET_LIBRARY,
        ptr::addr_of_mut!(library) as usize,
        ptr::addr_of_mut!(index) as usize,
    )?;
    with_object(library, false, || {
        descriptor(library, GET_LIB_ATTR, None, RELEASE_LIB_ATTR, |attr| win64(attr))
    })
}

unsafe fn win64(attr: usize) -> Result<()> {
    access(attr, 32, false)?; // TLIBATTR
    if read::<u32>(attr, 20)? != SYS_WIN64 {
        return Err(UNSUPPORTED);
    }
    Ok(())
}

unsafe fn method_count(attr: usize, iid: Uuid) -> Result<usize> {
    access(attr, 96, false)?; // TYPEATTR
    if read::<Uuid>(attr, 0)? != iid {
        return Err(E_NOINTERFACE);
    }
    // TYPEATTR must describe a non-dual interface with one direct parent.
    if read::<u32>(attr, 44)? != TKIND_INTERFACE
        || read::<u16>(attr, 52)? != 1
        || read::<u16>(attr, 58)? & TYPEFLAG_FDUAL != 0
    {
        return Err(UNSUPPORTED);
    }
    let count = 3 + read::<u16>(attr, 48)? as usize;
    if !(4..=MAX_SLOTS).contains(&count) {
        return Err(UNSUPPORTED);
    }
    if read::<u16>(attr, 54)? as usize != count * 8 {
        return Err(BAD);
    }
    Ok(count)
}

unsafe fn unknown_parent(info: usize) -> Result<()> {
    let mut handle = 0u32;
    let mut parent = 0usize;
    invoke(info, GET_IMPL_REF, 0, ptr::addr_of_mut!(handle) as usize)?;
    invoke(info, GET_REF_INFO, handle as usize, ptr::addr_of_mut!(parent) as usize)?;
    with_object(parent, false, || {
        descriptor(parent, GET_ATTR, None, RELEASE_ATTR, |attr| direct_parent(attr))
    })
}

unsafe fn direct_parent(attr: usize) -> Result<()> {
    access(attr, 96, false)?;
    if read::<Uuid>(attr, 0)? != IID_UNKNOWN
        || read::<u32>(attr, 44)? != TKIND_INTERFACE
        || read::<u16>(attr, 48)? != 3
        || read::<u16>(attr, 52)? != 0
        || read::<u16>(attr, 54)? != 24
    {
        return Err(UNSUPPORTED);
    }
    Ok(())
}

fn scalar(vt: u16, reference: bool) -> Result<u8> {
    Ok(match vt {
        16 => 3,                       // VT_I1
        17 => 4,                       // VT_UI1
        2 | 11 => 6,                   // VT_I2, VT_BOOL
        18 => 7,                       // VT_UI2
        3 | 10 | 22 | VT_HRESULT => 8, // VT_I4, VT_ERROR, VT_INT, VT_HRESULT
        19 | 23 => 9,                  // VT_UI4, VT_UINT
        20 | 21 => 11,                 // VT_I8, VT_UI8
        4 if reference => 10,          // VT_R4
        5 | 7 if reference => 12,      // VT_R8, VT_DATE
        _ => return Err(UNSUPPORTED),
    })
}

// A non-indexed property uses two ordinary HRESULT vtable slots, one
// [out,retval] pointer and one [in] value. Either accessor may stand
// alone. Match by MEMBERID and VARTYPE before publishing any methods.
#[derive(Clone, Copy, Default)]
struct Member {
    id: i32,
    kind: u32,
    property_type: u16,
}

impl Member {
    fn compatible(self, other: Self) -> bool {
        if self.id != other.id {
            return true;
        }
        match (self.kind, other.kind) {
            (INVOKE_FUNC, INVOKE_FUNC) => true,
            (INVOKE_PROPERTYGET, INVOKE_PROPERTYPUT) | (INVOKE_PROPERTYPUT, INVOKE_PROPERTYGET) => {
                self.property_type == other.property_type
            }
            _ => false,
        }
    }
}

unsafe fn parameter(
    bytes: &mut Vec<u8>,
    params: usize,
    index: usize,
    count: usize,
    member: &mut Member,
) -> Result<()> {
    let offset = index * 32; // ELEMDESC
    let flags = read::<u16>(params, offset + 24)?;
    let input = flags & PARAM_IN != 0 || flags & PARAM_OUT == 0;
    let output = flags & PARAM_OUT != 0;
    let retval = flags & PARAM_RETVAL != 0;
    if flags & !(PARAM_IN | PARAM_OUT | PARAM_RETVAL) != 0 || retval && (index + 1 != count || !output || input) {
        return Err(UNSUPPORTED);
    }
    let mut vt = read::<u16>(params, offset + 8)?;
    let reference = vt == VT_PTR;
    if reference {
        let element = read::<usize>(params, offset)?;
        access(element, 16, false)?; // TYPEDESC
        vt = read(element, 8)?;
    } else if output {
        return Err(UNSUPPORTED);
    }
    if member.kind != INVOKE_FUNC {
        // No property reference assignment, optional values or implicit
        // parameter directions. See MIDL propget/propput and retval.
        let valid = match member.kind {
            INVOKE_PROPERTYGET => reference && flags == (PARAM_OUT | PARAM_RETVAL),
            INVOKE_PROPERTYPUT => !reference && flags == PARAM_IN,
            _ => false,
        };
        if !valid || read::<usize>(params, offset + 16)? != 0 {
            return Err(UNSUPPORTED);
        }
        member.property_type = vt;
    }
    // ndr_typelib.c marks even fixed scalars MustSize. A pure [out]
    // scalar reference always needs one eight-byte server allocation.
    let mut attr = 0x41u16; // IsBasetype | MustSize
    if input {
        attr |= 8;
    }
    if output {
        attr |= 16;
    }
    if reference {
        attr |= 0x100;
    }
    if !input {
        attr |= 0x2000;
    }
    let code = scalar(vt, reference)?;
    bytes.extend_from_slice(&attr.to_le_bytes());
    bytes.extend_from_slice(&[((index + 1) * 8) as u8, 0, code, 0]);
    Ok(())
}

unsafe fn procedure(bytes: &mut Vec<u8>, slot: usize, desc: usize) -> Result<Member> {
    access(desc, 88, false)?; // FUNCDESC
    if !matches!(read::<u32>(desc, 24)?, 0 | 1) // FUNC_VIRTUAL or FUNC_PUREVIRTUAL
        || read::<u32>(desc, 32)? != CC_STDCALL
        || read::<i16>(desc, 38)? != 0 // no optional or variadic arguments
        || read::<u16>(desc, 48 + 8)? != VT_HRESULT
        || read::<u16>(desc, 48 + 24)? != 0
    {
        return Err(UNSUPPORTED);
    }
    if read::<i16>(desc, 40)? != (slot * 8) as i16 {
        return Err(BAD);
    }
    let count = usize::try_from(read::<i16>(desc, 36)?).map_err(|_| BAD)?;
    let mut member = Member {
        id: read(desc, 0)?,
        kind: read(desc, 28)?,
        property_type: 0,
    };
    match member.kind {
        INVOKE_FUNC if count <= MAX_ARGS => {}
        INVOKE_PROPERTYGET | INVOKE_PROPERTYPUT if count == 1 && member.id != -1 => {}
        _ => return Err(UNSUPPORTED),
    }
    let params = read::<usize>(desc, 16)?;
    if count != 0 {
        access(params, count * 32, false)?;
    }
    // Oi_OBJECT_PROC | Oi_OBJ_USE_V2_INTERPRETER. No by-value FP
    // argument means a zero x64 floating register mask.
    let mut header = [0u8; HEADER];
    header[0..2].copy_from_slice(&[0x33, 0x24]);
    header[2] = slot as u8;
    header[4] = ((count + 2) * 8) as u8; // object, arguments, return
    header[10..14].copy_from_slice(&[0x47, (count + 1) as u8, 10, 1]);
    bytes.extend_from_slice(&header);
    for index in 0..count {
        parameter(bytes, params, index, count, &mut member)?;
    }
    bytes.extend_from_slice(&[0x71, 0, ((count + 1) * 8) as u8, 0, 8, 0]); // HRESULT
    Ok(member)
}

fn compile(count: usize, mut encode: impl FnMut(usize, &mut Vec<u8>) -> Result<Member>) -> Result<Formats> {
    let mut procedures = Vec::new();
    let mut members = [Member::default(); MAX_SLOTS];
    let mut offsets = [0u16; MAX_SLOTS];
    procedures
        .try_reserve_exact((count - 3) * (HEADER + (MAX_ARGS + 1) * PARAM))
        .map_err(|_| E_OUTOFMEMORY)?;
    for (slot, offset) in offsets.iter_mut().enumerate().take(count).skip(3) {
        *offset = u16::try_from(procedures.len()).map_err(|_| BAD)?;
        let member = encode(slot, &mut procedures)?;
        if !members[3..slot].iter().all(|&other| member.compatible(other)) {
            return Err(BAD);
        }
        members[slot] = member;
    }
    Ok(Formats {
        count,
        offsets,
        procedures,
    })
}

pub(super) unsafe fn collect(info: usize, iid: Uuid) -> Result<Formats> {
    if iid == IID_UNKNOWN || iid == [0; 16] {
        return Err(E_NOINTERFACE);
    }
    // Our own ITypeInfo has native methods. Its owner must authenticate
    // and retain the live address while exposing borrowed descriptors.
    // A copied vtable never authorizes a native call.
    if let Some(result) = crate::misc::oleaut32::with_rpc_type_info(info, |attr, parent, library, methods| {
        let count = method_count(attr, iid)?;
        win64(library)?;
        direct_parent(parent)?;
        if methods.len() != count - 3 {
            return Err(BAD);
        }
        compile(count, |slot, bytes| procedure(bytes, slot, methods[slot - 3]))
    }) {
        return result;
    }
    with_object(info, true, || {
        let count = descriptor(info, GET_ATTR, None, RELEASE_ATTR, |attr| method_count(attr, iid))?;
        win64_library(info)?;
        unknown_parent(info)?;
        compile(count, |slot, bytes| {
            descriptor(info, GET_FUNC, Some(slot - 3), RELEASE_FUNC, |desc| {
                procedure(bytes, slot, desc)
            })
        })
    })
}
