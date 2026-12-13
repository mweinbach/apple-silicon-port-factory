//! WinLDAP search entry points and RFC 4511/4515 request encoding.
//! API behavior adapted from Wine 12.0-rc2 dlls/wldap32/search.c,
//! Copyright 2005 Hans Leidekker. LGPL-2.1-or-later. See LICENSE-LGPL-2.1.

use super::*;

// Lengths can grow past the input size when encoding a long filter or an
// array containing many pointers to the same guest string.
fn append(out: &mut Vec<u8>, bytes: &[u8]) -> Result<(), u32> {
    if out
        .len()
        .checked_add(bytes.len())
        .is_none_or(|n| n > MAX_BER_LEN)
    {
        return Err(LDAP_ENCODING_ERROR);
    }
    out.try_reserve(bytes.len()).map_err(|_| LDAP_NO_MEMORY)?;
    out.extend_from_slice(bytes);
    Ok(())
}

fn push_tlv(out: &mut Vec<u8>, tag: u8, bytes: &[u8]) -> Result<(), u32> {
    out.push(tag);
    ber_push_len(out, bytes.len());
    append(out, bytes)
}

// Only unescaped ASCII punctuation delimits the filter. A backslash either
// starts a pair of hex digits or quotes one legacy LDAPv2 metacharacter.
fn delimiter(text: &str, symbols: &[u8]) -> Option<usize> {
    let mut bytes = text.bytes().enumerate();
    while let Some((i, b)) = bytes.next() {
        if b == b'\\' {
            bytes.next();
        } else if symbols.contains(&b) {
            return Some(i);
        }
    }
    None
}

pub(super) fn unescape_ldap_value(text: &str) -> Result<Vec<u8>, u32> {
    let mut out = Vec::with_capacity(text.len());
    let mut bytes = text.bytes();
    while let Some(b) = bytes.next() {
        if b != b'\\' {
            out.push(b);
            continue;
        }
        let high = bytes.next().ok_or(LDAP_FILTER_ERROR)?;
        if matches!(high, b'\\' | b'*' | b'(' | b')') {
            out.push(high);
            continue;
        }
        let low = bytes.next().ok_or(LDAP_FILTER_ERROR)?;
        let high = (high as char).to_digit(16).ok_or(LDAP_FILTER_ERROR)?;
        let low = (low as char).to_digit(16).ok_or(LDAP_FILTER_ERROR)?;
        out.push((high * 16 + low) as u8);
    }
    Ok(out)
}

fn valid_description_or_oid(text: &str) -> bool {
    if text.as_bytes().first().is_some_and(u8::is_ascii_alphabetic) {
        return text.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-');
    }
    super::valid_oid(text)
}

// RFC 4512 AttributeDescription for assertions and compare requests.
pub(super) fn valid_attribute(text: &str) -> bool {
    let mut parts = text.split(';');
    valid_description_or_oid(parts.next().unwrap_or_default())
        && parts.all(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'-'))
}

// MatchingRuleAssertion uses implicit context tags in a fixed order.
// The attribute type may be omitted only when a matching rule is given.
fn extensible_match(key: &str, value: &str) -> Result<Vec<u8>, u32> {
    let mut fields = key.split(':').peekable();
    let attr = fields.next().unwrap_or_default();
    let dn = fields.next_if(|s| s.eq_ignore_ascii_case("dn")).is_some();
    let rule = fields.next();
    if fields.next().is_some()
        || (attr.is_empty() && rule.is_none())
        || (!attr.is_empty() && !valid_attribute(attr))
        || rule.is_some_and(|s| !valid_description_or_oid(s))
    {
        return Err(LDAP_FILTER_ERROR);
    }
    let mut body = Vec::new();
    if let Some(rule) = rule {
        push_tlv(&mut body, 0x81, rule.as_bytes())?;
    }
    if !attr.is_empty() {
        push_tlv(&mut body, 0x82, attr.as_bytes())?;
    }
    push_tlv(&mut body, 0x83, &unescape_ldap_value(value)?)?;
    if dn {
        body.extend_from_slice(&[0x84, 1, 0xff]);
    }
    Ok(ber_tlv(0xa9, &body))
}

