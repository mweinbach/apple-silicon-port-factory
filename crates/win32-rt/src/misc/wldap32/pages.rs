//! Session-owned LDAP paged searches (RFC 2696).
//!
//! Paging behavior adapted from Wine 12.0-rc2 dlls/wldap32/page.c and
//! include/winldap.h. Copyright 2005 Hans Leidekker. End-of-page checks
//! follow dlls/wldap32/tests/parse.c, Copyright 2008 Hans Leidekker for
//! CodeWeavers and Copyright 2020 Dmitry Timoshkov. LGPL-2.1-or-later.
//! See LICENSE-LGPL-2.1.

use super::*;
use controls::LdapSortKey;
use std::sync::{Arc, Mutex};

const LDAP_BUSY: u32 = 0x33;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Phase {
    Ready,
    Sending,
    Waiting(u32),
    Done,
}

// RFC 2696 continuations must preserve the original search parameters.
// Snapshot the wire body once, including the session defaults. A per-call
// wait may change, but it cannot change the server's timeLimit mid-search.
struct Request {
    body: Arc<[u8]>,
    server: Vec<Control>,
    timeout: Option<Duration>,
}

pub(super) struct Page {
    query: Request,
    cookie: Vec<u8>,
    phase: Phase,
    // A guest heap address can be reused after ldap_msgfree. Remember the
    // message generation with the estimate, without retaining its buffers.
    last: Option<(usize, u32)>,
}

impl Page {
    fn prepare(&mut self, size: u32) -> Result<Request, u32> {
        match self.phase {
            Phase::Ready => {}
            Phase::Done => return Err(LDAP_NO_RESULTS_RETURNED),
            Phase::Sending | Phase::Waiting(_) => return Err(LDAP_BUSY),
        }
        let control = controls::page_control(size, &self.cookie)?;
        let mut server = Vec::new();
        let slots = self
            .query
            .server
            .len()
            .checked_add(1)
            .ok_or(LDAP_NO_MEMORY)?;
        server
            .try_reserve_exact(slots)
            .map_err(|_| LDAP_NO_MEMORY)?;
        server.push(control);
        server.extend_from_slice(&self.query.server);
        // Reserve this cursor before dropping the session lock for I/O.
        self.phase = Phase::Sending;
        self.last = None;
        Ok(Request {
            body: Arc::clone(&self.query.body),
            server,
            timeout: self.query.timeout,
        })
    }

    fn advance(&mut self, reply: &LdapMessage) -> Result<u32, u32> {
        // ldap_result can deliver entries and references individually. Only
        // the final SearchResultDone owns the response controls.
        let code = reply.result.as_ref().ok_or(LDAP_NO_RESULTS_RETURNED)?.code;
        if reply.msg_type != TAG_SEARCH_RESULT_DONE as u32 {
            return Err(LDAP_PARAM_ERROR);
        }
        self.phase = Phase::Ready;
        if code != LDAP_SUCCESS {
            return Err(code);
        }
        // A reply without any controls is the final page in WinLDAP. If
        // controls are present, require a valid page control before replacing
        // the last usable cookie. The estimate can be zero on a nonfinal page.
        let (count, cookie) = if reply.controls.is_empty() {
            (0, Vec::new())
        } else {
            controls::parse_page(&reply.controls)?
        };
        self.cookie = cookie;
        if self.cookie.is_empty() {
            self.phase = Phase::Done;
        }
        self.last = Some((reply.generation, count));
        Ok(count)
    }
}

// Keep the session owner alive across the unlocked transport call. Unbind
// may remove its registration, but its guest address cannot be reused for
// another session while this operation holds the Arc.
fn with_page<R>(
    owner: &Mutex<LdapSession>,
    handle: usize,
    f: impl FnOnce(&mut Page) -> Result<R, u32>,
) -> Result<R, u32> {
    let mut state = owner.lock().unwrap_or_else(|e| e.into_inner());
    if state.closed {
        return Err(LDAP_PARAM_ERROR);
    }
    f(state.pages.get_mut(&handle).ok_or(LDAP_PARAM_ERROR)?)
}

// An explicit ldap_abandon cancels only the outstanding operation. Keep
// the cursor and its previous cookie available until abandon_page or unbind.
pub(super) fn cancel(state: &mut LdapSession, id: u32) {
    for page in state.pages.values_mut() {
        if page.phase == Phase::Waiting(id) {
            page.phase = Phase::Ready;
        }
    }
}

