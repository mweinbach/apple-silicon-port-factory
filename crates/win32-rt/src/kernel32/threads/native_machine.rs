//! Wine 12.0-rc2 dlls/kernelbase/file.c (John Burton, Alexandre Julliard,
//! Jeff Zaroyko) and thread.c (Alexandre Julliard). LGPL-2.1-or-later.
//! Never modify the caller's redirect cookie on an NT failure.
use crate::kernel32::guest;
use crate::ntdll;
use crate::types::{BOOL, HANDLE, TRUE};
use std::ffi::c_void;

unsafe fn result(s: i32) -> BOOL {
    if s < 0 {
        guest::fail(ntdll::RtlNtStatusToDosError(s))
    } else {
        TRUE
    }
}

pub unsafe extern "win64" fn Wow64SetThreadContext(thread: HANDLE, ctx: *const c_void) -> BOOL {
    result(ntdll::RtlWow64SetThreadContext(thread, ctx))
}

pub unsafe extern "win64" fn Wow64DisableWow64FsRedirection(old: *mut *mut c_void) -> BOOL {
    result(ntdll::RtlWow64EnableFsRedirectionEx(1, old.cast()))
}

// The SDK uses BOOLEAN as the input. Wine fills the full EAX result
// because some callers inspect all 32 bits.
pub unsafe extern "win64" fn Wow64EnableWow64FsRedirection(enable: u8) -> u32 {
    result(ntdll::RtlWow64EnableFsRedirection(enable)) as u32
}

pub unsafe extern "win64" fn Wow64RevertWow64FsRedirection(old: *mut c_void) -> BOOL {
    result(ntdll::RtlWow64EnableFsRedirection(old.is_null() as u8))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn native_guest_has_no_redirected_view_or_i386_context() {
        unsafe {
            let mut old = usize::MAX as *mut c_void;
            assert_eq!(Wow64DisableWow64FsRedirection(&mut old), 0);
            assert_eq!(old as usize, usize::MAX);
            assert_eq!(Wow64RevertWow64FsRedirection(old), 0);
            assert_eq!(Wow64EnableWow64FsRedirection(1), 0);
            let mut ctx = [0u32; 179];
            ctx[0] = 0x10001;
            assert_eq!(
                Wow64SetThreadContext(crate::handles::CURRENT_THREAD, ctx.as_ptr().cast()),
                0
            );
            assert_eq!(
                crate::teb::last_error(),
                crate::types::err::ERROR_INVALID_PARAMETER
            );
        }
    }
}
