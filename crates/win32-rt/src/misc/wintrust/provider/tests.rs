use super::super::{WintrustLoadFunctionPointers, WINTRUST_ACTION_GENERIC_VERIFY_V2};
use super::*;
use crate::misc::secur32::tests::{TEST_CA_DER, TEST_LEAF_DER};
use crate::teb::last_error;
use std::cell::UnsafeCell;

struct Fixture {
    record: Box<UnsafeCell<[u8; PROVIDER_SIZE + 2]>>,
    trust: Box<UnsafeCell<[u8; 90]>>,
    steps: Box<UnsafeCell<[u8; 154]>>,
}

impl Fixture {
    unsafe fn new() -> Self {
        let mut record = [0; PROVIDER_SIZE + 2];
        let trust = [0; 90];
        let mut steps = [0; 154];
        record[0] = 0x7e;
        record[PROVIDER_SIZE + 1] = 0x91;
        steps[0] = 0x50;
        steps[153] = 0xa1;
        let value = Self {
            record: Box::new(UnsafeCell::new(record)),
            trust: Box::new(UnsafeCell::new(trust)),
            steps: Box::new(UnsafeCell::new(steps)),
        };
        value.data().put_u32(0, PROVIDER_SIZE as u32).unwrap();
        value.data().put_ptr(8, value.wtd()).unwrap();
        value.data().put_u32(72, 38).unwrap();
        value.data().put_ptr(80, value.slots()).unwrap();
        value.wtd().put_u32(0, 88).unwrap();
        value
    }

    fn data(&self) -> Guest {
        Guest::new(self.record.get().cast::<u8>().wrapping_add(1))
    }
    fn wtd(&self) -> Guest {
        Guest::new(self.trust.get().cast::<u8>().wrapping_add(1))
    }
    fn slots(&self) -> Guest {
        Guest::new(self.steps.get().cast::<u8>().wrapping_add(1))
    }

    fn guards(&self) {
        let (record, steps) = unsafe { (&*self.record.get(), &*self.steps.get()) };
        assert_eq!((record[0], record[PROVIDER_SIZE + 1]), (0x7e, 0x91));
        assert_eq!((steps[0], steps[153]), (0x50, 0xa1));
    }
}

#[test]
fn provider_steps_require_space_and_propagate_missing_evidence() {
    type Step = unsafe extern "win64" fn(*mut c_void) -> i32;
    unsafe {
        let f = Fixture::new();
        let data = f.data();
        for step in [DriverInitializePolicy as Step, OfficeInitializePolicy] {
            assert_eq!(step(data.ptr()), S_OK);
            f.slots().put_u32(30 * 4, 0x8834).unwrap();
            assert_eq!(step(data.ptr()), S_FALSE);
            assert_eq!(f.slots().u32(31 * 4), Ok(0x8834));
            f.slots().write(0, &[0; 152]).unwrap();
        }
        assert_eq!(SoftpubDumpStructure(data.ptr()), S_OK);
        assert_eq!(SoftpubDumpStructure(null_mut()), S_FALSE);
        for (step, index) in [
            (SoftpubLoadMessage as Step, OBJECT),
            (SoftpubLoadSignature, SIGNATURE),
            (GenericChainCertificateTrust, CERTIFICATE),
            (HTTPSCertificateTrust, CERTIFICATE),
            (WintrustCertificateTrust, CERTIFICATE),
            (HTTPSFinalProv, POLICY),
            (GenericChainFinalProv, POLICY),
            (SoftpubAuthenticode, POLICY),
            (DriverFinalPolicy, POLICY),
        ] {
            data.put_u32(72, index as u32).unwrap();
            assert_eq!(step(data.ptr()), S_FALSE);
            assert_eq!(f.slots().read::<152>(0), Ok([0; 152]));
            data.put_u32(72, 38).unwrap();
            assert_eq!(step(data.ptr()), S_FALSE);
            assert_ne!(f.slots().u32(index * 4), Ok(0));
            f.slots().put_u32(index * 4, 0).unwrap();
            assert_eq!(f.slots().read::<152>(0), Ok([0; 152]));
        }
        assert_eq!(SoftpubCheckCert(data.ptr(), 0, 0, 0), 0);
        assert_eq!(
            WTHelperCertCheckValidSignature(data.ptr()),
            TRUST_E_NOSIGNATURE
        );
        assert_eq!(OpenPersonalTrustDBDialog(null_mut()), 0);
        assert_eq!(last_error(), 1223);
        assert_eq!(SoftpubCleanup(data.ptr()), S_OK);
        f.guards();
    }
}

