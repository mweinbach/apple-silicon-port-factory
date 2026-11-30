// Ported from Wine 11.23 dlls/wnaspi32/ and include/wnaspi32.h (LGPL-2.1-or-later)
//! `wnaspi32.dll`: Adaptec Advanced SCSI Programming Interface (Win32 ASPI).
//!
//! Exports all 7 ordinals from `wnaspi32.spec` (`GetASPI32SupportInfo`,
//! `SendASPI32Command`, `GetASPI32DLLVersion`, `RegisterWOWPost`,
//! `TranslateASPI32Address`, `GetASPI32Buffer`, `FreeASPI32Buffer`).
//! Queries `HKLM\HARDWARE\DEVICEMAP\Scsi` for SCSI host adapter counts,
//! manages `ASPI32BUFF` buffers on the Win32 process heap, and dispatches
//! `SRB` commands cleanly using unaligned packed-struct access.

#![allow(non_snake_case)]

use crate::advapi32::{RegCloseKey, RegEnumKeyExW, RegOpenKeyExW, RegQueryInfoKeyW};
use crate::heap::process_heap;
use crate::kernel32::memory::{HeapAlloc, HeapFree};
use crate::strings;
use crate::teb::set_last_error;
use crate::types::err::{ERROR_NOT_SUPPORTED, ERROR_SUCCESS};
use crate::types::*;
use std::ptr;

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (1, "GetASPI32SupportInfo"),
    (2, "SendASPI32Command"),
    (4, "GetASPI32DLLVersion"),
    (6, "RegisterWOWPost"),
    (7, "TranslateASPI32Address"),
    (8, "GetASPI32Buffer"),
    (14, "FreeASPI32Buffer"),
];

// ASPI command codes (include/wnaspi32.h).
pub const SC_HA_INQUIRY: BYTE = 0x00;
pub const SC_GET_DEV_TYPE: BYTE = 0x01;
pub const SC_EXEC_SCSI_CMD: BYTE = 0x02;
pub const SC_ABORT_SRB: BYTE = 0x03;
pub const SC_RESET_DEV: BYTE = 0x04;
pub const SC_SET_HA_PARMS: BYTE = 0x05;
pub const SC_GET_DISK_INFO: BYTE = 0x06;
pub const SC_RESCAN_SCSI_BUS: BYTE = 0x07;
pub const SC_GETSET_TIMEOUTS: BYTE = 0x08;

// ASPI SRB status codes (include/wnaspi32.h).
pub const SS_PENDING: BYTE = 0x00;
pub const SS_COMP: BYTE = 0x01;
pub const SS_ABORTED: BYTE = 0x02;
pub const SS_ABORT_FAIL: BYTE = 0x03;
pub const SS_ERR: BYTE = 0x04;
pub const SS_INVALID_CMD: BYTE = 0x80;
pub const SS_INVALID_HA: BYTE = 0x81;
pub const SS_NO_DEVICE: BYTE = 0x82;
pub const SS_INVALID_SRB: BYTE = 0xE0;
pub const SS_NO_ASPI: BYTE = 0xE3;
pub const SS_FAILED_INIT: BYTE = 0xE4;
pub const SS_NO_ADAPTERS: BYTE = 0xE8;

const HKEY_LOCAL_MACHINE: HANDLE = 0x8000_0002usize as HANDLE;
const KEY_QUERY_VALUE: u32 = 0x0001;
const KEY_ENUMERATE_SUB_KEYS: u32 = 0x0008;
const HEAP_ZERO_MEMORY: u32 = 0x0000_0008;

/// Common 8-byte ASPI32 SRB header (`#pragma pack(push, 1)`).
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct SRB_Header {
    pub SRB_Cmd: BYTE,
    pub SRB_Status: BYTE,
    pub SRB_HaId: BYTE,
    pub SRB_Flags: BYTE,
    pub SRB_Hdr_Rsvd: DWORD,
}
const _: () = assert!(std::mem::size_of::<SRB_Header>() == 8);

/// `SC_HA_INQUIRY` SRB (`#pragma pack(push, 1)`, 60 bytes).
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct SRB_HaInquiry {
    pub SRB_Cmd: BYTE,
    pub SRB_Status: BYTE,
    pub SRB_HaId: BYTE,
    pub SRB_Flags: BYTE,
    pub SRB_Hdr_Rsvd: DWORD,
    pub HA_Count: BYTE,
    pub HA_SCSI_ID: BYTE,
    pub HA_ManagerId: [BYTE; 16],
    pub HA_Identifier: [BYTE; 16],
    pub HA_Unique: [BYTE; 16],
    pub HA_Rsvd1: WORD,
}
const _: () = assert!(std::mem::size_of::<SRB_HaInquiry>() == 60);

/// `ASPI32BUFF` buffer descriptor (`#pragma pack(push, 1)`, 20 bytes on Win64).
#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct ASPI32BUFF {
    pub AB_BufPointer: *mut BYTE,
    pub AB_BufLen: DWORD,
    pub AB_ZeroFill: DWORD,
    pub AB_Reserved: DWORD,
}
const _: () = assert!(std::mem::size_of::<ASPI32BUFF>() == 20);

