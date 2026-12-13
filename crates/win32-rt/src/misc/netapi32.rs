// Ported from Wine 11.23 dlls/netapi32/, dlls/netutils/, dlls/wkscli/ (LGPL-2.1-or-later)
//! `netapi32.dll`: Windows LAN Manager / NetAPI32 runtime backed by real POSIX
//! host/user/group queries, `win32-rt` process heap buffers, and thread-safe
//! local SAM user/group/share state.

use crate::strings::{read_wide_z, write_wide_z, DEFAULT_MAX_STR_LEN};
use crate::types::{
    err::*, BOOL, DWORD, FILETIME, GUID, HRESULT, LONG, LPCSTR, LPCWSTR, LPVOID, LPWSTR, TRUE,
};
use std::ffi::{c_void, CStr, CString};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & error codes (lmcons.h / lmerr.h / lmaccess.h / lmserver.h / lmshare.h)
// ---------------------------------------------------------------------------

pub const NERR_SUCCESS: DWORD = 0;
pub const NERR_BASE: DWORD = 2100;
pub const NERR_INTERNAL_ERROR: DWORD = NERR_BASE + 40;
pub const NERR_BAD_USERNAME: DWORD = NERR_BASE + 102;
pub const NERR_GROUP_NOT_FOUND: DWORD = NERR_BASE + 120;
pub const NERR_USER_NOT_FOUND: DWORD = NERR_BASE + 121;
pub const NERR_GROUP_EXISTS: DWORD = NERR_BASE + 123;
pub const NERR_USER_EXISTS: DWORD = NERR_BASE + 124;
pub const NERR_PASSWORD_TOO_SHORT: DWORD = NERR_BASE + 145;
pub const NERR_NET_NAME_NOT_FOUND: DWORD = NERR_BASE + 210;
pub const NERR_INVALID_COMPUTER: DWORD = NERR_BASE + 251;
pub const NERR_DC_NOT_FOUND: DWORD = NERR_BASE + 353;

const ERROR_BAD_NETPATH: DWORD = 53;
const ERROR_BAD_NET_NAME: DWORD = 67;
const ERROR_INVALID_PASSWORD: DWORD = 86;
const ERROR_INVALID_LEVEL: DWORD = 124;
const ERROR_NO_LOGON_SERVERS: DWORD = 1311;
const ERROR_PASSWORD_RESTRICTION: DWORD = 1325;
const ERROR_NO_SUCH_DOMAIN: DWORD = 1355;
const ERROR_NO_BROWSER_SERVERS_FOUND: DWORD = 6118;

pub const MAX_PREFERRED_LENGTH: DWORD = u32::MAX;
pub const PLATFORM_ID_NT: DWORD = 500;
pub const LM20_UNLEN: usize = 20;
pub const PWLEN: usize = 256;

// USER_INFO privileges & flags
pub const USER_PRIV_GUEST: DWORD = 0;
pub const USER_PRIV_USER: DWORD = 1;
pub const USER_PRIV_ADMIN: DWORD = 2;

pub const UF_SCRIPT: DWORD = 0x0000_0001;
pub const UF_ACCOUNTDISABLE: DWORD = 0x0000_0002;
pub const UF_NORMAL_ACCOUNT: DWORD = 0x0000_0200;
pub const UF_DONT_EXPIRE_PASSWD: DWORD = 0x0001_0000;

pub const FILTER_NORMAL_ACCOUNT: DWORD = 0x0000_0002;
pub const DOMAIN_USER_RID_ADMIN: DWORD = 500;
pub const DOMAIN_USER_RID_GUEST: DWORD = 501;
pub const DOMAIN_GROUP_RID_USERS: DWORD = 513;

// SERVER_INFO type flags
pub const SV_TYPE_WORKSTATION: DWORD = 0x0000_0001;
pub const SV_TYPE_NT: DWORD = 0x0000_1000;

// SHARE_INFO types
pub const STYPE_DISKTREE: DWORD = 0;
pub const STYPE_IPC: DWORD = 3;
pub const STYPE_SPECIAL: DWORD = 0x8000_0000;
pub const SHI_USES_UNLIMITED: DWORD = u32::MAX;

// NETSETUP_JOIN_STATUS
pub const NET_SETUP_UNKNOWN_STATUS: u32 = 0;
pub const NET_SETUP_UNJOINED: u32 = 1;
pub const NET_SETUP_WORKGROUP_NAME: u32 = 2;
pub const NET_SETUP_DOMAIN_NAME: u32 = 3;

// DSROLE_PRIMARY_DOMAIN_INFO_LEVEL
const DSROLE_PRIMARY_DOMAIN_INFO_BASIC_LEVEL: u32 = 1;
const DSROLE_ROLE_STANDALONE_WORKSTATION: u32 = 0;

// Windows OS version reported by win32-rt (Windows 10.0)
const WIN_VER_MAJOR: DWORD = 10;
const WIN_VER_MINOR: DWORD = 0;
const DEFAULT_WORKGROUP: &str = "WORKGROUP";

