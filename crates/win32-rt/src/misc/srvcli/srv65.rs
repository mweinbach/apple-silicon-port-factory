//! Guest-local `Local*` MIDL/NDR client wrappers for `srvcli.dll`, backed by
//! the existing guest server operations in `crate::misc::netapi32`.
//!
//! # Factual ABI and behavior evidence
//! - **Verified retail Windows x64 `srvcli.dll`
//!   (`6170dddf6a03b2b3e9520e301fb3a06fae7fb4c617b2c7d7cceb2160e829fd4d`)**:
//!   - Read-only static disassembly (`llvm-objdump -d`) and embedded MIDL
//!     `MIDL_STUBLESS_PROXY_INFO` (`RVA 0x10000`, interface
//!     `4b324fc8-1670-01d3-1278-5a47bf6ee188` v3.0 = `[MS-SRVS]`) DCE NDR32
//!     (`RVA 0x174d2` / `0x18720` / `0x163a2`) and NDR64 (`RVA 0x14a20`) tables:
//!   - `MIDL_STUB_DESC` (`RVA 0x10050`):
//!     - `pfnAllocate` (`RVA 0x3660`) tail-jumps to `LocalAlloc(LPTR=0x40, size)`.
//!     - `pfnFree` (`RVA 0x39d0`) tail-jumps to `LocalFree(ptr)`.
//!     - Every `[out]` struct/array pointer carries `FC_ALLOCATE_ALL_NODES`
//!       (`attr = 0x01`), so each returned buffer is a single contiguous
//!       `LocalAlloc(LPTR, ...)` allocation freeable by `LocalFree` or
//!       `NetApiBufferFree`.
//!   - Exact Win64 signatures and RPC opnums verified from prologue register
//!     moves, `NdrClientCall3` stack staging, and NDR32/NDR64 descriptors:
//!     - `LocalAliasGet` (`RVA 0x5210`, op `0x45`):
//!       `(alias_name: LPCWSTR, bufptr: *mut *mut u8) -> DWORD`; client passes
//!       `NULL` for RPC `param[0]` (servername); outputs 24-byte
//!       `SERVER_ALIAS_INFO_0` (same NDR64 descriptor `0x180010130` as
//!       `NetServerAliasAdd`/`Del`/`Enum`).
//!     - `LocalShareEnum` (`RVA 0x66e0` -> `LocalShareEnumEx` with `flags = 0`)
//!       and `LocalShareEnumEx` (`RVA 0x6710`, op `0x40`):
//!       `([flags: DWORD], bufptr: *mut *mut u8, entriesread: *mut DWORD,
//!       totalentries: *mut DWORD, resume_handle: *mut DWORD) -> DWORD`; client
//!       passes `NULL` for RPC `param[0]`; array element is 120-byte
//!       `LocalShareInfo` (`0x180011390`, `SHARE_INFO_503` prefix + 5 DWORDs +
//!       16-byte `GUID` + 4-byte tail pad).
//!     - `LocalShareGetInfo` (`RVA 0x6860` -> `LocalShareGetInfoEx` with `flags = 0`)
//!       and `LocalShareGetInfoEx` (`RVA 0x6890`, op `0x41`):
//!       `([flags: DWORD], scope_name: LPCWSTR, netname: LPCWSTR,
//!       options: DWORD, bufptr: *mut *mut u8) -> DWORD`; client passes `NULL`
//!       for RPC `param[0]`; outputs 120-byte `LocalShareInfo`.
//!     - `LocalShareAdd` (`RVA 0x63b0`, op `0x43`):
//!       `(share_info: *mut u8, flags: DWORD, options: DWORD,
//!       out_share_info: *mut *mut u8, parm_err: *mut DWORD) -> DWORD`; client
//!       passes `NULL` for RPC `param[0]`; when `*(share_info + 0x48)` (SD) is
//!       `NULL`, zeroes `*(u32*)(share_info + 0x40)`; when non-`NULL`, validates
//!       via `RtlValidSecurityDescriptor` and `RtlMakeSelfRelativeSD` (reporting
//!       `*parm_err = 501` / `ERROR_INVALID_PARAMETER` on invalid SDs) and
//!       restores `*(share_info + 0x48)` on return.
//!     - `LocalShareSetInfo` (`RVA 0x6990`, op `0x42`):
//!       `(share_info: *mut u8, parm_err: *mut DWORD) -> DWORD`; client passes
//!       `NULL` for RPC `param[0]` and runs the same client-side SD validation
//!       and restoration on `share_info + 0x40` / `+0x48`.
//!     - `LocalShareDelEx` (`RVA 0x6610`, op `0x44`):
//!       `(scope_name: LPCWSTR, netname: LPCWSTR) -> DWORD`; client passes
//!       `NULL` for RPC `param[0]`.
//!
//! # Scope and limits
//! - Strictly guest-local and offline: all state is delegated to the existing
//!   in-process `netapi32` share and alias catalogs.
//! - Security descriptors supplied to `LocalShareAdd` / `LocalShareSetInfo` are
//!   validated via `RtlValidSecurityDescriptor` + `RtlMakeSelfRelativeSD`; valid
//!   non-NULL descriptors return `ERROR_NOT_SUPPORTED` instead of being silently
//!   dropped (matching `netapi32::NetShareAdd` / `NetShareSetInfo`).
//! - Unknown non-zero extended `flags` / `options` / extended share-property
//!   DWORDs return `ERROR_NOT_SUPPORTED` rather than faking support.
//! - Preserves thread `LastError` across all paths and uses bounded, unaligned,
//!   4 KiB subpage-aware guest I/O (`crate::kernel32::guest`).
//!
//! SPDX-License-Identifier: LGPL-2.1-or-later

