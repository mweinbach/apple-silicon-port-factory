//! Win64 10.0.26100: secur32 #71 forwards to LocalFree, sspicli #99
//! normalizes UNC host names and returns a fixed LocalAlloc string.
use crate::kernel32::memory::{inaccessible, read_terminated_bytes, LocalAlloc, LocalFree};
use std::ffi::c_void;
use std::mem::size_of;
use std::ptr::null_mut;

const LPTR: u32 = 0x0040; // LMEM_FIXED | LMEM_ZEROINIT
const MAX_SPN_WCHARS: usize = 65_536;
const LOCALHOST_ALLOC_BYTES: usize = 0x16; // Retail LocalAlloc(LPTR, 0x16) for L"localhost\0"
const LOCALHOST_UTF16: [u16; 10] = [
    b'l' as u16,
    b'o' as u16,
    b'c' as u16,
    b'a' as u16,
    b'l' as u16,
    b'h' as u16,
    b'o' as u16,
    b's' as u16,
    b't' as u16,
    0,
];

fn writable<T>(ptr: *mut T) -> bool {
    !ptr.is_null() && inaccessible(ptr as usize, size_of::<T>(), true).is_none()
}

pub unsafe extern "win64" fn SecpFreeMemory(pv: *mut c_void) -> *mut c_void {
    LocalFree(pv)
}

