//! Behavioral and export checks for the user32 window operations.

use super::*;
use std::ptr::{null, null_mut};

mod conversions;
mod defaults;
mod frame;
mod order;

unsafe fn create(cls: &[u16], parent: HWND, style: u32, exstyle: u32, r: RECT) -> HWND {
    let hwnd = CreateWindowExW(
        exstyle,
        cls.as_ptr(),
        null(),
        style,
        r.left,
        r.top,
        r.width(),
        r.height(),
        parent,
        0,
        null_mut(),
        null_mut(),
    );
    assert!(!hwnd.is_null());
    hwnd
}

fn with_windows(name: &'static str, f: impl FnOnce(&[u16], HWND) + Send + 'static) {
    let _guard = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    std::thread::spawn(move || unsafe {
        let cls = register(name);
        let root = create(
            &cls,
            null_mut(),
            ws::POPUP | ws::VISIBLE,
            0,
            RECT::new(50, 60, 690, 540),
        );
        f(&cls, root);
        assert_eq!(DestroyWindow(root), TRUE);
        assert_eq!(class::UnregisterClassW(cls.as_ptr(), null_mut()), TRUE);
    })
    .join()
    .unwrap();
}

fn local_rect(h: HWND) -> RECT {
    let w = get(h as usize).unwrap();
    let r = w.data().rect;
    r
}

#[test]
fn window_exports_have_expected_win64_signatures_and_addresses() {
    macro_rules! check {
        ($name:ident($($arg:ty),* $(,)?) -> $ret:ty) => {{
            let f: unsafe extern "win64" fn($($arg),*) -> $ret = $name;
            let export = crate::user32::EXPORTS.iter().find(|e| e.name == stringify!($name)).unwrap();
            assert_eq!(export.ptr.0, f as *const (), "{}", stringify!($name));
        }};
    }
    check!(BeginDeferWindowPos(i32) -> HANDLE);
    check!(DeferWindowPos(HANDLE, HWND, HWND, i32, i32, i32, i32, u32) -> HANDLE);
    check!(EndDeferWindowPos(HANDLE) -> BOOL);
    check!(ChildWindowFromPoint(HWND, POINT) -> HWND);
    check!(ChildWindowFromPointEx(HWND, POINT, u32) -> HWND);
    check!(RealChildWindowFromPoint(HWND, POINT) -> HWND);
    check!(WindowFromPhysicalPoint(POINT) -> HWND);
    check!(TrackMouseEvent(*mut u8) -> BOOL);
    check!(EndTask(HWND, BOOL, BOOL) -> BOOL);
    check!(AnimateWindow(HWND, u32, u32) -> BOOL);
    check!(DrawAnimatedRects(HWND, i32, *const RECT, *const RECT) -> BOOL);
    check!(LogicalToPhysicalPointForPerMonitorDPI(HWND, *mut POINT) -> BOOL);
    check!(PhysicalToLogicalPointForPerMonitorDPI(HWND, *mut POINT) -> BOOL);
    check!(GetInternalWindowPos(HWND, *mut RECT, *mut POINT) -> u32);
    check!(SetInternalWindowPos(HWND, u32, *const RECT, *const POINT) -> ());
    check!(GetTitleBarInfo(HWND, *mut TITLEBARINFO) -> BOOL);
    check!(IsWindowArranged(HWND) -> BOOL);
    check!(SetWindowCompositionAttribute(HWND, *const u8) -> BOOL);
    check!(OpenIcon(HWND) -> BOOL);
    check!(SwitchToThisWindow(HWND, BOOL) -> ());
    check!(AnyPopup() -> BOOL);
    check!(ShowOwnedPopups(HWND, BOOL) -> BOOL);
    check!(InternalGetWindowText(HWND, LPWSTR, i32) -> i32);
    check!(InternalGetWindowIcon(HWND, u32) -> usize);
    check!(ArrangeIconicWindows(HWND) -> u32);
    check!(TileChildWindows(HWND, u32) -> u16);
    check!(CascadeChildWindows(HWND, u32) -> u16);
    check!(TileWindows(HWND, u32, *const RECT, u32, *const HWND) -> u16);
    check!(CascadeWindows(HWND, u32, *const RECT, u32, *const HWND) -> u16);
    check!(GetWindowRgn(HWND, usize) -> i32);
    check!(GetWindowRgnBox(HWND, *mut RECT) -> i32);
    check!(GetUpdateRgn(HWND, usize, BOOL) -> i32);
    check!(InvalidateRgn(HWND, usize, BOOL) -> BOOL);
    check!(ValidateRgn(HWND, usize) -> BOOL);
    check!(ExcludeUpdateRgn(usize, HWND) -> i32);
    check!(SetWindowRgn(HWND, usize, BOOL) -> i32);
    check!(GetUpdateRect(HWND, *mut RECT, BOOL) -> BOOL);
    check!(InvalidateRect(HWND, *const RECT, BOOL) -> BOOL);
    check!(ValidateRect(HWND, *const RECT) -> BOOL);
    check!(RedrawWindow(HWND, *const RECT, usize, u32) -> BOOL);
    check!(UpdateWindow(HWND) -> BOOL);
    check!(BeginPaint(HWND, *mut PAINTSTRUCT) -> usize);
    check!(EndPaint(HWND, *const PAINTSTRUCT) -> BOOL);
    check!(LockWindowUpdate(HWND) -> BOOL);
    check!(PrintWindow(HWND, usize, u32) -> BOOL);
    check!(GetShellWindow() -> HWND);
    check!(SetShellWindow(HWND) -> BOOL);
    check!(SetShellWindowEx(HWND, HWND) -> BOOL);
    check!(GetProgmanWindow() -> HWND);
    check!(SetProgmanWindow(HWND) -> HWND);
    check!(GetTaskmanWindow() -> HWND);
    check!(SetTaskmanWindow(HWND) -> HWND);
    check!(RegisterShellHookWindow(HWND) -> BOOL);
    check!(DeregisterShellHookWindow(HWND) -> BOOL);
    check!(IsWindowRedirectedForPrint(HWND) -> BOOL);
    check!(PaintDesktop(usize) -> BOOL);
    check!(GetLayeredWindowAttributes(HWND, *mut u32, *mut u8, *mut u32) -> BOOL);
    check!(SetLayeredWindowAttributes(HWND, u32, u8, u32) -> BOOL);
    check!(
        UpdateLayeredWindow(
            HWND,
            usize,
            *const POINT,
            *const crate::misc::gdi32::SIZE,
            usize,
            *const POINT,
            u32,
            *const u32,
            u32,
        ) -> BOOL
    );
    check!(UpdateLayeredWindowIndirect(HWND, *const UPDATELAYEREDWINDOWINFO) -> BOOL);
    check!(ScrollDC(usize, i32, i32, *const RECT, *const RECT, usize, *mut RECT) -> BOOL);
    check!(ScrollWindow(HWND, i32, i32, *const RECT, *const RECT) -> BOOL);
    check!(ScrollWindowEx(HWND, i32, i32, *const RECT, *const RECT, usize, *mut RECT, u32) -> i32);
}

#[test]
fn deferred_positions_merge_once_retire_before_reentry_and_skip_destroyed_windows() {
    static BATCH: AtomicUsize = AtomicUsize::new(0);
    static EVENTS: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "win64" fn reenter(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if msg == wm::WINDOWPOSCHANGING {
            let batch = BATCH.swap(0, Ordering::SeqCst) as HANDLE;
            if !batch.is_null() {
                let stale = EndDeferWindowPos(batch) == FALSE && crate::teb::last_error() == 1405;
                let fresh = EndDeferWindowPos(BeginDeferWindowPos(0)) == TRUE;
                EVENTS.store(
                    usize::from(stale) | (usize::from(fresh) << 1),
                    Ordering::SeqCst,
                );
            }
        } else if msg == wm::WINDOWPOSCHANGED {
            EVENTS.fetch_add(4, Ordering::SeqCst);
        }
        defproc::DefWindowProcW(hwnd, msg, w, l)
    }
    with_windows("WindowDeferredPositionTests", |cls, root| unsafe {
        assert!(BeginDeferWindowPos(-1).is_null());
        assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
        assert_eq!(EndDeferWindowPos(null_mut()), FALSE);
        assert_eq!(crate::teb::last_error(), 1405);
        let r = RECT::new(5, 7, 105, 107);
        let a = create(cls, root, ws::CHILD, 0, r);
        let b = create(cls, root, ws::CHILD, 0, r);
        let c = create(cls, root, ws::CHILD, 0, r);
        let batch = BeginDeferWindowPos(1);
        assert!(!batch.is_null());
        assert_eq!(IsWindow(batch), FALSE);
        assert!(DeferWindowPos(batch, GetDesktopWindow(), null_mut(), 0, 0, 0, 0, 0).is_null());
        assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
        SetWindowLongPtrW(
            a,
            GWLP_WNDPROC,
            register_typed_host_wndproc(reenter) as isize,
        );
        let flags = SWP_NOACTIVATE | SWP_NOZORDER;
        assert_eq!(
            DeferWindowPos(batch, a, null_mut(), -15, 22, 1, 1, flags | SWP_NOSIZE),
            batch
        );
        assert_eq!(
            DeferWindowPos(batch, b, null_mut(), 19, 21, 20, 30, flags),
            batch
        );
        assert_eq!(
            DeferWindowPos(batch, c, null_mut(), 31, 33, 42, 49, flags),
            batch
        );
        assert_eq!(
            DeferWindowPos(
                batch,
                a,
                null_mut(),
                1,
                1,
                53,
                62,
                flags | SWP_NOMOVE | SWP_SHOWWINDOW
            ),
            batch
        );
        assert_eq!(local_rect(a), r);
        assert_eq!(IsWindowVisible(a), FALSE);
        assert_eq!(DestroyWindow(b), TRUE);
        BATCH.store(batch as usize, Ordering::SeqCst);
        assert_eq!(EndDeferWindowPos(batch), TRUE);
        assert_eq!(EVENTS.load(Ordering::SeqCst), 7);
        assert_eq!(local_rect(a), RECT::new(-15, 22, 38, 84));
        assert_eq!(local_rect(c), RECT::new(31, 33, 73, 82));
        assert_eq!(IsWindowVisible(a), TRUE);
        assert_eq!(EndDeferWindowPos(batch), FALSE);
        assert!(DeferWindowPos(batch, a, null_mut(), 0, 0, 0, 0, 0).is_null());
        assert_eq!(crate::teb::last_error(), 1405);
    });
}

#[test]
fn child_hit_tests_use_sibling_order_visibility_and_parent_clip() {
    unsafe extern "win64" fn transparent(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if msg == wm::NCHITTEST {
            return -1;
        }
        defproc::DefWindowProcW(hwnd, msg, w, l)
    }
    with_windows("WindowChildHitTests", |cls, root| unsafe {
        let r = RECT::new(10, 20, 230, 150);
        let pt = POINT { x: 50, y: 60 };
        let a = create(cls, root, ws::CHILD | ws::DISABLED | ws::VISIBLE, 0x20, r);
        let b = create(cls, root, ws::CHILD | ws::VISIBLE, 0, r);
        let grandchild = create(cls, b, ws::CHILD | ws::VISIBLE, 0, RECT::new(3, 5, 70, 90));
        assert_eq!(ChildWindowFromPoint(root, pt), a);
        assert_eq!(ChildWindowFromPointEx(root, pt, 2), b);
        assert_eq!(ChildWindowFromPointEx(root, pt, 4), b);
        assert_eq!(RealChildWindowFromPoint(root, pt), b);
        assert_eq!(
            ChildWindowFromPoint(root, POINT { x: r.right, y: 60 }),
            root
        );
        assert!(ChildWindowFromPoint(root, POINT { x: 640, y: 10 }).is_null());
        assert!(ChildWindowFromPoint(null_mut(), pt).is_null());
        assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
        let mut screen = pt;
        assert_eq!(ClientToScreen(root, &mut screen), TRUE);
        assert_eq!(WindowFromPhysicalPoint(screen), grandchild);
        SetWindowLongPtrW(
            grandchild,
            GWLP_WNDPROC,
            register_typed_host_wndproc(transparent) as isize,
        );
        assert_eq!(WindowFromPoint(screen), b);
        ShowWindow(a, SW_HIDE);
        assert_eq!(ChildWindowFromPoint(root, pt), a);
        assert_eq!(ChildWindowFromPointEx(root, pt, 1), b);
        let flags = SWP_NOACTIVATE | SWP_NOMOVE | SWP_NOSIZE;
        assert_eq!(
            SetWindowPos(a, HWND_BOTTOM as HWND, 0, 0, 0, 0, flags),
            TRUE
        );
        assert_eq!(ChildWindowFromPoint(root, pt), b);
        assert_eq!(SetWindowPos(a, null_mut(), 0, 0, 0, 0, flags), TRUE);
        assert_eq!(ChildWindowFromPoint(root, pt), a);
        assert_eq!(SetWindowPos(b, a, 0, 0, 0, 0, flags), TRUE);
        assert_eq!(GetWindow(a, GW_HWNDNEXT), b);
    });
}

#[test]
fn stored_text_does_not_call_the_subclass_and_unaligned_buffers_preserve_guards() {
    unsafe extern "win64" fn override_text(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if msg == wm::GETTEXT {
            return 91;
        }
        defproc::DefWindowProcW(hwnd, msg, w, l)
    }
    with_windows("WindowInternalTextTests", |_, root| unsafe {
        let mut name = [0x55u8; 12];
        let src = name.as_mut_ptr().add(1).cast::<u16>();
        for (i, unit) in [0x41, 0xd83d, 0xde00, 0x42, 0].into_iter().enumerate() {
            src.add(i).write_unaligned(unit);
        }
        let mut dst = [0xceu8; 14];
        let text = dst.as_mut_ptr().add(1).cast::<u16>();
        assert_eq!(SetWindowTextW(root, src), TRUE);
        assert_eq!(GetWindowTextW(root, text, 5), 4);
        assert_eq!(&dst[1..11], &name[1..11]);
        SetWindowLongPtrW(
            root,
            GWLP_WNDPROC,
            register_typed_host_wndproc(override_text) as isize,
        );
        assert_eq!(GetWindowTextW(root, text, 5), 91);
        dst.fill(0xce);
        assert_eq!(InternalGetWindowText(root, text, 3), 2);
        assert_eq!(&dst[..8], &[0xce, 65, 0, 0x3d, 0xd8, 0, 0, 0xce]);
        assert_eq!(InternalGetWindowText(root, text, 0), 0);
        assert_eq!(text.read_unaligned(), 65);
        assert_eq!(InternalGetWindowText(null_mut(), text, 5), 0);
        assert_eq!(text.read_unaligned(), 65);
        assert_eq!(InternalGetWindowText(root, null_mut(), 5), 0);
        assert_eq!(crate::teb::last_error(), e::NOACCESS);
        assert_eq!(InternalGetWindowText(GetDesktopWindow(), text, 1), 0);
        assert_eq!(text.read_unaligned(), 0);
    });
}

#[test]
fn internal_positions_minimize_and_restore_without_losing_normal_rectangle() {
    with_windows("WindowInternalPositionTests", |cls, root| unsafe {
        let a = create(
            cls,
            root,
            ws::CHILD | ws::VISIBLE,
            0,
            RECT::new(1, 2, 101, 102),
        );
        let b = create(
            cls,
            root,
            ws::CHILD | ws::VISIBLE,
            0,
            RECT::new(5, 9, 105, 109),
        );
        let mut buf = [0xa5u8; 28];
        let r = buf.as_mut_ptr().add(1).cast::<RECT>();
        let p = buf.as_mut_ptr().add(19).cast::<POINT>();
        let normal = RECT::new(21, 31, 231, 181);
        let icon = POINT { x: 66, y: 75 };
        r.write_unaligned(normal);
        p.write_unaligned(icon);
        assert_eq!(OpenIcon(a), FALSE);
        SetInternalWindowPos(a, SW_SHOWMINIMIZED as u32, r, p);
        assert_eq!(IsIconic(a), TRUE);
        r.write_unaligned(RECT::default());
        p.write_unaligned(POINT::default());
        assert_eq!(GetInternalWindowPos(a, r, p), SW_SHOWMINIMIZED as u32);
        assert_eq!(r.read_unaligned(), normal);
        assert_eq!(p.read_unaligned(), icon);
        assert_eq!([buf[0], buf[17], buf[18], buf[27]], [0xa5; 4]);
        assert_eq!(OpenIcon(a), TRUE);
        assert_eq!(local_rect(a), normal);
        assert_eq!(
            GetInternalWindowPos(a, null_mut(), null_mut()),
            SW_SHOWNORMAL as u32
        );
        assert_eq!(ArrangeIconicWindows(root), 0);
        ShowWindow(a, SW_MINIMIZE);
        ShowWindow(b, SW_MINIMIZE);
        assert_eq!(ArrangeIconicWindows(root), 2);
        assert_eq!(local_rect(a), RECT::new(0, 456, 160, 480));
        assert_eq!(local_rect(b), RECT::new(160, 456, 320, 480));
        SwitchToThisWindow(a, TRUE);
        assert_eq!(IsIconic(a), FALSE);
        assert_eq!(local_rect(a), normal);
        SetInternalWindowPos(a, SW_SHOW as u32, null(), null());
        assert_eq!(local_rect(a), normal);
        assert_eq!(GetInternalWindowPos(null_mut(), r, p), 0);
        assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
    });
}

