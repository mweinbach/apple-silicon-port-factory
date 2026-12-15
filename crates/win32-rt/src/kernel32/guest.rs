//! Checked transfers for byte-packed Win32 structures. Stage guest data
//! before taking a registry lock or performing an irreversible operation.
//! The memory layer also handles 4 KiB subpages that cannot be addressed
//! directly on a host with a larger page size.

use super::memory;
use super::memory::{guest_io_accessible, read_guest_io_bytes, write_guest_io_bytes};
use crate::heap::{OutputSpan, OutputWatch};
use crate::types::{err, BOOL, FALSE};

pub(crate) fn fail(status: u32) -> BOOL {
    crate::teb::set_last_error(status);
    FALSE
}

pub(crate) fn writable<T>(dst: *mut T, len: usize) -> bool {
    guest_io_accessible(dst as usize, len, true)
}

pub(crate) unsafe fn read<const N: usize>(src: *const u8) -> Result<[u8; N], u32> {
    let mut bytes = [0; N];
    if !guest_io_accessible(src as usize, N, false) || read_guest_io_bytes(src, &mut bytes).is_err()
    {
        return Err(err::ERROR_NOACCESS);
    }
    Ok(bytes)
}

pub(crate) unsafe fn write<T>(dst: *mut T, bytes: &[u8]) -> Result<(), u32> {
    if !writable(dst, bytes.len()) || write_guest_io_bytes(dst.cast(), bytes).is_err() {
        return Err(err::ERROR_NOACCESS);
    }
    Ok(())
}

/// Pin the allocation containing a variable-size record while reading its
/// framing and payload separately. The anchor can be a header or a trailer.
pub(crate) struct RecordInput {
    anchor: OutputWatch,
    generation: Option<u64>,
}

impl RecordInput {
    pub(crate) fn new(addr: usize, len: usize) -> Option<Self> {
        let anchor = OutputWatch::new(addr, len)?;
        let generation = memory::allocation_generation(addr);
        guest_io_accessible(addr, len, false).then_some(Self { anchor, generation })
    }

    pub(crate) unsafe fn copy(&self, src: *const u8, bytes: &mut [u8]) -> bool {
        if bytes.is_empty() {
            return true;
        }
        let addr = src as usize;
        let Some(range) = OutputWatch::new(addr, bytes.len()) else {
            return false;
        };
        if !guest_io_accessible(addr, bytes.len(), false) {
            return false;
        }
        self.anchor
            .with_pair(&range, || match self.generation {
                Some(id) => memory::read_guest_io_generation(src, bytes, id).is_ok(),
                None => {
                    memory::allocation_generation(addr).is_none()
                        && guest_io_accessible(addr, bytes.len(), false)
                        && read_guest_io_bytes(src, bytes).is_ok()
                }
            })
            .unwrap_or(false)
    }

    pub(crate) unsafe fn wide_bytes(src: *const u16, limit: usize) -> Result<Vec<u8>, u32> {
        let input = Self::new(src as usize, 2).ok_or(err::ERROR_NOACCESS)?;
        if input.generation.is_none() {
            // Don't copy past the terminator of a stack or heap string.
            return input
                .anchor
                .with_live(|| string_bytes(src.cast(), 2, limit))
                .ok_or(err::ERROR_NOACCESS)?;
        }
        let max = limit.checked_mul(2).ok_or(err::ERROR_INVALID_PARAMETER)?;
        let mut bytes = Vec::new();
        let mut chunk = [0u8; 4096];
        while bytes.len() < max {
            let at = src.cast::<u8>().wrapping_add(bytes.len());
            let len = ((4096 - (at as usize & 4095)) & !1)
                .max(2)
                .min(max - bytes.len());
            if !input.copy(at, &mut chunk[..len]) {
                return Err(err::ERROR_NOACCESS);
            }
            if let Some(i) = chunk[..len].chunks_exact(2).position(|u| u == [0, 0]) {
                bytes.extend_from_slice(&chunk[..i * 2]);
                return Ok(bytes);
            }
            bytes.extend_from_slice(&chunk[..len]);
        }
        Err(err::ERROR_INVALID_PARAMETER)
    }
}

/// Capture disjoint result fields before calling a guest provider. On
/// return, publish all fields together or none if any allocation retired.
pub(crate) struct OutputBatch<const N: usize> {
    fields: [(OutputWatch, usize, usize, Option<u64>); N],
}

impl OutputBatch<1> {
    /// The initialized part of a variable-size output may only be known
    /// after a blocking call. Keep the original allocation and heap watch.
    pub(crate) fn subrange(mut self, offset: usize, len: usize) -> Option<Self> {
        let (_, base, capacity, _) = &mut self.fields[0];
        if len == 0 || offset.checked_add(len)? > *capacity {
            return None;
        }
        *base += offset;
        *capacity = len;
        Some(self)
    }
}

