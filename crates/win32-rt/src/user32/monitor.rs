//! Monitors: EnumDisplayMonitors, MonitorFrom*, GetMonitorInfo, and CCD
//! display-configuration queries (`GetDisplayConfigBufferSizes` /
//! `QueryDisplayConfig` / `DisplayConfigGetDeviceInfo`).
//!
//! Data comes from the main-thread display cache
//! ([`crate::macos::display`]). HMONITORs are stable per CGDirectDisplayID
//! for the life of the process.

use super::*;
use crate::macos::display::{self, Monitor};
use crate::types::*;
use std::sync::Mutex;

mod config;
// @exports SetDisplayConfig
pub use config::SetDisplayConfig;
pub(crate) use config::{headless_raster, monitors as guest_monitors, set_dpi_steps, target_boot_persistence};

const HMONITOR_BASE: usize = 0x1000_0000;
const MONITOR_DEFAULTTONULL: u32 = 0;
const MONITOR_DEFAULTTOPRIMARY: u32 = 1;
const MONITOR_DEFAULTTONEAREST: u32 = 2;
const MONITORINFOF_PRIMARY: u32 = 1;

/// Display ids in first-seen order; HMONITOR = base + 0x10 * index.
static IDS: Mutex<Vec<u32>> = Mutex::new(Vec::new());

fn handle_of(m: &Monitor) -> usize {
    let mut ids = IDS.lock().unwrap();
    let i = match ids.iter().position(|&i| i == m.id) {
        Some(i) => i,
        None => {
            ids.push(m.id);
            ids.len() - 1
        }
    };
    HMONITOR_BASE + 0x10 * (i + 1)
}

/// HMONITOR of the display with CGDirectDisplayID `id` (0 if unknown); used
/// by `IDXGIOutput::GetDesc`.
pub fn hmonitor_for_id(id: u32) -> usize {
    display::monitors().iter().find(|m| m.id == id).map(handle_of).unwrap_or(0)
}

fn monitor_of(h: usize) -> Option<(usize, Monitor)> {
    if h <= HMONITOR_BASE || (h - HMONITOR_BASE) % 0x10 != 0 {
        return None;
    }
    let i = (h - HMONITOR_BASE) / 0x10;
    let id = *IDS.lock().unwrap().get(i.checked_sub(1)?)?;
    let ms = guest_monitors(false);
    let pos = ms.iter().position(|m| m.id == id)?;
    Some((pos, ms[pos].clone()))
}

fn primary() -> Monitor {
    let ms = guest_monitors(false);
    ms.iter().find(|m| m.primary).cloned().unwrap_or_else(|| ms[0].clone())
}

pub fn primary_work_area() -> RECT {
    primary().work
}

pub(crate) fn monitor_bounds(h: usize) -> Option<RECT> {
    monitor_of(h).map(|(_, m)| m.rect)
}

pub(crate) fn set_monitor_work_area(h: usize, work: RECT) -> Option<bool> {
    let (_, m) = monitor_of(h)?;
    Some(config::set_work_area(&m, work))
}

pub fn primary_rect() -> RECT {
    primary().rect
}

pub fn primary_dpi() -> u32 {
    primary().dpi()
}

pub fn dpi_for_monitor(h: usize) -> Option<u32> {
    monitor_of(h).map(|(_, m)| m.dpi())
}

pub(crate) fn dpi_for_source(index: usize) -> Option<u32> {
    guest_monitors(false).get(index).map(|m| m.dpi())
}

pub fn dpi_for_window(hwnd: usize) -> u32 {
    window_monitor(hwnd, 2).map(|m| m.dpi()).unwrap_or_else(primary_dpi)
}

pub fn scale_for_window(hwnd: usize) -> f64 {
    window_monitor(hwnd, 2).map(|m| m.scale_factor).unwrap_or_else(|| primary().scale_factor)
}

fn area(a: &RECT, b: &RECT) -> u64 {
    a.intersect(b)
        .map(|r| (r.width() as u64).saturating_mul(r.height() as u64))
        .unwrap_or(0)
}

/// Squared edge-to-edge distance between two non-intersecting rectangles.
/// Based on Wine 11.23 dlls/win32u/sysparams.c `get_monitor_from_rect` (LGPL-2.1-or-later).
fn rect_dist2(a: &RECT, b: &RECT) -> u128 {
    let dx: u128 = if a.right <= b.left {
        (b.left as i64 - a.right as i64) as u128
    } else if b.right <= a.left {
        (a.left as i64 - b.right as i64) as u128
    } else {
        0
    };
    let dy: u128 = if a.bottom <= b.top {
        (b.top as i64 - a.bottom as i64) as u128
    } else if b.bottom <= a.top {
        (a.top as i64 - b.bottom as i64) as u128
    } else {
        0
    };
    dx * dx + dy * dy
}

/// Monitor for a rect: largest overlap, else primary or nearest per bitflags.
/// Based on Wine 11.23 dlls/win32u/sysparams.c `get_monitor_from_rect` (LGPL-2.1-or-later).
fn from_rect(r: &RECT, flags: u32) -> Option<Monitor> {
    let ms = guest_monitors(false);
    // Normalize empty/inverted rects to 1x1 at (left, top), matching Wine & Windows.
    let rect = if r.right <= r.left || r.bottom <= r.top {
        RECT::new(r.left, r.top, r.left.saturating_add(1), r.top.saturating_add(1))
    } else {
        *r
    };
    let mut found: Option<&Monitor> = None;
    let mut max_area = 0u64;
    let mut primary_mon: Option<&Monitor> = None;
    let mut nearest: Option<&Monitor> = None;
    let mut min_distance = u128::MAX;

    for m in &ms {
        let a = area(&m.rect, &rect);
        if a > max_area {
            max_area = a;
            found = Some(m);
        }
        if found.is_none() && (flags & MONITOR_DEFAULTTONEAREST) != 0 {
            let d = rect_dist2(&rect, &m.rect);
            if d < min_distance {
                min_distance = d;
                nearest = Some(m);
            }
        }
        if found.is_none() && (flags & MONITOR_DEFAULTTOPRIMARY) != 0 && m.primary {
            primary_mon = Some(m);
        }
    }

    if let Some(m) = found {
        return Some(m.clone());
    }
    if flags == MONITOR_DEFAULTTONULL {
        return None;
    }
    if let Some(m) = primary_mon {
        return Some(m.clone());
    }
    if (flags & MONITOR_DEFAULTTOPRIMARY) != 0 {
        return Some(primary());
    }
    nearest.cloned()
}

fn from_point(p: POINT, flags: u32) -> Option<Monitor> {
    let rect = RECT::new(p.x, p.y, p.x.saturating_add(1), p.y.saturating_add(1));
    from_rect(&rect, flags)
}

/// Based on Wine 11.23 dlls/win32u/sysparams.c `monitor_from_window` (LGPL-2.1-or-later).
fn window_monitor(hwnd: usize, flags: u32) -> Option<Monitor> {
    let r = match window::get(hwnd) {
        Some(w) => {
            let d = w.data();
            if let Some(inherited) = d.inherited_monitor {
                if let Some((_, m)) = monitor_of(inherited) {
                    return Some(m);
                }
            }
            if d.minimized {
                d.normal
            } else {
                drop(d);
                window::window_rect_screen(hwnd)?
            }
        }
        None => {
            if (flags & (MONITOR_DEFAULTTOPRIMARY | MONITOR_DEFAULTTONEAREST)) == 0 {
                return None;
            }
            return from_rect(&RECT::new(0, 0, 1, 1), flags);
        }
    };
    from_rect(&r, flags)
}

/// Associates `hwnd` with `hwnd_inherit`'s monitor (or resets to owner/geometric
/// resolution when `hwnd_inherit` is null). Backed by `WinData::inherited_monitor`
/// and observed directly by `MonitorFromWindow` and monitor DPI/rect helpers.
pub(crate) unsafe fn inherit_window_monitor(hwnd: HWND, hwnd_inherit: HWND) -> BOOL {
    let Some(w) = window::get(hwnd as usize) else {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    };
    if hwnd_inherit.is_null() {
        let owner = {
            let d = w.data();
            if d.owner != 0 { d.owner } else { d.parent }
        };
        let mon = if owner != 0 && window::exists(owner) {
            let h = MonitorFromWindow(owner as HWND, MONITOR_DEFAULTTONEAREST);
            (h != 0).then_some(h)
        } else {
            None
        };
        w.data().inherited_monitor = mon;
        return TRUE;
    }
    if !window::exists(hwnd_inherit as usize) {
        set_error(e::INVALID_WINDOW_HANDLE);
        return FALSE;
    }
    let mon = MonitorFromWindow(hwnd_inherit, MONITOR_DEFAULTTONEAREST);
    w.data().inherited_monitor = (mon != 0).then_some(mon);
    TRUE
}

pub fn work_area_for_window(hwnd: usize) -> RECT {
    window_monitor(hwnd, 2).map(|m| m.work).unwrap_or_else(primary_work_area)
}

pub fn monitor_rect_for_window(hwnd: usize) -> RECT {
    window_monitor(hwnd, 2).map(|m| m.rect).unwrap_or_else(primary_rect)
}

pub unsafe extern "win64" fn MonitorFromWindow(hwnd: HWND, flags: u32) -> usize {
    window_monitor(hwnd as usize, flags).map(|m| handle_of(&m)).unwrap_or(0)
}

pub unsafe extern "win64" fn MonitorFromRect(r: *const RECT, flags: u32) -> usize {
    if !guest::valid(r as usize, std::mem::size_of::<RECT>(), false) {
        set_error(e::NOACCESS);
        return 0;
    }
    let rect = r.read_unaligned();
    from_rect(&rect, flags).map(|m| handle_of(&m)).unwrap_or(0)
}

/// `POINT` is passed by value (8 bytes, one register).
pub unsafe extern "win64" fn MonitorFromPoint(p: u64, flags: u32) -> usize {
    let pt = POINT { x: p as u32 as i32, y: (p >> 32) as u32 as i32 };
    from_point(pt, flags).map(|m| handle_of(&m)).unwrap_or(0)
}

