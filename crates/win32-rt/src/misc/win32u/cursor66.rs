//! Verified guest-local Win64 cursor, monitor device-name, pointer-scale, and
//! desktop-resolution syscalls for `win32u.dll` (`win32u::cursor66`).
//!
//! # Implemented exports (4 `win32u.dll` syscalls)
//! - `win32u!NtUserGetRequiredCursorSizes(hcur: usize, out: *mut u8) -> BOOL`:
//!   validates a live guest `HCURSOR` (`ERROR_INVALID_CURSOR_HANDLE` on bad
//!   handle), checks 4-byte alignment and 40-byte (`0x28`) writability of `out`
//!   (returning `FALSE` without modifying `LastError` on bad `out`), and
//!   populates the 5-entry `[{ required: u32, size: u32 }; 5]` cursor-size
//!   table (`[32, 48, 64, 96, 128]` scaled by the base cursor size, with
//!   `required = 1` for each DPI bucket occupied by an active guest monitor).
//! - `win32u!NtUserGetHDevName(hmonitor: usize, out: *mut u16) -> BOOL`:
//!   validates a live guest `HMONITOR` (`ERROR_INVALID_MONITOR_HANDLE` on bad
//!   handle), checks 4-byte alignment and 64-byte (`32 * sizeof(WCHAR)`)
//!   writability of `out` (`ERROR_NOACCESS` on bad/misaligned `out`), and
//!   copies the NUL-terminated UTF-16 `\\.\DISPLAY<N>` device name.
//! - `win32u!NtUserGetHimetricScaleFactorFromPixelLocation(device: HANDLE, pt: u64, out_scale_x: *mut u32, out_scale_y: *mut u32) -> BOOL`:
//!   validates `device` against live guest pointer devices and computes the
//!   reduced integer `(scale_x, scale_y)` ratio between monitor logical/physical
//!   widths and virtual-desktop logical/physical widths at `pt` (returning
//!   `(1, 1)` on single-monitor, non-virtual-screen, or per-monitor-DPI-aware
//!   threads).
//! - `win32u!NtUserResolveDesktopForWOW(desktop: *mut UnicodeString) -> NTSTATUS`:
//!   validates an in-out Win64 `UNICODE_STRING` (`STATUS_UNSUCCESSFUL` on bad
//!   descriptor/alignment/buffer), resolves `""` -> `"WinSta0\\Default"`,
//!   `"<Desk>"` -> `"WinSta0\\<Desk>"`, or `"<Station>\\<Desk>"` against live
//!   guest window-station and desktop objects (`STATUS_ACCESS_DENIED` on
//!   missing station, `STATUS_OBJECT_NAME_NOT_FOUND` /
//!   `STATUS_OBJECT_NAME_INVALID` on missing/invalid desktop), and rewrites
//!   `*desktop` in-place via `RtlCopyUnicodeString` / `RtlAppendUnicode*`
//!   truncation semantics.
//!
//! # Primary factual ABI evidence (static read-only binary inspection)
//! - Windows 11 26100.863 x64 `win32kfull.sys` (ImageBase `0x1c0000000`):
//!   - `NtUserGetRequiredCursorSizes` (`0x211170..0x211225`, helper
//!     `CCursorSizes::CopySizes` `0x21122c`, `CCursorSizes::Update` `0x1b1520`,
//!     `IndexToBaseSize` `0x06369c`, `DpiToIndex` `0x0636d0`, `HMValidateHandle`
//!     `0x062c48`, SEH filter `0x33474b`): proves `(HCURSOR, void*) -> BOOL`,
//!     `TYPE_CURSOR (3) -> ERROR_INVALID_CURSOR_HANDLE (0x57a)`, `ProbeForWrite`
//!     `0x28` bytes align 4 (native x64), SEH filter returning `1` without
//!     `SetLastError`, 5x8-byte `{ u32 required, u32 size }` layout, base sizes
//!     `[32, 48, 64, 96, 128]` scaled by `UPDWORDPointer(0x2028)` via
//!     `EngMulDiv`, and monitor DPI buckets `<144, <192, <288, <384, >=384`.
//!   - `NtUserGetHimetricScaleFactorFromPixelLocation` (`0x24eae0..0x24ecba`,
//!     helper `0x292fe0..0x293132`, SEH filter `0x335887`): proves
//!     `(HANDLE, POINT, UINT32*, UINT32*) -> BOOL`, null/bad-device
//!     `ERROR_INVALID_PARAMETER (87)`, SEH `ERROR_NOACCESS (998)`, fast `(1, 1)`
//!     for single-monitor / non-vscreen / PM-aware (`(ctx & 0xf) == 2`), and
//!     reduced `(mon_logical_w * vscreen_phys_w) / (mon_phys_w * vscreen_logical_w)`
//!     GCD + `0x7fffffff` shift-down formula.
//!   - `NtUserResolveDesktopForWOW` (`0x2a4670..0x2a4856`, helper
//!     `xxxResolveDesktopForWOW` `0x29737c..0x29775a`, strings `0x3424a8` `"\\"`,
//!     `0x3424b0` `"Default"`, `0x3424c0` `"WinSta0"`, SEH filter `0x33651c`):
//!     proves `(PUNICODE_STRING) -> NTSTATUS`, 2-byte alignment & `MaxLen > 0`
//!     & `Len <= MaxLen` & even `Len` checks (`STATUS_UNSUCCESSFUL` `0xC0000001`),
//!     station open failure -> `STATUS_ACCESS_DENIED` (`0xC0000022`), desktop
//!     open -> `ObOpenObjectByName` status, and in-place `"<Station>\\<Desk>"`
//!     rewrite via `RtlCopyUnicodeString` + `RtlAppendUnicodeToString`.
//! - Windows 11 26100.863 x64 `win32kbase.sys` (ImageBase `0x1c0000000`):
//!   - `NtUserGetHDevName` (`0x0bb4d0..0x0bb760`, `DrvGetHdevName` `0x0f9e50`,
//!     SEH filter `0x254870`): proves `(HMONITOR, WCHAR[32]) -> BOOL`,
//!     `TYPE_MONITOR (0x0c) -> ERROR_INVALID_MONITOR_HANDLE (0x5b5)`, 4-byte
//!     alignment check (`testb $3, %dil`) + 64-byte (`0x40`) probe (`ERROR_NOACCESS`
//!     via `RtlNtStatusToDosError` in SEH filter), and NUL-terminated copy up to
//!     `0x20` WCHARs without overwriting trailing bytes.
//! - Wine 12 `db/wine12_exports.tsv`: confirms all 4 exports are currently
//!   unresolved `win32u.dll` `-syscall` rows.
//!
//! # Audited cursor/desktop getters intentionally left unresolved
//! - **Desktop-heap offset/pointer syscalls (no mapped Win32k desktop heap in
//!   guest `TEB->Win32ClientInfo`):**
//!   - `NtUserGetSysMenuOffset` (`win32kfull.sys` `0x2a0290`): `(HWND) -> usize`,
//!     returns `tagMENU+0x30` desktop-heap offset (`0` if invalid or no `WS_SYSMENU`).
//!   - `NtUserDWP_GetEnabledPopupOffset` (`win32kfull.sys` `0x20c240`):
//!     `(HWND) -> usize`, returns `tagWND+0x30` desktop-heap offset of enabled
//!     owned popup.
//!   - `NtUserMapDesktopObject` (`win32kfull.sys` `0x1ef700`): `(HANDLE) -> *mut c_void`,
//!     returns `pdeskView->ulClientDelta + phe->phead`.
//!   - `NtUserGetWOWClass` (`win32kfull.sys` `0x2a0650`): returns `PCLS` desktop-heap
//!     pointer.
//! - **DWM / CSRSS privilege-gated or retired in Win11 26100 (would be
//!   failure-only in a normal guest process):**
//!   - `NtUserGetDesktopID` (`0x0ba4c0`), `NtUserGetDwmCursorShape` (`0x29f5e0`),
//!     `NtUserEnableSoftwareCursorForScreenCapture` (`0x25e580`),
//!     `NtUserCheckProcessSession` (`win32kbase.sys` `0x011590`): require
//!     `IsProcessDwm` (`ERROR_ACCESS_DENIED`).
//!   - `NtUserLoadCursorsAndIcons` (`0x2608d0`), `NtUserGetDeviceChangeInfo`
//!     (`0x29f4a0`): require `PsGetCurrentProcess() == CsrssProcess`.
//!   - `NtUserGetWindowCompositionInfo` (`0x2a0f40`),
//!     `NtUserDwmWindowNotificationsEnabled` (`0x29e350`): unconditionally fail
//!     in Win11 26100 (`ERROR_INVALID_HANDLE` / `ERROR_INVALID_STATE`).
//!   - `NtUserGetUniformSpaceMapping` (`win32kbase.sys` `0x0dc100`): requires
//!     active Win32k uniform-space display topology (`DrvIsUniformSpaceMapping`),
//!     which has no guest setter/mode in `win32-rt`.
//!
//! # Documented limits
//! - `NtUserGetRequiredCursorSizes`: `user32::cursor` does not expose whether a
//!   handle is a linked DPI sub-cursor (`pcur->pcurHead != pcur`), so any live
//!   cursor/icon handle accepted by `cursor::is_valid_cursor_or_icon` is
//!   accepted. Base cursor size queries `SPI_GETCURSORSIZE (0x2028)` and falls
//!   back to 96-DPI `SM_CXCURSOR` (`32`).
//! - `NtUserGetHimetricScaleFactorFromPixelLocation`: `INVALID_HANDLE_VALUE`
//!   and live guest pointer devices from `GetPointerDevices` are validated via
//!   `user32::input::GetPointerDeviceRects`.