#[test]
fn retained_provider_arrays_have_owner_counters_and_cleanup() {
    type Alloc = unsafe extern "win64" fn(u32) -> *mut c_void;
    type Free = unsafe extern "win64" fn(*mut c_void);
    type AddSigner = unsafe extern "win64" fn(*mut c_void, i32, u32, *const c_void) -> i32;
    type AddPriv = unsafe extern "win64" fn(*mut c_void, *const c_void) -> i32;
    unsafe {
        let f = Fixture::new();
        let other = Fixture::new();
        let p = f.data();
        let mut storage = [0xccu8; 130];
        let functions = Guest::new(storage.as_mut_ptr().add(1));
        functions.put_u32(0, 128).unwrap();
        assert_eq!(
            WintrustLoadFunctionPointers(
                WINTRUST_ACTION_GENERIC_VERIFY_V2.as_ptr(),
                functions.ptr()
            ),
            1
        );
        let alloc: Alloc = std::mem::transmute(functions.pointer(8).unwrap().0);
        let free: Free = std::mem::transmute(functions.pointer(16).unwrap().0);
        let add: AddSigner = std::mem::transmute(functions.pointer(32).unwrap().0);
        let private: AddPriv = std::mem::transmute(functions.pointer(48).unwrap().0);
        let buffer = Guest::new(alloc(57));
        assert_eq!(buffer.read::<57>(0), Ok([0; 57]));
        free(buffer.ptr());
        assert!(!owned(Guest(0), buffer, Allocation::Buffer, 0));
        assert_eq!((storage[0], storage[129]), (0xcc, 0xcc));

        let mut entry = [0u8; SIGNER_SIZE + 1];
        let signer = Guest::new(entry.as_mut_ptr().add(1));
        signer.put_u32(0, SIGNER_SIZE as u32 + 1).unwrap();
        assert_eq!(add(p.ptr(), 0, 0, signer.ptr()), 0);
        signer.put_u32(0, SIGNER_SIZE as u32).unwrap();
        assert_eq!(add(p.ptr(), 1, 0, signer.ptr()), 0);
        assert_eq!(add(p.ptr(), 0, 1, signer.ptr()), 0);
        assert_eq!(p.u32(SIGNERS - 8), Ok(0));
        assert_eq!(add(p.ptr(), 0, 0, signer.ptr()), 1);
        assert_eq!(p.u32(SIGNERS - 8), Ok(1));
        let array = p.pointer(SIGNERS).unwrap();
        other.data().put_ptr(SIGNERS, array).unwrap();
        assert_eq!(DriverCleanupPolicy(other.data().ptr()), S_FALSE);
        assert!(owned(p, array, Allocation::Signers, SIGNER_SIZE));
        other.data().put_ptr(SIGNERS, Guest(0)).unwrap();
        assert_eq!(OfficeCleanupPolicy(other.data().ptr()), S_OK);

        let mut priv_data = [0u8; 32];
        let info = Guest::new(priv_data.as_mut_ptr());
        info.put_u32(0, 32).unwrap();
        info.write(4, &[0x51; 16]).unwrap();
        assert_eq!(private(p.ptr(), info.ptr()), 1);
        info.put_u32(20, 14).unwrap();
        assert_eq!(private(p.ptr(), info.ptr()), 1);
        assert_eq!(p.u32(PRIVATE - 8), Ok(1));
        assert_eq!(p.pointer(PRIVATE).unwrap().u32(20), Ok(14));
        assert_eq!(SoftpubCleanup(p.ptr()), S_OK);
        assert!(!owned(p, array, Allocation::Signers, 0));
        assert_eq!(p.pointer(SIGNERS), Ok(Guest(0)));
        assert_eq!(p.pointer(PRIVATE), Ok(Guest(0)));
        assert_eq!(SoftpubCleanup(p.ptr()), S_OK);
        f.guards();
        other.guards();
    }
}

