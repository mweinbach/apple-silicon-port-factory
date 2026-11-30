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

pub const CF_MAX_PROVIDER_NAME_LENGTH: usize = 255;
pub const CF_MAX_PROVIDER_VERSION_LENGTH: usize = 255;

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

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CF_SYNC_ROOT_PROVIDER_INFO {
    pub ProviderStatus: DWORD,
    pub ProviderName: [u16; CF_MAX_PROVIDER_NAME_LENGTH + 1],
    pub ProviderVersion: [u16; CF_MAX_PROVIDER_VERSION_LENGTH + 1],
}
const _: () = assert!(std::mem::size_of::<CF_SYNC_ROOT_PROVIDER_INFO>() == 1028);
const _: () = assert!(std::mem::offset_of!(CF_SYNC_ROOT_PROVIDER_INFO, ProviderStatus) == 0);
const _: () = assert!(std::mem::offset_of!(CF_SYNC_ROOT_PROVIDER_INFO, ProviderName) == 4);
const _: () = assert!(std::mem::offset_of!(CF_SYNC_ROOT_PROVIDER_INFO, ProviderVersion) == 516);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CF_SYNC_ROOT_STANDARD_INFO {
    pub SyncRootFileId: i64,
    pub HydrationPolicy: DWORD,
    pub PopulationPolicy: DWORD,
    pub InSyncPolicy: DWORD,
    pub HardLinkPolicy: DWORD,
    pub ProviderStatus: DWORD,
    pub ProviderName: [u16; CF_MAX_PROVIDER_NAME_LENGTH + 1],
    pub ProviderVersion: [u16; CF_MAX_PROVIDER_VERSION_LENGTH + 1],
    pub SyncRootIdentityLength: DWORD,
    pub SyncRootIdentity: [u8; 1],
}
const _: () = assert!(std::mem::size_of::<CF_SYNC_ROOT_STANDARD_INFO>() == 1064);
const _: () = assert!(std::mem::offset_of!(CF_SYNC_ROOT_STANDARD_INFO, SyncRootFileId) == 0);
const _: () = assert!(std::mem::offset_of!(CF_SYNC_ROOT_STANDARD_INFO, HydrationPolicy) == 8);
const _: () = assert!(std::mem::offset_of!(CF_SYNC_ROOT_STANDARD_INFO, PopulationPolicy) == 12);
const _: () = assert!(std::mem::offset_of!(CF_SYNC_ROOT_STANDARD_INFO, InSyncPolicy) == 16);
const _: () = assert!(std::mem::offset_of!(CF_SYNC_ROOT_STANDARD_INFO, HardLinkPolicy) == 20);
const _: () = assert!(std::mem::offset_of!(CF_SYNC_ROOT_STANDARD_INFO, ProviderStatus) == 24);
const _: () = assert!(std::mem::offset_of!(CF_SYNC_ROOT_STANDARD_INFO, ProviderName) == 28);
const _: () = assert!(std::mem::offset_of!(CF_SYNC_ROOT_STANDARD_INFO, ProviderVersion) == 540);
const _: () =
    assert!(std::mem::offset_of!(CF_SYNC_ROOT_STANDARD_INFO, SyncRootIdentityLength) == 1052);
const _: () = assert!(std::mem::offset_of!(CF_SYNC_ROOT_STANDARD_INFO, SyncRootIdentity) == 1056);

#[repr(C)]
#[derive(Clone, Copy)]
pub struct CF_SYNC_REGISTRATION {
    pub StructSize: DWORD,
    pub ProviderName: LPCWSTR,
    pub ProviderVersion: LPCWSTR,
    pub SyncRootIdentity: LPCVOID,
    pub SyncRootIdentityLength: DWORD,
    pub FileIdentity: LPCVOID,
    pub FileIdentityLength: DWORD,
    pub ProviderId: [u8; 16],
}
const _: () = assert!(std::mem::size_of::<CF_SYNC_REGISTRATION>() == 72);

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct CF_SYNC_POLICIES {
    pub StructSize: DWORD,
    pub Hydration: DWORD,
    pub Population: DWORD,
    pub InSync: DWORD,
    pub HardLink: DWORD,
    pub PlaceholderManagement: DWORD,
}
const _: () = assert!(std::mem::size_of::<CF_SYNC_POLICIES>() == 24);

// ---------------------------------------------------------------------------
// Sync-root registration & connection state
// ---------------------------------------------------------------------------

