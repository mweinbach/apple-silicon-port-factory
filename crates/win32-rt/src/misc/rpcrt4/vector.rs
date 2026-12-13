//! Win64 RPC vector ownership and layout. Adapted from Wine 12.0-rc2
//! include/rpcdce.h, dlls/rpcrt4/rpc_transport.c (Copyright 2001 Ove Kåven,
//! TransGaming Technologies, 2003 Mike Hearn, 2004 Filip Navara, 2006 Mike
//! McCormack and Damjan Jovanovic), rpc_server.c (Copyright 2001 Ove Kåven,
//! TransGaming Technologies, 2004 Filip Navara and 2006-2008 Robert Shearman
//! for CodeWeavers). LGPL-2.1-or-later.

use super::{
    binding, ndr, readable_slot, writable_slot, INVALID_ARG, MAX_STRING, OK, OUT_OF_MEMORY,
};
use crate::heap;
use std::ptr;

// Only the slot (which can be unaligned) belongs to the caller. The vector
// and each element must be independent, complete RPC heap allocations.
pub(super) unsafe fn extent(block: *mut u8, slot: *mut *mut u8) -> Result<usize, i32> {
    let size = heap::size(block.cast()).ok_or(INVALID_ARG)?;
    // A caller can change the VM protection of its allocations. The
    // process heap may update block contents during deallocation.
    if crate::kernel32::memory::inaccessible(block as usize, size, true).is_some() {
        return Err(INVALID_ARG);
    }
    let end = (block as usize).checked_add(size).ok_or(INVALID_ARG)?;
    let slot_end = (slot as usize)
        .checked_add(size_of::<usize>())
        .ok_or(INVALID_ARG)?;
    if (slot as usize) < end && (block as usize) < slot_end {
        return Err(INVALID_ARG);
    }
    Ok(size)
}

unsafe fn header(slot: *mut *mut u8, stride: usize) -> Result<Option<(*mut u8, usize)>, i32> {
    if !writable_slot(slot) || !readable_slot(slot) {
        return Err(INVALID_ARG);
    }
    let vector = slot.read_unaligned();
    if vector.is_null() {
        return Ok(None);
    }
    let size = extent(vector, slot)?;
    if size < size_of::<u32>() || !readable_slot(vector.cast::<u32>()) {
        return Err(INVALID_ARG);
    }
    let count = vector.cast::<u32>().read_unaligned() as usize;
    // Count is followed by alignment padding for a pointer vector, or
    // immediately by Stats[0] for an inline ULONG vector.
    let bytes = count
        .checked_add(1)
        .and_then(|n| n.checked_mul(stride))
        .ok_or(INVALID_ARG)?;
    if size < bytes
        || bytes > ndr::LIMIT
        || crate::kernel32::memory::inaccessible(vector as usize, bytes, false).is_some()
    {
        return Err(INVALID_ARG);
    }
    Ok(Some((vector, count)))
}

// Snapshot first. A bad trailing entry or a duplicate must not cause a
// partial release of an otherwise well-formed ownership graph.
pub(super) unsafe fn addresses(slot: *mut *mut u8) -> Result<Option<(*mut u8, Vec<usize>)>, i32> {
    let Some((vector, count)) = header(slot, size_of::<usize>())? else {
        return Ok(None);
    };
    let mut entries = Vec::new();
    entries
        .try_reserve_exact(count)
        .map_err(|_| OUT_OF_MEMORY)?;
    for i in 1..=count {
        entries.push(vector.cast::<usize>().add(i).read_unaligned());
    }
    entries.sort_unstable();
    if entries
        .windows(2)
        .any(|pair| pair[0] != 0 && pair[0] == pair[1])
    {
        return Err(INVALID_ARG);
    }
    Ok(Some((vector, entries)))
}

pub(super) unsafe fn release(slot: *mut *mut u8, vector: *mut u8) -> Result<(), i32> {
    if !heap::free(vector.cast()) {
        return Err(INVALID_ARG);
    }
    slot.write_unaligned(ptr::null_mut());
    Ok(())
}

unsafe fn free_allocations(
    slot: *mut *mut u8,
    validate: impl Fn(*mut u8, usize) -> Result<(), i32>,
) -> Result<(), i32> {
    let Some((vector, entries)) = addresses(slot)? else {
        return Ok(());
    };
    for &address in &entries {
        let item = address as *mut u8;
        if item.is_null() || item == vector {
            return Err(INVALID_ARG);
        }
        validate(item, extent(item, slot)?)?;
    }
    for address in entries {
        if !heap::free(address as _) {
            return Err(INVALID_ARG);
        }
    }
    release(slot, vector)
}

pub(super) unsafe fn free_protocols<T: binding::Unit>(slot: *mut *mut u8) -> Result<(), i32> {
    free_allocations(slot, |item, size| {
        // The terminator must lie in the allocation. Do not read adjacent
        // host data just because it shares the last VM page.
        let count = (size / size_of::<T>()).min(MAX_STRING);
        binding::bounded(item.cast::<T>(), count).map_err(|_| INVALID_ARG)?;
        Ok(())
    })
}

pub(super) unsafe fn free_interfaces(slot: *mut *mut u8) -> Result<(), i32> {
    // RPC_IF_ID is a UUID followed by two USHORT version components.
    free_allocations(slot, |_, size| {
        (size >= 20).then_some(()).ok_or(INVALID_ARG)
    })
}

pub(super) unsafe fn free_stats(slot: *mut *mut u8) -> i32 {
    if slot.is_null() {
        return OK;
    }
    match header(slot, size_of::<u32>()) {
        Err(status) => status,
        Ok(None) => OK,
        Ok(Some((vector, _))) => release(slot, vector).err().unwrap_or(OK),
    }
}

