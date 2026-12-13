//! WinLDAP search-entry projections. Adapted from Wine 12.0-rc2
//! dlls/wldap32/{dn.c,misc.c,value.c,winldap_private.h}.
//! Copyright 2005 Hans Leidekker. LGPL-2.1-or-later. See LICENSE-LGPL-2.1.

use super::*;

// Keep the message alive while copying its data. Only a SearchResultEntry
// header can be projected. A reference may precede that entry on the wire.
fn with_entry<T>(
    ld: usize,
    handle: usize,
    project: impl FnOnce(&LdapEntryNode, usize) -> Result<*mut T, u32>,
) -> *mut T {
    let result = message(handle)
        .filter(|m| m.ld == ld && session(ld).is_some())
        .ok_or(LDAP_PARAM_ERROR)
        .and_then(|m| {
            let i = m.first_entry_index(handle).ok_or(LDAP_PARAM_ERROR)?;
            let node = m.entries.get(i).ok_or(LDAP_PARAM_ERROR)?;
            if m.entry_handle(i) != handle {
                return Err(LDAP_PARAM_ERROR);
            }
            project(node, m.generation)
        });
    result.unwrap_or_else(|code| {
        set_ldap_error(ld, code);
        ptr::null_mut()
    })
}

fn allocated<T>(p: *mut T) -> Result<*mut T, u32> {
    if p.is_null() {
        Err(LDAP_NO_MEMORY)
    } else {
        Ok(p)
    }
}

pub unsafe extern "win64" fn ldap_count_entries(ld: usize, res: usize) -> u32 {
    if res == 0 {
        return 0;
    }
    // Wine dlls/wldap32/tests/parse.c records the Windows behavior with
    // a NULL session. Count only entries in the remaining message chain.
    let count = message(res)
        .filter(|m| ld == 0 || (m.ld == ld && session(ld).is_some()))
        .and_then(|m| m.entries.len().checked_sub(m.first_entry_index(res)?))
        .and_then(|n| u32::try_from(n).ok());
    count.unwrap_or_else(|| {
        set_ldap_error(ld, LDAP_PARAM_ERROR);
        u32::MAX
    })
}

unsafe fn get_dn<T>(ld: usize, handle: usize) -> *mut T {
    with_entry(ld, handle, |node, _| allocated(alloc_text(&node.dn)))
}

pub unsafe extern "win64" fn ldap_get_dnA(ld: usize, entry: usize) -> LPSTR {
    get_dn(ld, entry)
}

pub unsafe extern "win64" fn ldap_get_dnW(ld: usize, entry: usize) -> LPWSTR {
    get_dn(ld, entry)
}

unsafe fn first_attribute<T>(ld: usize, handle: usize, out: *mut usize) -> *mut T {
    with_entry(ld, handle, |node, generation| {
        if !guest_span(out, 1, true) {
            return Err(LDAP_PARAM_ERROR);
        }
        let Some((name, _)) = node.attrs.first() else {
            return Ok(ptr::null_mut());
        };
        let text = allocated(alloc_text::<T>(name))?;
        let cursor = ber::Element::Attributes {
            entry: handle,
            generation,
            index: 1,
        }
        .into_handle();
        if cursor == 0 {
            crate::heap::free(text.cast());
            return Err(LDAP_NO_MEMORY);
        }
        // As in Wine, publish the caller-owned BerElement only on success.
        out.write_unaligned(cursor);
        Ok(text)
    })
}

pub unsafe extern "win64" fn ldap_first_attributeA(
    ld: usize,
    entry: usize,
    out: *mut usize,
) -> LPSTR {
    first_attribute(ld, entry, out)
}

pub unsafe extern "win64" fn ldap_first_attributeW(
    ld: usize,
    entry: usize,
    out: *mut usize,
) -> LPWSTR {
    first_attribute(ld, entry, out)
}

