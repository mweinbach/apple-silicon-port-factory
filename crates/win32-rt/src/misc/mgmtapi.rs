// Ported from Wine 11.23 dlls/mgmtapi/ and include/mgmtapi.h (LGPL-2.1-or-later)
//! `mgmtapi.dll`: Windows SNMP Management API.
//!
//! Provides session lifecycle (`SnmpMgrOpen`, `SnmpMgrClose`, `SnmpMgrCtl`),
//! dotted & symbolic MIB-2 OID conversion (`SnmpMgrStrToOid`, `SnmpMgrOidToStr`)
//! compatible with `snmpapi.dll`'s `SnmpUtilMemAlloc`/`SnmpUtilOidFree`, and
//! honest timeout/unavailable semantics for SNMP requests and traps when no
//! SNMP agent or Windows Trap Service is running.

#![allow(non_snake_case)]

use crate::misc::snmpapi::{
    AsnObjectIdentifier, AsnOctetString, SnmpUtilMemAlloc, SnmpVarBindList,
};
use crate::strings;
use crate::teb::set_last_error;
use crate::types::err::*;
use crate::types::*;
use std::collections::HashMap;
use std::ptr;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

pub type LPSNMP_MGR_SESSION = LPVOID;
pub type AsnInteger32 = LONG;
pub type AsnTimeticks = ULONG;
pub type AsnNetworkAddress = AsnOctetString;

// Documented mgmtapi.h control & error constants.
pub const MGMCTL_SETAGENTPORT: DWORD = 0x01;

pub const SNMP_MGMTAPI_TIMEOUT: DWORD = 40;
pub const SNMP_MGMTAPI_SELECT_FDERRORS: DWORD = 41;
pub const SNMP_MGMTAPI_TRAP_ERRORS: DWORD = 42;
pub const SNMP_MGMTAPI_TRAP_DUPINIT: DWORD = 43;
pub const SNMP_MGMTAPI_NOTRAPS: DWORD = 44;
pub const SNMP_MGMTAPI_AGAIN: DWORD = 45;
pub const SNMP_MGMTAPI_INVALID_CTL: DWORD = 46;
pub const SNMP_MGMTAPI_INVALID_SESSION: DWORD = 47;
pub const SNMP_MGMTAPI_INVALID_BUFFER: DWORD = 48;

const SNMP_PDU_GET: BYTE = 0xA0;
const SNMP_PDU_GETNEXT: BYTE = 0xA1;
const SNMP_PDU_SET: BYTE = 0xA3;
const SNMP_MAX_OID_LEN: usize = 128;

const MIB2_PREFIX: &[UINT] = &[1, 3, 6, 1, 2, 1];

struct MgrSession {
    agent: String,
    community: String,
    timeout_ms: INT,
    retries: INT,
    port: DWORD,
}

static NEXT_SESSION: AtomicUsize = AtomicUsize::new(0x5B00_0001);

fn sessions() -> &'static Mutex<HashMap<usize, MgrSession>> {
    static MAP: OnceLock<Mutex<HashMap<usize, MgrSession>>> = OnceLock::new();
    MAP.get_or_init(|| Mutex::new(HashMap::new()))
}

// Well-known Internet / MIB-2 symbolic node prefixes.
fn resolve_symbolic_prefix(tok: &str) -> Option<&'static [UINT]> {
    match tok {
        "iso" => Some(&[1]),
        "org" => Some(&[1, 3]),
        "dod" => Some(&[1, 3, 6]),
        "internet" => Some(&[1, 3, 6, 1]),
        "directory" => Some(&[1, 3, 6, 1, 1]),
        "mgmt" => Some(&[1, 3, 6, 1, 2]),
        "mib-2" | "mib_2" => Some(&[1, 3, 6, 1, 2, 1]),
        "system" => Some(&[1, 3, 6, 1, 2, 1, 1]),
        "sysDescr" => Some(&[1, 3, 6, 1, 2, 1, 1, 1]),
        "sysObjectID" => Some(&[1, 3, 6, 1, 2, 1, 1, 2]),
        "sysUpTime" => Some(&[1, 3, 6, 1, 2, 1, 1, 3]),
        "sysContact" => Some(&[1, 3, 6, 1, 2, 1, 1, 4]),
        "sysName" => Some(&[1, 3, 6, 1, 2, 1, 1, 5]),
        "sysLocation" => Some(&[1, 3, 6, 1, 2, 1, 1, 6]),
        "sysServices" => Some(&[1, 3, 6, 1, 2, 1, 1, 7]),
        "interfaces" => Some(&[1, 3, 6, 1, 2, 1, 2]),
        "at" => Some(&[1, 3, 6, 1, 2, 1, 3]),
        "ip" => Some(&[1, 3, 6, 1, 2, 1, 4]),
        "icmp" => Some(&[1, 3, 6, 1, 2, 1, 5]),
        "tcp" => Some(&[1, 3, 6, 1, 2, 1, 6]),
        "udp" => Some(&[1, 3, 6, 1, 2, 1, 7]),
        "egp" => Some(&[1, 3, 6, 1, 2, 1, 8]),
        "transmission" => Some(&[1, 3, 6, 1, 2, 1, 10]),
        "snmp" => Some(&[1, 3, 6, 1, 2, 1, 11]),
        "experimental" => Some(&[1, 3, 6, 1, 3]),
        "private" => Some(&[1, 3, 6, 1, 4]),
        "enterprises" => Some(&[1, 3, 6, 1, 4, 1]),
        _ => None,
    }
}

