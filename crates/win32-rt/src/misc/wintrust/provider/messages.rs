//! Object and signer stages, adapted from Wine 12.0-rc2
//! dlls/wintrust/softpub.c, Copyright 2007 Juan Lang and 2016 Mark Jansen.
//! SPDX-License-Identifier: LGPL-2.1-or-later
//!
//! Reuse WinVerifyTrust's cryptographic verifiers. Never infer signature
//! validity from a non-null message handle, a signer count, or confidence
//! flags in caller-writable memory.

use super::super::{
    admin, catalog_file_attributes, catalog_guest_path, extract_pe_authenticode_layout,
    parse_der_elem, verify_ctl_membership, verify_pe_authenticode, verify_standalone_pkcs7,
    CmsgSignerInfo, Digest, OID_CTL, WTD_CHOICE_BLOB, WTD_CHOICE_CATALOG, WTD_CHOICE_FILE,
};
use super::*;
use crate::kernel32::file;
use std::os::unix::fs::FileExt;

const PKCS7: u32 = 0x10001;
const MAX_IMAGE: usize = 256 * 1024 * 1024;
const MAX_MESSAGE: usize = 16 * 1024 * 1024;
const PE_SUBJECT: [u8; 16] = [
    0xb8, 0xaa, 0x89, 0xc6, 0x78, 0x8e, 0xd0, 0x11, 0x8c, 0x47, 0, 0xc0, 0x4f, 0xc2, 0x95, 0xee,
];

struct Signed {
    verified: VerifiedAuthenticode,
    encoded: Vec<u8>,
}

struct Loaded {
    message: Guest,
    signed: Arc<Signed>,
    // Snapshot the self-contained CMSG_SIGNER_INFO allocation, including
    // pointer fields, to detect a changed signer before a policy call.
    signer: Option<(Guest, Vec<u8>)>,
}

static MESSAGES: LazyLock<Mutex<HashMap<usize, Loaded>>> =
    LazyLock::new(|| Mutex::new(HashMap::new()));

unsafe fn file_bytes(handle: Guest, name: Guest, limit: usize, pe: bool) -> Result<Vec<u8>> {
    let opened = matches!(handle.0, 0 | usize::MAX);
    let handle = if opened {
        file::create_file(&catalog_guest_path(&name.wide()?)?, 0x8000_0000, 3, 0)?
    } else {
        handle.ptr()
    };
    let result = (|| -> Result<_> {
        catalog_file_attributes(handle)?;
        let source = crypt32::sip_readable_file(handle)?;
        let metadata = source
            .file()
            .metadata()
            .map_err(|_| err::ERROR_INVALID_HANDLE)?;
        if !metadata.is_file() || metadata.len() > limit as u64 {
            return Err(err::ERROR_NOT_SUPPORTED);
        }
        if pe {
            admin::read_pe_digest(&source, metadata.len(), Digest::Sha256, &mut [])
                .map_err(|_| TRUST_E_SUBJECT_FORM_UNKNOWN as u32)?;
        }
        let mut bytes = vec![0; metadata.len() as usize];
        source
            .file()
            .read_exact_at(&mut bytes, 0)
            .map_err(|_| err::ERROR_HANDLE_EOF)?;
        Ok(bytes)
    })();
    if opened {
        crate::handles::close(handle);
    }
    result
}

pub(in crate::misc::wintrust) unsafe fn member_file(handle: *mut c_void) -> Result<Vec<u8>> {
    file_bytes(Guest::new(handle), Guest(0), MAX_IMAGE, false)
}

fn image(bytes: &[u8]) -> Result<Signed> {
    let layout = extract_pe_authenticode_layout(bytes).map_err(|code| code as u32)?;
    let (content, padding) = parse_der_elem(layout.primary_pkcs7).ok_or(BAD_DIGEST)?;
    if content.raw.len() > MAX_MESSAGE || padding.len() > 7 || padding.iter().any(|&b| b != 0) {
        return Err(BAD_DIGEST);
    }
    let verified = verify_pe_authenticode(bytes).map_err(|code| code as u32)?;
    Ok(Signed {
        verified,
        encoded: content.raw.to_vec(),
    })
}