fn substrings(mut value: &str) -> Result<Vec<u8>, u32> {
    let mut pieces = Vec::new();
    let mut first = true;
    while let Some(i) = delimiter(value, b"*") {
        if i != 0 {
            let tag = if first { 0x80 } else { 0x81 };
            push_tlv(&mut pieces, tag, &unescape_ldap_value(&value[..i])?)?;
        } else if !first {
            return Err(LDAP_FILTER_ERROR);
        }
        first = false;
        value = &value[i + 1..];
    }
    if !value.is_empty() {
        push_tlv(&mut pieces, 0x82, &unescape_ldap_value(value)?)?;
    }
    Ok(pieces)
}

fn encode_simple_filter(expr: &str) -> Result<Vec<u8>, u32> {
    // Only the first equals sign belongs to the operator. Comparison-like
    // strings inside an assertion are part of the value.
    let (lhs, value) = expr.split_once('=').ok_or(LDAP_FILTER_ERROR)?;
    let (key, tag) = match lhs.as_bytes().last() {
        Some(b'>') => (&lhs[..lhs.len() - 1], 0xa5),
        Some(b'<') => (&lhs[..lhs.len() - 1], 0xa6),
        Some(b'~') => (&lhs[..lhs.len() - 1], 0xa8),
        Some(b':') => (&lhs[..lhs.len() - 1], 0xa9),
        _ => (lhs, 0xa3),
    };
    let key = key.trim();
    let wildcard = delimiter(value, b"*").is_some();
    if delimiter(value, b"()\0").is_some() || (wildcard && tag != 0xa3) {
        return Err(LDAP_FILTER_ERROR);
    }
    if tag == 0xa9 {
        return extensible_match(key, value);
    }
    if !valid_attribute(key) {
        return Err(LDAP_FILTER_ERROR);
    }
    if value == "*" {
        return Ok(ber_tlv(0x87, key.as_bytes()));
    }
    let mut body = ber_octet_string(key.as_bytes());
    if wildcard {
        push_tlv(&mut body, TAG_SEQUENCE, &substrings(value)?)?;
        return Ok(ber_tlv(0xa4, &body));
    }
    push_tlv(&mut body, TAG_OCTET_STRING, &unescape_ldap_value(value)?)?;
    Ok(ber_tlv(tag, &body))
}

fn parse_filter_node(text: &str, depth: usize) -> Result<(Vec<u8>, &str), u32> {
    if depth >= 128 {
        return Err(LDAP_FILTER_ERROR);
    }
    let inner = text.strip_prefix('(').ok_or(LDAP_FILTER_ERROR)?;
    let tag = match inner.as_bytes().first() {
        Some(b'&') => 0xa0,
        Some(b'|') => 0xa1,
        Some(b'!') => 0xa2,
        _ => {
            let end = delimiter(inner, b"()").ok_or(LDAP_FILTER_ERROR)?;
            let rest = inner[end..].strip_prefix(')').ok_or(LDAP_FILTER_ERROR)?;
            return Ok((encode_simple_filter(&inner[..end])?, rest));
        }
    };
    let mut children = Vec::new();
    let mut rest = inner[1..].trim_start();
    while rest.starts_with('(') {
        let (child, tail) = parse_filter_node(rest, depth + 1)?;
        append(&mut children, &child)?;
        rest = tail.trim_start();
        if tag == 0xa2 {
            break;
        }
    }
    // RFC 4526 defines empty AND and OR as absolute true and false.
    // Only NOT requires exactly one child.
    if tag == 0xa2 && children.is_empty() {
        return Err(LDAP_FILTER_ERROR);
    }
    let rest = rest.strip_prefix(')').ok_or(LDAP_FILTER_ERROR)?;
    Ok((ber_tlv(tag, &children), rest))
}

pub(super) fn encode_filter_str(raw: &str) -> Result<Vec<u8>, u32> {
    if raw.len() > MAX_BER_LEN {
        return Err(LDAP_ENCODING_ERROR);
    }
    let text = raw.trim();
    if !text.starts_with('(') {
        // WinLDAP also permits a bare assertion at the top level.
        return encode_simple_filter(text);
    }
    let (encoded, rest) = parse_filter_node(text, 0)?;
    if !rest.trim().is_empty() {
        return Err(LDAP_FILTER_ERROR);
    }
    Ok(encoded)
}

// Paged searches can snapshot a complete request and its controls before
// the caller releases the guest strings and pointer arrays.
pub(super) struct Search {
    base_and_scope: Vec<u8>,
    selection: Vec<u8>,
    time_limit: u32,
    size_limit: Option<u32>,
    pub(super) server: Option<Vec<Control>>,
}

