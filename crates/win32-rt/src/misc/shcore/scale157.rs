//! SHCore scaling-override ordinals (`#225 CanOverrideScaleFactor`,
//! `#226 GetScalingOverride`) and their guest `SystemParametersInfoW/A`
//! scaling-override backing (`0x009E`, `0x009F`, `0x00A5`, `0x00A6`, `0x00A7`).
//!
//! Static Win64 ABI contracts verified against retail x64 binaries and matched
//! CodeView PDB symbols:
//! - `shcore.dll` 10.0.10240.16384 & 10.0.14393.2395 (`shcore.pdb`
//!   `BD611EDC6D954055828E650BB563E6CA1`; removed in 10.0.26100.863):
//!   - `#225 CanOverrideScaleFactor() -> BOOL` (10.0.10240 RVA `0x5f2f0`,
//!     10.0.14393 RVA `0x5b860`): zero-initializes a 12-byte `[i32; 3]` buffer,
//!     calls `SystemParametersInfoW(0x00A7, 12, &buf, 0)`, and returns
//!     `BOOL::from(buf[2] > 0)` (signed 32-bit `maxScaleRel > 0`).
//!   - `#226 GetScalingOverride(bool *overridden) -> HRESULT` (10.0.10240 RVA
//!     `0x5f450`, 10.0.14393 RVA `0x5b8c0`): writes a single byte `*overridden = 0`,
//!     calls `SystemParametersInfoW(0x009E, 0, &rel, 0)`, converts failure via
//!     `ResultFromKnownLastError()`, and on success writes `*overridden = (rel > 0) as u8`
//!     (signed 32-bit `curScaleRel > 0`) and returns `S_OK`.
//!   - `CScalingInfoCache::_SubscribeToWnfNotifications` subscribes to
//!     `WNF_SPI_LOGICALDPIOVERRIDE` (`{0xa3bc0835, 0x418f1e3e}`).
//! - `win32kbase.sys` (`NtUserSystemParametersInfo`,
//!   `DrvDisplayConfigGetScaleFactorOverrides`,
//!   `DrvDisplayConfigSetScaleFactorOverride`) & `win32kfull.sys`
//!   (`xxxSystemParametersInfo` / `EditionxxxSystemParametersInfoWorker`,
//!   `_SystemParametersInfoForDpi`):
//!   - `0x009E` (`SPI_GETLOGICALDPIOVERRIDE`): writes primary display's signed
//!     4-byte `curScaleRel` (`DISPLAYCONFIG_GET_DPI_SCALE_INFO` offset `+0x18`)
//!     into `pvParam`.
//!   - `0x00A5` / `0x00A7`: requires `uiParam == 12` (else `ERROR_INVALID_PARAMETER`),
//!     writes primary display's 12-byte `[minScaleRel, curScaleRel, maxScaleRel]`
//!     (`DISPLAYCONFIG_GET_DPI_SCALE_INFO` offsets `+0x14..+0x20`) into `pvParam`.
//!   - `0x009F` (`SPI_SETLOGICALDPIOVERRIDE`, primary display) / `0x00A6`
//!     (all active displays): validates signed `uiParam` in `-11..=11`, applies
//!     to guest CCD display settings only when `fWinIni & SPIF_UPDATEINIFILE != 0`
//!     (dry-run succeeds without mutating or broadcasting otherwise), then refreshes
//!     scaling listeners (mirroring `WNF_SPI_LOGICALDPIOVERRIDE`) and broadcasts
//!     `WM_SETTINGCHANGE` (`0x001A`) with `wParam = 0x009F`, `lParam = 0`.
//!   - `_SystemParametersInfoForDpi` only handles `0x001F`/`0x0029`/`0x002D` and
//!     rejects `0x009E`/`0x009F`/`0x00A5`/`0x00A6`/`0x00A7`.

use crate::types::{err, BOOL, E_FAIL, E_POINTER, FALSE, HRESULT, HWND, S_OK, TRUE};
use crate::user32::{guest, message, misc, monitor};
use std::cell::Cell;
use std::mem::size_of;
use std::ptr::null_mut;

