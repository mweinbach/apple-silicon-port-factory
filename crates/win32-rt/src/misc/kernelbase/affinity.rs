//! Single guest processor group, sharing Kernel32's job constraints.
//! ABI from Wine 12.0-rc2 dlls/kernelbase/process.c, Alexandre Julliard.

use crate::kernel32::{guest, process};
use crate::types::{err, BOOL, HANDLE, TRUE};

pub unsafe extern "win64" fn SetProcessGroupAffinity(
    h: HANDLE,
    new: *const u8,
    old: *mut u8,
) -> BOOL {
    if new.is_null() {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    let bytes = match guest::read::<16>(new) {
        Ok(b) => b,
        Err(e) => return guest::fail(e),
    };
    // Group 0 is the only group exposed by GetProcessGroupAffinity.
    // All three reserved words must be zero.
    if bytes[8..].iter().any(|&n| n != 0) {
        return guest::fail(err::ERROR_INVALID_PARAMETER);
    }
    if !old.is_null() && !guest::writable(old, 16) {
        return guest::fail(err::ERROR_NOACCESS);
    }
    let mask = usize::from_le_bytes(bytes[0..8].try_into().unwrap());
    let prev = match process::apply_process_affinity(h, mask) {
        Ok(prev) => prev,
        Err(e) => return guest::fail(e),
    };
    if !old.is_null() {
        let mut out = [0; 16];
        out[..8].copy_from_slice(&prev.to_le_bytes());
        if let Err(e) = guest::write(old, &out) {
            return guest::fail(e);
        }
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn group_zero_roundtrips_in_place_and_bad_group_preserves_output() {
        let h = crate::handles::CURRENT_PROCESS;
        let mut b = [0; 18];
        b[1..9].copy_from_slice(&process::current_process_affinity_mask().to_le_bytes());
        unsafe {
            let ptr = b.as_mut_ptr().add(1);
            let orig = b;
            assert_eq!(SetProcessGroupAffinity(h, ptr, ptr), TRUE);
            assert_eq!(b, orig);
            b[9] = 1;
            let mut out = [0xcc; 16];
            assert_eq!(SetProcessGroupAffinity(h, ptr, out.as_mut_ptr()), 0);
            assert_eq!(out, [0xcc; 16]);
            assert_eq!(b[9], 1);
        }
    }
}