use crate::kernel32::guest;
use crate::kernel32::memory::{LocalAlloc, LocalFree};
use crate::misc::netapi32::aliases::{NetServerAliasEnum, ServerAliasInfo0};
use crate::misc::netapi32::{
    NetApiBufferFree, NetShareAdd,
    NetShareDelEx, NetShareEnum, NetShareGetInfo, NetShareSetInfo, NetpwNameCompare,
    ShareInfo503, MAX_PREFERRED_LENGTH, NERR_NET_NAME_NOT_FOUND, NERR_SUCCESS,
};
use crate::ntdll::{RtlMakeSelfRelativeSD, RtlValidSecurityDescriptor, STATUS_BUFFER_TOO_SMALL};
use crate::strings::read_wide_units_z;
use crate::teb::{last_error, set_last_error};
use crate::types::err::{
    ERROR_INVALID_PARAMETER, ERROR_MORE_DATA, ERROR_NOACCESS,
    ERROR_NOT_ENOUGH_MEMORY, ERROR_NOT_FOUND, ERROR_NOT_SUPPORTED,
};
use crate::types::{DWORD, GUID, LPCWSTR, LPWSTR};
use std::mem::{offset_of, size_of};
use std::ptr::{null, null_mut};

const LPTR: u32 = 0x0040;
const ERROR_BAD_NET_RESP: DWORD = 58;
const SHARE_SEC_DESC_PARMNUM: DWORD = 501;
const NAMETYPE_COMPUTER: DWORD = 4;
const MAX_WIDE_UNITS: usize = 1024;
const ZERO_GUID: GUID = GUID {
    data1: 0,
    data2: 0,
    data3: 0,
    data4: [0; 8],
};

// ---------------------------------------------------------------------------
// NDR64-verified Win64 structures (srvcli.dll 6170dddf...)
// ---------------------------------------------------------------------------

/// 120-byte `LocalShare*` record (NDR64 `FC64_CONF_BOGUS_STRUCT` at RVA
/// `0x11390`, align 8, memsize 120): exact 80-byte `SHARE_INFO_503` prefix
/// followed by 5 `DWORD` properties and a 16-byte `GUID`.
#[repr(C)]
#[derive(Clone, Copy)]
pub struct LocalShareInfo {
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
    pub shi503_security_descriptor: *mut u8,
    pub share_flags: DWORD,
    pub ca_timeout: DWORD,
    pub ext_flags: DWORD,
    pub caching_mode: DWORD,
    pub qos_flags: DWORD,
    pub guid: GUID,
}

const _: () = {
    // ServerAliasInfo0 (NDR64 RVA 0x10130, 24 bytes)
    assert!(size_of::<ServerAliasInfo0>() == 24);
    assert!(offset_of!(ServerAliasInfo0, srvai0_alias) == 0x00);
    assert!(offset_of!(ServerAliasInfo0, srvai0_target) == 0x08);
    assert!(offset_of!(ServerAliasInfo0, srvai0_default) == 0x10);
    assert!(offset_of!(ServerAliasInfo0, srvai0_reserved) == 0x14);

    // LocalShareInfo (NDR64 RVA 0x11390, 120 bytes)
    assert!(size_of::<LocalShareInfo>() == 120);
    assert!(offset_of!(LocalShareInfo, shi503_netname) == 0x00);
    assert!(offset_of!(LocalShareInfo, shi503_type) == 0x08);
    assert!(offset_of!(LocalShareInfo, shi503_remark) == 0x10);
    assert!(offset_of!(LocalShareInfo, shi503_permissions) == 0x18);
    assert!(offset_of!(LocalShareInfo, shi503_max_uses) == 0x1c);
    assert!(offset_of!(LocalShareInfo, shi503_current_uses) == 0x20);
    assert!(offset_of!(LocalShareInfo, shi503_path) == 0x28);
    assert!(offset_of!(LocalShareInfo, shi503_passwd) == 0x30);
    assert!(offset_of!(LocalShareInfo, shi503_servername) == 0x38);
    assert!(offset_of!(LocalShareInfo, shi503_reserved) == 0x40);
    assert!(offset_of!(LocalShareInfo, shi503_security_descriptor) == 0x48);
    assert!(offset_of!(LocalShareInfo, share_flags) == 0x50);
    assert!(offset_of!(LocalShareInfo, ca_timeout) == 0x54);
    assert!(offset_of!(LocalShareInfo, ext_flags) == 0x58);
    assert!(offset_of!(LocalShareInfo, caching_mode) == 0x5c);
    assert!(offset_of!(LocalShareInfo, qos_flags) == 0x60);
    assert!(offset_of!(LocalShareInfo, guid) == 0x64);
};

// ---------------------------------------------------------------------------
// RAII LastError preservation and checked guest memory helpers
// ---------------------------------------------------------------------------

struct PreserveLastError(u32);

impl PreserveLastError {
    fn new() -> Self {
        Self(last_error())
    }
}

impl Drop for PreserveLastError {
    fn drop(&mut self) {
        set_last_error(self.0);
    }
}

unsafe fn check_out_ptr<T>(ptr: *mut T, required: bool) -> Result<(), DWORD> {
    if ptr.is_null() {
        return if required {
            Err(ERROR_INVALID_PARAMETER)
        } else {
            Ok(())
        };
    }
    if !guest::writable(ptr, size_of::<T>()) {
        return Err(ERROR_NOACCESS);
    }
    Ok(())
}

unsafe fn read_u32(ptr: *const DWORD) -> Result<DWORD, DWORD> {
    guest::read::<4>(ptr.cast()).map(u32::from_le_bytes)
}

unsafe fn write_u32(ptr: *mut DWORD, value: DWORD) -> Result<(), DWORD> {
    guest::write(ptr, &value.to_le_bytes())
}

unsafe fn write_ptr(ptr: *mut *mut u8, value: *mut u8) -> Result<(), DWORD> {
    guest::write(ptr, &(value as usize as u64).to_le_bytes())
}

