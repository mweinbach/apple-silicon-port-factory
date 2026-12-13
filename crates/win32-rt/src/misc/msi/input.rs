//! Strict, bounded snapshots for installer operations that can select a
//! cached package, registry identity or publication destination. Do not
//! substitute the Unicode replacement character into those selections.

use super::*;
use crate::kernel32::memory;

pub(super) fn text<T>(value: *const T) -> Result<String, u32> {
    if value.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let address = value as usize;
    match std::mem::size_of::<T>() {
        1 => {
            let data = memory::read_terminated_bytes::<1>(address, 32768)
                .map_err(|_| ERROR_INVALID_PARAMETER)?;
            String::from_utf8(data).map_err(|_| ERROR_INVALID_PARAMETER)
        }
        2 => {
            let data = memory::read_terminated_bytes::<2>(address, 32768)
                .map_err(|_| ERROR_INVALID_PARAMETER)?;
            let units = data
                .chunks_exact(2)
                .map(|b| u16::from_le_bytes([b[0], b[1]]));
            char::decode_utf16(units)
                .collect::<Result<String, _>>()
                .map_err(|_| ERROR_INVALID_PARAMETER)
        }
        _ => Err(ERROR_INVALID_PARAMETER),
    }
}

pub(super) fn optional<T>(value: *const T) -> Result<Option<String>, u32> {
    (!value.is_null()).then(|| text(value)).transpose()
}

pub(super) fn writable<T>(value: *mut T) -> bool {
    !value.is_null()
        && memory::inaccessible(value as usize, std::mem::size_of::<T>(), true).is_none()
}
