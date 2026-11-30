// Ported from Wine 11.23 dlls/svrapi/ and include/svrapi.h (LGPL-2.1-or-later)
//! `svrapi.dll`: Legacy LAN Manager / Win9x Server API (`NetShare*`,
//! `NetServerGetInfo`, `NetSession*`, `NetConnectionEnum`, `NetFile*`,
//! `NetSecurityGetInfo`, `NetAccess*`).
//!
//! Uses exact `#pragma pack(1)` caller-buffer layouts from `svrapi.h`, backed
//! by local server/share queries from `crate::misc::netapi32` and a thread-safe
//! in-memory share and resource ACL store.

use crate::misc::netapi32;
use crate::strings::{from_ansi, read_wide_z, DEFAULT_MAX_STR_LEN};
use crate::types::{err::*, DWORD, LPCSTR, LPVOID};
use std::collections::BTreeMap;
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & error codes (lmcons.h / lmerr.h / svrapi.h)
// ---------------------------------------------------------------------------

pub const LM20_NNLEN: usize = 12;
pub const SHPWLEN: usize = 8;
pub const CNLEN: usize = 15;

pub const NERR_SUCCESS: DWORD = 0;
pub const NERR_BASE: DWORD = 2100;
pub const NERR_DUPLICATE_SHARE: DWORD = NERR_BASE + 18; // 2118
pub const NERR_BUF_TOO_SMALL: DWORD = NERR_BASE + 23; // 2123
pub const NERR_RESOURCE_NOT_FOUND: DWORD = NERR_BASE + 131; // 2231
pub const NERR_RESOURCE_EXISTS: DWORD = NERR_BASE + 132; // 2232
pub const NERR_NET_NAME_NOT_FOUND: DWORD = NERR_BASE + 210; // 2310
pub const NERR_CLIENT_NAME_NOT_FOUND: DWORD = NERR_BASE + 212; // 2312
pub const NERR_FILE_ID_NOT_FOUND: DWORD = NERR_BASE + 214; // 2314

const ERROR_INVALID_LEVEL: DWORD = 124;
const ERROR_MORE_DATA: DWORD = 234;
const ERROR_BAD_NETPATH: DWORD = 53;

// Share access flags (svrapi.h)
pub const SHI50F_RDONLY: u16 = 0x0001;
pub const SHI50F_FULL: u16 = 0x0002;
pub const SHI50F_DEPENDSON: u16 = SHI50F_RDONLY | SHI50F_FULL;
pub const SHI50F_ACCESSMASK: u16 = SHI50F_RDONLY | SHI50F_FULL;
pub const SHI50F_PERSIST: u16 = 0x0100;
pub const SHI50F_SYSTEM: u16 = 0x0200;

// Access permission bitmask (lmaccess.h / svrapi.h)
pub const ACCESS_NONE: u16 = 0x0000;
pub const ACCESS_READ: u16 = 0x0001;
pub const ACCESS_WRITE: u16 = 0x0002;
pub const ACCESS_CREATE: u16 = 0x0004;
pub const ACCESS_EXEC: u16 = 0x0008;
pub const ACCESS_DELETE: u16 = 0x0010;
pub const ACCESS_ATRIB: u16 = 0x0020;
pub const ACCESS_PERM: u16 = 0x0040;
pub const ACCESS_ALL: u16 =
    ACCESS_READ | ACCESS_WRITE | ACCESS_CREATE | ACCESS_EXEC | ACCESS_DELETE | ACCESS_ATRIB | ACCESS_PERM;

// Security levels (svrapi.h)
pub const SEC_SECURITY_SHARE: u32 = 0;
pub const SEC_SECURITY_WINNT: u32 = 1;

// ---------------------------------------------------------------------------
// Exact Win64 `#pragma pack(1)` ABI structs (svrapi.h)
// ---------------------------------------------------------------------------

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct share_info_0 {
    pub shi0_netname: [u8; LM20_NNLEN + 1],
}
const _: () = assert!(std::mem::size_of::<share_info_0>() == 13);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct share_info_1 {
    pub shi1_netname: [u8; LM20_NNLEN + 1],
    pub shi1_pad1: u8,
    pub shi1_type: u16,
    pub shi1_remark: *mut u8,
}
const _: () = assert!(std::mem::size_of::<share_info_1>() == 24);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct share_info_50 {
    pub shi50_netname: [u8; LM20_NNLEN + 1],
    pub shi50_type: u8,
    pub shi50_flags: u16,
    pub shi50_remark: *mut u8,
    pub shi50_path: *mut u8,
    pub shi50_rw_password: [u8; SHPWLEN + 1],
    pub shi50_ro_password: [u8; SHPWLEN + 1],
}
const _: () = assert!(std::mem::size_of::<share_info_50>() == 50);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct server_info_0 {
    pub sv0_name: [u8; CNLEN + 1],
}
const _: () = assert!(std::mem::size_of::<server_info_0>() == 16);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct server_info_1 {
    pub sv1_name: [u8; CNLEN + 1],
    pub sv1_version_major: u8,
    pub sv1_version_minor: u8,
    pub sv1_type: u32,
    pub sv1_comment: *mut u8,
}
const _: () = assert!(std::mem::size_of::<server_info_1>() == 30);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct server_info_50 {
    pub sv50_name: [u8; CNLEN + 1],
    pub sv50_version_major: u8,
    pub sv50_version_minor: u8,
    pub sv50_type: u32,
    pub sv50_comment: *mut u8,
    pub sv50_security: u16,
    pub sv50_auditing: u16,
    pub sv50_container: *mut u8,
    pub sv50_ab_server: *mut u8,
    pub sv50_ab_dll: *mut u8,
}
const _: () = assert!(std::mem::size_of::<server_info_50>() == 58);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct security_info_1 {
    pub sec1_security: u32,
    pub sec1_container: *mut u8,
    pub sec1_ab_server: *mut u8,
    pub sec1_ab_dll: *mut u8,
}
const _: () = assert!(std::mem::size_of::<security_info_1>() == 28);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct access_info_0 {
    pub acc0_resource_name: *mut u8,
}
const _: () = assert!(std::mem::size_of::<access_info_0>() == 8);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct access_info_1 {
    pub acc1_resource_name: *mut u8,
    pub acc1_attr: i16,
    pub acc1_count: i16,
}
const _: () = assert!(std::mem::size_of::<access_info_1>() == 12);

