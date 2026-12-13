use super::schannel::{
    SecBuffer, SecBufferDesc, SecHandle, SecPkgContextApplicationProtocol,
    SecPkgContextCipherInfo, SecPkgContextConnectionInfo, SecPkgContextIssuerListInfoEx,
    SecPkgContextNamesA, SecPkgContextNamesW, SecPkgContextSizes, SecPkgContextStreamSizes,
    SecPkgCredSupportedProtocols, ISC_REQ_ALLOCATE_MEMORY, ISC_REQ_CONFIDENTIALITY,
    ISC_REQ_REPLAY_DETECT, ISC_REQ_SEQUENCE_DETECT, ISC_REQ_STREAM, SCHANNEL_CRED_VERSION,
    SCHANNEL_SHUTDOWN, SCH_CREDENTIALS_VERSION, SCH_CRED_MANUAL_CRED_VALIDATION,
    SECBUFFER_APPLICATION_PROTOCOLS, SECBUFFER_DATA, SECBUFFER_EMPTY, SECBUFFER_EXTRA,
    SECBUFFER_MISSING, SECBUFFER_STREAM_HEADER, SECBUFFER_STREAM_TRAILER, SECBUFFER_TOKEN,
    SECPKGCONTEXT_CIPHERINFO_V1, SECPKG_ATTR_APPLICATION_PROTOCOL, SECPKG_ATTR_CIPHER_INFO,
    SECPKG_ATTR_CONNECTION_INFO, SECPKG_ATTR_ISSUER_LIST_EX, SECPKG_ATTR_NAMES,
    SECPKG_ATTR_REMOTE_CERT_CONTEXT, SECPKG_ATTR_SIZES, SECPKG_ATTR_STREAM_SIZES,
    SECPKG_CRED_ATTR_NAMES, SECPKG_CRED_OUTBOUND,
    SECURITY_SUPPORT_PROVIDER_INTERFACE_VERSION, SEC_E_BUFFER_TOO_SMALL, SEC_E_INCOMPLETE_MESSAGE,
    SEC_E_OK, SEC_E_UNTRUSTED_ROOT, SEC_I_CONTEXT_EXPIRED, SEC_I_CONTINUE_NEEDED,
    SP_PROT_TLS1_2_CLIENT, SP_PROT_TLS1_3_CLIENT, STREAM_HEADER_SIZE, STREAM_MAX_MESSAGE,
    STREAM_TRAILER_SIZE,
};
use super::*;
use crate::misc::crypt32;
use crate::misc::wintrust::CertContext;
use rustls::pki_types::{CertificateDer, PrivateKeyDer};
use rustls::{ServerConfig, ServerConnection};
use std::io::{Read, Write};
use std::sync::Arc;

// Deterministic Ed25519 Test CA + Leaf cert (CN=test.example.com, SAN=DNS:test.example.com, IP:127.0.0.1,
// valid 2020-01-01 to 2095-01-01) for offline loopback Schannel <-> rustls::ServerConnection tests.
pub(crate) const TEST_CA_DER: &[u8] = &[
    0x30, 0x82, 0x01, 0x2F, 0x30, 0x81, 0xE2, 0xA0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x02, 0x10, 0x00,
    0x30, 0x05, 0x06, 0x03, 0x2B, 0x65, 0x70, 0x30, 0x1E, 0x31, 0x1C, 0x30, 0x1A, 0x06, 0x03, 0x55,
    0x04, 0x03, 0x0C, 0x13, 0x50, 0x6F, 0x72, 0x74, 0x46, 0x61, 0x63, 0x74, 0x6F, 0x72, 0x79, 0x20,
    0x54, 0x65, 0x73, 0x74, 0x20, 0x43, 0x41, 0x30, 0x20, 0x17, 0x0D, 0x32, 0x30, 0x30, 0x31, 0x30,
    0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5A, 0x18, 0x0F, 0x32, 0x30, 0x39, 0x35, 0x30, 0x31,
    0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5A, 0x30, 0x1E, 0x31, 0x1C, 0x30, 0x1A, 0x06,
    0x03, 0x55, 0x04, 0x03, 0x0C, 0x13, 0x50, 0x6F, 0x72, 0x74, 0x46, 0x61, 0x63, 0x74, 0x6F, 0x72,
    0x79, 0x20, 0x54, 0x65, 0x73, 0x74, 0x20, 0x43, 0x41, 0x30, 0x2A, 0x30, 0x05, 0x06, 0x03, 0x2B,
    0x65, 0x70, 0x03, 0x21, 0x00, 0xC9, 0xDF, 0xC5, 0xF9, 0x98, 0x74, 0x8D, 0xAC, 0x1F, 0xD1, 0x1A,
    0x1E, 0xEB, 0x8B, 0x3D, 0x7C, 0xB7, 0x3E, 0x2D, 0x94, 0xCC, 0x7B, 0x36, 0xD6, 0xC5, 0x3F, 0x5E,
    0xD3, 0x6D, 0x62, 0x5B, 0x03, 0xA3, 0x42, 0x30, 0x40, 0x30, 0x0F, 0x06, 0x03, 0x55, 0x1D, 0x13,
    0x01, 0x01, 0xFF, 0x04, 0x05, 0x30, 0x03, 0x01, 0x01, 0xFF, 0x30, 0x0E, 0x06, 0x03, 0x55, 0x1D,
    0x0F, 0x01, 0x01, 0xFF, 0x04, 0x04, 0x03, 0x02, 0x01, 0x06, 0x30, 0x1D, 0x06, 0x03, 0x55, 0x1D,
    0x0E, 0x04, 0x16, 0x04, 0x14, 0xDE, 0x3C, 0xDD, 0x00, 0xB6, 0xC3, 0xE0, 0x57, 0x91, 0xA7, 0xBA,
    0x51, 0x58, 0xFA, 0xD7, 0xEC, 0x4B, 0x22, 0x85, 0x9C, 0x30, 0x05, 0x06, 0x03, 0x2B, 0x65, 0x70,
    0x03, 0x41, 0x00, 0x30, 0x82, 0x52, 0xB8, 0x65, 0x95, 0x78, 0x8F, 0x16, 0xCC, 0x90, 0x9B, 0x53,
    0xAD, 0x3F, 0x06, 0xA0, 0xB8, 0xD3, 0xC3, 0xF1, 0x88, 0xBC, 0xAB, 0xC1, 0xE1, 0x7B, 0xC3, 0x49,
    0x45, 0xBD, 0x18, 0x87, 0x68, 0x69, 0x53, 0x74, 0x9A, 0xB1, 0xA1, 0xF3, 0x3E, 0xBC, 0x1E, 0x29,
    0xFA, 0x49, 0x6D, 0x5E, 0xCD, 0x19, 0x92, 0xB6, 0x4E, 0xE5, 0xEE, 0x68, 0x9C, 0xB4, 0x5F, 0x9E,
    0x0F, 0x5B, 0x04,
];

pub(crate) const TEST_LEAF_DER: &[u8] = &[
    0x30, 0x82, 0x01, 0x82, 0x30, 0x82, 0x01, 0x34, 0xA0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x02, 0x10,
    0x01, 0x30, 0x05, 0x06, 0x03, 0x2B, 0x65, 0x70, 0x30, 0x1E, 0x31, 0x1C, 0x30, 0x1A, 0x06, 0x03,
    0x55, 0x04, 0x03, 0x0C, 0x13, 0x50, 0x6F, 0x72, 0x74, 0x46, 0x61, 0x63, 0x74, 0x6F, 0x72, 0x79,
    0x20, 0x54, 0x65, 0x73, 0x74, 0x20, 0x43, 0x41, 0x30, 0x20, 0x17, 0x0D, 0x32, 0x30, 0x30, 0x31,
    0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5A, 0x18, 0x0F, 0x32, 0x30, 0x39, 0x35, 0x30,
    0x31, 0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5A, 0x30, 0x1B, 0x31, 0x19, 0x30, 0x17,
    0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x10, 0x74, 0x65, 0x73, 0x74, 0x2E, 0x65, 0x78, 0x61, 0x6D,
    0x70, 0x6C, 0x65, 0x2E, 0x63, 0x6F, 0x6D, 0x30, 0x2A, 0x30, 0x05, 0x06, 0x03, 0x2B, 0x65, 0x70,
    0x03, 0x21, 0x00, 0x64, 0x12, 0x69, 0x0A, 0x76, 0x96, 0x67, 0x9F, 0x8D, 0x7E, 0x53, 0xCE, 0x59,
    0xA0, 0x95, 0x62, 0x95, 0xED, 0xFE, 0xBF, 0xBA, 0xD1, 0xB8, 0xCE, 0x98, 0x10, 0x3C, 0xE7, 0xFE,
    0x3D, 0x15, 0x04, 0xA3, 0x81, 0x96, 0x30, 0x81, 0x93, 0x30, 0x09, 0x06, 0x03, 0x55, 0x1D, 0x13,
    0x04, 0x02, 0x30, 0x00, 0x30, 0x0E, 0x06, 0x03, 0x55, 0x1D, 0x0F, 0x01, 0x01, 0xFF, 0x04, 0x04,
    0x03, 0x02, 0x07, 0x80, 0x30, 0x13, 0x06, 0x03, 0x55, 0x1D, 0x25, 0x04, 0x0C, 0x30, 0x0A, 0x06,
    0x08, 0x2B, 0x06, 0x01, 0x05, 0x05, 0x07, 0x03, 0x01, 0x30, 0x21, 0x06, 0x03, 0x55, 0x1D, 0x11,
    0x04, 0x1A, 0x30, 0x18, 0x82, 0x10, 0x74, 0x65, 0x73, 0x74, 0x2E, 0x65, 0x78, 0x61, 0x6D, 0x70,
    0x6C, 0x65, 0x2E, 0x63, 0x6F, 0x6D, 0x87, 0x04, 0x7F, 0x00, 0x00, 0x01, 0x30, 0x1D, 0x06, 0x03,
    0x55, 0x1D, 0x0E, 0x04, 0x16, 0x04, 0x14, 0x13, 0xAF, 0xD3, 0x84, 0xCA, 0xC2, 0x1E, 0xC9, 0x60,
    0x11, 0xE3, 0x10, 0x7F, 0x67, 0x39, 0x27, 0xB5, 0xCF, 0x48, 0x10, 0x30, 0x1F, 0x06, 0x03, 0x55,
    0x1D, 0x23, 0x04, 0x18, 0x30, 0x16, 0x80, 0x14, 0xDE, 0x3C, 0xDD, 0x00, 0xB6, 0xC3, 0xE0, 0x57,
    0x91, 0xA7, 0xBA, 0x51, 0x58, 0xFA, 0xD7, 0xEC, 0x4B, 0x22, 0x85, 0x9C, 0x30, 0x05, 0x06, 0x03,
    0x2B, 0x65, 0x70, 0x03, 0x41, 0x00, 0x6E, 0x85, 0x65, 0xC4, 0x03, 0x91, 0xBC, 0x68, 0x8A, 0x98,
    0xFD, 0xC1, 0xC0, 0x3F, 0x33, 0xA2, 0xEF, 0x34, 0x3F, 0x39, 0xB7, 0x15, 0x6B, 0xFF, 0xD3, 0xEB,
    0xC9, 0xB4, 0xE1, 0x7F, 0xD7, 0x3D, 0x21, 0xC1, 0x27, 0x5C, 0xE9, 0xE2, 0xD5, 0x0C, 0xED, 0xAF,
    0x45, 0x39, 0x22, 0x06, 0x8C, 0x32, 0x4C, 0x68, 0xFD, 0xFB, 0xF5, 0x62, 0xA9, 0x6F, 0x73, 0x38,
    0xBA, 0x01, 0x47, 0x14, 0x74, 0x03,
];

pub(crate) const TEST_LEAF_KEY_PKCS8_DER: &[u8] = &[
    0x30, 0x2E, 0x02, 0x01, 0x00, 0x30, 0x05, 0x06, 0x03, 0x2B, 0x65, 0x70, 0x04, 0x22, 0x04, 0x20,
    0xA6, 0xD8, 0x4E, 0xD4, 0x73, 0x80, 0x73, 0x52, 0xB6, 0x85, 0x95, 0x39, 0xA7, 0x4E, 0x3C, 0x72,
    0x3B, 0x17, 0xDC, 0xB7, 0x50, 0x23, 0xA5, 0x51, 0x8A, 0x09, 0x95, 0x99, 0xEB, 0xE0, 0x91, 0x9A,
];

fn make_test_server(
    versions: &[&'static rustls::SupportedProtocolVersion],
    alpn: Vec<Vec<u8>>,
) -> ServerConnection {
    let chain = vec![CertificateDer::from(TEST_LEAF_DER.to_vec())];
    let key = PrivateKeyDer::Pkcs8(TEST_LEAF_KEY_PKCS8_DER.to_vec().into());
    let mut cfg = ServerConfig::builder_with_provider(crate::net_tls::crypto_provider())
        .with_protocol_versions(versions)
        .unwrap()
        .with_no_client_auth()
        .with_single_cert(chain, key)
        .unwrap();
    cfg.alpn_protocols = alpn;
    ServerConnection::new(Arc::new(cfg)).unwrap()
}

fn server_step(srv: &mut ServerConnection, incoming: &[u8]) -> Vec<u8> {
    let mut slice = incoming;
    while !slice.is_empty() {
        let n = srv.read_tls(&mut slice).unwrap();
        if n == 0 {
            break;
        }
        srv.process_new_packets().unwrap();
    }
    let mut out = Vec::new();
    while srv.wants_write() {
        if srv.write_tls(&mut out).unwrap() == 0 {
            break;
        }
    }
    out
}

unsafe fn make_ca_memory_store() -> *mut c_void {
    let store = crypt32::CertOpenStore(2 as *const u8, 0, 0, 0, std::ptr::null());
    assert!(!store.is_null());
    assert_eq!(
        crypt32::CertAddEncodedCertificateToStore(
            store,
            1,
            TEST_CA_DER.as_ptr(),
            TEST_CA_DER.len() as u32,
            4,
            std::ptr::null_mut(),
        ),
        1
    );
    store
}

#[test]
fn init_security_interface_returns_valid_function_tables() {
    unsafe {
        let ta = InitSecurityInterfaceA() as *const SecurityFunctionTable;
        let tw = InitSecurityInterfaceW() as *const SecurityFunctionTable;
        assert!(!ta.is_null());
        assert!(!tw.is_null());
        assert_eq!((*ta).dw_version, SECURITY_SUPPORT_PROVIDER_INTERFACE_VERSION);
        assert_eq!((*tw).dw_version, SECURITY_SUPPORT_PROVIDER_INTERFACE_VERSION);
        for slot in [1, 2, 3, 5, 7, 8, 9, 10, 15, 16, 24, 25] {
            assert_ne!((*ta).slots[slot], 0, "A slot {slot} empty");
            assert_ne!((*tw).slots[slot], 0, "W slot {slot} empty");
        }
    }
}

#[test]
fn schannel_full_tls13_handshake_alpn_data_cert_chain_spki_and_shutdown() {
    unsafe {
        let ca_store = make_ca_memory_store();

        // Build SCHANNEL_CRED (v4) with SCH_CRED_MANUAL_CRED_VALIDATION + hRootStore = ca_store
        let mut cred_cfg = [0u8; 0x50];
        std::ptr::write_unaligned(cred_cfg.as_mut_ptr() as *mut u32, SCHANNEL_CRED_VERSION);
        std::ptr::write_unaligned(
            cred_cfg.as_mut_ptr().add(0x10) as *mut *mut c_void,
            ca_store,
        );
        std::ptr::write_unaligned(
            cred_cfg.as_mut_ptr().add(0x48) as *mut u32,
            SCH_CRED_MANUAL_CRED_VALIDATION,
        );

        let pkg = b"Microsoft Unified Security Protocol Provider\0";
        let mut cred = SecHandle::default();
        let mut expiry = 0i64;
        assert_eq!(
            AcquireCredentialsHandleA(
                std::ptr::null(),
                pkg.as_ptr(),
                SECPKG_CRED_OUTBOUND,
                std::ptr::null_mut(),
                cred_cfg.as_mut_ptr() as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut cred as *mut SecHandle as *mut c_void,
                &mut expiry,
            ),
            SEC_E_OK
        );

        // Prepare ALPN input buffer: ["h2", "http/1.1"]
        let mut alpn_payload = Vec::new();
        let proto_list: &[u8] = &[2, b'h', b'2', 8, b'h', b't', b't', b'p', b'/', b'1', b'.', b'1'];
        let lists_size = (4 + 2 + proto_list.len()) as u32;
        alpn_payload.extend_from_slice(&lists_size.to_le_bytes());
        alpn_payload.extend_from_slice(&2u32.to_le_bytes()); // ALPN ext
        alpn_payload.extend_from_slice(&(proto_list.len() as u16).to_le_bytes());
        alpn_payload.extend_from_slice(proto_list);

        let mut alpn_in = SecBuffer {
            cb_buffer: alpn_payload.len() as u32,
            buffer_type: SECBUFFER_APPLICATION_PROTOCOLS,
            pv_buffer: alpn_payload.as_mut_ptr() as *mut c_void,
        };
        let mut alpn_desc = SecBufferDesc {
            ul_version: 0,
            c_buffers: 1,
            p_buffers: &mut alpn_in,
        };

        let mut out_buf = SecBuffer {
            cb_buffer: 0,
            buffer_type: SECBUFFER_TOKEN,
            pv_buffer: std::ptr::null_mut(),
        };
        let mut out_desc = SecBufferDesc {
            ul_version: 0,
            c_buffers: 1,
            p_buffers: &mut out_buf,
        };

        let target = b"test.example.com\0";
        let mut ctx = SecHandle::default();
        let mut attrs = 0u32;
        let req = ISC_REQ_SEQUENCE_DETECT
            | ISC_REQ_REPLAY_DETECT
            | ISC_REQ_CONFIDENTIALITY
            | ISC_REQ_ALLOCATE_MEMORY
            | ISC_REQ_STREAM;

        let st = InitializeSecurityContextA(
            &mut cred as *mut SecHandle as *mut c_void,
            std::ptr::null_mut(),
            target.as_ptr(),
            req,
            0,
            0,
            &mut alpn_desc as *mut SecBufferDesc as *mut c_void,
            0,
            &mut ctx as *mut SecHandle as *mut c_void,
            &mut out_desc as *mut SecBufferDesc as *mut c_void,
            &mut attrs,
            &mut expiry,
        );
        assert_eq!(st, SEC_I_CONTINUE_NEEDED);
        assert!(!out_buf.pv_buffer.is_null() && out_buf.cb_buffer > 0);

        // Session metadata is binary, copied in and out, and owned by this
        // context. A failed packed-context export must not delete it.
        let hctx = (&mut ctx as *mut SecHandle).cast::<c_void>();
        let mut descriptor = [0u8; 17];
        let app = descriptor.as_mut_ptr().add(1);
        let mut sample = [0xabu8, 0, 0xcd];
        app.add(4).cast::<u32>().write_unaligned(3);
        app.add(8).cast::<*const u8>().write_unaligned(sample.as_ptr());
        assert_eq!(SetContextAttributesW(hctx, 94, app, 15), SEC_E_BUFFER_TOO_SMALL);
        assert_eq!(SetContextAttributesW(hctx, 94, app, 16), SEC_E_OK);
        sample.fill(0);
        descriptor.fill(0x51);
        assert_eq!(ExportSecurityContext(hctx, 2, app.cast(), std::ptr::null_mut()), SEC_E_UNSUPPORTED_FUNCTION);
        assert_eq!(QueryContextAttributesExA(hctx, 94, app.cast(), 15), SEC_E_BUFFER_TOO_SMALL);
        assert_eq!(descriptor, [0x51; 17]);
        assert_eq!(QueryContextAttributesExA(hctx, 94, app.cast(), 16), SEC_E_OK);
        assert_eq!(app.add(4).cast::<u32>().read_unaligned(), 3);
        let copy = app.add(8).cast::<*mut u8>().read_unaligned();
        assert_eq!(std::slice::from_raw_parts(copy, 3), &[0xab, 0, 0xcd]);
        assert_eq!(FreeContextBuffer(copy.cast()), SEC_E_OK);

        let mut srv = make_test_server(&[&rustls::version::TLS13], vec![b"h2".to_vec()]);
        let ch = std::slice::from_raw_parts(
            out_buf.pv_buffer as *const u8,
            out_buf.cb_buffer as usize,
        )
        .to_vec();
        assert_eq!(FreeContextBuffer(out_buf.pv_buffer), SEC_E_OK);

        // Server responds to ClientHello; intentionally feed fragmented first to exercise SEC_E_INCOMPLETE_MESSAGE!
        let srv_flight = server_step(&mut srv, &ch);
        assert!(srv_flight.len() > 20);

        let mut partial = srv_flight[..7].to_vec();
        let mut in_bufs = [
            SecBuffer {
                cb_buffer: partial.len() as u32,
                buffer_type: SECBUFFER_TOKEN,
                pv_buffer: partial.as_mut_ptr() as *mut c_void,
            },
            SecBuffer {
                cb_buffer: 0,
                buffer_type: SECBUFFER_EMPTY,
                pv_buffer: std::ptr::null_mut(),
            },
        ];
        let mut in_desc = SecBufferDesc {
            ul_version: 0,
            c_buffers: 2,
            p_buffers: in_bufs.as_mut_ptr(),
        };
        out_buf = SecBuffer {
            cb_buffer: 0,
            buffer_type: SECBUFFER_TOKEN,
            pv_buffer: std::ptr::null_mut(),
        };
        let st_inc = InitializeSecurityContextA(
            &mut cred as *mut SecHandle as *mut c_void,
            &mut ctx as *mut SecHandle as *mut c_void,
            target.as_ptr(),
            req,
            0,
            0,
            &mut in_desc as *mut SecBufferDesc as *mut c_void,
            0,
            &mut ctx as *mut SecHandle as *mut c_void,
            &mut out_desc as *mut SecBufferDesc as *mut c_void,
            &mut attrs,
            &mut expiry,
        );
        assert_eq!(st_inc, SEC_E_INCOMPLETE_MESSAGE);
        assert_eq!(in_bufs[1].buffer_type, SECBUFFER_MISSING);
        assert!(in_bufs[1].cb_buffer > 0);

        // Feed full server flight + 5 trailing dummy bytes to verify SECBUFFER_EXTRA preservation
        let mut full_in = srv_flight.clone();
        full_in.extend_from_slice(&[0x17, 0x03, 0x03, 0x00, 0x01]);
        in_bufs[0] = SecBuffer {
            cb_buffer: full_in.len() as u32,
            buffer_type: SECBUFFER_TOKEN,
            pv_buffer: full_in.as_mut_ptr() as *mut c_void,
        };
        in_bufs[1] = SecBuffer {
            cb_buffer: 0,
            buffer_type: SECBUFFER_EMPTY,
            pv_buffer: std::ptr::null_mut(),
        };
        let st2 = InitializeSecurityContextA(
            &mut cred as *mut SecHandle as *mut c_void,
            &mut ctx as *mut SecHandle as *mut c_void,
            target.as_ptr(),
            req,
            0,
            0,
            &mut in_desc as *mut SecBufferDesc as *mut c_void,
            0,
            &mut ctx as *mut SecHandle as *mut c_void,
            &mut out_desc as *mut SecBufferDesc as *mut c_void,
            &mut attrs,
            &mut expiry,
        );
        assert_eq!(st2, SEC_E_OK);
        assert_eq!(in_bufs[1].buffer_type, SECBUFFER_EXTRA);
        assert_eq!(in_bufs[1].cb_buffer, 5);

        // Send Client Finished to server
        let cfin = std::slice::from_raw_parts(
            out_buf.pv_buffer as *const u8,
            out_buf.cb_buffer as usize,
        )
        .to_vec();
        assert_eq!(FreeContextBuffer(out_buf.pv_buffer), SEC_E_OK);
        let post_hs = server_step(&mut srv, &cfin);
        assert!(!srv.is_handshaking());

        // QueryContextAttributes: STREAM_SIZES, CONNECTION_INFO, APPLICATION_PROTOCOL, REMOTE_CERT_CONTEXT
        let mut sizes = std::mem::zeroed::<SecPkgContextStreamSizes>();
        assert_eq!(
            QueryContextAttributesA(
                &mut ctx as *mut SecHandle as *mut c_void,
                SECPKG_ATTR_STREAM_SIZES,
                &mut sizes as *mut _ as *mut c_void,
            ),
            SEC_E_OK
        );
        assert_eq!(sizes.cb_header, STREAM_HEADER_SIZE);
        assert_eq!(sizes.cb_trailer, STREAM_TRAILER_SIZE);

        let mut cinfo = std::mem::zeroed::<SecPkgContextConnectionInfo>();
        assert_eq!(
            QueryContextAttributesA(
                &mut ctx as *mut SecHandle as *mut c_void,
                SECPKG_ATTR_CONNECTION_INFO,
                &mut cinfo as *mut _ as *mut c_void,
            ),
            SEC_E_OK
        );
        assert_eq!(cinfo.dw_protocol, SP_PROT_TLS1_3_CLIENT);

        let mut alpn_out = std::mem::zeroed::<SecPkgContextApplicationProtocol>();
        assert_eq!(
            QueryContextAttributesA(
                &mut ctx as *mut SecHandle as *mut c_void,
                SECPKG_ATTR_APPLICATION_PROTOCOL,
                &mut alpn_out as *mut _ as *mut c_void,
            ),
            SEC_E_OK
        );
        assert_eq!(alpn_out.proto_nego_status, 1);
        assert_eq!(
            &alpn_out.protocol_id[..alpn_out.protocol_id_size as usize],
            b"h2"
        );

        // Verify RFC 9190 §2.3 EAP-TLS 1.3 key derivation matches peer rustls exporter byte-for-byte
        let mut eap13 = super::schannel::SecPkgContextEapKeyBlock {
            rgb_keys: [0; 128],
            rgb_ivs: [0xFF; 64],
        };
        assert_eq!(
            QueryContextAttributesA(
                &mut ctx as *mut SecHandle as *mut c_void,
                super::schannel::SECPKG_ATTR_EAP_KEY_BLOCK,
                &mut eap13 as *mut _ as *mut c_void,
            ),
            SEC_E_OK
        );
        let mut expected_eap13 = [0u8; 128];
        srv.export_keying_material(
            &mut expected_eap13,
            b"EXPORTER_EAP_TLS_Key_Material",
            Some(&[0x0Du8]),
        )
        .unwrap();
        assert_eq!(eap13.rgb_keys, expected_eap13);
        assert_eq!(eap13.rgb_ivs, [0u8; 64]);

        // Peer cert context + CertGetCertificateChain + CertVerifyCertificateChainPolicy + CryptEncodeObjectEx(SPKI)
        let mut cert_ptr: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            QueryContextAttributesA(
                &mut ctx as *mut SecHandle as *mut c_void,
                SECPKG_ATTR_REMOTE_CERT_CONTEXT,
                &mut cert_ptr as *mut _ as *mut c_void,
            ),
            SEC_E_OK
        );
        assert!(!cert_ptr.is_null());

        let mut chain_ptr: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            crypt32::CertGetCertificateChain(
                std::ptr::null_mut(),
                cert_ptr,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                &mut chain_ptr,
            ),
            1
        );
        assert!(!chain_ptr.is_null());

        // Verify SSL policy passes for matching hostname "test.example.com" (CA was in hRootStore)
        let host_ok: Vec<u16> = "test.example.com\0".encode_utf16().collect();
        #[repr(C)]
        struct SslPara {
            cb: u32,
            auth: u32,
            checks: u32,
            host: *const u16,
        }
        #[repr(C)]
        struct PolPara {
            cb: u32,
            flags: u32,
            extra: *const c_void,
        }
        #[repr(C)]
        struct PolStatus {
            cb: u32,
            err: u32,
            ci: i32,
            ei: i32,
            extra: *mut c_void,
        }

        let ssl_ok = SslPara {
            cb: 24,
            auth: 2,
            checks: 0,
            host: host_ok.as_ptr(),
        };
        let para_ok = PolPara {
            cb: 16,
            flags: 0,
            extra: &ssl_ok as *const _ as *const c_void,
        };
        let mut status_ok = PolStatus {
            cb: 24,
            err: 99,
            ci: 0,
            ei: 0,
            extra: std::ptr::null_mut(),
        };
        assert_eq!(
            crypt32::CertVerifyCertificateChainPolicy(
                4 as *const u8,
                chain_ptr,
                &para_ok as *const _ as *const c_void,
                &mut status_ok as *mut _ as *mut c_void,
            ),
            1
        );
        assert_eq!(status_ok.err, 0);

        // Verify SSL policy FAILS with CERT_E_CN_NO_MATCH for wrong hostname
        let host_bad: Vec<u16> = "evil.example.com\0".encode_utf16().collect();
        let ssl_bad = SslPara {
            cb: 24,
            auth: 2,
            checks: 0,
            host: host_bad.as_ptr(),
        };
        let para_bad = PolPara {
            cb: 16,
            flags: 0,
            extra: &ssl_bad as *const _ as *const c_void,
        };
        let mut status_bad = PolStatus {
            cb: 24,
            err: 0,
            ci: 0,
            ei: 0,
            extra: std::ptr::null_mut(),
        };
        assert_eq!(
            crypt32::CertVerifyCertificateChainPolicy(
                4 as *const u8,
                chain_ptr,
                &para_bad as *const _ as *const c_void,
                &mut status_bad as *mut _ as *mut c_void,
            ),
            1
        );
        assert_eq!(status_bad.err, crypt32::CERT_E_CN_NO_MATCH);

        // CryptEncodeObjectEx(X509_PUBLIC_KEY_INFO) matches leaf cert SPKI DER
        let cc = std::ptr::read_unaligned(cert_ptr as *const CertContext);
        let spki_ptr = &(*cc.p_cert_info).subject_public_key_info as *const _ as *const c_void;
        let mut spki_len = 0u32;
        assert_eq!(
            crypt32::CryptEncodeObjectEx(
                1,
                8 as *const u8,
                spki_ptr,
                0,
                std::ptr::null(),
                std::ptr::null_mut(),
                &mut spki_len
            ),
            1
        );
        assert_eq!(spki_len, 44); // Ed25519 SPKI is exactly 44 bytes DER
        let mut spki_der = vec![0u8; spki_len as usize];
        assert_eq!(
            crypt32::CryptEncodeObjectEx(
                1,
                8 as *const u8,
                spki_ptr,
                0,
                std::ptr::null(),
                spki_der.as_mut_ptr() as *mut c_void,
                &mut spki_len
            ),
            1
        );
        assert!(TEST_LEAF_DER
            .windows(spki_der.len())
            .any(|w| w == spki_der.as_slice()));

        crypt32::CertFreeCertificateChain(chain_ptr);
        assert_eq!(crypt32::CertFreeCertificateContext(cert_ptr), 1);

        // EncryptMessage -> Server decrypts exact application request
        let msg = b"GET /health HTTP/1.1\r\nHost: test.example.com\r\n\r\n";
        let mut wire = vec![0u8; sizes.cb_header as usize + msg.len() + sizes.cb_trailer as usize];
        let hdr_len = sizes.cb_header as usize;
        wire[hdr_len..hdr_len + msg.len()].copy_from_slice(msg);
        let mut enc_bufs = [
            SecBuffer {
                cb_buffer: sizes.cb_header,
                buffer_type: SECBUFFER_STREAM_HEADER,
                pv_buffer: wire.as_mut_ptr() as *mut c_void,
            },
            SecBuffer {
                cb_buffer: msg.len() as u32,
                buffer_type: SECBUFFER_DATA,
                pv_buffer: wire.as_mut_ptr().add(hdr_len) as *mut c_void,
            },
            SecBuffer {
                cb_buffer: sizes.cb_trailer,
                buffer_type: SECBUFFER_STREAM_TRAILER,
                pv_buffer: wire.as_mut_ptr().add(hdr_len + msg.len()) as *mut c_void,
            },
            SecBuffer {
                cb_buffer: 0,
                buffer_type: SECBUFFER_EMPTY,
                pv_buffer: std::ptr::null_mut(),
            },
        ];
        let mut enc_desc = SecBufferDesc {
            ul_version: 0,
            c_buffers: 4,
            p_buffers: enc_bufs.as_mut_ptr(),
        };
        assert_eq!(
            EncryptMessage(
                &mut ctx as *mut SecHandle as *mut c_void,
                0,
                &mut enc_desc as *mut _ as *mut c_void,
                0
            ),
            SEC_E_OK
        );
        let total_enc = (enc_bufs[0].cb_buffer + enc_bufs[1].cb_buffer + enc_bufs[2].cb_buffer) as usize;
        let _ = server_step(&mut srv, &wire[..total_enc]);
        let mut srv_plain = vec![0u8; msg.len()];
        srv.reader().read_exact(&mut srv_plain).unwrap();
        assert_eq!(&srv_plain, msg);

        // Server sends response (+ TLS 1.3 post-handshake NewSessionTicket in post_hs!) + close_notify
        let resp = b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nOK";
        srv.writer().write_all(resp).unwrap();
        srv.writer().flush().unwrap();
        srv.send_close_notify();
        let mut srv_wire = post_hs;
        while srv.wants_write() {
            if srv.write_tls(&mut srv_wire).unwrap() == 0 {
                break;
            }
        }

        // DecryptMessage handles post-handshake NewSessionTicket, extracts exact resp, then SEC_I_CONTEXT_EXPIRED
        let mut recv_buf = srv_wire;
        let mut got_plain = Vec::new();
        let mut saw_expired = false;
        for _ in 0..8 {
            let mut dec_bufs = [
                SecBuffer {
                    cb_buffer: recv_buf.len() as u32,
                    buffer_type: SECBUFFER_DATA,
                    pv_buffer: recv_buf.as_mut_ptr() as *mut c_void,
                },
                SecBuffer {
                    cb_buffer: 0,
                    buffer_type: SECBUFFER_EMPTY,
                    pv_buffer: std::ptr::null_mut(),
                },
                SecBuffer {
                    cb_buffer: 0,
                    buffer_type: SECBUFFER_EMPTY,
                    pv_buffer: std::ptr::null_mut(),
                },
                SecBuffer {
                    cb_buffer: 0,
                    buffer_type: SECBUFFER_EMPTY,
                    pv_buffer: std::ptr::null_mut(),
                },
            ];
            let mut dec_desc = SecBufferDesc {
                ul_version: 0,
                c_buffers: 4,
                p_buffers: dec_bufs.as_mut_ptr(),
            };
            let ds = DecryptMessage(
                &mut ctx as *mut SecHandle as *mut c_void,
                &mut dec_desc as *mut _ as *mut c_void,
                0,
                std::ptr::null_mut(),
            );
            if ds == SEC_I_CONTEXT_EXPIRED {
                saw_expired = true;
                break;
            }
            assert_eq!(ds, SEC_E_OK);
            for b in &dec_bufs {
                if b.buffer_type == SECBUFFER_DATA && b.cb_buffer > 0 {
                    got_plain.extend_from_slice(std::slice::from_raw_parts(
                        b.pv_buffer as *const u8,
                        b.cb_buffer as usize,
                    ));
                }
            }
            let next = dec_bufs
                .iter()
                .find(|b| b.buffer_type == SECBUFFER_EXTRA && b.cb_buffer > 0)
                .map(|b| {
                    std::slice::from_raw_parts(b.pv_buffer as *const u8, b.cb_buffer as usize)
                        .to_vec()
                })
                .unwrap_or_default();
            recv_buf = next;
            if recv_buf.is_empty() {
                break;
            }
        }
        assert_eq!(&got_plain, resp);
        assert!(saw_expired);

        // Client shutdown via ApplyControlToken(SCHANNEL_SHUTDOWN) + InitializeSecurityContextA
        let mut shut_tok = SCHANNEL_SHUTDOWN;
        let mut ctl_buf = SecBuffer {
            cb_buffer: 4,
            buffer_type: SECBUFFER_TOKEN,
            pv_buffer: &mut shut_tok as *mut u32 as *mut c_void,
        };
        let mut ctl_desc = SecBufferDesc {
            ul_version: 0,
            c_buffers: 1,
            p_buffers: &mut ctl_buf,
        };
        assert_eq!(
            ApplyControlToken(
                &mut ctx as *mut SecHandle as *mut c_void,
                &mut ctl_desc as *mut _ as *mut c_void
            ),
            SEC_E_OK
        );
        out_buf = SecBuffer {
            cb_buffer: 0,
            buffer_type: SECBUFFER_TOKEN,
            pv_buffer: std::ptr::null_mut(),
        };
        assert_eq!(
            InitializeSecurityContextA(
                &mut cred as *mut SecHandle as *mut c_void,
                &mut ctx as *mut SecHandle as *mut c_void,
                std::ptr::null(),
                req,
                0,
                0,
                std::ptr::null_mut(),
                0,
                &mut ctx as *mut SecHandle as *mut c_void,
                &mut out_desc as *mut SecBufferDesc as *mut c_void,
                &mut attrs,
                std::ptr::null_mut(),
            ),
            SEC_E_OK
        );
        assert!(!out_buf.pv_buffer.is_null() && out_buf.cb_buffer > 0);
        assert_eq!(FreeContextBuffer(out_buf.pv_buffer), SEC_E_OK);

        assert_eq!(
            DeleteSecurityContext(&mut ctx as *mut SecHandle as *mut c_void),
            SEC_E_OK
        );
        assert_eq!(
            FreeCredentialsHandle(&mut cred as *mut SecHandle as *mut c_void),
            SEC_E_OK
        );
        assert_eq!(crypt32::CertCloseStore(ca_store, 0), 1);
    }
}

