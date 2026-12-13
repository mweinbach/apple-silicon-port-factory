//! Catalog and Software Publisher Certificate object codecs, adapted from Wine
//! 12.0-rc2 dlls/wintrust/{asn.c,wintrust.spec,tests/asn.c} and include/wintrust.h.
//! The statement-type provider uses dlls/wintrust/register.c, its wire
//! value in dlls/wintrust/tests/softpub.c and the equivalent OID array
//! layout in dlls/crypt32/{encode,decode}.c.
//! Copyright 2005-2010 Juan Lang, Copyright 2004 Francois Gouget,
//! Copyright 2006 Paul Vriens, 2010 Andrey Turkin, 2016 Mark Jansen.
//! Wine-derived portions are LGPL-2.1-or-later, see LICENSE-LGPL-2.1.
//!
//! These are raw Crypt{En,De}codeObject providers. The dispatcher selects the
//! provider and handles allocation. The provider only processes caller memory.

use super::{encode_oid_str, parse_der_elem, try_decode_oid_str, DerElem};
use crate::kernel32::memory::{guest_io_accessible, read_guest_io_bytes, write_guest_io_bytes};
use crate::types::{err, E_INVALIDARG};
use std::ffi::c_void;

pub(super) mod sip;
pub use sip::{
    CryptSIPCreateIndirectData, CryptSIPPutSignedDataMsg, CryptSIPRemoveSignedDataMsg,
    CryptSIPVerifyIndirectData,
};

type Result<T> = std::result::Result<T, u32>;
const ACCESS_VIOLATION: u32 = crate::ntdll::STATUS_ACCESS_VIOLATION as u32;
const CRYPT_E_BAD_ENCODE: u32 = 0x8009_2002;
const CRYPT_E_INVALID_IA5_STRING: u32 = 0x8009_2022;
const CRYPT_E_ASN1_ERROR: u32 = 0x8009_3100;
const CRYPT_E_ASN1_EOD: u32 = 0x8009_3102;
pub(super) const CRYPT_E_ASN1_CORRUPT: u32 = 0x8009_3103;
pub(super) const CRYPT_E_ASN1_LARGE: u32 = 0x8009_3104;
const CRYPT_E_ASN1_BADTAG: u32 = 0x8009_310b;
const CRYPT_DECODE_NOCOPY_FLAG: u32 = 1;

// Match crypt32's limit on the number of sibling ASN.1 items.
const MAX_KEY_PURPOSES: usize = 4096;
const URL: u32 = 1;
const MONIKER: u32 = 2;
const FILE: u32 = 3;
const LINK_SIZE: usize = 40; // DWORD choice, padding, union with SPC_SERIALIZED_OBJECT
const IMAGE_SIZE: usize = 72; // SPC_IMAGE link pointer and four CRYPT_DATA_BLOBs
const IMAGE_BLOBS: [(usize, u8); 4] = [(8, 0x81), (24, 0x82), (40, 0x83), (56, 0x84)];
const _: () = {
    assert!(size_of::<usize>() == 8);
    assert!(size_of::<super::CryptDataBlob>() == 16);
    assert!(size_of::<super::CryptBitBlob>() == 24);
    assert!(size_of::<super::CryptAlgId>() == 24);
};

#[derive(Clone, Copy)]
enum Codec {
    Member,
    NameValue,
    Financial,
    MinimalCriteria,
    Indirect,
    Link,
    PeImage,
    SigInfo,
    Agency,
    Opus,
    Statement,
}

// Read scalar fields by their Win64 offsets. Guest objects, strings and even
// the DWORD size arguments can straddle an unaligned guest page boundary.
#[derive(Clone, Copy)]
struct Guest(*const u8);

impl Guest {
    unsafe fn field<const N: usize>(self, offset: usize) -> Result<[u8; N]> {
        let addr = (self.0 as usize)
            .checked_add(offset)
            .ok_or(ACCESS_VIOLATION)?;
        if !guest_io_accessible(addr, N, false) {
            return Err(ACCESS_VIOLATION);
        }
        let mut bytes = [0; N];
        read_guest_io_bytes(addr as *const u8, &mut bytes).map_err(|_| ACCESS_VIOLATION)?;
        Ok(bytes)
    }

    unsafe fn dword(self, offset: usize) -> Result<u32> {
        Ok(u32::from_le_bytes(self.field(offset)?))
    }

    unsafe fn pointer(self, offset: usize) -> Result<Self> {
        Ok(Self(usize::from_le_bytes(self.field(offset)?) as *const u8))
    }

