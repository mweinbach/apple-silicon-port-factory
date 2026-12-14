//! Software Publisher provider callbacks. ABI and step semantics adapted from
//! Wine 12.0-rc2 dlls/wintrust/{softpub.c,wintrust_main.c,register.c} and
//! include/{wintrust,softpub}.h. Copyright 2001 Rein Klazes, 2004 Francois
//! Gouget, 2006 Mike McCormack, 2006 Paul Vriens, 2007 Juan Lang and
//! 2016 Mark Jansen. SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! A completed stage (S_OK) and a positive trust decision are distinct.
//! The final stage requires the actual object signature or certificate and
//! applies Crypt32 chain policy. No registry setting can waive those checks.

use super::guest::{boolean, Guest, Result, INVALID};
use super::{
    CertChainContext, CertChainElement, CertContext, CertInfo, CertSimpleChain, CryptProviderCert,
    CryptProviderData, CryptProviderPrivData, CryptProviderSgnr, VerifiedAuthenticode,
    CERT_E_CHAINING, MAX_CMS_CERTS, MAX_CMS_SIGNERS, TRUST_E_BAD_DIGEST, TRUST_E_NOSIGNATURE,
    TRUST_E_PROVIDER_UNKNOWN, TRUST_E_SUBJECT_FORM_UNKNOWN, WTD_CHOICE_CERT,
};
use crate::misc::{crypt32, cryptui};
use crate::teb::set_last_error;
use crate::types::{err, E_FAIL, E_INVALIDARG, S_FALSE, S_OK};
use std::collections::HashMap;
use std::ffi::c_void;
use std::mem::offset_of;
use std::ptr::{null, null_mut};
use std::sync::{Arc, LazyLock, Mutex};

pub(super) mod chain;
mod issuer;
mod messages;
mod storage;
pub use chain::{
    DriverFinalPolicy, GenericChainCertificateTrust, GenericChainFinalProv, HTTPSCertificateTrust,
    HTTPSFinalProv, SoftpubAuthenticode, SoftpubCheckCert, WintrustCertificateTrust,
};
pub use issuer::{
    FindCertsByIssuer, TrustIsCertificateSelfSigned, WTHelperCertFindIssuerCertificate,
    WTHelperCertIsSelfSigned,
};
pub(super) use messages::member_file;
pub use messages::{SoftpubLoadMessage, SoftpubLoadSignature, WTHelperCertCheckValidSignature};
pub(super) use storage::utility_functions;
pub(super) use storage::add_store as append_known_store;
use storage::{allocate, attach, cleanup, owned, Allocation, Reference};

// wintrust.h, TRUSTERROR_STEP_FINAL_*
const INIT: usize = 31;
const OBJECT: usize = 32;
const SIGNATURE: usize = 33;
const CERTIFICATE: usize = 34;
const POLICY: usize = 36;
const NO_SIGNATURE: u32 = TRUST_E_NOSIGNATURE as u32;
const NO_PROVIDER: u32 = TRUST_E_PROVIDER_UNKNOWN as u32;
const BAD_DIGEST: u32 = TRUST_E_BAD_DIGEST as u32;
const CHAINING: u32 = CERT_E_CHAINING as u32;
const PROVIDER_SIZE: usize = size_of::<CryptProviderData>();
const SIGNER_SIZE: usize = size_of::<CryptProviderSgnr>();
const CERT_SIZE: usize = size_of::<CryptProviderCert>();
const ERRORS: usize = offset_of!(CryptProviderData, padw_trust_step_errors);
const STORES: usize = offset_of!(CryptProviderData, pah_stores);
const SIGNERS: usize = offset_of!(CryptProviderData, pas_signers);
const PRIVATE: usize = offset_of!(CryptProviderData, pas_prov_priv_data);
const MSG: usize = offset_of!(CryptProviderData, h_msg);
const CERTS: usize = offset_of!(CryptProviderSgnr, pas_cert_chain);
const CHAIN: usize = offset_of!(CryptProviderSgnr, p_chain_context);
const _: () = {
    assert!(PROVIDER_SIZE == 224);
    assert!(SIGNER_SIZE == 64);
    assert!(CERT_SIZE == 88);
    assert!(ERRORS == 80 && STORES == 96 && SIGNERS == 128 && PRIVATE == 144);
    assert!(CERTS == 16 && CHAIN == 56 && MSG == 112);
};

// Use cbStruct when supplied. Wine's tests use zero-initialized provider
// records, a full-size step array, and sometimes a zero element count.
unsafe fn provider(data: Guest) -> Result<()> {
    let size = data.u32(0)? as usize;
    if size != 0 && size < PROVIDER_SIZE {
        return Err(INVALID);
    }
    data.span(PROVIDER_SIZE, false)
}

unsafe fn errors(data: Guest, step: usize) -> Result<Guest> {
    provider(data)?;
    let count = data.u32(ERRORS - 8)? as usize;
    if count != 0 && count <= step {
        return Err(INVALID);
    }
    let slots = data.pointer(ERRORS)?;
    slots.span((step + 1) * 4, true)?;
    Ok(slots)
}

