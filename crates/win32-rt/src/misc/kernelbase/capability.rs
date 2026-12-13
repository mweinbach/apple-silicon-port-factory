//! Process-local capability SID construction for an unpackaged guest.
//! See Wine 12.0-rc2 dlls/kernelbase/security.c, DeriveCapabilitySidsFromName
//! (Copyright 1999, 2000 Juergen Schmied, 2003 CodeWeavers Inc. (Ulrich
//! Czekalla), 2006 Robert Reif; LGPL-2.1-or-later) and securitybaseapi.h.

use crate::kernel32::memory::{self, LocalAlloc, LocalFree};
use crate::ntdll::{ntstatus_to_win32, RtlDeriveCapabilitySidsFromName, UNICODE_STRING};
use crate::types::{err, BOOL, FALSE, HANDLE, LPCWSTR, TRUE};

// The SDK requires the caller to release each SID and each array separately
// with LocalFree. Keep ownership until both results have been published.
struct Local(HANDLE);

impl Local {
    unsafe fn new(size: usize) -> Result<Self, u32> {
        let p = LocalAlloc(0, size);
        if p.is_null() {
            Err(err::ERROR_NOT_ENOUGH_MEMORY)
        } else {
            Ok(Self(p))
        }
    }
}

impl Drop for Local {
    fn drop(&mut self) {
        unsafe {
            LocalFree(self.0);
        }
    }
}

type SidArray = *mut *mut u8;

