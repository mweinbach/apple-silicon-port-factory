//! Local share metadata and buffers for [MS-SRVS] 3.1.4.7-11 and 3.1.6.1.
//! Only unscoped ("*") records exist in this process. No filesystem
//! object is shared, inspected or opened by these routines.

use super::{
    checked_comment, checked_name, parameter_error, wstr_bytes, NetBufPacker, ShareInfo0,
    ShareInfo1, ShareInfo2, ShareInfo501, ShareInfo502, ShareInfo503, ShareRecord,
    ERROR_ACCESS_DENIED, ERROR_INVALID_LEVEL, ERROR_NOT_ENOUGH_MEMORY, ERROR_NOT_SUPPORTED,
    MAX_PREFERRED_LENGTH, STYPE_DISKTREE, STYPE_SPECIAL,
};
use crate::strings::{read_wide_units_z, DEFAULT_MAX_STR_LEN};
use crate::types::{DWORD, LPWSTR};
use std::mem::size_of;
use std::ptr::{addr_of, addr_of_mut, null_mut};

pub(super) const CLUSTER_BITS: DWORD = 0x0e00_0000;
const STYPE_TEMPORARY: DWORD = 0x4000_0000;
const SHARE_NETNAME_PARMNUM: DWORD = 1;
const SHARE_TYPE_PARMNUM: DWORD = 3;
pub(super) const SHARE_REMARK_PARMNUM: DWORD = 4;
const SHARE_PATH_PARMNUM: DWORD = 8;
pub(super) const LM20_MAXCOMMENTSZ: usize = 48;

#[derive(PartialEq)]
pub(super) enum Scope {
    Missing,
    Unscoped,
    Named,
}

// SHARE_INFO_503 uses "*" for shares without a server binding. Omitted
// scope creates an unscoped share, but is not an explicit key for removal.
pub(super) unsafe fn scope(buf: *const u8) -> Scope {
    let ptr = addr_of!((*buf.cast::<ShareInfo503>()).shi503_servername).read_unaligned();
    if ptr.is_null() {
        Scope::Missing
    } else if read_wide_units_z(ptr, 2) == [u16::from(b'*')] {
        Scope::Unscoped
    } else {
        Scope::Named
    }
}

pub(super) fn remove(records: &mut Vec<ShareRecord>, target: &str) -> DWORD {
    let Some(index) = records
        .iter()
        .position(|row| super::accounts::compare(&row.netname, target).is_eq())
    else {
        return super::NERR_NET_NAME_NOT_FOUND;
    };
    if !records[index].guest_created {
        return ERROR_ACCESS_DENIED;
    }
    records.remove(index);
    super::NERR_SUCCESS
}

// All three detailed layouts start with the same eight fields. A descriptor
// supplied by the guest cannot be silently dropped. Do not dereference it.
pub(super) unsafe fn has_descriptor(level: DWORD, buf: *const u8) -> bool {
    let field = match level {
        502 => addr_of!((*buf.cast::<ShareInfo502>()).shi502_security_descriptor),
        503 => addr_of!((*buf.cast::<ShareInfo503>()).shi503_security_descriptor),
        _ => return false,
    };
    !field.read_unaligned().is_null()
}

pub(super) unsafe fn read(
    level: DWORD,
    buf: *const u8,
    parm_err: *mut DWORD,
) -> Result<ShareRecord, DWORD> {
    const NAMETYPE_SHARE: DWORD = 9;
    if !matches!(level, 2 | 502 | 503) {
        return Err(ERROR_INVALID_LEVEL);
    }
    if has_descriptor(level, buf) {
        log::warn!("netapi32!NetShareAdd: security descriptors unsupported");
        return Err(ERROR_NOT_SUPPORTED);
    }
    if level == 503 && scope(buf) == Scope::Named {
        log::warn!("netapi32!NetShareAdd: named server scopes unsupported");
        return Err(ERROR_NOT_SUPPORTED);
    }

    // Read only the fields used for user-level shares. The legacy
    // permissions, password and current connection count are ignored.
    let info = buf.cast::<ShareInfo2>();
    let name = addr_of!((*info).shi2_netname).read_unaligned();
    let units = checked_name(name, NAMETYPE_SHARE)
        .map_err(|_| parameter_error(parm_err, SHARE_NETNAME_PARMNUM))?;
    let netname =
        String::from_utf16(&units).map_err(|_| parameter_error(parm_err, SHARE_NETNAME_PARMNUM))?;
    if netname.eq_ignore_ascii_case("pipe") || netname.eq_ignore_ascii_case("mailslot") {
        return Err(ERROR_ACCESS_DENIED);
    }

    let share_type = addr_of!((*info).shi2_type).read_unaligned() & !CLUSTER_BITS;
    if share_type & !(STYPE_SPECIAL | STYPE_TEMPORARY | 3) != 0 {
        return Err(parameter_error(parm_err, SHARE_TYPE_PARMNUM));
    }
    let remark = checked_comment(
        addr_of!((*info).shi2_remark).read_unaligned(),
        LM20_MAXCOMMENTSZ,
        parm_err,
        SHARE_REMARK_PARMNUM,
    )?;

    let ptr = addr_of!((*info).shi2_path).read_unaligned();
    let units = read_wide_units_z(ptr, DEFAULT_MAX_STR_LEN);
    let path =
        String::from_utf16(&units).map_err(|_| parameter_error(parm_err, SHARE_PATH_PARMNUM))?;
    let bytes = path.as_bytes();
    let empty_path = netname.eq_ignore_ascii_case("IPC$") || netname.eq_ignore_ascii_case("ADMIN$");
    let disk = share_type & 0xff == STYPE_DISKTREE;
    let absolute = bytes.len() >= 3 && bytes[0].is_ascii_alphabetic() && &bytes[1..3] == b":\\";
    if (empty_path && !ptr.is_null())
        || (!empty_path && (path.is_empty() || (disk && !absolute)))
        || units.len() == DEFAULT_MAX_STR_LEN
        || path
            .split(['\\', '/'])
            .any(|part| matches!(part, "." | ".."))
    {
        return Err(parameter_error(parm_err, SHARE_PATH_PARMNUM));
    }
    Ok(ShareRecord {
        guest_created: true,
        persistent: share_type & STYPE_TEMPORARY == 0,
        netname,
        share_type,
        remark,
        max_uses: addr_of!((*info).shi2_max_uses).read_unaligned(),
        current_uses: 0,
        path,
    })
}

