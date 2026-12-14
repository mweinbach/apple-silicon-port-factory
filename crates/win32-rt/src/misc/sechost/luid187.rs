//! Retail-verified guest-local LSA SID/name lookup exports replacing Wine 12
//! stub declarations in `db/wine12_exports.tsv` for both `sechost.dll` and
//! `advapi32.dll`:
//! - `LsaICLookupNames`
//! - `LsaICLookupSids`
//!
//! # Static verification summary
//! Verified via read-only `llvm-objdump` / PE export directory & CodeView PDB
//! public symbol inspection against pinned x64 Windows retail binaries:
//! - Microsoft x64 `sechost.dll` 10.0.16299.15
//!   (`sha256: 1342d275e058ba07524550beacc7760e5cddc0b3a32659f4c65346d3be6515e3`,
//!   PDB `sechost.pdb` `700DA42901404E2F8A39D001481B8A971`, ImageBase `0x180000000`):
//!   - `LsaICLookupNames` (ord `#134`, RVA `0x17f50`): 10-arg Win64 ABI
//!     `(PolicyHandle, Flags, Count, Names, ReferencedDomains, Sids, LookupLevel,
//!     Options, MappedCount, ClientRevision) -> NTSTATUS`, called by
//!     `LsaLookupNames2` (RVA `0x17ee0`, `LookupLevel=1`, `Options=0`,
//!     `ClientRevision=NULL`). Zeroes `*ReferencedDomains` and `*Sids`, checks
//!     `PolicyHandle == NULL -> STATUS_INVALID_HANDLE`, `Count > 1000 ->
//!     STATUS_TOO_MANY_NAMES`, negotiates `ClientRevision` (`1` when
//!     `Options & 2`, else `2`), and always outputs 24-byte `LSA_TRANSLATED_SID2`.
//!   - `LsaICLookupSids` (ord `#136`, RVA `0x14370`): 9-arg Win64 ABI
//!     `(PolicyHandle, Count, Sids, ReferencedDomains, Names, LookupLevel,
//!     Options, MappedCount, ClientRevision) -> NTSTATUS`, called by
//!     `LsaLookupSids` / `LsaLookupSids2` (RVA `0x141d0`/`0x2f670`,
//!     `LookupLevel=1`, `ClientRevision=NULL`). Sets `*ClientRevision = 2` (or
//!     `1` when `Options & 2`), checks `PolicyHandle == NULL ->
//!     STATUS_INVALID_HANDLE`, `Count == 0 -> STATUS_INVALID_PARAMETER`,
//!     `Count > 20480 -> STATUS_TOO_MANY_SIDS`, zeroes `*ReferencedDomains` and
//!     `*Names` when `LookupLevel == 1`, passes `Options & !7` as `LookupOptions`,
//!     and outputs 32-byte `LSA_TRANSLATED_NAME`.
//! - Microsoft x64 `sechost.dll` 10.0.19041.388
//!   (`sha256: 2653af8a97d2fd52ce8e699c93337b84f893ab08ccfc71deb3a0794c88bd1e59`,
//!   PDB `A1DE0D4E5AA82084794C17F9613F39551`): `LsaICLookupNames` ord `#145`
//!   RVA `0xee70`, `LsaICLookupSids` ord `#147` RVA `0xf4e0`.
//! - Microsoft x64 `sechost.dll` 10.0.26100.863
//!   (`sha256: 5e7c073ce6e78e776e4f1d03563a63041e7deb2b843d95353cabe11f782511b1`,
//!   PDB `FC10CFF8C964AA203297E678FB42F3D21`): `LsaICLookupNames` ord `#1162`
//!   RVA `0x20a60`, `LsaICLookupSids` ord `#1164` RVA `0x26ea0` (identical ABI).
//! - Microsoft x64 `advapi32.dll` 10.0.17134.319
//!   (`sha256: 043eeb562f2d54832877dfcbff50011ccde7fe29b72da3779ec1e148fffaf503`):
//!   ord `#323` `LsaICLookupNames` -> `api-ms-win-security-lsapolicy-l1-1-0.LsaICLookupNames`,
//!   ord `#325` `LsaICLookupSids` -> `api-ms-win-security-lsapolicy-l1-1-0.LsaICLookupSids`.
//! - Microsoft x64 `lsasrv.dll` 10.0.19041.84
//!   (`sha256: 2ea3c149cb714d5657ecbd2ecb98e243b2b8abe11ab4ef86014ba0a22a084aad`,
//!   PDB `904A96A951D13257A1912EDC7D6C96061`): `LsapValidateLookupLevel`
//!   (`0x180008c60`) enforces `LookupLevel == 1` (`LsapLookupWksta`) on
//!   non-DC workstations; `LsarLookupNames3` (`0x180003d40`) and
//!   `LsarLookupSids2` (`0x180005150`) enforce `POLICY_LOOKUP_NAMES` (`0x800`).
//!
//! # Scope and limits
//! - Strictly isolated guest-local lookups backed by `crate::advapi32::{LsaLookupNames2,
//!   LsaLookupSids, LsaFreeMemory}`: never touches host identity or credentials.
//! - Rejects non-workstation `LookupLevel != 1` with `STATUS_INVALID_PARAMETER`
//!   and nonlocal `Options & !7` with `STATUS_NOT_SUPPORTED`.
//! - `*WithCreds` variants remain out of scope (credentialed remote RPC).
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::advapi32::{LsaFreeMemory, LsaLookupNames2, LsaLookupSids};
use crate::kernel32::memory;
use crate::ntdll::{
    STATUS_INVALID_HANDLE, STATUS_INVALID_PARAMETER, STATUS_NO_MEMORY, STATUS_NOT_SUPPORTED,
    STATUS_SUCCESS,
};
use crate::types::{HANDLE, NTSTATUS};
use std::ptr::null_mut;

const STATUS_SOME_NOT_MAPPED: NTSTATUS = 0x0000_0107;
const STATUS_NONE_MAPPED: NTSTATUS = 0xC000_0073u32 as i32;
const STATUS_INVALID_SID: NTSTATUS = 0xC000_0078u32 as i32;
const STATUS_TOO_MANY_NAMES: NTSTATUS = 0xC000_00CDu32 as i32;
const STATUS_TOO_MANY_SIDS: NTSTATUS = 0xC000_017Eu32 as i32;

