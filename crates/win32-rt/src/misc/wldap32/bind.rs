//! WinLDAP simple and explicit SASL bind calls. Signatures and parameter
//! conventions follow Wine 12.0-rc2 dlls/wldap32/bind.c, Copyright 2005
//! Hans Leidekker, LGPL-2.1-or-later. See LICENSE-LGPL-2.1. Windows SDK
//! Winldap.h uses signed INT for the SASL returns and message numbers.
//!
//! RFC 4511 §4.2. WinLDAP supplies each SASL exchange to the application as
//! opaque bytes. No implicit login, host credential lookup or SSPI fallback.

use super::*;
use std::time::Instant;

// A BindRequest must complete or the transport must close. A server
// challenge allows another BindRequest but excludes other operations.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum BindPhase {
    Idle,
    Awaiting(Instant),
    SaslChallenge,
}

impl BindPhase {
    pub(super) fn pending(self) -> bool {
        matches!(self, Self::Awaiting(_))
    }

    pub(super) fn remaining(self) -> Option<Duration> {
        match self {
            Self::Awaiting(deadline) => Some(deadline.saturating_duration_since(Instant::now())),
            _ => None,
        }
    }
}

const LDAP_AUTH_SIMPLE: u32 = 0x80;

fn method_error(method: u32, sync: bool) -> u32 {
    // Only the synchronous API accepts Windows security packages. The
    // credential argument would point to a structure, not a password string.
    if sync
        && matches!(
            method,
            0x00a6 | 0x0286 | 0x0486 | 0x0886 | 0x1086 | 0x2086 | 0x4086
        )
    {
        LDAP_AUTH_METHOD_NOT_SUPPORTED
    } else {
        LDAP_PARAM_ERROR
    }
}

unsafe fn bind_prefix<T: Copy>(version: u32, dn: *const T) -> Result<Vec<u8>, u32> {
    let mut body = ber_integer(version.into());
    let name = if dn.is_null() {
        String::new()
    } else {
        read_text(dn)?
    };
    push_tlv(&mut body, TAG_OCTET_STRING, name.as_bytes())?;
    Ok(body)
}

unsafe fn simple<T: Copy>(
    ld: usize,
    dn: *const T,
    password: *const T,
    method: u32,
    sync: bool,
) -> u32 {
    let mut id = u32::MAX;
    let code = request_status(ld, |state| {
        if method != LDAP_AUTH_SIMPLE {
            return Err(method_error(method, sync));
        }
        // Preserve the offline, transport and pending-request gates before
        // inspecting either guest string, including on the legacy A entry.
        state.ready_to_bind()?;
        let mut body = bind_prefix(state.protocol_version, dn)?;
        let password = if password.is_null() {
            String::new()
        } else {
            read_text(password)?
        };
        push_tlv(&mut body, 0x80, password.as_bytes())?;
        if sync {
            Ok(state.bind_sync(ld, &body, None)?.code)
        } else {
            id = state.submit(TAG_BIND_REQUEST, &body, None, None)?;
            Ok(LDAP_SUCCESS)
        }
    });
    // ldap_bind with a non-simple method has a documented special return.
    if sync || (ld != 0 && method != LDAP_AUTH_SIMPLE) {
        code
    } else {
        id
    }
}

impl LdapSession {
    // The SDK specifies 120 seconds per bind response unless overridden
    // with LDAP_OPT_TIMELIMIT. The deadline starts after transmission and
    // is shared by all polls, with a fresh deadline for each SASL leg.
    pub(super) fn bind_timeout(&self) -> Duration {
        Duration::from_secs(if self.time_limit == 0 {
            120
        } else {
            self.time_limit.into()
        })
    }

    fn bind_sync(
        &mut self,
        ld: usize,
        body: &[u8],
        controls: Option<&[Control]>,
    ) -> Result<results::LdapResult, u32> {
        self.sync(ld, TAG_BIND_REQUEST, body, controls, None)?
            .result
            .ok_or(LDAP_DECODING_ERROR)
    }
}

