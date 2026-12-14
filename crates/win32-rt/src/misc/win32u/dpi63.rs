//! Verified guest-local Win64 DPI query and metric-scaling syscalls for
//! `win32u.dll` and their companion private `user32.dll` ordinals
//! (`win32u::dpi63`).
//!
//! # Implemented exports (4 `win32u.dll` syscalls + 2 `user32.dll` ordinals)
//! - `win32u!NtUserScaleSystemMetricForDPIWithoutCache(index: u32, dpi: u32) -> i32`:
//!   scales one of the 30 Win32k DPI-dependent system-metric cache slots
//!   (`0..=29`) directly for any positive `dpi` without mutating the plateau
//!   cache (`NtUserEnsureDpiDepSysMetCacheForPlateau`).
//! - `win32u!NtUserGetActiveProcessesDpis() -> u32` and `user32!#2711`
//!   (`GetActiveProcessesDpis`): returns the Windows DPI plateau bitmask
//!   (`bit = (plateau_dpi - 72) / 24`, so `96 -> bit 1 (0x2)`,
//!   `120 -> bit 2 (0x4)`, ..., `456 -> bit 16 (0x10000)`,
//!   `480 -> bit 17 (0x20000)`) aggregated from the live guest process/thread
//!   system DPI and all live guest windows without modifying `LastError`.
//! - `win32u!NtGdiGetCurrentDpiInfo(hmonitor: usize, dpi_info: *mut u8) -> NTSTATUS`:
//!   fills the 96-byte (`0x60`) `DPI_INFORMATION` structure for a live guest
//!   `HMONITOR` (or primary display when `hmonitor == 0`) with checked
//!   unaligned guest I/O.
//! - `win32u!NtUserGetCurrentDpiInfoForWindow(hwnd: HWND, dpi_info: *mut u8) -> BOOL`
//!   and `user32!#2636` (`GetCurrentDpiInfoForWindow`, via `pub(crate)`
//!   `get_current_dpi_info_for_window`): ensures the calling thread's message
//!   queue (`#2636`), validates `hwnd` (including `DESKTOP_HWND`), and fills
//!   the 96-byte (`0x60`) `DPI_INFORMATION` structure from live guest window
//!   and monitor state.
//!
//! # Primary factual ABI evidence (static read-only binary & spec inspection)
//! - Retail x64 `user32.dll` (`10.0.26100`, ImageBase `0x180000000`) +
//!   `user.map`:
//!   - `RealGetSystemMetricsForDpi` (`0x301a0`, jump tables `0x30464`/`0x304d4`,
//!     tail-jump `0x302ac` -> `win32u!NtUserScaleSystemMetricForDPIWithoutCache`):
//!     proves `(UINT metricSlot /* 0..=29 */, UINT dpi) -> int`, exact 30-slot
//!     `DPI_METRIC_TO_SM` mapping, and `dpi <= 0 -> ERROR_INVALID_PARAMETER`.
//!   - Plateau indexer (`0x30c00..0x30c5c`): proves `(dpi - 72) / 24` in
//!     `1..=17` for `96..=480` step `24`.
//!   - `#2636` `GetCurrentDpiInfoForWindow` (`0x58d50..0x58da5`): checks
//!     `TEB+0x78` / `NtUserGetThreadState(0xe)` then calls
//!     `win32u!NtUserGetCurrentDpiInfoForWindow(hwnd, dpi_info) -> BOOL`.
//!   - `#2711` `GetActiveProcessesDpis` (`0x73710`): pure tail-jump to
//!     `win32u!NtUserGetActiveProcessesDpis() -> DWORD`.
//! - Retail x64 `uxtheme.dll` (`0x171b45ff4..0x171b46047`): calls
//!   `user32!#2711` with 0 arguments and iterates 16 bits starting at
//!   `mask = 2 (1 << 1)` for `dpi = 96`, shifting `mask <<= 1` and
//!   `dpi += 24` through `456 DPI`.
//! - Retail x64 `gdi32.dll` (`GetCurrentDpiInfo`, `0x6010..0x6064`): calls
//!   `win32u!NtGdiGetCurrentDpiInfo(hmonitor, dpi_info) -> NTSTATUS`, mapping
//!   `>= 0 -> TRUE`, `STATUS_UNSUCCESSFUL (0xC0000001) -> ERROR_INVALID_PARAMETER`,
//!   and `STATUS_INVALID_PARAMETER (0xC000000D) -> ERROR_INVALID_HANDLE`.
//! - Retail x64 `shcore.dll` (`0x0c113..0x0c166`, `0x10b60..0x10bfe`,
//!   `0x11648..0x11742`, `0x11864..0x118f8`, `0x60800..0x608d2`,
//!   `0x8eef2..0x8ef47`) and `ddraw.dll` (`0x4107c..0x4111d`): prove exact
//!   `0x60`-byte `DPI_INFORMATION` size, `hmonitor == NULL` primary fallback,
//!   `GetDesktopWindow()` support for `#2636`, and verified field offsets:
//!   - `+0x08` (`u32`): effective desktop scale factor percentage (`100` = 96 DPI)
//!   - `+0x0c` (`u32`): recommended/linear scale factor percentage
//!   - `+0x20` (`u32`): monitor horizontal pixel resolution (`width`)
//!   - `+0x24` (`u32`): monitor vertical pixel resolution (`height`)
//!   - `+0x28` (`u32`): raw/physical DPI X
//!   - `+0x2c` (`u32`): raw/physical DPI Y
//! - Wine 12 `dlls/win32u/win32u.spec`, `dlls/user32/user32.spec`
//!   (LGPL-2.1-or-later), and `db/wine12_exports.tsv`.
//!
//! # Documented limits
//! - `NtUserGetActiveProcessesDpis` / `user32!#2711`: single-process guest
//!   runtime only (no cross-process Win32k session table); aggregates the
//!   current guest process/thread system DPI and all live guest windows.
//! - `NtGdiGetCurrentDpiInfo` and `NtUserGetCurrentDpiInfoForWindow` /
//!   `user32!#2636`: populate only the 6 binary-verified `DPI_INFORMATION`
//!   fields (`+0x08`, `+0x0c`, `+0x20`, `+0x24`, `+0x28`, `+0x2c`); remaining
//!   unverified Win32k-internal bytes in `0x00..0x60` are deterministically
//!   zeroed (matching `shcore.dll`'s synthetic builder at `0x8eef2`). Raw DPI
//!   is derived from the guest monitor cache (`macos::display::Monitor::dpi()`)
//!   rather than hardware EDID panel size.
//! - `NtUserScaleSystemMetricForDPIWithoutCache`: slot 17 (`0x11`) maps to
//!   `SM_CYMINTRACK` (`35`, shared with `SM_CYMIN` in Windows `user32.dll`),
//!   matching `user32::misc::GetSystemMetricsForDpi`.
//! - Intentionally skipped:
//!   - `win32u!NtGdiEnsureDpiDepDefaultGuiFontForPlateau`: no per-plateau
//!     `DEFAULT_GUI_FONT` cache exists in `gdi32`, so implementing it without
//!     `gdi32` font-cache wiring would be inert.

