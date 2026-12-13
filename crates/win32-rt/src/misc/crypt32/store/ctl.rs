//! Read-only CTL subject and usage matching. Win64 CTL_INFO and CTL_ENTRY
//! follow Wine 12.0-rc2 include/wincrypt.h and the arena in decode.rs.
//! Subject search is described by Microsoft WinCrypt's CertFindSubjectInCTL,
//! CTL_ANY_SUBJECT_INFO, CTL_FIND_USAGE_PARA and CTL_FIND_SUBJECT_PARA.
//! This compares identifiers only. It performs no signature or policy check.

use super::super::{asn1, guest_readable, oid, pkcs};
use super::{
    wintrust, CertContext, CertInfo, CryptDataBlob, CtlContext, CERT_MD5_HASH_PROP_ID,
    CERT_SHA1_HASH_PROP_ID, CRYPT_E_NOT_FOUND, NTE_BAD_ALGID, STORE_STATE,
};
use crate::misc::bcrypt::Digest;
use crate::types::*;
use std::collections::HashSet;
use std::ffi::c_void;
use std::ptr::{addr_of, null_mut};

const INVALID_ARG: u32 = E_INVALIDARG as u32;
const FIND_USAGE: u32 = 3;
const FIND_SUBJECT: u32 = 4;
const SAME_USAGE: u32 = 1;
const ANY_SUBJECT: u32 = 1;
const CERT_SUBJECT: u32 = 2;

#[repr(C)]
struct Usage {
    count: u32,
    identifiers: *const *const u8,
}

#[repr(C)]
struct Entry {
    identifier: CryptDataBlob,
    attribute_count: u32,
    attributes: *mut c_void,
}

#[repr(C)]
struct Info {
    version: u32,
    usage: Usage,
    list_id: CryptDataBlob,
    sequence: CryptDataBlob,
    this_update: u64,
    next_update: u64,
    algorithm: wintrust::CryptAlgId,
    count: u32,
    entries: *mut Entry,
    extension_count: u32,
    extensions: *mut c_void,
}

#[repr(C)]
struct AnySubject {
    algorithm: wintrust::CryptAlgId,
    identifier: CryptDataBlob,
}

#[repr(C)]
struct FindSubject {
    size: u32,
    usage: *const FindUsage,
    kind: u32,
    subject: *const c_void,
}

#[repr(C)]
struct FindUsage {
    size: u32,
    usage: Usage,
    list_id: CryptDataBlob,
    signer: *const CertInfo,
}

const _: () = {
    assert!(size_of::<Info>() == 128);
    assert!(std::mem::offset_of!(Info, algorithm) == 72);
    assert!(std::mem::offset_of!(Info, count) == 96);
    assert!(std::mem::offset_of!(Info, entries) == 104);
    assert!(size_of::<Entry>() == 32);
    assert!(size_of::<AnySubject>() == 40);
    assert!(size_of::<FindUsage>() == 48);
    assert!(size_of::<FindSubject>() == 32);
};

unsafe fn blob<'a>(ptr: *const CryptDataBlob) -> Result<&'a [u8], u32> {
    asn1::read_blob_slice(ptr.cast()).ok_or(INVALID_ARG)
}

enum Subject {
    Any {
        algorithm: Vec<u8>,
        identifier: Vec<u8>,
    },
    Certificate {
        sha1: Vec<u8>,
        md5: Vec<u8>,
    },
}

