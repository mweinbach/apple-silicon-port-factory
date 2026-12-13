//! CryptFormatObject built-in formatters and the default binary display.
//! Adapted from Wine 12.0-rc2 dlls/crypt32/{object.c,crypt32.rc,tests/main.c}
//! and include/{wincrypt.h,wintrust.h}. Copyright 2005-2007 Juan Lang.
//! RDN quoting follows dlls/crypt32/str.c, Copyright 2006 Juan Lang for CodeWeavers.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! The English labels match the runtime's built-in OID table. Sizes are
//! bytes including the final UTF-16 NUL, even at odd guest addresses.

use super::asn1::{
    der_item_children, parse_der_item, DerItem, X509_ALTERNATE_NAME, X509_ASN_ENCODING,
    X509_BASIC_CONSTRAINTS2, X509_ENHANCED_KEY_USAGE, X509_KEY_USAGE,
};
use super::decode::{
    self, X509_AUTHORITY_INFO_ACCESS, X509_AUTHORITY_KEY_ID2, X509_CRL_DIST_POINTS,
};
use super::{crypt_error, guest_readable, guest_writable, oid, store};
use crate::misc::wintrust;
use crate::types::*;
use std::ffi::c_void;
use std::fmt::Write;

const MULTI_LINE: u32 = 1;
const NO_HEX: u32 = 0x10;
const BAD_TAG: u32 = 0x8009_310b;
const END_OF_DATA: u32 = 0x8009_3102;
const CORRUPT: u32 = 0x8009_3103;
const LARGE: u32 = 0x8009_3104;
const UNAVAILABLE: &str = "Information Not Available";
const FINANCIAL_CRITERIA: usize = 2002;
// Reserved for internal cases identified only by dotted OID.
const NETSCAPE_TYPE: usize = 0x1_0000;
const NETSCAPE_STRING: usize = 0x1_0001;

unsafe fn kind(oid: LPCSTR) -> Result<usize, u32> {
    if oid as usize <= u16::MAX as usize {
        return Ok(oid as usize);
    }
    Ok(match oid::text(oid)?.as_slice() {
        b"2.5.29.7" | b"2.5.29.8" | b"2.5.29.17" | b"2.5.29.18" => X509_ALTERNATE_NAME,
        b"2.5.29.15" => X509_KEY_USAGE,
        b"2.5.29.19" => X509_BASIC_CONSTRAINTS2,
        b"2.5.29.31" => X509_CRL_DIST_POINTS,
        b"2.5.29.35" => X509_AUTHORITY_KEY_ID2,
        b"2.5.29.37" => X509_ENHANCED_KEY_USAGE,
        b"1.3.6.1.5.5.7.1.1" => X509_AUTHORITY_INFO_ACCESS,
        b"1.3.6.1.4.1.311.2.1.27" => FINANCIAL_CRITERIA,
        b"2.16.840.1.113730.1.1" => NETSCAPE_TYPE,
        b"2.16.840.1.113730.1.2"
        | b"2.16.840.1.113730.1.3"
        | b"2.16.840.1.113730.1.4"
        | b"2.16.840.1.113730.1.7"
        | b"2.16.840.1.113730.1.8"
        | b"2.16.840.1.113730.1.12"
        | b"2.16.840.1.113730.1.13" => NETSCAPE_STRING,
        _ => 0,
    })
}

const HEX: &[u8; 16] = b"0123456789abcdef";

fn hex(bytes: &[u8]) -> String {
    let mut text = String::with_capacity(bytes.len() * 3);
    for &byte in bytes {
        if !text.is_empty() {
            text.push(' ');
        }
        text.push(HEX[usize::from(byte >> 4)] as char);
        text.push(HEX[usize::from(byte & 15)] as char);
    }
    text
}

