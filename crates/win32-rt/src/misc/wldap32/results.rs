//! RFC 4511 result and continuation reference decoding. WinLDAP entry points
//! adapted from Wine 12.0-rc2 dlls/wldap32/{parse.c,misc.c,error.c}.
//! Copyright 2005 Hans Leidekker. Parameter checks follow dlls/wldap32/tests/parse.c,
//! Copyright 2008 Hans Leidekker for CodeWeavers and 2020 Dmitry Timoshkov.
//! Wine-derived portions are LGPL-2.1-or-later. See LICENSE-LGPL-2.1.

use super::*;

pub(super) const EXTENDED_RESPONSE: u8 = 0x78;

#[derive(Debug, Default)]
pub(super) struct LdapResult {
    pub(super) code: u32,
    pub(super) matched: String,
    pub(super) diagnostic: String,
    pub(super) referrals: Vec<String>,
    pub(super) oid: Option<String>,
    pub(super) data: Option<Vec<u8>>,
}

fn take<'a>(body: &mut &'a [u8], tag: u8) -> Result<&'a [u8], u32> {
    let (item, rest) = ber_decode_one(body)?;
    if item.tag != tag {
        return Err(LDAP_DECODING_ERROR);
    }
    *body = rest;
    Ok(item.val)
}

fn text(bytes: &[u8]) -> Result<String, u32> {
    // LDAPString fields are UTF-8. Never silently truncate a guest-visible
    // string at an embedded zero. Binary fields use the length-bearing BERVAL.
    if bytes.contains(&0) {
        return Err(LDAP_DECODING_ERROR);
    }
    std::str::from_utf8(bytes)
        .map(str::to_owned)
        .map_err(|_| LDAP_DECODING_ERROR)
}

// Both [APPLICATION 19] SearchResultReference and [3] Referral implicitly
// tag a nonempty SEQUENCE OF URI. Neither has an inner SEQUENCE header.
pub(super) fn parse_reference(mut body: &[u8]) -> Result<Vec<String>, u32> {
    if body.is_empty() || body.len() > MAX_BER_LEN {
        return Err(LDAP_DECODING_ERROR);
    }
    let mut urls = Vec::new();
    let mut budget = MAX_BER_LEN;
    while !body.is_empty() {
        let url = take(&mut body, TAG_OCTET_STRING)?;
        if url.is_empty() {
            return Err(LDAP_DECODING_ERROR);
        }
        // A frame of short strings can consume much more memory than its
        // BER payload. Account for each owned header before allocating.
        budget = budget
            .checked_sub(std::mem::size_of::<String>() + url.len())
            .ok_or(LDAP_NO_MEMORY)?;
        urls.try_reserve(1).map_err(|_| LDAP_NO_MEMORY)?;
        urls.push(text(url)?);
    }
    Ok(urls)
}