impl Subject {
    unsafe fn read(kind: u32, subject: *const c_void) -> Result<Self, u32> {
        match kind {
            ANY_SUBJECT => {
                let p = subject.cast::<AnySubject>();
                if !guest_readable(p, 1) {
                    return Err(INVALID_ARG);
                }
                let algorithm = oid::text(addr_of!((*p).algorithm.psz_obj_id).read_unaligned())?;
                let identifier = blob(addr_of!((*p).identifier))?.to_vec();
                Ok(Self::Any {
                    algorithm,
                    identifier,
                })
            }
            CERT_SUBJECT => {
                let p = subject.cast::<CertContext>();
                if !guest_readable(p, 1) {
                    return Err(INVALID_ARG);
                }
                let len = addr_of!((*p).cb_cert_encoded).read_unaligned() as usize;
                let data = addr_of!((*p).pb_cert_encoded).read_unaligned();
                if len == 0 || !guest_readable(data, len) {
                    return Err(INVALID_ARG);
                }
                let der = std::slice::from_raw_parts(data, len);
                // Snapshot the public hash properties before taking the
                // store enumeration lock. Certificate contexts may supply
                // explicit property values overriding their computed hashes.
                let (sha1, md5) = {
                    let state = STORE_STATE.lock().unwrap();
                    let prop = |id| {
                        state
                            .certs
                            .get(&(subject as usize))
                            .and_then(|entry| entry.properties.get(&id))
                    };
                    (prop(CERT_SHA1_HASH_PROP_ID), prop(CERT_MD5_HASH_PROP_ID))
                };
                Ok(Self::Certificate {
                    sha1: sha1.unwrap_or_else(|| Digest::Sha1.hash(der)),
                    md5: md5.unwrap_or_else(|| Digest::Md5.hash(der)),
                })
            }
            _ => Err(INVALID_ARG),
        }
    }

    unsafe fn entry(&self, info: *const Info) -> Result<*mut c_void, u32> {
        if !guest_readable(info, 1) {
            return Err(INVALID_ARG);
        }
        let oid = oid::text(addr_of!((*info).algorithm.psz_obj_id).read_unaligned())?;
        let key = match self {
            Self::Any {
                algorithm,
                identifier,
            } if *algorithm == oid => identifier,
            Self::Any { .. } => return Err(CRYPT_E_NOT_FOUND),
            Self::Certificate { sha1, md5 } => match oid.as_slice() {
                b"1.3.14.3.2.26" => sha1,
                b"1.2.840.113549.2.5" => md5,
                _ => return Err(NTE_BAD_ALGID),
            },
        };
        let count = addr_of!((*info).count).read_unaligned() as usize;
        let entries = addr_of!((*info).entries).read_unaligned();
        if !guest_readable(entries, count) {
            return Err(INVALID_ARG);
        }
        for i in 0..count {
            let entry = entries.add(i);
            if blob(addr_of!((*entry).identifier))? == key.as_slice() {
                return Ok(entry.cast());
            }
        }
        Err(CRYPT_E_NOT_FOUND)
    }
}

pub(in super::super) unsafe fn find_subject(
    kind: u32,
    subject: *const c_void,
    ctl: *const c_void,
    flags: u32,
) -> *mut c_void {
    let search = || {
        let ctx = ctl.cast::<CtlContext>();
        if flags != 0 || !guest_readable(ctx, 1) {
            return Err(INVALID_ARG);
        }
        let info = addr_of!((*ctx).p_ctl_info).read_unaligned().cast::<Info>();
        Subject::read(kind, subject)?.entry(info)
    };
    match search() {
        Ok(entry) => entry,
        Err(error) => {
            crate::teb::set_last_error(error);
            null_mut()
        }
    }
}

enum ListId {
    Any,
    Absent,
    Bytes(Vec<u8>),
}

enum Signer {
    Any,
    Absent,
    Identity { issuer: Vec<u8>, serial: Vec<u8> },
}

fn trim_be(mut serial: &[u8]) -> &[u8] {
    while serial.len() > 1 && serial[0] == 0 {
        serial = &serial[1..];
    }
    serial
}

impl Signer {
    unsafe fn read(p: *const CertInfo) -> Result<Self, u32> {
        if p.is_null() {
            return Ok(Self::Any);
        }
        if p as usize == usize::MAX {
            return Ok(Self::Absent);
        }
        if !guest_readable(p, 1) {
            return Err(INVALID_ARG);
        }
        let issuer = blob(addr_of!((*p).issuer))?.to_vec();
        let serial = blob(addr_of!((*p).serial_number))?
            .iter()
            .rev()
            .copied()
            .collect();
        Ok(Self::Identity { issuer, serial })
    }

    fn matches(&self, encoded: &[u8]) -> bool {
        if matches!(self, Self::Any) {
            return true;
        }
        let Some(msg) = pkcs::parse_cms_content_info(encoded) else {
            return false;
        };
        match self {
            Self::Identity { issuer, serial } => msg.signers.iter().any(|signer| {
                signer.subject_key_id.is_none()
                    && signer.issuer_raw == *issuer
                    && trim_be(&signer.serial_be) == trim_be(serial)
            }),
            Self::Absent => msg.signers.is_empty(),
            Self::Any => true,
        }
    }
}

