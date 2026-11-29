// Ported from Wine 11.23 dlls/cldapi/ and include/cfapi.h (LGPL-2.1-or-later)
//! `cldapi.dll`: Windows Cloud Files API (Cloud Filter / OneDrive placeholders).
//!
//! Implements placeholder state classification (`CfGetPlaceholderStateFromAttributeTag`,
//! `CfGetPlaceholderStateFromFileInfo`, `CfGetPlaceholderStateFromFindData`),
//! `CfGetPlatformInfo`, sync-root registration & connection tracking
//! (`CfRegisterSyncRoot`, `CfUnregisterSyncRoot`, `CfConnectSyncRoot`,
//! `CfDisconnectSyncRoot`, `CfGetSyncRootInfoByPath`, `CfGetSyncRootInfoByHandle`),
//! `CfGetPlaceholderInfo`, `CfCloseHandle`, plus the complete `cldapi.spec` surface.

use crate::strings::from_wide;
use crate::types::err::*;
use crate::types::*;
use std::collections::HashMap;
use std::sync::atomic::{AtomicI64, Ordering};
use std::sync::{Mutex, OnceLock};

pub static EXTRA_EXPORTS: &[crate::Export] = &[];
pub static ORDINALS: &[(u16, &str)] = &[];

// ---------------------------------------------------------------------------
// Constants & ABI structures (cfapi.h)
// ---------------------------------------------------------------------------

// CF_PLACEHOLDER_STATE
pub const CF_PLACEHOLDER_STATE_NO_STATES: u32 = 0x0000_0000;
pub const CF_PLACEHOLDER_STATE_PLACEHOLDER: u32 = 0x0000_0001;
pub const CF_PLACEHOLDER_STATE_SYNC_ROOT: u32 = 0x0000_0002;
pub const CF_PLACEHOLDER_STATE_ESSENTIAL_PROP_PRESENT: u32 = 0x0000_0004;
pub const CF_PLACEHOLDER_STATE_IN_SYNC: u32 = 0x0000_0008;
pub const CF_PLACEHOLDER_STATE_PARTIAL: u32 = 0x0000_0010;
pub const CF_PLACEHOLDER_STATE_PARTIALLY_ON_DISK: u32 = 0x0000_0020;
pub const CF_PLACEHOLDER_STATE_INVALID: u32 = 0xFFFF_FFFF;

// CF_PLACEHOLDER_INFO_CLASS
pub const CF_PLACEHOLDER_INFO_BASIC: u32 = 0;
pub const CF_PLACEHOLDER_INFO_STANDARD: u32 = 1;

// CF_SYNC_ROOT_INFO_CLASS
pub const CF_SYNC_ROOT_INFO_BASIC: u32 = 0;
pub const CF_SYNC_ROOT_INFO_STANDARD: u32 = 1;
pub const CF_SYNC_ROOT_INFO_PROVIDER: u32 = 2;

// NTFS attributes & Cloud Filter reparse tags
pub const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0000_0400;
pub const FILE_ATTRIBUTE_OFFLINE: u32 = 0x0000_1000;
pub const FILE_ATTRIBUTE_RECALL_ON_OPEN: u32 = 0x0004_0000;
pub const FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS: u32 = 0x0040_0000;

pub const IO_REPARSE_TAG_CLOUD: u32 = 0x9000_001A;
pub const IO_REPARSE_TAG_CLOUD_1: u32 = 0x9000_101A;
pub const IO_REPARSE_TAG_CLOUD_2: u32 = 0x9000_201A;
pub const IO_REPARSE_TAG_CLOUD_3: u32 = 0x9000_301A;
pub const IO_REPARSE_TAG_CLOUD_4: u32 = 0x9000_401A;
pub const IO_REPARSE_TAG_CLOUD_5: u32 = 0x9000_501A;
pub const IO_REPARSE_TAG_CLOUD_6: u32 = 0x9000_601A;
pub const IO_REPARSE_TAG_CLOUD_7: u32 = 0x9000_701A;
pub const IO_REPARSE_TAG_CLOUD_MASK: u32 = 0x0000_F000;