unsafe fn read_opt_wide_z(ptr: LPCWSTR, limit: usize) -> Result<Option<Vec<u16>>, DWORD> {
    if ptr.is_null() {
        return Ok(None);
    }
    let mut units = guest::wide(ptr, limit)?;
    units.push(0);
    Ok(Some(units))
}

unsafe fn read_req_wide_z(ptr: LPCWSTR, limit: usize) -> Result<Vec<u16>, DWORD> {
    if ptr.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut units = guest::wide(ptr, limit)?;
    if units.is_empty() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    units.push(0);
    Ok(units)
}

fn as_lpcwstr(opt: &Option<Vec<u16>>) -> LPCWSTR {
    match opt {
        Some(v) => v.as_ptr(),
        None => null(),
    }
}

fn as_lpwstr_mut(opt: &mut Option<Vec<u16>>) -> LPWSTR {
    match opt {
        Some(v) => v.as_mut_ptr(),
        None => null_mut(),
    }
}

fn is_unscoped_units(opt: &Option<Vec<u16>>) -> bool {
    match opt {
        None => true,
        Some(v) => {
            let content = v.strip_suffix(&[0]).unwrap_or(v);
            content.is_empty() || content == [u16::from(b'*')]
        }
    }
}

/// `[allocate(all_nodes)]` packer backed by `LocalAlloc(LPTR, total_bytes)`,
/// matching `srvcli.dll!MIDL_user_allocate` (`RVA 0x3660`) so returned blocks
/// can be freed via either `LocalFree` or `NetApiBufferFree`.
struct LocalBufPacker {
    base: *mut u8,
    capacity: usize,
    cursor: usize,
}

