//! Input provenance and guest mouse settings. Adapted from Wine 12.0-rc2
//! dlls/win32u/message.c, Copyright 2001 Alexandre Julliard and 2008
//! Maarten Lankhorst. SPDX-License-Identifier: LGPL-2.1-or-later

use super::*;
use crate::user32::misc;
use std::cell::Cell;

const IMDT_KEYBOARD: u32 = 1;
const IMDT_MOUSE: u32 = 2;
const IMDT_TOUCHPAD: u32 = 16;
const IMO_HARDWARE: u32 = 1;
const IMO_INJECTED: u32 = 2;
const IMO_SYSTEM: u32 = 4;

thread_local! {
    static SOURCE: Cell<[u32; 2]> = const { Cell::new([0, 0]) };
    static TOUCHPAD_WHEEL: Cell<bool> = const { Cell::new(false) };
}

// AppKit posts to the owning Windows queue. Stamp the physical origin here
// and apply the consumer's thread registration only when it reads the source.
#[cfg(any(target_os = "macos", test))]
pub(crate) fn with_touchpad_wheel(trackpad: bool, send: impl FnOnce()) {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            TOUCHPAD_WHEEL.set(self.0);
        }
    }
    let _restore = Restore(TOUCHPAD_WHEEL.replace(trackpad));
    send();
}

pub(crate) fn in_touchpad_wheel() -> bool {
    TOUCHPAD_WHEEL.get()
}

