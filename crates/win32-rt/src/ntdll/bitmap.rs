//! Win64 RTL_BITMAP operations. Adapted from Wine 12.0-rc2
//! dlls/ntdll/rtlbitmap.c and dlls/ntdll/tests/rtlbitmap.c.
//! Copyright 2002 Jon Griffiths. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Bit positions are little-endian within ULONGs. Full-buffer operations round
//! up to whole ULONGs, while all searches and counts stop at the logical size.

use std::ptr;

#[derive(Clone, Copy)]
#[repr(C)]
pub struct RtlBitmap {
    size: u32,
    buffer: *mut u32,
}

// The array can be unaligned. Every field is a ULONG, with no inter-field padding.
#[derive(Clone, Copy)]
#[repr(C, packed)]
pub struct RtlBitmapRun {
    start: u32,
    len: u32,
}

const _: () = assert!(std::mem::size_of::<RtlBitmap>() == 16);
const _: () = assert!(std::mem::offset_of!(RtlBitmap, buffer) == 8);
const _: () = assert!(std::mem::size_of::<RtlBitmapRun>() == 8);

impl RtlBitmap {
    unsafe fn load(header: *const Self) -> Option<Self> {
        if header.is_null() {
            return None;
        }
        let map = header.read_unaligned();
        (!map.buffer.is_null()).then_some(map)
    }

    unsafe fn fill(self, value: u8) {
        ptr::write_bytes(
            self.buffer.cast::<u8>(),
            value,
            self.size.div_ceil(32) as usize * 4,
        );
    }

    fn contains(self, start: u32, count: u32) -> bool {
        count != 0 && start < self.size && count <= self.size - start
    }

    unsafe fn change(self, start: u32, count: u32, set: bool) {
        if !self.contains(start, count) {
            return;
        }
        let last = start + (count - 1);
        for i in start / 32..=last / 32 {
            let p = self.buffer.add(i as usize);
            let lo = if i == start / 32 { start % 32 } else { 0 };
            let hi = if i == last / 32 { last % 32 } else { 31 };
            let mask = (u32::MAX << lo) & (u32::MAX >> (31 - hi));
            let old = if mask == u32::MAX {
                0
            } else {
                p.read_unaligned()
            };
            p.write_unaligned(if set { old | mask } else { old & !mask });
        }
    }

    unsafe fn matching_word(self, word: u32, set: bool) -> u32 {
        let bits = self.buffer.add(word as usize).read_unaligned();
        if set {
            bits
        } else {
            !bits
        }
    }

    unsafe fn count(self, set: bool) -> u32 {
        let full = self.size / 32;
        let mut total = 0;
        for i in 0..full {
            total += self.matching_word(i, set).count_ones();
        }
        let tail = self.size % 32;
        if tail != 0 {
            total += (self.matching_word(full, set) & (u32::MAX >> (32 - tail))).count_ones();
        }
        total
    }

    // Return the first matching bit in [from, end), or end on a miss.
    unsafe fn first(self, from: u32, end: u32, set: bool) -> u32 {
        if from >= end {
            return end;
        }
        for i in from / 32..=(end - 1) / 32 {
            let mut word = self.matching_word(i, set);
            if i == from / 32 {
                word &= u32::MAX << (from % 32);
            }
            if word != 0 {
                return (i * 32 + word.trailing_zeros()).min(end);
            }
        }
        end
    }

    // Return the exclusive end of the last match in [0, end), or 0 on a miss.
    unsafe fn last_end(self, mut end: u32, set: bool) -> u32 {
        while end > 0 {
            let i = (end - 1) / 32;
            let word = self.matching_word(i, set) & (u32::MAX >> (31 - (end - 1) % 32));
            if word != 0 {
                return i * 32 + (32 - word.leading_zeros());
            }
            end = i * 32;
        }
        0
    }

    unsafe fn next_run(self, from: u32, set: bool) -> Option<RtlBitmapRun> {
        let start = self.first(from, self.size, set);
        (start < self.size).then(|| RtlBitmapRun {
            start,
            len: self.first(start, self.size, !set) - start,
        })
    }

    unsafe fn find(self, count: u32, hint: u32, set: bool) -> u32 {
        if count == 0 || count > self.size {
            return u32::MAX;
        }
        let hint = if hint > self.size - count { 0 } else { hint };
        // Wrap candidate starts, not the runs themselves. A run beginning
        // before the hint may extend beyond it on the second pass.
        for (mut pos, end) in [(hint, self.size), (0, hint + (count - 1))] {
            while end - pos >= count {
                pos = self.first(pos, end, set);
                if end - pos < count {
                    break;
                }
                let stop = self.first(pos, pos + count, !set);
                if stop == pos + count {
                    return pos;
                }
                pos = stop + 1;
            }
        }
        u32::MAX
    }
}

