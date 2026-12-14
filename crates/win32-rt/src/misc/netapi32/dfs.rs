//! Process-local standalone DFS link metadata catalog (`NetDfsAdd`,
//! `NetDfsEnum`, `NetDfsGetInfo`, `NetDfsSetInfo`, `NetDfsRemove`,
//! `NetDfsMove`, `NetDfsRename`) in `netapi32.dll`.
//!
//! References:
//! - MinGW-w64 public-domain `lmdfs.h` (`DFS_INFO_{1..7,100..106,300}`,
//!   `DFS_STORAGE_INFO`, `DFS_STORAGE_INFO_1`, `DFS_TARGET_PRIORITY`,
//!   `DFS_ADD_VOLUME`, `DFS_RESTORE_VOLUME`, `DFS_MOVE_FLAG_REPLACE_IF_EXISTS`,
//!   `NetDfs*`) and `lmerr.h` (`NERR_DfsChildOrParentInDfs`)
//! - `[MS-DFSNM]` Distributed File System (DFS): Namespace Management Protocol
//!   (`NetrDfsAdd`, `NetrDfsRemove`, `NetrDfsSetInfo`, `NetrDfsGetInfo`,
//!   `NetrDfsEnum`, `NetrDfsMove`)
//! - Wine 12.0-rc2 `dlls/netapi32/netapi32.spec`
//!
//! Scope and limits:
//! - Maintains an in-process standalone DFS namespace/link table for local
//!   host paths (`\\<local-host>\<root>\<link...>`).
//! - No SMB/DFS referral traffic, Active Directory domain-based DFS roots,
//!   host filesystem junctions, or remote server probes are performed.
//! - Target server/share pairs are validated syntactically and stored as
//!   metadata only; remote host paths in `DfsEntryPath`/`DfsName` fail with
//!   `NERR_INVALID_COMPUTER`.

use super::*;
use crate::misc::mswsock::storage::{read, string, writable};
use std::mem::{offset_of, size_of};
use std::ptr::null_mut;
use std::sync::atomic::{AtomicU64, Ordering};

// Constants verified against MinGW-w64 lmdfs.h and lmerr.h
pub(super) const DFS_VOLUME_STATE_OK: DWORD = 1;
pub(super) const DFS_VOLUME_STATE_OFFLINE: DWORD = 3;
pub(super) const DFS_VOLUME_STATE_ONLINE: DWORD = 4;
pub(super) const DFS_VOLUME_FLAVOR_STANDALONE: DWORD = 0x0100;

const DFS_STORAGE_STATE_OFFLINE: DWORD = 1;
pub(super) const DFS_STORAGE_STATE_ONLINE: DWORD = 2;

const DFS_ADD_VOLUME: DWORD = 1;
const DFS_RESTORE_VOLUME: DWORD = 2;
const DFS_MOVE_FLAG_REPLACE_IF_EXISTS: DWORD = 0x0000_0001;

const DFS_PROPERTY_FLAGS_VALID: DWORD = 0x0000_003F;
pub(super) const DFS_DEFAULT_TIMEOUT: DWORD = 300;

pub(super) const NERR_DFS_CHILD_OR_PARENT_IN_DFS: DWORD = NERR_BASE + 583; // 2683

pub(super) const MAX_DFS_PATH_LEN: usize = 260;
const MAX_DFS_COMMENT_LEN: usize = 256;
pub(super) const MAX_DFS_LINKS: usize = 256;
const MAX_DFS_TARGETS_PER_LINK: usize = 64;