impl<const N: usize> OutputBatch<N> {
    /// For contracts with a specified store order and legal aliasing. Each
    /// destination retains its original watch, including in/out capacities.
    /// Sources must be private snapshots, never borrowed from the outputs.
    pub(crate) unsafe fn publish_ordered(parts: [OutputBatch<1>; N], bytes: [&[u8]; N]) -> bool {
        let fields = parts.map(|part| {
            let [field] = part.fields;
            field
        });
        Self { fields }.publish(bytes)
    }

    /// Keep the asynchronous fields pinned after publishing a synchronous
    /// result (for example a device handle alongside an OVERLAPPED).
    pub(crate) fn into_parts(self) -> [OutputBatch<1>; N] {
        self.fields.map(|field| OutputBatch { fields: [field] })
    }

    /// Combine already-watched outputs without reacquiring an allocation
    /// that may have been replaced since its input length was read.
    pub(crate) fn join(parts: [OutputBatch<1>; N]) -> Option<Self> {
        let fields = parts.map(|p| {
            let [field] = p.fields;
            field
        });
        for (i, &(_, addr, len, _)) in fields.iter().enumerate() {
            if fields[..i].iter().any(|&(_, p, n, _)| addr < p + n && p < addr + len) {
                return None;
            }
        }
        Some(Self { fields })
    }

    pub(crate) fn capture(ranges: [(usize, usize); N]) -> Option<Self> {
        Self::capture_after(None, ranges)
    }

    /// Keep the original watch on an in/out length while the provider
    /// computes the exact extent of its other outputs.
    pub(crate) fn capture_after(
        first: Option<OutputBatch<1>>,
        ranges: [(usize, usize); N],
    ) -> Option<Self> {
        let mut pinned = first.map(|batch| {
            let [field] = batch.fields;
            field
        });
        let mut fields = Vec::with_capacity(N);
        for (i, (addr, len)) in ranges.iter().copied().enumerate() {
            let end = addr.checked_add(len)?;
            if addr == 0
                || len == 0
                || end > isize::MAX as usize
                || ranges[..i].iter().any(|&(p, n)| addr < p + n && p < end)
            {
                return None;
            }
            if let Some(field) = pinned.take() {
                if (field.1, field.2) != (addr, len) {
                    return None;
                }
                fields.push(field);
                continue;
            }
            let watch = OutputWatch::new(addr, len)?;
            let generation = memory::allocation_generation(addr);
            if !guest_io_accessible(addr, len, true)
                || memory::allocation_generation(end - 1) != generation
            {
                return None;
            }
            fields.push((watch, addr, len, generation));
        }
        Some(Self {
            fields: fields.try_into().ok()?,
        })
    }

    /// Read a capacity from the same allocation that will receive the result.
    pub(crate) unsafe fn read_count(&self, index: usize) -> Option<u32> {
        let (watch, addr, len, generation) = self.fields.get(index)?;
        if *len != 4 {
            return None;
        }
        watch.with_live(|| {
            let src = *addr as *const u8;
            let bytes = if let Some(id) = generation {
                let mut bytes = [0; 4];
                memory::read_guest_io_generation(src, &mut bytes, *id).ok()?;
                bytes
            } else {
                if memory::allocation_generation(*addr).is_some() {
                    return None;
                }
                read(src).ok()?
            };
            Some(u32::from_le_bytes(bytes))
        })?
    }

    /// Some contracts clear a single field on entry or allocation failure.
    /// Use the original watch for that store as well as the final batch.
    pub(crate) unsafe fn publish_field(&self, index: usize, bytes: &[u8]) -> bool {
        let Some((watch, addr, len, generation)) = self.fields.get(index) else {
            return false;
        };
        *len == bytes.len()
            && watch
                .with_live(|| memory::write_guest_io_batch([(*addr, *generation, bytes)]).is_some())
                .unwrap_or(false)
    }

    pub(crate) unsafe fn publish(&self, bytes: [&[u8]; N]) -> bool {
        if self
            .fields
            .iter()
            .zip(bytes)
            .any(|(field, src)| field.2 != src.len())
        {
            return false;
        }
        let outputs: [_; N] =
            std::array::from_fn(|i| (self.fields[i].1, self.fields[i].3, bytes[i]));
        OutputWatch::with_all(self.fields.each_ref().map(|f| &f.0), || {
            memory::write_guest_io_batch(outputs).is_some()
        })
        .unwrap_or(false)
    }

