//! Read-only LDAP Compare. WinLDAP argument and return conventions follow
//! Wine 12.0-rc2 dlls/wldap32/compare.c, Copyright 2005 Hans Leidekker,
//! and dlls/wldap32/tests/parse.c, Copyright 2008 Hans Leidekker for
//! CodeWeavers and 2020 Dmitry Timoshkov. LGPL-2.1-or-later.
//! See LICENSE-LGPL-2.1.

use super::*;

const LDAP_UNDEFINED_TYPE: u32 = 0x11;

// RFC 4511 section 4.10, CompareRequest ::= [APPLICATION 14] SEQUENCE {
//     entry LDAPDN, ava AttributeValueAssertion }
// The value is binary when supplied as a BERVAL, even for the W forms.
unsafe fn compare_body<T: Copy>(
    dn: *const T,
    attr: *const T,
    value: *const T,
    data: *const BerVal,
) -> Result<Vec<u8>, u32> {
    let dn = if dn.is_null() {
        String::new()
    } else {
        read_text(dn)?
    };
    let attr = read_text(attr)?;
    // An empty string is distinct from a null attribute pointer. The
    // server can return LDAP_UNDEFINED_TYPE after accepting the request.
    if !attr.is_empty() && !search::valid_attribute(&attr) {
        return Err(LDAP_UNDEFINED_TYPE);
    }
    let text;
    let bytes = if !data.is_null() {
        berval_bytes(data).ok_or(LDAP_PARAM_ERROR)?
    } else if !value.is_null() {
        text = read_text(value)?;
        text.as_bytes()
    } else {
        &[]
    };
    if dn.len() + attr.len() + bytes.len() > MAX_BER_LEN {
        return Err(LDAP_ENCODING_ERROR);
    }
    let mut ava = ber_octet_string(attr.as_bytes());
    ava.extend_from_slice(&ber_octet_string(bytes));
    let mut body = ber_octet_string(dn.as_bytes());
    body.extend_from_slice(&ber_tlv(TAG_SEQUENCE, &ava));
    if body.len() > MAX_BER_LEN {
        return Err(LDAP_ENCODING_ERROR);
    }
    Ok(body)
}

unsafe fn compare<T: Copy>(
    ld: usize,
    dn: *const T,
    attr: *const T,
    value: *const T,
    data: *const BerVal,
    server: *const *mut LdapControl<T>,
    client: *const *mut LdapControl<T>,
    message: Option<*mut u32>,
) -> u32 {
    let owner = session(ld);
    let result = (|| {
        if owner.is_none() || message.is_some_and(|p| !guest_span(p, 1, true)) {
            return Err(LDAP_PARAM_ERROR);
        }
        // Wine tests/parse.c records distinct null-attribute errors for
        // synchronous and extended asynchronous comparisons.
        if attr.is_null() {
            return Err(if message.is_some() {
                LDAP_NO_MEMORY
            } else {
                LDAP_UNDEFINED_TYPE
            });
        }
        let body = compare_body(dn, attr, value, data)?;
        if read_controls(client)?.iter().any(|c| c.critical) {
            return Err(LDAP_NOT_SUPPORTED);
        }
        let server = (!server.is_null())
            .then(|| read_controls(server))
            .transpose()?;
        if let Some(out) = message {
            let id = send_request(ld, TAG_COMPARE_REQUEST, &body, server.as_deref())?;
            out.write_unaligned(id);
            Ok(LDAP_SUCCESS)
        } else {
            let reply = sync_request(ld, TAG_COMPARE_REQUEST, &body, server.as_deref(), None)?;
            // COMPARE_FALSE (5) and COMPARE_TRUE (6) are LDAP result codes.
            Ok(reply.result.ok_or(LDAP_DECODING_ERROR)?.code)
        }
    })();
    let code = result.unwrap_or_else(|err| err);
    set_ldap_error(ld, code);
    code
}

unsafe fn compare_id<T: Copy>(ld: usize, dn: *const T, attr: *const T, value: *const T) -> u32 {
    let mut id = u32::MAX;
    compare(
        ld,
        dn,
        attr,
        value,
        ptr::null(),
        ptr::null(),
        ptr::null(),
        Some(&mut id),
    );
    id
}