impl Search {
    pub(super) unsafe fn from_guest<T: Copy>(
        base: *const T,
        scope: u32,
        filter: *const T,
        attrs: *const *const T,
        attrsonly: u32,
        server: *const *mut LdapControl<T>,
        client: *const *mut LdapControl<T>,
        time_limit: u32,
        size_limit: impl Into<Option<u32>>,
    ) -> Result<Self, u32> {
        let size_limit = size_limit.into();
        if scope > 2
            || time_limit > i32::MAX as u32
            || size_limit.is_some_and(|n| n > i32::MAX as u32)
        {
            return Err(LDAP_PARAM_ERROR);
        }

        // This client implements no client controls. Optional ones can be
        // ignored, but a critical control must fail before sending a request.
        if read_controls(client)?.iter().any(|c| c.critical) {
            return Err(LDAP_NOT_SUPPORTED);
        }
        let server = (!server.is_null())
            .then(|| read_controls(server))
            .transpose()?;
        let base = if base.is_null() {
            String::new()
        } else {
            read_text(base)?
        };
        let mut base_and_scope = Vec::new();
        push_tlv(&mut base_and_scope, TAG_OCTET_STRING, base.as_bytes())?;
        append(&mut base_and_scope, &ber_enumerated(scope.into()))?;

        let mut selection = ber_boolean(attrsonly != 0);
        let filter = if filter.is_null() {
            ber_tlv(0x87, b"objectClass")
        } else {
            encode_filter_str(&read_text(filter)?)?
        };
        append(&mut selection, &filter)?;
        let mut names = Vec::new();
        if !attrs.is_null() {
            let count =
                terminated_len(attrs, MAX_BER_LEN, |p| p.is_null()).ok_or(LDAP_PARAM_ERROR)?;
            for i in 0..count {
                let name = read_text(attrs.wrapping_add(i).read_unaligned())?;
                push_tlv(&mut names, TAG_OCTET_STRING, name.as_bytes())?;
            }
        }
        push_tlv(&mut selection, TAG_SEQUENCE, &names)?;
        Ok(Self {
            base_and_scope,
            selection,
            time_limit,
            size_limit,
            server,
        })
    }

    pub(super) fn body(&self, ld: usize, timeout: Option<Duration>) -> Result<Vec<u8>, u32> {
        let (deref, size_limit, time_limit) = {
            let session = session(ld).ok_or(LDAP_PARAM_ERROR)?;
            let session = session.lock().unwrap_or_else(|e| e.into_inner());
            if session.closed {
                return Err(LDAP_PARAM_ERROR);
            }
            (
                session.deref_aliases,
                session.size_limit,
                session.time_limit,
            )
        };
        // The legacy entry points inherit the session size limit. Extended
        // calls can explicitly request an unlimited search with a zero size.
        let size_limit = self.size_limit.unwrap_or(size_limit);
        let time_limit = match timeout {
            Some(t) if t.is_zero() => return Err(LDAP_PARAM_ERROR),
            // LDAP timeLimit has whole-second resolution. A subsecond wait
            // must still request a nonzero limit from the server.
            Some(t) => u32::try_from(t.as_secs().max(1)).map_err(|_| LDAP_PARAM_ERROR)?,
            None if self.time_limit != 0 => self.time_limit,
            None => time_limit,
        };
        if deref > 3 || size_limit > i32::MAX as u32 || time_limit > i32::MAX as u32 {
            return Err(LDAP_PARAM_ERROR);
        }
        let mut body = self.base_and_scope.clone();
        append(&mut body, &ber_enumerated(deref.into()))?;
        append(&mut body, &ber_integer(size_limit.into()))?;
        append(&mut body, &ber_integer(time_limit.into()))?;
        append(&mut body, &self.selection)?;
        Ok(body)
    }

    fn send(&self, ld: usize) -> Result<u32, u32> {
        let body = self.body(ld, None)?;
        send_request(ld, TAG_SEARCH_REQUEST, &body, self.server.as_deref())
    }

    fn sync(&self, ld: usize, timeout: Option<Duration>) -> Result<(u32, usize), u32> {
        let timeout = timeout.or_else(|| {
            (self.time_limit != 0).then(|| Duration::from_secs(self.time_limit.into()))
        });
        let body = self.body(ld, timeout)?;
        let msg = sync_request(
            ld,
            TAG_SEARCH_REQUEST,
            &body,
            self.server.as_deref(),
            timeout,
        )?;
        save_search_result(msg)
    }
}

