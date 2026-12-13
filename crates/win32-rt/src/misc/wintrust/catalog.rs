//! Catalog metadata and unsigned stores. Adapted from Wine 12.0-rc2
//! dlls/wintrust/{crypt.c,wintrust_main.c,wintrust.spec,tests/crypt.c},
//! dlls/crypt32/{decode.c,sip.c} and include/{mscat,wintrust}.h.
//! Copyright 2006 James Hawkins, 2000-2002 Stuart Caie, 2002 Patrik Stridvall,
//! 2003 Greg Turner, 2005-2009 Juan Lang, 2004 Francois Gouget, 2006-2007 Paul Vriens,
//! 2008 Hans Leidekker for CodeWeavers, 2001 Rein Klazes,
//! 2002 Mike McCormack for CodeWeavers.
//! LGPL-2.1-or-later, see LICENSE-LGPL-2.1.
//!
//! Opening a catalog here only exposes its stored records. It never registers a
//! catalog, opens member files or verifies any digest, certificate or signature.

mod cdf;
pub use cdf::{
    CryptCATCDFClose, CryptCATCDFEnumAttributes, CryptCATCDFEnumAttributesWithCDFTag,
    CryptCATCDFEnumCatAttributes, CryptCATCDFEnumMembers, CryptCATCDFEnumMembersByCDFTag,
    CryptCATCDFEnumMembersByCDFTagEx, CryptCATCDFOpen,
};
mod encode;
pub(super) mod publish;
mod store;
pub(in crate::misc) mod verify;
pub use store::{
    CryptCATHandleFromStore, CryptCATPersistStore, CryptCATPutAttrInfo, CryptCATPutCatAttrInfo,
    CryptCATPutMemberInfo, CryptCATStoreFromHandle,
};

use super::asn1::{
    catalog_indirect, guest_wide_string, Fields, CRYPT_E_ASN1_CORRUPT, CRYPT_E_ASN1_LARGE,
};
use super::{
    der_children_bounded, parse_strict_asn1_utc_filetime, try_decode_oid_str, DerElem,
    MAX_CMS_AUTH_ATTRS, MAX_CMS_CERTS, MAX_CMS_SIGNERS, MAX_CTL_SUBJECTS, OID_CTL, OID_SIGNED_DATA,
    OID_SPC_INDIRECT_DATA,
};
use crate::handles::HandleTable;
use crate::kernel32::file;
use crate::teb::{last_error, set_last_error};
use crate::types::{err, HANDLE, INVALID_HANDLE_VALUE};
use std::cell::UnsafeCell;
use std::ffi::c_void;
use std::ptr::null_mut;

type Result<T> = std::result::Result<T, u32>;
const CRYPT_E_ATTRIBUTES_MISSING: u32 = 0x8009_100f;
const CRYPT_E_NOT_FOUND: u32 = 0x8009_2004;
const CRYPTCAT_OPEN_EXISTING: u32 = 4;
const GENERIC_READ: u32 = 0x8000_0000;
const ENCODING: u32 = 0x10001; // PKCS_7_ASN_ENCODING | X509_ASN_ENCODING
const MAX_CATALOG_BYTES: usize = 16 * 1024 * 1024;
const OID_CATALOG_LIST: &[u8] = &[0x2b, 6, 1, 4, 1, 0x82, 0x37, 12, 1, 1];
const OID_NAME_VALUE: &[u8] = &[0x2b, 6, 1, 4, 1, 0x82, 0x37, 12, 2, 1];
const OID_MEMBER_INFO: &[u8] = &[0x2b, 6, 1, 4, 1, 0x82, 0x37, 12, 2, 2];

// mscat.h uses 8-byte packing on Win64. Initialize the padding explicitly
// so the guest can copy whole records. The guest owns none of these
// addresses. The backing allocations are always dropped via their original
// owners, even if a guest has changed a public field in the meantime.
#[repr(C)]
struct Blob {
    size: u32,
    _pad_size: u32,
    data: usize,
}

impl Blob {
    fn from(bytes: &mut [u8]) -> Self {
        Self {
            size: bytes.len() as u32,
            _pad_size: 0,
            data: bytes.as_mut_ptr() as usize,
        }
    }
}