pub(super) fn parse_result(tag: u8, mut body: &[u8]) -> Result<LdapResult, u32> {
    // Bind, SearchResultDone, Modify, Add, Del, ModifyDN, Compare, Extended.
    if !matches!(
        tag,
        TAG_BIND_RESPONSE
            | TAG_SEARCH_RESULT_DONE
            | 0x67
            | 0x69
            | 0x6b
            | 0x6d
            | 0x6f
            | EXTENDED_RESPONSE
    ) {
        return Err(LDAP_PROTOCOL_ERROR);
    }
    if body.len() > MAX_BER_LEN {
        return Err(LDAP_DECODING_ERROR);
    }
    let raw_code = take(&mut body, TAG_ENUMERATED)?;
    // Nonnegative, minimally encoded BER ENUMERATED. Do not turn a malformed
    // negative or overflowing status into a successful operation.
    if raw_code.len() > 4 || matches!(raw_code, [0, second, ..] if *second < 0x80) {
        return Err(LDAP_DECODING_ERROR);
    }
    let mut result = LdapResult {
        code: u32::try_from(ber_decode_int(raw_code)?).map_err(|_| LDAP_DECODING_ERROR)?,
        matched: text(take(&mut body, TAG_OCTET_STRING)?)?,
        diagnostic: text(take(&mut body, TAG_OCTET_STRING)?)?,
        ..Default::default()
    };
    if body.first() == Some(&0xa3) {
        result.referrals = parse_reference(take(&mut body, 0xa3)?)?;
    }
    if tag == TAG_BIND_RESPONSE && body.first() == Some(&0x87) {
        // Opaque serverSaslCreds are exposed only by ldap_sasl_bind_s.
        result.data = Some(take(&mut body, 0x87)?.to_vec());
    }
    if tag == EXTENDED_RESPONSE {
        if body.first() == Some(&0x8a) {
            let oid = text(take(&mut body, 0x8a)?)?;
            if !valid_oid(&oid) {
                return Err(LDAP_DECODING_ERROR);
            }
            result.oid = Some(oid);
        }
        if body.first() == Some(&0x8b) {
            result.data = Some(take(&mut body, 0x8b)?.to_vec());
        }
    }
    if !body.is_empty() {
        return Err(LDAP_DECODING_ERROR);
    }
    Ok(result)
}

fn owned_message(ld: usize, handle: usize) -> Option<std::sync::Arc<LdapMessage>> {
    message(handle).filter(|m| m.ld == ld && session(ld).is_some())
}

pub unsafe extern "win64" fn ldap_conn_from_msg(ld: usize, res: usize) -> usize {
    owned_message(ld, res).map_or(0, |m| m.ld)
}

pub unsafe extern "win64" fn ldap_count_references(ld: usize, res: usize) -> u32 {
    owned_message(ld, res)
        .and_then(|m| {
            m.references
                .len()
                .checked_sub(m.first_reference_index(res)?)
        })
        .and_then(|count| u32::try_from(count).ok())
        .unwrap_or(0)
}

pub unsafe extern "win64" fn ldap_first_reference(ld: usize, res: usize) -> usize {
    owned_message(ld, res)
        .and_then(|m| m.first_reference_index(res).map(|i| m.reference_handle(i)))
        .unwrap_or(0)
}

fn reference_at(ld: usize, handle: usize) -> Option<(std::sync::Arc<LdapMessage>, usize)> {
    reference(handle).filter(|(m, _)| m.ld == ld && session(ld).is_some())
}

pub unsafe extern "win64" fn ldap_next_reference(ld: usize, handle: usize) -> usize {
    reference_at(ld, handle).map_or(0, |(m, i)| m.reference_handle(i + 1))
}

unsafe fn alloc_urls<T>(urls: &[String]) -> *mut *mut T {
    alloc_values(urls.iter(), |url| alloc_text(url))
}

unsafe fn copy_reference<T>(ld: usize, handle: usize, referrals: *mut *mut *mut T) -> u32 {
    let copy = || -> Result<(), u32> {
        let (m, i) = reference_at(ld, handle).ok_or(LDAP_PARAM_ERROR)?;
        if !guest_span(referrals, 1, true) {
            return Err(LDAP_PARAM_ERROR);
        }
        let urls = alloc_urls::<T>(&m.references[i]);
        if urls.is_null() {
            return Err(LDAP_NO_MEMORY);
        }
        referrals.write_unaligned(urls);
        Ok(())
    };
    let status = copy().err().unwrap_or(LDAP_SUCCESS);
    set_ldap_error(ld, status);
    // Wine returns ULONG_MAX for a null connection on this API.
    if ld == 0 {
        u32::MAX
    } else {
        status
    }
}

pub unsafe extern "win64" fn ldap_parse_referenceA(
    ld: usize,
    handle: usize,
    referrals: *mut *mut LPSTR,
) -> u32 {
    copy_reference(ld, handle, referrals)
}

pub unsafe extern "win64" fn ldap_parse_referenceW(
    ld: usize,
    handle: usize,
    referrals: *mut *mut LPWSTR,
) -> u32 {
    copy_reference(ld, handle, referrals)
}