fn resolve_child_symbol(parent: &[UINT], tok: &str) -> Option<UINT> {
    match (parent, tok) {
        ([1], "org") => Some(3),
        ([1, 3], "dod") => Some(6),
        ([1, 3, 6], "internet") => Some(1),
        ([1, 3, 6, 1], "directory") => Some(1),
        ([1, 3, 6, 1], "mgmt") => Some(2),
        ([1, 3, 6, 1], "experimental") => Some(3),
        ([1, 3, 6, 1], "private") => Some(4),
        ([1, 3, 6, 1, 2], "mib-2" | "mib_2") => Some(1),
        ([1, 3, 6, 1, 4], "enterprises") => Some(1),
        ([1, 3, 6, 1, 2, 1], "system") => Some(1),
        ([1, 3, 6, 1, 2, 1], "interfaces") => Some(2),
        ([1, 3, 6, 1, 2, 1], "at") => Some(3),
        ([1, 3, 6, 1, 2, 1], "ip") => Some(4),
        ([1, 3, 6, 1, 2, 1], "icmp") => Some(5),
        ([1, 3, 6, 1, 2, 1], "tcp") => Some(6),
        ([1, 3, 6, 1, 2, 1], "udp") => Some(7),
        ([1, 3, 6, 1, 2, 1], "egp") => Some(8),
        ([1, 3, 6, 1, 2, 1], "transmission") => Some(10),
        ([1, 3, 6, 1, 2, 1], "snmp") => Some(11),
        ([1, 3, 6, 1, 2, 1, 1], "sysDescr") => Some(1),
        ([1, 3, 6, 1, 2, 1, 1], "sysObjectID") => Some(2),
        ([1, 3, 6, 1, 2, 1, 1], "sysUpTime") => Some(3),
        ([1, 3, 6, 1, 2, 1, 1], "sysContact") => Some(4),
        ([1, 3, 6, 1, 2, 1, 1], "sysName") => Some(5),
        ([1, 3, 6, 1, 2, 1, 1], "sysLocation") => Some(6),
        ([1, 3, 6, 1, 2, 1, 1], "sysServices") => Some(7),
        _ => None,
    }
}

fn parse_oid_str(raw: &str) -> Option<Vec<UINT>> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    let (absolute, body) = match trimmed.strip_prefix('.') {
        Some(rest) => (true, rest),
        None => (false, trimmed),
    };
    if body.is_empty() {
        return None;
    }

    let mut out = Vec::new();
    let mut parts = body.split('.');
    let first = parts.next()?;
    if first.is_empty() {
        return None;
    }

    if let Ok(num) = first.parse::<UINT>() {
        if !absolute {
            out.extend_from_slice(MIB2_PREFIX);
        }
        out.push(num);
    } else if let Some(prefix) = resolve_symbolic_prefix(first) {
        out.extend_from_slice(prefix);
    } else {
        return None;
    }

    for tok in parts {
        if tok.is_empty() {
            return None;
        }
        if let Ok(num) = tok.parse::<UINT>() {
            out.push(num);
        } else if let Some(sub) = resolve_child_symbol(&out, tok) {
            out.push(sub);
        } else {
            return None;
        }
        if out.len() > SNMP_MAX_OID_LEN {
            return None;
        }
    }

    if out.is_empty() || out.len() > SNMP_MAX_OID_LEN {
        return None;
    }
    Some(out)
}