pub unsafe extern "win64" fn ldap_compareA(
    ld: usize,
    dn: LPCSTR,
    attr: LPCSTR,
    value: LPCSTR,
) -> u32 {
    compare_id(ld, dn, attr, value)
}

pub unsafe extern "win64" fn ldap_compareW(
    ld: usize,
    dn: LPCWSTR,
    attr: LPCWSTR,
    value: LPCWSTR,
) -> u32 {
    compare_id(ld, dn, attr, value)
}

pub unsafe extern "win64" fn ldap_compare_sA(
    ld: usize,
    dn: LPCSTR,
    attr: LPCSTR,
    value: LPCSTR,
) -> u32 {
    compare(
        ld,
        dn,
        attr,
        value,
        ptr::null(),
        ptr::null(),
        ptr::null(),
        None,
    )
}

pub unsafe extern "win64" fn ldap_compare_sW(
    ld: usize,
    dn: LPCWSTR,
    attr: LPCWSTR,
    value: LPCWSTR,
) -> u32 {
    compare(
        ld,
        dn,
        attr,
        value,
        ptr::null(),
        ptr::null(),
        ptr::null(),
        None,
    )
}

pub unsafe extern "win64" fn ldap_compare_extA(
    ld: usize,
    dn: LPCSTR,
    attr: LPCSTR,
    value: LPCSTR,
    data: *const BerVal,
    server: *const *mut LdapControl<u8>,
    client: *const *mut LdapControl<u8>,
    message: *mut u32,
) -> u32 {
    compare(ld, dn, attr, value, data, server, client, Some(message))
}

pub unsafe extern "win64" fn ldap_compare_extW(
    ld: usize,
    dn: LPCWSTR,
    attr: LPCWSTR,
    value: LPCWSTR,
    data: *const BerVal,
    server: *const *mut LdapControl<u16>,
    client: *const *mut LdapControl<u16>,
    message: *mut u32,
) -> u32 {
    compare(ld, dn, attr, value, data, server, client, Some(message))
}

pub unsafe extern "win64" fn ldap_compare_ext_sA(
    ld: usize,
    dn: LPCSTR,
    attr: LPCSTR,
    value: LPCSTR,
    data: *const BerVal,
    server: *const *mut LdapControl<u8>,
    client: *const *mut LdapControl<u8>,
) -> u32 {
    compare(ld, dn, attr, value, data, server, client, None)
}