    // Check page accessibility in chunks, but never read through a terminator.
    unsafe fn string<const UNIT: usize>(self) -> Result<Vec<u8>> {
        let mut bytes = Vec::new();
        if self.0.is_null() {
            return Ok(bytes);
        }
        let mut addr = self.0 as usize;
        let mut end = 0;
        for _ in 0..crate::strings::DEFAULT_MAX_STR_LEN {
            let next = addr.checked_add(UNIT).ok_or(ACCESS_VIOLATION)?;
            if next > end {
                // A PE section can end partway through a guest page.
                // A denied suffix after the terminator need not be readable.
                let mut span = (4096 - addr % 4096).max(UNIT);
                while !guest_io_accessible(addr, span, false) {
                    if span == UNIT {
                        return Err(ACCESS_VIOLATION);
                    }
                    span = (span / 2).max(UNIT);
                }
                end = addr.checked_add(span).ok_or(ACCESS_VIOLATION)?;
            }
            let mut unit = [0; UNIT];
            read_guest_io_bytes(addr as *const u8, &mut unit).map_err(|_| ACCESS_VIOLATION)?;
            if unit == [0; UNIT] {
                return Ok(bytes);
            }
            // UTF-16LE to ASN.1 BMPString, or a single ASCII byte for OIDs.
            bytes.extend(unit.into_iter().rev());
            addr = next;
        }
        Err(CRYPT_E_ASN1_LARGE)
    }

    unsafe fn blob(self, offset: usize) -> Result<Encoded> {
        let size = self.dword(offset)?;
        if size == 0 {
            return Ok(Encoded::default());
        }
        Ok(Encoded::blob(self.pointer(offset + 8)?, size, 0xff))
    }

    unsafe fn oid(self) -> Result<Encoded> {
        let bytes = if self.0.is_null() {
            Vec::new()
        } else {
            let text = self.string::<1>()?;
            let text = std::str::from_utf8(&text).map_err(|_| CRYPT_E_ASN1_ERROR)?;
            encode_oid_str(text).ok_or(CRYPT_E_ASN1_ERROR)?
        };
        tlv(0x06, [Encoded::bytes(bytes)])
    }
}

unsafe fn write(dst: *mut u8, bytes: &[u8]) -> Result<()> {
    if !guest_io_accessible(dst as usize, bytes.len(), true) {
        return Err(ACCESS_VIOLATION);
    }
    write_guest_io_bytes(dst, bytes).map_err(|_| ACCESS_VIOLATION)
}

struct Output {
    dst: *mut u8,
    size: *mut u32,
    capacity: usize,
}

impl Output {
    unsafe fn new(dst: *mut u8, size: *mut u32) -> Result<Self> {
        if !guest_io_accessible(size as usize, 4, true) {
            return Err(ACCESS_VIOLATION);
        }
        // The size argument is output-only for a sizing query.
        let capacity = if dst.is_null() {
            0
        } else {
            Guest(size.cast()).dword(0)? as usize
        };
        Ok(Self {
            dst,
            size,
            capacity,
        })
    }

    unsafe fn ready(&self, needed: u32) -> Result<bool> {
        write(self.size.cast(), &needed.to_le_bytes())?;
        if self.dst.is_null() {
            return Ok(false);
        }
        if self.capacity < needed as usize {
            return Err(err::ERROR_MORE_DATA);
        }
        if !guest_io_accessible(self.dst as usize, needed as usize, true) {
            return Err(ACCESS_VIOLATION);
        }
        Ok(true)
    }
}

// Delay copying opaque blobs until the caller supplies a large enough buffer.
// Sizing an object depends on cbData alone, even for a missing pbData.
enum Piece {
    Bytes(Vec<u8>),
    Blob(Guest, u32, u8),
}

#[derive(Default)]
struct Encoded {
    size: u32,
    pieces: Vec<Piece>,
}

impl Encoded {
    // Only fixed-size fields, bounded strings and OIDs are materialized here.
    fn bytes(bytes: Vec<u8>) -> Self {
        Self {
            size: bytes.len() as u32,
            pieces: vec![Piece::Bytes(bytes)],
        }
    }

    fn blob(src: Guest, size: u32, mask: u8) -> Self {
        Self {
            size,
            pieces: vec![Piece::Blob(src, size, mask)],
        }
    }

    fn append(&mut self, item: Self) -> Result<()> {
        self.size = self.size.checked_add(item.size).ok_or(CRYPT_E_ASN1_LARGE)?;
        self.pieces.extend(item.pieces);
        Ok(())
    }

    unsafe fn finish(self, output: Output) -> Result<()> {
        if !output.ready(self.size)? {
            return Ok(());
        }
        let mut out = Vec::new();
        out.try_reserve_exact(self.size as usize)
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        for piece in self.pieces {
            match piece {
                Piece::Bytes(bytes) => out.extend_from_slice(&bytes),
                Piece::Blob(src, len, mask) => {
                    let len = len as usize;
                    if !guest_io_accessible(src.0 as usize, len, false) {
                        return Err(ACCESS_VIOLATION);
                    }
                    let start = out.len();
                    out.resize(start + len, 0);
                    read_guest_io_bytes(src.0, &mut out[start..]).map_err(|_| ACCESS_VIOLATION)?;
                    if let Some(last) = out[start..].last_mut() {
                        *last &= mask;
                    }
                }
            }
        }
        write_guest_io_bytes(output.dst, &out).map_err(|_| ACCESS_VIOLATION)
    }
}

