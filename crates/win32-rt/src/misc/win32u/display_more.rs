//! Verified guest-only Win64 CCD display-configuration, DDC/CI, and GDI DPI
//! scaling syscalls (`win32u::display_more`) using existing display, monitor,
//! `dxva2`, and `gdi32` providers with zero host display side effects.
//!
//! # Exports
//! - `NtUserSetDisplayConfig`: 5-arg Win32 error-code CCD apply/validate
//!   syscall backed by `user32::monitor::SetDisplayConfig` (`config.rs`).
//! - `NtUserDisplayConfigSetDeviceInfo`: 1-arg `NTSTATUS` CCD device-info
//!   setter with strict adapter LUID/target/reserved-bit validation, backing
//!   guest-only `SET_TARGET_PERSISTENCE` (5), `SET_SUPPORT_VIRTUAL_RESOLUTION`
//!   (8), and `SET_SOURCE_DPI_SCALE` (-4), and returning `STATUS_NOT_SUPPORTED`
//!   for SDR-only advanced-color / HDR / WCG / unavailable specialization.
//! - `NtGdiDDCCISaveCurrentSettings`: 1-arg `NTSTATUS` DDC/CI physical-monitor
//!   save backed by `dxva2::SaveCurrentMonitorSettings`, preserving `LastError`.
//! - `NtGdiGetDCDpiScaleValue`: 1-arg integer GDI DPI scale query for a live DC
//!   (`0` for invalid/non-DC handles, `1` for unscaled DCs, `>= 1` for
//!   `DPI_AWARENESS_CONTEXT_UNAWARE_GDISCALED` DCs from guest monitor DPI).
//! - `NtGdiGetBitmapDpiScaleValue`: 1-arg integer GDI DPI scale query for a
//!   bitmap (`1` for invalid/unselected/unscaled bitmaps, or the selected DC's
//!   GDI DPI scale factor).
//! - `NtGdiScaleRgn`: 2-arg in-place GDI region scaling by the DC's GDI DPI
//!   scale factor, observed via `GetRgnBox` / `PtInRegion` / `GetRegionData`.
//! - `NtGdiScaleValues`: 3-arg in-place signed 32-bit coordinate array scaling
//!   by the DC's GDI DPI scale factor, atomic on overflow.
//!
//! # Primary sources
//! - System Informer (`winsiderss/systeminformer` `phnt/include/ntuser.h`,
//!   `phnt/include/ntgdi.h`, MIT/CC0) for live-verified `NtGdiScaleValues`,
//!   `GetBitmapDpiScaleValue`, `ScaleRgn`, `DDCCISaveCurrentSettings`, and
//!   `NtUserDisplayConfigSetDeviceInfo` / `NtUserSetDisplayConfig` contracts.
//! - `mingw-w64` (`lib32/user32.def`, `lib32/gdi32.def`, `include/wingdi.h`)
//!   for stdcall arities and `DISPLAYCONFIG_*` structure layouts.
//! - Wine 12 (`include/wingdi.h`, `include/ntuser.h`, `dlls/user32/sysparams.c`,
//!   `dlls/user32/tests/monitor.c`, `dlls/win32u/tests/win32u.c`,
//!   LGPL-2.1-or-later) for CCD `SET_SOURCE_DPI_SCALE` / `GET_SOURCE_DPI_SCALE`
//!   and `NtUserDisplayConfig*DeviceInfo` `NTSTATUS` / LUID behavior.
//! - Microsoft Learn (`SetDisplayConfig`, `DisplayConfigSetDeviceInfo`,
//!   `SaveCurrentMonitorSettings`).
//!
//! # Documented limits
//! - All CCD mode, topology, boot-persistence, virtual-resolution, and source
//!   DPI scale mutations stay strictly inside the guest display session and are
//!   never pushed to host macOS/iOS display hardware.
//! - SDR-only virtual displays report `STATUS_NOT_SUPPORTED` for
//!   `SET_ADVANCED_COLOR_STATE`, `SET_HDR_STATE`, `SET_WCG_STATE`, and
//!   `SET_MONITOR_SPECIALIZATION` after full header, size, LUID, target, and
//!   reserved-bit validation.
//! - Saved DDC/CI settings survive guest handle recreation within the process.
//! - GDI DPI scaling (`NtGdiGetDCDpiScaleValue`, `NtGdiGetBitmapDpiScaleValue`,
//!   `NtGdiScaleRgn`, `NtGdiScaleValues`) derives integer scale plateaus
//!   `ceil(dpi / 96)` from `DPI_AWARENESS_CONTEXT_UNAWARE_GDISCALED` windows /
//!   threads and guest monitor DPI without modifying `gdi32` DC internals.

use crate::misc::{
    dxva2,
    gdi32::{self, GdiRect},
};
use crate::types::{err, BOOL, FALSE, HANDLE, HWND, NTSTATUS, TRUE};
use crate::user32::{misc as u32_misc, monitor, window, RECT};

const STATUS_SUCCESS: NTSTATUS = 0;
const STATUS_INVALID_HANDLE: NTSTATUS = 0xc000_0008u32 as NTSTATUS;
const STATUS_INVALID_PARAMETER: NTSTATUS = 0xc000_000du32 as NTSTATUS;
const WORK_AREA_DENIED: NTSTATUS = 0xc000_0022u32 as NTSTATUS;

/// PHNT ntuser.h: HMONITOR and an input RECT. Restrict changes to the
/// registered guest shell thread and the active guest display session.
pub unsafe extern "win64" fn NtUserSetMonitorWorkArea(hmon: usize, work: *const RECT) -> NTSTATUS {
    let Some(shell) = window::get(window::GetShellWindow() as usize) else {
        return WORK_AREA_DENIED;
    };
    if shell.tid != crate::teb::thread_id() || shell.data().destroying {
        return WORK_AREA_DENIED;
    }
    let mut bytes = [0u8; 16];
    if crate::kernel32::memory::read_guest_io_bytes(work.cast(), &mut bytes).is_err() {
        return 0xc000_0005u32 as NTSTATUS;
    }
    let rect = bytes.as_ptr().cast::<RECT>().read_unaligned();
    if rect.left >= rect.right || rect.top >= rect.bottom {
        return STATUS_INVALID_PARAMETER;
    }
    match monitor::set_monitor_work_area(hmon, rect) {
        Some(true) => STATUS_SUCCESS,
        Some(false) => STATUS_INVALID_PARAMETER,
        None => STATUS_INVALID_HANDLE,
    }
}