use crate::kernel32::{memory, process};
use crate::macos::display;
use crate::ntdll::{
    STATUS_ACCESS_VIOLATION, STATUS_INVALID_PARAMETER, STATUS_SUCCESS, STATUS_UNSUCCESSFUL,
};
use crate::teb;
use crate::types::{err, BOOL, FALSE, HWND, NTSTATUS, TRUE};
use crate::user32::{
    e, guest, message, misc as u32_misc, monitor, set_error, window, ws, RECT,
};
use std::collections::HashSet;
use std::ptr::null_mut;

/// Exact byte size of Windows `DPI_INFORMATION` (`shcore.dll` `0x0c118`,
/// `0x10b8c`, `0x11892`, `0x8eef2`; `ddraw.dll` `0x4107c`).
const DPI_INFO_SIZE: usize = 0x60;

const MONITOR_DEFAULTTONEAREST: u32 = 2;
const MAX_ENUM_WINDOWS: usize = 65_536;

/// Exact 30-entry Win32k DPI-dependent system-metric slot table extracted from
/// retail x64 `user32.dll` (`10.0.26100`) `RealGetSystemMetricsForDpi`
/// (`0x301c3..0x304e0`), which passes slot `0..=29` to
/// `NtUserScaleSystemMetricForDPIWithoutCache`.
const DPI_METRIC_TO_SM: [i32; 30] = [
    2,  // 0x00: SM_CXVSCROLL
    3,  // 0x01: SM_CYHSCROLL
    4,  // 0x02: SM_CYCAPTION
    9,  // 0x03: SM_CYVTHUMB
    10, // 0x04: SM_CXHTHUMB
    11, // 0x05: SM_CXICON
    12, // 0x06: SM_CYICON
    13, // 0x07: SM_CXCURSOR
    14, // 0x08: SM_CYCURSOR
    15, // 0x09: SM_CYMENU
    20, // 0x0a: SM_CYVSCROLL
    21, // 0x0b: SM_CXHSCROLL
    30, // 0x0c: SM_CXSIZE
    31, // 0x0d: SM_CYSIZE
    32, // 0x0e: SM_CXFRAME
    33, // 0x0f: SM_CYFRAME
    34, // 0x10: SM_CXMIN / SM_CXMINTRACK
    35, // 0x11: SM_CYMIN / SM_CYMINTRACK
    38, // 0x12: SM_CXICONSPACING
    39, // 0x13: SM_CYICONSPACING
    49, // 0x14: SM_CXSMICON
    50, // 0x15: SM_CYSMICON
    51, // 0x16: SM_CYSMCAPTION
    52, // 0x17: SM_CXSMSIZE
    53, // 0x18: SM_CYSMSIZE
    54, // 0x19: SM_CXMENUSIZE
    55, // 0x1a: SM_CYMENUSIZE
    71, // 0x1b: SM_CXMENUCHECK
    72, // 0x1c: SM_CYMENUCHECK
    92, // 0x1d: SM_CXPADDEDBORDER
];

