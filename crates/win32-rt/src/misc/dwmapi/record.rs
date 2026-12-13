//! Fixed-size, padding-free DWM records. A readable guest page may share
//! a protected host page and require the VM's staged copy path.

use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes, write_guest_io_bytes};
use crate::types::{E_INVALIDARG, HRESULT};
use std::mem::{size_of, MaybeUninit};

pub(super) unsafe fn valid<T>(ptr: *const T, write: bool) -> bool {
    let bytes = size_of::<T>();
    (ptr as usize) > u16::MAX as usize
        && guest_io_accessible(ptr as usize, bytes, write)
        && !crate::heap::size(ptr.cast_mut().cast()).is_some_and(|limit| limit < bytes)
}

/// T must accept every bit pattern.
pub(super) unsafe fn input<T: Copy>(ptr: *const T) -> Result<T, HRESULT> {
    if !valid(ptr, false) {
        return Err(E_INVALIDARG);
    }
    let mut value = MaybeUninit::<T>::zeroed();
    let bytes = std::slice::from_raw_parts_mut(value.as_mut_ptr().cast(), size_of::<T>());
    read_guest_io_bytes(ptr.cast(), bytes).map_err(|_| E_INVALIDARG)?;
    Ok(value.assume_init())
}

/// T must have no padding.
pub(super) unsafe fn output<T: Copy>(ptr: *mut T, value: T) -> Result<(), HRESULT> {
    if !valid(ptr, true) {
        return Err(E_INVALIDARG);
    }
    let bytes = std::slice::from_raw_parts(std::ptr::addr_of!(value).cast(), size_of::<T>());
    write_guest_io_bytes(ptr.cast(), bytes).map_err(|_| E_INVALIDARG)
}