const LSAP_LOOKUP_WKSTA: u32 = 1;
const LSA_LOOKUP_ISOLATED_AS_LOCAL: u32 = 0x8000_0000;
const LSA_LOOKUP_OPT_V1_BIT: u32 = 0x0000_0002;
const LSA_LOOKUP_CLIENT_OPT_MASK: u32 = 0x0000_0007;
const LSA_CLIENT_REVISION_1: u32 = 1;
const LSA_CLIENT_REVISION_2: u32 = 2;

const MAX_LOOKUP_NAMES: u32 = 1_000;
const MAX_LOOKUP_SIDS: u32 = 20_480;
const MAX_TOTAL_NAME_BYTES: usize = 4 * 1024 * 1024;
const SID_TYPE_UNKNOWN: u32 = 8;
const UNICODE_STRING_SIZE: usize = 16;
const TRANSLATED_SID2_STRIDE: usize = 24;
const TRANSLATED_NAME_STRIDE: usize = 32;

fn validate_outputs(ranges: &[(usize, usize)]) -> bool {
    for (i, &(start, len)) in ranges.iter().enumerate() {
        if start == 0 {
            continue;
        }
        let Some(end) = start.checked_add(len) else {
            return false;
        };
        if !memory::guest_io_accessible(start, len, true) {
            return false;
        }
        if ranges[..i]
            .iter()
            .any(|&(o_start, o_len)| o_start != 0 && o_start < end && start < o_start + o_len)
        {
            return false;
        }
    }
    true
}

unsafe fn write_ptr(dst: *mut *mut u8, value: *mut u8) -> Result<(), NTSTATUS> {
    memory::write_guest_io_bytes(dst.cast(), &(value as usize).to_le_bytes())
        .map_err(|_| STATUS_INVALID_PARAMETER)
}

unsafe fn write_u32(dst: *mut u32, value: u32) -> Result<(), NTSTATUS> {
    memory::write_guest_io_bytes(dst.cast(), &value.to_le_bytes())
        .map_err(|_| STATUS_INVALID_PARAMETER)
}

fn is_lookup_publish_status(status: NTSTATUS) -> bool {
    matches!(
        status,
        STATUS_SUCCESS | STATUS_SOME_NOT_MAPPED | STATUS_NONE_MAPPED
    )
}

unsafe fn count_mapped_entries(entries: *const u8, count: u32, stride: usize) -> u32 {
    if entries.is_null() {
        return 0;
    }
    let mut mapped = 0u32;
    for i in 0..count as usize {
        let usage = entries.add(i * stride).cast::<u32>().read_unaligned();
        if usage != SID_TYPE_UNKNOWN {
            mapped += 1;
        }
    }
    mapped
}

struct NameSnapshot {
    _buffers: Vec<Vec<u8>>,
    descriptors: Vec<[u8; UNICODE_STRING_SIZE]>,
}