#[test]
fn popup_reopen_only_affects_previously_visible_owned_windows() {
    with_windows("WindowPopupTests", |cls, root| unsafe {
        let before = AnyPopup();
        let rect = RECT::new(140, 150, 250, 290);
        let visible = create(cls, root, ws::POPUP | ws::VISIBLE, 0, rect);
        let hidden = create(cls, root, ws::POPUP, 0, rect);
        assert_eq!(AnyPopup(), TRUE);
        assert_eq!(ShowOwnedPopups(root, FALSE), TRUE);
        assert_eq!(IsWindowVisible(visible), FALSE);
        assert_eq!(AnyPopup(), before);
        assert_eq!(ShowOwnedPopups(root, TRUE), TRUE);
        assert_eq!(IsWindowVisible(visible), TRUE);
        assert_eq!(IsWindowVisible(hidden), FALSE);
        assert_eq!(ShowOwnedPopups(null_mut(), TRUE), FALSE);
        assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
    });
}

#[test]
fn icons_are_copied_and_derived_icons_are_released_with_the_window() {
    with_windows("WindowIconTests", |cls, root| unsafe {
        let a = create(cls, root, ws::CHILD, 0, RECT::new(0, 0, 120, 90));
        let and_mask = [0u8; 24 * 4];
        let color = [0xffu8; 24 * 24 * 4];
        let big = cursor::CreateIcon(null_mut(), 24, 24, 1, 32, and_mask.as_ptr(), color.as_ptr());
        assert_ne!(big, 0);
        assert_eq!(send_message(a as usize, wm::SETICON, 1, big as isize), 0);
        assert_eq!(send_message(a as usize, wm::GETICON, 1, 0) as usize, big);
        assert_eq!(send_message(a as usize, wm::GETICON, 0, 0), 0);
        let small = send_message(a as usize, wm::GETICON, 2, 0) as usize;
        assert_eq!(cursor::icon_dimensions(small), Some((16, 16)));
        let copy = InternalGetWindowIcon(a, 0);
        assert_ne!(copy, small);
        assert_eq!(cursor::icon_dimensions(copy), Some((16, 16)));
        assert_eq!(cursor::DestroyIcon(copy), TRUE);
        assert_eq!(cursor::icon_dimensions(small), Some((16, 16)));
        assert_eq!(InternalGetWindowIcon(a, 3), 0);
        assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
        assert_eq!(DestroyWindow(a), TRUE);
        assert_eq!(cursor::icon_dimensions(small), None);
        assert_eq!(cursor::icon_dimensions(big), Some((24, 24)));
        assert_eq!(cursor::DestroyIcon(big), TRUE);
    });
}

#[test]
fn title_info_dpi_and_scrollbar_geometry_round_trip() {
    with_windows("WindowFrameTests", |cls, root| unsafe {
        let style = ws::CHILD | ws::CAPTION | ws::SYSMENU | ws::MINIMIZEBOX;
        let rect = RECT::new(10, 10, 300, 200);
        let h = create(cls, root, style, 0, rect);
        let mut data = [0xacu8; 46];
        let out = data.as_mut_ptr().add(1).cast::<TITLEBARINFO>();
        assert_eq!(GetTitleBarInfo(h, out), FALSE);
        assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
        assert_eq!(data, [0xac; 46]);
        out.cast::<u32>().write_unaligned(44);
        assert_eq!(GetTitleBarInfo(h, out), TRUE);
        let result = out.read_unaligned();
        assert_eq!(result.state, [0x10_0000, 0x8000, 0, 1, 0x8000, 0]);
        assert_eq!(result.rect.height(), misc::GetSystemMetrics(4));
        assert_eq!([data[0], data[45]], [0xac; 2]);
        assert_eq!(GetTitleBarInfo(h, null_mut()), FALSE);
        assert_eq!(crate::teb::last_error(), e::NOACCESS);
        let p = data.as_mut_ptr().add(1).cast::<POINT>();
        let inside = POINT { x: 100, y: 100 };
        p.write_unaligned(inside);
        assert_eq!(LogicalToPhysicalPointForPerMonitorDPI(h, p), TRUE);
        assert_eq!(PhysicalToLogicalPointForPerMonitorDPI(h, p), TRUE);
        assert_eq!(p.read_unaligned(), inside);
        let outside = POINT { x: -1, y: -1 };
        p.write_unaligned(outside);
        assert_eq!(LogicalToPhysicalPointForPerMonitorDPI(h, p), FALSE);
        assert_eq!(p.read_unaligned(), outside);
        let bars = ws::CHILD | ws::VSCROLL | ws::HSCROLL;
        for ex in [0, 0x4000, 0x40_0000, 0x40_4000] {
            let client = client_from_window_for_scale(&rect, bars, ex, 1.0);
            assert_eq!(client.width(), rect.width() - 17);
            assert_eq!(client.height(), rect.height() - 17);
            assert_eq!(
                client.left,
                if matches!(ex, 0x4000 | 0x40_0000) {
                    27
                } else {
                    10
                }
            );
            assert_eq!(window_from_client_for_scale(&client, bars, ex, 1.0), rect);
            let mut adjusted = rect;
            assert_eq!(AdjustWindowRectEx(&mut adjusted, bars, FALSE, ex), TRUE);
            assert_eq!(adjusted, rect);
        }
    });
}

#[test]
fn tile_and_cascade_use_only_eligible_direct_children_and_unaligned_lists() {
    with_windows("WindowLayoutTests", |cls, root| unsafe {
        let r = RECT::new(10, 20, 300, 200);
        let style = ws::CHILD | ws::CAPTION | ws::THICKFRAME;
        assert_eq!(TileChildWindows(root, 0), 0);
        let a = create(cls, root, style | ws::VISIBLE, 0, r);
        let b = create(cls, root, style | ws::VISIBLE, 0, r);
        let c = create(cls, root, style | ws::VISIBLE | ws::DISABLED, 0, r);
        let hidden = create(cls, root, style, 0, r);
        assert_eq!(TileChildWindows(root, 2), 2);
        assert_eq!(local_rect(a), RECT::new(0, 0, 320, 480));
        assert_eq!(local_rect(b), RECT::new(320, 0, 640, 480));
        assert_eq!(local_rect(c), r);
        assert_eq!(local_rect(hidden), r);
        let mut buf = [0u8; 49];
        let list = buf.as_mut_ptr().add(1).cast::<HWND>();
        let area = buf.as_mut_ptr().add(33).cast::<RECT>();
        area.write_unaligned(RECT::new(20, 30, 520, 330));
        for (i, h) in [c, a, root, hidden].into_iter().enumerate() {
            list.add(i).write_unaligned(h);
        }
        assert_eq!(TileWindows(root, 1, area, 4, list), 2);
        assert_eq!(local_rect(c), RECT::new(20, 30, 520, 180));
        assert_eq!(local_rect(a), RECT::new(20, 180, 520, 330));
        assert_eq!(CascadeWindows(root, 0, area, 4, list), 2);
        assert_eq!(local_rect(a), RECT::new(20, 30, 410, 277));
        assert_eq!(CascadeChildWindows(root, 2), 2);
        assert_eq!(local_rect(b), RECT::new(0, 0, 480, 360));
    });
}

#[test]
fn window_shape_ownership_hit_testing_and_unaligned_extents() {
    use crate::misc::gdi32 as gdi;
    with_windows("WindowShapeTests", |cls, root| unsafe {
        let child = create(
            cls,
            root,
            ws::VISIBLE | ws::CHILD,
            0,
            RECT::new(10, 10, 130, 90),
        );
        let mut inside = POINT { x: 20, y: 20 };
        let mut hole = POINT { x: 61, y: 20 };
        assert_eq!(ClientToScreen(child, &mut inside), TRUE);
        assert_eq!(ClientToScreen(child, &mut hole), TRUE);
        assert_eq!(WindowFromPoint(hole), child);
        let source = gdi::CreateRectRgn(5, 10, 100, 50);
        let cut = gdi::CreateRectRgn(55, 10, 65, 50);
        assert_eq!(gdi::CombineRgn(source, source, cut, 4), 3);
        assert_eq!(GetWindowRgn(child, cut), 0);
        assert_eq!(SetWindowRgn(null_mut(), source, FALSE), 0);
        assert_eq!(gdi::PtInRegion(source, 10, 20), TRUE);
        assert_eq!(SetWindowRgn(child, source, TRUE), 1);
        assert_eq!(gdi::DeleteObject(source), FALSE);
        assert_eq!(GetWindowRgn(child, cut), 3);
        assert_eq!(gdi::PtInRegion(cut, 20, 20), TRUE);
        assert_eq!(gdi::PtInRegion(cut, 61, 20), FALSE);
        assert_eq!(WindowFromPoint(inside), child);
        assert_eq!(WindowFromPoint(hole), root);
        let mut buf = [0xa5u8; 18];
        let out = buf.as_mut_ptr().add(1).cast::<RECT>();
        assert_eq!(GetWindowRgnBox(child, out), 3);
        assert_eq!(out.read_unaligned(), RECT::new(5, 10, 100, 50));
        assert_eq!([buf[0], buf[17]], [0xa5; 2]);
        set_error(0xabcd);
        assert_eq!(GetWindowRgnBox(child, null_mut()), 0);
        assert_eq!(crate::teb::last_error(), 0xabcd);
        assert_eq!(GetUpdateRgn(child, cut, FALSE), 3);
        assert_eq!(gdi::PtInRegion(cut, 60, 19), FALSE);
        assert_eq!(SetWindowRgn(child, source, FALSE), 0);
        assert_eq!(GetWindowRgn(child, cut), 3);
        assert_eq!(
            SetWindowRgn(child, gdi::CreateRectRgn(0, 0, 0, 0), FALSE),
            1
        );
        assert_eq!(GetWindowRgn(child, cut), 1);
        assert_eq!(WindowFromPoint(inside), root);
        assert_eq!(SetWindowRgn(child, 0, TRUE), 1);
        assert_eq!(GetWindowRgn(child, cut), 0);
        assert_eq!(WindowFromPoint(hole), child);
        assert_eq!(gdi::DeleteObject(cut), TRUE);
    });
}

#[test]
fn paint_regions_validate_subsets_and_restore_nested_dc_clips() {
    use crate::misc::gdi32 as gdi;
    with_windows("WindowPaintRegionTests", |_, root| unsafe {
        let a = gdi::CreateRectRgn(-5, 8, 32, 27);
        let out = gdi::CreateRectRgn(0, 0, 0, 0);
        assert_eq!(ValidateRect(root, null()), TRUE);
        assert_eq!(GetUpdateRgn(root, out, FALSE), 1);
        assert_eq!(InvalidateRgn(root, a, FALSE), TRUE);
        assert_eq!(
            InvalidateRect(root, &RECT::new(60, 60, 115, 93), FALSE),
            TRUE
        );
        assert_eq!(GetUpdateRgn(root, out, FALSE), 3);
        assert_eq!(gdi::PtInRegion(out, -1, 15), FALSE);
        assert_eq!(gdi::PtInRegion(out, 0, 15), TRUE);
        assert_eq!(gdi::PtInRegion(out, 50, 50), FALSE);
        assert_eq!(gdi::PtInRegion(out, 65, 65), TRUE);
        let mut rc = RECT::default();
        assert_eq!(GetUpdateRect(root, &mut rc, FALSE), TRUE);
        assert_eq!(rc, RECT::new(0, 8, 115, 93));
        let hdc = GetDC(root);
        assert!(ExcludeUpdateRgn(hdc, root) > 0);
        assert_eq!(gdi::PtVisible(hdc, 5, 15), FALSE);
        assert_eq!(gdi::PtVisible(hdc, 50, 50), TRUE);
        assert!(gdi::SelectClipRgn(hdc, 0) > 0);
        assert_eq!(ValidateRgn(root, a), TRUE);
        assert_eq!(GetUpdateRgn(root, out, FALSE), 2);
        assert_eq!(ValidateRect(root, &RECT::new(60, 60, 71, 93)), TRUE);
        assert_eq!(GetUpdateRect(root, &mut rc, FALSE), TRUE);
        assert_eq!(rc, RECT::new(71, 60, 115, 93));
        let mut buf = [0xa5u8; 74];
        let ps = buf.as_mut_ptr().add(1).cast::<PAINTSTRUCT>();
        assert_eq!(BeginPaint(root, ps), hdc);
        let paint = ps.read_unaligned();
        assert_eq!(paint.hdc, hdc);
        assert_eq!(paint.erase, FALSE);
        assert_eq!(paint.rc_paint, rc);
        assert_eq!([buf[0], buf[73]], [0xa5; 2]);
        assert_eq!(GetUpdateRect(root, null_mut(), FALSE), FALSE);
        assert_eq!(gdi::GetClipRgn(hdc, out), 0);
        assert_eq!(gdi::PtVisible(hdc, 90, 70), TRUE);
        assert_eq!(gdi::PtVisible(hdc, 70, 70), FALSE);
        assert_eq!(InvalidateRgn(root, a, FALSE), TRUE);
        let mut nested: PAINTSTRUCT = std::mem::zeroed();
        assert_eq!(BeginPaint(root, &mut nested), hdc);
        assert_eq!(gdi::PtVisible(hdc, 5, 12), TRUE);
        assert_eq!(gdi::PtVisible(hdc, 90, 70), FALSE);
        assert_eq!(EndPaint(root, &nested), TRUE);
        assert_eq!(gdi::PtVisible(hdc, 5, 12), FALSE);
        assert_eq!(gdi::PtVisible(hdc, 90, 70), TRUE);
        assert_eq!(EndPaint(root, ps), TRUE);
        assert_eq!(gdi::PtVisible(hdc, 5, 12), TRUE);
        assert_eq!(EndPaint(root, ps), FALSE);
        assert_eq!(gdi::DeleteObject(a), TRUE);
        assert_eq!(gdi::DeleteObject(out), TRUE);
        assert_eq!(ValidateRgn(null_mut(), 0), FALSE);
        assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
        assert_eq!(InvalidateRgn(root, a, TRUE), FALSE);
        assert_eq!(GetUpdateRgn(root, out, FALSE), 0);
        assert_eq!(ExcludeUpdateRgn(0, root), 0);
    });
}

#[test]
fn erasing_and_painting_preserve_fresh_invalidations() {
    static ERASES: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "win64" fn reenter(h: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if msg == wm::ERASEBKGND {
            ERASES.fetch_add(1, Ordering::SeqCst);
            InvalidateRect(h, &RECT::new(60, 60, 100, 100), FALSE);
            return 0;
        }
        defproc::DefWindowProcW(h, msg, w, l)
    }
    with_windows("WindowPaintReentryTests", |_, root| unsafe {
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        let mut r = RECT::default();
        SetWindowLongPtrW(
            root,
            GWLP_WNDPROC,
            register_typed_host_wndproc(reenter) as isize,
        );
        ValidateRect(root, null());
        ERASES.store(0, Ordering::SeqCst);
        let small = RECT::new(7, 8, 20, 30);
        assert_eq!(InvalidateRect(root, &small, TRUE), TRUE);
        assert_ne!(BeginPaint(root, &mut ps), 0);
        assert_eq!(ps.erase, TRUE);
        assert_eq!(ps.rc_paint, small);
        assert_eq!(ERASES.load(Ordering::SeqCst), 1);
        assert_eq!(EndPaint(root, &ps), TRUE);
        assert_eq!(GetUpdateRect(root, &mut r, FALSE), TRUE);
        assert_eq!(r, RECT::new(60, 60, 100, 100));
        assert_eq!(UpdateWindow(root), TRUE);
        assert_eq!(GetUpdateRect(root, &mut r, FALSE), FALSE);
        assert_eq!(r, RECT::default());
        assert_eq!(InvalidateRect(root, &small, TRUE), TRUE);
        assert_eq!(GetUpdateRect(root, &mut r, TRUE), TRUE);
        assert_eq!(ERASES.load(Ordering::SeqCst), 2);
        assert_ne!(BeginPaint(root, &mut ps), 0);
        assert_eq!(ps.erase, TRUE);
        assert_eq!(ERASES.load(Ordering::SeqCst), 2);
        assert_eq!(EndPaint(root, &ps), TRUE);
    });
}