fn tlv<const N: usize>(tag: u8, items: [Encoded; N]) -> Result<Encoded> {
    let len = items
        .iter()
        .try_fold(0u32, |sum, item| sum.checked_add(item.size))
        .ok_or(CRYPT_E_ASN1_LARGE)?;
    let mut header = vec![tag];
    if len < 128 {
        header.push(len as u8);
    } else {
        let skip = (len.leading_zeros() / 8) as usize;
        header.push(0x80 | (4 - skip) as u8);
        header.extend_from_slice(&len.to_be_bytes()[skip..]);
    }
    let mut out = Encoded::bytes(header);
    for item in items {
        out.append(item)?;
    }
    Ok(out)
}

// Catalog flags and versions use signed, minimal two's-complement INTEGERs.
fn integer(value: u32) -> Result<Encoded> {
    let be = value.to_be_bytes();
    let mut first = 0;
    while first < 3 && be[first] == if be[first + 1] & 0x80 != 0 { 0xff } else { 0 } {
        first += 1;
    }
    tlv(0x02, [Encoded::bytes(be[first..].to_vec())])
}

unsafe fn encode_link(link: Guest) -> Result<Encoded> {
    match link.dword(0)? {
        URL => {
            let wide = link.pointer(8)?.string::<2>()?;
            let mut url = Vec::with_capacity(wide.len() / 2);
            for unit in wide.chunks_exact(2) {
                if unit[0] != 0 || unit[1] > 0x7f {
                    return Err(CRYPT_E_INVALID_IA5_STRING);
                }
                url.push(unit[1]);
            }
            tlv(0x80, [Encoded::bytes(url)])
        }
        MONIKER => {
            let class = Encoded::bytes(link.field::<16>(8)?.to_vec());
            tlv(0xa1, [tlv(4, [class])?, tlv(4, [link.blob(24)?])?])
        }
        FILE => {
            let file = Encoded::bytes(link.pointer(8)?.string::<2>()?);
            tlv(0xa2, [tlv(0x80, [file])?])
        }
        _ => Err(E_INVALIDARG as u32),
    }
}

unsafe fn optional_link(tag: u8, link: Guest) -> Result<Encoded> {
    if link.0.is_null() {
        Ok(Encoded::default())
    } else {
        tlv(tag, [encode_link(link)?])
    }
}

unsafe fn optional_text(tag: u8, text: Guest) -> Result<Encoded> {
    if text.0.is_null() {
        Ok(Encoded::default())
    } else {
        let bmp = tlv(0x80, [Encoded::bytes(text.string::<2>()?)])?;
        tlv(tag, [bmp])
    }
}

// Wine registers but stubs this provider. Use the WinTrust.h SPC_IMAGE
// layout and the published context tags (Signify v0.9.2, signify/asn1/spc.py,
// SpcImage and SpcSpAgencyInformation). [2] replaces the image SEQUENCE
// tag. The image link is explicit and the four octet strings are implicit.
// All image formats are opaque, as with the moniker's serialized payload.
unsafe fn agency_image(image: Guest) -> Result<Encoded> {
    if image.0.is_null() {
        return Ok(Encoded::default());
    }
    let mut fields = optional_link(0xa0, image.pointer(0)?)?;
    for (field, tag) in IMAGE_BLOBS {
        let data = image.blob(field)?;
        if data.size != 0 || !image.pointer(field + 8)?.0.is_null() {
            fields.append(tlv(tag, [data])?)?;
        }
    }
    tlv(0xa2, [fields])
}

unsafe fn encode_flags(image: Guest) -> Result<Encoded> {
    let len = image.dword(0)?;
    if len == 0 {
        return Ok(Encoded::default());
    }
    let unused = image.dword(16)?;
    // Wine's CRYPT_AsnEncodeBits also accepts cUnusedBits >= 8.
    let bits = u64::from(len) * 8;
    let (len, unused) = if unused == 0 {
        (len, 0)
    } else if bits <= u64::from(unused) {
        (0, 0)
    } else {
        let n = ((bits - u64::from(unused)) / 8 + 1) as u32;
        (n, if unused < 8 { unused } else { unused / 8 })
    };
    if unused > 7 {
        return Err(CRYPT_E_ASN1_CORRUPT);
    }
    let data = if len == 0 {
        Encoded::default()
    } else {
        Encoded::blob(image.pointer(8)?, len, 0xff << unused)
    };
    tlv(3, [Encoded::bytes(vec![unused as u8]), data])
}

