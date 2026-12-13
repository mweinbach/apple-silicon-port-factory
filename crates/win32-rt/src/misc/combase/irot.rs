//! Process-local transport for COMBASE's running object table RPC calls.
//! Win64 layouts and registration semantics adapted from Wine 12.0-rc2
//! include/wine/irot.idl and programs/rpcss/irotp.c (Copyright 2007
//! Robert Shearman for CodeWeavers), dlls/combase/rpc.c (Copyright 2001
//! Ove Kåven, 2002 Marcus Meissner, 2005 Mike Hearn and Rob Shearman).
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! These calls exchange opaque marshaled records. The local OLE32
//! IRunningObjectTable retains live apartment objects instead. Do not
//! interpret records from this API as object addresses or invoke them.

use crate::misc::oleaut32::marshal::{check, LIMIT};
use crate::misc::rpcrt4::{I_RpcAllocate, I_RpcFree};
use crate::types::*;
use std::ptr::{copy_nonoverlapping, null_mut};
use std::sync::{Mutex, MutexGuard};

const MK_E_UNAVAILABLE: HRESULT = 0x8004_01e3u32 as HRESULT;
const MK_S_MONIKERALREADYREGISTERED: HRESULT = 0x0004_01e7;
const ROTFLAGS_REGISTRATIONKEEPSALIVE: u32 = 1;
const ROTFLAGS_ALLOWANYCLIENT: u32 = 2;

struct Registration {
    key: Vec<u8>,
    object: Vec<u8>,
    moniker: Vec<u8>,
    changed: u64,
    cookie: u32,
    context: usize,
}

struct Table {
    // Keep duplicate monikers in registration order. A lookup returns the
    // first surviving match, and each registration can be revoked separately.
    entries: Vec<Registration>,
    sequence: usize,
}

static TABLE: Mutex<Table> = Mutex::new(Table {
    entries: Vec::new(),
    sequence: 1,
});

fn table() -> MutexGuard<'static, Table> {
    TABLE.lock().unwrap_or_else(|e| e.into_inner())
}

fn writable<T>(p: *mut T) -> bool {
    check(p.cast(), std::mem::size_of::<T>(), true).is_ok()
}

fn overlap<A, B>(a: *mut A, b: *mut B) -> bool {
    (a as usize) < (b as usize).saturating_add(std::mem::size_of::<B>())
        && (b as usize) < (a as usize).saturating_add(std::mem::size_of::<A>())
}

// MonikerComparisonData and InterfaceData are a byte count and trailing
// bytes, with no padding. Keep the header so a reply is a single RPC copy.
unsafe fn record(p: *const u8) -> Result<Vec<u8>, HRESULT> {
    check(p, 4, false).map_err(|_| E_POINTER)?;
    let len = p.cast::<u32>().read_unaligned() as usize + 4;
    if len > LIMIT {
        return Err(E_INVALIDARG);
    }
    check(p, len, false).map_err(|_| E_POINTER)?;
    let mut bytes = Vec::new();
    bytes.try_reserve_exact(len).map_err(|_| E_OUTOFMEMORY)?;
    bytes.extend_from_slice(std::slice::from_raw_parts(p, len));
    Ok(bytes)
}

// I_RpcAllocate is the runtime heap allocator, with no guest callbacks. The
// returned blocks are independently owned by the caller and use I_RpcFree.
unsafe fn reply(record: &[u8]) -> *mut u8 {
    let p = I_RpcAllocate(record.len() as u32).cast::<u8>();
    if !p.is_null() {
        copy_nonoverlapping(record.as_ptr(), p, record.len());
    }
    p
}

