// Ported from Wine 11.23 dlls/samlib/ (LGPL-2.1-or-later)
//! `samlib.dll`: Windows Security Account Manager (SAM) client runtime backed
//! by a thread-safe local SAM store seeded with the current POSIX user,
//! built-in Windows accounts (`Administrator`, `Guest`), and local `Builtin`
//! domain groups/aliases.

use std::collections::HashMap;
use std::ffi::{c_void, CStr};
use std::sync::{Mutex, OnceLock};

use crate::types::{DWORD, HANDLE, LPVOID, NTSTATUS, ULONG};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// NTSTATUS constants & SAM enums
// ---------------------------------------------------------------------------

pub const STATUS_SUCCESS: NTSTATUS = 0x0000_0000;
pub const STATUS_MORE_ENTRIES: NTSTATUS = 0x0000_0105;
pub const STATUS_SOME_NOT_MAPPED: NTSTATUS = 0x0000_0107;
pub const STATUS_NO_MORE_ENTRIES: NTSTATUS = 0x8000_001Au32 as NTSTATUS;
pub const STATUS_NOT_IMPLEMENTED: NTSTATUS = 0xC000_0002u32 as NTSTATUS;
pub const STATUS_INVALID_INFO_CLASS: NTSTATUS = 0xC000_0003u32 as NTSTATUS;
pub const STATUS_INVALID_HANDLE: NTSTATUS = 0xC000_0008u32 as NTSTATUS;
pub const STATUS_INVALID_PARAMETER: NTSTATUS = 0xC000_000Du32 as NTSTATUS;
pub const STATUS_NO_MEMORY: NTSTATUS = 0xC000_0017u32 as NTSTATUS;
pub const STATUS_ACCESS_DENIED: NTSTATUS = 0xC000_0022u32 as NTSTATUS;
pub const STATUS_OBJECT_NAME_NOT_FOUND: NTSTATUS = 0xC000_0034u32 as NTSTATUS;
pub const STATUS_USER_EXISTS: NTSTATUS = 0xC000_0063u32 as NTSTATUS;
pub const STATUS_NO_SUCH_USER: NTSTATUS = 0xC000_0064u32 as NTSTATUS;
pub const STATUS_GROUP_EXISTS: NTSTATUS = 0xC000_0065u32 as NTSTATUS;
pub const STATUS_NO_SUCH_GROUP: NTSTATUS = 0xC000_0066u32 as NTSTATUS;
pub const STATUS_NONE_MAPPED: NTSTATUS = 0xC000_0073u32 as NTSTATUS;
pub const STATUS_NO_SUCH_DOMAIN: NTSTATUS = 0xC000_00DFu32 as NTSTATUS;
pub const STATUS_NO_SUCH_ALIAS: NTSTATUS = 0xC000_0151u32 as NTSTATUS;
pub const STATUS_ALIAS_EXISTS: NTSTATUS = 0xC000_0154u32 as NTSTATUS;

// SID_NAME_USE values
pub const SID_TYPE_USER: u32 = 1;
pub const SID_TYPE_GROUP: u32 = 2;
pub const SID_TYPE_DOMAIN: u32 = 3;
pub const SID_TYPE_ALIAS: u32 = 4;
pub const SID_TYPE_UNKNOWN: u32 = 8;

// USER_INFORMATION_CLASS values
pub const USER_GENERAL_INFORMATION: u32 = 1;
pub const USER_PREFERENCES_INFORMATION: u32 = 2;
pub const USER_LOGON_INFORMATION: u32 = 3;
pub const USER_ACCOUNT_INFORMATION: u32 = 5;
pub const USER_NAME_INFORMATION: u32 = 6;
pub const USER_ACCOUNT_NAME_INFORMATION: u32 = 7;
pub const USER_FULL_NAME_INFORMATION: u32 = 8;
pub const USER_PRIMARY_GROUP_INFORMATION: u32 = 9;
pub const USER_HOME_INFORMATION: u32 = 10;
pub const USER_SCRIPT_INFORMATION: u32 = 11;
pub const USER_PROFILE_INFORMATION: u32 = 12;
pub const USER_ADMIN_COMMENT_INFORMATION: u32 = 13;
pub const USER_WORKSTATIONS_INFORMATION: u32 = 14;
pub const USER_CONTROL_INFORMATION: u32 = 16;
pub const USER_ALL_INFORMATION: u32 = 21;

// DOMAIN_INFORMATION_CLASS values
pub const DOMAIN_NAME_INFORMATION: u32 = 5;
pub const DOMAIN_GENERAL_INFORMATION: u32 = 2;

// USER_ACCOUNT_CONTROL flags
pub const USER_ACCOUNT_DISABLED: u32 = 0x0000_0001;
pub const USER_NORMAL_ACCOUNT: u32 = 0x0000_0010;
pub const USER_DONT_EXPIRE_PASSWORD: u32 = 0x0000_0200;

pub const DOMAIN_USER_RID_ADMIN: u32 = 500;
pub const DOMAIN_USER_RID_GUEST: u32 = 501;
pub const DOMAIN_GROUP_RID_USERS: u32 = 513;
pub const DOMAIN_ALIAS_RID_ADMINS: u32 = 544;
pub const DOMAIN_ALIAS_RID_USERS: u32 = 545;
pub const DOMAIN_ALIAS_RID_GUESTS: u32 = 546;

const SAM_HANDLE_BASE: usize = 0x5341_4D00;

// ---------------------------------------------------------------------------
// Exact Windows x64 (LLP64) SAM structures (ntsam.h)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SamUnicodeString {
    pub len: u16,
    pub max: u16,
    pub buf: *mut u16,
}
const _: () = assert!(std::mem::size_of::<SamUnicodeString>() == 16);

