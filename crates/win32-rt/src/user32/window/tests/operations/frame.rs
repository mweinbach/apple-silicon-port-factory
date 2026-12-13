//! Frame interaction, screen coordinate callbacks and restored placement.

use super::*;
use nonclient::TitleBarInfoEx;

const WM_NCLBUTTONDOWN: u32 = 0x00a1;
const WM_NCLBUTTONUP: u32 = 0x00a2;
const WM_NCLBUTTONDBLCLK: u32 = 0x00a3;
const WM_GETTITLEBARINFOEX: u32 = 0x033f;
const WM_MOVING: u32 = 0x0216;
const WM_SIZING: u32 = 0x0214;

unsafe fn info(h: HWND) -> TitleBarInfoEx {
    let mut buffer = [0xabu8; 142];
    let out = buffer.as_mut_ptr().add(1).cast::<TitleBarInfoEx>();
    out.cast::<u32>().write_unaligned(140);
    send_message(h as usize, WM_GETTITLEBARINFOEX, 0, out as LPARAM);
    let result = out.read_unaligned();
    assert_eq!(result.size, 140);
    assert_eq!(buffer[0], 0xab);
    assert_eq!(buffer[141], 0xab);
    result
}

fn center(r: RECT) -> POINT {
    POINT {
        x: (r.left + r.right) / 2,
        y: (r.top + r.bottom) / 2,
    }
}

unsafe fn client(h: HWND, mut p: POINT) -> LPARAM {
    assert_eq!(ScreenToClient(h, &mut p), TRUE);
    make_long(p.x, p.y)
}

#[test]
fn title_buttons_share_pressed_pixels_with_hit_test_and_honor_disabled_close() {
    use crate::misc::gdi32 as gdi;
    with_windows("WindowFrameCapture", |cls, root| unsafe {
        let style = ws::CHILD | ws::VISIBLE | ws::CAPTION | ws::SYSMENU | ws::MINIMIZEBOX;
        let h = create(cls, root, style, 0, RECT::new(30, 30, 410, 190));
        let hwnd = h as usize;
        let mut short = [44u32, 123];
        send_message(hwnd, WM_GETTITLEBARINFOEX, 0, short.as_mut_ptr() as LPARAM);
        assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
        assert_eq!(short, [44, 123]);
        send_message(hwnd, WM_GETTITLEBARINFOEX, 0, -1);
        assert_eq!(crate::teb::last_error(), e::NOACCESS);
        let initial = info(h);
        assert_eq!(initial.buttons[0], RECT::default());
        assert_eq!(initial.buttons[1], RECT::default());
        assert_eq!(initial.state[2], 0);
        assert_eq!(initial.state[3] & 1, 1);
        assert_eq!(initial.state[4], 0x8000);
        assert_eq!(initial.state[5], 0);
        let close = center(initial.buttons[5]);
        let down = make_long(close.x, close.y);
        assert!(initial.title.contains(close.x, close.y));
        assert_eq!(send_message(hwnd, wm::NCHITTEST, 0, down), hit::HTCLOSE);
        with_memory_dc(180, 28, |dc| {
            let pixels = || {
                let r = RECT::new(0, 0, 180, 28);
                assert_eq!(misc::DrawCaption(h, dc, &r, 0x1000), TRUE);
                (0..28)
                    .flat_map(|y| (154..180).map(move |x| gdi::GetPixel(dc, x, y)))
                    .collect::<Vec<_>>()
            };
            let up = pixels();
            send_message(hwnd, WM_NCLBUTTONDOWN, hit::HTCLOSE as usize, down);
            assert_eq!(input::GetCapture(), h);
            assert_eq!(info(h).state[5] & 8, 8);
            assert_ne!(up, pixels());
            send_message(hwnd, wm::MOUSEMOVE, 1, 0);
            assert_eq!(info(h).state[5], 0);
            assert_eq!(up, pixels());
            send_message(hwnd, wm::MOUSEMOVE, 1, client(h, close));
            assert_eq!(info(h).state[5] & 8, 8);
            send_message(hwnd, wm::LBUTTONUP, 0, 0);
            assert!(input::GetCapture().is_null());
            assert_eq!(IsWindow(h), TRUE);
        });
        let menu = misc::GetSystemMenu(h, FALSE);
        misc::EnableMenuItem(menu, defproc::SC_CLOSE as u32, 1);
        assert_eq!(info(h).state[5], 1);
        send_message(hwnd, WM_NCLBUTTONDOWN, hit::HTCLOSE as usize, down);
        assert!(input::GetCapture().is_null());
        send_message(hwnd, WM_NCLBUTTONDBLCLK, hit::HTSYSMENU as usize, down);
        assert_eq!(IsWindow(h), TRUE);
        misc::EnableMenuItem(menu, defproc::SC_CLOSE as u32, 0);
        send_message(hwnd, WM_NCLBUTTONDOWN, hit::HTCLOSE as usize, down);
        assert_eq!(input::SetCapture(root), h);
        assert_eq!(info(h).state[5], 0);
        assert_eq!(input::GetCapture(), root);
        input::ReleaseCapture();
        send_message(hwnd, WM_NCLBUTTONDOWN, hit::HTCLOSE as usize, down);
        send_message(hwnd, wm::LBUTTONUP, 0, client(h, close));
        assert_eq!(IsWindow(h), FALSE);
        assert!(input::GetCapture().is_null());
    });
}

