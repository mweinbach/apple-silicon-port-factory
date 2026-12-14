//! Verified guest-local Win64 GDI/display/font syscalls for `win32u.dll`
//! - `win32u!NtGdiGetPhysicalMonitorFromTarget(adapter_luid: u64, target_id: u32, physical_monitor: *mut HANDLE) -> NTSTATUS`:
//!   resolves an active guest display target `(adapter_luid, target_id)` from
//!   the live display configuration (`QueryDisplayConfig` / `macos::display`),
//!   allocates a physical monitor handle in `dxva2`'s physical monitor table so
//!   it interoperates with `NtGdiGetPhysicalMonitorDescription`,
//!   `NtGdiDestroyPhysicalMonitor`, `NtGdiDDCCI*`, and `dxva2`, and writes the
//!   handle with checked unaligned guest I/O while preserving `LastError`.
//! - `win32u!NtGdiGetProcessSessionFonts(h_process: HANDLE, font_files: *mut HANDLE, font_file_count: *mut u32, font_paths: *mut u16, font_path_wchars: *mut u32) -> NTSTATUS`:
//!   validates the target process handle (`PROCESS_DUP_HANDLE`), queries or
//!   populates the process's registered file-backed session fonts (excluding
//!   memory-only `AddFontMemResourceEx` fonts), opens real readable guest file
//!   handles (`FILE_GENERIC_READ = 0x120089`), writes concatenated
//!   NUL-terminated UTF-16 paths, sets `LastError` via
//!   `RtlNtStatusToDosErrorNoTeb` on failure, and preserves `LastError` on
//!   success.
//!
//! # Primary factual ABI evidence (static read-only binary inspection)
//! - Verified Windows 11 `10.0.26100.863` x64 `win32kfull.sys` and
//!   `win32kbase.sys` (ImageBase `0x1c0000000`):
//!   - `win32kfull!NtGdiGetPhysicalMonitorFromTarget` (`0x1c0313330..0x1c031339c`,
//!     helpers `0x1c02447dc..0x1c024494c` and `0x1c0242c3c..0x1c0242c95`) and
//!     `win32kbase!OPM::CMonitorPDO::CMonitorPDO(LUID&, ULONG, NTSTATUS*)`
//!     (`0x1c00ef1b0..0x1c00ef3e0`):
//!     proves 3-arg signature `(LUID adapterLuid /* by value in rcx */,
//!     ULONG targetId /* edx */, HANDLE *pPhysicalMonitor /* r8 */) -> NTSTATUS`,
//!     NULL/unwritable output -> `STATUS_INVALID_PARAMETER` (`0xC000000D`),
//!     handle stored in the same session physical monitor table used by
//!     `NtGdiDestroyPhysicalMonitor` (`0x1c03132f0`) and
//!     `NtGdiGetPhysicalMonitors` (`0x1c02515d0`).
//!   - `win32kfull!NtGdiGetProcessSessionFonts` (`0x1c01ecbe0..0x1c01ecffd`,
//!     helpers `0x1c01ed004..0x1c01ed360`):
//!     proves 5-arg signature `(HANDLE hProcess, HANDLE *phFontFiles,
//!     ULONG *pcFontFiles, WCHAR *pwszFontPaths, ULONG *pcwcFontPaths) -> NTSTATUS`,
//!     `in_files * 8 > u32::MAX || in_wchars * 2 > u32::MAX` ->
//!     `STATUS_INTEGER_OVERFLOW` (`0xC0000095`), query-only mode
//!     (`*pcFontFiles == 0`) rejecting non-NULL buffers or non-zero
//!     `*pcwcFontPaths` with `STATUS_INVALID_PARAMETER`, `ObReferenceObjectByHandle`
//!     with `PROCESS_DUP_HANDLE` (`0x40`) and `*PsProcessType`, skipping
//!     pathless memory fonts, duplicating file handles with
//!     `FILE_GENERIC_READ` (`0x120089`), updating both counts on
//!     `STATUS_BUFFER_TOO_SMALL` (`0xC0000023`), and calling
//!     `EngSetLastError(RtlNtStatusToDosErrorNoTeb(status))` on negative status.
//!
//! # Documented limits & preserved unresolved thunks
//! - `NtGdiGetProcessSessionFonts`: single-process guest runtime only; valid
//!   handles to child processes return `STATUS_NOT_SUPPORTED` (matching
//!   `user32!GetGuiResources`). Enumerates distinct file-backed fonts currently
//!   registered via `gdi32::AddFontResource*` / `AddFontResourceEx*`.
use crate::handles;
use crate::kernel32::{file, memory, process, threads};
use crate::macos::display;
use crate::misc::dxva2::{self, PHYSICAL_MONITOR};
use crate::misc::gdi32;
use crate::ntdll::{
    self, STATUS_ACCESS_DENIED, STATUS_ACCESS_VIOLATION, STATUS_BUFFER_TOO_SMALL,
    STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER, STATUS_NOT_SUPPORTED,
    STATUS_NO_MEMORY, STATUS_OBJECT_NAME_NOT_FOUND, STATUS_OBJECT_TYPE_MISMATCH, STATUS_SUCCESS,
};
use crate::teb;
use crate::types::{err, FALSE, HANDLE, INVALID_HANDLE_VALUE, NTSTATUS};
use crate::user32::{guest, monitor as u32_monitor};
use std::collections::HashSet;
use std::ptr::null_mut;

