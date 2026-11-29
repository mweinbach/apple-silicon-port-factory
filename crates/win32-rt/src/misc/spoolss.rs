//! spoolss.dll: Windows Print Spooler Service router and heap helper API.
//!
//! Ported from Wine 11.23 dlls/spoolss/ (LGPL-2.1-or-later).

use crate::misc::localspl;
use crate::misc::winspool_drv::{self, devmode::*, state::*};
use crate::strings::{read_wide_z_opt, to_wide_z, write_wide_z};
use crate::teb::set_last_error;
use crate::types::*;
use std::ffi::c_void;
use std::sync::atomic::{AtomicBool, Ordering};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

static ROUTER_INIT: AtomicBool = AtomicBool::new(false);

// ---------------------------------------------------------------------------
// Spooler heap & string allocation helpers
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn DllAllocSplMem(size: u32) -> LPVOID {
    crate::heap::alloc(size as usize, true)
}

pub unsafe extern "win64" fn DllFreeSplMem(mem: *mut u8) -> BOOL {
    if !mem.is_null() {
        crate::heap::free(mem as LPVOID);
    }
    TRUE
}

pub unsafe extern "win64" fn ReallocSplMem(old: LPVOID, old_size: u32, new_size: u32) -> LPVOID {
    let mem = crate::heap::alloc(new_size as usize, true);
    if mem.is_null() {
        return std::ptr::null_mut();
    }
    if !old.is_null() {
        let copy_len = (old_size as usize).min(new_size as usize);
        if copy_len > 0 {
            std::ptr::copy_nonoverlapping(old as *const u8, mem as *mut u8, copy_len);
        }
        crate::heap::free(old);
    }
    mem
}

pub unsafe extern "win64" fn AllocSplStr(pwstr: LPCWSTR) -> LPWSTR {
    let Some(s) = read_wide_z_opt(pwstr, 65536) else {
        return std::ptr::null_mut();
    };
    let units = to_wide_z(&s);
    let mem = crate::heap::alloc(units.len() * 2, false) as *mut u16;
    if mem.is_null() {
        return std::ptr::null_mut();
    }
    for (i, &u) in units.iter().enumerate() {
        std::ptr::write_unaligned(mem.add(i), u);
    }
    mem
}

pub unsafe extern "win64" fn DllFreeSplStr(pwstr: LPWSTR) -> BOOL {
    if !pwstr.is_null() {
        crate::heap::free(pwstr as LPVOID);
    }
    TRUE
}

pub unsafe extern "win64" fn ReallocSplStr(pp_str: *mut LPWSTR, new_str: LPCWSTR) -> BOOL {
    if pp_str.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let old = std::ptr::read_unaligned(pp_str);
    let dup = if new_str.is_null() {
        std::ptr::null_mut()
    } else {
        let s = AllocSplStr(new_str);
        if s.is_null() {
            return FALSE;
        }
        s
    };
    if !old.is_null() {
        DllFreeSplStr(old);
    }
    std::ptr::write_unaligned(pp_str, dup);
    TRUE
}

pub unsafe extern "win64" fn MIDL_user_allocate1(size: usize) -> LPVOID {
    crate::heap::alloc(size, true)
}

pub unsafe extern "win64" fn MIDL_user_free1(ptr: LPVOID) {
    if !ptr.is_null() {
        crate::heap::free(ptr);
    }
}

/// Packs NUL-terminated wide strings into the tail of a buffer and stores their
/// pointers at `dest_struct + offsets[i]`. Returns the updated end pointer.
pub unsafe extern "win64" fn PackStrings(
    p_source: *const LPCWSTR,
    p_dest: *mut u8,
    dest_offsets: *const u32,
    mut p_end: *mut u8,
) -> *mut u8 {
    if p_source.is_null() || p_dest.is_null() || dest_offsets.is_null() || p_end.is_null() {
        return p_end;
    }
    let mut i = 0usize;
    loop {
        let off = std::ptr::read_unaligned(dest_offsets.add(i));
        if off == u32::MAX {
            break;
        }
        let src_ptr = std::ptr::read_unaligned(p_source.add(i));
        if src_ptr.is_null() {
            std::ptr::write_unaligned(p_dest.add(off as usize) as *mut usize, 0);
        } else {
            let s = crate::strings::read_wide_z(src_ptr, 65536);
            let units = to_wide_z(&s);
            let bytes = units.len() * 2;
            p_end = p_end.sub(bytes);
            for (k, &u) in units.iter().enumerate() {
                std::ptr::write_unaligned((p_end as *mut u16).add(k), u);
            }
            std::ptr::write_unaligned(p_dest.add(off as usize) as *mut usize, p_end as usize);
        }
        i += 1;
    }
    p_end
}

pub unsafe extern "win64" fn UpdateBufferSize(
    _h_printer: HANDLE,
    _cmd: u32,
    _buf: *mut u8,
    _cb_buf: u32,
    _cb_needed: u32,
) -> BOOL {
    TRUE
}

// ---------------------------------------------------------------------------
// Initialization, Router, Machine Names, Security, Registry Formatting
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn InitializeRouter() -> BOOL {
    ROUTER_INIT.store(true, Ordering::Release);
    TRUE
}

pub unsafe extern "win64" fn SpoolerInit() -> BOOL {
    ROUTER_INIT.store(true, Ordering::Release);
    winspool_drv::SpoolerInit()
}

pub unsafe extern "win64" fn SpoolerHasInitialized() -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn WaitForSpoolerInitialization() -> BOOL {
    ROUTER_INIT.store(true, Ordering::Release);
    TRUE
}

pub unsafe extern "win64" fn SplStartPhase2Init() -> BOOL {
    ROUTER_INIT.store(true, Ordering::Release);
    TRUE
}

pub unsafe extern "win64" fn SplIsUpgrade() -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn IsLocalCall() -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn IsNamedPipeRpcCall() -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn RevertToPrinterSelf() -> HANDLE {
    0xDEAD_0947usize as HANDLE
}