pub(super) fn save_search_result(msg: LdapMessage) -> Result<(u32, usize), u32> {
    if msg.msg_type != TAG_SEARCH_RESULT_DONE as u32 {
        return Err(LDAP_PROTOCOL_ERROR);
    }
    let status = msg.result.as_ref().ok_or(LDAP_DECODING_ERROR)?.code;
    // A server error (including a size or time limit) can accompany
    // useful partial entries. The caller owns the result in either case.
    let handle = save_message(msg);
    if handle == 0 {
        return Err(LDAP_NO_MEMORY);
    }
    Ok((status, handle))
}

enum Output {
    Async(*mut u32),
    Sync(*const LdapTimeval, *mut usize),
}

unsafe fn submit<T: Copy>(
    ld: usize,
    base: *const T,
    scope: u32,
    filter: *const T,
    attrs: *const *const T,
    attrsonly: u32,
    server: *const *mut LdapControl<T>,
    client: *const *mut LdapControl<T>,
    time_limit: u32,
    size_limit: Option<u32>,
    output: Output,
) -> u32 {
    // Keep the original guest header alive through error reporting. A
    // concurrent unbind must not let a new session reuse this address while
    // we are parsing guest input or waiting to submit the request.
    let owner = session(ld);
    let status = (|| {
        match output {
            Output::Async(id) if !guest_span(id, 1, true) => return Err(LDAP_PARAM_ERROR),
            Output::Sync(_, res) => {
                if !guest_span(res, 1, true) {
                    return Err(LDAP_PARAM_ERROR);
                }
                res.write_unaligned(0);
            }
            _ => {}
        }
        if owner.is_none() {
            return Err(LDAP_PARAM_ERROR);
        }
        let search = Search::from_guest(
            base, scope, filter, attrs, attrsonly, server, client, time_limit, size_limit,
        )?;
        match output {
            Output::Async(id) => {
                id.write_unaligned(search.send(ld)?);
                Ok(LDAP_SUCCESS)
            }
            Output::Sync(tv, res) => {
                let (status, handle) = search.sync(ld, read_timeout(tv)?)?;
                res.write_unaligned(handle);
                Ok(status)
            }
        }
    })()
    .unwrap_or_else(|err| err);
    set_ldap_error(ld, status);
    drop(owner);
    status
}

unsafe fn search_id<T: Copy>(
    ld: usize,
    base: *const T,
    scope: u32,
    filter: *const T,
    attrs: *const *const T,
    attrsonly: u32,
) -> u32 {
    let mut id = u32::MAX;
    submit(
        ld,
        base,
        scope,
        filter,
        attrs,
        attrsonly,
        ptr::null(),
        ptr::null(),
        0,
        None,
        Output::Async(&mut id),
    );
    id
}

pub unsafe extern "win64" fn ldap_searchA(
    ld: usize,
    base: LPCSTR,
    scope: u32,
    filter: LPCSTR,
    attrs: *const LPCSTR,
    attrsonly: u32,
) -> u32 {
    search_id(ld, base, scope, filter, attrs, attrsonly)
}

pub unsafe extern "win64" fn ldap_searchW(
    ld: usize,
    base: LPCWSTR,
    scope: u32,
    filter: LPCWSTR,
    attrs: *const LPCWSTR,
    attrsonly: u32,
) -> u32 {
    search_id(ld, base, scope, filter, attrs, attrsonly)
}

// The dispatcher passes Win64 arguments 9 and 10 in separate 8-byte slots.
// Darwin would pack adjacent ULONGs into one slot. Widen only the first on
// ARM64, discard its high bits, and leave the pointer in slot 11 aligned.
#[cfg(target_arch = "aarch64")]
type TimeLimitSlot = usize;
#[cfg(not(target_arch = "aarch64"))]
type TimeLimitSlot = u32;

pub unsafe extern "win64" fn ldap_search_extA(
    ld: usize,
    base: LPCSTR,
    scope: u32,
    filter: LPCSTR,
    attrs: *const LPCSTR,
    attrsonly: u32,
    server: *const *mut LdapControl<u8>,
    client: *const *mut LdapControl<u8>,
    time_limit: TimeLimitSlot,
    size_limit: u32,
    message: *mut u32,
) -> u32 {
    submit(
        ld,
        base,
        scope,
        filter,
        attrs,
        attrsonly,
        server,
        client,
        time_limit as u32,
        Some(size_limit),
        Output::Async(message),
    )
}