#[inline]
fn dpi_to_scale_percent(dpi: u32) -> u32 {
    let clamped = dpi.max(48);
    ((u64::from(clamped) * 100 + 48) / 96) as u32
}

/// Maps a DPI value to its Windows plateau bit (`(plateau_dpi - 72) / 24`,
/// verified against `user32.dll` `0x30c00..0x30c5c` and `uxtheme.dll`
/// `0x171b45ff4..0x171b4602b`: `96 -> bit 1 (0x2)`, `120 -> bit 2 (0x4)`, ...,
/// `480 -> bit 17 (0x20000)`).
#[inline]
fn dpi_to_plateau_bit(dpi: u32) -> u32 {
    if dpi == 0 {
        return 0;
    }
    let clamped = dpi.clamp(96, 480);
    let plateau = ((clamped + 12) / 24) * 24;
    let shift = (plateau - 72) / 24;
    1u32 << shift
}

fn hw_primary_dpi() -> Option<u32> {
    let mons = display::monitors();
    mons.iter()
        .find(|m| m.primary)
        .or_else(|| mons.first())
        .map(display::Monitor::dpi)
}

fn hw_dpi_for_hmonitor(hmonitor: usize) -> Option<u32> {
    if hmonitor == 0 {
        return hw_primary_dpi();
    }
    display::monitors()
        .into_iter()
        .find(|m| monitor::hmonitor_for_id(m.id) == hmonitor)
        .map(|m| m.dpi())
}

fn encode_dpi_info(
    effective_dpi: u32,
    recommended_dpi: u32,
    raw_dpi: u32,
    rect: RECT,
) -> [u8; DPI_INFO_SIZE] {
    let mut buf = [0u8; DPI_INFO_SIZE];
    let eff_scale = dpi_to_scale_percent(effective_dpi);
    let rec_scale = dpi_to_scale_percent(recommended_dpi);
    let width = rect.width().max(0) as u32;
    let height = rect.height().max(0) as u32;

    buf[0x08..0x0c].copy_from_slice(&eff_scale.to_le_bytes());
    buf[0x0c..0x10].copy_from_slice(&rec_scale.to_le_bytes());
    buf[0x20..0x24].copy_from_slice(&width.to_le_bytes());
    buf[0x24..0x28].copy_from_slice(&height.to_le_bytes());
    buf[0x28..0x2c].copy_from_slice(&raw_dpi.to_le_bytes());
    buf[0x2c..0x30].copy_from_slice(&raw_dpi.to_le_bytes());
    buf
}

/// Scales one of the 30 Win32k DPI-dependent system-metric cache slots
/// (`0..=29`) directly for `dpi` without consulting or mutating the plateau
/// cache (`user32.dll` `0x301a0..0x302b2`).
pub unsafe extern "win64" fn NtUserScaleSystemMetricForDPIWithoutCache(
    index: u32,
    dpi: u32,
) -> i32 {
    if (dpi as i32) <= 0 {
        set_error(e::INVALID_PARAMETER);
        return 0;
    }
    let Some(&sm) = DPI_METRIC_TO_SM.get(index as usize) else {
        set_error(e::INVALID_PARAMETER);
        return 0;
    };
    if dpi >= 48 {
        return u32_misc::GetSystemMetricsForDpi(sm, dpi);
    }
    let base_96 = if sm == 4 {
        window::nc_insets_for_scale(ws::CAPTION, 0, 1.0).1
    } else {
        u32_misc::GetSystemMetrics(sm)
    };
    ((i64::from(base_96) * i64::from(dpi) + 48) / 96) as i32
}

/// Returns the Windows DPI plateau bitmask for the active guest process and
/// all live guest windows (`user32!#2711` `GetActiveProcessesDpis` at
/// `0x73710`; `uxtheme.dll` `0x171b45ff4`), preserving `LastError`.
pub unsafe extern "win64" fn NtUserGetActiveProcessesDpis() -> u32 {
    let saved_error = teb::last_error();
    let mut mask = 0u32;

    mask |= dpi_to_plateau_bit(u32_misc::GetSystemDpiForProcess(null_mut()));
    mask |= dpi_to_plateau_bit(window::GetDpiForSystem());

    let mut worklist = window::top_level_windows();
    worklist.extend(window::message_only_windows());
    let mut seen = HashSet::with_capacity(worklist.len());

    while let Some(hwnd) = worklist.pop() {
        if !seen.insert(hwnd) {
            continue;
        }
        if seen.len() > MAX_ENUM_WINDOWS {
            break;
        }
        let alive = window::get(hwnd).is_some_and(|w| !w.data().destroying);
        if !alive {
            continue;
        }
        let w_dpi = window::GetDpiForWindow(hwnd as HWND);
        mask |= dpi_to_plateau_bit(w_dpi);
        worklist.extend(window::children_of(hwnd));
    }

    set_error(saved_error);
    mask
}