#[test]
fn ansi_default_text_counts_bytes_and_does_not_split_utf8() {
    with_windows("WindowAnsiDefaultTests", |_, root| unsafe {
        let text = "aéΩ\0".as_bytes();
        assert_eq!(
            defproc::DefWindowProcA(root, wm::SETTEXT, 0, text.as_ptr() as LPARAM),
            1
        );
        assert_eq!(defproc::DefWindowProcA(root, wm::GETTEXTLENGTH, 0, 0), 5);
        assert_eq!(defproc::DefWindowProcW(root, wm::GETTEXTLENGTH, 0, 0), 3);
        let mut guard = [0xa5u8; 8];
        let out = guard.as_mut_ptr().add(1);
        assert_eq!(
            defproc::DefWindowProcA(root, wm::GETTEXT, 3, out as LPARAM),
            1
        );
        assert_eq!(&guard[..4], &[0xa5, b'a', 0, 0xa5]);
        assert_eq!(
            defproc::DefWindowProcA(root, wm::GETTEXT, 6, out as LPARAM),
            5
        );
        assert_eq!(&guard[1..7], text);
        assert_eq!(guard[7], 0xa5);
        assert_eq!(GetWindowTextA(root, out, 4), 3);
        assert_eq!(&guard[1..5], "aé\0".as_bytes());
    });
}

#[test]
fn layout_inherits_from_parent_but_not_owner() {
    struct Restore(u32);
    impl Drop for Restore {
        fn drop(&mut self) {
            unsafe {
                misc::SetProcessDefaultLayout(self.0);
            }
        }
    }
    with_windows("WindowLayoutInheritanceTests", |cls, _| unsafe {
        let _restore = Restore(misc::process_layout());
        assert_ne!(misc::SetProcessDefaultLayout(1), FALSE);
        let r = RECT::new(10, 10, 110, 110);
        let parent = create(cls, null_mut(), ws::POPUP, 0, r);
        let owned = create(cls, parent, ws::POPUP, 0, r);
        let child = create(cls, parent, ws::CHILD, 0, r);
        let no_inherit = create(cls, parent, ws::CHILD, EX_NOINHERITLAYOUT, r);
        let grandchild = create(cls, no_inherit, ws::CHILD, 0, r);
        let rtl = |h| GetWindowLongW(h, GWL_EXSTYLE) as u32 & EX_LAYOUTRTL != 0;
        assert!(rtl(parent));
        assert!(!rtl(owned));
        assert!(rtl(child));
        assert!(rtl(no_inherit));
        assert!(!rtl(grandchild));
        assert_eq!(DestroyWindow(parent), TRUE);
    });
}

unsafe fn with_memory_dc(width: i32, height: i32, f: impl FnOnce(usize)) {
    use crate::misc::gdi32 as gdi;
    let hdc = gdi::CreateCompatibleDC(0);
    let bitmap = gdi::CreateCompatibleBitmap(hdc, width, height);
    let old = gdi::SelectObject(hdc, bitmap);
    assert_ne!(old, 0);
    f(hdc);
    assert_eq!(gdi::SelectObject(hdc, old), bitmap);
    assert_eq!(gdi::DeleteObject(bitmap), TRUE);
    assert_eq!(gdi::DeleteDC(hdc), TRUE);
}

#[test]
fn window_drawing_lock_suppresses_existing_and_new_descendant_dc_pixels() {
    use crate::misc::gdi32 as gdi;
    with_windows("WindowDrawingLockTests", |cls, root| unsafe {
        struct Unlock;
        impl Drop for Unlock {
            fn drop(&mut self) {
                unsafe {
                    LockWindowUpdate(null_mut());
                }
            }
        }
        let child = create(
            cls,
            root,
            ws::CHILD | ws::VISIBLE,
            0,
            RECT::new(0, 0, 80, 50),
        );
        let before = GetDC(child);
        assert_eq!(gdi::SetPixel(before, 4, 3, 0x447722), 0x447722);
        assert_eq!(ValidateRect(root, null()), TRUE);
        assert_eq!(LockWindowUpdate(root), TRUE);
        let release = Unlock;
        assert_eq!(LockWindowUpdate(child), FALSE);
        let new = create(
            cls,
            root,
            ws::CHILD | ws::VISIBLE,
            0,
            RECT::new(0, 0, 50, 40),
        );
        let after = GetDC(new);
        assert_eq!(gdi::SetPixel(before, 4, 3, 0x112233), u32::MAX);
        assert_eq!(gdi::SetPixel(after, 1, 1, 0x556677), u32::MAX);
        let mut clip = gdi::GdiRect::default();
        assert_eq!(gdi::GetClipBox(before, &mut clip), 1);
        let lock_dc = GetDCEx(child, 0, 0x0400);
        assert_ne!(lock_dc, 0);
        assert_eq!(gdi::SetPixel(lock_dc, 6, 3, 0x7a0129), 0x7a0129);
        assert_eq!(gdi::SetPixel(after, 1, 1, 0x112233), u32::MAX);
        assert_eq!(ReleaseDC(child, lock_dc), 1);
        assert_eq!(gdi::SetPixel(before, 6, 3, 0x102030), u32::MAX);
        drop(release);
        assert_eq!(gdi::GetPixel(before, 6, 3), 0x7a0129);
        assert_eq!(gdi::GetPixel(before, 4, 3), 0x447722);
        assert_eq!(gdi::SetPixel(after, 1, 1, 0x556677), 0x556677);
        assert_eq!(GetUpdateRect(root, null_mut(), FALSE), TRUE);
        assert_eq!(LockWindowUpdate(child), TRUE);
        assert_eq!(DestroyWindow(child), TRUE);
        assert_eq!(gdi::GetObjectType(before), 0);
        assert_eq!(LockWindowUpdate(root), TRUE);
        assert_eq!(LockWindowUpdate(null_mut()), TRUE);
        assert_eq!(LockWindowUpdate(child), FALSE);
        assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
    });
}

#[test]
fn printing_redraws_copies_window_pixels_and_restores_child_viewports() {
    use crate::misc::gdi32 as gdi;
    static PRINTED: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "win64" fn draw(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        let color = if IsChild(GetParent(h), h) != FALSE {
            0x543210
        } else {
            0x123456
        };
        match m {
            wm::PAINT => {
                let mut ps: PAINTSTRUCT = std::mem::zeroed();
                let dc = BeginPaint(h, &mut ps);
                if dc != 0 {
                    gdi::SetPixel(dc, 3, 4, color);
                    EndPaint(h, &ps);
                }
                0
            }
            0x0318 => {
                // WM_PRINTCLIENT
                PRINTED.fetch_add(1, Ordering::SeqCst);
                gdi::SetPixel(w, 2, 1, color);
                0
            }
            _ => defproc::DefWindowProcW(h, m, w, l),
        }
    }
    with_windows("WindowPrintTests", |cls, root| unsafe {
        let child = create(
            cls,
            root,
            ws::CHILD | ws::VISIBLE,
            0,
            RECT::new(20, 30, 60, 80),
        );
        let handle = register_typed_host_wndproc(draw) as isize;
        SetWindowLongPtrW(child, GWLP_WNDPROC, handle);
        SetWindowLongPtrW(root, GWLP_WNDPROC, handle);
        PRINTED.store(0, Ordering::SeqCst);
        with_memory_dc(96, 96, |dc| {
            assert_eq!(PrintWindow(root, dc, 1), TRUE);
            assert_eq!(gdi::GetPixel(dc, 3, 4), 0x123456);
            assert_eq!(gdi::GetPixel(dc, 23, 34), 0x543210);
            assert_eq!(PRINTED.load(Ordering::SeqCst), 0);
            assert_eq!(defproc::DefWindowProcW(root, 0x0317, dc, 4 | 16), 1);
            assert_eq!(PRINTED.load(Ordering::SeqCst), 2);
            assert_eq!(gdi::GetPixel(dc, 2, 1), 0x123456);
            assert_eq!(gdi::GetPixel(dc, 22, 31), 0x543210);
            let mut origin = gdi::POINT::default();
            assert_eq!(gdi::GetViewportOrgEx(dc, &mut origin), TRUE);
            assert_eq!(origin, gdi::POINT::default());
            assert_eq!(PrintWindow(root, dc, 4), FALSE);
            assert_eq!(PrintWindow(null_mut(), dc, 0), FALSE);
            ShowWindow(root, SW_HIDE);
            assert_eq!(PrintWindow(root, dc, 0), TRUE);
            assert_eq!(gdi::GetPixel(dc, 3, 4), 0);
            assert_eq!(gdi::GetPixel(dc, 23, 34), 0);
        });
    });
}

#[test]
fn scroll_dc_copies_overlapping_pixels_reports_device_holes_and_preserves_clip() {
    use crate::misc::gdi32 as gdi;
    let _g = SERIAL.lock().unwrap_or_else(|e| e.into_inner());
    unsafe {
        with_memory_dc(12, 8, |dc| {
            for x in 0..12 {
                assert_eq!(
                    gdi::SetPixel(dc, x, 3, 0x1100 + x as u32),
                    0x1100 + x as u32
                );
            }
            let h = gdi::CreateRectRgn(0, 0, 0, 0);
            let app = gdi::CreateRectRgn(1, 0, 11, 8);
            assert_eq!(gdi::SelectClipRgn(dc, app), 2);
            let mut guard = [0xa5u8; 36];
            let scroll = guard.as_mut_ptr().add(1).cast::<RECT>();
            let out = guard.as_mut_ptr().add(19).cast::<RECT>();
            scroll.write_unaligned(RECT::new(2, 1, 10, 6));
            assert_eq!(
                ScrollDC(dc, 2, 0, scroll, &RECT::new(0, 2, 9, 5), h, out),
                TRUE
            );
            assert_eq!(out.read_unaligned(), RECT::new(2, 2, 4, 5));
            assert_eq!(gdi::PtInRegion(h, 2, 4), TRUE);
            assert_eq!(gdi::PtInRegion(h, 5, 4), FALSE);
            assert_eq!(gdi::GetPixel(dc, 4, 3), 0x1102);
            assert_eq!(gdi::GetPixel(dc, 6, 3), 0x1104);
            assert_eq!(gdi::GetPixel(dc, 8, 3), 0x1106);
            assert_eq!(gdi::GetPixel(dc, 9, 3), 0x1109);
            assert_eq!(gdi::GetClipRgn(dc, h), 1);
            assert_eq!(gdi::EqualRgn(h, app), TRUE);
            assert_eq!([guard[0], guard[17], guard[18], guard[35]], [0xa5; 4]);
            assert_eq!(ScrollDC(dc, 1, -2, null(), null(), h, out), TRUE);
            assert_eq!(out.read_unaligned(), RECT::new(1, 0, 11, 8));
            assert_eq!(gdi::PtInRegion(h, 1, 1), TRUE);
            assert_eq!(gdi::PtInRegion(h, 10, 7), TRUE);
            assert_eq!(gdi::PtInRegion(h, 3, 4), FALSE);
            assert_eq!(ScrollDC(dc, 0, 0, null(), null(), h, out), TRUE);
            assert_eq!(out.read_unaligned(), RECT::default());
            assert_eq!(gdi::DeleteObject(h), TRUE);
            assert_eq!(gdi::DeleteObject(app), TRUE);
            assert_eq!(ScrollDC(dc, 4, 2, scroll, null(), h, out), FALSE);
            assert_eq!(ScrollDC(0, 1, 1, null(), null(), 0, null_mut()), FALSE);
        });
    }
}

#[test]
fn scroll_window_tracks_old_and_translated_dirty_regions_children_and_caret() {
    use crate::misc::gdi32 as gdi;
    with_windows("WindowScrollTests", |cls, root| unsafe {
        let h = create(
            cls,
            root,
            ws::VISIBLE | ws::CHILD,
            0,
            RECT::new(5, 6, 105, 106),
        );
        let child = create(
            cls,
            h,
            ws::VISIBLE | ws::CHILD,
            0,
            RECT::new(12, 12, 22, 22),
        );
        let other = create(
            cls,
            h,
            ws::VISIBLE | ws::CHILD,
            0,
            RECT::new(70, 70, 95, 95),
        );
        let rgn = gdi::CreateRectRgn(0, 0, 0, 0);
        let mut out = RECT::default();
        assert_eq!(ValidateRect(h, null()), TRUE);
        assert_eq!(controls::CreateCaret(h, 0, 1, 8), TRUE);
        assert_eq!(controls::SetCaretPos(10, 13), TRUE);
        let dc = GetDC(h);
        assert_eq!(gdi::SetPixel(dc, 3, 5, 0x99cc22), 0x99cc22);
        let scroll = RECT::new(0, 0, 35, 35);
        assert_eq!(
            ScrollWindowEx(h, 8, 0, &scroll, null(), rgn, &mut out, 3),
            1
        );
        assert_eq!(out, RECT::new(0, 0, 8, 35));
        assert_eq!(gdi::GetPixel(dc, 11, 5), 0x99cc22);
        assert_eq!(local_rect(child), RECT::new(20, 12, 30, 22));
        assert_eq!(local_rect(other), RECT::new(70, 70, 95, 95));
        assert_eq!(GetUpdateRect(h, &mut out, FALSE), TRUE);
        assert_eq!(out, RECT::new(0, 0, 8, 35));
        let mut pos = POINT::default();
        assert_eq!(controls::GetCaretPos(&mut pos), TRUE);
        assert_eq!(pos, POINT { x: 18, y: 13 });
        assert_eq!(controls::DestroyCaret(), TRUE);
        ValidateRect(h, null());
        let old = RECT::new(40, 40, 50, 50);
        assert_eq!(InvalidateRect(h, &old, TRUE), TRUE);
        assert_eq!(ScrollWindowEx(h, -20, 0, &old, null(), rgn, &mut out, 3), 2);
        assert_eq!(out, RECT::new(20, 40, 50, 50));
        assert_eq!(gdi::PtInRegion(rgn, 21, 46), TRUE);
        assert_eq!(gdi::PtInRegion(rgn, 31, 46), FALSE);
        assert_eq!(gdi::PtInRegion(rgn, 41, 46), TRUE);
        assert_eq!(ValidateRgn(h, 0), TRUE);
        assert_eq!(ScrollWindow(h, 1, 2, null(), null()), TRUE);
        assert_eq!(local_rect(other), RECT::new(71, 72, 96, 97));
        assert_eq!(gdi::DeleteObject(rgn), TRUE);
        assert_eq!(
            ScrollWindowEx(null_mut(), 0, 0, null(), null(), 0, null_mut(), 0),
            0
        );
    });
}

