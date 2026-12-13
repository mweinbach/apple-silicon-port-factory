#[path = "test_vectors.rs"]
pub(crate) mod test_vectors;

use super::asn1::{
    encode_der_tlv, CertAltNameEntry, CertAltNameInfo, CertBasicConstraints2Info, CertEccSignature,
    CertEnhkeyUsage, CertNameInfo, CertRdn, CertRdnAttr, CRYPT_STRING_BASE64,
    CRYPT_STRING_BASE64HEADER, CRYPT_STRING_BASE64REQUESTHEADER, CRYPT_STRING_BASE64URI,
    CRYPT_STRING_BASE64X509CRLHEADER, CRYPT_STRING_BASE64_ANY, CRYPT_STRING_HEX,
    CRYPT_STRING_HEXADDR, CRYPT_STRING_HEXASCII, CRYPT_STRING_HEXASCIIADDR, CRYPT_STRING_HEXRAW,
    CRYPT_STRING_HEX_ANY, PKCS_7_ASN_ENCODING, X509_ALTERNATE_NAME, X509_ASN_ENCODING,
    X509_BASIC_CONSTRAINTS2, X509_ECC_SIGNATURE, X509_ENHANCED_KEY_USAGE, X509_NAME,
};
use super::chain::{
    CertChainPolicyPara, CertChainPolicyStatus, SslExtraCertChainPolicyPara,
    CERT_CHAIN_POLICY_ALLOW_UNKNOWN_CA_FLAG, CERT_CHAIN_POLICY_AUTHENTICODE,
    CERT_CHAIN_POLICY_BASE, CERT_CHAIN_POLICY_IGNORE_NOT_TIME_VALID_FLAG, CERT_CHAIN_POLICY_SSL,
};
use super::store::{
    CERT_FIND_ANY, CERT_FIND_EXISTING, CERT_FIND_ISSUER_STR_A, CERT_FIND_ISSUER_STR_W,
    CERT_FIND_MD5_HASH, CERT_FIND_SHA1_HASH, CERT_FIND_SUBJECT_CERT, CERT_FIND_SUBJECT_STR_A,
    CERT_FIND_SUBJECT_STR_W, CERT_QUERY_CONTENT_PKCS7_SIGNED_EMBED, CERT_QUERY_FORMAT_BINARY,
    CERT_QUERY_FORMAT_FLAG_BINARY, CERT_QUERY_OBJECT_BLOB, CERT_STORE_ADD_NEW,
    CERT_STORE_PROV_SYSTEM_A, CERT_STORE_PROV_SYSTEM_REGISTRY_W, CERT_STORE_PROV_SYSTEM_W,
    CERT_SYSTEM_STORE_CURRENT_USER, CMSG_SIGNER_COUNT_PARAM, CMSG_SIGNER_INFO_PARAM,
};
use super::*;
use crate::misc::wintrust::{self, CertContext, CertInfo, CmsgSignerInfo, CryptDataBlob};
use crate::net_tls::{
    SECURITY_FLAG_IGNORE_CERT_DATE_INVALID, SECURITY_FLAG_IGNORE_UNKNOWN_CA,
};

#[test]
fn crypt_string_to_binary_base64_and_pem() {
    unsafe {
        let b64 = b"SGVsbG8gV29ybGQ=\0";
        let mut len = 0u32;
        assert_eq!(
            CryptStringToBinaryA(
                b64.as_ptr(),
                0,
                CRYPT_STRING_BASE64,
                std::ptr::null_mut(),
                &mut len,
                std::ptr::null_mut(),
                std::ptr::null_mut()
            ),
            TRUE
        );
        assert_eq!(len, 11);
        let mut out = vec![0u8; len as usize];
        assert_eq!(
            CryptStringToBinaryA(
                b64.as_ptr(),
                0,
                CRYPT_STRING_BASE64,
                out.as_mut_ptr(),
                &mut len,
                std::ptr::null_mut(),
                std::ptr::null_mut()
            ),
            TRUE
        );
        assert_eq!(&out, b"Hello World");

        let pem = b"-----BEGIN CERTIFICATE-----\nSGVsbG8=\n-----END CERTIFICATE-----\0";
        let mut plen = 0u32;
        let mut pflags = 0u32;
        assert_eq!(
            CryptStringToBinaryA(
                pem.as_ptr(),
                0,
                CRYPT_STRING_BASE64_ANY,
                std::ptr::null_mut(),
                &mut plen,
                std::ptr::null_mut(),
                &mut pflags
            ),
            TRUE
        );
        assert_eq!(plen, 5);
        assert_eq!(pflags, CRYPT_STRING_BASE64HEADER);
        let mut pout = vec![0u8; plen as usize];
        assert_eq!(
            CryptStringToBinaryA(
                pem.as_ptr(),
                0,
                CRYPT_STRING_BASE64_ANY,
                pout.as_mut_ptr(),
                &mut plen,
                std::ptr::null_mut(),
                std::ptr::null_mut()
            ),
            TRUE
        );
        assert_eq!(&pout, b"Hello");
    }
}

#[test]
fn abi_layouts_match_win64() {
    assert_eq!(std::mem::size_of::<CertChainPolicyPara>(), 16);
    assert_eq!(
        std::mem::offset_of!(CertChainPolicyPara, pv_extra_policy_para),
        8
    );
    assert_eq!(std::mem::size_of::<CertChainPolicyStatus>(), 24);
    assert_eq!(std::mem::offset_of!(CertChainPolicyStatus, dw_error), 4);
    assert_eq!(std::mem::size_of::<SslExtraCertChainPolicyPara>(), 24);
    assert_eq!(
        std::mem::offset_of!(SslExtraCertChainPolicyPara, fdw_checks),
        8
    );
    assert_eq!(
        std::mem::offset_of!(SslExtraCertChainPolicyPara, pwsz_server_name),
        16
    );
    assert_eq!(std::mem::size_of::<CmsgSignerInfo>(), 0x88);
}

#[test]
fn crypt_query_object_and_signer_lookup() {
    fn der(tag: u8, val: &[u8]) -> Vec<u8> {
        encode_der_tlv(tag, val)
    }
    // Build a synthetic X.509 cert (CN="Test Publisher", serial=0x01020304)
    let cn_atv = der(
        0x30,
        &[der(0x06, &[0x55, 0x04, 0x03]), der(0x0C, b"Test Publisher")].concat(),
    );
    let dn = der(0x30, &der(0x31, &cn_atv));
    let alg_sha256_rsa = der(
        0x30,
        &[
            der(
                0x06,
                &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0B],
            ),
            der(0x05, &[]),
        ]
        .concat(),
    );
    let validity = der(
        0x30,
        &[der(0x17, b"250101000000Z"), der(0x17, b"350101000000Z")].concat(),
    );
    let spki = der(
        0x30,
        &[
            der(
                0x30,
                &[
                    der(
                        0x06,
                        &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01],
                    ),
                    der(0x05, &[]),
                ]
                .concat(),
            ),
            der(0x03, &[0x00, 0x30, 0x06, 0x02, 0x01, 0x05, 0x02, 0x01, 0x03]),
        ]
        .concat(),
    );
    let serial_der = der(0x02, &[0x01, 0x02, 0x03, 0x04]);
    let tbs = der(
        0x30,
        &[
            der(0xA0, &der(0x02, &[0x02])),
            serial_der.clone(),
            alg_sha256_rsa.clone(),
            dn.clone(),
            validity,
            dn.clone(),
            spki,
        ]
        .concat(),
    );
    let cert_der = der(
        0x30,
        &[tbs, alg_sha256_rsa, der(0x03, &[0x00, 0xAA, 0xBB])].concat(),
    );

    // Build PKCS#7 SignedData ContentInfo containing cert_der + SignerInfo
    let sha256_alg = der(
        0x30,
        &der(
            0x06,
            &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01],
        ),
    );
    let rsa_alg = der(
        0x30,
        &der(
            0x06,
            &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01],
        ),
    );
    let signer_info = der(
        0x30,
        &[
            der(0x02, &[0x01]),
            der(0x30, &[dn.clone(), serial_der].concat()),
            sha256_alg.clone(),
            rsa_alg,
            der(0x04, &[0xDE, 0xAD, 0xBE, 0xEF]),
        ]
        .concat(),
    );
    let signed_data = der(
        0x30,
        &[
            der(0x02, &[0x01]),
            der(0x31, &sha256_alg),
            der(
                0x30,
                &der(
                    0x06,
                    &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x01],
                ),
            ),
            der(0xA0, &cert_der),
            der(0x31, &signer_info),
        ]
        .concat(),
    );
    let pkcs7 = der(
        0x30,
        &[
            der(
                0x06,
                &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x02],
            ),
            der(0xA0, &signed_data),
        ]
        .concat(),
    );

    // Embed PKCS#7 inside a minimal PE32+ image security directory
    let mut pe = vec![0u8; 0x200];
    pe[0..2].copy_from_slice(b"MZ");
    pe[0x3C..0x40].copy_from_slice(&0x80u32.to_le_bytes());
    pe[0x80..0x84].copy_from_slice(b"PE\0\0");
    pe[0x98..0x9A].copy_from_slice(&0x20Bu16.to_le_bytes());
    let win_cert_len = (8 + pkcs7.len()) as u32;
    let sec_off = 0x200u32;
    let sec_dir_off = 0x98 + 112 + 4 * 8;
    pe[sec_dir_off..sec_dir_off + 4].copy_from_slice(&sec_off.to_le_bytes());
    pe[sec_dir_off + 4..sec_dir_off + 8].copy_from_slice(&win_cert_len.to_le_bytes());
    pe.extend_from_slice(&win_cert_len.to_le_bytes());
    pe.extend_from_slice(&0x0200u16.to_le_bytes()); // WIN_CERT_REVISION_2_0
    pe.extend_from_slice(&0x0002u16.to_le_bytes()); // WIN_CERT_TYPE_PKCS_SIGNED_DATA
    pe.extend_from_slice(&pkcs7);

    unsafe {
        let blob = CryptDataBlob {
            cb_data: pe.len() as u32,
            pb_data: pe.as_ptr(),
        };
        let mut enc = 0u32;
        let mut content = 0u32;
        let mut format = 0u32;
        let mut h_store = std::ptr::null_mut();
        let mut h_msg = std::ptr::null_mut();
        assert_eq!(
            CryptQueryObject(
                CERT_QUERY_OBJECT_BLOB,
                &blob as *const CryptDataBlob as *const c_void,
                1u32 << CERT_QUERY_CONTENT_PKCS7_SIGNED_EMBED,
                CERT_QUERY_FORMAT_FLAG_BINARY,
                0,
                &mut enc,
                &mut content,
                &mut format,
                &mut h_store,
                &mut h_msg,
                std::ptr::null_mut(),
            ),
            TRUE
        );
        assert_eq!(enc, X509_ASN_ENCODING | PKCS_7_ASN_ENCODING);
        assert_eq!(content, CERT_QUERY_CONTENT_PKCS7_SIGNED_EMBED);
        assert_eq!(format, CERT_QUERY_FORMAT_BINARY);
        assert!(!h_store.is_null());
        assert!(!h_msg.is_null());

        let mut signer_count = 0u32;
        let mut cb = 4u32;
        assert_eq!(
            CryptMsgGetParam(
                h_msg,
                CMSG_SIGNER_COUNT_PARAM,
                0,
                &mut signer_count as *mut u32 as *mut c_void,
                &mut cb,
            ),
            TRUE
        );
        assert_eq!(signer_count, 1);

        let mut si_len = 0u32;
        assert_eq!(
            CryptMsgGetParam(
                h_msg,
                CMSG_SIGNER_INFO_PARAM,
                0,
                std::ptr::null_mut(),
                &mut si_len
            ),
            TRUE
        );
        assert!(si_len as usize > std::mem::size_of::<CmsgSignerInfo>());
        let mut si_buf = vec![0u8; si_len as usize];
        assert_eq!(
            CryptMsgGetParam(
                h_msg,
                CMSG_SIGNER_INFO_PARAM,
                0,
                si_buf.as_mut_ptr() as *mut c_void,
                &mut si_len,
            ),
            TRUE
        );
        let si = std::ptr::read_unaligned(si_buf.as_ptr() as *const CmsgSignerInfo);
        assert_eq!(
            crate::strings::from_ansi(si.hash_algorithm.psz_obj_id),
            "2.16.840.1.101.3.4.2.1"
        );

        // KB 323809 lookup via CertFindCertificateInStore(CERT_FIND_SUBJECT_CERT)
        let mut query_ci: CertInfo = std::mem::zeroed();
        query_ci.issuer = si.issuer;
        query_ci.serial_number = si.serial_number;
        let found = CertFindCertificateInStore(
            h_store,
            enc,
            0,
            CERT_FIND_SUBJECT_CERT,
            &query_ci as *const CertInfo as *const c_void,
            std::ptr::null_mut(),
        );
        assert!(!found.is_null());
        let mut wbuf = [0u16; 64];
        let n = CertGetNameStringW(found, 4, 0, std::ptr::null_mut(), wbuf.as_mut_ptr(), 64);
        assert!(n > 1);
        assert_eq!(crate::strings::from_wide(wbuf.as_ptr()), "Test Publisher");

        // Also verify subject string search
        let needle = crate::strings::to_wide_z("publisher");
        let found2 = CertFindCertificateInStore(
            h_store,
            enc,
            0,
            CERT_FIND_SUBJECT_STR_W,
            needle.as_ptr() as *const c_void,
            std::ptr::null_mut(),
        );
        assert!(!found2.is_null());
        assert_eq!(CertFreeCertificateContext(found2), TRUE);
        assert_eq!(CertFreeCertificateContext(found), TRUE);
        assert_eq!(CertCloseStore(h_store, 0), TRUE);
        assert_eq!(CryptMsgClose(h_msg), TRUE);

        // Honest failure on unsigned blob
        let unsigned = CryptDataBlob {
            cb_data: 16,
            pb_data: b"unsigned payload".as_ptr(),
        };
        assert_eq!(
            CryptQueryObject(
                CERT_QUERY_OBJECT_BLOB,
                &unsigned as *const CryptDataBlob as *const c_void,
                1u32 << CERT_QUERY_CONTENT_PKCS7_SIGNED_EMBED,
                CERT_QUERY_FORMAT_FLAG_BINARY,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            FALSE
        );
    }
}

fn build_synthetic_cert(
    cn: &str,
    issuer_cn: &str,
    not_before: &[u8],
    not_after: &[u8],
    san_dns: Option<&str>,
    eku_oids: &[&[u8]],
) -> Vec<u8> {
    let mk_dn = |s: &str| {
        let atv = encode_der_tlv(
            0x30,
            &[
                encode_der_tlv(0x06, &[0x55, 0x04, 0x03]),
                encode_der_tlv(0x0C, s.as_bytes()),
            ]
            .concat(),
        );
        encode_der_tlv(0x30, &encode_der_tlv(0x31, &atv))
    };
    let alg = encode_der_tlv(
        0x30,
        &[
            encode_der_tlv(
                0x06,
                &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0B],
            ),
            encode_der_tlv(0x05, &[]),
        ]
        .concat(),
    );
    let validity = encode_der_tlv(
        0x30,
        &[
            encode_der_tlv(0x17, not_before),
            encode_der_tlv(0x17, not_after),
        ]
        .concat(),
    );
    let spki = encode_der_tlv(
        0x30,
        &[
            encode_der_tlv(
                0x30,
                &[
                    encode_der_tlv(
                        0x06,
                        &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01],
                    ),
                    encode_der_tlv(0x05, &[]),
                ]
                .concat(),
            ),
            encode_der_tlv(
                0x03,
                &[0x00, 0x30, 0x06, 0x02, 0x01, 0x05, 0x02, 0x01, 0x03],
            ),
        ]
        .concat(),
    );
    let mut exts = Vec::new();
    if let Some(dns) = san_dns {
        let san_val = encode_der_tlv(0x30, &encode_der_tlv(0x82, dns.as_bytes()));
        let ext = encode_der_tlv(
            0x30,
            &[
                encode_der_tlv(0x06, &[0x55, 0x1D, 0x11]),
                encode_der_tlv(0x04, &san_val),
            ]
            .concat(),
        );
        exts.extend_from_slice(&ext);
    }
    if !eku_oids.is_empty() {
        let mut inner = Vec::new();
        for oid in eku_oids {
            inner.extend_from_slice(&encode_der_tlv(0x06, oid));
        }
        let eku_val = encode_der_tlv(0x30, &inner);
        let ext = encode_der_tlv(
            0x30,
            &[
                encode_der_tlv(0x06, &[0x55, 0x1D, 0x25]),
                encode_der_tlv(0x04, &eku_val),
            ]
            .concat(),
        );
        exts.extend_from_slice(&ext);
    }
    let mut tbs_parts = vec![
        encode_der_tlv(0xA0, &encode_der_tlv(0x02, &[0x02])),
        encode_der_tlv(0x02, &[0x01, 0x23, 0x45]),
        alg.clone(),
        mk_dn(issuer_cn),
        validity,
        mk_dn(cn),
        spki,
    ];
    if !exts.is_empty() {
        tbs_parts.push(encode_der_tlv(0xA3, &encode_der_tlv(0x30, &exts)));
    }
    let tbs = encode_der_tlv(0x30, &tbs_parts.concat());
    encode_der_tlv(
        0x30,
        &[tbs, alg, encode_der_tlv(0x03, &[0x00, 0x11, 0x22, 0x33])].concat(),
    )
}

#[test]
fn cert_open_store_system_and_find_all_types() {
    unsafe {
        // Open SYSTEM_A("ROOT"), SYSTEM_W("CA"), SYSTEM_REGISTRY_W("ROOT"), and SYSTEM_A("MY")
        let root_a = CertOpenStore(
            CERT_STORE_PROV_SYSTEM_A as *const u8,
            X509_ASN_ENCODING,
            0,
            CERT_SYSTEM_STORE_CURRENT_USER,
            b"ROOT\0".as_ptr() as *const c_void,
        );
        assert!(!root_a.is_null());

        let ca_w_name = crate::strings::to_wide_z("CA");
        let ca_w = CertOpenStore(
            CERT_STORE_PROV_SYSTEM_W as *const u8,
            X509_ASN_ENCODING,
            0,
            CERT_SYSTEM_STORE_CURRENT_USER,
            ca_w_name.as_ptr() as *const c_void,
        );
        assert!(!ca_w.is_null());

        let root_w_name = crate::strings::to_wide_z("ROOT");
        let root_reg = CertOpenStore(
            CERT_STORE_PROV_SYSTEM_REGISTRY_W as *const u8,
            X509_ASN_ENCODING,
            0,
            CERT_SYSTEM_STORE_CURRENT_USER,
            root_w_name.as_ptr() as *const c_void,
        );
        assert!(!root_reg.is_null());

        let my_store = CertOpenSystemStoreA(0, b"MY\0".as_ptr());
        assert!(!my_store.is_null());
        assert!(CertEnumCertificatesInStore(my_store, std::ptr::null_mut()).is_null());

        // Verify all webpki-roots are seeded & enumerable in ROOT
        let mut count = 0usize;
        let mut cur = std::ptr::null_mut();
        let mut first_der = Vec::new();
        loop {
            cur = CertEnumCertificatesInStore(root_a, cur);
            if cur.is_null() {
                break;
            }
            if first_der.is_empty() {
                let cc = std::ptr::read_unaligned(cur as *const CertContext);
                first_der =
                    std::slice::from_raw_parts(cc.pb_cert_encoded, cc.cb_cert_encoded as usize)
                        .to_vec();
            }
            count += 1;
        }
        // Verify ROOT includes at least all embedded webpki-roots (plus macOS system roots on macOS)
        assert!(count >= webpki_roots::TLS_SERVER_ROOTS.len());
        assert!(count > 100);

        // CERT_FIND_ANY
        let any_c = CertFindCertificateInStore(
            root_a,
            X509_ASN_ENCODING,
            0,
            CERT_FIND_ANY,
            std::ptr::null(),
            std::ptr::null_mut(),
        );
        assert!(!any_c.is_null());

        // CERT_FIND_SUBJECT_STR_A & CERT_FIND_SUBJECT_STR_W (DigiCert is always in webpki-roots)
        let by_subj_a = CertFindCertificateInStore(
            root_a,
            X509_ASN_ENCODING,
            0,
            CERT_FIND_SUBJECT_STR_A,
            b"DigiCert\0".as_ptr() as *const c_void,
            std::ptr::null_mut(),
        );
        assert!(!by_subj_a.is_null());
        let digi_w = crate::strings::to_wide_z("DigiCert");
        let by_subj_w = CertFindCertificateInStore(
            ca_w,
            X509_ASN_ENCODING,
            0,
            CERT_FIND_SUBJECT_STR_W,
            digi_w.as_ptr() as *const c_void,
            std::ptr::null_mut(),
        );
        assert!(!by_subj_w.is_null());

        // CERT_FIND_ISSUER_STR_A & CERT_FIND_ISSUER_STR_W
        let by_iss_a = CertFindCertificateInStore(
            root_reg,
            X509_ASN_ENCODING,
            0,
            CERT_FIND_ISSUER_STR_A,
            b"DigiCert\0".as_ptr() as *const c_void,
            std::ptr::null_mut(),
        );
        assert!(!by_iss_a.is_null());
        let by_iss_w = CertFindCertificateInStore(
            root_reg,
            X509_ASN_ENCODING,
            0,
            CERT_FIND_ISSUER_STR_W,
            digi_w.as_ptr() as *const c_void,
            std::ptr::null_mut(),
        );
        assert!(!by_iss_w.is_null());

        // CERT_FIND_SHA1_HASH & CERT_FIND_MD5_HASH & CERT_FIND_EXISTING
        let sha1 = crate::misc::bcrypt::Digest::Sha1.hash(&first_der);
        let sha1_blob = CryptDataBlob {
            cb_data: sha1.len() as u32,
            pb_data: sha1.as_ptr(),
        };
        let by_sha1 = CertFindCertificateInStore(
            root_a,
            X509_ASN_ENCODING,
            0,
            CERT_FIND_SHA1_HASH,
            &sha1_blob as *const _ as *const c_void,
            std::ptr::null_mut(),
        );
        assert!(!by_sha1.is_null());

        let md5 = crate::misc::bcrypt::Digest::Md5.hash(&first_der);
        let md5_blob = CryptDataBlob {
            cb_data: md5.len() as u32,
            pb_data: md5.as_ptr(),
        };
        let by_md5 = CertFindCertificateInStore(
            root_a,
            X509_ASN_ENCODING,
            0,
            CERT_FIND_MD5_HASH,
            &md5_blob as *const _ as *const c_void,
            std::ptr::null_mut(),
        );
        assert!(!by_md5.is_null());

        let by_existing = CertFindCertificateInStore(
            root_a,
            X509_ASN_ENCODING,
            0,
            CERT_FIND_EXISTING,
            by_sha1,
            std::ptr::null_mut(),
        );
        assert!(!by_existing.is_null());

        // Add & delete from MY store
        let mut stored_ctx = std::ptr::null_mut();
        assert_eq!(
            CertAddCertificateContextToStore(
                my_store,
                by_sha1,
                CERT_STORE_ADD_NEW,
                &mut stored_ctx
            ),
            TRUE
        );
        assert!(!stored_ctx.is_null());
        assert_eq!(CertDeleteCertificateFromStore(stored_ctx), TRUE);
        assert!(CertEnumCertificatesInStore(my_store, std::ptr::null_mut()).is_null());

        for h in [
            any_c,
            by_subj_a,
            by_subj_w,
            by_iss_a,
            by_iss_w,
            by_sha1,
            by_md5,
            by_existing,
        ] {
            assert_eq!(CertFreeCertificateContext(h), TRUE);
        }
        for s in [root_a, ca_w, root_reg, my_store] {
            assert_eq!(CertCloseStore(s, 0), TRUE);
        }
    }
}

#[cfg(target_os = "macos")]
#[test]
fn macos_trust_settings_preserves_application_key_usage_and_error_constraints() {
    use super::chain::apple_trust::{classify_trust_settings_array, TrustSettingDecision};

    #[link(name = "CoreFoundation", kind = "framework")]
    extern "C" {
        static kCFAllocatorDefault: *const c_void;
        static kCFTypeArrayCallBacks: c_void;
        static kCFTypeDictionaryKeyCallBacks: c_void;
        static kCFTypeDictionaryValueCallBacks: c_void;
        fn CFRelease(cf: *const c_void);
        fn CFArrayCreate(
            allocator: *const c_void,
            values: *const *const c_void,
            num_values: isize,
            callbacks: *const u8,
        ) -> *const c_void;
        fn CFDictionaryCreate(
            allocator: *const c_void,
            keys: *const *const c_void,
            values: *const *const c_void,
            num_values: isize,
            key_callbacks: *const u8,
            value_callbacks: *const u8,
        ) -> *const c_void;
        fn CFNumberCreate(
            allocator: *const c_void,
            the_type: isize,
            value_ptr: *const c_void,
        ) -> *const c_void;
        fn CFStringCreateWithBytes(
            alloc: *const c_void,
            bytes: *const u8,
            num_bytes: isize,
            encoding: u32,
            is_external_representation: u8,
        ) -> *const c_void;
    }

    const K_CF_STRING_ENCODING_UTF8: u32 = 0x0800_0100;
    const K_CF_NUMBER_SINT32_TYPE: isize = 3;

    unsafe {
        let cf_str = |s: &str| -> *const c_void {
            CFStringCreateWithBytes(
                kCFAllocatorDefault,
                s.as_ptr(),
                s.len() as isize,
                K_CF_STRING_ENCODING_UTF8,
                0,
            )
        };
        let cf_i32 = |v: i32| -> *const c_void {
            CFNumberCreate(
                kCFAllocatorDefault,
                K_CF_NUMBER_SINT32_TYPE,
                &v as *const i32 as *const c_void,
            )
        };
        let classify_single_dict = |pairs: &[(&str, *const c_void)]| -> TrustSettingDecision {
            let mut ks = Vec::with_capacity(pairs.len());
            let mut vs = Vec::with_capacity(pairs.len());
            for &(k, v) in pairs {
                ks.push(cf_str(k));
                vs.push(v);
            }
            let dict = CFDictionaryCreate(
                kCFAllocatorDefault,
                ks.as_ptr(),
                vs.as_ptr(),
                pairs.len() as isize,
                std::ptr::addr_of!(kCFTypeDictionaryKeyCallBacks) as *const u8,
                std::ptr::addr_of!(kCFTypeDictionaryValueCallBacks) as *const u8,
            );
            let arr = CFArrayCreate(
                kCFAllocatorDefault,
                &dict,
                1,
                std::ptr::addr_of!(kCFTypeArrayCallBacks) as *const u8,
            );
            let res = classify_trust_settings_array(arr);
            CFRelease(arr);
            CFRelease(dict);
            for k in ks {
                CFRelease(k);
            }
            res
        };

        // Empty array -> unconditional Always Trust
        let empty_arr = CFArrayCreate(
            kCFAllocatorDefault,
            std::ptr::null(),
            0,
            std::ptr::addr_of!(kCFTypeArrayCallBacks) as *const u8,
        );
        assert_eq!(
            classify_trust_settings_array(empty_arr),
            TrustSettingDecision::UnconditionalTrustRoot
        );
        CFRelease(empty_arr);

        let n_trust_root = cf_i32(1);
        let n_trust_as_root = cf_i32(2);
        let n_deny = cf_i32(3);
        let n_key_use_any = cf_i32(-1);
        let n_key_use_sig = cf_i32(1);
        let n_allowed_err = cf_i32(-2147408880);
        let s_dummy = cf_str("com.example.app");

        // Unconstrained TrustRoot / TrustAsRoot / Deny / KeyUseAny
        assert_eq!(
            classify_single_dict(&[("kSecTrustSettingsResult", n_trust_root)]),
            TrustSettingDecision::UnconditionalTrustRoot
        );
        assert_eq!(
            classify_single_dict(&[
                ("kSecTrustSettingsResult", n_trust_as_root),
                ("kSecTrustSettingsKeyUsage", n_key_use_any),
            ]),
            TrustSettingDecision::UnconditionalTrustRoot
        );
        assert_eq!(
            classify_single_dict(&[("kSecTrustSettingsResult", n_deny)]),
            TrustSettingDecision::Denied
        );

        // Constrained by Application, restrictive KeyUsage, Policy, PolicyString, or AllowedError
        // MUST NOT be flattened into UnconditionalTrustRoot!
        assert_eq!(
            classify_single_dict(&[
                ("kSecTrustSettingsResult", n_trust_root),
                ("kSecTrustSettingsApplication", s_dummy),
            ]),
            TrustSettingDecision::PolicyRestrictedOrUnspecified
        );
        assert_eq!(
            classify_single_dict(&[
                ("kSecTrustSettingsResult", n_trust_root),
                ("kSecTrustSettingsKeyUsage", n_key_use_sig),
            ]),
            TrustSettingDecision::PolicyRestrictedOrUnspecified
        );
        assert_eq!(
            classify_single_dict(&[
                ("kSecTrustSettingsResult", n_trust_as_root),
                ("kSecTrustSettingsAllowedError", n_allowed_err),
            ]),
            TrustSettingDecision::PolicyRestrictedOrUnspecified
        );
        assert_eq!(
            classify_single_dict(&[
                ("kSecTrustSettingsResult", n_trust_root),
                ("kSecTrustSettingsPolicyString", s_dummy),
            ]),
            TrustSettingDecision::PolicyRestrictedOrUnspecified
        );

        // Policy- or application-scoped Deny MUST exclude the root from unconditional anchors
        // (even when the root is present in SecTrustCopyAnchorCertificates) so rustls never
        // bypasses policy-aware SecTrust distrust.
        let scoped_deny = classify_single_dict(&[
            ("kSecTrustSettingsResult", n_deny),
            ("kSecTrustSettingsApplication", s_dummy),
        ]);
        assert_eq!(scoped_deny, TrustSettingDecision::PolicyRestrictedOrUnspecified);

        // Multi-entry trust-settings array with a scoped Deny BEFORE an unconditional TrustRoot
        // fallback MUST also return PolicyRestrictedOrUnspecified (never UnconditionalTrustRoot),
        // so the scoped Deny is preserved and deferred to policy-aware SecTrust evaluation.
        let k_res_1 = cf_str("kSecTrustSettingsResult");
        let k_app_1 = cf_str("kSecTrustSettingsApplication");
        let d1_keys = [k_res_1, k_app_1];
        let d1_vals = [n_deny, s_dummy];
        let dict_scoped_deny = CFDictionaryCreate(
            kCFAllocatorDefault,
            d1_keys.as_ptr(),
            d1_vals.as_ptr(),
            2,
            std::ptr::addr_of!(kCFTypeDictionaryKeyCallBacks) as *const u8,
            std::ptr::addr_of!(kCFTypeDictionaryValueCallBacks) as *const u8,
        );
        let d2_keys = [k_res_1];
        let d2_vals = [n_trust_root];
        let dict_uncond_trust = CFDictionaryCreate(
            kCFAllocatorDefault,
            d2_keys.as_ptr(),
            d2_vals.as_ptr(),
            1,
            std::ptr::addr_of!(kCFTypeDictionaryKeyCallBacks) as *const u8,
            std::ptr::addr_of!(kCFTypeDictionaryValueCallBacks) as *const u8,
        );
        let mixed_dicts = [dict_scoped_deny, dict_uncond_trust];
        let mixed_arr = CFArrayCreate(
            kCFAllocatorDefault,
            mixed_dicts.as_ptr(),
            2,
            std::ptr::addr_of!(kCFTypeArrayCallBacks) as *const u8,
        );
        assert_eq!(
            classify_trust_settings_array(mixed_arr),
            TrustSettingDecision::PolicyRestrictedOrUnspecified,
            "mixed [scoped Deny, unconditional TrustRoot] array must defer to SecTrust"
        );
        CFRelease(mixed_arr);
        CFRelease(dict_scoped_deny);
        CFRelease(dict_uncond_trust);
        CFRelease(k_res_1);
        CFRelease(k_app_1);
        let root_ok = vec![0x30u8, 0x01];
        let root_scoped_deny = vec![0x30u8, 0x02];
        let root_uncond_deny = vec![0x30u8, 0x03];
        let root_custom_ok = vec![0x30u8, 0x04];
        let mut decisions = std::collections::HashMap::new();
        decisions.insert(root_scoped_deny.clone(), scoped_deny);
        decisions.insert(root_uncond_deny.clone(), TrustSettingDecision::Denied);
        decisions.insert(
            root_custom_ok.clone(),
            TrustSettingDecision::UnconditionalTrustRoot,
        );
        let (uncond, excl) = super::chain::apple_trust::filter_unconditional_anchors(
            vec![root_ok.clone(), root_scoped_deny.clone(), root_uncond_deny.clone()],
            &decisions,
        );
        assert!(uncond.contains(&root_ok));
        assert!(uncond.contains(&root_custom_ok));
        assert!(
            !uncond.contains(&root_scoped_deny),
            "policy-scoped Deny must NOT remain in unconditional roots"
        );
        assert!(!uncond.contains(&root_uncond_deny));
        assert!(excl.contains(&root_scoped_deny));
        assert!(excl.contains(&root_uncond_deny));
        // Application-scoped Deny must not unconditionally deny across all apps either
        assert_eq!(
            classify_single_dict(&[
                ("kSecTrustSettingsResult", n_deny),
                ("kSecTrustSettingsApplication", s_dummy),
            ]),
            TrustSettingDecision::PolicyRestrictedOrUnspecified
        );

        for obj in [
            n_trust_root,
            n_trust_as_root,
            n_deny,
            n_key_use_any,
            n_key_use_sig,
            n_allowed_err,
            s_dummy,
        ] {
            CFRelease(obj);
        }
    }
}

#[test]
fn cert_chain_revocation_flags_fail_closed_and_respect_ignore_flags() {
    use super::chain::{CRYPT_E_REVOCATION_OFFLINE, CERT_CHAIN_POLICY_ALLOW_UNKNOWN_CA_FLAG};
    const CERT_CHAIN_REVOCATION_CHECK_END_CERT: u32 = 0x1000_0000;
    const CERT_CHAIN_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT: u32 = 0x4000_0000;
    const CERT_CHAIN_REVOCATION_CHECK_CACHE_ONLY: u32 = 0x8000_0000;
    const CERT_TRUST_REVOCATION_STATUS_UNKNOWN: u32 = 0x0000_0040;
    const CERT_TRUST_IS_OFFLINE_REVOCATION: u32 = 0x0100_0000;
    const CERT_CHAIN_POLICY_IGNORE_END_REV_UNKNOWN_FLAG: u32 = 0x0000_0100;
    const CERT_CHAIN_POLICY_IGNORE_CA_REV_UNKNOWN_FLAG: u32 = 0x0000_0400;

    unsafe {
        let cs_der = build_synthetic_cert(
            "Revocation Test Signer",
            "Revocation Test Signer",
            b"200101000000Z",
            b"400101000000Z",
            None,
            &[&[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x03]],
        );
        let ctx = CertCreateCertificateContext(
            X509_ASN_ENCODING,
            cs_der.as_ptr(),
            cs_der.len() as u32,
        );
        assert!(!ctx.is_null());

        let mut chain: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                std::ptr::null_mut(),
                ctx,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                CERT_CHAIN_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT
                    | CERT_CHAIN_REVOCATION_CHECK_CACHE_ONLY,
                std::ptr::null_mut(),
                &mut chain,
            ),
            TRUE
        );
        assert!(!chain.is_null());
        let cc = std::ptr::read_unaligned(chain as *const crate::misc::wintrust::CertChainContext);
        assert_ne!(
            cc.trust_status.dw_error_status
                & (CERT_TRUST_REVOCATION_STATUS_UNKNOWN | CERT_TRUST_IS_OFFLINE_REVOCATION),
            0,
            "chain status must record unknown/offline revocation when positive check fails"
        );

        // Even with ALLOW_UNKNOWN_CA, AUTHENTICODE and BASE must fail closed on offline revocation
        let mut st: CertChainPolicyStatus = std::mem::zeroed();
        st.cb_size = std::mem::size_of::<CertChainPolicyStatus>() as u32;
        let para_ca_only = CertChainPolicyPara {
            cb_size: 16,
            dw_flags: CERT_CHAIN_POLICY_ALLOW_UNKNOWN_CA_FLAG,
            pv_extra_policy_para: std::ptr::null(),
        };
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_AUTHENTICODE as *const u8,
                chain,
                &para_ca_only as *const _ as *const c_void,
                &mut st as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(st.dw_error, CRYPT_E_REVOCATION_OFFLINE);

        // Ignoring only END_REV_UNKNOWN is insufficient for CHAIN_EXCLUDE_ROOT (needs CA too)
        let para_end_only = CertChainPolicyPara {
            cb_size: 16,
            dw_flags: CERT_CHAIN_POLICY_ALLOW_UNKNOWN_CA_FLAG
                | CERT_CHAIN_POLICY_IGNORE_END_REV_UNKNOWN_FLAG,
            pv_extra_policy_para: std::ptr::null(),
        };
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_AUTHENTICODE as *const u8,
                chain,
                &para_end_only as *const _ as *const c_void,
                &mut st as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(st.dw_error, CRYPT_E_REVOCATION_OFFLINE);

        // Ignoring both END and CA revocation unknown clears the offline revocation error
        let para_both = CertChainPolicyPara {
            cb_size: 16,
            dw_flags: CERT_CHAIN_POLICY_ALLOW_UNKNOWN_CA_FLAG
                | CERT_CHAIN_POLICY_IGNORE_END_REV_UNKNOWN_FLAG
                | CERT_CHAIN_POLICY_IGNORE_CA_REV_UNKNOWN_FLAG,
            pv_extra_policy_para: std::ptr::null(),
        };
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_AUTHENTICODE as *const u8,
                chain,
                &para_both as *const _ as *const c_void,
                &mut st as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(st.dw_error, 0);
        CertFreeCertificateChain(chain);

        // END_CERT mode fails closed until IGNORE_END_REV_UNKNOWN is explicitly passed
        let mut chain_end: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                std::ptr::null_mut(),
                ctx,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                CERT_CHAIN_REVOCATION_CHECK_END_CERT | CERT_CHAIN_REVOCATION_CHECK_CACHE_ONLY,
                std::ptr::null_mut(),
                &mut chain_end,
            ),
            TRUE
        );
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_BASE as *const u8,
                chain_end,
                &para_ca_only as *const _ as *const c_void,
                &mut st as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(st.dw_error, CRYPT_E_REVOCATION_OFFLINE);
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_BASE as *const u8,
                chain_end,
                &para_end_only as *const _ as *const c_void,
                &mut st as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(st.dw_error, 0);
        CertFreeCertificateChain(chain_end);
        assert_eq!(CertFreeCertificateContext(ctx), TRUE);
    }
}

#[test]
fn cert_verify_policy_base_ssl_authenticode_validity_and_hostname() {
    unsafe {
        // 1. Expired leaf cert with wildcard SAN "*.example.org"
        let expired_der = build_synthetic_cert(
            "expired.example.org",
            "Test Untrusted CA",
            b"150101000000Z",
            b"200101000000Z",
            Some("*.example.org"),
            &[&[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01]], // serverAuth
        );
        let exp_ctx = CertCreateCertificateContext(
            X509_ASN_ENCODING,
            expired_der.as_ptr(),
            expired_der.len() as u32,
        );
        assert!(!exp_ctx.is_null());
        let cc = std::ptr::read_unaligned(exp_ctx as *const CertContext);
        assert_eq!(
            CertVerifyTimeValidity(std::ptr::null(), cc.p_cert_info as *const c_void),
            1
        );

        let mut chain_exp = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                std::ptr::null_mut(),
                exp_ctx,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                &mut chain_exp
            ),
            TRUE
        );

        // SSL policy with ALLOW_UNKNOWN_CA MUST still reject expired cert with CERT_E_EXPIRED!
        let host_ok = crate::strings::to_wide_z("api.example.org");
        let ssl_allow_ca = SslExtraCertChainPolicyPara {
            cb_size: std::mem::size_of::<SslExtraCertChainPolicyPara>() as u32,
            dw_auth_type: 2,
            fdw_checks: SECURITY_FLAG_IGNORE_UNKNOWN_CA,
            pwsz_server_name: host_ok.as_ptr(),
        };
        let para_allow_ca = CertChainPolicyPara {
            cb_size: std::mem::size_of::<CertChainPolicyPara>() as u32,
            dw_flags: 0,
            pv_extra_policy_para: &ssl_allow_ca as *const _ as *const c_void,
        };
        let mut st = CertChainPolicyStatus {
            cb_size: 24,
            dw_error: 0,
            l_chain_index: 0,
            l_element_index: 0,
            pv_extra_policy_status: std::ptr::null_mut(),
        };
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_SSL as *const u8,
                chain_exp,
                &para_allow_ca as *const _ as *const c_void,
                &mut st as *mut _ as *mut c_void
            ),
            TRUE
        );
        assert_eq!(st.dw_error, CERT_E_EXPIRED);

        // SSL policy with IGNORE_UNKNOWN_CA + IGNORE_DATE + matching wildcard passes!
        let ssl_allow_both = SslExtraCertChainPolicyPara {
            cb_size: 24,
            dw_auth_type: 2,
            fdw_checks: SECURITY_FLAG_IGNORE_UNKNOWN_CA | SECURITY_FLAG_IGNORE_CERT_DATE_INVALID,
            pwsz_server_name: host_ok.as_ptr(),
        };
        let para_both = CertChainPolicyPara {
            cb_size: 16,
            dw_flags: 0,
            pv_extra_policy_para: &ssl_allow_both as *const _ as *const c_void,
        };
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_SSL as *const u8,
                chain_exp,
                &para_both as *const _ as *const c_void,
                &mut st as *mut _ as *mut c_void
            ),
            TRUE
        );
        assert_eq!(st.dw_error, 0);

        // SSL policy with IGNORE_UNKNOWN_CA + IGNORE_DATE + WRONG hostname MUST fail with CERT_E_CN_NO_MATCH!
        let host_bad = crate::strings::to_wide_z("a.b.example.org"); // wildcard is single-label only
        let ssl_bad_host = SslExtraCertChainPolicyPara {
            cb_size: 24,
            dw_auth_type: 2,
            fdw_checks: SECURITY_FLAG_IGNORE_UNKNOWN_CA | SECURITY_FLAG_IGNORE_CERT_DATE_INVALID,
            pwsz_server_name: host_bad.as_ptr(),
        };
        let para_bad_host = CertChainPolicyPara {
            cb_size: 16,
            dw_flags: 0,
            pv_extra_policy_para: &ssl_bad_host as *const _ as *const c_void,
        };
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_SSL as *const u8,
                chain_exp,
                &para_bad_host as *const _ as *const c_void,
                &mut st as *mut _ as *mut c_void
            ),
            TRUE
        );
        assert_eq!(st.dw_error, CERT_E_CN_NO_MATCH);

        // AUTHENTICODE policy on serverAuth-only cert MUST fail with CERT_E_WRONG_USAGE!
        let para_auth = CertChainPolicyPara {
            cb_size: 16,
            dw_flags: CERT_CHAIN_POLICY_ALLOW_UNKNOWN_CA_FLAG
                | CERT_CHAIN_POLICY_IGNORE_NOT_TIME_VALID_FLAG,
            pv_extra_policy_para: std::ptr::null(),
        };
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_AUTHENTICODE as *const u8,
                chain_exp,
                &para_auth as *const _ as *const c_void,
                &mut st as *mut _ as *mut c_void
            ),
            TRUE
        );
        assert_eq!(st.dw_error, CERT_E_WRONG_USAGE);

        // BASE policy fails with CERT_E_EXPIRED when date not ignored, passes when both CA & date ignored
        let para_base_ca_only = CertChainPolicyPara {
            cb_size: 16,
            dw_flags: CERT_CHAIN_POLICY_ALLOW_UNKNOWN_CA_FLAG,
            pv_extra_policy_para: std::ptr::null(),
        };
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_BASE as *const u8,
                chain_exp,
                &para_base_ca_only as *const _ as *const c_void,
                &mut st as *mut _ as *mut c_void
            ),
            TRUE
        );
        assert_eq!(st.dw_error, CERT_E_EXPIRED);
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_BASE as *const u8,
                chain_exp,
                &para_auth as *const _ as *const c_void,
                &mut st as *mut _ as *mut c_void
            ),
            TRUE
        );
        assert_eq!(st.dw_error, 0);

        CertFreeCertificateChain(chain_exp);
        assert_eq!(CertFreeCertificateContext(exp_ctx), TRUE);

        // 2. Valid Authenticode (codeSigning EKU) cert passes AUTHENTICODE with ALLOW_UNKNOWN_CA, fails without it
        let cs_der = build_synthetic_cert(
            "Code Signer",
            "Code Signer",
            b"200101000000Z",
            b"400101000000Z",
            None,
            &[&[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x03]], // id-kp-codeSigning
        );
        let cs_ctx = CertCreateCertificateContext(
            X509_ASN_ENCODING,
            cs_der.as_ptr(),
            cs_der.len() as u32,
        );
        let cs_cc = std::ptr::read_unaligned(cs_ctx as *const CertContext);
        assert_eq!(
            CertVerifyTimeValidity(std::ptr::null(), cs_cc.p_cert_info as *const c_void),
            0
        );
        let mut chain_cs = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                std::ptr::null_mut(),
                cs_ctx,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                &mut chain_cs
            ),
            TRUE
        );

        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_AUTHENTICODE as *const u8,
                chain_cs,
                std::ptr::null(),
                &mut st as *mut _ as *mut c_void
            ),
            TRUE
        );
        assert_eq!(st.dw_error, CERT_E_UNTRUSTEDROOT);

        let para_ca = CertChainPolicyPara {
            cb_size: 16,
            dw_flags: CERT_CHAIN_POLICY_ALLOW_UNKNOWN_CA_FLAG,
            pv_extra_policy_para: std::ptr::null(),
        };
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_AUTHENTICODE as *const u8,
                chain_cs,
                &para_ca as *const _ as *const c_void,
                &mut st as *mut _ as *mut c_void
            ),
            TRUE
        );
        assert_eq!(st.dw_error, 0);

        CertFreeCertificateChain(chain_cs);
        assert_eq!(CertFreeCertificateContext(cs_ctx), TRUE);
    }
}

#[test]
fn crypt_string_to_binary_all_flags_and_encode_object_ex_structures() {
    unsafe {
        let decode_a = |s: &str, flags: u32| -> (Vec<u8>, u32, u32) {
            let mut cb = 0u32;
            let mut skip = 0u32;
            let mut actual = 0u32;
            assert_eq!(
                CryptStringToBinaryA(
                    s.as_ptr(),
                    s.len() as u32,
                    flags,
                    std::ptr::null_mut(),
                    &mut cb,
                    &mut skip,
                    &mut actual
                ),
                TRUE
            );
            let mut out = vec![0u8; cb as usize];
            assert_eq!(
                CryptStringToBinaryA(
                    s.as_ptr(),
                    s.len() as u32,
                    flags,
                    out.as_mut_ptr(),
                    &mut cb,
                    &mut skip,
                    &mut actual
                ),
                TRUE
            );
            out.truncate(cb as usize);
            (out, skip, actual)
        };

        // BASE64URI without padding
        let (b, _, f) = decode_a("SGVsbG8-Pz8_", CRYPT_STRING_BASE64URI);
        assert_eq!(b, b"Hello>??\x3f");
        assert_eq!(f, CRYPT_STRING_BASE64URI);

        // BASE64REQUESTHEADER & BASE64X509CRLHEADER
        let csr = "prefix\n-----BEGIN CERTIFICATE REQUEST-----\nSGVsbG8=\n-----END CERTIFICATE REQUEST-----\n";
        let (b, skip, f) = decode_a(csr, CRYPT_STRING_BASE64REQUESTHEADER);
        assert_eq!(
            (b.as_slice(), skip, f),
            (&b"Hello"[..], 7, CRYPT_STRING_BASE64REQUESTHEADER)
        );

        let crl = "-----BEGIN X509 CRL-----\nV29ybGQ=\n-----END X509 CRL-----";
        let (b, _, f) = decode_a(crl, CRYPT_STRING_BASE64X509CRLHEADER);
        assert_eq!((b.as_slice(), f), (&b"World"[..], CRYPT_STRING_BASE64X509CRLHEADER));

        // HEX, HEXRAW, HEXASCII, HEXADDR, HEXASCIIADDR
        let (b, _, _) = decode_a("48 65 6c 6c 6f", CRYPT_STRING_HEX);
        assert_eq!(b, b"Hello");
        let (b, _, _) = decode_a("48656c6c6f", CRYPT_STRING_HEXRAW);
        assert_eq!(b, b"Hello");
        let (b, _, _) = decode_a("48 65 6c 6c 6f   Hello\n", CRYPT_STRING_HEXASCII);
        assert_eq!(b, b"Hello");
        let (b, _, _) = decode_a("0000  48 65 6c 6c 6f\n", CRYPT_STRING_HEXADDR);
        assert_eq!(b, b"Hello");
        let (b, _, f) = decode_a("0000  48 65 6c 6c 6f   Hello\n", CRYPT_STRING_HEX_ANY);
        assert_eq!((b.as_slice(), f), (&b"Hello"[..], CRYPT_STRING_HEXASCIIADDR));

        // CryptStringToBinaryW
        let w_hex = crate::strings::to_wide_z("DE AD BE EF");
        let mut wlen = 0u32;
        assert_eq!(
            CryptStringToBinaryW(
                w_hex.as_ptr(),
                0,
                CRYPT_STRING_HEX,
                std::ptr::null_mut(),
                &mut wlen,
                std::ptr::null_mut(),
                std::ptr::null_mut()
            ),
            TRUE
        );
        let mut wout = vec![0u8; wlen as usize];
        assert_eq!(
            CryptStringToBinaryW(
                w_hex.as_ptr(),
                0,
                CRYPT_STRING_HEX,
                wout.as_mut_ptr(),
                &mut wlen,
                std::ptr::null_mut(),
                std::ptr::null_mut()
            ),
            TRUE
        );
        assert_eq!(wout, vec![0xDE, 0xAD, 0xBE, 0xEF]);

        // CryptEncodeObjectEx: X509_BASIC_CONSTRAINTS2 (both integer and OID string!)
        let bc = CertBasicConstraints2Info {
            f_ca: 1,
            f_path_len_constraint: 1,
            dw_path_len_constraint: 2,
        };
        let mut len = 0u32;
        assert_eq!(
            CryptEncodeObjectEx(
                X509_ASN_ENCODING,
                b"2.5.29.19\0".as_ptr(),
                &bc as *const _ as *const c_void,
                0,
                std::ptr::null(),
                std::ptr::null_mut(),
                &mut len
            ),
            TRUE
        );
        let mut buf = vec![0u8; len as usize];
        assert_eq!(
            CryptEncodeObjectEx(
                X509_ASN_ENCODING,
                X509_BASIC_CONSTRAINTS2 as *const u8,
                &bc as *const _ as *const c_void,
                0,
                std::ptr::null(),
                buf.as_mut_ptr() as *mut c_void,
                &mut len
            ),
            TRUE
        );
        assert_eq!(buf, vec![0x30, 0x06, 0x01, 0x01, 0xFF, 0x02, 0x01, 0x02]);

        // X509_ENHANCED_KEY_USAGE
        let oids = [
            b"1.3.6.1.5.5.7.3.1\0".as_ptr(),
            b"1.3.6.1.5.5.7.3.3\0".as_ptr(),
        ];
        let eku = CertEnhkeyUsage {
            c_usage_identifier: 2,
            rgpsz_usage_identifier: oids.as_ptr(),
        };
        let mut elen = 0u32;
        assert_eq!(
            CryptEncodeObjectEx(
                X509_ASN_ENCODING,
                X509_ENHANCED_KEY_USAGE as *const u8,
                &eku as *const _ as *const c_void,
                0,
                std::ptr::null(),
                std::ptr::null_mut(),
                &mut elen
            ),
            TRUE
        );
        let mut ebuf = vec![0u8; elen as usize];
        assert_eq!(
            CryptEncodeObjectEx(
                X509_ASN_ENCODING,
                X509_ENHANCED_KEY_USAGE as *const u8,
                &eku as *const _ as *const c_void,
                0,
                std::ptr::null(),
                ebuf.as_mut_ptr() as *mut c_void,
                &mut elen
            ),
            TRUE
        );
        assert_eq!(ebuf[0], 0x30);
        assert!(ebuf
            .windows(8)
            .any(|w| w == [0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x03]));

        // X509_ALTERNATE_NAME (DNS + IPv4)
        let dns_w = crate::strings::to_wide_z("example.com");
        let ip4 = [127u8, 0, 0, 1];
        let mut e1 = CertAltNameEntry {
            dw_alt_name_choice: 3,
            payload: [0; 2],
        };
        std::ptr::write_unaligned(e1.payload.as_mut_ptr() as *mut *const u16, dns_w.as_ptr());
        let mut e2 = CertAltNameEntry {
            dw_alt_name_choice: 8,
            payload: [0; 2],
        };
        std::ptr::write_unaligned(
            e2.payload.as_mut_ptr() as *mut CryptDataBlob,
            CryptDataBlob {
                cb_data: 4,
                pb_data: ip4.as_ptr(),
            },
        );
        let entries = [e1, e2];
        let san = CertAltNameInfo {
            c_alt_entry: 2,
            rg_alt_entry: entries.as_ptr(),
        };
        let mut slen = 0u32;
        assert_eq!(
            CryptEncodeObjectEx(
                X509_ASN_ENCODING,
                X509_ALTERNATE_NAME as *const u8,
                &san as *const _ as *const c_void,
                0,
                std::ptr::null(),
                std::ptr::null_mut(),
                &mut slen
            ),
            TRUE
        );
        let mut sbuf = vec![0u8; slen as usize];
        assert_eq!(
            CryptEncodeObjectEx(
                X509_ASN_ENCODING,
                X509_ALTERNATE_NAME as *const u8,
                &san as *const _ as *const c_void,
                0,
                std::ptr::null(),
                sbuf.as_mut_ptr() as *mut c_void,
                &mut slen
            ),
            TRUE
        );
        assert!(sbuf.windows(11).any(|w| w == b"example.com"));
        assert!(sbuf.windows(6).any(|w| w == [0x87, 0x04, 127, 0, 0, 1]));

        // X509_NAME -> format_dn roundtrip!
        let cn_str = b"Encode Test";
        let attr = CertRdnAttr {
            psz_obj_id: b"2.5.4.3\0".as_ptr(),
            dw_value_type: 4, // CERT_RDN_PRINTABLE_STRING (8-bit ASCII for X509_NAME)
            value: CryptDataBlob {
                cb_data: cn_str.len() as u32,
                pb_data: cn_str.as_ptr(),
            },
        };
        let rdn = CertRdn {
            c_rdn_attr: 1,
            rg_rdn_attr: &attr,
        };
        let ni = CertNameInfo {
            c_rdn: 1,
            rg_rdn: &rdn,
        };
        let mut nlen = 0u32;
        assert_eq!(
            CryptEncodeObjectEx(
                X509_ASN_ENCODING,
                X509_NAME as *const u8,
                &ni as *const _ as *const c_void,
                0,
                std::ptr::null(),
                std::ptr::null_mut(),
                &mut nlen
            ),
            TRUE
        );
        let mut nbuf = vec![0u8; nlen as usize];
        assert_eq!(
            CryptEncodeObjectEx(
                X509_ASN_ENCODING,
                X509_NAME as *const u8,
                &ni as *const _ as *const c_void,
                0,
                std::ptr::null(),
                nbuf.as_mut_ptr() as *mut c_void,
                &mut nlen
            ),
            TRUE
        );
        assert_eq!(wintrust::format_dn(&nbuf).as_deref(), Some("CN=Encode Test"));

        // X509_ECC_SIGNATURE (LE -> DER SEQUENCE { INT r, INT s })
        let r_le = [0x01u8, 0x02];
        let s_le = [0x03u8, 0x80]; // BE = 0x8003 -> needs leading 0x00 in DER!
        let ecc_sig = CertEccSignature {
            r: CryptDataBlob {
                cb_data: 2,
                pb_data: r_le.as_ptr(),
            },
            s: CryptDataBlob {
                cb_data: 2,
                pb_data: s_le.as_ptr(),
            },
        };
        let mut eclen = 0u32;
        assert_eq!(
            CryptEncodeObjectEx(
                X509_ASN_ENCODING,
                X509_ECC_SIGNATURE as *const u8,
                &ecc_sig as *const _ as *const c_void,
                0,
                std::ptr::null(),
                std::ptr::null_mut(),
                &mut eclen
            ),
            TRUE
        );
        let mut ecbuf = vec![0u8; eclen as usize];
        assert_eq!(
            CryptEncodeObjectEx(
                X509_ASN_ENCODING,
                X509_ECC_SIGNATURE as *const u8,
                &ecc_sig as *const _ as *const c_void,
                0,
                std::ptr::null(),
                ecbuf.as_mut_ptr() as *mut c_void,
                &mut eclen
            ),
            TRUE
        );
        assert_eq!(
            ecbuf,
            vec![0x30, 0x09, 0x02, 0x02, 0x02, 0x01, 0x02, 0x03, 0x00, 0x80, 0x03]
        );
    }
}

#[test]
fn crypt_binary_to_string_dpapi_and_cert_compare_work() {
    use crate::misc::wintrust::CryptDataBlob;
    unsafe {
        // 1. CryptBinaryToStringA/W round-trip with CryptStringToBinaryA
        let sample = b"Hello Crypt32 BinaryToString!";
        let mut cch = 0u32;
        assert_eq!(
            CryptBinaryToStringA(
                sample.as_ptr(),
                sample.len() as u32,
                0x0000_0001 | 0x4000_0000, // CRYPT_STRING_BASE64 | CRYPT_STRING_NOCRLF
                std::ptr::null_mut(),
                &mut cch
            ),
            TRUE
        );
        assert!(cch > 1);
        let mut out_a = vec![0u8; cch as usize];
        assert_eq!(
            CryptBinaryToStringA(
                sample.as_ptr(),
                sample.len() as u32,
                0x0000_0001 | 0x4000_0000,
                out_a.as_mut_ptr(),
                &mut cch
            ),
            TRUE
        );
        let b64 = std::str::from_utf8(&out_a[..cch as usize]).unwrap();
        assert_eq!(b64, "SGVsbG8gQ3J5cHQzMiBCaW5hcnlUb1N0cmluZyE=");

        // Wide hex raw
        let raw_hex = [0xDEu8, 0xAD, 0xBE, 0xEF];
        let mut wcch = 0u32;
        assert_eq!(
            CryptBinaryToStringW(
                raw_hex.as_ptr(),
                4,
                0x0000_000C | 0x4000_0000, // HEXRAW | NOCRLF
                std::ptr::null_mut(),
                &mut wcch
            ),
            TRUE
        );
        let mut out_w = vec![0u16; wcch as usize];
        assert_eq!(
            CryptBinaryToStringW(
                raw_hex.as_ptr(),
                4,
                0x0000_000C | 0x4000_0000,
                out_w.as_mut_ptr(),
                &mut wcch
            ),
            TRUE
        );
        assert_eq!(String::from_utf16_lossy(&out_w[..wcch as usize]), "deadbeef");

        // 2. CertCompareIntegerBlob (redundant sign-extension bytes match)
        let i1 = [0x2Au8];
        let i2 = [0x2Au8, 0x00, 0x00];
        let b1 = CryptDataBlob { cb_data: 1, pb_data: i1.as_ptr() as *mut u8 };
        let b2 = CryptDataBlob { cb_data: 3, pb_data: i2.as_ptr() as *mut u8 };
        assert_eq!(CertCompareIntegerBlob(&b1 as *const _ as *const c_void, &b2 as *const _ as *const c_void), TRUE);

        // 3. CertCompareCertificateName
        let n1 = b"\x30\x05\x31\x03test";
        let nb1 = CryptDataBlob { cb_data: n1.len() as u32, pb_data: n1.as_ptr() as *mut u8 };
        assert_eq!(CertCompareCertificateName(1, &nb1 as *const _ as *const c_void, &nb1 as *const _ as *const c_void), TRUE);

        // 4. CryptProtectData / CryptUnprotectData with entropy + tamper rejection
        let secret = b"top secret game token 12345";
        let ent = b"app-entropy";
        let descr = crate::strings::to_wide_z("session-key");
        let in_blob = CryptDataBlob { cb_data: secret.len() as u32, pb_data: secret.as_ptr() as *mut u8 };
        let ent_blob = CryptDataBlob { cb_data: ent.len() as u32, pb_data: ent.as_ptr() as *mut u8 };
        let mut protected = CryptDataBlob { cb_data: 0, pb_data: std::ptr::null_mut() };
        assert_eq!(
            CryptProtectData(
                &in_blob as *const _ as *const c_void,
                descr.as_ptr(),
                &ent_blob as *const _ as *const c_void,
                std::ptr::null_mut(),
                std::ptr::null(),
                0,
                &mut protected as *mut _ as *mut c_void
            ),
            TRUE
        );
        assert!(protected.cb_data > secret.len() as u32);

        let mut recovered = CryptDataBlob { cb_data: 0, pb_data: std::ptr::null_mut() };
        let mut out_descr: LPWSTR = std::ptr::null_mut();
        assert_eq!(
            CryptUnprotectData(
                &protected as *const _ as *const c_void,
                &mut out_descr,
                &ent_blob as *const _ as *const c_void,
                std::ptr::null_mut(),
                std::ptr::null(),
                0,
                &mut recovered as *mut _ as *mut c_void
            ),
            TRUE
        );
        assert_eq!(
            std::slice::from_raw_parts(recovered.pb_data, recovered.cb_data as usize),
            secret
        );
        assert_eq!(crate::strings::from_wide(out_descr), "session-key");

        // Wrong entropy fails cleanly with ERROR_INVALID_DATA
        let bad_ent = b"wrong-entropy";
        let bad_blob = CryptDataBlob { cb_data: bad_ent.len() as u32, pb_data: bad_ent.as_ptr() as *mut u8 };
        let mut fail_out = CryptDataBlob { cb_data: 0, pb_data: std::ptr::null_mut() };
        assert_eq!(
            CryptUnprotectData(
                &protected as *const _ as *const c_void,
                std::ptr::null_mut(),
                &bad_blob as *const _ as *const c_void,
                std::ptr::null_mut(),
                std::ptr::null(),
                0,
                &mut fail_out as *mut _ as *mut c_void
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_DATA);

        crate::kernel32::memory::LocalFree(protected.pb_data as *mut c_void);
        crate::kernel32::memory::LocalFree(recovered.pb_data as *mut c_void);
        crate::kernel32::memory::LocalFree(out_descr as *mut c_void);
    }
}

#[test]
fn dpapi_uses_0600_host_secrets_and_isolates_secrets_and_machine_scope() {
    use std::os::unix::fs::PermissionsExt;

    struct EnvGuard {
        prev_home: Option<std::ffi::OsString>,
        prev_drive: Option<std::ffi::OsString>,
        prev_user: Option<String>,
        dirs: Vec<std::path::PathBuf>,
    }
    impl Drop for EnvGuard {
        fn drop(&mut self) {
            match &self.prev_home {
                Some(v) => std::env::set_var("TRANSLATOR_HOME", v),
                None => std::env::remove_var("TRANSLATOR_HOME"),
            }
            match &self.prev_drive {
                Some(v) => std::env::set_var("AW2_DRIVE_C", v),
                None => std::env::remove_var("AW2_DRIVE_C"),
            }
            crate::process::set_env("USERNAME", self.prev_user.as_deref());
            for d in &self.dirs {
                let _ = std::fs::remove_dir_all(d);
            }
        }
    }

    let base = std::env::temp_dir().join(format!("pf_dpapi_test_{}", std::process::id()));
    let dir_a = base.join("profile_a");
    let dir_b = base.join("profile_b");
    let _ = std::fs::remove_dir_all(&base);
    std::fs::create_dir_all(&dir_a).unwrap();
    std::fs::create_dir_all(&dir_b).unwrap();

    let _guard = EnvGuard {
        prev_home: std::env::var_os("TRANSLATOR_HOME"),
        prev_drive: std::env::var_os("AW2_DRIVE_C"),
        prev_user: crate::process::get_env("USERNAME"),
        dirs: vec![base.clone()],
    };

    std::env::set_var("TRANSLATOR_HOME", &dir_a);
    std::env::remove_var("AW2_DRIVE_C");
    crate::process::set_env("USERNAME", Some("alice"));

    unsafe {
        let payload = b"dpapi-secret-payload-v2";
        let in_blob = CryptDataBlob {
            cb_data: payload.len() as u32,
            pb_data: payload.as_ptr() as *mut u8,
        };

        // 1. User-scoped protect creates a 32-byte 0600 secret file under profile_a.
        let mut user_ct = CryptDataBlob { cb_data: 0, pb_data: std::ptr::null_mut() };
        assert_eq!(
            CryptProtectData(
                &in_blob as *const _ as *const c_void,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                0,
                &mut user_ct as *mut _ as *mut c_void,
            ),
            TRUE
        );
        let user_key_path = asn1::dpapi_secret_path(false);
        let meta = std::fs::metadata(&user_key_path).expect("user secret file must exist");
        assert_eq!(meta.len(), 32);
        assert_eq!(meta.permissions().mode() & 0o777, 0o600);

        // 2. Same user & same secret decrypts cleanly.
        let mut out = CryptDataBlob { cb_data: 0, pb_data: std::ptr::null_mut() };
        assert_eq!(
            CryptUnprotectData(
                &user_ct as *const _ as *const c_void,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                0,
                &mut out as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(std::slice::from_raw_parts(out.pb_data, out.cb_data as usize), payload);
        crate::kernel32::memory::LocalFree(out.pb_data as *mut c_void);

        // 3. Different user ("bob") on same machine CANNOT decrypt alice's user-scoped blob.
        crate::process::set_env("USERNAME", Some("bob"));
        let mut fail_out = CryptDataBlob { cb_data: 0, pb_data: std::ptr::null_mut() };
        assert_eq!(
            CryptUnprotectData(
                &user_ct as *const _ as *const c_void,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                0,
                &mut fail_out as *mut _ as *mut c_void,
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_DATA);

        // 4. Same user ("alice") under a DIFFERENT host secret (profile_b) CANNOT decrypt it.
        crate::process::set_env("USERNAME", Some("alice"));
        std::env::set_var("TRANSLATOR_HOME", &dir_b);
        assert_eq!(
            CryptUnprotectData(
                &user_ct as *const _ as *const c_void,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                0,
                &mut fail_out as *mut _ as *mut c_void,
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_DATA);

        // 5. CRYPTPROTECT_LOCAL_MACHINE (0x4): distinct 0600 machine secret; decryptable by
        //    another user ("bob") on the same machine, NOT decryptable under profile_b's secret.
        std::env::set_var("TRANSLATOR_HOME", &dir_a);
        crate::process::set_env("USERNAME", Some("alice"));
        let mut mach_ct = CryptDataBlob { cb_data: 0, pb_data: std::ptr::null_mut() };
        assert_eq!(
            CryptProtectData(
                &in_blob as *const _ as *const c_void,
                std::ptr::null(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                0x4, // CRYPTPROTECT_LOCAL_MACHINE
                &mut mach_ct as *mut _ as *mut c_void,
            ),
            TRUE
        );
        let mach_key_path = asn1::dpapi_secret_path(true);
        assert_ne!(mach_key_path, user_key_path);
        let mmeta = std::fs::metadata(&mach_key_path).expect("machine secret file must exist");
        assert_eq!(mmeta.len(), 32);
        assert_eq!(mmeta.permissions().mode() & 0o777, 0o600);

        // Another user on the same machine succeeds for CRYPTPROTECT_LOCAL_MACHINE.
        crate::process::set_env("USERNAME", Some("bob"));
        let mut mach_out = CryptDataBlob { cb_data: 0, pb_data: std::ptr::null_mut() };
        assert_eq!(
            CryptUnprotectData(
                &mach_ct as *const _ as *const c_void,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                0,
                &mut mach_out as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(std::slice::from_raw_parts(mach_out.pb_data, mach_out.cb_data as usize), payload);
        crate::kernel32::memory::LocalFree(mach_out.pb_data as *mut c_void);

        // Switching to profile_b's different machine secret fails cleanly.
        std::env::set_var("TRANSLATOR_HOME", &dir_b);
        assert_eq!(
            CryptUnprotectData(
                &mach_ct as *const _ as *const c_void,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                0,
                &mut fail_out as *mut _ as *mut c_void,
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_DATA);

        // Flipping the scope flag in the envelope fails MAC verification even back on profile_a.
        std::env::set_var("TRANSLATOR_HOME", &dir_a);
        let mut tampered = std::slice::from_raw_parts(mach_ct.pb_data, mach_ct.cb_data as usize).to_vec();
        tampered[8] ^= 0x4;
        let tampered_blob = CryptDataBlob {
            cb_data: tampered.len() as u32,
            pb_data: tampered.as_mut_ptr(),
        };
        assert_eq!(
            CryptUnprotectData(
                &tampered_blob as *const _ as *const c_void,
                std::ptr::null_mut(),
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                0,
                &mut fail_out as *mut _ as *mut c_void,
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_DATA);

        crate::kernel32::memory::LocalFree(user_ct.pb_data as *mut c_void);
        crate::kernel32::memory::LocalFree(mach_ct.pb_data as *mut c_void);
    }
}

#[test]
fn crypt_find_oid_info_all_key_types_and_groups() {
    use super::decode::{
        CryptOidInfo, CRYPT_ENCRYPT_ALG_OID_GROUP_ID, CRYPT_HASH_ALG_OID_GROUP_ID,
        CRYPT_OID_INFO_ALGID_KEY, CRYPT_OID_INFO_CNG_ALGID_KEY, CRYPT_OID_INFO_CNG_SIGN_KEY,
        CRYPT_OID_INFO_NAME_KEY, CRYPT_OID_INFO_OID_KEY, CRYPT_OID_INFO_SIGN_KEY,
        CRYPT_RDN_ATTR_OID_GROUP_ID, CRYPT_SIGN_ALG_OID_GROUP_ID,
    };
    unsafe {
        // 1. Lookup by OID string
        let p = CryptFindOIDInfo(
            CRYPT_OID_INFO_OID_KEY,
            b"1.2.840.113549.1.1.11\0".as_ptr() as *const c_void,
            0,
        ) as *const CryptOidInfo;
        assert!(!p.is_null());
        let info = std::ptr::read_unaligned(p);
        assert_eq!(info.cb_size, 64);
        assert_eq!(info.dw_group_id, CRYPT_SIGN_ALG_OID_GROUP_ID);
        assert_eq!(info.dw_value, 0x800C); // CALG_SHA_256
        assert_eq!(crate::strings::from_wide(info.pwsz_name), "sha256RSA");
        assert_eq!(crate::strings::from_wide(info.pwsz_cng_algid), "SHA256");
        assert_eq!(crate::strings::from_wide(info.pwsz_cng_extra_algid), "RSA");

        // 2. Lookup by wide friendly name (case-insensitive)
        let name_w = crate::strings::to_wide_z("cn");
        let p2 = CryptFindOIDInfo(
            CRYPT_OID_INFO_NAME_KEY,
            name_w.as_ptr() as *const c_void,
            CRYPT_RDN_ATTR_OID_GROUP_ID,
        ) as *const CryptOidInfo;
        assert!(!p2.is_null());
        assert_eq!(crate::strings::from_ansi((*p2).psz_oid), "2.5.4.3");

        // 3. Lookup by ALGID
        let algid = 0x800Cu32; // CALG_SHA_256
        let p3 = CryptFindOIDInfo(
            CRYPT_OID_INFO_ALGID_KEY,
            &algid as *const u32 as *const c_void,
            CRYPT_HASH_ALG_OID_GROUP_ID,
        ) as *const CryptOidInfo;
        assert!(!p3.is_null());
        assert_eq!(crate::strings::from_ansi((*p3).psz_oid), "2.16.840.1.101.3.4.2.1");

        // 4. Lookup by SIGN key [CALG_SHA_256, CALG_RSA_SIGN]
        let sign_pair = [0x800Cu32, 0x2400u32];
        let p4 = CryptFindOIDInfo(
            CRYPT_OID_INFO_SIGN_KEY,
            sign_pair.as_ptr() as *const c_void,
            0,
        ) as *const CryptOidInfo;
        assert!(!p4.is_null());
        assert_eq!(crate::strings::from_ansi((*p4).psz_oid), "1.2.840.113549.1.1.11");

        // 5. Lookup by CNG ALGID and CNG SIGN key
        let sha384_w = crate::strings::to_wide_z("SHA384");
        let ecdsa_w = crate::strings::to_wide_z("ECDSA");
        let p5 = CryptFindOIDInfo(
            CRYPT_OID_INFO_CNG_ALGID_KEY,
            sha384_w.as_ptr() as *const c_void,
            CRYPT_HASH_ALG_OID_GROUP_ID,
        ) as *const CryptOidInfo;
        assert!(!p5.is_null());
        assert_eq!(crate::strings::from_ansi((*p5).psz_oid), "2.16.840.1.101.3.4.2.2");

        let cng_pair = [sha384_w.as_ptr(), ecdsa_w.as_ptr()];
        let p6 = CryptFindOIDInfo(
            CRYPT_OID_INFO_CNG_SIGN_KEY,
            cng_pair.as_ptr() as *const c_void,
            0,
        ) as *const CryptOidInfo;
        assert!(!p6.is_null());
        assert_eq!(crate::strings::from_ansi((*p6).psz_oid), "1.2.840.10045.4.3.3");

        // 5b. High-word key-length selector in dwGroupId (CRYPT_OID_INFO_OID_GROUP_BIT_LEN_MASK)
        //     must select the matching AES-128/192/256 OID and ignore CRYPT_OID_DISABLE_SEARCH_DS_FLAG.
        let aes_w = crate::strings::to_wide_z("AES");
        for (bits, want_oid, want_name) in [
            (128u32, "2.16.840.1.101.3.4.1.2", "aes128"),
            (192u32, "2.16.840.1.101.3.4.1.22", "aes192"),
            (256u32, "2.16.840.1.101.3.4.1.42", "aes256"),
        ] {
            let p_aes = CryptFindOIDInfo(
                CRYPT_OID_INFO_CNG_ALGID_KEY,
                aes_w.as_ptr() as *const c_void,
                CRYPT_ENCRYPT_ALG_OID_GROUP_ID | (bits << 16) | 0x8000_0000,
            ) as *const CryptOidInfo;
            assert!(!p_aes.is_null(), "AES-{bits} lookup must succeed");
            assert_eq!(crate::strings::from_ansi((*p_aes).psz_oid), want_oid);
            assert_eq!(crate::strings::from_wide((*p_aes).pwsz_name), want_name);
        }
        assert!(
            CryptFindOIDInfo(
                CRYPT_OID_INFO_CNG_ALGID_KEY,
                aes_w.as_ptr() as *const c_void,
                CRYPT_ENCRYPT_ALG_OID_GROUP_ID | (512u32 << 16),
            )
            .is_null(),
            "unsupported AES-512 key length must return NULL"
        );

        // 6. Unknown OID returns NULL
        assert!(CryptFindOIDInfo(
            CRYPT_OID_INFO_OID_KEY,
            b"1.2.3.4.5.99999\0".as_ptr() as *const c_void,
            0,
        )
        .is_null());
    }
}

#[test]
fn cert_str_to_name_roundtrip_and_errors() {
    unsafe {
        // 1. ANSI X.500 DN with quoted comma & roundtrip via CertNameToStrA
        let dn_in = b"CN=\"Acme, Inc.\", O=PortFactory, C=US\0";
        let mut cb = 0u32;
        assert_eq!(
            CertStrToNameA(
                X509_ASN_ENCODING,
                dn_in.as_ptr(),
                3, // CERT_X500_NAME_STR
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut cb,
                std::ptr::null_mut(),
            ),
            TRUE
        );
        assert!(cb > 20);
        // Too-small buffer -> ERROR_MORE_DATA
        let mut small = [0u8; 4];
        let mut small_cb = 4u32;
        assert_eq!(
            CertStrToNameA(
                X509_ASN_ENCODING,
                dn_in.as_ptr(),
                3,
                std::ptr::null_mut(),
                small.as_mut_ptr(),
                &mut small_cb,
                std::ptr::null_mut(),
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_MORE_DATA);
        assert_eq!(small_cb, cb);

        let mut der = vec![0u8; cb as usize];
        assert_eq!(
            CertStrToNameA(
                X509_ASN_ENCODING,
                dn_in.as_ptr(),
                3,
                std::ptr::null_mut(),
                der.as_mut_ptr(),
                &mut cb,
                std::ptr::null_mut(),
            ),
            TRUE
        );
        let blob = CryptDataBlob {
            cb_data: cb,
            pb_data: der.as_ptr(),
        };
        let mut out_a = [0u8; 128];
        let written = CertNameToStrA(
            X509_ASN_ENCODING,
            &blob as *const _ as *const c_void,
            3,
            out_a.as_mut_ptr(),
            out_a.len() as u32,
        );
        assert!(written > 10);
        let formatted = crate::strings::from_ansi(out_a.as_ptr());
        assert!(formatted.contains("CN=Acme, Inc."));
        assert!(formatted.contains("O=PortFactory"));
        assert!(formatted.contains("C=US"));

        // 2. Wide version + CERT_NAME_STR_REVERSE_FLAG
        let dn_w = crate::strings::to_wide_z("CN=Leaf, O=Root");
        let mut cb_w = 0u32;
        assert_eq!(
            CertStrToNameW(
                X509_ASN_ENCODING,
                dn_w.as_ptr(),
                3 | 0x0200_0000, // REVERSE
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut cb_w,
                std::ptr::null_mut(),
            ),
            TRUE
        );
        let mut der_w = vec![0u8; cb_w as usize];
        assert_eq!(
            CertStrToNameW(
                X509_ASN_ENCODING,
                dn_w.as_ptr(),
                3 | 0x0200_0000,
                std::ptr::null_mut(),
                der_w.as_mut_ptr(),
                &mut cb_w,
                std::ptr::null_mut(),
            ),
            TRUE
        );
        let rev_str = wintrust::format_dn(&der_w).unwrap();
        assert_eq!(rev_str, "O=Root, CN=Leaf");

        // 2b. Multi-valued RDN attributes must be DER-sorted (X.690 §11.6):
        //     "OU=B+CN=A" and "CN=A+OU=B" must yield byte-for-byte identical DER.
        let enc_dn = |s: &[u8]| -> Vec<u8> {
            let mut n = 0u32;
            assert_eq!(
                CertStrToNameA(
                    X509_ASN_ENCODING,
                    s.as_ptr(),
                    3,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut n,
                    std::ptr::null_mut(),
                ),
                TRUE
            );
            let mut buf = vec![0u8; n as usize];
            assert_eq!(
                CertStrToNameA(
                    X509_ASN_ENCODING,
                    s.as_ptr(),
                    3,
                    std::ptr::null_mut(),
                    buf.as_mut_ptr(),
                    &mut n,
                    std::ptr::null_mut(),
                ),
                TRUE
            );
            buf
        };
        let mv1 = enc_dn(b"OU=B+CN=A\0");
        let mv2 = enc_dn(b"CN=A+OU=B\0");
        assert_eq!(mv1, mv2, "DER multi-valued RDN SET elements must be canonically sorted");
        // Verify the inner SET elements are indeed in ascending lexicographic byte order.
        let (dn_seq, _) = super::asn1::parse_der_item(&mv1).unwrap();
        let (rdn_set, _) = super::asn1::parse_der_item(dn_seq.val).unwrap();
        assert_eq!(rdn_set.tag, 0x31);
        let atvs = super::asn1::der_item_children(rdn_set.val).unwrap();
        assert_eq!(atvs.len(), 2);
        assert!(atvs[0].raw < atvs[1].raw, "SET OF elements must be sorted ascending");

        // 3. Syntax error reports exact ppszError pointer + CRYPT_E_INVALID_X500_STRING
        let bad = b"CN=Ok, BADKEY=foo\0";
        let mut err_ptr: LPCSTR = std::ptr::null();
        let mut bad_cb = 0u32;
        assert_eq!(
            CertStrToNameA(
                X509_ASN_ENCODING,
                bad.as_ptr(),
                3,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut bad_cb,
                &mut err_ptr,
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), 0x8009_2023);
        assert_eq!(err_ptr as usize - bad.as_ptr() as usize, 7);
    }
}

#[test]
fn crypt_decode_object_and_ex_roundtrip_all_types() {
    use super::asn1::{
        CRYPT_STRING_PERCENTESCAPE, X509_INTEGER, X509_MULTI_BYTE_UINT, X509_OBJECT_IDENTIFIER,
        X509_OCTET_STRING, X509_PUBLIC_KEY_INFO, X509_UNICODE_NAME, RSA_CSP_PUBLICKEYBLOB,
    };
    use super::decode::{CNG_RSA_PUBLIC_KEY_BLOB, X509_AUTHORITY_KEY_ID2, X509_ENUMERATED};
    unsafe {
        // 1. Encode -> Decode BasicConstraints2 via CryptDecodeObjectEx(ALLOC)
        let bc_in = CertBasicConstraints2Info {
            f_ca: 1,
            f_path_len_constraint: 1,
            dw_path_len_constraint: 3,
        };
        let mut der_ptr: *mut u8 = std::ptr::null_mut();
        let mut der_len = 0u32;
        assert_eq!(
            CryptEncodeObjectEx(
                X509_ASN_ENCODING,
                X509_BASIC_CONSTRAINTS2 as *const u8,
                &bc_in as *const _ as *const c_void,
                0x8000,
                std::ptr::null(),
                &mut der_ptr as *mut _ as *mut c_void,
                &mut der_len,
            ),
            TRUE
        );
        let mut bc_out_ptr: *mut CertBasicConstraints2Info = std::ptr::null_mut();
        let mut bc_out_len = 0u32;
        assert_eq!(
            CryptDecodeObjectEx(
                X509_ASN_ENCODING,
                b"2.5.29.19\0".as_ptr(),
                der_ptr,
                der_len,
                0x8000,
                std::ptr::null(),
                &mut bc_out_ptr as *mut _ as *mut c_void,
                &mut bc_out_len,
            ),
            TRUE
        );
        assert_eq!((*bc_out_ptr).f_ca, 1);
        assert_eq!((*bc_out_ptr).f_path_len_constraint, 1);
        assert_eq!((*bc_out_ptr).dw_path_len_constraint, 3);
        crate::kernel32::memory::LocalFree(der_ptr as *mut c_void);
        crate::kernel32::memory::LocalFree(bc_out_ptr as *mut c_void);

        // 2. X509_UNICODE_NAME via CryptDecodeObject (caller buffer + two-call sizing)
        let dn_w = crate::strings::to_wide_z("CN=DecodeTest, O=PortFactory");
        let mut dn_der_len = 0u32;
        assert_eq!(
            CertStrToNameW(
                X509_ASN_ENCODING,
                dn_w.as_ptr(),
                3,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut dn_der_len,
                std::ptr::null_mut(),
            ),
            TRUE
        );
        let mut dn_der = vec![0u8; dn_der_len as usize];
        assert_eq!(
            CertStrToNameW(
                X509_ASN_ENCODING,
                dn_w.as_ptr(),
                3,
                std::ptr::null_mut(),
                dn_der.as_mut_ptr(),
                &mut dn_der_len,
                std::ptr::null_mut(),
            ),
            TRUE
        );
        let mut need = 0u32;
        assert_eq!(
            CryptDecodeObject(
                X509_ASN_ENCODING,
                X509_UNICODE_NAME as *const u8,
                dn_der.as_ptr(),
                dn_der_len,
                0,
                std::ptr::null_mut(),
                &mut need,
            ),
            TRUE
        );
        let mut buf = vec![0u8; need as usize];
        assert_eq!(
            CryptDecodeObject(
                X509_ASN_ENCODING,
                X509_UNICODE_NAME as *const u8,
                dn_der.as_ptr(),
                dn_der_len,
                0,
                buf.as_mut_ptr() as *mut c_void,
                &mut need,
            ),
            TRUE
        );
        let ni = std::ptr::read_unaligned(buf.as_ptr() as *const CertNameInfo);
        assert_eq!(ni.c_rdn, 2);
        let rdn0 = std::ptr::read_unaligned(ni.rg_rdn);
        assert_eq!(rdn0.c_rdn_attr, 1);
        let attr0 = std::ptr::read_unaligned(rdn0.rg_rdn_attr);
        assert_eq!(crate::strings::from_ansi(attr0.psz_obj_id), "2.5.4.3");
        assert_eq!(
            crate::strings::from_wide(attr0.value.pb_data as *const u16),
            "DecodeTest"
        );

        // 2b. Non-ASCII BMPString (tag 0x1E, big-endian UTF-16) MUST preserve UTF-16LE units
        //     with dwValueType == CERT_RDN_BMP_STRING (12) through BOTH X509_ANY_STRING / X509_NAME
        //     (non-unicode) and X509_UNICODE_ANY_STRING / X509_UNICODE_NAME.
        let bmp_e_acute: [u8; 4] = [0x1E, 0x02, 0x00, 0xE9]; // "é" (U+00E9)
        for stype_any in [super::asn1::X509_ANY_STRING, super::asn1::X509_UNICODE_ANY_STRING] {
            let mut val_ptr: *mut u8 = std::ptr::null_mut();
            let mut val_len = 0u32;
            assert_eq!(
                CryptDecodeObjectEx(
                    X509_ASN_ENCODING,
                    stype_any as *const u8,
                    bmp_e_acute.as_ptr(),
                    bmp_e_acute.len() as u32,
                    0x8000, // CRYPT_DECODE_ALLOC_FLAG
                    std::ptr::null(),
                    &mut val_ptr as *mut _ as *mut c_void,
                    &mut val_len,
                ),
                TRUE
            );
            let dw_val_type = std::ptr::read_unaligned(val_ptr as *const u32);
            let cb_val = std::ptr::read_unaligned(val_ptr.add(8) as *const u32);
            let pb_val = std::ptr::read_unaligned(val_ptr.add(16) as *const *const u8);
            assert_eq!(dw_val_type, 12, "CERT_RDN_BMP_STRING");
            assert_eq!(cb_val, 2);
            assert_eq!(
                std::slice::from_raw_parts(pb_val, 4),
                &[0xE9, 0x00, 0x00, 0x00],
                "BMPString must decode as UTF-16LE with NUL terminator for stype={stype_any}"
            );
            crate::kernel32::memory::LocalFree(val_ptr as *mut c_void);
        }
        // Build DER X509_NAME: SEQUENCE { SET { SEQUENCE { OID(CN=2.5.4.3), BMPString("Café") } } }
        let bmp_cafe_val = super::asn1::encode_der_tlv(
            0x1E,
            &[0x00, b'C', 0x00, b'a', 0x00, b'f', 0x00, 0xE9],
        );
        let mut bmp_atv_body = super::asn1::encode_der_tlv(0x06, &[0x55, 0x04, 0x03]);
        bmp_atv_body.extend_from_slice(&bmp_cafe_val);
        let bmp_name_der = super::asn1::encode_der_tlv(
            0x30,
            &super::asn1::encode_der_tlv(0x31, &super::asn1::encode_der_tlv(0x30, &bmp_atv_body)),
        );
        for stype_name in [super::asn1::X509_NAME, X509_UNICODE_NAME] {
            let mut ni_ptr: *mut CertNameInfo = std::ptr::null_mut();
            let mut ni_len = 0u32;
            assert_eq!(
                CryptDecodeObjectEx(
                    X509_ASN_ENCODING,
                    stype_name as *const u8,
                    bmp_name_der.as_ptr(),
                    bmp_name_der.len() as u32,
                    0x8000,
                    std::ptr::null(),
                    &mut ni_ptr as *mut _ as *mut c_void,
                    &mut ni_len,
                ),
                TRUE
            );
            let ni_b = std::ptr::read_unaligned(ni_ptr);
            assert_eq!(ni_b.c_rdn, 1);
            let rdn_b = std::ptr::read_unaligned(ni_b.rg_rdn);
            assert_eq!(rdn_b.c_rdn_attr, 1);
            let attr_b = std::ptr::read_unaligned(rdn_b.rg_rdn_attr);
            assert_eq!(attr_b.dw_value_type, 12, "CERT_RDN_BMP_STRING");
            assert_eq!(attr_b.value.cb_data, 8);
            assert_eq!(
                std::slice::from_raw_parts(attr_b.value.pb_data, 10),
                &[b'C', 0x00, b'a', 0x00, b'f', 0x00, 0xE9, 0x00, 0x00, 0x00],
                "X509_NAME BMPString must decode as UTF-16LE for stype={stype_name}"
            );
            crate::kernel32::memory::LocalFree(ni_ptr as *mut c_void);
        }

        // 2c. Non-ASCII UTF8String (tag 0x0C) MUST ALSO decode into UTF-16LE units with
        //     dwValueType == CERT_RDN_UTF8_STRING (13) through BOTH X509_ANY_STRING / X509_NAME
        //     (non-unicode) and X509_UNICODE_ANY_STRING / X509_UNICODE_NAME, and round-trip via
        //     CryptEncodeObjectEx(X509_NAME).
        let utf8_e_acute: [u8; 4] = [0x0C, 0x02, 0xC3, 0xA9]; // "é" (U+00E9) in UTF-8
        for stype_any in [super::asn1::X509_ANY_STRING, super::asn1::X509_UNICODE_ANY_STRING] {
            let mut val_ptr: *mut u8 = std::ptr::null_mut();
            let mut val_len = 0u32;
            assert_eq!(
                CryptDecodeObjectEx(
                    X509_ASN_ENCODING,
                    stype_any as *const u8,
                    utf8_e_acute.as_ptr(),
                    utf8_e_acute.len() as u32,
                    0x8000,
                    std::ptr::null(),
                    &mut val_ptr as *mut _ as *mut c_void,
                    &mut val_len,
                ),
                TRUE
            );
            let dw_val_type = std::ptr::read_unaligned(val_ptr as *const u32);
            let cb_val = std::ptr::read_unaligned(val_ptr.add(8) as *const u32);
            let pb_val = std::ptr::read_unaligned(val_ptr.add(16) as *const *const u8);
            assert_eq!(dw_val_type, 13, "CERT_RDN_UTF8_STRING");
            assert_eq!(cb_val, 2);
            assert_eq!(
                std::slice::from_raw_parts(pb_val, 4),
                &[0xE9, 0x00, 0x00, 0x00],
                "UTF8String must decode as UTF-16LE with NUL terminator for stype={stype_any}"
            );
            crate::kernel32::memory::LocalFree(val_ptr as *mut c_void);
        }
        let utf8_cafe_val = super::asn1::encode_der_tlv(0x0C, "Café".as_bytes());
        let mut utf8_atv_body = super::asn1::encode_der_tlv(0x06, &[0x55, 0x04, 0x03]);
        utf8_atv_body.extend_from_slice(&utf8_cafe_val);
        let utf8_name_der = super::asn1::encode_der_tlv(
            0x30,
            &super::asn1::encode_der_tlv(0x31, &super::asn1::encode_der_tlv(0x30, &utf8_atv_body)),
        );
        for stype_name in [super::asn1::X509_NAME, X509_UNICODE_NAME] {
            let mut ni_ptr: *mut CertNameInfo = std::ptr::null_mut();
            let mut ni_len = 0u32;
            assert_eq!(
                CryptDecodeObjectEx(
                    X509_ASN_ENCODING,
                    stype_name as *const u8,
                    utf8_name_der.as_ptr(),
                    utf8_name_der.len() as u32,
                    0x8000,
                    std::ptr::null(),
                    &mut ni_ptr as *mut _ as *mut c_void,
                    &mut ni_len,
                ),
                TRUE
            );
            let ni_u = std::ptr::read_unaligned(ni_ptr);
            let rdn_u = std::ptr::read_unaligned(ni_u.rg_rdn);
            let attr_u = std::ptr::read_unaligned(rdn_u.rg_rdn_attr);
            assert_eq!(attr_u.dw_value_type, 13, "CERT_RDN_UTF8_STRING");
            assert_eq!(attr_u.value.cb_data, 8);
            assert_eq!(
                std::slice::from_raw_parts(attr_u.value.pb_data, 10),
                &[b'C', 0x00, b'a', 0x00, b'f', 0x00, 0xE9, 0x00, 0x00, 0x00],
                "X509_NAME UTF8String must decode as UTF-16LE for stype={stype_name}"
            );
            // Round-trip back through CryptEncodeObjectEx with the same struct type!
            let mut re_ptr: *mut u8 = std::ptr::null_mut();
            let mut re_len = 0u32;
            assert_eq!(
                CryptEncodeObjectEx(
                    X509_ASN_ENCODING,
                    stype_name as *const u8,
                    ni_ptr as *const c_void,
                    0x8000,
                    std::ptr::null(),
                    &mut re_ptr as *mut _ as *mut c_void,
                    &mut re_len,
                ),
                TRUE
            );
            assert_eq!(
                std::slice::from_raw_parts(re_ptr, re_len as usize),
                utf8_name_der.as_slice(),
                "UTF8String X509_NAME decode->encode must round-trip identically for stype={stype_name}"
            );
            crate::kernel32::memory::LocalFree(re_ptr as *mut c_void);
            crate::kernel32::memory::LocalFree(ni_ptr as *mut c_void);
        }

        // 2d. T61String (tag 0x14, CERT_RDN_T61_STRING = 5) with non-UTF-8 octets (0xA3):
        //     - X509_ANY_STRING / X509_NAME preserve exact 8-bit octet [0xA3, 0x00] (no U+FFFD!)
        //       and round-trip identically through CryptEncodeObjectEx(X509_NAME).
        //     - X509_UNICODE_ANY_STRING / X509_UNICODE_NAME fall back to 8-bit U+00A3 -> [0xA3, 0x00, 0x00, 0x00].
        let t61_a3: [u8; 3] = [0x14, 0x01, 0xA3];
        {
            let mut val_ptr: *mut u8 = std::ptr::null_mut();
            let mut val_len = 0u32;
            assert_eq!(
                CryptDecodeObjectEx(
                    X509_ASN_ENCODING,
                    super::asn1::X509_ANY_STRING as *const u8,
                    t61_a3.as_ptr(),
                    t61_a3.len() as u32,
                    0x8000,
                    std::ptr::null(),
                    &mut val_ptr as *mut _ as *mut c_void,
                    &mut val_len,
                ),
                TRUE
            );
            assert_eq!(std::ptr::read_unaligned(val_ptr as *const u32), 5); // CERT_RDN_T61_STRING
            assert_eq!(std::ptr::read_unaligned(val_ptr.add(8) as *const u32), 1);
            let pb = std::ptr::read_unaligned(val_ptr.add(16) as *const *const u8);
            assert_eq!(std::slice::from_raw_parts(pb, 2), &[0xA3, 0x00]);
            crate::kernel32::memory::LocalFree(val_ptr as *mut c_void);

            let mut wval_ptr: *mut u8 = std::ptr::null_mut();
            let mut wval_len = 0u32;
            assert_eq!(
                CryptDecodeObjectEx(
                    X509_ASN_ENCODING,
                    super::asn1::X509_UNICODE_ANY_STRING as *const u8,
                    t61_a3.as_ptr(),
                    t61_a3.len() as u32,
                    0x8000,
                    std::ptr::null(),
                    &mut wval_ptr as *mut _ as *mut c_void,
                    &mut wval_len,
                ),
                TRUE
            );
            assert_eq!(std::ptr::read_unaligned(wval_ptr as *const u32), 5);
            assert_eq!(std::ptr::read_unaligned(wval_ptr.add(8) as *const u32), 2);
            let wpb = std::ptr::read_unaligned(wval_ptr.add(16) as *const *const u8);
            assert_eq!(std::slice::from_raw_parts(wpb, 4), &[0xA3, 0x00, 0x00, 0x00]);
            crate::kernel32::memory::LocalFree(wval_ptr as *mut c_void);
        }
        let mut t61_atv_body = super::asn1::encode_der_tlv(0x06, &[0x55, 0x04, 0x03]);
        t61_atv_body.extend_from_slice(&t61_a3);
        let t61_name_der = super::asn1::encode_der_tlv(
            0x30,
            &super::asn1::encode_der_tlv(0x31, &super::asn1::encode_der_tlv(0x30, &t61_atv_body)),
        );
        {
            let mut ni_ptr: *mut CertNameInfo = std::ptr::null_mut();
            let mut ni_len = 0u32;
            assert_eq!(
                CryptDecodeObjectEx(
                    X509_ASN_ENCODING,
                    super::asn1::X509_NAME as *const u8,
                    t61_name_der.as_ptr(),
                    t61_name_der.len() as u32,
                    0x8000,
                    std::ptr::null(),
                    &mut ni_ptr as *mut _ as *mut c_void,
                    &mut ni_len,
                ),
                TRUE
            );
            let ni_t = std::ptr::read_unaligned(ni_ptr);
            let rdn_t = std::ptr::read_unaligned(ni_t.rg_rdn);
            let attr_t = std::ptr::read_unaligned(rdn_t.rg_rdn_attr);
            assert_eq!(attr_t.dw_value_type, 5);
            assert_eq!(attr_t.value.cb_data, 1);
            assert_eq!(std::slice::from_raw_parts(attr_t.value.pb_data, 2), &[0xA3, 0x00]);
            let mut re_ptr: *mut u8 = std::ptr::null_mut();
            let mut re_len = 0u32;
            assert_eq!(
                CryptEncodeObjectEx(
                    X509_ASN_ENCODING,
                    super::asn1::X509_NAME as *const u8,
                    ni_ptr as *const c_void,
                    0x8000,
                    std::ptr::null(),
                    &mut re_ptr as *mut _ as *mut c_void,
                    &mut re_len,
                ),
                TRUE
            );
            assert_eq!(
                std::slice::from_raw_parts(re_ptr, re_len as usize),
                t61_name_der.as_slice()
            );
            crate::kernel32::memory::LocalFree(re_ptr as *mut c_void);
            crate::kernel32::memory::LocalFree(ni_ptr as *mut c_void);
        }

        // 2e. T61String containing valid UTF-8 (`14 02 C3 A9`):
        //     - Without CRYPT_UNICODE_NAME_DECODE_DISABLE_IE4_UTF8_FLAG: decodes as U+00E9.
        //     - With CRYPT_UNICODE_NAME_DECODE_DISABLE_IE4_UTF8_FLAG (0x0100_0000): skips UTF-8
        //       and decodes as 8-bit U+00C3 U+00A9 across X509_UNICODE_ANY_STRING & X509_UNICODE_NAME.
        let t61_utf8_e: [u8; 4] = [0x14, 0x02, 0xC3, 0xA9];
        {
            let mut u_ptr: *mut u8 = std::ptr::null_mut();
            let mut u_len = 0u32;
            assert_eq!(
                CryptDecodeObjectEx(
                    X509_ASN_ENCODING,
                    super::asn1::X509_UNICODE_ANY_STRING as *const u8,
                    t61_utf8_e.as_ptr(),
                    t61_utf8_e.len() as u32,
                    0x8000,
                    std::ptr::null(),
                    &mut u_ptr as *mut _ as *mut c_void,
                    &mut u_len,
                ),
                TRUE
            );
            assert_eq!(std::ptr::read_unaligned(u_ptr.add(8) as *const u32), 2);
            let upb = std::ptr::read_unaligned(u_ptr.add(16) as *const *const u8);
            assert_eq!(std::slice::from_raw_parts(upb, 4), &[0xE9, 0x00, 0x00, 0x00]);
            crate::kernel32::memory::LocalFree(u_ptr as *mut c_void);

            let mut d_ptr: *mut u8 = std::ptr::null_mut();
            let mut d_len = 0u32;
            assert_eq!(
                CryptDecodeObjectEx(
                    X509_ASN_ENCODING,
                    super::asn1::X509_UNICODE_ANY_STRING as *const u8,
                    t61_utf8_e.as_ptr(),
                    t61_utf8_e.len() as u32,
                    0x8000 | super::decode::CRYPT_UNICODE_NAME_DECODE_DISABLE_IE4_UTF8_FLAG,
                    std::ptr::null(),
                    &mut d_ptr as *mut _ as *mut c_void,
                    &mut d_len,
                ),
                TRUE
            );
            assert_eq!(std::ptr::read_unaligned(d_ptr.add(8) as *const u32), 4);
            let dpb = std::ptr::read_unaligned(d_ptr.add(16) as *const *const u8);
            assert_eq!(
                std::slice::from_raw_parts(dpb, 6),
                &[0xC3, 0x00, 0xA9, 0x00, 0x00, 0x00],
                "CRYPT_UNICODE_NAME_DECODE_DISABLE_IE4_UTF8_FLAG must skip UTF-8 decoding for T.61"
            );
            crate::kernel32::memory::LocalFree(d_ptr as *mut c_void);

            let mut atv_u = super::asn1::encode_der_tlv(0x06, &[0x55, 0x04, 0x03]);
            atv_u.extend_from_slice(&t61_utf8_e);
            let name_u = super::asn1::encode_der_tlv(
                0x30,
                &super::asn1::encode_der_tlv(0x31, &super::asn1::encode_der_tlv(0x30, &atv_u)),
            );
            let mut ni_d: *mut CertNameInfo = std::ptr::null_mut();
            let mut ni_d_len = 0u32;
            assert_eq!(
                CryptDecodeObjectEx(
                    X509_ASN_ENCODING,
                    X509_UNICODE_NAME as *const u8,
                    name_u.as_ptr(),
                    name_u.len() as u32,
                    0x8000 | super::decode::CRYPT_UNICODE_NAME_DECODE_DISABLE_IE4_UTF8_FLAG,
                    std::ptr::null(),
                    &mut ni_d as *mut _ as *mut c_void,
                    &mut ni_d_len,
                ),
                TRUE
            );
            let attr_d = std::ptr::read_unaligned(std::ptr::read_unaligned((*ni_d).rg_rdn).rg_rdn_attr);
            assert_eq!(attr_d.value.cb_data, 4);
            assert_eq!(
                std::slice::from_raw_parts(attr_d.value.pb_data, 6),
                &[0xC3, 0x00, 0xA9, 0x00, 0x00, 0x00]
            );
            crate::kernel32::memory::LocalFree(ni_d as *mut c_void);
        }

        // 3. X509_ENHANCED_KEY_USAGE + X509_INTEGER + X509_ENUMERATED + X509_OBJECT_IDENTIFIER + X509_OCTET_STRING
        let eku_oids = [b"1.3.6.1.5.5.7.3.1\0".as_ptr(), b"1.3.6.1.5.5.7.3.3\0".as_ptr()];
        let eku_in = CertEnhkeyUsage {
            c_usage_identifier: 2,
            rgpsz_usage_identifier: eku_oids.as_ptr(),
        };
        let mut eku_der = [0u8; 64];
        let mut eku_der_len = eku_der.len() as u32;
        assert_eq!(
            CryptEncodeObjectEx(
                X509_ASN_ENCODING,
                X509_ENHANCED_KEY_USAGE as *const u8,
                &eku_in as *const _ as *const c_void,
                0,
                std::ptr::null(),
                eku_der.as_mut_ptr() as *mut c_void,
                &mut eku_der_len,
            ),
            TRUE
        );
        let mut eku_dec: *mut CertEnhkeyUsage = std::ptr::null_mut();
        let mut eku_dec_len = 0u32;
        assert_eq!(
            CryptDecodeObjectEx(
                X509_ASN_ENCODING,
                b"2.5.29.37\0".as_ptr(),
                eku_der.as_ptr(),
                eku_der_len,
                0x8000,
                std::ptr::null(),
                &mut eku_dec as *mut _ as *mut c_void,
                &mut eku_dec_len,
            ),
            TRUE
        );
        assert_eq!((*eku_dec).c_usage_identifier, 2);
        assert_eq!(
            crate::strings::from_ansi(*(*eku_dec).rgpsz_usage_identifier),
            "1.3.6.1.5.5.7.3.1"
        );
        assert_eq!(
            crate::strings::from_ansi(*(*eku_dec).rgpsz_usage_identifier.add(1)),
            "1.3.6.1.5.5.7.3.3"
        );
        crate::kernel32::memory::LocalFree(eku_dec as *mut c_void);

        // CryptDecodeObjectEx with CRYPT_DECODE_ALLOC_FLAG + custom CRYPT_DECODE_PARA.pfnAlloc
        static CUSTOM_ALLOC_CALLS: std::sync::atomic::AtomicUsize =
            std::sync::atomic::AtomicUsize::new(0);
        static CUSTOM_ALLOC_LAST_PTR: std::sync::atomic::AtomicUsize =
            std::sync::atomic::AtomicUsize::new(0);
        unsafe extern "C" fn custom_crypt_alloc(cb: usize) -> *mut c_void {
            CUSTOM_ALLOC_CALLS.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            let p = crate::heap::alloc(cb, true);
            CUSTOM_ALLOC_LAST_PTR.store(p as usize, std::sync::atomic::Ordering::SeqCst);
            p
        }
        #[repr(C)]
        struct CryptDecodePara {
            cb_size: u32,
            _pad: u32,
            pfn_alloc: usize,
            pfn_free: usize,
        }
        let decode_para = CryptDecodePara {
            cb_size: std::mem::size_of::<CryptDecodePara>() as u32,
            _pad: 0,
            pfn_alloc: custom_crypt_alloc as *const () as usize,
            pfn_free: 0,
        };
        let before_calls = CUSTOM_ALLOC_CALLS.load(std::sync::atomic::Ordering::SeqCst);
        let mut custom_eku: *mut CertEnhkeyUsage = std::ptr::null_mut();
        let mut custom_eku_len = 0u32;
        assert_eq!(
            CryptDecodeObjectEx(
                X509_ASN_ENCODING,
                b"2.5.29.37\0".as_ptr(),
                eku_der.as_ptr(),
                eku_der_len,
                0x8000,
                &decode_para as *const _ as *const c_void,
                &mut custom_eku as *mut _ as *mut c_void,
                &mut custom_eku_len,
            ),
            TRUE
        );
        assert_eq!(
            CUSTOM_ALLOC_CALLS.load(std::sync::atomic::Ordering::SeqCst),
            before_calls + 1
        );
        assert_eq!(
            custom_eku as usize,
            CUSTOM_ALLOC_LAST_PTR.load(std::sync::atomic::Ordering::SeqCst)
        );
        assert_eq!((*custom_eku).c_usage_identifier, 2);
        assert_eq!(
            crate::strings::from_ansi(*(*custom_eku).rgpsz_usage_identifier),
            "1.3.6.1.5.5.7.3.1"
        );
        crate::heap::free(custom_eku as *mut c_void);

        // X509_CERT_TO_BE_SIGNED: unwraps full signed certificate by default (dwFlags = 0),
        // and rejects signed wrapper / decodes raw TBS when CRYPT_DECODE_TO_BE_SIGNED_FLAG is set.
        let pfx_blob_dec = CryptDataBlob {
            cb_data: self::test_vectors::PFX_PBES2_AES256.len() as u32,
            pb_data: self::test_vectors::PFX_PBES2_AES256.as_ptr(),
        };
        let pfx_pw = crate::strings::to_wide_z("testpass123");
        let pfx_st = PFXImportCertStore(&pfx_blob_dec as *const _ as *const c_void, pfx_pw.as_ptr(), 0);
        let pfx_cert = CertEnumCertificatesInStore(pfx_st, std::ptr::null_mut());
        let pfx_cc = std::ptr::read_unaligned(pfx_cert as *const crate::misc::wintrust::CertContext);
        let signed_cert_der = std::slice::from_raw_parts(pfx_cc.pb_cert_encoded, pfx_cc.cb_cert_encoded as usize);

        let mut ci_ptr: *mut crate::misc::wintrust::CertInfo = std::ptr::null_mut();
        let mut ci_len = 0u32;
        assert_eq!(
            CryptDecodeObjectEx(
                X509_ASN_ENCODING,
                super::asn1::X509_CERT_TO_BE_SIGNED as *const u8,
                signed_cert_der.as_ptr(),
                signed_cert_der.len() as u32,
                0x8000, // CRYPT_DECODE_ALLOC_FLAG only (dwFlags without CRYPT_DECODE_TO_BE_SIGNED_FLAG)
                std::ptr::null(),
                &mut ci_ptr as *mut _ as *mut c_void,
                &mut ci_len,
            ),
            TRUE
        );
        assert!(!ci_ptr.is_null());
        assert_eq!((*ci_ptr).dw_version, 2); // X.509 v3
        assert!((*ci_ptr).serial_number.cb_data > 0);
        assert!((*ci_ptr).subject.cb_data > 0);
        assert!((*ci_ptr).subject_public_key_info.public_key.cb_data > 0);
        crate::kernel32::memory::LocalFree(ci_ptr as *mut c_void);

        // Passing signed cert with CRYPT_DECODE_TO_BE_SIGNED_FLAG (0x2) must NOT unwrap it -> fails
        let mut bad_ci_len = 0u32;
        assert_eq!(
            CryptDecodeObjectEx(
                X509_ASN_ENCODING,
                super::asn1::X509_CERT_TO_BE_SIGNED as *const u8,
                signed_cert_der.as_ptr(),
                signed_cert_der.len() as u32,
                super::decode::CRYPT_DECODE_TO_BE_SIGNED_FLAG,
                std::ptr::null(),
                std::ptr::null_mut(),
                &mut bad_ci_len,
            ),
            FALSE
        );

        // Extract raw TBS from signed cert via X509_CERT and decode it with CRYPT_DECODE_TO_BE_SIGNED_FLAG
        let mut signed_info_ptr: *mut u8 = std::ptr::null_mut();
        let mut signed_info_len = 0u32;
        assert_eq!(
            CryptDecodeObjectEx(
                X509_ASN_ENCODING,
                super::asn1::X509_CERT as *const u8,
                signed_cert_der.as_ptr(),
                signed_cert_der.len() as u32,
                0x8000,
                std::ptr::null(),
                &mut signed_info_ptr as *mut _ as *mut c_void,
                &mut signed_info_len,
            ),
            TRUE
        );
        let tbs_blob = std::ptr::read_unaligned(signed_info_ptr as *const CryptDataBlob);
        // Verify X509_CERT reverses signature bytes by default and preserves DER order with
        // CRYPT_DECODE_NO_SIGNATURE_BYTE_REVERSAL_FLAG.
        let (_, _) = super::asn1::parse_der_item(&signed_cert_der).unwrap();
        let outer_cert_kids =
            super::asn1::der_item_children(super::asn1::parse_der_item(&signed_cert_der).unwrap().0.val)
                .unwrap();
        let der_sig = &outer_cert_kids[2].val[1..];
        let mut expected_rev_sig = der_sig.to_vec();
        expected_rev_sig.reverse();
        let dec_sig_blob =
            std::ptr::read_unaligned(signed_info_ptr.add(40) as *const crate::misc::wintrust::CryptBitBlob);
        assert_eq!(
            std::slice::from_raw_parts(dec_sig_blob.pb_data, dec_sig_blob.cb_data as usize),
            expected_rev_sig.as_slice()
        );
        let mut signed_norev_ptr: *mut u8 = std::ptr::null_mut();
        let mut signed_norev_len = 0u32;
        assert_eq!(
            CryptDecodeObjectEx(
                X509_ASN_ENCODING,
                super::asn1::X509_CERT as *const u8,
                signed_cert_der.as_ptr(),
                signed_cert_der.len() as u32,
                0x8000 | super::decode::CRYPT_DECODE_NO_SIGNATURE_BYTE_REVERSAL_FLAG,
                std::ptr::null(),
                &mut signed_norev_ptr as *mut _ as *mut c_void,
                &mut signed_norev_len,
            ),
            TRUE
        );
        let norev_sig_blob =
            std::ptr::read_unaligned(signed_norev_ptr.add(40) as *const crate::misc::wintrust::CryptBitBlob);
        assert_eq!(
            std::slice::from_raw_parts(norev_sig_blob.pb_data, norev_sig_blob.cb_data as usize),
            der_sig
        );
        crate::kernel32::memory::LocalFree(signed_norev_ptr as *mut c_void);

        let mut ci_tbs_ptr: *mut crate::misc::wintrust::CertInfo = std::ptr::null_mut();
        let mut ci_tbs_len = 0u32;
        assert_eq!(
            CryptDecodeObjectEx(
                X509_ASN_ENCODING,
                super::asn1::X509_CERT_TO_BE_SIGNED as *const u8,
                tbs_blob.pb_data,
                tbs_blob.cb_data,
                0x8000 | super::decode::CRYPT_DECODE_TO_BE_SIGNED_FLAG,
                std::ptr::null(),
                &mut ci_tbs_ptr as *mut _ as *mut c_void,
                &mut ci_tbs_len,
            ),
            TRUE
        );
        assert_eq!((*ci_tbs_ptr).dw_version, 2);
        crate::kernel32::memory::LocalFree(ci_tbs_ptr as *mut c_void);
        crate::kernel32::memory::LocalFree(signed_info_ptr as *mut c_void);
        CertFreeCertificateContext(pfx_cert);
        CertCloseStore(pfx_st, 0);

        // X509_CERT_CRL_TO_BE_SIGNED: unwraps signed CertificateList by default and supports CRYPT_DECODE_TO_BE_SIGNED_FLAG
        let sha256_rsa_alg = encode_der_tlv(
            0x30,
            &[
                0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0B, 0x05, 0x00,
            ],
        );
        let crl_issuer = encode_der_tlv(
            0x30,
            &encode_der_tlv(
                0x31,
                &encode_der_tlv(0x30, &[0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x02, b'C', b'A']),
            ),
        );
        let mut tbs_crl_body = Vec::new();
        tbs_crl_body.extend_from_slice(&encode_der_tlv(0x02, &[0x01])); // version v2
        tbs_crl_body.extend_from_slice(&sha256_rsa_alg);
        tbs_crl_body.extend_from_slice(&crl_issuer);
        tbs_crl_body.extend_from_slice(&encode_der_tlv(0x17, b"260101000000Z"));
        let tbs_crl = encode_der_tlv(0x30, &tbs_crl_body);
        let mut signed_crl_body = Vec::new();
        signed_crl_body.extend_from_slice(&tbs_crl);
        signed_crl_body.extend_from_slice(&sha256_rsa_alg);
        signed_crl_body.extend_from_slice(&encode_der_tlv(0x03, &[0x00, 0xAA, 0xBB]));
        let signed_crl = encode_der_tlv(0x30, &signed_crl_body);

        let mut crl_info_buf = [0u8; 256];
        let mut crl_info_len = crl_info_buf.len() as u32;
        assert_eq!(
            CryptDecodeObjectEx(
                X509_ASN_ENCODING,
                super::decode::X509_CERT_CRL_TO_BE_SIGNED as *const u8,
                signed_crl.as_ptr(),
                signed_crl.len() as u32,
                0,
                std::ptr::null(),
                crl_info_buf.as_mut_ptr() as *mut c_void,
                &mut crl_info_len,
            ),
            TRUE
        );
        assert_eq!(std::ptr::read_unaligned(crl_info_buf.as_ptr() as *const u32), 1);
        let mut crl_tbs_len = crl_info_buf.len() as u32;
        assert_eq!(
            CryptDecodeObjectEx(
                X509_ASN_ENCODING,
                super::decode::X509_CERT_CRL_TO_BE_SIGNED as *const u8,
                tbs_crl.as_ptr(),
                tbs_crl.len() as u32,
                super::decode::CRYPT_DECODE_TO_BE_SIGNED_FLAG,
                std::ptr::null(),
                crl_info_buf.as_mut_ptr() as *mut c_void,
                &mut crl_tbs_len,
            ),
            TRUE
        );
        assert_eq!(std::ptr::read_unaligned(crl_info_buf.as_ptr() as *const u32), 1);

        // X509_ENUMERATED & X509_INTEGER
        let enum_in = 5i32;
        let mut enum_der = [0u8; 16];
        let mut enum_der_len = 16u32;
        assert_eq!(
            CryptEncodeObjectEx(
                X509_ASN_ENCODING,
                X509_ENUMERATED as *const u8,
                &enum_in as *const _ as *const c_void,
                0,
                std::ptr::null(),
                enum_der.as_mut_ptr() as *mut c_void,
                &mut enum_der_len,
            ),
            TRUE
        );
        assert_eq!(enum_der[0], 0x0A);
        let mut enum_out = 0i32;
        let mut enum_out_len = 4u32;
        assert_eq!(
            CryptDecodeObject(
                X509_ASN_ENCODING,
                X509_ENUMERATED as *const u8,
                enum_der.as_ptr(),
                enum_der_len,
                0,
                &mut enum_out as *mut _ as *mut c_void,
                &mut enum_out_len,
            ),
            TRUE
        );
        assert_eq!(enum_out, 5);

        let int_der = encode_der_tlv(0x02, &[0xFF, 0x80]); // -128
        let mut int_out = 0i32;
        let mut int_out_len = 4u32;
        assert_eq!(
            CryptDecodeObject(
                X509_ASN_ENCODING,
                X509_INTEGER as *const u8,
                int_der.as_ptr(),
                int_der.len() as u32,
                0,
                &mut int_out as *mut _ as *mut c_void,
                &mut int_out_len,
            ),
            TRUE
        );
        assert_eq!(int_out, -128);

        // RSA_CSP_PUBLICKEYBLOB & CNG_RSA_PUBLIC_KEY_BLOB roundtrip + SPKI conversion
        let rsa_pub_der = encode_der_tlv(
            0x30,
            &[
                encode_der_tlv(0x02, &[0x00, 0xC1, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08]),
                encode_der_tlv(0x02, &[0x01, 0x00, 0x01]),
            ]
            .concat(),
        );
        let mut csp_ptr: *mut u8 = std::ptr::null_mut();
        let mut csp_len = 0u32;
        assert_eq!(
            CryptDecodeObjectEx(
                X509_ASN_ENCODING,
                RSA_CSP_PUBLICKEYBLOB as *const u8,
                rsa_pub_der.as_ptr(),
                rsa_pub_der.len() as u32,
                0x8000,
                std::ptr::null(),
                &mut csp_ptr as *mut _ as *mut c_void,
                &mut csp_len,
            ),
            TRUE
        );
        assert_eq!(csp_len, 28);
        assert_eq!(std::ptr::read_unaligned(csp_ptr.add(8) as *const u32), 0x3141_5352);
        assert_eq!(std::ptr::read_unaligned(csp_ptr.add(12) as *const u32), 64);
        assert_eq!(std::ptr::read_unaligned(csp_ptr.add(16) as *const u32), 65537);
        assert_eq!(*csp_ptr.add(20), 0x08); // LE modulus
        crate::kernel32::memory::LocalFree(csp_ptr as *mut c_void);

        let mut cng_ptr: *mut u8 = std::ptr::null_mut();
        let mut cng_len = 0u32;
        assert_eq!(
            CryptDecodeObjectEx(
                X509_ASN_ENCODING,
                CNG_RSA_PUBLIC_KEY_BLOB as *const u8,
                rsa_pub_der.as_ptr(),
                rsa_pub_der.len() as u32,
                0x8000,
                std::ptr::null(),
                &mut cng_ptr as *mut _ as *mut c_void,
                &mut cng_len,
            ),
            TRUE
        );
        assert_eq!(cng_len, 24 + 3 + 8);
        crate::kernel32::memory::LocalFree(cng_ptr as *mut c_void);

        // X509_OCTET_STRING, X509_MULTI_BYTE_UINT, X509_OBJECT_IDENTIFIER, X509_AUTHORITY_KEY_ID2, X509_PUBLIC_KEY_INFO
        let oct_der = encode_der_tlv(0x04, b"hello");
        let mut oct_out: *mut CryptDataBlob = std::ptr::null_mut();
        let mut oct_len = 0u32;
        assert_eq!(
            CryptDecodeObjectEx(
                X509_ASN_ENCODING,
                X509_OCTET_STRING as *const u8,
                oct_der.as_ptr(),
                oct_der.len() as u32,
                0x8000,
                std::ptr::null(),
                &mut oct_out as *mut _ as *mut c_void,
                &mut oct_len,
            ),
            TRUE
        );
        assert_eq!(
            std::slice::from_raw_parts((*oct_out).pb_data, (*oct_out).cb_data as usize),
            b"hello"
        );
        crate::kernel32::memory::LocalFree(oct_out as *mut c_void);

        // Verify Windows SDK numeric identifiers directly (wincrypt.h):
        // 35 = X509_CRL_DIST_POINTS, 38 = X509_MULTI_BYTE_UINT, 48 = PKCS_ATTRIBUTES
        assert_eq!(X509_MULTI_BYTE_UINT, 38);
        let uint_der = encode_der_tlv(0x02, &[0x00, 0xAB, 0xCD]);
        let mut uint_out: *mut CryptDataBlob = std::ptr::null_mut();
        let mut uint_len = 0u32;
        assert_eq!(
            CryptDecodeObjectEx(
                X509_ASN_ENCODING,
                38 as *const u8, // X509_MULTI_BYTE_UINT
                uint_der.as_ptr(),
                uint_der.len() as u32,
                0x8000,
                std::ptr::null(),
                &mut uint_out as *mut _ as *mut c_void,
                &mut uint_len,
            ),
            TRUE
        );
        assert_eq!(
            std::slice::from_raw_parts((*uint_out).pb_data, (*uint_out).cb_data as usize),
            &[0xCD, 0xAB]
        );
        crate::kernel32::memory::LocalFree(uint_out as *mut c_void);

        let cdp_uri = encode_der_tlv(0x86, b"http://crl.example.com/root.crl");
        let cdp_der = encode_der_tlv(
            0x30,
            &encode_der_tlv(0x30, &encode_der_tlv(0xA0, &encode_der_tlv(0xA0, &cdp_uri))),
        );
        let mut cdp_out: *mut u8 = std::ptr::null_mut();
        let mut cdp_len = 0u32;
        assert_eq!(
            CryptDecodeObjectEx(
                X509_ASN_ENCODING,
                35 as *const u8, // X509_CRL_DIST_POINTS
                cdp_der.as_ptr(),
                cdp_der.len() as u32,
                0x8000,
                std::ptr::null(),
                &mut cdp_out as *mut _ as *mut c_void,
                &mut cdp_len,
            ),
            TRUE
        );
        assert_eq!(std::ptr::read_unaligned(cdp_out as *const u32), 1);
        crate::kernel32::memory::LocalFree(cdp_out as *mut c_void);

        let oid_der = encode_der_tlv(0x06, &[0x55, 0x04, 0x03]);
        let mut oid_out: *mut *const u8 = std::ptr::null_mut();
        let mut oid_len = 0u32;
        assert_eq!(
            CryptDecodeObjectEx(
                X509_ASN_ENCODING,
                X509_OBJECT_IDENTIFIER as *const u8,
                oid_der.as_ptr(),
                oid_der.len() as u32,
                0x8000,
                std::ptr::null(),
                &mut oid_out as *mut _ as *mut c_void,
                &mut oid_len,
            ),
            TRUE
        );
        assert_eq!(crate::strings::from_ansi(*oid_out), "2.5.4.3");
        crate::kernel32::memory::LocalFree(oid_out as *mut c_void);

        let aki_der = encode_der_tlv(0x30, &encode_der_tlv(0x80, &[0x11, 0x22, 0x33, 0x44]));
        let mut aki_out: *mut CryptDataBlob = std::ptr::null_mut();
        let mut aki_len = 0u32;
        assert_eq!(
            CryptDecodeObjectEx(
                X509_ASN_ENCODING,
                X509_AUTHORITY_KEY_ID2 as *const u8,
                aki_der.as_ptr(),
                aki_der.len() as u32,
                0x8000,
                std::ptr::null(),
                &mut aki_out as *mut _ as *mut c_void,
                &mut aki_len,
            ),
            TRUE
        );
        assert_eq!(
            std::slice::from_raw_parts((*aki_out).pb_data, (*aki_out).cb_data as usize),
            &[0x11, 0x22, 0x33, 0x44]
        );
        crate::kernel32::memory::LocalFree(aki_out as *mut c_void);

        // X509_PUBLIC_KEY_INFO decode + spki_to_capi_public_key_blob
        let spki_der = encode_der_tlv(
            0x30,
            &[
                encode_der_tlv(
                    0x30,
                    &[
                        encode_der_tlv(0x06, &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01]),
                        encode_der_tlv(0x05, &[]),
                    ]
                    .concat(),
                ),
                encode_der_tlv(0x03, &[&[0x00u8][..], rsa_pub_der.as_slice()].concat()),
            ]
            .concat(),
        );
        let mut spki_out: *mut c_void = std::ptr::null_mut();
        let mut spki_len = 0u32;
        assert_eq!(
            CryptDecodeObjectEx(
                X509_ASN_ENCODING,
                X509_PUBLIC_KEY_INFO as *const u8,
                spki_der.as_ptr(),
                spki_der.len() as u32,
                0x8000,
                std::ptr::null(),
                &mut spki_out as *mut _ as *mut c_void,
                &mut spki_len,
            ),
            TRUE
        );
        let capi_blob = super::decode::spki_to_capi_public_key_blob(spki_out).unwrap();
        assert_eq!(capi_blob.len(), 28);
        assert_eq!(u32::from_le_bytes(capi_blob[8..12].try_into().unwrap()), 0x3141_5352);
        crate::kernel32::memory::LocalFree(spki_out);

        // PKCS_ATTRIBUTES (SDK ID 48) accepts implicit unsigned-attributes tag 0xA1 and round-trips via CryptEncodeObjectEx
        let unauth_attr_item = encode_der_tlv(
            0x30,
            &[
                encode_der_tlv(0x06, &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x06]), // countersignature
                encode_der_tlv(0x31, &encode_der_tlv(0x04, &[0xAA, 0xBB])),
            ]
            .concat(),
        );
        let unauth_attrs_a1 = encode_der_tlv(0xA1, &unauth_attr_item);
        let mut unauth_out: *mut u8 = std::ptr::null_mut();
        let mut unauth_len = 0u32;
        assert_eq!(
            CryptDecodeObjectEx(
                X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                48 as *const u8, // PKCS_ATTRIBUTES
                unauth_attrs_a1.as_ptr(),
                unauth_attrs_a1.len() as u32,
                0x8000,
                std::ptr::null(),
                &mut unauth_out as *mut _ as *mut c_void,
                &mut unauth_len,
            ),
            TRUE
        );
        assert_eq!(std::ptr::read_unaligned(unauth_out as *const u32), 1);
        let mut enc_attrs_ptr: *mut u8 = std::ptr::null_mut();
        let mut enc_attrs_len = 0u32;
        assert_eq!(
            CryptEncodeObjectEx(
                X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                48 as *const u8, // PKCS_ATTRIBUTES
                unauth_out as *const c_void,
                0x8000,
                std::ptr::null(),
                &mut enc_attrs_ptr as *mut _ as *mut c_void,
                &mut enc_attrs_len,
            ),
            TRUE
        );
        assert!(enc_attrs_len > 0 && !enc_attrs_ptr.is_null());
        crate::kernel32::memory::LocalFree(enc_attrs_ptr as *mut c_void);
        crate::kernel32::memory::LocalFree(unauth_out as *mut c_void);

        // Unknown struct type -> ERROR_FILE_NOT_FOUND
        let mut dummy_len = 0u32;
        assert_eq!(
            CryptDecodeObjectEx(
                X509_ASN_ENCODING,
                9999 as *const u8,
                oct_der.as_ptr(),
                oct_der.len() as u32,
                0,
                std::ptr::null(),
                std::ptr::null_mut(),
                &mut dummy_len,
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);

        // CryptStringToBinaryA: CRYPT_STRING_PERCENTESCAPE (0x0E) + invalid flag -> ERROR_INVALID_DATA
        let pct = b"Hi%20There%21\0";
        let mut pout = [0u8; 32];
        let mut plen = 32u32;
        assert_eq!(
            CryptStringToBinaryA(
                pct.as_ptr(),
                0,
                CRYPT_STRING_PERCENTESCAPE,
                pout.as_mut_ptr(),
                &mut plen,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            TRUE
        );
        assert_eq!(&pout[..plen as usize], b"Hi There!");

        assert_eq!(
            CryptStringToBinaryA(
                pct.as_ptr(),
                0,
                0x9999,
                pout.as_mut_ptr(),
                &mut plen,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_DATA);
    }
}

#[test]
fn pfx_import_crypt_msg_verify_properties_and_crl_ctl() {
    use super::pkcs::{
        CMSG_CERT_COUNT_PARAM, CMSG_CONTENT_PARAM, CMSG_SIGNER_AUTH_ATTR_PARAM,
        CMSG_SIGNER_CERT_INFO_PARAM, CMSG_TYPE_PARAM,
    };
    use super::store::{
        CERT_FRIENDLY_NAME_PROP_ID, CERT_KEY_IDENTIFIER_PROP_ID, CERT_KEY_PROV_INFO_PROP_ID,
        CERT_MD5_HASH_PROP_ID, CERT_SHA1_HASH_PROP_ID, CERT_SHA256_HASH_PROP_ID,
        CERT_SUBJECT_NAME_MD5_HASH_PROP_ID,
    };
    use self::test_vectors::{
        PFX_CA_FIRST_NO_KEY_ID, PFX_PBES1_LEGACY, PFX_PBES2_AES256, PKCS7_SIGNED_DER,
    };

    unsafe {
        // 1. PFXImportCertStore: modern PBES2 AES-256-CBC + SHA-256 MAC
        let blob_aes = CryptDataBlob {
            cb_data: PFX_PBES2_AES256.len() as u32,
            pb_data: PFX_PBES2_AES256.as_ptr(),
        };
        let wrong_pw = crate::strings::to_wide_z("wrongpass");
        assert!(PFXImportCertStore(&blob_aes as *const _ as *const c_void, wrong_pw.as_ptr(), 0).is_null());
        assert_eq!(crate::teb::last_error(), 86); // ERROR_INVALID_PASSWORD

        let good_pw = crate::strings::to_wide_z("testpass123");
        let st_aes = PFXImportCertStore(&blob_aes as *const _ as *const c_void, good_pw.as_ptr(), 0);
        assert!(!st_aes.is_null(), "PBES2 AES-256 PFX import must succeed");
        let cert = CertEnumCertificatesInStore(st_aes, std::ptr::null_mut());
        assert!(!cert.is_null());

        // Verify CertGetCertificateContextProperty: friendlyName, SHA1, MD5, SHA256, SKI, KEY_PROV_INFO
        let mut fname_buf = [0u16; 64];
        let mut fname_cb = (fname_buf.len() * 2) as u32;
        assert_eq!(
            CertGetCertificateContextProperty(
                cert,
                CERT_FRIENDLY_NAME_PROP_ID,
                fname_buf.as_mut_ptr() as *mut c_void,
                &mut fname_cb,
            ),
            TRUE
        );
        assert_eq!(crate::strings::from_wide(fname_buf.as_ptr()), "PortFactory Friendly");

        let mut sha1 = [0u8; 20];
        let mut sha1_len = 20u32;
        assert_eq!(
            CertGetCertificateContextProperty(cert, CERT_SHA1_HASH_PROP_ID, sha1.as_mut_ptr() as *mut c_void, &mut sha1_len),
            TRUE
        );
        assert_eq!(sha1_len, 20);
        let mut md5 = [0u8; 16];
        let mut md5_len = 16u32;
        assert_eq!(
            CertGetCertificateContextProperty(cert, CERT_MD5_HASH_PROP_ID, md5.as_mut_ptr() as *mut c_void, &mut md5_len),
            TRUE
        );
        assert_eq!(md5_len, 16);
        let mut sha256 = [0u8; 32];
        let mut sha256_len = 32u32;
        assert_eq!(
            CertGetCertificateContextProperty(cert, CERT_SHA256_HASH_PROP_ID, sha256.as_mut_ptr() as *mut c_void, &mut sha256_len),
            TRUE
        );
        assert_eq!(sha256_len, 32);

        let mut ski_len = 0u32;
        assert_eq!(
            CertGetCertificateContextProperty(cert, CERT_KEY_IDENTIFIER_PROP_ID, std::ptr::null_mut(), &mut ski_len),
            TRUE
        );
        assert_eq!(ski_len, 20);

        let mut subj_md5_len = 0u32;
        assert_eq!(
            CertGetCertificateContextProperty(cert, CERT_SUBJECT_NAME_MD5_HASH_PROP_ID, std::ptr::null_mut(), &mut subj_md5_len),
            TRUE
        );
        assert_eq!(subj_md5_len, 16);

        // Private key was matched -> CERT_KEY_PROV_INFO_PROP_ID succeeds
        let mut kpi_len = 0u32;
        assert_eq!(
            CertGetCertificateContextProperty(cert, CERT_KEY_PROV_INFO_PROP_ID, std::ptr::null_mut(), &mut kpi_len),
            TRUE
        );
        assert!(kpi_len >= 48);
        assert!(lookup_cert_private_key_and_chain(cert).is_some());

        // CertVerifySubjectCertificateContext: self-signed cert verifies its own signature & validity
        let mut flags = 0x1 | 0x2 | 0x4; // SIG | TIME | REVOCATION
        assert_eq!(CertVerifySubjectCertificateContext(cert, cert, &mut flags), TRUE);
        assert_eq!(flags & 0x1, 0, "valid self-signed signature must clear SIGNATURE_FLAG");
        assert_eq!(flags & 0x2, 0, "valid cert time must clear TIME_VALIDITY_FLAG");
        assert_eq!(flags & 0x0001_0004, 0x0001_0004, "no CRL sets REVOCATION | NO_CRL");

        CertFreeCertificateContext(cert);
        CertCloseStore(st_aes, 0);

        // 2. PFXImportCertStore: legacy PBES1 3DES-CBC + RC2-40-CBC + SHA-1 MAC
        let blob_leg = CryptDataBlob {
            cb_data: PFX_PBES1_LEGACY.len() as u32,
            pb_data: PFX_PBES1_LEGACY.as_ptr(),
        };
        let leg_pw = crate::strings::to_wide_z("legacy456");
        let st_leg = PFXImportCertStore(&blob_leg as *const _ as *const c_void, leg_pw.as_ptr(), 0);
        assert!(!st_leg.is_null(), "Legacy PBES1 PFX import must succeed");
        let c_leg = CertEnumCertificatesInStore(st_leg, std::ptr::null_mut());
        assert!(!c_leg.is_null());
        let mut lf_buf = [0u16; 64];
        let mut lf_cb = (lf_buf.len() * 2) as u32;
        assert_eq!(
            CertGetCertificateContextProperty(c_leg, CERT_FRIENDLY_NAME_PROP_ID, lf_buf.as_mut_ptr() as *mut c_void, &mut lf_cb),
            TRUE
        );
        assert_eq!(crate::strings::from_wide(lf_buf.as_ptr()), "Legacy Friendly");
        assert!(lookup_cert_private_key_and_chain(c_leg).is_some());
        CertFreeCertificateContext(c_leg);
        CertCloseStore(st_leg, 0);

        // 2b. PFXImportCertStore: CA-first PFX with zero localKeyId bag attributes must match
        //     the private key to the leaf certificate by SPKI, never blindly to the first cert.
        let blob_noid = CryptDataBlob {
            cb_data: PFX_CA_FIRST_NO_KEY_ID.len() as u32,
            pb_data: PFX_CA_FIRST_NO_KEY_ID.as_ptr(),
        };
        let empty_pw = crate::strings::to_wide_z("");
        let st_noid = PFXImportCertStore(&blob_noid as *const _ as *const c_void, empty_pw.as_ptr(), 0);
        assert!(!st_noid.is_null(), "CA-first attribute-free PFX import must succeed");
        let c_first = CertEnumCertificatesInStore(st_noid, std::ptr::null_mut());
        assert!(!c_first.is_null(), "first cert (CA) must be present");
        let mut cn1 = [0u8; 64];
        CertGetNameStringA(c_first, 4, 0, std::ptr::null_mut(), cn1.as_mut_ptr(), cn1.len() as u32);
        assert_eq!(crate::strings::from_ansi(cn1.as_ptr()), "NoIdTestCA");
        assert!(
            lookup_cert_private_key_and_chain(c_first).is_none(),
            "CA cert must NOT receive leaf private key when localKeyId is omitted"
        );
        let mut ca_kpi_len = 0u32;
        assert_eq!(
            CertGetCertificateContextProperty(c_first, CERT_KEY_PROV_INFO_PROP_ID, std::ptr::null_mut(), &mut ca_kpi_len),
            FALSE
        );

        let c_second = CertEnumCertificatesInStore(st_noid, c_first);
        assert!(!c_second.is_null(), "second cert (leaf) must be present");
        let mut cn2 = [0u8; 64];
        CertGetNameStringA(c_second, 4, 0, std::ptr::null_mut(), cn2.as_mut_ptr(), cn2.len() as u32);
        assert_eq!(crate::strings::from_ansi(cn2.as_ptr()), "NoIdTestLeaf");
        let (leaf_chain, leaf_key) = lookup_cert_private_key_and_chain(c_second)
            .expect("leaf cert must match its private key by SPKI without localKeyId");
        assert_eq!(leaf_chain.len(), 2, "leaf chain should include leaf + CA from store");
        assert!(!leaf_key.is_empty());
        let mut leaf_kpi_len = 0u32;
        assert_eq!(
            CertGetCertificateContextProperty(c_second, CERT_KEY_PROV_INFO_PROP_ID, std::ptr::null_mut(), &mut leaf_kpi_len),
            TRUE
        );
        assert!(CertEnumCertificatesInStore(st_noid, c_second).is_null());
        CertCloseStore(st_noid, 0);

        // 2c. PFXImportCertStore: malformed MacData-free PBES2 PFX with empty or truncated IV
        //     must be safely rejected before invoking CommonCrypto CCCrypt.
        for (enc_oid, bad_iv) in [
            (&[0x60u8, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x01, 0x2A][..], &[][..]), // AES-256-CBC empty IV
            (&[0x60u8, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x01, 0x2A][..], &[1u8, 2, 3, 4][..]), // AES-256-CBC 4B IV
            (&[0x2Au8, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x03, 0x07][..], &[1u8, 2, 3][..]), // 3DES-CBC 3B IV
        ] {
            let kdf = encode_der_tlv(
                0x30,
                &[
                    encode_der_tlv(0x06, &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x05, 0x0C]),
                    encode_der_tlv(
                        0x30,
                        &[
                            encode_der_tlv(0x04, &[0xAA; 8]),
                            encode_der_tlv(0x02, &[0x01]),
                        ]
                        .concat(),
                    ),
                ]
                .concat(),
            );
            let enc = encode_der_tlv(
                0x30,
                &[encode_der_tlv(0x06, enc_oid), encode_der_tlv(0x04, bad_iv)].concat(),
            );
            let pbes2 = encode_der_tlv(
                0x30,
                &[
                    encode_der_tlv(0x06, &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x05, 0x0D]),
                    encode_der_tlv(0x30, &[kdf, enc].concat()),
                ]
                .concat(),
            );
            let eci = encode_der_tlv(
                0x30,
                &[
                    encode_der_tlv(0x06, &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x01]),
                    pbes2,
                    encode_der_tlv(0x80, &[0x55; 16]),
                ]
                .concat(),
            );
            let ed = encode_der_tlv(0x30, &[encode_der_tlv(0x02, &[0x00]), eci].concat());
            let ed_ci = encode_der_tlv(
                0x30,
                &[
                    encode_der_tlv(0x06, &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x06]),
                    encode_der_tlv(0xA0, &ed),
                ]
                .concat(),
            );
            let auth_safe = encode_der_tlv(0x30, &ed_ci);
            let outer_ci = encode_der_tlv(
                0x30,
                &[
                    encode_der_tlv(0x06, &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x01]),
                    encode_der_tlv(0xA0, &encode_der_tlv(0x04, &auth_safe)),
                ]
                .concat(),
            );
            let bad_pfx = encode_der_tlv(0x30, &[encode_der_tlv(0x02, &[0x03]), outer_ci].concat());
            let bad_blob = CryptDataBlob {
                cb_data: bad_pfx.len() as u32,
                pb_data: bad_pfx.as_ptr(),
            };
            assert!(
                PFXImportCertStore(&bad_blob as *const _ as *const c_void, empty_pw.as_ptr(), 0)
                    .is_null(),
                "PFX with invalid PBES2 IV length ({} bytes) must be rejected",
                bad_iv.len()
            );
        }

        // 3. CryptMsgOpenToDecode + chunked CryptMsgUpdate + CryptMsgGetParam
        let h_msg = CryptMsgOpenToDecode(
            X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        assert!(!h_msg.is_null());
        let mid = PKCS7_SIGNED_DER.len() / 2;
        assert_eq!(CryptMsgUpdate(h_msg, PKCS7_SIGNED_DER.as_ptr(), mid as u32, FALSE), TRUE);
        assert_eq!(
            CryptMsgUpdate(
                h_msg,
                PKCS7_SIGNED_DER[mid..].as_ptr(),
                (PKCS7_SIGNED_DER.len() - mid) as u32,
                TRUE,
            ),
            TRUE
        );
        let mut mtype = 0u32;
        let mut mtype_len = 4u32;
        assert_eq!(
            CryptMsgGetParam(h_msg, CMSG_TYPE_PARAM, 0, &mut mtype as *mut _ as *mut c_void, &mut mtype_len),
            TRUE
        );
        assert_eq!(mtype, 2); // CMSG_SIGNED
        let mut ccnt = 0u32;
        let mut ccnt_len = 4u32;
        assert_eq!(
            CryptMsgGetParam(h_msg, CMSG_CERT_COUNT_PARAM, 0, &mut ccnt as *mut _ as *mut c_void, &mut ccnt_len),
            TRUE
        );
        assert_eq!(ccnt, 1);
        let mut content = [0u8; 64];
        let mut clen = 64u32;
        assert_eq!(
            CryptMsgGetParam(h_msg, CMSG_CONTENT_PARAM, 0, content.as_mut_ptr() as *mut c_void, &mut clen),
            TRUE
        );
        assert_eq!(&content[..clen as usize], b"Hello PKCS7 Signed World!");
        let mut si_len = 0u32;
        assert_eq!(
            CryptMsgGetParam(h_msg, CMSG_SIGNER_INFO_PARAM, 0, std::ptr::null_mut(), &mut si_len),
            TRUE
        );
        assert!(si_len > std::mem::size_of::<crate::misc::wintrust::CmsgSignerInfo>() as u32);
        let mut si_buf = vec![0u8; si_len as usize];
        assert_eq!(
            CryptMsgGetParam(
                h_msg,
                CMSG_SIGNER_INFO_PARAM,
                0,
                si_buf.as_mut_ptr() as *mut c_void,
                &mut si_len,
            ),
            TRUE
        );
        let si_val = std::ptr::read_unaligned(
            si_buf.as_ptr() as *const crate::misc::wintrust::CmsgSignerInfo,
        );
        assert!(si_val.auth_attrs_count > 0, "CMSG_SIGNER_INFO_PARAM must include AuthAttrs");
        assert!(!si_val.auth_attrs_ptr.is_null());
        let first_attr_oid_ptr =
            std::ptr::read_unaligned(si_val.auth_attrs_ptr as *const *const u8);
        assert!(!first_attr_oid_ptr.is_null());
        assert!(!crate::strings::from_ansi(first_attr_oid_ptr).is_empty());

        let mut sci_len = 0u32;
        assert_eq!(
            CryptMsgGetParam(h_msg, CMSG_SIGNER_CERT_INFO_PARAM, 0, std::ptr::null_mut(), &mut sci_len),
            TRUE
        );
        assert!(sci_len >= std::mem::size_of::<CertInfo>() as u32);
        // Windows SDK wincrypt.h: CMSG_SIGNER_AUTH_ATTR_PARAM == 9, CMSG_SIGNER_UNAUTH_ATTR_PARAM == 10
        // (15 is CMSG_ENVELOPE_ALGORITHM_PARAM, 16 is CMSG_RECIPIENT_COUNT_PARAM — must NOT return signer attrs).
        assert_eq!(CMSG_SIGNER_AUTH_ATTR_PARAM, 9);
        assert_eq!(super::pkcs::CMSG_SIGNER_UNAUTH_ATTR_PARAM, 10);
        let mut aa_len = 0u32;
        assert_eq!(
            CryptMsgGetParam(h_msg, 9 /* CMSG_SIGNER_AUTH_ATTR_PARAM */, 0, std::ptr::null_mut(), &mut aa_len),
            TRUE
        );
        assert!(aa_len > 16);
        let mut bogus_len = 0u32;
        assert_eq!(
            CryptMsgGetParam(h_msg, 15, 0, std::ptr::null_mut(), &mut bogus_len),
            FALSE
        );
        assert_eq!(
            CryptMsgGetParam(h_msg, 16, 0, std::ptr::null_mut(), &mut bogus_len),
            FALSE
        );
        assert_eq!(CryptMsgClose(h_msg), TRUE);

        // Verify CMSG_SIGNER_INFO_PARAM and CMSG_SIGNER_UNAUTH_ATTR_PARAM preserve unauthenticated
        // attributes (e.g. countersignature 1.2.840.113549.1.9.6 under implicit tag 0xA1).
        let sha256_alg_der = encode_der_tlv(
            0x30,
            &[
                encode_der_tlv(0x06, &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01]),
                encode_der_tlv(0x05, &[]),
            ]
            .concat(),
        );
        let rsa_alg_der = encode_der_tlv(
            0x30,
            &[
                encode_der_tlv(0x06, &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01]),
                encode_der_tlv(0x05, &[]),
            ]
            .concat(),
        );
        let dn_der = encode_der_tlv(
            0x30,
            &encode_der_tlv(
                0x31,
                &encode_der_tlv(
                    0x30,
                    &[encode_der_tlv(0x06, &[0x55, 0x04, 0x03]), encode_der_tlv(0x0C, b"Test")].concat(),
                ),
            ),
        );
        let cs_attr = encode_der_tlv(
            0x30,
            &[
                encode_der_tlv(0x06, &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x06]),
                encode_der_tlv(0x31, &encode_der_tlv(0x04, &[0x11, 0x22, 0x33])),
            ]
            .concat(),
        );
        let signer_with_unauth = encode_der_tlv(
            0x30,
            &[
                encode_der_tlv(0x02, &[0x01]),
                encode_der_tlv(0x30, &[dn_der.clone(), encode_der_tlv(0x02, &[0x07])].concat()),
                sha256_alg_der.clone(),
                rsa_alg_der,
                encode_der_tlv(0x04, &[0xAA, 0xBB]),
                encode_der_tlv(0xA1, &cs_attr),
            ]
            .concat(),
        );
        let sd_with_unauth = encode_der_tlv(
            0x30,
            &[
                encode_der_tlv(0x06, &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x02]),
                encode_der_tlv(
                    0xA0,
                    &encode_der_tlv(
                        0x30,
                        &[
                            encode_der_tlv(0x02, &[0x01]),
                            encode_der_tlv(0x31, &sha256_alg_der),
                            encode_der_tlv(
                                0x30,
                                &encode_der_tlv(
                                    0x06,
                                    &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x01],
                                ),
                            ),
                            encode_der_tlv(0x31, &signer_with_unauth),
                        ]
                        .concat(),
                    ),
                ),
            ]
            .concat(),
        );
        let h_umsg = CryptMsgOpenToDecode(
            X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        assert_eq!(
            CryptMsgUpdate(h_umsg, sd_with_unauth.as_ptr(), sd_with_unauth.len() as u32, TRUE),
            TRUE
        );
        let mut usi_len = 0u32;
        assert_eq!(
            CryptMsgGetParam(h_umsg, CMSG_SIGNER_INFO_PARAM, 0, std::ptr::null_mut(), &mut usi_len),
            TRUE
        );
        let mut usi_buf = vec![0u8; usi_len as usize];
        assert_eq!(
            CryptMsgGetParam(
                h_umsg,
                CMSG_SIGNER_INFO_PARAM,
                0,
                usi_buf.as_mut_ptr() as *mut c_void,
                &mut usi_len,
            ),
            TRUE
        );
        let usi_val = std::ptr::read_unaligned(
            usi_buf.as_ptr() as *const crate::misc::wintrust::CmsgSignerInfo,
        );
        assert_eq!(usi_val.unauth_attrs_count, 1);
        assert!(!usi_val.unauth_attrs_ptr.is_null());
        let ua_oid_ptr = std::ptr::read_unaligned(usi_val.unauth_attrs_ptr as *const *const u8);
        assert_eq!(crate::strings::from_ansi(ua_oid_ptr), "1.2.840.113549.1.9.6");
        let mut ua_len = 0u32;
        assert_eq!(
            CryptMsgGetParam(
                h_umsg,
                10, // CMSG_SIGNER_UNAUTH_ATTR_PARAM (wincrypt.h)
                0,
                std::ptr::null_mut(),
                &mut ua_len,
            ),
            TRUE
        );
        assert!(ua_len >= 16);
        assert_eq!(CryptMsgClose(h_umsg), TRUE);

        // 3b. CryptMsgOpenToDecode with CMSG_STREAM_INFO invokes pfnStreamOutput and propagates failure
        #[repr(C)]
        struct TestStreamInfo {
            cb_content: u32,
            pfn_stream_output: usize,
            pv_arg: *mut c_void,
        }
        unsafe extern "C" fn collect_stream_cb(
            pv_arg: *mut c_void,
            pb_data: *const u8,
            cb_data: u32,
            f_final: BOOL,
        ) -> BOOL {
            let out = &mut *(pv_arg as *mut (Vec<u8>, bool));
            if !pb_data.is_null() && cb_data > 0 {
                out.0.extend_from_slice(std::slice::from_raw_parts(pb_data, cb_data as usize));
            }
            if f_final != 0 {
                out.1 = true;
            }
            TRUE
        }
        unsafe extern "C" fn fail_stream_cb(
            _pv_arg: *mut c_void,
            _pb_data: *const u8,
            _cb_data: u32,
            _f_final: BOOL,
        ) -> BOOL {
            crate::teb::set_last_error(0x8009_0020);
            FALSE
        }
        let mut streamed: (Vec<u8>, bool) = (Vec::new(), false);
        let mut sinfo_ok = TestStreamInfo {
            cb_content: 0xFFFF_FFFF,
            pfn_stream_output: collect_stream_cb as *const () as usize,
            pv_arg: &mut streamed as *mut _ as *mut c_void,
        };
        let h_smsg = CryptMsgOpenToDecode(
            X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
            0,
            0,
            0,
            std::ptr::null_mut(),
            &mut sinfo_ok as *mut _ as *mut c_void,
        );
        assert!(!h_smsg.is_null());
        assert_eq!(
            CryptMsgUpdate(h_smsg, PKCS7_SIGNED_DER.as_ptr(), PKCS7_SIGNED_DER.len() as u32, TRUE),
            TRUE
        );
        assert!(streamed.1, "pfnStreamOutput must receive fFinal=TRUE");
        assert_eq!(streamed.0.as_slice(), b"Hello PKCS7 Signed World!");
        assert_eq!(CryptMsgClose(h_smsg), TRUE);

        let mut sinfo_fail = TestStreamInfo {
            cb_content: 0xFFFF_FFFF,
            pfn_stream_output: fail_stream_cb as *const () as usize,
            pv_arg: std::ptr::null_mut(),
        };
        let h_fmsg = CryptMsgOpenToDecode(
            X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
            0,
            0,
            0,
            std::ptr::null_mut(),
            &mut sinfo_fail as *mut _ as *mut c_void,
        );
        assert!(!h_fmsg.is_null());
        assert_eq!(
            CryptMsgUpdate(h_fmsg, PKCS7_SIGNED_DER.as_ptr(), PKCS7_SIGNED_DER.len() as u32, TRUE),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), 0x8009_0020);
        assert_eq!(CryptMsgClose(h_fmsg), TRUE);

        // 3c. Headerless SignedData decoding when caller supplies dwMsgType = CMSG_SIGNED (2)
        let (ci_item, _) = super::asn1::parse_der_item(PKCS7_SIGNED_DER).unwrap();
        let ci_kids = super::asn1::der_item_children(ci_item.val).unwrap();
        let (bare_sd, _) = super::asn1::parse_der_item(ci_kids[1].val).unwrap();
        // CMSG_BARE_CONTENT_PARAM on a full ContentInfo-wrapped SignedData must return the
        // encoded SignedData DER (with only the outer ContentInfo removed) so it can be fed
        // directly into CryptMsgOpenToDecode(CMSG_SIGNED) with certs, signers, and payload intact.
        let h_full_bare = CryptMsgOpenToDecode(
            X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        assert!(!h_full_bare.is_null());
        assert_eq!(
            CryptMsgUpdate(
                h_full_bare,
                PKCS7_SIGNED_DER.as_ptr(),
                PKCS7_SIGNED_DER.len() as u32,
                TRUE,
            ),
            TRUE
        );
        let mut bare_sd_len = 0u32;
        assert_eq!(
            CryptMsgGetParam(
                h_full_bare,
                super::pkcs::CMSG_BARE_CONTENT_PARAM,
                0,
                std::ptr::null_mut(),
                &mut bare_sd_len,
            ),
            TRUE
        );
        let mut extracted_bare_sd = vec![0u8; bare_sd_len as usize];
        assert_eq!(
            CryptMsgGetParam(
                h_full_bare,
                super::pkcs::CMSG_BARE_CONTENT_PARAM,
                0,
                extracted_bare_sd.as_mut_ptr() as *mut c_void,
                &mut bare_sd_len,
            ),
            TRUE
        );
        assert_eq!(extracted_bare_sd.as_slice(), bare_sd.raw);
        assert_eq!(CryptMsgClose(h_full_bare), TRUE);

        // Round-trip the extracted CMSG_BARE_CONTENT_PARAM SignedData DER into CryptMsgOpenToDecode(CMSG_SIGNED)
        let h_bare = CryptMsgOpenToDecode(
            X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
            0,
            2, // CMSG_SIGNED
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        assert!(!h_bare.is_null());
        assert_eq!(
            CryptMsgUpdate(
                h_bare,
                extracted_bare_sd.as_ptr(),
                extracted_bare_sd.len() as u32,
                TRUE,
            ),
            TRUE
        );
        let mut bare_type = 0u32;
        let mut bare_type_len = 4u32;
        assert_eq!(
            CryptMsgGetParam(
                h_bare,
                CMSG_TYPE_PARAM,
                0,
                &mut bare_type as *mut _ as *mut c_void,
                &mut bare_type_len,
            ),
            TRUE
        );
        assert_eq!(bare_type, 2);
        let mut bare_certs = 0u32;
        let mut bare_certs_len = 4u32;
        assert_eq!(
            CryptMsgGetParam(
                h_bare,
                CMSG_CERT_COUNT_PARAM,
                0,
                &mut bare_certs as *mut _ as *mut c_void,
                &mut bare_certs_len,
            ),
            TRUE
        );
        assert_eq!(bare_certs, 1);
        let mut bare_content = [0u8; 64];
        let mut bare_clen = 64u32;
        assert_eq!(
            CryptMsgGetParam(
                h_bare,
                CMSG_CONTENT_PARAM,
                0,
                bare_content.as_mut_ptr() as *mut c_void,
                &mut bare_clen,
            ),
            TRUE
        );
        assert_eq!(&bare_content[..bare_clen as usize], b"Hello PKCS7 Signed World!");
        assert_eq!(CryptMsgClose(h_bare), TRUE);

        // 4. CryptVerifyMessageSignature (valid + tampered rejection)
        // 4a. RFC 5652 v3 SignerInfo using subjectKeyIdentifier (tag 0x80)
        #[repr(C)]
        struct VerifyPara {
            cb_size: u32,
            encoding: u32,
            h_prov: usize,
            pfn: usize,
            arg: *mut c_void,
        }
        let vp = VerifyPara {
            cb_size: std::mem::size_of::<VerifyPara>() as u32,
            encoding: X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
            h_prov: 0,
            pfn: 0,
            arg: std::ptr::null_mut(),
        };
        let ski_cms = self::test_vectors::CMS_SIGNED_SKI_DER;
        let mut ski_dec = [0u8; 64];
        let mut ski_dec_len = 64u32;
        let mut ski_signer_cert: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CryptVerifyMessageSignature(
                &vp as *const _ as *const c_void,
                0,
                ski_cms.as_ptr(),
                ski_cms.len() as u32,
                ski_dec.as_mut_ptr(),
                &mut ski_dec_len,
                &mut ski_signer_cert,
            ),
            TRUE,
            "CMS v3 subjectKeyIdentifier SignerInfo must verify against embedded cert"
        );
        assert_eq!(&ski_dec[..ski_dec_len as usize], b"Hello CMS SKI World!");
        assert!(!ski_signer_cert.is_null());
        let mut ski_cn = [0u8; 64];
        CertGetNameStringA(
            ski_signer_cert,
            4,
            0,
            std::ptr::null_mut(),
            ski_cn.as_mut_ptr(),
            ski_cn.len() as u32,
        );
        assert_eq!(crate::strings::from_ansi(ski_cn.as_ptr()), "CmsSkiTest");
        assert_eq!(CertFreeCertificateContext(ski_signer_cert), TRUE);

        // Tampering 1 byte of the v3 SKI CMS signature must fail with NTE_BAD_SIGNATURE
        let mut bad_ski_cms = ski_cms.to_vec();
        let last = bad_ski_cms.len() - 1;
        bad_ski_cms[last] ^= 0x01;
        assert_eq!(
            CryptVerifyMessageSignature(
                &vp as *const _ as *const c_void,
                0,
                bad_ski_cms.as_ptr(),
                bad_ski_cms.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), 0x8009_0006); // NTE_BAD_SIGNATURE

        let mut dec = [0u8; 64];
        let mut dec_len = 64u32;
        let mut signer_cert: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CryptVerifyMessageSignature(
                &vp as *const _ as *const c_void,
                0,
                PKCS7_SIGNED_DER.as_ptr(),
                PKCS7_SIGNED_DER.len() as u32,
                dec.as_mut_ptr(),
                &mut dec_len,
                &mut signer_cert,
            ),
            TRUE
        );
        assert_eq!(&dec[..dec_len as usize], b"Hello PKCS7 Signed World!");
        assert!(!signer_cert.is_null());

        // 4a. CertSetCertificateContextProperty + CertGetCertificateContextProperty for CERT_KEY_PROV_INFO_PROP_ID
        #[repr(C)]
        struct TestKeyProvParam {
            dw_param: u32,
            pb_data: *const u8,
            cb_data: u32,
            dw_flags: u32,
        }
        #[repr(C)]
        struct TestKeyProvInfo {
            pwsz_container_name: *const u16,
            pwsz_prov_name: *const u16,
            dw_prov_type: u32,
            dw_flags: u32,
            c_prov_param: u32,
            rg_prov_param: *const TestKeyProvParam,
            dw_key_spec: u32,
        }
        let cont_w = crate::strings::to_wide_z("MyKeyContainer");
        let prov_w = crate::strings::to_wide_z("MyCryptoProvider");
        let param_bytes = [0xDEu8, 0xAD, 0xBE, 0xEF];
        let kpp = TestKeyProvParam {
            dw_param: 7,
            pb_data: param_bytes.as_ptr(),
            cb_data: param_bytes.len() as u32,
            dw_flags: 0,
        };
        let kpi_in = TestKeyProvInfo {
            pwsz_container_name: cont_w.as_ptr(),
            pwsz_prov_name: prov_w.as_ptr(),
            dw_prov_type: 24,
            dw_flags: 0x20,
            c_prov_param: 1,
            rg_prov_param: &kpp,
            dw_key_spec: 2,
        };
        assert_eq!(
            CertSetCertificateContextProperty(
                signer_cert,
                CERT_KEY_PROV_INFO_PROP_ID,
                0,
                &kpi_in as *const _ as *const c_void,
            ),
            TRUE
        );
        let mut kpi_sz = 0u32;
        assert_eq!(
            CertGetCertificateContextProperty(
                signer_cert,
                CERT_KEY_PROV_INFO_PROP_ID,
                std::ptr::null_mut(),
                &mut kpi_sz,
            ),
            TRUE
        );
        let mut kpi_buf = vec![0u8; kpi_sz as usize];
        assert_eq!(
            CertGetCertificateContextProperty(
                signer_cert,
                CERT_KEY_PROV_INFO_PROP_ID,
                kpi_buf.as_mut_ptr() as *mut c_void,
                &mut kpi_sz,
            ),
            TRUE
        );
        let kpi_out = std::ptr::read_unaligned(kpi_buf.as_ptr() as *const TestKeyProvInfo);
        assert_eq!(crate::strings::from_wide(kpi_out.pwsz_container_name), "MyKeyContainer");
        assert_eq!(crate::strings::from_wide(kpi_out.pwsz_prov_name), "MyCryptoProvider");
        assert_eq!(kpi_out.dw_prov_type, 24);
        assert_eq!(kpi_out.dw_flags, 0x20);
        assert_eq!(kpi_out.dw_key_spec, 2);
        assert_eq!(kpi_out.c_prov_param, 1);
        let out_param = std::ptr::read_unaligned(kpi_out.rg_prov_param);
        assert_eq!(out_param.dw_param, 7);
        assert_eq!(
            std::slice::from_raw_parts(out_param.pb_data, out_param.cb_data as usize),
            &param_bytes
        );

        // 4b. CryptVerifyMessageSignature honors pfnGetSignerCertificate callback
        unsafe extern "C" fn reject_signer_cb(
            _arg: *mut c_void,
            _enc: u32,
            _signer_id: *const c_void,
            _store: *mut c_void,
        ) -> *mut c_void {
            std::ptr::null_mut()
        }
        unsafe extern "C" fn accept_signer_cb(
            arg: *mut c_void,
            enc: u32,
            signer_id: *const c_void,
            msg_store: *mut c_void,
        ) -> *mut c_void {
            assert_eq!(arg as usize, 0xCAFE);
            CertGetSubjectCertificateFromStore(msg_store, enc, signer_id)
        }
        let vp_reject = VerifyPara {
            cb_size: std::mem::size_of::<VerifyPara>() as u32,
            encoding: X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
            h_prov: 0,
            pfn: reject_signer_cb as *const () as usize,
            arg: std::ptr::null_mut(),
        };
        assert_eq!(
            CryptVerifyMessageSignature(
                &vp_reject as *const _ as *const c_void,
                0,
                PKCS7_SIGNED_DER.as_ptr(),
                PKCS7_SIGNED_DER.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), 0x8009_100E); // CRYPT_E_SIGNER_NOT_FOUND

        let vp_accept = VerifyPara {
            cb_size: std::mem::size_of::<VerifyPara>() as u32,
            encoding: X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
            h_prov: 0,
            pfn: accept_signer_cb as *const () as usize,
            arg: 0xCAFEusize as *mut c_void,
        };
        let mut cb_signer_out: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CryptVerifyMessageSignature(
                &vp_accept as *const _ as *const c_void,
                0,
                PKCS7_SIGNED_DER.as_ptr(),
                PKCS7_SIGNED_DER.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut cb_signer_out,
            ),
            TRUE
        );
        assert!(!cb_signer_out.is_null());
        CertFreeCertificateContext(cb_signer_out);
        CertFreeCertificateContext(signer_cert);

        // Tamper signature byte -> fails with NTE_BAD_SIGNATURE
        let mut bad_sig = PKCS7_SIGNED_DER.to_vec();
        let last = bad_sig.len() - 1;
        bad_sig[last] ^= 0xFF;
        assert_eq!(
            CryptVerifyMessageSignature(
                &vp as *const _ as *const c_void,
                0,
                bad_sig.as_ptr(),
                bad_sig.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), 0x8009_0006);

        // 5. Real CRL & CTL context lifecycle (reject malformed CRLs; require decoded pCrlInfo)
        let minimal_seq = encode_der_tlv(0x30, &[]);
        assert!(
            CertCreateCRLContext(X509_ASN_ENCODING, minimal_seq.as_ptr(), minimal_seq.len() as u32)
                .is_null(),
            "CertCreateCRLContext must reject malformed DER sequence with NULL"
        );
        let crl_alg = encode_der_tlv(
            0x30,
            &[
                encode_der_tlv(0x06, &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0B]),
                encode_der_tlv(0x05, &[]),
            ]
            .concat(),
        );
        let crl_revoked = encode_der_tlv(
            0x30,
            &encode_der_tlv(
                0x30,
                &[encode_der_tlv(0x02, &[0x42]), encode_der_tlv(0x17, b"260101000000Z")].concat(),
            ),
        );
        let crl_tbs = encode_der_tlv(
            0x30,
            &[
                encode_der_tlv(0x02, &[0x01]),
                crl_alg.clone(),
                dn_der,
                encode_der_tlv(0x17, b"260101000000Z"),
                crl_revoked,
            ]
            .concat(),
        );
        let valid_crl_der = encode_der_tlv(
            0x30,
            &[crl_tbs, crl_alg, encode_der_tlv(0x03, &[0x00, 0xDE, 0xAD])].concat(),
        );
        let crl = CertCreateCRLContext(
            X509_ASN_ENCODING,
            valid_crl_der.as_ptr(),
            valid_crl_der.len() as u32,
        );
        assert!(!crl.is_null());
        // CRL_CONTEXT.pCrlInfo is at offset 24 (after dwCertEncodingType + pbCrlEncoded + cbCrlEncoded)
        let p_crl_info = std::ptr::read_unaligned((crl as *const u8).add(24) as *const *const u8);
        assert!(!p_crl_info.is_null(), "CertCreateCRLContext must populate pCrlInfo");
        let c_crl_entry = std::ptr::read_unaligned(p_crl_info.add(64) as *const u32);
        assert_eq!(c_crl_entry, 1);
        let crl_dup = CertDuplicateCRLContext(crl);
        assert_eq!(crl_dup, crl);
        assert_eq!(CertFreeCRLContext(crl_dup), TRUE);
        assert_eq!(CertFreeCRLContext(crl), TRUE);

        // Invalid/non-CTL input MUST fail CertCreateCTLContext
        assert!(CertCreateCTLContext(
            X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
            minimal_seq.as_ptr(),
            minimal_seq.len() as u32,
        )
        .is_null());

        let ctl_der = self::test_vectors::CATALOG_CTL_SIGNED_DER;
        let ctl = CertCreateCTLContext(
            X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
            ctl_der.as_ptr(),
            ctl_der.len() as u32,
        );
        assert!(!ctl.is_null());
        let ctl_ctx = &*(ctl as *const super::store::CtlContext);
        assert!(!ctl_ctx.p_ctl_info.is_null(), "pCtlInfo must be decoded");
        assert!(!ctl_ctx.h_crypt_msg.is_null(), "hCryptMsg must be opened");
        assert!(ctl_ctx.cb_ctl_content > 0 && ctl_ctx.cb_ctl_content < ctl_ctx.cb_ctl_encoded);
        // CTL_INFO: SubjectUsage.cUsageIdentifier @ +8, cCTLEntry @ +96
        let usage_cnt = std::ptr::read_unaligned((ctl_ctx.p_ctl_info as *const u8).add(8) as *const u32);
        let entry_cnt = std::ptr::read_unaligned((ctl_ctx.p_ctl_info as *const u8).add(96) as *const u32);
        assert_eq!(usage_cnt, 1);
        assert_eq!(entry_cnt, 1);
        // hCryptMsg is a live message handle supporting CryptMsgGetParam(CMSG_SIGNER_COUNT_PARAM)
        let mut scnt = 0u32;
        let mut scnt_len = 4u32;
        assert_eq!(
            CryptMsgGetParam(
                ctl_ctx.h_crypt_msg,
                5, // CMSG_SIGNER_COUNT_PARAM
                0,
                &mut scnt as *mut _ as *mut c_void,
                &mut scnt_len,
            ),
            TRUE
        );
        assert_eq!(scnt, 1);

        // RFC 5652 §5.2.1: CMSG_CONTENT_PARAM & CryptVerifyMessageSignature unwrap the CMS
        // OCTET STRING for non-DATA content types (szOID_CTL -> raw 0x30 CertificateTrustList DER).
        let mut ctl_c_len = 0u32;
        assert_eq!(
            CryptMsgGetParam(
                ctl_ctx.h_crypt_msg,
                CMSG_CONTENT_PARAM,
                0,
                std::ptr::null_mut(),
                &mut ctl_c_len,
            ),
            TRUE
        );
        assert_eq!(ctl_c_len, ctl_ctx.cb_ctl_content);
        let mut ctl_c_buf = vec![0u8; ctl_c_len as usize];
        assert_eq!(
            CryptMsgGetParam(
                ctl_ctx.h_crypt_msg,
                CMSG_CONTENT_PARAM,
                0,
                ctl_c_buf.as_mut_ptr() as *mut c_void,
                &mut ctl_c_len,
            ),
            TRUE
        );
        assert_eq!(ctl_c_buf[0], 0x30, "CMSG_CONTENT_PARAM must unwrap CMS OCTET STRING");

        let mut ctl_dec = vec![0u8; ctl_ctx.cb_ctl_content as usize];
        let mut ctl_dec_len = ctl_dec.len() as u32;
        assert_eq!(
            CryptVerifyMessageSignature(
                &vp as *const _ as *const c_void,
                0,
                ctl_der.as_ptr(),
                ctl_der.len() as u32,
                ctl_dec.as_mut_ptr(),
                &mut ctl_dec_len,
                std::ptr::null_mut(),
            ),
            TRUE
        );
        assert_eq!(ctl_dec_len, ctl_ctx.cb_ctl_content);
        assert_eq!(ctl_dec[0], 0x30);

        // RFC 5652 §5.6: mutating encapContentInfo.eContentType (leaving signedAttrs + signature
        // intact) MUST fail CryptVerifyMessageSignature with NTE_BAD_SIGNATURE.
        let oid_ctl: &[u8] = &[0x2B, 0x06, 0x01, 0x04, 0x01, 0x82, 0x37, 0x0A, 0x01];
        let oid_data: &[u8] = &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x01];
        let mut bad_ct_ctl = ctl_der.to_vec();
        let ct_pos = bad_ct_ctl
            .windows(oid_ctl.len())
            .position(|w| w == oid_ctl)
            .unwrap();
        bad_ct_ctl[ct_pos..ct_pos + oid_ctl.len()].copy_from_slice(oid_data);
        assert_eq!(
            CryptVerifyMessageSignature(
                &vp as *const _ as *const c_void,
                0,
                bad_ct_ctl.as_ptr(),
                bad_ct_ctl.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), 0x8009_0006);

        // RFC 5652 §5.3: attribute-free SignedData passes CryptVerifyMessageSignature for id-data,
        // but MUST fail when encapContentInfo.eContentType is relabeled to non-DATA (szOID_CTL).
        let noattr_der = self::test_vectors::PKCS7_NOATTR_DATA_DER;
        let mut noattr_out = [0u8; 64];
        let mut noattr_len = noattr_out.len() as u32;
        assert_eq!(
            CryptVerifyMessageSignature(
                &vp as *const _ as *const c_void,
                0,
                noattr_der.as_ptr(),
                noattr_der.len() as u32,
                noattr_out.as_mut_ptr(),
                &mut noattr_len,
                std::ptr::null_mut(),
            ),
            TRUE
        );
        assert_eq!(&noattr_out[..noattr_len as usize], b"noattr-data-payload");
        let mut relabeled_noattr = noattr_der.to_vec();
        let dpos = relabeled_noattr
            .windows(oid_data.len())
            .position(|w| w == oid_data)
            .unwrap();
        relabeled_noattr[dpos..dpos + oid_data.len()].copy_from_slice(oid_ctl);
        assert_eq!(
            CryptVerifyMessageSignature(
                &vp as *const _ as *const c_void,
                0,
                relabeled_noattr.as_ptr(),
                relabeled_noattr.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), 0x8009_0006);

        let ctl_dup = CertDuplicateCTLContext(ctl);
        assert_eq!(ctl_dup, ctl);
        assert_eq!(CertFreeCTLContext(ctl_dup), TRUE);
        assert_eq!(CertFreeCTLContext(ctl), TRUE);
    }
}

#[test]
fn macos_trust_store_and_extended_chain_policies() {
    use super::chain::{
        CERT_CHAIN_POLICY_BASIC_CONSTRAINTS, CERT_CHAIN_POLICY_EV,
        CERT_CHAIN_POLICY_MICROSOFT_ROOT, CERT_CHAIN_POLICY_NT_AUTH,
    };
    #[cfg(target_os = "macos")]
    {
        let sys_roots = super::chain::macos_system_roots_der();
        assert!(!sys_roots.is_empty(), "macOS Security.framework must return system root certs");
    }
    unsafe {
        // HCCE_LOCAL_MACHINE pseudo-handle (1) is a valid no-op on CertFreeCertificateChainEngine.
        CertFreeCertificateChainEngine(1usize as *mut c_void);

        // Build a chain from the PFX self-signed CA cert (which has BasicConstraints cA=TRUE)
        let blob = CryptDataBlob {
            cb_data: self::test_vectors::PFX_PBES2_AES256.len() as u32,
            pb_data: self::test_vectors::PFX_PBES2_AES256.as_ptr(),
        };
        let pw = crate::strings::to_wide_z("testpass123");
        let st = PFXImportCertStore(&blob as *const _ as *const c_void, pw.as_ptr(), 0);
        let cert = CertEnumCertificatesInStore(st, std::ptr::null_mut());
        let mut chain: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                std::ptr::null_mut(),
                cert,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                &mut chain,
            ),
            TRUE
        );
        let dup = CertDuplicateCertificateChain(chain);
        assert_eq!(dup, chain);

        // BASIC_CONSTRAINTS with END_ENTITY flag fails on CA cert (TRUST_E_BASIC_CONSTRAINTS)
        let para_ee = CertChainPolicyPara {
            cb_size: std::mem::size_of::<CertChainPolicyPara>() as u32,
            dw_flags: 0x4000_0000, // BASIC_CONSTRAINTS_CERT_CHAIN_POLICY_END_ENTITY_FLAG
            pv_extra_policy_para: std::ptr::null(),
        };
        let mut status = CertChainPolicyStatus {
            cb_size: std::mem::size_of::<CertChainPolicyStatus>() as u32,
            dw_error: 0,
            l_chain_index: -1,
            l_element_index: -1,
            pv_extra_policy_status: std::ptr::null_mut(),
        };
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_BASIC_CONSTRAINTS as *const u8,
                chain,
                &para_ee as *const _ as *const c_void,
                &mut status as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(status.dw_error, 0x8009_6019);

        // BASIC_CONSTRAINTS with CA flag passes on CA cert
        let para_ca = CertChainPolicyPara {
            cb_size: std::mem::size_of::<CertChainPolicyPara>() as u32,
            dw_flags: 0x8000_0000,
            pv_extra_policy_para: std::ptr::null(),
        };
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_BASIC_CONSTRAINTS as *const u8,
                chain,
                &para_ca as *const _ as *const c_void,
                &mut status as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(status.dw_error, 0);

        // BASIC_CONSTRAINTS distinguishes an issuer/legacy root with NO Basic Constraints
        // extension (valid per MSDN) from an issuer carrying explicit BasicConstraints(cA=FALSE)
        // (rejected with TRUST_E_BASIC_CONSTRAINTS).
        let legacy_leaf_der = build_synthetic_cert(
            "legacy-leaf.example",
            "Legacy Root No BC",
            b"200101000000Z",
            b"400101000000Z",
            None,
            &[],
        );
        let legacy_root_no_bc = build_synthetic_cert(
            "Legacy Root No BC",
            "Legacy Root No BC",
            b"200101000000Z",
            b"400101000000Z",
            None,
            &[],
        );
        let legacy_leaf_ctx = CertCreateCertificateContext(
            X509_ASN_ENCODING,
            legacy_leaf_der.as_ptr(),
            legacy_leaf_der.len() as u32,
        );
        let legacy_extra = CertOpenStore(
            super::store::CERT_STORE_PROV_MEMORY as *const u8,
            0,
            0,
            0,
            std::ptr::null(),
        );
        assert_eq!(
            CertAddEncodedCertificateToStore(
                legacy_extra,
                X509_ASN_ENCODING,
                legacy_root_no_bc.as_ptr(),
                legacy_root_no_bc.len() as u32,
                4,
                std::ptr::null_mut(),
            ),
            TRUE
        );
        let mut legacy_chain: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                std::ptr::null_mut(),
                legacy_leaf_ctx,
                std::ptr::null(),
                legacy_extra,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                &mut legacy_chain,
            ),
            TRUE
        );
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_BASIC_CONSTRAINTS as *const u8,
                legacy_chain,
                std::ptr::null(),
                &mut status as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(
            status.dw_error, 0,
            "issuer/legacy root without Basic Constraints extension must pass BASIC_CONSTRAINTS policy"
        );
        CertFreeCertificateChain(legacy_chain);
        CertCloseStore(legacy_extra, 0);

        // Issuer with explicit BasicConstraints(cA=FALSE) (empty SEQUENCE {} -> cA defaults FALSE)
        // MUST fail with TRUST_E_BASIC_CONSTRAINTS at element index 1.
        let bc_false_ext = encode_der_tlv(
            0x30,
            &[
                encode_der_tlv(0x06, &[0x55, 0x1D, 0x13]), // 2.5.29.19 Basic Constraints
                encode_der_tlv(0x04, &encode_der_tlv(0x30, &[])), // SEQUENCE { } -> cA=FALSE
            ]
            .concat(),
        );
        let non_ca_issuer_dn = encode_der_tlv(
            0x30,
            &encode_der_tlv(
                0x31,
                &encode_der_tlv(
                    0x30,
                    &[
                        encode_der_tlv(0x06, &[0x55, 0x04, 0x03]),
                        encode_der_tlv(0x0C, b"Legacy Root No BC"),
                    ]
                    .concat(),
                ),
            ),
        );
        let non_ca_alg = encode_der_tlv(
            0x30,
            &[
                encode_der_tlv(0x06, &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0B]),
                encode_der_tlv(0x05, &[]),
            ]
            .concat(),
        );
        let non_ca_spki = encode_der_tlv(
            0x30,
            &[
                encode_der_tlv(
                    0x30,
                    &[
                        encode_der_tlv(0x06, &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01]),
                        encode_der_tlv(0x05, &[]),
                    ]
                    .concat(),
                ),
                encode_der_tlv(0x03, &[0x00, 0x30, 0x06, 0x02, 0x01, 0x05, 0x02, 0x01, 0x03]),
            ]
            .concat(),
        );
        let non_ca_tbs = encode_der_tlv(
            0x30,
            &[
                encode_der_tlv(0xA0, &encode_der_tlv(0x02, &[0x02])),
                encode_der_tlv(0x02, &[0x07]),
                non_ca_alg.clone(),
                non_ca_issuer_dn.clone(),
                encode_der_tlv(
                    0x30,
                    &[encode_der_tlv(0x17, b"200101000000Z"), encode_der_tlv(0x17, b"400101000000Z")]
                        .concat(),
                ),
                non_ca_issuer_dn,
                non_ca_spki,
                encode_der_tlv(0xA3, &encode_der_tlv(0x30, &bc_false_ext)),
            ]
            .concat(),
        );
        let non_ca_issuer_der = encode_der_tlv(
            0x30,
            &[non_ca_tbs, non_ca_alg, encode_der_tlv(0x03, &[0x00, 0x01, 0x02])].concat(),
        );
        let non_ca_extra = CertOpenStore(
            super::store::CERT_STORE_PROV_MEMORY as *const u8,
            0,
            0,
            0,
            std::ptr::null(),
        );
        assert_eq!(
            CertAddEncodedCertificateToStore(
                non_ca_extra,
                X509_ASN_ENCODING,
                non_ca_issuer_der.as_ptr(),
                non_ca_issuer_der.len() as u32,
                4,
                std::ptr::null_mut(),
            ),
            TRUE
        );
        let mut non_ca_chain: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                std::ptr::null_mut(),
                legacy_leaf_ctx,
                std::ptr::null(),
                non_ca_extra,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                &mut non_ca_chain,
            ),
            TRUE
        );
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_BASIC_CONSTRAINTS as *const u8,
                non_ca_chain,
                std::ptr::null(),
                &mut status as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(status.dw_error, 0x8009_6019); // TRUST_E_BASIC_CONSTRAINTS
        assert_eq!(status.l_element_index, 1);
        CertFreeCertificateChain(non_ca_chain);
        CertCloseStore(non_ca_extra, 0);

        // RFC 5280 §4.2.1.9: self-issued rollover CA intermediates (subject == issuer) MUST NOT
        // count against an ancestor CA's pathLenConstraint, whereas non-self-issued intermediates
        // MUST count and fail with TRUST_E_BASIC_CONSTRAINTS.
        let make_synth_cert = |serial: u8, subj_cn: &str, iss_cn: &str, bc_ext_val: Option<&[u8]>| -> Vec<u8> {
            let tlv = super::asn1::encode_der_tlv;
            let mk_dn = |cn: &str| {
                let mut atv = tlv(0x06, &[0x55, 0x04, 0x03]);
                atv.extend_from_slice(&tlv(0x0C, cn.as_bytes()));
                tlv(0x30, &tlv(0x31, &tlv(0x30, &atv)))
            };
            let mut alg = tlv(0x06, &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02]);
            alg = tlv(0x30, &alg);
            let mut val = tlv(0x17, b"200101000000Z");
            val.extend_from_slice(&tlv(0x17, b"950101000000Z"));
            let mut spki = tlv(0x30, &tlv(0x06, &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01]));
            spki.extend_from_slice(&tlv(0x03, &[0x00, 0x04, serial]));
            let mut tbs = tlv(0xA0, &tlv(0x02, &[0x02])); // v3
            tbs.extend_from_slice(&tlv(0x02, &[serial]));
            tbs.extend_from_slice(&alg);
            tbs.extend_from_slice(&mk_dn(iss_cn));
            tbs.extend_from_slice(&tlv(0x30, &val));
            tbs.extend_from_slice(&mk_dn(subj_cn));
            tbs.extend_from_slice(&tlv(0x30, &spki));
            if let Some(bc_der) = bc_ext_val {
                let mut ext = tlv(0x06, &[0x55, 0x1D, 0x13]);
                ext.extend_from_slice(&tlv(0x01, &[0xFF]));
                ext.extend_from_slice(&tlv(0x04, bc_der));
                tbs.extend_from_slice(&tlv(0xA3, &tlv(0x30, &tlv(0x30, &ext))));
            }
            let mut cert_body = tlv(0x30, &tbs);
            cert_body.extend_from_slice(&alg);
            cert_body.extend_from_slice(&tlv(0x03, &[0x00, 0x01]));
            tlv(0x30, &cert_body)
        };
        let bc_ca_true = super::asn1::encode_der_tlv(0x30, &super::asn1::encode_der_tlv(0x01, &[0xFF]));
        let mut bc_pathlen0_inner = super::asn1::encode_der_tlv(0x01, &[0xFF]);
        bc_pathlen0_inner.extend_from_slice(&super::asn1::encode_der_tlv(0x02, &[0x00]));
        let bc_pathlen0 = super::asn1::encode_der_tlv(0x30, &bc_pathlen0_inner);

        let rollover_leaf = make_synth_cert(1, "Leaf-Rollover", "RolloverCA", None);
        let rollover_leaf_ctx = CertCreateCertificateContext(
            X509_ASN_ENCODING,
            rollover_leaf.as_ptr(),
            rollover_leaf.len() as u32,
        );
        let self_issued_rollover = make_synth_cert(2, "RolloverCA", "RolloverCA", Some(&bc_ca_true));
        let rollover_parent_pathlen0 = make_synth_cert(4, "RolloverCA", "RootCA", Some(&bc_pathlen0));
        let sub_leaf = make_synth_cert(6, "Leaf-Sub", "SubCA", None);
        let sub_leaf_ctx = CertCreateCertificateContext(
            X509_ASN_ENCODING,
            sub_leaf.as_ptr(),
            sub_leaf.len() as u32,
        );
        let non_self_sub_ca = make_synth_cert(3, "SubCA", "ParentCA", Some(&bc_ca_true));
        let pathlen0_issuer = make_synth_cert(5, "ParentCA", "RootCA", Some(&bc_pathlen0));

        // Chain [rollover_leaf, self_issued_rollover, rollover_parent_pathlen0]: 0 non-self-issued
        // intermediates below pathlen0_issuer -> MUST PASS!
        let rollover_store = CertOpenStore(super::store::CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, std::ptr::null());
        assert_eq!(
            CertAddEncodedCertificateToStore(
                rollover_store,
                X509_ASN_ENCODING,
                self_issued_rollover.as_ptr(),
                self_issued_rollover.len() as u32,
                4,
                std::ptr::null_mut(),
            ),
            TRUE
        );
        assert_eq!(
            CertAddEncodedCertificateToStore(
                rollover_store,
                X509_ASN_ENCODING,
                rollover_parent_pathlen0.as_ptr(),
                rollover_parent_pathlen0.len() as u32,
                4,
                std::ptr::null_mut(),
            ),
            TRUE
        );
        let mut rollover_chain: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                std::ptr::null_mut(),
                rollover_leaf_ctx,
                std::ptr::null(),
                rollover_store,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                &mut rollover_chain,
            ),
            TRUE
        );
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_BASIC_CONSTRAINTS as *const u8,
                rollover_chain,
                std::ptr::null(),
                &mut status as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(
            status.dw_error, 0,
            "self-issued rollover CA must NOT count against pathLenConstraint=0"
        );
        CertFreeCertificateChain(rollover_chain);
        CertCloseStore(rollover_store, 0);
        CertFreeCertificateContext(rollover_leaf_ctx);

        // Chain [sub_leaf, non_self_sub_ca, pathlen0_issuer]: 1 non-self-issued intermediate
        // below pathlen0_issuer -> MUST FAIL with TRUST_E_BASIC_CONSTRAINTS at index 2!
        let sub_store = CertOpenStore(super::store::CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, std::ptr::null());
        assert_eq!(
            CertAddEncodedCertificateToStore(
                sub_store,
                X509_ASN_ENCODING,
                non_self_sub_ca.as_ptr(),
                non_self_sub_ca.len() as u32,
                4,
                std::ptr::null_mut(),
            ),
            TRUE
        );
        assert_eq!(
            CertAddEncodedCertificateToStore(
                sub_store,
                X509_ASN_ENCODING,
                pathlen0_issuer.as_ptr(),
                pathlen0_issuer.len() as u32,
                4,
                std::ptr::null_mut(),
            ),
            TRUE
        );
        let mut sub_chain: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                std::ptr::null_mut(),
                sub_leaf_ctx,
                std::ptr::null(),
                sub_store,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                &mut sub_chain,
            ),
            TRUE
        );
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_BASIC_CONSTRAINTS as *const u8,
                sub_chain,
                std::ptr::null(),
                &mut status as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(status.dw_error, 0x8009_6019); // TRUST_E_BASIC_CONSTRAINTS
        assert_eq!(status.l_element_index, 2);
        CertFreeCertificateChain(sub_chain);
        CertCloseStore(sub_store, 0);
        CertFreeCertificateContext(sub_leaf_ctx);
        CertFreeCertificateContext(legacy_leaf_ctx);

        // Unrelated end-entity cert (cA=FALSE) in hAdditionalStore MUST NOT trigger
        // TRUST_E_BASIC_CONSTRAINTS on a valid chain.
        let bc_unrelated_store = CertOpenStore(
            super::store::CERT_STORE_PROV_MEMORY as *const u8,
            0,
            0,
            0,
            std::ptr::null(),
        );
        let unrelated_ee_bc = make_synth_cert(9, "UnrelatedEE", "OtherCA", Some(&super::asn1::encode_der_tlv(0x30, &[])));
        assert_eq!(
            CertAddEncodedCertificateToStore(
                bc_unrelated_store,
                X509_ASN_ENCODING,
                unrelated_ee_bc.as_ptr(),
                unrelated_ee_bc.len() as u32,
                4,
                std::ptr::null_mut(),
            ),
            TRUE
        );
        let mut bc_clean_chain: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                std::ptr::null_mut(),
                cert,
                std::ptr::null(),
                bc_unrelated_store,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                &mut bc_clean_chain,
            ),
            TRUE
        );
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_BASIC_CONSTRAINTS as *const u8,
                bc_clean_chain,
                std::ptr::null(),
                &mut status as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(
            status.dw_error, 0,
            "unrelated cA=FALSE end-entity cert in hAdditionalStore must not fail BASIC_CONSTRAINTS"
        );
        CertFreeCertificateChain(bc_clean_chain);
        CertCloseStore(bc_unrelated_store, 0);

        // CERT_CHAIN_POLICY_BASIC_CONSTRAINTS: setting BOTH CA_FLAG and END_ENTITY_FLAG
        // allows either leaf type (both CA leaf and end-entity leaf with BC v2 must pass).
        const BC_CA_FLAG: u32 = 0x8000_0000;
        const BC_EE_FLAG: u32 = 0x4000_0000;
        let bc_ca_false = super::asn1::encode_der_tlv(0x30, &[]);
        let ee_bc_cert = make_synth_cert(5, "EE-BC", "CA-Root", Some(&bc_ca_false));
        let ee_bc_ctx = CertCreateCertificateContext(
            X509_ASN_ENCODING,
            ee_bc_cert.as_ptr(),
            ee_bc_cert.len() as u32,
        );
        let mut ee_bc_chain: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                std::ptr::null_mut(),
                ee_bc_ctx,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                &mut ee_bc_chain,
            ),
            TRUE
        );
        let mut bc_para = [0u8; 0x18];
        std::ptr::write_unaligned(bc_para.as_mut_ptr() as *mut u32, bc_para.len() as u32);
        // CA_FLAG alone accepts CA leaf (`chain`) and rejects end-entity leaf (`ee_bc_chain`)
        std::ptr::write_unaligned(bc_para.as_mut_ptr().add(4) as *mut u32, BC_CA_FLAG);
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_BASIC_CONSTRAINTS as *const u8,
                chain,
                bc_para.as_ptr() as *const c_void,
                &mut status as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(status.dw_error, 0);
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_BASIC_CONSTRAINTS as *const u8,
                ee_bc_chain,
                bc_para.as_ptr() as *const c_void,
                &mut status as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(status.dw_error, 0x8009_6019); // TRUST_E_BASIC_CONSTRAINTS
        // END_ENTITY_FLAG alone rejects CA leaf (`chain`) and accepts end-entity leaf (`ee_bc_chain`)
        std::ptr::write_unaligned(bc_para.as_mut_ptr().add(4) as *mut u32, BC_EE_FLAG);
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_BASIC_CONSTRAINTS as *const u8,
                chain,
                bc_para.as_ptr() as *const c_void,
                &mut status as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(status.dw_error, 0x8009_6019);
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_BASIC_CONSTRAINTS as *const u8,
                ee_bc_chain,
                bc_para.as_ptr() as *const c_void,
                &mut status as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(status.dw_error, 0);
        // BOTH CA_FLAG | END_ENTITY_FLAG accepts BOTH CA leaf and end-entity leaf!
        std::ptr::write_unaligned(
            bc_para.as_mut_ptr().add(4) as *mut u32,
            BC_CA_FLAG | BC_EE_FLAG,
        );
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_BASIC_CONSTRAINTS as *const u8,
                chain,
                bc_para.as_ptr() as *const c_void,
                &mut status as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(status.dw_error, 0, "CA_FLAG | END_ENTITY_FLAG must accept CA leaf");
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_BASIC_CONSTRAINTS as *const u8,
                ee_bc_chain,
                bc_para.as_ptr() as *const c_void,
                &mut status as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(
            status.dw_error, 0,
            "CA_FLAG | END_ENTITY_FLAG must accept end-entity leaf"
        );
        CertFreeCertificateChain(ee_bc_chain);
        CertFreeCertificateContext(ee_bc_ctx);

        // MICROSOFT_ROOT fails with CERT_E_UNTRUSTEDROOT on non-Microsoft cert even when trusted
        // by an exclusive root engine, AND NT_AUTH enforces Enterprise NTAuth issuer authorization
        // (returning CERT_E_UNTRUSTEDCA for ordinary trusted CAs until explicitly added to NTAUTH).
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_MICROSOFT_ROOT as *const u8,
                chain,
                std::ptr::null(),
                &mut status as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(status.dw_error, CERT_E_UNTRUSTEDROOT);

        // Build a trusted chain with an exclusive root engine trusting `cert` itself
        let excl_store = CertOpenStore(
            super::store::CERT_STORE_PROV_MEMORY as *const u8,
            0,
            0,
            0,
            std::ptr::null(),
        );
        assert_eq!(
            CertAddCertificateContextToStore(excl_store, cert, 4, std::ptr::null_mut()),
            TRUE
        );
        // The Win7 layout includes both exclusive stores but no dwExclusiveFlags.
        // Wine 12.0-rc2 dlls/crypt32/tests/chain.c exercises this trust boundary.
        let mut engine_cfg = [0u8; 0x50];
        std::ptr::write_unaligned(engine_cfg.as_mut_ptr() as *mut u32, engine_cfg.len() as u32);
        // hExclusiveRoot @ +0x40 in CERT_CHAIN_ENGINE_CONFIG (Win64)
        std::ptr::write_unaligned(engine_cfg.as_mut_ptr().add(0x40) as *mut *mut c_void, excl_store);
        let mut excl_engine: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertCreateCertificateChainEngine(
                engine_cfg.as_ptr() as *const c_void,
                &mut excl_engine,
            ),
            TRUE
        );
        let mut trusted_chain: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                excl_engine,
                cert,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                &mut trusted_chain,
            ),
            TRUE
        );

        // Trusted non-EV cert MUST fail CERT_CHAIN_POLICY_EV with CERT_E_WRONG_USAGE
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_EV as *const u8,
                trusted_chain,
                std::ptr::null(),
                &mut status as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(status.dw_error, CERT_E_WRONG_USAGE);

        // Enforce CA constraints on intermediates: CA cert accepted, end-entity (no cA=TRUE) rejected
        let cert_cc = std::ptr::read_unaligned(cert as *const crate::misc::wintrust::CertContext);
        let ca_der = std::slice::from_raw_parts(cert_cc.pb_cert_encoded, cert_cc.cb_cert_encoded as usize);
        assert!(super::chain::intermediate_is_valid_ca(ca_der, 0, None));
        // CATALOG_CTL_SIGNED_DER signer cert has no BasicConstraints CA:TRUE -> MUST be rejected as intermediate
        let ctl_msg = CryptMsgOpenToDecode(X509_ASN_ENCODING | PKCS_7_ASN_ENCODING, 0, 0, 0, std::ptr::null_mut(), std::ptr::null_mut());
        assert_eq!(CryptMsgUpdate(ctl_msg, self::test_vectors::CATALOG_CTL_SIGNED_DER.as_ptr(), self::test_vectors::CATALOG_CTL_SIGNED_DER.len() as u32, TRUE), TRUE);
        let mut ee_len = 0u32;
        assert_eq!(CryptMsgGetParam(ctl_msg, 12 /* CMSG_CERT_PARAM */, 0, std::ptr::null_mut(), &mut ee_len), TRUE);
        let mut ee_der = vec![0u8; ee_len as usize];
        assert_eq!(CryptMsgGetParam(ctl_msg, 12, 0, ee_der.as_mut_ptr() as *mut c_void, &mut ee_len), TRUE);
        assert!(!super::chain::intermediate_is_valid_ca(&ee_der, 0, None));
        assert_eq!(CryptMsgClose(ctl_msg), TRUE);

        // Intermediate CA with NameConstraints (2.5.29.30) MUST be rejected by fallback validator
        // so WebPKI / SecTrust name-constraint failures are never overridden.
        let alg = encode_der_tlv(
            0x30,
            &[0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0B, 0x05, 0x00],
        );
        let dn = encode_der_tlv(
            0x30,
            &encode_der_tlv(
                0x31,
                &encode_der_tlv(0x30, &[0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x02, b'N', b'C']),
            ),
        );
        let validity = encode_der_tlv(
            0x30,
            &[
                encode_der_tlv(0x17, b"200101000000Z"),
                encode_der_tlv(0x17, b"400101000000Z"),
            ]
            .concat(),
        );
        let spki = encode_der_tlv(0x30, &[alg.clone(), encode_der_tlv(0x03, &[0x00, 0x01])].concat());
        let bc_ext = encode_der_tlv(
            0x30,
            &[
                encode_der_tlv(0x06, &[0x55, 0x1D, 0x13]),
                encode_der_tlv(0x01, &[0xFF]),
                encode_der_tlv(0x04, &encode_der_tlv(0x30, &encode_der_tlv(0x01, &[0xFF]))),
            ]
            .concat(),
        );
        let nc_ext = encode_der_tlv(
            0x30,
            &[
                encode_der_tlv(0x06, &[0x55, 0x1D, 0x1E]), // NameConstraints 2.5.29.30
                encode_der_tlv(0x01, &[0xFF]),
                encode_der_tlv(0x04, &encode_der_tlv(0x30, &[])),
            ]
            .concat(),
        );
        let nc_tbs = encode_der_tlv(
            0x30,
            &[
                encode_der_tlv(0xA0, &encode_der_tlv(0x02, &[0x02])),
                encode_der_tlv(0x02, &[0x01]),
                alg.clone(),
                dn.clone(),
                validity,
                dn,
                spki,
                encode_der_tlv(0xA3, &encode_der_tlv(0x30, &[bc_ext, nc_ext].concat())),
            ]
            .concat(),
        );
        let nc_ca_cert = encode_der_tlv(
            0x30,
            &[nc_tbs, alg, encode_der_tlv(0x03, &[0x00, 0x01])].concat(),
        );
        assert!(!super::chain::intermediate_is_valid_ca(&nc_ca_cert, 0, None));
        assert!(!super::chain::verify_chain_signatures_to_roots(
            std::slice::from_ref(&nc_ca_cert),
            Some(std::slice::from_ref(&nc_ca_cert)),
            &[],
        ));

        // Unsupported specialized policies (SSL_F12=9, HPKP=10, THIRD_PARTY_ROOT=11, KEY_PIN=12)
        // must fail explicitly with FALSE + ERROR_FILE_NOT_FOUND rather than mis-casting parameters
        // or approving ordinary private-root trust.
        for unsupported_oid in [9usize, 10, 11, 12] {
            assert_eq!(
                CertVerifyCertificateChainPolicy(
                    unsupported_oid as *const u8,
                    trusted_chain,
                    std::ptr::null(),
                    &mut status as *mut _ as *mut c_void,
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
        }

        // Trusted non-Microsoft root MUST still fail MICROSOFT_ROOT (checked by SPKI key, not name)
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_MICROSOFT_ROOT as *const u8,
                trusted_chain,
                std::ptr::null(),
                &mut status as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(status.dw_error, CERT_E_UNTRUSTEDROOT);

        // Trusted ordinary CA NOT in Enterprise NTAuth store MUST fail NT_AUTH with CERT_E_UNTRUSTEDCA
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_NT_AUTH as *const u8,
                trusted_chain,
                std::ptr::null(),
                &mut status as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(status.dw_error, super::chain::CERT_E_UNTRUSTEDCA);

        // Once the issuing CA is explicitly added to the Enterprise NTAUTH store, NT_AUTH succeeds,
        // and deleting it via CertDeleteCertificateFromStore withdraws authorization & cache state!
        let ntauth_name = b"NTAUTH\0";
        let ntauth_st = CertOpenSystemStoreA(0, ntauth_name.as_ptr());
        assert!(!ntauth_st.is_null());
        let mut ntauth_ctx: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertAddCertificateContextToStore(ntauth_st, cert, 4, &mut ntauth_ctx),
            TRUE
        );
        assert!(!ntauth_ctx.is_null());
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_NT_AUTH as *const u8,
                trusted_chain,
                std::ptr::null(),
                &mut status as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(status.dw_error, 0);
        // CERT_CHAIN_POLICY_NT_AUTH must ALSO enforce BASIC_CONSTRAINTS flags (e.g. requiring
        // END_ENTITY on a CA leaf fails with TRUST_E_BASIC_CONSTRAINTS, while CA_FLAG passes).
        let nt_ee_para = CertChainPolicyPara {
            cb_size: std::mem::size_of::<CertChainPolicyPara>() as u32,
            dw_flags: 0x4000_0000, // BASIC_CONSTRAINTS_CERT_CHAIN_POLICY_END_ENTITY_FLAG
            pv_extra_policy_para: std::ptr::null(),
        };
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_NT_AUTH as *const u8,
                trusted_chain,
                &nt_ee_para as *const _ as *const c_void,
                &mut status as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(
            status.dw_error, 0x8009_6019, // TRUST_E_BASIC_CONSTRAINTS
            "NT_AUTH must enforce BASIC_CONSTRAINTS_CERT_CHAIN_POLICY_END_ENTITY_FLAG"
        );
        let nt_ca_para = CertChainPolicyPara {
            cb_size: std::mem::size_of::<CertChainPolicyPara>() as u32,
            dw_flags: 0x8000_0000, // BASIC_CONSTRAINTS_CERT_CHAIN_POLICY_CA_FLAG
            pv_extra_policy_para: std::ptr::null(),
        };
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_NT_AUTH as *const u8,
                trusted_chain,
                &nt_ca_para as *const _ as *const c_void,
                &mut status as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(status.dw_error, 0);
        // Delete from NTAUTH -> must immediately revoke NT_AUTH authorization AND not reappear on reopen
        assert_eq!(CertDeleteCertificateFromStore(ntauth_ctx), TRUE);
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_NT_AUTH as *const u8,
                trusted_chain,
                std::ptr::null(),
                &mut status as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(status.dw_error, super::chain::CERT_E_UNTRUSTEDCA);
        CertCloseStore(ntauth_st, 0);
        let ntauth_reopen = CertOpenSystemStoreA(0, ntauth_name.as_ptr());
        assert!(!ntauth_reopen.is_null());
        assert!(
            CertEnumCertificatesInStore(ntauth_reopen, std::ptr::null_mut()).is_null(),
            "reopening NTAUTH must not restore a deleted certificate"
        );
        CertCloseStore(ntauth_reopen, 0);

        // CERT_KEY_CONTEXT_PROP_ID (5) accepts a CERT_KEY_CONTEXT with an opaque numeric provider
        // handle (e.g. 0xC000_0001 from advapi32) without dereferencing it, round-trips cleanly,
        // and rejects truncated cbSize.
        let bad_kc = super::store::CertKeyContext {
            cb_size: 8,
            h_crypt_prov: 0xC000_0001,
            dw_key_spec: 1,
        };
        assert_eq!(
            CertSetCertificateContextProperty(
                cert,
                super::store::CERT_KEY_CONTEXT_PROP_ID,
                0,
                &bad_kc as *const _ as *const c_void,
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        let good_kc = super::store::CertKeyContext {
            cb_size: std::mem::size_of::<super::store::CertKeyContext>() as u32,
            h_crypt_prov: 0xC000_0001,
            dw_key_spec: 2, // AT_SIGNATURE
        };
        assert_eq!(
            CertSetCertificateContextProperty(
                cert,
                super::store::CERT_KEY_CONTEXT_PROP_ID,
                0,
                &good_kc as *const _ as *const c_void,
            ),
            TRUE
        );
        let mut out_kc = super::store::CertKeyContext {
            cb_size: 0,
            h_crypt_prov: 0,
            dw_key_spec: 0,
        };
        let mut kc_cb = std::mem::size_of::<super::store::CertKeyContext>() as u32;
        assert_eq!(
            CertGetCertificateContextProperty(
                cert,
                super::store::CERT_KEY_CONTEXT_PROP_ID,
                &mut out_kc as *mut _ as *mut c_void,
                &mut kc_cb,
            ),
            TRUE
        );
        assert_eq!(kc_cb, 24);
        assert_eq!(out_kc.cb_size, 24);
        assert_eq!(out_kc.h_crypt_prov, 0xC000_0001);
        assert_eq!(out_kc.dw_key_spec, 2);
        let mut out_prov = 0usize;
        let mut prov_cb = std::mem::size_of::<usize>() as u32;
        assert_eq!(
            CertGetCertificateContextProperty(
                cert,
                super::store::CERT_KEY_PROV_HANDLE_PROP_ID,
                &mut out_prov as *mut _ as *mut c_void,
                &mut prov_cb,
            ),
            TRUE
        );
        assert_eq!(out_prov, 0xC000_0001);
        let mut out_spec = 0u32;
        let mut spec_cb = 4u32;
        assert_eq!(
            CertGetCertificateContextProperty(
                cert,
                super::store::CERT_KEY_SPEC_PROP_ID,
                &mut out_spec as *mut _ as *mut c_void,
                &mut spec_cb,
            ),
            TRUE
        );
        assert_eq!(out_spec, 2);
        assert_eq!(
            CertSetCertificateContextProperty(
                cert,
                super::store::CERT_KEY_CONTEXT_PROP_ID,
                0,
                std::ptr::null(),
            ),
            TRUE
        );
        assert_eq!(
            CertGetCertificateContextProperty(
                cert,
                super::store::CERT_KEY_CONTEXT_PROP_ID,
                std::ptr::null_mut(),
                &mut kc_cb,
            ),
            FALSE
        );

        CertFreeCertificateChain(trusted_chain);
        CertFreeCertificateChainEngine(excl_engine);
        CertCloseStore(excl_store, 0);

        // Untrusted chain still fails NT_AUTH and EV with CERT_E_UNTRUSTEDROOT
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_NT_AUTH as *const u8,
                chain,
                std::ptr::null(),
                &mut status as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(status.dw_error, CERT_E_UNTRUSTEDROOT);

        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_EV as *const u8,
                chain,
                std::ptr::null(),
                &mut status as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(status.dw_error, CERT_E_UNTRUSTEDROOT);

        // Unknown policy OID returns FALSE with ERROR_FILE_NOT_FOUND
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                999 as *const u8,
                chain,
                std::ptr::null(),
                &mut status as *mut _ as *mut c_void,
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);

        CertFreeCertificateChain(dup);
        CertFreeCertificateChain(chain);
        CertFreeCertificateContext(cert);
        CertCloseStore(st, 0);

        // Strong-sign key-strength and signature-hash enforcement (szOID_CERT_STRONG_SIGN_OS_1):
        // A 1024-bit RSA leaf signed with SHA-256 by a trusted 2048-bit RSA CA must FAIL when
        // dwStrongSignFlags == 0 (weak 1024-bit leaf key < 2047 bits), and PASS when
        // dwStrongSignFlags == CERT_CHAIN_STRONG_SIGN_DISABLE_END_CHECK_FLAG (1).
        // Conversely, a SHA-1-signed 2048-bit RSA leaf must FAIL even with DISABLE_END_CHECK_FLAG.
        let ss_root_st = CertOpenStore(
            super::store::CERT_STORE_PROV_MEMORY as *const u8,
            0,
            0,
            0,
            std::ptr::null(),
        );
        assert_eq!(
            CertAddEncodedCertificateToStore(
                ss_root_st,
                X509_ASN_ENCODING,
                self::test_vectors::RSA2048_CA_DER.as_ptr(),
                self::test_vectors::RSA2048_CA_DER.len() as u32,
                4,
                std::ptr::null_mut(),
            ),
            TRUE
        );
        let mut ss_eng_cfg = [0u8; 0x58];
        std::ptr::write_unaligned(ss_eng_cfg.as_mut_ptr() as *mut u32, ss_eng_cfg.len() as u32);
        std::ptr::write_unaligned(ss_eng_cfg.as_mut_ptr().add(0x40) as *mut *mut c_void, ss_root_st);
        let mut ss_eng: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertCreateCertificateChainEngine(ss_eng_cfg.as_ptr() as *const c_void, &mut ss_eng),
            TRUE
        );
        let leaf1024_ctx = CertCreateCertificateContext(
            X509_ASN_ENCODING,
            self::test_vectors::RSA1024_LEAF_SHA256_DER.as_ptr(),
            self::test_vectors::RSA1024_LEAF_SHA256_DER.len() as u32,
        );
        assert!(!leaf1024_ctx.is_null());

        let oid_os1 = b"1.3.6.1.4.1.311.72.1.1\0";
        let mut ss_para = [0u8; 0x10];
        std::ptr::write_unaligned(ss_para.as_mut_ptr() as *mut u32, 0x10u32);
        std::ptr::write_unaligned(ss_para.as_mut_ptr().add(4) as *mut u32, 2u32); // CERT_STRONG_SIGN_OID_INFO_CHOICE
        std::ptr::write_unaligned(ss_para.as_mut_ptr().add(8) as *mut *const u8, oid_os1.as_ptr());

        let mut cp_ss = [0u8; 0x60];
        std::ptr::write_unaligned(cp_ss.as_mut_ptr() as *mut u32, 0x60u32);
        std::ptr::write_unaligned(cp_ss.as_mut_ptr().add(0x50) as *mut *const u8, ss_para.as_ptr());
        std::ptr::write_unaligned(cp_ss.as_mut_ptr().add(0x58) as *mut u32, 0u32); // dwStrongSignFlags = 0

        let mut weak_chain: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                ss_eng,
                leaf1024_ctx,
                std::ptr::null(),
                std::ptr::null_mut(),
                cp_ss.as_ptr() as *const c_void,
                0,
                std::ptr::null_mut(),
                &mut weak_chain,
            ),
            TRUE
        );
        let weak_ts = std::ptr::read_unaligned((weak_chain as *const u8).add(4) as *const u32);
        assert_ne!(
            weak_ts & 0x0010_0000, // CERT_TRUST_HAS_WEAK_SIGNATURE
            0,
            "1024-bit RSA leaf must trigger CERT_TRUST_HAS_WEAK_SIGNATURE when dwStrongSignFlags=0"
        );
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_BASE as *const u8,
                weak_chain,
                std::ptr::null(),
                &mut status as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(status.dw_error, 0x8009_6004); // TRUST_E_CERT_SIGNATURE
        CertFreeCertificateChain(weak_chain);

        // With CERT_CHAIN_STRONG_SIGN_DISABLE_END_CHECK_FLAG (1), the 1024-bit leaf's own
        // public key is exempt while its SHA-256 signature and 2048-bit CA key pass.
        std::ptr::write_unaligned(cp_ss.as_mut_ptr().add(0x58) as *mut u32, 1u32);
        let mut end_exempt_chain: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                ss_eng,
                leaf1024_ctx,
                std::ptr::null(),
                std::ptr::null_mut(),
                cp_ss.as_ptr() as *const c_void,
                0,
                std::ptr::null_mut(),
                &mut end_exempt_chain,
            ),
            TRUE
        );
        let exempt_ts = std::ptr::read_unaligned((end_exempt_chain as *const u8).add(4) as *const u32);
        assert_eq!(
            exempt_ts & 0x0010_0000,
            0,
            "DISABLE_END_CHECK_FLAG must allow 1024-bit leaf signed with SHA-256 by 2048-bit CA"
        );
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_BASE as *const u8,
                end_exempt_chain,
                std::ptr::null(),
                &mut status as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(status.dw_error, 0);
        CertFreeCertificateChain(end_exempt_chain);

        // A 2048-bit RSA leaf signed with SHA-1 must STILL be rejected as weak even when
        // CERT_CHAIN_STRONG_SIGN_DISABLE_END_CHECK_FLAG is set.
        let leaf_sha1_ctx = CertCreateCertificateContext(
            X509_ASN_ENCODING,
            self::test_vectors::RSA2048_LEAF_SHA1_DER.as_ptr(),
            self::test_vectors::RSA2048_LEAF_SHA1_DER.len() as u32,
        );
        assert!(!leaf_sha1_ctx.is_null());
        let mut sha1_chain: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                ss_eng,
                leaf_sha1_ctx,
                std::ptr::null(),
                std::ptr::null_mut(),
                cp_ss.as_ptr() as *const c_void,
                0,
                std::ptr::null_mut(),
                &mut sha1_chain,
            ),
            TRUE
        );
        let sha1_ts = std::ptr::read_unaligned((sha1_chain as *const u8).add(4) as *const u32);
        assert_ne!(
            sha1_ts & 0x0010_0000,
            0,
            "SHA-1 leaf signature must still fail strong-sign check even with DISABLE_END_CHECK_FLAG"
        );
        CertFreeCertificateChain(sha1_chain);
        CertFreeCertificateContext(leaf_sha1_ctx);
        CertFreeCertificateContext(leaf1024_ctx);
        CertFreeCertificateChainEngine(ss_eng);
        CertCloseStore(ss_root_st, 0);

        // Unrelated certificates in hAdditionalStore (e.g. a code-signing-only cert or a weak
        // 1024-bit RSA cert) MUST NOT taint RequestedUsage or pStrongSignPara evaluation of an
        // otherwise valid serverAuth chain.
        let ed_root_st = CertOpenStore(
            super::store::CERT_STORE_PROV_MEMORY as *const u8,
            0,
            0,
            0,
            std::ptr::null(),
        );
        assert_eq!(
            CertAddEncodedCertificateToStore(
                ed_root_st,
                X509_ASN_ENCODING,
                crate::misc::secur32::tests::TEST_CA_DER.as_ptr(),
                crate::misc::secur32::tests::TEST_CA_DER.len() as u32,
                4,
                std::ptr::null_mut(),
            ),
            TRUE
        );
        let mut ed_eng_cfg = [0u8; 0x58];
        std::ptr::write_unaligned(ed_eng_cfg.as_mut_ptr() as *mut u32, ed_eng_cfg.len() as u32);
        std::ptr::write_unaligned(ed_eng_cfg.as_mut_ptr().add(0x40) as *mut *mut c_void, ed_root_st);
        let mut ed_eng: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertCreateCertificateChainEngine(ed_eng_cfg.as_ptr() as *const c_void, &mut ed_eng),
            TRUE
        );
        let ed_leaf_ctx = CertCreateCertificateContext(
            X509_ASN_ENCODING,
            crate::misc::secur32::tests::TEST_LEAF_DER.as_ptr(),
            crate::misc::secur32::tests::TEST_LEAF_DER.len() as u32,
        );
        // Populate hAdditionalStore with unrelated clientAuth-only AND 1024-bit RSA certs.
        let unrelated_add_st = CertOpenStore(
            super::store::CERT_STORE_PROV_MEMORY as *const u8,
            0,
            0,
            0,
            std::ptr::null(),
        );
        assert_eq!(
            CertAddEncodedCertificateToStore(
                unrelated_add_st,
                X509_ASN_ENCODING,
                crate::misc::secur32::tests::TEST_MTLS_CLIENT_DER.as_ptr(),
                crate::misc::secur32::tests::TEST_MTLS_CLIENT_DER.len() as u32,
                4,
                std::ptr::null_mut(),
            ),
            TRUE
        );
        assert_eq!(
            CertAddEncodedCertificateToStore(
                unrelated_add_st,
                X509_ASN_ENCODING,
                self::test_vectors::RSA1024_LEAF_SHA256_DER.as_ptr(),
                self::test_vectors::RSA1024_LEAF_SHA256_DER.len() as u32,
                4,
                std::ptr::null_mut(),
            ),
            TRUE
        );
        let srv_oid_z = b"1.3.6.1.5.5.7.3.1\0";
        let srv_oids_arr = [srv_oid_z.as_ptr()];
        let mut cp_unrelated = [0u8; 0x60];
        std::ptr::write_unaligned(cp_unrelated.as_mut_ptr() as *mut u32, 0x60u32);
        std::ptr::write_unaligned(cp_unrelated.as_mut_ptr().add(0x08) as *mut u32, 0u32); // AND
        std::ptr::write_unaligned(cp_unrelated.as_mut_ptr().add(0x10) as *mut u32, 1u32);
        std::ptr::write_unaligned(
            cp_unrelated.as_mut_ptr().add(0x18) as *mut *const *const u8,
            srv_oids_arr.as_ptr(),
        );
        std::ptr::write_unaligned(
            cp_unrelated.as_mut_ptr().add(0x50) as *mut *const u8,
            ss_para.as_ptr(),
        );
        let mut clean_chain: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                ed_eng,
                ed_leaf_ctx,
                std::ptr::null(),
                unrelated_add_st,
                cp_unrelated.as_ptr() as *const c_void,
                0,
                std::ptr::null_mut(),
                &mut clean_chain,
            ),
            TRUE
        );
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_BASE as *const u8,
                clean_chain,
                std::ptr::null(),
                &mut status as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(
            status.dw_error, 0,
            "unrelated certs in hAdditionalStore must not taint RequestedUsage or pStrongSignPara"
        );
        CertFreeCertificateChain(clean_chain);
        CertCloseStore(unrelated_add_st, 0);
        CertFreeCertificateContext(ed_leaf_ctx);
        CertFreeCertificateChainEngine(ed_eng);
        CertCloseStore(ed_root_st, 0);

        // RequestedIssuancePolicy MUST be authorized across the ENTIRE non-root issuer path:
        // a leaf advertising Policy A under an intermediate advertising ONLY Policy B (no anyPolicy)
        // MUST fail with CERT_E_INVALID_POLICY, whereas a path where both authorize Policy A
        // (or the intermediate carries anyPolicy 2.5.29.32.0) MUST pass.
        let mk_policy_cert = |serial: u8, subj: &str, iss: &str, policy_oids: &[&[u8]], is_ca: bool| -> Vec<u8> {
            let tlv = super::asn1::encode_der_tlv;
            let mk_dn = |cn: &str| {
                let mut atv = tlv(0x06, &[0x55, 0x04, 0x03]);
                atv.extend_from_slice(&tlv(0x0C, cn.as_bytes()));
                tlv(0x30, &tlv(0x31, &tlv(0x30, &atv)))
            };
            let alg = tlv(0x30, &tlv(0x06, &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02]));
            let mut val = tlv(0x17, b"200101000000Z");
            val.extend_from_slice(&tlv(0x17, b"400101000000Z"));
            let mut spki = tlv(0x30, &tlv(0x06, &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01]));
            spki.extend_from_slice(&tlv(0x03, &[0x00, 0x04, serial]));
            let mut exts = Vec::new();
            if is_ca {
                let mut bc = tlv(0x06, &[0x55, 0x1D, 0x13]);
                bc.extend_from_slice(&tlv(0x01, &[0xFF]));
                bc.extend_from_slice(&tlv(0x04, &tlv(0x30, &tlv(0x01, &[0xFF]))));
                exts.extend_from_slice(&tlv(0x30, &bc));
            }
            if !policy_oids.is_empty() {
                let mut pis = Vec::new();
                for p in policy_oids {
                    pis.extend_from_slice(&tlv(0x30, &tlv(0x06, p)));
                }
                let mut pe = tlv(0x06, &[0x55, 0x1D, 0x20]); // 2.5.29.32 certificatePolicies
                pe.extend_from_slice(&tlv(0x04, &tlv(0x30, &pis)));
                exts.extend_from_slice(&tlv(0x30, &pe));
            }
            let mut tbs = tlv(0xA0, &tlv(0x02, &[0x02]));
            tbs.extend_from_slice(&tlv(0x02, &[serial]));
            tbs.extend_from_slice(&alg);
            tbs.extend_from_slice(&mk_dn(iss));
            tbs.extend_from_slice(&tlv(0x30, &val));
            tbs.extend_from_slice(&mk_dn(subj));
            tbs.extend_from_slice(&tlv(0x30, &spki));
            if !exts.is_empty() {
                tbs.extend_from_slice(&tlv(0xA3, &tlv(0x30, &exts)));
            }
            let mut body = tlv(0x30, &tbs);
            body.extend_from_slice(&alg);
            body.extend_from_slice(&tlv(0x03, &[0x00, 0x01]));
            tlv(0x30, &body)
        };
        // Policy A = 1.2.3.4.1, Policy B = 1.2.3.4.2, anyPolicy = 2.5.29.32.0
        let oid_pol_a: &[u8] = &[0x2A, 0x03, 0x04, 0x01];
        let oid_pol_b: &[u8] = &[0x2A, 0x03, 0x04, 0x02];
        let oid_any_pol: &[u8] = &[0x55, 0x1D, 0x20, 0x00];

        let pol_leaf = mk_policy_cert(11, "PolLeaf", "PolInter", &[oid_pol_a], false);
        let pol_inter_b_only = mk_policy_cert(12, "PolInter", "PolRoot", &[oid_pol_b], true);
        let pol_inter_any = mk_policy_cert(13, "PolInter", "PolRoot", &[oid_any_pol], true);
        let pol_root = mk_policy_cert(14, "PolRoot", "PolRoot", &[], true);

        let pol_leaf_ctx = CertCreateCertificateContext(
            X509_ASN_ENCODING,
            pol_leaf.as_ptr(),
            pol_leaf.len() as u32,
        );
        let pol_a_str = b"1.2.3.4.1\0";
        let pol_a_arr = [pol_a_str.as_ptr()];
        let mut cp_pol = [0u8; 0x60];
        std::ptr::write_unaligned(cp_pol.as_mut_ptr() as *mut u32, 0x60u32);
        std::ptr::write_unaligned(cp_pol.as_mut_ptr().add(0x20) as *mut u32, 0u32); // AND
        std::ptr::write_unaligned(cp_pol.as_mut_ptr().add(0x28) as *mut u32, 1u32);
        std::ptr::write_unaligned(
            cp_pol.as_mut_ptr().add(0x30) as *mut *const *const u8,
            pol_a_arr.as_ptr(),
        );

        // Case 1: leaf has Policy A, intermediate has ONLY Policy B -> MUST set CERT_TRUST_INVALID_POLICY_CONSTRAINTS.
        let st_pol_b = CertOpenStore(super::store::CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, std::ptr::null());
        assert_eq!(CertAddEncodedCertificateToStore(st_pol_b, X509_ASN_ENCODING, pol_inter_b_only.as_ptr(), pol_inter_b_only.len() as u32, 4, std::ptr::null_mut()), TRUE);
        assert_eq!(CertAddEncodedCertificateToStore(st_pol_b, X509_ASN_ENCODING, pol_root.as_ptr(), pol_root.len() as u32, 4, std::ptr::null_mut()), TRUE);
        let mut ch_pol_b: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                std::ptr::null_mut(),
                pol_leaf_ctx,
                std::ptr::null(),
                st_pol_b,
                cp_pol.as_ptr() as *const c_void,
                0,
                std::ptr::null_mut(),
                &mut ch_pol_b,
            ),
            TRUE
        );
        let ts_pol_b = std::ptr::read_unaligned((ch_pol_b as *const u8).add(4) as *const u32);
        assert_ne!(
            ts_pol_b & 0x0000_0400, // CERT_TRUST_INVALID_POLICY_CONSTRAINTS
            0,
            "intermediate allowing only Policy B must fail RequestedIssuancePolicy for Policy A"
        );
        CertFreeCertificateChain(ch_pol_b);
        CertCloseStore(st_pol_b, 0);

        // Case 2: leaf has Policy A, intermediate has anyPolicy, root has no policy extension -> MUST pass policy check!
        let st_pol_any = CertOpenStore(super::store::CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, std::ptr::null());
        assert_eq!(CertAddEncodedCertificateToStore(st_pol_any, X509_ASN_ENCODING, pol_inter_any.as_ptr(), pol_inter_any.len() as u32, 4, std::ptr::null_mut()), TRUE);
        assert_eq!(CertAddEncodedCertificateToStore(st_pol_any, X509_ASN_ENCODING, pol_root.as_ptr(), pol_root.len() as u32, 4, std::ptr::null_mut()), TRUE);
        let mut ch_pol_any: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                std::ptr::null_mut(),
                pol_leaf_ctx,
                std::ptr::null(),
                st_pol_any,
                cp_pol.as_ptr() as *const c_void,
                0,
                std::ptr::null_mut(),
                &mut ch_pol_any,
            ),
            TRUE
        );
        let ts_pol_any = std::ptr::read_unaligned((ch_pol_any as *const u8).add(4) as *const u32);
        assert_eq!(
            ts_pol_any & 0x0000_0400,
            0,
            "leaf Policy A + intermediate anyPolicy + root must satisfy RequestedIssuancePolicy for Policy A"
        );
        CertFreeCertificateChain(ch_pol_any);
        CertCloseStore(st_pol_any, 0);
        CertFreeCertificateContext(pol_leaf_ctx);

        // Verify CERT_CHAIN_REVOCATION_CHECK_END_CERT scopes Apple Security.framework evaluation
        // strictly to [leaf] anchored at [direct_issuer] (never requiring intermediate revocation),
        // while whole-chain flags evaluate the full selected path.
        #[cfg(any(target_os = "macos", target_os = "ios"))]
        {
            let path3: Vec<&[u8]> = vec![&pol_leaf, &pol_inter_any, &pol_root];
            let (ec_certs, ec_anchors, ec_only) = super::chain::apple_trust::revocation_eval_inputs(
                &path3,
                Some(std::slice::from_ref(&pol_root)),
                &[],
                true,
            );
            assert_eq!(ec_certs.len(), 1);
            assert_eq!(ec_certs[0], pol_leaf);
            assert_eq!(ec_anchors, vec![pol_inter_any.clone()]);
            assert!(ec_only);

            let (wc_certs, wc_anchors, wc_only) = super::chain::apple_trust::revocation_eval_inputs(
                &path3,
                Some(std::slice::from_ref(&pol_root)),
                &[],
                false,
            );
            assert_eq!(wc_certs.len(), 3);
            assert_eq!(wc_anchors, vec![pol_root]);
            assert!(wc_only);
        }

        // 1) RequestedUsage OR (per MSDN CERT_USAGE_MATCH remarks): evaluate the OR predicate per
        //    certificate and require every certificate in the authenticated path to satisfy it.
        //    - leaf=serverAuth + inter=clientAuth + root=unrestricted PASSES OR {serverAuth, clientAuth}
        //    - leaf=serverAuth + inter=codeSigning + root=unrestricted FAILS OR {serverAuth, clientAuth}
        let or_pk_der = rustls::pki_types::PrivateKeyDer::Pkcs8(
            rustls::pki_types::PrivatePkcs8KeyDer::from(
                crate::misc::secur32::tests::TEST_LEAF_KEY_PKCS8_DER.to_vec(),
            ),
        );
        let or_signing_key = crate::net_tls::crypto_provider()
            .key_provider
            .load_private_key(or_pk_der)
            .expect("load Ed25519 key");
        let or_spki_der = or_signing_key
            .public_key()
            .expect("extract SPKI")
            .as_ref()
            .to_vec();
        let mk_eku_cert = |serial: u8, subj: &str, iss: &str, eku_oids: &[&[u8]], is_ca: bool| -> Vec<u8> {
            let tlv = super::asn1::encode_der_tlv;
            let mk_dn = |cn: &str| {
                let mut atv = tlv(0x06, &[0x55, 0x04, 0x03]);
                atv.extend_from_slice(&tlv(0x0C, cn.as_bytes()));
                tlv(0x30, &tlv(0x31, &tlv(0x30, &atv)))
            };
            let alg = tlv(0x30, &tlv(0x06, &[0x2B, 0x65, 0x70])); // Ed25519
            let mut val = tlv(0x17, b"200101000000Z");
            val.extend_from_slice(&tlv(0x17, b"400101000000Z"));
            let mut exts = Vec::new();
            let mut bc = tlv(0x06, &[0x55, 0x1D, 0x13]);
            bc.extend_from_slice(&tlv(0x01, &[0xFF]));
            let bc_inner = if is_ca { tlv(0x01, &[0xFF]) } else { Vec::new() };
            bc.extend_from_slice(&tlv(0x04, &tlv(0x30, &bc_inner)));
            exts.extend_from_slice(&tlv(0x30, &bc));
            if is_ca {
                let mut ku = tlv(0x06, &[0x55, 0x1D, 0x0F]);
                ku.extend_from_slice(&tlv(0x01, &[0xFF]));
                ku.extend_from_slice(&tlv(0x04, &tlv(0x03, &[0x02, 0x04]))); // keyCertSign
                exts.extend_from_slice(&tlv(0x30, &ku));
            }
            if !eku_oids.is_empty() {
                let mut es = Vec::new();
                for e in eku_oids {
                    es.extend_from_slice(&tlv(0x06, e));
                }
                let mut ee = tlv(0x06, &[0x55, 0x1D, 0x25]); // 2.5.29.37 EKU
                ee.extend_from_slice(&tlv(0x04, &tlv(0x30, &es)));
                exts.extend_from_slice(&tlv(0x30, &ee));
            }
            let mut tbs_body = tlv(0xA0, &tlv(0x02, &[0x02]));
            tbs_body.extend_from_slice(&tlv(0x02, &[serial]));
            tbs_body.extend_from_slice(&alg);
            tbs_body.extend_from_slice(&mk_dn(iss));
            tbs_body.extend_from_slice(&tlv(0x30, &val));
            tbs_body.extend_from_slice(&mk_dn(subj));
            tbs_body.extend_from_slice(&or_spki_der);
            tbs_body.extend_from_slice(&tlv(0xA3, &tlv(0x30, &exts)));
            let tbs = tlv(0x30, &tbs_body);
            let sig = or_signing_key
                .choose_scheme(&[rustls::SignatureScheme::ED25519])
                .expect("ed25519")
                .sign(&tbs)
                .expect("sign");
            let mut sig_bits = vec![0u8];
            sig_bits.extend_from_slice(&sig);
            let mut body = tbs;
            body.extend_from_slice(&alg);
            body.extend_from_slice(&tlv(0x03, &sig_bits));
            tlv(0x30, &body)
        };
        let oid_eku_srv: &[u8] = &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01];
        let oid_eku_cli: &[u8] = &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x02];
        let oid_eku_cs: &[u8] = &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x03];
        let disjoint_root = mk_eku_cert(20, "DisjointRoot", "DisjointRoot", &[], true);
        let disjoint_leaf = mk_eku_cert(21, "DisjointLeaf", "DisjointInter", &[oid_eku_srv], false);
        let disjoint_inter = mk_eku_cert(22, "DisjointInter", "DisjointRoot", &[oid_eku_cli], true);
        let disjoint_root_st = CertOpenStore(super::store::CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, std::ptr::null());
        assert_eq!(CertAddEncodedCertificateToStore(disjoint_root_st, X509_ASN_ENCODING, disjoint_root.as_ptr(), disjoint_root.len() as u32, 4, std::ptr::null_mut()), TRUE);
        let mut disjoint_cfg = [0u8; 0x58];
        std::ptr::write_unaligned(disjoint_cfg.as_mut_ptr() as *mut u32, disjoint_cfg.len() as u32);
        std::ptr::write_unaligned(disjoint_cfg.as_mut_ptr().add(0x40) as *mut *mut c_void, disjoint_root_st);
        let mut disjoint_eng: *mut c_void = std::ptr::null_mut();
        assert_eq!(CertCreateCertificateChainEngine(disjoint_cfg.as_ptr() as *const c_void, &mut disjoint_eng), TRUE);
        let disjoint_leaf_ctx = CertCreateCertificateContext(
            X509_ASN_ENCODING,
            disjoint_leaf.as_ptr(),
            disjoint_leaf.len() as u32,
        );
        let disjoint_st = CertOpenStore(super::store::CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, std::ptr::null());
        assert_eq!(CertAddEncodedCertificateToStore(disjoint_st, X509_ASN_ENCODING, disjoint_inter.as_ptr(), disjoint_inter.len() as u32, 4, std::ptr::null_mut()), TRUE);
        let srv_z = b"1.3.6.1.5.5.7.3.1\0";
        let cli_z = b"1.3.6.1.5.5.7.3.2\0";
        let or_oids = [srv_z.as_ptr(), cli_z.as_ptr()];
        let mut cp_or = [0u8; 0x38];
        std::ptr::write_unaligned(cp_or.as_mut_ptr() as *mut u32, 0x38u32);
        std::ptr::write_unaligned(cp_or.as_mut_ptr().add(0x08) as *mut u32, 1u32); // USAGE_MATCH_TYPE_OR
        std::ptr::write_unaligned(cp_or.as_mut_ptr().add(0x10) as *mut u32, 2u32);
        std::ptr::write_unaligned(cp_or.as_mut_ptr().add(0x18) as *mut *const *const u8, or_oids.as_ptr());
        let mut disjoint_ch: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                disjoint_eng,
                disjoint_leaf_ctx,
                std::ptr::null(),
                disjoint_st,
                cp_or.as_ptr() as *const c_void,
                0,
                std::ptr::null_mut(),
                &mut disjoint_ch,
            ),
            TRUE
        );
        let disjoint_ts = std::ptr::read_unaligned((disjoint_ch as *const u8).add(4) as *const u32);
        assert_eq!(
            disjoint_ts,
            0,
            "per MSDN CERT_USAGE_MATCH remarks, OR {{serverAuth, clientAuth}} accepts trusted leaf=serverAuth + inter=clientAuth because each cert satisfies OR"
        );
        let mut disjoint_st_pol = CertChainPolicyStatus {
            cb_size: std::mem::size_of::<CertChainPolicyStatus>() as u32,
            dw_error: 0xDEAD,
            l_chain_index: -1,
            l_element_index: -1,
            pv_extra_policy_status: std::ptr::null_mut(),
        };
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                super::chain::CERT_CHAIN_POLICY_BASE as *const u8,
                disjoint_ch,
                std::ptr::null(),
                &mut disjoint_st_pol as *mut CertChainPolicyStatus as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(disjoint_st_pol.dw_error, 0);
        CertFreeCertificateChain(disjoint_ch);
        CertCloseStore(disjoint_st, 0);

        // Conversely, leaf=serverAuth + inter=codeSigning MUST fail OR {serverAuth, clientAuth}
        // because the intermediate supports neither requested OID.
        let bad_or_inter = mk_eku_cert(23, "DisjointInter", "DisjointRoot", &[oid_eku_cs], true);
        let bad_or_st = CertOpenStore(super::store::CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, std::ptr::null());
        assert_eq!(CertAddEncodedCertificateToStore(bad_or_st, X509_ASN_ENCODING, bad_or_inter.as_ptr(), bad_or_inter.len() as u32, 4, std::ptr::null_mut()), TRUE);
        let mut bad_or_ch: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                disjoint_eng,
                disjoint_leaf_ctx,
                std::ptr::null(),
                bad_or_st,
                cp_or.as_ptr() as *const c_void,
                0,
                std::ptr::null_mut(),
                &mut bad_or_ch,
            ),
            TRUE
        );
        let bad_or_ts = std::ptr::read_unaligned((bad_or_ch as *const u8).add(4) as *const u32);
        assert_ne!(
            bad_or_ts & 0x0000_0010,
            0,
            "OR {{serverAuth, clientAuth}} must fail when inter=codeSigning satisfies neither OID"
        );
        CertFreeCertificateChain(bad_or_ch);
        CertCloseStore(bad_or_st, 0);
        CertFreeCertificateContext(disjoint_leaf_ctx);
        CertFreeCertificateChainEngine(disjoint_eng);
        CertCloseStore(disjoint_root_st, 0);

        // 2) Cryptographically verified issuer in root_pool MUST beat a DN-colliding different-key
        //    certificate in hAdditionalStore (even if the colliding cert has incompatible EKU & cA=FALSE).
        let ca_parts = super::asn1::parse_cert_der_parts(crate::misc::secur32::tests::TEST_CA_DER).unwrap();
        let ca_dn_tlv = super::asn1::encode_der_tlv(0x30, ca_parts.subject_inner);
        let tlv = super::asn1::encode_der_tlv;
        let fake_alg = tlv(0x30, &tlv(0x06, &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02]));
        let mut fake_val = tlv(0x17, b"200101000000Z");
        fake_val.extend_from_slice(&tlv(0x17, b"400101000000Z"));
        let mut fake_spki = tlv(0x30, &tlv(0x06, &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01]));
        fake_spki.extend_from_slice(&tlv(0x03, &[0x00, 0x04, 0x99]));
        let mut fake_bc = tlv(0x06, &[0x55, 0x1D, 0x13]);
        fake_bc.extend_from_slice(&tlv(0x01, &[0xFF]));
        fake_bc.extend_from_slice(&tlv(0x04, &tlv(0x30, &[]))); // cA=FALSE
        let mut fake_eku = tlv(0x06, &[0x55, 0x1D, 0x25]);
        fake_eku.extend_from_slice(&tlv(0x04, &tlv(0x30, &tlv(0x06, oid_eku_cs)))); // codeSigning only
        let mut fake_tbs = tlv(0xA0, &tlv(0x02, &[0x02]));
        fake_tbs.extend_from_slice(&tlv(0x02, &[0x77]));
        fake_tbs.extend_from_slice(&fake_alg);
        fake_tbs.extend_from_slice(&ca_dn_tlv);
        fake_tbs.extend_from_slice(&tlv(0x30, &fake_val));
        fake_tbs.extend_from_slice(&ca_dn_tlv); // Exact same Subject DN as TEST_CA_DER!
        fake_tbs.extend_from_slice(&tlv(0x30, &fake_spki));
        fake_tbs.extend_from_slice(&tlv(0xA3, &tlv(0x30, &[tlv(0x30, &fake_bc), tlv(0x30, &fake_eku)].concat())));
        let mut fake_body = tlv(0x30, &fake_tbs);
        fake_body.extend_from_slice(&fake_alg);
        fake_body.extend_from_slice(&tlv(0x03, &[0x00, 0x01]));
        let dn_colliding_fake = tlv(0x30, &fake_body);

        let collide_root_st = CertOpenStore(super::store::CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, std::ptr::null());
        assert_eq!(CertAddEncodedCertificateToStore(collide_root_st, X509_ASN_ENCODING, crate::misc::secur32::tests::TEST_CA_DER.as_ptr(), crate::misc::secur32::tests::TEST_CA_DER.len() as u32, 4, std::ptr::null_mut()), TRUE);
        let mut collide_cfg = [0u8; 0x58];
        std::ptr::write_unaligned(collide_cfg.as_mut_ptr() as *mut u32, collide_cfg.len() as u32);
        std::ptr::write_unaligned(collide_cfg.as_mut_ptr().add(0x40) as *mut *mut c_void, collide_root_st);
        let mut collide_eng: *mut c_void = std::ptr::null_mut();
        assert_eq!(CertCreateCertificateChainEngine(collide_cfg.as_ptr() as *const c_void, &mut collide_eng), TRUE);
        let collide_add_st = CertOpenStore(super::store::CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, std::ptr::null());
        assert_eq!(CertAddEncodedCertificateToStore(collide_add_st, X509_ASN_ENCODING, dn_colliding_fake.as_ptr(), dn_colliding_fake.len() as u32, 4, std::ptr::null_mut()), TRUE);
        let collide_leaf_ctx = CertCreateCertificateContext(X509_ASN_ENCODING, crate::misc::secur32::tests::TEST_LEAF_DER.as_ptr(), crate::misc::secur32::tests::TEST_LEAF_DER.len() as u32);
        let mut collide_cp = [0u8; 0x38];
        let srv_only = [srv_z.as_ptr()];
        std::ptr::write_unaligned(collide_cp.as_mut_ptr() as *mut u32, 0x38u32);
        std::ptr::write_unaligned(collide_cp.as_mut_ptr().add(0x08) as *mut u32, 0u32);
        std::ptr::write_unaligned(collide_cp.as_mut_ptr().add(0x10) as *mut u32, 1u32);
        std::ptr::write_unaligned(collide_cp.as_mut_ptr().add(0x18) as *mut *const *const u8, srv_only.as_ptr());
        let mut collide_ch: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                collide_eng,
                collide_leaf_ctx,
                std::ptr::null(),
                collide_add_st,
                collide_cp.as_ptr() as *const c_void,
                0,
                std::ptr::null_mut(),
                &mut collide_ch,
            ),
            TRUE
        );
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_BASE as *const u8,
                collide_ch,
                std::ptr::null(),
                &mut status as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(
            status.dw_error, 0,
            "verified root in root_pool must beat DN-colliding fake cert in hAdditionalStore"
        );
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_BASIC_CONSTRAINTS as *const u8,
                collide_ch,
                std::ptr::null(),
                &mut status as *mut _ as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(
            status.dw_error, 0,
            "BASIC_CONSTRAINTS must select verified root over DN-colliding cA=FALSE fake cert"
        );
        CertFreeCertificateChain(collide_ch);
        CertFreeCertificateContext(collide_leaf_ctx);
        CertCloseStore(collide_add_st, 0);
        CertFreeCertificateChainEngine(collide_eng);
        CertCloseStore(collide_root_st, 0);
    }
}

#[test]
fn pfx_rejects_unbounded_kdf_iteration_counts() {
    fn der_tlv(tag: u8, body: &[u8]) -> Vec<u8> {
        let mut out = vec![tag];
        if body.len() < 0x80 {
            out.push(body.len() as u8);
        } else if body.len() < 0x100 {
            out.push(0x81);
            out.push(body.len() as u8);
        } else {
            out.push(0x82);
            out.push((body.len() >> 8) as u8);
            out.push((body.len() & 0xFF) as u8);
        }
        out.extend_from_slice(body);
        out
    }
    fn der_u32(val: u32) -> Vec<u8> {
        let bytes = val.to_be_bytes();
        let first = bytes.iter().position(|&b| b != 0).unwrap_or(3);
        let mut body = Vec::new();
        if (bytes[first] & 0x80) != 0 {
            body.push(0);
        }
        body.extend_from_slice(&bytes[first..]);
        der_tlv(0x02, &body)
    }

    // OIDs in DER content bytes
    let oid_data = der_tlv(0x06, &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x01]);
    let oid_enc_data = der_tlv(0x06, &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x06]);
    let oid_sha1 = der_tlv(0x06, &[0x2B, 0x0E, 0x03, 0x02, 0x1A]);
    let oid_pbe_sha1_3des = der_tlv(
        0x06,
        &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x0C, 0x01, 0x03],
    );
    let oid_pbes2 = der_tlv(
        0x06,
        &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x05, 0x0D],
    );
    let oid_pbkdf2 = der_tlv(
        0x06,
        &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x05, 0x0C],
    );
    let oid_aes128_cbc = der_tlv(
        0x06,
        &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x01, 0x02],
    );

    let build_pfx = |auth_safe_bytes: &[u8], mac_data: Option<&[u8]>| -> Vec<u8> {
        let mut auth_safe_ci = Vec::new();
        auth_safe_ci.extend_from_slice(&oid_data);
        auth_safe_ci.extend_from_slice(&der_tlv(0xA0, &der_tlv(0x04, auth_safe_bytes)));
        let mut pfx_body = Vec::new();
        pfx_body.extend_from_slice(&der_u32(3));
        pfx_body.extend_from_slice(&der_tlv(0x30, &auth_safe_ci));
        if let Some(m) = mac_data {
            pfx_body.extend_from_slice(m);
        }
        der_tlv(0x30, &pfx_body)
    };

    let build_enc_auth_safe = |alg_id: &[u8]| -> Vec<u8> {
        let mut eci = Vec::new();
        eci.extend_from_slice(&oid_data);
        eci.extend_from_slice(alg_id);
        eci.extend_from_slice(&der_tlv(0x80, &[0u8; 16]));
        let mut ed = Vec::new();
        ed.extend_from_slice(&der_u32(0));
        ed.extend_from_slice(&der_tlv(0x30, &eci));
        let mut ci = Vec::new();
        ci.extend_from_slice(&oid_enc_data);
        ci.extend_from_slice(&der_tlv(0xA0, &der_tlv(0x30, &ed)));
        der_tlv(0x30, &der_tlv(0x30, &ci))
    };

    unsafe {
        let pw = crate::strings::to_wide_z("pw");
        let import = |der: &[u8]| -> (*mut c_void, u32) {
            let blob = CryptDataBlob {
                cb_data: der.len() as u32,
                pb_data: der.as_ptr() as *mut u8,
            };
            let h = PFXImportCertStore(&blob as *const _ as *const c_void, pw.as_ptr(), 0);
            (h, crate::teb::last_error())
        };

        // 1. MacData with 0xffffffff and 0 iterations must be rejected immediately (not spun).
        for bad_iters in [u32::MAX, super::pkcs::MAX_PFX_KDF_ITERATIONS + 1, 0] {
            let mut di = Vec::new();
            di.extend_from_slice(&der_tlv(0x30, &oid_sha1));
            di.extend_from_slice(&der_tlv(0x04, &[0u8; 20]));
            let mut mac = Vec::new();
            mac.extend_from_slice(&der_tlv(0x30, &di));
            mac.extend_from_slice(&der_tlv(0x04, &[1u8; 8]));
            mac.extend_from_slice(&der_u32(bad_iters));
            let pfx = build_pfx(&der_tlv(0x30, &[]), Some(&der_tlv(0x30, &mac)));
            let (h, le) = import(&pfx);
            assert!(h.is_null(), "MacData iters={bad_iters} must fail");
            assert_eq!(le, err::ERROR_INVALID_DATA);
        }

        // 2. PBES1 with 0xffffffff / MAX+1 / 0 iterations must fail immediately.
        for bad_iters in [u32::MAX, super::pkcs::MAX_PFX_KDF_ITERATIONS + 1, 0] {
            let mut pbe_params = Vec::new();
            pbe_params.extend_from_slice(&der_tlv(0x04, &[2u8; 8]));
            pbe_params.extend_from_slice(&der_u32(bad_iters));
            let mut alg = Vec::new();
            alg.extend_from_slice(&oid_pbe_sha1_3des);
            alg.extend_from_slice(&der_tlv(0x30, &pbe_params));
            let pfx = build_pfx(&build_enc_auth_safe(&der_tlv(0x30, &alg)), None);
            let (h, _) = import(&pfx);
            assert!(h.is_null(), "PBES1 iters={bad_iters} must fail");
        }

        // 3. PBES2 with 0xffffffff / MAX+1 / 0 iterations must fail immediately.
        for bad_iters in [u32::MAX, super::pkcs::MAX_PFX_KDF_ITERATIONS + 1, 0] {
            let mut pbkdf2_params = Vec::new();
            pbkdf2_params.extend_from_slice(&der_tlv(0x04, &[3u8; 8]));
            pbkdf2_params.extend_from_slice(&der_u32(bad_iters));
            let mut kdf_alg = Vec::new();
            kdf_alg.extend_from_slice(&oid_pbkdf2);
            kdf_alg.extend_from_slice(&der_tlv(0x30, &pbkdf2_params));
            let mut enc_alg = Vec::new();
            enc_alg.extend_from_slice(&oid_aes128_cbc);
            enc_alg.extend_from_slice(&der_tlv(0x04, &[4u8; 16]));
            let mut pbes2_params = Vec::new();
            pbes2_params.extend_from_slice(&der_tlv(0x30, &kdf_alg));
            pbes2_params.extend_from_slice(&der_tlv(0x30, &enc_alg));
            let mut alg = Vec::new();
            alg.extend_from_slice(&oid_pbes2);
            alg.extend_from_slice(&der_tlv(0x30, &pbes2_params));
            let pfx = build_pfx(&build_enc_auth_safe(&der_tlv(0x30, &alg)), None);
            let (h, _) = import(&pfx);
            assert!(h.is_null(), "PBES2 iters={bad_iters} must fail");
        }

        // 4. Deeply nested safeContentsBag containers and constructed BER octet strings must
        //    fail cleanly with ERROR_INVALID_DATA instead of exhausting stack space.
        let oid_safe_contents_bag = der_tlv(
            0x06,
            &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x0C, 0x0A, 0x01, 0x06],
        );
        let mut nested_sc = der_tlv(0x30, &[]);
        for _ in 0..=super::pkcs::MAX_PFX_NESTING_DEPTH + 4 {
            let mut bag_body = Vec::new();
            bag_body.extend_from_slice(&oid_safe_contents_bag);
            bag_body.extend_from_slice(&der_tlv(0xA0, &nested_sc));
            nested_sc = der_tlv(0x30, &der_tlv(0x30, &bag_body));
        }
        let mut sc_ci = Vec::new();
        sc_ci.extend_from_slice(&oid_data);
        sc_ci.extend_from_slice(&der_tlv(0xA0, &der_tlv(0x04, &nested_sc)));
        let deep_pfx = build_pfx(&der_tlv(0x30, &der_tlv(0x30, &sc_ci)), None);
        let (h_deep, le_deep) = import(&deep_pfx);
        assert!(h_deep.is_null(), "deeply nested safeContentsBag must be rejected");
        assert_eq!(le_deep, err::ERROR_INVALID_DATA);

        let mut deep_oct = der_tlv(0x04, &der_tlv(0x30, &[]));
        for _ in 0..=super::pkcs::MAX_PFX_NESTING_DEPTH + 4 {
            deep_oct = der_tlv(0x24, &deep_oct);
        }
        let mut as_ci = Vec::new();
        as_ci.extend_from_slice(&oid_data);
        as_ci.extend_from_slice(&der_tlv(0xA0, &deep_oct));
        let mut pfx_body = Vec::new();
        pfx_body.extend_from_slice(&der_u32(3));
        pfx_body.extend_from_slice(&der_tlv(0x30, &as_ci));
        let deep_oct_pfx = der_tlv(0x30, &pfx_body);
        let (h_oct, le_oct) = import(&deep_oct_pfx);
        assert!(h_oct.is_null(), "deeply nested constructed OCTET STRING must be rejected");
        assert_eq!(le_oct, err::ERROR_INVALID_DATA);

        // 5. Flat MAC-less PFX bag-count cap and O(C + K) precomputed SPKI matching:
        //    (a) Exceeding MAX_PFX_SAFE_BAGS fails immediately with ERROR_INVALID_DATA.
        //    (b) Many attribute-free cert bags + many non-matching plaintext key bags within the
        //        cap completes linearly without quadratic C*K key loads or mismatched key attachment.
        let oid_key_bag = der_tlv(
            0x06,
            &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x0C, 0x0A, 0x01, 0x01],
        );
        let oid_cert_bag = der_tlv(
            0x06,
            &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x0C, 0x0A, 0x01, 0x03],
        );
        let oid_x509_cert = der_tlv(
            0x06,
            &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x09, 0x16, 0x01],
        );
        let mk_cert_bag = |cert_der: &[u8]| -> Vec<u8> {
            let mut cb = Vec::new();
            cb.extend_from_slice(&oid_x509_cert);
            cb.extend_from_slice(&der_tlv(0xA0, &der_tlv(0x04, cert_der)));
            let mut bag = Vec::new();
            bag.extend_from_slice(&oid_cert_bag);
            bag.extend_from_slice(&der_tlv(0xA0, &der_tlv(0x30, &cb)));
            der_tlv(0x30, &bag)
        };
        let mk_key_bag = |pkcs8_der: &[u8]| -> Vec<u8> {
            let mut bag = Vec::new();
            bag.extend_from_slice(&oid_key_bag);
            bag.extend_from_slice(&der_tlv(0xA0, pkcs8_der));
            der_tlv(0x30, &bag)
        };
        let der_tlv_long = |tag: u8, body: &[u8]| -> Vec<u8> {
            let mut out = vec![tag];
            if body.len() < 0x80 {
                out.push(body.len() as u8);
            } else if body.len() < 0x100 {
                out.push(0x81);
                out.push(body.len() as u8);
            } else if body.len() < 0x1_0000 {
                out.push(0x82);
                out.push((body.len() >> 8) as u8);
                out.push((body.len() & 0xFF) as u8);
            } else {
                out.push(0x83);
                out.push((body.len() >> 16) as u8);
                out.push(((body.len() >> 8) & 0xFF) as u8);
                out.push((body.len() & 0xFF) as u8);
            }
            out.extend_from_slice(body);
            out
        };
        let build_flat_pfx = |bags_concat: &[u8]| -> Vec<u8> {
            let sc = der_tlv_long(0x30, bags_concat);
            let mut ci_data = Vec::new();
            ci_data.extend_from_slice(&oid_data);
            ci_data.extend_from_slice(&der_tlv_long(0xA0, &der_tlv_long(0x04, &sc)));
            let auth_safe = der_tlv_long(0x30, &der_tlv_long(0x30, &ci_data));
            let mut as_ci = Vec::new();
            as_ci.extend_from_slice(&oid_data);
            as_ci.extend_from_slice(&der_tlv_long(0xA0, &der_tlv_long(0x04, &auth_safe)));
            let mut body = Vec::new();
            body.extend_from_slice(&der_u32(3));
            body.extend_from_slice(&der_tlv_long(0x30, &as_ci));
            der_tlv_long(0x30, &body)
        };

        // (a) Too many bags (> MAX_PFX_SAFE_BAGS) rejected with ERROR_INVALID_DATA.
        let one_cert_bag = mk_cert_bag(crate::misc::secur32::tests::TEST_CA_DER);
        let mut too_many_bags = Vec::new();
        for _ in 0..=super::pkcs::MAX_PFX_SAFE_BAGS {
            too_many_bags.extend_from_slice(&one_cert_bag);
        }
        let over_cap_pfx = build_flat_pfx(&too_many_bags);
        let (h_over, le_over) = import(&over_cap_pfx);
        assert!(h_over.is_null(), "PFX exceeding MAX_PFX_SAFE_BAGS must be rejected");
        assert_eq!(le_over, err::ERROR_INVALID_DATA);

        // (b) 150 certs without localKeyId + 150 non-matching plaintext keys (C=150, K=150)
        //     must complete in linear O(C + K) time and attach 0 mismatched keys.
        let one_nonmatching_key_bag = mk_key_bag(crate::misc::secur32::tests::TEST_LEAF_KEY_PKCS8_DER);
        let mut many_bags = Vec::new();
        for _ in 0..150 {
            many_bags.extend_from_slice(&one_cert_bag);
        }
        for _ in 0..150 {
            many_bags.extend_from_slice(&one_nonmatching_key_bag);
        }
        let many_pfx = build_flat_pfx(&many_bags);
        let t0 = std::time::Instant::now();
        let (h_many, _) = import(&many_pfx);
        let elapsed = t0.elapsed();
        assert!(!h_many.is_null(), "valid bounded flat PFX must import cleanly");
        assert!(
            elapsed < std::time::Duration::from_secs(2),
            "O(C + K) PFX matching took too long: {elapsed:?}"
        );
        let first_c = CertEnumCertificatesInStore(h_many, std::ptr::null_mut());
        assert!(!first_c.is_null());
        assert!(
            lookup_cert_private_key_and_chain(first_c).is_none(),
            "non-matching key must never attach to TEST_CA_DER"
        );
        CertFreeCertificateContext(first_c);
        CertCloseStore(h_many, 0);

        // 6. Cumulative PFX KDF work cap across EncryptedData ContentInfos, PBES1, and
        //    pkcs8ShroudedKeyBag entries (each individually <= MAX_PFX_KDF_ITERATIONS):
        //    (a) PBES1 3DES-CBC with iters=1_500_000 (2 key blocks + 1 IV block = 4.5M > 4M cap)
        //        is rejected immediately with ERROR_INVALID_DATA before running any KDF loop.
        {
            let mut pbe_params = Vec::new();
            pbe_params.extend_from_slice(&der_tlv(0x04, &[2u8; 8]));
            pbe_params.extend_from_slice(&der_u32(1_500_000));
            let mut alg = Vec::new();
            alg.extend_from_slice(&oid_pbe_sha1_3des);
            alg.extend_from_slice(&der_tlv(0x30, &pbe_params));
            let pfx = build_pfx(&build_enc_auth_safe(&der_tlv(0x30, &alg)), None);
            let t0 = std::time::Instant::now();
            let (h, le) = import(&pfx);
            assert!(h.is_null(), "PBES1 exceeding cumulative KDF budget must fail");
            assert_eq!(le, err::ERROR_INVALID_DATA);
            assert!(
                t0.elapsed() < std::time::Duration::from_millis(500),
                "PBES1 combined-work check must reject before running KDF"
            );
        }

        //    (b) Repeating valid PBES2-encrypted empty SafeContents ContentInfos (each 1.5M iters,
        //        valid ciphertext for 0x30 0x00): 2 copies (3.0M total) succeed, whereas 3 copies
        //        (4.5M > MAX_PFX_TOTAL_KDF_ITERATIONS) fail with ERROR_INVALID_DATA without spinning.
        let kdf_salt = [7u8; 8];
        let kdf_iv = [9u8; 16];
        let per_bag_iters = 1_500_000u32;
        let valid_empty_sc_ct = super::pkcs::test_encrypt_pbes2_aes128_sha1(
            "pw",
            &kdf_salt,
            per_bag_iters,
            &kdf_iv,
            &der_tlv(0x30, &[]),
        );
        let pbes2_alg_1500k = {
            let mut pbkdf2_params = Vec::new();
            pbkdf2_params.extend_from_slice(&der_tlv(0x04, &kdf_salt));
            pbkdf2_params.extend_from_slice(&der_u32(per_bag_iters));
            let mut kdf_alg = Vec::new();
            kdf_alg.extend_from_slice(&oid_pbkdf2);
            kdf_alg.extend_from_slice(&der_tlv(0x30, &pbkdf2_params));
            let mut enc_alg = Vec::new();
            enc_alg.extend_from_slice(&oid_aes128_cbc);
            enc_alg.extend_from_slice(&der_tlv(0x04, &kdf_iv));
            let mut pbes2_params = Vec::new();
            pbes2_params.extend_from_slice(&der_tlv(0x30, &kdf_alg));
            pbes2_params.extend_from_slice(&der_tlv(0x30, &enc_alg));
            let mut alg = Vec::new();
            alg.extend_from_slice(&oid_pbes2);
            alg.extend_from_slice(&der_tlv(0x30, &pbes2_params));
            der_tlv(0x30, &alg)
        };
        let one_enc_ci = {
            let mut eci = Vec::new();
            eci.extend_from_slice(&oid_data);
            eci.extend_from_slice(&pbes2_alg_1500k);
            eci.extend_from_slice(&der_tlv(0x80, &valid_empty_sc_ct));
            let mut ed = Vec::new();
            ed.extend_from_slice(&der_u32(0));
            ed.extend_from_slice(&der_tlv(0x30, &eci));
            let mut ci = Vec::new();
            ci.extend_from_slice(&oid_enc_data);
            ci.extend_from_slice(&der_tlv(0xA0, &der_tlv(0x30, &ed)));
            der_tlv(0x30, &ci)
        };
        let mut two_enc_cis = Vec::new();
        two_enc_cis.extend_from_slice(&one_enc_ci);
        two_enc_cis.extend_from_slice(&one_enc_ci);
        let pfx_two_ok = build_pfx(&der_tlv_long(0x30, &two_enc_cis), None);
        let (h_two, _) = import(&pfx_two_ok);
        assert!(!h_two.is_null(), "2 x 1.5M = 3.0M KDF work within budget must succeed");
        CertCloseStore(h_two, 0);

        let mut three_enc_cis = two_enc_cis;
        three_enc_cis.extend_from_slice(&one_enc_ci);
        let pfx_three_over = build_pfx(&der_tlv_long(0x30, &three_enc_cis), None);
        let (h_three, le_three) = import(&pfx_three_over);
        assert!(
            h_three.is_null(),
            "3 x 1.5M = 4.5M cumulative KDF work across EncryptedData must be rejected"
        );
        assert_eq!(le_three, err::ERROR_INVALID_DATA);

        //    (c) Repeating valid pkcs8ShroudedKeyBag entries (3 x 1.5M = 4.5M > 4.0M cap)
        //        must also be rejected with ERROR_INVALID_DATA.
        let oid_shrouded_key_bag = der_tlv(
            0x06,
            &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x0C, 0x0A, 0x01, 0x02],
        );
        let one_shrouded_bag = {
            let mut epki = Vec::new();
            epki.extend_from_slice(&pbes2_alg_1500k);
            epki.extend_from_slice(&der_tlv(0x04, &valid_empty_sc_ct));
            let mut bag = Vec::new();
            bag.extend_from_slice(&oid_shrouded_key_bag);
            bag.extend_from_slice(&der_tlv(0xA0, &der_tlv(0x30, &epki)));
            der_tlv(0x30, &bag)
        };
        let mut three_shrouded = Vec::new();
        for _ in 0..3 {
            three_shrouded.extend_from_slice(&one_shrouded_bag);
        }
        let pfx_shrouded_over = build_flat_pfx(&three_shrouded);
        let (h_shr, le_shr) = import(&pfx_shrouded_over);
        assert!(
            h_shr.is_null(),
            "3 x 1.5M = 4.5M cumulative KDF work across pkcs8ShroudedKeyBag must be rejected"
        );
        assert_eq!(le_shr, err::ERROR_INVALID_DATA);

        // 7. Flat SafeContents / AuthenticatedSafe packed with 200,000 tiny 2-byte NULL TLVs
        //    must stop before child MAX_PFX_SAFE_BAGS + 1 without materializing an unbounded Vec.
        let mut tiny_tlvs = Vec::with_capacity(200_000 * 2);
        for _ in 0..200_000 {
            tiny_tlvs.extend_from_slice(&[0x05, 0x00]);
        }
        // Directly verify der_item_children_bounded accepts exact cap and stops before cap + 1.
        assert_eq!(
            super::asn1::der_item_children_bounded(
                &tiny_tlvs[..super::pkcs::MAX_PFX_SAFE_BAGS * 2],
                super::pkcs::MAX_PFX_SAFE_BAGS,
            )
            .map(|v| v.len()),
            Some(super::pkcs::MAX_PFX_SAFE_BAGS)
        );
        let t_bounded = std::time::Instant::now();
        assert!(super::asn1::der_item_children_bounded(
            &tiny_tlvs,
            super::pkcs::MAX_PFX_SAFE_BAGS,
        )
        .is_none());
        assert!(
            t_bounded.elapsed() < std::time::Duration::from_millis(200),
            "der_item_children_bounded should stop immediately before cap + 1"
        );

        // Flat SafeContents with 200,000 tiny TLVs
        let flat_tiny_sc_pfx = build_flat_pfx(&tiny_tlvs);
        let t_sc = std::time::Instant::now();
        let (h_tiny_sc, le_tiny_sc) = import(&flat_tiny_sc_pfx);
        assert!(h_tiny_sc.is_null(), "flat SafeContents with 200k tiny TLVs must be rejected");
        assert_eq!(le_tiny_sc, err::ERROR_INVALID_DATA);
        assert!(
            t_sc.elapsed() < std::time::Duration::from_millis(200),
            "incremental SafeContents parsing should reject immediately on child 513"
        );

        // Flat AuthenticatedSafe with 200,000 tiny TLVs
        let tiny_auth_safe = der_tlv_long(0x30, &tiny_tlvs);
        let mut tiny_as_ci = Vec::new();
        tiny_as_ci.extend_from_slice(&oid_data);
        tiny_as_ci.extend_from_slice(&der_tlv_long(0xA0, &der_tlv_long(0x04, &tiny_auth_safe)));
        let mut tiny_pfx_body = Vec::new();
        tiny_pfx_body.extend_from_slice(&der_u32(3));
        tiny_pfx_body.extend_from_slice(&der_tlv_long(0x30, &tiny_as_ci));
        let flat_tiny_as_pfx = der_tlv_long(0x30, &tiny_pfx_body);
        let t_as = std::time::Instant::now();
        let (h_tiny_as, le_tiny_as) = import(&flat_tiny_as_pfx);
        assert!(h_tiny_as.is_null(), "flat AuthenticatedSafe with 200k tiny TLVs must be rejected");
        assert_eq!(le_tiny_as, err::ERROR_INVALID_DATA);
        assert!(
            t_as.elapsed() < std::time::Duration::from_millis(200),
            "bounded AuthenticatedSafe parsing should reject immediately on child 513"
        );
    }
}

#[test]
fn cms_verify_rejects_oversized_rsa_parameters_immediately() {
    let tlv = super::asn1::encode_der_tlv;
    let oid_signed_data = tlv(0x06, &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x02]);
    let oid_data = tlv(0x06, &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x01]);
    let oid_sha256 = tlv(0x06, &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01]);
    let oid_rsa = tlv(0x06, &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01]);
    let alg_sha256 = tlv(0x30, &[oid_sha256.as_slice(), &tlv(0x05, &[])].concat());
    let alg_rsa = tlv(0x30, &[oid_rsa.as_slice(), &tlv(0x05, &[])].concat());
    let dn = tlv(
        0x30,
        &tlv(
            0x31,
            &tlv(0x30, &[tlv(0x06, &[0x55, 0x04, 0x03]), tlv(0x0C, b"HugeRsa")].concat()),
        ),
    );
    let build_cms = |n_bytes: &[u8], e_bytes: &[u8]| -> Vec<u8> {
        let mut rsa_pub_body = Vec::new();
        // Prepend 0x00 if MSB set so ASN.1 INTEGER is positive.
        let n_int = if n_bytes[0] & 0x80 != 0 {
            [&[0u8][..], n_bytes].concat()
        } else {
            n_bytes.to_vec()
        };
        let e_int = if e_bytes[0] & 0x80 != 0 {
            [&[0u8][..], e_bytes].concat()
        } else {
            e_bytes.to_vec()
        };
        rsa_pub_body.extend_from_slice(&tlv(0x02, &n_int));
        rsa_pub_body.extend_from_slice(&tlv(0x02, &e_int));
        let rsa_pub_seq = tlv(0x30, &rsa_pub_body);
        let spki = tlv(
            0x30,
            &[
                alg_rsa.as_slice(),
                &tlv(0x03, &[&[0u8][..], rsa_pub_seq.as_slice()].concat()),
            ]
            .concat(),
        );
        let validity = tlv(
            0x30,
            &[tlv(0x17, b"200101000000Z"), tlv(0x17, b"400101000000Z")].concat(),
        );
        let serial = tlv(0x02, &[0x42]);
        let mut tbs = Vec::new();
        tbs.extend_from_slice(&tlv(0xA0, &tlv(0x02, &[0x02])));
        tbs.extend_from_slice(&serial);
        tbs.extend_from_slice(&alg_sha256);
        tbs.extend_from_slice(&dn);
        tbs.extend_from_slice(&validity);
        tbs.extend_from_slice(&dn);
        tbs.extend_from_slice(&spki);
        let cert = tlv(
            0x30,
            &[tlv(0x30, &tbs), alg_sha256.clone(), tlv(0x03, &[0x00, 0x01])].concat(),
        );

        let sid = tlv(0x30, &[dn.as_slice(), serial.as_slice()].concat());
        let mut sig = vec![0x01u8; n_bytes.len().min(256)];
        sig[0] = 0x00;
        let signer_info = tlv(
            0x30,
            &[
                tlv(0x02, &[0x01]),
                sid,
                alg_sha256.clone(),
                alg_rsa.clone(),
                tlv(0x04, &sig),
            ]
            .concat(),
        );
        let encap = tlv(
            0x30,
            &[oid_data.as_slice(), &tlv(0xA0, &tlv(0x04, b"payload"))].concat(),
        );
        let signed_data = tlv(
            0x30,
            &[
                tlv(0x02, &[0x01]),
                tlv(0x31, &alg_sha256),
                encap,
                tlv(0xA0, &cert),
                tlv(0x31, &signer_info),
            ]
            .concat(),
        );
        tlv(
            0x30,
            &[oid_signed_data.as_slice(), &tlv(0xA0, &signed_data)].concat(),
        )
    };

    #[repr(C)]
    struct VerifyPara {
        cb_size: u32,
        encoding: u32,
        h_prov: usize,
        pfn: usize,
        arg: *mut c_void,
    }
    let vp = VerifyPara {
        cb_size: std::mem::size_of::<VerifyPara>() as u32,
        encoding: X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
        h_prov: 0,
        pfn: 0,
        arg: std::ptr::null_mut(),
    };

    unsafe {
        // 1. 64 KiB RSA public exponent must be rejected immediately (never spun in bn_modexp).
        let mut mod2048 = vec![0xAAu8; 256];
        mod2048[0] = 0x81;
        mod2048[255] = 0x01;
        let mut exp_64k = vec![0xFFu8; 65_536];
        exp_64k[0] = 0x7F;
        let cms_huge_exp = build_cms(&mod2048, &exp_64k);
        let t0 = std::time::Instant::now();
        assert_eq!(
            CryptVerifyMessageSignature(
                &vp as *const _ as *const c_void,
                0,
                cms_huge_exp.as_ptr(),
                cms_huge_exp.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), 0x8009_0006); // NTE_BAD_SIGNATURE
        assert!(
            t0.elapsed() < std::time::Duration::from_millis(500),
            "64 KiB RSA public exponent must be rejected before bn_modexp: {:?}",
            t0.elapsed()
        );

        // 2. Oversized 16384-bit RSA modulus must also be rejected immediately.
        let mut mod16384 = vec![0xBBu8; 2048];
        mod16384[0] = 0x81;
        mod16384[2047] = 0x01;
        let cms_huge_mod = build_cms(&mod16384, &[0x01, 0x00, 0x01]);
        let t1 = std::time::Instant::now();
        assert_eq!(
            CryptVerifyMessageSignature(
                &vp as *const _ as *const c_void,
                0,
                cms_huge_mod.as_ptr(),
                cms_huge_mod.len() as u32,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), 0x8009_0006);
        assert!(
            t1.elapsed() < std::time::Duration::from_millis(500),
            "16384-bit RSA modulus must be rejected before bn_modexp: {:?}",
            t1.elapsed()
        );
    }
}

#[test]
fn cert_add_certificate_context_to_store_preserves_metadata_and_excludes_key_handles() {
    use super::store::{
        CERT_DESCRIPTION_PROP_ID, CERT_FRIENDLY_NAME_PROP_ID, CERT_KEY_CONTEXT_PROP_ID,
        CERT_KEY_PROV_HANDLE_PROP_ID, CERT_KEY_PROV_INFO_PROP_ID, CERT_STORE_PROV_MEMORY,
    };

    unsafe {
        // Import a real PFX with private key + friendlyName.
        let blob = CryptDataBlob {
            cb_data: self::test_vectors::PFX_PBES2_AES256.len() as u32,
            pb_data: self::test_vectors::PFX_PBES2_AES256.as_ptr(),
        };
        let pw = crate::strings::to_wide_z("testpass123");
        let pfx_st = PFXImportCertStore(&blob as *const _ as *const c_void, pw.as_ptr(), 0);
        assert!(!pfx_st.is_null());
        let src_cert = CertEnumCertificatesInStore(pfx_st, std::ptr::null_mut());
        assert!(!src_cert.is_null());
        assert!(lookup_cert_private_key_and_chain(src_cert).is_some());

        // Set a copyable description property, a CRYPT_KEY_PROV_INFO, and an excluded
        // CERT_KEY_CONTEXT_PROP_ID (which also sets CERT_KEY_PROV_HANDLE_PROP_ID).
        let src_desc_w = crate::strings::to_wide_z("Source Desc");
        let src_desc_blob = CryptDataBlob {
            cb_data: (src_desc_w.len() * 2) as u32,
            pb_data: src_desc_w.as_ptr() as *const u8,
        };
        assert_eq!(
            CertSetCertificateContextProperty(
                src_cert,
                CERT_DESCRIPTION_PROP_ID,
                0,
                &src_desc_blob as *const _ as *const c_void,
            ),
            TRUE
        );

        let container_w = crate::strings::to_wide_z("CopiedKeyContainer");
        let prov_w = crate::strings::to_wide_z("Microsoft Software Key Storage Provider");
        #[repr(C)]
        struct KeyProvInfo {
            container: *const u16,
            prov_name: *const u16,
            prov_type: u32,
            flags: u32,
            c_param: u32,
            rg_param: *const c_void,
            key_spec: u32,
        }
        let kpi = KeyProvInfo {
            container: container_w.as_ptr(),
            prov_name: prov_w.as_ptr(),
            prov_type: 24,
            flags: 0,
            c_param: 0,
            rg_param: std::ptr::null(),
            key_spec: 1,
        };
        assert_eq!(
            CertSetCertificateContextProperty(
                src_cert,
                CERT_KEY_PROV_INFO_PROP_ID,
                0,
                &kpi as *const _ as *const c_void,
            ),
            TRUE
        );

        #[repr(C)]
        struct KeyContext {
            cb_size: u32,
            _pad: u32,
            h_crypt_prov: usize,
            dw_key_spec: u32,
        }
        let kc = KeyContext {
            cb_size: std::mem::size_of::<KeyContext>() as u32,
            _pad: 0,
            h_crypt_prov: 0xDEAD_BEEFusize,
            dw_key_spec: 1,
        };
        assert_eq!(
            CertSetCertificateContextProperty(
                src_cert,
                CERT_KEY_CONTEXT_PROP_ID,
                0,
                &kc as *const _ as *const c_void,
            ),
            TRUE
        );

        // 1. Copy into an empty memory store with CERT_STORE_ADD_NEW.
        let dst_new = CertOpenStore(CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, std::ptr::null());
        assert!(!dst_new.is_null());
        let mut copied: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertAddCertificateContextToStore(dst_new, src_cert, CERT_STORE_ADD_NEW, &mut copied),
            TRUE
        );
        assert!(!copied.is_null());

        // Copied context retains friendly name, description, KEY_PROV_INFO, and private key.
        let mut buf = [0u16; 64];
        let mut cb = (buf.len() * 2) as u32;
        assert_eq!(
            CertGetCertificateContextProperty(
                copied,
                CERT_FRIENDLY_NAME_PROP_ID,
                buf.as_mut_ptr() as *mut c_void,
                &mut cb,
            ),
            TRUE
        );
        assert_eq!(crate::strings::from_wide(buf.as_ptr()), "PortFactory Friendly");

        cb = (buf.len() * 2) as u32;
        assert_eq!(
            CertGetCertificateContextProperty(
                copied,
                CERT_DESCRIPTION_PROP_ID,
                buf.as_mut_ptr() as *mut c_void,
                &mut cb,
            ),
            TRUE
        );
        assert_eq!(crate::strings::from_wide(buf.as_ptr()), "Source Desc");

        let mut kpi_cb = 0u32;
        assert_eq!(
            CertGetCertificateContextProperty(
                copied,
                CERT_KEY_PROV_INFO_PROP_ID,
                std::ptr::null_mut(),
                &mut kpi_cb,
            ),
            TRUE
        );
        assert!(kpi_cb >= std::mem::size_of::<KeyProvInfo>() as u32);
        let mut kpi_buf = vec![0u8; kpi_cb as usize];
        assert_eq!(
            CertGetCertificateContextProperty(
                copied,
                CERT_KEY_PROV_INFO_PROP_ID,
                kpi_buf.as_mut_ptr() as *mut c_void,
                &mut kpi_cb,
            ),
            TRUE
        );
        let kpi_out = std::ptr::read_unaligned(kpi_buf.as_ptr() as *const KeyProvInfo);
        assert_eq!(crate::strings::from_wide(kpi_out.container), "CopiedKeyContainer");

        assert!(
            lookup_cert_private_key_and_chain(copied).is_some(),
            "copied PFX certificate must retain its private key association"
        );

        // Excluded provider/key handle properties MUST NOT be copied.
        let mut kc_cb = 0u32;
        assert_eq!(
            CertGetCertificateContextProperty(
                copied,
                CERT_KEY_CONTEXT_PROP_ID,
                std::ptr::null_mut(),
                &mut kc_cb,
            ),
            FALSE
        );
        let mut kh_cb = 0u32;
        assert_eq!(
            CertGetCertificateContextProperty(
                copied,
                CERT_KEY_PROV_HANDLE_PROP_ID,
                std::ptr::null_mut(),
                &mut kh_cb,
            ),
            FALSE
        );

        // 2. CERT_STORE_ADD_USE_EXISTING into a store already holding the bare encoded cert:
        //    existing properties stay intact, missing copyable properties + private key are added,
        //    and excluded handle properties are still omitted.
        let dst_exist = CertOpenStore(CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, std::ptr::null());
        let src_cc = std::ptr::read_unaligned(src_cert as *const crate::misc::wintrust::CertContext);
        let mut bare: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertAddEncodedCertificateToStore(
                dst_exist,
                X509_ASN_ENCODING,
                src_cc.pb_cert_encoded,
                src_cc.cb_cert_encoded,
                CERT_STORE_ADD_NEW,
                &mut bare,
            ),
            TRUE
        );
        assert!(lookup_cert_private_key_and_chain(bare).is_none());
        let keep_desc_w = crate::strings::to_wide_z("Keep Existing Desc");
        let keep_desc_blob = CryptDataBlob {
            cb_data: (keep_desc_w.len() * 2) as u32,
            pb_data: keep_desc_w.as_ptr() as *const u8,
        };
        assert_eq!(
            CertSetCertificateContextProperty(
                bare,
                CERT_DESCRIPTION_PROP_ID,
                0,
                &keep_desc_blob as *const _ as *const c_void,
            ),
            TRUE
        );

        let mut merged: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertAddCertificateContextToStore(
                dst_exist,
                src_cert,
                2, // CERT_STORE_ADD_USE_EXISTING
                &mut merged,
            ),
            TRUE
        );
        assert_eq!(merged, bare);

        // Existing description preserved; missing friendly name, KEY_PROV_INFO, and private key added.
        cb = (buf.len() * 2) as u32;
        assert_eq!(
            CertGetCertificateContextProperty(
                merged,
                CERT_DESCRIPTION_PROP_ID,
                buf.as_mut_ptr() as *mut c_void,
                &mut cb,
            ),
            TRUE
        );
        assert_eq!(crate::strings::from_wide(buf.as_ptr()), "Keep Existing Desc");

        cb = (buf.len() * 2) as u32;
        assert_eq!(
            CertGetCertificateContextProperty(
                merged,
                CERT_FRIENDLY_NAME_PROP_ID,
                buf.as_mut_ptr() as *mut c_void,
                &mut cb,
            ),
            TRUE
        );
        assert_eq!(crate::strings::from_wide(buf.as_ptr()), "PortFactory Friendly");

        assert!(
            lookup_cert_private_key_and_chain(merged).is_some(),
            "CERT_STORE_ADD_USE_EXISTING must transfer missing private key association"
        );
        let mut kc_cb2 = 0u32;
        assert_eq!(
            CertGetCertificateContextProperty(
                merged,
                CERT_KEY_CONTEXT_PROP_ID,
                std::ptr::null_mut(),
                &mut kc_cb2,
            ),
            FALSE
        );

        CertFreeCertificateContext(merged);
        CertFreeCertificateContext(bare);
        CertCloseStore(dst_exist, 0);
        CertFreeCertificateContext(copied);
        CertCloseStore(dst_new, 0);
        CertFreeCertificateContext(src_cert);
        CertCloseStore(pfx_st, 0);
    }
}

#[test]
fn pkcs_attributes_encoder_canonically_sorts_attribute_and_value_sets() {
    #[repr(C)]
    struct CryptAttr {
        psz_obj_id: *const u8,
        c_value: u32,
        rg_value: *const CryptDataBlob,
    }
    #[repr(C)]
    struct CryptAttrs {
        c_attr: u32,
        rg_attr: *const CryptAttr,
    }

    let val_small = super::asn1::encode_der_tlv(0x04, &[0x01, 0x02]);
    let val_large = super::asn1::encode_der_tlv(0x04, &[0xFF, 0xFE]);
    let oid_a = b"1.2.840.113549.1.9.3\0"; // contentType (encodes smaller than messageDigest)
    let oid_b = b"1.2.840.113549.1.9.4\0"; // messageDigest

    // Deliberately supply values AND attributes in reverse canonical order.
    let rev_vals = [
        CryptDataBlob { cb_data: val_large.len() as u32, pb_data: val_large.as_ptr() },
        CryptDataBlob { cb_data: val_small.len() as u32, pb_data: val_small.as_ptr() },
    ];
    let fwd_vals = [
        CryptDataBlob { cb_data: val_small.len() as u32, pb_data: val_small.as_ptr() },
        CryptDataBlob { cb_data: val_large.len() as u32, pb_data: val_large.as_ptr() },
    ];
    let single_val = [
        CryptDataBlob { cb_data: val_small.len() as u32, pb_data: val_small.as_ptr() },
    ];

    let rev_attrs = [
        CryptAttr { psz_obj_id: oid_b.as_ptr(), c_value: 2, rg_value: rev_vals.as_ptr() },
        CryptAttr { psz_obj_id: oid_a.as_ptr(), c_value: 1, rg_value: single_val.as_ptr() },
    ];
    let fwd_attrs = [
        CryptAttr { psz_obj_id: oid_a.as_ptr(), c_value: 1, rg_value: single_val.as_ptr() },
        CryptAttr { psz_obj_id: oid_b.as_ptr(), c_value: 2, rg_value: fwd_vals.as_ptr() },
    ];
    let list_rev = CryptAttrs { c_attr: 2, rg_attr: rev_attrs.as_ptr() };
    let list_fwd = CryptAttrs { c_attr: 2, rg_attr: fwd_attrs.as_ptr() };

    unsafe {
        let encode = |struct_type: usize, ptr: *const c_void| -> Vec<u8> {
            let mut out: *mut u8 = std::ptr::null_mut();
            let mut out_len = 0u32;
            assert_eq!(
                CryptEncodeObjectEx(
                    X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                    struct_type as *const u8,
                    ptr,
                    0x8000, // CRYPT_ENCODE_ALLOC_FLAG
                    std::ptr::null(),
                    &mut out as *mut _ as *mut c_void,
                    &mut out_len,
                ),
                TRUE
            );
            let bytes = std::slice::from_raw_parts(out, out_len as usize).to_vec();
            crate::kernel32::memory::LocalFree(out as *mut c_void);
            bytes
        };

        // PKCS_ATTRIBUTE (22): value SET must be canonically sorted regardless of input order.
        let enc_attr_rev = encode(22, &rev_attrs[0] as *const _ as *const c_void);
        let enc_attr_fwd = encode(22, &fwd_attrs[1] as *const _ as *const c_void);
        assert_eq!(
            enc_attr_rev, enc_attr_fwd,
            "PKCS_ATTRIBUTE value SET must be canonically DER-sorted"
        );
        let pos_small = enc_attr_rev.windows(val_small.len()).position(|w| w == val_small.as_slice()).unwrap();
        let pos_large = enc_attr_rev.windows(val_large.len()).position(|w| w == val_large.as_slice()).unwrap();
        assert!(pos_small < pos_large, "smaller value TLV must precede larger value TLV");

        // PKCS_ATTRIBUTES (48): outer SET OF Attribute must be canonically sorted regardless of input order.
        let enc_set_rev = encode(48, &list_rev as *const _ as *const c_void);
        let enc_set_fwd = encode(48, &list_fwd as *const _ as *const c_void);
        assert_eq!(
            enc_set_rev, enc_set_fwd,
            "PKCS_ATTRIBUTES SET OF Attribute must be canonically DER-sorted"
        );
        let (outer, _) = super::asn1::parse_der_item(&enc_set_rev).unwrap();
        assert_eq!(outer.tag, 0x31);
        let elems = super::asn1::der_item_children(outer.val).unwrap();
        assert_eq!(elems.len(), 2);
        assert!(
            elems[0].raw <= elems[1].raw,
            "encoded attribute TLVs in SET OF Attribute must be in ascending lexicographical order"
        );
    }
}

#[test]
fn verify_chain_to_root_respects_macos_trust_exclusions() {
    let tlv = super::asn1::encode_der_tlv;
    let ta = webpki_roots::TLS_SERVER_ROOTS
        .iter()
        .find(|t| {
            t.name_constraints.is_none()
                && !super::chain::spki_is_excluded(
                    t.subject_public_key_info.as_ref(),
                    super::chain::macos_excluded_root_spkis(),
                )
        })
        .expect("at least one unconstrained non-excluded webpki root");

    // Synthesize a minimal DER certificate carrying the exact Subject DN and SPKI of `ta`.
    let alg = tlv(0x30, &tlv(0x06, &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02]));
    let dn = tlv(0x30, ta.subject.as_ref());
    let validity = tlv(
        0x30,
        &[tlv(0x17, b"200101000000Z"), tlv(0x17, b"400101000000Z")].concat(),
    );
    let spki = tlv(0x30, ta.subject_public_key_info.as_ref());
    let mut tbs = Vec::new();
    tbs.extend_from_slice(&tlv(0xA0, &tlv(0x02, &[0x02])));
    tbs.extend_from_slice(&tlv(0x02, &[0x01]));
    tbs.extend_from_slice(&alg);
    tbs.extend_from_slice(&dn);
    tbs.extend_from_slice(&validity);
    tbs.extend_from_slice(&dn);
    tbs.extend_from_slice(&spki);
    let root_der = tlv(
        0x30,
        &[tlv(0x30, &tbs), alg, tlv(0x03, &[0x00, 0x01])].concat(),
    );

    // Without exclusion, the signature-chain fallback accepts the webpki root anchor.
    assert!(
        super::chain::verify_chain_to_root_with_eku_and_exclusions(
            std::slice::from_ref(&root_der),
            None,
            &[],
            None,
            &[],
        )
        .is_some(),
        "unexcluded webpki root must match default signature-chain fallback"
    );

    // When macOS user/admin trust settings deny or restrict that root's SPKI, the fallback
    // MUST exclude it instead of re-adding it from webpki_roots::TLS_SERVER_ROOTS.
    let excluded = vec![ta.subject_public_key_info.as_ref().to_vec()];
    assert!(
        super::chain::verify_chain_to_root_with_eku_and_exclusions(
            std::slice::from_ref(&root_der),
            None,
            &[],
            None,
            &excluded,
        )
        .is_none(),
        "excluded webpki root SPKI must not be re-admitted by verify_chain_to_root fallback"
    );
}

#[test]
fn strong_sign_para_rejects_sha1_self_issued_rollover_ca() {
    let tlv = super::asn1::encode_der_tlv;
    let mk_dn = |cn: &str| {
        let mut atv = tlv(0x06, &[0x55, 0x04, 0x03]);
        atv.extend_from_slice(&tlv(0x0C, cn.as_bytes()));
        tlv(0x30, &tlv(0x31, &tlv(0x30, &atv)))
    };
    let alg_ecdsa_sha256 = tlv(0x30, &tlv(0x06, &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02]));
    let alg_ecdsa_sha1 = tlv(0x30, &tlv(0x06, &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x01]));
    let spki_p256 = |tag: u8| {
        let mut spki_alg = tlv(0x06, &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01]);
        spki_alg.extend_from_slice(&tlv(0x06, &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07]));
        let mut pub_bytes = vec![0x00, 0x04];
        pub_bytes.extend(std::iter::repeat(tag).take(64));
        tlv(0x30, &[tlv(0x30, &spki_alg), tlv(0x03, &pub_bytes)].concat())
    };
    let mk_cert = |serial: u8, subj: &str, iss: &str, sig_alg: &[u8], key_tag: u8, is_ca: bool| {
        let validity = tlv(
            0x30,
            &[tlv(0x17, b"200101000000Z"), tlv(0x17, b"400101000000Z")].concat(),
        );
        let mut tbs = Vec::new();
        tbs.extend_from_slice(&tlv(0xA0, &tlv(0x02, &[0x02])));
        tbs.extend_from_slice(&tlv(0x02, &[serial]));
        tbs.extend_from_slice(sig_alg);
        tbs.extend_from_slice(&mk_dn(iss));
        tbs.extend_from_slice(&validity);
        tbs.extend_from_slice(&mk_dn(subj));
        tbs.extend_from_slice(&spki_p256(key_tag));
        if is_ca {
            let mut bc = tlv(0x06, &[0x55, 0x1D, 0x13]);
            bc.extend_from_slice(&tlv(0x01, &[0xFF]));
            bc.extend_from_slice(&tlv(0x04, &tlv(0x30, &tlv(0x01, &[0xFF]))));
            tbs.extend_from_slice(&tlv(0xA3, &tlv(0x30, &tlv(0x30, &bc))));
        }
        tlv(
            0x30,
            &[tlv(0x30, &tbs), sig_alg.to_vec(), tlv(0x03, &[0x00, 0x01])].concat(),
        )
    };

    // Leaf (strong P-256 key, SHA-256 sig) issued by a self-issued rollover CA
    // (same Subject and Issuer DN "RolloverCA", strong P-256 key, but signed with SHA-1
    // by a prior CA key — NOT cryptographically self-signed).
    let leaf = mk_cert(1, "RolloverLeaf", "RolloverCA", &alg_ecdsa_sha256, 0x11, false);
    let rollover_ca = mk_cert(2, "RolloverCA", "RolloverCA", &alg_ecdsa_sha1, 0x22, true);
    let old_root = mk_cert(3, "RolloverCA", "RolloverCA", &alg_ecdsa_sha256, 0x33, true);

    unsafe {
        let leaf_ctx = CertCreateCertificateContext(X509_ASN_ENCODING, leaf.as_ptr(), leaf.len() as u32);
        let add_st = CertOpenStore(
            super::store::CERT_STORE_PROV_MEMORY as *const u8,
            0,
            0,
            0,
            std::ptr::null(),
        );
        assert_eq!(
            CertAddEncodedCertificateToStore(
                add_st,
                X509_ASN_ENCODING,
                rollover_ca.as_ptr(),
                rollover_ca.len() as u32,
                4,
                std::ptr::null_mut(),
            ),
            TRUE
        );
        assert_eq!(
            CertAddEncodedCertificateToStore(
                add_st,
                X509_ASN_ENCODING,
                old_root.as_ptr(),
                old_root.len() as u32,
                4,
                std::ptr::null_mut(),
            ),
            TRUE
        );

        let oid_os_current = b"1.3.6.1.4.1.311.72.1.2\0";
        let mut ss_para = [0u8; 0x10];
        std::ptr::write_unaligned(ss_para.as_mut_ptr() as *mut u32, 0x10u32);
        std::ptr::write_unaligned(ss_para.as_mut_ptr().add(4) as *mut u32, 2u32); // OID choice
        std::ptr::write_unaligned(ss_para.as_mut_ptr().add(8) as *mut *const u8, oid_os_current.as_ptr());

        let mut cp = [0u8; 0x60];
        std::ptr::write_unaligned(cp.as_mut_ptr() as *mut u32, 0x60u32);
        std::ptr::write_unaligned(cp.as_mut_ptr().add(0x50) as *mut *const u8, ss_para.as_ptr());

        let mut ch: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                std::ptr::null_mut(),
                leaf_ctx,
                std::ptr::null(),
                add_st,
                cp.as_ptr() as *const c_void,
                0,
                std::ptr::null_mut(),
                &mut ch,
            ),
            TRUE
        );
        let ts = std::ptr::read_unaligned((ch as *const u8).add(4) as *const u32);
        assert_ne!(
            ts & 0x0010_0000, // CERT_TRUST_HAS_WEAK_SIGNATURE
            0,
            "self-issued rollover CA signed with SHA-1 must trigger CERT_TRUST_HAS_WEAK_SIGNATURE"
        );
        CertFreeCertificateChain(ch);
        CertCloseStore(add_st, 0);
        CertFreeCertificateContext(leaf_ctx);
    }
}

#[test]
fn cert_archived_prop_skips_enumeration_but_allows_explicit_find_and_enum_archived_flag() {
    use super::store::{
        CERT_ARCHIVED_PROP_ID, CERT_FIND_ANY, CERT_FIND_EXISTING, CERT_STORE_ENUM_ARCHIVED_FLAG,
        CERT_STORE_PROV_MEMORY,
    };

    unsafe {
        let st = CertOpenStore(CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, std::ptr::null());
        assert!(!st.is_null());
        let mut c1: *mut c_void = std::ptr::null_mut();
        let mut c2: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertAddEncodedCertificateToStore(
                st,
                X509_ASN_ENCODING,
                crate::misc::secur32::tests::TEST_CA_DER.as_ptr(),
                crate::misc::secur32::tests::TEST_CA_DER.len() as u32,
                CERT_STORE_ADD_NEW,
                &mut c1,
            ),
            TRUE
        );
        assert_eq!(
            CertAddEncodedCertificateToStore(
                st,
                X509_ASN_ENCODING,
                crate::misc::secur32::tests::TEST_LEAF_DER.as_ptr(),
                crate::misc::secur32::tests::TEST_LEAF_DER.len() as u32,
                CERT_STORE_ADD_NEW,
                &mut c2,
            ),
            TRUE
        );

        // Archive c1 via empty CRYPT_DATA_BLOB on CERT_ARCHIVED_PROP_ID (19).
        let empty_blob = CryptDataBlob {
            cb_data: 0,
            pb_data: std::ptr::null(),
        };
        assert_eq!(
            CertSetCertificateContextProperty(
                c1,
                CERT_ARCHIVED_PROP_ID,
                0,
                &empty_blob as *const _ as *const c_void,
            ),
            TRUE
        );

        // Ordinary CertEnumCertificatesInStore MUST skip archived c1 and yield only c2.
        let mut enum_seen = Vec::new();
        let mut cur = CertEnumCertificatesInStore(st, std::ptr::null_mut());
        while !cur.is_null() {
            enum_seen.push(cur);
            cur = CertEnumCertificatesInStore(st, cur);
        }
        assert_eq!(enum_seen, vec![c2], "archived cert must be skipped during ordinary enumeration");

        // CERT_FIND_ANY without CERT_STORE_ENUM_ARCHIVED_FLAG also skips archived c1.
        let any_hit = CertFindCertificateInStore(
            st,
            X509_ASN_ENCODING,
            0,
            CERT_FIND_ANY,
            std::ptr::null(),
            std::ptr::null_mut(),
        );
        assert_eq!(any_hit, c2);
        let any_next = CertFindCertificateInStore(
            st,
            X509_ASN_ENCODING,
            0,
            CERT_FIND_ANY,
            std::ptr::null(),
            any_hit,
        );
        assert!(any_next.is_null());

        // Explicit search (CERT_FIND_EXISTING) MUST still find archived c1.
        let explicit_hit = CertFindCertificateInStore(
            st,
            X509_ASN_ENCODING,
            0,
            CERT_FIND_EXISTING,
            c1,
            std::ptr::null_mut(),
        );
        assert_eq!(explicit_hit, c1, "archived cert must remain discoverable via explicit search");
        CertFreeCertificateContext(explicit_hit);

        // Store opened with CERT_STORE_ENUM_ARCHIVED_FLAG MUST include archived certificates.
        let st_arch = CertOpenStore(
            CERT_STORE_PROV_MEMORY as *const u8,
            0,
            0,
            CERT_STORE_ENUM_ARCHIVED_FLAG,
            std::ptr::null(),
        );
        let mut copied_c1: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertAddCertificateContextToStore(st_arch, c1, CERT_STORE_ADD_NEW, &mut copied_c1),
            TRUE
        );
        let first_arch = CertEnumCertificatesInStore(st_arch, std::ptr::null_mut());
        assert_eq!(
            first_arch, copied_c1,
            "CERT_STORE_ENUM_ARCHIVED_FLAG must expose archived certs during enumeration"
        );
        CertFreeCertificateContext(first_arch);
        CertFreeCertificateContext(copied_c1);
        CertCloseStore(st_arch, 0);

        // Removing CERT_ARCHIVED_PROP_ID makes c1 visible in enumeration again.
        assert_eq!(
            CertSetCertificateContextProperty(c1, CERT_ARCHIVED_PROP_ID, 0, std::ptr::null()),
            TRUE
        );
        let mut unarchived_seen = Vec::new();
        let mut cur2 = CertEnumCertificatesInStore(st, std::ptr::null_mut());
        while !cur2.is_null() {
            unarchived_seen.push(cur2);
            cur2 = CertEnumCertificatesInStore(st, cur2);
        }
        assert_eq!(unarchived_seen, vec![c1, c2]);

        CertFreeCertificateContext(c2);
        CertFreeCertificateContext(c1);
        CertCloseStore(st, 0);
    }
}

#[test]
fn ssl_policy_retains_tls_role_checks_when_ignoring_hostname() {
    use super::chain::{
        apple_trust::{evaluate_sec_trust, SecTrustPolicyMode},
        CERT_CHAIN_POLICY_SSL, CERT_E_WRONG_USAGE,
    };
    use super::store::CERT_STORE_PROV_MEMORY;
    use crate::net_tls::{SECURITY_FLAG_IGNORE_CERT_CN_INVALID, SECURITY_FLAG_IGNORE_UNKNOWN_CA};

    // Deterministic P-256 CA + 365-day serverAuth leaf + 365-day clientAuth leaf
    // (valid 2026-01-01..2026-12-31, meeting Apple's 825-day TLS server lifetime policy).
    const ROLE_CA_DER: &[u8] = &[
        0x30, 0x82, 0x01, 0x7B, 0x30, 0x82, 0x01, 0x20, 0xA0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x14, 0x33,
        0xAB, 0x7B, 0x8B, 0xB8, 0x58, 0x40, 0x39, 0x12, 0x75, 0x23, 0x45, 0x0F, 0xF5, 0x5B, 0xA0, 0xC7,
        0xB3, 0xEC, 0xE8, 0x30, 0x0A, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02, 0x30,
        0x1B, 0x31, 0x19, 0x30, 0x17, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x10, 0x53, 0x53, 0x4C, 0x20,
        0x52, 0x6F, 0x6C, 0x65, 0x20, 0x54, 0x65, 0x73, 0x74, 0x20, 0x43, 0x41, 0x30, 0x1E, 0x17, 0x0D,
        0x32, 0x36, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5A, 0x17, 0x0D, 0x33,
        0x36, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5A, 0x30, 0x1B, 0x31, 0x19,
        0x30, 0x17, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x10, 0x53, 0x53, 0x4C, 0x20, 0x52, 0x6F, 0x6C,
        0x65, 0x20, 0x54, 0x65, 0x73, 0x74, 0x20, 0x43, 0x41, 0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2A,
        0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07,
        0x03, 0x42, 0x00, 0x04, 0xF2, 0x81, 0xF9, 0xEF, 0xDE, 0x36, 0xEB, 0x4D, 0xD7, 0x27, 0x59, 0x07,
        0xD8, 0xF5, 0x52, 0x35, 0x83, 0xCE, 0x01, 0x47, 0xED, 0xD6, 0x12, 0x96, 0x46, 0xDB, 0x00, 0x33,
        0x03, 0x1A, 0x41, 0x1A, 0x37, 0xFA, 0x1B, 0xF3, 0x3C, 0x16, 0x18, 0x1D, 0xE6, 0x01, 0xAB, 0xA9,
        0xA5, 0x8C, 0x66, 0xE1, 0xB9, 0x80, 0xC2, 0x38, 0x6E, 0x67, 0xAC, 0xAE, 0xA9, 0x9A, 0x4E, 0xEE,
        0x1A, 0x4E, 0x18, 0x1A, 0xA3, 0x42, 0x30, 0x40, 0x30, 0x0F, 0x06, 0x03, 0x55, 0x1D, 0x13, 0x01,
        0x01, 0xFF, 0x04, 0x05, 0x30, 0x03, 0x01, 0x01, 0xFF, 0x30, 0x0E, 0x06, 0x03, 0x55, 0x1D, 0x0F,
        0x01, 0x01, 0xFF, 0x04, 0x04, 0x03, 0x02, 0x01, 0x06, 0x30, 0x1D, 0x06, 0x03, 0x55, 0x1D, 0x0E,
        0x04, 0x16, 0x04, 0x14, 0xFC, 0x81, 0x45, 0x47, 0xDC, 0x9A, 0xA6, 0x41, 0x76, 0xCF, 0xE2, 0xC6,
        0xA4, 0x6F, 0x98, 0x52, 0xDD, 0xC4, 0xE6, 0x3A, 0x30, 0x0A, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE,
        0x3D, 0x04, 0x03, 0x02, 0x03, 0x49, 0x00, 0x30, 0x46, 0x02, 0x21, 0x00, 0xFF, 0x9F, 0xB3, 0xBB,
        0xD0, 0x92, 0x0D, 0x23, 0xCC, 0x14, 0x82, 0xBF, 0xC3, 0xFF, 0xBE, 0x08, 0x32, 0x71, 0x1D, 0xCD,
        0x01, 0x21, 0xEF, 0xCD, 0xFA, 0x73, 0x51, 0xBB, 0x6C, 0xC2, 0xAE, 0xF1, 0x02, 0x21, 0x00, 0xF1,
        0x54, 0xC6, 0xBE, 0xB6, 0xE8, 0x17, 0xE8, 0xE5, 0xBB, 0xD6, 0x10, 0x56, 0x57, 0x68, 0x2A, 0xD6,
        0x06, 0x66, 0x0B, 0x69, 0x6F, 0xC1, 0xD9, 0x56, 0x2A, 0x51, 0x76, 0xD2, 0xC5, 0xD0, 0x8A,
    ];
    const ROLE_SRV_DER: &[u8] = &[
        0x30, 0x82, 0x01, 0xCB, 0x30, 0x82, 0x01, 0x70, 0xA0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x14, 0x29,
        0x9F, 0x84, 0xBE, 0x85, 0xA3, 0x97, 0xD2, 0x6E, 0xF8, 0x38, 0xED, 0x29, 0x4F, 0x07, 0x51, 0x8F,
        0x2A, 0x1A, 0x33, 0x30, 0x0A, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02, 0x30,
        0x1B, 0x31, 0x19, 0x30, 0x17, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x10, 0x53, 0x53, 0x4C, 0x20,
        0x52, 0x6F, 0x6C, 0x65, 0x20, 0x54, 0x65, 0x73, 0x74, 0x20, 0x43, 0x41, 0x30, 0x1E, 0x17, 0x0D,
        0x32, 0x36, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5A, 0x17, 0x0D, 0x32,
        0x36, 0x31, 0x32, 0x33, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5A, 0x30, 0x1A, 0x31, 0x18,
        0x30, 0x16, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x0F, 0x73, 0x72, 0x76, 0x2E, 0x65, 0x78, 0x61,
        0x6D, 0x70, 0x6C, 0x65, 0x2E, 0x63, 0x6F, 0x6D, 0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2A, 0x86,
        0x48, 0xCE, 0x3D, 0x02, 0x01, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07, 0x03,
        0x42, 0x00, 0x04, 0xDC, 0x8C, 0x7E, 0x4F, 0xC5, 0xA6, 0x08, 0x97, 0xC8, 0x8F, 0x06, 0x9E, 0x52,
        0x87, 0xB3, 0xF9, 0x50, 0x5F, 0x1A, 0x25, 0x31, 0xF0, 0xE0, 0x08, 0x24, 0xF0, 0xD0, 0x2F, 0x7D,
        0x3B, 0xC8, 0xB1, 0x9F, 0x5A, 0xF2, 0xC7, 0x5D, 0x4B, 0x6A, 0x1E, 0x10, 0xA0, 0x0B, 0xB5, 0xAE,
        0x6F, 0x47, 0x75, 0x3F, 0x58, 0x8C, 0x04, 0x8D, 0xB1, 0x6A, 0x48, 0x3B, 0x2C, 0x73, 0xF4, 0xAE,
        0x62, 0x8A, 0xD6, 0xA3, 0x81, 0x92, 0x30, 0x81, 0x8F, 0x30, 0x0C, 0x06, 0x03, 0x55, 0x1D, 0x13,
        0x01, 0x01, 0xFF, 0x04, 0x02, 0x30, 0x00, 0x30, 0x0E, 0x06, 0x03, 0x55, 0x1D, 0x0F, 0x01, 0x01,
        0xFF, 0x04, 0x04, 0x03, 0x02, 0x07, 0x80, 0x30, 0x13, 0x06, 0x03, 0x55, 0x1D, 0x25, 0x04, 0x0C,
        0x30, 0x0A, 0x06, 0x08, 0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01, 0x30, 0x1A, 0x06, 0x03,
        0x55, 0x1D, 0x11, 0x04, 0x13, 0x30, 0x11, 0x82, 0x0F, 0x73, 0x72, 0x76, 0x2E, 0x65, 0x78, 0x61,
        0x6D, 0x70, 0x6C, 0x65, 0x2E, 0x63, 0x6F, 0x6D, 0x30, 0x1D, 0x06, 0x03, 0x55, 0x1D, 0x0E, 0x04,
        0x16, 0x04, 0x14, 0x1D, 0xB9, 0x37, 0x27, 0xB7, 0x1C, 0x0A, 0xD9, 0xFC, 0x55, 0xE8, 0x2B, 0x7A,
        0xF0, 0x3E, 0x59, 0x6F, 0x7A, 0xD9, 0x93, 0x30, 0x1F, 0x06, 0x03, 0x55, 0x1D, 0x23, 0x04, 0x18,
        0x30, 0x16, 0x80, 0x14, 0xFC, 0x81, 0x45, 0x47, 0xDC, 0x9A, 0xA6, 0x41, 0x76, 0xCF, 0xE2, 0xC6,
        0xA4, 0x6F, 0x98, 0x52, 0xDD, 0xC4, 0xE6, 0x3A, 0x30, 0x0A, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE,
        0x3D, 0x04, 0x03, 0x02, 0x03, 0x49, 0x00, 0x30, 0x46, 0x02, 0x21, 0x00, 0xA1, 0x99, 0x5B, 0xA5,
        0xDA, 0xCB, 0xF4, 0x4D, 0xB2, 0xAE, 0xF5, 0x21, 0x3A, 0x83, 0x48, 0xDC, 0x00, 0x5A, 0xC9, 0xC3,
        0x70, 0x53, 0x9D, 0xF1, 0xAF, 0xE4, 0xD4, 0xA9, 0x05, 0xE4, 0x2E, 0x96, 0x02, 0x21, 0x00, 0xEB,
        0x5A, 0x03, 0xB3, 0xC8, 0x82, 0xF9, 0x94, 0x5C, 0x60, 0x48, 0x4F, 0x3C, 0xEE, 0x51, 0x6A, 0xF9,
        0xC2, 0x59, 0xEB, 0xAA, 0x94, 0x11, 0x24, 0x19, 0x74, 0xB8, 0x4E, 0x3B, 0x6C, 0x54, 0xDF,
    ];
    const ROLE_CLI_DER: &[u8] = &[
        0x30, 0x82, 0x01, 0xC9, 0x30, 0x82, 0x01, 0x70, 0xA0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x14, 0x29,
        0x9F, 0x84, 0xBE, 0x85, 0xA3, 0x97, 0xD2, 0x6E, 0xF8, 0x38, 0xED, 0x29, 0x4F, 0x07, 0x51, 0x8F,
        0x2A, 0x1A, 0x34, 0x30, 0x0A, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02, 0x30,
        0x1B, 0x31, 0x19, 0x30, 0x17, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x10, 0x53, 0x53, 0x4C, 0x20,
        0x52, 0x6F, 0x6C, 0x65, 0x20, 0x54, 0x65, 0x73, 0x74, 0x20, 0x43, 0x41, 0x30, 0x1E, 0x17, 0x0D,
        0x32, 0x36, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5A, 0x17, 0x0D, 0x32,
        0x36, 0x31, 0x32, 0x33, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5A, 0x30, 0x1A, 0x31, 0x18,
        0x30, 0x16, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x0F, 0x63, 0x6C, 0x69, 0x2E, 0x65, 0x78, 0x61,
        0x6D, 0x70, 0x6C, 0x65, 0x2E, 0x63, 0x6F, 0x6D, 0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2A, 0x86,
        0x48, 0xCE, 0x3D, 0x02, 0x01, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07, 0x03,
        0x42, 0x00, 0x04, 0xA3, 0x69, 0xEE, 0x14, 0xF7, 0x65, 0x31, 0x18, 0x99, 0x55, 0x3B, 0x00, 0x18,
        0xF2, 0xE4, 0x5D, 0x47, 0xCA, 0x84, 0xF5, 0x6D, 0x24, 0xA3, 0x1C, 0x83, 0x62, 0xF8, 0x59, 0x66,
        0x0D, 0x77, 0xE3, 0x49, 0x7F, 0xFB, 0xC1, 0x7E, 0xA3, 0x44, 0xE7, 0x36, 0xBD, 0xBC, 0x24, 0x4B,
        0x31, 0x5F, 0xAF, 0x03, 0x55, 0x1F, 0x0C, 0x07, 0xDA, 0xDB, 0x01, 0x7B, 0xD2, 0x34, 0x6E, 0xC4,
        0x7F, 0xFE, 0xAF, 0xA3, 0x81, 0x92, 0x30, 0x81, 0x8F, 0x30, 0x0C, 0x06, 0x03, 0x55, 0x1D, 0x13,
        0x01, 0x01, 0xFF, 0x04, 0x02, 0x30, 0x00, 0x30, 0x0E, 0x06, 0x03, 0x55, 0x1D, 0x0F, 0x01, 0x01,
        0xFF, 0x04, 0x04, 0x03, 0x02, 0x07, 0x80, 0x30, 0x13, 0x06, 0x03, 0x55, 0x1D, 0x25, 0x04, 0x0C,
        0x30, 0x0A, 0x06, 0x08, 0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x02, 0x30, 0x1A, 0x06, 0x03,
        0x55, 0x1D, 0x11, 0x04, 0x13, 0x30, 0x11, 0x82, 0x0F, 0x63, 0x6C, 0x69, 0x2E, 0x65, 0x78, 0x61,
        0x6D, 0x70, 0x6C, 0x65, 0x2E, 0x63, 0x6F, 0x6D, 0x30, 0x1D, 0x06, 0x03, 0x55, 0x1D, 0x0E, 0x04,
        0x16, 0x04, 0x14, 0x78, 0x97, 0x7F, 0x52, 0x36, 0x43, 0x6D, 0xF7, 0x86, 0x8B, 0x91, 0xDA, 0xFC,
        0xBA, 0x00, 0x1D, 0xDD, 0x5F, 0x56, 0x30, 0x30, 0x1F, 0x06, 0x03, 0x55, 0x1D, 0x23, 0x04, 0x18,
        0x30, 0x16, 0x80, 0x14, 0xFC, 0x81, 0x45, 0x47, 0xDC, 0x9A, 0xA6, 0x41, 0x76, 0xCF, 0xE2, 0xC6,
        0xA4, 0x6F, 0x98, 0x52, 0xDD, 0xC4, 0xE6, 0x3A, 0x30, 0x0A, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE,
        0x3D, 0x04, 0x03, 0x02, 0x03, 0x47, 0x00, 0x30, 0x44, 0x02, 0x20, 0x5A, 0x8D, 0x22, 0xE2, 0x24,
        0x67, 0x31, 0x1F, 0x35, 0x8D, 0x72, 0x3E, 0x1F, 0x03, 0xF4, 0x30, 0x73, 0x31, 0x42, 0x57, 0x64,
        0x63, 0x2B, 0x91, 0x54, 0x4F, 0x9B, 0x91, 0x1A, 0x59, 0x84, 0x55, 0x02, 0x20, 0x4C, 0xD7, 0xCB,
        0x31, 0xFE, 0x66, 0xC3, 0x20, 0xFA, 0x42, 0x0F, 0xC0, 0xD9, 0x89, 0x1A, 0xBA, 0x4A, 0x8D, 0x1A,
        0x17, 0xAC, 0x37, 0x09, 0x12, 0x1C, 0xF2, 0x32, 0xFA, 0xD5, 0x58, 0x3F, 0x7A,
    ];
    // Deterministic verification time: 2026-06-01 00:00:00 UTC
    const VERIFY_UNIX: u64 = 1_780_272_000;
    let verify_ft: u64 = (VERIFY_UNIX + 11_644_473_600) * 10_000_000;
    let verify_ft_le = [verify_ft as u32, (verify_ft >> 32) as u32];

    // 1. Direct Apple SecTrust policy mode check:
    //    `ROLE_CLI_DER` has only `id-kp-clientAuth` EKU, `ROLE_SRV_DER` has only `id-kp-serverAuth` EKU.
    //    `SecPolicyCreateSSL(true, NULL)` (`SslServer(None)`) MUST accept `ROLE_SRV_DER` and reject
    //    `ROLE_CLI_DER` even though hostname matching is omitted; `SslClient` does the inverse.
    let client_chain = vec![ROLE_CLI_DER.to_vec()];
    let server_chain = vec![ROLE_SRV_DER.to_vec()];
    let anchors = vec![ROLE_CA_DER.to_vec()];
    assert_eq!(
        evaluate_sec_trust(
            &client_chain,
            Some(&anchors),
            &[],
            SecTrustPolicyMode::BasicX509,
            Some(VERIFY_UNIX as f64),
        ),
        Some(true)
    );
    assert_eq!(
        evaluate_sec_trust(
            &client_chain,
            Some(&anchors),
            &[],
            SecTrustPolicyMode::SslClient,
            Some(VERIFY_UNIX as f64),
        ),
        Some(true)
    );
    assert_eq!(
        evaluate_sec_trust(
            &client_chain,
            Some(&anchors),
            &[],
            SecTrustPolicyMode::SslServer(None),
            Some(VERIFY_UNIX as f64),
        ),
        Some(false),
        "SecPolicyCreateSSL(true, NULL) must reject a clientAuth-only cert even when skipping hostname matching"
    );
    assert_eq!(
        evaluate_sec_trust(
            &server_chain,
            Some(&anchors),
            &[],
            SecTrustPolicyMode::SslServer(None),
            Some(VERIFY_UNIX as f64),
        ),
        Some(true),
        "SecPolicyCreateSSL(true, NULL) must accept a valid serverAuth cert without hostname"
    );
    assert_eq!(
        evaluate_sec_trust(
            &server_chain,
            Some(&anchors),
            &[],
            SecTrustPolicyMode::SslClient,
            Some(VERIFY_UNIX as f64),
        ),
        Some(false),
        "SecPolicyCreateSSL(false, NULL) must reject a serverAuth-only cert"
    );

    // 2. End-to-end CertVerifyCertificateChainPolicy(CERT_CHAIN_POLICY_SSL):
    //    - AUTHTYPE_SERVER + SECURITY_FLAG_IGNORE_CERT_CN_INVALID on clientAuth-only cert MUST fail
    //      with CERT_E_WRONG_USAGE (both with trusted root AND with IGNORE_UNKNOWN_CA).
    //    - AUTHTYPE_SERVER + SECURITY_FLAG_IGNORE_CERT_CN_INVALID on serverAuth cert with wrong hostname succeeds.
    //    - AUTHTYPE_CLIENT on serverAuth-only cert MUST fail with CERT_E_WRONG_USAGE.
    unsafe {
        let root_st = CertOpenStore(CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, std::ptr::null());
        assert_eq!(
            CertAddEncodedCertificateToStore(
                root_st,
                X509_ASN_ENCODING,
                ROLE_CA_DER.as_ptr(),
                ROLE_CA_DER.len() as u32,
                4,
                std::ptr::null_mut(),
            ),
            TRUE
        );
        let mut eng_cfg = [0u8; 0x58];
        std::ptr::write_unaligned(eng_cfg.as_mut_ptr() as *mut u32, eng_cfg.len() as u32);
        std::ptr::write_unaligned(eng_cfg.as_mut_ptr().add(0x40) as *mut *mut c_void, root_st);
        let mut eng: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertCreateCertificateChainEngine(eng_cfg.as_ptr() as *const c_void, &mut eng),
            TRUE
        );

        let verify_ssl = |cert_der: &[u8], engine: *mut c_void, auth_type: u32, host: &str, fdw_checks: u32| -> u32 {
            let ctx = CertCreateCertificateContext(
                X509_ASN_ENCODING,
                cert_der.as_ptr(),
                cert_der.len() as u32,
            );
            assert!(!ctx.is_null());
            let mut ch: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                CertGetCertificateChain(
                    engine,
                    ctx,
                    verify_ft_le.as_ptr() as *const c_void,
                    std::ptr::null_mut(),
                    std::ptr::null(),
                    0,
                    std::ptr::null_mut(),
                    &mut ch,
                ),
                TRUE
            );
            let host_w = crate::strings::to_wide_z(host);
            #[repr(C)]
            struct SslExtra {
                cb_size: u32,
                dw_auth_type: u32,
                fdw_checks: u32,
                _pad: u32,
                pwsz_server_name: *const u16,
            }
            #[repr(C)]
            struct PolicyPara {
                cb_size: u32,
                dw_flags: u32,
                pv_extra: *const c_void,
            }
            #[repr(C)]
            struct PolicyStatus {
                cb_size: u32,
                dw_error: u32,
                l_chain: i32,
                l_elem: i32,
                pv_extra: *mut c_void,
            }
            let extra = SslExtra {
                cb_size: std::mem::size_of::<SslExtra>() as u32,
                dw_auth_type: auth_type,
                fdw_checks,
                _pad: 0,
                pwsz_server_name: host_w.as_ptr(),
            };
            let para = PolicyPara {
                cb_size: std::mem::size_of::<PolicyPara>() as u32,
                dw_flags: 0,
                pv_extra: &extra as *const _ as *const c_void,
            };
            let mut status = PolicyStatus {
                cb_size: std::mem::size_of::<PolicyStatus>() as u32,
                dw_error: 0xDEAD_BEEF,
                l_chain: -1,
                l_elem: -1,
                pv_extra: std::ptr::null_mut(),
            };
            assert_eq!(
                CertVerifyCertificateChainPolicy(
                    CERT_CHAIN_POLICY_SSL as *const u8,
                    ch,
                    &para as *const _ as *const c_void,
                    &mut status as *mut _ as *mut c_void,
                ),
                TRUE
            );
            CertFreeCertificateChain(ch);
            CertFreeCertificateContext(ctx);
            status.dw_error
        };

        // AUTHTYPE_SERVER (2) + ignore-CN on clientAuth-only cert must fail with CERT_E_WRONG_USAGE!
        assert_eq!(
            verify_ssl(
                ROLE_CLI_DER,
                eng,
                2,
                "wrong.example.org",
                SECURITY_FLAG_IGNORE_CERT_CN_INVALID,
            ),
            CERT_E_WRONG_USAGE
        );
        // Even with IGNORE_UNKNOWN_CA + IGNORE_CERT_CN_INVALID, wrong TLS role EKU must still fail!
        assert_eq!(
            verify_ssl(
                ROLE_CLI_DER,
                std::ptr::null_mut(),
                2,
                "wrong.example.org",
                SECURITY_FLAG_IGNORE_CERT_CN_INVALID | SECURITY_FLAG_IGNORE_UNKNOWN_CA,
            ),
            CERT_E_WRONG_USAGE
        );
        // AUTHTYPE_SERVER (2) + ignore-CN on valid serverAuth cert succeeds despite mismatched host.
        assert_eq!(
            verify_ssl(
                ROLE_SRV_DER,
                eng,
                2,
                "wrong.example.org",
                SECURITY_FLAG_IGNORE_CERT_CN_INVALID,
            ),
            0
        );
        // AUTHTYPE_CLIENT (1) on serverAuth-only cert must fail with CERT_E_WRONG_USAGE!
        assert_eq!(
            verify_ssl(ROLE_SRV_DER, eng, 1, "", 0),
            CERT_E_WRONG_USAGE
        );
        // AUTHTYPE_CLIENT (1) on valid clientAuth cert succeeds!
        assert_eq!(verify_ssl(ROLE_CLI_DER, eng, 1, "", 0), 0);

        CertFreeCertificateChainEngine(eng);
        CertCloseStore(root_st, 0);
    }
}

#[test]
fn cert_set_key_prov_handle_stores_opaque_handle_without_deref_and_ber_cms_decodes() {
    use super::pkcs::{CMSG_CONTENT_PARAM, CMSG_DATA, CMSG_TYPE_PARAM};
    use super::store::{
        CertKeyContext, CERT_KEY_CONTEXT_PROP_ID, CERT_KEY_PROV_HANDLE_PROP_ID,
        CERT_NCRYPT_KEY_HANDLE_PROP_ID, CERT_NCRYPT_KEY_HANDLE_TRANSFER_PROP_ID,
    };

    unsafe {
        // 1. Passing an unmapped opaque integer handle (like CryptAcquireContextA's 0xC000_0001)
        //    directly as pvData for CERT_KEY_PROV_HANDLE_PROP_ID / CERT_NCRYPT_KEY_HANDLE_PROP_ID
        //    must store the handle value WITHOUT dereferencing pvData, and update CERT_KEY_CONTEXT_PROP_ID.
        let cert = CertCreateCertificateContext(
            X509_ASN_ENCODING,
            crate::misc::secur32::tests::TEST_LEAF_DER.as_ptr(),
            crate::misc::secur32::tests::TEST_LEAF_DER.len() as u32,
        );
        assert!(!cert.is_null());

        let fake_hprov: usize = 0xC000_0001;
        assert_eq!(
            CertSetCertificateContextProperty(
                cert,
                CERT_KEY_PROV_HANDLE_PROP_ID,
                0,
                fake_hprov as *const c_void,
            ),
            TRUE
        );
        let mut got_hprov: usize = 0;
        let mut cb = std::mem::size_of::<usize>() as u32;
        assert_eq!(
            CertGetCertificateContextProperty(
                cert,
                CERT_KEY_PROV_HANDLE_PROP_ID,
                &mut got_hprov as *mut _ as *mut c_void,
                &mut cb,
            ),
            TRUE
        );
        assert_eq!(got_hprov, fake_hprov);
        let mut kc = CertKeyContext {
            cb_size: 0,
            h_crypt_prov: 0,
            dw_key_spec: 99,
        };
        let mut kc_cb = std::mem::size_of::<CertKeyContext>() as u32;
        assert_eq!(
            CertGetCertificateContextProperty(
                cert,
                CERT_KEY_CONTEXT_PROP_ID,
                &mut kc as *mut _ as *mut c_void,
                &mut kc_cb,
            ),
            TRUE
        );
        assert_eq!(kc.h_crypt_prov, fake_hprov);

        let fake_ncrypt: usize = 0xC000_0042;
        assert_eq!(
            CertSetCertificateContextProperty(
                cert,
                CERT_NCRYPT_KEY_HANDLE_PROP_ID,
                0,
                fake_ncrypt as *const c_void,
            ),
            TRUE
        );
        let mut got_ncrypt: usize = 0;
        cb = std::mem::size_of::<usize>() as u32;
        assert_eq!(
            CertGetCertificateContextProperty(
                cert,
                CERT_NCRYPT_KEY_HANDLE_PROP_ID,
                &mut got_ncrypt as *mut _ as *mut c_void,
                &mut cb,
            ),
            TRUE
        );
        assert_eq!(got_ncrypt, fake_ncrypt);
        kc_cb = std::mem::size_of::<CertKeyContext>() as u32;
        assert_eq!(
            CertGetCertificateContextProperty(
                cert,
                CERT_KEY_CONTEXT_PROP_ID,
                &mut kc as *mut _ as *mut c_void,
                &mut kc_cb,
            ),
            TRUE
        );
        assert_eq!(kc.h_crypt_prov, fake_ncrypt);
        assert_eq!(kc.dw_key_spec, 0xFFFF_FFFF); // CERT_NCRYPT_KEY_SPEC

        // CERT_NCRYPT_KEY_HANDLE_TRANSFER_PROP_ID also stores without dereferencing.
        let fake_ncrypt2: usize = 0xC000_0099;
        assert_eq!(
            CertSetCertificateContextProperty(
                cert,
                CERT_NCRYPT_KEY_HANDLE_TRANSFER_PROP_ID,
                0,
                fake_ncrypt2 as *const c_void,
            ),
            TRUE
        );
        got_ncrypt = 0;
        cb = std::mem::size_of::<usize>() as u32;
        assert_eq!(
            CertGetCertificateContextProperty(
                cert,
                CERT_NCRYPT_KEY_HANDLE_PROP_ID,
                &mut got_ncrypt as *mut _ as *mut c_void,
                &mut cb,
            ),
            TRUE
        );
        assert_eq!(got_ncrypt, fake_ncrypt2);
        CertFreeCertificateContext(cert);

        // 2. Indefinite-length BER streaming ContentInfo (DATA with constructed chunked OCTET STRING "abc"):
        //    SEQUENCE (indef) { OID 1.2.840.113549.1.7.1, [0] (indef) { 0x24 (indef) { "ab", "c" } } }
        let ber_data_msg: &[u8] = &[
            0x30, 0x80, // SEQUENCE indefinite
            0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x01, // id-data
            0xA0, 0x80, // [0] EXPLICIT indefinite
            0x24, 0x80, // constructed OCTET STRING indefinite
            0x04, 0x02, b'a', b'b', // chunk 1: "ab"
            0x04, 0x01, b'c', // chunk 2: "c"
            0x00, 0x00, // EOC constructed OCTET STRING
            0x00, 0x00, // EOC [0]
            0x00, 0x00, // EOC SEQUENCE
        ];
        let hmsg = CryptMsgOpenToDecode(
            X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        assert!(!hmsg.is_null());
        // Feed in two streaming chunks, finalizing on the second chunk.
        assert_eq!(CryptMsgUpdate(hmsg, ber_data_msg.as_ptr(), 15, FALSE), TRUE);
        assert_eq!(
            CryptMsgUpdate(
                hmsg,
                ber_data_msg.as_ptr().add(15),
                (ber_data_msg.len() - 15) as u32,
                TRUE,
            ),
            TRUE
        );
        let mut msg_type = 0u32;
        let mut mt_len = 4u32;
        assert_eq!(
            CryptMsgGetParam(
                hmsg,
                CMSG_TYPE_PARAM,
                0,
                &mut msg_type as *mut _ as *mut c_void,
                &mut mt_len,
            ),
            TRUE
        );
        assert_eq!(msg_type, CMSG_DATA);
        let mut out_buf = [0u8; 16];
        let mut out_len = out_buf.len() as u32;
        assert_eq!(
            CryptMsgGetParam(
                hmsg,
                CMSG_CONTENT_PARAM,
                0,
                out_buf.as_mut_ptr() as *mut c_void,
                &mut out_len,
            ),
            TRUE
        );
        assert_eq!(&out_buf[..out_len as usize], b"abc");
        assert_eq!(CryptMsgClose(hmsg), TRUE);

        // 3. Indefinite-length BER SignedData wrapper around a genuinely signed DER message verifies cleanly!
        let orig = self::test_vectors::PKCS7_SIGNED_DER;
        let (ci, _) = super::asn1::parse_der_item(orig).unwrap();
        let ci_kids = super::asn1::der_item_children(ci.val).unwrap();
        let (sd, _) = super::asn1::parse_der_item(ci_kids[1].val).unwrap();
        let sd_kids = super::asn1::der_item_children(sd.val).unwrap();
        let mut ber_signed = Vec::new();
        ber_signed.extend_from_slice(&[0x30, 0x80]); // ContentInfo indef
        ber_signed.extend_from_slice(ci_kids[0].raw); // id-signedData
        ber_signed.extend_from_slice(&[0xA0, 0x80]); // [0] indef
        ber_signed.extend_from_slice(&[0x30, 0x80]); // SignedData indef
        for child in sd_kids {
            ber_signed.extend_from_slice(child.raw);
        }
        ber_signed.extend_from_slice(&[0x00, 0x00, 0x00, 0x00, 0x00, 0x00]); // 3 EOCs

        let hmsg_s = CryptMsgOpenToDecode(
            X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
            0,
            0,
            0,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        assert!(!hmsg_s.is_null());
        assert_eq!(
            CryptMsgUpdate(hmsg_s, ber_signed.as_ptr(), ber_signed.len() as u32, TRUE),
            TRUE
        );
        let mut s_content = [0u8; 64];
        let mut s_len = s_content.len() as u32;
        assert_eq!(
            CryptMsgGetParam(
                hmsg_s,
                CMSG_CONTENT_PARAM,
                0,
                s_content.as_mut_ptr() as *mut c_void,
                &mut s_len,
            ),
            TRUE
        );
        assert!(s_len > 0);
        assert_eq!(CryptMsgClose(hmsg_s), TRUE);

        // 4. Malformed indefinite-length primitive tag (0x04 0x80) and unclosed EOC are rejected cleanly.
        let bad_prim: &[u8] = &[0x30, 0x80, 0x04, 0x80, b'x', 0x00, 0x00, 0x00, 0x00];
        assert!(super::asn1::parse_ber_item(bad_prim).is_none());
        let unclosed: &[u8] = &[0x30, 0x80, 0x04, 0x01, b'x'];
        assert!(super::asn1::parse_ber_item(unclosed).is_none());
    }
}

#[test]
fn cert_signature_hash_prop_resolves_actual_digest_and_rejects_unsupported() {
    use super::store::CERT_SIGNATURE_HASH_PROP_ID;
    use crate::misc::bcrypt::Digest;

    const NTE_BAD_ALGID: u32 = 0x8009_0008;
    let tlv = super::asn1::encode_der_tlv;

    // Build a minimal syntactically valid X.509 v3 certificate carrying `sig_alg_tlv`
    // and return `(full_cert_der, tbs_raw_bytes)`.
    let make_cert = |sig_alg_tlv: &[u8]| -> (Vec<u8>, Vec<u8>) {
        let mut atv = tlv(0x06, &[0x55, 0x04, 0x03]);
        atv.extend_from_slice(&tlv(0x0C, b"SigHashTest"));
        let dn = tlv(0x30, &tlv(0x31, &tlv(0x30, &atv)));
        let mut validity = tlv(0x17, b"260101000000Z");
        validity.extend_from_slice(&tlv(0x17, b"360101000000Z"));
        let mut spki_alg = tlv(0x06, &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01]);
        spki_alg.extend_from_slice(&[0x05, 0x00]);
        let mut spki = tlv(0x30, &spki_alg);
        spki.extend_from_slice(&tlv(0x03, &[0x00, 0x01, 0x02, 0x03]));
        let mut tbs_body = Vec::new();
        tbs_body.extend_from_slice(&tlv(0xA0, &tlv(0x02, &[0x02]))); // v3
        tbs_body.extend_from_slice(&tlv(0x02, &[0x01])); // serial
        tbs_body.extend_from_slice(sig_alg_tlv);
        tbs_body.extend_from_slice(&dn);
        tbs_body.extend_from_slice(&tlv(0x30, &validity));
        tbs_body.extend_from_slice(&dn);
        tbs_body.extend_from_slice(&tlv(0x30, &spki));
        let tbs = tlv(0x30, &tbs_body);
        let mut cert_body = tbs.clone();
        cert_body.extend_from_slice(sig_alg_tlv);
        cert_body.extend_from_slice(&tlv(0x03, &[0x00, 0xAA, 0xBB]));
        (tlv(0x30, &cert_body), tbs)
    };

    let query_sig_hash = |cert_der: &[u8]| -> Result<Vec<u8>, u32> {
        unsafe {
            let ctx = CertCreateCertificateContext(
                X509_ASN_ENCODING,
                cert_der.as_ptr(),
                cert_der.len() as u32,
            );
            assert!(!ctx.is_null());
            let mut len = 0u32;
            let ok1 = CertGetCertificateContextProperty(
                ctx,
                CERT_SIGNATURE_HASH_PROP_ID,
                std::ptr::null_mut(),
                &mut len,
            );
            if ok1 == FALSE {
                let le = crate::teb::last_error();
                CertFreeCertificateContext(ctx);
                return Err(le);
            }
            let mut buf = vec![0u8; len as usize];
            let ok2 = CertGetCertificateContextProperty(
                ctx,
                CERT_SIGNATURE_HASH_PROP_ID,
                buf.as_mut_ptr() as *mut c_void,
                &mut len,
            );
            assert_eq!(ok2, TRUE);
            buf.truncate(len as usize);
            CertFreeCertificateContext(ctx);
            Ok(buf)
        }
    };

    // 1. DSA-with-SHA1 (1.2.840.10040.4.3) -> exact 20-byte SHA-1(tbs), NOT 32-byte SHA-256.
    let (dsa_sha1_der, dsa_sha1_tbs) =
        make_cert(&tlv(0x30, &tlv(0x06, &[0x2A, 0x86, 0x48, 0xCE, 0x38, 0x04, 0x03])));
    let got_dsa_sha1 = query_sig_hash(&dsa_sha1_der).expect("DSA-with-SHA1 must succeed");
    assert_eq!(got_dsa_sha1.len(), 20);
    assert_eq!(got_dsa_sha1, Digest::Sha1.hash(&dsa_sha1_tbs));

    // 2. DSA-with-SHA256 (2.16.840.1.101.3.4.3.2) -> exact 32-byte SHA-256(tbs).
    let (dsa_sha256_der, dsa_sha256_tbs) = make_cert(&tlv(
        0x30,
        &tlv(0x06, &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x03, 0x02]),
    ));
    assert_eq!(
        query_sig_hash(&dsa_sha256_der).unwrap(),
        Digest::Sha256.hash(&dsa_sha256_tbs)
    );

    // 3. RSASSA-PSS with omitted parameters -> RFC 4055 §3.1 default SHA-1 (20 bytes).
    let oid_pss = tlv(0x06, &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0A]);
    let (pss_default_der, pss_default_tbs) = make_cert(&tlv(0x30, &oid_pss));
    assert_eq!(
        query_sig_hash(&pss_default_der).unwrap(),
        Digest::Sha1.hash(&pss_default_tbs)
    );

    // 4. RSASSA-PSS with hashAlgorithm = SHA-384 -> exact 48-byte SHA-384(tbs).
    let mut pss_384_alg = oid_pss.clone();
    let hash_384_alg = tlv(
        0x30,
        &tlv(0x06, &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02]),
    );
    pss_384_alg.extend_from_slice(&tlv(0x30, &tlv(0xA0, &hash_384_alg)));
    let (pss_384_der, pss_384_tbs) = make_cert(&tlv(0x30, &pss_384_alg));
    let got_pss_384 = query_sig_hash(&pss_384_der).expect("RSASSA-PSS SHA-384 must succeed");
    assert_eq!(got_pss_384.len(), 48);
    assert_eq!(got_pss_384, Digest::Sha384.hash(&pss_384_tbs));

    // 5. RSASSA-PSS with hashAlgorithm = SHA-512 -> exact 64-byte SHA-512(tbs).
    let mut pss_512_alg = oid_pss.clone();
    let hash_512_alg = tlv(
        0x30,
        &tlv(0x06, &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x03]),
    );
    pss_512_alg.extend_from_slice(&tlv(0x30, &tlv(0xA0, &hash_512_alg)));
    let (pss_512_der, pss_512_tbs) = make_cert(&tlv(0x30, &pss_512_alg));
    assert_eq!(
        query_sig_hash(&pss_512_der).unwrap(),
        Digest::Sha512.hash(&pss_512_tbs)
    );

    // 6. RSASSA-PSS with unsupported hashAlgorithm (SHA-224) -> NTE_BAD_ALGID (never SHA-256).
    let mut pss_224_alg = oid_pss;
    let hash_224_alg = tlv(
        0x30,
        &tlv(0x06, &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x04]),
    );
    pss_224_alg.extend_from_slice(&tlv(0x30, &tlv(0xA0, &hash_224_alg)));
    let (pss_224_der, _) = make_cert(&tlv(0x30, &pss_224_alg));
    assert_eq!(query_sig_hash(&pss_224_der), Err(NTE_BAD_ALGID));

    // 7. Ed25519 (TEST_LEAF_DER) and unknown signature OID -> NTE_BAD_ALGID (never SHA-256).
    assert_eq!(
        query_sig_hash(crate::misc::secur32::tests::TEST_LEAF_DER),
        Err(NTE_BAD_ALGID)
    );
    let (unk_der, _) = make_cert(&tlv(0x30, &tlv(0x06, &[0x2A, 0x03, 0x04, 0x05, 0x06])));
    assert_eq!(query_sig_hash(&unk_der), Err(NTE_BAD_ALGID));
}

#[test]
fn chain_para_authenticates_multi_level_issuers_against_same_spki_clone() {
    use super::store::CERT_STORE_PROV_MEMORY;

    // 3-level P-256 chain (valid 2026-11-25..2027-11-25):
    //   PARAM_ROOT_DER -> PARAM_INTER_DER (EKU = serverAuth ONLY) -> PARAM_LEAF_DER (serverAuth + codeSigning)
    const PARAM_ROOT_DER: &[u8] = &[
        0x30, 0x82, 0x01, 0x83, 0x30, 0x82, 0x01, 0x28, 0xA0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x14, 0x26,
        0x7F, 0x30, 0x90, 0x87, 0xD9, 0x3D, 0xAC, 0xF9, 0xFC, 0x99, 0x76, 0x50, 0x12, 0x18, 0x6B, 0x7D,
        0xF7, 0x54, 0x0F, 0x30, 0x0A, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02, 0x30,
        0x1F, 0x31, 0x1D, 0x30, 0x1B, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x14, 0x50, 0x61, 0x72, 0x61,
        0x6D, 0x20, 0x50, 0x61, 0x74, 0x68, 0x20, 0x54, 0x65, 0x73, 0x74, 0x20, 0x52, 0x6F, 0x6F, 0x74,
        0x30, 0x1E, 0x17, 0x0D, 0x32, 0x36, 0x31, 0x31, 0x32, 0x35, 0x32, 0x32, 0x32, 0x30, 0x33, 0x34,
        0x5A, 0x17, 0x0D, 0x33, 0x36, 0x31, 0x31, 0x32, 0x32, 0x32, 0x32, 0x32, 0x30, 0x33, 0x34, 0x5A,
        0x30, 0x1F, 0x31, 0x1D, 0x30, 0x1B, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x14, 0x50, 0x61, 0x72,
        0x61, 0x6D, 0x20, 0x50, 0x61, 0x74, 0x68, 0x20, 0x54, 0x65, 0x73, 0x74, 0x20, 0x52, 0x6F, 0x6F,
        0x74, 0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01, 0x06, 0x08,
        0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00, 0x04, 0xDC, 0x59, 0x5B, 0x12,
        0xD3, 0x1A, 0x44, 0x50, 0x88, 0x77, 0x0E, 0x5B, 0x6F, 0xE7, 0x6B, 0x89, 0xF7, 0x7A, 0xC0, 0x57,
        0x7F, 0x9F, 0x65, 0xD0, 0x31, 0x59, 0xBE, 0x05, 0x93, 0xE4, 0xDC, 0x1E, 0x9A, 0x55, 0x43, 0xB1,
        0x72, 0xA0, 0x5C, 0x3F, 0x3D, 0x8F, 0xFC, 0x54, 0x24, 0x06, 0x10, 0x87, 0x22, 0x51, 0xA2, 0x35,
        0x54, 0x04, 0x08, 0x28, 0x7E, 0x53, 0xF2, 0x3C, 0x7F, 0x88, 0x61, 0x3B, 0xA3, 0x42, 0x30, 0x40,
        0x30, 0x0F, 0x06, 0x03, 0x55, 0x1D, 0x13, 0x01, 0x01, 0xFF, 0x04, 0x05, 0x30, 0x03, 0x01, 0x01,
        0xFF, 0x30, 0x0E, 0x06, 0x03, 0x55, 0x1D, 0x0F, 0x01, 0x01, 0xFF, 0x04, 0x04, 0x03, 0x02, 0x01,
        0x06, 0x30, 0x1D, 0x06, 0x03, 0x55, 0x1D, 0x0E, 0x04, 0x16, 0x04, 0x14, 0x99, 0xBA, 0x82, 0x7A,
        0xCB, 0x3A, 0x59, 0x64, 0x9E, 0x12, 0x8D, 0x58, 0x1F, 0x03, 0xFD, 0xFA, 0xD3, 0x11, 0x03, 0x1A,
        0x30, 0x0A, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02, 0x03, 0x49, 0x00, 0x30,
        0x46, 0x02, 0x21, 0x00, 0xF6, 0xF3, 0x7B, 0xB3, 0x28, 0x22, 0xF6, 0x8C, 0xA1, 0x21, 0x0D, 0xB3,
        0x8B, 0x08, 0xF7, 0x02, 0x12, 0x31, 0x53, 0x75, 0xFB, 0xF5, 0x1F, 0x88, 0x74, 0x71, 0x65, 0xC0,
        0x4B, 0xD3, 0x8F, 0x35, 0x02, 0x21, 0x00, 0xFD, 0xD6, 0x53, 0x33, 0x19, 0xDA, 0x6C, 0xDF, 0x0A,
        0xF2, 0x15, 0xE3, 0x2D, 0xBD, 0x2D, 0xCE, 0x86, 0xB4, 0x1A, 0xFB, 0x90, 0x2D, 0x33, 0xD1, 0xD2,
        0x4A, 0xCD, 0xD9, 0xF9, 0x49, 0x3E, 0xD6,
    ];
    const PARAM_INTER_DER: &[u8] = &[
        0x30, 0x82, 0x01, 0xA7, 0x30, 0x82, 0x01, 0x4D, 0xA0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x02, 0x10,
        0x02, 0x30, 0x0A, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02, 0x30, 0x1F, 0x31,
        0x1D, 0x30, 0x1B, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x14, 0x50, 0x61, 0x72, 0x61, 0x6D, 0x20,
        0x50, 0x61, 0x74, 0x68, 0x20, 0x54, 0x65, 0x73, 0x74, 0x20, 0x52, 0x6F, 0x6F, 0x74, 0x30, 0x1E,
        0x17, 0x0D, 0x32, 0x36, 0x31, 0x31, 0x32, 0x35, 0x32, 0x32, 0x32, 0x30, 0x33, 0x34, 0x5A, 0x17,
        0x0D, 0x33, 0x36, 0x31, 0x31, 0x32, 0x32, 0x32, 0x32, 0x32, 0x30, 0x33, 0x34, 0x5A, 0x30, 0x20,
        0x31, 0x1E, 0x30, 0x1C, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x15, 0x50, 0x61, 0x72, 0x61, 0x6D,
        0x20, 0x50, 0x61, 0x74, 0x68, 0x20, 0x54, 0x65, 0x73, 0x74, 0x20, 0x49, 0x6E, 0x74, 0x65, 0x72,
        0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01, 0x06, 0x08, 0x2A,
        0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00, 0x04, 0xDF, 0xC8, 0x58, 0x5E, 0x07,
        0x86, 0xB9, 0x17, 0xCA, 0x96, 0x98, 0x13, 0xD8, 0xCD, 0x7C, 0xB4, 0xA1, 0x2B, 0xA6, 0xBC, 0x83,
        0x17, 0xF2, 0x0A, 0x0B, 0x00, 0x8C, 0xF4, 0x14, 0x21, 0x1A, 0xE7, 0x86, 0xAA, 0x3B, 0xB1, 0x7E,
        0x30, 0x7F, 0x0F, 0x75, 0x58, 0xA9, 0x9E, 0xEA, 0x24, 0xE6, 0x5D, 0xE3, 0x8E, 0xF1, 0xAE, 0x93,
        0x99, 0x98, 0xD8, 0x30, 0x00, 0x10, 0xE0, 0x9D, 0x65, 0x45, 0xFE, 0xA3, 0x78, 0x30, 0x76, 0x30,
        0x0F, 0x06, 0x03, 0x55, 0x1D, 0x13, 0x01, 0x01, 0xFF, 0x04, 0x05, 0x30, 0x03, 0x01, 0x01, 0xFF,
        0x30, 0x0E, 0x06, 0x03, 0x55, 0x1D, 0x0F, 0x01, 0x01, 0xFF, 0x04, 0x04, 0x03, 0x02, 0x01, 0x06,
        0x30, 0x13, 0x06, 0x03, 0x55, 0x1D, 0x25, 0x04, 0x0C, 0x30, 0x0A, 0x06, 0x08, 0x2B, 0x06, 0x01,
        0x05, 0x05, 0x07, 0x03, 0x01, 0x30, 0x1D, 0x06, 0x03, 0x55, 0x1D, 0x0E, 0x04, 0x16, 0x04, 0x14,
        0x26, 0xA5, 0xF5, 0xE6, 0x23, 0xD3, 0x40, 0x21, 0xA5, 0x05, 0x02, 0xE9, 0xF5, 0x50, 0xF6, 0xB6,
        0xC5, 0x76, 0xEC, 0x95, 0x30, 0x1F, 0x06, 0x03, 0x55, 0x1D, 0x23, 0x04, 0x18, 0x30, 0x16, 0x80,
        0x14, 0x99, 0xBA, 0x82, 0x7A, 0xCB, 0x3A, 0x59, 0x64, 0x9E, 0x12, 0x8D, 0x58, 0x1F, 0x03, 0xFD,
        0xFA, 0xD3, 0x11, 0x03, 0x1A, 0x30, 0x0A, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03,
        0x02, 0x03, 0x48, 0x00, 0x30, 0x45, 0x02, 0x20, 0x7F, 0x23, 0xEA, 0xEB, 0x83, 0x9B, 0xC6, 0x42,
        0xD9, 0x00, 0xA5, 0xA8, 0x5D, 0xBE, 0x83, 0x93, 0x6E, 0xE0, 0xE1, 0xB7, 0x35, 0x18, 0xA6, 0xA9,
        0xE3, 0x38, 0x52, 0x97, 0xAC, 0x1E, 0x3B, 0x34, 0x02, 0x21, 0x00, 0xEC, 0x4A, 0x14, 0x67, 0x87,
        0x1D, 0x98, 0x03, 0x82, 0x92, 0x0E, 0x58, 0x11, 0x9A, 0x77, 0x95, 0x15, 0x31, 0x44, 0x20, 0xDA,
        0xDE, 0x30, 0x8A, 0xB0, 0x35, 0x9E, 0x79, 0xDA, 0x01, 0x40, 0xA3,
    ];
    const PARAM_LEAF_DER: &[u8] = &[
        0x30, 0x82, 0x01, 0xC7, 0x30, 0x82, 0x01, 0x6D, 0xA0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x02, 0x10,
        0x03, 0x30, 0x0A, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02, 0x30, 0x20, 0x31,
        0x1E, 0x30, 0x1C, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x15, 0x50, 0x61, 0x72, 0x61, 0x6D, 0x20,
        0x50, 0x61, 0x74, 0x68, 0x20, 0x54, 0x65, 0x73, 0x74, 0x20, 0x49, 0x6E, 0x74, 0x65, 0x72, 0x30,
        0x1E, 0x17, 0x0D, 0x32, 0x36, 0x31, 0x31, 0x32, 0x35, 0x32, 0x32, 0x32, 0x30, 0x33, 0x34, 0x5A,
        0x17, 0x0D, 0x32, 0x37, 0x31, 0x31, 0x32, 0x35, 0x32, 0x32, 0x32, 0x30, 0x33, 0x34, 0x5A, 0x30,
        0x1A, 0x31, 0x18, 0x30, 0x16, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x0F, 0x6C, 0x65, 0x61, 0x66,
        0x2E, 0x70, 0x61, 0x72, 0x61, 0x6D, 0x2E, 0x74, 0x65, 0x73, 0x74, 0x30, 0x59, 0x30, 0x13, 0x06,
        0x07, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03,
        0x01, 0x07, 0x03, 0x42, 0x00, 0x04, 0x92, 0x87, 0x50, 0x7B, 0x77, 0xF6, 0x38, 0xDD, 0xFB, 0x83,
        0x4B, 0x62, 0xDD, 0x3C, 0x47, 0x52, 0xC2, 0xE5, 0x88, 0x11, 0xDB, 0x0F, 0xD2, 0x56, 0x2F, 0x29,
        0x48, 0x1B, 0xBD, 0x00, 0x18, 0xAF, 0xAD, 0x6C, 0x52, 0xCA, 0xDE, 0xB5, 0x6F, 0x60, 0x47, 0x08,
        0xF4, 0x62, 0x8D, 0x9E, 0x5E, 0x54, 0xB0, 0xC1, 0x92, 0xB1, 0x43, 0x29, 0x0F, 0x77, 0x00, 0x75,
        0xC1, 0x61, 0x4D, 0xCC, 0xF0, 0xC7, 0xA3, 0x81, 0x9C, 0x30, 0x81, 0x99, 0x30, 0x0C, 0x06, 0x03,
        0x55, 0x1D, 0x13, 0x01, 0x01, 0xFF, 0x04, 0x02, 0x30, 0x00, 0x30, 0x0E, 0x06, 0x03, 0x55, 0x1D,
        0x0F, 0x01, 0x01, 0xFF, 0x04, 0x04, 0x03, 0x02, 0x07, 0x80, 0x30, 0x1D, 0x06, 0x03, 0x55, 0x1D,
        0x25, 0x04, 0x16, 0x30, 0x14, 0x06, 0x08, 0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01, 0x06,
        0x08, 0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x03, 0x30, 0x1A, 0x06, 0x03, 0x55, 0x1D, 0x11,
        0x04, 0x13, 0x30, 0x11, 0x82, 0x0F, 0x6C, 0x65, 0x61, 0x66, 0x2E, 0x70, 0x61, 0x72, 0x61, 0x6D,
        0x2E, 0x74, 0x65, 0x73, 0x74, 0x30, 0x1D, 0x06, 0x03, 0x55, 0x1D, 0x0E, 0x04, 0x16, 0x04, 0x14,
        0x90, 0xC9, 0xD9, 0xE1, 0x90, 0x8D, 0x08, 0x76, 0xB8, 0x16, 0x62, 0xE9, 0x5E, 0x49, 0xF7, 0xF2,
        0xDF, 0x53, 0x38, 0xDD, 0x30, 0x1F, 0x06, 0x03, 0x55, 0x1D, 0x23, 0x04, 0x18, 0x30, 0x16, 0x80,
        0x14, 0x26, 0xA5, 0xF5, 0xE6, 0x23, 0xD3, 0x40, 0x21, 0xA5, 0x05, 0x02, 0xE9, 0xF5, 0x50, 0xF6,
        0xB6, 0xC5, 0x76, 0xEC, 0x95, 0x30, 0x0A, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03,
        0x02, 0x03, 0x48, 0x00, 0x30, 0x45, 0x02, 0x21, 0x00, 0xF6, 0x32, 0x69, 0x91, 0x3B, 0x45, 0xE7,
        0x07, 0x78, 0xD3, 0xB9, 0x03, 0xC8, 0xA3, 0xA9, 0xFB, 0x39, 0x28, 0xD6, 0x65, 0xFA, 0xE2, 0x77,
        0x86, 0x4F, 0xD5, 0xC2, 0xED, 0x93, 0xA9, 0xD7, 0xBB, 0x02, 0x20, 0x21, 0x8D, 0xB0, 0xBC, 0xD2,
        0x96, 0xEF, 0x86, 0x99, 0xF2, 0xFC, 0xF0, 0x26, 0xE7, 0x60, 0x07, 0xAA, 0x13, 0xA8, 0xA5, 0x8D,
        0x0E, 0x06, 0xDE, 0x43, 0x09, 0x65, 0xA2, 0xF4, 0x1D, 0xB9, 0xE2,
    ];

    let tlv = super::asn1::encode_der_tlv;
    // Clone PARAM_INTER_DER's exact Subject DN and SPKI, but replace EKU with codeSigning
    // (1.3.6.1.5.5.7.3.3) and leave an invalid signature (attacker lacks PARAM_ROOT_DER's key).
    let (inter_seq, _) = super::asn1::parse_der_item(PARAM_INTER_DER).unwrap();
    let inter_top = super::asn1::der_item_children(inter_seq.val).unwrap();
    let inter_tbs = super::asn1::der_item_children(inter_top[0].val).unwrap();
    let mut clone_exts = Vec::new();
    // BasicConstraints CA:TRUE
    let mut bc_ext = tlv(0x06, &[0x55, 0x1D, 0x13]);
    bc_ext.extend_from_slice(&tlv(0x01, &[0xFF]));
    bc_ext.extend_from_slice(&tlv(0x04, &tlv(0x30, &tlv(0x01, &[0xFF]))));
    clone_exts.extend_from_slice(&tlv(0x30, &bc_ext));
    // Forged permissive EKU: codeSigning (1.3.6.1.5.5.7.3.3)
    let mut eku_ext = tlv(0x06, &[0x55, 0x1D, 0x25]);
    eku_ext.extend_from_slice(&tlv(
        0x04,
        &tlv(0x30, &tlv(0x06, &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x03])),
    ));
    clone_exts.extend_from_slice(&tlv(0x30, &eku_ext));

    let mut clone_tbs = Vec::new();
    clone_tbs.extend_from_slice(inter_tbs[0].raw); // v3
    clone_tbs.extend_from_slice(&tlv(0x02, &[0x7F, 0xAA, 0xBB])); // forged serial
    clone_tbs.extend_from_slice(inter_tbs[2].raw); // sigAlg
    clone_tbs.extend_from_slice(inter_tbs[3].raw); // issuer (Root)
    clone_tbs.extend_from_slice(inter_tbs[4].raw); // validity
    clone_tbs.extend_from_slice(inter_tbs[5].raw); // copied Subject (Inter)
    clone_tbs.extend_from_slice(inter_tbs[6].raw); // copied SPKI (Inter)
    clone_tbs.extend_from_slice(&tlv(0xA3, &tlv(0x30, &clone_exts)));
    let mut clone_cert_body = tlv(0x30, &clone_tbs);
    clone_cert_body.extend_from_slice(inter_top[1].raw);
    clone_cert_body.extend_from_slice(&tlv(0x03, &[0x00, 0x30, 0x06, 0x02, 0x01, 0x01, 0x02, 0x01, 0x01]));
    let fake_inter_der = tlv(0x30, &clone_cert_body);

    // Precondition: the clone verifies PARAM_LEAF_DER's signature on a single-step check,
    // but fails authentication against PARAM_ROOT_DER.
    assert!(super::verify_cert_signed_by_der(PARAM_LEAF_DER, &fake_inter_der));
    assert!(!super::verify_cert_signed_by_der(&fake_inter_der, PARAM_ROOT_DER));
    assert!(super::verify_cert_signed_by_der(PARAM_INTER_DER, PARAM_ROOT_DER));

    unsafe {
        // Put FAKE_INTER_DER *before* genuine PARAM_INTER_DER in hAdditionalStore.
        let add_st = CertOpenStore(CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, std::ptr::null());
        assert_eq!(
            CertAddEncodedCertificateToStore(
                add_st,
                X509_ASN_ENCODING,
                fake_inter_der.as_ptr(),
                fake_inter_der.len() as u32,
                4,
                std::ptr::null_mut(),
            ),
            TRUE
        );
        assert_eq!(
            CertAddEncodedCertificateToStore(
                add_st,
                X509_ASN_ENCODING,
                PARAM_INTER_DER.as_ptr(),
                PARAM_INTER_DER.len() as u32,
                4,
                std::ptr::null_mut(),
            ),
            TRUE
        );

        let root_st = CertOpenStore(CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, std::ptr::null());
        assert_eq!(
            CertAddEncodedCertificateToStore(
                root_st,
                X509_ASN_ENCODING,
                PARAM_ROOT_DER.as_ptr(),
                PARAM_ROOT_DER.len() as u32,
                4,
                std::ptr::null_mut(),
            ),
            TRUE
        );

        let mut eng_cfg = [0u8; 0x58];
        std::ptr::write_unaligned(eng_cfg.as_mut_ptr() as *mut u32, eng_cfg.len() as u32);
        std::ptr::write_unaligned(eng_cfg.as_mut_ptr().add(0x40) as *mut *mut c_void, root_st);
        let mut eng: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertCreateCertificateChainEngine(eng_cfg.as_ptr() as *const c_void, &mut eng),
            TRUE
        );

        let leaf_ctx = CertCreateCertificateContext(
            X509_ASN_ENCODING,
            PARAM_LEAF_DER.as_ptr(),
            PARAM_LEAF_DER.len() as u32,
        );
        assert!(!leaf_ctx.is_null());

        // Fixed verification time: 2027-01-01T00:00:00Z in Windows FILETIME.
        let verify_ft: u64 = (1_798_761_600u64 + 11_644_473_600u64) * 10_000_000u64;

        // 1. RequestedUsage = codeSigning MUST FAIL because genuine PARAM_INTER_DER restricts EKU
        //    to serverAuth only — the same-SPKI fake clone's forged codeSigning EKU must be ignored!
        let oid_code = b"1.3.6.1.5.5.7.3.3\0";
        let mut code_ptrs = [oid_code.as_ptr()];
        let mut cp_code = [0u8; 0x20];
        std::ptr::write_unaligned(cp_code.as_mut_ptr() as *mut u32, 0x20u32);
        std::ptr::write_unaligned(cp_code.as_mut_ptr().add(0x08) as *mut u32, 0u32); // AND
        std::ptr::write_unaligned(cp_code.as_mut_ptr().add(0x10) as *mut u32, 1u32);
        std::ptr::write_unaligned(
            cp_code.as_mut_ptr().add(0x18) as *mut *const *const u8,
            code_ptrs.as_mut_ptr(),
        );
        let mut ch_code: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                eng,
                leaf_ctx,
                &verify_ft as *const u64 as *const c_void,
                add_st,
                cp_code.as_ptr() as *const c_void,
                0,
                std::ptr::null_mut(),
                &mut ch_code,
            ),
            TRUE
        );
        let ts_code = std::ptr::read_unaligned((ch_code as *const u8).add(4) as *const u32);
        assert_ne!(
            ts_code & 0x0000_0010, // CERT_TRUST_IS_NOT_VALID_FOR_USAGE
            0,
            "same-SPKI cloned intermediate with forged codeSigning EKU must not bypass genuine serverAuth-only intermediate"
        );
        CertFreeCertificateChain(ch_code);

        // 2. RequestedUsage = serverAuth MUST SUCCEED cleanly (ts == 0) on the genuine
        //    authenticated path [PARAM_LEAF_DER, PARAM_INTER_DER, PARAM_ROOT_DER].
        let oid_srv = b"1.3.6.1.5.5.7.3.1\0";
        let mut srv_ptrs = [oid_srv.as_ptr()];
        let mut cp_srv = [0u8; 0x20];
        std::ptr::write_unaligned(cp_srv.as_mut_ptr() as *mut u32, 0x20u32);
        std::ptr::write_unaligned(cp_srv.as_mut_ptr().add(0x08) as *mut u32, 0u32); // AND
        std::ptr::write_unaligned(cp_srv.as_mut_ptr().add(0x10) as *mut u32, 1u32);
        std::ptr::write_unaligned(
            cp_srv.as_mut_ptr().add(0x18) as *mut *const *const u8,
            srv_ptrs.as_mut_ptr(),
        );
        let mut ch_srv: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                eng,
                leaf_ctx,
                &verify_ft as *const u64 as *const c_void,
                add_st,
                cp_srv.as_ptr() as *const c_void,
                0,
                std::ptr::null_mut(),
                &mut ch_srv,
            ),
            TRUE
        );
        let ts_srv = std::ptr::read_unaligned((ch_srv as *const u8).add(4) as *const u32);
        assert_eq!(
            ts_srv, 0,
            "genuine authenticated 3-level chain with serverAuth EKU must succeed (ts={ts_srv:#x})"
        );
        // Verify emitted elements are [PARAM_LEAF_DER, PARAM_INTER_DER, PARAM_ROOT_DER].
        let cc = &*(ch_srv as *const crate::misc::wintrust::CertChainContext);
        let simple = &*(*cc.rgp_chain);
        assert_eq!(simple.c_element, 3);
        let el1 = &*((*(*simple.rgp_element.add(1))).p_cert_context);
        assert_eq!(
            std::slice::from_raw_parts(el1.pb_cert_encoded, el1.cb_cert_encoded as usize),
            PARAM_INTER_DER,
            "emitted intermediate must be genuine PARAM_INTER_DER, never the same-SPKI clone"
        );
        CertFreeCertificateChain(ch_srv);

        CertFreeCertificateContext(leaf_ctx);
        CertFreeCertificateChainEngine(eng);
        CertCloseStore(root_st, 0);
        CertCloseStore(add_st, 0);

        // 3. Adversarial permutation DoS check: 12 distinct, validly self-signed CA certificates
        //    sharing the exact same Subject DN and Ed25519 SPKI (varying serials 1..=12) plus a
        //    leaf signed by that key, evaluated against an empty exclusive root store. Without
        //    same-(subject, SPKI) pruning, dead-end memoization, and the shared DFS work budget,
        //    12! = 479,001,600 permutations would hang certificate validation.
        let pk_der = rustls::pki_types::PrivateKeyDer::Pkcs8(
            rustls::pki_types::PrivatePkcs8KeyDer::from(
                crate::misc::secur32::tests::TEST_LEAF_KEY_PKCS8_DER.to_vec(),
            ),
        );
        let signing_key = crate::net_tls::crypto_provider()
            .key_provider
            .load_private_key(pk_der)
            .expect("load Ed25519 key");
        let spki_der = signing_key.public_key().expect("extract SPKI").as_ref().to_vec();
        let ed25519_alg = tlv(0x30, &tlv(0x06, &[0x2B, 0x65, 0x70]));
        let mk_dn = |cn: &str| {
            let mut atv = tlv(0x06, &[0x55, 0x04, 0x03]);
            atv.extend_from_slice(&tlv(0x0C, cn.as_bytes()));
            tlv(0x30, &tlv(0x31, &tlv(0x30, &atv)))
        };
        let ca_dn = mk_dn("Permutation Test CA");
        let leaf_dn = mk_dn("Permutation Test Leaf");
        let mut validity = tlv(0x17, b"260101000000Z");
        validity.extend_from_slice(&tlv(0x17, b"360101000000Z"));
        let validity_seq = tlv(0x30, &validity);
        let mut bc_ca = tlv(0x06, &[0x55, 0x1D, 0x13]);
        bc_ca.extend_from_slice(&tlv(0x01, &[0xFF]));
        bc_ca.extend_from_slice(&tlv(0x04, &tlv(0x30, &tlv(0x01, &[0xFF]))));
        let ca_exts = tlv(0xA3, &tlv(0x30, &tlv(0x30, &bc_ca)));

        let sign_cert = |serial: u8, subj_dn: &[u8], is_ca: bool| -> Vec<u8> {
            let mut tbs_body = Vec::new();
            tbs_body.extend_from_slice(&tlv(0xA0, &tlv(0x02, &[0x02]))); // v3
            tbs_body.extend_from_slice(&tlv(0x02, &[serial]));
            tbs_body.extend_from_slice(&ed25519_alg);
            tbs_body.extend_from_slice(&ca_dn); // issuer
            tbs_body.extend_from_slice(&validity_seq);
            tbs_body.extend_from_slice(subj_dn);
            tbs_body.extend_from_slice(&spki_der);
            if is_ca {
                tbs_body.extend_from_slice(&ca_exts);
            }
            let tbs = tlv(0x30, &tbs_body);
            let signer = signing_key
                .choose_scheme(&[rustls::SignatureScheme::ED25519])
                .expect("Ed25519 signer");
            let sig = signer.sign(&tbs).expect("sign cert");
            let mut sig_bits = Vec::with_capacity(1 + sig.len());
            sig_bits.push(0);
            sig_bits.extend_from_slice(&sig);
            let mut cert_body = tbs;
            cert_body.extend_from_slice(&ed25519_alg);
            cert_body.extend_from_slice(&tlv(0x03, &sig_bits));
            tlv(0x30, &cert_body)
        };

        let perm_add_st =
            CertOpenStore(CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, std::ptr::null());
        for serial in 1u8..=12 {
            let ca = sign_cert(serial, &ca_dn, true);
            assert_eq!(
                CertAddEncodedCertificateToStore(
                    perm_add_st,
                    X509_ASN_ENCODING,
                    ca.as_ptr(),
                    ca.len() as u32,
                    4,
                    std::ptr::null_mut(),
                ),
                TRUE
            );
        }
        let perm_leaf = sign_cert(99, &leaf_dn, false);
        let perm_leaf_ctx = CertCreateCertificateContext(
            X509_ASN_ENCODING,
            perm_leaf.as_ptr(),
            perm_leaf.len() as u32,
        );
        assert!(!perm_leaf_ctx.is_null());

        let empty_root_st =
            CertOpenStore(CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, std::ptr::null());
        let mut empty_cfg = [0u8; 0x58];
        std::ptr::write_unaligned(empty_cfg.as_mut_ptr() as *mut u32, empty_cfg.len() as u32);
        std::ptr::write_unaligned(
            empty_cfg.as_mut_ptr().add(0x40) as *mut *mut c_void,
            empty_root_st,
        );
        let mut empty_eng: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertCreateCertificateChainEngine(empty_cfg.as_ptr() as *const c_void, &mut empty_eng),
            TRUE
        );

        let t0 = std::time::Instant::now();
        let mut perm_ch: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                empty_eng,
                perm_leaf_ctx,
                &verify_ft as *const u64 as *const c_void,
                perm_add_st,
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                &mut perm_ch,
            ),
            TRUE
        );
        assert!(
            t0.elapsed() < std::time::Duration::from_millis(500),
            "12 same-key self-signed CAs must not trigger factorial DFS blowup (took {:?})",
            t0.elapsed()
        );
        let perm_cc = &*(perm_ch as *const crate::misc::wintrust::CertChainContext);
        let perm_simple = &*(*perm_cc.rgp_chain);
        assert_eq!(perm_simple.c_element, 2, "self-signed fallback must resolve [leaf, self-signed CA]");

        CertFreeCertificateChain(perm_ch);
        CertFreeCertificateChainEngine(empty_eng);
        CertCloseStore(empty_root_st, 0);
        CertFreeCertificateContext(perm_leaf_ctx);
        CertCloseStore(perm_add_st, 0);
    }
}

#[test]
fn crl_decoder_handles_large_lists_and_rejects_failures() {
    use super::asn1::encode_der_tlv;
    use super::decode::{MAX_CRL_ENTRIES, X509_CERT_CRL_TO_BE_SIGNED};

    let build_signed_crl = |revoked_entries_body: &[u8]| -> Vec<u8> {
        let sig_alg = encode_der_tlv(
            0x30,
            &[
                0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0B, 0x05, 0x00,
            ],
        );
        let issuer = encode_der_tlv(
            0x30,
            &encode_der_tlv(
                0x31,
                &encode_der_tlv(0x30, &[0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x02, b'C', b'A']),
            ),
        );
        let revoked_seq = encode_der_tlv(0x30, revoked_entries_body);
        let mut tbs_body = Vec::with_capacity(revoked_seq.len() + 64);
        tbs_body.extend_from_slice(&encode_der_tlv(0x02, &[0x01]));
        tbs_body.extend_from_slice(&sig_alg);
        tbs_body.extend_from_slice(&issuer);
        tbs_body.extend_from_slice(&encode_der_tlv(0x17, b"260101000000Z"));
        tbs_body.extend_from_slice(&revoked_seq);
        let tbs = encode_der_tlv(0x30, &tbs_body);
        let mut signed_body = Vec::with_capacity(tbs.len() + 32);
        signed_body.extend_from_slice(&tbs);
        signed_body.extend_from_slice(&sig_alg);
        signed_body.extend_from_slice(&encode_der_tlv(0x03, &[0x00, 0xDE, 0xAD]));
        encode_der_tlv(0x30, &signed_body)
    };

    unsafe {
        // 1. A valid CRL with 4,097 revoked certificates (> MAX_BER_ITEMS=4096) must decode
        // all 4,097 entries faithfully via both CryptDecodeObjectEx and CertCreateCRLContext.
        let count_over_ber: usize = 4_097;
        let rev_time = encode_der_tlv(0x17, b"260101000000Z");
        let mut large_body = Vec::with_capacity(count_over_ber * 24);
        for i in 1u32..=(count_over_ber as u32) {
            let be = i.to_be_bytes();
            let first_nz = be.iter().position(|&b| b != 0).unwrap_or(3);
            let serial_bytes = &be[first_nz..];
            let mut entry_body = Vec::with_capacity(24);
            entry_body.extend_from_slice(&encode_der_tlv(0x02, serial_bytes));
            entry_body.extend_from_slice(&rev_time);
            large_body.extend_from_slice(&encode_der_tlv(0x30, &entry_body));
        }
        let large_crl = build_signed_crl(&large_body);

        let mut decoded_ptr: *mut c_void = std::ptr::null_mut();
        let mut decoded_len: u32 = 0;
        assert_eq!(
            CryptDecodeObjectEx(
                X509_ASN_ENCODING,
                X509_CERT_CRL_TO_BE_SIGNED as *const u8,
                large_crl.as_ptr(),
                large_crl.len() as u32,
                0x8000, // CRYPT_DECODE_ALLOC_FLAG
                std::ptr::null(),
                &mut decoded_ptr as *mut *mut c_void as *mut c_void,
                &mut decoded_len,
            ),
            TRUE
        );
        assert!(!decoded_ptr.is_null());
        let info = decoded_ptr as *const u8;
        let c_entry = std::ptr::read_unaligned(info.add(64) as *const u32);
        let rg_entry = std::ptr::read_unaligned(info.add(72) as *const *const u8);
        assert_eq!(c_entry, count_over_ber as u32);
        assert!(!rg_entry.is_null());
        // Verify last entry (index 4096) has serial 4097 = 0x1001 in little-endian [0x01, 0x10].
        let last_entry = rg_entry.add((count_over_ber - 1) * 40);
        let last_ser_len = std::ptr::read_unaligned(last_entry as *const u32) as usize;
        let last_ser_ptr = std::ptr::read_unaligned(last_entry.add(8) as *const *const u8);
        assert_eq!(
            std::slice::from_raw_parts(last_ser_ptr, last_ser_len),
            &[0x01, 0x10]
        );
        crate::kernel32::memory::LocalFree(decoded_ptr);

        let crl_ctx = CertCreateCRLContext(
            X509_ASN_ENCODING,
            large_crl.as_ptr(),
            large_crl.len() as u32,
        );
        assert!(!crl_ctx.is_null(), "CertCreateCRLContext must accept 4,097-entry CRL");
        let p_crl_info = std::ptr::read_unaligned((crl_ctx as *const u8).add(24) as *const *const u8);
        assert_eq!(
            std::ptr::read_unaligned(p_crl_info.add(64) as *const u32),
            count_over_ber as u32
        );
        assert_eq!(CertFreeCRLContext(crl_ctx), TRUE);

        // 2. Malformed revokedCertificates (non-SEQUENCE child or truncated entry) must fail
        // with CRYPT_E_ASN1_BADTAG instead of returning an empty revocation list.
        let malformed_crl = build_signed_crl(&[0x05, 0x00, 0x05, 0x00]);
        let mut bad_ptr: *mut c_void = std::ptr::null_mut();
        let mut bad_len: u32 = 0;
        assert_eq!(
            CryptDecodeObjectEx(
                X509_ASN_ENCODING,
                X509_CERT_CRL_TO_BE_SIGNED as *const u8,
                malformed_crl.as_ptr(),
                malformed_crl.len() as u32,
                0x8000,
                std::ptr::null(),
                &mut bad_ptr as *mut *mut c_void as *mut c_void,
                &mut bad_len,
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), 0x8009_310B);
        assert!(CertCreateCRLContext(
            X509_ASN_ENCODING,
            malformed_crl.as_ptr(),
            malformed_crl.len() as u32,
        )
        .is_null());

        // 3. A CRL exceeding MAX_CRL_ENTRIES must fail cleanly rather than returning cCRLEntry == 0.
        let one_entry = encode_der_tlv(
            0x30,
            &[encode_der_tlv(0x02, &[0x01]), rev_time].concat(),
        );
        let mut over_cap_body = Vec::with_capacity(one_entry.len() * (MAX_CRL_ENTRIES + 1));
        for _ in 0..(MAX_CRL_ENTRIES + 1) {
            over_cap_body.extend_from_slice(&one_entry);
        }
        let over_cap_crl = build_signed_crl(&over_cap_body);
        let mut cap_ptr: *mut c_void = std::ptr::null_mut();
        let mut cap_len: u32 = 0;
        assert_eq!(
            CryptDecodeObjectEx(
                X509_ASN_ENCODING,
                X509_CERT_CRL_TO_BE_SIGNED as *const u8,
                over_cap_crl.as_ptr(),
                over_cap_crl.len() as u32,
                0x8000,
                std::ptr::null(),
                &mut cap_ptr as *mut *mut c_void as *mut c_void,
                &mut cap_len,
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), 0x8009_310B);
        assert!(CertCreateCRLContext(
            X509_ASN_ENCODING,
            over_cap_crl.as_ptr(),
            over_cap_crl.len() as u32,
        )
        .is_null());
    }
}

#[test]
fn cert_enhkey_usage_prop_enforced_in_chain_and_policy_validation() {
    use super::asn1::encode_der_tlv as tlv;
    use super::chain::{CERT_CHAIN_POLICY_BASE, CERT_CHAIN_POLICY_SSL};
    use super::store::{CERT_ENHKEY_USAGE_PROP_ID, CERT_STORE_PROV_MEMORY};
    use crate::misc::wintrust::CryptDataBlob;

    let pk_der = rustls::pki_types::PrivateKeyDer::Pkcs8(
        rustls::pki_types::PrivatePkcs8KeyDer::from(
            crate::misc::secur32::tests::TEST_LEAF_KEY_PKCS8_DER.to_vec(),
        ),
    );
    let signing_key = crate::net_tls::crypto_provider()
        .key_provider
        .load_private_key(pk_der)
        .expect("load Ed25519 key");
    let spki_der = signing_key.public_key().expect("extract SPKI").as_ref().to_vec();
    let alg_ed25519 = tlv(0x30, &tlv(0x06, &[0x2B, 0x65, 0x70]));
    let mk_dn = |cn: &str| {
        let mut atv = tlv(0x06, &[0x55, 0x04, 0x03]);
        atv.extend_from_slice(&tlv(0x0C, cn.as_bytes()));
        tlv(0x30, &tlv(0x31, &tlv(0x30, &atv)))
    };
    let sign_cert = |serial: u8,
                     subj: &str,
                     iss: &str,
                     is_ca: bool,
                     eku_oids: Option<&[&[u8]]>|
     -> Vec<u8> {
        let mut val = tlv(0x17, b"240101000000Z");
        val.extend_from_slice(&tlv(0x17, b"350101000000Z"));
        let mut exts = Vec::new();
        let mut bc_val = Vec::new();
        if is_ca {
            bc_val.extend_from_slice(&tlv(0x01, &[0xFF]));
        }
        let mut bc = tlv(0x06, &[0x55, 0x1D, 0x13]);
        bc.extend_from_slice(&tlv(0x01, &[0xFF]));
        bc.extend_from_slice(&tlv(0x04, &tlv(0x30, &bc_val)));
        exts.extend_from_slice(&tlv(0x30, &bc));
        if is_ca {
            let mut ku = tlv(0x06, &[0x55, 0x1D, 0x0F]);
            ku.extend_from_slice(&tlv(0x01, &[0xFF]));
            ku.extend_from_slice(&tlv(0x04, &tlv(0x03, &[0x02, 0x04]))); // keyCertSign
            exts.extend_from_slice(&tlv(0x30, &ku));
        } else {
            // SAN DNSName: eku-prop.test
            let mut san = tlv(0x06, &[0x55, 0x1D, 0x11]);
            san.extend_from_slice(&tlv(0x04, &tlv(0x30, &tlv(0x82, b"eku-prop.test"))));
            exts.extend_from_slice(&tlv(0x30, &san));
        }
        if let Some(oids) = eku_oids {
            let mut seq_body = Vec::new();
            for o in oids {
                seq_body.extend_from_slice(&tlv(0x06, o));
            }
            let mut ee = tlv(0x06, &[0x55, 0x1D, 0x25]);
            ee.extend_from_slice(&tlv(0x04, &tlv(0x30, &seq_body)));
            exts.extend_from_slice(&tlv(0x30, &ee));
        }
        let mut tbs_body = tlv(0xA0, &tlv(0x02, &[0x02]));
        tbs_body.extend_from_slice(&tlv(0x02, &[serial]));
        tbs_body.extend_from_slice(&alg_ed25519);
        tbs_body.extend_from_slice(&mk_dn(iss));
        tbs_body.extend_from_slice(&tlv(0x30, &val));
        tbs_body.extend_from_slice(&mk_dn(subj));
        tbs_body.extend_from_slice(&spki_der);
        tbs_body.extend_from_slice(&tlv(0xA3, &tlv(0x30, &exts)));
        let tbs = tlv(0x30, &tbs_body);
        let sig = signing_key
            .choose_scheme(&[rustls::SignatureScheme::ED25519])
            .expect("ed25519 scheme")
            .sign(&tbs)
            .expect("ed25519 sign");
        let mut sig_bits = vec![0u8];
        sig_bits.extend_from_slice(&sig);
        let mut body = tbs;
        body.extend_from_slice(&alg_ed25519);
        body.extend_from_slice(&tlv(0x03, &sig_bits));
        tlv(0x30, &body)
    };

    let oid_srv: &[u8] = &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01];
    let oid_cs: &[u8] = &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x03];
    let root_der = sign_cert(1, "EkuPropRoot", "EkuPropRoot", true, None);
    let no_eku_leaf_der = sign_cert(2, "eku-prop.test", "EkuPropRoot", false, None);
    let srv_eku_leaf_der =
        sign_cert(3, "eku-prop.test", "EkuPropRoot", false, Some(&[oid_srv]));
    let verify_ft: u64 = (1_770_000_000u64 + 11_644_473_600) * 10_000_000;

    unsafe {
        let root_st = CertOpenStore(CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, std::ptr::null());
        assert_eq!(
            CertAddEncodedCertificateToStore(
                root_st,
                X509_ASN_ENCODING,
                root_der.as_ptr(),
                root_der.len() as u32,
                4,
                std::ptr::null_mut(),
            ),
            TRUE
        );
        let mut cfg = [0u8; 0x58];
        std::ptr::write_unaligned(cfg.as_mut_ptr() as *mut u32, cfg.len() as u32);
        std::ptr::write_unaligned(cfg.as_mut_ptr().add(0x40) as *mut *mut c_void, root_st);
        let mut eng: *mut c_void = std::ptr::null_mut();
        assert_eq!(CertCreateCertificateChainEngine(cfg.as_ptr() as *const c_void, &mut eng), TRUE);

        let leaf_ctx = CertCreateCertificateContext(
            X509_ASN_ENCODING,
            no_eku_leaf_der.as_ptr(),
            no_eku_leaf_der.len() as u32,
        );
        assert!(!leaf_ctx.is_null());

        let srv_z = b"1.3.6.1.5.5.7.3.1\0";
        let cs_z = b"1.3.6.1.5.5.7.3.3\0";
        let make_cp = |oid_arr: &[*const u8]| -> [u8; 0x38] {
            let mut cp = [0u8; 0x38];
            std::ptr::write_unaligned(cp.as_mut_ptr() as *mut u32, 0x38u32);
            std::ptr::write_unaligned(cp.as_mut_ptr().add(0x08) as *mut u32, 0u32); // AND
            std::ptr::write_unaligned(cp.as_mut_ptr().add(0x10) as *mut u32, oid_arr.len() as u32);
            std::ptr::write_unaligned(
                cp.as_mut_ptr().add(0x18) as *mut *const *const u8,
                oid_arr.as_ptr(),
            );
            cp
        };
        let srv_arr = [srv_z.as_ptr()];
        let cs_arr = [cs_z.as_ptr()];
        let cp_srv = make_cp(&srv_arr);
        let cp_cs = make_cp(&cs_arr);

        // 1. Before setting CERT_ENHKEY_USAGE_PROP_ID, leaf without EKU extension passes serverAuth.
        let mut ch0: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                eng,
                leaf_ctx,
                &verify_ft as *const u64 as *const c_void,
                std::ptr::null_mut(),
                cp_srv.as_ptr() as *const c_void,
                0,
                std::ptr::null_mut(),
                &mut ch0,
            ),
            TRUE
        );
        assert_eq!(std::ptr::read_unaligned((ch0 as *const u8).add(4) as *const u32), 0);
        CertFreeCertificateChain(ch0);

        // 2. Malformed DER for CERT_ENHKEY_USAGE_PROP_ID must be rejected cleanly.
        let bad_der = [0x05u8, 0x00];
        let bad_blob = CryptDataBlob {
            cb_data: bad_der.len() as u32,
            pb_data: bad_der.as_ptr() as *mut u8,
        };
        assert_eq!(
            CertSetCertificateContextProperty(
                leaf_ctx,
                CERT_ENHKEY_USAGE_PROP_ID,
                0,
                &bad_blob as *const CryptDataBlob as *const c_void,
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), 0x8009_310B);

        // 3. Restrict leaf via CERT_ENHKEY_USAGE_PROP_ID = {codeSigning}.
        let cs_eku_der = tlv(0x30, &tlv(0x06, oid_cs));
        let cs_blob = CryptDataBlob {
            cb_data: cs_eku_der.len() as u32,
            pb_data: cs_eku_der.as_ptr() as *mut u8,
        };
        assert_eq!(
            CertSetCertificateContextProperty(
                leaf_ctx,
                CERT_ENHKEY_USAGE_PROP_ID,
                0,
                &cs_blob as *const CryptDataBlob as *const c_void,
            ),
            TRUE
        );

        // serverAuth RequestedUsage must now fail with CERT_TRUST_IS_NOT_VALID_FOR_USAGE / CERT_E_WRONG_USAGE.
        let mut ch_srv: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                eng,
                leaf_ctx,
                &verify_ft as *const u64 as *const c_void,
                std::ptr::null_mut(),
                cp_srv.as_ptr() as *const c_void,
                0,
                std::ptr::null_mut(),
                &mut ch_srv,
            ),
            TRUE
        );
        assert_ne!(
            std::ptr::read_unaligned((ch_srv as *const u8).add(4) as *const u32) & 0x10,
            0
        );
        let mut st_base = CertChainPolicyStatus {
            cb_size: std::mem::size_of::<CertChainPolicyStatus>() as u32,
            dw_error: 0,
            l_chain_index: -1,
            l_element_index: -1,
            pv_extra_policy_status: std::ptr::null_mut(),
        };
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_BASE as *const u8,
                ch_srv,
                std::ptr::null(),
                &mut st_base as *mut CertChainPolicyStatus as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(st_base.dw_error, 0x800B_0110); // CERT_E_WRONG_USAGE
        CertFreeCertificateChain(ch_srv);

        // SSL policy even WITHOUT pChainPara must enforce CERT_ENHKEY_USAGE_PROP_ID.
        let mut ch_nopara: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                eng,
                leaf_ctx,
                &verify_ft as *const u64 as *const c_void,
                std::ptr::null_mut(),
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                &mut ch_nopara,
            ),
            TRUE
        );
        let mut st_ssl = CertChainPolicyStatus {
            cb_size: std::mem::size_of::<CertChainPolicyStatus>() as u32,
            dw_error: 0,
            l_chain_index: -1,
            l_element_index: -1,
            pv_extra_policy_status: std::ptr::null_mut(),
        };
        assert_eq!(
            CertVerifyCertificateChainPolicy(
                CERT_CHAIN_POLICY_SSL as *const u8,
                ch_nopara,
                std::ptr::null(),
                &mut st_ssl as *mut CertChainPolicyStatus as *mut c_void,
            ),
            TRUE
        );
        assert_eq!(st_ssl.dw_error, 0x800B_0110); // CERT_E_WRONG_USAGE
        CertFreeCertificateChain(ch_nopara);

        // codeSigning RequestedUsage must still succeed.
        let mut ch_cs: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                eng,
                leaf_ctx,
                &verify_ft as *const u64 as *const c_void,
                std::ptr::null_mut(),
                cp_cs.as_ptr() as *const c_void,
                0,
                std::ptr::null_mut(),
                &mut ch_cs,
            ),
            TRUE
        );
        assert_eq!(std::ptr::read_unaligned((ch_cs as *const u8).add(4) as *const u32), 0);
        CertFreeCertificateChain(ch_cs);

        // 4. Disjoint DER EKU ({serverAuth}) + CERT_ENHKEY_USAGE_PROP_ID ({codeSigning})
        // intersects to empty -> fails BOTH serverAuth and codeSigning!
        let srv_leaf_ctx = CertCreateCertificateContext(
            X509_ASN_ENCODING,
            srv_eku_leaf_der.as_ptr(),
            srv_eku_leaf_der.len() as u32,
        );
        assert_eq!(
            CertSetCertificateContextProperty(
                srv_leaf_ctx,
                CERT_ENHKEY_USAGE_PROP_ID,
                0,
                &cs_blob as *const CryptDataBlob as *const c_void,
            ),
            TRUE
        );
        for cp in [&cp_srv, &cp_cs] {
            let mut ch_disj: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                CertGetCertificateChain(
                    eng,
                    srv_leaf_ctx,
                    &verify_ft as *const u64 as *const c_void,
                    std::ptr::null_mut(),
                    cp.as_ptr() as *const c_void,
                    0,
                    std::ptr::null_mut(),
                    &mut ch_disj,
                ),
                TRUE
            );
            assert_ne!(
                std::ptr::read_unaligned((ch_disj as *const u8).add(4) as *const u32) & 0x10,
                0,
                "disjoint DER EKU and CERT_ENHKEY_USAGE_PROP_ID must intersect to empty"
            );
            CertFreeCertificateChain(ch_disj);
        }

        // 5. Empty CERT_ENHKEY_USAGE_PROP_ID (SEQUENCE {}) forbids all usages.
        let empty_eku = tlv(0x30, &[]);
        let empty_blob = CryptDataBlob {
            cb_data: empty_eku.len() as u32,
            pb_data: empty_eku.as_ptr() as *mut u8,
        };
        assert_eq!(
            CertSetCertificateContextProperty(
                leaf_ctx,
                CERT_ENHKEY_USAGE_PROP_ID,
                0,
                &empty_blob as *const CryptDataBlob as *const c_void,
            ),
            TRUE
        );
        let mut ch_empty: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                eng,
                leaf_ctx,
                &verify_ft as *const u64 as *const c_void,
                std::ptr::null_mut(),
                cp_cs.as_ptr() as *const c_void,
                0,
                std::ptr::null_mut(),
                &mut ch_empty,
            ),
            TRUE
        );
        assert_ne!(
            std::ptr::read_unaligned((ch_empty as *const u8).add(4) as *const u32) & 0x10,
            0
        );
        CertFreeCertificateChain(ch_empty);

        // 6. CERT_ENHKEY_USAGE_PROP_ID set on a trusted root CA in hExclusiveRoot restricts
        // chains terminating at that root.
        let restricted_root_st =
            CertOpenStore(CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, std::ptr::null());
        let mut root_ctx: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertAddEncodedCertificateToStore(
                restricted_root_st,
                X509_ASN_ENCODING,
                root_der.as_ptr(),
                root_der.len() as u32,
                4,
                &mut root_ctx,
            ),
            TRUE
        );
        assert_eq!(
            CertSetCertificateContextProperty(
                root_ctx,
                CERT_ENHKEY_USAGE_PROP_ID,
                0,
                &cs_blob as *const CryptDataBlob as *const c_void,
            ),
            TRUE
        );
        CertFreeCertificateContext(root_ctx);
        let mut rcfg = [0u8; 0x58];
        std::ptr::write_unaligned(rcfg.as_mut_ptr() as *mut u32, rcfg.len() as u32);
        std::ptr::write_unaligned(
            rcfg.as_mut_ptr().add(0x40) as *mut *mut c_void,
            restricted_root_st,
        );
        let mut reng: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertCreateCertificateChainEngine(rcfg.as_ptr() as *const c_void, &mut reng),
            TRUE
        );
        let clean_leaf = CertCreateCertificateContext(
            X509_ASN_ENCODING,
            no_eku_leaf_der.as_ptr(),
            no_eku_leaf_der.len() as u32,
        );
        let mut ch_root_eku: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertGetCertificateChain(
                reng,
                clean_leaf,
                &verify_ft as *const u64 as *const c_void,
                std::ptr::null_mut(),
                cp_srv.as_ptr() as *const c_void,
                0,
                std::ptr::null_mut(),
                &mut ch_root_eku,
            ),
            TRUE
        );
        assert_ne!(
            std::ptr::read_unaligned((ch_root_eku as *const u8).add(4) as *const u32) & 0x10,
            0,
            "root CA CERT_ENHKEY_USAGE_PROP_ID={{codeSigning}} must reject serverAuth"
        );
        CertFreeCertificateChain(ch_root_eku);
        CertFreeCertificateContext(clean_leaf);
        CertFreeCertificateChainEngine(reng);
        CertCloseStore(restricted_root_st, 0);

        CertFreeCertificateContext(srv_leaf_ctx);
        CertFreeCertificateContext(leaf_ctx);
        CertFreeCertificateChainEngine(eng);
        CertCloseStore(root_st, 0);
    }
}

#[test]
fn x509_object_identifier_decodes_and_encodes_multibyte_first_subid() {
    use super::asn1::X509_OBJECT_IDENTIFIER;

    unsafe {
        // DER 06 03 88 37 03 == OID "2.999.3" (first subid 40*2 + 999 = 1079 = 0x88 0x37).
        let oid_der: [u8; 5] = [0x06, 0x03, 0x88, 0x37, 0x03];
        let mut out_ptr: *mut c_void = std::ptr::null_mut();
        let mut out_len: u32 = 0;
        assert_eq!(
            CryptDecodeObjectEx(
                X509_ASN_ENCODING,
                X509_OBJECT_IDENTIFIER as *const u8,
                oid_der.as_ptr(),
                oid_der.len() as u32,
                0x8000, // CRYPT_DECODE_ALLOC_FLAG
                std::ptr::null(),
                &mut out_ptr as *mut *mut c_void as *mut c_void,
                &mut out_len,
            ),
            TRUE
        );
        let psz = std::ptr::read_unaligned(out_ptr as *const *const u8);
        assert_eq!(crate::strings::from_ansi(psz), "2.999.3");
        crate::kernel32::memory::LocalFree(out_ptr);

        // Round-trip encode "2.999.3" back to DER 06 03 88 37 03.
        let oid_c = b"2.999.3\0";
        let in_ptr = oid_c.as_ptr();
        let mut enc_buf = [0u8; 32];
        let mut enc_len = enc_buf.len() as u32;
        assert_eq!(
            CryptEncodeObjectEx(
                X509_ASN_ENCODING,
                X509_OBJECT_IDENTIFIER as *const u8,
                &in_ptr as *const *const u8 as *const c_void,
                0,
                std::ptr::null(),
                enc_buf.as_mut_ptr() as *mut c_void,
                &mut enc_len,
            ),
            TRUE
        );
        assert_eq!(&enc_buf[..enc_len as usize], &oid_der);

        // Truncated multi-byte subidentifier must be rejected with CRYPT_E_ASN1_BADTAG.
        let bad_oid_der: [u8; 3] = [0x06, 0x01, 0x88];
        let mut bad_ptr: *mut c_void = std::ptr::null_mut();
        let mut bad_len: u32 = 0;
        assert_eq!(
            CryptDecodeObjectEx(
                X509_ASN_ENCODING,
                X509_OBJECT_IDENTIFIER as *const u8,
                bad_oid_der.as_ptr(),
                bad_oid_der.len() as u32,
                0x8000,
                std::ptr::null(),
                &mut bad_ptr as *mut *mut c_void as *mut c_void,
                &mut bad_len,
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), 0x8009_310B);
    }
}

#[test]
fn lookup_cert_private_key_and_chain_orders_issuers_and_excludes_unrelated_store_certs() {
    use super::asn1::encode_der_tlv as tlv;
    use super::store::CERT_STORE_PROV_MEMORY;

    let pk_der = rustls::pki_types::PrivateKeyDer::Pkcs8(
        rustls::pki_types::PrivatePkcs8KeyDer::from(
            crate::misc::secur32::tests::TEST_LEAF_KEY_PKCS8_DER.to_vec(),
        ),
    );
    let key = crate::net_tls::crypto_provider()
        .key_provider
        .load_private_key(pk_der)
        .expect("load Ed25519 key");
    let spki = key.public_key().expect("spki").as_ref().to_vec();
    let alg = tlv(0x30, &tlv(0x06, &[0x2B, 0x65, 0x70]));
    let mk_dn = |cn: &str| {
        let mut atv = tlv(0x06, &[0x55, 0x04, 0x03]);
        atv.extend_from_slice(&tlv(0x0C, cn.as_bytes()));
        tlv(0x30, &tlv(0x31, &tlv(0x30, &atv)))
    };
    let sign_cert = |serial: u8, subj: &str, iss: &str, is_ca: bool| -> Vec<u8> {
        let mut val = tlv(0x17, b"240101000000Z");
        val.extend_from_slice(&tlv(0x17, b"350101000000Z"));
        let mut bc = tlv(0x06, &[0x55, 0x1D, 0x13]);
        bc.extend_from_slice(&tlv(0x01, &[0xFF]));
        let bc_v = if is_ca { tlv(0x01, &[0xFF]) } else { Vec::new() };
        bc.extend_from_slice(&tlv(0x04, &tlv(0x30, &bc_v)));
        let mut tbs_body = tlv(0xA0, &tlv(0x02, &[0x02]));
        tbs_body.extend_from_slice(&tlv(0x02, &[serial]));
        tbs_body.extend_from_slice(&alg);
        tbs_body.extend_from_slice(&mk_dn(iss));
        tbs_body.extend_from_slice(&tlv(0x30, &val));
        tbs_body.extend_from_slice(&mk_dn(subj));
        tbs_body.extend_from_slice(&spki);
        tbs_body.extend_from_slice(&tlv(0xA3, &tlv(0x30, &tlv(0x30, &bc))));
        let tbs = tlv(0x30, &tbs_body);
        let sig = key
            .choose_scheme(&[rustls::SignatureScheme::ED25519])
            .unwrap()
            .sign(&tbs)
            .unwrap();
        let mut sb = vec![0u8];
        sb.extend_from_slice(&sig);
        let mut body = tbs;
        body.extend_from_slice(&alg);
        body.extend_from_slice(&tlv(0x03, &sb));
        tlv(0x30, &body)
    };

    let root = sign_cert(1, "TlsOrderRoot", "TlsOrderRoot", true);
    let inter = sign_cert(2, "TlsOrderInter", "TlsOrderRoot", true);
    let leaf = sign_cert(3, "TlsOrderLeaf", "TlsOrderInter", false);
    let unrelated_leaf = sign_cert(4, "UnrelatedIdentity", "UnrelatedCA", false);
    let unrelated_ca = sign_cert(5, "UnrelatedCA", "UnrelatedCA", true);

    unsafe {
        // 1. Store inserted out of order with unrelated certs: [leaf, unrelated_leaf, root, unrelated_ca, inter]
        //    MUST return exact RFC 5246 §7.4.2 order [leaf, inter, root].
        let st = CertOpenStore(CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, std::ptr::null());
        let mut leaf_ctx: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertAddEncodedCertificateToStore(st, X509_ASN_ENCODING, leaf.as_ptr(), leaf.len() as u32, 4, &mut leaf_ctx),
            TRUE
        );
        for extra in [&unrelated_leaf, &root, &unrelated_ca, &inter] {
            assert_eq!(
                CertAddEncodedCertificateToStore(st, X509_ASN_ENCODING, extra.as_ptr(), extra.len() as u32, 4, std::ptr::null_mut()),
                TRUE
            );
        }
        assert!(super::attach_cert_private_key_pkcs8(
            leaf_ctx,
            crate::misc::secur32::tests::TEST_LEAF_KEY_PKCS8_DER.to_vec()
        ));
        let (chain, _key) = super::lookup_cert_private_key_and_chain(leaf_ctx).expect("key + chain");
        assert_eq!(
            chain,
            vec![leaf.clone(), inter.clone(), root.clone()],
            "TLS cert chain must be ordered [leaf, intermediate, root] and exclude unrelated store certs"
        );
        CertFreeCertificateContext(leaf_ctx);
        CertCloseStore(st, 0);

        // 2. Store without root CA: [leaf, unrelated_leaf, inter] MUST return [leaf, inter]
        //    (preserving intermediate while excluding unrelated certs).
        let st2 = CertOpenStore(CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, std::ptr::null());
        let mut leaf_ctx2: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CertAddEncodedCertificateToStore(st2, X509_ASN_ENCODING, leaf.as_ptr(), leaf.len() as u32, 4, &mut leaf_ctx2),
            TRUE
        );
        for extra in [&unrelated_leaf, &inter] {
            assert_eq!(
                CertAddEncodedCertificateToStore(st2, X509_ASN_ENCODING, extra.as_ptr(), extra.len() as u32, 4, std::ptr::null_mut()),
                TRUE
            );
        }
        assert!(super::attach_cert_private_key_pkcs8(
            leaf_ctx2,
            crate::misc::secur32::tests::TEST_LEAF_KEY_PKCS8_DER.to_vec()
        ));
        let (chain2, _) = super::lookup_cert_private_key_and_chain(leaf_ctx2).expect("key + chain2");
        assert_eq!(chain2, vec![leaf, inter]);
        CertFreeCertificateContext(leaf_ctx2);
        CertCloseStore(st2, 0);
    }
}

#[test]
fn cert_collection_store_and_enhanced_key_usage() {
    use super::asn1::encode_der_tlv as tlv;
    use super::store::{
        CERT_ENHKEY_USAGE_PROP_ID, CERT_STORE_PROV_COLLECTION, CERT_STORE_PROV_MEMORY,
        CRYPT_E_NOT_FOUND,
    };

    let pk_der = rustls::pki_types::PrivateKeyDer::Pkcs8(
        rustls::pki_types::PrivatePkcs8KeyDer::from(
            crate::misc::secur32::tests::TEST_LEAF_KEY_PKCS8_DER.to_vec(),
        ),
    );
    let key = crate::net_tls::crypto_provider()
        .key_provider
        .load_private_key(pk_der)
        .unwrap();
    let spki = key.public_key().unwrap().as_ref().to_vec();
    let alg = tlv(0x30, &tlv(0x06, &[0x2B, 0x65, 0x70]));
    let mk_dn = |cn: &str| {
        let mut atv = tlv(0x06, &[0x55, 0x04, 0x03]);
        atv.extend_from_slice(&tlv(0x0C, cn.as_bytes()));
        tlv(0x30, &tlv(0x31, &tlv(0x30, &atv)))
    };
    let make_cert = |serial: u8, cn: &str, eku_oid_ders: Option<&[&[u8]]>| -> Vec<u8> {
        let mut val = tlv(0x17, b"240101000000Z");
        val.extend_from_slice(&tlv(0x17, b"350101000000Z"));
        let mut tbs_body = tlv(0xA0, &tlv(0x02, &[0x02]));
        tbs_body.extend_from_slice(&tlv(0x02, &[serial]));
        tbs_body.extend_from_slice(&alg);
        tbs_body.extend_from_slice(&mk_dn(cn));
        tbs_body.extend_from_slice(&tlv(0x30, &val));
        tbs_body.extend_from_slice(&mk_dn(cn));
        tbs_body.extend_from_slice(&spki);
        if let Some(oids) = eku_oid_ders {
            let mut seq_inner = Vec::new();
            for o in oids {
                seq_inner.extend_from_slice(&tlv(0x06, o));
            }
            let eku_val = tlv(0x30, &seq_inner);
            let mut ext = tlv(0x06, &[0x55, 0x1D, 0x25]);
            ext.extend_from_slice(&tlv(0x04, &eku_val));
            tbs_body.extend_from_slice(&tlv(0xA3, &tlv(0x30, &tlv(0x30, &ext))));
        }
        let tbs = tlv(0x30, &tbs_body);
        let sig = key
            .choose_scheme(&[rustls::SignatureScheme::ED25519])
            .unwrap()
            .sign(&tbs)
            .unwrap();
        let mut sb = vec![0u8];
        sb.extend_from_slice(&sig);
        let mut body = tbs;
        body.extend_from_slice(&alg);
        body.extend_from_slice(&tlv(0x03, &sb));
        tlv(0x30, &body)
    };

    // Server Auth (1.3.6.1.5.5.7.3.1) and Code Signing (1.3.6.1.5.5.7.3.3)
    const OID_SERVER_AUTH: &[u8] = &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01];
    const OID_CODE_SIGN: &[u8] = &[0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x03];
    let cert_no_eku = make_cert(10, "CollLowPrio", None);
    let cert_with_eku = make_cert(11, "CollHighPrio", Some(&[OID_SERVER_AUTH, OID_CODE_SIGN]));

    unsafe {
        assert_usage_intersection(&cert_no_eku, &cert_with_eku);
        // 1. Collection store aggregates siblings in descending dwPriority order and retains sibling lifetime.
        let coll = CertOpenStore(CERT_STORE_PROV_COLLECTION as *const u8, 0, 0, 0, std::ptr::null());
        assert!(!coll.is_null());
        let st_low = CertOpenStore(CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, std::ptr::null());
        let st_high = CertOpenStore(CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, std::ptr::null());
        assert_eq!(
            CertAddEncodedCertificateToStore(st_low, X509_ASN_ENCODING, cert_no_eku.as_ptr(), cert_no_eku.len() as u32, 4, std::ptr::null_mut()),
            TRUE
        );
        assert_eq!(
            CertAddEncodedCertificateToStore(st_high, X509_ASN_ENCODING, cert_with_eku.as_ptr(), cert_with_eku.len() as u32, 4, std::ptr::null_mut()),
            TRUE
        );
        // Non-collection store rejects CertAddStoreToCollection.
        assert_eq!(CertAddStoreToCollection(st_low, st_high, 0, 0), FALSE);
        // Add low priority first, then high priority -> high priority enumerated first!
        assert_eq!(CertAddStoreToCollection(coll, st_low, 0, 1), TRUE);
        assert_eq!(CertAddStoreToCollection(coll, st_high, 0, 10), TRUE);
        // Caller closes sibling handles; collection still owns references.
        assert_eq!(CertCloseStore(st_low, 0), TRUE);
        assert_eq!(CertCloseStore(st_high, 0), TRUE);

        let mut names = Vec::new();
        let mut cur = std::ptr::null_mut();
        loop {
            cur = CertEnumCertificatesInStore(coll, cur);
            if cur.is_null() {
                break;
            }
            let mut buf = [0u8; 64];
            let _ = CertGetNameStringA(cur, 4, 0, std::ptr::null_mut(), buf.as_mut_ptr(), 64);
            names.push(crate::strings::from_ansi(buf.as_ptr()));
        }
        assert_eq!(names, vec!["CollHighPrio", "CollLowPrio"]);

        // 1b. Collection with no CERT_PHYSICAL_STORE_ADD_ENABLE_FLAG sibling rejects additions;
        //     with add-enabled siblings, additions route to the highest-priority add-enabled sibling
        //     and persist in that sibling after the collection closes.
        let cert_added = make_cert(12, "CollAddedToSib", None);
        assert_eq!(
            CertAddEncodedCertificateToStore(coll, X509_ASN_ENCODING, cert_added.as_ptr(), cert_added.len() as u32, 4, std::ptr::null_mut()),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_ACCESS_DENIED);

        let st_ro_top = CertOpenStore(CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, std::ptr::null());
        let st_rw_low = CertOpenStore(CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, std::ptr::null());
        let st_rw_mid = CertOpenStore(CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, std::ptr::null());
        assert_eq!(CertAddStoreToCollection(coll, st_ro_top, 0 /* read-only */, 50), TRUE);
        assert_eq!(CertAddStoreToCollection(coll, st_rw_low, 1 /* ADD_ENABLE */, 5), TRUE);
        assert_eq!(CertAddStoreToCollection(coll, st_rw_mid, 1 /* ADD_ENABLE */, 20), TRUE);

        assert_eq!(
            CertAddEncodedCertificateToStore(coll, X509_ASN_ENCODING, cert_added.as_ptr(), cert_added.len() as u32, 4, std::ptr::null_mut()),
            TRUE
        );
        assert_eq!(CertCloseStore(coll, 0), TRUE);

        // Must have been routed to st_rw_mid (highest-priority add-enabled sibling) and survive collection close.
        let c_mid = CertEnumCertificatesInStore(st_rw_mid, std::ptr::null_mut());
        assert!(!c_mid.is_null(), "added cert must persist in highest-priority add-enabled sibling");
        let mut mid_name = [0u8; 64];
        let _ = CertGetNameStringA(c_mid, 4, 0, std::ptr::null_mut(), mid_name.as_mut_ptr(), 64);
        assert_eq!(crate::strings::from_ansi(mid_name.as_ptr()), "CollAddedToSib");
        assert!(CertEnumCertificatesInStore(st_rw_mid, c_mid).is_null());
        assert!(CertEnumCertificatesInStore(st_ro_top, std::ptr::null_mut()).is_null());
        assert!(CertEnumCertificatesInStore(st_rw_low, std::ptr::null_mut()).is_null());
        assert_eq!(CertCloseStore(st_ro_top, 0), TRUE);
        assert_eq!(CertCloseStore(st_rw_low, 0), TRUE);
        assert_eq!(CertCloseStore(st_rw_mid, 0), TRUE);
        // Re-open dummy coll handle so cleanup at bottom remains valid.
        let coll = CertOpenStore(CERT_STORE_PROV_COLLECTION as *const u8, 0, 0, 0, std::ptr::null());

        // 2. CertGetEnhancedKeyUsage on cert with NO EKU -> cUsageIdentifier = 0, last_error = CRYPT_E_NOT_FOUND.
        let c0 = CertCreateCertificateContext(X509_ASN_ENCODING, cert_no_eku.as_ptr(), cert_no_eku.len() as u32);
        assert!(!c0.is_null());
        let mut cb = 0u32;
        assert_eq!(CertGetEnhancedKeyUsage(c0, 0, std::ptr::null_mut(), &mut cb), TRUE);
        assert_eq!(cb, 16);
        assert_eq!(crate::teb::last_error(), CRYPT_E_NOT_FOUND);
        let mut buf0 = vec![0u8; cb as usize];
        assert_eq!(CertGetEnhancedKeyUsage(c0, 0, buf0.as_mut_ptr() as *mut c_void, &mut cb), TRUE);
        assert_eq!(crate::teb::last_error(), CRYPT_E_NOT_FOUND);
        let u0 = std::ptr::read_unaligned(buf0.as_ptr() as *const CertEnhkeyUsage);
        assert_eq!(u0.c_usage_identifier, 0);

        // 3. CertGetEnhancedKeyUsage on cert WITH EKU extension -> 2 OIDs; intersection with property -> 1 OID.
        let c1 = CertCreateCertificateContext(X509_ASN_ENCODING, cert_with_eku.as_ptr(), cert_with_eku.len() as u32);
        assert!(!c1.is_null());
        let mut cb1 = 0u32;
        assert_eq!(CertGetEnhancedKeyUsage(c1, 0, std::ptr::null_mut(), &mut cb1), TRUE);
        assert!(cb1 > 16);
        assert_eq!(crate::teb::last_error(), 0);
        // Too-small buffer -> ERROR_MORE_DATA.
        let mut small = [0u8; 8];
        let mut small_cb = 8u32;
        assert_eq!(CertGetEnhancedKeyUsage(c1, 0, small.as_mut_ptr() as *mut c_void, &mut small_cb), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_MORE_DATA);
        assert_eq!(small_cb, cb1);

        let mut buf1 = vec![0u8; cb1 as usize];
        assert_eq!(CertGetEnhancedKeyUsage(c1, 0, buf1.as_mut_ptr() as *mut c_void, &mut cb1), TRUE);
        let u1 = std::ptr::read_unaligned(buf1.as_ptr() as *const CertEnhkeyUsage);
        assert_eq!(u1.c_usage_identifier, 2);
        assert_eq!(crate::strings::from_ansi(*u1.rgpsz_usage_identifier), "1.3.6.1.5.5.7.3.1");
        assert_eq!(crate::strings::from_ansi(*u1.rgpsz_usage_identifier.add(1)), "1.3.6.1.5.5.7.3.3");

        // Attach EKU property restricting to Code Signing only -> default flag intersects to 1 OID; EXT_ONLY returns 2.
        let prop_der = tlv(0x30, &tlv(0x06, OID_CODE_SIGN));
        let prop_blob = CryptDataBlob { cb_data: prop_der.len() as u32, pb_data: prop_der.as_ptr() };
        assert_eq!(
            CertSetCertificateContextProperty(c1, CERT_ENHKEY_USAGE_PROP_ID, 0, &prop_blob as *const _ as *const c_void),
            TRUE
        );
        let mut cb2 = 0u32;
        assert_eq!(CertGetEnhancedKeyUsage(c1, 0, std::ptr::null_mut(), &mut cb2), TRUE);
        let mut buf2 = vec![0u8; cb2 as usize];
        assert_eq!(CertGetEnhancedKeyUsage(c1, 0, buf2.as_mut_ptr() as *mut c_void, &mut cb2), TRUE);
        let u2 = std::ptr::read_unaligned(buf2.as_ptr() as *const CertEnhkeyUsage);
        assert_eq!(u2.c_usage_identifier, 1);
        assert_eq!(crate::strings::from_ansi(*u2.rgpsz_usage_identifier), "1.3.6.1.5.5.7.3.3");

        let mut cb_ext = 0u32;
        assert_eq!(CertGetEnhancedKeyUsage(c1, 0x2, std::ptr::null_mut(), &mut cb_ext), TRUE);
        let mut buf_ext = vec![0u8; cb_ext as usize];
        assert_eq!(CertGetEnhancedKeyUsage(c1, 0x2, buf_ext.as_mut_ptr() as *mut c_void, &mut cb_ext), TRUE);
        let u_ext = std::ptr::read_unaligned(buf_ext.as_ptr() as *const CertEnhkeyUsage);
        assert_eq!(u_ext.c_usage_identifier, 2);

        CertFreeCertificateContext(c0);
        CertFreeCertificateContext(c1);
        CertCloseStore(coll, 0);
    }
}

#[test]
fn crypt_import_public_key_info_end_to_end_capi_and_cng() {
    use super::asn1::{RSA_CSP_PUBLICKEYBLOB, X509_CERT};
    use test_vectors::{RSA1024_LEAF_SHA256_DER, RSA2048_CA_DER, RSA2048_LEAF_SHA1_DER};
    use crate::advapi32::{
        CryptAcquireContextW, CryptCreateHash, CryptDecrypt, CryptDestroyHash, CryptDestroyKey,
        CryptEncrypt, CryptExportKey, CryptGenKey, CryptGetKeyParam, CryptHashData,
        CryptReleaseContext, CryptSignHashW, CryptVerifySignatureA, CryptVerifySignatureW,
    };
    use crate::misc::bcrypt::{
        BCryptDestroyKey, BCryptDestroySecret, BCryptExportKey, BCryptFinalizeKeyPair,
        BCryptGenerateKeyPair, BCryptSecretAgreement, BCryptSignHash, BCryptVerifySignature,
    };
    use crate::misc::wintrust::{CertPublicKeyInfo, CryptAlgId, CryptBitBlob};

    const PROV_RSA_AES: u32 = 24;
    const CRYPT_VERIFYCONTEXT: u32 = 0xF000_0000;
    const CRYPT_EXPORTABLE: u32 = 0x0000_0001;
    const CRYPT_ENCODE_ALLOC_FLAG: u32 = 0x0000_8000;
    const CRYPT_DECODE_ALLOC_FLAG: u32 = 0x0000_8000;
    const AT_KEYEXCHANGE: u32 = 1;
    const AT_SIGNATURE: u32 = 2;
    const PUBLICKEYBLOB: u32 = 6;
    const KP_ALGID: u32 = 7;
    const KP_KEYLEN: u32 = 9;
    const CALG_SHA1: u32 = 0x0000_8004;
    const CALG_SHA_256: u32 = 0x0000_800C;
    const CALG_RSA_SIGN: u32 = 0x0000_2400;
    const CALG_RSA_KEYX: u32 = 0x0000_A400;
    const CALG_DES: u32 = 0x0000_6601;
    const NTE_BAD_DATA: u32 = 0x8009_0005;
    const NTE_BAD_SIGNATURE: u32 = 0x8009_0006;
    const NTE_BAD_ALGID: u32 = 0x8009_0008;
    const CRYPT_E_ASN1_EOD: u32 = 0x8009_3102;
    const CRYPT_E_ASN1_LARGE: u32 = 0x8009_3105;
    const CRYPT_E_ASN1_BADTAG: u32 = 0x8009_310B;
    const CRYPT_OID_INFO_PUBKEY_ENCRYPT_KEY_FLAG: u32 = 0x4000_0000;
    const CRYPT_OID_INFO_PUBKEY_SIGN_KEY_FLAG: u32 = 0x8000_0000;
    const BCRYPT_PAD_PKCS1: u32 = 0x0000_0002;
    const BCRYPT_ECDSA_P256_ALG_HANDLE: *mut c_void = 0x0000_02E1usize as *mut c_void;
    const BCRYPT_ECDH_P256_ALG_HANDLE: *mut c_void = 0x0000_02A1usize as *mut c_void;
    const SENTINEL_HKEY: usize = 0xDEAD_BEEF_CAFE_0001;
    const SENTINEL_BKEY: *mut c_void = 0xDEAD_BEEF_CAFE_0002usize as *mut c_void;

    #[repr(C)]
    struct CertSignedContentInfo {
        to_be_signed: CryptDataBlob,
        signature_algorithm: CryptAlgId,
        signature: CryptBitBlob,
    }
    #[repr(C)]
    struct BcryptPkcs1PaddingInfo {
        psz_alg_id: *const u16,
    }

    unsafe {
        let mut hprov: usize = 0;
        assert_eq!(
            CryptAcquireContextW(
                &mut hprov,
                std::ptr::null(),
                std::ptr::null(),
                PROV_RSA_AES,
                CRYPT_VERIFYCONTEXT,
            ),
            TRUE
        );

        // 1. Real X.509 RSA-2048 CA cert -> CryptImportPublicKeyInfo -> verify CA self-signature,
        //    RSA-1024 SHA-256 leaf signature, and RSA-2048 SHA-1 leaf signature via CAPI, plus
        //    CryptExportKey(PUBLICKEYBLOB) -> CryptEncodeObjectEx(RSA_CSP_PUBLICKEYBLOB) round-trip.
        let ca_ctx = CertCreateCertificateContext(
            X509_ASN_ENCODING,
            RSA2048_CA_DER.as_ptr(),
            RSA2048_CA_DER.len() as u32,
        );
        assert!(!ca_ctx.is_null());
        let ca_cert = std::ptr::read_unaligned(ca_ctx as *const CertContext);
        let ca_spki_ptr = std::ptr::addr_of!((*ca_cert.p_cert_info).subject_public_key_info)
            as *const c_void;

        let mut h_ca_key: usize = 0;
        assert_eq!(
            CryptImportPublicKeyInfo(hprov, X509_ASN_ENCODING, ca_spki_ptr, &mut h_ca_key),
            TRUE
        );
        assert_ne!(h_ca_key, 0);

        // Default aiKeyAlg is CALG_RSA_KEYX and key length is 2048 bits.
        let mut alg_id = 0u32;
        let mut param_len = 4u32;
        assert_eq!(
            CryptGetKeyParam(
                h_ca_key,
                KP_ALGID,
                &mut alg_id as *mut u32 as *mut u8,
                &mut param_len,
                0,
            ),
            TRUE
        );
        assert_eq!(alg_id, CALG_RSA_KEYX);
        let mut key_bits = 0u32;
        param_len = 4;
        assert_eq!(
            CryptGetKeyParam(
                h_ca_key,
                KP_KEYLEN,
                &mut key_bits as *mut u32 as *mut u8,
                &mut param_len,
                0,
            ),
            TRUE
        );
        assert_eq!(key_bits, 2048);

        // Export PUBLICKEYBLOB -> re-encode as DER RSAPublicKey -> byte-for-byte match with cert SPKI.
        let mut pub_blob_len = 0u32;
        assert_eq!(
            CryptExportKey(
                h_ca_key,
                0,
                PUBLICKEYBLOB,
                0,
                std::ptr::null_mut(),
                &mut pub_blob_len,
            ),
            TRUE
        );
        let mut pub_blob = vec![0u8; pub_blob_len as usize];
        assert_eq!(
            CryptExportKey(
                h_ca_key,
                0,
                PUBLICKEYBLOB,
                0,
                pub_blob.as_mut_ptr(),
                &mut pub_blob_len,
            ),
            TRUE
        );
        let mut reencoded_ptr: *mut u8 = std::ptr::null_mut();
        let mut reencoded_len = 0u32;
        assert_eq!(
            CryptEncodeObjectEx(
                X509_ASN_ENCODING,
                RSA_CSP_PUBLICKEYBLOB as *const u8,
                pub_blob.as_ptr() as *const c_void,
                CRYPT_ENCODE_ALLOC_FLAG,
                std::ptr::null(),
                &mut reencoded_ptr as *mut *mut u8 as *mut c_void,
                &mut reencoded_len,
            ),
            TRUE
        );
        let copy_ca_spki = || std::ptr::read_unaligned(ca_spki_ptr as *const CertPublicKeyInfo);
        let ca_spki = copy_ca_spki();
        assert_eq!(
            std::slice::from_raw_parts(reencoded_ptr, reencoded_len as usize),
            std::slice::from_raw_parts(ca_spki.public_key.pb_data, ca_spki.public_key.cb_data as usize)
        );
        crate::kernel32::memory::LocalFree(reencoded_ptr as *mut c_void);

        // Verify all three certificates signed by RSA2048_CA_DER (CA self-signed SHA-256,
        // RSA1024 leaf SHA-256, RSA2048 leaf SHA-1) with CryptVerifySignatureW/A.
        for &(cert_der, hash_alg) in &[
            (RSA2048_CA_DER, CALG_SHA_256),
            (RSA1024_LEAF_SHA256_DER, CALG_SHA_256),
            (RSA2048_LEAF_SHA1_DER, CALG_SHA1),
        ] {
            let mut signed_ptr: *mut CertSignedContentInfo = std::ptr::null_mut();
            let mut signed_len = 0u32;
            assert_eq!(
                CryptDecodeObjectEx(
                    X509_ASN_ENCODING,
                    X509_CERT as *const u8,
                    cert_der.as_ptr(),
                    cert_der.len() as u32,
                    CRYPT_DECODE_ALLOC_FLAG,
                    std::ptr::null(),
                    &mut signed_ptr as *mut _ as *mut c_void,
                    &mut signed_len,
                ),
                TRUE
            );
            let sci = std::ptr::read_unaligned(signed_ptr);
            let mut h_hash: usize = 0;
            assert_eq!(CryptCreateHash(hprov, hash_alg, 0, 0, &mut h_hash), TRUE);
            assert_eq!(
                CryptHashData(h_hash, sci.to_be_signed.pb_data, sci.to_be_signed.cb_data, 0),
                TRUE
            );
            assert_eq!(
                CryptVerifySignatureW(
                    h_hash,
                    sci.signature.pb_data,
                    sci.signature.cb_data,
                    h_ca_key,
                    std::ptr::null(),
                    0,
                ),
                TRUE
            );
            assert_eq!(
                CryptVerifySignatureA(
                    h_hash,
                    sci.signature.pb_data,
                    sci.signature.cb_data,
                    h_ca_key,
                    std::ptr::null(),
                    0,
                ),
                TRUE
            );
            // Flipping a single signature bit MUST fail with NTE_BAD_SIGNATURE.
            let mut bad_sig = std::slice::from_raw_parts(
                sci.signature.pb_data,
                sci.signature.cb_data as usize,
            )
            .to_vec();
            bad_sig[0] ^= 0x01;
            assert_eq!(
                CryptVerifySignatureW(
                    h_hash,
                    bad_sig.as_ptr(),
                    bad_sig.len() as u32,
                    h_ca_key,
                    std::ptr::null(),
                    0,
                ),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), NTE_BAD_SIGNATURE);
            assert_eq!(CryptDestroyHash(h_hash), TRUE);
            crate::kernel32::memory::LocalFree(signed_ptr as *mut c_void);
        }
        assert_eq!(CryptDestroyKey(h_ca_key), TRUE);

        // 2. CryptImportPublicKeyInfoEx with forced aiKeyAlg = CALG_RSA_SIGN + PKCS_7_ASN_ENCODING
        let mut h_sign_key: usize = 0;
        assert_eq!(
            CryptImportPublicKeyInfoEx(
                hprov,
                X509_ASN_ENCODING | PKCS_7_ASN_ENCODING,
                ca_spki_ptr,
                CALG_RSA_SIGN,
                0,
                std::ptr::null_mut(),
                &mut h_sign_key,
            ),
            TRUE
        );
        alg_id = 0;
        param_len = 4;
        assert_eq!(
            CryptGetKeyParam(
                h_sign_key,
                KP_ALGID,
                &mut alg_id as *mut u32 as *mut u8,
                &mut param_len,
                0,
            ),
            TRUE
        );
        assert_eq!(alg_id, CALG_RSA_SIGN);
        let mut sign_blob_len = 0u32;
        assert_eq!(
            CryptExportKey(h_sign_key, 0, PUBLICKEYBLOB, 0, std::ptr::null_mut(), &mut sign_blob_len),
            TRUE
        );
        let mut sign_blob = vec![0u8; sign_blob_len as usize];
        assert_eq!(
            CryptExportKey(h_sign_key, 0, PUBLICKEYBLOB, 0, sign_blob.as_mut_ptr(), &mut sign_blob_len),
            TRUE
        );
        assert_eq!(u32::from_le_bytes(sign_blob[4..8].try_into().unwrap()), CALG_RSA_SIGN);
        assert_eq!(CryptDestroyKey(h_sign_key), TRUE);

        // PKCS_7_ASN_ENCODING alone is also accepted.
        let mut h_pkcs7_key: usize = 0;
        assert_eq!(
            CryptImportPublicKeyInfo(hprov, PKCS_7_ASN_ENCODING, ca_spki_ptr, &mut h_pkcs7_key),
            TRUE
        );
        assert_eq!(CryptDestroyKey(h_pkcs7_key), TRUE);

        // Non-RSA aiKeyAlg override (CALG_DES) must fail with NTE_BAD_ALGID and preserve *phKey.
        let mut h_bad_alg = SENTINEL_HKEY;
        assert_eq!(
            CryptImportPublicKeyInfoEx(
                hprov,
                X509_ASN_ENCODING,
                ca_spki_ptr,
                CALG_DES,
                0,
                std::ptr::null_mut(),
                &mut h_bad_alg,
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), NTE_BAD_ALGID);
        assert_eq!(h_bad_alg, SENTINEL_HKEY);

        // 3. Generated 2048-bit CAPI RSA keypair -> PUBLICKEYBLOB -> DER SPKI ->
        //    CryptImportPublicKeyInfo -> CryptVerifySignature + CryptEncrypt/CryptDecrypt round-trip.
        let mut h_gen_sign: usize = 0;
        assert_eq!(
            CryptGenKey(hprov, AT_SIGNATURE, (2048 << 16) | CRYPT_EXPORTABLE, &mut h_gen_sign),
            TRUE
        );
        let mut h_gen_xchg: usize = 0;
        assert_eq!(
            CryptGenKey(hprov, AT_KEYEXCHANGE, (2048 << 16) | CRYPT_EXPORTABLE, &mut h_gen_xchg),
            TRUE
        );
        for &(h_priv, oid_z) in &[
            (h_gen_sign, b"1.2.840.113549.1.1.10\0".as_slice()), // RSASSA-PSS OID
            (h_gen_xchg, b"1.2.840.113549.1.1.7\0".as_slice()),  // RSAES-OAEP OID
        ] {
            let mut blen = 0u32;
            assert_eq!(CryptExportKey(h_priv, 0, PUBLICKEYBLOB, 0, std::ptr::null_mut(), &mut blen), TRUE);
            let mut blob = vec![0u8; blen as usize];
            assert_eq!(CryptExportKey(h_priv, 0, PUBLICKEYBLOB, 0, blob.as_mut_ptr(), &mut blen), TRUE);
            let mut der_ptr: *mut u8 = std::ptr::null_mut();
            let mut der_len = 0u32;
            assert_eq!(
                CryptEncodeObjectEx(
                    X509_ASN_ENCODING,
                    RSA_CSP_PUBLICKEYBLOB as *const u8,
                    blob.as_ptr() as *const c_void,
                    CRYPT_ENCODE_ALLOC_FLAG,
                    std::ptr::null(),
                    &mut der_ptr as *mut *mut u8 as *mut c_void,
                    &mut der_len,
                ),
                TRUE
            );
            let spki = CertPublicKeyInfo {
                algorithm: CryptAlgId {
                    psz_obj_id: oid_z.as_ptr(),
                    parameters: CryptDataBlob { cb_data: 0, pb_data: std::ptr::null() },
                },
                public_key: CryptBitBlob {
                    cb_data: der_len,
                    pb_data: der_ptr,
                    c_unused_bits: 0,
                },
            };
            let mut h_imp: usize = 0;
            assert_eq!(
                CryptImportPublicKeyInfo(
                    hprov,
                    X509_ASN_ENCODING,
                    &spki as *const _ as *const c_void,
                    &mut h_imp,
                ),
                TRUE
            );
            if h_priv == h_gen_sign {
                let mut h_h: usize = 0;
                assert_eq!(CryptCreateHash(hprov, CALG_SHA_256, 0, 0, &mut h_h), TRUE);
                assert_eq!(CryptHashData(h_h, b"spki capi verify".as_ptr(), 16, 0), TRUE);
                let mut slen = 0u32;
                assert_eq!(CryptSignHashW(h_h, AT_SIGNATURE, std::ptr::null(), 0, std::ptr::null_mut(), &mut slen), TRUE);
                let mut sig = vec![0u8; slen as usize];
                assert_eq!(CryptSignHashW(h_h, AT_SIGNATURE, std::ptr::null(), 0, sig.as_mut_ptr(), &mut slen), TRUE);
                assert_eq!(CryptVerifySignatureW(h_h, sig.as_ptr(), slen, h_imp, std::ptr::null(), 0), TRUE);
                assert_eq!(CryptDestroyHash(h_h), TRUE);
            } else {
                let mut buf = vec![0u8; 256];
                let msg = b"encrypt with imported SPKI";
                buf[..msg.len()].copy_from_slice(msg);
                let mut dlen = msg.len() as u32;
                assert_eq!(CryptEncrypt(h_imp, 0, TRUE, 0, buf.as_mut_ptr(), &mut dlen, 256), TRUE);
                assert_eq!(dlen, 256);
                assert_eq!(CryptDecrypt(h_gen_xchg, 0, TRUE, 0, buf.as_mut_ptr(), &mut dlen), TRUE);
                assert_eq!(&buf[..dlen as usize], msg);
            }
            assert_eq!(CryptDestroyKey(h_imp), TRUE);
            crate::kernel32::memory::LocalFree(der_ptr as *mut c_void);
        }
        assert_eq!(CryptDestroyKey(h_gen_sign), TRUE);
        assert_eq!(CryptDestroyKey(h_gen_xchg), TRUE);

        // 4. Unaligned CERT_PUBLIC_KEY_INFO struct (+1 byte offset) and unaligned *phKey (+1 offset).
        let spki_sz = std::mem::size_of::<CertPublicKeyInfo>();
        let mut unaligned_spki = vec![0u8; spki_sz + 3];
        std::ptr::write_unaligned(unaligned_spki.as_mut_ptr().add(1) as *mut CertPublicKeyInfo, copy_ca_spki());
        let mut unaligned_key_buf = [0u8; std::mem::size_of::<usize>() + 3];
        assert_eq!(
            CryptImportPublicKeyInfo(
                hprov,
                X509_ASN_ENCODING,
                unaligned_spki.as_ptr().add(1) as *const c_void,
                unaligned_key_buf.as_mut_ptr().add(1) as *mut usize,
            ),
            TRUE
        );
        let h_unaligned = std::ptr::read_unaligned(unaligned_key_buf.as_ptr().add(1) as *const usize);
        assert_ne!(h_unaligned, 0);
        assert_eq!(CryptDestroyKey(h_unaligned), TRUE);

        // 5. Error & edge cases (every failure must preserve *phKey and set exact GetLastError).
        let mut h_out = SENTINEL_HKEY;
        assert_eq!(CryptImportPublicKeyInfo(hprov, X509_ASN_ENCODING, std::ptr::null(), &mut h_out), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        assert_eq!(h_out, SENTINEL_HKEY);

        assert_eq!(CryptImportPublicKeyInfo(hprov, X509_ASN_ENCODING, ca_spki_ptr, std::ptr::null_mut()), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

        // Encoding check runs BEFORE provider check (matches Windows / Wine encode.c tests).
        assert_eq!(CryptImportPublicKeyInfo(0, 0, ca_spki_ptr, &mut h_out), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
        assert_eq!(h_out, SENTINEL_HKEY);

        assert_eq!(CryptImportPublicKeyInfo(hprov, 0, ca_spki_ptr, &mut h_out), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
        assert_eq!(h_out, SENTINEL_HKEY);

        assert_eq!(CryptImportPublicKeyInfo(hprov, 2 /* X509_NDR_ENCODING */, ca_spki_ptr, &mut h_out), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
        assert_eq!(h_out, SENTINEL_HKEY);

        // Zero or invalid HCRYPTPROV with valid encoding -> ERROR_INVALID_PARAMETER.
        assert_eq!(CryptImportPublicKeyInfo(0, X509_ASN_ENCODING, ca_spki_ptr, &mut h_out), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        assert_eq!(h_out, SENTINEL_HKEY);

        assert_eq!(CryptImportPublicKeyInfo(0x1234_5678, X509_ASN_ENCODING, ca_spki_ptr, &mut h_out), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        assert_eq!(h_out, SENTINEL_HKEY);

        // Released HCRYPTPROV handle -> ERROR_INVALID_PARAMETER and preserve *phKey.
        let mut h_released: usize = 0;
        assert_eq!(
            CryptAcquireContextW(
                &mut h_released,
                std::ptr::null(),
                std::ptr::null(),
                PROV_RSA_AES,
                CRYPT_VERIFYCONTEXT,
            ),
            TRUE
        );
        assert_eq!(CryptReleaseContext(h_released, 0), TRUE);
        assert_eq!(CryptImportPublicKeyInfo(h_released, X509_ASN_ENCODING, ca_spki_ptr, &mut h_out), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        assert_eq!(h_out, SENTINEL_HKEY);

        // Unknown algorithm OID -> ERROR_FILE_NOT_FOUND.
        let mut bad_oid_spki = copy_ca_spki();
        bad_oid_spki.algorithm.psz_obj_id = b"1.2.3.4.5.99\0".as_ptr();
        assert_eq!(
            CryptImportPublicKeyInfo(hprov, X509_ASN_ENCODING, &bad_oid_spki as *const _ as *const c_void, &mut h_out),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
        assert_eq!(h_out, SENTINEL_HKEY);

        // Known non-RSA CAPI OIDs (DSA / DH) -> NTE_BAD_ALGID.
        for oid_z in [b"1.2.840.10040.4.1\0".as_slice(), b"1.2.840.113549.1.3.1\0".as_slice()] {
            let mut non_rsa = copy_ca_spki();
            non_rsa.algorithm.psz_obj_id = oid_z.as_ptr();
            assert_eq!(
                CryptImportPublicKeyInfo(hprov, X509_ASN_ENCODING, &non_rsa as *const _ as *const c_void, &mut h_out),
                FALSE
            );
            assert_eq!(crate::teb::last_error(), NTE_BAD_ALGID);
            assert_eq!(h_out, SENTINEL_HKEY);
        }

        // ECC OID with uncompressed EC point (0x04 || X || Y) -> CRYPT_E_ASN1_BADTAG (even with hProv=0).
        let fake_ec_pt = [0x04u8; 65];
        let p256_param_der = encode_der_tlv(0x06, &[0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07]);
        let ecc_spki_dummy = CertPublicKeyInfo {
            algorithm: CryptAlgId {
                psz_obj_id: b"1.2.840.10045.2.1\0".as_ptr(),
                parameters: CryptDataBlob {
                    cb_data: p256_param_der.len() as u32,
                    pb_data: p256_param_der.as_ptr(),
                },
            },
            public_key: CryptBitBlob {
                cb_data: fake_ec_pt.len() as u32,
                pb_data: fake_ec_pt.as_ptr(),
                c_unused_bits: 0,
            },
        };
        assert_eq!(
            CryptImportPublicKeyInfo(0, X509_ASN_ENCODING, &ecc_spki_dummy as *const _ as *const c_void, &mut h_out),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), CRYPT_E_ASN1_BADTAG);
        assert_eq!(h_out, SENTINEL_HKEY);

        // Empty PublicKey (cbData = 0) -> CRYPT_E_ASN1_EOD.
        let mut empty_spki = copy_ca_spki();
        empty_spki.public_key.cb_data = 0;
        empty_spki.public_key.pb_data = std::ptr::null();
        assert_eq!(
            CryptImportPublicKeyInfo(hprov, X509_ASN_ENCODING, &empty_spki as *const _ as *const c_void, &mut h_out),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), CRYPT_E_ASN1_EOD);
        assert_eq!(h_out, SENTINEL_HKEY);

        // Non-zero cbData with null pbData -> ERROR_INVALID_PARAMETER.
        let mut null_pk_spki = copy_ca_spki();
        null_pk_spki.public_key.pb_data = std::ptr::null();
        assert_eq!(
            CryptImportPublicKeyInfo(hprov, X509_ASN_ENCODING, &null_pk_spki as *const _ as *const c_void, &mut h_out),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

        // Null pszObjId with non-empty PublicKey -> ERROR_INVALID_PARAMETER.
        let mut null_oid_spki = copy_ca_spki();
        null_oid_spki.algorithm.psz_obj_id = std::ptr::null();
        assert_eq!(
            CryptImportPublicKeyInfo(hprov, X509_ASN_ENCODING, &null_oid_spki as *const _ as *const c_void, &mut h_out),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

        // Malformed DER public key variants
        let rsa_oid = b"1.2.840.113549.1.1.1\0";
        let mk_rsa_spki = |bytes: &[u8]| CertPublicKeyInfo {
            algorithm: CryptAlgId {
                psz_obj_id: rsa_oid.as_ptr(),
                parameters: CryptDataBlob { cb_data: 0, pb_data: std::ptr::null() },
            },
            public_key: CryptBitBlob {
                cb_data: bytes.len() as u32,
                pb_data: bytes.as_ptr(),
                c_unused_bits: 0,
            },
        };
        // Wrong outer tag -> CRYPT_E_ASN1_BADTAG
        let bad_tag_der = [0x04u8, 0x04, 1, 2, 3, 4];
        let s = mk_rsa_spki(&bad_tag_der);
        assert_eq!(CryptImportPublicKeyInfo(hprov, X509_ASN_ENCODING, &s as *const _ as *const c_void, &mut h_out), FALSE);
        assert_eq!(crate::teb::last_error(), CRYPT_E_ASN1_BADTAG);
        // Truncated SEQUENCE -> CRYPT_E_ASN1_EOD
        let trunc_der = [0x30u8, 0x20, 0x02, 0x08, 0x01, 0x02];
        let s = mk_rsa_spki(&trunc_der);
        assert_eq!(CryptImportPublicKeyInfo(hprov, X509_ASN_ENCODING, &s as *const _ as *const c_void, &mut h_out), FALSE);
        assert_eq!(crate::teb::last_error(), CRYPT_E_ASN1_EOD);
        // Missing exponent INTEGER -> CRYPT_E_ASN1_EOD
        let one_int = encode_der_tlv(0x30, &encode_der_tlv(0x02, &[0x01, 0x02, 0x03, 0x04, 0x05, 0x06, 0x07, 0x08]));
        let s = mk_rsa_spki(&one_int);
        assert_eq!(CryptImportPublicKeyInfo(hprov, X509_ASN_ENCODING, &s as *const _ as *const c_void, &mut h_out), FALSE);
        assert_eq!(crate::teb::last_error(), CRYPT_E_ASN1_EOD);
        // Wrong child tag -> CRYPT_E_ASN1_BADTAG
        let bad_child = encode_der_tlv(
            0x30,
            &[encode_der_tlv(0x04, &[1, 2, 3, 4, 5, 6, 7, 8]), encode_der_tlv(0x02, &[0x03])].concat(),
        );
        let s = mk_rsa_spki(&bad_child);
        assert_eq!(CryptImportPublicKeyInfo(hprov, X509_ASN_ENCODING, &s as *const _ as *const c_void, &mut h_out), FALSE);
        assert_eq!(crate::teb::last_error(), CRYPT_E_ASN1_BADTAG);
        // Oversized (>32-bit) public exponent -> CRYPT_E_ASN1_LARGE
        let big_exp = encode_der_tlv(
            0x30,
            &[
                encode_der_tlv(0x02, &[0x00, 0xC1, 2, 3, 4, 5, 6, 7, 8]),
                encode_der_tlv(0x02, &[0x01, 0x00, 0x00, 0x00, 0x01]),
            ]
            .concat(),
        );
        let s = mk_rsa_spki(&big_exp);
        assert_eq!(CryptImportPublicKeyInfo(hprov, X509_ASN_ENCODING, &s as *const _ as *const c_void, &mut h_out), FALSE);
        assert_eq!(crate::teb::last_error(), CRYPT_E_ASN1_LARGE);
        // Tiny 32-bit modulus (<64-bit minimum in CAPI) -> NTE_BAD_DATA
        let tiny_mod = encode_der_tlv(
            0x30,
            &[encode_der_tlv(0x02, &[0x01, 0x02, 0x03, 0x04]), encode_der_tlv(0x02, &[0x01, 0x00, 0x01])].concat(),
        );
        let s = mk_rsa_spki(&tiny_mod);
        assert_eq!(CryptImportPublicKeyInfo(hprov, X509_ASN_ENCODING, &s as *const _ as *const c_void, &mut h_out), FALSE);
        assert_eq!(crate::teb::last_error(), NTE_BAD_DATA);
        assert_eq!(h_out, SENTINEL_HKEY);

        // 6. CryptImportPublicKeyInfoEx2 (CNG): RSA cert verification + ECDSA P-256 + ECDH P-256 + errors.
        let mut bkey_rsa: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CryptImportPublicKeyInfoEx2(
                X509_ASN_ENCODING,
                ca_spki_ptr,
                CRYPT_OID_INFO_PUBKEY_SIGN_KEY_FLAG,
                std::ptr::null_mut(),
                &mut bkey_rsa,
            ),
            TRUE
        );
        assert!(!bkey_rsa.is_null());
        // Verify RSA2048_CA_DER self-signature using BCryptVerifySignature!
        let mut ca_sci_ptr: *mut CertSignedContentInfo = std::ptr::null_mut();
        let mut ca_sci_len = 0u32;
        assert_eq!(
            CryptDecodeObjectEx(
                X509_ASN_ENCODING,
                X509_CERT as *const u8,
                RSA2048_CA_DER.as_ptr(),
                RSA2048_CA_DER.len() as u32,
                CRYPT_DECODE_ALLOC_FLAG,
                std::ptr::null(),
                &mut ca_sci_ptr as *mut _ as *mut c_void,
                &mut ca_sci_len,
            ),
            TRUE
        );
        let ca_sci = std::ptr::read_unaligned(ca_sci_ptr);
        let mut tbs_sha256 = crate::misc::bcrypt::Digest::Sha256.hash(std::slice::from_raw_parts(
            ca_sci.to_be_signed.pb_data,
            ca_sci.to_be_signed.cb_data as usize,
        ));
        // CryptDecodeObjectEx(X509_CERT) reversed signature to LE for CAPI; CNG expects BE.
        let mut sig_be = std::slice::from_raw_parts(
            ca_sci.signature.pb_data,
            ca_sci.signature.cb_data as usize,
        )
        .to_vec();
        sig_be.reverse();
        let sha256_w = crate::strings::to_wide_z("SHA256");
        let mut pad = BcryptPkcs1PaddingInfo { psz_alg_id: sha256_w.as_ptr() };
        assert_eq!(
            BCryptVerifySignature(
                bkey_rsa,
                &mut pad as *mut _ as *mut c_void,
                tbs_sha256.as_mut_ptr(),
                tbs_sha256.len() as u32,
                sig_be.as_mut_ptr(),
                sig_be.len() as u32,
                BCRYPT_PAD_PKCS1,
            ),
            0
        );
        assert_eq!(BCryptDestroyKey(bkey_rsa), 0);
        crate::kernel32::memory::LocalFree(ca_sci_ptr as *mut c_void);

        // ECDSA P-256 keypair -> X.509 ECC SPKI -> CryptImportPublicKeyInfoEx2 -> BCryptVerifySignature.
        let mut h_ec_priv: *mut c_void = std::ptr::null_mut();
        assert_eq!(BCryptGenerateKeyPair(BCRYPT_ECDSA_P256_ALG_HANDLE, &mut h_ec_priv, 256, 0), 0);
        assert_eq!(BCryptFinalizeKeyPair(h_ec_priv, 0), 0);
        let ecc_pub_w = crate::strings::to_wide_z("ECCPUBLICBLOB");
        let mut ecc_blob_len = 0u32;
        assert_eq!(
            BCryptExportKey(
                h_ec_priv,
                std::ptr::null_mut(),
                ecc_pub_w.as_ptr(),
                std::ptr::null_mut(),
                0,
                &mut ecc_blob_len,
                0,
            ),
            0
        );
        let mut ecc_blob = vec![0u8; ecc_blob_len as usize];
        assert_eq!(
            BCryptExportKey(
                h_ec_priv,
                std::ptr::null_mut(),
                ecc_pub_w.as_ptr(),
                ecc_blob.as_mut_ptr(),
                ecc_blob_len,
                &mut ecc_blob_len,
                0,
            ),
            0
        );
        assert_eq!(ecc_blob.len(), 8 + 64);
        let mut sec1_pt = Vec::with_capacity(65);
        sec1_pt.push(0x04);
        sec1_pt.extend_from_slice(&ecc_blob[8..]);
        let ec_spki = CertPublicKeyInfo {
            algorithm: CryptAlgId {
                psz_obj_id: b"1.2.840.10045.2.1\0".as_ptr(),
                parameters: CryptDataBlob {
                    cb_data: p256_param_der.len() as u32,
                    pb_data: p256_param_der.as_ptr(),
                },
            },
            public_key: CryptBitBlob {
                cb_data: sec1_pt.len() as u32,
                pb_data: sec1_pt.as_ptr(),
                c_unused_bits: 0,
            },
        };
        let mut bkey_ecdsa: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CryptImportPublicKeyInfoEx2(
                X509_ASN_ENCODING,
                &ec_spki as *const _ as *const c_void,
                0,
                std::ptr::null_mut(),
                &mut bkey_ecdsa,
            ),
            TRUE
        );
        let mut msg_hash = crate::misc::bcrypt::Digest::Sha256.hash(b"cng ecdsa spki import");
        let mut ec_sig_len = 0u32;
        assert_eq!(
            BCryptSignHash(
                h_ec_priv,
                std::ptr::null_mut(),
                msg_hash.as_mut_ptr(),
                msg_hash.len() as u32,
                std::ptr::null_mut(),
                0,
                &mut ec_sig_len,
                0,
            ),
            0
        );
        let mut ec_sig = vec![0u8; ec_sig_len as usize];
        assert_eq!(
            BCryptSignHash(
                h_ec_priv,
                std::ptr::null_mut(),
                msg_hash.as_mut_ptr(),
                msg_hash.len() as u32,
                ec_sig.as_mut_ptr(),
                ec_sig_len,
                &mut ec_sig_len,
                0,
            ),
            0
        );
        assert_eq!(
            BCryptVerifySignature(
                bkey_ecdsa,
                std::ptr::null_mut(),
                msg_hash.as_mut_ptr(),
                msg_hash.len() as u32,
                ec_sig.as_mut_ptr(),
                ec_sig_len,
                0,
            ),
            0
        );
        assert_eq!(BCryptDestroyKey(bkey_ecdsa), 0);
        assert_eq!(BCryptDestroyKey(h_ec_priv), 0);

        // ECC P-256 with CRYPT_OID_INFO_PUBKEY_ENCRYPT_KEY_FLAG -> usable ECDH public key!
        let mut bkey_ecdh_pub: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CryptImportPublicKeyInfoEx2(
                X509_ASN_ENCODING,
                &ec_spki as *const _ as *const c_void,
                CRYPT_OID_INFO_PUBKEY_ENCRYPT_KEY_FLAG,
                std::ptr::null_mut(),
                &mut bkey_ecdh_pub,
            ),
            TRUE
        );
        let mut h_ecdh_priv: *mut c_void = std::ptr::null_mut();
        assert_eq!(BCryptGenerateKeyPair(BCRYPT_ECDH_P256_ALG_HANDLE, &mut h_ecdh_priv, 256, 0), 0);
        assert_eq!(BCryptFinalizeKeyPair(h_ecdh_priv, 0), 0);
        let mut h_secret: *mut c_void = std::ptr::null_mut();
        assert_eq!(BCryptSecretAgreement(h_ecdh_priv, bkey_ecdh_pub, &mut h_secret, 0), 0);
        assert_eq!(BCryptDestroySecret(h_secret), 0);
        assert_eq!(BCryptDestroyKey(h_ecdh_priv), 0);
        assert_eq!(BCryptDestroyKey(bkey_ecdh_pub), 0);

        // ECDSA P-384 and P-521 end-to-end SPKI -> CryptImportPublicKeyInfoEx2 -> BCryptVerifySignature.
        for &(alg_h, bits, oid_val) in &[
            (0x0000_02F1usize as *mut c_void, 384u32, &[0x2B, 0x81, 0x04, 0x00, 0x22][..]),
            (0x0000_0301usize as *mut c_void, 521u32, &[0x2B, 0x81, 0x04, 0x00, 0x23][..]),
        ] {
            let mut h_p: *mut c_void = std::ptr::null_mut();
            assert_eq!(BCryptGenerateKeyPair(alg_h, &mut h_p, bits, 0), 0);
            assert_eq!(BCryptFinalizeKeyPair(h_p, 0), 0);
            let mut bl = 0u32;
            assert_eq!(BCryptExportKey(h_p, std::ptr::null_mut(), ecc_pub_w.as_ptr(), std::ptr::null_mut(), 0, &mut bl, 0), 0);
            let mut eb = vec![0u8; bl as usize];
            assert_eq!(BCryptExportKey(h_p, std::ptr::null_mut(), ecc_pub_w.as_ptr(), eb.as_mut_ptr(), bl, &mut bl, 0), 0);
            let mut pt = Vec::with_capacity(1 + eb.len() - 8);
            pt.push(0x04);
            pt.extend_from_slice(&eb[8..]);
            let param_der = encode_der_tlv(0x06, oid_val);
            let spki_n = CertPublicKeyInfo {
                algorithm: CryptAlgId {
                    psz_obj_id: b"1.2.840.10045.2.1\0".as_ptr(),
                    parameters: CryptDataBlob { cb_data: param_der.len() as u32, pb_data: param_der.as_ptr() },
                },
                public_key: CryptBitBlob { cb_data: pt.len() as u32, pb_data: pt.as_ptr(), c_unused_bits: 0 },
            };
            let mut h_pub_n: *mut c_void = std::ptr::null_mut();
            assert_eq!(
                CryptImportPublicKeyInfoEx2(X509_ASN_ENCODING, &spki_n as *const _ as *const c_void, 0, std::ptr::null_mut(), &mut h_pub_n),
                TRUE
            );
            let mut digest_n = crate::misc::bcrypt::Digest::Sha384.hash(b"cng p384/p521 verify");
            let mut sl = 0u32;
            assert_eq!(BCryptSignHash(h_p, std::ptr::null_mut(), digest_n.as_mut_ptr(), digest_n.len() as u32, std::ptr::null_mut(), 0, &mut sl, 0), 0);
            let mut sbuf = vec![0u8; sl as usize];
            assert_eq!(BCryptSignHash(h_p, std::ptr::null_mut(), digest_n.as_mut_ptr(), digest_n.len() as u32, sbuf.as_mut_ptr(), sl, &mut sl, 0), 0);
            assert_eq!(BCryptVerifySignature(h_pub_n, std::ptr::null_mut(), digest_n.as_mut_ptr(), digest_n.len() as u32, sbuf.as_mut_ptr(), sl, 0), 0);
            assert_eq!(BCryptDestroyKey(h_pub_n), 0);
            assert_eq!(BCryptDestroyKey(h_p), 0);
        }

        // CryptImportPublicKeyInfoEx2 error cases (preserve *phKey)
        let mut bkey_out = SENTINEL_BKEY;
        assert_eq!(CryptImportPublicKeyInfoEx2(X509_ASN_ENCODING, std::ptr::null(), 0, std::ptr::null_mut(), &mut bkey_out), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        assert_eq!(bkey_out, SENTINEL_BKEY);

        assert_eq!(CryptImportPublicKeyInfoEx2(X509_ASN_ENCODING, ca_spki_ptr, 0, std::ptr::null_mut(), std::ptr::null_mut()), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);

        assert_eq!(
            CryptImportPublicKeyInfoEx2(0, ca_spki_ptr, 0, std::ptr::null_mut(), &mut bkey_out),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
        assert_eq!(bkey_out, SENTINEL_BKEY);

        assert_eq!(
            CryptImportPublicKeyInfoEx2(
                X509_ASN_ENCODING,
                &empty_spki as *const _ as *const c_void,
                0,
                std::ptr::null_mut(),
                &mut bkey_out,
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), CRYPT_E_ASN1_EOD);
        assert_eq!(bkey_out, SENTINEL_BKEY);

        assert_eq!(
            CryptImportPublicKeyInfoEx2(
                X509_ASN_ENCODING,
                &bad_oid_spki as *const _ as *const c_void,
                0,
                std::ptr::null_mut(),
                &mut bkey_out,
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), NTE_BAD_ALGID);
        assert_eq!(bkey_out, SENTINEL_BKEY);

        // Truncated uncompressed ECC point -> NTE_BAD_DATA
        let short_ec_pt = [0x04u8; 33];
        let short_ec_spki = CertPublicKeyInfo {
            algorithm: CryptAlgId {
                psz_obj_id: b"1.2.840.10045.2.1\0".as_ptr(),
                parameters: CryptDataBlob { cb_data: p256_param_der.len() as u32, pb_data: p256_param_der.as_ptr() },
            },
            public_key: CryptBitBlob { cb_data: short_ec_pt.len() as u32, pb_data: short_ec_pt.as_ptr(), c_unused_bits: 0 },
        };
        assert_eq!(
            CryptImportPublicKeyInfoEx2(X509_ASN_ENCODING, &short_ec_spki as *const _ as *const c_void, 0, std::ptr::null_mut(), &mut bkey_out),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), NTE_BAD_DATA);
        assert_eq!(bkey_out, SENTINEL_BKEY);

        // Compressed ECC point (0x02 ...) -> NTE_BAD_ALGID
        let mut comp_pt = [0x02u8; 33];
        comp_pt[1] = 0x11;
        let comp_ec_spki = CertPublicKeyInfo {
            algorithm: CryptAlgId {
                psz_obj_id: b"1.2.840.10045.2.1\0".as_ptr(),
                parameters: CryptDataBlob {
                    cb_data: p256_param_der.len() as u32,
                    pb_data: p256_param_der.as_ptr(),
                },
            },
            public_key: CryptBitBlob {
                cb_data: comp_pt.len() as u32,
                pb_data: comp_pt.as_ptr(),
                c_unused_bits: 0,
            },
        };
        assert_eq!(
            CryptImportPublicKeyInfoEx2(
                X509_ASN_ENCODING,
                &comp_ec_spki as *const _ as *const c_void,
                0,
                std::ptr::null_mut(),
                &mut bkey_out,
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), NTE_BAD_ALGID);
        assert_eq!(bkey_out, SENTINEL_BKEY);

        CertFreeCertificateContext(ca_ctx);
        assert_eq!(CryptReleaseContext(hprov, 0), TRUE);
    }
}

#[test]
fn cert_store_providers_find_types_and_msg_params_zero_stubs() {
    use super::store::{
        CERT_FIND_CERT_ID, CERT_FIND_ENHKEY_USAGE, CERT_FIND_HAS_PRIVATE_KEY,
        CERT_FIND_KEY_IDENTIFIER, CERT_FIND_PROPERTY, CERT_FIND_PUBKEY_MD5_HASH,
        CERT_FIND_SIGNATURE_HASH, CERT_FRIENDLY_NAME_PROP_ID, CERT_KEY_IDENTIFIER_PROP_ID,
        CERT_QUERY_CONTENT_PKCS7_SIGNED, CERT_SIGNATURE_HASH_PROP_ID, CERT_STORE_PROV_MEMORY,
        CERT_STORE_PROV_MSG, CERT_STORE_PROV_SERIALIZED,
        CERT_SUBJECT_PUBLIC_KEY_MD5_HASH_PROP_ID, CRYPT_E_NOT_FOUND,
    };
    use test_vectors::RSA2048_CA_DER;

    #[repr(C)]
    struct TestCertIdBlob {
        dw_id_choice: u32,
        _pad: u32,
        blob: CryptDataBlob,
    }

    unsafe {
        // 1. CERT_STORE_PROV_SERIALIZED: `\0\0\0\0CERT` header + CERT_CERT_PROP_ID (32) + trailer.
        let mut ser = Vec::new();
        ser.extend_from_slice(b"\0\0\0\0CERT");
        ser.extend_from_slice(&32u32.to_le_bytes()); // CERT_CERT_PROP_ID
        ser.extend_from_slice(&1u32.to_le_bytes());
        ser.extend_from_slice(&(RSA2048_CA_DER.len() as u32).to_le_bytes());
        ser.extend_from_slice(RSA2048_CA_DER);
        ser.extend_from_slice(&[0u8; 12]); // zero trailer
        let ser_blob = CryptDataBlob {
            cb_data: ser.len() as u32,
            pb_data: ser.as_ptr(),
        };
        let st = CertOpenStore(
            CERT_STORE_PROV_SERIALIZED as *const u8,
            X509_ASN_ENCODING,
            0,
            0,
            &ser_blob as *const _ as *const c_void,
        );
        assert!(!st.is_null(), "CERT_STORE_PROV_SERIALIZED must open valid serialized store");
        let c = CertEnumCertificatesInStore(st, std::ptr::null_mut());
        assert!(!c.is_null(), "serialized store must contain the embedded certificate");

        // Query SIGNATURE_HASH, KEY_IDENTIFIER, and PUBKEY_MD5_HASH properties and find by each.
        let mut sig_len = 0u32;
        assert_eq!(CertGetCertificateContextProperty(c, CERT_SIGNATURE_HASH_PROP_ID, std::ptr::null_mut(), &mut sig_len), TRUE);
        let mut sig_hash = vec![0u8; sig_len as usize];
        assert_eq!(CertGetCertificateContextProperty(c, CERT_SIGNATURE_HASH_PROP_ID, sig_hash.as_mut_ptr() as *mut c_void, &mut sig_len), TRUE);
        let sig_blob = CryptDataBlob { cb_data: sig_len, pb_data: sig_hash.as_ptr() };
        let f_sig = CertFindCertificateInStore(st, X509_ASN_ENCODING, 0, CERT_FIND_SIGNATURE_HASH, &sig_blob as *const _ as *const c_void, std::ptr::null_mut());
        assert!(!f_sig.is_null());
        CertFreeCertificateContext(f_sig);

        let mut ski_len = 0u32;
        assert_eq!(CertGetCertificateContextProperty(c, CERT_KEY_IDENTIFIER_PROP_ID, std::ptr::null_mut(), &mut ski_len), TRUE);
        let mut ski = vec![0u8; ski_len as usize];
        assert_eq!(CertGetCertificateContextProperty(c, CERT_KEY_IDENTIFIER_PROP_ID, ski.as_mut_ptr() as *mut c_void, &mut ski_len), TRUE);
        let ski_blob = CryptDataBlob { cb_data: ski_len, pb_data: ski.as_ptr() };
        let f_ski = CertFindCertificateInStore(st, X509_ASN_ENCODING, 0, CERT_FIND_KEY_IDENTIFIER, &ski_blob as *const _ as *const c_void, std::ptr::null_mut());
        assert!(!f_ski.is_null());
        CertFreeCertificateContext(f_ski);

        // CERT_FIND_CERT_ID (CERT_ID_KEY_IDENTIFIER = 2 and CERT_ID_SHA1_HASH = 3)
        let id_ski = TestCertIdBlob {
            dw_id_choice: 2,
            _pad: 0,
            blob: CryptDataBlob { cb_data: ski_len, pb_data: ski.as_ptr() },
        };
        let f_id = CertFindCertificateInStore(st, X509_ASN_ENCODING, 0, CERT_FIND_CERT_ID, &id_ski as *const _ as *const c_void, std::ptr::null_mut());
        assert!(!f_id.is_null());
        CertFreeCertificateContext(f_id);

        let sha1 = crate::misc::bcrypt::Digest::Sha1.hash(RSA2048_CA_DER);
        let id_sha1 = TestCertIdBlob {
            dw_id_choice: 3,
            _pad: 0,
            blob: CryptDataBlob { cb_data: sha1.len() as u32, pb_data: sha1.as_ptr() },
        };
        let f_id2 = CertFindCertificateInStore(st, X509_ASN_ENCODING, 0, CERT_FIND_CERT_ID, &id_sha1 as *const _ as *const c_void, std::ptr::null_mut());
        assert!(!f_id2.is_null());
        CertFreeCertificateContext(f_id2);

        // CERT_FIND_PUBKEY_MD5_HASH
        let mut pkmd5_len = 0u32;
        assert_eq!(CertGetCertificateContextProperty(c, CERT_SUBJECT_PUBLIC_KEY_MD5_HASH_PROP_ID, std::ptr::null_mut(), &mut pkmd5_len), TRUE);
        let mut pkmd5 = vec![0u8; pkmd5_len as usize];
        assert_eq!(CertGetCertificateContextProperty(c, CERT_SUBJECT_PUBLIC_KEY_MD5_HASH_PROP_ID, pkmd5.as_mut_ptr() as *mut c_void, &mut pkmd5_len), TRUE);
        let pkmd5_blob = CryptDataBlob { cb_data: pkmd5_len, pb_data: pkmd5.as_ptr() };
        let f_pkmd5 = CertFindCertificateInStore(st, X509_ASN_ENCODING, 0, CERT_FIND_PUBKEY_MD5_HASH, &pkmd5_blob as *const _ as *const c_void, std::ptr::null_mut());
        assert!(!f_pkmd5.is_null());
        CertFreeCertificateContext(f_pkmd5);

        // CERT_FIND_PROPERTY & CERT_FIND_HAS_PRIVATE_KEY & CERT_FIND_ENHKEY_USAGE(NULL)
        let prop_missing = CERT_FRIENDLY_NAME_PROP_ID;
        assert!(CertFindCertificateInStore(st, X509_ASN_ENCODING, 0, CERT_FIND_PROPERTY, &prop_missing as *const _ as *const c_void, std::ptr::null_mut()).is_null());
        let fname: Vec<u16> = "CA\0".encode_utf16().collect();
        let fname_blob = CryptDataBlob { cb_data: (fname.len() * 2) as u32, pb_data: fname.as_ptr() as *const u8 };
        assert_eq!(CertSetCertificateContextProperty(c, CERT_FRIENDLY_NAME_PROP_ID, 0, &fname_blob as *const _ as *const c_void), TRUE);
        let f_prop = CertFindCertificateInStore(st, X509_ASN_ENCODING, 0, CERT_FIND_PROPERTY, &prop_missing as *const _ as *const c_void, std::ptr::null_mut());
        assert!(!f_prop.is_null());
        CertFreeCertificateContext(f_prop);

        assert!(CertFindCertificateInStore(st, X509_ASN_ENCODING, 0, CERT_FIND_HAS_PRIVATE_KEY, std::ptr::null(), std::ptr::null_mut()).is_null());
        let f_eku = CertFindCertificateInStore(st, X509_ASN_ENCODING, 0, CERT_FIND_ENHKEY_USAGE, std::ptr::null(), std::ptr::null_mut());
        assert!(!f_eku.is_null());
        CertFreeCertificateContext(f_eku);

        CertFreeCertificateContext(c);
        CertCloseStore(st, 0);

        // 2. Unknown store provider -> NULL + CRYPT_E_NOT_FOUND
        assert!(CertOpenStore(0x00FFusize as *const u8, X509_ASN_ENCODING, 0, 0, std::ptr::null()).is_null());
        assert_eq!(crate::teb::last_error(), CRYPT_E_NOT_FOUND);

        // 3. CERT_STORE_PROV_MSG + CryptMsgGetParam extended params on CryptQueryObject handle
        let sha256_alg = encode_der_tlv(0x30, &[encode_der_tlv(0x06, &[0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x01]), encode_der_tlv(0x05, &[])].concat());
        let rsa_alg = encode_der_tlv(0x30, &[encode_der_tlv(0x06, &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x01]), encode_der_tlv(0x05, &[])].concat());
        let dn = encode_der_tlv(0x30, &encode_der_tlv(0x31, &encode_der_tlv(0x30, &[encode_der_tlv(0x06, &[0x55, 0x04, 0x03]), encode_der_tlv(0x0C, b"TestCA")].concat())));
        let signer_info = encode_der_tlv(
            0x30,
            &[
                encode_der_tlv(0x02, &[0x01]),
                encode_der_tlv(0x30, &[dn, encode_der_tlv(0x02, &[0x01, 0x02])].concat()),
                sha256_alg.clone(),
                rsa_alg,
                encode_der_tlv(0x04, &[0xDE, 0xAD, 0xBE, 0xEF]),
            ]
            .concat(),
        );
        let signed_data = encode_der_tlv(
            0x30,
            &[
                encode_der_tlv(0x02, &[0x01]),
                encode_der_tlv(0x31, &sha256_alg),
                encode_der_tlv(0x30, &encode_der_tlv(0x06, &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x01])),
                encode_der_tlv(0xA0, RSA2048_CA_DER),
                encode_der_tlv(0x31, &signer_info),
            ]
            .concat(),
        );
        let pkcs7 = encode_der_tlv(
            0x30,
            &[
                encode_der_tlv(0x06, &[0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x07, 0x02]),
                encode_der_tlv(0xA0, &signed_data),
            ]
            .concat(),
        );
        let p7_blob = CryptDataBlob { cb_data: pkcs7.len() as u32, pb_data: pkcs7.as_ptr() };
        let mut h_msg: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            CryptQueryObject(
                CERT_QUERY_OBJECT_BLOB,
                &p7_blob as *const _ as *const c_void,
                1 << CERT_QUERY_CONTENT_PKCS7_SIGNED,
                CERT_QUERY_FORMAT_FLAG_BINARY,
                0,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut h_msg,
                std::ptr::null_mut(),
            ),
            TRUE
        );
        assert!(!h_msg.is_null());

        let msg_store = CertOpenStore(CERT_STORE_PROV_MSG as *const u8, X509_ASN_ENCODING, 0, 0, h_msg);
        assert!(!msg_store.is_null());
        let mc = CertEnumCertificatesInStore(msg_store, std::ptr::null_mut());
        assert!(!mc.is_null());
        CertFreeCertificateContext(mc);
        CertCloseStore(msg_store, 0);

        // CMSG_CRL_COUNT_PARAM (13) == 0, CMSG_ENCODED_SIGNER (28), CMSG_SIGNER_CERT_INFO_PARAM (7)
        let mut crl_count = 99u32;
        let mut crl_len = 4u32;
        assert_eq!(CryptMsgGetParam(h_msg, 13, 0, &mut crl_count as *mut _ as *mut c_void, &mut crl_len), TRUE);
        assert_eq!(crl_count, 0);

        let mut enc_len = 0u32;
        assert_eq!(CryptMsgGetParam(h_msg, 28, 0, std::ptr::null_mut(), &mut enc_len), TRUE);
        assert!(enc_len > 0);

        let mut ci_len = 0u32;
        assert_eq!(CryptMsgGetParam(h_msg, 7, 0, std::ptr::null_mut(), &mut ci_len), TRUE);
        assert!(ci_len >= std::mem::size_of::<CertInfo>() as u32);

        let mut bad_len = 0u32;
        assert_eq!(CryptMsgGetParam(h_msg, 999, 0, std::ptr::null_mut(), &mut bad_len), FALSE);
        assert_eq!(crate::teb::last_error(), CRYPT_E_NOT_FOUND);

        assert_eq!(CryptMsgClose(h_msg), TRUE);
        let _ = CERT_STORE_PROV_MEMORY;
    }
}

// Wine 12.0-rc2 dlls/crypt32/tests/chain.c (Copyright 2006 Juan Lang,
// LGPL-2.1-or-later) covers the unflagged exclusive-root configuration.
// The chain policy tests above exercise that layout with an actual root.
#[test]
fn chain_engine_config_requires_a_complete_win64_layout() {
    unsafe {
        let mut storage = [0u8; 89];
        let config = storage.as_mut_ptr().add(1);
        for size in [0x40u32, 0x50, 0x58] {
            config.cast::<u32>().write_unaligned(size);
            let mut engine = std::ptr::null_mut();
            assert_eq!(CertCreateCertificateChainEngine(config.cast(), &mut engine), TRUE);
            assert!(!engine.is_null());
            CertFreeCertificateChainEngine(engine);
        }
        for size in [0u32, 0x3f, 0x41, 0x48, 0x4f, 0x54, 0x59, 0x60] {
            config.cast::<u32>().write_unaligned(size);
            let mut engine = 7usize as *mut c_void;
            assert_eq!(CertCreateCertificateChainEngine(config.cast(), &mut engine), FALSE);
            assert_eq!(crate::teb::last_error(), E_INVALIDARG as u32);
            assert_eq!(engine as usize, 7);
        }
        config.cast::<u32>().write_unaligned(0x40);
        config.add(0x20).cast::<u32>().write_unaligned(1);
        let mut engine = std::ptr::null_mut();
        assert_eq!(CertCreateCertificateChainEngine(config.cast(), &mut engine), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        assert!(engine.is_null());
    }
}

#[test]
fn certificate_identity_validity_and_crl_boundaries() {
    use std::ptr::{addr_of_mut, null};
    unsafe {
        let mut a = [0u8; size_of::<CertInfo>() + 1];
        let mut b = a;
        let a = a.as_mut_ptr().add(1).cast::<CertInfo>();
        let b = b.as_mut_ptr().add(1).cast::<CertInfo>();
        let blob = |s: &[u8]| CryptDataBlob { cb_data: s.len() as u32, pb_data: s.as_ptr() };
        addr_of_mut!((*a).serial_number).write_unaligned(blob(&[9]));
        addr_of_mut!((*b).serial_number).write_unaligned(blob(&[9, 0]));
        addr_of_mut!((*a).issuer).write_unaligned(blob(b"CA"));
        addr_of_mut!((*b).issuer).write_unaligned(blob(b"CA"));
        assert_eq!(CertCompareCertificate(1, a.cast(), b.cast()), TRUE);
        addr_of_mut!((*b).issuer).write_unaligned(blob(b"CB"));
        assert_eq!(CertCompareCertificate(1, a.cast(), b.cast()), FALSE);
        addr_of_mut!((*b).issuer).write_unaligned(blob(b"CA"));
        addr_of_mut!((*b).serial_number).write_unaligned(blob(&[10]));
        assert_eq!(CertCompareCertificate(1, a.cast(), b.cast()), FALSE);
        assert_eq!(CertCompareCertificate(1, null(), b.cast()), FALSE);
        for info in [a, b] {
            addr_of_mut!((*info).not_before).write_unaligned(11);
            addr_of_mut!((*info).not_after).write_unaligned(99);
        }
        assert_eq!(CertVerifyValidityNesting(a.cast(), b.cast()), TRUE);
        addr_of_mut!((*a).not_before).write_unaligned(10);
        assert_eq!(CertVerifyValidityNesting(a.cast(), b.cast()), FALSE);
        addr_of_mut!((*a).not_before).write_unaligned(12);
        addr_of_mut!((*a).not_after).write_unaligned(100);
        assert_eq!(CertVerifyValidityNesting(a.cast(), b.cast()), FALSE);
        assert_eq!(CertVerifyValidityNesting(null(), b.cast()), FALSE);

        let mut crl = [0u8; 65];
        let crl = crl.as_mut_ptr().add(1);
        crl.add(48).cast::<u64>().write_unaligned(11);
        crl.add(56).cast::<u64>().write_unaligned(99);
        for (time, expected) in [(10u64, -1), (11, 0), (88, 0), (99, 0), (100, 1)] {
            let t = (&time as *const u64).cast();
            assert_eq!(CertVerifyCRLTimeValidity(t, crl.cast()), expected);
            assert_eq!(CertVerifyTimeValidity(t, b.cast()), expected);
        }
        crl.add(48).cast::<u64>().write_unaligned(0);
        crl.add(56).cast::<u64>().write_unaligned(0);
        assert_eq!(CertVerifyCRLTimeValidity(null(), crl.cast()), 1);
    }
}

#[test]
fn certificate_attribute_lookups_return_the_original_guest_element() {
    use std::ptr::{null, null_mut};
    unsafe {
        let want = b"2.5.4.3\0".as_ptr();
        let other = b"2.5.4.30\0".as_ptr();
        let mut bytes = [0u8; 97];
        let first = bytes.as_mut_ptr().add(1);
        first.cast::<LPCSTR>().write_unaligned(other);
        first.add(24).cast::<LPCSTR>().write_unaligned(want);
        first.add(48).cast::<LPCSTR>().write_unaligned(want);
        assert_eq!(CertFindAttribute(want, 3, first.cast()), first.add(24).cast());
        assert_eq!(CertFindAttribute(want, 1, first.cast()), null_mut());
        assert_eq!(CertFindAttribute(null(), 2, first.cast()), null_mut());
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        crate::teb::set_last_error(0x4242);
        assert_eq!(CertFindAttribute(null(), 0, null_mut()), null_mut());
        assert_eq!(crate::teb::last_error(), 0x4242);
        first.add(32).cast::<LPCSTR>().write_unaligned(want);
        assert_eq!(CertFindExtension(want, 2, first.cast()), first.add(32).cast());
        let rdns = [
            CertRdn { c_rdn_attr: 0, rg_rdn_attr: null() },
            CertRdn { c_rdn_attr: 2, rg_rdn_attr: first.cast() },
        ];
        let name = CertNameInfo { c_rdn: 2, rg_rdn: rdns.as_ptr() };
        let name_ptr = (&name as *const CertNameInfo).cast();
        assert_eq!(CertFindRDNAttr(want, name_ptr), first.add(32).cast());
        assert_eq!(CertFindRDNAttr(other, name_ptr), first.cast());
        assert_eq!(CertFindRDNAttr(b"2.5.4.99\0".as_ptr(), name_ptr), null_mut());
        assert_eq!(CertFindRDNAttr(null(), name_ptr), null_mut());
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
    }
}

#[test]
fn rsa_metadata_compares_decoded_components_and_raw_bit_counts() {
    use wintrust::{CertPublicKeyInfo, CryptAlgId, CryptBitBlob};
    let info = |bytes: &[u8], unused| CertPublicKeyInfo {
        algorithm: CryptAlgId {
            psz_obj_id: b"1.2.840.113549.1.1.1\0".as_ptr(),
            parameters: CryptDataBlob { cb_data: 0, pb_data: std::ptr::null() },
        },
        public_key: CryptBitBlob {
            cb_data: bytes.len() as u32, pb_data: bytes.as_ptr(), c_unused_bits: unused,
        },
    };
    unsafe {
        let a = info(&[0x30, 7, 2, 2, 0, 0x81, 2, 1, 3], 0);
        let b = info(&[0x30, 6, 2, 1, 0x81, 2, 1, 3], 0);
        let c = info(&[0x30, 7, 2, 2, 0, 0x81, 2, 1, 5], 0);
        let ptr = |key: &CertPublicKeyInfo| (key as *const CertPublicKeyInfo).cast();
        assert_eq!(CertComparePublicKeyInfo(1, ptr(&a), ptr(&b)), TRUE);
        assert_eq!(CertComparePublicKeyInfo(0, ptr(&a), ptr(&b)), FALSE);
        assert_eq!(CertComparePublicKeyInfo(1, ptr(&a), ptr(&c)), FALSE);
        assert_eq!(CertGetPublicKeyLength(1, ptr(&a)), 8);
        assert_eq!(CertGetPublicKeyLength(0, ptr(&a)), 0);
        assert_eq!(crate::teb::last_error(), err::ERROR_FILE_NOT_FOUND);
        let raw = info(&[4, 0x80], 0);
        assert_eq!(CertComparePublicKeyInfo(1, ptr(&raw), ptr(&raw)), TRUE);
        assert_eq!(CertComparePublicKeyInfo(1, ptr(&raw), ptr(&info(&[4, 0x80], 2))), FALSE);
        assert_eq!(CertComparePublicKeyInfo(1, ptr(&a), ptr(&raw)), FALSE);
        assert_eq!(CertGetPublicKeyLength(1, ptr(&raw)), 0);
        assert_eq!(CertGetPublicKeyLength(1, std::ptr::null()), 0);
    }
}

#[test]
fn crypt_oid_enumeration_matches_lookup_and_propagates_stop() {
    use super::decode::{CryptOidInfo, CRYPT_HASH_ALG_OID_GROUP_ID};
    unsafe extern "win64" fn visit(info: *const CryptOidInfo, arg: *mut u32) -> BOOL {
        let info = info.read_unaligned();
        let count = arg.read_unaligned();
        if info.dw_group_id != CRYPT_HASH_ALG_OID_GROUP_ID
            || CertOIDToAlgId(info.psz_oid) != info.dw_value
        {
            arg.write_unaligned(u32::MAX);
            return FALSE;
        }
        arg.write_unaligned(count + 1);
        BOOL::from(count < 2)
    }
    unsafe {
        let alg = 0x800c;
        let oid = CertAlgIdToOID(alg);
        assert_eq!(crate::strings::from_ansi(oid), "2.16.840.1.101.3.4.2.1");
        assert_eq!(CertOIDToAlgId(oid), alg);
        assert_eq!(CertOIDToAlgId(c"9.8.7.6".as_ptr().cast()), 0);
        assert!(CertAlgIdToOID(0xabcd_1234).is_null());
        let cb = visit as *const () as usize;
        crate::register_native_va(cb as u64, cb);
        let mut raw = [0u8; 6];
        let count = raw.as_mut_ptr().add(1).cast::<u32>();
        assert_eq!(
            CryptEnumOIDInfo(CRYPT_HASH_ALG_OID_GROUP_ID, 0, count.cast(), cb),
            FALSE
        );
        assert_eq!(count.read_unaligned(), 3);
        assert_eq!(CryptEnumOIDInfo(0xffff, 0, count.cast(), cb), TRUE);
        assert_eq!(count.read_unaligned(), 3);
        assert_eq!(CryptEnumOIDInfo(0, 0, count.cast(), 0), FALSE);
    }
}

#[test]
fn rdn_text_conversions_do_not_split_short_output() {
    unsafe {
        let data = [0xa5u8, b'A', 0, 0xe9, 0, 0xff];
        let blob = CryptDataBlob {
            cb_data: 4,
            pb_data: data.as_ptr().add(1),
        };
        let p = std::ptr::addr_of!(blob).cast();
        let mut raw = [0xccu8; 8];
        let w = raw.as_mut_ptr().add(1).cast::<u16>();
        assert_eq!(CertRDNValueToStrW(13, p, std::ptr::null_mut(), 0), 3);
        assert_eq!(CertRDNValueToStrW(13, p, w, 2), 1);
        assert_eq!(&raw[1..5], &[0, 0, 0xcc, 0xcc]);
        assert_eq!(CertRDNValueToStrW(12, p, w, 3), 3);
        assert_eq!(raw, [0xcc, 65, 0, 0xe9, 0, 0, 0, 0xcc]);
        let mut out = [0xcc; 6];
        assert_eq!(CertRDNValueToStrA(12, p, out.as_mut_ptr(), 6), 4);
        assert_eq!(&out[..4], "Aé\0".as_bytes());
        let narrow = CryptDataBlob {
            cb_data: 2,
            pb_data: b"CN".as_ptr(),
        };
        assert_eq!(
            CertRDNValueToStrW(4, std::ptr::addr_of!(narrow).cast(), w, 3),
            3
        );
        assert_eq!(raw, [0xcc, 67, 0, 78, 0, 0, 0, 0xcc]);
    }
}

#[test]
fn crypt_hash_helpers_calculate_tbs_and_spki_digests() {
    use crate::misc::bcrypt::Digest;
    unsafe {
        let mut out = [0xccu8; 34];
        let buf = out.as_mut_ptr().add(1);
        let mut length = [0u8; 6];
        let n = length.as_mut_ptr().add(1).cast::<u32>();
        let null = std::ptr::null_mut();
        let bytes = b"abc";
        assert_eq!(
            CryptHashCertificate(0, 0, 0, bytes.as_ptr(), 3, null, n),
            TRUE
        );
        assert_eq!(n.read_unaligned(), 20);
        assert_eq!(
            CryptHashCertificate(0, 0, 0, bytes.as_ptr(), 3, buf, n),
            TRUE
        );
        assert_eq!(&out[1..21], Digest::Sha1.hash(bytes));
        let sha = crate::strings::to_wide_z("SHA256");
        assert_eq!(
            CryptHashCertificate2(sha.as_ptr(), 0, null.cast(), bytes.as_ptr(), 3, buf, n),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_MORE_DATA);
        assert_eq!(&out[1..21], Digest::Sha1.hash(bytes));
        assert_eq!(
            CryptHashCertificate2(sha.as_ptr(), 0, null.cast(), bytes.as_ptr(), 3, null, n),
            TRUE
        );
        assert_eq!(n.read_unaligned(), 32);
        assert_eq!(
            CryptHashCertificate2(sha.as_ptr(), 0, null.cast(), bytes.as_ptr(), 3, buf, n),
            TRUE
        );
        assert_eq!(&out[1..33], Digest::Sha256.hash(bytes));
        let inaccessible = (usize::MAX - 1) as *const u8;
        assert_eq!(
            CryptHashCertificate2(sha.as_ptr(), 0, null.cast(), inaccessible, 8, buf, n),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
        assert_eq!(CryptHashToBeSigned(0, 1, inaccessible, 8, buf, n), FALSE);
        assert_eq!(&out[1..33], Digest::Sha256.hash(bytes));
        let unsupported = crate::strings::to_wide_z("not-a-digest");
        assert_eq!(
            CryptHashCertificate2(
                unsupported.as_ptr(),
                0,
                null.cast(),
                bytes.as_ptr(),
                3,
                buf,
                n
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), 0xc000_0225);

        let der = test_vectors::RSA1024_LEAF_SHA256_DER;
        let tbs = super::asn1::parse_cert_der_parts(der).unwrap().tbs_raw;
        assert_eq!(
            CryptHashToBeSigned(0, 1, der.as_ptr(), der.len() as u32, buf, n),
            TRUE
        );
        assert_eq!(&out[1..33], Digest::Sha256.hash(tbs));
        assert_eq!(CryptHashToBeSigned(0, 1, der.as_ptr(), 2, buf, n), FALSE);
        assert_eq!(&out[1..33], Digest::Sha256.hash(tbs));
        let empty: wintrust::CertPublicKeyInfo = std::mem::zeroed();
        assert_eq!(
            CryptHashPublicKeyInfo(0, 0, 0, 1, std::ptr::addr_of!(empty).cast(), buf, n),
            TRUE
        );
        assert_eq!(n.read_unaligned(), 16);
        assert_eq!(
            &out[1..17],
            &[
                0xb8, 0x51, 0x3a, 0x31, 0x0e, 0x9f, 0x40, 0x36, 0x9c, 0x92, 0x45, 0x1b, 0x9d, 0xc8,
                0xf9, 0xf6
            ]
        );
        assert_eq!((out[0], out[33]), (0xcc, 0xcc));
        assert_eq!((length[0], length[5]), (0, 0));
    }
}

#[test]
fn intended_usage_decodes_bit_order_and_clears_only_trailing_capacity() {
    #[repr(C)]
    struct Extension {
        oid: LPCSTR,
        critical: BOOL,
        value: CryptDataBlob,
    }
    unsafe {
        let mut cert: CertInfo = std::mem::zeroed();
        let p = std::ptr::addr_of!(cert).cast();
        let mut usage = [0xccu8; 6];
        let out = usage.as_mut_ptr().add(1);
        assert_eq!(CertGetIntendedKeyUsage(1, p, out, 4), FALSE);
        assert_eq!(crate::teb::last_error(), 0);
        let bits = [0xff, 0xfe];
        let value = wintrust::CryptBitBlob {
            cb_data: 2,
            pb_data: bits.as_ptr(),
            c_unused_bits: 1,
        };
        let mut der = [0; 5];
        let mut n = 5;
        assert_eq!(
            CryptEncodeObject(
                1,
                super::asn1::X509_BITS as LPCSTR,
                std::ptr::addr_of!(value).cast(),
                der.as_mut_ptr(),
                &mut n
            ),
            TRUE
        );
        assert_eq!(der, [3, 3, 1, 0xff, 0xfe]);
        let mut ext = Extension {
            oid: c"2.5.29.15".as_ptr().cast(),
            critical: TRUE,
            value: CryptDataBlob {
                cb_data: n,
                pb_data: der.as_ptr(),
            },
        };
        cert.c_extension = 1;
        cert.rg_extension = std::ptr::addr_of_mut!(ext).cast();
        let p = std::ptr::addr_of!(cert).cast();
        assert_eq!(CertGetIntendedKeyUsage(1, p, out, 1), FALSE);
        assert_eq!(usage, [0xcc; 6]);
        assert_eq!(CertGetIntendedKeyUsage(1, p, out, 4), TRUE);
        assert_eq!(usage, [0xcc, 0xff, 0xfe, 0, 0, 0xcc]);
        let bad = [3, 3, 9, 0xff, 0xff];
        ext.value.pb_data = bad.as_ptr();
        cert.rg_extension = std::ptr::addr_of_mut!(ext).cast();
        assert_eq!(
            CertGetIntendedKeyUsage(1, std::ptr::addr_of!(cert).cast(), out, 4),
            FALSE
        );
    }
}

#[test]
fn crypt_message_signer_counts_and_duplicate_lifetime() {
    unsafe {
        let der = test_vectors::PKCS7_SIGNED_DER;
        let enc = X509_ASN_ENCODING | PKCS_7_ASN_ENCODING;
        assert_eq!(
            CryptGetMessageSignerCount(enc, der.as_ptr(), der.len() as u32),
            1
        );
        assert_eq!(CryptGetMessageSignerCount(enc, der.as_ptr(), 2), -1);
        let store = CryptGetMessageCertificates(enc, 0, 0, der.as_ptr(), der.len() as u32);
        assert!(!store.is_null());
        let cert = CertEnumCertificatesInStore(store, std::ptr::null_mut());
        assert!(!cert.is_null());
        assert_eq!(CertFreeCertificateContext(cert), TRUE);
        assert_eq!(CertCloseStore(store, 0), TRUE);
        let msg = CryptMsgOpenToDecode(enc, 0, 0, 0, std::ptr::null_mut(), std::ptr::null_mut());
        assert!(!msg.is_null());
        let copy = CryptMsgDuplicate(msg);
        assert_eq!(copy, msg);
        let split = der.len() / 2;
        assert_eq!(CryptMsgUpdate(msg, der.as_ptr(), split as u32, FALSE), TRUE);
        assert_eq!(CryptMsgClose(msg), TRUE);
        assert_eq!(
            CryptMsgUpdate(
                copy,
                der.as_ptr().add(split),
                (der.len() - split) as u32,
                TRUE
            ),
            TRUE
        );
        let mut count = 0u32;
        let mut size = 4;
        assert_eq!(
            CryptMsgGetParam(
                copy,
                CMSG_SIGNER_COUNT_PARAM,
                0,
                std::ptr::addr_of_mut!(count).cast(),
                &mut size
            ),
            TRUE
        );
        assert_eq!(count, 1);
        assert_eq!(CryptMsgClose(copy), TRUE);
        assert!(CryptMsgDuplicate(copy).is_null());
        assert!(CryptMsgDuplicate(std::ptr::null_mut()).is_null());
    }
}

#[test]
fn certificate_store_properties_are_copied_shared_and_released() {
    use super::store::{
        CERT_ACCESS_STATE_PROP_ID, CERT_STORE_PROV_COLLECTION, CERT_STORE_PROV_MEMORY,
    };
    unsafe {
        let null = std::ptr::null();
        let store = CertOpenStore(CERT_STORE_PROV_MEMORY as *const u8, 0, 0, 0, null);
        let coll = CertOpenStore(CERT_STORE_PROV_COLLECTION as *const u8, 0, 0, 0, null);
        assert!(!store.is_null() && !coll.is_null());
        let mut data = [1u8, 2, 3, 4];
        let blob = CryptDataBlob {
            cb_data: 4,
            pb_data: data.as_ptr(),
        };
        let mut raw = [0u8; 17];
        let p = raw.as_mut_ptr().add(1).cast::<CryptDataBlob>();
        p.write_unaligned(blob);
        let prop = 0x8001;
        assert_eq!(CertSetStoreProperty(store, prop, 0, p.cast()), TRUE);
        data.fill(0x33);
        let mut length = 0;
        assert_eq!(
            CertGetStoreProperty(store, prop, std::ptr::null_mut(), &mut length),
            TRUE
        );
        assert_eq!(length, 4);
        let dup = CertDuplicateStore(store);
        assert_eq!(CertCloseStore(store, 0), TRUE);
        length = 3;
        assert_eq!(
            CertGetStoreProperty(dup, prop, data.as_mut_ptr().cast(), &mut length),
            FALSE
        );
        assert_eq!((data, length), ([0x33; 4], 4));
        assert_eq!(
            CertGetStoreProperty(dup, prop, data.as_mut_ptr().cast(), &mut length),
            TRUE
        );
        assert_eq!(data, [1, 2, 3, 4]);
        assert_eq!(
            CertSetStoreProperty(dup, CERT_ACCESS_STATE_PROP_ID, 0, p.cast()),
            FALSE
        );
        assert_eq!(
            CertGetStoreProperty(
                dup,
                CERT_ACCESS_STATE_PROP_ID,
                data.as_mut_ptr().cast(),
                &mut length
            ),
            TRUE
        );
        assert_eq!(data, [0; 4]);
        assert_eq!(CertSetStoreProperty(dup, prop, 0, null), TRUE);
        assert_eq!(
            CertGetStoreProperty(dup, prop, std::ptr::null_mut(), &mut length),
            FALSE
        );
        assert_eq!(CertAddStoreToCollection(coll, dup, 0, 0), TRUE);
        assert_eq!(CertCloseStore(dup, 0), TRUE);
        assert_eq!(
            CertGetStoreProperty(
                dup,
                CERT_ACCESS_STATE_PROP_ID,
                std::ptr::null_mut(),
                &mut length
            ),
            TRUE
        );
        CertRemoveStoreFromCollection(coll, dup);
        assert_eq!(
            CertGetStoreProperty(
                dup,
                CERT_ACCESS_STATE_PROP_ID,
                std::ptr::null_mut(),
                &mut length
            ),
            FALSE
        );
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_HANDLE);
        assert_eq!(CertCloseStore(coll, 0), TRUE);
    }
}

unsafe fn assert_usage_intersection(unrestricted: &[u8], restricted: &[u8]) {
    let a = CertCreateCertificateContext(
        X509_ASN_ENCODING,
        unrestricted.as_ptr(),
        unrestricted.len() as u32,
    );
    let b = CertCreateCertificateContext(
        X509_ASN_ENCODING,
        restricted.as_ptr(),
        restricted.len() as u32,
    );
    assert!(!a.is_null() && !b.is_null());
    let certs = [a as *const c_void, b as *const c_void];
    let mut count = 0;
    let mut size = 0;
    assert_eq!(
        CertGetValidUsages(
            1,
            certs.as_ptr(),
            &mut count,
            std::ptr::null_mut(),
            &mut size
        ),
        TRUE
    );
    assert_eq!((count, size), (-1, 0));
    let server = c"1.3.6.1.5.5.7.3.1".as_ptr().cast::<u8>();
    let client = c"1.3.6.1.5.5.7.3.2".as_ptr().cast::<u8>();
    assert_eq!(CertAddEnhancedKeyUsageIdentifier(a, client), TRUE);
    assert_eq!(CertAddEnhancedKeyUsageIdentifier(a, client), TRUE);
    assert_eq!(
        CertGetValidUsages(
            2,
            certs.as_ptr(),
            &mut count,
            std::ptr::null_mut(),
            &mut size
        ),
        TRUE
    );
    assert_eq!((count, size), (0, 0));
    assert_eq!(CertAddEnhancedKeyUsageIdentifier(a, server), TRUE);
    assert_eq!(
        CertEnumCertificateContextProperties(a, 0),
        super::store::CERT_ENHKEY_USAGE_PROP_ID
    );
    assert_eq!(
        CertEnumCertificateContextProperties(a, super::store::CERT_ENHKEY_USAGE_PROP_ID),
        0
    );
    let mut buf = [0xccu8; 50];
    let out = buf.as_mut_ptr().add(1).cast::<LPSTR>();
    assert_eq!(
        CertGetValidUsages(2, certs.as_ptr(), &mut count, out, &mut size),
        FALSE
    );
    assert_eq!(crate::teb::last_error(), err::ERROR_MORE_DATA);
    assert_eq!((count, size), (1, 26));
    assert_eq!(buf, [0xcc; 50]);
    assert_eq!(
        CertGetValidUsages(2, certs.as_ptr(), &mut count, out, &mut size),
        TRUE
    );
    assert_eq!(out.read_unaligned(), buf.as_mut_ptr().add(9));
    assert_eq!(
        std::ffi::CStr::from_ptr(out.read_unaligned().cast()),
        c"1.3.6.1.5.5.7.3.1"
    );
    assert_eq!((buf[0], buf[27]), (0xcc, 0xcc));
    assert_eq!(CertRemoveEnhancedKeyUsageIdentifier(a, server), TRUE);
    assert_eq!(CertRemoveEnhancedKeyUsageIdentifier(a, client), TRUE);
    assert_eq!(CertEnumCertificateContextProperties(a, 0), 0);
    let none = CertEnhkeyUsage {
        c_usage_identifier: 0,
        rgpsz_usage_identifier: std::ptr::null(),
    };
    assert_eq!(
        CertSetEnhancedKeyUsage(a, std::ptr::addr_of!(none).cast()),
        TRUE
    );
    assert_eq!(
        CertGetValidUsages(
            1,
            certs.as_ptr(),
            &mut count,
            std::ptr::null_mut(),
            &mut size
        ),
        TRUE
    );
    assert_eq!((count, size), (0, 0));
    assert_eq!(CertSetEnhancedKeyUsage(a, std::ptr::null()), TRUE);
    assert_eq!(CertFreeCertificateContext(a), TRUE);
    assert_eq!(CertFreeCertificateContext(b), TRUE);
}

#[test]
fn subject_guid_queries_have_distinct_win64_registrations() {
    type Identify = unsafe extern "win64" fn(LPCWSTR, HANDLE, *mut GUID) -> BOOL;
    let ordinary: Identify = CryptSIPRetrieveSubjectGuid;
    let member: Identify = CryptSIPRetrieveSubjectGuidForCatalogFile;
    for (symbol, function) in [
        ("CryptSIPRetrieveSubjectGuid", ordinary),
        ("CryptSIPRetrieveSubjectGuidForCatalogFile", member),
    ] {
        assert_eq!(crate::lookup("crypt32.dll", symbol), Some(function as *const ()));
    }
}

#[test]
fn indirect_data_dispatch_shares_the_read_only_pe_provider() {
    type Provider = unsafe extern "win64" fn(*const c_void, *mut u32, *mut c_void) -> BOOL;
    let indirect: Provider = CryptSIPCreateIndirectData;
    let provider: Provider = crate::misc::wintrust::CryptSIPCreateIndirectData;
    assert_eq!(indirect as *const (), provider as *const ());
    for module in ["crypt32.dll", "wintrust.dll"] {
        assert_eq!(
            crate::lookup(module, "CryptSIPCreateIndirectData"),
            Some(indirect as *const ())
        );
    }
    let mut size = 17;
    assert_eq!(unsafe { indirect(std::ptr::null(), &mut size, std::ptr::null_mut()) }, FALSE);
    assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
}

#[test]
fn signed_message_dispatch_uses_the_same_reader_in_both_modules() {
    type Reader = unsafe extern "win64" fn(*const c_void, *mut u32, u32, *mut u32, *mut u8) -> BOOL;
    let reader: Reader = CryptSIPGetSignedDataMsg;
    let provider: Reader = crate::misc::wintrust::CryptSIPGetSignedDataMsg;
    assert_eq!(reader as *const (), provider as *const ());
    for module in ["crypt32.dll", "wintrust.dll"] {
        assert_eq!(
            crate::lookup(module, "CryptSIPGetSignedDataMsg"),
            Some(reader as *const ())
        );
    }
}

#[test]
fn unicode_forwards_use_the_win64_wide_handlers() {
    let file: unsafe extern "win64" fn(LPCWSTR, u32, u32, *mut c_void, u32, u32, HANDLE) -> HANDLE =
        crate::kernel32::file::CreateFileW;
    let provider: unsafe extern "win64" fn(*mut usize, LPCWSTR, LPCWSTR, u32, u32) -> BOOL =
        crate::advapi32::CryptAcquireContextW;
    assert_eq!(crate::lookup("crypt32.dll", "CreateFileU"), Some(file as *const ()));
    assert_eq!(
        crate::lookup("crypt32.dll", "CryptAcquireContextU"),
        Some(provider as *const ())
    );
}

// Adapted from Wine 12.0-rc2 dlls/crypt32/tests/main.c, Copyright 2005
// Juan Lang (LGPL-2.1-or-later), with cross-checks against kernel32.
#[test]
fn crypt_tls_shares_slot_and_detaches_without_freeing() {
    unsafe {
        let index = I_CryptAllocTls();
        assert_ne!(index, u32::MAX);
        assert!(I_CryptGetTls(index).is_null());
        let mut value = 7u32;
        let address = std::ptr::addr_of_mut!(value).cast();
        assert_eq!(I_CryptSetTls(index, address), TRUE);
        assert_eq!(crate::kernel32::threads::TlsGetValue(index), address);
        assert_eq!(I_CryptDetachTls(index), address);
        assert!(I_CryptGetTls(index).is_null());
        assert_eq!(I_CryptFreeTls(index, 0), TRUE);
        assert_eq!(I_CryptFreeTls(index, 0), FALSE);
        assert_eq!(crate::teb::last_error(), E_INVALIDARG as u32);
        assert_eq!(I_CryptSetTls(u32::MAX, address), FALSE);
        assert_eq!(crate::teb::last_error(), err::ERROR_INVALID_PARAMETER);
    }
}

#[test]
fn crypt_localized_name_has_stable_utf16_resources() {
    unsafe {
        let mut bytes = [0u8; 35];
        let name = bytes.as_mut_ptr().add(1).cast::<u16>();
        for (pos, ch) in "tRuStEdPuBlIsHeR".encode_utf16().enumerate() {
            name.add(pos).write_unaligned(ch);
        }
        let label = CryptFindLocalizedName(name);
        assert!(!label.is_null());
        assert_eq!(crate::strings::from_wide(label), "Trusted Publishers");
        assert_eq!(CryptFindLocalizedName(name), label);
        name.write_unaligned(0);
        assert!(CryptFindLocalizedName(name).is_null());
        assert!(CryptFindLocalizedName(std::ptr::null()).is_null());
    }
}

#[path = "store_tests.rs"]
mod store_tests;

#[path = "oid_tests.rs"]
mod oid_tests;

#[test]
fn protected_memory_process_scope_round_trip_and_invalid_requests() {
    unsafe {
        let mut buffer = [0x87u8; 34];
        let p = buffer.as_mut_ptr().add(1).cast();
        for (len, flags, error) in [(15, 0, 87), (32, 3, 87), (32, 1, 50), (32, 2, 50)] {
            assert_eq!(CryptProtectMemory(p, len, flags), 0);
            assert_eq!(crate::teb::last_error(), error);
            assert_eq!(CryptUnprotectMemory(p, len, flags), 0);
            assert_eq!(crate::teb::last_error(), error);
            assert_eq!(buffer, [0x87; 34]);
        }
        assert_eq!(CryptProtectMemory(p, 32, 0), 1);
        assert_ne!(buffer[1..33], [0x87; 32]);
        assert_eq!((buffer[0], buffer[33]), (0x87, 0x87));
        assert_eq!(crate::misc::dpapi::CryptUnprotectMemory(p, 32, 0), 1);
        assert_eq!(buffer, [0x87; 34]);
    }
}
