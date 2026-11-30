// Ported from Wine 11.23 dlls/clusapi/ and include/clusapi.h (LGPL-2.1-or-later)
//! `clusapi.dll`: Windows Failover Cluster Management API.
//!
//! Implements `GetNodeClusterState` (reporting `ClusterStateNotInstalled`),
//! handle-tracked `OpenCluster`, `CloseCluster`, `GetClusterInformation`,
//! `ClusterOpenEnum`, `ClusterCloseEnum`, `ClusterEnum`, and
//! `ClusterGetEnumCount`, plus the full `clusapi.spec` surface returning honest
//! documented Win32 errors for unsupported cluster operations.

use crate::strings::from_wide;
use crate::teb::set_last_error;
use crate::types::err::*;
use crate::types::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & ABI structures (clusapi.h)
// ---------------------------------------------------------------------------

pub const CLUSTER_STATE_NOT_INSTALLED: DWORD = 0x00;
pub const CLUSTER_STATE_NOT_CONFIGURED: DWORD = 0x01;
pub const CLUSTER_STATE_NOT_RUNNING: DWORD = 0x03;
pub const CLUSTER_STATE_RUNNING: DWORD = 0x13;

pub const CLUSTER_GROUP_STATE_UNKNOWN: i32 = -1;
pub const CLUSTER_NODE_STATE_UNKNOWN: i32 = -1;
pub const CLUSTER_RESOURCE_STATE_UNKNOWN: i32 = -1;
pub const CLUSTER_NETWORK_STATE_UNKNOWN: i32 = -1;
pub const CLUSTER_NETINTERFACE_STATE_UNKNOWN: i32 = -1;

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CLUSTERVERSIONINFO {
    pub dwVersionInfoSize: DWORD,
    pub MajorVersion: WORD,
    pub MinorVersion: WORD,
    pub BuildNumber: WORD,
    pub szVendorId: [WCHAR; 64],
    pub szCSDVersion: [WCHAR; 64],
    pub dwClusterHighestVersion: DWORD,
    pub dwClusterLowestVersion: DWORD,
    pub dwFlags: DWORD,
    pub dwReserved: DWORD,
}
const _: () = assert!(std::mem::size_of::<CLUSTERVERSIONINFO>() == 284);

// ---------------------------------------------------------------------------
// Tracked cluster & enumerator handle tables
// ---------------------------------------------------------------------------

struct ClusterHandle {
    _name: String,
}

struct ClusterEnumHandle {
    _enum_type: DWORD,
}

static NEXT_CLUSTER_HANDLE: AtomicUsize = AtomicUsize::new(0xC100_0001);
static NEXT_ENUM_HANDLE: AtomicUsize = AtomicUsize::new(0xC1E0_0001);

fn cluster_table() -> &'static Mutex<HashMap<usize, ClusterHandle>> {
    static TABLE: OnceLock<Mutex<HashMap<usize, ClusterHandle>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn enum_table() -> &'static Mutex<HashMap<usize, ClusterEnumHandle>> {
    static TABLE: OnceLock<Mutex<HashMap<usize, ClusterEnumHandle>>> = OnceLock::new();
    TABLE.get_or_init(|| Mutex::new(HashMap::new()))
}

fn write_fixed_wide(dst: &mut [u16], s: &str) {
    dst.fill(0);
    for (i, u) in s.encode_utf16().take(dst.len().saturating_sub(1)).enumerate() {
        dst[i] = u;
    }
}

// ---------------------------------------------------------------------------
// Core implemented Cluster API functions
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn GetNodeClusterState(
    _lpszNodeName: LPCWSTR,
    pdwClusterState: *mut DWORD,
) -> DWORD {
    if pdwClusterState.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    std::ptr::write_unaligned(pdwClusterState, CLUSTER_STATE_NOT_INSTALLED);
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn OpenCluster(lpszClusterName: LPCWSTR) -> HANDLE {
    let name = if lpszClusterName.is_null() {
        String::new()
    } else {
        from_wide(lpszClusterName)
    };
    let h = NEXT_CLUSTER_HANDLE.fetch_add(1, Ordering::Relaxed);
    cluster_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(h, ClusterHandle { _name: name });
    h as HANDLE
}

pub unsafe extern "win64" fn CloseCluster(hCluster: HANDLE) -> BOOL {
    if hCluster.is_null() {
        set_last_error(ERROR_INVALID_HANDLE);
        return FALSE;
    }
    let removed = cluster_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(hCluster as usize))
        .is_some();
    if removed {
        TRUE
    } else {
        set_last_error(ERROR_INVALID_HANDLE);
        FALSE
    }
}