/// Query primary display relative DPI scale override (`i32` in `*pvParam`).
pub(crate) const SPI_GETLOGICALDPIOVERRIDE: u32 = 0x009E;
/// Set primary display relative DPI scale override (`uiParam as i32`, requires `SPIF_UPDATEINIFILE`).
pub(crate) const SPI_SETLOGICALDPIOVERRIDE: u32 = 0x009F;
/// Query primary display `[minScaleRel, curScaleRel, maxScaleRel]` (`uiParam == 12`).
pub(crate) const SPI_GETDESKTOPDPISCALING: u32 = 0x00A5;
/// Set relative DPI scale override across all active displays (`uiParam as i32`, requires `SPIF_UPDATEINIFILE`).
pub(crate) const SPI_SETDESKTOPDPISCALING: u32 = 0x00A6;
/// Query primary display `[minScaleRel, curScaleRel, maxScaleRel]` (`uiParam == 12`), used by `#225`.
pub(crate) const SPI_GETLOGICALDPIOVERRIDESTATUS: u32 = 0x00A7;

const SPIF_UPDATEINIFILE: u32 = 0x0001;
const DISPLAYCONFIG_DEVICE_INFO_GET_DPI_SCALE: u32 = (-3i32) as u32;
const WM_SETTINGCHANGE: u32 = 0x001A;
const HWND_BROADCAST: HWND = 0xFFFF as HWND;
const SMTO_ABORTIFHUNG: u32 = 0x0002;
const MIN_DPI_OVERRIDE_STEP: i32 = -11;
const MAX_DPI_OVERRIDE_STEP: i32 = 11;
const MAX_NOTIFY_DEPTH: u32 = 4;

thread_local! {
    static NOTIFY_DEPTH: Cell<u32> = const { Cell::new(0) };
}

struct NotifyDepthGuard;

impl NotifyDepthGuard {
    fn enter() -> Option<Self> {
        NOTIFY_DEPTH.with(|depth| {
            let cur = depth.get();
            if cur >= MAX_NOTIFY_DEPTH {
                None
            } else {
                depth.set(cur + 1);
                Some(Self)
            }
        })
    }
}

impl Drop for NotifyDepthGuard {
    fn drop(&mut self) {
        NOTIFY_DEPTH.with(|depth| {
            depth.set(depth.get().saturating_sub(1));
        });
    }
}

unsafe fn query_source_dpi_scale(source_id: u32) -> Result<[i32; 3], u32> {
    let mut pkt = [0u32; 8];
    pkt[0] = DISPLAYCONFIG_DEVICE_INFO_GET_DPI_SCALE;
    pkt[1] = 32;
    pkt[4] = source_id;
    let rc = monitor::DisplayConfigGetDeviceInfo(pkt.as_mut_ptr().cast());
    if rc != 0 {
        return Err(rc as u32);
    }
    Ok([pkt[5] as i32, pkt[6] as i32, pkt[7] as i32])
}

unsafe fn query_primary_dpi_scale() -> Result<[i32; 3], u32> {
    let primary_id = monitor::display_source(None).ok_or(err::ERROR_GEN_FAILURE)?;
    query_source_dpi_scale(primary_id)
}

unsafe fn apply_dpi_override(step: i32, all_monitors: bool) -> Result<(), u32> {
    if !(MIN_DPI_OVERRIDE_STEP..=MAX_DPI_OVERRIDE_STEP).contains(&step) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if !misc::station::on_interactive_station() {
        return Err(err::ERROR_ACCESS_DENIED);
    }
    let source = if all_monitors {
        None
    } else {
        Some(monitor::display_source(None).ok_or(err::ERROR_GEN_FAILURE)? as usize)
    };
    monitor::set_dpi_steps(source, step).map_err(|code| code as u32)
}

/// Refreshes SHCore scaling subscribers and broadcasts `WM_SETTINGCHANGE`
/// (`wParam = SPI_SETLOGICALDPIOVERRIDE`, `lParam = 0`) with zero internal
/// locks held. Re-entrant notifications are depth-bounded.
pub(crate) unsafe fn notify_scaling_override_changed() {
    let Some(_guard) = NotifyDepthGuard::enter() else {
        return;
    };
    let saved_error = crate::teb::last_error();
    super::scales::display_scales_changed();
    super::scale54::refresh_all_windows();
    let _ = message::SendMessageTimeoutW(
        HWND_BROADCAST,
        WM_SETTINGCHANGE,
        SPI_SETLOGICALDPIOVERRIDE as usize,
        0,
        SMTO_ABORTIFHUNG,
        1000,
        null_mut(),
    );
    crate::teb::set_last_error(saved_error);
}

