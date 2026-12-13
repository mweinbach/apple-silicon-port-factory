//! Explicit WinLDAP library references. The Win32 SDK's Winldap.h specifies
//! the 1.1 LDAP_VERSION_INFO contract and pairs successful startup calls with
//! reference-counted cleanup. Wine 12.0-rc2 dlls/wldap32/{init,misc}.c
//! supplies the signatures only. In particular ldap_cleanup receives a Win64
//! HANDLE even though its wldap32.spec entry uses the word "long".
//! Wine reference Copyright 2005 Hans Leidekker. LGPL-2.1-or-later.
//! See LICENSE-LGPL-2.1.

use super::*;
use std::collections::BTreeMap;
use std::sync::Mutex;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LdapVersionInfo {
    pub lv_size: u32,
    pub lv_major: u32,
    pub lv_minor: u32,
}

const _: () = assert!(std::mem::size_of::<LdapVersionInfo>() == 12);

// Track each successful open separately. The handles are opaque, distinct
// from LDAP connections and BER cursors. Never pass an arbitrary guest value
// to the loader, even if it happens to be a valid module base.
static INSTANCES: Mutex<BTreeMap<usize, usize>> = Mutex::new(BTreeMap::new());

unsafe fn startup(
    version: *const LdapVersionInfo,
    instance: *mut usize,
    retain: impl FnOnce() -> Option<usize>,
) -> u32 {
    if !guest_span(version, 1, false) || !guest_span(instance, 1, true) {
        return LDAP_OPERATIONS_ERROR;
    }
    let info = version.read_unaligned();
    if info.lv_size as usize != std::mem::size_of::<LdapVersionInfo>()
        || info.lv_major != 1
        || info.lv_minor != 1
    {
        return LDAP_OPERATIONS_ERROR;
    }
    let Some(module) = retain() else {
        return LDAP_OPERATIONS_ERROR;
    };
    let key = fresh_handle();
    INSTANCES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(key, module);
    instance.write_unaligned(key);
    LDAP_SUCCESS
}

fn cleanup(instance: usize, release: impl FnOnce(usize) -> bool) -> u32 {
    let module = INSTANCES
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&instance);
    let Some(module) = module else {
        return LDAP_PARAM_ERROR;
    };
    // No loader work under the registry lock. Remove the token first so a
    // racing cleanup cannot release the same reference a second time.
    if release(module) {
        LDAP_SUCCESS
    } else {
        LDAP_OPERATIONS_ERROR
    }
}

pub unsafe extern "win64" fn ldap_startup(
    version: *const LdapVersionInfo,
    instance: *mut usize,
) -> u32 {
    startup(version, instance, || {
        let loader = crate::try_loader()?;
        let module = loader.get_module_handle(Some("wldap32.dll"))?;
        (loader.is_builtin_module(module) && loader.add_ref_module(module, false)).then_some(module)
    })
}

pub unsafe extern "win64" fn ldap_cleanup(instance: usize) -> u32 {
    cleanup(instance, |module| {
        crate::try_loader().is_some_and(|loader| loader.free_library(module))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const VERSION: LdapVersionInfo = LdapVersionInfo {
        lv_size: 12,
        lv_major: 1,
        lv_minor: 1,
    };

    #[test]
    fn fixed_slots_use_a_complete_handle_and_reject_bad_versions() {
        let start: unsafe extern "win64" fn(*const LdapVersionInfo, *mut usize) -> u32 =
            ldap_startup;
        let close: unsafe extern "win64" fn(usize) -> u32 = ldap_cleanup;
        for (number, name, entry) in [
            (201, "ldap_startup", start as *const ()),
            (202, "ldap_cleanup", close as *const ()),
        ] {
            assert_eq!(crate::lookup("wldap32.dll", name), Some(entry));
            assert_eq!(crate::lookup_ordinal("wldap32.dll", number), Some(entry));
        }
        unsafe {
            let mut out = usize::MAX;
            for version in [
                LdapVersionInfo {
                    lv_size: 8,
                    ..VERSION
                },
                LdapVersionInfo {
                    lv_major: 2,
                    ..VERSION
                },
                LdapVersionInfo {
                    lv_minor: 0,
                    ..VERSION
                },
            ] {
                assert_eq!(start(&version, &mut out), LDAP_OPERATIONS_ERROR);
            }
            assert_eq!(start(ptr::null(), &mut out), LDAP_OPERATIONS_ERROR);
            assert_eq!(start(&VERSION, ptr::null_mut()), LDAP_OPERATIONS_ERROR);
            assert_eq!(startup(&VERSION, &mut out, || None), LDAP_OPERATIONS_ERROR);
            assert_eq!(out, usize::MAX);
            assert_eq!(close(0), LDAP_PARAM_ERROR);
            assert_eq!(close(usize::MAX), LDAP_PARAM_ERROR);
        }
    }

    #[test]
    fn cleanup_retires_the_token_before_releasing_the_loader_reference() {
        let mut token = 0;
        unsafe {
            assert_eq!(startup(&VERSION, &mut token, || Some(7)), LDAP_SUCCESS);
        }
        let result = cleanup(token, |module| {
            assert_eq!(module, 7);
            let duplicate = std::thread::spawn(move || cleanup(token, |_| unreachable!()));
            assert_eq!(duplicate.join().unwrap(), LDAP_PARAM_ERROR);
            false
        });
        assert_eq!(result, LDAP_OPERATIONS_ERROR);
        assert_eq!(cleanup(token, |_| unreachable!()), LDAP_PARAM_ERROR);
    }

    #[test]
    fn startup_references_balance_independently() {
        unsafe {
            let mut storage = [0xeeu8; 32];
            let version = storage.as_mut_ptr().add(1).cast::<LdapVersionInfo>();
            version.write_unaligned(VERSION);
            let out = storage.as_mut_ptr().add(15).cast::<usize>();
            let base = 0x1_8000_0000usize;
            let mut count = 0;
            let mut retain = || {
                count += 1;
                Some(base)
            };
            assert_eq!(startup(version, out, &mut retain), LDAP_SUCCESS);
            let first = out.read_unaligned();
            assert_eq!(startup(version, out, &mut retain), LDAP_SUCCESS);
            let second = out.read_unaligned();
            assert_ne!(first, second);
            assert_eq!((storage[14], storage[23]), (0xee, 0xee));
            assert_eq!(count, 2);
            let mut release = |module| {
                assert_eq!(module, base);
                count -= 1;
                true
            };
            // Passing the image base, or a stale or truncated token, must
            // never release another caller's reference.
            assert_eq!(cleanup(base, &mut release), LDAP_PARAM_ERROR);
            assert_eq!(
                cleanup(first | (1usize << 40), &mut release),
                LDAP_PARAM_ERROR
            );
            assert_eq!(cleanup(first, &mut release), LDAP_SUCCESS);
            assert_eq!(cleanup(first, &mut release), LDAP_PARAM_ERROR);
            assert_eq!(cleanup(second, &mut release), LDAP_SUCCESS);
            assert_eq!(count, 0);
        }
    }
}