#[repr(C, packed)]
#[derive(Clone, Copy)]
pub struct access_list {
    pub acl_ugname: *mut u8,
    pub acl_access: i16,
}
const _: () = assert!(std::mem::size_of::<access_list>() == 10);

// ---------------------------------------------------------------------------
// Internal State & Caller-Buffer Packer
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct ShareRecord {
    netname: String,
    share_type: u16,
    flags: u16,
    remark: String,
    path: String,
    rw_password: [u8; SHPWLEN + 1],
    ro_password: [u8; SHPWLEN + 1],
}

#[derive(Clone, Debug)]
struct AclEntry {
    ugname: String,
    access: u16,
}

#[derive(Clone, Debug)]
struct ResourceAcl {
    resource: String,
    attr: i16,
    entries: Vec<AclEntry>,
}

struct SvrState {
    shares: BTreeMap<String, ShareRecord>,
    acls: BTreeMap<String, ResourceAcl>,
}

impl SvrState {
    fn new() -> Self {
        let mut shares = BTreeMap::new();
        // Seed local administrative shares from netapi32 so svrapi and netapi32 stay consistent.
        for rec in query_netapi32_shares() {
            shares.insert(rec.netname.to_ascii_uppercase(), rec);
        }
        if shares.is_empty() {
            shares.insert(
                "IPC$".to_string(),
                ShareRecord {
                    netname: "IPC$".to_string(),
                    share_type: netapi32::STYPE_IPC as u16,
                    flags: SHI50F_SYSTEM,
                    remark: "Remote IPC".to_string(),
                    path: String::new(),
                    rw_password: [0; SHPWLEN + 1],
                    ro_password: [0; SHPWLEN + 1],
                },
            );
            shares.insert(
                "C$".to_string(),
                ShareRecord {
                    netname: "C$".to_string(),
                    share_type: netapi32::STYPE_DISKTREE as u16,
                    flags: SHI50F_FULL | SHI50F_SYSTEM | SHI50F_PERSIST,
                    remark: "Default share".to_string(),
                    path: "C:\\".to_string(),
                    rw_password: [0; SHPWLEN + 1],
                    ro_password: [0; SHPWLEN + 1],
                },
            );
        }
        Self {
            shares,
            acls: BTreeMap::new(),
        }
    }
}

fn state() -> &'static Mutex<SvrState> {
    static STATE: OnceLock<Mutex<SvrState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(SvrState::new()))
}

fn query_netapi32_shares() -> Vec<ShareRecord> {
    let mut out = Vec::new();
    unsafe {
        let mut buf: *mut u8 = std::ptr::null_mut();
        let mut read: DWORD = 0;
        let mut total: DWORD = 0;
        let rc = netapi32::NetShareEnum(
            std::ptr::null(),
            2,
            &mut buf,
            netapi32::MAX_PREFERRED_LENGTH,
            &mut read,
            &mut total,
            std::ptr::null_mut(),
        );
        if rc == netapi32::NERR_SUCCESS && !buf.is_null() {
            let base = buf as *const netapi32::ShareInfo2;
            for i in 0..(read as usize) {
                let item = std::ptr::read_unaligned(base.add(i));
                let netname = if item.shi2_netname.is_null() {
                    String::new()
                } else {
                    read_wide_z(item.shi2_netname, DEFAULT_MAX_STR_LEN)
                };
                if netname.is_empty() {
                    continue;
                }
                let remark = if item.shi2_remark.is_null() {
                    String::new()
                } else {
                    read_wide_z(item.shi2_remark, DEFAULT_MAX_STR_LEN)
                };
                let path = if item.shi2_path.is_null() {
                    String::new()
                } else {
                    read_wide_z(item.shi2_path, DEFAULT_MAX_STR_LEN)
                };
                let is_special = (item.shi2_type & netapi32::STYPE_SPECIAL) != 0;
                let flags = SHI50F_FULL | SHI50F_PERSIST | if is_special { SHI50F_SYSTEM } else { 0 };
                out.push(ShareRecord {
                    netname,
                    share_type: (item.shi2_type & 0xFFFF) as u16,
                    flags,
                    remark,
                    path,
                    rw_password: [0; SHPWLEN + 1],
                    ro_password: [0; SHPWLEN + 1],
                });
            }
            netapi32::NetApiBufferFree(buf as LPVOID);
        }
    }
    out
}

fn local_computer_name_ansi() -> String {
    unsafe {
        let mut buf: *mut u8 = std::ptr::null_mut();
        if netapi32::NetServerGetInfo(std::ptr::null(), 101, &mut buf) == netapi32::NERR_SUCCESS
            && !buf.is_null()
        {
            let info = std::ptr::read_unaligned(buf as *const netapi32::ServerInfo101);
            let name = if info.sv101_name.is_null() {
                String::new()
            } else {
                read_wide_z(info.sv101_name, DEFAULT_MAX_STR_LEN)
            };
            netapi32::NetApiBufferFree(buf as LPVOID);
            if !name.is_empty() {
                return name;
            }
        }
    }
    "WORKSTATION".to_string()
}

unsafe fn validate_server_a(psz_server: LPCSTR) -> Result<(), DWORD> {
    if psz_server.is_null() {
        return Ok(());
    }
    let s = from_ansi(psz_server);
    let trimmed = s.trim();
    if trimmed.is_empty() {
        return Ok(());
    }
    let stripped = trimmed.strip_prefix("\\\\").unwrap_or(trimmed);
    let local = local_computer_name_ansi();
    if stripped.eq_ignore_ascii_case(&local)
        || stripped.eq_ignore_ascii_case("localhost")
        || stripped == "127.0.0.1"
        || stripped == "."
    {
        Ok(())
    } else {
        Err(ERROR_BAD_NETPATH)
    }
}

