//! Default USER32 message handling through real owner-thread dispatch.
use super::*;

#[test]
fn setredraw_validates_descendants_and_syncpaint_erases_without_consuming_updates() {
    static ERASED: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "win64" fn receive(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if m == wm::ERASEBKGND {
            if w != 0 {
                ERASED.fetch_add(1, Ordering::SeqCst);
            }
            return 1;
        }
        defproc::DefWindowProcW(h, m, w, l)
    }
    with_windows("DefaultRedraw", |cls, root| unsafe {
        let child = create(
            cls,
            root,
            ws::CHILD | ws::VISIBLE,
            0,
            RECT::new(1, 2, 61, 62),
        );
        SetWindowLongPtrW(
            child,
            GWLP_WNDPROC,
            register_typed_host_wndproc(receive) as isize,
        );
        assert_eq!(InvalidateRect(root, null(), TRUE), TRUE);
        assert_eq!(GetUpdateRect(child, null_mut(), FALSE), TRUE);
        send_message(root as usize, 0x000b, 0, 0);
        assert_eq!(IsWindowVisible(root), FALSE);
        assert_eq!(IsWindowVisible(child), FALSE);
        assert_eq!(GetWindowLongW(root, GWL_STYLE) as u32 & ws::VISIBLE, 0);
        assert_eq!(GetUpdateRect(root, null_mut(), FALSE), FALSE);
        assert_eq!(GetUpdateRect(child, null_mut(), FALSE), FALSE);
        InvalidateRect(child, null(), TRUE);
        send_message(root as usize, 0x000b, 1, 0);
        assert_eq!(IsWindowVisible(child), TRUE);
        assert_eq!(GetUpdateRect(child, null_mut(), FALSE), FALSE);
        ERASED.store(0, Ordering::SeqCst);
        InvalidateRect(child, null(), TRUE);
        send_message(root as usize, 0x0088, 0, 0);
        assert_eq!(ERASED.load(Ordering::SeqCst), 1);
        assert_eq!(GetUpdateRect(child, null_mut(), FALSE), TRUE);
        assert_eq!(UpdateWindow(child), TRUE);
        assert_eq!(ERASED.load(Ordering::SeqCst), 1);
        assert_eq!(GetUpdateRect(child, null_mut(), FALSE), FALSE);
    });
}

#[test]
fn parent_receives_wheel_activation_and_help_but_sizing_cursor_belongs_to_child() {
    static HELP: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "win64" fn receive(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        match m {
            wm::MOUSEWHEEL => w as LRESULT,
            wm::MOUSEHWHEEL => l,
            wm::MOUSEACTIVATE => 4,
            wm::SETCURSOR => 1,
            0x0053 => {
                HELP.store(l as usize, Ordering::SeqCst);
                0
            }
            _ => defproc::DefWindowProcW(h, m, w, l),
        }
    }
    with_windows("DefaultParentForward", |cls, root| unsafe {
        let child = create(
            cls,
            root,
            ws::CHILD | ws::VISIBLE,
            0,
            RECT::new(2, 3, 80, 60),
        );
        let h = child as usize;
        let caption = make_long(defproc::HTCAPTION as i32, wm::LBUTTONDOWN as i32);
        assert_eq!(
            send_message(h, wm::MOUSEACTIVATE, root as usize, caption),
            3
        );
        assert_eq!(send_message(h, wm::MOUSEACTIVATE, root as usize, 1), 1);
        SetWindowLongPtrW(
            root,
            GWLP_WNDPROC,
            register_typed_host_wndproc(receive) as isize,
        );
        assert_eq!(
            send_message(h, wm::MOUSEACTIVATE, root as usize, caption),
            4
        );
        assert_eq!(send_message(h, wm::MOUSEWHEEL, 99, 13), 99);
        assert_eq!(send_message(h, wm::MOUSEHWHEEL, 99, 13), 13);
        let info = [0u8; 40];
        HELP.store(0, Ordering::SeqCst);
        send_message(h, 0x0053, 0, info.as_ptr() as LPARAM);
        assert_eq!(HELP.load(Ordering::SeqCst), info.as_ptr() as usize);
        let saved = cursor::GetCursor();
        let size = cursor::LoadCursorW(null_mut(), 32644usize as LPCWSTR);
        assert_ne!(size, 0);
        send_message(h, wm::SETCURSOR, h, hit::HTLEFT);
        let resized = cursor::GetCursor();
        assert_eq!(send_message(h, wm::SETCURSOR, h, defproc::HTCLIENT), 1);
        let overridden = cursor::SetCursor(saved);
        assert_eq!((resized, overridden), (size, size));
        send_message(h, wm::NCACTIVATE, 1, -1);
        assert_eq!(send_message(h, 0x35, 0, 0), 1);
        send_message(h, wm::NCACTIVATE, 0, -1);
        assert_eq!(send_message(h, 0x35, 0, 0), 0);
        assert_eq!(send_message(h, 0x55, 0, 3), 2);
        SetWindowLongPtrA(child, GWLP_WNDPROC, WNDPROC_HANDLE_DEF_WINDOW_A as isize);
        assert_eq!(send_message(h, 0x55, 0, 3), 1);
    });
}