pub unsafe extern "win64" fn ldap_search_extW(
    ld: usize,
    base: LPCWSTR,
    scope: u32,
    filter: LPCWSTR,
    attrs: *const LPCWSTR,
    attrsonly: u32,
    server: *const *mut LdapControl<u16>,
    client: *const *mut LdapControl<u16>,
    time_limit: TimeLimitSlot,
    size_limit: u32,
    message: *mut u32,
) -> u32 {
    submit(
        ld,
        base,
        scope,
        filter,
        attrs,
        attrsonly,
        server,
        client,
        time_limit as u32,
        Some(size_limit),
        Output::Async(message),
    )
}

pub unsafe extern "win64" fn ldap_search_ext_sA(
    ld: usize,
    base: LPCSTR,
    scope: u32,
    filter: LPCSTR,
    attrs: *const LPCSTR,
    attrsonly: u32,
    server: *const *mut LdapControl<u8>,
    client: *const *mut LdapControl<u8>,
    timeout: *const LdapTimeval,
    size_limit: u32,
    res: *mut usize,
) -> u32 {
    submit(
        ld,
        base,
        scope,
        filter,
        attrs,
        attrsonly,
        server,
        client,
        0,
        Some(size_limit),
        Output::Sync(timeout, res),
    )
}

pub unsafe extern "win64" fn ldap_search_ext_sW(
    ld: usize,
    base: LPCWSTR,
    scope: u32,
    filter: LPCWSTR,
    attrs: *const LPCWSTR,
    attrsonly: u32,
    server: *const *mut LdapControl<u16>,
    client: *const *mut LdapControl<u16>,
    timeout: *const LdapTimeval,
    size_limit: u32,
    res: *mut usize,
) -> u32 {
    submit(
        ld,
        base,
        scope,
        filter,
        attrs,
        attrsonly,
        server,
        client,
        0,
        Some(size_limit),
        Output::Sync(timeout, res),
    )
}

pub unsafe extern "win64" fn ldap_search_sA(
    ld: usize,
    base: LPCSTR,
    scope: u32,
    filter: LPCSTR,
    attrs: *const LPCSTR,
    attrsonly: u32,
    res: *mut usize,
) -> u32 {
    ldap_search_stA(ld, base, scope, filter, attrs, attrsonly, ptr::null(), res)
}

pub unsafe extern "win64" fn ldap_search_sW(
    ld: usize,
    base: LPCWSTR,
    scope: u32,
    filter: LPCWSTR,
    attrs: *const LPCWSTR,
    attrsonly: u32,
    res: *mut usize,
) -> u32 {
    ldap_search_stW(ld, base, scope, filter, attrs, attrsonly, ptr::null(), res)
}

pub unsafe extern "win64" fn ldap_search_stA(
    ld: usize,
    base: LPCSTR,
    scope: u32,
    filter: LPCSTR,
    attrs: *const LPCSTR,
    attrsonly: u32,
    timeout: *const LdapTimeval,
    res: *mut usize,
) -> u32 {
    submit(
        ld,
        base,
        scope,
        filter,
        attrs,
        attrsonly,
        ptr::null(),
        ptr::null(),
        0,
        None,
        Output::Sync(timeout, res),
    )
}

