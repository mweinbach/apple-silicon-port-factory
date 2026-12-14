use super::*;
use crate::user32::{class, input, ws, TEST_SERIAL, WNDPROC_HANDLE_DEF_WINDOW_W};
use std::ptr::{null, null_mut};

struct Window(HWND, Vec<u16>);
impl Drop for Window {
    fn drop(&mut self) {
        unsafe {
            window::DestroyWindow(self.0);
            class::UnregisterClassW(self.1.as_ptr(), null_mut());
        }
    }
}

pub(super) fn fixture(name: &'static str, test: impl FnOnce(HWND) + Send + 'static) {
    let _guard = TEST_SERIAL.lock().unwrap_or_else(|p| p.into_inner());
    std::thread::spawn(move || unsafe {
        assert!(!crate::macos::active());
        let atom = class::register(class::ClassDesc {
            name: name.to_owned(),
            style: 0,
            wndproc: WNDPROC_HANDLE_DEF_WINDOW_W,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            icon_sm: 0,
            cursor: 0,
            background: 0,
            menu_name: 0,
            unicode: true,
        });
        assert_ne!(atom, 0);
        let name = crate::strings::to_wide_z(name);
        let h = window::CreateWindowExW(
            0,
            name.as_ptr(),
            null(),
            ws::POPUP | ws::VISIBLE,
            20,
            20,
            400,
            300,
            null_mut(),
            0,
            null_mut(),
            null_mut(),
        );
        assert!(!h.is_null());
        let _window = Window(h, name);
        assert_eq!(window::WindowFromPoint(POINT { x: 55, y: 65 }), h);
        test(h);
        accept(None);
    })
    .join()
    .unwrap();
}

fn touch(id: u32, x: i32, flags: u32) -> Touch {
    let mut t: Touch = unsafe { std::mem::zeroed() };
    t.pointer.kind = PT_TOUCH;
    t.pointer.id = id;
    t.pointer.flags = flags;
    t.pointer.pixel = POINT { x, y: 65 };
    t.mask = 7;
    t.area = RECT::new(x - 2, 62, x + 2, 68);
    t.pressure = 400;
    t.orientation = 120;
    t
}

pub(super) unsafe fn peek(h: HWND, id: u32) -> MSG {
    let mut m = MSG::default();
    assert_eq!(
        message::PeekMessageW(&mut m, h, id, id, message::PM_REMOVE),
        TRUE,
        "{id:#x}"
    );
    assert_eq!(m.message, id);
    m
}

#[test]
fn contact_signatures_and_exports() {
    macro_rules! bound {
        ($name:ident($($arg:ty),*) -> $ret:ty) => {{
            let p: unsafe extern "win64" fn($($arg),*) -> $ret = $name;
            assert_eq!(crate::lookup("user32.dll", stringify!($name)), Some(p as *const ()));
        }};
    }
    bound!(CreateSyntheticPointerDevice(u32,u32,u32) -> usize);
    bound!(DestroySyntheticPointerDevice(usize) -> ());
    bound!(InjectSyntheticPointerInput(usize, *const u8, u32) -> BOOL);
    bound!(InitializeTouchInjection(u32,u32) -> BOOL);
    bound!(InjectTouchInput(u32, *const u8) -> BOOL);
    bound!(GetPointerFrameTouchInfoHistory(u32, *mut u32, *mut u32, *mut u8) -> BOOL);
    bound!(GetPointerFramePenInfoHistory(u32, *mut u32, *mut u32, *mut u8) -> BOOL);
    bound!(GetPointerFrameTouchInfo(u32, *mut u32, *mut u8) -> BOOL);
    bound!(GetPointerFramePenInfo(u32, *mut u32, *mut u8) -> BOOL);
    bound!(GetPointerTouchInfoHistory(u32, *mut u32, *mut u8) -> BOOL);
    bound!(GetPointerPenInfoHistory(u32, *mut u32, *mut u8) -> BOOL);
    bound!(GetPointerTouchInfo(u32, *mut u8) -> BOOL);
    bound!(GetPointerPenInfo(u32, *mut u8) -> BOOL);
    bound!(RegisterTouchWindow(HWND,u32) -> BOOL);
    bound!(UnregisterTouchWindow(HWND) -> BOOL);
    bound!(IsTouchWindow(HWND, *mut u32) -> BOOL);
    bound!(CloseTouchInputHandle(usize) -> BOOL);
    bound!(GetTouchInputInfo(usize, u32, *mut u8, i32) -> BOOL);
    bound!(SetGestureConfig(HWND, u32, u32, *const u8, u32) -> BOOL);
    bound!(GetGestureConfig(HWND, u32, u32, *mut u32, *mut u8, u32) -> BOOL);
    bound!(CloseGestureInfoHandle(usize) -> BOOL);
    bound!(GetGestureInfo(usize, *mut u8) -> BOOL);
}

