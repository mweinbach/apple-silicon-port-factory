// Ported from Wine 11.23 dlls/srclient/ and include/srrestoreptapi.h (LGPL-2.1-or-later)
//! `srclient.dll`: Windows System Restore Client API.
//!
//! Manages in-memory System Restore enable/disable state per drive, allocates
//! monotonic restore-point sequence numbers, validates nested and cancelled
//! restore-point transactions (`SRSetRestorePointA`, `SRSetRestorePointW`,
//! `SRSetRestorePointInternal`), removes restore points (`SRRemoveRestorePoint`),
//! rotates system IDs (`SRNewSystemId`), and handles sysprep lifecycle hooks
//! (`SysprepCleanup`, `SysprepGeneralize`, ordinals 1 and 2).

use crate::strings::read_wide_z_opt;
use crate::teb::set_last_error;
use crate::types::{err::*, BOOL, DWORD, FALSE, FILETIME, LPCWSTR, TRUE};
use std::collections::{BTreeMap, HashSet};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[
    (1, "SysprepCleanup"),
    (2, "SysprepGeneralize"),
];

// ---------------------------------------------------------------------------
// Constants & exact Win64 ABI structures (srrestoreptapi.h, #pragma pack(1))
// ---------------------------------------------------------------------------

pub const BEGIN_SYSTEM_CHANGE: DWORD = 100;
pub const END_SYSTEM_CHANGE: DWORD = 101;
pub const BEGIN_NESTED_SYSTEM_CHANGE: DWORD = 102;
pub const END_NESTED_SYSTEM_CHANGE: DWORD = 103;
pub const BEGIN_NESTED_SYSTEM_CHANGE_NORP: DWORD = 104;

pub const APPLICATION_INSTALL: DWORD = 0;
pub const APPLICATION_UNINSTALL: DWORD = 1;
pub const RESTORE: DWORD = 6;
pub const CHECKPOINT: DWORD = 7;
pub const DEVICE_DRIVER_INSTALL: DWORD = 10;
pub const FIRSTRUN: DWORD = 11;
pub const MODIFY_SETTINGS: DWORD = 12;
pub const CANCELLED_OPERATION: DWORD = 13;
pub const BACKUP_RECOVERY: DWORD = 14;
pub const BACKUP: DWORD = 15;
pub const MANUAL_CHECKPOINT: DWORD = 16;
pub const WINDOWS_UPDATE: DWORD = 17;
pub const CRITICAL_UPDATE: DWORD = 18;

pub const MAX_DESC: usize = 64;
pub const MAX_DESC_W: usize = 256;

const ERROR_SERVICE_DISABLED: DWORD = 1058;

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct RESTOREPOINTINFOA {
    pub dwEventType: DWORD,
    pub dwRestorePtType: DWORD,
    pub llSequenceNumber: i64,
    pub szDescription: [u8; MAX_DESC],
}
const _: () = assert!(std::mem::size_of::<RESTOREPOINTINFOA>() == 80);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct RESTOREPOINTINFOW {
    pub dwEventType: DWORD,
    pub dwRestorePtType: DWORD,
    pub llSequenceNumber: i64,
    pub szDescription: [u16; MAX_DESC_W],
}
const _: () = assert!(std::mem::size_of::<RESTOREPOINTINFOW>() == 528);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct RESTOREPOINTINFOEX {
    pub ftCreation: FILETIME,
    pub dwEventType: DWORD,
    pub dwRestorePtType: DWORD,
    pub dwRPNum: DWORD,
    pub szDescription: [u16; MAX_DESC_W],
}
const _: () = assert!(std::mem::size_of::<RESTOREPOINTINFOEX>() == 532);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct STATEMGRSTATUS {
    pub nStatus: DWORD,
    pub llSequenceNumber: i64,
}
const _: () = assert!(std::mem::size_of::<STATEMGRSTATUS>() == 12);
const _: () = assert!(std::mem::offset_of!(STATEMGRSTATUS, llSequenceNumber) == 4);