// ---------------------------------------------------------------------------
// Exact Windows x64 (LLP64) struct layouts
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UserInfo0 {
    pub usri0_name: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UserInfo1 {
    pub usri1_name: LPWSTR,
    pub usri1_password: LPWSTR,
    pub usri1_password_age: DWORD,
    pub usri1_priv: DWORD,
    pub usri1_home_dir: LPWSTR,
    pub usri1_comment: LPWSTR,
    pub usri1_flags: DWORD,
    pub usri1_script_path: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UserInfo2 {
    pub usri2_name: LPWSTR,
    pub usri2_password: LPWSTR,
    pub usri2_password_age: DWORD,
    pub usri2_priv: DWORD,
    pub usri2_home_dir: LPWSTR,
    pub usri2_comment: LPWSTR,
    pub usri2_flags: DWORD,
    pub usri2_script_path: LPWSTR,
    pub usri2_auth_flags: DWORD,
    pub usri2_full_name: LPWSTR,
    pub usri2_usr_comment: LPWSTR,
    pub usri2_parms: LPWSTR,
    pub usri2_workstations: LPWSTR,
    pub usri2_last_logon: DWORD,
    pub usri2_last_logoff: DWORD,
    pub usri2_acct_expires: DWORD,
    pub usri2_max_storage: DWORD,
    pub usri2_units_per_week: DWORD,
    pub usri2_logon_hours: *mut u8,
    pub usri2_bad_pw_count: DWORD,
    pub usri2_num_logons: DWORD,
    pub usri2_logon_server: LPWSTR,
    pub usri2_country_code: DWORD,
    pub usri2_code_page: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UserInfo3 {
    pub base: UserInfo2,
    pub usri3_user_id: DWORD,
    pub usri3_primary_group_id: DWORD,
    pub usri3_profile: LPWSTR,
    pub usri3_home_dir_drive: LPWSTR,
    pub usri3_password_expired: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UserInfo4 {
    pub base: UserInfo2,
    pub usri4_user_sid: *mut u8,
    pub usri4_primary_group_id: DWORD,
    pub usri4_profile: LPWSTR,
    pub usri4_home_dir_drive: LPWSTR,
    pub usri4_password_expired: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UserInfo10 {
    pub usri10_name: LPWSTR,
    pub usri10_comment: LPWSTR,
    pub usri10_usr_comment: LPWSTR,
    pub usri10_full_name: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UserInfo11 {
    pub usri11_name: LPWSTR,
    pub usri11_comment: LPWSTR,
    pub usri11_usr_comment: LPWSTR,
    pub usri11_full_name: LPWSTR,
    pub usri11_priv: DWORD,
    pub usri11_auth_flags: DWORD,
    pub usri11_password_age: DWORD,
    pub usri11_home_dir: LPWSTR,
    pub usri11_parms: LPWSTR,
    pub usri11_last_logon: DWORD,
    pub usri11_last_logoff: DWORD,
    pub usri11_bad_pw_count: DWORD,
    pub usri11_num_logons: DWORD,
    pub usri11_logon_server: LPWSTR,
    pub usri11_country_code: DWORD,
    pub usri11_workstations: LPWSTR,
    pub usri11_max_storage: DWORD,
    pub usri11_units_per_week: DWORD,
    pub usri11_logon_hours: *mut u8,
    pub usri11_code_page: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UserInfo20 {
    pub usri20_name: LPWSTR,
    pub usri20_full_name: LPWSTR,
    pub usri20_comment: LPWSTR,
    pub usri20_flags: DWORD,
    pub usri20_user_id: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UserInfo23 {
    pub usri23_name: LPWSTR,
    pub usri23_full_name: LPWSTR,
    pub usri23_comment: LPWSTR,
    pub usri23_flags: DWORD,
    pub usri23_user_sid: *mut u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WkstaInfo100 {
    pub wki100_platform_id: DWORD,
    pub wki100_computername: LPWSTR,
    pub wki100_langroup: LPWSTR,
    pub wki100_ver_major: DWORD,
    pub wki100_ver_minor: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WkstaInfo101 {
    pub wki101_platform_id: DWORD,
    pub wki101_computername: LPWSTR,
    pub wki101_langroup: LPWSTR,
    pub wki101_ver_major: DWORD,
    pub wki101_ver_minor: DWORD,
    pub wki101_lanroot: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WkstaInfo102 {
    pub wki102_platform_id: DWORD,
    pub wki102_computername: LPWSTR,
    pub wki102_langroup: LPWSTR,
    pub wki102_ver_major: DWORD,
    pub wki102_ver_minor: DWORD,
    pub wki102_lanroot: LPWSTR,
    pub wki102_logged_on_users: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WkstaUserInfo0 {
    pub wkui0_username: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WkstaUserInfo1 {
    pub wkui1_username: LPWSTR,
    pub wkui1_logon_domain: LPWSTR,
    pub wkui1_oth_domains: LPWSTR,
    pub wkui1_logon_server: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct WkstaUserInfo1101 {
    pub wkui1101_oth_domains: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ServerInfo100 {
    pub sv100_platform_id: DWORD,
    pub sv100_name: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ServerInfo101 {
    pub sv101_platform_id: DWORD,
    pub sv101_name: LPWSTR,
    pub sv101_version_major: DWORD,
    pub sv101_version_minor: DWORD,
    pub sv101_type: DWORD,
    pub sv101_comment: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ServerInfo102 {
    pub sv102_platform_id: DWORD,
    pub sv102_name: LPWSTR,
    pub sv102_version_major: DWORD,
    pub sv102_version_minor: DWORD,
    pub sv102_type: DWORD,
    pub sv102_comment: LPWSTR,
    pub sv102_users: DWORD,
    pub sv102_disc: LONG,
    pub sv102_hidden: BOOL,
    pub sv102_announce: DWORD,
    pub sv102_anndelta: DWORD,
    pub sv102_licenses: DWORD,
    pub sv102_userpath: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LocalGroupInfo0 {
    pub lgrpi0_name: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LocalGroupInfo1 {
    pub lgrpi1_name: LPWSTR,
    pub lgrpi1_comment: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LocalGroupUsersInfo0 {
    pub lgrui0_name: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LocalGroupMembersInfo3 {
    pub lgrmi3_domainandname: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ShareInfo0 {
    pub shi0_netname: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ShareInfo1 {
    pub shi1_netname: LPWSTR,
    pub shi1_type: DWORD,
    pub shi1_remark: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ShareInfo2 {
    pub shi2_netname: LPWSTR,
    pub shi2_type: DWORD,
    pub shi2_remark: LPWSTR,
    pub shi2_permissions: DWORD,
    pub shi2_max_uses: DWORD,
    pub shi2_current_uses: DWORD,
    pub shi2_path: LPWSTR,
    pub shi2_passwd: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct ShareInfo502 {
    pub shi502_netname: LPWSTR,
    pub shi502_type: DWORD,
    pub shi502_remark: LPWSTR,
    pub shi502_permissions: DWORD,
    pub shi502_max_uses: DWORD,
    pub shi502_current_uses: DWORD,
    pub shi502_path: LPWSTR,
    pub shi502_passwd: LPWSTR,
    pub shi502_reserved: DWORD,
    pub shi502_security_descriptor: LPVOID,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct TimeOfDayInfo {
    pub tod_elapsedt: DWORD,
    pub tod_msecs: DWORD,
    pub tod_hours: DWORD,
    pub tod_mins: DWORD,
    pub tod_secs: DWORD,
    pub tod_hunds: DWORD,
    pub tod_timezone: LONG,
    pub tod_tinterval: DWORD,
    pub tod_day: DWORD,
    pub tod_month: DWORD,
    pub tod_year: DWORD,
    pub tod_weekday: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NetDisplayUser {
    pub usri1_name: LPWSTR,
    pub usri1_comment: LPWSTR,
    pub usri1_flags: DWORD,
    pub usri1_full_name: LPWSTR,
    pub usri1_user_id: DWORD,
    pub usri1_next_index: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct UserModalsInfo2 {
    pub usrmod2_domain_name: LPWSTR,
    pub usrmod2_domain_id: *mut u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NetValidatePersistedFields {
    pub present_fields: u32,
    pub password_last_set: FILETIME,
    pub bad_password_time: FILETIME,
    pub lockout_time: FILETIME,
    pub bad_password_count: u32,
    pub password_history_length: u32,
    pub password_history: LPVOID,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NetValidateOutputArg {
    pub changed_persisted_fields: NetValidatePersistedFields,
    pub validation_status: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DsRolePrimaryDomainInfoBasic {
    pub machine_role: u32,
    pub flags: u32,
    pub domain_name_flat: LPWSTR,
    pub domain_name_dns: LPWSTR,
    pub domain_forest_name: LPWSTR,
    pub domain_guid: GUID,
}

const _: () = {
    assert!(std::mem::size_of::<UserInfo0>() == 8);
    assert!(std::mem::size_of::<UserInfo1>() == 56);
    assert!(std::mem::size_of::<UserInfo2>() == 152);
    assert!(std::mem::size_of::<UserInfo3>() == 184);
    assert!(std::mem::size_of::<UserInfo4>() == 192);
    assert!(std::mem::size_of::<UserInfo10>() == 32);
    assert!(std::mem::size_of::<UserInfo11>() == 128);
    assert!(std::mem::size_of::<UserInfo20>() == 32);
    assert!(std::mem::size_of::<UserInfo23>() == 40);
    assert!(std::mem::size_of::<WkstaInfo100>() == 32);
    assert!(std::mem::size_of::<WkstaInfo101>() == 40);
    assert!(std::mem::size_of::<WkstaInfo102>() == 48);
    assert!(std::mem::size_of::<WkstaUserInfo0>() == 8);
    assert!(std::mem::size_of::<WkstaUserInfo1>() == 32);
    assert!(std::mem::size_of::<WkstaUserInfo1101>() == 8);
    assert!(std::mem::size_of::<ServerInfo100>() == 16);
    assert!(std::mem::size_of::<ServerInfo101>() == 40);
    assert!(std::mem::size_of::<ServerInfo102>() == 72);
    assert!(std::mem::size_of::<LocalGroupInfo0>() == 8);
    assert!(std::mem::size_of::<LocalGroupInfo1>() == 16);
    assert!(std::mem::size_of::<ShareInfo0>() == 8);
    assert!(std::mem::size_of::<ShareInfo1>() == 24);
    assert!(std::mem::size_of::<ShareInfo2>() == 56);
    assert!(std::mem::size_of::<ShareInfo502>() == 72);
    assert!(std::mem::size_of::<TimeOfDayInfo>() == 48);
    assert!(std::mem::size_of::<DsRolePrimaryDomainInfoBasic>() == 48);
};

// ---------------------------------------------------------------------------
// POSIX host/user/group queries + in-memory SAM state
// ---------------------------------------------------------------------------

#[derive(Clone, Debug)]
struct UserRecord {
    name: String,
    password: String,
    full_name: String,
    comment: String,
    usr_comment: String,
    home_dir: String,
    script_path: String,
    priv_level: DWORD,
    flags: DWORD,
    password_age: DWORD,
    rid: DWORD,
}

#[derive(Clone, Debug)]
struct LocalGroupRecord {
    name: String,
    comment: String,
}

#[derive(Clone, Debug)]
struct ShareRecord {
    netname: String,
    share_type: DWORD,
    remark: String,
    permissions: DWORD,
    max_uses: DWORD,
    current_uses: DWORD,
    path: String,
    passwd: String,
}

struct SamState {
    added_users: Vec<UserRecord>,
    added_groups: Vec<LocalGroupRecord>,
    shares: Vec<ShareRecord>,
}

fn sam_state() -> &'static Mutex<SamState> {
    static SAM: OnceLock<Mutex<SamState>> = OnceLock::new();
    SAM.get_or_init(|| {
        Mutex::new(SamState {
            added_users: Vec::new(),
            added_groups: Vec::new(),
            shares: vec![
                ShareRecord {
                    netname: "IPC$".to_string(),
                    share_type: STYPE_IPC | STYPE_SPECIAL,
                    remark: "Remote IPC".to_string(),
                    permissions: 0,
                    max_uses: SHI_USES_UNLIMITED,
                    current_uses: 0,
                    path: String::new(),
                    passwd: String::new(),
                },
                ShareRecord {
                    netname: "C$".to_string(),
                    share_type: STYPE_DISKTREE | STYPE_SPECIAL,
                    remark: "Default share".to_string(),
                    permissions: 0,
                    max_uses: SHI_USES_UNLIMITED,
                    current_uses: 0,
                    path: "C:\\".to_string(),
                    passwd: String::new(),
                },
            ],
        })
    })
}

fn host_computer_name() -> String {
    let cfg = crate::config::app_config().computer_name;
    if !cfg.is_empty() {
        return cfg;
    }
    "WORKSTATION".to_string()
}

struct PosixPasswdInfo {
    name: String,
    full_name: String,
    home_dir: String,
    uid: u32,
}

fn posix_getpwuid_reentrant(uid: libc::uid_t) -> Option<PosixPasswdInfo> {
    unsafe {
        let mut buf_len: usize = 1024;
        while buf_len <= 65_536 {
            let mut pwd: libc::passwd = std::mem::zeroed();
            let mut buf = vec![0 as libc::c_char; buf_len];
            let mut result: *mut libc::passwd = std::ptr::null_mut();
            let rc = libc::getpwuid_r(uid, &mut pwd, buf.as_mut_ptr(), buf.len(), &mut result);
            if rc == 0 {
                if result.is_null() {
                    return None;
                }
                let name = if !pwd.pw_name.is_null() {
                    CStr::from_ptr(pwd.pw_name).to_string_lossy().into_owned()
                } else {
                    String::new()
                };
                let full_name = if !pwd.pw_gecos.is_null() {
                    CStr::from_ptr(pwd.pw_gecos)
                        .to_string_lossy()
                        .split(',')
                        .next()
                        .unwrap_or("")
                        .to_string()
                } else {
                    String::new()
                };
                let home_dir = if !pwd.pw_dir.is_null() {
                    CStr::from_ptr(pwd.pw_dir).to_string_lossy().into_owned()
                } else {
                    String::new()
                };
                return Some(PosixPasswdInfo {
                    name,
                    full_name,
                    home_dir,
                    uid: pwd.pw_uid,
                });
            }
            if rc != libc::ERANGE {
                return None;
            }
            buf_len *= 2;
        }
    }
    None
}

fn posix_getpwnam_reentrant(c_user: &CStr) -> Option<PosixPasswdInfo> {
    unsafe {
        let mut buf_len: usize = 1024;
        while buf_len <= 65_536 {
            let mut pwd: libc::passwd = std::mem::zeroed();
            let mut buf = vec![0 as libc::c_char; buf_len];
            let mut result: *mut libc::passwd = std::ptr::null_mut();
            let rc = libc::getpwnam_r(
                c_user.as_ptr(),
                &mut pwd,
                buf.as_mut_ptr(),
                buf.len(),
                &mut result,
            );
            if rc == 0 {
                if result.is_null() || pwd.pw_name.is_null() {
                    return None;
                }
                let name = CStr::from_ptr(pwd.pw_name).to_string_lossy().into_owned();
                let full_name = if !pwd.pw_gecos.is_null() {
                    CStr::from_ptr(pwd.pw_gecos)
                        .to_string_lossy()
                        .split(',')
                        .next()
                        .unwrap_or("")
                        .to_string()
                } else {
                    String::new()
                };
                let home_dir = if !pwd.pw_dir.is_null() {
                    CStr::from_ptr(pwd.pw_dir).to_string_lossy().into_owned()
                } else {
                    String::new()
                };
                return Some(PosixPasswdInfo {
                    name,
                    full_name,
                    home_dir,
                    uid: pwd.pw_uid,
                });
            }
            if rc != libc::ERANGE {
                return None;
            }
            buf_len *= 2;
        }
    }
    None
}

fn posix_getgrgid_name_reentrant(gid: libc::gid_t) -> Option<String> {
    unsafe {
        let mut buf_len: usize = 1024;
        while buf_len <= 65_536 {
            let mut grp: libc::group = std::mem::zeroed();
            let mut buf = vec![0 as libc::c_char; buf_len];
            let mut result: *mut libc::group = std::ptr::null_mut();
            let rc = libc::getgrgid_r(gid, &mut grp, buf.as_mut_ptr(), buf.len(), &mut result);
            if rc == 0 {
                if result.is_null() || grp.gr_name.is_null() {
                    return None;
                }
                let gname = CStr::from_ptr(grp.gr_name).to_string_lossy().into_owned();
                return (!gname.is_empty()).then_some(gname);
            }
            if rc != libc::ERANGE {
                return None;
            }
            buf_len *= 2;
        }
    }
    None
}

fn current_posix_user() -> UserRecord {
    let uid = unsafe { libc::geteuid() };
    if let Some(pw) = posix_getpwuid_reentrant(uid) {
        let name = if pw.name.is_empty() {
            std::env::var("USER").unwrap_or_else(|_| "player".into())
        } else {
            pw.name
        };
        let home_dir = if pw.home_dir.is_empty() {
            std::env::var("HOME").unwrap_or_else(|_| "C:\\Users\\Default".into())
        } else {
            pw.home_dir
        };
        let rid = 1000u32.saturating_add(uid);
        return UserRecord {
            name,
            password: String::new(),
            full_name: pw.full_name,
            comment: String::new(),
            usr_comment: String::new(),
            home_dir,
            script_path: String::new(),
            priv_level: USER_PRIV_ADMIN,
            flags: UF_SCRIPT | UF_NORMAL_ACCOUNT | UF_DONT_EXPIRE_PASSWD,
            password_age: 0,
            rid,
        };
    }
    let name = std::env::var("USER").unwrap_or_else(|_| "player".into());
    let home_dir = std::env::var("HOME").unwrap_or_else(|_| "C:\\Users\\Default".into());
    UserRecord {
        name,
        password: String::new(),
        full_name: String::new(),
        comment: String::new(),
        usr_comment: String::new(),
        home_dir,
        script_path: String::new(),
        priv_level: USER_PRIV_ADMIN,
        flags: UF_SCRIPT | UF_NORMAL_ACCOUNT | UF_DONT_EXPIRE_PASSWD,
        password_age: 0,
        rid: 1001,
    }
}

fn lookup_posix_user_by_name(username: &str) -> Option<UserRecord> {
    let cur = current_posix_user();
    if cur.name.eq_ignore_ascii_case(username) {
        return Some(cur);
    }
    if username.eq_ignore_ascii_case("Administrator") {
        return Some(UserRecord {
            name: "Administrator".to_string(),
            password: String::new(),
            full_name: "Administrator".to_string(),
            comment: "Built-in account for administering the computer/domain".to_string(),
            usr_comment: String::new(),
            home_dir: String::new(),
            script_path: String::new(),
            priv_level: USER_PRIV_ADMIN,
            flags: UF_SCRIPT | UF_NORMAL_ACCOUNT | UF_DONT_EXPIRE_PASSWD,
            password_age: 0,
            rid: DOMAIN_USER_RID_ADMIN,
        });
    }
    if username.eq_ignore_ascii_case("Guest") {
        return Some(UserRecord {
            name: "Guest".to_string(),
            password: String::new(),
            full_name: "Guest".to_string(),
            comment: "Built-in account for guest access".to_string(),
            usr_comment: String::new(),
            home_dir: String::new(),
            script_path: String::new(),
            priv_level: USER_PRIV_GUEST,
            flags: UF_SCRIPT | UF_NORMAL_ACCOUNT | UF_ACCOUNTDISABLE | UF_DONT_EXPIRE_PASSWD,
            password_age: 0,
            rid: DOMAIN_USER_RID_GUEST,
        });
    }
    if let Ok(c_user) = CString::new(username) {
        if let Some(pw) = posix_getpwnam_reentrant(&c_user) {
            return Some(UserRecord {
                name: pw.name,
                password: String::new(),
                full_name: pw.full_name,
                comment: String::new(),
                usr_comment: String::new(),
                home_dir: pw.home_dir,
                script_path: String::new(),
                priv_level: USER_PRIV_USER,
                flags: UF_SCRIPT | UF_NORMAL_ACCOUNT | UF_DONT_EXPIRE_PASSWD,
                password_age: 0,
                rid: 1000u32.saturating_add(pw.uid),
            });
        }
    }
    None
}

fn find_user(username: &str) -> Option<UserRecord> {
    let state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(u) = state
        .added_users
        .iter()
        .find(|u| u.name.eq_ignore_ascii_case(username))
    {
        return Some(u.clone());
    }
    drop(state);
    lookup_posix_user_by_name(username)
}

fn all_local_users() -> Vec<UserRecord> {
    let mut list = vec![current_posix_user()];
    let state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
    for u in &state.added_users {
        if !list.iter().any(|x| x.name.eq_ignore_ascii_case(&u.name)) {
            list.push(u.clone());
        }
    }
    list
}

fn all_local_groups() -> Vec<LocalGroupRecord> {
    let mut groups = vec![
        LocalGroupRecord {
            name: "Administrators".to_string(),
            comment: "Administrators have complete and unrestricted access to the computer".to_string(),
        },
        LocalGroupRecord {
            name: "Users".to_string(),
            comment: "Standard local users".to_string(),
        },
        LocalGroupRecord {
            name: "Guests".to_string(),
            comment: "Guests have limited access".to_string(),
        },
    ];
    // Append current user's real POSIX group names when available.
    let mut gids = [0 as libc::gid_t; 32];
    let ng = unsafe { libc::getgroups(gids.len() as libc::c_int, gids.as_mut_ptr()) };
    if ng > 0 {
        for &gid in &gids[..(ng as usize).min(gids.len())] {
            if let Some(gname) = posix_getgrgid_name_reentrant(gid) {
                if !groups.iter().any(|g| g.name.eq_ignore_ascii_case(&gname)) {
                    groups.push(LocalGroupRecord {
                        name: gname,
                        comment: "POSIX group".to_string(),
                    });
                }
            }
        }
    }
    let state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
    for g in &state.added_groups {
        if !groups.iter().any(|x| x.name.eq_ignore_ascii_case(&g.name)) {
            groups.push(g.clone());
        }
    }
    groups
}

/// Build a valid Windows NT Account SID: `S-1-5-21-1000-2000-3000-<rid>` (28 bytes).
fn make_user_sid(rid: u32) -> [u8; 28] {
    let mut sid = [0u8; 28];
    sid[0] = 1; // Revision
    sid[1] = 5; // SubAuthorityCount
    sid[7] = 5; // SECURITY_NT_AUTHORITY
    sid[8..12].copy_from_slice(&21u32.to_le_bytes()); // SECURITY_NT_NON_UNIQUE
    sid[12..16].copy_from_slice(&1000u32.to_le_bytes());
    sid[16..20].copy_from_slice(&2000u32.to_le_bytes());
    sid[20..24].copy_from_slice(&3000u32.to_le_bytes());
    sid[24..28].copy_from_slice(&rid.to_le_bytes());
    sid
}

/// Domain SID: `S-1-5-21-1000-2000-3000` (24 bytes).
fn make_domain_sid() -> [u8; 24] {
    let mut sid = [0u8; 24];
    sid[0] = 1;
    sid[1] = 4;
    sid[7] = 5;
    sid[8..12].copy_from_slice(&21u32.to_le_bytes());
    sid[12..16].copy_from_slice(&1000u32.to_le_bytes());
    sid[16..20].copy_from_slice(&2000u32.to_le_bytes());
    sid[20..24].copy_from_slice(&3000u32.to_le_bytes());
    sid
}

unsafe fn validate_servername(server: LPCWSTR) -> Result<bool, DWORD> {
    if server.is_null() {
        return Ok(true);
    }
    let s = read_wide_z(server, 260);
    if s.is_empty() {
        return Ok(true);
    }
    if s.starts_with('\\') && !s.starts_with("\\\\") {
        return Err(ERROR_INVALID_NAME);
    }
    if s == "\\\\" {
        return Err(ERROR_INVALID_NAME);
    }
    let bare = s.strip_prefix("\\\\").unwrap_or(&s);
    let local = host_computer_name();
    Ok(bare.eq_ignore_ascii_case(&local)
        || bare.eq_ignore_ascii_case("localhost")
        || bare == "."
        || bare == "127.0.0.1")
}

/// Helper to pack fixed structs + trailing UTF-16 strings + optional binary blobs
/// into a single `NetApiBufferAllocate` allocation.
struct NetBufPacker {
    base: *mut u8,
    cursor: usize,
}

impl NetBufPacker {
    unsafe fn alloc(total_bytes: usize, header_bytes: usize) -> Result<Self, DWORD> {
        let mut raw: LPVOID = std::ptr::null_mut();
        let st = NetApiBufferAllocate(total_bytes as DWORD, &mut raw);
        if st != NERR_SUCCESS {
            return Err(st);
        }
        std::ptr::write_bytes(raw as *mut u8, 0, total_bytes);
        Ok(Self {
            base: raw as *mut u8,
            cursor: header_bytes,
        })
    }

    fn base(&self) -> *mut u8 {
        self.base
    }

    unsafe fn push_wstr(&mut self, s: &str) -> LPWSTR {
        let units: Vec<u16> = s.encode_utf16().chain(std::iter::once(0)).collect();
        let ptr = self.base.add(self.cursor) as *mut u16;
        for (i, &u) in units.iter().enumerate() {
            std::ptr::write_unaligned(ptr.add(i), u);
        }
        self.cursor += units.len() * 2;
        ptr
    }

    unsafe fn push_bytes(&mut self, bytes: &[u8]) -> *mut u8 {
        let ptr = self.base.add(self.cursor);
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        self.cursor += bytes.len();
        ptr
    }
}

fn wstr_bytes(s: &str) -> usize {
    (s.encode_utf16().count() + 1) * 2
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs — Buffer Management (netutils / netapi32)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NetApiBufferAllocate(byte_count: DWORD, buffer: *mut LPVOID) -> DWORD {
    if buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let p = crate::heap::alloc(byte_count as usize, false);
    if p.is_null() {
        std::ptr::write_unaligned(buffer, std::ptr::null_mut());
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    std::ptr::write_unaligned(buffer, p);
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetapipBufferAllocate(
    byte_count: DWORD,
    buffer: *mut LPVOID,
) -> DWORD {
    NetApiBufferAllocate(byte_count, buffer)
}

pub unsafe extern "win64" fn NetApiBufferFree(buffer: LPVOID) -> DWORD {
    if !buffer.is_null() {
        crate::heap::free(buffer);
    }
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetApiBufferReallocate(
    old_buffer: LPVOID,
    new_byte_count: DWORD,
    new_buffer: *mut LPVOID,
) -> DWORD {
    if new_buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if new_byte_count == 0 {
        if !old_buffer.is_null() && !crate::heap::free(old_buffer) {
            return ERROR_INVALID_PARAMETER;
        }
        std::ptr::write_unaligned(new_buffer, std::ptr::null_mut());
        return NERR_SUCCESS;
    }
    let p = if old_buffer.is_null() {
        crate::heap::alloc(new_byte_count as usize, false)
    } else {
        crate::heap::realloc(old_buffer, new_byte_count as usize, false, false)
    };
    if p.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    std::ptr::write_unaligned(new_buffer, p);
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetApiBufferSize(buffer: LPVOID, byte_count: *mut DWORD) -> DWORD {
    if buffer.is_null() || byte_count.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let sz = crate::heap::size(buffer).unwrap_or(0) as DWORD;
    std::ptr::write_unaligned(byte_count, sz);
    NERR_SUCCESS
}

// ---------------------------------------------------------------------------
// User APIs
// ---------------------------------------------------------------------------

unsafe fn build_user_info_single(user: &UserRecord, level: DWORD) -> Result<*mut u8, DWORD> {
    let empty = "";
    match level {
        0 => {
            let hdr = std::mem::size_of::<UserInfo0>();
            let total = hdr + wstr_bytes(&user.name);
            let mut p = NetBufPacker::alloc(total, hdr)?;
            let name = p.push_wstr(&user.name);
            std::ptr::write_unaligned(p.base() as *mut UserInfo0, UserInfo0 { usri0_name: name });
            Ok(p.base())
        }
        1 => {
            let hdr = std::mem::size_of::<UserInfo1>();
            let total = hdr
                + wstr_bytes(&user.name)
                + wstr_bytes(empty)
                + wstr_bytes(&user.home_dir)
                + wstr_bytes(&user.comment)
                + wstr_bytes(&user.script_path);
            let mut p = NetBufPacker::alloc(total, hdr)?;
            let info = UserInfo1 {
                usri1_name: p.push_wstr(&user.name),
                usri1_password: p.push_wstr(empty),
                usri1_password_age: user.password_age,
                usri1_priv: user.priv_level,
                usri1_home_dir: p.push_wstr(&user.home_dir),
                usri1_comment: p.push_wstr(&user.comment),
                usri1_flags: user.flags,
                usri1_script_path: p.push_wstr(&user.script_path),
            };
            std::ptr::write_unaligned(p.base() as *mut UserInfo1, info);
            Ok(p.base())
        }
        2 | 3 | 4 => {
            let hdr = match level {
                2 => std::mem::size_of::<UserInfo2>(),
                3 => std::mem::size_of::<UserInfo3>(),
                _ => std::mem::size_of::<UserInfo4>(),
            };
            let logon_srv = format!("\\\\{}", host_computer_name());
            let sid = make_user_sid(user.rid);
            let extra_sid = if level == 4 { sid.len() } else { 0 };
            let extra_strings = if level >= 3 {
                wstr_bytes(empty) + wstr_bytes(empty)
            } else {
                0
            };
            let total = hdr
                + wstr_bytes(&user.name)
                + wstr_bytes(empty)
                + wstr_bytes(&user.home_dir)
                + wstr_bytes(&user.comment)
                + wstr_bytes(&user.script_path)
                + wstr_bytes(&user.full_name)
                + wstr_bytes(&user.usr_comment)
                + wstr_bytes(empty)
                + wstr_bytes(empty)
                + wstr_bytes(&logon_srv)
                + extra_strings
                + extra_sid;
            let mut p = NetBufPacker::alloc(total, hdr)?;
            let base = UserInfo2 {
                usri2_name: p.push_wstr(&user.name),
                usri2_password: p.push_wstr(empty),
                usri2_password_age: user.password_age,
                usri2_priv: user.priv_level,
                usri2_home_dir: p.push_wstr(&user.home_dir),
                usri2_comment: p.push_wstr(&user.comment),
                usri2_flags: user.flags,
                usri2_script_path: p.push_wstr(&user.script_path),
                usri2_auth_flags: 0,
                usri2_full_name: p.push_wstr(&user.full_name),
                usri2_usr_comment: p.push_wstr(&user.usr_comment),
                usri2_parms: p.push_wstr(empty),
                usri2_workstations: p.push_wstr(empty),
                usri2_last_logon: 0,
                usri2_last_logoff: 0,
                usri2_acct_expires: u32::MAX,
                usri2_max_storage: u32::MAX,
                usri2_units_per_week: 168,
                usri2_logon_hours: std::ptr::null_mut(),
                usri2_bad_pw_count: 0,
                usri2_num_logons: 1,
                usri2_logon_server: p.push_wstr(&logon_srv),
                usri2_country_code: 0,
                usri2_code_page: 0,
            };
            match level {
                2 => std::ptr::write_unaligned(p.base() as *mut UserInfo2, base),
                3 => {
                    let info3 = UserInfo3 {
                        base,
                        usri3_user_id: user.rid,
                        usri3_primary_group_id: DOMAIN_GROUP_RID_USERS,
                        usri3_profile: p.push_wstr(empty),
                        usri3_home_dir_drive: p.push_wstr(empty),
                        usri3_password_expired: 0,
                    };
                    std::ptr::write_unaligned(p.base() as *mut UserInfo3, info3);
                }
                _ => {
                    let profile = p.push_wstr(empty);
                    let drive = p.push_wstr(empty);
                    let sid_ptr = p.push_bytes(&sid);
                    let info4 = UserInfo4 {
                        base,
                        usri4_user_sid: sid_ptr,
                        usri4_primary_group_id: DOMAIN_GROUP_RID_USERS,
                        usri4_profile: profile,
                        usri4_home_dir_drive: drive,
                        usri4_password_expired: 0,
                    };
                    std::ptr::write_unaligned(p.base() as *mut UserInfo4, info4);
                }
            }
            Ok(p.base())
        }
        10 => {
            let hdr = std::mem::size_of::<UserInfo10>();
            let total = hdr
                + wstr_bytes(&user.name)
                + wstr_bytes(&user.comment)
                + wstr_bytes(&user.usr_comment)
                + wstr_bytes(&user.full_name);
            let mut p = NetBufPacker::alloc(total, hdr)?;
            let info = UserInfo10 {
                usri10_name: p.push_wstr(&user.name),
                usri10_comment: p.push_wstr(&user.comment),
                usri10_usr_comment: p.push_wstr(&user.usr_comment),
                usri10_full_name: p.push_wstr(&user.full_name),
            };
            std::ptr::write_unaligned(p.base() as *mut UserInfo10, info);
            Ok(p.base())
        }
        11 => {
            let hdr = std::mem::size_of::<UserInfo11>();
            let logon_srv = format!("\\\\{}", host_computer_name());
            let total = hdr
                + wstr_bytes(&user.name)
                + wstr_bytes(&user.comment)
                + wstr_bytes(&user.usr_comment)
                + wstr_bytes(&user.full_name)
                + wstr_bytes(&user.home_dir)
                + wstr_bytes(empty)
                + wstr_bytes(&logon_srv)
                + wstr_bytes(empty);
            let mut p = NetBufPacker::alloc(total, hdr)?;
            let info = UserInfo11 {
                usri11_name: p.push_wstr(&user.name),
                usri11_comment: p.push_wstr(&user.comment),
                usri11_usr_comment: p.push_wstr(&user.usr_comment),
                usri11_full_name: p.push_wstr(&user.full_name),
                usri11_priv: user.priv_level,
                usri11_auth_flags: 0,
                usri11_password_age: user.password_age,
                usri11_home_dir: p.push_wstr(&user.home_dir),
                usri11_parms: p.push_wstr(empty),
                usri11_last_logon: 0,
                usri11_last_logoff: 0,
                usri11_bad_pw_count: 0,
                usri11_num_logons: 1,
                usri11_logon_server: p.push_wstr(&logon_srv),
                usri11_country_code: 0,
                usri11_workstations: p.push_wstr(empty),
                usri11_max_storage: u32::MAX,
                usri11_units_per_week: 168,
                usri11_logon_hours: std::ptr::null_mut(),
                usri11_code_page: 0,
            };
            std::ptr::write_unaligned(p.base() as *mut UserInfo11, info);
            Ok(p.base())
        }
        20 => {
            let hdr = std::mem::size_of::<UserInfo20>();
            let total = hdr
                + wstr_bytes(&user.name)
                + wstr_bytes(&user.full_name)
                + wstr_bytes(&user.comment);
            let mut p = NetBufPacker::alloc(total, hdr)?;
            let info = UserInfo20 {
                usri20_name: p.push_wstr(&user.name),
                usri20_full_name: p.push_wstr(&user.full_name),
                usri20_comment: p.push_wstr(&user.comment),
                usri20_flags: user.flags,
                usri20_user_id: user.rid,
            };
            std::ptr::write_unaligned(p.base() as *mut UserInfo20, info);
            Ok(p.base())
        }
        23 => {
            let hdr = std::mem::size_of::<UserInfo23>();
            let sid = make_user_sid(user.rid);
            let total = hdr
                + wstr_bytes(&user.name)
                + wstr_bytes(&user.full_name)
                + wstr_bytes(&user.comment)
                + sid.len();
            let mut p = NetBufPacker::alloc(total, hdr)?;
            let info = UserInfo23 {
                usri23_name: p.push_wstr(&user.name),
                usri23_full_name: p.push_wstr(&user.full_name),
                usri23_comment: p.push_wstr(&user.comment),
                usri23_flags: user.flags,
                usri23_user_sid: p.push_bytes(&sid),
            };
            std::ptr::write_unaligned(p.base() as *mut UserInfo23, info);
            Ok(p.base())
        }
        _ => Err(ERROR_INVALID_LEVEL),
    }
}

pub unsafe extern "win64" fn NetUserGetInfo(
    servername: LPCWSTR,
    username: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    if username.is_null() || bufptr.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(bufptr, std::ptr::null_mut());
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    let uname = read_wide_z(username, DEFAULT_MAX_STR_LEN);
    let Some(user) = find_user(&uname) else {
        return NERR_USER_NOT_FOUND;
    };
    match build_user_info_single(&user, level) {
        Ok(ptr) => {
            std::ptr::write_unaligned(bufptr, ptr);
            NERR_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn NetUserEnum(
    servername: LPCWSTR,
    level: DWORD,
    filter: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resume_handle: *mut DWORD,
) -> DWORD {
    if bufptr.is_null() || entriesread.is_null() || totalentries.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(bufptr, std::ptr::null_mut());
    std::ptr::write_unaligned(entriesread, 0);
    std::ptr::write_unaligned(totalentries, 0);

    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }

    let users: Vec<UserRecord> = all_local_users()
        .into_iter()
        .filter(|u| {
            if filter == 0 || (filter & FILTER_NORMAL_ACCOUNT) != 0 {
                (u.flags & UF_NORMAL_ACCOUNT) != 0
            } else {
                false
            }
        })
        .collect();

    let start = if !resume_handle.is_null() {
        std::ptr::read_unaligned(resume_handle) as usize
    } else {
        0
    };
    let slice = if start < users.len() { &users[start..] } else { &[] };
    std::ptr::write_unaligned(totalentries, slice.len() as DWORD);

    let item_size = match level {
        0 => std::mem::size_of::<UserInfo0>(),
        1 => std::mem::size_of::<UserInfo1>(),
        2 => std::mem::size_of::<UserInfo2>(),
        3 => std::mem::size_of::<UserInfo3>(),
        10 => std::mem::size_of::<UserInfo10>(),
        11 => std::mem::size_of::<UserInfo11>(),
        20 => std::mem::size_of::<UserInfo20>(),
        _ => return ERROR_INVALID_LEVEL,
    };

    if slice.is_empty() {
        if !resume_handle.is_null() {
            std::ptr::write_unaligned(resume_handle, 0);
        }
        return NERR_SUCCESS;
    }

    let entry_bytes = |u: &UserRecord| -> usize {
        match level {
            0 => item_size + wstr_bytes(&u.name),
            1 => {
                item_size
                    + wstr_bytes(&u.name)
                    + wstr_bytes("")
                    + wstr_bytes(&u.home_dir)
                    + wstr_bytes(&u.comment)
                    + wstr_bytes(&u.script_path)
            }
            2 | 3 => {
                let logon = format!("\\\\{}", host_computer_name());
                item_size
                    + wstr_bytes(&u.name)
                    + wstr_bytes("")
                    + wstr_bytes(&u.home_dir)
                    + wstr_bytes(&u.comment)
                    + wstr_bytes(&u.script_path)
                    + wstr_bytes(&u.full_name)
                    + wstr_bytes(&u.usr_comment)
                    + wstr_bytes("")
                    + wstr_bytes("")
                    + wstr_bytes(&logon)
                    + if level == 3 { wstr_bytes("") * 2 } else { 0 }
            }
            10 => {
                item_size
                    + wstr_bytes(&u.name)
                    + wstr_bytes(&u.comment)
                    + wstr_bytes(&u.usr_comment)
                    + wstr_bytes(&u.full_name)
            }
            11 => {
                let logon = format!("\\\\{}", host_computer_name());
                item_size
                    + wstr_bytes(&u.name)
                    + wstr_bytes(&u.comment)
                    + wstr_bytes(&u.usr_comment)
                    + wstr_bytes(&u.full_name)
                    + wstr_bytes(&u.home_dir)
                    + wstr_bytes("")
                    + wstr_bytes(&logon)
                    + wstr_bytes("")
            }
            20 => {
                item_size
                    + wstr_bytes(&u.name)
                    + wstr_bytes(&u.full_name)
                    + wstr_bytes(&u.comment)
            }
            _ => 0,
        }
    };

    let mut fit = 0usize;
    let mut total_bytes = 0usize;
    for u in slice {
        let eb = entry_bytes(u);
        if prefmaxlen != MAX_PREFERRED_LENGTH && total_bytes + eb > prefmaxlen as usize {
            break;
        }
        total_bytes += eb;
        fit += 1;
    }

    if fit == 0 {
        return ERROR_MORE_DATA;
    }

    let hdr_bytes = fit * item_size;
    let mut p = match NetBufPacker::alloc(total_bytes, hdr_bytes) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let logon = format!("\\\\{}", host_computer_name());

    for (i, u) in slice[..fit].iter().enumerate() {
        match level {
            0 => {
                let info = UserInfo0 { usri0_name: p.push_wstr(&u.name) };
                std::ptr::write_unaligned((p.base() as *mut UserInfo0).add(i), info);
            }
            1 => {
                let info = UserInfo1 {
                    usri1_name: p.push_wstr(&u.name),
                    usri1_password: p.push_wstr(""),
                    usri1_password_age: u.password_age,
                    usri1_priv: u.priv_level,
                    usri1_home_dir: p.push_wstr(&u.home_dir),
                    usri1_comment: p.push_wstr(&u.comment),
                    usri1_flags: u.flags,
                    usri1_script_path: p.push_wstr(&u.script_path),
                };
                std::ptr::write_unaligned((p.base() as *mut UserInfo1).add(i), info);
            }
            2 | 3 => {
                let base = UserInfo2 {
                    usri2_name: p.push_wstr(&u.name),
                    usri2_password: p.push_wstr(""),
                    usri2_password_age: u.password_age,
                    usri2_priv: u.priv_level,
                    usri2_home_dir: p.push_wstr(&u.home_dir),
                    usri2_comment: p.push_wstr(&u.comment),
                    usri2_flags: u.flags,
                    usri2_script_path: p.push_wstr(&u.script_path),
                    usri2_auth_flags: 0,
                    usri2_full_name: p.push_wstr(&u.full_name),
                    usri2_usr_comment: p.push_wstr(&u.usr_comment),
                    usri2_parms: p.push_wstr(""),
                    usri2_workstations: p.push_wstr(""),
                    usri2_last_logon: 0,
                    usri2_last_logoff: 0,
                    usri2_acct_expires: u32::MAX,
                    usri2_max_storage: u32::MAX,
                    usri2_units_per_week: 168,
                    usri2_logon_hours: std::ptr::null_mut(),
                    usri2_bad_pw_count: 0,
                    usri2_num_logons: 1,
                    usri2_logon_server: p.push_wstr(&logon),
                    usri2_country_code: 0,
                    usri2_code_page: 0,
                };
                if level == 2 {
                    std::ptr::write_unaligned((p.base() as *mut UserInfo2).add(i), base);
                } else {
                    let info3 = UserInfo3 {
                        base,
                        usri3_user_id: u.rid,
                        usri3_primary_group_id: DOMAIN_GROUP_RID_USERS,
                        usri3_profile: p.push_wstr(""),
                        usri3_home_dir_drive: p.push_wstr(""),
                        usri3_password_expired: 0,
                    };
                    std::ptr::write_unaligned((p.base() as *mut UserInfo3).add(i), info3);
                }
            }
            10 => {
                let info = UserInfo10 {
                    usri10_name: p.push_wstr(&u.name),
                    usri10_comment: p.push_wstr(&u.comment),
                    usri10_usr_comment: p.push_wstr(&u.usr_comment),
                    usri10_full_name: p.push_wstr(&u.full_name),
                };
                std::ptr::write_unaligned((p.base() as *mut UserInfo10).add(i), info);
            }
            11 => {
                let info = UserInfo11 {
                    usri11_name: p.push_wstr(&u.name),
                    usri11_comment: p.push_wstr(&u.comment),
                    usri11_usr_comment: p.push_wstr(&u.usr_comment),
                    usri11_full_name: p.push_wstr(&u.full_name),
                    usri11_priv: u.priv_level,
                    usri11_auth_flags: 0,
                    usri11_password_age: u.password_age,
                    usri11_home_dir: p.push_wstr(&u.home_dir),
                    usri11_parms: p.push_wstr(""),
                    usri11_last_logon: 0,
                    usri11_last_logoff: 0,
                    usri11_bad_pw_count: 0,
                    usri11_num_logons: 1,
                    usri11_logon_server: p.push_wstr(&logon),
                    usri11_country_code: 0,
                    usri11_workstations: p.push_wstr(""),
                    usri11_max_storage: u32::MAX,
                    usri11_units_per_week: 168,
                    usri11_logon_hours: std::ptr::null_mut(),
                    usri11_code_page: 0,
                };
                std::ptr::write_unaligned((p.base() as *mut UserInfo11).add(i), info);
            }
            20 => {
                let info = UserInfo20 {
                    usri20_name: p.push_wstr(&u.name),
                    usri20_full_name: p.push_wstr(&u.full_name),
                    usri20_comment: p.push_wstr(&u.comment),
                    usri20_flags: u.flags,
                    usri20_user_id: u.rid,
                };
                std::ptr::write_unaligned((p.base() as *mut UserInfo20).add(i), info);
            }
            _ => {}
        }
    }

    std::ptr::write_unaligned(bufptr, p.base());
    std::ptr::write_unaligned(entriesread, fit as DWORD);
    if fit < slice.len() {
        if !resume_handle.is_null() {
            std::ptr::write_unaligned(resume_handle, (start + fit) as DWORD);
        }
        ERROR_MORE_DATA
    } else {
        if !resume_handle.is_null() {
            std::ptr::write_unaligned(resume_handle, 0);
        }
        NERR_SUCCESS
    }
}

pub unsafe extern "win64" fn NetUserAdd(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *const u8,
    parm_err: *mut DWORD,
) -> DWORD {
    if !parm_err.is_null() {
        std::ptr::write_unaligned(parm_err, 0);
    }
    if bufptr.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    if !matches!(level, 1..=4) {
        return ERROR_INVALID_LEVEL;
    }
    let ui = std::ptr::read_unaligned(bufptr as *const UserInfo1);
    if ui.usri1_name.is_null() {
        return NERR_BAD_USERNAME;
    }
    let name = read_wide_z(ui.usri1_name, DEFAULT_MAX_STR_LEN);
    if name.is_empty() || name.len() > LM20_UNLEN {
        return NERR_BAD_USERNAME;
    }
    let password = if ui.usri1_password.is_null() {
        String::new()
    } else {
        let pw = read_wide_z(ui.usri1_password, DEFAULT_MAX_STR_LEN);
        if pw.len() > PWLEN {
            return NERR_PASSWORD_TOO_SHORT;
        }
        pw
    };
    let home_dir = if ui.usri1_home_dir.is_null() {
        String::new()
    } else {
        read_wide_z(ui.usri1_home_dir, DEFAULT_MAX_STR_LEN)
    };
    let comment = if ui.usri1_comment.is_null() {
        String::new()
    } else {
        read_wide_z(ui.usri1_comment, DEFAULT_MAX_STR_LEN)
    };
    let script_path = if ui.usri1_script_path.is_null() {
        String::new()
    } else {
        read_wide_z(ui.usri1_script_path, DEFAULT_MAX_STR_LEN)
    };

    let mut state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
    if state
        .added_users
        .iter()
        .any(|u| u.name.eq_ignore_ascii_case(&name))
    {
        return NERR_USER_EXISTS;
    }
    let next_rid = 2000 + state.added_users.len() as DWORD;
    state.added_users.push(UserRecord {
        name,
        password,
        full_name: String::new(),
        comment,
        usr_comment: String::new(),
        home_dir,
        script_path,
        priv_level: ui.usri1_priv,
        flags: if ui.usri1_flags == 0 {
            UF_NORMAL_ACCOUNT | UF_SCRIPT
        } else {
            ui.usri1_flags
        },
        password_age: ui.usri1_password_age,
        rid: next_rid,
    });
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetUserDel(servername: LPCWSTR, username: LPCWSTR) -> DWORD {
    if username.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    let name = read_wide_z(username, DEFAULT_MAX_STR_LEN);
    let mut state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(pos) = state
        .added_users
        .iter()
        .position(|u| u.name.eq_ignore_ascii_case(&name))
    else {
        return NERR_USER_NOT_FOUND;
    };
    state.added_users.remove(pos);
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetUserChangePassword(
    _domainname: LPCWSTR,
    username: LPCWSTR,
    oldpassword: LPCWSTR,
    newpassword: LPCWSTR,
) -> DWORD {
    if username.is_null() || oldpassword.is_null() || newpassword.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let name = read_wide_z(username, DEFAULT_MAX_STR_LEN);
    let old_pw = read_wide_z(oldpassword, DEFAULT_MAX_STR_LEN);
    let new_pw = read_wide_z(newpassword, DEFAULT_MAX_STR_LEN);
    let mut state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(user) = state
        .added_users
        .iter_mut()
        .find(|u| u.name.eq_ignore_ascii_case(&name))
    else {
        return NERR_USER_NOT_FOUND;
    };
    if user.password != old_pw {
        return ERROR_INVALID_PASSWORD;
    }
    if new_pw.len() > PWLEN {
        return ERROR_PASSWORD_RESTRICTION;
    }
    user.password = new_pw;
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetUserGetGroups(
    servername: LPCWSTR,
    username: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
) -> DWORD {
    if username.is_null() || bufptr.is_null() || entriesread.is_null() || totalentries.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(bufptr, std::ptr::null_mut());
    std::ptr::write_unaligned(entriesread, 0);
    std::ptr::write_unaligned(totalentries, 0);
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    if level != 0 {
        return ERROR_INVALID_LEVEL;
    }
    let uname = read_wide_z(username, DEFAULT_MAX_STR_LEN);
    if find_user(&uname).is_none() {
        return NERR_USER_NOT_FOUND;
    }
    let gname = "None";
    let hdr = std::mem::size_of::<LocalGroupUsersInfo0>();
    let total = hdr + wstr_bytes(gname);
    std::ptr::write_unaligned(totalentries, 1);
    if prefmaxlen != MAX_PREFERRED_LENGTH && (prefmaxlen as usize) < total {
        return ERROR_MORE_DATA;
    }
    let mut p = match NetBufPacker::alloc(total, hdr) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let s = p.push_wstr(gname);
    std::ptr::write_unaligned(
        p.base() as *mut LocalGroupUsersInfo0,
        LocalGroupUsersInfo0 { lgrui0_name: s },
    );
    std::ptr::write_unaligned(bufptr, p.base());
    std::ptr::write_unaligned(entriesread, 1);
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetUserGetLocalGroups(
    servername: LPCWSTR,
    username: LPCWSTR,
    level: DWORD,
    _flags: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
) -> DWORD {
    if username.is_null() || bufptr.is_null() || entriesread.is_null() || totalentries.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(bufptr, std::ptr::null_mut());
    std::ptr::write_unaligned(entriesread, 0);
    std::ptr::write_unaligned(totalentries, 0);
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    if level != 0 {
        return ERROR_INVALID_LEVEL;
    }
    let uname = read_wide_z(username, DEFAULT_MAX_STR_LEN);
    if find_user(&uname).is_none() {
        return NERR_USER_NOT_FOUND;
    }
    let gname = "Administrators";
    let hdr = std::mem::size_of::<LocalGroupUsersInfo0>();
    let total = hdr + wstr_bytes(gname);
    std::ptr::write_unaligned(totalentries, 1);
    if prefmaxlen != MAX_PREFERRED_LENGTH && (prefmaxlen as usize) < total {
        return ERROR_MORE_DATA;
    }
    let mut p = match NetBufPacker::alloc(total, hdr) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let s = p.push_wstr(gname);
    std::ptr::write_unaligned(
        p.base() as *mut LocalGroupUsersInfo0,
        LocalGroupUsersInfo0 { lgrui0_name: s },
    );
    std::ptr::write_unaligned(bufptr, p.base());
    std::ptr::write_unaligned(entriesread, 1);
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetUserModalsGet(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    if bufptr.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(bufptr, std::ptr::null_mut());
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    match level {
        2 => {
            let domain = host_computer_name();
            let sid = make_domain_sid();
            let hdr = std::mem::size_of::<UserModalsInfo2>();
            let total = hdr + sid.len() + wstr_bytes(&domain);
            let mut p = match NetBufPacker::alloc(total, hdr) {
                Ok(p) => p,
                Err(e) => return e,
            };
            let sid_ptr = p.push_bytes(&sid);
            let dom_ptr = p.push_wstr(&domain);
            std::ptr::write_unaligned(
                p.base() as *mut UserModalsInfo2,
                UserModalsInfo2 {
                    usrmod2_domain_name: dom_ptr,
                    usrmod2_domain_id: sid_ptr,
                },
            );
            std::ptr::write_unaligned(bufptr, p.base());
            NERR_SUCCESS
        }
        0 | 1 | 3 => NERR_INTERNAL_ERROR,
        _ => ERROR_INVALID_LEVEL,
    }
}

// ---------------------------------------------------------------------------
// Join / Workstation / Server APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NetGetJoinInformation(
    server: LPCWSTR,
    name_buffer: *mut LPWSTR,
    buffer_type: *mut u32,
) -> DWORD {
    if name_buffer.is_null() || buffer_type.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match validate_servername(server) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    let bytes = wstr_bytes(DEFAULT_WORKGROUP);
    let mut raw: LPVOID = std::ptr::null_mut();
    let st = NetApiBufferAllocate(bytes as DWORD, &mut raw);
    if st != NERR_SUCCESS {
        return st;
    }
    write_wide_z(raw as *mut u16, bytes / 2, DEFAULT_WORKGROUP);
    std::ptr::write_unaligned(name_buffer, raw as LPWSTR);
    std::ptr::write_unaligned(buffer_type, NET_SETUP_WORKGROUP_NAME);
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetWkstaGetInfo(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    if bufptr.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(bufptr, std::ptr::null_mut());
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return ERROR_INVALID_LEVEL,
        Err(e) => return e,
    }
    let comp = host_computer_name();
    let langroup = DEFAULT_WORKGROUP;
    let lanroot = "C:\\Windows";
    match level {
        100 | 101 | 102 => {
            let hdr = std::mem::size_of::<WkstaInfo102>();
            let total = hdr + wstr_bytes(&comp) + wstr_bytes(langroup) + wstr_bytes(lanroot);
            let mut p = match NetBufPacker::alloc(total, hdr) {
                Ok(p) => p,
                Err(e) => return e,
            };
            let info = WkstaInfo102 {
                wki102_platform_id: PLATFORM_ID_NT,
                wki102_computername: p.push_wstr(&comp),
                wki102_langroup: p.push_wstr(langroup),
                wki102_ver_major: WIN_VER_MAJOR,
                wki102_ver_minor: WIN_VER_MINOR,
                wki102_lanroot: p.push_wstr(lanroot),
                wki102_logged_on_users: 1,
            };
            std::ptr::write_unaligned(p.base() as *mut WkstaInfo102, info);
            std::ptr::write_unaligned(bufptr, p.base());
            NERR_SUCCESS
        }
        _ => ERROR_INVALID_LEVEL,
    }
}

pub unsafe extern "win64" fn NetWkstaUserGetInfo(
    reserved: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    if !reserved.is_null() || bufptr.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(bufptr, std::ptr::null_mut());
    let user = current_posix_user();
    let comp = host_computer_name();
    match level {
        0 => {
            let hdr = std::mem::size_of::<WkstaUserInfo0>();
            let total = hdr + wstr_bytes(&user.name);
            let mut p = match NetBufPacker::alloc(total, hdr) {
                Ok(p) => p,
                Err(e) => return e,
            };
            let info = WkstaUserInfo0 {
                wkui0_username: p.push_wstr(&user.name),
            };
            std::ptr::write_unaligned(p.base() as *mut WkstaUserInfo0, info);
            std::ptr::write_unaligned(bufptr, p.base());
            NERR_SUCCESS
        }
        1 => {
            let hdr = std::mem::size_of::<WkstaUserInfo1>();
            let total =
                hdr + wstr_bytes(&user.name) + wstr_bytes(&comp) + wstr_bytes("") + wstr_bytes(&comp);
            let mut p = match NetBufPacker::alloc(total, hdr) {
                Ok(p) => p,
                Err(e) => return e,
            };
            let info = WkstaUserInfo1 {
                wkui1_username: p.push_wstr(&user.name),
                wkui1_logon_domain: p.push_wstr(&comp),
                wkui1_oth_domains: p.push_wstr(""),
                wkui1_logon_server: p.push_wstr(&comp),
            };
            std::ptr::write_unaligned(p.base() as *mut WkstaUserInfo1, info);
            std::ptr::write_unaligned(bufptr, p.base());
            NERR_SUCCESS
        }
        1101 => {
            let hdr = std::mem::size_of::<WkstaUserInfo1101>();
            let total = hdr + wstr_bytes("");
            let mut p = match NetBufPacker::alloc(total, hdr) {
                Ok(p) => p,
                Err(e) => return e,
            };
            let info = WkstaUserInfo1101 {
                wkui1101_oth_domains: p.push_wstr(""),
            };
            std::ptr::write_unaligned(p.base() as *mut WkstaUserInfo1101, info);
            std::ptr::write_unaligned(bufptr, p.base());
            NERR_SUCCESS
        }
        _ => ERROR_INVALID_LEVEL,
    }
}

pub unsafe extern "win64" fn NetWkstaUserEnum(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resume_handle: *mut DWORD,
) -> DWORD {
    if bufptr.is_null() || entriesread.is_null() || totalentries.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(bufptr, std::ptr::null_mut());
    std::ptr::write_unaligned(entriesread, 0);
    std::ptr::write_unaligned(totalentries, 0);
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    if !resume_handle.is_null() && std::ptr::read_unaligned(resume_handle) > 0 {
        std::ptr::write_unaligned(resume_handle, 0);
        return NERR_SUCCESS;
    }
    if !matches!(level, 0 | 1) {
        return ERROR_INVALID_LEVEL;
    }
    let user = current_posix_user();
    let comp = host_computer_name();
    let total = if level == 0 {
        std::mem::size_of::<WkstaUserInfo0>() + wstr_bytes(&user.name)
    } else {
        std::mem::size_of::<WkstaUserInfo1>()
            + wstr_bytes(&user.name)
            + wstr_bytes(&comp)
            + wstr_bytes("")
            + wstr_bytes(&comp)
    };
    std::ptr::write_unaligned(totalentries, 1);
    if prefmaxlen != MAX_PREFERRED_LENGTH && (prefmaxlen as usize) < total {
        return ERROR_MORE_DATA;
    }
    let st = NetWkstaUserGetInfo(std::ptr::null(), level, bufptr);
    if st == NERR_SUCCESS {
        std::ptr::write_unaligned(entriesread, 1);
        if !resume_handle.is_null() {
            std::ptr::write_unaligned(resume_handle, 0);
        }
    }
    st
}

pub unsafe extern "win64" fn NetServerGetInfo(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    if bufptr.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(bufptr, std::ptr::null_mut());
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return ERROR_INVALID_LEVEL,
        Err(e) => return e,
    }
    let comp = host_computer_name();
    match level {
        100 | 101 => {
            let hdr = std::mem::size_of::<ServerInfo101>();
            let total = hdr + wstr_bytes(&comp) + wstr_bytes("");
            let mut p = match NetBufPacker::alloc(total, hdr) {
                Ok(p) => p,
                Err(e) => return e,
            };
            let info = ServerInfo101 {
                sv101_platform_id: PLATFORM_ID_NT,
                sv101_name: p.push_wstr(&comp),
                sv101_version_major: WIN_VER_MAJOR,
                sv101_version_minor: WIN_VER_MINOR,
                sv101_type: SV_TYPE_WORKSTATION | SV_TYPE_NT,
                sv101_comment: p.push_wstr(""),
            };
            std::ptr::write_unaligned(p.base() as *mut ServerInfo101, info);
            std::ptr::write_unaligned(bufptr, p.base());
            NERR_SUCCESS
        }
        102 => {
            let hdr = std::mem::size_of::<ServerInfo102>();
            let userpath = "C:\\Users";
            let total = hdr + wstr_bytes(&comp) + wstr_bytes("") + wstr_bytes(userpath);
            let mut p = match NetBufPacker::alloc(total, hdr) {
                Ok(p) => p,
                Err(e) => return e,
            };
            let info = ServerInfo102 {
                sv102_platform_id: PLATFORM_ID_NT,
                sv102_name: p.push_wstr(&comp),
                sv102_version_major: WIN_VER_MAJOR,
                sv102_version_minor: WIN_VER_MINOR,
                sv102_type: SV_TYPE_WORKSTATION | SV_TYPE_NT,
                sv102_comment: p.push_wstr(""),
                sv102_users: 20,
                sv102_disc: 15,
                sv102_hidden: 0,
                sv102_announce: 240,
                sv102_anndelta: 3000,
                sv102_licenses: 0,
                sv102_userpath: p.push_wstr(userpath),
            };
            std::ptr::write_unaligned(p.base() as *mut ServerInfo102, info);
            std::ptr::write_unaligned(bufptr, p.base());
            NERR_SUCCESS
        }
        _ => ERROR_INVALID_LEVEL,
    }
}

pub unsafe extern "win64" fn NetpGetComputerName(buffer: *mut LPWSTR) -> DWORD {
    if buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let comp = host_computer_name();
    let bytes = wstr_bytes(&comp);
    let mut raw: LPVOID = std::ptr::null_mut();
    let st = NetApiBufferAllocate(bytes as DWORD, &mut raw);
    if st != NERR_SUCCESS {
        return st;
    }
    write_wide_z(raw as *mut u16, bytes / 2, &comp);
    std::ptr::write_unaligned(buffer, raw as LPWSTR);
    NERR_SUCCESS
}

// ---------------------------------------------------------------------------
// Local Group APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NetLocalGroupEnum(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resumehandle: *mut usize,
) -> DWORD {
    if bufptr.is_null() || entriesread.is_null() || totalentries.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(bufptr, std::ptr::null_mut());
    std::ptr::write_unaligned(entriesread, 0);
    std::ptr::write_unaligned(totalentries, 0);
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    let item_size = match level {
        0 => std::mem::size_of::<LocalGroupInfo0>(),
        1 => std::mem::size_of::<LocalGroupInfo1>(),
        _ => return ERROR_INVALID_LEVEL,
    };

    let groups = all_local_groups();
    let start = if !resumehandle.is_null() {
        std::ptr::read_unaligned(resumehandle)
    } else {
        0
    };
    let slice = if start < groups.len() { &groups[start..] } else { &[] };
    std::ptr::write_unaligned(totalentries, slice.len() as DWORD);
    if slice.is_empty() {
        if !resumehandle.is_null() {
            std::ptr::write_unaligned(resumehandle, 0);
        }
        return NERR_SUCCESS;
    }

    let mut fit = 0usize;
    let mut total_bytes = 0usize;
    for g in slice {
        let eb = if level == 0 {
            item_size + wstr_bytes(&g.name)
        } else {
            item_size + wstr_bytes(&g.name) + wstr_bytes(&g.comment)
        };
        if prefmaxlen != MAX_PREFERRED_LENGTH && total_bytes + eb > prefmaxlen as usize {
            break;
        }
        total_bytes += eb;
        fit += 1;
    }
    if fit == 0 {
        return ERROR_MORE_DATA;
    }

    let mut p = match NetBufPacker::alloc(total_bytes, fit * item_size) {
        Ok(p) => p,
        Err(e) => return e,
    };
    for (i, g) in slice[..fit].iter().enumerate() {
        if level == 0 {
            let info = LocalGroupInfo0 { lgrpi0_name: p.push_wstr(&g.name) };
            std::ptr::write_unaligned((p.base() as *mut LocalGroupInfo0).add(i), info);
        } else {
            let info = LocalGroupInfo1 {
                lgrpi1_name: p.push_wstr(&g.name),
                lgrpi1_comment: p.push_wstr(&g.comment),
            };
            std::ptr::write_unaligned((p.base() as *mut LocalGroupInfo1).add(i), info);
        }
    }

    std::ptr::write_unaligned(bufptr, p.base());
    std::ptr::write_unaligned(entriesread, fit as DWORD);
    if fit < slice.len() {
        if !resumehandle.is_null() {
            std::ptr::write_unaligned(resumehandle, start + fit);
        }
        ERROR_MORE_DATA
    } else {
        if !resumehandle.is_null() {
            std::ptr::write_unaligned(resumehandle, 0);
        }
        NERR_SUCCESS
    }
}

pub unsafe extern "win64" fn NetLocalGroupGetInfo(
    servername: LPCWSTR,
    groupname: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    if groupname.is_null() || bufptr.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(bufptr, std::ptr::null_mut());
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    let name = read_wide_z(groupname, DEFAULT_MAX_STR_LEN);
    let groups = all_local_groups();
    let Some(g) = groups.iter().find(|x| x.name.eq_ignore_ascii_case(&name)) else {
        return NERR_GROUP_NOT_FOUND;
    };
    match level {
        0 => {
            let hdr = std::mem::size_of::<LocalGroupInfo0>();
            let mut p = match NetBufPacker::alloc(hdr + wstr_bytes(&g.name), hdr) {
                Ok(p) => p,
                Err(e) => return e,
            };
            let info = LocalGroupInfo0 { lgrpi0_name: p.push_wstr(&g.name) };
            std::ptr::write_unaligned(p.base() as *mut LocalGroupInfo0, info);
            std::ptr::write_unaligned(bufptr, p.base());
            NERR_SUCCESS
        }
        1 => {
            let hdr = std::mem::size_of::<LocalGroupInfo1>();
            let total = hdr + wstr_bytes(&g.name) + wstr_bytes(&g.comment);
            let mut p = match NetBufPacker::alloc(total, hdr) {
                Ok(p) => p,
                Err(e) => return e,
            };
            let info = LocalGroupInfo1 {
                lgrpi1_name: p.push_wstr(&g.name),
                lgrpi1_comment: p.push_wstr(&g.comment),
            };
            std::ptr::write_unaligned(p.base() as *mut LocalGroupInfo1, info);
            std::ptr::write_unaligned(bufptr, p.base());
            NERR_SUCCESS
        }
        _ => ERROR_INVALID_LEVEL,
    }
}

pub unsafe extern "win64" fn NetLocalGroupAdd(
    servername: LPCWSTR,
    level: DWORD,
    buf: *const u8,
    parm_err: *mut DWORD,
) -> DWORD {
    if !parm_err.is_null() {
        std::ptr::write_unaligned(parm_err, 0);
    }
    if buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    let (name, comment) = match level {
        0 => {
            let info = std::ptr::read_unaligned(buf as *const LocalGroupInfo0);
            if info.lgrpi0_name.is_null() {
                return ERROR_INVALID_PARAMETER;
            }
            (read_wide_z(info.lgrpi0_name, DEFAULT_MAX_STR_LEN), String::new())
        }
        1 => {
            let info = std::ptr::read_unaligned(buf as *const LocalGroupInfo1);
            if info.lgrpi1_name.is_null() {
                return ERROR_INVALID_PARAMETER;
            }
            let c = if info.lgrpi1_comment.is_null() {
                String::new()
            } else {
                read_wide_z(info.lgrpi1_comment, DEFAULT_MAX_STR_LEN)
            };
            (read_wide_z(info.lgrpi1_name, DEFAULT_MAX_STR_LEN), c)
        }
        _ => return ERROR_INVALID_LEVEL,
    };
    let mut state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
    if state
        .added_groups
        .iter()
        .any(|g| g.name.eq_ignore_ascii_case(&name))
    {
        return NERR_GROUP_EXISTS;
    }
    state.added_groups.push(LocalGroupRecord { name, comment });
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetLocalGroupDel(servername: LPCWSTR, groupname: LPCWSTR) -> DWORD {
    if groupname.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    let name = read_wide_z(groupname, DEFAULT_MAX_STR_LEN);
    let mut state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(pos) = state
        .added_groups
        .iter()
        .position(|g| g.name.eq_ignore_ascii_case(&name))
    else {
        return NERR_GROUP_NOT_FOUND;
    };
    state.added_groups.remove(pos);
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetLocalGroupGetMembers(
    servername: LPCWSTR,
    localgroupname: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resumehandle: *mut usize,
) -> DWORD {
    if localgroupname.is_null() || bufptr.is_null() || entriesread.is_null() || totalentries.is_null()
    {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(bufptr, std::ptr::null_mut());
    std::ptr::write_unaligned(entriesread, 0);
    std::ptr::write_unaligned(totalentries, 0);
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    if !resumehandle.is_null() {
        std::ptr::write_unaligned(resumehandle, 0);
    }
    if level == 3 {
        let user = current_posix_user();
        let dom_user = format!("{}\\{}", host_computer_name(), user.name);
        let hdr = std::mem::size_of::<LocalGroupMembersInfo3>();
        let total = hdr + wstr_bytes(&dom_user);
        std::ptr::write_unaligned(totalentries, 1);
        if prefmaxlen != MAX_PREFERRED_LENGTH && (prefmaxlen as usize) < total {
            return ERROR_MORE_DATA;
        }
        let mut p = match NetBufPacker::alloc(total, hdr) {
            Ok(p) => p,
            Err(e) => return e,
        };
        let info = LocalGroupMembersInfo3 {
            lgrmi3_domainandname: p.push_wstr(&dom_user),
        };
        std::ptr::write_unaligned(p.base() as *mut LocalGroupMembersInfo3, info);
        std::ptr::write_unaligned(bufptr, p.base());
        std::ptr::write_unaligned(entriesread, 1);
        return NERR_SUCCESS;
    }
    if matches!(level, 0..=2) {
        return NERR_SUCCESS;
    }
    ERROR_INVALID_LEVEL
}

// ---------------------------------------------------------------------------
// Share APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NetShareEnum(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resume_handle: *mut DWORD,
) -> DWORD {
    if bufptr.is_null() || entriesread.is_null() || totalentries.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(bufptr, std::ptr::null_mut());
    std::ptr::write_unaligned(entriesread, 0);
    std::ptr::write_unaligned(totalentries, 0);
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    let item_size = match level {
        0 => std::mem::size_of::<ShareInfo0>(),
        1 => std::mem::size_of::<ShareInfo1>(),
        2 => std::mem::size_of::<ShareInfo2>(),
        502 => std::mem::size_of::<ShareInfo502>(),
        _ => return ERROR_INVALID_LEVEL,
    };

    let shares = sam_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .shares
        .clone();
    let start = if !resume_handle.is_null() {
        std::ptr::read_unaligned(resume_handle) as usize
    } else {
        0
    };
    let slice = if start < shares.len() { &shares[start..] } else { &[] };
    std::ptr::write_unaligned(totalentries, slice.len() as DWORD);
    if slice.is_empty() {
        if !resume_handle.is_null() {
            std::ptr::write_unaligned(resume_handle, 0);
        }
        return NERR_SUCCESS;
    }

    let entry_bytes = |s: &ShareRecord| -> usize {
        match level {
            0 => item_size + wstr_bytes(&s.netname),
            1 => item_size + wstr_bytes(&s.netname) + wstr_bytes(&s.remark),
            2 | 502 => {
                item_size
                    + wstr_bytes(&s.netname)
                    + wstr_bytes(&s.remark)
                    + wstr_bytes(&s.path)
                    + wstr_bytes(&s.passwd)
            }
            _ => 0,
        }
    };

    let mut fit = 0usize;
    let mut total_bytes = 0usize;
    for s in slice {
        let eb = entry_bytes(s);
        if prefmaxlen != MAX_PREFERRED_LENGTH && total_bytes + eb > prefmaxlen as usize {
            break;
        }
        total_bytes += eb;
        fit += 1;
    }
    if fit == 0 {
        return ERROR_MORE_DATA;
    }

    let mut p = match NetBufPacker::alloc(total_bytes, fit * item_size) {
        Ok(p) => p,
        Err(e) => return e,
    };
    for (i, s) in slice[..fit].iter().enumerate() {
        match level {
            0 => {
                let info = ShareInfo0 { shi0_netname: p.push_wstr(&s.netname) };
                std::ptr::write_unaligned((p.base() as *mut ShareInfo0).add(i), info);
            }
            1 => {
                let info = ShareInfo1 {
                    shi1_netname: p.push_wstr(&s.netname),
                    shi1_type: s.share_type,
                    shi1_remark: p.push_wstr(&s.remark),
                };
                std::ptr::write_unaligned((p.base() as *mut ShareInfo1).add(i), info);
            }
            2 => {
                let info = ShareInfo2 {
                    shi2_netname: p.push_wstr(&s.netname),
                    shi2_type: s.share_type,
                    shi2_remark: p.push_wstr(&s.remark),
                    shi2_permissions: s.permissions,
                    shi2_max_uses: s.max_uses,
                    shi2_current_uses: s.current_uses,
                    shi2_path: p.push_wstr(&s.path),
                    shi2_passwd: p.push_wstr(&s.passwd),
                };
                std::ptr::write_unaligned((p.base() as *mut ShareInfo2).add(i), info);
            }
            502 => {
                let info = ShareInfo502 {
                    shi502_netname: p.push_wstr(&s.netname),
                    shi502_type: s.share_type,
                    shi502_remark: p.push_wstr(&s.remark),
                    shi502_permissions: s.permissions,
                    shi502_max_uses: s.max_uses,
                    shi502_current_uses: s.current_uses,
                    shi502_path: p.push_wstr(&s.path),
                    shi502_passwd: p.push_wstr(&s.passwd),
                    shi502_reserved: 0,
                    shi502_security_descriptor: std::ptr::null_mut(),
                };
                std::ptr::write_unaligned((p.base() as *mut ShareInfo502).add(i), info);
            }
            _ => {}
        }
    }

    std::ptr::write_unaligned(bufptr, p.base());
    std::ptr::write_unaligned(entriesread, fit as DWORD);
    if fit < slice.len() {
        if !resume_handle.is_null() {
            std::ptr::write_unaligned(resume_handle, (start + fit) as DWORD);
        }
        ERROR_MORE_DATA
    } else {
        if !resume_handle.is_null() {
            std::ptr::write_unaligned(resume_handle, 0);
        }
        NERR_SUCCESS
    }
}

pub unsafe extern "win64" fn NetShareGetInfo(
    servername: LPCWSTR,
    netname: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    if netname.is_null() || bufptr.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(bufptr, std::ptr::null_mut());
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    let target = read_wide_z(netname, DEFAULT_MAX_STR_LEN);
    let share = {
        let state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
        state
            .shares
            .iter()
            .find(|s| s.netname.eq_ignore_ascii_case(&target))
            .cloned()
    };
    let Some(s) = share else {
        return NERR_NET_NAME_NOT_FOUND;
    };
    match level {
        0 => {
            let hdr = std::mem::size_of::<ShareInfo0>();
            let mut p = match NetBufPacker::alloc(hdr + wstr_bytes(&s.netname), hdr) {
                Ok(p) => p,
                Err(e) => return e,
            };
            let info = ShareInfo0 { shi0_netname: p.push_wstr(&s.netname) };
            std::ptr::write_unaligned(p.base() as *mut ShareInfo0, info);
            std::ptr::write_unaligned(bufptr, p.base());
            NERR_SUCCESS
        }
        1 => {
            let hdr = std::mem::size_of::<ShareInfo1>();
            let total = hdr + wstr_bytes(&s.netname) + wstr_bytes(&s.remark);
            let mut p = match NetBufPacker::alloc(total, hdr) {
                Ok(p) => p,
                Err(e) => return e,
            };
            let info = ShareInfo1 {
                shi1_netname: p.push_wstr(&s.netname),
                shi1_type: s.share_type,
                shi1_remark: p.push_wstr(&s.remark),
            };
            std::ptr::write_unaligned(p.base() as *mut ShareInfo1, info);
            std::ptr::write_unaligned(bufptr, p.base());
            NERR_SUCCESS
        }
        2 => {
            let hdr = std::mem::size_of::<ShareInfo2>();
            let total = hdr
                + wstr_bytes(&s.netname)
                + wstr_bytes(&s.remark)
                + wstr_bytes(&s.path)
                + wstr_bytes(&s.passwd);
            let mut p = match NetBufPacker::alloc(total, hdr) {
                Ok(p) => p,
                Err(e) => return e,
            };
            let info = ShareInfo2 {
                shi2_netname: p.push_wstr(&s.netname),
                shi2_type: s.share_type,
                shi2_remark: p.push_wstr(&s.remark),
                shi2_permissions: s.permissions,
                shi2_max_uses: s.max_uses,
                shi2_current_uses: s.current_uses,
                shi2_path: p.push_wstr(&s.path),
                shi2_passwd: p.push_wstr(&s.passwd),
            };
            std::ptr::write_unaligned(p.base() as *mut ShareInfo2, info);
            std::ptr::write_unaligned(bufptr, p.base());
            NERR_SUCCESS
        }
        _ => ERROR_INVALID_LEVEL,
    }
}

pub unsafe extern "win64" fn NetShareAdd(
    servername: LPCWSTR,
    level: DWORD,
    buf: *const u8,
    parm_err: *mut DWORD,
) -> DWORD {
    if !parm_err.is_null() {
        std::ptr::write_unaligned(parm_err, 0);
    }
    if buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    if !matches!(level, 2 | 502) {
        return ERROR_INVALID_LEVEL;
    }
    let si = std::ptr::read_unaligned(buf as *const ShareInfo2);
    if si.shi2_netname.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let netname = read_wide_z(si.shi2_netname, DEFAULT_MAX_STR_LEN);
    if netname.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
    if state
        .shares
        .iter()
        .any(|s| s.netname.eq_ignore_ascii_case(&netname))
    {
        return ERROR_ALREADY_EXISTS;
    }
    state.shares.push(ShareRecord {
        netname,
        share_type: si.shi2_type,
        remark: if si.shi2_remark.is_null() {
            String::new()
        } else {
            read_wide_z(si.shi2_remark, DEFAULT_MAX_STR_LEN)
        },
        permissions: si.shi2_permissions,
        max_uses: si.shi2_max_uses,
        current_uses: 0,
        path: if si.shi2_path.is_null() {
            String::new()
        } else {
            read_wide_z(si.shi2_path, DEFAULT_MAX_STR_LEN)
        },
        passwd: if si.shi2_passwd.is_null() {
            String::new()
        } else {
            read_wide_z(si.shi2_passwd, DEFAULT_MAX_STR_LEN)
        },
    });
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetShareDel(
    servername: LPCWSTR,
    netname: LPCWSTR,
    _reserved: DWORD,
) -> DWORD {
    if netname.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    let target = read_wide_z(netname, DEFAULT_MAX_STR_LEN);
    let mut state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(pos) = state
        .shares
        .iter()
        .position(|s| s.netname.eq_ignore_ascii_case(&target))
    else {
        return NERR_NET_NAME_NOT_FOUND;
    };
    state.shares.remove(pos);
    NERR_SUCCESS
}

// ---------------------------------------------------------------------------
// Additional NetAPI32 / Directory / WebDAV / TOD / Display Info APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NetRemoteTOD(servername: LPCWSTR, bufptr: *mut *mut u8) -> DWORD {
    if bufptr.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(bufptr, std::ptr::null_mut());
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return ERROR_NO_BROWSER_SERVERS_FOUND,
        Err(e) => return e,
    }
    let mut ts = libc::timespec { tv_sec: 0, tv_nsec: 0 };
    libc::clock_gettime(libc::CLOCK_REALTIME, &mut ts);
    let mut tm_utc: libc::tm = std::mem::zeroed();
    let mut tm_loc: libc::tm = std::mem::zeroed();
    libc::gmtime_r(&ts.tv_sec, &mut tm_utc);
    libc::localtime_r(&ts.tv_sec, &mut tm_loc);
    // Windows tod_timezone: minutes WEST of UTC (positive west, negative east).
    let tz_mins = -(tm_loc.tm_gmtoff / 60) as LONG;

    let mut raw: LPVOID = std::ptr::null_mut();
    let st = NetApiBufferAllocate(std::mem::size_of::<TimeOfDayInfo>() as DWORD, &mut raw);
    if st != NERR_SUCCESS {
        return st;
    }
    let tod = TimeOfDayInfo {
        tod_elapsedt: ts.tv_sec as DWORD,
        tod_msecs: (ts.tv_nsec / 1_000_000) as DWORD,
        tod_hours: tm_utc.tm_hour as DWORD,
        tod_mins: tm_utc.tm_min as DWORD,
        tod_secs: tm_utc.tm_sec as DWORD,
        tod_hunds: (ts.tv_nsec / 10_000_000) as DWORD,
        tod_timezone: tz_mins,
        tod_tinterval: 310,
        tod_day: tm_utc.tm_mday as DWORD,
        tod_month: (tm_utc.tm_mon + 1) as DWORD,
        tod_year: (tm_utc.tm_year + 1900) as DWORD,
        tod_weekday: tm_utc.tm_wday as DWORD,
    };
    std::ptr::write_unaligned(raw as *mut TimeOfDayInfo, tod);
    std::ptr::write_unaligned(bufptr, raw as *mut u8);
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetQueryDisplayInformation(
    servername: LPCWSTR,
    level: DWORD,
    index: DWORD,
    entries_requested: DWORD,
    _prefmaxlen: DWORD,
    returned_entry_count: *mut DWORD,
    sorted_buffer: *mut LPVOID,
) -> DWORD {
    if returned_entry_count.is_null() || sorted_buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(returned_entry_count, 0);
    std::ptr::write_unaligned(sorted_buffer, std::ptr::null_mut());
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return ERROR_ACCESS_DENIED,
        Err(e) => return e,
    }
    if level != 1 {
        return if matches!(level, 2 | 3) {
            NERR_SUCCESS
        } else {
            ERROR_INVALID_LEVEL
        };
    }
    let mut users = all_local_users();
    for builtin in ["Administrator", "Guest"] {
        if !users.iter().any(|u| u.name.eq_ignore_ascii_case(builtin)) {
            if let Some(u) = lookup_posix_user_by_name(builtin) {
                users.push(u);
            }
        }
    }
    let start = index as usize;
    if start >= users.len() || entries_requested == 0 {
        return NERR_SUCCESS;
    }
    let count = (users.len() - start).min(entries_requested as usize);
    let slice = &users[start..start + count];
    let hdr = count * std::mem::size_of::<NetDisplayUser>();
    let str_bytes: usize = slice
        .iter()
        .map(|u| wstr_bytes(&u.name) + wstr_bytes(&u.comment) + wstr_bytes(&u.full_name))
        .sum();
    let mut p = match NetBufPacker::alloc(hdr + str_bytes, hdr) {
        Ok(p) => p,
        Err(e) => return e,
    };
    for (i, u) in slice.iter().enumerate() {
        let info = NetDisplayUser {
            usri1_name: p.push_wstr(&u.name),
            usri1_comment: p.push_wstr(&u.comment),
            usri1_flags: u.flags,
            usri1_full_name: p.push_wstr(&u.full_name),
            usri1_user_id: u.rid,
            usri1_next_index: (start + i + 1) as DWORD,
        };
        std::ptr::write_unaligned((p.base() as *mut NetDisplayUser).add(i), info);
    }
    std::ptr::write_unaligned(returned_entry_count, count as DWORD);
    std::ptr::write_unaligned(sorted_buffer, p.base() as LPVOID);
    if start + count < users.len() {
        ERROR_MORE_DATA
    } else {
        NERR_SUCCESS
    }
}

pub unsafe extern "win64" fn NetStatisticsGet(
    _server: LPCWSTR,
    service: LPCWSTR,
    level: DWORD,
    _options: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    if service.is_null() || bufptr.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(bufptr, std::ptr::null_mut());
    if level != 0 {
        return ERROR_INVALID_LEVEL;
    }
    let svc = read_wide_z(service, 128);
    let size = if svc.eq_ignore_ascii_case("LanmanWorkstation") {
        184 // sizeof(STAT_WORKSTATION_0)
    } else if svc.eq_ignore_ascii_case("LanmanServer") {
        68 // sizeof(STAT_SERVER_0)
    } else {
        return NERR_INTERNAL_ERROR;
    };
    let mut raw: LPVOID = std::ptr::null_mut();
    let st = NetApiBufferAllocate(size, &mut raw);
    if st != NERR_SUCCESS {
        return st;
    }
    std::ptr::write_bytes(raw as *mut u8, 0, size as usize);
    std::ptr::write_unaligned(bufptr, raw as *mut u8);
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetValidatePasswordPolicy(
    _servername: LPCWSTR,
    _qualifier: LPVOID,
    _validation_type: DWORD,
    _input_arg: LPVOID,
    output_arg: *mut LPVOID,
) -> DWORD {
    if output_arg.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut raw: LPVOID = std::ptr::null_mut();
    let st = NetApiBufferAllocate(std::mem::size_of::<NetValidateOutputArg>() as DWORD, &mut raw);
    if st != NERR_SUCCESS {
        std::ptr::write_unaligned(output_arg, std::ptr::null_mut());
        return st;
    }
    std::ptr::write_bytes(raw as *mut u8, 0, std::mem::size_of::<NetValidateOutputArg>());
    std::ptr::write_unaligned(output_arg, raw);
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetValidatePasswordPolicyFree(output_arg: *mut LPVOID) -> DWORD {
    if output_arg.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let ptr = std::ptr::read_unaligned(output_arg);
    if !ptr.is_null() {
        NetApiBufferFree(ptr);
        std::ptr::write_unaligned(output_arg, std::ptr::null_mut());
    }
    NERR_SUCCESS
}

pub unsafe extern "win64" fn DsRoleGetPrimaryDomainInformation(
    server: LPCWSTR,
    info_level: u32,
    buffer: *mut *mut u8,
) -> DWORD {
    if buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(buffer, std::ptr::null_mut());
    match validate_servername(server) {
        Ok(true) => {}
        Ok(false) => return ERROR_BAD_NETPATH,
        Err(e) => return e,
    }
    if info_level != DSROLE_PRIMARY_DOMAIN_INFO_BASIC_LEVEL {
        return ERROR_INVALID_PARAMETER;
    }
    let hdr = std::mem::size_of::<DsRolePrimaryDomainInfoBasic>();
    let total = hdr + wstr_bytes(DEFAULT_WORKGROUP);
    let mut p = match NetBufPacker::alloc(total, hdr) {
        Ok(p) => p,
        Err(e) => return e,
    };
    let wg = p.push_wstr(DEFAULT_WORKGROUP);
    let info = DsRolePrimaryDomainInfoBasic {
        machine_role: DSROLE_ROLE_STANDALONE_WORKSTATION,
        flags: 0,
        domain_name_flat: wg,
        domain_name_dns: std::ptr::null_mut(),
        domain_forest_name: std::ptr::null_mut(),
        domain_guid: GUID { data1: 0, data2: 0, data3: 0, data4: [0; 8] },
    };
    std::ptr::write_unaligned(p.base() as *mut DsRolePrimaryDomainInfoBasic, info);
    std::ptr::write_unaligned(buffer, p.base());
    NERR_SUCCESS
}

pub unsafe extern "win64" fn DsRoleFreeMemory(buffer: LPVOID) {
    NetApiBufferFree(buffer);
}

pub unsafe extern "win64" fn NetGetDCName(
    _servername: LPCWSTR,
    _domainname: LPCWSTR,
    bufptr: *mut *mut u8,
) -> DWORD {
    if !bufptr.is_null() {
        std::ptr::write_unaligned(bufptr, std::ptr::null_mut());
    }
    NERR_DC_NOT_FOUND
}

pub unsafe extern "win64" fn NetGetAnyDCName(
    _servername: LPCWSTR,
    _domainname: LPCWSTR,
    bufptr: *mut *mut u8,
) -> DWORD {
    if !bufptr.is_null() {
        std::ptr::write_unaligned(bufptr, std::ptr::null_mut());
    }
    ERROR_NO_SUCH_DOMAIN
}

pub unsafe extern "win64" fn DsGetDcNameW(
    _computer: LPCWSTR,
    _domain: LPCWSTR,
    _domain_guid: *const GUID,
    _site: LPCWSTR,
    _flags: DWORD,
    dc_info: *mut *mut u8,
) -> DWORD {
    if dc_info.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(dc_info, std::ptr::null_mut());
    ERROR_NO_SUCH_DOMAIN
}

pub unsafe extern "win64" fn DsGetDcNameA(
    _computer: LPCSTR,
    _domain: LPCSTR,
    _domain_guid: *const GUID,
    _site: LPCSTR,
    _flags: DWORD,
    dc_info: *mut *mut u8,
) -> DWORD {
    if dc_info.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(dc_info, std::ptr::null_mut());
    ERROR_NO_SUCH_DOMAIN
}

pub unsafe extern "win64" fn DsEnumerateDomainTrustsW(
    _server: LPCWSTR,
    _flags: DWORD,
    domains: *mut LPVOID,
    count: *mut DWORD,
) -> DWORD {
    if !domains.is_null() {
        std::ptr::write_unaligned(domains, std::ptr::null_mut());
    }
    if !count.is_null() {
        std::ptr::write_unaligned(count, 0);
    }
    ERROR_NO_LOGON_SERVERS
}

pub unsafe extern "win64" fn DsEnumerateDomainTrustsA(
    _server: LPCSTR,
    _flags: DWORD,
    domains: *mut LPVOID,
    count: *mut DWORD,
) -> DWORD {
    if !domains.is_null() {
        std::ptr::write_unaligned(domains, std::ptr::null_mut());
    }
    if !count.is_null() {
        std::ptr::write_unaligned(count, 0);
    }
    ERROR_NO_LOGON_SERVERS
}

pub unsafe extern "win64" fn NetGetAadJoinInformation(
    _tenant_id: LPCWSTR,
    join_info: *mut LPVOID,
) -> HRESULT {
    if join_info.is_null() {
        return crate::types::E_INVALIDARG;
    }
    std::ptr::write_unaligned(join_info, std::ptr::null_mut());
    // Not joined to Azure AD: S_OK with NULL *join_info is the documented standalone result.
    crate::types::S_OK
}

pub unsafe extern "win64" fn NetFreeAadJoinInformation(join_info: LPVOID) {
    if !join_info.is_null() {
        NetApiBufferFree(join_info);
    }
}

pub unsafe extern "win64" fn NetServerEnum(
    _servername: LPCWSTR,
    _level: DWORD,
    bufptr: *mut *mut u8,
    _prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    _servertype: DWORD,
    _domain: LPCWSTR,
    _resume_handle: *mut DWORD,
) -> DWORD {
    if !bufptr.is_null() {
        std::ptr::write_unaligned(bufptr, std::ptr::null_mut());
    }
    if !entriesread.is_null() {
        std::ptr::write_unaligned(entriesread, 0);
    }
    if !totalentries.is_null() {
        std::ptr::write_unaligned(totalentries, 0);
    }
    ERROR_NO_BROWSER_SERVERS_FOUND
}

pub unsafe extern "win64" fn NetServerEnumEx(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    servertype: DWORD,
    domain: LPCWSTR,
    _first_name: LPCWSTR,
) -> DWORD {
    NetServerEnum(
        servername,
        level,
        bufptr,
        prefmaxlen,
        entriesread,
        totalentries,
        servertype,
        domain,
        std::ptr::null_mut(),
    )
}

pub unsafe extern "win64" fn NetSessionEnum(
    _servername: LPCWSTR,
    _unc_client: LPCWSTR,
    _username: LPCWSTR,
    _level: DWORD,
    bufptr: *mut *mut u8,
    _prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    _resume_handle: *mut DWORD,
) -> DWORD {
    if !bufptr.is_null() {
        std::ptr::write_unaligned(bufptr, std::ptr::null_mut());
    }
    if !entriesread.is_null() {
        std::ptr::write_unaligned(entriesread, 0);
    }
    if !totalentries.is_null() {
        std::ptr::write_unaligned(totalentries, 0);
    }
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetGroupEnum(
    _servername: LPCWSTR,
    _level: DWORD,
    bufptr: *mut *mut u8,
    _prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    _resume_handle: *mut DWORD,
) -> DWORD {
    if !bufptr.is_null() {
        std::ptr::write_unaligned(bufptr, std::ptr::null_mut());
    }
    if !entriesread.is_null() {
        std::ptr::write_unaligned(entriesread, 0);
    }
    if !totalentries.is_null() {
        std::ptr::write_unaligned(totalentries, 0);
    }
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetUseEnum(
    _server: LPCWSTR,
    _level: DWORD,
    bufptr: *mut *mut u8,
    _prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    _resume_handle: *mut DWORD,
) -> DWORD {
    if !bufptr.is_null() {
        std::ptr::write_unaligned(bufptr, std::ptr::null_mut());
    }
    if !entriesread.is_null() {
        std::ptr::write_unaligned(entriesread, 0);
    }
    if !totalentries.is_null() {
        std::ptr::write_unaligned(totalentries, 0);
    }
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn NetUseGetInfo(
    _server: LPCWSTR,
    _name: LPCWSTR,
    _level: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    if !bufptr.is_null() {
        std::ptr::write_unaligned(bufptr, std::ptr::null_mut());
    }
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn NetWkstaTransportEnum(
    _servername: LPCWSTR,
    _level: DWORD,
    bufptr: *mut *mut u8,
    _prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    _resume_handle: *mut DWORD,
) -> DWORD {
    if !bufptr.is_null() {
        std::ptr::write_unaligned(bufptr, std::ptr::null_mut());
    }
    if !entriesread.is_null() {
        std::ptr::write_unaligned(entriesread, 0);
    }
    if !totalentries.is_null() {
        std::ptr::write_unaligned(totalentries, 0);
    }
    ERROR_NOT_SUPPORTED
}

pub unsafe extern "win64" fn DavGetHTTPFromUNCPath(
    unc_path: LPCWSTR,
    buf: LPWSTR,
    buflen: *mut DWORD,
) -> DWORD {
    if unc_path.is_null() || buflen.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let s = read_wide_z(unc_path, DEFAULT_MAX_STR_LEN);
    let Some(rest) = s.strip_prefix("\\\\") else {
        return ERROR_INVALID_PARAMETER;
    };
    if rest.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let (host_part, path_part) = match rest.find(['\\', '/']) {
        Some(idx) => (&rest[..idx], &rest[idx + 1..]),
        None => (rest, ""),
    };
    let mut parts = host_part.split('@');
    let server = parts.next().unwrap_or("");
    if server.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let mut ssl = false;
    let mut port: Option<u16> = None;
    for tag in parts {
        if tag.eq_ignore_ascii_case("SSL") {
            ssl = true;
        } else if let Ok(p) = tag.parse::<u16>() {
            if p == 0 {
                return ERROR_INVALID_PARAMETER;
            }
            port = Some(p);
        } else {
            return ERROR_INVALID_PARAMETER;
        }
    }
    let mut out = String::from(if ssl { "https://" } else { "http://" });
    out.push_str(server);
    if let Some(p) = port {
        let is_default = (ssl && p == 443) || (!ssl && p == 80);
        if !is_default {
            out.push(':');
            out.push_str(&p.to_string());
        }
    }
    let clean_path = path_part.trim_end_matches(['\\', '/']);
    if !clean_path.is_empty() {
        out.push('/');
        for ch in clean_path.chars() {
            out.push(if ch == '\\' { '/' } else { ch });
        }
    }
    let needed = (out.encode_utf16().count() + 1) as DWORD;
    let avail = std::ptr::read_unaligned(buflen);
    std::ptr::write_unaligned(buflen, needed);
    if buf.is_null() || avail < needed {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    write_wide_z(buf, needed as usize, &out);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn DavGetUNCFromHTTPPath(
    http_path: LPCWSTR,
    buf: LPWSTR,
    buflen: *mut DWORD,
) -> DWORD {
    if http_path.is_null() || buflen.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let s = read_wide_z(http_path, DEFAULT_MAX_STR_LEN);
    let (ssl, rest) = if let Some(r) = s.strip_prefix("http://") {
        (false, r)
    } else if let Some(r) = s.strip_prefix("https://") {
        (true, r)
    } else if s.get(..7).is_some_and(|p| p.eq_ignore_ascii_case("http://")) {
        (false, &s[7..])
    } else if s.get(..8).is_some_and(|p| p.eq_ignore_ascii_case("https://")) {
        (true, &s[8..])
    } else {
        return ERROR_INVALID_PARAMETER;
    };
    let (host_port, raw_path) = match rest.find('/') {
        Some(idx) => (&rest[..idx], &rest[idx..]),
        None => (rest, ""),
    };
    if raw_path.contains("//") {
        return ERROR_BAD_NET_NAME;
    }
    let (server, port_str) = match host_port.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (host_port, None),
    };
    if server.is_empty() {
        return ERROR_BAD_NET_NAME;
    }
    let mut out = format!("\\\\{server}");
    if ssl {
        out.push_str("@SSL");
    }
    if let Some(p) = port_str {
        let is_default = (!ssl && p == "80") || (ssl && p == "443");
        if !p.is_empty() && !is_default {
            out.push('@');
            out.push_str(p);
        }
    }
    out.push_str("\\DavWWWRoot");
    let clean_path = raw_path.trim_end_matches('/');
    for ch in clean_path.chars() {
        out.push(if ch == '/' { '\\' } else { ch });
    }
    let needed = (out.encode_utf16().count() + 1) as DWORD;
    let avail = std::ptr::read_unaligned(buflen);
    std::ptr::write_unaligned(buflen, needed);
    if buf.is_null() || avail < needed {
        return ERROR_INSUFFICIENT_BUFFER;
    }
    write_wide_z(buf, needed as usize, &out);
    ERROR_SUCCESS
}

/// Win64 `NCB` layout (`nb30.h`, `_WIN64`).
#[repr(C)]
#[derive(Clone, Copy)]
pub struct Ncb {
    pub ncb_command: u8,
    pub ncb_retcode: u8,
    pub ncb_lsn: u8,
    pub ncb_num: u8,
    pub ncb_buffer: *mut u8,
    pub ncb_length: u16,
    pub ncb_callname: [u8; 16],
    pub ncb_name: [u8; 16],
    pub ncb_rto: u8,
    pub ncb_sto: u8,
    pub ncb_post: usize,
    pub ncb_lana_num: u8,
    pub ncb_cmd_cplt: u8,
    pub ncb_reserve: [u8; 18],
    pub ncb_event: LPVOID,
}

pub unsafe extern "win64" fn Netbios(pncb: *mut u8) -> u8 {
    // NRC_BRIDGE (0x23) when NetBIOS transport is unavailable.
    if pncb.is_null() {
        return 0x03; // NRC_ILLCMD
    }
    // Win64 NCB layout: ncb_retcode@1, ncb_cmd_cplt@65.
    std::ptr::write_unaligned(pncb.add(std::mem::offset_of!(Ncb, ncb_retcode)), 0x23);
    std::ptr::write_unaligned(pncb.add(std::mem::offset_of!(Ncb, ncb_cmd_cplt)), 0x23);
    0x23
}

// Wine 12.0-rc2 dlls/netapi32/netapi32.spec forwards this directly to ntdll.
pub unsafe extern "win64" fn NetpInitOemString(dest: *mut crate::ntdll::ANSI_STRING, source: LPCSTR) {
    crate::ntdll::RtlInitAnsiString(dest, source)
}

// Adapted from Wine 12.0-rc2 dlls/netapi32/netbios.c and include/{nb30,lmerr}.h.
// Copyright (c) 2003 Juan Lang, LGPL-2.1-or-later.
pub unsafe extern "win64" fn NetpNetBiosStatusToApiStatus(nb_status: DWORD) -> DWORD {
    match nb_status {
        0x00 => NERR_SUCCESS,
        0x09 => NERR_BASE + 5,            // NRC_NORES -> NERR_NoNetworkResource
        0x0d => NERR_BASE + 176,          // NRC_DUPNAME -> NERR_AlreadyExists
        0x0e => NERR_BASE + 177,          // NRC_NAMTFUL -> NERR_TooManyNames
        0x0f => NERR_BASE + 198,          // NRC_ACTSES -> NERR_DeleteLater
        0x12 => 51,                       // NRC_REMTFUL -> ERROR_REM_NOT_LIST
        0x14 => NERR_BASE + 173,          // NRC_NOCALL -> NERR_NameNotFound
        0x15 | 0x17 => ERROR_INVALID_PARAMETER,
        0x16 | 0x19 => NERR_BASE + 197,   // NRC_INUSE / NRC_NAMCONF -> NERR_DuplicateName
        _ => NERR_BASE + 36,              // NERR_NetworkError
    }
}

// Keep unused-import guard clean.
#[allow(dead_code)]
fn _keep_cvoid_ref(_: *mut c_void, _: BOOL) -> BOOL {
    TRUE
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;

    #[test]
    fn netbios_status_mapping_uses_the_full_dword() {
        unsafe {
            for (status, expected) in [
                (0, 0), (9, 2105), (13, 2276), (14, 2277), (15, 2298), (18, 51), (20, 2273),
                (21, 87), (22, 2297), (23, 87), (25, 2297), (0x100, 2136), (u32::MAX, 2136),
            ] {
                assert_eq!(NetpNetBiosStatusToApiStatus(status), expected, "{status:#x}");
            }
        }
    }

    #[test]
    fn oem_initializer_borrows_the_input_and_accepts_unaligned_descriptors() {
        unsafe {
            let mut storage = [0xa5u8; 18];
            let out = storage.as_mut_ptr().add(1).cast::<crate::ntdll::ANSI_STRING>();
            let src = b"adapter\0";
            NetpInitOemString(out, src.as_ptr());
            let header = out.read_unaligned();
            assert_eq!((header.len, header.max), (7, 8));
            assert_eq!(header.buf.cast_const(), src.as_ptr());
            NetpInitOemString(out, std::ptr::null());
            let empty = out.read_unaligned();
            assert_eq!((empty.len, empty.max), (0, 0));
            assert!(empty.buf.is_null());
            assert_eq!((storage[0], storage[17]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn buffer_alloc_size_realloc_free() {
        unsafe {
            let mut ptr: LPVOID = std::ptr::null_mut();
            assert_eq!(NetApiBufferAllocate(128, &mut ptr), NERR_SUCCESS);
            assert!(!ptr.is_null());

            let mut sz: DWORD = 0;
            assert_eq!(NetApiBufferSize(ptr, &mut sz), NERR_SUCCESS);
            assert_eq!(sz, 128);

            let mut ptr2: LPVOID = std::ptr::null_mut();
            assert_eq!(NetApiBufferReallocate(ptr, 512, &mut ptr2), NERR_SUCCESS);
            assert!(!ptr2.is_null());
            assert_eq!(NetApiBufferSize(ptr2, &mut sz), NERR_SUCCESS);
            assert_eq!(sz, 512);

            let mut ptr3: LPVOID = 0x1usize as LPVOID;
            assert_eq!(NetApiBufferReallocate(ptr2, 0, &mut ptr3), NERR_SUCCESS);
            assert!(ptr3.is_null());

            assert_eq!(NetApiBufferFree(std::ptr::null_mut()), NERR_SUCCESS);
            assert_eq!(NetApiBufferSize(std::ptr::null_mut(), &mut sz), ERROR_INVALID_PARAMETER);
        }
    }

    #[test]
    fn wksta_server_join_and_user_info_queries() {
        unsafe {
            // NetGetJoinInformation
            let mut join_name: LPWSTR = std::ptr::null_mut();
            let mut join_type: u32 = 0;
            assert_eq!(NetGetJoinInformation(std::ptr::null(), &mut join_name, &mut join_type), NERR_SUCCESS);
            assert_eq!(join_type, NET_SETUP_WORKGROUP_NAME);
            assert_eq!(read_wide_z(join_name, 64), "WORKGROUP");
            assert_eq!(NetApiBufferFree(join_name as LPVOID), NERR_SUCCESS);

            // NetWkstaGetInfo level 102
            let mut wk_ptr: *mut u8 = std::ptr::null_mut();
            assert_eq!(NetWkstaGetInfo(std::ptr::null(), 102, &mut wk_ptr), NERR_SUCCESS);
            let wk = std::ptr::read_unaligned(wk_ptr as *const WkstaInfo102);
            assert_eq!(wk.wki102_platform_id, PLATFORM_ID_NT);
            assert_eq!(wk.wki102_ver_major, 10);
            assert_eq!(wk.wki102_logged_on_users, 1);
            assert!(!read_wide_z(wk.wki102_computername, 128).is_empty());
            assert_eq!(read_wide_z(wk.wki102_langroup, 128), "WORKGROUP");
            assert_eq!(NetApiBufferFree(wk_ptr as LPVOID), NERR_SUCCESS);
            assert_eq!(NetWkstaGetInfo(std::ptr::null(), 999, &mut wk_ptr), ERROR_INVALID_LEVEL);

            // NetWkstaUserGetInfo level 0 & 1
            let mut wu_ptr: *mut u8 = std::ptr::null_mut();
            assert_eq!(NetWkstaUserGetInfo(std::ptr::null(), 1, &mut wu_ptr), NERR_SUCCESS);
            let wu = std::ptr::read_unaligned(wu_ptr as *const WkstaUserInfo1);
            let cur_user = read_wide_z(wu.wkui1_username, 128);
            assert!(!cur_user.is_empty());
            assert!(!read_wide_z(wu.wkui1_logon_domain, 128).is_empty());
            assert_eq!(NetApiBufferFree(wu_ptr as LPVOID), NERR_SUCCESS);

            // NetServerGetInfo level 101
            let mut srv_ptr: *mut u8 = std::ptr::null_mut();
            assert_eq!(NetServerGetInfo(std::ptr::null(), 101, &mut srv_ptr), NERR_SUCCESS);
            let srv = std::ptr::read_unaligned(srv_ptr as *const ServerInfo101);
            assert_eq!(srv.sv101_platform_id, PLATFORM_ID_NT);
            assert_ne!(srv.sv101_type & SV_TYPE_NT, 0);
            assert_eq!(NetApiBufferFree(srv_ptr as LPVOID), NERR_SUCCESS);

            // NetUserGetInfo levels 0, 1, 4, 10, 20, 23 for current user
            let cur_user_w = to_wide_z(&cur_user);
            for lvl in [0u32, 1, 2, 3, 4, 10, 11, 20, 23] {
                let mut u_ptr: *mut u8 = std::ptr::null_mut();
                assert_eq!(
                    NetUserGetInfo(std::ptr::null(), cur_user_w.as_ptr(), lvl, &mut u_ptr),
                    NERR_SUCCESS,
                    "level {lvl} failed"
                );
                assert!(!u_ptr.is_null());
                let name_ptr = std::ptr::read_unaligned(u_ptr as *const LPWSTR);
                assert_eq!(read_wide_z(name_ptr, 128), cur_user);
                assert_eq!(NetApiBufferFree(u_ptr as LPVOID), NERR_SUCCESS);
            }

            // Unknown user returns NERR_USER_NOT_FOUND
            let ghost_w = to_wide_z("__nonexistent_port_user_xyz__");
            let mut ghost_ptr: *mut u8 = std::ptr::null_mut();
            assert_eq!(NetUserGetInfo(std::ptr::null(), ghost_w.as_ptr(), 0, &mut ghost_ptr), NERR_USER_NOT_FOUND);
        }
    }

    #[test]
    fn user_localgroup_share_enum_and_crud() {
        unsafe {
            // NetUserEnum level 20
            let mut buf: *mut u8 = std::ptr::null_mut();
            let (mut read, mut total) = (0u32, 0u32);
            assert_eq!(
                NetUserEnum(std::ptr::null(), 20, FILTER_NORMAL_ACCOUNT, &mut buf, MAX_PREFERRED_LENGTH, &mut read, &mut total, std::ptr::null_mut()),
                NERR_SUCCESS
            );
            assert!(read >= 1 && read == total);
            let u20 = std::ptr::read_unaligned(buf as *const UserInfo20);
            assert!(!read_wide_z(u20.usri20_name, 128).is_empty());
            NetApiBufferFree(buf as LPVOID);

            // NetLocalGroupEnum level 1
            assert_eq!(
                NetLocalGroupEnum(std::ptr::null(), 1, &mut buf, MAX_PREFERRED_LENGTH, &mut read, &mut total, std::ptr::null_mut()),
                NERR_SUCCESS
            );
            assert!(read >= 3);
            let lg1 = std::ptr::read_unaligned(buf as *const LocalGroupInfo1);
            assert_eq!(read_wide_z(lg1.lgrpi1_name, 128), "Administrators");
            NetApiBufferFree(buf as LPVOID);

            // NetShareEnum level 2 + NetShareAdd / NetShareGetInfo / NetShareDel
            assert_eq!(
                NetShareEnum(std::ptr::null(), 2, &mut buf, MAX_PREFERRED_LENGTH, &mut read, &mut total, std::ptr::null_mut()),
                NERR_SUCCESS
            );
            assert!(read >= 2);
            let sh = std::ptr::read_unaligned(buf as *const ShareInfo2);
            assert_eq!(read_wide_z(sh.shi2_netname, 64), "IPC$");
            NetApiBufferFree(buf as LPVOID);

            let share_name = to_wide_z("TestShare");
            let share_path = to_wide_z("C:\\Temp");
            let share_rem = to_wide_z("Unit test share");
            let add_info = ShareInfo2 {
                shi2_netname: share_name.as_ptr() as LPWSTR,
                shi2_type: STYPE_DISKTREE,
                shi2_remark: share_rem.as_ptr() as LPWSTR,
                shi2_permissions: 0,
                shi2_max_uses: SHI_USES_UNLIMITED,
                shi2_current_uses: 0,
                shi2_path: share_path.as_ptr() as LPWSTR,
                shi2_passwd: std::ptr::null_mut(),
            };
            assert_eq!(NetShareAdd(std::ptr::null(), 2, &add_info as *const _ as *const u8, std::ptr::null_mut()), NERR_SUCCESS);
            let mut got_share: *mut u8 = std::ptr::null_mut();
            assert_eq!(NetShareGetInfo(std::ptr::null(), share_name.as_ptr(), 1, &mut got_share), NERR_SUCCESS);
            let s1 = std::ptr::read_unaligned(got_share as *const ShareInfo1);
            assert_eq!(read_wide_z(s1.shi1_remark, 128), "Unit test share");
            NetApiBufferFree(got_share as LPVOID);
            assert_eq!(NetShareDel(std::ptr::null(), share_name.as_ptr(), 0), NERR_SUCCESS);
            assert_eq!(NetShareDel(std::ptr::null(), share_name.as_ptr(), 0), NERR_NET_NAME_NOT_FOUND);

            // NetRemoteTOD + WebDAV path helpers + DsRole
            let mut tod_ptr: *mut u8 = std::ptr::null_mut();
            assert_eq!(NetRemoteTOD(std::ptr::null(), &mut tod_ptr), NERR_SUCCESS);
            let tod = std::ptr::read_unaligned(tod_ptr as *const TimeOfDayInfo);
            assert!(tod.tod_year >= 2024);
            NetApiBufferFree(tod_ptr as LPVOID);

            let unc = to_wide_z("\\\\files.example.com@SSL@8443\\docs\\a.txt");
            let mut out_w = [0u16; 128];
            let mut out_len = out_w.len() as DWORD;
            assert_eq!(DavGetHTTPFromUNCPath(unc.as_ptr(), out_w.as_mut_ptr(), &mut out_len), ERROR_SUCCESS);
            assert_eq!(read_wide_z(out_w.as_ptr(), 128), "https://files.example.com:8443/docs/a.txt");

            let http = to_wide_z("https://files.example.com:8443/docs/a.txt");
            out_len = out_w.len() as DWORD;
            assert_eq!(DavGetUNCFromHTTPPath(http.as_ptr(), out_w.as_mut_ptr(), &mut out_len), ERROR_SUCCESS);
            assert_eq!(read_wide_z(out_w.as_ptr(), 128), "\\\\files.example.com@SSL@8443\\DavWWWRoot\\docs\\a.txt");

            let mut ds_ptr: *mut u8 = std::ptr::null_mut();
            assert_eq!(DsRoleGetPrimaryDomainInformation(std::ptr::null(), 1, &mut ds_ptr), NERR_SUCCESS);
            let ds = std::ptr::read_unaligned(ds_ptr as *const DsRolePrimaryDomainInfoBasic);
            assert_eq!(ds.machine_role, DSROLE_ROLE_STANDALONE_WORKSTATION);
            assert_eq!(read_wide_z(ds.domain_name_flat, 64), "WORKGROUP");
            DsRoleFreeMemory(ds_ptr as LPVOID);
        }
    }

    #[test]
    fn netbios_win64_ncb_layout_and_offsets() {
        use std::mem::{offset_of, size_of};
        assert_eq!(size_of::<Ncb>(), 96);
        assert_eq!(offset_of!(Ncb, ncb_retcode), 1);
        assert_eq!(offset_of!(Ncb, ncb_buffer), 8);
        assert_eq!(offset_of!(Ncb, ncb_name), 34);
        assert_eq!(offset_of!(Ncb, ncb_post), 56);
        assert_eq!(offset_of!(Ncb, ncb_cmd_cplt), 65);
        assert_eq!(offset_of!(Ncb, ncb_event), 88);

        unsafe {
            let mut ncb = std::mem::zeroed::<Ncb>();
            ncb.ncb_name = *b"TESTNAME0123456Z";
            assert_eq!(Netbios((&mut ncb as *mut Ncb).cast()), 0x23);
            assert_eq!(ncb.ncb_retcode, 0x23);
            assert_eq!(ncb.ncb_cmd_cplt, 0x23);
            assert_eq!(ncb.ncb_name[15], b'Z');
        }
    }

    #[test]
    fn dav_get_unc_from_http_path_non_ascii_does_not_panic() {
        unsafe {
            let mut out_w = [0u16; 128];

            // Multi-byte UTF-8 where byte offsets 7 and 8 land inside UTF-8 code points
            // (3-byte CJK chars: boundaries at 0, 3, 6, 9, 12, 15).
            let cjk = to_wide_z("あいうえお");
            let mut out_len = out_w.len() as DWORD;
            assert_eq!(
                DavGetUNCFromHTTPPath(cjk.as_ptr(), out_w.as_mut_ptr(), &mut out_len),
                ERROR_INVALID_PARAMETER
            );

            // 2-byte UTF-8 chars where byte offset 7 lands mid-char (boundaries at 0, 2, 4, 6, 8, 10).
            let latin = to_wide_z("ééééé");
            out_len = out_w.len() as DWORD;
            assert_eq!(
                DavGetUNCFromHTTPPath(latin.as_ptr(), out_w.as_mut_ptr(), &mut out_len),
                ERROR_INVALID_PARAMETER
            );

            // Mixed-case ASCII scheme with non-ASCII path still succeeds cleanly.
            let mixed_http = to_wide_z("HTTP://files.example.com/café/日本語.txt");
            out_len = out_w.len() as DWORD;
            assert_eq!(
                DavGetUNCFromHTTPPath(mixed_http.as_ptr(), out_w.as_mut_ptr(), &mut out_len),
                ERROR_SUCCESS
            );
            assert_eq!(
                read_wide_z(out_w.as_ptr(), 128),
                "\\\\files.example.com\\DavWWWRoot\\café\\日本語.txt"
            );

            let mixed_https = to_wide_z("HTTPS://files.example.com:8443/日本語/a.txt");
            out_len = out_w.len() as DWORD;
            assert_eq!(
                DavGetUNCFromHTTPPath(mixed_https.as_ptr(), out_w.as_mut_ptr(), &mut out_len),
                ERROR_SUCCESS
            );
            assert_eq!(
                read_wide_z(out_w.as_ptr(), 128),
                "\\\\files.example.com@SSL@8443\\DavWWWRoot\\日本語\\a.txt"
            );
        }
    }
}
