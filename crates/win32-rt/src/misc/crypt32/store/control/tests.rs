// Cases adapted from Wine 12.0-rc2 dlls/crypt32/tests/store.c, test_I_UpdateStore
// and testCollectionStore. Copyright 2005-2006 Juan Lang, LGPL-2.1-or-later.
use super::*;
use crate::misc::crypt32::tests::test_vectors::RSA2048_CA_DER;
use crate::misc::crypt32::*;
use std::ptr::{null, null_mut};

unsafe fn store(provider: usize) -> *mut c_void {
    let h = CertOpenStore(provider as *const u8, 0, 0, 0, null());
    assert!(!h.is_null());
    h
}

unsafe fn add(store: *mut c_void) -> *mut c_void {
    let mut cert = null_mut();
    assert_eq!(
        CertAddEncodedCertificateToStore(
            store,
            1,
            RSA2048_CA_DER.as_ptr(),
            RSA2048_CA_DER.len() as u32,
            CERT_STORE_ADD_ALWAYS,
            &mut cert
        ),
        TRUE
    );
    cert
}

unsafe fn set_tag(cert: *mut c_void, tag: u8) {
    let bytes = [tag, 0, 0, 0];
    let info = CryptDataBlob {
        cb_data: 4,
        pb_data: bytes.as_ptr(),
    };
    assert_eq!(
        CertSetCertificateContextProperty(
            cert,
            CERT_FRIENDLY_NAME_PROP_ID,
            0,
            std::ptr::from_ref(&info).cast()
        ),
        TRUE
    );
}

unsafe fn tag(cert: *mut c_void) -> u8 {
    let mut bytes = [0u8; 4];
    let mut n = 4;
    assert_eq!(
        CertGetCertificateContextProperty(
            cert,
            CERT_FRIENDLY_NAME_PROP_ID,
            bytes.as_mut_ptr().cast(),
            &mut n
        ),
        TRUE
    );
    assert_eq!((n, &bytes[1..]), (4, &[0, 0, 0][..]));
    bytes[0]
}

#[test]
fn update_replaces_public_metadata_and_keeps_outstanding_contexts_alive() {
    type Update = unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, u32) -> BOOL;
    let _: Update = I_CertUpdateStore;
    let entry = crate::lookup("crypt32.dll", "I_CertUpdateStore").unwrap();
    let update: Update = unsafe { std::mem::transmute(entry) };
    unsafe {
        let target = store(CERT_STORE_PROV_MEMORY);
        let source = store(CERT_STORE_PROV_MEMORY);
        assert_eq!(update(target, source, 0, 0), TRUE);
        let first = add(source);
        set_tag(first, b'A');
        assert_eq!(update(target, source, 1, 0), TRUE);
        let old = CertEnumCertificatesInStore(target, null_mut());
        assert!(!old.is_null());
        assert_ne!(old, first);
        assert_eq!(tag(old), b'A');
        set_tag(old, b'B');
        assert_eq!(tag(first), b'A');
        let second = add(source);
        set_tag(second, b'C');
        assert_eq!(update(target, source, 0, 1), TRUE);
        assert_eq!(update(target, source, 0, 0), TRUE);
        let current = CertEnumCertificatesInStore(target, null_mut());
        assert!(!current.is_null());
        assert_ne!(current, old);
        assert_eq!(tag(current), b'C');
        assert!(CertEnumCertificatesInStore(target, current).is_null());
        assert_eq!(CertDeleteCertificateFromStore(first), TRUE);
        assert_eq!(CertDeleteCertificateFromStore(second), TRUE);
        assert_eq!(update(target, source, 0, 0), TRUE);
        assert!(CertEnumCertificatesInStore(target, null_mut()).is_null());
        assert_eq!(CertCloseStore(source, 0), TRUE);
        assert_eq!(update(target, source, 0, 0), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        assert_eq!(CertCloseStore(target, 0), TRUE);
        assert_eq!(tag(old), b'B');
        assert_eq!(CertFreeCertificateContext(old), TRUE);
    }
}

