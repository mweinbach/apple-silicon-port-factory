//! Software provider options per wincrypt.h and Microsoft CryptSetProvParam.
//! Client HWNDs belong to the guest window manager. No smart-card PIN
//! storage or hardware-only RNG exists in the software provider.

use super::{
    capi_providers, err, guest_io as io, NTE_BAD_FLAGS, NTE_BAD_KEYSET, NTE_BAD_TYPE, NTE_BAD_UID,
};
use crate::types::{err::*, BOOL, FALSE, HWND, TRUE};
use std::sync::atomic::{AtomicUsize, Ordering};

const PP_CLIENT_HWND: u32 = 1;
const PP_KEYSET_SEC_DESCR: u32 = 8;
const PP_USE_HARDWARE_RNG: u32 = 38;
static DEFAULT_WINDOW: AtomicUsize = AtomicUsize::new(0);

pub(super) fn default_window() -> usize {
    DEFAULT_WINDOW.load(Ordering::Acquire)
}

pub unsafe extern "win64" fn CryptSetProvParam(
    provider: usize,
    param: u32,
    data: *const u8,
    flags: u32,
) -> BOOL {
    let mut providers = capi_providers().lock().unwrap();
    if !(provider == 0 && param == PP_CLIENT_HWND) && !providers.contains_key(&provider) {
        return err(NTE_BAD_UID, FALSE);
    }
    if flags != 0 && param != PP_KEYSET_SEC_DESCR {
        return err(NTE_BAD_FLAGS, FALSE);
    }
    match param {
        PP_CLIENT_HWND => {
            let Ok(bytes) = io::read::<8>(data) else {
                return err(ERROR_INVALID_PARAMETER, FALSE);
            };
            let window = usize::from_le_bytes(bytes);
            if window != 0
                && window != crate::user32::window::DESKTOP_HWND
                && crate::user32::window::IsWindow(window as HWND) == FALSE
            {
                return err(ERROR_INVALID_WINDOW_HANDLE, FALSE);
            }
            if provider == 0 {
                DEFAULT_WINDOW.store(window, Ordering::Release);
            } else if let Some(prov) = providers.get_mut(&provider) {
                prov.client_window = window;
            }
            TRUE
        }
        PP_KEYSET_SEC_DESCR if flags & !15 != 0 || flags == 0 => err(NTE_BAD_FLAGS, FALSE),
        PP_KEYSET_SEC_DESCR if providers[&provider].ephemeral => err(NTE_BAD_KEYSET, FALSE),
        PP_USE_HARDWARE_RNG if !data.is_null() => err(ERROR_INVALID_PARAMETER, FALSE),
        // No provider capability is inferred from a non-null data buffer.
        // Unrecognized options never cause their payload to be read.
        _ => err(NTE_BAD_TYPE, FALSE),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{CryptAcquireContextA, CryptReleaseContext, CRYPT_VERIFYCONTEXT};
    use std::ptr::null;

    #[test]
    fn owners_are_snapshotted_at_acquisition_and_bad_options_leave_them_intact() {
        unsafe {
            let mut data = [0u8; 9];
            let owner = crate::user32::window::GetDesktopWindow() as usize;
            data[1..].copy_from_slice(&owner.to_le_bytes());
            let raw = data.as_ptr().add(1);
            let saved = default_window();
            assert_eq!(CryptSetProvParam(0, PP_CLIENT_HWND, raw, 0), TRUE);
            let mut provider = 0;
            let acquired =
                CryptAcquireContextA(&mut provider, null(), null(), 1, CRYPT_VERIFYCONTEXT);
            DEFAULT_WINDOW.store(saved, Ordering::Release);
            assert_eq!(acquired, TRUE);
            let current = || capi_providers().lock().unwrap()[&provider].client_window;
            assert_eq!(current(), owner);
            assert_eq!(
                CryptSetProvParam(provider, PP_CLIENT_HWND, null(), 0),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
            assert_eq!(CryptSetProvParam(provider, PP_CLIENT_HWND, raw, 1), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_BAD_FLAGS);
            assert_eq!(
                CryptSetProvParam(provider, PP_USE_HARDWARE_RNG, null(), 0),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), NTE_BAD_TYPE);
            assert_eq!(current(), owner);
            assert_eq!(
                CryptSetProvParam(provider, PP_CLIENT_HWND, [0u8; 8].as_ptr(), 0),
                TRUE
            );
            assert_eq!(current(), 0);
            assert_eq!(CryptReleaseContext(provider, 0), TRUE);
            assert_eq!(CryptSetProvParam(provider, PP_CLIENT_HWND, raw, 0), FALSE);
            assert_eq!(crate::teb::last_error(), NTE_BAD_UID);
        }
    }
}