#[test]
fn auto_validation_rejects_untrusted_root_honestly() {
    unsafe {
        // Acquire default Schannel creds WITHOUT manual validation and WITHOUT test CA -> must reject!
        let pkg = b"Schannel\0";
        let mut cred = SecHandle::default();
        assert_eq!(
            AcquireCredentialsHandleA(
                std::ptr::null(),
                pkg.as_ptr(),
                SECPKG_CRED_OUTBOUND,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut cred as *mut SecHandle as *mut c_void,
                std::ptr::null_mut(),
            ),
            SEC_E_OK
        );
        let mut out_buf = SecBuffer {
            cb_buffer: 0,
            buffer_type: SECBUFFER_TOKEN,
            pv_buffer: std::ptr::null_mut(),
        };
        let mut out_desc = SecBufferDesc {
            ul_version: 0,
            c_buffers: 1,
            p_buffers: &mut out_buf,
        };
        let mut ctx = SecHandle::default();
        let target = b"test.example.com\0";
        let req = ISC_REQ_ALLOCATE_MEMORY | ISC_REQ_STREAM;

        assert_eq!(
            InitializeSecurityContextA(
                &mut cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
                target.as_ptr(),
                req,
                0,
                0,
                std::ptr::null_mut(),
                0,
                &mut ctx as *mut _ as *mut c_void,
                &mut out_desc as *mut _ as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            SEC_I_CONTINUE_NEEDED
        );
        let ch = std::slice::from_raw_parts(
            out_buf.pv_buffer as *const u8,
            out_buf.cb_buffer as usize,
        )
        .to_vec();
        assert_eq!(FreeContextBuffer(out_buf.pv_buffer), SEC_E_OK);

        let mut srv = make_test_server(&[&rustls::version::TLS12], vec![]);
        let mut srv_flight = server_step(&mut srv, &ch);
        let mut in_buf = SecBuffer {
            cb_buffer: srv_flight.len() as u32,
            buffer_type: SECBUFFER_TOKEN,
            pv_buffer: srv_flight.as_mut_ptr() as *mut c_void,
        };
        let mut in_desc = SecBufferDesc {
            ul_version: 0,
            c_buffers: 1,
            p_buffers: &mut in_buf,
        };
        let mut out_buf2 = SecBuffer {
            cb_buffer: 0,
            buffer_type: SECBUFFER_TOKEN,
            pv_buffer: std::ptr::null_mut(),
        };
        let mut out_desc2 = SecBufferDesc {
            ul_version: 0,
            c_buffers: 1,
            p_buffers: &mut out_buf2,
        };
        let res = InitializeSecurityContextA(
            &mut cred as *mut _ as *mut c_void,
            &mut ctx as *mut _ as *mut c_void,
            target.as_ptr(),
            req,
            0,
            0,
            &mut in_desc as *mut _ as *mut c_void,
            0,
            &mut ctx as *mut _ as *mut c_void,
            &mut out_desc2 as *mut _ as *mut c_void,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        );
        assert_eq!(res, SEC_E_UNTRUSTED_ROOT);
        assert_eq!(
            DeleteSecurityContext(&mut ctx as *mut _ as *mut c_void),
            SEC_E_OK
        );
        assert_eq!(
            FreeCredentialsHandle(&mut cred as *mut _ as *mut c_void),
            SEC_E_OK
        );
    }
}

#[test]
fn sch_credentials_v5_tls12_and_custom_chain_engine_exclusive_root() {
    unsafe {
        // Build SCH_CREDENTIALS (v5) disabling TLS 1.3 via TLS_PARAMETERS.grbitDisabledProtocols
        // and enabling manual cert validation (verifying via CertCreateCertificateChainEngine!).
        let mut tls_params = [0u8; 0x28];
        std::ptr::write_unaligned(
            tls_params.as_mut_ptr().add(0x10) as *mut u32,
            SP_PROT_TLS1_3_CLIENT,
        );

        let mut cred_v5 = [0u8; 0x48];
        std::ptr::write_unaligned(cred_v5.as_mut_ptr() as *mut u32, SCH_CREDENTIALS_VERSION);
        std::ptr::write_unaligned(
            cred_v5.as_mut_ptr().add(0x34) as *mut u32,
            SCH_CRED_MANUAL_CRED_VALIDATION,
        );
        std::ptr::write_unaligned(cred_v5.as_mut_ptr().add(0x38) as *mut u32, 1u32);
        std::ptr::write_unaligned(
            cred_v5.as_mut_ptr().add(0x40) as *mut *const u8,
            tls_params.as_ptr(),
        );

        let pkg_w: Vec<u16> = "Microsoft Unified Security Protocol Provider\0"
            .encode_utf16()
            .collect();
        let mut cred = SecHandle::default();
        assert_eq!(
            AcquireCredentialsHandleW(
                std::ptr::null(),
                pkg_w.as_ptr(),
                SECPKG_CRED_OUTBOUND,
                std::ptr::null_mut(),
                cred_v5.as_mut_ptr() as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
            ),
            SEC_E_OK
        );

        let target_w: Vec<u16> = "127.0.0.1\0".encode_utf16().collect();
        let mut ctx = SecHandle::default();
        let mut srv = make_test_server(&[&rustls::version::TLS12], vec![]);
        let req = ISC_REQ_ALLOCATE_MEMORY | ISC_REQ_STREAM;

        let mut out_buf = SecBuffer {
            cb_buffer: 0,
            buffer_type: SECBUFFER_TOKEN,
            pv_buffer: std::ptr::null_mut(),
        };
        let mut out_desc = SecBufferDesc {
            ul_version: 0,
            c_buffers: 1,
            p_buffers: &mut out_buf,
        };
        assert_eq!(
            InitializeSecurityContextW(
                &mut cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
                target_w.as_ptr(),
                req,
                0,
                0,
                std::ptr::null_mut(),
                0,
                &mut ctx as *mut _ as *mut c_void,
                &mut out_desc as *mut _ as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            SEC_I_CONTINUE_NEEDED
        );

        // Drive TLS 1.2 2-RTT handshake to completion
        let mut to_server = std::slice::from_raw_parts(
            out_buf.pv_buffer as *const u8,
            out_buf.cb_buffer as usize,
        )
        .to_vec();
        assert_eq!(FreeContextBuffer(out_buf.pv_buffer), SEC_E_OK);
        let client_random: [u8; 32] = to_server[11..43].try_into().unwrap();
        let mut server_random: Option<[u8; 32]> = None;
        let mut done = false;
        for _ in 0..6 {
            let mut from_server = server_step(&mut srv, &to_server);
            if server_random.is_none() && from_server.len() >= 43 && from_server[0] == 22 && from_server[5] == 2 {
                server_random = Some(from_server[11..43].try_into().unwrap());
            }
            if from_server.is_empty() && !srv.is_handshaking() {
                break;
            }
            let mut in_buf = SecBuffer {
                cb_buffer: from_server.len() as u32,
                buffer_type: SECBUFFER_TOKEN,
                pv_buffer: from_server.as_mut_ptr() as *mut c_void,
            };
            let mut in_desc = SecBufferDesc {
                ul_version: 0,
                c_buffers: 1,
                p_buffers: &mut in_buf,
            };
            let mut ob = SecBuffer {
                cb_buffer: 0,
                buffer_type: SECBUFFER_TOKEN,
                pv_buffer: std::ptr::null_mut(),
            };
            let mut od = SecBufferDesc {
                ul_version: 0,
                c_buffers: 1,
                p_buffers: &mut ob,
            };
            let st = InitializeSecurityContextW(
                &mut cred as *mut _ as *mut c_void,
                &mut ctx as *mut _ as *mut c_void,
                target_w.as_ptr(),
                req,
                0,
                0,
                &mut in_desc as *mut _ as *mut c_void,
                0,
                &mut ctx as *mut _ as *mut c_void,
                &mut od as *mut _ as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            to_server = if !ob.pv_buffer.is_null() && ob.cb_buffer > 0 {
                let v = std::slice::from_raw_parts(ob.pv_buffer as *const u8, ob.cb_buffer as usize)
                    .to_vec();
                assert_eq!(FreeContextBuffer(ob.pv_buffer), SEC_E_OK);
                v
            } else {
                Vec::new()
            };
            if st == SEC_E_OK {
                done = true;
                break;
            }
            assert_eq!(st, SEC_I_CONTINUE_NEEDED);
        }
        assert!(done, "TLS 1.2 handshake did not complete");

        // Verify RFC 5216 §2.3 EAP-TLS 1.2 key derivation:
        //   rgb_keys = TLS-PRF-128(master_secret, "client EAP encryption", client.random || server.random)
        //   rgb_ivs  = TLS-PRF-64("",            "client EAP encryption", client.random || server.random)
        let mut eap12 = super::schannel::SecPkgContextEapKeyBlock {
            rgb_keys: [0; 128],
            rgb_ivs: [0; 64],
        };
        assert_eq!(
            QueryContextAttributesW(
                &mut ctx as *mut _ as *mut c_void,
                super::schannel::SECPKG_ATTR_EAP_KEY_BLOCK,
                &mut eap12 as *mut _ as *mut c_void,
            ),
            SEC_E_OK
        );
        let mut expected_eap12_master = [0u8; 192];
        srv.export_keying_material(&mut expected_eap12_master, b"client EAP encryption", None)
            .unwrap();
        assert_eq!(eap12.rgb_keys, expected_eap12_master[..128]);
        assert_ne!(
            eap12.rgb_ivs,
            expected_eap12_master[128..192],
            "RFC 5216 §2.3 IV block must use empty-secret PRF, not continuation of master-secret exporter"
        );
        // Independently derive RFC 5216 §2.3 IV block from wire randoms via rustls's TLS 1.2
        // PRF provider (`for_secret` with empty secret `""`) and verify independent SHA-256 /
        // SHA-384 RFC 5246 §5 known-answer vectors.
        let s_rand = server_random.expect("captured TLS 1.2 ServerHello random");
        let mut seed = [0u8; 64];
        seed[..32].copy_from_slice(&client_random);
        seed[32..64].copy_from_slice(&s_rand);
        let mut expected_ivs = [0u8; 64];
        match srv.negotiated_cipher_suite() {
            Some(rustls::SupportedCipherSuite::Tls12(s)) => {
                s.prf_provider
                    .for_secret(&mut expected_ivs, &[], b"client EAP encryption", &seed);
            }
            other => panic!("expected TLS 1.2 cipher suite, got {other:?}"),
        }
        assert_eq!(eap12.rgb_ivs, expected_ivs);
        assert_ne!(eap12.rgb_ivs, [0u8; 64]);

        // Known-answer vectors for RFC 5216 §2.3 empty-secret TLS-PRF-64("", "client EAP encryption", 0x00..0x3f)
        // independently computed via Python hmac/hashlib for both SHA-256 and SHA-384 PRFs.
        let mut kat_seed = [0u8; 64];
        for (i, b) in kat_seed.iter_mut().enumerate() {
            *b = i as u8;
        }
        let mut kat_out = [0u8; 64];
        super::schannel::tls12_prf(
            crate::misc::bcrypt::Digest::Sha256,
            &[],
            b"client EAP encryption",
            &kat_seed,
            &mut kat_out,
        );
        let kat_hex: String = kat_out.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            kat_hex,
            "0c0ec968133bf4d5f8cc06ccbe36e94f37ef0f502bf0cb50222a7ec2e4829cf29965119282feda35bb44b0a5481a6113c382873b95626a434ee027e897c9553d"
        );
        super::schannel::tls12_prf(
            crate::misc::bcrypt::Digest::Sha384,
            &[],
            b"client EAP encryption",
            &kat_seed,
            &mut kat_out,
        );
        let kat384_hex: String = kat_out.iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(
            kat384_hex,
            "cf201e31879f2d87f90c0c77f12f3221a1a9f86826a6023d46c4d0b46025ea3dc1a445ca9c97630797c520ca5babc74dee8a39c82a10299e69d8c295ba48e5f4"
        );

        let mut cinfo = std::mem::zeroed::<SecPkgContextConnectionInfo>();
        assert_eq!(
            QueryContextAttributesW(
                &mut ctx as *mut _ as *mut c_void,
                SECPKG_ATTR_CONNECTION_INFO,
                &mut cinfo as *mut _ as *mut c_void,
            ),
            SEC_E_OK
        );
        assert_eq!(cinfo.dw_protocol, SP_PROT_TLS1_2_CLIENT);

        // Verify peer cert via custom CertCreateCertificateChainEngine(hExclusiveRoot = ca_store)
        let mut cert_ptr: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            QueryContextAttributesW(
                &mut ctx as *mut _ as *mut c_void,
                SECPKG_ATTR_REMOTE_CERT_CONTEXT,
                &mut cert_ptr as *mut _ as *mut c_void,
            ),
            SEC_E_OK
        );
        let ca_store = make_ca_memory_store();
        let mut eng_cfg = [0u8; 0x58];
        std::ptr::write_unaligned(eng_cfg.as_mut_ptr() as *mut u32, 0x58u32);
        std::ptr::write_unaligned(
            eng_cfg.as_mut_ptr().add(0x40) as *mut *mut c_void,
            ca_store,
        );
        let mut engine: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            crypt32::CertCreateCertificateChainEngine(
                eng_cfg.as_ptr() as *const c_void,
                &mut engine
            ),
            1
        );

        let mut chain_ptr: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            crypt32::CertGetCertificateChain(
                engine,
                cert_ptr,
                std::ptr::null(),
                std::ptr::null_mut(),
                std::ptr::null(),
                0,
                std::ptr::null_mut(),
                &mut chain_ptr,
            ),
            1
        );

        #[repr(C)]
        struct SslPara {
            cb: u32,
            auth: u32,
            checks: u32,
            host: *const u16,
        }
        #[repr(C)]
        struct PolPara {
            cb: u32,
            flags: u32,
            extra: *const c_void,
        }
        #[repr(C)]
        struct PolStatus {
            cb: u32,
            err: u32,
            ci: i32,
            ei: i32,
            extra: *mut c_void,
        }
        let ssl = SslPara {
            cb: 24,
            auth: 2,
            checks: 0,
            host: target_w.as_ptr(),
        };
        let para = PolPara {
            cb: 16,
            flags: 0,
            extra: &ssl as *const _ as *const c_void,
        };
        let mut status = PolStatus {
            cb: 24,
            err: 99,
            ci: 0,
            ei: 0,
            extra: std::ptr::null_mut(),
        };
        assert_eq!(
            crypt32::CertVerifyCertificateChainPolicy(
                4 as *const u8,
                chain_ptr,
                &para as *const _ as *const c_void,
                &mut status as *mut _ as *mut c_void,
            ),
            1
        );
        assert_eq!(status.err, 0);

        crypt32::CertFreeCertificateChain(chain_ptr);
        crypt32::CertFreeCertificateChainEngine(engine);
        assert_eq!(crypt32::CertFreeCertificateContext(cert_ptr), 1);
        assert_eq!(crypt32::CertCloseStore(ca_store, 0), 1);
        assert_eq!(
            DeleteSecurityContext(&mut ctx as *mut _ as *mut c_void),
            SEC_E_OK
        );
        assert_eq!(
            FreeCredentialsHandle(&mut cred as *mut _ as *mut c_void),
            SEC_E_OK
        );
    }
}