unsafe fn subject(wtd: Guest) -> Result<Signed> {
    let info = wtd.pointer(40)?;
    let size = info.u32(0)?;
    match wtd.u32(32)? {
        WTD_CHOICE_FILE => {
            if size < 24 {
                return Err(INVALID);
            }
            if size >= 32 {
                let known = info.pointer(24)?;
                if known.0 != 0 && known.read::<16>(0)? != PE_SUBJECT {
                    return Err(NO_PROVIDER);
                }
            }
            let bytes = file_bytes(info.pointer(16)?, info.pointer(8)?, MAX_IMAGE, true)?;
            image(&bytes)
        }
        WTD_CHOICE_CATALOG => {
            if size < 32 {
                return Err(INVALID);
            }
            let encoded = file_bytes(Guest(0), info.pointer(8)?, MAX_MESSAGE, false)?;
            let catalog = verify_standalone_pkcs7(&encoded, None).map_err(|code| code as u32)?;
            if catalog.encap_content_type_oid != OID_CTL {
                return Err(TRUST_E_SUBJECT_FORM_UNKNOWN as u32);
            }
            let tag = info.pointer(16)?;
            let tag = if tag.0 != 0 { Some(tag.wide()?) } else { None };
            let handle = if size >= 40 {
                info.pointer(32)?
            } else {
                Guest(0)
            };
            let name = info.pointer(24)?;
            let hash = if size >= 52 && info.u32(48)? != 0 {
                Some(info.pointer(40)?.bytes(info.u32(48)? as usize, 64)?)
            } else {
                None
            };
            let member = if name.0 != 0 || !matches!(handle.0, 0 | usize::MAX) {
                Some(file_bytes(handle, name, MAX_IMAGE, false)?)
            } else {
                None
            };
            // If both a digest and a member are supplied, both have to
            // describe the same digest in the same signed CTL entry.
            verify_ctl_membership(
                &catalog.encap_content_der,
                tag.as_deref(),
                hash.as_deref(),
                member.as_deref(),
                false,
            )
            .map_err(|code| code as u32)?;
            Ok(Signed {
                verified: catalog.verified,
                encoded,
            })
        }
        WTD_CHOICE_BLOB => {
            if size < 48 {
                return Err(INVALID);
            }
            let object = info.pointer(40)?.bytes(info.u32(32)? as usize, MAX_IMAGE)?;
            if size >= 64 && info.u32(48)? > 0 {
                let encoded = info
                    .pointer(56)?
                    .bytes(info.u32(48)? as usize, MAX_MESSAGE)?;
                let verified = verify_standalone_pkcs7(&encoded, Some(&object))
                    .map_err(|code| code as u32)?
                    .verified;
                Ok(Signed { verified, encoded })
            } else if object.starts_with(b"MZ") {
                image(&object)
            } else {
                if object.len() > MAX_MESSAGE {
                    return Err(INVALID);
                }
                let verified = verify_standalone_pkcs7(&object, None)
                    .map_err(|code| code as u32)?
                    .verified;
                Ok(Signed {
                    verified,
                    encoded: object,
                })
            }
        }
        _ => Err(INVALID),
    }
}

unsafe fn insert_leaf(data: Guest, cert: Guest, when: u64, info: Guest) -> Result<()> {
    cert_der(cert)?;
    let mut record = [0u8; SIGNER_SIZE];
    record[..4].copy_from_slice(&(SIGNER_SIZE as u32).to_le_bytes());
    record[4..12].copy_from_slice(&when.to_le_bytes());
    record[32..40].copy_from_slice(&info.0.to_le_bytes());
    storage::add_signer(data, 0, Guest::new(record.as_ptr()))?;
    storage::add_cert(data, 0, cert)
}

unsafe fn certificate(data: Guest, info: Guest) -> Result<()> {
    let size = info.u32(0)?;
    if size < 24 {
        return Err(INVALID);
    }
    let cert = info.pointer(16)?;
    if cert.0 == 0 {
        return Err(NO_SIGNATURE);
    }
    let count = if size >= 32 {
        info.u32(24)? as usize
    } else {
        0
    };
    if count > MAX_CMS_CERTS || (count > 0 && size < 40) {
        return Err(INVALID);
    }
    let mut stores = Vec::with_capacity(count);
    for i in 0..count {
        let store = info.pointer(32)?.pointer(i * 8)?;
        let mut cb = 0;
        if crypt32::CertGetStoreProperty(store.ptr(), 14, null_mut(), &mut cb) == 0 {
            return Err(err::ERROR_INVALID_HANDLE);
        }
        stores.push(store);
    }
    let time = if size >= 56 && info.pointer(48)?.0 != 0 {
        u64::from_le_bytes(info.pointer(48)?.read(0)?)
    } else {
        crate::types::now_filetime()
    };
    insert_leaf(data, cert, time, Guest(0))?;
    for store in stores {
        storage::add_store(data, store)?;
    }
    data.write(
        offset_of!(CryptProviderData, sft_system_time),
        &time.to_le_bytes(),
    )?;
    Ok(())
}