#[repr(C)]
struct MemberInfo {
    size: u32,
    _pad_size: u32,
    tag: usize,
    filename: usize,
    subject: [u8; 16],
    flags: u32,
    _pad_flags: u32,
    indirect: usize,
    version: u32,
    index: u32,
    reserved: usize,
    encoded_indirect: Blob,
    encoded_member: Blob,
}

#[repr(C)]
struct AttributeInfo {
    size: u32,
    _pad_size: u32,
    tag: usize,
    flags: u32,
    length: u32,
    data: usize,
    reserved: u32,
    _pad_end: u32,
}

const _: () = {
    assert!(size_of::<MemberInfo>() == 104);
    assert!(std::mem::offset_of!(MemberInfo, indirect) == 48);
    assert!(std::mem::offset_of!(MemberInfo, encoded_member) == 88);
    assert!(size_of::<AttributeInfo>() == 40);
    assert!(std::mem::offset_of!(AttributeInfo, data) == 24);
};

struct Record<T> {
    name: String,
    _wide: Box<[u16]>,
    public: Box<UnsafeCell<T>>,
}

impl<T> Record<T> {
    fn new(name: String, build: impl FnOnce(usize) -> T) -> Self {
        let mut wide: Box<[u16]> = name.encode_utf16().chain([0]).collect();
        let public = Box::new(UnsafeCell::new(build(wide.as_mut_ptr() as usize)));
        Self {
            name,
            _wide: wide,
            public,
        }
    }

    fn ptr(&self) -> *mut c_void {
        self.public.get().cast()
    }
}

struct Attribute {
    encoded: Box<[u8]>,
    record: Record<AttributeInfo>,
    _value: Box<[u8]>,
}

struct Member {
    // The public record and encoded blobs are guest-writable. Persist
    // internal copies separately so no guest-modified pointer is followed.
    identifier: Box<[u8]>,
    wire_attributes: Vec<Vec<u8>>,
    filename: Option<Box<[u16]>>,
    record: Record<MemberInfo>,
    _indirect: Vec<u8>,
    indirect_der: Box<[u8]>,
    digest: std::ops::Range<usize>,
    _member_der: Box<[u8]>,
    attributes: Vec<Attribute>,
}

struct Catalog {
    header: Vec<u8>,
    version: u32,
    unsigned: bool,
    extra_extensions: Vec<u8>,
    backing: Option<store::Backing>,
    // Missing mandatory attributes are reported on member enumeration.
    members: Vec<Option<Member>>,
    attributes: Vec<Attribute>,
}

static CATALOGS: HandleTable<Catalog> = HandleTable::new(0x4341_5400_0000, 4);

fn sequence(bytes: &[u8]) -> Result<Fields<'_>> {
    let mut outer = Fields(bytes);
    let content = outer.tagged(0x30)?;
    outer.finish()?;
    Ok(Fields(content))
}

fn children(bytes: &[u8], limit: usize) -> Result<Vec<DerElem<'_>>> {
    der_children_bounded(bytes, limit).ok_or(CRYPT_E_ASN1_CORRUPT)
}

// PKCS#7 ContentInfo wraps a CTL directly. CMS eContent wraps the same
// encoded CTL in an additional OCTET STRING. The remaining SignedData fields
// are only checked for framing and bounds. Their contents remain opaque.
fn catalog_list(bytes: &[u8]) -> Result<(Fields<'_>, bool)> {
    if bytes.len() > MAX_CATALOG_BYTES {
        return Err(CRYPT_E_ASN1_LARGE);
    }
    let mut outer = sequence(bytes)?;
    if outer.tagged(6)? != OID_SIGNED_DATA {
        return Err(CRYPT_E_ASN1_CORRUPT);
    }
    let mut signed = sequence(outer.tagged(0xa0)?)?;
    outer.finish()?;
    if !matches!(signed.der_integer()?, 1..=5) {
        return Err(CRYPT_E_ASN1_CORRUPT);
    }
    let mut unsigned = children(signed.tagged(0x31)?, MAX_CMS_SIGNERS)?.is_empty();
    let mut content = Fields(signed.tagged(0x30)?);
    if let Some(certs) = signed.optional(0xa0)? {
        unsigned = false;
        children(certs, MAX_CMS_CERTS)?;
    }
    if let Some(crls) = signed.optional(0xa1)? {
        unsigned = false;
        children(crls, MAX_CMS_CERTS)?;
    }
    unsigned &= children(signed.tagged(0x31)?, MAX_CMS_SIGNERS)?.is_empty();
    signed.finish()?;
    if content.tagged(6)? != OID_CTL {
        return Err(CRYPT_E_ASN1_CORRUPT);
    }
    let mut explicit = Fields(content.tagged(0xa0)?);
    content.finish()?;
    if let Some(octets) = explicit.optional(4)? {
        explicit.finish()?;
        Ok((sequence(octets)?, unsigned))
    } else {
        Ok((sequence(explicit.0)?, unsigned))
    }
}

