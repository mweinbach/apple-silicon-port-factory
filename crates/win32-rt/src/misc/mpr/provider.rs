//! Legacy network provider services. ABI and failure paths from Wine 12.0-rc2
//! dlls/mpr/{auth.c,nps.c,netspi.h}, Copyright 1999 Ulrich Weigand and 2004
//! Mike McCormack for CodeWeavers Inc., LGPL-2.1-or-later.
//! Status words belong to the guest provider. The process has no interactive
//! network logon service and never asks a host account to verify anything.

use super::*;
use crate::misc::mswsock::storage::{read, readable, string, writable};
use std::sync::LazyLock;

static STATUS: LazyLock<Mutex<BTreeMap<(String, DWORD), DWORD>>> = LazyLock::new(Default::default);

unsafe fn provider(name: *const u8, wide: bool) -> Result<String, DWORD> {
    let name = string(name, wide).map_err(|_| WN_BAD_POINTER)?;
    if name.is_empty() || is_known_provider(&name) || name.eq_ignore_ascii_case("LanmanWorkstation")
    {
        return Ok(DEFAULT_PROVIDER_NAME.to_owned());
    }
    Ok(name.to_lowercase())
}

unsafe fn get_status(name: *const u8, wide: bool, index: DWORD, out: *mut DWORD) -> DWORD {
    if writable(out, 1).is_err() {
        return finish_wnet(WN_BAD_POINTER);
    }
    let key = match provider(name, wide) {
        Ok(key) => (key, index),
        Err(code) => return finish_wnet(code),
    };
    let value = STATUS.lock().unwrap().get(&key).copied().unwrap_or(0);
    out.write_unaligned(value);
    WN_SUCCESS
}

unsafe fn set_status(name: *const u8, wide: bool, index: DWORD, value: DWORD) -> DWORD {
    let key = match provider(name, wide) {
        Ok(key) => (key, index),
        Err(code) => return finish_wnet(code),
    };
    let mut status = STATUS.lock().unwrap();
    if value == 0 {
        status.remove(&key);
    } else {
        status.insert(key, value);
    }
    WN_SUCCESS
}

pub unsafe extern "win64" fn PwdGetPasswordStatusA(
    name: LPCSTR,
    index: DWORD,
    out: *mut DWORD,
) -> DWORD {
    get_status(name, false, index, out)
}
pub unsafe extern "win64" fn PwdGetPasswordStatusW(
    name: LPCWSTR,
    index: DWORD,
    out: *mut DWORD,
) -> DWORD {
    get_status(name.cast(), true, index, out)
}
pub unsafe extern "win64" fn PwdSetPasswordStatusA(
    name: LPCSTR,
    index: DWORD,
    value: DWORD,
) -> DWORD {
    set_status(name, false, index, value)
}
pub unsafe extern "win64" fn PwdSetPasswordStatusW(
    name: LPCWSTR,
    index: DWORD,
    value: DWORD,
) -> DWORD {
    set_status(name.cast(), true, index, value)
}

pub unsafe extern "win64" fn NPSSetCustomTextA(text: LPSTR) {
    match string(text, false) {
        Ok(description) => LAST_WNET_ERROR.with(|slot| slot.borrow_mut().description = description),
        Err(_) => set_last_error(WN_BAD_POINTER),
    }
}