pub(super) struct Layout {
    level: DWORD,
    width: usize,
}

impl Layout {
    pub(super) fn new(level: DWORD, single: bool) -> Result<Self, DWORD> {
        let width = match level {
            0 => size_of::<ShareInfo0>(),
            1 => size_of::<ShareInfo1>(),
            2 => size_of::<ShareInfo2>(),
            501 => size_of::<ShareInfo501>(),
            502 => size_of::<ShareInfo502>(),
            503 => size_of::<ShareInfo503>(),
            1005 if single => size_of::<DWORD>(),
            _ => return Err(ERROR_INVALID_LEVEL),
        };
        Ok(Self { level, width })
    }

    fn bytes(&self, share: &ShareRecord) -> usize {
        if self.level == 1005 {
            return self.width;
        }
        let mut size = self.width + wstr_bytes(&share.netname);
        if self.level != 0 {
            size += wstr_bytes(&share.remark);
        }
        if matches!(self.level, 2 | 502 | 503) && !share.path.is_empty() {
            size += wstr_bytes(&share.path);
        }
        if self.level == 503 {
            size += wstr_bytes("*");
        }
        size
    }

    unsafe fn write(&self, p: &mut NetBufPacker, index: usize, share: &ShareRecord) {
        let slot = p.base().add(index * self.width);
        // This local catalog has no active DFS, oplock, caching or other
        // server features. [MS-SRVS] starts new shares with CSC flags zero.
        if self.level == 1005 {
            slot.cast::<DWORD>().write_unaligned(0);
            return;
        }
        slot.cast::<LPWSTR>()
            .write_unaligned(p.push_wstr(&share.netname));
        if self.level == 0 {
            return;
        }
        let summary = slot.cast::<ShareInfo1>();
        addr_of_mut!((*summary).shi1_type).write_unaligned(share.share_type & !CLUSTER_BITS);
        addr_of_mut!((*summary).shi1_remark).write_unaligned(p.push_wstr(&share.remark));
        if self.level == 1 {
            return;
        }
        if self.level == 501 {
            addr_of_mut!((*slot.cast::<ShareInfo501>()).shi501_flags).write_unaligned(0);
            return;
        }

        let details = slot.cast::<ShareInfo2>();
        let path = if share.path.is_empty() {
            null_mut()
        } else {
            p.push_wstr(&share.path)
        };
        addr_of_mut!((*details).shi2_permissions).write_unaligned(0);
        addr_of_mut!((*details).shi2_max_uses).write_unaligned(share.max_uses);
        addr_of_mut!((*details).shi2_current_uses).write_unaligned(share.current_uses);
        addr_of_mut!((*details).shi2_path).write_unaligned(path);
        addr_of_mut!((*details).shi2_passwd).write_unaligned(null_mut());
        if self.level == 503 {
            let info = slot.cast::<ShareInfo503>();
            addr_of_mut!((*info).shi503_servername).write_unaligned(p.push_wstr("*"));
            addr_of_mut!((*info).shi503_reserved).write_unaligned(0);
            addr_of_mut!((*info).shi503_security_descriptor).write_unaligned(null_mut());
        } else if self.level == 502 {
            let info = slot.cast::<ShareInfo502>();
            addr_of_mut!((*info).shi502_reserved).write_unaligned(0);
            addr_of_mut!((*info).shi502_security_descriptor).write_unaligned(null_mut());
        }
    }

    // Both direct and enumerated results consist of a contiguous header
    // array, followed by the counted rows' strings in one NetAPI allocation.
    pub(super) unsafe fn pack(
        &self,
        rows: &[ShareRecord],
        preferred: DWORD,
    ) -> Result<(*mut u8, DWORD), DWORD> {
        let mut bytes = 0usize;
        let mut count = 0;
        for row in rows {
            let next = bytes
                .checked_add(self.bytes(row))
                .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
            if preferred != MAX_PREFERRED_LENGTH && next > preferred as usize {
                break;
            }
            bytes = next;
            count += 1;
        }
        if count == 0 {
            return Ok((null_mut(), 0));
        }
        // The fixed headers are included in the checked sum.
        let mut p = NetBufPacker::alloc(bytes, count * self.width)?;
        for (index, row) in rows[..count].iter().enumerate() {
            self.write(&mut p, index, row);
        }
        Ok((p.finish()?, count as DWORD))
    }
}