fn valid_oid(oid: &[u8]) -> bool {
    oid.len() <= crate::strings::DEFAULT_MAX_STR_LEN && try_decode_oid_str(oid).is_some()
}

fn read_time(fields: &mut Fields<'_>) -> Result<()> {
    let time = fields.take()?;
    if !time.val.is_ascii() || parse_strict_asn1_utc_filetime(time).is_none() {
        return Err(CRYPT_E_ASN1_CORRUPT);
    }
    Ok(())
}

fn bmp_string(value: &[u8]) -> Result<String> {
    if value.is_empty()
        || value.len() % 2 != 0
        || value.len() / 2 > crate::strings::DEFAULT_MAX_STR_LEN
    {
        return Err(CRYPT_E_ASN1_CORRUPT);
    }
    let chars = value
        .chunks_exact(2)
        .map(|p| u16::from_be_bytes([p[0], p[1]]));
    let text: String = char::decode_utf16(chars)
        .collect::<std::result::Result<_, _>>()
        .map_err(|_| CRYPT_E_ASN1_CORRUPT)?;
    if text.contains('\0') {
        return Err(CRYPT_E_ASN1_CORRUPT);
    }
    Ok(text)
}

fn reference_tag(id: &[u8], digest: &[u8]) -> Result<String> {
    // A binary subject identifier is rendered as uppercase hex. MakeCat
    // also accepts explicit reference tags such as UTF-16LE "hashme".
    if id.is_empty() || id.len() > crate::strings::DEFAULT_MAX_STR_LEN {
        return Err(CRYPT_E_ASN1_CORRUPT);
    }
    if id == digest {
        const HEX: &[u8] = b"0123456789ABCDEF";
        let mut s = String::with_capacity(id.len() * 2);
        for &b in id {
            s.push(HEX[(b >> 4) as usize] as char);
            s.push(HEX[(b & 15) as usize] as char);
        }
        return Ok(s);
    }
    if let Ok(text) = std::str::from_utf8(id) {
        let text = text.strip_suffix('\0').unwrap_or(text);
        if !text.is_empty() && !text.chars().any(char::is_control) {
            return Ok(text.to_owned());
        }
    }
    let id = id.strip_suffix(&[0, 0]).unwrap_or(id);
    if id.is_empty() || id.len() % 2 != 0 {
        return Err(CRYPT_E_ASN1_CORRUPT);
    }
    let chars = id.chunks_exact(2).map(|p| u16::from_le_bytes([p[0], p[1]]));
    let text: String = char::decode_utf16(chars)
        .collect::<std::result::Result<_, _>>()
        .map_err(|_| CRYPT_E_ASN1_CORRUPT)?;
    if text.chars().any(char::is_control) {
        return Err(CRYPT_E_ASN1_CORRUPT);
    }
    Ok(text)
}

impl Attribute {
    fn parse(bytes: &[u8]) -> Result<Self> {
        let mut fields = sequence(bytes)?;
        let name = bmp_string(fields.tagged(0x1e)?)?;
        let flags = fields.integer()?;
        let mut value = Box::<[u8]>::from(fields.tagged(4)?);
        fields.finish()?;
        let record = Record::new(name, |tag| AttributeInfo {
            size: size_of::<AttributeInfo>() as u32,
            _pad_size: 0,
            tag,
            flags,
            length: value.len() as u32,
            data: if value.is_empty() {
                0
            } else {
                value.as_mut_ptr() as usize
            },
            reserved: 0,
            _pad_end: 0,
        });
        Ok(Self {
            record,
            _value: value,
            encoded: Box::from(bytes),
        })
    }
}