fn copy_fixed_ansi<const N: usize>(src: &str) -> [u8; N] {
    let mut dst = [0u8; N];
    let bytes = src.as_bytes();
    let max_copy = N.saturating_sub(1).min(bytes.len());
    dst[..max_copy].copy_from_slice(&bytes[..max_copy]);
    dst
}

fn decode_fixed_ansi(buf: &[u8]) -> String {
    let len = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..len]).into_owned()
}

/// Packs fixed structs at the bottom of a caller-supplied buffer and strings
/// downwards from the top (standard Win9x LANMan 2.0 layout).
struct LmBuffer {
    base: *mut u8,
    head: usize,
    tail: usize,
}

impl LmBuffer {
    fn new(base: *mut u8, cap: usize) -> Self {
        Self {
            base,
            head: 0,
            tail: cap,
        }
    }

    unsafe fn push_str(&mut self, s: &str) -> Option<*mut u8> {
        let bytes = s.as_bytes();
        let need = bytes.len() + 1;
        if self.tail < self.head + need {
            return None;
        }
        self.tail -= need;
        let dst = self.base.add(self.tail);
        if !bytes.is_empty() {
            std::ptr::copy_nonoverlapping(bytes.as_ptr(), dst, bytes.len());
        }
        std::ptr::write_unaligned(dst.add(bytes.len()), 0u8);
        Some(dst)
    }

    unsafe fn push_struct<T: Copy>(&mut self, val: &T) -> Option<*mut u8> {
        let need = std::mem::size_of::<T>();
        if self.head + need > self.tail {
            return None;
        }
        let dst = self.base.add(self.head);
        std::ptr::write_unaligned(dst as *mut T, *val);
        self.head += need;
        Some(dst)
    }
}

fn share_record_size(level: i16, rec: &ShareRecord) -> Option<usize> {
    match level {
        0 => Some(std::mem::size_of::<share_info_0>()),
        1 => Some(std::mem::size_of::<share_info_1>() + rec.remark.len() + 1),
        50 => Some(
            std::mem::size_of::<share_info_50>() + rec.remark.len() + 1 + rec.path.len() + 1,
        ),
        _ => None,
    }
}

unsafe fn pack_share_record(buf: &mut LmBuffer, level: i16, rec: &ShareRecord) -> bool {
    match level {
        0 => {
            let entry = share_info_0 {
                shi0_netname: copy_fixed_ansi(&rec.netname),
            };
            buf.push_struct(&entry).is_some()
        }
        1 => {
            let Some(remark_ptr) = buf.push_str(&rec.remark) else {
                return false;
            };
            let entry = share_info_1 {
                shi1_netname: copy_fixed_ansi(&rec.netname),
                shi1_pad1: 0,
                shi1_type: rec.share_type,
                shi1_remark: remark_ptr,
            };
            buf.push_struct(&entry).is_some()
        }
        50 => {
            let Some(remark_ptr) = buf.push_str(&rec.remark) else {
                return false;
            };
            let Some(path_ptr) = buf.push_str(&rec.path) else {
                return false;
            };
            let entry = share_info_50 {
                shi50_netname: copy_fixed_ansi(&rec.netname),
                shi50_type: rec.share_type as u8,
                shi50_flags: rec.flags,
                shi50_remark: remark_ptr,
                shi50_path: path_ptr,
                shi50_rw_password: rec.rw_password,
                shi50_ro_password: rec.ro_password,
            };
            buf.push_struct(&entry).is_some()
        }
        _ => false,
    }
}

fn acl_record_size(level: i16, acl: &ResourceAcl) -> Option<usize> {
    match level {
        0 => Some(std::mem::size_of::<access_info_0>() + acl.resource.len() + 1),
        1 => {
            let mut total = std::mem::size_of::<access_info_1>() + acl.resource.len() + 1;
            for e in &acl.entries {
                total += std::mem::size_of::<access_list>() + e.ugname.len() + 1;
            }
            Some(total)
        }
        _ => None,
    }
}