// Prevent one output from overwriting a caller-owned allocation returned
// via another slot. Each caller separately checks required non-null outputs.
pub(super) fn slot<T>(p: *mut T) -> (usize, usize) {
    (p as usize, std::mem::size_of::<T>())
}

pub(super) unsafe fn check_slots(slots: &[(usize, usize)]) -> Result<(), u32> {
    for (i, &(addr, width)) in slots.iter().enumerate() {
        if addr == 0 {
            continue;
        }
        let end = addr.checked_add(width).ok_or(LDAP_PARAM_ERROR)?;
        if !guest_span(addr as *const u8, width, true)
            || slots[..i].iter().any(|&(other, size)| {
                other != 0 && addr < other.saturating_add(size) && other < end
            })
        {
            return Err(LDAP_PARAM_ERROR);
        }
    }
    Ok(())
}

// Keep partial allocations private until all requested fields are available.
// A failed allocation releases the already prepared fields, including lists.
struct Pending<T> {
    out: *mut *mut T,
    value: *mut T,
    release: unsafe fn(*mut T),
}

impl<T> Pending<T> {
    unsafe fn new<S: ?Sized>(
        out: *mut *mut T,
        source: Option<&S>,
        allocate: unsafe fn(&S) -> *mut T,
        release: unsafe fn(*mut T),
    ) -> Result<Self, u32> {
        let mut item = Self {
            out,
            value: ptr::null_mut(),
            release,
        };
        if let Some(source) = source.filter(|_| !out.is_null()) {
            item.value = allocate(source);
            if item.value.is_null() {
                return Err(LDAP_NO_MEMORY);
            }
        }
        Ok(item)
    }

    unsafe fn publish(mut self) {
        if !self.out.is_null() {
            self.out.write_unaligned(self.value);
            self.value = ptr::null_mut();
        }
    }
}

impl<T> Drop for Pending<T> {
    fn drop(&mut self) {
        if !self.value.is_null() {
            unsafe { (self.release)(self.value) };
        }
    }
}

unsafe fn release_block<T>(p: *mut T) {
    crate::heap::free(p.cast());
}

// The return status of a parse call is distinct from the operation's LDAP
// result code. Retain the latter in the connection while projecting outputs.
unsafe fn with_result(
    ld: usize,
    handle: usize,
    extended: bool,
    free: bool,
    slots: &[(usize, usize)],
    copy: impl FnOnce(&LdapMessage, &LdapResult) -> Result<(), u32>,
) -> Result<u32, u32> {
    let outcome = (|| {
        let conn = session(ld).ok_or(LDAP_PARAM_ERROR)?;
        if handle == 0 {
            return Err(LDAP_NO_RESULTS_RETURNED);
        }
        let m = message(handle)
            .filter(|m| m.ld == ld)
            .ok_or(LDAP_PARAM_ERROR)?;
        if extended {
            if conn
                .lock()
                .unwrap_or_else(|e| e.into_inner())
                .protocol_version
                < 3
            {
                return Err(LDAP_NOT_SUPPORTED);
            }
            if m.msg_type != EXTENDED_RESPONSE as u32 {
                return Err(LDAP_PARAM_ERROR);
            }
        }
        check_slots(slots)?;
        let result = m
            .result
            .as_ref()
            .ok_or(LDAP_NO_RESULTS_RETURNED)
            .and_then(|r| {
                copy(&m, r)?;
                // Async results may be parsed in a different order from receipt.
                // Pair the server diagnostic with the corresponding local status.
                let mut state = conn.lock().unwrap_or_else(|e| e.into_inner());
                state.error = r.code;
                state.remember_result(r);
                Ok(r.code)
            });
        if free {
            ldap_msgfree(m.handle);
        }
        result
    })();
    match outcome {
        Ok(code) => crate::teb::set_last_error(code),
        Err(code) => set_ldap_error(ld, code),
    }
    outcome
}