// Sizing binary data needs no input access or allocation. Emit directly
// to the checked destination for large data. Expansion cannot be in-place.
unsafe fn binary(input: *const u8, len: u32, output: *mut u16, size: *mut u32) -> BOOL {
    let Some(needed) = len.checked_mul(6).map(|n| n.max(2)) else {
        return crypt_error(err::ERROR_OUTOFMEMORY);
    };
    if !output.is_null() {
        if size.read_unaligned() < needed {
            size.write_unaligned(needed);
            return crypt_error(err::ERROR_MORE_DATA);
        }
        let n = len as usize;
        let src = input as usize;
        let dst = output as usize;
        if !guest_readable(input, n)
            || !guest_writable(output, needed as usize / 2)
            || (n != 0 && src < dst.saturating_add(needed as usize) && dst < src.saturating_add(n))
        {
            return crypt_error(err::ERROR_INVALID_PARAMETER);
        }
        if n == 0 {
            output.write_unaligned(0);
        }
        for i in 0..n {
            let byte = input.add(i).read();
            output
                .add(i * 3)
                .write_unaligned(HEX[usize::from(byte >> 4)] as u16);
            output
                .add(i * 3 + 1)
                .write_unaligned(HEX[usize::from(byte & 15)] as u16);
            output
                .add(i * 3 + 2)
                .write_unaligned(if i + 1 == n { 0 } else { b' ' as u16 });
        }
    }
    size.write_unaligned(needed);
    TRUE
}

fn bits(value: &[u8], names: &[(u8, &str)], second: Option<&str>) -> Result<String, u32> {
    let (&unused, data) = value.split_first().ok_or(CORRUPT)?;
    if unused > 7 || (data.is_empty() && unused != 0) {
        return Err(CORRUPT);
    }
    if data.is_empty() || data.len() > 1 + usize::from(second.is_some()) {
        return Ok(UNAVAILABLE.to_owned());
    }
    let mut bytes = data.to_vec();
    let last = bytes.len() - 1;
    bytes[last] &= 0xff << unused;
    let mut labels: Vec<&str> = names
        .iter()
        .filter_map(|&(mask, label)| (bytes[0] & mask != 0).then_some(label))
        .collect();
    if bytes.get(1).is_some_and(|b| b & 0x80 != 0) {
        labels.extend(second);
    }
    Ok(format!("{} ({})", labels.join(", "), hex(&bytes)))
}

fn key_usage(value: &[u8], netscape: bool) -> Result<String, u32> {
    if netscape {
        bits(
            value,
            &[
                (0x80, "SSL Client Authentication"),
                (0x40, "SSL Server Authentication"),
                (0x20, "S/MIME"),
                (0x10, "Signature"),
                (0x04, "SSL CA"),
                (0x02, "S/MIME CA"),
                (0x01, "Signature CA"),
            ],
            None,
        )
    } else {
        // Both CRL constants alias 0x02 in wincrypt.h and appear in the
        // Wine display table. The ninth usage bit is the first of byte 2.
        bits(
            value,
            &[
                (0x80, "Digital Signature"),
                (0x40, "Non-Repudiation"),
                (0x20, "Key Encipherment"),
                (0x10, "Data Encipherment"),
                (0x08, "Key Agreement"),
                (0x04, "Certificate Signing"),
                (0x02, "Off-line CRL Signing"),
                (0x02, "CRL Signing"),
                (0x01, "Encipher Only"),
            ],
            Some("Decipher Only"),
        )
    }
}

fn boolean(item: &DerItem<'_>) -> Result<bool, u32> {
    if item.tag != 1 || item.val.len() != 1 {
        return Err(BAD_TAG);
    }
    Ok(item.val[0] != 0)
}