pub unsafe extern "win64" fn RtlInitializeBitMap(
    header: *mut RtlBitmap,
    buffer: *mut u32,
    size: u32,
) {
    if !header.is_null() {
        // Preserve the Win64 padding between SizeOfBitMap and Buffer.
        ptr::addr_of_mut!((*header).size).write_unaligned(size);
        ptr::addr_of_mut!((*header).buffer).write_unaligned(buffer);
    }
}

pub unsafe extern "win64" fn RtlSetAllBits(header: *mut RtlBitmap) {
    if let Some(map) = RtlBitmap::load(header) {
        map.fill(0xff);
    }
}

pub unsafe extern "win64" fn RtlClearAllBits(header: *mut RtlBitmap) {
    if let Some(map) = RtlBitmap::load(header) {
        map.fill(0);
    }
}

pub unsafe extern "win64" fn RtlSetBits(header: *mut RtlBitmap, start: u32, count: u32) {
    if let Some(map) = RtlBitmap::load(header) {
        map.change(start, count, true);
    }
}

pub unsafe extern "win64" fn RtlClearBits(header: *mut RtlBitmap, start: u32, count: u32) {
    if let Some(map) = RtlBitmap::load(header) {
        map.change(start, count, false);
    }
}

pub unsafe extern "win64" fn RtlAreBitsSet(header: *const RtlBitmap, start: u32, count: u32) -> u8 {
    RtlBitmap::load(header).is_some_and(|map| {
        map.contains(start, count) && map.first(start, start + count, false) == start + count
    }) as u8
}

pub unsafe extern "win64" fn RtlAreBitsClear(
    header: *const RtlBitmap,
    start: u32,
    count: u32,
) -> u8 {
    RtlBitmap::load(header).is_some_and(|map| {
        map.contains(start, count) && map.first(start, start + count, true) == start + count
    }) as u8
}

pub unsafe extern "win64" fn RtlNumberOfSetBits(header: *const RtlBitmap) -> u32 {
    RtlBitmap::load(header).map_or(0, |map| map.count(true))
}

pub unsafe extern "win64" fn RtlNumberOfClearBits(header: *const RtlBitmap) -> u32 {
    RtlBitmap::load(header).map_or(0, |map| map.count(false))
}

pub unsafe extern "win64" fn RtlFindLeastSignificantBit(n: u64) -> i8 {
    if n == 0 {
        -1
    } else {
        n.trailing_zeros() as i8
    }
}

pub unsafe extern "win64" fn RtlFindMostSignificantBit(n: u64) -> i8 {
    63 - n.leading_zeros() as i8
}

pub unsafe extern "win64" fn RtlFindSetBits(
    header: *const RtlBitmap,
    count: u32,
    hint: u32,
) -> u32 {
    RtlBitmap::load(header).map_or(u32::MAX, |map| map.find(count, hint, true))
}

pub unsafe extern "win64" fn RtlFindClearBits(
    header: *const RtlBitmap,
    count: u32,
    hint: u32,
) -> u32 {
    RtlBitmap::load(header).map_or(u32::MAX, |map| map.find(count, hint, false))
}

pub unsafe extern "win64" fn RtlFindSetBitsAndClear(
    header: *mut RtlBitmap,
    count: u32,
    hint: u32,
) -> u32 {
    let start = RtlFindSetBits(header, count, hint);
    if start != u32::MAX {
        RtlClearBits(header, start, count);
    }
    start
}

pub unsafe extern "win64" fn RtlFindClearBitsAndSet(
    header: *mut RtlBitmap,
    count: u32,
    hint: u32,
) -> u32 {
    let start = RtlFindClearBits(header, count, hint);
    if start != u32::MAX {
        RtlSetBits(header, start, count);
    }
    start
}

unsafe fn forward(header: *const RtlBitmap, from: u32, out: *mut u32, set: bool) -> u32 {
    let Some(map) = RtlBitmap::load(header) else {
        return 0;
    };
    if from >= map.size || out.is_null() {
        return 0;
    }
    if let Some(run) = map.next_run(from, set) {
        out.write_unaligned(run.start);
        run.len
    } else {
        out.write_unaligned(u32::MAX);
        0
    }
}