unsafe fn encode(codec: Codec, src: Guest) -> Result<Encoded> {
    if src.0.is_null() {
        return Err(ACCESS_VIOLATION);
    }
    match codec {
        Codec::Member | Codec::NameValue => {
            let name = tlv(0x1e, [Encoded::bytes(src.pointer(0)?.string::<2>()?)])?;
            let number = integer(src.dword(8)?)?;
            let value = if matches!(codec, Codec::NameValue) {
                tlv(4, [src.blob(16)?])?
            } else {
                Encoded::default()
            };
            tlv(0x30, [name, number, value])
        }
        Codec::Financial => {
            let flag = |v| Encoded::bytes(vec![1, 1, if v != 0 { 0xff } else { 0 }]);
            tlv(0x30, [flag(src.dword(0)?), flag(src.dword(4)?)])
        }
        Codec::MinimalCriteria => {
            // Wine register.c binds SPC_MINIMAL_CRITERIA_OBJID (1.3.6.1.4.1.311.2.1.26)
            // and SPC_MINIMAL_CRITERIA_STRUCT (2001) to this provider for a bare BOOLEAN.
            Ok(Encoded::bytes(vec![
                1,
                1,
                if src.dword(0)? != 0 { 0xff } else { 0 },
            ]))
        }
        Codec::Indirect => {
            // CRYPT_ATTRIBUTE_TYPE_VALUE and CRYPT_ALGORITHM_IDENTIFIER have
            // the same Win64 layout, but only a named algorithm defaults to NULL.
            let data = tlv(0x30, [src.pointer(0)?.oid()?, src.blob(8)?])?;
            let algorithm = src.pointer(24)?;
            let mut params = src.blob(32)?;
            if params.size == 0 && !algorithm.0.is_null() {
                params = Encoded::bytes(vec![5, 0]);
            }
            let alg_id = tlv(0x30, [algorithm.oid()?, params])?;
            let digest = tlv(0x30, [alg_id, tlv(4, [src.blob(48)?])?])?;
            tlv(0x30, [data, digest])
        }
        Codec::SigInfo => {
            // Wine register.c binds 2130 and 1.3.6.1.4.1.311.2.1.30 to this
            // provider but leaves it stubbed. The WinTrust.h GUID is inline.
            // Wire layout: https://signify.readthedocs.io/en/latest/authenticode_asn1.html#signify.asn1.spc.SpcSigInfo
            let version = integer(src.dword(0)?)?;
            let guid = tlv(4, [Encoded::bytes(src.field::<16>(4)?.to_vec())])?;
            let mut reserved = Encoded::default();
            for field in (20..40).step_by(4) {
                reserved.append(integer(src.dword(field)?)?)?;
            }
            tlv(0x30, [version, guid, reserved])
        }
        Codec::Statement => {
            // Wine registers this pair as CryptDll{En,De}codeObject but stubs it.
            // SPC_STATEMENT_TYPE holds a SEQUENCE OF KeyPurposeId. See the
            // 1.3.6.1.4.1.311.2.1.11 attribute in wintrust/tests/softpub.c.
            let count = src.dword(0)? as usize;
            if count > MAX_KEY_PURPOSES {
                return Err(CRYPT_E_ASN1_LARGE);
            }
            let mut purposes = Encoded::default();
            if count != 0 {
                let table = src.pointer(8)?;
                for i in 0..count {
                    let purpose = table.pointer(i * 8)?;
                    if purpose.0.is_null() {
                        return Err(ACCESS_VIOLATION);
                    }
                    purposes.append(purpose.oid()?)?;
                    if purposes.size as usize > crate::strings::DEFAULT_MAX_STR_LEN {
                        return Err(CRYPT_E_ASN1_LARGE);
                    }
                }
            }
            tlv(0x30, [purposes])
        }
        Codec::Link => encode_link(src),
        Codec::PeImage => tlv(
            0x30,
            [encode_flags(src)?, optional_link(0xa0, src.pointer(24)?)?],
        ),
        Codec::Agency => tlv(
            0x30,
            [
                optional_link(0xa0, src.pointer(0)?)?,
                optional_text(0xa1, src.pointer(8)?)?,
                agency_image(src.pointer(16)?)?,
                optional_link(0xa3, src.pointer(24)?)?,
            ],
        ),
        Codec::Opus => {
            let name = optional_text(0xa0, src.pointer(0)?)?;
            let more = optional_link(0xa1, src.pointer(8)?)?;
            let publisher = optional_link(0xa2, src.pointer(16)?)?;
            tlv(0x30, [name, more, publisher])
        }
    }
}

// Child readers are always confined to their parent's declared content.
pub(super) struct Fields<'a>(pub(super) &'a [u8]);

