//! Apphelp shim cache wrapper (`ShimDumpCache`).
//!
//! Primary references:
//! - ReactOS `dll/appcompat/apphelp/apphelp.c`:
//!   `BOOL WINAPI ShimDumpCache(HWND, HINSTANCE, LPCSTR, int)` delegating to
//!   `kernel32!BaseDumpAppcompatCache`.
//!
//! `ApphelpUpdateCacheEntry` has no corroborated public header/ABI and is left untouched.

use crate::kernel32::appcompat_cache::BaseDumpAppcompatCache;
use crate::types::{BOOL, HINSTANCE, HWND, LPCSTR};

/// Rundll32-compatible entry point that dumps the live AppCompat cache via
/// `kernel32!BaseDumpAppcompatCache`.
pub unsafe extern "win64" fn ShimDumpCache(
    _hwnd: HWND,
    _instance: HINSTANCE,
    _cmdline: LPCSTR,
    _cmd_show: i32,
) -> BOOL {
    BaseDumpAppcompatCache()
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::appcompat_cache::{
        nt::NtApphelpCacheControl, snapshot_for_test, BaseCheckAppcompatCache,
    };
    use crate::kernel32::legacy::BaseFlushAppcompatCache;
    use crate::ntdll::STATUS_SUCCESS;
    use crate::strings::to_wide_z;
    use crate::teb;
    use crate::types::{FALSE, INVALID_HANDLE_VALUE, TRUE};
    use std::ffi::c_void;

    const APPHELP_CACHE_SERVICE_UPDATE: u32 = 2;
    const APPHELP_CACHE_SERVICE_FLUSH: u32 = 3;

    #[test]
    fn shim_dump_cache_walks_live_cache_without_evicting_or_clobbering_last_error() {
        let exe = r"C:\Games\DumpTarget.exe";
        let exe_w = to_wide_z(exe);
        let units: Vec<u16> = exe.encode_utf16().collect();
        let mut req = [0u8; 24];
        let len_bytes = (units.len() * 2) as u16;
        let max_bytes = ((units.len() + 1) * 2) as u16;
        req[0..2].copy_from_slice(&len_bytes.to_le_bytes());
        req[2..4].copy_from_slice(&max_bytes.to_le_bytes());
        req[8..16].copy_from_slice(&(units.as_ptr() as usize).to_le_bytes());
        req[16..24].copy_from_slice(&(INVALID_HANDLE_VALUE as usize).to_le_bytes());

        unsafe {
            assert_eq!(
                NtApphelpCacheControl(APPHELP_CACHE_SERVICE_FLUSH, std::ptr::null_mut()),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtApphelpCacheControl(
                    APPHELP_CACHE_SERVICE_UPDATE,
                    req.as_mut_ptr().cast::<c_void>(),
                ),
                STATUS_SUCCESS
            );

            let (dumps_before, entries_before) = snapshot_for_test();
            assert_eq!(entries_before.len(), 1);

            teb::set_last_error(0x7788);
            assert_eq!(
                ShimDumpCache(
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    0,
                ),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x7788);

            let (dumps_after, entries_after) = snapshot_for_test();
            assert_eq!(dumps_after, dumps_before + 1);
            assert_eq!(entries_after.len(), 1);

            let mut reason = 99u32;
            assert_eq!(
                BaseCheckAppcompatCache(
                    exe_w.as_ptr(),
                    INVALID_HANDLE_VALUE,
                    std::ptr::null(),
                    &mut reason,
                ),
                TRUE
            );
            assert_eq!(reason, 0);

            // Flushing clears the cache observed by subsequent dumps and checks.
            assert_eq!(BaseFlushAppcompatCache(), TRUE);
            assert_eq!(
                ShimDumpCache(
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    0,
                ),
                TRUE
            );
            assert_eq!(snapshot_for_test().1.len(), 0);
            assert_eq!(
                BaseCheckAppcompatCache(
                    exe_w.as_ptr(),
                    INVALID_HANDLE_VALUE,
                    std::ptr::null(),
                    &mut reason,
                ),
                FALSE
            );
            assert_eq!(reason, 1);
        }
    }
}
