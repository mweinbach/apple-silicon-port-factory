use super::*;
use crate::misc::crypt32::tests::test_vectors::CATALOG_CTL_SIGNED_DER;
use crate::misc::wintrust::parse_standalone_pkcs7_info;
use crate::teb::last_error;

unsafe fn put(record: Guest, offset: usize, p: *const u8) {
    record.put_ptr(offset, Guest::new(p)).unwrap();
}

unsafe fn memory_store() -> DefaultStore {
    let handle = crypt32::CertOpenStore(2 as *const u8, 0, 0, 0, null_mut());
    assert!(!handle.is_null());
    DefaultStore(handle)
}

#[test]
fn signed_membership_requires_exact_signer_usage_and_subject_and_transfers_contexts() {
    unsafe {
        let ctl = memory_store();
        let signers = memory_store();
        let input = CATALOG_CTL_SIGNED_DER;
        assert_eq!(
            crypt32::CertAddEncodedCTLToStore(
                ctl.0,
                ENCODING,
                input.as_ptr(),
                input.len() as u32,
                4,
                null_mut()
            ),
            1
        );
        let mut request = [0u8; 164];
        let object = Guest::new(request.as_mut_ptr().add(1));
        let usage = object.add(40).unwrap();
        let params = usage.add(16).unwrap();
        let id = crate::strings::to_wide_z("MEMBER01");
        put(object, 0, b"1.3.6.1.4.1.311.12.1.2\0".as_ptr());
        object.put_u32(24, id.len() as u32 * 2).unwrap();
        put(object, 32, id.as_ptr().cast());
        let purpose = b"1.3.6.1.4.1.311.12.1.1\0".as_ptr();
        usage.put_u32(0, 1).unwrap();
        put(usage, 8, (&purpose as *const *const u8).cast());
        params.put_u32(0, 56).unwrap();
        params.put_u32(8, 4).unwrap();
        put(params, 16, b"\x01\x02\x03\x04".as_ptr());
        params.put_u32(24, 1).unwrap();
        put(params, 32, (&ctl.0 as *const *mut c_void).cast());
        params.put_u32(40, 1).unwrap();
        put(params, 48, (&signers.0 as *const *mut c_void).cast());

        let mut status_bytes = [0u8; 50];
        status_bytes[0] = 0xa9;
        status_bytes[49] = 0x3f;
        let status = Guest::new(status_bytes.as_mut_ptr().add(1));
        status.put_u32(0, 48).unwrap();
        let ctl_out = params.add(56).unwrap();
        let signer_out = ctl_out.add(8).unwrap();
        status.put_ptr(16, ctl_out).unwrap();
        status.put_ptr(32, signer_out).unwrap();
        ctl_out.put_ptr(0, Guest(0x1111)).unwrap();
        signer_out.put_ptr(0, Guest(0x2222)).unwrap();
        let call = |flags| {
            CertDllVerifyCTLUsage(
                ENCODING,
                1,
                object.ptr(),
                usage.ptr(),
                flags,
                params.ptr(),
                status.ptr(),
            )
        };

        assert_eq!(call(TRUSTED_SIGNERS), 0);
        assert_eq!(last_error(), NO_SIGNER);
        assert_eq!(status.u32(4), Ok(NO_SIGNER));
        let parsed = parse_standalone_pkcs7_info(input).unwrap();
        assert_eq!(parsed.certs_der.len(), 1);
        let cert = &parsed.certs_der[0];
        assert_eq!(
            crypt32::CertAddEncodedCertificateToStore(
                signers.0,
                1,
                cert.as_ptr(),
                cert.len() as u32,
                4,
                null_mut()
            ),
            1
        );
        // Merely providing a search store is not a designation of trust.
        assert_eq!(call(1), 0);
        assert_eq!(status.u32(4), Ok(NO_SIGNER));
        put(params, 16, b"\x01\x02\x03\x05".as_ptr());
        assert_eq!(call(3), 0);
        assert_eq!(status.u32(4), Ok(NOT_IN_CTL));
        put(params, 16, b"\x01\x02\x03\x04".as_ptr());
        object.put_u32(24, 2).unwrap();
        assert_eq!(call(3), 0);
        assert_eq!(status.u32(4), Ok(NOT_IN_CTL));
        object.put_u32(24, id.len() as u32 * 2).unwrap();
        usage.put_u32(0, 0).unwrap();
        assert_eq!(call(3), 0);
        assert_eq!(status.u32(4), Ok(NOT_IN_CTL));
        assert_eq!(ctl_out.pointer(0), Ok(Guest(0x1111)));
        assert_eq!(signer_out.pointer(0), Ok(Guest(0x2222)));

        assert_eq!(call(3 | ALLOW_MORE), 1);
        let list = ctl_out.pointer(0).unwrap();
        let signer = signer_out.pointer(0).unwrap();
        assert_eq!(
            list.pointer(8)
                .unwrap()
                .bytes(input.len(), MAX_BYTES)
                .unwrap(),
            input
        );
        assert_eq!(
            signer
                .pointer(8)
                .unwrap()
                .bytes(cert.len(), MAX_BYTES)
                .unwrap(),
            *cert
        );
        assert_eq!(crypt32::CertFreeCTLContext(list.ptr()), 1);
        assert_eq!(crypt32::CertFreeCertificateContext(signer.ptr()), 1);
        assert_eq!(status.u32(4), Ok(0));
        assert_eq!(status.u32(24), Ok(0));
        assert_eq!(status.u32(40), Ok(0));
        assert_eq!((status_bytes[0], status_bytes[49]), (0xa9, 0x3f));
    }
}

#[test]
fn altered_ctl_and_invalid_status_do_not_publish_signers() {
    unsafe {
        let mut status = [0x7eu8; 48];
        let out = Guest::new(status.as_mut_ptr());
        out.put_u32(0, 40).unwrap();
        assert_eq!(
            CertDllVerifyCTLUsage(
                ENCODING,
                1,
                null_mut(),
                null_mut(),
                0,
                null_mut(),
                out.ptr()
            ),
            0
        );
        assert_eq!(last_error(), INVALID);
        assert!(status[4..].iter().all(|&x| x == 0x7e));

        let signers = memory_store();
        let signer = parse_standalone_pkcs7_info(CATALOG_CTL_SIGNED_DER)
            .unwrap()
            .certs_der
            .remove(0);
        assert_eq!(
            crypt32::CertAddEncodedCertificateToStore(
                signers.0,
                1,
                signer.as_ptr(),
                signer.len() as u32,
                4,
                null_mut()
            ),
            1
        );
        let stores = [Guest::new(signers.0)];
        let mut query = Query {
            subject: Subject::Identifier(
                "1.3.6.1.4.1.311.12.1.2".into(),
                crate::strings::to_wide_z("MEMBER01")
                    .into_iter()
                    .flat_map(u16::to_le_bytes)
                    .collect(),
            ),
            usages: ["1.3.6.1.4.1.311.12.1.1".into()].into_iter().collect(),
            more: false,
            list: None,
            now: 134_200_000_000_000_000,
        };
        let verify =
            |bytes: &[u8], query: &Query| ctl::verify(bytes, query, Some(&stores)).map(|m| m.index);
        assert_eq!(verify(CATALOG_CTL_SIGNED_DER, &query), Ok(0));
        let mut altered = CATALOG_CTL_SIGNED_DER.to_vec();
        *altered.last_mut().unwrap() ^= 1;
        assert_eq!(verify(&altered, &query), Err(NO_SIGNER));
        query.now = 1;
        assert_eq!(verify(CATALOG_CTL_SIGNED_DER, &query), Err(OFFLINE));
    }
}
