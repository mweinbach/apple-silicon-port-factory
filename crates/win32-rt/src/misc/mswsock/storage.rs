//! Checked reads and self-contained output buffers for the Winsock service
//! APIs. Guest buffers may start at an odd address. Record alignment is
//! relative to the beginning of the buffer, including for UTF-16 output.

use crate::kernel32::memory::{inaccessible, read_terminated_text};
use crate::strings::DEFAULT_MAX_STR_LEN;
use crate::types::err;
use std::mem::size_of;

const WSAEFAULT: u32 = 10014;
const WSAEINVAL: u32 = 10022;
const WSAENOBUFS: u32 = 10055;

pub(crate) fn readable<T>(p: *const T, count: u32) -> Result<(), u32> {
    if count == 0 {
        return Ok(());
    }
    let len = (count as usize)
        .checked_mul(size_of::<T>())
        .ok_or(WSAEINVAL)?;
    if p.is_null() || len > u32::MAX as usize || inaccessible(p as usize, len, false).is_some() {
        return Err(WSAEFAULT);
    }
    Ok(())
}

pub(crate) fn writable<T>(p: *mut T, count: usize) -> Result<(), u32> {
    let len = count.checked_mul(size_of::<T>()).ok_or(WSAEINVAL)?;
    if p.is_null() || inaccessible(p as usize, len, true).is_some() {
        return Err(WSAEFAULT);
    }
    Ok(())
}

pub(crate) unsafe fn read<T: Copy>(p: *const T) -> Result<T, u32> {
    readable(p, 1)?;
    Ok(p.read_unaligned())
}

pub(crate) unsafe fn bytes(p: *const u8, len: u32) -> Result<Vec<u8>, u32> {
    if len == 0 {
        return Ok(Vec::new());
    }
    readable(p, len)?;
    let mut out = Vec::new();
    out.try_reserve_exact(len as usize)
        .map_err(|_| WSAENOBUFS)?;
    out.extend_from_slice(std::slice::from_raw_parts(p, len as usize));
    Ok(out)
}

pub(crate) unsafe fn string(p: *const u8, wide: bool) -> Result<String, u32> {
    if p.is_null() {
        return Ok(String::new());
    }
    read_terminated_text(p as usize, wide, DEFAULT_MAX_STR_LEN).map_err(|code| match code {
        err::ERROR_INSUFFICIENT_BUFFER => WSAEINVAL,
        err::ERROR_NOT_ENOUGH_MEMORY => WSAENOBUFS,
        _ => WSAEFAULT,
    })
}

/// Staging with pointer offsets allows one size calculation and no partial
/// publication on short buffers. In particular, no Rust pointer survives
/// relocation of the staging vector.
#[derive(Default)]
pub(crate) struct Packed {
    data: Vec<u8>,
    pointers: Vec<(usize, usize)>,
}

impl Packed {
    pub(crate) fn len(&self) -> usize {
        self.data.len()
    }

    pub(crate) fn reserve(&mut self, size: usize, align: usize) -> Result<usize, u32> {
        let end = self.data.len();
        let start = end.checked_next_multiple_of(align).ok_or(WSAENOBUFS)?;
        let new_end = start.checked_add(size).ok_or(WSAENOBUFS)?;
        if new_end > u32::MAX as usize {
            return Err(WSAENOBUFS);
        }
        self.data
            .try_reserve(new_end - end)
            .map_err(|_| WSAENOBUFS)?;
        self.data.resize(new_end, 0);
        Ok(start)
    }

    pub(crate) fn dword(&mut self, at: usize, value: u32) {
        self.data[at..at + 4].copy_from_slice(&value.to_le_bytes());
    }

    pub(crate) fn point(&mut self, slot: usize, target: usize) {
        debug_assert!(slot + size_of::<usize>() <= self.data.len() && target < self.data.len());
        self.pointers.push((slot, target));
    }

    pub(crate) fn payload(&mut self, slot: usize, data: &[u8], align: usize) -> Result<(), u32> {
        if !data.is_empty() {
            let start = self.reserve(data.len(), align)?;
            self.data[start..].copy_from_slice(data);
            self.point(slot, start);
        }
        Ok(())
    }

    pub(crate) fn text(&mut self, slot: usize, value: &str, wide: bool) -> Result<(), u32> {
        let start = if wide {
            let count = value.encode_utf16().count() + 1;
            let start = self.reserve(count * 2, 2)?;
            for (chunk, unit) in self.data[start..]
                .chunks_exact_mut(2)
                .zip(value.encode_utf16())
            {
                chunk.copy_from_slice(&unit.to_le_bytes());
            }
            start
        } else {
            let start = self.reserve(value.len() + 1, 1)?;
            self.data[start..start + value.len()].copy_from_slice(value.as_bytes());
            start
        };
        self.point(slot, start);
        Ok(())
    }

    pub(crate) unsafe fn publish(
        self,
        out: *mut u8,
        length: *mut u32,
        short: u32,
    ) -> Result<(), u32> {
        let capacity = read(length)? as usize;
        writable(length, 1)?;
        if out.is_null() || capacity < self.data.len() {
            length.write_unaligned(self.data.len() as u32);
            return Err(short);
        }
        writable(out, self.data.len())?;
        std::ptr::copy_nonoverlapping(self.data.as_ptr(), out, self.data.len());
        for (slot, target) in self.pointers {
            out.add(slot)
                .cast::<*mut u8>()
                .write_unaligned(out.add(target));
        }
        length.write_unaligned(self.data.len() as u32);
        Ok(())
    }
}