#[test]
fn query_context_cipher_info_names_creds_and_shutdown_close_notify() {
    assert_eq!(std::mem::size_of::<SecPkgContextCipherInfo>(), 0x2A8);
    assert_eq!(
        std::mem::offset_of!(SecPkgContextCipherInfo, sz_cipher_suite),
        0x10
    );
    assert_eq!(
        std::mem::offset_of!(SecPkgContextCipherInfo, sz_cipher),
        0x90
    );
    assert_eq!(
        std::mem::offset_of!(SecPkgContextCipherInfo, dw_cipher_len),
        0x110
    );
    assert_eq!(
        std::mem::offset_of!(SecPkgContextCipherInfo, sz_hash),
        0x118
    );
    assert_eq!(
        std::mem::offset_of!(SecPkgContextCipherInfo, sz_exchange),
        0x19C
    );
    assert_eq!(
        std::mem::offset_of!(SecPkgContextCipherInfo, sz_certificate),
        0x224
    );

    unsafe {
        let ca_store = make_ca_memory_store();
        let mut cred_cfg = [0u8; 0x50];
        std::ptr::write_unaligned(cred_cfg.as_mut_ptr() as *mut u32, SCHANNEL_CRED_VERSION);
        std::ptr::write_unaligned(
            cred_cfg.as_mut_ptr().add(0x10) as *mut *mut c_void,
            ca_store,
        );

        let principal = b"client@test.example.com\0";
        let pkg = b"Schannel\0";
        let mut cred = SecHandle::default();
        assert_eq!(
            AcquireCredentialsHandleA(
                principal.as_ptr(),
                pkg.as_ptr(),
                SECPKG_CRED_OUTBOUND,
                std::ptr::null_mut(),
                cred_cfg.as_mut_ptr() as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
            ),
            SEC_E_OK
        );

        // QueryCredentialsAttributesA & W (SECPKG_CRED_ATTR_NAMES + SUPPORTED_PROTOCOLS)
        let mut cred_names_a = SecPkgContextNamesA {
            s_user_name: std::ptr::null_mut(),
        };
        assert_eq!(
            QueryCredentialsAttributesA(
                &mut cred as *mut _ as *mut c_void,
                SECPKG_CRED_ATTR_NAMES,
                &mut cred_names_a as *mut _ as *mut c_void,
            ),
            SEC_E_OK
        );
        assert!(!cred_names_a.s_user_name.is_null());
        assert_eq!(
            crate::strings::from_ansi(cred_names_a.s_user_name),
            "client@test.example.com"
        );
        assert_eq!(
            FreeContextBuffer(cred_names_a.s_user_name as *mut c_void),
            SEC_E_OK
        );

        let mut cred_names_w = SecPkgContextNamesW {
            s_user_name: std::ptr::null_mut(),
        };
        assert_eq!(
            QueryCredentialsAttributesW(
                &mut cred as *mut _ as *mut c_void,
                SECPKG_CRED_ATTR_NAMES,
                &mut cred_names_w as *mut _ as *mut c_void,
            ),
            SEC_E_OK
        );
        assert!(!cred_names_w.s_user_name.is_null());
        assert_eq!(
            crate::strings::from_wide(cred_names_w.s_user_name),
            "client@test.example.com"
        );
        assert_eq!(
            FreeContextBuffer(cred_names_w.s_user_name as *mut c_void),
            SEC_E_OK
        );

        let mut sup_prot = SecPkgCredSupportedProtocols { grbit_protocol: 0 };
        assert_eq!(
            QueryCredentialsAttributesA(
                &mut cred as *mut _ as *mut c_void,
                0x58, // SECPKG_ATTR_SUPPORTED_PROTOCOLS (minschannel.h)
                &mut sup_prot as *mut _ as *mut c_void,
            ),
            SEC_E_OK
        );
        assert_eq!(
            sup_prot.grbit_protocol,
            SP_PROT_TLS1_2_CLIENT | SP_PROT_TLS1_3_CLIENT
        );

        // Complete a TLS 1.3 handshake
        let target = b"test.example.com\0";
        let mut ctx = SecHandle::default();
        let req = ISC_REQ_ALLOCATE_MEMORY | ISC_REQ_STREAM;
        let mut ob = SecBuffer {
            cb_buffer: 0,
            buffer_type: SECBUFFER_TOKEN,
            pv_buffer: std::ptr::null_mut(),
        };
        let mut od = SecBufferDesc {
            ul_version: 0,
            c_buffers: 1,
            p_buffers: &mut ob,
        };
        assert_eq!(
            InitializeSecurityContextA(
                &mut cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
                target.as_ptr(),
                req,
                0,
                0,
                std::ptr::null_mut(),
                0,
                &mut ctx as *mut _ as *mut c_void,
                &mut od as *mut _ as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            SEC_I_CONTINUE_NEEDED
        );
        let ch = std::slice::from_raw_parts(ob.pv_buffer as *const u8, ob.cb_buffer as usize)
            .to_vec();
        assert_eq!(FreeContextBuffer(ob.pv_buffer), SEC_E_OK);

        let mut srv = make_test_server(&[&rustls::version::TLS13], vec![]);
        let mut sf = server_step(&mut srv, &ch);
        let mut ib = SecBuffer {
            cb_buffer: sf.len() as u32,
            buffer_type: SECBUFFER_TOKEN,
            pv_buffer: sf.as_mut_ptr() as *mut c_void,
        };
        let mut id = SecBufferDesc {
            ul_version: 0,
            c_buffers: 1,
            p_buffers: &mut ib,
        };
        ob = SecBuffer {
            cb_buffer: 0,
            buffer_type: SECBUFFER_TOKEN,
            pv_buffer: std::ptr::null_mut(),
        };
        assert_eq!(
            InitializeSecurityContextA(
                &mut cred as *mut _ as *mut c_void,
                &mut ctx as *mut _ as *mut c_void,
                target.as_ptr(),
                req,
                0,
                0,
                &mut id as *mut _ as *mut c_void,
                0,
                &mut ctx as *mut _ as *mut c_void,
                &mut od as *mut _ as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            SEC_E_OK
        );
        let cfin = std::slice::from_raw_parts(ob.pv_buffer as *const u8, ob.cb_buffer as usize)
            .to_vec();
        assert_eq!(FreeContextBuffer(ob.pv_buffer), SEC_E_OK);
        let _ = server_step(&mut srv, &cfin);
        assert!(!srv.is_handshaking());

        // QueryContextAttributes: SIZES, STREAM_SIZES, CONNECTION_INFO, CIPHER_INFO, ISSUER_LIST_EX, NAMES (A & W)
        let mut ctx_sizes = std::mem::zeroed::<SecPkgContextSizes>();
        assert_eq!(
            QueryContextAttributesA(
                &mut ctx as *mut _ as *mut c_void,
                SECPKG_ATTR_SIZES,
                &mut ctx_sizes as *mut _ as *mut c_void
            ),
            SEC_E_OK
        );
        assert_eq!(ctx_sizes.cb_max_token, STREAM_MAX_MESSAGE);

        let mut ci = std::mem::zeroed::<SecPkgContextCipherInfo>();
        assert_eq!(
            QueryContextAttributesW(
                &mut ctx as *mut _ as *mut c_void,
                SECPKG_ATTR_CIPHER_INFO,
                &mut ci as *mut _ as *mut c_void
            ),
            SEC_E_OK
        );
        assert_eq!(ci.dw_version, SECPKGCONTEXT_CIPHERINFO_V1);
        assert_eq!(ci.dw_protocol, SP_PROT_TLS1_3_CLIENT);
        assert!(matches!(ci.dw_cipher_suite, 0x1301 | 0x1302 | 0x1303));
        let suite_str = crate::strings::from_wide(ci.sz_cipher_suite.as_ptr());
        assert!(suite_str.starts_with("TLS_"), "unexpected suite {suite_str}");
        assert!(ci.dw_cipher_len == 128 || ci.dw_cipher_len == 256);
        assert!(ci.dw_hash_len == 256 || ci.dw_hash_len == 384);

        let mut issuers = SecPkgContextIssuerListInfoEx {
            a_issuers: 1 as *mut c_void,
            c_issuers: 99,
        };
        assert_eq!(
            QueryContextAttributesA(
                &mut ctx as *mut _ as *mut c_void,
                SECPKG_ATTR_ISSUER_LIST_EX,
                &mut issuers as *mut _ as *mut c_void
            ),
            SEC_E_OK
        );
        assert_eq!(issuers.c_issuers, 0);
        assert!(issuers.a_issuers.is_null());

        let mut names_a = SecPkgContextNamesA {
            s_user_name: std::ptr::null_mut(),
        };
        assert_eq!(
            QueryContextAttributesA(
                &mut ctx as *mut _ as *mut c_void,
                SECPKG_ATTR_NAMES,
                &mut names_a as *mut _ as *mut c_void
            ),
            SEC_E_OK
        );
        assert_eq!(
            crate::strings::from_ansi(names_a.s_user_name),
            "test.example.com"
        );
        assert_eq!(
            FreeContextBuffer(names_a.s_user_name as *mut c_void),
            SEC_E_OK
        );

        let mut names_w = SecPkgContextNamesW {
            s_user_name: std::ptr::null_mut(),
        };
        assert_eq!(
            QueryContextAttributesW(
                &mut ctx as *mut _ as *mut c_void,
                SECPKG_ATTR_NAMES,
                &mut names_w as *mut _ as *mut c_void
            ),
            SEC_E_OK
        );
        assert_eq!(
            crate::strings::from_wide(names_w.s_user_name),
            "test.example.com"
        );
        assert_eq!(
            FreeContextBuffer(names_w.s_user_name as *mut c_void),
            SEC_E_OK
        );

        // ApplyControlToken(SCHANNEL_SHUTDOWN) -> retry after BUFFER_TOO_SMALL -> server observes genuine close_notify EOF!
        let mut shut_tok = SCHANNEL_SHUTDOWN;
        let mut ctl_buf = SecBuffer {
            cb_buffer: 4,
            buffer_type: SECBUFFER_TOKEN,
            pv_buffer: &mut shut_tok as *mut u32 as *mut c_void,
        };
        let mut ctl_desc = SecBufferDesc {
            ul_version: 0,
            c_buffers: 1,
            p_buffers: &mut ctl_buf,
        };
        assert_eq!(
            ApplyControlToken(
                &mut ctx as *mut _ as *mut c_void,
                &mut ctl_desc as *mut _ as *mut c_void
            ),
            SEC_E_OK
        );

        // First try with tiny caller-supplied buffer -> SEC_E_BUFFER_TOO_SMALL, preserving close_notify bytes
        let mut tiny = [0u8; 2];
        let mut tiny_buf = SecBuffer {
            cb_buffer: 2,
            buffer_type: SECBUFFER_TOKEN,
            pv_buffer: tiny.as_mut_ptr() as *mut c_void,
        };
        let mut tiny_desc = SecBufferDesc {
            ul_version: 0,
            c_buffers: 1,
            p_buffers: &mut tiny_buf,
        };
        assert_eq!(
            InitializeSecurityContextA(
                &mut cred as *mut _ as *mut c_void,
                &mut ctx as *mut _ as *mut c_void,
                std::ptr::null(),
                ISC_REQ_STREAM,
                0,
                0,
                std::ptr::null_mut(),
                0,
                &mut ctx as *mut _ as *mut c_void,
                &mut tiny_desc as *mut _ as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            SEC_E_BUFFER_TOO_SMALL
        );

        // Retry with adequate buffer -> emits close_notify TLS record; feed it to server and verify clean EOF!
        let mut alert_buf = [0u8; 128];
        let mut ab = SecBuffer {
            cb_buffer: alert_buf.len() as u32,
            buffer_type: SECBUFFER_TOKEN,
            pv_buffer: alert_buf.as_mut_ptr() as *mut c_void,
        };
        let mut ad = SecBufferDesc {
            ul_version: 0,
            c_buffers: 1,
            p_buffers: &mut ab,
        };
        assert_eq!(
            InitializeSecurityContextA(
                &mut cred as *mut _ as *mut c_void,
                &mut ctx as *mut _ as *mut c_void,
                std::ptr::null(),
                ISC_REQ_STREAM,
                0,
                0,
                std::ptr::null_mut(),
                0,
                &mut ctx as *mut _ as *mut c_void,
                &mut ad as *mut _ as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            SEC_E_OK
        );
        assert!(ab.cb_buffer > 5);
        let mut wire = &alert_buf[..ab.cb_buffer as usize];
        srv.read_tls(&mut wire).unwrap();
        let io_st = srv.process_new_packets().unwrap();
        assert!(
            io_st.peer_has_closed(),
            "server did not receive TLS close_notify"
        );

        assert_eq!(
            DeleteSecurityContext(&mut ctx as *mut _ as *mut c_void),
            SEC_E_OK
        );
        assert_eq!(
            FreeCredentialsHandle(&mut cred as *mut _ as *mut c_void),
            SEC_E_OK
        );
        assert_eq!(crypt32::CertCloseStore(ca_store, 0), 1);
    }
}

#[test]
fn schannel_server_inbound_accept_security_context_and_all_attributes() {
    use super::schannel::{
        SecPkgContextBindings, SecPkgContextCertificates, SecPkgContextEapKeyBlock,
        SecPkgContextFlags, SecPkgContextKeyInfoA, SecPkgContextLifespan,
        SecPkgContextNegotiationInfo, SecPkgContextProtoInfoA, SecPkgContextSessionInfo,
        SecPkgCredCipherStrengths, SecPkgCredSupportedAlgs, SCHANNEL_ALERT, SCHANNEL_SESSION,
        SECPKG_ATTR_AUTHORITY, SECPKG_ATTR_CIPHER_STRENGTHS, SECPKG_ATTR_CLIENT_SPECIFIED_TARGET,
        SECPKG_ATTR_EAP_KEY_BLOCK, SECPKG_ATTR_ENDPOINT_BINDINGS, SECPKG_ATTR_FLAGS,
        SECPKG_ATTR_KEY_INFO, SECPKG_ATTR_LIFESPAN, SECPKG_ATTR_LOCAL_CERT_CONTEXT,
        SECPKG_ATTR_NEGOTIATION_INFO, SECPKG_ATTR_PROTO_INFO, SECPKG_ATTR_ROOT_STORE,
        SECPKG_ATTR_SESSION_INFO, SECPKG_ATTR_SUPPORTED_ALGS, SECPKG_ATTR_SUPPORTED_PROTOCOLS,
        SECPKG_ATTR_UNIQUE_BINDINGS, SECPKG_CRED_INBOUND, SEC_E_NO_CREDENTIALS,
        SP_PROT_TLS1_2_SERVER, SP_PROT_TLS1_3_SERVER,
    };

    unsafe {
        // SecurityFunctionTable slot 6 is AcceptSecurityContext
        let ta = InitSecurityInterfaceA() as *const SecurityFunctionTable;
        assert_ne!((*ta).slots[6], 0);

        // INBOUND without a cert/private key returns SEC_E_NO_CREDENTIALS
        let pkg = b"Schannel\0";
        let mut bad_cred = SecHandle::default();
        assert_eq!(
            AcquireCredentialsHandleA(
                std::ptr::null(),
                pkg.as_ptr(),
                SECPKG_CRED_INBOUND,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut bad_cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
            ),
            SEC_E_NO_CREDENTIALS
        );

        // Create server cert context with attached Ed25519 PKCS#8 private key
        let srv_cert = crypt32::CertCreateCertificateContext(
            1,
            TEST_LEAF_DER.as_ptr(),
            TEST_LEAF_DER.len() as u32,
        );
        assert!(!srv_cert.is_null());
        assert!(crypt32::attach_cert_private_key_pkcs8(
            srv_cert,
            TEST_LEAF_KEY_PKCS8_DER.to_vec()
        ));

        let mut srv_cred_cfg = [0u8; 0x50];
        std::ptr::write_unaligned(srv_cred_cfg.as_mut_ptr() as *mut u32, SCHANNEL_CRED_VERSION);
        std::ptr::write_unaligned(srv_cred_cfg.as_mut_ptr().add(0x04) as *mut u32, 1u32);
        let pa_cred = [srv_cert as *const c_void];
        std::ptr::write_unaligned(
            srv_cred_cfg.as_mut_ptr().add(0x08) as *mut *const *const c_void,
            pa_cred.as_ptr(),
        );
        let mut srv_cred = SecHandle::default();
        assert_eq!(
            AcquireCredentialsHandleA(
                std::ptr::null(),
                pkg.as_ptr(),
                SECPKG_CRED_INBOUND,
                std::ptr::null_mut(),
                srv_cred_cfg.as_mut_ptr() as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut srv_cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
            ),
            SEC_E_OK
        );

        // QueryCredentialsAttributes on server cred: SUPPORTED_ALGS, CIPHER_STRENGTHS, SUPPORTED_PROTOCOLS
        // QueryCredentialsAttributes with exact minschannel.h SDK IDs (0x56, 0x57, 0x58).
        assert_eq!(SECPKG_ATTR_SUPPORTED_ALGS, 0x56);
        assert_eq!(SECPKG_ATTR_CIPHER_STRENGTHS, 0x57);
        assert_eq!(SECPKG_ATTR_SUPPORTED_PROTOCOLS, 0x58);
        let mut algs = SecPkgCredSupportedAlgs {
            c_supported_algs: 0,
            palg_supported_algs: std::ptr::null_mut(),
        };
        assert_eq!(
            QueryCredentialsAttributesA(
                &mut srv_cred as *mut _ as *mut c_void,
                0x56, // SECPKG_ATTR_SUPPORTED_ALGS
                &mut algs as *mut _ as *mut c_void,
            ),
            SEC_E_OK
        );
        assert!(algs.c_supported_algs >= 4 && !algs.palg_supported_algs.is_null());
        FreeContextBuffer(algs.palg_supported_algs as *mut c_void);

        let mut strengths = SecPkgCredCipherStrengths {
            dw_minimum_cipher_strength: 0,
            dw_maximum_cipher_strength: 0,
        };
        assert_eq!(
            QueryCredentialsAttributesA(
                &mut srv_cred as *mut _ as *mut c_void,
                0x57, // SECPKG_ATTR_CIPHER_STRENGTHS
                &mut strengths as *mut _ as *mut c_void,
            ),
            SEC_E_OK
        );
        assert_eq!(strengths.dw_minimum_cipher_strength, 128);
        assert_eq!(strengths.dw_maximum_cipher_strength, 256);

        let mut prots = SecPkgCredSupportedProtocols { grbit_protocol: 0 };
        assert_eq!(
            QueryCredentialsAttributesA(
                &mut srv_cred as *mut _ as *mut c_void,
                0x58, // SECPKG_ATTR_SUPPORTED_PROTOCOLS
                &mut prots as *mut _ as *mut c_void,
            ),
            SEC_E_OK
        );
        assert_eq!(prots.grbit_protocol, SP_PROT_TLS1_2_SERVER | SP_PROT_TLS1_3_SERVER);
        // Non-SDK attribute IDs 0x0F/0x10/0x11 must not be accepted.
        for bad_attr in [0x0Fu32, 0x10, 0x11] {
            assert_eq!(
                QueryCredentialsAttributesA(
                    &mut srv_cred as *mut _ as *mut c_void,
                    bad_attr,
                    &mut prots as *mut _ as *mut c_void,
                ),
                SEC_E_UNSUPPORTED_FUNCTION
            );
        }

        // Client credential trusting TEST_CA_DER
        let ca_store = make_ca_memory_store();
        let mut cli_cred_cfg = [0u8; 0x50];
        std::ptr::write_unaligned(cli_cred_cfg.as_mut_ptr() as *mut u32, SCHANNEL_CRED_VERSION);
        std::ptr::write_unaligned(
            cli_cred_cfg.as_mut_ptr().add(0x10) as *mut *mut c_void,
            ca_store,
        );
        let mut cli_cred = SecHandle::default();
        assert_eq!(
            AcquireCredentialsHandleA(
                std::ptr::null(),
                pkg.as_ptr(),
                SECPKG_CRED_OUTBOUND,
                std::ptr::null_mut(),
                cli_cred_cfg.as_mut_ptr() as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut cli_cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
            ),
            SEC_E_OK
        );

        // Full Schannel Client (InitializeSecurityContext) <-> Schannel Server (AcceptSecurityContext) handshake!
        let target = b"test.example.com\0";
        let cli_req = ISC_REQ_ALLOCATE_MEMORY | ISC_REQ_STREAM | ISC_REQ_CONFIDENTIALITY;
        let srv_req = super::schannel::ASC_REQ_ALLOCATE_MEMORY
            | super::schannel::ASC_REQ_STREAM
            | super::schannel::ASC_REQ_CONFIDENTIALITY
            | super::schannel::ASC_REQ_EXTENDED_ERROR;
        let mut srv_attr = 0u32;
        let mut cli_ctx = SecHandle::default();
        let mut srv_ctx = SecHandle::default();
        let mut c2s = Vec::new();
        let mut s2c = Vec::new();
        let mut cli_done = false;
        let mut srv_done = false;

        // Client step 1 (ClientHello)
        {
            let mut out_b = SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_TOKEN, pv_buffer: std::ptr::null_mut() };
            let mut out_d = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut out_b };
            let st = InitializeSecurityContextA(
                &mut cli_cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
                target.as_ptr(),
                cli_req,
                0,
                0,
                std::ptr::null_mut(),
                0,
                &mut cli_ctx as *mut _ as *mut c_void,
                &mut out_d as *mut _ as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            );
            assert_eq!(st, SEC_I_CONTINUE_NEEDED);
            c2s.extend_from_slice(std::slice::from_raw_parts(out_b.pv_buffer as *const u8, out_b.cb_buffer as usize));
            FreeContextBuffer(out_b.pv_buffer);
        }

        let mut srv_started = false;
        for _ in 0..8 {
            if !srv_done && !c2s.is_empty() {
                let mut in_bufs = [
                    SecBuffer { cb_buffer: c2s.len() as u32, buffer_type: SECBUFFER_TOKEN, pv_buffer: c2s.as_mut_ptr() as *mut c_void },
                    SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_EMPTY, pv_buffer: std::ptr::null_mut() },
                ];
                let mut in_d = SecBufferDesc { ul_version: 0, c_buffers: 2, p_buffers: in_bufs.as_mut_ptr() };
                let mut out_b = SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_TOKEN, pv_buffer: std::ptr::null_mut() };
                let mut out_d = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut out_b };
                let st = AcceptSecurityContext(
                    &mut srv_cred as *mut _ as *mut c_void,
                    if srv_started { &mut srv_ctx as *mut _ as *mut c_void } else { std::ptr::null_mut() },
                    &mut in_d as *mut _ as *mut c_void,
                    srv_req,
                    0,
                    &mut srv_ctx as *mut _ as *mut c_void,
                    &mut out_d as *mut _ as *mut c_void,
                    &mut srv_attr,
                    std::ptr::null_mut(),
                );
                assert!(st == SEC_E_OK || st == SEC_I_CONTINUE_NEEDED, "AcceptSecurityContext failed: {st:#x}");
                assert_ne!(srv_attr & super::schannel::ASC_REQ_STREAM, 0, "ASC_RET_STREAM (0x10000) must be set");
                assert_ne!(srv_attr & super::schannel::ASC_REQ_EXTENDED_ERROR, 0, "ASC_RET_EXTENDED_ERROR (0x8000) must be set");
                assert_ne!(srv_attr & super::schannel::ASC_REQ_CONFIDENTIALITY, 0);
                srv_started = true;
                c2s.clear();
                if !out_b.pv_buffer.is_null() && out_b.cb_buffer > 0 {
                    s2c.extend_from_slice(std::slice::from_raw_parts(out_b.pv_buffer as *const u8, out_b.cb_buffer as usize));
                    FreeContextBuffer(out_b.pv_buffer);
                }
                if st == SEC_E_OK {
                    srv_done = true;
                }
            }
            if !cli_done && !s2c.is_empty() {
                let mut in_bufs = [
                    SecBuffer { cb_buffer: s2c.len() as u32, buffer_type: SECBUFFER_TOKEN, pv_buffer: s2c.as_mut_ptr() as *mut c_void },
                    SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_EMPTY, pv_buffer: std::ptr::null_mut() },
                ];
                let mut in_d = SecBufferDesc { ul_version: 0, c_buffers: 2, p_buffers: in_bufs.as_mut_ptr() };
                let mut out_b = SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_TOKEN, pv_buffer: std::ptr::null_mut() };
                let mut out_d = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut out_b };
                let st = InitializeSecurityContextA(
                    &mut cli_cred as *mut _ as *mut c_void,
                    &mut cli_ctx as *mut _ as *mut c_void,
                    target.as_ptr(),
                    cli_req,
                    0,
                    0,
                    &mut in_d as *mut _ as *mut c_void,
                    0,
                    &mut cli_ctx as *mut _ as *mut c_void,
                    &mut out_d as *mut _ as *mut c_void,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                assert!(st == SEC_E_OK || st == SEC_I_CONTINUE_NEEDED, "InitSecCtx failed: {st:#x}");
                s2c.clear();
                if !out_b.pv_buffer.is_null() && out_b.cb_buffer > 0 {
                    c2s.extend_from_slice(std::slice::from_raw_parts(out_b.pv_buffer as *const u8, out_b.cb_buffer as usize));
                    FreeContextBuffer(out_b.pv_buffer);
                }
                if st == SEC_E_OK {
                    cli_done = true;
                }
            }
            if cli_done && srv_done {
                break;
            }
        }
        assert!(cli_done && srv_done, "client-server Schannel handshake must complete");

        // Encrypt on client, Decrypt on server!
        let msg = b"Hello Schannel Server!";
        let mut wire = vec![0u8; STREAM_HEADER_SIZE as usize + msg.len() + STREAM_TRAILER_SIZE as usize];
        wire[STREAM_HEADER_SIZE as usize..STREAM_HEADER_SIZE as usize + msg.len()].copy_from_slice(msg);
        let mut enc_bufs = [
            SecBuffer { cb_buffer: STREAM_HEADER_SIZE, buffer_type: SECBUFFER_STREAM_HEADER, pv_buffer: wire.as_mut_ptr() as *mut c_void },
            SecBuffer { cb_buffer: msg.len() as u32, buffer_type: SECBUFFER_DATA, pv_buffer: wire.as_mut_ptr().add(STREAM_HEADER_SIZE as usize) as *mut c_void },
            SecBuffer { cb_buffer: STREAM_TRAILER_SIZE, buffer_type: SECBUFFER_STREAM_TRAILER, pv_buffer: wire.as_mut_ptr().add(STREAM_HEADER_SIZE as usize + msg.len()) as *mut c_void },
            SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_EMPTY, pv_buffer: std::ptr::null_mut() },
        ];
        let mut enc_d = SecBufferDesc { ul_version: 0, c_buffers: 4, p_buffers: enc_bufs.as_mut_ptr() };
        assert_eq!(EncryptMessage(&mut cli_ctx as *mut _ as *mut c_void, 0, &mut enc_d as *mut _ as *mut c_void, 0), SEC_E_OK);
        let total_ct = (enc_bufs[0].cb_buffer + enc_bufs[1].cb_buffer + enc_bufs[2].cb_buffer) as usize;
        let mut dec_buf = wire[..total_ct].to_vec();
        let mut dec_bufs = [
            SecBuffer { cb_buffer: dec_buf.len() as u32, buffer_type: SECBUFFER_DATA, pv_buffer: dec_buf.as_mut_ptr() as *mut c_void },
            SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_EMPTY, pv_buffer: std::ptr::null_mut() },
            SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_EMPTY, pv_buffer: std::ptr::null_mut() },
            SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_EMPTY, pv_buffer: std::ptr::null_mut() },
        ];
        let mut dec_d = SecBufferDesc { ul_version: 0, c_buffers: 4, p_buffers: dec_bufs.as_mut_ptr() };
        assert_eq!(DecryptMessage(&mut srv_ctx as *mut _ as *mut c_void, &mut dec_d as *mut _ as *mut c_void, 0, std::ptr::null_mut()), SEC_E_OK);
        let plain = std::slice::from_raw_parts(dec_bufs[1].pv_buffer as *const u8, dec_bufs[1].cb_buffer as usize);
        assert_eq!(plain, msg);

        // Query all newly implemented context attributes on both client & server!
        let mut lifespan = SecPkgContextLifespan { ts_start: 0, ts_expiry: 0 };
        assert_eq!(QueryContextAttributesA(&mut cli_ctx as *mut _ as *mut c_void, SECPKG_ATTR_LIFESPAN, &mut lifespan as *mut _ as *mut c_void), SEC_E_OK);
        assert!(lifespan.ts_expiry > lifespan.ts_start);

        let mut ki = SecPkgContextKeyInfoA {
            s_signature_algorithm_name: std::ptr::null_mut(),
            s_encrypt_algorithm_name: std::ptr::null_mut(),
            key_size: 0,
            signature_algorithm: 0,
            encrypt_algorithm: 0,
        };
        assert_eq!(QueryContextAttributesA(&mut cli_ctx as *mut _ as *mut c_void, SECPKG_ATTR_KEY_INFO, &mut ki as *mut _ as *mut c_void), SEC_E_OK);
        assert!(ki.key_size >= 128);
        FreeContextBuffer(ki.s_signature_algorithm_name as *mut c_void);
        FreeContextBuffer(ki.s_encrypt_algorithm_name as *mut c_void);

        let mut auth = SecPkgContextNamesA { s_user_name: std::ptr::null_mut() };
        assert_eq!(QueryContextAttributesA(&mut cli_ctx as *mut _ as *mut c_void, SECPKG_ATTR_AUTHORITY, &mut auth as *mut _ as *mut c_void), SEC_E_OK);
        assert!(crate::strings::from_ansi(auth.s_user_name).contains("PortFactory Test CA"));
        FreeContextBuffer(auth.s_user_name as *mut c_void);

        let mut proto = SecPkgContextProtoInfoA { s_protocol_name: std::ptr::null_mut(), major_version: 0, minor_version: 0 };
        assert_eq!(QueryContextAttributesA(&mut cli_ctx as *mut _ as *mut c_void, SECPKG_ATTR_PROTO_INFO, &mut proto as *mut _ as *mut c_void), SEC_E_OK);
        assert_eq!(proto.major_version, 3);
        FreeContextBuffer(proto.s_protocol_name as *mut c_void);

        let mut nego = SecPkgContextNegotiationInfo { package_info: std::ptr::null_mut(), negotiation_state: 99 };
        assert_eq!(QueryContextAttributesA(&mut cli_ctx as *mut _ as *mut c_void, SECPKG_ATTR_NEGOTIATION_INFO, &mut nego as *mut _ as *mut c_void), SEC_E_OK);
        assert_eq!(nego.negotiation_state, 0);
        FreeContextBuffer(nego.package_info);

        let mut flags = SecPkgContextFlags { flags: 0 };
        assert_eq!(QueryContextAttributesA(&mut cli_ctx as *mut _ as *mut c_void, SECPKG_ATTR_FLAGS, &mut flags as *mut _ as *mut c_void), SEC_E_OK);
        assert_ne!(flags.flags, 0);

        // RFC 5929 §4.1 endpoint channel bindings match both each other AND independently computed digest,
        // while SECPKG_ATTR_UNIQUE_BINDINGS honestly returns SEC_E_UNSUPPORTED_FUNCTION (never endpoint data).
        let mut cb_cli = SecPkgContextBindings { bindings_length: 0, bindings: std::ptr::null_mut() };
        let mut cb_srv = SecPkgContextBindings { bindings_length: 0, bindings: std::ptr::null_mut() };
        let mut cb_uniq = SecPkgContextBindings { bindings_length: 0, bindings: std::ptr::null_mut() };
        assert_eq!(QueryContextAttributesA(&mut cli_ctx as *mut _ as *mut c_void, SECPKG_ATTR_ENDPOINT_BINDINGS, &mut cb_cli as *mut _ as *mut c_void), SEC_E_OK);
        assert_eq!(QueryContextAttributesA(&mut srv_ctx as *mut _ as *mut c_void, SECPKG_ATTR_ENDPOINT_BINDINGS, &mut cb_srv as *mut _ as *mut c_void), SEC_E_OK);
        assert_eq!(QueryContextAttributesA(&mut srv_ctx as *mut _ as *mut c_void, SECPKG_ATTR_UNIQUE_BINDINGS, &mut cb_uniq as *mut _ as *mut c_void), SEC_E_UNSUPPORTED_FUNCTION);
        assert_eq!(cb_cli.bindings_length, cb_srv.bindings_length);
        let b1 = std::slice::from_raw_parts(cb_cli.bindings as *const u8, cb_cli.bindings_length as usize);
        let b2 = std::slice::from_raw_parts(cb_srv.bindings as *const u8, cb_srv.bindings_length as usize);
        assert_eq!(b1, b2);
        let srv_cctx = std::ptr::read_unaligned(srv_cert as *const crate::misc::wintrust::CertContext);
        let srv_cert_der = std::slice::from_raw_parts(srv_cctx.pb_cert_encoded, srv_cctx.cb_cert_encoded as usize);
        let mut expected_app = b"tls-server-end-point:".to_vec();
        expected_app.extend_from_slice(&crate::misc::bcrypt::Digest::Sha256.hash(srv_cert_der));
        assert_eq!(&b1[32..], expected_app.as_slice());
        FreeContextBuffer(cb_cli.bindings);
        FreeContextBuffer(cb_srv.bindings);

        // RFC 5929 §4.1 digest selection across signature algorithms (SHA-1 -> SHA-256, SHA-384, SHA-512, RSASSA-PSS)
        let make_cert_with_alg = |alg_seq_inner: &[u8]| -> Vec<u8> {
            let mut body = vec![0x30, 0x02, 0x05, 0x00]; // dummy tbsCertificate
            body.push(0x30);
            body.push(alg_seq_inner.len() as u8);
            body.extend_from_slice(alg_seq_inner);
            body.extend_from_slice(&[0x03, 0x02, 0x00, 0x00]); // dummy signatureValue
            let mut cert = vec![0x30, body.len() as u8];
            cert.extend_from_slice(&body);
            cert
        };
        let c_sha1 = make_cert_with_alg(&[0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x05, 0x05, 0x00]);
        let c_sha384 = make_cert_with_alg(&[0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0C, 0x05, 0x00]);
        let c_ecdsa384 = make_cert_with_alg(&[0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x03]);
        let c_sha512 = make_cert_with_alg(&[0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0D, 0x05, 0x00]);
        let c_pss384 = make_cert_with_alg(&[
            0x06, 0x09, 0x2A, 0x86, 0x48, 0x86, 0xF7, 0x0D, 0x01, 0x01, 0x0A,
            0x30, 0x0F, 0xA0, 0x0D, 0x30, 0x0B, 0x06, 0x09, 0x60, 0x86, 0x48, 0x01, 0x65, 0x03, 0x04, 0x02, 0x02,
        ]);
        assert_eq!(super::schannel::rfc5929_endpoint_binding_digest(&c_sha1).hash(&c_sha1).len(), 32);
        assert_eq!(super::schannel::rfc5929_endpoint_binding_digest(&c_sha384).hash(&c_sha384).len(), 48);
        assert_eq!(super::schannel::rfc5929_endpoint_binding_digest(&c_ecdsa384).hash(&c_ecdsa384).len(), 48);
        assert_eq!(super::schannel::rfc5929_endpoint_binding_digest(&c_sha512).hash(&c_sha512).len(), 64);
        assert_eq!(super::schannel::rfc5929_endpoint_binding_digest(&c_pss384).hash(&c_pss384).len(), 48);

        // Client-specified SNI target received by server!
        let mut sni = SecPkgContextNamesA { s_user_name: std::ptr::null_mut() };
        assert_eq!(QueryContextAttributesA(&mut srv_ctx as *mut _ as *mut c_void, SECPKG_ATTR_CLIENT_SPECIFIED_TARGET, &mut sni as *mut _ as *mut c_void), SEC_E_OK);
        assert_eq!(crate::strings::from_ansi(sni.s_user_name), "test.example.com");
        FreeContextBuffer(sni.s_user_name as *mut c_void);

        // EAP key block exported identically on both client & server!
        let mut eap_c = SecPkgContextEapKeyBlock { rgb_keys: [0; 128], rgb_ivs: [0; 64] };
        let mut eap_s = SecPkgContextEapKeyBlock { rgb_keys: [0; 128], rgb_ivs: [0; 64] };
        assert_eq!(QueryContextAttributesA(&mut cli_ctx as *mut _ as *mut c_void, SECPKG_ATTR_EAP_KEY_BLOCK, &mut eap_c as *mut _ as *mut c_void), SEC_E_OK);
        assert_eq!(QueryContextAttributesA(&mut srv_ctx as *mut _ as *mut c_void, SECPKG_ATTR_EAP_KEY_BLOCK, &mut eap_s as *mut _ as *mut c_void), SEC_E_OK);
        assert_eq!(eap_c.rgb_keys, eap_s.rgb_keys);
        assert_eq!(eap_c.rgb_ivs, [0u8; 64], "RFC 9190 §2.3 TLS 1.3 EAP-TLS derives 128B Key_Material with zero IV block");
        assert_eq!(eap_s.rgb_ivs, [0u8; 64]);
        assert_ne!(eap_c.rgb_keys, [0u8; 128]);

        // Local cert context on server, SDK-defined 0x5F (SECPKG_ATTR_REMOTE_CERTIFICATES),
        // 0x60 (SECPKG_ATTR_CLIENT_CERT_POLICY -> unsupported), 0x67 (SECPKG_ATTR_REMOTE_CERT_CHAIN -> PCCERT_CONTEXT)
        let mut lcert: *mut c_void = std::ptr::null_mut();
        assert_eq!(QueryContextAttributesA(&mut srv_ctx as *mut _ as *mut c_void, SECPKG_ATTR_LOCAL_CERT_CONTEXT, &mut lcert as *mut _ as *mut c_void), SEC_E_OK);
        assert!(!lcert.is_null());
        crypt32::CertFreeCertificateContext(lcert);

        // 0x5F = SECPKG_ATTR_REMOTE_CERTIFICATES -> SecPkgContext_Certificates (length-prefixed DER chain)
        let mut rcerts = SecPkgContextCertificates {
            c_certs: 0,
            cb_cert_chain: 0,
            pb_certificate_chain: std::ptr::null_mut(),
        };
        assert_eq!(
            QueryContextAttributesA(
                &mut cli_ctx as *mut _ as *mut c_void,
                0x5F,
                &mut rcerts as *mut _ as *mut c_void,
            ),
            SEC_E_OK
        );
        assert!(rcerts.c_certs >= 1);
        assert!(rcerts.cb_cert_chain > 4 && !rcerts.pb_certificate_chain.is_null());
        let first_len = u32::from_le_bytes(
            std::slice::from_raw_parts(rcerts.pb_certificate_chain, 4)
                .try_into()
                .unwrap(),
        ) as usize;
        assert_eq!(first_len, TEST_LEAF_DER.len());
        assert_eq!(
            std::slice::from_raw_parts(rcerts.pb_certificate_chain.add(4), first_len),
            TEST_LEAF_DER
        );
        FreeContextBuffer(rcerts.pb_certificate_chain as *mut c_void);

        // 0x60 = SECPKG_ATTR_CLIENT_CERT_POLICY (not a local cert chain) -> SEC_E_UNSUPPORTED_FUNCTION
        let mut policy_buf = [0u8; 32];
        assert_eq!(
            QueryContextAttributesA(
                &mut srv_ctx as *mut _ as *mut c_void,
                0x60,
                policy_buf.as_mut_ptr() as *mut c_void,
            ),
            SEC_E_UNSUPPORTED_FUNCTION
        );

        // 0x67 = SECPKG_ATTR_REMOTE_CERT_CHAIN -> PCCERT_CONTEXT whose hCertStore holds the peer chain
        let mut rchain_cert: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            QueryContextAttributesA(
                &mut cli_ctx as *mut _ as *mut c_void,
                0x67,
                &mut rchain_cert as *mut _ as *mut c_void,
            ),
            SEC_E_OK
        );
        assert!(!rchain_cert.is_null());
        let cc_pb = std::ptr::read_unaligned((rchain_cert as *const u8).add(8) as *const *const u8);
        let cc_cb = std::ptr::read_unaligned((rchain_cert as *const u8).add(16) as *const u32) as usize;
        assert_eq!(std::slice::from_raw_parts(cc_pb, cc_cb), TEST_LEAF_DER);
        crypt32::CertFreeCertificateContext(rchain_cert);

        let mut rstore: *mut c_void = std::ptr::null_mut();
        assert_eq!(QueryContextAttributesA(&mut cli_ctx as *mut _ as *mut c_void, SECPKG_ATTR_ROOT_STORE, &mut rstore as *mut _ as *mut c_void), SEC_E_OK);
        assert!(!rstore.is_null());
        crypt32::CertCloseStore(rstore, 0);

        let mut calgs = SecPkgCredSupportedAlgs { c_supported_algs: 0, palg_supported_algs: std::ptr::null_mut() };
        assert_eq!(QueryContextAttributesA(&mut cli_ctx as *mut _ as *mut c_void, SECPKG_ATTR_SUPPORTED_ALGS, &mut calgs as *mut _ as *mut c_void), SEC_E_OK);
        assert!(calgs.c_supported_algs >= 4);
        FreeContextBuffer(calgs.palg_supported_algs as *mut c_void);

        let mut cstr = SecPkgCredCipherStrengths { dw_minimum_cipher_strength: 0, dw_maximum_cipher_strength: 0 };
        assert_eq!(QueryContextAttributesA(&mut cli_ctx as *mut _ as *mut c_void, SECPKG_ATTR_CIPHER_STRENGTHS, &mut cstr as *mut _ as *mut c_void), SEC_E_OK);
        assert_eq!(cstr.dw_maximum_cipher_strength, 256);

        let mut cprot = SecPkgCredSupportedProtocols { grbit_protocol: 0 };
        assert_eq!(QueryContextAttributesA(&mut srv_ctx as *mut _ as *mut c_void, SECPKG_ATTR_SUPPORTED_PROTOCOLS, &mut cprot as *mut _ as *mut c_void), SEC_E_OK);
        assert_eq!(cprot.grbit_protocol, SP_PROT_TLS1_2_SERVER | SP_PROT_TLS1_3_SERVER);

        let mut sinfo = SecPkgContextSessionInfo { dw_flags: 9, cb_session_id: 9, rgb_session_id: [0; 32] };
        assert_eq!(QueryContextAttributesA(&mut cli_ctx as *mut _ as *mut c_void, SECPKG_ATTR_SESSION_INFO, &mut sinfo as *mut _ as *mut c_void), SEC_E_OK);
        assert_eq!(sinfo.dw_flags, 0);

        // ApplyControlToken: SCHANNEL_SESSION -> SEC_E_UNSUPPORTED_FUNCTION (no fake success),
        // SCHANNEL_ALERT (only WARNING close_notify supported), unknown -> SEC_E_UNSUPPORTED_FUNCTION
        let mut sess_tok = [SCHANNEL_SESSION, 2u32]; // SSL_SESSION_DISABLE_RECONNECTS
        let mut sb_s = SecBuffer { cb_buffer: 8, buffer_type: SECBUFFER_TOKEN, pv_buffer: sess_tok.as_mut_ptr() as *mut c_void };
        let mut sd_s = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut sb_s };
        assert_eq!(ApplyControlToken(&mut cli_ctx as *mut _ as *mut c_void, &mut sd_s as *mut _ as *mut c_void), SEC_E_UNSUPPORTED_FUNCTION);

        // Unsupported fatal/warning alerts are honestly rejected instead of emitting close_notify
        let mut fatal_alert = [SCHANNEL_ALERT, 2u32, 42u32]; // FATAL bad_certificate
        let mut sb_f = SecBuffer { cb_buffer: 12, buffer_type: SECBUFFER_TOKEN, pv_buffer: fatal_alert.as_mut_ptr() as *mut c_void };
        let mut sd_f = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut sb_f };
        assert_eq!(ApplyControlToken(&mut cli_ctx as *mut _ as *mut c_void, &mut sd_f as *mut _ as *mut c_void), SEC_E_UNSUPPORTED_FUNCTION);

        let mut warn_alert = [SCHANNEL_ALERT, 1u32, 42u32]; // WARNING non-close_notify
        let mut sb_w = SecBuffer { cb_buffer: 12, buffer_type: SECBUFFER_TOKEN, pv_buffer: warn_alert.as_mut_ptr() as *mut c_void };
        let mut sd_w = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut sb_w };
        assert_eq!(ApplyControlToken(&mut cli_ctx as *mut _ as *mut c_void, &mut sd_w as *mut _ as *mut c_void), SEC_E_UNSUPPORTED_FUNCTION);

        // WARNING close_notify (type=1, number=0) succeeds and queues TLS close_notify
        let mut close_alert = [SCHANNEL_ALERT, 1u32, 0u32];
        let mut sb_a = SecBuffer { cb_buffer: 12, buffer_type: SECBUFFER_TOKEN, pv_buffer: close_alert.as_mut_ptr() as *mut c_void };
        let mut sd_a = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut sb_a };
        assert_eq!(ApplyControlToken(&mut cli_ctx as *mut _ as *mut c_void, &mut sd_a as *mut _ as *mut c_void), SEC_E_OK);

        let mut bad_tok = [999u32];
        let mut sb_b = SecBuffer { cb_buffer: 4, buffer_type: SECBUFFER_TOKEN, pv_buffer: bad_tok.as_mut_ptr() as *mut c_void };
        let mut sd_b = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut sb_b };
        assert_eq!(ApplyControlToken(&mut srv_ctx as *mut _ as *mut c_void, &mut sd_b as *mut _ as *mut c_void), SEC_E_UNSUPPORTED_FUNCTION);

        DeleteSecurityContext(&mut cli_ctx as *mut _ as *mut c_void);
        DeleteSecurityContext(&mut srv_ctx as *mut _ as *mut c_void);
        FreeCredentialsHandle(&mut cli_cred as *mut _ as *mut c_void);
        FreeCredentialsHandle(&mut srv_cred as *mut _ as *mut c_void);
        crypt32::CertFreeCertificateContext(srv_cert);
        crypt32::CertCloseStore(ca_store, 0);
    }
}