// ---------------------------------------------------------------------------
// Exact Win64 (LLP64) structures (lmdfs.h)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy, PartialEq, Eq)]
pub struct DfsTargetPriority {
    pub target_priority_class: i32,
    pub target_priority_rank: u16,
    pub reserved: u16,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DfsInfo1 {
    pub entry_path: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DfsInfo2 {
    pub entry_path: LPWSTR,
    pub comment: LPWSTR,
    pub state: DWORD,
    pub number_of_storages: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DfsStorageInfo {
    pub state: DWORD,
    pub server_name: LPWSTR,
    pub share_name: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DfsStorageInfo1 {
    pub state: DWORD,
    pub server_name: LPWSTR,
    pub share_name: LPWSTR,
    pub target_priority: DfsTargetPriority,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DfsInfo3 {
    pub entry_path: LPWSTR,
    pub comment: LPWSTR,
    pub state: DWORD,
    pub number_of_storages: DWORD,
    pub storage: *mut DfsStorageInfo,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DfsInfo4 {
    pub entry_path: LPWSTR,
    pub comment: LPWSTR,
    pub state: DWORD,
    pub timeout: DWORD,
    pub guid: GUID,
    pub number_of_storages: DWORD,
    pub storage: *mut DfsStorageInfo,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DfsInfo5 {
    pub entry_path: LPWSTR,
    pub comment: LPWSTR,
    pub state: DWORD,
    pub timeout: DWORD,
    pub guid: GUID,
    pub property_flags: DWORD,
    pub metadata_size: DWORD,
    pub number_of_storages: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DfsInfo6 {
    pub entry_path: LPWSTR,
    pub comment: LPWSTR,
    pub state: DWORD,
    pub timeout: DWORD,
    pub guid: GUID,
    pub property_flags: DWORD,
    pub metadata_size: DWORD,
    pub number_of_storages: DWORD,
    pub storage: *mut DfsStorageInfo1,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DfsInfo7 {
    pub generation_guid: GUID,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DfsInfo100 {
    pub comment: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DfsInfo101 {
    pub state: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DfsInfo102 {
    pub timeout: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DfsInfo103 {
    pub property_flag_mask: DWORD,
    pub property_flags: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DfsInfo104 {
    pub target_priority: DfsTargetPriority,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DfsInfo105 {
    pub comment: LPWSTR,
    pub state: DWORD,
    pub timeout: DWORD,
    pub property_flag_mask: DWORD,
    pub property_flags: DWORD,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DfsInfo106 {
    pub state: DWORD,
    pub target_priority: DfsTargetPriority,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DfsInfo300 {
    pub flags: DWORD,
    pub dfs_name: LPWSTR,
}

const _: () = {
    assert!(size_of::<DfsTargetPriority>() == 8);
    assert!(offset_of!(DfsTargetPriority, target_priority_rank) == 4);
    assert!(offset_of!(DfsTargetPriority, reserved) == 6);

    assert!(size_of::<DfsInfo1>() == 8);
    assert!(size_of::<DfsInfo2>() == 24);
    assert!(offset_of!(DfsInfo2, comment) == 8);
    assert!(offset_of!(DfsInfo2, state) == 16);
    assert!(offset_of!(DfsInfo2, number_of_storages) == 20);

    assert!(size_of::<DfsStorageInfo>() == 24);
    assert!(offset_of!(DfsStorageInfo, server_name) == 8);
    assert!(offset_of!(DfsStorageInfo, share_name) == 16);

    assert!(size_of::<DfsStorageInfo1>() == 32);
    assert!(offset_of!(DfsStorageInfo1, target_priority) == 24);

    assert!(size_of::<DfsInfo3>() == 32);
    assert!(offset_of!(DfsInfo3, storage) == 24);

    assert!(size_of::<DfsInfo4>() == 56);
    assert!(offset_of!(DfsInfo4, timeout) == 20);
    assert!(offset_of!(DfsInfo4, guid) == 24);
    assert!(offset_of!(DfsInfo4, number_of_storages) == 40);
    assert!(offset_of!(DfsInfo4, storage) == 48);

    assert!(size_of::<DfsInfo5>() == 56);
    assert!(offset_of!(DfsInfo5, property_flags) == 40);
    assert!(offset_of!(DfsInfo5, metadata_size) == 44);
    assert!(offset_of!(DfsInfo5, number_of_storages) == 48);

    assert!(size_of::<DfsInfo6>() == 64);
    assert!(offset_of!(DfsInfo6, storage) == 56);

    assert!(size_of::<DfsInfo7>() == 16);

    assert!(size_of::<DfsInfo100>() == 8);
    assert!(size_of::<DfsInfo101>() == 4);
    assert!(size_of::<DfsInfo102>() == 4);
    assert!(size_of::<DfsInfo103>() == 8);
    assert!(offset_of!(DfsInfo103, property_flags) == 4);
    assert!(size_of::<DfsInfo104>() == 8);
    assert!(size_of::<DfsInfo105>() == 24);
    assert!(offset_of!(DfsInfo105, state) == 8);
    assert!(offset_of!(DfsInfo105, timeout) == 12);
    assert!(offset_of!(DfsInfo105, property_flag_mask) == 16);
    assert!(offset_of!(DfsInfo105, property_flags) == 20);
    assert!(size_of::<DfsInfo106>() == 12);
    assert!(offset_of!(DfsInfo106, target_priority) == 4);

    assert!(size_of::<DfsInfo300>() == 16);
    assert!(offset_of!(DfsInfo300, dfs_name) == 8);
};

// ---------------------------------------------------------------------------
// Process-local state
// ---------------------------------------------------------------------------

#[derive(Clone)]
pub(super) struct DfsTarget {
    pub(super) server_name: String,
    pub(super) share_name: String,
    pub(super) state: DWORD,
    pub(super) priority: DfsTargetPriority,
}

#[derive(Clone)]
pub(super) struct DfsLink {
    pub(super) root: String,
    pub(super) link_rel: String,
    pub(super) entry_path: String,
    pub(super) comment: String,
    pub(super) state: DWORD,
    pub(super) timeout: DWORD,
    pub(super) guid: GUID,
    pub(super) property_flags: DWORD,
    pub(super) targets: Vec<DfsTarget>,
}

#[derive(Clone)]
pub(super) struct DfsSubordinate {
    pub(super) uid: GUID,
    pub(super) root: String,
    pub(super) link_rel: String,
    pub(super) prefix: String,
}

#[derive(Clone)]
pub(super) struct DfsLocalPartition {
    pub(super) uid: GUID,
    pub(super) root: String,
    pub(super) link_rel: String,
    pub(super) share_name: String,
    pub(super) state: DWORD,
    pub(super) subordinates: Vec<DfsSubordinate>,
}

pub(super) struct DfsCatalog {
    pub(super) links: Vec<DfsLink>,
    pub(super) partitions: Vec<DfsLocalPartition>,
    pub(super) generation_guid: GUID,
}

static DFS_GUID_SEQ: AtomicU64 = AtomicU64::new(1);

pub(super) fn next_dfs_guid() -> GUID {
    let seq = DFS_GUID_SEQ.fetch_add(1, Ordering::Relaxed);
    let lo = seq.to_le_bytes();
    GUID {
        data1: 0xDF50_0000u32.wrapping_add(seq as u32),
        data2: ((seq >> 16) as u16) ^ 0x4DF5,
        data3: 0x4000 | (((seq >> 32) as u16) & 0x0FFF),
        data4: [
            0x80 | (lo[0] & 0x3F),
            lo[1],
            lo[2],
            lo[3],
            lo[4],
            lo[5],
            lo[6],
            lo[7],
        ],
    }
}

static DFS_CATALOG: Mutex<Option<DfsCatalog>> = Mutex::new(None);

pub(super) fn with_catalog<R>(f: impl FnOnce(&mut DfsCatalog) -> R) -> R {
    let mut guard = DFS_CATALOG.lock().unwrap_or_else(|e| e.into_inner());
    let cat = guard.get_or_insert_with(|| DfsCatalog {
        links: Vec::new(),
        partitions: Vec::new(),
        generation_guid: next_dfs_guid(),
    });
    f(cat)
}

pub(super) fn guid_eq(a: &GUID, b: &GUID) -> bool {
    a.data1 == b.data1 && a.data2 == b.data2 && a.data3 == b.data3 && a.data4 == b.data4
}

// ---------------------------------------------------------------------------
// Path & target validation helpers
// ---------------------------------------------------------------------------

struct ParsedDfsPath {
    root: String,
    link_rel: String,
    entry_path: String,
}

unsafe fn parse_local_dfs_path(raw: LPCWSTR, require_link: bool) -> Result<ParsedDfsPath, DWORD> {
    if raw.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let text = string(raw.cast(), true).map_err(|_| ERROR_INVALID_PARAMETER)?;
    if text.is_empty() || text.encode_utf16().count() > MAX_DFS_PATH_LEN || text.contains('/') {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let Some(rest) = text.strip_prefix(r"\\") else {
        return Err(ERROR_INVALID_PARAMETER);
    };
    let trimmed = rest.trim_end_matches('\\');
    let parts: Vec<&str> = trimmed.split('\\').collect();
    if parts.len() < 2
        || parts
            .iter()
            .any(|s| s.is_empty() || *s == "." || *s == "..")
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let host = parts[0];
    let local = host_computer_name();
    match local_server_name(host, &local) {
        Ok(true) => {}
        Ok(false) => return Err(NERR_INVALID_COMPUTER),
        Err(code) => return Err(code),
    }
    let root = parts[1].to_string();
    if require_link && parts.len() < 3 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !require_link && parts.len() != 2 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let link_rel = if parts.len() >= 3 {
        parts[2..].join(r"\")
    } else {
        String::new()
    };
    let entry_path = if link_rel.is_empty() {
        format!(r"\\{host}\{root}")
    } else {
        format!(r"\\{host}\{root}\{link_rel}")
    };
    Ok(ParsedDfsPath {
        root,
        link_rel,
        entry_path,
    })
}

pub(super) fn same_dfs_link(a: &DfsLink, root: &str, link_rel: &str) -> bool {
    accounts::compare(&a.root, root).is_eq() && accounts::compare(&a.link_rel, link_rel).is_eq()
}

pub(super) fn is_prefix_link(a: &str, b: &str) -> bool {
    let al = a.to_ascii_lowercase();
    let bl = b.to_ascii_lowercase();
    if al == bl {
        return false;
    }
    (bl.starts_with(&al) && bl.as_bytes().get(al.len()) == Some(&b'\\'))
        || (al.starts_with(&bl) && al.as_bytes().get(bl.len()) == Some(&b'\\'))
}

unsafe fn read_target_server_share(
    server_name: LPCWSTR,
    share_name: LPCWSTR,
) -> Result<(String, String), DWORD> {
    if server_name.is_null() || share_name.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let srv_raw = string(server_name.cast(), true).map_err(|_| ERROR_INVALID_PARAMETER)?;
    let shr_raw = string(share_name.cast(), true).map_err(|_| ERROR_INVALID_PARAMETER)?;
    let srv = srv_raw.strip_prefix(r"\\").unwrap_or(&srv_raw);
    let shr = shr_raw.trim_end_matches('\\');
    if srv.is_empty()
        || shr.is_empty()
        || srv.encode_utf16().count() > MAX_DFS_PATH_LEN
        || shr.encode_utf16().count() > MAX_DFS_PATH_LEN
        || srv.contains('\\')
        || srv.contains('/')
        || shr.starts_with('\\')
        || shr.contains('/')
    {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok((srv.to_string(), shr.to_string()))
}

fn valid_target_priority(p: DfsTargetPriority) -> bool {
    (0..=4).contains(&p.target_priority_class) && p.reserved == 0
}

fn valid_storage_state(state: DWORD) -> bool {
    matches!(state, DFS_STORAGE_STATE_OFFLINE | DFS_STORAGE_STATE_ONLINE)
}

pub(super) fn valid_volume_state(state: DWORD) -> bool {
    matches!(
        state,
        DFS_VOLUME_STATE_OK | DFS_VOLUME_STATE_OFFLINE | DFS_VOLUME_STATE_ONLINE
    )
}

fn link_metadata_size(link: &DfsLink) -> DWORD {
    let mut bytes = wstr_bytes(&link.entry_path) + wstr_bytes(&link.comment);
    for t in &link.targets {
        bytes += wstr_bytes(&t.server_name) + wstr_bytes(&t.share_name);
    }
    bytes as DWORD
}

fn link_packed_bytes(link: &DfsLink, level: DWORD) -> Option<usize> {
    let header = match level {
        1 => size_of::<DfsInfo1>(),
        2 => size_of::<DfsInfo2>(),
        3 => size_of::<DfsInfo3>(),
        4 => size_of::<DfsInfo4>(),
        5 => size_of::<DfsInfo5>(),
        6 => size_of::<DfsInfo6>(),
        100 => size_of::<DfsInfo100>(),
        _ => return None,
    };
    let mut total = header;
    match level {
        1 => {
            total = total.checked_add(wstr_bytes(&link.entry_path))?;
        }
        2 | 5 => {
            total = total
                .checked_add(wstr_bytes(&link.entry_path))?
                .checked_add(wstr_bytes(&link.comment))?;
        }
        3 | 4 => {
            let storages = link
                .targets
                .len()
                .checked_mul(size_of::<DfsStorageInfo>())?;
            total = total
                .checked_add(storages)?
                .checked_add(wstr_bytes(&link.entry_path))?
                .checked_add(wstr_bytes(&link.comment))?;
            for t in &link.targets {
                total = total
                    .checked_add(wstr_bytes(&t.server_name))?
                    .checked_add(wstr_bytes(&t.share_name))?;
            }
        }
        6 => {
            let storages = link
                .targets
                .len()
                .checked_mul(size_of::<DfsStorageInfo1>())?;
            total = total
                .checked_add(storages)?
                .checked_add(wstr_bytes(&link.entry_path))?
                .checked_add(wstr_bytes(&link.comment))?;
            for t in &link.targets {
                total = total
                    .checked_add(wstr_bytes(&t.server_name))?
                    .checked_add(wstr_bytes(&t.share_name))?;
            }
        }
        100 => {
            total = total.checked_add(wstr_bytes(&link.comment))?;
        }
        _ => return None,
    }
    Some(total)
}

unsafe fn pack_dfs_links(links: &[DfsLink], level: DWORD, out: *mut *mut u8) -> DWORD {
    let width = match level {
        1 => size_of::<DfsInfo1>(),
        2 => size_of::<DfsInfo2>(),
        3 => size_of::<DfsInfo3>(),
        4 => size_of::<DfsInfo4>(),
        5 => size_of::<DfsInfo5>(),
        6 => size_of::<DfsInfo6>(),
        100 => size_of::<DfsInfo100>(),
        _ => return ERROR_INVALID_LEVEL,
    };

    let mut total_bytes = 0usize;
    for link in links {
        let Some(entry) = link_packed_bytes(link, level) else {
            return ERROR_NOT_ENOUGH_MEMORY;
        };
        let Some(next) = total_bytes.checked_add(entry) else {
            return ERROR_NOT_ENOUGH_MEMORY;
        };
        total_bytes = next;
    }

    let mut p = match NetBufPacker::alloc(total_bytes, links.len() * width) {
        Ok(p) => p,
        Err(code) => return code,
    };

    // Reserve all 8-byte-aligned storage arrays first (immediately after the
    // 8-byte-aligned top-level struct array), then pack UTF-16 strings.
    let mut storage_ptrs: Vec<*mut u8> = Vec::new();
    if matches!(level, 3 | 4 | 6) {
        if storage_ptrs.try_reserve_exact(links.len()).is_err() {
            return ERROR_NOT_ENOUGH_MEMORY;
        }
        let elem_size = if level == 6 {
            size_of::<DfsStorageInfo1>()
        } else {
            size_of::<DfsStorageInfo>()
        };
        for link in links {
            let bytes = link.targets.len() * elem_size;
            let ptr = if bytes == 0 {
                null_mut()
            } else {
                match p.reserve(bytes) {
                    Some(ptr) => ptr,
                    None => return NERR_INTERNAL_ERROR,
                }
            };
            storage_ptrs.push(ptr);
        }
    }

    for (i, link) in links.iter().enumerate() {
        let slot = p.base().add(i * width);
        match level {
            1 => {
                let entry_path = p.push_wstr(&link.entry_path);
                slot.cast::<DfsInfo1>()
                    .write_unaligned(DfsInfo1 { entry_path });
            }
            2 => {
                let entry_path = p.push_wstr(&link.entry_path);
                let comment = p.push_wstr(&link.comment);
                slot.cast::<DfsInfo2>().write_unaligned(DfsInfo2 {
                    entry_path,
                    comment,
                    state: link.state,
                    number_of_storages: link.targets.len() as DWORD,
                });
            }
            3 | 4 => {
                let entry_path = p.push_wstr(&link.entry_path);
                let comment = p.push_wstr(&link.comment);
                let sptr = storage_ptrs[i].cast::<DfsStorageInfo>();
                for (j, t) in link.targets.iter().enumerate() {
                    let srv = p.push_wstr(&t.server_name);
                    let shr = p.push_wstr(&t.share_name);
                    sptr.add(j).write_unaligned(DfsStorageInfo {
                        state: t.state,
                        server_name: srv,
                        share_name: shr,
                    });
                }
                if level == 3 {
                    slot.cast::<DfsInfo3>().write_unaligned(DfsInfo3 {
                        entry_path,
                        comment,
                        state: link.state,
                        number_of_storages: link.targets.len() as DWORD,
                        storage: sptr,
                    });
                } else {
                    slot.cast::<DfsInfo4>().write_unaligned(DfsInfo4 {
                        entry_path,
                        comment,
                        state: link.state,
                        timeout: link.timeout,
                        guid: link.guid,
                        number_of_storages: link.targets.len() as DWORD,
                        storage: sptr,
                    });
                }
            }
            5 => {
                let entry_path = p.push_wstr(&link.entry_path);
                let comment = p.push_wstr(&link.comment);
                slot.cast::<DfsInfo5>().write_unaligned(DfsInfo5 {
                    entry_path,
                    comment,
                    state: link.state,
                    timeout: link.timeout,
                    guid: link.guid,
                    property_flags: link.property_flags,
                    metadata_size: link_metadata_size(link),
                    number_of_storages: link.targets.len() as DWORD,
                });
            }
            6 => {
                let entry_path = p.push_wstr(&link.entry_path);
                let comment = p.push_wstr(&link.comment);
                let sptr = storage_ptrs[i].cast::<DfsStorageInfo1>();
                for (j, t) in link.targets.iter().enumerate() {
                    let srv = p.push_wstr(&t.server_name);
                    let shr = p.push_wstr(&t.share_name);
                    sptr.add(j).write_unaligned(DfsStorageInfo1 {
                        state: t.state,
                        server_name: srv,
                        share_name: shr,
                        target_priority: t.priority,
                    });
                }
                slot.cast::<DfsInfo6>().write_unaligned(DfsInfo6 {
                    entry_path,
                    comment,
                    state: link.state,
                    timeout: link.timeout,
                    guid: link.guid,
                    property_flags: link.property_flags,
                    metadata_size: link_metadata_size(link),
                    number_of_storages: link.targets.len() as DWORD,
                    storage: sptr,
                });
            }
            100 => {
                let comment = p.push_wstr(&link.comment);
                slot.cast::<DfsInfo100>()
                    .write_unaligned(DfsInfo100 { comment });
            }
            _ => return ERROR_INVALID_LEVEL,
        }
    }

    p.publish(out)
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs — Standalone DFS Metadata (netapi32.dll)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn NetDfsAdd(
    dfs_entry_path: LPCWSTR,
    server_name: LPCWSTR,
    share_name: LPCWSTR,
    comment: LPCWSTR,
    flags: DWORD,
) -> DWORD {
    if flags & !(DFS_ADD_VOLUME | DFS_RESTORE_VOLUME) != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let parsed = match parse_local_dfs_path(dfs_entry_path, true) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let (target_server, target_share) = match read_target_server_share(server_name, share_name) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let comment_str = if comment.is_null() {
        String::new()
    } else {
        let Ok(c) = string(comment.cast(), true) else {
            return ERROR_INVALID_PARAMETER;
        };
        if c.encode_utf16().count() > MAX_DFS_COMMENT_LEN {
            return ERROR_INVALID_PARAMETER;
        }
        c
    };

    with_catalog(|cat| {
        if let Some(existing) = cat
            .links
            .iter_mut()
            .find(|l| same_dfs_link(l, &parsed.root, &parsed.link_rel))
        {
            if flags & DFS_ADD_VOLUME != 0 {
                return ERROR_FILE_EXISTS;
            }
            if existing.targets.iter().any(|t| {
                accounts::compare(&t.server_name, &target_server).is_eq()
                    && accounts::compare(&t.share_name, &target_share).is_eq()
            }) {
                return ERROR_ALREADY_EXISTS;
            }
            if existing.targets.len() >= MAX_DFS_TARGETS_PER_LINK
                || existing.targets.try_reserve(1).is_err()
            {
                return ERROR_NOT_ENOUGH_MEMORY;
            }
            existing.targets.push(DfsTarget {
                server_name: target_server,
                share_name: target_share,
                state: DFS_STORAGE_STATE_ONLINE,
                priority: DfsTargetPriority {
                    target_priority_class: 0,
                    target_priority_rank: 0,
                    reserved: 0,
                },
            });
            cat.generation_guid = next_dfs_guid();
            return NERR_SUCCESS;
        }

        if cat.links.iter().any(|l| {
            accounts::compare(&l.root, &parsed.root).is_eq()
                && is_prefix_link(&l.link_rel, &parsed.link_rel)
        }) {
            return NERR_DFS_CHILD_OR_PARENT_IN_DFS;
        }
        if cat.links.len() >= MAX_DFS_LINKS || cat.links.try_reserve(1).is_err() {
            return ERROR_NOT_ENOUGH_MEMORY;
        }
        cat.links.push(DfsLink {
            root: parsed.root,
            link_rel: parsed.link_rel,
            entry_path: parsed.entry_path,
            comment: comment_str,
            state: DFS_VOLUME_STATE_OK | DFS_VOLUME_FLAVOR_STANDALONE,
            timeout: DFS_DEFAULT_TIMEOUT,
            guid: next_dfs_guid(),
            property_flags: 0,
            targets: vec![DfsTarget {
                server_name: target_server,
                share_name: target_share,
                state: DFS_STORAGE_STATE_ONLINE,
                priority: DfsTargetPriority {
                    target_priority_class: 0,
                    target_priority_rank: 0,
                    reserved: 0,
                },
            }],
        });
        cat.generation_guid = next_dfs_guid();
        NERR_SUCCESS
    })
}

pub unsafe extern "win64" fn NetDfsRemove(
    dfs_entry_path: LPCWSTR,
    server_name: LPCWSTR,
    share_name: LPCWSTR,
) -> DWORD {
    let parsed = match parse_local_dfs_path(dfs_entry_path, true) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let target_filter = if server_name.is_null() && share_name.is_null() {
        None
    } else {
        match read_target_server_share(server_name, share_name) {
            Ok(v) => Some(v),
            Err(code) => return code,
        }
    };

    with_catalog(|cat| {
        let Some(idx) = cat
            .links
            .iter()
            .position(|l| same_dfs_link(l, &parsed.root, &parsed.link_rel))
        else {
            return ERROR_NOT_FOUND;
        };
        let mut removed_guid = None;
        match target_filter {
            None => {
                removed_guid = Some(cat.links.remove(idx).guid);
            }
            Some((srv, shr)) => {
                let link = &mut cat.links[idx];
                let Some(tidx) = link.targets.iter().position(|t| {
                    accounts::compare(&t.server_name, &srv).is_eq()
                        && accounts::compare(&t.share_name, &shr).is_eq()
                }) else {
                    return ERROR_NOT_FOUND;
                };
                link.targets.remove(tidx);
                if link.targets.is_empty() {
                    removed_guid = Some(cat.links.remove(idx).guid);
                }
            }
        }
        if let Some(uid) = removed_guid {
            for part in &mut cat.partitions {
                part.subordinates.retain(|s| {
                    !(guid_eq(&s.uid, &uid)
                        || (accounts::compare(&s.root, &parsed.root).is_eq()
                            && accounts::compare(&s.link_rel, &parsed.link_rel).is_eq()))
                });
            }
        }
        cat.generation_guid = next_dfs_guid();
        NERR_SUCCESS
    })
}

pub unsafe extern "win64" fn NetDfsGetInfo(
    dfs_entry_path: LPCWSTR,
    server_name: LPCWSTR,
    share_name: LPCWSTR,
    level: DWORD,
    buffer: *mut *mut u8,
) -> DWORD {
    if writable(buffer, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    buffer.write_unaligned(null_mut());
    if !matches!(level, 1 | 2 | 3 | 4 | 5 | 6 | 7 | 100) {
        return ERROR_INVALID_LEVEL;
    }
    // Optional legacy ServerName / ShareName parameters must still be readable if non-null.
    if !server_name.is_null() && string(server_name.cast(), true).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    if !share_name.is_null() && string(share_name.cast(), true).is_err() {
        return ERROR_INVALID_PARAMETER;
    }

    if level == 7 {
        let parsed = match parse_local_dfs_path(dfs_entry_path, false)
            .or_else(|_| parse_local_dfs_path(dfs_entry_path, true))
        {
            Ok(p) => p,
            Err(code) => return code,
        };
        let gen = with_catalog(|cat| {
            let exists = cat
                .links
                .iter()
                .any(|l| accounts::compare(&l.root, &parsed.root).is_eq())
                || cat
                    .partitions
                    .iter()
                    .any(|p| accounts::compare(&p.root, &parsed.root).is_eq());
            if exists {
                Some(cat.generation_guid)
            } else {
                None
            }
        });
        let Some(generation_guid) = gen else {
            return ERROR_NOT_FOUND;
        };
        let p = match NetBufPacker::alloc(size_of::<DfsInfo7>(), size_of::<DfsInfo7>()) {
            Ok(p) => p,
            Err(code) => return code,
        };
        p.base()
            .cast::<DfsInfo7>()
            .write_unaligned(DfsInfo7 { generation_guid });
        return p.publish(buffer);
    }

    let parsed = match parse_local_dfs_path(dfs_entry_path, true) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let found = with_catalog(|cat| {
        cat.links
            .iter()
            .find(|l| same_dfs_link(l, &parsed.root, &parsed.link_rel))
            .cloned()
    });
    let Some(link) = found else {
        return ERROR_NOT_FOUND;
    };
    pack_dfs_links(&[link], level, buffer)
}

pub unsafe extern "win64" fn NetDfsSetInfo(
    dfs_entry_path: LPCWSTR,
    server_name: LPCWSTR,
    share_name: LPCWSTR,
    level: DWORD,
    buffer: *const u8,
) -> DWORD {
    if !matches!(level, 100 | 101 | 102 | 103 | 104 | 105 | 106) {
        return ERROR_INVALID_LEVEL;
    }
    if buffer.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let parsed = match parse_local_dfs_path(dfs_entry_path, true) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let target_filter = if server_name.is_null() && share_name.is_null() {
        None
    } else {
        match read_target_server_share(server_name, share_name) {
            Ok(v) => Some(v),
            Err(code) => return code,
        }
    };

    enum SetOp {
        Comment(String),
        State(DWORD),
        Timeout(DWORD),
        Props(DWORD, DWORD),
        TargetPriority(DfsTargetPriority),
        Info105 {
            comment: Option<String>,
            state: DWORD,
            timeout: DWORD,
            mask: DWORD,
            flags: DWORD,
        },
        Info106 {
            state: DWORD,
            priority: DfsTargetPriority,
        },
    }

    let op = match level {
        100 => {
            let Ok(info) = read(buffer.cast::<DfsInfo100>()) else {
                return ERROR_INVALID_PARAMETER;
            };
            let c = if info.comment.is_null() {
                String::new()
            } else {
                let Ok(s) = string(info.comment.cast(), true) else {
                    return ERROR_INVALID_PARAMETER;
                };
                if s.encode_utf16().count() > MAX_DFS_COMMENT_LEN {
                    return ERROR_INVALID_PARAMETER;
                }
                s
            };
            SetOp::Comment(c)
        }
        101 => {
            let Ok(info) = read(buffer.cast::<DfsInfo101>()) else {
                return ERROR_INVALID_PARAMETER;
            };
            SetOp::State(info.state)
        }
        102 => {
            let Ok(info) = read(buffer.cast::<DfsInfo102>()) else {
                return ERROR_INVALID_PARAMETER;
            };
            SetOp::Timeout(info.timeout)
        }
        103 => {
            let Ok(info) = read(buffer.cast::<DfsInfo103>()) else {
                return ERROR_INVALID_PARAMETER;
            };
            if (info.property_flag_mask | info.property_flags) & !DFS_PROPERTY_FLAGS_VALID != 0 {
                return ERROR_INVALID_PARAMETER;
            }
            SetOp::Props(info.property_flag_mask, info.property_flags)
        }
        104 => {
            if target_filter.is_none() {
                return ERROR_INVALID_PARAMETER;
            }
            let Ok(info) = read(buffer.cast::<DfsInfo104>()) else {
                return ERROR_INVALID_PARAMETER;
            };
            if !valid_target_priority(info.target_priority) {
                return ERROR_INVALID_PARAMETER;
            }
            SetOp::TargetPriority(info.target_priority)
        }
        105 => {
            let Ok(info) = read(buffer.cast::<DfsInfo105>()) else {
                return ERROR_INVALID_PARAMETER;
            };
            if (info.property_flag_mask | info.property_flags) & !DFS_PROPERTY_FLAGS_VALID != 0 {
                return ERROR_INVALID_PARAMETER;
            }
            if info.state != 0 && !valid_volume_state(info.state) {
                return ERROR_INVALID_PARAMETER;
            }
            let comment = if info.comment.is_null() {
                None
            } else {
                let Ok(s) = string(info.comment.cast(), true) else {
                    return ERROR_INVALID_PARAMETER;
                };
                if s.encode_utf16().count() > MAX_DFS_COMMENT_LEN {
                    return ERROR_INVALID_PARAMETER;
                }
                Some(s)
            };
            SetOp::Info105 {
                comment,
                state: info.state,
                timeout: info.timeout,
                mask: info.property_flag_mask,
                flags: info.property_flags,
            }
        }
        106 => {
            if target_filter.is_none() {
                return ERROR_INVALID_PARAMETER;
            }
            let Ok(info) = read(buffer.cast::<DfsInfo106>()) else {
                return ERROR_INVALID_PARAMETER;
            };
            if (info.state != 0 && !valid_storage_state(info.state))
                || !valid_target_priority(info.target_priority)
            {
                return ERROR_INVALID_PARAMETER;
            }
            SetOp::Info106 {
                state: info.state,
                priority: info.target_priority,
            }
        }
        _ => return ERROR_INVALID_LEVEL,
    };

    with_catalog(|cat| {
        let Some(link) = cat
            .links
            .iter_mut()
            .find(|l| same_dfs_link(l, &parsed.root, &parsed.link_rel))
        else {
            return ERROR_NOT_FOUND;
        };
        match op {
            SetOp::Comment(c) => {
                link.comment = c;
            }
            SetOp::State(state) => {
                if let Some((srv, shr)) = &target_filter {
                    if !valid_storage_state(state) {
                        return ERROR_INVALID_PARAMETER;
                    }
                    let Some(target) = link.targets.iter_mut().find(|t| {
                        accounts::compare(&t.server_name, srv).is_eq()
                            && accounts::compare(&t.share_name, shr).is_eq()
                    }) else {
                        return ERROR_NOT_FOUND;
                    };
                    target.state = state;
                } else {
                    if !valid_volume_state(state) {
                        return ERROR_INVALID_PARAMETER;
                    }
                    link.state = state | DFS_VOLUME_FLAVOR_STANDALONE;
                }
            }
            SetOp::Timeout(timeout) => {
                link.timeout = timeout;
            }
            SetOp::Props(mask, flags) => {
                link.property_flags = (link.property_flags & !mask) | (flags & mask);
            }
            SetOp::TargetPriority(prio) => {
                let Some((srv, shr)) = &target_filter else {
                    return ERROR_INVALID_PARAMETER;
                };
                let Some(target) = link.targets.iter_mut().find(|t| {
                    accounts::compare(&t.server_name, srv).is_eq()
                        && accounts::compare(&t.share_name, shr).is_eq()
                }) else {
                    return ERROR_NOT_FOUND;
                };
                target.priority = prio;
            }
            SetOp::Info105 {
                comment,
                state,
                timeout,
                mask,
                flags,
            } => {
                if let Some(c) = comment {
                    link.comment = c;
                }
                if state != 0 {
                    link.state = state | DFS_VOLUME_FLAVOR_STANDALONE;
                }
                link.timeout = timeout;
                link.property_flags = (link.property_flags & !mask) | (flags & mask);
            }
            SetOp::Info106 { state, priority } => {
                let Some((srv, shr)) = &target_filter else {
                    return ERROR_INVALID_PARAMETER;
                };
                let Some(target) = link.targets.iter_mut().find(|t| {
                    accounts::compare(&t.server_name, srv).is_eq()
                        && accounts::compare(&t.share_name, shr).is_eq()
                }) else {
                    return ERROR_NOT_FOUND;
                };
                if state != 0 {
                    target.state = state;
                }
                target.priority = priority;
            }
        }
        cat.generation_guid = next_dfs_guid();
        NERR_SUCCESS
    })
}

pub unsafe extern "win64" fn NetDfsEnum(
    dfs_name: LPCWSTR,
    level: DWORD,
    pref_max_len: DWORD,
    buffer: *mut *mut u8,
    entries_read: *mut DWORD,
    resume_handle: *mut DWORD,
) -> DWORD {
    if writable(buffer, 1).is_err()
        || writable(entries_read, 1).is_err()
        || (!resume_handle.is_null() && writable(resume_handle, 1).is_err())
    {
        return ERROR_INVALID_PARAMETER;
    }
    buffer.write_unaligned(null_mut());
    entries_read.write_unaligned(0);
    if !matches!(level, 1 | 2 | 3 | 4 | 5 | 6 | 300) {
        return ERROR_INVALID_LEVEL;
    }

    let start = if resume_handle.is_null() {
        0usize
    } else {
        resume_handle.read_unaligned() as usize
    };

    if level == 300 {
        if let Err(code) = local_request(dfs_name) {
            return code;
        }
        let roots: Vec<String> = with_catalog(|cat| {
            let mut out: Vec<String> = Vec::new();
            for part in &cat.partitions {
                if !out.iter().any(|r| accounts::compare(r, &part.root).is_eq()) {
                    out.push(part.root.clone());
                }
            }
            for link in &cat.links {
                if !out.iter().any(|r| accounts::compare(r, &link.root).is_eq()) {
                    out.push(link.root.clone());
                }
            }
            out
        });
        if start >= roots.len() {
            return ERROR_NO_MORE_ITEMS;
        }
        let slice = &roots[start..];
        let width = size_of::<DfsInfo300>();
        let mut total_bytes = 0usize;
        let mut count = 0usize;
        for root in slice {
            let Some(next) = total_bytes
                .checked_add(width)
                .and_then(|v| v.checked_add(wstr_bytes(root)))
            else {
                return ERROR_NOT_ENOUGH_MEMORY;
            };
            if pref_max_len != MAX_PREFERRED_LENGTH && next > pref_max_len as usize {
                break;
            }
            total_bytes = next;
            count += 1;
        }
        if count == 0 {
            return ERROR_MORE_DATA;
        }
        let mut p = match NetBufPacker::alloc(total_bytes, count * width) {
            Ok(p) => p,
            Err(code) => return code,
        };
        for (i, root) in slice[..count].iter().enumerate() {
            let name_ptr = p.push_wstr(root);
            p.base()
                .add(i * width)
                .cast::<DfsInfo300>()
                .write_unaligned(DfsInfo300 {
                    flags: DFS_VOLUME_FLAVOR_STANDALONE,
                    dfs_name: name_ptr,
                });
        }
        let status = p.publish(buffer);
        if status != NERR_SUCCESS {
            return status;
        }
        entries_read.write_unaligned(count as DWORD);
        if !resume_handle.is_null() {
            resume_handle.write_unaligned((start + count) as DWORD);
        }
        return NERR_SUCCESS;
    }

    let parsed = match parse_local_dfs_path(dfs_name, false) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let matches: Vec<DfsLink> = with_catalog(|cat| {
        cat.links
            .iter()
            .filter(|l| accounts::compare(&l.root, &parsed.root).is_eq())
            .cloned()
            .collect()
    });
    if matches.is_empty() {
        return ERROR_NOT_FOUND;
    }
    if start >= matches.len() {
        return ERROR_NO_MORE_ITEMS;
    }
    let slice = &matches[start..];
    let mut total_bytes = 0usize;
    let mut count = 0usize;
    for link in slice {
        let Some(entry) = link_packed_bytes(link, level) else {
            return ERROR_NOT_ENOUGH_MEMORY;
        };
        let Some(next) = total_bytes.checked_add(entry) else {
            return ERROR_NOT_ENOUGH_MEMORY;
        };
        if pref_max_len != MAX_PREFERRED_LENGTH && next > pref_max_len as usize {
            break;
        }
        total_bytes = next;
        count += 1;
    }
    if count == 0 {
        return ERROR_MORE_DATA;
    }
    let status = pack_dfs_links(&slice[..count], level, buffer);
    if status != NERR_SUCCESS {
        return status;
    }
    entries_read.write_unaligned(count as DWORD);
    if !resume_handle.is_null() {
        resume_handle.write_unaligned((start + count) as DWORD);
    }
    NERR_SUCCESS
}

pub unsafe extern "win64" fn NetDfsMove(
    dfs_entry_path: LPCWSTR,
    dfs_new_entry_path: LPCWSTR,
    flags: DWORD,
) -> DWORD {
    if flags & !DFS_MOVE_FLAG_REPLACE_IF_EXISTS != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let old_path = match parse_local_dfs_path(dfs_entry_path, true) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let new_path = match parse_local_dfs_path(dfs_new_entry_path, true) {
        Ok(p) => p,
        Err(code) => return code,
    };
    if !accounts::compare(&old_path.root, &new_path.root).is_eq()
        || accounts::compare(&old_path.link_rel, &new_path.link_rel).is_eq()
    {
        return ERROR_INVALID_PARAMETER;
    }

    with_catalog(|cat| {
        let Some(old_idx) = cat
            .links
            .iter()
            .position(|l| same_dfs_link(l, &old_path.root, &old_path.link_rel))
        else {
            return ERROR_NOT_FOUND;
        };
        let existing_dest = cat
            .links
            .iter()
            .position(|l| same_dfs_link(l, &new_path.root, &new_path.link_rel));
        if existing_dest.is_some() && flags & DFS_MOVE_FLAG_REPLACE_IF_EXISTS == 0 {
            return ERROR_ALREADY_EXISTS;
        }
        if cat.links.iter().enumerate().any(|(i, l)| {
            i != old_idx
                && existing_dest != Some(i)
                && accounts::compare(&l.root, &new_path.root).is_eq()
                && is_prefix_link(&l.link_rel, &new_path.link_rel)
        }) {
            return NERR_DFS_CHILD_OR_PARENT_IN_DFS;
        }
        let moved_uid = cat.links[old_idx].guid;
        cat.links[old_idx].link_rel = new_path.link_rel.clone();
        cat.links[old_idx].entry_path = new_path.entry_path.clone();
        let replaced_uid = existing_dest.map(|dest_idx| cat.links.remove(dest_idx).guid);
        for part in &mut cat.partitions {
            if let Some(ruid) = replaced_uid {
                part.subordinates.retain(|s| !guid_eq(&s.uid, &ruid));
            }
            for sub in &mut part.subordinates {
                if guid_eq(&sub.uid, &moved_uid) {
                    sub.root = new_path.root.clone();
                    sub.link_rel = new_path.link_rel.clone();
                    sub.prefix = new_path.entry_path.clone();
                }
            }
        }
        cat.generation_guid = next_dfs_guid();
        NERR_SUCCESS
    })
}

pub unsafe extern "win64" fn NetDfsRename(path: LPCWSTR, new_path: LPCWSTR) -> DWORD {
    NetDfsMove(path, new_path, 0)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use std::ptr::null;

    struct ResetDfs;
    impl Drop for ResetDfs {
        fn drop(&mut self) {
            with_catalog(|cat| {
                cat.links.clear();
                cat.partitions.clear();
            });
        }
    }

    #[test]
    fn dfs_links_round_trip_with_targets_metadata_move_and_paging() {
        let _reset = ResetDfs;
        unsafe {
            let host = host_computer_name();
            let remote = to_wide_z(r"\\remote.invalid\root\docs");
            let root_path = to_wide_z(&format!(r"\\{host}\DfsRoot"));
            let link_a = to_wide_z(&format!(r"\\{host}\DfsRoot\Docs"));
            let link_b = to_wide_z(&format!(r"\\{host}\DfsRoot\Media"));
            let link_moved = to_wide_z(&format!(r"\\{host}\DfsRoot\Archive"));
            let link_nested = to_wide_z(&format!(r"\\{host}\DfsRoot\Docs\Sub"));
            let srv1 = to_wide_z("filesrv1");
            let shr1 = to_wide_z("docs");
            let srv2 = to_wide_z("filesrv2");
            let shr2 = to_wide_z("docs_mirror");
            let comment = to_wide_z("Guest local docs");

            // Remote host rejected.
            assert_eq!(
                NetDfsAdd(
                    remote.as_ptr(),
                    srv1.as_ptr(),
                    shr1.as_ptr(),
                    comment.as_ptr(),
                    DFS_ADD_VOLUME
                ),
                NERR_INVALID_COMPUTER
            );
            // Add link A, verify DFS_ADD_VOLUME duplicate rejection and second target addition.
            assert_eq!(
                NetDfsAdd(
                    link_a.as_ptr(),
                    srv1.as_ptr(),
                    shr1.as_ptr(),
                    comment.as_ptr(),
                    DFS_ADD_VOLUME
                ),
                NERR_SUCCESS
            );
            assert_eq!(
                NetDfsAdd(
                    link_a.as_ptr(),
                    srv2.as_ptr(),
                    shr2.as_ptr(),
                    null(),
                    DFS_ADD_VOLUME
                ),
                ERROR_FILE_EXISTS
            );
            assert_eq!(
                NetDfsAdd(link_a.as_ptr(), srv2.as_ptr(), shr2.as_ptr(), null(), 0),
                NERR_SUCCESS
            );
            assert_eq!(
                NetDfsAdd(link_a.as_ptr(), srv2.as_ptr(), shr2.as_ptr(), null(), 0),
                ERROR_ALREADY_EXISTS
            );
            assert_eq!(
                NetDfsAdd(
                    link_nested.as_ptr(),
                    srv1.as_ptr(),
                    shr1.as_ptr(),
                    null(),
                    DFS_ADD_VOLUME
                ),
                NERR_DFS_CHILD_OR_PARENT_IN_DFS
            );
            assert_eq!(
                NetDfsAdd(
                    link_b.as_ptr(),
                    srv1.as_ptr(),
                    shr1.as_ptr(),
                    null(),
                    DFS_ADD_VOLUME
                ),
                NERR_SUCCESS
            );

            // SetInfo level 105 (comment/timeout/flags) and level 106 (target state/priority) via odd alignment.
            let mut new_comment = to_wide_z("Updated docs");
            let i105 = DfsInfo105 {
                comment: new_comment.as_mut_ptr(),
                state: DFS_VOLUME_STATE_ONLINE,
                timeout: 600,
                property_flag_mask: 0x09,
                property_flags: 0x01,
            };
            let mut odd = [0x77u8; size_of::<DfsInfo105>() + 2];
            let odd_ptr = odd.as_mut_ptr().add(1);
            odd_ptr.cast::<DfsInfo105>().write_unaligned(i105);
            assert_eq!(
                NetDfsSetInfo(link_a.as_ptr(), null(), null(), 105, odd_ptr),
                NERR_SUCCESS
            );

            let i106 = DfsInfo106 {
                state: DFS_STORAGE_STATE_OFFLINE,
                target_priority: DfsTargetPriority {
                    target_priority_class: 1,
                    target_priority_rank: 2,
                    reserved: 0,
                },
            };
            assert_eq!(
                NetDfsSetInfo(
                    link_a.as_ptr(),
                    srv2.as_ptr(),
                    shr2.as_ptr(),
                    106,
                    (&raw const i106).cast()
                ),
                NERR_SUCCESS
            );

            // GetInfo level 6 verifies all updated fields and both targets.
            let mut buf = null_mut();
            assert_eq!(
                NetDfsGetInfo(link_a.as_ptr(), null(), null(), 6, &mut buf),
                NERR_SUCCESS
            );
            let info6 = buf.cast::<DfsInfo6>().read_unaligned();
            assert_eq!(read_wide_z(info6.comment, 64), "Updated docs");
            assert_eq!(info6.timeout, 600);
            assert_eq!(info6.property_flags, 0x01);
            assert_eq!(info6.number_of_storages, 2);
            let s1 = info6.storage.add(1).read_unaligned();
            assert_eq!(s1.state, DFS_STORAGE_STATE_OFFLINE);
            assert_eq!(s1.target_priority.target_priority_class, 1);
            assert_eq!(s1.target_priority.target_priority_rank, 2);
            assert_eq!(NetApiBufferFree(buf.cast()), NERR_SUCCESS);

            // Level 300 enumerates distinct standalone roots.
            let mut entries = 0;
            let mut resume = 0;
            assert_eq!(
                NetDfsEnum(
                    null(),
                    300,
                    MAX_PREFERRED_LENGTH,
                    &mut buf,
                    &mut entries,
                    &mut resume
                ),
                NERR_SUCCESS
            );
            assert_eq!(entries, 1);
            let r300 = buf.cast::<DfsInfo300>().read_unaligned();
            assert_eq!(r300.flags, DFS_VOLUME_FLAVOR_STANDALONE);
            assert_eq!(read_wide_z(r300.dfs_name, 64), "DfsRoot");
            assert_eq!(NetApiBufferFree(buf.cast()), NERR_SUCCESS);
            assert_eq!(
                NetDfsEnum(
                    null(),
                    300,
                    MAX_PREFERRED_LENGTH,
                    &mut buf,
                    &mut entries,
                    &mut resume
                ),
                ERROR_NO_MORE_ITEMS
            );

            // Rename/Move link A -> Archive, then replace link B.
            assert_eq!(
                NetDfsRename(link_a.as_ptr(), link_b.as_ptr()),
                ERROR_ALREADY_EXISTS
            );
            assert_eq!(
                NetDfsRename(link_a.as_ptr(), link_moved.as_ptr()),
                NERR_SUCCESS
            );
            assert_eq!(
                NetDfsMove(
                    link_moved.as_ptr(),
                    link_b.as_ptr(),
                    DFS_MOVE_FLAG_REPLACE_IF_EXISTS
                ),
                NERR_SUCCESS
            );

            // Enumerate root links -> only link_b remains with 2 targets.
            resume = 0;
            assert_eq!(
                NetDfsEnum(
                    root_path.as_ptr(),
                    3,
                    MAX_PREFERRED_LENGTH,
                    &mut buf,
                    &mut entries,
                    &mut resume
                ),
                NERR_SUCCESS
            );
            assert_eq!(entries, 1);
            let row3 = buf.cast::<DfsInfo3>().read_unaligned();
            assert_eq!(row3.number_of_storages, 2);
            assert_eq!(NetApiBufferFree(buf.cast()), NERR_SUCCESS);

            // Remove targets one by one; removing last target removes the link.
            assert_eq!(
                NetDfsRemove(link_b.as_ptr(), srv1.as_ptr(), shr1.as_ptr()),
                NERR_SUCCESS
            );
            assert_eq!(
                NetDfsRemove(link_b.as_ptr(), srv2.as_ptr(), shr2.as_ptr()),
                NERR_SUCCESS
            );
            assert_eq!(
                NetDfsRemove(link_b.as_ptr(), null(), null()),
                ERROR_NOT_FOUND
            );
        }
    }
}