#[test]
fn virtual_desktop_registration_is_exclusive_and_follows_window_lifetime() {
    use crate::misc::gdi32 as gdi;
    with_windows("WindowDesktopTests", |cls, root| unsafe {
        let r = RECT::new(0, 0, 75, 55);
        let shell = create(cls, null_mut(), ws::POPUP, 0, r);
        let list = create(cls, shell, ws::CHILD, 0, r);
        assert!(GetShellWindow().is_null());
        assert!(GetProgmanWindow().is_null());
        assert!(GetTaskmanWindow().is_null());
        assert_eq!(SetShellWindowEx(shell, 0xdead as HWND), FALSE);
        assert!(GetShellWindow().is_null());
        assert_eq!(SetShellWindowEx(shell, list), TRUE);
        assert_eq!(GetShellWindow(), shell);
        assert!(GetWindow(shell, GW_HWNDNEXT).is_null());
        assert_eq!(SetShellWindow(root), FALSE);
        assert_eq!(GetShellWindow(), shell);
        assert_eq!(SetProgmanWindow(shell), shell);
        assert!(SetProgmanWindow(root).is_null());
        assert_eq!(crate::teb::last_error(), 5);
        assert_eq!(GetProgmanWindow(), shell);
        assert_eq!(SetTaskmanWindow(root), root);
        assert_eq!(GetTaskmanWindow(), root);
        assert!(SetTaskmanWindow(null_mut()).is_null());
        assert_eq!(SetTaskmanWindow(list), list);
        assert_eq!(GetTaskmanWindow(), list);
        assert!(GetShellChangeNotifyWindow().is_null());
        assert_eq!(SetShellChangeNotifyWindow(root), TRUE);
        assert_eq!(GetShellChangeNotifyWindow(), root);
        assert_eq!(SetShellChangeNotifyWindow(0xdead as HWND), FALSE);
        assert_eq!(GetShellChangeNotifyWindow(), root);
        assert_eq!(crate::misc::win32u::NtUserCallOneParam(list as usize, 83), 1);
        assert_eq!(GetShellChangeNotifyWindow(), list);
        assert_eq!(GetShellWindow(), shell);
        assert_eq!(DestroyWindow(shell), TRUE);
        assert!(GetShellChangeNotifyWindow().is_null());
        assert!(GetShellWindow().is_null());
        assert!(GetProgmanWindow().is_null());
        assert!(GetTaskmanWindow().is_null());
        assert!(SetProgmanWindow(shell).is_null());
        assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
        assert_eq!(SetShellWindow(root), TRUE);
        assert_eq!(GetShellWindow(), root);
        assert_eq!(PaintDesktop(0), FALSE);
        with_memory_dc(16, 14, |dc| {
            let background = misc::GetSysColor(1);
            let initial = background ^ 0x00ff_ffff;
            assert_eq!(gdi::SetPixel(dc, 9, 8, initial), initial);
            assert_eq!(PaintDesktop(dc), TRUE);
            assert_eq!(gdi::GetPixel(dc, 9, 8), background);
        });
    });
}

#[test]
fn mirrored_ancestry_maps_rectangles_and_reports_physical_window_info() {
    with_windows("WindowRtlGeometryTests", |cls, _| unsafe {
        let parent = create(
            cls,
            null_mut(),
            ws::POPUP | ws::VISIBLE,
            EX_LAYOUTRTL,
            RECT::new(60, 90, 360, 290),
        );
        let child = create(
            cls,
            parent,
            ws::CHILD | ws::VISIBLE,
            0,
            RECT::new(20, 10, 140, 90),
        );
        let grandchild = create(
            cls,
            child,
            ws::CHILD | ws::VISIBLE,
            0,
            RECT::new(5, 12, 45, 40),
        );
        let mut pt = POINT { x: 10, y: 11 };
        assert_eq!(ClientToScreen(parent, &mut pt), TRUE);
        let outer = window_rect_screen(parent as usize).unwrap();
        assert_eq!(
            pt,
            POINT {
                x: outer.right - 10,
                y: outer.top + 11
            }
        );
        assert_eq!(ScreenToClient(parent, &mut pt), TRUE);
        assert_eq!(pt, POINT { x: 10, y: 11 });
        let mut guard = [0xa5u8; 18];
        let r = guard.as_mut_ptr().add(1).cast::<RECT>();
        r.write_unaligned(RECT::new(20, 10, 140, 90));
        MapWindowPoints(parent, null_mut(), r.cast(), 2);
        let child_screen = window_rect_screen(child as usize).unwrap();
        assert_eq!(r.read_unaligned(), child_screen);
        assert_eq!(
            child_screen,
            RECT::new(
                outer.right - 140,
                outer.top + 10,
                outer.right - 20,
                outer.top + 90
            )
        );
        MapWindowPoints(null_mut(), parent, r.cast(), 2);
        assert_eq!(r.read_unaligned(), RECT::new(20, 10, 140, 90));
        assert_eq!([guard[0], guard[17]], [0xa5; 2]);
        let mut info = std::mem::zeroed::<WINDOWINFO>();
        info.cb_size = 0xabab_abab;
        assert_eq!(GetWindowInfo(grandchild, &mut info), TRUE);
        assert_eq!(info.cb_size, 0xabab_abab);
        assert_eq!(info.rc_client, info.rc_window);
        assert_eq!(
            info.rc_window,
            RECT::new(
                child_screen.right - 45,
                child_screen.top + 12,
                child_screen.right - 5,
                child_screen.top + 40
            )
        );
        assert_eq!(
            info.atom_window_type,
            get(grandchild as usize).unwrap().class.atom
        );
        assert_eq!(
            WindowFromPoint(POINT {
                x: info.rc_window.left + 1,
                y: info.rc_window.top + 1
            }),
            grandchild
        );
        assert_eq!(
            SetWindowLongPtrW(child, GWLP_HWNDPARENT, grandchild as isize),
            0
        );
        assert_eq!(GetParent(child), parent);
        assert_eq!(DestroyWindow(parent), TRUE);
    });
}