// Deterministic P-256 mTLS Client CA + clientAuth leaf cert (valid 2020-01-01 to 2095-01-01)
const TEST_MTLS_CA_DER: &[u8] = &[
    0x30, 0x82, 0x01, 0xA3, 0x30, 0x82, 0x01, 0x49, 0xA0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x14, 0x62,
    0xED, 0x9C, 0x1A, 0x4C, 0xB5, 0x0E, 0x58, 0x7A, 0xC2, 0xC9, 0x6F, 0x60, 0xF2, 0x15, 0xE9, 0x15,
    0xCD, 0x70, 0x77, 0x30, 0x0A, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02, 0x30,
    0x1E, 0x31, 0x1C, 0x30, 0x1A, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x13, 0x6D, 0x54, 0x4C, 0x53,
    0x20, 0x54, 0x65, 0x73, 0x74, 0x20, 0x43, 0x6C, 0x69, 0x65, 0x6E, 0x74, 0x20, 0x43, 0x41, 0x30,
    0x20, 0x17, 0x0D, 0x32, 0x30, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5A,
    0x18, 0x0F, 0x32, 0x30, 0x39, 0x35, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30,
    0x5A, 0x30, 0x1E, 0x31, 0x1C, 0x30, 0x1A, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x13, 0x6D, 0x54,
    0x4C, 0x53, 0x20, 0x54, 0x65, 0x73, 0x74, 0x20, 0x43, 0x6C, 0x69, 0x65, 0x6E, 0x74, 0x20, 0x43,
    0x41, 0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02, 0x01, 0x06, 0x08,
    0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00, 0x04, 0x7F, 0x30, 0xDE, 0x2A,
    0x99, 0xEB, 0x4A, 0x7F, 0xD0, 0x32, 0xC8, 0x95, 0x91, 0xF7, 0xE8, 0xAC, 0x8B, 0x6E, 0x0A, 0x3A,
    0x7E, 0xAD, 0x4E, 0xF7, 0x4A, 0x65, 0x0D, 0xD6, 0x83, 0xA7, 0xFC, 0x54, 0x6E, 0x21, 0xD9, 0x24,
    0x15, 0x46, 0x64, 0xF1, 0x8C, 0xB1, 0x4C, 0x68, 0xF8, 0x87, 0x38, 0xDB, 0xB7, 0xA8, 0x53, 0x39,
    0x0C, 0x3C, 0x90, 0x7E, 0xF4, 0x3A, 0x82, 0x96, 0x7C, 0x95, 0xA1, 0x20, 0xA3, 0x63, 0x30, 0x61,
    0x30, 0x1D, 0x06, 0x03, 0x55, 0x1D, 0x0E, 0x04, 0x16, 0x04, 0x14, 0x22, 0x86, 0xDE, 0xBE, 0x61,
    0xCE, 0xDF, 0x13, 0xF9, 0x9A, 0x45, 0x8B, 0x06, 0x53, 0x0E, 0xB7, 0x61, 0xFB, 0x38, 0xFD, 0x30,
    0x1F, 0x06, 0x03, 0x55, 0x1D, 0x23, 0x04, 0x18, 0x30, 0x16, 0x80, 0x14, 0x22, 0x86, 0xDE, 0xBE,
    0x61, 0xCE, 0xDF, 0x13, 0xF9, 0x9A, 0x45, 0x8B, 0x06, 0x53, 0x0E, 0xB7, 0x61, 0xFB, 0x38, 0xFD,
    0x30, 0x0F, 0x06, 0x03, 0x55, 0x1D, 0x13, 0x01, 0x01, 0xFF, 0x04, 0x05, 0x30, 0x03, 0x01, 0x01,
    0xFF, 0x30, 0x0E, 0x06, 0x03, 0x55, 0x1D, 0x0F, 0x01, 0x01, 0xFF, 0x04, 0x04, 0x03, 0x02, 0x01,
    0x06, 0x30, 0x0A, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02, 0x03, 0x48, 0x00,
    0x30, 0x45, 0x02, 0x20, 0x27, 0x1C, 0x0E, 0x92, 0x66, 0xBF, 0x3C, 0x37, 0x80, 0xCF, 0x54, 0x2F,
    0x1E, 0x25, 0x6E, 0x79, 0x57, 0x88, 0x9F, 0x55, 0x70, 0xE9, 0x72, 0x7E, 0x31, 0x36, 0xB0, 0xD5,
    0xD8, 0x18, 0x9A, 0x49, 0x02, 0x21, 0x00, 0x81, 0x3C, 0x2E, 0x7C, 0xC2, 0x40, 0x02, 0xFE, 0x6F,
    0x15, 0x71, 0xC5, 0xC5, 0x54, 0x05, 0xD7, 0x66, 0x88, 0xB4, 0xAE, 0xDC, 0x0A, 0x57, 0xA6, 0xA7,
    0x49, 0xBC, 0x13, 0x08, 0x22, 0x9A, 0x5D,
];
pub(crate) const TEST_MTLS_CLIENT_DER: &[u8] = &[
    0x30, 0x82, 0x01, 0xB5, 0x30, 0x82, 0x01, 0x5C, 0xA0, 0x03, 0x02, 0x01, 0x02, 0x02, 0x14, 0x7F,
    0xCA, 0xAE, 0x21, 0xBC, 0x29, 0xA8, 0xA6, 0x31, 0x45, 0x8E, 0xBA, 0x5A, 0x27, 0xED, 0x6E, 0xEF,
    0x4A, 0x2C, 0x25, 0x30, 0x0A, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02, 0x30,
    0x1E, 0x31, 0x1C, 0x30, 0x1A, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x13, 0x6D, 0x54, 0x4C, 0x53,
    0x20, 0x54, 0x65, 0x73, 0x74, 0x20, 0x43, 0x6C, 0x69, 0x65, 0x6E, 0x74, 0x20, 0x43, 0x41, 0x30,
    0x20, 0x17, 0x0D, 0x32, 0x30, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30, 0x5A,
    0x18, 0x0F, 0x32, 0x30, 0x39, 0x35, 0x30, 0x31, 0x30, 0x31, 0x30, 0x30, 0x30, 0x30, 0x30, 0x30,
    0x5A, 0x30, 0x22, 0x31, 0x20, 0x30, 0x1E, 0x06, 0x03, 0x55, 0x04, 0x03, 0x0C, 0x17, 0x6D, 0x74,
    0x6C, 0x73, 0x2D, 0x63, 0x6C, 0x69, 0x65, 0x6E, 0x74, 0x2E, 0x65, 0x78, 0x61, 0x6D, 0x70, 0x6C,
    0x65, 0x2E, 0x63, 0x6F, 0x6D, 0x30, 0x59, 0x30, 0x13, 0x06, 0x07, 0x2A, 0x86, 0x48, 0xCE, 0x3D,
    0x02, 0x01, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07, 0x03, 0x42, 0x00, 0x04,
    0x88, 0xC3, 0x98, 0xDA, 0x85, 0xE4, 0x5F, 0x3E, 0x31, 0xC3, 0xE0, 0x96, 0x74, 0x52, 0xC7, 0x2B,
    0x5D, 0xDB, 0x45, 0xFB, 0xB3, 0x46, 0xA8, 0xC6, 0x65, 0xF1, 0x84, 0x27, 0x55, 0x8F, 0x30, 0x13,
    0x4C, 0xA1, 0x96, 0xE7, 0xFB, 0x09, 0xB9, 0x27, 0x50, 0x37, 0x6F, 0x25, 0x22, 0x96, 0x49, 0xCC,
    0xF3, 0x3D, 0x91, 0x6E, 0x7F, 0x1C, 0x4C, 0x8B, 0x64, 0x66, 0x5F, 0x36, 0xF3, 0xFE, 0xAA, 0xC9,
    0xA3, 0x72, 0x30, 0x70, 0x30, 0x09, 0x06, 0x03, 0x55, 0x1D, 0x13, 0x04, 0x02, 0x30, 0x00, 0x30,
    0x0E, 0x06, 0x03, 0x55, 0x1D, 0x0F, 0x01, 0x01, 0xFF, 0x04, 0x04, 0x03, 0x02, 0x07, 0x80, 0x30,
    0x13, 0x06, 0x03, 0x55, 0x1D, 0x25, 0x04, 0x0C, 0x30, 0x0A, 0x06, 0x08, 0x2B, 0x06, 0x01, 0x05,
    0x05, 0x07, 0x03, 0x02, 0x30, 0x1D, 0x06, 0x03, 0x55, 0x1D, 0x0E, 0x04, 0x16, 0x04, 0x14, 0xBF,
    0x82, 0x78, 0x77, 0xDA, 0xAB, 0xE2, 0x88, 0xBD, 0x55, 0x86, 0x15, 0x5D, 0x01, 0xA9, 0x53, 0xC1,
    0xC7, 0xDE, 0xB5, 0x30, 0x1F, 0x06, 0x03, 0x55, 0x1D, 0x23, 0x04, 0x18, 0x30, 0x16, 0x80, 0x14,
    0x22, 0x86, 0xDE, 0xBE, 0x61, 0xCE, 0xDF, 0x13, 0xF9, 0x9A, 0x45, 0x8B, 0x06, 0x53, 0x0E, 0xB7,
    0x61, 0xFB, 0x38, 0xFD, 0x30, 0x0A, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x04, 0x03, 0x02,
    0x03, 0x47, 0x00, 0x30, 0x44, 0x02, 0x20, 0x49, 0x93, 0x7E, 0x97, 0x2D, 0x37, 0x16, 0xC6, 0xD8,
    0xB0, 0xA0, 0x0A, 0x1D, 0xED, 0x5D, 0xA6, 0x4B, 0x61, 0x66, 0xEB, 0x24, 0x90, 0xA5, 0xF7, 0xA9,
    0x97, 0x26, 0xB3, 0xED, 0x8F, 0xA5, 0xB2, 0x02, 0x20, 0x60, 0x66, 0x56, 0xEF, 0x78, 0x6C, 0xD1,
    0x91, 0x6B, 0x4F, 0xB7, 0x8D, 0x7F, 0x48, 0xD7, 0xF4, 0xB3, 0x21, 0x54, 0x53, 0x1F, 0x58, 0x05,
    0xE1, 0xB7, 0xE5, 0x18, 0x73, 0xC9, 0x69, 0x7E, 0xA7,
];
const TEST_MTLS_CLIENT_KEY_PKCS8_DER: &[u8] = &[
    0x30, 0x81, 0x87, 0x02, 0x01, 0x00, 0x30, 0x13, 0x06, 0x07, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x02,
    0x01, 0x06, 0x08, 0x2A, 0x86, 0x48, 0xCE, 0x3D, 0x03, 0x01, 0x07, 0x04, 0x6D, 0x30, 0x6B, 0x02,
    0x01, 0x01, 0x04, 0x20, 0x2A, 0x33, 0x9A, 0x99, 0x77, 0x35, 0xFF, 0x32, 0x55, 0xE1, 0xC7, 0xC4,
    0x0C, 0x75, 0xCC, 0x7A, 0xE2, 0x1C, 0x88, 0x51, 0x3A, 0x2B, 0x4A, 0xFA, 0x3E, 0xD0, 0x88, 0x85,
    0xED, 0xE5, 0xDC, 0x0E, 0xA1, 0x44, 0x03, 0x42, 0x00, 0x04, 0x88, 0xC3, 0x98, 0xDA, 0x85, 0xE4,
    0x5F, 0x3E, 0x31, 0xC3, 0xE0, 0x96, 0x74, 0x52, 0xC7, 0x2B, 0x5D, 0xDB, 0x45, 0xFB, 0xB3, 0x46,
    0xA8, 0xC6, 0x65, 0xF1, 0x84, 0x27, 0x55, 0x8F, 0x30, 0x13, 0x4C, 0xA1, 0x96, 0xE7, 0xFB, 0x09,
    0xB9, 0x27, 0x50, 0x37, 0x6F, 0x25, 0x22, 0x96, 0x49, 0xCC, 0xF3, 0x3D, 0x91, 0x6E, 0x7F, 0x1C,
    0x4C, 0x8B, 0x64, 0x66, 0x5F, 0x36, 0xF3, 0xFE, 0xAA, 0xC9,
];