pub unsafe extern "win64" fn ldap_search_stW(
    ld: usize,
    base: LPCWSTR,
    scope: u32,
    filter: LPCWSTR,
    attrs: *const LPCWSTR,
    attrsonly: u32,
    timeout: *const LdapTimeval,
    res: *mut usize,
) -> u32 {
    submit(
        ld,
        base,
        scope,
        filter,
        attrs,
        attrsonly,
        ptr::null(),
        ptr::null(),
        0,
        None,
        Output::Sync(timeout, res),
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::ptr::{null, null_mut};

    #[test]
    fn filter_wire_format() {
        for (filter, expected) in [
            ("ou=*", b"\x87\x02ou".as_slice()),
            ("(&)", b"\xa0\0"),
            ("(|)", b"\xa1\0"),
            ("(cn=a>=b)", b"\xa3\x0a\x04\x02cn\x04\x04a>=b"),
            (r"(cn=\2A\00\ff)", b"\xa3\x09\x04\x02cn\x04\x03*\0\xff"),
            (r"(cn=\(\*\)\\)", b"\xa3\x0a\x04\x02cn\x04\x04(*)\\"),
            (
                r"(cn=a*b*\2a)",
                b"\xa4\x0f\x04\x02cn\x30\x09\x80\x01a\x81\x01b\x82\x01*",
            ),
            ("(x>=1)", b"\xa5\x06\x04\x01x\x04\x011"),
            ("(x<=1)", b"\xa6\x06\x04\x01x\x04\x011"),
            (
                "(cn;lang-en~=é)",
                b"\xa8\x10\x04\x0acn;lang-en\x04\x02\xc3\xa9",
            ),
            (
                r"(cn:dn:1.2.3:=\00A)",
                b"\xa9\x12\x81\x051.2.3\x82\x02cn\x83\x02\0A\x84\x01\xff",
            ),
            ("(:1.2:=)", b"\xa9\x07\x81\x031.2\x83\x00"),
            (
                "(& (|(a=*)(b=*)) (!(c=*)))",
                b"\xa0\x0d\xa1\x06\x87\x01a\x87\x01b\xa2\x03\x87\x01c",
            ),
        ] {
            assert_eq!(encode_filter_str(filter).unwrap(), expected, "{filter}");
        }
        let long = "a".repeat(130);
        let encoded = encode_filter_str(&format!("(cn={long})")).unwrap();
        assert_eq!(&encoded[..10], b"\xa3\x81\x89\x04\x02cn\x04\x81\x82");
        assert_eq!(&encoded[10..], long.as_bytes());
    }

    #[test]
    fn rejects_malformed_filters_and_bounds_recursion() {
        for filter in [
            "",
            "()",
            "(!)",
            "(!(a=1)(b=2))",
            "(|(x=*)(a=b)",
            "(x=*)garbage",
            "(x=foo(bar))",
            "x=a)",
            "(&a=b)",
            "(=missing)",
            "(cn;=x)",
            "(cn**=x)",
            "(cn=a**b)",
            "(cn>=*)",
            "(cn:1.2:dn:=x)",
            "(:dn:=x)",
            "(cn:1..2:=x)",
            r"(x=\2)",
            r"(x=\+1)",
            r"(x=\☃)",
            "(x=a\0b)",
        ] {
            assert_eq!(
                encode_filter_str(filter),
                Err(LDAP_FILTER_ERROR),
                "{filter}"
            );
        }
        let nested = format!("{}(x=*){}", "(!".repeat(127), ")".repeat(127));
        assert!(encode_filter_str(&nested).is_ok());
        assert_eq!(
            encode_filter_str(&format!("(!{nested})")),
            Err(LDAP_FILTER_ERROR)
        );
    }

    #[test]
    fn wide_inputs_and_unaligned_attribute_array_are_owned_before_send() {
        unsafe {
            let ld = ldap_initA(null(), 0);
            assert_eq!(
                ldap_set_optionW(ld, LDAP_OPT_DEREF, ptr::from_ref(&3u32).cast()),
                LDAP_SUCCESS
            );
            let mut storage = [0u16; 16];
            let base = storage.as_mut_ptr().cast::<u8>().add(1).cast::<u16>();
            for (i, unit) in "dc=Ä\0".encode_utf16().enumerate() {
                base.add(i).write_unaligned(unit);
            }
            let mut slots = [0usize; 3];
            let attrs = slots.as_mut_ptr().cast::<u8>().add(1).cast::<LPCWSTR>();
            let name = crate::strings::to_wide_z("cn");
            attrs.write_unaligned(name.as_ptr());
            attrs.add(1).write_unaligned(null());
            let wide = Search::from_guest(
                base,
                2,
                crate::strings::to_wide_z("(cn=Zoë)").as_ptr(),
                attrs,
                1,
                null(),
                null(),
                9,
                300u32,
            )
            .unwrap();
            base.write_unaligned(0);
            attrs.write_unaligned(null());
            drop(name);

            let ansi = Search::from_guest(
                "dc=Ä\0".as_ptr(),
                2,
                "(cn=Zoë)\0".as_ptr(),
                [b"cn\0".as_ptr(), null()].as_ptr(),
                1,
                null(),
                null(),
                9,
                300u32,
            )
            .unwrap();
            let expected = b"\x04\x05dc=\xc3\x84\x0a\x01\x02\x0a\x01\x03\x02\x02\x01\x2c\
                             \x02\x01\x09\x01\x01\xff\xa3\x0a\x04\x02cn\x04\x04Zo\xc3\xab\
                             \x30\x04\x04\x02cn";
            assert_eq!(wide.body(ld, None).unwrap(), expected);
            assert_eq!(ansi.body(ld, None).unwrap(), expected);
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
            assert_eq!(wide.body(ld, None), Err(LDAP_PARAM_ERROR));
        }
    }

    #[test]
    fn inherited_options_explicit_limits_and_subsecond_timeout() {
        unsafe {
            let ld = ldap_initA(null(), 0);
            assert_eq!(
                ldap_set_optionA(ld, LDAP_OPT_SIZELIMIT, ptr::from_ref(&21u32).cast()),
                LDAP_SUCCESS
            );
            assert_eq!(
                ldap_set_optionW(ld, LDAP_OPT_TIMELIMIT, ptr::from_ref(&7u32).cast()),
                LDAP_SUCCESS
            );
            let make = |size: Option<u32>| {
                Search::from_guest::<u8>(null(), 0, null(), null(), 0, null(), null(), 0, size)
                    .unwrap()
            };
            assert_eq!(
                make(None).body(ld, None).unwrap(),
                b"\x04\x00\x0a\x01\x00\x0a\x01\x00\x02\x01\x15\x02\x01\x07\x01\x01\0\x87\x0bobjectClass\x30\0"
            );
            let request = make(Some(0));
            let timed = request.body(ld, Some(Duration::from_micros(1))).unwrap();
            assert_eq!(&timed[8..14], b"\x02\x01\x00\x02\x01\x01");
            assert_eq!(
                request.body(ld, Some(Duration::ZERO)),
                Err(LDAP_PARAM_ERROR)
            );
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
        }
    }

    #[test]
    fn client_controls_never_cross_the_wire() {
        unsafe {
            let mut oid = *b"1.2.3\0";
            let mut data = [0, 0x80, 0xff];
            let mut control = LdapControl {
                oid: oid.as_mut_ptr(),
                value: BerVal {
                    bv_len: 3,
                    bv_val: data.as_mut_ptr(),
                },
                critical: 0,
            };
            let controls = [&mut control as *mut _, null_mut()];
            let make = |server, client| {
                Search::from_guest::<u8>(null(), 0, null(), null(), 0, server, client, 0, None)
            };
            assert!(make(null(), controls.as_ptr()).unwrap().server.is_none());
            let empty = [null_mut()];
            assert_eq!(
                make(empty.as_ptr(), null()).unwrap().server,
                Some(Vec::new())
            );
            control.critical = 1;
            let controls = [&mut control as *mut _, null_mut()];
            assert_eq!(
                make(null(), controls.as_ptr()).err(),
                Some(LDAP_NOT_SUPPORTED)
            );
            let request = make(controls.as_ptr(), null()).unwrap();
            data.fill(1);
            oid.fill(0);
            assert_eq!(
                request.server.unwrap(),
                [Control {
                    oid: "1.2.3".to_owned(),
                    critical: true,
                    value: Some(vec![0, 0x80, 0xff]),
                }]
            );
        }
    }

    #[test]
    fn search_errors_preserve_output_bounds_and_report_ldap_status() {
        unsafe {
            let ld = ldap_initA(null(), 0);
            let bad = b"(cn=\\z)\0".as_ptr();
            assert_eq!(ldap_searchA(ld, null(), 1, bad, null(), 0), u32::MAX);
            assert_eq!(LdapGetLastError(), LDAP_FILTER_ERROR);
            assert_eq!(ldap_searchW(0, null(), 0, null(), null(), 0), u32::MAX);
            assert_eq!(LdapGetLastError(), LDAP_PARAM_ERROR);

            let mut storage = [0xccu8; 10];
            let res = storage.as_mut_ptr().add(1).cast::<usize>();
            assert_eq!(
                ldap_search_sA(ld, null(), 2, bad, null(), 0, res),
                LDAP_FILTER_ERROR
            );
            assert_eq!(storage, [0xcc, 0, 0, 0, 0, 0, 0, 0, 0, 0xcc]);
            assert_eq!(
                ldap_search_sW(ld, null(), 3, null(), null(), 0, res),
                LDAP_PARAM_ERROR
            );
            assert_eq!(
                ldap_search_stA(ld, null(), 1, null(), null(), 0, null(), null_mut()),
                LDAP_PARAM_ERROR
            );
            let mut tv_bytes = [0u8; 9];
            let tv = tv_bytes.as_mut_ptr().add(1).cast::<LdapTimeval>();
            tv.write_unaligned(LdapTimeval {
                tv_sec: 0,
                tv_usec: -1,
            });
            assert_eq!(
                ldap_search_ext_sW(ld, null(), 0, null(), null(), 0, null(), null(), tv, 0, res),
                LDAP_PARAM_ERROR
            );
            let id = storage.as_mut_ptr().add(1).cast::<u32>();
            id.write_unaligned(0xdead_beef);
            assert_eq!(
                ldap_search_extA(ld, null(), 0, bad, null(), 0, null(), null(), 10, 17, id),
                LDAP_FILTER_ERROR
            );
            assert_eq!(id.read_unaligned(), 0xdead_beef);
            assert_eq!(
                ldap_search_extW(
                    ld,
                    null(),
                    0,
                    null(),
                    null(),
                    0,
                    null(),
                    null(),
                    0,
                    0,
                    null_mut()
                ),
                LDAP_PARAM_ERROR
            );
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
        }
    }

    #[test]
    fn rejects_short_result_and_unterminated_attribute_array() {
        unsafe {
            let ld = ldap_initA(null(), 0);
            let tiny = crate::heap::alloc(7, false).cast::<u8>();
            assert!(!tiny.is_null());
            tiny.write_bytes(0xcc, 7);
            assert_eq!(
                ldap_search_sA(ld, null(), 0, b"bad\0".as_ptr(), null(), 0, tiny.cast()),
                LDAP_PARAM_ERROR
            );
            assert_eq!(std::slice::from_raw_parts(tiny, 7), &[0xcc; 7]);
            crate::heap::free(tiny.cast());

            let attrs = crate::heap::alloc(std::mem::size_of::<LPCSTR>(), false).cast::<LPCSTR>();
            assert!(!attrs.is_null());
            attrs.write_unaligned(b"cn\0".as_ptr());
            let request = Search::from_guest(null(), 0, null(), attrs, 0, null(), null(), 0, None);
            assert_eq!(request.err(), Some(LDAP_PARAM_ERROR));
            crate::heap::free(attrs.cast());
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
        }
    }

    #[test]
    fn partial_entries_survive_a_server_limit_and_incomplete_replies_fail() {
        unsafe {
            let ld = ldap_initA(null(), 0);
            let make = |tag: u8| LdapMessage {
                ld,
                id: 7,
                msg_type: tag.into(),
                ..Default::default()
            };
            assert_eq!(
                save_search_result(make(TAG_SEARCH_RESULT_ENTRY)),
                Err(LDAP_PROTOCOL_ERROR)
            );
            assert_eq!(
                save_search_result(make(TAG_SEARCH_RESULT_DONE)),
                Err(LDAP_DECODING_ERROR)
            );
            let mut reply = make(TAG_SEARCH_RESULT_DONE);
            reply.entries.push(LdapEntryNode {
                dn: "cn=one".into(),
                attrs: Vec::new(),
            });
            reply.result = Some(results::LdapResult {
                code: LDAP_SIZELIMIT_EXCEEDED,
                ..Default::default()
            });
            let (status, handle) = save_search_result(reply).unwrap();
            assert_eq!(status, LDAP_SIZELIMIT_EXCEEDED);
            assert_eq!(message(handle).unwrap().entries[0].dn, "cn=one");
            ldap_msgfree(handle);
            assert!(message(handle).is_none());
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
        }
    }

    #[test]
    fn extended_search_slots_dispatch_to_the_correct_ansi_entry() {
        type Extended = unsafe extern "win64" fn(
            usize,
            LPCSTR,
            u32,
            LPCSTR,
            *const LPCSTR,
            u32,
            *const *mut LdapControl<u8>,
            *const *mut LdapControl<u8>,
            TimeLimitSlot,
            u32,
            *mut u32,
        ) -> u32;
        unsafe {
            let typed: Extended = ldap_search_extA;
            let entry = crate::lookup_ordinal("wldap32.dll", 192).unwrap();
            assert_eq!(entry, typed as *const ());
            assert_eq!(crate::lookup_ordinal("wldap32.dll", 193), Some(entry));
            let call: Extended = std::mem::transmute(entry);
            let ld = ldap_initA(null(), 0);
            let mut message = 0;
            let limit = 0xffff_ffff_0000_0003u64 as TimeLimitSlot;
            assert_eq!(
                call(
                    ld,
                    null(),
                    1,
                    b"bad\0".as_ptr(),
                    null(),
                    0,
                    null(),
                    null(),
                    limit,
                    7,
                    &mut message
                ),
                LDAP_FILTER_ERROR
            );
            assert_eq!(ldap_unbind_s(ld), LDAP_SUCCESS);
        }
    }
}
