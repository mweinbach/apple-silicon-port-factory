use super::{CERT_STORE_PROV_PHYSICAL_W, CERT_STORE_PROV_SYSTEM_REGISTRY_W, E_ACCESSDENIED};
use crate::misc::crypt32::tests::test_vectors::RSA2048_CA_DER;
use crate::misc::crypt32::*;
use crate::types::{err, FALSE, TRUE};
use std::ptr::{null, null_mut};

#[test]
fn implicit_default_and_registry_provider_enforce_read_only_additions() {
    unsafe {
        let physical = crate::strings::to_wide_z(r"MY\.Default");
        let logical = crate::strings::to_wide_z("MY");
        let flags = 0x10000 | super::super::headers::READ_ONLY;
        for (provider, name) in [
            (CERT_STORE_PROV_PHYSICAL_W as *const u8, &physical),
            (c"Physical".as_ptr().cast(), &physical),
            (CERT_STORE_PROV_SYSTEM_REGISTRY_W as *const u8, &logical),
            (c"SystemRegistry".as_ptr().cast(), &logical),
        ] {
            let store = CertOpenStore(provider, 0, 0, flags, name.as_ptr().cast());
            assert!(!store.is_null());
            assert_eq!(
                CertAddEncodedCertificateToStore(
                    store,
                    1,
                    RSA2048_CA_DER.as_ptr(),
                    RSA2048_CA_DER.len() as u32,
                    4,
                    null_mut(),
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), E_ACCESSDENIED);
            assert!(CertEnumCertificatesInStore(store, null_mut()).is_null());
            assert_eq!(CertSetStoreProperty(store, 0x8001, 0, null()), FALSE);
            assert_eq!(crate::teb::last_error(), E_ACCESSDENIED);
            assert_eq!(CertCloseStore(store, 0), TRUE);
        }
        let unsupported = crate::strings::to_wide_z(r"MY\.Missing");
        assert!(CertOpenStore(
            CERT_STORE_PROV_PHYSICAL_W as *const u8,
            0,
            0,
            flags,
            unsupported.as_ptr().cast()
        )
        .is_null());
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
    }
}

#[test]
fn immutable_cert_context_keeps_its_guards_after_store_release() {
    unsafe {
        let name = crate::strings::to_wide_z("MY");
        let store = CertOpenStore(
            CERT_STORE_PROV_SYSTEM_REGISTRY_W as *const u8,
            0,
            0,
            0x10000 | super::super::headers::READ_ONLY,
            name.as_ptr().cast(),
        );
        assert!(!store.is_null());
        // Seed one public certificate directly, avoiding any host trust-store
        // dependency. Matching the open-store seed path gives it one store ref.
        let owned = crate::misc::wintrust::build_owned_cert_context(RSA2048_CA_DER, store).unwrap();
        {
            let mut state = super::STORE_STATE.lock().unwrap();
            let h = super::insert_cert_locked(
                &mut state,
                owned,
                vec![RSA2048_CA_DER.to_vec()],
                None,
                0,
            );
            state.certs.get_mut(&h).unwrap().read_only = true;
            state
                .stores
                .get_mut(&(store as usize))
                .unwrap()
                .certs
                .push(h);
        }
        let cert = CertEnumCertificatesInStore(store, null_mut());
        assert!(!cert.is_null());
        assert_eq!(CertDeleteCertificateFromStore(cert), FALSE);
        assert_eq!(crate::teb::last_error(), E_ACCESSDENIED);
        let again = CertEnumCertificatesInStore(store, null_mut());
        assert_eq!(again, cert);
        assert_eq!(CertCloseStore(store, 0), TRUE);
        assert_eq!(
            CertSetCertificateContextProperty(again, 11, 0, null()),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), E_ACCESSDENIED);
        assert_eq!(CertFreeCertificateContext(again), TRUE);
        assert!(!super::STORE_STATE
            .lock()
            .unwrap()
            .certs
            .contains_key(&(again as usize)));
    }
}
