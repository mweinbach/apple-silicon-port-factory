//! Window Z order and owner history checks against Wine 12.0-rc2
//! dlls/user32/tests/win.c test_GetLastActivePopup and test_GW_ENABLEDPOPUP.
use super::*;

#[test]
fn popup_visibility_differs_from_last_activation_across_owned_chains() {
    static DURING_ACTIVATION: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "win64" fn capture(h: HWND, m: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
        if m == wm::ACTIVATE && wp & 0xffff != 0 {
            let root = GetAncestor(h, 3);
            DURING_ACTIVATION.store(misc::GetLastActivePopup(root) as usize, Ordering::SeqCst);
        }
        defproc::DefWindowProcW(h, m, wp, lp)
    }
    with_windows("PopupHistory", |cls, root| unsafe {
        let rect = RECT::new(25, 30, 210, 150);
        set_error(0x1234);
        assert_eq!(GetWindow(root, GW_ENABLEDPOPUP), null_mut());
        assert_eq!(crate::teb::last_error(), 0x1234);
        assert_eq!(misc::GetLastActivePopup(root), root);
        let child = create(cls, root, ws::CHILD | ws::VISIBLE, 0, rect);
        assert_eq!(GetWindow(child, GW_ENABLEDPOPUP), null_mut());
        assert_eq!(misc::GetLastActivePopup(child), child);
        let first = create(cls, root, ws::POPUP | ws::VISIBLE, 0, rect);
        let second = create(cls, root, ws::POPUP, 0, rect);
        assert_eq!(GetWindow(root, GW_ENABLEDPOPUP), first);
        ShowWindow(second, SW_SHOWNOACTIVATE);
        assert_eq!(GetWindow(root, GW_ENABLEDPOPUP), second);
        EnableWindow(second, FALSE);
        assert_eq!(GetWindow(root, GW_ENABLEDPOPUP), first);
        EnableWindow(second, TRUE);
        assert_eq!(GetWindow(root, GW_ENABLEDPOPUP), second);
        let nested = create(cls, first, ws::POPUP, 0, rect);
        SetWindowLongPtrW(
            nested,
            GWLP_WNDPROC,
            register_typed_host_wndproc(capture) as isize,
        );
        ShowWindow(nested, SW_SHOWNOACTIVATE);
        DURING_ACTIVATION.store(0, Ordering::SeqCst);
        input::SetActiveWindow(nested);
        assert_eq!(DURING_ACTIVATION.load(Ordering::SeqCst), nested as usize);
        assert_eq!(misc::GetLastActivePopup(first), nested);
        assert_eq!(misc::GetLastActivePopup(root), nested);
        assert_eq!(GetWindow(first, GW_ENABLEDPOPUP), nested);
        // Win11 DWP_GetEnabledPopup follows the full owner chain in Z order.
        assert_eq!(GetWindow(root, GW_ENABLEDPOPUP), nested);
        input::SetActiveWindow(second);
        assert_eq!(misc::GetLastActivePopup(root), second);
        assert_eq!(misc::GetLastActivePopup(first), nested);
        assert_eq!(DestroyWindow(nested), TRUE);
        assert_eq!(misc::GetLastActivePopup(first), first);
        assert_eq!(misc::GetLastActivePopup(nested), nested);
        assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
        input::SetActiveWindow(root);
        assert_eq!(misc::GetLastActivePopup(root), root);
    });
}

#[test]
fn topmost_sibling_group_preserves_order_and_exstyle_through_raw_style_writes() {
    with_windows("TopmostSiblingGroups", |cls, root| unsafe {
        let rect = RECT::new(0, 0, 100, 30);
        let make = |parent, ex| create(cls, parent, ws::CHILD | ws::VISIBLE, ex, rect);
        let a = make(root, 0);
        let b = make(root, 0);
        let c = make(root, ws::EX_TOPMOST);
        let unrelated = make(a, ws::EX_TOPMOST);
        let place = |h, after| {
            assert_eq!(
                SetWindowPos(
                    h,
                    after as HWND,
                    0,
                    0,
                    0,
                    0,
                    SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE
                ),
                TRUE
            );
        };
        let pinned = |h| GetWindowLongW(h, GWL_EXSTYLE) as u32 & ws::EX_TOPMOST != 0;
        let order = || {
            children_of(root as usize)
                .into_iter()
                .map(|h| h as HWND)
                .collect::<Vec<_>>()
        };
        assert_eq!(order(), [c, a, b]);
        place(b, HWND_TOP);
        assert_eq!(order(), [c, b, a]);
        place(a, HWND_NOTOPMOST);
        assert_eq!(order(), [c, b, a]);
        place(a, HWND_TOPMOST);
        assert!(pinned(a));
        assert_eq!(order(), [a, c, b]);
        SetWindowLongW(a, GWL_EXSTYLE, 0);
        assert!(pinned(a));
        SetWindowLongW(b, GWL_EXSTYLE, ws::EX_TOPMOST as i32);
        assert!(!pinned(b));
        place(b, a as usize);
        assert!(pinned(b));
        assert_eq!(order(), [a, b, c]);
        place(a, HWND_NOTOPMOST);
        assert_eq!(order(), [b, c, a]);
        assert!(!pinned(a));
        place(b, HWND_BOTTOM);
        assert_eq!(order(), [c, a, b]);
        assert!(!pinned(b));
        assert_eq!(GetTopWindow(a), unrelated);
        assert!(pinned(unrelated));
    });
}