pub unsafe extern "win64" fn SnmpMgrOpen(
    lp_agent_address: LPSTR,
    lp_agent_community: LPSTR,
    n_time_out: INT,
    n_retries: INT,
) -> LPSNMP_MGR_SESSION {
    if lp_agent_address.is_null() || lp_agent_community.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return ptr::null_mut();
    }
    let agent = strings::from_ansi(lp_agent_address);
    if agent.trim().is_empty() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return ptr::null_mut();
    }
    let community = strings::from_ansi(lp_agent_community);
    let handle = NEXT_SESSION.fetch_add(1, Ordering::AcqRel);
    let mut map = sessions().lock().unwrap_or_else(|e| e.into_inner());
    map.insert(
        handle,
        MgrSession {
            agent,
            community,
            timeout_ms: n_time_out,
            retries: n_retries,
            port: 161,
        },
    );
    handle as LPSNMP_MGR_SESSION
}

pub unsafe extern "win64" fn SnmpMgrClose(session: LPSNMP_MGR_SESSION) -> BOOL {
    if session.is_null() {
        set_last_error(SNMP_MGMTAPI_INVALID_SESSION);
        return FALSE;
    }
    let mut map = sessions().lock().unwrap_or_else(|e| e.into_inner());
    if map.remove(&(session as usize)).is_some() {
        TRUE
    } else {
        set_last_error(SNMP_MGMTAPI_INVALID_SESSION);
        FALSE
    }
}

pub unsafe extern "win64" fn SnmpMgrCtl(
    session: LPSNMP_MGR_SESSION,
    dw_ctl_code: DWORD,
    lpv_in_buffer: LPVOID,
    cb_in_buffer: DWORD,
    _lpv_out_buffer: LPVOID,
    _cb_out_buffer: DWORD,
    lpdw_bytes_needed: *mut DWORD,
) -> BOOL {
    if session.is_null() {
        set_last_error(SNMP_MGMTAPI_INVALID_SESSION);
        return FALSE;
    }
    let mut map = sessions().lock().unwrap_or_else(|e| e.into_inner());
    let Some(entry) = map.get_mut(&(session as usize)) else {
        set_last_error(SNMP_MGMTAPI_INVALID_SESSION);
        return FALSE;
    };
    match dw_ctl_code {
        MGMCTL_SETAGENTPORT => {
            if !lpdw_bytes_needed.is_null() {
                ptr::write_unaligned(lpdw_bytes_needed, std::mem::size_of::<DWORD>() as DWORD);
            }
            if lpv_in_buffer.is_null() || (cb_in_buffer as usize) < std::mem::size_of::<DWORD>() {
                set_last_error(SNMP_MGMTAPI_INVALID_BUFFER);
                return FALSE;
            }
            let port = ptr::read_unaligned(lpv_in_buffer as *const DWORD);
            if port == 0 || port > 65535 {
                set_last_error(ERROR_INVALID_PARAMETER);
                return FALSE;
            }
            entry.port = port;
            let _ = (&entry.agent, &entry.community, entry.timeout_ms, entry.retries);
            TRUE
        }
        _ => {
            set_last_error(SNMP_MGMTAPI_INVALID_CTL);
            FALSE
        }
    }
}

