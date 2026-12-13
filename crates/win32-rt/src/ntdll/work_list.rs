//! In-memory Win64 WOW64 list helpers. Adapted from Wine 12.0-rc2
//! dlls/ntdll/process.c, tests/wow64.c and include/winternl.h.
//! Copyright 1996-1998 Marcus Meissner, 2018 Alexandre Julliard.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! No process connection or foreign memory is used. A shared gate makes
//! read-modify-write indivisible among these calls, including odd-addressed
//! list heads on an ARM host. The guest owns all list storage.

use super::registry::{read, writable, write};
use std::{collections::HashSet, ffi::c_void, ptr::null_mut, sync::Mutex};

const FLUSH: u32 = 0x8000_0000;
static GATE: Mutex<()> = Mutex::new(());

struct Head {
    base: *mut u8,
    first: u32,
    counter: u32,
}

impl Head {
    unsafe fn get(base: *mut u8) -> Option<Self> {
        writable(base, 8).ok()?;
        let header = u64::from_le_bytes(read(base).ok()?);
        Some(Self {
            base,
            first: header as u32,
            counter: (header >> 32) as u32,
        })
    }
    unsafe fn replace(&self, first: u32) -> bool {
        let value = (u64::from(self.counter.wrapping_add(1)) << 32) | u64::from(first);
        write(self.base, &value.to_le_bytes()).is_ok()
    }
    fn link(&self, offset: u32) -> Option<*mut u8> {
        if !(8..FLUSH).contains(&offset) {
            return None;
        }
        let entry = (self.base as usize).checked_add(offset as usize)? as *mut u8;
        writable(entry, 4).ok()?;
        Some(entry)
    }
}

unsafe fn push(list: *mut u8, entry: *mut u8, work: bool) -> u8 {
    let _guard = GATE.lock().unwrap();
    let Some(head) = Head::get(list) else {
        return 0;
    };
    let Some(offset) = (entry as usize)
        .checked_sub(list as usize)
        .and_then(|v| u32::try_from(v).ok())
    else {
        return 0;
    };
    if head.link(offset).is_none()
        || (head.first & !FLUSH) == offset
        || (!work && head.first & FLUSH != 0)
    {
        return 0;
    }
    if write(entry, &head.first.to_le_bytes()).is_err() {
        return 0;
    }
    head.replace(offset | (head.first & FLUSH)) as u8
}

pub unsafe extern "win64" fn RtlWow64PushCrossProcessWorkOntoFreeList(
    list: *mut u8,
    entry: *mut u8,
) -> u8 {
    push(list, entry, false)
}

pub unsafe extern "win64" fn RtlWow64PushCrossProcessWorkOntoWorkList(
    list: *mut u8,
    entry: *mut u8,
    out: *mut *mut c_void,
) -> u8 {
    if write(out.cast(), &[0; 8]).is_err() {
        return 0;
    }
    push(list, entry, true)
}

pub unsafe extern "win64" fn RtlWow64RequestCrossProcessHeavyFlush(list: *mut u8) -> u8 {
    let _guard = GATE.lock().unwrap();
    let Some(head) = Head::get(list) else {
        return 0;
    };
    head.replace(head.first | FLUSH) as u8
}

pub unsafe extern "win64" fn RtlWow64PopCrossProcessWorkFromFreeList(list: *mut u8) -> *mut u8 {
    let _guard = GATE.lock().unwrap();
    let Some(head) = Head::get(list) else {
        return null_mut();
    };
    let Some(entry) = head.link(head.first) else {
        return null_mut();
    };
    let Ok(next) = read(entry).map(u32::from_le_bytes) else {
        return null_mut();
    };
    if next == head.first || next != 0 && head.link(next).is_none() {
        return null_mut();
    }
    if !head.replace(next) || write(entry, &[0; 4]).is_err() {
        return null_mut();
    }
    entry
}

pub unsafe extern "win64" fn RtlWow64PopAllCrossProcessWorkFromWorkList(
    list: *mut u8,
    flush: *mut u8,
) -> *mut u8 {
    let _guard = GATE.lock().unwrap();
    let Some(head) = Head::get(list) else {
        return null_mut();
    };
    if writable(flush, 1).is_err() {
        return null_mut();
    }

    // Check all links before detaching the list. Malformed cycles must not
    // leave a partially reversed chain or hang the loader.
    let mut entries = Vec::new();
    let mut seen = HashSet::new();
    let mut pos = head.first & !FLUSH;
    while pos != 0 {
        let Some(entry) = head.link(pos) else {
            return null_mut();
        };
        if seen.try_reserve(1).is_err() || !seen.insert(pos) || entries.try_reserve(1).is_err() {
            return null_mut();
        }
        let Ok(next) = read(entry).map(u32::from_le_bytes) else {
            return null_mut();
        };
        entries.push((entry, pos));
        pos = next & !FLUSH;
    }
    if head.first != 0 && !head.replace(0) {
        return null_mut();
    }
    if write(flush, &[(head.first & FLUSH != 0) as u8]).is_err() {
        return null_mut();
    }
    let mut previous = 0u32;
    let mut first = null_mut();
    for (entry, offset) in entries {
        if write(entry, &previous.to_le_bytes()).is_err() {
            return null_mut();
        }
        first = entry;
        previous = offset;
    }
    first
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn odd_heads_preserve_order_payload_counter_and_flush() {
        unsafe {
            let mut buf = [0x5au8; 160];
            buf[1..17].fill(0);
            let free = buf.as_mut_ptr().add(1);
            let work = free.add(8);
            let a = free.add(48);
            let b = free.add(88);
            let count = |p: *mut u8| p.add(4).cast::<u32>().read_unaligned();
            for node in [a, b] {
                assert_eq!(RtlWow64PushCrossProcessWorkOntoFreeList(free, node), 1);
            }
            let mut out = 1usize as *mut c_void;
            for node in [b, a] {
                assert_eq!(RtlWow64PopCrossProcessWorkFromFreeList(free), node);
                assert_eq!(node.cast::<u32>().read_unaligned(), 0);
                assert_eq!(
                    RtlWow64PushCrossProcessWorkOntoWorkList(work, node, &mut out),
                    1
                );
                assert!(out.is_null());
                assert_eq!(*node.add(4), 0x5a);
                assert_eq!(RtlWow64RequestCrossProcessHeavyFlush(work), 1);
            }
            assert_eq!(count(free), 4);
            let mut flush = 3;
            assert_eq!(
                RtlWow64PopAllCrossProcessWorkFromWorkList(work, &mut flush),
                b
            );
            assert_eq!((count(work), flush), (5, 1));
            assert_eq!(b.cast::<u32>().read_unaligned(), 40);
            assert_eq!(a.cast::<u32>().read_unaligned(), 0);
            assert!(RtlWow64PopAllCrossProcessWorkFromWorkList(work, &mut flush).is_null());
            assert_eq!((count(work), flush), (5, 0));
            assert!(RtlWow64PopCrossProcessWorkFromFreeList(free).is_null());
        }
    }
    #[test]
    fn cyclic_work_list_preserves_header_links_and_output() {
        let mut words = [8u32, 1, 12, 8];
        let mut flush = 0xaa;
        unsafe {
            assert!(RtlWow64PopAllCrossProcessWorkFromWorkList(
                words.as_mut_ptr().cast(),
                &mut flush
            )
            .is_null());
        }
        assert_eq!((words, flush), ([8, 1, 12, 8], 0xaa));
    }
}
