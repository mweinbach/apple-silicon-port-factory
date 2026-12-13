//! RFC 4511 §§4.6–4.9 updates. WinLDAP entry points and aliases follow
//! Wine 12.0-rc2 include/winldap.h and dlls/wldap32/{add,modify,delete,
//! modrdn,rename}.c, Copyright 2005 Hans Leidekker. Null DN and empty-list
//! behavior follows dlls/wldap32/tests/parse.c, Copyright 2008 Hans Leidekker
//! for CodeWeavers and 2020 Dmitry Timoshkov. LGPL-2.1-or-later.
//! See LICENSE-LGPL-2.1.

use super::*;

const LDAP_MOD_DELETE: u32 = 1;
const LDAP_MOD_REPLACE: u32 = 2;
const LDAP_MOD_BVALUES: u32 = 0x80;

#[repr(C)]
pub struct LdapMod<T> {
    pub mod_op: u32,
    pub mod_type: *const T,
    pub mod_vals: LdapModValues<T>,
}

#[repr(C)]
pub union LdapModValues<T> {
    pub strings: *const *const T,
    pub binary: *const *const BerVal,
}

const _: () = {
    assert!(std::mem::size_of::<LdapMod<u8>>() == 24);
    assert!(std::mem::size_of::<LdapMod<u16>>() == 24);
    assert!(std::mem::offset_of!(LdapMod<u8>, mod_type) == 8);
    assert!(std::mem::offset_of!(LdapMod<u16>, mod_vals) == 16);
};

enum Update<T> {
    Add(*const *const LdapMod<T>),
    Modify(*const *const LdapMod<T>),
    Delete,
    Rename {
        rdn: *const T,
        parent: *const T,
        delete_old: i32,
    },
}

unsafe fn list_len<T>(p: *const *const T) -> Result<usize, u32> {
    if p.is_null() {
        return Ok(0);
    }
    terminated_len(p, MAX_BER_LEN, |item| item.is_null()).ok_or(LDAP_PARAM_ERROR)
}

// Only BVALUES is significant for AddRequest. For ModifyRequest send one
// ordered change per LDAPMod. Do not convert a missing replacement into an
// empty SET, which could remove the whole attribute on an RFC 4511 server.
unsafe fn changes<T: Copy>(list: *const *const LdapMod<T>, adding: bool) -> Result<Vec<u8>, u32> {
    let mut out = Vec::new();
    for i in 0..list_len(list)? {
        let item = list.wrapping_add(i).read_unaligned();
        if !guest_span(item, 1, false) {
            return Err(LDAP_PARAM_ERROR);
        }
        let item = item.read_unaligned();
        let op = item.mod_op & !LDAP_MOD_BVALUES;
        if !adding && op > LDAP_MOD_REPLACE {
            return Err(LDAP_PARAM_ERROR);
        }
        let name = read_text(item.mod_type)?;
        // WinLDAP accepts the empty string and leaves the server to report
        // the schema error. A missing mod_type is a local parameter error.
        if !name.is_empty() && !search::valid_attribute(&name) {
            return Err(LDAP_UNDEFINED_TYPE);
        }
        let mut values = Vec::new();
        if item.mod_op & LDAP_MOD_BVALUES != 0 {
            let binary = item.mod_vals.binary;
            for j in 0..list_len(binary)? {
                let bv = binary.wrapping_add(j).read_unaligned();
                if !guest_span(bv, 1, false) {
                    return Err(LDAP_PARAM_ERROR);
                }
                let value = bv.read_unaligned();
                if adding && value.bv_val.is_null() {
                    return Err(LDAP_PARAM_ERROR);
                }
                let bytes =
                    guest_bytes(value.bv_val, value.bv_len as usize).ok_or(LDAP_PARAM_ERROR)?;
                push_tlv(&mut values, TAG_OCTET_STRING, bytes)?;
            }
        } else {
            let strings = item.mod_vals.strings;
            for j in 0..list_len(strings)? {
                let value = read_text(strings.wrapping_add(j).read_unaligned())?;
                push_tlv(&mut values, TAG_OCTET_STRING, value.as_bytes())?;
            }
        }
        if values.is_empty() && (adding || op != LDAP_MOD_DELETE) {
            return Err(LDAP_PARAM_ERROR);
        }
        let mut attribute = Vec::new();
        push_tlv(&mut attribute, TAG_OCTET_STRING, name.as_bytes())?;
        push_tlv(&mut attribute, TAG_SET, &values)?;
        if adding {
            push_tlv(&mut out, TAG_SEQUENCE, &attribute)?;
        } else {
            let mut change = ber_enumerated(op.into());
            push_tlv(&mut change, TAG_SEQUENCE, &attribute)?;
            push_tlv(&mut out, TAG_SEQUENCE, &change)?;
        }
    }
    Ok(out)
}

