// SPDX-License-Identifier: LGPL-2.1-or-later
//! Bind Authenticode SignedData to a guest cabinet or installer image.
//! The trust provider separately authenticates the CMS signer and chain.
//! Object identifiers follow wintrust.h. Compound stream ordering and
//! metadata follow the Signify description of SignedMsiFile and MS-CFB.

use super::*;
use crate::misc::bcrypt::Digest;
use std::borrow::Cow;

mod document;

const SIGNED_DATA: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 7, 2];
const INDIRECT: &[u8] = &[0x2b, 6, 1, 4, 1, 0x82, 0x37, 2, 1, 4];
const CABINET: &[u8] = &[0x2b, 6, 1, 4, 1, 0x82, 0x37, 2, 1, 25];
const SIP_INFO: &[u8] = &[0x2b, 6, 1, 4, 1, 0x82, 0x37, 2, 1, 30];
const INSTALLER: [u8; 16] = guid("000c10f1-0000-0000-c000-000000000046").to_bytes();
const MAX_SIGNATURE: usize = 16 << 20;
type Checked<T> = Result<T, HRESULT>;

// Fixed-depth DER reader. Do not accept an ambiguous encoding or search
// for a digest somewhere else in unauthenticated certificate attributes.
struct Der<'a>(&'a [u8]);
impl<'a> Der<'a> {
    fn field(&mut self, tag: u8) -> Checked<&'a [u8]> {
        let [actual, first, rest @ ..] = self.0 else {
            return Err(BAD_DIGEST);
        };
        if *actual != tag {
            return Err(BAD_DIGEST);
        }
        let (length, bytes) = match *first {
            n @ 0..=127 => (usize::from(n), rest),
            n @ 0x81..=0x84 => {
                let width = usize::from(n & 127);
                let raw = rest.get(..width).ok_or(BAD_DIGEST)?;
                let count = raw.iter().fold(0usize, |n, &b| n * 256 + usize::from(b));
                if raw[0] == 0 || count < 128 {
                    return Err(BAD_DIGEST);
                }
                (count, &rest[width..])
            }
            _ => return Err(BAD_DIGEST),
        };
        let result = bytes.get(..length).ok_or(BAD_DIGEST)?;
        self.0 = &bytes[length..];
        Ok(result)
    }

    fn single(mut self, tag: u8) -> Checked<Self> {
        let value = Self(self.field(tag)?);
        self.end()?;
        Ok(value)
    }

    fn end(self) -> Checked<()> {
        if self.0.is_empty() {
            Ok(())
        } else {
            Err(BAD_DIGEST)
        }
    }

    fn expect(&mut self, tag: u8, value: &[u8]) -> Checked<()> {
        if self.field(tag)? == value {
            Ok(())
        } else {
            Err(BAD_DIGEST)
        }
    }
}

fn subject(mut attr: Der<'_>, msi: bool) -> Checked<()> {
    if msi {
        attr.expect(6, SIP_INFO)?;
        let mut sip = attr.single(0x30)?;
        sip.expect(2, &[1])?;
        sip.expect(4, &INSTALLER)?;
        for _ in 0..5 {
            sip.expect(2, &[0])?;
        }
        return sip.end();
    }
    attr.expect(6, CABINET)?;
    // A simple file or URL link is descriptive. An embedded serialized
    // moniker can contain a second digest of the signature offset and
    // requires a different verifier.
    if attr.0.is_empty() {
        return Ok(());
    }
    if attr.0.first() == Some(&0x30) {
        attr = attr.single(0x30)?;
        if attr.0.first() == Some(&3) {
            attr.expect(3, &[0])?;
        }
        if attr.0.is_empty() {
            return Ok(());
        }
        attr = attr.single(0xa0)?;
    }
    match attr.0.first() {
        Some(0x80) => {
            attr.single(0x80)?;
        }
        Some(0xa2) => {
            let file = attr.single(0xa2)?;
            match file.0.first() {
                Some(0x80) => {
                    file.single(0x80)?;
                }
                Some(0x81) => {
                    file.single(0x81)?;
                }
                _ => return Err(BAD_DIGEST),
            }
        }
        _ => return Err(UNKNOWN_PROVIDER),
    }
    Ok(())
}