/// Populates the 96-byte (`0x60`) `DPI_INFORMATION` structure for a live guest
/// `HMONITOR` (or primary monitor when `hmonitor == 0`), matching `gdi32.dll`
/// `GetCurrentDpiInfo` (`0x6010`), `shcore.dll` (`0x11864`), and `ddraw.dll`
/// (`0x4107c`).
pub unsafe extern "win64" fn NtGdiGetCurrentDpiInfo(
    hmonitor: usize,
    dpi_info: *mut u8,
) -> NTSTATUS {
    if dpi_info.is_null() {
        return STATUS_UNSUCCESSFUL;
    }
    if !guest::valid(dpi_info as usize, DPI_INFO_SIZE, true) {
        return STATUS_ACCESS_VIOLATION;
    }

    let (effective_dpi, recommended_dpi, raw_dpi, rect) = if hmonitor == 0 {
        let eff = monitor::primary_dpi();
        let raw = hw_primary_dpi().unwrap_or(eff);
        (eff, raw, raw, monitor::primary_rect())
    } else {
        let (Some(eff), Some(rect)) = (
            monitor::dpi_for_monitor(hmonitor),
            monitor::monitor_bounds(hmonitor),
        ) else {
            return STATUS_INVALID_PARAMETER;
        };
        let raw = hw_dpi_for_hmonitor(hmonitor).unwrap_or(eff);
        (eff, raw, raw, rect)
    };

    let buf = encode_dpi_info(effective_dpi, recommended_dpi, raw_dpi, rect);
    match memory::write_guest_io_bytes(dpi_info, &buf) {
        Ok(()) => STATUS_SUCCESS,
        Err(_) => STATUS_ACCESS_VIOLATION,
    }
}

/// Populates the 96-byte (`0x60`) `DPI_INFORMATION` structure for a live guest
/// `HWND` (including `DESKTOP_HWND`), matching `user32!#2636` (`0x58d50`) and
/// `shcore.dll` (`0x0c14b`, `0x10bb9`).
pub unsafe extern "win64" fn NtUserGetCurrentDpiInfoForWindow(
    hwnd: HWND,
    dpi_info: *mut u8,
) -> BOOL {
    let h = hwnd as usize;
    let is_desktop = h == window::DESKTOP_HWND;
    if is_desktop {
        if !process::job_allows_session_handle(h) {
            set_error(err::ERROR_ACCESS_DENIED);
            return FALSE;
        }
    } else {
        let Some(w) = window::get(h) else {
            set_error(e::INVALID_WINDOW_HANDLE);
            return FALSE;
        };
        if w.data().destroying {
            set_error(e::INVALID_WINDOW_HANDLE);
            return FALSE;
        }
    }

    if dpi_info.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if !guest::valid(dpi_info as usize, DPI_INFO_SIZE, true) {
        set_error(e::NOACCESS);
        return FALSE;
    }

    let (effective_dpi, recommended_dpi, raw_dpi, rect) = if is_desktop {
        let eff = window::dpi();
        let raw = hw_primary_dpi().unwrap_or(eff);
        (eff, raw, raw, monitor::primary_rect())
    } else {
        let eff = window::GetDpiForWindow(hwnd);
        let mon_h = monitor::MonitorFromWindow(hwnd, MONITOR_DEFAULTTONEAREST);
        let rect = monitor::monitor_rect_for_window(h);
        let mon_dpi = monitor::dpi_for_window(h);
        let raw = hw_dpi_for_hmonitor(mon_h).unwrap_or(mon_dpi);
        (eff, raw, raw, rect)
    };

    let buf = encode_dpi_info(effective_dpi, recommended_dpi, raw_dpi, rect);
    if memory::write_guest_io_bytes(dpi_info, &buf).is_err() {
        set_error(e::NOACCESS);
        return FALSE;
    }
    TRUE
}

/// Ordinal-only `user32!#2636` (`GetCurrentDpiInfoForWindow`, `user32.dll`
/// `0x58d50`): ensures the calling thread's GUI message queue exists before
/// delegating to `NtUserGetCurrentDpiInfoForWindow`. Declared `pub(crate)` so
/// `win32-rt/build.rs` does not emit a named PE export.
pub(crate) unsafe extern "win64" fn get_current_dpi_info_for_window(
    hwnd: HWND,
    dpi_info: *mut u8,
) -> BOOL {
    let _ = message::current_queue();
    NtUserGetCurrentDpiInfoForWindow(hwnd, dpi_info)
}

