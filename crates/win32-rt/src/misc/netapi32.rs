// Ported from Wine 11.23 dlls/netapi32/, dlls/netutils/, dlls/wkscli/ (LGPL-2.1-or-later)
// Additional contracts and tests adapted from Wine 12.0-rc2
// dlls/netapi32/{netapi32.c,netapi32.spec,tests/apibuf.c,tests/access.c,tests/ds.c},
// dlls/netutils/{main.c,netutils.spec} and include/{lmaccess,lmshare,lmerr}.h.
// Copyright (c) 2001 Mike McCormack, 2002 Andriy Palamarchuk, 2003 Juan Lang,
// 2005-2006 Paul Vriens, 2006 Robert Reif, 2013 Hans Leidekker for CodeWeavers,
// 2020 Dmitry Timoshkov and the Wine project authors. LGPL-2.1-or-later.
//! Windows LAN Manager and NetAPI32 services for the guest. User, group and
//! membership queries share samlib's in-process account domain and aliases.
//! NetAPI-owned records and shares are local to the running process.

use crate::strings::{read_wide_z, write_wide_z, DEFAULT_MAX_STR_LEN};
use crate::types::{
    err::*, BOOL, DWORD, FILETIME, GUID, HRESULT, LONG, LPCSTR, LPCWSTR, LPSTR, LPVOID, LPWSTR,
};
use std::sync::{Mutex, OnceLock};

mod accounts;
pub use super::netutils::NetpIsRemote;
// @exports NetpIsRemote
// @exports NetGroupAdd NetGroupDel NetGroupSetInfo NetGroupAddUser NetGroupDelUser NetGroupSetUsers NetUserSetGroups
pub use accounts::groups::{
    NetGroupAdd, NetGroupAddUser, NetGroupDel, NetGroupDelUser, NetGroupSetInfo,
    NetGroupSetUsers, NetUserSetGroups,
};
// @exports NetLocalGroupAddMember NetLocalGroupAddMembers NetLocalGroupDelMember NetLocalGroupDelMembers NetLocalGroupSetMembers
pub use accounts::membership::{
    NetLocalGroupAddMember, NetLocalGroupAddMembers, NetLocalGroupDelMember,
    NetLocalGroupDelMembers, NetLocalGroupSetMembers,
};
pub(super) mod aliases;
mod config;
// @exports NetServerSetInfo NetWkstaSetInfo NetWkstaUserSetInfo
pub use config::{NetServerSetInfo, NetWkstaSetInfo, NetWkstaUserSetInfo};
mod dav;
mod dav_callbacks;
// @exports DavRegisterAuthCallback DavUnregisterAuthCallback
pub use dav_callbacks::{DavRegisterAuthCallback, DavUnregisterAuthCallback};
mod debug_output;
mod svc_local;
// @exports NetpAssertFailed
pub use svc_local::NetpAssertFailed;
// @exports NetpDbgDisplayServerInfo NetpDbgPrint NetpHexDump
pub use debug_output::{NetpDbgDisplayServerInfo, NetpDbgPrint, NetpHexDump};
mod dfs_more;
// @exports I_NetDfsCreateExitPoint I_NetDfsCreateLocalPartition I_NetDfsDeleteExitPoint
// @exports I_NetDfsDeleteLocalPartition I_NetDfsFixLocalVolume I_NetDfsGetVersion
// @exports I_NetDfsModifyPrefix I_NetDfsSetLocalVolumeState NetDfsManagerGetConfigInfo
pub use dfs_more::{
    I_NetDfsCreateExitPoint, I_NetDfsCreateLocalPartition, I_NetDfsDeleteExitPoint,
    I_NetDfsDeleteLocalPartition, I_NetDfsFixLocalVolume, I_NetDfsGetVersion,
    I_NetDfsModifyPrefix, I_NetDfsSetLocalVolumeState, NetDfsManagerGetConfigInfo,
};
mod dfs;
mod legacy_log;
// @exports I_NetServerSetServiceBits I_NetServerSetServiceBitsEx
// @exports NetAlertRaise NetAlertRaiseEx NetAuditClear NetAuditRead NetAuditWrite
// @exports NetErrorLogClear NetErrorLogRead NetErrorLogWrite NetMessageBufferSend
// @exports NetServiceControl NetServiceInstall
pub use legacy_log::{
    I_NetServerSetServiceBits, I_NetServerSetServiceBitsEx, NetAlertRaise, NetAlertRaiseEx,
    NetAuditClear, NetAuditRead, NetAuditWrite, NetErrorLogClear, NetErrorLogRead,
    NetErrorLogWrite, NetMessageBufferSend, NetServiceControl, NetServiceInstall,
};
// @exports NetDfsAdd NetDfsEnum NetDfsGetInfo NetDfsMove NetDfsRemove NetDfsRename NetDfsSetInfo
pub use dfs::{
    NetDfsAdd, NetDfsEnum, NetDfsGetInfo, NetDfsMove, NetDfsRemove, NetDfsRename, NetDfsSetInfo,
};
mod directory;
mod site124;
pub use site124::{DsValidateSubnetName, DsValidateSubnetNameA, DsValidateSubnetNameW};
// @exports DsValidateSubnetName DsValidateSubnetNameA DsValidateSubnetNameW
// @exports DsGetDcOpenA DsGetDcOpenW DsGetDcNext DsGetDcNextA DsGetDcNextW DsGetDcClose DsGetDcCloseW
// @exports DsGetSiteNameA DsGetSiteNameW I_BrowserQueryEmulatedDomains I_BrowserSetNetlogonState I_BrowserResetNetlogonState
pub use directory::{
    DsGetDcCloseW, DsGetDcCloseW as DsGetDcClose, DsGetDcNextA, DsGetDcNextW,
    DsGetDcNextW as DsGetDcNext, DsGetDcOpenA, DsGetDcOpenW, DsGetSiteNameA, DsGetSiteNameW,
    I_BrowserQueryEmulatedDomains, I_BrowserResetNetlogonState, I_BrowserSetNetlogonState,
};
mod forest_trust;
// @exports DsMergeForestTrustInformationW
pub use forest_trust::DsMergeForestTrustInformationW;
pub(super) mod helpers;
// @exports I_NetListTraverse NetpCopyStringToBuffer NetpPackString NetpNtStatusToApiStatus NetpApiStatusToNtStatus
// @exports NetpLocalTimeZoneOffset NetpGetDomainName NetpAllocConfigName NetpStringToNetBiosName
// @exports NetpSmbCheck NetpLogonPutUnicodeString
pub use helpers::{
    NetpAllocConfigName, NetpApiStatusToNtStatus, NetpCopyStringToBuffer, NetpGetDomainName,
    NetpLocalTimeZoneOffset, NetpLogonPutUnicodeString, NetpNtStatusToApiStatus, NetpPackString, NetpSmbCheck, NetpStringToNetBiosName,
    NetpwListTraverse as I_NetListTraverse,
};
mod paths;
mod netbios_helpers;
// @exports NetpNetBiosReset NetpNetBiosGetAdapterNumbers NetpNetBiosAddName NetpNetBiosDelName
// @exports NetpNetBiosCall NetpNetBiosReceive NetpNetBiosSend NetpNetBiosHangup
pub use netbios_helpers::{
    NetpNetBiosReset, NetpNetBiosGetAdapterNumbers, NetpNetBiosAddName, NetpNetBiosDelName,
    NetpNetBiosCall, NetpNetBiosReceive, NetpNetBiosSend, NetpNetBiosHangup,
};
mod security_helpers;
// @exports NetpCreateSecurityObject NetpAccessCheck NetpGetFileSecurity NetpSetFileSecurity
// @exports NetpGetPrivilege NetpReleasePrivilege
pub use security_helpers::{
    NetpCreateSecurityObject, NetpAccessCheck, NetpGetFileSecurity, NetpSetFileSecurity,
    NetpGetPrivilege, NetpReleasePrivilege,
};
pub(super) mod lists;
pub(super) mod browser_stats;
// @exports I_BrowserQueryOtherDomains I_BrowserQueryStatistics I_BrowserResetStatistics
// @exports I_BrowserServerEnum NetBrowserStatisticsGet
pub use browser_stats::{
    I_BrowserQueryOtherDomains, I_BrowserQueryStatistics, I_BrowserResetStatistics,
    I_BrowserServerEnum, NetBrowserStatisticsGet,
};
// @exports I_NetListCanonicalize
pub use lists::I_NetListCanonicalize;
mod names;
// @exports NetpwNameCanonicalize I_NetNameCanonicalize
pub use names::{I_NetNameCanonicalize, NetpwNameCanonicalize};
mod netconfig;
// @exports NetpOpenConfigData NetpCloseConfigData NetpGetConfigValue
// @exports NetpGetConfigBool NetpGetConfigDword NetpGetConfigTStrArray
// @exports NetpSetConfigBool NetpSetConfigDword NetpSetConfigTStrArray
// @exports NetpAllocStrFromStr NetpAllocTStrFromString
pub use netconfig::typed::{
    NetpAllocStrFromStr, NetpAllocTStrFromString, NetpCloseConfigData, NetpGetConfigBool,
    NetpGetConfigDword, NetpGetConfigTStrArray, NetpGetConfigValue, NetpOpenConfigData,
    NetpSetConfigBool, NetpSetConfigDword, NetpSetConfigTStrArray,
};
// @exports NetConfigGet NetConfigGetAll NetConfigSet
// @exports NetMessageNameAdd NetMessageNameDel NetMessageNameEnum NetMessageNameGetInfo
// @exports NetServiceEnum NetServiceGetInfo
pub use netconfig::{
    NetConfigGet, NetConfigGetAll, NetConfigSet, NetMessageNameAdd, NetMessageNameDel,
    NetMessageNameEnum, NetMessageNameGetInfo, NetServiceEnum, NetServiceGetInfo,
};
mod rx_local;
// @exports RxNetAccessAdd RxNetAccessDel RxNetAccessEnum RxNetAccessGetInfo
// @exports RxNetAccessGetUserPerms RxNetAccessSetInfo RxNetServerEnum
pub use rx_local::*;

mod rpl;
// @exports NetRplOpen NetRplClose NetRplGetInfo NetRplSetInfo
// @exports NetRplAdapterAdd NetRplAdapterDel NetRplAdapterEnum
// @exports NetRplVendorAdd NetRplVendorDel NetRplVendorEnum
// @exports NetRplBootAdd NetRplBootDel NetRplBootEnum
// @exports NetRplConfigAdd NetRplConfigDel NetRplConfigEnum
// @exports NetRplProfileAdd NetRplProfileClone NetRplProfileDel NetRplProfileEnum NetRplProfileGetInfo NetRplProfileSetInfo
// @exports NetRplWkstaAdd NetRplWkstaClone NetRplWkstaDel NetRplWkstaEnum NetRplWkstaGetInfo NetRplWkstaSetInfo
pub use rpl::*;
mod replstate;
// @exports NetReplGetInfo NetReplSetInfo NetReplExportDirAdd NetReplExportDirDel NetReplExportDirEnum NetReplExportDirGetInfo NetReplExportDirSetInfo NetReplExportDirLock NetReplExportDirUnlock
// @exports NetReplImportDirAdd NetReplImportDirDel NetReplImportDirEnum NetReplImportDirGetInfo NetReplImportDirLock NetReplImportDirUnlock
pub use replstate::{
    NetReplExportDirAdd, NetReplExportDirDel, NetReplExportDirEnum, NetReplExportDirGetInfo,
    NetReplExportDirLock, NetReplExportDirSetInfo, NetReplExportDirUnlock, NetReplGetInfo,
    NetReplImportDirAdd, NetReplImportDirDel, NetReplImportDirEnum, NetReplImportDirGetInfo,
    NetReplImportDirLock, NetReplImportDirUnlock, NetReplSetInfo,
};
mod schedule;
mod server;
// @exports NetFileEnum NetFileGetInfo NetFileClose NetConnectionEnum NetSessionGetInfo NetSessionDel
pub use server::{NetConnectionEnum, NetFileClose, NetFileEnum, NetFileGetInfo, NetSessionDel, NetSessionGetInfo};
// @exports NetScheduleJobAdd NetScheduleJobDel NetScheduleJobEnum NetScheduleJobGetInfo
pub use schedule::{NetScheduleJobAdd, NetScheduleJobDel, NetScheduleJobEnum, NetScheduleJobGetInfo};
mod shares;
pub(super) mod transports;
// @exports NetServerComputerNameAdd NetServerComputerNameDel NetServerTransportAdd NetServerTransportAddEx NetServerTransportDel NetServerTransportEnum
// @exports NetWkstaTransportAdd NetWkstaTransportDel NetWkstaTransportEnum
pub use transports::{
    NetServerComputerNameAdd, NetServerComputerNameDel, NetServerTransportAdd,
    NetServerTransportAddEx, NetServerTransportDel, NetServerTransportEnum, NetWkstaTransportAdd,
    NetWkstaTransportDel, NetWkstaTransportEnum,
};
mod user_set;
// @exports NetUserSetInfo NetUserModalsSet
pub use user_set::{NetUserModalsSet, NetUserSetInfo};
mod users;
pub(super) mod workstation;
mod uses;
// @exports NetUseAdd NetUseDel NetUseEnum NetUseGetInfo
pub use uses::{NetUseAdd, NetUseDel, NetUseEnum, NetUseGetInfo};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// Wine's netapi32.spec forwards directly to NTDLL. Keep the target's
// pointer-sized descriptor slot intact on Win64.
// @exports NetpDeleteSecurityObject
pub use crate::ntdll::RtlDeleteSecurityObject as NetpDeleteSecurityObject;

// ---------------------------------------------------------------------------
// Constants & error codes (lmcons.h / lmerr.h / lmaccess.h / lmserver.h / lmshare.h)
// ---------------------------------------------------------------------------

pub const NERR_SUCCESS: DWORD = 0;
pub const NERR_BASE: DWORD = 2100;
const NERR_SERVER_NOT_STARTED: DWORD = NERR_BASE + 14;
const NERR_DUPLICATE_SHARE: DWORD = NERR_BASE + 18;
const NERR_BUF_TOO_SMALL: DWORD = NERR_BASE + 23;
const NERR_WKSTA_NOT_STARTED: DWORD = NERR_BASE + 38;
pub const NERR_INTERNAL_ERROR: DWORD = NERR_BASE + 40;
pub const NERR_BAD_USERNAME: DWORD = NERR_BASE + 102;
pub const NERR_GROUP_NOT_FOUND: DWORD = NERR_BASE + 120;
pub const NERR_USER_NOT_FOUND: DWORD = NERR_BASE + 121;
pub const NERR_GROUP_EXISTS: DWORD = NERR_BASE + 123;
pub const NERR_USER_EXISTS: DWORD = NERR_BASE + 124;
pub const NERR_PASSWORD_TOO_SHORT: DWORD = NERR_BASE + 145;
pub const NERR_NET_NAME_NOT_FOUND: DWORD = NERR_BASE + 210;
const NERR_DEVICE_NOT_SHARED: DWORD = NERR_BASE + 211;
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

// Windows OS version reported by win32-rt (Windows 10.0)
const WIN_VER_MAJOR: DWORD = 10;
const WIN_VER_MINOR: DWORD = 0;
const DEFAULT_WORKGROUP: &str = "WORKGROUP";

// One local workgroup name is shared by NetAPI, DS Role and the guest LSA.
// This is workstation metadata only. It cannot add a trusted domain or SID.
static WORKGROUP: Mutex<Option<String>> = Mutex::new(None);