unsafe fn update_body<T: Copy>(
    version: u32,
    dn: *const T,
    operation: Update<T>,
) -> Result<(u8, Vec<u8>), u32> {
    let name = if dn.is_null() {
        String::new()
    } else {
        read_text(dn)?
    };
    if name.len() > MAX_BER_LEN {
        return Err(LDAP_ENCODING_ERROR);
    }
    // DelRequest replaces the tag of the LDAPDN itself.
    let mut body = Vec::new();
    if !matches!(operation, Update::Delete) {
        push_tlv(&mut body, TAG_OCTET_STRING, name.as_bytes())?;
    }
    let tag = match operation {
        Update::Add(list) | Update::Modify(list) => {
            let adding = matches!(operation, Update::Add(_));
            push_tlv(&mut body, TAG_SEQUENCE, &changes(list, adding)?)?;
            if adding {
                TAG_ADD_REQUEST
            } else {
                TAG_MODIFY_REQUEST
            }
        }
        Update::Rename {
            rdn,
            parent,
            delete_old,
        } => {
            let rdn = read_text(rdn)?;
            push_tlv(&mut body, TAG_OCTET_STRING, rdn.as_bytes())?;
            append(&mut body, &ber_boolean(delete_old != 0))?;
            if !parent.is_null() {
                if version < 3 {
                    return Err(LDAP_NOT_SUPPORTED);
                }
                // An empty newSuperior means the root. NULL preserves the parent.
                push_tlv(&mut body, 0x80, read_text(parent)?.as_bytes())?;
            }
            TAG_MODDN_REQUEST
        }
        Update::Delete => return Ok((TAG_DELETE_REQUEST, name.into_bytes())),
    };
    Ok((tag, body))
}

unsafe fn update<T: Copy>(
    ld: usize,
    dn: *const T,
    operation: Update<T>,
    server: *const *mut LdapControl<T>,
    client: *const *mut LdapControl<T>,
    message: Option<*mut u32>,
) -> u32 {
    request_status(ld, |state| {
        if message.is_some_and(|out| !guest_span(out, 1, true)) {
            return Err(LDAP_PARAM_ERROR);
        }
        let (tag, body) = update_body(state.protocol_version, dn, operation)?;
        let controls = operation_controls(server, client)?;
        if let Some(out) = message {
            let id = state.submit(tag, &body, controls.as_deref(), None)?;
            out.write_unaligned(id);
            Ok(LDAP_SUCCESS)
        } else {
            let reply = state.sync(ld, tag, &body, controls.as_deref(), None)?;
            Ok(reply.result.ok_or(LDAP_DECODING_ERROR)?.code)
        }
    })
}

unsafe fn update_id<T: Copy>(ld: usize, dn: *const T, operation: Update<T>) -> u32 {
    let mut id = u32::MAX;
    update(ld, dn, operation, ptr::null(), ptr::null(), Some(&mut id));
    id
}

pub unsafe extern "win64" fn ldap_addA(
    ld: usize,
    dn: LPCSTR,
    mods: *const *const LdapMod<u8>,
) -> u32 {
    update_id(ld, dn, Update::Add(mods))
}

