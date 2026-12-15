// SPDX-License-Identifier: LGPL-2.1-or-later
// MSI message box ABI and routing adapted from Wine 12.0-rc2
// dlls/msi/{msi.c,msi.spec}, include/msi.h and programs/msiexec/msiexec.c.
// Copyright 2002–2005 Mike McCormack for CodeWeavers.
// See LICENSE-LGPL-2.1 and THIRD_PARTY_NOTICES.md.
//! Delegate presentation, owner checks, localization and the button result
//! to USER32. The extra installer parameters have no documented semantics.

use super::*;
use crate::user32::misc::{MessageBoxExA, MessageBoxExW};

fn accept_extensions(extra: u32, flags: u32) -> bool {
    if extra == 0 && flags == 0 {
        return true;
    }
    // The Wine caller supplies zero for both private parameters. Do not
    // silently discard nonzero options and present a different prompt.
    log::warn!("msi!MsiMessageBox: unsupported extension={extra:#x}, flags={flags:#x}");
    crate::teb::set_last_error(ERROR_NOT_SUPPORTED);
    false
}

pub unsafe extern "win64" fn MsiMessageBoxA(
    owner: HWND,
    text: LPCSTR,
    caption: LPCSTR,
    style: u32,
    language: u16,
    flags: u32,
) -> u32 {
    MsiMessageBoxExA(owner, text, caption, style, 0, language, flags)
}

pub unsafe extern "win64" fn MsiMessageBoxW(
    owner: HWND,
    text: LPCWSTR,
    caption: LPCWSTR,
    style: u32,
    language: u16,
    flags: u32,
) -> u32 {
    MsiMessageBoxExW(owner, text, caption, style, 0, language, flags)
}

pub unsafe extern "win64" fn MsiMessageBoxExA(
    owner: HWND,
    text: LPCSTR,
    caption: LPCSTR,
    style: u32,
    extra: u32,
    language: u16,
    flags: u32,
) -> u32 {
    if !accept_extensions(extra, flags) {
        return 0;
    }
    MessageBoxExA(owner, text, caption, style, language) as u32
}

pub unsafe extern "win64" fn MsiMessageBoxExW(
    owner: HWND,
    text: LPCWSTR,
    caption: LPCWSTR,
    style: u32,
    extra: u32,
    language: u16,
    flags: u32,
) -> u32 {
    if !accept_extensions(extra, flags) {
        return 0;
    }
    MessageBoxExW(owner, text, caption, style, language) as u32
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    const MB_HELP: u32 = 0x4000;
    const MB_DEFAULT_DESKTOP_ONLY: u32 = 0x20000;
    const ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION: u32 = 1459;

    #[test]
    fn installer_message_box_uses_user32_validation_without_showing_a_window() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let _: unsafe extern "win64" fn(HWND, LPCSTR, LPCSTR, u32, u16, u32) -> u32 =
            MsiMessageBoxA;
        let _: unsafe extern "win64" fn(HWND, LPCWSTR, LPCWSTR, u32, u16, u32) -> u32 =
            MsiMessageBoxW;
        let _: unsafe extern "win64" fn(HWND, LPCSTR, LPCSTR, u32, u32, u16, u32) -> u32 =
            MsiMessageBoxExA;
        let _: unsafe extern "win64" fn(HWND, LPCWSTR, LPCWSTR, u32, u32, u16, u32) -> u32 =
            MsiMessageBoxExW;
        for (slot, name, target) in [
            (198, "MsiMessageBoxA", MsiMessageBoxA as *const ()),
            (199, "MsiMessageBoxW", MsiMessageBoxW as *const ()),
            (279, "MsiMessageBoxExA", MsiMessageBoxExA as *const ()),
            (280, "MsiMessageBoxExW", MsiMessageBoxExW as *const ()),
        ] {
            assert_eq!(crate::lookup("msi.dll", name), Some(target));
            assert_eq!(crate::lookup_ordinal("msi.dll", slot), Some(target));
        }
        unsafe {
            assert_eq!(MsiMessageBoxA(null_mut(), null(), null(), 7, 0, 0), 0);
            assert_eq!(crate::teb::last_error(), ERROR_INVALID_FLAGS);
            assert_eq!(
                MsiMessageBoxW(
                    null_mut(),
                    null(),
                    null(),
                    MB_DEFAULT_DESKTOP_ONLY,
                    0x409,
                    0
                ),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_NOT_SUPPORTED);
            assert_eq!(
                MsiMessageBoxW(null_mut(), null(), null(), MB_HELP, 0x409, 0),
                0
            );
            assert_eq!(
                crate::teb::last_error(),
                ERROR_REQUIRES_INTERACTIVE_WINDOWSTATION
            );
            assert_eq!(MsiMessageBoxExA(null_mut(), null(), null(), 7, 1, 0, 0), 0);
            assert_eq!(crate::teb::last_error(), ERROR_NOT_SUPPORTED);
            assert_eq!(MsiMessageBoxExW(null_mut(), null(), null(), 7, 0, 0, 2), 0);
            assert_eq!(crate::teb::last_error(), ERROR_NOT_SUPPORTED);
        }
    }
}