unsafe fn snapshot_names(names: *const u8, count: u32) -> Result<NameSnapshot, NTSTATUS> {
    let n = count as usize;
    let table_bytes = n
        .checked_mul(UNICODE_STRING_SIZE)
        .ok_or(STATUS_INVALID_PARAMETER)?;
    if !memory::guest_io_accessible(names as usize, table_bytes, false) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut raw_table = Vec::new();
    raw_table
        .try_reserve_exact(table_bytes)
        .map_err(|_| STATUS_NO_MEMORY)?;
    raw_table.resize(table_bytes, 0);
    memory::read_guest_io_bytes(names, &mut raw_table).map_err(|_| STATUS_INVALID_PARAMETER)?;

    let mut buffers: Vec<Vec<u8>> = Vec::new();
    buffers.try_reserve_exact(n).map_err(|_| STATUS_NO_MEMORY)?;
    let mut total_bytes = 0usize;

    for chunk in raw_table.chunks_exact(UNICODE_STRING_SIZE) {
        let len = u16::from_le_bytes([chunk[0], chunk[1]]);
        let max_len = u16::from_le_bytes([chunk[2], chunk[3]]);
        let buf_addr = usize::from_le_bytes(chunk[8..16].try_into().unwrap());
        if len == 0 {
            buffers.push(Vec::new());
            continue;
        }
        if len > max_len || (len & 1) != 0 || buf_addr == 0 {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let byte_len = usize::from(len);
        total_bytes = total_bytes
            .checked_add(byte_len)
            .ok_or(STATUS_NO_MEMORY)?;
        if total_bytes > MAX_TOTAL_NAME_BYTES {
            return Err(STATUS_NO_MEMORY);
        }
        if !memory::guest_io_accessible(buf_addr, byte_len, false) {
            return Err(STATUS_INVALID_PARAMETER);
        }
        let mut buf = Vec::new();
        buf.try_reserve_exact(byte_len)
            .map_err(|_| STATUS_NO_MEMORY)?;
        buf.resize(byte_len, 0);
        memory::read_guest_io_bytes(buf_addr as *const u8, &mut buf)
            .map_err(|_| STATUS_INVALID_PARAMETER)?;
        buffers.push(buf);
    }

    let mut descriptors = Vec::new();
    descriptors
        .try_reserve_exact(n)
        .map_err(|_| STATUS_NO_MEMORY)?;
    for buf in &buffers {
        let mut desc = [0u8; UNICODE_STRING_SIZE];
        let len = buf.len() as u16;
        desc[0..2].copy_from_slice(&len.to_le_bytes());
        desc[2..4].copy_from_slice(&len.to_le_bytes());
        let ptr = if buf.is_empty() {
            0usize
        } else {
            buf.as_ptr() as usize
        };
        desc[8..16].copy_from_slice(&ptr.to_le_bytes());
        descriptors.push(desc);
    }

    Ok(NameSnapshot {
        _buffers: buffers,
        descriptors,
    })
}

struct SidSnapshot {
    _sids: Vec<Vec<u8>>,
    ptrs: Vec<*const u8>,
}

unsafe fn snapshot_sids(sids: *const *const u8, count: u32) -> Result<SidSnapshot, NTSTATUS> {
    let n = count as usize;
    let table_bytes = n
        .checked_mul(std::mem::size_of::<usize>())
        .ok_or(STATUS_INVALID_PARAMETER)?;
    if !memory::guest_io_accessible(sids as usize, table_bytes, false) {
        return Err(STATUS_INVALID_PARAMETER);
    }
    let mut raw_ptrs = Vec::new();
    raw_ptrs
        .try_reserve_exact(table_bytes)
        .map_err(|_| STATUS_NO_MEMORY)?;
    raw_ptrs.resize(table_bytes, 0);
    memory::read_guest_io_bytes(sids.cast(), &mut raw_ptrs)
        .map_err(|_| STATUS_INVALID_PARAMETER)?;

    let mut owned: Vec<Vec<u8>> = Vec::new();
    owned.try_reserve_exact(n).map_err(|_| STATUS_NO_MEMORY)?;

    for chunk in raw_ptrs.chunks_exact(std::mem::size_of::<usize>()) {
        let sid_addr = usize::from_le_bytes(chunk.try_into().unwrap());
        if sid_addr == 0 || !memory::guest_io_accessible(sid_addr, 8, false) {
            return Err(STATUS_INVALID_SID);
        }
        let mut header = [0u8; 8];
        memory::read_guest_io_bytes(sid_addr as *const u8, &mut header)
            .map_err(|_| STATUS_INVALID_SID)?;
        if header[0] != 1 || header[1] > 15 {
            return Err(STATUS_INVALID_SID);
        }
        let sid_len = 8 + 4 * usize::from(header[1]);
        if !memory::guest_io_accessible(sid_addr, sid_len, false) {
            return Err(STATUS_INVALID_SID);
        }
        let mut sid_buf = Vec::new();
        sid_buf
            .try_reserve_exact(sid_len)
            .map_err(|_| STATUS_NO_MEMORY)?;
        sid_buf.resize(sid_len, 0);
        memory::read_guest_io_bytes(sid_addr as *const u8, &mut sid_buf)
            .map_err(|_| STATUS_INVALID_SID)?;
        if sid_buf[..8] != header {
            return Err(STATUS_INVALID_SID);
        }
        owned.push(sid_buf);
    }

    let mut ptrs = Vec::new();
    ptrs.try_reserve_exact(n).map_err(|_| STATUS_NO_MEMORY)?;
    for sid in &owned {
        ptrs.push(sid.as_ptr());
    }

    Ok(SidSnapshot {
        _sids: owned,
        ptrs,
    })
}

unsafe fn free_if_nonnull(ptr: *mut u8) {
    if !ptr.is_null() {
        let _ = LsaFreeMemory(ptr);
    }
}

/// `sechost.dll!LsaICLookupNames` (and `advapi32.dll!LsaICLookupNames` forwarder).
///
/// Translates `count` guest-local account names into `LSA_REFERENCED_DOMAIN_LIST`
/// and `LSA_TRANSLATED_SID2` blocks freeable via `LsaFreeMemory`/`LsaLookupFreeMemory`,
/// reporting `mapped_count` and optional negotiated `client_revision`.
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn LsaICLookupNames(
    policy_handle: HANDLE,
    flags: u32,
    count: u32,
    names: *const u8,
    referenced_domains: *mut *mut u8,
    sids: *mut *mut u8,
    lookup_level: u32,
    options: u32,
    mapped_count: *mut u32,
    client_revision: *mut u32,
) -> NTSTATUS {
    if referenced_domains.is_null() || sids.is_null() || mapped_count.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let out_ranges = [
        (referenced_domains as usize, 8),
        (sids as usize, 8),
        (mapped_count as usize, 4),
        (client_revision as usize, 4),
    ];
    if !validate_outputs(&out_ranges) {
        return STATUS_INVALID_PARAMETER;
    }
    if write_ptr(referenced_domains, null_mut()).is_err() || write_ptr(sids, null_mut()).is_err() {
        return STATUS_INVALID_PARAMETER;
    }
    if policy_handle.is_null() {
        return STATUS_INVALID_HANDLE;
    }
    if count > MAX_LOOKUP_NAMES {
        return STATUS_TOO_MANY_NAMES;
    }
    if (options & !LSA_LOOKUP_CLIENT_OPT_MASK) != 0 {
        return STATUS_NOT_SUPPORTED;
    }
    if !client_revision.is_null() {
        let rev = if (options & LSA_LOOKUP_OPT_V1_BIT) != 0 {
            LSA_CLIENT_REVISION_1
        } else {
            LSA_CLIENT_REVISION_2
        };
        if write_u32(client_revision, rev).is_err() {
            return STATUS_INVALID_PARAMETER;
        }
    }
    if lookup_level != LSAP_LOOKUP_WKSTA
        || count == 0
        || names.is_null()
        || (flags & !LSA_LOOKUP_ISOLATED_AS_LOCAL) != 0
    {
        return STATUS_INVALID_PARAMETER;
    }

    let snapshot = match snapshot_names(names, count) {
        Ok(snap) => snap,
        Err(status) => return status,
    };

    let mut out_domains = null_mut();
    let mut out_sids = null_mut();
    let status = LsaLookupNames2(
        policy_handle,
        flags,
        count,
        snapshot.descriptors.as_ptr().cast(),
        &mut out_domains,
        &mut out_sids,
    );
    drop(snapshot);

    if !is_lookup_publish_status(status) {
        free_if_nonnull(out_domains);
        free_if_nonnull(out_sids);
        return status;
    }

    let mapped = count_mapped_entries(out_sids, count, TRANSLATED_SID2_STRIDE);
    if !validate_outputs(&out_ranges[..3])
        || write_ptr(referenced_domains, out_domains).is_err()
        || write_ptr(sids, out_sids).is_err()
        || write_u32(mapped_count, mapped).is_err()
    {
        let _ = write_ptr(referenced_domains, null_mut());
        let _ = write_ptr(sids, null_mut());
        free_if_nonnull(out_domains);
        free_if_nonnull(out_sids);
        return STATUS_INVALID_PARAMETER;
    }
    status
}

/// `sechost.dll!LsaICLookupSids` (and `advapi32.dll!LsaICLookupSids` forwarder).
///
/// Translates `count` guest-local SIDs into `LSA_REFERENCED_DOMAIN_LIST` and
/// `LSA_TRANSLATED_NAME` blocks freeable via `LsaFreeMemory`/`LsaLookupFreeMemory`,
/// reporting `mapped_count` and optional negotiated `client_revision`.
#[allow(clippy::too_many_arguments)]
pub unsafe extern "win64" fn LsaICLookupSids(
    policy_handle: HANDLE,
    count: u32,
    sids: *const *const u8,
    referenced_domains: *mut *mut u8,
    names: *mut *mut u8,
    lookup_level: u32,
    options: u32,
    mapped_count: *mut u32,
    client_revision: *mut u32,
) -> NTSTATUS {
    if referenced_domains.is_null() || names.is_null() || mapped_count.is_null() {
        return STATUS_INVALID_PARAMETER;
    }
    let out_ranges = [
        (referenced_domains as usize, 8),
        (names as usize, 8),
        (mapped_count as usize, 4),
        (client_revision as usize, 4),
    ];
    if !validate_outputs(&out_ranges) {
        return STATUS_INVALID_PARAMETER;
    }
    if !client_revision.is_null() && write_u32(client_revision, LSA_CLIENT_REVISION_2).is_err() {
        return STATUS_INVALID_PARAMETER;
    }
    if policy_handle.is_null() {
        return STATUS_INVALID_HANDLE;
    }
    if count == 0 {
        return STATUS_INVALID_PARAMETER;
    }
    if count > MAX_LOOKUP_SIDS {
        return STATUS_TOO_MANY_SIDS;
    }
    if lookup_level != LSAP_LOOKUP_WKSTA {
        return STATUS_INVALID_PARAMETER;
    }
    if write_ptr(referenced_domains, null_mut()).is_err() || write_ptr(names, null_mut()).is_err() {
        return STATUS_INVALID_PARAMETER;
    }
    if (options & !LSA_LOOKUP_CLIENT_OPT_MASK) != 0 {
        return STATUS_NOT_SUPPORTED;
    }
    if (options & LSA_LOOKUP_OPT_V1_BIT) != 0
        && !client_revision.is_null()
        && write_u32(client_revision, LSA_CLIENT_REVISION_1).is_err()
    {
        return STATUS_INVALID_PARAMETER;
    }
    if sids.is_null() {
        return STATUS_INVALID_PARAMETER;
    }

    let snapshot = match snapshot_sids(sids, count) {
        Ok(snap) => snap,
        Err(status) => return status,
    };

    let mut out_domains = null_mut();
    let mut out_names = null_mut();
    let status = LsaLookupSids(
        policy_handle,
        count,
        snapshot.ptrs.as_ptr(),
        &mut out_domains,
        &mut out_names,
    );
    drop(snapshot);

    if !is_lookup_publish_status(status) {
        free_if_nonnull(out_domains);
        free_if_nonnull(out_names);
        return status;
    }

    let mapped = count_mapped_entries(out_names, count, TRANSLATED_NAME_STRIDE);
    if !validate_outputs(&out_ranges[..3])
        || write_ptr(referenced_domains, out_domains).is_err()
        || write_ptr(names, out_names).is_err()
        || write_u32(mapped_count, mapped).is_err()
    {
        let _ = write_ptr(referenced_domains, null_mut());
        let _ = write_ptr(names, null_mut());
        free_if_nonnull(out_domains);
        free_if_nonnull(out_names);
        return STATUS_INVALID_PARAMETER;
    }
    status
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::advapi32::{LsaClose, LsaOpenPolicy};
    use crate::kernel32::memory::{VirtualAlloc, VirtualFree, VirtualProtect};
    use crate::misc::sechost::{LsaLookupClose, LsaLookupFreeMemory, LsaLookupOpenLocalPolicy};
    use crate::ntdll::STATUS_ACCESS_DENIED;
    use std::ptr::null;

    const POLICY_VIEW_LOCAL_INFORMATION: u32 = 0x0001;
    const POLICY_LOOKUP_NAMES: u32 = 0x0800;
    const NO_DOMAIN: u32 = u32::MAX;
    const MEM_COMMIT: u32 = 0x1000;
    const MEM_RESERVE: u32 = 0x2000;
    const MEM_RELEASE: u32 = 0x8000;
    const PAGE_NOACCESS: u32 = 0x01;
    const PAGE_READONLY: u32 = 0x02;
    const PAGE_READWRITE: u32 = 0x04;
    const PAGE_STRIDE: usize = 0x4000;

    // Well-known SIDs: S-1-1-0 (Everyone), S-1-5-18 (SYSTEM),
    // S-1-5-32 (BUILTIN), S-1-5-32-544 (Administrators), S-1-5-32-545 (Users).
    const SID_EVERYONE: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 1, 0, 0, 0, 0];
    const SID_SYSTEM: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 18, 0, 0, 0];
    const SID_BUILTIN: [u8; 12] = [1, 1, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0];
    const SID_ADMINS: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x20, 0x02, 0, 0];
    const SID_USERS: [u8; 16] = [1, 2, 0, 0, 0, 0, 0, 5, 32, 0, 0, 0, 0x21, 0x02, 0, 0];

    unsafe fn open_policy(access: u32) -> HANDLE {
        let mut handle = null_mut();
        let attrs = [0u8; 48];
        assert_eq!(
            LsaOpenPolicy(null(), attrs.as_ptr(), access, &mut handle),
            STATUS_SUCCESS
        );
        assert!(!handle.is_null());
        handle
    }

    unsafe fn field<T: Copy>(ptr: *const u8, offset: usize) -> T {
        ptr.add(offset).cast::<T>().read_unaligned()
    }

    unsafe fn read_ustr(ptr: *const u8) -> String {
        let len = field::<u16>(ptr, 0) as usize;
        let max_len = field::<u16>(ptr, 2) as usize;
        assert!(len % 2 == 0 && len <= max_len);
        let buf = field::<*const u8>(ptr, 8);
        if len == 0 {
            return String::new();
        }
        assert!(!buf.is_null());
        let units: Vec<u16> = (0..len / 2)
            .map(|i| field::<u16>(buf, i * 2))
            .collect();
        String::from_utf16(&units).unwrap()
    }

    struct OddUnicode {
        buf: Vec<u8>,
        byte_len: u16,
    }

    impl OddUnicode {
        fn new(text: &str) -> Self {
            let units: Vec<u16> = text.encode_utf16().collect();
            let byte_len = (units.len() * 2) as u16;
            let mut buf = Vec::with_capacity(byte_len as usize + 3);
            buf.push(0xA5);
            for u in units {
                buf.extend_from_slice(&u.to_le_bytes());
            }
            // Deliberately non-NUL trailing sentinel to prove counted-length handling.
            buf.push(0x5A);
            buf.push(0x5A);
            Self { buf, byte_len }
        }

        unsafe fn write_desc(&self, dst: *mut u8) {
            dst.cast::<u16>().write_unaligned(self.byte_len);
            dst.add(2).cast::<u16>().write_unaligned(self.byte_len);
            dst.add(4).cast::<u32>().write_unaligned(0);
            let p = if self.byte_len == 0 {
                0usize
            } else {
                self.buf.as_ptr().add(1) as usize
            };
            dst.add(8).cast::<usize>().write_unaligned(p);
        }
    }

    #[test]
    fn published_sechost_and_advapi32_exports_match_win64_abi() {
        let f_names: unsafe extern "win64" fn(
            HANDLE,
            u32,
            u32,
            *const u8,
            *mut *mut u8,
            *mut *mut u8,
            u32,
            u32,
            *mut u32,
            *mut u32,
        ) -> NTSTATUS = LsaICLookupNames;
        let f_sids: unsafe extern "win64" fn(
            HANDLE,
            u32,
            *const *const u8,
            *mut *mut u8,
            *mut *mut u8,
            u32,
            u32,
            *mut u32,
            *mut u32,
        ) -> NTSTATUS = LsaICLookupSids;

        assert_eq!(
            crate::lookup("sechost.dll", "LsaICLookupNames"),
            Some(f_names as *const ())
        );
        assert_eq!(
            crate::lookup("sechost.dll", "LsaICLookupSids"),
            Some(f_sids as *const ())
        );
        assert_eq!(
            crate::lookup("advapi32.dll", "LsaICLookupNames"),
            Some(f_names as *const ())
        );
        assert_eq!(
            crate::lookup("advapi32.dll", "LsaICLookupSids"),
            Some(f_sids as *const ())
        );
    }

    #[test]
    fn lookup_names_and_sids_positive_roundtrip_and_options() {
        unsafe {
            let mut local_policy = null_mut();
            let attrs = [0u8; 48];
            assert_eq!(
                LsaLookupOpenLocalPolicy(attrs.as_ptr(), POLICY_LOOKUP_NAMES, &mut local_policy),
                STATUS_SUCCESS
            );

            let texts = [
                OddUnicode::new("Everyone"),
                OddUnicode::new(r"NT AUTHORITY\SYSTEM"),
                OddUnicode::new(r"BUILTIN\Administrators"),
                OddUnicode::new("BUILTIN"),
            ];
            let mut desc_buf = [0u8; 65];
            let names_ptr = desc_buf.as_mut_ptr().add(1);
            for (i, t) in texts.iter().enumerate() {
                t.write_desc(names_ptr.add(i * 16));
            }

            // Odd-aligned output slots for domains, sids, mapped_count, client_revision.
            let mut out_storage = [0xCCu8; 25];
            let dom_out = out_storage.as_mut_ptr().add(1).cast::<*mut u8>();
            let sid_out = out_storage.as_mut_ptr().add(9).cast::<*mut u8>();
            let map_out = out_storage.as_mut_ptr().add(17).cast::<u32>();
            let rev_out = out_storage.as_mut_ptr().add(21).cast::<u32>();

            crate::teb::set_last_error(0x1870_0001);
            assert_eq!(
                LsaICLookupNames(
                    local_policy,
                    LSA_LOOKUP_ISOLATED_AS_LOCAL,
                    4,
                    names_ptr,
                    dom_out,
                    sid_out,
                    LSAP_LOOKUP_WKSTA,
                    0,
                    map_out,
                    rev_out,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(crate::teb::last_error(), 0x1870_0001);
            assert_eq!(map_out.read_unaligned(), 4);
            assert_eq!(rev_out.read_unaligned(), LSA_CLIENT_REVISION_2);

            let domains = dom_out.read_unaligned();
            let translated = sid_out.read_unaligned();
            assert!(!domains.is_null() && !translated.is_null());
            assert_eq!(field::<u32>(domains, 0), 3);

            let expected_sids: [&[u8]; 4] = [&SID_EVERYONE, &SID_SYSTEM, &SID_ADMINS, &SID_BUILTIN];
            let expected_uses: [u32; 4] = [5, 5, 4, 3];
            let mut roundtrip_sids: [*const u8; 4] = [null(); 4];
            for i in 0..4 {
                let row = translated.add(i * TRANSLATED_SID2_STRIDE);
                assert_eq!(field::<u32>(row, 0), expected_uses[i]);
                let sid_ptr = field::<*const u8>(row, 8);
                assert!(!sid_ptr.is_null());
                assert_eq!(
                    std::slice::from_raw_parts(sid_ptr, expected_sids[i].len()),
                    expected_sids[i]
                );
                assert_eq!(field::<u32>(row, 20), 0);
                roundtrip_sids[i] = sid_ptr;
            }

            // Feed the live PSIDs returned by LsaICLookupNames straight into LsaICLookupSids
            // with force-v1 option (bit 1 -> ClientRevision == 1).
            let mut sid_doms = null_mut();
            let mut sid_names = null_mut();
            let mut sid_mapped = 99u32;
            let mut sid_rev = 99u32;
            assert_eq!(
                LsaICLookupSids(
                    local_policy,
                    4,
                    roundtrip_sids.as_ptr(),
                    &mut sid_doms,
                    &mut sid_names,
                    LSAP_LOOKUP_WKSTA,
                    LSA_LOOKUP_OPT_V1_BIT,
                    &mut sid_mapped,
                    &mut sid_rev,
                ),
                STATUS_SUCCESS
            );
            assert_eq!(sid_mapped, 4);
            assert_eq!(sid_rev, LSA_CLIENT_REVISION_1);
            assert_eq!(field::<u32>(sid_doms, 0), 3);

            let expected_names = ["Everyone", "SYSTEM", "Administrators", "BUILTIN"];
            for i in 0..4 {
                let row = sid_names.add(i * TRANSLATED_NAME_STRIDE);
                assert_eq!(field::<u32>(row, 0), expected_uses[i]);
                assert_eq!(read_ustr(row.add(8)), expected_names[i]);
                assert_ne!(field::<u32>(row, 24), NO_DOMAIN);
            }

            // Free via cross-DLL LsaLookupFreeMemory / LsaFreeMemory & verify double-free check.
            assert_eq!(LsaLookupFreeMemory(domains), STATUS_SUCCESS);
            assert_eq!(LsaFreeMemory(domains), STATUS_INVALID_PARAMETER);
            assert_eq!(LsaFreeMemory(translated), STATUS_SUCCESS);
            assert_eq!(LsaLookupFreeMemory(sid_doms), STATUS_SUCCESS);
            assert_eq!(LsaFreeMemory(sid_names), STATUS_SUCCESS);

            // Force-v1 option on LsaICLookupNames reports ClientRevision == 1 and still
            // returns full 24-byte LSA_TRANSLATED_SID2; NULL ClientRevision also succeeds.
            let mut d2 = null_mut();
            let mut s2 = null_mut();
            let mut m2 = 0u32;
            let mut r2 = 0u32;
            assert_eq!(
                LsaICLookupNames(
                    local_policy,
                    0,
                    1,
                    names_ptr,
                    &mut d2,
                    &mut s2,
                    LSAP_LOOKUP_WKSTA,
                    LSA_LOOKUP_OPT_V1_BIT,
                    &mut m2,
                    &mut r2,
                ),
                STATUS_SUCCESS
            );
            assert_eq!((m2, r2), (1, LSA_CLIENT_REVISION_1));
            assert_eq!(LsaFreeMemory(d2), STATUS_SUCCESS);
            assert_eq!(LsaFreeMemory(s2), STATUS_SUCCESS);

            assert_eq!(
                LsaICLookupNames(
                    local_policy,
                    0,
                    1,
                    names_ptr,
                    &mut d2,
                    &mut s2,
                    LSAP_LOOKUP_WKSTA,
                    0x5,
                    &mut m2,
                    null_mut(),
                ),
                STATUS_SUCCESS
            );
            assert_eq!(m2, 1);
            assert_eq!(LsaFreeMemory(d2), STATUS_SUCCESS);
            assert_eq!(LsaFreeMemory(s2), STATUS_SUCCESS);

            assert_eq!(LsaLookupClose(local_policy), STATUS_SUCCESS);
        }
    }

    #[test]
    fn partial_and_unmapped_batches_report_exact_mapped_counts() {
        unsafe {
            let policy = open_policy(POLICY_LOOKUP_NAMES);

            let texts = [
                OddUnicode::new("LOCAL SERVICE"),
                OddUnicode::new("LOCAL SERVIC"),
                OddUnicode::new(r"NT AUTHORITY\LocalService"),
                OddUnicode::new(r"BUILTIN\Users"),
            ];
            let mut descs = [0u8; 64];
            for (i, t) in texts.iter().enumerate() {
                t.write_desc(descs.as_mut_ptr().add(i * 16));
            }
            let (mut doms, mut sids) = (null_mut(), null_mut());
            let (mut mapped, mut rev) = (99u32, 0u32);
            assert_eq!(
                LsaICLookupNames(
                    policy,
                    0,
                    4,
                    descs.as_ptr(),
                    &mut doms,
                    &mut sids,
                    LSAP_LOOKUP_WKSTA,
                    0,
                    &mut mapped,
                    &mut rev,
                ),
                STATUS_SOME_NOT_MAPPED
            );
            assert_eq!((mapped, rev), (3, LSA_CLIENT_REVISION_2));
            assert_eq!(field::<u32>(doms, 0), 2);
            assert_eq!(field::<u32>(sids.add(24), 0), SID_TYPE_UNKNOWN);
            assert!(field::<*const u8>(sids.add(24), 8).is_null());
            assert_eq!(field::<u32>(sids.add(24), 16), NO_DOMAIN);
            assert_eq!(field::<u32>(sids.add(72), 0), 4);
            assert_eq!(field::<u32>(sids.add(72), 16), 1);
            assert_eq!(LsaFreeMemory(doms), STATUS_SUCCESS);
            assert_eq!(LsaFreeMemory(sids), STATUS_SUCCESS);

            // Fully unmapped name -> STATUS_NONE_MAPPED with mapped == 0.
            mapped = 77;
            assert_eq!(
                LsaICLookupNames(
                    policy,
                    0,
                    1,
                    descs.as_ptr().add(16),
                    &mut doms,
                    &mut sids,
                    LSAP_LOOKUP_WKSTA,
                    0,
                    &mut mapped,
                    null_mut(),
                ),
                STATUS_NONE_MAPPED
            );
            assert_eq!(mapped, 0);
            assert_eq!(field::<u32>(doms, 0), 0);
            assert_eq!(field::<u32>(sids, 0), SID_TYPE_UNKNOWN);
            assert_eq!(LsaFreeMemory(doms), STATUS_SUCCESS);
            assert_eq!(LsaFreeMemory(sids), STATUS_SUCCESS);

            // Partial & unmapped SIDs with odd-aligned SID array and unmapped RID/authority.
            let mut unmapped_builtin = SID_USERS;
            unmapped_builtin[12..16].copy_from_slice(&77777u32.to_le_bytes());
            let outside_sid: [u8; 16] = [1, 2, 0, 0, 0, 0, 4, 210, 1, 0, 0, 0, 2, 0, 0, 0];
            let mut odd_ptrs = [0u8; 33];
            let ptrs_base = odd_ptrs.as_mut_ptr().add(1).cast::<*const u8>();
            for (i, p) in [
                SID_EVERYONE.as_ptr(),
                SID_USERS.as_ptr(),
                unmapped_builtin.as_ptr(),
                outside_sid.as_ptr(),
            ]
            .into_iter()
            .enumerate()
            {
                ptrs_base.add(i).write_unaligned(p);
            }
            let (mut sdoms, mut snames) = (null_mut(), null_mut());
            mapped = 55;
            assert_eq!(
                LsaICLookupSids(
                    policy,
                    4,
                    ptrs_base,
                    &mut sdoms,
                    &mut snames,
                    LSAP_LOOKUP_WKSTA,
                    0,
                    &mut mapped,
                    &mut rev,
                ),
                STATUS_SOME_NOT_MAPPED
            );
            assert_eq!((mapped, rev), (2, LSA_CLIENT_REVISION_2));
            assert_eq!(read_ustr(snames.add(2 * 32 + 8)), "77777");
            assert_eq!(read_ustr(snames.add(3 * 32 + 8)), "S-1-1234-1-2");
            assert_eq!(field::<u32>(snames.add(3 * 32 + 24), 0), NO_DOMAIN);
            assert_eq!(LsaFreeMemory(sdoms), STATUS_SUCCESS);
            assert_eq!(LsaFreeMemory(snames), STATUS_SUCCESS);

            mapped = 44;
            assert_eq!(
                LsaICLookupSids(
                    policy,
                    1,
                    ptrs_base.add(3),
                    &mut sdoms,
                    &mut snames,
                    LSAP_LOOKUP_WKSTA,
                    0,
                    &mut mapped,
                    null_mut(),
                ),
                STATUS_NONE_MAPPED
            );
            assert_eq!(mapped, 0);
            assert_eq!(field::<u32>(sdoms, 0), 0);
            assert_eq!(LsaFreeMemory(sdoms), STATUS_SUCCESS);
            assert_eq!(LsaFreeMemory(snames), STATUS_SUCCESS);

            assert_eq!(LsaClose(policy), STATUS_SUCCESS);
        }
    }

    #[test]
    fn negative_validation_access_limits_overlaps_and_guard_pages() {
        unsafe {
            let policy = open_policy(POLICY_LOOKUP_NAMES);
            let limited = open_policy(POLICY_VIEW_LOCAL_INFORMATION);
            let closed = open_policy(POLICY_LOOKUP_NAMES);
            assert_eq!(LsaClose(closed), STATUS_SUCCESS);

            let ok_name = OddUnicode::new("Everyone");
            let mut desc = [0u8; 16];
            ok_name.write_desc(desc.as_mut_ptr());
            let ok_sid = SID_EVERYONE.as_ptr();

            let mut d = 0x1111usize as *mut u8;
            let mut s = 0x2222usize as *mut u8;
            let mut mapped = 0x3333u32;
            let mut rev = 0x4444u32;

            // NULL handle: LsaICLookupNames zeroes outputs, leaves rev untouched.
            assert_eq!(
                LsaICLookupNames(
                    null_mut(),
                    0,
                    1,
                    desc.as_ptr(),
                    &mut d,
                    &mut s,
                    LSAP_LOOKUP_WKSTA,
                    0,
                    &mut mapped,
                    &mut rev,
                ),
                STATUS_INVALID_HANDLE
            );
            assert!(d.is_null() && s.is_null());
            assert_eq!((mapped, rev), (0x3333, 0x4444));

            // NULL handle: LsaICLookupSids sets rev=2 first, leaves d/s sentinels untouched.
            d = 0x1111usize as *mut u8;
            s = 0x2222usize as *mut u8;
            rev = 0x4444;
            assert_eq!(
                LsaICLookupSids(
                    null_mut(),
                    1,
                    &ok_sid,
                    &mut d,
                    &mut s,
                    LSAP_LOOKUP_WKSTA,
                    0,
                    &mut mapped,
                    &mut rev,
                ),
                STATUS_INVALID_HANDLE
            );
            assert_eq!((d as usize, s as usize, rev), (0x1111, 0x2222, 2));

            // Closed policy handle and missing POLICY_LOOKUP_NAMES access right.
            assert_eq!(
                LsaICLookupNames(
                    closed,
                    0,
                    1,
                    desc.as_ptr(),
                    &mut d,
                    &mut s,
                    LSAP_LOOKUP_WKSTA,
                    0,
                    &mut mapped,
                    &mut rev,
                ),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                LsaICLookupSids(
                    closed,
                    1,
                    &ok_sid,
                    &mut d,
                    &mut s,
                    LSAP_LOOKUP_WKSTA,
                    0,
                    &mut mapped,
                    &mut rev,
                ),
                STATUS_INVALID_HANDLE
            );
            assert_eq!(
                LsaICLookupNames(
                    limited,
                    0,
                    1,
                    desc.as_ptr(),
                    &mut d,
                    &mut s,
                    LSAP_LOOKUP_WKSTA,
                    0,
                    &mut mapped,
                    &mut rev,
                ),
                STATUS_ACCESS_DENIED
            );
            assert_eq!(
                LsaICLookupSids(
                    limited,
                    1,
                    &ok_sid,
                    &mut d,
                    &mut s,
                    LSAP_LOOKUP_WKSTA,
                    0,
                    &mut mapped,
                    &mut rev,
                ),
                STATUS_ACCESS_DENIED
            );

            // Count bounds, LookupLevel != 1, bad Flags, nonlocal Options.
            assert_eq!(
                LsaICLookupNames(
                    policy,
                    0,
                    0,
                    desc.as_ptr(),
                    &mut d,
                    &mut s,
                    LSAP_LOOKUP_WKSTA,
                    0,
                    &mut mapped,
                    null_mut(),
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                LsaICLookupNames(
                    policy,
                    0,
                    MAX_LOOKUP_NAMES + 1,
                    desc.as_ptr(),
                    &mut d,
                    &mut s,
                    LSAP_LOOKUP_WKSTA,
                    0,
                    &mut mapped,
                    null_mut(),
                ),
                STATUS_TOO_MANY_NAMES
            );
            assert_eq!(
                LsaICLookupNames(
                    policy,
                    1,
                    1,
                    desc.as_ptr(),
                    &mut d,
                    &mut s,
                    LSAP_LOOKUP_WKSTA,
                    0,
                    &mut mapped,
                    null_mut(),
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                LsaICLookupNames(
                    policy,
                    0,
                    1,
                    desc.as_ptr(),
                    &mut d,
                    &mut s,
                    2,
                    0,
                    &mut mapped,
                    null_mut(),
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                LsaICLookupNames(
                    policy,
                    0,
                    1,
                    desc.as_ptr(),
                    &mut d,
                    &mut s,
                    LSAP_LOOKUP_WKSTA,
                    0x8000_0000,
                    &mut mapped,
                    null_mut(),
                ),
                STATUS_NOT_SUPPORTED
            );

            d = 0x5555usize as *mut u8;
            s = 0x6666usize as *mut u8;
            assert_eq!(
                LsaICLookupSids(
                    policy,
                    0,
                    &ok_sid,
                    &mut d,
                    &mut s,
                    LSAP_LOOKUP_WKSTA,
                    0,
                    &mut mapped,
                    null_mut(),
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                LsaICLookupSids(
                    policy,
                    MAX_LOOKUP_SIDS + 1,
                    &ok_sid,
                    &mut d,
                    &mut s,
                    LSAP_LOOKUP_WKSTA,
                    0,
                    &mut mapped,
                    null_mut(),
                ),
                STATUS_TOO_MANY_SIDS
            );
            assert_eq!(
                LsaICLookupSids(
                    policy,
                    1,
                    &ok_sid,
                    &mut d,
                    &mut s,
                    2,
                    0,
                    &mut mapped,
                    null_mut(),
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!((d as usize, s as usize), (0x5555, 0x6666));
            assert_eq!(
                LsaICLookupSids(
                    policy,
                    1,
                    &ok_sid,
                    &mut d,
                    &mut s,
                    LSAP_LOOKUP_WKSTA,
                    0x8000_0000,
                    &mut mapped,
                    null_mut(),
                ),
                STATUS_NOT_SUPPORTED
            );

            // Null required outputs and overlapping output pointers must not mutate sentinels.
            d = 0x7777usize as *mut u8;
            s = 0x8888usize as *mut u8;
            let same = &mut d as *mut *mut u8;
            assert_eq!(
                LsaICLookupNames(
                    policy,
                    0,
                    1,
                    desc.as_ptr(),
                    same,
                    same,
                    LSAP_LOOKUP_WKSTA,
                    0,
                    &mut mapped,
                    null_mut(),
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                LsaICLookupSids(
                    policy,
                    1,
                    &ok_sid,
                    &mut d,
                    &mut s,
                    LSAP_LOOKUP_WKSTA,
                    0,
                    null_mut(),
                    null_mut(),
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                LsaICLookupSids(
                    policy,
                    1,
                    &ok_sid,
                    &mut d,
                    &mut s,
                    LSAP_LOOKUP_WKSTA,
                    0,
                    &mut mapped,
                    &mut mapped,
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!((d as usize, s as usize), (0x7777, 0x8888));

            // Malformed UNICODE_STRING (odd Length, Length > MaximumLength, NULL buffer) and bad SID.
            let mut bad_desc = desc;
            bad_desc[0] = 5; // odd length
            assert_eq!(
                LsaICLookupNames(
                    policy,
                    0,
                    1,
                    bad_desc.as_ptr(),
                    &mut d,
                    &mut s,
                    LSAP_LOOKUP_WKSTA,
                    0,
                    &mut mapped,
                    null_mut(),
                ),
                STATUS_INVALID_PARAMETER
            );
            let bad_sid_bytes = [1u8, 16, 0, 0, 0, 0, 0, 5];
            let bad_sid_ptr = bad_sid_bytes.as_ptr();
            assert_eq!(
                LsaICLookupSids(
                    policy,
                    1,
                    &bad_sid_ptr,
                    &mut d,
                    &mut s,
                    LSAP_LOOKUP_WKSTA,
                    0,
                    &mut mapped,
                    null_mut(),
                ),
                STATUS_INVALID_SID
            );

            // Guard pages (PAGE_NOACCESS and PAGE_READONLY).
            let mem = VirtualAlloc(null_mut(), PAGE_STRIDE * 2, MEM_RESERVE | MEM_COMMIT, PAGE_READWRITE);
            assert!(!mem.is_null());
            let mut old_prot = 0u32;
            let guard = (mem as *mut u8).add(PAGE_STRIDE);
            assert_ne!(VirtualProtect(guard.cast(), PAGE_STRIDE, PAGE_NOACCESS, &mut old_prot), 0);

            // Straddling input descriptor / output slot fails cleanly.
            assert_eq!(
                LsaICLookupNames(
                    policy,
                    0,
                    1,
                    guard.sub(8),
                    &mut d,
                    &mut s,
                    LSAP_LOOKUP_WKSTA,
                    0,
                    &mut mapped,
                    null_mut(),
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                LsaICLookupNames(
                    policy,
                    0,
                    1,
                    desc.as_ptr(),
                    guard.sub(4).cast(),
                    &mut s,
                    LSAP_LOOKUP_WKSTA,
                    0,
                    &mut mapped,
                    null_mut(),
                ),
                STATUS_INVALID_PARAMETER
            );
            assert_eq!(
                LsaICLookupSids(
                    policy,
                    1,
                    guard.sub(4).cast(),
                    &mut d,
                    &mut s,
                    LSAP_LOOKUP_WKSTA,
                    0,
                    &mut mapped,
                    null_mut(),
                ),
                STATUS_INVALID_PARAMETER
            );

            // Read-only output page rejected.
            assert_ne!(VirtualProtect(guard.cast(), PAGE_STRIDE, PAGE_READONLY, &mut old_prot), 0);
            assert_eq!(
                LsaICLookupSids(
                    policy,
                    1,
                    &ok_sid,
                    guard.cast(),
                    &mut s,
                    LSAP_LOOKUP_WKSTA,
                    0,
                    &mut mapped,
                    null_mut(),
                ),
                STATUS_INVALID_PARAMETER
            );

            assert_ne!(VirtualFree(mem, 0, MEM_RELEASE), 0);
            assert_eq!(LsaClose(limited), STATUS_SUCCESS);
            assert_eq!(LsaClose(policy), STATUS_SUCCESS);
        }
    }
}