impl<'a> Fields<'a> {
    pub(super) fn take(&mut self) -> Result<DerElem<'a>> {
        let Some((item, rest)) = parse_der_elem(self.0) else {
            let Some(&length) = self.0.get(1) else {
                return Err(CRYPT_E_ASN1_CORRUPT);
            };
            return Err(match length {
                0x80 => CRYPT_E_ASN1_CORRUPT,
                0x85.. => CRYPT_E_ASN1_LARGE,
                0x81..=0x84 if self.0.len() < 2 + (length & 0x7f) as usize => CRYPT_E_ASN1_CORRUPT,
                _ => CRYPT_E_ASN1_EOD,
            });
        };
        self.0 = rest;
        Ok(item)
    }

    pub(super) fn tagged(&mut self, tag: u8) -> Result<&'a [u8]> {
        let item = self.take()?;
        if item.tag != tag {
            return Err(CRYPT_E_ASN1_BADTAG);
        }
        Ok(item.val)
    }

    pub(super) fn optional(&mut self, tag: u8) -> Result<Option<&'a [u8]>> {
        if self.0.first() == Some(&tag) {
            Ok(Some(self.tagged(tag)?))
        } else {
            Ok(None)
        }
    }

    pub(super) fn finish(self) -> Result<()> {
        if !self.0.is_empty() {
            return Err(CRYPT_E_ASN1_CORRUPT);
        }
        Ok(())
    }

    pub(super) fn integer(&mut self) -> Result<u32> {
        // CRYPT_AsnDecodeInt in Wine allows zero length and redundant
        // sign-extension octets when decoding CAT_* fields.
        Self::signed_value(self.tagged(2)?)
    }

    pub(super) fn der_integer(&mut self) -> Result<u32> {
        let bytes = self.tagged(2)?;
        if matches!(bytes, [] | [0, 0..=0x7f, ..] | [0xff, 0x80..=0xff, ..]) {
            return Err(CRYPT_E_ASN1_CORRUPT);
        }
        Self::signed_value(bytes)
    }

    fn signed_value(bytes: &[u8]) -> Result<u32> {
        if bytes.len() > 4 {
            return Err(CRYPT_E_ASN1_LARGE);
        }
        let sign = if bytes.first().is_some_and(|b| b & 0x80 != 0) {
            u32::MAX
        } else {
            0
        };
        Ok(bytes.iter().fold(sign, |v, &b| (v << 8) | b as u32))
    }

    fn boolean(&mut self) -> Result<u32> {
        let item = self.take()?;
        if item.tag != 1 {
            return Err(CRYPT_E_ASN1_BADTAG);
        }
        if item.raw.len() != 3 || item.val.len() != 1 {
            return Err(CRYPT_E_ASN1_CORRUPT);
        }
        Ok(u32::from(item.val[0] != 0))
    }
}

// Win64 decodes place a fixed header first, then each variable-length sequence
// member rounded up to DWORD_PTR alignment. Direct SPC_LINK omits final padding.
// Never store a pointer to this temporary buffer in the guest object.
#[derive(Default)]
struct Decoded {
    base: usize,
    capacity: usize,
    required: usize,
    bytes: Vec<u8>,
    // When staging input, translate aliased slices back to guest addresses.
    no_copy: Option<(usize, usize)>,
}

impl Decoded {
    fn grow(&mut self, count: usize) -> Result<usize> {
        let start = self.required;
        let end = start.checked_add(count).ok_or(CRYPT_E_ASN1_LARGE)?;
        if end > u32::MAX as usize {
            return Err(CRYPT_E_ASN1_LARGE);
        }
        // Continue validating and counting after exhausting the caller's
        // capacity without allocating, widening or copying any further data.
        self.required = end;
        if end <= self.capacity {
            self.bytes
                .try_reserve(count)
                .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
            self.bytes.resize(end, 0);
        }
        Ok(start)
    }

    fn align(&mut self) -> Result<()> {
        self.grow((8 - self.required % 8) % 8)?;
        Ok(())
    }

    fn put(&mut self, field: usize, value: &[u8]) {
        if self.required <= self.capacity {
            self.bytes[field..field + value.len()].copy_from_slice(value);
        }
    }

    fn dword(&mut self, field: usize, value: u32) {
        self.put(field, &value.to_le_bytes());
    }

    fn address(&mut self, field: usize, value: usize) {
        self.put(field, &value.to_le_bytes());
    }

    fn tail(&mut self, field: usize, count: usize) -> Result<Option<&mut [u8]>> {
        let start = self.grow(count)?;
        if self.required > self.capacity {
            return Ok(None);
        }
        let addr = self.base.checked_add(start).ok_or(ACCESS_VIOLATION)?;
        self.address(field, addr);
        Ok(Some(&mut self.bytes[start..]))
    }

    fn blob(&mut self, field: usize, bytes: &[u8], mask: u8) -> Result<()> {
        self.dword(field, bytes.len() as u32);
        if let Some((base, guest)) = self.no_copy {
            let offset = (bytes.as_ptr() as usize)
                .checked_sub(base)
                .ok_or(CRYPT_E_ASN1_CORRUPT)?;
            self.address(
                field + 8,
                guest.checked_add(offset).ok_or(ACCESS_VIOLATION)?,
            );
        } else {
            if let Some(data) = self.tail(field + 8, bytes.len())? {
                data.copy_from_slice(bytes);
                if let Some(last) = data.last_mut() {
                    *last &= mask;
                }
            }
            self.align()?;
        }
        Ok(())
    }