unsafe fn next_attribute<T>(ld: usize, handle: usize, cursor: usize) -> *mut T {
    with_entry(ld, handle, |node, current| {
        // A freed message's guest address can be reused. Check the owner
        // generation too. Only advance once the caller's copy is ready,
        // holding just the per-cursor lock so an allocation can be retried.
        ber::Element::with(cursor, |element| match element {
            ber::Element::Attributes {
                entry,
                generation,
                index,
            } if *entry == handle && *generation == current => {
                let Some((name, _)) = node.attrs.get(*index) else {
                    return Ok(ptr::null_mut());
                };
                let text = allocated(alloc_text(name))?;
                *index += 1;
                Ok(text)
            }
            _ => Err(LDAP_PARAM_ERROR),
        })
        .ok_or(LDAP_PARAM_ERROR)?
    })
}

pub unsafe extern "win64" fn ldap_next_attributeA(ld: usize, entry: usize, ber: usize) -> LPSTR {
    next_attribute(ld, entry, ber)
}

pub unsafe extern "win64" fn ldap_next_attributeW(ld: usize, entry: usize, ber: usize) -> LPWSTR {
    next_attribute(ld, entry, ber)
}

unsafe fn get_values<T: Copy, V>(
    ld: usize,
    handle: usize,
    attr: *const T,
    mut copy: impl FnMut(&[u8]) -> *mut V,
) -> *mut *mut V {
    with_entry(ld, handle, |node, _| {
        let target = read_text(attr)?;
        let Some((_, values)) = node
            .attrs
            .iter()
            .find(|(name, _)| name.eq_ignore_ascii_case(&target))
        else {
            return Ok(ptr::null_mut());
        };
        // A types-only search can return a name with an empty SET. A SET
        // containing one zero-length OCTET STRING still has one value.
        if values.is_empty() {
            return Ok(ptr::null_mut());
        }
        allocated(alloc_values(values.iter(), |raw| copy(raw)))
    })
}

// Wine converts NUL-terminated UTF-8 copies for the text APIs. The process
// ACP is UTF-8. Only the _len APIs preserve embedded NULs and non-text bytes.
unsafe fn text_value<T>(raw: &[u8]) -> *mut T {
    let text = raw.split(|&byte| byte == 0).next().unwrap_or_default();
    alloc_text(&String::from_utf8_lossy(text))
}

pub unsafe extern "win64" fn ldap_get_valuesA(ld: usize, entry: usize, attr: LPCSTR) -> *mut LPSTR {
    get_values(ld, entry, attr, |raw| text_value(raw))
}

pub unsafe extern "win64" fn ldap_get_valuesW(
    ld: usize,
    entry: usize,
    attr: LPCWSTR,
) -> *mut LPWSTR {
    get_values(ld, entry, attr, |raw| text_value(raw))
}

pub unsafe extern "win64" fn ldap_get_values_lenA(
    ld: usize,
    entry: usize,
    attr: LPCSTR,
) -> *mut *mut BerVal {
    get_values(ld, entry, attr, |raw| alloc_berval(raw))
}

pub unsafe extern "win64" fn ldap_get_values_lenW(
    ld: usize,
    entry: usize,
    attr: LPCWSTR,
) -> *mut *mut BerVal {
    get_values(ld, entry, attr, |raw| alloc_berval(raw))
}

#[cfg(test)]
mod tests {
    use super::*;

    const RAW: [&[u8]; 4] = ["Renée 🌱".as_bytes(), b"name\0\xfe", b"", b"\xff"];