impl Member {
    fn parse(bytes: &[u8], index: usize) -> Result<Option<Self>> {
        let mut fields = sequence(bytes)?;
        let id = fields.tagged(4)?;
        if id.is_empty() {
            return Err(CRYPT_E_ASN1_CORRUPT);
        }
        let raw_attrs = fields.tagged(0x31)?;
        fields.finish()?;
        let mut attributes = Vec::new();
        let mut wire_attributes = Vec::new();
        let mut member = None;
        let mut indirect = None;
        for raw in children(raw_attrs, MAX_CMS_AUTH_ATTRS)? {
            let mut attr = sequence(raw.raw)?;
            let oid = attr.tagged(6)?;
            let values = attr.tagged(0x31)?;
            attr.finish()?;
            if oid != OID_NAME_VALUE {
                wire_attributes.push(raw.raw.to_vec());
            }
            match oid {
                OID_MEMBER_INFO if member.is_none() => member = Some(values),
                OID_SPC_INDIRECT_DATA if indirect.is_none() => indirect = Some(values),
                OID_MEMBER_INFO | OID_SPC_INDIRECT_DATA => return Err(CRYPT_E_ASN1_CORRUPT),
                OID_NAME_VALUE => {
                    for value in children(values, MAX_CMS_AUTH_ATTRS)? {
                        if attributes.len() == MAX_CMS_AUTH_ATTRS {
                            return Err(CRYPT_E_ASN1_LARGE);
                        }
                        attributes.push(Attribute::parse(value.raw)?);
                    }
                }
                _ => {
                    if !valid_oid(oid) {
                        return Err(CRYPT_E_ASN1_CORRUPT);
                    }
                    children(values, MAX_CMS_AUTH_ATTRS)?;
                }
            }
        }
        let (Some(member), Some(indirect)) = (member, indirect) else {
            return Ok(None);
        };
        let mut mi = sequence(member)?;
        let encoded_guid = mi.tagged(0x1e)?;
        if encoded_guid.len() != 76 {
            return Err(CRYPT_E_ASN1_CORRUPT);
        }
        let guid = bmp_string(encoded_guid)?;
        if guid.len() != 38
            || !guid.starts_with('{')
            || !guid.ends_with('}')
            || !guid.as_bytes()[1..37]
                .iter()
                .all(|&b| b.is_ascii_hexdigit() || b == b'-')
        {
            return Err(CRYPT_E_ASN1_CORRUPT);
        }
        let subject = crate::misc::ole32::parse_guid_str(&guid).ok_or(CRYPT_E_ASN1_CORRUPT)?;
        let version = mi.integer()?;
        mi.finish()?;
        let (mut data, digest) = catalog_indirect(sequence(indirect)?.0)?;
        let name = reference_tag(id, digest)?;
        // The digest is a subslice of the encoded indirect value. Keep
        // its offsets so admin lookups never follow guest-writable pointers.
        let start = digest.as_ptr() as usize - indirect.as_ptr() as usize;
        let digest = start..start + digest.len();
        let mut member_der = Box::<[u8]>::from(member);
        let mut indirect_der = Box::<[u8]>::from(indirect);
        let record = Record::new(name, |tag| MemberInfo {
            size: size_of::<MemberInfo>() as u32,
            _pad_size: 0,
            tag,
            filename: 0,
            subject,
            flags: 0,
            _pad_flags: 0,
            indirect: data.as_mut_ptr() as usize,
            version,
            index: index as u32,
            reserved: 0,
            encoded_indirect: Blob::from(&mut indirect_der),
            encoded_member: Blob::from(&mut member_der),
        });
        Ok(Some(Self {
            record,
            identifier: Box::from(id),
            wire_attributes,
            filename: None,
            _indirect: data,
            indirect_der,
            digest,
            _member_der: member_der,
            attributes,
        }))
    }
}