#[test]
fn schannel_server_mutual_auth_rejects_unauthenticated_and_verifies_client_cert() {
    use super::schannel::{
        ASC_REQ_ALLOCATE_MEMORY, ASC_REQ_CONFIDENTIALITY, ASC_REQ_MUTUAL_AUTH, ASC_REQ_STREAM,
        SECPKG_ATTR_REMOTE_CERT_CONTEXT, SECPKG_CRED_INBOUND, SEC_E_NO_CREDENTIALS,
    };

    unsafe {
        let pkg = b"Schannel\0";
        // Server cert + trusted client CA store
        let srv_cert = crypt32::CertCreateCertificateContext(
            1,
            TEST_LEAF_DER.as_ptr(),
            TEST_LEAF_DER.len() as u32,
        );
        assert!(crypt32::attach_cert_private_key_pkcs8(
            srv_cert,
            TEST_LEAF_KEY_PKCS8_DER.to_vec()
        ));
        let client_ca_store = crypt32::CertOpenStore(2 as *const u8, 0, 0, 0, std::ptr::null());
        assert_eq!(
            crypt32::CertAddEncodedCertificateToStore(
                client_ca_store,
                1,
                TEST_MTLS_CA_DER.as_ptr(),
                TEST_MTLS_CA_DER.len() as u32,
                4,
                std::ptr::null_mut(),
            ),
            1
        );

        let mut srv_cred_cfg = [0u8; 0x50];
        std::ptr::write_unaligned(srv_cred_cfg.as_mut_ptr() as *mut u32, SCHANNEL_CRED_VERSION);
        std::ptr::write_unaligned(srv_cred_cfg.as_mut_ptr().add(0x04) as *mut u32, 1u32);
        let pa_srv = [srv_cert as *const c_void];
        std::ptr::write_unaligned(
            srv_cred_cfg.as_mut_ptr().add(0x08) as *mut *const *const c_void,
            pa_srv.as_ptr(),
        );
        std::ptr::write_unaligned(
            srv_cred_cfg.as_mut_ptr().add(0x10) as *mut *mut c_void,
            client_ca_store,
        );
        let mut srv_cred = SecHandle::default();
        assert_eq!(
            AcquireCredentialsHandleA(
                std::ptr::null(),
                pkg.as_ptr(),
                SECPKG_CRED_INBOUND,
                std::ptr::null_mut(),
                srv_cred_cfg.as_mut_ptr() as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut srv_cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
            ),
            SEC_E_OK
        );

        // Server CA store for outbound clients
        let srv_ca_store = crypt32::CertOpenStore(2 as *const u8, 0, 0, 0, std::ptr::null());
        assert_eq!(
            crypt32::CertAddEncodedCertificateToStore(
                srv_ca_store,
                1,
                TEST_CA_DER.as_ptr(),
                TEST_CA_DER.len() as u32,
                4,
                std::ptr::null_mut(),
            ),
            1
        );

        let mut srv_cred_copy = srv_cred;

        // Helper driving client <-> server handshake with ASC_REQ_MUTUAL_AUTH
        let mut run_mtls = |cli_cred: &mut SecHandle| -> (i32, u32, SecHandle, SecHandle) {
            let target = b"test.example.com\0";
            let cli_req = ISC_REQ_ALLOCATE_MEMORY | ISC_REQ_STREAM | ISC_REQ_CONFIDENTIALITY;
            let srv_req = ASC_REQ_ALLOCATE_MEMORY
                | ASC_REQ_STREAM
                | ASC_REQ_CONFIDENTIALITY
                | ASC_REQ_MUTUAL_AUTH;
            let mut cli_ctx = SecHandle::default();
            let mut srv_ctx = SecHandle::default();
            let mut srv_attr = 0u32;
            let mut c2s = Vec::new();
            let mut s2c = Vec::new();
            let mut cli_done = false;
            let mut srv_done = false;
            let mut srv_started = false;
            let mut srv_last = SEC_I_CONTINUE_NEEDED;

            // ClientHello
            let mut out_b = SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_TOKEN, pv_buffer: std::ptr::null_mut() };
            let mut out_d = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut out_b };
            assert_eq!(
                InitializeSecurityContextA(
                    cli_cred as *mut _ as *mut c_void,
                    std::ptr::null_mut(),
                    target.as_ptr(),
                    cli_req,
                    0,
                    0,
                    std::ptr::null_mut(),
                    0,
                    &mut cli_ctx as *mut _ as *mut c_void,
                    &mut out_d as *mut _ as *mut c_void,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                SEC_I_CONTINUE_NEEDED
            );
            c2s.extend_from_slice(std::slice::from_raw_parts(out_b.pv_buffer as *const u8, out_b.cb_buffer as usize));
            FreeContextBuffer(out_b.pv_buffer);

            for _ in 0..8 {
                if !srv_done && !c2s.is_empty() {
                    let mut in_bufs = [
                        SecBuffer { cb_buffer: c2s.len() as u32, buffer_type: SECBUFFER_TOKEN, pv_buffer: c2s.as_mut_ptr() as *mut c_void },
                        SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_EMPTY, pv_buffer: std::ptr::null_mut() },
                    ];
                    let mut in_d = SecBufferDesc { ul_version: 0, c_buffers: 2, p_buffers: in_bufs.as_mut_ptr() };
                    let mut out_b = SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_TOKEN, pv_buffer: std::ptr::null_mut() };
                    let mut out_d = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut out_b };
                    let st = AcceptSecurityContext(
                        &mut srv_cred as *mut _ as *mut c_void,
                        if srv_started { &mut srv_ctx as *mut _ as *mut c_void } else { std::ptr::null_mut() },
                        &mut in_d as *mut _ as *mut c_void,
                        srv_req,
                        0,
                        &mut srv_ctx as *mut _ as *mut c_void,
                        &mut out_d as *mut _ as *mut c_void,
                        &mut srv_attr,
                        std::ptr::null_mut(),
                    );
                    srv_last = st;
                    srv_started = true;
                    c2s.clear();
                    if !out_b.pv_buffer.is_null() && out_b.cb_buffer > 0 {
                        s2c.extend_from_slice(std::slice::from_raw_parts(out_b.pv_buffer as *const u8, out_b.cb_buffer as usize));
                        FreeContextBuffer(out_b.pv_buffer);
                    }
                    if st == SEC_E_OK {
                        srv_done = true;
                    } else if st != SEC_I_CONTINUE_NEEDED {
                        break;
                    }
                }
                if !cli_done && !s2c.is_empty() {
                    let mut in_bufs = [
                        SecBuffer { cb_buffer: s2c.len() as u32, buffer_type: SECBUFFER_TOKEN, pv_buffer: s2c.as_mut_ptr() as *mut c_void },
                        SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_EMPTY, pv_buffer: std::ptr::null_mut() },
                    ];
                    let mut in_d = SecBufferDesc { ul_version: 0, c_buffers: 2, p_buffers: in_bufs.as_mut_ptr() };
                    let mut out_b = SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_TOKEN, pv_buffer: std::ptr::null_mut() };
                    let mut out_d = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut out_b };
                    let st = InitializeSecurityContextA(
                        cli_cred as *mut _ as *mut c_void,
                        &mut cli_ctx as *mut _ as *mut c_void,
                        target.as_ptr(),
                        cli_req,
                        0,
                        0,
                        &mut in_d as *mut _ as *mut c_void,
                        0,
                        &mut cli_ctx as *mut _ as *mut c_void,
                        &mut out_d as *mut _ as *mut c_void,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    );
                    s2c.clear();
                    if !out_b.pv_buffer.is_null() && out_b.cb_buffer > 0 {
                        c2s.extend_from_slice(std::slice::from_raw_parts(out_b.pv_buffer as *const u8, out_b.cb_buffer as usize));
                        FreeContextBuffer(out_b.pv_buffer);
                    }
                    if st == SEC_E_OK {
                        cli_done = true;
                    } else if st != SEC_I_CONTINUE_NEEDED {
                        break;
                    }
                }
                if cli_done && srv_done {
                    break;
                }
            }
            (srv_last, srv_attr, cli_ctx, srv_ctx)
        };

        // Case 1: Client WITHOUT a client certificate MUST be rejected by ASC_REQ_MUTUAL_AUTH!
        let mut no_cert_cfg = [0u8; 0x50];
        std::ptr::write_unaligned(no_cert_cfg.as_mut_ptr() as *mut u32, SCHANNEL_CRED_VERSION);
        std::ptr::write_unaligned(no_cert_cfg.as_mut_ptr().add(0x10) as *mut *mut c_void, srv_ca_store);
        let mut no_cert_cred = SecHandle::default();
        assert_eq!(
            AcquireCredentialsHandleA(
                std::ptr::null(),
                pkg.as_ptr(),
                SECPKG_CRED_OUTBOUND,
                std::ptr::null_mut(),
                no_cert_cfg.as_mut_ptr() as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut no_cert_cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
            ),
            SEC_E_OK
        );
        // First establish a non-mTLS session on the SAME srv_cred + no_cert_cred (populating
        // server & client session caches and TLS 1.3 tickets) and verify it CANNOT be resumed
        // to bypass ASC_REQ_MUTUAL_AUTH on the same srv_cred!
        {
            let target = b"test.example.com\0";
            let cli_req = ISC_REQ_ALLOCATE_MEMORY | ISC_REQ_STREAM | ISC_REQ_CONFIDENTIALITY;
            let mut c0 = SecHandle::default();
            let mut s0 = SecHandle::default();
            let mut s0_init = false;
            let mut c0_done = false;
            let mut s0_done = false;
            let mut c2s = Vec::new();
            let mut s2c = Vec::new();
            let mut ob = SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_TOKEN, pv_buffer: std::ptr::null_mut() };
            let mut od = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut ob };
            assert_eq!(
                InitializeSecurityContextA(
                    &mut no_cert_cred as *mut _ as *mut c_void,
                    std::ptr::null_mut(),
                    target.as_ptr(),
                    cli_req,
                    0,
                    0,
                    std::ptr::null_mut(),
                    0,
                    &mut c0 as *mut _ as *mut c_void,
                    &mut od as *mut _ as *mut c_void,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                SEC_I_CONTINUE_NEEDED
            );
            c2s.extend_from_slice(std::slice::from_raw_parts(ob.pv_buffer as *const u8, ob.cb_buffer as usize));
            FreeContextBuffer(ob.pv_buffer);
            for _ in 0..6 {
                if !s0_done && !c2s.is_empty() {
                    let mut in_bufs = [
                        SecBuffer { cb_buffer: c2s.len() as u32, buffer_type: SECBUFFER_TOKEN, pv_buffer: c2s.as_mut_ptr() as *mut c_void },
                        SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_EMPTY, pv_buffer: std::ptr::null_mut() },
                    ];
                    let mut in_d = SecBufferDesc { ul_version: 0, c_buffers: 2, p_buffers: in_bufs.as_mut_ptr() };
                    let mut out_b = SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_TOKEN, pv_buffer: std::ptr::null_mut() };
                    let mut out_d = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut out_b };
                    let ph_in = if s0_init { &mut s0 as *mut _ as *mut c_void } else { std::ptr::null_mut() };
                    let st = AcceptSecurityContext(
                        &mut srv_cred_copy as *mut _ as *mut c_void,
                        ph_in,
                        &mut in_d as *mut _ as *mut c_void,
                        ASC_REQ_CONFIDENTIALITY | ASC_REQ_STREAM | ASC_REQ_ALLOCATE_MEMORY,
                        0,
                        &mut s0 as *mut _ as *mut c_void,
                        &mut out_d as *mut _ as *mut c_void,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    );
                    s0_init = true;
                    c2s.clear();
                    if !out_b.pv_buffer.is_null() && out_b.cb_buffer > 0 {
                        s2c.extend_from_slice(std::slice::from_raw_parts(out_b.pv_buffer as *const u8, out_b.cb_buffer as usize));
                        FreeContextBuffer(out_b.pv_buffer);
                    }
                    if st == SEC_E_OK {
                        s0_done = true;
                    }
                }
                if !c0_done && !s2c.is_empty() {
                    let mut in_bufs = [
                        SecBuffer { cb_buffer: s2c.len() as u32, buffer_type: SECBUFFER_TOKEN, pv_buffer: s2c.as_mut_ptr() as *mut c_void },
                        SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_EMPTY, pv_buffer: std::ptr::null_mut() },
                    ];
                    let mut in_d = SecBufferDesc { ul_version: 0, c_buffers: 2, p_buffers: in_bufs.as_mut_ptr() };
                    let mut out_b = SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_TOKEN, pv_buffer: std::ptr::null_mut() };
                    let mut out_d = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut out_b };
                    let st = InitializeSecurityContextA(
                        &mut no_cert_cred as *mut _ as *mut c_void,
                        &mut c0 as *mut _ as *mut c_void,
                        target.as_ptr(),
                        cli_req,
                        0,
                        0,
                        &mut in_d as *mut _ as *mut c_void,
                        0,
                        &mut c0 as *mut _ as *mut c_void,
                        &mut out_d as *mut _ as *mut c_void,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    );
                    s2c.clear();
                    if !out_b.pv_buffer.is_null() && out_b.cb_buffer > 0 {
                        c2s.extend_from_slice(std::slice::from_raw_parts(out_b.pv_buffer as *const u8, out_b.cb_buffer as usize));
                        FreeContextBuffer(out_b.pv_buffer);
                    }
                    if st == SEC_E_OK {
                        c0_done = true;
                    }
                }
                if c0_done && s0_done {
                    break;
                }
            }
            assert!(c0_done && s0_done, "baseline non-mTLS handshake should succeed");
            if !s2c.is_empty() {
                let mut dbufs = [
                    SecBuffer { cb_buffer: s2c.len() as u32, buffer_type: SECBUFFER_DATA, pv_buffer: s2c.as_mut_ptr() as *mut c_void },
                    SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_EMPTY, pv_buffer: std::ptr::null_mut() },
                    SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_EMPTY, pv_buffer: std::ptr::null_mut() },
                    SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_EMPTY, pv_buffer: std::ptr::null_mut() },
                ];
                let mut ddesc = SecBufferDesc { ul_version: 0, c_buffers: 4, p_buffers: dbufs.as_mut_ptr() };
                let _ = DecryptMessage(&mut c0 as *mut _ as *mut c_void, &mut ddesc as *mut _ as *mut c_void, 0, std::ptr::null_mut());
            }
            DeleteSecurityContext(&mut c0 as *mut _ as *mut c_void);
            DeleteSecurityContext(&mut s0 as *mut _ as *mut c_void);
        }
        let (st1, _, mut c1, mut s1) = run_mtls(&mut no_cert_cred);
        assert_eq!(st1, SEC_E_NO_CREDENTIALS, "ASC_REQ_MUTUAL_AUTH must reject unauthenticated client even after non-mTLS ticket issuance");
        DeleteSecurityContext(&mut c1 as *mut _ as *mut c_void);
        DeleteSecurityContext(&mut s1 as *mut _ as *mut c_void);
        FreeCredentialsHandle(&mut no_cert_cred as *mut _ as *mut c_void);

        // Case 2: Client WITH valid CA-signed client cert + PKCS#8 key succeeds mTLS!
        let cli_cert = crypt32::CertCreateCertificateContext(
            1,
            TEST_MTLS_CLIENT_DER.as_ptr(),
            TEST_MTLS_CLIENT_DER.len() as u32,
        );
        assert!(crypt32::attach_cert_private_key_pkcs8(
            cli_cert,
            TEST_MTLS_CLIENT_KEY_PKCS8_DER.to_vec()
        ));
        let mut with_cert_cfg = [0u8; 0x50];
        std::ptr::write_unaligned(with_cert_cfg.as_mut_ptr() as *mut u32, SCHANNEL_CRED_VERSION);
        std::ptr::write_unaligned(with_cert_cfg.as_mut_ptr().add(0x04) as *mut u32, 1u32);
        let pa_cli = [cli_cert as *const c_void];
        std::ptr::write_unaligned(
            with_cert_cfg.as_mut_ptr().add(0x08) as *mut *const *const c_void,
            pa_cli.as_ptr(),
        );
        std::ptr::write_unaligned(with_cert_cfg.as_mut_ptr().add(0x10) as *mut *mut c_void, srv_ca_store);
        let mut with_cert_cred = SecHandle::default();
        assert_eq!(
            AcquireCredentialsHandleA(
                std::ptr::null(),
                pkg.as_ptr(),
                SECPKG_CRED_OUTBOUND,
                std::ptr::null_mut(),
                with_cert_cfg.as_mut_ptr() as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut with_cert_cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
            ),
            SEC_E_OK
        );
        let (st2, attr2, mut c2, mut s2) = run_mtls(&mut with_cert_cred);
        assert_eq!(st2, SEC_E_OK, "mTLS handshake with valid client cert must succeed");
        assert_ne!(attr2 & ASC_REQ_MUTUAL_AUTH, 0, "ASC_RET_MUTUAL_AUTH must be set");

        // Server can inspect the authenticated client certificate via SECPKG_ATTR_REMOTE_CERT_CONTEXT
        let mut peer_cli_cert: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            QueryContextAttributesA(
                &mut s2 as *mut _ as *mut c_void,
                SECPKG_ATTR_REMOTE_CERT_CONTEXT,
                &mut peer_cli_cert as *mut _ as *mut c_void,
            ),
            SEC_E_OK
        );
        assert!(!peer_cli_cert.is_null());
        let pcc = std::ptr::read_unaligned(peer_cli_cert as *const crate::misc::wintrust::CertContext);
        let peer_der = std::slice::from_raw_parts(pcc.pb_cert_encoded, pcc.cb_cert_encoded as usize);
        assert_eq!(peer_der, TEST_MTLS_CLIENT_DER);
        crypt32::CertFreeCertificateContext(peer_cli_cert);

        DeleteSecurityContext(&mut c2 as *mut _ as *mut c_void);
        DeleteSecurityContext(&mut s2 as *mut _ as *mut c_void);

        // Verify inbound hRootStore scopes client trust EXCLUSIVELY to application roots (never
        // merging public WebPKI roots, and failing closed when hRootStore is non-null but empty).
        let scoped_roots =
            super::schannel::build_inbound_client_root_store(true, &[TEST_MTLS_CA_DER.to_vec()]);
        assert_eq!(
            scoped_roots.len(),
            1,
            "private hRootStore must NOT merge public WebPKI roots"
        );
        let default_roots = super::schannel::build_inbound_client_root_store(false, &[]);
        assert!(default_roots.len() >= webpki_roots::TLS_SERVER_ROOTS.len());
        let empty_scoped_roots = super::schannel::build_inbound_client_root_store(true, &[]);
        assert_eq!(
            empty_scoped_roots.len(),
            0,
            "non-null empty hRootStore must NOT fall back to public WebPKI roots"
        );
        // Client presenting a cert signed by a CA outside hRootStore (TEST_CA_DER instead of
        // TEST_MTLS_CA_DER) must be rejected by the mTLS server.
        let mut wrong_ca_cli_cfg = [0u8; 0x50];
        std::ptr::write_unaligned(wrong_ca_cli_cfg.as_mut_ptr() as *mut u32, SCHANNEL_CRED_VERSION);
        std::ptr::write_unaligned(wrong_ca_cli_cfg.as_mut_ptr().add(0x04) as *mut u32, 1u32);
        let pa_wrong_cli = [srv_cert as *const c_void];
        std::ptr::write_unaligned(
            wrong_ca_cli_cfg.as_mut_ptr().add(0x08) as *mut *const *const c_void,
            pa_wrong_cli.as_ptr(),
        );
        std::ptr::write_unaligned(
            wrong_ca_cli_cfg.as_mut_ptr().add(0x10) as *mut *mut c_void,
            srv_ca_store,
        );
        let mut wrong_ca_cred = SecHandle::default();
        assert_eq!(
            AcquireCredentialsHandleA(
                std::ptr::null(),
                pkg.as_ptr(),
                SECPKG_CRED_OUTBOUND,
                std::ptr::null_mut(),
                wrong_ca_cli_cfg.as_mut_ptr() as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut wrong_ca_cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
            ),
            SEC_E_OK
        );
        let (st3, _, mut c3, mut s3) = run_mtls(&mut wrong_ca_cred);
        assert_ne!(
            st3, SEC_E_OK,
            "client signed by a CA outside server hRootStore must be rejected"
        );
        DeleteSecurityContext(&mut c3 as *mut _ as *mut c_void);
        DeleteSecurityContext(&mut s3 as *mut _ as *mut c_void);
        FreeCredentialsHandle(&mut wrong_ca_cred as *mut _ as *mut c_void);

        // Non-null empty hRootStore with ASC_REQ_MUTUAL_AUTH must fail closed instead of
        // falling back to public WebPKI roots.
        let empty_store = crypt32::CertOpenStore(
            2 as *const u8,
            0,
            0,
            0,
            std::ptr::null(),
        );
        let mut empty_root_srv_cfg = [0u8; 0x50];
        std::ptr::write_unaligned(
            empty_root_srv_cfg.as_mut_ptr() as *mut u32,
            SCHANNEL_CRED_VERSION,
        );
        std::ptr::write_unaligned(empty_root_srv_cfg.as_mut_ptr().add(0x04) as *mut u32, 1u32);
        let pa_srv = [srv_cert as *const c_void];
        std::ptr::write_unaligned(
            empty_root_srv_cfg.as_mut_ptr().add(0x08) as *mut *const *const c_void,
            pa_srv.as_ptr(),
        );
        std::ptr::write_unaligned(
            empty_root_srv_cfg.as_mut_ptr().add(0x10) as *mut *mut c_void,
            empty_store,
        );
        let mut empty_root_srv_cred = SecHandle::default();
        assert_eq!(
            AcquireCredentialsHandleA(
                std::ptr::null(),
                pkg.as_ptr(),
                SECPKG_CRED_INBOUND,
                std::ptr::null_mut(),
                empty_root_srv_cfg.as_mut_ptr() as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut empty_root_srv_cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
            ),
            SEC_E_OK
        );
        let mut dummy_in = [0x16u8, 0x03, 0x01, 0x00, 0x01, 0x00];
        let mut in_buf = SecBuffer {
            cb_buffer: dummy_in.len() as u32,
            buffer_type: SECBUFFER_TOKEN,
            pv_buffer: dummy_in.as_mut_ptr() as *mut c_void,
        };
        let mut in_desc = SecBufferDesc {
            ul_version: 0,
            c_buffers: 1,
            p_buffers: &mut in_buf,
        };
        let mut out_buf = SecBuffer {
            cb_buffer: 0,
            buffer_type: SECBUFFER_TOKEN,
            pv_buffer: std::ptr::null_mut(),
        };
        let mut out_desc = SecBufferDesc {
            ul_version: 0,
            c_buffers: 1,
            p_buffers: &mut out_buf,
        };
        let mut empty_srv_ctx = SecHandle::default();
        let mut empty_srv_attr = 0u32;
        assert_eq!(
            AcceptSecurityContext(
                &mut empty_root_srv_cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
                &mut in_desc as *mut _ as *mut c_void,
                ASC_REQ_ALLOCATE_MEMORY | ASC_REQ_STREAM | ASC_REQ_MUTUAL_AUTH,
                0,
                &mut empty_srv_ctx as *mut _ as *mut c_void,
                &mut out_desc as *mut _ as *mut c_void,
                &mut empty_srv_attr,
                std::ptr::null_mut(),
            ),
            SEC_E_NO_CREDENTIALS,
            "non-null empty hRootStore must fail closed for ASC_REQ_MUTUAL_AUTH"
        );
        FreeCredentialsHandle(&mut empty_root_srv_cred as *mut _ as *mut c_void);
        crypt32::CertCloseStore(empty_store, 0);

        // Inbound credentials requesting SCH_CRED_REVOCATION_CHECK_* with ASC_REQ_MUTUAL_AUTH
        // MUST fail closed when client cert revocation status cannot be positively confirmed,
        // and only succeed when the corresponding SCH_CRED_IGNORE_* flags are explicitly set.
        {
            use super::schannel::{
                SCH_CRED_IGNORE_NO_REVOCATION_CHECK, SCH_CRED_IGNORE_REVOCATION_OFFLINE,
                SCH_CRED_REVOCATION_CHECK_CHAIN, SCH_CRED_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT,
                SCH_CRED_REVOCATION_CHECK_END_CERT,
            };
            let mut run_with_srv_flags = |srv_flags: u32| -> i32 {
                let mut r_cfg = [0u8; 0x50];
                std::ptr::write_unaligned(r_cfg.as_mut_ptr() as *mut u32, SCHANNEL_CRED_VERSION);
                std::ptr::write_unaligned(r_cfg.as_mut_ptr().add(0x04) as *mut u32, 1u32);
                let pa_s = [srv_cert as *const c_void];
                std::ptr::write_unaligned(
                    r_cfg.as_mut_ptr().add(0x08) as *mut *const *const c_void,
                    pa_s.as_ptr(),
                );
                std::ptr::write_unaligned(
                    r_cfg.as_mut_ptr().add(0x10) as *mut *mut c_void,
                    client_ca_store,
                );
                std::ptr::write_unaligned(r_cfg.as_mut_ptr().add(0x48) as *mut u32, srv_flags);
                let mut r_srv_cred = SecHandle::default();
                assert_eq!(
                    AcquireCredentialsHandleA(
                        std::ptr::null(),
                        pkg.as_ptr(),
                        SECPKG_CRED_INBOUND,
                        std::ptr::null_mut(),
                        r_cfg.as_mut_ptr() as *mut c_void,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                        &mut r_srv_cred as *mut _ as *mut c_void,
                        std::ptr::null_mut(),
                    ),
                    SEC_E_OK
                );
                let target = b"test.example.com\0";
                let cli_req = ISC_REQ_ALLOCATE_MEMORY | ISC_REQ_STREAM | ISC_REQ_CONFIDENTIALITY;
                let srv_req = ASC_REQ_ALLOCATE_MEMORY
                    | ASC_REQ_STREAM
                    | ASC_REQ_CONFIDENTIALITY
                    | ASC_REQ_MUTUAL_AUTH;
                let mut c_ctx = SecHandle::default();
                let mut s_ctx = SecHandle::default();
                let mut s_init = false;
                let mut c_done = false;
                let mut s_done = false;
                let mut srv_last = SEC_I_CONTINUE_NEEDED;
                let mut c2s = Vec::new();
                let mut s2c = Vec::new();
                let mut ob = SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_TOKEN, pv_buffer: std::ptr::null_mut() };
                let mut od = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut ob };
                assert_eq!(
                    InitializeSecurityContextA(
                        &mut with_cert_cred as *mut _ as *mut c_void,
                        std::ptr::null_mut(),
                        target.as_ptr(),
                        cli_req,
                        0,
                        0,
                        std::ptr::null_mut(),
                        0,
                        &mut c_ctx as *mut _ as *mut c_void,
                        &mut od as *mut _ as *mut c_void,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    ),
                    SEC_I_CONTINUE_NEEDED
                );
                c2s.extend_from_slice(std::slice::from_raw_parts(ob.pv_buffer as *const u8, ob.cb_buffer as usize));
                FreeContextBuffer(ob.pv_buffer);
                for _ in 0..8 {
                    if !s_done && !c2s.is_empty() {
                        let mut in_bufs = [
                            SecBuffer { cb_buffer: c2s.len() as u32, buffer_type: SECBUFFER_TOKEN, pv_buffer: c2s.as_mut_ptr() as *mut c_void },
                            SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_EMPTY, pv_buffer: std::ptr::null_mut() },
                        ];
                        let mut in_d = SecBufferDesc { ul_version: 0, c_buffers: 2, p_buffers: in_bufs.as_mut_ptr() };
                        let mut out_b = SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_TOKEN, pv_buffer: std::ptr::null_mut() };
                        let mut out_d = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut out_b };
                        let ph_in = if s_init { &mut s_ctx as *mut _ as *mut c_void } else { std::ptr::null_mut() };
                        let st = AcceptSecurityContext(
                            &mut r_srv_cred as *mut _ as *mut c_void,
                            ph_in,
                            &mut in_d as *mut _ as *mut c_void,
                            srv_req,
                            0,
                            &mut s_ctx as *mut _ as *mut c_void,
                            &mut out_d as *mut _ as *mut c_void,
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                        );
                        s_init = true;
                        srv_last = st;
                        c2s.clear();
                        if !out_b.pv_buffer.is_null() && out_b.cb_buffer > 0 {
                            s2c.extend_from_slice(std::slice::from_raw_parts(out_b.pv_buffer as *const u8, out_b.cb_buffer as usize));
                            FreeContextBuffer(out_b.pv_buffer);
                        }
                        if st == SEC_E_OK {
                            s_done = true;
                        } else if st != SEC_I_CONTINUE_NEEDED {
                            break;
                        }
                    }
                    if !c_done && !s2c.is_empty() {
                        let mut in_bufs = [
                            SecBuffer { cb_buffer: s2c.len() as u32, buffer_type: SECBUFFER_TOKEN, pv_buffer: s2c.as_mut_ptr() as *mut c_void },
                            SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_EMPTY, pv_buffer: std::ptr::null_mut() },
                        ];
                        let mut in_d = SecBufferDesc { ul_version: 0, c_buffers: 2, p_buffers: in_bufs.as_mut_ptr() };
                        let mut out_b = SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_TOKEN, pv_buffer: std::ptr::null_mut() };
                        let mut out_d = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut out_b };
                        let st = InitializeSecurityContextA(
                            &mut with_cert_cred as *mut _ as *mut c_void,
                            &mut c_ctx as *mut _ as *mut c_void,
                            target.as_ptr(),
                            cli_req,
                            0,
                            0,
                            &mut in_d as *mut _ as *mut c_void,
                            0,
                            &mut c_ctx as *mut _ as *mut c_void,
                            &mut out_d as *mut _ as *mut c_void,
                            std::ptr::null_mut(),
                            std::ptr::null_mut(),
                        );
                        s2c.clear();
                        if !out_b.pv_buffer.is_null() && out_b.cb_buffer > 0 {
                            c2s.extend_from_slice(std::slice::from_raw_parts(out_b.pv_buffer as *const u8, out_b.cb_buffer as usize));
                            FreeContextBuffer(out_b.pv_buffer);
                        }
                        if st == SEC_E_OK {
                            c_done = true;
                        } else if st != SEC_I_CONTINUE_NEEDED {
                            break;
                        }
                    }
                    if c_done && s_done {
                        break;
                    }
                }
                DeleteSecurityContext(&mut c_ctx as *mut _ as *mut c_void);
                DeleteSecurityContext(&mut s_ctx as *mut _ as *mut c_void);
                FreeCredentialsHandle(&mut r_srv_cred as *mut _ as *mut c_void);
                srv_last
            };

            for rev_flag in [
                SCH_CRED_REVOCATION_CHECK_END_CERT,
                SCH_CRED_REVOCATION_CHECK_CHAIN,
                SCH_CRED_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT,
            ] {
                assert_eq!(
                    run_with_srv_flags(rev_flag),
                    crypt32::CRYPT_E_NO_REVOCATION_CHECK as i32,
                    "mTLS with revocation flag {rev_flag:#x} must fail closed when status is unavailable"
                );
            }
            assert_eq!(
                run_with_srv_flags(
                    SCH_CRED_REVOCATION_CHECK_CHAIN_EXCLUDE_ROOT
                        | SCH_CRED_IGNORE_NO_REVOCATION_CHECK
                        | SCH_CRED_IGNORE_REVOCATION_OFFLINE
                ),
                SEC_E_OK,
                "mTLS with IGNORE_NO_REVOCATION_CHECK | IGNORE_REVOCATION_OFFLINE may proceed on unknown status"
            );
        }

        FreeCredentialsHandle(&mut with_cert_cred as *mut _ as *mut c_void);
        FreeCredentialsHandle(&mut srv_cred as *mut _ as *mut c_void);
        crypt32::CertFreeCertificateContext(cli_cert);
        crypt32::CertFreeCertificateContext(srv_cert);
        crypt32::CertCloseStore(client_ca_store, 0);
        crypt32::CertCloseStore(srv_ca_store, 0);
    }
}

#[test]
fn schannel_server_preserves_handshake_output_on_buffer_too_small() {
    use super::schannel::{
        ASC_REQ_CONFIDENTIALITY, ASC_REQ_STREAM, SECPKG_CRED_INBOUND, SEC_E_BUFFER_TOO_SMALL,
        SP_PROT_TLS1_2_CLIENT, SP_PROT_TLS1_2_SERVER,
    };

    unsafe {
        let pkg = b"Schannel\0";
        let srv_cert = crypt32::CertCreateCertificateContext(
            1,
            TEST_LEAF_DER.as_ptr(),
            TEST_LEAF_DER.len() as u32,
        );
        assert!(crypt32::attach_cert_private_key_pkcs8(
            srv_cert,
            TEST_LEAF_KEY_PKCS8_DER.to_vec()
        ));
        let mut srv_cred_cfg = [0u8; 0x50];
        std::ptr::write_unaligned(srv_cred_cfg.as_mut_ptr() as *mut u32, SCHANNEL_CRED_VERSION);
        std::ptr::write_unaligned(srv_cred_cfg.as_mut_ptr().add(0x04) as *mut u32, 1u32);
        let pa_cred = [srv_cert as *const c_void];
        std::ptr::write_unaligned(
            srv_cred_cfg.as_mut_ptr().add(0x08) as *mut *const *const c_void,
            pa_cred.as_ptr(),
        );
        std::ptr::write_unaligned(
            srv_cred_cfg.as_mut_ptr().add(0x38) as *mut u32,
            SP_PROT_TLS1_2_SERVER,
        );
        let mut srv_cred = SecHandle::default();
        assert_eq!(
            AcquireCredentialsHandleA(
                std::ptr::null(),
                pkg.as_ptr(),
                SECPKG_CRED_INBOUND,
                std::ptr::null_mut(),
                srv_cred_cfg.as_mut_ptr() as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut srv_cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
            ),
            SEC_E_OK
        );

        let ca_store = make_ca_memory_store();
        let mut cli_cred_cfg = [0u8; 0x50];
        std::ptr::write_unaligned(cli_cred_cfg.as_mut_ptr() as *mut u32, SCHANNEL_CRED_VERSION);
        std::ptr::write_unaligned(
            cli_cred_cfg.as_mut_ptr().add(0x10) as *mut *mut c_void,
            ca_store,
        );
        std::ptr::write_unaligned(
            cli_cred_cfg.as_mut_ptr().add(0x38) as *mut u32,
            SP_PROT_TLS1_2_CLIENT,
        );
        let mut cli_cred = SecHandle::default();
        assert_eq!(
            AcquireCredentialsHandleA(
                std::ptr::null(),
                pkg.as_ptr(),
                SECPKG_CRED_OUTBOUND,
                std::ptr::null_mut(),
                cli_cred_cfg.as_mut_ptr() as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut cli_cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
            ),
            SEC_E_OK
        );

        // Flight 1: ClientHello
        let target = b"test.example.com\0";
        let cli_req = ISC_REQ_ALLOCATE_MEMORY | ISC_REQ_STREAM | ISC_REQ_CONFIDENTIALITY;
        let srv_req = ASC_REQ_STREAM | ASC_REQ_CONFIDENTIALITY; // caller-managed output buffer (no ALLOCATE_MEMORY)
        let mut cli_ctx = SecHandle::default();
        let mut ob0 = SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_TOKEN, pv_buffer: std::ptr::null_mut() };
        let mut od0 = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut ob0 };
        assert_eq!(
            InitializeSecurityContextA(
                &mut cli_cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
                target.as_ptr(),
                cli_req,
                0,
                0,
                std::ptr::null_mut(),
                0,
                &mut cli_ctx as *mut _ as *mut c_void,
                &mut od0 as *mut _ as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            SEC_I_CONTINUE_NEEDED
        );
        let client_hello = std::slice::from_raw_parts(ob0.pv_buffer as *const u8, ob0.cb_buffer as usize).to_vec();
        FreeContextBuffer(ob0.pv_buffer);

        // Flight 2: ServerHello + Cert + ServerKeyExchange + ServerHelloDone (fits in 8 KiB)
        let mut srv_ctx = SecHandle::default();
        let mut srv_out1 = vec![0u8; 8192];
        let mut ib1 = [
            SecBuffer { cb_buffer: client_hello.len() as u32, buffer_type: SECBUFFER_TOKEN, pv_buffer: client_hello.as_ptr() as *mut c_void },
            SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_EMPTY, pv_buffer: std::ptr::null_mut() },
        ];
        let mut id1 = SecBufferDesc { ul_version: 0, c_buffers: 2, p_buffers: ib1.as_mut_ptr() };
        let mut sob1 = SecBuffer { cb_buffer: srv_out1.len() as u32, buffer_type: SECBUFFER_TOKEN, pv_buffer: srv_out1.as_mut_ptr() as *mut c_void };
        let mut sod1 = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut sob1 };
        assert_eq!(
            AcceptSecurityContext(
                &mut srv_cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
                &mut id1 as *mut _ as *mut c_void,
                srv_req,
                0,
                &mut srv_ctx as *mut _ as *mut c_void,
                &mut sod1 as *mut _ as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            SEC_I_CONTINUE_NEEDED
        );
        let srv_flight1 = srv_out1[..sob1.cb_buffer as usize].to_vec();

        // Flight 3: ClientKeyExchange + CCS + Finished
        let mut cib2 = [
            SecBuffer { cb_buffer: srv_flight1.len() as u32, buffer_type: SECBUFFER_TOKEN, pv_buffer: srv_flight1.as_ptr() as *mut c_void },
            SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_EMPTY, pv_buffer: std::ptr::null_mut() },
        ];
        let mut cid2 = SecBufferDesc { ul_version: 0, c_buffers: 2, p_buffers: cib2.as_mut_ptr() };
        let mut cob2 = SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_TOKEN, pv_buffer: std::ptr::null_mut() };
        let mut cod2 = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut cob2 };
        assert_eq!(
            InitializeSecurityContextA(
                &mut cli_cred as *mut _ as *mut c_void,
                &mut cli_ctx as *mut _ as *mut c_void,
                target.as_ptr(),
                cli_req,
                0,
                0,
                &mut cid2 as *mut _ as *mut c_void,
                0,
                &mut cli_ctx as *mut _ as *mut c_void,
                &mut cod2 as *mut _ as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            SEC_I_CONTINUE_NEEDED
        );
        let cli_flight2 = std::slice::from_raw_parts(cob2.pv_buffer as *const u8, cob2.cb_buffer as usize).to_vec();
        FreeContextBuffer(cob2.pv_buffer);

        // Flight 4a: Continuing server handshake with UNDERSIZED 4-byte output buffer -> SEC_E_BUFFER_TOO_SMALL
        let mut tiny_out = [0u8; 4];
        let mut sib2 = [
            SecBuffer { cb_buffer: cli_flight2.len() as u32, buffer_type: SECBUFFER_TOKEN, pv_buffer: cli_flight2.as_ptr() as *mut c_void },
            SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_EMPTY, pv_buffer: std::ptr::null_mut() },
        ];
        let mut sid2 = SecBufferDesc { ul_version: 0, c_buffers: 2, p_buffers: sib2.as_mut_ptr() };
        let mut sob_tiny = SecBuffer { cb_buffer: tiny_out.len() as u32, buffer_type: SECBUFFER_TOKEN, pv_buffer: tiny_out.as_mut_ptr() as *mut c_void };
        let mut sod_tiny = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut sob_tiny };
        assert_eq!(
            AcceptSecurityContext(
                &mut srv_cred as *mut _ as *mut c_void,
                &mut srv_ctx as *mut _ as *mut c_void,
                &mut sid2 as *mut _ as *mut c_void,
                srv_req,
                0,
                &mut srv_ctx as *mut _ as *mut c_void,
                &mut sod_tiny as *mut _ as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            SEC_E_BUFFER_TOO_SMALL
        );

        // Flight 4b: Retry with larger buffer -> MUST recover the preserved TLS 1.2 Server Finished flight!
        let mut srv_out2 = vec![0u8; 8192];
        let mut sob2 = SecBuffer { cb_buffer: srv_out2.len() as u32, buffer_type: SECBUFFER_TOKEN, pv_buffer: srv_out2.as_mut_ptr() as *mut c_void };
        let mut sod2 = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut sob2 };
        assert_eq!(
            AcceptSecurityContext(
                &mut srv_cred as *mut _ as *mut c_void,
                &mut srv_ctx as *mut _ as *mut c_void,
                std::ptr::null_mut(),
                srv_req,
                0,
                &mut srv_ctx as *mut _ as *mut c_void,
                &mut sod2 as *mut _ as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            SEC_E_OK
        );
        assert!(sob2.cb_buffer > 4, "preserved server Finished flight must be delivered on retry");
        let srv_finished = srv_out2[..sob2.cb_buffer as usize].to_vec();

        // Client consumes preserved Server Finished and reaches SEC_E_OK!
        let mut cib3 = [
            SecBuffer { cb_buffer: srv_finished.len() as u32, buffer_type: SECBUFFER_TOKEN, pv_buffer: srv_finished.as_ptr() as *mut c_void },
            SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_EMPTY, pv_buffer: std::ptr::null_mut() },
        ];
        let mut cid3 = SecBufferDesc { ul_version: 0, c_buffers: 2, p_buffers: cib3.as_mut_ptr() };
        let mut cob3 = SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_TOKEN, pv_buffer: std::ptr::null_mut() };
        let mut cod3 = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut cob3 };
        assert_eq!(
            InitializeSecurityContextA(
                &mut cli_cred as *mut _ as *mut c_void,
                &mut cli_ctx as *mut _ as *mut c_void,
                target.as_ptr(),
                cli_req,
                0,
                0,
                &mut cid3 as *mut _ as *mut c_void,
                0,
                &mut cli_ctx as *mut _ as *mut c_void,
                &mut cod3 as *mut _ as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            SEC_E_OK
        );
        if !cob3.pv_buffer.is_null() {
            FreeContextBuffer(cob3.pv_buffer);
        }

        DeleteSecurityContext(&mut cli_ctx as *mut _ as *mut c_void);
        DeleteSecurityContext(&mut srv_ctx as *mut _ as *mut c_void);
        FreeCredentialsHandle(&mut cli_cred as *mut _ as *mut c_void);
        FreeCredentialsHandle(&mut srv_cred as *mut _ as *mut c_void);
        crypt32::CertFreeCertificateContext(srv_cert);
        crypt32::CertCloseStore(ca_store, 0);
    }
}