pub unsafe extern "win64" fn ldap_addW(
    ld: usize,
    dn: LPCWSTR,
    mods: *const *const LdapMod<u16>,
) -> u32 {
    update_id(ld, dn, Update::Add(mods))
}

pub unsafe extern "win64" fn ldap_add_sA(
    ld: usize,
    dn: LPCSTR,
    mods: *const *const LdapMod<u8>,
) -> u32 {
    update(ld, dn, Update::Add(mods), ptr::null(), ptr::null(), None)
}

pub unsafe extern "win64" fn ldap_add_sW(
    ld: usize,
    dn: LPCWSTR,
    mods: *const *const LdapMod<u16>,
) -> u32 {
    update(ld, dn, Update::Add(mods), ptr::null(), ptr::null(), None)
}

pub unsafe extern "win64" fn ldap_add_extA(
    ld: usize,
    dn: LPCSTR,
    mods: *const *const LdapMod<u8>,
    server: *const *mut LdapControl<u8>,
    client: *const *mut LdapControl<u8>,
    message: *mut u32,
) -> u32 {
    update(ld, dn, Update::Add(mods), server, client, Some(message))
}

pub unsafe extern "win64" fn ldap_add_extW(
    ld: usize,
    dn: LPCWSTR,
    mods: *const *const LdapMod<u16>,
    server: *const *mut LdapControl<u16>,
    client: *const *mut LdapControl<u16>,
    message: *mut u32,
) -> u32 {
    update(ld, dn, Update::Add(mods), server, client, Some(message))
}

pub unsafe extern "win64" fn ldap_add_ext_sA(
    ld: usize,
    dn: LPCSTR,
    mods: *const *const LdapMod<u8>,
    server: *const *mut LdapControl<u8>,
    client: *const *mut LdapControl<u8>,
) -> u32 {
    update(ld, dn, Update::Add(mods), server, client, None)
}

pub unsafe extern "win64" fn ldap_add_ext_sW(
    ld: usize,
    dn: LPCWSTR,
    mods: *const *const LdapMod<u16>,
    server: *const *mut LdapControl<u16>,
    client: *const *mut LdapControl<u16>,
) -> u32 {
    update(ld, dn, Update::Add(mods), server, client, None)
}

pub unsafe extern "win64" fn ldap_modifyA(
    ld: usize,
    dn: LPCSTR,
    mods: *const *const LdapMod<u8>,
) -> u32 {
    update_id(ld, dn, Update::Modify(mods))
}

pub unsafe extern "win64" fn ldap_modifyW(
    ld: usize,
    dn: LPCWSTR,
    mods: *const *const LdapMod<u16>,
) -> u32 {
    update_id(ld, dn, Update::Modify(mods))
}

pub unsafe extern "win64" fn ldap_modify_sA(
    ld: usize,
    dn: LPCSTR,
    mods: *const *const LdapMod<u8>,
) -> u32 {
    update(ld, dn, Update::Modify(mods), ptr::null(), ptr::null(), None)
}

pub unsafe extern "win64" fn ldap_modify_sW(
    ld: usize,
    dn: LPCWSTR,
    mods: *const *const LdapMod<u16>,
) -> u32 {
    update(ld, dn, Update::Modify(mods), ptr::null(), ptr::null(), None)
}

pub unsafe extern "win64" fn ldap_modify_extA(
    ld: usize,
    dn: LPCSTR,
    mods: *const *const LdapMod<u8>,
    server: *const *mut LdapControl<u8>,
    client: *const *mut LdapControl<u8>,
    message: *mut u32,
) -> u32 {
    update(ld, dn, Update::Modify(mods), server, client, Some(message))
}

pub unsafe extern "win64" fn ldap_modify_extW(
    ld: usize,
    dn: LPCWSTR,
    mods: *const *const LdapMod<u16>,
    server: *const *mut LdapControl<u16>,
    client: *const *mut LdapControl<u16>,
    message: *mut u32,
) -> u32 {
    update(ld, dn, Update::Modify(mods), server, client, Some(message))
}