impl Catalog {
    fn parse(bytes: &[u8]) -> Result<Self> {
        let (mut ctl, unsigned) = catalog_list(bytes)?;
        let original = ctl.0;
        if ctl.0.first() == Some(&2) {
            ctl.der_integer()?; // version
        }
        let usage = children(ctl.tagged(0x30)?, MAX_CMS_AUTH_ATTRS)?;
        if usage.iter().any(|u| u.tag != 6 || !valid_oid(u.val))
            || !usage.iter().any(|u| u.val == OID_CATALOG_LIST)
        {
            return Err(CRYPT_E_ASN1_CORRUPT);
        }
        ctl.optional(4)?; // list identifier
        if ctl.optional(2)?.is_some_and(|n| n.is_empty()) {
            return Err(CRYPT_E_ASN1_CORRUPT);
        }
        read_time(&mut ctl)?;
        if matches!(ctl.0.first(), Some(0x17 | 0x18)) {
            read_time(&mut ctl)?;
        }
        let mut algorithm = Fields(ctl.tagged(0x30)?);
        let algorithm_id = algorithm.tagged(6)?;
        if !valid_oid(algorithm_id) {
            return Err(CRYPT_E_ASN1_CORRUPT);
        }
        if !algorithm.0.is_empty() {
            algorithm.take()?; // optional algorithm parameters
        }
        algorithm.finish()?;
        let version = encode::version(algorithm_id);
        let header = original[..original.len() - ctl.0.len()].to_vec();
        let mut extra_extensions = Vec::new();
        // Native enumeration walks the encoded trustedSubjects in reverse.
        let rows = children(ctl.optional(0x30)?.unwrap_or_default(), MAX_CTL_SUBJECTS)?;
        let members = rows
            .into_iter()
            .rev()
            .enumerate()
            .map(|(i, row)| Member::parse(row.raw, i))
            .collect::<Result<_>>()?;
        let mut attributes = Vec::new();
        if let Some(extensions) = ctl.optional(0xa0)? {
            for ext in children(sequence(extensions)?.0, MAX_CMS_AUTH_ATTRS)? {
                let mut fields = sequence(ext.raw)?;
                let oid = fields.tagged(6)?;
                if !valid_oid(oid) || fields.optional(1)?.is_some_and(|flag| flag.len() != 1) {
                    return Err(CRYPT_E_ASN1_CORRUPT);
                }
                let encoded = fields.tagged(4)?;
                fields.finish()?;
                if oid == OID_NAME_VALUE {
                    attributes.push(Attribute::parse(encoded)?);
                } else {
                    extra_extensions.extend_from_slice(ext.raw);
                }
            }
        }
        ctl.finish()?;
        Ok(Self {
            header,
            version,
            unsigned,
            extra_extensions,
            backing: None,
            members,
            attributes,
        })
    }

    fn has_digest(&self, hash: &[u8]) -> bool {
        self.members
            .iter()
            .flatten()
            .any(|member| &member.indirect_der[member.digest.clone()] == hash)
    }

    fn attributes(&self, owner: Option<*mut c_void>) -> Result<&[Attribute]> {
        match owner {
            None => Ok(&self.attributes),
            Some(ptr) => self
                .members
                .iter()
                .flatten()
                .find(|m| m.record.ptr() == ptr)
                .map(|m| m.attributes.as_slice())
                .ok_or(err::ERROR_INVALID_PARAMETER),
        }
    }
}

// Resolve only ordinary files on the local guest drive. Do not expand
// environment references or permit the VFS host-root mount, devices, UNC
// paths, alternate streams or file creation through the catalog entry point.
pub(crate) fn guest_path(name: &str) -> Result<String> {
    if name.encode_utf16().count() >= 32_768 {
        return Err(err::ERROR_INVALID_NAME);
    }
    let name = name.replace('/', "\\");
    if name.is_empty()
        || name.starts_with(['\\', '~'])
        || name.contains(['%', '*', '?', '<', '>', '"', '|'])
        || name.chars().any(|c| c < ' ')
    {
        return Err(err::ERROR_INVALID_NAME);
    }
    let rest = if name
        .get(..3)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("C:\\"))
    {
        &name[3..]
    } else {
        &name
    };
    if rest.is_empty()
        || rest.contains(':')
        || rest
            .split('\\')
            .any(|part| part.trim_end_matches(' ') == "..")
    {
        return Err(err::ERROR_INVALID_NAME);
    }
    let full = crate::path::absolute(&name);
    let wide: Vec<_> = full.encode_utf16().chain([0]).collect();
    if !full
        .get(..3)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("C:\\"))
        || full[3..].contains([':', '%'])
        || wide.len() > 32_768
        || unsafe { crate::ntdll::RtlIsDosDeviceName_U(wide.as_ptr()) } != 0
    {
        return Err(err::ERROR_INVALID_NAME);
    }
    Ok(full)
}

