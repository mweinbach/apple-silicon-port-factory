//! Selection of base and delta CRLs. The time check and previous-context
//! behavior follow Wine 12.0-rc2 dlls/crypt32/{crl.c,tests/crl.c},
//! Copyright 2005-2006 Juan Lang, LGPL-2.1-or-later. Win32
//! CertFindCRLInStore and CertGetCRLFromStore also distinguish the delta
//! indicator and compare the scope extensions for CRL_FIND_EXISTING.

use super::*;
use std::ptr::{addr_of, null, null_mut};

const FIND_DELTA: u32 = 4;
const FIND_BASE: u32 = 8;
const CHECK_SIGNATURE: u32 = 1;
const CHECK_TIME: u32 = 2;
const GET_BASE: u32 = 0x100;
const GET_DELTA: u32 = 0x200;

#[derive(PartialEq, Eq, Hash)]
pub(in super::super) struct Scope {
    delta: bool,
    authority: Option<Vec<u8>>,
    legacy_authority: Option<Vec<u8>>,
    distribution: Option<Vec<u8>>,
}

impl Scope {
    // The caller has just decoded the CRL_INFO into an owned arena and
    // has not yet exposed it to the guest. Copy extension values so edits
    // to a public CRL_CONTEXT never change a subsequent store match.
    pub(super) unsafe fn snapshot(info: *const CrlInfo) -> Self {
        let count = addr_of!((*info).extension_count).read_unaligned();
        let array = addr_of!((*info).extensions).read_unaligned();
        let find = |oid: &[u8]| asn1::cert_find_extension_impl(oid.as_ptr(), count, array);
        let copy = |oid: &[u8]| {
            let item = find(oid);
            if item.is_null() {
                return None;
            }
            // CERT_EXTENSION.Value is a CRYPT_DATA_BLOB at offset 16.
            asn1::read_blob_slice(item.byte_add(16)).map(<[u8]>::to_vec)
        };
        Self {
            delta: !find(b"2.5.29.27\0").is_null(),
            authority: copy(b"2.5.29.35\0"),
            legacy_authority: copy(b"2.5.29.1\0"),
            distribution: copy(b"2.5.29.28\0"),
        }
    }

    pub(super) fn selected(&self, flags: u32) -> bool {
        match flags & (FIND_BASE | FIND_DELTA) {
            FIND_BASE => !self.delta,
            FIND_DELTA => self.delta,
            _ => true,
        }
    }
}

pub(super) struct Filter {
    name: Option<Vec<u8>>,
    secondary: Option<Vec<u8>>,
    flags: u32,
}

unsafe fn name(context: *const c_void, subject: bool) -> Result<Option<Vec<u8>>, u32> {
    if context.is_null() {
        return Ok(None);
    }
    let info = cert_info(context)?;
    let field = if subject {
        addr_of!((*info).subject)
    } else {
        addr_of!((*info).issuer)
    };
    let bytes = asn1::read_blob_slice(field.cast()).ok_or(err::ERROR_INVALID_PARAMETER)?;
    Ok(Some(bytes.to_vec()))
}