pub unsafe extern "win64" fn ldap_modify_ext_sA(
    ld: usize,
    dn: LPCSTR,
    mods: *const *const LdapMod<u8>,
    server: *const *mut LdapControl<u8>,
    client: *const *mut LdapControl<u8>,
) -> u32 {
    update(ld, dn, Update::Modify(mods), server, client, None)
}

pub unsafe extern "win64" fn ldap_modify_ext_sW(
    ld: usize,
    dn: LPCWSTR,
    mods: *const *const LdapMod<u16>,
    server: *const *mut LdapControl<u16>,
    client: *const *mut LdapControl<u16>,
) -> u32 {
    update(ld, dn, Update::Modify(mods), server, client, None)
}

pub unsafe extern "win64" fn ldap_deleteA(ld: usize, dn: LPCSTR) -> u32 {
    update_id(ld, dn, Update::Delete)
}

pub unsafe extern "win64" fn ldap_deleteW(ld: usize, dn: LPCWSTR) -> u32 {
    update_id(ld, dn, Update::Delete)
}

pub unsafe extern "win64" fn ldap_delete_sA(ld: usize, dn: LPCSTR) -> u32 {
    update(ld, dn, Update::Delete, ptr::null(), ptr::null(), None)
}

pub unsafe extern "win64" fn ldap_delete_sW(ld: usize, dn: LPCWSTR) -> u32 {
    update(ld, dn, Update::Delete, ptr::null(), ptr::null(), None)
}

pub unsafe extern "win64" fn ldap_delete_extA(
    ld: usize,
    dn: LPCSTR,
    server: *const *mut LdapControl<u8>,
    client: *const *mut LdapControl<u8>,
    message: *mut u32,
) -> u32 {
    update(ld, dn, Update::Delete, server, client, Some(message))
}

pub unsafe extern "win64" fn ldap_delete_extW(
    ld: usize,
    dn: LPCWSTR,
    server: *const *mut LdapControl<u16>,
    client: *const *mut LdapControl<u16>,
    message: *mut u32,
) -> u32 {
    update(ld, dn, Update::Delete, server, client, Some(message))
}

pub unsafe extern "win64" fn ldap_delete_ext_sA(
    ld: usize,
    dn: LPCSTR,
    server: *const *mut LdapControl<u8>,
    client: *const *mut LdapControl<u8>,
) -> u32 {
    update(ld, dn, Update::Delete, server, client, None)
}

pub unsafe extern "win64" fn ldap_delete_ext_sW(
    ld: usize,
    dn: LPCWSTR,
    server: *const *mut LdapControl<u16>,
    client: *const *mut LdapControl<u16>,
) -> u32 {
    update(ld, dn, Update::Delete, server, client, None)
}

pub unsafe extern "win64" fn ldap_modrdnA(ld: usize, dn: LPCSTR, rdn: LPCSTR) -> u32 {
    ldap_modrdn2A(ld, dn, rdn, 1)
}

pub unsafe extern "win64" fn ldap_modrdnW(ld: usize, dn: LPCWSTR, rdn: LPCWSTR) -> u32 {
    ldap_modrdn2W(ld, dn, rdn, 1)
}

pub unsafe extern "win64" fn ldap_modrdn_sA(ld: usize, dn: LPCSTR, rdn: LPCSTR) -> u32 {
    ldap_modrdn2_sA(ld, dn, rdn, 1)
}

pub unsafe extern "win64" fn ldap_modrdn_sW(ld: usize, dn: LPCWSTR, rdn: LPCWSTR) -> u32 {
    ldap_modrdn2_sW(ld, dn, rdn, 1)
}