/// PHNT ntuser.h, Wine user32.spec #2559. Support the identity transform
/// for per-monitor-aware windows and owners, with no adjustment flags.
pub unsafe extern "win64" fn NtUserGetOwnerTransformedMonitorRect(
    hwnd: HWND,
    hmon: usize,
    flags: i32,
    out: *mut RECT,
) -> u32 {
    let Some(w) = window::get(hwnd as usize) else {
        return 0;
    };
    let Some(rect) = monitor::monitor_bounds(hmon) else {
        return 0;
    };
    let owner = {
        let data = w.data();
        if data.destroying || flags != 0 {
            return 0;
        }
        data.owner
    };
    for handle in [hwnd as usize, owner] {
        if handle != 0
            && u32_misc::GetAwarenessFromDpiAwarenessContext(
                u32_misc::GetWindowDpiAwarenessContext(handle as HWND),
            ) != 2
        {
            return 0;
        }
    }
    let bytes = std::slice::from_raw_parts((&raw const rect).cast::<u8>(), 16);
    crate::kernel32::memory::write_guest_io_bytes(out.cast(), bytes).is_ok() as u32
}

const OBJ_DC: u32 = 3;
const OBJ_MEMDC: u32 = 10;
const DPI_GDI_SCALED: u32 = 0x4000_0000;
const MAX_SCALE_VALUES: usize = 0x10_0000;

fn dpi_to_gdi_scale(dpi: u32) -> i32 {
    dpi.max(96).div_ceil(96) as i32
}

unsafe fn dc_dpi_scale(hdc: usize) -> Option<i32> {
    if hdc == 0 {
        return None;
    }
    let saved = crate::teb::last_error();
    let ty = gdi32::GetObjectType(hdc);
    crate::teb::set_last_error(saved);
    if ty != OBJ_DC && ty != OBJ_MEMDC {
        return None;
    }
    let hwnd = gdi32::dc_window_handle(hdc);
    if hwnd != 0 && hwnd != window::DESKTOP_HWND {
        let saved_ctx = crate::teb::last_error();
        let ctx = u32_misc::GetWindowDpiAwarenessContext(hwnd as HWND) as u32;
        crate::teb::set_last_error(saved_ctx);
        if ctx & DPI_GDI_SCALED != 0 {
            return Some(dpi_to_gdi_scale(monitor::dpi_for_window(hwnd)));
        }
        return Some(1);
    }
    let ctx = u32_misc::GetThreadDpiAwarenessContext() as u32;
    if ctx & DPI_GDI_SCALED != 0 {
        let dpi = gdi32::display_dc_source(hdc)
            .and_then(|src| monitor::dpi_for_source(src as usize))
            .unwrap_or_else(monitor::primary_dpi);
        return Some(dpi_to_gdi_scale(dpi));
    }
    Some(1)
}

/// Validates or applies a guest-only CCD display topology/mode configuration.
/// Matches `SetDisplayConfig` (`winuser.h`, `mingw-w64` `SetDisplayConfig@20`,
/// `phnt/include/ntuser.h` `\returns ERROR_SUCCESS if successful, or a Win32
/// error code on failure`) and sibling `NtUserQueryDisplayConfig` /
/// `NtUserGetDisplayConfigBufferSizes`.
pub unsafe extern "win64" fn NtUserSetDisplayConfig(
    num_path_array_elements: u32,
    path_array: *const u8,
    num_mode_info_array_elements: u32,
    mode_info_array: *const u8,
    flags: u32,
) -> i32 {
    monitor::SetDisplayConfig(
        num_path_array_elements,
        path_array,
        num_mode_info_array_elements,
        mode_info_array,
        flags,
    )
}

/// Sets guest-only CCD device information and returns `NTSTATUS`, symmetric
/// with `NtUserDisplayConfigGetDeviceInfo` (requires exact adapter LUID).
pub unsafe extern "win64" fn NtUserDisplayConfigSetDeviceInfo(packet: *const u8) -> NTSTATUS {
    monitor::nt_display_config_set_device_info(packet)
}

/// Saves current DDC/CI monitor settings for a live `dxva2` physical monitor
/// handle, returning `NTSTATUS` and preserving thread `LastError`.
pub unsafe extern "win64" fn NtGdiDDCCISaveCurrentSettings(hmonitor: HANDLE) -> NTSTATUS {
    let saved = crate::teb::last_error();
    let ok = dxva2::SaveCurrentMonitorSettings(hmonitor);
    let err_code = crate::teb::last_error();
    crate::teb::set_last_error(saved);
    if ok != FALSE {
        STATUS_SUCCESS
    } else if err_code == err::ERROR_INVALID_HANDLE {
        STATUS_INVALID_HANDLE
    } else {
        STATUS_INVALID_PARAMETER
    }
}

/// Queries the integer GDI DPI scaling factor for `hdc` (`0` for invalid or
/// non-DC handles, `1` for unscaled DCs, `>= 1` for `UNAWARE_GDISCALED` DCs).
pub unsafe extern "win64" fn NtGdiGetDCDpiScaleValue(hdc: usize) -> i32 {
    dc_dpi_scale(hdc).unwrap_or(0)
}

/// Queries the integer GDI DPI scaling factor associated with `hbm`.
/// Per live-verified `phnt/include/ntuser.h` (`GetBitmapDpiScaleValue`),
/// returns `1` for invalid, unselected, or unscaled bitmaps.
pub unsafe extern "win64" fn NtGdiGetBitmapDpiScaleValue(hbm: usize) -> i32 {
    if hbm == 0 {
        return 1;
    }
    let Some(hdc) = gdi32::dc_for_bitmap(hbm) else {
        return 1;
    };
    dc_dpi_scale(hdc).unwrap_or(1)
}

