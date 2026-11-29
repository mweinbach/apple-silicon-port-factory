// Ported from Wine 11.23 dlls/serialui/ (LGPL-2.1-or-later)
//! `serialui.dll`: Serial port configuration UI & default `COMMCONFIG` driver library.
//!
//! Exports all 7 ordinals (`1..=7`) from `serialui.spec`: `EnumPropPages`,
//! `drvCommConfigDialogA/W`, `drvGetDefaultCommConfigA/W`, and
//! `drvSetDefaultCommConfigA/W`. Persists per-port default `DCB` structures in
//! the Win32 registry (`HKLM\System\CurrentControlSet\Services\Class\Ports\<port>`)
//! and falls back to the standard 9600-8-N-1 `PST_RS232` configuration.

#![allow(non_snake_case)]

use crate::advapi32::{
    RegCloseKey, RegCreateKeyExW, RegOpenKeyExW, RegQueryValueExW, RegSetValueExW,
};
use crate::strings;
use crate::types::err::*;
use crate::types::*;
use std::ptr;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (1, "EnumPropPages"),
    (2, "drvCommConfigDialogW"),
    (3, "drvCommConfigDialogA"),
    (4, "drvSetDefaultCommConfigW"),
    (5, "drvSetDefaultCommConfigA"),
    (6, "drvGetDefaultCommConfigW"),
    (7, "drvGetDefaultCommConfigA"),
];

pub const ERROR_BADKEY: DWORD = 1010;
pub const ERROR_CANCELLED: DWORD = 1223;
pub const PST_RS232: DWORD = 1;
pub const NOPARITY: BYTE = 0;
pub const ONESTOPBIT: BYTE = 0;

const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_READ: u32 = 0x0002_0019;
const KEY_WRITE: u32 = 0x0002_0006;
const REG_BINARY: u32 = 3;

const COMM_REG_BASE: &str = "System\\CurrentControlSet\\Services\\Class\\Ports";

/// Win64 ABI `DCB` structure (`winbase.h`, 28 bytes, zero implicit padding).
#[repr(C)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DCB {
    pub DCBlength: DWORD,
    pub BaudRate: DWORD,
    pub fFlags: DWORD,
    pub wReserved: WORD,
    pub XonLim: WORD,
    pub XoffLim: WORD,
    pub ByteSize: BYTE,
    pub Parity: BYTE,
    pub StopBits: BYTE,
    pub XonChar: u8,
    pub XoffChar: u8,
    pub ErrorChar: u8,
    pub EofChar: u8,
    pub EvtChar: u8,
    pub wReserved1: WORD,
}
const _: () = assert!(std::mem::size_of::<DCB>() == 28);

impl DCB {
    pub const fn default_rs232() -> Self {
        Self {
            DCBlength: 28,
            BaudRate: 9600,
            fFlags: 1, // fBinary = 1, fParity = 0
            wReserved: 0,
            XonLim: 0,
            XoffLim: 0,
            ByteSize: 8,
            Parity: NOPARITY,
            StopBits: ONESTOPBIT,
            XonChar: 0,
            XoffChar: 0,
            ErrorChar: 0,
            EofChar: 0,
            EvtChar: 0,
            wReserved1: 0,
        }
    }

    fn to_le_bytes(self) -> [u8; 28] {
        let mut out = [0u8; 28];
        out[0..4].copy_from_slice(&self.DCBlength.to_le_bytes());
        out[4..8].copy_from_slice(&self.BaudRate.to_le_bytes());
        out[8..12].copy_from_slice(&self.fFlags.to_le_bytes());
        out[12..14].copy_from_slice(&self.wReserved.to_le_bytes());
        out[14..16].copy_from_slice(&self.XonLim.to_le_bytes());
        out[16..18].copy_from_slice(&self.XoffLim.to_le_bytes());
        out[18] = self.ByteSize;
        out[19] = self.Parity;
        out[20] = self.StopBits;
        out[21] = self.XonChar;
        out[22] = self.XoffChar;
        out[23] = self.ErrorChar;
        out[24] = self.EofChar;
        out[25] = self.EvtChar;
        out[26..28].copy_from_slice(&self.wReserved1.to_le_bytes());
        out
    }