#[test]
fn schannel_session_info_reports_resumption_and_session_id() {
    use super::schannel::{
        ASC_REQ_ALLOCATE_MEMORY, ASC_REQ_CONFIDENTIALITY, ASC_REQ_STREAM, SCH_CRED_DISABLE_RECONNECTS,
        SECPKG_ATTR_SESSION_INFO, SECPKG_CRED_INBOUND, SEC_E_INVALID_HANDLE, SP_PROT_TLS1_2_CLIENT,
        SP_PROT_TLS1_2_SERVER, SP_PROT_TLS1_3_CLIENT, SP_PROT_TLS1_3_SERVER, SSL_SESSION_RECONNECT,
        SecPkgContextSessionInfo,
    };

    unsafe {
        let pkg = b"Schannel\0";
        let target = b"test.example.com\0";
        let srv_cert = crypt32::CertCreateCertificateContext(
            1,
            TEST_LEAF_DER.as_ptr(),
            TEST_LEAF_DER.len() as u32,
        );
        assert!(crypt32::attach_cert_private_key_pkcs8(
            srv_cert,
            TEST_LEAF_KEY_PKCS8_DER.to_vec()
        ));
        let ca_store = make_ca_memory_store();

        let make_creds = |srv_prot: u32, cli_prot: u32, cli_flags: u32| -> (SecHandle, SecHandle) {
            let mut srv_cfg = [0u8; 0x50];
            std::ptr::write_unaligned(srv_cfg.as_mut_ptr() as *mut u32, SCHANNEL_CRED_VERSION);
            std::ptr::write_unaligned(srv_cfg.as_mut_ptr().add(0x04) as *mut u32, 1u32);
            let pa_cred = [srv_cert as *const c_void];
            std::ptr::write_unaligned(
                srv_cfg.as_mut_ptr().add(0x08) as *mut *const *const c_void,
                pa_cred.as_ptr(),
            );
            std::ptr::write_unaligned(srv_cfg.as_mut_ptr().add(0x38) as *mut u32, srv_prot);
            let mut srv_cred = SecHandle::default();
            assert_eq!(
                AcquireCredentialsHandleA(
                    std::ptr::null(),
                    pkg.as_ptr(),
                    SECPKG_CRED_INBOUND,
                    std::ptr::null_mut(),
                    srv_cfg.as_mut_ptr() as *mut c_void,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut srv_cred as *mut _ as *mut c_void,
                    std::ptr::null_mut(),
                ),
                SEC_E_OK
            );

            let mut cli_cfg = [0u8; 0x50];
            std::ptr::write_unaligned(cli_cfg.as_mut_ptr() as *mut u32, SCHANNEL_CRED_VERSION);
            std::ptr::write_unaligned(cli_cfg.as_mut_ptr().add(0x10) as *mut *mut c_void, ca_store);
            std::ptr::write_unaligned(cli_cfg.as_mut_ptr().add(0x38) as *mut u32, cli_prot);
            std::ptr::write_unaligned(cli_cfg.as_mut_ptr().add(0x48) as *mut u32, cli_flags);
            let mut cli_cred = SecHandle::default();
            assert_eq!(
                AcquireCredentialsHandleA(
                    std::ptr::null(),
                    pkg.as_ptr(),
                    SECPKG_CRED_OUTBOUND,
                    std::ptr::null_mut(),
                    cli_cfg.as_mut_ptr() as *mut c_void,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                    &mut cli_cred as *mut _ as *mut c_void,
                    std::ptr::null_mut(),
                ),
                SEC_E_OK
            );
            (srv_cred, cli_cred)
        };

        let run_handshake = |srv_cred: &mut SecHandle, cli_cred: &mut SecHandle, check_pre_complete: bool| -> (SecHandle, SecHandle, Vec<u8>) {
            let cli_req = ISC_REQ_CONFIDENTIALITY | ISC_REQ_STREAM | ISC_REQ_ALLOCATE_MEMORY;
            let srv_req = ASC_REQ_CONFIDENTIALITY | ASC_REQ_STREAM | ASC_REQ_ALLOCATE_MEMORY;
            let mut cli_ctx = SecHandle::default();
            let mut srv_ctx = SecHandle::default();
            let mut srv_init = false;
            let mut cli_done = false;
            let mut srv_done = false;
            let mut c2s = Vec::new();
            let mut s2c = Vec::new();

            let mut out_b = SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_TOKEN, pv_buffer: std::ptr::null_mut() };
            let mut out_d = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut out_b };
            assert_eq!(
                InitializeSecurityContextA(
                    cli_cred as *mut _ as *mut c_void,
                    std::ptr::null_mut(),
                    target.as_ptr(),
                    cli_req,
                    0,
                    0,
                    std::ptr::null_mut(),
                    0,
                    &mut cli_ctx as *mut _ as *mut c_void,
                    &mut out_d as *mut _ as *mut c_void,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                ),
                SEC_I_CONTINUE_NEEDED
            );
            c2s.extend_from_slice(std::slice::from_raw_parts(out_b.pv_buffer as *const u8, out_b.cb_buffer as usize));
            FreeContextBuffer(out_b.pv_buffer);

            if check_pre_complete {
                let mut pre_info = SecPkgContextSessionInfo {
                    dw_flags: 0xAA,
                    cb_session_id: 0xAA,
                    rgb_session_id: [0xAA; 32],
                };
                assert_eq!(
                    QueryContextAttributesA(
                        &mut cli_ctx as *mut _ as *mut c_void,
                        SECPKG_ATTR_SESSION_INFO,
                        &mut pre_info as *mut _ as *mut c_void,
                    ),
                    SEC_E_INVALID_HANDLE,
                    "SECPKG_ATTR_SESSION_INFO must fail before handshake completes"
                );
            }

            for _ in 0..8 {
                if !srv_done && !c2s.is_empty() {
                    let mut in_bufs = [
                        SecBuffer { cb_buffer: c2s.len() as u32, buffer_type: SECBUFFER_TOKEN, pv_buffer: c2s.as_mut_ptr() as *mut c_void },
                        SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_EMPTY, pv_buffer: std::ptr::null_mut() },
                    ];
                    let mut in_d = SecBufferDesc { ul_version: 0, c_buffers: 2, p_buffers: in_bufs.as_mut_ptr() };
                    let mut out_b = SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_TOKEN, pv_buffer: std::ptr::null_mut() };
                    let mut out_d = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut out_b };
                    let ph_in = if srv_init { &mut srv_ctx as *mut _ as *mut c_void } else { std::ptr::null_mut() };
                    let st = AcceptSecurityContext(
                        srv_cred as *mut _ as *mut c_void,
                        ph_in,
                        &mut in_d as *mut _ as *mut c_void,
                        srv_req,
                        0,
                        &mut srv_ctx as *mut _ as *mut c_void,
                        &mut out_d as *mut _ as *mut c_void,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    );
                    srv_init = true;
                    c2s.clear();
                    if !out_b.pv_buffer.is_null() && out_b.cb_buffer > 0 {
                        s2c.extend_from_slice(std::slice::from_raw_parts(out_b.pv_buffer as *const u8, out_b.cb_buffer as usize));
                        FreeContextBuffer(out_b.pv_buffer);
                    }
                    if st == SEC_E_OK {
                        srv_done = true;
                    } else {
                        assert_eq!(st, SEC_I_CONTINUE_NEEDED);
                    }
                }
                if !cli_done && !s2c.is_empty() {
                    let mut in_bufs = [
                        SecBuffer { cb_buffer: s2c.len() as u32, buffer_type: SECBUFFER_TOKEN, pv_buffer: s2c.as_mut_ptr() as *mut c_void },
                        SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_EMPTY, pv_buffer: std::ptr::null_mut() },
                    ];
                    let mut in_d = SecBufferDesc { ul_version: 0, c_buffers: 2, p_buffers: in_bufs.as_mut_ptr() };
                    let mut out_b = SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_TOKEN, pv_buffer: std::ptr::null_mut() };
                    let mut out_d = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut out_b };
                    let st = InitializeSecurityContextA(
                        cli_cred as *mut _ as *mut c_void,
                        &mut cli_ctx as *mut _ as *mut c_void,
                        target.as_ptr(),
                        cli_req,
                        0,
                        0,
                        &mut in_d as *mut _ as *mut c_void,
                        0,
                        &mut cli_ctx as *mut _ as *mut c_void,
                        &mut out_d as *mut _ as *mut c_void,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    );
                    s2c.clear();
                    if !out_b.pv_buffer.is_null() && out_b.cb_buffer > 0 {
                        c2s.extend_from_slice(std::slice::from_raw_parts(out_b.pv_buffer as *const u8, out_b.cb_buffer as usize));
                        FreeContextBuffer(out_b.pv_buffer);
                    }
                    if st == SEC_E_OK {
                        cli_done = true;
                    } else {
                        assert_eq!(st, SEC_I_CONTINUE_NEEDED);
                    }
                }
                if cli_done && srv_done {
                    break;
                }
            }
            assert!(cli_done && srv_done);
            (cli_ctx, srv_ctx, s2c)
        };

        let query_session_info = |ctx: &mut SecHandle| -> SecPkgContextSessionInfo {
            let mut info = SecPkgContextSessionInfo {
                dw_flags: 0xFF,
                cb_session_id: 0xFF,
                rgb_session_id: [0xFF; 32],
            };
            assert_eq!(
                QueryContextAttributesA(
                    ctx as *mut _ as *mut c_void,
                    SECPKG_ATTR_SESSION_INFO,
                    &mut info as *mut _ as *mut c_void,
                ),
                SEC_E_OK
            );
            info
        };

        // 1. TLS 1.2 full handshake -> dw_flags == 0, non-empty 32B session ID matching client & server.
        let (mut srv12, mut cli12) = make_creds(SP_PROT_TLS1_2_SERVER, SP_PROT_TLS1_2_CLIENT, 0);
        let (mut c1, mut s1, _) = run_handshake(&mut srv12, &mut cli12, true);
        let ci1 = query_session_info(&mut c1);
        let si1 = query_session_info(&mut s1);
        assert_eq!(ci1.dw_flags, 0, "initial TLS 1.2 client handshake must not set SSL_SESSION_RECONNECT");
        assert_eq!(si1.dw_flags, 0, "initial TLS 1.2 server handshake must not set SSL_SESSION_RECONNECT");
        assert_eq!(ci1.cb_session_id, 32, "TLS 1.2 full handshake should report 32-byte session ID");
        assert_eq!(si1.cb_session_id, 32);
        assert_eq!(ci1.rgb_session_id, si1.rgb_session_id);
        assert_ne!(ci1.rgb_session_id, [0u8; 32]);
        // TLS 1.2 EAP-TLS key block (keys + empty-secret PRF IVs) must match between Schannel client and server.
        let mut eap_c1 = super::schannel::SecPkgContextEapKeyBlock {
            rgb_keys: [0; 128],
            rgb_ivs: [0; 64],
        };
        let mut eap_s1 = super::schannel::SecPkgContextEapKeyBlock {
            rgb_keys: [0; 128],
            rgb_ivs: [0; 64],
        };
        assert_eq!(
            QueryContextAttributesA(
                &mut c1 as *mut _ as *mut c_void,
                super::schannel::SECPKG_ATTR_EAP_KEY_BLOCK,
                &mut eap_c1 as *mut _ as *mut c_void,
            ),
            SEC_E_OK
        );
        assert_eq!(
            QueryContextAttributesA(
                &mut s1 as *mut _ as *mut c_void,
                super::schannel::SECPKG_ATTR_EAP_KEY_BLOCK,
                &mut eap_s1 as *mut _ as *mut c_void,
            ),
            SEC_E_OK
        );
        assert_eq!(eap_c1.rgb_keys, eap_s1.rgb_keys);
        assert_eq!(eap_c1.rgb_ivs, eap_s1.rgb_ivs);
        assert_ne!(eap_c1.rgb_ivs, [0u8; 64]);
        DeleteSecurityContext(&mut c1 as *mut _ as *mut c_void);
        DeleteSecurityContext(&mut s1 as *mut _ as *mut c_void);

        // 2. Second TLS 1.2 handshake with the same credentials -> resumed with SSL_SESSION_RECONNECT
        //    and the same session ID!
        let (mut c2, mut s2, _) = run_handshake(&mut srv12, &mut cli12, false);
        let ci2 = query_session_info(&mut c2);
        let si2 = query_session_info(&mut s2);
        assert_eq!(
            ci2.dw_flags, SSL_SESSION_RECONNECT,
            "resumed TLS 1.2 client handshake must report SSL_SESSION_RECONNECT"
        );
        assert_eq!(
            si2.dw_flags, SSL_SESSION_RECONNECT,
            "resumed TLS 1.2 server handshake must report SSL_SESSION_RECONNECT"
        );
        assert_eq!(ci2.cb_session_id, 32);
        assert_eq!(si2.cb_session_id, 32);
        assert_eq!(ci2.rgb_session_id, si2.rgb_session_id);
        assert_ne!(ci2.rgb_session_id, [0u8; 32]);
        DeleteSecurityContext(&mut c2 as *mut _ as *mut c_void);
        DeleteSecurityContext(&mut s2 as *mut _ as *mut c_void);

        // 3. With SCH_CRED_DISABLE_RECONNECTS, second TLS 1.2 handshake does NOT resume.
        let (mut srv12_norec, mut cli12_norec) = make_creds(
            SP_PROT_TLS1_2_SERVER,
            SP_PROT_TLS1_2_CLIENT,
            SCH_CRED_DISABLE_RECONNECTS,
        );
        let (mut c_nr1, mut s_nr1, _) = run_handshake(&mut srv12, &mut cli12_norec, false);
        DeleteSecurityContext(&mut c_nr1 as *mut _ as *mut c_void);
        DeleteSecurityContext(&mut s_nr1 as *mut _ as *mut c_void);
        let (mut c_nr2, mut s_nr2, _) = run_handshake(&mut srv12, &mut cli12_norec, false);
        assert_eq!(query_session_info(&mut c_nr2).dw_flags, 0);
        assert_eq!(query_session_info(&mut s_nr2).dw_flags, 0);
        DeleteSecurityContext(&mut c_nr2 as *mut _ as *mut c_void);
        DeleteSecurityContext(&mut s_nr2 as *mut _ as *mut c_void);
        FreeCredentialsHandle(&mut cli12_norec as *mut _ as *mut c_void);
        FreeCredentialsHandle(&mut srv12_norec as *mut _ as *mut c_void);
        FreeCredentialsHandle(&mut cli12 as *mut _ as *mut c_void);
        FreeCredentialsHandle(&mut srv12 as *mut _ as *mut c_void);

        // 4. TLS 1.3 full handshake + NewSessionTicket + resumed TLS 1.3 handshake ->
        //    dw_flags == SSL_SESSION_RECONNECT on resumption (and cb_session_id == 0 for TLS 1.3).
        let (mut srv13, mut cli13) = make_creds(SP_PROT_TLS1_3_SERVER, SP_PROT_TLS1_3_CLIENT, 0);
        let (mut c13_1, mut s13_1, mut post_hs) = run_handshake(&mut srv13, &mut cli13, false);
        let ci13_1 = query_session_info(&mut c13_1);
        let si13_1 = query_session_info(&mut s13_1);
        assert_eq!(ci13_1.dw_flags, 0);
        assert_eq!(si13_1.dw_flags, 0);
        assert_eq!(ci13_1.cb_session_id, 0);
        assert_eq!(si13_1.cb_session_id, 0);
        // Feed server's post-handshake TLS 1.3 NewSessionTicket records through client DecryptMessage.
        if !post_hs.is_empty() {
            let mut dbufs = [
                SecBuffer { cb_buffer: post_hs.len() as u32, buffer_type: SECBUFFER_DATA, pv_buffer: post_hs.as_mut_ptr() as *mut c_void },
                SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_EMPTY, pv_buffer: std::ptr::null_mut() },
                SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_EMPTY, pv_buffer: std::ptr::null_mut() },
                SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_EMPTY, pv_buffer: std::ptr::null_mut() },
            ];
            let mut ddesc = SecBufferDesc { ul_version: 0, c_buffers: 4, p_buffers: dbufs.as_mut_ptr() };
            let _ = DecryptMessage(&mut c13_1 as *mut _ as *mut c_void, &mut ddesc as *mut _ as *mut c_void, 0, std::ptr::null_mut());
        }
        DeleteSecurityContext(&mut c13_1 as *mut _ as *mut c_void);
        DeleteSecurityContext(&mut s13_1 as *mut _ as *mut c_void);

        let (mut c13_2, mut s13_2, _) = run_handshake(&mut srv13, &mut cli13, false);
        let ci13_2 = query_session_info(&mut c13_2);
        let si13_2 = query_session_info(&mut s13_2);
        assert_eq!(
            ci13_2.dw_flags, SSL_SESSION_RECONNECT,
            "resumed TLS 1.3 client handshake must report SSL_SESSION_RECONNECT"
        );
        assert_eq!(
            si13_2.dw_flags, SSL_SESSION_RECONNECT,
            "resumed TLS 1.3 server handshake must report SSL_SESSION_RECONNECT"
        );
        DeleteSecurityContext(&mut c13_2 as *mut _ as *mut c_void);
        DeleteSecurityContext(&mut s13_2 as *mut _ as *mut c_void);
        FreeCredentialsHandle(&mut cli13 as *mut _ as *mut c_void);
        FreeCredentialsHandle(&mut srv13 as *mut _ as *mut c_void);

        crypt32::CertFreeCertificateContext(srv_cert);
        crypt32::CertCloseStore(ca_store, 0);
    }
}

#[test]
fn schannel_both_cred_enforces_independent_client_and_server_protocols() {
    use super::schannel::{
        ASC_REQ_ALLOCATE_MEMORY, ASC_REQ_STREAM, ISC_REQ_MANUAL_CRED_VALIDATION,
        SECPKG_CRED_BOTH, SEC_E_INTERNAL_ERROR, SP_PROT_TLS1_2_CLIENT, SP_PROT_TLS1_2_SERVER,
        SP_PROT_TLS1_3_CLIENT, SP_PROT_TLS1_3_SERVER,
    };

    unsafe {
        let pkg = b"Microsoft Unified Security Protocol Provider\0";
        let target = b"test.example.com\0";

        let ca_store = make_ca_memory_store();
        let srv_cert = crypt32::CertCreateCertificateContext(
            1,
            TEST_LEAF_DER.as_ptr(),
            TEST_LEAF_DER.len() as u32,
        );
        assert!(!srv_cert.is_null());
        assert!(crypt32::attach_cert_private_key_pkcs8(
            srv_cert,
            TEST_LEAF_KEY_PKCS8_DER.to_vec()
        ));

        // Acquire a v5 SCH_CREDENTIALS handle with SECPKG_CRED_BOTH (3) and asymmetric
        // protocol restrictions: disable TLS 1.2 on SERVER and disable TLS 1.3 on CLIENT.
        // Client side must allow TLS 1.2 only; server side must allow TLS 1.3 only.
        let mut tls_params = [0u8; 0x38];
        std::ptr::write_unaligned(
            tls_params.as_mut_ptr().add(0x10) as *mut u32,
            SP_PROT_TLS1_2_SERVER | SP_PROT_TLS1_3_CLIENT,
        );
        let cert_arr = [srv_cert as *const c_void];
        let mut both_v5 = [0u8; 0x58];
        std::ptr::write_unaligned(both_v5.as_mut_ptr() as *mut u32, SCH_CREDENTIALS_VERSION);
        std::ptr::write_unaligned(both_v5.as_mut_ptr().add(0x08) as *mut u32, 1u32);
        std::ptr::write_unaligned(
            both_v5.as_mut_ptr().add(0x10) as *mut *const *const c_void,
            cert_arr.as_ptr(),
        );
        std::ptr::write_unaligned(
            both_v5.as_mut_ptr().add(0x18) as *mut *mut c_void,
            ca_store,
        );
        std::ptr::write_unaligned(both_v5.as_mut_ptr().add(0x38) as *mut u32, 1u32);
        std::ptr::write_unaligned(
            both_v5.as_mut_ptr().add(0x40) as *mut *const u8,
            tls_params.as_ptr(),
        );

        let mut both_cred = SecHandle { dw_lower: 0, dw_upper: 0 };
        assert_eq!(
            AcquireCredentialsHandleA(
                std::ptr::null(),
                pkg.as_ptr(),
                SECPKG_CRED_BOTH,
                std::ptr::null_mut(),
                both_v5.as_mut_ptr() as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut both_cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
            ),
            SEC_E_OK
        );

        // QueryCredentialsAttributesA(SECPKG_ATTR_SUPPORTED_PROTOCOLS = 0x58) must report
        // TLS 1.2 client + TLS 1.3 server ONLY.
        let mut prot = SecPkgCredSupportedProtocols { grbit_protocol: 0 };
        assert_eq!(
            QueryCredentialsAttributesA(
                &mut both_cred as *mut _ as *mut c_void,
                0x58, // SECPKG_ATTR_SUPPORTED_PROTOCOLS
                &mut prot as *mut _ as *mut c_void,
            ),
            SEC_E_OK
        );
        assert_eq!(
            prot.grbit_protocol,
            SP_PROT_TLS1_2_CLIENT | SP_PROT_TLS1_3_SERVER,
            "SECPKG_CRED_BOTH must track client and server protocol masks independently"
        );

        // Helper to attempt a client -> server handshake.
        let try_handshake = |cli_cred: &mut SecHandle, srv_cred: &mut SecHandle| -> Result<u32, i32> {
            let mut c_ctx = SecHandle { dw_lower: 0, dw_upper: 0 };
            let mut s_ctx = SecHandle { dw_lower: 0, dw_upper: 0 };
            let mut first_cli = true;
            let mut first_srv = true;
            let mut to_srv = Vec::new();
            let mut to_cli = Vec::new();
            let mut cli_done = false;
            let mut srv_done = false;
            let mut outcome: Result<u32, i32> = Err(SEC_E_INTERNAL_ERROR);
            for _ in 0..8 {
                if !cli_done {
                    let mut in_buf = SecBuffer {
                        cb_buffer: to_cli.len() as u32,
                        buffer_type: SECBUFFER_TOKEN,
                        pv_buffer: to_cli.as_mut_ptr() as *mut c_void,
                    };
                    let mut in_desc = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut in_buf };
                    let mut ob = SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_TOKEN, pv_buffer: std::ptr::null_mut() };
                    let mut od = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut ob };
                    let st = InitializeSecurityContextA(
                        cli_cred as *mut _ as *mut c_void,
                        if first_cli { std::ptr::null_mut() } else { &mut c_ctx as *mut _ as *mut c_void },
                        target.as_ptr(),
                        ISC_REQ_ALLOCATE_MEMORY | ISC_REQ_STREAM | ISC_REQ_MANUAL_CRED_VALIDATION,
                        0,
                        0,
                        if first_cli { std::ptr::null_mut() } else { &mut in_desc as *mut _ as *mut c_void },
                        0,
                        &mut c_ctx as *mut _ as *mut c_void,
                        &mut od as *mut _ as *mut c_void,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    );
                    first_cli = false;
                    to_cli.clear();
                    if !ob.pv_buffer.is_null() && ob.cb_buffer > 0 {
                        to_srv.extend_from_slice(std::slice::from_raw_parts(ob.pv_buffer as *const u8, ob.cb_buffer as usize));
                        FreeContextBuffer(ob.pv_buffer);
                    }
                    if st == SEC_E_OK {
                        cli_done = true;
                    } else if st != SEC_I_CONTINUE_NEEDED {
                        outcome = Err(st);
                        break;
                    }
                }
                if !srv_done && !to_srv.is_empty() {
                    let mut in_buf = SecBuffer {
                        cb_buffer: to_srv.len() as u32,
                        buffer_type: SECBUFFER_TOKEN,
                        pv_buffer: to_srv.as_mut_ptr() as *mut c_void,
                    };
                    let mut in_desc = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut in_buf };
                    let mut ob = SecBuffer { cb_buffer: 0, buffer_type: SECBUFFER_TOKEN, pv_buffer: std::ptr::null_mut() };
                    let mut od = SecBufferDesc { ul_version: 0, c_buffers: 1, p_buffers: &mut ob };
                    let mut attr = 0u32;
                    let st = AcceptSecurityContext(
                        srv_cred as *mut _ as *mut c_void,
                        if first_srv { std::ptr::null_mut() } else { &mut s_ctx as *mut _ as *mut c_void },
                        &mut in_desc as *mut _ as *mut c_void,
                        ASC_REQ_ALLOCATE_MEMORY | ASC_REQ_STREAM,
                        0,
                        &mut s_ctx as *mut _ as *mut c_void,
                        &mut od as *mut _ as *mut c_void,
                        &mut attr,
                        std::ptr::null_mut(),
                    );
                    first_srv = false;
                    to_srv.clear();
                    if !ob.pv_buffer.is_null() && ob.cb_buffer > 0 {
                        to_cli.extend_from_slice(std::slice::from_raw_parts(ob.pv_buffer as *const u8, ob.cb_buffer as usize));
                        FreeContextBuffer(ob.pv_buffer);
                    }
                    if st == SEC_E_OK {
                        srv_done = true;
                    } else if st != SEC_I_CONTINUE_NEEDED {
                        outcome = Err(st);
                        break;
                    }
                }
                if cli_done && srv_done {
                    let mut ci = SecPkgContextConnectionInfo {
                        dw_protocol: 0,
                        ai_cipher: 0,
                        dw_cipher_strength: 0,
                        ai_hash: 0,
                        dw_hash_strength: 0,
                        ai_exch: 0,
                        dw_exch_strength: 0,
                    };
                    assert_eq!(
                        QueryContextAttributesA(
                            &mut s_ctx as *mut _ as *mut c_void,
                            SECPKG_ATTR_CONNECTION_INFO,
                            &mut ci as *mut _ as *mut c_void,
                        ),
                        SEC_E_OK
                    );
                    outcome = Ok(ci.dw_protocol);
                    break;
                }
            }
            if c_ctx.dw_lower != 0 {
                DeleteSecurityContext(&mut c_ctx as *mut _ as *mut c_void);
            }
            if s_ctx.dw_lower != 0 {
                DeleteSecurityContext(&mut s_ctx as *mut _ as *mut c_void);
            }
            outcome
        };

        // 1. Using both_cred as BOTH client (TLS 1.2 only) and server (TLS 1.3 only) MUST FAIL
        //    because the server disabled SP_PROT_TLS1_2_SERVER!
        let mut both_cred_client_copy = both_cred;
        let res_mismatch = try_handshake(&mut both_cred_client_copy, &mut both_cred);
        assert!(
            res_mismatch.is_err(),
            "TLS 1.2 client must be rejected by BOTH cred whose SP_PROT_TLS1_2_SERVER is disabled, got {res_mismatch:?}"
        );

        // 2. A TLS 1.3 client connecting to both_cred (server) MUST SUCCEED with TLS 1.3.
        let mut cli13_auth = [0u8; 0x50];
        std::ptr::write_unaligned(cli13_auth.as_mut_ptr() as *mut u32, SCHANNEL_CRED_VERSION);
        std::ptr::write_unaligned(cli13_auth.as_mut_ptr().add(0x10) as *mut *mut c_void, ca_store);
        std::ptr::write_unaligned(cli13_auth.as_mut_ptr().add(0x38) as *mut u32, SP_PROT_TLS1_3_CLIENT);
        let mut cli13_cred = SecHandle { dw_lower: 0, dw_upper: 0 };
        assert_eq!(
            AcquireCredentialsHandleA(
                std::ptr::null(),
                pkg.as_ptr(),
                SECPKG_CRED_OUTBOUND,
                std::ptr::null_mut(),
                cli13_auth.as_mut_ptr() as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut cli13_cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
            ),
            SEC_E_OK
        );
        let negotiated = try_handshake(&mut cli13_cred, &mut both_cred)
            .expect("TLS 1.3 client must succeed against BOTH cred with TLS 1.3 server enabled");
        assert_eq!(negotiated, SP_PROT_TLS1_3_SERVER);

        FreeCredentialsHandle(&mut cli13_cred as *mut _ as *mut c_void);
        FreeCredentialsHandle(&mut both_cred as *mut _ as *mut c_void);
        crypt32::CertFreeCertificateContext(srv_cert);
        crypt32::CertCloseStore(ca_store, 0);
    }
}

