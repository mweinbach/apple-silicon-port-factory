use super::*;
use crate::misc::crypt32::tests::test_vectors::PKCS7_SIGNED_DER;

#[test]
fn rejected_blob_exposes_real_chain_error_and_retains_only_live_policy_references() {
    unsafe {
        let mut wtd_buf = [0u8; 90];
        let mut blob_buf = [0u8; 66];
        let wtd = Guest::new(wtd_buf.as_mut_ptr().add(1));
        let blob = Guest::new(blob_buf.as_mut_ptr().add(1));
        wtd.put_u32(0, 88).unwrap();
        wtd.put_u32(32, WTD_CHOICE_BLOB).unwrap();
        wtd.put_ptr(40, blob).unwrap();
        wtd.put_u32(48, WTD_STATEACTION_VERIFY).unwrap();
        blob.put_u32(0, 64).unwrap();
        blob.put_u32(32, PKCS7_SIGNED_DER.len() as u32).unwrap();
        blob.put_ptr(40, Guest::new(PKCS7_SIGNED_DER.as_ptr()))
            .unwrap();
        let action = WINTRUST_ACTION_GENERIC_VERIFY_V2;
        let check = || WinVerifyTrust(null_mut(), action.as_ptr(), wtd.ptr());
        assert_eq!(check(), crypt32::CERT_E_UNTRUSTEDROOT as i32);
        let state = wtd.pointer(56).unwrap();
        assert_ne!(state.0, 0);
        let provider = Guest::new(WTHelperProvDataFromStateData(state.ptr()));
        assert_eq!(
            provider.u32(offset_of!(CryptProviderData, dw_subject_choice)),
            Ok(WTD_CHOICE_BLOB)
        );
        assert_eq!(
            provider.u32(offset_of!(CryptProviderData, dw_final_error)),
            Ok(crypt32::CERT_E_UNTRUSTEDROOT)
        );
        let signer = Guest::new(WTHelperGetProvSignerFromChain(provider.ptr(), 0, 0, 0));
        let cert = Guest::new(WTHelperGetProvCertFromChain(signer.ptr(), 0));
        assert_eq!(
            cert.u32(offset_of!(CryptProviderCert, f_trusted_root)),
            Ok(0)
        );
        assert_ne!(cert.u32(offset_of!(CryptProviderCert, dw_error)), Ok(0));
        let chain = signer
            .pointer(offset_of!(CryptProviderSgnr, p_chain_context))
            .unwrap();
        assert_ne!(
            chain
                .u32(offset_of!(CertChainContext, trust_status))
                .unwrap()
                & 0x20,
            0
        );
        // The guest owns its explicit duplicate, even after the original
        // WinTrust state closes. The chain is a real registered context.
        let duplicate = crypt32::CertDuplicateCertificateChain(chain.ptr());
        assert_eq!(duplicate, chain.ptr());
        assert_eq!(
            WTHelperCertCheckValidSignature(provider.ptr()),
            crypt32::CERT_E_UNTRUSTEDROOT as i32
        );
        provider
            .put_u32(offset_of!(CryptProviderData, dw_final_error), 0)
            .unwrap();
        signer
            .put_u32(offset_of!(CryptProviderSgnr, dw_error), 0)
            .unwrap();
        cert.put_u32(offset_of!(CryptProviderCert, f_trusted_root), 1)
            .unwrap();
        assert_eq!(
            WTHelperCertCheckValidSignature(provider.ptr()),
            crypt32::CERT_E_UNTRUSTEDROOT as i32
        );

        wtd.put_u32(48, WTD_STATEACTION_CLOSE).unwrap();
        assert_eq!(check(), 0);
        assert_eq!(wtd.pointer(56), Ok(Guest(0)));
        assert!(WTHelperProvDataFromStateData(state.ptr()).is_null());
        let mut status = [24u32, 0, 0, 0, 0, 0];
        assert_eq!(
            crypt32::CertVerifyCertificateChainPolicy(
                1 as *const u8,
                duplicate,
                null(),
                status.as_mut_ptr().cast(),
            ),
            1
        );
        assert_eq!(status[1], crypt32::CERT_E_UNTRUSTEDROOT);
        crypt32::CertFreeCertificateChain(duplicate);
        assert_eq!(
            (wtd_buf[0], wtd_buf[89], blob_buf[0], blob_buf[65]),
            (0, 0, 0, 0)
        );
    }
}