unsafe fn derive(
    name: LPCWSTR,
    groups_out: *mut SidArray,
    groups_count: *mut u32,
    caps_out: *mut SidArray,
    caps_count: *mut u32,
) -> Result<(), u32> {
    if name.is_null() {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let outputs = [
        (groups_out as usize, 8),
        (caps_out as usize, 8),
        (groups_count as usize, 4),
        (caps_count as usize, 4),
    ];
    for (i, &(ptr, size)) in outputs.iter().enumerate() {
        if ptr == 0 {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        if !memory::guest_io_accessible(ptr, size, true) {
            return Err(err::ERROR_NOACCESS);
        }
        // The two counts may use one slot. Overlapping array slots would
        // lose an owned allocation even on success.
        for &(previous, len) in &outputs[..i] {
            if size == 4 && len == 4 && ptr == previous {
                continue;
            }
            if ptr < previous + len && previous < ptr + size {
                return Err(err::ERROR_INVALID_PARAMETER);
            }
        }
    }
    let mut text = memory::read_terminated_bytes::<2>(name as usize, 32768)?;
    let counted = UNICODE_STRING {
        len: text.len() as u16,
        max: text.len() as u16,
        buf: text.as_mut_ptr().cast(),
    };
    let group = Local::new(44)?;
    let cap = Local::new(48)?;
    let status = RtlDeriveCapabilitySidsFromName(&counted, group.0.cast(), cap.0.cast());
    if status != 0 {
        return Err(ntstatus_to_win32(status as u32));
    }
    let groups = Local::new(8)?;
    let caps = Local::new(8)?;
    groups.0.cast::<HANDLE>().write_unaligned(group.0);
    caps.0.cast::<HANDLE>().write_unaligned(cap.0);
    let write = |ptr: usize, bytes: &[u8]| {
        memory::guest_io_accessible(ptr, bytes.len(), true)
            && memory::write_guest_io_bytes(ptr as *mut u8, bytes).is_ok()
    };
    let values = [groups.0 as usize, caps.0 as usize, 1, 1];
    for (i, &(ptr, size)) in outputs.iter().enumerate() {
        if !write(ptr, &values[i].to_le_bytes()[..size]) {
            for &(published, len) in &outputs[..i] {
                write(published, &[0; 8][..len]);
            }
            return Err(err::ERROR_NOACCESS);
        }
    }
    std::mem::forget((group, cap, groups, caps));
    Ok(())
}

pub unsafe extern "win64" fn DeriveCapabilitySidsFromName(
    name: LPCWSTR,
    groups_out: *mut SidArray,
    groups_count: *mut u32,
    caps_out: *mut SidArray,
    caps_count: *mut u32,
) -> BOOL {
    match derive(name, groups_out, groups_count, caps_out, caps_count) {
        Ok(()) => TRUE,
        Err(error) => {
            crate::teb::set_last_error(error);
            FALSE
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn capability_arrays_are_independent_local_allocations() {
        let derive: unsafe extern "win64" fn(
            LPCWSTR,
            *mut SidArray,
            *mut u32,
            *mut SidArray,
            *mut u32,
        ) -> BOOL = DeriveCapabilitySidsFromName;
        assert!(crate::lookup("kernelbase.dll", "DeriveCapabilitySidsFromName").is_some());
        unsafe {
            for (name, legacy) in [("InTeRnEtClIeNt", true), ("__ab", false)] {
                let mut input = vec![0x55u8];
                input.extend(name.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
                let mut out = [0xccu8; 32];
                let groups = out.as_mut_ptr().add(1).cast::<SidArray>();
                let ng = out.as_mut_ptr().add(11).cast::<u32>();
                let caps = out.as_mut_ptr().add(17).cast::<SidArray>();
                let nc = out.as_mut_ptr().add(27).cast::<u32>();
                assert_eq!(
                    derive(input.as_ptr().add(1).cast(), groups, ng, caps, nc),
                    TRUE
                );
                assert_eq!((ng.read_unaligned(), nc.read_unaligned()), (1, 1));
                for i in [0, 9, 10, 15, 16, 25, 26, 31] {
                    assert_eq!(out[i], 0xcc);
                }
                let (groups, caps) = (groups.read_unaligned(), caps.read_unaligned());
                assert_ne!(groups, caps);
                let (group, cap) = (groups.read_unaligned(), caps.read_unaligned());
                assert_ne!(group, cap);
                assert_eq!(
                    group.cast::<[u8; 12]>().read_unaligned(),
                    [1, 9, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0]
                );
                assert_eq!(cap.add(7).read(), 15);
                assert_eq!(cap.add(8).cast::<u32>().read_unaligned(), 3);
                if legacy {
                    assert_eq!(cap.add(1).read(), 2);
                    assert_eq!(cap.add(12).cast::<u32>().read_unaligned(), 1);
                } else {
                    assert_eq!(cap.add(1).read(), 10);
                    assert_eq!(cap.add(12).cast::<u32>().read_unaligned(), 1024);
                    assert_eq!(cap.add(16).cast::<u32>().read_unaligned(), 0xddd7_98eb);
                    assert_eq!(
                        cap.add(16).cast::<[u8; 32]>().read_unaligned(),
                        group.add(12).cast::<[u8; 32]>().read_unaligned()
                    );
                }
                for p in [groups.cast(), cap.cast(), group.cast(), caps.cast()] {
                    assert!(LocalFree(p).is_null());
                }
            }
        }
    }

    #[test]
    fn invalid_or_aliasing_output_does_not_publish_an_array() {
        unsafe {
            let mut out = [0xabu8; 32];
            let groups = out.as_mut_ptr().add(1).cast::<SidArray>();
            let count = out.as_mut_ptr().add(13).cast::<u32>();
            let caps = out.as_mut_ptr().add(21).cast::<SidArray>();
            let name = crate::strings::to_wide_z("test");
            for (name, slot, error) in [
                (std::ptr::null(), caps, err::ERROR_INVALID_PARAMETER),
                (
                    name.as_ptr(),
                    std::ptr::null_mut(),
                    err::ERROR_INVALID_PARAMETER,
                ),
                (name.as_ptr(), groups, err::ERROR_INVALID_PARAMETER),
                (
                    name.as_ptr(),
                    usize::MAX as *mut SidArray,
                    err::ERROR_NOACCESS,
                ),
                (usize::MAX as LPCWSTR, caps, err::ERROR_NOACCESS),
            ] {
                assert_eq!(
                    DeriveCapabilitySidsFromName(name, groups, count, slot, count),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), error);
                assert_eq!(out, [0xab; 32]);
            }
        }
    }
}
