//! Security Descriptor Definition Language. Converts caller-owned data only.
//!
//! Adapted from Wine 12.0-rc2 dlls/sechost/security.c and
//! dlls/advapi32/{security.c,tests/security.c}, include/{sddl,winnt}.h.
//! Copyright 2003 CodeWeavers Inc. (Ulrich Czekalla), 1999, 2000 Juergen
//! Schmied, 2006 Robert Reif and Wine contributors.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! For object GUIDs and modern NULL ACLs see Microsoft Learn "ACE Strings"
//! and "Security Descriptor String Format". Conditional expressions and
//! resource attributes need a separate binary encoding and are rejected.

use super::{
    acl, descriptor, err, pack_relative_parts, parse_acl_bytes, serialize_acl, sid, trustee,
    ParsedAce, ACL_REVISION, ERROR_INVALID_PARAMETER, ERROR_INVALID_SECURITY_DESCR,
    ERROR_INVALID_SID, ERROR_NONE_MAPPED, SE_DACL_PRESENT, SE_SACL_PRESENT,
};
use crate::kernel32::memory::inaccessible;
use crate::types::err::{ERROR_NOT_ENOUGH_MEMORY, ERROR_NOT_SUPPORTED};
use crate::types::{BOOL, FALSE, LPCSTR, LPCWSTR, LPSTR, LPWSTR, TRUE};
use std::ffi::c_void;
use std::fmt::Write;
use std::ptr;
use std::sync::LazyLock;

const ERROR_UNKNOWN_REVISION: u32 = 1305;
const ERROR_INVALID_ACL: u32 = 1336;
const RPC_S_INVALID_STRING_UUID: u32 = 1705;
const OBJECT: u8 = 5;
const LABEL: u8 = 17;

const TYPES: &[(&str, u8)] = &[
    ("A", 0),
    ("D", 1),
    ("AU", 2),
    ("AL", 3),
    ("OA", 5),
    ("OD", 6),
    ("OU", 7),
    ("OL", 8),
    ("ML", LABEL),
    ("SP", 19),
    ("TL", 20),
];
const FLAGS: &[(&str, u8)] = &[
    ("OI", 1),
    ("CI", 2),
    ("NP", 4),
    ("IO", 8),
    ("ID", 16),
    ("SA", 64),
    ("FA", 128),
];
// Bit order determines the spelling of masks with no exact shorthand.
const RIGHTS: &[(&str, u32)] = &[
    ("CC", 1),
    ("DC", 2),
    ("LC", 4),
    ("SW", 8),
    ("RP", 16),
    ("WP", 32),
    ("DT", 64),
    ("LO", 128),
    ("CR", 256),
    ("SD", 0x10000),
    ("RC", 0x20000),
    ("WD", 0x40000),
    ("WO", 0x80000),
    ("GA", 0x10000000),
    ("GX", 0x20000000),
    ("GW", 0x40000000),
    ("GR", 0x80000000),
];
const COMBINED: &[(&str, u32)] = &[
    ("FA", 0x1f01ff),
    ("FR", 0x120089),
    ("FW", 0x120116),
    ("FX", 0x1200a0),
    ("KA", 0xf003f),
    ("KR", 0x20019),
    ("KW", 0x20006),
    ("KX", 0x20019),
];
const MANDATORY: &[(&str, u32)] = &[("NW", 1), ("NR", 2), ("NX", 4)];
const CONTROL: &[(&str, u16)] = &[("P", 0x1000), ("AR", 0x100), ("AI", 0x400)];

fn number(s: &str) -> Result<(u32, usize), u32> {
    let (base, prefix) = if s.starts_with("0x") || s.starts_with("0X") {
        (16, 2)
    } else if s.starts_with('0') {
        (8, 0)
    } else {
        (10, 0)
    };
    let n = s[prefix..].chars().take_while(|c| c.is_digit(base)).count();
    if n == 0 {
        return Err(ERROR_INVALID_ACL);
    }
    u32::from_str_radix(&s[prefix..prefix + n], base)
        .map(|value| (value, prefix + n))
        .map_err(|_| ERROR_INVALID_ACL)
}

fn rights(mut s: &str) -> Result<u32, u32> {
    let mut value = 0;
    while !s.is_empty() {
        if s.as_bytes()[0].is_ascii_digit() {
            let (bits, n) = number(s)?;
            value |= bits;
            s = &s[n..];
        } else {
            let &(name, bits) = RIGHTS
                .iter()
                .chain(COMBINED)
                .chain(MANDATORY)
                .find(|(name, _)| s.starts_with(name))
                .ok_or(ERROR_INVALID_ACL)?;
            value |= bits;
            s = &s[name.len()..];
        }
    }
    Ok(value)
}