pub(crate) fn workgroup() -> String {
    WORKGROUP.lock().unwrap().clone().unwrap_or_else(|| DEFAULT_WORKGROUP.into())
}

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
pub struct UserInfo24 {
    pub usri24_internet_identity: BOOL,
    pub usri24_flags: DWORD,
    pub usri24_internet_provider_name: LPWSTR,
    pub usri24_internet_principal_name: LPWSTR,
    pub usri24_user_sid: *mut u8,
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
pub struct ShareInfo501 {
    pub shi501_netname: LPWSTR,
    pub shi501_type: DWORD,
    pub shi501_remark: LPWSTR,
    pub shi501_flags: DWORD,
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
pub struct ShareInfo503 {
    pub shi503_netname: LPWSTR,
    pub shi503_type: DWORD,
    pub shi503_remark: LPWSTR,
    pub shi503_permissions: DWORD,
    pub shi503_max_uses: DWORD,
    pub shi503_current_uses: DWORD,
    pub shi503_path: LPWSTR,
    pub shi503_passwd: LPWSTR,
    pub shi503_servername: LPWSTR,
    pub shi503_reserved: DWORD,
    pub shi503_security_descriptor: LPVOID,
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
pub struct UserModalsInfo1 {
    pub usrmod1_role: DWORD,
    pub usrmod1_primary: LPWSTR,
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

pub use crate::misc::dsrole::DsRolePrimaryDomainInfoBasic;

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
    assert!(std::mem::size_of::<UserInfo24>() == 32);
    assert!(std::mem::size_of::<WkstaInfo100>() == 32);
    assert!(std::mem::size_of::<WkstaInfo101>() == 40);
    assert!(std::mem::size_of::<WkstaInfo102>() == 48);
    assert!(std::mem::offset_of!(WkstaInfo101, wki101_lanroot) == 32);
    assert!(std::mem::offset_of!(WkstaInfo102, wki102_logged_on_users) == 40);
    assert!(std::mem::size_of::<UserModalsInfo1>() == 16);
    assert!(std::mem::size_of::<UserModalsInfo2>() == 16);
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
    assert!(std::mem::size_of::<ShareInfo501>() == 32);
    assert!(std::mem::size_of::<ShareInfo502>() == 72);
    assert!(std::mem::size_of::<ShareInfo503>() == 80);
    assert!(std::mem::offset_of!(ShareInfo501, shi501_flags) == 24);
    assert!(std::mem::offset_of!(ShareInfo502, shi502_reserved) == 56);
    assert!(std::mem::offset_of!(ShareInfo503, shi503_servername) == 56);
    assert!(std::mem::offset_of!(ShareInfo503, shi503_security_descriptor) == 72);
    assert!(std::mem::size_of::<TimeOfDayInfo>() == 48);
    assert!(std::mem::size_of::<DsRolePrimaryDomainInfoBasic>() == 48);
};

// ---------------------------------------------------------------------------
// NetAPI records kept separately from the read-only SAM projection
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
    profile: String,
    home_drive: String,
    priv_level: DWORD,
    flags: DWORD,
    password_age: DWORD,
    rid: DWORD,
    primary_group: DWORD,
    groups: Vec<DWORD>,
}

#[derive(Clone, Debug)]
struct LocalGroupRecord {
    name: String,
    comment: String,
    members: Vec<DWORD>,
}

#[derive(Clone, Debug)]
struct ShareRecord {
    guest_created: bool,
    // The server's sticky configuration is scoped to the guest process.
    persistent: bool,
    netname: String,
    share_type: DWORD,
    remark: String,
    max_uses: DWORD,
    current_uses: DWORD,
    path: String,
}

struct SamState {
    next_user_rid: DWORD,
    added_users: Vec<UserRecord>,
    added_groups: Vec<LocalGroupRecord>,
    shares: Vec<ShareRecord>,
}

fn sam_state() -> &'static Mutex<SamState> {
    static SAM: OnceLock<Mutex<SamState>> = OnceLock::new();
    SAM.get_or_init(|| {
        Mutex::new(SamState {
            // Keep guest-only RIDs clear of samlib's ascending account IDs.
            next_user_rid: 0x4000_0000,
            added_users: Vec::new(),
            added_groups: Vec::new(),
            shares: vec![
                ShareRecord {
                    guest_created: false,
                    persistent: false,
                    netname: "IPC$".to_string(),
                    share_type: STYPE_IPC | STYPE_SPECIAL,
                    remark: "Remote IPC".to_string(),
                    max_uses: SHI_USES_UNLIMITED,
                    current_uses: 0,
                    path: String::new(),
                },
                ShareRecord {
                    guest_created: false,
                    persistent: false,
                    netname: "C$".to_string(),
                    share_type: STYPE_DISKTREE | STYPE_SPECIAL,
                    remark: "Default share".to_string(),
                    max_uses: SHI_USES_UNLIMITED,
                    current_uses: 0,
                    path: "C:\\".to_string(),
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

fn local_server_name(input: &str, local: &str) -> Result<bool, DWORD> {
    if input.is_empty() {
        return Ok(true);
    }
    if input.starts_with('\\') && !input.starts_with("\\\\") {
        return Err(ERROR_INVALID_NAME);
    }
    let bare = input.strip_prefix("\\\\").unwrap_or(input);
    if bare.is_empty() || bare.encode_utf16().count() > 260 {
        return Err(ERROR_INVALID_NAME);
    }
    Ok(accounts::compare(bare, local).is_eq()
        || bare.eq_ignore_ascii_case("localhost")
        || bare == "."
        || bare == "127.0.0.1")
}

unsafe fn local_request(server: LPCWSTR) -> Result<(), DWORD> {
    let name = crate::misc::mswsock::storage::string(server.cast(), true)
        .map_err(|_| ERROR_INVALID_NAME)?;
    if local_server_name(&name, &host_computer_name())? {
        Ok(())
    } else {
        Err(NERR_INVALID_COMPUTER)
    }
}

unsafe fn validate_servername(server: LPCWSTR) -> Result<bool, DWORD> {
    if server.is_null() {
        return Ok(true);
    }
    // Allow a UNC prefix and one unit to detect truncation. A bad UTF-16
    // sequence must not match a configured name via replacement characters.
    let raw = crate::strings::read_wide_units_z(server, 2 + 260 + 1);
    let name = String::from_utf16(&raw).map_err(|_| ERROR_INVALID_NAME)?;
    local_server_name(&name, &host_computer_name())
}

/// Helper to pack fixed structs + trailing UTF-16 strings + optional binary blobs
/// into a single `NetApiBufferAllocate` allocation.
struct NetBufPacker {
    base: *mut u8,
    capacity: usize,
    cursor: Option<usize>,
}

impl NetBufPacker {
    unsafe fn alloc(total_bytes: usize, header_bytes: usize) -> Result<Self, DWORD> {
        let mut raw: LPVOID = std::ptr::null_mut();
        if header_bytes > total_bytes {
            return Err(ERROR_INVALID_PARAMETER);
        }
        // NetApiBufferAllocate takes a DWORD. Never zero or pack an untruncated
        // host length after a shorter guest allocation.
        let bytes = DWORD::try_from(total_bytes).map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
        let st = NetApiBufferAllocate(bytes, &mut raw);
        if st != NERR_SUCCESS {
            return Err(st);
        }
        std::ptr::write_bytes(raw as *mut u8, 0, total_bytes);
        Ok(Self {
            base: raw as *mut u8,
            capacity: total_bytes,
            cursor: Some(header_bytes),
        })
    }

    fn base(&self) -> *mut u8 {
        self.base
    }

    // A size/serialization mismatch invalidates the whole allocation. Keep
    // failure latched so later fields cannot publish an incomplete record.
    unsafe fn reserve(&mut self, len: usize) -> Option<*mut u8> {
        let start = self.cursor?;
        self.cursor = start.checked_add(len).filter(|&end| end <= self.capacity);
        self.cursor.map(|_| self.base.add(start))
    }

    unsafe fn push_wstr(&mut self, s: &str) -> LPWSTR {
        let Some(ptr) = self.reserve(wstr_bytes(s)) else {
            return std::ptr::null_mut();
        };
        let ptr = ptr.cast::<u16>();
        for (i, unit) in s.encode_utf16().chain([0]).enumerate() {
            ptr.add(i).write_unaligned(unit);
        }
        ptr
    }

    unsafe fn push_bytes(&mut self, bytes: &[u8]) -> *mut u8 {
        let Some(ptr) = self.reserve(bytes.len()) else {
            return std::ptr::null_mut();
        };
        std::ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
        ptr
    }

    fn finish(mut self) -> Result<*mut u8, DWORD> {
        if self.cursor != Some(self.capacity) {
            return Err(NERR_INTERNAL_ERROR);
        }
        Ok(std::mem::replace(&mut self.base, std::ptr::null_mut()))
    }

    unsafe fn publish(self, out: *mut *mut u8) -> DWORD {
        match self.finish() {
            Ok(base) => {
                out.write_unaligned(base);
                NERR_SUCCESS
            }
            Err(e) => {
                out.write_unaligned(std::ptr::null_mut());
                e
            }
        }
    }
}

// Until finish transfers ownership, the block is private to the serializer.
impl Drop for NetBufPacker {
    fn drop(&mut self) {
        if !self.base.is_null() {
            unsafe { NetApiBufferFree(self.base.cast()) };
        }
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
    std::ptr::write_unaligned(new_buffer, p);
    if p.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetApiBufferSize(buffer: LPVOID, byte_count: *mut DWORD) -> DWORD {
    if buffer.is_null() || byte_count.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let sz = crate::heap::size(buffer)
        .and_then(|size| DWORD::try_from(size).ok())
        .filter(|&size| size != DWORD::MAX)
        .unwrap_or(0);
    std::ptr::write_unaligned(byte_count, sz);
    NERR_SUCCESS
}

// Wine 12 lists these helpers without prototypes. The Win32 MinGW
// netapi32.def entries are all stdcall @4. The corresponding Apress C#
// Programmer's Handbook Netapi32.cs declarations take one string pointer.
// Use the guest RTL's counted OEM conversions (currently UTF-8). Their
// allocated strings use the same process heap as NetApiBufferFree.
pub unsafe extern "win64" fn NetpAllocWStrFromStr(oem: LPCSTR) -> LPWSTR {
    use crate::ntdll::{RtlInitAnsiStringEx, RtlOemStringToUnicodeString, STATUS_SUCCESS};
    let mut input = std::mem::zeroed();
    let mut result = std::mem::zeroed();
    if oem.is_null()
        || RtlInitAnsiStringEx(&mut input, oem) != STATUS_SUCCESS
        || RtlOemStringToUnicodeString(&mut result, &input, 1) != STATUS_SUCCESS
    {
        return std::ptr::null_mut();
    }
    result.buf
}

pub unsafe extern "win64" fn NetpAllocStrFromWStr(unicode: LPCWSTR) -> LPSTR {
    use crate::ntdll::{RtlInitUnicodeStringEx, RtlUnicodeStringToOemString, STATUS_SUCCESS};
    let mut input = std::mem::zeroed();
    let mut result = std::mem::zeroed();
    if unicode.is_null()
        || RtlInitUnicodeStringEx(&mut input, unicode) != STATUS_SUCCESS
        || RtlUnicodeStringToOemString(&mut result, &input, 1) != STATUS_SUCCESS
    {
        return std::ptr::null_mut();
    }
    result.buf
}

pub unsafe extern "win64" fn NetpAllocWStrFromWStr(unicode: LPCWSTR) -> LPWSTR {
    if unicode.is_null() {
        return std::ptr::null_mut();
    }
    let Some(len) = (0..DEFAULT_MAX_STR_LEN).find(|&i| unicode.add(i).read_unaligned() == 0) else {
        return std::ptr::null_mut();
    };
    let Ok(bytes) = DWORD::try_from((len + 1) * 2) else {
        return std::ptr::null_mut();
    };
    let mut raw = std::ptr::null_mut();
    if NetApiBufferAllocate(bytes, &mut raw) != NERR_SUCCESS {
        return std::ptr::null_mut();
    }
    // Copy the original code units including the terminator. An odd guest
    // address and an unpaired surrogate must both survive the duplication.
    std::ptr::copy_nonoverlapping(unicode.cast::<u8>(), raw.cast::<u8>(), bytes as usize);
    raw.cast()
}

// The configuration string array is a REG_MULTI_SZ, ending with an empty
// entry. Do not read a second WCHAR for an empty list.
pub unsafe extern "win64" fn NetpTStrArrayEntryCount(array: LPCWSTR) -> DWORD {
    if array.is_null() {
        return 0;
    }
    let mut count = 0;
    let mut start_of_entry = true;
    for i in 0..DEFAULT_MAX_STR_LEN {
        let nul = array.add(i).read_unaligned() == 0;
        if nul {
            if start_of_entry {
                return count;
            }
            count += 1;
        }
        start_of_entry = nul;
    }
    0
}

// ---------------------------------------------------------------------------
// User APIs
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NetUserGetInfo(
    servername: LPCWSTR,
    username: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    if username.is_null() || bufptr.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(std::ptr::null_mut());
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    if let Err(e) = users::header(level, true) {
        return e;
    }
    let name = read_wide_z(username, DEFAULT_MAX_STR_LEN);
    let users = match accounts::users(level, Some(&name)) {
        Ok(rows) => rows,
        Err(e) => return e,
    };
    let Some(user) = users.first() else {
        return NERR_USER_NOT_FOUND;
    };
    match users::pack(std::slice::from_ref(user), level, MAX_PREFERRED_LENGTH) {
        Ok((buf, 1)) => {
            bufptr.write_unaligned(buf);
            NERR_SUCCESS
        }
        Ok(_) => ERROR_NOT_ENOUGH_MEMORY,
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
    bufptr.write_unaligned(std::ptr::null_mut());
    entriesread.write_unaligned(0);
    totalentries.write_unaligned(0);
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    if let Err(e) = users::header(level, false) {
        return e;
    }
    let mut users = match accounts::users(level, None) {
        Ok(rows) => rows,
        Err(e) => return e,
    };

    // lmaccess.h maps FILTER_TEMP_DUPLICATE_ACCOUNT, FILTER_NORMAL_ACCOUNT
    // and the three trust-account filter bits to their UF_* bits at +8.
    if filter != 0 {
        let mask = (filter & 0x3b) << 8;
        users.retain(|user| user.flags & mask != 0);
    }
    if users.len() > DWORD::MAX as usize {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    let start = if resume_handle.is_null() {
        0
    } else {
        resume_handle.read_unaligned() as usize
    };
    let remaining = users.get(start..).unwrap_or_default();
    totalentries.write_unaligned(remaining.len() as DWORD);
    let (buffer, count) = match users::pack(remaining, level, prefmaxlen) {
        Ok(page) => page,
        Err(e) => return e,
    };
    bufptr.write_unaligned(buffer);
    entriesread.write_unaligned(count as DWORD);
    let more = count < remaining.len();
    if !resume_handle.is_null() {
        resume_handle.write_unaligned(if more { (start + count) as DWORD } else { 0 });
    }
    if !more {
        NERR_SUCCESS
    } else if count == 0 {
        NERR_BUF_TOO_SMALL
    } else {
        ERROR_MORE_DATA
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

    if let Err(e) = accounts::check_new_alias(&name) {
        return e;
    }
    let mut state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = check_local_alias(&state, &name, None) {
        return e;
    }
    let next_rid = state.next_user_rid;
    let Some(next) = next_rid.checked_add(1) else {
        return ERROR_NOT_ENOUGH_MEMORY;
    };
    state.next_user_rid = next;
    state.added_users.push(UserRecord {
        name,
        password,
        full_name: String::new(),
        comment,
        usr_comment: String::new(),
        home_dir,
        script_path,
        profile: String::new(),
        home_drive: String::new(),
        priv_level: ui.usri1_priv,
        flags: if ui.usri1_flags == 0 {
            UF_NORMAL_ACCOUNT | UF_SCRIPT
        } else {
            ui.usri1_flags
        },
        password_age: ui.usri1_password_age,
        rid: next_rid,
        primary_group: DOMAIN_GROUP_RID_USERS,
        groups: vec![DOMAIN_GROUP_RID_USERS],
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
    let rid = state.added_users.remove(pos).rid;
    for group in &mut state.added_groups {
        group.members.retain(|id| *id != rid);
    }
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
    enumerate_accounts(
        servername,
        accounts::Query::UserGroups(username),
        level,
        bufptr,
        prefmaxlen,
        entriesread,
        totalentries,
        std::ptr::null_mut(),
    )
}

pub unsafe extern "win64" fn NetUserGetLocalGroups(
    servername: LPCWSTR,
    username: LPCWSTR,
    level: DWORD,
    flags: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
) -> DWORD {
    enumerate_accounts(
        servername,
        accounts::Query::UserAliases(username, flags),
        level,
        bufptr,
        prefmaxlen,
        entriesread,
        totalentries,
        std::ptr::null_mut(),
    )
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
        1 => {
            // USER_MODALS_INFO_1 describes the logon service. A standalone
            // workstation does not run a Netlogon domain controller, even
            // though its own local account database is authoritative.
            const UAS_ROLE_STANDALONE: DWORD = 0;
            let primary = match accounts::replica_source() {
                Ok(primary) => primary,
                Err(e) => return e,
            };
            let header = std::mem::size_of::<UserModalsInfo1>();
            let mut p = match NetBufPacker::alloc(header + wstr_bytes(&primary), header) {
                Ok(p) => p,
                Err(e) => return e,
            };
            p.base()
                .cast::<UserModalsInfo1>()
                .write_unaligned(UserModalsInfo1 {
                    usrmod1_role: UAS_ROLE_STANDALONE,
                    usrmod1_primary: p.push_wstr(&primary),
                });
            p.publish(bufptr)
        }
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
            p.publish(bufptr)
        }
        0 | 3 => user_set::get_modals(level, bufptr),
        _ => ERROR_INVALID_LEVEL,
    }
}

// ---------------------------------------------------------------------------
// Join / Workstation / Server APIs
// ---------------------------------------------------------------------------

unsafe fn allocate_name(value: &str, out: *mut LPWSTR) -> DWORD {
    let Ok(bytes) = DWORD::try_from(wstr_bytes(value)) else {
        return ERROR_NOT_ENOUGH_MEMORY;
    };
    let mut raw = std::ptr::null_mut();
    let status = NetApiBufferAllocate(bytes, &mut raw);
    if status != NERR_SUCCESS {
        return status;
    }
    write_wide_z(raw.cast(), bytes as usize / 2, value);
    out.write_unaligned(raw.cast());
    NERR_SUCCESS
}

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
    let status = allocate_name(&workgroup(), name_buffer);
    if status == NERR_SUCCESS {
        buffer_type.write_unaligned(NET_SETUP_WORKGROUP_NAME);
    }
    status
}

pub unsafe extern "win64" fn NetWkstaGetInfo(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    if bufptr.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(std::ptr::null_mut());
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return ERROR_INVALID_LEVEL,
        Err(e) => return e,
    }
    let header = match level {
        100 => std::mem::size_of::<WkstaInfo100>(),
        101 => std::mem::size_of::<WkstaInfo101>(),
        102 => std::mem::size_of::<WkstaInfo102>(),
        502 => return config::workstation(bufptr),
        _ => return ERROR_INVALID_LEVEL,
    };
    let comp = host_computer_name();
    let lanroot = "C:\\Windows";
    let group = workgroup();
    let mut bytes = header + wstr_bytes(&comp) + wstr_bytes(&group);
    if level != 100 {
        bytes += wstr_bytes(lanroot);
    }
    let mut p = match NetBufPacker::alloc(bytes, header) {
        Ok(p) => p,
        Err(e) => return e,
    };
    // The first five members form the common WKSTA_INFO_100 prefix.
    p.base()
        .cast::<WkstaInfo100>()
        .write_unaligned(WkstaInfo100 {
            wki100_platform_id: PLATFORM_ID_NT,
            wki100_computername: p.push_wstr(&comp),
            wki100_langroup: p.push_wstr(&group),
            wki100_ver_major: WIN_VER_MAJOR,
            wki100_ver_minor: WIN_VER_MINOR,
        });
    if level != 100 {
        let info = p.base().cast::<WkstaInfo101>();
        std::ptr::addr_of_mut!((*info).wki101_lanroot).write_unaligned(p.push_wstr(lanroot));
    }
    if level == 102 {
        let info = p.base().cast::<WkstaInfo102>();
        // NetWkstaUserEnum exposes one current process identity.
        std::ptr::addr_of_mut!((*info).wki102_logged_on_users).write_unaligned(1);
    }
    p.publish(bufptr)
}

unsafe fn workstation_user(level: DWORD, max_bytes: DWORD, bufptr: *mut *mut u8) -> DWORD {
    let header = match level {
        0 => std::mem::size_of::<WkstaUserInfo0>(),
        1 => std::mem::size_of::<WkstaUserInfo1>(),
        1101 => std::mem::size_of::<WkstaUserInfo1101>(),
        _ => return ERROR_INVALID_LEVEL,
    };
    let name = match accounts::current_name() {
        Ok(name) => name,
        Err(e) => return e,
    };
    let computer = host_computer_name();
    let domains = config::domains();
    let size = header
        + match level {
            0 => wstr_bytes(&name),
            1 => wstr_bytes(&name) + 2 * wstr_bytes(&computer) + wstr_bytes(&domains),
            _ => wstr_bytes(&domains),
        };
    if size > max_bytes as usize {
        return ERROR_MORE_DATA;
    }
    let mut buf = match NetBufPacker::alloc(size, header) {
        Ok(p) => p,
        Err(e) => return e,
    };
    match level {
        0 => buf
            .base()
            .cast::<WkstaUserInfo0>()
            .write_unaligned(WkstaUserInfo0 {
                wkui0_username: buf.push_wstr(&name),
            }),
        1 => buf
            .base()
            .cast::<WkstaUserInfo1>()
            .write_unaligned(WkstaUserInfo1 {
                wkui1_username: buf.push_wstr(&name),
                wkui1_logon_domain: buf.push_wstr(&computer),
                wkui1_oth_domains: buf.push_wstr(&domains),
                wkui1_logon_server: buf.push_wstr(&computer),
            }),
        _ => buf
            .base()
            .cast::<WkstaUserInfo1101>()
            .write_unaligned(WkstaUserInfo1101 {
                wkui1101_oth_domains: buf.push_wstr(&domains),
            }),
    }
    buf.publish(bufptr)
}

pub unsafe extern "win64" fn NetWkstaUserGetInfo(
    reserved: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    if !reserved.is_null() || bufptr.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(std::ptr::null_mut());
    workstation_user(level, MAX_PREFERRED_LENGTH, bufptr)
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
    bufptr.write_unaligned(std::ptr::null_mut());
    entriesread.write_unaligned(0);
    totalentries.write_unaligned(0);
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    if !matches!(level, 0 | 1) {
        return ERROR_INVALID_LEVEL;
    }
    if !resume_handle.is_null() && resume_handle.read_unaligned() > 0 {
        resume_handle.write_unaligned(0);
        return NERR_SUCCESS;
    }
    let status = workstation_user(level, prefmaxlen, bufptr);
    if matches!(status, NERR_SUCCESS | ERROR_MORE_DATA) {
        totalentries.write_unaligned(1);
    }
    if status == NERR_SUCCESS {
        entriesread.write_unaligned(1);
        if !resume_handle.is_null() {
            resume_handle.write_unaligned(0);
        }
    }
    status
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
        100 => {
            let hdr = std::mem::size_of::<ServerInfo100>();
            let mut p = match NetBufPacker::alloc(hdr + wstr_bytes(&comp), hdr) {
                Ok(p) => p,
                Err(e) => return e,
            };
            p.base()
                .cast::<ServerInfo100>()
                .write_unaligned(ServerInfo100 {
                    sv100_platform_id: PLATFORM_ID_NT,
                    sv100_name: p.push_wstr(&comp),
                });
            p.publish(bufptr)
        }
        101 => {
            let hdr = std::mem::size_of::<ServerInfo101>();
            let config = config::server();
            let total = hdr + wstr_bytes(&comp) + wstr_bytes(&config.comment);
            let mut p = match NetBufPacker::alloc(total, hdr) {
                Ok(p) => p,
                Err(e) => return e,
            };
            let info = ServerInfo101 {
                sv101_platform_id: PLATFORM_ID_NT,
                sv101_name: p.push_wstr(&comp),
                sv101_version_major: WIN_VER_MAJOR,
                sv101_version_minor: WIN_VER_MINOR,
                sv101_type: SV_TYPE_WORKSTATION | SV_TYPE_NT | crate::advapi32::guest_service_bits()
                    | legacy_log::server_service_bits(),
                sv101_comment: p.push_wstr(&config.comment),
            };
            std::ptr::write_unaligned(p.base() as *mut ServerInfo101, info);
            p.publish(bufptr)
        }
        102 => {
            let hdr = std::mem::size_of::<ServerInfo102>();
            let config = config::server();
            let total = hdr + wstr_bytes(&comp) + wstr_bytes(&config.comment)
                + wstr_bytes(&config.userpath);
            let mut p = match NetBufPacker::alloc(total, hdr) {
                Ok(p) => p,
                Err(e) => return e,
            };
            let info = ServerInfo102 {
                sv102_platform_id: PLATFORM_ID_NT,
                sv102_name: p.push_wstr(&comp),
                sv102_version_major: WIN_VER_MAJOR,
                sv102_version_minor: WIN_VER_MINOR,
                sv102_type: SV_TYPE_WORKSTATION | SV_TYPE_NT | crate::advapi32::guest_service_bits()
                    | legacy_log::server_service_bits(),
                sv102_comment: p.push_wstr(&config.comment),
                sv102_users: config.users,
                sv102_disc: config.disc,
                sv102_hidden: config.hidden,
                sv102_announce: config.announce,
                sv102_anndelta: config.anndelta,
                sv102_licenses: 0,
                sv102_userpath: p.push_wstr(&config.userpath),
            };
            std::ptr::write_unaligned(p.base() as *mut ServerInfo102, info);
            p.publish(bufptr)
        }
        _ => ERROR_INVALID_LEVEL,
    }
}

// The guest drive namespace is the source of truth. Do not scan host volumes
// or try to open a connection to a remote server.
pub unsafe extern "win64" fn NetServerDiskEnum(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    _prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resume_handle: *mut DWORD,
) -> DWORD {
    if bufptr.is_null() || entriesread.is_null() || totalentries.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(std::ptr::null_mut());
    entriesread.write_unaligned(0);
    totalentries.write_unaligned(0);
    if level != 0 {
        return ERROR_INVALID_LEVEL;
    }
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => {
            log::warn!("netapi32!NetServerDiskEnum: remote target unsupported");
            return ERROR_NOT_SUPPORTED;
        }
        Err(e) => return e,
    }

    // The documented Windows implementation ignores prefmaxlen. Each entry
    // has three WCHARs, unlike the four returned by GetLogicalDriveStringsW.
    let mask = crate::kernel32::file::GetLogicalDrives() & 0x03ff_ffff;
    let start = if resume_handle.is_null() {
        0
    } else {
        resume_handle.read_unaligned()
    };
    let count = mask.count_ones().saturating_sub(start);
    if count != 0 {
        let mut raw = std::ptr::null_mut();
        let status = NetApiBufferAllocate((3 * count + 1) * 2, &mut raw);
        if status != NERR_SUCCESS {
            return status;
        }
        let mut dest = raw.cast::<u16>();
        for i in (0..26u8)
            .filter(|&i| mask & (1 << i) != 0)
            .skip(start as usize)
        {
            dest.write_unaligned(u16::from(b'A' + i));
            dest.add(1).write_unaligned(u16::from(b':'));
            dest.add(2).write_unaligned(0);
            dest = dest.add(3);
        }
        dest.write_unaligned(0);
        bufptr.write_unaligned(raw.cast());
    }
    entriesread.write_unaligned(count);
    totalentries.write_unaligned(count);
    if !resume_handle.is_null() {
        resume_handle.write_unaligned(0);
    }
    NERR_SUCCESS
}

// NetRemoteComputerSupports is also used to query the local redirector.
// The in-process backend speaks Unicode. It provides no remote protocols.
pub unsafe extern "win64" fn NetRemoteComputerSupports(
    servername: LPCWSTR,
    options_wanted: DWORD,
    options_supported: *mut DWORD,
) -> DWORD {
    const SUPPORTS_UNICODE: DWORD = 0x10;
    const SUPPORTS_LOCAL: DWORD = 0x20;
    if options_wanted == 0 || options_supported.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => {
            log::warn!("netapi32!NetRemoteComputerSupports: remote target unsupported");
            return ERROR_NOT_SUPPORTED;
        }
        Err(e) => return e,
    }
    // SUPPORTS_LOCAL requests all local features, including Unicode.
    let requested = if options_wanted & SUPPORTS_LOCAL != 0 {
        options_wanted | SUPPORTS_UNICODE
    } else {
        options_wanted
    };
    options_supported.write_unaligned(requested & SUPPORTS_UNICODE);
    NERR_SUCCESS
}

// Wine 12.0-rc2 dlls/wkscli/wkscli.spec, lmjoin.h (Netapi32.dll).
// [MS-WKST] 3.2.4.16 and Appendix B <89>-<93>. DNS machine names
// require a syntax check only. Even a workgroup check would require
// registering a NetBIOS name, which the guest cannot do offline.
pub unsafe extern "win64" fn NetValidateName(
    server: LPCWSTR,
    name: LPCWSTR,
    account: LPCWSTR,
    password: LPCWSTR,
    name_type: i32,
) -> DWORD {
    use crate::misc::dnsapi;
    const NET_SETUP_DNS_MACHINE: i32 = 5;
    const ERROR_INVALID_COMPUTERNAME: DWORD = 1210;
    const RPC_E_REMOTE_DISABLED: DWORD = 0x8001_011c;

    if name.is_null() || !(1..=NET_SETUP_DNS_MACHINE).contains(&name_type) {
        return ERROR_INVALID_PARAMETER;
    }
    if name_type != NET_SETUP_DNS_MACHINE || !account.is_null() || !password.is_null() {
        log::warn!("netapi32!NetValidateName: only local DNS syntax checks without credentials are supported");
        return ERROR_NOT_SUPPORTED;
    }
    match validate_servername(server) {
        Ok(true) => {}
        Ok(false) => return RPC_E_REMOTE_DISABLED,
        Err(_) => return ERROR_INVALID_COMPUTERNAME,
    }

    // Copy once and terminate the bounded snapshot for DNSAPI. A standalone
    // root label and control characters are invalid in this WKST mode.
    let mut units = crate::strings::read_wide_units_z(name, 256);
    if units.len() > 255 || units.first() == Some(&u16::from(b'.')) || units.iter().any(|&u| u < 32)
    {
        return ERROR_INVALID_NAME;
    }
    units.push(0);
    let status = dnsapi::DnsValidateName_W(units.as_ptr(), dnsapi::DNS_NAME_HOSTNAME_FULL);
    // The generic parser accepts DEL. It is outside the RFC 1035 host alphabet.
    if status == 0 && units.contains(&0x7f) {
        return dnsapi::DNS_ERROR_NON_RFC_NAME as DWORD;
    }
    status as DWORD
}

// LAN Manager names. Wine 12's netapi32.spec lists the I_NetName entry
// points, but the C stubs treat the last two arguments as opaque pointers.
// The Win64 arguments are two DWORDs (NameType, Flags). See [MS-SRVS]
// 2.2.2.8 and 3.1.4.32-34, and the MinGW netapi32.def entry points.
const NAMETYPE_COMPUTER: DWORD = 4;
const NAMETYPE_DOMAIN: DWORD = 6;
const NAMETYPE_MESSAGE: DWORD = 10;
const NAMETYPE_MESSAGEDEST: DWORD = 11;
const NAME_LM2: DWORD = 0x8000_0000;
const NAME_ALREADY_CANONICAL: DWORD = 1;

unsafe fn checked_name(name: LPCWSTR, kind: DWORD) -> Result<Vec<u16>, DWORD> {
    if name.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let limit = match kind {
        1 | 3 => 256, // user, group
        2 | 12 => {
            log::warn!("netapi32!NetpwName: name type {kind} unsupported");
            return Err(ERROR_NOT_SUPPORTED);
        }
        NAMETYPE_COMPUTER | 8 | NAMETYPE_MESSAGEDEST => 260,
        5 => 16, // event
        NAMETYPE_DOMAIN | NAMETYPE_MESSAGE | 13 => 15,
        7 | 9 => 80, // service, share
        _ => return Err(ERROR_INVALID_PARAMETER),
    };
    let units = crate::strings::read_wide_units_z(name, limit + 1);
    let space = u16::from(b' ');
    let star = u16::from(b'*');
    if units.len() > limit || units.iter().all(|&u| u == space || u == u16::from(b'.')) {
        return Err(ERROR_INVALID_NAME);
    }
    let invalid = b"\"/\\[]:|<>+=;,?";
    if units
        .iter()
        .any(|&u| u < 32 || (u < 128 && invalid.contains(&(u as u8))))
    {
        return Err(ERROR_INVALID_NAME);
    }
    match kind {
        NAMETYPE_COMPUTER
            if units[0] == space || units.last() == Some(&space) || units.contains(&star) =>
        {
            return Err(ERROR_INVALID_NAME);
        }
        NAMETYPE_DOMAIN if units.contains(&star) || units.contains(&space) => {
            return Err(ERROR_INVALID_NAME);
        }
        NAMETYPE_MESSAGEDEST
            if units[..units.len() - 1].contains(&star)
                || (units.len() == limit && units.last() != Some(&star)) =>
        {
            return Err(ERROR_INVALID_NAME);
        }
        _ => {}
    }
    Ok(units)
}

// [MS-SRVS] ITYPE_UNC_COMPNAME is a bare UNC computer component. Apply
// the computer-name restrictions as well as the lexical path grammar.
pub unsafe extern "win64" fn NetpIsUncComputerNameValid(computer: LPCWSTR) -> BOOL {
    if paths::path_type(computer, 0) != Ok(paths::UNC_COMPUTER) {
        return 0;
    }
    BOOL::from(checked_name(computer.add(2), NAMETYPE_COMPUTER).is_ok())
}

pub unsafe extern "win64" fn NetpwNameValidate(
    name: LPCWSTR,
    name_type: DWORD,
    flags: DWORD,
) -> DWORD {
    if flags != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    match checked_name(name, name_type) {
        Ok(_) => NERR_SUCCESS,
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn I_NetNameValidate(
    servername: LPCWSTR,
    name: LPCWSTR,
    name_type: DWORD,
    flags: DWORD,
) -> DWORD {
    match validate_servername(servername) {
        Ok(true) => NetpwNameValidate(name, name_type, flags),
        Ok(false) => NERR_INVALID_COMPUTER,
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn NetpwNameCompare(
    name1: LPCWSTR,
    name2: LPCWSTR,
    name_type: DWORD,
    flags: DWORD,
) -> LONG {
    if flags & !(NAME_LM2 | NAME_ALREADY_CANONICAL) != 0 {
        return ERROR_INVALID_PARAMETER as LONG;
    }
    let legacy = flags & NAME_LM2 != 0;
    let already_canonical = flags & NAME_ALREADY_CANONICAL != 0;
    let key = |name| -> Result<Vec<u16>, DWORD> {
        let mut units = checked_name(name, name_type)?;
        if !already_canonical {
            units.truncate(names::limit(name_type, legacy)?);
        }
        // LM2 canonicalization itself uppercases message names, but the
        // comparison of pre-canonicalized LM2 message names is case sensitive.
        if !(already_canonical
            && legacy
            && matches!(name_type, NAMETYPE_MESSAGE | NAMETYPE_MESSAGEDEST))
        {
            for unit in &mut units {
                *unit = crate::strings::wupper(*unit);
            }
        }
        Ok(units)
    };
    let (left, right) = match key(name1).and_then(|a| key(name2).map(|b| (a, b))) {
        Ok(pair) => pair,
        Err(ERROR_NOT_SUPPORTED) => return ERROR_NOT_SUPPORTED as LONG,
        Err(_) => return ERROR_INVALID_PARAMETER as LONG,
    };
    match left.cmp(&right) {
        std::cmp::Ordering::Less => -1,
        std::cmp::Ordering::Equal => 0,
        std::cmp::Ordering::Greater => 1,
    }
}

pub unsafe extern "win64" fn I_NetNameCompare(
    servername: LPCWSTR,
    name1: LPCWSTR,
    name2: LPCWSTR,
    name_type: DWORD,
    flags: DWORD,
) -> LONG {
    match validate_servername(servername) {
        Ok(true) => NetpwNameCompare(name1, name2, name_type, flags),
        Ok(false) => NERR_INVALID_COMPUTER as LONG,
        Err(e) => e as LONG,
    }
}

// LAN Manager path helpers. NetpwPath* runs locally. I_NetPath* adds a
// server argument and rejects nonlocal targets before looking at paths.
// The signatures agree with MinGW's netapi32.def and [MS-SRVS] 3.1.4.29-31.
pub unsafe extern "win64" fn NetpwPathType(
    name: LPCWSTR,
    path_type: *mut DWORD,
    flags: DWORD,
) -> DWORD {
    if path_type.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match paths::path_type(name, flags) {
        Ok(kind) => {
            path_type.write_unaligned(kind);
            NERR_SUCCESS
        }
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn I_NetPathType(
    servername: LPCWSTR,
    name: LPCWSTR,
    path_type: *mut DWORD,
    flags: DWORD,
) -> DWORD {
    match validate_servername(servername) {
        Ok(true) => NetpwPathType(name, path_type, flags),
        Ok(false) => NERR_INVALID_COMPUTER,
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn NetpwPathCanonicalize(
    name: LPCWSTR,
    out: LPWSTR,
    out_bytes: DWORD,
    prefix: LPCWSTR,
    path_type: *mut DWORD,
    flags: DWORD,
) -> DWORD {
    if path_type.is_null() || (out.is_null() && out_bytes != 0) || out_bytes > 64_000 || flags != 0
    {
        return ERROR_INVALID_PARAMETER;
    }
    let (canonical, new_type) = match paths::canonicalize(name, prefix, path_type.read_unaligned())
    {
        Ok(pair) => pair,
        Err(e) => return e,
    };
    // The output size is measured in bytes, including a WCHAR terminator.
    // Length has already been checked against MAX_PATH, even with a prefix.
    if (out_bytes as usize) / 2 <= canonical.len() {
        return NERR_BUF_TOO_SMALL;
    }
    for (i, unit) in canonical.into_iter().chain([0]).enumerate() {
        out.add(i).write_unaligned(unit);
    }
    path_type.write_unaligned(new_type);
    NERR_SUCCESS
}

pub unsafe extern "win64" fn I_NetPathCanonicalize(
    servername: LPCWSTR,
    name: LPCWSTR,
    out: LPWSTR,
    out_bytes: DWORD,
    prefix: LPCWSTR,
    path_type: *mut DWORD,
    flags: DWORD,
) -> DWORD {
    match validate_servername(servername) {
        Ok(true) => NetpwPathCanonicalize(name, out, out_bytes, prefix, path_type, flags),
        Ok(false) => NERR_INVALID_COMPUTER,
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn NetpwPathCompare(
    name1: LPCWSTR,
    name2: LPCWSTR,
    _path_type: DWORD,
    flags: DWORD,
) -> LONG {
    // Windows determines both types when canonicalizing. When flags is 1,
    // it ignores the path_type hint ([MS-SRVS] Appendix B <116>-<117>).
    match paths::compare(name1, name2, flags) {
        Ok(std::cmp::Ordering::Less) => -1,
        Ok(std::cmp::Ordering::Equal) => 0,
        Ok(std::cmp::Ordering::Greater) => 1,
        Err(e) => e as LONG,
    }
}

pub unsafe extern "win64" fn I_NetPathCompare(
    servername: LPCWSTR,
    name1: LPCWSTR,
    name2: LPCWSTR,
    path_type: DWORD,
    flags: DWORD,
) -> LONG {
    match validate_servername(servername) {
        Ok(true) => NetpwPathCompare(name1, name2, path_type, flags),
        Ok(false) => NERR_INVALID_COMPUTER as LONG,
        Err(e) => e as LONG,
    }
}

pub unsafe extern "win64" fn NetpGetComputerName(buffer: *mut LPWSTR) -> DWORD {
    if buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    allocate_name(&host_computer_name(), buffer)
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
    enumerate_accounts(
        servername,
        accounts::Query::Aliases,
        level,
        bufptr,
        prefmaxlen,
        entriesread,
        totalentries,
        resumehandle,
    )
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
    bufptr.write_unaligned(std::ptr::null_mut());
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    let (layout, aliases) = match accounts::Query::Aliases.fetch(level) {
        Ok(rows) => rows,
        Err(e) => return e,
    };
    let name = read_wide_z(groupname, DEFAULT_MAX_STR_LEN);
    let Some(alias) = aliases
        .into_iter()
        .find(|row| accounts::compare(&row.name, &name).is_eq())
    else {
        return NERR_GROUP_NOT_FOUND;
    };
    match layout.pack(&[alias], 0, MAX_PREFERRED_LENGTH) {
        Ok((buf, 1)) => {
            bufptr.write_unaligned(buf);
            NERR_SUCCESS
        }
        Ok(_) => ERROR_NOT_ENOUGH_MEMORY,
        Err(e) => e,
    }
}

// Only process-local NetAPI aliases are writable. Neither an OS group nor a
// built-in alias can be renamed through this table.
const ERROR_NO_SUCH_ALIAS: DWORD = 1376;
const ERROR_ALIAS_EXISTS: DWORD = 1379;
const MAXCOMMENTSZ: usize = 256;

unsafe fn parameter_error(out: *mut DWORD, field: DWORD) -> DWORD {
    if !out.is_null() {
        out.write_unaligned(field);
    }
    ERROR_INVALID_PARAMETER
}

unsafe fn checked_alias(name: LPCWSTR, parm_err: *mut DWORD) -> Result<String, DWORD> {
    match checked_name(name, 3) {
        Ok(units)
            if !units.contains(&u16::from(b'*')) && units.last() != Some(&u16::from(b'.')) =>
        {
            String::from_utf16(&units).map_err(|_| parameter_error(parm_err, 1))
        }
        _ => Err(parameter_error(parm_err, 1)),
    }
}

unsafe fn checked_comment(
    comment: LPCWSTR,
    limit: usize,
    parm_err: *mut DWORD,
    field: DWORD,
) -> Result<String, DWORD> {
    let units = crate::strings::read_wide_units_z(comment, limit + 1);
    if units.len() > limit {
        return Err(parameter_error(parm_err, field));
    }
    String::from_utf16(&units).map_err(|_| parameter_error(parm_err, field))
}

// Check the process-local part of the namespace under the same lock as
// insertion or rename. An alias can change the casing of its own name.
fn check_local_alias(state: &SamState, name: &str, except: Option<usize>) -> Result<(), DWORD> {
    if state
        .added_groups
        .iter()
        .enumerate()
        .any(|(i, group)| Some(i) != except && accounts::compare(&group.name, name).is_eq())
    {
        return Err(ERROR_ALIAS_EXISTS);
    }
    if state
        .added_users
        .iter()
        .any(|user| accounts::compare(&user.name, name).is_eq())
    {
        return Err(NERR_USER_EXISTS);
    }
    Ok(())
}

pub unsafe extern "win64" fn NetLocalGroupAdd(
    servername: LPCWSTR,
    level: DWORD,
    buf: *const u8,
    parm_err: *mut DWORD,
) -> DWORD {
    if !parm_err.is_null() {
        parm_err.write_unaligned(0);
    }
    if buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    if !matches!(level, 0 | 1) {
        return ERROR_INVALID_LEVEL;
    }
    let name = match checked_alias(buf.cast::<LPWSTR>().read_unaligned(), parm_err) {
        Ok(text) => text,
        Err(e) => return e,
    };
    let comment = if level == 1 {
        let ptr = buf.cast::<LPWSTR>().add(1).read_unaligned();
        match checked_comment(ptr, MAXCOMMENTSZ, parm_err, 2) {
            Ok(text) => text,
            Err(e) => return e,
        }
    } else {
        String::new()
    };
    if let Err(e) = accounts::check_new_alias(&name) {
        return e;
    }
    let mut state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Err(e) = check_local_alias(&state, &name, None) {
        return e;
    }
    state.added_groups.push(LocalGroupRecord { name, comment, members: Vec::new() });
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetLocalGroupSetInfo(
    servername: LPCWSTR,
    groupname: LPCWSTR,
    level: DWORD,
    buf: *const u8,
    parm_err: *mut DWORD,
) -> DWORD {
    if !parm_err.is_null() {
        parm_err.write_unaligned(0);
    }
    if groupname.is_null() || buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    let name = read_wide_z(groupname, DEFAULT_MAX_STR_LEN);
    match accounts::sam_alias_exists(&name) {
        Ok(true) => return ERROR_ACCESS_DENIED,
        Ok(false) => {}
        Err(e) => return e,
    }
    // LOCALGROUP_INFO_1 updates only its comment. The name field is ignored.
    let change = match level {
        0 => checked_alias(buf.cast::<LPWSTR>().read_unaligned(), parm_err),
        1 | 1002 => {
            let ptr = buf
                .cast::<LPWSTR>()
                .add(usize::from(level == 1))
                .read_unaligned();
            checked_comment(ptr, MAXCOMMENTSZ, parm_err, 2)
        }
        _ => return ERROR_INVALID_LEVEL,
    };
    let change = match change {
        Ok(value) => value,
        Err(e) => return e,
    };
    let available = if level == 0 {
        accounts::check_new_alias(&change)
    } else {
        Ok(())
    };
    let mut state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(pos) = state
        .added_groups
        .iter()
        .position(|g| accounts::compare(&g.name, &name).is_eq())
    else {
        return ERROR_NO_SUCH_ALIAS;
    };
    if level == 0 {
        if let Err(e) = available.and_then(|_| check_local_alias(&state, &change, Some(pos))) {
            return e;
        }
        state.added_groups[pos].name = change;
    } else {
        state.added_groups[pos].comment = change;
    }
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
        .position(|g| accounts::compare(&g.name, &name).is_eq())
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
    enumerate_accounts(
        servername,
        accounts::Query::AliasMembers(localgroupname),
        level,
        bufptr,
        prefmaxlen,
        entriesread,
        totalentries,
        resumehandle,
    )
}

// ---------------------------------------------------------------------------
// Share APIs
// ---------------------------------------------------------------------------

// Match only an actual shared device from this process's share table. A
// share name is not a device name, and IPC$ has no device path.
pub unsafe extern "win64" fn NetShareCheck(
    servername: LPCWSTR,
    device: LPCWSTR,
    share_type: *mut DWORD,
) -> DWORD {
    if device.is_null() || share_type.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    let input = read_wide_z(device, DEFAULT_MAX_STR_LEN);
    let name = input.trim_end_matches('\\');
    if name.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let found = sam_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .shares
        .iter()
        .find(|s| {
            let candidate = s.path.trim_end_matches('\\');
            if accounts::compare(candidate, name).is_eq() {
                return true;
            }
            // A shared directory also shares its containing volume. Require
            // a drive root and separator, never an arbitrary path prefix.
            let bytes = name.as_bytes();
            bytes.len() == 2
                && bytes[0].is_ascii_alphabetic()
                && bytes[1] == b':'
                && candidate.as_bytes().get(2) == Some(&b'\\')
                && candidate
                    .get(..2)
                    .is_some_and(|drive| drive.eq_ignore_ascii_case(name))
        })
        // [MS-SRVS] NetrShareCheck clears the STYPE_CLUSTER_* bits. The
        // public lmshare.h API also exposes STYPE_SPECIAL and STYPE_TEMPORARY.
        .map(|s| s.share_type & !shares::CLUSTER_BITS);
    match found {
        Some(kind) => {
            share_type.write_unaligned(kind);
            NERR_SUCCESS
        }
        None => NERR_DEVICE_NOT_SHARED,
    }
}

pub unsafe extern "win64" fn NetShareEnum(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resume_handle: *mut DWORD,
) -> DWORD {
    enumerate_shares(servername, level, bufptr, prefmaxlen, entriesread, totalentries, resume_handle, false)
}

// MS-SRVS 3.1.4.9 enumerates only the persistent subset of the share list.
pub unsafe extern "win64" fn NetShareEnumSticky(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resume_handle: *mut DWORD,
) -> DWORD {
    enumerate_shares(servername, level, bufptr, prefmaxlen, entriesread, totalentries, resume_handle, true)
}

unsafe fn enumerate_shares(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resume_handle: *mut DWORD,
    sticky: bool,
) -> DWORD {
    if bufptr.is_null() || entriesread.is_null() || totalentries.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(std::ptr::null_mut());
    entriesread.write_unaligned(0);
    totalentries.write_unaligned(0);
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    let layout = match shares::Layout::new(level, false) {
        Ok(layout) => layout,
        Err(e) => return e,
    };
    let start = if resume_handle.is_null() {
        0
    } else {
        resume_handle.read_unaligned()
    };
    let rows = {
        let state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
        if state.shares.len() > DWORD::MAX as usize {
            return ERROR_NOT_ENOUGH_MEMORY;
        }
        state
            .shares
            .iter()
            .filter(|share| !sticky || share.persistent)
            .skip(start as usize)
            .cloned()
            .collect::<Vec<_>>()
    };
    let (base, count) = match layout.pack(&rows, prefmaxlen) {
        Ok(page) => page,
        Err(e) => return e,
    };
    let total = rows.len() as DWORD;
    bufptr.write_unaligned(base);
    entriesread.write_unaligned(count);
    totalentries.write_unaligned(total);
    if !resume_handle.is_null() {
        resume_handle.write_unaligned(if count < total { start + count } else { 0 });
    }
    if count < total {
        ERROR_MORE_DATA
    } else {
        NERR_SUCCESS
    }
}

// MS-SRVS 3.1.4.13 removes the sticky entry, leaving the live share intact.
pub unsafe extern "win64" fn NetShareDelSticky(server: LPCWSTR, name: LPCWSTR, reserved: DWORD) -> DWORD {
    if reserved != 0 { return ERROR_INVALID_PARAMETER; }
    if let Err(code) = local_request(server) { return code; }
    let Ok(name) = crate::misc::mswsock::storage::string(name.cast(), true) else {
        return ERROR_INVALID_PARAMETER;
    };
    if name.is_empty() { return ERROR_INVALID_PARAMETER; }
    let mut state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(share) = state.shares.iter_mut()
        .find(|share| share.persistent && accounts::compare(&share.netname, &name).is_eq())
    else {
        return NERR_NET_NAME_NOT_FOUND;
    };
    share.persistent = false;
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetShareGetInfo(
    servername: LPCWSTR,
    netname: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    if bufptr.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(std::ptr::null_mut());
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    let target = read_wide_z(netname, DEFAULT_MAX_STR_LEN);
    if target.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let layout = match shares::Layout::new(level, true) {
        Ok(layout) => layout,
        Err(e) => return e,
    };
    let share = {
        let state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
        state
            .shares
            .iter()
            .find(|s| accounts::compare(&s.netname, &target).is_eq())
            .cloned()
    };
    let Some(row) = share else {
        return NERR_NET_NAME_NOT_FOUND;
    };
    match layout.pack(&[row], MAX_PREFERRED_LENGTH) {
        Ok((base, 1)) => {
            bufptr.write_unaligned(base);
            NERR_SUCCESS
        }
        Ok(_) => ERROR_NOT_ENOUGH_MEMORY,
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn NetShareAdd(
    servername: LPCWSTR,
    level: DWORD,
    buf: *const u8,
    parm_err: *mut DWORD,
) -> DWORD {
    if !parm_err.is_null() {
        parm_err.write_unaligned(0);
    }
    if buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    let record = match shares::read(level, buf, parm_err) {
        Ok(row) => row,
        Err(e) => return e,
    };
    let mut state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
    if state
        .shares
        .iter()
        .any(|s| accounts::compare(&s.netname, &record.netname).is_eq())
    {
        return NERR_DUPLICATE_SHARE;
    }
    state.shares.push(record);
    NERR_SUCCESS
}

// [MS-SRVS] 3.1.4.11. Change only metadata on an in-process share.
// Levels 1/2/502/503 ignore name, path, permissions and password fields.
pub unsafe extern "win64" fn NetShareSetInfo(
    servername: LPCWSTR,
    netname: LPCWSTR,
    level: DWORD,
    buf: *const u8,
    parm_err: *mut DWORD,
) -> DWORD {
    use shares::{LM20_MAXCOMMENTSZ, SHARE_REMARK_PARMNUM};
    if !parm_err.is_null() {
        parm_err.write_unaligned(0);
    }
    if netname.is_null() || buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    let name = read_wide_z(netname, DEFAULT_MAX_STR_LEN);
    if name.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let (remark, uses) = match level {
        1 => {
            let ptr = std::ptr::addr_of!((*buf.cast::<ShareInfo1>()).shi1_remark);
            (Some(ptr.read_unaligned()), None)
        }
        2 | 502 | 503 => {
            if shares::has_descriptor(level, buf) {
                log::warn!("netapi32!NetShareSetInfo: security descriptor updates unsupported");
                return ERROR_NOT_SUPPORTED;
            }
            if level == 503 && shares::scope(buf) == shares::Scope::Named {
                log::warn!("netapi32!NetShareSetInfo: named server scopes unsupported");
                return ERROR_NOT_SUPPORTED;
            }
            let info = buf.cast::<ShareInfo2>();
            let text = std::ptr::addr_of!((*info).shi2_remark).read_unaligned();
            let limit = std::ptr::addr_of!((*info).shi2_max_uses).read_unaligned();
            (Some(text), Some(limit))
        }
        1004 => (Some(buf.cast::<LPWSTR>().read_unaligned()), None),
        1006 => (None, Some(buf.cast::<DWORD>().read_unaligned())),
        1005 | 1501 => {
            log::warn!("netapi32!NetShareSetInfo: information level {level} unsupported");
            return ERROR_NOT_SUPPORTED;
        }
        _ => return ERROR_INVALID_LEVEL,
    };
    let remark = match remark {
        Some(text) => {
            match checked_comment(text, LM20_MAXCOMMENTSZ, parm_err, SHARE_REMARK_PARMNUM) {
                Ok(value) => Some(value),
                Err(e) => return e,
            }
        }
        None => None,
    };
    let mut state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(share) = state
        .shares
        .iter_mut()
        .find(|s| accounts::compare(&s.netname, &name).is_eq())
    else {
        return NERR_NET_NAME_NOT_FOUND;
    };
    if !share.guest_created || share.share_type & STYPE_SPECIAL != 0 {
        return ERROR_ACCESS_DENIED;
    }
    if let Some(text) = remark {
        share.remark = text;
    }
    if let Some(limit) = uses {
        share.max_uses = limit;
    }
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetShareDel(
    servername: LPCWSTR,
    netname: LPCWSTR,
    reserved: DWORD,
) -> DWORD {
    if reserved != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    delete_share(servername, netname, None)
}

unsafe fn delete_share(servername: LPCWSTR, netname: LPCWSTR, scoped: Option<*const u8>) -> DWORD {
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    // The local share table never holds names longer than 80 UTF-16 units.
    let units = crate::strings::read_wide_units_z(netname, 81);
    if units.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(target) = String::from_utf16(&units) else {
        return ERROR_INVALID_PARAMETER;
    };
    if scoped.is_some_and(|info| shares::scope(info) != shares::Scope::Unscoped) {
        return NERR_NET_NAME_NOT_FOUND;
    }
    let mut state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
    shares::remove(&mut state.shares, &target)
}

// Wine 12.0-rc2 dlls/srvcli/srvcli.spec, include/lmshare.h.
// NetShareDelEx uses only the first pointer for levels 0/1/2/502. At
// level 503 the scope is part of the key ([MS-SRVS] 3.1.6.1).
pub unsafe extern "win64" fn NetShareDelEx(
    servername: LPCWSTR,
    level: DWORD,
    buf: *const u8,
) -> DWORD {
    if !matches!(level, 0 | 1 | 2 | 502 | 503) {
        return ERROR_INVALID_LEVEL;
    }
    if buf.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let name = buf.cast::<LPCWSTR>().read_unaligned();
    delete_share(servername, name, (level == 503).then_some(buf))
}

// ---------------------------------------------------------------------------
// Additional NetAPI32 / Directory / WebDAV / TOD / Display Info APIs
// ---------------------------------------------------------------------------

// TIME_OF_DAY_INFO contains two independent clocks. Calendar fields and
// hundredths are UTC wall time. The millisecond counter tracks guest uptime.
unsafe fn local_time_of_day(filetime: u64, uptime: DWORD) -> Result<TimeOfDayInfo, DWORD> {
    let ticks = filetime
        .checked_sub(crate::types::EPOCH_DIFF_100NS)
        .ok_or(ERROR_INVALID_DATA)?;
    let elapsed = DWORD::try_from(ticks / 10_000_000).map_err(|_| ERROR_INVALID_DATA)?;
    let seconds = libc::time_t::from(elapsed);
    let mut utc: libc::tm = std::mem::zeroed();
    let mut local: libc::tm = std::mem::zeroed();
    if libc::gmtime_r(&seconds, &mut utc).is_null() {
        return Err(ERROR_INVALID_DATA);
    }
    // Windows reports minutes west of UTC. A time zone of -1 is unknown.
    let west = if libc::localtime_r(&seconds, &mut local).is_null() {
        -1
    } else {
        -(local.tm_gmtoff / 60) as LONG
    };
    Ok(TimeOfDayInfo {
        tod_elapsedt: elapsed,
        tod_msecs: uptime,
        tod_hours: utc.tm_hour as DWORD,
        tod_mins: utc.tm_min as DWORD,
        tod_secs: utc.tm_sec as DWORD,
        tod_hunds: ((ticks % 10_000_000) / 100_000) as DWORD,
        tod_timezone: west,
        // The kernel increment is in 100 ns units. NetAPI reports 100 us.
        tod_tinterval: crate::kernel32::time::SYSTEM_TIME_INCREMENT / 1_000,
        tod_day: utc.tm_mday as DWORD,
        tod_month: (utc.tm_mon + 1) as DWORD,
        tod_year: (utc.tm_year + 1900) as DWORD,
        tod_weekday: utc.tm_wday as DWORD,
    })
}

pub unsafe extern "win64" fn NetRemoteTOD(servername: LPCWSTR, bufptr: *mut *mut u8) -> DWORD {
    if bufptr.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(std::ptr::null_mut());
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return ERROR_NO_BROWSER_SERVERS_FOUND,
        Err(e) => return e,
    }
    let info = match local_time_of_day(
        crate::types::now_filetime(),
        crate::kernel32::time::GetTickCount(),
    ) {
        Ok(info) => info,
        Err(e) => return e,
    };
    let mut raw = std::ptr::null_mut();
    let status = NetApiBufferAllocate(std::mem::size_of::<TimeOfDayInfo>() as DWORD, &mut raw);
    if status != NERR_SUCCESS {
        return status;
    }
    raw.cast::<TimeOfDayInfo>().write_unaligned(info);
    bufptr.write_unaligned(raw.cast());
    NERR_SUCCESS
}

// Use exactly the same order, account filters and zero-based continuation
// positions for the prefix search and the subsequent display query.
pub unsafe extern "win64" fn NetGetDisplayInformationIndex(
    servername: LPCWSTR,
    level: DWORD,
    prefix: LPCWSTR,
    index: *mut DWORD,
) -> DWORD {
    if prefix.is_null() || index.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    let rows = match accounts::display(level) {
        Ok(rows) => rows,
        Err(e) => return e,
    };
    let prefix = read_wide_z(prefix, DEFAULT_MAX_STR_LEN);
    let start = rows.partition_point(|row| accounts::compare(&row.name, &prefix).is_lt());
    if start == rows.len() {
        return ERROR_NO_MORE_ITEMS;
    }
    let Ok(position) = DWORD::try_from(start) else {
        return ERROR_NOT_ENOUGH_MEMORY;
    };
    index.write_unaligned(position);
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetQueryDisplayInformation(
    servername: LPCWSTR,
    level: DWORD,
    index: DWORD,
    entries_requested: DWORD,
    prefmaxlen: DWORD,
    returned_entry_count: *mut DWORD,
    sorted_buffer: *mut LPVOID,
) -> DWORD {
    if returned_entry_count.is_null() || sorted_buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    returned_entry_count.write_unaligned(0);
    sorted_buffer.write_unaligned(std::ptr::null_mut());
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return ERROR_ACCESS_DENIED,
        Err(e) => return e,
    }
    let layout = match level {
        1 => accounts::Layout::DisplayUser,
        2 => accounts::Layout::DisplayMachine,
        3 => accounts::Layout::DisplayGroup,
        _ => return ERROR_INVALID_LEVEL,
    };
    let rows = match accounts::display(level) {
        Ok(rows) => rows,
        Err(e) => return e,
    };
    let start = index as usize;
    if start >= rows.len() || entries_requested == 0 {
        return NERR_SUCCESS;
    }
    // Windows 2000 and later return at most 100 objects per display call.
    let limit = (rows.len() - start).min(entries_requested.min(100) as usize);
    let page = &rows[start..start + limit];
    let (buffer, count) = match layout.pack(page, start, prefmaxlen) {
        Ok(page) => page,
        Err(e) => return e,
    };
    sorted_buffer.write_unaligned(buffer.cast());
    returned_entry_count.write_unaligned(count as DWORD);
    if start + count < rows.len() {
        ERROR_MORE_DATA
    } else {
        NERR_SUCCESS
    }
}

// NetStatisticsGet reports LAN Manager service counters (lmstats.h).
// A local share catalog and a guest account domain do not start those
// services. Never supply an unmeasured STAT_* record to the caller.
pub unsafe extern "win64" fn NetStatisticsGet(
    server: LPCWSTR,
    service: LPCWSTR,
    level: DWORD,
    options: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    if bufptr.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(std::ptr::null_mut());
    if service.is_null() || options != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    if level != 0 {
        return ERROR_INVALID_LEVEL;
    }
    match validate_servername(server) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    // lmsname.h defines only SERVICE_WORKSTATION and SERVICE_SERVER here.
    let service = read_wide_z(service, 128);
    if service.eq_ignore_ascii_case("LanmanWorkstation") {
        browser_stats::NetWkstaStatisticsGet(server, level, options, bufptr)
    } else if service.eq_ignore_ascii_case("LanmanServer") {
        if crate::advapi32::guest_server_run(false).is_none() {
            return NERR_SERVER_NOT_STARTED;
        }
        browser_stats::NetServerStatisticsGet(server, level, options, bufptr)
    } else {
        ERROR_INVALID_PARAMETER
    }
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

// Wine 12.0-rc2 dlls/netapi32/netapi32.spec forwards both exports to
// dsrole.dll. Validate the guest server here before requesting the local
// role so that no host name resolution is needed.
pub unsafe extern "win64" fn DsRoleGetPrimaryDomainInformation(
    server: LPCWSTR,
    info_level: u32,
    buffer: *mut *mut u8,
) -> DWORD {
    use crate::misc::dsrole;
    if buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    buffer.write_unaligned(std::ptr::null_mut());
    match validate_servername(server) {
        Ok(true) => dsrole::DsRoleGetPrimaryDomainInformation(std::ptr::null(), info_level, buffer),
        Ok(false) => ERROR_BAD_NETPATH,
        Err(e) => e,
    }
}

pub unsafe extern "win64" fn DsRoleFreeMemory(buffer: LPVOID) {
    crate::misc::dsrole::DsRoleFreeMemory(buffer);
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

// lmaccess.h; MS-NRPC 3.5.4.7.3 and 2.2.1.6.1. The public wrapper returns
// the NetAPI-owned UTF-16 list, not the RPC DOMAIN_NAME_BUFFER descriptor.
pub unsafe extern "win64" fn NetEnumerateTrustedDomains(
    server: LPCWSTR,
    names: *mut LPWSTR,
) -> crate::types::NTSTATUS {
    use crate::ntdll::{STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY, STATUS_SUCCESS};
    const STATUS_INVALID_COMPUTER_NAME: i32 = 0xc000_0122u32 as i32;
    if names.is_null() || !crate::kernel32::memory::guest_io_accessible(names as usize, 8, true) {
        return STATUS_INVALID_PARAMETER;
    }
    names.write_unaligned(std::ptr::null_mut());
    if !server.is_null() && local_request(server).is_err() {
        return STATUS_INVALID_COMPUTER_NAME;
    }
    let domains = crate::advapi32::outbound_trust_names();
    let units = (1 + domains.iter().map(|name| name.len() + 1).sum::<usize>()).max(2);
    let Ok(bytes) = u32::try_from(units * 2) else { return STATUS_NO_MEMORY };
    let mut buffer = std::ptr::null_mut();
    if NetApiBufferAllocate(bytes, &mut buffer) != NERR_SUCCESS {
        return STATUS_NO_MEMORY;
    }
    let mut cursor = buffer.cast::<u16>();
    for domain in domains {
        for unit in domain {
            cursor.write_unaligned(unit);
            cursor = cursor.add(1);
        }
        cursor.write_unaligned(0);
        cursor = cursor.add(1);
    }
    cursor.write_unaligned(0);
    if units == 2 {
        cursor.add(1).write_unaligned(0);
    }
    names.write_unaligned(buffer.cast());
    STATUS_SUCCESS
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

// This process owns share metadata, but has no transport that can create
// an SMB session. Only publish an empty page while that invariant holds.
// [MS-SRVS] NetrSessionEnum (opnum 12) defines separate outcomes for a
// missing qualifier and for a resume index beyond the end of the list.
fn session_page_status(
    shares: &[ShareRecord],
    resume: DWORD,
    client_filter: bool,
    user_filter: bool,
) -> DWORD {
    const NERR_CLIENT_NAME_NOT_FOUND: DWORD = NERR_BASE + 212;
    if shares.iter().any(|share| share.current_uses != 0) {
        log::warn!("netapi32!NetSessionEnum: connected session details unsupported");
        return ERROR_NOT_SUPPORTED;
    }
    if resume != 0 {
        return NERR_SUCCESS;
    }
    if client_filter {
        NERR_CLIENT_NAME_NOT_FOUND
    } else if user_filter {
        NERR_USER_NOT_FOUND
    } else {
        NERR_SUCCESS
    }
}

pub unsafe extern "win64" fn NetSessionEnum(
    servername: LPCWSTR,
    unc_client: LPCWSTR,
    username: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    _prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resume_handle: *mut DWORD,
) -> DWORD {
    if !bufptr.is_null() {
        bufptr.write_unaligned(std::ptr::null_mut());
    }
    if !entriesread.is_null() {
        entriesread.write_unaligned(0);
    }
    if !totalentries.is_null() {
        totalentries.write_unaligned(0);
    }
    if bufptr.is_null() || entriesread.is_null() || totalentries.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    if !matches!(level, 0 | 1 | 2 | 10 | 502) {
        return ERROR_INVALID_LEVEL;
    }
    if validate_servername(servername) != Ok(true) {
        return NERR_INVALID_COMPUTER;
    }
    // 1,024 code units including the terminator. Empty qualifiers are
    // equivalent to absent qualifiers. Never resolve client or user names.
    const LIMIT: usize = 1024;
    let client = crate::strings::read_wide_units_z(unc_client, LIMIT);
    if !client.is_empty() && !client.starts_with(&[u16::from(b'\\'); 2]) {
        return NERR_INVALID_COMPUTER;
    }
    let user = crate::strings::read_wide_units_z(username, LIMIT);
    if client.len() == LIMIT || user.len() == LIMIT {
        return ERROR_INVALID_PARAMETER;
    }
    let resume = if resume_handle.is_null() {
        0
    } else {
        resume_handle.read_unaligned()
    };
    let state = sam_state().lock().unwrap_or_else(|e| e.into_inner());
    session_page_status(&state.shares, resume, !client.is_empty(), !user.is_empty())
}

pub unsafe extern "win64" fn NetGroupGetInfo(
    servername: LPCWSTR,
    groupname: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    if groupname.is_null() || bufptr.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(std::ptr::null_mut());
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    let layout = match accounts::Layout::group(level) {
        Ok(layout) => layout,
        Err(e) => return e,
    };
    let group = match accounts::group(&read_wide_z(groupname, DEFAULT_MAX_STR_LEN)) {
        Ok(group) => group,
        Err(e) => return e,
    };
    match layout.pack(&[group], 0, MAX_PREFERRED_LENGTH) {
        Ok((buffer, 1)) => {
            bufptr.write_unaligned(buffer);
            NERR_SUCCESS
        }
        Ok(_) => ERROR_NOT_ENOUGH_MEMORY,
        Err(e) => e,
    }
}

// The public Win64 lmaccess.h ABI uses PDWORD_PTR for both global group
// enumerators, even though the Wine NetGroupEnum stub declares LPDWORD.
unsafe fn enumerate_accounts(
    servername: LPCWSTR,
    query: accounts::Query,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resume_handle: *mut usize,
) -> DWORD {
    if bufptr.is_null() || entriesread.is_null() || totalentries.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    bufptr.write_unaligned(std::ptr::null_mut());
    entriesread.write_unaligned(0);
    totalentries.write_unaligned(0);
    match validate_servername(servername) {
        Ok(true) => {}
        Ok(false) => return NERR_INVALID_COMPUTER,
        Err(e) => return e,
    }
    let (layout, rows) = match query.fetch(level) {
        Ok(rows) => rows,
        Err(e) => return e,
    };
    let start = if resume_handle.is_null() {
        0
    } else {
        resume_handle.read_unaligned()
    };
    let remaining = rows.get(start..).unwrap_or_default();
    let Ok(total) = DWORD::try_from(remaining.len()) else {
        return ERROR_NOT_ENOUGH_MEMORY;
    };
    let (buffer, count) = match layout.pack(remaining, start, prefmaxlen) {
        Ok(page) => page,
        Err(e) => return e,
    };
    bufptr.write_unaligned(buffer);
    entriesread.write_unaligned(count as DWORD);
    totalentries.write_unaligned(total);
    let more = count < remaining.len();
    if !resume_handle.is_null() {
        resume_handle.write_unaligned(if more { start + count } else { 0 });
    }
    if more {
        ERROR_MORE_DATA
    } else {
        NERR_SUCCESS
    }
}

pub unsafe extern "win64" fn NetGroupEnum(
    servername: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resume_handle: *mut usize,
) -> DWORD {
    enumerate_accounts(
        servername,
        accounts::Query::Groups,
        level,
        bufptr,
        prefmaxlen,
        entriesread,
        totalentries,
        resume_handle,
    )
}

pub unsafe extern "win64" fn NetGroupGetUsers(
    servername: LPCWSTR,
    groupname: LPCWSTR,
    level: DWORD,
    bufptr: *mut *mut u8,
    prefmaxlen: DWORD,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resume_handle: *mut usize,
) -> DWORD {
    enumerate_accounts(
        servername,
        accounts::Query::Members(groupname),
        level,
        bufptr,
        prefmaxlen,
        entriesread,
        totalentries,
        resume_handle,
    )
}

pub unsafe extern "win64" fn DavGetHTTPFromUNCPath(
    unc_path: LPCWSTR,
    buf: LPWSTR,
    buflen: *mut DWORD,
) -> DWORD {
    dav::convert(unc_path, buf, buflen, dav::http)
}

pub unsafe extern "win64" fn DavGetUNCFromHTTPPath(
    http_path: LPCWSTR,
    buf: LPWSTR,
    buflen: *mut DWORD,
) -> DWORD {
    dav::convert(http_path, buf, buflen, dav::unc)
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
    netbios_helpers::netbios(pncb)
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::dsrole::DSROLE_ROLE_STANDALONE_WORKSTATION;
    use crate::strings::to_wide_z;

    // Exercise each export through its registered pointer. The same Rust function can
    // have different addresses in separate optimized codegen units.
    macro_rules! resolve {
        ($name:ident, $abi:ty) => {{
            let _: $abi = $name;
            let entry = crate::lookup("netapi32.dll", stringify!($name)).expect(stringify!($name));
            assert!(!entry.is_null());
            std::mem::transmute::<*const (), $abi>(entry)
        }};
    }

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
    fn netp_string_allocations_roundtrip_odd_inputs_and_free_on_the_netapi_heap() {
        unsafe {
            let from_oem = resolve!(
                NetpAllocWStrFromStr,
                unsafe extern "win64" fn(LPCSTR) -> LPWSTR
            );
            let to_oem = resolve!(
                NetpAllocStrFromWStr,
                unsafe extern "win64" fn(LPCWSTR) -> LPSTR
            );
            let duplicate = resolve!(
                NetpAllocWStrFromWStr,
                unsafe extern "win64" fn(LPCWSTR) -> LPWSTR
            );
            let saved = crate::teb::last_error();
            crate::teb::set_last_error(0xabcde);
            assert!(from_oem(std::ptr::null()).is_null());
            assert!(to_oem(std::ptr::null()).is_null());
            assert!(duplicate(std::ptr::null()).is_null());

            let mut storage = [0xbbu8; 66];
            let input = storage.as_mut_ptr().add(1).cast::<u16>();
            for text in ["", "café", "部門😀"] {
                write_wide_z(input, 32, text);
                let copy = duplicate(input);
                let oem = to_oem(input);
                assert!(!copy.is_null() && !oem.is_null());
                input.write_unaligned(0x7b);
                assert_eq!(read_wide_z(copy, 32), text);
                let mut expected = text.as_bytes().to_vec();
                expected.push(0);
                assert_eq!(std::slice::from_raw_parts(oem, expected.len()), expected);
                let decoded = from_oem(oem);
                assert!(!decoded.is_null());
                assert_eq!(NetApiBufferFree(oem.cast()), NERR_SUCCESS);
                assert_eq!(read_wide_z(decoded, 32), text);
                for allocation in [copy, decoded] {
                    let mut size = 0;
                    assert_eq!(NetApiBufferSize(allocation.cast(), &mut size), NERR_SUCCESS);
                    assert!(size as usize >= wstr_bytes(text));
                    assert_eq!(NetApiBufferFree(allocation.cast()), NERR_SUCCESS);
                }
            }
            input.write_unaligned(0xd800);
            input.add(1).write_unaligned(0);
            let copy = duplicate(input);
            assert!(!copy.is_null());
            assert_eq!(copy.read_unaligned(), 0xd800);
            assert_eq!(copy.add(1).read_unaligned(), 0);
            assert_eq!(NetApiBufferFree(copy.cast()), NERR_SUCCESS);
            assert_eq!((storage[0], storage[65]), (0xbb, 0xbb));
            // Both source and destination must fit the RTL counted lengths.
            let mut too_many_bytes = vec![b'x'; 0x10000];
            too_many_bytes[0xffff] = 0;
            assert!(from_oem(too_many_bytes.as_ptr()).is_null());
            too_many_bytes[0x7fff] = 0;
            assert!(from_oem(too_many_bytes.as_ptr()).is_null());
            assert!(to_oem(to_wide_z(&"x".repeat(0x7fff)).as_ptr()).is_null());
            assert!(to_oem(to_wide_z(&"語".repeat(22_000)).as_ptr()).is_null());
            assert_eq!(crate::teb::last_error(), 0xabcde);
            crate::teb::set_last_error(saved);
        }
    }

    #[test]
    fn configuration_string_count_stops_at_the_empty_entry() {
        unsafe {
            let count = resolve!(
                NetpTStrArrayEntryCount,
                unsafe extern "win64" fn(LPCWSTR) -> DWORD
            );
            assert_eq!(count(std::ptr::null()), 0);
            assert_eq!(count([0u16].as_ptr()), 0);
            let mut storage = [0xa5u8; 66];
            let input = storage.as_mut_ptr().add(1).cast::<u16>();
            for (text, entries) in [("\0junk", 0), ("a\0", 1), ("étage\0語\0😀\0\0ignored", 3)]
            {
                write_wide_z(input, 32, text);
                assert_eq!(count(input), entries);
            }
            assert_eq!((storage[0], storage[65]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn workstation_names_use_the_same_unicode_comparison_as_qualified_accounts() {
        let machine = "Büro機";
        for server in ["", ".", "localhost", r"\\127.0.0.1", "BÜRO機", r"\\büro機"] {
            assert_eq!(local_server_name(server, machine), Ok(true));
        }
        assert_eq!(local_server_name(r"\\büro機2", machine), Ok(false));
        assert_eq!(
            local_server_name(r"\büro機", machine),
            Err(ERROR_INVALID_NAME)
        );
        assert_eq!(local_server_name(r"\\", machine), Err(ERROR_INVALID_NAME));
        unsafe {
            assert_eq!(
                validate_servername([0xd800, 0].as_ptr()),
                Err(ERROR_INVALID_NAME)
            );
            let long = to_wide_z(&format!(r"\\{}", "x".repeat(261)));
            assert_eq!(validate_servername(long.as_ptr()), Err(ERROR_INVALID_NAME));
        }
    }

    #[test]
    fn setup_dns_machine_validation_is_local_and_syntactic_only() {
        unsafe {
            let validate = resolve!(
                NetValidateName,
                unsafe extern "win64" fn(LPCWSTR, LPCWSTR, LPCWSTR, LPCWSTR, i32) -> DWORD
            );
            assert_eq!(
                crate::lookup("wkscli.dll", "NetValidateName"),
                crate::lookup("netapi32.dll", "NetValidateName")
            );
            let nil = std::ptr::null();
            let local = to_wide_z(r"\\localhost");
            let mut storage = [0x65u8; 516];
            let input = storage.as_mut_ptr().add(1).cast::<u16>();
            let check = |text: &str| {
                write_wide_z(input, 257, text);
                validate(local.as_ptr(), input, nil, nil, 5)
            };
            let saved = crate::teb::last_error();
            crate::teb::set_last_error(0xabcd);
            for host in ["pc", "work-42.example.invalid", "node.example.invalid."] {
                assert_eq!(check(host), NERR_SUCCESS, "{host}");
            }
            let label = "x".repeat(63);
            // RFC 1035 section 2.3.4 counts each label length and the
            // terminating root. Four 63-byte labels would take 257 octets.
            let limit = format!("{label}.{label}.{label}.{}", "x".repeat(61));
            assert_eq!(check(&limit), NERR_SUCCESS);
            assert_eq!(check(&format!("{limit}.")), NERR_SUCCESS);
            for suffix in ["x", "x.", "xx", "xx."] {
                assert_eq!(check(&format!("{limit}{suffix}")), ERROR_INVALID_NAME);
            }
            assert_eq!(check(&"x".repeat(64)), ERROR_INVALID_NAME);
            for host in ["", ".", ".name", "pc..example", "pc\t", "!bad\u{1f}"] {
                assert_eq!(check(host), ERROR_INVALID_NAME, "{host}");
            }
            for host in ["pc name", "*.example", "pc@name", "name/host"] {
                assert_eq!(check(host), 9560, "{host}");
            }
            for host in ["pc_name", "hôte", "pc\u{7f}"] {
                assert_eq!(check(host), 9556, "{host}");
            }
            assert_eq!((storage[0], storage[515]), (0x65, 0x65));
            let name = to_wide_z("pc.example.invalid");
            let name = name.as_ptr();
            assert_eq!(validate(nil, name, nil, nil, 5), NERR_SUCCESS);
            assert_eq!(validate(nil, nil, nil, nil, 5), ERROR_INVALID_PARAMETER);
            for kind in [i32::MIN, -1, 0, 6, i32::MAX] {
                assert_eq!(validate(nil, name, nil, nil, kind), ERROR_INVALID_PARAMETER);
            }
            for kind in 1..=4 {
                assert_eq!(validate(nil, name, nil, nil, kind), ERROR_NOT_SUPPORTED);
            }
            for (account, password) in [(name, nil), (nil, name), (name, name)] {
                assert_eq!(
                    validate(nil, name, account, password, 5),
                    ERROR_NOT_SUPPORTED
                );
            }
            assert_eq!(
                validate(
                    to_wide_z(r"\\elsewhere.invalid").as_ptr(),
                    name,
                    nil,
                    nil,
                    5
                ),
                0x8001_011c
            );
            assert_eq!(
                validate(to_wide_z(r"\bad").as_ptr(), name, nil, nil, 5),
                1210
            );
            assert_eq!(crate::teb::last_error(), 0xabcd);
            crate::teb::set_last_error(saved);
        }
    }

    #[test]
    fn unc_computer_predicate_only_accepts_a_single_computer_component() {
        unsafe {
            let is_unc = resolve!(
                NetpIsUncComputerNameValid,
                unsafe extern "win64" fn(LPCWSTR) -> BOOL
            );
            assert_eq!(is_unc(std::ptr::null()), 0);
            let mut storage = [0x55u8; 526];
            let name = storage.as_mut_ptr().add(1).cast::<u16>();
            for valid in [r"\\workstation", r"\\test.invalid", r"\\hôte"] {
                write_wide_z(name, 262, valid);
                assert_eq!(is_unc(name), 1, "{valid}");
            }
            for invalid in [
                "",
                r"\\",
                "workstation",
                r"\workstation",
                r"\\.",
                r"\\*",
                r"\\host\",
                r"\\host\share",
                r"\\host/path",
                r"\\ host",
                r"\\host ",
                r"\\bad?host",
            ] {
                write_wide_z(name, 262, invalid);
                assert_eq!(is_unc(name), 0, "{invalid}");
            }
            write_wide_z(name, 262, &format!(r"\\{}", "a".repeat(259)));
            assert_eq!(is_unc(name), 0);
            assert_eq!((storage[0], storage[525]), (0x55, 0x55));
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
    fn buffer_boundaries_preserve_last_error_and_payload() {
        unsafe {
            let mut block_slot = [0xedu8; 10];
            let mut size_slot = [0xedu8; 6];
            let out = block_slot.as_mut_ptr().add(1).cast::<LPVOID>();
            let size = size_slot.as_mut_ptr().add(1).cast::<DWORD>();
            let saved = crate::teb::last_error();
            crate::teb::set_last_error(0xdead_beef);
            assert_eq!(
                NetApiBufferAllocate(0, std::ptr::null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(crate::teb::last_error(), 0xdead_beef);
            crate::teb::set_last_error(saved);

            assert_eq!(NetApiBufferAllocate(0, out), NERR_SUCCESS);
            let zero = out.read_unaligned();
            assert!(!zero.is_null());
            assert_eq!(NetApiBufferSize(zero, size), NERR_SUCCESS);
            assert_eq!(size.read_unaligned(), 0);
            assert_eq!(NetApiBufferFree(zero), NERR_SUCCESS);

            assert_eq!(
                NetApiBufferReallocate(std::ptr::null_mut(), 7, out),
                NERR_SUCCESS
            );
            let original = out.read_unaligned();
            original.cast::<u8>().add(6).write(0x41);
            assert_eq!(NetApiBufferReallocate(original, 41, out), NERR_SUCCESS);
            let resized = out.read_unaligned();
            assert_eq!(resized.cast::<u8>().add(6).read(), 0x41);
            assert_eq!(NetApiBufferSize(resized, size), NERR_SUCCESS);
            assert_eq!(size.read_unaligned(), 41);
            assert_eq!(NetApiBufferReallocate(resized, 0, out), NERR_SUCCESS);
            assert!(out.read_unaligned().is_null());
            assert_eq!(
                [block_slot[0], block_slot[9], size_slot[0], size_slot[5]],
                [0xed; 4]
            );

            assert!(matches!(
                NetBufPacker::alloc(1 << 32, 0),
                Err(ERROR_NOT_ENOUGH_MEMORY)
            ));
            assert!(matches!(
                NetBufPacker::alloc(4, 5),
                Err(ERROR_INVALID_PARAMETER)
            ));
        }
    }

    #[test]
    fn packing_rejects_size_mismatches_before_publishing_guest_pointers() {
        unsafe {
            let mut short = NetBufPacker::alloc(13, 8).unwrap();
            let mut out = short.base();
            // A supplementary character and terminator need six bytes.
            assert!(short.push_wstr("😀").is_null());
            assert!(short.push_bytes(&[1]).is_null());
            assert_eq!(short.publish(&mut out), NERR_INTERNAL_ERROR);
            assert!(out.is_null());

            let mut overflow = NetBufPacker::alloc(16, 8).unwrap();
            assert!(overflow.reserve(usize::MAX).is_none());
            assert_eq!(overflow.finish(), Err(NERR_INTERNAL_ERROR));
            let mut missing = NetBufPacker::alloc(16, 8).unwrap();
            assert!(!missing.push_bytes(&[1, 2, 3, 4]).is_null());
            assert_eq!(missing.finish(), Err(NERR_INTERNAL_ERROR));

            let mut exact = NetBufPacker::alloc(17, 8).unwrap();
            let bytes = exact.push_bytes(&[1, 2, 3]);
            let name = exact.push_wstr("😀");
            assert_eq!(exact.publish(&mut out), NERR_SUCCESS);
            assert_eq!(bytes, out.add(8));
            assert_eq!(name, out.add(11).cast::<u16>());
            assert_eq!(read_wide_z(name, 3), "😀");
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);
        }
    }

    #[test]
    fn disk_list_uses_guest_mounts_and_win32_entry_width() {
        unsafe {
            let disk_enum = resolve!(
                NetServerDiskEnum,
                unsafe extern "win64" fn(
                    LPCWSTR,
                    DWORD,
                    *mut *mut u8,
                    DWORD,
                    *mut DWORD,
                    *mut DWORD,
                    *mut DWORD,
                ) -> DWORD
            );
            let mask = crate::kernel32::file::GetLogicalDrives();
            let expected: Vec<_> = (0..26u8)
                .filter(|&i| mask & (1 << i) != 0)
                .map(|i| u16::from(b'A' + i))
                .collect();
            let mut storage = [0xa5u8; 22];
            let out = storage.as_mut_ptr().add(1).cast::<*mut u8>();
            let read = storage.as_mut_ptr().add(9).cast::<DWORD>();
            let total = read.add(1);
            let resume = total.add(1);
            resume.write_unaligned(0);
            let local = to_wide_z(r"\\localhost");
            assert_eq!(
                disk_enum(local.as_ptr(), 0, out, 1, read, total, resume),
                NERR_SUCCESS
            );
            let count = expected.len() as DWORD;
            assert!(count >= 1);
            assert_eq!(
                (read.read_unaligned(), total.read_unaligned()),
                (count, count)
            );
            assert_eq!(resume.read_unaligned(), 0);
            let raw = out.read_unaligned();
            let mut size = 0;
            assert_eq!(NetApiBufferSize(raw.cast(), &mut size), NERR_SUCCESS);
            assert_eq!(size, 6 * count + 2);
            for (i, &drive) in expected.iter().enumerate() {
                let record = raw.cast::<[u16; 3]>().add(i).read_unaligned();
                assert_eq!(record, [drive, u16::from(b':'), 0]);
            }
            assert_eq!(
                raw.cast::<u16>().add(expected.len() * 3).read_unaligned(),
                0
            );
            assert_eq!(NetApiBufferFree(raw.cast()), NERR_SUCCESS);

            resume.write_unaligned(count);
            assert_eq!(
                disk_enum(std::ptr::null(), 0, out, 0, read, total, resume),
                NERR_SUCCESS
            );
            assert!(out.read_unaligned().is_null());
            assert_eq!(
                (
                    read.read_unaligned(),
                    total.read_unaligned(),
                    resume.read_unaligned()
                ),
                (0, 0, 0)
            );
            let remote = to_wide_z(r"\\outside.invalid");
            assert_eq!(
                disk_enum(remote.as_ptr(), 0, out, 0, read, total, resume),
                ERROR_NOT_SUPPORTED
            );
            assert_eq!(
                disk_enum(local.as_ptr(), 1, out, 0, read, total, resume),
                ERROR_INVALID_LEVEL
            );
            assert_eq!((storage[0], storage[21]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn share_and_capability_queries_only_write_on_success() {
        unsafe {
            let share = resolve!(
                NetShareCheck,
                unsafe extern "win64" fn(LPCWSTR, LPCWSTR, *mut DWORD) -> DWORD
            );
            let supports = resolve!(
                NetRemoteComputerSupports,
                unsafe extern "win64" fn(LPCWSTR, DWORD, *mut DWORD) -> DWORD
            );
            let mut storage = [0xfcu8; 6];
            let out = storage.as_mut_ptr().add(1).cast::<DWORD>();
            let local = std::ptr::null();
            let remote = to_wide_z(r"\\outside.invalid");
            assert_eq!(share(local, to_wide_z("c:").as_ptr(), out), NERR_SUCCESS);
            assert_eq!(out.read_unaligned(), STYPE_DISKTREE | STYPE_SPECIAL);
            assert_eq!(
                share(local, to_wide_z("IPC$").as_ptr(), out),
                NERR_DEVICE_NOT_SHARED
            );
            assert_eq!(share(local, std::ptr::null(), out), ERROR_INVALID_PARAMETER);
            assert_eq!(out.read_unaligned(), STYPE_SPECIAL);
            assert_eq!(supports(local, 0x0e, out), NERR_SUCCESS);
            assert_eq!(out.read_unaligned(), 0);
            assert_eq!(supports(local, u32::MAX, out), NERR_SUCCESS);
            assert_eq!(out.read_unaligned(), 0x10);
            assert_eq!(supports(local, 0, out), ERROR_INVALID_PARAMETER);
            assert_eq!(supports(remote.as_ptr(), 0x10, out), ERROR_NOT_SUPPORTED);
            assert_eq!(out.read_unaligned(), 0x10);
            assert_eq!((storage[0], storage[5]), (0xfc, 0xfc));
        }
    }

    #[test]
    fn display_index_matches_sorted_pages_and_prefix_lower_bounds() {
        unsafe {
            let search = resolve!(
                NetGetDisplayInformationIndex,
                unsafe extern "win64" fn(LPCWSTR, DWORD, LPCWSTR, *mut DWORD) -> DWORD
            );
            let server = std::ptr::null();
            let mut storage = [0xddu8; 32];
            let prefix = storage.as_mut_ptr().add(1).cast::<u16>();
            let index = storage.as_mut_ptr().add(15).cast::<DWORD>();
            let count = index.add(1);
            let out = storage.as_mut_ptr().add(23).cast::<LPVOID>();
            write_wide_z(prefix, 7, "gUe");
            assert_eq!(search(server, 1, prefix, index), NERR_SUCCESS);
            let start = index.read_unaligned();
            assert_eq!(
                NetQueryDisplayInformation(server, 1, start, 1, 0, count, out),
                ERROR_MORE_DATA
            );
            assert!(out.read_unaligned().is_null());
            assert_eq!(count.read_unaligned(), 0);

            let status = NetQueryDisplayInformation(server, 1, start, 1, MAX_PREFERRED_LENGTH, count, out);
            assert!(matches!(status, NERR_SUCCESS | ERROR_MORE_DATA));
            assert_eq!(count.read_unaligned(), 1);
            let buf = out.read_unaligned();
            let entry = buf.cast::<NetDisplayUser>().read_unaligned();
            assert!(read_wide_z(entry.usri1_name, 256)
                .to_uppercase()
                .starts_with("GUE"));
            assert_eq!(entry.usri1_next_index, start + 1);
            assert_ne!(entry.usri1_flags & UF_NORMAL_ACCOUNT, 0);
            assert_eq!(NetApiBufferFree(buf), NERR_SUCCESS);

            // The next alphabetically greater entry is also a valid result.
            write_wide_z(prefix, 7, "A");
            assert_eq!(search(server, 1, prefix, index), NERR_SUCCESS);
            let start = index.read_unaligned();
            let status = NetQueryDisplayInformation(server, 1, start, 1000, MAX_PREFERRED_LENGTH, count, out);
            assert!(matches!(status, NERR_SUCCESS | ERROR_MORE_DATA));
            let count_read = count.read_unaligned();
            assert!((2..=100).contains(&count_read));
            let buf = out.read_unaligned();
            let mut prev = String::from("A");
            for i in 0..count_read {
                let user = buf.cast::<NetDisplayUser>().add(i as usize).read_unaligned();
                let name = read_wide_z(user.usri1_name, 256);
                assert!(!accounts::compare(&name, &prev).is_lt());
                assert_eq!(user.usri1_next_index, start + i + 1);
                prev = name;
            }
            assert_eq!(NetApiBufferFree(buf), NERR_SUCCESS);
            write_wide_z(prefix, 7, "\u{ffff}");
            assert_eq!(search(server, 1, prefix, index), ERROR_NO_MORE_ITEMS);
            assert_eq!(search(server, 4, prefix, index), ERROR_INVALID_LEVEL);
            assert_eq!(
                search(server, 1, std::ptr::null(), index),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                search(to_wide_z(r"\\outside.invalid").as_ptr(), 1, prefix, index),
                NERR_INVALID_COMPUTER
            );
            assert_eq!((storage[0], storage[31]), (0xdd, 0xdd));
        }
    }

    #[test]
    fn global_group_info_and_display_share_the_sam_rid_and_sid() {
        unsafe {
            let info = resolve!(
                NetGroupGetInfo,
                unsafe extern "win64" fn(LPCWSTR, LPCWSTR, DWORD, *mut *mut u8) -> DWORD
            );
            let server = std::ptr::null();
            let name = to_wide_z("nOnE");
            let mut buf = std::ptr::null_mut();
            for level in 0..=3 {
                assert_eq!(info(server, name.as_ptr(), level, &mut buf), NERR_SUCCESS);
                assert_eq!(read_wide_z(buf.cast::<LPWSTR>().read_unaligned(), 32), "None");
                if level != 0 {
                    assert_eq!(
                        read_wide_z(buf.add(8).cast::<LPWSTR>().read_unaligned(), 64),
                        "Ordinary users"
                    );
                }
                if level == 2 {
                    assert_eq!(buf.add(16).cast::<[DWORD; 2]>().read_unaligned(), [513, 7]);
                } else if level == 3 {
                    let sid = buf.add(16).cast::<*mut u8>().read_unaligned();
                    assert_eq!(sid, buf.add(32));
                    assert_eq!(sid.cast::<[u8; 28]>().read_unaligned(), make_user_sid(513));
                    assert_eq!(buf.add(24).cast::<DWORD>().read_unaligned(), 7);
                }
                assert_eq!(NetApiBufferFree(buf.cast()), NERR_SUCCESS);
            }
            let (mut index, mut count) = (u32::MAX, 0);
            assert_eq!(
                NetGetDisplayInformationIndex(server, 3, name.as_ptr(), &mut index),
                NERR_SUCCESS
            );
            let mut page = std::ptr::null_mut();
            let status =
                NetQueryDisplayInformation(server, 3, index, 1, MAX_PREFERRED_LENGTH, &mut count, &mut page);
            assert!(matches!(status, NERR_SUCCESS | ERROR_MORE_DATA));
            assert_eq!(count, 1);
            let fields = page.cast::<u8>().add(16).cast::<[DWORD; 3]>().read_unaligned();
            assert_eq!(fields, [513, 7, index + 1]);
            assert_eq!(NetApiBufferFree(page), NERR_SUCCESS);
            assert_eq!(info(server, name.as_ptr(), 4, &mut buf), ERROR_INVALID_LEVEL);
            assert!(buf.is_null());
            assert_eq!(
                info(server, to_wide_z("Administrators").as_ptr(), 1, &mut buf),
                NERR_GROUP_NOT_FOUND
            );
            assert!(buf.is_null());
        }
    }

    #[test]
    fn global_group_member_paging_uses_pointer_sized_resume_and_complete_records() {
        unsafe {
            let groups = resolve!(
                NetGroupEnum,
                unsafe extern "win64" fn(
                    LPCWSTR,
                    DWORD,
                    *mut *mut u8,
                    DWORD,
                    *mut DWORD,
                    *mut DWORD,
                    *mut usize,
                ) -> DWORD
            );
            let members = resolve!(
                NetGroupGetUsers,
                unsafe extern "win64" fn(
                    LPCWSTR,
                    LPCWSTR,
                    DWORD,
                    *mut *mut u8,
                    DWORD,
                    *mut DWORD,
                    *mut DWORD,
                    *mut usize,
                ) -> DWORD
            );
            let mut storage = [0xa5u8; 26];
            let out = storage.as_mut_ptr().add(1).cast::<*mut u8>();
            let read = storage.as_mut_ptr().add(9).cast::<DWORD>();
            let total = read.add(1);
            let resume = storage.as_mut_ptr().add(17).cast::<usize>();
            let server = std::ptr::null();
            resume.write_unaligned(1usize << 32);
            assert_eq!(
                groups(server, 0, out, MAX_PREFERRED_LENGTH, read, total, resume),
                NERR_SUCCESS
            );
            assert!(out.read_unaligned().is_null());
            assert_eq!(
                (
                    read.read_unaligned(),
                    total.read_unaligned(),
                    resume.read_unaligned()
                ),
                (0, 0, 0)
            );
            assert_eq!(groups(server, 0, out, 1, read, total, resume), ERROR_MORE_DATA);
            assert!(total.read_unaligned() >= 1);
            assert_eq!(read.read_unaligned(), 0);
            assert_eq!(
                groups(server, 0, out, MAX_PREFERRED_LENGTH, read, total, resume),
                NERR_SUCCESS
            );
            let raw = out.read_unaligned();
            assert_eq!(read_wide_z(raw.cast::<LPWSTR>().read_unaligned(), 40), "None");
            assert_eq!(NetApiBufferFree(raw.cast()), NERR_SUCCESS);
            let name = to_wide_z("None");
            let first_size = (16 + wstr_bytes("Administrator")) as DWORD;
            assert_eq!(
                members(server, name.as_ptr(), 1, out, first_size - 1, read, total, resume),
                ERROR_MORE_DATA
            );
            assert!(out.read_unaligned().is_null());
            assert_eq!(resume.read_unaligned(), 0);
            assert_eq!(
                members(server, name.as_ptr(), 1, out, first_size, read, total, resume),
                ERROR_MORE_DATA
            );
            assert_eq!((read.read_unaligned(), resume.read_unaligned()), (1, 1));
            let entries = total.read_unaligned();
            let raw = out.read_unaligned();
            assert_eq!(
                read_wide_z(raw.cast::<LPWSTR>().read_unaligned(), 40),
                "Administrator"
            );
            assert_eq!(raw.add(8).cast::<DWORD>().read_unaligned(), 7);
            assert_eq!(NetApiBufferFree(raw.cast()), NERR_SUCCESS);
            assert_eq!(
                members(
                    server,
                    name.as_ptr(),
                    0,
                    out,
                    MAX_PREFERRED_LENGTH,
                    read,
                    total,
                    resume
                ),
                NERR_SUCCESS
            );
            assert_eq!(
                (
                    read.read_unaligned(),
                    total.read_unaligned(),
                    resume.read_unaligned()
                ),
                (entries - 1, entries - 1, 0)
            );
            let raw = out.read_unaligned();
            assert_eq!(read_wide_z(raw.cast::<LPWSTR>().read_unaligned(), 40), "Guest");
            assert_eq!(NetApiBufferFree(raw.cast()), NERR_SUCCESS);
            assert_eq!(
                members(server, name.as_ptr(), 2, out, 0, read, total, resume),
                ERROR_INVALID_LEVEL
            );
            assert_eq!(
                members(server, std::ptr::null(), 0, out, 0, read, total, resume),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!((storage[0], storage[25]), (0xa5, 0xa5));
        }
    }

    #[test]
    fn lan_manager_names_check_utf16_lengths_and_per_type_rules() {
        unsafe {
            let validate = resolve!(
                NetpwNameValidate,
                unsafe extern "win64" fn(LPCWSTR, DWORD, DWORD) -> DWORD
            );
            let via_server = resolve!(
                I_NetNameValidate,
                unsafe extern "win64" fn(LPCWSTR, LPCWSTR, DWORD, DWORD) -> DWORD
            );
            let local = to_wide_z(r"\\localhost");
            let mut storage = [0xebu8; 526];
            let name = storage.as_mut_ptr().add(1).cast::<u16>();
            for (kind, limit) in [
                (1, 256),
                (3, 256),
                (4, 260),
                (5, 16),
                (6, 15),
                (7, 80),
                (8, 260),
                (9, 80),
                (10, 15),
                (11, 260),
                (13, 15),
            ] {
                let mut text = "a".repeat(limit - 1);
                text.push(if kind == NAMETYPE_MESSAGEDEST { '*' } else { 'a' });
                write_wide_z(name, 262, &text);
                assert_eq!(
                    via_server(local.as_ptr(), name, kind, 0),
                    NERR_SUCCESS,
                    "kind {kind}"
                );
                text.insert(0, 'a');
                write_wide_z(name, 262, &text);
                assert_eq!(validate(name, kind, 0), ERROR_INVALID_NAME, "kind {kind}");
            }
            assert_eq!((storage[0], storage[525]), (0xeb, 0xeb));
            for kind in [2, 12] {
                assert_eq!(validate(name, kind, 0), ERROR_NOT_SUPPORTED);
                assert_eq!(NetpwNameCompare(name, name, kind, 0), ERROR_NOT_SUPPORTED as LONG);
            }
            for (kind, input) in [
                (1, ""),
                (1, ". ."),
                (3, "bad\u{1f}"),
                (4, " host"),
                (4, "host "),
                (4, "*"),
                (6, "two words"),
                (9, "a/b"),
                (9, "a:b"),
                (11, "a*b"),
                (11, "**"),
                (13, "abcdefghijklmn😀"),
            ] {
                assert_eq!(validate(to_wide_z(input).as_ptr(), kind, 0), ERROR_INVALID_NAME);
            }
            assert_eq!(validate(to_wide_z("日本*").as_ptr(), 11, 0), NERR_SUCCESS);
            assert_eq!(validate(to_wide_z("a").as_ptr(), 14, 0), ERROR_INVALID_PARAMETER);
            assert_eq!(validate(to_wide_z("a").as_ptr(), 1, 1), ERROR_INVALID_PARAMETER);
            assert_eq!(validate(std::ptr::null(), 1, 0), ERROR_INVALID_PARAMETER);
            assert_eq!(
                via_server(to_wide_z(r"\\outside.invalid").as_ptr(), name, 1, 0),
                NERR_INVALID_COMPUTER
            );
        }
    }

    #[test]
    fn lan_manager_comparison_obeys_legacy_limits_and_signed_ordering() {
        unsafe {
            let compare = resolve!(
                NetpwNameCompare,
                unsafe extern "win64" fn(LPCWSTR, LPCWSTR, DWORD, DWORD) -> LONG
            );
            let via_server = resolve!(
                I_NetNameCompare,
                unsafe extern "win64" fn(LPCWSTR, LPCWSTR, LPCWSTR, DWORD, DWORD) -> LONG
            );
            let a = to_wide_z("équipe");
            let b = to_wide_z("ÉQUIPE");
            assert_eq!(via_server(std::ptr::null(), a.as_ptr(), b.as_ptr(), 3, 0), 0);
            assert_eq!(compare(a.as_ptr(), b.as_ptr(), 10, NAME_LM2), 0);
            assert_eq!(
                compare(a.as_ptr(), b.as_ptr(), 10, NAME_LM2 | NAME_ALREADY_CANONICAL),
                1
            );
            let a = to_wide_z("abcdefghijkl-A");
            let b = to_wide_z("abcdefghijkl-B");
            assert_eq!(compare(a.as_ptr(), b.as_ptr(), 9, 0), -1);
            assert_eq!(compare(b.as_ptr(), a.as_ptr(), 9, 0), 1);
            assert_eq!(compare(a.as_ptr(), b.as_ptr(), 9, NAME_LM2), 0);
            assert_eq!(
                compare(a.as_ptr(), b.as_ptr(), 9, 2),
                ERROR_INVALID_PARAMETER as LONG
            );
            assert_eq!(
                compare(a.as_ptr(), to_wide_z("bad:name").as_ptr(), 9, 0),
                ERROR_INVALID_PARAMETER as LONG
            );
        }
    }

    #[test]
    fn lan_manager_path_types_are_lexical_and_bound_the_input() {
        unsafe {
            let classify = resolve!(
                NetpwPathType,
                unsafe extern "win64" fn(LPCWSTR, *mut DWORD, DWORD) -> DWORD
            );
            let local = resolve!(
                I_NetPathType,
                unsafe extern "win64" fn(LPCWSTR, LPCWSTR, *mut DWORD, DWORD) -> DWORD
            );
            let mut data = [0xceu8; 6];
            let kind = data.as_mut_ptr().add(1).cast::<DWORD>();
            let server = to_wide_z(r"\\.");
            for (name, expected) in [
                (r"\\node", 4144),
                (r"\\*", 4145),
                (r"\\node\share", 4096),
                (r"\\node\share\?.txt", 4097),
                (r"\\.\C:\f*", 8199),
                (r"\data\file", 8194),
                (r"\data\*", 8195),
                (r"c:\name", 8198),
                (r"c:\dir\*.ext", 8199),
                (r"folder\name", 8192),
                (r"folder\?", 8193),
                ("a:", 16384),
                (r"\dev\Lpt9:", 16400),
                ("COM1", 16416),
            ] {
                let path = to_wide_z(name);
                assert_eq!(local(server.as_ptr(), path.as_ptr(), kind, 0), NERR_SUCCESS);
                assert_eq!(kind.read_unaligned(), expected, "{name}");
            }
            let wide = to_wide_z("é.txt");
            assert_eq!(classify(wide.as_ptr(), kind, 1), ERROR_NOT_SUPPORTED);
            assert_eq!(classify(wide.as_ptr(), kind, 0), NERR_SUCCESS);
            let legal = to_wide_z("file1234.txt");
            assert_eq!(classify(legal.as_ptr(), kind, 1), NERR_SUCCESS);
            assert_eq!(kind.read_unaligned(), 8192);
            assert_eq!(
                classify(to_wide_z("filename2.txt").as_ptr(), kind, 1),
                ERROR_INVALID_NAME
            );
            assert_eq!(
                classify(
                    to_wide_z(&format!(r"{}\{}", "a".repeat(130), "b".repeat(129))).as_ptr(),
                    kind,
                    0
                ),
                NERR_SUCCESS
            );
            assert_eq!(
                classify(
                    to_wide_z(&format!(r"{}\{}", "a".repeat(130), "b".repeat(130))).as_ptr(),
                    kind,
                    0
                ),
                ERROR_INVALID_NAME
            );
            for invalid in [
                "",
                r"\\",
                r"\\.",
                r"\\host\",
                r"\\*\folder",
                r"\dev\bogus",
                r"bad<name",
                r".\a:.",
            ] {
                assert_eq!(
                    classify(to_wide_z(invalid).as_ptr(), kind, 0),
                    ERROR_INVALID_NAME
                );
            }
            assert_eq!(classify(legal.as_ptr(), kind, 2), ERROR_INVALID_PARAMETER);
            assert_eq!(
                classify(legal.as_ptr(), std::ptr::null_mut(), 0),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                local(
                    to_wide_z(r"\\other.invalid").as_ptr(),
                    legal.as_ptr(),
                    kind,
                    0
                ),
                NERR_INVALID_COMPUTER
            );
            assert_eq!(kind.read_unaligned(), 8192);
            assert_eq!((data[0], data[5]), (0xce, 0xce));
        }
    }

    #[test]
    fn lan_manager_path_canonicalization_validates_byte_capacity_before_writing() {
        unsafe {
            let canonical = resolve!(
                NetpwPathCanonicalize,
                unsafe extern "win64" fn(
                    LPCWSTR,
                    LPWSTR,
                    DWORD,
                    LPCWSTR,
                    *mut DWORD,
                    DWORD,
                ) -> DWORD
            );
            let local = resolve!(
                I_NetPathCanonicalize,
                unsafe extern "win64" fn(
                    LPCWSTR,
                    LPCWSTR,
                    LPWSTR,
                    DWORD,
                    LPCWSTR,
                    *mut DWORD,
                    DWORD,
                ) -> DWORD
            );
            let mut storage = [0xa5u8; 116];
            let kind = storage.as_mut_ptr().add(1).cast::<DWORD>();
            let out = storage.as_mut_ptr().add(5).cast::<u16>();
            let name = to_wide_z(r"one/.././二.txt");
            let prefix = to_wide_z(r"c:\Base");
            let expected = r"c:\Base\二.txt";
            let required = (to_wide_z(expected).len() * 2) as DWORD;
            kind.write_unaligned(8192);
            assert_eq!(
                canonical(name.as_ptr(), out, required - 1, prefix.as_ptr(), kind, 0),
                NERR_BUF_TOO_SMALL
            );
            assert_eq!(kind.read_unaligned(), 8192);
            assert!(storage[5..].iter().all(|&b| b == 0xa5));
            assert_eq!(
                local(
                    std::ptr::null(),
                    name.as_ptr(),
                    out,
                    required,
                    prefix.as_ptr(),
                    kind,
                    0
                ),
                NERR_SUCCESS
            );
            assert_eq!(kind.read_unaligned(), 8198);
            assert_eq!(read_wide_z(out, 48), expected);
            assert_eq!(storage[0], 0xa5);
            assert!(storage[5 + required as usize..].iter().all(|&b| b == 0xa5));
            let no_prefix = std::ptr::null();
            let invalid = to_wide_z("bad|prefix");
            kind.write_unaligned(0);
            assert_eq!(
                canonical(name.as_ptr(), out, 64, invalid.as_ptr(), kind, 0),
                ERROR_INVALID_NAME
            );
            assert_eq!(
                canonical(name.as_ptr(), out, 64, no_prefix, kind, 2),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                canonical(name.as_ptr(), out, 64001, no_prefix, kind, 0),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(kind.read_unaligned(), 0);
            assert_eq!(read_wide_z(out, 48), expected);

            // In-place normalization must not overwrite any part of the
            // name until the complete UTF-16 input has been consumed.
            for (from, to, expected) in [
                ("com3:", "COM3", 16416),
                ("f:", "F:", 16384),
                (r"c:/a/../b", r"c:\b", 8198),
                (r"\\node\share\a\b\..\c", r"\\node\share\a\c", 4096),
            ] {
                kind.write_unaligned(0);
                write_wide_z(out, 48, from);
                assert_eq!(canonical(out, out, 96, no_prefix, kind, 0), NERR_SUCCESS);
                assert_eq!(read_wide_z(out, 48), to);
                assert_eq!(kind.read_unaligned(), expected);
            }
        }
    }

    #[test]
    fn lan_manager_path_comparison_honors_precanonicalized_names() {
        unsafe {
            let compare = resolve!(
                NetpwPathCompare,
                unsafe extern "win64" fn(LPCWSTR, LPCWSTR, DWORD, DWORD) -> LONG
            );
            let local = resolve!(
                I_NetPathCompare,
                unsafe extern "win64" fn(LPCWSTR, LPCWSTR, LPCWSTR, DWORD, DWORD) -> LONG
            );
            let left = to_wide_z("a/b/../x");
            let right = to_wide_z(r"a\x");
            let first = to_wide_z(r"a\w");
            assert_eq!(
                local(std::ptr::null(), left.as_ptr(), right.as_ptr(), 0, 0),
                0
            );
            assert_eq!(compare(left.as_ptr(), right.as_ptr(), 8192, 1), -1);
            assert_eq!(compare(first.as_ptr(), right.as_ptr(), 0, 0), -1);
            assert_eq!(compare(right.as_ptr(), first.as_ptr(), 0, 0), 1);
            assert_eq!(compare(to_wide_z("A:").as_ptr(), first.as_ptr(), 0, 0), 1);
            assert_eq!(
                compare(to_wide_z("|").as_ptr(), first.as_ptr(), 0, 0),
                ERROR_INVALID_NAME as LONG
            );
            assert_eq!(
                compare(left.as_ptr(), right.as_ptr(), 0, 2),
                ERROR_INVALID_PARAMETER as LONG
            );
            assert_eq!(
                local(
                    to_wide_z(r"\\other.invalid").as_ptr(),
                    left.as_ptr(),
                    right.as_ptr(),
                    0,
                    0
                ),
                NERR_INVALID_COMPUTER as LONG
            );
        }
    }

    #[test]
    fn local_alias_namespace_rejects_alias_group_and_user_collisions() {
        unsafe {
            let add = resolve!(
                NetLocalGroupAdd,
                unsafe extern "win64" fn(LPCWSTR, DWORD, *const u8, *mut DWORD) -> DWORD
            );
            let set = resolve!(
                NetLocalGroupSetInfo,
                unsafe extern "win64" fn(LPCWSTR, LPCWSTR, DWORD, *const u8, *mut DWORD) -> DWORD
            );
            let server = std::ptr::null();
            let original = to_wide_z("NetApiUniqueAlias");
            let other = to_wide_z("NetApiOtherAlias");
            let mut storage = [0x3au8; 10];
            let input = storage.as_mut_ptr().add(1);
            let mut field = 99;
            for name in [&original, &other] {
                input.cast::<LPCWSTR>().write_unaligned(name.as_ptr());
                assert_eq!(add(server, 0, input, &mut field), NERR_SUCCESS);
            }
            for (candidate, expected) in [
                ("uSERS", ERROR_ALIAS_EXISTS),
                ("NetApiOTHERAlias", ERROR_ALIAS_EXISTS),
                ("nONE", NERR_GROUP_EXISTS),
                ("gUEST", NERR_USER_EXISTS),
            ] {
                let text = to_wide_z(candidate);
                input.cast::<LPCWSTR>().write_unaligned(text.as_ptr());
                field = 77;
                assert_eq!(add(server, 0, input, &mut field), expected);
                assert_eq!(field, 0);
                assert_eq!(
                    set(server, original.as_ptr(), 0, input, &mut field),
                    expected
                );
                assert_eq!(field, 0);
            }
            let casing = to_wide_z("NETAPIUNIQUEALIAS");
            input.cast::<LPCWSTR>().write_unaligned(casing.as_ptr());
            assert_eq!(
                set(server, original.as_ptr(), 0, input, &mut field),
                NERR_SUCCESS
            );
            let mut info = std::ptr::null_mut();
            assert_eq!(
                NetLocalGroupGetInfo(server, original.as_ptr(), 0, &mut info),
                NERR_SUCCESS
            );
            let text = info.cast::<LPCWSTR>().read_unaligned();
            assert_eq!(read_wide_z(text, 64), "NETAPIUNIQUEALIAS");
            assert_eq!(NetApiBufferFree(info.cast()), NERR_SUCCESS);
            assert_eq!(NetLocalGroupDel(server, original.as_ptr()), NERR_SUCCESS);
            assert_eq!(NetLocalGroupDel(server, other.as_ptr()), NERR_SUCCESS);
            assert_eq!((storage[0], storage[9]), (0x3a, 0x3a));
        }
    }

    #[test]
    fn local_alias_metadata_rename_and_comment_use_distinct_levels() {
        unsafe {
            let set = resolve!(
                NetLocalGroupSetInfo,
                unsafe extern "win64" fn(LPCWSTR, LPCWSTR, DWORD, *const u8, *mut DWORD) -> DWORD
            );
            let server = std::ptr::null();
            let old = to_wide_z("netapi-alias-before");
            let new = to_wide_z("netapi-alias-after");
            let comment = to_wide_z("A local label");
            let mut field_bytes = [0xbau8; 6];
            let field = field_bytes.as_mut_ptr().add(1).cast::<DWORD>();
            let mut storage = [0xaau8; 18];
            let input = storage.as_mut_ptr().add(1);
            let slot = input.cast::<LPCWSTR>();
            slot.write_unaligned(old.as_ptr());
            assert_eq!(NetLocalGroupAdd(server, 0, input, field), NERR_SUCCESS);
            slot.write_unaligned(new.as_ptr());
            slot.add(1).write_unaligned(comment.as_ptr());
            assert_eq!(set(server, old.as_ptr(), 1, input, field), NERR_SUCCESS);
            assert_eq!(set(server, old.as_ptr(), 0, input, field), NERR_SUCCESS);
            assert_eq!(set(server, old.as_ptr(), 1, input, field), ERROR_NO_SUCH_ALIAS);
            let mut buf = std::ptr::null_mut();
            assert_eq!(
                NetLocalGroupGetInfo(server, new.as_ptr(), 1, &mut buf),
                NERR_SUCCESS
            );
            let info = buf.cast::<LocalGroupInfo1>().read_unaligned();
            assert_eq!(read_wide_z(info.lgrpi1_comment, 64), "A local label");
            NetApiBufferFree(buf.cast());

            let invalid = to_wide_z("bad*alias");
            slot.write_unaligned(invalid.as_ptr());
            assert_eq!(
                set(server, new.as_ptr(), 0, input, field),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(field.read_unaligned(), 1);
            let too_long = to_wide_z(&"x".repeat(MAXCOMMENTSZ + 1));
            slot.write_unaligned(too_long.as_ptr());
            assert_eq!(
                set(server, new.as_ptr(), 1002, input, field),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(field.read_unaligned(), 2);
            slot.write_unaligned(std::ptr::null());
            assert_eq!(set(server, new.as_ptr(), 1002, input, field), NERR_SUCCESS);
            assert_eq!(
                NetLocalGroupGetInfo(server, new.as_ptr(), 1, &mut buf),
                NERR_SUCCESS
            );
            let info = buf.cast::<LocalGroupInfo1>().read_unaligned();
            assert_eq!(info.lgrpi1_comment.read_unaligned(), 0);
            NetApiBufferFree(buf.cast());
            assert_eq!(NetLocalGroupDel(server, new.as_ptr()), NERR_SUCCESS);
            assert_eq!((field_bytes[0], field_bytes[5]), (0xba, 0xba));
            assert_eq!((storage[0], storage[17]), (0xaa, 0xaa));
        }
    }

    #[test]
    fn extended_share_views_charge_full_bytes_and_match_direct_queries() {
        unsafe {
            let enumerate = resolve!(
                NetShareEnum,
                unsafe extern "win64" fn(
                    LPCWSTR,
                    DWORD,
                    *mut *mut u8,
                    DWORD,
                    *mut DWORD,
                    *mut DWORD,
                    *mut DWORD,
                ) -> DWORD
            );
            let get = resolve!(
                NetShareGetInfo,
                unsafe extern "win64" fn(LPCWSTR, LPCWSTR, DWORD, *mut *mut u8) -> DWORD
            );
            let server = std::ptr::null();
            let key = to_wide_z("ipc$");
            let mut slots = [0xadu8; 22];
            let base = slots.as_mut_ptr();
            let output = base.add(1).cast::<*mut u8>();
            let count = base.add(9).cast::<DWORD>();
            let total = base.add(13).cast::<DWORD>();
            let resume = base.add(17).cast::<DWORD>();
            for (level, width) in [(0, 8), (1, 24), (2, 56), (501, 32), (502, 72), (503, 80)] {
                let bytes = width
                    + wstr_bytes("IPC$")
                    + if level == 0 {
                        0
                    } else {
                        wstr_bytes("Remote IPC")
                    }
                    + if level == 503 { wstr_bytes("*") } else { 0 };
                resume.write_unaligned(0);
                for size in [bytes - 1, bytes] {
                    assert_eq!(
                        enumerate(server, level, output, size as DWORD, count, total, resume),
                        ERROR_MORE_DATA
                    );
                    let expected = DWORD::from(size == bytes);
                    assert_eq!(count.read_unaligned(), expected);
                    assert_eq!(resume.read_unaligned(), expected);
                    assert!(total.read_unaligned() >= 2);
                    assert_eq!(output.read_unaligned().is_null(), size < bytes);
                }
                let first = output.read_unaligned();
                assert_eq!(get(server, key.as_ptr(), level, output), NERR_SUCCESS);
                for ptr in [first, output.read_unaligned()] {
                    assert!(!ptr.is_null());
                    let row = ptr.cast::<ShareInfo0>().read_unaligned();
                    assert_eq!(row.shi0_netname.cast::<u8>(), ptr.add(width));
                    assert_eq!(read_wide_z(row.shi0_netname, 5), "IPC$");
                    if level != 0 {
                        let summary = ptr.cast::<ShareInfo1>().read_unaligned();
                        assert_eq!(summary.shi1_type, STYPE_IPC | STYPE_SPECIAL);
                        assert_eq!(read_wide_z(summary.shi1_remark, 16), "Remote IPC");
                    }
                    if matches!(level, 2 | 502 | 503) {
                        let details = ptr.cast::<ShareInfo2>().read_unaligned();
                        assert!(details.shi2_path.is_null() && details.shi2_passwd.is_null());
                        assert_eq!(details.shi2_max_uses, SHI_USES_UNLIMITED);
                    }
                    if level == 501 {
                        assert_eq!(ptr.cast::<ShareInfo501>().read_unaligned().shi501_flags, 0);
                    }
                    if level == 502 {
                        let row = ptr.cast::<ShareInfo502>().read_unaligned();
                        assert!(row.shi502_security_descriptor.is_null());
                        assert_eq!(row.shi502_reserved, 0);
                    }
                    if level == 503 {
                        let row = ptr.cast::<ShareInfo503>().read_unaligned();
                        assert_eq!(read_wide_z(row.shi503_servername, 2), "*");
                        assert_eq!(row.shi503_servername.cast::<u8>(), ptr.add(bytes - 4));
                        assert!(row.shi503_security_descriptor.is_null());
                        assert_eq!(row.shi503_reserved, 0);
                    }
                    assert_eq!(NetApiBufferFree(ptr.cast()), NERR_SUCCESS);
                }
                let remaining = total.read_unaligned() - 1;
                assert_eq!(
                    enumerate(
                        server,
                        level,
                        output,
                        MAX_PREFERRED_LENGTH,
                        count,
                        total,
                        resume
                    ),
                    NERR_SUCCESS
                );
                assert_eq!(count.read_unaligned(), remaining);
                assert_eq!(total.read_unaligned(), remaining);
                assert_eq!(resume.read_unaligned(), 0);
                let rest = output.read_unaligned();
                assert!(!rest.is_null());
                assert_eq!(read_wide_z(rest.cast::<LPWSTR>().read_unaligned(), 3), "C$");
                assert_eq!(NetApiBufferFree(rest.cast()), NERR_SUCCESS);
            }
            assert_eq!(get(server, key.as_ptr(), 1005, output), NERR_SUCCESS);
            let flags = output.read_unaligned();
            assert!(!flags.is_null());
            assert_eq!(flags.cast::<DWORD>().read_unaligned(), 0);
            assert_eq!(NetApiBufferFree(flags.cast()), NERR_SUCCESS);
            assert_eq!(
                enumerate(server, 1005, output, 0, count, total, resume),
                ERROR_INVALID_LEVEL
            );
            assert_eq!(
                get(server, [0u16].as_ptr(), 1, output),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                get(server, std::ptr::null(), 2, output),
                ERROR_INVALID_PARAMETER
            );
            assert!(output.read_unaligned().is_null());
            assert_eq!((slots[0], slots[21]), (0xad, 0xad));
        }
    }

    #[test]
    fn share_add_validates_metadata_before_inserting_an_unscoped_record() {
        unsafe {
            let add = resolve!(
                NetShareAdd,
                unsafe extern "win64" fn(LPCWSTR, DWORD, *const u8, *mut DWORD) -> DWORD
            );
            let server = std::ptr::null();
            let name = to_wide_z("NetApiMetadata");
            let path = to_wide_z(r"Q:\資料");
            let remark = to_wide_z("metadata");
            let scope = to_wide_z("*");
            let mut input = [0xabu8; 82];
            let mut error = [0xcau8; 6];
            let field = error.as_mut_ptr().add(1).cast::<DWORD>();
            let ptr = input.as_mut_ptr().add(1).cast::<ShareInfo503>();
            let row = ShareInfo503 {
                shi503_netname: name.as_ptr().cast_mut(),
                shi503_type: STYPE_DISKTREE | shares::CLUSTER_BITS,
                shi503_remark: std::ptr::null_mut(),
                shi503_permissions: u32::MAX,
                shi503_max_uses: 2,
                shi503_current_uses: 99,
                shi503_path: path.as_ptr().cast_mut(),
                // Use an ordinary test string in the ignored field.
                shi503_passwd: remark.as_ptr().cast_mut(),
                shi503_servername: scope.as_ptr().cast_mut(),
                shi503_reserved: 0,
                shi503_security_descriptor: std::ptr::null_mut(),
            };
            let long_name = to_wide_z(&"a".repeat(81));
            let long_remark = to_wide_z(&"b".repeat(49));
            let invalid_path = to_wide_z(r"C:\temp\..\invalid");
            for (bad, expected) in [
                (
                    ShareInfo503 {
                        shi503_netname: long_name.as_ptr().cast_mut(),
                        ..row
                    },
                    1,
                ),
                (
                    ShareInfo503 {
                        shi503_type: 4,
                        ..row
                    },
                    3,
                ),
                (
                    ShareInfo503 {
                        shi503_remark: long_remark.as_ptr().cast_mut(),
                        ..row
                    },
                    4,
                ),
                (
                    ShareInfo503 {
                        shi503_path: invalid_path.as_ptr().cast_mut(),
                        ..row
                    },
                    8,
                ),
                (
                    ShareInfo503 {
                        shi503_path: std::ptr::null_mut(),
                        ..row
                    },
                    8,
                ),
            ] {
                ptr.write_unaligned(bad);
                assert_eq!(add(server, 503, ptr.cast(), field), ERROR_INVALID_PARAMETER);
                assert_eq!(field.read_unaligned(), expected);
            }
            ptr.write_unaligned(ShareInfo503 {
                shi503_security_descriptor: error.as_mut_ptr().cast(),
                ..row
            });
            assert_eq!(add(server, 503, ptr.cast(), field), ERROR_NOT_SUPPORTED);
            ptr.write_unaligned(ShareInfo503 {
                shi503_servername: name.as_ptr().cast_mut(),
                ..row
            });
            assert_eq!(add(server, 503, ptr.cast(), field), ERROR_NOT_SUPPORTED);
            assert_eq!(
                NetShareSetInfo(server, name.as_ptr(), 503, ptr.cast(), field),
                ERROR_NOT_SUPPORTED
            );
            ptr.write_unaligned(row);
            assert_eq!(add(server, 503, ptr.cast(), field), NERR_SUCCESS);
            assert_eq!(field.read_unaligned(), 0);
            assert_eq!(add(server, 503, ptr.cast(), field), NERR_DUPLICATE_SHARE);
            ptr.write_unaligned(ShareInfo503 {
                shi503_max_uses: 7,
                shi503_remark: remark.as_ptr().cast_mut(),
                shi503_path: std::ptr::null_mut(),
                ..row
            });
            assert_eq!(
                NetShareSetInfo(server, name.as_ptr(), 503, ptr.cast(), field),
                NERR_SUCCESS
            );
            let mut out = std::ptr::null_mut();
            for level in [2, 502, 503] {
                assert_eq!(
                    NetShareGetInfo(server, name.as_ptr(), level, &mut out),
                    NERR_SUCCESS
                );
                assert!(!out.is_null());
                let result = out.cast::<ShareInfo2>().read_unaligned();
                assert_eq!(read_wide_z(result.shi2_netname, 80), "NetApiMetadata");
                assert_eq!(read_wide_z(result.shi2_remark, 10), "metadata");
                assert_eq!(read_wide_z(result.shi2_path, 32), r"Q:\資料");
                assert_eq!(result.shi2_type, STYPE_DISKTREE);
                assert_eq!(result.shi2_max_uses, 7);
                assert_eq!((result.shi2_permissions, result.shi2_current_uses), (0, 0));
                assert!(result.shi2_passwd.is_null());
                assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);
            }
            assert_eq!(NetShareDel(server, name.as_ptr(), 0), NERR_SUCCESS);
            assert_eq!(
                NetShareGetInfo(server, name.as_ptr(), 1005, &mut out),
                NERR_NET_NAME_NOT_FOUND
            );
            assert!(out.is_null());
            assert_eq!(
                (input[0], input[81], error[0], error[5]),
                (0xab, 0xab, 0xca, 0xca)
            );
        }
    }

    #[test]
    fn extended_share_removal_matches_only_guest_created_metadata_and_scope() {
        unsafe {
            let delete = resolve!(
                NetShareDelEx,
                unsafe extern "win64" fn(LPCWSTR, DWORD, *const u8) -> DWORD
            );
            assert_eq!(
                crate::lookup("srvcli.dll", "NetShareDelEx"),
                crate::lookup("netapi32.dll", "NetShareDelEx")
            );
            let basic = resolve!(
                NetShareDel,
                unsafe extern "win64" fn(LPCWSTR, LPCWSTR, DWORD) -> DWORD
            );
            let server = std::ptr::null();
            let mut snapshot = sam_state()
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .shares
                .clone();
            let initial = snapshot.len();
            for protected in ["ipc$", "c$"] {
                assert_eq!(
                    shares::remove(&mut snapshot, protected),
                    ERROR_ACCESS_DENIED
                );
            }
            assert_eq!(snapshot.len(), initial);

            let name = to_wide_z("NetApiScopedMétadata");
            let key = to_wide_z("netapiscopedmÉtadata");
            let path = to_wide_z(r"S:\NetApiOnly");
            let wildcard = to_wide_z("*");
            let other = to_wide_z("elsewhere.invalid");
            let mut storage = [0x3cu8; 82];
            let row = storage.as_mut_ptr().add(1).cast::<ShareInfo503>();
            let scope = std::ptr::addr_of_mut!((*row).shi503_servername);
            let ptr = row.cast::<u8>();
            assert_eq!(delete(server, 0, std::ptr::null()), ERROR_INVALID_PARAMETER);
            assert_eq!(delete(server, 501, ptr), ERROR_INVALID_LEVEL);
            ptr.cast::<LPCWSTR>().write_unaligned(std::ptr::null());
            assert_eq!(delete(server, 1, ptr), ERROR_INVALID_PARAMETER);
            let empty = [0u16];
            ptr.cast::<LPCWSTR>().write_unaligned(empty.as_ptr());
            assert_eq!(delete(server, 503, ptr), ERROR_INVALID_PARAMETER);
            assert_eq!(basic(server, empty.as_ptr(), 0), ERROR_INVALID_PARAMETER);
            for level in [0, 1, 2, 502, 503] {
                let info = ShareInfo2 {
                    shi2_netname: name.as_ptr().cast_mut(),
                    shi2_type: STYPE_DISKTREE,
                    shi2_remark: std::ptr::null_mut(),
                    shi2_permissions: 0,
                    shi2_max_uses: SHI_USES_UNLIMITED,
                    shi2_current_uses: 0,
                    shi2_path: path.as_ptr().cast_mut(),
                    shi2_passwd: std::ptr::null_mut(),
                };
                assert_eq!(
                    NetShareAdd(
                        server,
                        2,
                        std::ptr::addr_of!(info).cast(),
                        std::ptr::null_mut()
                    ),
                    NERR_SUCCESS
                );
                ptr.cast::<LPCWSTR>().write_unaligned(key.as_ptr());
                assert_eq!(basic(server, key.as_ptr(), 1), ERROR_INVALID_PARAMETER);
                scope.write_unaligned(other.as_ptr().cast_mut());
                assert_eq!(delete(server, 503, ptr), NERR_NET_NAME_NOT_FOUND);
                scope.write_unaligned(std::ptr::null_mut());
                assert_eq!(delete(server, 503, ptr), NERR_NET_NAME_NOT_FOUND);
                if level == 503 {
                    scope.write_unaligned(wildcard.as_ptr().cast_mut());
                }
                assert_eq!(delete(other.as_ptr(), level, ptr), NERR_INVALID_COMPUTER);
                // Every other field, including the descriptor, is ignored.
                assert_eq!(delete(server, level, ptr), NERR_SUCCESS, "level {level}");
                assert_eq!(delete(server, level, ptr), NERR_NET_NAME_NOT_FOUND);
            }
            assert_eq!((storage[0], storage[81]), (0x3c, 0x3c));
        }
    }

    #[test]
    fn local_share_update_commits_after_validating_all_requested_fields() {
        unsafe {
            let set = resolve!(
                NetShareSetInfo,
                unsafe extern "win64" fn(LPCWSTR, LPCWSTR, DWORD, *const u8, *mut DWORD) -> DWORD
            );
            let server = std::ptr::null();
            let name = to_wide_z("NetApiShareInfo");
            let path = to_wide_z(r"R:\NetApiShareInfo");
            let label = to_wide_z("local metadata");
            let too_long = to_wide_z(&"x".repeat(49));
            let mut data = ShareInfo2 {
                shi2_netname: name.as_ptr().cast_mut(),
                shi2_type: STYPE_DISKTREE,
                shi2_remark: std::ptr::null_mut(),
                shi2_permissions: 0,
                shi2_max_uses: SHI_USES_UNLIMITED,
                shi2_current_uses: 0,
                shi2_path: path.as_ptr().cast_mut(),
                shi2_passwd: std::ptr::null_mut(),
            };
            let mut field = 0;
            let mut storage = [0xedu8; 58];
            let ptr = storage.as_mut_ptr().add(1);
            ptr.cast::<ShareInfo2>().write_unaligned(data);
            assert_eq!(NetShareAdd(server, 2, ptr, &mut field), NERR_SUCCESS);
            let mut kind = u32::MAX;
            assert_eq!(
                NetShareCheck(server, to_wide_z("r:").as_ptr(), &mut kind),
                NERR_SUCCESS
            );
            assert_eq!(kind, STYPE_DISKTREE);
            assert_eq!(
                NetShareCheck(server, path.as_ptr(), &mut kind),
                NERR_SUCCESS
            );
            assert_eq!(
                NetShareCheck(server, to_wide_z(r"R:\NetApi").as_ptr(), &mut kind),
                NERR_DEVICE_NOT_SHARED
            );
            ptr.cast::<LPCWSTR>().write_unaligned(label.as_ptr());
            assert_eq!(
                set(server, name.as_ptr(), 1004, ptr, &mut field),
                NERR_SUCCESS
            );
            ptr.cast::<DWORD>().write_unaligned(10);
            assert_eq!(
                set(server, name.as_ptr(), 1006, ptr, &mut field),
                NERR_SUCCESS
            );
            let mut extended = [0u8; std::mem::size_of::<ShareInfo503>() + 1];
            let slot = extended.as_mut_ptr().add(1).cast::<ShareInfo502>();
            std::ptr::addr_of_mut!((*slot).shi502_security_descriptor).write_unaligned(ptr.cast());
            let scoped = slot.cast::<ShareInfo503>();
            std::ptr::addr_of_mut!((*scoped).shi503_security_descriptor).write_unaligned(ptr.cast());
            for level in [502, 503, 1005, 1501] {
                assert_eq!(
                    set(server, name.as_ptr(), level, slot.cast(), &mut field),
                    ERROR_NOT_SUPPORTED
                );
            }
            data.shi2_max_uses = 5;
            data.shi2_remark = too_long.as_ptr().cast_mut();
            ptr.cast::<ShareInfo2>().write_unaligned(data);
            assert_eq!(
                set(server, name.as_ptr(), 2, ptr, &mut field),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(field, 4);
            let mut raw = std::ptr::null_mut();
            assert_eq!(
                NetShareGetInfo(server, name.as_ptr(), 2, &mut raw),
                NERR_SUCCESS
            );
            let saved = raw.cast::<ShareInfo2>().read_unaligned();
            assert_eq!(saved.shi2_max_uses, 10);
            assert_eq!(read_wide_z(saved.shi2_remark, 64), "local metadata");
            NetApiBufferFree(raw.cast());
            data.shi2_remark = std::ptr::null_mut();
            ptr.cast::<ShareInfo2>().write_unaligned(data);
            assert_eq!(set(server, name.as_ptr(), 2, ptr, &mut field), NERR_SUCCESS);
            assert_eq!(
                NetShareGetInfo(server, name.as_ptr(), 2, &mut raw),
                NERR_SUCCESS
            );
            let saved = raw.cast::<ShareInfo2>().read_unaligned();
            assert_eq!(saved.shi2_max_uses, 5);
            assert_eq!(saved.shi2_remark.read_unaligned(), 0);
            NetApiBufferFree(raw.cast());
            assert_eq!(NetShareDel(server, name.as_ptr(), 0), NERR_SUCCESS);
            assert_eq!(
                set(server, name.as_ptr(), 2, ptr, &mut field),
                NERR_NET_NAME_NOT_FOUND
            );
            assert_eq!((storage[0], storage[57]), (0xed, 0xed));
        }
    }

    #[test]
    fn aliases_read_real_member_sids_names_and_qualified_names() {
        unsafe {
            let alias = to_wide_z("Administrators");
            let mut out = std::ptr::null_mut();
            let mut storage = [0xabu8; 10];
            let resume = storage.as_mut_ptr().add(1).cast::<usize>();
            let (mut count, mut total) = (0, 0);
            let local = std::ptr::null();
            let qualified = format!("{}\\Administrator", host_computer_name());
            let max = MAX_PREFERRED_LENGTH;
            for level in 0..=3 {
                resume.write_unaligned(0);
                assert_eq!(
                    NetLocalGroupGetMembers(
                        local,
                        alias.as_ptr(),
                        level,
                        &mut out,
                        max,
                        &mut count,
                        &mut total,
                        resume
                    ),
                    NERR_SUCCESS
                );
                assert!(count >= 1 && count == total);
                assert_eq!(resume.read_unaligned(), 0);
                if level < 3 {
                    let sid = out.cast::<*mut u8>().read_unaligned();
                    assert_eq!(sid as usize & 3, 0);
                    assert_eq!(
                        sid.cast::<[u8; 28]>().read_unaligned(),
                        make_user_sid(DOMAIN_USER_RID_ADMIN)
                    );
                }
                if level == 1 || level == 2 {
                    assert_eq!(out.add(8).cast::<DWORD>().read_unaligned(), 1);
                    let name = out.add(16).cast::<LPWSTR>().read_unaligned();
                    assert_eq!(
                        read_wide_z(name, 512),
                        if level == 1 { "Administrator" } else { &qualified }
                    );
                } else if level == 3 {
                    assert_eq!(read_wide_z(out.cast::<LPWSTR>().read_unaligned(), 512), qualified);
                }
                NetApiBufferFree(out.cast());
            }
            assert_eq!(
                NetLocalGroupGetMembers(
                    local,
                    alias.as_ptr(),
                    0,
                    &mut out,
                    35,
                    &mut count,
                    &mut total,
                    resume
                ),
                ERROR_MORE_DATA
            );
            assert_eq!(count, 0);
            assert!(out.is_null());
            let missing = to_wide_z("__no_process_alias__");
            assert_eq!(
                NetLocalGroupGetMembers(
                    local,
                    missing.as_ptr(),
                    3,
                    &mut out,
                    max,
                    &mut count,
                    &mut total,
                    resume
                ),
                ERROR_NO_SUCH_ALIAS
            );
            assert!(out.is_null());
            assert_eq!(total, 0);
            assert_eq!((storage[0], storage[9]), (0xab, 0xab));
        }
    }

    #[test]
    fn global_and_local_membership_use_separate_catalogs() {
        unsafe {
            let (mut count, mut total) = (0, 0);
            let mut out = std::ptr::null_mut();
            let local = std::ptr::null();
            let user = to_wide_z("Administrator");
            let max = MAX_PREFERRED_LENGTH;
            assert_eq!(
                NetUserGetGroups(local, user.as_ptr(), 1, &mut out, max, &mut count, &mut total),
                NERR_SUCCESS
            );
            assert!(count >= 1 && count == total);
            assert_eq!(read_wide_z(out.cast::<LPWSTR>().read_unaligned(), 64), "None");
            assert_eq!(out.add(8).cast::<DWORD>().read_unaligned(), 7);
            NetApiBufferFree(out.cast());

            let qualified = to_wide_z(&format!("{}\\Administrator", host_computer_name()));
            assert_eq!(
                NetUserGetLocalGroups(
                    local,
                    qualified.as_ptr(),
                    0,
                    1,
                    &mut out,
                    max,
                    &mut count,
                    &mut total
                ),
                NERR_SUCCESS
            );
            assert!(count >= 1 && count == total);
            assert_eq!(
                read_wide_z(out.cast::<LPWSTR>().read_unaligned(), 64),
                "Administrators"
            );
            NetApiBufferFree(out.cast());
            assert_eq!(
                NetUserGetLocalGroups(local, user.as_ptr(), 0, 2, &mut out, max, &mut count, &mut total),
                ERROR_INVALID_PARAMETER
            );
            let guest = to_wide_z("Guest");
            assert_eq!(
                NetUserGetLocalGroups(local, guest.as_ptr(), 0, 0, &mut out, max, &mut count, &mut total),
                NERR_SUCCESS
            );
            assert_eq!((count, total), (0, 0));
            assert!(out.is_null());
            let missing = to_wide_z("__no_process_account__");
            assert_eq!(
                NetUserGetGroups(local, missing.as_ptr(), 0, &mut out, max, &mut count, &mut total),
                NERR_USER_NOT_FOUND
            );
            let remote = to_wide_z(r"outside.invalid\Administrator");
            assert_eq!(
                NetUserGetLocalGroups(
                    local,
                    remote.as_ptr(),
                    0,
                    0,
                    &mut out,
                    max,
                    &mut count,
                    &mut total
                ),
                NERR_DC_NOT_FOUND
            );
        }
    }

    #[test]
    fn account_views_share_guest_rid_sid_flags_and_public_data() {
        unsafe {
            let info = resolve!(
                NetUserGetInfo,
                unsafe extern "win64" fn(LPCWSTR, LPCWSTR, DWORD, *mut *mut u8) -> DWORD
            );
            let mut storage = [0xc7u8; 22];
            let name = storage.as_mut_ptr().add(1).cast::<u16>();
            write_wide_z(name, 6, "gUeSt");
            let output = storage.as_mut_ptr().add(13).cast::<*mut u8>();
            let server = std::ptr::null();
            let sid = make_user_sid(DOMAIN_USER_RID_GUEST);
            for level in [1, 3, 4, 20, 23, 24] {
                assert_eq!(info(server, name, level, output), NERR_SUCCESS);
                let raw = output.read_unaligned();
                assert!(!raw.is_null());
                if level != 24 {
                    let username = raw.cast::<LPWSTR>().read_unaligned();
                    assert_eq!(read_wide_z(username, 16), "Guest");
                }
                let user_sid = match level {
                    1 => {
                        let user = raw.cast::<UserInfo1>().read_unaligned();
                        assert!(user.usri1_password.is_null());
                        assert_ne!(user.usri1_flags & UF_ACCOUNTDISABLE, 0);
                        assert_eq!(user.usri1_priv, USER_PRIV_GUEST);
                        None
                    }
                    3 => {
                        let user = raw.cast::<UserInfo3>().read_unaligned();
                        assert!(user.base.usri2_password.is_null());
                        assert_eq!(user.usri3_user_id, DOMAIN_USER_RID_GUEST);
                        assert_eq!(user.usri3_primary_group_id, DOMAIN_GROUP_RID_USERS);
                        None
                    }
                    4 => Some(raw.cast::<UserInfo4>().read_unaligned().usri4_user_sid),
                    20 => {
                        let user = raw.cast::<UserInfo20>().read_unaligned();
                        assert_eq!(user.usri20_user_id, DOMAIN_USER_RID_GUEST);
                        assert_ne!(user.usri20_flags & UF_ACCOUNTDISABLE, 0);
                        None
                    }
                    23 => Some(raw.cast::<UserInfo23>().read_unaligned().usri23_user_sid),
                    _ => {
                        let user = raw.cast::<UserInfo24>().read_unaligned();
                        assert_eq!((user.usri24_internet_identity, user.usri24_flags), (0, 0));
                        assert!(user.usri24_internet_provider_name.is_null());
                        assert!(user.usri24_internet_principal_name.is_null());
                        Some(user.usri24_user_sid)
                    }
                };
                if let Some(pointer) = user_sid {
                    assert_eq!(pointer as usize % 4, 0);
                    let mut bytes = 0;
                    assert_eq!(NetApiBufferSize(raw.cast(), &mut bytes), NERR_SUCCESS);
                    assert!((pointer as usize) >= raw as usize);
                    assert!((pointer as usize) + sid.len() <= raw as usize + bytes as usize);
                    assert_eq!(pointer.cast::<[u8; 28]>().read_unaligned(), sid);
                }
                assert_eq!(NetApiBufferFree(raw.cast()), NERR_SUCCESS);
            }
            assert_eq!(info(server, name, 25, output), ERROR_INVALID_LEVEL);
            assert!(output.read_unaligned().is_null());
            assert_eq!(
                info(
                    server,
                    to_wide_z("__no_process_account__").as_ptr(),
                    24,
                    output
                ),
                NERR_USER_NOT_FOUND
            );
            assert!(output.read_unaligned().is_null());
            assert_eq!((storage[0], storage[21]), (0xc7, 0xc7));
        }
    }

    #[test]
    fn account_enumeration_resumes_in_dwords_and_agrees_with_direct_queries() {
        unsafe {
            let enumerate = resolve!(
                NetUserEnum,
                unsafe extern "win64" fn(
                    LPCWSTR,
                    DWORD,
                    DWORD,
                    *mut *mut u8,
                    DWORD,
                    *mut DWORD,
                    *mut DWORD,
                    *mut DWORD,
                ) -> DWORD
            );
            let mut slots = [0xb0u8; 22];
            let ptr = slots.as_mut_ptr().add(1).cast::<*mut u8>();
            let read = slots.as_mut_ptr().add(9).cast::<DWORD>();
            let total = read.add(1);
            let resume = read.add(2);
            resume.write_unaligned(0);
            let local = std::ptr::null();
            assert_eq!(
                enumerate(local, 0, FILTER_NORMAL_ACCOUNT, ptr, 0, read, total, resume),
                NERR_BUF_TOO_SMALL
            );
            assert!(ptr.read_unaligned().is_null());
            assert_eq!(read.read_unaligned(), 0);
            assert_eq!(resume.read_unaligned(), 0);
            let initial = total.read_unaligned();
            assert!(initial >= 2);
            let first_bytes =
                (std::mem::size_of::<UserInfo0>() + wstr_bytes("Administrator")) as DWORD;
            assert_eq!(
                enumerate(
                    local,
                    0,
                    FILTER_NORMAL_ACCOUNT,
                    ptr,
                    first_bytes,
                    read,
                    total,
                    resume
                ),
                ERROR_MORE_DATA
            );
            assert_eq!(read.read_unaligned(), 1);
            assert_eq!(resume.read_unaligned(), 1);
            let first = ptr.read_unaligned();
            assert_eq!(
                read_wide_z(first.cast::<LPWSTR>().read_unaligned(), 32),
                "Administrator"
            );
            assert_eq!(NetApiBufferFree(first.cast()), NERR_SUCCESS);
            assert_eq!(
                enumerate(
                    local,
                    0,
                    FILTER_NORMAL_ACCOUNT,
                    ptr,
                    MAX_PREFERRED_LENGTH,
                    read,
                    total,
                    resume
                ),
                NERR_SUCCESS
            );
            assert_eq!(
                (read.read_unaligned(), total.read_unaligned()),
                (initial - 1, initial - 1)
            );
            assert_eq!(resume.read_unaligned(), 0);
            let rest = ptr.read_unaligned();
            assert_eq!(
                read_wide_z(rest.cast::<LPWSTR>().read_unaligned(), 32),
                "Guest"
            );
            assert_eq!(NetApiBufferFree(rest.cast()), NERR_SUCCESS);
            for level in [1, 2, 3, 10, 11, 20] {
                assert_eq!(
                    enumerate(
                        local,
                        level,
                        0,
                        ptr,
                        MAX_PREFERRED_LENGTH,
                        read,
                        total,
                        resume
                    ),
                    NERR_SUCCESS
                );
                let base = ptr.read_unaligned();
                let stride = users::header(level, false).unwrap();
                for i in 0..read.read_unaligned() as usize {
                    let entry = base.add(i * stride);
                    let name = entry.cast::<LPWSTR>().read_unaligned();
                    let mut direct = std::ptr::null_mut();
                    assert_eq!(
                        NetUserGetInfo(local, name, level, &mut direct),
                        NERR_SUCCESS
                    );
                    let direct_name = direct.cast::<LPWSTR>().read_unaligned();
                    assert_eq!(read_wide_z(name, 257), read_wide_z(direct_name, 257));
                    if matches!(level, 1..=3) {
                        assert!(entry.cast::<LPWSTR>().add(1).read_unaligned().is_null());
                    }
                    assert_eq!(NetApiBufferFree(direct.cast()), NERR_SUCCESS);
                }
                assert_eq!(NetApiBufferFree(base.cast()), NERR_SUCCESS);
            }
            assert_eq!(
                enumerate(local, 24, 0, ptr, 0, read, total, resume),
                ERROR_INVALID_LEVEL
            );
            assert!(ptr.read_unaligned().is_null());
            assert_eq!((slots[0], slots[21]), (0xb0, 0xb0));
        }
    }

    #[test]
    fn local_alias_page_names_and_comments_match_sam_lookup() {
        unsafe {
            let local = std::ptr::null();
            let mut buf = std::ptr::null_mut();
            let (mut count, mut total) = (0, 0);
            let mut resume = 1usize << 32;
            assert_eq!(
                NetLocalGroupEnum(
                    local,
                    1,
                    &mut buf,
                    MAX_PREFERRED_LENGTH,
                    &mut count,
                    &mut total,
                    &mut resume
                ),
                NERR_SUCCESS
            );
            assert_eq!((count, total, resume), (0, 0, 0));
            assert!(buf.is_null());
            assert_eq!(
                NetLocalGroupEnum(
                    local,
                    1,
                    &mut buf,
                    MAX_PREFERRED_LENGTH,
                    &mut count,
                    &mut total,
                    &mut resume
                ),
                NERR_SUCCESS
            );
            assert!(count >= 3);
            for i in 0..count as usize {
                let entry = buf.cast::<LocalGroupInfo1>().add(i).read_unaligned();
                let mut direct = std::ptr::null_mut();
                assert_eq!(
                    NetLocalGroupGetInfo(local, entry.lgrpi1_name, 1, &mut direct),
                    NERR_SUCCESS
                );
                let got = direct.cast::<LocalGroupInfo1>().read_unaligned();
                assert_eq!(
                    read_wide_z(got.lgrpi1_name, 257),
                    read_wide_z(entry.lgrpi1_name, 257)
                );
                assert_eq!(
                    read_wide_z(got.lgrpi1_comment, 257),
                    read_wide_z(entry.lgrpi1_comment, 257)
                );
                assert_eq!(NetApiBufferFree(direct.cast()), NERR_SUCCESS);
            }
            assert_eq!(NetApiBufferFree(buf.cast()), NERR_SUCCESS);
        }
    }

    #[test]
    fn session_query_validates_empty_local_pages_filters_and_resume() {
        unsafe {
            let enumerate = resolve!(
                NetSessionEnum,
                unsafe extern "win64" fn(
                    LPCWSTR,
                    LPCWSTR,
                    LPCWSTR,
                    DWORD,
                    *mut *mut u8,
                    DWORD,
                    *mut DWORD,
                    *mut DWORD,
                    *mut DWORD,
                ) -> DWORD
            );
            let mut slots = [0xcdu8; 22];
            let out = slots.as_mut_ptr().add(1).cast::<*mut u8>();
            let count = slots.as_mut_ptr().add(9).cast::<DWORD>();
            let total = count.add(1);
            let resume = count.add(2);
            let nil = std::ptr::null();
            let none = std::ptr::null_mut();
            let empty = [0u16];
            let client = to_wide_z(r"\\client.invalid");
            let user = to_wide_z("missing");
            let run = |client, user, level, cursor| {
                out.write_unaligned(out.cast::<u8>());
                count.write_unaligned(u32::MAX);
                total.write_unaligned(u32::MAX);
                resume.write_unaligned(cursor);
                let status = enumerate(nil, client, user, level, out, 0, count, total, resume);
                assert!(out.read_unaligned().is_null());
                assert_eq!((count.read_unaligned(), total.read_unaligned()), (0, 0));
                assert_eq!(resume.read_unaligned(), cursor);
                status
            };
            for level in [0, 1, 2, 10, 502] {
                assert_eq!(run(nil, nil, level, 0), NERR_SUCCESS);
                assert_eq!(run(empty.as_ptr(), empty.as_ptr(), level, 0), NERR_SUCCESS);
            }
            assert_eq!(run(nil, nil, 501, 0), ERROR_INVALID_LEVEL);
            assert_eq!(run(user.as_ptr(), nil, 10, 0), NERR_INVALID_COMPUTER);
            assert_eq!(run(client.as_ptr(), nil, 10, 0), 2312);
            assert_eq!(run(nil, user.as_ptr(), 10, 0), NERR_USER_NOT_FOUND);
            assert_eq!(run(client.as_ptr(), user.as_ptr(), 10, 0), 2312);
            assert_eq!(run(client.as_ptr(), nil, 10, 1), NERR_SUCCESS);
            let limit = to_wide_z(&format!(r"\\{}", "x".repeat(1021)));
            let over = to_wide_z(&format!(r"\\{}", "x".repeat(1022)));
            assert_eq!(run(limit.as_ptr(), nil, 10, 0), 2312);
            assert_eq!(run(over.as_ptr(), nil, 10, 0), ERROR_INVALID_PARAMETER);
            assert_eq!(run(nil, limit.as_ptr(), 10, 0), NERR_USER_NOT_FOUND);
            assert_eq!(run(nil, over.as_ptr(), 10, 0), ERROR_INVALID_PARAMETER);
            assert_eq!(
                enumerate(client.as_ptr(), nil, nil, 10, out, 0, count, total, none),
                NERR_INVALID_COMPUTER
            );
            assert_eq!(
                enumerate(
                    nil,
                    nil,
                    nil,
                    10,
                    std::ptr::null_mut(),
                    0,
                    count,
                    total,
                    none
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                enumerate(nil, nil, nil, 10, out, 0, none, total, none),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                enumerate(nil, nil, nil, 10, out, 0, count, none, none),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!((slots[0], slots[21]), (0xcd, 0xcd));
            let mut sample =
                sam_state().lock().unwrap_or_else(|e| e.into_inner()).shares[0].clone();
            sample.current_uses = 1;
            assert_eq!(
                session_page_status(&[sample], 0, false, false),
                ERROR_NOT_SUPPORTED
            );
        }
    }

    #[test]
    fn service_statistics_never_publish_unmeasured_counters() {
        unsafe {
            let query = resolve!(
                NetStatisticsGet,
                unsafe extern "win64" fn(LPCWSTR, LPCWSTR, DWORD, DWORD, *mut *mut u8) -> DWORD
            );
            let local = to_wide_z(r"\\localhost");
            let remote = to_wide_z(r"\\offline.invalid");
            let mut slot = [0x5du8; 10];
            let out = slot.as_mut_ptr().add(1).cast::<*mut u8>();
            let mut text = [0xadu8; 66];
            let service = text.as_mut_ptr().add(1).cast::<u16>();
            for (name, code) in [("LanmanServer", 2114), ("lanmanWORKSTATION", 2138)] {
                write_wide_z(service, 32, name);
                for server in [std::ptr::null(), local.as_ptr()] {
                    out.write_unaligned(slot.as_mut_ptr());
                    assert_eq!(query(server, service, 0, 0, out), code);
                    assert!(out.read_unaligned().is_null());
                }
            }
            for (server, level, options, code) in [
                (local.as_ptr(), 1, 0, ERROR_INVALID_LEVEL),
                (local.as_ptr(), 0, 1, ERROR_INVALID_PARAMETER),
                (remote.as_ptr(), 0, 0, NERR_INVALID_COMPUTER),
            ] {
                out.write_unaligned(slot.as_mut_ptr());
                assert_eq!(query(server, service, level, options, out), code);
                assert!(out.read_unaligned().is_null());
            }
            write_wide_z(service, 32, "Unknown");
            assert_eq!(
                query(local.as_ptr(), service, 0, 0, out),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                query(local.as_ptr(), std::ptr::null(), 0, 0, out),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                query(local.as_ptr(), service, 0, 0, std::ptr::null_mut()),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                (slot[0], slot[9], text[0], text[65]),
                (0x5d, 0x5d, 0xad, 0xad)
            );
        }
    }

    #[test]
    fn remote_tod_separates_guest_uptime_from_utc_fractional_seconds() {
        unsafe {
            let query = resolve!(
                NetRemoteTOD,
                unsafe extern "win64" fn(LPCWSTR, *mut *mut u8) -> DWORD
            );
            let fixed =
                local_time_of_day(crate::types::unix_to_filetime(0, 987_654_321), 0x1234_5678)
                    .unwrap();
            assert_eq!(
                (
                    fixed.tod_year,
                    fixed.tod_month,
                    fixed.tod_day,
                    fixed.tod_weekday
                ),
                (1970, 1, 1, 4)
            );
            assert_eq!(
                (
                    fixed.tod_hours,
                    fixed.tod_mins,
                    fixed.tod_secs,
                    fixed.tod_hunds
                ),
                (0, 0, 0, 98)
            );
            assert_eq!((fixed.tod_elapsedt, fixed.tod_msecs), (0, 0x1234_5678));
            assert_eq!(
                fixed.tod_tinterval,
                crate::kernel32::time::SYSTEM_TIME_INCREMENT / 1_000
            );
            assert_eq!(local_time_of_day(0, 0).err(), Some(ERROR_INVALID_DATA));

            let mut slot = [0x5du8; 10];
            let output = slot.as_mut_ptr().add(1).cast::<*mut u8>();
            let before = crate::kernel32::time::GetTickCount();
            assert_eq!(query(std::ptr::null(), output), NERR_SUCCESS);
            let after = crate::kernel32::time::GetTickCount();
            let raw = output.read_unaligned();
            let info = raw.cast::<TimeOfDayInfo>().read_unaligned();
            assert!(info.tod_msecs.wrapping_sub(before) <= after.wrapping_sub(before));
            assert_eq!(NetApiBufferFree(raw.cast()), NERR_SUCCESS);
            assert_eq!(
                query(to_wide_z(r"\\outside.invalid").as_ptr(), output),
                ERROR_NO_BROWSER_SERVERS_FOUND
            );
            assert!(output.read_unaligned().is_null());
            assert_eq!((slot[0], slot[9]), (0x5d, 0x5d));
        }
    }

    // Wine 12.0-rc2 dlls/netapi32/tests/ds.c, including its two todo_wine
    // cases. [MS-DSSP] initializes an ordinary workstation with no upgrade,
    // no previous server role and an idle domain operation.
    #[test]
    fn local_role_queries_share_all_three_levels_and_free_with_dsrole() {
        use crate::misc::dsrole;
        unsafe {
            let query = resolve!(
                DsRoleGetPrimaryDomainInformation,
                unsafe extern "win64" fn(LPCWSTR, DWORD, *mut *mut u8) -> DWORD
            );
            let free = resolve!(DsRoleFreeMemory, unsafe extern "win64" fn(LPVOID));
            let server = std::ptr::null();
            let mut slot = [0x85u8; 10];
            let output = slot.as_mut_ptr().add(1).cast::<*mut u8>();
            let saved = crate::teb::last_error();
            crate::teb::set_last_error(0xaabb);
            assert_eq!(
                query(server, 1, std::ptr::null_mut()),
                ERROR_INVALID_PARAMETER
            );
            for level in [0, 4, u32::MAX] {
                assert_eq!(query(server, level, output), ERROR_INVALID_PARAMETER);
                assert!(output.read_unaligned().is_null());
            }
            assert_eq!(
                query(to_wide_z(r"\\elsewhere.invalid").as_ptr(), 2, output),
                ERROR_BAD_NETPATH
            );
            assert!(output.read_unaligned().is_null());
            let local = to_wide_z(r"\\localhost");
            assert_eq!(query(local.as_ptr(), 1, output), NERR_SUCCESS);
            let raw = output.read_unaligned();
            assert!(!raw.is_null());
            let role = raw.cast::<DsRolePrimaryDomainInfoBasic>().read_unaligned();
            assert_eq!(
                (role.machine_role, role.flags),
                (DSROLE_ROLE_STANDALONE_WORKSTATION, 0)
            );
            assert_eq!(read_wide_z(role.domain_name_flat, 32), DEFAULT_WORKGROUP);
            assert!(role.domain_name_dns.is_null() && role.domain_forest_name.is_null());
            dsrole::DsRoleFreeMemory(raw.cast());
            assert_eq!(query(server, 2, output), NERR_SUCCESS);
            let raw = output.read_unaligned();
            assert!(!raw.is_null());
            let upgrade = raw
                .cast::<dsrole::DsRoleUpgradeStatusInfo>()
                .read_unaligned();
            assert_eq!(upgrade.operation_state, 0);
            assert_eq!(upgrade.previous_server_state, dsrole::DSROLE_SERVER_UNKNOWN);
            free(raw.cast());
            assert_eq!(query(local.as_ptr(), 3, output), NERR_SUCCESS);
            let raw = output.read_unaligned();
            assert!(!raw.is_null());
            let state = raw
                .cast::<dsrole::DsRoleOperationStateInfo>()
                .read_unaligned();
            assert_eq!(state.operation_state, dsrole::DSROLE_OPERATION_IDLE);
            free(raw.cast());
            free(std::ptr::null_mut());
            assert_eq!((slot[0], slot[9]), (0x85, 0x85));
            assert_eq!(crate::teb::last_error(), 0xaabb);
            crate::teb::set_last_error(saved);
        }
    }

    #[test]
    fn workstation_server_and_account_names_have_level_specific_headers() {
        unsafe {
            let computer = resolve!(
                NetpGetComputerName,
                unsafe extern "win64" fn(*mut LPWSTR) -> DWORD
            );
            let join = resolve!(
                NetGetJoinInformation,
                unsafe extern "win64" fn(LPCWSTR, *mut LPWSTR, *mut DWORD) -> DWORD
            );
            type Query = unsafe extern "win64" fn(LPCWSTR, DWORD, *mut *mut u8) -> DWORD;
            let wksta = resolve!(NetWkstaGetInfo, Query);
            let server = resolve!(NetServerGetInfo, Query);
            let modals = resolve!(NetUserModalsGet, Query);
            let mut storage = [0x7cu8; 14];
            let slot = storage.as_mut_ptr().add(1).cast::<*mut u8>();
            let status = storage.as_mut_ptr().add(9).cast::<DWORD>();
            let local = to_wide_z(r"\\localhost");
            assert_eq!(computer(std::ptr::null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(computer(slot.cast()), NERR_SUCCESS);
            let raw = slot.read_unaligned();
            assert!(!raw.is_null());
            let name = read_wide_z(raw.cast(), DEFAULT_MAX_STR_LEN);
            assert_eq!(name, host_computer_name());
            assert_eq!(NetApiBufferFree(raw.cast()), NERR_SUCCESS);
            assert_eq!(join(local.as_ptr(), slot.cast(), status), NERR_SUCCESS);
            let raw = slot.read_unaligned();
            assert!(!raw.is_null());
            let group = read_wide_z(raw.cast(), 32);
            assert_eq!(status.read_unaligned(), NET_SETUP_WORKGROUP_NAME);
            assert_eq!(group, DEFAULT_WORKGROUP);
            assert_eq!(NetApiBufferFree(raw.cast()), NERR_SUCCESS);

            for (level, workstation_header, server_header) in
                [(100, 32, 16), (101, 40, 40), (102, 48, 72)]
            {
                assert_eq!(wksta(local.as_ptr(), level, slot), NERR_SUCCESS);
                let raw = slot.read_unaligned();
                assert!(!raw.is_null());
                let model = raw.cast::<WkstaInfo100>().read_unaligned();
                assert_eq!(
                    model.wki100_computername.cast::<u8>(),
                    raw.add(workstation_header)
                );
                assert_eq!(
                    read_wide_z(model.wki100_computername, DEFAULT_MAX_STR_LEN),
                    name
                );
                assert_eq!(read_wide_z(model.wki100_langroup, 32), group);
                if level >= 101 {
                    let extra = raw.cast::<WkstaInfo101>().read_unaligned();
                    assert_eq!(read_wide_z(extra.wki101_lanroot, 32), r"C:\Windows");
                }
                if level == 102 {
                    assert_eq!(
                        raw.cast::<WkstaInfo102>()
                            .read_unaligned()
                            .wki102_logged_on_users,
                        1
                    );
                }
                assert_eq!(NetApiBufferFree(raw.cast()), NERR_SUCCESS);

                assert_eq!(server(local.as_ptr(), level, slot), NERR_SUCCESS);
                let raw = slot.read_unaligned();
                assert!(!raw.is_null());
                let model = raw.cast::<ServerInfo100>().read_unaligned();
                assert_eq!(model.sv100_name.cast::<u8>(), raw.add(server_header));
                assert_eq!(read_wide_z(model.sv100_name, DEFAULT_MAX_STR_LEN), name);
                assert_eq!(NetApiBufferFree(raw.cast()), NERR_SUCCESS);
            }

            assert_eq!(modals(local.as_ptr(), 1, slot), NERR_SUCCESS);
            let raw = slot.read_unaligned();
            assert!(!raw.is_null());
            let role = raw.cast::<UserModalsInfo1>().read_unaligned();
            assert_eq!(role.usrmod1_role, 0);
            assert_eq!(role.usrmod1_primary.cast::<u8>(), raw.add(16));
            assert_eq!(role.usrmod1_primary.read_unaligned(), 0);
            assert_eq!(NetApiBufferFree(raw.cast()), NERR_SUCCESS);

            assert_eq!(modals(local.as_ptr(), 2, slot), NERR_SUCCESS);
            let raw = slot.read_unaligned();
            assert!(!raw.is_null());
            let account = raw.cast::<UserModalsInfo2>().read_unaligned();
            assert_eq!(
                read_wide_z(account.usrmod2_domain_name, DEFAULT_MAX_STR_LEN),
                name
            );
            assert_eq!(
                account
                    .usrmod2_domain_id
                    .cast::<[u8; 24]>()
                    .read_unaligned(),
                make_domain_sid()
            );
            assert_eq!(NetApiBufferFree(raw.cast()), NERR_SUCCESS);

            let remote = to_wide_z(r"\\offline.invalid");
            assert_eq!(modals(remote.as_ptr(), 1, slot), NERR_INVALID_COMPUTER);
            assert!(slot.read_unaligned().is_null());
            for query in [wksta, server, modals] {
                assert_eq!(query(local.as_ptr(), 999, slot), ERROR_INVALID_LEVEL);
                assert!(slot.read_unaligned().is_null());
                assert_eq!(
                    query(local.as_ptr(), 1, std::ptr::null_mut()),
                    ERROR_INVALID_PARAMETER
                );
            }
            assert_eq!((storage[0], storage[13]), (0x7c, 0x7c));
        }
    }

    #[test]
    fn workstation_snapshot_honors_preferred_length_and_resume() {
        unsafe {
            let mut direct = std::ptr::null_mut();
            let server = std::ptr::null();
            assert_eq!(NetWkstaUserGetInfo(server, 1, &mut direct), NERR_SUCCESS);
            let record = direct.cast::<WkstaUserInfo1>().read_unaligned();
            let name = read_wide_z(record.wkui1_username, 257);
            let domain = read_wide_z(record.wkui1_logon_domain, 261);
            let bytes = (std::mem::size_of::<WkstaUserInfo1>()
                + wstr_bytes(&name)
                + 2 * wstr_bytes(&domain)
                + wstr_bytes("")) as DWORD;
            assert_eq!(NetApiBufferFree(direct.cast()), NERR_SUCCESS);
            let (mut count, mut total, mut resume) = (0, 0, 0);
            let mut page = std::ptr::null_mut();
            assert_eq!(
                NetWkstaUserEnum(
                    server,
                    1,
                    &mut page,
                    bytes - 1,
                    &mut count,
                    &mut total,
                    &mut resume
                ),
                ERROR_MORE_DATA
            );
            assert_eq!((count, total, resume), (0, 1, 0));
            assert!(page.is_null());
            assert_eq!(
                NetWkstaUserEnum(
                    server,
                    1,
                    &mut page,
                    bytes,
                    &mut count,
                    &mut total,
                    &mut resume
                ),
                NERR_SUCCESS
            );
            assert_eq!((count, total, resume), (1, 1, 0));
            let user = page.cast::<WkstaUserInfo1>().read_unaligned();
            assert_eq!(read_wide_z(user.wkui1_username, 257), name);
            assert_eq!(read_wide_z(user.wkui1_logon_domain, 261), domain);
            assert_eq!(NetApiBufferFree(page.cast()), NERR_SUCCESS);
            resume = 1;
            assert_eq!(
                NetWkstaUserEnum(
                    server,
                    1,
                    &mut page,
                    bytes,
                    &mut count,
                    &mut total,
                    &mut resume
                ),
                NERR_SUCCESS
            );
            assert_eq!((count, total, resume), (0, 0, 0));
            assert!(page.is_null());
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
            ncb.ncb_lana_num = 1; // only the guest loopback adapter is present
            assert_eq!(Netbios((&mut ncb as *mut Ncb).cast()), 0x23);
            assert_eq!(ncb.ncb_retcode, 0x23);
            assert_eq!(ncb.ncb_cmd_cplt, 0x23);
            assert_eq!(ncb.ncb_name[15], b'Z');
        }
    }

    #[test]
    fn dav_path_conversions_follow_windows_port_and_length_rules() {
        unsafe {
            type Convert = unsafe extern "win64" fn(LPCWSTR, LPWSTR, *mut DWORD) -> DWORD;
            let http = resolve!(DavGetHTTPFromUNCPath, Convert);
            let unc = resolve!(DavGetUNCFromHTTPPath, Convert);
            let mut storage = [0xadu8; 134];
            let size = storage.as_mut_ptr().add(1).cast::<DWORD>();
            let out = storage.as_mut_ptr().add(5).cast::<u16>();
            // Include the Win10 1709+ results marked todo_wine in
            // dlls/netapi32/tests/access.c, including duplicate final slashes.
            for (convert, input, expected) in [
                (http, r"\\a\b", "http://a/b"),
                (http, r"//a/b", "http://a/b"),
                (http, r"\\a@ssl@443\b", "https://a/b"),
                (http, r"\\a@SSL@80\b\", "https://a:80/b"),
                (http, r"\\a@8080\café", "http://a:8080/café"),
                (unc, "https://host:443", r"\\host@SSL\DavWWWRoot"),
                (unc, "http://server:80/path//", r"\\server\DavWWWRoot\path"),
                (unc, "HTTP://server:81/🦊", r"\\server@81\DavWWWRoot\🦊"),
            ] {
                let input = to_wide_z(input);
                let required = to_wide_z(expected).len() as DWORD;
                storage.fill(0xad);
                size.write_unaligned(0);
                assert_eq!(
                    convert(input.as_ptr(), std::ptr::null_mut(), size),
                    ERROR_INSUFFICIENT_BUFFER
                );
                assert_eq!(size.read_unaligned(), required);
                size.write_unaligned(required - 1);
                assert_eq!(
                    convert(input.as_ptr(), out, size),
                    ERROR_INSUFFICIENT_BUFFER
                );
                assert!(storage[5..].iter().all(|&v| v == 0xad));
                assert_eq!(convert(input.as_ptr(), out, size), ERROR_SUCCESS);
                assert_eq!(size.read_unaligned(), required);
                assert_eq!(read_wide_z(out, 64), expected);
                assert!(storage[5 + required as usize * 2..]
                    .iter()
                    .all(|&v| v == 0xad));
                assert_eq!(storage[0], 0xad);
            }
            storage.fill(0xad);
            for (convert, path, code) in [
                (http, r"\\host@80@SSL\path", ERROR_INVALID_PARAMETER),
                (http, r"\\host@tls\path", ERROR_INVALID_PARAMETER),
                (http, r"\\.\a", ERROR_BAD_NET_NAME),
                (http, r"\\host\path\\", ERROR_BAD_NET_NAME),
                (http, r"\\host\path:", ERROR_BAD_NET_NAME),
                (unc, r"\\host\path", ERROR_INVALID_PARAMETER),
                (unc, "http:host", ERROR_BAD_NET_NAME),
                (unc, "http://", ERROR_BAD_NETPATH),
                (unc, "http://host:65537", ERROR_BAD_NETPATH),
                (unc, "http://host:/path", ERROR_BAD_NETPATH),
            ] {
                size.write_unaligned(64);
                assert_eq!(convert(to_wide_z(path).as_ptr(), out, size), code, "{path}");
                assert_eq!(size.read_unaligned(), 64);
                assert!(storage[5..].iter().all(|&v| v == 0xad));
            }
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