    /// Publish sorted, non-overlapping result slots in a private reservation
    /// together with the caller's watched fields. Never rewrite the input
    /// bytes between slots, which may already belong to the next submission.
    pub(crate) unsafe fn publish_with_slots(
        &self,
        bytes: [&[u8]; N],
        owner: memory::GuestReservation,
        slots: &[(usize, [u8; 8])],
    ) -> bool {
        if slots.is_empty() {
            return self.publish(bytes);
        }
        let mut next = 0;
        for &(offset, _) in slots {
            if offset < next || offset.checked_add(8).is_none_or(|end| end > owner.size()) {
                return false;
            }
            let start = owner.base() + offset;
            if self.fields.iter().any(|&(_, addr, len, _)| addr < start + 8 && start < addr + len) {
                return false;
            }
            next = offset + 8;
        }
        if self.fields.iter().zip(bytes).any(|(field, src)| field.2 != src.len()) {
            return false;
        }
        let fields = self.fields.iter().zip(bytes).map(|(field, src)| (field.1, field.3, src));
        let extra = slots.iter().map(|(offset, data)| {
            (owner.base() + offset, Some(owner.generation()), data.as_slice())
        });
        OutputWatch::with_all(self.fields.each_ref().map(|f| &f.0), || {
            memory::write_guest_io_records(fields.chain(extra)).is_some()
        }).unwrap_or(false)
    }
}

/// A DWORD written both before and after an operation. Dirty write-watch
/// pages can be rearmed between writes even when initially host-writable.
pub(crate) enum WatchedDword {
    Span {
        ptr: *mut u32,
        span: OutputSpan,
    },
    Staged {
        ptr: *mut u32,
        watch: OutputWatch,
        generation: u64,
    },
}

impl WatchedDword {
    pub(crate) unsafe fn capture(ptr: *mut u32) -> Option<Self> {
        let addr = ptr as usize;
        if ptr.is_null() || addr.checked_add(4)? > isize::MAX as usize {
            return None;
        }
        if memory::needs_io_write_staging(addr, 4) || memory::write_watch_allocation(addr) {
            let watch = OutputWatch::new(addr, 4)?;
            let generation = memory::allocation_generation(addr)?;
            return guest_io_accessible(addr, 4, true).then_some(Self::Staged {
                ptr,
                watch,
                generation,
            });
        }
        let span = OutputSpan::capture(addr, 4, |a, n| memory::inaccessible(a, n, true).is_none())?;
        Some(Self::Span { ptr, span })
    }

    pub(crate) unsafe fn write(&self, value: u32) -> bool {
        match self {
            Self::Span { ptr, span } => span.publish(None, || ptr.write_unaligned(value)),
            Self::Staged {
                ptr,
                watch,
                generation,
            } => watch
                .with_live(|| {
                    memory::write_guest_io_generation(ptr.cast(), &value.to_le_bytes(), *generation)
                        .is_ok()
                })
                .unwrap_or(false),
        }
    }
}

// Read a bounded C string. Avoid probing the next page unless the string
// actually continues there. A UTF-16 unit itself can straddle a page.
unsafe fn string_bytes(src: *const u8, width: usize, units: usize) -> Result<Vec<u8>, u32> {
    if src.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let mut result = Vec::new();
    let max = units
        .checked_mul(width)
        .ok_or(err::ERROR_INVALID_PARAMETER)?;
    while result.len() < max {
        let chunk = src.wrapping_add(result.len());
        let page = 4096 - (chunk as usize & 4095);
        let n = page.min(max - result.len());
        let n = (n / width * width).max(width);
        // Stop at the terminator, even if additional bytes on this
        // host page are readable. They need not belong to this string.
        if super::memory::inaccessible(chunk as usize, n, false).is_none() {
            for offset in (0..n).step_by(width) {
                let a = chunk.add(offset).read();
                let b = if width == 2 {
                    chunk.add(offset + 1).read()
                } else {
                    0
                };
                if a == 0 && b == 0 {
                    return Ok(result);
                }
                result.extend_from_slice(&[a, b][..width]);
            }
        } else {
            let mut unit = [0; 2];
            if !guest_io_accessible(chunk as usize, width, false)
                || read_guest_io_bytes(chunk, &mut unit[..width]).is_err()
            {
                return Err(err::ERROR_NOACCESS);
            }
            if unit == [0, 0] {
                return Ok(result);
            }
            result.extend_from_slice(&unit[..width]);
        }
    }
    Err(err::ERROR_INVALID_PARAMETER)
}

pub(crate) unsafe fn ansi(src: *const u8, limit: usize) -> Result<Vec<u8>, u32> {
    string_bytes(src, 1, limit)
}

pub(crate) unsafe fn wide(src: *const u16, limit: usize) -> Result<Vec<u16>, u32> {
    Ok(string_bytes(src.cast(), 2, limit)?
        .chunks_exact(2)
        .map(|p| u16::from_le_bytes([p[0], p[1]]))
        .collect())
}