const STATUS_INTEGER_OVERFLOW: NTSTATUS = 0xC000_0095u32 as NTSTATUS;
const STATUS_GRAPHICS_INVALID_VIDEO_PRESENT_TARGET: NTSTATUS = 0xC01E_0333u32 as NTSTATUS;

const PHYSICAL_MONITOR_DESCRIPTION_SIZE: usize = 128;

const PROCESS_DUP_HANDLE: u32 = 0x0040;
const OBJECT_BASIC_INFO_SIZE: usize = 56;
const FILE_GENERIC_READ: u32 = 0x0012_0089;
const FILE_SHARE_ALL: u32 = 0x0000_0007;
const OPEN_EXISTING: u32 = 3;
const FILE_ATTRIBUTE_NORMAL: u32 = 0x0000_0080;

#[inline]
fn dxva2_error_to_status(code: u32) -> NTSTATUS {
    match code {
        err::ERROR_INVALID_HANDLE => STATUS_INVALID_HANDLE,
        err::ERROR_NOT_ENOUGH_MEMORY | err::ERROR_OUTOFMEMORY => STATUS_NO_MEMORY,
        _ => STATUS_INVALID_PARAMETER,
    }
}

#[inline]
unsafe fn read_guest_u32(ptr: *const u32) -> Result<u32, NTSTATUS> {
    if ptr.is_null() || !guest::valid(ptr as usize, 4, false) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    let mut raw = [0u8; 4];
    memory::read_guest_io_bytes(ptr.cast::<u8>(), &mut raw).map_err(|_| STATUS_ACCESS_VIOLATION)?;
    Ok(u32::from_le_bytes(raw))
}

#[inline]
unsafe fn write_guest_u32(ptr: *mut u32, value: u32) -> Result<(), NTSTATUS> {
    if ptr.is_null() || !guest::valid(ptr as usize, 4, true) {
        return Err(STATUS_ACCESS_VIOLATION);
    }
    memory::write_guest_io_bytes(ptr.cast::<u8>(), &value.to_le_bytes())
        .map_err(|_| STATUS_ACCESS_VIOLATION)
}

#[inline]
unsafe fn session_fonts_fail(status: NTSTATUS) -> NTSTATUS {
    let dos = ntdll::RtlNtStatusToDosErrorNoTeb(status);
    teb::set_last_error(dos);
    status
}

unsafe fn validate_session_fonts_process(h_process: HANDLE) -> Result<(), NTSTATUS> {
    if h_process.is_null() {
        return Err(STATUS_INVALID_HANDLE);
    }
    if h_process == handles::CURRENT_PROCESS {
        return Ok(());
    }
    let Some(obj) = handles::get(h_process) else {
        return Err(STATUS_INVALID_HANDLE);
    };
    let is_self = obj.as_any().is::<process::ProcessObj>();
    let is_child = obj.as_any().is::<process::ChildProcessObj>();
    if !is_self && !is_child {
        return Err(STATUS_OBJECT_TYPE_MISMATCH);
    }
    let mut basic = [0u8; OBJECT_BASIC_INFO_SIZE];
    let q_status = ntdll::NtQueryObject(
        h_process,
        0,
        basic.as_mut_ptr(),
        OBJECT_BASIC_INFO_SIZE as u32,
        null_mut(),
    );
    if q_status < 0 {
        return Err(q_status);
    }
    let granted = u32::from_le_bytes([basic[4], basic[5], basic[6], basic[7]]);
    if granted & PROCESS_DUP_HANDLE == 0 {
        return Err(STATUS_ACCESS_DENIED);
    }
    if is_child {
        return Err(STATUS_NOT_SUPPORTED);
    }
    Ok(())
}