fn mask_text(mask: u32, label: bool) -> String {
    if !label {
        if let Some((name, _)) = COMBINED.iter().find(|(_, value)| *value == mask) {
            return (*name).to_string();
        }
    }
    let mut rest = mask;
    let mut text = String::new();
    for &(name, value) in if label { MANDATORY } else { RIGHTS } {
        if rest & value != 0 {
            text.push_str(name);
            rest &= !value;
        }
    }
    if rest == 0 {
        text
    } else {
        format!("0x{mask:x}")
    }
}

// [MS-DTYP] 2.4.2.4 and 2.5.1.1. Resolve aliases only in SID fields:
// the same letters have different meanings in ACE rights and flags.
const DOMAIN_RIDS: &[(&str, u32)] = &[
    ("LA", 500),
    ("LG", 501),
    ("DA", 512),
    ("DU", 513),
    ("DG", 514),
    ("DC", 515),
    ("DD", 516),
    ("CA", 517),
    ("PA", 520),
    ("CN", 522),
    ("AP", 525),
    ("KA", 526),
    ("RS", 553),
];
const ROOT_RIDS: &[(&str, u32)] = &[("RO", 498), ("SA", 518), ("EA", 519), ("EK", 527)];

#[derive(Default)]
struct Domains {
    domain: Option<Vec<u8>>,
    root: Option<Vec<u8>>,
}

fn sid_bytes(text: &str, domains: &Domains) -> Result<Vec<u8>, u32> {
    let text = text.trim_matches(' ');
    if let Some(sid) = sid::string_sid(text) {
        return Ok(sid);
    }
    for (aliases, base) in [(DOMAIN_RIDS, &domains.domain), (ROOT_RIDS, &domains.root)] {
        if let Some(&(_, rid)) = aliases
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(text))
        {
            let mut sid = base.clone().ok_or(ERROR_NONE_MAPPED)?;
            if sid[1] == 15 {
                return Err(ERROR_INVALID_SID);
            }
            sid[1] += 1;
            sid.extend_from_slice(&rid.to_le_bytes());
            return Ok(sid);
        }
    }
    Err(ERROR_INVALID_SID)
}

fn sid_text(s: &[u8], root: Option<&[u8]>) -> Result<String, u32> {
    static ALIASES: LazyLock<Vec<(&'static str, Vec<u8>)>> = LazyLock::new(|| {
        sid::ALIASES
            .iter()
            .filter_map(|&(key, kind)| sid::fixed_sid(kind).map(|bytes| (key, bytes)))
            .collect()
    });
    if s.len() < 8
        || s[0] != 1
        || s[1] > 15
        || s.len() != 8 + 4 * s[1] as usize
        || s[2..4] != [0, 0]
    {
        return Err(ERROR_INVALID_SID);
    }
    if let Some((name, _)) = ALIASES.iter().find(|(_, bytes)| bytes.as_slice() == s) {
        return Ok((*name).to_string());
    }
    if let Some(base) = root {
        if s.len() == base.len() + 4 && s[2..base.len()] == base[2..] {
            let rid = u32::from_le_bytes(s[base.len()..].try_into().unwrap());
            if let Some(&(alias, _)) = ROOT_RIDS.iter().find(|(_, value)| *value == rid) {
                return Ok(alias.to_owned());
            }
        }
    }
    let authority = u32::from_be_bytes(s[4..8].try_into().unwrap());
    let mut text = format!("S-1-{authority}");
    for rid in s[8..].chunks_exact(4) {
        let _ = write!(text, "-{}", u32::from_le_bytes(rid.try_into().unwrap()));
    }
    Ok(text)
}

fn object_guid(text: &str) -> Result<Option<[u8; 16]>, u32> {
    if text.is_empty() {
        return Ok(None);
    }
    if text.len() != 36 {
        return Err(RPC_S_INVALID_STRING_UUID);
    }
    let mut input = [0u8; 37];
    input[..36].copy_from_slice(text.as_bytes());
    let mut guid = [0u8; 16];
    let status = unsafe { crate::misc::rpcrt4::UuidFromStringA(input.as_ptr(), guid.as_mut_ptr()) };
    if status == 0 {
        Ok(Some(guid))
    } else {
        Err(RPC_S_INVALID_STRING_UUID)
    }
}

