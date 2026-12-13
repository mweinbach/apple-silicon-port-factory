//! Unkeyed PKCS#7 Data and DigestedData only. The digest comparison
//! detects data changes and makes no statement about an identity.
//!
//! Adapted from Wine 12.0-rc2 dlls/crypt32/{msg,message}.c, tests/{msg,message}.c,
//! and include/wincrypt.h. Copyright 2007-2008 Juan Lang.
//! SPDX-License-Identifier: LGPL-2.1-or-later

use super::super::{crypt_error, guest_readable, guest_writable, oid, store};
use super::{
    ber_item_children, digest_from_oid, encode_der_tlv, extract_octet_string, parse_ber_item,
    parse_der_u32_val, wintrust, DerItem, Digest, Message, CMSG_BARE_CONTENT_PARAM,
    CMSG_CONTENT_PARAM, CMSG_DATA, CMSG_DETACHED_FLAG, CMSG_INNER_CONTENT_TYPE_PARAM,
    CMSG_TYPE_PARAM, CMSG_VERSION_PARAM, MESSAGES, OID_DATA, PKCS_7_ASN_ENCODING,
};
use crate::types::*;
use std::ffi::c_void;
use std::ptr::{addr_of, null_mut};

const CMSG_HASHED: u32 = 5;
const HASH_ALGORITHM: u32 = 20;
const HASH_DATA: u32 = 21;
const COMPUTED_HASH: u32 = 22;
const VERIFY_HASH: u32 = 5;
const BARE: u32 = 1;
const MSG_ERROR: u32 = 0x8009_1001;
const UNKNOWN_ALGO: u32 = 0x8009_1002;
const INVALID_MSG_TYPE: u32 = 0x8009_1004;
const HASH_VALUE: u32 = 0x8009_1007;
const CONTROL_TYPE: u32 = 0x8009_100c;
const END_OF_DATA: u32 = 0x8009_3102;
const CORRUPT: u32 = 0x8009_3103;
const LARGE: u32 = 0x8009_3104;
const BAD_TAG: u32 = 0x8009_310b;
const INVALID_ARG: u32 = E_INVALIDARG as u32;
const OID_DIGESTED: &[u8] = &[0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 1, 7, 5];

// Both Win64 structures have the same provider and algorithm offsets.
// In CMSG_HASHED_ENCODE_INFO the second DWORD is padding. Never read
// that DWORD except for the CRYPT_HASH_MESSAGE_PARA entry points.
#[repr(C)]
struct HashParams {
    size: u32,
    encoding: u32,
    provider: usize,
    algorithm: wintrust::CryptAlgId,
    auxiliary: *mut c_void,
}

#[repr(C)]
#[derive(Clone, Copy)]
struct Stream {
    length: u32,
    callback: usize,
    arg: usize,
}

const _: () = {
    assert!(size_of::<HashParams>() == 48);
    assert!(std::mem::offset_of!(HashParams, algorithm) == 16);
    assert!(size_of::<Stream>() == 24);
    assert!(size_of::<wintrust::CryptAlgId>() == 24);
};

unsafe fn params(info: *const c_void) -> Result<*const HashParams, u32> {
    let p = info.cast::<HashParams>();
    if !guest_readable(p, 1)
        || addr_of!((*p).size).read_unaligned() as usize != size_of::<HashParams>()
    {
        return Err(INVALID_ARG);
    }
    Ok(p)
}

unsafe fn default_provider(info: *const HashParams) -> Result<(), u32> {
    if addr_of!((*info).provider).read_unaligned() != 0 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    Ok(())
}

struct Algorithm {
    digest: Digest,
    oid: Vec<u8>,
}

impl Algorithm {
    unsafe fn from_params(info: *const HashParams) -> Result<Self, u32> {
        default_provider(info)?;
        let name = addr_of!((*info).algorithm.psz_obj_id).read_unaligned();
        if name.is_null() {
            return Err(UNKNOWN_ALGO);
        }
        let text = oid::text(name)?;
        let oid = wintrust::encode_oid_str(std::str::from_utf8(&text).map_err(|_| UNKNOWN_ALGO)?)
            .ok_or(UNKNOWN_ALGO)?;
        let digest = digest_from_oid(&oid).ok_or(UNKNOWN_ALGO)?;
        Ok(Self { digest, oid })
    }
}

// A DER object has a small prefix and an optional trailing digest. Keep
// the payload separate so a size query never allocates cbData bytes.
struct Envelope {
    prefix: Vec<u8>,
    payload: usize,
    suffix: Vec<u8>,
}

pub(in crate::misc::crypt32) fn header(tag: u8, length: usize) -> Result<Vec<u8>, u32> {
    let n = u32::try_from(length).map_err(|_| LARGE)?;
    if n < 128 {
        return Ok(vec![tag, n as u8]);
    }
    let bytes = n.to_be_bytes();
    let start = (n.leading_zeros() / 8) as usize;
    let mut out = vec![tag, 0x80 | (4 - start) as u8];
    out.extend_from_slice(&bytes[start..]);
    Ok(out)
}

impl Envelope {
    fn len(&self) -> usize {
        self.prefix.len() + self.payload + self.suffix.len()
    }

    fn wrap(&mut self, tag: u8, fields: &[u8]) -> Result<(), u32> {
        let mut prefix = header(tag, fields.len() + self.len())?;
        prefix.extend_from_slice(fields);
        prefix.extend_from_slice(&self.prefix);
        self.prefix = prefix;
        Ok(())
    }

    fn content(&mut self, oid: &[u8]) -> Result<(), u32> {
        self.wrap(0xa0, &[])?;
        self.wrap(0x30, &encode_der_tlv(6, oid))
    }

    fn data(n: usize, bare: bool) -> Result<Self, u32> {
        let mut frame = Self {
            prefix: header(4, n)?,
            payload: n,
            suffix: vec![],
        };
        if !bare {
            frame.content(OID_DATA)?;
        }
        Ok(frame)
    }

    fn hashed(
        alg: &Algorithm,
        embedded: usize,
        updated: bool,
        digest: &[u8],
        bare: bool,
    ) -> Result<Self, u32> {
        let mut encoded_alg = encode_der_tlv(6, &alg.oid);
        encoded_alg.extend_from_slice(&[5, 0]);
        let mut fields = vec![2, 1, 0]; // CMSG_HASHED_DATA_PKCS_1_5_VERSION
        fields.extend(encode_der_tlv(0x30, &encoded_alg));
        let mut frame = if embedded != 0 {
            Self::data(embedded, false)?
        } else {
            // Before the first update Wine encodes an empty inner OID.
            let inner = encode_der_tlv(6, if updated { OID_DATA } else { &[] });
            Self {
                prefix: encode_der_tlv(0x30, &inner),
                payload: 0,
                suffix: vec![],
            }
        };
        frame.suffix = encode_der_tlv(4, digest);
        frame.wrap(0x30, &fields)?;
        if !bare {
            frame.content(OID_DIGESTED)?;
        }
        Ok(frame)
    }