/// Resolves a live display `(adapter_luid, target_id)` to a physical monitor
/// handle compatible with `NtGdiDestroyPhysicalMonitor`,
/// `NtGdiGetPhysicalMonitorDescription`, `NtGdiDDCCI*`, and `dxva2`
/// (`win32kfull.sys` `0x1c0313330`, `win32kbase!OPM::CMonitorPDO::CMonitorPDO`
/// `0x1c00ef1b0`). Preserves caller `LastError`.
pub unsafe extern "win64" fn NtGdiGetPhysicalMonitorFromTarget(
    adapter_luid: u64,
    target_id: u32,
    physical_monitor: *mut HANDLE,
) -> NTSTATUS {
    let saved_error = teb::last_error();
    let status = (|| -> NTSTATUS {
        if physical_monitor.is_null() {
            return STATUS_INVALID_PARAMETER;
        }
        if adapter_luid == 0 || adapter_luid != u32_monitor::ccd_adapter_luid() {
            return STATUS_INVALID_PARAMETER;
        }
        let monitors = display::monitors();
        let Some(mon) = monitors.get(target_id as usize) else {
            return STATUS_GRAPHICS_INVALID_VIDEO_PRESENT_TARGET;
        };
        let hmon = u32_monitor::hmonitor_for_id(mon.id);
        if hmon == 0 {
            return STATUS_GRAPHICS_INVALID_VIDEO_PRESENT_TARGET;
        }
        if !guest::valid(
            physical_monitor as usize,
            std::mem::size_of::<HANDLE>(),
            true,
        ) {
            return STATUS_INVALID_PARAMETER;
        }
        let mut pm = PHYSICAL_MONITOR {
            h_physical_monitor: null_mut(),
            sz_physical_monitor_description: [0u16; PHYSICAL_MONITOR_DESCRIPTION_SIZE],
        };
        if dxva2::GetPhysicalMonitorsFromHMONITOR(hmon as HANDLE, 1, &mut pm) == FALSE {
            return dxva2_error_to_status(teb::last_error());
        }
        let raw = (pm.h_physical_monitor as usize).to_le_bytes();
        if memory::write_guest_io_bytes(physical_monitor.cast::<u8>(), &raw).is_err() {
            let _ = dxva2::DestroyPhysicalMonitor(pm.h_physical_monitor);
            return STATUS_INVALID_PARAMETER;
        }
        STATUS_SUCCESS
    })();
    teb::set_last_error(saved_error);
    status
}

