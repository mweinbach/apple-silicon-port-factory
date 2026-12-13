//! Data-only, single-page PE relocation arithmetic.
//!
//! Adapted from Wine 12.0-rc2 dlls/ntdll/{loader.c,tests/rtl.c} and
//! include/winternl.h. Copyright 1995, 2003 Alexandre Julliard
//! Copyright 2002 Dmitry Timoshkov for CodeWeavers
//! Copyright 2003 Thomas Mertes
//! Copyright 2025 Zhiyi Zhang for CodeWeavers
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! The PE format assigns 12 bits to a byte offset in a 4 KiB page.
//! Both buffers here must be ordinary, directly accessible, private RW
//! guest data. No image, mapped view, executable or protected page is
//! accepted. The caller owns the buffers for the duration of the call.

use crate::kernel32::memory::with_private_rw_ranges;
use pe_image::consts::{
    IMAGE_REL_BASED_ABSOLUTE, IMAGE_REL_BASED_DIR64, IMAGE_REL_BASED_HIGH, IMAGE_REL_BASED_HIGHLOW,
    IMAGE_REL_BASED_LOW,
};
use pe_image::{apply_relocations, BaseReloc};
use std::ffi::c_void;
use std::ops::Range;
use std::ptr::{copy_nonoverlapping, null_mut};

const PAGE_BYTES: usize = 1 << 12;
// Bound work even for repeated offsets and ABSOLUTE padding entries.
const MAX_ENTRIES: usize = PAGE_BYTES;

// IMAGE_BASE_RELOCATION. Only the address of the next block is returned.
// The count argument is in USHORT entries, excluding the block header.
#[repr(C)]
pub struct RelocationBlock {
    virtual_address: u32,
    size_of_block: u32,
}

struct Update {
    page: *mut u8,
    table: *const u8,
    descriptors: Vec<u8>,
    slots: Vec<Range<usize>>,
    before: Vec<u8>,
    after: Vec<u8>,
}

// All guest accesses occur inside with_private_rw_ranges. Its VM lock
// protects the mapping and permissions during each short copy. No guest
// callbacks, allocation, VM queries or arithmetic helpers run under it.
unsafe fn unchanged(start: *const u8, saved: &[u8]) -> bool {
    saved
        .iter()
        .enumerate()
        .all(|(i, &byte)| start.add(i).read() == byte)
}

impl Update {
    unsafe fn prepare(page: *mut u8, table: *const u8, count: usize, delta: isize) -> Option<Self> {
        if !(1..=MAX_ENTRIES).contains(&count) {
            return None;
        }
        let len = count * 2;
        let table_end = (table as usize).checked_add(len)?;
        let mut descriptors = vec![0u8; len];
        with_private_rw_ranges(&[(table as usize, len)], || {
            copy_nonoverlapping(table, descriptors.as_mut_ptr(), len);
        })?;

        let mut slots = Vec::with_capacity(count);
        let mut relocs = Vec::with_capacity(count);
        let mut extent = 1; // Require a valid data page even for a padding-only block.
        for word in descriptors.chunks_exact(2) {
            let word = u16::from_le_bytes([word[0], word[1]]);
            let kind = (word >> 12) as u8;
            let width = match kind {
                IMAGE_REL_BASED_ABSOLUTE => continue,
                IMAGE_REL_BASED_HIGH | IMAGE_REL_BASED_LOW => 2,
                IMAGE_REL_BASED_HIGHLOW => 4,
                IMAGE_REL_BASED_DIR64 => 8,
                _ => return None,
            };
            let offset = (word & 0xfff) as usize;
            let end = offset + width;
            if end > PAGE_BYTES {
                return None;
            }
            extent = extent.max(end);
            slots.push(offset..end);
            relocs.push(BaseReloc {
                rva: offset as u32,
                kind,
                addend: 0,
            });
        }
        let page_end = (page as usize).checked_add(extent)?;
        if (page as usize) < table_end && (table as usize) < page_end {
            return None;
        }

        // Never copy gaps between the affected words. Keep the original
        // descriptor order, including repeated or overlapping data slots.
        let mut before = vec![0u8; extent];
        with_private_rw_ranges(&[(page as usize, extent)], || {
            for range in &slots {
                copy_nonoverlapping(
                    page.add(range.start),
                    before.as_mut_ptr().add(range.start),
                    range.len(),
                );
            }
        })?;
        let mut after = before.clone();
        apply_relocations(&mut after, &relocs, delta as i64).ok()?;
        Some(Self {
            page,
            table,
            descriptors,
            slots,
            before,
            after,
        })
    }

    unsafe fn publish(&self) -> bool {
        let ranges = [
            (self.table as usize, self.descriptors.len()),
            (self.page as usize, self.before.len()),
        ];
        with_private_rw_ranges(&ranges, || {
            if !unchanged(self.table, &self.descriptors)
                || self.slots.iter().any(|range| {
                    !unchanged(self.page.add(range.start), &self.before[range.clone()])
                })
            {
                return false;
            }
            for range in &self.slots {
                copy_nonoverlapping(
                    self.after.as_ptr().add(range.start),
                    self.page.add(range.start),
                    range.len(),
                );
            }
            true
        })
        .unwrap_or(false)
    }
}

