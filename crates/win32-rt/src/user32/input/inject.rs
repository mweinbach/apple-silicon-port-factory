//! Win64 INPUT decoding and guest-queue delivery. Adapted from Wine 12.0-rc2
//! dlls/win32u/input.c, dlls/user32/input.c and server/queue.c, LGPL-2.1-or-later.
//! Copyright 1993 Bob Amstadt and David Metcalfe, 1996 Albrecht Kleine and
//! Frans van Dorsselaer, 1997 David Faure, 1998 Morten Welinder and Ulrich
//! Weigand, 2000/2002 Alexandre Julliard, 2001 Eric Pouech, 2012 Henri
//! Verbeet, 2018 Zebediah Figura for CodeWeavers.
//!
//! Only the runtime's virtual cursor, guest keyboard and message queues are
//! affected. Never synthesize native platform input or warp the host pointer.

use super::*;
use crate::user32::{cursor, misc};

const VK_PACKET: u8 = 0xe7;
const KEYEVENTF_EXTENDEDKEY: u32 = 1;
const KEYEVENTF_KEYUP: u32 = 2;
const KEYEVENTF_UNICODE: u32 = 4;
const KEYEVENTF_SCANCODE: u32 = 8;

#[derive(Clone, Copy, Debug)]
pub(crate) struct Injected {
    pub extra: usize,
    pub no_coalesce: bool,
    pub touchpad: bool,
    // The keyboard hook sees a side-specific VK and the entire packet unit.
    vk: u32,
    scan: u32,
}

impl Injected {
    pub(super) fn suppressed(self, msg: &MSG) -> bool {
        let keyboard = is_keyboard_msg(msg.message);
        let kind = if keyboard {
            misc::WH_KEYBOARD_LL
        } else {
            misc::WH_MOUSE_LL
        };
        if !misc::has_hooks(kind) || !misc::can_invoke_guest_hooks_on_this_thread() {
            return false;
        }
        let keyboard_info;
        let mouse_info;
        let info = if keyboard {
            keyboard_info = misc::KBDLLHOOKSTRUCT {
                vk_code: self.vk,
                scan_code: self.scan,
                flags: 0x10 | ((msg.lparam as u32 >> 24) & 0xa1), // LLKHF_INJECTED
                time: msg.time,
                dw_extra_info: self.extra,
            };
            &keyboard_info as *const _ as LPARAM
        } else {
            mouse_info = misc::MSLLHOOKSTRUCT {
                pt: msg.pt,
                mouse_data: mouse_msg_data(msg),
                flags: 1, // LLMHF_INJECTED
                time: msg.time,
                _pad: 0,
                dw_extra_info: self.extra,
            };
            &mouse_info as *const _ as LPARAM
        };
        misc::dispatch_hook(
            kind,
            crate::teb::thread_id(),
            misc::HC_ACTION,
            msg.message as usize,
            info,
        ) != 0
    }

    fn post(self, msg: MSG, chars: Vec<u16>) {
        let Some(w) = window::get(msg.hwnd) else {
            return;
        };
        if !window::effective_child_enabled(w.hwnd) {
            return;
        }
        let Some(queue) = message::queue_of(w.tid) else {
            return;
        };
        queue.post_input(InputMsg {
            msg,
            chars,
            ll_checked: misc::can_invoke_guest_hooks_on_this_thread(),
            injected: Some(self),
            seq: 0,
        });
    }
}