pub unsafe extern "win64" fn InternalIrotRegister(
    data: *const u8,
    object: *const u8,
    moniker: *const u8,
    time: *const u64,
    flags: u32,
    cookie: *mut u32,
    context: *mut usize,
) -> HRESULT {
    if flags & !(ROTFLAGS_REGISTRATIONKEEPSALIVE | ROTFLAGS_ALLOWANYCLIENT) != 0 {
        return E_INVALIDARG;
    }
    if !writable(cookie) || !writable(context) || check(time.cast(), 8, false).is_err() {
        return E_POINTER;
    }
    if overlap(cookie, context) {
        return E_INVALIDARG;
    }
    let key = match record(data) {
        Ok(bytes) => bytes,
        Err(hr) => return hr,
    };
    let object = match record(object) {
        Ok(bytes) => bytes,
        Err(hr) => return hr,
    };
    let moniker = match record(moniker) {
        Ok(bytes) => bytes,
        Err(hr) => return hr,
    };
    let changed = time.read_unaligned();
    let mut table = table();
    if table.entries.try_reserve(1).is_err() {
        return E_OUTOFMEMORY;
    }
    let duplicate = table.entries.iter().any(|e| e.key == key);
    let (id, token) = loop {
        table.sequence = table.sequence.wrapping_add(1);
        let id = table.sequence as u32;
        if id != 0 && table.entries.iter().all(|e| e.cookie != id) {
            // A context handle identifies this registration only. Keep guest
            // values independent of the address of the internal allocation.
            break (id, table.sequence.rotate_left(17));
        }
    };
    table.entries.push(Registration {
        key,
        object,
        moniker,
        changed,
        cookie: id,
        context: token,
    });
    cookie.write_unaligned(id);
    context.write_unaligned(token);
    if duplicate {
        MK_S_MONIKERALREADYREGISTERED
    } else {
        S_OK
    }
}

pub unsafe extern "win64" fn InternalIrotIsRunning(data: *const u8) -> HRESULT {
    let key = match record(data) {
        Ok(bytes) => bytes,
        Err(hr) => return hr,
    };
    if table().entries.iter().any(|e| e.key == key) {
        S_OK
    } else {
        S_FALSE
    }
}

pub unsafe extern "win64" fn InternalIrotGetObject(
    data: *const u8,
    object: *mut *mut u8,
    cookie: *mut u32,
) -> HRESULT {
    if !writable(object) || !writable(cookie) {
        return E_POINTER;
    }
    if overlap(object, cookie) {
        return E_INVALIDARG;
    }
    let key = match record(data) {
        Ok(bytes) => bytes,
        Err(hr) => return hr,
    };
    cookie.write_unaligned(0);
    object.write_unaligned(null_mut());
    let table = table();
    let Some(entry) = table.entries.iter().find(|e| e.key == key) else {
        return MK_E_UNAVAILABLE;
    };
    let copy = reply(&entry.object);
    if copy.is_null() {
        return E_OUTOFMEMORY;
    }
    object.write_unaligned(copy);
    cookie.write_unaligned(entry.cookie);
    S_OK
}

pub unsafe extern "win64" fn InternalIrotNoteChangeTime(cookie: u32, time: *const u64) -> HRESULT {
    if check(time.cast(), 8, false).is_err() {
        return E_POINTER;
    }
    let mut table = table();
    let Some(entry) = table.entries.iter_mut().find(|e| e.cookie == cookie) else {
        return E_INVALIDARG;
    };
    entry.changed = time.read_unaligned();
    S_OK
}

pub unsafe extern "win64" fn InternalIrotGetTimeOfLastChange(
    data: *const u8,
    time: *mut u64,
) -> HRESULT {
    if !writable(time) {
        return E_POINTER;
    }
    let key = match record(data) {
        Ok(bytes) => bytes,
        Err(hr) => return hr,
    };
    let table = table();
    match table.entries.iter().find(|e| e.key == key) {
        Some(entry) => {
            time.write_unaligned(entry.changed);
            S_OK
        }
        None => {
            time.write_unaligned(0);
            MK_E_UNAVAILABLE
        }
    }
}

