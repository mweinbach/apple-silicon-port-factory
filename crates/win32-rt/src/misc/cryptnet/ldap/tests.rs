use super::*;
use crate::misc::secur32::tests::{TEST_CA_DER, TEST_LEAF_DER};
use crate::strings::to_wide_z;

#[test]
fn url_requires_an_exact_base_and_one_public_attribute() {
    let request =
        query("LDAP:///CN=Test%20Issuer,O=X?cACertificate;binary?BASE?(objectClass=*)").unwrap();
    assert_eq!(request.kind, Kind::Certificate);
    assert_eq!(request.dn, "CN=Test Issuer,O=X");
    assert_eq!(request.attribute, "cACertificate;binary");
    assert_eq!(
        query("ldap:///CN=x?deltaRevocationList").unwrap().kind,
        Kind::Crl
    );
    for invalid in [
        "ldap://elsewhere/CN=x?userCertificate",
        "ldap:///?cACertificate",
        "ldap:///CN=x?userCertificate?sub",
        "ldap:///CN=x?userCertificate?base?(cn=x)",
        "ldap:///CN=x?cACertificate,certificateRevocationList",
        "ldap:///CN=%00x?cACertificate",
        "ldap:///CN=x%?userCertificate",
        "ldap:///CN=x?*",
    ] {
        assert!(query(invalid).is_err());
    }
}

#[test]
fn read_only_snapshot_rolls_back_partial_results_and_preserves_the_cache() {
    unsafe {
        let store = Guest::new(crypt32::CertOpenStore(2 as LPCSTR, 0, 0, 0, null_mut()));
        assert_ne!(store.0, 0);
        let mut output = [0u8; SIZE + 2];
        let info = Guest::new(output.as_mut_ptr().add(1));
        info.put_u32(0, SIZE as u32).unwrap();
        output[SIZE + 1] = 0xa7;
        let url = to_wide_z("ldap:///CN=Unit%20test?cACertificate;binary?base");
        let params = [0x1234usize, url.as_ptr() as usize];
        let call = |values: Vec<Vec<u8>>| {
            snapshot(
                Guest(16),
                OPENED | READ_ONLY,
                Guest::new(params.as_ptr()),
                store,
                info,
                |ld, dn, attrs| {
                    assert_eq!(ld, 0x1234);
                    assert_eq!(dn, "CN=Unit test");
                    assert_eq!(attrs, &["cACertificate;binary"]);
                    Ok(vec![(attrs[0].into(), values)])
                },
            )
        };
        let before = output;
        assert!(call(vec![TEST_LEAF_DER.to_vec(), vec![0x30, 0]]).is_err());
        assert!(crypt32::store_certs_der(store.ptr()).is_empty());
        assert_eq!(output, before);
        call(vec![TEST_CA_DER.to_vec()]).unwrap();
        assert_eq!(
            crypt32::store_certs_der(store.ptr()),
            vec![TEST_CA_DER.to_vec()]
        );
        assert_eq!(info.u32(24).unwrap(), NO_PERSIST);
        assert_eq!(output[SIZE + 1], 0xa7);
        info.put_u32(24, 0).unwrap();
        assert!(call(vec![TEST_LEAF_DER.to_vec(), TEST_CA_DER.to_vec()]).is_err());
        assert_eq!(
            crypt32::store_certs_der(store.ptr()),
            vec![TEST_CA_DER.to_vec()]
        );
        assert_eq!(output, before);
        assert_eq!(crypt32::CertCloseStore(store.ptr(), 0), TRUE);
    }
}
