//! LDAP store callback registered by Wine 12 dlls/cryptnet/cryptnet_main.c
//! (Maarten Lankhorst 2006, Juan Lang 2007, LGPL-2.1-or-later).
//! PFN_CERT_DLL_OPEN_STORE_PROV_FUNC and CERT_LDAP_STORE_OPENED_PARA
//! follow wincrypt.h. A BASE lookup can populate a transient read-only
//! snapshot. No connection creation, credential handling, writes to a
//! directory, or promotion to a trusted store happens here.

use crate::misc::wintrust::guest::{Guest, Result, INVALID};
use crate::misc::{crypt32, wldap32};
use crate::teb::{last_error, set_last_error};
use crate::types::{err, BOOL, FALSE, LPCSTR, TRUE};
use std::ffi::c_void;
use std::ptr::null_mut;

const OPENED: u32 = 0x40000;
const READ_ONLY: u32 = 0x8000;
const OPEN_EXISTING: u32 = 0x4000;
const NO_CRYPT_RELEASE: u32 = 1;
const NO_PERSIST: u32 = 4;
const SIZE: usize = 40;
const MAX_VALUES: usize = 4096;
const MAX_BYTES: usize = 16 * 1024 * 1024;
const UNSUPPORTED: u32 = err::ERROR_NOT_SUPPORTED;
const BAD_DATA: u32 = err::ERROR_INVALID_DATA;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Kind {
    Certificate,
    Crl,
}

#[derive(Debug, PartialEq, Eq)]
struct Query {
    dn: String,
    attribute: String,
    kind: Kind,
}

fn decode(text: &str) -> Result<String> {
    let mut encoded = text.bytes();
    let mut bytes = Vec::with_capacity(text.len());
    while let Some(b) = encoded.next() {
        if b == b'%' {
            let mut hex = || {
                encoded
                    .next()
                    .and_then(|ch| (ch as char).to_digit(16))
                    .ok_or(INVALID)
            };
            bytes.push((hex()? * 16 + hex()?) as u8);
        } else {
            bytes.push(b);
        }
    }
    let value = String::from_utf8(bytes).map_err(|_| INVALID)?;
    if value.chars().any(char::is_control) {
        return Err(INVALID);
    }
    Ok(value)
}

fn query(url: &str) -> Result<Query> {
    // A hostless LDAP URL refers to the supplied directory connection.
    // Never replace the endpoint or interpret URI userinfo as credentials.
    if url.len() > 4096 || url.contains('#') {
        return Err(INVALID);
    }
    let (scheme, path) = url.split_once("://").ok_or(INVALID)?;
    if !scheme.eq_ignore_ascii_case("ldap") {
        return Err(UNSUPPORTED);
    }
    let mut parts = path.strip_prefix('/').ok_or(UNSUPPORTED)?.split('?');
    let dn = decode(parts.next().ok_or(INVALID)?)?;
    let attribute = decode(parts.next().ok_or(INVALID)?)?;
    let scope = parts.next().unwrap_or_default();
    let filter = decode(parts.next().unwrap_or_default())?;
    if dn.trim().is_empty() || !dn.contains('=') || attribute.is_empty() {
        return Err(INVALID);
    }
    if !scope.is_empty() && !scope.eq_ignore_ascii_case("base")
        || !filter.is_empty() && !filter.eq_ignore_ascii_case("(objectClass=*)")
        || parts.next().is_some()
    {
        return Err(UNSUPPORTED);
    }
    let attr = attribute.to_ascii_lowercase();
    let kind = match attr.strip_suffix(";binary").unwrap_or(&attr) {
        "cacertificate" | "usercertificate" => Kind::Certificate,
        "certificaterevocationlist" | "authorityrevocationlist" | "deltarevocationlist" => {
            Kind::Crl
        }
        _ => return Err(UNSUPPORTED),
    };
    Ok(Query {
        dn,
        attribute,
        kind,
    })
}

// CertDelete*FromStore consumes a reference. If any entry fails to
// decode, discard only the entries this invocation added. ADD_NEW never
// replaces an older context or its properties.
struct Additions {
    kind: Kind,
    entries: Vec<*mut c_void>,
    committed: bool,
}