// Wine's C declaration uses INT_PTR for delta, as does PHNT ntldr.h
// (LONG_PTR). Do not narrow the fourth Win64 argument to the spec's long.
pub unsafe extern "win64" fn LdrProcessRelocationBlock(
    page: *mut c_void,
    count: u32,
    entries: *const u16,
    delta: isize,
) -> *mut RelocationBlock {
    if count == 0 {
        return entries.cast_mut().cast();
    }
    let Some(update) = Update::prepare(page.cast(), entries.cast(), count as usize, delta) else {
        return null_mut();
    };
    if !update.publish() {
        return null_mut();
    }
    entries.wrapping_add(count as usize).cast_mut().cast()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{
        virtual_alloc, virtual_free, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READONLY,
        PAGE_READWRITE,
    };

    struct Data(usize);

    impl Data {
        fn new(ty: u32, protection: u32) -> Self {
            Self(unsafe { virtual_alloc(0, 4 * PAGE_BYTES, ty, protection).unwrap() })
        }

        fn buffers(&self) -> (*mut u8, *mut u16) {
            ((self.0 + 1) as _, (self.0 + 2 * PAGE_BYTES + 1) as _)
        }
    }

    impl Drop for Data {
        fn drop(&mut self) {
            unsafe { virtual_free(self.0, 0, MEM_RELEASE).unwrap() };
        }
    }

    #[test]
    fn relocation_export_has_pointer_width_diff_and_address() {
        let entry: unsafe extern "win64" fn(
            *mut c_void,
            u32,
            *const u16,
            isize,
        ) -> *mut RelocationBlock = LdrProcessRelocationBlock;
        assert_eq!(std::mem::size_of::<RelocationBlock>(), 8);
        assert_eq!(
            crate::lookup("ntdll.dll", "LdrProcessRelocationBlock"),
            Some(entry as *const ())
        );
    }

    #[test]
    fn wine_vectors_and_full_width_delta_use_only_the_described_bytes() {
        let data = Data::new(MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        let (page, words) = data.buffers();
        unsafe {
            let run = |n, diff| LdrProcessRelocationBlock(page.cast(), n, words, diff);
            assert_eq!(run(0, 77), words.cast());
            page.sub(1).write_bytes(0xcc, PAGE_BYTES + 2);
            page.cast::<u32>().write_unaligned(0x50005);
            words.write_unaligned(0x3000);
            assert_eq!(run(1, 0x500050), words.add(1).cast());
            assert_eq!(page.cast::<u32>().read_unaligned(), 0x550055);

            page.cast::<u16>().write_unaligned(0x505);
            page.add(2).cast::<u16>().write_unaligned(0x505);
            let wide = page.add(PAGE_BYTES - 8).cast::<u64>();
            wide.write_unaligned(u64::MAX);
            for (i, code) in [0x1000, 0x2002, 0, 0xaff8].into_iter().enumerate() {
                words.add(i).write_unaligned(code);
            }
            let diff = (1isize << 49) | 0x500060;
            assert_eq!(run(4, diff), words.add(4).cast());
            assert_eq!(page.cast::<u16>().read_unaligned(), 0x555);
            assert_eq!(page.add(2).cast::<u16>().read_unaligned(), 0x565);
            assert_eq!(wide.read_unaligned(), diff as u64 - 1);
            assert_eq!(page.sub(1).read(), 0xcc);
            assert_eq!(page.add(PAGE_BYTES).read(), 0xcc);
            assert!((4..PAGE_BYTES - 8).all(|i| page.add(i).read() == 0xcc));

            // A repeated slot is adjusted in order. The second calculation
            // must see the first one's result rather than the original.
            words.write_unaligned(0x2000);
            words.add(1).write_unaligned(0x2000);
            assert_eq!(run(2, -1), words.add(2).cast());
            assert_eq!(page.cast::<u16>().read_unaligned(), 0x553);
        }
    }

    #[test]
    fn bad_blocks_and_nonprivate_or_uncommitted_buffers_do_not_write() {
        let data = Data::new(MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        let readonly = Data::new(MEM_COMMIT | MEM_RESERVE, PAGE_READONLY);
        let reserved = Data::new(MEM_RESERVE, PAGE_READWRITE);
        let (page, words) = data.buffers();
        unsafe {
            let reject = |p: *mut u8, n, w| {
                assert!(LdrProcessRelocationBlock(p.cast(), n, w, 1).is_null());
            };
            page.cast::<u64>().write_unaligned(0x11223344);
            words.write_unaligned(0x3000);
            for code in [0x4004, 0xf000, 0xaff9, 0x3fff, 0x1fff] {
                words.add(1).write_unaligned(code);
                reject(page, 2, words);
            }
            reject(page, MAX_ENTRIES as u32 + 1, words);
            reject(page, 1, usize::MAX as _);
            reject(usize::MAX as _, 1, words);
            reject(words.cast(), 1, words);
            let mut foreign = 0x22334455u32;
            reject((&mut foreign as *mut u32).cast(), 1, words);
            reject(page, 1, &0x3000u16);
            for (other, metadata) in [readonly.buffers(), reserved.buffers()] {
                reject(other, 1, words);
                reject(page, 1, metadata);
            }
            assert_eq!(foreign, 0x22334455);
            assert_eq!(page.cast::<u64>().read_unaligned(), 0x11223344);
            assert_eq!(words.read_unaligned(), 0x3000);
        }
    }

    #[test]
    fn changed_descriptors_or_data_cannot_publish_a_partial_update() {
        let data = Data::new(MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
        let (page, words) = data.buffers();
        unsafe {
            page.cast::<u32>().write_unaligned(0x12345678);
            words.write_unaligned(0x2000);
            words.add(1).write_unaligned(0x2002);
            let pending = Update::prepare(page, words.cast(), 2, 1).unwrap();
            words.add(1).write_unaligned(0x2004);
            assert!(!pending.publish());
            assert_eq!(page.cast::<u32>().read_unaligned(), 0x12345678);
            words.add(1).write_unaligned(0x2002);
            page.add(2).cast::<u16>().write_unaligned(0xaaaa);
            assert!(!pending.publish());
            assert_eq!(page.cast::<u32>().read_unaligned(), 0xaaaa5678);
        }
    }
}