pub unsafe extern "win64" fn ImpersonatePrinterClient(_token: HANDLE) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn GetClientUserHandle(_flags: u32) -> HANDLE {
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn SplInitializeWinSpoolDrv(table: *mut *mut c_void) -> BOOL {
    if table.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let fns: [*mut c_void; 9] = [
        winspool_drv::OpenPrinterW as *mut c_void,
        winspool_drv::ClosePrinter as *mut c_void,
        winspool_drv::SpoolerDevQueryPrintW as *mut c_void,
        winspool_drv::SpoolerPrinterEvent as *mut c_void,
        winspool_drv::DocumentPropertiesW as *mut c_void,
        winspool_drv::LoadPrinterDriver as *mut c_void,
        winspool_drv::RefCntLoadDriver as *mut c_void,
        winspool_drv::RefCntUnloadDriver as *mut c_void,
        winspool_drv::ForceUnloadDriver as *mut c_void,
    ];
    for (i, &p) in fns.iter().enumerate() {
        let addr = p as usize;
        crate::register_native_va(addr as u64, addr);
        std::ptr::write_unaligned(table.add(i), p);
    }
    TRUE
}

pub unsafe extern "win64" fn BuildOtherNamesFromMachineName(
    pp_names: *mut *mut LPWSTR,
    p_count: *mut u32,
) -> BOOL {
    if pp_names.is_null() || p_count.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let names = [
        String::new(),
        local_computer_name(),
        "127.0.0.1".to_string(),
        "::1".to_string(),
    ];
    let arr = DllAllocSplMem((names.len() * std::mem::size_of::<LPWSTR>()) as u32) as *mut LPWSTR;
    if arr.is_null() {
        std::ptr::write_unaligned(pp_names, std::ptr::null_mut());
        std::ptr::write_unaligned(p_count, 0);
        return FALSE;
    }
    for (i, n) in names.iter().enumerate() {
        let w = to_wide_z(n);
        let s = AllocSplStr(w.as_ptr());
        std::ptr::write_unaligned(arr.add(i), s);
    }
    std::ptr::write_unaligned(pp_names, arr);
    std::ptr::write_unaligned(p_count, names.len() as u32);
    TRUE
}

pub unsafe extern "win64" fn FreeOtherNames(names: *mut LPWSTR, count: u32) {
    if names.is_null() {
        return;
    }
    for i in 0..(count as usize) {
        let s = std::ptr::read_unaligned(names.add(i));
        if !s.is_null() {
            DllFreeSplStr(s);
        }
    }
    DllFreeSplMem(names as *mut u8);
}

pub unsafe extern "win64" fn GetNetworkId(
    _h_key: HANDLE,
    p_buf: LPWSTR,
    cch_buf: u32,
) -> u32 {
    let host = local_computer_name();
    let needed = (host.encode_utf16().count() + 1) as u32;
    if p_buf.is_null() || cch_buf < needed {
        return err::ERROR_INSUFFICIENT_BUFFER;
    }
    write_wide_z(p_buf, cch_buf as usize, &host);
    err::ERROR_SUCCESS
}

/// Replaces `\` with `,` so printer UNC names can be stored as registry key names.
pub unsafe extern "win64" fn FormatPrinterForRegistryKey(
    source: LPCWSTR,
    dest: LPWSTR,
    cch_dest: u32,
) -> BOOL {
    let Some(s) = read_wide_z_opt(source, 4096) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let formatted: String = s.chars().map(|c| if c == '\\' { ',' } else { c }).collect();
    let needed = formatted.encode_utf16().count() + 1;
    if dest.is_null() || (cch_dest as usize) < needed {
        set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    write_wide_z(dest, cch_dest as usize, &formatted);
    TRUE
}

/// Replaces `,` with `\` (inverse of `FormatPrinterForRegistryKey`).
pub unsafe extern "win64" fn FormatRegistryKeyForPrinter(
    source: LPCWSTR,
    dest: LPWSTR,
    cch_dest: u32,
) -> BOOL {
    let Some(s) = read_wide_z_opt(source, 4096) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let formatted: String = s.chars().map(|c| if c == ',' { '\\' } else { c }).collect();
    let needed = formatted.encode_utf16().count() + 1;
    if dest.is_null() || (cch_dest as usize) < needed {
        set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    write_wide_z(dest, cch_dest as usize, &formatted);
    TRUE
}

// ---------------------------------------------------------------------------
// Notification helpers
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn RouterAllocPrinterNotifyInfo(
    count: u32,
) -> *mut PRINTER_NOTIFY_INFO {
    let extra_elems = count.saturating_sub(1) as usize;
    let Some(extra) = extra_elems.checked_mul(std::mem::size_of::<PRINTER_NOTIFY_INFO_DATA>())
    else {
        set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return std::ptr::null_mut();
    };
    let Some(total) = std::mem::size_of::<PRINTER_NOTIFY_INFO>().checked_add(extra) else {
        set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return std::ptr::null_mut();
    };
    let Ok(total_u32) = u32::try_from(total) else {
        set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return std::ptr::null_mut();
    };
    let p = DllAllocSplMem(total_u32) as *mut PRINTER_NOTIFY_INFO;
    if !p.is_null() {
        std::ptr::write_unaligned(p as *mut u32, 2); // Version = 2
    }
    p
}

pub unsafe extern "win64" fn RouterFreePrinterNotifyInfo(info: *mut PRINTER_NOTIFY_INFO) -> BOOL {
    if !info.is_null() {
        DllFreeSplMem(info as *mut u8);
    }
    TRUE
}

pub unsafe extern "win64" fn SpoolerFreePrinterNotifyInfo(info: *mut PRINTER_NOTIFY_INFO) {
    RouterFreePrinterNotifyInfo(info);
}

pub unsafe extern "win64" fn AppendPrinterNotifyInfoData(
    dest: *mut PRINTER_NOTIFY_INFO,
    src: *const PRINTER_NOTIFY_INFO_DATA,
    _flags: u32,
) -> BOOL {
    if dest.is_null() || src.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let count = std::ptr::read_unaligned((dest as *const u8).add(8) as *const u32);
    let Some(next_count) = count.checked_add(1) else {
        set_last_error(err::ERROR_NOT_ENOUGH_MEMORY);
        return FALSE;
    };
    let data = std::ptr::read_unaligned(src);
    let base = (dest as *mut u8).add(std::mem::offset_of!(PRINTER_NOTIFY_INFO, aData))
        as *mut PRINTER_NOTIFY_INFO_DATA;
    std::ptr::write_unaligned(base.add(count as usize), data);
    std::ptr::write_unaligned((dest as *mut u8).add(8) as *mut u32, next_count);
    TRUE
}

pub unsafe extern "win64" fn SpoolerFindFirstPrinterChangeNotification(
    printer: HANDLE,
    flags: u32,
    options: u32,
    ph_event: *mut HANDLE,
    notify_options: LPVOID,
    _reserved: LPVOID,
) -> BOOL {
    let h = winspool_drv::FindFirstPrinterChangeNotification(printer, flags, options, notify_options);
    if h == INVALID_HANDLE_VALUE {
        return FALSE;
    }
    if !ph_event.is_null() {
        std::ptr::write_unaligned(ph_event, h);
    }
    TRUE
}

pub unsafe extern "win64" fn SpoolerFindNextPrinterChangeNotification(
    h_change: HANDLE,
    p_change: *mut u32,
    _reserved: LPVOID,
    pp_info: *mut LPVOID,
) -> BOOL {
    winspool_drv::FindNextPrinterChangeNotification(h_change, p_change, std::ptr::null_mut(), pp_info)
}

pub unsafe extern "win64" fn SpoolerFindClosePrinterChangeNotification(h_change: HANDLE) -> BOOL {
    winspool_drv::FindClosePrinterChangeNotification(h_change)
}

pub unsafe extern "win64" fn RouterFindFirstPrinterChangeNotification(
    printer: HANDLE,
    flags: u32,
    options: u32,
    _h_notify: HANDLE,
    notify_options: LPVOID,
) -> BOOL {
    let h = winspool_drv::FindFirstPrinterChangeNotification(printer, flags, options, notify_options);
    if h == INVALID_HANDLE_VALUE {
        FALSE
    } else {
        winspool_drv::FindClosePrinterChangeNotification(h);
        TRUE
    }
}

pub unsafe extern "win64" fn RouterFindNextPrinterChangeNotification(
    h_change: HANDLE,
    p_change: *mut u32,
    notify_options: LPVOID,
    pp_info: *mut LPVOID,
) -> BOOL {
    winspool_drv::FindNextPrinterChangeNotification(h_change, p_change, notify_options, pp_info)
}

pub unsafe extern "win64" fn RouterRefreshPrinterChangeNotification(
    _printer: HANDLE,
    _color: u32,
    _options: LPVOID,
    pp_info: *mut LPVOID,
) -> BOOL {
    if !pp_info.is_null() {
        std::ptr::write_unaligned(pp_info, RouterAllocPrinterNotifyInfo(0) as LPVOID);
    }
    TRUE
}

pub unsafe extern "win64" fn RouterReplyPrinter(
    _h_notify: HANDLE,
    _notification: u32,
    _cb_buf: u32,
    _p_buf: *mut u8,
    _color: u32,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn CallRouterFindFirstPrinterChangeNotification(
    printer: HANDLE,
    flags: u32,
    options: u32,
    h_notify: HANDLE,
    reserved: LPVOID,
) -> u32 {
    if RouterFindFirstPrinterChangeNotification(printer, flags, options, h_notify, reserved) != FALSE {
        err::ERROR_SUCCESS
    } else {
        crate::teb::last_error()
    }
}

pub unsafe extern "win64" fn ProvidorFindFirstPrinterChangeNotification(
    printer: HANDLE,
    flags: u32,
    options: u32,
    h_notify: HANDLE,
    pv0: LPVOID,
    _pv1: LPVOID,
) -> BOOL {
    RouterFindFirstPrinterChangeNotification(printer, flags, options, h_notify, pv0)
}

pub unsafe extern "win64" fn ProvidorFindClosePrinterChangeNotification(h_change: HANDLE) -> BOOL {
    winspool_drv::FindClosePrinterChangeNotification(h_change)
}

pub unsafe extern "win64" fn RemoteFindFirstPrinterChangeNotification(
    _printer: HANDLE,
    _flags: u32,
    _options: u32,
    _local_machine: LPWSTR,
    _printer_local: u32,
    _cb_buf: u32,
    _p_buf: *mut u8,
) -> BOOL {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn ReplyOpenPrinter(
    _printer: HANDLE,
    ph_notify: *mut HANDLE,
    _ty: u32,
    _cb_buf: u32,
    _p_buf: *mut u8,
) -> BOOL {
    if !ph_notify.is_null() {
        std::ptr::write_unaligned(ph_notify, std::ptr::null_mut());
    }
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn ReplyClosePrinter(_h_notify: HANDLE) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn ReplyPrinterChangeNotification(
    _h_notify: HANDLE,
    _flags: u32,
    pdw_result: *mut u32,
    _info: LPVOID,
) -> BOOL {
    if !pdw_result.is_null() {
        std::ptr::write_unaligned(pdw_result, 0);
    }
    TRUE
}

pub unsafe extern "win64" fn PartialReplyPrinterChangeNotification(
    _h_notify: HANDLE,
    _data: *const PRINTER_NOTIFY_INFO_DATA,
) -> BOOL {
    TRUE
}

// ---------------------------------------------------------------------------
// Router-forwarded W-APIs (delegating directly to winspool_drv / localspl)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn OpenPrinterW(
    name: LPWSTR,
    ph_printer: *mut HANDLE,
    defaults: *mut PRINTER_DEFAULTSW,
) -> BOOL {
    winspool_drv::OpenPrinterW(name, ph_printer, defaults)
}

pub unsafe extern "win64" fn OpenPrinterExW(
    name: LPWSTR,
    ph_printer: *mut HANDLE,
    defaults: *mut PRINTER_DEFAULTSW,
    _client: *mut u8,
    _level: u32,
) -> BOOL {
    winspool_drv::OpenPrinterW(name, ph_printer, defaults)
}

pub unsafe extern "win64" fn OpenPrinterPortW(
    name: LPWSTR,
    ph_printer: *mut HANDLE,
    defaults: *mut PRINTER_DEFAULTSW,
) -> BOOL {
    winspool_drv::OpenPrinterW(name, ph_printer, defaults)
}

pub unsafe extern "win64" fn ClosePrinter(printer: HANDLE) -> BOOL {
    winspool_drv::ClosePrinter(printer)
}

pub unsafe extern "win64" fn ResetPrinterW(printer: HANDLE, defaults: *mut PRINTER_DEFAULTSW) -> BOOL {
    winspool_drv::ResetPrinterW(printer, defaults)
}

pub unsafe extern "win64" fn AddPrinterW(name: LPWSTR, level: u32, p_printer: *mut u8) -> HANDLE {
    winspool_drv::AddPrinterW(name, level, p_printer)
}

pub unsafe extern "win64" fn AddPrinterExW(
    name: LPWSTR,
    level: u32,
    p_printer: *mut u8,
    _client: *mut u8,
    _client_level: u32,
) -> HANDLE {
    winspool_drv::AddPrinterW(name, level, p_printer)
}

pub unsafe extern "win64" fn DeletePrinter(printer: HANDLE) -> BOOL {
    winspool_drv::DeletePrinter(printer)
}

pub unsafe extern "win64" fn GetPrinterW(
    printer: HANDLE,
    level: u32,
    p_printer: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
) -> BOOL {
    winspool_drv::GetPrinterW(printer, level, p_printer, cb_buf, pcb_needed)
}

pub unsafe extern "win64" fn SetPrinterW(
    printer: HANDLE,
    level: u32,
    p_printer: *mut u8,
    command: u32,
) -> BOOL {
    winspool_drv::SetPrinterW(printer, level, p_printer, command)
}

pub unsafe extern "win64" fn EnumPrintersW(
    flags: u32,
    name: LPWSTR,
    level: u32,
    p_printers: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
) -> BOOL {
    winspool_drv::EnumPrintersW(flags, name, level, p_printers, cb_buf, pcb_needed, pc_returned)
}

pub unsafe extern "win64" fn AddMonitorW(name: LPWSTR, level: u32, p_monitors: *mut u8) -> BOOL {
    winspool_drv::AddMonitorW(name, level, p_monitors)
}

pub unsafe extern "win64" fn DeleteMonitorW(
    name: LPWSTR,
    env: LPWSTR,
    monitor_name: LPWSTR,
) -> BOOL {
    winspool_drv::DeleteMonitorW(name, env, monitor_name)
}

pub unsafe extern "win64" fn EnumMonitorsW(
    name: LPWSTR,
    level: u32,
    p_monitors: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
) -> BOOL {
    winspool_drv::EnumMonitorsW(name, level, p_monitors, cb_buf, pcb_needed, pc_returned)
}

pub unsafe extern "win64" fn EnumPortsW(
    name: LPWSTR,
    level: u32,
    p_ports: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
) -> BOOL {
    winspool_drv::EnumPortsW(name, level, p_ports, cb_buf, pcb_needed, pc_returned)
}

pub unsafe extern "win64" fn AddPortW(name: LPWSTR, hwnd: HWND, monitor_name: LPWSTR) -> BOOL {
    winspool_drv::AddPortW(name, hwnd, monitor_name)
}

pub unsafe extern "win64" fn AddPortExW(
    name: LPWSTR,
    level: u32,
    buffer: *mut u8,
    monitor_name: LPWSTR,
) -> BOOL {
    winspool_drv::AddPortExW(name, level, buffer, monitor_name)
}

pub unsafe extern "win64" fn ConfigurePortW(name: LPWSTR, hwnd: HWND, port_name: LPWSTR) -> BOOL {
    winspool_drv::ConfigurePortW(name, hwnd, port_name)
}

pub unsafe extern "win64" fn DeletePortW(name: LPWSTR, hwnd: HWND, port_name: LPWSTR) -> BOOL {
    winspool_drv::DeletePortW(name, hwnd, port_name)
}

pub unsafe extern "win64" fn SetPortW(
    name: LPWSTR,
    port_name: LPWSTR,
    level: u32,
    port_info: *mut u8,
) -> BOOL {
    winspool_drv::SetPortW(name, port_name, level, port_info)
}

pub unsafe extern "win64" fn AddFormW(printer: HANDLE, level: u32, p_form: *mut u8) -> BOOL {
    winspool_drv::AddFormW(printer, level, p_form)
}

pub unsafe extern "win64" fn DeleteFormW(printer: HANDLE, name: LPWSTR) -> BOOL {
    winspool_drv::DeleteFormW(printer, name)
}

pub unsafe extern "win64" fn GetFormW(
    printer: HANDLE,
    name: LPWSTR,
    level: u32,
    p_form: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
) -> BOOL {
    winspool_drv::GetFormW(printer, name, level, p_form, cb_buf, pcb_needed)
}

pub unsafe extern "win64" fn SetFormW(
    printer: HANDLE,
    name: LPWSTR,
    level: u32,
    p_form: *mut u8,
) -> BOOL {
    winspool_drv::SetFormW(printer, name, level, p_form)
}

pub unsafe extern "win64" fn EnumFormsW(
    printer: HANDLE,
    level: u32,
    p_form: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
) -> BOOL {
    winspool_drv::EnumFormsW(printer, level, p_form, cb_buf, pcb_needed, pc_returned)
}

pub unsafe extern "win64" fn AddPrinterDriverW(name: LPWSTR, level: u32, info: *mut u8) -> BOOL {
    winspool_drv::AddPrinterDriverW(name, level, info)
}

pub unsafe extern "win64" fn AddPrinterDriverExW(
    name: LPWSTR,
    level: u32,
    info: *mut u8,
    flags: u32,
) -> BOOL {
    winspool_drv::AddPrinterDriverExW(name, level, info, flags)
}

pub unsafe extern "win64" fn DeletePrinterDriverW(
    name: LPWSTR,
    env: LPWSTR,
    driver_name: LPWSTR,
) -> BOOL {
    winspool_drv::DeletePrinterDriverW(name, env, driver_name)
}

pub unsafe extern "win64" fn DeletePrinterDriverExW(
    name: LPWSTR,
    env: LPWSTR,
    driver_name: LPWSTR,
    delete_flag: u32,
    version_flag: u32,
) -> BOOL {
    winspool_drv::DeletePrinterDriverExW(name, env, driver_name, delete_flag, version_flag)
}

pub unsafe extern "win64" fn EnumPrinterDriversW(
    name: LPWSTR,
    env: LPWSTR,
    level: u32,
    info: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
) -> BOOL {
    winspool_drv::EnumPrinterDriversW(name, env, level, info, cb_buf, pcb_needed, pc_returned)
}

pub unsafe extern "win64" fn GetPrinterDriverW(
    printer: HANDLE,
    env: LPWSTR,
    level: u32,
    info: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
) -> BOOL {
    winspool_drv::GetPrinterDriverW(printer, env, level, info, cb_buf, pcb_needed)
}

pub unsafe extern "win64" fn OldGetPrinterDriverW(
    printer: HANDLE,
    env: LPWSTR,
    level: u32,
    info: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
) -> BOOL {
    winspool_drv::GetPrinterDriverW(printer, env, level, info, cb_buf, pcb_needed)
}

pub unsafe extern "win64" fn GetPrinterDriverExW(
    printer: HANDLE,
    env: LPWSTR,
    level: u32,
    info: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    client_major: u32,
    client_minor: u32,
    server_major: *mut u32,
    server_minor: *mut u32,
) -> BOOL {
    localspl::SplGetPrinterDriverEx(
        printer,
        env,
        level,
        info,
        cb_buf,
        pcb_needed,
        client_major,
        client_minor,
        server_major,
        server_minor,
    )
}

pub unsafe extern "win64" fn GetPrinterDriverDirectoryW(
    name: LPWSTR,
    env: LPWSTR,
    level: u32,
    dir: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
) -> BOOL {
    winspool_drv::GetPrinterDriverDirectoryW(name, env, level, dir, cb_buf, pcb_needed)
}

pub unsafe extern "win64" fn AddPrintProcessorW(
    name: LPWSTR,
    env: LPWSTR,
    path_name: LPWSTR,
    proc_name: LPWSTR,
) -> BOOL {
    winspool_drv::AddPrintProcessorW(name, env, path_name, proc_name)
}

pub unsafe extern "win64" fn DeletePrintProcessorW(
    name: LPWSTR,
    env: LPWSTR,
    proc_name: LPWSTR,
) -> BOOL {
    winspool_drv::DeletePrintProcessorW(name, env, proc_name)
}

pub unsafe extern "win64" fn EnumPrintProcessorsW(
    name: LPWSTR,
    env: LPWSTR,
    level: u32,
    info: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
) -> BOOL {
    winspool_drv::EnumPrintProcessorsW(name, env, level, info, cb_buf, pcb_needed, pc_returned)
}

pub unsafe extern "win64" fn GetPrintProcessorDirectoryW(
    name: LPWSTR,
    env: LPWSTR,
    level: u32,
    dir: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
) -> BOOL {
    winspool_drv::GetPrintProcessorDirectoryW(name, env, level, dir, cb_buf, pcb_needed)
}

pub unsafe extern "win64" fn EnumPrintProcessorDatatypesW(
    name: LPWSTR,
    proc_name: LPWSTR,
    level: u32,
    datatypes: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
) -> BOOL {
    winspool_drv::EnumPrintProcessorDatatypesW(
        name,
        proc_name,
        level,
        datatypes,
        cb_buf,
        pcb_needed,
        pc_returned,
    )
}

pub unsafe extern "win64" fn AddPrintProvidorW(name: LPWSTR, level: u32, info: *mut u8) -> BOOL {
    winspool_drv::AddPrintProvidorW(name, level, info)
}

pub unsafe extern "win64" fn DeletePrintProvidorW(
    name: LPWSTR,
    env: LPWSTR,
    prov_name: LPWSTR,
) -> BOOL {
    winspool_drv::DeletePrintProvidorW(name, env, prov_name)
}

pub unsafe extern "win64" fn AddPrinterConnectionW(name: LPWSTR) -> BOOL {
    winspool_drv::AddPrinterConnectionW(name)
}

pub unsafe extern "win64" fn DeletePrinterConnectionW(name: LPWSTR) -> BOOL {
    winspool_drv::DeletePrinterConnectionW(name)
}

pub unsafe extern "win64" fn AddPerMachineConnectionW(
    server: LPCWSTR,
    printer: LPCWSTR,
    print_server: LPCWSTR,
    provider: LPCWSTR,
) -> BOOL {
    winspool_drv::AddPerMachineConnectionW(server, printer, print_server, provider)
}

pub unsafe extern "win64" fn DeletePerMachineConnectionW(
    server: LPCWSTR,
    printer: LPCWSTR,
) -> BOOL {
    winspool_drv::DeletePerMachineConnectionW(server, printer)
}

pub unsafe extern "win64" fn EnumPerMachineConnectionsW(
    server: LPCWSTR,
    buf: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
) -> BOOL {
    winspool_drv::EnumPerMachineConnectionsW(server, buf, cb_buf, pcb_needed, pc_returned)
}

pub unsafe extern "win64" fn StartDocPrinterW(printer: HANDLE, level: u32, doc_info: *mut u8) -> u32 {
    winspool_drv::StartDocPrinterW(printer, level, doc_info)
}

pub unsafe extern "win64" fn EndDocPrinter(printer: HANDLE) -> BOOL {
    winspool_drv::EndDocPrinter(printer)
}

pub unsafe extern "win64" fn StartPagePrinter(printer: HANDLE) -> BOOL {
    winspool_drv::StartPagePrinter(printer)
}

pub unsafe extern "win64" fn EndPagePrinter(printer: HANDLE) -> BOOL {
    winspool_drv::EndPagePrinter(printer)
}

pub unsafe extern "win64" fn WritePrinter(
    printer: HANDLE,
    buf: LPVOID,
    cb_buf: u32,
    pc_written: *mut u32,
) -> BOOL {
    winspool_drv::WritePrinter(printer, buf, cb_buf, pc_written)
}

pub unsafe extern "win64" fn ReadPrinter(
    printer: HANDLE,
    buf: LPVOID,
    cb_buf: u32,
    p_read: *mut u32,
) -> BOOL {
    winspool_drv::ReadPrinter(printer, buf, cb_buf, p_read)
}

pub unsafe extern "win64" fn FlushPrinter(
    printer: HANDLE,
    buf: *mut u8,
    cb_buf: u32,
    pc_written: *mut u32,
    _sleep_ms: u32,
) -> BOOL {
    winspool_drv::WritePrinter(printer, buf as LPVOID, cb_buf, pc_written)
}

pub unsafe extern "win64" fn AbortPrinter(printer: HANDLE) -> BOOL {
    winspool_drv::AbortPrinter(printer)
}

pub unsafe extern "win64" fn AddJobW(
    printer: HANDLE,
    level: u32,
    data: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
) -> BOOL {
    winspool_drv::AddJobW(printer, level, data, cb_buf, pcb_needed)
}

pub unsafe extern "win64" fn ScheduleJob(printer: HANDLE, job_id: u32) -> BOOL {
    winspool_drv::ScheduleJob(printer, job_id)
}

pub unsafe extern "win64" fn GetJobW(
    printer: HANDLE,
    job_id: u32,
    level: u32,
    p_job: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
) -> BOOL {
    winspool_drv::GetJobW(printer, job_id, level, p_job, cb_buf, pcb_needed)
}

pub unsafe extern "win64" fn SetJobW(
    printer: HANDLE,
    job_id: u32,
    level: u32,
    p_job: *mut u8,
    command: u32,
) -> BOOL {
    winspool_drv::SetJobW(printer, job_id, level, p_job, command)
}

pub unsafe extern "win64" fn EnumJobsW(
    printer: HANDLE,
    first_job: u32,
    no_jobs: u32,
    level: u32,
    p_job: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
) -> BOOL {
    winspool_drv::EnumJobsW(printer, first_job, no_jobs, level, p_job, cb_buf, pcb_needed, pc_returned)
}

pub unsafe extern "win64" fn GetJobAttributes(
    _printer_name: LPWSTR,
    _devmode: *mut DEVMODEW,
    attr_info: *mut u8,
) -> BOOL {
    if !attr_info.is_null() {
        // ATTRIBUTE_INFO_1 is 20 bytes; zero it safely if provided
        std::ptr::write_bytes(attr_info, 0, 20);
    }
    TRUE
}

pub unsafe extern "win64" fn SeekPrinter(
    printer: HANDLE,
    distance: i64,
    new_pos: *mut i64,
    move_method: u32,
    b_write: BOOL,
) -> BOOL {
    winspool_drv::SeekPrinter(printer, distance, new_pos, move_method, b_write)
}

pub unsafe extern "win64" fn GetPrinterDataW(
    printer: HANDLE,
    value_name: LPWSTR,
    p_type: *mut u32,
    p_data: *mut u8,
    n_size: u32,
    pcb_needed: *mut u32,
) -> u32 {
    winspool_drv::GetPrinterDataW(printer, value_name, p_type, p_data, n_size, pcb_needed)
}

pub unsafe extern "win64" fn GetPrinterDataExW(
    printer: HANDLE,
    key_name: LPCWSTR,
    value_name: LPCWSTR,
    p_type: *mut u32,
    p_data: *mut u8,
    n_size: u32,
    pcb_needed: *mut u32,
) -> u32 {
    winspool_drv::GetPrinterDataExW(printer, key_name, value_name, p_type, p_data, n_size, pcb_needed)
}

pub unsafe extern "win64" fn SetPrinterDataW(
    printer: HANDLE,
    value_name: LPWSTR,
    ty: u32,
    p_data: *mut u8,
    cb_data: u32,
) -> u32 {
    winspool_drv::SetPrinterDataW(printer, value_name, ty, p_data, cb_data)
}

pub unsafe extern "win64" fn SetPrinterDataExW(
    printer: HANDLE,
    key_name: LPCWSTR,
    value_name: LPCWSTR,
    ty: u32,
    p_data: *mut u8,
    cb_data: u32,
) -> u32 {
    winspool_drv::SetPrinterDataExW(printer, key_name, value_name, ty, p_data, cb_data)
}

pub unsafe extern "win64" fn DeletePrinterDataW(printer: HANDLE, value_name: LPWSTR) -> u32 {
    let key = to_wide_z("PrinterDriverData");
    winspool_drv::DeletePrinterDataExW(printer, key.as_ptr(), value_name)
}

pub unsafe extern "win64" fn DeletePrinterDataExW(
    printer: HANDLE,
    key_name: LPCWSTR,
    value_name: LPCWSTR,
) -> u32 {
    winspool_drv::DeletePrinterDataExW(printer, key_name, value_name)
}

pub unsafe extern "win64" fn DeletePrinterKeyW(printer: HANDLE, key_name: LPCWSTR) -> u32 {
    localspl::SplDeletePrinterKey(printer, key_name)
}

pub unsafe extern "win64" fn EnumPrinterDataW(
    printer: HANDLE,
    index: u32,
    value_name: LPWSTR,
    cb_value_name: u32,
    pcb_value_name: *mut u32,
    p_type: *mut u32,
    p_data: *mut u8,
    cb_data: u32,
    pcb_data: *mut u32,
) -> u32 {
    winspool_drv::EnumPrinterDataW(
        printer,
        index,
        value_name,
        cb_value_name,
        pcb_value_name,
        p_type,
        p_data,
        cb_data,
        pcb_data,
    )
}

pub unsafe extern "win64" fn EnumPrinterDataExW(
    printer: HANDLE,
    key_name: LPCWSTR,
    p_enum: *mut u8,
    cb_enum: u32,
    pcb_enum: *mut u32,
    pn_enum: *mut u32,
) -> u32 {
    winspool_drv::EnumPrinterDataExW(printer, key_name, p_enum, cb_enum, pcb_enum, pn_enum)
}

pub unsafe extern "win64" fn EnumPrinterKeyW(
    printer: HANDLE,
    key_name: LPCWSTR,
    subkey: LPWSTR,
    cb_subkey: u32,
    pcb_subkey: *mut u32,
) -> u32 {
    winspool_drv::EnumPrinterKeyW(printer, key_name, subkey, cb_subkey, pcb_subkey)
}

pub unsafe extern "win64" fn XcvDataW(
    h_xcv: HANDLE,
    data_name: LPCWSTR,
    input_data: *mut u8,
    cb_input: u32,
    output_data: *mut u8,
    cb_output: u32,
    pcb_needed: *mut u32,
    pdw_status: *mut u32,
) -> BOOL {
    winspool_drv::XcvDataW(
        h_xcv,
        data_name,
        input_data,
        cb_input,
        output_data,
        cb_output,
        pcb_needed,
        pdw_status,
    )
}

pub unsafe extern "win64" fn CreatePrinterIC(printer: HANDLE, devmode: *mut DEVMODEW) -> HANDLE {
    winspool_drv::CreatePrinterIC(printer, devmode)
}

pub unsafe extern "win64" fn DeletePrinterIC(h_ic: HANDLE) -> BOOL {
    winspool_drv::DeletePrinterIC(h_ic)
}

pub unsafe extern "win64" fn PlayGdiScriptOnPrinterIC(
    h_ic: HANDLE,
    p_in: *mut u8,
    c_in: u32,
    p_out: *mut u8,
    c_out: u32,
    ul: u32,
) -> BOOL {
    winspool_drv::PlayGdiScriptOnPrinterIC(h_ic, p_in, c_in, p_out, c_out, ul)
}

pub unsafe extern "win64" fn WaitForPrinterChange(printer: HANDLE, flags: u32) -> u32 {
    winspool_drv::WaitForPrinterChange(printer, flags)
}

pub unsafe extern "win64" fn FindClosePrinterChangeNotification(h_change: HANDLE) -> BOOL {
    winspool_drv::FindClosePrinterChangeNotification(h_change)
}

pub unsafe extern "win64" fn PrinterMessageBoxW(
    printer: HANDLE,
    error: u32,
    hwnd: HWND,
    text: LPWSTR,
    caption: LPWSTR,
    ty: u32,
) -> u32 {
    winspool_drv::PrinterMessageBoxW(printer, error, hwnd, text, caption, ty)
}

pub unsafe extern "win64" fn ClusterSplOpen(
    server: LPCWSTR,
    resource: LPCWSTR,
    ph_spooler: *mut HANDLE,
    name: LPCWSTR,
    address: LPCWSTR,
) -> BOOL {
    winspool_drv::ClusterSplOpen(server, resource, ph_spooler, name, address)
}

pub unsafe extern "win64" fn ClusterSplClose(h_spooler: HANDLE) -> BOOL {
    winspool_drv::ClusterSplClose(h_spooler)
}

pub unsafe extern "win64" fn ClusterSplIsAlive(h_spooler: HANDLE) -> BOOL {
    winspool_drv::ClusterSplIsAlive(h_spooler)
}

pub unsafe extern "win64" fn SplReadPrinter(
    printer: HANDLE,
    pp_buf: *mut *mut u8,
    cb_buf: u32,
) -> BOOL {
    winspool_drv::SplReadPrinter(printer, pp_buf, cb_buf)
}

pub unsafe extern "win64" fn SetAllocFailCount(
    printer: HANDLE,
    fail_count: u32,
    alloc_count: u32,
    flags: u32,
    reserved: u32,
) -> u32 {
    winspool_drv::SetAllocFailCount(printer, fail_count, alloc_count, flags, reserved)
}

// ---------------------------------------------------------------------------
// Remaining spoolss.spec exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CallDrvDevModeConversion(
    _printer_name: LPWSTR,
    _in_dm: *mut DEVMODEW,
    _out_dm: *mut DEVMODEW,
    _cb_out: *mut u32,
    _flags: u32,
) -> BOOL {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn LoadDriver(_driver_file: LPWSTR) -> HMODULE {
    set_last_error(err::ERROR_MOD_NOT_FOUND);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn LoadDriverFiletoConvertDevmode(_driver_file: LPWSTR) -> HMODULE {
    set_last_error(err::ERROR_MOD_NOT_FOUND);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn UnloadDriver(_hmod: HMODULE) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn UnloadDriverFile(_hmod: HMODULE) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn SplDriverUnloadComplete(_driver_file: LPWSTR) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn MarshallDownStructure(
    _p_struct: *mut u8,
    _p_offsets: *const u32,
    _cb_size: u32,
    _flags: u32,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn MarshallUpStructure(
    _cb_size: u32,
    _p_struct: *mut u8,
    _p_offsets: *const u32,
    _flags: u32,
    _b_read: BOOL,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn PrinterHandleRundown(printer: HANDLE) {
    let _ = winspool_drv::ClosePrinter(printer);
}

pub unsafe extern "win64" fn SplCloseSpoolFileHandle(_printer: HANDLE) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn SplCommitSpoolData(_printer: HANDLE, _cb_commit: u32) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn SplGetSpoolFileInfo(
    _printer: HANDLE,
    _p_dir: *mut LPWSTR,
    ph_file: *mut HANDLE,
    _h_spooler_proc: HANDLE,
    _h_app_proc: HANDLE,
) -> BOOL {
    if !ph_file.is_null() {
        std::ptr::write_unaligned(ph_file, INVALID_HANDLE_VALUE);
    }
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn SplProcessPnPEvent(_event: u32, _data: LPVOID, _reserved: LPVOID) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn SplRegisterForDeviceEvents(
    _printer: HANDLE,
    _flags: u32,
    _cb: LPVOID,
) -> HANDLE {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn SplUnregisterForDeviceEvents(_h_reg: HANDLE) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn UpdatePrinterRegAll(
    _printer: HANDLE,
    _key: LPCWSTR,
    _value: LPCWSTR,
    _save: BOOL,
) -> u32 {
    err::ERROR_SUCCESS
}

pub unsafe extern "win64" fn UpdatePrinterRegUser(
    _h_key: HANDLE,
    _subkey: LPCWSTR,
    _printer_name: LPCWSTR,
    _flags: u32,
) -> u32 {
    err::ERROR_SUCCESS
}

pub unsafe extern "win64" fn bGetDevModePerUser(
    _h_key: HANDLE,
    _printer_name: LPCWSTR,
    pp_dm: *mut *mut DEVMODEW,
) -> BOOL {
    if !pp_dm.is_null() {
        std::ptr::write_unaligned(pp_dm, std::ptr::null_mut());
    }
    FALSE
}

pub unsafe extern "win64" fn bSetDevModePerUser(
    _h_key: HANDLE,
    _printer_name: LPCWSTR,
    _p_dm: *const DEVMODEW,
) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn DbgGetPointers() -> LPVOID {
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn pszDbgAllocMsgA(_fmt: LPCSTR) -> LPSTR {
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn vDbgLogError(_a: u32, _b: u32, _c: u32, _d: LPCSTR, _e: u32, _f: LPCSTR) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::read_wide_z;

    #[test]
    fn spoolss_heap_strings_and_winspool_table() {
        unsafe {
            assert_eq!(InitializeRouter(), TRUE);
            assert_eq!(SpoolerHasInitialized(), TRUE);
            assert_eq!(IsLocalCall(), TRUE);
            assert_eq!(SplIsUpgrade(), FALSE);

            let mem = DllAllocSplMem(64) as *mut u8;
            assert!(!mem.is_null());
            assert_eq!(std::ptr::read_unaligned(mem), 0);
            std::ptr::write_unaligned(mem, 0xAB);
            let mem2 = ReallocSplMem(mem as LPVOID, 64, 128) as *mut u8;
            assert!(!mem2.is_null());
            assert_eq!(std::ptr::read_unaligned(mem2), 0xAB);
            assert_eq!(DllFreeSplMem(mem2), TRUE);

            let src = to_wide_z("SpoolerString");
            let dup = AllocSplStr(src.as_ptr());
            assert!(!dup.is_null());
            assert_eq!(read_wide_z(dup, 64), "SpoolerString");
            assert_eq!(DllFreeSplStr(dup), TRUE);

            // SplInitializeWinSpoolDrv populates 9 non-null callable pointers matching winspool_drv
            let mut tbl: [*mut c_void; 9] = [std::ptr::null_mut(); 9];
            assert_eq!(SplInitializeWinSpoolDrv(tbl.as_mut_ptr()), TRUE);
            for slot in &tbl {
                assert!(!slot.is_null());
            }
            let force_unload: unsafe extern "win64" fn(LPCWSTR) -> BOOL =
                std::mem::transmute(tbl[8]);
            assert_eq!(force_unload(std::ptr::null()), TRUE);
        }
    }

    #[test]
    fn spoolss_other_names_and_registry_formatting() {
        unsafe {
            let mut names: *mut LPWSTR = std::ptr::null_mut();
            let mut count = 0u32;
            assert_eq!(BuildOtherNamesFromMachineName(&mut names, &mut count), TRUE);
            assert!(count >= 3);
            assert!(!names.is_null());
            let first = std::ptr::read_unaligned(names);
            assert_eq!(read_wide_z(first, 64), "");
            FreeOtherNames(names, count);

            let unc = to_wide_z(r"\\server\MyPrinter");
            let mut reg_key = [0u16; 64];
            assert_eq!(FormatPrinterForRegistryKey(unc.as_ptr(), reg_key.as_mut_ptr(), 64), TRUE);
            assert_eq!(read_wide_z(reg_key.as_ptr(), 64), ",,server,MyPrinter");
            let mut back = [0u16; 64];
            assert_eq!(FormatRegistryKeyForPrinter(reg_key.as_ptr(), back.as_mut_ptr(), 64), TRUE);
            assert_eq!(read_wide_z(back.as_ptr(), 64), r"\\server\MyPrinter");
        }
    }

    #[test]
    fn spoolss_notify_info_win64_layout_and_overflow_guard() {
        unsafe {
            assert_eq!(std::mem::size_of::<PRINTER_NOTIFY_INFO_DATA>(), 32);
            assert_eq!(std::mem::size_of::<PRINTER_NOTIFY_INFO>(), 48);

            // Overflowing count must fail cleanly instead of wrapping allocation size.
            assert!(RouterAllocPrinterNotifyInfo(u32::MAX).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_ENOUGH_MEMORY);
            assert!(RouterAllocPrinterNotifyInfo(0x1000_0000).is_null());
            assert_eq!(crate::teb::last_error(), err::ERROR_NOT_ENOUGH_MEMORY);

            let info = RouterAllocPrinterNotifyInfo(2);
            assert!(!info.is_null());
            assert_eq!(std::ptr::read_unaligned(info as *const u32), 2); // Version

            let sentinel_ptr = 0x1234_5678_9ABC_DEF0usize as *mut c_void;
            let item0 = PRINTER_NOTIFY_INFO_DATA {
                Type: 0,
                Field: 1,
                Reserved: 0,
                Id: 10,
                NotifyData: PRINTER_NOTIFY_INFO_DATA_UNION {
                    Data: PRINTER_NOTIFY_INFO_DATA_DATA {
                        cbBuf: 0x44,
                        pBuf: sentinel_ptr,
                    },
                },
            };
            let item1 = PRINTER_NOTIFY_INFO_DATA {
                Type: 1,
                Field: 2,
                Reserved: 0,
                Id: 20,
                NotifyData: PRINTER_NOTIFY_INFO_DATA_UNION { adwData: [0xAABB_CCDD, 0x1122_3344] },
            };

            assert_eq!(AppendPrinterNotifyInfoData(info, &item0, 0), TRUE);
            assert_eq!(AppendPrinterNotifyInfoData(info, &item1, 0), TRUE);
            assert_eq!(std::ptr::read_unaligned((info as *const u8).add(8) as *const u32), 2);

            // Verify raw Win64 offsets: aData[0] at +16 (cbBuf at +32, pBuf at +40), aData[1] at +48.
            let raw = info as *const u8;
            assert_eq!(std::ptr::read_unaligned(raw.add(16 + 8) as *const u32), 10);
            assert_eq!(std::ptr::read_unaligned(raw.add(16 + 16) as *const u32), 0x44);
            assert_eq!(
                std::ptr::read_unaligned(raw.add(16 + 24) as *const *mut c_void),
                sentinel_ptr
            );
            assert_eq!(std::ptr::read_unaligned(raw.add(48 + 8) as *const u32), 20);
            assert_eq!(std::ptr::read_unaligned(raw.add(48 + 16) as *const u32), 0xAABB_CCDD);
            assert_eq!(std::ptr::read_unaligned(raw.add(48 + 20) as *const u32), 0x1122_3344);

            assert_eq!(RouterFreePrinterNotifyInfo(info), TRUE);
        }
    }
}
