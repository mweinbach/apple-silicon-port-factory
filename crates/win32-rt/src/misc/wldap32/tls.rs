//! Explicit WinLDAP StartTLS and StopTLS. ABI reference Wine 12.0-rc2
//! dlls/wldap32/init.c, Copyright 2005 Hans Leidekker. LGPL-2.1-or-later.
//! See LICENSE-LGPL-2.1. Follow the Windows SDK ldap_start_tls_s and
//! ldap_stop_tls_s contracts for server refusal, referrals and shutdown.
//!
//! RFC 4511 §4.14 and RFC 4513 §3.1. Never reconnect in plaintext after
//! losing an upgraded stream or failing a TLS transition. Only authenticated
//! closure requested explicitly by ldap_stop_tls_s permits that transition.

use super::*;
use crate::net_tls::{build_tls_config, TlsVerifyPolicy};
use extended::START_TLS_OID;
use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection};
use std::sync::Arc;
use std::time::Instant;

const LDAP_OTHER: u32 = 0x50;

// The TLS handshake may involve multiple socket operations. Apply a single
// deadline and recheck the offline guard on each underlying read and write.
struct TimedSocket<'a> {
    tcp: &'a mut TcpStream,
    deadline: Instant,
    stopping: bool,
}

impl TimedSocket<'_> {
    fn time_left(&self) -> io::Result<Duration> {
        if is_offline() {
            return Err(io::ErrorKind::NotConnected.into());
        }
        let left = self.deadline.saturating_duration_since(Instant::now());
        if left.is_zero() {
            return Err(io::ErrorKind::TimedOut.into());
        }
        Ok(left)
    }
}

impl Read for TimedSocket<'_> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.tcp.set_read_timeout(Some(self.time_left()?))?;
        // On removal, do not let rustls read ahead into a plaintext LDAP
        // notification following the authenticated close_notify alert.
        let width = if self.stopping {
            buf.len().min(1)
        } else {
            buf.len()
        };
        self.tcp.read(&mut buf[..width])
    }
}

impl Write for TimedSocket<'_> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.tcp.set_write_timeout(Some(self.time_left()?))?;
        self.tcp.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.tcp.flush()
    }
}

fn strict_config() -> Arc<ClientConfig> {
    build_tls_config(TlsVerifyPolicy::strict(), &[])
}

impl LdapSession {
    pub(super) fn tls_active(&self) -> bool {
        self.stream.as_ref().is_some_and(LdapStream::is_tls)
    }

    fn upgrade(&mut self, mut connection: ClientConnection, deadline: Instant) -> Result<(), u32> {
        if !self.input.is_empty() || !self.received.is_empty() {
            return Err(LDAP_PROTOCOL_ERROR);
        }
        let Some(LdapStream::Plain(mut tcp)) = self.stream.take() else {
            return Err(LDAP_SERVER_DOWN);
        };
        let mut socket = TimedSocket {
            tcp: &mut tcp,
            deadline,
            stopping: false,
        };
        connection.complete_io(&mut socket).map_err(|e| {
            if e.kind() == io::ErrorKind::InvalidData {
                LDAP_CONNECT_ERROR
            } else {
                map_io_err(&e)
            }
        })?;
        if connection.is_handshaking()
            || connection.wants_write()
            || connection
                .process_new_packets()
                .map_err(|_| LDAP_CONNECT_ERROR)?
                .peer_has_closed()
        {
            return Err(LDAP_CONNECT_ERROR);
        }
        self.stream = Some(LdapStream::tls(connection, tcp));
        Ok(())
    }

