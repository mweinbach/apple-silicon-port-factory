//! WTD_STATEACTION_VERIFY lifetime. Retain the actual chain evaluated by
//! Crypt32, including its errors. The list of certificates embedded in
//! SignedData is neither a validated chain nor a set of trusted roots.

use super::guest::{Guest, Result};
use super::*;
use crate::handles::HandleTable;
use crate::misc::crypt32;
use std::mem::offset_of;
use std::ptr::{null, null_mut};

static STATES: HandleTable<State> = HandleTable::new(0x5754_5300_0000, 4);

pub(super) struct Capture {
    data: Guest,
    object: Guest,
    action: [u8; 16],
    choice: u32,
    flags: u32,
    chain: Guest,
    when: u64,
    custom: bool,
}

impl Capture {
    pub(super) fn new(
        data: *mut c_void,
        object: *const u8,
        action: [u8; 16],
        choice: u32,
        flags: u32,
    ) -> Self {
        Self {
            data: Guest::new(data),
            object: Guest::new(object),
            action,
            choice,
            flags,
            chain: Guest(0),
            when: crate::types::now_filetime(),
            custom: false,
        }
    }

    pub(super) unsafe fn retain(
        &mut self,
        chain: *const c_void,
        when: *const c_void,
        custom: bool,
    ) {
        self.chain = Guest::new(crypt32::CertDuplicateCertificateChain(chain));
        self.custom = custom;
        if !when.is_null() {
            self.when = when.cast::<u64>().read_unaligned();
        }
    }
}

impl Drop for Capture {
    fn drop(&mut self) {
        if self.chain.0 != 0 {
            unsafe { crypt32::CertFreeCertificateChain(self.chain.ptr()) };
        }
    }
}

struct Signature {
    _serial: Box<[u8]>,
    _issuer: Box<[u8]>,
    _hash_oid: Box<[u8]>,
    _encryption_oid: Box<[u8]>,
    encrypted: Box<[u8]>,
    info: Box<CmsgSignerInfo>,
    // These copies are not addressable through provider data.
    leaf_digest: Vec<u8>,
    signature_digest: Vec<u8>,
}

fn oid(mut text: String) -> Box<[u8]> {
    text.push('\0');
    text.into_bytes().into_boxed_slice()
}

impl Signature {
    fn new(leaf: VerifiedCert, signer: VerifiedSigner) -> Self {
        let leaf_digest = Digest::Sha256.hash(&leaf.raw_der);
        let signature_digest = Digest::Sha256.hash(&signer.encrypted_hash);
        let issuer = leaf.issuer_raw.into_boxed_slice();
        let mut serial = leaf.serial_val.into_boxed_slice();
        serial.reverse();
        let hash_oid = oid(signer.hash_alg_oid_str);
        let encryption_oid = oid(signer.enc_alg_oid_str);
        let encrypted = signer.encrypted_hash.into_boxed_slice();
        let blob = |bytes: &[u8]| CryptDataBlob {
            cb_data: bytes.len() as u32,
            pb_data: bytes.as_ptr(),
        };
        let algorithm = |value: &[u8]| CryptAlgId {
            psz_obj_id: value.as_ptr(),
            parameters: CryptDataBlob {
                cb_data: 0,
                pb_data: null(),
            },
        };
        let info = Box::new(CmsgSignerInfo {
            dw_version: 1,
            issuer: blob(&issuer),
            serial_number: blob(&serial),
            hash_algorithm: algorithm(&hash_oid),
            hash_encryption_algorithm: algorithm(&encryption_oid),
            encrypted_hash: blob(&encrypted),
            auth_attrs_count: 0,
            auth_attrs_ptr: null_mut(),
            unauth_attrs_count: 0,
            unauth_attrs_ptr: null_mut(),
        });
        Self {
            _issuer: issuer,
            _serial: serial,
            _hash_oid: hash_oid,
            _encryption_oid: encryption_oid,
            encrypted,
            info,
            leaf_digest,
            signature_digest,
        }
    }
}

struct State {
    source: Capture,
    result: u32,
    action: Box<[u8; 16]>,
    _untrusted_leaf: Option<OwnedCertContext>,
    certs: Box<[CryptProviderCert]>,
    signature: Signature,
    signer: Box<CryptProviderSgnr>,
    provider: Box<CryptProviderData>,
}

// Pointers in the public records refer to owned, stable allocations,
// retained Crypt32 objects, and the original caller-owned WINTRUST_DATA.
// State destruction uses only private owners, never guest-writable fields.
unsafe impl Send for State {}

fn split_time(filetime: u64) -> [u32; 2] {
    [filetime as u32, (filetime >> 32) as u32]
}