pub unsafe extern "win64" fn ldap_modrdn2A(
    ld: usize,
    dn: LPCSTR,
    rdn: LPCSTR,
    delete_old: i32,
) -> u32 {
    update_id(
        ld,
        dn,
        Update::Rename {
            rdn,
            parent: ptr::null(),
            delete_old,
        },
    )
}

pub unsafe extern "win64" fn ldap_modrdn2W(
    ld: usize,
    dn: LPCWSTR,
    rdn: LPCWSTR,
    delete_old: i32,
) -> u32 {
    update_id(
        ld,
        dn,
        Update::Rename {
            rdn,
            parent: ptr::null(),
            delete_old,
        },
    )
}

pub unsafe extern "win64" fn ldap_modrdn2_sA(
    ld: usize,
    dn: LPCSTR,
    rdn: LPCSTR,
    delete_old: i32,
) -> u32 {
    update(
        ld,
        dn,
        Update::Rename {
            rdn,
            parent: ptr::null(),
            delete_old,
        },
        ptr::null(),
        ptr::null(),
        None,
    )
}

pub unsafe extern "win64" fn ldap_modrdn2_sW(
    ld: usize,
    dn: LPCWSTR,
    rdn: LPCWSTR,
    delete_old: i32,
) -> u32 {
    update(
        ld,
        dn,
        Update::Rename {
            rdn,
            parent: ptr::null(),
            delete_old,
        },
        ptr::null(),
        ptr::null(),
        None,
    )
}

pub unsafe extern "win64" fn ldap_rename_extA(
    ld: usize,
    dn: LPCSTR,
    rdn: LPCSTR,
    parent: LPCSTR,
    delete_old: i32,
    server: *const *mut LdapControl<u8>,
    client: *const *mut LdapControl<u8>,
    message: *mut u32,
) -> u32 {
    update(
        ld,
        dn,
        Update::Rename {
            rdn,
            parent,
            delete_old,
        },
        server,
        client,
        Some(message),
    )
}

pub unsafe extern "win64" fn ldap_rename_extW(
    ld: usize,
    dn: LPCWSTR,
    rdn: LPCWSTR,
    parent: LPCWSTR,
    delete_old: i32,
    server: *const *mut LdapControl<u16>,
    client: *const *mut LdapControl<u16>,
    message: *mut u32,
) -> u32 {
    update(
        ld,
        dn,
        Update::Rename {
            rdn,
            parent,
            delete_old,
        },
        server,
        client,
        Some(message),
    )
}

pub unsafe extern "win64" fn ldap_rename_ext_sA(
    ld: usize,
    dn: LPCSTR,
    rdn: LPCSTR,
    parent: LPCSTR,
    delete_old: i32,
    server: *const *mut LdapControl<u8>,
    client: *const *mut LdapControl<u8>,
) -> u32 {
    update(
        ld,
        dn,
        Update::Rename {
            rdn,
            parent,
            delete_old,
        },
        server,
        client,
        None,
    )
}

pub unsafe extern "win64" fn ldap_rename_ext_sW(
    ld: usize,
    dn: LPCWSTR,
    rdn: LPCWSTR,
    parent: LPCWSTR,
    delete_old: i32,
    server: *const *mut LdapControl<u16>,
    client: *const *mut LdapControl<u16>,
) -> u32 {
    update(
        ld,
        dn,
        Update::Rename {
            rdn,
            parent,
            delete_old,
        },
        server,
        client,
        None,
    )
}

#[cfg(test)]
mod tests {
    use super::super::tests::{loopback, read_request, respond};
    use super::*;

