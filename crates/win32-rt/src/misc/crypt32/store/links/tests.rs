// Behavior cases adapted from Wine 12.0-rc2 dlls/crypt32/tests/store.c,
// testAddCertificateLink. Copyright 2005-2006 Juan Lang, LGPL-2.1-or-later.
use super::*;
use crate::misc::crypt32::tests::test_vectors::RSA2048_CA_DER;
use crate::misc::crypt32::*;
use std::ptr::{null, null_mut};

unsafe fn memory() -> *mut c_void {
    let h = CertOpenStore(CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0x2000, null());
    assert!(!h.is_null());
    h
}

unsafe fn create() -> *mut c_void {
    let h = CertCreateCertificateContext(1, RSA2048_CA_DER.as_ptr(), RSA2048_CA_DER.len() as u32);
    assert!(!h.is_null());
    h
}

unsafe fn set_name(h: *mut c_void, value: &str) {
    let mut words = value.encode_utf16().chain([0]).collect::<Vec<_>>();
    let blob = CryptDataBlob {
        cb_data: (words.len() * 2) as u32,
        pb_data: words.as_mut_ptr().cast(),
    };
    assert_eq!(
        CertSetCertificateContextProperty(
            h,
            CERT_FRIENDLY_NAME_PROP_ID,
            0,
            std::ptr::from_ref(&blob).cast()
        ),
        TRUE
    );
}

unsafe fn name(h: *mut c_void) -> String {
    let mut n = 0;
    assert_eq!(
        CertGetCertificateContextProperty(h, CERT_FRIENDLY_NAME_PROP_ID, null_mut(), &mut n),
        TRUE
    );
    let mut data = vec![0u16; n as usize / 2];
    assert_eq!(
        CertGetCertificateContextProperty(
            h,
            CERT_FRIENDLY_NAME_PROP_ID,
            data.as_mut_ptr().cast(),
            &mut n
        ),
        TRUE
    );
    assert_eq!(data.pop(), Some(0));
    String::from_utf16(&data).unwrap()
}

unsafe fn serialized(h: *mut c_void) -> Vec<u8> {
    let mut n = 0;
    assert_eq!(
        CertSerializeCertificateStoreElement(h, 0, null_mut(), &mut n),
        TRUE
    );
    let mut bytes = vec![0; n as usize];
    assert_eq!(
        CertSerializeCertificateStoreElement(h, 0, bytes.as_mut_ptr(), &mut n),
        TRUE
    );
    bytes
}

#[test]
fn public_links_share_metadata_and_survive_source_and_store_release() {
    type Add = unsafe extern "win64" fn(*mut c_void, *const c_void, u32, *mut *mut c_void) -> BOOL;
    let _: Add = CertAddCertificateLinkToStore;
    let entry = crate::lookup("crypt32.dll", "CertAddCertificateLinkToStore").unwrap();
    let add: Add = unsafe { std::mem::transmute(entry) };
    unsafe {
        let source = create();
        let first = memory();
        let second = memory();
        let mut odd = [0xa5u8; 10];
        let slot = odd.as_mut_ptr().add(1).cast::<*mut c_void>();
        assert_eq!(add(first, source, CERT_STORE_ADD_ALWAYS, slot), TRUE);
        let link = slot.read_unaligned();
        assert!(!link.is_null() && link != source);
        assert_eq!((odd[0], odd[9]), (0xa5, 0xa5));
        let original = &*source.cast::<CertContext>();
        let view = &*link.cast::<CertContext>();
        assert_eq!(view.h_cert_store, first);
        assert_eq!(view.pb_cert_encoded, original.pb_cert_encoded);
        assert_eq!(view.p_cert_info, original.p_cert_info);
        let spki = std::ptr::addr_of!((*view.p_cert_info).subject_public_key_info) as usize;
        let raw = lookup_spki_raw_der(spki).unwrap();
        assert_eq!(serialized(link), serialized(source));
        set_name(source, "Source π");
        assert_eq!(name(link), "Source π");
        set_name(link, "Link π");
        assert_eq!(name(source), "Link π");
        assert_eq!(serialized(link), serialized(source));
        let mut nested = null_mut();
        assert_eq!(add(second, link, CERT_STORE_ADD_NEW, &mut nested), TRUE);
        assert_eq!(CertFreeCertificateContext(source), TRUE);
        assert_eq!(CertDeleteCertificateFromStore(link), TRUE);
        assert!(CertEnumCertificatesInStore(first, null_mut()).is_null());
        assert_eq!(CertCloseStore(first, 0), TRUE);
        assert_eq!(CertCloseStore(second, 0), TRUE);
        assert_eq!(name(nested), "Link π");
        assert_eq!(lookup_spki_raw_der(spki).unwrap(), raw);
        let header = &*nested.cast::<CertContext>();
        assert_eq!(
            std::slice::from_raw_parts(header.pb_cert_encoded, header.cb_cert_encoded as usize),
            RSA2048_CA_DER
        );
        assert_eq!(CertFreeCertificateContext(nested), TRUE);
        assert!(lookup_spki_raw_der(spki).is_none());
    }
}

