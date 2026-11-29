//! printui.dll: Printer User Interface command-line and folder entry points
//! (`PrintUIEntryW`, `ConstructPrinterFriendlyName`, `DocumentPropertiesWrap`).
//!
//! Ported from Wine 11.23 dlls/printui/ (LGPL-2.1-or-later).

use crate::misc::winspool_drv::{self, devmode::DEVMODEW, state::*};
use crate::strings::{read_wide_z_opt, to_wide_z, write_wide_z};
use crate::teb::set_last_error;
use crate::types::*;
use std::collections::HashMap;
use std::ffi::c_void;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

const CLASS_E_CLASSNOTAVAILABLE: HRESULT = 0x8004_0111u32 as i32;

const OPTION_CHARS: &[char] = &['a', 'b', 'c', 'f', 'h', 'j', 'l', 'm', 'n', 't', 'r', 'v'];
const FLAG_CHARS: &[char] = &['q', 'w', 'y', 'z', 'Z'];
const TWO_CHAR_CMDS: &[char] = &['d', 'g', 'i', 'S', 'X'];

#[derive(Debug, Default)]
struct ParsedPrintUiCmd {
    options: HashMap<char, String>,
    flags: Vec<char>,
    command: Option<char>,
    subcommand: Option<char>,
    extra_args: Vec<String>,
}

fn split_win_args(cmd: &str) -> Vec<String> {
    let mut args = Vec::new();
    let mut cur = String::new();
    let mut in_quotes = false;
    let mut chars = cmd.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '"' => in_quotes = !in_quotes,
            ' ' | '\t' if !in_quotes => {
                if !cur.is_empty() {
                    args.push(std::mem::take(&mut cur));
                }
            }
            _ => cur.push(c),
        }
    }
    if !cur.is_empty() {
        args.push(cur);
    }
    args
}

fn parse_printui_cmdline(cmd: &str) -> Result<ParsedPrintUiCmd, ()> {
    let args = split_win_args(cmd);
    let mut out = ParsedPrintUiCmd::default();
    let mut idx = 0usize;

    while idx < args.len() {
        let tok = &args[idx];
        idx += 1;
        if tok.starts_with('@') {
            return Err(());
        }
        if let Some(rest) = tok.strip_prefix('/') {
            let mut chars = rest.chars();
            while let Some(c) = chars.next() {
                if OPTION_CHARS.contains(&c) {
                    let tail: String = chars.collect();
                    let val = if !tail.is_empty() {
                        tail
                    } else if idx < args.len() {
                        let v = args[idx].clone();
                        idx += 1;
                        v
                    } else {
                        String::new()
                    };
                    out.options.insert(c, val);
                    break;
                } else if FLAG_CHARS.contains(&c) {
                    if !out.flags.contains(&c) {
                        out.flags.push(c);
                    }
                    if c == 'y' && out.command.is_none() {
                        out.command = Some('y');
                    }
                } else {
                    out.command = Some(c);
                    out.subcommand = None;
                    if c == '?' {
                        return Ok(out);
                    }
                    if TWO_CHAR_CMDS.contains(&c) {
                        if let Some(sub) = chars.next() {
                            out.subcommand = Some(sub);
                        }
                    }
                }
            }
        } else if matches!(out.command, Some('S') | Some('X')) {
            out.extra_args.push(tok.clone());
            out.extra_args.extend(args[idx..].iter().cloned());
            return Ok(out);
        } else {
            return Err(());
        }
    }
    Ok(out)
}