#[cfg(test)]
mod tests {
    use super::super::*;

    unsafe fn vector(items: &[usize]) -> *mut u8 {
        let p = I_RpcAllocate((8 + size_of_val(items)) as u32).cast::<u8>();
        assert!(!p.is_null());
        p.cast::<u32>().write_unaligned(items.len() as u32);
        for (i, &item) in items.iter().enumerate() {
            p.cast::<usize>().add(i + 1).write_unaligned(item);
        }
        p
    }

    #[test]
    fn protocol_vectors_release_strings_and_clear_only_the_slot() {
        unsafe {
            let mut storage = [0x5au8; 10];
            let slot = storage.as_mut_ptr().add(1).cast::<*mut u8>();
            let mut first = ptr::null_mut();
            let mut second = ptr::null_mut();
            assert_eq!(put(&mut first, b"ncalrpc"), OK);
            assert_eq!(put(&mut second, b"ncacn_np"), OK);
            slot.write_unaligned(vector(&[first as usize, second as usize]));
            assert_eq!(RpcProtseqVectorFreeA(slot), OK);
            assert!(slot.read_unaligned().is_null());
            assert_eq!(RpcProtseqVectorFreeA(slot), OK);
            let mut wide = ptr::null_mut();
            assert_eq!(put(&mut wide, &b"ncacn_http".map(u16::from)), OK);
            slot.write_unaligned(vector(&[wide as usize]));
            assert_eq!(RpcProtseqVectorFreeW(slot), OK);
            assert!(slot.read_unaligned().is_null());
            assert_eq!(RpcProtseqVectorFreeW(slot), OK);
            assert_eq!((storage[0], storage[9]), (0x5a, 0x5a));
            assert_eq!(RpcProtseqVectorFreeW(ptr::null_mut()), INVALID_ARG);
        }
    }

    #[test]
    fn malformed_protocol_vectors_fail_before_any_free() {
        unsafe {
            let mut text = ptr::null_mut();
            assert_eq!(put(&mut text, b"ncalrpc"), OK);
            let p = vector(&[text as usize, text as usize]);
            let mut original = p;
            assert_eq!(RpcProtseqVectorFreeA(&mut original), INVALID_ARG);
            assert_eq!(original, p);
            p.cast::<u32>().write_unaligned(u32::MAX);
            assert_eq!(RpcProtseqVectorFreeW(&mut original), INVALID_ARG);
            p.cast::<u32>().write_unaligned(2);
            let tail = p.add(16).cast::<*mut u8>();
            tail.write_unaligned(p);
            assert_eq!(RpcProtseqVectorFreeA(tail), INVALID_ARG);
            assert_eq!(RpcProtseqVectorFreeA(&mut original), INVALID_ARG);
            let bad = I_RpcAllocate(2).cast::<u8>();
            bad.cast::<u16>().write_unaligned(0x4141);
            tail.write_unaligned(bad);
            assert_eq!(RpcProtseqVectorFreeA(&mut original), INVALID_ARG);
            assert_eq!(original, p);
            assert_eq!(binding::component(text).unwrap(), b"ncalrpc");
            bad.add(1).write(0);
            assert_eq!(RpcProtseqVectorFreeA(&mut original), OK);
            assert!(original.is_null());
        }
    }

    #[test]
    fn interface_identifiers_must_be_distinct_and_complete() {
        unsafe {
            let first = I_RpcAllocate(20).cast::<u8>();
            let short = I_RpcAllocate(19).cast::<u8>();
            let second = I_RpcAllocate(20).cast::<u8>();
            let v = vector(&[first as usize, first as usize]);
            let mut storage = [0x33u8; 10];
            let slot = storage.as_mut_ptr().add(1).cast::<*mut u8>();
            slot.write_unaligned(v);
            assert_eq!(RpcIfIdVectorFree(slot), INVALID_ARG);
            v.add(16).cast::<*mut u8>().write_unaligned(short);
            assert_eq!(RpcIfIdVectorFree(slot), INVALID_ARG);
            assert_eq!(slot.read_unaligned(), v);
            I_RpcFree(short.cast());
            v.add(16).cast::<*mut u8>().write_unaligned(second);
            assert_eq!(RpcIfIdVectorFree(slot), OK);
            assert!(slot.read_unaligned().is_null());
            assert_eq!(RpcIfIdVectorFree(slot), OK);
            assert_eq!((storage[0], storage[9]), (0x33, 0x33));
        }
    }

    #[test]
    fn string_release_rejects_a_slot_inside_its_own_allocation() {
        unsafe {
            let block = I_RpcAllocate(24).cast::<u8>();
            let slot = block.add(1).cast::<*mut u8>();
            slot.write_unaligned(block);
            assert_eq!(RpcStringFreeA(slot), INVALID_ARG);
            assert_eq!(slot.read_unaligned(), block);
            assert_eq!(RpcStringFreeW(slot.cast()), INVALID_ARG);
            let mut owner = block;
            assert_eq!(RpcStringFreeA(&mut owner), OK);
            assert!(owner.is_null());
        }
    }

    #[test]
    fn stats_vector_has_inline_dwords_without_pointer_padding() {
        unsafe {
            let p = I_RpcAllocate(12).cast::<u8>();
            p.cast::<[u32; 3]>().write_unaligned([3, 22, 33]);
            let mut stats = p;
            assert_eq!(RpcMgmtStatsVectorFree(&mut stats), INVALID_ARG);
            assert_eq!(stats, p);
            p.cast::<u32>().write_unaligned(2);
            assert_eq!(RpcMgmtStatsVectorFree(&mut stats), OK);
            assert!(stats.is_null());
            assert_eq!(RpcMgmtStatsVectorFree(&mut stats), OK);
        }
    }
}
