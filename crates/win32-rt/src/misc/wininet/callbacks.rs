//! WinINet owns these callback exports. The HTTP handle table and synchronous
//! creation/closing notifications live with the shared WinHTTP implementation.
//! No asynchronous transport or string-bearing notifications are registered.
//! Based on Wine 12.0-rc2 dlls/wininet/{wininet.spec,internet.c}
//! (InternetSetStatusCallbackA/W), Copyright 1999 Corel Corporation,
//! 2002 CodeWeavers Inc., Jaco Greeff and TransGaming Technologies Inc.,
//! 2004 Mike McCormack for CodeWeavers. LGPL-2.1-or-later.

use crate::misc::winhttp::set_wininet_callback;

// Callback addresses are guest code pointers. Only the guest call bridge may
// invoke one. Preserve all 64 bits, including the -1 failure sentinel.
pub unsafe extern "win64" fn InternetSetStatusCallbackA(handle: usize, callback: usize) -> usize {
    set_wininet_callback(handle, callback, false)
}

pub unsafe extern "win64" fn InternetSetStatusCallbackW(handle: usize, callback: usize) -> usize {
    set_wininet_callback(handle, callback, true)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::winhttp::{
        InternetCloseHandle, InternetOpenA, InternetQueryOptionW, WinHttpCloseHandle, WinHttpOpen,
    };
    use crate::types::{err, TRUE};
    use std::ptr::null;

    #[test]
    fn callback_replacement_is_per_handle_and_preserves_guest_pointer_width() {
        // Context zero suppresses notifications. Clear both markers before
        // closing. The x64 guest exercises callbacks with real function bodies.
        const FIRST: usize = 0x1234_5678_9000;
        const SECOND: usize = 0x4321_fedc_1000;
        unsafe {
            let session = InternetOpenA(null(), 1, null(), null(), 0);
            assert_ne!(session, 0);
            assert_eq!(InternetSetStatusCallbackA(session, FIRST), 0);
            assert_eq!(InternetSetStatusCallbackW(session, SECOND), FIRST);
            let mut raw = [0x89u8; 10];
            let mut size = 8;
            let slot = raw.as_mut_ptr().add(1);
            assert_eq!(InternetQueryOptionW(session, 1, slot, &mut size), TRUE);
            assert_eq!(size, 8);
            assert_eq!(slot.cast::<usize>().read_unaligned(), SECOND);
            assert_eq!((raw[0], raw[9]), (0x89, 0x89));
            assert_eq!(InternetSetStatusCallbackA(session, 0), SECOND);
            assert_eq!(InternetSetStatusCallbackW(session, 0), 0);
            assert_eq!(InternetCloseHandle(session), TRUE);
            assert_eq!(InternetSetStatusCallbackA(session, 0), usize::MAX);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(InternetSetStatusCallbackW(0, 0), usize::MAX);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);

            let http = WinHttpOpen(null(), 1, null(), null(), 0);
            assert_ne!(http, 0);
            assert_eq!(InternetSetStatusCallbackW(http, 0), usize::MAX);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
            assert_eq!(WinHttpCloseHandle(http), TRUE);
        }
    }
}