#[test]
fn long_access_cannot_truncate_or_replace_win64_pointer_slots() {
    with_windows("FullWidthLongPointers", |cls, root| unsafe {
        let child = create(cls, root, ws::CHILD, 0, RECT::new(2, 3, 30, 40));
        SetWindowLongPtrW(child, GWLP_HINSTANCE, 0x2345_6789_1234);
        for index in [GWLP_WNDPROC, GWLP_HINSTANCE, GWLP_HWNDPARENT] {
            let expected = GetWindowLongPtrW(child, index);
            assert_ne!(expected, 0);
            for get in [GetWindowLongW, GetWindowLongA] {
                set_error(0);
                assert_eq!(get(child, index), 0);
                assert_eq!(crate::teb::last_error(), e::INVALID_INDEX);
            }
            for set in [SetWindowLongW, SetWindowLongA] {
                set_error(0);
                assert_eq!(set(child, index, 42), 0);
                assert_eq!(crate::teb::last_error(), e::INVALID_INDEX);
            }
            assert_eq!(GetWindowLongPtrW(child, index), expected);
        }
        assert_eq!(SetWindowLongW(child, GWLP_USERDATA, 42), 0);
        assert_eq!(GetWindowLongA(child, GWLP_USERDATA), 42);
        assert_eq!(SetWindowLongA(child, 1, 0x1234_5678), 0);
        assert_eq!(GetWindowLongW(child, 1), 0x1234_5678);
    });
}

#[test]
fn disabling_cancels_capture_before_the_state_change_and_preserves_reentrancy() {
    static HISTORY: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "win64" fn observe(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        let step = match m {
            0x001f if IsWindowEnabled(h) == TRUE && input::GetCapture() == h => 1,
            wm::CAPTURECHANGED if IsWindowEnabled(h) == TRUE && input::GetCapture().is_null() => 2,
            wm::ENABLE if w == 0 && IsWindowEnabled(h) == FALSE => 3,
            wm::ENABLE if w == 1 && IsWindowEnabled(h) == TRUE => 4,
            _ => 0,
        };
        if step != 0 {
            let _ = HISTORY.fetch_update(Ordering::SeqCst, Ordering::SeqCst, |old| {
                Some(old.wrapping_mul(10).wrapping_add(step))
            });
        }
        defproc::DefWindowProcW(h, m, w, l)
    }
    unsafe extern "win64" fn destroy(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if m == 0x001f {
            DestroyWindow(h);
            return 0;
        }
        defproc::DefWindowProcW(h, m, w, l)
    }
    with_windows("CancelEnable", |cls, root| unsafe {
        let child = create(
            cls,
            root,
            ws::CHILD | ws::VISIBLE,
            0,
            RECT::new(2, 3, 80, 60),
        );
        SetWindowLongPtrW(
            child,
            GWLP_WNDPROC,
            register_typed_host_wndproc(observe) as isize,
        );
        input::SetCapture(child);
        HISTORY.store(0, Ordering::SeqCst);
        assert_eq!(EnableWindow(child, FALSE), FALSE);
        assert!(input::GetCapture().is_null());
        assert_eq!(EnableWindow(child, FALSE), TRUE);
        assert_eq!(EnableWindow(child, TRUE), TRUE);
        assert_eq!(EnableWindow(child, TRUE), FALSE);
        assert_eq!(HISTORY.load(Ordering::SeqCst), 1234);
        SetWindowLongPtrW(
            child,
            GWLP_WNDPROC,
            register_typed_host_wndproc(destroy) as isize,
        );
        assert_eq!(EnableWindow(child, FALSE), FALSE);
        assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
        assert_eq!(IsWindow(child), FALSE);
    });
}

#[test]
fn owner_changes_validate_live_handles_and_do_not_form_cycles() {
    with_windows("OwnerLoopCheck", |cls, root| unsafe {
        let rect = RECT::new(0, 0, 190, 80);
        let popup = create(cls, root, ws::POPUP, 0, rect);
        let nested = create(cls, popup, ws::POPUP, 0, rect);
        let ordinary = create(cls, root, ws::CAPTION, 0, rect);
        assert_eq!(GetParent(ordinary), null_mut());
        assert_eq!(GetWindow(ordinary, GW_OWNER), root);
        assert_eq!(GetAncestor(ordinary, 3), ordinary);
        assert_eq!(GetAncestor(nested, 3), root);
        assert_eq!(GetAncestor(nested, 2), nested);
        assert_eq!(GetAncestor(nested, 5), null_mut());
        assert_eq!(
            SetWindowLongPtrW(popup, GWLP_HWNDPARENT, nested as isize),
            0
        );
        assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
        assert_eq!(GetParent(popup), root);
        assert_eq!(SetWindowLongPtrW(popup, GWLP_HWNDPARENT, -123), 0);
        assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
        assert_eq!(GetParent(popup), root);
        assert_eq!(
            SetWindowLongPtrA(nested, GWLP_HWNDPARENT, root as isize),
            popup as isize
        );
        assert_eq!(GetParent(nested), root);
        assert_eq!(
            SetWindowLongPtrA(popup, GWLP_HWNDPARENT, nested as isize),
            root as isize
        );
        assert_eq!(GetAncestor(popup, 3), root);
    });
}