pub unsafe extern "win64" fn RtlFindNextForwardRunSet(
    header: *const RtlBitmap,
    from: u32,
    out: *mut u32,
) -> u32 {
    forward(header, from, out, true)
}

pub unsafe extern "win64" fn RtlFindNextForwardRunClear(
    header: *const RtlBitmap,
    from: u32,
    out: *mut u32,
) -> u32 {
    forward(header, from, out, false)
}

// Wine 12.0-rc2 leaves backward search as a stub. Follow the WDM contract
// for RtlFindLastBackwardRunClear, scanning inclusively from FromIndex.
unsafe fn backward(header: *const RtlBitmap, from: u32, out: *mut u32, set: bool) -> u32 {
    let Some(map) = RtlBitmap::load(header) else {
        return 0;
    };
    if out.is_null() {
        return 0;
    }
    let end = map.last_end(from.saturating_add(1).min(map.size), set);
    if end == 0 {
        return 0;
    }
    let start = map.last_end(end, !set);
    out.write_unaligned(start);
    end - start
}

pub unsafe extern "win64" fn RtlFindLastBackwardRunSet(
    header: *const RtlBitmap,
    from: u32,
    out: *mut u32,
) -> u32 {
    backward(header, from, out, true)
}

pub unsafe extern "win64" fn RtlFindLastBackwardRunClear(
    header: *const RtlBitmap,
    from: u32,
    out: *mut u32,
) -> u32 {
    backward(header, from, out, false)
}

// Order by length, preferring earlier runs in the event of a tie.
fn rank(run: RtlBitmapRun) -> (u32, std::cmp::Reverse<u32>) {
    (run.len, std::cmp::Reverse(run.start))
}

// Maintain a bounded min-heap in the caller's run array. The preallocated
// guest buffer bounds both the work per run and the storage requirement.
fn sift_down(heap: &mut [RtlBitmapRun], mut i: usize) {
    while 2 * i + 1 < heap.len() {
        let mut child = 2 * i + 1;
        if child + 1 < heap.len() && rank(heap[child + 1]) < rank(heap[child]) {
            child += 1;
        }
        if rank(heap[i]) <= rank(heap[child]) {
            break;
        }
        heap.swap(i, child);
        i = child;
    }
}

unsafe fn runs(
    header: *const RtlBitmap,
    out: *mut RtlBitmapRun,
    capacity: u32,
    longest: bool,
    set: bool,
) -> u32 {
    if capacity == 0 {
        return u32::MAX;
    }
    let Some(map) = RtlBitmap::load(header) else {
        return 0;
    };
    if out.is_null() {
        return 0;
    }
    let mut next = 0;
    let mut n = 0usize;
    while n < capacity as usize {
        let Some(run) = map.next_run(next, set) else {
            break;
        };
        out.add(n).write_unaligned(run);
        n += 1;
        next = run.start + run.len;
    }
    if longest && n != 0 {
        // Only borrow initialized records. RtlBitmapRun has alignment 1.
        let heap = std::slice::from_raw_parts_mut(out, n);
        for i in (0..n / 2).rev() {
            sift_down(heap, i);
        }
        while let Some(run) = map.next_run(next, set) {
            if rank(run) > rank(heap[0]) {
                heap[0] = run;
                sift_down(heap, 0);
            }
            next = run.start + run.len;
        }
        // WDM specifies a descending result, even when every run fits.
        for last in (1..n).rev() {
            heap.swap(0, last);
            sift_down(&mut heap[..last], 0);
        }
    }
    n as u32
}

pub unsafe extern "win64" fn RtlFindSetRuns(
    header: *const RtlBitmap,
    out: *mut RtlBitmapRun,
    capacity: u32,
    longest: u8,
) -> u32 {
    runs(header, out, capacity, longest != 0, true)
}

pub unsafe extern "win64" fn RtlFindClearRuns(
    header: *const RtlBitmap,
    out: *mut RtlBitmapRun,
    capacity: u32,
    longest: u8,
) -> u32 {
    runs(header, out, capacity, longest != 0, false)
}

unsafe fn longest_run(header: *const RtlBitmap, out: *mut u32, set: bool) -> u32 {
    let mut run = RtlBitmapRun { start: 0, len: 0 };
    if runs(header, &mut run, 1, true, set) == 1 && !out.is_null() {
        out.write_unaligned(run.start);
    }
    run.len
}

pub unsafe extern "win64" fn RtlFindLongestRunSet(header: *const RtlBitmap, out: *mut u32) -> u32 {
    longest_run(header, out, true)
}