pub unsafe extern "win64" fn ldap_compare_ext_sW(
    ld: usize,
    dn: LPCWSTR,
    attr: LPCWSTR,
    value: LPCWSTR,
    data: *const BerVal,
    server: *const *mut LdapControl<u16>,
    client: *const *mut LdapControl<u16>,
) -> u32 {
    compare(ld, dn, attr, value, data, server, client, None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compare_preserves_utf8_and_binary_assertions() {
        unsafe {
            let attr = crate::strings::to_wide_z("cn");
            let value = crate::strings::to_wide_z("Zoë");
            let narrow = compare_body(
                ptr::null(),
                c"cn".as_ptr().cast::<u8>(),
                c"Zoë".as_ptr().cast(),
                ptr::null(),
            )
            .unwrap();
            let wide =
                compare_body(ptr::null(), attr.as_ptr(), value.as_ptr(), ptr::null()).unwrap();
            assert_eq!(narrow, wide);
            assert_eq!(wide, b"\x04\x00\x30\x0a\x04\x02cn\x04\x04Zo\xc3\xab");

            let mut raw = [0xabu8; 18];
            let data = raw.as_mut_ptr().add(1).cast::<BerVal>();
            let mut binary = [0, 0x80, 0xff];
            data.write_unaligned(BerVal {
                bv_len: 3,
                bv_val: binary.as_mut_ptr(),
            });
            let result = compare_body(ptr::null(), attr.as_ptr(), value.as_ptr(), data).unwrap();
            assert_eq!(result, b"\x04\x00\x30\x09\x04\x02cn\x04\x03\x00\x80\xff");
            assert_eq!((raw[0], raw[17]), (0xab, 0xab));
            data.write_unaligned(BerVal {
                bv_len: 3,
                bv_val: ptr::null_mut(),
            });
            assert_eq!(
                compare_body(ptr::null(), attr.as_ptr(), value.as_ptr(), data),
                Err(LDAP_PARAM_ERROR)
            );
            let empty = compare_body(
                ptr::null(),
                c"".as_ptr().cast::<u8>(),
                ptr::null(),
                ptr::null(),
            )
            .unwrap();
            assert_eq!(empty, b"\x04\x00\x30\x04\x04\x00\x04\x00");
        }
    }

    #[test]
    fn invalid_comparisons_do_not_allocate_or_publish_a_request() {
        unsafe {
            let ld = ldap_initW(ptr::null(), 0);
            assert_ne!(ld, 0);
            let mut slot = [0x56u8; 6];
            let output = slot.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                ldap_compareA(0, ptr::null(), ptr::null(), ptr::null()),
                u32::MAX
            );
            assert_eq!(
                ldap_compareW(ld, ptr::null(), ptr::null(), ptr::null()),
                u32::MAX
            );
            assert_eq!(
                ldap_compare_sA(ld, ptr::null(), ptr::null(), ptr::null()),
                LDAP_UNDEFINED_TYPE
            );
            assert_eq!(
                ldap_compare_extA(
                    ld,
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    output
                ),
                LDAP_NO_MEMORY
            );
            assert_eq!(
                ldap_compare_extW(
                    ld,
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null_mut()
                ),
                LDAP_PARAM_ERROR
            );

            let client = alloc_controls::<u8>(&[Control {
                oid: "1.2.3".into(),
                critical: true,
                value: None,
            }]);
            assert!(!client.is_null());
            assert_eq!(
                ldap_compare_extA(
                    ld,
                    ptr::null(),
                    c"cn".as_ptr().cast(),
                    ptr::null(),
                    ptr::null(),
                    ptr::null(),
                    client,
                    output
                ),
                LDAP_NOT_SUPPORTED
            );
            assert_eq!(slot, [0x56u8; 6]);
            assert_eq!(LdapGetLastError(), LDAP_NOT_SUPPORTED);
            assert_eq!(session(ld).unwrap().lock().unwrap().next_msg_id, 1);
            ldap_controls_freeA(client);
            ldap_unbind(ld);
        }
    }

    #[test]
    fn compare_signatures_and_wine_ordinals() {
        type Simple<T> = unsafe extern "win64" fn(usize, *const T, *const T, *const T) -> u32;
        type Extended<T> = unsafe extern "win64" fn(
            usize,
            *const T,
            *const T,
            *const T,
            *const BerVal,
            *const *mut LdapControl<T>,
            *const *mut LdapControl<T>,
            *mut u32,
        ) -> u32;
        type Sync<T> = unsafe extern "win64" fn(
            usize,
            *const T,
            *const T,
            *const T,
            *const BerVal,
            *const *mut LdapControl<T>,
            *const *mut LdapControl<T>,
        ) -> u32;
        let a: Simple<u8> = ldap_compareA;
        let w: Simple<u16> = ldap_compareW;
        let sa: Simple<u8> = ldap_compare_sA;
        let sw: Simple<u16> = ldap_compare_sW;
        let ea: Extended<u8> = ldap_compare_extA;
        let ew: Extended<u16> = ldap_compare_extW;
        let esa: Sync<u8> = ldap_compare_ext_sA;
        let esw: Sync<u16> = ldap_compare_ext_sW;
        for (ord, f) in [
            (19, a as *const ()),
            (75, a as *const ()),
            (76, w as *const ()),
            (52, sa as *const ()),
            (86, sa as *const ()),
            (87, sw as *const ()),
            (78, ea as *const ()),
            (80, ea as *const ()),
            (81, ew as *const ()),
            (83, esa as *const ()),
            (84, esa as *const ()),
            (85, esw as *const ()),
        ] {
            assert_eq!(crate::lookup_ordinal("wldap32.dll", ord), Some(f));
        }
    }
}