// ---------------------------------------------------------------------------
// Internal System Restore State
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct RestorePoint {
    seq: i64,
    event_type: DWORD,
    rp_type: DWORD,
    description: String,
    active_depth: u32,
}

struct SrState {
    disabled_all: bool,
    disabled_drives: HashSet<String>,
    next_seq: i64,
    active_seq: Option<i64>,
    points: BTreeMap<i64, RestorePoint>,
    system_id: [u8; 16],
}

impl SrState {
    fn new() -> Self {
        Self {
            disabled_all: false,
            disabled_drives: HashSet::new(),
            next_seq: 1,
            active_seq: None,
            points: BTreeMap::new(),
            system_id: crate::misc::new_guid(),
        }
    }
}

fn state() -> &'static Mutex<SrState> {
    static STATE: OnceLock<Mutex<SrState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(SrState::new()))
}

fn normalize_drive_key(drive: LPCWSTR) -> Option<String> {
    let raw = unsafe { read_wide_z_opt(drive, 260) }?;
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let mut chars = trimmed.chars();
    let first = chars.next()?;
    if first.is_ascii_alphabetic() {
        Some(format!("{}:\\", first.to_ascii_uppercase()))
    } else {
        Some(trimmed.to_ascii_uppercase())
    }
}

fn decode_ansi_fixed(buf: &[u8]) -> String {
    let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..len]).into_owned()
}

fn decode_wide_fixed(buf: &[u16]) -> String {
    let len = buf.iter().position(|&u| u == 0).unwrap_or(buf.len());
    String::from_utf16_lossy(&buf[..len])
}

unsafe fn write_status(p_status: *mut STATEMGRSTATUS, code: DWORD, seq: i64) {
    if !p_status.is_null() {
        let st = STATEMGRSTATUS {
            nStatus: code,
            llSequenceNumber: seq,
        };
        std::ptr::write_unaligned(p_status, st);
    }
}

fn is_valid_event_type(ev: DWORD) -> bool {
    matches!(
        ev,
        BEGIN_SYSTEM_CHANGE
            | END_SYSTEM_CHANGE
            | BEGIN_NESTED_SYSTEM_CHANGE
            | END_NESTED_SYSTEM_CHANGE
            | BEGIN_NESTED_SYSTEM_CHANGE_NORP
    )
}

