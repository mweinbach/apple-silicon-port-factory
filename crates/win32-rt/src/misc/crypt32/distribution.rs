//! X.509 distribution-point metadata. Adapted from Wine 12.0-rc2
//! dlls/crypt32/{crl,decode,encode}.c, Copyright 2005-2009 Juan Lang,
//! LGPL-2.1-or-later, with the Win64 layouts in include/wincrypt.h.
//! URLs are compared as strings. This module never follows them, inspects
//! revocation entries or performs signature or trust-policy checks.

use super::asn1::{self, parse_der_item, strict_der_children, CertExtension, DerItem};
use super::{err, guest_readable, oid};
use std::ffi::c_void;
use std::ptr::addr_of;

mod encode;
pub(super) use encode::encode;

const BADTAG: u32 = 0x8009_310b; // CRYPT_E_ASN1_BADTAG
const LARGE: u32 = 0x8009_3104; // CRYPT_E_ASN1_LARGE
const MAX_EXTENSION: usize = 1024 * 1024;
const MAX_ITEMS: usize = 4096;
const MAX_NAMES: usize = 256;

const _: () = {
    assert!(size_of::<CertExtension>() == 32);
    assert!(std::mem::offset_of!(CertExtension, value) == 16);
};

// A malformed array must never look like a missing issuing-distribution
// extension. Check all OID strings and reject duplicate scope extensions.
pub(super) unsafe fn extension<'a>(
    count: u32,
    extensions: *const c_void,
    desired: &[u8],
) -> Result<Option<&'a [u8]>, u32> {
    let array = extensions.cast::<CertExtension>();
    let count = count as usize;
    if count > MAX_ITEMS {
        return Err(LARGE);
    }
    if !guest_readable(array, count) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let mut value = None;
    for i in 0..count {
        let item = array.add(i);
        let name = oid::text_bounded(addr_of!((*item).psz_obj_id).read_unaligned(), 1024)?;
        if !name.contains(&b'.')
            || name.split(|&b| b == b'.').any(|part| {
                part.is_empty()
                    || part.len() > 1 && part[0] == b'0'
                    || !part.iter().all(u8::is_ascii_digit)
            })
        {
            return Err(err::ERROR_INVALID_DATA);
        }
        if name != desired {
            continue;
        }
        if value.is_some() {
            return Err(err::ERROR_INVALID_DATA);
        }
        let bytes = addr_of!((*item).value);
        if addr_of!((*bytes).cb_data).read_unaligned() as usize > MAX_EXTENSION {
            return Err(LARGE);
        }
        value = Some(asn1::read_blob_slice(bytes.cast()).ok_or(err::ERROR_INVALID_PARAMETER)?);
    }
    Ok(value)
}

fn one(data: &[u8], tag: u8) -> Result<DerItem<'_>, u32> {
    let Some((item, [])) = parse_der_item(data) else {
        return Err(BADTAG);
    };
    if item.tag != tag || !asn1::minimal_der_length(&item) {
        return Err(BADTAG);
    }
    Ok(item)
}

fn names(data: &[u8]) -> Result<Vec<DerItem<'_>>, u32> {
    let entries = strict_der_children(data, MAX_NAMES).ok_or(BADTAG)?;
    for entry in &entries {
        match entry.tag {
            0x81 | 0x82 | 0x86 => {
                if !entry.val.is_ascii() || entry.val.contains(&0) {
                    return Err(BADTAG);
                }
            }
            0xa4 => {
                one(entry.val, 0x30)?;
            }
            0x87 => {}
            _ => return Err(err::ERROR_NOT_SUPPORTED),
        }
    }
    Ok(entries)
}