pub unsafe extern "win64" fn GetCurrentInputMessageSource(out: *mut u32) -> BOOL {
    if out.is_null()
        || crate::kernel32::memory::inaccessible(out as usize, 8, true).is_some()
        || crate::heap::size(out.cast()).is_some_and(|n| n < 8)
    {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let mut source = SOURCE.get();
    if source[0] == IMDT_TOUCHPAD && !crate::misc::win32u::touchpad_thread() {
        source[0] = IMDT_MOUSE;
    }
    out.cast::<[u32; 2]>().write_unaligned(source);
    TRUE
}

/// A nested synchronous message cannot acquire the provenance of the input
/// packet that caused it to be sent. Restore it on return, including unwind.
pub(super) struct SourceScope(Option<[u32; 2]>);

impl SourceScope {
    pub(super) fn enter(source: [u32; 2]) -> Self {
        Self(Some(SOURCE.replace(source)))
    }

    pub(super) fn accept(mut self) {
        self.0 = None;
    }
}

impl Drop for SourceScope {
    fn drop(&mut self) {
        if let Some(source) = self.0 {
            SOURCE.set(source);
        }
    }
}

#[derive(Clone)]
pub(super) struct QueuedInput {
    pub(super) packet: InputMsg,
    pub(super) source: [u32; 2],
    pub(super) frame: Option<Arc<crate::user32::input::touch::Frame>>,
    /// `QMSG+0x64 & 0x40`: true iff this `WM_POINTER*` message was reassigned
    /// to this queue by input delegation (rather than posted directly).
    pub(super) from_delegation: bool,
    swap: bool,
    double_click: bool,
}

impl QueuedInput {
    pub(super) fn new(packet: InputMsg, system: bool) -> Self {
        let code = packet.msg.message;
        let device = match code {
            wm::KEYFIRST..=wm::KEYLAST => IMDT_KEYBOARD,
            wm::MOUSEWHEEL | wm::MOUSEHWHEEL
                if packet
                    .injected
                    .map_or_else(|| TOUCHPAD_WHEEL.get(), |inj| inj.touchpad) =>
            {
                IMDT_TOUCHPAD
            }
            wm::MOUSEFIRST..=wm::MOUSELAST => IMDT_MOUSE,
            _ => 0,
        };
        let source = if system {
            [0, IMO_SYSTEM]
        } else if device == 0 {
            [0, 0]
        } else {
            [
                device,
                if packet.injected.is_some() {
                    IMO_INJECTED
                } else {
                    IMO_HARDWARE
                },
            ]
        };
        // Do not look up windows from scan(), which holds the kernel wait lock.
        let double_click = is_down(code)
            && window::get(packet.msg.hwnd).is_some_and(|w| {
                w.class.style.load(std::sync::atomic::Ordering::Relaxed) & class::CS_DBLCLKS != 0
            });
        Self {
            packet,
            source,
            frame: None,
            from_delegation: false,
            swap: matches!(device, IMDT_MOUSE | IMDT_TOUCHPAD) && misc::swapped_buttons(),
            double_click,
        }
    }

    pub(super) fn logical(&self, last: Option<MSG>) -> MSG {
        // Preserve the physical event for raw input, WH_MOUSE_LL and async
        // key state. Only the legacy message and MK_* state are swapped.
        let mut m = self.packet.msg;
        if self.swap {
            m.message = match m.message {
                wm::LBUTTONDOWN => wm::RBUTTONDOWN,
                wm::LBUTTONUP => wm::RBUTTONUP,
                wm::RBUTTONDOWN => wm::LBUTTONDOWN,
                wm::RBUTTONUP => wm::LBUTTONUP,
                other => other,
            };
            m.wparam = (m.wparam & !3) | ((m.wparam & 1) << 1) | ((m.wparam & 2) >> 1);
        }
        if self.double_click
            && last.is_some_and(|prev| {
                prev.message == m.message
                    && prev.hwnd == m.hwnd
                    && prev.wparam == m.wparam
                    && m.time.wrapping_sub(prev.time) < misc::double_click_time()
                    && m.pt.x.abs_diff(prev.pt.x) < misc::DOUBLE_CLICK_SIZE / 2
                    && m.pt.y.abs_diff(prev.pt.y) < misc::DOUBLE_CLICK_SIZE / 2
            })
        {
            m.message += wm::LBUTTONDBLCLK - wm::LBUTTONDOWN;
        }
        m
    }
}

fn is_down(msg: u32) -> bool {
    matches!(
        msg,
        wm::LBUTTONDOWN | wm::RBUTTONDOWN | wm::MBUTTONDOWN | wm::XBUTTONDOWN
    )
}

pub(super) fn update_click(last: &mut Option<MSG>, m: MSG) {
    if is_down(m.message) {
        *last = Some(m);
    } else if matches!(
        m.message,
        wm::LBUTTONDBLCLK | wm::RBUTTONDBLCLK | wm::MBUTTONDBLCLK | wm::XBUTTONDBLCLK
    ) {
        *last = None;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn trackpad_source_is_decided_by_the_reader_and_nested_opt_in() {
        use crate::misc::win32u::NtUserRegisterTouchPadCapable as register;
        let wheel = || QueuedInput::new(InputMsg {
            msg: MSG { message: wm::MOUSEWHEEL, ..Default::default() },
            ..Default::default()
        }, false).source;
        let mut captured = [0, 0];
        with_touchpad_wheel(true, || {
            assert!(in_touchpad_wheel());
            captured = wheel();
        });
        assert!(!in_touchpad_wheel());
        assert_eq!(captured, [IMDT_TOUCHPAD, IMO_HARDWARE]);
        assert_eq!(wheel(), [IMDT_MOUSE, IMO_HARDWARE]);
        let _source = SourceScope::enter(captured);
        let read = || unsafe {
            let mut out = [0, 0];
            assert_eq!(GetCurrentInputMessageSource(out.as_mut_ptr()), TRUE);
            out
        };
        unsafe {
            assert_eq!(read(), [IMDT_MOUSE, IMO_HARDWARE]);
            assert_eq!(register(TRUE), TRUE);
            assert_eq!(register(TRUE), TRUE);
            assert_eq!(read(), captured);
            assert_eq!(register(FALSE), TRUE);
            assert_eq!(read(), captured);
            assert_eq!(register(FALSE), TRUE);
            assert_eq!(read(), [IMDT_MOUSE, IMO_HARDWARE]);
            assert_eq!(register(FALSE), FALSE);
        }
    }

    #[test]
    fn swapped_clicks_filter_on_logical_code_and_commit_only_on_remove() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        unsafe {
            let old_swap = misc::SwapMouseButton(TRUE);
            let old_ms = window::GetDoubleClickTime();
            assert_eq!(misc::SwapMouseButton(TRUE), TRUE);
            assert_eq!(misc::GetSystemMetrics(23), 1);
            assert_eq!(misc::SetDoubleClickTime(u32::MAX), TRUE);
            assert_eq!(window::GetDoubleClickTime(), 5000);
            assert_eq!(misc::SetDoubleClickTime(0), TRUE);
            assert_eq!(window::GetDoubleClickTime(), 500);
            assert_eq!(misc::SetDoubleClickTime(100), TRUE);
            let hwnd = window::create_virtual_dialog_hwnd(
                "GuestMouseSettingsTest",
                "",
                0,
                WNDPROC_HANDLE_DEF_WINDOW_W,
            );
            let window = window::get(hwnd).unwrap();
            let old_style = window
                .class
                .style
                .fetch_or(class::CS_DBLCLKS, Ordering::Relaxed);
            let packet = |time, x| {
                QueuedInput::new(
                    InputMsg {
                        msg: MSG {
                            hwnd,
                            message: wm::LBUTTONDOWN,
                            wparam: 0x0001,
                            pt: POINT { x, y: 99 },
                            time,
                            ..MSG::default()
                        },
                        ..InputMsg::default()
                    },
                    false,
                )
            };
            let mut q = QState::default();
            q.input.push_back(packet(u32::MAX - 30, 50));
            q.input.push_back(packet(30, 51));
            q.input.push_back(packet(40, 50));
            let filter = |msg| super::super::filter631::PreparedFilter::prepare(Filter {
                hwnd,
                min: msg,
                max: msg,
                kinds: QS_MOUSEBUTTON,
            });
            assert!(scan(&mut q, &filter(wm::LBUTTONDOWN), false).is_none());
            let Some(Found::Input(raw, m)) = scan(&mut q, &filter(wm::RBUTTONDOWN), true) else {
                panic!("logical mouse message missing");
            };
            assert_eq!((m.message, m.wparam), (wm::RBUTTONDOWN, 2));
            assert_eq!(
                (raw.packet.msg.message, raw.packet.msg.wparam),
                (wm::LBUTTONDOWN, 1)
            );
            let dbl = filter(wm::RBUTTONDBLCLK);
            for remove in [false, false, true] {
                assert!(matches!(
                    scan(&mut q, &dbl, remove),
                    Some(Found::Input(
                        _,
                        MSG {
                            message: wm::RBUTTONDBLCLK,
                            time: 30,
                            ..
                        }
                    ))
                ));
            }
            assert_eq!(q.input.len(), 1);
            assert!(q.last_click.is_none());
            assert!(scan(&mut q, &dbl, false).is_none());
            let first = packet(20, 50).logical(None);
            assert_eq!(
                packet(120, 50).logical(Some(first)).message,
                wm::RBUTTONDOWN
            );
            assert_eq!(packet(30, 52).logical(Some(first)).message, wm::RBUTTONDOWN);
            window.class.style.store(old_style, Ordering::Relaxed);
            assert_eq!(window::DestroyWindow(hwnd as HWND), TRUE);
            assert_eq!(misc::SwapMouseButton(old_swap), TRUE);
            assert_eq!(misc::SetDoubleClickTime(old_ms), TRUE);
        }
    }

    #[test]
    fn input_source_nested_sends_and_gui_thread_conversion() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
        unsafe extern "win64" fn proc(_: HWND, _: u32, _: WPARAM, _: LPARAM) -> LRESULT {
            let source = SOURCE.get();
            ((source[0] as LRESULT) << 16) | source[1] as LRESULT
        }
        std::thread::spawn(|| unsafe {
            for (name, f) in [
                (
                    "GetCurrentInputMessageSource",
                    GetCurrentInputMessageSource as *const (),
                ),
                ("IsGUIThread", IsGUIThread as *const ()),
                ("IsHungAppWindow", IsHungAppWindow as *const ()),
                ("SetDoubleClickTime", misc::SetDoubleClickTime as *const ()),
                ("SwapMouseButton", misc::SwapMouseButton as *const ()),
            ] {
                assert_eq!(crate::lookup("user32.dll", name), Some(f), "{name}");
            }
            assert_eq!(IsGUIThread(FALSE), FALSE);
            assert_eq!(IsGUIThread(TRUE), TRUE);
            assert_eq!(IsGUIThread(FALSE), TRUE);
            let hwnd = window::create_virtual_dialog_hwnd(
                "GuestInputSourceTest",
                "",
                0,
                register_typed_host_wndproc(proc),
            ) as HWND;
            let q = current_queue();
            let mut bytes = [0xfdu8; 10];
            let out = bytes.as_mut_ptr().add(1).cast::<u32>();
            let source = || {
                assert_eq!(GetCurrentInputMessageSource(out), TRUE);
                out.cast::<[u32; 2]>().read_unaligned()
            };
            assert_eq!(source(), [0, 0]);
            assert_eq!(IsHungAppWindow(hwnd), FALSE);
            {
                let _waiting = q.input_wait();
                q.last_pump.store(0, Ordering::Release);
                assert_eq!(IsHungAppWindow(hwnd), FALSE);
            }
            assert_eq!(IsHungAppWindow(hwnd), FALSE);
            let mut msg = MSG::default();
            for (code, system, expected) in [
                (wm::KEYDOWN, false, [IMDT_KEYBOARD, IMO_HARDWARE]),
                (wm::MOUSEMOVE, false, [IMDT_MOUSE, IMO_HARDWARE]),
                (wm::MOUSEMOVE, true, [0, IMO_SYSTEM]),
            ] {
                q.post_input_with_source(
                    InputMsg {
                        msg: MSG {
                            hwnd: hwnd as usize,
                            message: code,
                            ..MSG::default()
                        },
                        ll_checked: true,
                        ..InputMsg::default()
                    },
                    system,
                );
                // Inspect without consuming global keyboard or pointer state.
                assert_eq!(PeekMessageW(&mut msg, hwnd, code, code, PM_NOREMOVE), TRUE);
                assert_eq!(source(), expected);
                assert_eq!(SendMessageW(hwnd, wm::USER, 0, 0), 0);
                assert_eq!(source(), expected);
                q.purge_window(hwnd as usize);
            }
            assert_eq!(PostMessageW(hwnd, wm::USER, 1, 2), TRUE);
            assert_eq!(
                PeekMessageW(&mut msg, hwnd, wm::USER, wm::USER, PM_REMOVE),
                TRUE
            );
            assert_eq!(source(), [0, 0]);
            assert_eq!((bytes[0], bytes[9]), (0xfd, 0xfd));
            assert_eq!(GetCurrentInputMessageSource(std::ptr::null_mut()), FALSE);
            assert_eq!(window::DestroyWindow(hwnd), TRUE);
            assert_eq!(IsHungAppWindow(hwnd), FALSE);
            assert_eq!(crate::teb::last_error(), e::INVALID_WINDOW_HANDLE);
        })
        .join()
        .unwrap();
    }
}