// A broken connection cancels all outstanding requests at once. Results
// already handed to the caller can still advance their matching cursor.
pub(super) fn cancel_pending(state: &mut LdapSession) {
    for page in state.pages.values_mut() {
        if matches!(page.phase, Phase::Waiting(id) if state.pending.contains_key(&id)) {
            page.phase = Phase::Ready;
        }
    }
}

fn report(ld: usize, code: u32) -> u32 {
    set_ldap_error(ld, code);
    code
}

unsafe fn init_page<T: Copy>(
    ld: usize,
    base: *const T,
    scope: u32,
    filter: *const T,
    attrs: *const *const T,
    attrsonly: u32,
    server: *const *mut LdapControl<T>,
    client: *const *mut LdapControl<T>,
    timelimit: usize,
    sizelimit: usize,
    sort: *const *mut LdapSortKey<T>,
) -> usize {
    let Some(owner) = session(ld) else {
        set_ldap_error(ld, LDAP_PARAM_ERROR);
        return 0;
    };
    let create = || -> Result<usize, u32> {
        let time = timelimit as u32;
        let search = search::Search::from_guest(
            base,
            scope,
            filter,
            attrs,
            attrsonly,
            server,
            client,
            time,
            sizelimit as u32,
        )?;
        let mut query = Request {
            body: search.body(ld, None)?.into(),
            server: search.server.unwrap_or_else(|| {
                let state = owner.lock().unwrap_or_else(|e| e.into_inner());
                state.server_controls.clone()
            }),
            timeout: (time != 0).then(|| Duration::from_secs(time.into())),
        };
        // The cursor must be the only source of the RFC 2696 cookie.
        if query.server.iter().any(|c| {
            c.oid == controls::PAGE_OID || (!sort.is_null() && c.oid == controls::SORT_OID)
        }) {
            return Err(LDAP_PARAM_ERROR);
        }
        if !sort.is_null() {
            query.server.push(controls::sort_control(sort, 1)?);
        }
        let page = Page {
            query,
            cookie: Vec::new(),
            phase: Phase::Ready,
            last: None,
        };
        let handle = fresh_handle();
        let mut state = owner.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            return Err(LDAP_PARAM_ERROR);
        }
        state.pages.try_reserve(1).map_err(|_| LDAP_NO_MEMORY)?;
        state.pages.insert(handle, page);
        Ok(handle)
    };
    let result = create();
    set_ldap_error(ld, result.err().unwrap_or(LDAP_SUCCESS));
    result.unwrap_or(0)
}

// Arguments 9 and 10 are ULONGs in separate Win64 stack slots. Use full
// slots here so Darwin arm64 does not pack both limits into a single slot.
pub unsafe extern "win64" fn ldap_search_init_pageA(
    ld: usize,
    base: LPCSTR,
    scope: u32,
    filter: LPCSTR,
    attrs: *const LPCSTR,
    attrsonly: u32,
    server: *const *mut LdapControl<u8>,
    client: *const *mut LdapControl<u8>,
    timelimit: usize,
    sizelimit: usize,
    sort: *const *mut LdapSortKey<u8>,
) -> usize {
    init_page(
        ld, base, scope, filter, attrs, attrsonly, server, client, timelimit, sizelimit, sort,
    )
}

pub unsafe extern "win64" fn ldap_search_init_pageW(
    ld: usize,
    base: LPCWSTR,
    scope: u32,
    filter: LPCWSTR,
    attrs: *const LPCWSTR,
    attrsonly: u32,
    server: *const *mut LdapControl<u16>,
    client: *const *mut LdapControl<u16>,
    timelimit: usize,
    sizelimit: usize,
    sort: *const *mut LdapSortKey<u16>,
) -> usize {
    init_page(
        ld, base, scope, filter, attrs, attrsonly, server, client, timelimit, sizelimit, sort,
    )
}

