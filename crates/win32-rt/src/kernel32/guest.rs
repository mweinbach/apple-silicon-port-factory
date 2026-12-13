//! Checked transfers for byte-packed Win32 structures. Stage guest data
//! before taking a registry lock or performing an irreversible operation.
//! The memory layer also handles 4 KiB subpages that cannot be addressed
//! directly on a host with a larger page size.

use super::memory::{guest_io_accessible, read_guest_io_bytes, write_guest_io_bytes};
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