/// Guest `SystemParametersInfoW/A` handler for scaling-override actions
/// (`0x009E`, `0x009F`, `0x00A5`, `0x00A6`, `0x00A7`), backed by the active
/// guest CCD display-settings session in [`crate::user32::monitor`].
pub(crate) unsafe fn spi_scaling_override(
    action: u32,
    uparam: u32,
    pv: *mut u8,
    winini: u32,
) -> BOOL {
    match action {
        SPI_GETLOGICALDPIOVERRIDE => {
            if pv.is_null() {
                crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
                return FALSE;
            }
            if !guest::valid(pv as usize, size_of::<i32>(), true) {
                crate::teb::set_last_error(err::ERROR_NOACCESS);
                return FALSE;
            }
            let [_, cur_rel, _] = match query_primary_dpi_scale() {
                Ok(v) => v,
                Err(code) => {
                    crate::teb::set_last_error(code);
                    return FALSE;
                }
            };
            pv.cast::<i32>().write_unaligned(cur_rel);
            TRUE
        }
        SPI_GETDESKTOPDPISCALING | SPI_GETLOGICALDPIOVERRIDESTATUS => {
            if uparam != size_of::<[i32; 3]>() as u32 || pv.is_null() {
                crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
                return FALSE;
            }
            if !guest::valid(pv as usize, size_of::<[i32; 3]>(), true) {
                crate::teb::set_last_error(err::ERROR_NOACCESS);
                return FALSE;
            }
            let info = match query_primary_dpi_scale() {
                Ok(v) => v,
                Err(code) => {
                    crate::teb::set_last_error(code);
                    return FALSE;
                }
            };
            pv.cast::<[i32; 3]>().write_unaligned(info);
            TRUE
        }
        SPI_SETLOGICALDPIOVERRIDE | SPI_SETDESKTOPDPISCALING => {
            let step = uparam as i32;
            if !(MIN_DPI_OVERRIDE_STEP..=MAX_DPI_OVERRIDE_STEP).contains(&step) {
                crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
                return FALSE;
            }
            if winini & SPIF_UPDATEINIFILE == 0 {
                // Retail `xxxSystemParametersInfo` only invokes
                // `DrvDisplayConfigSetScaleFactorOverride` when `SPIF_UPDATEINIFILE`
                // is set; range-valid calls without it succeed as a dry run.
                return TRUE;
            }
            let all_monitors = action == SPI_SETDESKTOPDPISCALING;
            if let Err(code) = apply_dpi_override(step, all_monitors) {
                crate::teb::set_last_error(code);
                return FALSE;
            }
            notify_scaling_override_changed();
            TRUE
        }
        _ => {
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            FALSE
        }
    }
}

fn result_from_known_last_error() -> HRESULT {
    let code = crate::teb::last_error();
    let hr = if (code as i32) <= 0 {
        code as HRESULT
    } else {
        ((code & 0xffff) | 0x8007_0000) as HRESULT
    };
    if hr >= 0 {
        E_FAIL
    } else {
        hr
    }
}

/// `#225` `CanOverrideScaleFactor()`: returns `TRUE` (1) iff the primary display's
/// `maxScaleRel` reported by `SystemParametersInfoW(0x00A7, 12, ...)` is strictly
/// positive.
pub(super) unsafe extern "win64" fn CanOverrideScaleFactor() -> BOOL {
    let mut info = [0i32; 3];
    let _ = misc::SystemParametersInfoW(
        SPI_GETLOGICALDPIOVERRIDESTATUS,
        size_of::<[i32; 3]>() as u32,
        info.as_mut_ptr().cast(),
        0,
    );
    BOOL::from(info[2] > 0)
}

/// `#226` `GetScalingOverride(bool *overridden)`: initializes `*overridden = 0`,
/// queries `SystemParametersInfoW(0x009E, 0, &rel, 0)`, and sets `*overridden = 1`
/// iff `rel > 0` (signed 32-bit). Writes strictly one byte.
pub(super) unsafe extern "win64" fn GetScalingOverride(overridden: *mut u8) -> HRESULT {
    if !guest::valid(overridden as usize, 1, true) {
        return E_POINTER;
    }
    overridden.write_unaligned(0);
    let mut rel = 0i32;
    if misc::SystemParametersInfoW(
        SPI_GETLOGICALDPIOVERRIDE,
        0,
        (&mut rel as *mut i32).cast(),
        0,
    ) == FALSE
    {
        return result_from_known_last_error();
    }
    overridden.write_unaligned(u8::from(rel > 0));
    S_OK
}

