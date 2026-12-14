//! Physical monitor enumeration and DDC/CI `NtGdi*` syscalls.
//!
//! Win64 signatures follow Microsoft Learn internal monitor configuration docs
//! (`GetNumberOfPhysicalMonitors`, `GetPhysicalMonitors`,
//! `GetPhysicalMonitorDescription`, `DDCCIGetCapabilitiesStringLength`,
//! `DDCCIGetCapabilitiesString`, `DDCCIGetTimingReport`,
//! `DDCCIGetVCPFeature`, `DDCCISetVCPFeature`).
//!
//! Backed by `crate::misc::dxva2`'s physical monitor table and
//! `crate::macos::display` so handles interoperate with
//! `NtGdiDestroyPhysicalMonitor` and `dxva2.dll` monitor configuration APIs.
//! All entry points return `NTSTATUS` and preserve thread `LastError`.

use crate::macos::display;
use crate::misc::dxva2::{self, MC_TIMING_REPORT, PHYSICAL_MONITOR};
use crate::misc::gdi32::guest_buffer;
use crate::types::{err, FALSE, HANDLE, LPSTR, NTSTATUS};
use crate::user32::monitor as u32_monitor;
use std::collections::HashMap;
use std::sync::{Mutex, MutexGuard, OnceLock};

const STATUS_SUCCESS: NTSTATUS = 0;

const STATUS_INVALID_HANDLE: NTSTATUS = 0xc000_0008u32 as NTSTATUS;
const STATUS_INVALID_PARAMETER: NTSTATUS = 0xc000_000du32 as NTSTATUS;
const STATUS_BUFFER_TOO_SMALL: NTSTATUS = 0xc000_0023u32 as NTSTATUS;
const STATUS_OBJECT_NAME_NOT_FOUND: NTSTATUS = 0xc000_0034u32 as NTSTATUS;
const STATUS_NO_MEMORY: NTSTATUS = 0xc000_0017u32 as NTSTATUS;

const PHYSICAL_MONITOR_DESCRIPTION_SIZE: usize = 128;

#[repr(C)]
#[derive(Clone, Copy)]
struct UnicodeString {
    length: u16,
    maximum_length: u16,
    _pad: u32,
    buffer: usize,
}
const _: () = {
    assert!(std::mem::size_of::<UnicodeString>() == 16);
    assert!(std::mem::offset_of!(UnicodeString, buffer) == 8);
};

fn descriptions() -> MutexGuard<'static, HashMap<usize, [u16; PHYSICAL_MONITOR_DESCRIPTION_SIZE]>> {
    static ALL: OnceLock<Mutex<HashMap<usize, [u16; PHYSICAL_MONITOR_DESCRIPTION_SIZE]>>> =
        OnceLock::new();
    ALL.get_or_init(Default::default)
        .lock()
        .unwrap_or_else(|e| e.into_inner())
}

unsafe fn read_unicode_string(ptr: *const u8) -> Option<String> {
    let us_ptr = ptr.cast::<UnicodeString>();
    if !guest_buffer(us_ptr, 1, false) {
        return None;
    }
    let us = us_ptr.read_unaligned();
    if us.length == 0 || us.length % 2 != 0 || us.length > us.maximum_length || us.buffer == 0 {
        return None;
    }
    let units = (us.length / 2) as usize;
    let buf = us.buffer as *const u16;
    if !guest_buffer(buf, units, false) {
        return None;
    }
    let mut wide = Vec::with_capacity(units);
    for i in 0..units {
        wide.push(buf.add(i).read_unaligned());
    }
    // Trim any trailing NULs carried inside Length.
    while wide.last() == Some(&0) {
        wide.pop();
    }
    String::from_utf16(&wide).ok()
}

/// Resolve a display device name (`\\.\DISPLAY1`, `\\.\DISPLAY2`, ...) to its
/// `HMONITOR` handle and display index.
fn resolve_device_hmonitor(name: &str) -> Option<usize> {
    let upper = name.to_ascii_uppercase();
    let suffix = upper
        .strip_prefix("\\\\.\\DISPLAY")
        .or_else(|| upper.strip_prefix("\\??\\DISPLAY"))?;
    let one_based: usize = suffix.parse().ok()?;
    let idx = one_based.checked_sub(1)?;
    let monitors = display::monitors();
    let mon = monitors.get(idx)?;
    let hmon = u32_monitor::hmonitor_for_id(mon.id);
    (hmon != 0).then_some(hmon)
}