    // Construct a completed response in memory. ldap_initA only creates a
    // local session. These tests need no connection or credentials.
    unsafe fn fixture() -> (usize, usize, usize, usize) {
        let ld = ldap_initA(ptr::null(), 0);
        assert_ne!(ld, 0);
        let mut attrs = Vec::new();
        for (name, values) in [
            ("displayName", RAW.as_slice()),
            ("cn;lang-fr", &[b"name".as_slice()]),
            ("description", &[]),
        ] {
            let set: Vec<u8> = values
                .iter()
                .flat_map(|raw| ber_octet_string(raw))
                .collect();
            let mut attr = ber_octet_string(name.as_bytes());
            attr.extend(ber_tlv(TAG_SET, &set));
            attrs.extend(ber_tlv(TAG_SEQUENCE, &attr));
        }
        let mut body = ber_octet_string("cn=Renée,dc=example".as_bytes());
        body.extend(ber_tlv(TAG_SEQUENCE, &attrs));
        let first = parse_search_result_entry(&body).unwrap();
        let second = parse_search_result_entry(b"\x04\0\x30\0").unwrap();
        let res = save_message(LdapMessage {
            ld,
            id: 1,
            msg_type: TAG_SEARCH_RESULT_DONE as u32,
            entries: vec![first, second],
            result: Some(Default::default()),
            ..Default::default()
        });
        let a = ldap_first_entry(ld, res);
        let b = ldap_next_entry(ld, a);
        assert_ne!(res, 0);
        assert_eq!(a, res);
        assert_ne!(b, 0);
        (ld, res, a, b)
    }

    #[test]
    fn entry_exports_match_wine_ordinals() {
        type Values<T, V> = unsafe extern "win64" fn(usize, usize, *const T) -> *mut *mut V;
        let a: Values<u8, u8> = ldap_get_valuesA;
        let w: Values<u16, u16> = ldap_get_valuesW;
        let len_w: Values<u16, BerVal> = ldap_get_values_lenW;
        let count: unsafe extern "win64" fn(usize, usize) -> u32 = ldap_count_entries;
        let dn: unsafe extern "win64" fn(usize, usize) -> LPWSTR = ldap_get_dnW;
        let first: unsafe extern "win64" fn(usize, usize, *mut usize) -> LPWSTR =
            ldap_first_attributeW;
        let next: unsafe extern "win64" fn(usize, usize, usize) -> LPWSTR = ldap_next_attributeW;
        for (slot, name, address) in [
            (34, "ldap_get_values", a as *const ()),
            (36, "ldap_count_entries", count as *const ()),
            (127, "ldap_first_attributeW", first as *const ()),
            (133, "ldap_get_dnW", dn as *const ()),
            (139, "ldap_get_valuesA", a as *const ()),
            (140, "ldap_get_valuesW", w as *const ()),
            (142, "ldap_get_values_lenW", len_w as *const ()),
            (167, "ldap_next_attributeW", next as *const ()),
        ] {
            assert_eq!(crate::lookup("wldap32.dll", name), Some(address), "{name}");
            assert_eq!(
                crate::lookup_ordinal("wldap32.dll", slot),
                Some(address),
                "{name}"
            );
        }
    }

    #[test]
    fn counts_follow_the_chain_and_dn_copies_outlive_the_result() {
        unsafe {
            let (ld, res, a, b) = fixture();
            assert_eq!(ldap_count_entries(0, 0), 0);
            assert_eq!(ldap_count_entries(ld, 0), 0);
            assert_eq!(ldap_count_entries(0, res), 2);
            assert_eq!(ldap_count_entries(ld, res), 2);
            assert_eq!(ldap_count_entries(ld, a), 2);
            assert_eq!(ldap_count_entries(ld, b), 1);
            assert_eq!(ldap_count_entries(ld, a + 1), u32::MAX);
            assert!(ldap_get_dnW(ld, a + 1).is_null());
            let other = ldap_initA(ptr::null(), 0);
            assert_eq!(ldap_count_entries(other, res), u32::MAX);
            assert!(ldap_get_dnW(other, a).is_null());
            assert_eq!(LdapGetLastError(), LDAP_PARAM_ERROR);
            assert_eq!(ldap_unbind_s(other), LDAP_SUCCESS);

            let dn_a = ldap_get_dnA(ld, res);
            let dn_w = ldap_get_dnW(ld, a);
            let empty_dn = ldap_get_dnW(ld, b);
            assert!(!empty_dn.is_null());
            assert_eq!(empty_dn.read_unaligned(), 0);
            ldap_memfreeW(empty_dn);
            ldap_msgfree(res);
            assert_eq!(crate::strings::from_ansi(dn_a), "cn=Renée,dc=example");
            assert_eq!(crate::strings::from_wide(dn_w), "cn=Renée,dc=example");
            ldap_memfreeA(dn_a);
            ldap_memfreeW(dn_w);
            assert_eq!(ldap_count_entries(ld, res), u32::MAX);
            assert!(ldap_get_dnA(ld, a).is_null());
            assert!(ldap_get_dnW(ld, 0).is_null());
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
        }
    }