pub(crate) fn keyboard(vk: u16, scan: u16, flags: u32, time: u32, extra: usize) -> bool {
    if groups::injection_blocked() {
        set_error(err::ERROR_ACCESS_DENIED);
        return false;
    }
    let unicode = flags & KEYEVENTF_UNICODE != 0;
    let ext = flags & KEYEVENTF_EXTENDEDKEY != 0;
    let down = flags & KEYEVENTF_KEYUP == 0;
    let key = if unicode {
        keymap::Key {
            mac: 0,
            scan: 0,
            ext: false,
            vk: VK_PACKET,
            vk_lr: VK_PACKET,
        }
    } else if flags & KEYEVENTF_SCANCODE != 0 {
        let Some(key) = keymap::from_scan(u32::from(scan as u8), ext) else {
            return false;
        };
        keymap::Key { ext, ..*key }
    } else {
        if vk == 0 || vk > 255 {
            return false;
        }
        let mut key = keymap::from_vk(vk as u32).copied().unwrap_or(keymap::Key {
            mac: 0,
            vk: vk as u8,
            vk_lr: vk as u8,
            scan: 0,
            ext,
        });
        if scan != 0 {
            key.scan = scan as u8;
        }
        key.ext = ext;
        key.vk_lr = match vk as u8 {
            VK_MENU => {
                if ext {
                    VK_RMENU
                } else {
                    VK_LMENU
                }
            }
            VK_CONTROL => {
                if ext {
                    VK_RCONTROL
                } else {
                    VK_LCONTROL
                }
            }
            VK_SHIFT => {
                if key.scan == 0x36 || ext {
                    VK_RSHIFT
                } else {
                    VK_LSHIFT
                }
            }
            _ => key.vk_lr,
        };
        key
    };
    let time = if time == 0 { tick_ms() } else { time };
    let was_down = async_down(key.vk_lr);
    let alt = async_down(VK_MENU);
    let sys = (alt || key.vk == VK_MENU) && !async_down(VK_CONTROL) || key.vk == VK_F10;
    let code = match (down, sys) {
        (true, false) => wm::KEYDOWN,
        (false, false) => wm::KEYUP,
        (true, true) => wm::SYSKEYDOWN,
        (false, true) => wm::SYSKEYUP,
    };
    let mut lp = 1u32 | (u32::from(key.scan) << 16);
    if key.ext {
        lp |= 1 << 24;
    }
    if alt {
        lp |= 1 << 29;
    }
    if was_down || !down {
        lp |= 1 << 30;
    }
    if !down {
        lp |= 1 << 31;
    }
    let injected = Injected {
        extra,
        no_coalesce: false,
        touchpad: false,
        vk: key.vk_lr as u32,
        scan: if unicode {
            scan as u32
        } else {
            key.scan as u32
        },
    };
    let focus = focus_window();
    let msg = MSG {
        hwnd: if focus != 0 { focus } else { active_window() },
        message: code,
        wparam: key.vk as usize,
        lparam: lp as i32 as isize,
        time,
        pt: cursor_screen(),
        l_private: 0,
    };
    record_last_input(time);
    if injected.suppressed(&msg) {
        return true;
    }
    set_async_key(&key, down);
    if !unicode {
        on_key_tooltip_dismiss(key.vk, down);
    }
    if down {
        crate::misc::win32u::ptp298::on_guest_key_activity(key.vk as u16);
    }
    crate::misc::gameinput::on_keyboard_changed();
    if !unicode {
        raw_keyboard_extra(&key, down, code, extra as u32);
        if down && !raw_nohotkeys_active() && !ext::keyboard_intercept_active(msg.hwnd)
            && !crate::misc::win32u::con294::console_key_reserved(msg.hwnd, key.vk, async_down(VK_MENU)) {
            let mods = (async_down(VK_MENU) as u32)
                | ((async_down(VK_CONTROL) as u32) << 1)
                | ((async_down(VK_SHIFT) as u32) << 2)
                | (((async_down(0x5b) || async_down(0x5c)) as u32) << 3);
            if misc::try_dispatch_hotkey(mods, key.vk as u32, was_down)
                || ext::try_dispatch_shell_hotkey(mods, key.vk as u32, was_down)
            {
                return true;
            }
        }
        if raw_nolegacy_active(1, 6) {
            return true;
        }
    }
    let chars = if !down {
        Vec::new()
    } else if unicode {
        vec![scan]
    } else if async_down(VK_CONTROL) && key.vk.is_ascii_uppercase() {
        vec![(key.vk & 0x1f) as u16]
    } else {
        keymap::us_char(key.vk as u32, shift_down(), caps_on())
            .into_iter()
            .collect()
    };
    injected.post(msg, chars);
    true
}