    fn finish_tls(&mut self) -> Result<(), u32> {
        let deadline = Instant::now() + self.io_timeout;
        for id in self.pending.keys().copied().collect::<Vec<_>>() {
            self.abandon(id)?;
        }
        let Some(LdapStream::Tls(tls)) = self.stream.take() else {
            return Err(LDAP_SERVER_DOWN);
        };
        let (mut conn, mut tcp) = tls.into_parts();
        let mut socket = TimedSocket {
            tcp: &mut tcp,
            deadline,
            stopping: true,
        };
        conn.send_close_notify();
        let mut stream = rustls::Stream::new(&mut conn, &mut socket);
        stream.flush().map_err(|e| map_io_err(&e))?;
        // Discard late application bytes from the abandoned operations.
        // TCP EOF alone is never consent to resume unencrypted LDAP.
        let mut buf = [0u8; 4096];
        while stream.read(&mut buf).map_err(|e| map_io_err(&e))? != 0 {}
        if !conn
            .process_new_packets()
            .map_err(|_| LDAP_CONNECT_ERROR)?
            .peer_has_closed()
        {
            return Err(LDAP_CONNECT_ERROR);
        }
        self.input.clear();
        self.received.clear();
        self.queued_bytes = 0;
        self.stream = Some(LdapStream::plain(tcp));
        self.tls_required = false;
        Ok(())
    }
}

unsafe fn start<T: Copy>(
    ld: usize,
    server_return: *mut u32,
    result: *mut usize,
    server: *const *mut LdapControl<T>,
    client: *const *mut LdapControl<T>,
    config: fn() -> Arc<ClientConfig>,
) -> u32 {
    if ld == 0 {
        crate::teb::set_last_error(LDAP_PARAM_ERROR);
        return u32::MAX;
    }
    exclusive_status(ld, |state| {
        results::check_slots(&[results::slot(server_return), results::slot(result)])?;
        if state.transport == Transport::Secure
            || state.tls_active()
            || state.bind != BindPhase::Idle
            || !state.pending.is_empty()
            || !state.input.is_empty()
            || !state.received.is_empty()
        {
            return Err(LDAP_UNWILLING_TO_PERFORM);
        }
        if state.protocol_version < 3 {
            return Err(LDAP_NOT_SUPPORTED);
        }
        let controls = operation_controls(server, client)?;
        state.check_transport()?;
        let name = ServerName::try_from(state.host.clone()).map_err(|_| LDAP_PARAM_ERROR)?;
        let connection = ClientConnection::new(config(), name).map_err(|_| LDAP_LOCAL_ERROR)?;
        let timeout = state.io_timeout.min(Duration::from_secs(30));
        let deadline = Instant::now() + timeout;
        let body = ber_tlv(0x80, START_TLS_OID.as_bytes());
        let reply = state.sync(
            ld,
            TAG_EXTENDED_REQUEST,
            &body,
            controls.as_deref(),
            Some(timeout),
        );

        // Once the request has been attempted, service no ordinary requests
        // without an established TLS layer, even if the peer goes away.
        state.tls_required = true;
        let outcome = (|| {
            let message = reply?;
            let response = message.result.as_ref().ok_or(LDAP_DECODING_ERROR)?;
            if response
                .oid
                .as_deref()
                .is_some_and(|oid| oid != START_TLS_OID)
                || response.data.is_some()
            {
                return Err(LDAP_PROTOCOL_ERROR);
            }
            let code = response.code;
            let referral = if code == LDAP_SUCCESS {
                state.upgrade(connection, deadline)?;
                0
            } else if !result.is_null() && !response.referrals.is_empty() {
                let handle = save_message(message);
                if handle == 0 {
                    return Err(LDAP_NO_MEMORY);
                }
                handle
            } else {
                0
            };
            if !server_return.is_null() {
                server_return.write_unaligned(code);
            }
            if !result.is_null() {
                result.write_unaligned(referral);
            }
            if code == LDAP_SUCCESS {
                Ok(LDAP_SUCCESS)
            } else {
                Err(LDAP_OTHER)
            }
        })();
        if outcome.is_err() {
            state.reset_connection();
        }
        outcome
    })
}

pub unsafe extern "win64" fn ldap_start_tls_sA(
    ld: usize,
    server_return: *mut u32,
    result: *mut usize,
    server: *const *mut LdapControl<u8>,
    client: *const *mut LdapControl<u8>,
) -> u32 {
    start(ld, server_return, result, server, client, strict_config)
}

pub unsafe extern "win64" fn ldap_start_tls_sW(
    ld: usize,
    server_return: *mut u32,
    result: *mut usize,
    server: *const *mut LdapControl<u16>,
    client: *const *mut LdapControl<u16>,
) -> u32 {
    start(ld, server_return, result, server, client, strict_config)
}

