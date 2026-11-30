// Ported from Wine 11.23 dlls/msports/ (LGPL-2.1-or-later)
//! `msports.dll`: Windows COM Port Database (`ComDB*`) & Port Class Installer API.
//!
//! Implements the complete COM port bitmap arbitration database (`ComDBOpen`,
//! `ComDBClose`, `ComDBGetCurrentPortUsage`, `ComDBClaimNextFreePort`,
//! `ComDBClaimPort`, `ComDBReleasePort`, `ComDBResizeDatabase`) supporting
//! 256..=4096 arbitrated COM ports in both bit-packed (`CDB_REPORT_BITS`) and
//! byte-per-port (`CDB_REPORT_BYTES`) formats, plus the SetupAPI port class
//! installer and property-page entry points.

#![allow(non_snake_case)]

use crate::teb::set_last_error;
use crate::types::err::*;
use crate::types::*;
use std::collections::HashSet;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub type HCOMDB = HANDLE;

// WDK msports.h constants.
pub const COMDB_MIN_PORTS_ARBITRATED: DWORD = 256;
pub const COMDB_MAX_PORTS_ARBITRATED: DWORD = 4096;

pub const CDB_REPORT_BITS: DWORD = 0x0;
pub const CDB_REPORT_BYTES: DWORD = 0x1;

/// SetupAPI class installer return instructing SetupAPI to execute default handling.
pub const ERROR_DI_DO_DEFAULT: DWORD = 0xE000_020E;

const MAX_BITMAP_BYTES: usize = (COMDB_MAX_PORTS_ARBITRATED as usize) / 8;

struct ComDbState {
    num_ports: DWORD,
    /// Bit `i` (LSB-first within byte `i / 8`) represents COM port `i + 1`.
    bitmap: [u8; MAX_BITMAP_BYTES],
    open_handles: HashSet<usize>,
}

impl ComDbState {
    fn new() -> Self {
        Self {
            num_ports: COMDB_MIN_PORTS_ARBITRATED,
            bitmap: [0u8; MAX_BITMAP_BYTES],
            open_handles: HashSet::new(),
        }
    }

    #[inline]
    fn is_valid_handle(&self, h: HCOMDB) -> bool {
        !h.is_null() && h != INVALID_HANDLE_VALUE && self.open_handles.contains(&(h as usize))
    }

    #[inline]
    fn is_claimed(&self, port_1based: DWORD) -> bool {
        let idx = (port_1based - 1) as usize;
        (self.bitmap[idx / 8] & (1u8 << (idx % 8))) != 0
    }

    #[inline]
    fn set_claimed(&mut self, port_1based: DWORD, claimed: bool) {
        let idx = (port_1based - 1) as usize;
        let mask = 1u8 << (idx % 8);
        if claimed {
            self.bitmap[idx / 8] |= mask;
        } else {
            self.bitmap[idx / 8] &= !mask;
        }
    }

    fn grow_to_fit(&mut self, port_1based: DWORD) -> bool {
        if port_1based == 0 || port_1based > COMDB_MAX_PORTS_ARBITRATED {
            return false;
        }
        if port_1based > self.num_ports {
            let rounded = port_1based.div_ceil(COMDB_MIN_PORTS_ARBITRATED)
                * COMDB_MIN_PORTS_ARBITRATED;
            self.num_ports = rounded.min(COMDB_MAX_PORTS_ARBITRATED);
        }
        true
    }
}

static NEXT_COMDB_HANDLE: AtomicUsize = AtomicUsize::new(0x5C00_0001);

fn comdb_state() -> &'static Mutex<ComDbState> {
    static STATE: OnceLock<Mutex<ComDbState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(ComDbState::new()))
}

