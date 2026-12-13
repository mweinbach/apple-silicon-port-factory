//! Pure in-memory forest trust record merging for `DsMergeForestTrustInformationW`.
//! References: Microsoft Learn dsgetdc.h (`DsMergeForestTrustInformationW`),
//! MinGW-w64 `ntsecapi.h` (`LSA_FOREST_TRUST_INFORMATION`, `LSA_FOREST_TRUST_RECORD`),
//! and `lib32/netapi32.def` (`DsMergeForestTrustInformationW@16`).
//! Does not query Active Directory, LSA policy, or external networks.

use super::*;
use crate::misc::mswsock::storage::{bytes, read, readable, string, writable};
use std::mem::{offset_of, size_of};
use std::ptr::null_mut;

const FOREST_TRUST_TOP_LEVEL_NAME: DWORD = 0;
const FOREST_TRUST_TOP_LEVEL_NAME_EX: DWORD = 1;
const FOREST_TRUST_DOMAIN_INFO: DWORD = 2;
const FOREST_TRUST_BINARY_INFO: DWORD = 3;

const LSA_TLN_DISABLED_NEW: DWORD = 0x0000_0001;
const LSA_TLN_DISABLED_ADMIN: DWORD = 0x0000_0002;
const LSA_TLN_DISABLED_CONFLICT: DWORD = 0x0000_0004;
const LSA_SID_DISABLED_ADMIN: DWORD = 0x0000_0001;
const LSA_SID_DISABLED_CONFLICT: DWORD = 0x0000_0002;
const LSA_NB_DISABLED_ADMIN: DWORD = 0x0000_0004;
const LSA_NB_DISABLED_CONFLICT: DWORD = 0x0000_0008;

const MAX_FOREST_TRUST_BINARY_DATA_SIZE: usize = 128 * 1024;
const MAX_FOREST_TRUST_RECORDS: usize = 4096;

