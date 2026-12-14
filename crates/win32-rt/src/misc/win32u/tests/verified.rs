use super::*;
use std::ptr::{null, null_mut};

/// Check both the Rust Win64 signature and the non-stub `win32u.dll` export slot.
macro_rules! bound {
    ($name:ident($($arg:ty),* $(,)?) -> $ret:ty) => {{
        let expected: unsafe extern "win64" fn($($arg),*) -> $ret = $name;
        let ptr = crate::lookup("win32u.dll", stringify!($name))
            .expect(concat!("missing win32u.dll!", stringify!($name)));
        assert_eq!(ptr, expected as *const (), "wrong registration for {}", stringify!($name));
        assert!(!crate::is_wine_stub(ptr), "{} unexpectedly points to wine stub", stringify!($name));
    }};
}

#[test]
fn verified_exports_bind_with_exact_win64_signatures_and_rejected_stay_wine_stubs() {
    bound!(NtGdiDestroyPhysicalMonitor(HANDLE) -> NTSTATUS);
    bound!(NtUserDisplayConfigSetDeviceInfo(*const u8) -> NTSTATUS);
    bound!(NtUserSetDisplayConfig(u32, *const u8, u32, *const u8, u32) -> i32);
    bound!(NtUserGetAltTabInfo(HWND, i32, *mut u8, *mut u8, u32, BOOL) -> BOOL);
    bound!(NtUserIsTouchWindow(HWND, *mut u32) -> BOOL);
    bound!(NtUserRegisterTasklist(HWND) -> BOOL);
    bound!(NtUserGetComboBoxInfo(HWND, *mut u8) -> BOOL);
    bound!(NtUserGetListBoxInfo(HWND) -> u32);
    bound!(NtUserImpersonateDdeClientWindow(HWND, HWND) -> BOOL);
    bound!(NtUserGetGestureConfig(HWND, u32, u32, *mut u32, *mut u8, u32) -> BOOL);
    bound!(NtUserGetGestureInfo(usize, *mut u8) -> BOOL);
    bound!(NtUserGetKeyboardType(i32) -> i32);
    bound!(NtUserGetPointerDeviceProperties(HANDLE, *mut u32, *mut u8) -> BOOL);
    bound!(NtUserGetPointerDevices(*mut u32, *mut u8) -> BOOL);
    bound!(NtUserGetRawPointerDeviceData(u32, u32, u32, *const u8, *mut i32) -> BOOL);
    bound!(NtUserGetTouchInputInfo(usize, u32, *mut u8, i32) -> BOOL);
    bound!(NtUserInjectTouchInput(u32, *const u8) -> BOOL);
    bound!(NtUserLockSetForegroundWindow(u32) -> BOOL);
    bound!(NtUserRegisterPointerDeviceNotifications(HWND, BOOL) -> BOOL);
    bound!(NtUserRegisterTouchHitTestingWindow(HWND, u32) -> BOOL);
    bound!(NtUserSetGestureConfig(HWND, u32, u32, *const u8, u32) -> BOOL);
    bound!(NtUserUnloadKeyboardLayout(usize) -> BOOL);
    bound!(NtUserGetGuiResources(HANDLE, u32) -> u32);
    bound!(NtUserCalcMenuBar(HWND, u32, u32, u32, *mut RECT) -> u32);
    bound!(NtUserChangeWindowMessageFilter(u32, u32) -> BOOL);
    bound!(NtUserChangeWindowMessageFilterEx(HWND, u32, u32, *mut u32) -> BOOL);
    bound!(NtUserDrawCaption(HWND, usize, *const RECT, u32) -> BOOL);
    bound!(NtUserEnableNonClientDpiScaling(HWND) -> BOOL);
    bound!(NtUserGetAutoRotationState(*mut u32) -> BOOL);
    bound!(NtUserGetDisplayAutoRotationPreferences(*mut u32) -> BOOL);
    bound!(NtUserLockWorkStation() -> BOOL);
    bound!(NtUserRegisterServicesProcess(u32) -> i32);
    bound!(NtUserSetDisplayAutoRotationPreferences(u32) -> BOOL);
    bound!(NtUserSetDoubleClickTime(u32) -> BOOL);
    bound!(NtUserShutdownBlockReasonQuery(HWND, LPWSTR, *mut u32) -> BOOL);
    bound!(NtUserSwapMouseButton(BOOL) -> BOOL);
    bound!(NtUserUserHandleGrantAccess(HANDLE, HANDLE, BOOL) -> BOOL);
    bound!(NtUserDeregisterShellHookWindow(HWND) -> BOOL);
    bound!(NtUserDrawAnimatedRects(HWND, i32, *const RECT, *const RECT) -> BOOL);
    bound!(NtUserLogicalToPhysicalPoint(HWND, *mut POINT) -> BOOL);
    bound!(NtUserPaintDesktop(usize) -> BOOL);
    bound!(NtUserPhysicalToLogicalPoint(HWND, *mut POINT) -> BOOL);
    bound!(NtUserRegisterShellHookWindow(HWND) -> BOOL);
    bound!(NtUserSetWindowCompositionAttribute(HWND, *const u8) -> BOOL);
    bound!(NtUserSetWindowDisplayAffinity(HWND, u32) -> BOOL);
    bound!(NtUserUpdateWindow(HWND) -> BOOL);
    bound!(NtUserWindowFromPhysicalPoint(POINT) -> HWND);

    for promoted in [
        "NtUserLoadKeyboardLayoutEx",
        "NtUserInjectGesture",
        "NtUserReportInertia",
        "NtUserDisableProcessWindowsGhosting",
        "NtUserAllowSetForegroundWindow",
        "NtGdiCheckBitmapBits",
        "NtGdiColorCorrectPalette",
        "NtGdiDeleteColorTransform",
        "NtGdiEnumObjects",
        "NtUserRegisterSystemThread",
        "NtUserShutdownBlockReasonCreate",
        "NtUserSwitchToThisWindow",
    ] {
        let ptr = crate::lookup("win32u.dll", promoted).unwrap();
        assert!(!crate::is_wine_stub(ptr), "{promoted} must reach a provider");
    }
    for rejected in [
        "NtUserInitialize",
        "NtUserRegisterLogonProcess",
        "NtUserRegisterUserApiHook",
        "NtUserSetWindowStationUser",
        "NtUserUnregisterUserApiHook",
    ] {
        let ptr = crate::lookup("win32u.dll", rejected)
            .unwrap_or_else(|| panic!("missing wine stub for win32u.dll!{rejected}"));
        assert!(
            crate::is_wine_stub(ptr),
            "rejected candidate win32u.dll!{rejected} must keep its wine stub identity"
        );
    }
}

