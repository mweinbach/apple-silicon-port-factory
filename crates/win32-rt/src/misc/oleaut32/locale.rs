//! Automation locale policy from Microsoft Learn's legacy Automation
//! SetVarConversionLocaleSetting and GetVarConversionLocaleSetting contracts.
//! Wine 12.0-rc2 dlls/oleaut32/oleaut32.spec fixes the public slots at 325/326.

use crate::kernel32::memory::inaccessible;
use crate::kernel32::string::{
    GetSystemDefaultLCID, GetThreadLocale, GetUserDefaultLCID, LOCALE_USER_DEFAULT,
};
use crate::types::{E_INVALIDARG, E_POINTER, HRESULT, S_OK};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::OnceLock;

static POLICY: AtomicU32 = AtomicU32::new(0);
static CACHED_USER: OnceLock<u32> = OnceLock::new();

pub unsafe extern "win64" fn SetVarConversionLocaleSetting(flags: u32) -> HRESULT {
    if flags > 2 {
        return E_INVALIDARG;
    }
    POLICY.store(flags, Ordering::Release);
    S_OK
}

pub unsafe extern "win64" fn GetVarConversionLocaleSetting(flags: *mut u32) -> HRESULT {
    if flags.is_null() || inaccessible(flags as usize, size_of::<u32>(), true).is_some() {
        return E_POINTER;
    }
    flags.write_unaligned(POLICY.load(Ordering::Acquire));
    S_OK
}

/// Keep an explicit locale (including LOCALE_SYSTEM_DEFAULT or INVARIANT).
/// The single guest user has no impersonation tokens. Its current regional
/// settings are represented by the calling thread's NLS locale.
pub(super) fn conversion_lcid(lcid: u32) -> u32 {
    if !matches!(lcid, 0 | LOCALE_USER_DEFAULT) {
        return lcid;
    }
    unsafe {
        match POLICY.load(Ordering::Acquire) {
            1 => GetThreadLocale(),
            2 => GetSystemDefaultLCID(),
            _ => *CACHED_USER.get_or_init(|| GetUserDefaultLCID()),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::string::SetThreadLocale;
    use crate::misc::oleaut32::{normalize_automation_number, parse_ole_date_str};

    struct Restore(u32, u32);
    impl Drop for Restore {
        fn drop(&mut self) {
            unsafe {
                SetVarConversionLocaleSetting(self.0);
                SetThreadLocale(self.1);
            }
        }
    }

    #[test]
    fn policy_selects_default_nls_for_dates_and_numbers() {
        unsafe {
            let _restore = Restore(POLICY.load(Ordering::Acquire), GetThreadLocale());
            let mut bytes = [0xa5u8; 6];
            let out = bytes.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(SetVarConversionLocaleSetting(0), S_OK);
            assert_eq!(GetVarConversionLocaleSetting(out), S_OK);
            assert_eq!(out.read_unaligned(), 0);
            assert_eq!(conversion_lcid(LOCALE_USER_DEFAULT), GetUserDefaultLCID());
            assert_ne!(SetThreadLocale(0x407), 0);
            assert_eq!(SetVarConversionLocaleSetting(1), S_OK);
            assert_eq!(conversion_lcid(0), 0x407);
            assert_eq!(conversion_lcid(0x409), 0x409);
            assert_eq!(
                normalize_automation_number("12,5", LOCALE_USER_DEFAULT).unwrap(),
                "12.5"
            );
            let german = parse_ole_date_str("03/02/2024", LOCALE_USER_DEFAULT).unwrap();
            let us = parse_ole_date_str("03/02/2024", 0x409).unwrap();
            assert_ne!(german, us);
            assert_eq!(SetVarConversionLocaleSetting(3), E_INVALIDARG);
            assert_eq!(GetVarConversionLocaleSetting(out), S_OK);
            assert_eq!(out.read_unaligned(), 1);
            assert_eq!(SetVarConversionLocaleSetting(2), S_OK);
            assert_eq!(conversion_lcid(LOCALE_USER_DEFAULT), GetSystemDefaultLCID());
            assert_eq!(
                parse_ole_date_str("03/02/2024", LOCALE_USER_DEFAULT).unwrap(),
                us
            );
            assert_eq!(GetVarConversionLocaleSetting(out), S_OK);
            assert_eq!(out.read_unaligned(), 2);
            assert_eq!((bytes[0], bytes[5]), (0xa5, 0xa5));
            assert_eq!(
                GetVarConversionLocaleSetting(std::ptr::null_mut()),
                E_POINTER
            );
        }
    }
}