impl SamUnicodeString {
    pub const fn empty() -> Self {
        Self {
            len: 0,
            max: 0,
            buf: std::ptr::null_mut(),
        }
    }
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SamRidEnumeration {
    pub relative_id: ULONG,
    pub _pad: ULONG,
    pub name: SamUnicodeString,
}
const _: () = assert!(std::mem::size_of::<SamRidEnumeration>() == 24);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct GroupMembership {
    pub relative_id: ULONG,
    pub attributes: ULONG,
}
const _: () = assert!(std::mem::size_of::<GroupMembership>() == 8);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UserGeneralInformation {
    pub user_name: SamUnicodeString,
    pub full_name: SamUnicodeString,
    pub primary_group_id: ULONG,
    pub _pad: ULONG,
    pub admin_comment: SamUnicodeString,
    pub user_comment: SamUnicodeString,
}
const _: () = assert!(std::mem::size_of::<UserGeneralInformation>() == 72);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UserNameInformation {
    pub user_name: SamUnicodeString,
    pub full_name: SamUnicodeString,
}
const _: () = assert!(std::mem::size_of::<UserNameInformation>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UserHomeInformation {
    pub home_directory: SamUnicodeString,
    pub home_directory_drive: SamUnicodeString,
}
const _: () = assert!(std::mem::size_of::<UserHomeInformation>() == 32);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct SrSecurityDescriptor {
    pub length: ULONG,
    pub _pad: ULONG,
    pub security_descriptor: *mut u8,
}
const _: () = assert!(std::mem::size_of::<SrSecurityDescriptor>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LogonHours {
    pub units_per_week: u16,
    pub _pad: [u16; 3],
    pub logon_hours: *mut u8,
}
const _: () = assert!(std::mem::size_of::<LogonHours>() == 16);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UserLogonInformation {
    pub user_name: SamUnicodeString,
    pub full_name: SamUnicodeString,
    pub user_id: ULONG,
    pub primary_group_id: ULONG,
    pub home_directory: SamUnicodeString,
    pub home_directory_drive: SamUnicodeString,
    pub script_path: SamUnicodeString,
    pub profile_path: SamUnicodeString,
    pub workstations: SamUnicodeString,
    pub last_logon: i64,
    pub last_logoff: i64,
    pub password_last_set: i64,
    pub password_can_change: i64,
    pub password_must_change: i64,
    pub logon_hours: LogonHours,
    pub bad_password_count: u16,
    pub logon_count: u16,
    pub user_account_control: ULONG,
}
const _: () = assert!(std::mem::size_of::<UserLogonInformation>() == 184);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UserAccountInformation {
    pub user_name: SamUnicodeString,
    pub full_name: SamUnicodeString,
    pub user_id: ULONG,
    pub primary_group_id: ULONG,
    pub home_directory: SamUnicodeString,
    pub home_directory_drive: SamUnicodeString,
    pub script_path: SamUnicodeString,
    pub profile_path: SamUnicodeString,
    pub admin_comment: SamUnicodeString,
    pub workstations: SamUnicodeString,
    pub last_logon: i64,
    pub last_logoff: i64,
    pub logon_hours: LogonHours,
    pub bad_password_count: u16,
    pub logon_count: u16,
    pub _pad_ts: ULONG,
    pub password_last_set: i64,
    pub account_expires: i64,
    pub user_account_control: ULONG,
    pub _pad_end: ULONG,
}
const _: () = assert!(std::mem::size_of::<UserAccountInformation>() == 200);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UserAllInformation {
    pub last_logon: i64,
    pub last_logoff: i64,
    pub password_last_set: i64,
    pub account_expires: i64,
    pub password_can_change: i64,
    pub password_must_change: i64,
    pub user_name: SamUnicodeString,
    pub full_name: SamUnicodeString,
    pub home_directory: SamUnicodeString,
    pub home_directory_drive: SamUnicodeString,
    pub script_path: SamUnicodeString,
    pub profile_path: SamUnicodeString,
    pub admin_comment: SamUnicodeString,
    pub workstations: SamUnicodeString,
    pub user_comment: SamUnicodeString,
    pub parameters: SamUnicodeString,
    pub lm_password: SamUnicodeString,
    pub nt_password: SamUnicodeString,
    pub private_data: SamUnicodeString,
    pub security_descriptor: SrSecurityDescriptor,
    pub user_id: ULONG,
    pub primary_group_id: ULONG,
    pub user_account_control: ULONG,
    pub which_fields: ULONG,
    pub logon_hours: LogonHours,
    pub bad_password_count: u16,
    pub logon_count: u16,
    pub country_code: u16,
    pub code_page: u16,
    pub lm_password_present: u8,
    pub nt_password_present: u8,
    pub password_expired: u8,
    pub private_data_sensitive: u8,
    pub _pad_end: ULONG,
}
const _: () = assert!(std::mem::size_of::<UserAllInformation>() == 320);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DomainGeneralInformation {
    pub force_logoff: i64,
    pub oem_information: SamUnicodeString,
    pub domain_name: SamUnicodeString,
    pub replica_source_node_name: SamUnicodeString,
    pub domain_modified_count: i64,
    pub domain_server_state: ULONG,
    pub domain_server_role: ULONG,
    pub uas_compatibility_required: u8,
    pub _pad0: [u8; 3],
    pub user_count: ULONG,
    pub group_count: ULONG,
    pub alias_count: ULONG,
}
const _: () = assert!(std::mem::size_of::<DomainGeneralInformation>() == 88);

// ---------------------------------------------------------------------------
// Single-buffer packer (freed in one call to SamFreeMemory)
// ---------------------------------------------------------------------------

struct SamPacker {
    base: *mut u8,
    cursor: usize,
    total: usize,
}

impl SamPacker {
    unsafe fn alloc(total: usize, header_bytes: usize) -> Result<Self, NTSTATUS> {
        let base = crate::heap::alloc(total.max(1), true) as *mut u8;
        if base.is_null() {
            return Err(STATUS_NO_MEMORY);
        }
        Ok(Self {
            base,
            cursor: header_bytes,
            total,
        })
    }

    fn base(&self) -> *mut u8 {
        self.base
    }

    unsafe fn push_unicode_string(&mut self, s: &str) -> SamUnicodeString {
        let units: Vec<u16> = s.encode_utf16().collect();
        let byte_len = units.len() * 2;
        let max_bytes = byte_len + 2;
        debug_assert!(self.cursor + max_bytes <= self.total);
        let dst = self.base.add(self.cursor) as *mut u16;
        for (i, &u) in units.iter().enumerate() {
            std::ptr::write_unaligned(dst.add(i), u);
        }
        std::ptr::write_unaligned(dst.add(units.len()), 0u16);
        self.cursor += max_bytes;
        SamUnicodeString {
            len: byte_len.min(0xFFFC) as u16,
            max: max_bytes.min(0xFFFE) as u16,
            buf: dst,
        }
    }
}

fn ustr_storage_bytes(s: &str) -> usize {
    (s.encode_utf16().count() + 1) * 2
}

unsafe fn read_unicode_string(p: *const SamUnicodeString) -> Option<String> {
    if p.is_null() {
        return None;
    }
    let us = std::ptr::read_unaligned(p);
    if us.buf.is_null() || us.len == 0 {
        return Some(String::new());
    }
    let count = (us.len as usize) / 2;
    let mut units = Vec::with_capacity(count.min(4096));
    for i in 0..count {
        let u = std::ptr::read_unaligned(us.buf.add(i));
        units.push(u);
    }
    Some(String::from_utf16_lossy(&units))
}

// ---------------------------------------------------------------------------
// SID helpers (binary Windows SID layout)
// ---------------------------------------------------------------------------

fn encode_sid(authority: [u8; 6], sub_authorities: &[u32]) -> Vec<u8> {
    let mut out = Vec::with_capacity(8 + sub_authorities.len() * 4);
    out.push(1u8); // Revision
    out.push(sub_authorities.len() as u8);
    out.extend_from_slice(&authority);
    for &sub in sub_authorities {
        out.extend_from_slice(&sub.to_le_bytes());
    }
    out
}

unsafe fn read_sid_bytes(sid: *const u8) -> Option<Vec<u8>> {
    if sid.is_null() {
        return None;
    }
    let rev = std::ptr::read_unaligned(sid);
    let sub_cnt = std::ptr::read_unaligned(sid.add(1));
    if rev != 1 || sub_cnt > 15 {
        return None;
    }
    let total = 8 + (sub_cnt as usize) * 4;
    let mut out = vec![0u8; total];
    std::ptr::copy_nonoverlapping(sid, out.as_mut_ptr(), total);
    Some(out)
}

unsafe fn alloc_sid_heap(sid_bytes: &[u8]) -> Result<*mut u8, NTSTATUS> {
    let raw = crate::heap::alloc(sid_bytes.len(), false) as *mut u8;
    if raw.is_null() {
        return Err(STATUS_NO_MEMORY);
    }
    std::ptr::copy_nonoverlapping(sid_bytes.as_ptr(), raw, sid_bytes.len());
    Ok(raw)
}

// ---------------------------------------------------------------------------
// Local SAM database & handle table
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct SamUser {
    rid: u32,
    name: String,
    full_name: String,
    home_dir: String,
    profile_path: String,
    script_path: String,
    admin_comment: String,
    user_comment: String,
    primary_group_rid: u32,
    account_control: u32,
}

#[derive(Clone, Debug)]
struct SamGroup {
    rid: u32,
    name: String,
    comment: String,
    members: Vec<u32>,
}

#[derive(Clone, Debug)]
struct SamAlias {
    rid: u32,
    name: String,
    comment: String,
    members: Vec<Vec<u8>>, // member SID bytes
}

#[derive(Clone, Debug)]
struct SamDomain {
    id: u32,
    name: String,
    sid_authority: [u8; 6],
    sid_subs: Vec<u32>,
    users: Vec<SamUser>,
    groups: Vec<SamGroup>,
    aliases: Vec<SamAlias>,
    next_rid: u32,
}

impl SamDomain {
    fn sid_bytes(&self) -> Vec<u8> {
        encode_sid(self.sid_authority, &self.sid_subs)
    }

    fn member_sid_bytes(&self, rid: u32) -> Vec<u8> {
        let mut subs = self.sid_subs.clone();
        subs.push(rid);
        encode_sid(self.sid_authority, &subs)
    }
}

#[derive(Clone, Debug)]
enum SamObject {
    Server,
    Domain { domain_idx: usize },
    User { domain_idx: usize, rid: u32 },
    Group { domain_idx: usize, rid: u32, access: DWORD },
    Alias { domain_idx: usize, rid: u32 },
}

struct SamDb {
    domains: Vec<SamDomain>,
    handles: HashMap<usize, SamObject>,
    next_handle: usize,
}

fn local_computer_name() -> String {
    let cfg = crate::config::app_config().computer_name;
    if !cfg.is_empty() {
        return cfg;
    }
    let mut buf = [0u8; 256];
    let rc = unsafe { libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len() - 1) };
    if rc == 0 {
        let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
        let raw = String::from_utf8_lossy(&buf[..end]);
        let short = raw.split('.').next().unwrap_or(&raw);
        if !short.is_empty() {
            return short.to_ascii_uppercase();
        }
    }
    "WORKSTATION".to_string()
}

fn seed_current_user() -> SamUser {
    let uid = unsafe { libc::geteuid() };
    let mut name = std::env::var("USER")
        .ok()
        .filter(|s| !s.is_empty())
        .unwrap_or_else(|| "player".to_string());
    let mut full_name = String::new();
    unsafe {
        let mut pwd: libc::passwd = std::mem::zeroed();
        let mut buf = vec![0 as libc::c_char; 4096];
        let mut res: *mut libc::passwd = std::ptr::null_mut();
        if libc::getpwuid_r(uid, &mut pwd, buf.as_mut_ptr(), buf.len(), &mut res) == 0
            && !res.is_null()
        {
            if !pwd.pw_name.is_null() {
                let s = CStr::from_ptr(pwd.pw_name).to_string_lossy().into_owned();
                if !s.is_empty() {
                    name = s;
                }
            }
            if !pwd.pw_gecos.is_null() {
                full_name = CStr::from_ptr(pwd.pw_gecos)
                    .to_string_lossy()
                    .split(',')
                    .next()
                    .unwrap_or("")
                    .to_string();
            }
        }
    }
    let profile = format!("C:\\Users\\{name}");
    SamUser {
        rid: 1000u32.saturating_add(uid),
        name,
        full_name,
        home_dir: profile.clone(),
        profile_path: profile,
        script_path: String::new(),
        admin_comment: String::new(),
        user_comment: String::new(),
        primary_group_rid: DOMAIN_GROUP_RID_USERS,
        account_control: USER_NORMAL_ACCOUNT | USER_DONT_EXPIRE_PASSWORD,
    }
}

fn sam_db() -> &'static Mutex<SamDb> {
    static DB: OnceLock<Mutex<SamDb>> = OnceLock::new();
    DB.get_or_init(|| {
        let comp = local_computer_name();
        let cur = seed_current_user();
        let cur_rid = cur.rid;
        let account_subs = vec![21, 1000, 2000, 3000];
        let cur_sid = {
            let mut s = account_subs.clone();
            s.push(cur_rid);
            encode_sid([0, 0, 0, 0, 0, 5], &s)
        };
        let admin_sid = {
            let mut s = account_subs.clone();
            s.push(DOMAIN_USER_RID_ADMIN);
            encode_sid([0, 0, 0, 0, 0, 5], &s)
        };

        let mut users = vec![
            SamUser {
                rid: DOMAIN_USER_RID_ADMIN,
                name: "Administrator".to_string(),
                full_name: "Administrator".to_string(),
                home_dir: "C:\\Users\\Administrator".to_string(),
                profile_path: "C:\\Users\\Administrator".to_string(),
                script_path: String::new(),
                admin_comment: "Built-in account for administering the computer/domain".to_string(),
                user_comment: String::new(),
                primary_group_rid: DOMAIN_GROUP_RID_USERS,
                account_control: USER_NORMAL_ACCOUNT | USER_DONT_EXPIRE_PASSWORD,
            },
            SamUser {
                rid: DOMAIN_USER_RID_GUEST,
                name: "Guest".to_string(),
                full_name: "Guest".to_string(),
                home_dir: String::new(),
                profile_path: String::new(),
                script_path: String::new(),
                admin_comment: "Built-in account for guest access".to_string(),
                user_comment: String::new(),
                primary_group_rid: DOMAIN_GROUP_RID_USERS,
                account_control: USER_NORMAL_ACCOUNT
                    | USER_ACCOUNT_DISABLED
                    | USER_DONT_EXPIRE_PASSWORD,
            },
        ];
        if !users
            .iter()
            .any(|u| u.name.eq_ignore_ascii_case(&cur.name))
        {
            users.push(cur);
        }

        let account_domain = SamDomain {
            id: 0,
            name: comp,
            sid_authority: [0, 0, 0, 0, 0, 5],
            sid_subs: account_subs,
            users,
            groups: vec![SamGroup {
                rid: DOMAIN_GROUP_RID_USERS,
                name: "None".to_string(),
                comment: "Ordinary users".to_string(),
                members: vec![DOMAIN_USER_RID_ADMIN, DOMAIN_USER_RID_GUEST, cur_rid],
            }],
            aliases: Vec::new(),
            next_rid: cur_rid.max(1000) + 100,
        };

        let builtin_domain = SamDomain {
            id: 1,
            name: "Builtin".to_string(),
            sid_authority: [0, 0, 0, 0, 0, 5],
            sid_subs: vec![32],
            users: Vec::new(),
            groups: Vec::new(),
            aliases: vec![
                SamAlias {
                    rid: DOMAIN_ALIAS_RID_ADMINS,
                    name: "Administrators".to_string(),
                    comment: "Administrators have complete and unrestricted access".to_string(),
                    members: vec![admin_sid, cur_sid.clone()],
                },
                SamAlias {
                    rid: DOMAIN_ALIAS_RID_USERS,
                    name: "Users".to_string(),
                    comment: "Users are prevented from making accidental system-wide changes"
                        .to_string(),
                    members: vec![cur_sid],
                },
                SamAlias {
                    rid: DOMAIN_ALIAS_RID_GUESTS,
                    name: "Guests".to_string(),
                    comment: "Guests have the same access as members of the Users group"
                        .to_string(),
                    members: Vec::new(),
                },
            ],
            next_rid: 1000,
        };

        Mutex::new(SamDb {
            domains: vec![account_domain, builtin_domain],
            handles: HashMap::new(),
            next_handle: SAM_HANDLE_BASE + 1,
        })
    })
}

fn alloc_handle(db: &mut SamDb, obj: SamObject) -> HANDLE {
    let h = db.next_handle;
    db.next_handle = db.next_handle.wrapping_add(1);
    db.handles.insert(h, obj);
    h as HANDLE
}

fn is_local_server_name(name: Option<&str>) -> bool {
    let Some(s) = name else {
        return true;
    };
    let t = s.trim_start_matches('\\');
    t.is_empty()
        || t.eq_ignore_ascii_case("localhost")
        || t == "."
        || t == "127.0.0.1"
        || t.eq_ignore_ascii_case(&local_computer_name())
}

// ---------------------------------------------------------------------------
// Core SAM API exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn SamConnect(
    server_name: *const SamUnicodeString,
    server_handle: *mut HANDLE,
    _desired_access: DWORD,
    _object_attributes: *const c_void,
) -> NTSTATUS {
    if server_handle.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(server_handle, std::ptr::null_mut());
    let name_opt = read_unicode_string(server_name);
    if !is_local_server_name(name_opt.as_deref()) {
        return STATUS_OBJECT_NAME_NOT_FOUND;
    }
    let mut db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
    let h = alloc_handle(&mut db, SamObject::Server);
    std::ptr::write_unaligned(server_handle, h);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SamConnectWithCreds(
    server_name: *const SamUnicodeString,
    server_handle: *mut HANDLE,
    desired_access: DWORD,
    object_attributes: *const c_void,
    _auth_identity: *const c_void,
    _server_princ_name: *const c_void,
    _unk: *mut DWORD,
) -> NTSTATUS {
    SamConnect(server_name, server_handle, desired_access, object_attributes)
}

pub unsafe extern "win64" fn SamCloseHandle(sam_handle: HANDLE) -> NTSTATUS {
    if sam_handle.is_null() {
        return STATUS_INVALID_HANDLE;
    }
    let mut db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
    if db.handles.remove(&(sam_handle as usize)).is_some() {
        STATUS_SUCCESS
    } else {
        STATUS_INVALID_HANDLE
    }
}

pub unsafe extern "win64" fn SamFreeMemory(buffer: LPVOID) -> NTSTATUS {
    if !buffer.is_null() {
        crate::heap::free(buffer);
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SamEnumerateDomainsInSamServer(
    server_handle: HANDLE,
    enumeration_context: *mut ULONG,
    buffer: *mut LPVOID,
    _preferred_maximum_length: ULONG,
    count_returned: *mut ULONG,
) -> NTSTATUS {
    if enumeration_context.is_null() || buffer.is_null() || count_returned.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(buffer, std::ptr::null_mut());
    std::ptr::write_unaligned(count_returned, 0);

    let items: Vec<(u32, String)> = {
        let db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(db.handles.get(&(server_handle as usize)), Some(SamObject::Server)) {
            return STATUS_INVALID_HANDLE;
        }
        db.domains.iter().map(|d| (d.id, d.name.clone())).collect()
    };

    let start = std::ptr::read_unaligned(enumeration_context) as usize;
    if start >= items.len() {
        return STATUS_NO_MORE_ENTRIES;
    }
    let slice = &items[start..];
    let hdr = slice.len() * std::mem::size_of::<SamRidEnumeration>();
    let str_bytes: usize = slice.iter().map(|(_, n)| ustr_storage_bytes(n)).sum();
    let mut packer = match SamPacker::alloc(hdr + str_bytes, hdr) {
        Ok(p) => p,
        Err(st) => return st,
    };
    for (i, (id, name)) in slice.iter().enumerate() {
        let entry = SamRidEnumeration {
            relative_id: *id,
            _pad: 0,
            name: packer.push_unicode_string(name),
        };
        std::ptr::write_unaligned((packer.base() as *mut SamRidEnumeration).add(i), entry);
    }
    std::ptr::write_unaligned(enumeration_context, items.len() as ULONG);
    std::ptr::write_unaligned(buffer, packer.base() as LPVOID);
    std::ptr::write_unaligned(count_returned, slice.len() as ULONG);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SamLookupDomainInSamServer(
    server_handle: HANDLE,
    name: *const SamUnicodeString,
    domain_id: *mut *mut u8,
) -> NTSTATUS {
    if domain_id.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(domain_id, std::ptr::null_mut());
    let Some(target) = read_unicode_string(name) else {
        return STATUS_INVALID_PARAMETER;
    };
    let sid_bytes = {
        let db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
        if !matches!(db.handles.get(&(server_handle as usize)), Some(SamObject::Server)) {
            return STATUS_INVALID_HANDLE;
        }
        let Some(dom) = db
            .domains
            .iter()
            .find(|d| d.name.eq_ignore_ascii_case(&target))
        else {
            return STATUS_NO_SUCH_DOMAIN;
        };
        dom.sid_bytes()
    };
    match alloc_sid_heap(&sid_bytes) {
        Ok(ptr) => {
            std::ptr::write_unaligned(domain_id, ptr);
            STATUS_SUCCESS
        }
        Err(st) => st,
    }
}

pub unsafe extern "win64" fn SamOpenDomain(
    server_handle: HANDLE,
    _desired_access: DWORD,
    domain_id: *const u8,
    domain_handle: *mut HANDLE,
) -> NTSTATUS {
    if domain_handle.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(domain_handle, std::ptr::null_mut());
    let Some(target_sid) = read_sid_bytes(domain_id) else {
        return STATUS_INVALID_PARAMETER;
    };
    let mut db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
    if !matches!(db.handles.get(&(server_handle as usize)), Some(SamObject::Server)) {
        return STATUS_INVALID_HANDLE;
    }
    let Some(idx) = db.domains.iter().position(|d| d.sid_bytes() == target_sid) else {
        return STATUS_NO_SUCH_DOMAIN;
    };
    let h = alloc_handle(&mut db, SamObject::Domain { domain_idx: idx });
    std::ptr::write_unaligned(domain_handle, h);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SamOpenUser(
    domain_handle: HANDLE,
    _desired_access: DWORD,
    user_id: ULONG,
    user_handle: *mut HANDLE,
) -> NTSTATUS {
    if user_handle.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(user_handle, std::ptr::null_mut());
    let mut db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
    let domain_idx = match db.handles.get(&(domain_handle as usize)) {
        Some(SamObject::Domain { domain_idx }) => *domain_idx,
        _ => return STATUS_INVALID_HANDLE,
    };
    if !db.domains[domain_idx].users.iter().any(|u| u.rid == user_id) {
        return STATUS_NO_SUCH_USER;
    }
    let h = alloc_handle(
        &mut db,
        SamObject::User {
            domain_idx,
            rid: user_id,
        },
    );
    std::ptr::write_unaligned(user_handle, h);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SamOpenGroup(
    domain_handle: HANDLE,
    desired_access: DWORD,
    group_id: ULONG,
    group_handle: *mut HANDLE,
) -> NTSTATUS {
    if group_handle.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(group_handle, std::ptr::null_mut());
    let mut db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
    let domain_idx = match db.handles.get(&(domain_handle as usize)) {
        Some(SamObject::Domain { domain_idx }) => *domain_idx,
        _ => return STATUS_INVALID_HANDLE,
    };
    if !db.domains[domain_idx].groups.iter().any(|g| g.rid == group_id) {
        return STATUS_NO_SUCH_GROUP;
    }
    let h = alloc_handle(
        &mut db,
        SamObject::Group {
            domain_idx,
            rid: group_id,
            access: desired_access,
        },
    );
    std::ptr::write_unaligned(group_handle, h);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SamOpenAlias(
    domain_handle: HANDLE,
    _desired_access: DWORD,
    alias_id: ULONG,
    alias_handle: *mut HANDLE,
) -> NTSTATUS {
    if alias_handle.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(alias_handle, std::ptr::null_mut());
    let mut db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
    let domain_idx = match db.handles.get(&(domain_handle as usize)) {
        Some(SamObject::Domain { domain_idx }) => *domain_idx,
        _ => return STATUS_INVALID_HANDLE,
    };
    if !db.domains[domain_idx].aliases.iter().any(|a| a.rid == alias_id) {
        return STATUS_NO_SUCH_ALIAS;
    }
    let h = alloc_handle(
        &mut db,
        SamObject::Alias {
            domain_idx,
            rid: alias_id,
        },
    );
    std::ptr::write_unaligned(alias_handle, h);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SamQueryInformationUser(
    user_handle: HANDLE,
    user_information_class: ULONG,
    buffer: *mut LPVOID,
) -> NTSTATUS {
    if buffer.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(buffer, std::ptr::null_mut());

    let user = {
        let db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
        let (domain_idx, rid) = match db.handles.get(&(user_handle as usize)) {
            Some(SamObject::User { domain_idx, rid }) => (*domain_idx, *rid),
            _ => return STATUS_INVALID_HANDLE,
        };
        let Some(u) = db.domains[domain_idx].users.iter().find(|u| u.rid == rid) else {
            return STATUS_NO_SUCH_USER;
        };
        u.clone()
    };

    match user_information_class {
        USER_GENERAL_INFORMATION => {
            let hdr = std::mem::size_of::<UserGeneralInformation>();
            let total = hdr
                + ustr_storage_bytes(&user.name)
                + ustr_storage_bytes(&user.full_name)
                + ustr_storage_bytes(&user.admin_comment)
                + ustr_storage_bytes(&user.user_comment);
            let mut p = match SamPacker::alloc(total, hdr) {
                Ok(p) => p,
                Err(st) => return st,
            };
            let info = UserGeneralInformation {
                user_name: p.push_unicode_string(&user.name),
                full_name: p.push_unicode_string(&user.full_name),
                primary_group_id: user.primary_group_rid,
                _pad: 0,
                admin_comment: p.push_unicode_string(&user.admin_comment),
                user_comment: p.push_unicode_string(&user.user_comment),
            };
            std::ptr::write_unaligned(p.base() as *mut UserGeneralInformation, info);
            std::ptr::write_unaligned(buffer, p.base() as LPVOID);
            STATUS_SUCCESS
        }
        USER_NAME_INFORMATION => {
            let hdr = std::mem::size_of::<UserNameInformation>();
            let total = hdr + ustr_storage_bytes(&user.name) + ustr_storage_bytes(&user.full_name);
            let mut p = match SamPacker::alloc(total, hdr) {
                Ok(p) => p,
                Err(st) => return st,
            };
            let info = UserNameInformation {
                user_name: p.push_unicode_string(&user.name),
                full_name: p.push_unicode_string(&user.full_name),
            };
            std::ptr::write_unaligned(p.base() as *mut UserNameInformation, info);
            std::ptr::write_unaligned(buffer, p.base() as LPVOID);
            STATUS_SUCCESS
        }
        USER_ACCOUNT_NAME_INFORMATION
        | USER_FULL_NAME_INFORMATION
        | USER_SCRIPT_INFORMATION
        | USER_PROFILE_INFORMATION
        | USER_ADMIN_COMMENT_INFORMATION
        | USER_WORKSTATIONS_INFORMATION => {
            let text = match user_information_class {
                USER_ACCOUNT_NAME_INFORMATION => &user.name,
                USER_FULL_NAME_INFORMATION => &user.full_name,
                USER_SCRIPT_INFORMATION => &user.script_path,
                USER_PROFILE_INFORMATION => &user.profile_path,
                USER_ADMIN_COMMENT_INFORMATION => &user.admin_comment,
                _ => "",
            };
            let hdr = std::mem::size_of::<SamUnicodeString>();
            let total = hdr + ustr_storage_bytes(text);
            let mut p = match SamPacker::alloc(total, hdr) {
                Ok(p) => p,
                Err(st) => return st,
            };
            let us = p.push_unicode_string(text);
            std::ptr::write_unaligned(p.base() as *mut SamUnicodeString, us);
            std::ptr::write_unaligned(buffer, p.base() as LPVOID);
            STATUS_SUCCESS
        }
        USER_PRIMARY_GROUP_INFORMATION => {
            let raw = crate::heap::alloc(4, true) as *mut ULONG;
            if raw.is_null() {
                return STATUS_NO_MEMORY;
            }
            std::ptr::write_unaligned(raw, user.primary_group_rid);
            std::ptr::write_unaligned(buffer, raw as LPVOID);
            STATUS_SUCCESS
        }
        USER_HOME_INFORMATION => {
            let hdr = std::mem::size_of::<UserHomeInformation>();
            let total = hdr + ustr_storage_bytes(&user.home_dir) + ustr_storage_bytes("C:");
            let mut p = match SamPacker::alloc(total, hdr) {
                Ok(p) => p,
                Err(st) => return st,
            };
            let info = UserHomeInformation {
                home_directory: p.push_unicode_string(&user.home_dir),
                home_directory_drive: p.push_unicode_string("C:"),
            };
            std::ptr::write_unaligned(p.base() as *mut UserHomeInformation, info);
            std::ptr::write_unaligned(buffer, p.base() as LPVOID);
            STATUS_SUCCESS
        }
        USER_CONTROL_INFORMATION => {
            let raw = crate::heap::alloc(4, true) as *mut ULONG;
            if raw.is_null() {
                return STATUS_NO_MEMORY;
            }
            std::ptr::write_unaligned(raw, user.account_control);
            std::ptr::write_unaligned(buffer, raw as LPVOID);
            STATUS_SUCCESS
        }
        USER_LOGON_INFORMATION => {
            let hdr = std::mem::size_of::<UserLogonInformation>();
            let total = hdr
                + ustr_storage_bytes(&user.name)
                + ustr_storage_bytes(&user.full_name)
                + ustr_storage_bytes(&user.home_dir)
                + ustr_storage_bytes("C:")
                + ustr_storage_bytes(&user.script_path)
                + ustr_storage_bytes(&user.profile_path);
            let mut p = match SamPacker::alloc(total, hdr) {
                Ok(p) => p,
                Err(st) => return st,
            };
            let info = UserLogonInformation {
                user_name: p.push_unicode_string(&user.name),
                full_name: p.push_unicode_string(&user.full_name),
                user_id: user.rid,
                primary_group_id: user.primary_group_rid,
                home_directory: p.push_unicode_string(&user.home_dir),
                home_directory_drive: p.push_unicode_string("C:"),
                script_path: p.push_unicode_string(&user.script_path),
                profile_path: p.push_unicode_string(&user.profile_path),
                workstations: SamUnicodeString::empty(),
                last_logon: 0,
                last_logoff: 0,
                password_last_set: 0,
                password_can_change: 0,
                password_must_change: i64::MAX,
                logon_hours: LogonHours {
                    units_per_week: 0,
                    _pad: [0; 3],
                    logon_hours: std::ptr::null_mut(),
                },
                bad_password_count: 0,
                logon_count: 1,
                user_account_control: user.account_control,
            };
            std::ptr::write_unaligned(p.base() as *mut UserLogonInformation, info);
            std::ptr::write_unaligned(buffer, p.base() as LPVOID);
            STATUS_SUCCESS
        }
        USER_ACCOUNT_INFORMATION => {
            let hdr = std::mem::size_of::<UserAccountInformation>();
            let total = hdr
                + ustr_storage_bytes(&user.name)
                + ustr_storage_bytes(&user.full_name)
                + ustr_storage_bytes(&user.home_dir)
                + ustr_storage_bytes("C:")
                + ustr_storage_bytes(&user.script_path)
                + ustr_storage_bytes(&user.profile_path)
                + ustr_storage_bytes(&user.admin_comment);
            let mut p = match SamPacker::alloc(total, hdr) {
                Ok(p) => p,
                Err(st) => return st,
            };
            let info = UserAccountInformation {
                user_name: p.push_unicode_string(&user.name),
                full_name: p.push_unicode_string(&user.full_name),
                user_id: user.rid,
                primary_group_id: user.primary_group_rid,
                home_directory: p.push_unicode_string(&user.home_dir),
                home_directory_drive: p.push_unicode_string("C:"),
                script_path: p.push_unicode_string(&user.script_path),
                profile_path: p.push_unicode_string(&user.profile_path),
                admin_comment: p.push_unicode_string(&user.admin_comment),
                workstations: SamUnicodeString::empty(),
                last_logon: 0,
                last_logoff: 0,
                logon_hours: LogonHours {
                    units_per_week: 0,
                    _pad: [0; 3],
                    logon_hours: std::ptr::null_mut(),
                },
                bad_password_count: 0,
                logon_count: 1,
                _pad_ts: 0,
                password_last_set: 0,
                account_expires: i64::MAX,
                user_account_control: user.account_control,
                _pad_end: 0,
            };
            std::ptr::write_unaligned(p.base() as *mut UserAccountInformation, info);
            std::ptr::write_unaligned(buffer, p.base() as LPVOID);
            STATUS_SUCCESS
        }
        USER_ALL_INFORMATION => {
            let hdr = std::mem::size_of::<UserAllInformation>();
            let total = hdr
                + ustr_storage_bytes(&user.name)
                + ustr_storage_bytes(&user.full_name)
                + ustr_storage_bytes(&user.home_dir)
                + ustr_storage_bytes("C:")
                + ustr_storage_bytes(&user.script_path)
                + ustr_storage_bytes(&user.profile_path)
                + ustr_storage_bytes(&user.admin_comment)
                + ustr_storage_bytes(&user.user_comment);
            let mut p = match SamPacker::alloc(total, hdr) {
                Ok(p) => p,
                Err(st) => return st,
            };
            let info = UserAllInformation {
                last_logon: 0,
                last_logoff: 0,
                password_last_set: 0,
                account_expires: i64::MAX,
                password_can_change: 0,
                password_must_change: i64::MAX,
                user_name: p.push_unicode_string(&user.name),
                full_name: p.push_unicode_string(&user.full_name),
                home_directory: p.push_unicode_string(&user.home_dir),
                home_directory_drive: p.push_unicode_string("C:"),
                script_path: p.push_unicode_string(&user.script_path),
                profile_path: p.push_unicode_string(&user.profile_path),
                admin_comment: p.push_unicode_string(&user.admin_comment),
                workstations: SamUnicodeString::empty(),
                user_comment: p.push_unicode_string(&user.user_comment),
                parameters: SamUnicodeString::empty(),
                lm_password: SamUnicodeString::empty(),
                nt_password: SamUnicodeString::empty(),
                private_data: SamUnicodeString::empty(),
                security_descriptor: SrSecurityDescriptor {
                    length: 0,
                    _pad: 0,
                    security_descriptor: std::ptr::null_mut(),
                },
                user_id: user.rid,
                primary_group_id: user.primary_group_rid,
                user_account_control: user.account_control,
                which_fields: 0x00FF_FFFF,
                logon_hours: LogonHours {
                    units_per_week: 0,
                    _pad: [0; 3],
                    logon_hours: std::ptr::null_mut(),
                },
                bad_password_count: 0,
                logon_count: 1,
                country_code: 0,
                code_page: 0,
                lm_password_present: 0,
                nt_password_present: 0,
                password_expired: 0,
                private_data_sensitive: 0,
                _pad_end: 0,
            };
            std::ptr::write_unaligned(p.base() as *mut UserAllInformation, info);
            std::ptr::write_unaligned(buffer, p.base() as LPVOID);
            STATUS_SUCCESS
        }
        USER_PREFERENCES_INFORMATION => STATUS_INVALID_INFO_CLASS,
        _ => STATUS_INVALID_INFO_CLASS,
    }
}

pub unsafe extern "win64" fn SamLookupNamesInDomain(
    domain_handle: HANDLE,
    count: ULONG,
    names: *const SamUnicodeString,
    relative_ids: *mut *mut ULONG,
    uses: *mut *mut ULONG,
) -> NTSTATUS {
    if relative_ids.is_null() || uses.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(relative_ids, std::ptr::null_mut());
    std::ptr::write_unaligned(uses, std::ptr::null_mut());
    if count == 0 {
        return STATUS_SUCCESS;
    }
    if names.is_null() {
        return STATUS_INVALID_PARAMETER;
    }

    let mut req_names = Vec::with_capacity(count as usize);
    for i in 0..(count as usize) {
        let s = read_unicode_string(names.add(i)).unwrap_or_default();
        req_names.push(s);
    }

    let resolved: Vec<(u32, u32)> = {
        let db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
        let domain_idx = match db.handles.get(&(domain_handle as usize)) {
            Some(SamObject::Domain { domain_idx }) => *domain_idx,
            _ => return STATUS_INVALID_HANDLE,
        };
        let dom = &db.domains[domain_idx];
        req_names
            .iter()
            .map(|n| {
                if let Some(u) = dom.users.iter().find(|u| u.name.eq_ignore_ascii_case(n)) {
                    (u.rid, SID_TYPE_USER)
                } else if let Some(g) = dom.groups.iter().find(|g| g.name.eq_ignore_ascii_case(n)) {
                    (g.rid, SID_TYPE_GROUP)
                } else if let Some(a) = dom.aliases.iter().find(|a| a.name.eq_ignore_ascii_case(n)) {
                    (a.rid, SID_TYPE_ALIAS)
                } else {
                    (0, SID_TYPE_UNKNOWN)
                }
            })
            .collect()
    };

    let matched = resolved.iter().filter(|&&(_, u)| u != SID_TYPE_UNKNOWN).count();
    if matched == 0 {
        return STATUS_NONE_MAPPED;
    }

    let n = count as usize;
    let rids_buf = crate::heap::alloc(n * 4, true) as *mut ULONG;
    let uses_buf = crate::heap::alloc(n * 4, true) as *mut ULONG;
    if rids_buf.is_null() || uses_buf.is_null() {
        if !rids_buf.is_null() {
            crate::heap::free(rids_buf as LPVOID);
        }
        if !uses_buf.is_null() {
            crate::heap::free(uses_buf as LPVOID);
        }
        return STATUS_NO_MEMORY;
    }
    for (i, &(rid, use_ty)) in resolved.iter().enumerate() {
        std::ptr::write_unaligned(rids_buf.add(i), rid);
        std::ptr::write_unaligned(uses_buf.add(i), use_ty);
    }
    std::ptr::write_unaligned(relative_ids, rids_buf);
    std::ptr::write_unaligned(uses, uses_buf);
    if matched < n {
        STATUS_SOME_NOT_MAPPED
    } else {
        STATUS_SUCCESS
    }
}

pub unsafe extern "win64" fn SamLookupIdsInDomain(
    domain_handle: HANDLE,
    count: ULONG,
    relative_ids: *const ULONG,
    names: *mut *mut SamUnicodeString,
    uses: *mut *mut ULONG,
) -> NTSTATUS {
    if names.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(names, std::ptr::null_mut());
    if !uses.is_null() {
        std::ptr::write_unaligned(uses, std::ptr::null_mut());
    }
    if count == 0 {
        return STATUS_SUCCESS;
    }
    if relative_ids.is_null() {
        return STATUS_INVALID_PARAMETER;
    }

    let mut req_rids = Vec::with_capacity(count as usize);
    for i in 0..(count as usize) {
        req_rids.push(std::ptr::read_unaligned(relative_ids.add(i)));
    }

    let resolved: Vec<(String, u32)> = {
        let db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
        let domain_idx = match db.handles.get(&(domain_handle as usize)) {
            Some(SamObject::Domain { domain_idx }) => *domain_idx,
            _ => return STATUS_INVALID_HANDLE,
        };
        let dom = &db.domains[domain_idx];
        req_rids
            .iter()
            .map(|&rid| {
                if let Some(u) = dom.users.iter().find(|u| u.rid == rid) {
                    (u.name.clone(), SID_TYPE_USER)
                } else if let Some(g) = dom.groups.iter().find(|g| g.rid == rid) {
                    (g.name.clone(), SID_TYPE_GROUP)
                } else if let Some(a) = dom.aliases.iter().find(|a| a.rid == rid) {
                    (a.name.clone(), SID_TYPE_ALIAS)
                } else {
                    (String::new(), SID_TYPE_UNKNOWN)
                }
            })
            .collect()
    };

    let matched = resolved.iter().filter(|(_, u)| *u != SID_TYPE_UNKNOWN).count();
    if matched == 0 {
        return STATUS_NONE_MAPPED;
    }

    let n = count as usize;
    let hdr = n * std::mem::size_of::<SamUnicodeString>();
    let str_bytes: usize = resolved.iter().map(|(s, _)| ustr_storage_bytes(s)).sum();
    let mut packer = match SamPacker::alloc(hdr + str_bytes, hdr) {
        Ok(p) => p,
        Err(st) => return st,
    };
    let uses_buf = if !uses.is_null() {
        let p = crate::heap::alloc(n * 4, true) as *mut ULONG;
        if p.is_null() {
            crate::heap::free(packer.base() as LPVOID);
            return STATUS_NO_MEMORY;
        }
        p
    } else {
        std::ptr::null_mut()
    };

    for (i, (name, use_ty)) in resolved.iter().enumerate() {
        let us = if *use_ty == SID_TYPE_UNKNOWN {
            SamUnicodeString::empty()
        } else {
            packer.push_unicode_string(name)
        };
        std::ptr::write_unaligned((packer.base() as *mut SamUnicodeString).add(i), us);
        if !uses_buf.is_null() {
            std::ptr::write_unaligned(uses_buf.add(i), *use_ty);
        }
    }
    std::ptr::write_unaligned(names, packer.base() as *mut SamUnicodeString);
    if !uses.is_null() {
        std::ptr::write_unaligned(uses, uses_buf);
    }
    if matched < n {
        STATUS_SOME_NOT_MAPPED
    } else {
        STATUS_SUCCESS
    }
}

pub unsafe extern "win64" fn SamEnumerateUsersInDomain(
    domain_handle: HANDLE,
    enumeration_context: *mut ULONG,
    user_account_control: ULONG,
    buffer: *mut LPVOID,
    _preferred_maximum_length: ULONG,
    count_returned: *mut ULONG,
) -> NTSTATUS {
    if enumeration_context.is_null() || buffer.is_null() || count_returned.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(buffer, std::ptr::null_mut());
    std::ptr::write_unaligned(count_returned, 0);

    let items: Vec<(u32, String)> = {
        let db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
        let domain_idx = match db.handles.get(&(domain_handle as usize)) {
            Some(SamObject::Domain { domain_idx }) => *domain_idx,
            _ => return STATUS_INVALID_HANDLE,
        };
        db.domains[domain_idx]
            .users
            .iter()
            .filter(|u| user_account_control == 0 || (u.account_control & user_account_control) != 0)
            .map(|u| (u.rid, u.name.clone()))
            .collect()
    };

    let start = std::ptr::read_unaligned(enumeration_context) as usize;
    if start >= items.len() {
        return STATUS_NO_MORE_ENTRIES;
    }
    let slice = &items[start..];
    let hdr = slice.len() * std::mem::size_of::<SamRidEnumeration>();
    let str_bytes: usize = slice.iter().map(|(_, n)| ustr_storage_bytes(n)).sum();
    let mut packer = match SamPacker::alloc(hdr + str_bytes, hdr) {
        Ok(p) => p,
        Err(st) => return st,
    };
    for (i, (rid, name)) in slice.iter().enumerate() {
        let entry = SamRidEnumeration {
            relative_id: *rid,
            _pad: 0,
            name: packer.push_unicode_string(name),
        };
        std::ptr::write_unaligned((packer.base() as *mut SamRidEnumeration).add(i), entry);
    }
    std::ptr::write_unaligned(enumeration_context, items.len() as ULONG);
    std::ptr::write_unaligned(buffer, packer.base() as LPVOID);
    std::ptr::write_unaligned(count_returned, slice.len() as ULONG);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SamEnumerateGroupsInDomain(
    domain_handle: HANDLE,
    enumeration_context: *mut ULONG,
    buffer: *mut LPVOID,
    _preferred_maximum_length: ULONG,
    count_returned: *mut ULONG,
) -> NTSTATUS {
    if enumeration_context.is_null() || buffer.is_null() || count_returned.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(buffer, std::ptr::null_mut());
    std::ptr::write_unaligned(count_returned, 0);

    let items: Vec<(u32, String)> = {
        let db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
        let domain_idx = match db.handles.get(&(domain_handle as usize)) {
            Some(SamObject::Domain { domain_idx }) => *domain_idx,
            _ => return STATUS_INVALID_HANDLE,
        };
        db.domains[domain_idx]
            .groups
            .iter()
            .map(|g| (g.rid, g.name.clone()))
            .collect()
    };

    let start = std::ptr::read_unaligned(enumeration_context) as usize;
    if start >= items.len() {
        return STATUS_NO_MORE_ENTRIES;
    }
    let slice = &items[start..];
    let hdr = slice.len() * std::mem::size_of::<SamRidEnumeration>();
    let str_bytes: usize = slice.iter().map(|(_, n)| ustr_storage_bytes(n)).sum();
    let mut packer = match SamPacker::alloc(hdr + str_bytes, hdr) {
        Ok(p) => p,
        Err(st) => return st,
    };
    for (i, (rid, name)) in slice.iter().enumerate() {
        let entry = SamRidEnumeration {
            relative_id: *rid,
            _pad: 0,
            name: packer.push_unicode_string(name),
        };
        std::ptr::write_unaligned((packer.base() as *mut SamRidEnumeration).add(i), entry);
    }
    std::ptr::write_unaligned(enumeration_context, items.len() as ULONG);
    std::ptr::write_unaligned(buffer, packer.base() as LPVOID);
    std::ptr::write_unaligned(count_returned, slice.len() as ULONG);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SamEnumerateAliasesInDomain(
    domain_handle: HANDLE,
    enumeration_context: *mut ULONG,
    buffer: *mut LPVOID,
    _preferred_maximum_length: ULONG,
    count_returned: *mut ULONG,
) -> NTSTATUS {
    if enumeration_context.is_null() || buffer.is_null() || count_returned.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(buffer, std::ptr::null_mut());
    std::ptr::write_unaligned(count_returned, 0);

    let items: Vec<(u32, String)> = {
        let db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
        let domain_idx = match db.handles.get(&(domain_handle as usize)) {
            Some(SamObject::Domain { domain_idx }) => *domain_idx,
            _ => return STATUS_INVALID_HANDLE,
        };
        db.domains[domain_idx]
            .aliases
            .iter()
            .map(|a| (a.rid, a.name.clone()))
            .collect()
    };

    let start = std::ptr::read_unaligned(enumeration_context) as usize;
    if start >= items.len() {
        return STATUS_NO_MORE_ENTRIES;
    }
    let slice = &items[start..];
    let hdr = slice.len() * std::mem::size_of::<SamRidEnumeration>();
    let str_bytes: usize = slice.iter().map(|(_, n)| ustr_storage_bytes(n)).sum();
    let mut packer = match SamPacker::alloc(hdr + str_bytes, hdr) {
        Ok(p) => p,
        Err(st) => return st,
    };
    for (i, (rid, name)) in slice.iter().enumerate() {
        let entry = SamRidEnumeration {
            relative_id: *rid,
            _pad: 0,
            name: packer.push_unicode_string(name),
        };
        std::ptr::write_unaligned((packer.base() as *mut SamRidEnumeration).add(i), entry);
    }
    std::ptr::write_unaligned(enumeration_context, items.len() as ULONG);
    std::ptr::write_unaligned(buffer, packer.base() as LPVOID);
    std::ptr::write_unaligned(count_returned, slice.len() as ULONG);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SamRidToSid(
    object_handle: HANDLE,
    rid: ULONG,
    sid: *mut *mut u8,
) -> NTSTATUS {
    if sid.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(sid, std::ptr::null_mut());
    let sid_bytes = {
        let db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
        let domain_idx = match db.handles.get(&(object_handle as usize)) {
            Some(
                SamObject::Domain { domain_idx }
                | SamObject::User { domain_idx, .. }
                | SamObject::Group { domain_idx, .. }
                | SamObject::Alias { domain_idx, .. },
            ) => *domain_idx,
            _ => return STATUS_INVALID_HANDLE,
        };
        db.domains[domain_idx].member_sid_bytes(rid)
    };
    match alloc_sid_heap(&sid_bytes) {
        Ok(ptr) => {
            std::ptr::write_unaligned(sid, ptr);
            STATUS_SUCCESS
        }
        Err(st) => st,
    }
}

pub unsafe extern "win64" fn SamQueryInformationDomain(
    domain_handle: HANDLE,
    info_class: ULONG,
    buffer: *mut LPVOID,
) -> NTSTATUS {
    if buffer.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(buffer, std::ptr::null_mut());
    let (name, ucnt, gcnt, acnt) = {
        let db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
        let domain_idx = match db.handles.get(&(domain_handle as usize)) {
            Some(SamObject::Domain { domain_idx }) => *domain_idx,
            _ => return STATUS_INVALID_HANDLE,
        };
        let d = &db.domains[domain_idx];
        (
            d.name.clone(),
            d.users.len() as ULONG,
            d.groups.len() as ULONG,
            d.aliases.len() as ULONG,
        )
    };
    match info_class {
        DOMAIN_NAME_INFORMATION => {
            let hdr = std::mem::size_of::<SamUnicodeString>();
            let mut p = match SamPacker::alloc(hdr + ustr_storage_bytes(&name), hdr) {
                Ok(p) => p,
                Err(st) => return st,
            };
            let us = p.push_unicode_string(&name);
            std::ptr::write_unaligned(p.base() as *mut SamUnicodeString, us);
            std::ptr::write_unaligned(buffer, p.base() as LPVOID);
            STATUS_SUCCESS
        }
        DOMAIN_GENERAL_INFORMATION => {
            let hdr = std::mem::size_of::<DomainGeneralInformation>();
            let total = hdr + ustr_storage_bytes(&name);
            let mut p = match SamPacker::alloc(total, hdr) {
                Ok(p) => p,
                Err(st) => return st,
            };
            let info = DomainGeneralInformation {
                force_logoff: i64::MIN,
                oem_information: SamUnicodeString::empty(),
                domain_name: p.push_unicode_string(&name),
                replica_source_node_name: SamUnicodeString::empty(),
                domain_modified_count: 1,
                domain_server_state: 1,
                domain_server_role: 3, // DomainServerRolePrimary
                uas_compatibility_required: 0,
                _pad0: [0; 3],
                user_count: ucnt,
                group_count: gcnt,
                alias_count: acnt,
            };
            std::ptr::write_unaligned(p.base() as *mut DomainGeneralInformation, info);
            std::ptr::write_unaligned(buffer, p.base() as LPVOID);
            STATUS_SUCCESS
        }
        _ => STATUS_INVALID_INFO_CLASS,
    }
}

pub unsafe extern "win64" fn SamGetGroupsForUser(
    user_handle: HANDLE,
    groups: *mut *mut GroupMembership,
    membership_count: *mut ULONG,
) -> NTSTATUS {
    if groups.is_null() || membership_count.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(groups, std::ptr::null_mut());
    std::ptr::write_unaligned(membership_count, 0);

    let rids: Vec<u32> = {
        let db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
        let (domain_idx, rid) = match db.handles.get(&(user_handle as usize)) {
            Some(SamObject::User { domain_idx, rid }) => (*domain_idx, *rid),
            _ => return STATUS_INVALID_HANDLE,
        };
        let dom = &db.domains[domain_idx];
        let mut out: Vec<u32> = dom
            .groups
            .iter()
            .filter(|g| g.members.contains(&rid))
            .map(|g| g.rid)
            .collect();
        if out.is_empty() {
            out.push(DOMAIN_GROUP_RID_USERS);
        }
        out
    };
    let raw = crate::heap::alloc(rids.len() * std::mem::size_of::<GroupMembership>(), true)
        as *mut GroupMembership;
    if raw.is_null() {
        return STATUS_NO_MEMORY;
    }
    for (i, &grid) in rids.iter().enumerate() {
        std::ptr::write_unaligned(
            raw.add(i),
            GroupMembership {
                relative_id: grid,
                attributes: 0x0000_0007, // SE_GROUP_MANDATORY | ENABLED_BY_DEFAULT | ENABLED
            },
        );
    }
    std::ptr::write_unaligned(groups, raw);
    std::ptr::write_unaligned(membership_count, rids.len() as ULONG);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SamGetAliasMembership(
    domain_handle: HANDLE,
    passed_count: ULONG,
    sids: *const *const u8,
    membership_count: *mut ULONG,
    aliases: *mut *mut ULONG,
) -> NTSTATUS {
    if membership_count.is_null() || aliases.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(membership_count, 0);
    std::ptr::write_unaligned(aliases, std::ptr::null_mut());
    let mut query_sids = Vec::new();
    if passed_count > 0 {
        if sids.is_null() {
            return STATUS_INVALID_PARAMETER;
        }
        for i in 0..(passed_count as usize) {
            if let Some(sb) = read_sid_bytes(std::ptr::read_unaligned(sids.add(i))) {
                query_sids.push(sb);
            }
        }
    }
    let found: Vec<u32> = {
        let db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
        let domain_idx = match db.handles.get(&(domain_handle as usize)) {
            Some(SamObject::Domain { domain_idx }) => *domain_idx,
            _ => return STATUS_INVALID_HANDLE,
        };
        db.domains[domain_idx]
            .aliases
            .iter()
            .filter(|a| a.members.iter().any(|m| query_sids.contains(m)))
            .map(|a| a.rid)
            .collect()
    };
    if found.is_empty() {
        return STATUS_SUCCESS;
    }
    let raw = crate::heap::alloc(found.len() * 4, true) as *mut ULONG;
    if raw.is_null() {
        return STATUS_NO_MEMORY;
    }
    for (i, &arid) in found.iter().enumerate() {
        std::ptr::write_unaligned(raw.add(i), arid);
    }
    std::ptr::write_unaligned(aliases, raw);
    std::ptr::write_unaligned(membership_count, found.len() as ULONG);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SamCreateUserInDomain(
    domain_handle: HANDLE,
    account_name: *const SamUnicodeString,
    _desired_access: DWORD,
    user_handle: *mut HANDLE,
    relative_id: *mut ULONG,
) -> NTSTATUS {
    if user_handle.is_null() || relative_id.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(user_handle, std::ptr::null_mut());
    std::ptr::write_unaligned(relative_id, 0);
    let Some(name) = read_unicode_string(account_name) else {
        return STATUS_INVALID_PARAMETER;
    };
    if name.is_empty() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
    let domain_idx = match db.handles.get(&(domain_handle as usize)) {
        Some(SamObject::Domain { domain_idx }) => *domain_idx,
        _ => return STATUS_INVALID_HANDLE,
    };
    let dom = &mut db.domains[domain_idx];
    if dom.users.iter().any(|u| u.name.eq_ignore_ascii_case(&name)) {
        return STATUS_USER_EXISTS;
    }
    let rid = dom.next_rid;
    dom.next_rid += 1;
    let profile = format!("C:\\Users\\{name}");
    dom.users.push(SamUser {
        rid,
        name,
        full_name: String::new(),
        home_dir: profile.clone(),
        profile_path: profile,
        script_path: String::new(),
        admin_comment: String::new(),
        user_comment: String::new(),
        primary_group_rid: DOMAIN_GROUP_RID_USERS,
        account_control: USER_NORMAL_ACCOUNT | USER_DONT_EXPIRE_PASSWORD,
    });
    let h = alloc_handle(&mut db, SamObject::User { domain_idx, rid });
    std::ptr::write_unaligned(user_handle, h);
    std::ptr::write_unaligned(relative_id, rid);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SamCreateUser2InDomain(
    domain_handle: HANDLE,
    account_name: *const SamUnicodeString,
    _account_type: ULONG,
    desired_access: DWORD,
    user_handle: *mut HANDLE,
    granted_access: *mut ULONG,
    relative_id: *mut ULONG,
) -> NTSTATUS {
    if !granted_access.is_null() {
        std::ptr::write_unaligned(granted_access, desired_access);
    }
    SamCreateUserInDomain(domain_handle, account_name, desired_access, user_handle, relative_id)
}

pub unsafe extern "win64" fn SamDeleteUser(user_handle: HANDLE) -> NTSTATUS {
    let mut db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
    let (domain_idx, rid) = match db.handles.get(&(user_handle as usize)) {
        Some(SamObject::User { domain_idx, rid }) => (*domain_idx, *rid),
        _ => return STATUS_INVALID_HANDLE,
    };
    db.handles.remove(&(user_handle as usize));
    let dom = &mut db.domains[domain_idx];
    if let Some(pos) = dom.users.iter().position(|u| u.rid == rid) {
        dom.users.remove(pos);
        STATUS_SUCCESS
    } else {
        STATUS_NO_SUCH_USER
    }
}

pub unsafe extern "win64" fn SamCreateGroupInDomain(
    domain_handle: HANDLE,
    group_name: *const SamUnicodeString,
    desired_access: DWORD,
    group_handle: *mut HANDLE,
    relative_id: *mut ULONG,
) -> NTSTATUS {
    if group_handle.is_null() || relative_id.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(group_handle, std::ptr::null_mut());
    std::ptr::write_unaligned(relative_id, 0);
    let Some(name) = read_unicode_string(group_name) else {
        return STATUS_INVALID_PARAMETER;
    };
    if name.is_empty() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
    let domain_idx = match db.handles.get(&(domain_handle as usize)) {
        Some(SamObject::Domain { domain_idx }) => *domain_idx,
        _ => return STATUS_INVALID_HANDLE,
    };
    let dom = &mut db.domains[domain_idx];
    if dom.groups.iter().any(|g| g.name.eq_ignore_ascii_case(&name)) {
        return STATUS_GROUP_EXISTS;
    }
    let rid = dom.next_rid;
    dom.next_rid += 1;
    dom.groups.push(SamGroup {
        rid,
        name,
        comment: String::new(),
        members: Vec::new(),
    });
    let h = alloc_handle(&mut db, SamObject::Group { domain_idx, rid, access: desired_access });
    std::ptr::write_unaligned(group_handle, h);
    std::ptr::write_unaligned(relative_id, rid);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SamDeleteGroup(group_handle: HANDLE) -> NTSTATUS {
    let mut db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
    let (domain_idx, rid) = match db.handles.get(&(group_handle as usize)) {
        Some(SamObject::Group { domain_idx, rid, .. }) => (*domain_idx, *rid),
        _ => return STATUS_INVALID_HANDLE,
    };
    db.handles.remove(&(group_handle as usize));
    let dom = &mut db.domains[domain_idx];
    if let Some(pos) = dom.groups.iter().position(|g| g.rid == rid) {
        dom.groups.remove(pos);
        STATUS_SUCCESS
    } else {
        STATUS_NO_SUCH_GROUP
    }
}

pub unsafe extern "win64" fn SamCreateAliasInDomain(
    domain_handle: HANDLE,
    account_name: *const SamUnicodeString,
    _desired_access: DWORD,
    alias_handle: *mut HANDLE,
    relative_id: *mut ULONG,
) -> NTSTATUS {
    if alias_handle.is_null() || relative_id.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(alias_handle, std::ptr::null_mut());
    std::ptr::write_unaligned(relative_id, 0);
    let Some(name) = read_unicode_string(account_name) else {
        return STATUS_INVALID_PARAMETER;
    };
    if name.is_empty() {
        return STATUS_INVALID_PARAMETER;
    }
    let mut db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
    let domain_idx = match db.handles.get(&(domain_handle as usize)) {
        Some(SamObject::Domain { domain_idx }) => *domain_idx,
        _ => return STATUS_INVALID_HANDLE,
    };
    let dom = &mut db.domains[domain_idx];
    if dom.aliases.iter().any(|a| a.name.eq_ignore_ascii_case(&name)) {
        return STATUS_ALIAS_EXISTS;
    }
    let rid = dom.next_rid;
    dom.next_rid += 1;
    dom.aliases.push(SamAlias {
        rid,
        name,
        comment: String::new(),
        members: Vec::new(),
    });
    let h = alloc_handle(&mut db, SamObject::Alias { domain_idx, rid });
    std::ptr::write_unaligned(alias_handle, h);
    std::ptr::write_unaligned(relative_id, rid);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SamDeleteAlias(alias_handle: HANDLE) -> NTSTATUS {
    let mut db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
    let (domain_idx, rid) = match db.handles.get(&(alias_handle as usize)) {
        Some(SamObject::Alias { domain_idx, rid }) => (*domain_idx, *rid),
        _ => return STATUS_INVALID_HANDLE,
    };
    db.handles.remove(&(alias_handle as usize));
    let dom = &mut db.domains[domain_idx];
    if let Some(pos) = dom.aliases.iter().position(|a| a.rid == rid) {
        dom.aliases.remove(pos);
        STATUS_SUCCESS
    } else {
        STATUS_NO_SUCH_ALIAS
    }
}

pub unsafe extern "win64" fn SamGetCompatibilityMode(
    _object_handle: HANDLE,
    mode: *mut ULONG,
) -> NTSTATUS {
    if mode.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(mode, 0);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SamQueryInformationGroup(
    group_handle: HANDLE,
    info_class: ULONG,
    buffer: *mut LPVOID,
) -> NTSTATUS {
    if buffer.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(buffer, std::ptr::null_mut());
    let (name, comment) = {
        let db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
        let (domain_idx, rid) = match db.handles.get(&(group_handle as usize)) {
            Some(SamObject::Group { domain_idx, rid, .. }) => (*domain_idx, *rid),
            _ => return STATUS_INVALID_HANDLE,
        };
        let Some(g) = db.domains[domain_idx].groups.iter().find(|g| g.rid == rid) else {
            return STATUS_NO_SUCH_GROUP;
        };
        (g.name.clone(), g.comment.clone())
    };
    let text = match info_class {
        2 => &name,    // GroupNameInformation
        4 => &comment, // GroupAdminCommentInformation
        _ => return STATUS_INVALID_INFO_CLASS,
    };
    let hdr = std::mem::size_of::<SamUnicodeString>();
    let mut p = match SamPacker::alloc(hdr + ustr_storage_bytes(text), hdr) {
        Ok(p) => p,
        Err(st) => return st,
    };
    let us = p.push_unicode_string(text);
    std::ptr::write_unaligned(p.base() as *mut SamUnicodeString, us);
    std::ptr::write_unaligned(buffer, p.base() as LPVOID);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SamQueryInformationAlias(
    alias_handle: HANDLE,
    info_class: ULONG,
    buffer: *mut LPVOID,
) -> NTSTATUS {
    if buffer.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(buffer, std::ptr::null_mut());
    let (name, comment) = {
        let db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
        let (domain_idx, rid) = match db.handles.get(&(alias_handle as usize)) {
            Some(SamObject::Alias { domain_idx, rid }) => (*domain_idx, *rid),
            _ => return STATUS_INVALID_HANDLE,
        };
        let Some(a) = db.domains[domain_idx].aliases.iter().find(|a| a.rid == rid) else {
            return STATUS_NO_SUCH_ALIAS;
        };
        (a.name.clone(), a.comment.clone())
    };
    let text = match info_class {
        2 => &name,    // AliasNameInformation
        3 => &comment, // AliasAdminCommentInformation
        _ => return STATUS_INVALID_INFO_CLASS,
    };
    let hdr = std::mem::size_of::<SamUnicodeString>();
    let mut p = match SamPacker::alloc(hdr + ustr_storage_bytes(text), hdr) {
        Ok(p) => p,
        Err(st) => return st,
    };
    let us = p.push_unicode_string(text);
    std::ptr::write_unaligned(p.base() as *mut SamUnicodeString, us);
    std::ptr::write_unaligned(buffer, p.base() as LPVOID);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SamGetMembersInGroup(
    group_handle: HANDLE,
    member_ids: *mut *mut ULONG,
    attributes: *mut *mut ULONG,
    member_count: *mut ULONG,
) -> NTSTATUS {
    if member_ids.is_null() || attributes.is_null() || member_count.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(member_ids, std::ptr::null_mut());
    std::ptr::write_unaligned(attributes, std::ptr::null_mut());
    std::ptr::write_unaligned(member_count, 0);
    let members = {
        let db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
        let (domain_idx, rid) = match db.handles.get(&(group_handle as usize)) {
            Some(SamObject::Group { domain_idx, rid, .. }) => (*domain_idx, *rid),
            _ => return STATUS_INVALID_HANDLE,
        };
        let Some(g) = db.domains[domain_idx].groups.iter().find(|g| g.rid == rid) else {
            return STATUS_NO_SUCH_GROUP;
        };
        g.members.clone()
    };
    if members.is_empty() {
        return STATUS_SUCCESS;
    }
    let ids = crate::heap::alloc(members.len() * 4, true) as *mut ULONG;
    let attrs = crate::heap::alloc(members.len() * 4, true) as *mut ULONG;
    if ids.is_null() || attrs.is_null() {
        if !ids.is_null() {
            crate::heap::free(ids as LPVOID);
        }
        if !attrs.is_null() {
            crate::heap::free(attrs as LPVOID);
        }
        return STATUS_NO_MEMORY;
    }
    for (i, &m) in members.iter().enumerate() {
        std::ptr::write_unaligned(ids.add(i), m);
        std::ptr::write_unaligned(attrs.add(i), 0x0000_0007);
    }
    std::ptr::write_unaligned(member_ids, ids);
    std::ptr::write_unaligned(attributes, attrs);
    std::ptr::write_unaligned(member_count, members.len() as ULONG);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SamGetMembersInAlias(
    alias_handle: HANDLE,
    member_ids: *mut *mut *mut u8,
    member_count: *mut ULONG,
) -> NTSTATUS {
    if member_ids.is_null() || member_count.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(member_ids, std::ptr::null_mut());
    std::ptr::write_unaligned(member_count, 0);
    let members = {
        let db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
        let (domain_idx, rid) = match db.handles.get(&(alias_handle as usize)) {
            Some(SamObject::Alias { domain_idx, rid }) => (*domain_idx, *rid),
            _ => return STATUS_INVALID_HANDLE,
        };
        let Some(a) = db.domains[domain_idx].aliases.iter().find(|a| a.rid == rid) else {
            return STATUS_NO_SUCH_ALIAS;
        };
        a.members.clone()
    };
    if members.is_empty() {
        return STATUS_SUCCESS;
    }
    let ptr_bytes = members.len() * std::mem::size_of::<*mut u8>();
    let sid_bytes: usize = members.iter().map(|s| s.len()).sum();
    let base = crate::heap::alloc(ptr_bytes + sid_bytes, true) as *mut u8;
    if base.is_null() {
        return STATUS_NO_MEMORY;
    }
    let mut off = ptr_bytes;
    for (i, sid) in members.iter().enumerate() {
        let dst = base.add(off);
        std::ptr::copy_nonoverlapping(sid.as_ptr(), dst, sid.len());
        std::ptr::write_unaligned((base as *mut *mut u8).add(i), dst);
        off += sid.len();
    }
    std::ptr::write_unaligned(member_ids, base as *mut *mut u8);
    std::ptr::write_unaligned(member_count, members.len() as ULONG);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SamAddMemberToGroup(
    group_handle: HANDLE,
    member_id: ULONG,
    _attributes: ULONG,
) -> NTSTATUS {
    let mut db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
    let (domain_idx, rid) = match db.handles.get(&(group_handle as usize)) {
        Some(SamObject::Group { domain_idx, rid, .. }) => (*domain_idx, *rid),
        _ => return STATUS_INVALID_HANDLE,
    };
    let Some(g) = db.domains[domain_idx].groups.iter_mut().find(|g| g.rid == rid) else {
        return STATUS_NO_SUCH_GROUP;
    };
    if !g.members.contains(&member_id) {
        g.members.push(member_id);
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SamRemoveMemberFromGroup(
    group_handle: HANDLE,
    member_id: ULONG,
) -> NTSTATUS {
    let mut db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
    let (domain_idx, rid) = match db.handles.get(&(group_handle as usize)) {
        Some(SamObject::Group { domain_idx, rid, .. }) => (*domain_idx, *rid),
        _ => return STATUS_INVALID_HANDLE,
    };
    let Some(g) = db.domains[domain_idx].groups.iter_mut().find(|g| g.rid == rid) else {
        return STATUS_NO_SUCH_GROUP;
    };
    g.members.retain(|&m| m != member_id);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SamAddMemberToAlias(
    alias_handle: HANDLE,
    member_id: *const u8,
) -> NTSTATUS {
    let Some(sid) = read_sid_bytes(member_id) else {
        return STATUS_INVALID_PARAMETER;
    };
    let mut db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
    let (domain_idx, rid) = match db.handles.get(&(alias_handle as usize)) {
        Some(SamObject::Alias { domain_idx, rid }) => (*domain_idx, *rid),
        _ => return STATUS_INVALID_HANDLE,
    };
    let Some(a) = db.domains[domain_idx].aliases.iter_mut().find(|a| a.rid == rid) else {
        return STATUS_NO_SUCH_ALIAS;
    };
    if !a.members.contains(&sid) {
        a.members.push(sid);
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SamAddMultipleMembersToAlias(
    alias_handle: HANDLE,
    member_ids: *const *const u8,
    member_count: ULONG,
) -> NTSTATUS {
    if member_count > 0 && member_ids.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    for i in 0..(member_count as usize) {
        let st = SamAddMemberToAlias(alias_handle, std::ptr::read_unaligned(member_ids.add(i)));
        if st != STATUS_SUCCESS {
            return st;
        }
    }
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SamRemoveMemberFromAlias(
    alias_handle: HANDLE,
    member_id: *const u8,
) -> NTSTATUS {
    let Some(sid) = read_sid_bytes(member_id) else {
        return STATUS_INVALID_PARAMETER;
    };
    let mut db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
    let (domain_idx, rid) = match db.handles.get(&(alias_handle as usize)) {
        Some(SamObject::Alias { domain_idx, rid }) => (*domain_idx, *rid),
        _ => return STATUS_INVALID_HANDLE,
    };
    let Some(a) = db.domains[domain_idx].aliases.iter_mut().find(|a| a.rid == rid) else {
        return STATUS_NO_SUCH_ALIAS;
    };
    a.members.retain(|m| m != &sid);
    STATUS_SUCCESS
}

pub unsafe extern "win64" fn SamRemoveMultipleMembersFromAlias(
    alias_handle: HANDLE,
    member_ids: *const *const u8,
    member_count: ULONG,
) -> NTSTATUS {
    if member_count > 0 && member_ids.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    for i in 0..(member_count as usize) {
        let st =
            SamRemoveMemberFromAlias(alias_handle, std::ptr::read_unaligned(member_ids.add(i)));
        if st != STATUS_SUCCESS {
            return st;
        }
    }
    STATUS_SUCCESS
}

// ---------------------------------------------------------------------------
// Remaining samlib.spec exports (honest NTSTATUS codes)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn SamChangePasswordUser(_u: HANDLE, _o: *const c_void, _n: *const c_void) -> NTSTATUS { STATUS_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn SamChangePasswordUser2(_s: *const SamUnicodeString, _u: *const SamUnicodeString, _o: *const SamUnicodeString, _n: *const SamUnicodeString) -> NTSTATUS { STATUS_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn SamChangePasswordUser3(_s: *const SamUnicodeString, _u: *const SamUnicodeString, _o: *const SamUnicodeString, _n: *const SamUnicodeString, _d: *mut LPVOID, _r: *mut LPVOID) -> NTSTATUS { STATUS_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn SamGetDisplayEnumerationIndex(_d: HANDLE, _c: ULONG, _p: *const SamUnicodeString, idx: *mut ULONG) -> NTSTATUS {
    if !idx.is_null() { std::ptr::write_unaligned(idx, 0); }
    STATUS_NOT_IMPLEMENTED
}
pub unsafe extern "win64" fn SamQueryDisplayInformation(_d: HANDLE, _c: ULONG, _i: ULONG, _req: ULONG, _max: ULONG, tot_avail: *mut ULONG, tot_ret: *mut ULONG, ret_cnt: *mut ULONG, buf: *mut LPVOID) -> NTSTATUS {
    if !tot_avail.is_null() { std::ptr::write_unaligned(tot_avail, 0); }
    if !tot_ret.is_null() { std::ptr::write_unaligned(tot_ret, 0); }
    if !ret_cnt.is_null() { std::ptr::write_unaligned(ret_cnt, 0); }
    if !buf.is_null() { std::ptr::write_unaligned(buf, std::ptr::null_mut()); }
    STATUS_NOT_IMPLEMENTED
}
pub unsafe extern "win64" fn SamQuerySecurityObject(_h: HANDLE, _si: ULONG, sd: *mut LPVOID) -> NTSTATUS {
    if !sd.is_null() { std::ptr::write_unaligned(sd, std::ptr::null_mut()); }
    STATUS_NOT_IMPLEMENTED
}
pub unsafe extern "win64" fn SamRemoveMemberFromForeignDomain(_d: HANDLE, _m: *const u8) -> NTSTATUS { STATUS_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn SamSetInformationAlias(_h: HANDLE, _c: ULONG, _b: LPVOID) -> NTSTATUS { STATUS_ACCESS_DENIED }
pub unsafe extern "win64" fn SamSetInformationDomain(_h: HANDLE, _c: ULONG, _b: LPVOID) -> NTSTATUS { STATUS_ACCESS_DENIED }
// [MS-SAMR] 2.2.1.5 and SamrSetInformationGroup. Only guest-created
// groups are mutable. Never apply these writes to built-in accounts.
pub unsafe extern "win64" fn SamSetInformationGroup(
    group_handle: HANDLE,
    info_class: ULONG,
    buffer: LPVOID,
) -> NTSTATUS {
    use crate::kernel32::memory::inaccessible;
    const GROUP_WRITE_ACCOUNT: DWORD = 0x0000_0002;
    const GENERIC_WRITE: DWORD = 0x4000_0000;
    const GENERIC_ALL: DWORD = 0x1000_0000;
    let mut db = sam_db().lock().unwrap_or_else(|e| e.into_inner());
    let (domain_idx, rid, access) = match db.handles.get(&(group_handle as usize)) {
        Some(SamObject::Group { domain_idx, rid, access }) => (*domain_idx, *rid, *access),
        _ => return STATUS_INVALID_HANDLE,
    };
    if rid < 1000 || access & (GROUP_WRITE_ACCOUNT | GENERIC_WRITE | GENERIC_ALL) == 0 {
        return STATUS_ACCESS_DENIED;
    }
    let dom = &mut db.domains[domain_idx];
    let Some(pos) = dom.groups.iter().position(|g| g.rid == rid) else {
        return STATUS_NO_SUCH_GROUP;
    };
    if !matches!(info_class, 2 | 4) {
        return STATUS_INVALID_INFO_CLASS;
    }
    if buffer.is_null()
        || inaccessible(buffer as usize, std::mem::size_of::<SamUnicodeString>(), false).is_some()
    {
        return STATUS_INVALID_PARAMETER;
    }
    let data = buffer.cast::<SamUnicodeString>().read_unaligned();
    if data.len % 2 != 0 || data.len > data.max
        || (data.len != 0 && (data.buf.is_null()
            || inaccessible(data.buf as usize, usize::from(data.len), false).is_some()))
    {
        return STATUS_INVALID_PARAMETER;
    }
    let text = if data.len == 0 {
        String::new()
    } else {
        let units = crate::strings::read_wide_slice(data.buf, usize::from(data.len) / 2);
        let Ok(text) = String::from_utf16(&units) else {
            return STATUS_INVALID_PARAMETER;
        };
        text
    };
    if text.contains('\0') {
        return STATUS_INVALID_PARAMETER;
    }
    if info_class == 4 {
        dom.groups[pos].comment = text;
        return STATUS_SUCCESS;
    }
    if text.is_empty() || data.len > 512 || text.ends_with('.')
        || text.chars().any(|c| c.is_control() || r#""/\[]:;|=,+*?<>"#.contains(c))
    {
        return STATUS_INVALID_PARAMETER;
    }
    if dom.groups.iter().any(|g| g.rid != rid && g.name.eq_ignore_ascii_case(&text)) {
        return STATUS_GROUP_EXISTS;
    }
    if dom.users.iter().any(|u| u.name.eq_ignore_ascii_case(&text)) {
        return STATUS_USER_EXISTS;
    }
    if dom.aliases.iter().any(|a| a.name.eq_ignore_ascii_case(&text)) {
        return STATUS_ALIAS_EXISTS;
    }
    dom.groups[pos].name = text;
    STATUS_SUCCESS
}
pub unsafe extern "win64" fn SamSetInformationUser(_h: HANDLE, _c: ULONG, _b: LPVOID) -> NTSTATUS { STATUS_ACCESS_DENIED }
pub unsafe extern "win64" fn SamSetMemberAttributesOfGroup(_h: HANDLE, _m: ULONG, _a: ULONG) -> NTSTATUS { STATUS_ACCESS_DENIED }
pub unsafe extern "win64" fn SamSetSecurityObject(_h: HANDLE, _si: ULONG, _sd: LPVOID) -> NTSTATUS { STATUS_ACCESS_DENIED }
pub unsafe extern "win64" fn SamShutdownSamServer(_h: HANDLE) -> NTSTATUS { STATUS_ACCESS_DENIED }
pub unsafe extern "win64" fn SamTestPrivateFunctionsDomain(_h: HANDLE) -> NTSTATUS { STATUS_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn SamTestPrivateFunctionsUser(_h: HANDLE) -> NTSTATUS { STATUS_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn SamiChangeKeys() -> NTSTATUS { STATUS_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn SamiChangePasswordUser(_h: HANDLE, _a: u8, _b: *const c_void, _c: *const c_void, _d: u8, _e: *const c_void, _f: *const c_void) -> NTSTATUS { STATUS_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn SamiChangePasswordUser2(_s: *const SamUnicodeString, _u: *const SamUnicodeString, _a: *const c_void, _b: *const c_void, _c: u8, _d: *const c_void, _e: *const c_void) -> NTSTATUS { STATUS_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn SamiChangePasswordUser3(_s: *const SamUnicodeString, _u: *const SamUnicodeString, _a: *const c_void, _b: *const c_void, _c: u8, _d: *const c_void, _e: *const c_void, _f: *mut LPVOID, _g: *mut LPVOID) -> NTSTATUS { STATUS_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn SamiEncryptPasswords(_a: *mut c_void, _b: *const c_void) -> NTSTATUS { STATUS_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn SamiGetBootKeyInformation(_h: HANDLE, _o: *mut ULONG) -> NTSTATUS { STATUS_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn SamiLmChangePasswordUser(_h: HANDLE, _a: *const c_void, _b: *const c_void) -> NTSTATUS { STATUS_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn SamiOemChangePasswordUser2(_s: *const c_void, _u: *const c_void, _a: *const c_void, _b: *const c_void) -> NTSTATUS { STATUS_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn SamiSetBootKeyInformation(_h: HANDLE, _a: ULONG, _b: *const c_void, _c: *const c_void) -> NTSTATUS { STATUS_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn SamiSetDSRMPassword(_s: *const SamUnicodeString, _u: ULONG, _p: *const c_void) -> NTSTATUS { STATUS_NOT_IMPLEMENTED }
pub unsafe extern "win64" fn SamiSetDSRMPasswordOWF(_s: *const SamUnicodeString, _u: ULONG, _p: *const c_void) -> NTSTATUS { STATUS_NOT_IMPLEMENTED }

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;

    fn make_ustr(w: &[u16]) -> SamUnicodeString {
        let len = (w.len().saturating_sub(1) * 2) as u16;
        SamUnicodeString {
            len,
            max: (w.len() * 2) as u16,
            buf: w.as_ptr() as *mut u16,
        }
    }

    #[test]
    fn sam_connect_enum_lookup_and_query_user() {
        unsafe {
            let mut hsrv: HANDLE = std::ptr::null_mut();
            assert_eq!(
                SamConnect(std::ptr::null(), &mut hsrv, 0x000F_003F, std::ptr::null()),
                STATUS_SUCCESS
            );
            assert!(!hsrv.is_null());

            // Enumerate domains (computer domain + Builtin).
            let mut ctx = 0u32;
            let mut buf: LPVOID = std::ptr::null_mut();
            let mut count = 0u32;
            assert_eq!(
                SamEnumerateDomainsInSamServer(hsrv, &mut ctx, &mut buf, u32::MAX, &mut count),
                STATUS_SUCCESS
            );
            assert_eq!(count, 2);
            let doms = buf as *const SamRidEnumeration;
            let dom0 = std::ptr::read_unaligned(doms.add(0));
            let dom1 = std::ptr::read_unaligned(doms.add(1));
            let dom0_name = read_unicode_string(&dom0.name).unwrap();
            let dom1_name = read_unicode_string(&dom1.name).unwrap();
            assert!(!dom0_name.is_empty());
            assert_eq!(dom1_name, "Builtin");
            assert_eq!(SamFreeMemory(buf), STATUS_SUCCESS);

            // Second call returns STATUS_NO_MORE_ENTRIES.
            assert_eq!(
                SamEnumerateDomainsInSamServer(hsrv, &mut ctx, &mut buf, u32::MAX, &mut count),
                STATUS_NO_MORE_ENTRIES
            );

            // Lookup domain SID and open domain.
            let dom0_w = to_wide_z(&dom0_name);
            let dom0_us = make_ustr(&dom0_w);
            let mut dom_sid: *mut u8 = std::ptr::null_mut();
            assert_eq!(
                SamLookupDomainInSamServer(hsrv, &dom0_us, &mut dom_sid),
                STATUS_SUCCESS
            );
            assert!(!dom_sid.is_null());

            let mut hdom: HANDLE = std::ptr::null_mut();
            assert_eq!(SamOpenDomain(hsrv, 0x000F_07FF, dom_sid, &mut hdom), STATUS_SUCCESS);
            assert_eq!(SamFreeMemory(dom_sid as LPVOID), STATUS_SUCCESS);

            // Lookup Administrator and unknown account names.
            let admin_w = to_wide_z("Administrator");
            let missing_w = to_wide_z("NoSuchAccount_XYZ");
            let query_names = [make_ustr(&admin_w), make_ustr(&missing_w)];
            let mut rids: *mut ULONG = std::ptr::null_mut();
            let mut uses: *mut ULONG = std::ptr::null_mut();
            assert_eq!(
                SamLookupNamesInDomain(hdom, 2, query_names.as_ptr(), &mut rids, &mut uses),
                STATUS_SOME_NOT_MAPPED
            );
            assert_eq!(std::ptr::read_unaligned(rids.add(0)), DOMAIN_USER_RID_ADMIN);
            assert_eq!(std::ptr::read_unaligned(uses.add(0)), SID_TYPE_USER);
            assert_eq!(std::ptr::read_unaligned(uses.add(1)), SID_TYPE_UNKNOWN);
            SamFreeMemory(rids as LPVOID);
            SamFreeMemory(uses as LPVOID);

            // Reverse lookup by RID.
            let q_rids = [DOMAIN_USER_RID_ADMIN, DOMAIN_USER_RID_GUEST];
            let mut out_names: *mut SamUnicodeString = std::ptr::null_mut();
            let mut out_uses: *mut ULONG = std::ptr::null_mut();
            assert_eq!(
                SamLookupIdsInDomain(hdom, 2, q_rids.as_ptr(), &mut out_names, &mut out_uses),
                STATUS_SUCCESS
            );
            assert_eq!(
                read_unicode_string(out_names.add(0)).as_deref(),
                Some("Administrator")
            );
            assert_eq!(read_unicode_string(out_names.add(1)).as_deref(), Some("Guest"));
            SamFreeMemory(out_names as LPVOID);
            SamFreeMemory(out_uses as LPVOID);

            // Open user and query general + account name + all information.
            let mut huser: HANDLE = std::ptr::null_mut();
            assert_eq!(
                SamOpenUser(hdom, 0x000F_07FF, DOMAIN_USER_RID_ADMIN, &mut huser),
                STATUS_SUCCESS
            );

            let mut gen_buf: LPVOID = std::ptr::null_mut();
            assert_eq!(
                SamQueryInformationUser(huser, USER_GENERAL_INFORMATION, &mut gen_buf),
                STATUS_SUCCESS
            );
            let gen = std::ptr::read_unaligned(gen_buf as *const UserGeneralInformation);
            assert_eq!(read_unicode_string(&gen.user_name).as_deref(), Some("Administrator"));
            assert_eq!(gen.primary_group_id, DOMAIN_GROUP_RID_USERS);
            SamFreeMemory(gen_buf);

            let mut all_buf: LPVOID = std::ptr::null_mut();
            assert_eq!(
                SamQueryInformationUser(huser, USER_ALL_INFORMATION, &mut all_buf),
                STATUS_SUCCESS
            );
            let all = std::ptr::read_unaligned(all_buf as *const UserAllInformation);
            assert_eq!(all.user_id, DOMAIN_USER_RID_ADMIN);
            assert_eq!(read_unicode_string(&all.user_name).as_deref(), Some("Administrator"));
            SamFreeMemory(all_buf);

            // Verify exact UserLogonInformation (3) and UserAccountInformation (5) layouts.
            let mut logon_buf: LPVOID = std::ptr::null_mut();
            assert_eq!(
                SamQueryInformationUser(huser, USER_LOGON_INFORMATION, &mut logon_buf),
                STATUS_SUCCESS
            );
            let logon = std::ptr::read_unaligned(logon_buf as *const UserLogonInformation);
            assert_eq!(read_unicode_string(&logon.user_name).as_deref(), Some("Administrator"));
            assert_eq!(logon.user_id, DOMAIN_USER_RID_ADMIN);
            assert_eq!(logon.primary_group_id, DOMAIN_GROUP_RID_USERS);
            assert_eq!(logon.password_must_change, i64::MAX);
            assert_eq!(logon.logon_count, 1);
            SamFreeMemory(logon_buf);

            let mut acct_buf: LPVOID = std::ptr::null_mut();
            assert_eq!(
                SamQueryInformationUser(huser, USER_ACCOUNT_INFORMATION, &mut acct_buf),
                STATUS_SUCCESS
            );
            let acct = std::ptr::read_unaligned(acct_buf as *const UserAccountInformation);
            assert_eq!(read_unicode_string(&acct.user_name).as_deref(), Some("Administrator"));
            assert_eq!(acct.user_id, DOMAIN_USER_RID_ADMIN);
            assert_eq!(acct.primary_group_id, DOMAIN_GROUP_RID_USERS);
            assert_eq!(acct.account_expires, i64::MAX);
            SamFreeMemory(acct_buf);

            // Calling SamDelete* with a mismatched handle type must fail without destroying it.
            assert_eq!(SamDeleteUser(hdom), STATUS_INVALID_HANDLE);
            assert_eq!(SamDeleteGroup(huser), STATUS_INVALID_HANDLE);
            assert_eq!(SamDeleteAlias(huser), STATUS_INVALID_HANDLE);
            let mut verify_buf: LPVOID = std::ptr::null_mut();
            assert_eq!(
                SamQueryInformationUser(huser, USER_NAME_INFORMATION, &mut verify_buf),
                STATUS_SUCCESS
            );
            SamFreeMemory(verify_buf);

            // RidToSid.
            let mut usid: *mut u8 = std::ptr::null_mut();
            assert_eq!(SamRidToSid(hdom, DOMAIN_USER_RID_ADMIN, &mut usid), STATUS_SUCCESS);
            assert_eq!(std::ptr::read_unaligned(usid), 1); // Revision 1
            SamFreeMemory(usid as LPVOID);

            // Create and delete a temporary user + verify groups.
            let tmp_w = to_wide_z("SamTempUser_Test");
            let tmp_us = make_ustr(&tmp_w);
            let mut htmp: HANDLE = std::ptr::null_mut();
            let mut tmp_rid = 0u32;
            assert_eq!(
                SamCreateUserInDomain(hdom, &tmp_us, 0x000F_07FF, &mut htmp, &mut tmp_rid),
                STATUS_SUCCESS
            );
            assert!(tmp_rid >= 1000);
            let mut groups: *mut GroupMembership = std::ptr::null_mut();
            let mut gcnt = 0u32;
            assert_eq!(SamGetGroupsForUser(htmp, &mut groups, &mut gcnt), STATUS_SUCCESS);
            assert!(gcnt >= 1);
            SamFreeMemory(groups as LPVOID);
            assert_eq!(SamDeleteUser(htmp), STATUS_SUCCESS);

            assert_eq!(SamCloseHandle(huser), STATUS_SUCCESS);
            assert_eq!(SamCloseHandle(huser), STATUS_INVALID_HANDLE);
            assert_eq!(SamCloseHandle(hdom), STATUS_SUCCESS);
            assert_eq!(SamCloseHandle(hsrv), STATUS_SUCCESS);
        }
    }
}