pub unsafe extern "win64" fn ComDBOpen(ph_com_db: *mut HCOMDB) -> LONG {
    if ph_com_db.is_null() {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    let handle = NEXT_COMDB_HANDLE.fetch_add(1, Ordering::AcqRel);
    let mut st = comdb_state().lock().unwrap_or_else(|e| e.into_inner());
    st.open_handles.insert(handle);
    ptr::write_unaligned(ph_com_db, handle as HCOMDB);
    ERROR_SUCCESS as LONG
}

pub unsafe extern "win64" fn ComDBClose(h_com_db: HCOMDB) -> LONG {
    if h_com_db.is_null() || h_com_db == INVALID_HANDLE_VALUE {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    let mut st = comdb_state().lock().unwrap_or_else(|e| e.into_inner());
    if st.open_handles.remove(&(h_com_db as usize)) {
        ERROR_SUCCESS as LONG
    } else {
        ERROR_INVALID_PARAMETER as LONG
    }
}

pub unsafe extern "win64" fn ComDBGetCurrentPortUsage(
    h_com_db: HCOMDB,
    buffer: *mut BYTE,
    buffer_size: DWORD,
    report_type: DWORD,
    max_ports_reported: *mut DWORD,
) -> LONG {
    if report_type != CDB_REPORT_BITS && report_type != CDB_REPORT_BYTES {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    let st = comdb_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.is_valid_handle(h_com_db) {
        return ERROR_INVALID_PARAMETER as LONG;
    }

    // Per WDK spec: when `buffer` is NULL, return the current database size in
    // `*max_ports_reported` and ignore `buffer_size`.
    if buffer.is_null() {
        if max_ports_reported.is_null() {
            return ERROR_INVALID_PARAMETER as LONG;
        }
        ptr::write_unaligned(max_ports_reported, st.num_ports);
        return ERROR_SUCCESS as LONG;
    }

    match report_type {
        CDB_REPORT_BITS => {
            let cap_ports = buffer_size.saturating_mul(8);
            let ports = st.num_ports.min(cap_ports);
            let byte_count = (ports as usize).div_ceil(8);
            if byte_count > 0 {
                ptr::copy_nonoverlapping(st.bitmap.as_ptr(), buffer, byte_count);
            }
            if !max_ports_reported.is_null() {
                ptr::write_unaligned(max_ports_reported, ports);
            }
        }
        CDB_REPORT_BYTES => {
            let ports = st.num_ports.min(buffer_size);
            for i in 0..(ports as usize) {
                let claimed = u8::from(st.is_claimed((i + 1) as DWORD));
                ptr::write_unaligned(buffer.add(i), claimed);
            }
            if !max_ports_reported.is_null() {
                ptr::write_unaligned(max_ports_reported, ports);
            }
        }
        _ => return ERROR_INVALID_PARAMETER as LONG,
    }
    ERROR_SUCCESS as LONG
}

pub unsafe extern "win64" fn ComDBClaimNextFreePort(
    h_com_db: HCOMDB,
    com_number: *mut DWORD,
) -> LONG {
    if com_number.is_null() {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    let mut st = comdb_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.is_valid_handle(h_com_db) {
        ptr::write_unaligned(com_number, 0);
        return ERROR_INVALID_PARAMETER as LONG;
    }

    for port in 1..=st.num_ports {
        if !st.is_claimed(port) {
            st.set_claimed(port, true);
            ptr::write_unaligned(com_number, port);
            return ERROR_SUCCESS as LONG;
        }
    }

    // Grow the database by 256-port increments up to COMDB_MAX_PORTS_ARBITRATED.
    if st.num_ports < COMDB_MAX_PORTS_ARBITRATED {
        let next_port = st.num_ports + 1;
        st.grow_to_fit(next_port);
        st.set_claimed(next_port, true);
        ptr::write_unaligned(com_number, next_port);
        return ERROR_SUCCESS as LONG;
    }

    ptr::write_unaligned(com_number, 0);
    ERROR_NO_MORE_ITEMS as LONG
}

pub unsafe extern "win64" fn ComDBClaimPort(
    h_com_db: HCOMDB,
    com_number: DWORD,
    force_claim: BOOL,
    forced: *mut BOOL,
) -> LONG {
    if !forced.is_null() {
        ptr::write_unaligned(forced, FALSE);
    }
    let mut st = comdb_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.is_valid_handle(h_com_db) {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    if com_number == 0 || com_number > COMDB_MAX_PORTS_ARBITRATED {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    if !st.grow_to_fit(com_number) {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    if st.is_claimed(com_number) {
        if force_claim != 0 {
            if !forced.is_null() {
                ptr::write_unaligned(forced, TRUE);
            }
            ERROR_SUCCESS as LONG
        } else {
            ERROR_SHARING_VIOLATION as LONG
        }
    } else {
        st.set_claimed(com_number, true);
        ERROR_SUCCESS as LONG
    }
}

pub unsafe extern "win64" fn ComDBReleasePort(h_com_db: HCOMDB, com_number: DWORD) -> LONG {
    let mut st = comdb_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.is_valid_handle(h_com_db) {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    if com_number == 0 || com_number > st.num_ports {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    st.set_claimed(com_number, false);
    ERROR_SUCCESS as LONG
}

pub unsafe extern "win64" fn ComDBResizeDatabase(h_com_db: HCOMDB, new_size: DWORD) -> LONG {
    let mut st = comdb_state().lock().unwrap_or_else(|e| e.into_inner());
    if !st.is_valid_handle(h_com_db) {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    // WDK spec: `new_size` must be an integer multiple of 1024, strictly greater
    // than the current size, and <= COMDB_MAX_PORTS_ARBITRATED (4096).
    if new_size == 0
        || new_size > COMDB_MAX_PORTS_ARBITRATED
        || (new_size % 1024) != 0
        || new_size <= st.num_ports
    {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    st.num_ports = new_size;
    ERROR_SUCCESS as LONG
}

pub unsafe extern "win64" fn ParallelPortPropPageProvider(
    _info: LPVOID,
    _add_fn: LPVOID,
    _lparam: LONG_PTR,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn SerialPortPropPageProvider(
    _info: LPVOID,
    _add_fn: LPVOID,
    _lparam: LONG_PTR,
) -> BOOL {
    set_last_error(ERROR_NOT_SUPPORTED);
    FALSE
}

pub unsafe extern "win64" fn PortsClassInstaller(
    _install_function: DWORD,
    _device_info_set: LPVOID,
    _device_info_data: LPVOID,
) -> DWORD {
    ERROR_DI_DO_DEFAULT
}

pub unsafe extern "win64" fn SerialDisplayAdvancedSettings(
    _parent: HWND,
    _device_info_set: LPVOID,
    _device_info_data: LPVOID,
) -> LONG {
    ERROR_NOT_SUPPORTED as LONG
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reset_db_for_test() {
        let mut st = comdb_state().lock().unwrap_or_else(|e| e.into_inner());
        st.num_ports = COMDB_MIN_PORTS_ARBITRATED;
        st.bitmap = [0u8; MAX_BITMAP_BYTES];
        st.open_handles.clear();
    }

    #[test]
    fn exports_present_in_msports_table() {
        for sym in [
            "ComDBOpen",
            "ComDBClose",
            "ComDBGetCurrentPortUsage",
            "ComDBClaimNextFreePort",
            "ComDBClaimPort",
            "ComDBReleasePort",
            "ComDBResizeDatabase",
            "ParallelPortPropPageProvider",
            "PortsClassInstaller",
            "SerialDisplayAdvancedSettings",
            "SerialPortPropPageProvider",
        ] {
            assert!(
                crate::lookup("msports.dll", sym).is_some(),
                "missing msports.dll!{sym}"
            );
        }
    }

    #[test]
    fn comdb_claim_usage_release_and_resize() {
        reset_db_for_test();
        unsafe {
            assert_eq!(ComDBOpen(ptr::null_mut()), ERROR_INVALID_PARAMETER as LONG);
            assert_eq!(ComDBClose(ptr::null_mut()), ERROR_INVALID_PARAMETER as LONG);
            assert_eq!(ComDBClose(INVALID_HANDLE_VALUE), ERROR_INVALID_PARAMETER as LONG);

            let mut db: HCOMDB = ptr::null_mut();
            assert_eq!(ComDBOpen(&mut db), ERROR_SUCCESS as LONG);
            assert!(!db.is_null());

            // Query DB size with NULL buffer
            let mut max_ports: DWORD = 0;
            assert_eq!(
                ComDBGetCurrentPortUsage(db, ptr::null_mut(), 0, CDB_REPORT_BITS, &mut max_ports),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(max_ports, COMDB_MIN_PORTS_ARBITRATED);

            // Claim next free ports sequentially: COM1, COM2, COM3
            let mut p1 = 0u32;
            let mut p2 = 0u32;
            let mut p3 = 0u32;
            assert_eq!(ComDBClaimNextFreePort(db, &mut p1), ERROR_SUCCESS as LONG);
            assert_eq!(ComDBClaimNextFreePort(db, &mut p2), ERROR_SUCCESS as LONG);
            assert_eq!(ComDBClaimNextFreePort(db, &mut p3), ERROR_SUCCESS as LONG);
            assert_eq!((p1, p2, p3), (1, 2, 3));

            // Explicit claim of COM10 + collision + force claim
            let mut forced = 99;
            assert_eq!(ComDBClaimPort(db, 10, FALSE, &mut forced), ERROR_SUCCESS as LONG);
            assert_eq!(forced, FALSE);
            assert_eq!(
                ComDBClaimPort(db, 10, FALSE, &mut forced),
                ERROR_SHARING_VIOLATION as LONG
            );
            assert_eq!(forced, FALSE);
            assert_eq!(ComDBClaimPort(db, 10, TRUE, &mut forced), ERROR_SUCCESS as LONG);
            assert_eq!(forced, TRUE);
            assert_eq!(
                ComDBClaimPort(db, 0, FALSE, ptr::null_mut()),
                ERROR_INVALID_PARAMETER as LONG
            );

            // Check CDB_REPORT_BITS bitmap: bits 0,1,2 in byte 0 (0x07), bit 1 in byte 1 (COM10 = bit 9 -> 0x02)
            let mut bits = [0u8; 32];
            assert_eq!(
                ComDBGetCurrentPortUsage(db, bits.as_mut_ptr(), 32, CDB_REPORT_BITS, &mut max_ports),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(max_ports, 256);
            assert_eq!(bits[0], 0b0000_0111);
            assert_eq!(bits[1], 0b0000_0010);

            // Check CDB_REPORT_BYTES
            let mut bytes = [0xAAu8; 16];
            assert_eq!(
                ComDBGetCurrentPortUsage(
                    db,
                    bytes.as_mut_ptr(),
                    16,
                    CDB_REPORT_BYTES,
                    &mut max_ports,
                ),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(max_ports, 16);
            assert_eq!(&bytes[..12], &[1, 1, 1, 0, 0, 0, 0, 0, 0, 1, 0, 0]);

            // Release COM2 and verify ComDBClaimNextFreePort reuses COM2
            assert_eq!(ComDBReleasePort(db, 2), ERROR_SUCCESS as LONG);
            let mut reused = 0u32;
            assert_eq!(ComDBClaimNextFreePort(db, &mut reused), ERROR_SUCCESS as LONG);
            assert_eq!(reused, 2);

            // Resize validation & growth
            assert_eq!(ComDBResizeDatabase(db, 512), ERROR_INVALID_PARAMETER as LONG);
            assert_eq!(ComDBResizeDatabase(db, 8192), ERROR_INVALID_PARAMETER as LONG);
            assert_eq!(ComDBResizeDatabase(db, 1024), ERROR_SUCCESS as LONG);
            assert_eq!(ComDBResizeDatabase(db, 1024), ERROR_INVALID_PARAMETER as LONG);
            assert_eq!(
                ComDBGetCurrentPortUsage(db, ptr::null_mut(), 0, CDB_REPORT_BITS, &mut max_ports),
                ERROR_SUCCESS as LONG
            );
            assert_eq!(max_ports, 1024);

            // Close handle and reject subsequent calls
            assert_eq!(ComDBClose(db), ERROR_SUCCESS as LONG);
            assert_eq!(ComDBClose(db), ERROR_INVALID_PARAMETER as LONG);
            assert_eq!(
                ComDBClaimNextFreePort(db, &mut p1),
                ERROR_INVALID_PARAMETER as LONG
            );

            // Installer / UI helpers
            assert_eq!(
                PortsClassInstaller(0, ptr::null_mut(), ptr::null_mut()),
                ERROR_DI_DO_DEFAULT
            );
            assert_eq!(
                ParallelPortPropPageProvider(ptr::null_mut(), ptr::null_mut(), 0),
                FALSE
            );
            assert_eq!(
                SerialPortPropPageProvider(ptr::null_mut(), ptr::null_mut(), 0),
                FALSE
            );
            assert_eq!(
                SerialDisplayAdvancedSettings(ptr::null_mut(), ptr::null_mut(), ptr::null_mut()),
                ERROR_NOT_SUPPORTED as LONG
            );
        }
    }
}