pub unsafe extern "win64" fn InternalIrotEnumRunning(list: *mut *mut u8) -> HRESULT {
    if !writable(list) {
        return E_POINTER;
    }
    list.write_unaligned(null_mut());
    let table = table();
    // Win64 InterfaceList aligns its array of PInterfaceData to 8 bytes.
    let count = table.entries.len();
    if count > (LIMIT - 8) / 8 {
        return E_OUTOFMEMORY;
    }
    let bytes = 8 + count * 8;
    let mut available = LIMIT - bytes;
    for entry in &table.entries {
        let Some(left) = available.checked_sub(entry.moniker.len()) else {
            return E_OUTOFMEMORY;
        };
        available = left;
    }
    let block = I_RpcAllocate(bytes as u32).cast::<u8>();
    if block.is_null() {
        return E_OUTOFMEMORY;
    }
    block.cast::<u64>().write_unaligned(count as u64);
    let items = block.add(8).cast::<*mut u8>();
    for (index, entry) in table.entries.iter().enumerate() {
        let copy = reply(&entry.moniker);
        if copy.is_null() {
            for prior in 0..index {
                I_RpcFree(items.add(prior).read_unaligned().cast());
            }
            I_RpcFree(block.cast());
            return E_OUTOFMEMORY;
        }
        items.add(index).write_unaligned(copy);
    }
    list.write_unaligned(block);
    S_OK
}