    #[test]
    fn reference_headers_count_following_entries_but_are_not_entries() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let res = save_message(LdapMessage {
                ld,
                id: 2,
                msg_type: TAG_SEARCH_RESULT_DONE as u32,
                entries: vec![LdapEntryNode {
                    dn: "dc=example".into(),
                    attrs: vec![],
                }],
                references: vec![vec!["ldap:///dc=one".into()], vec!["ldap:///dc=two".into()]],
                refs_after: vec![0, 1],
                result: Some(Default::default()),
                ..Default::default()
            });
            let last = message(res).unwrap().reference_handle(1);
            assert_ne!(last, 0);
            assert_eq!(ldap_count_entries(ld, res), 1);
            assert_eq!(ldap_count_entries(ld, last), 0);
            assert!(ldap_get_dnW(ld, res).is_null());
            assert!(ldap_get_dnW(ld, last).is_null());
            let dn = ldap_get_dnW(ld, ldap_first_entry(ld, res));
            assert_eq!(crate::strings::from_wide(dn), "dc=example");
            ldap_memfreeW(dn);
            ldap_msgfree(res);
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
        }
    }

    #[test]
    fn unaligned_cursors_are_independent_and_bound_to_one_entry() {
        unsafe {
            let (ld, res, a, b) = fixture();
            let mut slots = [usize::MAX; 2];
            let out = slots.as_mut_ptr().byte_add(1);
            assert!(ldap_first_attributeW(ld, b, out).is_null());
            assert_eq!(out.read_unaligned(), usize::MAX);
            assert!(ldap_first_attributeA(0, a, out).is_null());
            assert!(ldap_first_attributeW(ld, a, ptr::null_mut()).is_null());
            assert!(ldap_first_attributeW(ld, a, usize::MAX as *mut usize).is_null());
            let name = ldap_first_attributeW(ld, a, out);
            assert_eq!(crate::strings::from_wide(name), "displayName");
            ldap_memfreeW(name);
            let cursor = out.read_unaligned();
            assert_ne!(cursor, 0);
            assert_eq!(slots[0] & 0xff, 0xff);
            assert_eq!(slots[1] >> 8, usize::MAX >> 8);
            let mut independent = 0;
            let name = ldap_first_attributeA(ld, res, &mut independent);
            assert_eq!(crate::strings::from_ansi(name), "displayName");
            ldap_memfreeA(name);
            assert_ne!(independent, cursor);

            // Simulate a stale cursor after the guest allocator has reused
            // an entry address for a different message.
            let stale = ber::Element::Attributes {
                entry: a,
                generation: message(res).unwrap().generation.wrapping_sub(1),
                index: 1,
            }
            .into_handle();
            assert!(ldap_next_attributeW(ld, a, stale).is_null());
            ber_free(stale, 0);
            assert!(ldap_next_attributeW(ld, b, cursor).is_null());
            assert!(ldap_next_attributeA(ld, a, usize::MAX).is_null());
            let writer = ber_alloc_t(1);
            assert_ne!(writer, 0);
            assert!(ldap_next_attributeW(ld, a, writer).is_null());
            ber_free(writer, 1);
            let name = ldap_next_attributeA(ld, a, cursor);
            assert_eq!(crate::strings::from_ansi(name), "cn;lang-fr");
            ldap_memfreeA(name);
            let name = ldap_next_attributeW(ld, a, cursor);
            assert_eq!(crate::strings::from_wide(name), "description");
            ldap_memfreeW(name);
            assert!(ldap_next_attributeW(ld, a, cursor).is_null());
            assert!(ldap_next_attributeA(ld, a, cursor).is_null());
            let name = ldap_next_attributeW(ld, a, independent);
            assert_eq!(crate::strings::from_wide(name), "cn;lang-fr");
            ldap_memfreeW(name);
            ber_free(cursor, 0);
            assert!(ldap_next_attributeW(ld, a, cursor).is_null());
            ldap_msgfree(res);
            assert!(ldap_next_attributeW(ld, a, independent).is_null());
            ber_free(independent, 0);
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
        }
    }

    #[test]
    fn string_and_binary_arrays_have_distinct_contents_and_ownership() {
        unsafe {
            let (ld, res, a, _) = fixture();
            let mut storage = [u16::MAX; 16];
            let wide = storage.as_mut_ptr().byte_add(1);
            for (i, unit) in "DISPLAYname\0".encode_utf16().enumerate() {
                wide.add(i).write_unaligned(unit);
            }
            let ansi = b"displayNAME\0".as_ptr();
            let va = ldap_get_valuesA(ld, a, ansi);
            let vw = ldap_get_valuesW(ld, a, wide);
            let ba = ldap_get_values_lenA(ld, a, ansi);
            let bw = ldap_get_values_lenW(ld, a, wide);
            assert_eq!(ldap_count_valuesA(va), 4);
            assert_eq!(ldap_count_valuesW(vw), 4);
            assert_eq!(ldap_count_values_len(ba), 4);
            assert_eq!(ldap_count_values_len(bw), 4);
            let french = ldap_get_valuesA(ld, a, b"CN;LANG-FR\0".as_ptr());
            assert_eq!(ldap_count_valuesA(french), 1);
            assert_eq!(crate::strings::from_ansi(french.read_unaligned()), "name");
            ldap_value_freeA(french);
            assert!(ldap_get_valuesA(ld, a, b"cn\0".as_ptr()).is_null());
            assert!(ldap_get_valuesA(ld, a, b"description\0".as_ptr()).is_null());
            assert!(ldap_get_valuesW(ld, a, ptr::null()).is_null());
            assert!(ldap_get_values_lenW(ld, a, usize::MAX as LPCWSTR).is_null());
            let short = crate::heap::alloc(1, true);
            assert!(!short.is_null());
            assert!(ldap_get_valuesW(ld, a, short.cast()).is_null());
            assert!(ldap_first_attributeW(ld, a, short.cast()).is_null());
            crate::heap::free(short);
            assert!(ldap_get_values_lenA(ld, 0, ansi).is_null());
            assert!(ldap_get_valuesW(0, a, wide).is_null());
            ldap_msgfree(res);

            for (i, expected) in ["Renée 🌱", "name", "", "\u{fffd}"].iter().enumerate() {
                let pa = va.add(i).read_unaligned();
                let pw = vw.add(i).read_unaligned();
                assert!(!pa.is_null() && !pw.is_null());
                assert_eq!(crate::strings::from_ansi(pa), *expected);
                assert_eq!(crate::strings::from_wide(pw), *expected);
                for array in [ba, bw] {
                    assert_eq!(berval_bytes(array.add(i).read_unaligned()), Some(RAW[i]));
                }
            }
            assert_eq!(ldap_value_freeA(va), LDAP_SUCCESS);
            assert_eq!(ldap_value_freeW(vw), LDAP_SUCCESS);
            assert_eq!(ldap_value_free_len(ba), LDAP_SUCCESS);
            assert_eq!(berval_bytes(bw.add(1).read_unaligned()), Some(RAW[1]));
            assert_eq!(ldap_value_free_len(bw), LDAP_SUCCESS);
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
        }
    }
}