unsafe fn set_restore_point_common(
    event_type: DWORD,
    rp_type: DWORD,
    in_seq: i64,
    description: String,
    p_status: *mut STATEMGRSTATUS,
) -> BOOL {
    if p_status.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }

    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    if guard.disabled_all {
        drop(guard);
        write_status(p_status, ERROR_SERVICE_DISABLED, 0);
        set_last_error(ERROR_SERVICE_DISABLED);
        return FALSE;
    }

    if !is_valid_event_type(event_type) {
        drop(guard);
        write_status(p_status, ERROR_INVALID_DATA, 0);
        set_last_error(ERROR_INVALID_DATA);
        return FALSE;
    }

    match event_type {
        BEGIN_SYSTEM_CHANGE | BEGIN_NESTED_SYSTEM_CHANGE | BEGIN_NESTED_SYSTEM_CHANGE_NORP => {
            if rp_type == CANCELLED_OPERATION {
                if in_seq > 0 {
                    guard.points.remove(&in_seq);
                    if guard.active_seq == Some(in_seq) {
                        guard.active_seq = None;
                    }
                }
                drop(guard);
                write_status(p_status, ERROR_SUCCESS, in_seq);
                set_last_error(ERROR_SUCCESS);
                return TRUE;
            }

            if matches!(
                event_type,
                BEGIN_NESTED_SYSTEM_CHANGE | BEGIN_NESTED_SYSTEM_CHANGE_NORP
            ) {
                if let Some(active) = guard.active_seq {
                    if let Some(rp) = guard.points.get_mut(&active) {
                        rp.active_depth = rp.active_depth.saturating_add(1);
                        let seq = rp.seq;
                        drop(guard);
                        write_status(p_status, ERROR_SUCCESS, seq);
                        set_last_error(ERROR_SUCCESS);
                        return TRUE;
                    }
                }
            }

            let seq = guard.next_seq;
            guard.next_seq = guard.next_seq.saturating_add(1);
            guard.points.insert(
                seq,
                RestorePoint {
                    seq,
                    event_type,
                    rp_type,
                    description,
                    active_depth: 1,
                },
            );
            guard.active_seq = Some(seq);
            drop(guard);
            write_status(p_status, ERROR_SUCCESS, seq);
            set_last_error(ERROR_SUCCESS);
            TRUE
        }
        END_SYSTEM_CHANGE | END_NESTED_SYSTEM_CHANGE => {
            let target_seq = if in_seq > 0 {
                in_seq
            } else if let Some(active) = guard.active_seq {
                active
            } else {
                drop(guard);
                write_status(p_status, ERROR_INVALID_DATA, 0);
                set_last_error(ERROR_INVALID_DATA);
                return FALSE;
            };

            if rp_type == CANCELLED_OPERATION {
                if guard.points.remove(&target_seq).is_none() {
                    drop(guard);
                    write_status(p_status, ERROR_INVALID_DATA, 0);
                    set_last_error(ERROR_INVALID_DATA);
                    return FALSE;
                }
                if guard.active_seq == Some(target_seq) {
                    guard.active_seq = None;
                }
                drop(guard);
                write_status(p_status, ERROR_SUCCESS, target_seq);
                set_last_error(ERROR_SUCCESS);
                return TRUE;
            }

            let Some(rp) = guard.points.get_mut(&target_seq) else {
                drop(guard);
                write_status(p_status, ERROR_INVALID_DATA, 0);
                set_last_error(ERROR_INVALID_DATA);
                return FALSE;
            };
            rp.event_type = event_type;
            rp.active_depth = rp.active_depth.saturating_sub(1);
            let done_active = rp.active_depth == 0;
            let _ = (&rp.rp_type, &rp.description);
            if done_active && guard.active_seq == Some(target_seq) {
                guard.active_seq = None;
            }
            drop(guard);
            write_status(p_status, ERROR_SUCCESS, target_seq);
            set_last_error(ERROR_SUCCESS);
            TRUE
        }
        _ => {
            drop(guard);
            write_status(p_status, ERROR_INVALID_DATA, 0);
            set_last_error(ERROR_INVALID_DATA);
            FALSE
        }
    }
}

