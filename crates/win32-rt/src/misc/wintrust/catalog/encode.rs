//! Unsigned catalog encoding. This is the inverse of the bounded CTL decoder
//! in catalog.rs and follows the MakeCat fixture in Wine 12.0-rc2
//! dlls/wintrust/tests/crypt.c. Copyright 2007 Paul Vriens and 2008 Hans
//! Leidekker for CodeWeavers. LGPL-2.1-or-later.

use super::*;

// 1.3.6.1.4.1.311.12.1.2 / .3 are the versioned catalog member algorithms.
const CATALOG_V1: &[u8] = &[0x2b, 6, 1, 4, 1, 0x82, 0x37, 12, 1, 2];
const CATALOG_V2: &[u8] = &[0x2b, 6, 1, 4, 1, 0x82, 0x37, 12, 1, 3];

pub(super) fn tag(kind: u8, bytes: &[u8]) -> Vec<u8> {
    let len = bytes.len();
    let mut result = Vec::with_capacity(len + 6);
    result.push(kind);
    if len < 128 {
        result.push(len as u8);
    } else {
        let skip = (len.leading_zeros() / 8) as usize;
        let length = len.to_be_bytes();
        result.push(0x80 | (length.len() - skip) as u8);
        result.extend_from_slice(&length[skip..]);
    }
    result.extend_from_slice(bytes);
    result
}

pub(super) fn seq<const N: usize>(items: [Vec<u8>; N]) -> Vec<u8> {
    tag(0x30, &items.concat())
}

fn integer(number: u32) -> Vec<u8> {
    let bytes = number.to_be_bytes();
    let mut first = 0;
    while first < bytes.len() - 1 {
        if (bytes[first] == 0 && bytes[first + 1] & 0x80 == 0)
            || (bytes[first] == 0xff && bytes[first + 1] & 0x80 != 0)
        {
            first += 1;
        } else {
            break;
        }
    }
    tag(2, &bytes[first..])
}

fn bmp(text: &str) -> Vec<u8> {
    tag(
        0x1e,
        &text
            .encode_utf16()
            .flat_map(u16::to_be_bytes)
            .collect::<Vec<_>>(),
    )
}

pub(super) fn header(version: u32) -> Vec<u8> {
    let mut time = crate::types::SYSTEMTIME::default();
    unsafe {
        crate::kernel32::time::GetSystemTime(&mut time);
    }
    let (kind, year) = if (1950..2050).contains(&time.wYear) {
        (0x17, format!("{:02}", time.wYear % 100))
    } else {
        (0x18, format!("{:04}", time.wYear))
    };
    let now = format!(
        "{year}{:02}{:02}{:02}{:02}{:02}Z",
        time.wMonth, time.wDay, time.wHour, time.wMinute, time.wSecond
    );
    let alg = if version == 0x200 {
        CATALOG_V2
    } else {
        CATALOG_V1
    };
    [
        seq([tag(6, OID_CATALOG_LIST)]),
        tag(4, &crate::misc::new_guid()),
        tag(kind, now.as_bytes()),
        seq([tag(6, alg), tag(5, &[])]),
    ]
    .concat()
}

pub(super) fn version(algorithm: &[u8]) -> u32 {
    if algorithm == CATALOG_V2 {
        0x200
    } else {
        0x100
    }
}

pub(super) fn attribute(name: &str, flags: u32, value: &[u8]) -> Vec<u8> {
    seq([bmp(name), integer(flags), tag(4, value)])
}

fn property(oid: &[u8], values: &[u8]) -> Vec<u8> {
    seq([tag(6, oid), tag(0x31, values)])
}

fn row(id: &[u8], mut fields: Vec<Vec<u8>>) -> Vec<u8> {
    // DER SET OF must use lexicographic ordering of the entire encoding.
    fields.sort_unstable();
    seq([tag(4, id), tag(0x31, &fields.concat())])
}

pub(super) fn member(
    name: &str,
    subject: &[u8; 16],
    version: u32,
    indirect: &[u8],
) -> Result<Vec<u8>> {
    let (_, digest) = catalog_indirect(sequence(indirect)?.0)?;
    if digest.is_empty() || digest.len() > 64 {
        return Err(err::ERROR_INVALID_DATA);
    }
    let id = if reference_tag(digest, digest)? == name {
        digest.to_vec()
    } else {
        name.encode_utf16()
            .chain([0])
            .flat_map(u16::to_le_bytes)
            .collect()
    };
    let guid = unsafe { crate::misc::guid_string(subject.as_ptr()) };
    let info = seq([bmp(&guid), integer(version)]);
    Ok(row(
        &id,
        vec![
            property(OID_SPC_INDIRECT_DATA, indirect),
            property(OID_MEMBER_INFO, &info),
        ],
    ))
}

fn record(member: &Member) -> Vec<u8> {
    let mut fields = member.wire_attributes.clone();
    if !member.attributes.is_empty() {
        let mut attrs: Vec<_> = member
            .attributes
            .iter()
            .map(|item| item.encoded.as_ref())
            .collect();
        attrs.sort_unstable();
        fields.push(property(OID_NAME_VALUE, &attrs.concat()));
    }
    row(&member.identifier, fields)
}

pub(super) fn unsigned(catalog: &Catalog) -> Result<Vec<u8>> {
    if !catalog.unsigned {
        // This writer never removes a signer's data or claims that any
        // signer covered newly supplied member metadata.
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let mut ctl = catalog.header.clone();
    let mut members = Vec::new();
    for member in catalog.members.iter().rev() {
        let member = member.as_ref().ok_or(CRYPT_E_ATTRIBUTES_MISSING)?;
        members.extend_from_slice(&record(member));
        if members.len() > MAX_CATALOG_BYTES {
            return Err(CRYPT_E_ASN1_LARGE);
        }
    }
    if !members.is_empty() {
        ctl.extend_from_slice(&tag(0x30, &members));
    }
    let mut exts = catalog.extra_extensions.clone();
    for attribute in &catalog.attributes {
        exts.extend_from_slice(&seq([tag(6, OID_NAME_VALUE), tag(4, &attribute.encoded)]));
    }
    if !exts.is_empty() {
        ctl.extend_from_slice(&tag(0xa0, &tag(0x30, &exts)));
    }
    let content = seq([tag(6, OID_CTL), tag(0xa0, &tag(0x30, &ctl))]);
    let data = seq([integer(1), tag(0x31, &[]), content, tag(0x31, &[])]);
    let catalog = seq([tag(6, OID_SIGNED_DATA), tag(0xa0, &data)]);
    if catalog.len() > MAX_CATALOG_BYTES {
        return Err(CRYPT_E_ASN1_LARGE);
    }
    Ok(catalog)
}