#[test]
fn certificate_identity_verifies_signature_but_never_grants_root_trust() {
    unsafe {
        let mut changed = TEST_CA_DER.to_vec();
        *changed.last_mut().unwrap() ^= 1;
        for (der, matches, valid) in [
            (TEST_CA_DER, 1, 1),
            (&changed[..], 1, 0),
            (TEST_LEAF_DER, 0, 0),
        ] {
            let context = crypt32::CertCreateCertificateContext(1, der.as_ptr(), der.len() as u32);
            assert!(!context.is_null());
            let cert = Guest::new(context);
            let info = cert.pointer(offset_of!(CertContext, p_cert_info)).unwrap();
            assert_eq!(WTHelperCertIsSelfSigned(1, info.ptr()), matches);
            assert_eq!(WTHelperCertIsSelfSigned(0, info.ptr()), 0);
            assert_eq!(TrustIsCertificateSelfSigned(context), valid);
            assert_eq!(crypt32::CertFreeCertificateContext(context), 1);
        }
        let context = crypt32::CertCreateCertificateContext(
            1,
            TEST_LEAF_DER.as_ptr(),
            TEST_LEAF_DER.len() as u32,
        );
        let f = Fixture::new();
        let mut subject = [0u8; 57];
        let info = Guest::new(subject.as_mut_ptr().add(1));
        info.put_u32(0, 56).unwrap();
        info.put_ptr(16, Guest::new(context)).unwrap();
        f.wtd().put_u32(32, WTD_CHOICE_CERT).unwrap();
        f.wtd().put_ptr(40, info).unwrap();
        let data = f.data();
        assert_eq!(SoftpubLoadMessage(data.ptr()), S_OK);
        assert_eq!(crypt32::CertFreeCertificateContext(context), 1);
        assert_eq!(SoftpubLoadSignature(data.ptr()), S_OK);
        assert_eq!(
            WTHelperCertCheckValidSignature(data.ptr()),
            TRUST_E_NOSIGNATURE
        );
        assert_eq!(WintrustCertificateTrust(data.ptr()), S_OK);
        assert_eq!(SoftpubCheckCert(data.ptr(), 0, 0, 0), 1);
        let leaf = signer(data, 0).unwrap().pointer(CERTS).unwrap();
        let trusted = offset_of!(CryptProviderCert, f_trusted_root);
        assert_eq!(leaf.u32(trusted), Ok(0));
        leaf.put_u32(trusted, 1).unwrap();
        data.put_u32(
            offset_of!(CryptProviderData, dw_reg_policy_settings),
            u32::MAX,
        )
        .unwrap();
        assert_eq!(SoftpubAuthenticode(data.ptr()), S_FALSE);
        assert_ne!(f.slots().u32(POLICY * 4), Ok(0));
        assert_eq!(SoftpubCleanup(data.ptr()), S_OK);
        f.guards();
    }
}