// ---------------------------------------------------------------------------
// Win64 DLL Exports (srclient.spec)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn SRSetRestorePointA(
    p_restore_pt_spec: *const RESTOREPOINTINFOA,
    p_smgr_status: *mut STATEMGRSTATUS,
) -> BOOL {
    if p_restore_pt_spec.is_null() {
        write_status(p_smgr_status, ERROR_INVALID_PARAMETER, 0);
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let spec = std::ptr::read_unaligned(p_restore_pt_spec);
    let ev = spec.dwEventType;
    let ty = spec.dwRestorePtType;
    let seq = spec.llSequenceNumber;
    let desc = decode_ansi_fixed(&spec.szDescription);
    set_restore_point_common(ev, ty, seq, desc, p_smgr_status)
}

pub unsafe extern "win64" fn SRSetRestorePointW(
    p_restore_pt_spec: *const RESTOREPOINTINFOW,
    p_smgr_status: *mut STATEMGRSTATUS,
) -> BOOL {
    if p_restore_pt_spec.is_null() {
        write_status(p_smgr_status, ERROR_INVALID_PARAMETER, 0);
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let spec = std::ptr::read_unaligned(p_restore_pt_spec);
    let ev = spec.dwEventType;
    let ty = spec.dwRestorePtType;
    let seq = spec.llSequenceNumber;
    let desc_copy = spec.szDescription;
    let desc = decode_wide_fixed(&desc_copy);
    set_restore_point_common(ev, ty, seq, desc, p_smgr_status)
}

pub unsafe extern "win64" fn SRSetRestorePointInternal(
    p_restore_pt_spec: *const RESTOREPOINTINFOW,
    p_smgr_status: *mut STATEMGRSTATUS,
    _f_force_switch: BOOL,
) -> BOOL {
    SRSetRestorePointW(p_restore_pt_spec, p_smgr_status)
}

pub unsafe extern "win64" fn SRRemoveRestorePoint(dw_rp_num: DWORD) -> DWORD {
    if dw_rp_num == 0 {
        set_last_error(ERROR_INVALID_DATA);
        return ERROR_INVALID_DATA;
    }
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    let key = dw_rp_num as i64;
    if guard.points.remove(&key).is_some() {
        if guard.active_seq == Some(key) {
            guard.active_seq = None;
        }
        set_last_error(ERROR_SUCCESS);
        ERROR_SUCCESS
    } else {
        set_last_error(ERROR_INVALID_DATA);
        ERROR_INVALID_DATA
    }
}

pub unsafe extern "win64" fn DisableSR(psz_drive: LPCWSTR) -> DWORD {
    DisableSRInternal(psz_drive, TRUE)
}

pub unsafe extern "win64" fn DisableSRInternal(psz_drive: LPCWSTR, _f_wait: BOOL) -> DWORD {
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    match normalize_drive_key(psz_drive) {
        None => {
            guard.disabled_all = true;
            guard.disabled_drives.clear();
        }
        Some(drive) => {
            guard.disabled_drives.insert(drive);
        }
    }
    set_last_error(ERROR_SUCCESS);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn EnableSR(psz_drive: LPCWSTR) -> DWORD {
    EnableSREx(psz_drive, TRUE)
}

pub unsafe extern "win64" fn EnableSREx(psz_drive: LPCWSTR, f_wait: BOOL) -> DWORD {
    EnableSRInternal(psz_drive, f_wait)
}

pub unsafe extern "win64" fn EnableSRInternal(psz_drive: LPCWSTR, _f_wait: BOOL) -> DWORD {
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    match normalize_drive_key(psz_drive) {
        None => {
            guard.disabled_all = false;
            guard.disabled_drives.clear();
        }
        Some(drive) => {
            guard.disabled_all = false;
            guard.disabled_drives.remove(&drive);
        }
    }
    set_last_error(ERROR_SUCCESS);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn SRNewSystemId(_dw_reserved: DWORD) -> DWORD {
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    guard.system_id = crate::misc::new_guid();
    set_last_error(ERROR_SUCCESS);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn SetSRStateAfterSetup(psz_drive: LPCWSTR, dw_state: DWORD) -> DWORD {
    if dw_state == 0 {
        DisableSR(psz_drive)
    } else {
        EnableSR(psz_drive)
    }
}

pub unsafe extern "win64" fn SysprepCleanup() -> DWORD {
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    guard.points.clear();
    guard.active_seq = None;
    set_last_error(ERROR_SUCCESS);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn SysprepGeneralize() -> DWORD {
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    guard.points.clear();
    guard.active_seq = None;
    guard.system_id = crate::misc::new_guid();
    set_last_error(ERROR_SUCCESS);
    ERROR_SUCCESS
}

// ---------------------------------------------------------------------------
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;

    fn reset_sr_state() {
        let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
        guard.disabled_all = false;
        guard.disabled_drives.clear();
        guard.points.clear();
        guard.active_seq = None;
    }

    #[test]
    fn exports_and_ordinals_present_in_srclient_table() {
        for sym in [
            "SysprepCleanup",
            "SysprepGeneralize",
            "DisableSR",
            "DisableSRInternal",
            "EnableSR",
            "EnableSREx",
            "EnableSRInternal",
            "SRNewSystemId",
            "SRRemoveRestorePoint",
            "SRSetRestorePointA",
            "SRSetRestorePointInternal",
            "SRSetRestorePointW",
            "SetSRStateAfterSetup",
        ] {
            assert!(
                crate::lookup("srclient.dll", sym).is_some(),
                "missing srclient.dll!{sym}"
            );
        }
        assert!(ORDINALS.contains(&(1, "SysprepCleanup")));
        assert!(ORDINALS.contains(&(2, "SysprepGeneralize")));
    }

    #[test]
    fn restore_point_lifecycle_wide_ansi_and_remove() {
        reset_sr_state();
        unsafe {
            // Begin restore point via SRSetRestorePointW.
            let mut desc_w = [0u16; MAX_DESC_W];
            let label = to_wide_z("Install Test App");
            desc_w[..label.len()].copy_from_slice(&label);
            let rpw = RESTOREPOINTINFOW {
                dwEventType: BEGIN_SYSTEM_CHANGE,
                dwRestorePtType: APPLICATION_INSTALL,
                llSequenceNumber: 0,
                szDescription: desc_w,
            };

            let mut status = STATEMGRSTATUS {
                nStatus: 99,
                llSequenceNumber: 0,
            };
            assert_eq!(SRSetRestorePointW(&rpw, &mut status), TRUE);
            let st_code = status.nStatus;
            let seq = status.llSequenceNumber;
            assert_eq!(st_code, ERROR_SUCCESS);
            assert!(seq >= 1);

            // End restore point via SRSetRestorePointA with matching sequence.
            let mut rpa = RESTOREPOINTINFOA {
                dwEventType: END_SYSTEM_CHANGE,
                dwRestorePtType: APPLICATION_INSTALL,
                llSequenceNumber: seq,
                szDescription: [0u8; MAX_DESC],
            };
            rpa.szDescription[..4].copy_from_slice(b"Done");
            assert_eq!(SRSetRestorePointA(&rpa, &mut status), TRUE);
            let end_code = status.nStatus;
            let end_seq = status.llSequenceNumber;
            assert_eq!(end_code, ERROR_SUCCESS);
            assert_eq!(end_seq, seq);

            // Remove the restore point, then verify second remove reports ERROR_INVALID_DATA.
            assert_eq!(SRRemoveRestorePoint(seq as DWORD), ERROR_SUCCESS);
            assert_eq!(SRRemoveRestorePoint(seq as DWORD), ERROR_INVALID_DATA);
            assert_eq!(SRRemoveRestorePoint(0), ERROR_INVALID_DATA);
        }
    }

    #[test]
    fn disable_enable_sr_and_null_error_paths() {
        reset_sr_state();
        unsafe {
            assert_eq!(DisableSR(std::ptr::null()), ERROR_SUCCESS);
            let rpa = RESTOREPOINTINFOA {
                dwEventType: BEGIN_SYSTEM_CHANGE,
                dwRestorePtType: APPLICATION_INSTALL,
                llSequenceNumber: 0,
                szDescription: [0u8; MAX_DESC],
            };
            let mut status = STATEMGRSTATUS {
                nStatus: 0,
                llSequenceNumber: 123,
            };
            assert_eq!(SRSetRestorePointA(&rpa, &mut status), FALSE);
            let st_code = status.nStatus;
            assert_eq!(st_code, ERROR_SERVICE_DISABLED);

            // Re-enable via SetSRStateAfterSetup and verify null validation.
            let drive = to_wide_z("C:\\");
            assert_eq!(SetSRStateAfterSetup(drive.as_ptr(), 1), ERROR_SUCCESS);
            assert_eq!(SRSetRestorePointW(std::ptr::null(), &mut status), FALSE);
            let bad_code = status.nStatus;
            assert_eq!(bad_code, ERROR_INVALID_PARAMETER);
            assert_eq!(SRSetRestorePointA(&rpa, std::ptr::null_mut()), FALSE);

            // Sysprep + system ID rotation.
            let old_id = state().lock().unwrap().system_id;
            assert_eq!(SRNewSystemId(0), ERROR_SUCCESS);
            assert_eq!(SysprepCleanup(), ERROR_SUCCESS);
            assert_eq!(SysprepGeneralize(), ERROR_SUCCESS);
            let new_id = state().lock().unwrap().system_id;
            assert_ne!(old_id, new_id);
        }
    }
}