// Cloud Files HRESULTs
const ERROR_NOT_A_CLOUD_FILE: u32 = 376;
const ERROR_CLOUD_FILE_NOT_UNDER_SYNC_ROOT: u32 = 380;
pub const HRESULT_NOT_A_CLOUD_FILE: HRESULT =
    ((ERROR_NOT_A_CLOUD_FILE & 0xFFFF) | 0x8007_0000) as HRESULT;
pub const HRESULT_NOT_UNDER_SYNC_ROOT: HRESULT =
    ((ERROR_CLOUD_FILE_NOT_UNDER_SYNC_ROOT & 0xFFFF) | 0x8007_0000) as HRESULT;
const HRESULT_MORE_DATA: HRESULT = ((ERROR_MORE_DATA & 0xFFFF) | 0x8007_0000) as HRESULT;
const E_HANDLE: HRESULT = 0x8007_0006u32 as i32;

// NT FILE_INFORMATION_CLASS values used by CfGetPlaceholderStateFromFileInfo
const FILE_FULL_DIRECTORY_INFORMATION: u32 = 2;
const FILE_BOTH_DIRECTORY_INFORMATION: u32 = 3;
const FILE_BASIC_INFORMATION: u32 = 4;
const FILE_STANDARD_INFORMATION: u32 = 5;
const FILE_ATTRIBUTE_TAG_INFORMATION: u32 = 35;
const FILE_ID_BOTH_DIRECTORY_INFORMATION: u32 = 37;
const FILE_ID_FULL_DIRECTORY_INFORMATION: u32 = 38;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct CF_PLATFORM_INFO {
    pub BuildNumber: DWORD,
    pub RevisionNumber: DWORD,
    pub IntegrationNumber: DWORD,
}
const _: () = assert!(std::mem::size_of::<CF_PLATFORM_INFO>() == 12);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct CF_SYNC_ROOT_BASIC_INFO {
    pub SyncRootFileId: i64,
}
const _: () = assert!(std::mem::size_of::<CF_SYNC_ROOT_BASIC_INFO>() == 8);

// ---------------------------------------------------------------------------
// Sync-root registration & connection state
// ---------------------------------------------------------------------------

struct SyncRootEntry {
    norm_path: String,
    file_id: i64,
    provider_status: u32,
}

struct SyncConnection {
    _sync_root_path: String,
    _callback_context: usize,
    _connect_flags: u32,
}

#[derive(Default)]
struct CloudState {
    roots: Vec<SyncRootEntry>,
    connections: HashMap<i64, SyncConnection>,
}

static NEXT_CONN_KEY: AtomicI64 = AtomicI64::new(0xCF00_0001);
static NEXT_ROOT_ID: AtomicI64 = AtomicI64::new(0x1000_0001);

fn cloud_state() -> &'static Mutex<CloudState> {
    static STATE: OnceLock<Mutex<CloudState>> = OnceLock::new();
    STATE.get_or_init(|| Mutex::new(CloudState::default()))
}

fn normalize_sync_path(p: &str) -> String {
    p.trim()
        .replace('/', "\\")
        .trim_end_matches('\\')
        .to_ascii_uppercase()
}

fn is_under_root(path_norm: &str, root_norm: &str) -> bool {
    if path_norm == root_norm {
        return true;
    }
    path_norm.len() > root_norm.len()
        && path_norm.starts_with(root_norm)
        && path_norm.as_bytes()[root_norm.len()] == b'\\'
}

// ---------------------------------------------------------------------------
// Core implemented Cloud Files API exports
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn CfGetPlatformInfo(PlatformVersion: *mut CF_PLATFORM_INFO) -> HRESULT {
    if PlatformVersion.is_null() {
        return E_POINTER;
    }
    std::ptr::write_unaligned(
        PlatformVersion,
        CF_PLATFORM_INFO {
            BuildNumber: 19041,
            RevisionNumber: 1,
            IntegrationNumber: 1,
        },
    );
    S_OK
}

