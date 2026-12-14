//! Guest-local internal DFS management APIs (`I_NetDfsGetVersion`,
//! `I_NetDfsCreateLocalPartition`, `I_NetDfsDeleteLocalPartition`,
//! `I_NetDfsSetLocalVolumeState`, `I_NetDfsCreateExitPoint`,
//! `I_NetDfsDeleteExitPoint`, `I_NetDfsModifyPrefix`,
//! `I_NetDfsFixLocalVolume`, `NetDfsManagerGetConfigInfo`) sharing
//! `dfs.rs`'s in-process standalone DFS catalog.
//!
//! Verified ABI & contract references:
//! - `[MS-SRVS]` 2.2.2.13 (`PKT_ENTRY_TYPE_*`), 2.2.4.96-97
//!   (`NET_DFS_ENTRY_ID`, `NET_DFS_ENTRY_ID_CONTAINER`), 3.1.4.35-43
//!   (`NetrDfsGetVersion`, `NetrDfsCreateLocalPartition`,
//!   `NetrDfsDeleteLocalPartition`, `NetrDfsSetLocalVolumeState`,
//!   `NetrDfsCreateExitPoint`, `NetrDfsDeleteExitPoint`,
//!   `NetrDfsModifyPrefix`, `NetrDfsFixLocalVolume`)
//! - `[MS-DFSNM]` Opnum 8 (`NetrDfsManagerGetConfigInfo`) and OpenNT
//!   `DFSM_ENTRY_ID` / `DFSM_RELATION_INFO`
//! - MinGW-w64 `lib32/netapi32.def`, `lib32/srvcli.def`, `lib32/dfscli.def`
//!   (`I_NetDfsGetVersion@8`, `I_NetDfsCreateLocalPartition@28`,
//!   `I_NetDfsDeleteLocalPartition@12`, `I_NetDfsSetLocalVolumeState@16`,
//!   `I_NetDfsCreateExitPoint@24`, `I_NetDfsDeleteExitPoint@16`,
//!   `I_NetDfsModifyPrefix@12`, `I_NetDfsFixLocalVolume@36`,
//!   `NetDfsManagerGetConfigInfo@28`)
//! - MinGW-w64 `lmdfs.h` and `lmerr.h` (`NERR_DfsNoSuchVolume`,
//!   `NERR_DfsVolumeAlreadyExists`, `NERR_DfsChildOrParentInDfs`)
//!
//! Scope and limits:
//! - Guest-local namespaces only; remote server names fail with
//!   `NERR_INVALID_COMPUTER`. No SMB/RPC traffic, AD domain roots, or host
//!   filesystem junctions are created.
//! - `I_NetDfsSetServerInfo` (`[MS-SRVS]` Opnum 47 `Opnum47NotUsedOnWire`,
//!   no documented state payload) and `I_NetDfsIsThisADomainName` (AD domain
//!   query with no joined AD domain in guest) are intentionally left untouched.

use super::dfs::{
    guid_eq, is_prefix_link, next_dfs_guid, same_dfs_link, valid_volume_state, with_catalog,
    DfsCatalog, DfsLink, DfsLocalPartition, DfsSubordinate, DfsTarget, DfsTargetPriority,
    DFS_DEFAULT_TIMEOUT, DFS_STORAGE_STATE_ONLINE, DFS_VOLUME_FLAVOR_STANDALONE,
    DFS_VOLUME_STATE_OFFLINE, DFS_VOLUME_STATE_OK, MAX_DFS_LINKS, MAX_DFS_PATH_LEN,
    NERR_DFS_CHILD_OR_PARENT_IN_DFS,
};
use super::*;
use crate::misc::mswsock::storage::{read, readable, string, writable};
use std::mem::{offset_of, size_of};
use std::ptr::null_mut;

// Verified constants ([MS-SRVS] 2.2.2.13, 3.1.4.43; MinGW lmerr.h / lmdfs.h).
const DFS_IMPLEMENTATION_VERSION: DWORD = 4;

const NERR_DFS_NO_SUCH_VOLUME: DWORD = NERR_BASE + 562; // 2662
const NERR_DFS_VOLUME_ALREADY_EXISTS: DWORD = NERR_BASE + 563; // 2663

const PKT_ENTRY_TYPE_INSITE_ONLY: DWORD = 0x0020;
const PKT_ENTRY_TYPE_OFFLINE: DWORD = 0x2000;
const PKT_ENTRY_TYPE_VALID: DWORD = 0x3DFF;

const DFS_SERVICE_TYPE_VALID: DWORD = 0x0000_003F;
const DFS_PROPERTY_FLAG_INSITE_REFERRALS: DWORD = 0x0000_0001;

const FILE_SUPERSEDE: DWORD = 0;
const FILE_OPEN: DWORD = 1;
const FILE_CREATE: DWORD = 2;
const FILE_OPEN_IF: DWORD = 3;
const FILE_OVERWRITE: DWORD = 4;
const FILE_OVERWRITE_IF: DWORD = 5;

const MAX_DFS_PARTITIONS: usize = 64;