use super::UnicodeString;
use crate::kernel32::memory;
use crate::macos::display;
use crate::ntdll::{
    STATUS_ACCESS_DENIED, STATUS_OBJECT_NAME_INVALID, STATUS_OBJECT_NAME_NOT_FOUND,
    STATUS_SUCCESS, STATUS_UNSUCCESSFUL,
};
use crate::teb;
use crate::types::{err, BOOL, FALSE, HANDLE, NTSTATUS, TRUE};
use crate::user32::{cursor, e, guest, input, misc as u32_misc, monitor, set_error, window, RECT};
use u32_misc::station::{self, Request, Target};

const REQUIRED_CURSOR_SIZES_COUNT: usize = 5;
const REQUIRED_CURSOR_SIZES_BYTES: usize = REQUIRED_CURSOR_SIZES_COUNT * 8; // 0x28
const CURSOR_BUCKET_BASE_PX: [u32; REQUIRED_CURSOR_SIZES_COUNT] = [32, 48, 64, 96, 128];
const SPI_GETCURSORSIZE: u32 = 0x2028;
const SM_CXCURSOR: i32 = 13;

const HDEV_NAME_CHARS: usize = 32; // CCHDEVICENAME (0x20)
const HDEV_NAME_BYTES: usize = HDEV_NAME_CHARS * 2; // 0x40
const MONITORINFOEXW_SIZE: usize = 104;

const SM_XVIRTUALSCREEN: i32 = 76;
const SM_YVIRTUALSCREEN: i32 = 77;
const SM_CXVIRTUALSCREEN: i32 = 78;
const SM_CYVIRTUALSCREEN: i32 = 79;
const MONITOR_DEFAULTTONEAREST: u32 = 2;
const DPI_AWARENESS_UNAWARE: i32 = 0;
const DPI_AWARENESS_PER_MONITOR_AWARE: i32 = 2;

const MAXIMUM_ALLOWED: u32 = 0x0200_0000;
const ERROR_BAD_PATHNAME: u32 = 161;
const ERROR_FILENAME_EXCED_RANGE: u32 = 206;

