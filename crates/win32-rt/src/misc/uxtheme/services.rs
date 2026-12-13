//! Private theme service entry points. The guest USER32 already provides
//! the original nonclient renderer, so the classic metrics slots can bind
//! its unthemed functions directly. The hook slots share USER32's actual
//! registration with RegisterUserApiHook and UnregisterUserApiHook.
//!
//! Based on Wine 12.0-rc2 dlls/uxtheme/system.c (Kevin Koltzau, 2003)
//! and dlls/user32/hook.c. SPDX-License-Identifier: LGPL-2.1-or-later

use crate::types::*;
use crate::user32::{misc, window};

pub(super) unsafe extern "win64" fn QueryThemeServices() -> u32 {
    // Wine observed the combined status 3 on XP. We model availability
    // of the built-in guest provider, separately from IsThemeActive().
    if misc::theme_hooks_active() {
        3
    } else {
        0
    }
}

fn redraw_nonclient() {
    let targets: Vec<_> = super::nonclient_options()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .keys()
        .copied()
        .collect();
    for hwnd in targets {
        window::invalidate_frame(hwnd);
    }
}

pub(super) unsafe extern "win64" fn ThemeHooksInstall() -> BOOL {
    let active = misc::theme_hooks_active();
    let result = misc::install_theme_hooks();
    if !active && result != FALSE {
        redraw_nonclient();
    }
    result
}

pub(super) unsafe extern "win64" fn ThemeHooksRemove() -> BOOL {
    let active = misc::theme_hooks_active();
    misc::UnregisterUserApiHook();
    if active {
        redraw_nonclient();
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::user32::RECT;

    #[test]
    fn private_classic_apis_bind_the_original_user_functions() {
        type Spi = unsafe extern "win64" fn(u32, u32, *mut u8, u32) -> BOOL;
        type Metric = unsafe extern "win64" fn(i32) -> i32;
        type Adjust = unsafe extern "win64" fn(*mut RECT, u32, BOOL, u32) -> BOOL;
        for (slot, name, pointer) in [
            (
                43,
                "ClassicGetSystemMetrics",
                misc::GetSystemMetrics as Metric as *const (),
            ),
            (
                44,
                "ClassicSystemParametersInfoA",
                misc::SystemParametersInfoA as Spi as *const (),
            ),
            (
                45,
                "ClassicSystemParametersInfoW",
                misc::SystemParametersInfoW as Spi as *const (),
            ),
            (
                46,
                "ClassicAdjustWindowRectEx",
                window::AdjustWindowRectEx as Adjust as *const (),
            ),
        ] {
            assert_eq!(crate::lookup_ordinal("uxtheme.dll", slot), Some(pointer));
            assert_eq!(crate::lookup("uxtheme.dll", name), None);
            assert_eq!(crate::lookup("uxtheme.dll", &format!("#{slot}")), None);
        }
    }

    #[test]
    fn changing_theme_hooks_affects_guest_nonclient_rendering() {
        let hwnd = window::create_virtual_dialog_hwnd(
            "ThemeServiceTest",
            "",
            0,
            crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
        ) as HWND;
        assert!(!hwnd.is_null());
        let opts = [5u32, 15];
        unsafe {
            assert_eq!(ThemeHooksInstall(), TRUE);
            assert_eq!(QueryThemeServices(), 3);
            assert_eq!(
                super::super::SetWindowThemeAttribute(hwnd, 1, opts.as_ptr().cast(), 8),
                S_OK
            );
            assert_eq!(super::super::nonclient_flags(hwnd), 5);
            assert_eq!(ThemeHooksRemove(), TRUE);
            assert_eq!(QueryThemeServices(), 0);
            assert_eq!(super::super::nonclient_flags(hwnd), 0);
            assert_eq!(ThemeHooksInstall(), TRUE);
            assert_eq!(super::super::nonclient_flags(hwnd), 5);
            misc::UnregisterUserApiHook();
            assert_eq!(QueryThemeServices(), 0);
            assert_eq!(ThemeHooksInstall(), TRUE);
            assert_ne!(window::DestroyWindow(hwnd), FALSE);
        }
    }
}