pub unsafe extern "win64" fn GetClusterInformation(
    hCluster: HANDLE,
    lpszClusterName: LPWSTR,
    lpcchClusterName: *mut DWORD,
    lpClusterInfo: *mut CLUSTERVERSIONINFO,
) -> DWORD {
    if hCluster.is_null()
        || !cluster_table()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&(hCluster as usize))
    {
        return ERROR_INVALID_HANDLE;
    }
    if lpcchClusterName.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let cap = std::ptr::read_unaligned(lpcchClusterName);
    if !lpszClusterName.is_null() && cap > 0 {
        std::ptr::write_unaligned(lpszClusterName, 0);
    }
    std::ptr::write_unaligned(lpcchClusterName, 0);

    if !lpClusterInfo.is_null() {
        let mut info = std::ptr::read_unaligned(lpClusterInfo);
        if info.dwVersionInfoSize < std::mem::size_of::<CLUSTERVERSIONINFO>() as DWORD {
            return ERROR_INVALID_PARAMETER;
        }
        info.MajorVersion = 10;
        info.MinorVersion = 0;
        info.BuildNumber = 19041;
        write_fixed_wide(&mut info.szVendorId, "Microsoft");
        write_fixed_wide(&mut info.szCSDVersion, "");
        info.dwClusterHighestVersion = 0x000A_0000;
        info.dwClusterLowestVersion = 0x000A_0000;
        info.dwFlags = 0;
        info.dwReserved = 0;
        std::ptr::write_unaligned(lpClusterInfo, info);
    }
    ERROR_SUCCESS
}

pub unsafe extern "win64" fn ClusterOpenEnum(hCluster: HANDLE, dwType: DWORD) -> HANDLE {
    if hCluster.is_null()
        || !cluster_table()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&(hCluster as usize))
    {
        set_last_error(ERROR_INVALID_HANDLE);
        return std::ptr::null_mut();
    }
    let h = NEXT_ENUM_HANDLE.fetch_add(1, Ordering::Relaxed);
    enum_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .insert(h, ClusterEnumHandle { _enum_type: dwType });
    h as HANDLE
}

pub unsafe extern "win64" fn ClusterCloseEnum(hEnum: HANDLE) -> DWORD {
    if hEnum.is_null() {
        return ERROR_INVALID_HANDLE;
    }
    let removed = enum_table()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .remove(&(hEnum as usize))
        .is_some();
    if removed { ERROR_SUCCESS } else { ERROR_INVALID_HANDLE }
}

pub unsafe extern "win64" fn ClusterEnum(
    hEnum: HANDLE,
    _dwIndex: DWORD,
    lpdwType: *mut DWORD,
    _lpszName: LPWSTR,
    lpcchName: *mut DWORD,
) -> DWORD {
    if hEnum.is_null()
        || !enum_table()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&(hEnum as usize))
    {
        return ERROR_INVALID_HANDLE;
    }
    if lpdwType.is_null() || lpcchName.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    ERROR_NO_MORE_ITEMS
}

pub unsafe extern "win64" fn ClusterGetEnumCount(hEnum: HANDLE) -> DWORD {
    if hEnum.is_null()
        || !enum_table()
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .contains_key(&(hEnum as usize))
    {
        set_last_error(ERROR_INVALID_HANDLE);
    }
    0
}

// ---------------------------------------------------------------------------
// Remaining clusapi.spec exports (honest Win32 unsupported/not-installed errors)
// ---------------------------------------------------------------------------

macro_rules! clus_err_exports {
    ($($name:ident),* $(,)?) => {
        $(
            pub unsafe extern "win64" fn $name() -> DWORD {
                set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
                ERROR_CALL_NOT_IMPLEMENTED
            }
        )*
    };
}

macro_rules! clus_null_handle_exports {
    ($($name:ident),* $(,)?) => {
        $(
            pub unsafe extern "win64" fn $name() -> HANDLE {
                set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
                std::ptr::null_mut()
            }
        )*
    };
}

macro_rules! clus_false_exports {
    ($($name:ident),* $(,)?) => {
        $(
            pub unsafe extern "win64" fn $name() -> BOOL {
                set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
                FALSE
            }
        )*
    };
}

macro_rules! clus_unknown_state_exports {
    ($($name:ident),* $(,)?) => {
        $(
            pub unsafe extern "win64" fn $name() -> INT {
                set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
                -1
            }
        )*
    };
}