#[test]
fn update_rejects_unavailable_providers_or_nonpublic_members_before_replacement() {
    unsafe {
        let target = store(CERT_STORE_PROV_MEMORY);
        let source = store(CERT_STORE_PROV_MEMORY);
        let collection = store(CERT_STORE_PROV_COLLECTION);
        let old = add(target);
        set_tag(old, b'Q');
        let other = add(source);
        // Opaque, non-portable metadata cannot follow a public update.
        {
            let mut state = STORE_STATE.lock().unwrap();
            state
                .certs
                .get_mut(&(other as usize))
                .unwrap()
                .properties
                .insert(0x1_0001, vec![1]);
        }
        assert_eq!(I_CertUpdateStore(target, source, 0, 0), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        assert_eq!(I_CertUpdateStore(collection, target, 0, 0), FALSE);
        assert_eq!(I_CertUpdateStore(target, collection, 0, 0), FALSE);
        let first = CertEnumCertificatesInStore(target, null_mut());
        assert_eq!(first, old);
        assert_eq!(tag(first), b'Q');
        for cert in [first, old, other] {
            assert_eq!(CertFreeCertificateContext(cert), TRUE);
        }
        for h in [collection, target, source] {
            assert_eq!(CertCloseStore(h, 0), TRUE);
        }
    }
}

fn serialized() -> Vec<u8> {
    [
        serialize::HEADER.as_slice(),
        &32u32.to_le_bytes(),
        &1u32.to_le_bytes(),
        &(RSA2048_CA_DER.len() as u32).to_le_bytes(),
        RSA2048_CA_DER,
        &[0; 12],
    ]
    .concat()
}

#[test]
fn positional_reader_stops_at_terminator_and_checks_record_extents() {
    let valid = serialized();
    let file = [&[1, 2, 3][..], &valid, &[9, 8, 7, 6]].concat();
    let read = |offset: usize, b: &mut [u8]| {
        b.copy_from_slice(&file[offset..offset + b.len()]);
        Ok(())
    };
    assert_eq!(stream(3, file.len(), read).unwrap(), valid);
    assert_eq!(stream(3, 3, read).unwrap(), Vec::<u8>::new());
    assert_eq!(stream(2, file.len(), read), Err(err::ERROR_INVALID_DATA));
    for end in [2, 5, 14, 3 + valid.len() - 13, 3 + valid.len() - 1] {
        assert_eq!(stream(3, end, read), Err(CRYPT_E_FILE_ERROR));
    }
    let mut oversize = valid;
    oversize[16..20].fill(255);
    assert_eq!(
        stream(0, usize::MAX, |n, b| {
            b.copy_from_slice(&oversize[n..n + b.len()]);
            Ok(())
        }),
        Err(CRYPT_E_FILE_ERROR)
    );
}

#[test]
fn refresh_stages_valid_contexts_and_rejects_bad_input_before_install() {
    unsafe {
        let h = store(CERT_STORE_PROV_MEMORY);
        let old = add(h);
        set_tag(old, b'X');
        let bytes = serialized();
        let mut invalid = bytes.clone();
        invalid[20] = 0xff;
        assert!(stage(h as usize, &invalid).is_err());
        let first = CertEnumCertificatesInStore(h, null_mut());
        assert_eq!(first, old);
        assert_eq!(CertFreeCertificateContext(first), TRUE);
        let snapshot = stage(h as usize, &bytes).unwrap();
        snapshot.install(&mut STORE_STATE.lock().unwrap(), h as usize);
        let new = CertEnumCertificatesInStore(h, null_mut());
        assert!(!new.is_null());
        assert_ne!(old, new);
        let info = new.cast::<CertContext>().read_unaligned();
        assert_eq!(info.h_cert_store, h);
        assert_eq!(info.cb_cert_encoded, RSA2048_CA_DER.len() as u32);
        assert_eq!(tag(old), b'X');
        assert_eq!(CertFreeCertificateContext(old), TRUE);
        assert_eq!(CertFreeCertificateContext(new), TRUE);
        assert_eq!(CertCloseStore(h, 0), TRUE);
    }
}

#[test]
fn control_checks_collection_members_and_never_commits_to_memory() {
    type Control = unsafe extern "win64" fn(*mut c_void, u32, u32, *const c_void) -> BOOL;
    let _: Control = CertControlStore;
    let entry = crate::lookup("crypt32.dll", "CertControlStore").unwrap();
    let ctl: Control = unsafe { std::mem::transmute(entry) };
    unsafe {
        let root = store(CERT_STORE_PROV_COLLECTION);
        let child = store(CERT_STORE_PROV_COLLECTION);
        let mem = store(CERT_STORE_PROV_MEMORY);
        assert_eq!(ctl(root, 0, COMMIT, null()), TRUE);
        assert_eq!(CertAddStoreToCollection(root, child, 0, 2), TRUE);
        assert_eq!(CertAddStoreToCollection(child, mem, 0, 1), TRUE);
        for h in [mem, child, root] {
            for request in [COMMIT, RESYNC] {
                assert_eq!(ctl(h, 0, request, null()), FALSE);
                assert_eq!(crate::teb::last_error(), err::ERROR_CALL_NOT_IMPLEMENTED);
            }
        }
        CertRemoveStoreFromCollection(child, mem);
        assert_eq!(ctl(root, 0, RESYNC, null()), TRUE);
        assert_eq!(ctl(root, 1, RESYNC, null()), FALSE);
        assert_eq!(crate::teb::last_error(), E_INVALIDARG as u32);
        assert_eq!(ctl(root, 0, 2, null()), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        for h in [root, child, mem] {
            assert_eq!(CertCloseStore(h, 0), TRUE);
        }
        assert_eq!(ctl(root, 0, RESYNC, null()), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
    }
}