enum SaslOutput {
    Message(*mut i32),
    ServerData(*mut *mut BerVal),
}

unsafe fn sasl<T: Copy>(
    ld: usize,
    dn: *const T,
    mechanism: *const T,
    cred: *const BerVal,
    server: *const *mut LdapControl<T>,
    client: *const *mut LdapControl<T>,
    output: SaslOutput,
) -> i32 {
    request_status(ld, |state| {
        let writable = match output {
            SaslOutput::Message(p) => guest_span(p, 1, true),
            SaslOutput::ServerData(p) => guest_span(p, 1, true),
        };
        if !writable || dn.is_null() || mechanism.is_null() || cred.is_null() {
            return Err(LDAP_PARAM_ERROR);
        }
        if state.protocol_version < 3 {
            return Err(LDAP_NOT_SUPPORTED);
        }
        state.ready_to_bind()?;
        let controls = operation_controls(server, client)?;
        let mechanism = read_text(mechanism)?;
        // RFC 4422 §3.1 SASL mechanism registry syntax.
        if !(1..=20).contains(&mechanism.len())
            || !mechanism
                .bytes()
                .all(|b| matches!(b, b'A'..=b'Z' | b'0'..=b'9' | b'-' | b'_'))
            || !guest_span(cred, 1, false)
        {
            return Err(LDAP_PARAM_ERROR);
        }
        let mut body = bind_prefix(state.protocol_version, dn)?;
        let mut sasl = ber_octet_string(mechanism.as_bytes());
        let value = cred.read_unaligned();
        // A zero-length non-NULL buffer is an explicit empty response. NULL
        // with a zero length omits the optional credentials field entirely.
        if value.bv_len != 0 || !value.bv_val.is_null() {
            let bytes = guest_bytes(value.bv_val, value.bv_len as usize).ok_or(LDAP_PARAM_ERROR)?;
            push_tlv(&mut sasl, TAG_OCTET_STRING, bytes)?;
        }
        push_tlv(&mut body, 0xa3, &sasl)?;
        match output {
            SaslOutput::Message(out) => {
                let id = state.submit(TAG_BIND_REQUEST, &body, controls.as_deref(), None)?;
                out.write_unaligned(id as i32);
                Ok(LDAP_SUCCESS)
            }
            SaslOutput::ServerData(out) => {
                let result = state.bind_sync(ld, &body, controls.as_deref())?;
                if matches!(result.code, LDAP_SUCCESS | LDAP_SASL_BIND_IN_PROGRESS) {
                    let value = match result.data {
                        Some(data) => {
                            let value = alloc_berval(&data);
                            if value.is_null() {
                                return Err(LDAP_NO_MEMORY);
                            }
                            value
                        }
                        None => ptr::null_mut(),
                    };
                    out.write_unaligned(value);
                }
                Ok(result.code)
            }
        }
    }) as i32
}

pub unsafe extern "win64" fn ldap_simple_bindA(ld: usize, dn: LPCSTR, password: LPCSTR) -> u32 {
    simple(ld, dn, password, LDAP_AUTH_SIMPLE, false)
}

pub unsafe extern "win64" fn ldap_simple_bindW(ld: usize, dn: LPCWSTR, password: LPCWSTR) -> u32 {
    simple(ld, dn, password, LDAP_AUTH_SIMPLE, false)
}

pub unsafe extern "win64" fn ldap_simple_bind_sA(ld: usize, dn: LPCSTR, password: LPCSTR) -> u32 {
    simple(ld, dn, password, LDAP_AUTH_SIMPLE, true)
}

pub unsafe extern "win64" fn ldap_simple_bind_sW(ld: usize, dn: LPCWSTR, password: LPCWSTR) -> u32 {
    simple(ld, dn, password, LDAP_AUTH_SIMPLE, true)
}

pub unsafe extern "win64" fn ldap_bindA(ld: usize, dn: LPCSTR, cred: LPCSTR, method: u32) -> u32 {
    simple(ld, dn, cred, method, false)
}