pub unsafe extern "win64" fn CfGetPlaceholderStateFromAttributeTag(
    FileAttributes: DWORD,
    ReparseTag: DWORD,
) -> u32 {
    if (FileAttributes & FILE_ATTRIBUTE_REPARSE_POINT) == 0 {
        return CF_PLACEHOLDER_STATE_NO_STATES;
    }
    // Cloud filter reparse tags are 0x9000_x01A (masking nibble 0x0000_F000).
    if (ReparseTag & !IO_REPARSE_TAG_CLOUD_MASK) != IO_REPARSE_TAG_CLOUD {
        return CF_PLACEHOLDER_STATE_NO_STATES;
    }

    let mut state = CF_PLACEHOLDER_STATE_PLACEHOLDER;
    let variant = (ReparseTag & IO_REPARSE_TAG_CLOUD_MASK) >> 12;

    if (FileAttributes & (FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS | FILE_ATTRIBUTE_OFFLINE)) != 0 {
        state |= CF_PLACEHOLDER_STATE_PARTIAL;
    }
    if (FileAttributes & FILE_ATTRIBUTE_RECALL_ON_OPEN) != 0 {
        state |= CF_PLACEHOLDER_STATE_PARTIAL;
    }
    // Tag sub-variants encode partial/partially-on-disk/in-sync placeholder traits.
    match variant {
        0 => {
            state |= CF_PLACEHOLDER_STATE_SYNC_ROOT;
        }
        2 | 3 | 6 | 7 => {
            state |= CF_PLACEHOLDER_STATE_PARTIAL;
        }
        4 | 5 => {
            state |= CF_PLACEHOLDER_STATE_IN_SYNC;
        }
        _ => {}
    }
    state
}

pub unsafe extern "win64" fn CfGetPlaceholderStateFromFileInfo(
    InfoBuffer: LPCVOID,
    InfoClass: u32,
) -> u32 {
    if InfoBuffer.is_null() {
        return CF_PLACEHOLDER_STATE_INVALID;
    }
    let p = InfoBuffer as *const u8;
    match InfoClass {
        FILE_BASIC_INFORMATION => {
            // FILE_BASIC_INFORMATION: Creation/LastAccess/LastWrite/ChangeTime (4*8 = 32), FileAttributes (u32)
            let attrs = std::ptr::read_unaligned(p.add(32) as *const u32);
            CfGetPlaceholderStateFromAttributeTag(attrs, 0)
        }
        FILE_STANDARD_INFORMATION => CF_PLACEHOLDER_STATE_NO_STATES,
        FILE_ATTRIBUTE_TAG_INFORMATION => {
            // FILE_ATTRIBUTE_TAG_INFORMATION: FileAttributes (0), ReparseTag (4)
            let attrs = std::ptr::read_unaligned(p as *const u32);
            let tag = std::ptr::read_unaligned(p.add(4) as *const u32);
            CfGetPlaceholderStateFromAttributeTag(attrs, tag)
        }
        FILE_FULL_DIRECTORY_INFORMATION
        | FILE_BOTH_DIRECTORY_INFORMATION
        | FILE_ID_BOTH_DIRECTORY_INFORMATION
        | FILE_ID_FULL_DIRECTORY_INFORMATION => {
            // FileAttributes at offset 56, EaSize (ReparseTag when reparse point) at offset 64.
            let attrs = std::ptr::read_unaligned(p.add(56) as *const u32);
            let tag = std::ptr::read_unaligned(p.add(64) as *const u32);
            CfGetPlaceholderStateFromAttributeTag(attrs, tag)
        }
        _ => CF_PLACEHOLDER_STATE_INVALID,
    }
}