    #[test]
    fn unaligned_wide_and_binary_values_use_the_selected_union_member() {
        unsafe {
            let mut text = [0xa5u8; 8];
            let value = text.as_mut_ptr().add(1).cast::<u16>();
            for (index, unit) in [0x5a, 0xe9, 0].into_iter().enumerate() {
                value.wrapping_add(index).write_unaligned(unit);
            }
            let text_values = [value.cast_const(), ptr::null()];
            let name = crate::strings::to_wide_z("cn");
            let mut record = [0xccu8; 26];
            let item = record.as_mut_ptr().add(1).cast::<LdapMod<u16>>();
            item.write_unaligned(LdapMod {
                mod_op: LDAP_MOD_REPLACE,
                mod_type: name.as_ptr(),
                mod_vals: LdapModValues {
                    strings: text_values.as_ptr(),
                },
            });
            let mut raw_list = [0xabu8; 18];
            let list = raw_list.as_mut_ptr().add(1).cast::<*const LdapMod<u16>>();
            list.write_unaligned(item);
            list.wrapping_add(1).write_unaligned(ptr::null());
            // Add ignores the replacement opcode. Modify encloses the same
            // attribute in a change record with an ENUMERATED operation.
            assert_eq!(
                changes(list, true).unwrap(),
                b"\x30\x0b\x04\x02cn\x31\x05\x04\x03Z\xc3\xa9"
            );
            assert_eq!(
                changes(list, false).unwrap(),
                b"\x30\x10\x0a\x01\x02\x30\x0b\x04\x02cn\x31\x05\x04\x03Z\xc3\xa9"
            );

            let mut bytes = [0xff, 0, 0x80];
            let mut data = [0xccu8; 18];
            let bv = data.as_mut_ptr().add(1).cast::<BerVal>();
            bv.write_unaligned(BerVal {
                bv_len: 3,
                bv_val: bytes.as_mut_ptr(),
            });
            let binary = [bv.cast_const(), ptr::null()];
            item.write_unaligned(LdapMod {
                mod_op: LDAP_MOD_DELETE | LDAP_MOD_BVALUES,
                mod_type: name.as_ptr(),
                mod_vals: LdapModValues {
                    binary: binary.as_ptr(),
                },
            });
            assert_eq!(
                changes(list, false).unwrap(),
                b"\x30\x10\x0a\x01\x01\x30\x0b\x04\x02cn\x31\x05\x04\x03\xff\0\x80"
            );
            bv.write_unaligned(BerVal {
                bv_len: 1,
                bv_val: ptr::null_mut(),
            });
            assert_eq!(changes(list, false), Err(LDAP_PARAM_ERROR));
            assert_eq!((text[0], text[7]), (0xa5, 0xa5));
            assert_eq!((record[0], record[25]), (0xcc, 0xcc));
            assert_eq!((raw_list[0], raw_list[17]), (0xab, 0xab));
            assert_eq!((data[0], data[17]), (0xcc, 0xcc));
        }
    }

    #[test]
    fn empty_change_lists_and_absent_modification_values_are_distinct() {
        unsafe {
            let empty = ptr::null::<u8>();
            assert_eq!(
                update_body(3, empty, Update::Add(ptr::null())).unwrap(),
                (0x68, b"\x04\0\x30\0".to_vec())
            );
            assert_eq!(
                update_body(3, empty, Update::Modify(ptr::null())).unwrap(),
                (0x66, b"\x04\0\x30\0".to_vec())
            );
            let mut op = LdapMod::<u8> {
                mod_op: LDAP_MOD_DELETE,
                mod_type: c"sn".as_ptr().cast(),
                mod_vals: LdapModValues {
                    strings: ptr::null(),
                },
            };
            let list = [ptr::addr_of_mut!(op).cast_const(), ptr::null()];
            assert_eq!(
                changes(list.as_ptr(), false).unwrap(),
                b"\x30\x0b\x0a\x01\x01\x30\x06\x04\x02sn\x31\0"
            );
            assert_eq!(changes(list.as_ptr(), true), Err(LDAP_PARAM_ERROR));
            for opcode in [0, LDAP_MOD_REPLACE, 3, u32::MAX] {
                op.mod_op = opcode;
                assert_eq!(changes(list.as_ptr(), false), Err(LDAP_PARAM_ERROR));
            }
            let allocated = crate::heap::alloc(8, false).cast::<*const LdapMod<u8>>();
            allocated.write_unaligned(&op);
            // No terminator inside this guest allocation.
            assert_eq!(changes(allocated, false), Err(LDAP_PARAM_ERROR));
            crate::heap::free(allocated.cast());
        }
    }