#[test]
fn mirrored_help_button_routes_context_help_without_minimize_or_maximize() {
    unsafe extern "win64" fn commands(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if m == wm::SYSCOMMAND {
            SetWindowLongPtrW(h, GWLP_USERDATA, w as isize);
            return 0;
        }
        defproc::DefWindowProcW(h, m, w, l)
    }
    with_windows("WindowFrameHelp", |cls, root| unsafe {
        let style = ws::CHILD | ws::VISIBLE | ws::CAPTION | ws::SYSMENU;
        let h = create(
            cls,
            root,
            style,
            EX_LAYOUTRTL | 0x400,
            RECT::new(30, 40, 290, 170),
        );
        SetWindowLongPtrW(
            h,
            GWLP_WNDPROC,
            register_typed_host_wndproc(commands) as isize,
        );
        let i = info(h);
        assert_eq!(i.state[2], 0x8000);
        assert_eq!(i.state[3], 0x8000);
        assert_eq!(i.buttons[4].left, i.buttons[5].right);
        let p = center(i.buttons[4]);
        let lp = make_long(p.x, p.y);
        assert_eq!(send_message(h as usize, wm::NCHITTEST, 0, lp), hit::HTHELP);
        send_message(h as usize, WM_NCLBUTTONDOWN, hit::HTHELP as usize, lp);
        send_message(h as usize, wm::LBUTTONUP, 0, client(h, p));
        assert_eq!(
            GetWindowLongPtrW(h, GWLP_USERDATA) as usize,
            defproc::SC_CONTEXTHELP
        );
        send_message(h as usize, WM_NCLBUTTONDOWN, hit::HTSYSMENU as usize, lp);
        assert_eq!(
            GetWindowLongPtrW(h, GWLP_USERDATA) as usize,
            defproc::SC_MOUSEMENU | 3
        );
        assert_eq!(send_message(h as usize, wm::VKEYTOITEM, 0, 0), -1);
        assert_eq!(send_message(h as usize, wm::CHARTOITEM, 0, 0), -1);
        DestroyWindow(h);
    });
}

#[test]
fn child_move_callbacks_adjust_screen_rect_and_escape_restores_original() {
    unsafe extern "win64" fn limits(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        match m {
            wm::GETMINMAXINFO => {
                let out = l as *mut MINMAXINFO;
                let mut info = out.read_unaligned();
                info.min_track = POINT { x: 48, y: 46 };
                info.max_track = POINT { x: 350, y: 250 };
                out.write_unaligned(info);
            }
            WM_MOVING => {
                let out = l as *mut RECT;
                let proposed = out.read_unaligned();
                out.write_unaligned(proposed.offset(5, 4));
                return 1;
            }
            WM_SIZING => {
                SetWindowLongPtrW(h, GWLP_USERDATA, w as isize);
                return 1;
            }
            _ => {}
        }
        test_proc(h, m, w, l)
    }
    with_windows("WindowFrameMove", |cls, root| unsafe {
        let style = ws::CHILD | ws::VISIBLE | ws::CAPTION | ws::THICKFRAME;
        let original = RECT::new(25, 10, 250, 170);
        let h = create(cls, root, style, 0, original);
        let hwnd = h as usize;
        SetWindowLongPtrW(
            h,
            GWLP_WNDPROC,
            register_typed_host_wndproc(limits) as isize,
        );
        let p = center(info(h).title);
        let mut gui: input::GUITHREADINFO = std::mem::zeroed();
        gui.cb_size = 72;
        LOG.lock().unwrap().clear();
        send_message(hwnd, WM_NCLBUTTONDOWN, 2, make_long(p.x, p.y));
        assert_eq!(
            input::GetGUIThreadInfo(crate::teb::thread_id(), &mut gui),
            TRUE
        );
        assert_eq!(gui.flags & 2, 2);
        assert_eq!(gui.move_size, hwnd);
        assert_eq!(gui.capture, hwnd);
        let end = POINT {
            x: p.x + 77,
            y: p.y + 12,
        };
        send_message(hwnd, wm::MOUSEMOVE, 1, client(h, end));
        assert_eq!(local_rect(h), original.offset(82, 16));
        send_message(hwnd, wm::KEYDOWN, 0x1b, 1);
        assert_eq!(local_rect(h), original);
        assert_eq!(
            input::GetGUIThreadInfo(crate::teb::thread_id(), &mut gui),
            TRUE
        );
        assert_eq!(gui.flags & 2, 0);
        assert_eq!(gui.move_size, 0);
        assert_eq!(gui.capture, 0);
        let log = LOG.lock().unwrap().clone();
        assert_eq!(log.iter().filter(|m| **m == wm::ENTERSIZEMOVE).count(), 1);
        assert_eq!(log.iter().filter(|m| **m == wm::EXITSIZEMOVE).count(), 1);
        let r = window_rect_screen(hwnd).unwrap();
        send_message(hwnd, WM_NCLBUTTONDOWN, 17, make_long(r.right, r.bottom));
        send_message(hwnd, WM_NCLBUTTONUP, 17, make_long(r.left + 1, r.top + 5));
        assert_eq!(local_rect(h), RECT::new(25, 10, 73, 56));
        assert_eq!(GetWindowLongPtrW(h, GWLP_USERDATA), 8);
        assert!(input::GetCapture().is_null());
        DestroyWindow(h);
    });
}