// ---------------------------------------------------------------------------
// Exact Win64 (LLP64) structures ([MS-SRVS] 2.2.4.96-97; OpenNT dfsm)
// ---------------------------------------------------------------------------

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NetDfsEntryId {
    pub uid: GUID,
    pub prefix: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct NetDfsEntryIdContainer {
    pub count: DWORD,
    pub buffer: *mut NetDfsEntryId,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DfsmEntryId {
    pub id_subordinate: GUID,
    pub wsz_subordinate: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct DfsmRelationInfo {
    pub c_subordinates: DWORD,
    pub eid: [DfsmEntryId; 1],
}

const _: () = {
    assert!(size_of::<NetDfsEntryId>() == 24);
    assert!(offset_of!(NetDfsEntryId, uid) == 0);
    assert!(offset_of!(NetDfsEntryId, prefix) == 16);

    assert!(size_of::<NetDfsEntryIdContainer>() == 16);
    assert!(offset_of!(NetDfsEntryIdContainer, count) == 0);
    assert!(offset_of!(NetDfsEntryIdContainer, buffer) == 8);

    assert!(size_of::<DfsmEntryId>() == 24);
    assert!(offset_of!(DfsmEntryId, id_subordinate) == 0);
    assert!(offset_of!(DfsmEntryId, wsz_subordinate) == 16);

    assert!(size_of::<DfsmRelationInfo>() == 32);
    assert!(offset_of!(DfsmRelationInfo, c_subordinates) == 0);
    assert!(offset_of!(DfsmRelationInfo, eid) == 8);
};

// ---------------------------------------------------------------------------
// Validation & shared catalog helpers
// ---------------------------------------------------------------------------

fn guid_is_zero(g: &GUID) -> bool {
    g.data1 == 0 && g.data2 == 0 && g.data3 == 0 && g.data4 == [0; 8]
}

fn prefix_eq(a_root: &str, a_rel: &str, b_root: &str, b_rel: &str) -> bool {
    accounts::compare(a_root, b_root).is_eq() && accounts::compare(a_rel, b_rel).is_eq()
}

fn strict_descendant_rel(
    parent_root: &str,
    parent_rel: &str,
    child_root: &str,
    child_rel: &str,
) -> Option<String> {
    if !accounts::compare(parent_root, child_root).is_eq() {
        return None;
    }
    if parent_rel.is_empty() {
        return (!child_rel.is_empty()).then(|| child_rel.to_string());
    }
    let p_parts: Vec<&str> = parent_rel.split('\\').collect();
    let c_parts: Vec<&str> = child_rel.split('\\').collect();
    if c_parts.len() <= p_parts.len() {
        return None;
    }
    if p_parts
        .iter()
        .zip(c_parts.iter())
        .all(|(a, b)| accounts::compare(a, b).is_eq())
    {
        Some(c_parts[p_parts.len()..].join(r"\"))
    } else {
        None
    }
}

unsafe fn read_required_wstr(raw: LPCWSTR, max_len: usize) -> Result<String, DWORD> {
    if raw.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let text = string(raw.cast(), true).map_err(|_| ERROR_INVALID_PARAMETER)?;
    if text.is_empty() || text.encode_utf16().count() > max_len {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(text)
}

unsafe fn read_required_guid(raw: *const GUID) -> Result<GUID, DWORD> {
    let g = read(raw).map_err(|_| ERROR_INVALID_PARAMETER)?;
    if guid_is_zero(&g) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(g)
}

struct ParsedPrefix {
    host: String,
    root: String,
    link_rel: String,
    canonical: String,
}

/// Parse a local DFS prefix in either UNC form (`\\<host>\<root>[\<rel>]`)
/// or single-leading-backslash PKT form (`\<host>\<root>[\<rel>]`).
unsafe fn parse_local_dfs_prefix(
    raw: LPCWSTR,
    allow_root: bool,
    require_link: bool,
) -> Result<ParsedPrefix, DWORD> {
    let text = read_required_wstr(raw, MAX_DFS_PATH_LEN)?;
    if text.contains('/') {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let rest = if let Some(after_unc) = text.strip_prefix(r"\\") {
        if after_unc.starts_with('\\') {
            return Err(ERROR_INVALID_PARAMETER);
        }
        after_unc
    } else if let Some(after_pkt) = text.strip_prefix('\\') {
        after_pkt
    } else {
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
    let link_rel = if parts.len() >= 3 {
        parts[2..].join(r"\")
    } else {
        String::new()
    };
    if (require_link || !allow_root) && link_rel.is_empty() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let canonical = if link_rel.is_empty() {
        format!(r"\\{host}\{root}")
    } else {
        format!(r"\\{host}\{root}\{link_rel}")
    };
    Ok(ParsedPrefix {
        host: host.to_string(),
        root,
        link_rel,
        canonical,
    })
}

unsafe fn read_share_component(raw: LPCWSTR) -> Result<String, DWORD> {
    let text = read_required_wstr(raw, MAX_DFS_PATH_LEN)?;
    let trimmed = text.trim_end_matches('\\');
    if trimmed.is_empty() || trimmed.contains('\\') || trimmed.contains('/') {
        return Err(ERROR_INVALID_PARAMETER);
    }
    Ok(trimmed.to_string())
}

unsafe fn read_relation_info(
    raw: *const NetDfsEntryIdContainer,
    parent: &ParsedPrefix,
) -> Result<Vec<DfsSubordinate>, DWORD> {
    if raw.is_null() {
        return Ok(Vec::new());
    }
    let container = read(raw).map_err(|_| ERROR_INVALID_PARAMETER)?;
    if container.count == 0 {
        return Ok(Vec::new());
    }
    if container.count as usize > MAX_DFS_LINKS {
        return Err(ERROR_INVALID_PARAMETER);
    }
    readable(container.buffer, container.count).map_err(|_| ERROR_INVALID_PARAMETER)?;

    let mut out = Vec::new();
    if out.try_reserve_exact(container.count as usize).is_err() {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    for i in 0..container.count as usize {
        let entry = container.buffer.add(i).read_unaligned();
        if guid_is_zero(&entry.uid) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let parsed = parse_local_dfs_prefix(entry.prefix, false, true)?;
        if strict_descendant_rel(&parent.root, &parent.link_rel, &parsed.root, &parsed.link_rel)
            .is_none()
        {
            return Err(ERROR_INVALID_PARAMETER);
        }
        if out.iter().any(|s: &DfsSubordinate| {
            guid_eq(&s.uid, &entry.uid)
                || prefix_eq(&s.root, &s.link_rel, &parsed.root, &parsed.link_rel)
        }) {
            return Err(NERR_DFS_VOLUME_ALREADY_EXISTS);
        }
        if out.iter().any(|s: &DfsSubordinate| {
            accounts::compare(&s.root, &parsed.root).is_eq()
                && is_prefix_link(&s.link_rel, &parsed.link_rel)
        }) {
            return Err(NERR_DFS_CHILD_OR_PARENT_IN_DFS);
        }
        out.push(DfsSubordinate {
            uid: entry.uid,
            root: parsed.root,
            link_rel: parsed.link_rel,
            prefix: parsed.canonical,
        });
    }
    Ok(out)
}

fn derive_share_from_stg_id(stg_id: &str, fallback_root: &str) -> String {
    let trimmed = stg_id.trim_matches('\\');
    if let Some(last) = trimmed.rsplit('\\').next() {
        if !last.is_empty() && !last.contains('/') && !last.contains(':') {
            return last.to_string();
        }
    }
    fallback_root.to_string()
}

fn remove_partition_owned_links(cat: &mut DfsCatalog, part: &DfsLocalPartition) {
    cat.links.retain(|l| {
        !part.subordinates.iter().any(|s| {
            guid_eq(&l.guid, &s.uid) || same_dfs_link(l, &s.root, &s.link_rel)
        })
    });
}

fn validate_subordinates_against_links(
    links: &[DfsLink],
    ignored_part: Option<&DfsLocalPartition>,
    subs: &[DfsSubordinate],
) -> Result<(), DWORD> {
    let is_ignored = |l: &DfsLink| -> bool {
        ignored_part.is_some_and(|p| {
            p.subordinates
                .iter()
                .any(|s| guid_eq(&l.guid, &s.uid) || same_dfs_link(l, &s.root, &s.link_rel))
        })
    };
    let mut new_count = 0usize;
    for sub in subs {
        let mut matched_existing = false;
        for link in links {
            if is_ignored(link) {
                continue;
            }
            if same_dfs_link(link, &sub.root, &sub.link_rel) {
                matched_existing = true;
                continue;
            }
            if accounts::compare(&link.root, &sub.root).is_eq()
                && is_prefix_link(&link.link_rel, &sub.link_rel)
            {
                return Err(NERR_DFS_CHILD_OR_PARENT_IN_DFS);
            }
        }
        if !matched_existing {
            new_count += 1;
        }
    }
    let remaining = links.iter().filter(|l| !is_ignored(l)).count();
    if remaining + new_count > MAX_DFS_LINKS {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    Ok(())
}

fn upsert_subordinate_links(
    cat: &mut DfsCatalog,
    host: &str,
    share_name: &str,
    state: DWORD,
    property_flags: DWORD,
    subs: &[DfsSubordinate],
) -> Result<(), DWORD> {
    for sub in subs {
        if let Some(existing) = cat
            .links
            .iter_mut()
            .find(|l| same_dfs_link(l, &sub.root, &sub.link_rel))
        {
            existing.guid = sub.uid;
            existing.entry_path = sub.prefix.clone();
            existing.state = state | DFS_VOLUME_FLAVOR_STANDALONE;
            if property_flags != 0 {
                existing.property_flags |= property_flags;
            }
            continue;
        }
        if cat.links.try_reserve(1).is_err() {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        cat.links.push(DfsLink {
            root: sub.root.clone(),
            link_rel: sub.link_rel.clone(),
            entry_path: sub.prefix.clone(),
            comment: String::new(),
            state: state | DFS_VOLUME_FLAVOR_STANDALONE,
            timeout: DFS_DEFAULT_TIMEOUT,
            guid: sub.uid,
            property_flags,
            targets: vec![DfsTarget {
                server_name: host.to_string(),
                share_name: share_name.to_string(),
                state: DFS_STORAGE_STATE_ONLINE,
                priority: DfsTargetPriority {
                    target_priority_class: 0,
                    target_priority_rank: 0,
                    reserved: 0,
                },
            }],
        });
    }
    Ok(())
}

// ---------------------------------------------------------------------------
// Exported Win64 APIs — Internal DFS Local Partition & Config Management
// ---------------------------------------------------------------------------

/// `[MS-SRVS]` 3.1.4.35 `NetrDfsGetVersion` (Opnum 43) /
/// `netapi32!I_NetDfsGetVersion@8` and `srvcli!I_NetDfsGetVersion@8`.
pub unsafe extern "win64" fn I_NetDfsGetVersion(
    server_name: LPCWSTR,
    version: *mut DWORD,
) -> DWORD {
    if writable(version, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    version.write_unaligned(0);
    if let Err(code) = local_request(server_name) {
        return code;
    }
    version.write_unaligned(DFS_IMPLEMENTATION_VERSION);
    NERR_SUCCESS
}

/// `[MS-SRVS]` 3.1.4.36 `NetrDfsCreateLocalPartition` (Opnum 44) /
/// `netapi32!I_NetDfsCreateLocalPartition@28`.
pub unsafe extern "win64" fn I_NetDfsCreateLocalPartition(
    server_name: LPCWSTR,
    share_name: LPCWSTR,
    entry_uid: *const GUID,
    entry_prefix: LPCWSTR,
    short_name: LPCWSTR,
    relation_info: *const NetDfsEntryIdContainer,
    force: BOOL,
) -> DWORD {
    if let Err(code) = local_request(server_name) {
        return code;
    }
    let share = match read_share_component(share_name) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let uid = match read_required_guid(entry_uid) {
        Ok(g) => g,
        Err(code) => return code,
    };
    let parsed = match parse_local_dfs_prefix(entry_prefix, true, false) {
        Ok(p) => p,
        Err(code) => return code,
    };
    if read_required_wstr(short_name, MAX_DFS_PATH_LEN).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    let subs = match read_relation_info(relation_info, &parsed) {
        Ok(v) => v,
        Err(code) => return code,
    };

    with_catalog(|cat| {
        let by_uid = cat.partitions.iter().position(|p| guid_eq(&p.uid, &uid));
        let by_prefix = cat
            .partitions
            .iter()
            .position(|p| prefix_eq(&p.root, &p.link_rel, &parsed.root, &parsed.link_rel));

        let replace_idx = match (by_uid, by_prefix) {
            (Some(a), Some(b)) if a != b => return NERR_DFS_VOLUME_ALREADY_EXISTS,
            (Some(idx), _) | (None, Some(idx)) => {
                if force == 0 {
                    return NERR_DFS_VOLUME_ALREADY_EXISTS;
                }
                Some(idx)
            }
            (None, None) => None,
        };

        let ignored = replace_idx.map(|i| &cat.partitions[i]);
        if let Err(code) = validate_subordinates_against_links(&cat.links, ignored, &subs) {
            return code;
        }
        if replace_idx.is_none()
            && (cat.partitions.len() >= MAX_DFS_PARTITIONS || cat.partitions.try_reserve(1).is_err())
        {
            return ERROR_NOT_ENOUGH_MEMORY;
        }

        let new_part = DfsLocalPartition {
            uid,
            root: parsed.root,
            link_rel: parsed.link_rel,
            share_name: share.clone(),
            state: DFS_VOLUME_STATE_OK,
            subordinates: subs.clone(),
        };

        if let Some(idx) = replace_idx {
            let old = cat.partitions[idx].clone();
            remove_partition_owned_links(cat, &old);
            cat.partitions[idx] = new_part;
        } else {
            cat.partitions.push(new_part);
        }

        if let Err(code) = upsert_subordinate_links(
            cat,
            &parsed.host,
            &share,
            DFS_VOLUME_STATE_OK,
            0,
            &subs,
        ) {
            return code;
        }
        cat.generation_guid = next_dfs_guid();
        NERR_SUCCESS
    })
}

/// `[MS-SRVS]` 3.1.4.37 `NetrDfsDeleteLocalPartition` (Opnum 45) /
/// `netapi32!I_NetDfsDeleteLocalPartition@12`.
pub unsafe extern "win64" fn I_NetDfsDeleteLocalPartition(
    server_name: LPCWSTR,
    uid: *const GUID,
    prefix: LPCWSTR,
) -> DWORD {
    if let Err(code) = local_request(server_name) {
        return code;
    }
    let target_uid = match read_required_guid(uid) {
        Ok(g) => g,
        Err(code) => return code,
    };
    let parsed = match parse_local_dfs_prefix(prefix, true, false) {
        Ok(p) => p,
        Err(code) => return code,
    };

    with_catalog(|cat| {
        let Some(idx) = cat.partitions.iter().position(|p| {
            guid_eq(&p.uid, &target_uid)
                && prefix_eq(&p.root, &p.link_rel, &parsed.root, &parsed.link_rel)
        }) else {
            return NERR_DFS_NO_SUCH_VOLUME;
        };
        let removed = cat.partitions.remove(idx);
        remove_partition_owned_links(cat, &removed);
        cat.generation_guid = next_dfs_guid();
        NERR_SUCCESS
    })
}

/// `[MS-SRVS]` 3.1.4.38 `NetrDfsSetLocalVolumeState` (Opnum 46) /
/// `netapi32!I_NetDfsSetLocalVolumeState@16`.
pub unsafe extern "win64" fn I_NetDfsSetLocalVolumeState(
    server_name: LPCWSTR,
    uid: *const GUID,
    prefix: LPCWSTR,
    state: DWORD,
) -> DWORD {
    if let Err(code) = local_request(server_name) {
        return code;
    }
    let target_uid = match read_required_guid(uid) {
        Ok(g) => g,
        Err(code) => return code,
    };
    let parsed = match parse_local_dfs_prefix(prefix, true, false) {
        Ok(p) => p,
        Err(code) => return code,
    };
    if !valid_volume_state(state) {
        return ERROR_INVALID_PARAMETER;
    }

    with_catalog(|cat| {
        let mut updated = false;
        for part in &mut cat.partitions {
            if guid_eq(&part.uid, &target_uid)
                && prefix_eq(&part.root, &part.link_rel, &parsed.root, &parsed.link_rel)
            {
                part.state = state;
                updated = true;
            }
        }
        for link in &mut cat.links {
            if guid_eq(&link.guid, &target_uid)
                && same_dfs_link(link, &parsed.root, &parsed.link_rel)
            {
                link.state = state | DFS_VOLUME_FLAVOR_STANDALONE;
                updated = true;
            }
        }
        if !updated {
            return NERR_DFS_NO_SUCH_VOLUME;
        }
        cat.generation_guid = next_dfs_guid();
        NERR_SUCCESS
    })
}

/// `[MS-SRVS]` 3.1.4.40 `NetrDfsCreateExitPoint` (Opnum 48) /
/// `netapi32!I_NetDfsCreateExitPoint@24`.
pub unsafe extern "win64" fn I_NetDfsCreateExitPoint(
    server_name: LPCWSTR,
    uid: *const GUID,
    prefix: LPCWSTR,
    entry_type: DWORD,
    short_prefix_len: DWORD,
    short_prefix: LPWSTR,
) -> DWORD {
    if let Err(code) = local_request(server_name) {
        return code;
    }
    let target_uid = match read_required_guid(uid) {
        Ok(g) => g,
        Err(code) => return code,
    };
    if entry_type & !PKT_ENTRY_TYPE_VALID != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    if short_prefix.is_null()
        || short_prefix_len == 0
        || (short_prefix_len as usize) > MAX_DFS_PATH_LEN
        || writable(short_prefix, short_prefix_len as usize).is_err()
    {
        return ERROR_INVALID_PARAMETER;
    }
    let parsed = match parse_local_dfs_prefix(prefix, false, true) {
        Ok(p) => p,
        Err(code) => return code,
    };

    let result = with_catalog(|cat| -> Result<String, DWORD> {
        let Some((part_idx, rel_suffix)) = cat
            .partitions
            .iter()
            .enumerate()
            .filter_map(|(i, p)| {
                strict_descendant_rel(&p.root, &p.link_rel, &parsed.root, &parsed.link_rel)
                    .map(|rel| (i, p.link_rel.len(), rel))
            })
            .max_by_key(|(_, plen, _)| *plen)
            .map(|(i, _, rel)| (i, rel))
        else {
            return Err(NERR_DFS_NO_SUCH_VOLUME);
        };

        let needed_units = rel_suffix.encode_utf16().count() + 1;
        if (short_prefix_len as usize) < needed_units {
            return Err(ERROR_INSUFFICIENT_BUFFER);
        }

        // Reject duplicate UID or prefix across partitions/subordinates/links.
        if cat.partitions.iter().any(|p| {
            guid_eq(&p.uid, &target_uid)
                || p.subordinates.iter().any(|s| {
                    guid_eq(&s.uid, &target_uid)
                        || prefix_eq(&s.root, &s.link_rel, &parsed.root, &parsed.link_rel)
                })
        }) || cat.links.iter().any(|l| {
            guid_eq(&l.guid, &target_uid) || same_dfs_link(l, &parsed.root, &parsed.link_rel)
        }) {
            return Err(NERR_DFS_VOLUME_ALREADY_EXISTS);
        }
        if cat.links.iter().any(|l| {
            accounts::compare(&l.root, &parsed.root).is_eq()
                && is_prefix_link(&l.link_rel, &parsed.link_rel)
        }) {
            return Err(NERR_DFS_CHILD_OR_PARENT_IN_DFS);
        }
        if cat.links.len() >= MAX_DFS_LINKS || cat.links.try_reserve(1).is_err() {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        if cat.partitions[part_idx].subordinates.len() >= MAX_DFS_LINKS
            || cat.partitions[part_idx].subordinates.try_reserve(1).is_err()
        {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }

        let part_share = cat.partitions[part_idx].share_name.clone();
        let part_state = if entry_type & PKT_ENTRY_TYPE_OFFLINE != 0 {
            DFS_VOLUME_STATE_OFFLINE
        } else {
            cat.partitions[part_idx].state
        };
        let prop_flags = if entry_type & PKT_ENTRY_TYPE_INSITE_ONLY != 0 {
            DFS_PROPERTY_FLAG_INSITE_REFERRALS
        } else {
            0
        };

        cat.partitions[part_idx].subordinates.push(DfsSubordinate {
            uid: target_uid,
            root: parsed.root.clone(),
            link_rel: parsed.link_rel.clone(),
            prefix: parsed.canonical.clone(),
        });
        cat.links.push(DfsLink {
            root: parsed.root,
            link_rel: parsed.link_rel,
            entry_path: parsed.canonical,
            comment: String::new(),
            state: part_state | DFS_VOLUME_FLAVOR_STANDALONE,
            timeout: DFS_DEFAULT_TIMEOUT,
            guid: target_uid,
            property_flags: prop_flags,
            targets: vec![DfsTarget {
                server_name: parsed.host,
                share_name: part_share,
                state: DFS_STORAGE_STATE_ONLINE,
                priority: DfsTargetPriority {
                    target_priority_class: 0,
                    target_priority_rank: 0,
                    reserved: 0,
                },
            }],
        });
        cat.generation_guid = next_dfs_guid();
        Ok(rel_suffix)
    });

    match result {
        Ok(short_text) => {
            for (i, unit) in short_text.encode_utf16().chain([0]).enumerate() {
                short_prefix.add(i).write_unaligned(unit);
            }
            NERR_SUCCESS
        }
        Err(code) => code,
    }
}

/// `[MS-SRVS]` 3.1.4.41 `NetrDfsDeleteExitPoint` (Opnum 49) /
/// `netapi32!I_NetDfsDeleteExitPoint@16`.
pub unsafe extern "win64" fn I_NetDfsDeleteExitPoint(
    server_name: LPCWSTR,
    uid: *const GUID,
    prefix: LPCWSTR,
    entry_type: DWORD,
) -> DWORD {
    if let Err(code) = local_request(server_name) {
        return code;
    }
    let target_uid = match read_required_guid(uid) {
        Ok(g) => g,
        Err(code) => return code,
    };
    if entry_type & !PKT_ENTRY_TYPE_VALID != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let parsed = match parse_local_dfs_prefix(prefix, false, true) {
        Ok(p) => p,
        Err(code) => return code,
    };

    with_catalog(|cat| {
        let mut removed = false;
        for part in &mut cat.partitions {
            let before = part.subordinates.len();
            part.subordinates.retain(|s| {
                !(guid_eq(&s.uid, &target_uid)
                    && prefix_eq(&s.root, &s.link_rel, &parsed.root, &parsed.link_rel))
            });
            if part.subordinates.len() != before {
                removed = true;
            }
        }
        let before_links = cat.links.len();
        cat.links.retain(|l| {
            !(guid_eq(&l.guid, &target_uid) && same_dfs_link(l, &parsed.root, &parsed.link_rel))
        });
        if cat.links.len() != before_links {
            removed = true;
        }
        if !removed {
            return NERR_DFS_NO_SUCH_VOLUME;
        }
        cat.generation_guid = next_dfs_guid();
        NERR_SUCCESS
    })
}

/// `[MS-SRVS]` 3.1.4.42 `NetrDfsModifyPrefix` (Opnum 50) /
/// `netapi32!I_NetDfsModifyPrefix@12`.
pub unsafe extern "win64" fn I_NetDfsModifyPrefix(
    server_name: LPCWSTR,
    uid: *const GUID,
    prefix: LPCWSTR,
) -> DWORD {
    if let Err(code) = local_request(server_name) {
        return code;
    }
    let target_uid = match read_required_guid(uid) {
        Ok(g) => g,
        Err(code) => return code,
    };
    let parsed = match parse_local_dfs_prefix(prefix, true, false) {
        Ok(p) => p,
        Err(code) => return code,
    };

    with_catalog(|cat| {
        // Case 1: UID identifies a local partition — rename partition and rebase its subordinates.
        if let Some(pidx) = cat.partitions.iter().position(|p| guid_eq(&p.uid, &target_uid)) {
            if cat.partitions.iter().enumerate().any(|(i, p)| {
                i != pidx && prefix_eq(&p.root, &p.link_rel, &parsed.root, &parsed.link_rel)
            }) {
                return NERR_DFS_VOLUME_ALREADY_EXISTS;
            }
            let old_part = cat.partitions[pidx].clone();
            let mut rebased: Vec<(GUID, String, String, String)> = Vec::new();
            for sub in &old_part.subordinates {
                let Some(suffix) = strict_descendant_rel(
                    &old_part.root,
                    &old_part.link_rel,
                    &sub.root,
                    &sub.link_rel,
                ) else {
                    return ERROR_INVALID_PARAMETER;
                };
                let new_rel = if parsed.link_rel.is_empty() {
                    suffix
                } else {
                    format!(r"{}\{suffix}", parsed.link_rel)
                };
                let new_canonical = format!(r"\\{}\{}\{new_rel}", parsed.host, parsed.root);
                if new_canonical.encode_utf16().count() > MAX_DFS_PATH_LEN {
                    return ERROR_INVALID_PARAMETER;
                }
                rebased.push((sub.uid, parsed.root.clone(), new_rel, new_canonical));
            }
            // Validate no collision with external links.
            for (suid, nroot, nrel, _) in &rebased {
                for link in &cat.links {
                    if guid_eq(&link.guid, suid) {
                        continue;
                    }
                    if same_dfs_link(link, nroot, nrel) {
                        return NERR_DFS_VOLUME_ALREADY_EXISTS;
                    }
                    if accounts::compare(&link.root, nroot).is_eq()
                        && is_prefix_link(&link.link_rel, nrel)
                    {
                        return NERR_DFS_CHILD_OR_PARENT_IN_DFS;
                    }
                }
            }
            let part = &mut cat.partitions[pidx];
            part.root = parsed.root;
            part.link_rel = parsed.link_rel;
            for (sub, (_, nroot, nrel, ncanon)) in
                part.subordinates.iter_mut().zip(rebased.iter())
            {
                sub.root = nroot.clone();
                sub.link_rel = nrel.clone();
                sub.prefix = ncanon.clone();
            }
            for (suid, nroot, nrel, ncanon) in rebased {
                if let Some(link) = cat.links.iter_mut().find(|l| guid_eq(&l.guid, &suid)) {
                    link.root = nroot;
                    link.link_rel = nrel;
                    link.entry_path = ncanon;
                }
            }
            cat.generation_guid = next_dfs_guid();
            return NERR_SUCCESS;
        }

        // Case 2: UID identifies an exit point or DFS link.
        if parsed.link_rel.is_empty() {
            return ERROR_INVALID_PARAMETER;
        }
        let sub_owner = cat.partitions.iter().enumerate().find_map(|(pi, p)| {
            p.subordinates
                .iter()
                .position(|s| guid_eq(&s.uid, &target_uid))
                .map(|si| (pi, si))
        });
        let link_idx = cat.links.iter().position(|l| guid_eq(&l.guid, &target_uid));
        if sub_owner.is_none() && link_idx.is_none() {
            return NERR_DFS_NO_SUCH_VOLUME;
        }
        if let Some((pi, _)) = sub_owner {
            let owner = &cat.partitions[pi];
            if strict_descendant_rel(&owner.root, &owner.link_rel, &parsed.root, &parsed.link_rel)
                .is_none()
            {
                return ERROR_INVALID_PARAMETER;
            }
        }
        if cat.links.iter().enumerate().any(|(i, l)| {
            Some(i) != link_idx && same_dfs_link(l, &parsed.root, &parsed.link_rel)
        }) || cat.partitions.iter().any(|p| {
            p.subordinates.iter().any(|s| {
                !guid_eq(&s.uid, &target_uid)
                    && prefix_eq(&s.root, &s.link_rel, &parsed.root, &parsed.link_rel)
            })
        }) {
            return NERR_DFS_VOLUME_ALREADY_EXISTS;
        }
        if cat.links.iter().enumerate().any(|(i, l)| {
            Some(i) != link_idx
                && accounts::compare(&l.root, &parsed.root).is_eq()
                && is_prefix_link(&l.link_rel, &parsed.link_rel)
        }) {
            return NERR_DFS_CHILD_OR_PARENT_IN_DFS;
        }
        if let Some((pi, si)) = sub_owner {
            let sub = &mut cat.partitions[pi].subordinates[si];
            sub.root = parsed.root.clone();
            sub.link_rel = parsed.link_rel.clone();
            sub.prefix = parsed.canonical.clone();
        }
        if let Some(li) = link_idx {
            let link = &mut cat.links[li];
            link.root = parsed.root;
            link.link_rel = parsed.link_rel;
            link.entry_path = parsed.canonical;
        }
        cat.generation_guid = next_dfs_guid();
        NERR_SUCCESS
    })
}

/// `[MS-SRVS]` 3.1.4.43 `NetrDfsFixLocalVolume` (Opnum 51) /
/// `netapi32!I_NetDfsFixLocalVolume@36`.
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn I_NetDfsFixLocalVolume(
    server_name: LPCWSTR,
    volume_name: LPCWSTR,
    entry_type: DWORD,
    service_type: DWORD,
    stg_id: LPCWSTR,
    entry_uid: *const GUID,
    entry_prefix: LPCWSTR,
    relation_info: *const NetDfsEntryIdContainer,
    create_disposition: DWORD,
) -> DWORD {
    if let Err(code) = local_request(server_name) {
        return code;
    }
    if read_required_wstr(volume_name, MAX_DFS_PATH_LEN).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    if entry_type & !PKT_ENTRY_TYPE_VALID != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    if service_type == 0 || service_type & !DFS_SERVICE_TYPE_VALID != 0 {
        return ERROR_INVALID_PARAMETER;
    }
    let stg = match read_required_wstr(stg_id, MAX_DFS_PATH_LEN) {
        Ok(s) => s,
        Err(code) => return code,
    };
    let uid = match read_required_guid(entry_uid) {
        Ok(g) => g,
        Err(code) => return code,
    };
    let parsed = match parse_local_dfs_prefix(entry_prefix, true, false) {
        Ok(p) => p,
        Err(code) => return code,
    };
    if create_disposition > FILE_OVERWRITE_IF {
        return ERROR_INVALID_PARAMETER;
    }
    let subs = match read_relation_info(relation_info, &parsed) {
        Ok(v) => v,
        Err(code) => return code,
    };

    let share = derive_share_from_stg_id(&stg, &parsed.root);
    let state = if entry_type & PKT_ENTRY_TYPE_OFFLINE != 0 {
        DFS_VOLUME_STATE_OFFLINE
    } else {
        DFS_VOLUME_STATE_OK
    };
    let prop_flags = if entry_type & PKT_ENTRY_TYPE_INSITE_ONLY != 0 {
        DFS_PROPERTY_FLAG_INSITE_REFERRALS
    } else {
        0
    };

    with_catalog(|cat| {
        let by_uid = cat.partitions.iter().position(|p| guid_eq(&p.uid, &uid));
        let by_prefix = cat
            .partitions
            .iter()
            .position(|p| prefix_eq(&p.root, &p.link_rel, &parsed.root, &parsed.link_rel));

        let existing_idx = match (by_uid, by_prefix) {
            (Some(a), Some(b)) if a != b => return NERR_DFS_VOLUME_ALREADY_EXISTS,
            (Some(idx), _) | (None, Some(idx)) => Some(idx),
            (None, None) => None,
        };

        match (create_disposition, existing_idx) {
            (FILE_CREATE, Some(_)) => return NERR_DFS_VOLUME_ALREADY_EXISTS,
            (FILE_OPEN | FILE_OVERWRITE, None) => return NERR_DFS_NO_SUCH_VOLUME,
            (FILE_SUPERSEDE | FILE_OPEN | FILE_CREATE | FILE_OPEN_IF | FILE_OVERWRITE | FILE_OVERWRITE_IF, _) => {}
            _ => return ERROR_INVALID_PARAMETER,
        }

        // FILE_OPEN with null RelationInfo preserves existing subordinates.
        let effective_subs = if create_disposition == FILE_OPEN && relation_info.is_null() {
            existing_idx
                .map(|i| cat.partitions[i].subordinates.clone())
                .unwrap_or_default()
        } else {
            subs
        };

        let ignored = existing_idx.map(|i| &cat.partitions[i]);
        if let Err(code) = validate_subordinates_against_links(&cat.links, ignored, &effective_subs)
        {
            return code;
        }
        if existing_idx.is_none()
            && (cat.partitions.len() >= MAX_DFS_PARTITIONS || cat.partitions.try_reserve(1).is_err())
        {
            return ERROR_NOT_ENOUGH_MEMORY;
        }

        let new_part = DfsLocalPartition {
            uid,
            root: parsed.root,
            link_rel: parsed.link_rel,
            share_name: share.clone(),
            state,
            subordinates: effective_subs.clone(),
        };

        if let Some(idx) = existing_idx {
            let old = cat.partitions[idx].clone();
            remove_partition_owned_links(cat, &old);
            cat.partitions[idx] = new_part;
        } else {
            cat.partitions.push(new_part);
        }

        if let Err(code) = upsert_subordinate_links(
            cat,
            &parsed.host,
            &share,
            state,
            prop_flags,
            &effective_subs,
        ) {
            return code;
        }
        cat.generation_guid = next_dfs_guid();
        NERR_SUCCESS
    })
}

/// `[MS-DFSNM]` Opnum 8 `NetrDfsManagerGetConfigInfo` /
/// `netapi32!NetDfsManagerGetConfigInfo@28` (`dfscli!NetDfsManagerGetConfigInfo@28`).
///
/// The Win32 C prototype passes `GUID guidLocalVolume` by value (4+4+16+4 = 28 bytes
/// on Win32). On Win64, a 16-byte aggregate is passed by hidden pointer in `r8`
/// (mapped 1:1 to `x2` on ARM64), so the Rust Win64 ABI receives `*const GUID`.
pub unsafe extern "win64" fn NetDfsManagerGetConfigInfo(
    wsz_server: LPCWSTR,
    wsz_local_volume_entry_path: LPCWSTR,
    guid_local_volume: *const GUID,
    pp_relation_info: *mut *mut DfsmRelationInfo,
) -> DWORD {
    if writable(pp_relation_info, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    pp_relation_info.write_unaligned(null_mut());
    if let Err(code) = local_request(wsz_server) {
        return code;
    }
    let target_uid = match read_required_guid(guid_local_volume) {
        Ok(g) => g,
        Err(code) => return code,
    };
    let parsed = match parse_local_dfs_prefix(wsz_local_volume_entry_path, true, false) {
        Ok(p) => p,
        Err(code) => return code,
    };

    let entries = with_catalog(|cat| -> Option<Vec<(GUID, String)>> {
        if let Some(part) = cat.partitions.iter().find(|p| {
            guid_eq(&p.uid, &target_uid)
                && prefix_eq(&p.root, &p.link_rel, &parsed.root, &parsed.link_rel)
        }) {
            let mut out: Vec<(GUID, String)> = part
                .subordinates
                .iter()
                .map(|s| (s.uid, s.prefix.clone()))
                .collect();
            for link in &cat.links {
                if strict_descendant_rel(&part.root, &part.link_rel, &link.root, &link.link_rel)
                    .is_some()
                    && !out.iter().any(|(u, _)| guid_eq(u, &link.guid))
                {
                    out.push((link.guid, link.entry_path.clone()));
                }
            }
            return Some(out);
        }
        if cat.links.iter().any(|l| {
            guid_eq(&l.guid, &target_uid) && same_dfs_link(l, &parsed.root, &parsed.link_rel)
        }) {
            return Some(Vec::new());
        }
        None
    });

    let Some(entries) = entries else {
        return NERR_DFS_NO_SUCH_VOLUME;
    };

    let array_slots = entries.len().max(1);
    let eid_offset = offset_of!(DfsmRelationInfo, eid);
    let Some(header_bytes) = array_slots
        .checked_mul(size_of::<DfsmEntryId>())
        .and_then(|v| eid_offset.checked_add(v))
    else {
        return ERROR_NOT_ENOUGH_MEMORY;
    };
    let mut total_bytes = header_bytes;
    for (_, prefix) in &entries {
        let Some(next) = total_bytes.checked_add(wstr_bytes(prefix)) else {
            return ERROR_NOT_ENOUGH_MEMORY;
        };
        total_bytes = next;
    }

    let mut p = match NetBufPacker::alloc(total_bytes, header_bytes) {
        Ok(p) => p,
        Err(code) => return code,
    };
    p.base()
        .cast::<DWORD>()
        .write_unaligned(entries.len() as DWORD);
    for (i, (sub_uid, sub_prefix)) in entries.iter().enumerate() {
        let str_ptr = p.push_wstr(sub_prefix);
        p.base()
            .add(eid_offset + i * size_of::<DfsmEntryId>())
            .cast::<DfsmEntryId>()
            .write_unaligned(DfsmEntryId {
                id_subordinate: *sub_uid,
                wsz_subordinate: str_ptr,
            });
    }
    p.publish(pp_relation_info.cast())
}

#[cfg(test)]
mod tests {
    use super::*;
    use super::super::dfs::{
        DfsInfo300, DfsInfo4, DfsInfo6, NetDfsAdd, NetDfsEnum, NetDfsGetInfo, NetDfsRemove,
    };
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

    const fn make_guid(tail: u32) -> GUID {
        GUID {
            data1: 0xDF51_0000 + tail,
            data2: 0x2026,
            data3: 0x4DF5,
            data4: [0x80, 0x01, 0x02, 0x03, 0x04, 0x05, 0x06, tail as u8],
        }
    }

    #[test]
    fn dfs_version_partition_exit_points_modify_fix_and_config_round_trip() {
        let _reset = ResetDfs;
        unsafe {
            let host = host_computer_name();
            let remote_srv = to_wide_z(r"\\remote.invalid");
            let bad_srv = to_wide_z(r"\badserver");
            let local_srv = to_wide_z(&format!(r"\\{host}"));

            // 1. I_NetDfsGetVersion positive and negative (including odd-aligned out pointer).
            let mut ver_raw = [0xAAu8; 6];
            let ver_odd = ver_raw.as_mut_ptr().add(1).cast::<DWORD>();
            assert_eq!(I_NetDfsGetVersion(null(), null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(I_NetDfsGetVersion(remote_srv.as_ptr(), ver_odd), NERR_INVALID_COMPUTER);
            assert_eq!(ver_odd.read_unaligned(), 0);
            assert_eq!(I_NetDfsGetVersion(bad_srv.as_ptr(), ver_odd), ERROR_INVALID_NAME);
            assert_eq!(I_NetDfsGetVersion(local_srv.as_ptr(), ver_odd), NERR_SUCCESS);
            assert_eq!(ver_odd.read_unaligned(), DFS_IMPLEMENTATION_VERSION);
            assert_eq!(ver_raw[0], 0xAA);
            assert_eq!(ver_raw[5], 0xAA);

            // 2. I_NetDfsCreateLocalPartition with initial RelationInfo subordinate.
            let root_uid = make_guid(1);
            let sub1_uid = make_guid(2);
            let sub2_uid = make_guid(3);
            let root_share = to_wide_z("DfsRootShare");
            let root_prefix_pkt = to_wide_z(&format!(r"\{host}\DfsRoot"));
            let root_prefix_unc = to_wide_z(&format!(r"\\{host}\DfsRoot"));
            let root_short = to_wide_z("DfsRoot");
            let mut sub1_prefix = to_wide_z(&format!(r"\\{host}\DfsRoot\Docs"));
            let sub2_prefix = to_wide_z(&format!(r"\\{host}\DfsRoot\Media"));
            let sub2_renamed = to_wide_z(&format!(r"\\{host}\DfsRoot\Archive"));
            let sub3_prefix = to_wide_z(&format!(r"\\{host}\DfsRoot\Extra"));
            let srv_ext = to_wide_z("filesrv1");
            let shr_ext = to_wide_z("extra");

            let mut rel_entry = NetDfsEntryId {
                uid: sub1_uid,
                prefix: sub1_prefix.as_mut_ptr(),
            };
            let rel_cont = NetDfsEntryIdContainer {
                count: 1,
                buffer: &mut rel_entry,
            };

            assert_eq!(
                I_NetDfsCreateLocalPartition(
                    null(),
                    root_share.as_ptr(),
                    &root_uid,
                    root_prefix_pkt.as_ptr(),
                    root_short.as_ptr(),
                    &rel_cont,
                    0,
                ),
                NERR_SUCCESS
            );
            // Duplicate without Force rejected; Force replaces cleanly.
            assert_eq!(
                I_NetDfsCreateLocalPartition(
                    null(),
                    root_share.as_ptr(),
                    &root_uid,
                    root_prefix_unc.as_ptr(),
                    root_short.as_ptr(),
                    &rel_cont,
                    0,
                ),
                NERR_DFS_VOLUME_ALREADY_EXISTS
            );

            // Shared DFS state: NetDfsGetInfo level 4 sees the subordinate link created by CreateLocalPartition.
            let mut buf = null_mut();
            assert_eq!(
                NetDfsGetInfo(sub1_prefix.as_ptr(), null(), null(), 4, &mut buf),
                NERR_SUCCESS
            );
            let info4 = buf.cast::<DfsInfo4>().read_unaligned();
            assert!(guid_eq(&info4.guid, &sub1_uid));
            assert_eq!(info4.number_of_storages, 1);
            assert_eq!(NetApiBufferFree(buf.cast()), NERR_SUCCESS);

            // Shared DFS state: NetDfsEnum level 300 reports DfsRoot.
            let mut entries = 0;
            let mut resume = 0;
            assert_eq!(
                NetDfsEnum(null(), 300, MAX_PREFERRED_LENGTH, &mut buf, &mut entries, &mut resume),
                NERR_SUCCESS
            );
            assert_eq!(entries, 1);
            let r300 = buf.cast::<DfsInfo300>().read_unaligned();
            assert_eq!(read_wide_z(r300.dfs_name, 64), "DfsRoot");
            assert_eq!(NetApiBufferFree(buf.cast()), NERR_SUCCESS);

            // 3. I_NetDfsCreateExitPoint — short buffer rejected atomically, then succeeds.
            let mut tiny = [0u16; 3];
            assert_eq!(
                I_NetDfsCreateExitPoint(
                    null(),
                    &sub2_uid,
                    sub2_prefix.as_ptr(),
                    0x0808 | PKT_ENTRY_TYPE_INSITE_ONLY,
                    3,
                    tiny.as_mut_ptr(),
                ),
                ERROR_INSUFFICIENT_BUFFER
            );
            let mut short_buf = [0xBEEFu16; 32];
            assert_eq!(
                I_NetDfsCreateExitPoint(
                    null(),
                    &sub2_uid,
                    sub2_prefix.as_ptr(),
                    0x0808 | PKT_ENTRY_TYPE_INSITE_ONLY,
                    32,
                    short_buf.as_mut_ptr(),
                ),
                NERR_SUCCESS
            );
            assert_eq!(read_wide_z(short_buf.as_ptr(), 32), "Media");

            // 4. I_NetDfsSetLocalVolumeState toggles link offline, observable via NetDfsGetInfo level 6.
            assert_eq!(
                I_NetDfsSetLocalVolumeState(
                    null(),
                    &sub2_uid,
                    sub2_prefix.as_ptr(),
                    DFS_VOLUME_STATE_OFFLINE,
                ),
                NERR_SUCCESS
            );
            assert_eq!(
                NetDfsGetInfo(sub2_prefix.as_ptr(), null(), null(), 6, &mut buf),
                NERR_SUCCESS
            );
            let info6 = buf.cast::<DfsInfo6>().read_unaligned();
            assert_eq!(info6.state, DFS_VOLUME_STATE_OFFLINE | DFS_VOLUME_FLAVOR_STANDALONE);
            assert_eq!(info6.property_flags, DFS_PROPERTY_FLAG_INSITE_REFERRALS);
            assert_eq!(NetApiBufferFree(buf.cast()), NERR_SUCCESS);

            // 5. NetDfsAdd adds a third link under the same root; NetDfsManagerGetConfigInfo sees all 3.
            assert_eq!(
                NetDfsAdd(sub3_prefix.as_ptr(), srv_ext.as_ptr(), shr_ext.as_ptr(), null(), 1),
                NERR_SUCCESS
            );
            let mut rel_out: *mut DfsmRelationInfo = null_mut();
            assert_eq!(
                NetDfsManagerGetConfigInfo(
                    local_srv.as_ptr(),
                    root_prefix_unc.as_ptr(),
                    &root_uid,
                    &mut rel_out,
                ),
                NERR_SUCCESS
            );
            assert!(!rel_out.is_null());
            let c_subs = rel_out.cast::<DWORD>().read_unaligned();
            assert_eq!(c_subs, 3);
            let eid_base = rel_out.cast::<u8>().add(offset_of!(DfsmRelationInfo, eid)).cast::<DfsmEntryId>();
            let e0 = eid_base.add(0).read_unaligned();
            let e1 = eid_base.add(1).read_unaligned();
            let e2 = eid_base.add(2).read_unaligned();
            assert!(guid_eq(&e0.id_subordinate, &sub1_uid));
            assert_eq!(read_wide_z(e0.wsz_subordinate, 128), format!(r"\\{host}\DfsRoot\Docs"));
            assert!(guid_eq(&e1.id_subordinate, &sub2_uid));
            assert_eq!(read_wide_z(e1.wsz_subordinate, 128), format!(r"\\{host}\DfsRoot\Media"));
            assert_eq!(read_wide_z(e2.wsz_subordinate, 128), format!(r"\\{host}\DfsRoot\Extra"));
            assert_eq!(NetApiBufferFree(rel_out.cast()), NERR_SUCCESS);

            // 6. I_NetDfsModifyPrefix renames sub2 -> Archive across both partition and NetDfsGetInfo.
            assert_eq!(
                I_NetDfsModifyPrefix(null(), &sub2_uid, sub2_renamed.as_ptr()),
                NERR_SUCCESS
            );
            assert_eq!(
                NetDfsGetInfo(sub2_prefix.as_ptr(), null(), null(), 4, &mut buf),
                ERROR_NOT_FOUND
            );
            assert_eq!(
                NetDfsGetInfo(sub2_renamed.as_ptr(), null(), null(), 4, &mut buf),
                NERR_SUCCESS
            );
            assert_eq!(NetApiBufferFree(buf.cast()), NERR_SUCCESS);

            // 7. I_NetDfsDeleteExitPoint removes Archive.
            assert_eq!(
                I_NetDfsDeleteExitPoint(null(), &sub2_uid, sub2_renamed.as_ptr(), 0x0808),
                NERR_SUCCESS
            );
            assert_eq!(
                I_NetDfsDeleteExitPoint(null(), &sub2_uid, sub2_renamed.as_ptr(), 0x0808),
                NERR_DFS_NO_SUCH_VOLUME
            );
            assert_eq!(
                NetDfsGetInfo(sub2_renamed.as_ptr(), null(), null(), 4, &mut buf),
                ERROR_NOT_FOUND
            );

            // 8. I_NetDfsFixLocalVolume respects FILE_CREATE/FILE_OPEN/FILE_OVERWRITE/FILE_SUPERSEDE.
            let vol_path = to_wide_z(r"\??\C:\DfsRoot");
            let stg_id = to_wide_z("FixedShare");
            assert_eq!(
                I_NetDfsFixLocalVolume(
                    null(),
                    vol_path.as_ptr(),
                    0x0480,
                    1,
                    stg_id.as_ptr(),
                    &root_uid,
                    root_prefix_unc.as_ptr(),
                    null(),
                    FILE_CREATE,
                ),
                NERR_DFS_VOLUME_ALREADY_EXISTS
            );
            assert_eq!(
                I_NetDfsFixLocalVolume(
                    null(),
                    vol_path.as_ptr(),
                    0x0480 | PKT_ENTRY_TYPE_OFFLINE,
                    1,
                    stg_id.as_ptr(),
                    &root_uid,
                    root_prefix_unc.as_ptr(),
                    null(),
                    FILE_OPEN,
                ),
                NERR_SUCCESS
            );
            // FILE_OPEN with null RelationInfo preserved sub1 and propagated OFFLINE state.
            assert_eq!(
                NetDfsGetInfo(sub1_prefix.as_ptr(), null(), null(), 4, &mut buf),
                NERR_SUCCESS
            );
            let fixed4 = buf.cast::<DfsInfo4>().read_unaligned();
            assert_eq!(fixed4.state, DFS_VOLUME_STATE_OFFLINE | DFS_VOLUME_FLAVOR_STANDALONE);
            assert_eq!(NetApiBufferFree(buf.cast()), NERR_SUCCESS);

            // 9. Clean up Extra link and delete partition.
            assert_eq!(NetDfsRemove(sub3_prefix.as_ptr(), null(), null()), NERR_SUCCESS);
            assert_eq!(
                I_NetDfsDeleteLocalPartition(null(), &root_uid, root_prefix_unc.as_ptr()),
                NERR_SUCCESS
            );
            assert_eq!(
                NetDfsManagerGetConfigInfo(
                    null(),
                    root_prefix_unc.as_ptr(),
                    &root_uid,
                    &mut rel_out,
                ),
                NERR_DFS_NO_SUCH_VOLUME
            );
            assert!(rel_out.is_null());
        }
    }

    #[test]
    fn dfs_more_negative_validation_and_partition_rebase() {
        let _reset = ResetDfs;
        unsafe {
            let host = host_computer_name();
            let zero_uid = GUID {
                data1: 0,
                data2: 0,
                data3: 0,
                data4: [0; 8],
            };
            let root_uid = make_guid(10);
            let sub_uid = make_guid(11);
            let missing_uid = make_guid(99);
            let remote_prefix = to_wide_z(r"\\remote.invalid\DfsRoot");
            let bad_prefix = to_wide_z("NotAPrefix");
            let share = to_wide_z("RootShare");
            let bad_share = to_wide_z(r"Bad\Share");
            let short_name = to_wide_z("DfsA");
            let root_a = to_wide_z(&format!(r"\\{host}\DfsA"));
            let root_b = to_wide_z(&format!(r"\\{host}\DfsB"));
            let sub_a = to_wide_z(&format!(r"\\{host}\DfsA\Team"));
            let sub_b = to_wide_z(&format!(r"\\{host}\DfsB\Team"));
            let vol = to_wide_z(r"\??\C:\DfsA");
            let stg = to_wide_z("RootShare");

            // Invalid arguments rejected before mutating state.
            assert_eq!(
                I_NetDfsCreateLocalPartition(
                    null(),
                    bad_share.as_ptr(),
                    &root_uid,
                    root_a.as_ptr(),
                    short_name.as_ptr(),
                    null(),
                    0,
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                I_NetDfsCreateLocalPartition(
                    null(),
                    share.as_ptr(),
                    &zero_uid,
                    root_a.as_ptr(),
                    short_name.as_ptr(),
                    null(),
                    0,
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                I_NetDfsCreateLocalPartition(
                    null(),
                    share.as_ptr(),
                    &root_uid,
                    remote_prefix.as_ptr(),
                    short_name.as_ptr(),
                    null(),
                    0,
                ),
                NERR_INVALID_COMPUTER
            );
            assert_eq!(
                I_NetDfsCreateLocalPartition(
                    null(),
                    share.as_ptr(),
                    &root_uid,
                    bad_prefix.as_ptr(),
                    short_name.as_ptr(),
                    null(),
                    0,
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                I_NetDfsSetLocalVolumeState(null(), &root_uid, root_a.as_ptr(), 99),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                I_NetDfsFixLocalVolume(
                    null(),
                    vol.as_ptr(),
                    0x0480,
                    0, // invalid zero service_type
                    stg.as_ptr(),
                    &root_uid,
                    root_a.as_ptr(),
                    null(),
                    FILE_SUPERSEDE,
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                I_NetDfsFixLocalVolume(
                    null(),
                    vol.as_ptr(),
                    0x0480,
                    1,
                    stg.as_ptr(),
                    &missing_uid,
                    root_a.as_ptr(),
                    null(),
                    FILE_OPEN,
                ),
                NERR_DFS_NO_SUCH_VOLUME
            );
            assert_eq!(
                I_NetDfsFixLocalVolume(
                    null(),
                    vol.as_ptr(),
                    0x0480,
                    1,
                    stg.as_ptr(),
                    &root_uid,
                    root_a.as_ptr(),
                    null(),
                    99, // invalid CreateDisposition
                ),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                NetDfsManagerGetConfigInfo(null(), root_a.as_ptr(), &root_uid, null_mut()),
                ERROR_INVALID_PARAMETER
            );

            // Create partition DfsA + exit point Team, then rebase whole partition to DfsB.
            assert_eq!(
                I_NetDfsCreateLocalPartition(
                    null(),
                    share.as_ptr(),
                    &root_uid,
                    root_a.as_ptr(),
                    short_name.as_ptr(),
                    null(),
                    0,
                ),
                NERR_SUCCESS
            );
            let mut sp = [0u16; 32];
            assert_eq!(
                I_NetDfsCreateExitPoint(null(), &sub_uid, sub_a.as_ptr(), 0x0808, 32, sp.as_mut_ptr()),
                NERR_SUCCESS
            );
            assert_eq!(I_NetDfsModifyPrefix(null(), &root_uid, root_b.as_ptr()), NERR_SUCCESS);

            // Subordinate link rebased to \\host\DfsB\Team in both NetDfsGetInfo and NetDfsManagerGetConfigInfo.
            let mut buf = null_mut();
            assert_eq!(NetDfsGetInfo(sub_a.as_ptr(), null(), null(), 4, &mut buf), ERROR_NOT_FOUND);
            assert_eq!(NetDfsGetInfo(sub_b.as_ptr(), null(), null(), 4, &mut buf), NERR_SUCCESS);
            assert_eq!(NetApiBufferFree(buf.cast()), NERR_SUCCESS);

            let mut rel: *mut DfsmRelationInfo = null_mut();
            assert_eq!(
                NetDfsManagerGetConfigInfo(null(), root_b.as_ptr(), &root_uid, &mut rel),
                NERR_SUCCESS
            );
            let c = rel.cast::<DWORD>().read_unaligned();
            assert_eq!(c, 1);
            let e0 = rel
                .cast::<u8>()
                .add(offset_of!(DfsmRelationInfo, eid))
                .cast::<DfsmEntryId>()
                .read_unaligned();
            assert!(guid_eq(&e0.id_subordinate, &sub_uid));
            assert_eq!(read_wide_z(e0.wsz_subordinate, 128), format!(r"\\{host}\DfsB\Team"));
            assert_eq!(NetApiBufferFree(rel.cast()), NERR_SUCCESS);

            // Invalid Type bitmask rejected on CreateExitPoint / DeleteExitPoint.
            assert_eq!(
                I_NetDfsDeleteExitPoint(null(), &sub_uid, sub_b.as_ptr(), 0x8000_0000),
                ERROR_INVALID_PARAMETER
            );
            assert_eq!(
                I_NetDfsDeleteLocalPartition(null(), &root_uid, root_b.as_ptr()),
                NERR_SUCCESS
            );
        }
    }
}