/// Scales a GDI region in place by the DC's integer GDI DPI scale factor.
/// Leaves the region unchanged when scale is `1` or on integer overflow.
pub unsafe extern "win64" fn NtGdiScaleRgn(hdc: usize, hrgn: usize) -> BOOL {
    let Some(scale) = dc_dpi_scale(hdc) else {
        return FALSE;
    };
    let Some(mut rgn) = gdi32::snapshot_region(hrgn) else {
        return FALSE;
    };
    if scale <= 1 || rgn.rects.is_empty() {
        return TRUE;
    }
    let mut extents = GdiRect {
        left: i32::MAX,
        top: i32::MAX,
        right: i32::MIN,
        bottom: i32::MIN,
    };
    for rect in &mut rgn.rects {
        let (Some(left), Some(top), Some(right), Some(bottom)) = (
            rect.left.checked_mul(scale),
            rect.top.checked_mul(scale),
            rect.right.checked_mul(scale),
            rect.bottom.checked_mul(scale),
        ) else {
            return FALSE;
        };
        *rect = GdiRect {
            left,
            top,
            right,
            bottom,
        };
        extents.left = extents.left.min(left);
        extents.top = extents.top.min(top);
        extents.right = extents.right.max(right);
        extents.bottom = extents.bottom.max(bottom);
    }
    rgn.extents = extents;
    if gdi32::replace_region(hrgn, rgn) == 0 {
        FALSE
    } else {
        TRUE
    }
}