#[test]
fn only_real_edge_drags_arrange_and_restore_the_original_placement() {
    with_windows("WindowFrameSnap", |cls, _| unsafe {
        crate::macos::with_single_surface_mode(false, || {
            let style = ws::VISIBLE | ws::CAPTION | ws::THICKFRAME | ws::SYSMENU | ws::MAXIMIZEBOX;
            let h = create(cls, null_mut(), style, 0, RECT::new(75, 85, 470, 335));
            let hwnd = h as usize;
            let before = local_rect(h);
            let work = monitor::primary_work_area();
            let display = monitor::primary_rect();
            let edge = POINT {
                x: display.left,
                y: center(display).y,
            };
            let left = RECT::new(
                work.left,
                work.top,
                work.left + work.width() / 2,
                work.bottom,
            );
            assert_eq!(IsWindowArranged(h), FALSE);
            let p = center(info(h).title);
            send_message(hwnd, WM_NCLBUTTONDOWN, 2, make_long(p.x, p.y));
            send_message(hwnd, wm::LBUTTONUP, 0, client(h, edge));
            assert_eq!(local_rect(h), left);
            assert_eq!(IsWindowArranged(h), TRUE);
            let mut normal = RECT::default();
            assert_eq!(
                GetInternalWindowPos(h, &mut normal, null_mut()),
                SW_SHOWNORMAL as u32
            );
            assert_eq!(normal, before);
            for cmd in [SW_MINIMIZE, SW_MAXIMIZE] {
                ShowWindow(h, cmd);
                assert_eq!(IsWindowArranged(h), FALSE);
                ShowWindow(h, SW_RESTORE);
                assert_eq!(IsWindowArranged(h), TRUE);
                assert_eq!(local_rect(h), left);
            }
            ShowWindow(h, SW_RESTORE);
            assert_eq!(local_rect(h), before);
            assert_eq!(IsWindowArranged(h), FALSE);
            assert_eq!(
                SetWindowPos(
                    h,
                    null_mut(),
                    left.left,
                    left.top,
                    left.width(),
                    left.height(),
                    SWP_NOZORDER | SWP_NOACTIVATE
                ),
                TRUE
            );
            assert_eq!(local_rect(h), left);
            assert_eq!(IsWindowArranged(h), FALSE);
            let p = center(info(h).title);
            send_message(hwnd, WM_NCLBUTTONDBLCLK, 2, make_long(p.x, p.y));
            assert_eq!(IsZoomed(h), TRUE);
            send_message(hwnd, WM_NCLBUTTONDBLCLK, 2, make_long(p.x, p.y));
            assert_eq!(IsZoomed(h), FALSE);
            assert_eq!(DestroyWindow(h), TRUE);
            assert_eq!(IsWindowArranged(h), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
        });
    });
}

#[test]
fn composition_selectors_change_virtual_frame_colors_and_hit_targets_only() {
    use crate::misc::{dwmapi as dwm, gdi32 as gdi};
    unsafe fn set(h: HWND, selector: u32, value: u32, size: u32) -> BOOL {
        let mut scalar = [0x55u8; 6];
        let p = scalar.as_mut_ptr().add(1);
        p.cast::<u32>().write_unaligned(value);
        let mut data = [0x99u8; 26];
        let a = data.as_mut_ptr().add(1);
        a.cast::<u32>().write_unaligned(selector);
        a.add(8).cast::<usize>().write_unaligned(p as usize);
        a.add(16).cast::<u32>().write_unaligned(size);
        SetWindowCompositionAttribute(h, a)
    }
    unsafe fn get(h: HWND, attr: u32) -> u32 {
        let mut value = 0xffffffffu32;
        assert_eq!(
            dwm::DwmGetWindowAttribute(h, attr, std::ptr::addr_of_mut!(value).cast(), 4),
            S_OK
        );
        value
    }
    with_windows("WindowFrameDwm", |cls, _| unsafe {
        let h = create(
            cls,
            null_mut(),
            ws::VISIBLE | ws::CAPTION | ws::SYSMENU,
            0,
            RECT::new(120, 110, 560, 440),
        );
        let hwnd = h as usize;
        let before = info(h);
        assert_eq!(set(h, 6, 1, 4), TRUE);
        assert_eq!(get(h, 6), 1);
        assert_eq!(GetWindowLongW(h, GWL_EXSTYLE) as u32 & EX_LAYOUTRTL, 0);
        let after = info(h);
        assert!(after.buttons[5].right < before.buttons[5].left);
        let p = center(after.buttons[5]);
        let lp = make_long(p.x, p.y);
        assert_eq!(send_message(hwnd, wm::NCHITTEST, 0, lp), hit::HTCLOSE);
        let mut hit = -1isize;
        assert_eq!(
            dwm::DwmDefWindowProc(h, wm::NCHITTEST, 0, lp, &mut hit),
            TRUE
        );
        assert_eq!(hit, hit::HTCLOSE);

        assert_eq!(set(h, 26, 1, 4), TRUE);
        assert_eq!(get(h, 20), 1);
        with_memory_dc(240, 28, |dc| {
            let paint = || {
                assert_eq!(
                    misc::DrawCaption(h, dc, &RECT::new(0, 0, 240, 28), 0x1000),
                    TRUE
                );
                gdi::GetPixel(dc, 120, 12)
            };
            assert_eq!(paint(), 0x202020);
            assert_eq!(gdi::GetPixel(dc, 232, 12), 0x202020);
            assert!((3..16).any(|x| gdi::GetPixel(dc, x, 12) != 0x202020));
            assert_eq!(set(h, 2, 1, 4), TRUE);
            assert_eq!(get(h, 1), 0);
            assert_eq!(paint(), misc::GetSysColor(3));
            assert_eq!(
                dwm::DwmDefWindowProc(h, wm::NCHITTEST, 0, lp, &mut hit),
                FALSE
            );
            assert_eq!(set(h, 2, 2, 4), TRUE);
            assert_eq!(paint(), 0x202020);
            let color = 0x0078_32c0u32;
            assert_eq!(
                dwm::DwmSetWindowAttribute(h, 35, std::ptr::addr_of!(color).cast(), 4),
                S_OK
            );
            assert_eq!(paint(), color);
            let default = u32::MAX;
            assert_eq!(
                dwm::DwmSetWindowAttribute(h, 35, std::ptr::addr_of!(default).cast(), 4),
                S_OK
            );
            assert_eq!(set(h, 26, 0, 4), TRUE);
            assert_eq!(paint(), misc::GetSysColor(3));
        });

        assert_eq!(set(h, 2, 3, 4), FALSE);
        assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
        assert_eq!(get(h, 2), 2);
        assert_eq!(set(h, 6, 0, 3), FALSE);
        assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
        assert_eq!(get(h, 6), 1);
        assert_eq!(set(h, 24, 1, 4), FALSE);
        assert_eq!(crate::teb::last_error(), e::NOT_SUPPORTED);
        assert_eq!(
            SetWindowCompositionAttribute(h, usize::MAX as *const u8),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), e::NOACCESS);
        assert_eq!(
            dwm::DwmSetWindowAttribute(h, 6, usize::MAX as *const u8, 4),
            E_INVALIDARG
        );
        assert_eq!(
            dwm::DwmGetWindowAttribute(h, 6, usize::MAX as *mut u8, 4),
            E_INVALIDARG
        );
        DestroyWindow(h);
        assert_eq!(set(h, 6, 0, 4), FALSE);
        assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
    });
}