impl Drop for Additions {
    fn drop(&mut self) {
        for context in self.entries.drain(..).rev() {
            unsafe {
                match (self.kind, self.committed) {
                    (Kind::Certificate, true) => crypt32::CertFreeCertificateContext(context),
                    (Kind::Certificate, false) => crypt32::CertDeleteCertificateFromStore(context),
                    (Kind::Crl, true) => crypt32::CertFreeCRLContext(context),
                    (Kind::Crl, false) => crypt32::CertDeleteCRLFromStore(context),
                };
            }
        }
    }
}

unsafe fn populate(store: Guest, info: Guest, kind: Kind, values: &[Vec<u8>]) -> Result<()> {
    if !crypt32::is_transient_memory_store(store.ptr()) {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    if values.len() > MAX_VALUES {
        return Err(err::ERROR_MORE_DATA);
    }
    let mut staged = Additions {
        kind,
        entries: Vec::with_capacity(values.len()),
        committed: false,
    };
    let mut remaining = MAX_BYTES;
    for value in values {
        if value.is_empty() {
            return Err(BAD_DATA);
        }
        remaining = remaining
            .checked_sub(value.len())
            .ok_or(err::ERROR_MORE_DATA)?;
        let mut context = null_mut();
        let added = match kind {
            Kind::Certificate => crypt32::CertAddEncodedCertificateToStore(
                store.ptr(),
                1,
                value.as_ptr(),
                value.len() as u32,
                1,
                &mut context,
            ),
            Kind::Crl => crypt32::CertAddEncodedCRLToStore(
                store.ptr(),
                1,
                value.as_ptr(),
                value.len() as u32,
                1,
                &mut context,
            ),
        };
        if added == 0 || context.is_null() {
            return Err(match last_error() {
                0 => BAD_DATA,
                error => error,
            });
        }
        staged.entries.push(context);
    }
    info.put_u32(24, NO_PERSIST)?;
    staged.committed = true;
    Ok(())
}

unsafe fn snapshot(
    provider: Guest,
    flags: u32,
    params: Guest,
    store: Guest,
    info: Guest,
    lookup: impl FnOnce(usize, &str, &[&str]) -> Result<Vec<(String, Vec<Vec<u8>>)>>,
) -> Result<()> {
    if provider.0 != 16
        && (provider.0 <= 0xffff || !provider.ascii(16)?.eq_ignore_ascii_case("ldap"))
    {
        return Err(INVALID);
    }
    if params.0 == 0 || info.u32(0)? < SIZE as u32 {
        return Err(INVALID);
    }
    info.span(SIZE, true)?;
    if info.u32(4)? != 0
        || info.pointer(8)?.0 != 0
        || info.pointer(16)?.0 != 0
        || info.u32(24)? != 0
        || info.pointer(32)?.0 != 0
    {
        return Err(INVALID);
    }
    if flags & (OPENED | READ_ONLY) != OPENED | READ_ONLY
        || flags & !(OPENED | READ_ONLY | OPEN_EXISTING | NO_CRYPT_RELEASE) != 0
    {
        return Err(UNSUPPORTED);
    }
    let ld = params.pointer(0)?;
    if ld.0 == 0 || !crypt32::is_transient_memory_store(store.ptr()) {
        return Err(err::ERROR_INVALID_HANDLE);
    }
    let request = query(&params.pointer(8)?.wide()?)?;
    let mut attrs = lookup(ld.0, &request.dn, &[request.attribute.as_str()])
        .map_err(|status| wldap32::LdapMapErrorToWin32(status))?;
    let values = match attrs.pop() {
        Some((name, values))
            if attrs.is_empty() && name.eq_ignore_ascii_case(&request.attribute) =>
        {
            values
        }
        None => Vec::new(), // Existing object with no value for this attribute.
        _ => return Err(BAD_DATA),
    };
    populate(store, info, request.kind, &values)
}

pub unsafe extern "win64" fn LdapProvOpenStore(
    provider: LPCSTR,
    encoding: u32,
    crypt_provider: usize,
    flags: u32,
    params: *const c_void,
    store: *mut c_void,
    info: *mut c_void,
) -> BOOL {
    let saved = last_error();
    let result = if encoding != 0 {
        Err(INVALID)
    } else if crypt_provider != 0 {
        Err(UNSUPPORTED)
    } else {
        snapshot(
            Guest::new(provider),
            flags,
            Guest::new(params),
            Guest::new(store),
            Guest::new(info),
            wldap32::connected_certificate_values,
        )
    };
    match result {
        Ok(()) => {
            set_last_error(saved);
            TRUE
        }
        Err(code) => {
            set_last_error(code);
            FALSE
        }
    }
}

#[cfg(test)]
mod tests;