#[repr(C)]
#[derive(Clone, Copy, Default)]
pub struct LsaUnicodeString {
    pub length: u16,
    pub maximum_length: u16,
    pub buffer: LPWSTR,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LsaForestTrustDomainInfo {
    pub sid: *mut u8,
    pub dns_name: LsaUnicodeString,
    pub netbios_name: LsaUnicodeString,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LsaForestTrustBinaryData {
    pub length: DWORD,
    pub buffer: *mut u8,
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LsaForestTrustRecord {
    pub flags: DWORD,
    pub forest_trust_type: DWORD,
    pub time: i64,
    pub data: [u8; 40],
}

#[repr(C)]
#[derive(Clone, Copy)]
pub struct LsaForestTrustInformation {
    pub record_count: DWORD,
    pub entries: *mut *mut LsaForestTrustRecord,
}

const _: () = {
    assert!(size_of::<LsaUnicodeString>() == 16);
    assert!(offset_of!(LsaUnicodeString, buffer) == 8);
    assert!(size_of::<LsaForestTrustDomainInfo>() == 40);
    assert!(offset_of!(LsaForestTrustDomainInfo, dns_name) == 8);
    assert!(offset_of!(LsaForestTrustDomainInfo, netbios_name) == 24);
    assert!(size_of::<LsaForestTrustBinaryData>() == 16);
    assert!(offset_of!(LsaForestTrustBinaryData, buffer) == 8);
    assert!(size_of::<LsaForestTrustRecord>() == 56);
    assert!(offset_of!(LsaForestTrustRecord, time) == 8);
    assert!(offset_of!(LsaForestTrustRecord, data) == 16);
    assert!(size_of::<LsaForestTrustInformation>() == 16);
    assert!(offset_of!(LsaForestTrustInformation, entries) == 8);
};

#[derive(Clone)]
enum RecordPayload {
    TopLevelName(Vec<u16>),
    TopLevelNameEx(Vec<u16>),
    DomainInfo {
        sid: Vec<u8>,
        dns_name: Vec<u16>,
        netbios_name: Vec<u16>,
    },
    BinaryInfo(Vec<u8>),
}

#[derive(Clone)]
struct Record {
    flags: DWORD,
    time: i64,
    payload: RecordPayload,
}

unsafe fn read_lsa_ustr(u: LsaUnicodeString) -> Result<Vec<u16>, DWORD> {
    if u.length % 2 != 0 || (u.maximum_length != 0 && u.maximum_length < u.length) {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let count = (u.length / 2) as usize;
    if count == 0 {
        return Ok(Vec::new());
    }
    if u.buffer.is_null() || readable(u.buffer, count as u32).is_err() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut out = Vec::new();
    out.try_reserve_exact(count)
        .map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
    for i in 0..count {
        out.push(u.buffer.add(i).read_unaligned());
    }
    Ok(out)
}

unsafe fn read_sid(ptr: *const u8) -> Result<Vec<u8>, DWORD> {
    if ptr.is_null() || readable(ptr, 8).is_err() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let rev = ptr.read_unaligned();
    let sub_count = ptr.add(1).read_unaligned() as usize;
    if rev != 1 || sub_count > 15 {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let len = 8 + sub_count * 4;
    bytes(ptr, len as u32).map_err(|_| ERROR_INVALID_PARAMETER)
}

unsafe fn read_info(info_ptr: *const LsaForestTrustInformation) -> Result<Vec<Record>, DWORD> {
    let info = read(info_ptr).map_err(|_| ERROR_INVALID_PARAMETER)?;
    let count = info.record_count as usize;
    if count > MAX_FOREST_TRUST_RECORDS {
        return Err(ERROR_INVALID_PARAMETER);
    }
    if count == 0 {
        return Ok(Vec::new());
    }
    if info.entries.is_null() || readable(info.entries, count as u32).is_err() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut records = Vec::new();
    records
        .try_reserve_exact(count)
        .map_err(|_| ERROR_NOT_ENOUGH_MEMORY)?;
    for i in 0..count {
        let rec_ptr = info.entries.add(i).read_unaligned();
        let raw = read(rec_ptr).map_err(|_| ERROR_INVALID_PARAMETER)?;
        let payload = match raw.forest_trust_type {
            FOREST_TRUST_TOP_LEVEL_NAME => {
                let u = raw.data.as_ptr().cast::<LsaUnicodeString>().read_unaligned();
                let units = read_lsa_ustr(u)?;
                if units.is_empty() {
                    return Err(ERROR_INVALID_PARAMETER);
                }
                RecordPayload::TopLevelName(units)
            }
            FOREST_TRUST_TOP_LEVEL_NAME_EX => {
                let u = raw.data.as_ptr().cast::<LsaUnicodeString>().read_unaligned();
                let units = read_lsa_ustr(u)?;
                if units.is_empty() {
                    return Err(ERROR_INVALID_PARAMETER);
                }
                RecordPayload::TopLevelNameEx(units)
            }
            FOREST_TRUST_DOMAIN_INFO => {
                let d = raw
                    .data
                    .as_ptr()
                    .cast::<LsaForestTrustDomainInfo>()
                    .read_unaligned();
                let sid = read_sid(d.sid)?;
                let dns_name = read_lsa_ustr(d.dns_name)?;
                let netbios_name = read_lsa_ustr(d.netbios_name)?;
                RecordPayload::DomainInfo {
                    sid,
                    dns_name,
                    netbios_name,
                }
            }
            FOREST_TRUST_BINARY_INFO => {
                let b = raw
                    .data
                    .as_ptr()
                    .cast::<LsaForestTrustBinaryData>()
                    .read_unaligned();
                let len = b.length as usize;
                if len > MAX_FOREST_TRUST_BINARY_DATA_SIZE {
                    return Err(ERROR_INVALID_PARAMETER);
                }
                let data = if len == 0 {
                    Vec::new()
                } else {
                    bytes(b.buffer, b.length).map_err(|_| ERROR_INVALID_PARAMETER)?
                };
                RecordPayload::BinaryInfo(data)
            }
            _ => return Err(ERROR_INVALID_PARAMETER),
        };
        records.push(Record {
            flags: raw.flags,
            time: raw.time,
            payload,
        });
    }
    Ok(records)
}

fn eq_wide_ci(a: &[u16], b: &[u16]) -> bool {
    a.len() == b.len()
        && a.iter()
            .zip(b)
            .all(|(&x, &y)| crate::strings::wupper(x) == crate::strings::wupper(y))
}

fn is_dns_subname_or_equal(child: &[u16], parent: &[u16]) -> bool {
    if eq_wide_ci(child, parent) {
        return true;
    }
    if child.len() > parent.len() + 1 {
        let split = child.len() - parent.len();
        child[split - 1] == b'.' as u16 && eq_wide_ci(&child[split..], parent)
    } else {
        false
    }
}

fn merge_records(domain_wide: &[u16], new_recs: Vec<Record>, old_recs: Option<Vec<Record>>) -> Vec<Record> {
    let Some(old_recs) = old_recs else {
        return new_recs;
    };
    let mut merged = Vec::with_capacity(new_recs.len());
    for mut rec in new_recs {
        match &rec.payload {
            RecordPayload::TopLevelName(name) => {
                if let Some(prev) = old_recs.iter().find(|o| {
                    matches!(&o.payload, RecordPayload::TopLevelName(on) if eq_wide_ci(on, name))
                }) {
                    rec.flags |= prev.flags & (LSA_TLN_DISABLED_ADMIN | LSA_TLN_DISABLED_CONFLICT);
                    if rec.time == 0 {
                        rec.time = prev.time;
                    }
                } else if !eq_wide_ci(name, domain_wide) {
                    rec.flags |= LSA_TLN_DISABLED_NEW;
                }
            }
            RecordPayload::TopLevelNameEx(name) => {
                if let Some(prev) = old_recs.iter().find(|o| {
                    matches!(&o.payload, RecordPayload::TopLevelNameEx(on) if eq_wide_ci(on, name))
                }) {
                    rec.flags |= prev.flags;
                    if rec.time == 0 {
                        rec.time = prev.time;
                    }
                }
            }
            RecordPayload::DomainInfo { sid, dns_name, .. } => {
                if let Some(prev) = old_recs.iter().find(|o| {
                    matches!(
                        &o.payload,
                        RecordPayload::DomainInfo { sid: os, dns_name: od, .. }
                        if os == sid || (!dns_name.is_empty() && eq_wide_ci(od, dns_name))
                    )
                }) {
                    rec.flags |= prev.flags
                        & (LSA_SID_DISABLED_ADMIN
                            | LSA_SID_DISABLED_CONFLICT
                            | LSA_NB_DISABLED_ADMIN
                            | LSA_NB_DISABLED_CONFLICT);
                    if rec.time == 0 {
                        rec.time = prev.time;
                    }
                }
            }
            RecordPayload::BinaryInfo(_) => {}
        }
        merged.push(rec);
    }

    // Preserve prior top-level-name exclusions still covered by an active TLN.
    for old in old_recs {
        let RecordPayload::TopLevelNameEx(ref ex_name) = old.payload else {
            continue;
        };
        let already_present = merged.iter().any(|r| {
            matches!(&r.payload, RecordPayload::TopLevelNameEx(n) if eq_wide_ci(n, ex_name))
        });
        let covered = merged.iter().any(|r| {
            matches!(&r.payload, RecordPayload::TopLevelName(tln) if is_dns_subname_or_equal(ex_name, tln))
        });
        if !already_present && covered {
            merged.push(old);
        }
    }
    merged
}

unsafe fn pack_merged(records: &[Record]) -> Result<*mut LsaForestTrustInformation, DWORD> {
    let count = records.len();
    let header_bytes = size_of::<LsaForestTrustInformation>();
    let entries_bytes = count
        .checked_mul(size_of::<*mut LsaForestTrustRecord>())
        .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let structs_bytes = count
        .checked_mul(size_of::<LsaForestTrustRecord>())
        .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
    let fixed_bytes = header_bytes
        .checked_add(entries_bytes)
        .and_then(|v| v.checked_add(structs_bytes))
        .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;

    let mut sid_bytes = 0usize;
    let mut wide_bytes = 0usize;
    let mut bin_bytes = 0usize;
    for rec in records {
        match &rec.payload {
            RecordPayload::TopLevelName(u) | RecordPayload::TopLevelNameEx(u) => {
                wide_bytes = wide_bytes
                    .checked_add((u.len() + 1) * 2)
                    .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
            }
            RecordPayload::DomainInfo {
                sid,
                dns_name,
                netbios_name,
            } => {
                sid_bytes = sid_bytes
                    .checked_add(sid.len())
                    .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
                if !dns_name.is_empty() {
                    wide_bytes = wide_bytes
                        .checked_add((dns_name.len() + 1) * 2)
                        .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
                }
                if !netbios_name.is_empty() {
                    wide_bytes = wide_bytes
                        .checked_add((netbios_name.len() + 1) * 2)
                        .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
                }
            }
            RecordPayload::BinaryInfo(data) => {
                bin_bytes = bin_bytes
                    .checked_add(data.len())
                    .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;
            }
        }
    }
    let total = fixed_bytes
        .checked_add(sid_bytes)
        .and_then(|v| v.checked_add(wide_bytes))
        .and_then(|v| v.checked_add(bin_bytes))
        .ok_or(ERROR_NOT_ENOUGH_MEMORY)?;

    let mut p = NetBufPacker::alloc(total, fixed_bytes)?;
    let entries_ptr = if count == 0 {
        null_mut()
    } else {
        p.base().add(header_bytes).cast::<*mut LsaForestTrustRecord>()
    };
    p.base()
        .cast::<LsaForestTrustInformation>()
        .write_unaligned(LsaForestTrustInformation {
            record_count: count as DWORD,
            entries: entries_ptr,
        });

    let records_base = p
        .base()
        .add(header_bytes + entries_bytes)
        .cast::<LsaForestTrustRecord>();

    // Pass 1: pack 4-byte-aligned SIDs first so alignment holds with zero gaps.
    let mut sid_ptrs = vec![null_mut::<u8>(); count];
    for (i, rec) in records.iter().enumerate() {
        if let RecordPayload::DomainInfo { sid, .. } = &rec.payload {
            sid_ptrs[i] = p.push_bytes(sid);
        }
    }

    // Pass 2: pack 2-byte-aligned UTF-16 buffers.
    let push_wide = |p: &mut NetBufPacker, units: &[u16]| -> Result<LsaUnicodeString, DWORD> {
        if units.is_empty() {
            return Ok(LsaUnicodeString::default());
        }
        let len_bytes = u16::try_from(units.len() * 2).map_err(|_| ERROR_INVALID_PARAMETER)?;
        let max_bytes = u16::try_from((units.len() + 1) * 2).map_err(|_| ERROR_INVALID_PARAMETER)?;
        let Some(raw) = p.reserve((units.len() + 1) * 2) else {
            return Err(NERR_INTERNAL_ERROR);
        };
        let dst = raw.cast::<u16>();
        for (idx, &unit) in units.iter().chain(&[0u16]).enumerate() {
            dst.add(idx).write_unaligned(unit);
        }
        Ok(LsaUnicodeString {
            length: len_bytes,
            maximum_length: max_bytes,
            buffer: dst,
        })
    };

    let mut wide_pairs: Vec<(LsaUnicodeString, LsaUnicodeString)> =
        vec![(LsaUnicodeString::default(), LsaUnicodeString::default()); count];
    for (i, rec) in records.iter().enumerate() {
        match &rec.payload {
            RecordPayload::TopLevelName(u) | RecordPayload::TopLevelNameEx(u) => {
                wide_pairs[i].0 = push_wide(&mut p, u)?;
            }
            RecordPayload::DomainInfo {
                dns_name,
                netbios_name,
                ..
            } => {
                wide_pairs[i].0 = push_wide(&mut p, dns_name)?;
                wide_pairs[i].1 = push_wide(&mut p, netbios_name)?;
            }
            RecordPayload::BinaryInfo(_) => {}
        }
    }

    // Pass 3: pack binary payloads and write record headers.
    for (i, rec) in records.iter().enumerate() {
        let slot = records_base.add(i);
        entries_ptr.add(i).write_unaligned(slot);
        let mut raw = LsaForestTrustRecord {
            flags: rec.flags,
            forest_trust_type: 0,
            time: rec.time,
            data: [0u8; 40],
        };
        match &rec.payload {
            RecordPayload::TopLevelName(_) => {
                raw.forest_trust_type = FOREST_TRUST_TOP_LEVEL_NAME;
                raw.data
                    .as_mut_ptr()
                    .cast::<LsaUnicodeString>()
                    .write_unaligned(wide_pairs[i].0);
            }
            RecordPayload::TopLevelNameEx(_) => {
                raw.forest_trust_type = FOREST_TRUST_TOP_LEVEL_NAME_EX;
                raw.data
                    .as_mut_ptr()
                    .cast::<LsaUnicodeString>()
                    .write_unaligned(wide_pairs[i].0);
            }
            RecordPayload::DomainInfo { .. } => {
                raw.forest_trust_type = FOREST_TRUST_DOMAIN_INFO;
                raw.data
                    .as_mut_ptr()
                    .cast::<LsaForestTrustDomainInfo>()
                    .write_unaligned(LsaForestTrustDomainInfo {
                        sid: sid_ptrs[i],
                        dns_name: wide_pairs[i].0,
                        netbios_name: wide_pairs[i].1,
                    });
            }
            RecordPayload::BinaryInfo(data) => {
                raw.forest_trust_type = FOREST_TRUST_BINARY_INFO;
                let buf = if data.is_empty() {
                    null_mut()
                } else {
                    p.push_bytes(data)
                };
                raw.data
                    .as_mut_ptr()
                    .cast::<LsaForestTrustBinaryData>()
                    .write_unaligned(LsaForestTrustBinaryData {
                        length: data.len() as DWORD,
                        buffer: buf,
                    });
            }
        }
        slot.write_unaligned(raw);
    }

    p.finish().map(|base| base.cast())
}

pub unsafe extern "win64" fn DsMergeForestTrustInformationW(
    domain_name: LPCWSTR,
    new_info: *const LsaForestTrustInformation,
    old_info: *const LsaForestTrustInformation,
    merged_info: *mut *mut LsaForestTrustInformation,
) -> DWORD {
    if writable(merged_info, 1).is_err() {
        return ERROR_INVALID_PARAMETER;
    }
    merged_info.write_unaligned(null_mut());
    if domain_name.is_null() || new_info.is_null() {
        return ERROR_INVALID_PARAMETER;
    }
    let Ok(domain) = string(domain_name.cast(), true) else {
        return ERROR_INVALID_PARAMETER;
    };
    if domain.is_empty() {
        return ERROR_INVALID_PARAMETER;
    }
    let new_recs = match read_info(new_info) {
        Ok(r) => r,
        Err(e) => return e,
    };
    let old_recs = if old_info.is_null() {
        None
    } else {
        match read_info(old_info) {
            Ok(r) => Some(r),
            Err(e) => return e,
        }
    };
    let domain_wide: Vec<u16> = domain.encode_utf16().collect();
    let merged = merge_records(&domain_wide, new_recs, old_recs);
    match pack_merged(&merged) {
        Ok(ptr) => {
            merged_info.write_unaligned(ptr);
            NERR_SUCCESS
        }
        Err(e) => e,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::strings::to_wide_z;
    use std::ptr::null;

    fn make_ustr(buf: &mut [u16]) -> LsaUnicodeString {
        let len = (buf.len() * 2) as u16;
        LsaUnicodeString {
            length: len,
            maximum_length: len,
            buffer: buf.as_mut_ptr(),
        }
    }

    #[test]
    fn merges_tln_flags_exclusions_domain_and_binary_into_single_allocation() {
        unsafe {
            let domain = to_wide_z("corp.invalid");
            let mut tln_corp: Vec<u16> = "corp.invalid".encode_utf16().collect();
            let mut tln_new: Vec<u16> = "partner.invalid".encode_utf16().collect();
            let mut tln_ex: Vec<u16> = "excluded.corp.invalid".encode_utf16().collect();
            let mut nb_corp: Vec<u16> = "CORP".encode_utf16().collect();
            let mut sid = make_domain_sid();
            let mut bin = [0x11u8, 0x22, 0x33];

            let mut old_rec0 = LsaForestTrustRecord {
                flags: LSA_TLN_DISABLED_ADMIN,
                forest_trust_type: FOREST_TRUST_TOP_LEVEL_NAME,
                time: 42,
                data: [0; 40],
            };
            old_rec0
                .data
                .as_mut_ptr()
                .cast::<LsaUnicodeString>()
                .write_unaligned(make_ustr(&mut tln_corp));

            let mut old_rec1 = LsaForestTrustRecord {
                flags: 0,
                forest_trust_type: FOREST_TRUST_TOP_LEVEL_NAME_EX,
                time: 99,
                data: [0; 40],
            };
            old_rec1
                .data
                .as_mut_ptr()
                .cast::<LsaUnicodeString>()
                .write_unaligned(make_ustr(&mut tln_ex));

            let mut old_entries = [&raw mut old_rec0, &raw mut old_rec1];
            let old_info = LsaForestTrustInformation {
                record_count: 2,
                entries: old_entries.as_mut_ptr(),
            };

            let mut new_rec0 = LsaForestTrustRecord {
                flags: 0,
                forest_trust_type: FOREST_TRUST_TOP_LEVEL_NAME,
                time: 0,
                data: [0; 40],
            };
            new_rec0
                .data
                .as_mut_ptr()
                .cast::<LsaUnicodeString>()
                .write_unaligned(make_ustr(&mut tln_corp));

            let mut new_rec1 = LsaForestTrustRecord {
                flags: 0,
                forest_trust_type: FOREST_TRUST_TOP_LEVEL_NAME,
                time: 100,
                data: [0; 40],
            };
            new_rec1
                .data
                .as_mut_ptr()
                .cast::<LsaUnicodeString>()
                .write_unaligned(make_ustr(&mut tln_new));

            let mut new_rec2 = LsaForestTrustRecord {
                flags: 0,
                forest_trust_type: FOREST_TRUST_DOMAIN_INFO,
                time: 101,
                data: [0; 40],
            };
            new_rec2
                .data
                .as_mut_ptr()
                .cast::<LsaForestTrustDomainInfo>()
                .write_unaligned(LsaForestTrustDomainInfo {
                    sid: sid.as_mut_ptr(),
                    dns_name: make_ustr(&mut tln_corp),
                    netbios_name: make_ustr(&mut nb_corp),
                });

            let mut new_rec3 = LsaForestTrustRecord {
                flags: 0,
                forest_trust_type: FOREST_TRUST_BINARY_INFO,
                time: 102,
                data: [0; 40],
            };
            new_rec3
                .data
                .as_mut_ptr()
                .cast::<LsaForestTrustBinaryData>()
                .write_unaligned(LsaForestTrustBinaryData {
                    length: bin.len() as DWORD,
                    buffer: bin.as_mut_ptr(),
                });

            let mut new_entries = [
                &raw mut new_rec0,
                &raw mut new_rec1,
                &raw mut new_rec2,
                &raw mut new_rec3,
            ];
            let new_info = LsaForestTrustInformation {
                record_count: 4,
                entries: new_entries.as_mut_ptr(),
            };

            let mut slot = [0x99u8; 10];
            let out = slot.as_mut_ptr().add(1).cast::<*mut LsaForestTrustInformation>();
            assert_eq!(
                DsMergeForestTrustInformationW(null(), &new_info, null(), out),
                ERROR_INVALID_PARAMETER
            );
            assert!(out.read_unaligned().is_null());

            assert_eq!(
                DsMergeForestTrustInformationW(domain.as_ptr(), &new_info, &old_info, out),
                NERR_SUCCESS
            );
            let merged_ptr = out.read_unaligned();
            assert!(!merged_ptr.is_null());
            let merged = merged_ptr.read_unaligned();
            // 4 new records + 1 preserved exclusion from old_info
            assert_eq!(merged.record_count, 5);
            let r0 = merged.entries.add(0).read_unaligned().read_unaligned();
            assert_eq!(r0.flags, LSA_TLN_DISABLED_ADMIN);
            assert_eq!(r0.time, 42);
            let r1 = merged.entries.add(1).read_unaligned().read_unaligned();
            assert_eq!(r1.flags, LSA_TLN_DISABLED_NEW);
            let r4 = merged.entries.add(4).read_unaligned().read_unaligned();
            assert_eq!(r4.forest_trust_type, FOREST_TRUST_TOP_LEVEL_NAME_EX);
            let ex = r4.data.as_ptr().cast::<LsaUnicodeString>().read_unaligned();
            assert_eq!(read_wide_z(ex.buffer, 64), "excluded.corp.invalid");

            assert_eq!(NetApiBufferFree(merged_ptr.cast()), NERR_SUCCESS);
            assert_eq!((slot[0], slot[9]), (0x99, 0x99));
        }
    }
}
