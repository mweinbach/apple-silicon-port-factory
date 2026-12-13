//! Full pointer identity and phase tracking, adapted from Wine 12.0-rc2
//! dlls/rpcrt4/ndr_fullpointer.c, Copyright 2006 Robert Shearman.
//! LGPL-2.1-or-later. Layouts from include/rpcndr.h.

use super::{Result, BAD, LIMIT};
use super::super::{INVALID_ARG, OUT_OF_MEMORY};
use std::collections::HashMap;
use std::sync::{LazyLock, Mutex};

const FREED: u8 = 0x20;

#[repr(C)]
struct Header {
    pointers: usize,
    states: usize,
    count: u32,
    pad: u32,
    buckets: usize,
    bucket_count: u32,
    mask: u32,
    next_id: u32,
    side: i32,
}

#[repr(C)]
struct Entry {
    next: usize,
    pointer: usize,
    id: u32,
    state: u8,
    pad: [u8; 3],
}

const _: () = assert!(size_of::<Header>() == 48 && size_of::<Entry>() == 24);

// Only the C header, arrays and bucket chains are visible to generated
// stubs. Keep ownership separately so a malformed link, stale handle or
// corrupted count cannot cause a foreign free or a traversal of guest memory.
struct Table {
    header: Box<Header>,
    pointers: Vec<usize>,
    states: Vec<u8>,
    buckets: Vec<usize>,
    entries: Vec<Box<Entry>>, // addresses must survive table growth
    lookup: HashMap<usize, usize>,
}

static TABLES: LazyLock<Mutex<HashMap<usize, Table>>> = LazyLock::new(Default::default);

fn zeroed<T: Default + Copy>(count: usize) -> Result<Vec<T>> {
    if count > LIMIT / size_of::<T>() {
        return Err(OUT_OF_MEMORY);
    }
    let mut data = Vec::new();
    data.try_reserve_exact(count).map_err(|_| OUT_OF_MEMORY)?;
    data.resize(count, T::default());
    Ok(data)
}

pub(in super::super) fn init(count: u32, side: i32) -> Result<usize> {
    if !matches!(side, 1 | 2) {
        return Err(INVALID_ARG);
    }
    let count = if count == 0 { 512 } else { count as usize };
    let bucket_count = count.next_multiple_of(4) - 1;
    let mut pointers = zeroed::<usize>(count)?;
    let mut states = zeroed::<u8>(count)?;
    let mut buckets = zeroed::<usize>(bucket_count)?;
    let mut header = Box::new(Header {
        pointers: pointers.as_mut_ptr() as usize,
        states: states.as_mut_ptr() as usize,
        count: count as u32,
        pad: 0,
        buckets: buckets.as_mut_ptr() as usize,
        bucket_count: bucket_count as u32,
        mask: (bucket_count - 1) as u32,
        next_id: 1,
        side,
    });
    let key = (&mut *header as *mut Header) as usize;
    let table = Table { header, pointers, states, buckets, entries: Vec::new(), lookup: HashMap::new() };
    let mut tables = crate::thread::defer_lock(&TABLES);
    tables.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
    tables.insert(key, table);
    Ok(key)
}

pub(in super::super) fn destroy(key: usize) {
    let table = crate::thread::defer_lock(&TABLES).remove(&key);
    drop(table);
}

impl Table {
    fn check_output<T>(&self, slot: *mut T) -> Result<()> {
        // A query can relocate both exposed arrays. Checking the slot's
        // mapping before growth alone could authorize a stale write.
        // Also keep outputs out of the public header and bucket heads.
        let start = slot as usize;
        let end = start.checked_add(size_of::<T>()).ok_or(INVALID_ARG)?;
        let overlaps = |addr: usize, bytes: usize| start < addr + bytes && addr < end;
        if overlaps(self.header.as_ref() as *const Header as usize, size_of::<Header>())
            || overlaps(self.pointers.as_ptr() as usize, std::mem::size_of_val(self.pointers.as_slice()))
            || overlaps(self.states.as_ptr() as usize, self.states.len())
            || overlaps(self.buckets.as_ptr() as usize, std::mem::size_of_val(self.buckets.as_slice()))
        {
            return Err(INVALID_ARG);
        }
        Ok(())
    }

    fn ensure(&mut self, id: u32) -> Result<()> {
        let old = self.pointers.len();
        if (id as usize) < old {
            return Ok(());
        }
        // Move both buffers only after both new allocations have succeeded.
        let count = (id as usize).checked_mul(2).ok_or(OUT_OF_MEMORY)?;
        let mut pointers = zeroed(count)?;
        let mut states = zeroed(count)?;
        pointers[..old].copy_from_slice(&self.pointers);
        states[..old].copy_from_slice(&self.states);
        self.header.pointers = pointers.as_mut_ptr() as usize;
        self.header.states = states.as_mut_ptr() as usize;
        self.header.count = count as u32;
        self.pointers = pointers;
        self.states = states;
        Ok(())
    }