pub unsafe extern "win64" fn ldap_search_abandon_page(ld: usize, handle: usize) -> u32 {
    if ld == 0 || handle == 0 {
        set_ldap_error(ld, LDAP_PARAM_ERROR);
        return u32::MAX;
    }
    let Some(owner) = session(ld) else {
        return report(ld, LDAP_PARAM_ERROR);
    };
    let remove = || -> Result<Option<u32>, u32> {
        let mut state = owner.lock().unwrap_or_else(|e| e.into_inner());
        if state.closed {
            return Err(LDAP_PARAM_ERROR);
        }
        let page = state.pages.get(&handle).ok_or(LDAP_PARAM_ERROR)?;
        let pending = match page.phase {
            Phase::Sending => return Err(LDAP_BUSY),
            Phase::Waiting(id) if state.pending.contains_key(&id) => Some(id),
            _ => None,
        };
        state.pages.remove(&handle);
        Ok(pending)
    };
    let code = match remove() {
        Ok(Some(id)) => ldap_abandon(ld, id),
        Ok(None) => LDAP_SUCCESS,
        Err(e) => e,
    };
    report(ld, code)
}

fn finish_send(
    owner: &Mutex<LdapSession>,
    handle: usize,
    sent: Result<u32, u32>,
) -> Result<u32, u32> {
    with_page(owner, handle, |page| {
        page.phase = match sent {
            Ok(id) => Phase::Waiting(id),
            Err(_) => Phase::Ready,
        };
        sent
    })
}

pub unsafe extern "win64" fn ldap_get_next_page(
    ld: usize,
    handle: usize,
    size: u32,
    message_id: *mut u32,
) -> u32 {
    if ld == 0 {
        set_ldap_error(ld, LDAP_PARAM_ERROR);
        return u32::MAX;
    }
    if !guest_span(message_id, 1, true) {
        return report(ld, LDAP_PARAM_ERROR);
    }
    let Some(owner) = session(ld) else {
        return report(ld, LDAP_PARAM_ERROR);
    };
    let sent = with_page(&owner, handle, |page| page.prepare(size)).and_then(|query| {
        let sent = send_request(ld, TAG_SEARCH_REQUEST, &query.body, Some(&query.server));
        finish_send(&owner, handle, sent)
    });
    if let Ok(id) = sent {
        message_id.write_unaligned(id);
    }
    report(ld, sent.err().unwrap_or(LDAP_SUCCESS))
}

fn search_reply(ld: usize, results: usize) -> Result<Arc<LdapMessage>, u32> {
    let reply = message(results).ok_or(LDAP_PARAM_ERROR)?;
    if reply.ld != ld {
        return Err(LDAP_PARAM_ERROR);
    }
    Ok(reply)
}

pub unsafe extern "win64" fn ldap_get_paged_count(
    ld: usize,
    handle: usize,
    count: *mut u32,
    results: usize,
) -> u32 {
    if ld == 0 || handle == 0 || results == 0 || !guest_span(count, 1, true) {
        return report(ld, LDAP_PARAM_ERROR);
    }
    let Some(owner) = session(ld) else {
        return report(ld, LDAP_PARAM_ERROR);
    };
    let estimate = search_reply(ld, results).and_then(|reply| {
        with_page(&owner, handle, |page| {
            // Re-reading the same live result must not rewind a newer page.
            if let Some((last, value)) = page.last {
                if last == reply.generation {
                    return Ok(value);
                }
            }
            if page.phase != Phase::Waiting(reply.id) {
                return Err(LDAP_PARAM_ERROR);
            }
            page.advance(&reply)
        })
    });
    count.write_unaligned(estimate.unwrap_or(0));
    report(ld, estimate.err().unwrap_or(LDAP_SUCCESS))
}

fn finish_sync(
    owner: &Mutex<LdapSession>,
    ld: usize,
    handle: usize,
    code: u32,
    results: usize,
) -> Result<u32, u32> {
    let reply = if code == LDAP_SUCCESS {
        search_reply(ld, results)
    } else {
        Err(code)
    };
    with_page(owner, handle, |page| {
        page.phase = Phase::Ready;
        page.advance(reply?.as_ref())
    })
}

