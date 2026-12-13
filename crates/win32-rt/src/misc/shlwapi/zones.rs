//! SHLWAPI's URL checks use the same IInternetSecurityManager as URLMON.
//! ABI and optional-argument behavior from ReactOS
//! dll/win32/shlwapi/zonechk.c, Copyright 2026 Katayama Hirofumi MZ
//! (LGPL-2.0-or-later), and Wine 12 include/urlmon.idl.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::wine_com::{valid_buffer, valid_table};
use crate::com::{self, guid, ComPtr, Guid};
use crate::misc::shell32::checked_units;
use crate::strings::DEFAULT_MAX_STR_LEN;
use crate::types::*;
use std::ptr::null_mut;

const IID_SECURITY_MANAGER: Guid = guid("79eac9ee-baf9-11ce-8c82-00aa004ba90b");
const PUAF_ISFILE: u32 = 2;

// Query the supplied manager for a temporary owned interface. A caller of
// ZoneCheckHost already holds that interface and lends it without a QI.
pub(super) unsafe fn security_manager(cached: LPVOID) -> Result<ComPtr, HRESULT> {
    let mut manager = null_mut();
    let hr = if cached.is_null() {
        crate::misc::urlmon::CoInternetCreateSecurityManager(null_mut(), &mut manager, 0)
    } else if valid_table(cached, 0) {
        com::com_call_qi(cached, &IID_SECURITY_MANAGER, &mut manager)
    } else {
        return Err(E_POINTER);
    };
    if hr < 0 {
        return Err(hr);
    }
    if manager.is_null() {
        return Err(E_NOINTERFACE);
    }
    if !valid_table(manager, 2) {
        return Err(E_POINTER);
    }
    ComPtr::from_raw(manager).ok_or(E_NOINTERFACE)
}

struct Action {
    policy: *mut u8,
    policy_bytes: u32,
    context: *mut u8,
    context_bytes: u32,
    action: u32,
    flags: u32,
}

impl Action {
    unsafe fn process(mut self, manager: LPVOID, url: LPCWSTR, site: LPVOID) -> HRESULT {
        if url.is_null() || manager.is_null() {
            return E_INVALIDARG;
        }
        if !valid_table(manager, 7) || (!site.is_null() && !valid_table(site, 2)) {
            return E_POINTER;
        }
        // Each omitted buffer has its own four-byte scratch storage. Preserve
        // short caller-provided lengths, including zero, for ProcessUrlAction.
        let mut policy = 0u32;
        let mut context = 0u32;
        if self.policy.is_null() {
            self.policy = (&raw mut policy).cast();
            self.policy_bytes = 4;
        }
        if self.context.is_null() {
            self.context = (&raw mut context).cast();
            self.context_bytes = 4;
        }
        if !valid_buffer(self.policy, self.policy_bytes as usize, true)
            || !valid_buffer(self.context, self.context_bytes as usize, false)
        {
            return E_POINTER;
        }
        let mut wide = match checked_units(url, DEFAULT_MAX_STR_LEN) {
            Ok(text) if text.len() < DEFAULT_MAX_STR_LEN => text,
            Ok(_) => return E_INVALIDARG,
            Err(_) => return E_POINTER,
        };
        wide.push(0);
        let vt = manager.cast::<*const usize>().read_unaligned();
        let method = vt.add(7).read_unaligned();
        if method == 0 {
            return E_NOTIMPL;
        }
        if !site.is_null() {
            let hr = com::com_call_slot(manager, 3, site as u64, 0, 0);
            if hr < 0 {
                return hr;
            }
        }
        let result = crate::call_guest9(
            method,
            [
                manager as u64,
                wide.as_ptr() as u64,
                self.action as u64,
                self.policy as u64,
                self.policy_bytes as u64,
                self.context as u64,
                self.context_bytes as u64,
                self.flags as u64,
                0,
            ],
        )
        .map_or(E_NOTIMPL, |hr| hr as HRESULT);
        if !site.is_null() {
            com::com_call_slot(manager, 3, 0, 0, 0);
        }
        result
    }
}

pub(super) unsafe extern "win64" fn ZoneCheckUrlExCacheW(
    url: LPCWSTR,
    policy: *mut u8,
    policy_bytes: u32,
    context: *mut u8,
    context_bytes: u32,
    action: u32,
    flags: u32,
    site: LPVOID,
    cached: LPVOID,
) -> HRESULT {
    if url.is_null() {
        return E_INVALIDARG;
    }
    let manager = match security_manager(cached) {
        Ok(value) => value,
        Err(hr) => return hr,
    };
    Action {
        policy,
        policy_bytes,
        context,
        context_bytes,
        action,
        flags,
    }
    .process(manager.as_ptr(), url, site)
}