pub unsafe extern "win64" fn ldap_bindW(ld: usize, dn: LPCWSTR, cred: LPCWSTR, method: u32) -> u32 {
    simple(ld, dn, cred, method, false)
}

pub unsafe extern "win64" fn ldap_bind_sA(ld: usize, dn: LPCSTR, cred: LPCSTR, method: u32) -> u32 {
    simple(ld, dn, cred, method, true)
}

pub unsafe extern "win64" fn ldap_bind_sW(
    ld: usize,
    dn: LPCWSTR,
    cred: LPCWSTR,
    method: u32,
) -> u32 {
    simple(ld, dn, cred, method, true)
}

pub unsafe extern "win64" fn ldap_sasl_bindA(
    ld: usize,
    dn: LPCSTR,
    mechanism: LPCSTR,
    cred: *const BerVal,
    server: *const *mut LdapControl<u8>,
    client: *const *mut LdapControl<u8>,
    message: *mut i32,
) -> i32 {
    sasl(
        ld,
        dn,
        mechanism,
        cred,
        server,
        client,
        SaslOutput::Message(message),
    )
}

pub unsafe extern "win64" fn ldap_sasl_bindW(
    ld: usize,
    dn: LPCWSTR,
    mechanism: LPCWSTR,
    cred: *const BerVal,
    server: *const *mut LdapControl<u16>,
    client: *const *mut LdapControl<u16>,
    message: *mut i32,
) -> i32 {
    sasl(
        ld,
        dn,
        mechanism,
        cred,
        server,
        client,
        SaslOutput::Message(message),
    )
}

pub unsafe extern "win64" fn ldap_sasl_bind_sA(
    ld: usize,
    dn: LPCSTR,
    mechanism: LPCSTR,
    cred: *const BerVal,
    server: *const *mut LdapControl<u8>,
    client: *const *mut LdapControl<u8>,
    server_data: *mut *mut BerVal,
) -> i32 {
    sasl(
        ld,
        dn,
        mechanism,
        cred,
        server,
        client,
        SaslOutput::ServerData(server_data),
    )
}

pub unsafe extern "win64" fn ldap_sasl_bind_sW(
    ld: usize,
    dn: LPCWSTR,
    mechanism: LPCWSTR,
    cred: *const BerVal,
    server: *const *mut LdapControl<u16>,
    client: *const *mut LdapControl<u16>,
    server_data: *mut *mut BerVal,
) -> i32 {
    sasl(
        ld,
        dn,
        mechanism,
        cred,
        server,
        client,
        SaslOutput::ServerData(server_data),
    )
}

#[cfg(test)]
mod tests {
    use super::super::tests::{loopback, read_request, respond};
    use super::*;