fn mouse_target(pt: POINT, wheel: bool) -> usize {
    let captured = capture_window();
    if captured != 0 {
        return captured;
    }
    if wheel && wheel_routing_mode() == 0 && focus_window() != 0 {
        return focus_window();
    }
    let under = unsafe { window::WindowFromPoint(pt) as usize };
    if wheel && under == 0 {
        return focus_window();
    }
    under
}

fn normalize(v: i32, origin: i32, extent: i32) -> i32 {
    origin.saturating_add(((v.clamp(0, 65535) as i64 * extent as i64) >> 16) as i32)
}

pub(crate) fn mouse(dx: i32, dy: i32, data: u32, flags: u32, time: u32, extra: usize) -> bool {
    mouse_inner(dx, dy, data, flags, time, extra, false)
}

pub(crate) fn touchpad_wheel(data: u32, horizontal: bool) -> bool {
    const WHEEL: u32 = 0x800;
    const HWHEEL: u32 = 0x1000;
    mouse_inner(0, 0, data, if horizontal { HWHEEL } else { WHEEL }, 0, 0, true)
}

fn mouse_inner(
    dx: i32,
    dy: i32,
    data: u32,
    flags: u32,
    time: u32,
    extra: usize,
    touchpad: bool,
) -> bool {
    if groups::injection_blocked() {
        set_error(err::ERROR_ACCESS_DENIED);
        return false;
    }
    const MOVE: u32 = 1;
    const XDOWN: u32 = 0x80;
    const XUP: u32 = 0x100;
    const WHEEL: u32 = 0x800;
    const HWHEEL: u32 = 0x1000;
    const NOCOALESCE: u32 = 0x2000;
    const VIRTUALDESK: u32 = 0x4000;
    const ABSOLUTE: u32 = 0x8000;
    if flags & (XDOWN | XUP) != 0 && (flags & (WHEEL | HWHEEL) != 0 || data & 3 == 0) {
        return false;
    }
    let time = if time == 0 { tick_ms() } else { time };
    let injected = Injected {
        extra,
        no_coalesce: flags & NOCOALESCE != 0,
        touchpad,
        vk: 0,
        scan: 0,
    };
    let mut pt = cursor_screen();
    record_last_input(time);
    let deliver = |pt: POINT, code: u32, high: usize, button: Option<(u8, bool)>| {
        let wheel = matches!(code, wm::MOUSEWHEEL | wm::MOUSEHWHEEL);
        let hwnd = mouse_target(pt, wheel);
        let local = if wheel {
            pt
        } else {
            client_of(hwnd, pt).unwrap_or(pt)
        };
        let mut msg = MSG {
            hwnd,
            message: code,
            wparam: (high & 0xffff) << 16,
            lparam: make_long(local.x, local.y),
            time,
            pt,
            l_private: 0,
        };
        if injected.suppressed(&msg) {
            return false;
        }
        if let Some((vk, down)) = button {
            set_async(vk, down);
        }
        if code == wm::MOUSEMOVE {
            cursor::set_cached_pos(pt);
            crate::misc::win32u::suppress293::on_guest_mouse_move();
            // Capture accepted packets before queue coalescing. For an
            // absolute input preserve sub-pixel device data if the original
            // coordinate still maps to the final, possibly clipped pixel.
            let absolute = if flags & ABSOLUTE != 0 {
                let screen = misc::virtual_screen();
                let requested = POINT {
                    x: normalize(dx, screen.left, screen.width()),
                    y: normalize(dy, screen.top, screen.height()),
                };
                (requested == pt && (flags & VIRTUALDESK != 0 || screen == super::super::monitor::primary_rect()))
                    .then_some(POINT { x: dx.clamp(0, 65535), y: dy.clamp(0, 65535) })
            } else {
                None
            };
            super::pointer::record_move(pt, time, extra, absolute);
        }
        crate::misc::gameinput::on_mouse_changed();
        msg.wparam |= mk_state();
        if !raw_nolegacy_active(1, 2) {
            injected.post(msg, Vec::new());
        }
        true
    };
    if flags & MOVE != 0 {
        let next = if flags & ABSOLUTE != 0 {
            let r = if flags & VIRTUALDESK != 0 {
                misc::virtual_screen()
            } else {
                crate::user32::monitor::primary_rect()
            };
            cursor::bound_guest_point(POINT {
                x: normalize(dx, r.left, r.width()),
                y: normalize(dy, r.top, r.height()),
            })
        } else {
            cursor::relative_guest_point(pt, dx, dy)
        };
        if deliver(next, wm::MOUSEMOVE, 0, None) {
            raw_mouse_extra(
                next.x.saturating_sub(pt.x),
                next.y.saturating_sub(pt.y),
                0,
                0,
                extra as u32,
            );
            pt = next;
        }
    }
    for (mask, button) in [
        (2, MouseButton::Left),
        (8, MouseButton::Right),
        (32, MouseButton::Middle),
        (XDOWN, MouseButton::X1),
        (XDOWN, MouseButton::X2),
    ] {
        for down in [true, false] {
            if flags & if down { mask } else { mask << 1 } == 0 {
                continue;
            }
            let (vk, pressed, released, code, high) = mouse_button_codes(button, down);
            if high != 0 && data & high as u32 == 0 {
                continue;
            }
            if deliver(pt, code, high, Some((vk, down))) {
                raw_mouse_extra(0, 0, if down { pressed } else { released }, 0, extra as u32);
            }
        }
    }
    for (mask, code, raw) in [
        (WHEEL, wm::MOUSEWHEEL, 0x0400),
        (HWHEEL, wm::MOUSEHWHEEL, 0x0800),
    ] {
        if flags & mask != 0 && deliver(pt, code, data as usize, None) {
            raw_mouse_extra(0, 0, raw, data as u16, extra as u32);
        }
    }
    true
}

