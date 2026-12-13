//! Checked loader strings and output copies. A permitted 4 KiB guest page
//! may share a host page with a guard, so a direct pointer check alone is
//! insufficient for caller-provided module names and buffers.

use super::{err, set_err, DLL_DIRECTORY_MAX_UNITS};
use crate::kernel32::memory;
use crate::strings::to_wide;

pub(super) fn directory(addr: usize, wide: bool) -> Result<Vec<u16>, u32> {
    let decoded = if wide {
        memory::read_terminated_bytes::<2>(addr, DLL_DIRECTORY_MAX_UNITS + 1).map(|bytes| {
            bytes
                .chunks_exact(2)
                .map(|pair| u16::from_le_bytes([pair[0], pair[1]]))
                .collect()
        })
    } else {
        memory::read_terminated_text(addr, false, 3 * DLL_DIRECTORY_MAX_UNITS + 1)
            .map(|s| to_wide(&s))
    };
    match decoded {
        Err(err::ERROR_INSUFFICIENT_BUFFER) => Err(206), // ERROR_FILENAME_EXCED_RANGE
        Ok(units) if units.len() > DLL_DIRECTORY_MAX_UNITS => Err(206),
        other => other,
    }
}

pub(super) unsafe fn write(out: *mut u8, bytes: &[u8]) -> bool {
    if !memory::guest_io_accessible(out as usize, bytes.len(), true)
        || memory::write_guest_io_bytes(out, bytes).is_err()
    {
        set_err(err::ERROR_NOACCESS);
        return false;
    }
    true
}

/// GetModuleFileName-style truncation always reserves room for a NUL.
/// Size parameters count code units. Only probe the actual output bytes.
pub(super) unsafe fn path(text: &str, out: *mut u8, wide: bool, cap: u32) -> Option<(bool, u32)> {
    if cap == 0 {
        return Some((true, 0));
    }
    let mut bytes = if wide {
        text.encode_utf16()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>()
    } else {
        text.as_bytes().to_vec()
    };
    let width = if wide { 2 } else { 1 };
    let length = bytes.len() / width;
    let written = length.min(cap as usize - 1);
    bytes.truncate(written * width);
    bytes.resize((written + 1) * width, 0);
    write(out, &bytes).then_some((written < length, written as u32))
}

/// GetDllDirectory returns the required capacity on a short buffer.
/// Keep the UTF-16 spelling, including any unpaired surrogate.
pub(super) unsafe fn write_directory(text: Vec<u16>, out: *mut u8, wide: bool, cap: u32) -> u32 {
    let mut bytes = if wide {
        text.into_iter()
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>()
    } else {
        String::from_utf16_lossy(&text).into_bytes()
    };
    let width = if wide { 2 } else { 1 };
    let length = (bytes.len() / width) as u32;
    if out.is_null() || cap == 0 {
        return length + 1;
    }
    if cap <= length {
        return if write(out, &[0, 0][..width]) {
            length + 1
        } else {
            0
        };
    }
    bytes.resize(bytes.len() + width, 0);
    if write(out, &bytes) {
        length
    } else {
        0
    }
}