#[test]
fn keyboard_move_and_resize_consume_direction_keys_and_leave_no_stale_capture() {
    with_windows("WindowKeyboardMove", |cls, root| unsafe {
        let style = ws::CHILD | ws::VISIBLE | ws::CAPTION | ws::THICKFRAME;
        let start = RECT::new(45, 33, 350, 280);
        let h = create(cls, root, style, 0, start);
        let hwnd = h as usize;
        let frame = screen_rects(hwnd).unwrap();
        assert!(frame.client.left > frame.outer.left);
        let bottom_right = make_long(frame.outer.right - 1, frame.outer.bottom - 1);
        assert_eq!(send_message(hwnd, wm::NCHITTEST, 0, bottom_right), 17);

        send_message(hwnd, wm::SYSCOMMAND, defproc::SC_MOVE, 0);
        send_message(hwnd, wm::KEYDOWN, 0x27, 1);
        send_message(hwnd, wm::KEYDOWN, 0x28, 1);
        send_message(hwnd, wm::KEYDOWN, 0x0d, 1);
        let moved = start.offset(8, 8);
        assert_eq!(local_rect(h), moved);
        assert!(input::GetCapture().is_null());
        send_message(hwnd, wm::SYSCOMMAND, defproc::SC_SIZE, 0);
        assert_eq!(input::GetCapture(), h);
        send_message(hwnd, wm::KEYDOWN, 0x27, 1);
        assert_eq!(local_rect(h), moved);
        send_message(hwnd, wm::KEYDOWN, 0x27, 1);
        send_message(hwnd, wm::KEYDOWN, 0x0d, 1);
        let mut wider = moved;
        wider.right += 8;
        assert_eq!(local_rect(h), wider);
        send_message(hwnd, wm::SYSCOMMAND, defproc::SC_SIZE, 0);
        send_message(hwnd, wm::KEYDOWN, 0x26, 1);
        send_message(hwnd, wm::KEYDOWN, 0x28, 1);
        assert_eq!(local_rect(h).top, wider.top + 8);
        send_message(hwnd, 0x001f, 0, 0);
        assert_eq!(local_rect(h), wider);
        assert!(input::GetCapture().is_null());
        send_message(hwnd, wm::SYSCOMMAND, defproc::SC_SIZE, 0);
        send_message(hwnd, wm::KEYDOWN, 0x1b, 1);
        assert_eq!(local_rect(h), wider);
        assert!(input::GetCapture().is_null());
        DestroyWindow(h);
    });
}