#[cfg(test)]
mod tests {
    use super::*;
    const DISPLAYCONFIG_DEVICE_INFO_SET_DPI_SCALE: u32 = (-4i32) as u32;
    use crate::com::register_vtable;
    use crate::kernel32::memory::{
        VirtualAlloc, VirtualFree, MEM_COMMIT, MEM_RELEASE, MEM_RESERVE, PAGE_READONLY,
    };
    use crate::macos::display::{self, ScreenDesc};
    use crate::types::E_NOINTERFACE;
    use crate::user32::{
        defproc, register_typed_host_wndproc, window, LPARAM, LRESULT, MSG, TEST_SERIAL, WPARAM,
    };
    use std::ffi::c_void;
    use std::sync::atomic::{AtomicI32, AtomicU32, AtomicUsize, Ordering};

    const NOTIFY_MSG: u32 = 0x8425;
    const SCF_SCALE: usize = 1;

    static SETTING_CHANGE_COUNT: AtomicU32 = AtomicU32::new(0);
    static SETTING_CHANGE_WPARAM: AtomicUsize = AtomicUsize::new(0);
    static SETTING_CHANGE_SEEN_OVERRIDE: AtomicU32 = AtomicU32::new(0);
    static SETTING_CHANGE_SEEN_REL: AtomicI32 = AtomicI32::new(0);
    static SETTING_CHANGE_REENTER_STEP: AtomicI32 = AtomicI32::new(i32::MIN);

    unsafe extern "win64" fn setting_change_wndproc(
        hwnd: HWND,
        msg: u32,
        wp: WPARAM,
        lp: LPARAM,
    ) -> LRESULT {
        if msg == WM_SETTINGCHANGE {
            SETTING_CHANGE_COUNT.fetch_add(1, Ordering::SeqCst);
            SETTING_CHANGE_WPARAM.store(wp, Ordering::SeqCst);
            let mut flag = 0x5au8;
            if GetScalingOverride(&mut flag) == S_OK {
                SETTING_CHANGE_SEEN_OVERRIDE.store(u32::from(flag), Ordering::SeqCst);
            }
            let mut rel = 0i32;
            if misc::SystemParametersInfoW(
                SPI_GETLOGICALDPIOVERRIDE,
                0,
                (&mut rel as *mut i32).cast(),
                0,
            ) != FALSE
            {
                SETTING_CHANGE_SEEN_REL.store(rel, Ordering::SeqCst);
            }
            let next = SETTING_CHANGE_REENTER_STEP.swap(i32::MIN, Ordering::SeqCst);
            if next != i32::MIN {
                let _ = misc::SystemParametersInfoW(
                    SPI_SETLOGICALDPIOVERRIDE,
                    next as u32,
                    null_mut(),
                    SPIF_UPDATEINIFILE,
                );
            }
            return 0;
        }
        defproc::DefWindowProcW(hwnd, msg, wp, lp)
    }

    #[repr(C)]
    struct MockScaleSink {
        vtbl: *const usize,
        refs: AtomicI32,
        calls: AtomicU32,
        last_scale: AtomicU32,
    }

    unsafe extern "win64" fn mock_qi(
        _this: *mut c_void,
        _iid: *const c_void,
        out: *mut *mut c_void,
    ) -> HRESULT {
        if !out.is_null() {
            out.write_unaligned(null_mut());
        }
        E_NOINTERFACE
    }

    unsafe extern "win64" fn mock_add_ref(this: *mut c_void) -> u32 {
        let s = &*(this as *const MockScaleSink);
        (s.refs.fetch_add(1, Ordering::SeqCst) + 1) as u32
    }

    unsafe extern "win64" fn mock_release(this: *mut c_void) -> u32 {
        let s = &*(this as *const MockScaleSink);
        (s.refs.fetch_sub(1, Ordering::SeqCst) - 1) as u32
    }

    unsafe extern "win64" fn mock_scale_changed(this: *mut c_void, scale: u32) -> HRESULT {
        let s = &*(this as *const MockScaleSink);
        s.last_scale.store(scale, Ordering::SeqCst);
        s.calls.fetch_add(1, Ordering::SeqCst);
        // Re-entrant read of #225/#226 inside callback must be lock-safe.
        let _ = CanOverrideScaleFactor();
        let mut flag = 0u8;
        let _ = GetScalingOverride(&mut flag);
        S_OK
    }

    fn single_screen(scale: f64) -> display::Displays {
        display::build_displays(
            &[ScreenDesc {
                id: 101,
                frame_pt: (0.0, 0.0, 1920.0, 1080.0),
                visible_pt: (0.0, 0.0, 1920.0, 1040.0),
                backing_scale: scale,
                refresh_hz: 60,
                name: "TestDisplay".into(),
            }],
            28.0,
            scale > 1.0,
        )
    }