    fn from_le_bytes(b: &[u8; 28]) -> Self {
        Self {
            DCBlength: u32::from_le_bytes([b[0], b[1], b[2], b[3]]),
            BaudRate: u32::from_le_bytes([b[4], b[5], b[6], b[7]]),
            fFlags: u32::from_le_bytes([b[8], b[9], b[10], b[11]]),
            wReserved: u16::from_le_bytes([b[12], b[13]]),
            XonLim: u16::from_le_bytes([b[14], b[15]]),
            XoffLim: u16::from_le_bytes([b[16], b[17]]),
            ByteSize: b[18],
            Parity: b[19],
            StopBits: b[20],
            XonChar: b[21],
            XoffChar: b[22],
            ErrorChar: b[23],
            EofChar: b[24],
            EvtChar: b[25],
            wReserved1: u16::from_le_bytes([b[26], b[27]]),
        }
    }
}

/// Win64 ABI `COMMCONFIG` structure (`winbase.h`, 52 bytes, explicit trailing pad).
#[repr(C)]
#[derive(Clone, Copy, Debug)]
pub struct COMMCONFIG {
    pub dwSize: DWORD,
    pub wVersion: WORD,
    pub wReserved: WORD,
    pub dcb: DCB,
    pub dwProviderSubType: DWORD,
    pub dwProviderOffset: DWORD,
    pub dwProviderSize: DWORD,
    pub wcProviderData: [WCHAR; 1],
    pub _pad: WORD,
}
const _: () = assert!(std::mem::size_of::<COMMCONFIG>() == 52);

const COMMCONFIG_SIZE: DWORD = std::mem::size_of::<COMMCONFIG>() as DWORD;

/// Validate a serial device name (`"com1"`..`"com256"`, case-insensitive, no colon).
fn canonical_com_port(name: &str) -> Option<String> {
    let lower = name.to_ascii_lowercase();
    let rest = lower.strip_prefix("com")?;
    if rest.is_empty() || rest.starts_with('0') || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let num: u32 = rest.parse().ok()?;
    if (1..=256).contains(&num) {
        Some(lower)
    } else {
        None
    }
}