#[test]
fn physical_monitor_destroy_returns_ntstatus_and_preserves_last_error() {
    const STATUS_INVALID_HANDLE: NTSTATUS = 0xc000_0008u32 as NTSTATUS;
    unsafe {
        crate::teb::set_last_error(0x1357);
        assert_eq!(NtGdiDestroyPhysicalMonitor(null_mut()), STATUS_INVALID_HANDLE);
        assert_eq!(crate::teb::last_error(), 0x1357);
        assert_eq!(
            NtGdiDestroyPhysicalMonitor(0xdead_beefusize as HANDLE),
            STATUS_INVALID_HANDLE
        );
        assert_eq!(crate::teb::last_error(), 0x1357);

        let hmon = monitor::MonitorFromPoint(0, 2); // MONITOR_DEFAULTTOPRIMARY
        assert_ne!(hmon, 0);
        let mut pm = std::mem::zeroed::<crate::misc::dxva2::PHYSICAL_MONITOR>();
        assert_eq!(
            crate::misc::dxva2::GetPhysicalMonitorsFromHMONITOR(hmon as HANDLE, 1, &mut pm),
            TRUE
        );
        assert!(!pm.h_physical_monitor.is_null());

        crate::teb::set_last_error(0x2468);
        assert_eq!(NtGdiDestroyPhysicalMonitor(pm.h_physical_monitor), STATUS_SUCCESS);
        assert_eq!(crate::teb::last_error(), 0x2468);
        assert_eq!(
            NtGdiDestroyPhysicalMonitor(pm.h_physical_monitor),
            STATUS_INVALID_HANDLE
        );
        assert_eq!(crate::teb::last_error(), 0x2468);
    }
}