pub unsafe extern "win64" fn ldap_stop_tls_s(ld: usize) -> BOOLEAN {
    let status = exclusive_status(ld, |state| {
        if !state.tls_active() || state.bind != BindPhase::Idle {
            return Err(LDAP_UNWILLING_TO_PERFORM);
        }
        state.check_transport()?;
        if let Err(code) = state.finish_tls() {
            state.reset_connection();
            return Err(code);
        }
        Ok(LDAP_SUCCESS)
    });
    u8::from(status == LDAP_SUCCESS)
}

#[cfg(test)]
mod tests {
    use super::super::tests::{loopback, read_request, respond};
    use super::*;
    use crate::misc::secur32::tests::{TEST_CA_DER, TEST_LEAF_DER, TEST_LEAF_KEY_PKCS8_DER};
    use rustls::pki_types::{CertificateDer, PrivateKeyDer};
    use rustls::{
        RootCertStore, ServerConfig, ServerConnection, StreamOwned, SupportedProtocolVersion,
    };

    fn trusted_fixture() -> Arc<ClientConfig> {
        let mut roots = RootCertStore::empty();
        roots.add(CertificateDer::from(TEST_CA_DER)).unwrap();
        Arc::new(
            ClientConfig::builder_with_provider(crate::net_tls::crypto_provider())
                .with_safe_default_protocol_versions()
                .unwrap()
                .with_root_certificates(roots)
                .with_no_client_auth(),
        )
    }

    fn expect_start(peer: &mut TcpStream) -> u32 {
        let (id, tag, body, controls) = read_request(peer);
        assert_eq!(tag, 0x77);
        assert_eq!(body, ber_tlv(0x80, START_TLS_OID.as_bytes()));
        assert!(controls.is_empty());
        id
    }

    fn server(
        mut peer: TcpStream,
        version: &'static SupportedProtocolVersion,
    ) -> StreamOwned<ServerConnection, TcpStream> {
        let config = ServerConfig::builder_with_provider(crate::net_tls::crypto_provider())
            .with_protocol_versions(&[version])
            .unwrap()
            .with_no_client_auth()
            .with_single_cert(
                vec![CertificateDer::from(TEST_LEAF_DER)],
                PrivateKeyDer::Pkcs8(TEST_LEAF_KEY_PKCS8_DER.to_vec().into()),
            )
            .unwrap();
        let conn = ServerConnection::new(Arc::new(config)).unwrap();
        let id = expect_start(&mut peer);
        respond(&mut peer, id, 0x78, 0, &[]);
        StreamOwned::new(conn, peer)
    }

    unsafe fn upgrade_with_fixture(ld: usize) {
        let mut code = u32::MAX;
        let mut result = usize::MAX;
        assert_eq!(
            start::<u8>(
                ld,
                &mut code,
                &mut result,
                ptr::null(),
                ptr::null(),
                trusted_fixture
            ),
            LDAP_SUCCESS
        );
        assert_eq!((code, result), (LDAP_SUCCESS, 0));
    }

    unsafe fn expect_blocked(ld: usize) {
        assert_eq!(ldap_connect(ld, ptr::null()), LDAP_SERVER_DOWN);
        assert_eq!(
            ldap_simple_bind_sA(ld, ptr::null(), ptr::null()),
            LDAP_SERVER_DOWN
        );
        assert_eq!(
            ldap_delete_sA(ld, c"o=test".as_ptr().cast()),
            LDAP_SERVER_DOWN
        );
        assert_eq!(ldap_stop_tls_s(ld), 0);
        assert_eq!(ldap_unbind(ld), LDAP_SUCCESS);
    }