    #[test]
    fn invalid_bind_arguments_and_unsupported_transports_never_read_tokens() {
        unsafe {
            let bad = ptr::dangling::<u8>();
            let method = 0x0486;
            assert_eq!(ldap_bindA(0, bad, bad, method), u32::MAX);
            assert_eq!(ldap_bind_sA(0, bad, bad, method), LDAP_PARAM_ERROR);
            assert_eq!(ldap_simple_bindW(0, ptr::null(), ptr::null()), u32::MAX);
            let ld = ldap_initW(ptr::null(), 0);
            assert_eq!(ldap_bindA(ld, bad, bad, method), LDAP_PARAM_ERROR);
            assert_eq!(
                ldap_bind_sA(ld, bad, bad, method),
                LDAP_AUTH_METHOD_NOT_SUPPORTED
            );
            assert_eq!(ldap_bind_sA(ld, bad, bad, 0x123456), LDAP_PARAM_ERROR);
            let mut id = -42;
            let mut output = ptr::dangling_mut::<BerVal>();
            let dn = c"".as_ptr().cast();
            let mechanism = c"ANONYMOUS".as_ptr().cast();
            let empty = BerVal {
                bv_len: 0,
                bv_val: ptr::null_mut(),
            };
            assert_eq!(
                ldap_sasl_bindA(
                    ld,
                    ptr::null(),
                    mechanism,
                    &empty,
                    ptr::null(),
                    ptr::null(),
                    &mut id
                ),
                LDAP_PARAM_ERROR as i32
            );
            assert_eq!(
                ldap_sasl_bind_sA(
                    ld,
                    dn,
                    mechanism,
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    &mut output
                ),
                LDAP_PARAM_ERROR as i32
            );
            assert_eq!(
                ldap_sasl_bind_sA(
                    ld,
                    dn,
                    mechanism,
                    &empty,
                    ptr::null(),
                    ptr::null(),
                    ptr::null_mut()
                ),
                LDAP_PARAM_ERROR as i32
            );
            for invalid in [c"", c"LL#", c"foo", c"ABCDEFGHIJKLMNOPQRSTU"] {
                assert_eq!(
                    ldap_sasl_bindA(
                        ld,
                        dn,
                        invalid.as_ptr().cast(),
                        &empty,
                        ptr::null(),
                        ptr::null(),
                        &mut id
                    ),
                    LDAP_PARAM_ERROR as i32
                );
            }
            let version = 2u32;
            assert_eq!(
                ldap_set_optionA(ld, LDAP_OPT_PROTOCOL_VERSION, ptr::addr_of!(version).cast()),
                LDAP_SUCCESS
            );
            assert_eq!(
                ldap_sasl_bindA(
                    ld,
                    bad,
                    bad,
                    ptr::dangling(),
                    ptr::null(),
                    ptr::null(),
                    &mut id
                ),
                LDAP_NOT_SUPPORTED as i32
            );
            assert_eq!(session(ld).unwrap().lock().unwrap().next_msg_id, 1);
            assert_eq!(ldap_unbind(ld), LDAP_SUCCESS);

            for blocked in [
                ldap_sslinitA(ptr::null(), 0, 1),
                cldap_openA(ptr::null(), 0),
            ] {
                let expected = if is_offline() {
                    LDAP_SERVER_DOWN
                } else {
                    LDAP_NOT_SUPPORTED
                };
                assert_eq!(ldap_simple_bindA(blocked, bad, bad), u32::MAX);
                assert_eq!(LdapGetLastError(), expected);
                assert_eq!(
                    ldap_simple_bind_sW(blocked, ptr::dangling(), ptr::dangling()),
                    expected
                );
                assert_eq!(
                    ldap_sasl_bind_sA(
                        blocked,
                        bad,
                        bad,
                        ptr::dangling(),
                        ptr::null(),
                        ptr::null(),
                        &mut output
                    ),
                    expected as i32
                );
                assert_eq!(session(blocked).unwrap().lock().unwrap().next_msg_id, 1);
                assert_eq!(ldap_unbind(blocked), LDAP_SUCCESS);
            }
            assert_eq!(id, -42);
            assert_eq!(output, ptr::dangling_mut());
        }
    }

    #[test]
    fn polls_do_not_renew_a_bind_or_discard_it_before_its_deadline() {
        unsafe {
            let (ld, mut peer) = loopback();
            let owner = session(ld).unwrap();
            assert_eq!(
                owner.lock().unwrap().bind_timeout(),
                Duration::from_secs(120)
            );
            let limit = 19u32;
            assert_eq!(
                ldap_set_optionA(ld, LDAP_OPT_TIMELIMIT, ptr::addr_of!(limit).cast()),
                LDAP_SUCCESS
            );
            let id = ldap_simple_bindA(ld, ptr::null(), ptr::null());
            assert_eq!(read_request(&mut peer).0, id);
            let phase = owner.lock().unwrap().bind;
            assert!(phase
                .remaining()
                .is_some_and(|left| !left.is_zero() && left <= Duration::from_secs(19)));
            let poll = LdapTimeval {
                tv_sec: 0,
                tv_usec: 0,
            };
            let mut result = usize::MAX;
            assert_eq!(ldap_result(ld, id, 1, &poll, &mut result), 0);
            assert_eq!((LdapGetLastError(), result), (LDAP_TIMEOUT, 0));
            {
                let mut session = owner.lock().unwrap();
                assert_eq!(session.bind, phase);
                assert!(session.pending.contains_key(&id));
                // Expire the operation without relying on wall-clock sleeps.
                session.bind = BindPhase::Awaiting(Instant::now());
            }
            assert_eq!(ldap_result(ld, id, 1, ptr::null(), &mut result), 0);
            assert_eq!((LdapGetLastError(), result), (LDAP_TIMEOUT, 0));
            {
                let state = owner.lock().unwrap();
                assert!(state.stream.is_none() && state.pending.is_empty());
                assert_eq!(state.bind, BindPhase::Idle);
            }
            assert_eq!(peer.read(&mut [0; 1]).unwrap(), 0);
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
        }
    }