#[test]
fn injected_contacts_keep_per_window_frames_and_unaligned_history() {
    fixture("TouchFrameTest", |h| unsafe {
        assert_eq!(InitializeTouchInjection(0, 3), FALSE);
        assert_eq!(InitializeTouchInjection(257, 1), FALSE);
        assert_eq!(InitializeTouchInjection(2, 2), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        assert_eq!(InitializeTouchInjection(2, 3), TRUE);
        let mut samples = [
            touch(0, 55, DOWN | IN_CONTACT | IN_RANGE),
            touch(1, 80, DOWN | IN_CONTACT | IN_RANGE),
        ];
        let mut input = [0u8; 290];
        let raw = input.as_mut_ptr().add(1);
        raw.cast::<[Touch; 2]>().write_unaligned(samples);
        assert_eq!(InjectTouchInput(2, raw), TRUE);
        assert_eq!(InjectTouchInput(2, raw), FALSE); // duplicate DOWN
        assert_eq!(
            message::GetQueueStatus(message::QS_POINTER) >> 16,
            message::QS_POINTER
        );
        let m = peek(h, WM_POINTERDOWN);
        let id = m.wparam as u16 as u32;
        assert!(id > 1);
        let mut kind = 0;
        assert_eq!(input::GetPointerType(id, &mut kind), TRUE);
        assert_eq!(kind, PT_TOUCH);
        let mut source = [0u32; 2];
        assert_eq!(
            message::GetCurrentInputMessageSource(source.as_mut_ptr()),
            TRUE
        );
        assert_eq!(source, [4, 2]);
        let (mut rows, mut n) = (0, 0);
        assert_eq!(
            GetPointerFrameTouchInfoHistory(id, &mut rows, &mut n, null_mut()),
            TRUE
        );
        assert_eq!((rows, n), (1, 2));
        let mut out = [0xa5u8; 290];
        let p = out.as_mut_ptr().add(1);
        assert_eq!(
            GetPointerFrameTouchInfoHistory(id, &mut rows, &mut n, p),
            TRUE
        );
        let [a, b] = p.cast::<[Touch; 2]>().read_unaligned();
        assert_eq!(
            (a.pointer.id, a.pointer.target, a.pointer.pixel.x),
            (id, h as usize, 55)
        );
        assert_eq!(
            (a.pressure, a.orientation, a.raw),
            (400, 120, samples[0].area)
        );
        assert_ne!(a.pointer.id, b.pointer.id);
        assert_eq!(a.pointer.frame, b.pointer.frame);
        assert_eq!(b.pointer.pixel.x, 80);
        assert_eq!((out[0], out[289]), (0xa5, 0xa5));
        assert_eq!(GetPointerPenInfo(id, p), FALSE);
        assert_eq!(input::GetPointerFrameInfo(id, &mut n, p), TRUE);
        assert_eq!(p.cast::<PointerInfo>().read_unaligned().id, id);
        let second = peek(h, WM_POINTERDOWN).wparam as u16 as u32;
        assert_eq!(second, b.pointer.id);

        for sample in &mut samples {
            sample.pointer.flags = UPDATE | IN_RANGE | IN_CONTACT;
            sample.pointer.pixel.x += 1;
        }
        assert_eq!(InjectTouchInput(1, samples.as_ptr().cast()), FALSE);
        assert_eq!(InjectTouchInput(2, samples.as_ptr().cast()), TRUE);
        let moved = peek(h, WM_POINTERUPDATE);
        assert_eq!(moved.wparam as u16 as u32, id);
        assert_eq!(GetPointerTouchInfo(id, p), TRUE);
        assert_eq!(p.cast::<Touch>().read_unaligned().pointer.pixel.x, 56);
        for sample in &mut samples {
            sample.pointer.flags = UP;
        }
        samples[0].pointer.pixel.x += 1;
        assert_eq!(InjectTouchInput(2, samples.as_ptr().cast()), FALSE);
        // The second update is pending ahead of both cancellation messages.
        // An unrelated ID must not change that queue.
        let skip = crate::misc::win32u::NtUserDiscardPointerFrameMessages;
        assert_eq!(skip(u32::MAX), FALSE);
        assert_eq!(skip(id), TRUE);
        assert_eq!(skip(id), TRUE);
        assert_eq!(GetPointerTouchInfo(id, p), TRUE);
        assert_eq!(p.cast::<Touch>().read_unaligned().pointer.pixel.x, 56);
        let mut check = MSG::default();
        assert_eq!(
            message::PeekMessageW(&mut check, h, WM_POINTERUPDATE, WM_POINTERUPDATE, 0),
            FALSE
        );
        let canceled = peek(h, WM_POINTERUP);
        assert_ne!(canceled.wparam & ((CANCELED as usize) << 16), 0);
        assert_eq!(canceled.pt.x, 56);
        assert_eq!(InitializeTouchInjection(1, 3), TRUE);
    });
}

#[test]
fn registered_touch_packets_and_pan_have_real_lifetimes() {
    fixture("TouchPacketTest", |h| unsafe {
        assert_eq!(InitializeTouchInjection(1, 3), TRUE);
        assert_eq!(RegisterTouchHitTestingWindow(h, 1), TRUE);
        assert_eq!(RegisterTouchHitTestingWindow(h, 3), FALSE);
        assert_eq!(config::hit_receiver(h as usize), Some(h as usize));
        assert_eq!(RegisterTouchHitTestingWindow(h, 0), TRUE);
        assert_eq!(config::hit_receiver(h as usize), None);
        assert_eq!(RegisterTouchWindow(h, 4), FALSE);
        assert_eq!(RegisterTouchWindow(h, 3), TRUE);
        let mut flags = 0;
        assert_eq!(IsTouchWindow(h, &mut flags), TRUE);
        assert_eq!(flags, 3);
        let id = h as usize;
        let denied = std::thread::spawn(move || {
            let ok = UnregisterTouchWindow(id as HWND);
            (ok, crate::teb::last_error())
        })
        .join()
        .unwrap();
        assert_eq!(denied, (FALSE, err::ERROR_ACCESS_DENIED));
        let down = touch(1, 55, DOWN | IN_CONTACT | IN_RANGE);
        let up = touch(1, 55, UP);
        assert_eq!(InjectTouchInput(1, (&down as *const Touch).cast()), TRUE);
        let packet = peek(h, WM_TOUCH);
        assert_eq!(packet.wparam, 1);
        let token = packet.lparam as usize;
        let mut output = [0xabu8; 58];
        let ptr = output.as_mut_ptr().add(1);
        assert_eq!(GetTouchInputInfo(token, 1, ptr, 44), FALSE);
        assert_eq!(GetTouchInputInfo(token, 1, ptr, 48), TRUE);
        assert_eq!(ptr.cast::<[i32; 2]>().read_unaligned(), [5500, 6500]);
        assert_eq!(ptr.add(40).cast::<[u32; 2]>().read_unaligned(), [400, 600]);
        assert_eq!(CloseGestureInfoHandle(token), FALSE);
        assert_eq!(message::PostMessageA(h, WM_TOUCH, 1, packet.lparam), TRUE);
        assert_eq!(GetTouchInputInfo(token, 1, ptr, 48), FALSE);
        assert_eq!(message::PostMessageW(h, WM_TOUCH, 1, packet.lparam), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        let forwarded = peek(h, WM_TOUCH);
        assert_ne!(forwarded.lparam, packet.lparam);
        output.fill(0xab);
        let ptr = output.as_mut_ptr().add(1);
        assert_eq!(
            GetTouchInputInfo(forwarded.lparam as usize, 1, ptr, 48),
            TRUE
        );
        assert_eq!(ptr.cast::<[i32; 2]>().read_unaligned(), [5500, 6500]);
        assert_eq!(CloseTouchInputHandle(forwarded.lparam as usize), TRUE);
        assert_eq!(
            GetTouchInputInfo(forwarded.lparam as usize, 1, ptr, 48),
            FALSE
        );
        assert_eq!(InjectTouchInput(1, (&up as *const Touch).cast()), TRUE);
        let up_packet = peek(h, WM_TOUCH);
        let mut result = 123;
        assert_eq!(
            message::SendMessageTimeoutA(h, WM_TOUCH, 1, up_packet.lparam, 0, 500, &mut result),
            1
        );
        assert_eq!(result, 0);
        assert_eq!(CloseTouchInputHandle(up_packet.lparam as usize), FALSE);
        assert_eq!(UnregisterTouchWindow(h), TRUE);
        assert_eq!(IsTouchWindow(h, &mut flags), FALSE);
        assert_eq!(flags, 0);

        let mut config = [4u32, 6, 8];
        assert_eq!(SetGestureConfig(h, 0, 1, config.as_ptr().cast(), 11), FALSE);
        assert_eq!(SetGestureConfig(h, 0, 1, config.as_ptr().cast(), 12), TRUE);
        let invalid = [4u32, 1, 0, 5, 1, 1];
        assert_eq!(
            SetGestureConfig(h, 0, 2, invalid.as_ptr().cast(), 12),
            FALSE
        );
        config[1] = 0;
        let mut count = 1;
        assert_eq!(
            GetGestureConfig(h, 0, 1, &mut count, config.as_mut_ptr().cast(), 12),
            TRUE
        );
        assert_eq!(config, [4, 6, 8]);
        assert_eq!(InjectTouchInput(1, (&down as *const Touch).cast()), TRUE);
        assert_eq!(InjectTouchInput(1, (&up as *const Touch).cast()), TRUE);
        for expected in [1, 4, 4, 2] {
            let m = peek(h, WM_GESTURE);
            let hgesture = m.lparam as usize;
            ptr.cast::<u32>().write_unaligned(56);
            assert_eq!(GetGestureInfo(hgesture, ptr), TRUE);
            assert_eq!(ptr.add(8).cast::<u32>().read_unaligned(), expected);
            assert_eq!(ptr.add(16).cast::<usize>().read_unaligned(), h as usize);
            let mut extra = 0x72;
            assert_eq!(GetGestureExtraArgs(hgesture, 0, std::ptr::null_mut()), TRUE);
            assert_eq!(GetGestureExtraArgs(hgesture, 1, &mut extra), FALSE);
            assert_eq!(extra, 0x72);
            assert_eq!(CloseGestureInfoHandle(hgesture), TRUE);
            assert_eq!(GetGestureExtraArgs(hgesture, 0, std::ptr::null_mut()), FALSE);
            assert_eq!(CloseGestureInfoHandle(hgesture), FALSE);
        }
        assert_eq!((output[0], output[57]), (0xab, 0xab));
    });
}

#[test]
fn synthetic_pen_preserves_pressure_tilt_and_rejects_stale_devices() {
    fixture("SyntheticPenTest", |h| unsafe {
        assert_eq!(CreateSyntheticPointerDevice(PT_PEN, 2, 3), 0);
        let device = CreateSyntheticPointerDevice(PT_PEN, 1, 3);
        assert_ne!(device, 0);
        let mut raw = [0u8; 153];
        let p = raw.as_mut_ptr().add(1);
        let screen = misc::virtual_screen();
        p.cast::<u32>().write_unaligned(PT_PEN);
        let mut pen: Pen = std::mem::zeroed();
        pen.pointer.kind = PT_PEN;
        pen.pointer.pixel = POINT {
            x: 55 - screen.left,
            y: 65 - screen.top,
        };
        pen.pointer.flags = DOWN | IN_RANGE | IN_CONTACT;
        pen.mask = 15;
        pen.pressure = 815;
        pen.rotation = 75;
        pen.x_tilt = -21;
        pen.y_tilt = 34;
        p.add(8).cast::<Pen>().write_unaligned(pen);
        assert_eq!(InjectSyntheticPointerInput(device, p, 1), TRUE);
        let id = peek(h, WM_POINTERDOWN).wparam as u16 as u32;
        let mut out = [0xacu8; 122];
        let mut n = 1;
        assert_eq!(
            GetPointerPenInfoHistory(id, &mut n, out.as_mut_ptr().add(1)),
            TRUE
        );
        let info = out.as_ptr().add(1).cast::<Pen>().read_unaligned();
        assert_eq!(
            (info.pressure, info.rotation, info.x_tilt, info.y_tilt),
            (815, 75, -21, 34)
        );
        assert_eq!(info.pointer.source, device);
        assert_eq!((out[0], out[121]), (0xac, 0xac));
        pen.pointer.flags = UP;
        p.add(8).cast::<Pen>().write_unaligned(pen);
        assert_eq!(InjectSyntheticPointerInput(device, p, 1), TRUE);
        assert_eq!(peek(h, WM_POINTERUP).wparam as u16 as u32, id);
        DestroySyntheticPointerDevice(device);
        assert_eq!(InjectSyntheticPointerInput(device, p, 1), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
    });
}