#[test]
fn minimized_icon_renders_to_the_outer_dc_and_queryopen_can_veto_restore() {
    use crate::misc::gdi32 as gdi;
    unsafe extern "win64" fn veto(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if m == 0x0013 {
            return 0;
        }
        defproc::DefWindowProcW(h, m, w, l)
    }
    with_windows("DefaultPaintIcon", |_, root| unsafe {
        let icon = cursor::LoadIconW(null_mut(), 32516usize as LPCWSTR);
        assert_ne!(icon, 0);
        let previous = SetClassLongPtrW(root, GCLP_HICON, icon);
        ShowWindow(root, SW_MINIMIZE);
        assert_eq!(IsIconic(root), TRUE);
        let dc = GetWindowDC(root);
        assert_ne!(dc, 0);
        let frame = local_rect(root);
        let mid = frame.width() / 2;
        let y = frame.height() / 2;
        for x in mid - 18..mid + 18 {
            assert_eq!(gdi::SetPixel(dc, x, y, 0x112233), 0x112233);
        }
        send_message(root as usize, 0x0026, 0, 0);
        let changed = (mid - 14..mid + 14)
            .map(|x| gdi::GetPixel(dc, x, y))
            .any(|v| v != 0x112233 && v != u32::MAX);
        assert_eq!(gdi::GetPixel(dc, mid - 18, y), 0x112233);
        assert_eq!(ReleaseDC(root, dc), 1);
        assert!(changed);
        assert_eq!(SetClassLongPtrW(root, GCLP_HICON, previous), icon);

        let old = SetWindowLongPtrW(
            root,
            GWLP_WNDPROC,
            register_typed_host_wndproc(veto) as isize,
        );
        ShowWindow(root, SW_RESTORE);
        assert_eq!(IsIconic(root), TRUE);
        SetWindowLongPtrW(root, GWLP_WNDPROC, old);
        ShowWindow(root, SW_RESTORE);
        assert_eq!(IsIconic(root), FALSE);
    });
}

#[test]
fn maximize_uses_owner_bounds_and_window_placement_remembers_a_minimized_maximum() {
    unsafe extern "win64" fn bounds(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if m == wm::GETMINMAXINFO {
            let p = l as *mut MINMAXINFO;
            let mut info = p.read_unaligned();
            info.max_position = POINT { x: 65, y: 75 };
            info.max_size = POINT { x: 370, y: 245 };
            p.write_unaligned(info);
            return 0;
        }
        defproc::DefWindowProcW(h, m, w, l)
    }
    with_windows("MaximumPlacement", |cls, root| unsafe {
        let h = create(
            cls,
            root,
            ws::POPUP | ws::VISIBLE,
            ws::EX_TOOLWINDOW,
            RECT::new(94, 85, 297, 201),
        );
        SetWindowLongPtrW(
            h,
            GWLP_WNDPROC,
            register_typed_host_wndproc(bounds) as isize,
        );
        let normal = local_rect(h);
        let max = RECT::new(65, 75, 435, 320);
        ShowWindow(h, SW_MAXIMIZE);
        assert_eq!(IsZoomed(h), TRUE);
        assert_eq!(local_rect(h), max);
        let mut storage = [0xabu8; 46];
        let wp = storage.as_mut_ptr().add(1).cast::<WINDOWPLACEMENT>();
        assert_eq!(GetWindowPlacement(h, wp), TRUE);
        let mut placement = wp.read_unaligned();
        assert_eq!(placement.max_pos, POINT { x: 65, y: 75 });
        assert_eq!(placement.normal, normal);
        placement.max_pos = POINT { x: 95, y: 115 };
        wp.write_unaligned(placement);
        assert_eq!(SetWindowPlacement(h, wp), TRUE);
        assert_eq!(local_rect(h), RECT::new(95, 115, 465, 360));
        ShowWindow(h, SW_MINIMIZE);
        assert_eq!(IsZoomed(h), FALSE);
        assert_eq!(IsIconic(h), TRUE);
        assert_eq!(GetWindowLongW(h, GWL_STYLE) as u32 & ws::MAXIMIZE, 0);
        assert_eq!(GetWindowPlacement(h, wp), TRUE);
        let placement = wp.read_unaligned();
        assert_eq!(placement.show_cmd, SW_SHOWMINIMIZED as u32);
        assert_eq!(placement.flags, 2);
        assert_eq!(placement.max_pos, placement::EMPTY_POSITION);
        assert_eq!(placement.normal, normal);
        ShowWindow(h, SW_RESTORE);
        assert_eq!(IsZoomed(h), TRUE);
        assert_eq!(IsIconic(h), FALSE);
        assert_eq!(local_rect(h), max);
        ShowWindow(h, SW_RESTORE);
        assert_eq!(local_rect(h), normal);
        assert_eq!(GetWindowPlacement(h, wp), TRUE);
        let mut placement = wp.read_unaligned();
        assert_eq!(placement.flags, 0);
        placement.show_cmd = SW_SHOWMINIMIZED as u32;
        placement.flags = 2;
        wp.write_unaligned(placement);
        assert_eq!(SetWindowPlacement(h, wp), TRUE);
        assert_eq!(IsIconic(h), TRUE);
        ShowWindow(h, SW_RESTORE);
        assert_eq!(IsZoomed(h), TRUE);
        assert_eq!(local_rect(h), max);
        assert_eq!([storage[0], storage[45]], [0xab, 0xab]);
    });
}