    fn wide(&mut self, field: usize, big_endian: &[u8]) -> Result<()> {
        if big_endian.len() % 2 != 0 {
            return Err(CRYPT_E_ASN1_CORRUPT);
        }
        if let Some(data) = self.tail(field, big_endian.len() + 2)? {
            for (src, dst) in big_endian.chunks_exact(2).zip(data.chunks_exact_mut(2)) {
                dst.copy_from_slice(&[src[1], src[0]]);
            }
        }
        Ok(())
    }

    fn ia5(&mut self, field: usize, bytes: &[u8]) -> Result<()> {
        if let Some(data) = self.tail(field, (bytes.len() + 1) * 2)? {
            for (&ch, dst) in bytes.iter().zip(data.chunks_exact_mut(2)) {
                dst[0] = ch;
            }
        }
        Ok(())
    }

    fn link(&mut self, at: usize, item: DerElem<'_>) -> Result<()> {
        let mut fields = Fields(item.val);
        match item.tag {
            0x80 => {
                self.dword(at, URL);
                self.ia5(at + 8, item.val)
            }
            0xa1 => {
                let class_id = fields.tagged(4)?;
                if class_id.len() != 16 {
                    return Err(CRYPT_E_BAD_ENCODE);
                }
                let serialized = fields.tagged(4)?;
                fields.finish()?;
                self.dword(at, MONIKER);
                self.put(at + 8, class_id);
                // The SPC_LINK provider always copies the moniker, even for NOCOPY.
                self.dword(at + 24, serialized.len() as u32);
                if let Some(data) = self.tail(at + 32, serialized.len())? {
                    data.copy_from_slice(serialized);
                }
                Ok(())
            }
            0xa2 => {
                self.dword(at, FILE);
                self.wide(at + 8, fields.tagged(0x80)?)?;
                fields.finish()
            }
            _ => Err(CRYPT_E_ASN1_BADTAG),
        }
    }

    fn optional_link(&mut self, field: usize, value: Option<&[u8]>) -> Result<()> {
        if let Some(bytes) = value {
            let mut nested = Fields(bytes);
            let start = self.required;
            self.tail(field, LINK_SIZE)?;
            self.link(start, nested.take()?)?;
            nested.finish()?;
            self.align()?;
        }
        Ok(())
    }

    fn agency_image(&mut self, value: &[u8]) -> Result<()> {
        let mut fields = Fields(value);
        let start = self.required;
        self.tail(16, IMAGE_SIZE)?;
        self.optional_link(start, fields.optional(0xa0)?)?;
        for (offset, tag) in IMAGE_BLOBS {
            if let Some(bytes) = fields.optional(tag)? {
                self.blob(start + offset, bytes, 0xff)?;
            }
        }
        fields.finish()
    }

    fn oid(&mut self, field: usize, oid: &[u8]) -> Result<()> {
        if oid.len() > crate::strings::DEFAULT_MAX_STR_LEN {
            return Err(CRYPT_E_ASN1_LARGE);
        }
        let name = if oid.is_empty() {
            String::new()
        } else {
            try_decode_oid_str(oid).ok_or(CRYPT_E_ASN1_CORRUPT)?
        };
        if let Some(data) = self.tail(field, name.len() + 1)? {
            data[..name.len()].copy_from_slice(name.as_bytes());
        }
        Ok(())
    }

    fn oid_and_value(&mut self, field: usize, sequence: &[u8]) -> Result<()> {
        let mut fields = Fields(sequence);
        self.oid(field, fields.tagged(6)?)?;
        self.align()?;
        if !fields.0.is_empty() {
            self.blob(field + 8, fields.take()?.raw, 0xff)?;
        }
        fields.finish()
    }