pub unsafe extern "win64" fn SnmpMgrRequest(
    session: LPSNMP_MGR_SESSION,
    request_type: BYTE,
    variable_bindings: *mut SnmpVarBindList,
    error_status: *mut AsnInteger32,
    error_index: *mut AsnInteger32,
) -> BOOL {
    if !error_status.is_null() {
        ptr::write_unaligned(error_status, 0);
    }
    if !error_index.is_null() {
        ptr::write_unaligned(error_index, 0);
    }
    if session.is_null() {
        set_last_error(SNMP_MGMTAPI_INVALID_SESSION);
        return FALSE;
    }
    {
        let map = sessions().lock().unwrap_or_else(|e| e.into_inner());
        if !map.contains_key(&(session as usize)) {
            set_last_error(SNMP_MGMTAPI_INVALID_SESSION);
            return FALSE;
        }
    }
    if variable_bindings.is_null() || error_status.is_null() || error_index.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    if request_type != SNMP_PDU_GET
        && request_type != SNMP_PDU_GETNEXT
        && request_type != SNMP_PDU_SET
    {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    // No SNMP agent reachable in this runtime environment.
    set_last_error(SNMP_MGMTAPI_TIMEOUT);
    FALSE
}

pub unsafe extern "win64" fn SnmpMgrStrToOid(
    string: LPCSTR,
    oid: *mut AsnObjectIdentifier,
) -> BOOL {
    if string.is_null() || oid.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let raw = strings::from_ansi(string);
    let Some(ids) = parse_oid_str(&raw) else {
        ptr::write_unaligned(oid, AsnObjectIdentifier { idLength: 0, ids: ptr::null_mut() });
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    };
    let byte_len = ids.len() * std::mem::size_of::<UINT>();
    let mem = SnmpUtilMemAlloc(byte_len as UINT) as *mut UINT;
    if mem.is_null() {
        ptr::write_unaligned(oid, AsnObjectIdentifier { idLength: 0, ids: ptr::null_mut() });
        return FALSE;
    }
    ptr::copy_nonoverlapping(ids.as_ptr() as *const u8, mem as *mut u8, byte_len);
    ptr::write_unaligned(
        oid,
        AsnObjectIdentifier {
            idLength: ids.len() as UINT,
            ids: mem,
        },
    );
    TRUE
}

pub unsafe extern "win64" fn SnmpMgrOidToStr(
    oid: *const AsnObjectIdentifier,
    string: *mut LPSTR,
) -> BOOL {
    if !string.is_null() {
        ptr::write_unaligned(string, ptr::null_mut());
    }
    if oid.is_null() || string.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let o = ptr::read_unaligned(oid);
    if o.idLength == 0 || o.ids.is_null() || (o.idLength as usize) > SNMP_MAX_OID_LEN {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    let mut formatted = String::new();
    for i in 0..(o.idLength as usize) {
        formatted.push('.');
        let sub = ptr::read_unaligned(o.ids.add(i));
        formatted.push_str(&sub.to_string());
    }
    let mut bytes = formatted.into_bytes();
    bytes.push(0);
    let mem = SnmpUtilMemAlloc(bytes.len() as UINT) as LPSTR;
    if mem.is_null() {
        return FALSE;
    }
    ptr::copy_nonoverlapping(bytes.as_ptr(), mem, bytes.len());
    ptr::write_unaligned(string, mem);
    TRUE
}

pub unsafe extern "win64" fn SnmpMgrTrapListen(ph_trap_available: *mut HANDLE) -> BOOL {
    if !ph_trap_available.is_null() {
        ptr::write_unaligned(ph_trap_available, ptr::null_mut());
    }
    if ph_trap_available.is_null() {
        set_last_error(ERROR_INVALID_PARAMETER);
        return FALSE;
    }
    set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
    FALSE
}

pub unsafe extern "win64" fn SnmpMgrGetTrap(
    _enterprise: *mut AsnObjectIdentifier,
    _ip_address: *mut AsnNetworkAddress,
    _generic_trap: *mut AsnInteger32,
    _specific_trap: *mut AsnInteger32,
    _time_stamp: *mut AsnTimeticks,
    _variable_bindings: *mut SnmpVarBindList,
) -> BOOL {
    set_last_error(SNMP_MGMTAPI_NOTRAPS);
    FALSE
}

pub unsafe extern "win64" fn SnmpMgrGetTrapEx(
    _enterprise: *mut AsnObjectIdentifier,
    _agent_address: *mut AsnNetworkAddress,
    _source_address: *mut AsnNetworkAddress,
    _generic_trap: *mut AsnInteger32,
    _specific_trap: *mut AsnInteger32,
    _community: *mut AsnOctetString,
    _time_stamp: *mut AsnTimeticks,
    _variable_bindings: *mut SnmpVarBindList,
) -> BOOL {
    set_last_error(SNMP_MGMTAPI_NOTRAPS);
    FALSE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::snmpapi::{SnmpUtilMemFree, SnmpUtilOidFree};
    use crate::teb::last_error;

    #[test]
    fn exports_present_in_mgmtapi_table() {
        for sym in [
            "SnmpMgrOpen",
            "SnmpMgrClose",
            "SnmpMgrCtl",
            "SnmpMgrRequest",
            "SnmpMgrStrToOid",
            "SnmpMgrOidToStr",
            "SnmpMgrTrapListen",
            "SnmpMgrGetTrap",
            "SnmpMgrGetTrapEx",
        ] {
            assert!(
                crate::lookup("mgmtapi.dll", sym).is_some(),
                "missing mgmtapi.dll!{sym}"
            );
        }
    }

    #[test]
    fn oid_str_roundtrip_and_symbolic_mib2() {
        unsafe {
            let mut oid = AsnObjectIdentifier { idLength: 0, ids: ptr::null_mut() };
            assert_eq!(
                SnmpMgrStrToOid(b".1.3.6.1.2.1.1.1.0\0".as_ptr(), &mut oid),
                TRUE
            );
            assert_eq!(oid.idLength, 9);
            assert!(!oid.ids.is_null());
            let mut out_str: LPSTR = ptr::null_mut();
            assert_eq!(SnmpMgrOidToStr(&oid, &mut out_str), TRUE);
            assert!(!out_str.is_null());
            assert_eq!(strings::from_ansi(out_str), ".1.3.6.1.2.1.1.1.0");
            SnmpUtilMemFree(out_str as LPVOID);
            SnmpUtilOidFree(&mut oid);

            // Symbolic MIB-2 relative path
            assert_eq!(
                SnmpMgrStrToOid(b"system.sysDescr.0\0".as_ptr(), &mut oid),
                TRUE
            );
            assert_eq!(SnmpMgrOidToStr(&oid, &mut out_str), TRUE);
            assert_eq!(strings::from_ansi(out_str), ".1.3.6.1.2.1.1.1.0");
            SnmpUtilMemFree(out_str as LPVOID);
            SnmpUtilOidFree(&mut oid);

            // Relative numeric path without leading '.' prepends MIB-2 (1.3.6.1.2.1)
            assert_eq!(SnmpMgrStrToOid(b"1.1.0\0".as_ptr(), &mut oid), TRUE);
            assert_eq!(SnmpMgrOidToStr(&oid, &mut out_str), TRUE);
            assert_eq!(strings::from_ansi(out_str), ".1.3.6.1.2.1.1.1.0");
            SnmpUtilMemFree(out_str as LPVOID);
            SnmpUtilOidFree(&mut oid);

            // Invalid inputs
            assert_eq!(SnmpMgrStrToOid(b"not_an_oid\0".as_ptr(), &mut oid), FALSE);
            assert_eq!(SnmpMgrStrToOid(ptr::null(), &mut oid), FALSE);
            assert_eq!(SnmpMgrOidToStr(ptr::null(), &mut out_str), FALSE);
        }
    }

    #[test]
    fn session_lifecycle_ctl_request_and_traps() {
        unsafe {
            assert!(SnmpMgrOpen(ptr::null_mut(), b"public\0".as_ptr() as LPSTR, 1000, 2).is_null());
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);

            let sess = SnmpMgrOpen(
                b"127.0.0.1\0".as_ptr() as LPSTR,
                b"public\0".as_ptr() as LPSTR,
                1000,
                1,
            );
            assert!(!sess.is_null());

            let mut port: DWORD = 1161;
            let mut needed: DWORD = 0;
            assert_eq!(
                SnmpMgrCtl(
                    sess,
                    MGMCTL_SETAGENTPORT,
                    &mut port as *mut DWORD as LPVOID,
                    4,
                    ptr::null_mut(),
                    0,
                    &mut needed,
                ),
                TRUE
            );
            assert_eq!(needed, 4);

            assert_eq!(
                SnmpMgrCtl(sess, 0x99, ptr::null_mut(), 0, ptr::null_mut(), 0, ptr::null_mut()),
                FALSE
            );
            assert_eq!(last_error(), SNMP_MGMTAPI_INVALID_CTL);

            let mut vbl = SnmpVarBindList { list: ptr::null_mut(), len: 0 };
            let mut err_status: AsnInteger32 = 99;
            let mut err_index: AsnInteger32 = 99;
            assert_eq!(
                SnmpMgrRequest(sess, SNMP_PDU_GET, &mut vbl, &mut err_status, &mut err_index),
                FALSE
            );
            assert_eq!(last_error(), SNMP_MGMTAPI_TIMEOUT);
            assert_eq!((err_status, err_index), (0, 0));

            assert_eq!(SnmpMgrClose(sess), TRUE);
            assert_eq!(SnmpMgrClose(sess), FALSE);
            assert_eq!(last_error(), SNMP_MGMTAPI_INVALID_SESSION);

            let mut h: HANDLE = 0x1234usize as HANDLE;
            assert_eq!(SnmpMgrTrapListen(&mut h), FALSE);
            assert!(h.is_null());
            assert_eq!(last_error(), ERROR_CALL_NOT_IMPLEMENTED);

            assert_eq!(
                SnmpMgrGetTrap(
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                ),
                FALSE
            );
            assert_eq!(last_error(), SNMP_MGMTAPI_NOTRAPS);

            assert_eq!(
                SnmpMgrGetTrapEx(
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null_mut(),
                ),
                FALSE
            );
            assert_eq!(last_error(), SNMP_MGMTAPI_NOTRAPS);
        }
    }
}