pub unsafe extern "win64" fn InternalIrotRevoke(
    cookie: u32,
    context: *mut usize,
    object: *mut *mut u8,
    moniker: *mut *mut u8,
) -> HRESULT {
    if !writable(context)
        || !writable(object)
        || !writable(moniker)
        || check(context.cast(), 8, false).is_err()
    {
        return E_POINTER;
    }
    if overlap(context, object) || overlap(context, moniker) || overlap(object, moniker) {
        return E_INVALIDARG;
    }
    let token = context.read_unaligned();
    let mut table = table();
    let Some(index) = table
        .entries
        .iter()
        .position(|e| e.cookie == cookie && e.context == token)
    else {
        return E_INVALIDARG;
    };
    let entry = &table.entries[index];
    let obj = reply(&entry.object);
    if obj.is_null() {
        return E_OUTOFMEMORY;
    }
    let name = reply(&entry.moniker);
    if name.is_null() {
        I_RpcFree(obj.cast());
        return E_OUTOFMEMORY;
    }
    table.entries.remove(index);
    context.write_unaligned(0);
    object.write_unaligned(obj);
    moniker.write_unaligned(name);
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn duplicate_registration_preserves_order_copies_and_unaligned_outputs() {
        unsafe {
            let bytes = [0xccu8, 3, 0, 0, 0, 0, 0xff, 0];
            let k = bytes.as_ptr().add(1);
            let mut object = [2u8, 0, 0, 0, 1, 2];
            let name = [1u8, 0, 0, 0, 3];
            let mut outputs = [0xccu8; 22];
            let id = outputs.as_mut_ptr().add(1).cast::<u32>();
            let ctx = outputs.as_mut_ptr().add(5).cast::<usize>();
            let changed = outputs.as_mut_ptr().add(13).cast::<u64>();
            let time = 0x1122_3344_5566_7788u64;
            assert_eq!(InternalIrotIsRunning(k), S_FALSE);
            assert_eq!(
                InternalIrotRegister(k, object.as_ptr(), name.as_ptr(), &time, 0, id, ctx),
                S_OK
            );
            assert_eq!(InternalIrotIsRunning(k), S_OK);
            let first = id.read_unaligned();
            assert_ne!(first, 0);
            object[4] = 9;
            let (mut second, mut token) = (0, 0);
            assert_eq!(
                InternalIrotRegister(
                    k,
                    object.as_ptr(),
                    name.as_ptr(),
                    &time,
                    1,
                    &mut second,
                    &mut token
                ),
                MK_S_MONIKERALREADYREGISTERED
            );
            assert_ne!(first, second);
            assert_eq!(InternalIrotGetTimeOfLastChange(k, changed), S_OK);
            assert_eq!(changed.read_unaligned(), time);
            assert_eq!(InternalIrotNoteChangeTime(first, &5), S_OK);
            assert_eq!(InternalIrotGetTimeOfLastChange(k, changed), S_OK);
            assert_eq!(changed.read_unaligned(), 5);
            let (mut obj, mut mk, mut found) = (null_mut(), null_mut(), 0);
            assert_eq!(InternalIrotGetObject(k, &mut obj, &mut found), S_OK);
            assert_eq!(found, first);
            assert_eq!(obj.add(4).read(), 1);
            obj.add(4).write(42);
            I_RpcFree(obj.cast());
            let mut list = null_mut();
            assert_eq!(InternalIrotEnumRunning(&mut list), S_OK);
            let count = list.cast::<u32>().read_unaligned() as usize;
            let mut matching = 0;
            for i in 0..count {
                let p = list.add(8 + i * 8).cast::<*mut u8>().read_unaligned();
                if record(p).unwrap() == name {
                    matching += 1;
                }
                I_RpcFree(p.cast());
            }
            assert_eq!(matching, 2);
            I_RpcFree(list.cast());
            assert_eq!(
                InternalIrotRevoke(first, &mut token, &mut obj, &mut mk),
                E_INVALIDARG
            );
            assert_eq!(InternalIrotRevoke(first, ctx, &mut obj, &mut mk), S_OK);
            assert_eq!(ctx.read_unaligned(), 0);
            assert_eq!(obj.add(4).read(), 1);
            assert_eq!(record(mk).unwrap(), name);
            I_RpcFree(obj.cast());
            I_RpcFree(mk.cast());
            assert_eq!(
                InternalIrotRevoke(first, ctx, &mut obj, &mut mk),
                E_INVALIDARG
            );
            assert_eq!(InternalIrotNoteChangeTime(first, &time), E_INVALIDARG);
            assert_eq!(InternalIrotGetObject(k, &mut obj, &mut found), S_OK);
            assert_eq!(found, second);
            assert_eq!(record(obj).unwrap(), object);
            I_RpcFree(obj.cast());
            assert_eq!(
                InternalIrotRevoke(second, &mut token, &mut obj, &mut mk),
                S_OK
            );
            I_RpcFree(obj.cast());
            I_RpcFree(mk.cast());
            assert_eq!(
                InternalIrotGetTimeOfLastChange(k, changed),
                MK_E_UNAVAILABLE
            );
            assert_eq!(changed.read_unaligned(), 0);
            assert_eq!(
                InternalIrotGetObject(k, &mut obj, &mut found),
                MK_E_UNAVAILABLE
            );
            assert!(obj.is_null());
            assert_eq!(found, 0);
            assert_eq!((outputs[0], outputs[21]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn rejected_records_and_mismatched_context_do_not_publish_outputs() {
        unsafe {
            let invalid = u32::MAX;
            let valid = 0u32;
            let p = std::ptr::addr_of!(valid).cast();
            let bad = std::ptr::addr_of!(invalid).cast();
            let (mut id, mut ctx) = (29, 17);
            assert_eq!(
                InternalIrotRegister(p, p, p, &0, 4, &mut id, &mut ctx),
                E_INVALIDARG
            );
            assert_eq!(
                InternalIrotRegister(p, bad, p, &0, 0, &mut id, &mut ctx),
                E_INVALIDARG
            );
            assert_eq!(
                InternalIrotRegister(p, p, p, &0, 0, null_mut(), &mut ctx),
                E_POINTER
            );
            assert_eq!(InternalIrotIsRunning(std::ptr::null()), E_POINTER);
            assert_eq!((id, ctx), (29, 17));
            let (mut obj, mut mk) = (1usize as *mut u8, 2usize as *mut u8);
            assert_eq!(
                InternalIrotRevoke(0, &mut ctx, &mut obj, &mut mk),
                E_INVALIDARG
            );
            assert_eq!((ctx, obj as usize, mk as usize), (17, 1, 2));
        }
    }
}