#[derive(Clone)]
struct SyncRootEntry {
    norm_path: String,
    file_id: i64,
    provider_status: u32,
    provider_name: String,
    provider_version: String,
    sync_root_identity: Vec<u8>,
    hydration_policy: u32,
    population_policy: u32,
    in_sync_policy: u32,
    hard_link_policy: u32,
}

fn fill_fixed_wide(dst: &mut [u16; 256], s: &str) {
    dst.fill(0);
    for (slot, unit) in dst.iter_mut().take(255).zip(s.encode_utf16()) {
        *slot = unit;
    }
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
    Registration: LPCVOID,
    Policies: LPCVOID,
    _RegisterFlags: u32,
) -> HRESULT {
    if SyncRootPath.is_null() {
        return E_INVALIDARG;
    }
    let path = normalize_sync_path(&from_wide(SyncRootPath));
    if path.is_empty() {
        return E_INVALIDARG;
    }

    let mut provider_name = String::new();
    let mut provider_version = String::new();
    let mut sync_root_identity = Vec::new();
    if !Registration.is_null() {
        let base = Registration as *const u8;
        let struct_size = std::ptr::read_unaligned(base as *const DWORD) as usize;
        if struct_size >= 24 {
            let pname = std::ptr::read_unaligned(base.add(8) as *const LPCWSTR);
            if !pname.is_null() {
                provider_name = from_wide(pname);
            }
            let pver = std::ptr::read_unaligned(base.add(16) as *const LPCWSTR);
            if !pver.is_null() {
                provider_version = from_wide(pver);
            }
        }
        if struct_size >= 36 {
            let id_ptr = std::ptr::read_unaligned(base.add(24) as *const LPCVOID);
            let id_len = std::ptr::read_unaligned(base.add(32) as *const DWORD) as usize;
            if !id_ptr.is_null() && id_len > 0 && id_len <= 64 * 1024 {
                sync_root_identity.resize(id_len, 0);
                std::ptr::copy_nonoverlapping(
                    id_ptr as *const u8,
                    sync_root_identity.as_mut_ptr(),
                    id_len,
                );
            }
        }
    }

    let mut hydration_policy = 0u32;
    let mut population_policy = 0u32;
    let mut in_sync_policy = 0u32;
    let mut hard_link_policy = 0u32;
    if !Policies.is_null() {
        let base = Policies as *const u8;
        let struct_size = std::ptr::read_unaligned(base as *const DWORD) as usize;
        if struct_size >= 20 {
            hydration_policy = std::ptr::read_unaligned(base.add(4) as *const DWORD);
            population_policy = std::ptr::read_unaligned(base.add(8) as *const DWORD);
            in_sync_policy = std::ptr::read_unaligned(base.add(12) as *const DWORD);
            hard_link_policy = std::ptr::read_unaligned(base.add(16) as *const DWORD);
        }
    }

    let mut g = cloud_state().lock().unwrap_or_else(|e| e.into_inner());
    if let Some(existing) = g.roots.iter_mut().find(|r| r.norm_path == path) {
        existing.provider_name = provider_name;
        existing.provider_version = provider_version;
        existing.sync_root_identity = sync_root_identity;
        existing.hydration_policy = hydration_policy;
        existing.population_policy = population_policy;
        existing.in_sync_policy = in_sync_policy;
        existing.hard_link_policy = hard_link_policy;
    } else {
        let fid = NEXT_ROOT_ID.fetch_add(1, Ordering::Relaxed);
        g.roots.push(SyncRootEntry {
            norm_path: path,
            file_id: fid,
            provider_status: 0,
            provider_name,
            provider_version,
            sync_root_identity,
            hydration_policy,
            population_policy,
            in_sync_policy,
            hard_link_policy,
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
    let found = {
        let g = cloud_state().lock().unwrap_or_else(|e| e.into_inner());
        g.roots
            .iter()
            .find(|r| is_under_root(&norm, &r.norm_path))
            .cloned()
    };
    let Some(entry) = found else {
        return HRESULT_NOT_UNDER_SYNC_ROOT;
    };

    match InfoClass {
        CF_SYNC_ROOT_INFO_BASIC => {
            let needed = std::mem::size_of::<CF_SYNC_ROOT_BASIC_INFO>() as DWORD;
            if !ReturnedLength.is_null() {
                std::ptr::write_unaligned(ReturnedLength, needed);
            }
            if InfoBuffer.is_null() || InfoBufferLength < needed {
                return HRESULT_MORE_DATA;
            }
            std::ptr::write_unaligned(
                InfoBuffer as *mut CF_SYNC_ROOT_BASIC_INFO,
                CF_SYNC_ROOT_BASIC_INFO {
                    SyncRootFileId: entry.file_id,
                },
            );
            S_OK
        }
        CF_SYNC_ROOT_INFO_PROVIDER => {
            let needed = std::mem::size_of::<CF_SYNC_ROOT_PROVIDER_INFO>() as DWORD;
            if !ReturnedLength.is_null() {
                std::ptr::write_unaligned(ReturnedLength, needed);
            }
            if InfoBuffer.is_null() || InfoBufferLength < needed {
                return HRESULT_MORE_DATA;
            }
            let mut info = CF_SYNC_ROOT_PROVIDER_INFO {
                ProviderStatus: entry.provider_status,
                ProviderName: [0u16; CF_MAX_PROVIDER_NAME_LENGTH + 1],
                ProviderVersion: [0u16; CF_MAX_PROVIDER_VERSION_LENGTH + 1],
            };
            fill_fixed_wide(&mut info.ProviderName, &entry.provider_name);
            fill_fixed_wide(&mut info.ProviderVersion, &entry.provider_version);
            std::ptr::write_unaligned(InfoBuffer as *mut CF_SYNC_ROOT_PROVIDER_INFO, info);
            S_OK
        }
        CF_SYNC_ROOT_INFO_STANDARD => {
            let id_offset = std::mem::offset_of!(CF_SYNC_ROOT_STANDARD_INFO, SyncRootIdentity);
            let min_size = std::mem::size_of::<CF_SYNC_ROOT_STANDARD_INFO>();
            let needed = (id_offset + entry.sync_root_identity.len()).max(min_size);
            if !ReturnedLength.is_null() {
                std::ptr::write_unaligned(ReturnedLength, needed as DWORD);
            }
            if InfoBuffer.is_null() || (InfoBufferLength as usize) < needed {
                return HRESULT_MORE_DATA;
            }
            let mut out = vec![0u8; needed];
            let mut info = CF_SYNC_ROOT_STANDARD_INFO {
                SyncRootFileId: entry.file_id,
                HydrationPolicy: entry.hydration_policy,
                PopulationPolicy: entry.population_policy,
                InSyncPolicy: entry.in_sync_policy,
                HardLinkPolicy: entry.hard_link_policy,
                ProviderStatus: entry.provider_status,
                ProviderName: [0u16; CF_MAX_PROVIDER_NAME_LENGTH + 1],
                ProviderVersion: [0u16; CF_MAX_PROVIDER_VERSION_LENGTH + 1],
                SyncRootIdentityLength: entry.sync_root_identity.len() as DWORD,
                SyncRootIdentity: [0u8; 1],
            };
            fill_fixed_wide(&mut info.ProviderName, &entry.provider_name);
            fill_fixed_wide(&mut info.ProviderVersion, &entry.provider_version);
            std::ptr::write_unaligned(out.as_mut_ptr() as *mut CF_SYNC_ROOT_STANDARD_INFO, info);
            if !entry.sync_root_identity.is_empty() {
                out[id_offset..id_offset + entry.sync_root_identity.len()]
                    .copy_from_slice(&entry.sync_root_identity);
            }
            std::ptr::copy_nonoverlapping(out.as_ptr(), InfoBuffer as *mut u8, needed);
            S_OK
        }
        _ => E_INVALIDARG,
    }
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

            // Register with ProviderName/Version/Identity + Policies and verify all 3 InfoClasses.
            let pname = to_wide_z("TestCloudProvider");
            let pver = to_wide_z("2.4.1");
            let identity = b"sync-root-identity-bytes";
            let reg = CF_SYNC_REGISTRATION {
                StructSize: std::mem::size_of::<CF_SYNC_REGISTRATION>() as DWORD,
                ProviderName: pname.as_ptr(),
                ProviderVersion: pver.as_ptr(),
                SyncRootIdentity: identity.as_ptr() as LPCVOID,
                SyncRootIdentityLength: identity.len() as DWORD,
                FileIdentity: std::ptr::null(),
                FileIdentityLength: 0,
                ProviderId: [0u8; 16],
            };
            let policies = CF_SYNC_POLICIES {
                StructSize: std::mem::size_of::<CF_SYNC_POLICIES>() as DWORD,
                Hydration: 0x0002,
                Population: 0x0001,
                InSync: 0x0003,
                HardLink: 0x0001,
                PlaceholderManagement: 0,
            };
            assert_eq!(
                CfRegisterSyncRoot(
                    root.as_ptr(),
                    &reg as *const _ as LPCVOID,
                    &policies as *const _ as LPCVOID,
                    0,
                ),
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

            // CF_SYNC_ROOT_INFO_PROVIDER: undersized buffer -> HRESULT_MORE_DATA with 1028,
            // exact buffer -> ProviderStatus + ProviderName + ProviderVersion populated cleanly.
            let mut small = [0u8; 16];
            assert_eq!(
                CfGetSyncRootInfoByPath(
                    child.as_ptr(),
                    CF_SYNC_ROOT_INFO_PROVIDER,
                    small.as_mut_ptr() as LPVOID,
                    small.len() as u32,
                    &mut ret_len,
                ),
                HRESULT_MORE_DATA
            );
            assert_eq!(ret_len, std::mem::size_of::<CF_SYNC_ROOT_PROVIDER_INFO>() as u32);
            let mut prov_info = CF_SYNC_ROOT_PROVIDER_INFO {
                ProviderStatus: 0xFFFF_FFFF,
                ProviderName: [0xBEEF; 256],
                ProviderVersion: [0xCAFE; 256],
            };
            assert_eq!(
                CfGetSyncRootInfoByPath(
                    child.as_ptr(),
                    CF_SYNC_ROOT_INFO_PROVIDER,
                    &mut prov_info as *mut _ as LPVOID,
                    std::mem::size_of::<CF_SYNC_ROOT_PROVIDER_INFO>() as u32,
                    &mut ret_len,
                ),
                S_OK
            );
            assert_eq!(ret_len, 1028);
            assert_eq!(prov_info.ProviderStatus, 4);
            assert_eq!(from_wide(prov_info.ProviderName.as_ptr()), "TestCloudProvider");
            assert_eq!(from_wide(prov_info.ProviderVersion.as_ptr()), "2.4.1");

            // CF_SYNC_ROOT_INFO_STANDARD: undersized buffer -> HRESULT_MORE_DATA,
            // full buffer -> SyncRootFileId, policies, provider info, and trailing SyncRootIdentity.
            assert_eq!(
                CfGetSyncRootInfoByPath(
                    child.as_ptr(),
                    CF_SYNC_ROOT_INFO_STANDARD,
                    small.as_mut_ptr() as LPVOID,
                    small.len() as u32,
                    &mut ret_len,
                ),
                HRESULT_MORE_DATA
            );
            let expected_std =
                std::mem::offset_of!(CF_SYNC_ROOT_STANDARD_INFO, SyncRootIdentity) + identity.len();
            assert_eq!(ret_len as usize, expected_std);
            let mut std_buf = vec![0xAAu8; expected_std];
            assert_eq!(
                CfGetSyncRootInfoByPath(
                    child.as_ptr(),
                    CF_SYNC_ROOT_INFO_STANDARD,
                    std_buf.as_mut_ptr() as LPVOID,
                    std_buf.len() as u32,
                    &mut ret_len,
                ),
                S_OK
            );
            let std_info =
                std::ptr::read_unaligned(std_buf.as_ptr() as *const CF_SYNC_ROOT_STANDARD_INFO);
            assert_eq!(std_info.SyncRootFileId, basic.SyncRootFileId);
            assert_eq!(std_info.HydrationPolicy, 0x0002);
            assert_eq!(std_info.PopulationPolicy, 0x0001);
            assert_eq!(std_info.InSyncPolicy, 0x0003);
            assert_eq!(std_info.HardLinkPolicy, 0x0001);
            assert_eq!(std_info.ProviderStatus, 4);
            assert_eq!(from_wide(std_info.ProviderName.as_ptr()), "TestCloudProvider");
            assert_eq!(from_wide(std_info.ProviderVersion.as_ptr()), "2.4.1");
            assert_eq!(std_info.SyncRootIdentityLength as usize, identity.len());
            let id_off = std::mem::offset_of!(CF_SYNC_ROOT_STANDARD_INFO, SyncRootIdentity);
            assert_eq!(&std_buf[id_off..id_off + identity.len()], identity);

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