pub unsafe extern "win64" fn ldap_result2error(ld: usize, res: usize, free: u32) -> u32 {
    with_result(ld, res, false, free != 0, &[], |_, _| Ok(())).unwrap_or(u32::MAX)
}

unsafe fn copy_result<T>(
    ld: usize,
    res: usize,
    code: *mut u32,
    matched: *mut *mut T,
    diagnostic: *mut *mut T,
    referrals: *mut *mut *mut T,
    controls: *mut *mut *mut LdapControl<T>,
    free: BOOLEAN,
) -> u32 {
    let slots = [
        slot(code),
        slot(matched),
        slot(diagnostic),
        slot(referrals),
        slot(controls),
    ];
    with_result(ld, res, false, free != 0, &slots, |m, r| {
        let dn = Pending::new(matched, Some(r.matched.as_str()), alloc_text, release_block)?;
        let error = Pending::new(
            diagnostic,
            Some(r.diagnostic.as_str()),
            alloc_text,
            release_block,
        )?;
        let urls = Pending::new(
            referrals,
            (!r.referrals.is_empty()).then_some(r.referrals.as_slice()),
            alloc_urls,
            free_values,
        )?;
        let ctrls = Pending::new(
            controls,
            (!m.controls.is_empty()).then_some(m.controls.as_slice()),
            alloc_controls,
            |p| free_array(p, |control| free_control(control)),
        )?;
        if !code.is_null() {
            code.write_unaligned(r.code);
        }
        dn.publish();
        error.publish();
        urls.publish();
        ctrls.publish();
        Ok(())
    })
    .map_or_else(|err| err, |_| LDAP_SUCCESS)
}

pub unsafe extern "win64" fn ldap_parse_resultA(
    ld: usize,
    res: usize,
    code: *mut u32,
    matched: *mut LPSTR,
    diagnostic: *mut LPSTR,
    referrals: *mut *mut LPSTR,
    controls: *mut *mut *mut LdapControl<u8>,
    free: BOOLEAN,
) -> u32 {
    copy_result(
        ld, res, code, matched, diagnostic, referrals, controls, free,
    )
}

pub unsafe extern "win64" fn ldap_parse_resultW(
    ld: usize,
    res: usize,
    code: *mut u32,
    matched: *mut LPWSTR,
    diagnostic: *mut LPWSTR,
    referrals: *mut *mut LPWSTR,
    controls: *mut *mut *mut LdapControl<u16>,
    free: BOOLEAN,
) -> u32 {
    copy_result(
        ld, res, code, matched, diagnostic, referrals, controls, free,
    )
}

// The caller validates both optional slots, including non-overlap, before
// initiating the operation or parsing its reply.
pub(super) unsafe fn publish_extended<T>(
    r: &LdapResult,
    oid: *mut *mut T,
    data: *mut *mut BerVal,
) -> Result<(), u32> {
    let name = Pending::new(oid, r.oid.as_deref(), alloc_text, release_block)?;
    let value = Pending::new(data, r.data.as_deref(), alloc_berval, release_block)?;
    name.publish();
    value.publish();
    Ok(())
}

unsafe fn copy_extended<T>(
    ld: usize,
    res: usize,
    oid: *mut *mut T,
    data: *mut *mut BerVal,
    free: BOOLEAN,
) -> u32 {
    with_result(
        ld,
        res,
        true,
        free != 0,
        &[slot(oid), slot(data)],
        |_, r| publish_extended(r, oid, data),
    )
    .map_or_else(|err| err, |_| LDAP_SUCCESS)
}

pub unsafe extern "win64" fn ldap_parse_extended_resultA(
    ld: usize,
    res: usize,
    oid: *mut LPSTR,
    data: *mut *mut BerVal,
    free: BOOLEAN,
) -> u32 {
    copy_extended(ld, res, oid, data, free)
}

