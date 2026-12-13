//! RFC 4511 §4.12 ExtendedRequest. WinLDAP A/W signatures and optional
//! outputs follow Wine 12.0-rc2 dlls/wldap32/extended.c, Copyright 2005
//! Hans Leidekker, LGPL-2.1-or-later. See LICENSE-LGPL-2.1.

use super::*;

pub(super) const START_TLS_OID: &str = "1.3.6.1.4.1.1466.20037";

enum Output<T> {
    Message(*mut u32),
    Reply(*mut *mut T, *mut *mut BerVal),
}

unsafe fn extended<T: Copy>(
    ld: usize,
    oid: *const T,
    data: *const BerVal,
    server: *const *mut LdapControl<T>,
    client: *const *mut LdapControl<T>,
    output: Output<T>,
) -> u32 {
    request_status(ld, |state| {
        match output {
            Output::Message(p) if !guest_span(p, 1, true) => return Err(LDAP_PARAM_ERROR),
            Output::Reply(name, value) => {
                results::check_slots(&[results::slot(name), results::slot(value)])?;
            }
            _ => {}
        }
        if state.protocol_version < 3 {
            return Err(LDAP_NOT_SUPPORTED);
        }
        let name = read_text(oid)?;
        if !valid_oid(&name) {
            return Err(LDAP_PARAM_ERROR);
        }
        // Only ldap_start_tls_s can switch from the plaintext BER reader
        // to a TLS channel while holding exclusive ownership of the stream.
        if name == START_TLS_OID {
            return Err(LDAP_NOT_SUPPORTED);
        }
        let controls = operation_controls(server, client)?;
        let mut body = Vec::new();
        push_tlv(&mut body, 0x80, name.as_bytes())?;
        if !data.is_null() {
            push_tlv(&mut body, 0x81, berval_bytes(data).ok_or(LDAP_PARAM_ERROR)?)?;
        }
        match output {
            Output::Message(out) => {
                // Keep the ID reserved after ldap_result until the explicit
                // close. Bound outstanding IDs even when callers never close.
                if state.extended.len() >= MAX_BER_LEN / std::mem::size_of::<wire::Frame>() {
                    return Err(LDAP_NO_MEMORY);
                }
                state.extended.try_reserve(1).map_err(|_| LDAP_NO_MEMORY)?;
                let id = state.submit(TAG_EXTENDED_REQUEST, &body, controls.as_deref(), None)?;
                state.extended.insert(id);
                out.write_unaligned(id);
                Ok(LDAP_SUCCESS)
            }
            Output::Reply(name, value) => {
                let message =
                    state.sync(ld, TAG_EXTENDED_REQUEST, &body, controls.as_deref(), None)?;
                let result = message.result.ok_or(LDAP_DECODING_ERROR)?;
                // A server can return operation-specific data even on error.
                if result.code == LDAP_SUCCESS || result.oid.is_some() || result.data.is_some() {
                    results::publish_extended(&result, name, value)?;
                }
                Ok(result.code)
            }
        }
    })
}

pub unsafe extern "win64" fn ldap_extended_operationA(
    ld: usize,
    oid: LPCSTR,
    data: *const BerVal,
    server: *const *mut LdapControl<u8>,
    client: *const *mut LdapControl<u8>,
    message: *mut u32,
) -> u32 {
    extended(ld, oid, data, server, client, Output::Message(message))
}

pub unsafe extern "win64" fn ldap_extended_operationW(
    ld: usize,
    oid: LPCWSTR,
    data: *const BerVal,
    server: *const *mut LdapControl<u16>,
    client: *const *mut LdapControl<u16>,
    message: *mut u32,
) -> u32 {
    extended(ld, oid, data, server, client, Output::Message(message))
}

pub unsafe extern "win64" fn ldap_extended_operation_sA(
    ld: usize,
    oid: LPCSTR,
    data: *const BerVal,
    server: *const *mut LdapControl<u8>,
    client: *const *mut LdapControl<u8>,
    returned_oid: *mut LPSTR,
    returned_data: *mut *mut BerVal,
) -> u32 {
    extended(
        ld,
        oid,
        data,
        server,
        client,
        Output::Reply(returned_oid, returned_data),
    )
}

