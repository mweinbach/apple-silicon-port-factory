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
}
