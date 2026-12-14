//! Process-local guest server/workstation transport catalogs and emulated
//! server computer-name bindings (`NetServerTransport*`,
//! `NetServerComputerName*`, `NetWkstaTransport*`).
//!
//! References:
//! - MinGW-w64 public-domain `lmserver.h` (`SERVER_TRANSPORT_INFO_{0,1,2,3}`,
//!   `SVTI2_REMAP_PIPE_NAMES`, `NetServerTransport*`, `NetServerComputerName*`),
//!   `lmwksta.h` (`WKSTA_TRANSPORT_INFO_0`, `TRANSPORT_*_PARMNUM`,
//!   `NetWkstaTransport*`), `lmuseflg.h` (`USE_*FORCE`), `lmerr.h`, `lmcons.h`
//! - `[MS-SRVS]` 2.2.4.22-25 (`SERVER_TRANSPORT_INFO_{0,1,2,3}`), 3.1.4.28-31
//!   (`NetrServerTransportAdd`/`Enum`/`Del`/`AddEx`)
//! - `[MS-WKST]` 2.2.5.10 (`WKSTA_TRANSPORT_INFO_0`), 3.2.4.5-7
//!   (`NetrWkstaTransportEnum`/`Add`/`Del`)
//! - Wine 12.0-rc2 `dlls/{netapi32,srvcli,wkscli}/*.spec`
//!
//! Scope and limits:
//! - All transport bindings and emulated server names live strictly in
//!   process-local guest memory.
//! - No SMB server/redirector socket, NetBIOS name registration, DNS alias,
//!   or host network configuration is created.
//! - Virtual circuit counts (`svti*_numberofvcs`, `wkti0_number_of_vcs`) are
//!   always reported as `0`.
//! - `NetServerTransportAddEx` level 3 rejects non-empty passwords
//!   (`svti3_passwordlength > 0`) with `ERROR_NOT_SUPPORTED` because no
//!   transport credential authentication exists in guest-local mode.
//! - Remote `servername` targets always fail with `NERR_INVALID_COMPUTER`.

use super::*;
use crate::misc::mswsock::storage::{bytes as read_bytes, read, string, writable};
use std::mem::{offset_of, size_of};
use std::ptr::null_mut;

// Constants verified against MinGW-w64 lmserver.h / lmwksta.h / lmuseflg.h / lmerr.h
// and [MS-SRVS] 2.2.4.24.
const SVTI2_REMAP_PIPE_NAMES: DWORD = 0x0000_0002;
const SVTI2_SCOPED_NAME: DWORD = 0x0000_0004;
const SVTI2_CLUSTER_NAME: DWORD = 0x0000_0008;
const SVTI2_CLUSTER_DNN_NAME: DWORD = 0x0000_0010;
const SVTI2_VALID_FLAGS: DWORD =
    SVTI2_REMAP_PIPE_NAMES | SVTI2_SCOPED_NAME | SVTI2_CLUSTER_NAME | SVTI2_CLUSTER_DNN_NAME;

const TRANSPORT_NAME_PARMNUM: DWORD = 202;
const PARM_ERROR_UNKNOWN: DWORD = u32::MAX;

const USE_NOFORCE: DWORD = 0;
const USE_FORCE: DWORD = 1;
const USE_LOTS_OF_FORCE: DWORD = 2;

const NERR_USE_NOT_FOUND: DWORD = NERR_BASE + 150; // 2250
const NERR_DUPLICATE_NAME: DWORD = NERR_BASE + 197; // 2297

const NETBIOS_NAME_LEN: usize = 16;
const MAX_TRANSPORT_NAME_LEN: usize = 260;
const MAX_TRANSPORT_ADDR_BYTES: usize = 256;
const MAX_TRANSPORTS: usize = 256;