impl Filter {
    pub(super) unsafe fn read(ty: u32, flags: u32, param: *const c_void) -> Result<Self, u32> {
        if flags & !(FIND_BASE | FIND_DELTA) != 0 || (ty == 3 && flags != 0) {
            // An issuer match is insufficient when signature or AKI validation
            // is requested. The supported filters only select a CRL class.
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        if ty == 1 {
            return Ok(Self {
                name: name(param, true)?,
                secondary: None,
                flags,
            });
        }
        // CRL_FIND_ISSUED_FOR_PARA contains two certificate pointers. A
        // cross-certificate can require the issuer's own issuer as a fallback.
        let pair = param.cast::<*const c_void>();
        if !guest_readable(pair, 2) {
            return Err(err::ERROR_INVALID_PARAMETER);
        }
        let subject = name(pair.read_unaligned(), false)?;
        let mut secondary = name(pair.add(1).read_unaligned(), false)?;
        let first = subject
            .or_else(|| secondary.take())
            .ok_or(err::ERROR_INVALID_PARAMETER)?;
        Ok(Self {
            secondary: secondary.filter(|other| *other != first),
            name: Some(first),
            flags,
        })
    }

    pub(super) fn matches(&self, issuer: &[u8], scope: &Scope) -> bool {
        scope.selected(self.flags) && self.name.as_deref().is_none_or(|name| name == issuer)
    }

    pub(super) fn fallback(&mut self) -> bool {
        if let Some(name) = self.secondary.take() {
            self.name = Some(name);
            true
        } else {
            false
        }
    }
}

fn fail(previous: *const c_void, error: u32) -> *mut c_void {
    if !previous.is_null() {
        free(Kind::Crl, previous.cast_mut());
    }
    crate::teb::set_last_error(error);
    null_mut()
}

pub(in crate::misc::crypt32) unsafe fn get(
    store: *mut c_void,
    issuer: *const c_void,
    previous: *const c_void,
    flags: *mut u32,
) -> *mut c_void {
    if !guest_readable(flags, 1) || !guest_writable(flags, 1) {
        return fail(previous, E_INVALIDARG as u32);
    }
    let requested = flags.read_unaligned();
    if requested & !(GET_BASE | GET_DELTA | CHECK_TIME | CHECK_SIGNATURE) != 0 {
        return fail(previous, E_INVALIDARG as u32);
    }
    // This lookup deliberately makes no signature or revocation decision.
    if requested & CHECK_SIGNATURE != 0 {
        return fail(previous, err::ERROR_NOT_SUPPORTED);
    }
    if !previous.is_null() {
        let same_store = {
            let state = STORE_STATE.lock().unwrap();
            store_handles(&state, store as usize)
                .is_ok_and(|handles| handles.contains(&(previous as usize)))
        };
        if !same_store {
            return fail(previous, E_INVALIDARG as u32);
        }
    }
    let choose = match requested & (GET_BASE | GET_DELTA) {
        GET_BASE => FIND_BASE,
        GET_DELTA => FIND_DELTA,
        _ => 0,
    };
    let result = find(Kind::Crl, store, choose, 1, issuer, previous);
    if result.is_null() {
        return result;
    }
    let data = match lookup(Kind::Crl, result) {
        Ok(data) => data,
        Err(error) => return fail(result, error),
    };
    let Payload::Crl { scope, .. } = &data.payload else {
        return fail(result, err::ERROR_INVALID_HANDLE);
    };
    let mut remaining = requested & !(if scope.delta { GET_DELTA } else { GET_BASE });
    let info = data.info as *const c_void;
    if requested & CHECK_TIME != 0
        && guest_readable(info.cast::<u8>(), 64)
        && crate::misc::crypt32::CertVerifyCRLTimeValidity(null(), info) == 0
    {
        remaining &= !CHECK_TIME;
    }
    flags.write_unaligned(remaining);
    result
}

// CertIsValidCRLForCertificate is a distribution-point selector, as in
// Wine 12.0-rc2 dlls/crypt32/crl.c:775. No serial number, issuer identity,
// signature, trust setting or revocation status enters the comparison.
unsafe fn compare_points(cert: *const c_void, crl: *const c_void) -> Result<bool, u32> {
    use crate::misc::crypt32::distribution;

    if !guest_readable(crl.cast::<CrlContext>(), 1) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let info = addr_of!((*crl.cast::<CrlContext>()).p_crl_info)
        .read_unaligned()
        .cast::<CrlInfo>();
    if !guest_readable(info, 1) {
        return Err(err::ERROR_INVALID_PARAMETER);
    }
    let cert_header = if cert.is_null() {
        None
    } else {
        Some(cert_info(cert)?)
    };
    let present = distribution::extension(
        addr_of!((*info).extension_count).read_unaligned(),
        addr_of!((*info).extensions).read_unaligned(),
        b"2.5.29.28",
    )?;
    let Some(bytes) = present else {
        // An absent IDP imposes no distribution-point restriction.
        return Ok(true);
    };
    let issuing = distribution::issuing(bytes)?;
    let Some(cert_header) = cert_header else {
        issuing.check_supported()?;
        return Ok(true);
    };
    let count = addr_of!((*cert_header).c_extension).read_unaligned();
    if count != 0 {
        let points = distribution::extension(
            count,
            addr_of!((*cert_header).rg_extension).read_unaligned(),
            b"2.5.29.31",
        )?;
        return issuing.matches(points.ok_or(CRYPT_E_NO_MATCH)?);
    }
    // The runtime's certificate store snapshots the complete public DER.
    let state = STORE_STATE.lock().unwrap();
    let entry = state.certs.get(&(cert as usize)).ok_or(CRYPT_E_NO_MATCH)?;
    let points = distribution::certificate_points(entry.owned.raw_der())?;
    issuing.matches(points.ok_or(CRYPT_E_NO_MATCH)?)
}

pub(in crate::misc::crypt32) unsafe fn compatible(
    cert: *const c_void,
    crl: *const c_void,
    flags: u32,
    reserved: *const c_void,
) -> BOOL {
    if flags != 0 || !reserved.is_null() {
        return crypt_error(E_INVALIDARG as u32);
    }
    match compare_points(cert, crl) {
        Ok(true) => TRUE,
        Ok(false) => crypt_error(CRYPT_E_NO_MATCH),
        Err(code) => crypt_error(code),
    }
}