#[test]
fn is_touch_window_preserves_caller_sentinel_when_unregistered() {
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let hwnd = syscall::message_window();
        let mut raw = [0xa5u8; 6];
        let out = raw.as_mut_ptr().add(1).cast::<u32>();
        out.write_unaligned(0xdead_beef);

        crate::teb::set_last_error(0x777);
        assert_eq!(NtUserIsTouchWindow(hwnd, out), FALSE);
        assert_eq!(out.read_unaligned(), 0xdead_beef);
        assert_eq!(crate::teb::last_error(), 0x777);

        assert_eq!(input::RegisterTouchWindow(hwnd, 2), TRUE);
        assert_eq!(NtUserIsTouchWindow(hwnd, out), TRUE);
        assert_eq!(out.read_unaligned(), 2);
        assert_eq!((raw[0], raw[5]), (0xa5, 0xa5));
        assert_eq!(NtUserIsTouchWindow(hwnd, null_mut()), TRUE);
        assert_eq!(NtUserIsTouchWindow(hwnd, 1usize as *mut u32), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);

        assert_eq!(input::UnregisterTouchWindow(hwnd), TRUE);
        out.write_unaligned(0x1234_5678);
        assert_eq!(NtUserIsTouchWindow(hwnd, out), FALSE);
        assert_eq!(out.read_unaligned(), 0x1234_5678);

        assert_eq!(window::DestroyWindow(hwnd), TRUE);
        assert_eq!(NtUserIsTouchWindow(hwnd, out), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);
        assert_eq!(out.read_unaligned(), 0x1234_5678);
    }
}

#[test]
fn register_tasklist_rejects_high_bits_and_alt_tab_validates_ansi_and_wide() {
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let prev = window::GetTaskmanWindow();
        let hwnd = window::create_virtual_dialog_hwnd(
            "Win32uVerifiedTasklist",
            "Task",
            0,
            crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
        ) as HWND;
        assert!(!hwnd.is_null());

        assert_eq!(NtUserRegisterTasklist(null_mut()), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);

        // High 32 bits must never silently truncate onto a live HWND.
        let truncated = ((1usize << 32) | (hwnd as usize)) as HWND;
        assert_eq!(NtUserRegisterTasklist(truncated), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);

        assert_eq!(NtUserRegisterTasklist(hwnd), TRUE);
        assert_eq!(window::GetTaskmanWindow(), hwnd);

        let mut ati = [0u8; 40];
        ati.as_mut_ptr().cast::<u32>().write_unaligned(40);
        let mut buf = [0u8; 16];
        assert_eq!(NtUserGetAltTabInfo(null_mut(), 0, ati.as_mut_ptr(), buf.as_mut_ptr(), 8, FALSE), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_WINDOW_HANDLE);
        assert_eq!(NtUserGetAltTabInfo(hwnd, -1, ati.as_mut_ptr(), buf.as_mut_ptr(), 8, TRUE), FALSE);
        assert_eq!(NtUserGetAltTabInfo(hwnd, -1, ati.as_mut_ptr(), buf.as_mut_ptr(), 8, FALSE), FALSE);

        let _ = window::SetTaskmanWindow(prev);
        assert_eq!(window::DestroyWindow(hwnd), TRUE);
    }
}