unsafe fn load(data: Guest) -> Result<()> {
    let wtd = wintrust(data)?;
    if data.u32(SIGNERS - 8)? != 0
        || data.pointer(MSG)?.0 != 0
        || MESSAGES.lock().unwrap().contains_key(&data.0)
    {
        return Err(INVALID);
    }
    if wtd.u32(32)? == WTD_CHOICE_CERT {
        return certificate(data, wtd.pointer(40)?);
    }
    let signed = Arc::new(subject(wtd)?);
    let msg = crypt32::CryptMsgOpenToDecode(PKCS7, 0, 2, 0, null_mut(), null_mut());
    if msg.is_null() {
        return Err(NO_SIGNATURE);
    }
    let result = (|| -> Result<()> {
        if crypt32::CryptMsgUpdate(msg, signed.encoded.as_ptr(), signed.encoded.len() as u32, 1)
            == 0
        {
            return Err(BAD_DIGEST);
        }
        let mut count = 0u32;
        let mut size = 4;
        if crypt32::CryptMsgGetParam(msg, 5, 0, std::ptr::from_mut(&mut count).cast(), &mut size)
            == 0
            || count != 1
        {
            return Err(NO_SIGNATURE);
        }
        let store = crypt32::CertOpenStore(2 as *const u8, 0, 0, 0, null());
        if store.is_null() {
            return Err(err::ERROR_OUTOFMEMORY);
        }
        let result = (|| -> Result<()> {
            for cert in &signed.verified.all_certs_der {
                if crypt32::CertAddEncodedCertificateToStore(
                    store,
                    1,
                    cert.as_ptr(),
                    cert.len() as u32,
                    4,
                    null_mut(),
                ) == 0
                {
                    return Err(CHAINING);
                }
            }
            storage::add_store(data, Guest::new(store))
        })();
        crypt32::CertCloseStore(store, 0);
        result?;
        data.put_u32(offset_of!(CryptProviderData, dw_encoding), PKCS7)?;
        data.put_ptr(MSG, Guest::new(msg))?;
        MESSAGES.lock().unwrap().insert(
            data.0,
            Loaded {
                message: Guest::new(msg),
                signed,
                signer: None,
            },
        );
        Ok(())
    })();
    if result.is_err() {
        crypt32::CryptMsgClose(msg);
    }
    result
}

pub unsafe extern "win64" fn SoftpubLoadMessage(data: *mut c_void) -> i32 {
    stage(data, OBJECT, |data| load(data))
}

pub(super) fn has_message(data: Guest) -> bool {
    MESSAGES.lock().unwrap().contains_key(&data.0)
}

pub(super) unsafe fn remove(data: Guest) -> Result<()> {
    let handle = data.pointer(MSG)?;
    let current = {
        let mut entries = MESSAGES.lock().unwrap();
        if entries.get(&data.0).map_or(Guest(0), |state| state.message) != handle {
            return Err(INVALID);
        }
        entries.remove(&data.0)
    };
    if let Some(current) = current {
        crypt32::CryptMsgClose(current.message.ptr());
        data.put_ptr(MSG, Guest(0))?;
    }
    Ok(())
}

unsafe fn signature_state(data: Guest, message: Guest) -> Result<()> {
    if (data.u32(0)? as usize) < PROVIDER_SIZE + 8 {
        return Ok(());
    }
    if data.pointer(PROVIDER_SIZE)?.0 != 0 {
        return Err(INVALID);
    }
    // CRYPT_PROVIDER_SIGSTATE on Win64. Only a primary signature is
    // supported. The multisig and policy-support fields stay false.
    let state = allocate(data, Allocation::Signature, 64)?;
    state.put_u32(0, 64)?;
    if message.0 != 0 {
        let duplicate = Guest::new(crypt32::CryptMsgDuplicate(message.ptr()));
        if duplicate.0 == 0 {
            storage::discard(state);
            return Err(NO_SIGNATURE);
        }
        attach(data, state, Reference::Message(duplicate))?;
        state.put_ptr(16, duplicate)?;
    }
    data.put_ptr(PROVIDER_SIZE, state)
}