/// Enumerate SCSI host adapters registered under `HKLM\HARDWARE\DEVICEMAP\Scsi`.
unsafe fn aspi_get_num_controllers() -> DWORD {
    let scsi_path = strings::to_wide_z("HARDWARE\\DEVICEMAP\\Scsi");
    let mut hkey_scsi: HANDLE = ptr::null_mut();
    if RegOpenKeyExW(
        HKEY_LOCAL_MACHINE,
        scsi_path.as_ptr(),
        0,
        KEY_QUERY_VALUE | KEY_ENUMERATE_SUB_KEYS,
        &mut hkey_scsi,
    ) != ERROR_SUCCESS
    {
        return 0;
    }

    let mut num_ha: DWORD = 0;
    let mut idx: u32 = 0;
    let mut name_buf = [0u16; 64];
    loop {
        let mut name_len: u32 = name_buf.len() as u32;
        let r = RegEnumKeyExW(
            hkey_scsi,
            idx,
            name_buf.as_mut_ptr(),
            &mut name_len,
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
            ptr::null_mut(),
        );
        if r != ERROR_SUCCESS {
            break;
        }
        idx += 1;
        let mut hkey_port: HANDLE = ptr::null_mut();
        if RegOpenKeyExW(
            hkey_scsi,
            name_buf.as_ptr(),
            0,
            KEY_QUERY_VALUE,
            &mut hkey_port,
        ) == ERROR_SUCCESS
        {
            let mut subkeys: u32 = 0;
            if RegQueryInfoKeyW(
                hkey_port,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                &mut subkeys,
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
                ptr::null_mut(),
            ) == ERROR_SUCCESS
            {
                num_ha = num_ha.saturating_add(subkeys);
            }
            RegCloseKey(hkey_port);
        }
    }
    RegCloseKey(hkey_scsi);
    num_ha.min(0xFF)
}

pub unsafe extern "win64" fn GetASPI32SupportInfo() -> DWORD {
    let controllers = aspi_get_num_controllers();
    if controllers == 0 {
        (SS_NO_ADAPTERS as DWORD) << 8
    } else {
        ((SS_COMP as DWORD) << 8) | (controllers & 0xFF)
    }
}

pub unsafe extern "win64" fn SendASPI32Command(lp_srb: *mut SRB_Header) -> DWORD {
    if lp_srb.is_null() {
        return SS_INVALID_SRB as DWORD;
    }
    let mut hdr = ptr::read_unaligned(lp_srb);
    if hdr.SRB_Cmd > SC_GETSET_TIMEOUTS {
        hdr.SRB_Status = SS_INVALID_CMD;
        ptr::write_unaligned(lp_srb, hdr);
        return SS_INVALID_CMD as DWORD;
    }

    let controllers = aspi_get_num_controllers();
    if controllers == 0 {
        hdr.SRB_Status = SS_NO_ADAPTERS;
        ptr::write_unaligned(lp_srb, hdr);
        return SS_NO_ADAPTERS as DWORD;
    }

    if (hdr.SRB_HaId as DWORD) >= controllers {
        hdr.SRB_Status = SS_INVALID_HA;
        ptr::write_unaligned(lp_srb, hdr);
        return SS_INVALID_HA as DWORD;
    }

    match hdr.SRB_Cmd {
        SC_HA_INQUIRY => {
            let mut inq = ptr::read_unaligned(lp_srb as *const SRB_HaInquiry);
            inq.SRB_Status = SS_COMP;
            inq.HA_Count = controllers as BYTE;
            inq.HA_SCSI_ID = 7;
            inq.HA_ManagerId = *b"ASPI for WIN32  ";
            inq.HA_Identifier = *b"SCSI Host Adapt ";
            inq.HA_Unique = [0u8; 16];
            inq.HA_Rsvd1 = 0;
            ptr::write_unaligned(lp_srb as *mut SRB_HaInquiry, inq);
            SS_COMP as DWORD
        }
        SC_RESCAN_SCSI_BUS => {
            hdr.SRB_Status = SS_COMP;
            ptr::write_unaligned(lp_srb, hdr);
            SS_COMP as DWORD
        }
        SC_GET_DEV_TYPE => {
            hdr.SRB_Status = SS_NO_DEVICE;
            ptr::write_unaligned(lp_srb, hdr);
            SS_NO_DEVICE as DWORD
        }
        _ => {
            hdr.SRB_Status = SS_INVALID_SRB;
            ptr::write_unaligned(lp_srb, hdr);
            SS_INVALID_SRB as DWORD
        }
    }
}

pub unsafe extern "win64" fn GetASPI32DLLVersion() -> DWORD {
    0
}

pub unsafe extern "win64" fn RegisterWOWPost(_post_proc: LPVOID, _instance: DWORD) -> BOOL {
    FALSE
}