pub unsafe extern "win64" fn CfGetPlaceholderStateFromFindData(FindData: LPCVOID) -> u32 {
    if FindData.is_null() {
        return CF_PLACEHOLDER_STATE_INVALID;
    }
    let p = FindData as *const u8;
    // WIN32_FIND_DATA{A,W}: dwFileAttributes at 0, dwReserved0 (reparse tag) at 36.
    let attrs = std::ptr::read_unaligned(p as *const u32);
    let tag = std::ptr::read_unaligned(p.add(36) as *const u32);
    CfGetPlaceholderStateFromAttributeTag(attrs, tag)
}

pub unsafe extern "win64" fn CfGetPlaceholderInfo(
    FileHandle: HANDLE,
    InfoClass: u32,
    InfoBuffer: LPVOID,
    InfoBufferLength: DWORD,
    ReturnedLength: *mut DWORD,
) -> HRESULT {
    if !ReturnedLength.is_null() {
        std::ptr::write_unaligned(ReturnedLength, 0);
    }
    if FileHandle.is_null() || FileHandle == INVALID_HANDLE_VALUE {
        return E_HANDLE;
    }
    if InfoClass > CF_PLACEHOLDER_INFO_STANDARD || (InfoBufferLength > 0 && InfoBuffer.is_null()) {
        return E_INVALIDARG;
    }
    HRESULT_NOT_A_CLOUD_FILE
}

pub unsafe extern "win64" fn CfRegisterSyncRoot(
    SyncRootPath: LPCWSTR,
    _Registration: LPCVOID,
    _Policies: LPCVOID,
    _RegisterFlags: u32,
) -> HRESULT {
    if SyncRootPath.is_null() {
        return E_INVALIDARG;
    }
    let path = normalize_sync_path(&from_wide(SyncRootPath));
    if path.is_empty() {
        return E_INVALIDARG;
    }
    let mut g = cloud_state().lock().unwrap_or_else(|e| e.into_inner());
    if !g.roots.iter().any(|r| r.norm_path == path) {
        let fid = NEXT_ROOT_ID.fetch_add(1, Ordering::Relaxed);
        g.roots.push(SyncRootEntry {
            norm_path: path,
            file_id: fid,
            provider_status: 0,
        });
    }
    S_OK
}

pub unsafe extern "win64" fn CfUnregisterSyncRoot(SyncRootPath: LPCWSTR) -> HRESULT {
    if SyncRootPath.is_null() {
        return E_INVALIDARG;
    }
    let path = normalize_sync_path(&from_wide(SyncRootPath));
    if path.is_empty() {
        return E_INVALIDARG;
    }
    let mut g = cloud_state().lock().unwrap_or_else(|e| e.into_inner());
    let before = g.roots.len();
    g.roots.retain(|r| r.norm_path != path);
    if g.roots.len() < before {
        S_OK
    } else {
        HRESULT_NOT_UNDER_SYNC_ROOT
    }
}

pub unsafe extern "win64" fn CfConnectSyncRoot(
    SyncRootPath: LPCWSTR,
    _CallbackTable: LPCVOID,
    CallbackContext: LPCVOID,
    ConnectFlags: u32,
    ConnectionKey: *mut i64,
) -> HRESULT {
    if SyncRootPath.is_null() || ConnectionKey.is_null() {
        return E_INVALIDARG;
    }
    let path = normalize_sync_path(&from_wide(SyncRootPath));
    if path.is_empty() {
        return E_INVALIDARG;
    }
    let key = NEXT_CONN_KEY.fetch_add(1, Ordering::Relaxed);
    let mut g = cloud_state().lock().unwrap_or_else(|e| e.into_inner());
    g.connections.insert(
        key,
        SyncConnection {
            _sync_root_path: path,
            _callback_context: CallbackContext as usize,
            _connect_flags: ConnectFlags,
        },
    );
    std::ptr::write_unaligned(ConnectionKey, key);
    S_OK
}

