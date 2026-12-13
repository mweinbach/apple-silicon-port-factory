//! Catalog members use the same hashing rules as the administrator APIs.
//! An indirect data record contains metadata and a digest, never a verdict.

use super::super::super::{admin, asn1::sip, OID_SHA1, OID_SHA256};
use super::*;
use crate::misc::crypt32::sip_readable_file;
use std::os::unix::fs::FileExt;

const IMAGE: [u8; 16] = [
    0xb8, 0xaa, 0x89, 0xc6, 0x78, 0x8e, 0xd0, 0x11, 0x8c, 0x47, 0, 0xc0, 0x4f, 0xc2, 0x95, 0xee,
];
const FLAT: [u8; 16] = [
    0x42, 0x1a, 0x35, 0xde, 0x59, 0x8e, 0xd0, 0x11, 0x8c, 0x47, 0, 0xc0, 0x4f, 0xc2, 0x95, 0xee,
];
const SPC_LINK: &[u8] = &[0x2b, 6, 1, 4, 1, 0x82, 0x37, 2, 1, 25];

pub(super) struct Data {
    pub(super) subject: [u8; 16],
    pub(super) digest: Vec<u8>,
    pub(super) indirect: Vec<u8>,
}

fn from_file(handle: HANDLE, algorithm: Digest) -> Result<Data> {
    use encode::{seq, tag};
    let convert =
        |e: std::io::Error| crate::types::errno_to_win32(e.raw_os_error().unwrap_or(libc::EIO));
    catalog_file_attributes(handle)?;
    let source = sip_readable_file(handle)?;
    let file = source.file();
    let before = file.metadata().map_err(convert)?;
    if !before.is_file() {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let mut magic = [0; 8];
    let length = before.len().min(8) as usize;
    file.read_exact_at(&mut magic[..length], 0)
        .map_err(convert)?;
    if magic.starts_with(b"MSCF") || magic == [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1] {
        // A cabinet or structured document may require a separate SIP.
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let mut position = 0;
    let digest = admin::member_digest(
        algorithm,
        before.len(),
        |offset, buffer| file.read_exact_at(buffer, offset).map_err(convert),
        |buffer| {
            let size = (before.len() - position).min(buffer.len() as u64) as usize;
            file.read_exact_at(&mut buffer[..size], position)
                .map_err(convert)?;
            position += size as u64;
            Ok(size)
        },
    )?;
    let after = file.metadata().map_err(convert)?;
    if before.len() != after.len()
        || before.modified().map_err(convert)? != after.modified().map_err(convert)?
    {
        return Err(err::ERROR_SHARING_VIOLATION);
    }
    let (subject, metadata) = if magic.starts_with(b"MZ") {
        (
            IMAGE,
            seq([tag(6, sip::PE_IMAGE_OID), sip::PE_IMAGE_DATA.to_vec()]),
        )
    } else {
        // MakeCat's generic-file SPC_LINK uses the historical obsolete
        // link marker, encoded as an implicit big-endian BMP string.
        let link: Vec<u8> = "<<<Obsolete>>>"
            .encode_utf16()
            .flat_map(u16::to_be_bytes)
            .collect();
        (FLAT, seq([tag(6, SPC_LINK), tag(0xa2, &tag(0x80, &link))]))
    };
    let oid = match algorithm {
        Digest::Sha1 => OID_SHA1,
        Digest::Sha256 => OID_SHA256,
        _ => return Err(admin::NTE_BAD_ALGID),
    };
    let id = seq([tag(6, oid), tag(5, &[])]);
    let indirect = seq([metadata, seq([id, tag(4, &digest)])]);
    Ok(Data {
        subject,
        digest,
        indirect,
    })
}

pub(super) fn member(path: &str, algorithm: Digest) -> Result<Data> {
    let (dir, _) = path.rsplit_once('\\').ok_or(err::ERROR_INVALID_NAME)?;
    if dir.len() > 2 {
        publish::directory(dir, false)?;
    }
    let handle = file::create_file(path, GENERIC_READ, 3, 0)?;
    let data = from_file(handle, algorithm);
    crate::handles::close(handle);
    data
}
