//! In-memory serialized certificate stores, adapted from Wine 12.0-rc2
//! dlls/crypt32/{serialize.c,crypt32_private.h}, Copyright 2004-2007
//! Juan Lang, LGPL-2.1-or-later. Record fields are little-endian DWORDs;
//! the payload is not aligned and its length excludes the 12-byte header.
//!
//! This subset transports public DER and data-only metadata. Provider
//! handles and key-provider structures are never treated as portable blobs.

use super::super::{crypt_error, guest_readable, guest_writable};
use super::*;
use lists::Kind as ListKind;

pub(super) const HEADER: &[u8; 8] = b"\0\0\0\0CERT";
const CRYPT_E_FILE_ERROR: u32 = 0x8009_2003;
const ERROR_END_OF_MEDIA: u32 = 1100;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(in super::super) enum Kind {
    Certificate = 1,
    Crl = 2,
    Ctl = 3,
}

impl Kind {
    fn record(self) -> u32 {
        self as u32 + 31
    }

    fn from_record(id: u32) -> Option<Self> {
        match id {
            32 => Some(Self::Certificate),
            33 => Some(Self::Crl),
            34 => Some(Self::Ctl),
            _ => None,
        }
    }

    fn list(self) -> Option<ListKind> {
        match self {
            Self::Certificate => None,
            Self::Crl => Some(ListKind::Crl),
            Self::Ctl => Some(ListKind::Ctl),
        }
    }
}

fn hash_property(id: u32) -> bool {
    matches!(
        id,
        CERT_SHA1_HASH_PROP_ID | CERT_MD5_HASH_PROP_ID | CERT_SIGNATURE_HASH_PROP_ID
    )
}

fn validate_property(kind: Kind, id: u32, bytes: &[u8]) -> Result<(), u32> {
    match id {
        CERT_DATE_STAMP_PROP_ID if bytes.len() != 8 => Err(E_INVALIDARG as u32),
        CERT_DATE_STAMP_PROP_ID => Ok(()),
        CERT_ARCHIVED_PROP_ID if kind == Kind::Certificate => Ok(()),
        // A private-key file property and provider descriptors are outside
        // this data-only format subset.
        12 => Err(err::ERROR_NOT_SUPPORTED),
        _ if lists::is_blob_property(id) => Ok(()),
        _ => Err(err::ERROR_NOT_SUPPORTED),
    }
}

fn record(out: &mut Vec<u8>, id: u32, bytes: &[u8]) -> Result<(), u32> {
    let len = bytes.len().checked_add(12).ok_or(err::ERROR_OUTOFMEMORY)?;
    if len > u32::MAX as usize - out.len() {
        return Err(err::ERROR_OUTOFMEMORY);
    }
    out.try_reserve(len).map_err(|_| err::ERROR_OUTOFMEMORY)?;
    out.extend_from_slice(&id.to_le_bytes());
    out.extend_from_slice(&1u32.to_le_bytes());
    out.extend_from_slice(&(bytes.len() as u32).to_le_bytes());
    out.extend_from_slice(bytes);
    Ok(())
}

