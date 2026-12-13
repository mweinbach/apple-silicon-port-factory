use super::*;
use crate::misc::crypt32::tests::test_vectors::PKCS7_SIGNED_DER;
use std::ptr::null;

#[test]
fn trust_errors_do_not_promote_a_signer_or_replace_the_size() {
    let dir = feature::TestRoot::new();
    let _mount = crate::path::tests::scoped_mount_for_test("R:", &dir.0);
    let path = to_wide_z(r"R:\subject.bin");
    let host = dir.0.join("subject.bin");
    let mut raw = [0xabu8; 20];
    let mut hash = [0xcdu8; 20];
    unsafe {
        let cert = raw.as_mut_ptr().add(1).cast::<LPVOID>();
        let size = raw.as_mut_ptr().add(13).cast::<u32>();
        assert_eq!(
            MsiGetFileSignatureInformationA(null(), 0, cert, null_mut(), size),
            E_INVALIDARG
        );
        assert_eq!(
            MsiGetFileSignatureInformationW(path.as_ptr(), 0, cert, hash.as_mut_ptr(), null_mut()),
            E_INVALIDARG
        );
        assert_eq!(
            MsiGetFileSignatureInformationW(path.as_ptr(), 2, cert, null_mut(), size),
            E_INVALIDARG
        );
        assert_eq!(raw, [0xab; 20]);
        size.write_unaligned(hash.len() as u32);
        let mut run = || {
            cert.write_unaligned(0xcdusize as LPVOID);
            let hr =
                MsiGetFileSignatureInformationW(path.as_ptr(), 1, cert, hash.as_mut_ptr(), size);
            assert!(cert.read_unaligned().is_null());
            assert_eq!(size.read_unaligned(), hash.len() as u32);
            assert_eq!(hash, [0xcd; 20]);
            hr
        };
        assert_eq!(run(), FILE_ERROR);
        std::fs::write(&host, b"plain text").unwrap();
        assert_eq!(run(), FAILED);
        let mut pe = vec![0; 512];
        pe[..2].copy_from_slice(b"MZ");
        pe[60] = 64;
        pe[64..68].copy_from_slice(b"PE\0\0");
        pe[88..90].copy_from_slice(&0x020bu16.to_le_bytes());
        std::fs::write(&host, pe).unwrap();
        assert_eq!(run(), NO_SIGNATURE);
        std::fs::write(&host, PKCS7_SIGNED_DER).unwrap();
        assert_ne!(run(), S_OK);
        assert_eq!([raw[0], raw[9], raw[12], raw[17]], [0xab; 4]);
    }
}

#[test]
fn encrypted_hash_boundaries_and_certificate_ownership_outlive_provider_state() {
    unsafe {
        // Exercise the extraction layer with the Crypt32 self-signed test
        // certificate only. The exported API rejects this untrusted chain.
        let mut cert = null_mut();
        let mut hash = [0xa5u8; 1024];
        let mut size = 1;
        let result = with_provider(PKCS7_SIGNED_DER, |policy, state| {
            assert_ne!(policy, S_OK);
            assert!(!state.is_null());
            assert_eq!(
                extract(state, &mut cert, hash.as_mut_ptr(), &mut size),
                MORE
            );
            assert!(cert.is_null());
            assert!(size > 1 && size < 1024);
            assert_eq!(hash, [0xa5; 1024]);
            extract(state, &mut cert, hash.as_mut_ptr(), &mut size)
        });
        assert_eq!(result, S_OK);
        assert!(!cert.is_null());
        let first = cert.cast::<wintrust::CertContext>();
        let len = addr_of!((*first).cb_cert_encoded).read_unaligned() as usize;
        let bytes = addr_of!((*first).pb_cert_encoded).read_unaligned();
        assert!(len > 0 && !bytes.is_null());
        let encoded = std::slice::from_raw_parts(bytes, len);
        assert!(PKCS7_SIGNED_DER.windows(len).any(|part| part == encoded));
        assert!(PKCS7_SIGNED_DER
            .windows(size as usize)
            .any(|part| part == &hash[..size as usize]));
        assert_eq!(hash[size as usize], 0xa5);
        assert_eq!(crypt32::CertFreeCertificateContext(cert), TRUE);
    }
}