#[test]
fn schannel_pacred_updates_local_cert_when_usable_key_follows_keyless_cert() {
    use super::schannel::{
        SecPkgContextBindings, ASC_REQ_ALLOCATE_MEMORY, ASC_REQ_STREAM,
        ISC_REQ_MANUAL_CRED_VALIDATION, SECPKG_ATTR_ENDPOINT_BINDINGS,
        SECPKG_ATTR_LOCAL_CERT_CONTEXT, SECPKG_CRED_INBOUND,
    };

    unsafe {
        // First cert in paCred has NO private key (TEST_CA_DER); second cert has a usable
        // private key (TEST_LEAF_DER + TEST_LEAF_KEY_PKCS8_DER). Schannel MUST select the
        // second cert for BOTH the TLS server chain AND local_cert_der (so LOCAL_CERT_CONTEXT
        // and ENDPOINT_BINDINGS match what the server actually transmits on the wire).
        let keyless_cert = crypt32::CertCreateCertificateContext(
            1,
            TEST_CA_DER.as_ptr(),
            TEST_CA_DER.len() as u32,
        );
        assert!(!keyless_cert.is_null());

        let usable_cert = crypt32::CertCreateCertificateContext(
            1,
            TEST_LEAF_DER.as_ptr(),
            TEST_LEAF_DER.len() as u32,
        );
        assert!(!usable_cert.is_null());
        assert!(crypt32::attach_cert_private_key_pkcs8(
            usable_cert,
            TEST_LEAF_KEY_PKCS8_DER.to_vec()
        ));

        let pa_creds: [*const c_void; 2] = [keyless_cert, usable_cert];
        let mut srv_auth = [0u8; 0x50];
        std::ptr::write_unaligned(srv_auth.as_mut_ptr() as *mut u32, SCHANNEL_CRED_VERSION);
        std::ptr::write_unaligned(srv_auth.as_mut_ptr().add(0x04) as *mut u32, 2u32);
        std::ptr::write_unaligned(
            srv_auth.as_mut_ptr().add(0x08) as *mut *const *const c_void,
            pa_creds.as_ptr(),
        );

        let pkg = b"Microsoft Unified Security Protocol Provider\0";
        let mut srv_cred = SecHandle::default();
        assert_eq!(
            AcquireCredentialsHandleA(
                std::ptr::null(),
                pkg.as_ptr(),
                SECPKG_CRED_INBOUND,
                std::ptr::null_mut(),
                srv_auth.as_mut_ptr() as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut srv_cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
            ),
            SEC_E_OK
        );

        let mut cli_cred = SecHandle::default();
        assert_eq!(
            AcquireCredentialsHandleA(
                std::ptr::null(),
                pkg.as_ptr(),
                SECPKG_CRED_OUTBOUND,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut cli_cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
            ),
            SEC_E_OK
        );

        let target = b"test.example.com\0";
        let mut c_ctx = SecHandle::default();
        let mut s_ctx = SecHandle::default();
        let mut first_cli = true;
        let mut first_srv = true;
        let mut to_srv = Vec::new();
        let mut to_cli = Vec::new();
        let mut cli_done = false;
        let mut srv_done = false;

        for _ in 0..8 {
            if !cli_done {
                let mut in_buf = SecBuffer {
                    cb_buffer: to_cli.len() as u32,
                    buffer_type: SECBUFFER_TOKEN,
                    pv_buffer: to_cli.as_mut_ptr() as *mut c_void,
                };
                let mut in_desc = SecBufferDesc {
                    ul_version: 0,
                    c_buffers: 1,
                    p_buffers: &mut in_buf,
                };
                let mut ob = SecBuffer {
                    cb_buffer: 0,
                    buffer_type: SECBUFFER_TOKEN,
                    pv_buffer: std::ptr::null_mut(),
                };
                let mut od = SecBufferDesc {
                    ul_version: 0,
                    c_buffers: 1,
                    p_buffers: &mut ob,
                };
                let st = InitializeSecurityContextA(
                    &mut cli_cred as *mut _ as *mut c_void,
                    if first_cli {
                        std::ptr::null_mut()
                    } else {
                        &mut c_ctx as *mut _ as *mut c_void
                    },
                    target.as_ptr(),
                    ISC_REQ_ALLOCATE_MEMORY | ISC_REQ_STREAM | ISC_REQ_MANUAL_CRED_VALIDATION,
                    0,
                    0,
                    if first_cli {
                        std::ptr::null_mut()
                    } else {
                        &mut in_desc as *mut _ as *mut c_void
                    },
                    0,
                    &mut c_ctx as *mut _ as *mut c_void,
                    &mut od as *mut _ as *mut c_void,
                    std::ptr::null_mut(),
                    std::ptr::null_mut(),
                );
                first_cli = false;
                to_cli.clear();
                if !ob.pv_buffer.is_null() && ob.cb_buffer > 0 {
                    to_srv.extend_from_slice(std::slice::from_raw_parts(
                        ob.pv_buffer as *const u8,
                        ob.cb_buffer as usize,
                    ));
                    FreeContextBuffer(ob.pv_buffer);
                }
                if st == SEC_E_OK {
                    cli_done = true;
                } else {
                    assert_eq!(st, SEC_I_CONTINUE_NEEDED);
                }
            }
            if !srv_done && !to_srv.is_empty() {
                let mut in_buf = SecBuffer {
                    cb_buffer: to_srv.len() as u32,
                    buffer_type: SECBUFFER_TOKEN,
                    pv_buffer: to_srv.as_mut_ptr() as *mut c_void,
                };
                let mut in_desc = SecBufferDesc {
                    ul_version: 0,
                    c_buffers: 1,
                    p_buffers: &mut in_buf,
                };
                let mut ob = SecBuffer {
                    cb_buffer: 0,
                    buffer_type: SECBUFFER_TOKEN,
                    pv_buffer: std::ptr::null_mut(),
                };
                let mut od = SecBufferDesc {
                    ul_version: 0,
                    c_buffers: 1,
                    p_buffers: &mut ob,
                };
                let mut attr = 0u32;
                let st = AcceptSecurityContext(
                    &mut srv_cred as *mut _ as *mut c_void,
                    if first_srv {
                        std::ptr::null_mut()
                    } else {
                        &mut s_ctx as *mut _ as *mut c_void
                    },
                    &mut in_desc as *mut _ as *mut c_void,
                    ASC_REQ_ALLOCATE_MEMORY | ASC_REQ_STREAM,
                    0,
                    &mut s_ctx as *mut _ as *mut c_void,
                    &mut od as *mut _ as *mut c_void,
                    &mut attr,
                    std::ptr::null_mut(),
                );
                first_srv = false;
                to_srv.clear();
                if !ob.pv_buffer.is_null() && ob.cb_buffer > 0 {
                    to_cli.extend_from_slice(std::slice::from_raw_parts(
                        ob.pv_buffer as *const u8,
                        ob.cb_buffer as usize,
                    ));
                    FreeContextBuffer(ob.pv_buffer);
                }
                if st == SEC_E_OK {
                    srv_done = true;
                } else {
                    assert_eq!(st, SEC_I_CONTINUE_NEEDED);
                }
            }
            if cli_done && srv_done {
                break;
            }
        }
        assert!(cli_done && srv_done, "handshake must complete");

        // SECPKG_ATTR_LOCAL_CERT_CONTEXT must return TEST_LEAF_DER (the selected cert with key),
        // NOT TEST_CA_DER (the keyless first entry in paCred).
        let mut lcert: *mut c_void = std::ptr::null_mut();
        assert_eq!(
            QueryContextAttributesA(
                &mut s_ctx as *mut _ as *mut c_void,
                SECPKG_ATTR_LOCAL_CERT_CONTEXT,
                &mut lcert as *mut _ as *mut c_void,
            ),
            SEC_E_OK
        );
        assert!(!lcert.is_null());
        let cc = std::ptr::read_unaligned(lcert as *const crate::misc::wintrust::CertContext);
        let local_der = std::slice::from_raw_parts(cc.pb_cert_encoded, cc.cb_cert_encoded as usize);
        assert_eq!(
            local_der, TEST_LEAF_DER,
            "SECPKG_ATTR_LOCAL_CERT_CONTEXT must report the selected usable leaf cert"
        );
        crypt32::CertFreeCertificateContext(lcert);

        // SECPKG_ATTR_ENDPOINT_BINDINGS must match identically between client and server.
        let mut cb_cli = SecPkgContextBindings {
            bindings_length: 0,
            bindings: std::ptr::null_mut(),
        };
        let mut cb_srv = SecPkgContextBindings {
            bindings_length: 0,
            bindings: std::ptr::null_mut(),
        };
        assert_eq!(
            QueryContextAttributesA(
                &mut c_ctx as *mut _ as *mut c_void,
                SECPKG_ATTR_ENDPOINT_BINDINGS,
                &mut cb_cli as *mut _ as *mut c_void,
            ),
            SEC_E_OK
        );
        assert_eq!(
            QueryContextAttributesA(
                &mut s_ctx as *mut _ as *mut c_void,
                SECPKG_ATTR_ENDPOINT_BINDINGS,
                &mut cb_srv as *mut _ as *mut c_void,
            ),
            SEC_E_OK
        );
        let b_cli =
            std::slice::from_raw_parts(cb_cli.bindings as *const u8, cb_cli.bindings_length as usize);
        let b_srv =
            std::slice::from_raw_parts(cb_srv.bindings as *const u8, cb_srv.bindings_length as usize);
        assert_eq!(
            b_cli, b_srv,
            "server endpoint bindings must hash the transmitted leaf cert, not a keyless fallback cert"
        );
        FreeContextBuffer(cb_cli.bindings);
        FreeContextBuffer(cb_srv.bindings);

        DeleteSecurityContext(&mut c_ctx as *mut _ as *mut c_void);
        DeleteSecurityContext(&mut s_ctx as *mut _ as *mut c_void);
        FreeCredentialsHandle(&mut cli_cred as *mut _ as *mut c_void);
        FreeCredentialsHandle(&mut srv_cred as *mut _ as *mut c_void);
        crypt32::CertFreeCertificateContext(usable_cert);
        crypt32::CertFreeCertificateContext(keyless_cert);
    }
}