pub unsafe extern "win64" fn CfDisconnectSyncRoot(ConnectionKey: i64) -> HRESULT {
    if ConnectionKey == 0 {
        return E_INVALIDARG;
    }
    let removed = cloud_state()
        .lock()
        .unwrap_or_else(|e| e.into_inner())
        .connections
        .remove(&ConnectionKey)
        .is_some();
    if removed { S_OK } else { E_INVALIDARG }
}

pub unsafe extern "win64" fn CfGetSyncRootInfoByPath(
    FilePath: LPCWSTR,
    InfoClass: u32,
    InfoBuffer: LPVOID,
    InfoBufferLength: DWORD,
    ReturnedLength: *mut DWORD,
) -> HRESULT {
    if !ReturnedLength.is_null() {
        std::ptr::write_unaligned(ReturnedLength, 0);
    }
    if FilePath.is_null() || InfoClass > CF_SYNC_ROOT_INFO_PROVIDER {
        return E_INVALIDARG;
    }
    if InfoBufferLength > 0 && InfoBuffer.is_null() {
        return E_INVALIDARG;
    }
    let norm = normalize_sync_path(&from_wide(FilePath));
    if norm.is_empty() {
        return E_INVALIDARG;
    }
    let found_id = {
        let g = cloud_state().lock().unwrap_or_else(|e| e.into_inner());
        g.roots
            .iter()
            .find(|r| is_under_root(&norm, &r.norm_path))
            .map(|r| r.file_id)
    };
    let Some(file_id) = found_id else {
        return HRESULT_NOT_UNDER_SYNC_ROOT;
    };
    let needed = std::mem::size_of::<CF_SYNC_ROOT_BASIC_INFO>() as DWORD;
    if !ReturnedLength.is_null() {
        std::ptr::write_unaligned(ReturnedLength, needed);
    }
    if InfoBuffer.is_null() || InfoBufferLength < needed {
        return HRESULT_MORE_DATA;
    }
    std::ptr::write_unaligned(
        InfoBuffer as *mut CF_SYNC_ROOT_BASIC_INFO,
        CF_SYNC_ROOT_BASIC_INFO { SyncRootFileId: file_id },
    );
    S_OK
}

pub unsafe extern "win64" fn CfGetSyncRootInfoByHandle(
    FileHandle: HANDLE,
    InfoClass: u32,
    InfoBuffer: LPVOID,
    InfoBufferLength: DWORD,
    ReturnedLength: *mut DWORD,
) -> HRESULT {
    if !ReturnedLength.is_null() {
        std::ptr::write_unaligned(ReturnedLength, 0);
    }
    if FileHandle.is_null() || FileHandle == INVALID_HANDLE_VALUE {
        return E_HANDLE;
    }
    if InfoClass > CF_SYNC_ROOT_INFO_PROVIDER || (InfoBufferLength > 0 && InfoBuffer.is_null()) {
        return E_INVALIDARG;
    }
    HRESULT_NOT_UNDER_SYNC_ROOT
}

pub unsafe extern "win64" fn CfCloseHandle(FileHandle: HANDLE) {
    if !FileHandle.is_null() && FileHandle != INVALID_HANDLE_VALUE {
        crate::handles::close(FileHandle);
    }
}

pub unsafe extern "win64" fn CfQuerySyncProviderStatus(
    ConnectionKey: i64,
    ProviderStatus: *mut u32,
) -> HRESULT {
    if ConnectionKey == 0 || ProviderStatus.is_null() {
        return E_INVALIDARG;
    }
    let g = cloud_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(conn) = g.connections.get(&ConnectionKey) else {
        return E_INVALIDARG;
    };
    let status = g
        .roots
        .iter()
        .find(|r| r.norm_path == conn._sync_root_path)
        .map(|r| r.provider_status)
        .unwrap_or(0);
    std::ptr::write_unaligned(ProviderStatus, status);
    S_OK
}