// @exports AddClusterResourceDependency AddClusterResourceNode BackupClusterDatabase ChangeClusterResourceGroup
// @exports ClusterControl ClusterGroupCloseEnum ClusterGroupControl ClusterGroupEnum ClusterGroupGetEnumCount
// @exports ClusterNetInterfaceControl ClusterNetworkCloseEnum ClusterNetworkControl ClusterNetworkEnum ClusterNetworkGetEnumCount
// @exports ClusterNodeCloseEnum ClusterNodeControl ClusterNodeEnum ClusterNodeGetEnumCount
// @exports ClusterRegCloseKey ClusterRegCreateKey ClusterRegDeleteKey ClusterRegDeleteValue ClusterRegEnumKey ClusterRegEnumValue
// @exports ClusterRegGetKeySecurity ClusterRegOpenKey ClusterRegQueryInfoKey ClusterRegQueryValue ClusterRegSetKeySecurity ClusterRegSetValue
// @exports ClusterResourceCloseEnum ClusterResourceControl ClusterResourceEnum ClusterResourceGetEnumCount
// @exports ClusterResourceTypeCloseEnum ClusterResourceTypeControl ClusterResourceTypeEnum ClusterResourceTypeGetEnumCount
// @exports CreateClusterResourceType DeleteClusterGroup DeleteClusterResource DeleteClusterResourceType
// @exports EvictClusterNode EvictClusterNodeEx FailClusterResource GetClusterNetworkId GetClusterNodeId GetClusterNotify
// @exports GetClusterQuorumResource GetClusterResourceNetworkName MoveClusterGroup OfflineClusterGroup OfflineClusterResource
// @exports OnlineClusterGroup OnlineClusterResource PauseClusterNode RegisterClusterNotify RemoveClusterResourceDependency
// @exports RemoveClusterResourceNode RestoreClusterDatabase ResumeClusterNode SetClusterGroupName SetClusterGroupNodeList
// @exports SetClusterName SetClusterNetworkName SetClusterNetworkPriorityOrder SetClusterQuorumResource SetClusterResourceName
// @exports SetClusterServiceAccountPassword
clus_err_exports!(
    AddClusterResourceDependency,
    AddClusterResourceNode,
    BackupClusterDatabase,
    ChangeClusterResourceGroup,
    ClusterControl,
    ClusterGroupCloseEnum,
    ClusterGroupControl,
    ClusterGroupEnum,
    ClusterGroupGetEnumCount,
    ClusterNetInterfaceControl,
    ClusterNetworkCloseEnum,
    ClusterNetworkControl,
    ClusterNetworkEnum,
    ClusterNetworkGetEnumCount,
    ClusterNodeCloseEnum,
    ClusterNodeControl,
    ClusterNodeEnum,
    ClusterNodeGetEnumCount,
    ClusterRegCloseKey,
    ClusterRegCreateKey,
    ClusterRegDeleteKey,
    ClusterRegDeleteValue,
    ClusterRegEnumKey,
    ClusterRegEnumValue,
    ClusterRegGetKeySecurity,
    ClusterRegOpenKey,
    ClusterRegQueryInfoKey,
    ClusterRegQueryValue,
    ClusterRegSetKeySecurity,
    ClusterRegSetValue,
    ClusterResourceCloseEnum,
    ClusterResourceControl,
    ClusterResourceEnum,
    ClusterResourceGetEnumCount,
    ClusterResourceTypeCloseEnum,
    ClusterResourceTypeControl,
    ClusterResourceTypeEnum,
    ClusterResourceTypeGetEnumCount,
    CreateClusterResourceType,
    DeleteClusterGroup,
    DeleteClusterResource,
    DeleteClusterResourceType,
    EvictClusterNode,
    EvictClusterNodeEx,
    FailClusterResource,
    GetClusterNetworkId,
    GetClusterNodeId,
    GetClusterNotify,
    GetClusterQuorumResource,
    GetClusterResourceNetworkName,
    MoveClusterGroup,
    OfflineClusterGroup,
    OfflineClusterResource,
    OnlineClusterGroup,
    OnlineClusterResource,
    PauseClusterNode,
    RegisterClusterNotify,
    RemoveClusterResourceDependency,
    RemoveClusterResourceNode,
    RestoreClusterDatabase,
    ResumeClusterNode,
    SetClusterGroupName,
    SetClusterGroupNodeList,
    SetClusterName,
    SetClusterNetworkName,
    SetClusterNetworkPriorityOrder,
    SetClusterQuorumResource,
    SetClusterResourceName,
    SetClusterServiceAccountPassword,
);