    unsafe fn write(self, payload: &[u8], dest: *mut u8, size: *mut u32) -> BOOL {
        if !guest_writable(size, 1) {
            return crypt_error(err::ERROR_INVALID_PARAMETER);
        }
        let Ok(needed) = u32::try_from(self.len()) else {
            return crypt_error(LARGE);
        };
        if !dest.is_null() {
            if size.read_unaligned() < needed {
                size.write_unaligned(needed);
                return crypt_error(err::ERROR_MORE_DATA);
            }
            if !guest_writable(dest, self.len()) || self.payload > payload.len() {
                return crypt_error(err::ERROR_INVALID_PARAMETER);
            }
            std::ptr::copy_nonoverlapping(self.prefix.as_ptr(), dest, self.prefix.len());
            let cursor = dest.add(self.prefix.len());
            std::ptr::copy_nonoverlapping(payload.as_ptr(), cursor, self.payload);
            std::ptr::copy_nonoverlapping(
                self.suffix.as_ptr(),
                cursor.add(self.payload),
                self.suffix.len(),
            );
        }
        size.write_unaligned(needed);
        TRUE
    }
}

pub(super) struct Delivery {
    callback: usize,
    arg: usize,
    chunks: Vec<(Vec<u8>, bool)>,
}

impl Delivery {
    pub(super) fn single((callback, arg): (usize, usize), data: Vec<u8>) -> Self {
        Self {
            callback,
            arg,
            chunks: vec![(data, true)],
        }
    }

    // Always called after releasing the message table lock. A callback
    // can query, duplicate or close its own message.
    pub(super) unsafe fn emit(self) -> BOOL {
        for (bytes, final_chunk) in self.chunks {
            if !super::super::headers::valid_callback(self.callback) {
                return crypt_error(err::ERROR_INVALID_PARAMETER);
            }
            if crate::call_guest8(
                self.callback,
                self.arg as u64,
                bytes.as_ptr() as u64,
                bytes.len() as u64,
                final_chunk as u64,
                0,
                0,
                0,
                0,
            ) as i32
                == FALSE
            {
                return FALSE;
            }
        }
        TRUE
    }
}

impl Stream {
    fn chunks(self, bare: bool, first: bool, bytes: &[u8], last: bool) -> Result<Delivery, u32> {
        if self.callback == 0 {
            return Err(0xc000_0005);
        } // STATUS_ACCESS_VIOLATION
        let indefinite = self.length == u32::MAX;
        let mut chunks = Vec::new();
        if first {
            let prefix = if bare && indefinite {
                vec![0x24, 0x80]
            } else if indefinite {
                let mut header = vec![0x30, 0x80];
                header.extend(encode_der_tlv(6, OID_DATA));
                header.extend_from_slice(&[0xa0, 0x80, 0x24, 0x80]);
                header
            } else {
                Envelope::data(self.length as usize, bare)?.prefix
            };
            chunks.push((prefix, false));
        }
        if indefinite {
            chunks.push((header(4, bytes.len())?, false));
        }
        chunks.push((bytes.to_vec(), last && !indefinite));
        if last && indefinite {
            chunks.push((vec![0; if bare { 2 } else { 6 }], true));
        }
        Ok(Delivery {
            callback: self.callback,
            arg: self.arg,
            chunks,
        })
    }
}

pub(super) struct Encoder {
    algorithm: Option<Algorithm>,
    stream: Option<Stream>,
    bare_stream: bool,
    detached: bool,
    data: Vec<u8>,
    updated: bool,
    finalised: bool,
    computed: Option<Vec<u8>>,
}