/// Map a `dxva2` `LastError` code to an `NTSTATUS` while preserving the
/// caller's thread `LastError`.
fn last_error_to_status(code: u32) -> NTSTATUS {
    match code {
        err::ERROR_INVALID_HANDLE => STATUS_INVALID_HANDLE,
        err::ERROR_INSUFFICIENT_BUFFER => STATUS_BUFFER_TOO_SMALL,
        err::ERROR_NOT_ENOUGH_MEMORY | err::ERROR_OUTOFMEMORY => STATUS_NO_MEMORY,
        _ => STATUS_INVALID_PARAMETER,
    }
}

unsafe fn with_preserved_last_error<F: FnOnce() -> NTSTATUS>(f: F) -> NTSTATUS {
    let saved = crate::teb::last_error();
    let status = f();
    crate::teb::set_last_error(saved);
    status
}

pub unsafe extern "win64" fn NtGdiGetNumberOfPhysicalMonitors(
    device_name: *const u8,
    number: *mut u32,
) -> NTSTATUS {
    with_preserved_last_error(|| {
        if !guest_buffer(number, 1, true) {
            return STATUS_INVALID_PARAMETER;
        }
        let Some(name) = read_unicode_string(device_name) else {
            return STATUS_INVALID_PARAMETER;
        };
        let Some(hmon) = resolve_device_hmonitor(&name) else {
            return STATUS_OBJECT_NAME_NOT_FOUND;
        };
        let mut count = 0u32;
        if dxva2::GetNumberOfPhysicalMonitorsFromHMONITOR(hmon as HANDLE, &mut count) == FALSE {
            return last_error_to_status(crate::teb::last_error());
        }
        number.write_unaligned(count);
        STATUS_SUCCESS
    })
}

pub unsafe extern "win64" fn NtGdiGetPhysicalMonitors(
    device_name: *const u8,
    array_size: u32,
    num_handles: *mut u32,
    handles: *mut HANDLE,
) -> NTSTATUS {
    with_preserved_last_error(|| {
        if !guest_buffer(num_handles, 1, true) {
            return STATUS_INVALID_PARAMETER;
        }
        if array_size > 0 && !guest_buffer(handles, array_size as usize, true) {
            return STATUS_INVALID_PARAMETER;
        }
        let Some(name) = read_unicode_string(device_name) else {
            return STATUS_INVALID_PARAMETER;
        };
        let Some(hmon) = resolve_device_hmonitor(&name) else {
            return STATUS_OBJECT_NAME_NOT_FOUND;
        };
        if array_size < 1 {
            num_handles.write_unaligned(1);
            return STATUS_BUFFER_TOO_SMALL;
        }
        let mut pm = PHYSICAL_MONITOR {
            h_physical_monitor: std::ptr::null_mut(),
            sz_physical_monitor_description: [0u16; PHYSICAL_MONITOR_DESCRIPTION_SIZE],
        };
        if dxva2::GetPhysicalMonitorsFromHMONITOR(hmon as HANDLE, 1, &mut pm) == FALSE {
            return last_error_to_status(crate::teb::last_error());
        }
        {
            let mut map = descriptions();
            if map.try_reserve(1).is_err() {
                dxva2::DestroyPhysicalMonitor(pm.h_physical_monitor);
                return STATUS_NO_MEMORY;
            }
            map.insert(
                pm.h_physical_monitor as usize,
                pm.sz_physical_monitor_description,
            );
        }
        handles.write_unaligned(pm.h_physical_monitor);
        num_handles.write_unaligned(1);
        STATUS_SUCCESS
    })
}

pub unsafe extern "win64" fn NtGdiGetPhysicalMonitorDescription(
    hmonitor: HANDLE,
    size_in_chars: u32,
    description: *mut u16,
) -> NTSTATUS {
    with_preserved_last_error(|| {
        if size_in_chars == 0 || !guest_buffer(description, size_in_chars as usize, true) {
            return STATUS_INVALID_PARAMETER;
        }
        // Validate live physical monitor handle against dxva2's authoritative table.
        let mut tech = 0u32;
        if dxva2::GetMonitorTechnologyType(hmonitor, &mut tech) == FALSE {
            descriptions().remove(&(hmonitor as usize));
            return STATUS_INVALID_HANDLE;
        }
        let wide: [u16; PHYSICAL_MONITOR_DESCRIPTION_SIZE] = {
            let map = descriptions();
            if let Some(&cached) = map.get(&(hmonitor as usize)) {
                cached
            } else {
                // Handle was allocated directly via dxva2!GetPhysicalMonitorsFromHMONITOR;
                // derive the same description from the primary display metadata.
                let monitors = display::monitors();
                let name = monitors
                    .iter()
                    .find(|m| m.primary)
                    .or_else(|| monitors.first())
                    .map(|m| m.name.as_str())
                    .filter(|s| !s.is_empty())
                    .unwrap_or("Generic PnP Monitor");
                let mut buf = [0u16; PHYSICAL_MONITOR_DESCRIPTION_SIZE];
                for (i, u) in name
                    .encode_utf16()
                    .take(PHYSICAL_MONITOR_DESCRIPTION_SIZE - 1)
                    .enumerate()
                {
                    buf[i] = u;
                }
                buf
            }
        };
        let len = wide
            .iter()
            .position(|&c| c == 0)
            .unwrap_or(PHYSICAL_MONITOR_DESCRIPTION_SIZE - 1);
        if (size_in_chars as usize) < len + 1 {
            return STATUS_BUFFER_TOO_SMALL;
        }
        for (i, &u) in wide[..=len].iter().enumerate() {
            description.add(i).write_unaligned(u);
        }
        STATUS_SUCCESS
    })
}

