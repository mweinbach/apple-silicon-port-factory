//! OLE monikers and the local running object table. Adapted from Wine
//! 12.0-rc2 dlls/ole32/moniker.c and include/{objidl,wtypes}.idl.
//! Copyright 1998 Marcus Meissner, 1999 Noomen Hamza, 2005 Robert
//! Shearman for CodeWeavers and 2007 Robert Shearman.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::{CoTaskMemAlloc, CoTaskMemFree};
use crate::com::{
    com_add_ref, com_call_qi, com_call_slot_raw, com_release, guid, qi_helper,
    register_vtable_once, ComObj, ComPtr, Guid, IID_IPersist, IID_IUnknown,
};
use crate::kernel32::memory::inaccessible;
use crate::misc::combase::{current_apartment_id, ApartmentId};
use crate::types::*;
use std::ffi::c_void;
use std::ptr::{null, null_mut};
use std::sync::{Arc, Mutex, OnceLock};

mod rot;
pub(in crate::misc) use rot::{detach_table, uninitialize};
pub use rot::{DestroyRunningObjectTable, GetRunningObjectTable};

type Interface = *mut c_void;
type Output = *mut Interface;
type Hr<T> = Result<T, HRESULT>;

const IID_IMONIKER: Guid = guid("0000000f-0000-0000-c000-000000000046");
const IID_IROT_DATA: Guid = guid("f29f6bc0-5021-11ce-aa15-00006901293f");
const IID_IENUM_MONIKER: Guid = guid("00000102-0000-0000-c000-000000000046");
const IID_IPERSIST_STREAM: Guid = guid("00000109-0000-0000-c000-000000000046");
const MK_E_UNAVAILABLE: HRESULT = 0x8004_01e3u32 as i32;
const MK_E_SYNTAX: HRESULT = 0x8004_01e4u32 as i32;
const MK_E_NOOBJECT: HRESULT = 0x8004_01e5u32 as i32;
const MK_E_NOTBINDABLE: HRESULT = 0x8004_01e8u32 as i32;
const MK_E_NOPREFIX: HRESULT = 0x8004_01eeu32 as i32;
const MK_E_NEEDGENERIC: HRESULT = 0x8004_01e2u32 as i32;
const MK_S_REDUCED_TO_SELF: HRESULT = 0x0004_01e2;
const MK_S_US: HRESULT = 0x0004_01e6;
const CO_E_NOTINITIALIZED: HRESULT = 0x8004_01f0u32 as i32;
const NAME_MAX: usize = 32768;

fn readable<T>(p: *const T) -> bool {
    !p.is_null() && inaccessible(p as usize, size_of::<T>(), false).is_none()
}

fn writable<T>(p: *mut T) -> bool {
    !p.is_null() && inaccessible(p as usize, size_of::<T>(), true).is_none()
}

unsafe fn prepare(out: Output) -> Hr<()> {
    if !writable(out) {
        return Err(E_POINTER);
    }
    out.write_unaligned(null_mut());
    Ok(())
}

unsafe fn finish(out: Output, result: Hr<ComPtr>) -> HRESULT {
    match result {
        Ok(_) if !writable(out) => E_POINTER,
        Ok(obj) => {
            out.write_unaligned(obj.into_raw());
            S_OK
        }
        Err(hr) => hr,
    }
}

fn succeeds(hr: HRESULT) -> Hr<()> {
    if hr < 0 {
        Err(hr)
    } else {
        Ok(())
    }
}

unsafe fn owned(hr: HRESULT, out: Interface) -> Hr<ComPtr> {
    succeeds(hr)?;
    if !out.is_null() && !callable(out, 2) {
        return Err(E_POINTER);
    }
    ComPtr::from_raw(out).ok_or(E_UNEXPECTED)
}

const E_UNEXPECTED: HRESULT = 0x8000_ffffu32 as i32;

unsafe fn callable(obj: Interface, slot: usize) -> bool {
    crate::misc::combase::interface::method(obj, slot).is_ok()
}

unsafe fn query(obj: Interface, iid: &Guid) -> Hr<ComPtr> {
    if !callable(obj, 0) {
        return Err(E_POINTER);
    }
    let mut result = null_mut();
    let hr = com_call_qi(obj, iid, &mut result);
    owned(hr, result)
}