#[test]
fn schannel_cred_rejects_unsupported_nonzero_protocol_masks() {
    const SP_PROT_TLS1_0_SERVER: u32 = 0x0000_0040;
    const SP_PROT_TLS1_0_CLIENT: u32 = 0x0000_0080;
    const SP_PROT_TLS1_1_SERVER: u32 = 0x0000_0100;
    use super::schannel::{
        SECPKG_CRED_BOTH, SECPKG_CRED_INBOUND, SEC_E_ALGORITHM_MISMATCH, SP_PROT_TLS1_2_SERVER,
    };

    unsafe {
        let server_cert = crypt32::CertCreateCertificateContext(
            1,
            TEST_LEAF_DER.as_ptr(),
            TEST_LEAF_DER.len() as u32,
        );
        assert!(!server_cert.is_null());
        assert!(crypt32::attach_cert_private_key_pkcs8(
            server_cert,
            TEST_LEAF_KEY_PKCS8_DER.to_vec()
        ));
        let pa_cred: [*const c_void; 1] = [server_cert];
        let pkg = b"Microsoft Unified Security Protocol Provider\0";

        // 1. Inbound SCHANNEL_CRED requesting only unsupported TLS 1.0 server fails with
        //    SEC_E_ALGORITHM_MISMATCH instead of silently enabling default TLS 1.2/1.3.
        let mut srv_cfg = [0u8; 0x50];
        std::ptr::write_unaligned(srv_cfg.as_mut_ptr() as *mut u32, SCHANNEL_CRED_VERSION);
        std::ptr::write_unaligned(srv_cfg.as_mut_ptr().add(0x04) as *mut u32, 1u32);
        std::ptr::write_unaligned(
            srv_cfg.as_mut_ptr().add(0x08) as *mut *const *const c_void,
            pa_cred.as_ptr(),
        );
        std::ptr::write_unaligned(
            srv_cfg.as_mut_ptr().add(0x38) as *mut u32,
            SP_PROT_TLS1_0_SERVER,
        );
        let mut cred = SecHandle::default();
        assert_eq!(
            AcquireCredentialsHandleA(
                std::ptr::null(),
                pkg.as_ptr(),
                SECPKG_CRED_INBOUND,
                std::ptr::null_mut(),
                srv_cfg.as_mut_ptr() as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
            ),
            SEC_E_ALGORITHM_MISMATCH,
            "inbound SP_PROT_TLS1_0_SERVER must fail with SEC_E_ALGORITHM_MISMATCH"
        );

        // 2. Inbound SCHANNEL_CRED with TLS 1.1 server or client-only bits also fails.
        std::ptr::write_unaligned(
            srv_cfg.as_mut_ptr().add(0x38) as *mut u32,
            SP_PROT_TLS1_1_SERVER | SP_PROT_TLS1_2_CLIENT,
        );
        assert_eq!(
            AcquireCredentialsHandleA(
                std::ptr::null(),
                pkg.as_ptr(),
                SECPKG_CRED_INBOUND,
                std::ptr::null_mut(),
                srv_cfg.as_mut_ptr() as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
            ),
            SEC_E_ALGORITHM_MISMATCH
        );

        // 3. Outbound SCHANNEL_CRED requesting only unsupported TLS 1.0 client fails.
        let mut cli_cfg = [0u8; 0x50];
        std::ptr::write_unaligned(cli_cfg.as_mut_ptr() as *mut u32, SCHANNEL_CRED_VERSION);
        std::ptr::write_unaligned(
            cli_cfg.as_mut_ptr().add(0x38) as *mut u32,
            SP_PROT_TLS1_0_CLIENT,
        );
        assert_eq!(
            AcquireCredentialsHandleA(
                std::ptr::null(),
                pkg.as_ptr(),
                SECPKG_CRED_OUTBOUND,
                std::ptr::null_mut(),
                cli_cfg.as_mut_ptr() as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
            ),
            SEC_E_ALGORITHM_MISMATCH
        );

        // 4. SECPKG_CRED_BOTH with only client TLS 1.2 + unsupported server TLS 1.0 fails.
        std::ptr::write_unaligned(
            srv_cfg.as_mut_ptr().add(0x38) as *mut u32,
            SP_PROT_TLS1_2_CLIENT | SP_PROT_TLS1_0_SERVER,
        );
        assert_eq!(
            AcquireCredentialsHandleA(
                std::ptr::null(),
                pkg.as_ptr(),
                SECPKG_CRED_BOTH,
                std::ptr::null_mut(),
                srv_cfg.as_mut_ptr() as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
            ),
            SEC_E_ALGORITHM_MISMATCH
        );

        // 5. Supported inbound protocol mask (SP_PROT_TLS1_2_SERVER) and zero mask still work.
        std::ptr::write_unaligned(
            srv_cfg.as_mut_ptr().add(0x38) as *mut u32,
            SP_PROT_TLS1_2_SERVER,
        );
        assert_eq!(
            AcquireCredentialsHandleA(
                std::ptr::null(),
                pkg.as_ptr(),
                SECPKG_CRED_INBOUND,
                std::ptr::null_mut(),
                srv_cfg.as_mut_ptr() as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
            ),
            SEC_E_OK
        );
        FreeCredentialsHandle(&mut cred as *mut _ as *mut c_void);

        std::ptr::write_unaligned(srv_cfg.as_mut_ptr().add(0x38) as *mut u32, 0u32);
        assert_eq!(
            AcquireCredentialsHandleA(
                std::ptr::null(),
                pkg.as_ptr(),
                SECPKG_CRED_INBOUND,
                std::ptr::null_mut(),
                srv_cfg.as_mut_ptr() as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
            ),
            SEC_E_OK
        );
        // Inbound-only credentials must be rejected by InitializeSecurityContextA (requires SECPKG_CRED_OUTBOUND).
        let target = b"test.example.com\0";
        let mut cli_ctx = SecHandle::default();
        let mut out_buf = SecBuffer {
            cb_buffer: 0,
            buffer_type: SECBUFFER_TOKEN,
            pv_buffer: std::ptr::null_mut(),
        };
        let mut out_desc = SecBufferDesc {
            ul_version: 0,
            c_buffers: 1,
            p_buffers: &mut out_buf,
        };
        assert_eq!(
            InitializeSecurityContextA(
                &mut cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
                target.as_ptr(),
                ISC_REQ_ALLOCATE_MEMORY | ISC_REQ_STREAM | ISC_REQ_CONFIDENTIALITY,
                0,
                0,
                std::ptr::null_mut(),
                0,
                &mut cli_ctx as *mut _ as *mut c_void,
                &mut out_desc as *mut _ as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            super::schannel::SEC_E_NO_CREDENTIALS,
            "InitializeSecurityContext must reject SECPKG_CRED_INBOUND-only credentials"
        );
        assert!(out_buf.pv_buffer.is_null() && out_buf.cb_buffer == 0);
        assert_eq!((cli_ctx.dw_lower, cli_ctx.dw_upper), (0, 0));

        FreeCredentialsHandle(&mut cred as *mut _ as *mut c_void);

        crypt32::CertFreeCertificateContext(server_cert);
    }
}

#[test]
fn sch_credentials_v5_honors_multiple_alpn_scoped_tls_parameters() {
    use super::schannel::{
        ASC_REQ_ALLOCATE_MEMORY, ASC_REQ_STREAM, ISC_REQ_MANUAL_CRED_VALIDATION,
        SECPKG_CRED_INBOUND, SEC_E_INTERNAL_ERROR, SP_PROT_TLS1_2_SERVER, SP_PROT_TLS1_3_SERVER,
    };

    fn build_alpn_secbuf(protos: &[&[u8]]) -> Vec<u8> {
        let mut proto_list = Vec::new();
        for p in protos {
            proto_list.push(p.len() as u8);
            proto_list.extend_from_slice(p);
        }
        let mut out = Vec::new();
        let lists_size = (6 + proto_list.len()) as u32;
        out.extend_from_slice(&lists_size.to_le_bytes());
        out.extend_from_slice(&2u32.to_le_bytes()); // SecApplicationProtocolNegotiationExt_ALPN
        out.extend_from_slice(&(proto_list.len() as u16).to_le_bytes());
        out.extend_from_slice(&proto_list);
        out
    }

    unsafe {
        let server_cert = crypt32::CertCreateCertificateContext(
            1,
            TEST_LEAF_DER.as_ptr(),
            TEST_LEAF_DER.len() as u32,
        );
        assert!(!server_cert.is_null());
        assert!(crypt32::attach_cert_private_key_pkcs8(
            server_cert,
            TEST_LEAF_KEY_PKCS8_DER.to_vec()
        ));
        let pa_cred: [*const c_void; 1] = [server_cert];
        let pkg = b"Microsoft Unified Security Protocol Provider\0";

        // Build two TLS_PARAMETERS entries (each 0x28 bytes):
        //   [0] wildcard (cAlpnIds=0): grbitDisabledProtocols = 0 (allows TLS 1.2 + TLS 1.3)
        //   [1] ALPN "h2" (cAlpnIds=1): grbitDisabledProtocols = SP_PROT_TLS1_2_SERVER (TLS 1.3 only!)
        let h2_w: Vec<u16> = "h2".encode_utf16().collect();
        let mut h2_ustr = [0u8; 0x10];
        std::ptr::write_unaligned(h2_ustr.as_mut_ptr() as *mut u16, (h2_w.len() * 2) as u16);
        std::ptr::write_unaligned(h2_ustr.as_mut_ptr().add(2) as *mut u16, (h2_w.len() * 2) as u16);
        std::ptr::write_unaligned(h2_ustr.as_mut_ptr().add(8) as *mut *const u16, h2_w.as_ptr());

        let mut tls_params = [0u8; 0x28 * 2];
        // Entry 1 @ +0x28: ALPN "h2" disables TLS 1.2 server.
        std::ptr::write_unaligned(tls_params.as_mut_ptr().add(0x28) as *mut u32, 1u32);
        std::ptr::write_unaligned(
            tls_params.as_mut_ptr().add(0x28 + 0x08) as *mut *const u8,
            h2_ustr.as_ptr(),
        );
        std::ptr::write_unaligned(
            tls_params.as_mut_ptr().add(0x28 + 0x10) as *mut u32,
            SP_PROT_TLS1_2_SERVER,
        );

        let mut srv_v5 = [0u8; 0x58];
        std::ptr::write_unaligned(srv_v5.as_mut_ptr() as *mut u32, SCH_CREDENTIALS_VERSION);
        std::ptr::write_unaligned(srv_v5.as_mut_ptr().add(0x08) as *mut u32, 1u32);
        std::ptr::write_unaligned(
            srv_v5.as_mut_ptr().add(0x10) as *mut *const *const c_void,
            pa_cred.as_ptr(),
        );
        std::ptr::write_unaligned(srv_v5.as_mut_ptr().add(0x38) as *mut u32, 2u32);
        std::ptr::write_unaligned(
            srv_v5.as_mut_ptr().add(0x40) as *mut *const u8,
            tls_params.as_ptr(),
        );

        let mut srv_cred = SecHandle::default();
        assert_eq!(
            AcquireCredentialsHandleA(
                std::ptr::null(),
                pkg.as_ptr(),
                SECPKG_CRED_INBOUND,
                std::ptr::null_mut(),
                srv_v5.as_mut_ptr() as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut srv_cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
            ),
            SEC_E_OK
        );

        let run_alpn_handshake = |srv_cred_arg: &mut SecHandle,
                                  cli_prot: u32,
                                  cli_alpns: &[&[u8]],
                                  srv_alpns: &[&[u8]],
                                  fragment_first: bool|
         -> Result<u32, i32> {
            let mut cli_cfg = [0u8; 0x50];
            std::ptr::write_unaligned(cli_cfg.as_mut_ptr() as *mut u32, SCHANNEL_CRED_VERSION);
            std::ptr::write_unaligned(cli_cfg.as_mut_ptr().add(0x38) as *mut u32, cli_prot);
            let mut cli_cred = SecHandle::default();
            let acq = AcquireCredentialsHandleA(
                std::ptr::null(),
                pkg.as_ptr(),
                SECPKG_CRED_OUTBOUND,
                std::ptr::null_mut(),
                cli_cfg.as_mut_ptr() as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut cli_cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
            );
            if acq != SEC_E_OK {
                return Err(acq);
            }
            let mut cli_alpn_buf = build_alpn_secbuf(cli_alpns);
            let mut srv_alpn_buf = build_alpn_secbuf(srv_alpns);
            let target = b"test.example.com\0";
            let mut c_ctx = SecHandle::default();
            let mut s_ctx = SecHandle::default();
            let mut to_srv = Vec::new();
            let mut to_cli = Vec::new();
            let mut first_cli = true;
            let mut first_srv = true;
            let mut cli_done = false;
            let mut srv_done = false;
            let mut outcome: Result<u32, i32> = Err(SEC_E_INTERNAL_ERROR);
            let mut did_frag = false;

            for _ in 0..10 {
                if !cli_done {
                    let mut in_bufs = if first_cli {
                        vec![SecBuffer {
                            cb_buffer: cli_alpn_buf.len() as u32,
                            buffer_type: SECBUFFER_APPLICATION_PROTOCOLS,
                            pv_buffer: cli_alpn_buf.as_mut_ptr() as *mut c_void,
                        }]
                    } else {
                        vec![SecBuffer {
                            cb_buffer: to_cli.len() as u32,
                            buffer_type: SECBUFFER_TOKEN,
                            pv_buffer: to_cli.as_mut_ptr() as *mut c_void,
                        }]
                    };
                    let mut in_desc = SecBufferDesc {
                        ul_version: 0,
                        c_buffers: in_bufs.len() as u32,
                        p_buffers: in_bufs.as_mut_ptr(),
                    };
                    let mut ob = SecBuffer {
                        cb_buffer: 0,
                        buffer_type: SECBUFFER_TOKEN,
                        pv_buffer: std::ptr::null_mut(),
                    };
                    let mut od = SecBufferDesc {
                        ul_version: 0,
                        c_buffers: 1,
                        p_buffers: &mut ob,
                    };
                    let st = InitializeSecurityContextA(
                        &mut cli_cred as *mut _ as *mut c_void,
                        if first_cli { std::ptr::null_mut() } else { &mut c_ctx as *mut _ as *mut c_void },
                        target.as_ptr(),
                        ISC_REQ_ALLOCATE_MEMORY | ISC_REQ_STREAM | ISC_REQ_MANUAL_CRED_VALIDATION,
                        0,
                        0,
                        &mut in_desc as *mut _ as *mut c_void,
                        0,
                        &mut c_ctx as *mut _ as *mut c_void,
                        &mut od as *mut _ as *mut c_void,
                        std::ptr::null_mut(),
                        std::ptr::null_mut(),
                    );
                    first_cli = false;
                    to_cli.clear();
                    if !ob.pv_buffer.is_null() && ob.cb_buffer > 0 {
                        to_srv.extend_from_slice(std::slice::from_raw_parts(
                            ob.pv_buffer as *const u8,
                            ob.cb_buffer as usize,
                        ));
                        FreeContextBuffer(ob.pv_buffer);
                    }
                    if st == SEC_E_OK {
                        cli_done = true;
                    } else if st != SEC_I_CONTINUE_NEEDED {
                        outcome = Err(st);
                        break;
                    }
                }
                if !srv_done && !to_srv.is_empty() {
                    let send_len = if fragment_first && !did_frag && to_srv.len() > 8 {
                        did_frag = true;
                        8
                    } else {
                        to_srv.len()
                    };
                    let mut chunk = to_srv[..send_len].to_vec();
                    let mut in_bufs = if first_srv {
                        vec![
                            SecBuffer {
                                cb_buffer: chunk.len() as u32,
                                buffer_type: SECBUFFER_TOKEN,
                                pv_buffer: chunk.as_mut_ptr() as *mut c_void,
                            },
                            SecBuffer {
                                cb_buffer: srv_alpn_buf.len() as u32,
                                buffer_type: SECBUFFER_APPLICATION_PROTOCOLS,
                                pv_buffer: srv_alpn_buf.as_mut_ptr() as *mut c_void,
                            },
                            SecBuffer {
                                cb_buffer: 0,
                                buffer_type: SECBUFFER_EMPTY,
                                pv_buffer: std::ptr::null_mut(),
                            },
                        ]
                    } else {
                        vec![
                            SecBuffer {
                                cb_buffer: chunk.len() as u32,
                                buffer_type: SECBUFFER_TOKEN,
                                pv_buffer: chunk.as_mut_ptr() as *mut c_void,
                            },
                            SecBuffer {
                                cb_buffer: 0,
                                buffer_type: SECBUFFER_EMPTY,
                                pv_buffer: std::ptr::null_mut(),
                            },
                        ]
                    };
                    let mut in_desc = SecBufferDesc {
                        ul_version: 0,
                        c_buffers: in_bufs.len() as u32,
                        p_buffers: in_bufs.as_mut_ptr(),
                    };
                    let mut ob = SecBuffer {
                        cb_buffer: 0,
                        buffer_type: SECBUFFER_TOKEN,
                        pv_buffer: std::ptr::null_mut(),
                    };
                    let mut od = SecBufferDesc {
                        ul_version: 0,
                        c_buffers: 1,
                        p_buffers: &mut ob,
                    };
                    let mut attr = 0u32;
                    let st = AcceptSecurityContext(
                        srv_cred_arg as *mut _ as *mut c_void,
                        if first_srv { std::ptr::null_mut() } else { &mut s_ctx as *mut _ as *mut c_void },
                        &mut in_desc as *mut _ as *mut c_void,
                        ASC_REQ_ALLOCATE_MEMORY | ASC_REQ_STREAM,
                        0,
                        &mut s_ctx as *mut _ as *mut c_void,
                        &mut od as *mut _ as *mut c_void,
                        &mut attr,
                        std::ptr::null_mut(),
                    );
                    if st == SEC_E_INCOMPLETE_MESSAGE {
                        first_srv = false;
                        continue;
                    }
                    first_srv = false;
                    to_srv.clear();
                    if !ob.pv_buffer.is_null() && ob.cb_buffer > 0 {
                        to_cli.extend_from_slice(std::slice::from_raw_parts(
                            ob.pv_buffer as *const u8,
                            ob.cb_buffer as usize,
                        ));
                        FreeContextBuffer(ob.pv_buffer);
                    }
                    if st == SEC_E_OK {
                        srv_done = true;
                    } else if st != SEC_I_CONTINUE_NEEDED {
                        outcome = Err(st);
                        break;
                    }
                }
                if cli_done && srv_done {
                    let mut ci: SecPkgContextConnectionInfo = std::mem::zeroed();
                    assert_eq!(
                        QueryContextAttributesA(
                            &mut s_ctx as *mut _ as *mut c_void,
                            SECPKG_ATTR_CONNECTION_INFO,
                            &mut ci as *mut _ as *mut c_void,
                        ),
                        SEC_E_OK
                    );
                    outcome = Ok(ci.dw_protocol);
                    break;
                }
            }
            if c_ctx.dw_upper != 0 {
                DeleteSecurityContext(&mut c_ctx as *mut _ as *mut c_void);
            }
            if s_ctx.dw_upper != 0 {
                DeleteSecurityContext(&mut s_ctx as *mut _ as *mut c_void);
            }
            FreeCredentialsHandle(&mut cli_cred as *mut _ as *mut c_void);
            outcome
        };

        // 1. TLS 1.2 client negotiating ALPN "h2" MUST be rejected because entry [1] disables TLS 1.2!
        let r_h2_tls12 = run_alpn_handshake(
            &mut srv_cred,
            SP_PROT_TLS1_2_CLIENT,
            &[b"h2"],
            &[b"h2", b"http/1.1"],
            false,
        );
        assert!(
            r_h2_tls12.is_err(),
            "TLS 1.2 client must be rejected on ALPN h2 governed by pTlsParameters[1], got {r_h2_tls12:?}"
        );

        // 2. TLS 1.3 client negotiating ALPN "h2" succeeds with TLS 1.3!
        let r_h2_tls13 = run_alpn_handshake(
            &mut srv_cred,
            SP_PROT_TLS1_3_CLIENT,
            &[b"h2"],
            &[b"h2", b"http/1.1"],
            false,
        );
        assert_eq!(r_h2_tls13, Ok(SP_PROT_TLS1_3_SERVER));

        // 3. TLS 1.2 client negotiating ALPN "http/1.1" matches entry [0] (wildcard) and succeeds!
        let r_h1_tls12 = run_alpn_handshake(
            &mut srv_cred,
            SP_PROT_TLS1_2_CLIENT,
            &[b"http/1.1"],
            &[b"h2", b"http/1.1"],
            false,
        );
        assert_eq!(r_h1_tls12, Ok(SP_PROT_TLS1_2_SERVER));

        // 4. Fragmented ClientHello on call 1 conservatively enforces entry [1] and still rejects TLS 1.2!
        let r_frag_tls12 = run_alpn_handshake(
            &mut srv_cred,
            SP_PROT_TLS1_2_CLIENT,
            &[b"h2"],
            &[b"h2", b"http/1.1"],
            true,
        );
        assert!(
            r_frag_tls12.is_err(),
            "fragmented ClientHello must not bypass pTlsParameters[1] TLS 1.2 disable, got {r_frag_tls12:?}"
        );

        FreeCredentialsHandle(&mut srv_cred as *mut _ as *mut c_void);

        // 5. Unconditional (cAlpnIds == 0) restriction disabling TLS 1.2 MUST still apply when
        //    an ALPN-specific ("h2") entry has grbitDisabledProtocols = 0 (must never re-enable TLS 1.2).
        let mut tls_params_global = [0u8; 0x28 * 2];
        // Entry 0 @ +0x00: cAlpnIds = 0, disables TLS 1.2 server unconditionally.
        std::ptr::write_unaligned(
            tls_params_global.as_mut_ptr().add(0x10) as *mut u32,
            SP_PROT_TLS1_2_SERVER,
        );
        // Entry 1 @ +0x28: ALPN "h2", grbitDisabledProtocols = 0.
        std::ptr::write_unaligned(tls_params_global.as_mut_ptr().add(0x28) as *mut u32, 1u32);
        std::ptr::write_unaligned(
            tls_params_global.as_mut_ptr().add(0x28 + 0x08) as *mut *const u8,
            h2_ustr.as_ptr(),
        );
        std::ptr::write_unaligned(
            srv_v5.as_mut_ptr().add(0x40) as *mut *const u8,
            tls_params_global.as_ptr(),
        );
        let mut srv_cred_global = SecHandle::default();
        assert_eq!(
            AcquireCredentialsHandleA(
                std::ptr::null(),
                pkg.as_ptr(),
                SECPKG_CRED_INBOUND,
                std::ptr::null_mut(),
                srv_v5.as_mut_ptr() as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut srv_cred_global as *mut _ as *mut c_void,
                std::ptr::null_mut(),
            ),
            SEC_E_OK
        );
        let r_global_h2_tls12 = run_alpn_handshake(
            &mut srv_cred_global,
            SP_PROT_TLS1_2_CLIENT,
            &[b"h2"],
            &[b"h2"],
            false,
        );
        assert!(
            r_global_h2_tls12.is_err(),
            "unconditional cAlpnIds==0 TLS 1.2 disable must still reject TLS 1.2 on matched ALPN h2, got {r_global_h2_tls12:?}"
        );
        let r_global_h2_tls13 = run_alpn_handshake(
            &mut srv_cred_global,
            SP_PROT_TLS1_3_CLIENT,
            &[b"h2"],
            &[b"h2"],
            false,
        );
        assert_eq!(r_global_h2_tls13, Ok(SP_PROT_TLS1_3_SERVER));

        FreeCredentialsHandle(&mut srv_cred_global as *mut _ as *mut c_void);

        // 6. Mandatory TLS_PARAMETERS with nonzero cDisabledCrypto must be rejected honestly
        //    instead of silently ignored, while TLS_PARAMS_OPTIONAL (1) skips the unsupported entry.
        let dummy_crypto_settings = [0u8; 0x30];
        let mut tls_param_crypto = [0u8; 0x28];
        std::ptr::write_unaligned(tls_param_crypto.as_mut_ptr().add(0x14) as *mut u32, 1u32); // cDisabledCrypto = 1
        std::ptr::write_unaligned(
            tls_param_crypto.as_mut_ptr().add(0x18) as *mut *const u8,
            dummy_crypto_settings.as_ptr(),
        );
        std::ptr::write_unaligned(srv_v5.as_mut_ptr().add(0x38) as *mut u32, 1u32);
        std::ptr::write_unaligned(
            srv_v5.as_mut_ptr().add(0x40) as *mut *const u8,
            tls_param_crypto.as_ptr(),
        );
        let mut bad_cred = SecHandle::default();
        assert_eq!(
            AcquireCredentialsHandleA(
                std::ptr::null(),
                pkg.as_ptr(),
                SECPKG_CRED_INBOUND,
                std::ptr::null_mut(),
                srv_v5.as_mut_ptr() as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut bad_cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
            ),
            super::schannel::SEC_E_ALGORITHM_MISMATCH,
            "mandatory TLS_PARAMETERS with nonzero cDisabledCrypto must fail rather than silently claim enforcement"
        );

        // Null pDisabledCrypto with nonzero cDisabledCrypto -> SEC_E_INTERNAL_ERROR.
        std::ptr::write_unaligned(
            tls_param_crypto.as_mut_ptr().add(0x18) as *mut *const u8,
            std::ptr::null(),
        );
        assert_eq!(
            AcquireCredentialsHandleA(
                std::ptr::null(),
                pkg.as_ptr(),
                SECPKG_CRED_INBOUND,
                std::ptr::null_mut(),
                srv_v5.as_mut_ptr() as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut bad_cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
            ),
            SEC_E_INTERNAL_ERROR
        );

        // With TLS_PARAMS_OPTIONAL (dwFlags = 1) and valid pDisabledCrypto, the optional entry is skipped.
        std::ptr::write_unaligned(
            tls_param_crypto.as_mut_ptr().add(0x18) as *mut *const u8,
            dummy_crypto_settings.as_ptr(),
        );
        std::ptr::write_unaligned(tls_param_crypto.as_mut_ptr().add(0x20) as *mut u32, 1u32); // TLS_PARAMS_OPTIONAL
        let mut opt_cred = SecHandle::default();
        assert_eq!(
            AcquireCredentialsHandleA(
                std::ptr::null(),
                pkg.as_ptr(),
                SECPKG_CRED_INBOUND,
                std::ptr::null_mut(),
                srv_v5.as_mut_ptr() as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut opt_cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
            ),
            SEC_E_OK
        );
        FreeCredentialsHandle(&mut opt_cred as *mut _ as *mut c_void);

        crypt32::CertFreeCertificateContext(server_cert);
    }
}

#[test]
fn schannel_tls13_preserves_trailing_app_data_across_buffer_too_small() {
    use super::schannel::{
        ASC_REQ_CONFIDENTIALITY, ASC_REQ_STREAM, ISC_REQ_MANUAL_CRED_VALIDATION,
        SECPKG_CRED_INBOUND, SEC_E_BUFFER_TOO_SMALL, SP_PROT_TLS1_3_SERVER,
    };

    unsafe {
        let server_cert = crypt32::CertCreateCertificateContext(
            1,
            TEST_LEAF_DER.as_ptr(),
            TEST_LEAF_DER.len() as u32,
        );
        assert!(!server_cert.is_null());
        assert!(crypt32::attach_cert_private_key_pkcs8(
            server_cert,
            TEST_LEAF_KEY_PKCS8_DER.to_vec()
        ));
        let pa_cred = [server_cert as *const c_void];
        let pkg = b"Schannel\0";

        let mut srv_cfg = [0u8; 0x50];
        std::ptr::write_unaligned(srv_cfg.as_mut_ptr() as *mut u32, SCHANNEL_CRED_VERSION);
        std::ptr::write_unaligned(srv_cfg.as_mut_ptr().add(0x04) as *mut u32, 1u32);
        std::ptr::write_unaligned(
            srv_cfg.as_mut_ptr().add(0x08) as *mut *const *const c_void,
            pa_cred.as_ptr(),
        );
        std::ptr::write_unaligned(
            srv_cfg.as_mut_ptr().add(0x38) as *mut u32,
            SP_PROT_TLS1_3_SERVER,
        );
        let mut srv_cred = SecHandle::default();
        assert_eq!(
            AcquireCredentialsHandleA(
                std::ptr::null(),
                pkg.as_ptr(),
                SECPKG_CRED_INBOUND,
                std::ptr::null_mut(),
                srv_cfg.as_mut_ptr() as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut srv_cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
            ),
            SEC_E_OK
        );

        let mut cli_cfg = [0u8; 0x50];
        std::ptr::write_unaligned(cli_cfg.as_mut_ptr() as *mut u32, SCHANNEL_CRED_VERSION);
        std::ptr::write_unaligned(
            cli_cfg.as_mut_ptr().add(0x38) as *mut u32,
            SP_PROT_TLS1_3_CLIENT,
        );
        let mut cli_cred = SecHandle::default();
        assert_eq!(
            AcquireCredentialsHandleA(
                std::ptr::null(),
                pkg.as_ptr(),
                SECPKG_CRED_OUTBOUND,
                std::ptr::null_mut(),
                cli_cfg.as_mut_ptr() as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
                &mut cli_cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
            ),
            SEC_E_OK
        );

        let target = b"test.example.com\0";
        let cli_req = ISC_REQ_ALLOCATE_MEMORY
            | ISC_REQ_STREAM
            | ISC_REQ_CONFIDENTIALITY
            | ISC_REQ_MANUAL_CRED_VALIDATION;
        let srv_req = ASC_REQ_STREAM | ASC_REQ_CONFIDENTIALITY; // caller-managed output buffer
        let mut cli_ctx = SecHandle::default();
        let mut srv_ctx = SecHandle::default();

        // 1. Client -> ClientHello
        let mut ob0 = SecBuffer {
            cb_buffer: 0,
            buffer_type: SECBUFFER_TOKEN,
            pv_buffer: std::ptr::null_mut(),
        };
        let mut od0 = SecBufferDesc {
            ul_version: 0,
            c_buffers: 1,
            p_buffers: &mut ob0,
        };
        assert_eq!(
            InitializeSecurityContextA(
                &mut cli_cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
                target.as_ptr(),
                cli_req,
                0,
                0,
                std::ptr::null_mut(),
                0,
                &mut cli_ctx as *mut _ as *mut c_void,
                &mut od0 as *mut _ as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            SEC_I_CONTINUE_NEEDED
        );
        let mut ch = std::slice::from_raw_parts(ob0.pv_buffer as *const u8, ob0.cb_buffer as usize)
            .to_vec();
        FreeContextBuffer(ob0.pv_buffer);

        // 2. Server -> ServerHello + EncryptedExtensions + Cert + CertVerify + Finished
        let mut s_out1 = vec![0u8; 8192];
        let mut in1 = [
            SecBuffer {
                cb_buffer: ch.len() as u32,
                buffer_type: SECBUFFER_TOKEN,
                pv_buffer: ch.as_mut_ptr() as *mut c_void,
            },
            SecBuffer {
                cb_buffer: 0,
                buffer_type: SECBUFFER_EMPTY,
                pv_buffer: std::ptr::null_mut(),
            },
        ];
        let mut ind1 = SecBufferDesc {
            ul_version: 0,
            c_buffers: 2,
            p_buffers: in1.as_mut_ptr(),
        };
        let mut ob1 = SecBuffer {
            cb_buffer: s_out1.len() as u32,
            buffer_type: SECBUFFER_TOKEN,
            pv_buffer: s_out1.as_mut_ptr() as *mut c_void,
        };
        let mut od1 = SecBufferDesc {
            ul_version: 0,
            c_buffers: 1,
            p_buffers: &mut ob1,
        };
        let mut attr = 0u32;
        assert_eq!(
            AcceptSecurityContext(
                &mut srv_cred as *mut _ as *mut c_void,
                std::ptr::null_mut(),
                &mut ind1 as *mut _ as *mut c_void,
                srv_req,
                0,
                &mut srv_ctx as *mut _ as *mut c_void,
                &mut od1 as *mut _ as *mut c_void,
                &mut attr,
                std::ptr::null_mut(),
            ),
            SEC_I_CONTINUE_NEEDED
        );
        let mut s_flight1 = s_out1[..ob1.cb_buffer as usize].to_vec();

        // 3. Client processes server flight -> completes handshake + emits ClientFinished.
        let mut cin2 = [
            SecBuffer {
                cb_buffer: s_flight1.len() as u32,
                buffer_type: SECBUFFER_TOKEN,
                pv_buffer: s_flight1.as_mut_ptr() as *mut c_void,
            },
            SecBuffer {
                cb_buffer: 0,
                buffer_type: SECBUFFER_EMPTY,
                pv_buffer: std::ptr::null_mut(),
            },
        ];
        let mut cind2 = SecBufferDesc {
            ul_version: 0,
            c_buffers: 2,
            p_buffers: cin2.as_mut_ptr(),
        };
        let mut cob2 = SecBuffer {
            cb_buffer: 0,
            buffer_type: SECBUFFER_TOKEN,
            pv_buffer: std::ptr::null_mut(),
        };
        let mut cod2 = SecBufferDesc {
            ul_version: 0,
            c_buffers: 1,
            p_buffers: &mut cob2,
        };
        assert_eq!(
            InitializeSecurityContextA(
                &mut cli_cred as *mut _ as *mut c_void,
                &mut cli_ctx as *mut _ as *mut c_void,
                target.as_ptr(),
                cli_req,
                0,
                0,
                &mut cind2 as *mut _ as *mut c_void,
                0,
                &mut cli_ctx as *mut _ as *mut c_void,
                &mut cod2 as *mut _ as *mut c_void,
                std::ptr::null_mut(),
                std::ptr::null_mut(),
            ),
            SEC_E_OK
        );
        let c_finished =
            std::slice::from_raw_parts(cob2.pv_buffer as *const u8, cob2.cb_buffer as usize)
                .to_vec();
        FreeContextBuffer(cob2.pv_buffer);

        // 4. Client immediately encrypts its first application-data record and coalesces it
        //    with ClientFinished into a single TCP buffer!
        let plaintext = b"TLS 1.3 app data coalesced with Finished";
        let mut wire =
            vec![0u8; STREAM_HEADER_SIZE as usize + plaintext.len() + STREAM_TRAILER_SIZE as usize];
        wire[STREAM_HEADER_SIZE as usize..STREAM_HEADER_SIZE as usize + plaintext.len()]
            .copy_from_slice(plaintext);
        let mut ebufs = [
            SecBuffer {
                cb_buffer: STREAM_HEADER_SIZE,
                buffer_type: SECBUFFER_STREAM_HEADER,
                pv_buffer: wire.as_mut_ptr() as *mut c_void,
            },
            SecBuffer {
                cb_buffer: plaintext.len() as u32,
                buffer_type: SECBUFFER_DATA,
                pv_buffer: wire.as_mut_ptr().add(STREAM_HEADER_SIZE as usize) as *mut c_void,
            },
            SecBuffer {
                cb_buffer: STREAM_TRAILER_SIZE,
                buffer_type: SECBUFFER_STREAM_TRAILER,
                pv_buffer: wire
                    .as_mut_ptr()
                    .add(STREAM_HEADER_SIZE as usize + plaintext.len())
                    as *mut c_void,
            },
            SecBuffer {
                cb_buffer: 0,
                buffer_type: SECBUFFER_EMPTY,
                pv_buffer: std::ptr::null_mut(),
            },
        ];
        let mut edesc = SecBufferDesc {
            ul_version: 0,
            c_buffers: 4,
            p_buffers: ebufs.as_mut_ptr(),
        };
        assert_eq!(
            EncryptMessage(&mut cli_ctx as *mut _ as *mut c_void, 0, &mut edesc as *mut _ as *mut c_void, 0),
            SEC_E_OK
        );
        let app_rec_len = (ebufs[0].cb_buffer + ebufs[1].cb_buffer + ebufs[2].cb_buffer) as usize;
        let mut combined = c_finished.clone();
        combined.extend_from_slice(&wire[..app_rec_len]);

        // 5. Server passes `[ClientFinished || AppData]` with a tiny 8-byte output buffer ->
        //    AcceptSecurityContext MUST return SEC_E_BUFFER_TOO_SMALL (NewSessionTicket flight
        //    doesn't fit) while remembering `consumed = c_finished.len()`.
        let mut tiny_out = [0u8; 8];
        let mut sin_small = [
            SecBuffer {
                cb_buffer: combined.len() as u32,
                buffer_type: SECBUFFER_TOKEN,
                pv_buffer: combined.as_mut_ptr() as *mut c_void,
            },
            SecBuffer {
                cb_buffer: 0,
                buffer_type: SECBUFFER_EMPTY,
                pv_buffer: std::ptr::null_mut(),
            },
        ];
        let mut sind_small = SecBufferDesc {
            ul_version: 0,
            c_buffers: 2,
            p_buffers: sin_small.as_mut_ptr(),
        };
        let mut sob_small = SecBuffer {
            cb_buffer: tiny_out.len() as u32,
            buffer_type: SECBUFFER_TOKEN,
            pv_buffer: tiny_out.as_mut_ptr() as *mut c_void,
        };
        let mut sod_small = SecBufferDesc {
            ul_version: 0,
            c_buffers: 1,
            p_buffers: &mut sob_small,
        };
        assert_eq!(
            AcceptSecurityContext(
                &mut srv_cred as *mut _ as *mut c_void,
                &mut srv_ctx as *mut _ as *mut c_void,
                &mut sind_small as *mut _ as *mut c_void,
                srv_req,
                0,
                &mut srv_ctx as *mut _ as *mut c_void,
                &mut sod_small as *mut _ as *mut c_void,
                &mut attr,
                std::ptr::null_mut(),
            ),
            SEC_E_BUFFER_TOO_SMALL
        );

        // 6. Server retries with the same un-advanced input buffer and a full output buffer ->
        //    MUST succeed (SEC_E_OK), emit the buffered NewSessionTicket flight, AND report
        //    SECBUFFER_EXTRA for the trailing encrypted application-data record!
        let mut big_out = vec![0u8; 8192];
        let mut sin_retry = [
            SecBuffer {
                cb_buffer: combined.len() as u32,
                buffer_type: SECBUFFER_TOKEN,
                pv_buffer: combined.as_mut_ptr() as *mut c_void,
            },
            SecBuffer {
                cb_buffer: 0,
                buffer_type: SECBUFFER_EMPTY,
                pv_buffer: std::ptr::null_mut(),
            },
        ];
        let mut sind_retry = SecBufferDesc {
            ul_version: 0,
            c_buffers: 2,
            p_buffers: sin_retry.as_mut_ptr(),
        };
        let mut sob_retry = SecBuffer {
            cb_buffer: big_out.len() as u32,
            buffer_type: SECBUFFER_TOKEN,
            pv_buffer: big_out.as_mut_ptr() as *mut c_void,
        };
        let mut sod_retry = SecBufferDesc {
            ul_version: 0,
            c_buffers: 1,
            p_buffers: &mut sob_retry,
        };
        assert_eq!(
            AcceptSecurityContext(
                &mut srv_cred as *mut _ as *mut c_void,
                &mut srv_ctx as *mut _ as *mut c_void,
                &mut sind_retry as *mut _ as *mut c_void,
                srv_req,
                0,
                &mut srv_ctx as *mut _ as *mut c_void,
                &mut sod_retry as *mut _ as *mut c_void,
                &mut attr,
                std::ptr::null_mut(),
            ),
            SEC_E_OK
        );
        assert!(sob_retry.cb_buffer > 0, "buffered TLS 1.3 NewSessionTicket flight must be flushed");
        assert_eq!(
            sin_retry[1].buffer_type, SECBUFFER_EXTRA,
            "unconsumed trailing app data must be reported as SECBUFFER_EXTRA on retry"
        );
        assert_eq!(sin_retry[1].cb_buffer as usize, app_rec_len);

        // 7. Decrypt the SECBUFFER_EXTRA slice on the server and verify exact plaintext recovery!
        let extra_off = combined.len() - sin_retry[1].cb_buffer as usize;
        let mut dec_buf = combined[extra_off..].to_vec();
        let mut dbufs = [
            SecBuffer {
                cb_buffer: dec_buf.len() as u32,
                buffer_type: SECBUFFER_DATA,
                pv_buffer: dec_buf.as_mut_ptr() as *mut c_void,
            },
            SecBuffer {
                cb_buffer: 0,
                buffer_type: SECBUFFER_EMPTY,
                pv_buffer: std::ptr::null_mut(),
            },
            SecBuffer {
                cb_buffer: 0,
                buffer_type: SECBUFFER_EMPTY,
                pv_buffer: std::ptr::null_mut(),
            },
            SecBuffer {
                cb_buffer: 0,
                buffer_type: SECBUFFER_EMPTY,
                pv_buffer: std::ptr::null_mut(),
            },
        ];
        let mut ddesc = SecBufferDesc {
            ul_version: 0,
            c_buffers: 4,
            p_buffers: dbufs.as_mut_ptr(),
        };
        assert_eq!(
            DecryptMessage(&mut srv_ctx as *mut _ as *mut c_void, &mut ddesc as *mut _ as *mut c_void, 0, std::ptr::null_mut()),
            SEC_E_OK
        );
        let recovered =
            std::slice::from_raw_parts(dbufs[1].pv_buffer as *const u8, dbufs[1].cb_buffer as usize);
        assert_eq!(recovered, plaintext);

        DeleteSecurityContext(&mut cli_ctx as *mut _ as *mut c_void);
        DeleteSecurityContext(&mut srv_ctx as *mut _ as *mut c_void);
        FreeCredentialsHandle(&mut cli_cred as *mut _ as *mut c_void);
        FreeCredentialsHandle(&mut srv_cred as *mut _ as *mut c_void);
        crypt32::CertFreeCertificateContext(server_cert);
    }
}

// Package discovery and local name checks based on Wine 12.0-rc2
// dlls/secur32/tests/secur32.c, Copyright 2006 Robert Reif (LGPL-2.1-or-later).
#[test]
fn local_sspi_exports_match_the_function_table_and_legacy_aliases() {
    type Enumerate = unsafe extern "win64" fn(*mut u32, *mut *mut c_void) -> i32;
    type Seal = unsafe extern "win64" fn(*mut c_void, u32, *mut c_void, u32) -> i32;
    type Unseal = unsafe extern "win64" fn(*mut c_void, *mut c_void, u32, *mut u32) -> i32;
    type UserA = unsafe extern "win64" fn(u32, *mut u8, *mut u32) -> u8;
    type UserW = unsafe extern "win64" fn(u32, *mut u16, *mut u32) -> u8;
    let seal: Seal = EncryptMessage;
    let unseal: Unseal = DecryptMessage;
    let enum_a: Enumerate = EnumerateSecurityPackagesA;
    let enum_w: Enumerate = EnumerateSecurityPackagesW;
    let user_a: UserA = GetUserNameExA;
    let user_w: UserW = GetUserNameExW;
    for dll in ["secur32.dll", "sspicli.dll", "security.dll"] {
        for (name, func) in [
            ("EnumerateSecurityPackagesA", enum_a as *const ()),
            ("EnumerateSecurityPackagesW", enum_w as *const ()),
            ("SealMessage", seal as *const ()),
            ("UnsealMessage", unseal as *const ()),
        ] {
            assert_eq!(crate::lookup(dll, name), Some(func), "{dll}!{name}");
        }
    }
    for dll in ["secur32.dll", "sspicli.dll"] {
        assert_eq!(
            crate::lookup(dll, "GetUserNameExA"),
            Some(user_a as *const ())
        );
        assert_eq!(
            crate::lookup(dll, "GetUserNameExW"),
            Some(user_w as *const ())
        );
    }
    unsafe {
        for (p, enumerate) in [
            (InitSecurityInterfaceA(), enum_a),
            (InitSecurityInterfaceW(), enum_w),
        ] {
            let table = &*p.cast::<SecurityFunctionTable>();
            assert_eq!(table.slots[0], enumerate as usize);
            assert_eq!(table.slots[24], seal as usize);
            assert_eq!(table.slots[25], unseal as usize);
        }
    }
}

#[test]
fn sspi_local_free_releases_local_storage() {
    use crate::kernel32::memory::{LocalAlloc, LocalFlags, LocalSize};
    let release: unsafe extern "win64" fn(*mut c_void) = SspiLocalFree;
    for dll in ["secur32.dll", "sspicli.dll"] {
        assert_eq!(
            crate::lookup(dll, "SspiLocalFree"),
            Some(release as *const ())
        );
    }
    unsafe {
        // A movable handle stays addressable after freeing its data, so the
        // handle table can prove release without reading freed storage.
        let handle = LocalAlloc(2, 24);
        assert!(!handle.is_null());
        assert_eq!(LocalSize(handle), 24);
        release(handle);
        assert_eq!(LocalFlags(handle), 0x8000); // LMEM_INVALID_HANDLE
        assert_eq!(
            crate::teb::last_error(),
            crate::types::err::ERROR_INVALID_HANDLE
        );
        crate::teb::set_last_error(0x1234);
        release(std::ptr::null_mut());
        assert_eq!(crate::teb::last_error(), 0x1234);
    }
}

#[test]
fn packages_are_queryable_independent_snapshots_with_unaligned_outputs() {
    use std::ptr::null_mut;
    unsafe {
        for wide in [false, true] {
            let enumerate = if wide {
                EnumerateSecurityPackagesW
            } else {
                EnumerateSecurityPackagesA
            };
            let mut outputs = [0xabu8; 15];
            let count = outputs.as_mut_ptr().add(1).cast::<u32>();
            let out = outputs.as_mut_ptr().add(6).cast::<*mut c_void>();
            assert_eq!(enumerate(count, null_mut()), schannel::SEC_E_INVALID_TOKEN);
            assert_eq!(enumerate(null_mut(), out), schannel::SEC_E_INVALID_TOKEN);
            assert_eq!(outputs, [0xab; 15]);
            assert_eq!(enumerate(count, out), SEC_E_OK);
            assert_eq!(count.read_unaligned(), 2);
            assert_eq!([outputs[0], outputs[5], outputs[14]], [0xab; 3]);
            let list = out.read_unaligned();
            let unified = "Microsoft Unified Security Protocol Provider";
            let expected = [
                (unified, unified),
                ("Schannel", "Schannel Security Package"),
            ];
            for (index, (name, comment)) in expected.into_iter().enumerate() {
                let check = |base: *mut c_void, records: usize, i: usize| {
                    let record = base.cast::<u8>().add(i * 32);
                    assert_eq!(record.cast::<u32>().read_unaligned(), 0x0001_07b3);
                    assert_eq!(record.add(4).cast::<u16>().read_unaligned(), 1);
                    assert_eq!(record.add(6).cast::<u16>().read_unaligned(), 14);
                    assert_eq!(record.add(8).cast::<u32>().read_unaligned(), 16384);
                    let bytes = crate::heap::size(base).unwrap();
                    for (offset, text) in [(16, name), (24, comment)] {
                        let p = record.add(offset).cast::<*mut u8>().read_unaligned();
                        let len = (text.len() + 1) * if wide { 2 } else { 1 };
                        assert!(p as usize >= base as usize + records * 32);
                        assert!(p as usize + len <= base as usize + bytes);
                        let actual = if wide {
                            crate::strings::from_wide(p.cast())
                        } else {
                            crate::strings::from_ansi(p)
                        };
                        assert_eq!(actual, text);
                    }
                };
                check(list, 2, index);
                let mut input = vec![0xff];
                for c in name.to_ascii_lowercase().bytes().chain([0]) {
                    input.push(c);
                    if wide {
                        input.push(0);
                    }
                }
                let address = input.as_ptr().add(1);
                let status = if wide {
                    QuerySecurityPackageInfoW(address.cast(), out)
                } else {
                    QuerySecurityPackageInfoA(address, out)
                };
                assert_eq!(status, SEC_E_OK);
                let one = out.read_unaligned();
                assert_ne!(list, one);
                check(one, 1, 0);
                // Overwriting the returned strings must not alter the provider.
                one.cast::<u8>()
                    .add(16)
                    .cast::<*mut u8>()
                    .read_unaligned()
                    .write(0);
                check(list, 2, index);
                assert_eq!(FreeContextBuffer(one), SEC_E_OK);
            }
            out.write_unaligned(list);
            assert_eq!(
                QuerySecurityPackageInfoA(b"missing\0".as_ptr(), out),
                SEC_E_SECPKG_NOT_FOUND
            );
            assert_eq!(
                QuerySecurityPackageInfoW(std::ptr::null(), out),
                SEC_E_SECPKG_NOT_FOUND
            );
            assert_eq!(out.read_unaligned(), list);
            assert_eq!(FreeContextBuffer(list), SEC_E_OK);
        }
    }
}

#[test]
fn sam_names_report_lengths_in_ansi_bytes_or_wide_units_without_truncating() {
    use crate::types::err::{ERROR_INVALID_PARAMETER, ERROR_MORE_DATA};
    use std::ptr::null_mut;
    unsafe {
        let mut lengths = [0x77u8; 6];
        let size = lengths.as_mut_ptr().add(1).cast::<u32>();
        assert_eq!(GetUserNameExW(2, null_mut(), null_mut()), 0);
        assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
        assert_eq!(GetUserNameExA(4, null_mut(), size), 0);
        assert_eq!(crate::teb::last_error(), ERROR_INVALID_PARAMETER);
        assert_eq!(GetUserNameExW(8, null_mut(), size), 0);
        assert_eq!(crate::teb::last_error(), ERROR_NONE_MAPPED);
        assert_eq!(lengths, [0x77; 6]);
        let expected = r"NODE\Guest 🦀";
        for wide in [false, true] {
            let count = if wide {
                expected.encode_utf16().count()
            } else {
                expected.len()
            };
            let mut storage = [0xccu8; 64];
            let buf = storage.as_mut_ptr().add(1);
            size.write_unaligned(0);
            assert_eq!(
                write_sam_name("NODE", "Guest 🦀", null_mut(), size, wide),
                0
            );
            assert_eq!(crate::teb::last_error(), ERROR_MORE_DATA);
            assert_eq!(size.read_unaligned(), count as u32 + 1);
            size.write_unaligned(count as u32);
            assert_eq!(write_sam_name("NODE", "Guest 🦀", buf, size, wide), 0);
            assert_eq!(crate::teb::last_error(), ERROR_MORE_DATA);
            assert_eq!(storage, [0xcc; 64]);
            crate::teb::set_last_error(0x1234);
            assert_eq!(write_sam_name("NODE", "Guest 🦀", buf, size, wide), 1);
            assert_eq!(crate::teb::last_error(), 0x1234);
            assert_eq!(size.read_unaligned(), count as u32);
            assert_eq!([lengths[0], lengths[5]], [0x77; 2]);
            let value = if wide {
                crate::strings::from_wide(buf.cast())
            } else {
                crate::strings::from_ansi(buf)
            };
            assert_eq!(value, expected);
            assert_eq!(storage[0], 0xcc);
            assert_eq!(storage[1 + (count + 1) * if wide { 2 } else { 1 }], 0xcc);
        }
    }
}