/// Queries or retrieves the file handles (`FILE_GENERIC_READ`) and
/// concatenated NUL-terminated UTF-16 paths for dynamically registered
/// file-backed fonts in `h_process` (`win32kfull.sys` `0x1c01ecbe0`).
pub unsafe extern "win64" fn NtGdiGetProcessSessionFonts(
    h_process: HANDLE,
    font_files: *mut HANDLE,
    font_file_count: *mut u32,
    font_paths: *mut u16,
    font_path_wchars: *mut u32,
) -> NTSTATUS {
    let saved_error = teb::last_error();

    let in_files = match read_guest_u32(font_file_count) {
        Ok(v) => v,
        Err(st) => return session_fonts_fail(st),
    };
    let in_wchars = match read_guest_u32(font_path_wchars) {
        Ok(v) => v,
        Err(st) => return session_fonts_fail(st),
    };

    if u64::from(in_files) * 8 > u64::from(u32::MAX)
        || u64::from(in_wchars) * 2 > u64::from(u32::MAX)
    {
        return session_fonts_fail(STATUS_INTEGER_OVERFLOW);
    }

    let query_only = in_files == 0;
    if query_only && (!font_files.is_null() || !font_paths.is_null() || in_wchars != 0) {
        return session_fonts_fail(STATUS_INVALID_PARAMETER);
    }

    if !guest::valid(font_file_count as usize, 4, true)
        || !guest::valid(font_path_wchars as usize, 4, true)
    {
        return session_fonts_fail(STATUS_ACCESS_VIOLATION);
    }
    // Each returned handle must remain recoverable by the caller even when
    // the buffers are unaligned. Reject aliases before opening any files.
    let ranges = [
        (font_file_count as usize, 4),
        (font_path_wchars as usize, 4),
        (font_files as usize, in_files as usize * 8),
        (font_paths as usize, in_wchars as usize * 2),
    ];
    for (i, &(start, len)) in ranges.iter().enumerate() {
        if len != 0 && ranges[..i].iter().any(|&(other, n)| {
            n != 0 && start < other.saturating_add(n) && other < start.saturating_add(len)
        }) {
            return session_fonts_fail(STATUS_INVALID_PARAMETER);
        }
    }
    if let Err(st) = validate_session_fonts_process(h_process) {
        return session_fonts_fail(st);
    }

    // Collect distinct file-backed registered session fonts (skipping memory-only
    // registrations with empty paths, matching win32kfull 0x1c01ed0f9).
    let mut seen_paths = HashSet::<String>::new();
    let mut wide_paths = Vec::<Vec<u16>>::new();
    let mut total_wchars: u32 = 0;

    for info in gdi32::registered_font_infos() {
        if info.is_memory || info.path.is_empty() {
            continue;
        }
        if !seen_paths.insert(info.path.to_ascii_lowercase()) {
            continue;
        }
        let wide: Vec<u16> = info.path.encode_utf16().chain([0]).collect();
        let Some(len_u32) = u32::try_from(wide.len()).ok() else {
            return session_fonts_fail(STATUS_INTEGER_OVERFLOW);
        };
        let Some(next_total) = total_wchars.checked_add(len_u32) else {
            return session_fonts_fail(STATUS_INTEGER_OVERFLOW);
        };
        total_wchars = next_total;
        wide_paths.push(wide);
    }

    let Some(total_files) = u32::try_from(wide_paths.len()).ok() else {
        return session_fonts_fail(STATUS_INTEGER_OVERFLOW);
    };

    if query_only {
        if let Err(st) = write_guest_u32(font_file_count, total_files)
            .and_then(|()| write_guest_u32(font_path_wchars, total_wchars))
        {
            return session_fonts_fail(st);
        }
        teb::set_last_error(saved_error);
        return STATUS_SUCCESS;
    }

    if total_files > in_files || total_wchars > in_wchars {
        if let Err(st) = write_guest_u32(font_file_count, total_files)
            .and_then(|()| write_guest_u32(font_path_wchars, total_wchars))
        {
            return session_fonts_fail(st);
        }
        return session_fonts_fail(STATUS_BUFFER_TOO_SMALL);
    }

    let handle_cap_bytes = (in_files as usize) * std::mem::size_of::<HANDLE>();
    if font_files.is_null() || !guest::valid(font_files as usize, handle_cap_bytes, true) {
        return session_fonts_fail(STATUS_ACCESS_VIOLATION);
    }
    let path_cap_bytes = (in_wchars as usize) * std::mem::size_of::<u16>();
    if path_cap_bytes > 0
        && (font_paths.is_null() || !guest::valid(font_paths as usize, path_cap_bytes, true))
    {
        return session_fonts_fail(STATUS_ACCESS_VIOLATION);
    }

    let mut opened = Vec::<HANDLE>::new();
    if opened.try_reserve_exact(wide_paths.len()).is_err() {
        return session_fonts_fail(STATUS_NO_MEMORY);
    }
    for wide in &wide_paths {
        let h = file::CreateFileW(
            wide.as_ptr(),
            FILE_GENERIC_READ,
            FILE_SHARE_ALL,
            null_mut(),
            OPEN_EXISTING,
            FILE_ATTRIBUTE_NORMAL,
            null_mut(),
        );
        if h.is_null() || h == INVALID_HANDLE_VALUE {
            for prev in opened {
                let _ = threads::CloseHandle(prev);
            }
            return session_fonts_fail(STATUS_OBJECT_NAME_NOT_FOUND);
        }
        opened.push(h);
    }

    let mut handle_bytes = Vec::<u8>::new();
    if handle_bytes
        .try_reserve_exact(opened.len() * std::mem::size_of::<HANDLE>())
        .is_err()
    {
        for h in opened {
            let _ = threads::CloseHandle(h);
        }
        return session_fonts_fail(STATUS_NO_MEMORY);
    }
    for &h in &opened {
        handle_bytes.extend_from_slice(&(h as usize).to_le_bytes());
    }

    let mut path_bytes = Vec::<u8>::new();
    if path_bytes
        .try_reserve_exact((total_wchars as usize) * 2)
        .is_err()
    {
        for h in opened {
            let _ = threads::CloseHandle(h);
        }
        return session_fonts_fail(STATUS_NO_MEMORY);
    }
    for wide in &wide_paths {
        for &u in wide {
            path_bytes.extend_from_slice(&u.to_le_bytes());
        }
    }

    let write_res = write_guest_u32(font_file_count, total_files)
        .and_then(|()| write_guest_u32(font_path_wchars, total_wchars))
        .and_then(|()| {
            if handle_bytes.is_empty() {
                Ok(())
            } else {
                memory::write_guest_io_bytes(font_files.cast::<u8>(), &handle_bytes)
                    .map_err(|_| STATUS_ACCESS_VIOLATION)
            }
        })
        .and_then(|()| {
            if path_bytes.is_empty() {
                Ok(())
            } else {
                memory::write_guest_io_bytes(font_paths.cast::<u8>(), &path_bytes)
                    .map_err(|_| STATUS_ACCESS_VIOLATION)
            }
        });

    if let Err(st) = write_res {
        for h in opened {
            let _ = threads::CloseHandle(h);
        }
        return session_fonts_fail(st);
    }

    teb::set_last_error(saved_error);
    STATUS_SUCCESS
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::win32u::{
        NtGdiDDCCIGetCapabilitiesStringLength, NtGdiDestroyPhysicalMonitor,
        NtGdiGetPhysicalMonitorDescription, NtUserGetDisplayConfigBufferSizes,
        NtUserQueryDisplayConfig,
    };
    use crate::types::TRUE;
    use std::ptr::null;

    const QDC_ONLY_ACTIVE_PATHS: u32 = 2;
    const FR_PRIVATE: u32 = 0x10;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const GENERIC_WRITE: u32 = 0x4000_0000;
    const CREATE_ALWAYS: u32 = 2;

    fn extract_real_sfnt_bytes() -> Vec<u8> {
        unsafe {
            let dc = gdi32::CreateCompatibleDC(0);
            assert_ne!(dc, 0);
            let mut info = [24u32, 0, 0, 0, 0, 0];
            assert_eq!(gdi32::GetFontRealizationInfo(dc, info.as_mut_ptr()), TRUE);
            let mut header = [0u64; 128];
            assert_eq!(
                gdi32::GetFontFileInfo(info[3], 0, header.as_mut_ptr().cast(), 1024, null_mut()),
                TRUE
            );
            let len = header[1] as usize;
            assert!(len >= 16);
            let mut data = vec![0u8; len];
            assert_eq!(
                gdi32::GetFontFileData(info[3], 0, 0, data.as_mut_ptr(), len),
                TRUE
            );
            assert_eq!(gdi32::DeleteDC(dc), TRUE);
            data
        }
    }

    #[test]
    fn physical_monitor_from_target_validates_luid_target_and_interoperates() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        let d = display::build_displays(
            &[
                display::ScreenDesc {
                    id: 9661,
                    frame_pt: (0.0, 0.0, 1920.0, 1080.0),
                    visible_pt: (0.0, 0.0, 1920.0, 1040.0),
                    backing_scale: 1.0,
                    refresh_hz: 60,
                    name: "Gdi66 Primary".into(),
                },
                display::ScreenDesc {
                    id: 9662,
                    frame_pt: (1920.0, 0.0, 1280.0, 720.0),
                    visible_pt: (1920.0, 0.0, 1280.0, 700.0),
                    backing_scale: 1.0,
                    refresh_hz: 60,
                    name: "Gdi66 Secondary".into(),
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
            assert_eq!(np, 2);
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
            let luid = paths.as_ptr().add(20).cast::<u64>().read_unaligned();
            let target0 = paths.as_ptr().add(28).cast::<u32>().read_unaligned();
            let target1 = paths.as_ptr().add(72 + 28).cast::<u32>().read_unaligned();
            assert_ne!(luid, 0);
            assert_eq!((target0, target1), (0, 1));

            teb::set_last_error(0x1357_2468);
            assert_eq!(
                NtGdiGetPhysicalMonitorFromTarget(luid, target0, null_mut()),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtGdiGetPhysicalMonitorFromTarget(luid, target0, 1usize as *mut HANDLE),
                STATUS_INVALID_PARAMETER
            );
            let mut out: HANDLE = null_mut();
            assert_eq!(
                NtGdiGetPhysicalMonitorFromTarget(0, target0, &mut out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtGdiGetPhysicalMonitorFromTarget(luid ^ 0x55AA_1234, target0, &mut out),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                NtGdiGetPhysicalMonitorFromTarget(luid, 99, &mut out),
                STATUS_GRAPHICS_INVALID_VIDEO_PRESENT_TARGET
            );
            assert!(out.is_null());
            assert_eq!(teb::last_error(), 0x1357_2468);

            // Unaligned output buffer with guard bytes for target 0 and target 1.
            for target in [target0, target1] {
                let mut raw = [0xa5u8; 16];
                let slot = raw.as_mut_ptr().add(1).cast::<HANDLE>();
                assert_eq!(
                    NtGdiGetPhysicalMonitorFromTarget(luid, target, slot),
                    STATUS_SUCCESS
                );
                assert_eq!(teb::last_error(), 0x1357_2468);
                assert_eq!(raw[0], 0xa5);
                assert_eq!(raw[9], 0xa5);
                let hmon = slot.read_unaligned();
                assert!(!hmon.is_null());

                let mut desc = [0u16; 128];
                assert_eq!(
                    NtGdiGetPhysicalMonitorDescription(hmon, 128, desc.as_mut_ptr()),
                    STATUS_SUCCESS
                );
                assert_ne!(desc[0], 0);

                let mut cap_len = 0u32;
                assert_eq!(
                    NtGdiDDCCIGetCapabilitiesStringLength(hmon, &mut cap_len),
                    STATUS_SUCCESS
                );
                assert!(cap_len > 0);

                assert_eq!(NtGdiDestroyPhysicalMonitor(hmon), STATUS_SUCCESS);
                assert_eq!(NtGdiDestroyPhysicalMonitor(hmon), STATUS_INVALID_HANDLE);
                assert_eq!(
                    NtGdiGetPhysicalMonitorDescription(hmon, 128, desc.as_mut_ptr()),
                    STATUS_INVALID_HANDLE
                );
            }
        });
    }

    #[test]
    fn process_session_fonts_validates_params_access_and_roundtrips_real_font_file() {
        let _guard = crate::user32::TEST_SERIAL
            .lock()
            .unwrap_or_else(|e| e.into_inner());
        unsafe {
            // Parameter, overflow, and access validation.
            let mut count = 0u32;
            let mut wchars = 0u32;
            assert_eq!(
                NtGdiGetProcessSessionFonts(
                    handles::CURRENT_PROCESS,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    &mut wchars,
                ),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            assert_eq!(
                NtGdiGetProcessSessionFonts(
                    handles::CURRENT_PROCESS,
                    null_mut(),
                    &mut count,
                    null_mut(),
                    null_mut(),
                ),
                STATUS_ACCESS_VIOLATION
            );
            assert_eq!(teb::last_error(), err::ERROR_NOACCESS);

            count = 0x2000_0000;
            wchars = 0;
            assert_eq!(
                NtGdiGetProcessSessionFonts(
                    handles::CURRENT_PROCESS,
                    null_mut(),
                    &mut count,
                    null_mut(),
                    &mut wchars,
                ),
                STATUS_INTEGER_OVERFLOW
            );
            count = 0;
            wchars = 0x8000_0000;
            assert_eq!(
                NtGdiGetProcessSessionFonts(
                    handles::CURRENT_PROCESS,
                    null_mut(),
                    &mut count,
                    null_mut(),
                    &mut wchars,
                ),
                STATUS_INTEGER_OVERFLOW
            );

            // Query-only mode rejects non-NULL buffers or non-zero wchars.
            let mut dummy_h: HANDLE = null_mut();
            let mut dummy_w: u16 = 0;
            count = 0;
            wchars = 0;
            assert_eq!(
                NtGdiGetProcessSessionFonts(
                    handles::CURRENT_PROCESS,
                    &mut dummy_h,
                    &mut count,
                    null_mut(),
                    &mut wchars,
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(teb::last_error(), err::ERROR_INVALID_PARAMETER);

            assert_eq!(
                NtGdiGetProcessSessionFonts(
                    handles::CURRENT_PROCESS,
                    null_mut(),
                    &mut count,
                    &mut dummy_w,
                    &mut wchars,
                ),
                STATUS_INVALID_PARAMETER
            );
            wchars = 1;
            assert_eq!(
                NtGdiGetProcessSessionFonts(
                    handles::CURRENT_PROCESS,
                    null_mut(),
                    &mut count,
                    null_mut(),
                    &mut wchars,
                ),
                STATUS_INVALID_PARAMETER
            );

            // Process handle validation: NULL, invalid, non-process, missing PROCESS_DUP_HANDLE.
            count = 0;
            wchars = 0;
            assert_eq!(
                NtGdiGetProcessSessionFonts(null_mut(), null_mut(), &mut count, null_mut(), &mut wchars),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                NtGdiGetProcessSessionFonts(
                    0xDEADusize as HANDLE,
                    null_mut(),
                    &mut count,
                    null_mut(),
                    &mut wchars,
                ),
                STATUS_INVALID_HANDLE
            );
            let ev = threads::CreateEventW(null_mut(), 1, 0, null());
            assert!(!ev.is_null());
            assert_eq!(
                NtGdiGetProcessSessionFonts(ev, null_mut(), &mut count, null_mut(), &mut wchars),
                STATUS_OBJECT_TYPE_MISMATCH
            );
            assert_eq!(threads::CloseHandle(ev), TRUE);

            let pid = process::GetCurrentProcessId();
            let limited_proc = process::OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, FALSE, pid);
            assert!(!limited_proc.is_null());
            assert_eq!(
                NtGdiGetProcessSessionFonts(
                    limited_proc,
                    null_mut(),
                    &mut count,
                    null_mut(),
                    &mut wchars,
                ),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(teb::last_error(), err::ERROR_ACCESS_DENIED);
            assert_eq!(threads::CloseHandle(limited_proc), TRUE);

            // Baseline query preserves LastError.
            teb::set_last_error(0x3141_5926);
            let (mut base_files, mut base_wchars) = (0u32, 0u32);
            assert_eq!(
                NtGdiGetProcessSessionFonts(
                    handles::CURRENT_PROCESS,
                    null_mut(),
                    &mut base_files,
                    null_mut(),
                    &mut base_wchars,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(teb::last_error(), 0x3141_5926);

            // Memory-only font is excluded from session font files.
            let sfnt = extract_real_sfnt_bytes();
            let mut mem_faces = 0u32;
            let mem_handle =
                gdi32::AddFontMemResourceEx(sfnt.as_ptr(), sfnt.len() as u32, null(), &mut mem_faces);
            assert_ne!(mem_handle, 0);
            let (mut after_mem_files, mut after_mem_wchars) = (0u32, 0u32);
            assert_eq!(
                NtGdiGetProcessSessionFonts(
                    handles::CURRENT_PROCESS,
                    null_mut(),
                    &mut after_mem_files,
                    null_mut(),
                    &mut after_mem_wchars,
                ),
                STATUS_SUCCESS
            );
            assert_eq!((after_mem_files, after_mem_wchars), (base_files, base_wchars));
            assert_eq!(gdi32::RemoveFontMemResourceEx(mem_handle), TRUE);

            let _mount = crate::path::tests::temp_mount(r"C:\SessionFonts");
            let temp_dir = "C:\\SessionFonts\\";
            let file_name = format!("gdi66_unit_{pid}.ttf");
            let full_win_path = format!("{temp_dir}{file_name}");
            let full_wide: Vec<u16> = full_win_path.encode_utf16().chain([0]).collect();

            let fh = file::CreateFileW(
                full_wide.as_ptr(),
                GENERIC_WRITE,
                0,
                null_mut(),
                CREATE_ALWAYS,
                FILE_ATTRIBUTE_NORMAL,
                null_mut(),
            );
            assert_ne!(fh, INVALID_HANDLE_VALUE);
            let mut written = 0u32;
            assert_eq!(
                file::WriteFile(fh, sfnt.as_ptr().cast(), sfnt.len() as u32, &mut written, null_mut()),
                TRUE
            );
            assert_eq!(written as usize, sfnt.len());
            assert_eq!(threads::CloseHandle(fh), TRUE);

            let added = gdi32::AddFontResourceExW(full_wide.as_ptr(), FR_PRIVATE, null());
            assert!(added > 0);

            // Unaligned query-only call reports the newly added font file.
            let mut raw_c = [0x5au8; 8];
            let mut raw_w = [0x5au8; 8];
            let unaligned_c = raw_c.as_mut_ptr().add(1).cast::<u32>();
            let unaligned_w = raw_w.as_mut_ptr().add(1).cast::<u32>();
            unaligned_c.write_unaligned(0);
            unaligned_w.write_unaligned(0);
            teb::set_last_error(0x2718_2818);
            assert_eq!(
                NtGdiGetProcessSessionFonts(
                    handles::CURRENT_PROCESS,
                    null_mut(),
                    unaligned_c,
                    null_mut(),
                    unaligned_w,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(teb::last_error(), 0x2718_2818);
            assert_eq!((raw_c[0], raw_c[5], raw_w[0], raw_w[5]), (0x5a, 0x5a, 0x5a, 0x5a));
            let needed_files = unaligned_c.read_unaligned();
            let needed_wchars = unaligned_w.read_unaligned();
            assert_eq!(needed_files, base_files + 1);
            assert!(needed_wchars > base_wchars);

            // Short path buffer -> STATUS_BUFFER_TOO_SMALL and updates both counts.
            let mut handles_buf = vec![null_mut(); needed_files as usize];
            let mut paths_buf = vec![0u16; needed_wchars as usize];
            let mut short_files = needed_files;
            let mut short_wchars = needed_wchars - 1;
            assert_eq!(
                NtGdiGetProcessSessionFonts(
                    handles::CURRENT_PROCESS,
                    handles_buf.as_mut_ptr(),
                    &mut short_files,
                    paths_buf.as_mut_ptr(),
                    &mut short_wchars,
                ),
                STATUS_BUFFER_TOO_SMALL
            );
            assert_eq!(teb::last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            assert_eq!((short_files, short_wchars), (needed_files, needed_wchars));

            // Full fill using OpenProcess(PROCESS_DUP_HANDLE) succeeds and returns a readable handle.
            let dup_proc = process::OpenProcess(PROCESS_DUP_HANDLE, FALSE, pid);
            assert!(!dup_proc.is_null());
            let mut got_files = needed_files;
            let mut got_wchars = needed_wchars;
            teb::set_last_error(0x1122_3344);
            assert_eq!(
                NtGdiGetProcessSessionFonts(
                    dup_proc,
                    handles_buf.as_mut_ptr(),
                    &mut got_files,
                    paths_buf.as_mut_ptr(),
                    &mut got_wchars,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(teb::last_error(), 0x1122_3344);
            assert_eq!((got_files, got_wchars), (needed_files, needed_wchars));
            assert_eq!(threads::CloseHandle(dup_proc), TRUE);

            // Parse concatenated NUL-terminated UTF-16 paths and find our font.
            let mut found_idx = None;
            let mut cursor = 0usize;
            let needle_lower = file_name.to_ascii_lowercase();
            for i in 0..got_files as usize {
                let nul = paths_buf[cursor..got_wchars as usize]
                    .iter()
                    .position(|&c| c == 0)
                    .expect("NUL-terminated font path");
                let path_str = String::from_utf16_lossy(&paths_buf[cursor..cursor + nul]);
                cursor += nul + 1;
                if path_str.to_ascii_lowercase().ends_with(&needle_lower) {
                    found_idx = Some(i);
                }
            }
            assert_eq!(cursor, got_wchars as usize);
            let idx = found_idx.expect("registered font file present in session fonts");
            let font_h = handles_buf[idx];
            assert!(!font_h.is_null() && font_h != INVALID_HANDLE_VALUE);

            let mut basic = [0u8; OBJECT_BASIC_INFO_SIZE];
            assert_eq!(
                ntdll::NtQueryObject(
                    font_h,
                    0,
                    basic.as_mut_ptr(),
                    OBJECT_BASIC_INFO_SIZE as u32,
                    null_mut(),
                ),
                STATUS_SUCCESS
            );
            let granted = u32::from_le_bytes([basic[4], basic[5], basic[6], basic[7]]);
            assert_eq!(granted, FILE_GENERIC_READ);

            assert_eq!(file::GetFileSize(font_h, null_mut()) as usize, sfnt.len());
            let mut probe = [0u8; 16];
            let mut read = 0u32;
            assert_eq!(
                file::ReadFile(font_h, probe.as_mut_ptr().cast(), 16, &mut read, null_mut()),
                TRUE
            );
            assert_eq!(read, 16);
            assert_eq!(&probe[..], &sfnt[..16]);

            for h in handles_buf {
                assert_eq!(threads::CloseHandle(h), TRUE);
            }
            assert_eq!(gdi32::RemoveFontResourceExW(full_wide.as_ptr(), FR_PRIVATE, null()), TRUE);
            assert_eq!(file::DeleteFileW(full_wide.as_ptr()), TRUE);

            // Count returns to baseline after removal.
            let (mut final_files, mut final_wchars) = (0u32, 0u32);
            assert_eq!(
                NtGdiGetProcessSessionFonts(
                    handles::CURRENT_PROCESS,
                    null_mut(),
                    &mut final_files,
                    null_mut(),
                    &mut final_wchars,
                ),
                STATUS_SUCCESS
            );
            assert_eq!((final_files, final_wchars), (base_files, base_wchars));
        }
    }
}