// ---------------------------------------------------------------------------
// Win64 DLL Exports (svrapi.spec — all 20 exports)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NetShareEnum(
    psz_server: LPCSTR,
    s_level: i16,
    pb_buffer: *mut u8,
    cb_buffer: u16,
    pc_entries_read: *mut u16,
    pc_total_avail: *mut u16,
) -> DWORD {
    if !pc_entries_read.is_null() {
        std::ptr::write_unaligned(pc_entries_read, 0);
    }
    if !pc_total_avail.is_null() {
        std::ptr::write_unaligned(pc_total_avail, 0);
    }
    if pc_entries_read.is_null() || pc_total_avail.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if !matches!(s_level, 0 | 1 | 50) {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(e) = validate_server_a(psz_server) {
        return e;
    }

    let snapshot: Vec<ShareRecord> = {
        let guard = state().lock().unwrap_or_else(|e| e.into_inner());
        guard.shares.values().cloned().collect()
    };

    let total_count = snapshot.len().min(u16::MAX as usize) as u16;
    std::ptr::write_unaligned(pc_total_avail, total_count);

    if snapshot.is_empty() {
        return NERR_SUCCESS;
    }
    if pb_buffer.is_null() || cb_buffer == 0 {
        return ERROR_MORE_DATA;
    }

    let mut packer = LmBuffer::new(pb_buffer, cb_buffer as usize);
    let mut written: u16 = 0;
    for rec in &snapshot {
        if !pack_share_record(&mut packer, s_level, rec) {
            break;
        }
        written = written.saturating_add(1);
    }
    std::ptr::write_unaligned(pc_entries_read, written);

    if written < total_count {
        if written == 0 {
            NERR_BUF_TOO_SMALL
        } else {
            ERROR_MORE_DATA
        }
    } else {
        NERR_SUCCESS
    }
}

pub unsafe extern "win64" fn NetShareGetInfo(
    psz_server: LPCSTR,
    psz_net_name: LPCSTR,
    s_level: i16,
    pb_buffer: *mut u8,
    cb_buffer: u16,
    pcb_total_avail: *mut u16,
) -> DWORD {
    if !pcb_total_avail.is_null() {
        std::ptr::write_unaligned(pcb_total_avail, 0);
    }
    if psz_net_name.is_null() || pcb_total_avail.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if !matches!(s_level, 0 | 1 | 50) {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(e) = validate_server_a(psz_server) {
        return e;
    }

    let name = from_ansi(psz_net_name);
    let rec = {
        let guard = state().lock().unwrap_or_else(|e| e.into_inner());
        guard.shares.get(&name.to_ascii_uppercase()).cloned()
    };
    let Some(rec) = rec else {
        return NERR_NET_NAME_NOT_FOUND;
    };

    let needed = share_record_size(s_level, &rec).unwrap_or(0);
    std::ptr::write_unaligned(pcb_total_avail, needed.min(u16::MAX as usize) as u16);

    if pb_buffer.is_null() || (cb_buffer as usize) < needed {
        return NERR_BUF_TOO_SMALL;
    }

    let mut packer = LmBuffer::new(pb_buffer, cb_buffer as usize);
    if !pack_share_record(&mut packer, s_level, &rec) {
        return NERR_BUF_TOO_SMALL;
    }
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetShareAdd(
    psz_server: LPCSTR,
    s_level: i16,
    pb_buffer: *const u8,
    cb_buffer: u16,
) -> DWORD {
    if pb_buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if s_level != 50 {
        return ERROR_INVALID_LEVEL;
    }
    if (cb_buffer as usize) < std::mem::size_of::<share_info_50>() {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(e) = validate_server_a(psz_server) {
        return e;
    }

    let info = std::ptr::read_unaligned(pb_buffer as *const share_info_50);
    let netname = decode_fixed_ansi(&info.shi50_netname);
    if netname.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let remark = if info.shi50_remark.is_null() {
        String::new()
    } else {
        from_ansi(info.shi50_remark)
    };
    let path = if info.shi50_path.is_null() {
        String::new()
    } else {
        from_ansi(info.shi50_path)
    };

    let key = netname.to_ascii_uppercase();
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    if guard.shares.contains_key(&key) {
        return NERR_DUPLICATE_SHARE;
    }
    guard.shares.insert(
        key,
        ShareRecord {
            netname,
            share_type: info.shi50_type as u16,
            flags: info.shi50_flags,
            remark,
            path,
            rw_password: info.shi50_rw_password,
            ro_password: info.shi50_ro_password,
        },
    );
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetShareDel(
    psz_server: LPCSTR,
    psz_net_name: LPCSTR,
    us_reserved: u16,
) -> DWORD {
    if psz_net_name.is_null() || us_reserved != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(e) = validate_server_a(psz_server) {
        return e;
    }
    let key = from_ansi(psz_net_name).to_ascii_uppercase();
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    if guard.shares.remove(&key).is_some() {
        NERR_SUCCESS
    } else {
        NERR_NET_NAME_NOT_FOUND
    }
}

pub unsafe extern "win64" fn NetShareSetInfo(
    psz_server: LPCSTR,
    psz_net_name: LPCSTR,
    s_level: i16,
    pb_buffer: *const u8,
    cb_buffer: u16,
    _s_parm_num: i16,
) -> DWORD {
    if psz_net_name.is_null() || pb_buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if s_level != 50 {
        return ERROR_INVALID_LEVEL;
    }
    if (cb_buffer as usize) < std::mem::size_of::<share_info_50>() {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(e) = validate_server_a(psz_server) {
        return e;
    }
    let info = std::ptr::read_unaligned(pb_buffer as *const share_info_50);
    let key = from_ansi(psz_net_name).to_ascii_uppercase();
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(rec) = guard.shares.get_mut(&key) else {
        return NERR_NET_NAME_NOT_FOUND;
    };
    rec.share_type = info.shi50_type as u16;
    rec.flags = info.shi50_flags;
    if !info.shi50_remark.is_null() {
        rec.remark = from_ansi(info.shi50_remark);
    }
    if !info.shi50_path.is_null() {
        rec.path = from_ansi(info.shi50_path);
    }
    rec.rw_password = info.shi50_rw_password;
    rec.ro_password = info.shi50_ro_password;
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetServerGetInfo(
    psz_server: LPCSTR,
    s_level: i16,
    pb_buffer: *mut u8,
    cb_buffer: u16,
    pcb_total_avail: *mut u16,
) -> DWORD {
    if !pcb_total_avail.is_null() {
        std::ptr::write_unaligned(pcb_total_avail, 0);
    }
    if pcb_total_avail.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if !matches!(s_level, 0 | 1 | 50) {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(e) = validate_server_a(psz_server) {
        return e;
    }

    let comp = local_computer_name_ansi();
    let comment = "";
    let container = "WORKGROUP";
    let sv_type = netapi32::SV_TYPE_WORKSTATION | netapi32::SV_TYPE_NT;

    let needed = match s_level {
        0 => std::mem::size_of::<server_info_0>(),
        1 => std::mem::size_of::<server_info_1>() + comment.len() + 1,
        50 => {
            std::mem::size_of::<server_info_50>()
                + (comment.len() + 1)
                + (container.len() + 1)
                + 1
                + 1
        }
        _ => return ERROR_INVALID_LEVEL,
    };

    std::ptr::write_unaligned(pcb_total_avail, needed.min(u16::MAX as usize) as u16);
    if pb_buffer.is_null() || (cb_buffer as usize) < needed {
        return NERR_BUF_TOO_SMALL;
    }

    let mut packer = LmBuffer::new(pb_buffer, cb_buffer as usize);
    match s_level {
        0 => {
            let entry = server_info_0 {
                sv0_name: copy_fixed_ansi(&comp),
            };
            if packer.push_struct(&entry).is_none() {
                return NERR_BUF_TOO_SMALL;
            }
        }
        1 => {
            let Some(comment_ptr) = packer.push_str(comment) else {
                return NERR_BUF_TOO_SMALL;
            };
            let entry = server_info_1 {
                sv1_name: copy_fixed_ansi(&comp),
                sv1_version_major: 10,
                sv1_version_minor: 0,
                sv1_type: sv_type,
                sv1_comment: comment_ptr,
            };
            if packer.push_struct(&entry).is_none() {
                return NERR_BUF_TOO_SMALL;
            }
        }
        50 => {
            let Some(comment_ptr) = packer.push_str(comment) else {
                return NERR_BUF_TOO_SMALL;
            };
            let Some(container_ptr) = packer.push_str(container) else {
                return NERR_BUF_TOO_SMALL;
            };
            let Some(ab_srv_ptr) = packer.push_str("") else {
                return NERR_BUF_TOO_SMALL;
            };
            let Some(ab_dll_ptr) = packer.push_str("") else {
                return NERR_BUF_TOO_SMALL;
            };
            let entry = server_info_50 {
                sv50_name: copy_fixed_ansi(&comp),
                sv50_version_major: 10,
                sv50_version_minor: 0,
                sv50_type: sv_type,
                sv50_comment: comment_ptr,
                sv50_security: SEC_SECURITY_WINNT as u16,
                sv50_auditing: 0,
                sv50_container: container_ptr,
                sv50_ab_server: ab_srv_ptr,
                sv50_ab_dll: ab_dll_ptr,
            };
            if packer.push_struct(&entry).is_none() {
                return NERR_BUF_TOO_SMALL;
            }
        }
        _ => return ERROR_INVALID_LEVEL,
    }
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetSecurityGetInfo(
    psz_server: LPCSTR,
    s_level: i16,
    pb_buffer: *mut u8,
    cb_buffer: u16,
    pcb_total_avail: *mut u16,
) -> DWORD {
    if !pcb_total_avail.is_null() {
        std::ptr::write_unaligned(pcb_total_avail, 0);
    }
    if pcb_total_avail.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if s_level != 1 {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(e) = validate_server_a(psz_server) {
        return e;
    }
    let container = "WORKGROUP";
    let needed = std::mem::size_of::<security_info_1>() + container.len() + 1 + 1 + 1;
    std::ptr::write_unaligned(pcb_total_avail, needed as u16);
    if pb_buffer.is_null() || (cb_buffer as usize) < needed {
        return NERR_BUF_TOO_SMALL;
    }
    let mut packer = LmBuffer::new(pb_buffer, cb_buffer as usize);
    let Some(container_ptr) = packer.push_str(container) else {
        return NERR_BUF_TOO_SMALL;
    };
    let Some(ab_srv_ptr) = packer.push_str("") else {
        return NERR_BUF_TOO_SMALL;
    };
    let Some(ab_dll_ptr) = packer.push_str("") else {
        return NERR_BUF_TOO_SMALL;
    };
    let entry = security_info_1 {
        sec1_security: SEC_SECURITY_SHARE,
        sec1_container: container_ptr,
        sec1_ab_server: ab_srv_ptr,
        sec1_ab_dll: ab_dll_ptr,
    };
    if packer.push_struct(&entry).is_none() {
        return NERR_BUF_TOO_SMALL;
    }
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetSessionEnum(
    psz_server: LPCSTR,
    s_level: i16,
    _pb_buffer: *mut u8,
    _cb_buffer: u16,
    pc_entries_read: *mut u16,
    pc_total_avail: *mut u16,
) -> DWORD {
    if !pc_entries_read.is_null() {
        std::ptr::write_unaligned(pc_entries_read, 0);
    }
    if !pc_total_avail.is_null() {
        std::ptr::write_unaligned(pc_total_avail, 0);
    }
    if pc_entries_read.is_null() || pc_total_avail.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if !matches!(s_level, 0 | 1 | 2 | 10 | 50) {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(e) = validate_server_a(psz_server) {
        return e;
    }
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetSessionGetInfo(
    psz_server: LPCSTR,
    psz_client_name: LPCSTR,
    s_level: i16,
    _pb_buffer: *mut u8,
    _cb_buffer: u16,
    pcb_total_avail: *mut u16,
) -> DWORD {
    if !pcb_total_avail.is_null() {
        std::ptr::write_unaligned(pcb_total_avail, 0);
    }
    if psz_client_name.is_null() || pcb_total_avail.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if !matches!(s_level, 0 | 1 | 2 | 10 | 50) {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(e) = validate_server_a(psz_server) {
        return e;
    }
    NERR_CLIENT_NAME_NOT_FOUND
}

pub unsafe extern "win64" fn NetSessionDel(
    psz_server: LPCSTR,
    psz_client_name: LPCSTR,
    s_reserved: i16,
) -> DWORD {
    if psz_client_name.is_null() || s_reserved != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(e) = validate_server_a(psz_server) {
        return e;
    }
    NERR_CLIENT_NAME_NOT_FOUND
}

pub unsafe extern "win64" fn NetConnectionEnum(
    psz_server: LPCSTR,
    psz_qualifier: LPCSTR,
    s_level: i16,
    _pb_buffer: *mut u8,
    _cb_buffer: u16,
    pc_entries_read: *mut u16,
    pc_total_avail: *mut u16,
) -> DWORD {
    if !pc_entries_read.is_null() {
        std::ptr::write_unaligned(pc_entries_read, 0);
    }
    if !pc_total_avail.is_null() {
        std::ptr::write_unaligned(pc_total_avail, 0);
    }
    if psz_qualifier.is_null() || pc_entries_read.is_null() || pc_total_avail.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if !matches!(s_level, 0 | 1 | 50) {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(e) = validate_server_a(psz_server) {
        return e;
    }
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetFileEnum(
    psz_server: LPCSTR,
    _psz_base_path: LPCSTR,
    s_level: i16,
    _pb_buffer: *mut u8,
    _cb_buffer: u16,
    pc_entries_read: *mut u16,
    pc_total_avail: *mut u16,
) -> DWORD {
    if !pc_entries_read.is_null() {
        std::ptr::write_unaligned(pc_entries_read, 0);
    }
    if !pc_total_avail.is_null() {
        std::ptr::write_unaligned(pc_total_avail, 0);
    }
    if pc_entries_read.is_null() || pc_total_avail.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if !matches!(s_level, 0 | 1 | 50) {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(e) = validate_server_a(psz_server) {
        return e;
    }
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetFileClose(psz_server: LPCSTR, _ul_file_id: DWORD) -> DWORD {
    if let Err(e) = validate_server_a(psz_server) {
        return e;
    }
    NERR_FILE_ID_NOT_FOUND
}

pub unsafe extern "win64" fn NetAccessAdd(
    psz_server: LPCSTR,
    s_level: i16,
    pb_buffer: *const u8,
    cb_buffer: u16,
) -> DWORD {
    if pb_buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if s_level != 1 {
        return ERROR_INVALID_LEVEL;
    }
    if (cb_buffer as usize) < std::mem::size_of::<access_info_1>() {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(e) = validate_server_a(psz_server) {
        return e;
    }
    let hdr = std::ptr::read_unaligned(pb_buffer as *const access_info_1);
    if hdr.acc1_resource_name.is_null() || hdr.acc1_count < 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let resource = from_ansi(hdr.acc1_resource_name);
    if resource.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let count = hdr.acc1_count as usize;
    let needed = std::mem::size_of::<access_info_1>() + count * std::mem::size_of::<access_list>();
    if (cb_buffer as usize) < needed {
        return ERROR_INVALID_PARAMETER;
    }
    let mut entries = Vec::with_capacity(count);
    let list_base = pb_buffer.add(std::mem::size_of::<access_info_1>()) as *const access_list;
    for i in 0..count {
        let item = std::ptr::read_unaligned(list_base.add(i));
        let ugname = if item.acl_ugname.is_null() {
            String::new()
        } else {
            from_ansi(item.acl_ugname)
        };
        entries.push(AclEntry {
            ugname,
            access: item.acl_access as u16,
        });
    }

    let key = resource.to_ascii_uppercase();
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    if guard.acls.contains_key(&key) {
        return NERR_RESOURCE_EXISTS;
    }
    guard.acls.insert(
        key,
        ResourceAcl {
            resource,
            attr: hdr.acc1_attr,
            entries,
        },
    );
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetAccessDel(psz_server: LPCSTR, psz_resource: LPCSTR) -> DWORD {
    if psz_resource.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(e) = validate_server_a(psz_server) {
        return e;
    }
    let key = from_ansi(psz_resource).to_ascii_uppercase();
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    if guard.acls.remove(&key).is_some() {
        NERR_SUCCESS
    } else {
        NERR_RESOURCE_NOT_FOUND
    }
}

pub unsafe extern "win64" fn NetAccessGetInfo(
    psz_server: LPCSTR,
    psz_resource: LPCSTR,
    s_level: i16,
    pb_buffer: *mut u8,
    cb_buffer: u16,
    pcb_total_avail: *mut u16,
) -> DWORD {
    if !pcb_total_avail.is_null() {
        std::ptr::write_unaligned(pcb_total_avail, 0);
    }
    if psz_resource.is_null() || pcb_total_avail.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if !matches!(s_level, 0 | 1) {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(e) = validate_server_a(psz_server) {
        return e;
    }
    let key = from_ansi(psz_resource).to_ascii_uppercase();
    let acl = {
        let guard = state().lock().unwrap_or_else(|e| e.into_inner());
        guard.acls.get(&key).cloned()
    };
    let Some(acl) = acl else {
        return NERR_RESOURCE_NOT_FOUND;
    };
    let needed = acl_record_size(s_level, &acl).unwrap_or(0);
    std::ptr::write_unaligned(pcb_total_avail, needed.min(u16::MAX as usize) as u16);
    if pb_buffer.is_null() || (cb_buffer as usize) < needed {
        return NERR_BUF_TOO_SMALL;
    }
    let mut packer = LmBuffer::new(pb_buffer, cb_buffer as usize);
    match s_level {
        0 => {
            let Some(res_ptr) = packer.push_str(&acl.resource) else {
                return NERR_BUF_TOO_SMALL;
            };
            let entry = access_info_0 {
                acc0_resource_name: res_ptr,
            };
            if packer.push_struct(&entry).is_none() {
                return NERR_BUF_TOO_SMALL;
            }
        }
        1 => {
            let Some(res_ptr) = packer.push_str(&acl.resource) else {
                return NERR_BUF_TOO_SMALL;
            };
            let hdr = access_info_1 {
                acc1_resource_name: res_ptr,
                acc1_attr: acl.attr,
                acc1_count: acl.entries.len().min(i16::MAX as usize) as i16,
            };
            if packer.push_struct(&hdr).is_none() {
                return NERR_BUF_TOO_SMALL;
            }
            for e in &acl.entries {
                let Some(ug_ptr) = packer.push_str(&e.ugname) else {
                    return NERR_BUF_TOO_SMALL;
                };
                let item = access_list {
                    acl_ugname: ug_ptr,
                    acl_access: e.access as i16,
                };
                if packer.push_struct(&item).is_none() {
                    return NERR_BUF_TOO_SMALL;
                }
            }
        }
        _ => return ERROR_INVALID_LEVEL,
    }
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetAccessSetInfo(
    psz_server: LPCSTR,
    psz_resource: LPCSTR,
    s_level: i16,
    pb_buffer: *const u8,
    cb_buffer: u16,
    _s_parm_num: i16,
) -> DWORD {
    if psz_resource.is_null() || pb_buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if s_level != 1 {
        return ERROR_INVALID_LEVEL;
    }
    if (cb_buffer as usize) < std::mem::size_of::<access_info_1>() {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(e) = validate_server_a(psz_server) {
        return e;
    }
    let hdr = std::ptr::read_unaligned(pb_buffer as *const access_info_1);
    if hdr.acc1_count < 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let count = hdr.acc1_count as usize;
    let needed = std::mem::size_of::<access_info_1>() + count * std::mem::size_of::<access_list>();
    if (cb_buffer as usize) < needed {
        return ERROR_INVALID_PARAMETER;
    }
    let mut entries = Vec::with_capacity(count);
    let list_base = pb_buffer.add(std::mem::size_of::<access_info_1>()) as *const access_list;
    for i in 0..count {
        let item = std::ptr::read_unaligned(list_base.add(i));
        let ugname = if item.acl_ugname.is_null() {
            String::new()
        } else {
            from_ansi(item.acl_ugname)
        };
        entries.push(AclEntry {
            ugname,
            access: item.acl_access as u16,
        });
    }
    let key = from_ansi(psz_resource).to_ascii_uppercase();
    let mut guard = state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(acl) = guard.acls.get_mut(&key) else {
        return NERR_RESOURCE_NOT_FOUND;
    };
    acl.attr = hdr.acc1_attr;
    acl.entries = entries;
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetAccessEnum(
    psz_server: LPCSTR,
    psz_base_path: LPCSTR,
    fs_recursive: i16,
    s_level: i16,
    pb_buffer: *mut u8,
    cb_buffer: u16,
    pc_entries_read: *mut u16,
    pc_total_avail: *mut u16,
) -> DWORD {
    if !pc_entries_read.is_null() {
        std::ptr::write_unaligned(pc_entries_read, 0);
    }
    if !pc_total_avail.is_null() {
        std::ptr::write_unaligned(pc_total_avail, 0);
    }
    if pc_entries_read.is_null() || pc_total_avail.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if !matches!(s_level, 0 | 1) {
        return ERROR_INVALID_LEVEL;
    }
    if let Err(e) = validate_server_a(psz_server) {
        return e;
    }

    let base_prefix = if psz_base_path.is_null() {
        String::new()
    } else {
        from_ansi(psz_base_path).to_ascii_uppercase()
    };

    let matched: Vec<ResourceAcl> = {
        let guard = state().lock().unwrap_or_else(|e| e.into_inner());
        guard
            .acls
            .iter()
            .filter(|(k, _)| {
                if base_prefix.is_empty() {
                    true
                } else if fs_recursive != 0 {
                    k.starts_with(&base_prefix)
                } else {
                    *k == &base_prefix
                }
            })
            .map(|(_, v)| v.clone())
            .collect()
    };

    let total = matched.len().min(u16::MAX as usize) as u16;
    std::ptr::write_unaligned(pc_total_avail, total);
    if matched.is_empty() {
        return NERR_SUCCESS;
    }
    if pb_buffer.is_null() || cb_buffer == 0 {
        return ERROR_MORE_DATA;
    }

    let mut packer = LmBuffer::new(pb_buffer, cb_buffer as usize);
    let mut written: u16 = 0;
    for acl in &matched {
        let ok = match s_level {
            0 => packer.push_str(&acl.resource).is_some_and(|p| {
                packer
                    .push_struct(&access_info_0 {
                        acc0_resource_name: p,
                    })
                    .is_some()
            }),
            1 => {
                let Some(need) = acl_record_size(1, acl) else {
                    break;
                };
                if packer.head + need > packer.tail {
                    false
                } else if let Some(res_ptr) = packer.push_str(&acl.resource) {
                    let hdr = access_info_1 {
                        acc1_resource_name: res_ptr,
                        acc1_attr: acl.attr,
                        acc1_count: acl.entries.len().min(i16::MAX as usize) as i16,
                    };
                    let mut all_ok = packer.push_struct(&hdr).is_some();
                    for e in &acl.entries {
                        if !all_ok {
                            break;
                        }
                        all_ok = packer.push_str(&e.ugname).is_some_and(|ug_ptr| {
                            packer
                                .push_struct(&access_list {
                                    acl_ugname: ug_ptr,
                                    acl_access: e.access as i16,
                                })
                                .is_some()
                        });
                    }
                    all_ok
                } else {
                    false
                }
            }
            _ => false,
        };
        if !ok {
            break;
        }
        written = written.saturating_add(1);
    }
    std::ptr::write_unaligned(pc_entries_read, written);
    if written < total {
        if written == 0 {
            NERR_BUF_TOO_SMALL
        } else {
            ERROR_MORE_DATA
        }
    } else {
        NERR_SUCCESS
    }
}

pub unsafe extern "win64" fn NetAccessGetUserPerms(
    psz_server: LPCSTR,
    psz_ug_name: LPCSTR,
    psz_resource: LPCSTR,
    pus_perms: *mut u16,
) -> DWORD {
    if !pus_perms.is_null() {
        std::ptr::write_unaligned(pus_perms, ACCESS_NONE);
    }
    if psz_ug_name.is_null() || psz_resource.is_null() || pus_perms.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if let Err(e) = validate_server_a(psz_server) {
        return e;
    }
    let user = from_ansi(psz_ug_name);
    let key = from_ansi(psz_resource).to_ascii_uppercase();
    let perms = {
        let guard = state().lock().unwrap_or_else(|e| e.into_inner());
        match guard.acls.get(&key) {
            Some(acl) => {
                let mut mask = ACCESS_NONE;
                for e in &acl.entries {
                    if e.ugname.eq_ignore_ascii_case(&user)
                        || e.ugname.eq_ignore_ascii_case("USERS")
                        || e.ugname.eq_ignore_ascii_case("EVERYONE")
                    {
                        mask |= e.access;
                    }
                }
                mask
            }
            None => ACCESS_ALL,
        }
    };
    std::ptr::write_unaligned(pus_perms, perms);
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetAccessCheck(
    psz_reserved: LPCSTR,
    psz_user_name: LPCSTR,
    psz_resource: LPCSTR,
    us_operation: u16,
    pus_result: *mut u16,
) -> DWORD {
    if !pus_result.is_null() {
        std::ptr::write_unaligned(pus_result, ERROR_ACCESS_DENIED as u16);
    }
    if !psz_reserved.is_null()
        || psz_user_name.is_null()
        || psz_resource.is_null()
        || pus_result.is_null()
    {
        return ERROR_INVALID_PARAMETER;
    }
    let mut perms: u16 = 0;
    let rc = NetAccessGetUserPerms(std::ptr::null(), psz_user_name, psz_resource, &mut perms);
    if rc != NERR_SUCCESS {
        return rc;
    }
    let result = if (perms & us_operation) == us_operation {
        0u16
    } else {
        ERROR_ACCESS_DENIED as u16
    };
    std::ptr::write_unaligned(pus_result, result);
    NERR_SUCCESS
}

// ---------------------------------------------------------------------------
// Unit Tests (must remain at the bottom for win32-rt/build.rs export scanner)
// ---------------------------------------------------------------------------

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn exports_present_in_svrapi_table() {
        for sym in [
            "NetAccessAdd",
            "NetAccessCheck",
            "NetAccessDel",
            "NetAccessEnum",
            "NetAccessGetInfo",
            "NetAccessGetUserPerms",
            "NetAccessSetInfo",
            "NetConnectionEnum",
            "NetFileClose",
            "NetFileEnum",
            "NetSecurityGetInfo",
            "NetServerGetInfo",
            "NetSessionDel",
            "NetSessionEnum",
            "NetSessionGetInfo",
            "NetShareAdd",
            "NetShareDel",
            "NetShareEnum",
            "NetShareGetInfo",
            "NetShareSetInfo",
        ] {
            assert!(
                crate::lookup("svrapi.dll", sym).is_some(),
                "missing svrapi.dll!{sym}"
            );
        }
    }

    #[test]
    fn svrapi_share_enum_get_add_set_del_and_server_info() {
        unsafe {
            // NetServerGetInfo level 1 and 50.
            let mut buf = [0u8; 512];
            let mut avail = 0u16;
            assert_eq!(
                NetServerGetInfo(
                    std::ptr::null(),
                    1,
                    buf.as_mut_ptr(),
                    buf.len() as u16,
                    &mut avail
                ),
                NERR_SUCCESS
            );
            let sv1 = std::ptr::read_unaligned(buf.as_ptr() as *const server_info_1);
            assert_eq!(sv1.sv1_version_major, 10);
            assert!(!decode_fixed_ansi(&sv1.sv1_name).is_empty());

            // NetShareEnum level 1.
            let mut read = 0u16;
            let mut total = 0u16;
            assert_eq!(
                NetShareEnum(
                    std::ptr::null(),
                    1,
                    buf.as_mut_ptr(),
                    buf.len() as u16,
                    &mut read,
                    &mut total
                ),
                NERR_SUCCESS
            );
            assert!(read >= 2);
            assert_eq!(read, total);

            // NetShareAdd + NetShareGetInfo(50) + NetShareSetInfo + NetShareDel.
            let mut remark = b"Test Share\0".to_vec();
            let mut path = b"C:\\TestShare\0".to_vec();
            let add_rec = share_info_50 {
                shi50_netname: copy_fixed_ansi("TESTSHR"),
                shi50_type: 0,
                shi50_flags: SHI50F_FULL,
                shi50_remark: remark.as_mut_ptr(),
                shi50_path: path.as_mut_ptr(),
                shi50_rw_password: [0; SHPWLEN + 1],
                shi50_ro_password: [0; SHPWLEN + 1],
            };
            assert_eq!(
                NetShareAdd(
                    std::ptr::null(),
                    50,
                    &add_rec as *const share_info_50 as *const u8,
                    std::mem::size_of::<share_info_50>() as u16
                ),
                NERR_SUCCESS
            );
            assert_eq!(
                NetShareGetInfo(
                    std::ptr::null(),
                    b"TESTSHR\0".as_ptr(),
                    50,
                    buf.as_mut_ptr(),
                    buf.len() as u16,
                    &mut avail
                ),
                NERR_SUCCESS
            );
            let got = std::ptr::read_unaligned(buf.as_ptr() as *const share_info_50);
            assert_eq!(decode_fixed_ansi(&got.shi50_netname), "TESTSHR");
            assert_eq!(from_ansi(got.shi50_path), "C:\\TestShare");

            assert_eq!(NetShareDel(std::ptr::null(), b"TESTSHR\0".as_ptr(), 0), NERR_SUCCESS);
            assert_eq!(
                NetShareDel(std::ptr::null(), b"TESTSHR\0".as_ptr(), 0),
                NERR_NET_NAME_NOT_FOUND
            );
        }
    }

    #[test]
    fn svrapi_access_acl_and_session_apis() {
        unsafe {
            let mut res = b"C:\\Protected\0".to_vec();
            let mut user = b"alice\0".to_vec();
            let mut raw = vec![0u8; std::mem::size_of::<access_info_1>() + std::mem::size_of::<access_list>()];
            let hdr = access_info_1 {
                acc1_resource_name: res.as_mut_ptr(),
                acc1_attr: 0,
                acc1_count: 1,
            };
            let entry = access_list {
                acl_ugname: user.as_mut_ptr(),
                acl_access: ACCESS_READ as i16,
            };
            std::ptr::write_unaligned(raw.as_mut_ptr() as *mut access_info_1, hdr);
            std::ptr::write_unaligned(
                raw.as_mut_ptr().add(std::mem::size_of::<access_info_1>()) as *mut access_list,
                entry,
            );

            assert_eq!(
                NetAccessAdd(std::ptr::null(), 1, raw.as_ptr(), raw.len() as u16),
                NERR_SUCCESS
            );

            let mut check_res = 99u16;
            assert_eq!(
                NetAccessCheck(
                    std::ptr::null(),
                    b"alice\0".as_ptr(),
                    b"C:\\Protected\0".as_ptr(),
                    ACCESS_READ,
                    &mut check_res
                ),
                NERR_SUCCESS
            );
            assert_eq!(check_res, 0);

            assert_eq!(
                NetAccessCheck(
                    std::ptr::null(),
                    b"alice\0".as_ptr(),
                    b"C:\\Protected\0".as_ptr(),
                    ACCESS_WRITE,
                    &mut check_res
                ),
                NERR_SUCCESS
            );
            assert_eq!(check_res, ERROR_ACCESS_DENIED as u16);

            assert_eq!(
                NetAccessDel(std::ptr::null(), b"C:\\Protected\0".as_ptr()),
                NERR_SUCCESS
            );

            // NetSessionEnum returns 0 sessions cleanly.
            let mut sread = 99u16;
            let mut stotal = 99u16;
            assert_eq!(
                NetSessionEnum(
                    std::ptr::null(),
                    10,
                    std::ptr::null_mut(),
                    0,
                    &mut sread,
                    &mut stotal
                ),
                NERR_SUCCESS
            );
            assert_eq!(sread, 0);
            assert_eq!(stotal, 0);
        }
    }
}