// @exports ClusterGroupOpenEnum ClusterNetworkOpenEnum ClusterNodeOpenEnum ClusterResourceOpenEnum ClusterResourceTypeOpenEnum
// @exports CreateClusterGroup CreateClusterNotifyPort CreateClusterResource
// @exports GetClusterFromGroup GetClusterFromNetInterface GetClusterFromNetwork GetClusterFromNode GetClusterFromResource
// @exports GetClusterGroupKey GetClusterKey GetClusterNetInterfaceKey GetClusterNetworkKey GetClusterNodeKey
// @exports GetClusterResourceKey GetClusterResourceTypeKey
// @exports OpenClusterGroup OpenClusterNetInterface OpenClusterNetwork OpenClusterNode OpenClusterResource
clus_null_handle_exports!(
    ClusterGroupOpenEnum,
    ClusterNetworkOpenEnum,
    ClusterNodeOpenEnum,
    ClusterResourceOpenEnum,
    ClusterResourceTypeOpenEnum,
    CreateClusterGroup,
    CreateClusterNotifyPort,
    CreateClusterResource,
    GetClusterFromGroup,
    GetClusterFromNetInterface,
    GetClusterFromNetwork,
    GetClusterFromNode,
    GetClusterFromResource,
    GetClusterGroupKey,
    GetClusterKey,
    GetClusterNetInterfaceKey,
    GetClusterNetworkKey,
    GetClusterNodeKey,
    GetClusterResourceKey,
    GetClusterResourceTypeKey,
    OpenClusterGroup,
    OpenClusterNetInterface,
    OpenClusterNetwork,
    OpenClusterNode,
    OpenClusterResource,
);

// @exports CanResourceBeDependent CloseClusterGroup CloseClusterNetInterface CloseClusterNetwork CloseClusterNode CloseClusterNotifyPort CloseClusterResource
clus_false_exports!(
    CanResourceBeDependent,
    CloseClusterGroup,
    CloseClusterNetInterface,
    CloseClusterNetwork,
    CloseClusterNode,
    CloseClusterNotifyPort,
    CloseClusterResource,
);

// @exports GetClusterGroupState GetClusterNetInterfaceState GetClusterNetworkState GetClusterNodeState GetClusterResourceState
clus_unknown_state_exports!(
    GetClusterGroupState,
    GetClusterNetInterfaceState,
    GetClusterNetworkState,
    GetClusterNodeState,
    GetClusterResourceState,
);

// `GetClusterNetInterface` returns DWORD (ERROR_CALL_NOT_IMPLEMENTED)
pub unsafe extern "win64" fn GetClusterNetInterface() -> DWORD {
    set_last_error(ERROR_CALL_NOT_IMPLEMENTED);
    ERROR_CALL_NOT_IMPLEMENTED
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn node_cluster_state_open_enum_info_and_close() {
        unsafe {
            assert_eq!(GetNodeClusterState(std::ptr::null(), std::ptr::null_mut()), ERROR_INVALID_PARAMETER);

            let mut state = 0xFFFF_FFFFu32;
            assert_eq!(GetNodeClusterState(std::ptr::null(), &mut state), ERROR_SUCCESS);
            assert_eq!(state, CLUSTER_STATE_NOT_INSTALLED);

            let h = OpenCluster(std::ptr::null());
            assert!(!h.is_null());

            let mut cch = 32u32;
            let mut name_buf = [0x41u16; 32];
            let mut ver: CLUSTERVERSIONINFO = std::mem::zeroed();
            ver.dwVersionInfoSize = std::mem::size_of::<CLUSTERVERSIONINFO>() as u32;
            assert_eq!(GetClusterInformation(h, name_buf.as_mut_ptr(), &mut cch, &mut ver), ERROR_SUCCESS);
            assert_eq!(cch, 0);
            assert_eq!(name_buf[0], 0);
            assert_eq!(ver.MajorVersion, 10);
            assert_eq!(ver.BuildNumber, 19041);

            let henum = ClusterOpenEnum(h, 1);
            assert!(!henum.is_null());
            assert_eq!(ClusterGetEnumCount(henum), 0);

            let mut ty = 0u32;
            let mut nlen = 32u32;
            assert_eq!(ClusterEnum(henum, 0, &mut ty, name_buf.as_mut_ptr(), &mut nlen), ERROR_NO_MORE_ITEMS);
            assert_eq!(ClusterCloseEnum(henum), ERROR_SUCCESS);
            assert_eq!(ClusterCloseEnum(henum), ERROR_INVALID_HANDLE);

            assert_eq!(CloseCluster(h), TRUE);
            assert_eq!(CloseCluster(h), FALSE);
            assert!(ClusterOpenEnum(h, 1).is_null());
        }
    }

    #[test]
    fn exports_present_in_clusapi_table() {
        for sym in [
            "GetNodeClusterState",
            "OpenCluster",
            "CloseCluster",
            "GetClusterInformation",
            "ClusterOpenEnum",
            "ClusterCloseEnum",
            "ClusterEnum",
            "ClusterGetEnumCount",
            "OpenClusterNode",
            "CloseClusterNode",
            "GetClusterNodeState",
            "ClusterRegOpenKey",
            "GetClusterNetInterface",
        ] {
            assert!(
                crate::lookup("clusapi.dll", sym).is_some(),
                "missing export clusapi.dll!{sym}"
            );
        }
    }
}