pub(super) unsafe fn publish(
    source: Capture,
    verified: VerifiedAuthenticode,
    status: i32,
) -> *mut c_void {
    let Some(leaf) = verified.certs.into_iter().next() else {
        return null_mut();
    };
    let result = status as u32;
    let mut untrusted_leaf = None;
    let certs = if source.chain.0 != 0 {
        let Ok(records) =
            provider::chain::saved_chain(source.chain, &leaf.raw_der, result, source.custom)
        else {
            return null_mut();
        };
        records
    } else {
        // An early policy error (e.g. rejected digest algorithm) may
        // precede CertGetCertificateChain. Show only the actual signer.
        if result == 0 {
            return null_mut();
        }
        let Some(cert) = build_owned_cert_context(&leaf.raw_der, null_mut()) else {
            return null_mut();
        };
        let record = CryptProviderCert {
            cb_struct: size_of::<CryptProviderCert>() as u32,
            p_cert: cert.as_ptr(),
            f_commercial: 0,
            f_trusted_root: 0,
            f_self_signed: i32::from(cert.is_self_signed()),
            f_test_cert: 0,
            dw_revoked_reason: 0,
            dw_confidence: 0,
            dw_error: result,
            p_trust_list_context: null_mut(),
            f_trust_list_signer_cert: 0,
            p_ctl_context: null_mut(),
            dw_ctl_error: 0,
            f_is_cyclic: 0,
            p_chain_element: null(),
        };
        untrusted_leaf = Some(cert);
        vec![record].into_boxed_slice()
    };
    let signature = Signature::new(leaf, verified.signer);
    let signer = Box::new(CryptProviderSgnr {
        cb_struct: size_of::<CryptProviderSgnr>() as u32,
        sft_verify_as_of: split_time(source.when),
        cs_cert_chain: certs.len() as u32,
        pas_cert_chain: certs.as_ptr(),
        dw_signer_type: 0,
        ps_signer: std::ptr::from_ref(signature.info.as_ref())
            .cast_mut()
            .cast(),
        dw_error: result,
        cs_counter_signers: 0,
        pas_counter_signers: null_mut(),
        p_chain_context: source.chain.ptr().cast(),
    });
    let action = Box::new(source.action);
    let provider = Box::new(CryptProviderData {
        cb_struct: size_of::<CryptProviderData>() as u32,
        p_wintrust_data: source.data.ptr(),
        f_opened_file: 0,
        h_wnd_parent: null_mut(),
        pg_action_id: action.as_ptr(),
        h_prov: 0,
        dw_error: result,
        dw_reg_security_settings: 0,
        dw_reg_policy_settings: 0,
        ps_pfns: null_mut(),
        cdw_trust_step_errors: 0,
        padw_trust_step_errors: null_mut(),
        ch_stores: 0,
        pah_stores: null_mut(),
        dw_encoding: X509_ASN_ENCODING | 0x0001_0000,
        h_msg: null_mut(),
        cs_signers: 1,
        pas_signers: signer.as_ref(),
        cs_prov_priv_data: 0,
        pas_prov_priv_data: null_mut(),
        dw_subject_choice: source.choice,
        p_pdsip: null_mut(),
        psz_usage_oid: null(),
        f_recall_with_state: 0,
        sft_system_time: split_time(crate::types::now_filetime()),
        psz_ctl_signer_usage_oid: null(),
        dw_prov_flags: source.flags,
        dw_final_error: result,
        p_request_usage: null_mut(),
        dw_trust_pub_settings: 0,
        dw_ui_state_flags: 0,
    });
    STATES.insert(State {
        source,
        result,
        action,
        _untrusted_leaf: untrusted_leaf,
        certs,
        signature,
        signer,
        provider,
    }) as *mut c_void
}

pub(super) fn close(handle: *mut c_void) {
    STATES.remove(handle as usize);
}

pub(super) fn provider_data(handle: *mut c_void) -> *mut c_void {
    STATES
        .with(handle as usize, |state| {
            Guest::new(state.provider.as_ref()).ptr()
        })
        .unwrap_or(null_mut())
}

pub(super) struct Proof {
    pub(super) leaf: Vec<u8>,
    pub(super) signature: Vec<u8>,
}

pub(super) unsafe fn proof(data: Guest, wtd: Guest) -> Option<Result<Proof>> {
    let id = wtd.pointer(56).ok()?;
    STATES.with(id.0, |state| {
        let source = &state.source;
        let signer = Guest::new(state.signer.as_ref());
        let certs = Guest::new(state.certs.as_ptr());
        let info = Guest::new(state.signature.info.as_ref());
        let encrypted = info.add(offset_of!(CmsgSignerInfo, encrypted_hash))?;
        let digest = &state.signature.signature_digest;
        if Guest::new(state.provider.as_ref()) != data
            || source.data != wtd
            || source.object != wtd.pointer(40)?
            || source.choice != wtd.u32(32)?
            || Guest::new(state.action.as_ptr())
                != data.pointer(offset_of!(CryptProviderData, pg_action_id))?
            || source.action != *state.action
            || data.u32(offset_of!(CryptProviderData, dw_subject_choice))? != source.choice
            || data.pointer(offset_of!(CryptProviderData, pas_signers))? != signer
            || signer.pointer(offset_of!(CryptProviderSgnr, pas_cert_chain))? != certs
            || signer.u32(offset_of!(CryptProviderSgnr, cs_cert_chain))? as usize
                != state.certs.len()
            || signer.pointer(offset_of!(CryptProviderSgnr, p_chain_context))? != source.chain
            || signer.pointer(offset_of!(CryptProviderSgnr, ps_signer))? != info
            || encrypted.pointer(8)? != Guest::new(state.signature.encrypted.as_ptr())
            || encrypted.u32(0)? as usize != state.signature.encrypted.len()
            || Digest::Sha256.hash(&state.signature.encrypted) != *digest
        {
            return Err(TRUST_E_BAD_DIGEST as u32);
        }
        if state.result != 0 {
            return Err(state.result);
        }
        Ok(Proof {
            leaf: state.signature.leaf_digest.clone(),
            signature: digest.clone(),
        })
    })
}

#[cfg(test)]
mod tests;