fn parse_ace(item: &str, domains: &Domains) -> Result<ParsedAce, u32> {
    let mut fields = item.split(';').map(|s| s.trim_start_matches(' '));
    let mut take = || fields.next().ok_or(ERROR_INVALID_ACL);
    let token = take()?;
    let mut kind = TYPES
        .iter()
        .find(|(name, _)| *name == token)
        .map(|(_, n)| *n)
        .ok_or_else(|| match token {
            "XA" | "XD" | "XU" | "ZA" | "RA" | "FL" => ERROR_NOT_SUPPORTED,
            _ => ERROR_INVALID_ACL,
        })?;
    let mut flags = 0;
    let mut bits = take()?;
    while !bits.is_empty() {
        let &(key, flag) = FLAGS
            .iter()
            .find(|(name, _)| bits.starts_with(name))
            .ok_or(ERROR_INVALID_ACL)?;
        flags |= flag;
        bits = &bits[key.len()..];
    }
    let mask = rights(take()?)?;
    let object = object_guid(take()?)?;
    let inherited = object_guid(take()?)?;
    let sid = sid_bytes(take()?, domains).map_err(|e| {
        if e == ERROR_INVALID_SID {
            ERROR_INVALID_ACL
        } else {
            e
        }
    })?;
    if fields.next().is_some() {
        return Err(ERROR_INVALID_ACL);
    }
    if kind == LABEL && (mask & !7 != 0 || sid[2..8] != [0, 0, 0, 0, 0, 16] || sid[1] != 1) {
        return Err(ERROR_INVALID_ACL);
    }
    let mut raw = None;
    if (5..=8).contains(&kind) {
        if object.is_none() && inherited.is_none() {
            // The equivalent non-object ACE carries the identical grant.
            kind -= OBJECT;
        } else {
            let mut bytes = mask.to_le_bytes().to_vec();
            let present = u32::from(object.is_some()) | (u32::from(inherited.is_some()) << 1);
            bytes.extend_from_slice(&present.to_le_bytes());
            if let Some(guid) = object {
                bytes.extend_from_slice(&guid);
            }
            if let Some(guid) = inherited {
                bytes.extend_from_slice(&guid);
            }
            bytes.extend_from_slice(&sid);
            raw = Some(bytes);
        }
    } else if object.is_some() || inherited.is_some() {
        return Err(ERROR_INVALID_ACL);
    }
    Ok(ParsedAce {
        ace_type: kind,
        ace_flags: flags,
        mask,
        sid,
        raw_body: raw,
    })
}

fn parse_acl(mut section: &str, sacl: bool, domains: &Domains) -> Result<(u16, Vec<u8>), u32> {
    let mut flags = if sacl {
        SE_SACL_PRESENT
    } else {
        SE_DACL_PRESENT
    };
    loop {
        section = section.trim_start_matches(' ');
        let Some(&(key, control)) = CONTROL.iter().find(|(name, _)| section.starts_with(name))
        else {
            break;
        };
        flags |= control << (sacl as u8);
        section = &section[key.len()..];
    }
    if section == "NO_ACCESS_CONTROL" {
        return Ok((flags, Vec::new()));
    }
    let mut entries = Vec::new();
    let mut size = 8usize;
    while !section.is_empty() {
        let body = section.strip_prefix('(').ok_or(ERROR_INVALID_ACL)?;
        let (item, rest) = body.split_once(')').ok_or(ERROR_INVALID_ACL)?;
        if item.contains('(') {
            return Err(ERROR_NOT_SUPPORTED);
        }
        let entry = parse_ace(item, domains)?;
        size += entry
            .raw_body
            .as_ref()
            .map_or(8 + entry.sid.len(), |v| 4 + v.len());
        if size > u16::MAX as usize {
            return Err(ERROR_INVALID_ACL);
        }
        entries.push(entry);
        section = rest.trim_start_matches(' ');
    }
    Ok((
        flags,
        serialize_acl(ACL_REVISION, &entries).map_err(|_| ERROR_INVALID_ACL)?,
    ))
}

pub(super) fn parse_sddl(text: &str) -> Result<Vec<u8>, u32> {
    parse_with_domains(text, &Domains::default())
}

fn parse_with_domains(mut text: &str, domains: &Domains) -> Result<Vec<u8>, u32> {
    if !text.is_ascii() {
        return Err(ERROR_INVALID_PARAMETER);
    }
    let mut parts: [Vec<u8>; 4] = Default::default();
    let mut order = Vec::with_capacity(4);
    let mut flags = 0;
    text = text.trim_matches(' ');
    while !text.is_empty() {
        let name = text.as_bytes()[0];
        if text.as_bytes().get(1) != Some(&b':') {
            return Err(ERROR_INVALID_PARAMETER);
        }
        let index = match name {
            b'O' => 0,
            b'G' => 1,
            b'S' => 2,
            b'D' => 3,
            _ => return Err(ERROR_INVALID_PARAMETER),
        };
        if order.contains(&index) {
            return Err(ERROR_INVALID_PARAMETER);
        }
        order.push(index);
        let body = &text[2..];
        let end = match body.find(':') {
            Some(colon) => colon.checked_sub(1).ok_or(ERROR_INVALID_PARAMETER)?,
            None => body.len(),
        };
        let section = body[..end].trim_matches(' ');
        text = &body[end..];
        if index < 2 {
            parts[index] = sid_bytes(section, domains)?;
        } else {
            let (control, acl) = parse_acl(section, index == 2, domains)?;
            flags |= control;
            parts[index] = acl;
        }
    }
    Ok(pack_relative_parts(flags, &parts, &order))
}