unsafe fn stage(
    data: *mut c_void,
    step: usize,
    operation: impl FnOnce(Guest) -> Result<()>,
) -> i32 {
    let data = Guest::new(data);
    let Ok(slots) = errors(data, step) else {
        return S_FALSE;
    };
    match operation(data) {
        Ok(()) => S_OK,
        Err(code) => {
            // Never clear an earlier failure on retry.
            let _ = slots.put_u32(step * 4, if code == 0 { INVALID } else { code });
            S_FALSE
        }
    }
}

unsafe fn previous_errors(data: Guest, step: usize) -> Result<()> {
    let failure = data.u32(offset_of!(CryptProviderData, dw_error))?;
    if failure != 0 {
        return Err(failure);
    }
    let slots = errors(data, step)?;
    for i in 0..=step {
        let code = slots.u32(4 * i)?;
        if code != 0 {
            return Err(code);
        }
    }
    Ok(())
}

unsafe fn wintrust(data: Guest) -> Result<Guest> {
    let wtd = data.pointer(offset_of!(CryptProviderData, p_wintrust_data))?;
    let cb = wtd.u32(0)?;
    if cb != 0 && cb < 48 {
        return Err(INVALID);
    }
    wtd.span(48, false)?;
    Ok(wtd)
}

unsafe fn signer(data: Guest, index: usize) -> Result<Guest> {
    let count = data.u32(SIGNERS - 8)? as usize;
    if index >= count || count > MAX_CMS_SIGNERS {
        return Err(INVALID);
    }
    let entries = data.pointer(SIGNERS)?;
    entries.span(count * SIGNER_SIZE, false)?;
    entries.add(index * SIGNER_SIZE)
}

unsafe fn cert_der(context: Guest) -> Result<Vec<u8>> {
    if context.u32(0)? & 0xffff != 1 {
        return Err(INVALID);
    }
    let size = context.u32(offset_of!(CertContext, cb_cert_encoded))? as usize;
    if size == 0 {
        return Err(INVALID);
    }
    let encoded = context.pointer(offset_of!(CertContext, pb_cert_encoded))?;
    let der = encoded.bytes(size, 4 * 1024 * 1024)?;
    let (element, rest) = super::parse_der_elem(&der).ok_or(err::ERROR_INVALID_DATA)?;
    if !rest.is_empty() || super::parse_x509_cert(element).is_none() {
        return Err(err::ERROR_INVALID_DATA);
    }
    Ok(der)
}

unsafe fn initialize_special(data: Guest, action: [u8; 16]) -> Result<()> {
    previous_errors(data, INIT)?;
    let requested = data.pointer(offset_of!(CryptProviderData, pg_action_id))?;
    if requested.0 != 0 && requested.read::<16>(0)? != action {
        return Err(super::TRUST_E_ACTION_UNKNOWN as u32);
    }
    let wtd = wintrust(data)?;
    // The general initialization step is usable without an application-
    // specific callback block. Do not accept unsupported extended policies.
    if wtd.pointer(8)?.0 != 0 {
        return Err(NO_PROVIDER);
    }
    Ok(())
}

pub unsafe extern "win64" fn DriverInitializePolicy(data: *mut c_void) -> i32 {
    stage(data, INIT, |data| {
        initialize_special(data, super::DRIVER_ACTION_VERIFY)
    })
}

pub unsafe extern "win64" fn OfficeInitializePolicy(data: *mut c_void) -> i32 {
    stage(data, INIT, |data| {
        initialize_special(data, super::OFFICESIGN_ACTION_VERIFY)
    })
}

pub unsafe extern "win64" fn SoftpubCleanup(data: *mut c_void) -> i32 {
    let data = Guest::new(data);
    match provider(data).and_then(|_| cleanup(data)) {
        Ok(()) => S_OK,
        Err(error) => {
            set_last_error(error);
            S_FALSE
        }
    }
}

pub unsafe extern "win64" fn DriverCleanupPolicy(data: *mut c_void) -> i32 {
    SoftpubCleanup(data)
}

pub unsafe extern "win64" fn OfficeCleanupPolicy(data: *mut c_void) -> i32 {
    SoftpubCleanup(data)
}

// The test-provider diagnostic writes a bounded summary through the runtime
// logger. Do not leak certificate bytes, personal names or signing content.
pub unsafe extern "win64" fn SoftpubDumpStructure(data: *mut c_void) -> i32 {
    let data = Guest::new(data);
    let Ok((signers, stores, final_error)) = (|| -> Result<_> {
        provider(data)?;
        Ok((
            data.u32(SIGNERS - 8)?,
            data.u32(STORES - 8)?,
            data.u32(offset_of!(CryptProviderData, dw_final_error))?,
        ))
    })() else {
        return S_FALSE;
    };
    log::debug!(
        "wintrust provider: signers={signers}, stores={stores}, final_error={final_error:#010x}"
    );
    S_OK
}

pub unsafe extern "win64" fn OpenPersonalTrustDBDialog(hwnd: *mut c_void) -> i32 {
    let dialog = cryptui::CryptUiCertMgrStruct {
        dw_size: size_of::<cryptui::CryptUiCertMgrStruct>() as u32,
        hwnd_parent: hwnd,
        dw_flags: 4, // CRYPTUI_CERT_MGR_PUBLISHER_TAB
        pwsz_title: null(),
        psz_init_usage_oid: null(),
    };
    cryptui::CryptUIDlgCertMgr(std::ptr::from_ref(&dialog).cast())
}

#[cfg(test)]
mod tests;