    #[test]
    fn verified_upgrade_abandon_and_authenticated_removal_share_one_socket() {
        unsafe {
            for version in [&rustls::version::TLS12, &rustls::version::TLS13] {
                let (ld, peer) = loopback();
                let worker = std::thread::spawn(move || {
                    let mut secure = server(peer, version);
                    let (id, tag, body, _) = read_request(&mut secure);
                    assert_eq!(tag, 0x60);
                    assert_eq!(body, b"\x02\x01\x03\x04\0\x80\0");
                    respond(&mut secure, id, 0x61, 0, &[]);
                    let (id, tag, body, _) = read_request(&mut secure);
                    assert_eq!((tag, body.as_slice()), (0x4a, &b"o=test"[..]));
                    let (_, tag, body, _) = read_request(&mut secure);
                    assert_eq!(tag, 0x50);
                    assert_eq!(ber_decode_int(&body).unwrap(), i64::from(id));
                    assert_eq!(secure.read(&mut [0; 1]).unwrap(), 0);
                    secure.conn.send_close_notify();
                    secure.flush().unwrap();
                    let (_, mut peer) = secure.into_parts();
                    let (id, tag, _, _) = read_request(&mut peer);
                    assert_eq!(tag, 0x60);
                    respond(&mut peer, id, 0x61, 0, &[]);
                    assert_eq!(read_request(&mut peer).1, 0x42);
                });

                assert_eq!(ldap_stop_tls_s(ld), 0);
                upgrade_with_fixture(ld);
                let mut status = 0u32;
                assert_eq!(
                    ldap_get_optionA(ld, LDAP_OPT_SSL, ptr::addr_of_mut!(status).cast()),
                    LDAP_SUCCESS
                );
                assert_eq!(status, 1);
                assert_eq!(
                    ldap_set_optionA(ld, LDAP_OPT_SSL, ptr::null()),
                    LDAP_NOT_SUPPORTED
                );
                assert_eq!(
                    ldap_start_tls_sW(
                        ld,
                        ptr::null_mut(),
                        ptr::null_mut(),
                        ptr::null(),
                        ptr::null()
                    ),
                    LDAP_UNWILLING_TO_PERFORM
                );
                let bind = ldap_simple_bindW(ld, ptr::null(), ptr::null());
                assert_ne!(bind, u32::MAX);
                // StopTLS cannot abandon a pending bind even if the server
                // response is already in the receive buffer.
                assert_eq!(ldap_stop_tls_s(ld), 0);
                let mut result = 0;
                assert_eq!(ldap_result(ld, bind, 1, ptr::null(), &mut result), 0x61);
                assert_eq!(ldap_result2error(ld, result, 1), LDAP_SUCCESS);
                let id = ldap_deleteA(ld, c"o=test".as_ptr().cast());
                assert_ne!(id, u32::MAX);
                assert_eq!(ldap_stop_tls_s(ld), 1);
                assert_eq!(
                    ldap_get_optionW(ld, LDAP_OPT_SSL, ptr::addr_of_mut!(status).cast()),
                    LDAP_SUCCESS
                );
                assert_eq!(status, 0);
                assert_eq!(ldap_abandon(ld, id), LDAP_PARAM_ERROR);
                assert_eq!(
                    ldap_simple_bind_sA(ld, ptr::null(), ptr::null()),
                    LDAP_SUCCESS
                );
                assert_eq!(ldap_unbind(ld), LDAP_SUCCESS);
                worker.join().unwrap();
            }
        }
    }

    #[test]
    fn refusal_returns_an_owned_referral_and_never_follows_it() {
        unsafe {
            let (ld, mut peer) = loopback();
            let worker = std::thread::spawn(move || {
                let id = expect_start(&mut peer);
                respond(
                    &mut peer,
                    id,
                    0x78,
                    10,
                    &ber_tlv(0xa3, &ber_octet_string(b"ldap:///o=test")),
                );
                assert_eq!(peer.read(&mut [0; 1]).unwrap(), 0);
            });
            let mut code = u32::MAX;
            let mut result = 0;
            assert_eq!(
                ldap_start_tls_sA(ld, &mut code, &mut result, ptr::null(), ptr::null()),
                LDAP_OTHER
            );
            assert_eq!(code, 10);
            assert_ne!(result, 0);
            let mut referrals = ptr::null_mut();
            code = u32::MAX;
            assert_eq!(
                ldap_parse_resultA(
                    ld,
                    result,
                    &mut code,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    &mut referrals,
                    ptr::null_mut(),
                    1
                ),
                LDAP_SUCCESS
            );
            assert_eq!(code, 10);
            assert_eq!(
                read_text(referrals.read_unaligned()).unwrap(),
                "ldap:///o=test"
            );
            assert_eq!(ldap_value_freeA(referrals), LDAP_SUCCESS);
            expect_blocked(ld);
            worker.join().unwrap();
        }
    }