pub(crate) fn catalog_file_attributes(handle: HANDLE) -> Result<()> {
    // Check the opened file as well as any directory listing. An entry may
    // have changed between FindFirstFile and opening the named file.
    let mut attributes = [0u8; 8]; // FILE_ATTRIBUTE_TAG_INFO
    if unsafe { file::GetFileInformationByHandleEx(handle, 9, attributes.as_mut_ptr(), 8) } == 0 {
        return Err(last_error());
    }
    let flags = u32::from_le_bytes(attributes[..4].try_into().unwrap());
    if flags & (0x10 | 0x400) != 0 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    Ok(())
}

fn read_contents(handle: HANDLE) -> Result<Vec<u8>> {
    catalog_file_attributes(handle)?;
    let mut size = 0i64;
    if unsafe { file::GetFileSizeEx(handle, &mut size) } == 0 {
        return Err(last_error());
    }
    if !(0..=MAX_CATALOG_BYTES as i64).contains(&size) {
        return Err(CRYPT_E_ASN1_LARGE);
    }
    if size == 0 {
        return Ok(Vec::new());
    }
    let mut bytes = vec![0u8; size as usize];
    let mut read = 0;
    if unsafe {
        file::ReadFile(
            handle,
            bytes.as_mut_ptr().cast(),
            size as u32,
            &mut read,
            null_mut(),
        )
    } == 0
    {
        return Err(last_error());
    }
    if read != size as u32 {
        return Err(err::ERROR_HANDLE_EOF);
    }
    Ok(bytes)
}

pub(super) fn read_catalog(name: &str) -> Result<Vec<u8>> {
    const OPEN_EXISTING: u32 = 3;
    let handle = file::create_file(&guest_path(name)?, GENERIC_READ, OPEN_EXISTING, 0)?;
    let result = read_contents(handle);
    crate::handles::close(handle);
    result
}

pub(super) fn contains_digest(name: &str, hash: &[u8]) -> Result<bool> {
    Ok(Catalog::parse(&read_catalog(name)?)?.has_digest(hash))
}