#[test]
fn verified_window_input_touch_and_session_syscalls_exercise_real_state() {
    let _guard = crate::user32::TEST_SERIAL
        .lock()
        .unwrap_or_else(|e| e.into_inner());
    unsafe {
        let hwnd = window::create_virtual_dialog_hwnd(
            "Win32uVerifiedWnd",
            "Title",
            0,
            crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
        ) as HWND;
        assert!(!hwnd.is_null());

        // Menu bar calculation with unaligned output RECT.
        let menu = u32_misc::CreateMenu();
        assert_ne!(menu, 0);
        let item = crate::strings::to_wide_z("&File");
        assert_eq!(u32_misc::AppendMenuW(menu, 0, 101, item.as_ptr()), TRUE);
        assert_eq!(u32_misc::SetMenu(hwnd, menu), TRUE);
        let mut rect_raw = [0x66u8; 18];
        let unaligned_rect = rect_raw.as_mut_ptr().add(1).cast::<RECT>();
        let bar_h = NtUserCalcMenuBar(hwnd, 0, 200, 0, unaligned_rect);
        assert!(bar_h > 0);
        assert_eq!((rect_raw[0], rect_raw[17]), (0x66, 0x66));
        assert_eq!(NtUserCalcMenuBar(hwnd, 200, 100, 0, unaligned_rect), 0);

        // Shell hook registration roundtrip.
        assert_eq!(NtUserRegisterShellHookWindow(hwnd), TRUE);
        assert_eq!(NtUserDeregisterShellHookWindow(hwnd), TRUE);
        assert_eq!(NtUserDeregisterShellHookWindow(hwnd), FALSE);

        // UIPI message filters.
        assert_eq!(NtUserChangeWindowMessageFilter(0x0401, 1), TRUE);
        let mut cfs_raw = [0x33u8; 10];
        let cfs = cfs_raw.as_mut_ptr().add(1).cast::<u32>();
        cfs.write_unaligned(8);
        assert_eq!(NtUserChangeWindowMessageFilterEx(hwnd, 0x0401, 2, cfs), TRUE);
        assert_eq!(cfs.add(1).read_unaligned(), 3); // MSGFLTINFO_ALLOWED_HIGHER
        assert_eq!(NtUserChangeWindowMessageFilter(0x0401, 2), TRUE);
        assert_eq!((cfs_raw[0], cfs_raw[9]), (0x33, 0x33));

        // Double-click time and mouse button swap (restore originals).
        let old_dc = window::GetDoubleClickTime();
        assert_eq!(NtUserSetDoubleClickTime(345), TRUE);
        assert_eq!(window::GetDoubleClickTime(), 345);
        assert_eq!(NtUserSetDoubleClickTime(old_dc), TRUE);

        let was_swapped = NtUserSwapMouseButton(TRUE);
        assert_eq!(NtUserSwapMouseButton(was_swapped), TRUE);

        // Keyboard type.
        assert!(matches!(NtUserGetKeyboardType(0), 4 | 7));
        assert_eq!(NtUserGetKeyboardType(2), 12);
        assert_eq!(NtUserGetKeyboardType(-1), 0);

        // Auto-rotation state and process preference (restore original).
        let mut rot_raw = [0x99u8; 6];
        let rot = rot_raw.as_mut_ptr().add(1).cast::<u32>();
        assert_eq!(NtUserGetAutoRotationState(rot), TRUE);
        assert_ne!(rot.read_unaligned() & 0x20, 0); // AR_NOT_SUPPORTED
        assert_eq!(NtUserGetDisplayAutoRotationPreferences(rot), TRUE);
        let old_pref = rot.read_unaligned();
        assert_eq!(NtUserSetDisplayAutoRotationPreferences(0x100), FALSE);
        assert_eq!(NtUserSetDisplayAutoRotationPreferences(0x3), TRUE);
        assert_eq!(NtUserGetDisplayAutoRotationPreferences(rot), TRUE);
        assert_eq!(rot.read_unaligned(), 0x3);
        assert_eq!(NtUserSetDisplayAutoRotationPreferences(old_pref), TRUE);
        assert_eq!((rot_raw[0], rot_raw[5]), (0x99, 0x99));

        // Shutdown block reason query.
        let reason = crate::strings::to_wide_z("Saving");
        assert_eq!(u32_misc::ShutdownBlockReasonCreate(hwnd, reason.as_ptr()), TRUE);
        let mut count = 0u32;
        assert_eq!(NtUserShutdownBlockReasonQuery(hwnd, null_mut(), &mut count), TRUE);
        assert_eq!(count, 7);
        let mut out_text = [0u16; 8];
        assert_eq!(NtUserShutdownBlockReasonQuery(hwnd, out_text.as_mut_ptr(), &mut count), TRUE);
        assert_eq!(crate::strings::from_wide(out_text.as_ptr()), "Saving");
        assert_eq!(u32_misc::ShutdownBlockReasonDestroy(hwnd), TRUE);

        // Display affinity and composition attributes.
        assert_eq!(NtUserSetWindowDisplayAffinity(hwnd, 0), TRUE);
        assert_eq!(NtUserSetWindowDisplayAffinity(hwnd, 1), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);

        let dark: u32 = 1;
        #[repr(C)]
        struct WcaData {
            attr: u32,
            data: *const u32,
            size: u32,
        }
        let wca = WcaData { attr: 26, data: &dark, size: 4 };
        assert_eq!(
            NtUserSetWindowCompositionAttribute(hwnd, (&wca as *const WcaData).cast()),
            TRUE
        );
        let bad_wca = WcaData { attr: 19, data: &dark, size: 4 };
        assert_eq!(
            NtUserSetWindowCompositionAttribute(hwnd, (&bad_wca as *const WcaData).cast()),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);

        // Logical/physical point identity and hit-test.
        let mut pt = POINT { x: 10, y: 20 };
        assert_eq!(NtUserLogicalToPhysicalPoint(hwnd, &mut pt), TRUE);
        assert_eq!(NtUserPhysicalToLogicalPoint(hwnd, &mut pt), TRUE);
        assert_eq!(pt, POINT { x: 10, y: 20 });
        assert_eq!(NtUserLogicalToPhysicalPoint(hwnd, null_mut()), FALSE);
        let _ = NtUserWindowFromPhysicalPoint(POINT { x: 0, y: 0 });

        // Non-client DPI scaling check under per-monitor thread context.
        let old_ctx = u32_misc::SetThreadDpiAwarenessContext(-3); // DPI_AWARENESS_CONTEXT_PER_MONITOR_AWARE
        let dpi_hwnd = window::create_virtual_dialog_hwnd(
            "Win32uVerifiedDpi",
            "",
            0,
            crate::user32::WNDPROC_HANDLE_DEF_WINDOW_W,
        ) as HWND;
        assert_eq!(NtUserEnableNonClientDpiScaling(dpi_hwnd), TRUE);
        assert_eq!(window::DestroyWindow(dpi_hwnd), TRUE);
        assert_eq!(NtUserEnableNonClientDpiScaling(null_mut()), FALSE);
        let _ = u32_misc::SetThreadDpiAwarenessContext(old_ctx);

        // Paint desktop / draw caption / update window / animated rects validation.
        let dc = NtGdiCreateCompatibleDC(0);
        let bmp = NtGdiCreateCompatibleBitmap(dc, 32, 24);
        let old_bmp = NtGdiSelectBitmap(dc, bmp);
        assert_eq!(NtUserPaintDesktop(dc), TRUE);
        let cap_rect = RECT::new(0, 0, 32, 20);
        assert_eq!(NtUserDrawCaption(hwnd, dc, &cap_rect, 0x09), TRUE); // DC_ACTIVE | DC_TEXT
        assert_eq!(NtUserUpdateWindow(hwnd), TRUE);
        assert_eq!(NtUserUpdateWindow(null_mut()), FALSE);
        assert_eq!(NtUserDrawAnimatedRects(hwnd, 99, &cap_rect, &cap_rect), FALSE);
        assert_eq!(NtGdiSelectBitmap(dc, old_bmp), bmp);
        assert_eq!(NtGdiDeleteObjectApp(bmp), TRUE);
        assert_eq!(NtGdiDeleteObjectApp(dc), TRUE);

        // GUI resources + job user-handle grant.
        let cur_proc = crate::kernel32::process::GetCurrentProcess();
        assert!(NtUserGetGuiResources(cur_proc, 1) > 0);
        assert_eq!(NtUserGetGuiResources(cur_proc, 99), 0);
        let job = crate::kernel32::process::CreateJobObjectW(null_mut(), null());
        assert!(!job.is_null());
        let mask: u32 = 1;
        assert_eq!(
            crate::kernel32::process::SetInformationJobObject(
                job,
                4,
                (&mask as *const u32).cast(),
                4
            ),
            TRUE
        );
        assert_eq!(NtUserUserHandleGrantAccess(menu as HANDLE, job, TRUE), TRUE);
        assert_eq!(NtUserUserHandleGrantAccess(menu as HANDLE, job, FALSE), TRUE);
        assert!(crate::handles::close(job));

        // Touch, gesture, and pointer device syscalls.
        let set_cfg: [u32; 3] = [3, 1, 0]; // GID_ZOOM, want=1, block=0
        assert_eq!(NtUserSetGestureConfig(hwnd, 0, 1, set_cfg.as_ptr().cast(), 12), TRUE);
        let mut get_cfg: [u32; 3] = [3, 0, 0];
        let mut cfg_n = 1u32;
        assert_eq!(
            NtUserGetGestureConfig(hwnd, 0, 0, &mut cfg_n, get_cfg.as_mut_ptr().cast(), 12),
            TRUE
        );
        assert_eq!((cfg_n, get_cfg[0], get_cfg[1]), (1, 3, 1));
        assert_eq!(NtUserRegisterTouchHitTestingWindow(hwnd, 1), TRUE);
        assert_eq!(NtUserRegisterPointerDeviceNotifications(hwnd, TRUE), TRUE);
        let mut dev_n = 0u32;
        assert_eq!(NtUserGetPointerDevices(&mut dev_n, null_mut()), TRUE);
        assert_eq!(NtUserGetPointerDeviceProperties(null_mut(), &mut dev_n, null_mut()), FALSE);
        assert_eq!(NtUserGetRawPointerDeviceData(0, 0, 0, null(), null_mut()), FALSE);
        assert_eq!(NtUserGetGestureInfo(0, null_mut()), FALSE);
        assert_eq!(NtUserGetTouchInputInfo(0, 0, null_mut(), 0), FALSE);
        assert_eq!(NtUserInjectTouchInput(0, null()), FALSE);

        // Controls, DDE, keyboard layout, foreground lock, session validation paths.
        assert_eq!(NtUserGetComboBoxInfo(hwnd, null_mut()), FALSE);
        assert_eq!(NtUserGetListBoxInfo(null_mut()), 0);
        assert_eq!(NtUserImpersonateDdeClientWindow(hwnd, hwnd), FALSE);
        assert_eq!(NtUserUnloadKeyboardLayout(0), FALSE);
        assert_eq!(NtUserLockSetForegroundWindow(99), FALSE);
        let _ = NtUserLockWorkStation();
        assert_eq!(NtUserRegisterServicesProcess(0), FALSE);

        assert_eq!(u32_misc::SetMenu(hwnd, 0), TRUE);
        assert_eq!(u32_misc::DestroyMenu(menu), TRUE);
        assert_eq!(window::DestroyWindow(hwnd), TRUE);
    }
}