#[cfg(test)]
mod tests {
    use super::super::user_more::NtUserForceWindowToDpiForTest;
    use super::*;
    use crate::types::LPCWSTR;
    use crate::user32::{class, cursor, WNDPROC_HANDLE_DEF_WINDOW_W};
    use std::ptr::null;

    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const DISPLAYCONFIG_DEVICE_INFO_SET_DPI_SCALE: u32 = (-4i32) as u32;

    fn wide_z(s: &str) -> Vec<u16> {
        s.encode_utf16().chain(std::iter::once(0)).collect()
    }

    fn two_monitor_displays() -> display::Displays {
        let primary_rect = RECT::new(0, 0, 1920, 1080);
        let secondary_rect = RECT::new(1920, 0, 4480, 1440);
        display::Displays {
            primary_mm: None,
            monitors: vec![
                display::Monitor {
                    id: 101,
                    primary: true,
                    rect: primary_rect,
                    work: RECT::new(0, 24, 1920, 1080),
                    scale_factor: 1.0,
                    cocoa_frame: (0.0, 0.0, 1920.0, 1080.0),
                    refresh_hz: 60,
                    refresh_num: 60,
                    refresh_den: 1,
                    native_modes: Vec::new(),
                    name: "Primary96".into(),
                },
                display::Monitor {
                    id: 202,
                    primary: false,
                    rect: secondary_rect,
                    work: secondary_rect,
                    scale_factor: 2.0,
                    cocoa_frame: (1920.0, 0.0, 1280.0, 720.0),
                    refresh_hz: 60,
                    refresh_num: 60,
                    refresh_den: 1,
                    native_modes: Vec::new(),
                    name: "Secondary192".into(),
                },
            ],
            scale: 1.0,
            primary_h_pt: 1080.0,
            titlebar_pt: 28.0,
        }
    }

    unsafe fn make_window(name: &str, style: u32, x: i32, y: i32, parent: HWND) -> HWND {
        let cls = wide_z(name);
        let wc = class::WNDCLASSEX {
            cb_size: std::mem::size_of::<class::WNDCLASSEX>() as u32,
            style: 0,
            wndproc: WNDPROC_HANDLE_DEF_WINDOW_W,
            cls_extra: 0,
            wnd_extra: 0,
            instance: 0,
            icon: 0,
            cursor: cursor::LoadCursorW(null_mut(), 32512 as LPCWSTR),
            background: 0,
            menu_name: 0,
            class_name: cls.as_ptr() as usize,
            icon_sm: 0,
        };
        let _ = class::RegisterClassExW(&wc);
        window::CreateWindowExW(
            0,
            cls.as_ptr(),
            null(),
            style,
            x,
            y,
            240,
            140,
            parent,
            0,
            null_mut(),
            null_mut(),
        )
    }

    fn read_u32_le(buf: &[u8], off: usize) -> u32 {
        u32::from_le_bytes(buf[off..off + 4].try_into().unwrap())
    }

    fn assert_reserved_zero(buf: &[u8]) {
        assert!(buf[0x00..0x08].iter().all(|&b| b == 0));
        assert!(buf[0x10..0x20].iter().all(|&b| b == 0));
        assert!(buf[0x30..0x60].iter().all(|&b| b == 0));
    }

    #[test]
    fn scale_system_metric_for_dpi_without_cache_covers_all_slots_and_errors() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            // Invalid slots and non-positive DPIs fail with ERROR_INVALID_PARAMETER.
            set_error(0);
            assert_eq!(NtUserScaleSystemMetricForDPIWithoutCache(30, 96), 0);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

            set_error(0);
            assert_eq!(NtUserScaleSystemMetricForDPIWithoutCache(u32::MAX, 144), 0);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

            set_error(0);
            assert_eq!(NtUserScaleSystemMetricForDPIWithoutCache(0, 0), 0);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

            set_error(0);
            assert_eq!(NtUserScaleSystemMetricForDPIWithoutCache(0, 0x8000_0000), 0);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

            // All 30 slots match GetSystemMetricsForDpi across plateau and non-plateau DPIs.
            for &dpi in &[48u32, 72, 96, 100, 120, 144, 150, 192, 240, 504] {
                for (slot, &sm) in DPI_METRIC_TO_SM.iter().enumerate() {
                    let got = NtUserScaleSystemMetricForDPIWithoutCache(slot as u32, dpi);
                    let expected = u32_misc::GetSystemMetricsForDpi(sm, dpi);
                    assert_eq!(got, expected, "slot {slot} (SM={sm}) at dpi {dpi}");
                }
            }