pub unsafe extern "win64" fn ldap_get_next_page_s(
    ld: usize,
    handle: usize,
    timeout: *const LdapTimeval,
    size: u32,
    count: *mut u32,
    results: *mut usize,
) -> u32 {
    if ld == 0 || handle == 0 || count.is_null() || results.is_null() {
        set_ldap_error(ld, LDAP_PARAM_ERROR);
        return u32::MAX;
    }
    if let Err(e) = results::check_slots(&[results::slot(count), results::slot(results)]) {
        return report(ld, e);
    }
    let Some(owner) = session(ld) else {
        return report(ld, LDAP_PARAM_ERROR);
    };
    let timeout = match read_timeout(timeout) {
        Ok(Some(t)) if t.is_zero() => return report(ld, LDAP_PARAM_ERROR),
        Ok(t) => t,
        Err(e) => return report(ld, e),
    };
    let query = match with_page(&owner, handle, |page| page.prepare(size)) {
        Ok(request) => request,
        Err(e) => {
            // Wine clears both slots at exhaustion. A rejected request
            // (such as an out-of-range page size) leaves them untouched.
            if e == LDAP_NO_RESULTS_RETURNED {
                count.write_unaligned(0);
                results.write_unaligned(0);
            }
            return report(ld, e);
        }
    };
    let (code, response) = sync_request(
        ld,
        TAG_SEARCH_REQUEST,
        &query.body,
        Some(&query.server),
        timeout.or(query.timeout),
    )
    .and_then(search::save_search_result)
    .unwrap_or_else(|e| (e, 0));
    let estimate = finish_sync(&owner, ld, handle, code, response);
    // A server error can carry caller-owned partial results. Only a
    // successful search reaches page parsing and writes the estimate.
    results.write_unaligned(response);
    if code == LDAP_SUCCESS {
        count.write_unaligned(estimate.unwrap_or(0));
    }
    report(ld, estimate.err().unwrap_or(LDAP_SUCCESS))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn page_bindings_preserve_win64_slots_and_alias() {
        type Init<T> = unsafe extern "win64" fn(
            usize,
            *const T,
            u32,
            *const T,
            *const *const T,
            u32,
            *const *mut LdapControl<T>,
            *const *mut LdapControl<T>,
            usize,
            usize,
            *const *mut LdapSortKey<T>,
        ) -> usize;
        let a: Init<u8> = ldap_search_init_pageA;
        let w: Init<u16> = ldap_search_init_pageW;
        let next: unsafe extern "win64" fn(usize, usize, u32, *mut u32) -> u32 = ldap_get_next_page;
        let sync: unsafe extern "win64" fn(
            usize,
            usize,
            *const LdapTimeval,
            u32,
            *mut u32,
            *mut usize,
        ) -> u32 = ldap_get_next_page_s;
        let count: unsafe extern "win64" fn(usize, usize, *mut u32, usize) -> u32 =
            ldap_get_paged_count;
        let abandon: unsafe extern "win64" fn(usize, usize) -> u32 = ldap_search_abandon_page;
        for (ord, name, addr) in [
            (134, "ldap_get_next_page", next as *const ()),
            (135, "ldap_get_next_page_s", sync as *const ()),
            (138, "ldap_get_paged_count", count as *const ()),
            (191, "ldap_search_abandon_page", abandon as *const ()),
            (204, "ldap_search_init_page", a as *const ()),
            (205, "ldap_search_init_pageA", a as *const ()),
            (206, "ldap_search_init_pageW", w as *const ()),
        ] {
            assert_eq!(crate::lookup("wldap32.dll", name), Some(addr), "{name}");
            assert_eq!(
                crate::lookup_ordinal("wldap32.dll", ord),
                Some(addr),
                "{name}"
            );
        }
    }

    // Exercise page responses using only locally built LDAP messages. No
    // session is connected and these tests require no directory or account.
    fn reply(ld: usize, id: u32, controls: Vec<Control>) -> usize {
        let (status, handle) = search::save_search_result(LdapMessage {
            ld,
            id,
            msg_type: TAG_SEARCH_RESULT_DONE as u32,
            controls,
            result: Some(Default::default()),
            ..Default::default()
        })
        .unwrap();
        assert_eq!(status, LDAP_SUCCESS);
        handle
    }

    unsafe fn wide_page(ld: usize) -> usize {
        let mut storage = [0usize; 2];
        let dn = storage.as_mut_ptr().cast::<u8>().add(1).cast::<u16>();
        for (i, c) in "dc=é\0".encode_utf16().enumerate() {
            dn.add(i).write_unaligned(c);
        }
        let handle = ldap_search_init_pageW(
            ld,
            dn,
            2,
            ptr::null(),
            ptr::null(),
            0,
            ptr::null(),
            ptr::null(),
            0,
            0,
            ptr::null(),
        );
        assert_ne!(handle, 0);
        handle
    }

    fn prepare(owner: &Mutex<LdapSession>, handle: usize, size: u32) -> Request {
        with_page(owner, handle, |p| p.prepare(size)).unwrap()
    }

    #[test]
    fn copied_controls_and_binary_cookie_survive_message_release() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let owner = session(ld).unwrap();
            let handle = {
                let mut value = [0x12, 0x00, 0xfe];
                let mut server = LdapControl {
                    oid: b"1.2.3\0".as_ptr().cast_mut(),
                    value: BerVal {
                        bv_len: 3,
                        bv_val: value.as_mut_ptr(),
                    },
                    critical: 0,
                };
                let mut key = LdapSortKey {
                    attr: b"cn\0".as_ptr().cast_mut(),
                    rule: ptr::null_mut(),
                    reverse: 1,
                };
                let servers = [ptr::addr_of_mut!(server), ptr::null_mut()];
                let sort = [ptr::addr_of_mut!(key), ptr::null_mut()];
                let attrs = [b"cn\0".as_ptr(), ptr::null()];
                let handle = ldap_search_init_pageA(
                    ld,
                    b"dc=test\0".as_ptr(),
                    2,
                    b"(cn=*)\0".as_ptr(),
                    attrs.as_ptr(),
                    0,
                    servers.as_ptr(),
                    ptr::null(),
                    0xabcd_0000_0000_0005,
                    0x5678_0000_0000_0020,
                    sort.as_ptr(),
                );
                value.fill(0);
                handle
            };
            assert_ne!(handle, 0);
            let first = prepare(&owner, handle, 3);
            assert_eq!(first.timeout, Some(Duration::from_secs(5)));
            assert_eq!(
                first.body.as_ref(),
                b"\x04\x07dc=test\x0a\x01\x02\x0a\x01\x00\x02\x01\x20\x02\x01\x05\x01\x01\x00\x87\x02cn\x30\x04\x04\x02cn"
            );
            assert_eq!(first.server.len(), 3);
            assert_eq!(first.server[0].oid, controls::PAGE_OID);
            assert!(first.server[0].critical);
            assert_eq!(controls::parse_page(&first.server), Ok((3, vec![])));
            assert_eq!(first.server[1].value, Some(vec![0x12, 0, 0xfe]));
            assert_eq!(first.server[2].oid, controls::SORT_OID);
            assert_eq!(ldap_search_abandon_page(ld, handle), LDAP_BUSY);
            assert_eq!(finish_send(&owner, handle, Ok(7)), Ok(7));

            let cookie = b"\x00\xff\x80\x01";
            let one = reply(ld, 7, vec![controls::page_control(0, cookie).unwrap()]);
            let mut slots = [usize::MAX; 3];
            let count = slots.as_mut_ptr().cast::<u8>().add(1).cast::<u32>();
            let results = slots.as_mut_ptr().cast::<u8>().add(9).cast::<usize>();
            assert_eq!(ldap_get_paged_count(ld, handle, count, one), LDAP_SUCCESS);
            assert_eq!(count.read_unaligned(), 0);
            ldap_msgfree(one);
            assert_eq!(
                ldap_get_paged_count(ld, handle, count, one),
                LDAP_PARAM_ERROR
            );

            owner.lock().unwrap().deref_aliases = 3;
            let second = prepare(&owner, handle, 5);
            assert_eq!(first.body, second.body);
            assert_eq!(
                controls::parse_page(&second.server),
                Ok((5, cookie.to_vec()))
            );
            let two = reply(ld, 8, vec![controls::page_control(17, &[]).unwrap()]);
            assert_eq!(finish_sync(&owner, ld, handle, LDAP_SUCCESS, two), Ok(17));
            assert_eq!(ldap_get_paged_count(ld, handle, count, two), LDAP_SUCCESS);
            assert_eq!(count.read_unaligned(), 17);
            ldap_msgfree(two);
            assert_eq!(
                ldap_get_next_page_s(ld, handle, ptr::null(), 5, count, results),
                LDAP_NO_RESULTS_RETURNED
            );
            assert_eq!(count.read_unaligned(), 0);
            assert_eq!(results.read_unaligned(), 0);
            assert_eq!(
                ldap_get_next_page(ld, handle, 5, count),
                LDAP_NO_RESULTS_RETURNED
            );
            assert_eq!(ldap_search_abandon_page(ld, handle), LDAP_SUCCESS);
            assert_eq!(ldap_search_abandon_page(ld, handle), LDAP_PARAM_ERROR);
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
        }
    }

    #[test]
    fn only_matching_complete_replies_can_advance_a_cursor() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let owner = session(ld).unwrap();
            let other = ldap_initA(ptr::null(), 0);
            let handle = wide_page(ld);
            assert_eq!(ldap_search_abandon_page(other, handle), LDAP_PARAM_ERROR);
            prepare(&owner, handle, 10);
            assert_eq!(finish_send(&owner, handle, Ok(9)), Ok(9));
            let mut count = u32::MAX;
            assert_eq!(ldap_get_next_page(ld, handle, 10, &mut count), LDAP_BUSY);
            for wrong in [reply(other, 9, vec![]), reply(ld, 10, vec![])] {
                assert_eq!(
                    ldap_get_paged_count(ld, handle, &mut count, wrong),
                    LDAP_PARAM_ERROR
                );
                ldap_msgfree(wrong);
            }
            let partial = save_message(LdapMessage {
                ld,
                id: 9,
                msg_type: TAG_SEARCH_RESULT_ENTRY as u32,
                entries: vec![LdapEntryNode {
                    dn: "cn=one".into(),
                    attrs: vec![],
                }],
                ..Default::default()
            });
            assert_eq!(
                ldap_get_paged_count(ld, handle, &mut count, partial),
                LDAP_NO_RESULTS_RETURNED
            );
            ldap_msgfree(partial);
            let one = reply(ld, 9, vec![controls::page_control(12, b"opaque").unwrap()]);
            assert_eq!(
                ldap_get_paged_count(ld, handle, &mut count, one),
                LDAP_SUCCESS
            );
            assert_eq!(count, 12);
            prepare(&owner, handle, 10);
            assert_eq!(finish_send(&owner, handle, Ok(11)), Ok(11));
            assert_eq!(
                ldap_get_paged_count(ld, handle, &mut count, one),
                LDAP_PARAM_ERROR
            );
            ldap_msgfree(one);
            let malformed = Control {
                oid: controls::PAGE_OID.to_owned(),
                value: Some(vec![0x30, 0x04, 0x02, 0x01, 0x01]),
                ..Default::default()
            };
            let two = reply(ld, 11, vec![malformed]);
            assert_eq!(
                ldap_get_paged_count(ld, handle, &mut count, two),
                LDAP_DECODING_ERROR
            );
            assert_eq!(count, 0);
            ldap_msgfree(two);

            let retry = prepare(&owner, handle, 1);
            assert_eq!(
                controls::parse_page(&retry.server),
                Ok((1, b"opaque".to_vec()))
            );
            let last = reply(ld, 12, vec![]);
            assert_eq!(finish_sync(&owner, ld, handle, LDAP_SUCCESS, last), Ok(0));
            ldap_msgfree(last);
            assert_eq!(
                ldap_get_next_page(ld, handle, 1, &mut count),
                LDAP_NO_RESULTS_RETURNED
            );
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
            assert_eq!(ldap_search_abandon_page(ld, handle), LDAP_PARAM_ERROR);
            assert_eq!(with_page(&owner, handle, |_| Ok(())), Err(LDAP_PARAM_ERROR));
            assert_eq!(ldap_unbind_s(other), LDAP_SUCCESS);
        }
    }

    #[test]
    fn snapshot_default_controls_and_reject_conflicting_cookies() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let owner = session(ld).unwrap();
            let default = Control {
                oid: "1.2.3".into(),
                value: Some(vec![0, 5]),
                ..Default::default()
            };
            owner.lock().unwrap().server_controls = vec![default.clone()];
            let handle = wide_page(ld);
            owner.lock().unwrap().server_controls =
                vec![controls::page_control(2, b"other").unwrap()];
            let request = prepare(&owner, handle, 4);
            assert_eq!(request.server[1..], [default]);
            assert_eq!(controls::parse_page(&request.server), Ok((4, vec![])));
            assert_eq!(
                finish_send(&owner, handle, Err(LDAP_SERVER_DOWN)),
                Err(LDAP_SERVER_DOWN)
            );
            assert_eq!(ldap_search_abandon_page(ld, handle), LDAP_SUCCESS);
            assert_eq!(
                ldap_search_init_pageA(
                    ld,
                    ptr::null(),
                    0,
                    ptr::null(),
                    ptr::null(),
                    0,
                    ptr::null(),
                    ptr::null(),
                    0,
                    0,
                    ptr::null(),
                ),
                0
            );
            assert_eq!(LdapGetLastError(), LDAP_PARAM_ERROR);
            // Explicitly passing a zero-length vector suppresses defaults.
            let empty = [ptr::null_mut()];
            let explicit = ldap_search_init_pageA(
                ld,
                ptr::null(),
                0,
                ptr::null(),
                ptr::null(),
                0,
                empty.as_ptr(),
                ptr::null(),
                0,
                0,
                ptr::null(),
            );
            assert_ne!(explicit, 0);
            assert_eq!(ldap_search_abandon_page(ld, explicit), LDAP_SUCCESS);
            assert!(owner.lock().unwrap().pages.is_empty());
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
        }
    }

    #[test]
    fn invalid_arguments_cancellation_and_transport_failure_allow_retry() {
        unsafe {
            let ld = ldap_initA(ptr::null(), 0);
            let owner = session(ld).unwrap();
            let handle = wide_page(ld);
            let mut count = 99;
            let mut result = usize::MAX;
            assert_eq!(ldap_search_abandon_page(ld, 0), u32::MAX);
            assert_eq!(ldap_get_next_page(0, handle, 1, &mut count), u32::MAX);
            assert_eq!(
                ldap_get_next_page(ld, handle, 1, ptr::null_mut()),
                LDAP_PARAM_ERROR
            );
            assert_eq!(
                ldap_get_paged_count(ld, handle, &mut count, 0),
                LDAP_PARAM_ERROR
            );
            assert_eq!(
                ldap_get_next_page_s(ld, handle, ptr::null(), 1, ptr::null_mut(), &mut result),
                u32::MAX
            );
            assert_eq!(
                ldap_get_next_page_s(ld, handle, ptr::null(), u32::MAX, &mut count, &mut result),
                LDAP_PARAM_ERROR
            );
            assert_eq!(LdapGetLastError(), LDAP_PARAM_ERROR);
            assert_eq!((count, result), (99, usize::MAX));
            assert_eq!(
                ldap_get_next_page(ld, handle, u32::MAX, &mut count),
                LDAP_PARAM_ERROR
            );
            assert_eq!(count, 99);
            let mut overlap = usize::MAX;
            let out = ptr::addr_of_mut!(overlap);
            assert_eq!(
                ldap_get_next_page_s(ld, handle, ptr::null(), 1, out.cast(), out),
                LDAP_PARAM_ERROR
            );
            assert_eq!(overlap, usize::MAX);
            let timeout = LdapTimeval {
                tv_sec: -1,
                tv_usec: 0,
            };
            assert_eq!(
                ldap_get_next_page_s(ld, handle, &timeout, 1, &mut count, &mut result),
                LDAP_PARAM_ERROR
            );

            prepare(&owner, handle, 1);
            assert_eq!(finish_send(&owner, handle, Ok(42)), Ok(42));
            cancel(&mut owner.lock().unwrap(), 42);
            prepare(&owner, handle, 1);
            assert_eq!(
                finish_send(&owner, handle, Err(LDAP_SERVER_DOWN)),
                Err(LDAP_SERVER_DOWN)
            );
            prepare(&owner, handle, 1);
            assert_eq!(
                finish_sync(&owner, ld, handle, LDAP_TIMEOUT, 0),
                Err(LDAP_TIMEOUT)
            );
            prepare(&owner, handle, 1);
            let wrong = reply(
                ld,
                43,
                vec![Control {
                    oid: "1.2.3".into(),
                    ..Default::default()
                }],
            );
            assert_eq!(
                finish_sync(&owner, ld, handle, LDAP_SUCCESS, wrong),
                Err(LDAP_CONTROL_NOT_FOUND)
            );
            ldap_msgfree(wrong);
            assert_eq!(ldap_search_abandon_page(ld, handle), LDAP_SUCCESS);
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
        }
    }
}