/// Maps monitor DPI to the 5 Win32k cursor-size buckets verified in
/// `win32kfull.sys` `0x1c00636d0`: `<144 -> 0 (32px)`, `<192 -> 1 (48px)`,
/// `<288 -> 2 (64px)`, `<384 -> 3 (96px)`, `>=384 -> 4 (128px)`.
#[inline]
fn dpi_to_cursor_bucket(dpi: u32) -> usize {
    if dpi < 144 {
        0
    } else if dpi < 192 {
        1
    } else if dpi < 288 {
        2
    } else if dpi < 384 {
        3
    } else {
        4
    }
}

#[inline]
fn mul_div_u32(a: u32, b: u32, c: u32) -> u32 {
    if c == 0 {
        return 0;
    }
    ((u64::from(a) * u64::from(b) + u64::from(c) / 2) / u64::from(c)) as u32
}

fn reduce_scale_ratio(num: u64, den: u64) -> (u32, u32) {
    if num == 0 || den == 0 {
        return (1, 1);
    }
    let mut a = num;
    let mut b = den;
    while b != 0 {
        let r = a % b;
        a = b;
        b = r;
    }
    let mut x = num / a;
    let mut y = den / a;
    while x > i32::MAX as u64 || y > i32::MAX as u64 {
        x >>= 1;
        y >>= 1;
    }
    if x == 0 || y == 0 {
        (1, 1)
    } else {
        (x as u32, y as u32)
    }
}

unsafe fn compute_himetric_scale(pt: u64, disp_rect: RECT) -> (u32, u32) {
    let mons = display::monitors();
    if mons.len() <= 1 {
        return (1, 1);
    }
    let vx = u32_misc::GetSystemMetrics(SM_XVIRTUALSCREEN);
    let vy = u32_misc::GetSystemMetrics(SM_YVIRTUALSCREEN);
    let vw = u32_misc::GetSystemMetrics(SM_CXVIRTUALSCREEN);
    let vh = u32_misc::GetSystemMetrics(SM_CYVIRTUALSCREEN);
    let vscreen = RECT::new(vx, vy, vx.saturating_add(vw), vy.saturating_add(vh));
    if disp_rect != vscreen {
        return (1, 1);
    }
    let ctx = u32_misc::GetThreadDpiAwarenessContext();
    let awareness = u32_misc::GetAwarenessFromDpiAwarenessContext(ctx);
    if awareness == DPI_AWARENESS_PER_MONITOR_AWARE {
        return (1, 1);
    }
    let hmon = monitor::MonitorFromPoint(pt, MONITOR_DEFAULTTONEAREST);
    let (Some(mon_rect), Some(mon_dpi)) = (
        monitor::monitor_bounds(hmon),
        monitor::dpi_for_monitor(hmon),
    ) else {
        return (1, 1);
    };
    let thread_dpi = if awareness == DPI_AWARENESS_UNAWARE {
        96u32
    } else {
        window::GetDpiForSystem().max(1)
    };
    let primary_dpi = monitor::primary_dpi().max(1);
    let mon_phys_w = mon_rect.width().max(0) as u32;
    let vscreen_phys_w = vscreen.width().max(0) as u32;
    if mon_phys_w == 0 || vscreen_phys_w == 0 || mon_dpi == 0 {
        return (1, 1);
    }
    let mon_logical_w = mul_div_u32(mon_phys_w, thread_dpi, mon_dpi);
    let vscreen_logical_w = mul_div_u32(vscreen_phys_w, thread_dpi, primary_dpi);
    reduce_scale_ratio(
        u64::from(mon_logical_w) * u64::from(vscreen_phys_w),
        u64::from(mon_phys_w) * u64::from(vscreen_logical_w),
    )
}

/// Populates the 40-byte (`0x28`) `[{ required: u32, size: u32 }; 5]` required
/// cursor-size table for live guest monitors (`win32kfull.sys` `0x211170`).
pub unsafe extern "win64" fn NtUserGetRequiredCursorSizes(hcur: usize, out: *mut u8) -> BOOL {
    if !cursor::is_valid_cursor_or_icon(hcur) {
        set_error(e::INVALID_CURSOR_HANDLE);
        return FALSE;
    }
    // ProbeForWrite(out, 0x28, 4) under SEH filter 0x33474b (returns FALSE
    // without modifying LastError).
    if out.is_null()
        || (out as usize & 3) != 0
        || !guest::valid(out as usize, REQUIRED_CURSOR_SIZES_BYTES, true)
    {
        return FALSE;
    }

    let saved_error = teb::last_error();
    let mut base_size = 0u32;
    let spi_ok = u32_misc::SystemParametersInfoW(
        SPI_GETCURSORSIZE,
        0,
        (&mut base_size as *mut u32).cast(),
        0,
    ) != FALSE;
    let base_cursor_px = if spi_ok && base_size > 0 {
        base_size
    } else {
        u32_misc::GetSystemMetricsForDpi(SM_CXCURSOR, 96).max(1) as u32
    };
    set_error(saved_error);

    let mut required = [0u32; REQUIRED_CURSOR_SIZES_COUNT];
    let mons = display::monitors();
    if mons.is_empty() {
        required[dpi_to_cursor_bucket(monitor::primary_dpi())] = 1;
    } else {
        for m in &mons {
            let hmon = monitor::hmonitor_for_id(m.id);
            let dpi = if hmon != 0 {
                monitor::dpi_for_monitor(hmon).unwrap_or_else(|| m.dpi())
            } else {
                m.dpi()
            };
            required[dpi_to_cursor_bucket(dpi)] = 1;
        }
    }

    let mut buf = [0u8; REQUIRED_CURSOR_SIZES_BYTES];
    for i in 0..REQUIRED_CURSOR_SIZES_COUNT {
        let px = mul_div_u32(CURSOR_BUCKET_BASE_PX[i], base_cursor_px, 32);
        buf[i * 8..i * 8 + 4].copy_from_slice(&required[i].to_le_bytes());
        buf[i * 8 + 4..i * 8 + 8].copy_from_slice(&px.to_le_bytes());
    }

    if memory::write_guest_io_bytes(out, &buf).is_err() {
        return FALSE;
    }
    TRUE
}