    #[test]
    fn mismatched_bind_id_is_not_a_late_abandoned_operation() {
        unsafe {
            let (ld, mut peer) = loopback();
            let worker = std::thread::spawn(move || {
                let (id, tag, _, _) = read_request(&mut peer);
                assert_eq!(tag, TAG_BIND_REQUEST);
                respond(&mut peer, id + 1, TAG_BIND_RESPONSE, LDAP_SUCCESS, &[]);
                assert_eq!(peer.read(&mut [0; 1]).unwrap(), 0);
            });
            assert_eq!(
                ldap_simple_bind_sA(ld, ptr::null(), ptr::null()),
                LDAP_PROTOCOL_ERROR
            );
            assert_eq!(LdapGetLastError(), LDAP_PROTOCOL_ERROR);
            {
                let owner = session(ld).unwrap();
                let state = owner.lock().unwrap();
                assert!(state.stream.is_none());
                assert!(state.pending.is_empty());
            }
            assert_eq!(ldap_unbind(ld), LDAP_SUCCESS);
            worker.join().unwrap();
        }
    }

    #[test]
    fn pending_bind_excludes_other_operations_and_cannot_be_abandoned() {
        unsafe {
            let (ld, mut peer) = loopback();
            let dn = crate::strings::to_wide_z("cn=Zé");
            let id = ldap_bindW(ld, dn.as_ptr(), ptr::null(), LDAP_AUTH_SIMPLE);
            assert_eq!(id, 1);
            let (n, tag, body, controls) = read_request(&mut peer);
            assert_eq!((n, tag), (1, 0x60));
            assert_eq!(body, b"\x02\x01\x03\x04\x06cn=Z\xc3\xa9\x80\0");
            assert!(controls.is_empty());
            assert_eq!(ldap_abandon(ld, id), LDAP_UNWILLING_TO_PERFORM);
            assert_eq!(
                ldap_start_tls_sA(
                    ld,
                    ptr::null_mut(),
                    ptr::null_mut(),
                    ptr::null(),
                    ptr::null()
                ),
                LDAP_UNWILLING_TO_PERFORM
            );
            assert_eq!(
                ldap_simple_bind_sA(ld, ptr::dangling(), ptr::dangling()),
                LDAP_OPERATIONS_ERROR
            );
            assert_eq!(
                ldap_compareA(ld, ptr::null(), c"cn".as_ptr().cast(), ptr::null()),
                u32::MAX
            );
            assert_eq!(LdapGetLastError(), LDAP_OPERATIONS_ERROR);
            assert_eq!(ldap_modifyW(ld, dn.as_ptr(), ptr::null()), u32::MAX);
            assert_eq!(LdapGetLastError(), LDAP_OPERATIONS_ERROR);
            respond(&mut peer, id, 0x61, LDAP_INVALID_CREDENTIALS, &[]);
            let mut result = 0;
            assert_eq!(ldap_result(ld, id, 1, ptr::null(), &mut result), 0x61);
            assert_eq!(ldap_result2error(ld, result, 1), LDAP_INVALID_CREDENTIALS);
            let next = ldap_simple_bindA(ld, ptr::null(), ptr::null());
            assert_eq!(next, 2);
            assert_eq!(read_request(&mut peer).2, b"\x02\x01\x03\x04\0\x80\0");
            // A still-pending BindRequest prevents an Unbind PDU. The peer
            // observes the socket closing without another LDAP request.
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
            assert_eq!(peer.read(&mut [0u8; 1]).unwrap(), 0);
        }
    }