pub unsafe extern "win64" fn EnumPropPages(
    _pdi: LPVOID,
    _pfn_add: LPVOID,
    _lparam: LONG_PTR,
) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn drvCommConfigDialogW(
    lpsz_name: LPCWSTR,
    _hwnd_parent: HWND,
    lp_comm_config: *mut COMMCONFIG,
) -> DWORD {
    if lp_comm_config.is_null() || lpsz_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let dw_size = ptr::read_unaligned(lp_comm_config as *const DWORD);
    if dw_size < COMMCONFIG_SIZE {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    if ptr::read_unaligned(lpsz_name) == 0 {
        return ERROR_BADKEY;
    }
    // Non-interactive configuration dialog returns ERROR_CANCELLED without
    // modifying the caller's COMMCONFIG.
    ERROR_CANCELLED
}

pub unsafe extern "win64" fn drvCommConfigDialogA(
    lpsz_name: LPCSTR,
    hwnd_parent: HWND,
    lp_comm_config: *mut COMMCONFIG,
) -> DWORD {
    if lpsz_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let wide = strings::to_wide_z(&strings::from_ansi(lpsz_name));
    drvCommConfigDialogW(wide.as_ptr(), hwnd_parent, lp_comm_config)
}

pub unsafe extern "win64" fn drvSetDefaultCommConfigW(
    lpsz_device: LPCWSTR,
    lp_comm_config: *const COMMCONFIG,
    dw_size: DWORD,
) -> BOOL {
    if lpsz_device.is_null() || lp_comm_config.is_null() || dw_size < COMMCONFIG_SIZE {
        return FALSE;
    }
    let dev_name = strings::from_wide(lpsz_device);
    let Some(port) = canonical_com_port(&dev_name) else {
        return FALSE;
    };

    let cfg = ptr::read_unaligned(lp_comm_config);
    let dcb_bytes = cfg.dcb.to_le_bytes();
    let subkey = strings::to_wide_z(&format!("{COMM_REG_BASE}\\{port}"));
    let val_name = strings::to_wide_z("DCB");

    let mut hkey: HANDLE = ptr::null_mut();
    let r = RegCreateKeyExW(
        HKEY_LOCAL_MACHINE,
        subkey.as_ptr(),
        0,
        ptr::null_mut(),
        0,
        KEY_WRITE,
        ptr::null_mut(),
        &mut hkey,
        ptr::null_mut(),
    );
    if r != ERROR_SUCCESS {
        return FALSE;
    }
    let wr = RegSetValueExW(
        hkey,
        val_name.as_ptr(),
        0,
        REG_BINARY,
        dcb_bytes.as_ptr(),
        dcb_bytes.len() as u32,
    );
    RegCloseKey(hkey);
    if wr == ERROR_SUCCESS { TRUE } else { FALSE }
}

pub unsafe extern "win64" fn drvSetDefaultCommConfigA(
    lpsz_device: LPCSTR,
    lp_comm_config: *const COMMCONFIG,
    dw_size: DWORD,
) -> BOOL {
    if lpsz_device.is_null() {
        return FALSE;
    }
    let wide = strings::to_wide_z(&strings::from_ansi(lpsz_device));
    drvSetDefaultCommConfigW(wide.as_ptr(), lp_comm_config, dw_size)
}

pub unsafe extern "win64" fn drvGetDefaultCommConfigW(
    lpsz_device: LPCWSTR,
    lp_comm_config: *mut COMMCONFIG,
    lpdw_size: *mut DWORD,
) -> DWORD {
    if lpsz_device.is_null() || lp_comm_config.is_null() || lpdw_size.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let avail = ptr::read_unaligned(lpdw_size);
    if avail < COMMCONFIG_SIZE {
        ptr::write_unaligned(lpdw_size, COMMCONFIG_SIZE);
        return ERROR_INSUFFICIENT_BUFFER;
    }

    let dev_name = strings::from_wide(lpsz_device);
    let Some(port) = canonical_com_port(&dev_name) else {
        return ERROR_BADKEY;
    };

    ptr::write_unaligned(lpdw_size, COMMCONFIG_SIZE);

    let mut dcb = DCB::default_rs232();
    let subkey = strings::to_wide_z(&format!("{COMM_REG_BASE}\\{port}"));
    let val_name = strings::to_wide_z("DCB");
    let mut hkey: HANDLE = ptr::null_mut();
    if RegOpenKeyExW(HKEY_LOCAL_MACHINE, subkey.as_ptr(), 0, KEY_READ, &mut hkey) == ERROR_SUCCESS {
        let mut reg_ty: u32 = 0;
        let mut buf = [0u8; 28];
        let mut buf_len: u32 = 28;
        let qr = RegQueryValueExW(
            hkey,
            val_name.as_ptr(),
            ptr::null_mut(),
            &mut reg_ty,
            buf.as_mut_ptr(),
            &mut buf_len,
        );
        RegCloseKey(hkey);
        if qr != ERROR_SUCCESS || reg_ty != REG_BINARY || buf_len != 28 {
            return ERROR_INVALID_PARAMETER;
        }
        dcb = DCB::from_le_bytes(&buf);
    }

    let out = COMMCONFIG {
        dwSize: COMMCONFIG_SIZE,
        wVersion: 1,
        wReserved: 0,
        dcb,
        dwProviderSubType: PST_RS232,
        dwProviderOffset: 0,
        dwProviderSize: 0,
        wcProviderData: [0],
        _pad: 0,
    };
    ptr::write_unaligned(lp_comm_config, out);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn drvGetDefaultCommConfigA(
    lpsz_device: LPCSTR,
    lp_comm_config: *mut COMMCONFIG,
    lpdw_size: *mut DWORD,
) -> DWORD {
    if lpsz_device.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let wide = strings::to_wide_z(&strings::from_ansi(lpsz_device));
    drvGetDefaultCommConfigW(wide.as_ptr(), lp_comm_config, lpdw_size)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_and_ordinals_present_in_serialui_table() {
        for &(ord, name) in ORDINALS {
            assert!(
                crate::lookup("serialui.dll", name).is_some(),
                "missing serialui.dll!{name}"
            );
            assert_eq!(
                crate::lookup_ordinal("serialui.dll", ord),
                crate::lookup("serialui.dll", name),
                "ordinal {ord} mismatch for {name}"
            );
        }
        assert_eq!(ORDINALS.len(), 7);
    }

    #[test]
    fn get_set_default_comm_config_and_wine_validation() {
        unsafe {
            let mut raw = [0u8; 64];
            let cc = raw.as_mut_ptr().add(1) as *mut COMMCONFIG; // unaligned!

            // Buffer one byte too small
            let mut len = COMMCONFIG_SIZE - 1;
            assert_eq!(
                drvGetDefaultCommConfigA(b"com1\0".as_ptr(), cc, &mut len),
                ERROR_INSUFFICIENT_BUFFER
            );
            assert_eq!(len, COMMCONFIG_SIZE);

            // Invalid port names per Wine serialui tests
            for bad in [b"com0\0".as_slice(), b"com1:\0", b"\0", b"lpt1\0"] {
                let mut l = COMMCONFIG_SIZE;
                assert_eq!(
                    drvGetDefaultCommConfigA(bad.as_ptr(), cc, &mut l),
                    ERROR_BADKEY
                );
            }

            // Null checks
            let mut l = COMMCONFIG_SIZE;
            assert_eq!(drvGetDefaultCommConfigA(ptr::null(), cc, &mut l), ERROR_INVALID_PARAMETER);
            assert_eq!(
                drvGetDefaultCommConfigA(b"com1\0".as_ptr(), ptr::null_mut(), &mut l),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                drvGetDefaultCommConfigA(b"com1\0".as_ptr(), cc, ptr::null_mut()),
                ERROR_INVALID_PARAMETER
            );

            // Default config for fresh COM7
            let mut l = COMMCONFIG_SIZE;
            assert_eq!(
                drvGetDefaultCommConfigA(b"COM7\0".as_ptr(), cc, &mut l),
                ERROR_SUCCESS
            );
            let got = ptr::read_unaligned(cc);
            assert_eq!(got.dwSize, COMMCONFIG_SIZE);
            assert_eq!(got.wVersion, 1);
            assert_eq!(got.dwProviderSubType, PST_RS232);
            assert_eq!(got.dcb.DCBlength, 28);
            assert_eq!(got.dcb.BaudRate, 9600);
            assert_eq!(got.dcb.ByteSize, 8);

            // Persist custom baud rate via drvSetDefaultCommConfigW & read back
            let mut custom = got;
            custom.dcb.BaudRate = 115200;
            custom.dcb.ByteSize = 7;
            ptr::write_unaligned(cc, custom);
            let com8_w = strings::to_wide_z("com8");
            assert_eq!(drvSetDefaultCommConfigW(com8_w.as_ptr(), cc, COMMCONFIG_SIZE), TRUE);
            assert_eq!(drvSetDefaultCommConfigW(com8_w.as_ptr(), cc, COMMCONFIG_SIZE - 1), FALSE);

            let mut out_cc = COMMCONFIG {
                dwSize: 0,
                wVersion: 0,
                wReserved: 0,
                dcb: DCB::default_rs232(),
                dwProviderSubType: 0,
                dwProviderOffset: 0,
                dwProviderSize: 0,
                wcProviderData: [0],
                _pad: 0,
            };
            let mut l2 = COMMCONFIG_SIZE;
            assert_eq!(
                drvGetDefaultCommConfigW(com8_w.as_ptr(), &mut out_cc, &mut l2),
                ERROR_SUCCESS
            );
            assert_eq!(out_cc.dcb.BaudRate, 115200);
            assert_eq!(out_cc.dcb.ByteSize, 7);

            // drvCommConfigDialogA/W validation order matches Wine confdlg tests
            let mut zero_cc = out_cc;
            zero_cc.dwSize = 0;
            assert_eq!(
                drvCommConfigDialogA(b"\0".as_ptr(), ptr::null_mut(), &mut zero_cc),
                ERROR_INSUFFICIENT_BUFFER
            );
            zero_cc.dwSize = COMMCONFIG_SIZE;
            assert_eq!(
                drvCommConfigDialogA(b"\0".as_ptr(), ptr::null_mut(), &mut zero_cc),
                ERROR_BADKEY
            );
            assert_eq!(
                drvCommConfigDialogA(ptr::null(), ptr::null_mut(), &mut zero_cc),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                drvCommConfigDialogA(b"com1\0".as_ptr(), ptr::null_mut(), ptr::null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                drvCommConfigDialogA(b"com1\0".as_ptr(), ptr::null_mut(), &mut zero_cc),
                ERROR_CANCELLED
            );
            assert_eq!(EnumPropPages(ptr::null_mut(), ptr::null_mut(), 0), FALSE);
        }
    }
}