pub unsafe extern "win64" fn CfUpdateSyncProviderStatus(
    ConnectionKey: i64,
    ProviderStatus: u32,
) -> HRESULT {
    if ConnectionKey == 0 {
        return E_INVALIDARG;
    }
    let mut g = cloud_state().lock().unwrap_or_else(|e| e.into_inner());
    let Some(path) = g.connections.get(&ConnectionKey).map(|c| c._sync_root_path.clone()) else {
        return E_INVALIDARG;
    };
    if let Some(root) = g.roots.iter_mut().find(|r| r.norm_path == path) {
        root.provider_status = ProviderStatus;
    }
    S_OK
}

// ---------------------------------------------------------------------------
// Remaining cldapi.spec exports (honest E_NOTIMPL / FALSE)
// ---------------------------------------------------------------------------

macro_rules! cf_notimpl_exports {
    ($($name:ident),* $(,)?) => {
        $(
            pub unsafe extern "win64" fn $name() -> HRESULT {
                E_NOTIMPL
            }
        )*
    };
}

// @exports CfAbortOperation CfCloseAppPolicy CfConvertToPlaceholder CfCreatePlaceholders
// @exports CfDehydratePlaceholder CfDehydratePlaceholderEx CfEnumAppPolicy CfExecute
// @exports CfGetCorrelationVector CfGetLastSyncStatus CfGetPlaceholderRangeInfo
// @exports CfGetPlaceholderRangeInfoForHydration CfGetTransferKey CfHydratePlaceholder
// @exports CfHydratePlaceholderWithAttributionPrivate CfLockProperties CfOpenAppPolicy
// @exports CfOpenFileWithOplock CfOpenProgressEvent CfQueryProgress
// @exports CfReportProviderProgress CfReportProviderProgress2 CfReportSyncStatus
// @exports CfRetrieveProperties CfRevertPlaceholder CfSetAppPolicy CfSetCorrelationVector
// @exports CfSetInSyncState CfSetPinState CfStoreProperties
// @exports CfTestToggleSyncMsgThreadWaitEvent CfUnlockProperties CfUpdatePlaceholder
cf_notimpl_exports!(
    CfAbortOperation,
    CfCloseAppPolicy,
    CfConvertToPlaceholder,
    CfCreatePlaceholders,
    CfDehydratePlaceholder,
    CfDehydratePlaceholderEx,
    CfEnumAppPolicy,
    CfExecute,
    CfGetCorrelationVector,
    CfGetLastSyncStatus,
    CfGetPlaceholderRangeInfo,
    CfGetPlaceholderRangeInfoForHydration,
    CfGetTransferKey,
    CfHydratePlaceholder,
    CfHydratePlaceholderWithAttributionPrivate,
    CfLockProperties,
    CfOpenAppPolicy,
    CfOpenFileWithOplock,
    CfOpenProgressEvent,
    CfQueryProgress,
    CfReportProviderProgress,
    CfReportProviderProgress2,
    CfReportSyncStatus,
    CfRetrieveProperties,
    CfRevertPlaceholder,
    CfSetAppPolicy,
    CfSetCorrelationVector,
    CfSetInSyncState,
    CfSetPinState,
    CfStoreProperties,
    CfTestToggleSyncMsgThreadWaitEvent,
    CfUnlockProperties,
    CfUpdatePlaceholder,
);

pub unsafe extern "win64" fn CfGetWin32HandleFromProtectedHandle(
    ProtectedHandle: HANDLE,
) -> HANDLE {
    ProtectedHandle
}

pub unsafe extern "win64" fn CfReferenceProtectedHandle(ProtectedHandle: HANDLE) -> BOOLEAN {
    if !ProtectedHandle.is_null() && ProtectedHandle != INVALID_HANDLE_VALUE { 1 } else { 0 }
}

pub unsafe extern "win64" fn CfReleaseProtectedHandle(_ProtectedHandle: HANDLE) {}