#[test]
fn signed_message_rechecks_caller_data_and_binds_chain_to_action_and_original_leaf() {
    use crate::misc::crypt32::tests::test_vectors::PKCS7_SIGNED_DER;
    use crate::misc::wintrust::WTD_CHOICE_BLOB;
    unsafe {
        let mut payload = PKCS7_SIGNED_DER.to_vec();
        let mut blob = [0u8; 65];
        let object = Guest::new(blob.as_mut_ptr().add(1));
        object.put_u32(0, 64).unwrap();
        object.put_u32(32, payload.len() as u32).unwrap();
        object
            .put_ptr(40, Guest::new(payload.as_mut_ptr()))
            .unwrap();
        let f = Fixture::new();
        let data = f.data();
        f.wtd().put_u32(32, WTD_CHOICE_BLOB).unwrap();
        f.wtd().put_ptr(40, object).unwrap();
        data.put_ptr(
            offset_of!(CryptProviderData, pg_action_id),
            Guest::new(WINTRUST_ACTION_GENERIC_VERIFY_V2.as_ptr()),
        )
        .unwrap();
        assert_eq!(
            SoftpubLoadMessage(data.ptr()),
            S_OK,
            "{:?}",
            f.slots().u32(OBJECT * 4)
        );
        assert_eq!(
            SoftpubLoadSignature(data.ptr()),
            S_OK,
            "{:?}",
            f.slots().u32(SIGNATURE * 4)
        );
        assert_eq!(WTHelperCertCheckValidSignature(data.ptr()), S_OK);

        let current = signer(data, 0).unwrap();
        let info = current
            .pointer(offset_of!(CryptProviderSgnr, ps_signer))
            .unwrap();
        let version = info.u32(0).unwrap();
        info.put_u32(0, version ^ 1).unwrap();
        assert_eq!(
            WTHelperCertCheckValidSignature(data.ptr()),
            TRUST_E_BAD_DIGEST
        );
        info.put_u32(0, version).unwrap();
        *payload.last_mut().unwrap() ^= 1;
        assert_ne!(WTHelperCertCheckValidSignature(data.ptr()), S_OK);
        *payload.last_mut().unwrap() ^= 1;
        assert_eq!(WTHelperCertCheckValidSignature(data.ptr()), S_OK);
        assert_eq!(
            WintrustCertificateTrust(data.ptr()),
            S_OK,
            "{:?}",
            f.slots().u32(CERTIFICATE * 4)
        );
        assert_eq!(SoftpubCheckCert(data.ptr(), 0, 0, 0), 1);
        let time = current.read::<8>(4).unwrap();
        current.write(4, &[1; 8]).unwrap();
        assert_eq!(SoftpubCheckCert(data.ptr(), 0, 0, 0), 0);
        assert_eq!(last_error(), BAD_DIGEST);
        current.write(4, &time).unwrap();
        data.put_ptr(
            offset_of!(CryptProviderData, pg_action_id),
            Guest::new(super::super::HTTPSPROV_ACTION.as_ptr()),
        )
        .unwrap();
        assert_eq!(SoftpubCheckCert(data.ptr(), 0, 0, 0), 0);
        data.put_ptr(
            offset_of!(CryptProviderData, pg_action_id),
            Guest::new(WINTRUST_ACTION_GENERIC_VERIFY_V2.as_ptr()),
        )
        .unwrap();
        let leaf = current.pointer(CERTS).unwrap();
        let cert = leaf.pointer(8).unwrap();
        let different = crypt32::CertCreateCertificateContext(
            1,
            TEST_CA_DER.as_ptr(),
            TEST_CA_DER.len() as u32,
        );
        leaf.put_ptr(8, Guest::new(different)).unwrap();
        assert_eq!(SoftpubCheckCert(data.ptr(), 0, 0, 0), 0);
        leaf.put_ptr(8, cert).unwrap();
        crypt32::CertFreeCertificateContext(different);
        assert_eq!(SoftpubCheckCert(data.ptr(), 0, 0, 0), 1);
        f.wtd().put_u32(32, WTD_CHOICE_CERT).unwrap();
        assert_eq!(SoftpubAuthenticode(data.ptr()), S_FALSE);
        assert_eq!(f.slots().u32(4 * POLICY), Ok(BAD_DIGEST));
        assert_eq!(SoftpubCleanup(data.ptr()), S_OK);
        assert_eq!(data.pointer(MSG), Ok(Guest(0)));
        f.guards();
    }
}

#[test]
fn catalog_member_and_supplied_digest_must_match_the_same_signed_value() {
    use crate::misc::crypt32::tests::test_vectors::{
        CATALOG_CTL_SIGNED_DER, CATALOG_MEMBER_PAYLOAD,
    };
    use crate::misc::wintrust::{verify_ctl_membership, verify_standalone_pkcs7, Digest};
    let proof = verify_standalone_pkcs7(CATALOG_CTL_SIGNED_DER, None).unwrap();
    let hash = Digest::Sha256.hash(CATALOG_MEMBER_PAYLOAD);
    let other = Digest::Sha256.hash(b"altered");
    for (digest, bytes, ok) in [
        (hash.as_slice(), CATALOG_MEMBER_PAYLOAD, true),
        (other.as_slice(), CATALOG_MEMBER_PAYLOAD, false),
        (hash.as_slice(), b"altered".as_slice(), false),
    ] {
        let result = verify_ctl_membership(
            &proof.encap_content_der,
            Some("MEMBER01"),
            Some(digest),
            Some(bytes),
            true,
        );
        assert_eq!(result.is_ok(), ok);
    }
}