    fn insert(&mut self, id: u32, pointer: usize, state: u8) -> Result<()> {
        self.ensure(id)?;
        self.entries.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
        self.lookup.try_reserve(1).map_err(|_| OUT_OF_MEMORY)?;
        let hash = pointer.to_le_bytes().into_iter().fold(0usize, |h, b| (h * 3) ^ usize::from(b));
        let mask = self.buckets.len() - 1;
        let bucket = &mut self.buckets[hash & mask];
        let mut entry = Box::new(Entry { next: *bucket, pointer, id, state, pad: [0; 3] });
        *bucket = (&mut *entry as *mut Entry) as usize;
        self.lookup.insert(pointer, self.entries.len());
        self.entries.push(entry);
        self.pointers[id as usize] = pointer;
        Ok(())
    }
}

fn mark(state: &mut u8, phase: u8) -> i32 {
    if *state & phase != 0 {
        return 1;
    }
    *state |= phase;
    0
}

// Preview an identity without consuming a phase. The top-level pointer
// marshaller marks that phase only after the entire referent has succeeded.
pub(super) fn seen_pointer(key: usize, pointer: usize, phase: u8) -> Result<bool> {
    let tables = crate::thread::defer_lock(&TABLES);
    let table = tables.get(&key).ok_or(INVALID_ARG)?;
    Ok(table.lookup.get(&pointer).is_some_and(|&index| table.entries[index].state & phase != 0))
}

pub(super) fn seen_id(key: usize, id: u32, phase: u8) -> Result<Option<usize>> {
    let mut tables = crate::thread::defer_lock(&TABLES);
    let table = tables.get_mut(&key).ok_or(INVALID_ARG)?;
    table.ensure(id)?;
    let index = id as usize;
    Ok((table.states[index] & phase != 0).then_some(table.pointers[index]))
}

pub(in super::super) unsafe fn query_pointer(key: usize, pointer: usize, phase: u8, out: *mut u32) -> Result<i32> {
    if !super::super::writable_slot(out) {
        return Err(INVALID_ARG);
    }
    let (id, seen) = {
        let mut tables = crate::thread::defer_lock(&TABLES);
        if pointer == 0 {
            if let Some(table) = tables.get(&key) {
                table.check_output(out)?;
            }
            out.write_unaligned(0);
            return Ok(1);
        }
        let table = tables.get_mut(&key).ok_or(INVALID_ARG)?;
        table.check_output(out)?;
        if let Some(&index) = table.lookup.get(&pointer) {
            let entry = &mut table.entries[index];
            (entry.id, mark(&mut entry.state, phase))
        } else {
            let id = table.header.next_id;
            if id == 0 {
                return Err(BAD);
            }
            table.insert(id, pointer, phase)?;
            table.states[id as usize] = phase;
            table.header.next_id = id + 1;
            (id, 0)
        }
    };
    out.write_unaligned(id);
    Ok(seen)
}

pub(in super::super) unsafe fn query_id(key: usize, id: u32, phase: u8, out: *mut usize) -> Result<i32> {
    if id == 0 {
        return Ok(1); // A null referent leaves the pointer slot untouched.
    }
    if !super::super::writable_slot(out) {
        return Err(INVALID_ARG);
    }
    let (pointer, seen) = {
        let mut tables = crate::thread::defer_lock(&TABLES);
        let table = tables.get_mut(&key).ok_or(INVALID_ARG)?;
        table.check_output(out)?;
        table.ensure(id)?;
        table.header.next_id = table.header.next_id.max(id + 1);
        (table.pointers[id as usize], mark(&mut table.states[id as usize], phase))
    };
    out.write_unaligned(pointer);
    Ok(seen)
}

pub(in super::super) fn insert(key: usize, id: u32, pointer: usize) -> Result<()> {
    let mut tables = crate::thread::defer_lock(&TABLES);
    let table = tables.get_mut(&key).ok_or(INVALID_ARG)?;
    // A previous QueryRefId may have marked this referent before the caller
    // allocated memory. Its phase bits and the pointer's bits are independent.
    table.insert(id, pointer, 0)
}

pub(in super::super) fn free(key: usize, pointer: usize) -> Result<i32> {
    if pointer == 0 {
        return Ok(1);
    }
    let mut tables = crate::thread::defer_lock(&TABLES);
    let table = tables.get_mut(&key).ok_or(INVALID_ARG)?;
    let Some(&index) = table.lookup.get(&pointer) else {
        return Ok(0);
    };
    let entry = &mut table.entries[index];
    let state = table.states.get_mut(entry.id as usize).ok_or(BAD)?;
    if mark(&mut entry.state, FREED) != 0 {
        return Ok(0);
    }
    *state |= FREED;
    Ok(1)
}