fn constraints(parts: &[DerItem<'_>], sep: &str) -> Result<String, u32> {
    let (ca, rest) = match parts {
        [first, rest @ ..] if first.tag == 1 => (boolean(first)?, rest),
        _ => (false, parts),
    };
    let subject = if ca { "CA" } else { "End Entity" };
    let path = match rest {
        [] => "None".to_owned(),
        [item] if item.tag == 2 => {
            (decode::decode_der_u32(item.val).ok_or(CORRUPT)? as i32).to_string()
        }
        _ => return Err(BAD_TAG),
    };
    Ok(format!(
        "Subject Type={subject}{sep}Path Length Constraint={path}"
    ))
}

fn oid_value(item: &DerItem<'_>) -> Result<String, u32> {
    if item.tag != 6 {
        return Err(BAD_TAG);
    }
    wintrust::try_decode_oid_str(item.val).ok_or(CORRUPT)
}

fn string_value(item: &DerItem<'_>) -> Result<String, u32> {
    let text = match item.tag {
        0x0c => std::str::from_utf8(item.val)
            .map_err(|_| CORRUPT)?
            .to_owned(),
        0x12..=0x14 | 0x16 | 0x1a => item.val.iter().copied().map(char::from).collect(),
        0x1e if item.val.len() % 2 == 0 => {
            let words = item
                .val
                .chunks_exact(2)
                .map(|v| u16::from_be_bytes([v[0], v[1]]))
                .collect::<Vec<_>>();
            String::from_utf16(&words).map_err(|_| CORRUPT)?
        }
        _ => return Err(BAD_TAG),
    };
    if text.contains('\0') {
        return Err(CORRUPT);
    }
    Ok(text)
}

struct Layout {
    sep: &'static str,
    colon: &'static str,
    heading: &'static str,
    indent: &'static str,
}

impl Layout {
    fn new(multiline: bool) -> Self {
        if multiline {
            Self {
                sep: "\r\n",
                colon: ":\r\n",
                heading: "\r\n",
                indent: "     ",
            }
        } else {
            Self {
                sep: ", ",
                colon: ": ",
                heading: ": ",
                indent: "",
            }
        }
    }

    fn directory(&self, bytes: &[u8], depth: usize) -> Result<String, u32> {
        let (dn, trailing) = parse_der_item(bytes).ok_or(CORRUPT)?;
        if dn.tag != 0x30 || !trailing.is_empty() {
            return Err(BAD_TAG);
        }
        let pad = self.indent.repeat(depth);
        let mut result = vec![];
        for rdn in der_item_children(dn.val).ok_or(CORRUPT)?.iter().rev() {
            if rdn.tag != 0x31 {
                return Err(BAD_TAG);
            }
            let mut values = vec![];
            for field in der_item_children(rdn.val).ok_or(CORRUPT)? {
                if field.tag != 0x30 {
                    return Err(BAD_TAG);
                }
                let pair = der_item_children(field.val).ok_or(CORRUPT)?;
                let [oid, value] = pair.as_slice() else {
                    return Err(BAD_TAG);
                };
                let oid = oid_value(oid)?;
                let key =
                    decode::oid_label(decode::CRYPT_RDN_ATTR_OID_GROUP_ID, &oid).unwrap_or(&oid);
                let mut value = string_value(value)?;
                if value.starts_with(|c: char| c.is_ascii_whitespace())
                    || value.ends_with(|c: char| c.is_ascii_whitespace())
                    || value.contains(['+', ',', '"', '=', '<', '>', ';', '#', '\n'])
                {
                    value = format!("\"{}\"", value.replace('"', "\"\""));
                }
                values.push(format!("{pad}{key}={value}"));
            }
            result.push(values.join(" + "));
        }
        Ok(result.join(self.sep))
    }

    fn name(&self, item: &DerItem<'_>, depth: usize) -> Result<String, u32> {
        let indent = self.indent.repeat(depth);
        let value = match item.tag {
            0x81 | 0x82 | 0x86 => {
                let label = match item.tag {
                    0x81 => "Email Address",
                    0x82 => "DNS Name",
                    _ => "URL",
                };
                if item.val.contains(&0) || !item.val.is_ascii() {
                    return Err(CORRUPT);
                }
                format!(
                    "{label}={}",
                    std::str::from_utf8(item.val).map_err(|_| CORRUPT)?
                )
            }
            0xa4 => {
                let dn = self.directory(item.val, depth + 1)?;
                let split = if self.indent.is_empty() {
                    "="
                } else {
                    self.colon
                };
                format!("Directory Address{split}{dn}")
            }
            0x87 if matches!(item.val.len(), 4 | 8) => {
                let ipv4 = |s: &[u8]| std::net::Ipv4Addr::new(s[0], s[1], s[2], s[3]);
                let mut text = format!("IP Address={}", ipv4(item.val));
                if item.val.len() == 8 {
                    let mask = ipv4(&item.val[4..]);
                    if self.indent.is_empty() {
                        let _ = write!(text, "/{mask}");
                    } else {
                        let _ = write!(text, "\r\n{indent}Mask={mask}");
                    }
                }
                text
            }
            0x87 if item.val.len() == 16 => {
                let octets: [u8; 16] = item.val.try_into().map_err(|_| CORRUPT)?;
                format!("IP Address={}", std::net::Ipv6Addr::from(octets))
            }
            _ => return Err(err::ERROR_NOT_SUPPORTED),
        };
        Ok(format!("{indent}{value}"))
    }

    fn names(&self, parts: &[DerItem<'_>], depth: usize) -> Result<String, u32> {
        let entries = parts
            .iter()
            .map(|item| self.name(item, depth))
            .collect::<Result<Vec<_>, _>>()?;
        Ok(entries.join(self.sep))
    }

    fn authority_key(&self, parts: &[DerItem<'_>]) -> Result<String, u32> {
        let mut fields = vec![];
        let mut next = 0;
        for item in parts {
            let id = item.tag & 0x1f;
            if id < next {
                return Err(BAD_TAG);
            }
            next = id + 1;
            match item.tag {
                0x80 if !item.val.is_empty() => fields.push(format!("KeyID={}", hex(item.val))),
                0xa1 if !item.val.is_empty() => {
                    let names = der_item_children(item.val).ok_or(CORRUPT)?;
                    fields.push(format!(
                        "Certificate Issuer{}{}",
                        self.colon,
                        self.names(&names, 1)?
                    ));
                }
                0x82 if !item.val.is_empty() => {
                    let serial = item.val.iter().rev().copied().collect::<Vec<_>>();
                    fields.push(format!("Certificate Serial Number={}", hex(&serial)));
                }
                0x80 | 0xa1 | 0x82 => {}
                _ => return Err(BAD_TAG),
            }
        }
        Ok(fields.join(self.sep))
    }

    fn access(&self, parts: &[DerItem<'_>]) -> Result<String, u32> {
        if parts.is_empty() {
            return Ok(UNAVAILABLE.to_owned());
        }
        let mut descriptions = vec![];
        for (i, item) in parts.iter().enumerate() {
            if item.tag != 0x30 {
                return Err(BAD_TAG);
            }
            let pair = der_item_children(item.val).ok_or(CORRUPT)?;
            let [method, location] = pair.as_slice() else {
                return Err(BAD_TAG);
            };
            let oid = oid_value(method)?;
            let label = match oid.as_str() {
                "1.3.6.1.5.5.7.48.1" => "OCSP",
                "1.3.6.1.5.5.7.48.2" => "CA Issuers",
                _ => "Unknown Access Method",
            };
            let location_sep = if self.indent.is_empty() {
                "="
            } else {
                self.colon
            };
            descriptions.push(format!(
                "[{}]Authority Info Access{}{}Access Method={label} ({oid}){}{}Alternative Name{location_sep}{}",
                i + 1, self.heading, self.indent, self.sep, self.indent, self.name(location, 2)?
            ));
        }
        Ok(descriptions.join(self.sep))
    }

    fn distribution(&self, parts: &[DerItem<'_>]) -> Result<String, u32> {
        let mut descriptions = vec![];
        let sep = if self.indent.is_empty() {
            ":"
        } else {
            self.colon
        };
        for (i, item) in parts.iter().enumerate() {
            if item.tag != 0x30 {
                return Err(BAD_TAG);
            }
            let fields = der_item_children(item.val).ok_or(CORRUPT)?;
            // object.c displays the first populated field, preferring a
            // distribution point name over reasons and CRL issuer.
            let Some(field) = fields.first() else {
                continue;
            };
            let description = match field.tag {
                0xa0 => {
                    let (name, trailing) = parse_der_item(field.val).ok_or(CORRUPT)?;
                    if !trailing.is_empty() {
                        return Err(CORRUPT);
                    }
                    if name.tag != 0xa0 {
                        return Err(err::ERROR_NOT_SUPPORTED);
                    }
                    let names = der_item_children(name.val).ok_or(CORRUPT)?;
                    format!(
                        "Distribution Point Name{sep}{}Full Name{sep}{}",
                        self.indent.repeat(2),
                        self.names(&names, 3)?
                    )
                }
                0x81 => {
                    let reasons = bits(
                        field.val,
                        &[
                            (0x40, "Key Compromise"),
                            (0x20, "CA Compromise"),
                            (0x10, "Affiliation Changed"),
                            (8, "Superseded"),
                            (4, "Operation Ceased"),
                            (2, "Certificate Hold"),
                        ],
                        None,
                    )?;
                    format!("CRL Reason={reasons}")
                }
                0xa2 => {
                    let names = der_item_children(field.val).ok_or(CORRUPT)?;
                    format!("CRL Issuer{sep}{}", self.names(&names, 2)?)
                }
                _ => return Err(BAD_TAG),
            };
            descriptions.push(format!(
                "[{}]CRL Distribution Point{}{}{description}",
                i + 1,
                self.heading,
                self.indent
            ));
        }
        if descriptions.is_empty() {
            return Ok(UNAVAILABLE.to_owned());
        }
        Ok(descriptions.concat())
    }
}

fn extension(kind: usize, bytes: &[u8], multiline: bool) -> Result<String, u32> {
    let layout = Layout::new(multiline);
    let (item, trailing) = parse_der_item(bytes).ok_or(END_OF_DATA)?;
    if !trailing.is_empty() {
        return Err(CORRUPT);
    }
    if kind == NETSCAPE_STRING {
        return string_value(&item);
    }
    if matches!(kind, X509_KEY_USAGE | NETSCAPE_TYPE) {
        if item.tag != 3 {
            return Err(BAD_TAG);
        }
        return key_usage(item.val, kind == NETSCAPE_TYPE);
    }
    if item.tag != 0x30 {
        return Err(BAD_TAG);
    }
    let fields = der_item_children(item.val).ok_or(CORRUPT)?;
    match kind {
        X509_ALTERNATE_NAME => layout.names(&fields, 0),
        X509_BASIC_CONSTRAINTS2 => constraints(&fields, layout.sep),
        X509_AUTHORITY_KEY_ID2 => layout.authority_key(&fields),
        X509_AUTHORITY_INFO_ACCESS => layout.access(&fields),
        X509_CRL_DIST_POINTS => layout.distribution(&fields),
        X509_ENHANCED_KEY_USAGE => {
            let mut usages = vec![];
            for field in &fields {
                let oid = oid_value(field)?;
                let label = decode::oid_label(decode::CRYPT_ENHKEY_USAGE_OID_GROUP_ID, &oid)
                    .unwrap_or("Unknown Key Usage");
                usages.push(format!("{label} ({oid})"));
            }
            Ok(usages.join(layout.sep))
        }
        FINANCIAL_CRITERIA => {
            let [available, meets] = fields.as_slice() else {
                return Err(BAD_TAG);
            };
            let yes_no = if boolean(meets)? { "Yes" } else { "No" };
            if boolean(available)? {
                Ok(format!(
                    "Financial Information=Available{}Meets Criteria={yes_no}",
                    layout.sep
                ))
            } else {
                Ok("Financial Information=Not Available".to_owned())
            }
        }
        _ => Err(err::ERROR_FILE_NOT_FOUND),
    }
}

pub(super) unsafe fn object(
    encoding: u32,
    format_type: u32,
    flags: u32,
    parameters: *mut c_void,
    oid: LPCSTR,
    input: *const u8,
    len: u32,
    output: *mut c_void,
    size: *mut u32,
) -> BOOL {
    if !guest_writable(size, 1) {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    let kind = match kind(oid) {
        Ok(kind) => kind,
        Err(e) => return crypt_error(e),
    };
    if encoding & 0xffff != X509_ASN_ENCODING
        || !matches!(
            kind,
            X509_KEY_USAGE
                | X509_ALTERNATE_NAME
                | X509_BASIC_CONSTRAINTS2
                | X509_AUTHORITY_KEY_ID2
                | X509_AUTHORITY_INFO_ACCESS
                | X509_CRL_DIST_POINTS
                | X509_ENHANCED_KEY_USAGE
                | FINANCIAL_CRITERIA
                | NETSCAPE_TYPE
                | NETSCAPE_STRING
        )
    {
        if let Some(result) = oid::format(
            encoding,
            format_type,
            flags,
            parameters,
            oid,
            input,
            len,
            output,
            size,
        ) {
            return result;
        }
        if encoding & 0xffff != X509_ASN_ENCODING || flags & NO_HEX != 0 {
            return crypt_error(err::ERROR_FILE_NOT_FOUND);
        }
        return binary(input, len, output.cast(), size);
    }
    if len == 0 {
        return crypt_error(E_INVALIDARG as u32);
    }
    // Keep the temporary string and DER parser bounded even when a caller
    // presents a massive mapping as one certificate extension.
    if len > 16 * 1024 * 1024 {
        return crypt_error(LARGE);
    }
    if !guest_readable(input, len as usize) {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    let input = std::slice::from_raw_parts(input, len as usize);
    match extension(kind, input, flags & MULTI_LINE != 0) {
        Ok(text) => {
            let bytes = text
                .encode_utf16()
                .chain([0])
                .flat_map(u16::to_le_bytes)
                .collect::<Vec<_>>();
            store::write_bytes(&bytes, output.cast(), size)
        }
        Err(error) => crypt_error(error),
    }
}

#[cfg(test)]
mod tests {
    use super::super::CryptFormatObject;
    use super::*;
    use std::ptr::{null, null_mut};

    unsafe fn check(oid: LPCSTR, flags: u32, input: &[u8], expected: &str) {
        let mut storage = [0x55u8; 6];
        let size = storage.as_mut_ptr().add(1).cast();
        let call = |dst| {
            CryptFormatObject(
                0x1_0001,
                0,
                flags,
                null_mut(),
                oid,
                input.as_ptr(),
                input.len() as u32,
                dst,
                size,
            )
        };
        let bytes = expected
            .encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect::<Vec<_>>();
        assert_eq!(call(null_mut()), TRUE);
        assert_eq!(size.read_unaligned(), bytes.len() as u32);
        let mut output = vec![0xcc; bytes.len() + 2];
        size.write_unaligned(bytes.len() as u32 - 1);
        let dst = output.as_mut_ptr().add(1).cast();
        assert_eq!(call(dst), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_MORE_DATA);
        assert_eq!(size.read_unaligned(), bytes.len() as u32);
        assert!(output.iter().all(|&b| b == 0xcc));
        assert_eq!(call(dst), TRUE);
        assert_eq!(&output[1..1 + bytes.len()], &bytes);
        assert_eq!(output[0], 0xcc);
        assert_eq!(output[bytes.len() + 1], 0xcc);
        assert_eq!((storage[0], storage[5]), (0x55, 0x55));
    }

    #[test]
    fn default_hex_size_includes_the_wide_nul() {
        unsafe {
            check(null(), 0, &[], "");
            check(null(), 0, &[2, 1, 1], "02 01 01");
            check(
                c"1.2.3".as_ptr().cast(),
                MULTI_LINE,
                &[0xaa, 0xb, 0xff],
                "aa 0b ff",
            );
            let mut size = 0;
            for (encoding, flags, oid, error) in [
                (0, 0, null(), err::ERROR_FILE_NOT_FOUND),
                (1, NO_HEX, null(), err::ERROR_FILE_NOT_FOUND),
                (1, 0, c"2.5.29.35".as_ptr().cast(), E_INVALIDARG as u32),
            ] {
                assert_eq!(
                    CryptFormatObject(
                        encoding,
                        0,
                        flags,
                        null_mut(),
                        oid,
                        null(),
                        0,
                        null_mut(),
                        &mut size
                    ),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), error);
            }
            assert_eq!(
                CryptFormatObject(
                    1,
                    0,
                    0,
                    null_mut(),
                    null(),
                    null(),
                    u32::MAX,
                    null_mut(),
                    &mut size
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_OUTOFMEMORY);
        }
    }

    #[test]
    fn certificate_usage_and_layout_are_selected_by_oid_or_number() {
        unsafe {
            check(
                X509_KEY_USAGE as LPCSTR,
                NO_HEX,
                &[3, 3, 7, 0xa0, 0x80],
                "Digital Signature, Key Encipherment, Decipher Only (a0 80)",
            );
            check(
                c"2.5.29.19".as_ptr().cast(),
                MULTI_LINE,
                &[0x30, 6, 1, 1, 0xff, 2, 1, 5],
                "Subject Type=CA\r\nPath Length Constraint=5",
            );
            check(
                X509_BASIC_CONSTRAINTS2 as LPCSTR,
                0,
                &[0x30, 0],
                "Subject Type=End Entity, Path Length Constraint=None",
            );
            check(
                X509_ENHANCED_KEY_USAGE as LPCSTR,
                NO_HEX,
                &[0x30, 14, 6, 8, 43, 6, 1, 5, 5, 7, 3, 3, 6, 2, 42, 3],
                "Code Signing (1.3.6.1.5.5.7.3.3), Unknown Key Usage (1.2.3)",
            );
            check(
                FINANCIAL_CRITERIA as LPCSTR,
                0,
                &[0x30, 6, 1, 1, 0xff, 1, 1, 0],
                "Financial Information=Available, Meets Criteria=No",
            );
            check(
                c"2.16.840.1.113730.1.13".as_ptr().cast(),
                0,
                &[0x16, 3, b'f', b'o', b'o'],
                "foo",
            );
            check(
                c"2.16.840.1.113730.1.1".as_ptr().cast(),
                0,
                &[3, 2, 2, 0x44],
                "SSL Server Authentication, SSL CA (44)",
            );
        }
    }

    #[test]
    fn names_serial_order_and_nested_extension_indentation() {
        unsafe {
            check(
                c"2.5.29.17".as_ptr().cast(),
                MULTI_LINE,
                b"\x30\x0a\x82\x02ab\x87\x04\x7f\x00\x00\x01",
                "DNS Name=ab\r\nIP Address=127.0.0.1",
            );
            check(
                X509_ALTERNATE_NAME as LPCSTR,
                0,
                b"\x30\x12\xa4\x10\x30\x0e\x31\x0c\x30\x0a\x06\x03\x55\x04\x03\x13\x03a,b",
                "Directory Address=CN=\"a,b\"",
            );
            check(
                X509_AUTHORITY_KEY_ID2 as LPCSTR,
                0,
                &[0x30, 8, 0x80, 2, 0xaa, 0xbb, 0x82, 2, 0x01, 0x02],
                "KeyID=aa bb, Certificate Serial Number=02 01",
            );
            check(X509_AUTHORITY_INFO_ACCESS as LPCSTR,0,b"\x30\x0f\x30\x0d\x06\x08\x2b\x06\x01\x05\x05\x07\x30\x01\x86\x01x","[1]Authority Info Access: Access Method=OCSP (1.3.6.1.5.5.7.48.1), Alternative Name=URL=x");
            check(X509_CRL_DIST_POINTS as LPCSTR,MULTI_LINE,b"\x30\x09\x30\x07\xa0\x05\xa0\x03\x86\x01x","[1]CRL Distribution Point\r\n     Distribution Point Name:\r\n          Full Name:\r\n               URL=x");
        }
        assert_eq!(
            extension(X509_KEY_USAGE, &[3, 2, 8, 0], false),
            Err(CORRUPT)
        );
        assert_eq!(
            extension(X509_BASIC_CONSTRAINTS2, &[0x30, 4], false),
            Err(END_OF_DATA)
        );
        assert_eq!(
            extension(X509_ALTERNATE_NAME, b"\x30\x05\x82\x03a\0b", false),
            Err(CORRUPT)
        );
    }
}