pub unsafe extern "win64" fn NtGdiDDCCIGetCapabilitiesStringLength(
    hmonitor: HANDLE,
    length: *mut u32,
) -> NTSTATUS {
    with_preserved_last_error(|| {
        if !guest_buffer(length, 1, true) {
            return STATUS_INVALID_PARAMETER;
        }
        let mut out = 0u32;
        if dxva2::GetCapabilitiesStringLength(hmonitor, &mut out) == FALSE {
            return last_error_to_status(crate::teb::last_error());
        }
        length.write_unaligned(out);
        STATUS_SUCCESS
    })
}

pub unsafe extern "win64" fn NtGdiDDCCIGetCapabilitiesString(
    hmonitor: HANDLE,
    buffer: LPSTR,
    length: u32,
) -> NTSTATUS {
    with_preserved_last_error(|| {
        if length == 0 || !guest_buffer(buffer, length as usize, true) {
            return STATUS_INVALID_PARAMETER;
        }
        if dxva2::CapabilitiesRequestAndCapabilitiesReply(hmonitor, buffer, length) == FALSE {
            return last_error_to_status(crate::teb::last_error());
        }
        STATUS_SUCCESS
    })
}

pub unsafe extern "win64" fn NtGdiDDCCIGetTimingReport(
    hmonitor: HANDLE,
    report: *mut MC_TIMING_REPORT,
) -> NTSTATUS {
    with_preserved_last_error(|| {
        if !guest_buffer(report, 1, true) {
            return STATUS_INVALID_PARAMETER;
        }
        let mut tmp = MC_TIMING_REPORT::default();
        if dxva2::GetTimingReport(hmonitor, &mut tmp) == FALSE {
            return last_error_to_status(crate::teb::last_error());
        }
        report.write_unaligned(tmp);
        STATUS_SUCCESS
    })
}

pub unsafe extern "win64" fn NtGdiDDCCIGetVCPFeature(
    hmonitor: HANDLE,
    vcp_code: u32,
    pvct: *mut u32,
    current: *mut u32,
    maximum: *mut u32,
) -> NTSTATUS {
    with_preserved_last_error(|| {
        if vcp_code > u8::MAX as u32
            || !guest_buffer(current, 1, true)
            || (!pvct.is_null() && !guest_buffer(pvct, 1, true))
            || (!maximum.is_null() && !guest_buffer(maximum, 1, true))
        {
            return STATUS_INVALID_PARAMETER;
        }
        let mut vct_val = 0u32;
        let mut cur_val = 0u32;
        let mut max_val = 0u32;
        if dxva2::GetVCPFeatureAndVCPFeatureReply(
            hmonitor,
            vcp_code as u8,
            &mut vct_val,
            &mut cur_val,
            &mut max_val,
        ) == FALSE
        {
            return last_error_to_status(crate::teb::last_error());
        }
        if !pvct.is_null() {
            pvct.write_unaligned(vct_val);
        }
        current.write_unaligned(cur_val);
        if !maximum.is_null() {
            maximum.write_unaligned(max_val);
        }
        STATUS_SUCCESS
    })
}

pub unsafe extern "win64" fn NtGdiDDCCISetVCPFeature(
    hmonitor: HANDLE,
    vcp_code: u32,
    new_value: u32,
) -> NTSTATUS {
    with_preserved_last_error(|| {
        if vcp_code > u8::MAX as u32 {
            return STATUS_INVALID_PARAMETER;
        }
        if dxva2::SetVCPFeature(hmonitor, vcp_code as u8, new_value) == FALSE {
            return last_error_to_status(crate::teb::last_error());
        }
        STATUS_SUCCESS
    })
}