fn certificate(out: &mut Vec<u8>, cert: &RegisteredCert, omit_hashes: bool) -> Result<(), u32> {
    if cert.key_prov_info.is_some() {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    // Match CertEnumCertificateContextProperties' deterministic order.
    let snapshot = cert.properties.portable()?;
    let mut props = snapshot.iter().collect::<Vec<_>>();
    props.sort_unstable_by_key(|(id, _)| **id);
    for (&id, value) in props {
        if !omit_hashes || !hash_property(id) {
            validate_property(Kind::Certificate, id, value)?;
            record(out, id, value)?;
        }
    }
    record(out, Kind::Certificate.record(), cert.owned.raw_der())
}

fn list(out: &mut Vec<u8>, data: &lists::Data, omit_hashes: bool) -> Result<(), u32> {
    let kind = match data.kind() {
        ListKind::Crl => Kind::Crl,
        ListKind::Ctl => Kind::Ctl,
    };
    for (id, value) in data.properties() {
        if !omit_hashes || !hash_property(id) {
            validate_property(kind, id, &value)?;
            record(out, id, &value)?;
        }
    }
    record(out, kind.record(), &data.der)
}

fn encode_element(kind: Kind, context: *const c_void) -> Result<Vec<u8>, u32> {
    let mut out = Vec::new();
    if let Some(kind) = kind.list() {
        let data = lists::lookup(kind, context)?;
        list(&mut out, &data, false)?;
    } else {
        let state = STORE_STATE.lock().unwrap();
        let cert = state
            .certs
            .get(&(context as usize))
            .ok_or(err::ERROR_INVALID_HANDLE)?;
        certificate(&mut out, cert, false)?;
    }
    Ok(out)
}

pub(in super::super) unsafe fn element(
    kind: Kind,
    context: *const c_void,
    output: *mut u8,
    size: *mut u32,
) -> BOOL {
    if !guest_writable(size, 1) {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    match encode_element(kind, context) {
        Ok(data) => write_bytes(&data, output, size),
        Err(code) => crypt_error(code),
    }
}

fn encode_store(handle: usize) -> Result<Vec<u8>, u32> {
    let state = STORE_STATE.lock().unwrap();
    let (certificates, archived) =
        store_all_cert_handles_locked(&state, handle).ok_or(err::ERROR_INVALID_HANDLE)?;
    let mut out = HEADER.to_vec();
    for key in certificates {
        let cert = state.certs.get(&key).ok_or(err::ERROR_INVALID_HANDLE)?;
        if archived || !cert.properties.contains_key(&CERT_ARCHIVED_PROP_ID) {
            certificate(&mut out, cert, true)?;
        }
    }
    let keys = lists::store_handles(&state, handle)?;
    for kind in [ListKind::Crl, ListKind::Ctl] {
        for key in &keys {
            let entry = state.lists.get(key).ok_or(err::ERROR_INVALID_HANDLE)?;
            if entry.data.kind() == kind {
                list(&mut out, &entry.data, true)?;
            }
        }
    }
    if out.len() > u32::MAX as usize - 12 {
        return Err(err::ERROR_OUTOFMEMORY);
    }
    out.extend_from_slice(&[0; 12]);
    Ok(out)
}

pub(in super::super) unsafe fn save(
    handle: *mut c_void,
    encoding: u32,
    format: u32,
    destination: u32,
    target: *mut c_void,
    flags: u32,
) -> BOOL {
    if !(1..=2).contains(&format) || !(1..=4).contains(&destination) || flags != 0 {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    // The in-memory destination needs no external handles or file writes.
    if destination != 2 {
        return crypt_error(err::ERROR_NOT_SUPPORTED);
    }
    let target = target.cast::<CryptDataBlob>();
    if !guest_writable(target, 1) {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    let result = if format == 1 {
        encode_store(handle as usize)
    } else if encoding != 0 && encoding & !(X509_ASN_ENCODING | PKCS_7_ASN_ENCODING) == 0 {
        bundle::encode(handle as usize)
    } else {
        Err(err::ERROR_INVALID_PARAMETER)
    };
    let data = match result {
        Ok(data) => data,
        Err(code) => return crypt_error(code),
    };
    let buffer = std::ptr::addr_of!((*target).pb_data)
        .read_unaligned()
        .cast_mut();
    write_bytes(&data, buffer, std::ptr::addr_of_mut!((*target).cb_data))
}

struct Element<'a> {
    kind: Kind,
    der: &'a [u8],
    properties: Vec<(u32, &'a [u8])>,
}

fn read_record<'a>(input: &mut &'a [u8]) -> Result<Option<(u32, &'a [u8])>, u32> {
    if input.is_empty() {
        return Ok(None);
    }
    if input.len() < 12 {
        return Err(CRYPT_E_FILE_ERROR);
    }
    let id = u32::from_le_bytes(input[0..4].try_into().unwrap());
    let marker = u32::from_le_bytes(input[4..8].try_into().unwrap());
    let len = u32::from_le_bytes(input[8..12].try_into().unwrap()) as usize;
    if len > input.len() - 12 {
        return Err(E_INVALIDARG as u32);
    }
    if id == 0 {
        return if input.iter().all(|b| *b == 0) {
            Ok(None)
        } else {
            Err(E_INVALIDARG as u32)
        };
    }
    if marker != 1 {
        return Err(err::ERROR_FILE_NOT_FOUND);
    }
    let bytes = &input[12..12 + len];
    *input = &input[12 + len..];
    Ok(Some((id, bytes)))
}

// Stage the entire element before changing store membership. The standalone
// API accepts properties before or after the encoded context.
fn parse_element(mut input: &[u8], mask: u32) -> Result<Element<'_>, u32> {
    if input.is_empty() {
        return Err(ERROR_END_OF_MEDIA);
    }
    if mask & 0x0e == 0 {
        return Err(E_INVALIDARG as u32);
    }
    let mut context = None;
    let mut properties = Vec::new();
    while let Some((id, bytes)) = read_record(&mut input)? {
        if let Some(kind) = Kind::from_record(id) {
            if context.is_some() || bytes.is_empty() || mask & (1 << kind as u32) == 0 {
                return Err(E_INVALIDARG as u32);
            }
            context = Some((kind, bytes));
        } else if !hash_property(id) {
            // Serialized hashes are untrusted. The getter derives them from
            // the actual DER after import, as CertAddSerializedElementToStore does.
            if properties.len() >= 0xffff {
                return Err(err::ERROR_INVALID_DATA);
            }
            properties.push((id, bytes));
        }
    }
    let (kind, der) = context.ok_or(E_INVALIDARG as u32)?;
    for &(id, bytes) in &properties {
        validate_property(kind, id, bytes)?;
    }
    Ok(Element {
        kind,
        der,
        properties,
    })
}

struct Temporary {
    kind: Kind,
    context: *mut c_void,
}

impl Drop for Temporary {
    fn drop(&mut self) {
        if let Some(kind) = self.kind.list() {
            lists::free(kind, self.context);
        } else {
            cert_free_certificate_context_impl(self.context);
        }
    }
}

impl Element<'_> {
    unsafe fn insert(
        &self,
        store: *mut c_void,
        disposition: u32,
        output: *mut *mut c_void,
    ) -> Result<(), u32> {
        if !(1..=7).contains(&disposition) {
            return Err(E_INVALIDARG as u32);
        }
        if self.kind == Kind::Certificate && !store.is_null() {
            // The existing local certificate store implements dispositions
            // NEW, USE_EXISTING, REPLACE_EXISTING and ALWAYS.
            if disposition > CERT_STORE_ADD_ALWAYS {
                return Err(err::ERROR_NOT_SUPPORTED);
            }
            let state = STORE_STATE.lock().unwrap();
            let target = state
                .stores
                .get(&(store as usize))
                .ok_or(err::ERROR_INVALID_HANDLE)?;
            if target.is_ntauth || target.is_collection {
                return Err(err::ERROR_NOT_SUPPORTED);
            }
        }
        let encoding = if self.kind == Kind::Ctl {
            X509_ASN_ENCODING | PKCS_7_ASN_ENCODING
        } else {
            X509_ASN_ENCODING
        };
        let context = super::super::CertCreateContext(
            self.kind as u32,
            encoding,
            self.der.as_ptr(),
            self.der.len() as u32,
            0,
            std::ptr::null(),
        );
        if context.is_null() {
            return Err(crate::teb::last_error());
        }
        let _owner = Temporary {
            kind: self.kind,
            context,
        };
        for &(id, bytes) in &self.properties {
            let blob = CryptDataBlob {
                cb_data: bytes.len() as u32,
                pb_data: bytes.as_ptr(),
            };
            let ptr = if id == CERT_DATE_STAMP_PROP_ID {
                bytes.as_ptr().cast()
            } else {
                std::ptr::addr_of!(blob).cast()
            };
            let ok = if let Some(kind) = self.kind.list() {
                lists::set_property(kind, context, id, 0, ptr)
            } else {
                cert_set_certificate_context_property_impl(context, id, 0, ptr)
            };
            if ok == FALSE {
                return Err(crate::teb::last_error());
            }
        }
        let ok = if let Some(kind) = self.kind.list() {
            lists::add_context(kind, store, context, disposition, output)
        } else if store.is_null() {
            if !output.is_null() {
                output.write_unaligned(cert_duplicate_certificate_context_impl(context));
            }
            TRUE
        } else {
            cert_add_certificate_context_to_store_impl(store, context, disposition, output)
        };
        if ok == FALSE {
            return Err(crate::teb::last_error());
        }
        Ok(())
    }
}

pub(in super::super) unsafe fn add_element(
    store: *mut c_void,
    bytes: *const u8,
    len: u32,
    disposition: u32,
    flags: u32,
    mask: u32,
    content_type: *mut u32,
    output: *mut *mut c_void,
) -> BOOL {
    if len == 0 {
        return crypt_error(ERROR_END_OF_MEDIA);
    }
    if flags != 0
        || !guest_readable(bytes, len as usize)
        || (!content_type.is_null() && !guest_writable(content_type, 1))
        || (!output.is_null() && !guest_writable(output, 1))
    {
        return crypt_error(err::ERROR_INVALID_PARAMETER);
    }
    let input = std::slice::from_raw_parts(bytes, len as usize);
    let element = match parse_element(input, mask) {
        Ok(element) => element,
        Err(code) => return crypt_error(code),
    };
    if let Err(code) = element.insert(store, disposition, output) {
        return crypt_error(code);
    }
    if !content_type.is_null() {
        content_type.write_unaligned(element.kind as u32);
    }
    TRUE
}

// Store streams write properties immediately before each context. Defer the
// final context so a legacy single-context stream with trailing properties
// also round-trips. The caller discards the newly opened store on any failure.
pub(super) unsafe fn load_store(store: *mut c_void, mut input: &[u8]) -> Result<(), u32> {
    let mut start = input;
    let mut prior = None;
    while let Some((id, _)) = read_record(&mut input)? {
        if Kind::from_record(id).is_some() {
            if let Some(previous) = prior.replace(start) {
                let bytes = &previous[..previous.len() - start.len()];
                parse_element(bytes, u32::MAX)?.insert(
                    store,
                    CERT_STORE_ADD_ALWAYS,
                    std::ptr::null_mut(),
                )?;
            }
            start = input;
        }
    }
    if let Some(last) = prior {
        parse_element(last, u32::MAX)?.insert(
            store,
            CERT_STORE_ADD_ALWAYS,
            std::ptr::null_mut(),
        )?;
    } else if !start.iter().all(|b| *b == 0) {
        return Err(err::ERROR_INVALID_DATA);
    }
    Ok(())
}