pub unsafe extern "win64" fn RtlFindLongestRunClear(
    header: *const RtlBitmap,
    out: *mut u32,
) -> u32 {
    longest_run(header, out, false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn unaligned_bitmap_obeys_length_and_word_boundaries() {
        unsafe {
            let mut descriptor = [0xabu8; 18];
            let header = descriptor.as_mut_ptr().add(1).cast::<RtlBitmap>();
            let mut storage = [0xcdu8; 14];
            let buf = storage.as_mut_ptr().add(1).cast::<u32>();
            RtlInitializeBitMap(header, buf, 66);
            assert_eq!(&descriptor[5..9], &[0xab; 4]);
            RtlClearAllBits(header);
            RtlSetBits(header, 31, 34);
            assert_eq!(buf.read_unaligned(), 0x8000_0000);
            assert_eq!(buf.add(1).read_unaligned(), u32::MAX);
            assert_eq!(buf.add(2).read_unaligned(), 1);
            assert_eq!(RtlAreBitsSet(header, 31, 34), 1);
            assert_eq!(RtlAreBitsSet(header, 31, 35), 0);
            assert_eq!(RtlNumberOfClearBits(header), 32);
            assert_eq!(RtlFindSetBits(header, 34, 32), 31);
            assert_eq!(RtlFindSetBitsAndClear(header, 34, 0), 31);
            assert_eq!(RtlFindClearBitsAndSet(header, 66, u32::MAX), 0);
            assert_eq!(RtlFindClearBits(header, 1, 0), u32::MAX);
            assert_eq!(RtlFindSetBits(header, 0, 0), u32::MAX);
            RtlSetAllBits(header);
            assert_eq!(RtlNumberOfSetBits(header), 66);
            assert_eq!(buf.add(2).read_unaligned(), u32::MAX);
            RtlClearBits(header, 65, 2);
            RtlClearBits(header, u32::MAX, 4);
            assert_eq!(RtlAreBitsClear(header, 65, 1), 0);
            assert_eq!(RtlAreBitsSet(header, 66, 1), 0);
            assert_eq!((storage[0], storage[13]), (0xcd, 0xcd));
        }
    }

    #[test]
    fn find_runs_matches_exhaustive_reference_for_every_byte() {
        unsafe {
            for pattern in 0..=255u32 {
                let mut word = pattern | 0xffff_ff00;
                let mut map = RtlBitmap {
                    size: 8,
                    buffer: &mut word,
                };
                for target in [true, false] {
                    let matches = |bit: u32| ((pattern >> bit) & 1 != 0) == target;
                    let mut expected = Vec::new();
                    for start in 0..8 {
                        if matches(start) && (start == 0 || !matches(start - 1)) {
                            let end = (start..8).find(|&i| !matches(i)).unwrap_or(8);
                            expected.push((start, end - start));
                        }
                    }
                    expected.sort_by_key(|&(start, len)| (std::cmp::Reverse(len), start));
                    let mut results = [RtlBitmapRun { start: 0, len: 0 }; 2];
                    let n = runs(&mut map, results.as_mut_ptr(), 2, true, target) as usize;
                    let actual: Vec<_> = results[..n].iter().map(|r| (r.start, r.len)).collect();
                    assert_eq!(actual, expected[..expected.len().min(2)]);
                    for count in 1..=8 {
                        for hint in 0..=8 {
                            let want = (hint..8)
                                .chain(0..hint)
                                .find(|&i| i + count <= 8 && (i..i + count).all(matches))
                                .unwrap_or(u32::MAX);
                            assert_eq!(
                                map.find(count, hint, target),
                                want,
                                "pattern={pattern:#x}, count={count}, hint={hint}"
                            );
                        }
                    }
                    for from in 0..8 {
                        let mut start = u32::MAX;
                        let found = backward(&map, from, &mut start, target);
                        let last = (0..=from).rev().find(|&i| matches(i));
                        let first =
                            last.map(|i| (0..=i).rev().take_while(|&j| matches(j)).last().unwrap());
                        assert_eq!(
                            (start, found),
                            first
                                .map(|i| (i, last.unwrap() - i + 1))
                                .unwrap_or((u32::MAX, 0))
                        );
                    }
                }
            }
            assert_eq!(RtlFindMostSignificantBit(0), -1);
            assert_eq!(RtlFindLeastSignificantBit(0), -1);
            assert_eq!(RtlFindMostSignificantBit((1u64 << 63) | 8), 63);
            assert_eq!(RtlFindLeastSignificantBit((1u64 << 63) | 8), 3);
        }
    }
}