    fn indirect<'a>(&mut self, fields: &mut Fields<'a>) -> Result<&'a [u8]> {
        self.oid_and_value(0, fields.tagged(0x30)?)?;
        let mut digest = Fields(fields.tagged(0x30)?);
        self.oid_and_value(24, digest.tagged(0x30)?)?;
        let bytes = digest.tagged(4)?;
        self.blob(48, bytes, 0xff)?;
        digest.finish()?;
        Ok(bytes)
    }

    fn sequence(&mut self, codec: Codec, value: &[u8]) -> Result<()> {
        let mut fields = Fields(value);
        match codec {
            Codec::Member | Codec::NameValue => {
                self.wide(0, fields.tagged(0x1e)?)?;
                self.align()?;
                self.dword(8, fields.integer()?);
                if matches!(codec, Codec::NameValue) {
                    self.blob(16, fields.tagged(4)?, 0xff)?;
                }
            }
            Codec::Financial => {
                self.dword(0, fields.boolean()?);
                self.dword(4, fields.boolean()?);
            }
            Codec::Indirect => {
                self.indirect(&mut fields)?;
            }
            Codec::PeImage => {
                if let Some(content) = fields.optional(3)? {
                    let (&unused, bits) = content.split_first().ok_or(CRYPT_E_ASN1_CORRUPT)?;
                    if unused > 7 || (bits.is_empty() && unused != 0) {
                        return Err(CRYPT_E_ASN1_CORRUPT);
                    }
                    self.dword(16, unused as u32);
                    self.blob(0, bits, 0xff << unused)?;
                }
                self.optional_link(24, fields.optional(0xa0)?)?;
            }
            Codec::Agency => {
                self.optional_link(0, fields.optional(0xa0)?)?;
                if let Some(text) = fields.optional(0xa1)? {
                    let mut child = Fields(text);
                    let string = child.take()?;
                    match string.tag {
                        0x80 => self.wide(8, string.val)?,
                        0x81 if string.val.is_ascii() => self.ia5(8, string.val)?,
                        0x81 => return Err(CRYPT_E_ASN1_CORRUPT),
                        _ => return Err(CRYPT_E_ASN1_BADTAG),
                    }
                    child.finish()?;
                    self.align()?;
                }
                if let Some(image) = fields.optional(0xa2)? {
                    self.agency_image(image)?;
                }
                self.optional_link(24, fields.optional(0xa3)?)?;
            }
            Codec::Opus => {
                if let Some(name) = fields.optional(0xa0)? {
                    let mut child = Fields(name);
                    self.wide(0, child.tagged(0x80)?)?;
                    child.finish()?;
                    self.align()?;
                }
                self.optional_link(8, fields.optional(0xa1)?)?;
                self.optional_link(16, fields.optional(0xa2)?)?;
            }
            Codec::SigInfo => {
                self.dword(0, fields.der_integer()?);
                let guid = fields.tagged(4)?;
                if guid.len() != 16 {
                    return Err(CRYPT_E_BAD_ENCODE);
                }
                self.put(4, guid);
                for field in (20..40).step_by(4) {
                    self.dword(field, fields.der_integer()?);
                }
            }
            Codec::Statement => {
                if value.len() > crate::strings::DEFAULT_MAX_STR_LEN {
                    return Err(CRYPT_E_ASN1_LARGE);
                }
                let mut purposes = Vec::new();
                while !fields.0.is_empty() {
                    if purposes.len() == MAX_KEY_PURPOSES {
                        return Err(CRYPT_E_ASN1_LARGE);
                    }
                    let oid = fields.tagged(6)?;
                    if oid.is_empty() {
                        return Err(CRYPT_E_ASN1_CORRUPT);
                    }
                    purposes.push(oid);
                }
                self.dword(0, purposes.len() as u32);
                // The pointer table precedes the packed, NUL-terminated strings.
                self.tail(8, purposes.len() * 8)?;
                for (i, oid) in purposes.into_iter().enumerate() {
                    self.oid(16 + 8 * i, oid)?;
                }
            }
            Codec::Link | Codec::MinimalCriteria => return Err(CRYPT_E_ASN1_BADTAG),
        }
        fields.finish()
    }
}

// Catalog enumeration owns each SIP_INDIRECT_DATA for the life of its handle.
// This has the same layout as SPC_INDIRECT_DATA_CONTENT. Size it first, then
// reserve its entire backing store so internal pointers never need rebasing.
pub(super) fn catalog_indirect(value: &[u8]) -> Result<(Vec<u8>, &[u8])> {
    let mut fields = Fields(value);
    let mut probe = Decoded::default();
    probe.grow(64)?;
    let digest = probe.indirect(&mut fields)?;
    fields.finish()?;
    let mut owned = Decoded {
        capacity: probe.required,
        ..Default::default()
    };
    owned
        .bytes
        .try_reserve_exact(owned.capacity)
        .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
    owned.base = owned.bytes.as_mut_ptr() as usize;
    owned.grow(64)?;
    owned.indirect(&mut Fields(value))?;
    Ok((owned.bytes, digest))
}

pub(crate) unsafe fn guest_wide_string(p: *const u16) -> Result<String> {
    let bytes = Guest(p.cast()).string::<2>()?;
    let units = bytes
        .chunks_exact(2)
        .map(|p| u16::from_be_bytes([p[0], p[1]]));
    char::decode_utf16(units)
        .collect::<std::result::Result<_, _>>()
        .map_err(|_| err::ERROR_INVALID_PARAMETER)
}