pub(crate) unsafe fn text(src: *const u8, wide_input: bool, limit: usize) -> Result<Vec<u16>, u32> {
    if wide_input {
        wide(src.cast(), limit)
    } else {
        super::string::mb_to_wide(0, 0, &ansi(src, limit)?)
    }
}

// Use the effective thread token, which falls back to the current
// process token. Preserve the same LUID checks as Advapi32.
pub(crate) unsafe fn require_privilege(luid: u32) -> Result<(), u32> {
    let mut set = [1u32, 1, luid, 0, 0];
    let mut granted = 0u8;
    crate::advapi32::privilege_check(
        (-6isize) as crate::types::HANDLE,
        set.as_mut_ptr().cast(),
        &mut granted,
        false,
    )?;
    if granted == 0 {
        return Err(err::ERROR_PRIVILEGE_NOT_HELD);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reservation_slots_and_watched_results_publish_together() {
        use memory::*;
        unsafe {
            let owner = reserve_guest_owned(0x8000).unwrap();
            owner.commit(0, 0x4000).unwrap();
            let mut count = 0xaaaa_aaaau32;
            let out = OutputBatch::capture([((&raw mut count) as usize, 4)]).unwrap();
            let bytes = 2u32.to_le_bytes();
            let slots = [(1, [1; 8]), (0x4001, [2; 8])];
            assert!(!out.publish_with_slots([&bytes], owner, &slots));
            assert_eq!(count, 0xaaaa_aaaa);
            let mut prefix = [0; 10];
            owner.read_prefix(&mut prefix).unwrap();
            assert_eq!(prefix, [0; 10]);
            owner.commit(0x4000, 0x4000).unwrap();
            let alias = OutputBatch::capture([(owner.base() + 8, 4)]).unwrap();
            assert!(!alias.publish_with_slots([&bytes], owner, &slots));
            assert!(out.publish_with_slots([&bytes], owner, &slots));
            assert_eq!(count, 2);
            owner.read_prefix(&mut prefix).unwrap();
            assert_eq!(prefix, [0, 1, 1, 1, 1, 1, 1, 1, 1, 0]);
            release_guest_owned(owner).unwrap();
            assert!(!out.publish_with_slots([&[3; 4]], owner, &slots));
            assert_eq!(count, 2);
        }
    }

    #[test]
    fn mixed_batch_rejects_aliases_and_a_retired_third_result() {
        use memory::*;
        unsafe {
            let base = VirtualAlloc(
                std::ptr::null_mut(),
                0x4000,
                MEM_COMMIT | MEM_RESERVE | MEM_WRITE_WATCH,
                PAGE_READWRITE,
            );
            assert!(!base.is_null());
            let addr = base as usize + 1;
            let mut value = 0u64;
            let stack = (&raw mut value) as usize;
            assert!(OutputBatch::capture([(addr, 4), (stack, 8), (addr + 3, 4)]).is_none());
            let heap = crate::heap::alloc(4, true);
            assert!(!heap.is_null());
            let batch = OutputBatch::capture([(addr, 4), (stack, 8), (heap as usize, 4)]).unwrap();
            assert!(batch.publish_field(0, &[1; 4]));
            assert_eq!(ResetWriteWatch(base, 0x4000), 0);
            assert!(batch.publish([&[2; 4], &3u64.to_le_bytes(), &[4; 4]]));
            assert_eq!(value, 3);
            assert_eq!(read::<4>(addr as *const u8).unwrap(), [2; 4]);
            assert_eq!(read::<4>(heap.cast()).unwrap(), [4; 4]);
            assert!(crate::heap::free(heap));
            assert!(!batch.publish([&[5; 4], &6u64.to_le_bytes(), &[7; 4]]));
            assert_eq!(value, 3);
            assert_eq!(read::<4>(addr as *const u8).unwrap(), [2; 4]);
            assert_ne!(VirtualFree(base, 0, MEM_RELEASE), 0);
            assert!(!batch.publish_field(0, &[8; 4]));
        }
    }

    #[test]
    fn bounded_strings_allow_odd_utf16_and_preserve_raw_ansi() {
        let input = [0x7fu8, 0xff, 0x41, 0, 0, 0xcc];
        unsafe {
            let ptr = input.as_ptr().add(1);
            assert_eq!(wide(ptr.cast(), 2).unwrap(), [0x41ff]);
            assert_eq!(wide(ptr.cast(), 1), Err(err::ERROR_INVALID_PARAMETER));
            assert_eq!(ansi(ptr, 3).unwrap(), [0xff, 0x41]);
            assert_eq!(read::<2>(usize::MAX as *const u8), Err(err::ERROR_NOACCESS));
            assert_eq!(
                write(std::ptr::null_mut::<u8>(), &[0]),
                Err(err::ERROR_NOACCESS)
            );
        }
    }
}