fn guid_text(guid: &[u8; 16]) -> String {
    let text = unsafe { crate::misc::guid_string(guid.as_ptr()) };
    text[1..text.len() - 1].to_ascii_lowercase()
}

fn append_ace(out: &mut String, entry: &ParsedAce, root: Option<&[u8]>) -> Result<(), u32> {
    let kind = entry.ace_type;
    let &(token, _) = TYPES
        .iter()
        .find(|(_, n)| *n == kind)
        .ok_or(ERROR_NOT_SUPPORTED)?;
    if entry.ace_flags & 0x20 != 0 {
        return Err(ERROR_NOT_SUPPORTED);
    }
    let mut object = String::new();
    let mut inherited = String::new();
    let (mask, sid) = match kind {
        0..=2 => (entry.mask, entry.sid.as_slice()),
        5..=8 => {
            let fields = trustee::object_ace(entry)?;
            if fields.flags & 1 != 0 {
                object = guid_text(&fields.object);
            }
            if fields.flags & 2 != 0 {
                inherited = guid_text(&fields.inherited);
            }
            (fields.mask, fields.sid)
        }
        _ => {
            let body = entry.raw_body.as_deref().ok_or(ERROR_INVALID_ACL)?;
            let (bytes, sid) = body.split_first_chunk::<4>().ok_or(ERROR_INVALID_ACL)?;
            (u32::from_le_bytes(*bytes), sid)
        }
    };
    out.push('(');
    out.push_str(token);
    out.push(';');
    for &(name, flag) in FLAGS {
        if entry.ace_flags & flag != 0 {
            out.push_str(name);
        }
    }
    let mask = mask_text(mask, kind == LABEL);
    let sid = sid_text(sid, root)?;
    let _ = write!(out, ";{mask};{object};{inherited};{sid})");
    Ok(())
}

fn format_sddl(
    control: u16,
    parts: &[Vec<u8>; 4],
    info: u32,
    root: Option<&[u8]>,
) -> Result<String, u32> {
    // Owner, primary group, DACL, SACL, mandatory label. No synthesized
    // resource claims, central policy or access-filter entries.
    if info & !0x1f != 0 {
        return Err(ERROR_NOT_SUPPORTED);
    }
    let mut out = String::new();
    for (index, key) in [(0, "O:"), (1, "G:")] {
        if info & (1 << index) != 0 && !parts[index].is_empty() {
            out.push_str(key);
            out.push_str(&sid_text(&parts[index], root)?);
        }
    }
    for (sacl, index, bit, key, present) in [
        (false, 3, 4, "D:", SE_DACL_PRESENT),
        (true, 2, 8, "S:", SE_SACL_PRESENT),
    ] {
        let label_only = sacl && info & 8 == 0 && info & 0x10 != 0;
        if (!label_only && info & bit == 0) || control & present == 0 {
            continue;
        }
        let acl = &parts[index];
        if acl.is_empty() {
            if !label_only {
                out.push_str(key);
                out.push_str("NO_ACCESS_CONTROL");
            }
            continue;
        }
        let (_, aces) = unsafe { parse_acl_bytes(acl.as_ptr()) }.map_err(|_| ERROR_INVALID_ACL)?;
        if label_only && !aces.iter().any(|e| e.ace_type == LABEL) {
            continue;
        }
        out.push_str(key);
        for &(name, flag) in CONTROL {
            if control & (flag << (sacl as u8)) != 0 {
                out.push_str(name);
            }
        }
        for entry in &aces {
            if !label_only || entry.ace_type == LABEL {
                append_ace(&mut out, entry, root)?;
            }
        }
    }
    Ok(out)
}

fn slots(output: *mut *mut u8, size: *mut u32) -> bool {
    !output.is_null()
        && inaccessible(output as usize, std::mem::size_of::<*mut u8>(), true).is_none()
        && (size.is_null() || inaccessible(size as usize, 4, true).is_none())
}