fn indirect(signature: &[u8], msi: bool) -> Checked<(Digest, &[u8])> {
    let mut envelope = Der(signature).single(0x30)?;
    envelope.expect(6, SIGNED_DATA)?;
    let mut signed = envelope.single(0xa0)?.single(0x30)?;
    signed.field(2)?;
    signed.field(0x31)?;
    let mut content = Der(signed.field(0x30)?);
    content.expect(6, INDIRECT)?;
    let mut value = content.single(0xa0)?;
    if value.0.first() == Some(&4) {
        value = value.single(4)?;
    }
    let mut data = value.single(0x30)?;
    subject(Der(data.field(0x30)?), msi)?;
    let mut info = data.single(0x30)?;
    let mut algorithm = Der(info.field(0x30)?);
    let digest = match algorithm.field(6)? {
        [0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 1] => Digest::Sha256,
        [0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 2] => Digest::Sha384,
        [0x60, 0x86, 0x48, 1, 0x65, 3, 4, 2, 3] => Digest::Sha512,
        _ => return Err(UNKNOWN_PROVIDER),
    };
    if !algorithm.0.is_empty() {
        algorithm.expect(5, &[])?;
        algorithm.end()?;
    }
    let hash = info.single(4)?.0;
    if hash.len() != digest.len() || signed.0.is_empty() {
        return Err(BAD_DIGEST);
    }
    Ok((digest, hash))
}

fn cabinet(data: &[u8]) -> Checked<&[u8]> {
    if data.len() < 36 || !data.starts_with(b"MSCF") {
        return Err(FAILED);
    }
    if data[30] & 4 == 0 {
        return Err(NO_SIGNATURE);
    }
    // CFHEADER plus 20 reserve bytes. Only standalone cabinets with
    // CAB_SIGNINFO and an appended signature use this digest layout.
    if data.len() < 60
        || data[24..26] != [3, 1]
        || data[30..32] != [4, 0]
        || data[36..40] != [20, 0, 0, 0]
        || data[40..44] != [0, 0, 16, 0]
    {
        return Err(UNKNOWN_PROVIDER);
    }
    let word = |start| u32::from_le_bytes(data[start..start + 4].try_into().unwrap()) as usize;
    let offset = word(44);
    let size = word(48);
    let folders = u16::from_le_bytes([data[26], data[27]]) as usize;
    if offset != word(8)
        || word(16) < 60 + 8 * folders
        || word(16) > offset
        || size > MAX_SIGNATURE
        || offset.checked_add(size) != Some(data.len())
        || data[52..60] != [0; 8]
    {
        return Err(BAD_DIGEST);
    }
    let tail = &data[offset..];
    let mut cert = Der(tail);
    cert.field(0x30)?;
    if cert.0.len() > 7 || cert.0.iter().any(|&byte| byte != 0) {
        return Err(BAD_DIGEST);
    }
    let signature = &tail[..size - cert.0.len()];
    let (algorithm, expected) = indirect(signature, false)?;
    // Omit csumHeader and the signature reserve, retaining the first
    // reserve member's length. Folder records and file data are contiguous.
    let actual =
        algorithm.hash_slices(&[&data[..4], &data[8..36], &data[40..42], &data[60..offset]]);
    if actual != expected {
        return Err(BAD_DIGEST);
    }
    Ok(signature)
}

pub(super) fn message(data: &[u8]) -> Checked<Cow<'_, [u8]>> {
    if data.starts_with(&OLE_CF_MAGIC) {
        return document::signature(data).map(Cow::Owned);
    }
    if data.starts_with(b"MSCF") {
        return cabinet(data).map(Cow::Borrowed);
    }
    if data.starts_with(b"MZ") || data.starts_with(&[0x30]) {
        return Ok(Cow::Borrowed(data));
    }
    Err(FAILED)
}

#[cfg(test)]
mod tests;