unsafe fn usages(p: *const Usage) -> Result<HashSet<Vec<u8>>, u32> {
    let count = addr_of!((*p).count).read_unaligned() as usize;
    let mut keys = HashSet::new();
    if count == 0 {
        return Ok(keys);
    }
    let ids = addr_of!((*p).identifiers).read_unaligned();
    // The CTL arena uses the same ASN.1 sibling count bound.
    if count > 4096 || !guest_readable(ids, count) {
        return Err(INVALID_ARG);
    }
    for i in 0..count {
        keys.insert(oid::text(ids.add(i).read_unaligned())?);
    }
    Ok(keys)
}

struct UsageFilter {
    same: bool,
    usages: HashSet<Vec<u8>>,
    list_id: ListId,
    signer: Signer,
}

impl UsageFilter {
    unsafe fn read(p: *const FindUsage, flags: u32) -> Result<Self, u32> {
        if !guest_readable(p, 1)
            || addr_of!((*p).size).read_unaligned() as usize != size_of::<FindUsage>()
        {
            return Err(INVALID_ARG);
        }
        let list_id = match addr_of!((*p).list_id.cb_data).read_unaligned() {
            0 => ListId::Any,
            u32::MAX => ListId::Absent,
            _ => ListId::Bytes(blob(addr_of!((*p).list_id))?.to_vec()),
        };
        Ok(Self {
            same: flags & SAME_USAGE != 0,
            usages: usages(addr_of!((*p).usage))?,
            list_id,
            signer: Signer::read(addr_of!((*p).signer).read_unaligned())?,
        })
    }

    unsafe fn matches(&self, info: *const Info, encoded: &[u8]) -> bool {
        match &self.list_id {
            ListId::Any => {}
            ListId::Absent if addr_of!((*info).list_id.cb_data).read_unaligned() == 0 => {}
            ListId::Bytes(expected)
                if blob(addr_of!((*info).list_id)).ok() == Some(expected.as_slice()) => {}
            _ => return false,
        }
        if !self.usages.is_empty() {
            let Ok(actual) = usages(addr_of!((*info).usage)) else {
                return false;
            };
            if !self.usages.is_subset(&actual) || (self.same && self.usages.len() != actual.len()) {
                return false;
            }
        }
        self.signer.matches(encoded)
    }
}

pub(super) struct Filter {
    usage: Option<UsageFilter>,
    subject: Option<Subject>,
}

impl Filter {
    pub(super) unsafe fn read(kind: u32, flags: u32, param: *const c_void) -> Result<Self, u32> {
        if flags & !SAME_USAGE != 0 {
            return Err(INVALID_ARG);
        }
        match kind {
            FIND_USAGE => Ok(Self {
                usage: Some(UsageFilter::read(param.cast(), flags)?),
                subject: None,
            }),
            FIND_SUBJECT => {
                let p = param.cast::<FindSubject>();
                if !guest_readable(p, 1)
                    || addr_of!((*p).size).read_unaligned() as usize != size_of::<FindSubject>()
                {
                    return Err(INVALID_ARG);
                }
                let filter = addr_of!((*p).usage).read_unaligned();
                let usage = if filter.is_null() {
                    None
                } else {
                    Some(UsageFilter::read(filter, flags)?)
                };
                let subject = Subject::read(
                    addr_of!((*p).kind).read_unaligned(),
                    addr_of!((*p).subject).read_unaligned(),
                )?;
                Ok(Self {
                    usage,
                    subject: Some(subject),
                })
            }
            _ => Err(INVALID_ARG),
        }
    }

    pub(super) unsafe fn matches(&self, info: *const c_void, encoded: &[u8]) -> bool {
        let info = info.cast::<Info>();
        guest_readable(info, 1)
            && self
                .usage
                .as_ref()
                .is_none_or(|filter| filter.matches(info, encoded))
            && self
                .subject
                .as_ref()
                .is_none_or(|subject| subject.entry(info).is_ok())
    }
}
