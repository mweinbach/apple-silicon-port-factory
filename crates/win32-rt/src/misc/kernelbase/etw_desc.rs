//! KernelBase ETW event data descriptor initializer (`NlsEventDataDescCreate`).
//!
//! Layout (`EVENT_DATA_DESCRIPTOR`: `Ptr: u64`, `Size: u32`, `Reserved: u32`)
//! matches Microsoft Learn `evntprov.h` (`EventDataDescCreate`).
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::kernel32::memory;
use std::ffi::c_void;
use std::mem::{offset_of, size_of};

#[repr(C)]
#[derive(Clone, Copy)]
struct EventDataDescriptor {
    ptr: u64,
    size: u32,
    reserved: u32,
}

const _: () = {
    assert!(size_of::<EventDataDescriptor>() == 16);
    assert!(offset_of!(EventDataDescriptor, size) == 8);
    assert!(offset_of!(EventDataDescriptor, reserved) == 12);
};

pub unsafe extern "win64" fn NlsEventDataDescCreate(
    descriptor: *mut c_void,
    data_ptr: *const c_void,
    data_size: u32,
) {
    if descriptor.is_null()
        || memory::inaccessible(descriptor as usize, size_of::<EventDataDescriptor>(), true)
            .is_some()
    {
        return;
    }
    descriptor
        .cast::<EventDataDescriptor>()
        .write_unaligned(EventDataDescriptor {
            ptr: data_ptr as u64,
            size: data_size,
            reserved: 0,
        });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn event_data_desc_create_populates_unaligned_descriptor() {
        unsafe {
            let _: unsafe extern "win64" fn(*mut c_void, *const c_void, u32) =
                NlsEventDataDescCreate;

            let mut raw = [0xDDu8; 18];
            let odd = raw.as_mut_ptr().add(1).cast::<c_void>();
            let payload = 0x1234_5678u32;
            NlsEventDataDescCreate(odd, (&payload as *const u32).cast(), 4);
            let d = odd.cast::<EventDataDescriptor>().read_unaligned();
            assert_eq!(d.ptr, (&payload as *const u32) as u64);
            assert_eq!(d.size, 4);
            assert_eq!(d.reserved, 0);
            assert_eq!(raw[0], 0xDD);
            assert_eq!(raw[17], 0xDD);
            NlsEventDataDescCreate(std::ptr::null_mut(), std::ptr::null(), 0);
        }
    }
}