impl Encoder {
    unsafe fn new(
        encoding: u32,
        flags: u32,
        kind: u32,
        info: *const c_void,
        stream: *const c_void,
    ) -> Result<Self, u32> {
        if encoding & 0xffff_0000 != PKCS_7_ASN_ENCODING {
            return Err(INVALID_ARG);
        }
        if flags & !(BARE | CMSG_DETACHED_FLAG | 0x8000) != 0 {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        let algorithm = match kind {
            CMSG_DATA if info.is_null() => None,
            CMSG_DATA => return Err(INVALID_ARG),
            CMSG_HASHED => Some(Algorithm::from_params(params(info)?)?),
            _ => return Err(INVALID_MSG_TYPE),
        };
        let stream = if stream.is_null() {
            None
        } else if guest_readable(stream.cast::<Stream>(), 1) {
            Some(stream.cast::<Stream>().read_unaligned())
        } else {
            return Err(INVALID_ARG);
        };
        Ok(Self {
            algorithm,
            stream,
            bare_stream: flags & BARE != 0,
            detached: flags & CMSG_DETACHED_FLAG != 0,
            data: vec![],
            updated: false,
            finalised: false,
            computed: None,
        })
    }

    fn encoded_len(&self, len: usize) -> Result<u32, u32> {
        let frame = if let Some(alg) = &self.algorithm {
            let embedded = if self.detached { 0 } else { len };
            Envelope::hashed(
                alg,
                embedded,
                true,
                &[0; 64][..alg.digest.len()],
                self.bare_stream,
            )?
        } else {
            Envelope::data(len, self.bare_stream)?
        };
        u32::try_from(frame.len()).map_err(|_| LARGE)
    }

    pub(super) fn update(&mut self, chunk: &[u8], last: bool) -> Result<Option<Delivery>, u32> {
        if self.finalised {
            return Err(MSG_ERROR);
        }
        if let (None, Some(stream)) = (&self.algorithm, self.stream) {
            let chunks = stream.chunks(self.bare_stream, !self.updated, chunk, last)?;
            self.updated = true;
            self.finalised = last;
            return Ok(Some(chunks));
        }
        if !last && self.stream.is_none() {
            if self.algorithm.is_none() && self.detached {
                return Err(INVALID_ARG);
            }
            if self.algorithm.is_none() || !self.detached {
                return Err(MSG_ERROR);
            }
        }
        append(&mut self.data, chunk)?;
        self.updated = true;
        self.finalised = last;
        if last {
            if let Some(alg) = &self.algorithm {
                self.computed = Some(alg.digest.hash(&self.data));
                if self.detached || self.stream.is_some() {
                    self.data = Vec::new();
                }
            }
        }
        // CMSG_HASHED streams accept chunks for the computed hash.
        // Like CHashEncodeMsg_Update, they have no encoded stream callback.
        Ok(None)
    }

    pub(super) unsafe fn get(&mut self, param: u32, output: *mut u8, size: *mut u32) -> BOOL {
        match param {
            CMSG_CONTENT_PARAM | CMSG_BARE_CONTENT_PARAM => {
                if self.stream.is_some() {
                    return crypt_error(INVALID_ARG);
                }
                let bare = param == CMSG_BARE_CONTENT_PARAM;
                let result = if let Some(alg) = &self.algorithm {
                    let embedded = if self.detached { 0 } else { self.data.len() };
                    Envelope::hashed(
                        alg,
                        embedded,
                        self.updated,
                        self.computed.as_deref().unwrap_or_default(),
                        bare,
                    )
                } else {
                    Envelope::data(self.data.len(), bare)
                };
                match result {
                    Ok(frame) => frame.write(&self.data, output, size),
                    Err(error) => crypt_error(error),
                }
            }
            COMPUTED_HASH if self.algorithm.is_some() => {
                let alg = self.algorithm.as_ref().unwrap();
                if output.is_null() {
                    return store::write_bytes(&[0; 64][..alg.digest.len()], output, size);
                }
                let digest = self
                    .computed
                    .get_or_insert_with(|| alg.digest.hash(&self.data));
                let success = store::write_bytes(digest, output, size);
                if success == TRUE {
                    self.finalised = true;
                } else if !self.finalised {
                    self.computed = None;
                }
                success
            }
            CMSG_VERSION_PARAM if self.algorithm.is_some() => {
                if !self.finalised {
                    return crypt_error(MSG_ERROR);
                }
                store::write_bytes(&0u32.to_le_bytes(), output, size)
            }
            _ => crypt_error(INVALID_MSG_TYPE),
        }
    }
}

fn append(dest: &mut Vec<u8>, bytes: &[u8]) -> Result<(), u32> {
    if dest.len().saturating_add(bytes.len()) > u32::MAX as usize {
        return Err(LARGE);
    }
    dest.try_reserve(bytes.len())
        .map_err(|_| err::ERROR_OUTOFMEMORY)?;
    dest.extend_from_slice(bytes);
    Ok(())
}

pub(crate) unsafe fn open(
    encoding: u32,
    flags: u32,
    kind: u32,
    info: *const c_void,
    stream: *const c_void,
) -> *mut c_void {
    match Encoder::new(encoding, flags, kind, info, stream) {
        Ok(encoder) => MESSAGES.insert(Message::Encode(encoder)) as *mut c_void,
        Err(error) => {
            crate::teb::set_last_error(error);
            null_mut()
        }
    }
}

pub(crate) unsafe fn length(
    encoding: u32,
    flags: u32,
    kind: u32,
    info: *const c_void,
    inner_oid: LPCSTR,
    len: u32,
) -> u32 {
    // The Wine spec lists a stub. The Win32 CryptMsgCalculateEncodedLength
    // contract requires an upper bound. Only the standard Data inner OID is
    // supported here, so never estimate the size of pre-encoded outer data.
    if !inner_oid.is_null() {
        match oid::text(inner_oid) {
            Ok(oid) if oid == b"1.2.840.113549.1.7.1" => {}
            Ok(_) => {
                crate::teb::set_last_error(err::ERROR_NOT_SUPPORTED);
                return 0;
            }
            Err(e) => {
                crate::teb::set_last_error(e);
                return 0;
            }
        }
    }
    // The same envelope builder is used by CMSG_CONTENT_PARAM, including
    // nested long-form lengths. The digest size is fixed by its OID.
    let result = Encoder::new(encoding, flags, kind, info, std::ptr::null())
        .and_then(|encoder| encoder.encoded_len(len as usize));
    match result {
        Ok(len) => len,
        Err(error) => {
            crate::teb::set_last_error(error);
            0
        }
    }
}

pub(super) struct Decoded {
    version: u32,
    algorithm: Algorithm,
    stored: Vec<u8>,
    data: Vec<u8>,
    detached: bool,
    computed: Option<Vec<u8>>,
}

fn sequence(item: DerItem<'_>) -> Result<Vec<DerItem<'_>>, u32> {
    if item.tag != 0x30 {
        return Err(BAD_TAG);
    }
    ber_item_children(item.val).ok_or(CORRUPT)
}

fn explicit(item: DerItem<'_>) -> Result<DerItem<'_>, u32> {
    if item.tag != 0xa0 {
        return Err(BAD_TAG);
    }
    let (inner, trailing) = parse_ber_item(item.val).ok_or(END_OF_DATA)?;
    if !trailing.is_empty() {
        return Err(CORRUPT);
    }
    Ok(inner)
}

impl Decoded {
    // A zero message type requests ContentInfo discovery. Other message
    // families continue to the existing PKCS#7 decoder untouched.
    pub(super) fn parse(input: &[u8], expected: u32, detached: bool) -> Result<Option<Self>, u32> {
        if !matches!(expected, 0 | CMSG_HASHED) {
            return Ok(None);
        }
        let Some((outer, trailing)) = parse_ber_item(input) else {
            return if expected == CMSG_HASHED {
                Err(END_OF_DATA)
            } else {
                Ok(None)
            };
        };
        let body = if expected == CMSG_HASHED {
            outer
        } else {
            if outer.tag != 0x30 {
                return Ok(None);
            }
            let Some((oid, rest)) = parse_ber_item(outer.val) else {
                return Ok(None);
            };
            if oid.tag != 6 || oid.val != OID_DIGESTED {
                return Ok(None);
            }
            let (field, extra) = parse_ber_item(rest).ok_or(END_OF_DATA)?;
            if !extra.is_empty() {
                return Err(CORRUPT);
            }
            explicit(field)?
        };
        if !trailing.is_empty() {
            return Err(CORRUPT);
        }
        let fields = sequence(body)?;
        let [version, identifier, content, hash] = fields.as_slice() else {
            return Err(BAD_TAG);
        };
        if version.tag != 2 || hash.tag != 4 {
            return Err(BAD_TAG);
        }
        let version = parse_der_u32_val(version.val).ok_or(CORRUPT)?;
        let algo = sequence(*identifier)?;
        let oid = match algo.as_slice() {
            [oid] => oid,
            [oid, param] if param.tag == 5 && param.val.is_empty() => oid,
            _ => return Err(UNKNOWN_ALGO),
        };
        if oid.tag != 6 {
            return Err(BAD_TAG);
        }
        let digest = digest_from_oid(oid.val).ok_or(UNKNOWN_ALGO)?;
        let algorithm = Algorithm {
            digest,
            oid: oid.val.to_vec(),
        };
        let inner = sequence(*content)?;
        let [kind, tail @ ..] = inner.as_slice() else {
            return Err(BAD_TAG);
        };
        if kind.tag != 6 {
            return Err(BAD_TAG);
        }
        if kind.val != OID_DATA {
            return Err(INVALID_MSG_TYPE);
        }
        let data = match tail {
            [] => vec![],
            [field] => {
                let item = explicit(*field)?;
                if detached {
                    if !matches!(item.tag, 4 | 0x24) {
                        return Err(BAD_TAG);
                    }
                    vec![]
                } else {
                    extract_octet_string(item).ok_or(CORRUPT)?
                }
            }
            _ => return Err(BAD_TAG),
        };
        let computed = (!detached).then(|| digest.hash(&data));
        Ok(Some(Self {
            version,
            algorithm,
            stored: hash.val.to_vec(),
            data,
            detached,
            computed,
        }))
    }

    pub(super) fn update(&mut self, chunk: &[u8], last: bool) -> Result<(), u32> {
        if self.computed.is_some() {
            return Err(MSG_ERROR);
        }
        append(&mut self.data, chunk)?;
        if last {
            self.computed = Some(self.algorithm.digest.hash(&self.data));
        }
        Ok(())
    }

    pub(super) fn content(&self) -> Vec<u8> {
        self.data.clone()
    }

    fn verify(&self) -> Result<(), u32> {
        let computed = self.computed.as_ref().ok_or(MSG_ERROR)?;
        if *computed == self.stored {
            Ok(())
        } else {
            Err(HASH_VALUE)
        }
    }

    unsafe fn algorithm(&self, output: *mut u8, size: *mut u32) -> BOOL {
        // CDecodeMsg_SaveAlgorithmID elides an ASN.1 NULL parameter.
        // Both pointers are relative to the final caller-owned buffer.
        let offset = size_of::<wintrust::CryptAlgId>();
        let Some(oid) = wintrust::try_decode_oid_str(&self.algorithm.oid) else {
            return crypt_error(CORRUPT);
        };
        let mut bytes = vec![0; offset];
        bytes.extend_from_slice(oid.as_bytes());
        bytes.push(0);
        let name = output.wrapping_add(offset) as usize;
        let params = output.wrapping_add(bytes.len()) as usize;
        bytes[..8].copy_from_slice(&name.to_le_bytes());
        bytes[16..24].copy_from_slice(&params.to_le_bytes());
        store::write_bytes(&bytes, output, size)
    }

    pub(super) unsafe fn get(&self, param: u32, output: *mut u8, size: *mut u32) -> BOOL {
        let write = |bytes: &[u8]| store::write_bytes(bytes, output, size);
        match param {
            CMSG_TYPE_PARAM => write(&CMSG_HASHED.to_le_bytes()),
            CMSG_VERSION_PARAM => write(&self.version.to_le_bytes()),
            CMSG_CONTENT_PARAM if !self.detached => write(&self.data),
            CMSG_INNER_CONTENT_TYPE_PARAM => write(b"1.2.840.113549.1.7.1\0"),
            HASH_ALGORITHM => self.algorithm(output, size),
            HASH_DATA => write(&self.stored),
            COMPUTED_HASH => match &self.computed {
                Some(hash) => write(hash),
                None => crypt_error(MSG_ERROR),
            },
            _ => crypt_error(INVALID_MSG_TYPE),
        }
    }
}

pub(crate) fn control(handle: *mut c_void, control: u32) -> BOOL {
    let result = MESSAGES.with(handle as usize, |m| match m {
        Message::Encode(_) => Err(INVALID_ARG),
        _ if control != VERIFY_HASH => Err(CONTROL_TYPE),
        Message::Decode(msg) => msg.hashed.as_ref().ok_or(INVALID_MSG_TYPE)?.verify(),
    });
    match result {
        Some(Ok(())) => TRUE,
        Some(Err(error)) => crypt_error(error),
        None => crypt_error(err::ERROR_INVALID_HANDLE),
    }
}

unsafe fn bytes<'a>(ptr: *const u8, len: u32) -> Result<&'a [u8], u32> {
    if len == 0 {
        return Ok(&[]);
    }
    if !guest_readable(ptr, len as usize) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    Ok(std::slice::from_raw_parts(ptr, len as usize))
}

unsafe fn chunks(
    count: u32,
    buffers: *const *const u8,
    lengths: *const u32,
    mut apply: impl FnMut(&[u8], bool) -> Result<(), u32>,
) -> Result<(), u32> {
    if !guest_readable(buffers, count as usize) || !guest_readable(lengths, count as usize) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    for i in 0..count as usize {
        let data = bytes(
            buffers.add(i).read_unaligned(),
            lengths.add(i).read_unaligned(),
        )?;
        apply(data, i + 1 == count as usize)?;
    }
    Ok(())
}

// CryptDecodeMessage supports one envelope per call. Follow the public
// Win32 wincrypt.h contract for Data and DigestedData only. The Wine
// 12.0-rc2 spec lists the function as a stub, with the ABI in wincrypt.h.
// A previous type selects a bare inner message. Always check the complete
// digest before copying any bytes, including for a size query.
pub(in crate::misc::crypt32) fn decode_content(
    input: &[u8],
    allowed: u32,
    previous: u32,
) -> Result<(u32, Vec<u8>), u32> {
    let (outer, trailing) = parse_ber_item(input).ok_or(END_OF_DATA)?;
    if !trailing.is_empty() {
        return Err(CORRUPT);
    }
    let (kind, body) = if previous == 0 {
        let fields = sequence(outer)?;
        let [oid, rest @ ..] = fields.as_slice() else {
            return Err(BAD_TAG);
        };
        if oid.tag != 6 {
            return Err(BAD_TAG);
        }
        let kind = match oid.val {
            OID_DATA => CMSG_DATA,
            OID_DIGESTED => CMSG_HASHED,
            _ => return Err(INVALID_MSG_TYPE),
        };
        if allowed & (1 << kind) == 0 {
            return Err(INVALID_MSG_TYPE);
        }
        let body = match rest {
            [] if kind == CMSG_DATA => return Ok((kind, Vec::new())),
            [field] => explicit(*field)?,
            _ => return Err(BAD_TAG),
        };
        (kind, body)
    } else if matches!(previous, CMSG_DATA | CMSG_HASHED) && allowed & (1 << previous) != 0 {
        (previous, outer)
    } else {
        return Err(INVALID_MSG_TYPE);
    };
    if kind == CMSG_DATA {
        if !matches!(body.tag, 4 | 0x24) {
            return Err(BAD_TAG);
        }
        Ok((kind, extract_octet_string(body).ok_or(CORRUPT)?))
    } else {
        let hashed = Decoded::parse(body.raw, CMSG_HASHED, false)?.ok_or(INVALID_MSG_TYPE)?;
        hashed.verify()?;
        Ok((kind, hashed.data))
    }
}

pub(crate) unsafe fn decode_message(
    allowed: u32,
    index: u32,
    blob: *const u8,
    length: u32,
    previous: u32,
    message_type: *mut u32,
    inner_type: *mut u32,
    output: *mut u8,
    size: *mut u32,
    exchange: *mut *const c_void,
    signer: *mut *const c_void,
) -> BOOL {
    for slot in [exchange, signer] {
        if !slot.is_null() {
            if !guest_writable(slot, 1) {
                return crypt_error(err::ERROR_INVALID_PARAMETER);
            }
            slot.write_unaligned(std::ptr::null());
        }
    }
    if index != 0 || (!output.is_null() && size.is_null()) {
        return crypt_error(INVALID_ARG);
    }
    for slot in [message_type, inner_type, size] {
        if !slot.is_null() && !guest_writable(slot, 1) {
            return crypt_error(err::ERROR_INVALID_PARAMETER);
        }
    }
    let result = bytes(blob, length).and_then(|input| decode_content(input, allowed, previous));
    let (kind, data) = match result {
        Ok(result) => result,
        Err(error) => return crypt_error(error),
    };
    if !message_type.is_null() {
        message_type.write_unaligned(kind);
    }
    if !inner_type.is_null() {
        inner_type.write_unaligned(CMSG_DATA);
    }
    if size.is_null() {
        TRUE
    } else {
        store::write_bytes(&data, output, size)
    }
}

pub(crate) unsafe fn hash(
    info: *const c_void,
    detached: BOOL,
    count: u32,
    buffers: *const *const u8,
    lengths: *const u32,
    blob: *mut u8,
    blob_len: *mut u32,
    digest: *mut u8,
    digest_len: *mut u32,
) -> BOOL {
    let info = match params(info) {
        Ok(info) => info,
        Err(e) => return crypt_error(e),
    };
    // Wine's tests/message.c checks this early return even with an invalid
    // algorithm or missing input array. No output is requested in this case.
    if (blob_len.is_null() && !blob.is_null()) || (digest_len.is_null() && !digest.is_null()) {
        return crypt_error(INVALID_ARG);
    }
    if blob_len.is_null() && digest_len.is_null() {
        return TRUE;
    }
    let encoding = addr_of!((*info).encoding).read_unaligned();
    let flags = if detached != FALSE {
        CMSG_DETACHED_FLAG
    } else {
        0
    };
    let mut encoder =
        match Encoder::new(encoding, flags, CMSG_HASHED, info.cast(), std::ptr::null()) {
            Ok(encoder) => encoder,
            Err(e) => return crypt_error(e),
        };
    // Windows permits multiple attached buffers for a size query, even though
    // an actual attached encoding requires one buffer (tests/message.c).
    if count != 0 && !blob_len.is_null() && blob.is_null() && digest.is_null() {
        if !guest_writable(blob_len, 1) || (!digest_len.is_null() && !guest_writable(digest_len, 1))
        {
            return crypt_error(err::ERROR_INVALID_PARAMETER);
        }
        let mut total = 0u32;
        if let Err(error) = chunks(count, buffers, lengths, |data, _| {
            total = total.checked_add(data.len() as u32).ok_or(LARGE)?;
            Ok(())
        }) {
            return crypt_error(error);
        }
        match encoder.encoded_len(total as usize) {
            Ok(len) => blob_len.write_unaligned(len),
            Err(error) => return crypt_error(error),
        }
        if !digest_len.is_null() {
            if let Some(alg) = &encoder.algorithm {
                digest_len.write_unaligned(alg.digest.len() as u32);
            }
        }
        return TRUE;
    }
    if let Err(error) = chunks(count, buffers, lengths, |data, last| {
        encoder.update(data, last).map(|_| ())
    }) {
        return crypt_error(error);
    }
    if !blob_len.is_null() && encoder.get(CMSG_CONTENT_PARAM, blob, blob_len) == FALSE {
        return FALSE;
    }
    if !digest_len.is_null() {
        return encoder.get(COMPUTED_HASH, digest, digest_len);
    }
    TRUE
}

pub(crate) unsafe fn verify(
    info: *const c_void,
    blob: *const u8,
    blob_len: u32,
    detached: Option<(u32, *const *const u8, *const u32)>,
    content: *mut u8,
    content_len: *mut u32,
    digest: *mut u8,
    digest_len: *mut u32,
) -> BOOL {
    let load = || -> Result<Decoded, u32> {
        let info = params(info)?;
        if addr_of!((*info).encoding).read_unaligned() & 0xffff_0000 != PKCS_7_ASN_ENCODING {
            return Err(INVALID_ARG);
        }
        default_provider(info)?;
        let input = bytes(blob, blob_len)?;
        let mut decoded =
            Decoded::parse(input, 0, detached.is_some())?.ok_or(if input.is_empty() {
                END_OF_DATA
            } else {
                BAD_TAG
            })?;
        if let Some((count, buffers, lengths)) = detached {
            if count == 0 {
                decoded.update(&[], true)?;
            }
            chunks(count, buffers, lengths, |data, last| {
                decoded.update(data, last)
            })?;
        }
        decoded.verify()?;
        Ok(decoded)
    };
    let decoded = match load() {
        Ok(decoded) => decoded,
        Err(e) => return crypt_error(e),
    };
    if !content_len.is_null() && decoded.get(CMSG_CONTENT_PARAM, content, content_len) == FALSE {
        return FALSE;
    }
    if !digest_len.is_null() {
        return decoded.get(COMPUTED_HASH, digest, digest_len);
    }
    TRUE
}

#[cfg(test)]
mod tests {
    use super::super::super::{
        CryptDecodeMessage, CryptHashMessage, CryptMsgCalculateEncodedLength, CryptMsgClose,
        CryptMsgControl, CryptMsgDuplicate, CryptMsgGetParam, CryptMsgOpenToDecode,
        CryptMsgOpenToEncode, CryptMsgUpdate, CryptVerifyDetachedMessageHash,
        CryptVerifyMessageHash,
    };
    use super::*;
    use std::ptr::null;

    // Wine 12.0-rc2 dlls/crypt32/tests/message.c, hashBlob and detachedHashBlob
    // (2007-2008 Juan Lang, LGPL-2.1-or-later). Includes MD5 digest octets.
    const ATTACHED: &[u8] = &[
        0x30, 0x47, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x05, 0xa0, 0x3a,
        0x30, 0x38, 0x02, 0x01, 0x00, 0x30, 0x0c, 0x06, 0x08, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d,
        0x02, 0x05, 0x05, 0x00, 0x30, 0x13, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01,
        0x07, 0x01, 0xa0, 0x06, 0x04, 0x04, 0xde, 0xad, 0xbe, 0xef, 0x04, 0x10, 0x2f, 0x24, 0x92,
        0x30, 0xa8, 0xe7, 0xc2, 0xbf, 0x60, 0x05, 0xcc, 0xd2, 0x67, 0x92, 0x59, 0xec,
    ];
    const DETACHED: &[u8] = &[
        0x30, 0x3f, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01, 0x07, 0x05, 0xa0, 0x32,
        0x30, 0x30, 0x02, 0x01, 0x00, 0x30, 0x0c, 0x06, 0x08, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d,
        0x02, 0x05, 0x05, 0x00, 0x30, 0x0b, 0x06, 0x09, 0x2a, 0x86, 0x48, 0x86, 0xf7, 0x0d, 0x01,
        0x07, 0x01, 0x04, 0x10, 0x2d, 0x1b, 0xbc, 0x1f, 0xc7, 0xab, 0x36, 0x8d, 0xdb, 0x95, 0xe6,
        0x24, 0xb9, 0x66, 0x7c, 0x21,
    ];

    const PKCS7: u32 = PKCS_7_ASN_ENCODING;
    const A: &[u8] = &[0xde, 0xad, 0xbe, 0xef];
    const B: &[u8] = &[0xba, 0xad, 0xf0, 0x0d];

    fn md5() -> HashParams {
        HashParams {
            size: 48,
            encoding: PKCS7,
            provider: 0,
            algorithm: wintrust::CryptAlgId {
                psz_obj_id: c"1.2.840.113549.2.5".as_ptr().cast(),
                parameters: wintrust::CryptDataBlob {
                    cb_data: 0,
                    pb_data: null(),
                },
            },
            auxiliary: null_mut(),
        }
    }

    unsafe fn get(h: *mut c_void, param: u32) -> Vec<u8> {
        let mut size = 0;
        assert_eq!(CryptMsgGetParam(h, param, 0, null_mut(), &mut size), TRUE);
        let mut out = vec![0u8; size as usize];
        assert_eq!(
            CryptMsgGetParam(h, param, 0, out.as_mut_ptr().cast(), &mut size),
            TRUE
        );
        out
    }

    #[test]
    fn simple_decode_validates_type_digest_and_unaligned_optional_outputs() {
        unsafe {
            let mut slots = [0xccu8; 30];
            let kind = slots.as_mut_ptr().add(1).cast::<u32>();
            let inner = kind.add(1);
            let size = kind.add(2);
            let exchange = kind.add(3).cast::<*const c_void>();
            let signer = exchange.add(1);
            let decode = |encoded: &[u8], flags, previous, output| {
                CryptDecodeMessage(
                    flags,
                    null(),
                    null(),
                    0,
                    encoded.as_ptr(),
                    encoded.len() as u32,
                    previous,
                    kind,
                    inner,
                    output,
                    size,
                    exchange,
                    signer,
                )
            };
            let mut raw = [0xccu8; 6];
            let out = raw.as_mut_ptr().add(1);
            size.write_unaligned(4);
            assert_eq!(decode(ATTACHED, 1 << CMSG_DATA, 0, out), FALSE);
            assert_eq!(crate::teb::last_error(), INVALID_MSG_TYPE);
            assert!(exchange.read_unaligned().is_null());
            assert!(signer.read_unaligned().is_null());
            assert_eq!(raw, [0xcc; 6]);

            let mut bad = ATTACHED.to_vec();
            *bad.last_mut().unwrap() ^= 0xff;
            assert_eq!(decode(&bad, u32::MAX, 0, out), FALSE);
            assert_eq!(crate::teb::last_error(), HASH_VALUE);
            assert_eq!(raw, [0xcc; 6]);
            assert_eq!(decode(&bad, u32::MAX, 0, null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), HASH_VALUE);

            let data = Envelope::data(4, false).unwrap();
            let mut plain = data.prefix.clone();
            plain.extend_from_slice(A);
            for (input, previous, expected) in [
                (ATTACHED, 0, CMSG_HASHED),
                (&ATTACHED[15..], CMSG_HASHED, CMSG_HASHED),
                (plain.as_slice(), 0, CMSG_DATA),
                (&plain[15..], CMSG_DATA, CMSG_DATA),
            ] {
                raw.fill(0xcc);
                assert_eq!(decode(input, u32::MAX, previous, null_mut()), TRUE);
                assert_eq!(size.read_unaligned(), 4);
                assert_eq!(kind.read_unaligned(), expected);
                assert_eq!(inner.read_unaligned(), CMSG_DATA);
                size.write_unaligned(3);
                assert_eq!(decode(input, 1 << expected, previous, out), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_MORE_DATA);
                assert_eq!(raw, [0xcc; 6]);
                assert_eq!(size.read_unaligned(), 4);
                assert_eq!(decode(input, 1 << expected, previous, out), TRUE);
                assert_eq!(&raw[1..5], A);
                assert_eq!((raw[0], raw[5]), (0xcc, 0xcc));
                assert_eq!((slots[0], slots[29]), (0xcc, 0xcc));
            }
            plain.push(0);
            assert_eq!(decode(&plain, u32::MAX, 0, out), FALSE);
            assert_eq!(crate::teb::last_error(), CORRUPT);
            // Signed and encrypted data never enter this decoder.
            for unsupported in [2u32, 3, 4, 6, u32::MAX] {
                assert_eq!(decode(&ATTACHED[15..], u32::MAX, unsupported, out), FALSE);
                assert_eq!(crate::teb::last_error(), INVALID_MSG_TYPE);
            }
        }
    }

    #[test]
    fn computed_digest_does_not_require_an_encoded_blob() {
        unsafe {
            let info = md5();
            let pointer = A.as_ptr();
            let length = A.len() as u32;
            let mut digest = [0xaau8; 16];
            let mut size = 0;
            let hash = |out, size| {
                CryptHashMessage(
                    addr_of!(info).cast(),
                    FALSE,
                    1,
                    &pointer,
                    &length,
                    null_mut(),
                    null_mut(),
                    out,
                    size,
                )
            };
            assert_eq!(hash(null_mut(), &mut size), TRUE);
            assert_eq!(size, 16);
            assert_eq!(hash(digest.as_mut_ptr(), null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), INVALID_ARG);
            assert_eq!(digest, [0xaa; 16]);
            assert_eq!(hash(digest.as_mut_ptr(), &mut size), TRUE);
            assert_eq!(&digest, &ATTACHED[ATTACHED.len() - 16..]);
        }
    }

    #[test]
    fn attached_multi_buffer_query_does_not_authorize_partial_encoding() {
        unsafe {
            let info = md5();
            let pointers = [A.as_ptr(), B.as_ptr()];
            let sizes = [A.len() as u32, B.len() as u32];
            let hash = |out, size| {
                CryptHashMessage(
                    addr_of!(info).cast(),
                    FALSE,
                    2,
                    pointers.as_ptr(),
                    sizes.as_ptr(),
                    out,
                    size,
                    null_mut(),
                    null_mut(),
                )
            };
            let mut size = 0;
            assert_eq!(hash(null_mut(), &mut size), TRUE);
            assert_eq!(size as usize, ATTACHED.len() + B.len());
            let mut data = vec![0xcc; size as usize];
            assert_eq!(hash(data.as_mut_ptr(), &mut size), FALSE);
            assert_eq!(crate::teb::last_error(), MSG_ERROR);
            assert!(data.iter().all(|&b| b == 0xcc));
        }
    }

    #[test]
    fn hash_parameter_arrays_and_two_pass_output_allow_odd_addresses() {
        unsafe {
            let mut storage = [0u8; 49];
            let info = storage.as_mut_ptr().add(1).cast::<HashParams>();
            info.write_unaligned(md5());
            let mut ptrs = [0u8; 17];
            let slices = ptrs.as_mut_ptr().add(1).cast::<*const u8>();
            slices.write_unaligned(A.as_ptr());
            slices.add(1).write_unaligned(B.as_ptr());
            let mut bytes = [0u8; 17];
            let sizes = bytes.as_mut_ptr().add(1).cast::<u32>();
            sizes.write_unaligned(4);
            sizes.add(1).write_unaligned(4);
            let blob_size = sizes.add(2);
            let hash_size = sizes.add(3);
            for (detached, n, expected) in [(FALSE, 1, ATTACHED), (TRUE, 2, DETACHED)] {
                let call = |blob, digest| {
                    CryptHashMessage(
                        info.cast(),
                        detached,
                        n,
                        slices,
                        sizes,
                        blob,
                        blob_size,
                        digest,
                        hash_size,
                    )
                };
                assert_eq!(call(null_mut(), null_mut()), TRUE);
                assert_eq!(blob_size.read_unaligned() as usize, expected.len());
                assert_eq!(hash_size.read_unaligned(), 16);
                let mut blob = [0xcc; 75];
                let mut digest = [0xdd; 18];
                blob_size.write_unaligned(1);
                assert_eq!(
                    call(blob.as_mut_ptr().add(1), digest.as_mut_ptr().add(1)),
                    FALSE
                );
                assert_eq!(crate::teb::last_error(), err::ERROR_MORE_DATA);
                assert_eq!(blob, [0xcc; 75]);
                assert_eq!(digest, [0xdd; 18]);
                assert_eq!(
                    call(blob.as_mut_ptr().add(1), digest.as_mut_ptr().add(1)),
                    TRUE
                );
                assert_eq!(&blob[1..=expected.len()], expected);
                assert_eq!(&digest[1..17], &expected[expected.len() - 16..]);
                assert_eq!((blob[0], blob[expected.len() + 1]), (0xcc, 0xcc));
                assert_eq!((digest[0], digest[17]), (0xdd, 0xdd));
            }
            let mut actual = [0u8; 16];
            assert_eq!(
                CryptVerifyDetachedMessageHash(
                    info.cast(),
                    DETACHED.as_ptr(),
                    DETACHED.len() as u32,
                    2,
                    slices,
                    sizes,
                    actual.as_mut_ptr(),
                    hash_size
                ),
                TRUE
            );
            assert_eq!(&actual, &DETACHED[DETACHED.len() - 16..]);
            sizes.add(1).write_unaligned(3);
            actual.fill(0xcc);
            assert_eq!(
                CryptVerifyDetachedMessageHash(
                    info.cast(),
                    DETACHED.as_ptr(),
                    DETACHED.len() as u32,
                    2,
                    slices,
                    sizes,
                    actual.as_mut_ptr(),
                    hash_size
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), HASH_VALUE);
            assert_eq!(actual, [0xcc; 16]);
        }
    }

    #[test]
    fn attached_verification_and_detached_handles_check_the_actual_digest() {
        unsafe {
            let mut info = md5();
            // The verifying API gets its algorithm from the message.
            info.algorithm.psz_obj_id = null();
            let mut output = [0xcc; 5];
            let mut n = 1;
            let call = |blob: &[u8], dest, size| {
                CryptVerifyMessageHash(
                    addr_of!(info).cast(),
                    blob.as_ptr(),
                    blob.len() as u32,
                    dest,
                    size,
                    null_mut(),
                    null_mut(),
                )
            };
            assert_eq!(call(ATTACHED, output.as_mut_ptr(), &mut n), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_MORE_DATA);
            assert_eq!(n, 4);
            assert_eq!(call(ATTACHED, output.as_mut_ptr(), &mut n), TRUE);
            assert_eq!(&output[..4], A);
            assert_eq!(output[4], 0xcc);
            let mut bad = ATTACHED.to_vec();
            *bad.last_mut().unwrap() ^= 1;
            assert_eq!(call(&bad, null_mut(), null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), HASH_VALUE);
            assert_eq!(call(&[], null_mut(), null_mut()), FALSE);
            assert_eq!(crate::teb::last_error(), END_OF_DATA);

            let h = CryptMsgOpenToDecode(PKCS7, CMSG_DETACHED_FLAG, 0, 0, null_mut(), null_mut());
            assert!(!h.is_null());
            assert_eq!(
                CryptMsgUpdate(h, DETACHED.as_ptr(), DETACHED.len() as u32, TRUE),
                TRUE
            );
            assert_eq!(CryptMsgControl(h, 0, VERIFY_HASH, null()), FALSE);
            assert_eq!(crate::teb::last_error(), MSG_ERROR);
            assert_eq!(CryptMsgUpdate(h, A.as_ptr(), 4, FALSE), TRUE);
            assert_eq!(CryptMsgUpdate(h, B.as_ptr(), 4, TRUE), TRUE);
            assert_eq!(CryptMsgControl(h, 0, VERIFY_HASH, null()), TRUE);
            assert_eq!(get(h, HASH_DATA), get(h, COMPUTED_HASH));
            assert_eq!(get(h, CMSG_TYPE_PARAM), 5u32.to_le_bytes());
            assert_eq!(
                get(h, CMSG_INNER_CONTENT_TYPE_PARAM),
                b"1.2.840.113549.1.7.1\0"
            );
            let alg = get(h, HASH_ALGORITHM);
            let id = alg.as_ptr().cast::<wintrust::CryptAlgId>().read_unaligned();
            assert_eq!(id.psz_obj_id, alg.as_ptr().add(24));
            assert_eq!(&alg[24..], b"1.2.840.113549.2.5\0");
            assert_eq!(id.parameters.cb_data, 0);
            assert_eq!(id.parameters.pb_data, alg.as_ptr().add(alg.len()));
            assert_eq!(CryptMsgUpdate(h, null(), 0, TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), MSG_ERROR);
            assert_eq!(CryptMsgClose(h), TRUE);
            assert_eq!(CryptMsgControl(h, 0, VERIFY_HASH, null()), FALSE);
            assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        }
    }

    #[test]
    fn encoder_duplicates_share_state_and_bare_data_decodes() {
        unsafe {
            let info = md5();
            let raw = addr_of!(info).cast();
            assert!(CryptMsgOpenToEncode(1, 0, CMSG_DATA, null(), null(), null()).is_null());
            assert_eq!(crate::teb::last_error(), INVALID_ARG);
            assert!(CryptMsgOpenToEncode(PKCS7, 0, CMSG_DATA, raw, null(), null()).is_null());
            let h = CryptMsgOpenToEncode(PKCS7, 0, CMSG_HASHED, raw, null(), null());
            assert!(!h.is_null());
            let copy = CryptMsgDuplicate(h);
            assert_eq!(h, copy);
            assert_eq!(get(h, CMSG_CONTENT_PARAM).len(), 40);
            assert_eq!(CryptMsgUpdate(h, A.as_ptr(), 4, FALSE), FALSE);
            assert_eq!(crate::teb::last_error(), MSG_ERROR);
            assert_eq!(CryptMsgUpdate(h, A.as_ptr(), 4, TRUE), TRUE);
            assert_eq!(CryptMsgClose(h), TRUE);
            assert_eq!(get(copy, CMSG_CONTENT_PARAM), ATTACHED);
            let bare = get(copy, CMSG_BARE_CONTENT_PARAM);
            assert_eq!(bare, &ATTACHED[15..]);
            assert_eq!(CryptMsgClose(copy), TRUE);
            let h = CryptMsgOpenToDecode(PKCS7, 0, CMSG_HASHED, 0, null_mut(), null_mut());
            assert_eq!(
                CryptMsgUpdate(h, bare.as_ptr(), bare.len() as u32, TRUE),
                TRUE
            );
            assert_eq!(CryptMsgControl(h, 0, VERIFY_HASH, null()), TRUE);
            assert_eq!(get(h, CMSG_CONTENT_PARAM), A);
            assert_eq!(CryptMsgClose(h), TRUE);
            let h =
                CryptMsgOpenToEncode(PKCS7, CMSG_DETACHED_FLAG, CMSG_HASHED, raw, null(), null());
            assert_eq!(get(h, COMPUTED_HASH), Digest::Md5.hash(&[]));
            assert_eq!(CryptMsgUpdate(h, A.as_ptr(), 4, TRUE), FALSE);
            assert_eq!(crate::teb::last_error(), MSG_ERROR);
            assert_eq!(CryptMsgClose(h), TRUE);
        }
    }

    #[test]
    fn calculated_lengths_cross_nested_der_boundaries() {
        unsafe {
            let mut info = md5();
            info.algorithm.psz_obj_id = c"2.16.840.1.101.3.4.2.1".as_ptr().cast();
            let hash_info = addr_of!(info).cast();
            for (kind, flags, raw) in [
                (CMSG_DATA, 0, null()),
                (CMSG_HASHED, 0, hash_info),
                (CMSG_HASHED, CMSG_DETACHED_FLAG, hash_info),
            ] {
                for n in [0, 1, 107, 127, 128, 255, 256, 65536] {
                    let data = vec![0x58; n];
                    let h = CryptMsgOpenToEncode(PKCS7, flags, kind, raw, null(), null());
                    assert!(!h.is_null());
                    assert_eq!(CryptMsgUpdate(h, data.as_ptr(), n as u32, TRUE), TRUE);
                    let encoded = get(h, CMSG_CONTENT_PARAM);
                    let expected =
                        CryptMsgCalculateEncodedLength(PKCS7, flags, kind, raw, null(), n as u32);
                    assert_eq!(encoded.len(), expected as usize);
                    assert!(parse_ber_item(&encoded).unwrap().1.is_empty());
                    if kind == CMSG_HASHED {
                        assert_eq!(get(h, COMPUTED_HASH), Digest::Sha256.hash(&data));
                    } else {
                        assert_eq!(get(h, CMSG_BARE_CONTENT_PARAM), encode_der_tlv(4, &data));
                    }
                    assert_eq!(CryptMsgClose(h), TRUE);
                }
            }
            assert_eq!(
                CryptMsgCalculateEncodedLength(PKCS7, 0, CMSG_DATA, null(), null(), u32::MAX),
                0
            );
            assert_eq!(crate::teb::last_error(), LARGE);
        }
    }

    #[test]
    fn data_stream_calls_outside_the_table_lock_and_emits_ber_terminators() {
        struct Accumulator {
            handle: *mut c_void,
            calls: Vec<(Vec<u8>, BOOL)>,
        }
        unsafe extern "win64" fn output(arg: usize, bytes: *const u8, n: u32, last: BOOL) -> BOOL {
            let output = &mut *(arg as *mut Accumulator);
            let copy = CryptMsgDuplicate(output.handle);
            if copy.is_null() {
                return FALSE;
            }
            CryptMsgClose(copy);
            output
                .calls
                .push((std::slice::from_raw_parts(bytes, n as usize).to_vec(), last));
            TRUE
        }
        unsafe {
            let cb = output as *const () as usize;
            crate::register_native_va(cb as u64, cb);
            for len in [8, u32::MAX] {
                let mut acc = Accumulator {
                    handle: null_mut(),
                    calls: vec![],
                };
                let stream = Stream {
                    length: len,
                    callback: cb,
                    arg: std::ptr::addr_of_mut!(acc) as usize,
                };
                let h = CryptMsgOpenToEncode(
                    PKCS7,
                    0,
                    CMSG_DATA,
                    null(),
                    null(),
                    addr_of!(stream).cast(),
                );
                assert!(!h.is_null());
                acc.handle = h;
                assert_eq!(CryptMsgUpdate(h, A.as_ptr(), 4, FALSE), TRUE);
                assert_eq!(CryptMsgUpdate(h, B.as_ptr(), 4, TRUE), TRUE);
                let bytes = acc
                    .calls
                    .iter()
                    .flat_map(|(chunk, _)| chunk.iter().copied())
                    .collect::<Vec<_>>();
                let (last, earlier) = acc.calls.split_last().unwrap();
                assert_eq!(last.1, TRUE);
                assert!(earlier.iter().all(|p| p.1 == FALSE));
                if len == u32::MAX {
                    assert_eq!(last.0, [0; 6]);
                    assert_eq!(&bytes[13..],b"\xa0\x80\x24\x80\x04\x04\xde\xad\xbe\xef\x04\x04\xba\xad\xf0\x0d\0\0\0\0\0\0");
                } else {
                    assert_eq!(
                        &bytes[13..],
                        b"\xa0\x0a\x04\x08\xde\xad\xbe\xef\xba\xad\xf0\x0d"
                    );
                }
                assert!(parse_ber_item(&bytes).unwrap().1.is_empty());
                assert_eq!(CryptMsgClose(h), TRUE);
            }
        }
    }
}