unsafe fn decode(
    codec: Codec,
    src: *const u8,
    count: u32,
    flags: u32,
    output: Output,
) -> Result<()> {
    let count = count as usize;
    if src.is_null() || !guest_io_accessible(src as usize, count, false) {
        return Err(ACCESS_VIOLATION);
    }
    let mut staged = Vec::new();
    let input = if crate::kernel32::memory::needs_io_read_staging(src as usize, count) {
        staged
            .try_reserve_exact(count)
            .map_err(|_| err::ERROR_NOT_ENOUGH_MEMORY)?;
        staged.resize(count, 0);
        read_guest_io_bytes(src, &mut staged).map_err(|_| ACCESS_VIOLATION)?;
        staged.as_slice()
    } else {
        std::slice::from_raw_parts(src, count)
    };
    let header_size = match codec {
        Codec::Member | Codec::Statement => 16,
        Codec::NameValue => 32,
        Codec::Financial => 8,
        Codec::MinimalCriteria => 4,
        Codec::Indirect => 64,
        Codec::Link => LINK_SIZE,
        Codec::PeImage | Codec::Agency => 32,
        Codec::SigInfo => 40,
        Codec::Opus => 24,
    };
    let mut decoded = Decoded {
        base: output.dst as usize,
        capacity: output.capacity,
        no_copy: (flags & CRYPT_DECODE_NOCOPY_FLAG != 0)
            .then_some((input.as_ptr() as usize, src as usize)),
        ..Default::default()
    };
    decoded.grow(header_size)?;
    let mut root = Fields(input);
    if matches!(codec, Codec::Link) {
        decoded.link(0, root.take()?)?;
    } else if matches!(codec, Codec::MinimalCriteria) {
        decoded.dword(0, root.boolean()?);
        root.finish()?;
    } else {
        if input.first().is_some_and(|&tag| tag != 0x30) {
            return Err(CRYPT_E_ASN1_BADTAG);
        }
        decoded.sequence(codec, root.tagged(0x30)?)?;
    }
    if output.ready(decoded.required as u32)? {
        write_guest_io_bytes(output.dst, &decoded.bytes).map_err(|_| ACCESS_VIOLATION)?;
    }
    Ok(())
}

unsafe fn invoke(
    dst: *mut u8,
    size: *mut u32,
    operation: impl FnOnce(Output) -> Result<()>,
) -> i32 {
    match Output::new(dst, size).and_then(operation) {
        Ok(()) => 1,
        Err(code) => {
            if code == CRYPT_E_INVALID_IA5_STRING {
                // WinTrust returns zero, not the invalid-character offset.
                let _ = write(size.cast(), &[0; 4]);
            }
            crate::teb::set_last_error(code);
            0
        }
    }
}

// The encoding and type were consumed by the OID dispatcher. In particular,
// struct_type can be a MAKEINTRESOURCE value rather than a string pointer.
macro_rules! codec {
    ($kind:ident, $encoder:ident, $decoder:ident) => {
        pub unsafe extern "win64" fn $encoder(
            _encoding: u32,
            _struct_type: *const u8,
            info: *const c_void,
            encoded: *mut u8,
            size: *mut u32,
        ) -> i32 {
            invoke(encoded, size, |output| {
                encode(Codec::$kind, Guest(info.cast()))?.finish(output)
            })
        }

        pub unsafe extern "win64" fn $decoder(
            _encoding: u32,
            _struct_type: *const u8,
            encoded: *const u8,
            count: u32,
            flags: u32,
            info: *mut c_void,
            size: *mut u32,
        ) -> i32 {
            invoke(info.cast(), size, |output| {
                decode(Codec::$kind, encoded, count, flags, output)
            })
        }
    };
}

codec!(
    Member,
    WVTAsn1CatMemberInfoEncode,
    WVTAsn1CatMemberInfoDecode
);
codec!(
    NameValue,
    WVTAsn1CatNameValueEncode,
    WVTAsn1CatNameValueDecode
);
codec!(
    Financial,
    WVTAsn1SpcFinancialCriteriaInfoEncode,
    WVTAsn1SpcFinancialCriteriaInfoDecode
);
codec!(
    MinimalCriteria,
    WVTAsn1SpcMinimalCriteriaInfoEncode,
    WVTAsn1SpcMinimalCriteriaInfoDecode
);
codec!(
    Indirect,
    WVTAsn1SpcIndirectDataContentEncode,
    WVTAsn1SpcIndirectDataContentDecode
);
codec!(Link, WVTAsn1SpcLinkEncode, WVTAsn1SpcLinkDecode);
codec!(
    PeImage,
    WVTAsn1SpcPeImageDataEncode,
    WVTAsn1SpcPeImageDataDecode
);
codec!(SigInfo, WVTAsn1SpcSigInfoEncode, WVTAsn1SpcSigInfoDecode);
codec!(
    Agency,
    WVTAsn1SpcSpAgencyInfoEncode,
    WVTAsn1SpcSpAgencyInfoDecode
);
codec!(Opus, WVTAsn1SpcSpOpusInfoEncode, WVTAsn1SpcSpOpusInfoDecode);
codec!(
    Statement,
    WVTAsn1SpcStatementTypeEncode,
    WVTAsn1SpcStatementTypeDecode
);

#[cfg(test)]
mod tests;