pub(crate) unsafe fn send_input(count: u32, inputs: *const u8, size: i32) -> u32 {
    if groups::injection_blocked() {
        set_error(err::ERROR_ACCESS_DENIED);
        return 0;
    }
    if count == 0 || size != 40 {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    // Validate the Win64 array before dispatching any callback. The count
    // is a UINT, so the full 40-byte stride product fits a 64-bit usize.
    if inputs.is_null()
        || crate::kernel32::memory::inaccessible(inputs as usize, count as usize * 40, false)
            .is_some()
    {
        set_error(err::ERROR_NOACCESS);
        return 0;
    }
    for i in 0..count {
        let p = inputs.add(i as usize * 40);
        let dword = |offset| p.add(offset).cast::<u32>().read_unaligned();
        let ok = match dword(0) {
            0 => mouse(
                dword(8) as i32,
                dword(12) as i32,
                dword(16),
                dword(20),
                dword(24),
                p.add(32).cast::<usize>().read_unaligned(),
            ),
            1 => keyboard(
                p.add(8).cast::<u16>().read_unaligned(),
                p.add(10).cast::<u16>().read_unaligned(),
                dword(12),
                dword(16),
                p.add(24).cast::<usize>().read_unaligned(),
            ),
            2 => {
                set_error(err::ERROR_CALL_NOT_IMPLEMENTED);
                return 0;
            }
            _ => false,
        };
        if !ok {
            set_error(e::INVALID_PARAMETER);
            return i;
        }
    }
    count
}

/// Posts a synthesized mouse message (`WM_LBUTTONDOWN`, `WM_LBUTTONUP`, or
/// `WM_MOUSEMOVE`) promoted from an active pointer contact (`NtUserPromotePointer`)
/// with the Windows `MI_WP_SIGNATURE` extra-info tag (`0xFF515700 | pen/touch | id`).
pub(crate) fn post_promoted_pointer_mouse(
    target: usize,
    pointer_flags: u32,
    kind: u32,
    screen_pt: POINT,
    pointer_id: u32,
) -> BOOL {
    const POINTER_FLAG_INCONTACT: u32 = 0x0000_0004;
    const POINTER_FLAG_DOWN: u32 = 0x0001_0000;
    const POINTER_FLAG_UP: u32 = 0x0004_0000;
    const PT_TOUCH: u32 = 2;
    const MI_WP_SIGNATURE: usize = 0xFF51_5700;
    const MK_LBUTTON: usize = 0x0001;

    if target == 0 || !window::exists(target) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    let local = client_of(target, screen_pt).unwrap_or(screen_pt);
    let (code, button_mask) = if pointer_flags & POINTER_FLAG_DOWN != 0 {
        (wm::LBUTTONDOWN, MK_LBUTTON)
    } else if pointer_flags & POINTER_FLAG_UP != 0 {
        (wm::LBUTTONUP, 0)
    } else {
        (
            wm::MOUSEMOVE,
            if pointer_flags & POINTER_FLAG_INCONTACT != 0 {
                MK_LBUTTON
            } else {
                0
            },
        )
    };
    let touch_bit = if kind == PT_TOUCH { 0x80usize } else { 0 };
    let extra = MI_WP_SIGNATURE | touch_bit | ((pointer_id as usize) & 0x7F);
    let time = tick_ms();
    record_last_input(time);
    let msg = MSG {
        hwnd: target,
        message: code,
        wparam: button_mask | mk_state(),
        lparam: make_long(local.x, local.y),
        time,
        pt: screen_pt,
        l_private: 0,
    };
    let injected = Injected {
        extra,
        no_coalesce: true,
        touchpad: false,
        vk: 0,
        scan: 0,
    };
    injected.post(msg, Vec::new());
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;

    fn virtual_window() -> HWND {
        window::create_virtual_dialog_hwnd(
            "SendInputGuestOnly",
            "",
            0,
            crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
        ) as HWND
    }

    unsafe fn take(hwnd: HWND, code: u32) -> MSG {
        let mut msg = MSG::default();
        assert_eq!(
            message::PeekMessageW(&mut msg, hwnd, code, code, message::PM_REMOVE),
            TRUE
        );
        assert_eq!(msg.message, code);
        msg
    }

    #[test]
    fn unaligned_input_preserves_unicode_metadata_and_injected_hook_flags() {
        static HOOK_INFO: Mutex<Option<misc::KBDLLHOOKSTRUCT>> = Mutex::new(None);
        unsafe extern "win64" fn hook(_: i32, _: usize, lp: isize) -> isize {
            let data = (lp as *const misc::KBDLLHOOKSTRUCT).read_unaligned();
            *HOOK_INFO.lock().unwrap() = Some(data);
            (data.vk_code == b'X' as u32) as isize
        }
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let hwnd = virtual_window();
            let old_focus = set_focus(hwnd as usize);
            let address = hook as *const () as usize;
            crate::register_native_va(address as u64, address);
            let handle =
                misc::SetWindowsHookExW(misc::WH_KEYBOARD_LL, address, std::ptr::null_mut(), 0);
            assert_ne!(handle, 0);
            let mut bytes = [0u8; 81];
            let p = bytes.as_mut_ptr().add(1);
            let extra = 0x1122334455667788usize;
            for (i, flags) in [KEYEVENTF_UNICODE, KEYEVENTF_UNICODE | KEYEVENTF_KEYUP]
                .into_iter()
                .enumerate()
            {
                let input = p.add(i * 40);
                input.cast::<u32>().write_unaligned(1);
                input.add(10).cast::<u16>().write_unaligned(0x96ea);
                input.add(12).cast::<u32>().write_unaligned(flags);
                input.add(16).cast::<u32>().write_unaligned(12345);
                input.add(24).cast::<usize>().write_unaligned(extra);
            }
            assert_eq!(misc::SendInput(2, p, 40), 2);
            let info = HOOK_INFO.lock().unwrap().unwrap();
            assert_eq!(
                (info.vk_code, info.scan_code, info.time, info.dw_extra_info),
                (0xe7, 0x96ea, 12345, extra)
            );
            assert_eq!(info.flags & 0x90, 0x90);
            let down = take(hwnd, wm::KEYDOWN);
            assert_eq!((down.wparam, down.time), (VK_PACKET as usize, 12345));
            assert_eq!(message::GetMessageExtraInfo() as usize, extra);
            assert_eq!(message::TranslateMessage(&down), TRUE);
            assert_eq!(take(hwnd, wm::CHAR).wparam, 0x96ea);
            assert_eq!(take(hwnd, wm::KEYUP).wparam, VK_PACKET as usize);
            misc::keybd_event(b'X', 0x2d, 0, extra);
            assert!(!async_down(b'X'));
            assert_eq!(misc::UnhookWindowsHookEx(handle), TRUE);
            // The first packet is valid. An unknown second type reports the
            // accepted prefix and does not erase the queued scan-code event.
            p.add(10).cast::<u16>().write_unaligned(0x1e);
            p.add(12).cast::<u32>().write_unaligned(KEYEVENTF_SCANCODE);
            p.add(40).cast::<u32>().write_unaligned(0xdeadbeef);
            assert_eq!(misc::SendInput(2, p, 40), 1);
            assert!(async_down(b'A'));
            assert_eq!(take(hwnd, wm::KEYDOWN).wparam, b'A' as usize);
            misc::keybd_event(b'A', 0x1e, KEYEVENTF_KEYUP, 0);
            assert_eq!(take(hwnd, wm::KEYUP).wparam, b'A' as usize);
            assert!(!async_down(b'A'));
            assert_eq!(misc::SendInput(1, std::ptr::null(), 40), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(misc::SendInput(1, (usize::MAX - 3) as *const u8, 40), 0);
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);
            assert_eq!(misc::SendInput(1, p, 28), 0);
            assert_eq!(crate::teb::last_error(), e::INVALID_PARAMETER);
            set_focus(old_focus);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
        })
        .join()
        .unwrap();
    }

    #[test]
    fn mouse_packets_obey_capture_coalescing_buttons_and_wheel_direction() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        assert!(!crate::macos::active());
        std::thread::spawn(|| unsafe {
            let old_pt = cursor_screen();
            let hwnd = virtual_window();
            SetCapture(hwnd);
            mouse(1, 0, 0, 0x2001, 100, 0x55);
            mouse(1, 0, 0, 0x2001, 101, 0x66);
            assert_eq!(take(hwnd, wm::MOUSEMOVE).time, 100);
            assert_eq!(message::GetMessageExtraInfo(), 0x55);
            assert_eq!(take(hwnd, wm::MOUSEMOVE).time, 101);
            misc::mouse_event(2 | 4, 0, 0, 0, 0x44);
            assert_eq!(take(hwnd, wm::LBUTTONDOWN).wparam & 1, 1);
            assert_eq!(take(hwnd, wm::LBUTTONUP).wparam & 1, 0);
            misc::mouse_event(0x0800, 0, 0, (-120i32) as u32, 0);
            assert_eq!((take(hwnd, wm::MOUSEWHEEL).wparam >> 16) as i16, -120);
            assert!(!mouse(0, 0, 1, 0x80 | 0x0800, 0, 0));
            assert_eq!(ReleaseCapture(), TRUE);
            cursor::set_cached_pos(old_pt);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
        })
        .join()
        .unwrap();
    }
}