pub(crate) fn catalog_format(bytes: &[u8]) -> Result<bool> {
    if bytes.len() < 4 {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    if bytes.starts_with(b"MZ") || bytes.starts_with(b"MSCF") {
        return Ok(false);
    }
    // A generic ASN.1 sequence also describes certificates and many other
    // file types. Require the catalog content OID and its list structure.
    Catalog::parse(bytes)
        .map(|_| true)
        .map_err(|_| super::TRUST_E_SUBJECT_FORM_UNKNOWN as u32)
}

pub unsafe extern "win64" fn IsCatalogFile(handle: HANDLE, name: *const u16) -> i32 {
    // Resolve the subject with the same positional reads and file-handle
    // precedence as CryptSIPRetrieveSubjectGuid. Never move the file cursor.
    match crate::misc::crypt32::sip_is_catalog(handle, name) {
        Ok(is_catalog) => {
            set_last_error(err::ERROR_SUCCESS);
            i32::from(is_catalog)
        }
        Err(error) => {
            set_last_error(error);
            0
        }
    }
}

pub unsafe extern "win64" fn CryptCATOpen(
    name: *const u16,
    flags: u32,
    provider: usize,
    version: u32,
    encoding: u32,
) -> HANDLE {
    match store::open(name, flags, provider, version, encoding) {
        Ok(catalog) => {
            let handle = CATALOGS.insert(catalog);
            set_last_error(err::ERROR_SUCCESS);
            handle as HANDLE
        }
        Err(error) => {
            set_last_error(error);
            INVALID_HANDLE_VALUE
        }
    }
}

pub unsafe extern "win64" fn CryptCATClose(handle: HANDLE) -> i32 {
    if CATALOGS.remove(handle as usize).is_some() {
        1
    } else {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        0
    }
}

fn query(handle: HANDLE, f: impl FnOnce(&Catalog) -> Result<*mut c_void>) -> *mut c_void {
    match CATALOGS
        .with(handle as usize, f)
        .unwrap_or(Err(err::ERROR_INVALID_PARAMETER))
    {
        Ok(ptr) => ptr,
        Err(error) => {
            set_last_error(error);
            null_mut()
        }
    }
}

unsafe fn lookup(
    handle: HANDLE,
    tag: *const u16,
    f: impl FnOnce(&Catalog, &str) -> Result<*mut c_void>,
) -> *mut c_void {
    if tag.is_null() || !CATALOGS.contains(handle as usize) {
        set_last_error(err::ERROR_INVALID_PARAMETER);
        return null_mut();
    }
    // The name may point into another record. Read it before taking the
    // handle table lock. No guest-supplied member or cursor is dereferenced.
    match guest_wide_string(tag) {
        Ok(name) => query(handle, |c| f(c, &name)),
        Err(error) => {
            set_last_error(error);
            null_mut()
        }
    }
}

fn next_index<T>(
    items: &[T],
    previous: *mut c_void,
    address: impl Fn(&T) -> *mut c_void,
) -> Result<usize> {
    if previous.is_null() {
        return Ok(0);
    }
    items
        .iter()
        .position(|item| address(item) == previous)
        .map(|index| index + 1)
        .ok_or(err::ERROR_INVALID_PARAMETER)
}

pub unsafe extern "win64" fn CryptCATEnumerateMember(
    handle: HANDLE,
    previous: *mut c_void,
) -> *mut c_void {
    query(handle, |c| {
        let index = next_index(&c.members, previous, |slot| {
            slot.as_ref().map_or(null_mut(), |m| m.record.ptr())
        })?;
        c.members
            .get(index)
            .ok_or(err::ERROR_INVALID_PARAMETER)?
            .as_ref()
            .map(|m| m.record.ptr())
            .ok_or(CRYPT_E_ATTRIBUTES_MISSING)
    })
}

pub unsafe extern "win64" fn CryptCATGetMemberInfo(handle: HANDLE, tag: *const u16) -> *mut c_void {
    lookup(handle, tag, |c, name| {
        c.members
            .iter()
            .flatten()
            .find(|m| m.record.name.eq_ignore_ascii_case(name))
            .map(|m| m.record.ptr())
            .ok_or(CRYPT_E_NOT_FOUND)
    })
}

fn next_attribute(
    handle: HANDLE,
    member: Option<*mut c_void>,
    previous: *mut c_void,
) -> *mut c_void {
    query(handle, |c| {
        let attributes = c.attributes(member)?;
        let index = next_index(attributes, previous, |a| a.record.ptr())?;
        attributes
            .get(index)
            .map(|a| a.record.ptr())
            .ok_or(CRYPT_E_NOT_FOUND)
    })
}

unsafe fn get_attribute(
    handle: HANDLE,
    member: Option<*mut c_void>,
    tag: *const u16,
) -> *mut c_void {
    lookup(handle, tag, |c, name| {
        c.attributes(member)?
            .iter()
            .find(|a| a.record.name.eq_ignore_ascii_case(name))
            .map(|a| a.record.ptr())
            .ok_or(CRYPT_E_NOT_FOUND)
    })
}

pub unsafe extern "win64" fn CryptCATEnumerateAttr(
    handle: HANDLE,
    member: *mut c_void,
    previous: *mut c_void,
) -> *mut c_void {
    next_attribute(handle, Some(member), previous)
}

pub unsafe extern "win64" fn CryptCATEnumerateCatAttr(
    handle: HANDLE,
    previous: *mut c_void,
) -> *mut c_void {
    next_attribute(handle, None, previous)
}

pub unsafe extern "win64" fn CryptCATGetAttrInfo(
    handle: HANDLE,
    member: *mut c_void,
    tag: *const u16,
) -> *mut c_void {
    get_attribute(handle, Some(member), tag)
}

pub unsafe extern "win64" fn CryptCATGetCatAttrInfo(
    handle: HANDLE,
    tag: *const u16,
) -> *mut c_void {
    get_attribute(handle, None, tag)
}

#[cfg(test)]
mod tests;