pub unsafe extern "win64" fn TranslateASPI32Address(
    pdw_path: *mut DWORD,
    pdw_devnode: *mut DWORD,
) -> BOOL {
    if pdw_path.is_null() || pdw_devnode.is_null() {
        return FALSE;
    }
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn GetASPI32Buffer(pab: *mut ASPI32BUFF) -> BOOL {
    if pab.is_null() {
        return FALSE;
    }
    let mut ab = ptr::read_unaligned(pab);
    if ab.AB_BufLen == 0 {
        ab.AB_BufPointer = ptr::null_mut();
        ptr::write_unaligned(pab, ab);
        return FALSE;
    }
    let flags = if ab.AB_ZeroFill != 0 {
        HEAP_ZERO_MEMORY
    } else {
        0
    };
    let buf = HeapAlloc(process_heap(), flags, ab.AB_BufLen as usize) as *mut BYTE;
    ab.AB_BufPointer = buf;
    ptr::write_unaligned(pab, ab);
    if buf.is_null() { FALSE } else { TRUE }
}

pub unsafe extern "win64" fn FreeASPI32Buffer(pab: *mut ASPI32BUFF) -> BOOL {
    if pab.is_null() {
        return FALSE;
    }
    let mut ab = ptr::read_unaligned(pab);
    if !ab.AB_BufPointer.is_null() {
        HeapFree(process_heap(), 0, ab.AB_BufPointer as LPVOID);
        ab.AB_BufPointer = ptr::null_mut();
        ptr::write_unaligned(pab, ab);
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_and_ordinals_present_in_wnaspi32_table() {
        for &(ord, name) in ORDINALS {
            assert!(
                crate::lookup("wnaspi32.dll", name).is_some(),
                "missing wnaspi32.dll!{name}"
            );
            assert_eq!(
                crate::lookup_ordinal("wnaspi32.dll", ord),
                crate::lookup("wnaspi32.dll", name),
                "ordinal {ord} mismatch for {name}"
            );
        }
        assert_eq!(ORDINALS.len(), 7);
    }

    #[test]
    fn aspi32_buffer_lifecycle_and_command_validation() {
        unsafe {
            assert_eq!(GetASPI32SupportInfo(), (SS_NO_ADAPTERS as DWORD) << 8);
            assert_eq!(GetASPI32DLLVersion(), 0);
            assert_eq!(RegisterWOWPost(ptr::null_mut(), 0), FALSE);

            let mut path = 0u32;
            let mut devnode = 0u32;
            assert_eq!(TranslateASPI32Address(&mut path, &mut devnode), FALSE);
            assert_eq!(TranslateASPI32Address(ptr::null_mut(), &mut devnode), FALSE);

            // SendASPI32Command null & unaligned SRB checks
            assert_eq!(SendASPI32Command(ptr::null_mut()), SS_INVALID_SRB as DWORD);

            let mut raw = [0u8; 64];
            let srb = raw.as_mut_ptr().add(1) as *mut SRB_Header; // unaligned
            ptr::write_unaligned(
                srb,
                SRB_Header {
                    SRB_Cmd: SC_HA_INQUIRY,
                    SRB_Status: SS_PENDING,
                    SRB_HaId: 0,
                    SRB_Flags: 0,
                    SRB_Hdr_Rsvd: 0,
                },
            );
            assert_eq!(SendASPI32Command(srb), SS_NO_ADAPTERS as DWORD);
            assert_eq!(ptr::read_unaligned(srb).SRB_Status, SS_NO_ADAPTERS);

            ptr::write_unaligned(
                srb,
                SRB_Header {
                    SRB_Cmd: 0xFF,
                    SRB_Status: SS_PENDING,
                    SRB_HaId: 0,
                    SRB_Flags: 0,
                    SRB_Hdr_Rsvd: 0,
                },
            );
            assert_eq!(SendASPI32Command(srb), SS_INVALID_CMD as DWORD);
            assert_eq!(ptr::read_unaligned(srb).SRB_Status, SS_INVALID_CMD);

            // GetASPI32Buffer / FreeASPI32Buffer with unaligned ASPI32BUFF + zero fill
            assert_eq!(GetASPI32Buffer(ptr::null_mut()), FALSE);
            assert_eq!(FreeASPI32Buffer(ptr::null_mut()), FALSE);

            let mut ab_raw = [0u8; 32];
            let ab_ptr = ab_raw.as_mut_ptr().add(3) as *mut ASPI32BUFF;
            ptr::write_unaligned(
                ab_ptr,
                ASPI32BUFF {
                    AB_BufPointer: ptr::null_mut(),
                    AB_BufLen: 128,
                    AB_ZeroFill: 1,
                    AB_Reserved: 0,
                },
            );
            assert_eq!(GetASPI32Buffer(ab_ptr), TRUE);
            let allocated = ptr::read_unaligned(ab_ptr);
            assert!(!allocated.AB_BufPointer.is_null());
            let slice = std::slice::from_raw_parts(allocated.AB_BufPointer, 128);
            assert!(slice.iter().all(|&b| b == 0));

            assert_eq!(FreeASPI32Buffer(ab_ptr), TRUE);
            assert!(ptr::read_unaligned(ab_ptr).AB_BufPointer.is_null());
        }
    }
}