            // Small positive DPIs (< 48) scale linearly without error.
            let v24 = NtUserScaleSystemMetricForDPIWithoutCache(0, 24);
            let v96 = NtUserScaleSystemMetricForDPIWithoutCache(0, 96);
            assert_eq!(v24, ((i64::from(v96) * 24 + 48) / 96) as i32);
            assert!(v24 > 0 && v24 < v96);
        }
    }

    #[test]
    fn gdi_get_current_dpi_info_reads_guest_monitors_ccd_override_and_errors() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        display::with_test_displays(two_monitor_displays(), || unsafe {
            let hmon0 = monitor::hmonitor_for_id(101);
            let hmon1 = monitor::hmonitor_for_id(202);
            assert_ne!(hmon0, 0);
            assert_ne!(hmon1, 0);

            let exp_dpi0 = monitor::dpi_for_monitor(hmon0).unwrap();
            let exp_dpi1 = monitor::dpi_for_monitor(hmon1).unwrap();

            // Unaligned output buffer with guard bytes.
            let mut raw = [0x5au8; DPI_INFO_SIZE + 2];
            assert_eq!(
                NtGdiGetCurrentDpiInfo(hmon0, raw.as_mut_ptr().add(1)),
                STATUS_SUCCESS
            );
            assert_eq!((raw[0], raw[DPI_INFO_SIZE + 1]), (0x5a, 0x5a));
            let s0 = &raw[1..1 + DPI_INFO_SIZE];
            assert_eq!(read_u32_le(s0, 0x08), dpi_to_scale_percent(exp_dpi0));
            assert_eq!(read_u32_le(s0, 0x0c), dpi_to_scale_percent(exp_dpi0));
            assert_eq!(read_u32_le(s0, 0x20), 1920);
            assert_eq!(read_u32_le(s0, 0x24), 1080);
            assert_eq!(read_u32_le(s0, 0x28), exp_dpi0);
            assert_eq!(read_u32_le(s0, 0x2c), exp_dpi0);
            assert_reserved_zero(s0);

            // NULL HMONITOR succeeds with primary display DPI info (shcore contract).
            raw.fill(0x5a);
            assert_eq!(
                NtGdiGetCurrentDpiInfo(0, raw.as_mut_ptr().add(1)),
                STATUS_SUCCESS
            );
            let sp = &raw[1..1 + DPI_INFO_SIZE];
            assert_eq!(read_u32_le(sp, 0x08), dpi_to_scale_percent(exp_dpi0));
            assert_eq!(read_u32_le(sp, 0x20), 1920);
            assert_eq!(read_u32_le(sp, 0x24), 1080);

            // Secondary monitor reports 2560x1440 @ secondary DPI.
            raw.fill(0x5a);
            assert_eq!(
                NtGdiGetCurrentDpiInfo(hmon1, raw.as_mut_ptr().add(1)),
                STATUS_SUCCESS
            );
            let s1 = &raw[1..1 + DPI_INFO_SIZE];
            assert_eq!(read_u32_le(s1, 0x08), dpi_to_scale_percent(exp_dpi1));
            assert_eq!(read_u32_le(s1, 0x0c), dpi_to_scale_percent(exp_dpi1));
            assert_eq!(read_u32_le(s1, 0x20), 2560);
            assert_eq!(read_u32_le(s1, 0x24), 1440);
            assert_eq!(read_u32_le(s1, 0x28), exp_dpi1);
            assert_eq!(read_u32_le(s1, 0x2c), exp_dpi1);
            assert_reserved_zero(s1);

            // CCD SET_SOURCE_DPI_SCALE updates effective scale (+0x08) while
            // preserving hardware recommended scale (+0x0c) and raw DPI (+0x28/+0x2c).
            let mut pkt = [0u32; 6];
            pkt[0] = DISPLAYCONFIG_DEVICE_INFO_SET_DPI_SCALE;
            pkt[1] = 24;
            pkt[4] = 0; // source 0
            pkt[5] = 2; // +2 steps (e.g. 100% -> 150%)
            if monitor::DisplayConfigSetDeviceInfo(pkt.as_ptr()) == 0 {
                let over_dpi = monitor::dpi_for_monitor(hmon0).unwrap();
                raw.fill(0x5a);
                assert_eq!(
                    NtGdiGetCurrentDpiInfo(hmon0, raw.as_mut_ptr().add(1)),
                    STATUS_SUCCESS
                );
                let so = &raw[1..1 + DPI_INFO_SIZE];
                assert_eq!(read_u32_le(so, 0x08), dpi_to_scale_percent(over_dpi));
                assert_eq!(read_u32_le(so, 0x0c), dpi_to_scale_percent(exp_dpi0));
                assert_eq!(read_u32_le(so, 0x28), exp_dpi0);
                assert_eq!(read_u32_le(so, 0x2c), exp_dpi0);
                pkt[5] = 0;
                assert_eq!(monitor::DisplayConfigSetDeviceInfo(pkt.as_ptr()), 0);
            }

            // Error contracts matching gdi32!GetCurrentDpiInfo.
            assert_eq!(NtGdiGetCurrentDpiInfo(hmon0, null_mut()), STATUS_UNSUCCESSFUL);
            assert_eq!(
                NtGdiGetCurrentDpiInfo(0x1000_9990, raw.as_mut_ptr().add(1)),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtGdiGetCurrentDpiInfo(hmon0, 0x100usize as *mut u8),
                STATUS_ACCESS_VIOLATION
            );

            // Read-only guest page returns STATUS_ACCESS_VIOLATION.
            let page = memory::VirtualAlloc(null_mut(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!page.is_null());
            let mut old_prot = 0u32;
            assert_eq!(memory::VirtualProtect(page, 4096, PAGE_READONLY, &mut old_prot), TRUE);
            assert_eq!(NtGdiGetCurrentDpiInfo(hmon0, page.cast()), STATUS_ACCESS_VIOLATION);
            assert_eq!(memory::VirtualFree(page, 0, MEM_RELEASE), TRUE);
        });
    }

    #[test]
    fn user_get_current_dpi_info_for_window_and_ord2636_track_window_and_monitor_state() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        display::with_test_displays(two_monitor_displays(), || unsafe {
            let saved_ctx = u32_misc::SetThreadDpiAwarenessContext(-4);
            assert_ne!(saved_ctx, 0);

            let pm_primary = make_window("dpi63_pm_pri", ws::POPUP, 32, 32, null_mut());
            let pm_second = make_window("dpi63_pm_sec", ws::POPUP, 2000, 48, null_mut());
            assert!(!pm_primary.is_null() && !pm_second.is_null());

            assert_ne!(u32_misc::SetThreadDpiAwarenessContext(-1), 0);
            let unaware_sec = make_window("dpi63_unaware_sec", ws::POPUP, 2040, 64, null_mut());
            assert!(!unaware_sec.is_null());
            assert_ne!(u32_misc::SetThreadDpiAwarenessContext(-4), 0);

            let pri_dpi = monitor::primary_dpi();
            let sec_dpi = monitor::dpi_for_window(pm_second as usize);
            let mut raw = [0x5au8; DPI_INFO_SIZE + 2];

            // Desktop HWND succeeds via both syscall and #2636 wrapper.
            assert_eq!(
                get_current_dpi_info_for_window(
                    window::DESKTOP_HWND as HWND,
                    raw.as_mut_ptr().add(1),
                ),
                TRUE
            );
            assert_eq!((raw[0], raw[DPI_INFO_SIZE + 1]), (0x5a, 0x5a));
            let sd = &raw[1..1 + DPI_INFO_SIZE];
            assert_eq!(read_u32_le(sd, 0x08), dpi_to_scale_percent(pri_dpi));
            assert_eq!(read_u32_le(sd, 0x20), 1920);
            assert_eq!(read_u32_le(sd, 0x24), 1080);
            assert_reserved_zero(sd);

            // PMv2 window on secondary monitor reflects 2560x1440 and secondary DPI.
            raw.fill(0x5a);
            assert_eq!(
                NtUserGetCurrentDpiInfoForWindow(pm_second, raw.as_mut_ptr().add(1)),
                TRUE
            );
            let s2 = &raw[1..1 + DPI_INFO_SIZE];
            assert_eq!(read_u32_le(s2, 0x08), dpi_to_scale_percent(sec_dpi));
            assert_eq!(read_u32_le(s2, 0x0c), dpi_to_scale_percent(sec_dpi));
            assert_eq!(read_u32_le(s2, 0x20), 2560);
            assert_eq!(read_u32_le(s2, 0x24), 1440);
            assert_eq!(read_u32_le(s2, 0x28), sec_dpi);
            assert_eq!(read_u32_le(s2, 0x2c), sec_dpi);
            assert_reserved_zero(s2);

            // DPI-unaware window on secondary monitor has 100% effective scale
            // while still reporting the secondary monitor's geometry and raw DPI.
            raw.fill(0x5a);
            assert_eq!(
                get_current_dpi_info_for_window(unaware_sec, raw.as_mut_ptr().add(1)),
                TRUE
            );
            let su = &raw[1..1 + DPI_INFO_SIZE];
            assert_eq!(read_u32_le(su, 0x08), 100);
            assert_eq!(read_u32_le(su, 0x0c), dpi_to_scale_percent(sec_dpi));
            assert_eq!(read_u32_le(su, 0x20), 2560);
            assert_eq!(read_u32_le(su, 0x24), 1440);
            assert_eq!(read_u32_le(su, 0x28), sec_dpi);
            assert_eq!(read_u32_le(su, 0x2c), sec_dpi);

            // Per-window forced DPI updates +0x08 without altering monitor geometry.
            assert_eq!(NtUserForceWindowToDpiForTest(pm_primary, 144), TRUE);
            raw.fill(0x5a);
            assert_eq!(
                NtUserGetCurrentDpiInfoForWindow(pm_primary, raw.as_mut_ptr().add(1)),
                TRUE
            );
            let sf = &raw[1..1 + DPI_INFO_SIZE];
            assert_eq!(read_u32_le(sf, 0x08), 150);
            assert_eq!(read_u32_le(sf, 0x0c), dpi_to_scale_percent(pri_dpi));
            assert_eq!(read_u32_le(sf, 0x20), 1920);
            assert_eq!(read_u32_le(sf, 0x24), 1080);

            // Error contracts: invalid HWND, null output, read-only output, destroyed HWND.
            set_error(0);
            assert_eq!(
                NtUserGetCurrentDpiInfoForWindow(null_mut(), raw.as_mut_ptr().add(1)),
                FALSE
            );
            assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

            set_error(0);
            assert_eq!(NtUserGetCurrentDpiInfoForWindow(pm_primary, null_mut()), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

            let page = memory::VirtualAlloc(null_mut(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!page.is_null());
            let mut old_prot = 0u32;
            assert_eq!(memory::VirtualProtect(page, 4096, PAGE_READONLY, &mut old_prot), TRUE);
            set_error(0);
            assert_eq!(NtUserGetCurrentDpiInfoForWindow(pm_primary, page.cast()), FALSE);
            assert_eq!(teb::last_error(), e::NOACCESS);
            assert_eq!(memory::VirtualFree(page, 0, MEM_RELEASE), TRUE);

            assert_eq!(window::DestroyWindow(unaware_sec), TRUE);
            set_error(0);
            assert_eq!(
                get_current_dpi_info_for_window(unaware_sec, raw.as_mut_ptr().add(1)),
                FALSE
            );
            assert_eq!(teb::last_error(), e::INVALID_WINDOW_HANDLE);

            assert_eq!(window::DestroyWindow(pm_second), TRUE);
            assert_eq!(window::DestroyWindow(pm_primary), TRUE);
            assert_ne!(u32_misc::SetThreadDpiAwarenessContext(saved_ctx), 0);
        });
    }

    #[test]
    fn get_active_processes_dpis_tracks_live_window_dpi_bits_and_preserves_last_error() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            // Plateau bit mapping matches uxtheme.dll (0x171b45ff4) & user32.dll (0x30c00).
            assert_eq!(dpi_to_plateau_bit(0), 0);
            assert_eq!(dpi_to_plateau_bit(96), 1 << 1);
            assert_eq!(dpi_to_plateau_bit(120), 1 << 2);
            assert_eq!(dpi_to_plateau_bit(144), 1 << 3);
            assert_eq!(dpi_to_plateau_bit(192), 1 << 5);
            assert_eq!(dpi_to_plateau_bit(240), 1 << 7);
            assert_eq!(dpi_to_plateau_bit(456), 1 << 16);
            assert_eq!(dpi_to_plateau_bit(480), 1 << 17);

            let saved_ctx = u32_misc::SetThreadDpiAwarenessContext(-4);
            assert_ne!(saved_ctx, 0);

            set_error(0x1357);
            let base = NtUserGetActiveProcessesDpis();
            assert_eq!(teb::last_error(), 0x1357);
            assert_ne!(base & dpi_to_plateau_bit(window::GetDpiForSystem()), 0);

            let w1 = make_window("dpi63_act_1", ws::POPUP, 16, 16, null_mut());
            let w2 = make_window("dpi63_act_2", ws::POPUP, 32, 32, null_mut());
            assert!(!w1.is_null() && !w2.is_null());

            // Pick two distinct DPI plateaus not already set in baseline.
            let dpi_a = if base & dpi_to_plateau_bit(144) == 0 { 144 } else { 168 };
            let dpi_b = if base & dpi_to_plateau_bit(240) == 0 { 240 } else { 288 };
            let bit_a = dpi_to_plateau_bit(dpi_a);
            let bit_b = dpi_to_plateau_bit(dpi_b);

            assert_eq!(NtUserForceWindowToDpiForTest(w1, dpi_a), TRUE);
            assert_eq!(NtUserForceWindowToDpiForTest(w2, dpi_b), TRUE);

            set_error(0x2468);
            let with_both = NtUserGetActiveProcessesDpis();
            assert_eq!(teb::last_error(), 0x2468);
            assert_ne!(with_both & bit_a, 0);
            assert_ne!(with_both & bit_b, 0);

            assert_eq!(window::DestroyWindow(w2), TRUE);
            let with_one = NtUserGetActiveProcessesDpis();
            assert_ne!(with_one & bit_a, 0);
            assert_eq!(with_one & bit_b, 0);

            assert_eq!(window::DestroyWindow(w1), TRUE);
            let after = NtUserGetActiveProcessesDpis();
            assert_eq!(after & bit_a, 0);
            assert_eq!(after & bit_b, 0);

            assert_ne!(u32_misc::SetThreadDpiAwarenessContext(saved_ctx), 0);
        }
    }
}
