//! USER32 input and DPI entry points with fixed Wine 12 ordinals.

use super::*;

/// The private ABI in Wine dlls/user32/input.c uses six opaque arguments
/// and a UINT_PTR result. dlls/user32/tests/input.c test_DelegateInput
/// records the Windows null-call rejection, which Wine itself marks TODO.
/// No verified contract describes the data behind a non-null argument.
pub unsafe extern "win64" fn DelegateInput(
    a: LPVOID,
    b: LPVOID,
    c: LPVOID,
    d: LPVOID,
    e_arg: LPVOID,
    f: LPVOID,
) -> usize {
    if [a, b, c, d, e_arg, f].iter().all(|p| p.is_null()) {
        return 0;
    }
    log::warn!(
        "user32!DelegateInput({a:p}, {b:p}, {c:p}, {d:p}, {e_arg:p}, {f:p}): no guest delegated input endpoint"
    );
    set_error(e::CALL_NOT_IMPLEMENTED);
    0
}

/// There can be no active lease for the null pair. Never dereference
/// undocumented arguments or impersonate a supported input delegate.
pub unsafe extern "win64" fn UndelegateInput(a: LPVOID, b: LPVOID) {
    if !a.is_null() || !b.is_null() {
        log::warn!("user32!UndelegateInput({a:p}, {b:p}): no guest delegated input endpoint");
        set_error(e::CALL_NOT_IMPLEMENTED);
    }
}

// user32.spec #2704 (NONAME). Chromium ui/views/win/hwnd_message_handler.cc
// uses an LRESULT (WINAPI *)(HWND, BOOL) in pre-PMv2 top-level window setup.
// The private opt-in is separate from automatic PMv2 child notifications.
pub unsafe extern "win64" fn enable_child_window_dpi_message(hwnd: HWND, enabled: BOOL) -> LRESULT {
    let Some(window) = window::get(hwnd as usize) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return 0;
    };
    let id = window.hwnd;
    message::OwnerSignal::call(window.tid, INFINITE, move || {
        let Some(w) = window::get(id) else {
            return 0;
        };
        let initial = {
            let mut d = w.data();
            let rising = enabled != FALSE && !d.child_dpi_message;
            d.child_dpi_message = enabled != FALSE;
            // Chromium observes an initial WM_DPICHANGED while opting
            // in a per-monitor-aware top-level window during setup.
            (rising && w.dpi_context & 0xf == 2 && d.style & ws::CHILD == 0 && !d.message_only)
                .then_some(d.rect)
        };
        if let Some(mut rect) = initial {
            let dpi = window::GetDpiForWindow(id as HWND) as usize & 0xffff;
            message::send_message(
                id,
                wm::DPICHANGED,
                dpi | (dpi << 16),
                &mut rect as *mut _ as LPARAM,
            );
        }
        1
    })
    .unwrap_or_else(|| {
        set_error(e::INVALID_WINDOW_HANDLE);
        0
    })
}

// user32.spec #2705 (NONAME), win32u.NtUserIsChildWindowDpiMessageEnabled.
pub unsafe extern "win64" fn is_child_window_dpi_message_enabled(hwnd: HWND) -> BOOL {
    let Some(window) = window::get(hwnd as usize) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    let enabled = window.data().child_dpi_message;
    enabled as BOOL
}

// user32.spec #2703 (NONAME), NtUserIsNonClientDpiScalingEnabled.
// Companion to documented EnableNonClientDpiScaling (winuser.h).
pub(crate) unsafe extern "win64" fn is_non_client_dpi_scaling_enabled(hwnd: HWND) -> BOOL {
    let Some(window) = window::get(hwnd as usize) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    let enabled = window.data().nc_dpi_scaling;
    enabled as BOOL
}

// user32.spec #2706 (NONAME), NtUserIsWindowBroadcastingDpiToChildren.
// Matches user32/window/dpi_changes.rs broadcast condition (PMv2 or #2704 opt-in).
pub(crate) unsafe extern "win64" fn is_window_broadcasting_dpi_to_children(hwnd: HWND) -> BOOL {
    let Some(window) = window::get(hwnd as usize) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    let broadcasting = (window.dpi_context & 0x7fff_ffff) == 0x22 || window.data().child_dpi_message;
    broadcasting as BOOL
}

// user32.spec #2709 (NONAME), NtUserEnableWindowGDIScaledDpiMessage.
// Opt-in applies only to windows created under DPI_AWARENESS_CONTEXT_UNAWARE_GDISCALED.
pub(crate) unsafe extern "win64" fn enable_window_gdi_scaled_dpi_message(
    hwnd: HWND,
    enabled: BOOL,
) -> BOOL {
    let Some(window) = window::get(hwnd as usize) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    if window.dpi_context & 0x4000_0000 == 0 {
        set_error(err::ERROR_NOT_SUPPORTED);
        return FALSE;
    }
    window.data().gdi_scaled_dpi_message = enabled != FALSE;
    TRUE
}