pub(super) unsafe extern "win64" fn ZoneCheckUrlExCacheA(
    url: LPCSTR,
    policy: *mut u8,
    policy_bytes: u32,
    context: *mut u8,
    context_bytes: u32,
    action: u32,
    flags: u32,
    site: LPVOID,
    cached: LPVOID,
) -> HRESULT {
    let bytes = match checked_units(url, DEFAULT_MAX_STR_LEN) {
        Ok(text) if text.len() < DEFAULT_MAX_STR_LEN => text,
        Ok(_) => return E_INVALIDARG,
        Err(_) if url.is_null() => return E_INVALIDARG,
        Err(_) => return E_POINTER,
    };
    let Ok(mut wide) = crate::kernel32::string::mb_to_wide(0, 0, &bytes) else {
        return E_INVALIDARG;
    };
    wide.push(0);
    ZoneCheckUrlExCacheW(
        wide.as_ptr(),
        policy,
        policy_bytes,
        context,
        context_bytes,
        action,
        flags,
        site,
        cached,
    )
}

pub(super) unsafe extern "win64" fn ZoneCheckUrlExA(
    url: LPCSTR,
    policy: *mut u8,
    policy_bytes: u32,
    context: *mut u8,
    context_bytes: u32,
    action: u32,
    flags: u32,
    site: LPVOID,
) -> HRESULT {
    ZoneCheckUrlExCacheA(
        url,
        policy,
        policy_bytes,
        context,
        context_bytes,
        action,
        flags,
        site,
        null_mut(),
    )
}

pub(super) unsafe extern "win64" fn ZoneCheckUrlExW(
    url: LPCWSTR,
    policy: *mut u8,
    policy_bytes: u32,
    context: *mut u8,
    context_bytes: u32,
    action: u32,
    flags: u32,
    site: LPVOID,
) -> HRESULT {
    ZoneCheckUrlExCacheW(
        url,
        policy,
        policy_bytes,
        context,
        context_bytes,
        action,
        flags,
        site,
        null_mut(),
    )
}

pub(super) unsafe extern "win64" fn ZoneCheckUrlA(
    url: LPCSTR,
    action: u32,
    flags: u32,
    site: LPVOID,
) -> HRESULT {
    ZoneCheckUrlExA(url, null_mut(), 0, null_mut(), 0, action, flags, site)
}

pub(super) unsafe extern "win64" fn ZoneCheckUrlW(
    url: LPCWSTR,
    action: u32,
    flags: u32,
    site: LPVOID,
) -> HRESULT {
    ZoneCheckUrlExW(url, null_mut(), 0, null_mut(), 0, action, flags, site)
}

pub(super) unsafe extern "win64" fn ZoneCheckPathA(
    url: LPCSTR,
    action: u32,
    flags: u32,
    site: LPVOID,
) -> HRESULT {
    ZoneCheckUrlA(url, action, flags | PUAF_ISFILE, site)
}

pub(super) unsafe extern "win64" fn ZoneCheckPathW(
    url: LPCWSTR,
    action: u32,
    flags: u32,
    site: LPVOID,
) -> HRESULT {
    ZoneCheckUrlW(url, action, flags | PUAF_ISFILE, site)
}

pub(super) unsafe extern "win64" fn ZoneCheckHostEx(
    manager: LPVOID,
    policy: *mut u8,
    policy_bytes: u32,
    context: *mut u8,
    context_bytes: u32,
    url: LPCWSTR,
    action: u32,
) -> HRESULT {
    Action {
        policy,
        policy_bytes,
        context,
        context_bytes,
        action,
        flags: 0,
    }
    .process(manager, url, null_mut())
}

pub(super) unsafe extern "win64" fn ZoneCheckHost(
    manager: LPVOID,
    url: LPCWSTR,
    action: u32,
) -> HRESULT {
    ZoneCheckHostEx(manager, null_mut(), 0, null_mut(), 0, url, action)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null;

    #[test]
    fn urlmon_disallow_policy_uses_exact_size_and_does_not_touch_rejected_outputs() {
        unsafe {
            let url = crate::strings::to_wide_z("https://example.invalid/resource");
            let mut buf = [0xa5u8; 6];
            let p = buf.as_mut_ptr().add(1);
            assert_eq!(
                ZoneCheckUrlExW(null(), p, 4, null_mut(), 0, 0x1401, 0, null_mut()),
                E_INVALIDARG
            );
            assert_eq!(
                ZoneCheckHost(null_mut(), url.as_ptr(), 0x1401),
                E_INVALIDARG
            );
            assert_eq!(buf, [0xa5; 6]);
            assert_eq!(
                ZoneCheckUrlExW(url.as_ptr(), p, 3, null_mut(), 0, 0x1401, 0, null_mut()),
                S_FALSE
            );
            assert_eq!(buf, [0xa5; 6]);
            assert_eq!(
                ZoneCheckUrlExW(url.as_ptr(), p, 4, null_mut(), 0, 0x1401, 0, null_mut()),
                S_FALSE
            );
            assert_eq!(buf, [0xa5, 3, 0, 0, 0, 0xa5]);
            let manager = security_manager(null_mut()).unwrap();
            assert_eq!(
                ZoneCheckHost(manager.as_ptr(), url.as_ptr(), 0x1401),
                S_FALSE
            );
            assert_eq!(
                ZoneCheckUrlExCacheA(
                    c"https://example.invalid/".as_ptr().cast(),
                    p,
                    4,
                    null_mut(),
                    0,
                    0x1203,
                    0,
                    null_mut(),
                    manager.as_ptr()
                ),
                S_FALSE
            );
            assert_eq!(p.cast::<u32>().read_unaligned(), 3);
        }
    }
}