fn full_name(item: DerItem<'_>) -> Result<Vec<DerItem<'_>>, u32> {
    if item.val.first() == Some(&0xa1) {
        // A name relative to the CRL issuer is not a full GeneralNames list.
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    names(one(item.val, 0xa0)?.val)
}

fn reasons(data: &[u8]) -> Result<(&[u8], u32), u32> {
    let Some((&unused, bits)) = data.split_first() else {
        return Err(BADTAG);
    };
    if unused > 7 || bits.is_empty() || bits[bits.len() - 1] & ((1 << unused) - 1) != 0 {
        return Err(BADTAG);
    }
    Ok((bits, unused as u32))
}

fn boolean(data: &[u8]) -> Result<bool, u32> {
    match data {
        [0] => Ok(false),
        [0xff] => Ok(true),
        _ => Err(BADTAG),
    }
}

#[derive(Default)]
pub(super) struct Issuing<'a> {
    pub(super) name: Option<Vec<DerItem<'a>>>,
    pub(super) users: bool,
    pub(super) authorities: bool,
    pub(super) reasons: Option<(&'a [u8], u32)>,
    pub(super) indirect: bool,
}

pub(super) fn issuing(data: &[u8]) -> Result<Issuing<'_>, u32> {
    if data.len() > MAX_EXTENSION {
        return Err(LARGE);
    }
    let body = one(data, 0x30)?;
    let mut result = Issuing::default();
    let mut previous = None;
    for field in strict_der_children(body.val, 5).ok_or(BADTAG)? {
        let number = field.tag & 31;
        if previous.is_some_and(|old| number <= old) {
            return Err(BADTAG);
        }
        previous = Some(number);
        match field.tag {
            0xa0 => result.name = Some(full_name(field)?),
            0x81 => result.users = boolean(field.val)?,
            0x82 => result.authorities = boolean(field.val)?,
            0x83 => result.reasons = Some(reasons(field.val)?),
            0x84 => result.indirect = boolean(field.val)?,
            _ => return Err(err::ERROR_NOT_SUPPORTED),
        }
    }
    Ok(result)
}

fn comparable(name: Option<&[DerItem<'_>]>) -> Result<(), u32> {
    let entries = name
        .filter(|n| !n.is_empty())
        .ok_or(err::ERROR_NOT_SUPPORTED)?;
    for entry in entries {
        match entry.tag {
            0x86 if !entry.val.is_empty() => {}
            0xa4 => {
                let rdn_sequence = one(entry.val, 0x30)?;
                if rdn_sequence.val.is_empty() {
                    return Err(BADTAG);
                }
                asn1::validate_der_name(rdn_sequence.val).ok_or(BADTAG)?;
            }
            _ => return Err(err::ERROR_NOT_SUPPORTED),
        }
    }
    Ok(())
}

// RFC 5280 section 4.2.1.13 names reason bits 1 through 8, with
// bit 0 unused. The general codec can represent other BIT STRINGs, but
// the selector cannot silently treat an unknown reason as unrestricted.
fn supported_reasons((bits, _): (&[u8], u32)) -> bool {
    let valid = match bits {
        [first] => first & 0x80 == 0,
        [first, second] => first & 0x80 == 0 && second & 0x7f == 0,
        _ => false,
    };
    valid && bits.iter().any(|&byte| byte != 0)
}

impl Issuing<'_> {
    // Restricted certificate classes, indirect issuers and relative names
    // need additional context. Never discard those conditions for a match.
    pub(super) fn check_supported(&self) -> Result<(), u32> {
        if self.users
            || self.authorities
            || self.indirect
            || !self.reasons.is_none_or(supported_reasons)
        {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        comparable(self.name.as_deref())
    }

    pub(super) fn matches(&self, data: &[u8]) -> Result<bool, u32> {
        if data.len() > MAX_EXTENSION {
            return Err(LARGE);
        }
        self.check_supported()?;
        let wanted = self.name.as_deref().ok_or(err::ERROR_NOT_SUPPORTED)?;
        let body = one(data, 0x30)?;
        let mut found = false;
        // Validate every point, even after a match, so a truncated or
        // unsupported trailing item cannot be hidden behind a valid one.
        for point in strict_der_children(body.val, MAX_ITEMS).ok_or(BADTAG)? {
            if point.tag != 0x30 {
                return Err(BADTAG);
            }
            let fields = strict_der_children(point.val, 3).ok_or(BADTAG)?;
            let (name, reason) = match fields.as_slice() {
                [first] if first.tag == 0xa0 => (full_name(*first)?, None),
                [first, second] if first.tag == 0xa0 && second.tag == 0x81 => {
                    (full_name(*first)?, Some(reasons(second.val)?))
                }
                _ => return Err(err::ERROR_NOT_SUPPORTED),
            };
            comparable(Some(&name))?;
            if !reason.is_none_or(supported_reasons) {
                return Err(err::ERROR_NOT_SUPPORTED);
            }
            // Wine crl.c compares the bytes, ignoring cUnusedBits. Both
            // encodings have already passed the zero-padding check.
            if let Some((required, _)) = self.reasons {
                if reason.map(|(bits, _)| bits) != Some(required) {
                    continue;
                }
            }
            found |= wanted.len() == name.len()
                && wanted.iter().zip(name).all(|(a, b)| {
                    a.tag == b.tag
                        && match a.tag {
                            0x86 => a.val.eq_ignore_ascii_case(b.val),
                            0xa4 => a.val == b.val,
                            _ => false,
                        }
                });
        }
        Ok(found)
    }
}

// OwnedCertContext stores the original certificate DER and does not expose
// a guest CERT_EXTENSION array. Locate its [3] EXPLICIT Extensions field in
// that immutable snapshot. Only the public distribution metadata is used.
pub(super) fn certificate_points(der: &[u8]) -> Result<Option<&[u8]>, u32> {
    let body = one(der, 0x30)?;
    let top = strict_der_children(body.val, 3).ok_or(BADTAG)?;
    if top.len() != 3 || top[0].tag != 0x30 {
        return Err(BADTAG);
    }
    let fields = strict_der_children(top[0].val, 10).ok_or(BADTAG)?;
    let mut wrappers = fields.iter().filter(|item| item.tag == 0xa3);
    let Some(wrapper) = wrappers.next() else {
        return Ok(None);
    };
    if wrappers.next().is_some() || wrapper.raw.len() > MAX_EXTENSION {
        return Err(BADTAG);
    }
    let sequence = one(wrapper.val, 0x30)?;
    let mut value = None;
    for extension in strict_der_children(sequence.val, MAX_ITEMS).ok_or(BADTAG)? {
        if extension.tag != 0x30 {
            return Err(BADTAG);
        }
        let parts = strict_der_children(extension.val, 3).ok_or(BADTAG)?;
        let (oid, data) = match parts.as_slice() {
            [oid, data] => (oid, data),
            [oid, critical, data] if critical.tag == 1 => {
                boolean(critical.val)?;
                (oid, data)
            }
            _ => return Err(BADTAG),
        };
        if !asn1::valid_der_oid(oid) || data.tag != 4 {
            return Err(BADTAG);
        }
        if oid.val == [0x55, 0x1d, 31] && value.replace(data.val).is_some() {
            return Err(err::ERROR_INVALID_DATA);
        }
    }
    Ok(value)
}