unsafe fn call(obj: Interface, slot: usize, args: &[u64]) -> HRESULT {
    if !callable(obj, slot) {
        return E_POINTER;
    }
    com_call_slot_raw(obj, slot, args).map_or(E_POINTER, |r| r as i32)
}

unsafe fn retain(obj: Interface) -> Hr<ComPtr> {
    if !callable(obj, 1) || !callable(obj, 2) {
        return Err(E_POINTER);
    }
    ComPtr::retain(obj).ok_or(E_POINTER)
}

unsafe fn wide(name: *const u16) -> Hr<Vec<u16>> {
    if name.is_null() {
        return Err(E_INVALIDARG);
    }
    let mut data = Vec::new();
    while data.len() < NAME_MAX {
        let p = name.wrapping_add(data.len());
        let block = ((4096 - (p as usize & 4095)) / 2).clamp(1, NAME_MAX - data.len());
        if inaccessible(p as usize, 2 * block, false).is_some() {
            return Err(E_POINTER);
        }
        for index in 0..block {
            let unit = p.add(index).read_unaligned();
            if unit == 0 {
                return Ok(data);
            }
            data.push(unit);
        }
    }
    Err(MK_E_SYNTAX)
}

fn upper(unit: u16) -> u16 {
    if let Some(c) = char::from_u32(unit as u32) {
        let mut mapping = c.to_uppercase();
        if let (Some(one), None) = (mapping.next(), mapping.next()) {
            if one.len_utf16() == 1 {
                return one as u16;
            }
        }
    }
    unit
}

fn name_key(clsid: Guid, units: &[u16], fold: bool) -> Vec<u8> {
    let mut key = Vec::with_capacity(18 + 2 * units.len());
    key.extend_from_slice(&clsid.to_bytes());
    for &unit in units {
        key.extend_from_slice(&(if fold { upper(unit) } else { unit }).to_le_bytes());
    }
    key.extend_from_slice(&[0, 0]);
    key
}

unsafe fn allocate_text(units: &[u16], out: *mut *mut u16) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    out.write_unaligned(null_mut());
    let p = CoTaskMemAlloc(2 * (units.len() + 1)).cast::<u16>();
    if p.is_null() {
        return E_OUTOFMEMORY;
    }
    if !writable(out) || inaccessible(p as usize, 2 * (units.len() + 1), true).is_some() {
        CoTaskMemFree(p.cast());
        return E_POINTER;
    }
    std::ptr::copy_nonoverlapping(units.as_ptr().cast::<u8>(), p.cast(), 2 * units.len());
    p.add(units.len()).write_unaligned(0);
    out.write_unaligned(p);
    S_OK
}

pub unsafe extern "win64" fn CreateBindCtx(reserved: u32, out: Output) -> HRESULT {
    crate::misc::urlmon::create_bind_context(reserved, out)
}

unsafe fn context() -> Hr<ComPtr> {
    let mut out = null_mut();
    let hr = CreateBindCtx(0, &mut out);
    owned(hr, out)
}

unsafe fn display_name(moniker: Interface, context: Interface) -> Hr<Vec<u16>> {
    let mut text: *mut u16 = null_mut();
    succeeds(call(
        moniker,
        20,
        &[context as u64, 0, (&mut text) as *mut _ as u64],
    ))?;
    let result = wide(text);
    CoTaskMemFree(text.cast());
    result
}

struct MonikerEnum {
    items: Arc<Vec<Arc<ComPtr>>>,
    cursor: Mutex<usize>,
}

type EnumThis = *mut ComObj<MonikerEnum>;

unsafe extern "win64" fn enum_qi(this: EnumThis, iid: *const Guid, out: Output) -> HRESULT {
    qi_helper(this, iid, out, &[IID_IENUM_MONIKER])
}