impl LocalBufPacker {
    unsafe fn alloc(total_bytes: usize, header_bytes: usize) -> Result<Self, DWORD> {
        if header_bytes > total_bytes || total_bytes == 0 {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let raw = LocalAlloc(LPTR, total_bytes);
        if raw.is_null() {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        Ok(Self {
            base: raw.cast::<u8>(),
            capacity: total_bytes,
            cursor: header_bytes,
        })
    }

    fn base(&self) -> *mut u8 {
        self.base
    }

    unsafe fn push_units_z(&mut self, units: &[u16]) -> Result<LPWSTR, DWORD> {
        let content = units.strip_suffix(&[0]).unwrap_or(units);
        let bytes = (content.len() + 1)
            .checked_mul(size_of::<u16>())
            .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        let end = self
            .cursor
            .checked_add(bytes)
            .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        if end > self.capacity {
            return Err(ERROR_NOT_ENOUGH_MEMORY);
        }
        let dst = self.base.add(self.cursor).cast::<u16>();
        for (i, &u) in content.iter().enumerate() {
            dst.add(i).write_unaligned(u);
        }
        dst.add(content.len()).write_unaligned(0);
        self.cursor = end;
        Ok(dst)
    }

    fn into_raw(self) -> *mut u8 {
        let ptr = self.base;
        std::mem::forget(self);
        ptr
    }
}

impl Drop for LocalBufPacker {
    fn drop(&mut self) {
        if !self.base.is_null() {
            unsafe {
                LocalFree(self.base.cast());
            }
        }
    }
}

fn wide_units_bytes(units: &[u16]) -> Option<usize> {
    let content = units.strip_suffix(&[0]).unwrap_or(units);
    content.len().checked_add(1)?.checked_mul(size_of::<u16>())
}

// ---------------------------------------------------------------------------
// Share conversion and client-side SD validation helpers
// ---------------------------------------------------------------------------

struct OwnedShare503 {
    netname: Vec<u16>,
    share_type: DWORD,
    remark: Vec<u16>,
    permissions: DWORD,
    max_uses: DWORD,
    current_uses: DWORD,
    path: Option<Vec<u16>>,
    servername: Vec<u16>,
}

unsafe fn extract_share503(src: *const ShareInfo503) -> OwnedShare503 {
    let row = src.read_unaligned();
    let netname = read_wide_units_z(row.shi503_netname, MAX_WIDE_UNITS);
    let remark = read_wide_units_z(row.shi503_remark, MAX_WIDE_UNITS);
    let path = if row.shi503_path.is_null() {
        None
    } else {
        Some(read_wide_units_z(row.shi503_path, MAX_WIDE_UNITS))
    };
    let servername = if row.shi503_servername.is_null() {
        vec![u16::from(b'*')]
    } else {
        read_wide_units_z(row.shi503_servername, MAX_WIDE_UNITS)
    };
    OwnedShare503 {
        netname,
        share_type: row.shi503_type,
        remark,
        permissions: row.shi503_permissions,
        max_uses: row.shi503_max_uses,
        current_uses: row.shi503_current_uses,
        path,
        servername,
    }
}

unsafe fn pack_local_shares(rows: &[OwnedShare503]) -> Result<*mut u8, DWORD> {
    if rows.is_empty() {
        return Ok(null_mut());
    }
    let header_bytes = rows
        .len()
        .checked_mul(size_of::<LocalShareInfo>())
        .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let mut total_bytes = header_bytes;
    for row in rows {
        total_bytes = total_bytes
            .checked_add(wide_units_bytes(&row.netname).ok_or(ERROR_NOT_ENOUGH_MEMORY)?)
            .and_then(|n| n.checked_add(wide_units_bytes(&row.remark)?))
            .and_then(|n| n.checked_add(wide_units_bytes(&row.servername)?))
            .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        if let Some(ref p) = row.path {
            total_bytes = total_bytes
                .checked_add(wide_units_bytes(p).ok_or(ERROR_NOT_ENOUGH_MEMORY)?)
                .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
        }
    }
    let mut packer = LocalBufPacker::alloc(total_bytes, header_bytes)?;
    for (i, row) in rows.iter().enumerate() {
        let netname = packer.push_units_z(&row.netname)?;
        let remark = packer.push_units_z(&row.remark)?;
        let path = match row.path {
            Some(ref p) => packer.push_units_z(p)?,
            None => null_mut(),
        };
        let servername = packer.push_units_z(&row.servername)?;
        let item = LocalShareInfo {
            shi503_netname: netname,
            shi503_type: row.share_type,
            shi503_remark: remark,
            shi503_permissions: row.permissions,
            shi503_max_uses: row.max_uses,
            shi503_current_uses: row.current_uses,
            shi503_path: path,
            shi503_passwd: null_mut(),
            shi503_servername: servername,
            shi503_reserved: 0,
            shi503_security_descriptor: null_mut(),
            share_flags: 0,
            ca_timeout: 0,
            ext_flags: 0,
            caching_mode: 0,
            qos_flags: 0,
            guid: ZERO_GUID,
        };
        packer
            .base()
            .add(i * size_of::<LocalShareInfo>())
            .cast::<LocalShareInfo>()
            .write_unaligned(item);
    }
    Ok(packer.into_raw())
}

/// Mirrors `srvcli.dll`'s client-side security descriptor validation in
/// `LocalShareAdd` (`RVAs 0x63f5..0x64b1`) and `LocalShareSetInfo`
/// (`RVAs 0x69cb..0x6a8c`):
/// - `NULL` SD zeroes `*(u32*)(share_info + 0x40)` and proceeds.
/// - Non-`NULL` SD is validated via `RtlValidSecurityDescriptor` and
///   `RtlMakeSelfRelativeSD` (allocating + freeing a temporary `LocalAlloc`
///   copy); invalid descriptors write `*parm_err = 501` and return
///   `ERROR_INVALID_PARAMETER`; valid non-NULL descriptors write the
///   self-relative byte length to `+0x40`, leave `+0x48` restored, and return
///   `ERROR_NOT_SUPPORTED` because the guest share catalog does not persist
///   share security descriptors.
unsafe fn validate_share_sd(
    share_info: *mut u8,
    sd_ptr: *mut u8,
    parm_err: *mut DWORD,
) -> Result<(), DWORD> {
    let sd_len_field = share_info.add(offset_of!(LocalShareInfo, shi503_reserved));
    if sd_ptr.is_null() {
        guest::write(sd_len_field, &0u32.to_le_bytes())?;
        return Ok(());
    }
    if RtlValidSecurityDescriptor(sd_ptr.cast_const()) == 0 {
        if !parm_err.is_null() {
            let _ = write_u32(parm_err, SHARE_SEC_DESC_PARMNUM);
        }
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut sd_len: u32 = 0;
    let probe = RtlMakeSelfRelativeSD(sd_ptr.cast_const(), null_mut(), &mut sd_len);
    if probe != STATUS_BUFFER_TOO_SMALL || sd_len == 0 {
        if !parm_err.is_null() {
            let _ = write_u32(parm_err, SHARE_SEC_DESC_PARMNUM);
        }
        return Err(ERROR_INVALID_PARAMETER);
    }
    let tmp = LocalAlloc(LPTR, sd_len as usize);
    if tmp.is_null() {
        return Err(ERROR_NOT_ENOUGH_MEMORY);
    }
    let st = RtlMakeSelfRelativeSD(sd_ptr.cast_const(), tmp.cast(), &mut sd_len);
    LocalFree(tmp);
    if st < 0 {
        if !parm_err.is_null() {
            let _ = write_u32(parm_err, SHARE_SEC_DESC_PARMNUM);
        }
        return Err(ERROR_INVALID_PARAMETER);
    }
    guest::write(sd_len_field, &sd_len.to_le_bytes())?;
    log::warn!("srvcli!LocalShare*: security descriptors unsupported in guest share catalog");
    Err(ERROR_NOT_SUPPORTED)
}

unsafe fn read_local_share_input(share_info: *mut u8) -> Result<LocalShareInfo, DWORD> {
    if share_info.is_null() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if !guest::writable(share_info, size_of::<LocalShareInfo>()) {
        return Err(ERROR_NOACCESS);
    }
    let raw = guest::read::<{ size_of::<LocalShareInfo>() }>(share_info.cast_const())?;
    Ok(raw.as_ptr().cast::<LocalShareInfo>().read_unaligned())
}

fn has_unsupported_share_ext(info: &LocalShareInfo) -> bool {
    (info.share_flags | info.ca_timeout | info.ext_flags | info.caching_mode | info.qos_flags) != 0
        || info.guid.data1 != 0 || info.guid.data2 != 0 || info.guid.data3 != 0
        || info.guid.data4 != [0; 8]
}

// ---------------------------------------------------------------------------
// Group 1: LocalAliasGet (RVA 0x5210, opnum 0x45)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn LocalAliasGet(
    alias_name: LPCWSTR,
    bufptr: *mut *mut u8,
) -> DWORD {
    let _le = PreserveLastError::new();
    if let Err(code) = check_out_ptr(bufptr, true) {
        return code;
    }
    if let Err(code) = write_ptr(bufptr, null_mut()) {
        return code;
    }
    let wanted_z = match read_req_wide_z(alias_name, MAX_WIDE_UNITS) {
        Ok(v) => v,
        Err(code) => return code,
    };

    let mut raw: *mut u8 = null_mut();
    let mut read_count: DWORD = 0;
    let mut total_count: DWORD = 0;
    let rc = NetServerAliasEnum(
        null(),
        0,
        &mut raw,
        MAX_PREFERRED_LENGTH,
        &mut read_count,
        &mut total_count,
        null_mut(),
    );
    if rc != NERR_SUCCESS {
        if !raw.is_null() {
            NetApiBufferFree(raw.cast());
        }
        return rc;
    }

    let mut matched: Option<(Vec<u16>, Vec<u16>, u8, DWORD)> = None;
    if !raw.is_null() {
        let base = raw.cast::<ServerAliasInfo0>();
        for i in 0..(read_count as usize) {
            let item = base.add(i).read_unaligned();
            if item.srvai0_alias.is_null() {
                continue;
            }
            if NetpwNameCompare(
                item.srvai0_alias.cast_const(),
                wanted_z.as_ptr(),
                NAMETYPE_COMPUTER,
                0,
            ) == 0
            {
                let a = read_wide_units_z(item.srvai0_alias, MAX_WIDE_UNITS);
                let t = if item.srvai0_target.is_null() {
                    Vec::new()
                } else {
                    read_wide_units_z(item.srvai0_target, MAX_WIDE_UNITS)
                };
                matched = Some((a, t, item.srvai0_default, item.srvai0_reserved));
                break;
            }
        }
        NetApiBufferFree(raw.cast());
    }

    let Some((alias_u, target_u, is_default, reserved)) = matched else {
        return ERROR_NOT_FOUND;
    };

    let header_bytes = size_of::<ServerAliasInfo0>();
    let Some(total_bytes) = header_bytes
        .checked_add(match wide_units_bytes(&alias_u) {
            Some(n) => n,
            None => return ERROR_NOT_ENOUGH_MEMORY,
        })
        .and_then(|n| n.checked_add(wide_units_bytes(&target_u)?))
    else {
        return ERROR_NOT_ENOUGH_MEMORY;
    };

    let mut packer = match LocalBufPacker::alloc(total_bytes, header_bytes) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let alias_ptr = match packer.push_units_z(&alias_u) {
        Ok(p) => p,
        Err(code) => return code,
    };
    let target_ptr = match packer.push_units_z(&target_u) {
        Ok(p) => p,
        Err(code) => return code,
    };
    packer
        .base()
        .cast::<ServerAliasInfo0>()
        .write_unaligned(ServerAliasInfo0 {
            srvai0_alias: alias_ptr,
            srvai0_target: target_ptr,
            srvai0_default: is_default,
            srvai0_reserved: reserved,
        });

    let out = packer.into_raw();
    if let Err(code) = write_ptr(bufptr, out) {
        LocalFree(out.cast());
        return code;
    }
    NERR_SUCCESS
}

// ---------------------------------------------------------------------------
// Group 4: LocalShare* (RVAs 0x63b0..0x6bac, opnums 0x40..0x44)
// ---------------------------------------------------------------------------

pub unsafe extern "win64" fn LocalShareEnum(
    bufptr: *mut *mut u8,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resume_handle: *mut DWORD,
) -> DWORD {
    LocalShareEnumEx(0, bufptr, entriesread, totalentries, resume_handle)
}

pub unsafe extern "win64" fn LocalShareEnumEx(
    flags: DWORD,
    bufptr: *mut *mut u8,
    entriesread: *mut DWORD,
    totalentries: *mut DWORD,
    resume_handle: *mut DWORD,
) -> DWORD {
    let _le = PreserveLastError::new();
    if let Err(code) = check_out_ptr(bufptr, true)
        .and_then(|_| check_out_ptr(entriesread, true))
        .and_then(|_| check_out_ptr(totalentries, true))
        .and_then(|_| check_out_ptr(resume_handle, false))
    {
        return code;
    }
    if let Err(code) = write_ptr(bufptr, null_mut())
        .and_then(|_| write_u32(entriesread, 0))
        .and_then(|_| write_u32(totalentries, 0))
    {
        return code;
    }
    if flags != 0 {
        return ERROR_NOT_SUPPORTED;
    }

    let mut local_resume: DWORD = if resume_handle.is_null() {
        0
    } else {
        match read_u32(resume_handle) {
            Ok(v) => v,
            Err(code) => return code,
        }
    };

    let mut raw: *mut u8 = null_mut();
    let mut read_count: DWORD = 0;
    let mut total_count: DWORD = 0;
    let rc = NetShareEnum(
        null(),
        503,
        &mut raw,
        MAX_PREFERRED_LENGTH,
        &mut read_count,
        &mut total_count,
        &mut local_resume,
    );
    if rc != NERR_SUCCESS && rc != ERROR_MORE_DATA {
        if !raw.is_null() {
            NetApiBufferFree(raw.cast());
        }
        return rc;
    }
    if read_count == 0 || raw.is_null() {
        if !raw.is_null() {
            NetApiBufferFree(raw.cast());
        }
        let _ = write_u32(totalentries, total_count);
        if !resume_handle.is_null() {
            let _ = write_u32(resume_handle, local_resume);
        }
        return if rc == ERROR_MORE_DATA {
            ERROR_BAD_NET_RESP
        } else {
            rc
        };
    }

    let mut rows = Vec::with_capacity(read_count as usize);
    let base = raw.cast::<ShareInfo503>();
    for i in 0..(read_count as usize) {
        rows.push(extract_share503(base.add(i)));
    }
    NetApiBufferFree(raw.cast());

    let packed = match pack_local_shares(&rows) {
        Ok(p) => p,
        Err(code) => return code,
    };
    if let Err(code) = write_ptr(bufptr, packed)
        .and_then(|_| write_u32(entriesread, read_count))
        .and_then(|_| write_u32(totalentries, total_count))
    {
        LocalFree(packed.cast());
        return code;
    }
    if !resume_handle.is_null() {
        let _ = write_u32(resume_handle, local_resume);
    }
    rc
}

pub unsafe extern "win64" fn LocalShareGetInfo(
    scope_name: LPCWSTR,
    netname: LPCWSTR,
    options: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    LocalShareGetInfoEx(0, scope_name, netname, options, bufptr)
}

pub unsafe extern "win64" fn LocalShareGetInfoEx(
    flags: DWORD,
    scope_name: LPCWSTR,
    netname: LPCWSTR,
    options: DWORD,
    bufptr: *mut *mut u8,
) -> DWORD {
    let _le = PreserveLastError::new();
    if let Err(code) = check_out_ptr(bufptr, true) {
        return code;
    }
    if let Err(code) = write_ptr(bufptr, null_mut()) {
        return code;
    }
    let scope_z = match read_opt_wide_z(scope_name, MAX_WIDE_UNITS) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let netname_z = match read_req_wide_z(netname, MAX_WIDE_UNITS) {
        Ok(v) => v,
        Err(code) => return code,
    };
    if flags != 0 || options != 0 {
        return ERROR_NOT_SUPPORTED;
    }
    if !is_unscoped_units(&scope_z) {
        return NERR_NET_NAME_NOT_FOUND;
    }

    let mut raw: *mut u8 = null_mut();
    let rc = NetShareGetInfo(null(), netname_z.as_ptr(), 503, &mut raw);
    if rc != NERR_SUCCESS {
        if !raw.is_null() {
            NetApiBufferFree(raw.cast());
        }
        return rc;
    }
    if raw.is_null() {
        return ERROR_NOT_ENOUGH_MEMORY;
    }
    let owned = extract_share503(raw.cast::<ShareInfo503>());
    NetApiBufferFree(raw.cast());

    let packed = match pack_local_shares(&[owned]) {
        Ok(p) => p,
        Err(code) => return code,
    };
    if let Err(code) = write_ptr(bufptr, packed) {
        LocalFree(packed.cast());
        return code;
    }
    NERR_SUCCESS
}

pub unsafe extern "win64" fn LocalShareAdd(
    share_info: *mut u8,
    flags: DWORD,
    options: DWORD,
    out_share_info: *mut *mut u8,
    parm_err: *mut DWORD,
) -> DWORD {
    let _le = PreserveLastError::new();
    if let Err(code) = check_out_ptr(parm_err, false).and_then(|_| check_out_ptr(out_share_info, false))
    {
        return code;
    }
    if !parm_err.is_null() {
        if let Err(code) = write_u32(parm_err, 0) {
            return code;
        }
    }
    if !out_share_info.is_null() {
        if let Err(code) = write_ptr(out_share_info, null_mut()) {
            return code;
        }
    }

    let info = match read_local_share_input(share_info) {
        Ok(v) => v,
        Err(code) => return code,
    };
    if let Err(code) = validate_share_sd(share_info, info.shi503_security_descriptor, parm_err) {
        return code;
    }
    if flags != 0 || options != 0 || has_unsupported_share_ext(&info) {
        return ERROR_NOT_SUPPORTED;
    }

    let mut netname_z = match read_opt_wide_z(info.shi503_netname.cast_const(), MAX_WIDE_UNITS) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let mut remark_z = match read_opt_wide_z(info.shi503_remark.cast_const(), MAX_WIDE_UNITS) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let mut path_z = match read_opt_wide_z(info.shi503_path.cast_const(), MAX_WIDE_UNITS) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let mut passwd_z = match read_opt_wide_z(info.shi503_passwd.cast_const(), MAX_WIDE_UNITS) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let mut scope_z = match read_opt_wide_z(info.shi503_servername.cast_const(), MAX_WIDE_UNITS) {
        Ok(v) => v,
        Err(code) => return code,
    };
    // Empty non-NULL scope means unscoped, matching NULL / "*".
    if is_unscoped_units(&scope_z) {
        scope_z = None;
    }

    let s503 = ShareInfo503 {
        shi503_netname: as_lpwstr_mut(&mut netname_z),
        shi503_type: info.shi503_type,
        shi503_remark: as_lpwstr_mut(&mut remark_z),
        shi503_permissions: info.shi503_permissions,
        shi503_max_uses: info.shi503_max_uses,
        shi503_current_uses: info.shi503_current_uses,
        shi503_path: as_lpwstr_mut(&mut path_z),
        shi503_passwd: as_lpwstr_mut(&mut passwd_z),
        shi503_servername: as_lpwstr_mut(&mut scope_z),
        shi503_reserved: 0,
        shi503_security_descriptor: null_mut(),
    };
    let mut local_parm_err: DWORD = 0;
    let rc = NetShareAdd(null(), 503, (&raw const s503).cast(), &mut local_parm_err);
    if !parm_err.is_null() {
        let _ = write_u32(parm_err, local_parm_err);
    }
    if rc != NERR_SUCCESS {
        return rc;
    }

    if !out_share_info.is_null() {
        let get_rc = LocalShareGetInfoEx(0, null(), as_lpcwstr(&netname_z), 0, out_share_info);
        if get_rc != NERR_SUCCESS {
            return get_rc;
        }
    }
    NERR_SUCCESS
}

pub unsafe extern "win64" fn LocalShareSetInfo(
    share_info: *mut u8,
    parm_err: *mut DWORD,
) -> DWORD {
    let _le = PreserveLastError::new();
    if let Err(code) = check_out_ptr(parm_err, false) {
        return code;
    }
    if !parm_err.is_null() {
        if let Err(code) = write_u32(parm_err, 0) {
            return code;
        }
    }

    let info = match read_local_share_input(share_info) {
        Ok(v) => v,
        Err(code) => return code,
    };
    if let Err(code) = validate_share_sd(share_info, info.shi503_security_descriptor, parm_err) {
        return code;
    }
    if has_unsupported_share_ext(&info) {
        return ERROR_NOT_SUPPORTED;
    }

    let mut netname_z = match read_req_wide_z(info.shi503_netname.cast_const(), MAX_WIDE_UNITS) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let mut remark_z = match read_opt_wide_z(info.shi503_remark.cast_const(), MAX_WIDE_UNITS) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let mut scope_z = match read_opt_wide_z(info.shi503_servername.cast_const(), MAX_WIDE_UNITS) {
        Ok(v) => v,
        Err(code) => return code,
    };
    if is_unscoped_units(&scope_z) {
        scope_z = None;
    }

    let s503 = ShareInfo503 {
        shi503_netname: netname_z.as_mut_ptr(),
        shi503_type: info.shi503_type,
        shi503_remark: as_lpwstr_mut(&mut remark_z),
        shi503_permissions: info.shi503_permissions,
        shi503_max_uses: info.shi503_max_uses,
        shi503_current_uses: info.shi503_current_uses,
        shi503_path: null_mut(),
        shi503_passwd: null_mut(),
        shi503_servername: as_lpwstr_mut(&mut scope_z),
        shi503_reserved: 0,
        shi503_security_descriptor: null_mut(),
    };
    let mut local_parm_err: DWORD = 0;
    let rc = NetShareSetInfo(
        null(),
        netname_z.as_ptr(),
        503,
        (&raw const s503).cast(),
        &mut local_parm_err,
    );
    if !parm_err.is_null() {
        let _ = write_u32(parm_err, local_parm_err);
    }
    rc
}

pub unsafe extern "win64" fn LocalShareDelEx(scope_name: LPCWSTR, netname: LPCWSTR) -> DWORD {
    let _le = PreserveLastError::new();
    let scope_z = match read_opt_wide_z(scope_name, MAX_WIDE_UNITS) {
        Ok(v) => v,
        Err(code) => return code,
    };
    let mut netname_z = match read_req_wide_z(netname, MAX_WIDE_UNITS) {
        Ok(v) => v,
        Err(code) => return code,
    };
    if !is_unscoped_units(&scope_z) {
        return NERR_NET_NAME_NOT_FOUND;
    }
    let mut star = [u16::from(b'*'), 0];
    let s503 = ShareInfo503 {
        shi503_netname: netname_z.as_mut_ptr(),
        shi503_type: 0,
        shi503_remark: null_mut(),
        shi503_permissions: 0,
        shi503_max_uses: 0,
        shi503_current_uses: 0,
        shi503_path: null_mut(),
        shi503_passwd: null_mut(),
        shi503_servername: star.as_mut_ptr(),
        shi503_reserved: 0,
        shi503_security_descriptor: null_mut(),
    };
    NetShareDelEx(null(), 503, (&raw const s503).cast())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::misc::netapi32::aliases::{NetServerAliasAdd, NetServerAliasDel};
    use crate::misc::netapi32::{STYPE_DISKTREE};
    use crate::ntdll::RtlCreateSecurityDescriptor;
    use crate::strings::{read_wide_z, to_wide_z};
    use crate::types::err::{ERROR_ACCESS_DENIED};

    #[test]
    fn local_alias_get_reads_live_guest_alias_catalog() {
        unsafe {
            set_last_error(0x1234_5678);
            let mut alias = to_wide_z("srv65-alias.local");
            let mut target = to_wide_z("srv65-node");
            let row = ServerAliasInfo0 {
                srvai0_alias: alias.as_mut_ptr(),
                srvai0_target: target.as_mut_ptr(),
                srvai0_default: 1,
                srvai0_reserved: 0,
            };
            assert_eq!(NetServerAliasAdd(null(), 0, (&raw const row).cast()), NERR_SUCCESS);

            let query_upper = to_wide_z("SRV65-ALIAS.LOCAL");
            let missing = to_wide_z("srv65-missing.local");
            let mut out: *mut u8 = null_mut();
            assert_eq!(LocalAliasGet(null(), &mut out), ERROR_INVALID_PARAMETER);
            assert_eq!(LocalAliasGet(query_upper.as_ptr(), null_mut()), ERROR_INVALID_PARAMETER);
            assert_eq!(LocalAliasGet(missing.as_ptr(), &mut out), ERROR_NOT_FOUND);
            assert!(out.is_null());

            assert_eq!(LocalAliasGet(query_upper.as_ptr(), &mut out), NERR_SUCCESS);
            assert!(!out.is_null());
            let got = out.cast::<ServerAliasInfo0>().read_unaligned();
            assert_eq!(read_wide_z(got.srvai0_alias, 64), "srv65-alias.local");
            assert_eq!(read_wide_z(got.srvai0_target, 64), "srv65-node");
            assert_eq!(got.srvai0_default, 1);
            assert_eq!(got.srvai0_reserved, 0);
            assert!(LocalFree(out.cast()).is_null());

            // Also verify NetApiBufferFree compatibility.
            assert_eq!(LocalAliasGet(alias.as_ptr(), &mut out), NERR_SUCCESS);
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            assert_eq!(NetServerAliasDel(null(), 0, (&raw const row).cast()), NERR_SUCCESS);
            assert_eq!(LocalAliasGet(alias.as_ptr(), &mut out), ERROR_NOT_FOUND);
            assert_eq!(last_error(), 0x1234_5678);
        }
    }

    #[test]
    fn local_share_round_trip_sd_validation_and_unaligned_io() {
        unsafe {
            set_last_error(0x2468_1357);
            let mut name = to_wide_z("srv65-share");
            let mut remark = to_wide_z("initial remark");
            let mut remark2 = to_wide_z("updated remark");
            let mut path = to_wide_z(r"C:\srv65");
            let mut star = to_wide_z("*");
            let mut named_scope = to_wide_z("cluster-cap");

            let mut info: LocalShareInfo = std::mem::zeroed();
            info.shi503_netname = name.as_mut_ptr();
            info.shi503_type = STYPE_DISKTREE;
            info.shi503_remark = remark.as_mut_ptr();
            info.shi503_max_uses = 4;
            info.shi503_path = path.as_mut_ptr();
            info.shi503_servername = star.as_mut_ptr();
            info.shi503_reserved = 0xDEAD_BEEF;

            // Place LocalShareInfo at an odd guest offset with canary guards.
            let mut raw_buf = [0x5Au8; size_of::<LocalShareInfo>() + 2];
            let odd = raw_buf.as_mut_ptr().add(1);
            odd.cast::<LocalShareInfo>().write_unaligned(info);

            let mut out: *mut u8 = null_mut();
            let mut parm_err: DWORD = 99;
            assert_eq!(LocalShareAdd(odd, 0, 0, &mut out, &mut parm_err), NERR_SUCCESS);
            assert_eq!(parm_err, 0);
            assert_eq!((raw_buf[0], raw_buf[size_of::<LocalShareInfo>() + 1]), (0x5A, 0x5A));
            // Client stub zeroes shi503_reserved (+0x40) when SD is NULL.
            let after_add = odd.cast::<LocalShareInfo>().read_unaligned();
            assert_eq!(after_add.shi503_reserved, 0);
            assert!(!out.is_null());
            let created = out.cast::<LocalShareInfo>().read_unaligned();
            assert_eq!(read_wide_z(created.shi503_netname, 64), "srv65-share");
            assert_eq!(read_wide_z(created.shi503_remark, 64), "initial remark");
            assert_eq!(read_wide_z(created.shi503_path, 64), r"C:\srv65");
            assert_eq!(read_wide_z(created.shi503_servername, 16), "*");
            assert_eq!(created.shi503_max_uses, 4);
            assert!(LocalFree(out.cast()).is_null());

            // LocalShareGetInfo / LocalShareGetInfoEx
            assert_eq!(
                LocalShareGetInfo(named_scope.as_ptr(), name.as_ptr(), 0, &mut out),
                NERR_NET_NAME_NOT_FOUND
            );
            assert_eq!(
                LocalShareGetInfoEx(1, star.as_ptr(), name.as_ptr(), 0, &mut out),
                ERROR_NOT_SUPPORTED
            );
            assert_eq!(LocalShareGetInfo(star.as_ptr(), name.as_ptr(), 0, &mut out), NERR_SUCCESS);
            assert_eq!(NetApiBufferFree(out.cast()), NERR_SUCCESS);

            // LocalShareSetInfo: invalid SD sets parm_err = 501, valid SD returns ERROR_NOT_SUPPORTED.
            let mut bad_sd = [0xFFu8; 40];
            info.shi503_remark = remark2.as_mut_ptr();
            info.shi503_max_uses = 9;
            info.shi503_security_descriptor = bad_sd.as_mut_ptr();
            odd.cast::<LocalShareInfo>().write_unaligned(info);
            assert_eq!(LocalShareSetInfo(odd, &mut parm_err), ERROR_INVALID_PARAMETER);
            assert_eq!(parm_err, SHARE_SEC_DESC_PARMNUM);

            let mut valid_sd = [0u8; 64];
            assert_eq!(RtlCreateSecurityDescriptor(valid_sd.as_mut_ptr(), 1), 0);
            info.shi503_security_descriptor = valid_sd.as_mut_ptr();
            odd.cast::<LocalShareInfo>().write_unaligned(info);
            assert_eq!(LocalShareSetInfo(odd, &mut parm_err), ERROR_NOT_SUPPORTED);
            let after_sd = odd.cast::<LocalShareInfo>().read_unaligned();
            assert_eq!(after_sd.shi503_security_descriptor, valid_sd.as_mut_ptr());
            assert!(after_sd.shi503_reserved >= 20);

            // Named scope in LocalShareSetInfo is rejected honestly.
            info.shi503_security_descriptor = null_mut();
            info.shi503_servername = named_scope.as_mut_ptr();
            odd.cast::<LocalShareInfo>().write_unaligned(info);
            assert_eq!(LocalShareSetInfo(odd, &mut parm_err), ERROR_NOT_SUPPORTED);

            // Valid LocalShareSetInfo update with NULL SD and unscoped servername.
            info.shi503_servername = star.as_mut_ptr();
            odd.cast::<LocalShareInfo>().write_unaligned(info);
            assert_eq!(LocalShareSetInfo(odd, &mut parm_err), NERR_SUCCESS);

            // Verify via LocalShareEnum.
            let mut list: *mut u8 = null_mut();
            let mut read_count: DWORD = 0;
            let mut total: DWORD = 0;
            let mut resume: DWORD = 0;
            assert_eq!(
                LocalShareEnum(&mut list, &mut read_count, &mut total, &mut resume),
                NERR_SUCCESS
            );
            assert!(!list.is_null() && read_count >= 1 && read_count == total && resume == 0);
            let found = (0..read_count as usize).any(|i| {
                let row = list.cast::<LocalShareInfo>().add(i).read_unaligned();
                read_wide_z(row.shi503_netname, 64) == "srv65-share"
                    && read_wide_z(row.shi503_remark, 64) == "updated remark"
                    && row.shi503_max_uses == 9
            });
            assert!(found);
            assert!(LocalFree(list.cast()).is_null());

            // LocalShareDelEx rejects named scopes and deletes unscoped guest share.
            assert_eq!(
                LocalShareDelEx(named_scope.as_ptr(), name.as_ptr()),
                NERR_NET_NAME_NOT_FOUND
            );
            let ipc = to_wide_z("IPC$");
            assert_eq!(LocalShareDelEx(null(), ipc.as_ptr()), ERROR_ACCESS_DENIED);
            assert_eq!(LocalShareDelEx(star.as_ptr(), name.as_ptr()), NERR_SUCCESS);
            assert_eq!(LocalShareDelEx(null(), name.as_ptr()), NERR_NET_NAME_NOT_FOUND);
            assert_eq!(last_error(), 0x2468_1357);
        }
    }
}