// ---------------------------------------------------------------------------
// Exact Win64 (LLP64) structures (lmserver.h / lmwksta.h)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ServerTransportInfo0 {
    pub svti0_numberofvcs: DWORD,
    pub svti0_transportname: LPWSTR,
    pub svti0_transportaddress: *mut u8,
    pub svti0_transportaddresslength: DWORD,
    pub svti0_networkaddress: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ServerTransportInfo1 {
    pub svti1_numberofvcs: DWORD,
    pub svti1_transportname: LPWSTR,
    pub svti1_transportaddress: *mut u8,
    pub svti1_transportaddresslength: DWORD,
    pub svti1_networkaddress: LPWSTR,
    pub svti1_domain: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ServerTransportInfo2 {
    pub svti2_numberofvcs: DWORD,
    pub svti2_transportname: LPWSTR,
    pub svti2_transportaddress: *mut u8,
    pub svti2_transportaddresslength: DWORD,
    pub svti2_networkaddress: LPWSTR,
    pub svti2_domain: LPWSTR,
    pub svti2_flags: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ServerTransportInfo3 {
    pub svti3_numberofvcs: DWORD,
    pub svti3_transportname: LPWSTR,
    pub svti3_transportaddress: *mut u8,
    pub svti3_transportaddresslength: DWORD,
    pub svti3_networkaddress: LPWSTR,
    pub svti3_domain: LPWSTR,
    pub svti3_flags: DWORD,
    pub svti3_passwordlength: DWORD,
    pub svti3_password: [u8; 256],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WkstaTransportInfo0 {
    pub wkti0_quality_of_service: DWORD,
    pub wkti0_number_of_vcs: DWORD,
    pub wkti0_transport_name: LPWSTR,
    pub wkti0_transport_address: LPWSTR,
    pub wkti0_wan_ish: BOOL,
}

const _: () = {
    assert!(size_of::<ServerTransportInfo0>() == 40);
    assert!(offset_of!(ServerTransportInfo0, svti0_transportname) == 8);
    assert!(offset_of!(ServerTransportInfo0, svti0_transportaddress) == 16);
    assert!(offset_of!(ServerTransportInfo0, svti0_transportaddresslength) == 24);
    assert!(offset_of!(ServerTransportInfo0, svti0_networkaddress) == 32);

    assert!(size_of::<ServerTransportInfo1>() == 48);
    assert!(offset_of!(ServerTransportInfo1, svti1_domain) == 40);

    assert!(size_of::<ServerTransportInfo2>() == 56);
    assert!(offset_of!(ServerTransportInfo2, svti2_flags) == 48);

    assert!(size_of::<ServerTransportInfo3>() == 312);
    assert!(offset_of!(ServerTransportInfo3, svti3_flags) == 48);
    assert!(offset_of!(ServerTransportInfo3, svti3_passwordlength) == 52);
    assert!(offset_of!(ServerTransportInfo3, svti3_password) == 56);

    assert!(size_of::<WkstaTransportInfo0>() == 32);
    assert!(offset_of!(WkstaTransportInfo0, wkti0_number_of_vcs) == 4);
    assert!(offset_of!(WkstaTransportInfo0, wkti0_transport_name) == 8);
    assert!(offset_of!(WkstaTransportInfo0, wkti0_transport_address) == 16);
    assert!(offset_of!(WkstaTransportInfo0, wkti0_wan_ish) == 24);
};

// ---------------------------------------------------------------------------
// Process-local state
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct ServerTransportRecord {
    transport_name: String,
    transport_address: Vec<u8>,
    network_address: String,
    domain: String,
}

#[derive(Clone)]
struct WkstaTransportRecord {
    quality_of_service: DWORD,
    transport_name: String,
    transport_address: String,
    wan_ish: bool,
}

static SERVER_TRANSPORTS: Mutex<Vec<ServerTransportRecord>> = Mutex::new(Vec::new());
static WKSTA_TRANSPORTS: Mutex<Vec<WkstaTransportRecord>> = Mutex::new(Vec::new());

// ---------------------------------------------------------------------------
// Helpers
// ---------------------------------------------------------------------------

fn encode_netbios_computer_name(name: &str) -> Result<Vec<u8>, DWORD> {
    let wide = crate::strings::to_wide_z(name);
    let units = unsafe { checked_name(wide.as_ptr(), NAMETYPE_COMPUTER) }?;
    if units.is_empty() || units.len() > NETBIOS_NAME_LEN - 1 {
        return Err(ERROR_INVALID_NAME);
    }
    let mut out = vec![b' '; NETBIOS_NAME_LEN];
    for (i, &u) in units.iter().enumerate() {
        let up = crate::strings::wupper(u);
        if up > 0x7F {
            return Err(ERROR_INVALID_NAME);
        }
        out[i] = up as u8;
    }
    Ok(out)
}

fn default_host_netbios_address() -> Vec<u8> {
    let host = host_computer_name();
    encode_netbios_computer_name(&host).unwrap_or_else(|_| {
        let mut out = vec![b' '; NETBIOS_NAME_LEN];
        for (i, b) in host.bytes().take(NETBIOS_NAME_LEN - 1).enumerate() {
            out[i] = b.to_ascii_uppercase();
        }
        out
    })
}

unsafe fn read_server_transport_common(
    transport_name_ptr: LPWSTR,
    transport_address_ptr: *mut u8,
    transport_address_len: DWORD,
    network_address_ptr: LPWSTR,
    domain_ptr: Option<LPWSTR>,
    flags: DWORD,
) -> Result<ServerTransportRecord, DWORD> {
    if flags & !SVTI2_VALID_FLAGS != 0 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if transport_name_ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let transport_name =
        string(transport_name_ptr.cast(), true).map_err(|_| ERROR_INVALID_PARAMETER)?;
    if transport_name.is_empty() || transport_name.encode_utf16().count() > MAX_TRANSPORT_NAME_LEN {
        return Err(ERROR_INVALID_PARAMETER);
    }

    let transport_address = if transport_address_len == 0 {
        if !transport_address_ptr.is_null() {
            return Err(ERROR_INVALID_PARAMETER);
        }
        default_host_netbios_address()
    } else {
        if transport_address_ptr.is_null()
            || (transport_address_len as usize) > MAX_TRANSPORT_ADDR_BYTES
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        read_bytes(transport_address_ptr, transport_address_len)
            .map_err(|_| ERROR_INVALID_PARAMETER)?
    };

    let network_address = if network_address_ptr.is_null() {
        String::new()
    } else {
        let s = string(network_address_ptr.cast(), true).map_err(|_| ERROR_INVALID_PARAMETER)?;
        if s.encode_utf16().count() > MAX_TRANSPORT_NAME_LEN {
            return Err(ERROR_INVALID_PARAMETER);
        }
        s
    };

    let domain = match domain_ptr {
        Some(ptr) if !ptr.is_null() => {
            let s = string(ptr.cast(), true).map_err(|_| ERROR_INVALID_PARAMETER)?;
            if s.is_empty() {
                workgroup()
            } else {
                let wide = crate::strings::to_wide_z(&s);
                checked_name(wide.as_ptr(), NAMETYPE_DOMAIN).map_err(|_| ERROR_INVALID_NAME)?;
                s
            }
        }
        _ => workgroup(),
    };

    Ok(ServerTransportRecord {
        transport_name,
        transport_address,
        network_address,
        domain,
    })
}

unsafe fn parse_server_transport_input(
    level: DWORD,
    bufptr: *const u8,
) -> Result<ServerTransportRecord, DWORD> {
    match level {
        0 => {
            let row =
                read(bufptr.cast::<ServerTransportInfo0>()).map_err(|_| ERROR_INVALID_PARAMETER)?;
            read_server_transport_common(
                row.svti0_transportname,
                row.svti0_transportaddress,
                row.svti0_transportaddresslength,
                row.svti0_networkaddress,
                None,
                0,
            )
        }
        1 => {
            let row =
                read(bufptr.cast::<ServerTransportInfo1>()).map_err(|_| ERROR_INVALID_PARAMETER)?;
            read_server_transport_common(
                row.svti1_transportname,
                row.svti1_transportaddress,
                row.svti1_transportaddresslength,
                row.svti1_networkaddress,
                Some(row.svti1_domain),
                0,
            )
        }
        2 => {
            let row =
                read(bufptr.cast::<ServerTransportInfo2>()).map_err(|_| ERROR_INVALID_PARAMETER)?;
            read_server_transport_common(
                row.svti2_transportname,
                row.svti2_transportaddress,
                row.svti2_transportaddresslength,
                row.svti2_networkaddress,
                Some(row.svti2_domain),
                row.svti2_flags,
            )
        }
        3 => {
            let row =
                read(bufptr.cast::<ServerTransportInfo3>()).map_err(|_| ERROR_INVALID_PARAMETER)?;
            if row.svti3_passwordlength as usize > row.svti3_password.len() {
                return Err(ERROR_INVALID_PARAMETER);
            }
            if row.svti3_passwordlength != 0 {
                // Guest-local mode does not authenticate transport credentials.
                return Err(ERROR_NOT_SUPPORTED);
            }
            read_server_transport_common(
                row.svti3_transportname,
                row.svti3_transportaddress,
                row.svti3_transportaddresslength,
                row.svti3_networkaddress,
                Some(row.svti3_domain),
                row.svti3_flags,
            )
        }
        _ => Err(ERROR_INVALID_LEVEL),
    }
}

fn insert_server_transport(record: ServerTransportRecord) -> DWORD {
    let mut rows = SERVER_TRANSPORTS.lock().unwrap_or_else(|e| e.into_inner());
    if rows.iter().any(|r| {
        accounts::compare(&r.transport_name, &record.transport_name).is_eq()
            && r.transport_address == record.transport_address
    }) {
        return NERR_DUPLICATE_NAME;
    }
    if rows.len() >= MAX_TRANSPORTS || rows.try_reserve(1).is_err() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    rows.push(record);
    NERR_SUCCESS
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs — Server Transports & Emulated Names (netapi32 / srvcli)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NetServerTransportAdd(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *const u8,
) -> DWORD {
    if level != 0 {
        return ERROR_INVALID_LEVEL;
    }
    if bufptr.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }
    let record = match parse_server_transport_input(0, bufptr) {
        Ok(r) => r,
        Err(code) => return code,
    };
    insert_server_transport(record)
}

pub unsafe extern "win64" fn NetServerTransportAddEx(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *const u8,
) -> DWORD {
    if !matches!(level, 0 | 1 | 2 | 3) {
        return ERROR_INVALID_LEVEL;
    }
    if bufptr.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }
    let record = match parse_server_transport_input(level, bufptr) {
        Ok(r) => r,
        Err(code) => return code,
    };
    insert_server_transport(record)
}

pub unsafe extern "win64" fn NetServerTransportDel(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *const u8,
) -> DWORD {
    if !matches!(level, 0 | 1) {
        return ERROR_INVALID_LEVEL;
    }
    if bufptr.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }
    let (transport_name, transport_address, domain_filter) = match level {
        0 => {
            let Ok(row) = read(bufptr.cast::<ServerTransportInfo0>()) else {
                return ERROR_INVALID_PARAMETER;
            };
            let Ok(rec) = read_server_transport_common(
                row.svti0_transportname,
                row.svti0_transportaddress,
                row.svti0_transportaddresslength,
                row.svti0_networkaddress,
                None,
                0,
            ) else {
                return ERROR_INVALID_PARAMETER;
            };
            (rec.transport_name, rec.transport_address, None)
        }
        1 => {
            let Ok(row) = read(bufptr.cast::<ServerTransportInfo1>()) else {
                return ERROR_INVALID_PARAMETER;
            };
            let dom_filter = if row.svti1_domain.is_null() {
                None
            } else {
                let Ok(s) = string(row.svti1_domain.cast(), true) else {
                    return ERROR_INVALID_PARAMETER;
                };
                if s.is_empty() {
                    None
                } else {
                    Some(s)
                }
            };
            let Ok(rec) = read_server_transport_common(
                row.svti1_transportname,
                row.svti1_transportaddress,
                row.svti1_transportaddresslength,
                row.svti1_networkaddress,
                None,
                0,
            ) else {
                return ERROR_INVALID_PARAMETER;
            };
            (rec.transport_name, rec.transport_address, dom_filter)
        }
        _ => return ERROR_INVALID_LEVEL,
    };

    let mut rows = SERVER_TRANSPORTS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(pos) = rows.iter().position(|r| {
        accounts::compare(&r.transport_name, &transport_name).is_eq()
            && r.transport_address == transport_address
            && domain_filter
                .as_ref()
                .is_none_or(|d| accounts::compare(&r.domain, d).is_eq())
    }) else {
        return NERR_NET_NAME_NOT_FOUND;
    };
    rows.remove(pos);
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetServerTransportEnum(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resumehandle: *mut DWORD,
) -> DWORD {
    if writable(bufptr, 1).is_err()
        || writable(entriesread, 1).is_err()
        || writable(totalentries, 1).is_err()
        || (!resumehandle.is_null() && writable(resumehandle, 1).is_err())
    {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(null_mut());
    entriesread.write_unaligned(0);
    totalentries.write_unaligned(0);
    if !matches!(level, 0 | 1) {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }

    let start = if resumehandle.is_null() {
        0usize
    } else {
        resumehandle.read_unaligned() as usize
    };
    let rows = SERVER_TRANSPORTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if start >= rows.len() {
        if !resumehandle.is_null() {
            resumehandle.write_unaligned(0);
        }
        return NERR_SUCCESS;
    }

    let slice = &rows[start..];
    let remaining = slice.len() as DWORD;
    let width = if level == 0 {
        size_of::<ServerTransportInfo0>()
    } else {
        size_of::<ServerTransportInfo1>()
    };

    let mut total_bytes = 0usize;
    let mut count = 0usize;
    for row in slice {
        let mut entry_bytes = match width
            .checked_add(wstr_bytes(&row.transport_name))
            .and_then(|v| v.checked_add(wstr_bytes(&row.network_address)))
            .and_then(|v| v.checked_add(row.transport_address.len()))
        {
            Some(v) => v,
            None => return ERROR_NOT_ENOUGH_MEMORY,
        };
        if level == 1 {
            let Some(v) = entry_bytes.checked_add(wstr_bytes(&row.domain)) else {
                return ERROR_NOT_ENOUGH_MEMORY;
            };
            entry_bytes = v;
        }
        let Some(next) = total_bytes.checked_add(entry_bytes) else {
            return ERROR_NOT_ENOUGH_MEMORY;
        };
        if prefmaxlen != MAX_PREFERRED_LENGTH && next > prefmaxlen as usize {
            break;
        }
        total_bytes = next;
        count += 1;
    }

    if count == 0 {
        totalentries.write_unaligned(remaining);
        return NERR_BUF_TOO_SMALL;
    }

    let mut p = match NetBufPacker::alloc(total_bytes, count * width) {
        Ok(p) => p,
        Err(code) => return code,
    };

    // Pack all UTF-16 strings before raw transport-address byte slices so every
    // LPWSTR remains 2-byte aligned even if a transport address has odd length.
    let mut str_ptrs: Vec<(LPWSTR, LPWSTR, LPWSTR)> = Vec::new();
    if str_ptrs.try_reserve_exact(count).is_err() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    for row in &slice[..count] {
        let tname = p.push_wstr(&row.transport_name);
        let naddr = p.push_wstr(&row.network_address);
        let dom = if level == 1 {
            p.push_wstr(&row.domain)
        } else {
            null_mut()
        };
        str_ptrs.push((tname, naddr, dom));
    }

    for (i, (row, (tname, naddr, dom))) in slice[..count].iter().zip(str_ptrs).enumerate() {
        let taddr = if row.transport_address.is_empty() {
            null_mut()
        } else {
            p.push_bytes(&row.transport_address)
        };
        let taddr_len = row.transport_address.len() as DWORD;
        if level == 0 {
            p.base()
                .add(i * width)
                .cast::<ServerTransportInfo0>()
                .write_unaligned(ServerTransportInfo0 {
                    svti0_numberofvcs: 0,
                    svti0_transportname: tname,
                    svti0_transportaddress: taddr,
                    svti0_transportaddresslength: taddr_len,
                    svti0_networkaddress: naddr,
                });
        } else {
            p.base()
                .add(i * width)
                .cast::<ServerTransportInfo1>()
                .write_unaligned(ServerTransportInfo1 {
                    svti1_numberofvcs: 0,
                    svti1_transportname: tname,
                    svti1_transportaddress: taddr,
                    svti1_transportaddresslength: taddr_len,
                    svti1_networkaddress: naddr,
                    svti1_domain: dom,
                });
        }
    }

    let status = p.publish(bufptr);
    if status != NERR_SUCCESS {
        return status;
    }
    entriesread.write_unaligned(count as DWORD);
    totalentries.write_unaligned(remaining);
    if start + count < rows.len() {
        if !resumehandle.is_null() {
            resumehandle.write_unaligned((start + count) as DWORD);
        }
        ERROR_MORE_DATA
    } else {
        if !resumehandle.is_null() {
            resumehandle.write_unaligned(0);
        }
        NERR_SUCCESS
    }
}

pub unsafe extern "win64" fn NetServerComputerNameAdd(
    server_name: LPCWSTR,
    emulated_domain_name: LPCWSTR,
    emulated_server_name: LPCWSTR,
) -> DWORD {
    if emulated_server_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(code) = local_request(server_name) {
        return code;
    }
    let Ok(emulated) = string(emulated_server_name.cast(), true) else {
        return ERROR_INVALID_PARAMETER;
    };
    if emulated.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let target_addr = match encode_netbios_computer_name(&emulated) {
        Ok(addr) => addr,
        Err(_) => return ERROR_INVALID_PARAMETER,
    };

    let domain = if emulated_domain_name.is_null() {
        workgroup()
    } else {
        let Ok(s) = string(emulated_domain_name.cast(), true) else {
            return ERROR_INVALID_PARAMETER;
        };
        if s.is_empty() {
            workgroup()
        } else {
            let wide = crate::strings::to_wide_z(&s);
            if checked_name(wide.as_ptr(), NAMETYPE_DOMAIN).is_err() {
                return ERROR_INVALID_PARAMETER;
            }
            s
        }
    };

    let mut rows = SERVER_TRANSPORTS.lock().unwrap_or_else(|e| e.into_inner());
    let mut unique_transports: Vec<(String, String)> = Vec::new();
    for r in rows.iter() {
        if !unique_transports
            .iter()
            .any(|(tn, _)| accounts::compare(tn, &r.transport_name).is_eq())
        {
            unique_transports.push((r.transport_name.clone(), r.network_address.clone()));
        }
    }
    if unique_transports.is_empty() {
        return NERR_NET_NAME_NOT_FOUND;
    }

    let mut to_add = Vec::new();
    for (tname, naddr) in unique_transports {
        let already = rows.iter().any(|r| {
            accounts::compare(&r.transport_name, &tname).is_eq()
                && r.transport_address == target_addr
        });
        if !already {
            to_add.push(ServerTransportRecord {
                transport_name: tname,
                transport_address: target_addr.clone(),
                network_address: naddr,
                domain: domain.clone(),
            });
        }
    }
    if to_add.is_empty() {
        return NERR_DUPLICATE_NAME;
    }
    if rows.len().saturating_add(to_add.len()) > MAX_TRANSPORTS
        || rows.try_reserve(to_add.len()).is_err()
    {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    rows.extend(to_add);
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetServerComputerNameDel(
    server_name: LPCWSTR,
    emulated_server_name: LPCWSTR,
) -> DWORD {
    if emulated_server_name.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(code) = local_request(server_name) {
        return code;
    }
    let Ok(emulated) = string(emulated_server_name.cast(), true) else {
        return ERROR_INVALID_PARAMETER;
    };
    if emulated.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let target_addr = match encode_netbios_computer_name(&emulated) {
        Ok(addr) => addr,
        Err(_) => return ERROR_INVALID_PARAMETER,
    };
    if target_addr == default_host_netbios_address() {
        return ERROR_INVALID_PARAMETER;
    }

    let mut rows = SERVER_TRANSPORTS.lock().unwrap_or_else(|e| e.into_inner());
    let before = rows.len();
    rows.retain(|r| r.transport_address != target_addr);
    if rows.len() == before {
        return NERR_NET_NAME_NOT_FOUND;
    }
    NERR_SUCCESS
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs — Workstation Transports (netapi32 / wkscli)
// ---------------------------------------------------------------------------

unsafe fn write_parm_err(parm_err: *mut DWORD, value: DWORD) {
    if !parm_err.is_null() {
        parm_err.write_unaligned(value);
    }
}

pub unsafe extern "win64" fn NetWkstaTransportAdd(
    servername: LPCWSTR,
    level: DWORD,
    buf: *const u8,
    parm_err: *mut DWORD,
) -> DWORD {
    if !parm_err.is_null() && writable(parm_err, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    if level != 0 {
        return ERROR_INVALID_LEVEL;
    }
    if buf.is_null() {
        write_parm_err(parm_err, PARM_ERROR_UNKNOWN);
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }
    let Ok(row) = read(buf.cast::<WkstaTransportInfo0>()) else {
        write_parm_err(parm_err, PARM_ERROR_UNKNOWN);
        return ERROR_INVALID_PARAMETER;
    };
    if row.wkti0_transport_name.is_null() {
        write_parm_err(parm_err, TRANSPORT_NAME_PARMNUM);
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(transport_name) = string(row.wkti0_transport_name.cast(), true) else {
        write_parm_err(parm_err, TRANSPORT_NAME_PARMNUM);
        return ERROR_INVALID_PARAMETER;
    };
    if transport_name.is_empty() || transport_name.encode_utf16().count() > MAX_TRANSPORT_NAME_LEN {
        write_parm_err(parm_err, TRANSPORT_NAME_PARMNUM);
        return ERROR_INVALID_PARAMETER;
    }
    let transport_address = if row.wkti0_transport_address.is_null() {
        String::new()
    } else {
        let Ok(s) = string(row.wkti0_transport_address.cast(), true) else {
            write_parm_err(parm_err, PARM_ERROR_UNKNOWN);
            return ERROR_INVALID_PARAMETER;
        };
        if s.encode_utf16().count() > MAX_TRANSPORT_NAME_LEN {
            write_parm_err(parm_err, PARM_ERROR_UNKNOWN);
            return ERROR_INVALID_PARAMETER;
        }
        s
    };

    let mut rows = WKSTA_TRANSPORTS.lock().unwrap_or_else(|e| e.into_inner());
    if rows
        .iter()
        .any(|r| accounts::compare(&r.transport_name, &transport_name).is_eq())
    {
        return ERROR_ALREADY_EXISTS;
    }
    if rows.len() >= MAX_TRANSPORTS || rows.try_reserve(1).is_err() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    rows.push(WkstaTransportRecord {
        quality_of_service: row.wkti0_quality_of_service,
        transport_name,
        transport_address,
        wan_ish: row.wkti0_wan_ish != 0,
    });
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetWkstaTransportDel(
    servername: LPCWSTR,
    transportname: LPCWSTR,
    ucond: DWORD,
) -> DWORD {
    if !matches!(ucond, USE_NOFORCE | USE_FORCE | USE_LOTS_OF_FORCE) {
        return ERROR_INVALID_PARAMETER;
    }
    if transportname.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }
    let Ok(name) = string(transportname.cast(), true) else {
        return ERROR_INVALID_PARAMETER;
    };
    if name.is_empty() || name.encode_utf16().count() > MAX_TRANSPORT_NAME_LEN {
        return ERROR_INVALID_PARAMETER;
    }

    let mut rows = WKSTA_TRANSPORTS.lock().unwrap_or_else(|e| e.into_inner());
    let Some(pos) = rows
        .iter()
        .position(|r| accounts::compare(&r.transport_name, &name).is_eq())
    else {
        return NERR_USE_NOT_FOUND;
    };
    rows.remove(pos);
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetWkstaTransportEnum(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resume_handle: *mut DWORD,
) -> DWORD {
    if writable(bufptr, 1).is_err()
        || writable(entriesread, 1).is_err()
        || writable(totalentries, 1).is_err()
        || (!resume_handle.is_null() && writable(resume_handle, 1).is_err())
    {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(null_mut());
    entriesread.write_unaligned(0);
    totalentries.write_unaligned(0);
    if level != 0 {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(code) = local_request(servername) {
        return code;
    }

    let start = if resume_handle.is_null() {
        0usize
    } else {
        resume_handle.read_unaligned() as usize
    };
    let rows = WKSTA_TRANSPORTS
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .clone();
    if start >= rows.len() {
        if !resume_handle.is_null() {
            resume_handle.write_unaligned(0);
        }
        return NERR_SUCCESS;
    }

    let slice = &rows[start..];
    let remaining = slice.len() as DWORD;
    let width = size_of::<WkstaTransportInfo0>();
    let mut total_bytes = 0usize;
    let mut count = 0usize;
    for row in slice {
        let Some(next) = total_bytes
            .checked_add(width)
            .and_then(|v| v.checked_add(wstr_bytes(&row.transport_name)))
            .and_then(|v| v.checked_add(wstr_bytes(&row.transport_address)))
        else {
            return ERROR_NOT_ENOUGH_MEMORY;
        };
        if prefmaxlen != MAX_PREFERRED_LENGTH && next > prefmaxlen as usize {
            break;
        }
        total_bytes = next;
        count += 1;
    }

    if count == 0 {
        totalentries.write_unaligned(remaining);
        return NERR_BUF_TOO_SMALL;
    }

    let mut p = match NetBufPacker::alloc(total_bytes, count * width) {
        Ok(p) => p,
        Err(code) => return code,
    };

    for (i, row) in slice[..count].iter().enumerate() {
        p.base()
            .add(i * width)
            .cast::<WkstaTransportInfo0>()
            .write_unaligned(WkstaTransportInfo0 {
                wkti0_quality_of_service: row.quality_of_service,
                wkti0_number_of_vcs: 0,
                wkti0_transport_name: p.push_wstr(&row.transport_name),
                wkti0_transport_address: p.push_wstr(&row.transport_address),
                wkti0_wan_ish: BOOL::from(row.wan_ish),
            });
    }

    let status = p.publish(bufptr);
    if status != NERR_SUCCESS {
        return status;
    }
    entriesread.write_unaligned(count as DWORD);
    totalentries.write_unaligned(remaining);
    if start + count < rows.len() {
        if !resume_handle.is_null() {
            resume_handle.write_unaligned((start + count) as DWORD);
        }
        ERROR_MORE_DATA
    } else {
        if !resume_handle.is_null() {
            resume_handle.write_unaligned(0);
        }
        NERR_SUCCESS
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use std::ptr::null;

    struct ResetTransports;
    impl Drop for ResetTransports {
        fn drop(&mut self) {
            SERVER_TRANSPORTS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
            WKSTA_TRANSPORTS
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .clear();
        }
    }

    #[test]
    fn server_transports_and_emulated_names_round_trip_locally() {
        let _reset = ResetTransports;
        unsafe {
            let remote = to_wide_z(r"\\remote.invalid");
            let mut tname1 = to_wide_z(r"\Device\NetBT_Tcpip_{GUEST-SRV-1}");
            let mut tname2 = to_wide_z(r"\Device\NetBT_Tcpip_{GUEST-SRV-2}");
            let mut naddr1 = to_wide_z("020000000001");
            let mut naddr2 = to_wide_z("020000000002");
            let mut dom2 = to_wide_z("GUESTDOM");
            let mut raw_addr = *b"NODE1           ";

            let info0 = ServerTransportInfo0 {
                svti0_numberofvcs: 99,
                svti0_transportname: tname1.as_mut_ptr(),
                svti0_transportaddress: raw_addr.as_mut_ptr(),
                svti0_transportaddresslength: raw_addr.len() as DWORD,
                svti0_networkaddress: naddr1.as_mut_ptr(),
            };
            let mut odd_buf = [0xA5u8; size_of::<ServerTransportInfo0>() + 2];
            let odd_ptr = odd_buf.as_mut_ptr().add(1);
            odd_ptr
                .cast::<ServerTransportInfo0>()
                .write_unaligned(info0);

            // Empty transport table refuses emulated computer name binding.
            let emu = to_wide_z("ALIAS01");
            assert_eq!(
                NetServerComputerNameAdd(null(), null(), emu.as_ptr()),
                NERR_NET_NAME_NOT_FOUND
            );

            assert_eq!(
                NetServerTransportAdd(remote.as_ptr(), 0, odd_ptr),
                NERR_INVALID_COMPUTER
            );
            assert_eq!(
                NetServerTransportAdd(null(), 1, odd_ptr),
                ERROR_INVALID_LEVEL
            );
            assert_eq!(NetServerTransportAdd(null(), 0, odd_ptr), NERR_SUCCESS);
            assert_eq!(
                NetServerTransportAdd(null(), 0, odd_ptr),
                NERR_DUPLICATE_NAME
            );
            assert_eq!((odd_buf[0], odd_buf[odd_buf.len() - 1]), (0xA5, 0xA5));

            // AddEx level 2 (scoped name) and level 3 password rejection.
            let mut info2 = ServerTransportInfo2 {
                svti2_numberofvcs: 7,
                svti2_transportname: tname2.as_mut_ptr(),
                svti2_transportaddress: null_mut(),
                svti2_transportaddresslength: 0,
                svti2_networkaddress: naddr2.as_mut_ptr(),
                svti2_domain: dom2.as_mut_ptr(),
                svti2_flags: SVTI2_SCOPED_NAME | SVTI2_REMAP_PIPE_NAMES,
            };
            assert_eq!(
                NetServerTransportAddEx(null(), 2, (&raw const info2).cast()),
                NERR_SUCCESS
            );
            info2.svti2_flags = 0x8000;
            assert_eq!(
                NetServerTransportAddEx(null(), 2, (&raw const info2).cast()),
                ERROR_INVALID_PARAMETER
            );

            let mut info3: ServerTransportInfo3 = std::mem::zeroed();
            info3.svti3_transportname = tname2.as_mut_ptr();
            info3.svti3_passwordlength = 8;
            assert_eq!(
                NetServerTransportAddEx(null(), 3, (&raw const info3).cast()),
                ERROR_NOT_SUPPORTED
            );
            info3.svti3_passwordlength = 257;
            assert_eq!(
                NetServerTransportAddEx(null(), 3, (&raw const info3).cast()),
                ERROR_INVALID_PARAMETER
            );

            // Bind emulated computer name across both registered transports.
            assert_eq!(
                NetServerComputerNameAdd(remote.as_ptr(), null(), emu.as_ptr()),
                NERR_INVALID_COMPUTER
            );
            assert_eq!(
                NetServerComputerNameAdd(null(), dom2.as_ptr(), emu.as_ptr()),
                NERR_SUCCESS
            );
            assert_eq!(
                NetServerComputerNameAdd(null(), dom2.as_ptr(), emu.as_ptr()),
                NERR_DUPLICATE_NAME
            );

            // Enumerate with tight buffer, then full level 1.
            let mut out = null_mut();
            let mut entries = 0;
            let mut total = 0;
            let mut resume = 0;
            assert_eq!(
                NetServerTransportEnum(
                    null(),
                    2,
                    &mut out,
                    MAX_PREFERRED_LENGTH,
                    &mut entries,
                    &mut total,
                    &mut resume
                ),
                ERROR_INVALID_LEVEL
            );
            assert_eq!(
                NetServerTransportEnum(
                    null(),
                    1,
                    &mut out,
                    16,
                    &mut entries,
                    &mut total,
                    &mut resume
                ),
                NERR_BUF_TOO_SMALL
            );
            assert!(out.is_null() && entries == 0 && total == 4);

            assert_eq!(
                NetServerTransportEnum(
                    null(),
                    1,
                    &mut out,
                    MAX_PREFERRED_LENGTH,
                    &mut entries,
                    &mut total,
                    &mut resume
                ),
                NERR_SUCCESS
            );
            assert_eq!((entries, total, resume), (4, 4, 0));
            let expected_emu = b"ALIAS01         ";
            let mut emu_hits = 0usize;
            for i in 0..entries as usize {
                let row = out.cast::<ServerTransportInfo1>().add(i).read_unaligned();
                assert_eq!(row.svti1_numberofvcs, 0);
                let addr = std::slice::from_raw_parts(
                    row.svti1_transportaddress,
                    row.svti1_transportaddresslength as usize,
                );
                if addr == expected_emu {
                    assert_eq!(read_wide_z(row.svti1_domain, 64), "GUESTDOM");
                    emu_hits += 1;
                }
            }
            assert_eq!(emu_hits, 2);
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            // Deleting primary host name via NetServerComputerNameDel is rejected.
            let host = to_wide_z(&host_computer_name());
            assert_eq!(
                NetServerComputerNameDel(null(), host.as_ptr()),
                ERROR_INVALID_PARAMETER
            );
            // Deleting emulated name removes both emulated bindings.
            assert_eq!(NetServerComputerNameDel(null(), emu.as_ptr()), NERR_SUCCESS);
            assert_eq!(
                NetServerComputerNameDel(null(), emu.as_ptr()),
                NERR_NET_NAME_NOT_FOUND
            );

            // Delete remaining base transport 0.
            assert_eq!(NetServerTransportDel(null(), 0, odd_ptr), NERR_SUCCESS);
            assert_eq!(
                NetServerTransportDel(null(), 0, odd_ptr),
                NERR_NET_NAME_NOT_FOUND
            );
        }
    }

    #[test]
    fn wksta_transports_round_trip_with_paging_and_parm_err() {
        let _reset = ResetTransports;
        unsafe {
            let remote = to_wide_z(r"\\remote.invalid");
            let mut t1 = to_wide_z(r"\Device\NetBT_Tcpip_{WKSTA-1}");
            let mut a1 = to_wide_z("020000000011");
            let mut t2 = to_wide_z(r"\Device\NetBT_Tcpip_{WKSTA-2}");
            let mut a2 = to_wide_z("020000000022");

            let bad = WkstaTransportInfo0 {
                wkti0_quality_of_service: 1,
                wkti0_number_of_vcs: 0,
                wkti0_transport_name: null_mut(),
                wkti0_transport_address: a1.as_mut_ptr(),
                wkti0_wan_ish: 0,
            };
            let mut parm = 0;
            assert_eq!(
                NetWkstaTransportAdd(null(), 0, (&raw const bad).cast(), &mut parm),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(parm, TRANSPORT_NAME_PARMNUM);

            let row1 = WkstaTransportInfo0 {
                wkti0_quality_of_service: 5,
                wkti0_number_of_vcs: 42,
                wkti0_transport_name: t1.as_mut_ptr(),
                wkti0_transport_address: a1.as_mut_ptr(),
                wkti0_wan_ish: 1,
            };
            let mut odd = [0x3Cu8; size_of::<WkstaTransportInfo0>() + 2];
            let odd_ptr = odd.as_mut_ptr().add(1);
            odd_ptr.cast::<WkstaTransportInfo0>().write_unaligned(row1);

            assert_eq!(
                NetWkstaTransportAdd(remote.as_ptr(), 0, odd_ptr, null_mut()),
                NERR_INVALID_COMPUTER
            );
            assert_eq!(
                NetWkstaTransportAdd(null(), 1, odd_ptr, null_mut()),
                ERROR_INVALID_LEVEL
            );
            assert_eq!(
                NetWkstaTransportAdd(null(), 0, odd_ptr, null_mut()),
                NERR_SUCCESS
            );
            assert_eq!(
                NetWkstaTransportAdd(null(), 0, odd_ptr, null_mut()),
                ERROR_ALREADY_EXISTS
            );

            let row2 = WkstaTransportInfo0 {
                wkti0_quality_of_service: 10,
                wkti0_number_of_vcs: 0,
                wkti0_transport_name: t2.as_mut_ptr(),
                wkti0_transport_address: a2.as_mut_ptr(),
                wkti0_wan_ish: 0,
            };
            assert_eq!(
                NetWkstaTransportAdd(null(), 0, (&raw const row2).cast(), null_mut()),
                NERR_SUCCESS
            );

            // Multi-page enumeration with tight prefmaxlen.
            let mut out = null_mut();
            let mut read_count = 0;
            let mut total = 0;
            let mut resume = 0;
            let one_page = (size_of::<WkstaTransportInfo0>()
                + wstr_bytes(r"\Device\NetBT_Tcpip_{WKSTA-1}")
                + wstr_bytes("020000000011")) as DWORD;
            assert_eq!(
                NetWkstaTransportEnum(
                    null(),
                    0,
                    &mut out,
                    one_page,
                    &mut read_count,
                    &mut total,
                    &mut resume
                ),
                ERROR_MORE_DATA
            );
            assert_eq!((read_count, total, resume), (1, 2, 1));
            let first = out.cast::<WkstaTransportInfo0>().read_unaligned();
            assert_eq!(first.wkti0_quality_of_service, 5);
            assert_eq!(first.wkti0_number_of_vcs, 0);
            assert_eq!(first.wkti0_wan_ish, 1);
            assert_eq!(
                read_wide_z(first.wkti0_transport_name, 128),
                r"\Device\NetBT_Tcpip_{WKSTA-1}"
            );
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            assert_eq!(
                NetWkstaTransportEnum(
                    null(),
                    0,
                    &mut out,
                    MAX_PREFERRED_LENGTH,
                    &mut read_count,
                    &mut total,
                    &mut resume
                ),
                NERR_SUCCESS
            );
            assert_eq!((read_count, total, resume), (1, 1, 0));
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            assert_eq!(
                NetWkstaTransportDel(null(), t1.as_ptr(), 9),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NetWkstaTransportDel(null(), t1.as_ptr(), USE_NOFORCE),
                NERR_SUCCESS
            );
            assert_eq!(
                NetWkstaTransportDel(null(), t1.as_ptr(), USE_FORCE),
                NERR_USE_NOT_FOUND
            );
        }
    }
}