pub unsafe extern "win64" fn PrintUIEntryW(
    _hwnd: HWND,
    _hinst: HINSTANCE,
    command: LPCWSTR,
    _cmd_show: u32,
) {
    let Some(cmd_str) = read_wide_z_opt(command, 8192).filter(|s| !s.is_empty()) else {
        return;
    };
    let Ok(parsed) = parse_printui_cmdline(&cmd_str) else {
        return;
    };
    let printer_name = parsed.options.get(&'n').cloned();

    match (parsed.command, parsed.subcommand) {
        (Some('y'), _) => {
            if let Some(name) = printer_name {
                let w = to_wide_z(&name);
                winspool_drv::SetDefaultPrinterW(w.as_ptr());
            }
        }
        (Some('d'), Some('l')) => {
            if let Some(name) = printer_name {
                let mut w = to_wide_z(&name);
                let mut h: HANDLE = std::ptr::null_mut();
                if winspool_drv::OpenPrinterW(w.as_mut_ptr(), &mut h, std::ptr::null_mut()) != FALSE {
                    winspool_drv::DeletePrinter(h);
                    winspool_drv::ClosePrinter(h);
                }
            }
        }
        _ => {}
    }
}

pub unsafe extern "win64" fn ConstructPrinterFriendlyName(
    printer_name: LPCWSTR,
    friendly_buf: LPWSTR,
    pcch_buf: *mut u32,
) -> BOOL {
    if pcch_buf.is_null() {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let Some(raw) = read_wide_z_opt(printer_name, 1024).filter(|s| !s.is_empty()) else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let friendly = if let Some(rest) = raw.strip_prefix(r"\\") {
        if let Some((server, share)) = rest.split_once('\\') {
            format!("{share} on {server}")
        } else {
            raw
        }
    } else {
        raw
    };
    let needed = (friendly.encode_utf16().count() + 1) as u32;
    let cap = std::ptr::read_unaligned(pcch_buf);
    std::ptr::write_unaligned(pcch_buf, needed);
    if friendly_buf.is_null() || cap < needed {
        set_last_error(err::ERROR_INSUFFICIENT_BUFFER);
        return FALSE;
    }
    write_wide_z(friendly_buf, cap as usize, &friendly);
    TRUE
}

pub unsafe extern "win64" fn DocumentPropertiesWrap(
    hwnd: HWND,
    printer: HANDLE,
    device_name: LPWSTR,
    dm_out: *mut DEVMODEW,
    dm_in: *mut DEVMODEW,
    mode: u32,
    _flags: u32,
) -> LONG {
    winspool_drv::DocumentPropertiesW(hwnd, printer, device_name, dm_out, dm_in, mode)
}

pub unsafe extern "win64" fn bFolderEnumPrinters(
    flags: u32,
    name: LPWSTR,
    level: u32,
    buf: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
    pc_returned: *mut u32,
) -> BOOL {
    winspool_drv::EnumPrintersW(flags, name, level, buf, cb_buf, pcb_needed, pc_returned)
}

pub unsafe extern "win64" fn bFolderGetPrinter(
    printer: HANDLE,
    level: u32,
    buf: *mut u8,
    cb_buf: u32,
    pcb_needed: *mut u32,
) -> BOOL {
    winspool_drv::GetPrinterW(printer, level, buf, cb_buf, pcb_needed)
}

pub unsafe extern "win64" fn bFolderRefresh(_h_folder: HANDLE, _flags: *mut u32) -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn DllCanUnloadNow() -> HRESULT {
    S_OK
}

pub unsafe extern "win64" fn DllGetClassObject(
    _rclsid: *const c_void,
    _riid: *const c_void,
    ppv: *mut LPVOID,
) -> HRESULT {
    if !ppv.is_null() {
        std::ptr::write_unaligned(ppv, std::ptr::null_mut());
    }
    CLASS_E_CLASSNOTAVAILABLE
}

pub unsafe extern "win64" fn ConnectToPrinterDlg(_hwnd: HWND, _flags: u32) -> HANDLE {
    set_last_error(ERROR_CANCELLED);
    std::ptr::null_mut()
}

pub unsafe extern "win64" fn ConnectToPrinterPropertyPage(_hwnd: HWND, _flags: u32) -> BOOL {
    set_last_error(ERROR_CANCELLED);
    FALSE
}

pub unsafe extern "win64" fn PnPInterface(
    _a: u32,
    _b: LPCWSTR,
    _c: LPCWSTR,
    _d: LPVOID,
) -> BOOL {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn PrintNotifyTray_Init() -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn PrintNotifyTray_Exit() -> BOOL {
    TRUE
}

pub unsafe extern "win64" fn PrinterPropPageProvider(
    _info: LPVOID,
    _add_fn: LPVOID,
    _lparam: isize,
) -> BOOL {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn RegisterPrintNotify(_a: LPCWSTR, _b: LPVOID, _c: LPVOID) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn UnregisterPrintNotify(_a: LPCWSTR, _b: LPVOID, _c: LPVOID) -> HRESULT {
    E_NOTIMPL
}

pub unsafe extern "win64" fn ShowErrorMessageHR(
    _hwnd: HWND,
    _hinst: HINSTANCE,
    _title: LPCWSTR,
    _msg: LPCWSTR,
    _hr: HRESULT,
) -> i32 {
    1 // IDOK
}

pub unsafe extern "win64" fn ShowErrorMessageSC(
    _hwnd: HWND,
    _hinst: HINSTANCE,
    _title: LPCWSTR,
    _msg: LPCWSTR,
    _err: u32,
) -> i32 {
    1 // IDOK
}

pub unsafe extern "win64" fn bPrinterSetup(
    _hwnd: HWND,
    _action: u32,
    _cch: u32,
    _buf: LPWSTR,
    _pcch: *mut u32,
    _server: LPCWSTR,
) -> BOOL {
    set_last_error(err::ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn vDocumentDefaults(
    _hwnd: HWND,
    _printer_name: LPCWSTR,
    _cmd_show: i32,
    _lparam: isize,
) {}

pub unsafe extern "win64" fn vPrinterPropPages(
    _hwnd: HWND,
    _printer_name: LPCWSTR,
    _cmd_show: i32,
    _lparam: isize,
) {}

pub unsafe extern "win64" fn vQueueCreate(
    _hwnd: HWND,
    _printer_name: LPCWSTR,
    _cmd_show: i32,
    _lparam: isize,
) {}

pub unsafe extern "win64" fn vServerPropPages(
    _hwnd: HWND,
    _server_name: LPCWSTR,
    _cmd_show: i32,
    _lparam: isize,
) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::read_wide_z;
    use crate::teb::last_error as get_last_error;

    #[test]
    fn printui_parser_friendly_name_and_com() {
        let parsed = parse_printui_cmdline(r#"/y /q /n "Microsoft Print to PDF""#).unwrap();
        assert_eq!(parsed.command, Some('y'));
        assert_eq!(parsed.options.get(&'n').map(|s| s.as_str()), Some("Microsoft Print to PDF"));
        assert!(parsed.flags.contains(&'q'));

        let parsed2 = parse_printui_cmdline(r#"/dl /n "TempPrinter""#).unwrap();
        assert_eq!(parsed2.command, Some('d'));
        assert_eq!(parsed2.subcommand, Some('l'));

        unsafe {
            let unc = to_wide_z(r"\\PrintSrv\LaserJet");
            let mut sz = 0u32;
            assert_eq!(ConstructPrinterFriendlyName(unc.as_ptr(), std::ptr::null_mut(), &mut sz), FALSE);
            assert_eq!(get_last_error(), err::ERROR_INSUFFICIENT_BUFFER);
            let mut buf = vec![0u16; sz as usize];
            assert_eq!(ConstructPrinterFriendlyName(unc.as_ptr(), buf.as_mut_ptr(), &mut sz), TRUE);
            assert_eq!(read_wide_z(buf.as_ptr(), buf.len()), "LaserJet on PrintSrv");

            assert_eq!(DllCanUnloadNow(), S_OK);
            let mut pv: LPVOID = 1usize as LPVOID;
            assert_eq!(
                DllGetClassObject(std::ptr::null(), std::ptr::null(), &mut pv),
                CLASS_E_CLASSNOTAVAILABLE
            );
            assert!(pv.is_null());

            // PrintUIEntryW /y sets default printer without error
            let cmd = to_wide_z(r#"/y /n "Microsoft Print to PDF""#);
            PrintUIEntryW(std::ptr::null_mut(), std::ptr::null_mut(), cmd.as_ptr(), 0);
        }
    }
}
