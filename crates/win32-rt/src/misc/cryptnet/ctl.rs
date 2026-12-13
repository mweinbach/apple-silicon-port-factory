//! Local CertDllVerifyCTLUsage provider. Its ABI is the one specified for
//! CertVerifyCTLUsage by the Windows SDK wincrypt.h and Microsoft Learn.
//! Wine 12.0-rc2 include/wincrypt.h, copyright 2002 Travis Michielsen,
//! 2004-2005 Juan Lang, 2007 Vijay Kiran Kamuju, LGPL-2.1-or-later.
//!
//! Only caller-supplied and read-only guest stores are inspected. No URL
//! retrieval, CTL replacement, key container or host store mutation.

use super::{crypt32, now_filetime};
use crate::misc::wintrust::{
    ctl::{self, Query, Subject, NOT_IN_CTL, NO_CHECK, NO_SIGNER, OFFLINE},
    guest::{Guest, Result, INVALID},
};
use crate::teb::set_last_error;
use std::ffi::c_void;
use std::ptr::null_mut;

const ENCODING: u32 = 0x10001;
const TRUSTED_SIGNERS: u32 = 2;
const NO_TIME_CHECK: u32 = 4;
const ALLOW_MORE: u32 = 8;
// CTL_VERIFY_USAGE_STATUS ends at DWORD dwSignerIndex (offset 40),
// followed by four bytes of Win64 padding. CTL_VERIFY_USAGE_PARA is 56.
const STATUS_SIZE: usize = 48;
const MAX_CTLS: usize = 4096;
const MAX_BYTES: usize = 16 * 1024 * 1024;

unsafe fn oid(p: Guest) -> Result<String> {
    let text = p.ascii(256)?;
    let mut parts = text.split('.');
    let part = |s: &str| -> Result<u32> {
        if s.is_empty()
            || s.len() > 1 && s.starts_with('0')
            || !s.bytes().all(|c| c.is_ascii_digit())
        {
            return Err(INVALID);
        }
        s.parse().map_err(|_| INVALID)
    };
    let a = part(parts.next().ok_or(INVALID)?)?;
    let b = part(parts.next().ok_or(INVALID)?)?;
    if a > 2 || a < 2 && b > 39 {
        return Err(INVALID);
    }
    for value in parts {
        part(value)?;
    }
    Ok(text)
}

unsafe fn subject(kind: u32, data: Guest) -> Result<Subject> {
    match kind {
        1 => {
            // CTL_ANY_SUBJECT_INFO. Algorithm parameters must be absent
            // or ASN.1 NULL, since only the OID is used in matching.
            let algorithm = oid(data.pointer(0)?)?;
            match data.u32(8)? {
                0 => (),
                2 if data.pointer(16)?.read::<2>(0)? == [5, 0] => (),
                _ => return Err(NO_CHECK),
            }
            let count = data.u32(24)? as usize;
            if count == 0 {
                return Err(INVALID);
            }
            let id = data.pointer(32)?.bytes(count, 64 * 1024)?;
            Ok(Subject::Identifier(algorithm, id))
        }
        2 if data.u32(0)? & 0xffff == 1 => {
            let bytes = data
                .pointer(8)?
                .bytes(data.u32(16)? as usize, 4 * 1024 * 1024)?;
            Subject::certificate(bytes).map_err(|_| NO_CHECK)
        }
        _ => Err(INVALID),
    }
}

unsafe fn stores(params: Guest, offset: usize) -> Result<Vec<Guest>> {
    let count = params.u32(offset)? as usize;
    if count > 64 {
        return Err(INVALID);
    }
    let base = params.pointer(offset + 8)?;
    let mut stores = Vec::with_capacity(count);
    for i in 0..count {
        let store = base.pointer(i * 8)?;
        if store.0 == 0 || store.0 == usize::MAX {
            return Err(INVALID);
        }
        stores.push(store);
    }
    Ok(stores)
}

struct Search {
    query: Query,
    ctls: Vec<Guest>,
    signers: Option<Vec<Guest>>,
}

impl Search {
    unsafe fn read(
        encoding: u32,
        kind: u32,
        object: Guest,
        usage: Guest,
        flags: u32,
        params: Guest,
    ) -> Result<Self> {
        if !matches!(encoding, 1 | ENCODING) || flags & !15 != 0 {
            return Err(INVALID);
        }
        // This provider has no mode for skipping CTL validity checks.
        if flags & NO_TIME_CHECK != 0 {
            return Err(NO_CHECK);
        }
        let mut query = Query {
            subject: subject(kind, object)?,
            usages: Default::default(),
            more: flags & ALLOW_MORE != 0,
            list: None,
            now: now_filetime(),
        };
        let count = usage.u32(0)? as usize;
        if count > 64 {
            return Err(INVALID);
        }
        let ids = usage.pointer(8)?;
        for i in 0..count {
            query.usages.insert(oid(ids.pointer(8 * i)?)?);
        }
        let mut ctls = Vec::new();
        let mut signers = Vec::new();
        if params.0 != 0 {
            if params.u32(0)? != 56 {
                return Err(INVALID);
            }
            query.list = match params.u32(8)? {
                0 => None,
                u32::MAX => Some(Vec::new()),
                len => Some(params.pointer(16)?.bytes(len as usize, 64 * 1024)?),
            };
            ctls = stores(params, 24)?;
            signers = stores(params, 40)?;
        }
        let signers = (flags & TRUSTED_SIGNERS != 0).then_some(signers);
        Ok(Self {
            query,
            ctls,
            signers,
        })
    }
}