    #[test]
    fn invalid_updates_keep_the_message_slot_and_connection_untouched() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let dn = c"cn=A".as_ptr().cast();
            let mut id = 0x12345678;
            assert_eq!(ldap_addA(0, dn, ptr::null()), u32::MAX);
            assert_eq!(ldap_delete_sW(0, ptr::null()), LDAP_PARAM_ERROR);
            assert_eq!(
                ldap_delete_extA(ld, dn, ptr::null(), ptr::null(), ptr::null_mut()),
                LDAP_PARAM_ERROR
            );
            assert_eq!(ldap_modrdnA(ld, dn, ptr::null()), u32::MAX);
            assert_eq!(LdapGetLastError(), LDAP_PARAM_ERROR);
            assert_eq!(
                ldap_modrdn2_sW(ld, ptr::null(), ptr::null(), 1),
                LDAP_PARAM_ERROR
            );
            let bad = LdapMod {
                mod_op: 4,
                mod_type: c"cn".as_ptr().cast(),
                mod_vals: LdapModValues {
                    strings: ptr::null(),
                },
            };
            let list = [ptr::addr_of!(bad), ptr::null()];
            assert_eq!(
                ldap_modify_extA(ld, dn, list.as_ptr(), ptr::null(), ptr::null(), &mut id),
                LDAP_PARAM_ERROR
            );
            let client = alloc_controls::<u8>(&[Control {
                oid: "1.2.3".to_owned(),
                critical: true,
                value: None,
            }]);
            assert!(!client.is_null());
            assert_eq!(
                ldap_add_extA(ld, dn, ptr::null(), ptr::null(), client, &mut id),
                LDAP_NOT_SUPPORTED
            );
            let version = 2u32;
            assert_eq!(
                ldap_set_optionA(ld, LDAP_OPT_PROTOCOL_VERSION, ptr::addr_of!(version).cast()),
                LDAP_SUCCESS
            );
            // LDAPv2 cannot send a critical server control. The session
            // header and output slot must stay unchanged on local rejection.
            assert_eq!(
                ldap_delete_extA(ld, dn, client, ptr::null(), &mut id),
                if is_offline() {
                    LDAP_SERVER_DOWN
                } else {
                    LDAP_NOT_SUPPORTED
                }
            );
            ldap_controls_freeA(client);
            assert_eq!(
                ldap_rename_extA(
                    ld,
                    dn,
                    dn,
                    c"".as_ptr().cast(),
                    0,
                    ptr::null(),
                    ptr::null(),
                    &mut id
                ),
                LDAP_NOT_SUPPORTED
            );
            assert_eq!(LdapGetLastError(), LDAP_NOT_SUPPORTED);
            assert_eq!(id, 0x12345678);
            {
                let owner = session(ld).unwrap();
                let state = owner.lock().unwrap();
                assert!(state.pending.is_empty() && state.stream.is_none());
                assert_eq!(state.next_msg_id, 1);
            }
            assert_eq!(ldap_unbind(ld), LDAP_SUCCESS);
        }
    }

    #[test]
    fn loopback_updates_preserve_ids_controls_and_server_errors() {
        unsafe {
            let (ld, mut peer) = loopback();
            let dn = c"cn=A".as_ptr().cast();
            let wide = crate::strings::to_wide_z("cn=A");
            let values = [c"A".as_ptr().cast(), ptr::null()];
            let attribute = LdapMod {
                mod_op: 0,
                mod_type: c"cn".as_ptr().cast(),
                mod_vals: LdapModValues {
                    strings: values.as_ptr(),
                },
            };
            let attrs = [ptr::addr_of!(attribute), ptr::null()];
            let control = Control {
                oid: "1.2.3".to_owned(),
                critical: true,
                value: Some(vec![0, 0xff]),
            };
            let server = alloc_controls::<u8>(std::slice::from_ref(&control));
            assert!(!server.is_null());
            let mut slot = [0xeeu8; 6];
            let message = slot.as_mut_ptr().add(1).cast::<u32>();
            assert_eq!(
                ldap_add_extA(ld, dn, attrs.as_ptr(), server, ptr::null(), message),
                LDAP_SUCCESS
            );
            assert_eq!(slot, [0xee, 1, 0, 0, 0, 0xee]);
            ldap_controls_freeA(server);
            let (id, tag, body, ctrls) = read_request(&mut peer);
            assert_eq!((id, tag), (1, 0x68));
            assert_eq!(
                body,
                b"\x04\x04cn=A\x30\x0b\x30\x09\x04\x02cn\x31\x03\x04\x01A"
            );
            assert_eq!(ctrls, [control]);

            assert_eq!(ldap_modifyA(ld, dn, attrs.as_ptr()), 2);
            let (id, tag, body, _) = read_request(&mut peer);
            assert_eq!((id, tag), (2, 0x66));
            assert_eq!(
                body,
                b"\x04\x04cn=A\x30\x10\x30\x0e\x0a\x01\0\x30\x09\x04\x02cn\x31\x03\x04\x01A"
            );
            assert_eq!(ldap_deleteW(ld, wide.as_ptr()), 3);
            assert_eq!(read_request(&mut peer), (3, 0x4a, b"cn=A".to_vec(), vec![]));
            let rdn = c"cn=B".as_ptr().cast();
            assert_eq!(ldap_modrdnA(ld, dn, rdn), 4);
            assert_eq!(
                read_request(&mut peer),
                (
                    4,
                    0x6c,
                    b"\x04\x04cn=A\x04\x04cn=B\x01\x01\xff".to_vec(),
                    vec![]
                )
            );
            assert_eq!(ldap_modrdn2A(ld, dn, rdn, 0), 5);
            assert_eq!(
                read_request(&mut peer),
                (
                    5,
                    0x6c,
                    b"\x04\x04cn=A\x04\x04cn=B\x01\x01\0".to_vec(),
                    vec![]
                )
            );
            let worker = std::thread::spawn(move || {
                let (id, tag, body, _) = read_request(&mut peer);
                assert_eq!((id, tag), (6, 0x6c));
                assert_eq!(body, b"\x04\x04cn=A\x04\x04cn=B\x01\x01\xff\x80\0");
                for (n, reply, status) in [
                    (3, 0x6b, LDAP_NO_SUCH_OBJECT),
                    (1, 0x69, 0x44),
                    (4, 0x6d, 0),
                    (2, 0x67, 0),
                    (5, 0x6d, LDAP_UNWILLING_TO_PERFORM),
                    (6, 0x6d, LDAP_INSUFFICIENT_RIGHTS),
                ] {
                    respond(&mut peer, n, reply, status, &[]);
                }
                assert_eq!(read_request(&mut peer).1, TAG_UNBIND_REQUEST);
            });
            assert_eq!(
                ldap_rename_ext_sA(
                    ld,
                    dn,
                    rdn,
                    c"".as_ptr().cast(),
                    -1,
                    ptr::null(),
                    ptr::null()
                ),
                LDAP_INSUFFICIENT_RIGHTS
            );
            assert_eq!(LdapGetLastError(), LDAP_INSUFFICIENT_RIGHTS);
            for (id, tag, status) in [
                (1, 0x69, 0x44),
                (2, 0x67, 0),
                (3, 0x6b, LDAP_NO_SUCH_OBJECT),
                (4, 0x6d, 0),
                (5, 0x6d, LDAP_UNWILLING_TO_PERFORM),
            ] {
                let mut result = 0;
                assert_eq!(ldap_result(ld, id, 1, ptr::null(), &mut result), tag);
                assert_eq!(ldap_result2error(ld, result, 1), status);
            }
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
            worker.join().unwrap();
        }
    }
}