#[test]
fn layered_attributes_require_layered_style_preserve_alpha_and_reset_on_style_change() {
    with_windows("WindowLayerAttributesTests", |cls, root| unsafe {
        let h = create(
            cls,
            root,
            ws::CHILD | ws::VISIBLE,
            0,
            RECT::new(10, 10, 30, 30),
        );
        let mut bytes = [0xa5u8; 16];
        let key = bytes.as_mut_ptr().add(1).cast::<u32>();
        let alpha = bytes.as_mut_ptr().add(6);
        let flags = bytes.as_mut_ptr().add(9).cast::<u32>();
        assert_eq!(GetLayeredWindowAttributes(h, key, alpha, flags), FALSE);
        assert_eq!(SetLayeredWindowAttributes(h, 0, 0, 2), FALSE);
        assert_eq!(bytes, [0xa5u8; 16]);
        let ex = GetWindowLongW(h, GWL_EXSTYLE);
        SetWindowLongW(h, GWL_EXSTYLE, ex | layered::EX_LAYERED as i32);
        assert_eq!(GetLayeredWindowAttributes(h, key, alpha, flags), FALSE);
        assert_eq!(SetLayeredWindowAttributes(h, 0x123456, 75, 3), TRUE);
        assert_eq!(GetLayeredWindowAttributes(h, key, alpha, flags), TRUE);
        assert_eq!(key.read_unaligned(), 0x123456);
        assert_eq!(alpha.read(), 75);
        assert_eq!(flags.read_unaligned(), 3);
        assert_eq!(
            [bytes[0], bytes[5], bytes[7], bytes[8], bytes[13]],
            [0xa5; 5]
        );
        assert_eq!(SetLayeredWindowAttributes(h, 0xabcdef, 0, 1), TRUE);
        assert_eq!(GetLayeredWindowAttributes(h, key, alpha, flags), TRUE);
        assert_eq!(key.read_unaligned(), 0xabcdef);
        assert_eq!(alpha.read(), 75);
        assert_eq!(flags.read_unaligned(), 1);
        assert_eq!(
            UpdateLayeredWindow(h, 0, null(), null(), 0, null(), 0, null(), 4),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
        SetWindowLongW(h, GWL_EXSTYLE, ex);
        SetWindowLongW(h, GWL_EXSTYLE, ex | layered::EX_LAYERED as i32);
        assert_eq!(
            GetLayeredWindowAttributes(h, null_mut(), null_mut(), null_mut()),
            FALSE
        );
        assert_eq!(SetLayeredWindowAttributes(h, 1, 85, 0), TRUE);
        assert_eq!(GetLayeredWindowAttributes(h, key, alpha, flags), TRUE);
        assert_eq!(alpha.read(), 0);
        assert_eq!(flags.read_unaligned(), 0);
        assert_eq!(SetLayeredWindowAttributes(h, 0, 0, 2), TRUE);
        let mut pt = POINT { x: 2, y: 3 };
        assert_eq!(ClientToScreen(h, &mut pt), TRUE);
        assert_eq!(WindowFromPoint(pt), root);
        assert_eq!(SetLayeredWindowAttributes(h, 0, 255, 2), TRUE);
        assert_eq!(WindowFromPoint(pt), h);
    });
}

#[test]
fn layered_upload_preserves_premultiplied_pixels_dirty_bounds_and_source_lifetime() {
    use crate::misc::gdi32 as gdi;
    with_windows("WindowLayerPixelsTests", |cls, root| unsafe {
        let h = create(
            cls,
            root,
            ws::CHILD | ws::VISIBLE,
            layered::EX_LAYERED,
            RECT::new(0, 0, 12, 12),
        );
        let mut bytes = [0xa5u8; 128];
        let pos = bytes.as_mut_ptr().add(1).cast::<POINT>();
        let size = bytes.as_mut_ptr().add(11).cast::<gdi::SIZE>();
        let blend = bytes.as_mut_ptr().add(21).cast::<u32>();
        let dirty = bytes.as_mut_ptr().add(27).cast::<RECT>();
        let info = bytes.as_mut_ptr().add(45).cast::<UPDATELAYEREDWINDOWINFO>();
        pos.write_unaligned(POINT { x: 15, y: 20 });
        size.write_unaligned(gdi::SIZE { cx: 3, cy: 1 });
        blend.write_unaligned(0x01ff_0000);
        dirty.write_unaligned(RECT::new(2, 0, 3, 1));
        with_memory_dc(3, 1, |dc| {
            let pixels = [0, 0, 0, 0, 128, 0, 0, 128, 0, 255, 0, 255];
            assert!(gdi::blit_rgba_top_down_to_dc_bitmap(dc, 3, 1, &pixels));
            assert_eq!(
                UpdateLayeredWindow(h, 0, pos, size, dc, null(), 0, blend, 2 | 8),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(
                UpdateLayeredWindow(h, 0, pos, size, dc, null(), 0, blend, 2),
                TRUE
            );
            assert_eq!(local_rect(h), RECT::new(15, 20, 18, 21));
            assert_eq!(
                GetLayeredWindowAttributes(h, null_mut(), null_mut(), null_mut()),
                FALSE
            );
            let mut transparent = POINT { x: 0, y: 0 };
            let mut opaque = POINT { x: 2, y: 0 };
            assert_eq!(ClientToScreen(h, &mut transparent), TRUE);
            assert_eq!(ClientToScreen(h, &mut opaque), TRUE);
            assert_eq!(WindowFromPoint(transparent), root);
            assert_eq!(WindowFromPoint(opaque), h);
            let changed = [10, 0, 0, 255, 20, 0, 0, 255, 255, 0, 255, 255];
            assert!(gdi::blit_rgba_top_down_to_dc_bitmap(dc, 3, 1, &changed));
            info.write_unaligned(UPDATELAYEREDWINDOWINFO {
                size: 80,
                hdc_dst: 0,
                dst: pos,
                dimensions: size,
                hdc_src: dc,
                src: null(),
                color_key: 0xff00ff,
                blend,
                flags: 1 | 2 | 8,
                dirty,
            });
            size.write_unaligned(gdi::SIZE { cx: 4, cy: 1 });
            assert_eq!(UpdateLayeredWindowIndirect(h, info), FALSE);
            assert_eq!(crate::teb::last_error(), 1462);
            assert_eq!(local_rect(h), RECT::new(15, 20, 18, 21));
            size.write_unaligned(gdi::SIZE { cx: 3, cy: 1 });
            assert_eq!(UpdateLayeredWindowIndirect(h, info), TRUE);
            assert_eq!(WindowFromPoint(opaque), root);
            std::ptr::addr_of_mut!((*info).size).write_unaligned(79);
            assert_eq!(UpdateLayeredWindowIndirect(h, info), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            assert_eq!(UpdateLayeredWindowIndirect(h, null()), FALSE);
            assert_eq!([bytes[0], bytes[9], bytes[44], bytes[125]], [0xa5; 4]);
        });
        // Upload owns its pixels. The selected source bitmap and DC have
        // been released, and the dirty update touched only the third pixel.
        with_memory_dc(3, 1, |dc| {
            for x in 0..3 {
                gdi::SetPixel(dc, x, 0, 0xff0000);
            }
            assert_eq!(PrintWindow(h, dc, 1), TRUE);
            assert_eq!(gdi::GetPixel(dc, 0, 0), 0xff0000);
            assert_eq!(gdi::GetPixel(dc, 1, 0), 0x7f0080);
            assert_eq!(gdi::GetPixel(dc, 2, 0), 0xff0000);
        });
    });
}

#[test]
fn internal_paint_is_consumed_once_but_dirty_regions_survive_removal() {
    with_windows("WindowInternalPaintTests", |_, root| unsafe {
        let filter = message::Filter {
            hwnd: root as usize,
            min: wm::PAINT,
            max: wm::PAINT,
            kinds: message::QS_PAINT,
        };
        let next = |remove| message::retrieve(filter, remove, false).map(|m| m.hwnd);
        assert_eq!(ValidateRect(root, null()), TRUE);
        assert_eq!(next(false), None);
        assert_eq!(RedrawWindow(root, null(), 0, 0x0042), TRUE); // INTERNALPAINT | NOCHILDREN
        assert_eq!(GetUpdateRect(root, null_mut(), FALSE), FALSE);
        assert_eq!(next(false), Some(root as usize));
        assert_eq!(next(false), Some(root as usize));
        assert_eq!(next(true), Some(root as usize));
        assert_eq!(next(true), None);
        assert_eq!(InvalidateRect(root, &RECT::new(2, 3, 11, 25), FALSE), TRUE);
        assert_eq!(RedrawWindow(root, null(), 0, 0x0042), TRUE);
        assert_eq!(next(true), Some(root as usize));
        assert_eq!(next(true), Some(root as usize));
        assert_eq!(ValidateRect(root, null()), TRUE);
        assert_eq!(next(true), None);
        assert_eq!(RedrawWindow(root, null(), 0, 0x0042), TRUE);
        assert_eq!(RedrawWindow(root, null(), 0, 0x0050), TRUE); // NOINTERNALPAINT
        assert_eq!(next(true), None);
    });
}

#[test]
fn moving_a_dirty_child_exposes_old_pixels_and_maps_outstanding_damage() {
    // The geometry and exact update areas exercise the case checked in
    // Wine 12.0-rc2 dlls/user32/tests/win.c (test_update_region).
    use crate::misc::gdi32 as gdi;
    const CLIPCHILDREN: u32 = 0x0200_0000;
    with_windows("WindowMoveDamageTests", |cls, root| unsafe {
        let visible = ws::CHILD | ws::VISIBLE;
        let parent = create(
            cls,
            root,
            visible | CLIPCHILDREN,
            0,
            RECT::new(0, 0, 300, 150),
        );
        let moved = create(
            cls,
            parent,
            visible | CLIPCHILDREN,
            0,
            RECT::new(0, 0, 200, 100),
        );
        let child = create(cls, moved, visible, 0, RECT::new(10, 5, 110, 55));
        for h in [parent, moved, child] {
            assert_eq!(ValidateRgn(h, 0), TRUE);
        }
        let pending = RECT::new(15, 15, 40, 40);
        assert_eq!(InvalidateRect(moved, &pending, FALSE), TRUE);
        assert_eq!(GetUpdateRect(child, null_mut(), FALSE), FALSE);
        assert_eq!(
            SetWindowPos(
                moved,
                null_mut(),
                30,
                20,
                0,
                0,
                SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOSIZE
            ),
            TRUE
        );
        let expected = gdi::CreateRectRgn(0, 0, 200, 20);
        let out = gdi::CreateRectRgn(0, 0, 30, 100);
        assert_eq!(gdi::CombineRgn(expected, expected, out, 2), 3);
        assert_eq!(gdi::SetRectRgn(out, 45, 35, 70, 60), TRUE);
        assert_eq!(gdi::CombineRgn(expected, expected, out, 2), 3);
        assert_eq!(GetUpdateRgn(parent, out, FALSE), 3);
        assert_eq!(gdi::EqualRgn(expected, out), TRUE);
        let mut r = RECT::default();
        assert_eq!(GetUpdateRect(moved, &mut r, FALSE), TRUE);
        assert_eq!(r, pending);
        assert_eq!(GetUpdateRect(child, &mut r, FALSE), TRUE);
        assert_eq!(r, RECT::new(5, 10, 30, 35));

        assert_eq!(ValidateRgn(parent, 0), TRUE);
        let resize = SWP_NOZORDER | SWP_NOACTIVATE | SWP_NOMOVE;
        assert_eq!(
            SetWindowPos(moved, null_mut(), 0, 0, 25, 24, resize | SWP_NOREDRAW),
            TRUE
        );
        assert_eq!(GetUpdateRect(parent, null_mut(), FALSE), FALSE);
        assert_eq!(GetUpdateRect(moved, &mut r, FALSE), TRUE);
        assert_eq!(r, RECT::new(15, 15, 25, 24));
        assert_eq!(GetUpdateRect(child, &mut r, FALSE), TRUE);
        assert_eq!(r, RECT::new(5, 10, 15, 19));
        assert_eq!(ValidateRgn(moved, 0), TRUE);
        assert_eq!(SetWindowPos(moved, null_mut(), 0, 0, 60, 24, resize), TRUE);
        assert_eq!(GetUpdateRect(moved, &mut r, FALSE), TRUE);
        assert_eq!(r, RECT::new(25, 0, 60, 24));
        assert_eq!(gdi::DeleteObject(expected), TRUE);
        assert_eq!(gdi::DeleteObject(out), TRUE);
    });
}

#[test]
fn erase_uses_the_incoming_clip_and_skips_an_empty_dc() {
    use crate::misc::gdi32 as gdi;
    static ERASES: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "win64" fn erase(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if m == wm::ERASEBKGND {
            ERASES.fetch_add(1, Ordering::SeqCst);
            gdi::IntersectClipRect(w, 12, 14, 15, 20);
            return 1;
        }
        defproc::DefWindowProcW(h, m, w, l)
    }
    with_windows("WindowEraseClipTests", |_, root| unsafe {
        SetWindowLongPtrW(
            root,
            GWLP_WNDPROC,
            register_typed_host_wndproc(erase) as isize,
        );
        let dc = GetDC(root);
        ERASES.store(0, Ordering::SeqCst);
        let r = RECT::new(10, 12, 80, 52);
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        assert_eq!(ValidateRect(root, null()), TRUE);
        assert_eq!(InvalidateRect(root, &r, TRUE), TRUE);
        assert_eq!(BeginPaint(root, &mut ps), dc);
        assert_eq!(ps.rc_paint, r);
        assert_eq!(ps.erase, FALSE);
        assert_eq!(ERASES.load(Ordering::SeqCst), 1);
        assert_eq!(EndPaint(root, &ps), TRUE);
        assert_eq!(gdi::IntersectClipRect(dc, 0, 0, 0, 0), 1);
        assert_eq!(InvalidateRect(root, &r, TRUE), TRUE);
        assert_eq!(BeginPaint(root, &mut ps), dc);
        assert_eq!(ps.rc_paint, RECT::default());
        assert_eq!(ps.erase, FALSE);
        assert_eq!(ERASES.load(Ordering::SeqCst), 1);
        assert_eq!(EndPaint(root, &ps), TRUE);
        assert_ne!(gdi::SelectClipRgn(dc, 0), 0);
    });
}

#[test]
fn print_window_preserves_parent_pixels_beneath_child_shape_holes() {
    use crate::misc::gdi32 as gdi;
    with_windows("WindowShapePrintTests", |cls, root| unsafe {
        let child = create(
            cls,
            root,
            ws::VISIBLE | ws::CHILD,
            0,
            RECT::new(5, 8, 31, 28),
        );
        let full = gdi::CreateRectRgn(0, 0, 26, 20);
        let hole = gdi::CreateRectRgn(3, 3, 7, 7);
        assert_eq!(gdi::CombineRgn(full, full, hole, 4), 3);
        assert_eq!(SetWindowRgn(child, full, FALSE), 1);
        let parent_dc = GetDC(root);
        let child_dc = GetDC(child);
        assert_eq!(gdi::SetPixel(parent_dc, 9, 12, 0x001122), 0x001122);
        assert_eq!(gdi::SetPixel(child_dc, 2, 2, 0xffaabb), 0xffaabb);
        with_memory_dc(50, 50, |dest| {
            assert_eq!(gdi::SetViewportOrgEx(dest, 2, 4, null_mut()), TRUE);
            assert_eq!(PrintWindow(root, dest, 1), TRUE);
            assert_eq!(gdi::GetPixel(dest, 9, 12), 0x001122);
            assert_eq!(gdi::GetPixel(dest, 7, 10), 0xffaabb);
            assert_eq!(gdi::GetClipRgn(dest, hole), 0);
            let mut pt = gdi::POINT::default();
            assert_eq!(gdi::GetViewportOrgEx(dest, &mut pt), TRUE);
            assert_eq!((pt.x, pt.y), (2, 4));
        });
        assert_eq!(gdi::DeleteObject(hole), TRUE);
    });
}

#[test]
fn caption_hit_testing_respects_rtl_and_the_system_menu_theme_mask() {
    use crate::misc::uxtheme::SetWindowThemeAttribute;
    with_windows("WindowCaptionHitTests", |cls, root| unsafe {
        let style =
            ws::CHILD | ws::VISIBLE | ws::CAPTION | ws::SYSMENU | ws::MINIMIZEBOX | ws::MAXIMIZEBOX;
        for exstyle in [0, EX_LAYOUTRTL] {
            let h = create(cls, root, style, exstyle, RECT::new(10, 20, 490, 180));
            let frame = screen_rects(h as usize).unwrap();
            let r = frame.outer;
            let c = frame.client;
            assert!(c.top > r.top);
            let y = (r.top + c.top) / 2;
            let x = |offset| {
                if exstyle == 0 {
                    r.left + offset
                } else {
                    r.right - offset - 1
                }
            };
            let test =
                |offset| defproc::DefWindowProcW(h, wm::NCHITTEST, 0, make_long(x(offset), y));
            assert_eq!(test(-1), 0);
            assert_eq!(test(3), 3); // HTSYSMENU
            assert_eq!(test(r.width() / 2), 2);
            assert_eq!(test(r.width() - 4), 20); // HTCLOSE
            let close = misc::GetSystemMetrics(4);
            assert_eq!(test(r.width() - close - 3), 9);
            assert_eq!(test(r.width() - close - misc::GetSystemMetrics(30) - 3), 8);
            assert_eq!(
                defproc::DefWindowProcW(h, wm::NCHITTEST, 0, make_long(c.left, c.top)),
                1
            );
            let no_menu = [4u32, 4];
            assert_eq!(SetWindowThemeAttribute(h, 1, no_menu.as_ptr().cast(), 8), 0);
            assert_eq!(test(3), 2);
            assert_eq!(test(r.width() - 4), 20);
            let reset = [0u32, 4];
            assert_eq!(SetWindowThemeAttribute(h, 1, reset.as_ptr().cast(), 8), 0);
            assert_eq!(test(3), 3);
            assert_eq!(DestroyWindow(h), TRUE);
        }
        let h = create(
            cls,
            root,
            ws::VISIBLE | ws::CHILD | ws::THICKFRAME,
            0,
            RECT::new(10, 20, 310, 220),
        );
        let r = screen_rects(h as usize).unwrap().outer;
        let test = |x, y| defproc::DefWindowProcW(h, wm::NCHITTEST, 0, make_long(x, y));
        assert_eq!(test(r.left, r.top), 13);
        assert_eq!(test(r.right - 1, r.top), 14);
        assert_eq!(test(r.left, r.bottom - 1), 16);
        assert_eq!(test(r.right - 1, r.bottom - 1), 17);
        assert_eq!(test(r.left + 145, r.top), 12);
        assert_eq!(test(r.left + 145, r.bottom - 1), 15);
        assert_eq!(test(r.left, r.top + 90), 10);
        assert_eq!(test(r.right - 1, r.top + 90), 11);
    });
}

#[test]
fn dc_acquisitions_take_screen_clip_regions_until_the_matching_release() {
    use crate::misc::gdi32 as gdi;
    with_windows("WindowDCECacheTests", |cls, root| unsafe {
        let child = create(
            cls,
            root,
            ws::CHILD | ws::VISIBLE,
            0,
            RECT::new(7, 11, 127, 91),
        );
        let origin = client_origin_screen(child as usize).unwrap();
        let (x, y) = (origin.x, origin.y);
        let first = gdi::CreateRectRgn(x + 5, y + 3, x + 25, y + 40);
        let exclude = gdi::CreateRectRgn(x + 10, y + 10, x + 19, y + 30);
        let mut bounds = gdi::GdiRect::default();
        let hdc = GetDCEx(child, first, 0x10080); // DCX_USESTYLE | DCX_INTERSECTRGN
        assert_ne!(hdc, 0);
        assert_eq!(window_from_dc(hdc), child);
        assert_eq!(gdi::GetRgnBox(first, &mut bounds), 2);
        assert_eq!(gdi::GetClipBox(hdc, &mut bounds), 2);
        assert_eq!(
            (bounds.left, bounds.top, bounds.right, bounds.bottom),
            (5, 3, 25, 40)
        );
        assert_eq!(gdi::PtVisible(hdc, 11, 12), TRUE);
        assert_eq!(gdi::PtVisible(hdc, 35, 4), FALSE);
        let app = gdi::CreateRectRgn(0, 0, 0, 0);
        assert_eq!(gdi::GetClipRgn(hdc, app), 0);
        let saved = gdi::SaveDC(hdc);
        let nested = GetDCEx(child, exclude, 0x10040); // DCX_EXCLUDERGN
        assert_ne!(nested, 0);
        assert_eq!(gdi::PtVisible(nested, 11, 12), FALSE);
        assert_eq!(gdi::PtVisible(nested, 35, 4), TRUE);
        assert_eq!(gdi::RestoreDC(hdc, saved), TRUE);
        assert_eq!(gdi::PtVisible(nested, 11, 12), FALSE);
        assert_eq!(ReleaseDC(root, nested), 1); // Windows ignores the HWND
        assert_eq!(gdi::GetRgnBox(exclude, &mut bounds), 0);
        assert_eq!(gdi::PtVisible(hdc, 11, 12), TRUE);
        assert_eq!(gdi::PtVisible(hdc, 35, 4), FALSE);
        assert_eq!(
            SetWindowPos(
                child,
                null_mut(),
                12,
                11,
                0,
                0,
                SWP_NOSIZE | SWP_NOZORDER | SWP_NOACTIVATE
            ),
            TRUE
        );
        assert_eq!(gdi::GetClipBox(hdc, &mut bounds), 2);
        assert_eq!((bounds.left, bounds.right), (0, 20));
        assert_eq!(ReleaseDC(null_mut(), hdc), 1);
        assert!(window_from_dc(hdc).is_null());
        assert_eq!(gdi::GetRgnBox(first, &mut bounds), 0);
        assert_eq!(ReleaseDC(child, hdc), 0);
        assert_eq!(ReleaseDC(child, 0), 0);
        assert_eq!(GetDCEx(child, first, 0x80), 0);
        assert_eq!(crate::teb::last_error(), 6);
        assert_eq!(GetDCEx(0xdeadusize as HWND, app, 0x80), 0);
        assert_eq!(gdi::GetRgnBox(app, &mut bounds), 1);
        let empty = GetDCEx(child, 0, 0x80);
        assert_eq!(gdi::GetClipBox(empty, &mut bounds), 1);
        assert_eq!(ReleaseDC(child, empty), 1);
        assert_eq!(gdi::DeleteObject(app), TRUE);
        let normal = GetDC(child);
        assert_eq!(gdi::PtVisible(normal, 35, 4), TRUE);
        assert_eq!(ReleaseDC(child, normal), 1);
        with_memory_dc(3, 4, |dc| assert_eq!(ReleaseDC(child, dc), 0));
    });
}

#[test]
fn private_dcs_keep_their_clip_until_replacement_or_window_destruction() {
    use crate::misc::gdi32 as gdi;
    with_windows("WindowDCEPrivateTests", |cls, root| unsafe {
        let child = create(
            cls,
            root,
            ws::CHILD | ws::VISIBLE,
            0,
            RECT::new(5, 6, 105, 106),
        );
        SetClassLongW(child, -26, 0x20); // GCL_STYLE, CS_OWNDC
        let origin = client_origin_screen(child as usize).unwrap();
        let (x, y) = (origin.x, origin.y);
        let region = gdi::CreateRectRgn(x + 4, y + 8, x + 20, y + 30);
        let mut r = gdi::GdiRect::default();
        let hdc = GetDCEx(child, region, 0x10080);
        assert_ne!(hdc, 0);
        assert_eq!(ReleaseDC(child, hdc), 1);
        assert_eq!(ReleaseDC(child, hdc), 1);
        assert_eq!(window_from_dc(hdc), child);
        assert_eq!(gdi::GetRgnBox(region, &mut r), 2);
        assert_eq!(GetDC(child), hdc);
        assert_eq!(gdi::PtVisible(hdc, 1, 1), FALSE);
        assert_eq!(gdi::PtVisible(hdc, 8, 17), TRUE);
        let temporary = GetDCEx(child, 0, 2); // DCX_CACHE
        assert_ne!(temporary, 0);
        assert_eq!(gdi::PtVisible(temporary, 1, 1), TRUE);
        assert_eq!(ReleaseDC(child, temporary), 1);
        assert_eq!(gdi::PtVisible(hdc, 1, 1), FALSE);
        let second = gdi::CreateRectRgn(x, y, x + 10, y + 10);
        assert_eq!(GetDCEx(child, second, 0x80), hdc);
        assert_eq!(gdi::GetRgnBox(region, &mut r), 0);
        assert_eq!(gdi::PtVisible(hdc, 1, 1), TRUE);
        assert_eq!(DestroyWindow(child), TRUE);
        assert!(window_from_dc(hdc).is_null());
        assert_eq!(gdi::GetRgnBox(second, &mut r), 0);
        assert_eq!(ReleaseDC(child, hdc), 0);
    });
}

#[test]
fn acquired_dc_child_clipping_and_shape_follow_visible_geometry() {
    use crate::misc::gdi32 as gdi;
    with_windows("WindowDCEVisibleTests", |cls, root| unsafe {
        let child = create(
            cls,
            root,
            ws::CHILD | ws::VISIBLE,
            0,
            RECT::new(7, 12, 40, 60),
        );
        let parent = GetDCEx(root, 0, 8); // DCX_CLIPCHILDREN
        assert_eq!(gdi::PtVisible(parent, 4, 20), TRUE);
        assert_eq!(gdi::PtVisible(parent, 25, 31), FALSE);
        assert_eq!(
            SetWindowRgn(child, gdi::CreateRectRgn(0, 0, 9, 9), FALSE),
            1
        );
        assert_eq!(gdi::PtVisible(parent, 11, 15), FALSE);
        assert_eq!(gdi::PtVisible(parent, 25, 31), TRUE);
        assert_eq!(ShowWindow(child, SW_HIDE), TRUE);
        assert_eq!(gdi::PtVisible(parent, 11, 15), TRUE);
        assert_eq!(ReleaseDC(root, parent), 1);
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        assert_ne!(BeginPaint(root, &mut ps), 0);
        assert_eq!(window_from_dc(ps.hdc), root);
        assert_eq!(EndPaint(root, &ps), TRUE);
        assert!(window_from_dc(ps.hdc).is_null());
    });
}

#[test]
fn outer_window_dc_has_its_own_origin_but_shares_the_client_pixels() {
    use crate::misc::gdi32 as gdi;
    with_windows("WindowOuterDCTests", |cls, root| unsafe {
        let h = create(
            cls,
            root,
            ws::VISIBLE | ws::CHILD | ws::CAPTION,
            0,
            RECT::new(8, 12, 408, 210),
        );
        let outer = GetWindowDC(h);
        let client = GetDC(h);
        assert_ne!(outer, 0);
        assert_ne!(client, 0);
        assert_ne!(outer, client);
        assert_eq!(window_from_dc(outer), h);
        let frame = screen_rects(h as usize).unwrap();
        let mut pt = gdi::POINT::default();
        assert_eq!(gdi::GetDCOrgEx(outer, &mut pt), TRUE);
        assert_eq!((pt.x, pt.y), (frame.outer.left, frame.outer.top));
        assert_eq!(gdi::GetDCOrgEx(client, &mut pt), TRUE);
        assert_eq!((pt.x, pt.y), (frame.client.left, frame.client.top));
        let x = frame.client.left - frame.outer.left;
        let y = frame.client.top - frame.outer.top;
        assert!(y > 0);
        assert_eq!(gdi::SetPixel(outer, 3, 2, 0xcdef12), 0xcdef12);
        assert_eq!(gdi::SetPixel(outer, x + 3, y + 2, 0x123456), 0x123456);
        assert_eq!(gdi::GetPixel(client, 3, 2), 0x123456);
        assert_eq!(gdi::SetPixel(client, 3, 2, 0x223344), 0x223344);
        assert_eq!(gdi::GetPixel(outer, x + 3, y + 2), 0x223344);
        assert_eq!(gdi::GetPixel(outer, 3, 2), 0xcdef12);
        let color = gdi::GetTextColor(outer);
        assert_eq!(gdi::SetTextColor(outer, 0x654321), color);
        assert_eq!(ReleaseDC(h, outer), 1);
        assert!(window_from_dc(outer).is_null());
        assert_eq!(window_from_dc(client), h);
        let cached = GetWindowDC(h);
        assert_eq!(gdi::GetTextColor(cached), color);
        assert_eq!(gdi::GetPixel(cached, x + 3, y + 2), 0x223344);
        assert_eq!(ReleaseDC(h, cached), 1);
        assert_eq!(ReleaseDC(h, client), 1);
        let keep = GetDCEx(h, 0, 4); // DCX_NORESETATTRS
        gdi::SetTextColor(keep, 0x445566);
        assert_eq!(ReleaseDC(h, keep), 1);
        let keep = GetDCEx(h, 0, 4);
        assert_eq!(gdi::GetTextColor(keep), 0x445566);
        assert_eq!(ReleaseDC(h, keep), 1);
        assert_eq!(DestroyWindow(h), TRUE);
        assert_eq!(gdi::GetObjectType(outer), 0);
        assert_eq!(gdi::GetObjectType(client), 0);
    });
}

#[test]
fn print_redirection_spans_nested_prints_and_only_their_lifetime() {
    static TARGET: AtomicUsize = AtomicUsize::new(0);
    static VISITS: AtomicUsize = AtomicUsize::new(0);
    static RETURNS: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "win64" fn record(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if m == wm::PAINT && IsWindowRedirectedForPrint(h) == TRUE {
            let n = VISITS.fetch_add(1, Ordering::SeqCst);
            if n == 0
                && PrintWindow(h, TARGET.load(Ordering::SeqCst), 1) == TRUE
                && IsWindowRedirectedForPrint(h) == TRUE
            {
                RETURNS.fetch_add(1, Ordering::SeqCst);
            }
        }
        defproc::DefWindowProcW(h, m, w, l)
    }
    with_windows("WindowPrintRedirectTests", |_, root| unsafe {
        VISITS.store(0, Ordering::SeqCst);
        RETURNS.store(0, Ordering::SeqCst);
        SetWindowLongPtrW(
            root,
            GWLP_WNDPROC,
            register_typed_host_wndproc(record) as isize,
        );
        assert_eq!(IsWindowRedirectedForPrint(root), FALSE);
        assert_eq!(IsWindowRedirectedForPrint(null_mut()), FALSE);
        assert_eq!(UpdateWindow(root), TRUE);
        assert_eq!(VISITS.load(Ordering::SeqCst), 0);
        with_memory_dc(660, 500, |dest| {
            TARGET.store(dest, Ordering::SeqCst);
            assert_eq!(PrintWindow(root, dest, 1), TRUE);
            assert_eq!(VISITS.load(Ordering::SeqCst), 2);
            assert_eq!(RETURNS.load(Ordering::SeqCst), 1);
            assert_eq!(IsWindowRedirectedForPrint(root), FALSE);
            assert_eq!(PrintWindow(root, 0, 1), FALSE);
            assert_eq!(IsWindowRedirectedForPrint(root), FALSE);
            TARGET.store(0, Ordering::SeqCst);
        });
    });
}

#[test]
fn shell_hook_messages_follow_top_level_lifecycle_and_listener_lifetime() {
    with_windows("WindowShellHookTests", |cls, root| unsafe {
        let name = crate::strings::to_wide_z("SHELLHOOK");
        let id = misc::RegisterWindowMessageW(name.as_ptr());
        assert!((0xc000..=0xffff).contains(&id));
        let filter = message::Filter {
            hwnd: root as usize,
            min: id,
            max: id,
            kinds: message::QS_POSTMESSAGE,
        };
        let next = || message::retrieve(filter, true, false).map(|m| (m.wparam, m.lparam as usize));
        assert_eq!(RegisterShellHookWindow(null_mut()), FALSE);
        assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
        assert_eq!(RegisterShellHookWindow(root), TRUE);
        assert_eq!(RegisterShellHookWindow(root), TRUE);
        let rect = RECT::new(3, 4, 100, 85);
        let child = create(cls, root, ws::CHILD | ws::VISIBLE, 0, rect);
        let owned = create(cls, root, ws::POPUP, 0, rect);
        assert_eq!(next(), None);
        let other = create(cls, null_mut(), ws::POPUP, 0, rect);
        assert_eq!(next(), Some((1, other as usize)));
        assert_eq!(next(), None);
        let title = crate::strings::to_wide_z("changed");
        assert_eq!(SetWindowTextW(other, title.as_ptr()), TRUE);
        assert_eq!(next(), Some((6, other as usize)));
        FlashWindow(other, TRUE);
        assert_eq!(next(), Some((0x8006, other as usize)));
        FlashWindow(other, FALSE);
        assert_eq!(next(), Some((6, other as usize)));
        assert_eq!(ShowWindow(other, SW_SHOW), FALSE);
        assert_eq!(next(), Some((4, other as usize)));
        assert_eq!(DestroyWindow(other), TRUE);
        assert_eq!(next(), Some((2, other as usize)));
        assert_eq!(DestroyWindow(child), TRUE);
        assert_eq!(DestroyWindow(owned), TRUE);
        assert_eq!(DeregisterShellHookWindow(root), TRUE);
        assert_eq!(DeregisterShellHookWindow(root), FALSE);
        let h = create(cls, null_mut(), ws::POPUP, 0, rect);
        assert_eq!(RegisterShellHookWindow(h), TRUE);
        assert_eq!(DestroyWindow(h), TRUE);
        assert_eq!(DeregisterShellHookWindow(h), FALSE);
        assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
        while let Some((code, h)) = next() {
            // Activation may have returned to the previously active window.
            assert_eq!((code, h), (4, root as usize));
        }
    });
}

#[test]
fn startup_info_uses_unaligned_process_parameters_and_a_single_eligible_show() {
    let mut params = [0u8; 0xae];
    let data = unsafe { params.as_mut_ptr().add(1) };
    let info = unsafe {
        data.add(4).cast::<u32>().write_unaligned(0xac);
        data.add(0x88).cast::<[u32; 9]>().write_unaligned([
            43,
            57,
            306,
            129,
            0,
            0,
            0,
            7,
            SW_SHOWMINNOACTIVE as u32,
        ]);
        startup::Info::read(data)
    };
    let work = RECT::new(0, 0, 700, 600);
    assert_eq!(
        info.coordinates(
            ws::CAPTION,
            CW_USEDEFAULT,
            SW_SHOWNA,
            CW_USEDEFAULT,
            0,
            work
        ),
        (43, 57, 306, 129, SW_SHOWNA)
    );
    assert_eq!(
        info.coordinates(ws::POPUP, CW_USEDEFAULT, SW_SHOWNA, 125, 63, work),
        (0, 0, 125, 63, SW_SHOW)
    );
    assert_eq!(
        info.coordinates(ws::CHILD, 21, 34, CW_USEDEFAULT, 63, work),
        (21, 34, 0, 0, SW_SHOW)
    );
    assert_eq!(info.show_command(ws::CHILD, 0, SW_SHOW), SW_SHOW);
    assert_eq!(info.show_command(ws::POPUP, 0, SW_SHOW), SW_SHOW);
    assert_eq!(
        info.show_command(ws::POPUP | ws::CAPTION, 1, SW_SHOW),
        SW_SHOW
    );
    assert_eq!(
        info.show_command(ws::POPUP | ws::CAPTION, 0, SW_SHOWDEFAULT),
        SW_SHOWMINNOACTIVE
    );
    assert_eq!(info.show_command(ws::CAPTION, 0, SW_SHOW), SW_SHOW);
    assert_eq!(info.modify(0, 1), 6);
    assert_eq!(info.show_command(ws::CAPTION, 0, SW_HIDE), SW_HIDE);
    assert_eq!(
        info.show_command(ws::CAPTION, 0, SW_SHOWNORMAL),
        SW_SHOWNORMAL
    );
    assert_eq!(info.modify(u32::MAX, 1), 6);
    let shared = Arc::new(info);
    let workers: Vec<_> = (0..8)
        .map(|_| {
            let info = shared.clone();
            std::thread::spawn(move || info.show_command(ws::CAPTION, 0, SW_SHOW))
        })
        .collect();
    assert_eq!(
        workers
            .into_iter()
            .map(|worker| worker.join().unwrap())
            .filter(|&show| show == SW_SHOWMINNOACTIVE)
            .count(),
        1
    );
    let short = unsafe {
        data.add(4).cast::<u32>().write_unaligned(0x88);
        startup::Info::read(data)
    };
    assert_eq!(short.show_command(ws::CAPTION, 0, SW_SHOW), SW_SHOW);
}

#[test]
fn layered_writes_reject_non_presentable_windows_without_mutation() {
    with_windows("WindowLayerMessageOnlyTests", |cls, _| unsafe {
        let h = create(
            cls,
            HWND_MESSAGE as HWND,
            0,
            layered::EX_LAYERED,
            RECT::new(0, 0, 25, 30),
        );
        assert_eq!(SetLayeredWindowAttributes(h, 0, 42, 2), FALSE);
        assert_eq!(crate::teb::last_error(), e::NOT_SUPPORTED);
        assert_eq!(
            UpdateLayeredWindow(h, 0, null(), null(), 0, null(), 0, null(), 4),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), e::NOT_SUPPORTED);
        let mut alpha = 0xa5;
        assert_eq!(
            GetLayeredWindowAttributes(h, null_mut(), &mut alpha, null_mut()),
            FALSE
        );
        assert_eq!(alpha, 0xa5);
        assert_eq!(DestroyWindow(h), TRUE);
    });
}

#[test]
fn display_affinity_never_promises_unenforced_capture_restrictions() {
    with_windows("WindowDisplayAffinityTests", |cls, root| unsafe {
        let child = create(cls, root, ws::CHILD, 0, RECT::new(5, 7, 90, 100));
        let mut bytes = [0xccu8; 6];
        let out = bytes.as_mut_ptr().add(1).cast::<u32>();
        assert_eq!(GetWindowDisplayAffinity(null_mut(), out), FALSE);
        assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
        assert_eq!(bytes, [0xcc; 6]);
        assert_eq!(GetWindowDisplayAffinity(root, null_mut()), FALSE);
        assert_eq!(crate::teb::last_error(), e::NOACCESS);
        assert_eq!(SetWindowDisplayAffinity(child, 0), FALSE);
        assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
        assert_eq!(SetWindowDisplayAffinity(root, 7), FALSE);
        assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
        for mode in [1, 0x11] {
            assert_eq!(SetWindowDisplayAffinity(root, mode), FALSE);
            assert_eq!(crate::teb::last_error(), e::NOT_SUPPORTED);
            assert_eq!(GetWindowDisplayAffinity(root, out), TRUE);
            assert_eq!(bytes, [0xcc, 0, 0, 0, 0, 0xcc]);
        }
        assert_eq!(SetWindowDisplayAffinity(root, 0), TRUE);
    });
}

struct PreserveCursor(POINT);

impl PreserveCursor {
    fn at(point: POINT) -> Self {
        let old = Self(cursor::cursor_pos());
        cursor::set_cached_pos(point);
        old
    }
}

impl Drop for PreserveCursor {
    fn drop(&mut self) {
        cursor::set_cached_pos(self.0);
    }
}

fn mouse_tracking(hwnd: usize, flags: u32, time: u32) -> (u32, usize, u32) {
    let mut bytes = [0xd3u8; 26];
    unsafe {
        let p = bytes.as_mut_ptr().add(1);
        p.cast::<u32>().write_unaligned(24);
        p.add(4).cast::<u32>().write_unaligned(flags);
        p.add(8).cast::<usize>().write_unaligned(hwnd);
        p.add(16).cast::<u32>().write_unaligned(time);
        assert_eq!(TrackMouseEvent(p), TRUE);
        assert_eq!(p.cast::<u32>().read_unaligned(), 24);
        assert_eq!((bytes[0], bytes[25]), (0xd3, 0xd3));
        (
            p.add(4).cast::<u32>().read_unaligned(),
            p.add(8).cast::<usize>().read_unaligned(),
            p.add(16).cast::<u32>().read_unaligned(),
        )
    }
}

fn mouse_query() -> (u32, usize, u32) {
    mouse_tracking(usize::MAX, 0x4000_0000, u32::MAX)
}

fn mouse_notification(hwnd: usize) -> Option<MSG> {
    message::retrieve(
        message::Filter {
            hwnd,
            min: 0x2a0,
            max: 0x2a3,
            kinds: message::QS_POSTMESSAGE,
        },
        true,
        false,
    )
}

#[test]
fn mouse_tracking_times_out_once_and_reports_real_leave_without_nchittest() {
    with_windows("MouseTrackingClient", |_, root| {
        let h = root as usize;
        let pos = POINT { x: 123, y: 120 };
        let _cursor = PreserveCursor::at(pos);
        LOG.lock().unwrap().clear();
        assert_eq!(mouse_query(), (0, 0, 0));
        mouse_tracking(h, 3, 60_000);
        assert_eq!(mouse_query(), (3, h, 60_000));
        assert!(!LOG.lock().unwrap().contains(&wm::NCHITTEST));
        assert!((1..=60_000).contains(&tracking::poll_mouse_tracking()));
        assert_eq!(std::thread::spawn(mouse_query).join().unwrap(), (0, 0, 0));

        // A move outside the configured hover rectangle restarts its timer.
        cursor::set_cached_pos(POINT {
            x: pos.x + 7,
            y: pos.y,
        });
        let later = u64::MAX / 2;
        assert_eq!(tracking::poll_at(later), 60_000);
        assert!(mouse_notification(h).is_none());
        cursor::set_cached_pos(POINT {
            x: pos.x + 8,
            y: pos.y,
        });
        assert_eq!(tracking::poll_at(later + 59_999), 1);
        assert_eq!(tracking::poll_at(later + 60_000), 400);
        let m = mouse_notification(h).unwrap();
        assert_eq!(
            (m.message, m.wparam, m.lparam),
            (0x2a1, input::mk_state(), make_long(81, 60))
        );
        assert_eq!(mouse_query(), (2, h, 60_000));
        assert!(mouse_notification(h).is_none());
        cursor::set_cached_pos(POINT { x: 0, y: 0 });
        assert_eq!(tracking::poll_mouse_tracking(), INFINITE);
        let m = mouse_notification(h).unwrap();
        assert_eq!((m.message, m.wparam, m.lparam), (0x2a3, 0, 0));
        assert_eq!(mouse_query(), (0, 0, 0));
        assert!(mouse_notification(h).is_none());
    });
}

#[test]
fn mouse_tracking_checks_size_handle_cancellation_and_foreign_owner() {
    with_windows("MouseTrackingOwner", |cls, root| unsafe {
        let h = root as usize;
        let _cursor = PreserveCursor::at(POINT { x: 111, y: 110 });
        let mut invalid = [0u8; 24];
        assert_eq!(TrackMouseEvent(invalid.as_mut_ptr()), FALSE);
        assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
        invalid[0] = 24;
        assert_eq!(TrackMouseEvent(invalid.as_mut_ptr()), FALSE);
        assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
        assert_eq!(TrackMouseEvent(null_mut()), FALSE);
        assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);

        let child = create(
            cls,
            root,
            ws::VISIBLE | ws::CHILD,
            0,
            RECT::new(300, 200, 400, 250),
        );
        mouse_tracking(child as usize, 1, 10);
        assert_eq!(mouse_query(), (0, 0, 0));
        std::thread::spawn(move || {
            mouse_tracking(h, 3, u32::MAX);
            assert_eq!(mouse_query(), (0, 0, 0));
        })
        .join()
        .unwrap();
        assert!(mouse_notification(h).is_none());
        assert_eq!(mouse_query(), (3, h, 400));
        mouse_tracking(child as usize, 2, 10);
        assert_eq!(mouse_notification(child as usize).unwrap().message, 0x2a3);
        assert_eq!(mouse_query(), (3, h, 400));
        mouse_tracking(h, 0x8000_0001, 0);
        assert_eq!(mouse_query(), (2, h, 400));
        mouse_tracking(h, 0x8000_0002, 0);
        assert_eq!(mouse_query(), (0, 0, 0));
        assert_eq!(tracking::poll_mouse_tracking(), INFINITE);
        cursor::set_cached_pos(POINT { x: 370, y: 280 });
        mouse_tracking(child as usize, 1, 0);
        assert_eq!(mouse_query(), (1, child as usize, 400));
        assert_eq!(DestroyWindow(child), TRUE);
        assert_eq!(mouse_query(), (0, 0, 0));
    });
}

#[test]
fn mouse_tracking_uses_accepted_nonclient_hit_code_and_screen_coordinates() {
    with_windows("MouseTrackingNonClient", |_, root| {
        let h = root as usize;
        let pos = POINT { x: 180, y: 91 };
        let _cursor = PreserveCursor::at(pos);
        let mut m = MSG {
            hwnd: h,
            message: 0xa0,
            wparam: defproc::HTCAPTION as usize,
            pt: pos,
            ..Default::default()
        };
        track_mouse_move(&m);
        mouse_tracking(h, 0x13, 60_000);
        assert_eq!(mouse_query(), (0x13, h, 60_000));
        tracking::poll_at(u64::MAX / 2);
        let hover = mouse_notification(h).unwrap();
        assert_eq!(
            (hover.message, hover.wparam, hover.lparam),
            (0x2a0, 2, make_long(pos.x, pos.y))
        );
        assert_eq!(mouse_query(), (0x12, h, 60_000));
        m.message = wm::MOUSEMOVE;
        track_mouse_move(&m);
        assert_eq!(mouse_notification(h).unwrap().message, 0x2a2);
        assert_eq!(mouse_query(), (0, 0, 0));
        assert!(mouse_notification(h).is_none());
    });
}

#[test]
fn mouse_tracking_wakes_a_message_wait_and_switches_to_nested_child() {
    with_windows("MouseTrackingWait", |cls, root| unsafe {
        let h = root as usize;
        let child = create(
            cls,
            root,
            ws::CHILD | ws::VISIBLE,
            0,
            RECT::new(200, 150, 300, 250),
        );
        let _cursor = PreserveCursor::at(POINT { x: 190, y: 188 });
        let filter = message::Filter {
            hwnd: 0,
            min: 0,
            max: 0,
            kinds: message::QS_POSTMESSAGE,
        };
        while message::retrieve(filter, true, false).is_some() {}
        mouse_tracking(h, 3, 12);
        assert_eq!(
            message::MsgWaitForMultipleObjectsEx(0, null(), 1000, message::QS_POSTMESSAGE, 4),
            0
        );
        assert_ne!(message::GetQueueStatus(message::QS_POSTMESSAGE) >> 16, 0);
        assert_eq!(mouse_notification(h).unwrap().message, 0x2a1);
        let pt = POINT { x: 266, y: 221 };
        cursor::set_cached_pos(pt);
        track_mouse_move(&MSG {
            hwnd: child as usize,
            message: wm::MOUSEMOVE,
            pt,
            ..Default::default()
        });
        mouse_tracking(child as usize, 3, 50_000);
        assert_eq!(mouse_notification(h).unwrap().message, 0x2a3);
        assert_eq!(mouse_query(), (3, child as usize, 50_000));
        tracking::poll_at(u64::MAX / 2);
        let m = mouse_notification(child as usize).unwrap();
        assert_eq!((m.message, m.lparam), (0x2a1, make_long(16, 11)));
        assert!(mouse_notification(h).is_none());
    });
}

#[test]
fn end_task_observes_close_veto_and_does_not_force_destroy() {
    unsafe extern "win64" fn veto(hwnd: HWND, msg: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if msg == wm::CLOSE {
            if EndTask(hwnd, FALSE, FALSE) == FALSE && crate::teb::last_error() == 170 {
                SetWindowLongPtrW(hwnd, GWLP_USERDATA, 9);
            }
            return 0;
        }
        defproc::DefWindowProcW(hwnd, msg, w, l)
    }
    with_windows("GuestEndTask", |cls, root| unsafe {
        assert_eq!(EndTask(null_mut(), FALSE, FALSE), FALSE);
        assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
        let child = create(cls, root, ws::CHILD, 0, RECT::new(50, 70, 150, 120));
        assert_eq!(EndTask(child, TRUE, FALSE), FALSE);
        assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
        let prev = SetWindowLongPtrW(
            child,
            GWLP_WNDPROC,
            register_typed_host_wndproc(veto) as isize,
        );
        assert_eq!(EndTask(child, FALSE, FALSE), FALSE);
        assert_eq!(crate::teb::last_error(), 1223);
        assert_eq!(GetWindowLongPtrW(child, GWLP_USERDATA), 9);
        assert_eq!(EndTask(child, FALSE, TRUE), FALSE);
        assert_eq!(crate::teb::last_error(), e::NOT_SUPPORTED);
        assert_eq!(IsWindow(child), TRUE);
        SetWindowLongPtrW(child, GWLP_WNDPROC, prev);
        assert_eq!(EndTask(child, FALSE, FALSE), TRUE);
        assert_eq!(IsWindow(child), FALSE);
    });
}

#[test]
fn nonclient_paint_clips_in_screen_coordinates_and_preserves_the_client_and_map() {
    use crate::misc::gdi32 as gdi;
    with_windows("OuterDCNonClient", |cls, root| unsafe {
        let h = create(
            cls,
            root,
            ws::VISIBLE | ws::CHILD | ws::CAPTION,
            0,
            RECT::new(45, 25, 365, 195),
        );
        let frame = screen_rects(h as usize).unwrap();
        let c = hit::caption_bounds(frame.outer, frame.client, frame.style, frame.exstyle).unwrap();
        let (x, y) = (100, (c.top + c.bottom) / 2 - frame.outer.top);
        let client = GetDC(h);
        assert_eq!(gdi::SetPixel(client, 4, 5, 0x123456), 0x123456);
        let dc = GetWindowDC(h);
        assert_eq!(gdi::GetPixel(dc, x, y), misc::GetSysColor(3));
        for n in [x, x + 1] {
            assert_eq!(gdi::SetPixel(dc, n, y, 0xabc123), 0xabc123);
        }
        let (left, top) = (frame.outer.left + x, frame.outer.top + y);
        let clip = gdi::CreateRectRgn(left, top, left + 1, top + 1);
        assert_eq!(gdi::SetViewportOrgEx(dc, 3, 4, null_mut()), TRUE);
        assert_eq!(send_message(h as usize, wm::NCPAINT, clip, 0), 0);
        assert_eq!(gdi::GetPixel(dc, x - 3, y - 4), misc::GetSysColor(3));
        assert_eq!(gdi::GetPixel(dc, x - 2, y - 4), 0xabc123);
        assert_eq!(gdi::PtInRegion(clip, left, top), TRUE);
        assert_eq!(gdi::DeleteObject(clip), TRUE);
        assert_eq!(send_message(h as usize, wm::NCACTIVATE, 1, -1), 1);
        assert_eq!(gdi::GetPixel(dc, x - 2, y - 4), 0xabc123);
        assert_eq!(send_message(h as usize, wm::NCACTIVATE, 1, 0), 1);
        assert_eq!(gdi::GetPixel(dc, x - 2, y - 4), misc::GetSysColor(2));
        assert_eq!(gdi::GetPixel(client, 4, 5), 0x123456);
        assert_eq!(ReleaseDC(h, dc), 1);
        assert_eq!(ReleaseDC(h, client), 1);
    });
}

#[test]
fn animated_child_windows_move_real_pixels_and_restore_the_parent() {
    use crate::misc::gdi32 as gdi;
    with_windows("GuestChildAnimation", |cls, root| unsafe {
        let area = RECT::new(20, 31, 120, 111);
        let child = create(cls, root, ws::CHILD, 0, area);
        let parent_dc = GetDC(root);
        let child_dc = GetDC(child);
        assert_eq!(gdi::SetPixel(child_dc, 2, 3, 0xab0033), 0xab0033);
        assert_eq!(gdi::SetPixel(child_dc, 52, 3, 0x224477), 0x224477);
        assert_eq!(gdi::SetPixel(parent_dc, 72, 34, 0xdc0034), 0xdc0034);
        assert!(animation::paint_step(parent_dc, child_dc, area, 1, 32768));
        assert_eq!(gdi::GetPixel(parent_dc, 22, 34), 0xab0033);
        assert!(animation::paint_step(
            parent_dc, child_dc, area, 0x40001, 32768
        ));
        assert_eq!(gdi::GetPixel(parent_dc, 22, 34), 0x224477);
        assert_eq!(gdi::GetPixel(parent_dc, 72, 34), 0xdc0034);
        assert_eq!(
            animation::frame_rect(100, 80, 0x10, 32768),
            (RECT::new(25, 20, 75, 60), POINT { x: 25, y: 20 })
        );
        assert_eq!(
            animation::frame_rect(100, 80, 0x50005, 32768),
            (RECT::new(50, 40, 100, 80), POINT::default())
        );
        assert_eq!(AnimateWindow(child, 4, 0), FALSE);
        assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
        assert_eq!(AnimateWindow(child, 4, 0x80000), FALSE);
        assert_eq!(AnimateWindow(child, 4, 3), FALSE);
        assert_eq!(AnimateWindow(child, 4, 0x10001), FALSE);
        let other = child as usize;
        let wrong = std::thread::spawn(move || {
            let ret = AnimateWindow(other as HWND, 5, 1);
            (ret, crate::teb::last_error())
        })
        .join()
        .unwrap();
        assert_eq!(wrong, (FALSE, 0));
        let start = std::time::Instant::now();
        assert_eq!(AnimateWindow(child, 24, 0x40001), TRUE);
        assert!(start.elapsed() >= std::time::Duration::from_millis(24));
        assert_eq!(IsWindowVisible(child), TRUE);
        assert_eq!(AnimateWindow(child, 5, 4), FALSE);
        assert_eq!(AnimateWindow(child, 5, 0x30001), FALSE);
        assert_eq!(AnimateWindow(child, 5, 0x10010), TRUE);
        assert_eq!(IsWindowVisible(child), FALSE);
        assert_eq!(gdi::GetPixel(parent_dc, 22, 34), 0x224477);
        assert_eq!(gdi::GetPixel(parent_dc, 72, 34), 0xdc0034);
        assert_eq!(AnimateWindow(root, 0, 0x10001), FALSE);
        assert_eq!(crate::teb::last_error(), e::NOT_SUPPORTED);
        assert_eq!(ReleaseDC(child, child_dc), 1);
        assert_eq!(ReleaseDC(root, parent_dc), 1);
    });
}

#[test]
fn caption_animation_validates_unaligned_rects_and_restores_the_destination() {
    use crate::misc::gdi32 as gdi;
    with_windows("GuestCaptionAnimation", |cls, root| unsafe {
        let rect = RECT::new(20, 30, 180, 110);
        let child = create(cls, root, ws::CHILD | ws::VISIBLE | ws::CAPTION, 0, rect);
        let dc = GetDC(root);
        assert_eq!(gdi::SetPixel(dc, 72, 31, 0x19029a), 0x19029a);
        let mut input = [0xddu8; 34];
        let from = input.as_mut_ptr().add(1).cast::<RECT>();
        let to = from.add(1);
        from.write_unaligned(RECT::new(40, 60, 85, 93));
        to.write_unaligned(rect);
        assert_eq!(DrawAnimatedRects(child, 0, from, to), FALSE);
        assert_eq!(DrawAnimatedRects(child, 3, from, null()), FALSE);
        assert_eq!(DrawAnimatedRects(root, 3, from, to), FALSE);
        assert_eq!(crate::teb::last_error(), e::NOT_SUPPORTED);
        assert_eq!(DrawAnimatedRects(child, 3, from, to), TRUE);
        assert_eq!(gdi::GetPixel(dc, 72, 31), 0x19029a);
        assert_eq!((input[0], input[33]), (0xdd, 0xdd));
        assert_eq!(ReleaseDC(root, dc), 1);
    });
}

#[test]
fn rtl_window_dcs_map_guest_rectangles_once_and_share_device_pixels() {
    use crate::misc::gdi32 as gdi;
    with_windows("GuestRTLDC", |cls, root| unsafe {
        let child = create(
            cls,
            root,
            ws::CHILD | ws::VISIBLE,
            EX_LAYOUTRTL,
            RECT::new(20, 30, 120, 90),
        );
        let h = child as usize;
        let dc = GetDC(child);
        let outer = GetWindowDC(child);
        assert_eq!(gdi::GetLayout(dc), 1);
        assert_eq!(gdi::GetLayout(outer), 1);
        assert_eq!(gdi::SetPixel(dc, 12, 10, 0x016688), 0x016688);
        assert_eq!(gdi::SetLayout(outer, 0), 1);
        assert_eq!(gdi::GetPixel(outer, 87, 10), 0x016688);
        assert_eq!(ValidateRect(child, null()), TRUE);
        let damaged = RECT::new(10, 7, 25, 13);
        assert_eq!(InvalidateRect(child, &damaged, FALSE), TRUE);
        let mut r = RECT::default();
        assert_eq!(GetUpdateRect(child, &mut r, FALSE), TRUE);
        assert_eq!(r, damaged);
        assert_eq!(gdi::GetLayout(dc), 1);
        let region = gdi::CreateRectRgn(0, 0, 0, 0);
        assert_eq!(GetUpdateRgn(child, region, FALSE), 2);
        assert_eq!(gdi::PtInRegion(region, 12, 10), TRUE);
        assert_eq!(gdi::PtInRegion(region, 87, 10), FALSE);
        let mut ps: PAINTSTRUCT = std::mem::zeroed();
        assert_eq!(BeginPaint(child, &mut ps), dc);
        assert_eq!(ps.rc_paint, damaged);
        assert_eq!(gdi::SetPixel(dc, 11, 8, 0x112233), 0x112233);
        assert_eq!(gdi::SetPixel(dc, 88, 8, 0x445566), u32::MAX);
        assert_eq!(gdi::GetPixel(outer, 88, 8), 0x112233);
        assert_eq!(EndPaint(child, &ps), TRUE);
        assert_eq!(
            ScrollWindowEx(child, 5, 0, null(), null(), region, &mut r, 2),
            1
        );
        assert_eq!(r, RECT::new(0, 0, 5, 60));
        assert_eq!(gdi::GetPixel(outer, 82, 10), 0x016688);
        assert_eq!(gdi::PtInRegion(region, 1, 1), TRUE);
        assert_eq!(gdi::GetLayout(dc), 1);
        assert_eq!(GetUpdateRect(child, &mut r, FALSE), TRUE);
        assert_eq!(r, RECT::new(0, 0, 5, 60));
        let saved = gdi::SaveDC(dc);
        assert_eq!(ExcludeUpdateRgn(dc, child), 2);
        assert_eq!(gdi::PtVisible(dc, 1, 2), FALSE);
        assert_eq!(gdi::PtVisible(dc, 6, 2), TRUE);
        assert_eq!(gdi::RestoreDC(dc, saved), TRUE);
        assert_eq!(ReleaseDC(child, dc), 1);
        assert_eq!(ReleaseDC(child, outer), 1);
        let shape = gdi::CreateRectRgn(0, 0, 25, 55);
        assert_eq!(SetWindowRgn(child, shape, FALSE), TRUE);
        assert_eq!(GetWindowRgn(child, region), 2);
        assert_eq!(gdi::PtInRegion(region, 3, 7), TRUE);
        assert!(window_shape(h).unwrap().pt_in_region(96, 7));
        assert_eq!(GetWindowRgnBox(child, &mut r), 2);
        assert_eq!(r, RECT::new(0, 0, 25, 55));
        assert_eq!(WindowFromPoint(POINT { x: 166, y: 97 }), child);
        assert_eq!(WindowFromPoint(POINT { x: 73, y: 97 }), root);
        assert_eq!(gdi::DeleteObject(region), TRUE);
    });
}

#[test]
fn window_text_checks_inaccessible_addresses_and_preserves_wchar_units() {
    with_windows("WindowTextChecks", |_, root| unsafe {
        let mut raw = [0x55u8; 9];
        let src = raw.as_mut_ptr().add(1).cast::<u16>();
        src.cast::<[u16; 3]>().write_unaligned([0xd800, 0x3042, 0]);
        assert_eq!(
            defproc::DefWindowProcW(root, wm::SETTEXT, 0, src as LPARAM),
            1
        );
        assert_eq!(internal_text(root as usize).unwrap(), [0xd800, 0x3042]);
        for f in [defproc::DefWindowProcW, defproc::DefWindowProcA] {
            assert_eq!(f(root, wm::SETTEXT, 0, -1), 0);
            assert_eq!(crate::teb::last_error(), e::NOACCESS);
            assert_eq!(internal_text(root as usize).unwrap(), [0xd800, 0x3042]);
        }
        assert_eq!(defproc::DefWindowProcW(root, wm::NCCREATE, 0, -1), 0);
        assert_eq!(crate::teb::last_error(), e::NOACCESS);
        assert_eq!(defproc::DefWindowProcA(root, wm::SETTEXT, 0, 0), 1);
        assert!(internal_text(root as usize).unwrap().is_empty());
    });
}

#[test]
fn timer_poll_coordinates_mouse_flash_counts_stop_and_destruction() {
    with_windows("WindowFlashTimers", |cls, root| unsafe {
        let _cursor = PreserveCursor::at(POINT { x: 123, y: 144 });
        let top = create(
            cls,
            null_mut(),
            ws::POPUP | ws::CAPTION,
            0,
            RECT::new(20, 10, 380, 180),
        );
        let h = top as usize;
        let held = get(h).unwrap();
        let name = crate::strings::to_wide_z("SHELLHOOK");
        let id = misc::RegisterWindowMessageW(name.as_ptr());
        let filter = message::Filter {
            hwnd: root as usize,
            min: id,
            max: id,
            kinds: message::QS_POSTMESSAGE,
        };
        let next = || message::retrieve(filter, true, false).map(|m| (m.wparam, m.lparam as usize));
        assert_eq!(RegisterShellHookWindow(root), TRUE);
        let flash = |flags: u32, count: u32| {
            let mut data = [0xe3u8; 34];
            let p = data.as_mut_ptr().add(1).cast::<FLASHWINFO>();
            p.write_unaligned(FLASHWINFO {
                cb_size: 32,
                hwnd: h,
                dw_flags: flags,
                u_count: count,
                dw_timeout: 8000,
            });
            FlashWindowEx(p.cast())
        };
        mouse_tracking(root as usize, 1, 60_000);
        assert_eq!(flash(FLASHW_ALL, 2), TRUE);
        assert!(held.data().nc_activated);
        assert_eq!(next(), Some((0x8006, h)));
        assert!((1..=8000).contains(&poll_window_timers()));
        // A poll queues work. It must not run a guest callback immediately.
        assert_eq!(flash::poll_at(u64::MAX), INFINITE);
        assert!(held.data().nc_activated);
        assert_eq!(next(), Some((6, h)));
        assert!(!held.data().nc_activated);
        flash::poll_at(u64::MAX);
        assert_eq!(next(), Some((0x8006, h)));
        flash::poll_at(u64::MAX);
        assert_eq!(next(), Some((6, h)));
        assert_eq!(flash::poll(), INFINITE);
        assert!(poll_window_timers() > 8000);
        assert_eq!(mouse_query(), (1, root as usize, 60_000));
        mouse_tracking(root as usize, 0x8000_0001, 0);
        assert_eq!(poll_window_timers(), INFINITE);
        flash(FLASHW_ALL | 4, 0);
        assert_eq!(next(), Some((0x8006, h)));
        flash::poll_at(u64::MAX);
        flash(0, 0); // A stale queued tick cannot revive this request.
        assert_eq!(next(), Some((6, h)));
        assert!(next().is_none());
        assert_eq!(poll_window_timers(), INFINITE);
        assert_eq!(flash(0x40, 0), FALSE);
        assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
        assert_eq!(DeregisterShellHookWindow(root), TRUE);
        flash(FLASHW_CAPTION | 4, 0);
        assert!(poll_window_timers() <= 8000);
        assert_eq!(DestroyWindow(top), TRUE);
        assert_eq!(poll_window_timers(), INFINITE);
    });
}

#[test]
fn smooth_scroll_commits_one_displacement_with_the_original_clipped_source() {
    use crate::misc::gdi32 as gdi;
    with_windows("SmoothWindowScroll", |cls, root| unsafe {
        let h = create(
            cls,
            root,
            ws::VISIBLE | ws::CHILD,
            0,
            RECT::new(5, 6, 105, 106),
        );
        let dc = GetDC(h);
        let region = gdi::CreateRectRgn(0, 0, 0, 0);
        let clip = RECT::new(2, 3, 45, 35);
        let mut out = RECT::default();
        assert_eq!(ValidateRect(h, null()), TRUE);
        for x in 0..50 {
            let color = 0x300000 + x as u32;
            assert_eq!(gdi::SetPixel(dc, x, 15, color), color);
        }
        let flags = (32 << 16) | 0x10 | 2;
        let other = h as usize;
        let failed = std::thread::spawn(move || {
            let result = ScrollWindowEx(other as HWND, 7, 0, null(), null(), 0, null_mut(), flags);
            (result, crate::teb::last_error())
        })
        .join()
        .unwrap();
        assert_eq!(failed, (0, e::NOT_SUPPORTED));
        let start = std::time::Instant::now();
        assert_eq!(
            ScrollWindowEx(h, 7, 0, null(), &clip, region, &mut out, flags),
            1
        );
        assert!(start.elapsed() >= std::time::Duration::from_millis(32));
        assert_eq!(out, RECT::new(2, 3, 9, 35));
        for x in 0..50 {
            let source = if (9..45).contains(&x) { x - 7 } else { x };
            assert_eq!(gdi::GetPixel(dc, x, 15), 0x300000 + source as u32);
        }
        assert_eq!(gdi::PtInRegion(region, 8, 34), TRUE);
        assert_eq!(gdi::PtInRegion(region, 9, 34), FALSE);
        assert_eq!(GetUpdateRect(h, &mut out, FALSE), TRUE);
        assert_eq!(out, RECT::new(2, 3, 9, 35));
        assert_eq!(ReleaseDC(h, dc), 1);
        assert_eq!(gdi::DeleteObject(region), TRUE);
    });
}

#[test]
fn window_search_and_property_names_accept_unaligned_and_counted_utf16() {
    fn wide(s: &str) -> Vec<u8> {
        std::iter::once(0xab)
            .chain(s.encode_utf16().chain([0]).flat_map(u16::to_le_bytes))
            .collect()
    }
    with_windows("GuestWïndowQuery", |cls, root| unsafe {
        let class = wide("gUESTWÏNDOWqUERY");
        let class_ptr = class.as_ptr().add(1).cast();
        let name = wide("TÍTLe");
        let name_ptr = name.as_ptr().add(1).cast();
        assert_eq!(SetWindowTextW(root, name_ptr), TRUE);
        let query = wide("títlE");
        let query_ptr = query.as_ptr().add(1).cast();
        assert_eq!(FindWindowW(class_ptr, query_ptr), root);
        assert_eq!(FindWindowA(null(), "títle\0".as_ptr().cast()), root);
        let atom = get(root as usize).unwrap().class.atom;
        assert_eq!(FindWindowW(atom as usize as LPCWSTR, query_ptr), root);
        assert!(FindWindowW(null(), [0].as_ptr()).is_null());
        let unmatched_surrogate = [0xd801, 0];
        assert_eq!(SetWindowTextW(root, unmatched_surrogate.as_ptr()), TRUE);
        assert_eq!(FindWindowW(class_ptr, unmatched_surrogate.as_ptr()), root);
        assert!(FindWindowW(class_ptr, [0xd802, 0].as_ptr()).is_null());

        let message = create(cls, HWND_MESSAGE as HWND, 0, 0, RECT::new(0, 0, 1, 1));
        assert_eq!(SetWindowTextW(message, name_ptr), TRUE);
        assert!(FindWindowW(class_ptr, query_ptr).is_null());
        assert_eq!(
            FindWindowExW(null_mut(), null_mut(), class_ptr, query_ptr),
            message
        );
        assert_eq!(
            FindWindowExA(
                HWND_MESSAGE as HWND,
                null_mut(),
                null(),
                "títle\0".as_ptr().cast()
            ),
            message
        );
        assert!(FindWindowExW(DESKTOP_HWND as HWND, null_mut(), class_ptr, query_ptr).is_null());
        assert!(FindWindowW(usize::MAX as LPCWSTR, null()).is_null());
        assert_eq!(crate::teb::last_error(), e::NOACCESS);
        assert!(FindWindowA(null(), usize::MAX as LPCSTR).is_null());
        assert_eq!(crate::teb::last_error(), e::NOACCESS);

        let property = wide("FrameProperty");
        let prop_ptr = property.as_ptr().add(1).cast();
        assert_eq!(SetPropW(root, prop_ptr, 0x27), TRUE);
        assert_eq!(GetPropA(root, b"frameproperty\0".as_ptr().cast()), 0x27);
        assert_eq!(RemovePropW(root, prop_ptr), 0x27);
        assert_eq!(GetPropW(root, prop_ptr), 0);
        assert_eq!(SetPropW(root, usize::MAX as LPCWSTR, 0x22), FALSE);
        assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
        assert_eq!(SetPropW(root, [0x61; 256].as_ptr(), 0x31), FALSE);
        assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
        DestroyWindow(message);
    });
}

#[test]
fn ansi_windows_receive_byte_creates_and_subclasses_use_live_encoding_aliases() {
    static CREATED: AtomicUsize = AtomicUsize::new(0);
    static CHARS: AtomicUsize = AtomicUsize::new(0);
    unsafe extern "win64" fn ansi(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if matches!(m, wm::NCCREATE | wm::CREATE) {
            let cs = (l as *const CREATESTRUCT).read_unaligned();
            if guest::text(cs.class as *const u8, true, 64).as_deref() == Some("FrameAnsi")
                && guest::text(cs.name as *const u8, true, 64).as_deref() == Some("Grüße")
                && cs.create_params == 0x1234
            {
                CREATED.fetch_or(if m == wm::NCCREATE { 1 } else { 2 }, Ordering::SeqCst);
            }
        }
        if m == wm::CHAR {
            let old = CHARS.load(Ordering::SeqCst);
            CHARS.store(old.wrapping_shl(8) | (w & 0xff), Ordering::SeqCst);
        }
        defproc::DefWindowProcA(h, m, w, l)
    }
    with_windows("WindowSubclassRoot", |_, root| unsafe {
        CREATED.store(0, Ordering::SeqCst);
        CHARS.store(0, Ordering::SeqCst);
        let name = c"FrameAnsi";
        let proc = register_typed_host_wndproc(ansi);
        let wc = class::WNDCLASS {
            style: 0,
            wndproc: proc,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: 0,
            background: 0,
            menu_name: 0,
            class_name: name.as_ptr() as usize,
        };
        assert_ne!(class::RegisterClassA(&wc), 0);
        let h = CreateWindowExW(
            0,
            crate::strings::to_wide_z("FrameAnsi").as_ptr(),
            crate::strings::to_wide_z("Grüße").as_ptr(),
            ws::CHILD,
            1,
            5,
            90,
            60,
            root,
            0,
            null_mut(),
            0x1234usize as LPVOID,
        );
        assert!(!h.is_null());
        assert_eq!(CREATED.load(Ordering::SeqCst), 3);
        assert_eq!(IsWindowUnicode(h), FALSE);
        assert_eq!(GetWindowTextLengthW(h), 5);
        assert_eq!(message::SendMessageA(h, wm::GETTEXTLENGTH, 0, 0), 7);
        let mut out = [0xccu8; 14];
        let wide = out.as_mut_ptr().add(1).cast::<u16>();
        assert_eq!(GetWindowTextW(h, wide, 6), 5);
        assert_eq!(
            guest::wide_units(wide, 6).unwrap(),
            "Grüße".encode_utf16().collect::<Vec<_>>()
        );
        assert_eq!((out[0], out[13]), (0xcc, 0xcc));
        send_message(h as usize, wm::CHAR, 0xe9, 1);
        assert_eq!(CHARS.load(Ordering::SeqCst), 0xc3a9);
        let old_w = GetWindowLongPtrW(h, GWLP_WNDPROC);
        assert_eq!(GetWindowLongPtrA(h, GWLP_WNDPROC) as usize, proc);
        assert!(dialog::is_proc_alias(old_w as usize));
        assert_eq!(old_w, GetWindowLongPtrW(h, GWLP_WNDPROC));
        let new_w = test_proc_handle() as isize;
        assert_eq!(SetWindowLongPtrW(h, GWLP_WNDPROC, new_w), old_w);
        assert_eq!(IsWindowUnicode(h), TRUE);
        assert_eq!(GetWindowLongPtrW(h, GWLP_WNDPROC), new_w);
        let alias_a = GetWindowLongPtrA(h, GWLP_WNDPROC) as usize;
        assert!(dialog::is_proc_alias(alias_a));
        let next = "界\0";
        assert_eq!(
            message::CallWindowProcA(alias_a, h, wm::SETTEXT, 0, next.as_ptr() as LPARAM),
            1
        );
        assert_eq!(
            message::CallWindowProcA(alias_a, h, wm::GETTEXTLENGTH, 0, 0),
            3
        );
        out.fill(0xcc);
        assert_eq!(
            message::CallWindowProcA(alias_a, h, wm::GETTEXT, 4, out.as_mut_ptr() as LPARAM),
            3
        );
        assert_eq!(&out[..4], next.as_bytes());
        assert_eq!(out[4], 0xcc);
        assert_eq!(
            message::CallWindowProcW(old_w as usize, h, wm::GETTEXTLENGTH, 0, 0),
            1
        );
        assert_eq!(SetWindowLongPtrW(root, GWLP_WNDPROC, old_w), 0);
        assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
        assert_eq!(GetWindowLongPtrW(root, GWLP_WNDPROC), new_w);
        assert_eq!(SetWindowLongPtrW(h, GWLP_WNDPROC, old_w), new_w);
        assert_eq!(GetWindowLongPtrA(h, GWLP_WNDPROC) as usize, proc);
        assert_eq!(IsWindowUnicode(h), FALSE);
        assert_eq!(SetWindowTextA(h, c"é".as_ptr().cast()), TRUE);
        assert_eq!(GetWindowTextW(h, wide, 2), 1);
        assert_eq!(wide.read_unaligned(), 0xe9);
        assert_eq!(wide.add(1).read_unaligned(), 0);
        assert_eq!(
            message::CallWindowProcW(old_w as usize, h, wm::NCCREATE, 0, -1),
            0
        );
        assert_eq!(crate::teb::last_error(), e::NOACCESS);
        assert_eq!(DestroyWindow(h), TRUE);
        assert_eq!(
            message::CallWindowProcW(old_w as usize, h, wm::GETTEXTLENGTH, 0, 0),
            0
        );
        assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
        assert_eq!(
            class::UnregisterClassA(name.as_ptr().cast(), null_mut()),
            TRUE
        );
    });
}

#[test]
fn geometry_and_name_outputs_probe_guest_pages_before_modification() {
    with_windows("CheckedWindowOutputs", |_, root| unsafe {
        let invalid = usize::MAX as *mut u8;
        assert_eq!(GetClientRect(root, invalid.cast()), FALSE);
        assert_eq!(crate::teb::last_error(), e::NOACCESS);
        assert_eq!(GetWindowRect(root, invalid.cast()), FALSE);
        assert_eq!(AdjustWindowRect(invalid.cast(), ws::CAPTION, FALSE), FALSE);
        assert_eq!(MapWindowPoints(root, null_mut(), invalid.cast(), 1), 0);
        assert_eq!(crate::teb::last_error(), e::NOACCESS);
        assert_eq!(ScreenToClient(root, invalid.cast()), FALSE);
        assert_eq!(ClientToScreen(root, invalid.cast()), FALSE);
        assert_eq!(PhysicalToLogicalPoint(root, invalid.cast()), FALSE);
        assert_eq!(LogicalToPhysicalPoint(root, invalid.cast()), FALSE);
        assert_eq!(GetClassNameW(root, invalid.cast(), 15), 0);
        assert_eq!(GetClassNameA(root, invalid.cast(), 15), 0);
        assert_eq!(GetWindowThreadProcessId(root, invalid.cast()), 0);
        assert_eq!(crate::teb::last_error(), e::NOACCESS);
        let mut buf = [0x44u8; 18];
        let r = buf.as_mut_ptr().add(1).cast::<RECT>();
        assert_eq!(GetWindowRect(root, r), TRUE);
        assert_eq!(r.read_unaligned(), local_rect(root));
        assert_eq!((buf[0], buf[17]), (0x44, 0x44));
        let p = buf.as_mut_ptr().add(1).cast::<POINT>();
        p.write_unaligned(POINT { x: -42, y: 4 });
        assert_eq!(ClientToScreen(root, p), TRUE);
        assert_eq!(ScreenToClient(root, p), TRUE);
        assert_eq!(p.read_unaligned(), POINT { x: -42, y: 4 });
    });
}