/// Copies the NUL-terminated UTF-16 display device name (`\\.\DISPLAY<N>`, up
/// to 32 WCHARs including NUL) for a live guest `HMONITOR` (`win32kbase.sys`
/// `0x0bb4d0`).
pub unsafe extern "win64" fn NtUserGetHDevName(hmonitor: usize, out: *mut u16) -> BOOL {
    let mut mi = [0u8; MONITORINFOEXW_SIZE];
    mi[0..4].copy_from_slice(&(MONITORINFOEXW_SIZE as u32).to_le_bytes());
    if monitor::GetMonitorInfoW(hmonitor, mi.as_mut_ptr()) == FALSE {
        // GetMonitorInfoW sets ERROR_INVALID_MONITOR_HANDLE (1461 == 0x5b5).
        return FALSE;
    }

    // Win64 win32kbase!NtUserGetHDevName checks 4-byte alignment (testb $3, %dil)
    // and probes 0x40 bytes; SEH filter 0x254870 maps both faults to ERROR_NOACCESS.
    if out.is_null()
        || (out as usize & 3) != 0
        || !guest::valid(out as usize, HDEV_NAME_BYTES, true)
    {
        set_error(e::NOACCESS);
        return FALSE;
    }

    let dev_bytes = &mi[40..40 + HDEV_NAME_BYTES];
    let mut copy_chars = 0usize;
    while copy_chars + 1 < HDEV_NAME_CHARS {
        let ch = u16::from_le_bytes([
            dev_bytes[copy_chars * 2],
            dev_bytes[copy_chars * 2 + 1],
        ]);
        if ch == 0 {
            break;
        }
        copy_chars += 1;
    }

    let mut payload = Vec::with_capacity((copy_chars + 1) * 2);
    payload.extend_from_slice(&dev_bytes[..copy_chars * 2]);
    payload.extend_from_slice(&0u16.to_le_bytes());
    if memory::write_guest_io_bytes(out.cast(), &payload).is_err() {
        set_error(e::NOACCESS);
        return FALSE;
    }
    TRUE
}

/// Computes the HIMETRIC-to-pixel scale ratio `(scale_x, scale_y)` for a live
/// pointer device at screen location `pt` (`win32kfull.sys` `0x24eae0`).
pub unsafe extern "win64" fn NtUserGetHimetricScaleFactorFromPixelLocation(
    device: HANDLE,
    pt: u64,
    out_scale_x: *mut u32,
    out_scale_y: *mut u32,
) -> BOOL {
    if device.is_null() || out_scale_x.is_null() || out_scale_y.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }

    let saved_error = teb::last_error();
    let mut dev_rect = RECT::default();
    let mut disp_rect = RECT::default();
    if input::GetPointerDeviceRects(device, &mut dev_rect, &mut disp_rect) == FALSE {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    set_error(saved_error);

    if !guest::valid(out_scale_x as usize, 4, true)
        || !guest::valid(out_scale_y as usize, 4, true)
    {
        set_error(e::NOACCESS);
        return FALSE;
    }

    let (scale_x, scale_y) = compute_himetric_scale(pt, disp_rect);
    if memory::write_guest_io_bytes(out_scale_x.cast(), &scale_x.to_le_bytes()).is_err()
        || memory::write_guest_io_bytes(out_scale_y.cast(), &scale_y.to_le_bytes()).is_err()
    {
        set_error(e::NOACCESS);
        return FALSE;
    }
    TRUE
}