pub unsafe extern "win64" fn NPSAuthenticationDialogA(dialog: *mut u8) -> DWORD {
    use crate::kernel32::module::{FindResourceW, GetModuleHandleW};
    use crate::strings::to_wide_z;

    // AUTHDLGSTRUCTA on Win64 has cbStructure at 0 and dwFlags at 96.
    let Ok(size) = read(dialog.cast::<u32>()) else {
        return finish_wnet(WN_BAD_POINTER);
    };
    if size < 104 || readable(dialog, 104).is_err() {
        return finish_wnet(WN_BAD_POINTER);
    }
    let flags = dialog.add(96).cast::<DWORD>().read_unaligned();
    if flags & !0x3f != 0 {
        return finish_wnet(WN_BAD_VALUE);
    }
    // These pairs are the three output pointers and byte capacities.
    // Check bounds without reading any account data from those buffers.
    for offset in [24, 40, 56] {
        let out = dialog.add(offset).cast::<*mut u8>().read_unaligned();
        let capacity = dialog.add(offset + 8).cast::<DWORD>().read_unaligned();
        if capacity != 0 && writable(out, capacity as usize).is_err() {
            return finish_wnet(WN_BAD_POINTER);
        }
    }
    // Wine nps.c passes MPR's IDD_PROXYDLG template to DialogBoxParamW.
    // Its return on a missing template is -1, with FindResource's error.
    // A built-in MPR has no such dialog. Never substitute the EXE's
    // resources, a host password prompt, or pre-filled guest output.
    const IDD_PROXYDLG: usize = 0x400; // Wine dlls/mpr/mprres.h
    const RT_DIALOG: usize = 5;
    if crate::try_loader().is_none() {
        set_last_error(1813); // ERROR_RESOURCE_TYPE_NOT_FOUND
        return DWORD::MAX;
    }
    let module = GetModuleHandleW(to_wide_z("mpr.dll").as_ptr());
    if module.is_null()
        || FindResourceW(module, IDD_PROXYDLG as LPCWSTR, RT_DIALOG as LPCWSTR).is_null()
    {
        return DWORD::MAX;
    }
    // An external template does not supply an interactive provider.
    finish_wnet(WN_NOT_SUPPORTED)
}

unsafe fn network_session(name: *const u8, wide: bool) -> DWORD {
    let name = match provider(name, wide) {
        Ok(name) => name,
        Err(code) => return finish_wnet(code),
    };
    if !is_known_provider(&name) {
        return finish_wnet(WN_BAD_PROVIDER);
    }
    finish_wnet(WN_NO_NETWORK)
}

pub unsafe extern "win64" fn WNetLogonA(name: LPCSTR, _owner: HWND) -> DWORD {
    network_session(name, false)
}
pub unsafe extern "win64" fn WNetLogonW(name: LPCWSTR, _owner: HWND) -> DWORD {
    network_session(name.cast(), true)
}
pub unsafe extern "win64" fn WNetLogoffA(name: LPCSTR, _owner: HWND) -> DWORD {
    network_session(name, false)
}
pub unsafe extern "win64" fn WNetLogoffW(name: LPCWSTR, _owner: HWND) -> DWORD {
    network_session(name.cast(), true)
}

unsafe fn change(name: *const u8, wide: bool, owner: HWND, info: *mut u8) -> DWORD {
    // Validate CHANGEPWDINFOA/W itself, never dereference account fields.
    if !info.is_null() {
        if readable(info, 24).is_err() {
            return finish_wnet(WN_BAD_POINTER);
        }
        let output = info.add(8).cast::<*mut u8>().read_unaligned();
        let capacity = info.add(16).cast::<DWORD>().read_unaligned();
        if capacity != 0 && writable(output, capacity as usize).is_err() {
            return finish_wnet(WN_BAD_POINTER);
        }
    }
    if !owner.is_null() && crate::user32::window::IsWindow(owner) == 0 {
        return finish_wnet(WN_BAD_HANDLE);
    }
    let provider = match provider(name, wide) {
        Ok(provider) if is_known_provider(&provider) => provider,
        Ok(_) => return finish_wnet(WN_BAD_PROVIDER),
        Err(code) => return finish_wnet(code),
    };
    // A local redirection advertises connection capabilities only.
    // Distinguish a loaded redirector from having no session at all.
    let active = mpr_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .active
        .values()
        .any(|entry| entry.provider.eq_ignore_ascii_case(&provider));
    finish_wnet(if active {
        WN_NOT_SUPPORTED
    } else {
        WN_NO_NETWORK
    })
}

pub unsafe extern "win64" fn PwdChangePasswordA(
    name: LPCSTR,
    owner: HWND,
    _flags: DWORD,
    info: *mut u8,
) -> DWORD {
    change(name, false, owner, info)
}
pub unsafe extern "win64" fn PwdChangePasswordW(
    name: LPCWSTR,
    owner: HWND,
    _flags: DWORD,
    info: *mut u8,
) -> DWORD {
    change(name.cast(), true, owner, info)
}

fn verify<T>(value: *const T, matched: *mut BOOL) -> DWORD {
    if value.is_null() || writable(matched, 1).is_err() {
        return finish_wnet(WN_BAD_POINTER);
    }
    finish_wnet(WN_NO_NETWORK)
}