    #[test]
    fn explicit_sasl_exchange_preserves_empty_absent_and_binary_credentials() {
        unsafe {
            let (ld, mut peer) = loopback();
            let worker = std::thread::spawn(move || {
                for (n, tail, status, extra) in [
                    (1, &b""[..], 14, &b"\x87\x03\0\xff\x80"[..]),
                    (2, b"\x04\0", 0, b"\x87\0"),
                    (3, b"\x04\x03\x01\0\xff", 0, b""),
                    (4, b"\x04\x03\x01\0\xff", LDAP_INVALID_CREDENTIALS, b""),
                ] {
                    let (id, tag, body, controls) = read_request(&mut peer);
                    assert_eq!((id, tag), (n, 0x60));
                    assert!(controls.is_empty());
                    let mut expected = b"\x02\x01\x03\x04\0\xa3".to_vec();
                    expected.push(11 + tail.len() as u8);
                    expected.extend_from_slice(b"\x04\x09ANONYMOUS");
                    expected.extend_from_slice(tail);
                    assert_eq!(body, expected);
                    respond(&mut peer, n, 0x61, status, extra);
                }
                assert_eq!(read_request(&mut peer).1, TAG_UNBIND_REQUEST);
            });
            let dn = c"".as_ptr().cast();
            let mechanism = c"ANONYMOUS".as_ptr().cast();
            let mut token = BerVal {
                bv_len: 0,
                bv_val: ptr::null_mut(),
            };
            let mut slot = [0xabu8; 10];
            let output = slot.as_mut_ptr().add(1).cast::<*mut BerVal>();
            assert_eq!(
                ldap_sasl_bind_sA(ld, dn, mechanism, &token, ptr::null(), ptr::null(), output),
                LDAP_SASL_BIND_IN_PROGRESS as i32
            );
            let data = output.read_unaligned();
            assert_eq!(berval_bytes(data), Some(&b"\0\xff\x80"[..]));
            ber_bvfree(data);
            assert_eq!(ldap_delete_sA(ld, dn), LDAP_OPERATIONS_ERROR);
            let mut bytes = [1, 0, 0xff];
            token.bv_val = bytes.as_mut_ptr();
            let wide = crate::strings::to_wide_z("ANONYMOUS");
            assert_eq!(
                ldap_sasl_bind_sW(
                    ld,
                    [0u16].as_ptr(),
                    wide.as_ptr(),
                    &token,
                    ptr::null(),
                    ptr::null(),
                    output
                ),
                0
            );
            let data = output.read_unaligned();
            assert_eq!(berval_bytes(data), Some(&b""[..]));
            ber_bvfree(data);
            token.bv_len = 3;
            let mut id = [0xddu8; 6];
            let message = id.as_mut_ptr().add(1).cast::<i32>();
            assert_eq!(
                ldap_sasl_bindA(ld, dn, mechanism, &token, ptr::null(), ptr::null(), message),
                0
            );
            assert_eq!(id, [0xdd, 3, 0, 0, 0, 0xdd]);
            let mut result = 0;
            assert_eq!(ldap_result(ld, 3, 1, ptr::null(), &mut result), 0x61);
            assert_eq!(ldap_result2error(ld, result, 1), LDAP_SUCCESS);
            output.write_unaligned(ptr::dangling_mut());
            assert_eq!(
                ldap_sasl_bind_sA(ld, dn, mechanism, &token, ptr::null(), ptr::null(), output),
                LDAP_INVALID_CREDENTIALS as i32
            );
            assert_eq!(output.read_unaligned(), ptr::dangling_mut());
            assert_eq!((slot[0], slot[9]), (0xab, 0xab));
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
            worker.join().unwrap();
        }
    }
}