unsafe fn publish(bytes: &[u8], count: usize, output: *mut *mut u8, size: *mut u32) -> BOOL {
    let ptr = crate::heap::alloc(bytes.len(), false).cast::<u8>();
    if ptr.is_null() {
        return err(ERROR_NOT_ENOUGH_MEMORY, FALSE);
    }
    ptr::copy_nonoverlapping(bytes.as_ptr(), ptr, bytes.len());
    output.write_unaligned(ptr);
    if !size.is_null() {
        size.write_unaligned(count as u32);
    }
    TRUE
}

unsafe fn decode(
    text: *const u8,
    revision: u32,
    output: *mut *mut c_void,
    size: *mut u32,
    wide: bool,
) -> BOOL {
    if text.is_null() || !slots(output.cast(), size) {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    if revision != 1 {
        return err(ERROR_UNKNOWN_REVISION, FALSE);
    }
    if !acl::readable_name(text, !wide) {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let input = if wide {
        crate::strings::from_wide(text.cast())
    } else {
        crate::strings::from_ansi(text)
    };
    match parse_sddl(&input) {
        Ok(bytes) => publish(&bytes, bytes.len(), output.cast(), size),
        Err(e) => err(e, FALSE),
    }
}

unsafe fn encode(
    sd: *const c_void,
    revision: u32,
    info: u32,
    output: *mut *mut u8,
    len: *mut u32,
    wide: bool,
    root: Option<&[u8]>,
) -> BOOL {
    if sd.is_null() || !slots(output, len) {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    if revision != 1 {
        return err(ERROR_UNKNOWN_REVISION, FALSE);
    }
    let Some((flags, parts)) = descriptor::read_parts(sd.cast()) else {
        return err(ERROR_INVALID_SECURITY_DESCR, FALSE);
    };
    let text = match format_sddl(flags, &parts, info, root) {
        Ok(text) => text,
        Err(e) => return err(e, FALSE),
    };
    // All supported SDDL tokens and SID fields are ASCII.
    let count = text.len() + 1;
    let bytes = if wide {
        text.encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect()
    } else {
        let mut bytes = text.into_bytes();
        bytes.push(0);
        bytes
    };
    publish(&bytes, count, output, len)
}

pub unsafe extern "win64" fn ConvertStringSecurityDescriptorToSecurityDescriptorA(
    text: LPCSTR,
    revision: u32,
    output: *mut *mut c_void,
    size: *mut u32,
) -> BOOL {
    decode(text, revision, output, size, false)
}

pub unsafe extern "win64" fn ConvertStringSecurityDescriptorToSecurityDescriptorW(
    text: LPCWSTR,
    revision: u32,
    output: *mut *mut c_void,
    size: *mut u32,
) -> BOOL {
    decode(text.cast(), revision, output, size, true)
}

pub unsafe extern "win64" fn ConvertSecurityDescriptorToStringSecurityDescriptorA(
    sd: *const c_void,
    revision: u32,
    info: u32,
    output: *mut LPSTR,
    len: *mut u32,
) -> BOOL {
    encode(sd, revision, info, output, len, false, None)
}

pub unsafe extern "win64" fn ConvertSecurityDescriptorToStringSecurityDescriptorW(
    sd: *const c_void,
    revision: u32,
    info: u32,
    output: *mut LPWSTR,
    len: *mut u32,
) -> BOOL {
    encode(sd, revision, info, output.cast(), len, true, None)
}

// x64 sechost 10.0.26100.863: DomainA/W require a valid domain SID
// followed by an optional forest root SID. RootDomainW has just one SID.
// Never substitute a host domain or construct an authority for missing SIDs.
unsafe fn decode_scoped(
    domain: Option<*const u8>,
    root: *const u8,
    text: *const u8,
    wide: bool,
    revision: u32,
    output: *mut *mut c_void,
    size: *mut u32,
) -> BOOL {
    if text.is_null() || !slots(output.cast(), size) {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let Ok(domain) = domain.map(super::access::read_sid).transpose() else {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    };
    let Ok(root) = (!root.is_null())
        .then(|| super::access::read_sid(root))
        .transpose()
    else {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    };
    if revision != 1 {
        return err(ERROR_UNKNOWN_REVISION, FALSE);
    }
    let input = crate::kernel32::memory::read_terminated_text(text as usize, wide, 65536);
    match input.and_then(|text| parse_with_domains(&text, &Domains { domain, root })) {
        Ok(bytes) => {
            let result = publish(&bytes, bytes.len(), output.cast(), size);
            if result != FALSE {
                crate::teb::set_last_error(0);
            }
            result
        }
        Err(code) => err(code, FALSE),
    }
}

pub unsafe extern "win64" fn ConvertStringSDToSDDomainA(
    domain: *const u8,
    root: *const u8,
    text: LPCSTR,
    revision: u32,
    output: *mut *mut c_void,
    size: *mut u32,
) -> BOOL {
    decode_scoped(Some(domain), root, text, false, revision, output, size)
}

pub unsafe extern "win64" fn ConvertStringSDToSDDomainW(
    domain: *const u8,
    root: *const u8,
    text: LPCWSTR,
    revision: u32,
    output: *mut *mut c_void,
    size: *mut u32,
) -> BOOL {
    decode_scoped(
        Some(domain),
        root,
        text.cast(),
        true,
        revision,
        output,
        size,
    )
}

pub unsafe extern "win64" fn ConvertStringSDToSDRootDomainW(
    root: *const u8,
    text: LPCWSTR,
    revision: u32,
    output: *mut *mut c_void,
    size: *mut u32,
) -> BOOL {
    decode_scoped(None, root, text.cast(), true, revision, output, size)
}

pub unsafe extern "win64" fn ConvertSDToStringSDRootDomainW(
    root: *const u8,
    sd: *const c_void,
    revision: u32,
    info: u32,
    output: *mut LPWSTR,
    len: *mut u32,
) -> BOOL {
    if info == 0 {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    }
    let Ok(root) = (!root.is_null())
        .then(|| super::access::read_sid(root))
        .transpose()
    else {
        return err(ERROR_INVALID_PARAMETER, FALSE);
    };
    let result = encode(
        sd,
        revision,
        info,
        output.cast(),
        len,
        true,
        root.as_deref(),
    );
    if result != FALSE {
        crate::teb::set_last_error(0);
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::kernel32::memory::LocalFree;
    use crate::teb::last_error;
    use std::ptr::{null, null_mut};

    #[test]
    fn scoped_aliases_use_distinct_authorities_without_changing_ordinary_sddl() {
        let domain = sid::string_sid("S-1-5-21-11-22-33").unwrap();
        let root = sid::string_sid("S-1-5-21-11-22-44").unwrap();
        let scopes = Domains {
            domain: Some(domain.clone()),
            root: Some(root.clone()),
        };
        let bytes = parse_with_domains("O:DAG:EAD:(A;;GA;;;SA)", &scopes).unwrap();
        let (control, parts) = descriptor::read_parts(bytes.as_ptr()).unwrap();
        assert_eq!(parts[0], sid::string_sid("S-1-5-21-11-22-33-512").unwrap());
        assert_eq!(parts[1], sid::string_sid("S-1-5-21-11-22-44-519").unwrap());
        assert_eq!(
            format_sddl(control, &parts, 6, Some(&root)).unwrap(),
            "G:EAD:(A;;GA;;;SA)"
        );
        assert_eq!(
            format_sddl(control, &parts, 2, Some(&domain)).unwrap(),
            "G:S-1-5-21-11-22-44-519"
        );
        assert_eq!(parse_sddl("O:DA"), Err(ERROR_NONE_MAPPED));
    }

    #[test]
    fn conversion_signatures_are_registered() {
        let read_a: unsafe extern "win64" fn(LPCSTR, u32, *mut *mut c_void, *mut u32) -> BOOL =
            ConvertStringSecurityDescriptorToSecurityDescriptorA;
        let read_w: unsafe extern "win64" fn(LPCWSTR, u32, *mut *mut c_void, *mut u32) -> BOOL =
            ConvertStringSecurityDescriptorToSecurityDescriptorW;
        let write_a: unsafe extern "win64" fn(
            *const c_void,
            u32,
            u32,
            *mut LPSTR,
            *mut u32,
        ) -> BOOL = ConvertSecurityDescriptorToStringSecurityDescriptorA;
        let write_w: unsafe extern "win64" fn(
            *const c_void,
            u32,
            u32,
            *mut LPWSTR,
            *mut u32,
        ) -> BOOL = ConvertSecurityDescriptorToStringSecurityDescriptorW;
        for (name, ptr) in [
            (
                "ConvertStringSecurityDescriptorToSecurityDescriptorA",
                read_a as *const (),
            ),
            (
                "ConvertStringSecurityDescriptorToSecurityDescriptorW",
                read_w as *const (),
            ),
            (
                "ConvertSecurityDescriptorToStringSecurityDescriptorA",
                write_a as *const (),
            ),
            (
                "ConvertSecurityDescriptorToStringSecurityDescriptorW",
                write_w as *const (),
            ),
        ] {
            assert_eq!(crate::lookup("advapi32.dll", name), Some(ptr), "{name}");
        }
    }

    fn roundtrip(text: &str, info: u32) -> String {
        let bytes = parse_sddl(text).unwrap();
        let (control, parts) = descriptor::read_parts(bytes.as_ptr()).unwrap();
        format_sddl(control, &parts, info, None).unwrap()
    }

    #[test]
    fn sddl_masks_flags_and_between_entry_spaces_match_wine_cases() {
        for (input, value, expected) in [
            ("GA", 0x10000000, "GA"),
            ("1", 1, "CC"),
            ("020000000000", 0x8000_0000, "GR"),
            ("0X40000000", 0x4000_0000, "GW"),
            ("GRGWGX", 0xe000_0000, "GXGWGR"),
            ("RCSDWDWO", 0xf0000, "SDRCWDWO"),
            ("RPWPCCDCLCSWLODTCR", 0x1ff, "CCDCLCSWRPWPDTLOCR"),
            ("FAFRFWFX", 0x1f01ff, "FA"),
            ("KAKRKWKX", 0xf003f, "KA"),
            ("0xFFFFFFFF", u32::MAX, "0xffffffff"),
            ("GR0xFFFFFFFF", u32::MAX, "0xffffffff"),
            ("0xFFFFFGR", 0x800fffff, "0x800fffff"),
            ("0", 0, ""),
        ] {
            assert_eq!(rights(input), Ok(value), "{input}");
            assert_eq!(mask_text(value, false), expected, "{input}");
        }
        let bytes = parse_sddl(
            " D: (D;OICI;GA;;;BG) (D;OICI;GA;;;AN) (A;OICI;GAGRGWGX;;;AU) (A;OICI;GA;;;BA)",
        )
        .unwrap();
        assert_eq!(bytes.len(), 116);
        assert_eq!(&bytes[20..28], &[2, 0, 96, 0, 4, 0, 0, 0]);
        assert_eq!(roundtrip("D:( D; ; GA; ; ; WD )", 4), "D:(D;;GA;;;WD)");
        assert_eq!(
            roundtrip(
                "G:BAO:SYD:PARAI(A;IOOICI;GRGX;;;SU)S:AI(AU;FASA;0x12019f;;;WD)",
                15
            ),
            "O:SYG:BAD:PARAI(A;OICIIO;GXGR;;;SU)S:AI(AU;SAFA;0x12019f;;;WD)"
        );
    }

    #[test]
    fn sddl_preserves_null_and_absent_acls_separately_from_empty_lists() {
        assert_eq!(parse_sddl("").unwrap().len(), 20);
        assert_eq!(parse_sddl("D:").unwrap().len(), 28);
        assert_eq!(parse_sddl("S:").unwrap().len(), 28);
        let null_descriptor = parse_sddl("D:NO_ACCESS_CONTROL").unwrap();
        assert_eq!(null_descriptor.len(), 20);
        assert_eq!(&null_descriptor[2..4], &[4, 128]);
        assert_eq!(
            roundtrip("O:SYD:NO_ACCESS_CONTROLS:", 15),
            "O:SYD:NO_ACCESS_CONTROLS:"
        );
        assert_eq!(roundtrip("O:SYD:NO_ACCESS_CONTROLS:", 2), "");
        assert_eq!(roundtrip("D:PS:P", 15), "D:PS:P");
    }

    #[test]
    fn binary_object_guids_and_labels_roundtrip_without_dropping_fields() {
        let id = "12345678-9abc-def0-1234-56789abcdef0";
        let second = "02030405-0607-0809-0a0b-0c0d0e0f1011";
        for kind in ["OA", "OD", "OU", "OL"] {
            for (a, b) in [(id, second), (id, ""), ("", second)] {
                let input = format!("D:({kind};CI;RPWP;{a};{b};WD)");
                let bytes = parse_sddl(&input).unwrap();
                assert_eq!(bytes[20], 4);
                if !a.is_empty() {
                    assert_eq!(
                        &bytes[40..48],
                        &[0x78, 0x56, 0x34, 0x12, 0xbc, 0x9a, 0xf0, 0xde]
                    );
                }
                assert_eq!(roundtrip(&input, 4), input);
            }
        }
        assert_eq!(roundtrip("D:(OA;;GA;;;BU)", 4), "D:(A;;GA;;;BU)");
        let labels = "S:PARAI(AU;SA;GR;;;SY)(ML;;NWNR;;;S-1-16-12288)";
        assert_eq!(roundtrip(labels, 16), "S:PARAI(ML;;NWNR;;;HI)");
        assert_eq!(
            roundtrip(labels, 8),
            "S:PARAI(AU;SA;GR;;;SY)(ML;;NWNR;;;HI)"
        );
    }

    #[test]
    fn odd_guest_slots_return_exact_byte_and_character_lengths() {
        unsafe {
            let input="O:SYG:S-1-5-21-93476-23408-4576D:(A;NP;GAGXGWGR;;;SU)(A;IOID;CCDC;;;SU)S:(AU;OICINPIOIDSAFA;CCDCLCSWRPRC;;;SU)";
            let mut wide = vec![0x55u8];
            wide.extend(input.encode_utf16().chain([0]).flat_map(u16::to_le_bytes));
            let mut ptr = [0xa5u8; 10];
            let mut len = [0x33u8; 6];
            let slot = ptr.as_mut_ptr().add(1).cast::<*mut c_void>();
            let size = len.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                ConvertStringSecurityDescriptorToSecurityDescriptorW(
                    wide.as_ptr().add(1).cast(),
                    1,
                    slot,
                    size
                ),
                TRUE
            );
            let sd = slot.read_unaligned();
            let expected = parse_sddl(input).unwrap();
            assert_eq!(size.read_unaligned() as usize, expected.len());
            assert_eq!(
                std::slice::from_raw_parts(sd.cast::<u8>(), expected.len()),
                expected
            );
            let mut odd = vec![0x44u8];
            odd.extend(&expected);
            assert_eq!(
                ConvertSecurityDescriptorToStringSecurityDescriptorA(
                    odd.as_ptr().add(1).cast(),
                    1,
                    15,
                    slot.cast(),
                    size
                ),
                TRUE
            );
            let ansi = slot.read_unaligned();
            assert_eq!(crate::strings::from_ansi(ansi.cast()), input);
            assert_eq!(size.read_unaligned() as usize, input.len() + 1);
            assert_eq!(
                ConvertSecurityDescriptorToStringSecurityDescriptorW(sd, 1, 1, slot.cast(), size),
                TRUE
            );
            let owner = slot.read_unaligned();
            assert_eq!(crate::strings::from_wide(owner.cast()), "O:SY");
            assert_eq!(size.read_unaligned(), 5);
            assert_eq!((ptr[0], ptr[9], len[0], len[5]), (0xa5, 0xa5, 0x33, 0x33));
            for p in [owner, ansi, sd] {
                assert!(LocalFree(p).is_null());
            }
        }
    }

    #[test]
    fn invalid_input_fails_without_publishing_a_descriptor_or_losing_conditions() {
        unsafe {
            let mut out = ptr::dangling_mut::<u8>().cast::<c_void>();
            let saved = out;
            let mut size = 0xfeedbeef;
            for (text, rev, code) in [
                ("D:(A;;GA;;;WD)", 2, ERROR_UNKNOWN_REVISION),
                ("ERROR:(D;;GA;;;WD)", 1, ERROR_INVALID_PARAMETER),
                ("D:(D ;;GA;;;WD)", 1, ERROR_INVALID_ACL),
                ("D:(D;;GA ;;;WD)", 1, ERROR_INVALID_ACL),
                ("D:(D;;GA;;;WDANDSUCH)", 1, ERROR_INVALID_ACL),
                ("D:(A;;ROB;;;WD)", 1, ERROR_INVALID_ACL),
                ("D:(A;;0x100000000;;;WD)", 1, ERROR_INVALID_ACL),
                ("G:S-2-1-0", 1, ERROR_INVALID_SID),
                ("D:(OA;;GA;bad;;WD)", 1, RPC_S_INVALID_STRING_UUID),
                ("D:(XA;;GA;;;WD;(1==1))", 1, ERROR_NOT_SUPPORTED),
                ("D:(A;;GA;;;DA)", 1, ERROR_NONE_MAPPED),
                ("D:(A;;GA;;;WD", 1, ERROR_INVALID_ACL),
            ] {
                let input = format!("{text}\0");
                assert_eq!(
                    ConvertStringSecurityDescriptorToSecurityDescriptorA(
                        input.as_ptr(),
                        rev,
                        &mut out,
                        &mut size
                    ),
                    FALSE,
                    "{text}"
                );
                assert_eq!(last_error(), code, "{text}");
                assert_eq!((out, size), (saved, 0xfeedbeef));
            }
            assert_eq!(
                ConvertStringSecurityDescriptorToSecurityDescriptorA(
                    null(),
                    1,
                    &mut out,
                    null_mut()
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_INVALID_PARAMETER);
            let bytes = parse_sddl("O:SY").unwrap();
            assert_eq!(
                ConvertSecurityDescriptorToStringSecurityDescriptorW(
                    bytes.as_ptr().cast(),
                    1,
                    0x20,
                    ptr::addr_of_mut!(out).cast(),
                    null_mut()
                ),
                FALSE
            );
            assert_eq!(last_error(), ERROR_NOT_SUPPORTED);
            assert_eq!(out, saved);
        }
    }
}