// user32.spec #2710 (NONAME), NtUserIsWindowGDIScaledDpiMessageEnabled.
pub(crate) unsafe extern "win64" fn is_window_gdi_scaled_dpi_message_enabled(hwnd: HWND) -> BOOL {
    let Some(window) = window::get(hwnd as usize) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    let enabled = window.data().gdi_scaled_dpi_message;
    enabled as BOOL
}

// ReactOS win32ss/user/user32/windows/input.c CliImmSetHotKey /
// sdk/include/reactos/undocuser.h SETIMEHOTKEY_ACTION. Updates the live
// guest IME hotkey table (imm32::set_ime_hot_key) without host registry writes.
pub unsafe extern "win64" fn CliImmSetHotKey(
    id: u32,
    modifiers: u32,
    vk: u32,
    hkl: usize,
) -> BOOL {
    const SETIMEHOTKEY_DELETE: u32 = 1;
    const SETIMEHOTKEY_ADD: u32 = 2;
    const IME_HOTKEY_DSWITCH_FIRST: u32 = 0x100;
    const IME_HOTKEY_DSWITCH_LAST: u32 = 0x11f;
    if vk == 0 {
        return crate::misc::imm32::set_ime_hot_key(id, modifiers, 0, hkl, SETIMEHOTKEY_DELETE);
    }
    let direct_switch = (IME_HOTKEY_DSWITCH_FIRST..=IME_HOTKEY_DSWITCH_LAST).contains(&id);
    if (direct_switch && hkl == 0) || (!direct_switch && hkl != 0) {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    crate::misc::imm32::set_ime_hot_key(id, modifiers, vk, hkl, SETIMEHOTKEY_ADD)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn input_exports_keep_private_ordinals_out_of_name_lookup() {
        let dll = "user32.dll";
        for (slot, name) in [
            (2503, "DelegateInput"),
            (2504, "UndelegateInput"),
            (2665, "SetAdditionalForegroundBoostProcesses"),
            (2689, "RegisterPrecisionTouchpadWindow"),
        ] {
            let ptr = crate::lookup(dll, name).expect("missing named input export");
            assert_eq!(crate::lookup_ordinal(dll, slot), Some(ptr));
        }
        for (slot, name) in [
            (2546, "RegisterTouchPadCapable"),
            (2704, "EnableChildWindowDpiMessage"),
            (2705, "IsChildWindowDpiMessageEnabled"),
        ] {
            let ptr = crate::lookup_ordinal(dll, slot).expect("missing private input export");
            assert!(crate::lookup(dll, name).is_none());
            assert!(crate::lookup(dll, &format!("#{slot}")).is_none());
            assert_eq!(
                crate::lookup("win32u.dll", &format!("NtUser{name}")),
                Some(ptr)
            );
        }
    }

    #[test]
    fn null_input_delegation_rejected_without_touching_last_error() {
        unsafe {
            let p = null_mut();
            crate::teb::set_last_error(0x1234);
            assert_eq!(DelegateInput(p, p, p, p, p, p), 0);
            UndelegateInput(p, p);
            assert_eq!(crate::teb::last_error(), 0x1234);
            let mut guard = [0xacu8; 9];
            assert_eq!(
                DelegateInput(p, p, p, p, p, guard.as_mut_ptr().add(1).cast()),
                0
            );
            assert_eq!(crate::teb::last_error(), e::CALL_NOT_IMPLEMENTED);
            crate::teb::set_last_error(0);
            UndelegateInput(guard.as_mut_ptr().add(1).cast(), p);
            assert_eq!(crate::teb::last_error(), e::CALL_NOT_IMPLEMENTED);
            assert_eq!(guard, [0xac; 9]);
        }
    }

    #[test]
    fn child_dpi_opt_in_is_per_window_and_dies_with_it() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(is_child_window_dpi_message_enabled(null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            let class = [83, 84, 65, 84, 73, 67, 0];
            let make = || {
                window::CreateWindowExW(
                    0,
                    class.as_ptr(),
                    null(),
                    ws::POPUP,
                    0,
                    0,
                    100,
                    50,
                    window::HWND_MESSAGE as HWND,
                    0,
                    null_mut(),
                    null_mut(),
                )
            };
            let first = make();
            let second = make();
            assert!(!first.is_null() && !second.is_null());
            assert_eq!(is_child_window_dpi_message_enabled(first), FALSE);
            assert_eq!(enable_child_window_dpi_message(first, -1), 1);
            assert_eq!(is_child_window_dpi_message_enabled(first), TRUE);
            assert_eq!(is_child_window_dpi_message_enabled(second), FALSE);
            assert_eq!(enable_child_window_dpi_message(first, FALSE), 1);
            assert_eq!(is_child_window_dpi_message_enabled(first), FALSE);
            assert_eq!(enable_child_window_dpi_message(first, TRUE), 1);
            assert_eq!(window::DestroyWindow(first), TRUE);
            assert_eq!(is_child_window_dpi_message_enabled(first), FALSE);
            assert_eq!(enable_child_window_dpi_message(first, TRUE), 0);
            assert_eq!(window::DestroyWindow(second), TRUE);
        }
    }

    #[test]
    fn dpi_queries_and_cli_imm_hotkey_reflect_window_and_ime_state() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            assert_eq!(is_non_client_dpi_scaling_enabled(null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(is_window_broadcasting_dpi_to_children(null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(enable_window_gdi_scaled_dpi_message(null_mut(), TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
            assert_eq!(is_window_gdi_scaled_dpi_message_enabled(null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);

            let saved_dpi = crate::user32::misc::SetThreadDpiAwarenessContext(-3); // PMv1
            let class = [83u16, 84, 65, 84, 73, 67, 0];
            let pm1 = window::CreateWindowExW(
                0,
                class.as_ptr(),
                null(),
                ws::POPUP,
                0,
                0,
                80,
                40,
                window::HWND_MESSAGE as HWND,
                0,
                null_mut(),
                null_mut(),
            );
            crate::user32::misc::SetThreadDpiAwarenessContext(-4); // PMv2
            let pm2 = window::CreateWindowExW(
                0,
                class.as_ptr(),
                null(),
                ws::POPUP,
                0,
                0,
                80,
                40,
                window::HWND_MESSAGE as HWND,
                0,
                null_mut(),
                null_mut(),
            );
            crate::user32::misc::SetThreadDpiAwarenessContext(-5); // UNAWARE_GDISCALED
            let gdi_win = window::CreateWindowExW(
                0,
                class.as_ptr(),
                null(),
                ws::POPUP,
                0,
                0,
                80,
                40,
                window::HWND_MESSAGE as HWND,
                0,
                null_mut(),
                null_mut(),
            );
            crate::user32::misc::SetThreadDpiAwarenessContext(saved_dpi);
            assert!(!pm1.is_null() && !pm2.is_null() && !gdi_win.is_null());

            // Non-client DPI scaling: auto on PMv2 top-level, opt-in on PMv1 top-level,
            // rejected on WS_CHILD and off on GDI-scaled.
            assert_eq!(is_non_client_dpi_scaling_enabled(pm1), FALSE);
            assert_eq!(crate::user32::misc::EnableNonClientDpiScaling(pm1), TRUE);
            assert_eq!(is_non_client_dpi_scaling_enabled(pm1), TRUE);
            assert_eq!(is_non_client_dpi_scaling_enabled(pm2), TRUE);
            assert_eq!(is_non_client_dpi_scaling_enabled(gdi_win), FALSE);
            let pm2_child = window::CreateWindowExW(
                0,
                class.as_ptr(),
                null(),
                ws::CHILD,
                0,
                0,
                20,
                10,
                pm2,
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!pm2_child.is_null());
            assert_eq!(is_non_client_dpi_scaling_enabled(pm2_child), FALSE);
            assert_eq!(crate::user32::misc::EnableNonClientDpiScaling(pm2_child), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(window::DestroyWindow(pm2_child), TRUE);

            // Broadcasting to children: PMv2 or #2704 opt-in.
            assert_eq!(is_window_broadcasting_dpi_to_children(pm1), FALSE);
            assert_eq!(enable_child_window_dpi_message(pm1, TRUE), 1);
            assert_eq!(is_window_broadcasting_dpi_to_children(pm1), TRUE);
            assert_eq!(is_window_broadcasting_dpi_to_children(pm2), TRUE);
            assert_eq!(is_window_broadcasting_dpi_to_children(gdi_win), FALSE);

            // GDI-scaled DPI message opt-in (#2709/#2710).
            assert_eq!(enable_window_gdi_scaled_dpi_message(pm1, TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
            assert_eq!(is_window_gdi_scaled_dpi_message_enabled(gdi_win), FALSE);
            assert_eq!(enable_window_gdi_scaled_dpi_message(gdi_win, TRUE), TRUE);
            assert_eq!(is_window_gdi_scaled_dpi_message_enabled(gdi_win), TRUE);
            assert_eq!(enable_window_gdi_scaled_dpi_message(gdi_win, FALSE), TRUE);
            assert_eq!(is_window_gdi_scaled_dpi_message_enabled(gdi_win), FALSE);

            assert_eq!(window::DestroyWindow(pm1), TRUE);
            assert_eq!(window::DestroyWindow(pm2), TRUE);
            assert_eq!(window::DestroyWindow(gdi_win), TRUE);

            // CliImmSetHotKey validates direct-switch HKL rules and integrates with ImmGetHotKey.
            assert_eq!(CliImmSetHotKey(0x10a, 2, 0x45, 0), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(CliImmSetHotKey(0x31, 2, 0x45, 0x0409_0409), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(CliImmSetHotKey(0x10a, 2, 0x45, 0x0409_0409), TRUE);
            let mut mods = 0u32;
            let mut vk = 0u32;
            let mut hkl = 0usize;
            assert_eq!(crate::misc::imm32::ImmGetHotKey(0x10a, &mut mods, &mut vk, &mut hkl), TRUE);
            assert_eq!((mods, vk, hkl), (2, 0x45, 0x0409_0409));
            assert_eq!(CliImmSetHotKey(0x10a, 0, 0, 0), TRUE);
            assert_eq!(crate::misc::imm32::ImmGetHotKey(0x10a, &mut mods, &mut vk, &mut hkl), FALSE);
        }
    }
}