pub unsafe extern "win64" fn SspiGetComputerNameForSPN(
    target_name: *const u16,
    computer_name: *mut *mut u16,
) -> u8 {
    if target_name.is_null() || !writable(computer_name) {
        return 0;
    }
    computer_name.write_unaligned(null_mut());

    let Ok(raw_bytes) = read_terminated_bytes::<2>(target_name as usize, MAX_SPN_WCHARS) else {
        return 0;
    };
    let units: Vec<u16> = raw_bytes
        .chunks_exact(2)
        .map(|chunk| u16::from_le_bytes([chunk[0], chunk[1]]))
        .collect();

    let trimmed = if units.first() == Some(&(b'\\' as u16)) {
        if units.get(1) == Some(&(b'\\' as u16)) {
            &units[2..]
        } else {
            return 0;
        }
    } else {
        &units[..]
    };

    if trimmed == [b'.' as u16] {
        let buf = LocalAlloc(LPTR, LOCALHOST_ALLOC_BYTES).cast::<u8>();
        if buf.is_null() {
            return 0;
        }
        for (i, unit) in LOCALHOST_UTF16.iter().enumerate() {
            buf.add(i * 2).cast::<u16>().write_unaligned(*unit);
        }
        computer_name.write_unaligned(buf.cast());
        return 1;
    }

    if trimmed.is_empty()
        || trimmed
            .iter()
            .any(|&ch| ch == b'\\' as u16 || ch == b'/' as u16)
    {
        return 0;
    }

    let Some(byte_len) = trimmed.len().checked_add(1).and_then(|n| n.checked_mul(2)) else {
        return 0;
    };
    let buf = LocalAlloc(LPTR, byte_len).cast::<u8>();
    if buf.is_null() {
        return 0;
    }
    for (i, unit) in trimmed.iter().enumerate() {
        buf.add(i * 2).cast::<u16>().write_unaligned(*unit);
    }
    computer_name.write_unaligned(buf.cast());
    1
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::{LocalFlags, LocalSize};
    use crate::misc::secur32::SspiLocalFree;
    use crate::strings::{from_wide, to_wide_z};
    use crate::teb::{last_error, set_last_error};
    use crate::types::err::ERROR_INVALID_HANDLE;
    use std::ptr::null;

    #[test]
    fn retail_exports_registered_and_withheld_stay_stubs() {
        let secp_free = crate::lookup("secur32.dll", "SecpFreeMemory").expect("SecpFreeMemory");
        assert_eq!(secp_free, SecpFreeMemory as *const ());
        assert!(!crate::is_wine_stub(secp_free));

        assert_eq!(
            crate::lookup("sspicli.dll", "SspiGetComputerNameForSPN"),
            Some(SspiGetComputerNameForSPN as *const ())
        );

        for withheld in [
            "SecCacheSspiPackages",
            "SecDeleteUserModeContext",
            "SecGetLocaleSpecificEncryptionRules",
            "SecInitUserModeContext",
            "SecpTranslateName",
            "SecpTranslateNameEx",
        ] {
            let ptr = crate::lookup("secur32.dll", withheld).expect(withheld);
            assert!(
                crate::is_wine_stub(ptr),
                "secur32.dll!{withheld} must stay a wine stub"
            );
        }

        for implemented in [
            "CredMarshalTargetInfo",
            "CredUnmarshalTargetInfo",
            "SeciAllocateAndSetCallFlags",
            "SeciAllocateAndSetIPAddress",
            "SeciFreeCallContext",
            "SspiUnmarshalAuthIdentityInternal",
        ] {
            let ptr = crate::lookup("sspicli.dll", implemented).expect(implemented);
            assert!(!crate::is_wine_stub(ptr), "sspicli.dll!{implemented}");
        }
        for withheld in [
            "LogonUserExExW",
            "SecCacheSspiPackages",
            "SecDeleteUserModeContext",
            "SecInitUserModeContext",
            "SeciIsProtectedUser",
            "SspiDecryptAuthIdentity",
            "SspiDecryptAuthIdentityEx",
            "SspiEncryptAuthIdentity",
            "SspiEncryptAuthIdentityEx",
        ] {
            let ptr = crate::lookup("sspicli.dll", withheld).expect(withheld);
            assert!(
                crate::is_wine_stub(ptr),
                "sspicli.dll!{withheld} must stay a wine stub"
            );
        }
    }

    #[test]
    fn secp_free_memory_releases_fixed_and_movable_local_allocs() {
        unsafe {
            set_last_error(0x4321);
            assert!(SecpFreeMemory(null_mut()).is_null());
            assert_eq!(last_error(), 0x4321);

            let fixed = LocalAlloc(LPTR, 32);
            assert!(!fixed.is_null());
            assert_eq!(LocalSize(fixed), 32);
            assert!(SecpFreeMemory(fixed).is_null());

            let movable = LocalAlloc(2, 24); // LMEM_MOVEABLE
            assert!(!movable.is_null());
            assert_eq!(LocalSize(movable), 24);
            assert!(SecpFreeMemory(movable).is_null());
            assert_eq!(LocalFlags(movable), 0x8000); // LMEM_INVALID_HANDLE
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);

            // Second release of the freed movable handle fails with ERROR_INVALID_HANDLE.
            set_last_error(0);
            assert_eq!(SecpFreeMemory(movable), movable);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);

            let bogus = 0xdead_beefusize as *mut c_void;
            set_last_error(0);
            assert_eq!(SecpFreeMemory(bogus), bogus);
            assert_eq!(last_error(), ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn sspi_get_computer_name_for_spn_conversions_and_bounds() {
        unsafe {
            // Unaligned output slot flanked by sentinel bytes.
            let mut slot_buf = [0xa5u8; size_of::<*mut u16>() + 2];
            let unaligned_out = slot_buf.as_mut_ptr().add(1).cast::<*mut u16>();
            let sentinel_ptr = 0x1234_5678usize as *mut u16;
            unaligned_out.write_unaligned(sentinel_ptr);

            // NULL target returns 0 without clobbering *ppszComputerName.
            assert_eq!(SspiGetComputerNameForSPN(null(), unaligned_out), 0);
            assert_eq!(unaligned_out.read_unaligned(), sentinel_ptr);
            assert_eq!(slot_buf[0], 0xa5);
            assert_eq!(slot_buf[size_of::<*mut u16>() + 1], 0xa5);

            // NULL output slot returns 0.
            let sample = to_wide_z("host.example.invalid");
            assert_eq!(SspiGetComputerNameForSPN(sample.as_ptr(), null_mut()), 0);

            // Inaccessible target pointer returns 0 and zeroes *ppszComputerName.
            unaligned_out.write_unaligned(sentinel_ptr);
            assert_eq!(
                SspiGetComputerNameForSPN(0x1000usize as *const u16, unaligned_out),
                0
            );
            assert!(unaligned_out.read_unaligned().is_null());

            // Positive cases including unaligned UTF-16 input and UNC prefixes.
            let cases: [(&str, &str, Option<usize>); 7] = [
                (".", "localhost", Some(LOCALHOST_ALLOC_BYTES)),
                (r"\\.", "localhost", Some(LOCALHOST_ALLOC_BYTES)),
                ("host.example.invalid", "host.example.invalid", None),
                (r"\\host.example.invalid", "host.example.invalid", None),
                (".leadingdot", ".leadingdot", None),
                ("..", "..", None),
                (r"\\café-01", "café-01", None),
            ];
            for (idx, (input, expected, expected_size)) in cases.iter().enumerate() {
                let wide = to_wide_z(input);
                let mut unaligned_in = vec![0x77u8; wide.len() * 2 + 2];
                for (i, w) in wide.iter().enumerate() {
                    let b = w.to_le_bytes();
                    unaligned_in[1 + i * 2] = b[0];
                    unaligned_in[1 + i * 2 + 1] = b[1];
                }
                unaligned_out.write_unaligned(sentinel_ptr);
                assert_eq!(
                    SspiGetComputerNameForSPN(
                        unaligned_in.as_ptr().add(1).cast::<u16>(),
                        unaligned_out
                    ),
                    1,
                    "input={input:?}"
                );
                assert_eq!(slot_buf[0], 0xa5);
                assert_eq!(slot_buf[size_of::<*mut u16>() + 1], 0xa5);
                let out_ptr = unaligned_out.read_unaligned();
                assert!(!out_ptr.is_null());
                assert_eq!(from_wide(out_ptr), *expected);
                if let Some(sz) = expected_size {
                    assert_eq!(LocalSize(out_ptr.cast()), *sz);
                }
                match idx % 3 {
                    0 => assert!(SecpFreeMemory(out_ptr.cast()).is_null()),
                    1 => SspiLocalFree(out_ptr.cast()),
                    _ => assert!(LocalFree(out_ptr.cast()).is_null()),
                }
            }

            // Negative inputs return 0 and zero *ppszComputerName.
            for bad in [
                "",
                r"\\",
                r"\single",
                r"\\\triple",
                r"\\host\share",
                r"host\tail",
                "HTTP/host.example.invalid",
                "host/instance",
            ] {
                let wide = to_wide_z(bad);
                unaligned_out.write_unaligned(sentinel_ptr);
                assert_eq!(
                    SspiGetComputerNameForSPN(wide.as_ptr(), unaligned_out),
                    0,
                    "bad={bad:?}"
                );
                assert!(unaligned_out.read_unaligned().is_null());
            }
        }
    }
}