unsafe extern "win64" fn enum_next(
    this: EnumThis,
    count: u32,
    out: Output,
    fetched: *mut u32,
) -> HRESULT {
    if (fetched.is_null() && count != 1) || (!fetched.is_null() && !writable(fetched)) {
        return E_POINTER;
    }
    if !fetched.is_null() {
        fetched.write_unaligned(0);
    }
    let list = ComObj::inner(this);
    let items = Arc::clone(&list.items);
    let range = {
        let mut cursor = list.cursor.lock().unwrap_or_else(|e| e.into_inner());
        let start = *cursor;
        let end = (start + count as usize).min(items.len());
        if end != start
            && (out.is_null() || inaccessible(out as usize, (end - start) * 8, true).is_some())
        {
            return E_POINTER;
        }
        *cursor = end;
        start..end
    };
    let actual = range.len() as u32;
    // AddRef can re-enter the enumerator, so advance and unlock first.
    for (index, item) in items[range].iter().enumerate() {
        out.add(index)
            .write_unaligned(item.as_ref().clone().into_raw());
    }
    if !fetched.is_null() {
        fetched.write_unaligned(actual);
    }
    if actual == count {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn enum_skip(this: EnumThis, count: u32) -> HRESULT {
    let list = ComObj::inner(this);
    let mut cursor = list.cursor.lock().unwrap_or_else(|e| e.into_inner());
    let end = *cursor + count as usize;
    *cursor = end.min(list.items.len());
    if end <= list.items.len() {
        S_OK
    } else {
        S_FALSE
    }
}

unsafe extern "win64" fn enum_reset(this: EnumThis) -> HRESULT {
    *ComObj::inner(this)
        .cursor
        .lock()
        .unwrap_or_else(|e| e.into_inner()) = 0;
    S_OK
}

unsafe extern "win64" fn enum_clone(this: EnumThis, out: Output) -> HRESULT {
    if !writable(out) {
        return E_POINTER;
    }
    let list = ComObj::inner(this);
    let cursor = *list.cursor.lock().unwrap_or_else(|e| e.into_inner());
    out.write_unaligned(make_enum(Arc::clone(&list.items), cursor));
    S_OK
}

fn make_enum(items: Arc<Vec<Arc<ComPtr>>>, cursor: usize) -> Interface {
    static TABLE: OnceLock<[usize; 7]> = OnceLock::new();
    let table = register_vtable_once(&TABLE, || {
        [
            enum_qi as *const () as usize,
            com_add_ref::<MonikerEnum> as *const () as usize,
            com_release::<MonikerEnum> as *const () as usize,
            enum_next as *const () as usize,
            enum_skip as *const () as usize,
            enum_reset as *const () as usize,
            enum_clone as *const () as usize,
        ]
    });
    ComObj::new(
        table,
        MonikerEnum {
            items,
            cursor: Mutex::new(cursor),
        },
    )
    .cast()
}

mod model;
pub(super) use model::{create_instance, known_class};
pub(in crate::misc) use model::{
    objref_from_target, objref_target, pointer_from_target, pointer_target,
};
pub use model::{
    CreateAntiMoniker, CreateClassMoniker, CreateFileMoniker, CreateGenericComposite,
    CreateItemMoniker, CreateObjrefMoniker, CreatePointerMoniker, MonikerCommonPrefixWith,
    MonikerRelativePathTo,
};

const IID_PARSE: Guid = guid("0000011a-0000-0000-c000-000000000046");

// Wine 12.0-rc2 dlls/ole32/ole32_main.c (Huw D M Davies, 2000,
// LGPL-2.1-or-later) uses a nine-byte probe at the QueryInterface address.
// Read the full Win64 pointer at both indirections, even when unaligned.
pub unsafe extern "win64" fn IsValidInterface(object: Interface) -> BOOL {
    if !callable(object, 0) {
        return FALSE;
    }
    let code = object
        .cast::<*const usize>()
        .read_unaligned()
        .read_unaligned();
    (inaccessible(code, 9, false).is_none()
        && crate::kernel32::memory::IsBadCodePtr(code as *const c_void) == FALSE) as BOOL
}

// OLE2 pointer/IID validation companions to IsValidInterface (ole32.dll).
pub unsafe extern "win64" fn IsValidPtrIn(ptr: *const c_void, cb: u32) -> BOOL {
    if cb == 0 {
        return TRUE;
    }
    (!ptr.is_null() && inaccessible(ptr as usize, cb as usize, false).is_none()) as BOOL
}

pub unsafe extern "win64" fn IsValidPtrOut(ptr: *mut c_void, cb: u32) -> BOOL {
    (!ptr.is_null() && inaccessible(ptr as usize, cb as usize, true).is_none()) as BOOL
}

pub unsafe extern "win64" fn IsValidIid(iid: *const Guid) -> BOOL {
    (!iid.is_null() && inaccessible(iid as usize, size_of::<Guid>(), false).is_none()) as BOOL
}

unsafe fn bind_as(
    moniker: Interface,
    ctx: Interface,
    left: Interface,
    storage: bool,
    iid: &Guid,
) -> Hr<ComPtr> {
    let mut out = null_mut();
    let hr = call(
        moniker,
        if storage { 9 } else { 8 },
        &[
            ctx as u64,
            left as u64,
            iid as *const _ as u64,
            (&mut out) as Output as u64,
        ],
    );
    owned(hr, out)
}

pub unsafe extern "win64" fn BindMoniker(
    moniker: Interface,
    options: u32,
    iid: *const Guid,
    out: Output,
) -> HRESULT {
    if let Err(hr) = prepare(out) {
        return hr;
    }
    if !readable(iid) || moniker.is_null() {
        return E_INVALIDARG;
    }
    let mut ctx = null_mut();
    let hr = CreateBindCtx(options, &mut ctx);
    let ctx = match owned(hr, ctx) {
        Ok(ptr) => ptr,
        Err(hr) => return hr,
    };
    finish(
        out,
        bind_as(
            moniker,
            ctx.as_ptr(),
            null_mut(),
            false,
            &iid.read_unaligned(),
        ),
    )
}

unsafe fn parse_class(units: &[u16]) -> Hr<(ComPtr, usize)> {
    let text = &units[6..];
    let end = text
        .iter()
        .position(|&c| c == b':' as u16)
        .unwrap_or(text.len());
    let braced = text.first() == Some(&123);
    let size = if braced { 38 } else { 36 };
    if end < size || (braced && text[37] != 125) {
        return Err(MK_E_SYNTAX);
    }
    let mut id_text = [0u16; 39];
    id_text[0] = 123;
    id_text[37] = 125;
    let start = usize::from(braced);
    id_text[1..37].copy_from_slice(&text[start..start + 36]);
    let mut id = Guid::ZERO;
    if super::IIDFromString(id_text.as_ptr(), (&mut id as *mut Guid).cast()) < 0 {
        return Err(MK_E_SYNTAX);
    }
    let count = 6 + end + usize::from(end < text.len());
    Ok((model::class_moniker(id, text[size..end].to_vec()), count))
}

unsafe fn parse_progid(ctx: Interface, text: *const u16, units: &[u16]) -> Hr<(ComPtr, usize)> {
    let start = usize::from(units.first() == Some(&(b'@' as u16)));
    let end = units.iter().position(|&c| c == 58).unwrap_or(units.len());
    if end <= start + 1 || (start == 0 && end == units.len()) {
        return Err(MK_E_SYNTAX);
    }
    let mut progid = units[start..end].to_vec();
    progid.push(0);
    let mut class = Guid::ZERO;
    if super::CLSIDFromProgID(progid.as_ptr(), (&mut class as *mut Guid).cast()) < 0 {
        return Err(MK_E_SYNTAX);
    }
    let moniker = model::class_moniker(class, Vec::new());
    let parser = match bind_as(moniker.as_ptr(), ctx, null_mut(), false, &IID_PARSE) {
        Ok(parser) => parser,
        Err(_) => {
            let factory = bind_as(
                moniker.as_ptr(),
                ctx,
                null_mut(),
                false,
                &crate::com::IID_IClassFactory,
            )?;
            let mut result = null_mut();
            let hr = call(
                factory.as_ptr(),
                3,
                &[
                    0,
                    (&IID_PARSE) as *const _ as u64,
                    (&mut result) as Output as u64,
                ],
            );
            owned(hr, result)?
        }
    };
    let mut result = null_mut();
    let mut eaten = 0u32;
    let hr = call(
        parser.as_ptr(),
        3,
        &[
            ctx as u64,
            text as u64,
            (&mut eaten) as *mut _ as u64,
            (&mut result) as Output as u64,
        ],
    );
    Ok((owned(hr, result)?, eaten as usize))
}

fn mounted_file(units: &[u16]) -> bool {
    String::from_utf16(units).is_ok_and(|name| super::registry::mounted_file(&name))
}

unsafe fn parse_file(units: &[u16]) -> Hr<(ComPtr, usize)> {
    if units.starts_with(&[92, 92]) || units.starts_with(&[47, 47]) {
        return Err(MK_E_SYNTAX);
    }
    // Search from the longest local component, allowing an item suffix
    // for a registered file even when it has no physical backing file.
    let mut counts = vec![units.len()];
    counts.extend(
        units
            .iter()
            .enumerate()
            .rev()
            .filter_map(|(i, &c)| (i > 0 && matches!(c, 33 | 35)).then_some(i))
            .take(32),
    );
    for count in counts {
        let mut text = units[..count].to_vec();
        text.push(0);
        let mut p = null_mut();
        let hr = CreateFileMoniker(text.as_ptr(), &mut p);
        let moniker = owned(hr, p)?;
        if mounted_file(&units[..count]) || rot::get(moniker.as_ptr()).is_ok() {
            return Ok((moniker, count));
        }
    }
    Err(MK_E_SYNTAX)
}

unsafe fn parse_name(ctx: Interface, text: *const u16) -> Hr<(ComPtr, usize)> {
    let units = wide(text)?;
    if units.is_empty() {
        return Err(E_INVALIDARG);
    }
    if units
        .iter()
        .take(7)
        .copied()
        .map(upper)
        .eq("OBJREF:".encode_utf16())
    {
        return Ok((model::parse_objref(&units[7..])?, units.len()));
    }
    let prefix = "CLSID:".encode_utf16();
    let (mut moniker, mut eaten) = if units.iter().take(6).copied().map(upper).eq(prefix) {
        parse_class(&units)?
    } else {
        match parse_progid(ctx, text, &units) {
            Err(MK_E_SYNTAX) => parse_file(&units)?,
            other => other?,
        }
    };
    // Parsers can be guest-defined COM objects. Enforce progress before
    // handing them another suffix of the caller's string.
    loop {
        if eaten == 0 || eaten > units.len() {
            return Err(MK_E_SYNTAX);
        }
        if eaten == units.len() {
            return Ok((moniker, eaten));
        }
        let mut next = null_mut();
        let mut step = 0u32;
        let hr = call(
            moniker.as_ptr(),
            21,
            &[
                ctx as u64,
                0,
                text.add(eaten) as u64,
                (&mut step) as *mut _ as u64,
                (&mut next) as Output as u64,
            ],
        );
        moniker = owned(hr, next)?;
        if step == 0 {
            return Err(MK_E_SYNTAX);
        }
        eaten += step as usize;
    }
}

pub unsafe extern "win64" fn MkParseDisplayName(
    ctx: Interface,
    text: *const u16,
    eaten: *mut u32,
    out: Output,
) -> HRESULT {
    if IsValidInterface(ctx) == FALSE || !writable(eaten) || prepare(out).is_err() {
        return E_INVALIDARG;
    }
    eaten.write_unaligned(0);
    match parse_name(ctx, text) {
        Ok(_) if !writable(out) || !writable(eaten) => E_POINTER,
        Ok((moniker, n)) => {
            out.write_unaligned(moniker.into_raw());
            eaten.write_unaligned(n as u32);
            S_OK
        }
        Err(hr) => hr,
    }
}

pub unsafe extern "win64" fn CoGetObject(
    text: *const u16,
    opts: *const u8,
    iid: *const Guid,
    out: Output,
) -> HRESULT {
    if let Err(hr) = prepare(out) {
        return hr;
    }
    if !readable(iid) {
        return E_INVALIDARG;
    }
    let result = || -> Hr<ComPtr> {
        let ctx = context()?;
        if !opts.is_null() {
            if !readable(opts.cast::<u32>()) {
                return Err(E_POINTER);
            }
            let size = opts.cast::<u32>().read_unaligned() as usize;
            if !(16..=48).contains(&size) {
                return Err(E_INVALIDARG);
            }
            if inaccessible(opts as usize, size, false).is_some() {
                return Err(E_POINTER);
            }
            succeeds(call(ctx.as_ptr(), 6, &[opts as u64]))?;
        }
        let (moniker, _) = parse_name(ctx.as_ptr(), text)?;
        bind_as(
            moniker.as_ptr(),
            ctx.as_ptr(),
            null_mut(),
            false,
            &iid.read_unaligned(),
        )
    };
    finish(out, result())
}

#[cfg(test)]
mod tests;