/// MONITORINFO (40) / MONITORINFOEX (A: 72, W: 104).
unsafe fn monitor_info(h: usize, mi: *mut u8, wide: bool) -> BOOL {
    if mi.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if !guest::valid(mi as usize, 4, false) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    let cb = (mi as *const u32).read_unaligned();
    let ex_size = if wide { 104 } else { 72 };
    if cb != 40 && cb != ex_size {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let Some((idx, m)) = monitor_of(h) else {
        set_error(e::INVALID_MONITOR_HANDLE);
        return FALSE;
    };
    if !guest::valid(mi as usize, cb as usize, true) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    (mi.add(4) as *mut RECT).write_unaligned(m.rect);
    (mi.add(20) as *mut RECT).write_unaligned(m.work);
    (mi.add(36) as *mut u32).write_unaligned(if m.primary { MONITORINFOF_PRIMARY } else { 0 });
    if cb == ex_size {
        let name = format!("\\\\.\\DISPLAY{}", idx + 1);
        if wide {
            crate::strings::write_wide_trunc(&name, mi.add(40) as *mut u16, 32);
        } else {
            crate::strings::write_ansi_trunc(&name, mi.add(40), 32);
        }
    }
    TRUE
}

pub unsafe extern "win64" fn GetMonitorInfoW(h: usize, mi: *mut u8) -> BOOL {
    monitor_info(h, mi, true)
}

pub unsafe extern "win64" fn GetMonitorInfoA(h: usize, mi: *mut u8) -> BOOL {
    monitor_info(h, mi, false)
}

type MonitorEnumProc = unsafe extern "win64" fn(usize, usize, *mut RECT, LPARAM) -> BOOL;

/// Snapshot bounds in DC coordinates and the screen-space origin. Resolve
/// window geometry without holding the GDI object table or invoking callbacks.
unsafe fn dc_clip_and_origin(hdc: usize) -> Option<(RECT, POINT)> {
    use crate::misc::gdi32;
    let (hwnd, outer, clip) = gdi32::monitor_dc_clip(hdc)?;
    let mut pt = gdi32::POINT::default();
    if gdi32::GetDCOrgEx(hdc, &mut pt) == FALSE {
        return None;
    }
    let origin = POINT { x: pt.x, y: pt.y };
    let clip = clip.map(|r| RECT::new(r.left, r.top, r.right, r.bottom));
    if hwnd == 0 {
        return Some((clip?, origin));
    }
    let visible = if hwnd == window::DESKTOP_HWND {
        super::misc::virtual_screen()
    } else if outer {
        let r = window::window_rect_screen(hwnd)?;
        RECT::new(0, 0, r.right.saturating_sub(r.left), r.bottom.saturating_sub(r.top))
    } else {
        let (cx, cy) = window::client_size(hwnd)?;
        RECT::new(0, 0, cx.max(0), cy.max(0))
    };
    let limit = clip.map_or(visible, |c| visible.intersect(&c).unwrap_or_default());
    Some((limit, origin))
}

/// Wine 12.0-rc2 dlls/win32u/sysparams.c NtUserEnumDisplayMonitors.
/// Enumerate the primary display first, preserve the caller's DC coordinate
/// space and propagate the callback's stop result through both entry points.
pub unsafe extern "win64" fn EnumDisplayMonitors(hdc: usize, clip: *const RECT, proc_: Option<MonitorEnumProc>, lparam: LPARAM) -> BOOL {
    let Some(f) = proc_ else {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    };
    let (mut limit, origin) = if hdc == 0 {
        (RECT::new(i32::MIN, i32::MIN, i32::MAX, i32::MAX), POINT::default())
    } else if let Some(dc) = dc_clip_and_origin(hdc) {
        dc
    } else {
        set_error(err::ERROR_INVALID_HANDLE);
        return FALSE;
    };
    if !clip.is_null() {
        if !guest::valid(clip as usize, std::mem::size_of::<RECT>(), false) {
            set_error(e::NOACCESS);
            return FALSE;
        }
        let Some(r) = limit.intersect(&clip.read_unaligned()) else { return TRUE };
        limit = r;
    }
    let monitors = guest_monitors(false);
    let ordered = monitors.iter().filter(|m| m.primary)
        .chain(monitors.iter().filter(|m| !m.primary));
    for m in ordered {
        let relative = RECT::new(
            m.rect.left.saturating_sub(origin.x),
            m.rect.top.saturating_sub(origin.y),
            m.rect.right.saturating_sub(origin.x),
            m.rect.bottom.saturating_sub(origin.y),
        );
        let Some(mut r) = relative.intersect(&limit) else { continue };
        if crate::call_guest8(f as usize, handle_of(m) as u64, hdc as u64, (&mut r as *mut RECT) as u64, lparam as u64, 0, 0, 0, 0) as BOOL == FALSE {
            return FALSE;
        }
    }
    TRUE
}

const ENUM_CURRENT_SETTINGS: u32 = u32::MAX;
const ENUM_REGISTRY_SETTINGS: u32 = u32::MAX - 1;

const DM_POSITION: u32 = 0x0000_0020;
const DM_DISPLAYORIENTATION: u32 = 0x0000_0080;
const DM_BITSPERPEL: u32 = 0x0004_0000;
const DM_PELSWIDTH: u32 = 0x0008_0000;
const DM_PELSHEIGHT: u32 = 0x0010_0000;
const DM_DISPLAYFLAGS: u32 = 0x0020_0000;
const DM_DISPLAYFREQUENCY: u32 = 0x0040_0000;
const DM_DISPLAYFIXEDOUTPUT: u32 = 0x2000_0000;

const DISP_CHANGE_SUCCESSFUL: i32 = 0;
const DISP_CHANGE_BADMODE: i32 = -2;
const DISP_CHANGE_BADPARAM: i32 = -5;

const CDS_TEST: u32 = 0x0000_0002;
const CDS_NORESET: u32 = 0x1000_0000;

/// The active VidPN source IDs are the zero-based positions reported by
/// QueryDisplayConfig. Accept only the device names we advertise, ignoring
/// case. An omitted device denotes the primary source.
pub(crate) fn display_source(name: Option<&str>) -> Option<u32> {
    u32::try_from(source_index(&display::monitors(), name)?).ok()
}

fn source_index(monitors: &[Monitor], name: Option<&str>) -> Option<usize> {
    match name {
        Some(name) => (0..monitors.len())
            .find(|i| name.eq_ignore_ascii_case(&format!(r"\\.\DISPLAY{}", i + 1))),
        None => monitors.iter().position(|m| m.primary).or_else(|| (!monitors.is_empty()).then_some(0)),
    }
}

unsafe fn display_name(device: *const u8, wide: bool) -> Result<Option<String>, ()> {
    if device.is_null() {
        return Ok(None);
    }
    let text = guest::text(device, !wide, 260).ok_or_else(|| set_error(e::NOACCESS))?;
    Ok((!text.is_empty()).then_some(text))
}

pub(crate) fn window_display_source(hwnd: usize) -> Option<u32> {
    if hwnd == window::DESKTOP_HWND {
        return display_source(None);
    }
    if hwnd == 0 || !window::exists(hwnd) {
        return None;
    }
    let monitor = window_monitor(hwnd, MONITOR_DEFAULTTONEAREST)?;
    let index = display::monitors().iter().position(|m| m.id == monitor.id)?;
    u32::try_from(index).ok()
}

fn resolve_display_device(device: Option<&str>) -> Option<(usize, Monitor)> {
    let ms = guest_monitors(false);
    let index = source_index(&ms, device)?;
    Some((index, ms.get(index)?.clone()))
}

fn devmode_hz(num: u32, den: u32) -> u32 {
    if den == 1001 {
        (num / den).max(1)
    } else {
        ((num as f64 / den.max(1) as f64).round().max(1.0)) as u32
    }
}

unsafe fn enum_display_settings_impl(device: Option<&str>, mode: u32, dm: *mut u8, wide: bool) -> BOOL {
    if dm.is_null() {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    let monitors = match mode {
        ENUM_CURRENT_SETTINGS => guest_monitors(false),
        ENUM_REGISTRY_SETTINGS => guest_monitors(true),
        _ => display::monitors(), // Keep the full set of available modes.
    };
    let Some(idx) = source_index(&monitors, device) else { return FALSE };
    let Some(m) = monitors.get(idx) else { return FALSE };
    // Windows applications can pass the older DEVMODE layout ending
    // immediately after dmDisplayFrequency. Never clear later fields beyond
    // the declared dmSize. A zero size retains the full-layout convention.
    let (offset, minimum, full) = if wide { (68, 188, 220) } else { (36, 124, 156) };
    if !guest::valid(dm as usize, offset + 2, false) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    let declared = dm.add(offset).cast::<u16>().read_unaligned() as usize;
    let size = if declared == 0 { full } else { declared.min(full) };
    if size < minimum {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if !guest::valid(dm as usize, size, true) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    let is_current = mode == ENUM_CURRENT_SETTINGS || mode == ENUM_REGISTRY_SETTINGS;
    let (w, h, hz) = if is_current {
        let (rnum, rden) = m.refresh_rational();
        (m.rect.width().max(1) as u32, m.rect.height().max(1) as u32, devmode_hz(rnum, rden))
    } else {
        let modes = m.effective_modes(crate::macos::single_surface_mode());
        let Some(entry) = modes.get(mode as usize) else {
            return FALSE;
        };
        (entry.width, entry.height, devmode_hz(entry.refresh_num, entry.refresh_den))
    };

    let dev_name = format!("\\\\.\\DISPLAY{}", idx + 1);
    let mut fields = DM_BITSPERPEL
        | DM_PELSWIDTH
        | DM_PELSHEIGHT
        | DM_DISPLAYFLAGS
        | DM_DISPLAYFREQUENCY
        | DM_DISPLAYORIENTATION
        | DM_DISPLAYFIXEDOUTPUT;
    if is_current {
        fields |= DM_POSITION;
    }

    if wide {
        // DEVMODEW (220 bytes)
        std::ptr::write_bytes(dm, 0, size);
        crate::strings::write_wide_trunc(&dev_name, dm as *mut u16, 32);
        std::ptr::write_unaligned(dm.add(64) as *mut u16, 0x0401); // dmSpecVersion
        std::ptr::write_unaligned(dm.add(66) as *mut u16, 0x0401); // dmDriverVersion
        std::ptr::write_unaligned(dm.add(68) as *mut u16, size as u16); // dmSize
        std::ptr::write_unaligned(dm.add(72) as *mut u32, fields);
        if is_current {
            std::ptr::write_unaligned(dm.add(76) as *mut i32, m.rect.left);
            std::ptr::write_unaligned(dm.add(80) as *mut i32, m.rect.top);
        }
        std::ptr::write_unaligned(dm.add(168) as *mut u32, 32); // dmBitsPerPel
        std::ptr::write_unaligned(dm.add(172) as *mut u32, w); // dmPelsWidth
        std::ptr::write_unaligned(dm.add(176) as *mut u32, h); // dmPelsHeight
        std::ptr::write_unaligned(dm.add(184) as *mut u32, hz); // dmDisplayFrequency
    } else {
        // DEVMODEA (156 bytes)
        std::ptr::write_bytes(dm, 0, size);
        crate::strings::write_ansi_trunc(&dev_name, dm, 32);
        std::ptr::write_unaligned(dm.add(32) as *mut u16, 0x0401); // dmSpecVersion
        std::ptr::write_unaligned(dm.add(34) as *mut u16, 0x0401); // dmDriverVersion
        std::ptr::write_unaligned(dm.add(36) as *mut u16, size as u16); // dmSize
        std::ptr::write_unaligned(dm.add(40) as *mut u32, fields);
        if is_current {
            std::ptr::write_unaligned(dm.add(44) as *mut i32, m.rect.left);
            std::ptr::write_unaligned(dm.add(48) as *mut i32, m.rect.top);
        }
        std::ptr::write_unaligned(dm.add(104) as *mut u32, 32); // dmBitsPerPel
        std::ptr::write_unaligned(dm.add(108) as *mut u32, w); // dmPelsWidth
        std::ptr::write_unaligned(dm.add(112) as *mut u32, h); // dmPelsHeight
        std::ptr::write_unaligned(dm.add(120) as *mut u32, hz); // dmDisplayFrequency
    }
    TRUE
}

/// `EnumDisplaySettingsW` (DEVMODEW, 220 bytes): current mode and full real mode list.
pub unsafe extern "win64" fn EnumDisplaySettingsW(device: LPCWSTR, mode: u32, dm: *mut u8) -> BOOL {
    let Ok(dev) = display_name(device.cast(), true) else { return FALSE };
    enum_display_settings_impl(dev.as_deref(), mode, dm, true)
}

pub unsafe extern "win64" fn EnumDisplaySettingsExW(device: LPCWSTR, mode: u32, dm: *mut u8, _flags: u32) -> BOOL {
    EnumDisplaySettingsW(device, mode, dm)
}

pub unsafe extern "win64" fn EnumDisplaySettingsA(device: LPCSTR, mode: u32, dm: *mut u8) -> BOOL {
    let Ok(dev) = display_name(device, false) else { return FALSE };
    enum_display_settings_impl(dev.as_deref(), mode, dm, false)
}

pub unsafe extern "win64" fn EnumDisplaySettingsExA(device: LPCSTR, mode: u32, dm: *mut u8, _flags: u32) -> BOOL {
    EnumDisplaySettingsA(device, mode, dm)
}

/// Existing virtual CCD monitor interface, shared with the target-name
/// packet. This guest identity is independent of physical hardware.
pub(crate) fn monitor_interface_name(id: usize) -> String {
    format!("\\\\?\\DISPLAY#APP0001#4&1a2b3c&0&UID{}#{{e6f07b5f-ee97-4a90-b076-33f57bf4eaa7}}", id + 1)
}

pub(crate) fn virtual_resolution_disabled(id: usize) -> bool {
    config::target_disable_virtual_resolution(id)
}

fn display_device_info(device: Option<&str>, dev_num: u32, interface: bool) -> Option<(String, String, u32, String, String)> {
    const DISPLAY_DEVICE_ATTACHED_TO_DESKTOP: u32 = 0x1;
    const DISPLAY_DEVICE_PRIMARY_DEVICE: u32 = 0x4;
    const DISPLAY_DEVICE_ACTIVE: u32 = 0x1;
    let ms = guest_monitors(false);
    if let Some(dev) = device {
        let idx = source_index(&ms, Some(dev))?;
        if dev_num != 0 {
            return None;
        }
        let id = if interface {
            monitor_interface_name(idx)
        } else {
            format!("MONITOR\\APPL0001\\{{4d36e96e-e325-11ce-bfc1-08002be10318}}\\{:04}", idx)
        };
        return Some((
            format!(r"\\.\DISPLAY{}\Monitor0", idx + 1),
            "Generic PnP Monitor".to_string(),
            DISPLAY_DEVICE_ACTIVE | 0x2,
            id,
            format!("\\Registry\\Machine\\System\\CurrentControlSet\\Control\\Class\\{{4d36e96e-e325-11ce-bfc1-08002be10318}}\\{:04}", idx),
        ));
    }
    let m = ms.get(dev_num as usize)?;
    let mut flags = DISPLAY_DEVICE_ATTACHED_TO_DESKTOP;
    if m.primary {
        flags |= DISPLAY_DEVICE_PRIMARY_DEVICE;
    }
    let gpu = crate::misc::setupapi::primary_display_adapter();
    Some((
        format!("\\\\.\\DISPLAY{}", dev_num + 1),
        gpu.name,
        flags,
        if interface { String::new() } else { gpu.pci_id },
        format!("\\Registry\\Machine\\System\\CurrentControlSet\\Control\\Video\\{{00000000-0000-0000-0000-000000000001}}\\{:04}", dev_num),
    ))
}

/// DISPLAY_DEVICE can be an older prefix. Publish complete fields only,
/// retaining cb and any partially covered field or trailing bytes. The EDD
/// interface selector names a monitor, and is empty for an adapter query.
unsafe fn enum_display_devices(device: *const u8, index: u32, dd: *mut u8, flags: u32, wide: bool) -> BOOL {
    if !guest::valid(dd as usize, 4, false) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    let cb = dd.cast::<u32>().read_unaligned() as usize;
    let width = if wide { 2 } else { 1 };
    let description = 4 + 32 * width;
    let state = description + 128 * width;
    let device_id = state + 4;
    let device_key = device_id + 128 * width;
    let full = device_key + 128 * width;
    if cb < 4 {
        set_error(e::INVALID_PARAMETER);
        return FALSE;
    }
    if !guest::valid(dd as usize, cb.min(full), true) {
        set_error(e::NOACCESS);
        return FALSE;
    }
    let Ok(device) = display_name(device, wide) else { return FALSE };
    let Some((name, desc, status, id, key)) = display_device_info(device.as_deref(), index, flags & 1 != 0) else {
        return FALSE;
    };
    for (offset, units, text) in [(4, 32, name), (description, 128, desc), (device_id, 128, id), (device_key, 128, key)] {
        if cb >= offset + units * width {
            let dst = dd.add(offset);
            std::ptr::write_bytes(dst, 0, units * width);
            if wide {
                crate::strings::write_wide_trunc(&text, dst.cast::<u16>(), units);
            } else {
                let mut n = text.len().min(units - 1);
                while !text.is_char_boundary(n) { n -= 1; }
                std::ptr::copy_nonoverlapping(text.as_ptr(), dst, n);
            }
        }
    }
    if cb >= device_id {
        dd.add(state).cast::<u32>().write_unaligned(status);
    }
    TRUE
}

pub unsafe extern "win64" fn EnumDisplayDevicesW(device: LPCWSTR, dev_num: u32, dd: *mut u8, flags: u32) -> BOOL {
    enum_display_devices(device.cast(), dev_num, dd, flags, true)
}

pub unsafe extern "win64" fn EnumDisplayDevicesA(device: LPCSTR, dev_num: u32, dd: *mut u8, flags: u32) -> BOOL {
    enum_display_devices(device, dev_num, dd, flags, false)
}

unsafe fn change_display_settings_impl(
    device: Option<&str>,
    dm: *const u8,
    hwnd: HWND,
    flags: u32,
    wide: bool,
) -> i32 {
    // Microsoft Learn: `hwnd` is reserved and must be NULL.
    if !hwnd.is_null() {
        return DISP_CHANGE_BADPARAM;
    }
    let Some((_, m)) = resolve_display_device(device) else {
        return DISP_CHANGE_BADPARAM;
    };
    let native_w = m.rect.width().max(1) as u32;
    let native_h = m.rect.height().max(1) as u32;

    if dm.is_null() {
        // Restore default desktop settings (macOS physical display mode is never altered).
        if flags & (CDS_TEST | CDS_NORESET) == 0 {
            window::broadcast_display_change(32, native_w as i32, native_h as i32);
        }
        return DISP_CHANGE_SUCCESSFUL;
    }

    let (off_size, off_fields, off_bpp, off_w, off_h, off_hz) = if wide {
        (68usize, 72usize, 168usize, 172usize, 176usize, 184usize)
    } else {
        (36usize, 40usize, 104usize, 108usize, 112usize, 120usize)
    };
    if !guest::valid(dm as usize, off_size + 2, false) {
        return DISP_CHANGE_BADPARAM;
    }
    let dm_size = std::ptr::read_unaligned(dm.add(off_size) as *const u16) as usize;
    if dm_size < off_fields + 4 {
        return DISP_CHANGE_BADMODE;
    }
    if !guest::valid(dm as usize, dm_size.min(off_hz + 4), false) {
        return DISP_CHANGE_BADPARAM;
    }
    let fields = std::ptr::read_unaligned(dm.add(off_fields) as *const u32);
    if [(DM_BITSPERPEL, off_bpp), (DM_PELSWIDTH, off_w), (DM_PELSHEIGHT, off_h), (DM_DISPLAYFREQUENCY, off_hz)]
        .iter().any(|&(field, offset)| fields & field != 0 && dm_size < offset + 4)
    {
        return DISP_CHANGE_BADMODE;
    }

    let bpp = if fields & DM_BITSPERPEL != 0 && dm_size >= off_bpp + 4 {
        std::ptr::read_unaligned(dm.add(off_bpp) as *const u32)
    } else {
        32
    };
    if bpp != 0 && bpp != 32 && bpp != 16 {
        return DISP_CHANGE_BADMODE;
    }

    let req_w = if fields & DM_PELSWIDTH != 0 && dm_size >= off_w + 4 {
        let v = std::ptr::read_unaligned(dm.add(off_w) as *const u32);
        if v == 0 {
            return DISP_CHANGE_BADMODE;
        }
        Some(v)
    } else {
        None
    };
    let req_h = if fields & DM_PELSHEIGHT != 0 && dm_size >= off_h + 4 {
        let v = std::ptr::read_unaligned(dm.add(off_h) as *const u32);
        if v == 0 {
            return DISP_CHANGE_BADMODE;
        }
        Some(v)
    } else {
        None
    };
    let req_hz = if fields & DM_DISPLAYFREQUENCY != 0 && dm_size >= off_hz + 4 {
        let v = std::ptr::read_unaligned(dm.add(off_hz) as *const u32);
        if v <= 1 { None } else { Some(v) }
    } else {
        None
    };

    let target_w = req_w.unwrap_or(native_w);
    let target_h = req_h.unwrap_or(native_h);
    let modes = m.effective_modes(crate::macos::single_surface_mode());
    let supported = modes.iter().any(|entry| {
        if entry.width != target_w || entry.height != target_h {
            return false;
        }
        match req_hz {
            Some(hz) => {
                let dm_hz = devmode_hz(entry.refresh_num, entry.refresh_den);
                let rounded = entry.refresh_hz_rounded();
                dm_hz.abs_diff(hz) <= 1 || rounded.abs_diff(hz) <= 1
            }
            None => true,
        }
    });
    if !supported {
        return DISP_CHANGE_BADMODE;
    }

    // Never change the physical macOS display mode; report success and deliver
    // `WM_DISPLAYCHANGE` for non-test changes so apps update their layout cleanly.
    if flags & (CDS_TEST | CDS_NORESET) == 0 {
        window::broadcast_display_change(if bpp == 0 { 32 } else { bpp }, target_w as i32, target_h as i32);
    }
    DISP_CHANGE_SUCCESSFUL
}

pub unsafe extern "win64" fn ChangeDisplaySettingsW(dm: *const u8, flags: u32) -> i32 {
    change_display_settings_impl(None, dm, std::ptr::null_mut(), flags, true)
}

pub unsafe extern "win64" fn ChangeDisplaySettingsExW(
    device: LPCWSTR,
    dm: *const u8,
    hwnd: HWND,
    flags: u32,
    _lparam: *mut std::ffi::c_void,
) -> i32 {
    let Ok(dev) = display_name(device.cast(), true) else { return DISP_CHANGE_BADPARAM };
    change_display_settings_impl(dev.as_deref(), dm, hwnd, flags, true)
}

pub unsafe extern "win64" fn ChangeDisplaySettingsA(dm: *const u8, flags: u32) -> i32 {
    change_display_settings_impl(None, dm, std::ptr::null_mut(), flags, false)
}

pub unsafe extern "win64" fn ChangeDisplaySettingsExA(
    device: LPCSTR,
    dm: *const u8,
    hwnd: HWND,
    flags: u32,
    _lparam: *mut std::ffi::c_void,
) -> i32 {
    let Ok(dev) = display_name(device, false) else { return DISP_CHANGE_BADPARAM };
    change_display_settings_impl(dev.as_deref(), dm, hwnd, flags, false)
}

// ---------------------------------------------------------------------------
// Display configuration (CCD) API
// ---------------------------------------------------------------------------

/// Use the same guest-visible identity as DXGI and D3DKMT. In a session
/// without a DXGI adapter retain the preexisting virtual desktop identity
/// for USER32 alone. Do not promote the fallback to a KMT adapter.
pub(crate) fn ccd_adapter_luid() -> u64 {
    match crate::dxgi::adapter::adapter_luid() {
        0 => 0x0000_063a,
        luid => luid,
    }
}

const DISPLAYCONFIG_PATH_INFO_SIZE: usize = 72;
const DISPLAYCONFIG_MODE_INFO_SIZE: usize = 64;

const DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE: u32 = 1;
const DISPLAYCONFIG_MODE_INFO_TYPE_TARGET: u32 = 2;
const DISPLAYCONFIG_MODE_INFO_TYPE_DESKTOP_IMAGE: u32 = 3;

// Query flags, virtual-mode layout and capacity checks adapted from Wine
// 12.0-rc2 include/wingdi.h and dlls/win32u/sysparams.c. Copyright 1994
// Alexandre Julliard, 2019 Zhiyi Zhang and 2021 Jacek Caban for CodeWeavers.
// Wine-derived portions are LGPL-2.1-or-later, see LICENSE-LGPL-2.1.
const QDC_ALL_PATHS: u32 = 1;
const QDC_ONLY_ACTIVE_PATHS: u32 = 2;
const QDC_DATABASE_CURRENT: u32 = 4;
const QDC_VIRTUAL_MODE_AWARE: u32 = 0x10;
const DISPLAYCONFIG_PATH_ACTIVE: u32 = 1;
const DISPLAYCONFIG_PATH_SUPPORT_VIRTUAL_MODE: u32 = 8;
const DISPLAYCONFIG_PATH_CLONE_GROUP_INVALID: u32 = 0xffff;
const DISPLAYCONFIG_TARGET_FORCED_AVAILABILITY_BOOT: u32 = 4;

fn ccd_counts(flags: u32, monitors: usize) -> Option<(u32, u32)> {
    // The backend lists the currently attached, active paths. Each has a
    // source and a target, plus a desktop image for virtual-mode callers.
    if !matches!(flags & !QDC_VIRTUAL_MODE_AWARE,
        QDC_ALL_PATHS | QDC_ONLY_ACTIVE_PATHS | QDC_DATABASE_CURRENT)
    {
        return None;
    }
    let n = u32::try_from(monitors).ok()?;
    let virtual_mode = flags & QDC_VIRTUAL_MODE_AWARE != 0;
    let modes = n.checked_mul(if virtual_mode { 3 } else { 2 })?;
    // A virtual-mode index is a WORD with 0xffff reserved for INVALID.
    if virtual_mode && modes > u16::MAX as u32 {
        return None;
    }
    Some((n, modes))
}

unsafe fn ccd_writable<T>(ptr: *mut T, count: usize) -> bool {
    !ptr.is_null() && count.checked_mul(std::mem::size_of::<T>()).is_some_and(|bytes| {
        crate::kernel32::memory::inaccessible(ptr as usize, bytes, true).is_none()
            && crate::heap::size(ptr.cast()).is_none_or(|n| n >= bytes)
    })
}

const DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME: u32 = 1;
const DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME: u32 = 2;
const DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_PREFERRED_MODE: u32 = 3;
const DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME: u32 = 4;
const DISPLAYCONFIG_DEVICE_INFO_SET_TARGET_PERSISTENCE: u32 = 5;
const DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_BASE_TYPE: u32 = 6;
const DISPLAYCONFIG_DEVICE_INFO_GET_SUPPORT_VIRTUAL_RESOLUTION: u32 = 7;
const DISPLAYCONFIG_DEVICE_INFO_SET_SUPPORT_VIRTUAL_RESOLUTION: u32 = 8;
const DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO: u32 = 9;
const DISPLAYCONFIG_DEVICE_INFO_SET_ADVANCED_COLOR_STATE: u32 = 10;
const DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL: u32 = 11;
const DISPLAYCONFIG_DEVICE_INFO_GET_MONITOR_SPECIALIZATION: u32 = 12;
const DISPLAYCONFIG_DEVICE_INFO_SET_MONITOR_SPECIALIZATION: u32 = 13;
const DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO_2: u32 = 15;
const DISPLAYCONFIG_DEVICE_INFO_SET_HDR_STATE: u32 = 16;
const DISPLAYCONFIG_DEVICE_INFO_SET_WCG_STATE: u32 = 18;
const DISPLAYCONFIG_DEVICE_INFO_GET_DPI_SCALE: u32 = (-3i32) as u32;
const DISPLAYCONFIG_DEVICE_INFO_SET_DPI_SCALE: u32 = (-4i32) as u32;
const DISPLAYCONFIG_SET_MONITOR_SPECIALIZATION_SIZE: usize = 312;

unsafe fn write_wide_fixed(dst: *mut u16, cap: usize, s: &str) {
    if cap == 0 {
        return;
    }
    let w = crate::strings::to_wide_z(s);
    let n = w.len().min(cap);
    std::ptr::write_bytes(dst.cast::<u8>(), 0, cap * 2);
    std::ptr::copy_nonoverlapping(w.as_ptr().cast::<u8>(), dst.cast::<u8>(), n * 2);
    dst.add(cap - 1).write_unaligned(0);
}

pub unsafe extern "win64" fn GetDisplayConfigBufferSizes(flags: u32, paths: *mut u32, modes: *mut u32) -> i32 {
    if !ccd_writable(paths, 1) || !ccd_writable(modes, 1) {
        return e::INVALID_PARAMETER as i32;
    }
    paths.write_unaligned(0);
    let Some((n, mode_count)) = ccd_counts(flags, display::monitors().len()) else {
        return e::INVALID_PARAMETER as i32;
    };
    paths.write_unaligned(n);
    modes.write_unaligned(mode_count);
    0 // ERROR_SUCCESS
}

pub unsafe extern "win64" fn QueryDisplayConfig(
    flags: u32,
    np: *mut u32,
    p: *mut u8,
    nm: *mut u32,
    m: *mut u8,
    topo: *mut u32,
) -> i32 {
    let database = flags & QDC_DATABASE_CURRENT != 0;
    let virtual_mode = flags & QDC_VIRTUAL_MODE_AWARE != 0;
    if !ccd_writable(np, 1) || !ccd_writable(nm, 1) || p.is_null() || m.is_null()
        || (database == topo.is_null()) || (database && !ccd_writable(topo, 1))
    {
        return e::INVALID_PARAMETER as i32;
    }
    let cap_p = np.read_unaligned();
    let cap_m = nm.read_unaligned();
    if cap_p == 0 || cap_m == 0 {
        return e::INVALID_PARAMETER as i32;
    }
    let monitors = guest_monitors(database);
    let Some((n, mode_count)) = ccd_counts(flags, monitors.len()) else {
        return e::INVALID_PARAMETER as i32;
    };
    // On a short array the caller must repeat GetDisplayConfigBufferSizes.
    // Do not turn the input capacities into lengths of partially written data.
    if cap_p < n || cap_m < mode_count {
        return e::INSUFFICIENT_BUFFER as i32;
    }
    let path_bytes = n as usize * DISPLAYCONFIG_PATH_INFO_SIZE;
    let mode_bytes = mode_count as usize * DISPLAYCONFIG_MODE_INFO_SIZE;
    if !ccd_writable(p, path_bytes) || !ccd_writable(m, mode_bytes) {
        return e::INVALID_PARAMETER as i32;
    }
    // The display cache has already been copied and unlocked. Do not hold
    // a USER32 lock across lazy initialization of the DXGI adapter.
    let luid = ccd_adapter_luid();
    std::ptr::write_bytes(p, 0, path_bytes);
    std::ptr::write_bytes(m, 0, mode_bytes);

    for (i, mon) in monitors.iter().enumerate() {
        let idx = i as u32;
        let (rnum, rden) = mon.refresh_rational();
        let hz = mon.refresh_hz.max(1);
        let w = mon.rect.width().max(1) as u32;
        let h = mon.rect.height().max(1) as u32;
        let src_mode_idx = idx * if virtual_mode { 3 } else { 2 };
        let tgt_mode_idx = src_mode_idx + 1;
        let desktop_mode_idx = tgt_mode_idx + 1;
        let (source_index, target_index, path_flags) = if virtual_mode {
            (
                (src_mode_idx << 16) | DISPLAYCONFIG_PATH_CLONE_GROUP_INVALID,
                (tgt_mode_idx << 16) | desktop_mode_idx,
                DISPLAYCONFIG_PATH_ACTIVE | DISPLAYCONFIG_PATH_SUPPORT_VIRTUAL_MODE,
            )
        } else {
            (src_mode_idx, tgt_mode_idx, DISPLAYCONFIG_PATH_ACTIVE)
        };

        // DISPLAYCONFIG_PATH_INFO (72 bytes)
        let pi = p.add(i * DISPLAYCONFIG_PATH_INFO_SIZE);
        // sourceInfo @0..20
        pi.add(0).cast::<u64>().write_unaligned(luid);
        (pi.add(8) as *mut u32).write_unaligned(idx);
        (pi.add(12) as *mut u32).write_unaligned(source_index);
        (pi.add(16) as *mut u32).write_unaligned(1); // DISPLAYCONFIG_SOURCE_IN_USE
        // targetInfo @20..68
        pi.add(20).cast::<u64>().write_unaligned(luid);
        (pi.add(28) as *mut u32).write_unaligned(idx);
        (pi.add(32) as *mut u32).write_unaligned(target_index);
        (pi.add(36) as *mut u32).write_unaligned(10); // DISPLAYCONFIG_OUTPUT_TECHNOLOGY_DISPLAYPORT_EXTERNAL
        (pi.add(40) as *mut u32).write_unaligned(1); // DISPLAYCONFIG_ROTATION_IDENTITY
        (pi.add(44) as *mut u32).write_unaligned(1); // DISPLAYCONFIG_SCALING_IDENTITY
        (pi.add(48) as *mut u32).write_unaligned(rnum); // refreshRate.Numerator
        (pi.add(52) as *mut u32).write_unaligned(rden); // refreshRate.Denominator
        (pi.add(56) as *mut u32).write_unaligned(1); // DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE
        (pi.add(60) as *mut u32).write_unaligned(1); // targetAvailable = TRUE
        let mut target_status = 1u32; // DISPLAYCONFIG_TARGET_IN_USE
        if config::target_boot_persistence(i) {
            target_status |= DISPLAYCONFIG_TARGET_FORCED_AVAILABILITY_BOOT;
        }
        (pi.add(64) as *mut u32).write_unaligned(target_status);
        // flags @68
        (pi.add(68) as *mut u32).write_unaligned(path_flags);

        // DISPLAYCONFIG_MODE_INFO[src_mode_idx] (SOURCE, 64 bytes)
        let sm = m.add((src_mode_idx as usize) * DISPLAYCONFIG_MODE_INFO_SIZE);
        (sm.add(0) as *mut u32).write_unaligned(DISPLAYCONFIG_MODE_INFO_TYPE_SOURCE);
        (sm.add(4) as *mut u32).write_unaligned(idx);
        sm.add(8).cast::<u64>().write_unaligned(luid);
        (sm.add(16) as *mut u32).write_unaligned(w);
        (sm.add(20) as *mut u32).write_unaligned(h);
        (sm.add(24) as *mut u32).write_unaligned(4); // DISPLAYCONFIG_PIXELFORMAT_32BPP
        (sm.add(28) as *mut i32).write_unaligned(mon.rect.left);
        (sm.add(32) as *mut i32).write_unaligned(mon.rect.top);

        // DISPLAYCONFIG_MODE_INFO[tgt_mode_idx] (TARGET, 64 bytes)
        let tm = m.add((tgt_mode_idx as usize) * DISPLAYCONFIG_MODE_INFO_SIZE);
        (tm.add(0) as *mut u32).write_unaligned(DISPLAYCONFIG_MODE_INFO_TYPE_TARGET);
        (tm.add(4) as *mut u32).write_unaligned(idx);
        tm.add(8).cast::<u64>().write_unaligned(luid);
        (tm.add(16) as *mut u64).write_unaligned((w as u64) * (h as u64) * (hz as u64)); // pixelRate
        (tm.add(24) as *mut u32).write_unaligned(h.saturating_mul(hz)); // hSyncFreq.Numerator
        (tm.add(28) as *mut u32).write_unaligned(1);
        (tm.add(32) as *mut u32).write_unaligned(rnum); // vSyncFreq.Numerator
        (tm.add(36) as *mut u32).write_unaligned(rden); // vSyncFreq.Denominator
        (tm.add(40) as *mut u32).write_unaligned(w); // activeSize.cx
        (tm.add(44) as *mut u32).write_unaligned(h); // activeSize.cy
        if !database {
            (tm.add(48) as *mut u32).write_unaligned(w); // totalSize.cx
            (tm.add(52) as *mut u32).write_unaligned(h); // totalSize.cy
        }
        (tm.add(56) as *mut u32).write_unaligned(255); // D3DKMDT_VSS_OTHER
        (tm.add(60) as *mut u32).write_unaligned(1); // DISPLAYCONFIG_SCANLINE_ORDERING_PROGRESSIVE

        if virtual_mode {
            let dm = m.add(desktop_mode_idx as usize * DISPLAYCONFIG_MODE_INFO_SIZE);
            dm.cast::<u32>().write_unaligned(DISPLAYCONFIG_MODE_INFO_TYPE_DESKTOP_IMAGE);
            dm.add(4).cast::<u32>().write_unaligned(idx);
            dm.add(8).cast::<u64>().write_unaligned(luid);
            dm.add(16).cast::<u32>().write_unaligned(w); // PathSourceSize.x
            dm.add(20).cast::<u32>().write_unaligned(h); // PathSourceSize.y
            let region = RECT::new(0, 0, w as i32, h as i32);
            dm.add(24).cast::<RECT>().write_unaligned(region); // DesktopImageRegion
            dm.add(40).cast::<RECT>().write_unaligned(region); // DesktopImageClip
        }
    }

    std::ptr::write_unaligned(np, n);
    std::ptr::write_unaligned(nm, mode_count);
    if !topo.is_null() {
        std::ptr::write_unaligned(topo, if n > 1 { 4 } else { 1 }); // EXTEND vs INTERNAL
    }
    0 // ERROR_SUCCESS
}

pub unsafe extern "win64" fn DisplayConfigGetDeviceInfo(pkt: *mut u8) -> i32 {
    display_config_device_info(pkt, false)
}

/// The syscall returns NTSTATUS, whereas the USER32 interface returns a
/// Win32 error. It requires the actual LUID reported by QueryDisplayConfig.
pub(crate) unsafe fn nt_display_config_get_device_info(pkt: *mut u8) -> NTSTATUS {
    match display_config_device_info(pkt, true) as u32 {
        0 => 0,
        err::ERROR_INVALID_PARAMETER | err::ERROR_INSUFFICIENT_BUFFER => 0xc000_000du32 as i32,
        err::ERROR_NOACCESS => 0xc000_0005u32 as i32,
        _ => 0xc000_0001u32 as i32, // STATUS_UNSUCCESSFUL
    }
}

unsafe fn display_config_device_info(pkt: *mut u8, strict: bool) -> i32 {
    let header_error = if strict { err::ERROR_GEN_FAILURE } else { err::ERROR_INVALID_PARAMETER };
    if pkt.is_null() || !super::guest::valid(pkt as usize, 8, false) {
        return header_error as i32;
    }
    let ty = pkt.cast::<u32>().read_unaligned();
    let sz = pkt.add(4).cast::<u32>().read_unaligned() as usize;
    if sz < 20 {
        return header_error as i32;
    }
    let required = match ty {
        DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME => 84,
        DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME => 420,
        DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_PREFERRED_MODE => 80,
        DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME => 276,
        DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_BASE_TYPE
        | DISPLAYCONFIG_DEVICE_INFO_GET_SUPPORT_VIRTUAL_RESOLUTION
        | DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL
        | DISPLAYCONFIG_DEVICE_INFO_GET_MONITOR_SPECIALIZATION => 24,
        DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO
        | DISPLAYCONFIG_DEVICE_INFO_GET_DPI_SCALE => 32,
        DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO_2 => 36,
        _ => return e::INVALID_PARAMETER as i32,
    };
    if sz < required {
        return e::INSUFFICIENT_BUFFER as i32;
    }
    if !super::guest::valid(pkt as usize, 20, false) || !ccd_writable(pkt, required) {
        return err::ERROR_NOACCESS as i32;
    }
    let luid = pkt.add(8).cast::<u64>().read_unaligned();
    if (strict || luid != 0) && luid != ccd_adapter_luid() {
        return err::ERROR_GEN_FAILURE as i32;
    }
    let id = pkt.add(16).cast::<u32>().read_unaligned() as usize;
    let monitors = display::monitors();
    let mon = monitors.get(id);
    if mon.is_none() && ty != DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME {
        return err::ERROR_GEN_FAILURE as i32;
    }
    match ty {
        DISPLAYCONFIG_DEVICE_INFO_GET_SOURCE_NAME => {
            let dev = format!("\\\\.\\DISPLAY{}", id + 1);
            write_wide_fixed(pkt.add(20) as *mut u16, 32, &dev);
            0
        }
        DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME => {
            let friendly = mon.map(|m| m.name.as_str()).filter(|s| !s.is_empty()).unwrap_or("Apple Display");
            // The display cache supplies a name but no EDID provenance.
            (pkt.add(20) as *mut u32).write_unaligned(0);
            (pkt.add(24) as *mut u32).write_unaligned(10); // DISPLAYPORT_EXTERNAL
            (pkt.add(28) as *mut u32).write_unaligned(0); // unknown EDID manufacturer and product
            (pkt.add(32) as *mut u32).write_unaligned(id as u32);
            write_wide_fixed(pkt.add(36) as *mut u16, 64, friendly);
            let dev_path = monitor_interface_name(id);
            write_wide_fixed(pkt.add(164) as *mut u16, 128, &dev_path);
            0
        }
        DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_PREFERRED_MODE => {
            // DISPLAYCONFIG_TARGET_PREFERRED_MODE (80 bytes):
            // header @0..20, width @20, height @24, 4B alignment pad @28..32,
            // DISPLAYCONFIG_TARGET_MODE targetMode @32..80 (8-byte aligned for u64 pixelRate).
            let Some(m) = mon else { return err::ERROR_GEN_FAILURE as i32 };
            let (rnum, rden) = m.refresh_rational();
            let (w, h) = (m.rect.width().max(1) as u32, m.rect.height().max(1) as u32);
            let hz = m.refresh_hz.max(1);
            (pkt.add(20) as *mut u32).write_unaligned(w);
            (pkt.add(24) as *mut u32).write_unaligned(h);
            (pkt.add(28) as *mut u32).write_unaligned(0);
            // targetMode.targetVideoSignalInfo @32 (48 bytes)
            (pkt.add(32) as *mut u64).write_unaligned((w as u64) * (h as u64) * (hz as u64));
            (pkt.add(40) as *mut u32).write_unaligned(h.saturating_mul(hz));
            (pkt.add(44) as *mut u32).write_unaligned(1);
            (pkt.add(48) as *mut u32).write_unaligned(rnum);
            (pkt.add(52) as *mut u32).write_unaligned(rden);
            (pkt.add(56) as *mut u32).write_unaligned(w);
            (pkt.add(60) as *mut u32).write_unaligned(h);
            (pkt.add(64) as *mut u32).write_unaligned(w);
            (pkt.add(68) as *mut u32).write_unaligned(h);
            (pkt.add(72) as *mut u32).write_unaligned(255);
            (pkt.add(76) as *mut u32).write_unaligned(1);
            0
        }
        DISPLAYCONFIG_DEVICE_INFO_GET_ADAPTER_NAME => {
            let adapter = crate::misc::setupapi::primary_display_adapter();
            write_wide_fixed(pkt.add(20) as *mut u16, 128, &adapter.interface_path);
            0
        }
        DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_BASE_TYPE => {
            // DISPLAYCONFIG_TARGET_BASE_TYPE (24 bytes): header @0..20, baseOutputTechnology @20.
            let is_builtin = mon.is_some_and(|m| m.name.contains("Built-in") || m.name.contains("Retina"));
            let tech: u32 = if is_builtin { 0x8000_0000 } else { 10 }; // INTERNAL vs DISPLAYPORT_EXTERNAL
            (pkt.add(20) as *mut u32).write_unaligned(tech);
            0
        }
        DISPLAYCONFIG_DEVICE_INFO_GET_SUPPORT_VIRTUAL_RESOLUTION => {
            // DISPLAYCONFIG_SUPPORT_VIRTUAL_RESOLUTION (24 bytes): header @0..20, disableMonitorVirtualResolution @20.
            let disabled = u32::from(config::target_disable_virtual_resolution(id));
            (pkt.add(20) as *mut u32).write_unaligned(disabled);
            0
        }
        DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO => {
            (pkt.add(20) as *mut u32).write_unaligned(0); // HDR off
            (pkt.add(24) as *mut u32).write_unaligned(0); // DISPLAYCONFIG_COLOR_ENCODING_RGB
            (pkt.add(28) as *mut u32).write_unaligned(8); // 8 bpc
            0
        }
        DISPLAYCONFIG_DEVICE_INFO_GET_SDR_WHITE_LEVEL => {
            (pkt.add(20) as *mut u32).write_unaligned(1000); // 80 nits standard SDR white
            0
        }
        DISPLAYCONFIG_DEVICE_INFO_GET_MONITOR_SPECIALIZATION => {
            // DISPLAYCONFIG_GET_MONITOR_SPECIALIZATION (24 bytes): header @0..20, flags @20.
            (pkt.add(20) as *mut u32).write_unaligned(0);
            0
        }
        DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO_2 => {
            // DISPLAYCONFIG_GET_ADVANCED_COLOR_INFO_2 (36 bytes, Win11 24H2):
            // header @0..20, colorCapabilities @20, colorEncoding @24, bitsPerColorChannel @28, activeColorMode @32.
            (pkt.add(20) as *mut u32).write_unaligned(0); // SDR only
            (pkt.add(24) as *mut u32).write_unaligned(0); // RGB
            (pkt.add(28) as *mut u32).write_unaligned(8); // 8 bpc
            (pkt.add(32) as *mut u32).write_unaligned(0); // DISPLAYCONFIG_ADVANCED_COLOR_MODE_SDR
            0
        }
        DISPLAYCONFIG_DEVICE_INFO_GET_DPI_SCALE => {
            // CCD source DPI scale query (32 bytes: header @0..20, minScaleRel @20, curScaleRel @24, maxScaleRel @28).
            let Some((min_rel, cur_rel, max_rel)) = config::source_dpi_scale(id) else {
                return err::ERROR_GEN_FAILURE as i32;
            };
            (pkt.add(20) as *mut i32).write_unaligned(min_rel);
            (pkt.add(24) as *mut i32).write_unaligned(cur_rel);
            (pkt.add(28) as *mut i32).write_unaligned(max_rel);
            0
        }
        _ => {
            // Microsoft Learn DisplayConfigGetDeviceInfo: unrecognized request types return ERROR_INVALID_PARAMETER.
            e::INVALID_PARAMETER as i32
        }
    }
}

/// Guest-only CCD device-info setter (`DisplayConfigSetDeviceInfo`).
///
/// Updates guest display session state without modifying host macOS/iOS display
/// hardware:
/// - `SET_TARGET_PERSISTENCE` (5): toggles `DISPLAYCONFIG_TARGET_FORCED_AVAILABILITY_BOOT`
///   observed via `QueryDisplayConfig`.
/// - `SET_SUPPORT_VIRTUAL_RESOLUTION` (8): toggles `disableMonitorVirtualResolution`
///   observed via `DisplayConfigGetDeviceInfo(GET_SUPPORT_VIRTUAL_RESOLUTION)`.
/// - `SET_SOURCE_DPI_SCALE` (-4): sets the per-source relative DPI scale step observed
///   via `GET_SOURCE_DPI_SCALE`, `GetDpiForMonitor`, `GetDpiForWindow`, and GDI DPI
///   scaling syscalls.
/// - Hardware-unsupported SDR/specialization setters (`SET_ADVANCED_COLOR_STATE`,
///   `SET_MONITOR_SPECIALIZATION`, `SET_HDR_STATE`, `SET_WCG_STATE`) validate packet
///   structure, reserved bits, adapter LUID, and target ID, then return
///   `ERROR_NOT_SUPPORTED`.
pub unsafe extern "win64" fn DisplayConfigSetDeviceInfo(pkt: *const u32) -> i32 {
    display_config_set_device_info(pkt.cast::<u8>(), false)
}

/// Syscall entry (`NtUserDisplayConfigSetDeviceInfo`) returning `NTSTATUS` and
/// requiring the exact adapter LUID reported by `QueryDisplayConfig`, symmetric
/// with `nt_display_config_get_device_info`.
pub(crate) unsafe fn nt_display_config_set_device_info(pkt: *const u8) -> NTSTATUS {
    match display_config_set_device_info(pkt, true) as u32 {
        0 => 0,
        err::ERROR_INVALID_PARAMETER | err::ERROR_INSUFFICIENT_BUFFER => 0xc000_000du32 as i32,
        err::ERROR_NOACCESS => 0xc000_0005u32 as i32,
        err::ERROR_ACCESS_DENIED => 0xc000_0022u32 as i32,
        err::ERROR_NOT_SUPPORTED => 0xc000_00bbu32 as i32,
        _ => 0xc000_0001u32 as i32, // STATUS_UNSUCCESSFUL
    }
}

unsafe fn display_config_set_device_info(pkt: *const u8, strict: bool) -> i32 {
    let header_error = if strict {
        err::ERROR_GEN_FAILURE
    } else {
        err::ERROR_INVALID_PARAMETER
    };
    if pkt.is_null() || !guest::valid(pkt as usize, 8, false) {
        return header_error as i32;
    }
    let ty = pkt.cast::<u32>().read_unaligned();
    let sz = pkt.add(4).cast::<u32>().read_unaligned() as usize;
    if sz < 20 {
        return header_error as i32;
    }
    let required = match ty {
        DISPLAYCONFIG_DEVICE_INFO_SET_TARGET_PERSISTENCE
        | DISPLAYCONFIG_DEVICE_INFO_SET_SUPPORT_VIRTUAL_RESOLUTION
        | DISPLAYCONFIG_DEVICE_INFO_SET_ADVANCED_COLOR_STATE
        | DISPLAYCONFIG_DEVICE_INFO_SET_HDR_STATE
        | DISPLAYCONFIG_DEVICE_INFO_SET_WCG_STATE
        | DISPLAYCONFIG_DEVICE_INFO_SET_DPI_SCALE => 24,
        DISPLAYCONFIG_DEVICE_INFO_SET_MONITOR_SPECIALIZATION => {
            DISPLAYCONFIG_SET_MONITOR_SPECIALIZATION_SIZE
        }
        _ => return e::INVALID_PARAMETER as i32,
    };
    if sz < required {
        return e::INVALID_PARAMETER as i32;
    }
    if !guest::valid(pkt as usize, required, false) {
        return err::ERROR_NOACCESS as i32;
    }
    let luid = pkt.add(8).cast::<u64>().read_unaligned();
    if (strict || luid != 0) && luid != ccd_adapter_luid() {
        return err::ERROR_GEN_FAILURE as i32;
    }
    let id = pkt.add(16).cast::<u32>().read_unaligned() as usize;
    let monitors = display::monitors();
    if id >= monitors.len() {
        return err::ERROR_GEN_FAILURE as i32;
    }
    if !misc::station::on_interactive_station() {
        return err::ERROR_ACCESS_DENIED as i32;
    }
    match ty {
        DISPLAYCONFIG_DEVICE_INFO_SET_TARGET_PERSISTENCE => {
            let val = pkt.add(20).cast::<u32>().read_unaligned();
            if val & !1 != 0 {
                return e::INVALID_PARAMETER as i32;
            }
            if config::set_target_boot_persistence(id, val & 1 != 0) {
                0
            } else {
                err::ERROR_GEN_FAILURE as i32
            }
        }
        DISPLAYCONFIG_DEVICE_INFO_SET_SUPPORT_VIRTUAL_RESOLUTION => {
            let val = pkt.add(20).cast::<u32>().read_unaligned();
            if val & !1 != 0 {
                return e::INVALID_PARAMETER as i32;
            }
            if config::set_target_disable_virtual_resolution(id, val & 1 != 0) {
                0
            } else {
                err::ERROR_GEN_FAILURE as i32
            }
        }
        DISPLAYCONFIG_DEVICE_INFO_SET_DPI_SCALE => {
            let rel_step = pkt.add(20).cast::<i32>().read_unaligned();
            match config::set_source_dpi_scale(id, rel_step) {
                Ok(()) => {
                    crate::misc::shcore::scale157::notify_scaling_override_changed();
                    0
                }
                Err(code) => code,
            }
        }
        DISPLAYCONFIG_DEVICE_INFO_SET_ADVANCED_COLOR_STATE
        | DISPLAYCONFIG_DEVICE_INFO_SET_HDR_STATE
        | DISPLAYCONFIG_DEVICE_INFO_SET_WCG_STATE
        | DISPLAYCONFIG_DEVICE_INFO_SET_MONITOR_SPECIALIZATION => {
            let val = pkt.add(20).cast::<u32>().read_unaligned();
            if val & !1 != 0 {
                return e::INVALID_PARAMETER as i32;
            }
            e::NOT_SUPPORTED as i32
        }
        _ => e::INVALID_PARAMETER as i32,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn monitor_handles_and_info() {
        unsafe {
            let h = MonitorFromPoint(0, MONITOR_DEFAULTTOPRIMARY);
            assert_ne!(h, 0);
            let mut buf = [0u8; 104];
            *(buf.as_mut_ptr() as *mut u32) = 104;
            assert_eq!(GetMonitorInfoW(h, buf.as_mut_ptr()), TRUE);
            let r = *(buf.as_ptr().add(4) as *const RECT);
            assert!(r.width() > 0 && r.height() > 0);
            assert_eq!(*(buf.as_ptr().add(36) as *const u32), MONITORINFOF_PRIMARY);
            assert_eq!(crate::strings::from_wide(buf.as_ptr().add(40) as *const u16), "\\\\.\\DISPLAY1");
            // A far-away rect maps to nothing with DEFAULTTONULL.
            let far = RECT::new(-100000, -100000, -99990, -99990);
            assert_eq!(MonitorFromRect(&far, MONITOR_DEFAULTTONULL), 0);
            assert_eq!(MonitorFromRect(&far, 2), h);
            extern "win64" fn cb(_h: usize, _dc: usize, _r: *mut RECT, lp: LPARAM) -> BOOL {
                unsafe { *(lp as *mut u32) += 1 };
                TRUE
            }
            let mut n = 0u32;
            assert_eq!(EnumDisplayMonitors(0, std::ptr::null(), Some(cb), &mut n as *mut u32 as LPARAM), TRUE);
            assert!(n >= 1);
        }
    }

    #[test]
    fn mixed_dpi_monitors_report_distinct_dpi() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let d = display::build_displays(
            &[
                display::ScreenDesc {
                    id: 901,
                    frame_pt: (0.0, 0.0, 1512.0, 982.0),
                    visible_pt: (0.0, 0.0, 1512.0, 950.0),
                    backing_scale: 2.0,
                    refresh_hz: 120,
                    name: "Retina".into(),
                },
                display::ScreenDesc {
                    id: 902,
                    frame_pt: (1512.0, -98.0, 1920.0, 1080.0),
                    visible_pt: (1512.0, -98.0, 1920.0, 1055.0),
                    backing_scale: 1.0,
                    refresh_hz: 60,
                    name: "External".into(),
                },
            ],
            28.0,
            true,
        );
        display::with_test_displays(d, || unsafe {
            let pt_retina: u64 = (100u32 as u64) | ((100u32 as u64) << 32);
            let pt_ext: u64 = (3200u32 as u64) | ((200u32 as u64) << 32);
            let h0 = MonitorFromPoint(pt_retina, MONITOR_DEFAULTTONULL);
            let h1 = MonitorFromPoint(pt_ext, MONITOR_DEFAULTTONULL);
            assert_ne!(h0, 0);
            assert_ne!(h1, 0);
            assert_ne!(h0, h1);

            let (mut dx0, mut dy0) = (0u32, 0u32);
            let (mut dx1, mut dy1) = (0u32, 0u32);
            assert_eq!(super::misc::GetDpiForMonitor(h0, 0, &mut dx0, &mut dy0), S_OK);
            assert_eq!(super::misc::GetDpiForMonitor(h1, 0, &mut dx1, &mut dy1), S_OK);
            assert_eq!((dx0, dy0), (192, 192));
            assert_eq!((dx1, dy1), (96, 96));

            // Invalid HMONITOR returns E_INVALIDARG.
            assert_eq!(super::misc::GetDpiForMonitor(0xDEAD, 0, &mut dx0, &mut dy0), E_INVALIDARG);

            // Adjacent numbers in an allocated handle slot are not HMONITORs.
            for active in [h0, h1] {
                let dpi = dpi_for_monitor(active);
                assert!(dpi.is_some());
                for offset in 1..0x10 {
                    let mut untouched = [0x55u8; 41];
                    let info = untouched.as_mut_ptr().add(1);
                    info.cast::<u32>().write_unaligned(40);
                    let before = untouched;
                    assert_eq!(GetMonitorInfoW(active + offset, info), FALSE);
                    assert_eq!(untouched, before);
                    assert_eq!(dpi_for_monitor(active + offset), None);
                }
                assert_eq!(dpi_for_monitor(active), dpi);
            }

            // GetMonitorInfoW reports each monitor's native rect and primary flag.
            let mut info0 = [0u8; 104];
            (info0.as_mut_ptr() as *mut u32).write_unaligned(104);
            assert_eq!(GetMonitorInfoW(h0, info0.as_mut_ptr()), TRUE);
            assert_eq!((info0.as_ptr().add(4) as *const RECT).read_unaligned(), RECT::new(0, 0, 3024, 1964));
            assert_eq!((info0.as_ptr().add(36) as *const u32).read_unaligned(), MONITORINFOF_PRIMARY);

            let mut info1 = [0u8; 104];
            (info1.as_mut_ptr() as *mut u32).write_unaligned(104);
            assert_eq!(GetMonitorInfoW(h1, info1.as_mut_ptr()), TRUE);
            assert_eq!((info1.as_ptr().add(4) as *const RECT).read_unaligned(), RECT::new(3024, 0, 4944, 1080));
            assert_eq!((info1.as_ptr().add(36) as *const u32).read_unaligned(), 0);

            // MonitorFromRect picks the monitor with larger overlap.
            let r_ext = RECT::new(3100, 100, 4100, 700);
            assert_eq!(MonitorFromRect(&r_ext, MONITOR_DEFAULTTONULL), h1);

            // CCD Display Config reports both monitors cleanly.
            let (mut np, mut nm) = (0u32, 0u32);
            assert_eq!(GetDisplayConfigBufferSizes(2, &mut np, &mut nm), 0);
            assert_eq!((np, nm), (2, 4));
            let mut paths = vec![0u8; (np as usize) * DISPLAYCONFIG_PATH_INFO_SIZE];
            let mut modes = vec![0u8; (nm as usize) * DISPLAYCONFIG_MODE_INFO_SIZE];
            assert_eq!(QueryDisplayConfig(2, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), std::ptr::null_mut()), 0);
            assert_eq!((modes.as_ptr().add(16) as *const u32).read_unaligned(), 3024);
            assert_eq!((modes.as_ptr().add(20) as *const u32).read_unaligned(), 1964);
            let mut tgt = [0u8; 420];
            (tgt.as_mut_ptr() as *mut u32).write_unaligned(DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_NAME);
            (tgt.as_mut_ptr().add(4) as *mut u32).write_unaligned(420);
            (tgt.as_mut_ptr().add(16) as *mut u32).write_unaligned(1);
            assert_eq!(DisplayConfigGetDeviceInfo(tgt.as_mut_ptr()), 0);
            assert_eq!(crate::strings::from_wide(tgt.as_ptr().add(36) as *const u16), "External");
            let mut pref = [0u8; 80];
            (pref.as_mut_ptr() as *mut u32).write_unaligned(DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_PREFERRED_MODE);
            (pref.as_mut_ptr().add(4) as *mut u32).write_unaligned(80);
            (pref.as_mut_ptr().add(16) as *mut u32).write_unaligned(1);
            assert_eq!(DisplayConfigGetDeviceInfo(pref.as_mut_ptr()), 0);
            assert_eq!((pref.as_ptr().add(20) as *const u32).read_unaligned(), 1920);
            assert_eq!((pref.as_ptr().add(24) as *const u32).read_unaligned(), 1080);
            assert_eq!((pref.as_ptr().add(48) as *const u32).read_unaligned(), 60);
            assert_eq!((pref.as_ptr().add(52) as *const u32).read_unaligned(), 1);
            assert_eq!((pref.as_ptr().add(56) as *const u32).read_unaligned(), 1920);
            assert_eq!((pref.as_ptr().add(60) as *const u32).read_unaligned(), 1080);
        });
    }

    #[test]
    fn enum_display_monitors_hdc_clipping() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let d = display::build_displays(
            &[
                display::ScreenDesc {
                    id: 951,
                    frame_pt: (0.0, 0.0, 1000.0, 800.0),
                    visible_pt: (0.0, 0.0, 1000.0, 800.0),
                    backing_scale: 1.0,
                    refresh_hz: 60,
                    name: "Left".into(),
                },
                display::ScreenDesc {
                    id: 952,
                    frame_pt: (1000.0, 0.0, 1000.0, 800.0),
                    visible_pt: (1000.0, 0.0, 1000.0, 800.0),
                    backing_scale: 1.0,
                    refresh_hz: 60,
                    name: "Right".into(),
                },
            ],
            0.0,
            false,
        );

        unsafe extern "win64" fn collect(hmon: usize, hdc: usize, rc: *mut RECT, lp: LPARAM) -> BOOL {
            let out = &mut *(lp as *mut Vec<(usize, usize, RECT)>);
            out.push((hmon, hdc, rc.read_unaligned()));
            TRUE
        }

        unsafe extern "win64" fn stop(hmon: usize, hdc: usize, rc: *mut RECT, lp: LPARAM) -> BOOL {
            collect(hmon, hdc, rc, lp);
            FALSE
        }

        display::with_test_displays(d, || {
            std::thread::spawn(|| unsafe {
                use crate::misc::{gdi32, win32u};
                let cls = crate::strings::to_wide_z("EnumMonHdcTestCls");
                let wc = super::class::WNDCLASSEX {
                    cb_size: std::mem::size_of::<super::class::WNDCLASSEX>() as u32,
                    style: 0,
                    wndproc: super::WNDPROC_HANDLE_DEF_WINDOW_W,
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
                let _ = super::class::RegisterClassExW(&wc);

                // 1. Borderless popup window straddling both monitors: [900, 100, 1300, 500] (400x400).
                let hwnd_span = window::CreateWindowExW(
                    0,
                    cls.as_ptr(),
                    std::ptr::null(),
                    ws::POPUP,
                    900,
                    100,
                    400,
                    400,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                assert!(!hwnd_span.is_null());
                let hdc_span = window::GetDC(hwnd_span);
                let mut got: Vec<(usize, usize, RECT)> = Vec::new();
                assert_eq!(
                    EnumDisplayMonitors(hdc_span, std::ptr::null(), Some(collect), &mut got as *mut _ as LPARAM),
                    TRUE
                );
                assert_eq!(got.len(), 2);
                assert_eq!(got[0].1, hdc_span);
                assert_eq!(got[0].2, RECT::new(0, 0, 100, 400)); // left monitor in DC coords
                assert_eq!(got[1].1, hdc_span);
                assert_eq!(got[1].2, RECT::new(100, 0, 400, 400)); // right monitor in DC coords

                // 2. Same window DC intersected with lprcClip in DC coords ([150, 50, 350, 250]) -> only right monitor!
                got.clear();
                let clip_dc = RECT::new(150, 50, 350, 250);
                assert_eq!(
                    EnumDisplayMonitors(hdc_span, &clip_dc, Some(collect), &mut got as *mut _ as LPARAM),
                    TRUE
                );
                assert_eq!(got.len(), 1);
                assert_eq!(got[0].2, RECT::new(150, 50, 350, 250));

                // 3. Window entirely on left monitor [50, 50, 350, 250] -> only left monitor enumerated.
                let hwnd_left = window::CreateWindowExW(
                    0,
                    cls.as_ptr(),
                    std::ptr::null(),
                    ws::POPUP,
                    50,
                    50,
                    300,
                    200,
                    std::ptr::null_mut(),
                    0,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                assert!(!hwnd_left.is_null());
                let hdc_left = window::GetDC(hwnd_left);
                got.clear();
                assert_eq!(
                    EnumDisplayMonitors(hdc_left, std::ptr::null(), Some(collect), &mut got as *mut _ as LPARAM),
                    TRUE
                );
                assert_eq!(got.len(), 1);
                assert_eq!(got[0].2, RECT::new(0, 0, 300, 200));

                // 4. Screen DC (GetDC(NULL)) with lprcClip spanning only right monitor.
                let hdc_screen = window::GetDC(std::ptr::null_mut());
                let right_clip = RECT::new(1100, 200, 1400, 600);
                got.clear();
                assert_eq!(
                    EnumDisplayMonitors(hdc_screen, &right_clip, Some(collect), &mut got as *mut _ as LPARAM),
                    TRUE
                );
                assert_eq!(got.len(), 1);
                assert_eq!(got[0].2, right_clip);

                // A user clip in the DC is applied even when lprcClip is null.
                got.clear();
                assert_eq!(gdi32::IntersectClipRect(hdc_span, 15, 5, 90, 101), 2);
                assert_eq!(win32u::NtUserEnumDisplayMonitors(
                    hdc_span, std::ptr::null(), Some(collect), &mut got as *mut _ as LPARAM,
                ), TRUE);
                assert_eq!(got.len(), 1);
                assert_eq!(got[0].2, RECT::new(15, 5, 90, 101));
                assert_eq!(gdi32::SelectClipRgn(hdc_span, 0), 2);

                // A memory DC is limited to the selected bitmap.
                got.clear();
                let mem = gdi32::CreateCompatibleDC(0);
                let bitmap = gdi32::CreateBitmap(13, 7, 1, 1, std::ptr::null());
                let old = gdi32::SelectObject(mem, bitmap);
                assert_ne!(old, 0);
                assert_eq!(EnumDisplayMonitors(mem, std::ptr::null(), Some(collect), &mut got as *mut _ as LPARAM), TRUE);
                assert_eq!(got.len(), 1);
                assert_eq!(got[0].2, RECT::new(0, 0, 13, 7));
                assert_eq!(gdi32::SelectObject(mem, old), bitmap);
                assert_eq!(gdi32::DeleteObject(bitmap), TRUE);
                assert_eq!(gdi32::DeleteDC(mem), TRUE);

                // The callback can cancel enumeration after the primary.
                got.clear();
                assert_eq!(win32u::NtUserEnumDisplayMonitors(
                    0, std::ptr::null(), Some(stop), &mut got as *mut _ as LPARAM,
                ), FALSE);
                assert_eq!(got.len(), 1);
                assert_eq!(got[0].2, RECT::new(0, 0, 1000, 800));
                assert_eq!(got[0].0, MonitorFromPoint(0, MONITOR_DEFAULTTOPRIMARY));

                got.clear();
                assert_eq!(EnumDisplayMonitors(0, 1 as _, Some(collect), &mut got as *mut _ as LPARAM), FALSE);
                assert_eq!(MonitorFromRect(1 as _, 1), 0);
                assert_eq!(GetMonitorInfoW(MonitorFromPoint(0, 1), 1 as _), FALSE);
                assert!(got.is_empty());

                // Invalid non-zero HDC returns FALSE.
                got.clear();
                assert_eq!(
                    EnumDisplayMonitors(0xDEAD_BEEF, std::ptr::null(), Some(collect), &mut got as *mut _ as LPARAM),
                    FALSE
                );
                assert!(got.is_empty());

                assert_eq!(window::ReleaseDC(hwnd_span, hdc_span), 1);
                assert_eq!(window::ReleaseDC(hwnd_left, hdc_left), 1);
                assert_eq!(window::ReleaseDC(std::ptr::null_mut(), hdc_screen), 1);
                let _ = window::DestroyWindow(hwnd_span);
                let _ = window::DestroyWindow(hwnd_left);
            })
            .join()
            .unwrap();
        });
    }

    #[test]
    fn display_config_get_and_set_device_info() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        unsafe {
            // GET_TARGET_BASE_TYPE (6)
            let mut base_pkt = [0u32; 6];
            base_pkt[0] = DISPLAYCONFIG_DEVICE_INFO_GET_TARGET_BASE_TYPE;
            base_pkt[1] = 24;
            assert_eq!(DisplayConfigGetDeviceInfo(base_pkt.as_mut_ptr() as *mut u8), 0);
            assert!(base_pkt[5] == 10 || base_pkt[5] == 0x8000_0000);

            // GET_SUPPORT_VIRTUAL_RESOLUTION (7)
            let mut vr_pkt = [0u32; 6];
            vr_pkt[0] = DISPLAYCONFIG_DEVICE_INFO_GET_SUPPORT_VIRTUAL_RESOLUTION;
            vr_pkt[1] = 24;
            assert_eq!(DisplayConfigGetDeviceInfo(vr_pkt.as_mut_ptr() as *mut u8), 0);
            let orig_vr = vr_pkt[5];

            // SET_SUPPORT_VIRTUAL_RESOLUTION (8) roundtrips through GET_SUPPORT_VIRTUAL_RESOLUTION (7).
            let mut set_vr = [0u32; 6];
            set_vr[0] = DISPLAYCONFIG_DEVICE_INFO_SET_SUPPORT_VIRTUAL_RESOLUTION;
            set_vr[1] = 24;
            set_vr[5] = 2; // reserved bit set -> ERROR_INVALID_PARAMETER
            assert_eq!(DisplayConfigSetDeviceInfo(set_vr.as_ptr()), e::INVALID_PARAMETER as i32);
            set_vr[5] = 1;
            assert_eq!(DisplayConfigSetDeviceInfo(set_vr.as_ptr()), 0);
            assert_eq!(DisplayConfigGetDeviceInfo(vr_pkt.as_mut_ptr() as *mut u8), 0);
            assert_eq!(vr_pkt[5], 1);
            set_vr[5] = orig_vr;
            assert_eq!(DisplayConfigSetDeviceInfo(set_vr.as_ptr()), 0);

            // SET_TARGET_PERSISTENCE (5) toggles DISPLAYCONFIG_TARGET_FORCED_AVAILABILITY_BOOT.
            let mut set_bp = [0u32; 6];
            set_bp[0] = DISPLAYCONFIG_DEVICE_INFO_SET_TARGET_PERSISTENCE;
            set_bp[1] = 24;
            set_bp[5] = 1;
            assert_eq!(DisplayConfigSetDeviceInfo(set_bp.as_ptr()), 0);
            let (mut np, mut nm) = (0u32, 0u32);
            assert_eq!(GetDisplayConfigBufferSizes(QDC_ONLY_ACTIVE_PATHS, &mut np, &mut nm), 0);
            let mut paths = vec![0u8; (np as usize) * DISPLAYCONFIG_PATH_INFO_SIZE];
            let mut modes = vec![0u8; (nm as usize) * DISPLAYCONFIG_MODE_INFO_SIZE];
            assert_eq!(
                QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), std::ptr::null_mut()),
                0
            );
            assert_ne!(
                paths.as_ptr().add(64).cast::<u32>().read_unaligned() & DISPLAYCONFIG_TARGET_FORCED_AVAILABILITY_BOOT,
                0
            );
            set_bp[5] = 0;
            assert_eq!(DisplayConfigSetDeviceInfo(set_bp.as_ptr()), 0);
            assert_eq!(
                QueryDisplayConfig(QDC_ONLY_ACTIVE_PATHS, &mut np, paths.as_mut_ptr(), &mut nm, modes.as_mut_ptr(), std::ptr::null_mut()),
                0
            );
            assert_eq!(
                paths.as_ptr().add(64).cast::<u32>().read_unaligned() & DISPLAYCONFIG_TARGET_FORCED_AVAILABILITY_BOOT,
                0
            );

            // GET_MONITOR_SPECIALIZATION (12)
            let mut spec_pkt = [0u32; 6];
            spec_pkt[0] = DISPLAYCONFIG_DEVICE_INFO_GET_MONITOR_SPECIALIZATION;
            spec_pkt[1] = 24;
            assert_eq!(DisplayConfigGetDeviceInfo(spec_pkt.as_mut_ptr() as *mut u8), 0);

            // SET_MONITOR_SPECIALIZATION (13) requires 312 bytes and returns ERROR_NOT_SUPPORTED.
            let mut set_spec_small = [0u32; 6];
            set_spec_small[0] = DISPLAYCONFIG_DEVICE_INFO_SET_MONITOR_SPECIALIZATION;
            set_spec_small[1] = 24;
            assert_eq!(DisplayConfigSetDeviceInfo(set_spec_small.as_ptr()), e::INVALID_PARAMETER as i32);
            let mut set_spec = [0u32; DISPLAYCONFIG_SET_MONITOR_SPECIALIZATION_SIZE / 4];
            set_spec[0] = DISPLAYCONFIG_DEVICE_INFO_SET_MONITOR_SPECIALIZATION;
            set_spec[1] = DISPLAYCONFIG_SET_MONITOR_SPECIALIZATION_SIZE as u32;
            assert_eq!(DisplayConfigSetDeviceInfo(set_spec.as_ptr()), e::NOT_SUPPORTED as i32);

            // GET_ADVANCED_COLOR_INFO_2 (15)
            let mut ac2_pkt = [0u32; 9];
            ac2_pkt[0] = DISPLAYCONFIG_DEVICE_INFO_GET_ADVANCED_COLOR_INFO_2;
            ac2_pkt[1] = 36;
            assert_eq!(DisplayConfigGetDeviceInfo(ac2_pkt.as_mut_ptr() as *mut u8), 0);
            assert_eq!(ac2_pkt[7], 8); // 8 bpc

            // GET_DPI_SCALE (-3) and SET_DPI_SCALE (-4)
            let mut dpi_pkt = [0u32; 8];
            dpi_pkt[0] = DISPLAYCONFIG_DEVICE_INFO_GET_DPI_SCALE;
            dpi_pkt[1] = 32;
            assert_eq!(DisplayConfigGetDeviceInfo(dpi_pkt.as_mut_ptr() as *mut u8), 0);
            let orig_step = dpi_pkt[6] as i32;
            let max_step = dpi_pkt[7] as i32;
            let next_step = if orig_step < max_step { orig_step + 1 } else { orig_step - 1 };
            let mut set_dpi = [0u32; 6];
            set_dpi[0] = DISPLAYCONFIG_DEVICE_INFO_SET_DPI_SCALE;
            set_dpi[1] = 24;
            set_dpi[5] = next_step as u32;
            assert_eq!(DisplayConfigSetDeviceInfo(set_dpi.as_ptr()), 0);
            assert_eq!(DisplayConfigGetDeviceInfo(dpi_pkt.as_mut_ptr() as *mut u8), 0);
            assert_eq!(dpi_pkt[6] as i32, next_step);
            set_dpi[5] = orig_step as u32;
            assert_eq!(DisplayConfigSetDeviceInfo(set_dpi.as_ptr()), 0);

            // Unknown GET type returns ERROR_INVALID_PARAMETER.
            let mut bad_pkt = [0u32; 8];
            bad_pkt[0] = 9999;
            bad_pkt[1] = 32;
            assert_eq!(DisplayConfigGetDeviceInfo(bad_pkt.as_mut_ptr() as *mut u8), e::INVALID_PARAMETER as i32);

            // SDR-only advanced color setter returns ERROR_NOT_SUPPORTED for valid CCD packets,
            // and ERROR_INVALID_PARAMETER for null/undersized/unknown packets.
            assert_eq!(DisplayConfigSetDeviceInfo(std::ptr::null()), e::INVALID_PARAMETER as i32);
            let mut set_hdr = [0u32; 6];
            set_hdr[0] = DISPLAYCONFIG_DEVICE_INFO_SET_ADVANCED_COLOR_STATE;
            set_hdr[1] = 24;
            assert_eq!(DisplayConfigSetDeviceInfo(set_hdr.as_ptr()), e::NOT_SUPPORTED as i32);
            set_hdr[1] = 16; // undersized
            assert_eq!(DisplayConfigSetDeviceInfo(set_hdr.as_ptr()), e::INVALID_PARAMETER as i32);
        }
    }

    #[test]
    fn monitor_from_rect_edge_distance_empty_rect_and_flag_bits() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let d = display::build_displays(
            &[
                display::ScreenDesc {
                    id: 7001,
                    frame_pt: (0.0, 0.0, 1000.0, 1000.0),
                    visible_pt: (0.0, 0.0, 1000.0, 1000.0),
                    backing_scale: 1.0,
                    refresh_hz: 60,
                    name: "Left Primary".into(),
                },
                display::ScreenDesc {
                    id: 7002,
                    frame_pt: (2000.0, 0.0, 1000.0, 1000.0),
                    visible_pt: (2000.0, 0.0, 1000.0, 1000.0),
                    backing_scale: 1.0,
                    refresh_hz: 60,
                    name: "Right Secondary".into(),
                },
            ],
            1000.0,
            true,
        );
        display::with_test_displays(d, || unsafe {
            let h_left = hmonitor_for_id(7001);
            let h_right = hmonitor_for_id(7002);
            assert_ne!(h_left, 0);
            assert_ne!(h_right, 0);
            assert_ne!(h_left, h_right);

            // Empty rect inside right monitor must normalize to 1x1 and match right monitor even with MONITOR_DEFAULTTONULL.
            let empty_in_right = RECT::new(2200, 300, 2200, 300);
            assert_eq!(MonitorFromRect(&empty_in_right, 0), h_right);

            // Wide off-screen rect whose center is closer to left (x=1450) but whose right edge is much closer
            // to right monitor (right=1990 vs left=1000 -> gap 10 vs gap 100): Wine edge-distance must pick right!
            let wide_offscreen = RECT::new(1100, 1200, 1990, 1250);
            assert_eq!(MonitorFromRect(&wide_offscreen, MONITOR_DEFAULTTONEAREST), h_right);

            // Unknown flags bit (e.g. 4) without PRIMARY/NEAREST must return 0 for non-intersecting rect / invalid hwnd.
            assert_eq!(MonitorFromRect(&wide_offscreen, 4), 0);
            assert_eq!(MonitorFromWindow(0xDEAD_BEEF as HWND, 4), 0);
            assert_eq!(MonitorFromWindow(0xDEAD_BEEF as HWND, MONITOR_DEFAULTTOPRIMARY), h_left);

            // MONITOR_DEFAULTTOPRIMARY | MONITOR_DEFAULTTONEAREST prefers primary (matching Wine 11.23).
            let near_right = RECT::new(2500, 1500, 2600, 1600);
            assert_eq!(MonitorFromRect(&near_right, MONITOR_DEFAULTTOPRIMARY | MONITOR_DEFAULTTONEAREST), h_left);
            assert_eq!(MonitorFromRect(&near_right, MONITOR_DEFAULTTONEAREST), h_right);

            // MonitorFromPoint off-screen picks nearest monitor.
            let pt_near_right = ((1200i32 as u32 as u64) << 32) | (2500i32 as u32 as u64);
            assert_eq!(MonitorFromPoint(pt_near_right, MONITOR_DEFAULTTONEAREST), h_right);
            assert_eq!(MonitorFromPoint(pt_near_right, 0), 0);

            // InheritWindowMonitor overrides MonitorFromWindow across monitors and clears on NULL or move.
            let cls = crate::strings::to_wide_z("STATIC");
            let w_left = window::CreateWindowExW(
                0, cls.as_ptr(), std::ptr::null(), ws::POPUP,
                50, 50, 100, 80, std::ptr::null_mut(), 0, std::ptr::null_mut(), std::ptr::null_mut(),
            );
            let w_right = window::CreateWindowExW(
                0, cls.as_ptr(), std::ptr::null(), ws::POPUP,
                2100, 50, 100, 80, std::ptr::null_mut(), 0, std::ptr::null_mut(), std::ptr::null_mut(),
            );
            assert!(!w_left.is_null() && !w_right.is_null());
            assert_eq!(MonitorFromWindow(w_left, MONITOR_DEFAULTTONEAREST), h_left);
            assert_eq!(MonitorFromWindow(w_right, MONITOR_DEFAULTTONEAREST), h_right);
            assert_eq!(inherit_window_monitor(w_left, w_right), TRUE);
            assert_eq!(MonitorFromWindow(w_left, MONITOR_DEFAULTTONEAREST), h_right);
            assert_eq!(inherit_window_monitor(w_left, std::ptr::null_mut()), TRUE);
            assert_eq!(MonitorFromWindow(w_left, MONITOR_DEFAULTTONEAREST), h_left);
            assert_eq!(inherit_window_monitor(w_left, w_right), TRUE);
            assert_eq!(MonitorFromWindow(w_left, MONITOR_DEFAULTTONEAREST), h_right);
            assert_eq!(
                window::SetWindowPos(
                    w_left,
                    std::ptr::null_mut(),
                    60,
                    60,
                    0,
                    0,
                    window::SWP_NOSIZE | window::SWP_NOZORDER | window::SWP_NOACTIVATE,
                ),
                TRUE
            );
            assert_eq!(MonitorFromWindow(w_left, MONITOR_DEFAULTTONEAREST), h_left);
            assert_eq!(window::DestroyWindow(w_left), TRUE);
            assert_eq!(window::DestroyWindow(w_right), TRUE);
        });
    }

    #[test]
    fn enum_and_change_display_settings_support_ultrawide_modes_and_displaychange() {
        let _g = super::super::TEST_SERIAL.lock().unwrap_or_else(|e| e.into_inner());
        let d = display::build_displays_with_modes(
            &[display::ScreenDesc {
                id: 977,
                frame_pt: (0.0, 0.0, 3440.0, 1440.0),
                visible_pt: (0.0, 0.0, 3440.0, 1400.0),
                backing_scale: 1.0,
                refresh_hz: 175,
                name: "UW Test".into(),
            }],
            &[display::ScreenModes {
                refresh_rational: Some((175, 1)),
                native_modes: vec![
                    display::DisplayMode { width: 2560, height: 1080, refresh_num: 175, refresh_den: 1 },
                    display::DisplayMode { width: 3440, height: 1440, refresh_num: 60_000, refresh_den: 1001 },
                    display::DisplayMode { width: 3440, height: 1440, refresh_num: 60, refresh_den: 1 },
                    display::DisplayMode { width: 3440, height: 1440, refresh_num: 175, refresh_den: 1 },
                ],
            }],
            28.0,
            true,
        );

        static DISP_CHANGES: Mutex<Vec<(usize, u32, u32)>> = Mutex::new(Vec::new());
        unsafe extern "win64" fn disp_proc(h: HWND, msg: u32, wp: WPARAM, lp: LPARAM) -> LRESULT {
            if msg == wm::DISPLAYCHANGE {
                let w = (lp as u32) & 0xFFFF;
                let hh = ((lp as u32) >> 16) & 0xFFFF;
                DISP_CHANGES.lock().unwrap().push((wp, w, hh));
            }
            super::defproc::DefWindowProcW(h, msg, wp, lp)
        }

        display::with_test_displays(d, || {
            crate::macos::with_single_surface_mode(false, || {
                std::thread::spawn(|| unsafe {
                    DISP_CHANGES.lock().unwrap().clear();
                    let cls = crate::strings::to_wide_z("EnumChangeDispSettingsCls");
                    let wc = super::class::WNDCLASSEX {
                        cb_size: std::mem::size_of::<super::class::WNDCLASSEX>() as u32,
                        style: 0,
                        wndproc: super::register_typed_host_wndproc(disp_proc),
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
                    let _ = super::class::RegisterClassExW(&wc);
                    let hwnd = window::CreateWindowExW(
                        0, cls.as_ptr(), std::ptr::null(), ws::POPUP,
                        0, 0, 1280, 720, std::ptr::null_mut(), 0, std::ptr::null_mut(), std::ptr::null_mut(),
                    );
                    assert!(!hwnd.is_null());

                    // ENUM_CURRENT_SETTINGS reports native 3440x1440 @ 175 Hz (both W and A).
                    let mut dmw = [0u8; 220];
                    assert_eq!(EnumDisplaySettingsW(std::ptr::null(), ENUM_CURRENT_SETTINGS, dmw.as_mut_ptr()), TRUE);
                    assert_eq!(std::ptr::read_unaligned(dmw.as_ptr().add(172) as *const u32), 3440);
                    assert_eq!(std::ptr::read_unaligned(dmw.as_ptr().add(176) as *const u32), 1440);
                    assert_eq!(std::ptr::read_unaligned(dmw.as_ptr().add(184) as *const u32), 175);

                    let mut dma = [0u8; 156];
                    assert_eq!(EnumDisplaySettingsA(std::ptr::null(), ENUM_CURRENT_SETTINGS, dma.as_mut_ptr()), TRUE);
                    assert_eq!(std::ptr::read_unaligned(dma.as_ptr().add(108) as *const u32), 3440);
                    assert_eq!(std::ptr::read_unaligned(dma.as_ptr().add(112) as *const u32), 1440);
                    assert_eq!(std::ptr::read_unaligned(dma.as_ptr().add(120) as *const u32), 175);

                    // Indexed enumeration yields multiple real modes (including 59 Hz for 59.94, 60 Hz, 175 Hz, and 2560x1080).
                    let mut seen = Vec::new();
                    let mut idx = 0u32;
                    while EnumDisplaySettingsExW(std::ptr::null(), idx, dmw.as_mut_ptr(), 0) == TRUE {
                        let w = std::ptr::read_unaligned(dmw.as_ptr().add(172) as *const u32);
                        let h = std::ptr::read_unaligned(dmw.as_ptr().add(176) as *const u32);
                        let hz = std::ptr::read_unaligned(dmw.as_ptr().add(184) as *const u32);
                        seen.push((w, h, hz));
                        idx += 1;
                    }
                    assert_eq!(seen.len(), 4);
                    assert!(seen.contains(&(3440, 1440, 175)));
                    assert!(seen.contains(&(3440, 1440, 59)));
                    assert!(seen.contains(&(3440, 1440, 60)));
                    assert!(seen.contains(&(2560, 1080, 175)));
                    assert!(!seen.iter().any(|&(w, h, _)| (w, h) == (1600, 900)));
                    assert!(!seen.iter().any(|&(_, _, hz)| hz == 240));

                    // ChangeDisplaySettingsEx validates hwnd, device name, and mode.
                    assert_eq!(
                        ChangeDisplaySettingsExW(std::ptr::null(), std::ptr::null(), hwnd, 0, std::ptr::null_mut()),
                        DISP_CHANGE_BADPARAM
                    );
                    let bad_dev = crate::strings::to_wide_z("\\\\.\\DISPLAY99");
                    assert_eq!(
                        ChangeDisplaySettingsExW(bad_dev.as_ptr(), std::ptr::null(), std::ptr::null_mut(), 0, std::ptr::null_mut()),
                        DISP_CHANGE_BADPARAM
                    );

                    // Unsupported resolution -> DISP_CHANGE_BADMODE.
                    let mut bad_dm = [0u8; 220];
                    std::ptr::write_unaligned(bad_dm.as_mut_ptr().add(68) as *mut u16, 220);
                    std::ptr::write_unaligned(bad_dm.as_mut_ptr().add(72) as *mut u32, DM_PELSWIDTH | DM_PELSHEIGHT);
                    std::ptr::write_unaligned(bad_dm.as_mut_ptr().add(172) as *mut u32, 9999);
                    std::ptr::write_unaligned(bad_dm.as_mut_ptr().add(176) as *mut u32, 9999);
                    assert_eq!(ChangeDisplaySettingsW(bad_dm.as_ptr(), 0), DISP_CHANGE_BADMODE);

                    // Supported 2560x1080 @ 175 Hz with CDS_TEST succeeds WITHOUT broadcasting WM_DISPLAYCHANGE.
                    let mut ok_dm = [0u8; 156];
                    std::ptr::write_unaligned(ok_dm.as_mut_ptr().add(36) as *mut u16, 156);
                    std::ptr::write_unaligned(
                        ok_dm.as_mut_ptr().add(40) as *mut u32,
                        DM_BITSPERPEL | DM_PELSWIDTH | DM_PELSHEIGHT | DM_DISPLAYFREQUENCY,
                    );
                    std::ptr::write_unaligned(ok_dm.as_mut_ptr().add(104) as *mut u32, 32);
                    std::ptr::write_unaligned(ok_dm.as_mut_ptr().add(108) as *mut u32, 2560);
                    std::ptr::write_unaligned(ok_dm.as_mut_ptr().add(112) as *mut u32, 1080);
                    std::ptr::write_unaligned(ok_dm.as_mut_ptr().add(120) as *mut u32, 175);
                    assert_eq!(ChangeDisplaySettingsA(ok_dm.as_ptr(), CDS_TEST), DISP_CHANGE_SUCCESSFUL);
                    assert!(DISP_CHANGES.lock().unwrap().is_empty());

                    // Applying without CDS_TEST broadcasts WM_DISPLAYCHANGE(32, 2560, 1080).
                    assert_eq!(ChangeDisplaySettingsExA(std::ptr::null(), ok_dm.as_ptr(), std::ptr::null_mut(), 0, std::ptr::null_mut()), DISP_CHANGE_SUCCESSFUL);
                    assert_eq!(*DISP_CHANGES.lock().unwrap(), vec![(32, 2560, 1080)]);

                    // NULL reset broadcasts native 3440x1440.
                    assert_eq!(ChangeDisplaySettingsW(std::ptr::null(), 0), DISP_CHANGE_SUCCESSFUL);
                    assert_eq!(*DISP_CHANGES.lock().unwrap(), vec![(32, 2560, 1080), (32, 3440, 1440)]);

                    let _ = window::DestroyWindow(hwnd);
                })
                .join()
                .unwrap();
            });
        });
    }
}