pub unsafe extern "win64" fn ldap_parse_extended_resultW(
    ld: usize,
    res: usize,
    oid: *mut LPWSTR,
    data: *mut *mut BerVal,
    free: BOOLEAN,
) -> u32 {
    copy_extended(ld, res, oid, data, free)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::null_mut;

    const OK: &[u8] = &[10, 1, 0, 4, 0, 4, 0];

    fn saved(ld: usize, tag: u8, body: &[u8]) -> usize {
        save_message(LdapMessage {
            ld,
            id: 1,
            msg_type: tag as u32,
            result: Some(parse_result(tag, body).unwrap()),
            ..Default::default()
        })
    }

    #[test]
    fn result_wire_checked_tags_lengths_utf8_and_integer_sign() {
        for tag in [0x61, 0x65, 0x67, 0x69, 0x6b, 0x6d, 0x6f, 0x78] {
            assert_eq!(parse_result(tag, OK).unwrap().code, 0);
            for n in 0..OK.len() {
                assert_eq!(
                    parse_result(tag, &OK[..n]).unwrap_err(),
                    LDAP_DECODING_ERROR
                );
            }
        }
        assert_eq!(parse_result(0x64, OK).unwrap_err(), LDAP_PROTOCOL_ERROR);
        for body in [
            &[10, 0, 4, 0, 4, 0][..],
            &[10, 1, 255, 4, 0, 4, 0],
            &[10, 2, 0, 1, 4, 0, 4, 0],
            &[10, 5, 1, 0, 0, 0, 0, 4, 0, 4, 0],
            &[2, 1, 0, 4, 0, 4, 0],
            &[10, 1, 0, 4, 0, 4, 1, 255],
            &[10, 1, 0, 4, 1, 0, 4, 0],
            &[10, 1, 10, 4, 0, 4, 0, 0xa3, 0],
        ] {
            assert_eq!(parse_result(0x65, body).unwrap_err(), LDAP_DECODING_ERROR);
        }
        assert_eq!(
            parse_result(0x6f, &[10, 2, 0, 128, 4, 0, 4, 0])
                .unwrap()
                .code,
            128
        );
        for body in [
            &[][..],
            &[4, 0],
            &[4, 1],
            &[4, 2, 0, 1],
            &[4, 1, 255],
            &[0x30, 0],
        ] {
            assert_eq!(parse_reference(body).unwrap_err(), LDAP_DECODING_ERROR);
        }
        let bind = [OK, &[0x87, 2, 0, 255]].concat();
        assert_eq!(parse_result(0x61, &bind).unwrap().code, 0);
        assert_eq!(parse_result(0x65, &bind).unwrap_err(), LDAP_DECODING_ERROR);
        for extra in [
            &[0x8a, 1, b'x'][..],
            &[0x8b, 0, 0x8b, 0],
            &[0x8b, 0x80],
            &[0x8b, 0, 0x8a, 3, b'1', b'.', b'2'],
        ] {
            assert_eq!(
                parse_result(0x78, &[OK, extra].concat()).unwrap_err(),
                LDAP_DECODING_ERROR
            );
        }
    }

    #[test]
    fn result_and_status_are_distinct_and_outputs_outlive_message() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let mut body = ber_enumerated(10);
            body.extend(ber_octet_string(b"dc=example"));
            body.extend(ber_octet_string("dirigé".as_bytes()));
            body.extend(ber_tlv(0xa3, &ber_octet_string(b"ldap://example.invalid/")));
            let controls = vec![Control {
                oid: "1.2.3".into(),
                critical: true,
                value: Some(vec![1, 0, 255]),
            }];
            let handle = save_message(LdapMessage {
                ld,
                id: 1,
                msg_type: TAG_SEARCH_RESULT_DONE as u32,
                result: Some(parse_result(TAG_SEARCH_RESULT_DONE, &body).unwrap()),
                controls: controls.clone(),
                ..Default::default()
            });
            assert_eq!(ldap_count_references(ld, handle), 0);
            let owner = session(ld).unwrap();
            owner.lock().unwrap().diagnostic = "earlier reply".into();
            assert_eq!(ldap_result2error(ld, handle, 0), 10);
            {
                let s = owner.lock().unwrap();
                assert_eq!(s.error, 10);
                assert_eq!(s.matched, "dc=example");
                assert_eq!(s.diagnostic, "dirigé");
            }
            let mut storage = [0xaau8; 38];
            let p = storage.as_mut_ptr();
            let code = p.add(1).cast::<u32>();
            let dn = p.add(5).cast::<LPWSTR>();
            let diag = p.add(13).cast::<LPWSTR>();
            let refs = p.add(21).cast::<*mut LPWSTR>();
            let ctrls = p.add(29).cast::<*mut *mut LdapControl<u16>>();
            assert_eq!(
                ldap_parse_resultW(ld, handle, code, dn, diag, refs, ctrls, 0),
                LDAP_SUCCESS
            );
            assert_eq!(code.read_unaligned(), 10);
            assert_eq!(LdapGetLastError(), 10);
            assert_eq!((storage[0], storage[37]), (0xaa, 0xaa));
            let mut ansi_ctrls = null_mut();
            assert_eq!(
                ldap_parse_resultA(
                    ld,
                    handle,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    &mut ansi_ctrls,
                    1
                ),
                LDAP_SUCCESS
            );
            assert!(message(handle).is_none());
            let dn = dn.read_unaligned();
            let diag = diag.read_unaligned();
            let refs = refs.read_unaligned();
            let ctrls = ctrls.read_unaligned();
            assert_eq!(read_text(dn).unwrap(), "dc=example");
            assert_eq!(read_text(diag).unwrap(), "dirigé");
            assert_eq!(ldap_count_valuesW(refs), 1);
            assert_eq!(
                read_text(refs.read_unaligned()).unwrap(),
                "ldap://example.invalid/"
            );
            assert_eq!(read_controls(ctrls).unwrap(), controls);
            assert_eq!(read_controls(ansi_ctrls).unwrap(), controls);
            ldap_memfreeW(dn);
            ldap_memfreeW(diag);
            ldap_value_freeW(refs);
            ldap_controls_freeW(ctrls);
            ldap_controls_freeA(ansi_ctrls);
            ldap_unbind_s(ld);
        }
    }

    #[test]
    fn interleaved_reference_nodes_can_hold_more_than_one_url() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let other = ldap_initA(ptr::null(), 0);
            let mut body = ber_octet_string(b"ldap://one.invalid/");
            body.extend(ber_octet_string(b"ldap://two.invalid/"));
            let handle = save_message(LdapMessage {
                ld,
                id: 1,
                msg_type: TAG_SEARCH_RESULT_DONE as u32,
                entries: ["cn=one", "cn=two"]
                    .into_iter()
                    .map(|dn| LdapEntryNode {
                        dn: dn.into(),
                        attrs: Vec::new(),
                    })
                    .collect(),
                refs_after: vec![1, 2],
                references: vec![
                    parse_reference(&body).unwrap(),
                    vec!["ldap://three.invalid/".into()],
                ],
                result: Some(parse_result(TAG_SEARCH_RESULT_DONE, OK).unwrap()),
                ..Default::default()
            });
            let a = ldap_first_reference(ld, handle);
            let b = ldap_next_reference(ld, a);
            assert_ne!(a, 0);
            assert_ne!(b, 0);
            assert_eq!(ldap_count_references(ld, handle), 2);
            let second_entry = ldap_next_entry(ld, handle);
            assert_eq!(ldap_first_reference(ld, second_entry), b);
            assert_eq!(ldap_count_references(ld, second_entry), 1);
            assert_eq!(ldap_count_references(ld, b), 1);
            assert_eq!(ldap_first_reference(ld, b), b);
            assert_eq!(ldap_next_reference(ld, b), 0);
            assert_eq!(ldap_conn_from_msg(ld, b), ld);
            assert_eq!(ldap_conn_from_msg(other, b), 0);
            assert_eq!(ldap_first_reference(other, handle), 0);
            assert_eq!(ldap_count_references(0, handle), 0);
            assert_eq!(ldap_parse_referenceA(0, a, null_mut()), u32::MAX);
            assert_eq!(ldap_parse_referenceA(ld, a, null_mut()), LDAP_PARAM_ERROR);
            let mut bytes = [0u8; 9];
            let urls = bytes.as_mut_ptr().add(1).cast::<*mut LPSTR>();
            assert_eq!(ldap_parse_referenceA(ld, handle, urls), LDAP_PARAM_ERROR);
            assert_eq!(ldap_parse_referenceA(ld, a, urls), LDAP_SUCCESS);
            assert_eq!(LdapGetLastError(), LDAP_SUCCESS);
            let mut last = null_mut();
            assert_eq!(ldap_parse_referenceW(ld, b, &mut last), LDAP_SUCCESS);
            assert_eq!(ldap_result2error(ld, handle, 256), LDAP_SUCCESS);
            assert_eq!(ldap_conn_from_msg(ld, a), 0);
            assert_eq!(ldap_parse_referenceA(ld, a, urls), LDAP_PARAM_ERROR);
            let urls = urls.read_unaligned();
            assert_eq!(ldap_count_valuesA(urls), 2);
            assert_eq!(
                read_text(urls.add(1).read_unaligned()).unwrap(),
                "ldap://two.invalid/"
            );
            assert_eq!(
                read_text(last.read_unaligned()).unwrap(),
                "ldap://three.invalid/"
            );
            ldap_value_freeA(urls);
            ldap_value_freeW(last);

            let single = save_message(LdapMessage {
                ld,
                id: 2,
                msg_type: TAG_SEARCH_RESULT_REF as u32,
                references: vec![parse_reference(&body).unwrap()],
                ..Default::default()
            });
            let mut only = null_mut();
            assert_eq!(ldap_first_reference(ld, single), single);
            assert_eq!(ldap_parse_referenceW(ld, single, &mut only), LDAP_SUCCESS);
            assert_eq!(ldap_count_valuesW(only), 2);
            ldap_value_freeW(only);
            assert_eq!(
                ldap_parse_resultW(
                    ld,
                    single,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    1
                ),
                LDAP_NO_RESULTS_RETURNED
            );
            assert!(message(single).is_none());
            ldap_unbind_s(other);
            ldap_unbind_s(ld);
        }
    }

    #[test]
    fn extended_data_absent_empty_and_binary() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let mut body = OK.to_vec();
            body.extend(ber_tlv(0x8a, b"1.2.840.1"));
            let bytes: Vec<u8> = (0..=255).collect();
            body.extend(ber_tlv(0x8b, &bytes));
            let handle = saved(ld, EXTENDED_RESPONSE, &body);
            let mut name = null_mut();
            let mut value = null_mut();
            let owner = session(ld).unwrap();
            owner.lock().unwrap().protocol_version = 2;
            assert_eq!(
                ldap_parse_extended_resultW(ld, handle, &mut name, &mut value, 1),
                LDAP_NOT_SUPPORTED
            );
            owner.lock().unwrap().protocol_version = 3;
            assert_eq!(
                ldap_parse_extended_resultW(ld, handle, &mut name, null_mut(), 0),
                LDAP_SUCCESS
            );
            assert_eq!(
                ldap_parse_extended_resultA(ld, handle, null_mut(), &mut value, 1),
                LDAP_SUCCESS
            );
            assert!(message(handle).is_none());
            assert_eq!(read_text(name).unwrap(), "1.2.840.1");
            assert_eq!(berval_bytes(value), Some(bytes.as_slice()));
            ldap_memfreeW(name);
            ber_bvfree(value);
            let handle = saved(ld, EXTENDED_RESPONSE, &[OK, &[0x8b, 0]].concat());
            assert_eq!(
                ldap_parse_extended_resultW(ld, handle, &mut name, &mut value, 1),
                LDAP_SUCCESS
            );
            assert!(name.is_null());
            assert_eq!(berval_bytes(value), Some(&[][..]));
            ber_bvfree(value);
            let handle = saved(ld, EXTENDED_RESPONSE, OK);
            assert_eq!(
                ldap_parse_extended_resultA(ld, handle, null_mut(), &mut value, 1),
                LDAP_SUCCESS
            );
            assert!(value.is_null());
            ldap_unbind_s(ld);
        }
    }

    #[test]
    fn result_abi_and_errors_do_not_consume_invalid_input() {
        unsafe {
            type ParseA = unsafe extern "win64" fn(
                usize,
                usize,
                *mut u32,
                *mut LPSTR,
                *mut LPSTR,
                *mut *mut LPSTR,
                *mut *mut *mut LdapControl<u8>,
                BOOLEAN,
            ) -> u32;
            let parse: ParseA = ldap_parse_resultA;
            assert_eq!(
                crate::lookup_ordinal("wldap32.dll", 174),
                Some(ldap_parse_referenceA as *const ())
            );
            assert_eq!(
                crate::lookup_ordinal("wldap32.dll", 177),
                Some(parse as *const ())
            );
            assert_eq!(
                crate::lookup_ordinal("wldap32.dll", 178),
                Some(parse as *const ())
            );
            let ld = ldap_initA(ptr::null(), 0);
            let other = ldap_initA(ptr::null(), 0);
            let handle = saved(ld, TAG_SEARCH_RESULT_DONE, OK);
            let mut code = 0xdeadbeef;
            for (owner, result, err) in [
                (0, 0, LDAP_PARAM_ERROR),
                (ld, 0, LDAP_NO_RESULTS_RETURNED),
                (other, handle, LDAP_PARAM_ERROR),
                (ld, usize::MAX, LDAP_PARAM_ERROR),
            ] {
                assert_eq!(
                    parse(
                        owner,
                        result,
                        &mut code,
                        null_mut(),
                        null_mut(),
                        null_mut(),
                        null_mut(),
                        1
                    ),
                    err
                );
            }
            assert_eq!(ldap_result2error(other, handle, 1), u32::MAX);
            assert_eq!(
                ldap_parse_extended_resultA(ld, handle, null_mut(), null_mut(), 1),
                LDAP_PARAM_ERROR
            );
            let bad = crate::heap::alloc(1, true).cast::<LPSTR>();
            assert!(!bad.is_null());
            assert_eq!(
                parse(
                    ld,
                    handle,
                    &mut code,
                    bad,
                    null_mut(),
                    null_mut(),
                    null_mut(),
                    1
                ),
                LDAP_PARAM_ERROR
            );
            crate::heap::free(bad.cast());
            let mut out: LPSTR = null_mut();
            let slot = ptr::addr_of_mut!(out);
            assert_eq!(
                parse(ld, handle, &mut code, slot, slot, null_mut(), null_mut(), 1),
                LDAP_PARAM_ERROR
            );
            assert!(out.is_null());
            assert_eq!(code, 0xdeadbeef);
            let mut refs = ptr::dangling_mut::<LPSTR>();
            let mut ctrls = ptr::dangling_mut::<*mut LdapControl<u8>>();
            assert_eq!(
                parse(
                    ld,
                    handle,
                    &mut code,
                    &mut out,
                    null_mut(),
                    &mut refs,
                    &mut ctrls,
                    0
                ),
                LDAP_SUCCESS
            );
            assert_eq!(code, 0);
            assert_eq!(read_text(out).unwrap(), "");
            assert!(refs.is_null() && ctrls.is_null());
            ldap_memfreeA(out);
            assert_eq!(ldap_result2error(ld, handle, 1), LDAP_SUCCESS);
            assert_eq!(ldap_result2error(ld, handle, 0), u32::MAX);
            ldap_unbind_s(other);
            ldap_unbind_s(ld);
        }
    }
}