pub unsafe extern "win64" fn WNetVerifyPasswordA(value: LPCSTR, matched: *mut BOOL) -> DWORD {
    verify(value, matched)
}
pub unsafe extern "win64" fn WNetVerifyPasswordW(value: LPCWSTR, matched: *mut BOOL) -> DWORD {
    verify(value, matched)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn status_words_are_shared_across_aw_but_scoped_to_provider_and_index() {
        unsafe {
            let name = b"GuestStatusFixture\0";
            let wide: Vec<_> = "GUESTSTATUSFIXTURE\0".encode_utf16().collect();
            let mut buf = [0x5a; 6];
            let output = buf.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                PwdSetPasswordStatusA(name.as_ptr(), 3, 0x12345678),
                WN_SUCCESS
            );
            assert_eq!(PwdGetPasswordStatusW(wide.as_ptr(), 3, output), WN_SUCCESS);
            assert_eq!(output.read_unaligned(), 0x12345678);
            assert_eq!(PwdGetPasswordStatusA(name.as_ptr(), 2, output), WN_SUCCESS);
            assert_eq!(output.read_unaligned(), 0);
            assert_eq!(
                PwdGetPasswordStatusW(wide.as_ptr(), 3, null_mut()),
                WN_BAD_POINTER
            );
            assert_eq!(PwdSetPasswordStatusW(wide.as_ptr(), 3, 0), WN_SUCCESS);
            assert_eq!(PwdGetPasswordStatusA(name.as_ptr(), 3, output), WN_SUCCESS);
            assert_eq!(output.read_unaligned(), 0);
            assert_eq!((buf[0], buf[5]), (0x5a, 0x5a));
        }
    }

    #[test]
    fn dialog_and_logon_unavailability_preserve_caller_data() {
        unsafe {
            let mut dialog = [0u8; 104];
            assert_eq!(
                NPSAuthenticationDialogA(dialog.as_mut_ptr()),
                WN_BAD_POINTER
            );
            dialog[0] = 104;
            let before = dialog;
            assert_eq!(NPSAuthenticationDialogA(dialog.as_mut_ptr()), DWORD::MAX);
            assert_eq!(dialog, before);
            dialog[32] = 1;
            assert_eq!(
                NPSAuthenticationDialogA(dialog.as_mut_ptr()),
                WN_BAD_POINTER
            );
            let mut info = [0u8; 24];
            info[16] = 1;
            assert_eq!(
                PwdChangePasswordA(null(), null_mut(), 0, info.as_mut_ptr()),
                WN_BAD_POINTER
            );
            assert_eq!(
                PwdChangePasswordW(null(), usize::MAX as HWND, 0, null_mut()),
                WN_BAD_HANDLE
            );
            assert_eq!(
                PwdChangePasswordA(
                    c"MissingProvider".as_ptr().cast(),
                    null_mut(),
                    0,
                    null_mut()
                ),
                WN_BAD_PROVIDER
            );
            assert_eq!(WNetLogonA(null(), null_mut()), WN_NO_NETWORK);
            assert_eq!(crate::teb::last_error(), WN_NO_NETWORK);
            assert_eq!(WNetLogoffW(null(), null_mut()), WN_NO_NETWORK);
            assert_eq!(
                PwdChangePasswordW(null(), null_mut(), 0, null_mut()),
                WN_NO_NETWORK
            );
            let mut flag = 0x76543210;
            assert_eq!(
                WNetVerifyPasswordA(c"".as_ptr().cast(), &mut flag),
                WN_NO_NETWORK
            );
            assert_eq!(flag, 0x76543210);
            assert_eq!(WNetVerifyPasswordW(null(), &mut flag), WN_BAD_POINTER);
            assert_eq!(flag, 0x76543210);
        }
    }

    #[test]
    fn custom_text_replaces_description_only_and_copies_it() {
        unsafe {
            let mut text = *b"new\0";
            WNetSetLastErrorA(71, c"old".as_ptr().cast(), c"provider".as_ptr().cast());
            NPSSetCustomTextA(text.as_mut_ptr());
            text[0] = b'X';
            assert_eq!(&text, b"Xew\0");
            LAST_WNET_ERROR.with(|slot| {
                let value = slot.borrow();
                assert_eq!(value.description, "new");
                assert_eq!(value.provider, "provider");
                assert_eq!(value.code, 71);
            });
        }
    }
}