struct Verified {
    encoded: Vec<u8>,
    matched: ctl::Match,
}

struct Cursor(*mut c_void);
impl Drop for Cursor {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                crypt32::CertFreeCTLContext(self.0);
            }
        }
    }
}

struct DefaultStore(*mut c_void);
impl Drop for DefaultStore {
    fn drop(&mut self) {
        if !self.0.is_null() {
            unsafe {
                crypt32::CertCloseStore(self.0, 0);
            }
        }
    }
}

impl Search {
    unsafe fn find(mut self) -> Result<Verified> {
        let mut default = DefaultStore(null_mut());
        if self.ctls.is_empty() {
            let name = crate::strings::to_wide_z("Trust");
            default.0 =
                crypt32::CertOpenStore(10 as *const u8, 0, 0, 0x1c000, name.as_ptr().cast());
            if default.0.is_null() {
                return Err(NOT_IN_CTL);
            }
            self.ctls.push(Guest::new(default.0));
        }
        let mut failure = NOT_IN_CTL;
        let mut left = MAX_CTLS;
        let mut budget = MAX_BYTES * 4;
        for store in self.ctls {
            let mut previous = Cursor(null_mut());
            loop {
                // CertEnumCTLsInStore releases the previous enumeration result.
                previous.0 = crypt32::CertEnumCTLsInStore(store.ptr(), previous.0);
                if previous.0.is_null() {
                    break;
                }
                left = left.checked_sub(1).ok_or(NO_CHECK)?;
                let context = Guest::new(previous.0);
                let size = context.u32(16)? as usize;
                budget = budget.checked_sub(size).ok_or(NO_CHECK)?;
                let encoded = context.pointer(8)?.bytes(size, MAX_BYTES)?;
                match ctl::verify(&encoded, &self.query, self.signers.as_deref()) {
                    Ok(matched) => return Ok(Verified { encoded, matched }),
                    Err(NOT_IN_CTL) => (),
                    Err(NO_SIGNER) => failure = NO_SIGNER,
                    Err(OFFLINE) if failure != NO_SIGNER => failure = OFFLINE,
                    Err(_) if failure == NOT_IN_CTL => failure = NO_CHECK,
                    Err(_) => (),
                }
            }
        }
        Err(failure)
    }
}

struct Output {
    status: Guest,
    list: Guest,
    signer: Guest,
}

impl Output {
    unsafe fn new(status: Guest) -> Result<Self> {
        if status.u32(0)? as usize != STATUS_SIZE {
            return Err(INVALID);
        }
        status.span(STATUS_SIZE, true)?;
        let list = status.pointer(16)?;
        let signer = status.pointer(32)?;
        for addr in [list, signer] {
            if addr.0 != 0 {
                addr.span(8, true)?;
                if addr.0 < status.0.saturating_add(STATUS_SIZE)
                    && status.0 < addr.0.saturating_add(8)
                {
                    return Err(INVALID);
                }
            }
        }
        if list.0 != 0 && signer.0 != 0 && list.0.abs_diff(signer.0) < 8 {
            return Err(INVALID);
        }
        Ok(Self {
            status,
            list,
            signer,
        })
    }

    unsafe fn publish(&self, value: Verified) -> Result<()> {
        // Recreate the contexts from exactly the bytes that were authenticated,
        // not the caller-writable CTL_INFO and certificate pointers in the store.
        let mut context = Cursor(null_mut());
        if self.list.0 != 0 {
            context.0 = crypt32::CertCreateCTLContext(
                ENCODING,
                value.encoded.as_ptr(),
                value.encoded.len() as u32,
            );
            if context.0.is_null() {
                return Err(NO_CHECK);
            }
        }
        let mut signer = null_mut();
        if self.signer.0 != 0 {
            let der = value.matched.signer;
            signer = crypt32::CertCreateCertificateContext(1, der.as_ptr(), der.len() as u32);
            if signer.is_null() {
                return Err(NO_CHECK);
            }
        }
        let publish = (|| -> Result<()> {
            self.status.put_u32(4, 0)?;
            self.status.put_u32(8, 0)?;
            self.status.put_u32(24, value.matched.index)?;
            self.status.put_u32(40, 0)?;
            if !context.0.is_null() {
                self.list.put_ptr(0, Guest::new(context.0))?;
                context.0 = null_mut();
            }
            if !signer.is_null() {
                self.signer.put_ptr(0, Guest::new(signer))?;
            }
            Ok(())
        })();
        if publish.is_err() && !signer.is_null() {
            crypt32::CertFreeCertificateContext(signer);
        }
        publish
    }
}

pub unsafe extern "win64" fn CertDllVerifyCTLUsage(
    encoding: u32,
    kind: u32,
    object: *const c_void,
    usage: *const c_void,
    flags: u32,
    params: *const c_void,
    status: *mut c_void,
) -> i32 {
    let Ok(output) = Output::new(Guest::new(status)) else {
        set_last_error(INVALID);
        return 0;
    };
    let result = Search::read(
        encoding,
        kind,
        Guest::new(object),
        Guest::new(usage),
        flags,
        Guest::new(params),
    )
    .and_then(|search| search.find())
    .and_then(|found| output.publish(found));
    match result {
        Ok(()) => {
            set_last_error(0);
            1
        }
        Err(code) => {
            let _ = output.status.put_u32(4, code);
            set_last_error(code);
            0
        }
    }
}

#[cfg(test)]
mod tests;