unsafe fn signature(data: Guest) -> Result<()> {
    let wtd = wintrust(data)?;
    let message = data.pointer(MSG)?;
    if message.0 == 0 {
        // A certificate-only request already has its leaf from the object
        // stage. There is no embedded message signature to claim here.
        if wtd.u32(32)? != WTD_CHOICE_CERT || data.u32(SIGNERS - 8)? != 1 {
            return Err(NO_SIGNATURE);
        }
        let cert = signer(data, 0)?.pointer(CERTS)?.pointer(8)?;
        if cert != wtd.pointer(40)?.pointer(16)? {
            return Err(BAD_DIGEST);
        }
        cert_der(cert)?;
        return signature_state(data, message);
    }
    if data.u32(SIGNERS - 8)? != 0 {
        return Err(INVALID);
    }
    let signed = MESSAGES
        .lock()
        .unwrap()
        .get(&data.0)
        .filter(|entry| entry.message == message && entry.signer.is_none())
        .map(|entry| entry.signed.clone())
        .ok_or(NO_SIGNATURE)?;
    let leaf = signed.verified.certs.first().ok_or(NO_SIGNATURE)?;
    let mut cb = 0;
    if crypt32::CryptMsgGetParam(message.ptr(), 6, 0, null_mut(), &mut cb) == 0
        || !(size_of::<CmsgSignerInfo>()..=MAX_MESSAGE).contains(&(cb as usize))
    {
        return Err(NO_SIGNATURE);
    }
    let info = allocate(data, Allocation::SignerInfo, cb as usize)?;
    if crypt32::CryptMsgGetParam(message.ptr(), 6, 0, info.ptr(), &mut cb) == 0 {
        storage::discard(info);
        return Err(BAD_DIGEST);
    }
    let snapshot = info.bytes(cb as usize, MAX_MESSAGE)?;
    let context =
        crypt32::CertCreateCertificateContext(1, leaf.raw_der.as_ptr(), leaf.raw_der.len() as u32);
    if context.is_null() {
        return Err(CHAINING);
    }
    let result = insert_leaf(
        data,
        Guest::new(context),
        crate::types::now_filetime(),
        info,
    );
    crypt32::CertFreeCertificateContext(context);
    result?;
    signature_state(data, message)?;
    let mut entries = MESSAGES.lock().unwrap();
    entries.get_mut(&data.0).ok_or(NO_SIGNATURE)?.signer = Some((info, snapshot));
    Ok(())
}

pub unsafe extern "win64" fn SoftpubLoadSignature(data: *mut c_void) -> i32 {
    stage(data, SIGNATURE, |data| signature(data))
}

pub(super) unsafe fn valid_signature(data: Guest) -> Result<()> {
    provider(data)?;
    if data.u32(SIGNERS - 8)? != 1 {
        return Err(NO_SIGNATURE);
    }
    let current = signer(data, 0)?;
    if current.u32(offset_of!(CryptProviderSgnr, cs_counter_signers))? != 0 {
        return Err(err::ERROR_NOT_SUPPORTED);
    }
    let signer_error = current.u32(offset_of!(CryptProviderSgnr, dw_error))?;
    if signer_error != 0 {
        return Err(signer_error);
    }
    if current.u32(CERTS - 4)? == 0 {
        return Err(NO_SIGNATURE);
    }
    let cert = current.pointer(CERTS)?.pointer(8)?;
    let info = current.pointer(offset_of!(CryptProviderSgnr, ps_signer))?;
    if info.0 == 0 {
        return Err(NO_SIGNATURE);
    }
    let wtd = wintrust(data)?;
    if let Some(receipt) = super::super::state::proof(data, wtd) {
        let receipt = receipt?;
        let current = subject(wtd)?;
        let leaf = current.verified.certs.first().ok_or(NO_SIGNATURE)?;
        if Digest::Sha256.hash(&leaf.raw_der) != receipt.leaf
            || Digest::Sha256.hash(&current.verified.signer.encrypted_hash) != receipt.signature
            || cert_der(cert)? != leaf.raw_der
        {
            return Err(BAD_DIGEST);
        }
        return Ok(());
    }
    let signed = {
        let message = data.pointer(MSG)?;
        let entries = MESSAGES.lock().unwrap();
        let loaded = entries
            .get(&data.0)
            .filter(|entry| entry.message == message)
            .ok_or(NO_SIGNATURE)?;
        let (at, snapshot) = loaded.signer.as_ref().ok_or(NO_SIGNATURE)?;
        if info != *at
            || !owned(data, info, Allocation::SignerInfo, snapshot.len())
            || info.bytes(snapshot.len(), MAX_MESSAGE)? != *snapshot
        {
            return Err(BAD_DIGEST);
        }
        loaded.signed.clone()
    };
    let verified = &signed.verified;
    if cert_der(cert)? != verified.certs.first().ok_or(NO_SIGNATURE)?.raw_der {
        return Err(BAD_DIGEST);
    }
    // Verify the current content, including its image digest or catalog
    // membership. A prior success must not authorize a changed subject.
    let now = subject(wtd)?;
    if signed.encoded != now.encoded
        || verified.signer.encrypted_hash != now.verified.signer.encrypted_hash
    {
        return Err(BAD_DIGEST);
    }
    Ok(())
}

pub unsafe extern "win64" fn WTHelperCertCheckValidSignature(data: *mut c_void) -> i32 {
    let data = Guest::new(data);
    match valid_signature(data) {
        Ok(()) => S_OK,
        Err(INVALID) => E_INVALIDARG,
        Err(error) if error & 0x8000_0000 == 0 => (error | 0x8007_0000) as i32,
        Err(error) => error as i32,
    }
}