/// Applies the DC's integer GDI DPI scale factor in place to `count` signed
/// 32-bit coordinates (`LPLONG`). Copies into temporary storage first and only
/// writes back on success; scale factor `1` leaves values unchanged.
pub unsafe extern "win64" fn NtGdiScaleValues(hdc: usize, values: *mut i32, count: u32) -> BOOL {
    let Some(scale) = dc_dpi_scale(hdc) else {
        return FALSE;
    };
    let n = count as usize;
    if n == 0 {
        return TRUE;
    }
    if n > MAX_SCALE_VALUES
        || !gdi32::guest_buffer(values, n, false)
        || !gdi32::guest_buffer(values, n, true)
    {
        return FALSE;
    }
    let mut tmp = Vec::new();
    if tmp.try_reserve_exact(n).is_err() {
        return FALSE;
    }
    for i in 0..n {
        let val = values.add(i).read_unaligned();
        let Some(scaled) = val.checked_mul(scale) else {
            return FALSE;
        };
        tmp.push(scaled);
    }
    if scale > 1 {
        for (i, &val) in tmp.iter().enumerate() {
            values.add(i).write_unaligned(val);
        }
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::macos::display;
    use crate::misc::win32u::{
        NtGdiDestroyPhysicalMonitor, NtUserDisplayConfigGetDeviceInfo,
        NtUserGetDisplayConfigBufferSizes, NtUserGetDpiForMonitor, NtUserQueryDisplayConfig,
    };
    use crate::user32::{class, ws, WNDPROC_HANDLE_DEF_WINDOW_W};
    use std::ptr::{null, null_mut};

    const STATUS_UNSUCCESSFUL: NTSTATUS = 0xc000_0001u32 as NTSTATUS;
    const STATUS_NOT_SUPPORTED: NTSTATUS = 0xc000_00bbu32 as NTSTATUS;

    const SDC_TOPOLOGY_INTERNAL: u32 = 0x01;
    const SDC_USE_SUPPLIED_DISPLAY_CONFIG: u32 = 0x20;
    const SDC_VALIDATE: u32 = 0x40;
    const SDC_APPLY: u32 = 0x80;
    const SDC_SAVE_TO_DATABASE: u32 = 0x200;
    const SDC_VIRTUAL_MODE_AWARE: u32 = 0x8000;

    const QDC_ONLY_ACTIVE_PATHS: u32 = 2;
    const QDC_VIRTUAL_MODE_AWARE: u32 = 0x10;
    const DISPLAYCONFIG_TARGET_FORCED_AVAILABILITY_BOOT: u32 = 4;

    const SET_TARGET_PERSISTENCE: u32 = 5;
    const GET_SUPPORT_VIRTUAL_RESOLUTION: u32 = 7;
    const SET_SUPPORT_VIRTUAL_RESOLUTION: u32 = 8;
    const SET_ADVANCED_COLOR_STATE: u32 = 10;
    const SET_MONITOR_SPECIALIZATION: u32 = 13;
    const SET_HDR_STATE: u32 = 16;
    const SET_WCG_STATE: u32 = 18;
    const GET_SOURCE_DPI_SCALE: u32 = (-3i32) as u32;
    const SET_SOURCE_DPI_SCALE: u32 = (-4i32) as u32;

    #[test]
    fn nt_set_display_config_validates_applies_and_restores_guest_session() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let d = display::build_displays_with_modes(
            &[display::ScreenDesc {
                id: 8101,
                frame_pt: (0.0, 0.0, 1920.0, 1080.0),
                visible_pt: (0.0, 0.0, 1920.0, 1040.0),
                backing_scale: 1.0,
                refresh_hz: 60,
                name: "NtCCD Primary".into(),
            }],
            &[],
            28.0,
            true,
        );
        display::with_test_displays(d, || {
            crate::macos::with_single_surface_mode(false, || unsafe {
                let mut paths_raw = [0x31u8; 74];
                let mut modes_raw = [0x52u8; 194];
                let p = paths_raw.as_mut_ptr().add(1);
                let m = modes_raw.as_mut_ptr().add(1);
                let (mut np, mut nm) = (0u32, 0u32);
                assert_eq!(
                    NtUserGetDisplayConfigBufferSizes(
                        QDC_ONLY_ACTIVE_PATHS | QDC_VIRTUAL_MODE_AWARE,
                        &mut np,
                        &mut nm,
                    ),
                    0
                );
                assert_eq!((np, nm), (1, 3));
                assert_eq!(
                    NtUserQueryDisplayConfig(
                        QDC_ONLY_ACTIVE_PATHS | QDC_VIRTUAL_MODE_AWARE,
                        &mut np,
                        p,
                        &mut nm,
                        m,
                        null_mut(),
                    ),
                    0
                );

                // Negative checks: conflicting flags, missing VIRTUAL flag, null paths.
                assert_eq!(
                    NtUserSetDisplayConfig(
                        np,
                        p,
                        nm,
                        m,
                        SDC_VALIDATE
                            | SDC_APPLY
                            | SDC_USE_SUPPLIED_DISPLAY_CONFIG
                            | SDC_VIRTUAL_MODE_AWARE,
                    ),
                    err::ERROR_INVALID_PARAMETER as i32
                );
                assert_eq!(
                    NtUserSetDisplayConfig(
                        np,
                        p,
                        nm,
                        m,
                        SDC_VALIDATE | SDC_USE_SUPPLIED_DISPLAY_CONFIG,
                    ),
                    err::ERROR_INVALID_PARAMETER as i32
                );
                assert_eq!(
                    NtUserSetDisplayConfig(
                        0,
                        null(),
                        0,
                        null(),
                        SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG,
                    ),
                    err::ERROR_INVALID_PARAMETER as i32
                );
                assert_eq!(
                    NtUserSetDisplayConfig(
                        np,
                        p,
                        nm,
                        m,
                        SDC_VALIDATE | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_VIRTUAL_MODE_AWARE,
                    ),
                    0
                );

                // Apply 1280x720 supplied mode, reject unsupported 1291x720, then restore database.
                assert_eq!(
                    NtUserQueryDisplayConfig(
                        QDC_ONLY_ACTIVE_PATHS,
                        &mut np,
                        p,
                        &mut nm,
                        m,
                        null_mut(),
                    ),
                    0
                );
                assert_eq!((np, nm), (1, 2));
                p.add(32).cast::<u32>().write_unaligned(u32::MAX);
                m.add(16).cast::<u32>().write_unaligned(1280);
                m.add(20).cast::<u32>().write_unaligned(720);
                assert_eq!(
                    NtUserSetDisplayConfig(
                        np,
                        p,
                        1,
                        m,
                        SDC_VALIDATE | SDC_USE_SUPPLIED_DISPLAY_CONFIG,
                    ),
                    0
                );
                assert_eq!(monitor::primary_rect().width(), 1920);
                assert_eq!(
                    NtUserSetDisplayConfig(
                        np,
                        p,
                        1,
                        m,
                        SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG,
                    ),
                    0
                );
                assert_eq!(monitor::primary_rect().width(), 1280);
                assert_eq!(monitor::primary_rect().height(), 720);

                m.add(16).cast::<u32>().write_unaligned(1291);
                assert_eq!(
                    NtUserSetDisplayConfig(
                        np,
                        p,
                        1,
                        m,
                        SDC_APPLY | SDC_USE_SUPPLIED_DISPLAY_CONFIG | SDC_SAVE_TO_DATABASE,
                    ),
                    1610 // ERROR_BAD_CONFIGURATION
                );
                assert_eq!(monitor::primary_rect().width(), 1280);

                assert_eq!(
                    NtUserSetDisplayConfig(0, null(), 0, null(), SDC_TOPOLOGY_INTERNAL | SDC_APPLY),
                    0
                );
                assert_eq!(monitor::primary_rect().width(), 1920);
                assert_eq!(
                    (paths_raw[0], paths_raw[73], modes_raw[0], modes_raw[193]),
                    (0x31, 0x31, 0x52, 0x52)
                );
            });
        });
    }

    #[test]
    fn nt_display_config_set_device_info_roundtrips_and_enforces_strict_luid() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let d = display::build_displays(
            &[
                display::ScreenDesc {
                    id: 8102,
                    frame_pt: (0.0, 0.0, 1920.0, 1080.0),
                    visible_pt: (0.0, 0.0, 1920.0, 1040.0),
                    backing_scale: 1.0,
                    refresh_hz: 60,
                    name: "NtCCD Left".into(),
                },
                display::ScreenDesc {
                    id: 8103,
                    frame_pt: (1920.0, 0.0, 1512.0, 982.0),
                    visible_pt: (1920.0, 0.0, 1512.0, 950.0),
                    backing_scale: 2.0,
                    refresh_hz: 120,
                    name: "NtCCD Right".into(),
                },
            ],
            28.0,
            true,
        );
        display::with_test_displays(d, || unsafe {
            let (mut np, mut nm) = (0u32, 0u32);
            assert_eq!(
                NtUserGetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm),
                0
            );
            assert_eq!((np, nm), (2, 4));
            let mut paths = vec![0u8; (np as usize) * 72];
            let mut modes = vec![0u8; (nm as usize) * 64];
            assert_eq!(
                NtUserQueryDisplayConfig(
                    QDC_ONLY_ACTIVE_PATHS,
                    &mut np,
                    paths.as_mut_ptr(),
                    &mut nm,
                    modes.as_mut_ptr(),
                    null_mut(),
                ),
                0
            );
            let luid = paths.as_ptr().cast::<u64>().read_unaligned();
            assert_ne!(luid, 0);

            // Negative checks: null, unmapped, short header, short payload, unknown/GET type,
            // zero/wrong LUID, bad target id, reserved bits, out-of-range DPI step, unsupported HW sets.
            assert_eq!(
                NtUserDisplayConfigSetDeviceInfo(null()),
                STATUS_UNSUCCESSFUL
            );
            assert_eq!(
                NtUserDisplayConfigSetDeviceInfo(1usize as *const u8),
                STATUS_UNSUCCESSFUL
            );

            let mut pkt_raw = [0xaau8; 320];
            let pkt = pkt_raw.as_mut_ptr().add(1); // unaligned

            pkt.cast::<u32>().write_unaligned(SET_TARGET_PERSISTENCE);
            pkt.add(4).cast::<u32>().write_unaligned(16);
            assert_eq!(NtUserDisplayConfigSetDeviceInfo(pkt), STATUS_UNSUCCESSFUL);

            pkt.add(4).cast::<u32>().write_unaligned(20);
            assert_eq!(
                NtUserDisplayConfigSetDeviceInfo(pkt),
                STATUS_INVALID_PARAMETER
            );

            pkt.cast::<u32>()
                .write_unaligned(GET_SUPPORT_VIRTUAL_RESOLUTION);
            pkt.add(4).cast::<u32>().write_unaligned(24);
            pkt.add(8).cast::<u64>().write_unaligned(luid);
            pkt.add(16).cast::<u32>().write_unaligned(0);
            pkt.add(20).cast::<u32>().write_unaligned(0);
            assert_eq!(
                NtUserDisplayConfigSetDeviceInfo(pkt),
                STATUS_INVALID_PARAMETER
            );

            // Zero and mismatched LUID must fail in strict syscall mode.
            pkt.cast::<u32>().write_unaligned(SET_TARGET_PERSISTENCE);
            pkt.add(8).cast::<u64>().write_unaligned(0);
            assert_eq!(NtUserDisplayConfigSetDeviceInfo(pkt), STATUS_UNSUCCESSFUL);
            pkt.add(8).cast::<u64>().write_unaligned(luid ^ 0x5555);
            assert_eq!(NtUserDisplayConfigSetDeviceInfo(pkt), STATUS_UNSUCCESSFUL);

            // Out-of-range target id.
            pkt.add(8).cast::<u64>().write_unaligned(luid);
            pkt.add(16).cast::<u32>().write_unaligned(9);
            assert_eq!(NtUserDisplayConfigSetDeviceInfo(pkt), STATUS_UNSUCCESSFUL);

            // Reserved bits rejected.
            pkt.add(16).cast::<u32>().write_unaligned(1);
            pkt.add(20).cast::<u32>().write_unaligned(0x10);
            assert_eq!(
                NtUserDisplayConfigSetDeviceInfo(pkt),
                STATUS_INVALID_PARAMETER
            );

            // SET_TARGET_PERSISTENCE on target 1 observed in QueryDisplayConfig statusFlags.
            pkt.add(20).cast::<u32>().write_unaligned(1);
            assert_eq!(NtUserDisplayConfigSetDeviceInfo(pkt), STATUS_SUCCESS);
            assert_eq!(
                NtUserQueryDisplayConfig(
                    QDC_ONLY_ACTIVE_PATHS,
                    &mut np,
                    paths.as_mut_ptr(),
                    &mut nm,
                    modes.as_mut_ptr(),
                    null_mut(),
                ),
                0
            );
            assert_eq!(
                paths.as_ptr().add(64).cast::<u32>().read_unaligned()
                    & DISPLAYCONFIG_TARGET_FORCED_AVAILABILITY_BOOT,
                0
            );
            assert_ne!(
                paths.as_ptr().add(72 + 64).cast::<u32>().read_unaligned()
                    & DISPLAYCONFIG_TARGET_FORCED_AVAILABILITY_BOOT,
                0
            );
            pkt.add(20).cast::<u32>().write_unaligned(0);
            assert_eq!(NtUserDisplayConfigSetDeviceInfo(pkt), STATUS_SUCCESS);

            // SET_SUPPORT_VIRTUAL_RESOLUTION roundtrip via NtUserDisplayConfigGetDeviceInfo.
            pkt.cast::<u32>()
                .write_unaligned(SET_SUPPORT_VIRTUAL_RESOLUTION);
            pkt.add(4).cast::<u32>().write_unaligned(24);
            pkt.add(8).cast::<u64>().write_unaligned(luid);
            pkt.add(16).cast::<u32>().write_unaligned(0);
            pkt.add(20).cast::<u32>().write_unaligned(1);
            assert_eq!(NtUserDisplayConfigSetDeviceInfo(pkt), STATUS_SUCCESS);
            let mut get_vr = [0u8; 24];
            get_vr
                .as_mut_ptr()
                .cast::<u32>()
                .write_unaligned(GET_SUPPORT_VIRTUAL_RESOLUTION);
            get_vr.as_mut_ptr().add(4).cast::<u32>().write_unaligned(24);
            get_vr
                .as_mut_ptr()
                .add(8)
                .cast::<u64>()
                .write_unaligned(luid);
            get_vr.as_mut_ptr().add(16).cast::<u32>().write_unaligned(0);
            assert_eq!(
                NtUserDisplayConfigGetDeviceInfo(get_vr.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(get_vr.as_ptr().add(20).cast::<u32>().read_unaligned(), 1);
            pkt.add(20).cast::<u32>().write_unaligned(0);
            assert_eq!(NtUserDisplayConfigSetDeviceInfo(pkt), STATUS_SUCCESS);

            // SET_SOURCE_DPI_SCALE roundtrip observed via GET_SOURCE_DPI_SCALE & NtUserGetDpiForMonitor.
            let hmon0 = monitor::hmonitor_for_id(8102);
            let hmon1 = monitor::hmonitor_for_id(8103);
            assert_ne!(hmon0, 0);
            assert_ne!(hmon1, 0);

            pkt.cast::<u32>().write_unaligned(SET_SOURCE_DPI_SCALE);
            pkt.add(4).cast::<u32>().write_unaligned(24);
            pkt.add(8).cast::<u64>().write_unaligned(luid);
            pkt.add(16).cast::<u32>().write_unaligned(0);
            pkt.add(20).cast::<i32>().write_unaligned(-1); // out of range for 100% primary
            assert_eq!(
                NtUserDisplayConfigSetDeviceInfo(pkt),
                STATUS_INVALID_PARAMETER
            );

            pkt.add(20).cast::<i32>().write_unaligned(4); // 200% = 192 DPI
            assert_eq!(NtUserDisplayConfigSetDeviceInfo(pkt), STATUS_SUCCESS);
            let (mut dx, mut dy) = (0u32, 0u32);
            assert_eq!(NtUserGetDpiForMonitor(hmon0, 0, &mut dx, &mut dy), TRUE);
            assert_eq!((dx, dy), (192, 192));

            pkt.add(16).cast::<u32>().write_unaligned(1);
            pkt.add(20).cast::<i32>().write_unaligned(-4); // 200% -> 100% = 96 DPI
            assert_eq!(NtUserDisplayConfigSetDeviceInfo(pkt), STATUS_SUCCESS);
            assert_eq!(NtUserGetDpiForMonitor(hmon1, 0, &mut dx, &mut dy), TRUE);
            assert_eq!((dx, dy), (96, 96));

            let mut get_dpi = [0u8; 32];
            get_dpi
                .as_mut_ptr()
                .cast::<u32>()
                .write_unaligned(GET_SOURCE_DPI_SCALE);
            get_dpi
                .as_mut_ptr()
                .add(4)
                .cast::<u32>()
                .write_unaligned(32);
            get_dpi
                .as_mut_ptr()
                .add(8)
                .cast::<u64>()
                .write_unaligned(luid);
            get_dpi
                .as_mut_ptr()
                .add(16)
                .cast::<u32>()
                .write_unaligned(1);
            assert_eq!(
                NtUserDisplayConfigGetDeviceInfo(get_dpi.as_mut_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(get_dpi.as_ptr().add(20).cast::<i32>().read_unaligned(), -4);
            assert_eq!(get_dpi.as_ptr().add(24).cast::<i32>().read_unaligned(), -4);
            assert_eq!(get_dpi.as_ptr().add(28).cast::<i32>().read_unaligned(), 7);

            // Restore both sources to recommended scale.
            pkt.add(16).cast::<u32>().write_unaligned(0);
            pkt.add(20).cast::<i32>().write_unaligned(0);
            assert_eq!(NtUserDisplayConfigSetDeviceInfo(pkt), STATUS_SUCCESS);
            pkt.add(16).cast::<u32>().write_unaligned(1);
            pkt.add(20).cast::<i32>().write_unaligned(0);
            assert_eq!(NtUserDisplayConfigSetDeviceInfo(pkt), STATUS_SUCCESS);

            // Hardware-unsupported SDR/specialization setters validate size & return STATUS_NOT_SUPPORTED.
            for ty in [SET_ADVANCED_COLOR_STATE, SET_HDR_STATE, SET_WCG_STATE] {
                pkt.cast::<u32>().write_unaligned(ty);
                pkt.add(4).cast::<u32>().write_unaligned(24);
                pkt.add(8).cast::<u64>().write_unaligned(luid);
                pkt.add(16).cast::<u32>().write_unaligned(0);
                pkt.add(20).cast::<u32>().write_unaligned(1);
                assert_eq!(NtUserDisplayConfigSetDeviceInfo(pkt), STATUS_NOT_SUPPORTED);
            }
            pkt.cast::<u32>()
                .write_unaligned(SET_MONITOR_SPECIALIZATION);
            pkt.add(4).cast::<u32>().write_unaligned(24);
            assert_eq!(
                NtUserDisplayConfigSetDeviceInfo(pkt),
                STATUS_INVALID_PARAMETER
            );
            pkt.add(4).cast::<u32>().write_unaligned(312);
            pkt.add(20).cast::<u32>().write_unaligned(0);
            assert_eq!(NtUserDisplayConfigSetDeviceInfo(pkt), STATUS_NOT_SUPPORTED);
            assert_eq!(pkt_raw[0], 0xaa);
        });
    }

    #[test]
    fn nt_gdi_ddcci_save_current_settings_validates_live_handle_and_preserves_last_error() {
        unsafe {
            crate::teb::set_last_error(0x3141);
            assert_eq!(
                NtGdiDDCCISaveCurrentSettings(null_mut()),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(crate::teb::last_error(), 0x3141);
            assert_eq!(
                NtGdiDDCCISaveCurrentSettings(0xdead_beefusize as HANDLE),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(crate::teb::last_error(), 0x3141);

            let hmon = monitor::MonitorFromPoint(0, 2);
            assert_ne!(hmon, 0);
            let mut pm = std::mem::zeroed::<dxva2::PHYSICAL_MONITOR>();
            assert_eq!(
                dxva2::GetPhysicalMonitorsFromHMONITOR(hmon as HANDLE, 1, &mut pm),
                TRUE
            );
            assert!(!pm.h_physical_monitor.is_null());

            let (mut lo, mut original, mut hi) = (0, 0, 0);
            assert_eq!(
                dxva2::GetMonitorBrightness(pm.h_physical_monitor, &mut lo, &mut original, &mut hi),
                TRUE
            );
            let saved = (original + 1) % 101;
            assert_eq!(
                dxva2::SetMonitorBrightness(pm.h_physical_monitor, saved),
                TRUE
            );
            crate::teb::set_last_error(0x2718);
            assert_eq!(
                NtGdiDDCCISaveCurrentSettings(pm.h_physical_monitor),
                STATUS_SUCCESS
            );
            assert_eq!(crate::teb::last_error(), 0x2718);

            assert_eq!(
                dxva2::SetMonitorBrightness(pm.h_physical_monitor, original),
                TRUE
            );
            assert_eq!(
                NtGdiDestroyPhysicalMonitor(pm.h_physical_monitor),
                STATUS_SUCCESS
            );
            assert_eq!(
                NtGdiDDCCISaveCurrentSettings(pm.h_physical_monitor),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(crate::teb::last_error(), 0x2718);
            assert_eq!(
                dxva2::GetPhysicalMonitorsFromHMONITOR(hmon as HANDLE, 1, &mut pm),
                TRUE
            );
            let mut current = 0;
            assert_eq!(
                dxva2::GetMonitorBrightness(pm.h_physical_monitor, &mut lo, &mut current, &mut hi),
                TRUE
            );
            assert_eq!(current, saved);
            assert_eq!(
                dxva2::SetMonitorBrightness(pm.h_physical_monitor, original),
                TRUE
            );
            assert_eq!(dxva2::SaveCurrentSettings(pm.h_physical_monitor), TRUE);
            assert_eq!(
                NtGdiDestroyPhysicalMonitor(pm.h_physical_monitor),
                STATUS_SUCCESS
            );
        }
    }

    #[test]
    fn nt_gdi_dpi_scale_queries_and_transforms_observe_context_and_monitor_dpi() {
        let _serial = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|p| p.into_inner());
        let d = display::build_displays(
            &[display::ScreenDesc {
                id: 8104,
                frame_pt: (0.0, 0.0, 1512.0, 982.0),
                visible_pt: (0.0, 0.0, 1512.0, 950.0),
                backing_scale: 2.0,
                refresh_hz: 120,
                name: "GdiScale Retina".into(),
            }],
            28.0,
            true,
        );
        display::with_test_displays(d, || unsafe {
            let cls = crate::strings::to_wide_z("DispMoreGdiScaleCls");
            let wc = class::WNDCLASSEX {
                cb_size: std::mem::size_of::<class::WNDCLASSEX>() as u32,
                style: 0,
                wndproc: WNDPROC_HANDLE_DEF_WINDOW_W,
                cls_extra: 0,
                wnd_extra: 0,
                instance: 0,
                icon: 0,
                cursor: 0,
                background: 0,
                menu_name: 0,
                class_name: cls.as_ptr() as usize,
                icon_sm: 0,
            };
            let _ = class::RegisterClassExW(&wc);

            // Negative checks for invalid handles and pointers.
            let rgn = gdi32::CreateRectRgn(10, -5, 30, 15);
            assert_ne!(rgn, 0);
            assert_eq!(NtGdiGetDCDpiScaleValue(0), 0);
            assert_eq!(NtGdiGetDCDpiScaleValue(0xdead_beef), 0);
            assert_eq!(NtGdiGetDCDpiScaleValue(rgn), 0);
            assert_eq!(NtGdiGetBitmapDpiScaleValue(0), 1);
            assert_eq!(NtGdiGetBitmapDpiScaleValue(0xdead_beef), 1);
            assert_eq!(NtGdiScaleRgn(0, rgn), FALSE);
            assert_eq!(NtGdiScaleValues(0, null_mut(), 1), FALSE);

            // 1. Per-Monitor V2 window -> GDI scale factor is 1.
            let old_ctx = u32_misc::SetThreadDpiAwarenessContext(-4);
            let pm2_hwnd = window::CreateWindowExW(
                0,
                cls.as_ptr(),
                null(),
                ws::POPUP,
                10,
                10,
                200,
                120,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!pm2_hwnd.is_null());
            let hmon = monitor::MonitorFromWindow(pm2_hwnd, 1);
            let mut bounds = RECT::default();
            assert_eq!(
                NtUserGetOwnerTransformedMonitorRect(pm2_hwnd, hmon, 0, &mut bounds),
                1
            );
            assert_eq!(bounds, monitor::primary_rect());
            assert_eq!(
                NtUserGetOwnerTransformedMonitorRect(pm2_hwnd, hmon, 1, &mut bounds),
                0
            );
            assert_eq!(
                NtUserGetOwnerTransformedMonitorRect(pm2_hwnd, 0, 0, &mut bounds),
                0
            );
            assert_eq!(
                NtUserGetOwnerTransformedMonitorRect(pm2_hwnd, hmon, 0, null_mut()),
                0
            );
            let saved = monitor::primary_work_area();
            let work = RECT {
                bottom: saved.bottom - 20,
                ..saved
            };
            assert_eq!(NtUserSetMonitorWorkArea(hmon, &work), WORK_AREA_DENIED);
            assert_eq!(window::SetShellWindow(pm2_hwnd), TRUE);
            assert_eq!(NtUserSetMonitorWorkArea(0, &work), STATUS_INVALID_HANDLE);
            assert_eq!(NtUserSetMonitorWorkArea(hmon, &work), STATUS_SUCCESS);
            assert_eq!(monitor::work_area_for_window(pm2_hwnd as usize), work);
            bounds.right += 1;
            assert_eq!(
                NtUserSetMonitorWorkArea(hmon, &bounds),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(monitor::primary_work_area(), work);
            assert_eq!(NtUserSetMonitorWorkArea(hmon, &saved), STATUS_SUCCESS);
            let pm2_dc = window::GetDC(pm2_hwnd);
            assert_ne!(pm2_dc, 0);
            assert_eq!(NtGdiGetDCDpiScaleValue(pm2_dc), 1);
            assert_eq!(NtGdiScaleRgn(pm2_dc, 0), FALSE);
            assert_eq!(NtGdiScaleRgn(pm2_dc, rgn), TRUE);
            let mut box_rc = GdiRect::default();
            assert_eq!(gdi32::GetRgnBox(rgn, &mut box_rc), 2);
            assert_eq!(
                box_rc,
                GdiRect {
                    left: 10,
                    top: -5,
                    right: 30,
                    bottom: 15
                }
            );

            assert_eq!(NtGdiScaleValues(pm2_dc, null_mut(), 0), TRUE);
            assert_eq!(NtGdiScaleValues(pm2_dc, null_mut(), 1), FALSE);
            assert_eq!(NtGdiScaleValues(pm2_dc, 1usize as *mut i32, 1), FALSE);
            let mut v1 = [7i32, -12];
            assert_eq!(NtGdiScaleValues(pm2_dc, v1.as_mut_ptr(), 2), TRUE);
            assert_eq!(v1, [7, -12]);

            // 2. UNAWARE_GDISCALED (-5) window & memory DC on 192 DPI (2x) monitor -> scale 2.
            let _ = u32_misc::SetThreadDpiAwarenessContext(-5);
            let gdi_hwnd = window::CreateWindowExW(
                0,
                cls.as_ptr(),
                null(),
                ws::POPUP,
                20,
                20,
                200,
                120,
                null_mut(),
                0,
                null_mut(),
                null_mut(),
            );
            assert!(!gdi_hwnd.is_null());
            let gdi_dc = window::GetDC(gdi_hwnd);
            assert_ne!(gdi_dc, 0);
            assert_eq!(NtGdiGetDCDpiScaleValue(gdi_dc), 2);

            let mem_dc = gdi32::CreateCompatibleDC(gdi_dc);
            let hbm = gdi32::CreateCompatibleBitmap(gdi_dc, 16, 16);
            assert_ne!(mem_dc, 0);
            assert_ne!(hbm, 0);
            assert_eq!(NtGdiGetDCDpiScaleValue(mem_dc), 2);
            assert_eq!(NtGdiGetBitmapDpiScaleValue(hbm), 1); // unselected -> 1
            let prev_bmp = gdi32::SelectObject(mem_dc, hbm);
            assert_eq!(NtGdiGetBitmapDpiScaleValue(hbm), 2); // selected into 2x DC -> 2
            assert_eq!(NtGdiScaleRgn(gdi_dc, hbm), FALSE); // bitmap is not a region

            // Scale region in-place by 2x and observe via GetRgnBox.
            assert_eq!(NtGdiScaleRgn(gdi_dc, rgn), TRUE);
            assert_eq!(gdi32::GetRgnBox(rgn, &mut box_rc), 2);
            assert_eq!(
                box_rc,
                GdiRect {
                    left: 20,
                    top: -10,
                    right: 60,
                    bottom: 30
                }
            );

            // Scale unaligned i32 array by 2x without disturbing guard bytes.
            let mut raw = [0x77u8; 18];
            let unaligned = raw.as_mut_ptr().add(1).cast::<i32>();
            for (i, &val) in [7i32, -12, 0, 50].iter().enumerate() {
                unaligned.add(i).write_unaligned(val);
            }
            assert_eq!(NtGdiScaleValues(gdi_dc, unaligned, 4), TRUE);
            assert_eq!(
                [
                    unaligned.add(0).read_unaligned(),
                    unaligned.add(1).read_unaligned(),
                    unaligned.add(2).read_unaligned(),
                    unaligned.add(3).read_unaligned(),
                ],
                [14, -24, 0, 100]
            );
            assert_eq!((raw[0], raw[17]), (0x77, 0x77));

            // Integer overflow fails atomically without mutating values or region.
            let mut ovf = [5i32, i32::MAX];
            assert_eq!(NtGdiScaleValues(gdi_dc, ovf.as_mut_ptr(), 2), FALSE);
            assert_eq!(ovf, [5, i32::MAX]);
            let big_rgn = gdi32::CreateRectRgn(0, 0, i32::MAX, 10);
            assert_ne!(big_rgn, 0);
            assert_eq!(NtGdiScaleRgn(gdi_dc, big_rgn), FALSE);
            assert_eq!(gdi32::GetRgnBox(big_rgn, &mut box_rc), 2);
            assert_eq!(
                box_rc,
                GdiRect {
                    left: 0,
                    top: 0,
                    right: i32::MAX,
                    bottom: 10
                }
            );

            // Dynamic interaction with NtUserDisplayConfigSetDeviceInfo(SET_SOURCE_DPI_SCALE):
            // drop primary from 200% (0) to 100% (-4) -> scale 1, then boost to 300% (+3) -> scale 3.
            let (mut np, mut nm) = (1u32, 2u32);
            let mut path = [0u8; 72];
            let mut modes = [0u8; 128];
            assert_eq!(
                NtUserQueryDisplayConfig(
                    QDC_ONLY_ACTIVE_PATHS,
                    &mut np,
                    path.as_mut_ptr(),
                    &mut nm,
                    modes.as_mut_ptr(),
                    null_mut(),
                ),
                0
            );
            let luid = path.as_ptr().cast::<u64>().read_unaligned();
            let mut dpi_set = [0u8; 24];
            dpi_set
                .as_mut_ptr()
                .cast::<u32>()
                .write_unaligned(SET_SOURCE_DPI_SCALE);
            dpi_set
                .as_mut_ptr()
                .add(4)
                .cast::<u32>()
                .write_unaligned(24);
            dpi_set
                .as_mut_ptr()
                .add(8)
                .cast::<u64>()
                .write_unaligned(luid);
            dpi_set
                .as_mut_ptr()
                .add(16)
                .cast::<u32>()
                .write_unaligned(0);
            dpi_set
                .as_mut_ptr()
                .add(20)
                .cast::<i32>()
                .write_unaligned(-4);
            assert_eq!(
                NtUserDisplayConfigSetDeviceInfo(dpi_set.as_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(NtGdiGetDCDpiScaleValue(gdi_dc), 1);
            assert_eq!(NtGdiGetBitmapDpiScaleValue(hbm), 1);

            dpi_set
                .as_mut_ptr()
                .add(20)
                .cast::<i32>()
                .write_unaligned(3); // 300% = 288 DPI
            assert_eq!(
                NtUserDisplayConfigSetDeviceInfo(dpi_set.as_ptr()),
                STATUS_SUCCESS
            );
            assert_eq!(NtGdiGetDCDpiScaleValue(gdi_dc), 3);
            assert_eq!(NtGdiGetBitmapDpiScaleValue(hbm), 3);

            dpi_set
                .as_mut_ptr()
                .add(20)
                .cast::<i32>()
                .write_unaligned(0);
            assert_eq!(
                NtUserDisplayConfigSetDeviceInfo(dpi_set.as_ptr()),
                STATUS_SUCCESS
            );

            let _ = gdi32::SelectObject(mem_dc, prev_bmp);
            assert_eq!(NtGdiGetBitmapDpiScaleValue(hbm), 1);
            let _ = gdi32::DeleteObject(big_rgn);
            let _ = gdi32::DeleteObject(rgn);
            let _ = gdi32::DeleteObject(hbm);
            let _ = gdi32::DeleteDC(mem_dc);
            let _ = window::ReleaseDC(gdi_hwnd, gdi_dc);
            let _ = window::ReleaseDC(pm2_hwnd, pm2_dc);
            let _ = window::DestroyWindow(gdi_hwnd);
            let _ = window::DestroyWindow(pm2_hwnd);
            let _ = u32_misc::SetThreadDpiAwarenessContext(old_ctx);
        });
    }
}