/// Resolves and canonicalizes an in-out `UNICODE_STRING` desktop path
/// (`""` -> `"WinSta0\\Default"`, `"<Desk>"` -> `"WinSta0\\<Desk>"`, or
/// `"<Station>\\<Desk>"`) against live guest window stations and desktops
/// (`win32kfull.sys` `0x2a4670`, `xxxResolveDesktopForWOW` `0x29737c`).
pub unsafe extern "win64" fn NtUserResolveDesktopForWOW(
    desktop: *mut UnicodeString,
) -> NTSTATUS {
    let us_size = std::mem::size_of::<UnicodeString>();
    if desktop.is_null() || !guest::valid(desktop as usize, us_size, true) {
        return STATUS_UNSUCCESSFUL;
    }

    let mut hdr = [0u8; 16];
    if memory::read_guest_io_bytes(desktop.cast::<u8>().cast_const(), &mut hdr).is_err() {
        return STATUS_UNSUCCESSFUL;
    }
    let length = u16::from_le_bytes([hdr[0], hdr[1]]);
    let maximum_length = u16::from_le_bytes([hdr[2], hdr[3]]);
    let buffer_addr = usize::from_le_bytes(hdr[8..16].try_into().unwrap());

    if maximum_length == 0
        || length > maximum_length
        || (length & 1) != 0
        || (buffer_addr & 1) != 0
        || !guest::valid(buffer_addr, maximum_length as usize, true)
    {
        return STATUS_UNSUCCESSFUL;
    }

    let mut raw = vec![0u8; length as usize];
    if length != 0 && memory::read_guest_io_bytes(buffer_addr as *const u8, &mut raw).is_err() {
        return STATUS_UNSUCCESSFUL;
    }
    let units: Vec<u16> = raw
        .chunks_exact(2)
        .map(|c| u16::from_le_bytes([c[0], c[1]]))
        .collect();
    let Ok(input_str) = String::from_utf16(&units) else {
        return STATUS_OBJECT_NAME_INVALID;
    };

    let (station_name, desktop_name): (&str, &str) = if input_str.is_empty() {
        ("WinSta0", "Default")
    } else if let Some(sep) = input_str.find('\\') {
        (&input_str[..sep], &input_str[sep + 1..])
    } else {
        ("WinSta0", input_str.as_str())
    };

    let saved_error = teb::last_error();
    if station_name.is_empty() {
        set_error(saved_error);
        return STATUS_ACCESS_DENIED;
    }
    let h_station = station::open(
        station_name,
        Target::Station,
        Request::Open,
        true,
        false,
        MAXIMUM_ALLOWED,
    );
    if h_station == 0 {
        set_error(saved_error);
        return STATUS_ACCESS_DENIED;
    }

    if desktop_name.is_empty() {
        let _ = station::CloseWindowStation(h_station);
        set_error(saved_error);
        return STATUS_OBJECT_NAME_INVALID;
    }
    let h_desktop = station::open(
        desktop_name,
        Target::Desktop(h_station),
        Request::Open,
        true,
        false,
        MAXIMUM_ALLOWED,
    );
    let desktop_err = teb::last_error();
    let _ = station::CloseWindowStation(h_station);
    if h_desktop == 0 {
        set_error(saved_error);
        return match desktop_err {
            err::ERROR_INVALID_NAME
            | err::ERROR_INVALID_PARAMETER
            | ERROR_BAD_PATHNAME
            | ERROR_FILENAME_EXCED_RANGE => STATUS_OBJECT_NAME_INVALID,
            err::ERROR_ACCESS_DENIED => STATUS_ACCESS_DENIED,
            _ => STATUS_OBJECT_NAME_NOT_FOUND,
        };
    }
    let _ = station::CloseDesktop(h_desktop);
    set_error(saved_error);

    // Match xxxResolveDesktopForWOW (0x297703..0x29773c): RtlCopyUnicodeString
    // of station, then RtlAppendUnicodeToString("\\"), then
    // RtlAppendUnicodeStringToString(desktop), bounded by MaximumLength.
    let max_chars = (maximum_length / 2) as usize;
    let station_u16: Vec<u16> = station_name.encode_utf16().collect();
    let desktop_u16: Vec<u16> = desktop_name.encode_utf16().collect();
    let mut out_units = Vec::with_capacity(max_chars);
    out_units.extend_from_slice(&station_u16[..station_u16.len().min(max_chars)]);
    if out_units.len() + 1 <= max_chars {
        out_units.push(b'\\' as u16);
    }
    if out_units.len() + desktop_u16.len() <= max_chars {
        out_units.extend_from_slice(&desktop_u16);
    }

    let out_byte_len = (out_units.len() * 2) as u16;
    let mut out_bytes = Vec::with_capacity(out_byte_len as usize + 2);
    for &u in &out_units {
        out_bytes.extend_from_slice(&u.to_le_bytes());
    }
    if out_units.len() < max_chars {
        out_bytes.extend_from_slice(&0u16.to_le_bytes());
    }

    if !out_bytes.is_empty()
        && memory::write_guest_io_bytes(buffer_addr as *mut u8, &out_bytes).is_err()
    {
        return STATUS_UNSUCCESSFUL;
    }

    hdr[0..2].copy_from_slice(&out_byte_len.to_le_bytes());
    if memory::write_guest_io_bytes(desktop.cast(), &hdr).is_err() {
        return STATUS_UNSUCCESSFUL;
    }
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::types::{INVALID_HANDLE_VALUE, LPCWSTR};
    use std::ptr::{null, null_mut};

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
                    id: 6601,
                    primary: true,
                    rect: primary_rect,
                    work: RECT::new(0, 24, 1920, 1080),
                    scale_factor: 1.0,
                    cocoa_frame: (0.0, 0.0, 1920.0, 1080.0),
                    refresh_hz: 60,
                    refresh_num: 60,
                    refresh_den: 1,
                    native_modes: Vec::new(),
                    name: "Cursor66Primary96".into(),
                },
                display::Monitor {
                    id: 6602,
                    primary: false,
                    rect: secondary_rect,
                    work: secondary_rect,
                    scale_factor: 2.0,
                    cocoa_frame: (1920.0, 0.0, 1280.0, 720.0),
                    refresh_hz: 60,
                    refresh_num: 60,
                    refresh_den: 1,
                    native_modes: Vec::new(),
                    name: "Cursor66Secondary192".into(),
                },
            ],
            scale: 1.0,
            primary_h_pt: 1080.0,
            titlebar_pt: 28.0,
        }
    }

    fn single_monitor_displays() -> display::Displays {
        let rect = RECT::new(0, 0, 1920, 1080);
        display::Displays {
            primary_mm: None,
            monitors: vec![display::Monitor {
                id: 6603,
                primary: true,
                rect,
                work: RECT::new(0, 24, 1920, 1080),
                scale_factor: 1.0,
                cocoa_frame: (0.0, 0.0, 1920.0, 1080.0),
                refresh_hz: 60,
                refresh_num: 60,
                refresh_den: 1,
                native_modes: Vec::new(),
                name: "Cursor66Single96".into(),
            }],
            scale: 1.0,
            primary_h_pt: 1080.0,
            titlebar_pt: 28.0,
        }
    }

    #[test]
    fn required_cursor_sizes_tracks_live_monitors_and_error_contracts() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        display::with_test_displays(two_monitor_displays(), || unsafe {
            let hcur = cursor::LoadCursorW(null_mut(), 32512 as LPCWSTR);
            assert_ne!(hcur, 0);

            // Invalid cursor handle sets ERROR_INVALID_CURSOR_HANDLE (1402).
            let mut out = [0xAA55_AA55u32; 10];
            set_error(0);
            assert_eq!(NtUserGetRequiredCursorSizes(0, out.as_mut_ptr().cast()), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_CURSOR_HANDLE);
            set_error(0);
            assert_eq!(
                NtUserGetRequiredCursorSizes(0x0009_9990, out.as_mut_ptr().cast()),
                FALSE
            );
            assert_eq!(teb::last_error(), e::INVALID_CURSOR_HANDLE);

            // Valid call populates 5 { required, size } pairs matching 96 DPI (bucket 0)
            // and 192 DPI (bucket 2).
            let hmon0 = monitor::hmonitor_for_id(6601);
            let hmon1 = monitor::hmonitor_for_id(6602);
            let b0 = dpi_to_cursor_bucket(monitor::dpi_for_monitor(hmon0).unwrap());
            let b1 = dpi_to_cursor_bucket(monitor::dpi_for_monitor(hmon1).unwrap());

            set_error(0x1234);
            assert_eq!(
                NtUserGetRequiredCursorSizes(hcur, out.as_mut_ptr().cast()),
                TRUE
            );
            assert_eq!(teb::last_error(), 0x1234);
            for i in 0..5 {
                let expected_req = if i == b0 || i == b1 { 1 } else { 0 };
                assert_eq!(out[i * 2], expected_req, "bucket {i} required");
                assert_eq!(out[i * 2 + 1], CURSOR_BUCKET_BASE_PX[i], "bucket {i} size");
            }

            // Live CCD DPI override shifts monitor 0 into a new cursor-size bucket.
            let mut pkt = [0u32; 6];
            pkt[0] = DISPLAYCONFIG_DEVICE_INFO_SET_DPI_SCALE;
            pkt[1] = 24;
            pkt[4] = 0; // source 0
            pkt[5] = 2; // +2 steps (100% -> 150% = 144 DPI -> bucket 1)
            if monitor::DisplayConfigSetDeviceInfo(pkt.as_ptr()) == 0 {
                let over_b0 = dpi_to_cursor_bucket(monitor::dpi_for_monitor(hmon0).unwrap());
                assert_eq!(
                    NtUserGetRequiredCursorSizes(hcur, out.as_mut_ptr().cast()),
                    TRUE
                );
                for i in 0..5 {
                    let expected_req = if i == over_b0 || i == b1 { 1 } else { 0 };
                    assert_eq!(out[i * 2], expected_req, "override bucket {i}");
                }
                pkt[5] = 0;
                assert_eq!(monitor::DisplayConfigSetDeviceInfo(pkt.as_ptr()), 0);
            }

            // NULL, misaligned (+1/+2), low address, and read-only page fail without
            // modifying LastError (matching SEH filter 0x33474b).
            set_error(0x3456);
            assert_eq!(NtUserGetRequiredCursorSizes(hcur, null_mut()), FALSE);
            assert_eq!(teb::last_error(), 0x3456);

            let mut raw = [0u8; REQUIRED_CURSOR_SIZES_BYTES + 4];
            let base = raw.as_mut_ptr() as usize;
            let unaligned = if (base & 3) == 0 { base + 2 } else { base };
            set_error(0x3456);
            assert_eq!(NtUserGetRequiredCursorSizes(hcur, unaligned as *mut u8), FALSE);
            assert_eq!(teb::last_error(), 0x3456);

            let page = memory::VirtualAlloc(null_mut(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!page.is_null());
            let mut old_prot = 0u32;
            assert_eq!(memory::VirtualProtect(page, 4096, PAGE_READONLY, &mut old_prot), TRUE);
            set_error(0x3456);
            assert_eq!(NtUserGetRequiredCursorSizes(hcur, page.cast()), FALSE);
            assert_eq!(teb::last_error(), 0x3456);
            assert_eq!(memory::VirtualFree(page, 0, MEM_RELEASE), TRUE);
        });
    }

    #[test]
    fn get_hdev_name_matches_monitor_info_and_checks_alignment_and_handles() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        display::with_test_displays(two_monitor_displays(), || unsafe {
            let hmon0 = monitor::hmonitor_for_id(6601);
            let hmon1 = monitor::hmonitor_for_id(6602);
            assert_ne!(hmon0, 0);
            assert_ne!(hmon1, 0);

            // Aligned 32-WCHAR output buffer with sentinel values past NUL.
            let mut aligned = [0xBEEF_BEEFu32; 16];
            let out_ptr: *mut u16 = aligned.as_mut_ptr().cast();
            assert_eq!(NtUserGetHDevName(hmon0, out_ptr), TRUE);
            let slice0 = std::slice::from_raw_parts(out_ptr, HDEV_NAME_CHARS);
            let nul0 = slice0.iter().position(|&c| c == 0).unwrap();
            let name0 = String::from_utf16(&slice0[..nul0]).unwrap();
            assert_eq!(name0, r"\\.\DISPLAY1");
            // Trailing words beyond the NUL terminator remain untouched.
            assert_eq!(slice0[nul0 + 1], 0xBEEF);

            aligned.fill(0xCAFE_CAFE);
            assert_eq!(NtUserGetHDevName(hmon1, out_ptr), TRUE);
            let slice1 = std::slice::from_raw_parts(out_ptr, HDEV_NAME_CHARS);
            let nul1 = slice1.iter().position(|&c| c == 0).unwrap();
            let name1 = String::from_utf16(&slice1[..nul1]).unwrap();
            assert_eq!(name1, r"\\.\DISPLAY2");
            assert_eq!(slice1[nul1 + 1], 0xCAFE);

            // Cross-check against GetMonitorInfoW(MONITORINFOEXW).
            let mut mi = [0u8; MONITORINFOEXW_SIZE];
            mi[0..4].copy_from_slice(&(MONITORINFOEXW_SIZE as u32).to_le_bytes());
            assert_eq!(monitor::GetMonitorInfoW(hmon1, mi.as_mut_ptr()), TRUE);
            let mi_units: Vec<u16> = mi[40..40 + HDEV_NAME_BYTES]
                .chunks_exact(2)
                .map(|c| u16::from_le_bytes([c[0], c[1]]))
                .take_while(|&u| u != 0)
                .collect();
            assert_eq!(String::from_utf16(&mi_units).unwrap(), name1);

            // Invalid monitor handles set ERROR_INVALID_MONITOR_HANDLE (1461).
            set_error(0);
            assert_eq!(NtUserGetHDevName(0, out_ptr), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_MONITOR_HANDLE);
            set_error(0);
            assert_eq!(NtUserGetHDevName(0x1000_9990, out_ptr), FALSE);
            assert_eq!(teb::last_error(), e::INVALID_MONITOR_HANDLE);

            // NULL, 2-byte-only aligned (misaligned for 4-byte check), and read-only
            // page fail with ERROR_NOACCESS (998).
            set_error(0);
            assert_eq!(NtUserGetHDevName(hmon0, null_mut()), FALSE);
            assert_eq!(teb::last_error(), e::NOACCESS);

            let mut wide_pad = [0u16; HDEV_NAME_CHARS + 2];
            let mis = if (wide_pad.as_ptr() as usize & 3) == 0 {
                wide_pad.as_mut_ptr().add(1)
            } else {
                wide_pad.as_mut_ptr()
            };
            set_error(0);
            assert_eq!(NtUserGetHDevName(hmon0, mis), FALSE);
            assert_eq!(teb::last_error(), e::NOACCESS);

            let page = memory::VirtualAlloc(null_mut(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!page.is_null());
            let mut old_prot = 0u32;
            assert_eq!(memory::VirtualProtect(page, 4096, PAGE_READONLY, &mut old_prot), TRUE);
            set_error(0);
            assert_eq!(NtUserGetHDevName(hmon0, page.cast()), FALSE);
            assert_eq!(teb::last_error(), e::NOACCESS);
            assert_eq!(memory::VirtualFree(page, 0, MEM_RELEASE), TRUE);
        });
    }

    #[test]
    fn himetric_scale_factor_handles_single_multi_monitor_awareness_and_errors() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let saved_ctx = unsafe { u32_misc::GetThreadDpiAwarenessContext() };

        // Single-monitor fast path returns (1, 1) even for unaware threads.
        display::with_test_displays(single_monitor_displays(), || unsafe {
            let _ = u32_misc::SetThreadDpiAwarenessContext(-1); // UNAWARE
            let (mut sx, mut sy) = (0u32, 0u32);
            assert_eq!(
                NtUserGetHimetricScaleFactorFromPixelLocation(
                    INVALID_HANDLE_VALUE,
                    0,
                    &mut sx,
                    &mut sy,
                ),
                TRUE
            );
            assert_eq!((sx, sy), (1, 1));
        });

        // Two-monitor (96 DPI primary, 192 DPI secondary at x=1920..4480).
        display::with_test_displays(two_monitor_displays(), || unsafe {
            let (mut sx, mut sy) = (0u32, 0u32);

            // Per-monitor aware (-4): (1, 1) on both monitors.
            let _ = u32_misc::SetThreadDpiAwarenessContext(-4);
            let pt_sec = (2000u32 as u64) | ((100u32 as u64) << 32);
            assert_eq!(
                NtUserGetHimetricScaleFactorFromPixelLocation(
                    INVALID_HANDLE_VALUE,
                    pt_sec,
                    &mut sx,
                    &mut sy,
                ),
                TRUE
            );
            assert_eq!((sx, sy), (1, 1));

            // DPI-unaware (-1): primary 96 DPI -> (1, 1); secondary 192 DPI -> (1, 2).
            let _ = u32_misc::SetThreadDpiAwarenessContext(-1);
            let pt_pri = (100u32 as u64) | ((100u32 as u64) << 32);
            assert_eq!(
                NtUserGetHimetricScaleFactorFromPixelLocation(
                    INVALID_HANDLE_VALUE,
                    pt_pri,
                    &mut sx,
                    &mut sy,
                ),
                TRUE
            );
            assert_eq!((sx, sy), (1, 1));

            assert_eq!(
                NtUserGetHimetricScaleFactorFromPixelLocation(
                    INVALID_HANDLE_VALUE,
                    pt_sec,
                    &mut sx,
                    &mut sy,
                ),
                TRUE
            );
            assert_eq!((sx, sy), (1, 2));

            // Negative parameter and pointer checks.
            set_error(0);
            assert_eq!(
                NtUserGetHimetricScaleFactorFromPixelLocation(null_mut(), 0, &mut sx, &mut sy),
                FALSE
            );
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

            set_error(0);
            assert_eq!(
                NtUserGetHimetricScaleFactorFromPixelLocation(
                    0x1234usize as HANDLE,
                    0,
                    &mut sx,
                    &mut sy,
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

            set_error(0);
            assert_eq!(
                NtUserGetHimetricScaleFactorFromPixelLocation(
                    INVALID_HANDLE_VALUE,
                    0,
                    null_mut(),
                    &mut sy,
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), e::INVALID_PARAMETER);

            let page = memory::VirtualAlloc(null_mut(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!page.is_null());
            let mut old_prot = 0u32;
            assert_eq!(memory::VirtualProtect(page, 4096, PAGE_READONLY, &mut old_prot), TRUE);
            set_error(0);
            assert_eq!(
                NtUserGetHimetricScaleFactorFromPixelLocation(
                    INVALID_HANDLE_VALUE,
                    0,
                    page.cast(),
                    &mut sy,
                ),
                FALSE
            );
            assert_eq!(teb::last_error(), e::NOACCESS);
            assert_eq!(memory::VirtualFree(page, 0, MEM_RELEASE), TRUE);
        });

        unsafe {
            let _ = u32_misc::SetThreadDpiAwarenessContext(saved_ctx);
        }
    }

    #[test]
    fn resolve_desktop_for_wow_resolves_live_objects_and_enforces_contracts() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            // Invalid descriptor / buffer shapes return STATUS_UNSUCCESSFUL without
            // clobbering LastError.
            set_error(0x4321);
            assert_eq!(NtUserResolveDesktopForWOW(null_mut()), STATUS_UNSUCCESSFUL);
            assert_eq!(teb::last_error(), 0x4321);

            let mut buf = [0u16; 64];
            let mut zero_max = UnicodeString {
                length: 0,
                maximum_length: 0,
                _pad: 0,
                buffer: buf.as_mut_ptr(),
            };
            assert_eq!(NtUserResolveDesktopForWOW(&mut zero_max), STATUS_UNSUCCESSFUL);

            let mut odd_len = UnicodeString {
                length: 3,
                maximum_length: 64,
                _pad: 0,
                buffer: buf.as_mut_ptr(),
            };
            assert_eq!(NtUserResolveDesktopForWOW(&mut odd_len), STATUS_UNSUCCESSFUL);

            let mut too_long = UnicodeString {
                length: 40,
                maximum_length: 32,
                _pad: 0,
                buffer: buf.as_mut_ptr(),
            };
            assert_eq!(NtUserResolveDesktopForWOW(&mut too_long), STATUS_UNSUCCESSFUL);

            let mut odd_ptr_buf = [0u8; 64];
            let odd_ptr = (odd_ptr_buf.as_mut_ptr() as usize | 1) as *mut u16;
            let mut mis = UnicodeString {
                length: 0,
                maximum_length: 32,
                _pad: 0,
                buffer: odd_ptr,
            };
            assert_eq!(NtUserResolveDesktopForWOW(&mut mis), STATUS_UNSUCCESSFUL);

            // Empty string resolves to "WinSta0\\Default".
            buf.fill(0x5A5A);
            let mut us = UnicodeString {
                length: 0,
                maximum_length: (buf.len() * 2) as u16,
                _pad: 0,
                buffer: buf.as_mut_ptr(),
            };
            set_error(0x5678);
            assert_eq!(NtUserResolveDesktopForWOW(&mut us), STATUS_SUCCESS);
            assert_eq!(teb::last_error(), 0x5678);
            assert_eq!(us.length, (15 * 2) as u16);
            assert_eq!(us.maximum_length, (buf.len() * 2) as u16);
            assert_eq!(us.buffer, buf.as_mut_ptr());
            assert_eq!(String::from_utf16(&buf[..15]).unwrap(), r"WinSta0\Default");
            assert_eq!(buf[15], 0);

            // Desktop-only name resolves under WinSta0.
            let desk_only: Vec<u16> = "Default".encode_utf16().collect();
            buf[..desk_only.len()].copy_from_slice(&desk_only);
            us.length = (desk_only.len() * 2) as u16;
            assert_eq!(NtUserResolveDesktopForWOW(&mut us), STATUS_SUCCESS);
            assert_eq!(
                String::from_utf16(&buf[..(us.length / 2) as usize]).unwrap(),
                r"WinSta0\Default"
            );

            // Case-insensitive explicit station\desktop preserves caller spelling.
            let lower: Vec<u16> = r"winsta0\default".encode_utf16().collect();
            buf[..lower.len()].copy_from_slice(&lower);
            us.length = (lower.len() * 2) as u16;
            assert_eq!(NtUserResolveDesktopForWOW(&mut us), STATUS_SUCCESS);
            assert_eq!(
                String::from_utf16(&buf[..(us.length / 2) as usize]).unwrap(),
                r"winsta0\default"
            );

            // Live custom desktop created via CreateDesktopW resolves while open,
            // then returns STATUS_OBJECT_NAME_NOT_FOUND after closing.
            let custom_w = wide_z("Cursor66LiveDesk");
            let h_desk = station::CreateDesktopW(
                custom_w.as_ptr(),
                null(),
                null(),
                0,
                MAXIMUM_ALLOWED,
                null(),
            );
            assert_ne!(h_desk, 0);
            let custom_in: Vec<u16> = "Cursor66LiveDesk".encode_utf16().collect();
            buf[..custom_in.len()].copy_from_slice(&custom_in);
            us.length = (custom_in.len() * 2) as u16;
            assert_eq!(NtUserResolveDesktopForWOW(&mut us), STATUS_SUCCESS);
            assert_eq!(
                String::from_utf16(&buf[..(us.length / 2) as usize]).unwrap(),
                r"WinSta0\Cursor66LiveDesk"
            );
            assert_eq!(station::CloseDesktop(h_desk), TRUE);

            buf[..custom_in.len()].copy_from_slice(&custom_in);
            us.length = (custom_in.len() * 2) as u16;
            assert_eq!(NtUserResolveDesktopForWOW(&mut us), STATUS_OBJECT_NAME_NOT_FOUND);

            // Missing station -> STATUS_ACCESS_DENIED; empty desktop -> STATUS_OBJECT_NAME_INVALID.
            let bad_sta: Vec<u16> = r"NoSuchSta66\Default".encode_utf16().collect();
            buf[..bad_sta.len()].copy_from_slice(&bad_sta);
            us.length = (bad_sta.len() * 2) as u16;
            assert_eq!(NtUserResolveDesktopForWOW(&mut us), STATUS_ACCESS_DENIED);

            let empty_desk: Vec<u16> = r"WinSta0\".encode_utf16().collect();
            buf[..empty_desk.len()].copy_from_slice(&empty_desk);
            us.length = (empty_desk.len() * 2) as u16;
            assert_eq!(NtUserResolveDesktopForWOW(&mut us), STATUS_OBJECT_NAME_INVALID);

            // Small MaximumLength truncates cleanly without overflowing guard bytes.
            let mut small = [0x7777u16; 12];
            let mut short_us = UnicodeString {
                length: 0,
                maximum_length: 16, // fits "WinSta0\\" (8 WCHARs), not "Default"
                _pad: 0,
                buffer: small.as_mut_ptr(),
            };
            assert_eq!(NtUserResolveDesktopForWOW(&mut short_us), STATUS_SUCCESS);
            assert_eq!(short_us.length, 16);
            assert_eq!(String::from_utf16(&small[..8]).unwrap(), r"WinSta0\");
            assert_eq!(small[8], 0x7777);

            // Read-only buffer fails with STATUS_UNSUCCESSFUL.
            let page = memory::VirtualAlloc(null_mut(), 4096, MEM_COMMIT | MEM_RESERVE, PAGE_READWRITE);
            assert!(!page.is_null());
            let mut old_prot = 0u32;
            assert_eq!(memory::VirtualProtect(page, 4096, PAGE_READONLY, &mut old_prot), TRUE);
            let mut ro_us = UnicodeString {
                length: 0,
                maximum_length: 64,
                _pad: 0,
                buffer: page.cast(),
            };
            assert_eq!(NtUserResolveDesktopForWOW(&mut ro_us), STATUS_UNSUCCESSFUL);
            assert_eq!(memory::VirtualFree(page, 0, MEM_RELEASE), TRUE);
        }
    }
}
