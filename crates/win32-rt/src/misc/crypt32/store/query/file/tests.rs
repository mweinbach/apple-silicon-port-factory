use super::*;
use crate::misc::crypt32::{
    tests::test_vectors::RSA2048_CA_DER, CertCloseStore, CertFreeCertificateContext, CryptMsgClose,
    CryptQueryObject,
};

fn query(wanted: u32) -> Query {
    Query {
        wanted,
        encoding: null_mut(),
        content: null_mut(),
        format: null_mut(),
        store: null_mut(),
        message: null_mut(),
        context: null_mut(),
    }
}

#[test]
fn filename_and_blob_dispatch_agree_for_a_public_certificate_and_serialized_store() {
    unsafe {
        let mut content = 0;
        let mut store = null_mut();
        let mut context = null_mut();
        let bytes = RSA2048_CA_DER;
        let mut q = query(1 << CERT_QUERY_CONTENT_CERT);
        q.content = &mut content;
        q.store = &mut store;
        q.context = &mut context;
        assert_eq!(
            q.from_source(
                bytes.len() as u64,
                CERT_QUERY_FORMAT_FLAG_BINARY,
                |offset, out| {
                    out.copy_from_slice(&bytes[offset..offset + out.len()]);
                    Ok(())
                },
                || unreachable!()
            ),
            Ok(TRUE)
        );
        assert_eq!(content, CERT_QUERY_CONTENT_CERT);
        assert!(!store.is_null() && !context.is_null());
        assert_eq!(CertCloseStore(store, 0), TRUE);
        assert_eq!(CertFreeCertificateContext(context), TRUE);

        let stream = [serialize::HEADER.as_slice(), &[0; 12]].concat();
        let mut q = query(1 << SERIALIZED_STORE);
        let mut second = null_mut();
        q.content = &mut content;
        q.store = &mut second;
        assert_eq!(
            q.from_source(
                stream.len() as u64,
                CERT_QUERY_FORMAT_FLAG_BINARY,
                |offset, out| {
                    out.copy_from_slice(&stream[offset..offset + out.len()]);
                    Ok(())
                },
                || unreachable!()
            ),
            Ok(TRUE)
        );
        assert_eq!(content, SERIALIZED_STORE);
        assert!(!second.is_null());
        assert_eq!(CertCloseStore(second, 0), TRUE);
    }
}

#[test]
fn large_pe_query_requests_only_the_sip_payload_and_rejects_extra_nonpadding_data() {
    unsafe {
        // A public SignedData ContentInfo with no members or signers. This
        // fixture exercises object classification only.
        const EMPTY: &[u8] = &[
            0x30, 0x23, 6, 9, 42, 134, 72, 134, 247, 13, 1, 7, 2, 0xa0, 0x16, 0x30, 0x14, 2, 1, 1,
            0x31, 0, 0x30, 0x0b, 6, 9, 42, 134, 72, 134, 247, 13, 1, 7, 1, 0x31, 0,
        ];
        let mut content = 0;
        let mut msg = null_mut();
        let mut q = query(1 << CERT_QUERY_CONTENT_PKCS7_SIGNED_EMBED);
        q.content = &mut content;
        q.message = &mut msg;
        let read = |at: usize, out: &mut [u8]| {
            assert_eq!((at, out.len()), (0, 2));
            out.copy_from_slice(b"MZ");
            Ok(())
        };
        for bad in [vec![1], vec![0; 8]] {
            assert_eq!(
                q.from_source(0x1_0000_0000, CERT_QUERY_FORMAT_FLAG_BINARY, read, || Ok([
                    EMPTY, &bad
                ]
                .concat())),
                Err(CRYPT_E_NO_MATCH)
            );
            assert!(msg.is_null());
        }
        assert_eq!(
            q.from_source(0x1_0000_0000, CERT_QUERY_FORMAT_FLAG_BINARY, read, || Ok([
                EMPTY, &[0; 3]
            ]
            .concat())),
            Ok(TRUE)
        );
        assert_eq!(content, CERT_QUERY_CONTENT_PKCS7_SIGNED_EMBED);
        assert!(!msg.is_null());
        assert_eq!(CryptMsgClose(msg), TRUE);
    }
}

#[test]
fn version_probe_skips_payload_and_never_loads_or_returns_a_store() {
    unsafe {
        let prefix = [0x30, 0x84, 0x08, 0, 0, 0, 2, 1, 3];
        let mut content = 0;
        let mut q = query(1 << PFX);
        q.content = &mut content;
        let read = |at: usize, out: &mut [u8]| {
            out.copy_from_slice(&prefix[at..at + out.len()]);
            Ok(())
        };
        assert_eq!(
            q.from_source(
                6 + (1 << 27),
                CERT_QUERY_FORMAT_FLAG_BINARY,
                read,
                || unreachable!()
            ),
            Ok(TRUE)
        );
        assert_eq!(content, PFX);
        q.wanted = 1 << PFX_AND_LOAD;
        assert_eq!(
            q.from_source(
                6 + (1 << 27),
                CERT_QUERY_FORMAT_FLAG_BINARY,
                read,
                || unreachable!()
            ),
            Ok(FALSE)
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_NOT_SUPPORTED);
        let packet = [0x30u8, 5, 2, 1, 3, 0x30, 0];
        let blob = CryptDataBlob {
            cb_data: packet.len() as u32,
            pb_data: packet.as_ptr(),
        };
        let mut handle = 1usize as *mut c_void;
        let mut message = handle;
        let mut context = handle;
        assert_eq!(
            CryptQueryObject(
                CERT_QUERY_OBJECT_BLOB,
                std::ptr::from_ref(&blob).cast(),
                1 << PFX,
                CERT_QUERY_FORMAT_FLAG_BINARY,
                0,
                null_mut(),
                &mut content,
                null_mut(),
                &mut handle,
                &mut message,
                &mut context
            ),
            TRUE
        );
        assert_eq!(content, PFX);
        assert!(handle.is_null() && message.is_null() && context.is_null());
    }
}

#[test]
fn invalid_file_names_and_overlapping_return_slots_fail_before_ownership_transfer() {
    unsafe {
        let name = crate::strings::to_wide_z(r"C:\..\outside.cer");
        let mut store = 1usize as *mut c_void;
        assert_eq!(
            CryptQueryObject(
                CERT_QUERY_OBJECT_FILE,
                name.as_ptr().cast(),
                1 << CERT_QUERY_CONTENT_CERT,
                CERT_QUERY_FORMAT_FLAG_BINARY,
                0,
                null_mut(),
                null_mut(),
                null_mut(),
                &mut store,
                null_mut(),
                null_mut()
            ),
            FALSE
        );
        assert!(store.is_null());
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_NAME);
        let mut out = [0x7au8; 24];
        assert_eq!(
            CryptQueryObject(
                CERT_QUERY_OBJECT_FILE,
                name.as_ptr().cast(),
                1 << CERT_QUERY_CONTENT_CERT,
                CERT_QUERY_FORMAT_FLAG_BINARY,
                0,
                null_mut(),
                null_mut(),
                null_mut(),
                out.as_mut_ptr().add(1).cast(),
                out.as_mut_ptr().add(7).cast(),
                null_mut()
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), E_INVALIDARG as u32);
        assert_eq!(out, [0x7a; 24]);
    }
}