pub unsafe extern "win64" fn CfReleaseTransferKey(_FileHandle: HANDLE, _TransferKey: *const i64) {}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;

    #[test]
    fn placeholder_state_from_attribute_tag_file_info_and_find_data() {
        unsafe {
            // Regular file -> NO_STATES
            assert_eq!(CfGetPlaceholderStateFromAttributeTag(0x20, 0), CF_PLACEHOLDER_STATE_NO_STATES);
            // Non-cloud reparse point -> NO_STATES
            assert_eq!(
                CfGetPlaceholderStateFromAttributeTag(FILE_ATTRIBUTE_REPARSE_POINT, 0xA000_000C),
                CF_PLACEHOLDER_STATE_NO_STATES
            );
            // Cloud sync root reparse tag
            let st_root = CfGetPlaceholderStateFromAttributeTag(
                FILE_ATTRIBUTE_REPARSE_POINT,
                IO_REPARSE_TAG_CLOUD,
            );
            assert_ne!(st_root & CF_PLACEHOLDER_STATE_PLACEHOLDER, 0);
            assert_ne!(st_root & CF_PLACEHOLDER_STATE_SYNC_ROOT, 0);

            // Cloud partial placeholder (RECALL_ON_DATA_ACCESS + IO_REPARSE_TAG_CLOUD_2)
            let st_partial = CfGetPlaceholderStateFromAttributeTag(
                FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_RECALL_ON_DATA_ACCESS,
                IO_REPARSE_TAG_CLOUD_2,
            );
            assert_ne!(st_partial & CF_PLACEHOLDER_STATE_PLACEHOLDER, 0);
            assert_ne!(st_partial & CF_PLACEHOLDER_STATE_PARTIAL, 0);

            // CfGetPlaceholderStateFromFileInfo (FileAttributeTagInformation, unaligned buffer!)
            let mut raw = [0u8; 16];
            std::ptr::write_unaligned(
                raw.as_mut_ptr().add(1) as *mut u32,
                FILE_ATTRIBUTE_REPARSE_POINT | FILE_ATTRIBUTE_OFFLINE,
            );
            std::ptr::write_unaligned(
                raw.as_mut_ptr().add(5) as *mut u32,
                IO_REPARSE_TAG_CLOUD_4,
            );
            let st_fi = CfGetPlaceholderStateFromFileInfo(
                raw.as_ptr().add(1) as LPCVOID,
                FILE_ATTRIBUTE_TAG_INFORMATION,
            );
            assert_ne!(st_fi & CF_PLACEHOLDER_STATE_PLACEHOLDER, 0);
            assert_ne!(st_fi & CF_PLACEHOLDER_STATE_IN_SYNC, 0);
            assert_ne!(st_fi & CF_PLACEHOLDER_STATE_PARTIAL, 0);

            assert_eq!(
                CfGetPlaceholderStateFromFileInfo(std::ptr::null(), FILE_ATTRIBUTE_TAG_INFORMATION),
                CF_PLACEHOLDER_STATE_INVALID
            );

            // CfGetPlaceholderStateFromFindData
            let mut find_buf = [0u8; 64];
            std::ptr::write_unaligned(find_buf.as_mut_ptr() as *mut u32, FILE_ATTRIBUTE_REPARSE_POINT);
            std::ptr::write_unaligned(find_buf.as_mut_ptr().add(36) as *mut u32, IO_REPARSE_TAG_CLOUD_4);
            let st_fd = CfGetPlaceholderStateFromFindData(find_buf.as_ptr() as LPCVOID);
            assert_ne!(st_fd & CF_PLACEHOLDER_STATE_IN_SYNC, 0);
        }
    }

    #[test]
    fn platform_info_and_sync_root_register_connect_query_disconnect() {
        unsafe {
            assert_eq!(CfGetPlatformInfo(std::ptr::null_mut()), E_POINTER);
            let mut pinfo = CF_PLATFORM_INFO::default();
            assert_eq!(CfGetPlatformInfo(&mut pinfo), S_OK);
            assert_eq!(pinfo.BuildNumber, 19041);

            let root = to_wide_z("C:\\Users\\Test\\CloudDrive");
            let child = to_wide_z("C:\\Users\\Test\\CloudDrive\\Docs\\a.txt");
            let other = to_wide_z("C:\\Windows\\System32\\kernel32.dll");

            // Before registration: not under sync root.
            let mut basic = CF_SYNC_ROOT_BASIC_INFO::default();
            let mut ret_len = 0u32;
            assert_eq!(
                CfGetSyncRootInfoByPath(
                    child.as_ptr(),
                    CF_SYNC_ROOT_INFO_BASIC,
                    &mut basic as *mut _ as LPVOID,
                    std::mem::size_of::<CF_SYNC_ROOT_BASIC_INFO>() as u32,
                    &mut ret_len,
                ),
                HRESULT_NOT_UNDER_SYNC_ROOT
            );

            // Register + query child + connect + provider status + disconnect + unregister.
            assert_eq!(
                CfRegisterSyncRoot(root.as_ptr(), std::ptr::null(), std::ptr::null(), 0),
                S_OK
            );
            assert_eq!(
                CfGetSyncRootInfoByPath(
                    child.as_ptr(),
                    CF_SYNC_ROOT_INFO_BASIC,
                    &mut basic as *mut _ as LPVOID,
                    std::mem::size_of::<CF_SYNC_ROOT_BASIC_INFO>() as u32,
                    &mut ret_len,
                ),
                S_OK
            );
            assert!(basic.SyncRootFileId != 0);
            assert_eq!(ret_len, 8);

            assert_eq!(
                CfGetSyncRootInfoByPath(
                    other.as_ptr(),
                    CF_SYNC_ROOT_INFO_BASIC,
                    &mut basic as *mut _ as LPVOID,
                    8,
                    &mut ret_len,
                ),
                HRESULT_NOT_UNDER_SYNC_ROOT
            );

            let mut conn_key = 0i64;
            assert_eq!(
                CfConnectSyncRoot(root.as_ptr(), std::ptr::null(), std::ptr::null(), 0, &mut conn_key),
                S_OK
            );
            assert!(conn_key != 0);

            assert_eq!(CfUpdateSyncProviderStatus(conn_key, 4), S_OK);
            let mut pstatus = 0u32;
            assert_eq!(CfQuerySyncProviderStatus(conn_key, &mut pstatus), S_OK);
            assert_eq!(pstatus, 4);

            assert_eq!(CfDisconnectSyncRoot(conn_key), S_OK);
            assert_eq!(CfDisconnectSyncRoot(conn_key), E_INVALIDARG);
            assert_eq!(CfUnregisterSyncRoot(root.as_ptr()), S_OK);
        }
    }

    #[test]
    fn exports_present_in_cldapi_table() {
        for sym in [
            "CfGetPlaceholderInfo",
            "CfGetPlatformInfo",
            "CfGetPlaceholderStateFromAttributeTag",
            "CfGetPlaceholderStateFromFileInfo",
            "CfGetPlaceholderStateFromFindData",
            "CfGetSyncRootInfoByPath",
            "CfGetSyncRootInfoByHandle",
            "CfRegisterSyncRoot",
            "CfUnregisterSyncRoot",
            "CfConnectSyncRoot",
            "CfDisconnectSyncRoot",
            "CfCloseHandle",
            "CfQuerySyncProviderStatus",
            "CfUpdateSyncProviderStatus",
            "CfGetWin32HandleFromProtectedHandle",
            "CfReferenceProtectedHandle",
            "CfReleaseProtectedHandle",
            "CfReleaseTransferKey",
            "CfHydratePlaceholder",
            "CfDehydratePlaceholder",
            "CfConvertToPlaceholder",
            "CfRevertPlaceholder",
        ] {
            assert!(
                crate::lookup("cldapi.dll", sym).is_some(),
                "missing export cldapi.dll!{sym}"
            );
        }
    }
}