#[test]
fn context_menu_coordinates_survive_capture_and_child_forwarding() {
    unsafe extern "win64" fn receiver(h: HWND, m: u32, w: WPARAM, l: LPARAM) -> LRESULT {
        if m == 0x007b {
            SetWindowLongPtrW(h, 0, w as isize);
            SetWindowLongPtrW(h, GWLP_USERDATA, l);
            return 0;
        }
        test_proc(h, m, w, l)
    }
    with_windows("WindowFrameRight", |cls, root| unsafe {
        let h = create(
            cls,
            root,
            ws::CHILD | ws::VISIBLE | ws::CAPTION,
            0,
            RECT::new(33, 40, 370, 200),
        );
        SetWindowLongPtrW(
            root,
            GWLP_WNDPROC,
            register_typed_host_wndproc(receiver) as isize,
        );
        let p = center(info(h).title);
        let caption = make_long(p.x, p.y);
        send_message(h as usize, 0x00a4, defproc::HTCAPTION as usize, caption);
        assert_eq!(input::GetCapture(), h);
        send_message(h as usize, wm::RBUTTONUP, 0, client(h, p));
        assert!(input::GetCapture().is_null());
        assert_eq!(GetWindowLongPtrW(root, 0) as usize, h as usize);
        assert_eq!(GetWindowLongPtrW(root, GWLP_USERDATA), caption);
        let mut origin = POINT { x: 4, y: 6 };
        assert_eq!(ClientToScreen(h, &mut origin), TRUE);
        send_message(h as usize, wm::RBUTTONUP, 0, make_long(4, 6));
        assert_eq!(
            GetWindowLongPtrW(root, GWLP_USERDATA),
            make_long(origin.x, origin.y)
        );
        send_message(h as usize, 0x00a4, defproc::HTCAPTION as usize, caption);
        send_message(h as usize, wm::RBUTTONUP, 0, make_long(14, 16));
        assert_eq!(
            GetWindowLongPtrW(root, GWLP_USERDATA),
            make_long(origin.x, origin.y)
        );
        assert!(input::GetCapture().is_null());
    });
}