#[test]
fn link_dispositions_match_der_and_keep_prior_references_alive() {
    unsafe {
        let store = memory();
        let one = create();
        let two = create();
        set_name(one, "one");
        set_name(two, "two");
        let mut first = null_mut();
        let mut out = null_mut();
        assert_eq!(
            CertAddCertificateLinkToStore(store, one, CERT_STORE_ADD_NEW, &mut first),
            TRUE
        );
        assert_eq!(
            CertAddCertificateLinkToStore(store, two, CERT_STORE_ADD_NEW, &mut out),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), CRYPT_E_EXISTS);
        assert!(out.is_null());
        assert_eq!(
            CertAddCertificateLinkToStore(store, two, CERT_STORE_ADD_USE_EXISTING, &mut out),
            TRUE
        );
        assert_eq!(out, first);
        assert_eq!(name(out), "one");
        assert_eq!(CertFreeCertificateContext(out), TRUE);
        assert_eq!(
            CertAddCertificateLinkToStore(store, two, CERT_STORE_ADD_REPLACE_EXISTING, &mut out),
            TRUE
        );
        assert_ne!(out, first);
        assert_eq!(name(out), "two");
        assert_eq!(name(first), "one");
        assert_eq!(
            CertAddCertificateLinkToStore(store, one, CERT_STORE_ADD_ALWAYS, null_mut()),
            TRUE
        );
        let a = CertEnumCertificatesInStore(store, null_mut());
        assert!(!a.is_null());
        let b = CertEnumCertificatesInStore(store, a);
        assert!(!b.is_null() && b != a);
        assert!(CertEnumCertificatesInStore(store, b).is_null());
        for h in [first, out, one, two] {
            assert_eq!(CertFreeCertificateContext(h), TRUE);
        }
        assert_eq!(CertCloseStore(store, 0), TRUE);
    }
}

#[test]
fn invalid_link_target_disposition_or_output_never_inserts_a_member() {
    unsafe {
        let store = memory();
        let source = create();
        let collection = CertOpenStore(CERT_STORE_PROV_COLLECTION as *const u8, 0, 0, 0, null());
        assert!(!collection.is_null());
        let mut out = store;
        for (target, src, mode, code) in [
            (store, null_mut(), 0, E_INVALIDARG as u32),
            (store, source, 0, E_INVALIDARG as u32),
            (collection, source, 4, E_INVALIDARG as u32),
            (store, store, 4, err::ERROR_INVALID_HANDLE),
            (source, source, 4, err::ERROR_INVALID_HANDLE),
        ] {
            assert_eq!(
                CertAddCertificateLinkToStore(target, src, mode, &mut out),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), code);
            assert_eq!(out, store);
        }
        assert_eq!(
            CertAddCertificateLinkToStore(store, source, 4, (usize::MAX - 3) as *mut _),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        assert!(CertEnumCertificatesInStore(store, null_mut()).is_null());
        assert_eq!(CertCloseStore(collection, 0), TRUE);
        assert_eq!(CertCloseStore(store, 0), TRUE);
        assert_eq!(CertFreeCertificateContext(source), TRUE);
    }
}

#[test]
fn copied_context_properties_are_independent_of_linked_data() {
    unsafe {
        let first = memory();
        let second = memory();
        let source = create();
        set_name(source, "before");
        let (mut copy, mut linked) = (null_mut(), null_mut());
        assert_eq!(
            CertAddCertificateContextToStore(first, source, 4, &mut copy),
            TRUE
        );
        assert_eq!(
            CertAddCertificateLinkToStore(second, copy, 4, &mut linked),
            TRUE
        );
        set_name(linked, "after");
        assert_eq!(name(copy), "after");
        assert_eq!(name(source), "before");
        assert_eq!(CertDeleteCertificateFromStore(copy), TRUE);
        assert_eq!(CertCloseStore(first, 0), TRUE);
        set_name(linked, "alive");
        assert_eq!(name(linked), "alive");
        assert_eq!(CertFreeCertificateContext(linked), TRUE);
        assert_eq!(CertFreeCertificateContext(source), TRUE);
        assert_eq!(CertCloseStore(second, 0), TRUE);
    }
}