pub unsafe extern "win64" fn ldap_extended_operation_sW(
    ld: usize,
    oid: LPCWSTR,
    data: *const BerVal,
    server: *const *mut LdapControl<u16>,
    client: *const *mut LdapControl<u16>,
    returned_oid: *mut LPWSTR,
    returned_data: *mut *mut BerVal,
) -> u32 {
    extended(
        ld,
        oid,
        data,
        server,
        client,
        Output::Reply(returned_oid, returned_data),
    )
}

pub unsafe extern "win64" fn ldap_close_extended_op(ld: usize, id: u32) -> u32 {
    request_status(ld, |state| {
        if !state.extended.contains(&id) {
            return Err(LDAP_PARAM_ERROR);
        }
        if state.pending.contains_key(&id) {
            // RFC 4511 has no generic Close PDU. An operation still being
            // serviced is ended with Abandon. A queued final needs no packet.
            state.abandon(id)?;
        } else {
            state.extended.remove(&id);
        }
        Ok(LDAP_SUCCESS)
    })
}

#[cfg(test)]
mod tests {
    use super::super::tests::{loopback, read_request, respond};
    use super::*;

    #[test]
    fn rejected_extensions_preserve_slots_and_do_not_connect() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let oid = c"1.2.3".as_ptr().cast();
            let mut id = 0x12345678;
            let mut slot = [0xe1u8; 10];
            let name = slot.as_mut_ptr().add(1).cast::<LPSTR>();
            let data = slot.as_mut_ptr().add(2).cast::<*mut BerVal>();
            assert_eq!(ldap_close_extended_op(0, 1), LDAP_PARAM_ERROR);
            assert_eq!(ldap_close_extended_op(ld, 1), LDAP_PARAM_ERROR);
            assert_eq!(
                ldap_extended_operationA(
                    ld,
                    oid,
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null_mut()
                ),
                LDAP_PARAM_ERROR
            );
            for invalid in [c"1", c"1.02", c"bad", c"1..3"] {
                assert_eq!(
                    ldap_extended_operationA(
                        ld,
                        invalid.as_ptr().cast(),
                        ptr::null(),
                        ptr::null(),
                        ptr::null(),
                        &mut id
                    ),
                    LDAP_PARAM_ERROR
                );
            }
            assert_eq!(
                ldap_extended_operation_sA(
                    ld,
                    oid,
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    name,
                    data
                ),
                LDAP_PARAM_ERROR
            );
            let start = crate::strings::to_wide_z(START_TLS_OID);
            assert_eq!(
                ldap_extended_operationW(
                    ld,
                    start.as_ptr(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    &mut id
                ),
                LDAP_NOT_SUPPORTED
            );
            let bad = BerVal {
                bv_len: 8,
                bv_val: ptr::null_mut(),
            };
            assert_eq!(
                ldap_extended_operation_sA(
                    ld,
                    oid,
                    &bad,
                    ptr::null(),
                    ptr::null(),
                    name,
                    ptr::null_mut()
                ),
                LDAP_PARAM_ERROR
            );
            let version = 2u32;
            assert_eq!(
                ldap_set_optionA(ld, LDAP_OPT_PROTOCOL_VERSION, ptr::addr_of!(version).cast()),
                LDAP_SUCCESS
            );
            assert_eq!(
                ldap_extended_operationA(ld, oid, ptr::null(), ptr::null(), ptr::null(), &mut id),
                LDAP_NOT_SUPPORTED
            );
            assert_eq!(slot, [0xe1u8; 10]);
            assert_eq!(id, 0x12345678);
            {
                let owner = session(ld).unwrap();
                let state = owner.lock().unwrap();
                assert!(
                    state.stream.is_none() && state.pending.is_empty() && state.extended.is_empty()
                );
                assert_eq!(state.next_msg_id, 1);
            }
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
        }
    }

    #[test]
    fn loopback_extended_results_are_independent_and_close_is_request_scoped() {
        unsafe {
            let (ld, mut peer) = loopback();
            let oid = c"1.2.3".as_ptr().cast();
            let mut id = u32::MAX;
            assert_eq!(
                ldap_extended_operationA(ld, oid, ptr::null(), ptr::null(), ptr::null(), &mut id),
                LDAP_SUCCESS
            );
            assert_eq!(id, 1);
            assert_eq!(
                read_request(&mut peer),
                (1, 0x77, b"\x80\x051.2.3".to_vec(), vec![])
            );
            let extra = b"\x8a\x051.3.5\x8b\x03\xff\0A";
            respond(&mut peer, id, 0x78, 0, extra);
            let mut msg = 0;
            assert_eq!(ldap_result(ld, id, 1, ptr::null(), &mut msg), 0x78);
            let mut name = ptr::null_mut();
            let mut value = ptr::null_mut();
            assert_eq!(
                ldap_parse_extended_resultW(ld, msg, &mut name, &mut value, 1),
                LDAP_SUCCESS
            );
            assert_eq!(read_text(name).unwrap(), "1.3.5");
            assert_eq!(berval_bytes(value), Some(&b"\xff\0A"[..]));
            ldap_memfreeW(name);
            ber_bvfree(value);
            // Exercise ID wrap. A completed but unclosed extension owns its ID.
            session(ld).unwrap().lock().unwrap().next_msg_id = 1;
            let pending = ldap_deleteA(ld, c"cn=A".as_ptr().cast());
            assert_eq!(pending, 2);
            assert_eq!(read_request(&mut peer).1, 0x4a);
            assert_eq!(ldap_close_extended_op(ld, pending), LDAP_PARAM_ERROR);
            assert_eq!(ldap_close_extended_op(ld, id), LDAP_SUCCESS);
            assert_eq!(ldap_close_extended_op(ld, id), LDAP_PARAM_ERROR);
            let empty = BerVal {
                bv_len: 0,
                bv_val: ptr::null_mut(),
            };
            let wide = crate::strings::to_wide_z("1.2.3");
            assert_eq!(
                ldap_extended_operationW(
                    ld,
                    wide.as_ptr(),
                    &empty,
                    ptr::null(),
                    ptr::null(),
                    &mut id
                ),
                LDAP_SUCCESS
            );
            assert_eq!(id, 3);
            assert_eq!(read_request(&mut peer).2, b"\x80\x051.2.3\x81\0");
            assert_eq!(ldap_close_extended_op(ld, id), LDAP_SUCCESS);
            assert_eq!(read_request(&mut peer), (4, 0x50, vec![3], vec![]));
            // Late replies for the cancelled ID must not mask the delete result.
            respond(&mut peer, id, 0x78, 0, extra);
            respond(&mut peer, pending, 0x6b, LDAP_NO_SUCH_OBJECT, &[]);
            assert_eq!(ldap_result(ld, pending, 1, ptr::null(), &mut msg), 0x6b);
            assert_eq!(ldap_result2error(ld, msg, 1), LDAP_NO_SUCH_OBJECT);
            let worker = std::thread::spawn(move || {
                assert_eq!(
                    read_request(&mut peer),
                    (5, 0x77, b"\x80\x051.2.3\x81\x03A\0\x80".to_vec(), vec![])
                );
                respond(&mut peer, 5, 0x78, 0, extra);
                assert_eq!(read_request(&mut peer).0, 6);
                respond(&mut peer, 6, 0x78, 0, &[]);
                assert_eq!(read_request(&mut peer).1, TAG_UNBIND_REQUEST);
            });
            let mut bytes = [b'A', 0, 0x80];
            let body = BerVal {
                bv_len: 3,
                bv_val: bytes.as_mut_ptr(),
            };
            let mut slots = [0xcau8; 18];
            let name = slots.as_mut_ptr().add(1).cast::<LPWSTR>();
            let value = slots.as_mut_ptr().add(9).cast::<*mut BerVal>();
            assert_eq!(
                ldap_extended_operation_sW(
                    ld,
                    wide.as_ptr(),
                    &body,
                    ptr::null(),
                    ptr::null(),
                    name,
                    value
                ),
                LDAP_SUCCESS
            );
            assert_eq!(read_text(name.read_unaligned()).unwrap(), "1.3.5");
            assert_eq!(berval_bytes(value.read_unaligned()), Some(&b"\xff\0A"[..]));
            ldap_memfreeW(name.read_unaligned());
            ldap_memfreeA(value.read_unaligned().cast());
            assert_eq!(
                ldap_extended_operation_sA(
                    ld,
                    oid,
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    name.cast(),
                    value
                ),
                LDAP_SUCCESS
            );
            assert!(name.read_unaligned().is_null() && value.read_unaligned().is_null());
            assert_eq!((slots[0], slots[17]), (0xca, 0xca));
            assert!(session(ld).unwrap().lock().unwrap().extended.is_empty());
            assert_eq!(ldap_unbind(ld), LDAP_SUCCESS);
            worker.join().unwrap();
        }
    }
}