    #[test]
    fn untrusted_server_or_malformed_reply_does_not_enable_plaintext() {
        unsafe {
            for malformed in [true, false] {
                let (ld, mut peer) = loopback();
                let worker = std::thread::spawn(move || {
                    if malformed {
                        let id = expect_start(&mut peer);
                        respond(&mut peer, id, 0x78, 0, b"\x8b\0");
                        assert_eq!(peer.read(&mut [0; 1]).unwrap(), 0);
                    } else {
                        let mut secure = server(peer, &rustls::version::TLS13);
                        assert!(!matches!(secure.read(&mut [0; 1]), Ok(1)));
                    }
                });
                let mut code = 51;
                let mut result = 77;
                let rc = ldap_start_tls_sW(ld, &mut code, &mut result, ptr::null(), ptr::null());
                assert_eq!(
                    rc,
                    if malformed {
                        LDAP_PROTOCOL_ERROR
                    } else {
                        LDAP_CONNECT_ERROR
                    }
                );
                assert_eq!((code, result), (51, 77));
                expect_blocked(ld);
                worker.join().unwrap();
            }
        }
    }

    #[test]
    fn a_trusted_certificate_must_still_match_the_selected_host() {
        unsafe {
            let (ld, peer) = loopback();
            let worker = std::thread::spawn(move || {
                let mut secure = server(peer, &rustls::version::TLS13);
                assert!(!matches!(secure.read(&mut [0; 1]), Ok(1)));
            });
            // The TCP stream is already connected to the fixture. Check
            // another loopback IP against the certificate's 127.0.0.1 SAN.
            session(ld).unwrap().lock().unwrap().host = "127.0.0.2".into();
            assert_eq!(
                start::<u8>(
                    ld,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null(),
                    ptr::null(),
                    trusted_fixture
                ),
                LDAP_CONNECT_ERROR
            );
            expect_blocked(ld);
            worker.join().unwrap();
        }
    }

    #[test]
    fn lost_tls_response_cannot_reconnect_in_plaintext() {
        unsafe {
            let (ld, peer) = loopback();
            let worker = std::thread::spawn(move || {
                let mut secure = server(peer, &rustls::version::TLS13);
                assert_eq!(read_request(&mut secure).1, TAG_BIND_REQUEST);
                // A connection failure during an established TLS session
                // must leave the transport requirement in force.
            });
            upgrade_with_fixture(ld);
            assert_eq!(
                ldap_simple_bind_sW(ld, ptr::null(), ptr::null()),
                LDAP_SERVER_DOWN
            );
            expect_blocked(ld);
            worker.join().unwrap();
        }
    }

    #[test]
    fn unauthenticated_shutdown_cannot_resume_plaintext() {
        unsafe {
            let (ld, peer) = loopback();
            let worker = std::thread::spawn(move || {
                let mut secure = server(peer, &rustls::version::TLS13);
                assert_eq!(secure.read(&mut [0; 1]).unwrap(), 0);
                // Drop without sending TLS close_notify.
            });
            upgrade_with_fixture(ld);
            assert_eq!(ldap_stop_tls_s(ld), 0);
            expect_blocked(ld);
            worker.join().unwrap();
        }
    }

    #[test]
    fn busy_context_and_overlapping_output_slots_reject_before_io() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let mut result = 0xccusize;
            let both = ptr::addr_of_mut!(result);
            assert_eq!(
                ldap_start_tls_sA(ld, both.cast(), both, ptr::null(), ptr::null()),
                LDAP_PARAM_ERROR
            );
            let handle = session(ld).unwrap();
            let guard = handle.lock().unwrap();
            assert_eq!(
                ldap_start_tls_sW(ld, ptr::null_mut(), both, ptr::null(), ptr::null()),
                LDAP_UNWILLING_TO_PERFORM
            );
            assert_eq!(result, 0xcc);
            drop(guard);
            assert_eq!(ldap_unbind(ld), LDAP_SUCCESS);
        }
    }
}