    #[test]
    fn spi_override_roundtrip_consumers_and_notifications() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        display::with_test_displays(single_screen(2.0), || unsafe {
            let _queue = message::current_queue();
            SETTING_CHANGE_COUNT.store(0, Ordering::SeqCst);
            SETTING_CHANGE_WPARAM.store(0, Ordering::SeqCst);
            SETTING_CHANGE_SEEN_OVERRIDE.store(0, Ordering::SeqCst);
            SETTING_CHANGE_SEEN_REL.store(0, Ordering::SeqCst);
            SETTING_CHANGE_REENTER_STEP.store(i32::MIN, Ordering::SeqCst);

            // HWND_BROADCAST enumerates the desktop z-order. A virtual
            // dialog only has a handle and is deliberately absent from it.
            use crate::user32::class;
            let name = crate::strings::to_wide_z("Scale157Wnd");
            let mut wc: class::WNDCLASS = std::mem::zeroed();
            wc.class_name = name.as_ptr() as usize;
            wc.wndproc = register_typed_host_wndproc(setting_change_wndproc);
            assert_ne!(class::RegisterClassW(&wc), 0);
            let hwnd = window::CreateWindowExW(
                0,
                name.as_ptr(),
                name.as_ptr(),
                0,
                0,
                0,
                320,
                160,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!hwnd.is_null());

            // 200% display -> rec index 4 (200%), min_rel = -4, cur_rel = 0, max_rel = 7.
            assert_eq!(CanOverrideScaleFactor(), TRUE);

            // Unaligned 12-byte query via 0x00A7 and 0x00A5 preserves surrounding canary bytes.
            let mut raw12 = [0x5au8; 14];
            let unaligned12 = raw12.as_mut_ptr().add(1);
            assert_eq!(
                misc::SystemParametersInfoW(SPI_GETLOGICALDPIOVERRIDESTATUS, 12, unaligned12, 0),
                TRUE
            );
            assert_eq!(unaligned12.cast::<[i32; 3]>().read_unaligned(), [-4, 0, 7]);
            assert_eq!((raw12[0], raw12[13]), (0x5a, 0x5a));

            let mut info_a5 = [0i32; 3];
            assert_eq!(
                misc::SystemParametersInfoA(
                    SPI_GETDESKTOPDPISCALING,
                    12,
                    info_a5.as_mut_ptr().cast(),
                    0
                ),
                TRUE
            );
            assert_eq!(info_a5, [-4, 0, 7]);

            // #226 writes strictly 1 byte (adjacent guard bytes untouched).
            let mut raw1 = [0xa5u8, 0xff, 0xa5];
            assert_eq!(GetScalingOverride(raw1.as_mut_ptr().add(1)), S_OK);
            assert_eq!(raw1, [0xa5, 0, 0xa5]);

            // Dry-run SPI_SETLOGICALDPIOVERRIDE without SPIF_UPDATEINIFILE does not mutate or broadcast.
            assert_eq!(
                misc::SystemParametersInfoW(SPI_SETLOGICALDPIOVERRIDE, 2, null_mut(), 0),
                TRUE
            );
            assert_eq!(SETTING_CHANGE_COUNT.load(Ordering::SeqCst), 0);
            let mut rel = 99i32;
            assert_eq!(
                misc::SystemParametersInfoW(
                    SPI_GETLOGICALDPIOVERRIDE,
                    0,
                    (&mut rel as *mut i32).cast(),
                    0
                ),
                TRUE
            );
            assert_eq!(rel, 0);

            // Register device sink (#227), window sink (#240), and window msg (#245).
            let vtbl = register_vtable([
                mock_qi as *const () as usize,
                mock_add_ref as *const () as usize,
                mock_release as *const () as usize,
                mock_scale_changed as *const () as usize,
            ]);
            let mut dev_sink = MockScaleSink {
                vtbl: vtbl.as_ptr(),
                refs: AtomicI32::new(1),
                calls: AtomicU32::new(0),
                last_scale: AtomicU32::new(0),
            };
            let mut win_sink = MockScaleSink {
                vtbl: vtbl.as_ptr(),
                refs: AtomicI32::new(1),
                calls: AtomicU32::new(0),
                last_scale: AtomicU32::new(0),
            };
            let mut dev_cookie = 0u32;
            let mut win_sink_cookie = 0u32;
            let mut win_msg_cookie = 0u32;
            assert_eq!(
                super::super::factory137::RegisterScaleChangeSink(
                    0,
                    (&mut dev_sink as *mut MockScaleSink).cast(),
                    &mut dev_cookie
                ),
                S_OK
            );
            assert_eq!(
                super::super::scale54::RegisterScaleChangeSinkForWindow(
                    hwnd,
                    (&mut win_sink as *mut MockScaleSink).cast(),
                    &mut win_sink_cookie
                ),
                S_OK
            );
            assert_eq!(
                super::super::scale54::RegisterScaleChangeNotificationsForWindow(
                    hwnd,
                    hwnd,
                    NOTIFY_MSG,
                    &mut win_msg_cookie
                ),
                S_OK
            );

            // Apply positive override +1 (200% -> 225%, DPI 192 -> 216) with SPIF_UPDATEINIFILE.
            assert_eq!(
                misc::SystemParametersInfoW(
                    SPI_SETLOGICALDPIOVERRIDE,
                    1,
                    null_mut(),
                    SPIF_UPDATEINIFILE
                ),
                TRUE
            );
            assert_eq!(GetScalingOverride(raw1.as_mut_ptr().add(1)), S_OK);
            assert_eq!(raw1, [0xa5, 1, 0xa5]);
            assert_eq!(super::super::GetScaleFactorForDevice(0), 225);
            assert_eq!(monitor::primary_dpi(), 216);
            assert_eq!(window::GetDpiForSystem(), 216);
            let mut win_scale = 0u32;
            assert_eq!(
                super::super::private::GetScaleFactorForWindow(hwnd, &mut win_scale),
                S_OK
            );
            assert_eq!(win_scale, 225);

            // Verify real consumers & notifications fired.
            assert_eq!(SETTING_CHANGE_COUNT.load(Ordering::SeqCst), 1);
            assert_eq!(
                SETTING_CHANGE_WPARAM.load(Ordering::SeqCst),
                SPI_SETLOGICALDPIOVERRIDE as usize
            );
            assert_eq!(SETTING_CHANGE_SEEN_OVERRIDE.load(Ordering::SeqCst), 1);
            assert_eq!(SETTING_CHANGE_SEEN_REL.load(Ordering::SeqCst), 1);
            assert_eq!(dev_sink.calls.load(Ordering::SeqCst), 1);
            assert_eq!(dev_sink.last_scale.load(Ordering::SeqCst), 225);
            assert_eq!(win_sink.calls.load(Ordering::SeqCst), 1);
            assert_eq!(win_sink.last_scale.load(Ordering::SeqCst), 225);

            let mut msg = MSG::default();
            assert_eq!(
                message::PeekMessageW(&mut msg, hwnd, NOTIFY_MSG, NOTIFY_MSG, message::PM_REMOVE),
                TRUE
            );
            assert_ne!(msg.wparam & SCF_SCALE, 0);

            // Negative override (-1: 200% -> 175%) sets curScaleRel = -1, so #226 reports 0
            // because retail checks signed `rel > 0`.
            assert_eq!(
                misc::SystemParametersInfoW(
                    SPI_SETLOGICALDPIOVERRIDE,
                    (-1i32) as u32,
                    null_mut(),
                    SPIF_UPDATEINIFILE
                ),
                TRUE
            );
            let mut raw4 = [0x33u8; 6];
            let unaligned4 = raw4.as_mut_ptr().add(1);
            assert_eq!(
                misc::SystemParametersInfoW(SPI_GETLOGICALDPIOVERRIDE, 0, unaligned4, 0),
                TRUE
            );
            assert_eq!(unaligned4.cast::<i32>().read_unaligned(), -1);
            assert_eq!((raw4[0], raw4[5]), (0x33, 0x33));
            assert_eq!(GetScalingOverride(raw1.as_mut_ptr().add(1)), S_OK);
            assert_eq!(raw1[1], 0);
            assert_eq!(super::super::GetScaleFactorForDevice(0), 175);

            // Bidirectional CCD DisplayConfigSetDeviceInfo(+2 -> 250%) updates SPI 0x9E and #226.
            let mut ccd_set = [0u32; 6];
            ccd_set[0] = DISPLAYCONFIG_DEVICE_INFO_SET_DPI_SCALE;
            ccd_set[1] = 24;
            ccd_set[5] = 2;
            assert_eq!(monitor::DisplayConfigSetDeviceInfo(ccd_set.as_ptr()), 0);
            assert_eq!(GetScalingOverride(raw1.as_mut_ptr().add(1)), S_OK);
            assert_eq!(raw1[1], 1);
            assert_eq!(
                misc::SystemParametersInfoW(
                    SPI_GETLOGICALDPIOVERRIDE,
                    0,
                    (&mut rel as *mut i32).cast(),
                    0
                ),
                TRUE
            );
            assert_eq!(rel, 2);

            // Re-entrant write inside WM_SETTINGCHANGE callback updates state without deadlocking.
            SETTING_CHANGE_REENTER_STEP.store(0, Ordering::SeqCst);
            assert_eq!(
                misc::SystemParametersInfoW(
                    SPI_SETLOGICALDPIOVERRIDE,
                    1,
                    null_mut(),
                    SPIF_UPDATEINIFILE
                ),
                TRUE
            );
            assert_eq!(
                misc::SystemParametersInfoW(
                    SPI_GETLOGICALDPIOVERRIDE,
                    0,
                    (&mut rel as *mut i32).cast(),
                    0
                ),
                TRUE
            );
            assert_eq!(rel, 0);
            assert_eq!(GetScalingOverride(raw1.as_mut_ptr().add(1)), S_OK);
            assert_eq!(raw1[1], 0);

            // Cleanup registrations and window.
            assert_eq!(
                super::super::scales::RevokeScaleChangeNotifications(0, dev_cookie),
                S_OK
            );
            assert_eq!(
                super::super::scale54::RevokeScaleChangeNotificationsForWindow(
                    hwnd,
                    win_sink_cookie
                ),
                S_OK
            );
            assert_eq!(
                super::super::scale54::RevokeScaleChangeNotificationsForWindow(
                    hwnd,
                    win_msg_cookie
                ),
                S_OK
            );
            assert_eq!(dev_sink.refs.load(Ordering::SeqCst), 1);
            assert_eq!(win_sink.refs.load(Ordering::SeqCst), 1);
            assert_ne!(window::DestroyWindow(hwnd), FALSE);
            assert_ne!(class::UnregisterClassW(name.as_ptr(), null_mut()), FALSE);
        });
    }

    #[test]
    fn can_override_false_at_max_scale_and_all_monitors_atomic() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        // At 500% (max scale index 11), min_rel = -11, max_rel = 0 -> CanOverrideScaleFactor == FALSE.
        display::with_test_displays(single_screen(5.0), || unsafe {
            assert_eq!(CanOverrideScaleFactor(), FALSE);
            let mut info = [0i32; 3];
            assert_eq!(
                misc::SystemParametersInfoW(
                    SPI_GETLOGICALDPIOVERRIDESTATUS,
                    12,
                    info.as_mut_ptr().cast(),
                    0
                ),
                TRUE
            );
            assert_eq!(info, [-11, 0, 0]);
            assert_eq!(
                misc::SystemParametersInfoW(
                    SPI_SETLOGICALDPIOVERRIDE,
                    1,
                    null_mut(),
                    SPIF_UPDATEINIFILE
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        });

        // Multi-monitor 0x00A6 updates all monitors atomically or rolls back cleanly.
        let dual = display::build_displays(
            &[
                ScreenDesc {
                    id: 201,
                    frame_pt: (0.0, 0.0, 1920.0, 1080.0),
                    visible_pt: (0.0, 0.0, 1920.0, 1040.0),
                    backing_scale: 2.0, // rec=4, range -4..=7
                    refresh_hz: 60,
                    name: "Primary".into(),
                },
                ScreenDesc {
                    id: 202,
                    frame_pt: (1920.0, 0.0, 1920.0, 1080.0),
                    visible_pt: (1920.0, 0.0, 1920.0, 1080.0),
                    backing_scale: 1.0, // rec=0, range 0..=11
                    refresh_hz: 60,
                    name: "Secondary".into(),
                },
            ],
            28.0,
            true,
        );
        display::with_test_displays(dual, || unsafe {
            // Step -1 valid on Primary (-4..=7) but invalid on Secondary (0..=11):
            // 0x00A6 rejects atomically without mutating Primary.
            assert_eq!(
                misc::SystemParametersInfoW(
                    SPI_SETDESKTOPDPISCALING,
                    (-1i32) as u32,
                    null_mut(),
                    SPIF_UPDATEINIFILE
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(query_source_dpi_scale(0), Ok([-4, 0, 7]));
            assert_eq!(query_source_dpi_scale(1), Ok([0, 0, 11]));

            // Step +1 valid on both: updates Primary (200%->225%) and Secondary (100%->125%).
            assert_eq!(
                misc::SystemParametersInfoW(
                    SPI_SETDESKTOPDPISCALING,
                    1,
                    null_mut(),
                    SPIF_UPDATEINIFILE
                ),
                TRUE
            );
            assert_eq!(query_source_dpi_scale(0), Ok([-4, 1, 7]));
            assert_eq!(query_source_dpi_scale(1), Ok([0, 1, 11]));
            assert_eq!(monitor::dpi_for_source(0), Some(216));
            assert_eq!(monitor::dpi_for_source(1), Some(120));

            // Restore both to 0.
            assert_eq!(
                misc::SystemParametersInfoW(
                    SPI_SETDESKTOPDPISCALING,
                    0,
                    null_mut(),
                    SPIF_UPDATEINIFILE
                ),
                TRUE
            );
        });
    }

    #[test]
    fn negative_pointers_sizes_ranges_and_for_dpi_rejection() {
        let _guard = TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        display::with_test_displays(single_screen(1.0), || unsafe {
            // #226 rejects NULL and read-only buffers with E_POINTER.
            assert_eq!(GetScalingOverride(null_mut()), E_POINTER);
            let ro = VirtualAlloc(null_mut(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READONLY);
            assert!(!ro.is_null());
            assert_eq!(GetScalingOverride(ro.cast()), E_POINTER);

            // SPI 0x009E rejects NULL (ERROR_INVALID_PARAMETER) and read-only (ERROR_NOACCESS).
            assert_eq!(
                misc::SystemParametersInfoW(SPI_GETLOGICALDPIOVERRIDE, 0, null_mut(), 0),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                misc::SystemParametersInfoW(SPI_GETLOGICALDPIOVERRIDE, 0, ro.cast(), 0),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);

            // SPI 0x00A7 / 0x00A5 reject uiParam != 12, NULL, and read-only buffers.
            let mut info = [0i32; 3];
            for bad_size in [0u32, 4, 8, 16] {
                assert_eq!(
                    misc::SystemParametersInfoW(
                        SPI_GETLOGICALDPIOVERRIDESTATUS,
                        bad_size,
                        info.as_mut_ptr().cast(),
                        0
                    ),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }
            assert_eq!(
                misc::SystemParametersInfoW(SPI_GETLOGICALDPIOVERRIDESTATUS, 12, null_mut(), 0),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                misc::SystemParametersInfoW(SPI_GETLOGICALDPIOVERRIDESTATUS, 12, ro.cast(), 0),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_NOACCESS);

            assert_ne!(VirtualFree(ro, 0, MEM_RELEASE), FALSE);

            // SPI 0x009F / 0x00A6 reject out-of-range steps (including dry-run without SPIF_UPDATEINIFILE).
            for bad_step in [-12i32, 12, i32::MIN, i32::MAX] {
                assert_eq!(
                    misc::SystemParametersInfoW(
                        SPI_SETLOGICALDPIOVERRIDE,
                        bad_step as u32,
                        null_mut(),
                        0
                    ),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            }
            // On 100% display (min_rel = 0), step -1 fails with SPIF_UPDATEINIFILE.
            assert_eq!(
                misc::SystemParametersInfoW(
                    SPI_SETLOGICALDPIOVERRIDE,
                    (-1i32) as u32,
                    null_mut(),
                    SPIF_UPDATEINIFILE
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // SystemParametersInfoForDpi rejects all 5 scaling-override actions.
            let mut rel = 0i32;
            assert_eq!(
                misc::SystemParametersInfoForDpi(
                    SPI_GETLOGICALDPIOVERRIDE,
                    0,
                    (&mut rel as *mut i32).cast(),
                    0,
                    96
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
            assert_eq!(
                misc::SystemParametersInfoForDpi(
                    SPI_GETLOGICALDPIOVERRIDESTATUS,
                    12,
                    info.as_mut_ptr().cast(),
                    0,
                    96
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

            // ResultFromKnownLastError mapping parity with retail shcore.dll.
            crate::teb::set_last_error(0);
            assert_eq!(result_from_known_last_error(), E_FAIL);
            crate::teb::set_last_error(err::ERROR_INVALID_PARAMETER);
            assert_eq!(result_from_known_last_error(), 0x8007_0057u32 as HRESULT);
            crate::teb::set_last_error(err::ERROR_ACCESS_DENIED);
            assert_eq!(result_from_known_last_error(), 0x8007_0005u32 as HRESULT);
        });
    }
}
